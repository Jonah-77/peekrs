//! Plugin discovery and dispatch.
//!
//! Plugins are `cdylib`s exporting `peekrs_plugin_entry_v1`. They are looked up
//! in, in this order:
//!
//! 1. `<exe dir>\plugins\*.dll` - portable / development layout;
//! 2. `%LOCALAPPDATA%\peekrs\plugins\*.dll` - per-user installs.
//!
//! A library stays mapped for the whole process, so plugin statics are stable;
//! if a plugin advertises an ABI revision this build does not know, it is
//! skipped instead of guessed at.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use libloading::{Library, Symbol};
use peekrs_abi::{kind, rc, EntryFn, PluginVTable, PreviewRequest, PreviewResult, ENTRY_SYMBOL};

use crate::render::Rendered;

/// The plugin window currently on screen, remembered outside `Host` so the UI
/// thread can release it while the worker thread is busy rendering the next
/// file (holding `Host`'s lock for the length of a conversion).
struct ChildWindow {
    hwnd: isize,
    release: Option<unsafe extern "C" fn(*mut c_void, isize)>,
    instance: *mut c_void,
}

// SAFETY: the plugin library stays mapped for the life of the process, so the
// callback and the instance pointer remain valid; calls are serialised by the
// mutex.
unsafe impl Send for ChildWindow {}

static CHILD: Mutex<Option<ChildWindow>> = Mutex::new(None);

/// Tells the plugin that owned `hwnd` that its window left the screen.
pub fn release_window(hwnd: isize) {
    let taken = {
        let mut slot = CHILD.lock().unwrap_or_else(|error| error.into_inner());
        if slot.as_ref().map(|child| child.hwnd) == Some(hwnd) {
            slot.take()
        } else {
            None
        }
    };

    if let Some(child) = taken {
        if let Some(release) = child.release {
            // SAFETY: the closure came from a plugin whose library is still
            // loaded, with the instance that plugin returned from `create`.
            unsafe { release(child.instance, hwnd) };
        }
    }
}

pub struct Host {
    plugins: Vec<Plugin>,
}

// The host is moved to the caller's thread once; rendering itself is serialised
// by the window's render lock, so the raw table pointers are never touched by
// two threads at the same time.
unsafe impl Send for Host {}

struct Plugin {
    name: String,
    version: String,
    extensions: Vec<String>,
    table: *const PluginVTable,
    instance: *mut c_void,
    // Kept last so the library outlives the pointers into it.
    _library: Library,
}

impl Host {
    pub fn load() -> Host {
        let mut plugins = Vec::new();
        for directory in plugin_directories() {
            load_directory(&directory, &mut plugins);
        }
        crate::log::write(&format!(
            "已加载 {} 个插件：{}",
            plugins.len(),
            plugin_summary(&plugins)
        ));
        Host { plugins }
    }

    /// Asks every plugin that claims the extension, in load order. `parent`
    /// is the host content container handed to plugins that return windows.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        path: &Path,
        width: i32,
        height: i32,
        dark: bool,
        parent: isize,
        content_width: i32,
        content_height: i32,
    ) -> Option<Rendered> {
        let extension = extension_of(path)?;
        let utf16: Vec<u16> = path.as_os_str().encode_wide().collect();
        let request = PreviewRequest::new(&utf16, width, height, 1.0, dark).with_parent(
            parent,
            content_width,
            content_height,
        );

        for plugin in &self.plugins {
            if !plugin
                .extensions
                .iter()
                .any(|claimed| claimed == &extension)
            {
                continue;
            }

            // SAFETY: the table and instance belong to a library that is still
            // mapped, and `request` outlives the call.
            match unsafe { plugin.render(&request) } {
                Some(Rendered::Hwnd { hwnd }) => {
                    let table = unsafe { &*plugin.table };
                    *CHILD.lock().unwrap_or_else(|error| error.into_inner()) = Some(ChildWindow {
                        hwnd,
                        release: table.release_window,
                        instance: plugin.instance,
                    });
                    return Some(Rendered::Hwnd { hwnd });
                }
                Some(rendered) => return Some(rendered),
                None => continue,
            }
        }

        None
    }
}

