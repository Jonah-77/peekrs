//! Which file is the user pointing at?
//!
//! Explorer does not expose its selection through any window message, so this
//! walks the shell object model: `IShellWindows` -> the browser whose HWND
//! matches the foreground window -> its active view -> the selected pidl. It is
//! the same route shell extensions take, and it does not touch the clipboard or
//! synthesise keystrokes.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use windows::core::{Interface, GUID};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IServiceProvider, CLSCTX_ALL};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::Common::{ITEMIDLIST, STRRET};
use windows::Win32::UI::Shell::{
    IEnumIDList, IFolderView, IShellBrowser, IShellFolder, IShellWindows, StrRetToBufW,
    SHGDN_FORPARSING, SVGIO_ALLVIEW, SVGIO_SELECTION, SWC_DESKTOP, SWFO_NEEDDISPATCH,
};
use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GetWindowThreadProcessId, GA_ROOT};

const CLSID_SHELL_WINDOWS: GUID = GUID::from_u128(0x9BA0_5972_F6A8_11CF_A442_00A0_C90A_8F39);
const SID_STOP_LEVEL_BROWSER: GUID = GUID::from_u128(0x4C96_BE40_915C_11CF_99D3_00AA_004A_E837);

/// Every item selected in `foreground`, when that window is an Explorer view
/// or a supported third-party file manager.
/// Capped: a folder with 10k files in one selection does not need all of them.
pub fn selected_paths(foreground: HWND) -> Vec<PathBuf> {
    let paths = selected_paths_direct(foreground);
    if !paths.is_empty() || crate::hook::is_explorer_window(foreground) {
        return paths;
    }

    // Explorer and the desktop expose their selection through the shell. Other
    // file managers do not, but they all agree on Ctrl+C -> CF_HDROP.
    if manager_name(foreground).is_some() {
        return crate::clipboard::copy_selection(foreground);
    }

    paths
}

/// Selection readable without touching the clipboard (Explorer and desktop).
pub fn selected_paths_direct(foreground: HWND) -> Vec<PathBuf> {
    selected_items(foreground)
}

/// Same as [`selected_paths_direct`], but silent when the shell has no matching
/// window yet. The selection-follow timer calls this many times a second while
/// Explorer is transitioning between folders or tabs, so a miss there is
/// routine and must not flood the log.
pub fn selected_paths_direct_quiet(foreground: HWND) -> Vec<PathBuf> {
    // SAFETY: plain COM calls; failures become an empty selection.
    unsafe { selected_items_inner(foreground, true) }
}

/// Latest bridge request; results from older requests are ignored.
static BRIDGE_LATEST: AtomicU64 = AtomicU64::new(0);
static BRIDGE_RESULT: Mutex<Option<(u64, Vec<PathBuf>)>> = Mutex::new(None);

/// Starts the clipboard bridge for a third-party file manager without blocking
/// the UI thread. The UI thread must keep pumping messages while the worker
/// synthesises Ctrl+C: it owns the low-level keyboard hook, and Windows waits
/// for that hook to answer before `SendInput` returns. Blocking the UI thread
/// here would stall every synthesised key for about a second.
pub fn start_clipboard_bridge(foreground: HWND) {
    let generation = BRIDGE_LATEST.fetch_add(1, Ordering::SeqCst) + 1;
    // HWND is not `Send`; the raw value is.
    let raw = foreground.0 as isize;

    std::thread::spawn(move || {
        let paths = crate::clipboard::copy_selection(HWND(raw as *mut std::ffi::c_void));
        let mut slot = BRIDGE_RESULT
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // A slow older bridge must not overwrite a newer result already waiting.
        if slot
            .as_ref()
            .is_some_and(|(waiting, _)| *waiting > generation)
        {
            return;
        }
        *slot = Some((generation, paths));
        drop(slot);
        crate::window::notify_bridge_ready();
    });
}

/// Result of the latest bridge request, if it has arrived.
pub fn take_bridge_result() -> Option<Vec<PathBuf>> {
    let latest = BRIDGE_LATEST.load(Ordering::SeqCst);
    let mut slot = BRIDGE_RESULT
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let (generation, paths) = slot.take()?;
    if generation == latest {
        Some(paths)
    } else {
        None
    }
}

