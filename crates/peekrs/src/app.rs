//! Process wiring: one COM apartment, one mutex, one message loop.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, RECT};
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
/// Handle of the resident single-instance mutex, so pinning can hand
/// residency to a freshly spawned process and release this one.
static INSTANCE_MUTEX: AtomicIsize = AtomicIsize::new(0);

/// Gives up the resident slot; the replacement process waiting on the same
/// mutex can then take over as the background hook/tray owner.
pub fn release_instance() {
    let handle = INSTANCE_MUTEX.swap(0, Ordering::SeqCst);
    if handle != 0 {
        unsafe {
            let _ = CloseHandle(HANDLE(handle as *mut core::ffi::c_void));
        }
    }
}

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

    // A pinned / topmost preview may detach into its own process so it stays
    // independent while the resident process previews other files.
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    if arguments
        .first()
        .map(|argument| argument == "--detached")
        .unwrap_or(false)
    {
        return run_detached(&arguments);
    }

    let restart = arguments
        .first()
        .map(|argument| argument == "--restart")
        .unwrap_or(false);
    let takeover = restart
        || arguments
            .first()
            .map(|argument| argument == "--take-residency")
            .unwrap_or(false);
    let wait_limit = if restart {
        Duration::from_secs(15)
    } else {
        Duration::from_secs(5)
    };
    let Some(_guard) = SingleInstance::acquire(takeover, wait_limit) else {
        if restart {
            fail("无法重启 peekrs：旧进程未及时退出，请手动退出后重新打开。");
        }
        // Already running: a second copy would fight over the space bar.
        return Ok(());
    };

    // Before the window exists: the first paint should already be the right
    // colour, not a dark flash on a light desktop.
    let config = crate::config::init();
    crate::log::write(&format!("外观：{}", config.theme.as_str()));

    // Apply verified plugin updates before the host maps any DLLs, while the
    // old files are still unlocked.
    crate::plugin_updates::apply_pending_updates();
    let host = Host::load();
    window::init(host, false)?;
    hook::install();
    if restart {
        // Return the user to the plugin page after an automatic restart so
        // update and uninstall results stay visible.
        crate::settings::open_plugins();
    } else if !takeover {
        // A resident background app gives no visible sign that it started; a
        // short corner toast says so without stealing focus from the window.
        crate::toast::show_startup();
    }

    // `peekrs <file>` previews one file and stays resident, which is what makes
    // the window testable without a shell running. Several paths behave like a
    // multi-file selection: the arrows walk them.
    let paths: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .filter(|argument| argument != "--take-residency" && argument != "--restart")
        .map(PathBuf::from)
        .collect();
    if !paths.is_empty() {
        window::show_paths(paths);
    }

    // Warm Word/Excel/PowerPoint's out-of-process preview servers after startup
    // so first previews do not wait several seconds for the cold start.
    // Keep it off the UI thread and let startup/toast settle first.
    let _ = std::thread::Builder::new()
        .name("office-prewarm".to_string())
        .spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(1000));
            match crate::config::office_prewarm_mode() {
                crate::config::OfficePrewarmMode::Off => {}
                crate::config::OfficePrewarmMode::Last => {
                    let last = crate::config::last_office_kind();
                    crate::office_host::prewarm_kind(&last);
                    // Excel is the most frequently previewed Office kind, and
                    // its out-of-process handler adds seconds on a cold start.
                    // Keep its server warm even when Word was used last.
                    if last != "excel" {
                        crate::office_host::prewarm_kind("excel");
                    }
                }
                crate::config::OfficePrewarmMode::All => crate::office_host::prewarm_office(),
            }
        });

    message_loop();
    crate::log::write("消息循环结束，进程退出");
    crate::word_pdf::shutdown();
    crate::office_host::shutdown();
    Ok(())
}

/// Writes a last-alive timestamp every 10 seconds into `%TEMP%\peekrs-alive.txt`.
/// An external kill leaves no exit marker in `peekrs.log`, so this gives an
/// exact time to correlate with Windows event logs. Kept in a separate file so
/// it never rotates or bloats the diagnostic log.
pub fn start_heartbeat() {
    let pid = std::process::id();
    let _ = std::thread::Builder::new()
        .name("peekrs-heartbeat".to_string())
        .spawn(move || loop {
            let seconds = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or(0);
            let path = std::env::temp_dir().join("peekrs-alive.txt");
            let _ = std::fs::write(&path, format!("{seconds} pid={pid}\n"));
            std::thread::sleep(Duration::from_secs(10));
        });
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

struct SingleInstance;

impl SingleInstance {
    fn acquire(wait: bool, wait_limit: Duration) -> Option<SingleInstance> {
        let name: Vec<u16> = MUTEX_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let started = Instant::now();
        loop {
            // SAFETY: the handle is kept alive for the process lifetime (or
            // until `release_instance`) and the name is NUL terminated.
            let handle = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())) }.ok()?;

            if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
                INSTANCE_MUTEX.store(handle.0 as isize, Ordering::SeqCst);
                return Some(SingleInstance);
            }

            // Another resident still owns the slot. Drop our duplicate handle
            // and, when spawned as the replacement, retry briefly until the
            // old process releases it.
            unsafe {
                let _ = CloseHandle(handle);
            }
            if !wait || started.elapsed() >= wait_limit {
                return None;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn run_detached(arguments: &[OsString]) -> Result<(), String> {
    // `--detached <left> <top> <width> <height> <topmost 0|1> <theme> <path> <parent hwnd>`
    if arguments.len() < 8 {
        return Err("分离预览参数不完整".to_string());
    }
    let number = |index: usize| -> Result<i32, String> {
        arguments[index]
            .to_string_lossy()
            .parse::<i32>()
            .map_err(|error| format!("分离预览参数无效：{error}"))
    };
    let left = number(1)?;
    let top = number(2)?;
    let width = number(3)?.max(1);
    let height = number(4)?.max(1);
    let topmost = arguments[5].to_string_lossy() == "1";
    let theme = crate::theme::Theme::parse(&arguments[6].to_string_lossy())
        .ok_or_else(|| "分离预览外观参数无效".to_string())?;
    let path = PathBuf::from(&arguments[7]);
    let parent = arguments
        .get(8)
        .and_then(|value| value.to_string_lossy().parse::<isize>().ok())
        .unwrap_or(0);

    let _config = crate::config::init();
    let _ = crate::theme::apply(theme);
    let host = Host::load();
    window::init(host, true)?;
    hook::install_detached();
    crate::log::write(&format!(
        "启动独立固定预览：{} 位置=({left},{top}) 大小={width}x{height} 置顶={topmost} 外观={}",
        path.display(),
        theme.as_str()
    ));
    window::show_detached(
        path,
        RECT {
            left,
            top,
            right: left.saturating_add(width),
            bottom: top.saturating_add(height),
        },
        topmost,
        theme,
        parent,
    );
    message_loop();
    crate::log::write("消息循环结束，进程退出");
    crate::word_pdf::shutdown();
    crate::office_host::shutdown();
    Ok(())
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
