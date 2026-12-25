//! peekrs plugin ABI, version 1.
//!
//! A plugin is a `cdylib` exporting exactly one symbol:
//!
//! ```ignore
//! #[no_mangle]
//! pub extern "C" fn peekrs_plugin_entry_v1() -> *const PluginVTable
//! ```
//!
//! The host loads the library, reads the table, and keeps the library mapped for
//! the whole process lifetime, so a plugin may keep static state of its own.
//!
//! # Ownership rules
//!
//! Everything that crosses the boundary belongs to the side that allocated it:
//!
//! * the host owns `PreviewRequest` and the `path` buffer behind it; the pointer
//!   is only valid for the duration of the `render` call;
//! * the plugin owns `PreviewResult::pixels`, `text`, `title` and `error`, and
//!   must release them inside [`free_result`] - the host calls it as soon as it
//!   has copied what it needs.
//!
//! Freeing memory in the wrong module would run the wrong allocator, which is
//! why the free function lives in the plugin (it is monomorphised into the
//! plugin's binary) rather than in the host.
//!
//! # Versioning
//!
//! Every struct starts with a `struct_size` and carries [`ABI_VERSION`]. The
//! host rejects a table whose version differs from its own, and both sides must
//! only read fields that fit inside the reported `struct_size`. New fields are
//! appended, `reserved` slots are consumed first, and existing field meaning is
//! never changed - that is what keeps v1 plugins loadable by later hosts.

#![deny(missing_docs)]

use core::ffi::c_void;
use core::ptr;
use std::alloc::{alloc, dealloc, Layout};

/// ABI revision implemented by this crate.
pub const ABI_VERSION: u32 = 1;

/// Name of the single exported entry point of a plugin library.
pub const ENTRY_SYMBOL: &[u8] = b"peekrs_plugin_entry_v1\0";

/// Values for [`PreviewResult::kind`].
pub mod kind {
    /// Nothing to show; `error` may explain why.
    pub const NONE: u32 = 0;
    /// BGRA8 pixels, top-down, `stride` bytes per row.
    pub const IMAGE: u32 = 1;
    /// Plain text; the host picks the font and handles scrolling.
    pub const TEXT: u32 = 2;
    /// A child window created by the plugin (typically under
    /// [`PreviewRequest::parent_hwnd`]). The host shows the container while
    /// the result is on screen and calls [`PluginVTable::release_window`] when
    /// the preview closes or is replaced.
    pub const HWND: u32 = 3;
}

/// Return codes for [`PluginVTable::render`].
pub mod rc {
    /// The plugin rendered something into the result.
    pub const OK: i32 = 0;
    /// The plugin does not want this file after all; the host moves on.
    pub const DECLINED: i32 = 1;
    /// Rendering failed; `PreviewResult::error` may carry a message.
    pub const FAILED: i32 = -1;
}

/// What the host asks a plugin to render.
#[repr(C)]
pub struct PreviewRequest {
    /// `size_of::<PreviewRequest>()` at the caller's ABI revision.
    pub struct_size: u32,
    /// Always [`ABI_VERSION`] of the caller.
    pub abi_version: u32,
    /// UTF-16, *not* NUL terminated; see `path_len`.
    pub path: *const u16,
    /// Number of UTF-16 code units in `path`.
    pub path_len: u32,
    /// Width the host can offer, in logical pixels.
    pub width: i32,
    /// Height the host can offer, in logical pixels.
    pub height: i32,
    /// Monitor scale factor (1.0 = 96 dpi).
    pub dpi_scale: f32,
    /// 1 when the host is using a dark theme.
    pub dark: u32,
    /// `HWND` of the host's content container, or 0 when the host cannot host
    /// a child window right now. A plugin that wants to return
    /// [`kind::HWND`] must create its window as a child of this one: the host
    /// owns it, keeps it sized to the content area and shows/hides it.
    ///
    /// The container belongs to the host's UI thread; a plugin may create a
    /// child window under it from its own thread and must respond to
    /// `WM_SIZE` on that child.
    pub parent_hwnd: isize,
    /// Client width of `parent_hwnd`, in physical pixels (0 without a parent).
    pub content_width: i32,
    /// Client height of `parent_hwnd`, in physical pixels.
    pub content_height: i32,
}

impl PreviewRequest {
    /// Builds a request that borrows `path` for the duration of the call.
    ///
    /// Used by the host, and by tests that drive a plugin directly.
    pub fn new(path: &[u16], width: i32, height: i32, dpi_scale: f32, dark: bool) -> Self {
        PreviewRequest {
            struct_size: core::mem::size_of::<PreviewRequest>() as u32,
            abi_version: ABI_VERSION,
            path: path.as_ptr(),
            path_len: path.len() as u32,
            width,
            height,
            dpi_scale,
            dark: u32::from(dark),
            parent_hwnd: 0,
            content_width: 0,
            content_height: 0,
        }
    }