fn plugin_summary(plugins: &[Plugin]) -> String {
    if plugins.is_empty() {
        return "（无）".to_string();
    }
    plugins
        .iter()
        .map(|plugin| format!("{} {}", plugin.name, plugin.version))
        .collect::<Vec<_>>()
        .join(", ")
}

fn extension_of(path: &Path) -> Option<String> {
    let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
    if extension.is_empty() {
        None
    } else {
        Some(format!(".{extension}"))
    }
}

fn plugin_directories() -> Vec<PathBuf> {
    let mut directories = Vec::new();

    if let Ok(exe) = std::env::current_exe() {
        if let Some(folder) = exe.parent() {
            directories.push(folder.join("plugins"));
        }
    }

    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        directories.push(PathBuf::from(local).join("peekrs").join("plugins"));
    }

    directories
}

fn load_directory(directory: &Path, out: &mut Vec<Plugin>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };

    let mut candidates: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .map(|extension| extension.eq_ignore_ascii_case("dll"))
                .unwrap_or(false)
        })
        .collect();
    candidates.sort();

    for candidate in candidates {
        // SAFETY: loading an arbitrary library runs its initialisers; the folder
        // is the same trust level as the executable itself.
        match unsafe { load_plugin(&candidate) } {
            Ok(plugin) => out.push(plugin),
            Err(error) => crate::log::write(&format!("跳过插件 {}：{error}", candidate.display())),
        }
    }
}

unsafe fn load_plugin(path: &Path) -> Result<Plugin, String> {
    let library = Library::new(path).map_err(|error| format!("无法加载：{error}"))?;

    let entry: Symbol<EntryFn> = library
        .get(ENTRY_SYMBOL)
        .map_err(|error| format!("缺少 peekrs_plugin_entry_v1：{error}"))?;

    let table = entry();
    if table.is_null() {
        return Err("入口函数返回了空表".to_string());
    }

    let table_ref = &*table;
    if !table_ref.is_compatible() {
        return Err(format!(
            "ABI 不兼容（插件 ABI {}，本程序 ABI {}）",
            table_ref.abi_version,
            peekrs_abi::ABI_VERSION
        ));
    }

    let instance = table_ref
        .create
        .map(|create| create())
        .unwrap_or(std::ptr::null_mut());

    Ok(Plugin {
        name: table_ref.name_string(),
        version: table_ref.version_string(),
        extensions: table_ref.extension_list(),
        table,
        instance,
        _library: library,
    })
}

impl Plugin {
    unsafe fn render(&self, request: &PreviewRequest) -> Option<Rendered> {
        let table = &*self.table;
        let render = table.render?;
        let free = table.free_result?;

        let mut result = PreviewResult::new();
        let code = render(self.instance, request as *const PreviewRequest, &mut result);
        let rendered = if code == rc::OK {
            convert(&result)
        } else {
            None
        };

        free(self.instance, &mut result);
        rendered
    }
}

fn convert(result: &PreviewResult) -> Option<Rendered> {
    match result.kind {
        kind::IMAGE if result.width > 0 && result.height > 0 && result.stride > 0 => {
            let bgra = result.pixels_copy();
            if bgra.is_empty() {
                return None;
            }
            Some(Rendered::Image {
                bgra,
                width: result.width,
                height: result.height,
            })
        }
        kind::TEXT => result.text_string().map(Rendered::Text),
        kind::HWND if result.hwnd != 0 => Some(Rendered::Hwnd { hwnd: result.hwnd }),
        _ => result
            .error_string()
            .map(Rendered::Message)
            .filter(|_| !result.error.is_null()),
    }
}
