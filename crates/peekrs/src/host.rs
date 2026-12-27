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
    navigate: Option<unsafe extern "C" fn(*mut c_void, isize, i32) -> i32>,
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

/// Asks the plugin owning the hosted preview window to move through its own
/// history (`direction` -1 Back / +1 Forward). Returns true when the plugin
/// handled the step; false means the host should fall back to file navigation.
pub fn navigate_child(direction: i32) -> bool {
    let guard = CHILD.lock().unwrap_or_else(|error| error.into_inner());
    let Some(child) = guard.as_ref() else {
        return false;
    };
    let Some(navigate) = child.navigate else {
        return false;
    };
    // SAFETY: the callback and instance belong to a still-mapped plugin.
    unsafe { navigate(child.instance, child.hwnd, direction) == 1 }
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
    path: PathBuf,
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

    /// Loads plugins from a freshly installed package directory into the
    /// running host. Already-mapped DLLs are skipped so a repeated click does
    /// not create a second instance of the same plugin.
    pub fn load_installed(&mut self, directory: &Path) -> Result<usize, String> {
        let before = self.plugins.len();
        load_directory(directory, &mut self.plugins);
        let added = self.plugins.len() - before;
        if added > 0 {
            crate::log::write(&format!(
                "已在运行中加载插件：{}（共 {} 个）",
                plugin_summary(&self.plugins[before..]),
                self.plugins.len()
            ));
        }
        Ok(added)
    }

    /// Asks every plugin that claims the extension, in load order. `parent`
    /// is the host content container handed to plugins that return windows;
    /// `width` / `height` are the offered logical size and `dpi_scale` the
    /// monitor scale factor (1.0 = 96 dpi) the window is about to get.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        path: &Path,
        width: i32,
        height: i32,
        dpi_scale: f32,
        dark: bool,
        parent: isize,
        content_width: i32,
        content_height: i32,
    ) -> Option<Rendered> {
        let extension = extension_of(path)?;
        let utf16: Vec<u16> = path.as_os_str().encode_wide().collect();
        let request = PreviewRequest::new(&utf16, width, height, dpi_scale, dark).with_parent(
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
                        navigate: table.navigate,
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

    let mut candidates: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            // Installed `.peekrs` packages unpack into one sub directory each.
            if let Ok(inner) = std::fs::read_dir(&path) {
                for item in inner.flatten() {
                    let item = item.path();
                    if item
                        .extension()
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("dll"))
                    {
                        candidates.push(item);
                    }
                }
            }
        } else if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("dll"))
        {
            candidates.push(path);
        }
    }
    candidates.sort();

    let mut loaded: Vec<PathBuf> = out
        .iter()
        .map(|plugin| std::fs::canonicalize(&plugin.path).unwrap_or_else(|_| plugin.path.clone()))
        .collect();

    for candidate in candidates {
        let canonical = std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
        if loaded.contains(&canonical) {
            continue;
        }
        // SAFETY: loading an arbitrary library runs its initialisers; the folder
        // is the same trust level as the executable itself.
        match unsafe { load_plugin(&candidate) } {
            Ok(plugin) => {
                loaded.push(canonical);
                out.push(plugin);
            }
            Err(error) => crate::log::write(&format!("跳过插件 {}：{error}", candidate.display())),
        }
    }
}

