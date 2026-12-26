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
//! is closed. Missing registration, refused server or failed initialisation
//! are reported as `Err`; the caller shows that explanation instead of
//! shipping its own Office renderer.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, Once};
use std::thread;
use std::time::{Duration, Instant};

use windows::core::{IUnknown, Interface, GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{
    CLSIDFromString, CoCreateInstance, CoGetClassObject, CoInitializeEx, CoUninitialize,
    IClassFactory, IPersistFile, CLSCTX_LOCAL_SERVER, CLSCTX_SERVER, COINIT_APARTMENTTHREADED,
    STGM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER,
    KEY_READ, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::UI::Shell::IPreviewHandler;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    PostMessageW, PostQuitMessage, RegisterClassW, TranslateMessage, MSG, WINDOW_EX_STYLE, WM_APP,
    WM_CLOSE, WNDCLASSW, WS_POPUP,
};

/// Shell registration key for file preview handlers.
const PREVIEW_HANDLER_KEY: &str = "{8895b1c6-b41f-4c1c-a562-0d564250836f}";

/// Preview handler CLSIDs registered by Microsoft Office and WPS Office.
const MS_WORD_HANDLER: &str = "{84F66100-FF7C-4fb4-B0C0-02CD7FB668FE}";
const MS_EXCEL_HANDLER: &str = "{00020827-0000-0000-C000-000000000046}";
const MS_POWERPOINT_HANDLER: &str = "{65235197-874B-4A07-BDC5-E65EA825B718}";
const WPS_WORD_HANDLER: &str = "{0C7FEF07-DCD9-4120-9647-D1CE32F289CD}";
const WPS_EXCEL_HANDLER: &str = "{E260F96C-8EF4-4C24-A2B9-455F1D116531}";
const WPS_POWERPOINT_HANDLER: &str = "{A1BBCFD9-B54C-443D-BC56-0BC3840120DB}";

/// Posted to the host thread's message window when the container changed size.
const WM_OFFICE_RESIZE: u32 = WM_APP + 1;
/// Upper bound for creating the COM object and starting its preview. Long
/// enough for a cold Office/WPS start, short enough that a broken handler
/// cannot leave the preview stuck indefinitely.
const START_TIMEOUT: Duration = Duration::from_secs(12);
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

const MS_WORD_GUID: GUID = GUID::from_u128(0x84f66100_ff7c_4fb4_b0c0_02cd7fb668fe);
const MS_EXCEL_GUID: GUID = GUID::from_u128(0x00020827_0000_0000_c000_000000000046);
const MS_POWERPOINT_GUID: GUID = GUID::from_u128(0x65235197_874b_4a07_bdc5_e65ea825b718);

/// Commands accepted by the single persistent Office preview worker. Keeping
/// one STA alive for the whole process means cached `IClassFactory` pointers
/// stay usable in the same apartment (no marshalling needed), matching
/// QuickLook's static factory cache. Microsoft Office previewers are created
/// through these cached factories with `LockServer(true)` so Word/Excel/
/// PowerPoint stay warm between previews instead of a multi-second cold start.
/// WPS is deliberately not cached: its ET `/Preview -Embedding` server would
/// stay alive and could hijack later double-clicks.
enum WorkerRequest {
    Start {
        path: PathBuf,
        container: isize,
        width: i32,
        height: i32,
        generation: u64,
        reply: Sender<Result<isize, String>>,
        done: Sender<()>,
    },
    /// Start this worker's Microsoft Office preview server ahead of the first
    /// preview so Word/Excel/PowerPoint don't pay the cold start on first use.
    Prewarm,
    Shutdown {
        reply: Sender<()>,
    },
}

/// Each Microsoft Office preview server gets its own persistent STA worker.
/// One thread per type means prewarming Word never delays opening an Excel
/// file (and vice versa); every worker keeps its own cached `IClassFactory`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum OfficeKind {
    Excel,
    Word,
    PowerPoint,
    Other,
}

impl OfficeKind {
    fn clsid(self) -> Option<GUID> {
        match self {
            OfficeKind::Excel => Some(MS_EXCEL_GUID),
            OfficeKind::Word => Some(MS_WORD_GUID),
            OfficeKind::PowerPoint => Some(MS_POWERPOINT_GUID),
            OfficeKind::Other => None,
        }
    }

    fn key(self) -> &'static str {
        match self {
            OfficeKind::Excel => "excel",
            OfficeKind::Word => "word",
            OfficeKind::PowerPoint => "powerpoint",
            OfficeKind::Other => "other",
        }
    }

    fn label(self) -> &'static str {
        match self {
            OfficeKind::Excel => "Excel",
            OfficeKind::Word => "Word",
            OfficeKind::PowerPoint => "PowerPoint",
            OfficeKind::Other => "其他",
        }
    }
}

