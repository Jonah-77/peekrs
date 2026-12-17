//! The space bar.
//!
//! `RegisterHotKey` cannot bind a bare space, so peekrs installs a low level
//! keyboard hook. The hook runs on this thread and must return fast - Windows
//! silently removes a hook that blocks for more than a few hundred
//! milliseconds - so it only decides, then posts a message for the window to
//! handle.

use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_LEFT, VK_MENU, VK_RIGHT, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId,
    PostMessageW, SetWindowsHookExW, GUITHREADINFO, HC_ACTION, KBDLLHOOKSTRUCT,
    KBDLLHOOKSTRUCT_FLAGS, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
};

/// `KBDLLHOOKSTRUCT::flags` bit meaning "synthesised by SendInput".
const LLKHF_INJECTED: u32 = 0x10;

static HOOK: AtomicIsize = AtomicIsize::new(0);

pub fn install() {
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

                if crate::window::is_visible() {
                    let find_active = crate::window::find_active();
                    // While the find bar is open the keyboard belongs to its
                    // input box: Esc closes the bar, and letters / digits /
                    // space are typed instead of closing or stepping the
                    // preview. Arrows move the caret, not the file.
                    if find_active {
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

                    // While a preview is up, the trigger key and escape close it -
                    // even if the window never managed to take the foreground -
                    // and the arrows walk through the folder unless the user
                    // switched that off in the settings.
                    if key == VK_ESCAPE.0 || key == trigger {
                        let _ = PostMessageW(
                            Some(window),
                            crate::window::MSG_CLOSE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                        return LRESULT(1);
                    }

                    if crate::config::arrow_nav() && (key == VK_LEFT.0 || key == VK_RIGHT.0) {
                        let delta: isize = if key == VK_LEFT.0 { -1 } else { 1 };
                        let _ = PostMessageW(
                            Some(window),
                            crate::window::MSG_NAV,
                            WPARAM(delta as usize),
                            LPARAM(0),
                        );
                        return LRESULT(1);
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
