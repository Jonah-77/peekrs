//! Reading the selection from file managers that do not expose it through the
//! shell object model.
//!
//! For these programs the clipboard is the public contract: Ctrl+C puts the
//! selected files on it as `CF_HDROP`. peekrs snapshots the clipboard's plain
//! global-memory formats, asks the foreground window to copy its selection,
//! reads the file list and then puts the saved formats back. The only
//! observable side effect is a brief clipboard change; nothing is left behind.

use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardSequenceNumber, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_C, VK_CONTROL,
};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

/// Clipboard format id for a file list (`CF_HDROP`), a DROPFILES struct
/// followed by a double-NUL terminated list of wide paths.
const CF_HDROP: u32 = 15;

/// How many files a single bridged selection may carry.
const MAX_FILES: u32 = 200;
/// How long the source program gets to answer Ctrl+C. Copying a file list is
/// near instant; waiting much longer would only make a missed preview feel
/// like a frozen keyboard.
const COPY_TIMEOUT: Duration = Duration::from_millis(600);
/// Total time the bridge waits for the worker before giving up.
const BRIDGE_TIMEOUT: Duration = Duration::from_millis(1000);

/// Upper bound for one saved clipboard format. Text and a DIB fit
/// comfortably; anything larger is not worth carrying through a preview.
const MAX_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;

/// Plain global-memory formats that can be copied byte for byte: text, OEM
/// text, DIB, DIBV5, Unicode text, HDROP and locale. OLE-only private formats
/// cannot be cloned and are left out; rich text editors also publish plain
/// text, which is what survives here.
const SNAPSHOT_FORMATS: [u32; 7] = [1, 7, 8, 13, 15, 16, 17];

/// Asks `foreground` to copy its selection and returns the files it put on the
/// clipboard. The previous clipboard contents are restored afterwards.
///
/// The work runs on a short-lived worker thread and the caller waits at most
/// `BRIDGE_TIMEOUT` for the file list. A clipboard owned by a program that is
/// not pumping messages can block `OpenClipboard` for a long time; the preview
/// must stay responsive with it.
pub fn copy_selection(foreground: HWND) -> Vec<PathBuf> {
    let (sender, receiver) = mpsc::channel();
    // HWND is not `Send`; the raw value is, and the worker only logs it.
    let raw = foreground.0 as isize;
    thread::spawn(move || copy_selection_worker(raw, sender));

    match receiver.recv_timeout(BRIDGE_TIMEOUT) {
        Ok(paths) => paths,
        Err(_) => {
            crate::log::write("剪贴板桥接超时（源窗口或剪贴板所有者无响应），已放弃");
            Vec::new()
        }
    }
}

fn copy_selection_worker(raw: isize, sender: mpsc::Sender<Vec<PathBuf>>) {
    let entry = Instant::now();
    // SAFETY: the worker owns every clipboard handle it opens and copies all
    // data out into owned buffers before closing the clipboard.
    unsafe {
        let saved = snapshot();
        let before = GetClipboardSequenceNumber();

        send_ctrl_c();

        let started = Instant::now();
        let mut changed = false;
        while started.elapsed() < COPY_TIMEOUT {
            thread::sleep(Duration::from_millis(10));
            if GetClipboardSequenceNumber() != before {
                changed = true;
                break;
            }
        }

        let paths = if changed {
            // Give the writer a moment to finish publishing every format.
            thread::sleep(Duration::from_millis(15));
            read_file_drop()
        } else {
            Vec::new()
        };

        crate::log::write(&format!(
            "剪贴板桥接：窗口={raw:#x} 复制{}文件={} 耗时={}ms",
            if paths.is_empty() { "无" } else { "到" },
            paths.len(),
            entry.elapsed().as_millis()
        ));

        // Hand the result over before restoring: the restore must not hold up
        // the preview.
        let _ = sender.send(paths);

        if changed {
            if let Some(saved) = &saved {
                restore(saved);
            }
        }
    }
}

