//! Which file is the user pointing at?
//!
//! Explorer does not expose its selection through any window message, so this
//! walks the shell object model: `IShellWindows` -> the browser whose HWND
//! matches the foreground window -> its active view -> the selected pidl. It is
//! the same route shell extensions take, and it does not touch the clipboard or
//! synthesise keystrokes.

use std::ffi::c_void;
use std::path::PathBuf;

use windows::core::{Interface, GUID};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IServiceProvider, CLSCTX_ALL};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::Common::{ITEMIDLIST, STRRET};
use windows::Win32::UI::Shell::{
    IEnumIDList, IFolderView, IShellBrowser, IShellFolder, IShellWindows, StrRetToBufW,
    SHGDN_FORPARSING, SVGIO_ALLVIEW, SVGIO_SELECTION, SWC_DESKTOP, SWFO_NEEDDISPATCH,
};
use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GA_ROOT};

const CLSID_SHELL_WINDOWS: GUID = GUID::from_u128(0x9BA0_5972_F6A8_11CF_A442_00A0_C90A_8F39);
const SID_STOP_LEVEL_BROWSER: GUID = GUID::from_u128(0x4C96_BE40_915C_11CF_99D3_00AA_004A_E837);

/// Every item selected in `foreground`, when that window is an Explorer view.
/// Capped: a folder with 10k files in one selection does not need all of them.
pub fn selected_paths(foreground: HWND) -> Vec<PathBuf> {
    selected_items(foreground)
}

/// Wrapper that turns COM failures into an empty selection.
fn selected_items(foreground: HWND) -> Vec<PathBuf> {
    // SAFETY: every call below is a plain COM call; failures are turned into an
    // empty result instead of propagating, because "no selection" is normal.
    unsafe { selected_items_inner(foreground) }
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

        // 临时自测：PEEKRS_SELFTEST=1 时用 shell 自己的接口选中第 0 项，
        // 用来验证桌面读取路径；验证完删除。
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

unsafe fn selected_items_inner(foreground: HWND) -> Vec<PathBuf> {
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

    crate::log::write(&format!(
        "shell 里没有匹配的前台窗口：前台={:p} 候选={candidates:?}",
        foreground.0
    ));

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

    paths
}