unsafe fn load_plugin(path: &Path) -> Result<Plugin, String> {
    let library = Library::new(path).map_err(|error| format!("无法加载：{error}"))?;

    // Optional startup hook (currently WebView2 prewarming): plugins without
    // it simply don't export the symbol.
    type PrewarmFn = unsafe extern "C" fn();
    if let Ok(prewarm) = library.get::<PrewarmFn>(b"peekrs_plugin_prewarm_v1\0") {
        prewarm();
    }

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
        path: path.to_path_buf(),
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

/// Upper bound for a bitmap a plugin hands back. Same order of magnitude as
/// the built-in picture budget; a plugin should scale its output to the screen
/// instead of allocating a full-size copy of the source.
const MAX_PLUGIN_IMAGE_BYTES: u64 = 256 * 1024 * 1024;

/// Checks an image result's geometry before the host copies any pixels.
/// Returns the number of bytes the pixel buffer occupies.
fn plugin_image_bytes(width: i32, height: i32, stride: i32) -> Result<usize, &'static str> {
    if width <= 0 || height <= 0 || stride <= 0 {
        return Err("插件返回的图片尺寸无效。");
    }
    let Some(row) = width.checked_mul(4) else {
        return Err("插件返回的图片尺寸无效。");
    };
    if stride < row {
        return Err("插件返回的图片行跨度无效。");
    }
    let (width, height, stride) = (width as u64, height as u64, stride as u64);
    if !crate::render::image_fits_budget(width, height) {
        return Err("插件返回的图片超出预览内存预算。");
    }
    let Some(bytes) = stride.checked_mul(height) else {
        return Err("插件返回的图片超出预览内存预算。");
    };
    if bytes > MAX_PLUGIN_IMAGE_BYTES {
        return Err("插件返回的图片超出预览内存预算。");
    }
    Ok(bytes as usize)
}

/// Copies plugin pixels into a tightly packed buffer, dropping any padding
/// between rows so the rest of the window can assume `width * 4` per row.
fn copy_plugin_pixels(raw: Vec<u8>, width: i32, height: i32, stride: i32) -> Vec<u8> {
    let row = width as usize * 4;
    let stride = stride as usize;
    if stride == row {
        return raw;
    }
    let mut tight = Vec::with_capacity(row * height as usize);
    for y in 0..height as usize {
        let start = y * stride;
        tight.extend_from_slice(&raw[start..start + row]);
    }
    tight
}

fn convert(result: &PreviewResult) -> Option<Rendered> {
    match result.kind {
        kind::IMAGE if result.width > 0 && result.height > 0 && result.stride > 0 => {
            if let Err(message) = plugin_image_bytes(result.width, result.height, result.stride) {
                return Some(Rendered::Message(message.to_string()));
            }
            let raw = result.pixels_copy();
            if raw.is_empty() {
                return None;
            }
            let bgra = copy_plugin_pixels(raw, result.width, result.height, result.stride);
            Some(Rendered::Image {
                bgra,
                width: result.width,
                height: result.height,
                detail: None,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_normal_plugin_bitmaps() {
        assert_eq!(
            plugin_image_bytes(640, 480, 640 * 4).unwrap(),
            640 * 480 * 4
        );
        // Rows padded to a 4-byte boundary are fine as long as stride >= width*4.
        assert_eq!(plugin_image_bytes(100, 50, 400).unwrap(), 20_000);
        assert!(plugin_image_bytes(4096, 10240, 4096 * 4).is_ok()); // exactly 40 MP
    }

    #[test]
    fn rejects_oversized_or_malformed_plugin_bitmaps() {
        assert!(plugin_image_bytes(0, 100, 400).is_err());
        assert!(plugin_image_bytes(100, 100, 399).is_err());
        let huge = plugin_image_bytes(20_000, 20_000, 80_000);
        assert_eq!(huge.unwrap_err(), "插件返回的图片超出预览内存预算。");
        assert!(plugin_image_bytes(i32::MAX, i32::MAX, i32::MAX).is_err());
    }

    #[test]
    fn repacks_padded_rows_tightly() {
        // Two rows of two BGRA pixels with 4 bytes of padding after each row.
        let raw: Vec<u8> = (0..24).collect();
        let tight = copy_plugin_pixels(raw, 2, 2, 12);
        assert_eq!(
            tight,
            vec![0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15, 16, 17, 18, 19]
        );
        let tight_input = vec![9u8; 16];
        assert_eq!(
            copy_plugin_pixels(tight_input.clone(), 2, 2, 8),
            tight_input
        );
    }
}