/// Synthesises Ctrl+C to whatever window currently owns the foreground.
fn send_ctrl_c() {
    let keys = [
        key(VK_CONTROL, false),
        key(VK_C, false),
        key(VK_C, true),
        key(VK_CONTROL, true),
    ];
    // SAFETY: `keys` is a valid slice of INPUT structs for the duration of the
    // call; the keyboard hook ignores injected events, so this never re-enters
    // peekrs.
    unsafe {
        let _ = SendInput(&keys, std::mem::size_of::<INPUT>() as i32);
    }
}

fn key(vk: VIRTUAL_KEY, release: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if release {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Copies the plain global-memory formats currently on the clipboard into
/// owned buffers. Returns `None` when the clipboard could not be opened.
unsafe fn snapshot() -> Option<Vec<(u32, Vec<u8>)>> {
    for _ in 0..6 {
        if OpenClipboard(None).is_ok() {
            let mut entries = Vec::new();
            let mut format = 0u32;
            loop {
                format = EnumClipboardFormats(format);
                if format == 0 {
                    break;
                }
                if !SNAPSHOT_FORMATS.contains(&format) {
                    continue;
                }
                let Ok(handle) = GetClipboardData(format) else {
                    continue;
                };
                if handle.0.is_null() {
                    continue;
                }
                let hglobal = HGLOBAL(handle.0);
                let size = GlobalSize(hglobal);
                if size == 0 || size > MAX_SNAPSHOT_BYTES {
                    continue;
                }
                let ptr = GlobalLock(hglobal);
                if ptr.is_null() {
                    continue;
                }
                let bytes = std::slice::from_raw_parts(ptr as *const u8, size).to_vec();
                let _ = GlobalUnlock(hglobal);
                entries.push((format, bytes));
            }
            let _ = CloseClipboard();
            return Some(entries);
        }
        thread::sleep(Duration::from_millis(10));
    }
    None
}

/// Puts the snapshotted formats back on the clipboard. Best effort: a clipboard
/// held by a hung program may refuse, in which case the copied file list
/// simply stays.
unsafe fn restore(saved: &[(u32, Vec<u8>)]) {
    if saved.is_empty() {
        return;
    }
    let mut last_error = None;
    for attempt in 0..6 {
        if let Err(error) = OpenClipboard(None) {
            last_error = Some(error);
            thread::sleep(Duration::from_millis(15 * (attempt + 1)));
            continue;
        }
        let _ = EmptyClipboard();
        let mut complete = true;
        for (format, bytes) in saved {
            let Ok(handle) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) else {
                complete = false;
                continue;
            };
            let ptr = GlobalLock(handle);
            if ptr.is_null() {
                complete = false;
                continue;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
            let _ = GlobalUnlock(handle);
            if SetClipboardData(*format, Some(HANDLE(handle.0))).is_err() {
                complete = false;
            }
        }
        let _ = CloseClipboard();
        if complete {
            return;
        }
        last_error = None;
        thread::sleep(Duration::from_millis(15 * (attempt + 1)));
    }
    if let Some(error) = last_error {
        crate::log::write(&format!("恢复剪贴板失败：{error}"));
    }
}

/// Reads `CF_HDROP` from the clipboard, retrying briefly while another process
/// still holds it open.
unsafe fn read_file_drop() -> Vec<PathBuf> {
    for _ in 0..10 {
        if OpenClipboard(None).is_ok() {
            let paths = read_open_clipboard();
            let _ = CloseClipboard();
            return paths;
        }
        thread::sleep(Duration::from_millis(10));
    }
    Vec::new()
}

/// Clipboard must be open when this runs.
unsafe fn read_open_clipboard() -> Vec<PathBuf> {
    let Ok(handle) = GetClipboardData(CF_HDROP) else {
        return Vec::new();
    };
    if handle.0.is_null() {
        return Vec::new();
    }
    let drop = HDROP(handle.0);
    let count = DragQueryFileW(drop, u32::MAX, None).min(MAX_FILES);

    let mut paths = Vec::new();
    for index in 0..count {
        let mut buffer = [0u16; 1024];
        let len = DragQueryFileW(drop, index, Some(&mut buffer)) as usize;
        if len > 0 && len <= buffer.len() {
            paths.push(PathBuf::from(String::from_utf16_lossy(&buffer[..len])));
        }
    }
    paths
}
