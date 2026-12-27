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
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use libloading::Library;

use crate::render::Rendered;

/// Longest side of a rendered page, in pixels. Enough for a sharp page on a
/// 4K screen at fit zoom, small enough to decode in a few dozen milliseconds.
const LONGEST_SIDE: f32 = 2400.0;

/// Largest PDF document handed to pdfium. The whole file is loaded into memory
/// for rendering, so this keeps one preview from reserving hundreds of MB.
const MAX_PDF_BYTES: u64 = 256 * 1024 * 1024;

/// One character of a page's text layer, with its box in rendered-bitmap pixels
/// (`[left, top, right, bottom]`). Whitespace produced only by layout (line
/// breaks, column jumps) has no box and is drawn as `None`.
#[derive(Clone, Debug)]
pub struct PdfGlyph {
    pub ch: char,
    pub rect: Option<[f32; 4]>,
}

/// The extractable text of one page, in content-stream reading order.
#[derive(Clone, Debug, Default)]
pub struct PdfPageText {
    pub glyphs: Vec<PdfGlyph>,
}

/// One embedded image object on a page. `rect` is its drawn bounding box in
/// rendered-bitmap pixels (`[left, top, right, bottom]`), ordered by page
/// object index (paint order, so later entries sit on top).
#[derive(Clone, Debug)]
pub struct PdfPageImage {
    pub object_index: i32,
    pub rect: [f32; 4],
}

/// An embedded image decoded from the PDF at its own pixel resolution, for
/// copying to the clipboard.
pub struct PdfEmbeddedImage {
    pub bgra: Vec<u8>,
    pub width: i32,
    pub height: i32,
    /// True when the bitmap carries non-opaque alpha. PDFium bitmaps use
    /// premultiplied channels, matching `copy_image_to_clipboard`'s layout.
    pub transparent: bool,
}

/// One occurrence of a search query in a PDF, located by the boxes of the
/// glyphs it covers (already in the hit page's bitmap pixels).
#[derive(Clone, Debug)]
pub struct PdfFindMatch {
    pub page: usize,
    pub rects: Vec<[f32; 4]>,
}

/// The most occurrences one search reports. A query like "的" in a long report
/// could match thousands of times; the find bar only needs enough to step
/// through without making every paint walk an enormous list.
pub const MAX_FIND_MATCHES: usize = 2000;

/// A rendered page: tightly packed BGRA8, top-down, plus where it sits in the
/// document.
pub struct PdfPage {
    pub bgra: Vec<u8>,
    pub width: i32,
    pub height: i32,
    /// Zero based index of the page that was rendered.
    pub page: usize,
    pub pages: usize,
    pub text: PdfPageText,
    /// Embedded image objects with their drawn boxes, in paint order.
    pub images: Vec<PdfPageImage>,
    /// Rendered pixel size of every page, in document order.
    pub sizes: Vec<(i32, i32)>,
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
type FnTextLoadPage = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type FnTextClosePage = unsafe extern "C" fn(*mut c_void);
type FnTextCountChars = unsafe extern "C" fn(*mut c_void) -> i32;
type FnTextGetUnicode = unsafe extern "C" fn(*mut c_void, i32) -> u32;
type FnTextGetCharBox =
    unsafe extern "C" fn(*mut c_void, i32, *mut f64, *mut f64, *mut f64, *mut f64) -> i32;
type FnPageCountObjects = unsafe extern "C" fn(*mut c_void) -> i32;
type FnPageGetObject = unsafe extern "C" fn(*mut c_void, i32) -> *mut c_void;
type FnPageObjGetType = unsafe extern "C" fn(*mut c_void) -> i32;
type FnPageObjGetBounds =
    unsafe extern "C" fn(*mut c_void, *mut f32, *mut f32, *mut f32, *mut f32) -> i32;
type FnImageObjGetBitmap = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type FnImageObjGetRenderedBitmap =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void;
type FnBitmapGetWidth = unsafe extern "C" fn(*mut c_void) -> i32;
type FnBitmapGetHeight = unsafe extern "C" fn(*mut c_void) -> i32;
type FnBitmapGetFormat = unsafe extern "C" fn(*mut c_void) -> i32;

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
    text_load_page: FnTextLoadPage,
    text_close_page: FnTextClosePage,
    text_count_chars: FnTextCountChars,
    text_get_unicode: FnTextGetUnicode,
    text_get_char_box: FnTextGetCharBox,
    page_count_objects: FnPageCountObjects,
    page_get_object: FnPageGetObject,
    page_obj_get_type: FnPageObjGetType,
    page_obj_get_bounds: FnPageObjGetBounds,
    image_obj_get_bitmap: FnImageObjGetBitmap,
    image_obj_get_rendered_bitmap: FnImageObjGetRenderedBitmap,
    bitmap_get_width: FnBitmapGetWidth,
    bitmap_get_height: FnBitmapGetHeight,
    bitmap_get_format: FnBitmapGetFormat,
}

// SAFETY: the raw function pointers are plain addresses into the library and
// the `Library` keeps them mapped for as long as `Api` lives; all calls are
// serialised through `LOCK`.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static API: OnceLock<Result<Api, String>> = OnceLock::new();
static LOCK: Mutex<()> = Mutex::new(());

