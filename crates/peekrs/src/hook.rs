//! The space bar.
//!
//! `RegisterHotKey` cannot bind a bare space, so peekrs installs a low level
//! keyboard hook. The hook runs on this thread and must return fast - Windows
//! silently removes a hook that blocks for more than a few hundred
//! milliseconds - so it only decides, then posts a message for the window to
//! handle.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT,
    VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId,
    IsChild, IsIconic, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx, GUITHREADINFO,
    HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, KBDLLHOOKSTRUCT_FLAGS, WH_KEYBOARD_LL, WM_KEYDOWN,
    WM_SYSKEYDOWN,
};

/// `KBDLLHOOKSTRUCT::flags` bit meaning "synthesised by SendInput".
const LLKHF_INJECTED: u32 = 0x10;

static HOOK: AtomicIsize = AtomicIsize::new(0);
static DETACHED: AtomicBool = AtomicBool::new(false);

pub fn install() {
    install_with(false);
}

/// A detached pinned preview keeps a minimal hook that only closes its own
/// window on Esc / the preview key while that window (or its embedded Office
/// child) owns keyboard focus. It never opens previews or manages shell
/// selection.
pub fn install_detached() {
    install_with(true);
}

fn install_with(detached: bool) {
    DETACHED.store(detached, Ordering::SeqCst);
    // SAFETY: the callback lives for the process lifetime and only posts
    // messages to our own window.
    unsafe {
        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0) {
            Ok(hook) => {
                HOOK.store(hook.0 as isize, Ordering::SeqCst);
            }
            Err(error) => crate::log::write(&format!("安装键盘钩子失败：{error}")),
        }
    }
}

/// Replaces this process's keyboard hook with the detached-only hook after
/// pinning hands the resident role to a replacement process.
pub fn switch_to_detached() {
    uninstall();
    install_detached();
}

