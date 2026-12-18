#![allow(non_snake_case)]
//! Hosts the system's registered Office preview handlers.
//!
//! Office registers a shell preview handler for each document type. For
//! Microsoft Office these are COM local servers (Word, Excel, PowerPoint
//! themselves), so the preview is drawn by the installed application without
//! exporting a PDF or launching a fresh visible window. Word/WPS/LibreOffice
//! installations may register other handlers behind the same shell contract.
//!
//! Each preview gets its own short-lived STA thread that creates the handler,
//! hands it the host's content container and pumps messages until the preview
//! is closed. Everything that can go wrong (missing registration, refused
//! server, failed initialisation) is reported as `Err`, and the caller falls
//! back to the PDF export pipeline.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::Once;
use std::thread;
use std::time::Duration;

use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{
    CLSIDFromString, CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_SERVER,
    COINIT_APARTMENTTHREADED, STGM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CLASSES_ROOT, KEY_READ, REG_SZ,
    REG_VALUE_TYPE,
};
use windows::Win32::UI::Shell::IPreviewHandler;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    PostMessageW, PostQuitMessage, RegisterClassW, TranslateMessage, MSG, WINDOW_EX_STYLE, WM_APP,
    WM_CLOSE, WNDCLASSW, WS_POPUP,
};

/// Shell registration key for file preview handlers.
const PREVIEW_HANDLER_KEY: &str = "{8895b1c6-b41f-4c1c-a562-0d564250836f}";

/// Posted to the host thread's message window when the container changed size.
const WM_OFFICE_RESIZE: u32 = WM_APP + 1;
/// Upper bound for creating the COM object and starting its preview.
const START_TIMEOUT: Duration = Duration::from_secs(20);
/// `STGM_READ`.
const STGM_READ: u32 = 0;

/// Shell preview handlers are initialised with a file path through this
/// interface; the windows crate does not generate it.
#[windows::core::interface("b7d14566-0509-4cce-a71f-0a554233bd9b")]
unsafe trait IInitializeWithFile: windows::core::IUnknown {
    fn Initialize(&self, file_path: PCWSTR, mode: u32) -> windows::core::HRESULT;
}

struct HostContext {
    handler: IPreviewHandler,
    container: HWND,
}

thread_local! {
    static HOST: RefCell<Option<HostContext>> = const { RefCell::new(None) };
}

static REGISTER_CLASS: Once = Once::new();

/// Starts a hosted preview for `path` inside `container` (a child window owned
/// by the UI thread) and returns the token used to resize or close it.
pub fn start(
    path: &Path,
    container: isize,
    width: i32,
    height: i32,
    generation: u64,
) -> Result<isize, String> {
    let path = path.to_path_buf();
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || host_thread(path, container, width, height, generation, sender));

    match receiver.recv_timeout(START_TIMEOUT) {
        Ok(result) => result,
        Err(_) => Err("系统预览处理器启动超时".to_string()),
    }
}

/// Asks the host thread to fit the preview to the container's new size.
pub fn resize(token: isize) {
    let window = HWND(token as *mut c_void);
    if !window.0.is_null() {
        unsafe {
            let _ = PostMessageW(Some(window), WM_OFFICE_RESIZE, WPARAM(0), LPARAM(0));
        }
    }
}

/// Tells the host thread to unload the preview handler and exit.
pub fn close(token: isize) {
    let window = HWND(token as *mut c_void);
    if !window.0.is_null() {
        unsafe {
            let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

fn host_thread(
    path: PathBuf,
    container: isize,
    width: i32,
    height: i32,
    generation: u64,
    sender: Sender<Result<isize, String>>,
) {
    if !crate::window::is_current(generation) {
        let _ = sender.send(Err("预览已取消".to_string()));
        return;
    }
    // SAFETY: this thread is the handler's apartment for its whole lifetime.
    unsafe {
        if let Err(error) = CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() {
            let _ = sender.send(Err(format!("初始化 COM 失败：{error}")));
            return;
        }
        if let Err(error) = run_host(&path, container, width, height, generation, &sender) {
            let _ = sender.send(Err(error));
        }
        CoUninitialize();
    }
}

unsafe fn run_host(
    path: &Path,
    container: isize,
    width: i32,
    height: i32,
    generation: u64,
    sender: &Sender<Result<isize, String>>,
) -> Result<(), String> {
    let module = GetModuleHandleW(None).map_err(|error| format!("取得模块句柄失败：{error}"))?;
    let instance = HINSTANCE(module.0);
    ensure_class(instance);

    let hidden = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        windows::core::w!("peekrs-office-host"),
        windows::core::w!(""),
        WS_POPUP,
        0,
        0,
        0,
        0,
        Some(HWND_MESSAGE_PARENT),
        None,
        Some(instance),
        None,
    )
    .map_err(|error| format!("创建托管消息窗口失败：{error}"))?;

    let handler = match create_handler(path) {
        Ok(handler) => handler,
        Err(error) => {
            let _ = DestroyWindow(hidden);
            return Err(error);
        }
    };
    if !crate::window::is_current(generation) {
        let _ = handler.Unload();
        let _ = DestroyWindow(hidden);
        return Err("预览已取消".to_string());
    }

    let container = HWND(container as *mut c_void);
    let rect = RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
    };
    if let Err(error) = handler.SetWindow(container, &rect) {
        let _ = handler.Unload();
        let _ = DestroyWindow(hidden);
        return Err(format!("预览处理器挂接窗口失败：{error}"));
    }
    if !crate::window::is_current(generation) {
        let _ = handler.Unload();
        let _ = DestroyWindow(hidden);
        return Err("预览已取消".to_string());
    }
    if let Err(error) = handler.DoPreview() {
        let _ = handler.Unload();
        let _ = DestroyWindow(hidden);
        return Err(format!("预览处理器启动失败：{error}"));
    }

    HOST.with(|slot| {
        *slot.borrow_mut() = Some(HostContext {
            handler: handler.clone(),
            container,
        });
    });

    if sender.send(Ok(hidden.0 as isize)).is_err() {
        // The caller gave up before the handler was ready.
        HOST.with(|slot| {
            *slot.borrow_mut() = None;
        });
        let _ = handler.Unload();
        let _ = DestroyWindow(hidden);
        return Ok(());
    }

    let mut message = MSG::default();
    while GetMessageW(&mut message, None, 0, 0).0 > 0 {
        let _ = TranslateMessage(&message);
        DispatchMessageW(&message);
    }

    HOST.with(|slot| {
        *slot.borrow_mut() = None;
    });
    let _ = handler.Unload();
    let _ = DestroyWindow(hidden);
    Ok(())
}

/// `HWND_MESSAGE` as a value: message-only windows have no parent but still
/// receive posted messages.
const HWND_MESSAGE_PARENT: HWND = HWND(-3isize as *mut c_void);

fn ensure_class(instance: HINSTANCE) {
    REGISTER_CLASS.call_once(|| {
        let class = WNDCLASSW {
            lpfnWndProc: Some(host_proc),
            hInstance: instance,
            lpszClassName: windows::core::w!("peekrs-office-host"),
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&class);
        }
    });
}