    /// Attaches the host content container and its pixel size, telling the
    /// plugin it may return a [`kind::HWND`] result.
    pub fn with_parent(mut self, parent_hwnd: isize, width: i32, height: i32) -> Self {
        self.parent_hwnd = parent_hwnd;
        self.content_width = width;
        self.content_height = height;
        self
    }

    /// The requested path as a `String`.
    pub fn path_string(&self) -> Option<String> {
        if self.path.is_null() || self.path_len == 0 {
            return None;
        }
        // SAFETY: the host guarantees `path_len` valid code units for the call.
        let units = unsafe { core::slice::from_raw_parts(self.path, self.path_len as usize) };
        Some(String::from_utf16_lossy(units))
    }
}

/// What a plugin hands back.
///
/// Zeroed memory means "nothing"; always start from [`PreviewResult::new`] or
/// one of the constructors below.
#[repr(C)]
pub struct PreviewResult {
    /// `size_of::<PreviewResult>()` at the plugin's ABI revision.
    pub struct_size: u32,
    /// One of [`kind`].
    pub kind: u32,
    /// Pixel width, or 0.
    pub width: i32,
    /// Pixel height, or 0.
    pub height: i32,
    /// Bytes per row of `pixels`.
    pub stride: i32,
    /// Owned BGRA8 buffer, `stride * height` bytes.
    pub pixels: *mut u8,
    /// Owned NUL terminated UTF-16 body.
    pub text: *mut u16,
    /// Owned NUL terminated UTF-16 window title.
    pub title: *mut u16,
    /// Owned NUL terminated UTF-16 error message.
    pub error: *mut u16,
    /// [`kind::HWND`]: the child window the plugin put into the host's
    /// container. Everything else: 0.
    pub hwnd: isize,
    /// Padding for future fields.
    pub reserved: [u32; 4],
}

impl Default for PreviewResult {
    fn default() -> Self {
        PreviewResult {
            struct_size: core::mem::size_of::<PreviewResult>() as u32,
            kind: kind::NONE,
            width: 0,
            height: 0,
            stride: 0,
            pixels: ptr::null_mut(),
            text: ptr::null_mut(),
            title: ptr::null_mut(),
            error: ptr::null_mut(),
            hwnd: 0,
            reserved: [0; 4],
        }
    }
}

impl PreviewResult {
    /// An empty result, ready to be filled in.
    pub fn new() -> Self {
        Self::default()
    }

    /// Wraps a tightly packed BGRA8 image.
    ///
    /// `bgra.len()` must be `width * height * 4`; anything else is clamped by
    /// the receiver, so plugins should keep the two consistent.
    pub fn image(width: i32, height: i32, bgra: &[u8]) -> Self {
        let stride = width.max(0) * 4;
        let needed = (stride * height.max(0)) as usize;
        let copy = &bgra[..bgra.len().min(needed)];

        PreviewResult {
            kind: kind::IMAGE,
            width,
            height,
            stride,
            pixels: leak_bytes(copy),
            ..Self::default()
        }
    }

    /// A plain text body.
    pub fn text(body: &str) -> Self {
        PreviewResult {
            kind: kind::TEXT,
            text: leak_utf16(body),
            ..Self::default()
        }
    }

    /// A message the host shows verbatim, e.g. "this file has no thumbnail".
    pub fn message(body: &str) -> Self {
        PreviewResult {
            error: leak_utf16(body),
            ..Self::default()
        }
    }

    /// A child window the plugin created for this preview. The window must be
    /// alive until the host calls [`PluginVTable::release_window`].
    pub fn window(hwnd: isize) -> Self {
        PreviewResult {
            kind: kind::HWND,
            hwnd,
            ..Self::default()
        }
    }

    /// Sets the window title shown above a text preview.
    pub fn with_title(mut self, title: &str) -> Self {
        self.title = leak_utf16(title);
        self
    }

    /// Reads `text` back as a `String` (host side helper).
    pub fn text_string(&self) -> Option<String> {
        unsafe { read_utf16(self.text) }
    }

    /// Reads `title` back as a `String` (host side helper).
    pub fn title_string(&self) -> Option<String> {
        unsafe { read_utf16(self.title) }
    }

    /// Reads `error` back as a `String` (host side helper).
    pub fn error_string(&self) -> Option<String> {
        unsafe { read_utf16(self.error) }
    }

