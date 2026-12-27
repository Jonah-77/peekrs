//! Word documents are exported to PDF with Word's own automation interface
//! and then shown through the normal PDF renderer. Word's shell preview
//! handler draws a borderless web layout (no paper size or page gaps), while
//! the exported PDF keeps the real page geometry and still uses the fonts and
//! layout of the Word document.
//!
//! A dedicated STA worker keeps one hidden `Word.Application` alive briefly so
//! that exporting another Word document takes a few hundred milliseconds
//! instead of starting Word again. After a short idle period, and when peekrs
//! shuts down, the hidden instance is quit so it does not keep memory around.
//! If Word is not installed or export fails for any reason, callers fall back
//! to the system preview handler.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use windows::core::{w, IUnknown, GUID, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::System::Com::{
    CLSIDFromProgID, CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, CLSCTX_SERVER,
    COINIT_APARTMENTTHREADED, DISPATCH_FLAGS, DISPATCH_METHOD, DISPATCH_PROPERTYGET,
    DISPATCH_PROPERTYPUT, DISPPARAMS, EXCEPINFO,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};
use windows::Win32::System::Variant::{VariantClear, VARIANT};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

use crate::render::Rendered;

const WORD_IDLE_SECONDS: u64 = 10;
const WORD_EXPORT_TIMEOUT: Duration = Duration::from_secs(45);
const CACHE_MAX_AGE_SECONDS: u64 = 14 * 24 * 60 * 60;
const CACHE_MAX_FILES: usize = 60;

/// One hidden Word automation instance plus the job object that guarantees
/// it cannot outlive peekrs if peekrs is terminated abruptly.
struct WordInstance {
    app: IDispatch,
    job: Option<HANDLE>,
}

enum Request {
    Export {
        source: PathBuf,
        output: PathBuf,
        reply: Sender<Result<(), String>>,
    },
    Shutdown {
        reply: Sender<()>,
    },
}

static WORKER: Mutex<Option<Sender<Request>>> = Mutex::new(None);

/// Creates the PDF preview for a Word file, or `None` when this is not a Word
/// file or Word is unavailable. The result is cached beside other peekrs
/// temporary data, keyed by the source path, size, modification time and a
/// SHA-256 of the file contents, so replacing a file without changing its size
/// or timestamp cannot reuse a stale PDF.
pub fn preview(path: &Path, index: usize) -> Option<Rendered> {
    if !is_word_path(path) {
        return None;
    }
    let cache = cache_path(path)?;
    let usable = cache
        .metadata()
        .map(|meta| meta.is_file() && meta.len() > 4096)
        .unwrap_or(false);
    if !usable {
        let started = Instant::now();
        let part = cache.with_extension(format!("{}.part", std::process::id()));
        let _ = fs::remove_file(&part);
        match export_with_worker(path, &part) {
            Ok(()) => {
                if let Err(error) = fs::rename(&part, &cache) {
                    let _ = fs::remove_file(&part);
                    crate::log::write(&format!("Word 导出：保存 PDF 缓存失败 {error}"));
                    return None;
                }
                crate::log::write(&format!(
                    "Word 导出：{} ms 生成纸张分页预览",
                    started.elapsed().as_millis()
                ));
                prune_cache(&cache);
            }
            Err(error) => {
                let _ = fs::remove_file(&part);
                crate::log::write(&format!("Word 导出失败，改用系统预览组件：{error}"));
                return None;
            }
        }
    }

    match crate::pdf::preview(&cache, index) {
        Some(rendered @ Rendered::Pdf { .. }) => Some(rendered),
        Some(Rendered::Message(message)) => {
            crate::log::write(&format!(
                "Word 导出 PDF 无法渲染，改用系统预览组件：{message}"
            ));
            None
        }
        _ => None,
    }
}

fn is_word_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "doc" | "docx" | "docm"
            )
        })
        .unwrap_or(false)
}

fn cache_path(path: &Path) -> Option<PathBuf> {
    let metadata = fs::metadata(path).ok()?;
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let mut file = fs::File::open(path).ok()?;
    let mut buffer = [0u8; 64 * 1024];
    let mut hasher = Sha256::new();
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    hasher.update(path.to_string_lossy().as_bytes());
    hasher.update(metadata.len().to_le_bytes());
    hasher.update(modified.to_le_bytes());
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let directory = std::env::temp_dir().join("peekrs-word-preview");
    fs::create_dir_all(&directory).ok()?;
    Some(directory.join(format!("{}.pdf", &digest[..24])))
}