/// Keeps the last pdfium document open between page renders. Scrolling a PDF
/// (or a Word document exported to PDF) used to re-read the whole file from
/// disk and re-parse it for every single page, which made wheel scrolling stutter
/// as new pages came into view. The handle is only touched while `LOCK` is held,
/// and refreshed whenever the file's size or modification time changes.
struct CachedDocument {
    path: PathBuf,
    stamp: (u64, u128),
    /// pdfium reads the source buffer in place for the lifetime of the document.
    #[allow(dead_code)]
    bytes: Vec<u8>,
    document: *mut c_void,
    sizes: Vec<(i32, i32)>,
}

// SAFETY: all pdfium calls are serialised by `LOCK`, including closing the
// cached handle.
unsafe impl Send for CachedDocument {}

static DOC_CACHE: OnceLock<Mutex<Option<CachedDocument>>> = OnceLock::new();

fn doc_stamp(metadata: &std::fs::Metadata) -> (u64, u128) {
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    (metadata.len(), modified)
}

/// `.ai` files saved by Illustrator are PDF-compatible when they carry a
/// `%PDF-` header; older PostScript-only `.ai` files are not handed to pdfium.
fn looks_like_pdf(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut head = [0u8; 1024];
    let Ok(read) = file.read(&mut head) else {
        return false;
    };
    head[..read].windows(5).any(|window| window == b"%PDF-")
}

pub fn is_pdf(path: &Path) -> bool {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("pdf") => true,
        Some("ai") => looks_like_pdf(path),
        _ => false,
    }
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
            text: page.text,
            images: page.images,
            sizes: page.sizes,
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
    let stamp = std::fs::metadata(path).ok().as_ref().map(doc_stamp);
    let _guard = LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let cache_slot = DOC_CACHE.get_or_init(|| Mutex::new(None));
    let mut cache = cache_slot.lock().unwrap_or_else(|error| error.into_inner());

    // SAFETY: every pointer handed to pdfium comes from a live buffer or from
    // the cached document, and all calls are serialised by `LOCK`.
    unsafe {
        let (document, sizes) = if let Some(cached) = cache.as_ref() {
            if cached.path == path && Some(cached.stamp) == stamp {
                (cached.document, cached.sizes.clone())
            } else {
                let old = cache.take();
                if let Some(old) = old {
                    (api.close_document)(old.document);
                }
                let (document, bytes) = open_document(api, path)?;
                let sizes = page_sizes(api, document);
                *cache = Some(CachedDocument {
                    path: path.to_path_buf(),
                    stamp: stamp.unwrap_or((0, 0)),
                    bytes,
                    document,
                    sizes: sizes.clone(),
                });
                (document, sizes)
            }
        } else {
            let (document, bytes) = open_document(api, path)?;
            let sizes = page_sizes(api, document);
            *cache = Some(CachedDocument {
                path: path.to_path_buf(),
                stamp: stamp.unwrap_or((0, 0)),
                bytes,
                document,
                sizes: sizes.clone(),
            });
            (document, sizes)
        };

        let count = sizes.len();
        let page_index = index.min(count.saturating_sub(1));
        let page = (api.load_page)(document, page_index as i32);
        if page.is_null() {
            return Err(describe_error((api.get_last_error)()));
        }

        let (page_w, page_h) = ((api.page_width)(page), (api.page_height)(page));
        let (width, height) = render_size(page_w, page_h);

        let bitmap = (api.bitmap_create)(width, height, 0);
        if bitmap.is_null() {
            (api.close_page)(page);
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

        let text = extract_page_text(api, page, page_w, page_h, width, height);
        let images = extract_page_images(api, page, page_w, page_h, width, height);
        (api.bitmap_destroy)(bitmap);
        (api.close_page)(page);

        Ok(PdfPage {
            bgra,
            width,
            height,
            page: page_index,
            pages: count,
            text,
            images,
            sizes,
        })
    }
}

/// Reads and opens a document for the cache. Called with `LOCK` held.
unsafe fn open_document(api: &Api, path: &Path) -> Result<(*mut c_void, Vec<u8>), String> {
    let bytes = std::fs::read(path).map_err(|error| format!("读取 PDF 失败：{error}"))?;
    if bytes.len() > i32::MAX as usize {
        return Err("PDF 文件过大".to_string());
    }
    let document = (api.load_mem_document)(
        bytes.as_ptr() as *const c_void,
        bytes.len() as i32,
        std::ptr::null(),
    );
    if document.is_null() {
        return Err(describe_error((api.get_last_error)()));
    }
    if (api.get_page_count)(document) <= 0 {
        (api.close_document)(document);
        return Err("这个 PDF 没有页面".to_string());
    }
    Ok((document, bytes))
}

/// Computes the rendered size of every page once per document. Called with
/// `LOCK` held.
unsafe fn page_sizes(api: &Api, document: *mut c_void) -> Vec<(i32, i32)> {
    let count = (api.get_page_count)(document).max(0) as usize;
    let mut sizes = Vec::with_capacity(count);
    for index in 0..count {
        let page = (api.load_page)(document, index as i32);
        if page.is_null() {
            sizes.push((0, 0));
            continue;
        }
        let size = render_size((api.page_width)(page), (api.page_height)(page));
        sizes.push(size);
        (api.close_page)(page);
    }
    sizes
}