    /// Copies out the pixel buffer as tightly packed BGRA8 (host side helper).
    pub fn pixels_copy(&self) -> Vec<u8> {
        if self.pixels.is_null() || self.stride <= 0 || self.height <= 0 {
            return Vec::new();
        }
        let len = self.stride as usize * self.height as usize;
        // SAFETY: the plugin promised `stride * height` bytes behind `pixels`.
        let slice = unsafe { core::slice::from_raw_parts(self.pixels, len) };
        slice.to_vec()
    }
}

/// Releases everything a plugin allocated for `result`.
///
/// MUST be called from the plugin that produced the result: the code below is
/// compiled into the plugin's binary, so `dealloc` resolves to the plugin's
/// allocator. Call it once per result, then zero the struct.
///
/// # Safety
///
/// `result` must be a result produced by that same plugin.
pub unsafe fn free_owned(result: &mut PreviewResult) {
    if !result.pixels.is_null() && result.stride > 0 && result.height > 0 {
        let len = result.stride as usize * result.height as usize;
        dealloc(result.pixels, Layout::array::<u8>(len).expect("layout"));
        result.pixels = ptr::null_mut();
    }

    for slot in [&mut result.text, &mut result.title, &mut result.error] {
        if slot.is_null() {
            continue;
        }
        let units = utf16_len(*slot) + 1;
        dealloc(
            *slot as *mut u8,
            Layout::array::<u16>(units).expect("layout"),
        );
        *slot = ptr::null_mut();
    }

    result.kind = kind::NONE;
    result.width = 0;
    result.height = 0;
    result.stride = 0;
    result.hwnd = 0;
}

/// The plugin's function table.
///
/// Fill in everything up to `free_result`; leave the rest zeroed.
#[repr(C)]
pub struct PluginVTable {
    /// `size_of::<PluginVTable>()` compiled into the plugin.
    pub struct_size: u32,
    /// [`ABI_VERSION`] the plugin was built against.
    pub abi_version: u32,
    /// UTF-8, NUL terminated, e.g. `b"torrent\0"`.
    pub name: *const u8,
    /// UTF-8, NUL terminated, e.g. `b"0.1.0\0"`.
    pub version: *const u8,
    /// Semicolon separated lower-case extensions, e.g. `b";.torrent;.magnet\0"`.
    pub extensions: *const u8,
    /// Called once when the plugin instance is created; may be `None`.
    pub create: Option<unsafe extern "C" fn() -> *mut c_void>,
    /// Called once before the library is dropped; may be `None`.
    pub destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Cheap filter run before `render`; return 1 to accept, 0 to decline.
    pub can_handle: Option<unsafe extern "C" fn(*mut c_void, *const u16) -> i32>,
    /// Does the actual work.
    pub render:
        Option<unsafe extern "C" fn(*mut c_void, *const PreviewRequest, *mut PreviewResult) -> i32>,
    /// Frees a result produced by `render`; almost always
    /// `Some(|_, r| peekrs_abi::free_owned(&mut *r))`.
    pub free_result: Option<unsafe extern "C" fn(*mut c_void, *mut PreviewResult)>,
    /// Called when a [`kind::HWND`] result is no longer on screen (the preview
    /// was closed, replaced by another file, or superseded by a newer render).
    /// The plugin must tear down the window it returned - destroying it from
    /// its own thread, stopping whatever renders into it.
    ///
    /// The call arrives on the host's UI thread, so keep it short: signal your
    /// own thread and return. A result replaces any previous one, so at most
    /// one window per plugin is alive at a time. May be `None` when the plugin
    /// never returns HWND results.
    pub release_window: Option<unsafe extern "C" fn(*mut c_void, isize)>,
    /// Optional in-view history navigation for a hosted [`kind::HWND`] window.
    /// `direction` is -1 for Back and +1 for Forward. Return 1 when the plugin
    /// itself moved (for example WebView2's own page history), 0 when it has
    /// no in-view history left and the host should navigate its file history.
    pub navigate: Option<unsafe extern "C" fn(*mut c_void, isize, i32) -> i32>,
    /// Padding for future entries.
    pub reserved: [usize; 2],
}

impl Default for PluginVTable {
    fn default() -> Self {
        PluginVTable {
            struct_size: core::mem::size_of::<PluginVTable>() as u32,
            abi_version: ABI_VERSION,
            name: ptr::null(),
            version: ptr::null(),
            extensions: ptr::null(),
            create: None,
            destroy: None,
            can_handle: None,
            render: None,
            free_result: None,
            release_window: None,
            navigate: None,
            reserved: [0; 2],
        }
    }
}

impl PluginVTable {
    /// Whether a host built against this crate can talk to the table.
    pub fn is_compatible(&self) -> bool {
        self.abi_version == ABI_VERSION
            && self.struct_size as usize >= core::mem::size_of::<PluginVTable>()
            && !self.name.is_null()
            && !self.extensions.is_null()
            && self.render.is_some()
            && self.free_result.is_some()
    }

