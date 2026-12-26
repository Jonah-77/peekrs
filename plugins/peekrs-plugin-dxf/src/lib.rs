//! peekrs CAD plugin: a native 2D DXF / HP-GL/2 PLT drawing viewer.
//!
//! The parsers live in `parse.rs` and `plt.rs`; the shared GDI child window
//! lives in `view.rs`. The preview thread owns the window and its message
//! loop; `release_window` only posts a close message and returns, as required
//! by the plugin ABI.

mod parse;
mod plt;
mod view;

use std::ffi::c_void;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

use peekrs_abi::{rc, PluginVTable, PreviewRequest, PreviewResult};

/// The viewer currently on screen, so `release_window` can reach its thread.
struct Active {
    hwnd: isize,
    thread_id: u32,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

fn log(message: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("peekrs-dxf.log");
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{message}");
    }
}

unsafe extern "C" fn render(
    _instance: *mut c_void,
    request: *const PreviewRequest,
    result: *mut PreviewResult,
) -> i32 {
    let request = unsafe { &*request };
    let Some(path_string) = request.path_string() else {
        return rc::DECLINED;
    };
    let path = PathBuf::from(path_string);

    let fail = |message: String, result: *mut PreviewResult| -> i32 {
        log(&format!("render failed for {}: {message}", path.display()));
        unsafe {
            *result = PreviewResult::message(&message);
        }
        rc::OK
    };

    let is_plt = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("plt"));
    let kind = if is_plt { "PLT" } else { "DXF" };

    if request.parent_hwnd == 0 {
        return fail(format!("当前环境不支持 {kind} 图纸窗口预览"), result);
    }

    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => return fail(format!("无法读取 {kind} 文件：{error}"), result),
    };
    let parsed = match if is_plt {
        plt::parse_plt(&bytes)
    } else {
        parse::parse_dxf(&bytes)
    } {
        Ok(parsed) => parsed,
        Err(error) => return fail(format!("无法预览这张 {kind} 图纸：{error}"), result),
    };
    log(&format!(
        "render {} prims={} bounds={:?} warnings={:?}",
        path.display(),
        parsed.prims.len(),
        parsed.bounds,
        parsed.warnings
    ));

    let parent = request.parent_hwnd;
    let width = request.content_width.max(1);
    let height = request.content_height.max(1);
    let dark = request.dark != 0;
    let (sender, receiver) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("peekrs-dxf".to_string())
        .spawn(move || view::run(parsed, parent, width, height, dark, sender));

    if let Err(error) = spawned {
        return fail(format!("无法启动 DXF 预览线程（{error}）"), result);
    }

    match receiver.recv_timeout(Duration::from_secs(25)) {
        Ok(Ok((hwnd, thread_id))) => {
            *ACTIVE.lock().unwrap_or_else(|error| error.into_inner()) =
                Some(Active { hwnd, thread_id });
            unsafe {
                *result = PreviewResult::window(hwnd);
            }
            rc::OK
        }
        Ok(Err(message)) => fail(message, result),
        Err(_) => fail("DXF 图纸窗口启动超时".into(), result),
    }
}

unsafe extern "C" fn free_result(_instance: *mut c_void, result: *mut PreviewResult) {
    unsafe { peekrs_abi::free_owned(&mut *result) };
}

unsafe extern "C" fn release_window(_instance: *mut c_void, hwnd: isize) {
    let taken = {
        let mut active = ACTIVE.lock().unwrap_or_else(|error| error.into_inner());
        if active.as_ref().map(|entry| entry.hwnd) == Some(hwnd) {
            active.take()
        } else {
            None
        }
    };
    if let Some(active) = taken {
        view::close_thread(active.thread_id);
    }
}

/// `PluginVTable` holds raw pointers, so it cannot be `Sync` on its own; the
/// table is immutable after initialization.
struct Table(PluginVTable);
unsafe impl Sync for Table {}
unsafe impl Send for Table {}

static NAME: &[u8] = b"dxf\0";
static VERSION: &[u8] = b"1.0.2\0";
static EXTENSIONS: &[u8] = b";.dxf;.plt\0";
static TABLE: std::sync::OnceLock<Table> = std::sync::OnceLock::new();

fn table() -> &'static Table {
    TABLE.get_or_init(|| {
        Table(PluginVTable {
            name: NAME.as_ptr(),
            version: VERSION.as_ptr(),
            extensions: EXTENSIONS.as_ptr(),
            render: Some(render),
            free_result: Some(free_result),
            release_window: Some(release_window),
            ..PluginVTable::default()
        })
    })
}

#[no_mangle]
pub extern "C" fn peekrs_plugin_entry_v1() -> *const PluginVTable {
    &table().0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_dxf_and_plt_extensions() {
        let table = &table().0;
        assert!(table.is_compatible());
        assert!(table.claims(".dxf"));
        assert!(table.claims(".DXF"));
        assert!(table.claims(".plt"));
        assert!(table.claims(".PLT"));
        assert!(!table.claims(".dwg"));
    }
}