/// Display name of a supported third-party file manager, recognised by the
/// window class first and the process executable second (installations rename
/// binaries, few of them rename window classes).
pub fn manager_name(window: HWND) -> Option<&'static str> {
    if window.0.is_null() || crate::hook::is_explorer_window(window) {
        return None;
    }

    match crate::hook::class_of_window(window).as_str() {
        "TTOTAL_ONE" | "TTOTAL_32" => return Some("Total Commander"),
        "SevenZipFM" => return Some("7-Zip"),
        "dopus.lister" | "dopus.lister3" => return Some("Directory Opus"),
        _ => {}
    }

    let exe = process_exe_name(window)?;
    match exe.as_str() {
        "totalcmd.exe" | "totalcmd64.exe" => Some("Total Commander"),
        "7zfm.exe" => Some("7-Zip"),
        "double commander.exe" | "doublecmd.exe" => Some("Double Commander"),
        "dopus.exe" => Some("Directory Opus"),
        "xyplorer.exe" => Some("XYplorer"),
        "freecommander.exe" | "freecommander xe.exe" => Some("FreeCommander"),
        "q-dir.exe" => Some("Q-Dir"),
        "files.exe" | "files.app.exe" => Some("Files"),
        "onecommander.exe" => Some("OneCommander"),
        "multicommander.exe" => Some("Multi Commander"),
        "tablacus.exe" => Some("Tablacus Explorer"),
        "nexusfile.exe" => Some("NexusFile"),
        _ => None,
    }
}

/// Whether the space bar should open a preview while `window` is foreground.
pub fn is_file_manager_window(window: HWND) -> bool {
    manager_name(window).is_some()
}

/// Lower-case executable file name of the process owning `window`.
fn process_exe_name(window: HWND) -> Option<String> {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut pid));
    }
    if pid == 0 {
        return None;
    }

    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 1024];
        let mut len = buffer.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buffer.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result.ok()?;

        let full = String::from_utf16_lossy(&buffer[..len as usize]);
        let name = full.rsplit(['\\', '/']).next().unwrap_or(&full);
        Some(name.to_ascii_lowercase())
    }
}

/// Wrapper that turns COM failures into an empty selection.
fn selected_items(foreground: HWND) -> Vec<PathBuf> {
    // SAFETY: every call below is a plain COM call; failures are turned into an
    // empty result instead of propagating, because "no selection" is normal.
    unsafe { selected_items_inner(foreground, false) }
}

/// Desktop selection, exposed for the `--probe` diagnostic.
pub fn desktop_selection() -> Option<PathBuf> {
    // SAFETY: plain COM calls; failures become `None`.
    unsafe { desktop_selected_items() }.into_iter().next()
}

/// Diagnostic dump of the desktop view: how many items it holds, how many are
/// selected, and the first few names. Used by `--probe` when the desktop
/// preview does nothing.
pub fn desktop_diagnostics() -> String {
    // SAFETY: same route as `desktop_selected`, failures reported as text.
    unsafe {
        let shell_windows: IShellWindows =
            match CoCreateInstance(&CLSID_SHELL_WINDOWS, None, CLSCTX_ALL) {
                Ok(shell_windows) => shell_windows,
                Err(error) => return format!("无法创建 ShellWindows：{error}"),
            };

        let location = VARIANT::from(0i32);
        let root = VARIANT::default();
        let mut hwnd = 0i32;

        let dispatch = match shell_windows.FindWindowSW(
            &location,
            &root,
            SWC_DESKTOP,
            &mut hwnd,
            SWFO_NEEDDISPATCH,
        ) {
            Ok(dispatch) => dispatch,
            Err(error) => return format!("FindWindowSW 失败：{error}"),
        };

        let provider: IServiceProvider = match dispatch.cast() {
            Ok(provider) => provider,
            Err(error) => return format!("不是 IServiceProvider：{error}"),
        };
        let browser: IShellBrowser = match provider.QueryService(&SID_STOP_LEVEL_BROWSER) {
            Ok(browser) => browser,
            Err(error) => return format!("QueryService 失败：{error}"),
        };
        let view = match browser.QueryActiveShellView() {
            Ok(view) => view,
            Err(error) => return format!("QueryActiveShellView 失败：{error}"),
        };
        let folder_view: IFolderView = match view.cast() {
            Ok(folder_view) => folder_view,
            Err(error) => return format!("不是 IFolderView：{error}"),
        };

        let all = count_items(&folder_view, SVGIO_ALLVIEW);
        let selected = count_items(&folder_view, SVGIO_SELECTION);

        format!(
            "桌面视图：全部={all} 选中={selected} 名字={:?}",
            first_names(&folder_view, 3)
        )
    }
}