    /// Plugin name, for logs.
    pub fn name_string(&self) -> String {
        unsafe { read_cstr(self.name) }.unwrap_or_else(|| "unnamed".to_string())
    }

    /// Plugin version, for logs.
    pub fn version_string(&self) -> String {
        unsafe { read_cstr(self.version) }.unwrap_or_default()
    }

    /// Extensions this plugin claims, lower-case and dot prefixed.
    pub fn extension_list(&self) -> Vec<String> {
        let raw = unsafe { read_cstr(self.extensions) }.unwrap_or_default();
        raw.split(';')
            .map(|part| part.trim().to_ascii_lowercase())
            .filter(|part| part.starts_with('.') && part.len() > 1)
            .collect()
    }

    /// Whether `extension` (dot prefixed, any case) is claimed.
    pub fn claims(&self, extension: &str) -> bool {
        self.extension_list()
            .iter()
            .any(|claimed| claimed.eq_ignore_ascii_case(extension))
    }
}

/// Signature of the single exported symbol.
pub type EntryFn = unsafe extern "C" fn() -> *const PluginVTable;

fn leak_bytes(bytes: &[u8]) -> *mut u8 {
    if bytes.is_empty() {
        return ptr::null_mut();
    }
    unsafe {
        let layout = Layout::array::<u8>(bytes.len()).expect("layout");
        let buffer = alloc(layout);
        if buffer.is_null() {
            return ptr::null_mut();
        }
        ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len());
        buffer
    }
}

fn leak_utf16(text: &str) -> *mut u16 {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    units.push(0);

    unsafe {
        let layout = Layout::array::<u16>(units.len()).expect("layout");
        let buffer = alloc(layout) as *mut u16;
        if buffer.is_null() {
            return ptr::null_mut();
        }
        ptr::copy_nonoverlapping(units.as_ptr(), buffer, units.len());
        buffer
    }
}

unsafe fn utf16_len(text: *const u16) -> usize {
    let mut len = 0usize;
    while *text.add(len) != 0 {
        len += 1;
    }
    len
}

unsafe fn read_utf16(text: *const u16) -> Option<String> {
    if text.is_null() {
        return None;
    }
    let units = core::slice::from_raw_parts(text, utf16_len(text));
    Some(String::from_utf16_lossy(units))
}

unsafe fn read_cstr(text: *const u8) -> Option<String> {
    if text.is_null() {
        return None;
    }
    let mut len = 0usize;
    while *text.add(len) != 0 {
        len += 1;
    }
    Some(String::from_utf8_lossy(core::slice::from_raw_parts(text, len)).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn decline(
        _instance: *mut c_void,
        _request: *const PreviewRequest,
        _result: *mut PreviewResult,
    ) -> i32 {
        rc::DECLINED
    }

    unsafe extern "C" fn release(_instance: *mut c_void, result: *mut PreviewResult) {
        unsafe { free_owned(&mut *result) }
    }

    #[test]
    fn image_result_round_trips() {
        let mut result = PreviewResult::image(2, 1, &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(result.kind, kind::IMAGE);
        assert_eq!(result.stride, 8);
        assert_eq!(result.pixels_copy(), vec![1, 2, 3, 4, 5, 6, 7, 8]);
        unsafe { free_owned(&mut result) };
        assert!(result.pixels.is_null());
    }

    #[test]
    fn text_result_frees_cleanly() {
        let mut result = PreviewResult::text("报销单").with_title("预览");
        assert_eq!(result.text_string().as_deref(), Some("报销单"));
        assert_eq!(result.title_string().as_deref(), Some("预览"));
        unsafe { free_owned(&mut result) };
        assert!(result.text.is_null());
        assert!(result.title.is_null());
    }

    #[test]
    fn window_result_keeps_handle_until_freed() {
        let mut result = PreviewResult::window(0x1234);
        assert_eq!(result.kind, kind::HWND);
        assert_eq!(result.hwnd, 0x1234);
        unsafe { free_owned(&mut result) };
        assert_eq!(result.hwnd, 0);
    }

    #[test]
    #[allow(clippy::manual_c_str_literals)]
    fn table_claims_extensions() {
        let table = PluginVTable {
            name: b"torrent\0".as_ptr(),
            version: b"0.1.0\0".as_ptr(),
            extensions: b";.torrent;.MAGNET\0".as_ptr(),
            render: Some(decline),
            free_result: Some(release),
            ..PluginVTable::default()
        };

        assert!(table.is_compatible());
        assert!(table.claims(".torrent"));
        assert!(table.claims(".magnet"));
        assert!(!table.claims(".png"));
        assert_eq!(table.name_string(), "torrent");
    }
}