static OFFICE_WORKERS: Mutex<Option<HashMap<OfficeKind, Sender<WorkerRequest>>>> = Mutex::new(None);

fn is_cacheable_office(clsid: &GUID) -> bool {
    *clsid == MS_WORD_GUID || *clsid == MS_EXCEL_GUID || *clsid == MS_POWERPOINT_GUID
}

thread_local! {
    static OFFICE_FACTORIES: RefCell<HashMap<GUID, IClassFactory>> =
        RefCell::new(HashMap::new());
}

/// Completion receivers for live host threads, keyed by the hidden message
/// window handle used as the preview token. `close` waits on this so the
/// handler's `Unload` and COM release finish before the preview window hides
/// (or a detached pinned process exits). Without waiting, Office/WPS's
/// out-of-process preview server can keep the document open and hijack the
/// next double-click.
static COMPLETIONS: Mutex<Option<HashMap<isize, Receiver<()>>>> = Mutex::new(None);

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
    let (done_sender, done_receiver) = mpsc::channel();
    let kind = office_kind_for_path(&path);
    if kind != OfficeKind::Other {
        crate::config::remember_office_kind(kind.key());
    }
    let request = WorkerRequest::Start {
        path,
        container,
        width,
        height,
        generation,
        reply: sender,
        done: done_sender,
    };
    if send_to_worker(kind, request) != Ok(()) {
        return Err("Office 预览线程不可用".to_string());
    }

    let result = match receiver.recv_timeout(START_TIMEOUT) {
        Ok(result) => result,
        Err(_) => Err("系统预览处理器启动超时".to_string()),
    };
    if let Ok(token) = &result {
        if let Ok(mut map) = COMPLETIONS.lock() {
            map.get_or_insert_with(HashMap::new)
                .insert(*token, done_receiver);
        }
    }
    result
}

/// Starts the Word/Excel/PowerPoint preview servers in the background. Each
/// type has its own worker thread and is launched slightly after the previous
/// one so the three Office processes do not all cold-start at once. Does not
/// block the caller.
pub fn prewarm_kind(kind: &str) {
    let kind = match kind {
        "word" => OfficeKind::Word,
        "powerpoint" => OfficeKind::PowerPoint,
        _ => OfficeKind::Excel,
    };
    let _ = send_to_worker(kind, WorkerRequest::Prewarm);
}

pub fn prewarm_office() {
    thread::spawn(|| {
        for kind in [OfficeKind::Excel, OfficeKind::Word, OfficeKind::PowerPoint] {
            let _ = send_to_worker(kind, WorkerRequest::Prewarm);
            thread::sleep(Duration::from_millis(500));
        }
    });
}

fn office_kind_for_path(path: &Path) -> OfficeKind {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .as_deref()
    {
        Some("xlsx" | "xlsm" | "xlsb" | "xls" | "xltx" | "xltm" | "xlt" | "csv" | "ods" | "et") => {
            OfficeKind::Excel
        }
        Some("docx" | "docm" | "doc" | "dotx" | "dotm" | "dot" | "rtf" | "odt" | "wps") => {
            OfficeKind::Word
        }
        Some(
            "pptx" | "pptm" | "ppt" | "ppsx" | "ppsm" | "pps" | "potx" | "potm" | "pot" | "odp"
            | "dps",
        ) => OfficeKind::PowerPoint,
        _ => OfficeKind::Other,
    }
}