fn export_with_worker(source: &Path, output: &Path) -> Result<(), String> {
    let mut guard = WORKER.lock().unwrap_or_else(|error| error.into_inner());
    if guard.is_none() {
        *guard = Some(spawn_worker());
    }
    let sender = guard.as_ref().ok_or("无法启动 Word 导出线程")?.clone();
    drop(guard);

    let (reply_tx, reply_rx) = mpsc::channel();
    sender
        .send(Request::Export {
            source: source.to_path_buf(),
            output: output.to_path_buf(),
            reply: reply_tx,
        })
        .map_err(|_| "Word 导出线程已退出".to_string())?;
    match reply_rx.recv_timeout(WORD_EXPORT_TIMEOUT) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => Err("Word 导出超时".to_string()),
        Err(RecvTimeoutError::Disconnected) => Err("Word 导出线程意外退出".to_string()),
    }
}

/// Quits the hidden Word instance and stops the export worker. Called when
/// peekrs is exiting so no document process outlives the previewer.
pub fn shutdown() {
    let sender = WORKER
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take();
    let Some(sender) = sender else {
        return;
    };
    let (reply_tx, reply_rx) = mpsc::channel();
    if sender.send(Request::Shutdown { reply: reply_tx }).is_ok() {
        let _ = reply_rx.recv_timeout(Duration::from_secs(3));
    }
}

fn spawn_worker() -> Sender<Request> {
    let (sender, receiver) = mpsc::channel::<Request>();
    let _ = thread::Builder::new()
        .name("peekrs-word-pdf".to_string())
        .spawn(move || worker_main(receiver));
    sender
}

