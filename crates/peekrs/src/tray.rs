//! Tray icon: the only way out of a windowless process.
//!
//! peekrs has no main window to close, so the icon owns the things a resident
//! background app owes its user: a visible "it is running" marker, the version
//! and the update check, and a way to quit.

use std::iter::once;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, PostMessageW,
    SetForegroundWindow, TrackPopupMenu, HICON, IDI_APPLICATION, MF_CHECKED, MF_POPUP,
    MF_SEPARATOR, MF_STRING, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON, WM_CONTEXTMENU, WM_LBUTTONUP,
    WM_NULL, WM_RBUTTONUP,
};

use crate::theme::Theme;

/// Callback message the shell sends to the window that owns the icon.
pub const WM_TRAY: u32 = crate::window::MSG_TOGGLE + 100;

pub const ID_QUIT: usize = 1001;
pub const ID_AUTOSTART: usize = 1002;
pub const ID_ABOUT: usize = 1003;
pub const ID_UPDATE: usize = 1004;
pub const ID_THEME_SYSTEM: usize = 1005;
pub const ID_THEME_DARK: usize = 1006;
pub const ID_THEME_LIGHT: usize = 1007;
pub const ID_SETTINGS: usize = 1008;

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "peekrs";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(once(0)).collect()
}

/// Installs the icon, using the executable's own icon.
pub fn add(window: HWND, icon: HICON) {
    let icon = if icon.0.is_null() {
        unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default()
    } else {
        icon
    };

    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon,
        ..Default::default()
    };

    let tip = tip_text();
    for (slot, unit) in data.szTip.iter_mut().zip(tip.encode_utf16()) {
        *slot = unit;
    }

    // SAFETY: `data` lives for the call and matches the struct revision the
    // shell expects.
    unsafe {
        // Explorer is not always ready to take icons right after logon or a
        // restart, and a silent failure would leave the user unable to quit.
        for attempt in 0..5 {
            if Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
                return;
            }

            let error = windows::Win32::Foundation::GetLastError();
            if attempt == 4 {
                crate::log::write(&format!(
                    "托盘图标添加失败（{error:?}），只能从任务管理器退出"
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
}

pub fn remove(window: HWND) {
    let data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        ..Default::default()
    };

    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

/// Hover text: the version and whatever key opens the preview right now.
fn tip_text() -> String {
    format!(
        "peekrs {} · {}预览",
        env!("CARGO_PKG_VERSION"),
        crate::config::current().trigger.short()
    )
}

/// Refreshes the tooltip after the trigger key changed in the settings.
pub fn update_tip(window: HWND) {
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        uFlags: NIF_TIP,
        ..Default::default()
    };
    let tip = tip_text();
    for (slot, unit) in data.szTip.iter_mut().zip(tip.encode_utf16()) {
        *slot = unit;
    }
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

/// Trays send *every* mouse event through the callback message, plain hovering
/// included; only the button-up events and the keyboard menu key open the menu.
pub fn handle_message(window: HWND, lparam: LPARAM) {
    let event = (lparam.0 as u32) & 0xFFFF;

    if event == WM_LBUTTONUP || event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
        show_menu(window);
    }
}

fn show_menu(window: HWND) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        let autostart_flags = MF_STRING
            | if autostart_enabled() {
                MF_CHECKED
            } else {
                Default::default()
            };

        let about_label = wide(&format!("关于 peekrs {}", env!("CARGO_PKG_VERSION")));

        let _ = AppendMenuW(menu, MF_STRING, ID_ABOUT, PCWSTR(about_label.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, ID_UPDATE, w!("检查并安装更新…"));
        let _ = AppendMenuW(menu, MF_STRING, ID_SETTINGS, w!("设置…"));

        // Theme picker: radio items rather than a checkbox, because the three
        // choices are mutually exclusive.
        if let Ok(appearance) = CreatePopupMenu() {
            let current = crate::config::current().theme;
            let check = |theme| {
                if theme == current {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                }
            };
            let _ = AppendMenuW(
                appearance,
                check(Theme::System),
                ID_THEME_SYSTEM,
                w!("跟随系统"),
            );
            let _ = AppendMenuW(appearance, check(Theme::Dark), ID_THEME_DARK, w!("深色"));
            let _ = AppendMenuW(appearance, check(Theme::Light), ID_THEME_LIGHT, w!("浅色"));
            let _ = AppendMenuW(
                menu,
                // MF_POPUP, with the submenu handle in the id slot.
                MF_POPUP | MF_STRING,
                appearance.0 as usize,
                w!("外观"),
            );
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, autostart_flags, ID_AUTOSTART, w!("开机自动运行"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_QUIT, w!("退出 peekrs"));

        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);

        // Without this the menu refuses to disappear when the user clicks away:
        // the owner window is not foreground while the icon has the focus.
        let _ = SetForegroundWindow(window);
        let _ = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            cursor.x,
            cursor.y,
            Some(0),
            window,
            None,
        );
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
    }
}

fn open_run_key(write: bool) -> Option<HKEY> {
    let path = wide(RUN_KEY);
    let access = if write {
        KEY_SET_VALUE | KEY_QUERY_VALUE
    } else {
        KEY_QUERY_VALUE
    };

    let mut key = HKEY::default();

    let opened = unsafe {
        if write {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(path.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                access,
                None,
                &mut key,
                None,
            )
        } else {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(path.as_ptr()),
                None,
                access,
                &mut key,
            )
        }
    };

    // These two return a raw WIN32_ERROR rather than a Result.
    if opened.is_ok() {
        Some(key)
    } else {
        None
    }
}

pub fn autostart_enabled() -> bool {
    let Some(key) = open_run_key(false) else {
        return false;
    };

    let name = wide(VALUE_NAME);
    let mut size: u32 = 0;
    let status = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            None,
            None,
            Some(&mut size),
        )
    };
    unsafe {
        let _ = RegCloseKey(key);
    }

    status.is_ok() && size > 0
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    let Some(key) = open_run_key(true) else {
        return Err("打不开 HKCU 的 Run 键".to_string());
    };
    let name = wide(VALUE_NAME);

    let result = unsafe {
        if enabled {
            let exe = std::env::current_exe().map_err(|error| error.to_string())?;
            let command = format!("\"{}\"", exe.display());
            let data = wide(&command);
            let bytes = std::slice::from_raw_parts(
                data.as_ptr() as *const u8,
                data.len() * std::mem::size_of::<u16>(),
            );
            RegSetValueExW(key, PCWSTR(name.as_ptr()), None, REG_SZ, Some(bytes))
        } else {
            let status = RegDeleteValueW(key, PCWSTR(name.as_ptr()));
            // A missing value is the state we wanted anyway.
            return match status.ok() {
                Ok(()) => Ok(()),
                Err(error) => Err(format!("删除自启项失败：{error}")),
            };
        }
    };

    unsafe {
        let _ = RegCloseKey(key);
    }

    result
        .ok()
        .map_err(|error| format!("写入自启项失败：{error}"))
}
