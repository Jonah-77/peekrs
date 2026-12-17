//! PDF previews, rendered by pdfium loaded at run time from `pdfium.dll`.
//!
//! pdfium is a C library with a flat, stable entry point list, so this module
//! talks to it directly through `libloading` instead of pulling in a wrapper
//! crate. The DLL is not linked at build time: it sits next to `peekrs.exe` in
//! the release archive, and when it is missing the preview says so instead of
//! the process refusing to start.
//!
//! Every call goes through one mutex because pdfium is not thread safe; the
//! preview worker is already serialised, the mutex is there to keep that an
//! invariant of this module rather than of its caller.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use libloading::Library;

use crate::render::Rendered;

/// Longest side of a rendered page, in pixels. Enough for a sharp page on a
/// 4K screen at fit zoom, small enough to decode in a few dozen milliseconds.
const LONGEST_SIDE: f32 = 2400.0;

/// Largest PDF document handed to pdfium. The whole file is loaded into memory
/// for rendering, so this keeps one preview from reserving hundreds of MB.
const MAX_PDF_BYTES: u64 = 256 * 1024 * 1024;

/// A rendered page: tightly packed BGRA8, top-down, plus where it sits in the
/// document.
pub struct PdfPage {
    pub bgra: Vec<u8>,
    pub width: i32,
    pub height: i32,
    /// Zero based index of the page that was rendered.
    pub page: usize,
    pub pages: usize,
}

type FnInitLibrary = unsafe extern "C" fn();
type FnLoadMemDocument = unsafe extern "C" fn(*const c_void, i32, *const i8) -> *mut c_void;
type FnGetLastError = unsafe extern "C" fn() -> u32;
type FnGetPageCount = unsafe extern "C" fn(*mut c_void) -> i32;
type FnLoadPage = unsafe extern "C" fn(*mut c_void, i32) -> *mut c_void;
type FnPageWidthF = unsafe extern "C" fn(*mut c_void) -> f32;
type FnPageHeightF = unsafe extern "C" fn(*mut c_void) -> f32;
type FnBitmapCreate = unsafe extern "C" fn(i32, i32, i32) -> *mut c_void;
type FnBitmapFillRect = unsafe extern "C" fn(*mut c_void, i32, i32, i32, i32, u32);
type FnRenderPageBitmap =
    unsafe extern "C" fn(*mut c_void, *mut c_void, i32, i32, i32, i32, i32, i32);
type FnBitmapGetBuffer = unsafe extern "C" fn(*mut c_void) -> *mut u8;
type FnBitmapGetStride = unsafe extern "C" fn(*mut c_void) -> i32;
type FnBitmapDestroy = unsafe extern "C" fn(*mut c_void);
type FnClosePage = unsafe extern "C" fn(*mut c_void);
type FnCloseDocument = unsafe extern "C" fn(*mut c_void);

/// `FPDF_ANNOT`: draw annotations (links, form fields, comments) on top of the
/// page content.
const RENDER_ANNOT: i32 = 0x01;

struct Api {
    _library: Library,
    load_mem_document: FnLoadMemDocument,
    get_last_error: FnGetLastError,
    get_page_count: FnGetPageCount,
    load_page: FnLoadPage,
    page_width: FnPageWidthF,
    page_height: FnPageHeightF,
    bitmap_create: FnBitmapCreate,
    bitmap_fill_rect: FnBitmapFillRect,
    render_page_bitmap: FnRenderPageBitmap,
    bitmap_buffer: FnBitmapGetBuffer,
    bitmap_stride: FnBitmapGetStride,
    bitmap_destroy: FnBitmapDestroy,
    close_page: FnClosePage,
    close_document: FnCloseDocument,
}

// SAFETY: the raw function pointers are plain addresses into the library and
// the `Library` keeps them mapped for as long as `Api` lives; all calls are
// serialised through `LOCK`.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static API: OnceLock<Result<Api, String>> = OnceLock::new();
static LOCK: Mutex<()> = Mutex::new(());

pub fn is_pdf(path: &Path) -> bool {
    path.extension()
        .map(|extension| extension.eq_ignore_ascii_case("pdf"))
        .unwrap_or(false)
}

/// Built-in entry point: `None` when this is not a PDF at all, a `Message`
/// explaining the failure when it is one but could not be rendered.
pub fn preview(path: &Path, index: usize) -> Option<Rendered> {
    if !is_pdf(path) {
        return None;
    }

    Some(match render_page(path, index) {
        Ok(page) => Rendered::Pdf {
            bgra: page.bgra,
            width: page.width,
            height: page.height,
            page: page.page,
            pages: page.pages,
            source: path.to_path_buf(),
        },
        Err(message) => Rendered::Message(message),
    })
}

