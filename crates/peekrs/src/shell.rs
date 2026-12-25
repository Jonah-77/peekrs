//! Small shell helpers shared by the preview header and the settings window.

use std::path::{Path, PathBuf};

use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW;
use windows::Win32::System::Com::{
    CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellExecuteW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{SW_SHOW, SW_SHOWNORMAL};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Resolves a Windows shortcut (`.lnk`) to the path it points at. Returns
/// `None` for non-shortcuts, unreadable links, or links without a target.
pub fn resolve_shortcut(path: &Path) -> Option<PathBuf> {
    if !path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
    {
        return None;
    }

    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = link.cast().ok()?;
        let source = wide(&path.to_string_lossy());
        persist.Load(PCWSTR(source.as_ptr()), STGM_READ).ok()?;

        let mut buffer = vec![0u16; 32768];
        let mut data = WIN32_FIND_DATAW::default();
        link.GetPath(&mut buffer, &mut data, 0).ok()?;
        let length = buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(buffer.len());
        if length == 0 {
            return None;
        }

        let target = PathBuf::from(String::from_utf16_lossy(&buffer[..length]));
        if target.as_os_str().is_empty() {
            return None;
        }
        if target.is_relative() {
            return path.parent().map(|parent| parent.join(&target));
        }
        Some(target)
    }
}

/// Opens Explorer with `path` selected. Directories are opened directly.
pub fn reveal_in_explorer(path: &Path) {
    let target = wide(&path.to_string_lossy());
    if path.is_dir() {
        unsafe {
            let _ = ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(target.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
        return;
    }

    let explorer = wide("explorer.exe");
    let params = wide(&format!("/select,\"{}\"", path.display()));
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(explorer.as_ptr()),
            PCWSTR(params.as_ptr()),
            PCWSTR::null(),
            SW_SHOW,
        );
    }
}

/// Opens the folder that holds the peekrs log, selecting the log file when it
/// already exists.
pub fn open_log_folder() {
    match crate::log::path() {
        Some(path) if path.exists() => reveal_in_explorer(&path),
        _ => {
            let temp = std::env::temp_dir();
            reveal_in_explorer(&temp);
        }
    }
}