fn worker_main(receiver: Receiver<Request>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok();
    }
    let mut word: Option<WordInstance> = None;
    loop {
        let request = if word.is_some() {
            match receiver.recv_timeout(Duration::from_secs(WORD_IDLE_SECONDS)) {
                Ok(request) => Some(request),
                Err(RecvTimeoutError::Timeout) => {
                    quit_word(&mut word);
                    None
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match receiver.recv() {
                Ok(request) => Some(request),
                Err(_) => break,
            }
        };
        let Some(request) = request else {
            continue;
        };
        match request {
            Request::Export {
                source,
                output,
                reply,
            } => {
                let result = export_one(&mut word, &source, &output);
                let _ = reply.send(result);
            }
            Request::Shutdown { reply } => {
                quit_word(&mut word);
                let _ = reply.send(());
                break;
            }
        }
    }
    quit_word(&mut word);
    unsafe {
        CoUninitialize();
    }
}

fn quit_word(word: &mut Option<WordInstance>) {
    let Some(instance) = word.take() else {
        return;
    };
    let mut quit_args = [VARIANT::from(0i32)];
    let _ = call(&instance.app, "Quit", DISPATCH_METHOD, &mut quit_args);
    drop(instance.app);
    if let Some(job) = instance.job {
        unsafe {
            let _ = CloseHandle(job);
        }
    }
}

fn export_one(word: &mut Option<WordInstance>, source: &Path, output: &Path) -> Result<(), String> {
    if word.is_none() {
        *word = Some(create_word()?);
    }
    let application = word.as_ref().ok_or("Word 未启动")?.app.clone();

    let mut documents_result = call(&application, "Documents", DISPATCH_PROPERTYGET, &mut [])?;
    let documents = take_dispatch(&mut documents_result)?;
    unsafe {
        let _ = VariantClear(&mut documents_result);
    }

    let source_text = source.to_string_lossy().to_string();
    let output_text = output.to_string_lossy().to_string();
    let mut open_args = [
        VARIANT::from(source_text.as_str()),
        VARIANT::from(false),
        VARIANT::from(true),
        VARIANT::from(false),
    ];
    let document_result = call(&documents, "Open", DISPATCH_METHOD, &mut open_args);
    let mut document_result = match document_result {
        Ok(result) => result,
        Err(error) => {
            // A broken hidden instance should not poison later previews.
            quit_word(word);
            return Err(format!("打开文档失败：{error}"));
        }
    };
    let document = match take_dispatch(&mut document_result) {
        Ok(document) => document,
        Err(error) => {
            unsafe {
                let _ = VariantClear(&mut document_result);
            }
            quit_word(word);
            return Err(format!("Word 未返回文档对象：{error}"));
        }
    };
    unsafe {
        let _ = VariantClear(&mut document_result);
    }
    attach_document_to_job(&document, word);

    let mut export_args = [
        VARIANT::from(output_text.as_str()),
        VARIANT::from(17i32), // wdExportFormatPDF
    ];
    let export_result = call(
        &document,
        "ExportAsFixedFormat",
        DISPATCH_METHOD,
        &mut export_args,
    );
    let mut close_args = [VARIANT::from(0i32)]; // wdDoNotSaveChanges
    let _ = call(&document, "Close", DISPATCH_METHOD, &mut close_args);
    drop(document);

    if let Err(error) = export_result {
        quit_word(word);
        return Err(format!("导出 PDF 失败：{error}"));
    }
    let metadata = fs::metadata(output).map_err(|error| format!("未生成 PDF：{error}"))?;
    if metadata.len() <= 1024 {
        quit_word(word);
        return Err("导出的 PDF 为空".to_string());
    }
    Ok(())
}

fn create_word() -> Result<WordInstance, String> {
    let application: IDispatch = unsafe {
        let clsid = CLSIDFromProgID(w!("Word.Application"))
            .map_err(|error| format!("未安装 Microsoft Word：{error}"))?;
        CoCreateInstance(&clsid, None::<&IUnknown>, CLSCTX_SERVER)
            .map_err(|error| format!("启动 Word 失败：{error}"))?
    };
    let _ = put_prop(&application, "Visible", VARIANT::from(false));
    let _ = put_prop(&application, "DisplayAlerts", VARIANT::from(0i32));
    let _ = put_prop(&application, "AutomationSecurity", VARIANT::from(3i32));
    Ok(WordInstance {
        app: application,
        job: None,
    })
}

/// Puts the hidden Word process into a kill-on-close job object, so even a
/// forced termination of peekrs cannot leave the 200 MB Word process behind.
/// A hidden Word only exposes its window handle on an open document, so this
/// is done once a document is available.
fn attach_document_to_job(document: &IDispatch, word: &mut Option<WordInstance>) {
    let Some(instance) = word.as_mut() else {
        return;
    };
    if instance.job.is_some() {
        return;
    }
    let Some(hwnd_value) = document_hwnd(document) else {
        return;
    };
    let Some((job, pid)) = create_kill_on_close_job(hwnd_value) else {
        return;
    };
    crate::log::write(&format!("Word 导出：隐藏 Word 进程 {pid} 已纳入自动回收"));
    instance.job = Some(job);
}

fn document_hwnd(document: &IDispatch) -> Option<i32> {
    unsafe {
        let mut window_result =
            call(document, "ActiveWindow", DISPATCH_PROPERTYGET, &mut []).ok()?;
        let window = IDispatch::try_from(&window_result).ok();
        let _ = VariantClear(&mut window_result);
        let window = window?;
        let mut hwnd_result = call(&window, "Hwnd", DISPATCH_PROPERTYGET, &mut []).ok()?;
        let hwnd_value = i32::try_from(&hwnd_result).unwrap_or(0);
        let _ = VariantClear(&mut hwnd_result);
        if hwnd_value == 0 {
            None
        } else {
            Some(hwnd_value)
        }
    }
}

fn create_kill_on_close_job(hwnd_value: i32) -> Option<(HANDLE, u32)> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(HWND(hwnd_value as *mut core::ffi::c_void), Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let job = CreateJobObjectW(None, PCWSTR::null()).ok()?;
        let mut information = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        information.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let configured = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &information as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if let Err(error) = configured {
            crate::log::write(&format!("Word 导出：配置自动清理任务失败：{error}"));
            let _ = CloseHandle(job);
            return None;
        }
        let process = match OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid) {
            Ok(process) => process,
            Err(error) => {
                crate::log::write(&format!(
                    "Word 导出：无法打开隐藏 Word 进程（{pid}）：{error}"
                ));
                let _ = CloseHandle(job);
                return None;
            }
        };
        let assigned = AssignProcessToJobObject(job, process);
        let _ = CloseHandle(process);
        if let Err(error) = assigned {
            crate::log::write(&format!(
                "Word 导出：隐藏 Word 进程未加入自动清理任务：{error}"
            ));
            let _ = CloseHandle(job);
            return None;
        }
        Some((job, pid))
    }
}