/// Pulls a page's characters and their boxes out of pdfium while the page is
/// already loaded for rendering. A page whose fonts carry no usable mapping
/// simply comes back with no glyphs: it is still a perfectly good picture.
unsafe fn extract_page_text(
    api: &Api,
    page: *mut c_void,
    page_w: f32,
    page_h: f32,
    width: i32,
    height: i32,
) -> PdfPageText {
    let text_page = (api.text_load_page)(page);
    if text_page.is_null() {
        return PdfPageText::default();
    }
    let count = (api.text_count_chars)(text_page);
    let mut glyphs = Vec::with_capacity(count.max(0) as usize);
    let scale_x = if page_w.is_finite() && page_w > 0.0 {
        width as f32 / page_w
    } else {
        1.0
    };
    let scale_y = if page_h.is_finite() && page_h > 0.0 {
        height as f32 / page_h
    } else {
        1.0
    };

    for index in 0..count.max(0) {
        let code = (api.text_get_unicode)(text_page, index);
        let ch = match char::from_u32(code) {
            Some('\0') | None => continue,
            Some(ch) => ch,
        };
        let (mut left, mut right, mut bottom, mut top) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let has_box = (api.text_get_char_box)(
            text_page,
            index,
            &mut left,
            &mut right,
            &mut bottom,
            &mut top,
        ) != 0
            && left.is_finite()
            && right.is_finite()
            && bottom.is_finite()
            && top.is_finite();
        let rect = if has_box {
            // PDF space has its origin at the bottom left; bitmap space at the
            // top left. Clamp stray glyph boxes that poke outside the page.
            let x0 = (left * scale_x as f64).clamp(0.0, width as f64);
            let x1 = (right * scale_x as f64).clamp(0.0, width as f64);
            let y0 = ((page_h as f64 - top) * scale_y as f64).clamp(0.0, height as f64);
            let y1 = ((page_h as f64 - bottom) * scale_y as f64).clamp(0.0, height as f64);
            let box_ = [
                x0.min(x1) as f32,
                y0.min(y1) as f32,
                x0.max(x1) as f32,
                y0.max(y1) as f32,
            ];
            if box_[2] - box_[0] > 0.01 && box_[3] - box_[1] > 0.01 {
                Some(box_)
            } else {
                None
            }
        } else {
            None
        };
        glyphs.push(PdfGlyph { ch, rect });
    }

    (api.text_close_page)(text_page);
    PdfPageText { glyphs }
}

/// `FPDF_PAGEOBJ_IMAGE` from pdfium's `fpdf_edit.h`.
const PAGE_OBJ_IMAGE: i32 = 3;

/// Walks the page's top-level objects and records the bounding boxes of image
/// objects (in rendered-bitmap pixels). Forms and annotations are skipped;
/// their images are still copyable through a rectangular region selection.
unsafe fn extract_page_images(
    api: &Api,
    page: *mut c_void,
    page_w: f32,
    page_h: f32,
    width: i32,
    height: i32,
) -> Vec<PdfPageImage> {
    let count = (api.page_count_objects)(page);
    if count <= 0 || width <= 0 || height <= 0 {
        return Vec::new();
    }
    let scale_x = if page_w.is_finite() && page_w > 0.0 {
        width as f32 / page_w
    } else {
        1.0
    };
    let scale_y = if page_h.is_finite() && page_h > 0.0 {
        height as f32 / page_h
    } else {
        1.0
    };
    let mut images = Vec::new();
    for object_index in 0..count {
        let object = (api.page_get_object)(page, object_index);
        if object.is_null() || (api.page_obj_get_type)(object) != PAGE_OBJ_IMAGE {
            continue;
        }
        let (mut left, mut bottom, mut right, mut top) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        if (api.page_obj_get_bounds)(object, &mut left, &mut bottom, &mut right, &mut top) == 0 {
            continue;
        }
        if !left.is_finite() || !bottom.is_finite() || !right.is_finite() || !top.is_finite() {
            continue;
        }
        // PDF space has its origin at the bottom left; bitmap space at the top
        // left. Clamp objects that poke outside the page just like glyph boxes.
        let x0 = (left.min(right) * scale_x).clamp(0.0, width as f32);
        let x1 = (left.max(right) * scale_x).clamp(0.0, width as f32);
        let y0 = ((page_h - top.max(bottom)) * scale_y).clamp(0.0, height as f32);
        let y1 = ((page_h - top.min(bottom)) * scale_y).clamp(0.0, height as f32);
        if x1 - x0 > 1.0 && y1 - y0 > 1.0 {
            images.push(PdfPageImage {
                object_index,
                rect: [x0, y0, x1, y1],
            });
        }
    }
    images
}