/// Renders one page. `index` is clamped to the document; the returned page
/// says which index was actually rendered.
pub fn render_page(path: &Path, index: usize) -> Result<PdfPage, String> {
    let api = api()?;
    // pdfium wants the whole document in memory, so an oversized file is
    // refused from its metadata before a single byte is read.
    if let Ok(metadata) = std::fs::metadata(path) {
        if metadata.len() > MAX_PDF_BYTES {
            let megabytes = metadata.len() as f64 / (1024.0 * 1024.0);
            return Err(format!(
                "PDF 文件太大（约 {megabytes:.0} MB），超过了 {} MB 的预览内存预算。",
                MAX_PDF_BYTES / (1024 * 1024)
            ));
        }
    }
    let bytes = std::fs::read(path).map_err(|error| format!("读取 PDF 失败：{error}"))?;
    if bytes.len() > i32::MAX as usize {
        return Err("PDF 文件过大".to_string());
    }

    let _guard = LOCK.lock().unwrap_or_else(|error| error.into_inner());

    // SAFETY: every pointer handed to pdfium comes from a live buffer in this
    // function, except the opaque handles it created itself, which are closed
    // on every path out.
    unsafe {
        let document = (api.load_mem_document)(
            bytes.as_ptr() as *const c_void,
            bytes.len() as i32,
            std::ptr::null(),
        );
        if document.is_null() {
            return Err(describe_error((api.get_last_error)()));
        }

        let count = (api.get_page_count)(document);
        if count <= 0 {
            (api.close_document)(document);
            return Err("这个 PDF 没有页面".to_string());
        }

        let page_index = index.min(count as usize - 1);
        let page = (api.load_page)(document, page_index as i32);
        if page.is_null() {
            (api.close_document)(document);
            return Err(describe_error((api.get_last_error)()));
        }

        let (page_w, page_h) = ((api.page_width)(page), (api.page_height)(page));
        let (width, height) = render_size(page_w, page_h);

        let bitmap = (api.bitmap_create)(width, height, 0);
        if bitmap.is_null() {
            (api.close_page)(page);
            (api.close_document)(document);
            return Err("内存不足，无法渲染这个 PDF 页面".to_string());
        }

        // Paper is white; without this the transparent corners of pages that do
        // not fill their media box come out black.
        (api.bitmap_fill_rect)(bitmap, 0, 0, width, height, 0xFFFF_FFFF);
        (api.render_page_bitmap)(bitmap, page, 0, 0, width, height, 0, RENDER_ANNOT);

        let stride = (api.bitmap_stride)(bitmap);
        let buffer = (api.bitmap_buffer)(bitmap);
        let row = width as usize * 4;
        let mut bgra = vec![0u8; row * height as usize];
        if !buffer.is_null() && stride as usize >= row {
            for y in 0..height as usize {
                let source = std::slice::from_raw_parts(buffer.add(y * stride as usize), row);
                bgra[y * row..(y + 1) * row].copy_from_slice(source);
            }
        }

        (api.bitmap_destroy)(bitmap);
        (api.close_page)(page);
        (api.close_document)(document);

        Ok(PdfPage {
            bgra,
            width,
            height,
            page: page_index,
            pages: count as usize,
        })
    }
}

/// Pixel size of a page given its size in points: the longer side is fixed at
/// `LONGEST_SIDE`. A tiny page is enlarged at most 4x; a giant page is always
/// shrunk so the longer side stays at the cap. There is deliberately no lower
/// clamp on the scale: a poster-sized page must not sneak past the budget and
/// reserve gigabytes of bitmap.
fn render_size(page_w: f32, page_h: f32) -> (i32, i32) {
    let w = if page_w.is_finite() && page_w > 0.0 {
        page_w
    } else {
        595.0
    };
    let h = if page_h.is_finite() && page_h > 0.0 {
        page_h
    } else {
        842.0
    };
    let scale = (LONGEST_SIDE / w.max(h)).min(4.0);
    let side = |value: f32| (value * scale).round().clamp(1.0, LONGEST_SIDE) as i32;
    (side(w), side(h))
}

fn describe_error(code: u32) -> String {
    match code {
        1 => "渲染这个 PDF 时出错".to_string(),
        2 => "打不开这个 PDF 文件".to_string(),
        3 => "PDF 文件已损坏，或不是有效的 PDF".to_string(),
        4 => "这个 PDF 需要密码才能打开".to_string(),
        5 => "这个 PDF 有安全限制，无法渲染".to_string(),
        6 => "找不到要显示的页面".to_string(),
        _ => "渲染这个 PDF 时出错".to_string(),
    }
}