unsafe fn count_items(
    folder_view: &IFolderView,
    flags: windows::Win32::UI::Shell::_SVGIO,
) -> usize {
    let Ok(enumerator) = folder_view.Items::<IEnumIDList>(flags) else {
        return usize::MAX;
    };

    let mut count = 0usize;
    loop {
        let mut pidls: [*mut ITEMIDLIST; 1] = [std::ptr::null_mut()];
        let mut fetched = 0u32;
        if enumerator.Next(&mut pidls, Some(&mut fetched)).is_err() || fetched == 0 {
            break;
        }
        CoTaskMemFree(Some(pidls[0] as *const c_void));
        count += 1;
        if count > 500 {
            break;
        }
    }

    count
}

unsafe fn first_names(folder_view: &IFolderView, limit: usize) -> Vec<String> {
    let Ok(folder) = folder_view.GetFolder::<IShellFolder>() else {
        return Vec::new();
    };
    let Ok(enumerator) = folder_view.Items::<IEnumIDList>(SVGIO_ALLVIEW) else {
        return Vec::new();
    };

    let mut names = Vec::new();
    while names.len() < limit {
        let mut pidls: [*mut ITEMIDLIST; 1] = [std::ptr::null_mut()];
        let mut fetched = 0u32;
        if enumerator.Next(&mut pidls, Some(&mut fetched)).is_err() || fetched == 0 {
            break;
        }

        let mut name = STRRET::default();
        if folder
            .GetDisplayNameOf(pidls[0], SHGDN_FORPARSING, &mut name)
            .is_ok()
        {
            let mut buffer = [0u16; 1024];
            if StrRetToBufW(&mut name, Some(pidls[0]), &mut buffer).is_ok() {
                let len = buffer
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(buffer.len());
                names.push(String::from_utf16_lossy(&buffer[..len]));
            }
        }

        CoTaskMemFree(Some(pidls[0] as *const c_void));
    }

    names
}

unsafe fn selected_items_inner(foreground: HWND, quiet: bool) -> Vec<PathBuf> {
    if foreground.0.is_null() {
        return Vec::new();
    }

    let Some(shell_windows) =
        CoCreateInstance::<_, IShellWindows>(&CLSID_SHELL_WINDOWS, None, CLSCTX_ALL).ok()
    else {
        return Vec::new();
    };

    let Ok(count) = shell_windows.Count() else {
        return Vec::new();
    };
    let mut candidates: Vec<isize> = Vec::new();

    for index in 0..count {
        let variant = VARIANT::from(index);
        let Ok(dispatch) = shell_windows.Item(&variant) else {
            continue;
        };
        let Ok(provider) = dispatch.cast::<IServiceProvider>() else {
            continue;
        };
        let Ok(browser) = provider.QueryService::<IShellBrowser>(&SID_STOP_LEVEL_BROWSER) else {
            continue;
        };
        let Ok(hwnd) = browser.GetWindow() else {
            continue;
        };
        candidates.push(hwnd.0 as isize);

        // With tabs, the browser owns a tab window rather than the frame; the
        // first non-null common ancestor is what the user sees as "foreground".
        if !same_window(hwnd, foreground) {
            continue;
        }

        let Ok(view) = browser.QueryActiveShellView() else {
            continue;
        };
        let Ok(folder_view) = view.cast::<IFolderView>() else {
            continue;
        };

        return items_of_view(&folder_view);
    }

    if !quiet {
        crate::log::write(&format!(
            "shell 里没有匹配的前台窗口：前台={:p} 候选={candidates:?}",
            foreground.0
        ));
    }

    // The desktop is not a folder browser: it never shows up in
    // `IShellWindows`' enumeration and has to be asked for by class.
    if is_desktop(foreground) {
        return desktop_selected_items();
    }

    Vec::new()
}

fn is_desktop(window: HWND) -> bool {
    matches!(
        crate::hook::class_of_window(window).as_str(),
        "Progman" | "WorkerW"
    )
}