unsafe extern "system" fn host_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_OFFICE_RESIZE => {
            HOST.with(|slot| {
                if let Some(context) = slot.borrow().as_ref() {
                    let mut rect = RECT::default();
                    if GetClientRect(context.container, &mut rect).is_ok() {
                        let _ = context.handler.SetRect(&rect);
                    }
                }
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

/// Finds the registered preview handler for the file's extension and
/// initialises it with `path`.
fn create_handler(path: &Path) -> Result<IPreviewHandler, String> {
    let clsid =
        handler_clsid(path).ok_or_else(|| "系统没有为这个文件类型注册预览处理器".to_string())?;
    let handler: IPreviewHandler = unsafe {
        CoCreateInstance(&clsid, None::<&windows::core::IUnknown>, CLSCTX_SERVER)
            .map_err(|error| format!("创建预览处理器失败：{error}"))?
    };

    let wide = HSTRING::from(path.to_string_lossy().as_ref());
    let initialised = unsafe {
        match handler.cast::<IInitializeWithFile>() {
            Ok(initialiser) => initialiser
                .Initialize(PCWSTR(wide.as_ptr()), STGM_READ)
                .is_ok(),
            Err(_) => false,
        }
    };
    if initialised {
        return Ok(handler);
    }

    unsafe {
        if let Ok(persist) = handler.cast::<IPersistFile>() {
            if persist.Load(PCWSTR(wide.as_ptr()), STGM(0)).is_ok() {
                return Ok(handler);
            }
        }
    }

    Err("预览处理器不接受这个文件".to_string())
}

/// Reads the preview handler CLSID registered for the file's extension:
/// direct on the extension, through its ProgID, or through
/// `SystemFileAssociations`.
fn handler_clsid(path: &Path) -> Option<windows::core::GUID> {
    let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
    let extension_key = format!(".{extension}");

    let mut candidates = Vec::new();
    candidates.push(format!("{extension_key}\\ShellEx\\{PREVIEW_HANDLER_KEY}"));
    if let Some(progid) = registry_string(&extension_key) {
        candidates.push(format!("{progid}\\ShellEx\\{PREVIEW_HANDLER_KEY}"));
    }
    candidates.push(format!(
        "SystemFileAssociations\\{extension_key}\\ShellEx\\{PREVIEW_HANDLER_KEY}"
    ));

    for key in candidates {
        let Some(value) = registry_string(&key) else {
            continue;
        };
        let value = HSTRING::from(value.trim());
        if let Ok(clsid) = unsafe { CLSIDFromString(&value) } {
            return Some(clsid);
        }
    }
    None
}

/// Reads the default value of a `HKEY_CLASSES_ROOT` subkey.
fn registry_string(subkey: &str) -> Option<String> {
    let subkey = HSTRING::from(subkey);
    unsafe {
        let mut key = HKEY::default();
        let status = RegOpenKeyExW(HKEY_CLASSES_ROOT, &subkey, Some(0), KEY_READ, &mut key);
        if status.0 != 0 {
            return None;
        }

        let mut kind = REG_VALUE_TYPE::default();
        let mut size = 0u32;
        let status = RegQueryValueExW(key, None, None, Some(&mut kind), None, Some(&mut size));
        if status.0 != 0 || kind != REG_SZ || size == 0 {
            let _ = RegCloseKey(key);
            return None;
        }

        let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
        let status = RegQueryValueExW(
            key,
            None,
            None,
            Some(&mut kind),
            Some(buffer.as_mut_ptr() as *mut u8),
            Some(&mut size),
        );
        let _ = RegCloseKey(key);
        if status.0 != 0 {
            return None;
        }

        let length = (size as usize / 2).min(buffer.len());
        let mut text = String::from_utf16_lossy(&buffer[..length]);
        while text.ends_with('\0') {
            text.pop();
        }
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    }
}