/// Loads a PDF just long enough to decode one embedded image object at its
/// original pixel resolution. Returns `Ok(None)` when the object is gone or
/// not a simple image; a low-resolution page-sized render is the fallback for
/// images with masks that `FPDFImageObj_GetBitmap` declines to decode.
pub fn extract_image(
    path: &Path,
    page_index: usize,
    object_index: i32,
) -> Result<Option<PdfEmbeddedImage>, String> {
    let api = api()?;
    if let Ok(metadata) = std::fs::metadata(path) {
        if metadata.len() > MAX_PDF_BYTES {
            return Err("PDF 文件过大，无法提取其中的图片".to_string());
        }
    }
    let bytes = std::fs::read(path).map_err(|error| format!("读取 PDF 失败：{error}"))?;
    if bytes.len() > i32::MAX as usize {
        return Err("PDF 文件过大".to_string());
    }
    let _guard = LOCK.lock().unwrap_or_else(|error| error.into_inner());

    // SAFETY: every pointer handed to pdfium comes from a live buffer or an
    // opaque handle created here; all handles are released before returning.
    unsafe {
        let document = (api.load_mem_document)(
            bytes.as_ptr() as *const c_void,
            bytes.len() as i32,
            std::ptr::null(),
        );
        if document.is_null() {
            return Err(describe_error((api.get_last_error)()));
        }
        let page = (api.load_page)(document, page_index as i32);
        if page.is_null() {
            (api.close_document)(document);
            return Ok(None);
        }
        let count = (api.page_count_objects)(page);
        let valid = object_index >= 0 && object_index < count;
        let object = if valid {
            (api.page_get_object)(page, object_index)
        } else {
            std::ptr::null_mut()
        };
        if object.is_null() || (api.page_obj_get_type)(object) != PAGE_OBJ_IMAGE {
            (api.close_page)(page);
            (api.close_document)(document);
            return Ok(None);
        }

        // Prefer the decoded source bitmap: it keeps the image's native
        // resolution (a 1536x2048 photo stays 1536x2048), unlike
        // FPDFImageObj_GetRenderedBitmap which rasterises at page scale.
        let mut bitmap = (api.image_obj_get_bitmap)(object);
        if bitmap.is_null() {
            bitmap = (api.image_obj_get_rendered_bitmap)(document, page, object);
        }
        if bitmap.is_null() {
            (api.close_page)(page);
            (api.close_document)(document);
            return Ok(None);
        }

        let width = (api.bitmap_get_width)(bitmap);
        let height = (api.bitmap_get_height)(bitmap);
        let format = (api.bitmap_get_format)(bitmap);
        let stride = (api.bitmap_stride)(bitmap);
        let buffer = (api.bitmap_buffer)(bitmap);
        let converted = if !buffer.is_null() {
            bitmap_to_bgra(buffer, stride, width, height, format)
        } else {
            None
        };
        (api.bitmap_destroy)(bitmap);
        (api.close_page)(page);
        (api.close_document)(document);

        let Some((bgra, transparent)) = converted else {
            return Ok(None);
        };
        Ok(Some(PdfEmbeddedImage {
            bgra,
            width,
            height,
            transparent,
        }))
    }
}

/// Converts pdfium bitmap formats (Gray / BGR / BGRx / BGRA) into tightly
/// packed BGRA8. `format` values are `FPDFBitmap_*` from `fpdfview.h`.
unsafe fn bitmap_to_bgra(
    buffer: *mut u8,
    stride: i32,
    width: i32,
    height: i32,
    format: i32,
) -> Option<(Vec<u8>, bool)> {
    let channels = match format {
        1 => 1usize,
        2 => 3,
        3 | 4 => 4,
        _ => return None,
    };
    if width <= 0 || height <= 0 || stride <= 0 {
        return None;
    }
    let row_bytes = width as usize * channels;
    if (stride as usize) < row_bytes {
        return None;
    }
    let mut bgra = vec![0u8; width as usize * height as usize * 4];
    let mut transparent = false;
    for y in 0..height as usize {
        let source = std::slice::from_raw_parts(buffer.add(y * stride as usize), row_bytes);
        let target = &mut bgra[y * width as usize * 4..(y + 1) * width as usize * 4];
        for x in 0..width as usize {
            let index = x * channels;
            let (b, g, r, a) = match format {
                1 => {
                    let value = source[index];
                    (value, value, value, 255)
                }
                2 => (source[index], source[index + 1], source[index + 2], 255),
                3 => (source[index], source[index + 1], source[index + 2], 255),
                _ => (
                    source[index],
                    source[index + 1],
                    source[index + 2],
                    source[index + 3],
                ),
            };
            if a != 255 {
                transparent = true;
            }
            target[x * 4..x * 4 + 4].copy_from_slice(&[b, g, r, a]);
        }
    }
    Some((bgra, transparent))
}

/// Merges the boxes of the inclusive glyph range into per-line rectangles, so
/// a drag across three lines paints three bands instead of a stripe per
/// character. A non-inclusive `start > end` yields nothing.
pub fn rects_for_glyphs(glyphs: &[PdfGlyph], start: usize, end: usize) -> Vec<[f32; 4]> {
    if glyphs.is_empty() || start > end || start >= glyphs.len() {
        return Vec::new();
    }
    let end = end.min(glyphs.len() - 1);
    let mut out = Vec::new();
    let mut current: Option<[f32; 4]> = None;
    for glyph in &glyphs[start..=end] {
        if matches!(glyph.ch, '\n' | '\r') {
            if let Some(merged) = current.take() {
                out.push(merged);
            }
            continue;
        }
        let Some(rect) = glyph.rect else {
            continue;
        };
        match current.as_mut() {
            None => current = Some(rect),
            Some(merged) => {
                let overlap = (merged[3].min(rect[3]) - merged[1].max(rect[1])).max(0.0);
                let min_height = (merged[3] - merged[1]).min(rect[3] - rect[1]).max(0.01);
                let same_line = overlap >= min_height * 0.45 && rect[0] >= merged[0] - 1.0;
                let gap = rect[0] - merged[2];
                let limit = (merged[3] - merged[1]).max(rect[3] - rect[1]).max(4.0) * 1.1;
                if same_line && gap <= limit {
                    merged[0] = merged[0].min(rect[0]);
                    merged[1] = merged[1].min(rect[1]);
                    merged[2] = merged[2].max(rect[2]);
                    merged[3] = merged[3].max(rect[3]);
                } else {
                    out.push(*merged);
                    *merged = rect;
                }
            }
        }
    }
    if let Some(merged) = current {
        out.push(merged);
    }
    out
}

