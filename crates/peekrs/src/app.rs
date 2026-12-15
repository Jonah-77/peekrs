//! Process wiring: one COM apartment, one mutex, one message loop.

use std::path::PathBuf;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, FindWindowW, GetForegroundWindow, GetMessageW, MessageBoxW, TranslateMessage,
    MB_ICONERROR, MB_OK, MSG,
};

use crate::{hook, host::Host, window};

const MUTEX_NAME: &str = "Local\\peekrs-single-instance";

pub fn run() -> Result<(), String> {
    // Per-monitor v2 before any window exists: without it the preview is laid out
    // in virtual pixels and comes out blurry and undersized on scaled displays.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // SAFETY: COM is initialised once for the message loop thread; the window
    // and the shell APIs used later all expect an STA.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    // `peekrs --probe`: explain what the space bar would do right now. Written
    // to %TEMP% because the release build has no console.
    if std::env::args_os()
        .nth(1)
        .map(|argument| argument.to_string_lossy() == "--probe")
        .unwrap_or(false)
    {
        let foreground = unsafe { GetForegroundWindow() };
        let selected = crate::selection::selected_paths(foreground);
        // Run from a console, the foreground window is the console - so also
        // report what the first Explorer window has selected, which is what the
        // user was actually asking about.
        let cabinet = if hook::is_explorer_window(foreground) {
            String::from("（前台就是资源管理器）")
        } else {
            let window = unsafe { FindWindowW(w!("CabinetWClass"), None) }.unwrap_or_default();
            let paths = crate::selection::selected_paths(window);
            format!("\n资源管理器选中项（{} 个）={:?}", paths.len(), paths)
        };
        let report = format!(
            "{}\n前台={:p}\n选中项（{} 个）={:?}{cabinet}\n桌面选中项={:?}\n{}\n",
            hook::gate_report(foreground),
            foreground.0,
            selected.len(),
            selected,
            crate::selection::desktop_selection(),
            crate::selection::desktop_diagnostics()
        );
        let _ = std::fs::write(std::env::temp_dir().join("peekrs-probe.txt"), &report);
        crate::log::write(&format!("probe: {report}"));
        return Ok(());
    }

    let Some(_guard) = SingleInstance::acquire() else {
        // Already running: a second copy would fight over the space bar.
        return Ok(());
    };

    // Before the window exists: the first paint should already be the right
    // colour, not a dark flash on a light desktop.
    let config = crate::config::init();
    crate::log::write(&format!("外观：{}", config.theme.as_str()));

    let host = Host::load();
    window::init(host)?;
    hook::install();

    // `peekrs <file>` previews one file and stays resident, which is what makes
    // the window testable without a shell running. Several paths behave like a
    // multi-file selection: the arrows walk them.
    let paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if !paths.is_empty() {
        window::show_paths(paths);
    }

    message_loop();
    Ok(())
}

pub fn fail(message: &str) {
    let text: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            w!("peekrs"),
            MB_OK | MB_ICONERROR,
        );
    }
}

struct SingleInstance(HANDLE);

impl SingleInstance {
    fn acquire() -> Option<SingleInstance> {
        let name: Vec<u16> = MUTEX_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: the handle is kept alive for the process lifetime and the name
        // is a NUL terminated string.
        let handle = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())) }.ok()?;

        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return None;
        }

        Some(SingleInstance(handle))
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateMutexW and is still owned here.
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

fn message_loop() {
    let mut message = MSG::default();

    loop {
        // SAFETY: standard GetMessage pump; `message` is written by the call.
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 <= 0 {
            break;
        }

        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}