pub fn uninstall() {
    let hook = HOOK.swap(0, Ordering::SeqCst);
    if hook != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(hook as *mut core::ffi::c_void));
        }
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let message = wparam.0 as u32;
        if message == WM_KEYDOWN || message == WM_SYSKEYDOWN {
            let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let injected = (info.flags & KBDLLHOOKSTRUCT_FLAGS(LLKHF_INJECTED)).0 != 0;

            if !injected && !modifier_held() {
                let key = info.vkCode as u16;
                let window = crate::window::hwnd();
                let trigger = crate::config::trigger_vk();
                let foreground = GetForegroundWindow();
                // Includes children of the preview and embedded Office windows,
                // which belong to another process while holding focus.
                let ours = foreground == window
                    || unsafe { IsChild(window, foreground).as_bool() }
                    || crate::window::foreground_is_our_preview();

                if DETACHED.load(Ordering::Relaxed) {
                    // A pinned preview only owns keys while it is being viewed.
                    // Space / Esc in any other window must reach that app and
                    // leave the pinned preview open.
                    if !ours
                        || !crate::window::is_visible()
                        || unsafe { IsIconic(window).as_bool() }
                    {
                        return CallNextHookEx(None, code, wparam, lparam);
                    }
                    if crate::window::find_active() {
                        if key == VK_ESCAPE.0 {
                            let _ = PostMessageW(
                                Some(window),
                                crate::window::MSG_FIND_CLOSE,
                                WPARAM(0),
                                LPARAM(0),
                            );
                            return LRESULT(1);
                        }
                        if crate::window::find_edit_focused() {
                            return CallNextHookEx(None, code, wparam, lparam);
                        }
                    }
                    if key == VK_ESCAPE.0 || key == trigger {
                        let _ = PostMessageW(
                            Some(window),
                            crate::window::MSG_CLOSE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                        return LRESULT(1);
                    }
                    return CallNextHookEx(None, code, wparam, lparam);
                }

                if crate::window::is_visible() {
                    // A rename box, address bar or any other editor keeps its
                    // own keys; the preview stays open while the user types.
                    if !ours && is_editing(foreground) {
                        return CallNextHookEx(None, code, wparam, lparam);
                    }

                    let find_active = crate::window::find_active();
                    // While the find bar is open the keyboard belongs to its
                    // input box: Esc closes the bar, and letters / digits /
                    // space are typed instead of closing or stepping the
                    // preview. Arrows move the caret, not the file.
                    if find_active && ours {
                        if key == VK_ESCAPE.0 {
                            let _ = PostMessageW(
                                Some(window),
                                crate::window::MSG_FIND_CLOSE,
                                WPARAM(0),
                                LPARAM(0),
                            );
                            return LRESULT(1);
                        }
                        if crate::window::find_edit_focused() {
                            return CallNextHookEx(None, code, wparam, lparam);
                        }
                    }

                    // While the preview (or one of its plugin children) holds the
                    // foreground, Enter opens the file in its default app,
                    // consistently for every renderer. The find box keeps its
                    // Enter key above.
                    if !find_active && key == VK_RETURN.0 && ours {
                        let _ = PostMessageW(
                            Some(window),
                            crate::window::MSG_OPEN,
                            WPARAM(0),
                            LPARAM(0),
                        );
                        return LRESULT(1);
                    }

                    // While a preview is up, the trigger key and escape close
                    // it. A pinned / topmost / keep-open preview only closes
                    // when it has focus: Space or Esc in another app belongs to
                    // that app, not to the preview.
                    if (key == VK_ESCAPE.0 || key == trigger)
                        && (ours
                            || is_explorer(foreground)
                            || crate::selection::is_file_manager_window(foreground))
                    {
                        let _ = PostMessageW(
                            Some(window),
                            crate::window::MSG_CLOSE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                        return LRESULT(1);
                    }

                    // Explorer keeps the focus and handles the arrows itself;
                    // the preview follows its selection through the timer. Only
                    // when the preview has focus or a third-party manager (which
                    // exposes no direct selection API) is in front do the arrows
                    // step the preview directly.
                    if crate::config::arrow_nav() && (key == VK_LEFT.0 || key == VK_RIGHT.0) {
                        let explorer = is_explorer(foreground);
                        let ours_can_step = !ours || crate::window::owns_multiple_files();
                        if !explorer
                            && ours_can_step
                            && (ours || crate::selection::is_file_manager_window(foreground))
                        {
                            let delta: isize = if key == VK_LEFT.0 { -1 } else { 1 };
                            let _ = PostMessageW(
                                Some(window),
                                crate::window::MSG_NAV,
                                WPARAM(delta as usize),
                                LPARAM(0),
                            );
                            return LRESULT(1);
                        }
                    }
                } else if key == trigger {
                    let foreground = GetForegroundWindow();
                    if (is_explorer(foreground)
                        || crate::selection::is_file_manager_window(foreground))
                        && !is_editing(foreground)
                    {
                        let _ = PostMessageW(
                            Some(window),
                            crate::window::MSG_TOGGLE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                        return LRESULT(1);
                    }
                }
            }
        }
    }

    CallNextHookEx(None, code, wparam, lparam)
}

pub fn class_of_window(window: HWND) -> String {
    class_of(window)
}

/// Human readable account of why a space press would or would not be handled.
/// Used by `peekrs --probe` when the space bar seems dead.
pub fn gate_report(foreground: HWND) -> String {
    format!(
        "前台类名={:?} 资源管理器={} 其他文件管理器={:?} 正在输入={} 按住修饰键={}",
        class_of(foreground),
        is_explorer(foreground),
        crate::selection::manager_name(foreground),
        is_editing(foreground),
        modifier_held()
    )
}

fn modifier_held() -> bool {
    let pressed = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(key.0 as i32) as u16 & 0x8000 != 0 };
    pressed(VK_CONTROL) || pressed(VK_MENU) || pressed(VK_SHIFT)
}

/// Desktop and folder windows only - not rename boxes, not search results in
/// other apps.
fn is_explorer(foreground: HWND) -> bool {
    matches!(
        class_of(foreground).as_str(),
        "CabinetWClass" | "ExploreWClass" | "WorkerW" | "Progman"
    )
}

/// Same question, exposed for the `--probe` report.
pub fn is_explorer_window(window: HWND) -> bool {
    is_explorer(window)
}

/// The search box and the rename editor are `Edit` controls inside Explorer; a
/// space typed there must stay a space.
fn is_editing(foreground: HWND) -> bool {
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };

    let thread = unsafe { GetWindowThreadProcessId(foreground, None) };
    if unsafe { GetGUIThreadInfo(thread, &mut info) }.is_ok() {
        let class = class_of(info.hwndFocus);
        return class.contains("Edit")
            || class.contains("Search")
            || class == "Scintilla"
            || class == "TComboBox";
    }

    false
}

fn class_of(window: HWND) -> String {
    if window.0.is_null() {
        return String::new();
    }

    let mut buffer = [0u16; 256];
    let len = unsafe { GetClassNameW(window, &mut buffer) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..len as usize])
}