/// The glyph index whose box contains `(x, y)` in bitmap pixels. When a point
/// falls in the gap between lines, the nearest glyph within a few pixels is
/// returned so a drag does not abruptly stop at line gaps.
pub fn glyph_at(text: &PdfPageText, x: f32, y: f32) -> Option<usize> {
    let mut nearest: Option<(usize, f32)> = None;
    for (index, glyph) in text.glyphs.iter().enumerate() {
        let Some([left, top, right, bottom]) = glyph.rect else {
            continue;
        };
        if x >= left && x <= right && y >= top && y <= bottom {
            return Some(index);
        }
        let dx = if x < left {
            left - x
        } else if x > right {
            x - right
        } else {
            0.0
        };
        let dy = if y < top {
            top - y
        } else if y > bottom {
            y - bottom
        } else {
            0.0
        };
        let distance = dx * dx + dy * dy;
        let close_enough = dx <= 12.0 && dy <= 12.0;
        if close_enough && nearest.map(|(_, best)| distance < best).unwrap_or(true) {
            nearest = Some((index, distance));
        }
    }
    nearest.map(|(index, _)| index)
}

/// The first and last glyphs on the visual line that contains `index` (or the
/// nearest line with boxes when the hit landed on a box-less glyph).
pub fn line_range(glyphs: &[PdfGlyph], index: usize) -> (usize, usize) {
    if glyphs.is_empty() {
        return (0, 0);
    }
    let index = index.min(glyphs.len() - 1);
    // Spaces and line breaks can carry a zero- or hairline-height box at the
    // baseline, which makes them useless as the line's geometric anchor. Use
    // the nearest real glyph box instead; expansion from it still covers the
    // original glyph.
    let is_real_glyph = |glyph: &PdfGlyph| match glyph.rect {
        Some(rect) => {
            rect[3] - rect[1] >= 4.0
                && rect[2] - rect[0] > 0.01
                && !glyph.ch.is_whitespace()
                && !glyph.ch.is_control()
        }
        None => false,
    };
    let anchor = if is_real_glyph(&glyphs[index]) {
        index
    } else {
        let Some(near) = glyphs
            .iter()
            .enumerate()
            .filter(|(_, glyph)| is_real_glyph(glyph))
            .map(|(i, _)| i)
            .min_by_key(|i| i.abs_diff(index))
        else {
            return (index, index);
        };
        near
    };
    let Some(base) = glyphs[anchor].rect else {
        return (anchor, anchor);
    };
    let base_height = (base[3] - base[1]).max(4.0);
    // A punctuation mark chosen as the anchor is much shorter than the letters
    // around it; borrow the tallest nearby box so the tolerance matches the
    // actual line rather than the comma.
    let mut line_height = base_height;
    let lo = anchor.saturating_sub(8);
    let hi = (anchor + 8).min(glyphs.len() - 1);
    for glyph in &glyphs[lo..=hi] {
        if let Some(rect) = glyph.rect {
            let height = rect[3] - rect[1];
            if height >= 4.0 {
                line_height = line_height.max(height.min(base_height * 3.0));
            }
        }
    }
    let base_center = (base[1] + base[3]) * 0.5;
    // Compare vertical centres rather than raw overlap: punctuation like a
    // comma or a descender sits mostly below the baseline and only grazes a
    // tall letter's box, yet is unmistakably on the same line.
    let same_line = |rect: [f32; 4]| -> bool {
        let center = (rect[1] + rect[3]) * 0.5;
        (center - base_center).abs() <= line_height * 0.8
    };

    let mut start = anchor;
    let mut first_rect = base;
    while start > 0 {
        let candidate = &glyphs[start - 1];
        match candidate.rect {
            Some(rect) if same_line(rect) && first_rect[0] - rect[2] <= line_height * 2.5 => {
                start -= 1;
                first_rect = rect;
            }
            Some(_) => break,
            None => {
                // A line break emitted between two text objects can sit in the
                // middle of one visual line. Only cross it when the next boxed
                // glyph is still on that line and close horizontally.
                let mut probe = start - 1;
                while probe > 0
                    && glyphs[probe].rect.is_none()
                    && !matches!(glyphs[probe].ch, '\n' | '\r')
                {
                    probe -= 1;
                }
                if glyphs[probe].rect.is_none() && matches!(glyphs[probe].ch, '\n' | '\r') {
                    if probe == 0 {
                        break;
                    }
                    probe -= 1;
                    while probe > 0
                        && glyphs[probe].rect.is_none()
                        && !matches!(glyphs[probe].ch, '\n' | '\r')
                    {
                        probe -= 1;
                    }
                }
                match glyphs[probe].rect {
                    Some(rect)
                        if same_line(rect) && first_rect[0] - rect[2] <= line_height * 2.5 =>
                    {
                        start = probe;
                        first_rect = rect;
                    }
                    _ => break,
                }
            }
        }
    }
    let mut end = anchor;
    let mut last_rect = base;
    while end + 1 < glyphs.len() {
        let candidate = &glyphs[end + 1];
        match candidate.rect {
            Some(rect) if same_line(rect) && rect[0] - last_rect[2] <= line_height * 2.5 => {
                end += 1;
                last_rect = rect;
            }
            Some(_) => break,
            None => {
                let mut probe = end + 1;
                while probe < glyphs.len()
                    && glyphs[probe].rect.is_none()
                    && !matches!(glyphs[probe].ch, '\n' | '\r')
                {
                    probe += 1;
                }
                if probe < glyphs.len()
                    && glyphs[probe].rect.is_none()
                    && matches!(glyphs[probe].ch, '\n' | '\r')
                {
                    probe += 1;
                    while probe < glyphs.len()
                        && glyphs[probe].rect.is_none()
                        && !matches!(glyphs[probe].ch, '\n' | '\r')
                    {
                        probe += 1;
                    }
                }
                match glyphs.get(probe).and_then(|glyph| glyph.rect) {
                    Some(rect)
                        if same_line(rect) && rect[0] - last_rect[2] <= line_height * 2.5 =>
                    {
                        end = probe;
                        last_rect = rect;
                    }
                    _ => break,
                }
            }
        }
    }
    (start, end)
}
/// Plain text of the glyphs in `start..=end`.
#[cfg(test)]
pub fn glyph_text(glyphs: &[PdfGlyph], start: usize, end: usize) -> String {
    if glyphs.is_empty() || start > end || start >= glyphs.len() {
        return String::new();
    }
    let end = end.min(glyphs.len() - 1);
    glyphs[start..=end].iter().map(|glyph| glyph.ch).collect()
}