/// Reads the desktop's own view. `SWC_DESKTOP` asks the shell for the desktop
/// shell window regardless of the HWND the desktop is currently drawn in.
unsafe fn desktop_selected_items() -> Vec<PathBuf> {
    let shell_windows: IShellWindows =
        match CoCreateInstance(&CLSID_SHELL_WINDOWS, None, CLSCTX_ALL) {
            Ok(shell_windows) => shell_windows,
            Err(error) => {
                crate::log::write(&format!("桌面：创建 ShellWindows 失败 {error}"));
                return Vec::new();
            }
        };

    // CSIDL_DESKTOP (0) as a VT_I4, with an empty root.
    let location = VARIANT::from(0i32);
    let root = VARIANT::default();
    let mut hwnd = 0i32;

    let dispatch = match shell_windows.FindWindowSW(
        &location,
        &root,
        SWC_DESKTOP,
        &mut hwnd,
        SWFO_NEEDDISPATCH,
    ) {
        Ok(dispatch) => dispatch,
        Err(error) => {
            crate::log::write(&format!("桌面：FindWindowSW 失败 {error}"));
            return Vec::new();
        }
    };

    let provider: IServiceProvider = match dispatch.cast() {
        Ok(provider) => provider,
        Err(error) => {
            crate::log::write(&format!("桌面：IDispatch 不是 IServiceProvider {error}"));
            return Vec::new();
        }
    };

    let browser: IShellBrowser = match provider.QueryService(&SID_STOP_LEVEL_BROWSER) {
        Ok(browser) => browser,
        Err(error) => {
            crate::log::write(&format!("桌面：QueryService 失败 {error}"));
            return Vec::new();
        }
    };

    let view = match browser.QueryActiveShellView() {
        Ok(view) => view,
        Err(error) => {
            crate::log::write(&format!("桌面：QueryActiveShellView 失败 {error}"));
            return Vec::new();
        }
    };

    let folder_view: IFolderView = match view.cast() {
        Ok(folder_view) => folder_view,
        Err(error) => {
            crate::log::write(&format!("桌面：IShellView 不是 IFolderView {error}"));
            return Vec::new();
        }
    };

    crate::log::write("桌面视图已取到");
    items_of_view(&folder_view)
}

fn same_window(left: HWND, right: HWND) -> bool {
    if left == right {
        return true;
    }

    // SAFETY: GetAncestor only reads the window tree; a destroyed handle just
    // yields null.
    let (left_root, right_root) =
        unsafe { (GetAncestor(left, GA_ROOT), GetAncestor(right, GA_ROOT)) };

    !left_root.0.is_null() && left_root == right_root
}

/// Every selected item, in the order the view enumerates them. A selection of
/// thousands is cut off: the preview only needs a sane page count.
unsafe fn items_of_view(folder_view: &IFolderView) -> Vec<PathBuf> {
    const MAX: usize = 200;

    let Ok(folder) = folder_view.GetFolder::<IShellFolder>() else {
        return Vec::new();
    };
    let Ok(enumerator) = folder_view.Items::<IEnumIDList>(SVGIO_SELECTION) else {
        return Vec::new();
    };

    let mut paths = Vec::new();
    loop {
        let mut pidls: [*mut ITEMIDLIST; 1] = [std::ptr::null_mut()];
        let mut fetched = 0u32;
        let _ = enumerator.Next(&mut pidls, Some(&mut fetched));

        let pidl = pidls[0];
        if fetched == 0 || pidl.is_null() {
            break;
        }

        let mut name = STRRET::default();
        if folder
            .GetDisplayNameOf(pidl, SHGDN_FORPARSING, &mut name)
            .is_ok()
        {
            let mut buffer = [0u16; 1024];
            if StrRetToBufW(&mut name, Some(pidl), &mut buffer).is_ok() {
                let len = buffer
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(buffer.len());
                let path = PathBuf::from(String::from_utf16_lossy(&buffer[..len]));
                if !path.as_os_str().is_empty() {
                    paths.push(path);
                }
            }
        }

        CoTaskMemFree(Some(pidl as *const c_void));

        if paths.len() >= MAX {
            break;
        }
    }

    // The shell's selection enumerator does not promise a stable order between
    // calls. Sort here so polling sees the same list unless the selection
    // really changed, and so multi-file ←/→ walks names in natural order.
    paths.sort_by(|left, right| {
        let name = |path: &PathBuf| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        crate::sort::natural_cmp(&name(left), &name(right)).then_with(|| left.cmp(right))
    });
    paths.dedup();
    paths
}