fn call(
    object: &IDispatch,
    name: &str,
    flags: DISPATCH_FLAGS,
    args: &mut [VARIANT],
) -> Result<VARIANT, String> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut member_id = 0i32;
    let null_guid = GUID::from_u128(0);
    let hr = unsafe {
        object.GetIDsOfNames(
            &null_guid,
            &[PCWSTR(wide.as_ptr())] as *const PCWSTR,
            1,
            0,
            &mut member_id,
        )
    };
    if hr.is_err() {
        return Err(format!("找不到成员 {name}：{hr:?}"));
    }

    args.reverse();
    let params = DISPPARAMS {
        rgvarg: if args.is_empty() {
            std::ptr::null_mut()
        } else {
            args.as_mut_ptr()
        },
        rgdispidNamedArgs: std::ptr::null_mut(),
        cArgs: args.len() as u32,
        cNamedArgs: 0,
    };
    let mut result = VARIANT::default();
    let mut exception = EXCEPINFO::default();
    let mut argument_error = 0u32;
    let hr = unsafe {
        object.Invoke(
            member_id,
            &null_guid,
            0,
            flags,
            &params,
            Some(&mut result),
            Some(&mut exception),
            Some(&mut argument_error),
        )
    };
    for argument in args.iter_mut() {
        unsafe {
            let _ = VariantClear(argument);
        }
    }
    if hr.is_err() {
        unsafe {
            let _ = VariantClear(&mut result);
        }
        return Err(format!(
            "{name} 调用失败：{hr:?}（参数位置 {argument_error}）"
        ));
    }
    Ok(result)
}

fn put_prop(object: &IDispatch, name: &str, mut value: VARIANT) -> Result<(), String> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut member_id = 0i32;
    let null_guid = GUID::from_u128(0);
    let hr = unsafe {
        object.GetIDsOfNames(
            &null_guid,
            &[PCWSTR(wide.as_ptr())] as *const PCWSTR,
            1,
            0,
            &mut member_id,
        )
    };
    if hr.is_err() {
        unsafe {
            let _ = VariantClear(&mut value);
        }
        return Err(format!("找不到属性 {name}：{hr:?}"));
    }
    let mut named_argument = -3i32; // DISPID_PROPERTYPUT
    let params = DISPPARAMS {
        rgvarg: &mut value,
        rgdispidNamedArgs: &mut named_argument,
        cArgs: 1,
        cNamedArgs: 1,
    };
    let mut exception = EXCEPINFO::default();
    let mut argument_error = 0u32;
    let hr = unsafe {
        object.Invoke(
            member_id,
            &null_guid,
            0,
            DISPATCH_PROPERTYPUT,
            &params,
            None,
            Some(&mut exception),
            Some(&mut argument_error),
        )
    };
    unsafe {
        let _ = VariantClear(&mut value);
    }
    if hr.is_err() {
        return Err(format!("设置属性 {name} 失败：{hr:?}"));
    }
    Ok(())
}

fn take_dispatch(value: &mut VARIANT) -> Result<IDispatch, String> {
    match IDispatch::try_from(&*value) {
        Ok(dispatch) => Ok(dispatch),
        Err(error) => Err(format!("返回值不是对象：{error}")),
    }
}

fn prune_cache(current: &Path) {
    let Some(directory) = current.parent() else {
        return;
    };
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let now = SystemTime::now();
    let mut files: Vec<(PathBuf, SystemTime, u64)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("pdf") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
        let age = now
            .duration_since(modified)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        if age > CACHE_MAX_AGE_SECONDS {
            let _ = fs::remove_file(&path);
            continue;
        }
        files.push((path, modified, metadata.len()));
    }
    if files.len() <= CACHE_MAX_FILES {
        return;
    }
    files.sort_by_key(|(_, modified, _)| *modified);
    let remove = files.len() - CACHE_MAX_FILES;
    for (path, _, _) in files.into_iter().take(remove) {
        if path != current {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::cache_path;
    use std::fs;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn cache_key_changes_when_content_changes_at_same_size_and_mtime() {
        let dir =
            std::env::temp_dir().join(format!("peekrs-word-cache-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let stamp = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let paths: Vec<_> = ["a.docx", "b.docx"]
            .iter()
            .map(|name| {
                let path = dir.join(name);
                fs::write(&path, b"same length!").unwrap();
                fs::File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(stamp)
                    .unwrap();
                path
            })
            .collect();

        let first = cache_path(&paths[0]).unwrap();
        assert_eq!(first, cache_path(&paths[0]).unwrap());
        assert_ne!(first, cache_path(&paths[1]).unwrap());

        // Same path, same size, same timestamp, different bytes.
        fs::write(&paths[0], b"diff length!").unwrap();
        fs::File::options()
            .write(true)
            .open(&paths[0])
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        assert_ne!(first, cache_path(&paths[0]).unwrap());

        let _ = fs::remove_dir_all(&dir);
    }
}