fn fold_query(query: &str) -> Vec<char> {
    let mut folded = Vec::new();
    for ch in query.chars().flat_map(char::to_lowercase) {
        if ch.is_whitespace() || ch.is_control() {
            if !folded.is_empty() && folded.last() != Some(&' ') {
                folded.push(' ');
            }
        } else {
            folded.push(ch);
        }
    }
    while folded.last() == Some(&' ') {
        folded.pop();
    }
    while folded.first() == Some(&' ') {
        folded.remove(0);
    }
    folded
}

/// Case-insensitive, whitespace-tolerant search across every page. Runs on the
/// find worker thread; the caller turns a hit's `rects` into highlight bands.
pub fn search_document(path: &Path, query: &str) -> Result<Vec<PdfFindMatch>, String> {
    let needle = fold_query(query);
    if needle.is_empty() {
        return Ok(Vec::new());
    }
    let api = api()?;
    if let Ok(metadata) = std::fs::metadata(path) {
        if metadata.len() > MAX_PDF_BYTES {
            return Err("PDF 文件太大，无法全文查找。".to_string());
        }
    }
    let bytes = std::fs::read(path).map_err(|error| format!("读取 PDF 失败：{error}"))?;
    if bytes.len() > i32::MAX as usize {
        return Err("PDF 文件过大".to_string());
    }

    let _guard = LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let mut matches = Vec::new();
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
        for page_index in 0..count.max(0) {
            if matches.len() >= MAX_FIND_MATCHES {
                break;
            }
            let page = (api.load_page)(document, page_index);
            if page.is_null() {
                continue;
            }
            let (page_w, page_h) = ((api.page_width)(page), (api.page_height)(page));
            let (width, height) = render_size(page_w, page_h);
            let text = extract_page_text(api, page, page_w, page_h, width, height);
            (api.close_page)(page);

            let mut folded: Vec<(char, usize)> = Vec::with_capacity(text.glyphs.len());
            for (index, glyph) in text.glyphs.iter().enumerate() {
                if glyph.ch.is_whitespace() || glyph.ch.is_control() {
                    if !folded.is_empty() && folded.last().map(|(c, _)| *c) != Some(' ') {
                        folded.push((' ', index));
                    }
                } else {
                    for lower in glyph.ch.to_lowercase() {
                        folded.push((lower, index));
                    }
                }
            }
            while folded.last().map(|(c, _)| *c) == Some(' ') {
                folded.pop();
            }

            let mut at = 0usize;
            while at + needle.len() <= folded.len() && matches.len() < MAX_FIND_MATCHES {
                if folded[at..at + needle.len()]
                    .iter()
                    .map(|(c, _)| *c)
                    .eq(needle.iter().copied())
                {
                    let start_glyph = folded[at].1;
                    let end_glyph = folded[at + needle.len() - 1].1;
                    let rects = rects_for_glyphs(&text.glyphs, start_glyph, end_glyph);
                    if !rects.is_empty() {
                        matches.push(PdfFindMatch {
                            page: page_index as usize,
                            rects,
                        });
                    }
                    at += needle.len();
                } else {
                    at += 1;
                }
            }
        }
        (api.close_document)(document);
    }
    Ok(matches)
}

