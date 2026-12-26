//! peekrs 3D mesh plugin: STL, OBJ and 3MF preview.
//!
//! Parsers turn every supported format into a compact triangle soup, then the
//! shared native GDI child window renders it with a small software rasterizer.

mod mesh;
mod view;

use std::ffi::c_void;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

use peekrs_abi::{rc, PluginVTable, PreviewRequest, PreviewResult};

struct Active {
    hwnd: isize,
    thread_id: u32,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

fn log(message: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("peekrs-mesh3d.log");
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

    if request.parent_hwnd == 0 {
        return fail("当前环境不支持 3D 模型窗口预览".into(), result);
    }

    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => return fail(format!("无法读取 3D 模型文件：{error}"), result),
    };
    let model = match mesh::parse(&path, &bytes) {
        Ok(model) => model,
        Err(error) => return fail(format!("无法预览这个 3D 模型：{error}"), result),
    };
    log(&format!(
        "render {} format={} faces={} warnings={:?}",
        path.display(),
        model.format,
        model.triangle_count,
        model.warnings
    ));

    let parent = request.parent_hwnd;
    let width = request.content_width.max(1);
    let height = request.content_height.max(1);
    let dark = request.dark != 0;
    let (sender, receiver) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("peekrs-mesh3d".to_string())
        .spawn(move || view::run(model, parent, width, height, dark, sender));

    if let Err(error) = spawned {
        return fail(format!("无法启动 3D 模型预览线程（{error}）"), result);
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
        Err(_) => fail("3D 模型窗口启动超时".into(), result),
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

struct Table(PluginVTable);
unsafe impl Sync for Table {}
unsafe impl Send for Table {}

static NAME: &[u8] = b"mesh3d\0";
static VERSION: &[u8] = b"1.0.0\0";
static EXTENSIONS: &[u8] = b";.stl;.obj;.3mf\0";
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
    fn claims_mesh_extensions() {
        let table = &table().0;
        assert!(table.is_compatible());
        assert!(table.claims(".stl"));
        assert!(table.claims(".STL"));
        assert!(table.claims(".obj"));
        assert!(table.claims(".3mf"));
        assert!(!table.claims(".step"));
    }
}
