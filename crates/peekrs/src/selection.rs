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
    SHGDN_FORPARSING, SVGIO_SELECTION,
};
use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GA_ROOT};

const CLSID_SHELL_WINDOWS: GUID = GUID::from_u128(0x9BA0_5972_F6A8_11CF_A442_00A0_C90A_8F39);
const SID_STOP_LEVEL_BROWSER: GUID = GUID::from_u128(0x4C96_BE40_915C_11CF_99D3_00AA_004A_E837);

/// The first item selected in `foreground`, when that window is an Explorer view.
pub fn selected_path(foreground: HWND) -> Option<PathBuf> {
    // SAFETY: every call below is a plain COM call; failures are turned into
    // `None` instead of propagating, because "no selection" is not an error.
    unsafe { selected_path_inner(foreground) }
}

unsafe fn selected_path_inner(foreground: HWND) -> Option<PathBuf> {
    if foreground.0.is_null() {
        return None;
    }

    let shell_windows: IShellWindows =
        CoCreateInstance(&CLSID_SHELL_WINDOWS, None, CLSCTX_ALL).ok()?;

    let count = shell_windows.Count().ok()?;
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

        return first_selected(&folder_view);
    }

    crate::log::write(&format!(
        "shell 里没有匹配的前台窗口：前台={:p} 候选={candidates:?}",
        foreground.0
    ));

    None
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

unsafe fn first_selected(folder_view: &IFolderView) -> Option<PathBuf> {
    let folder: IShellFolder = folder_view.GetFolder().ok()?;

    let enumerator: IEnumIDList = folder_view.Items(SVGIO_SELECTION).ok()?;
    let mut pidls: [*mut ITEMIDLIST; 1] = [std::ptr::null_mut()];
    let mut fetched = 0u32;
    let _ = enumerator.Next(&mut pidls, Some(&mut fetched));

    let pidl = pidls[0];
    if fetched == 0 || pidl.is_null() {
        return None;
    }

    let mut name = STRRET::default();
    let path = if folder
        .GetDisplayNameOf(pidl, SHGDN_FORPARSING, &mut name)
        .is_ok()
    {
        let mut buffer = [0u16; 1024];
        StrRetToBufW(&mut name, Some(pidl), &mut buffer)
            .ok()
            .map(|_| {
                let len = buffer
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(buffer.len());
                PathBuf::from(String::from_utf16_lossy(&buffer[..len]))
            })
    } else {
        None
    };

    CoTaskMemFree(Some(pidl as *const c_void));

    path.filter(|candidate| !candidate.as_os_str().is_empty())
}