/// Resamples a top-down BGRA raster to `dst_w` x `dst_h` for cached display
/// copies. Downscaling averages every covered source pixel (sharper and
/// cheaper than letting GDI halftone a 2400px page on every paint); upscaling
/// falls back to bilinear interpolation. PDF pages are opaque, so alpha is 255.
pub fn resize_bgra(bgra: &[u8], src_w: i32, src_h: i32, dst_w: i32, dst_h: i32) -> Vec<u8> {
    if src_w <= 0 || src_h <= 0 || dst_w <= 0 || dst_h <= 0 {
        return Vec::new();
    }
    let (sw, sh) = (src_w as usize, src_h as usize);
    let (dw, dh) = (dst_w as usize, dst_h as usize);
    if bgra.len() < sw * sh * 4 {
        return Vec::new();
    }
    if sw == dw && sh == dh {
        return bgra[..sw * sh * 4].to_vec();
    }
    let mut out = vec![0u8; dw * dh * 4];
    if dw <= sw && dh <= sh {
        for dy in 0..dh {
            let sy0 = dy * sh / dh;
            let sy1 = ((dy + 1) * sh / dh).max(sy0 + 1).min(sh);
            for dx in 0..dw {
                let sx0 = dx * sw / dw;
                let sx1 = ((dx + 1) * sw / dw).max(sx0 + 1).min(sw);
                let mut sum = [0u32; 3];
                let mut count = 0u32;
                for sy in sy0..sy1 {
                    let start = (sy * sw + sx0) * 4;
                    let end = (sy * sw + sx1) * 4;
                    for px in bgra[start..end].chunks_exact(4) {
                        sum[0] += px[0] as u32;
                        sum[1] += px[1] as u32;
                        sum[2] += px[2] as u32;
                        count += 1;
                    }
                }
                let di = (dy * dw + dx) * 4;
                let count = count.max(1);
                out[di] = (sum[0] / count) as u8;
                out[di + 1] = (sum[1] / count) as u8;
                out[di + 2] = (sum[2] / count) as u8;
                out[di + 3] = 255;
            }
        }
    } else {
        for dy in 0..dh {
            let fy =
                (((dy as f32 + 0.5) * sh as f32 / dh as f32) - 0.5).clamp(0.0, (sh - 1) as f32);
            let y0 = fy.floor() as usize;
            let y1 = (y0 + 1).min(sh - 1);
            let wy = fy - y0 as f32;
            for dx in 0..dw {
                let fx =
                    (((dx as f32 + 0.5) * sw as f32 / dw as f32) - 0.5).clamp(0.0, (sw - 1) as f32);
                let x0 = fx.floor() as usize;
                let x1 = (x0 + 1).min(sw - 1);
                let wx = fx - x0 as f32;
                let p00 = (y0 * sw + x0) * 4;
                let p10 = (y0 * sw + x1) * 4;
                let p01 = (y1 * sw + x0) * 4;
                let p11 = (y1 * sw + x1) * 4;
                let di = (dy * dw + dx) * 4;
                for channel in 0..3 {
                    let top =
                        bgra[p00 + channel] as f32 * (1.0 - wx) + bgra[p10 + channel] as f32 * wx;
                    let bottom =
                        bgra[p01 + channel] as f32 * (1.0 - wx) + bgra[p11 + channel] as f32 * wx;
                    out[di + channel] =
                        (top * (1.0 - wy) + bottom * wy).round().clamp(0.0, 255.0) as u8;
                }
                out[di + 3] = 255;
            }
        }
    }
    out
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
            text_load_page: symbol!("FPDFText_LoadPage", FnTextLoadPage),
            text_close_page: symbol!("FPDFText_ClosePage", FnTextClosePage),
            text_count_chars: symbol!("FPDFText_CountChars", FnTextCountChars),
            text_get_unicode: symbol!("FPDFText_GetUnicode", FnTextGetUnicode),
            text_get_char_box: symbol!("FPDFText_GetCharBox", FnTextGetCharBox),
            page_count_objects: symbol!("FPDFPage_CountObjects", FnPageCountObjects),
            page_get_object: symbol!("FPDFPage_GetObject", FnPageGetObject),
            page_obj_get_type: symbol!("FPDFPageObj_GetType", FnPageObjGetType),
            page_obj_get_bounds: symbol!("FPDFPageObj_GetBounds", FnPageObjGetBounds),
            image_obj_get_bitmap: symbol!("FPDFImageObj_GetBitmap", FnImageObjGetBitmap),
            image_obj_get_rendered_bitmap: symbol!(
                "FPDFImageObj_GetRenderedBitmap",
                FnImageObjGetRenderedBitmap
            ),
            bitmap_get_width: symbol!("FPDFBitmap_GetWidth", FnBitmapGetWidth),
            bitmap_get_height: symbol!("FPDFBitmap_GetHeight", FnBitmapGetHeight),
            bitmap_get_format: symbol!("FPDFBitmap_GetFormat", FnBitmapGetFormat),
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
        // An `.ai` file with no readable `%PDF-` header is not a PDF.
        assert!(!is_pdf(Path::new("x.ai")));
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

    fn glyph(ch: char, rect: Option<[f32; 4]>) -> PdfGlyph {
        PdfGlyph { ch, rect }
    }

    #[test]
    fn rects_merge_chars_on_the_same_line_and_split_lines() {
        let glyphs = vec![
            glyph('A', Some([10.0, 10.0, 20.0, 30.0])),
            glyph('B', Some([20.0, 10.0, 30.0, 30.0])),
            glyph(' ', Some([30.0, 10.0, 34.0, 30.0])),
            glyph('C', Some([34.0, 10.0, 44.0, 30.0])),
            glyph('\n', None),
            glyph('D', Some([10.0, 40.0, 20.0, 60.0])),
        ];
        let merged = rects_for_glyphs(&glyphs, 0, 5);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0], [10.0, 10.0, 44.0, 30.0]);
        assert_eq!(merged[1], [10.0, 40.0, 20.0, 60.0]);
    }

    #[test]
    fn rects_handle_out_of_range_selection() {
        let glyphs = vec![glyph('A', Some([0.0, 0.0, 5.0, 5.0]))];
        assert!(rects_for_glyphs(&glyphs, 3, 1).is_empty());
        assert!(rects_for_glyphs(&glyphs, 4, 8).is_empty());
        assert_eq!(rects_for_glyphs(&glyphs, 0, 99).len(), 1);
    }

    #[test]
    fn glyph_at_prefers_the_box_containing_the_point() {
        let text = PdfPageText {
            glyphs: vec![
                glyph('A', Some([10.0, 10.0, 20.0, 30.0])),
                glyph('B', Some([22.0, 10.0, 32.0, 30.0])),
            ],
        };
        assert_eq!(glyph_at(&text, 25.0, 20.0), Some(1));
        assert_eq!(glyph_at(&text, 15.0, 20.0), Some(0));
        assert_eq!(glyph_at(&text, 500.0, 500.0), None);
        assert_eq!(glyph_at(&PdfPageText::default(), 0.0, 0.0), None);
    }

    #[test]
    fn glyph_text_handles_mixed_characters() {
        let glyphs = vec![
            glyph('A', Some([0.0, 0.0, 5.0, 5.0])),
            glyph('中', Some([5.0, 0.0, 10.0, 5.0])),
            glyph(' ', None),
            glyph('B', Some([10.0, 0.0, 15.0, 5.0])),
        ];
        assert_eq!(glyph_text(&glyphs, 0, 3), "A中 B");
        assert_eq!(glyph_text(&glyphs, 2, 2), " ");
        assert_eq!(glyph_text(&glyphs, 3, 1), "");
    }

    #[test]
    fn line_range_expands_to_the_visual_line_only() {
        let glyphs = vec![
            glyph('A', Some([10.0, 10.0, 20.0, 30.0])),
            glyph('B', Some([20.0, 10.0, 30.0, 30.0])),
            glyph('C', Some([30.0, 10.0, 40.0, 30.0])),
            glyph('D', Some([10.0, 40.0, 20.0, 60.0])),
            glyph('E', Some([20.0, 40.0, 30.0, 60.0])),
        ];
        assert_eq!(line_range(&glyphs, 1), (0, 2));
        assert_eq!(line_range(&glyphs, 3), (3, 4));
    }

    #[test]
    fn line_range_walks_a_long_line_from_a_glyph_in_the_middle() {
        let mut glyphs: Vec<PdfGlyph> = (0..20)
            .map(|i| {
                let x = 10.0 + i as f32 * 15.0;
                glyph('a', Some([x, 10.0, x + 10.0, 30.0]))
            })
            .collect();
        glyphs.push(glyph('b', Some([10.0, 40.0, 20.0, 60.0])));
        assert_eq!(line_range(&glyphs, 2), (0, 19));
        assert_eq!(line_range(&glyphs, 20), (20, 20));
    }

    #[test]
    fn line_range_keeps_punctuation_and_hairline_spaces_on_the_line() {
        // pdfium gives spaces a nearly zero-height box at the baseline, and a
        // comma hangs mostly below it; neither may cut a triple-click line short.
        let glyphs = vec![
            glyph('A', Some([10.0, 10.0, 25.0, 30.0])),
            glyph('B', Some([27.0, 10.0, 42.0, 30.0])),
            glyph(',', Some([43.0, 24.0, 47.0, 35.0])),
            glyph(' ', Some([49.0, 29.9, 56.0, 30.0])),
            glyph('C', Some([57.0, 10.0, 72.0, 30.0])),
            glyph('D', Some([10.0, 40.0, 25.0, 60.0])),
        ];
        assert_eq!(line_range(&glyphs, 0), (0, 4));
        assert_eq!(line_range(&glyphs, 1), (0, 4));
        assert_eq!(line_range(&glyphs, 3), (0, 4));
        assert_eq!(line_range(&glyphs, 5), (5, 5));
    }

    #[test]
    fn line_range_does_not_span_across_a_column_gap() {
        let glyphs = vec![
            glyph('A', Some([10.0, 10.0, 20.0, 30.0])),
            glyph('B', Some([20.0, 10.0, 30.0, 30.0])),
            glyph('X', Some([200.0, 10.0, 210.0, 30.0])),
            glyph('Y', Some([210.0, 10.0, 220.0, 30.0])),
        ];
        assert_eq!(line_range(&glyphs, 0), (0, 1));
        assert_eq!(line_range(&glyphs, 2), (2, 3));
    }

    #[test]
    fn fold_query_lowercases_and_collapses_whitespace() {
        assert_eq!(
            fold_query("  Hello   WORLD \n"),
            vec!['h', 'e', 'l', 'l', 'o', ' ', 'w', 'o', 'r', 'l', 'd']
        );
        assert!(fold_query("   ").is_empty());
        assert_eq!(fold_query("合同 A"), vec!['合', '同', ' ', 'a']);
    }
    #[test]
    fn resize_bgra_averages_downscaled_blocks() {
        // 2x2 block of solid red -> 1x1 over blue background stays red.
        let src = vec![
            0, 0, 255, 255, 0, 0, 255, 255, //
            0, 0, 255, 255, 0, 0, 255, 255,
        ];
        assert_eq!(resize_bgra(&src, 2, 2, 1, 1), vec![0, 0, 255, 255]);
    }

    #[test]
    fn resize_bgra_bilinear_upscale_keeps_colors() {
        let src = vec![
            10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255,
        ];
        let out = resize_bgra(&src, 2, 2, 4, 4);
        assert_eq!(out.len(), 4 * 4 * 4);
        assert!(out.chunks_exact(4).all(|px| px == [10, 20, 30, 255]));
    }

    #[test]
    fn resize_bgra_rejects_invalid_inputs() {
        assert!(resize_bgra(&[], 0, 2, 2, 2).is_empty());
        assert!(resize_bgra(&[0; 4], 10, 10, 5, 5).is_empty());
    }
}