/// Loads pdfium once. The error string is user-facing: it ends up in the
/// preview window when the DLL is not where it should be.
fn api() -> Result<&'static Api, String> {
    API.get_or_init(load)
        .as_ref()
        .map_err(|message| message.clone())
}

fn load() -> Result<Api, String> {
    let library = open_library()?;

    // SAFETY: the symbol names are the C API pdfium has exported for years;
    // a missing one turns into a clear error from `libloading`.
    unsafe {
        let init_library = *library
            .get::<FnInitLibrary>(b"FPDF_InitLibrary\0")
            .map_err(|error| format!("{} 里缺少 FPDF_InitLibrary：{error}", "pdfium.dll"))?;
        macro_rules! symbol {
            ($name:literal, $ty:ty) => {
                *library
                    .get::<$ty>(concat!($name, "\0").as_bytes())
                    .map_err(|error| format!("pdfium.dll 缺少 {}：{error}", $name))?
            };
        }

        init_library();

        Ok(Api {
            load_mem_document: symbol!("FPDF_LoadMemDocument", FnLoadMemDocument),
            get_last_error: symbol!("FPDF_GetLastError", FnGetLastError),
            get_page_count: symbol!("FPDF_GetPageCount", FnGetPageCount),
            load_page: symbol!("FPDF_LoadPage", FnLoadPage),
            page_width: symbol!("FPDF_GetPageWidthF", FnPageWidthF),
            page_height: symbol!("FPDF_GetPageHeightF", FnPageHeightF),
            bitmap_create: symbol!("FPDFBitmap_Create", FnBitmapCreate),
            bitmap_fill_rect: symbol!("FPDFBitmap_FillRect", FnBitmapFillRect),
            render_page_bitmap: symbol!("FPDF_RenderPageBitmap", FnRenderPageBitmap),
            bitmap_buffer: symbol!("FPDFBitmap_GetBuffer", FnBitmapGetBuffer),
            bitmap_stride: symbol!("FPDFBitmap_GetStride", FnBitmapGetStride),
            bitmap_destroy: symbol!("FPDFBitmap_Destroy", FnBitmapDestroy),
            close_page: symbol!("FPDF_ClosePage", FnClosePage),
            close_document: symbol!("FPDF_CloseDocument", FnCloseDocument),
            _library: library,
        })
    }
}

fn open_library() -> Result<Library, String> {
    let candidates = library_candidates();
    for candidate in &candidates {
        // SAFETY: loading a DLL runs its initialisers; this one is our own
        // bundled copy of pdfium, and a failure just moves to the next path.
        if let Ok(library) = unsafe { Library::new(candidate) } {
            crate::log::write(&format!("PDF：已加载 {}", candidate.display()));
            return Ok(library);
        }
    }

    Err("PDF 预览需要 pdfium.dll：把它放到 peekrs.exe 旁边（发行压缩包已自带）。".to_string())
}

fn library_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("pdfium.dll"));
            candidates.push(dir.join("resources").join("pdfium.dll"));
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join("peekrs").join("pdfium.dll"));
    }
    candidates.push(PathBuf::from("pdfium.dll"));
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_pdf_by_extension() {
        assert!(is_pdf(Path::new("C:\\a\\合同.PDF")));
        assert!(is_pdf(Path::new("x.pdf")));
        assert!(!is_pdf(Path::new("x.png")));
        assert!(!is_pdf(Path::new("pdf")));
    }

    #[test]
    fn a4_lands_near_2400_pixels_on_its_long_side() {
        let (w, h) = render_size(595.0, 842.0);
        assert_eq!(h, 2400);
        assert!((w - 1696).abs() <= 1);
    }

    #[test]
    fn odd_sizes_do_not_panic() {
        assert_eq!(render_size(0.0, -5.0), render_size(595.0, 842.0));
        assert_eq!(
            render_size(f32::NAN, f32::INFINITY),
            render_size(595.0, 842.0)
        );
        let (w, h) = render_size(10.0, 20.0);
        assert_eq!((w, h), (40, 80));
    }

    #[test]
    fn giant_pages_stay_inside_the_pixel_budget() {
        let (w, h) = render_size(100_000.0, 100_000.0);
        assert_eq!((w, h), (2400, 2400));
        let (w, h) = render_size(2000.0, 200_000.0);
        assert_eq!(h, 2400);
        assert_eq!(w, 24);
        assert!(w as u64 * h as u64 <= 2400 * 2400);
    }
}