fn send_to_worker(kind: OfficeKind, request: WorkerRequest) -> Result<(), ()> {
    let mut guard = OFFICE_WORKERS.lock().map_err(|_| ())?;
    let workers = guard.get_or_insert_with(HashMap::new);
    workers.entry(kind).or_insert_with(|| {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || office_worker(receiver, kind));
        sender
    });
    let sender = workers.get(&kind).ok_or(())?.clone();
    match sender.send(request) {
        Ok(()) => Ok(()),
        Err(mpsc::SendError(request)) => {
            // Worker exited unexpectedly; start a fresh one.
            let (sender, receiver) = mpsc::channel();
            thread::spawn(move || office_worker(receiver, kind));
            workers.insert(kind, sender.clone());
            sender.send(request).map_err(|_| ())
        }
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

/// Releases cached Office factories and ends the persistent preview worker.
/// Call before the process exits so LockServer(true) does not leave a hidden
/// Word/Excel/PowerPoint preview process behind.
pub fn shutdown() {
    let tokens: Vec<isize> = COMPLETIONS
        .lock()
        .ok()
        .and_then(|mut map| {
            map.as_mut()
                .map(|map| map.drain().map(|(token, _)| token).collect())
        })
        .unwrap_or_default();
    for token in tokens {
        let window = HWND(token as *mut c_void);
        if !window.0.is_null() {
            unsafe {
                let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }

    let workers = OFFICE_WORKERS
        .lock()
        .ok()
        .and_then(|mut workers| workers.take())
        .unwrap_or_default();
    let mut receivers = Vec::new();
    for sender in workers.values() {
        let (reply, receiver) = mpsc::channel();
        if sender.send(WorkerRequest::Shutdown { reply }).is_ok() {
            receivers.push(receiver);
        }
    }
    let deadline = Instant::now() + Duration::from_millis(1500);
    for receiver in receivers {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let _ = receiver.recv_timeout(remaining);
    }
}

/// Tells the host thread to unload the preview handler and exit. Returns a
/// receiver that becomes ready after the handler's `Unload` and COM release
/// finish; resident windows can ignore it while a detached process waits
/// (pumping sent messages) before quitting so its COM server is released.
pub fn close(token: isize) -> Option<Receiver<()>> {
    let window = HWND(token as *mut c_void);
    if !window.0.is_null() {
        unsafe {
            let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    COMPLETIONS
        .lock()
        .ok()
        .and_then(|mut map| map.as_mut().and_then(|map| map.remove(&token)))
}

fn office_worker(receiver: Receiver<WorkerRequest>, kind: OfficeKind) {
    // SAFETY: this persistent thread is the handler apartment for the whole
    // process lifetime, so cached class factories remain valid in-apartment.
    unsafe {
        if let Err(error) = CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() {
            crate::log::write(&format!("Office 预览线程初始化 COM 失败：{error}"));
            while let Ok(request) = receiver.recv() {
                match request {
                    WorkerRequest::Start { reply, done, .. } => {
                        let _ = reply.send(Err(format!("初始化 COM 失败：{error}")));
                        let _ = done.send(());
                    }
                    WorkerRequest::Prewarm => {}
                    WorkerRequest::Shutdown { reply } => {
                        let _ = reply.send(());
                        break;
                    }
                }
            }
            return;
        }
        while let Ok(request) = receiver.recv() {
            match request {
                WorkerRequest::Start {
                    path,
                    container,
                    width,
                    height,
                    generation,
                    reply,
                    done,
                } => {
                    if !crate::window::is_current(generation) {
                        let _ = reply.send(Err("预览已取消".to_string()));
                        let _ = done.send(());
                        continue;
                    }
                    if let Err(error) =
                        run_host(&path, container, width, height, generation, &reply)
                    {
                        let _ = reply.send(Err(error));
                    }
                    let _ = done.send(());
                }
                WorkerRequest::Prewarm => {
                    if let Some(clsid) = kind.clsid() {
                        let started = Instant::now();
                        let warmed = create_cached_office_handler(&clsid).map(drop).is_some();
                        crate::log::write(&format!(
                            "Office 预览预热（{}）：{}，耗时 {:?}",
                            kind.label(),
                            if warmed { "完成" } else { "不可用" },
                            started.elapsed()
                        ));
                    }
                }
                WorkerRequest::Shutdown { reply } => {
                    // Balance LockServer(true) and drop cached factories so
                    // the warm Word/Excel/PowerPoint preview server can exit
                    // when peekrs itself is quitting.
                    OFFICE_FACTORIES.with(|cache| {
                        for (_, factory) in cache.borrow_mut().drain() {
                            let _ = factory.LockServer(false);
                        }
                    });
                    let _ = reply.send(());
                    break;
                }
            }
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

    let t0 = Instant::now();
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

    let t_created = t0.elapsed();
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
    let t_attached = t0.elapsed();
    if let Err(error) = handler.DoPreview() {
        let _ = handler.Unload();
        let _ = DestroyWindow(hidden);
        return Err(format!("预览处理器启动失败：{error}"));
    }
    crate::log::write(&format!(
        "Office 系统预览：创建 {:?}，挂接 {:?}，启动 {:?}：{path:?}",
        t_created,
        t_attached.saturating_sub(t_created),
        t0.elapsed().saturating_sub(t_attached),
    ));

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
    let t_unload = Instant::now();
    let _ = handler.Unload();
    crate::log::write(&format!("Office 预览已卸载 {:?}", t_unload.elapsed()));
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
        handler_clsid(path).ok_or_else(|| "没有找到可用的 Office/WPS 预览组件".to_string())?;
    let factory_started = Instant::now();
    let handler: IPreviewHandler = unsafe {
        let cached = if is_cacheable_office(&clsid) {
            create_cached_office_handler(&clsid)
        } else {
            None
        };
        match cached {
            Some(handler) => handler,
            None => CoCreateInstance(&clsid, None::<&IUnknown>, CLSCTX_SERVER)
                .map_err(|error| format!("创建预览处理器失败：{error}"))?,
        }
    };
    let factory_elapsed = factory_started.elapsed();

    let file_started = Instant::now();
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
        crate::log::write(&format!(
            "Office 预览准备：创建处理器 {:?}，加载文件 {:?}：{path:?}",
            factory_elapsed,
            file_started.elapsed()
        ));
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

/// Creates a preview handler through a cached out-of-process `IClassFactory`
/// (QuickLook's approach), falling back to `None` so the caller can use
/// `CoCreateInstance` for in-process handlers or when the server is missing.
unsafe fn create_cached_office_handler(clsid: &GUID) -> Option<IPreviewHandler> {
    let cached = OFFICE_FACTORIES.with(|cache| cache.borrow().get(clsid).cloned());
    if let Some(factory) = cached {
        if let Ok(handler) = factory.CreateInstance(None) {
            return Some(handler);
        }
        // The Office preview server likely exited; evict the stale factory.
        OFFICE_FACTORIES.with(|cache| {
            cache.borrow_mut().remove(clsid);
        });
    }

    let factory: IClassFactory =
        CoGetClassObject(clsid, CLSCTX_LOCAL_SERVER, None::<*const c_void>).ok()?;
    if let Err(error) = factory.LockServer(true) {
        crate::log::write(&format!("Office 预览服务 LockServer 失败：{error}"));
    }
    OFFICE_FACTORIES.with(|cache| {
        cache.borrow_mut().insert(*clsid, factory.clone());
    });
    factory.CreateInstance(None).ok()
}

/// ProgID of the program Windows currently uses to open `path` (if any).
pub fn default_program(path: &Path) -> Option<String> {
    let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
    default_progid(&extension)
}

/// Finds the registered preview handler for the file's extension.
///
/// Priority mirrors Explorer / QuickLook:
/// 1. The extension's own `ShellEx` preview handler (and the system-wide
///    `SystemFileAssociations` fallback). This is the handler Windows' preview
///    pane uses and the one QuickLook hosts.
/// 2. The default ProgID's `ShellEx` preview handler.
/// 3. Only when the system has no shell preview handler at all, map the
///    default application's command line to Microsoft Office / WPS Office.
///    WPS's `/Preview -Embedding` server can outlive our preview window and
///    hijack later double-clicks of spreadsheets, so the shell handler (MS
///    Office here) must always win when it is registered.
fn handler_clsid(path: &Path) -> Option<windows::core::GUID> {
    let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
    let extension_key = format!(".{extension}");

    for key in [
        format!("{extension_key}\\ShellEx\\{PREVIEW_HANDLER_KEY}"),
        format!("SystemFileAssociations\\{extension_key}\\ShellEx\\{PREVIEW_HANDLER_KEY}"),
    ] {
        if let Some(clsid) = handler_under(&key) {
            return Some(clsid);
        }
    }

    let progid = default_progid(&extension);
    if let Some(progid) = &progid {
        if let Some(clsid) = handler_under(&format!("{progid}\\ShellEx\\{PREVIEW_HANDLER_KEY}")) {
            return Some(clsid);
        }
        if let Some(command) = registry_string(
            HKEY_CLASSES_ROOT,
            &format!("{progid}\\shell\\open\\command"),
        ) {
            if let Some(id) = preview_clsid_for_command(&command) {
                if let Some(clsid) = parse_clsid(id) {
                    return Some(clsid);
                }
            }
        }
    }

    None
}

/// The user's explicit default program for `extension`, falling back to the
/// extension's `HKEY_CLASSES_ROOT` default value.
fn default_progid(extension: &str) -> Option<String> {
    let user_choice = format!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\.{extension}\\UserChoice"
    );
    registry_named_string(HKEY_CURRENT_USER, &user_choice, "ProgId")
        .or_else(|| registry_string(HKEY_CLASSES_ROOT, &format!(".{extension}")))
}

/// Reads a preview handler CLSID from a `ShellEx` key's default value.
fn handler_under(subkey: &str) -> Option<windows::core::GUID> {
    let value = registry_string(HKEY_CLASSES_ROOT, subkey)?;
    parse_clsid(value.trim())
}

fn parse_clsid(value: &str) -> Option<windows::core::GUID> {
    let value = HSTRING::from(value);
    unsafe { CLSIDFromString(&value) }.ok()
}

/// Maps the command line of the default application to its preview handler
/// CLSID. Only Microsoft Office and WPS Office preview handlers are known;
/// anything else falls through to the shell registration.
fn preview_clsid_for_command(command: &str) -> Option<&'static str> {
    let lower = command.to_ascii_lowercase().replace('/', "\\");
    if lower.contains("winword.exe") {
        Some(MS_WORD_HANDLER)
    } else if lower.contains("excel.exe") {
        Some(MS_EXCEL_HANDLER)
    } else if lower.contains("powerpnt.exe") {
        Some(MS_POWERPOINT_HANDLER)
    } else if lower.contains("wps.exe") {
        Some(WPS_WORD_HANDLER)
    } else if lower.contains("et.exe") {
        Some(WPS_EXCEL_HANDLER)
    } else if lower.contains("wpp.exe") {
        Some(WPS_POWERPOINT_HANDLER)
    } else {
        None
    }
}

/// Reads a string value from `root\subkey`; `None` means the key's default
/// value. `UserChoice` stores its ProgID in a named value, so both forms are
/// needed.
fn registry_string(root: HKEY, subkey: &str) -> Option<String> {
    unsafe {
        let mut key = HKEY::default();
        let subkey = HSTRING::from(subkey);
        let status = RegOpenKeyExW(root, &subkey, Some(0), KEY_READ, &mut key);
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

/// Reads a named string value (e.g. `UserChoice`'s `ProgId`).
fn registry_named_string(root: HKEY, subkey: &str, name: &str) -> Option<String> {
    unsafe {
        let subkey = HSTRING::from(subkey);
        let mut key = HKEY::default();
        let status = RegOpenKeyExW(root, &subkey, Some(0), KEY_READ, &mut key);
        if status.0 != 0 {
            return None;
        }
        let name = HSTRING::from(name);
        let mut kind = REG_VALUE_TYPE::default();
        let mut size = 0u32;
        let status = RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind),
            None,
            Some(&mut size),
        );
        if status.0 != 0 || kind != REG_SZ || size == 0 {
            let _ = RegCloseKey(key);
            return None;
        }
        let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
        let status = RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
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
        (!text.is_empty()).then_some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_default_office_apps_to_preview_handlers() {
        assert_eq!(
            preview_clsid_for_command(
                r#""C:\Program Files\Microsoft Office\root\Office16\WINWORD.EXE" "%1""#
            ),
            Some(MS_WORD_HANDLER)
        );
        assert_eq!(
            preview_clsid_for_command(
                r#""D:\Program Files (x86)\Microsoft Office\root\Office16\EXCEL.EXE" /e"%1""#
            ),
            Some(MS_EXCEL_HANDLER)
        );
        assert_eq!(
            preview_clsid_for_command(
                r#""C:\Program Files\Microsoft Office\root\Office16\POWERPNT.EXE" "%1""#
            ),
            Some(MS_POWERPOINT_HANDLER)
        );
        assert_eq!(
            preview_clsid_for_command(
                r#""D:\Program Files (x86)\WPS Office\11.8.6.8810\office6\wps.exe" "%1""#
            ),
            Some(WPS_WORD_HANDLER)
        );
        assert_eq!(
            preview_clsid_for_command(
                r#""D:\Program Files (x86)\WPS Office\11.8.6.8810\office6\et.exe" "%1""#
            ),
            Some(WPS_EXCEL_HANDLER)
        );
        assert_eq!(
            preview_clsid_for_command(
                r#""D:\Program Files (x86)\WPS Office\11.8.6.8810\office6\wpp.exe" "%1""#
            ),
            Some(WPS_POWERPOINT_HANDLER)
        );
        assert_eq!(
            preview_clsid_for_command(r#""C:\LibreOffice\soffice.exe" "%1""#),
            None
        );
    }

    #[test]
    fn routes_wps_extensions_to_office_workers() {
        assert_eq!(
            office_kind_for_path(std::path::Path::new("报告.WPS")),
            OfficeKind::Word
        );
        assert_eq!(
            office_kind_for_path(std::path::Path::new("台账.et")),
            OfficeKind::Excel
        );
        assert_eq!(
            office_kind_for_path(std::path::Path::new("汇报.dps")),
            OfficeKind::PowerPoint
        );
        assert_eq!(
            office_kind_for_path(std::path::Path::new("model.stl")),
            OfficeKind::Other
        );
    }
}
