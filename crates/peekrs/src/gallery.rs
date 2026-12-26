//! Lazy gallery for images embedded in an xlsx workbook (`xl/media/*`).
//!
//! Excel's preview object model hides drawing shapes, so the only dependable
//! way to copy a picture is to read it straight out of the package. The
//! gallery decodes thumbnails only while its window is open; closing it drops
//! every cached bitmap, and full-resolution decoding happens only on click.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush, DeleteDC,
    DeleteObject, DrawTextW, EndPaint, FillRect, GetStockObject, InvalidateRect, SelectObject,
    SetBkMode, SetTextColor, DEFAULT_GUI_FONT, DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER, HDC,
    HFONT, HGDIOBJ, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetFocus, ReleaseCapture, SetActiveWindow, SetCapture, SetFocus, VK_ESCAPE,
    VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow,
    GetClientRect, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
    IsWindow, IsWindowVisible, LoadCursorW, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW,
    ShowWindow, CS_DBLCLKS, GWLP_USERDATA, IDC_ARROW, SW_SHOW, WA_INACTIVE, WM_ACTIVATE, WM_CLOSE,
    WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SIZE,
    WNDCLASSW, WS_CAPTION, WS_EX_TOOLWINDOW, WS_POPUP, WS_SYSMENU, WS_VISIBLE,
};

const CLASS_NAME: &str = "peekrs-office-images";
const MAX_IMAGES: usize = 64;
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 96 * 1024 * 1024;
const MAX_DECODE_PIXELS: u64 = 48_000_000;

static GALLERY: AtomicIsize = AtomicIsize::new(0);

fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    COLORREF(u32::from(red) | (u32::from(green) << 8) | (u32::from(blue) << 16))
}

fn scale(px: i32, dpi: u32) -> i32 {
    ((px as f32) * (dpi as f32 / 96.0)).round() as i32
}

struct Item {
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    thumb_w: i32,
    thumb_h: i32,
    thumb: Vec<u8>,
}

struct GalleryState {
    items: Vec<Item>,
    scroll: i32,
    hover: Option<usize>,
    copied: Option<usize>,
    dpi: u32,
    owner: HWND,
    /// Window that was foreground before the gallery opened; explicit closes
    /// (Space, Esc, title-bar X) give focus back to it, falling back to the
    /// preview owner if that window is gone.
    restore: HWND,
    restore_on_destroy: bool,
    /// Set when the user explicitly closes the gallery. `DestroyWindow`
    /// deactivates the popup before `WM_DESTROY` arrives, so without this
    /// flag `WM_ACTIVATE(WA_INACTIVE)` would clear `restore_on_destroy` and
    /// the focus restoration would be skipped on every Esc / title-bar close.
    closing: bool,
    /// Grab offset inside the scrollbar thumb while dragging it.
    drag_scroll: Option<i32>,
}

const CELL_W: i32 = 190;
const CELL_H: i32 = 168;
const GAP: i32 = 14;
const PAD: i32 = 16;
const HEADER: i32 = 46;
const THUMB_MAX_W: u32 = 160;
const THUMB_MAX_H: u32 = 118;

/// Opens the embedded-image gallery for a workbook. Returns `false` when the
/// file contains no extractable images (or is not a zip-backed workbook).
pub fn open(owner: HWND, path: &Path) -> bool {
    let items = match extract(path) {
        Some(items) if !items.is_empty() => items,
        _ => return false,
    };
    unsafe {
        let existing = GALLERY.load(Ordering::SeqCst);
        if existing != 0 {
            let hwnd = HWND(existing as *mut core::ffi::c_void);
            let _ = DestroyWindow(hwnd);
            GALLERY.store(0, Ordering::SeqCst);
        }
        // Capture the foreground window BEFORE creating our visible popup;
        // afterwards GetForegroundWindow already points at (or was disturbed
        // by) the gallery itself and restoring would fail.
        let restore_window = GetForegroundWindow();

        let instance = match GetModuleHandleW(None) {
            Ok(module) => HINSTANCE(module.0),
            Err(_) => return false,
        };
        let class: Vec<u16> = CLASS_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(gallery_wndproc),
            hInstance: instance,
            hCursor: cursor,
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let title = format!("内嵌图片（{}）— 点击复制", items.len());
        let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let class_w: Vec<u16> = CLASS_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let dpi = if owner.0.is_null() {
            96
        } else {
            GetDpiForWindow(owner).max(96)
        };
        let count = items.len();
        let cols = count.min(4) as i32;
        let rows = (count as i32 + 3) / 4;
        let client_w = PAD * 2 + cols * CELL_W + (cols - 1) * GAP;
        let max_client_h = 560;
        let natural_h = HEADER + PAD + rows * CELL_H + (rows - 1) * GAP + PAD;
        let client_h = natural_h.min(max_client_h);

        let mut rect = RECT {
            left: 0,
            top: 0,
            right: scale(client_w, dpi),
            bottom: scale(client_h, dpi),
        };
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE;
        let ex_style = WS_EX_TOOLWINDOW;
        let _ = AdjustWindowRectEx(&mut rect, style, false, ex_style);
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;

        let (mut x, mut y) = (200, 200);
        if !owner.0.is_null() {
            let mut own = RECT::default();
            if GetWindowRect(owner, &mut own).is_ok() {
                x = own.left + ((own.right - own.left) - width) / 2;
                y = own.top + ((own.bottom - own.top) - height) / 2;
            }
        }

        let hwnd = match CreateWindowExW(
            ex_style,
            PCWSTR(class_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            style,
            x,
            y,
            width,
            height,
            Some(owner),
            None,
            Some(instance),
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(_) => return false,
        };

        let restore = if restore_window.0.is_null() {
            owner
        } else {
            restore_window
        };
        let state = Box::new(GalleryState {
            items,
            scroll: 0,
            hover: None,
            copied: None,
            dpi,
            owner,
            restore,
            restore_on_destroy: false,
            closing: false,
            drag_scroll: None,
        });
        let raw = Box::into_raw(state);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        GALLERY.store(hwnd.0 as isize, Ordering::SeqCst);

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetActiveWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        let _ = InvalidateRect(Some(hwnd), None, true);
        true
    }
}

/// Lists `xl/media/*` images inside the workbook, in natural order.
fn extract(path: &Path) -> Option<Vec<Item>> {
    let file = File::open(path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let mut names: Vec<String> = (0..archive.len())
        .filter_map(|index| {
            archive
                .by_index(index)
                .ok()
                .map(|entry| entry.name().to_string())
        })
        .filter(|name| {
            let lower = name.to_ascii_lowercase();
            lower.starts_with("xl/media/")
                && matches!(
                    Path::new(&lower).extension().and_then(|e| e.to_str()),
                    Some("png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "tif" | "tiff")
                )
        })
        .collect();
    names.sort_by_key(|name| natural_key(name));

    let mut items = Vec::new();
    let mut total = 0usize;
    for name in names.into_iter().take(MAX_IMAGES) {
        let Ok(mut entry) = archive.by_name(&name) else {
            continue;
        };
        if entry.size() as usize > MAX_IMAGE_BYTES
            || total + entry.size() as usize > MAX_TOTAL_BYTES
        {
            continue;
        }
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        if entry.read_to_end(&mut bytes).is_err() || bytes.len() > MAX_IMAGE_BYTES {
            continue;
        }
        let Ok(decoded) = image::load_from_memory(&bytes) else {
            continue;
        };
        let (width, height) = (decoded.width(), decoded.height());
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_DECODE_PIXELS {
            continue;
        }
        let thumb = decoded.thumbnail(THUMB_MAX_W, THUMB_MAX_H).to_rgba8();
        let (tw, th) = (thumb.width() as i32, thumb.height() as i32);
        let mut bgra = vec![0u8; (tw * th * 4) as usize];
        for (index, pixel) in thumb.pixels().enumerate() {
            let offset = index * 4;
            bgra[offset] = pixel[2];
            bgra[offset + 1] = pixel[1];
            bgra[offset + 2] = pixel[0];
            bgra[offset + 3] = 255;
        }
        total += bytes.len();
        items.push(Item {
            bytes,
            width,
            height,
            thumb_w: tw,
            thumb_h: th,
            thumb: bgra,
        });
    }
    Some(items)
}

fn natural_key(name: &str) -> (String, u64, String) {
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name);
    let digits: String = stem
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let number = digits.parse::<u64>().unwrap_or(0);
    (
        name.trim_end_matches(|c: char| c.is_ascii_digit())
            .to_string(),
        number,
        name.to_string(),
    )
}

struct Layout {
    cell_w: i32,
    cell_h: i32,
    gap: i32,
    pad: i32,
    header: i32,
    cols: i32,
    grid_top: i32,
}

fn layout(state: &GalleryState, client_w: i32) -> Layout {
    let dpi = state.dpi;
    let cell_w = scale(CELL_W, dpi);
    let gap = scale(GAP, dpi);
    let pad = scale(PAD, dpi);
    let cols = ((client_w - pad * 2 + gap) / (cell_w + gap)).max(1);
    Layout {
        cell_w,
        cell_h: scale(CELL_H, dpi),
        gap,
        pad,
        header: scale(HEADER, dpi),
        cols,
        grid_top: scale(HEADER, dpi) + pad,
    }
}

fn item_rect(layout: &Layout, client_h: i32, index: usize, scroll: i32) -> RECT {
    let row = index as i32 / layout.cols;
    let col = index as i32 % layout.cols;
    let x = layout.pad + col * (layout.cell_w + layout.gap);
    let y = layout.grid_top + row * (layout.cell_h + layout.gap) - scroll;
    let _ = client_h;
    RECT {
        left: x,
        top: y,
        right: x + layout.cell_w,
        bottom: y + layout.cell_h,
    }
}

fn max_scroll(state: &GalleryState, client_w: i32, client_h: i32) -> i32 {
    let layout = layout(state, client_w);
    let rows = (state.items.len() as i32 + layout.cols - 1) / layout.cols;
    let content = rows * layout.cell_h + (rows - 1).max(0) * layout.gap + layout.pad * 2;
    (content - (client_h - layout.header)).max(0)
}

/// Vertical scrollbar geometry when the grid overflows, inside the right pad.
fn scroll_metrics(state: &GalleryState, client_w: i32, client_h: i32) -> Option<(RECT, RECT, i32)> {
    let limit = max_scroll(state, client_w, client_h);
    if limit <= 0 {
        return None;
    }
    let dpi = state.dpi;
    let header = scale(HEADER, dpi);
    let top = header + scale(8, dpi);
    let bottom = (client_h - scale(8, dpi)).max(top + 1);
    let track_h = (bottom - top).max(1);
    let viewport = (client_h - header).max(1);
    let content = viewport + limit;
    let min_thumb = scale(24, dpi);
    let thumb_h = ((track_h as f32) * (viewport as f32 / content as f32))
        .round()
        .clamp(min_thumb as f32, track_h as f32) as i32;
    let travel = (track_h - thumb_h).max(0);
    let thumb_top = top
        + ((travel as f32) * (state.scroll as f32 / limit as f32))
            .round()
            .clamp(0.0, travel as f32) as i32;
    let width = scale(7, dpi).max(4);
    let track = RECT {
        left: client_w - scale(9, dpi),
        top,
        right: client_w - scale(9, dpi) + width,
        bottom,
    };
    let thumb = RECT {
        left: track.left,
        top: thumb_top,
        right: track.right,
        bottom: thumb_top + thumb_h,
    };
    Some((track, thumb, limit))
}

fn focus_window(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return;
        }
        let foreground = GetForegroundWindow();
        let current = GetCurrentThreadId();
        let fg_thread = if foreground.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(foreground, None)
        };
        let attached_fg = fg_thread != 0
            && fg_thread != current
            && AttachThreadInput(current, fg_thread, true).as_bool();
        let target_thread = GetWindowThreadProcessId(hwnd, None);
        let attached_target = target_thread != 0
            && target_thread != current
            && target_thread != fg_thread
            && AttachThreadInput(current, target_thread, true).as_bool();
        let _ = SetForegroundWindow(hwnd);
        let _ = BringWindowToTop(hwnd);
        let _ = SetActiveWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        if attached_target {
            let _ = AttachThreadInput(current, target_thread, false);
        }
        if attached_fg {
            let _ = AttachThreadInput(current, fg_thread, false);
        }
    }
}

fn hit_test(state: &GalleryState, client_w: i32, client_h: i32, x: i32, y: i32) -> Option<usize> {
    if y < layout(state, client_w).header {
        return None;
    }
    for index in 0..state.items.len() {
        let rect = item_rect(&layout(state, client_w), client_h, index, state.scroll);
        if x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom {
            return Some(index);
        }
    }
    None
}

unsafe fn draw_text(
    hdc: HDC,
    text: &str,
    rect: &mut RECT,
    font: HFONT,
    color: COLORREF,
    flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
) {
    if text.is_empty() {
        return;
    }
    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, color);
    let mut units: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(hdc, &mut units, rect, flags);
    SelectObject(hdc, previous);
}

unsafe fn paint(hwnd: HWND, state: &GalleryState) {
    let mut ps = PAINTSTRUCT::default();
    let target = BeginPaint(hwnd, &mut ps);
    if target.0.is_null() {
        return;
    }
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    let client_w = client.right;
    let client_h = client.bottom;

    // Paint the whole frame into an off-screen bitmap and blit once; drawing
    // straight to the window DC made every hover repaint flash the thumbnails.
    let mem = CreateCompatibleDC(Some(target));
    let bitmap = CreateCompatibleBitmap(target, client_w.max(1), client_h.max(1));
    let old_bitmap = if !mem.0.is_null() && !bitmap.0.is_null() {
        Some(SelectObject(mem, HGDIOBJ(bitmap.0)))
    } else {
        None
    };
    let hdc = if old_bitmap.is_some() { mem } else { target };
    let layout = layout(state, client_w);
    let dark = crate::theme::is_dark();

    let (bg, card, card_hover, text, muted, accent) = if dark {
        (
            rgb(30, 30, 32),
            rgb(45, 45, 48),
            rgb(58, 58, 63),
            rgb(240, 240, 240),
            rgb(160, 160, 165),
            rgb(96, 165, 250),
        )
    } else {
        (
            rgb(245, 245, 247),
            rgb(255, 255, 255),
            rgb(233, 238, 248),
            rgb(30, 30, 32),
            rgb(110, 110, 118),
            rgb(37, 99, 235),
        )
    };

    let bg_brush = CreateSolidBrush(bg);
    FillRect(hdc, &client, bg_brush);
    let _ = DeleteObject(bg_brush.into());

    // Header strip.
    let header_rect = RECT {
        left: 0,
        top: 0,
        right: client_w,
        bottom: layout.header,
    };
    let header_brush = CreateSolidBrush(if dark {
        rgb(38, 38, 41)
    } else {
        rgb(255, 255, 255)
    });
    FillRect(hdc, &header_rect, header_brush);
    let _ = DeleteObject(header_brush.into());

    let font = HFONT(GetStockObject(DEFAULT_GUI_FONT).0);
    let mut title_rect = RECT {
        left: layout.pad,
        top: 0,
        right: client_w - layout.pad,
        bottom: layout.header,
    };
    let status = match (state.copied, state.hover) {
        (Some(index), _) => format!(
            "已复制 图片 {}（{}×{}）到剪贴板 · 可继续点击其他图片 · 空格或 Esc 关闭",
            index + 1,
            state.items.get(index).map(|item| item.width).unwrap_or(0),
            state.items.get(index).map(|item| item.height).unwrap_or(0)
        ),
        (None, Some(index)) => format!(
            "图片 {} / {} · {}×{} · 点击复制到剪贴板",
            index + 1,
            state.items.len(),
            state.items[index].width,
            state.items[index].height
        ),
        (None, None) => format!(
            "共 {} 张内嵌图片 · 左键点击缩略图复制 · 滚轮翻看 · 空格或 Esc 关闭",
            state.items.len()
        ),
    };
    draw_text(
        hdc,
        &status,
        &mut title_rect,
        font,
        if state.copied.is_some() { accent } else { text },
        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
    );

    for (index, item) in state.items.iter().enumerate() {
        let rect = item_rect(&layout, client_h, index, state.scroll);
        if rect.bottom < layout.header || rect.top > client_h {
            continue;
        }
        let hovered = state.hover == Some(index);
        let copied = state.copied == Some(index);
        let card_brush = CreateSolidBrush(if copied {
            if dark {
                rgb(30, 58, 95)
            } else {
                rgb(219, 234, 254)
            }
        } else if hovered {
            card_hover
        } else {
            card
        });
        FillRect(hdc, &rect, card_brush);
        let _ = DeleteObject(card_brush.into());

        let pad = scale(8, state.dpi);
        let tw = scale(item.thumb_w, state.dpi);
        let th = scale(item.thumb_h, state.dpi);
        let label_h = scale(24, state.dpi);
        let max_w = rect.right - rect.left - pad * 2;
        let max_h = rect.bottom - rect.top - pad * 2 - label_h;
        let (draw_w, draw_h) = if tw > max_w || th > max_h {
            let factor = (max_w as f32 / tw as f32).min(max_h as f32 / th as f32);
            (
                ((tw as f32) * factor).round() as i32,
                ((th as f32) * factor).round() as i32,
            )
        } else {
            (tw, th)
        };
        let tx = rect.left + (rect.right - rect.left - draw_w) / 2;
        let ty = rect.top + pad + (max_h - draw_h) / 2;
        crate::window::draw_raster_rect(
            hdc,
            tx,
            ty,
            draw_w,
            draw_h,
            &item.thumb,
            item.thumb_w,
            item.thumb_h,
        );

        let mut label_rect = RECT {
            left: rect.left + scale(4, state.dpi),
            top: rect.bottom - pad - label_h,
            right: rect.right - scale(4, state.dpi),
            bottom: rect.bottom - scale(4, state.dpi),
        };
        let label = format!("图片 {} · {}×{}", index + 1, item.width, item.height);
        draw_text(
            hdc,
            &label,
            &mut label_rect,
            font,
            if copied { accent } else { muted },
            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        );
    }
    if let Some((track, thumb, _)) = scroll_metrics(state, client_w, client_h) {
        let track_color = if dark {
            rgb(56, 56, 60)
        } else {
            rgb(226, 226, 231)
        };
        let thumb_color = if dark {
            rgb(120, 120, 128)
        } else {
            rgb(165, 165, 174)
        };
        let track_brush = CreateSolidBrush(track_color);
        FillRect(hdc, &track, track_brush);
        let _ = DeleteObject(track_brush.into());
        let thumb_brush = CreateSolidBrush(thumb_color);
        FillRect(hdc, &thumb, thumb_brush);
        let _ = DeleteObject(thumb_brush.into());
    }

    if let Some(old_bitmap) = old_bitmap {
        let _ = BitBlt(target, 0, 0, client_w, client_h, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old_bitmap);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(mem);
    }
    let _ = EndPaint(hwnd, &ps);
}

fn copy_item(hwnd: HWND, state: &mut GalleryState, index: usize) {
    let Some(item) = state.items.get(index) else {
        return;
    };
    let Ok(decoded) = image::load_from_memory(&item.bytes) else {
        crate::log::write("内嵌图片：解码失败，无法复制");
        return;
    };
    let rgba = decoded.to_rgba8();
    let (width, height) = (rgba.width() as i32, rgba.height() as i32);
    if width <= 0
        || height <= 0
        || u64::from(width as u32) * u64::from(height as u32) > MAX_DECODE_PIXELS
    {
        return;
    }
    let mut bgra = vec![0u8; (width * height * 4) as usize];
    for (p, pixel) in rgba.pixels().enumerate() {
        let offset = p * 4;
        bgra[offset] = pixel[2];
        bgra[offset + 1] = pixel[1];
        bgra[offset + 2] = pixel[0];
        bgra[offset + 3] = 255;
    }
    crate::window::copy_image_to_clipboard(hwnd, &bgra, width, height, false, None);
    state.copied = Some(index);
    crate::log::write(&format!(
        "内嵌图片：已复制 图片 {}（{}×{}）到剪贴板",
        index + 1,
        width,
        height
    ));
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

unsafe fn handle_message(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut GalleryState;
    if raw.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &mut *raw;
    match msg {
        WM_PAINT => {
            paint(hwnd, state);
            LRESULT(0)
        }
        WM_SIZE => {
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let limit = max_scroll(state, client.right, client.bottom);
            state.scroll = state.scroll.clamp(0, limit);
            let _ = InvalidateRect(Some(hwnd), None, true);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let _ = SetFocus(Some(hwnd));
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            if let Some((track, thumb, limit)) = scroll_metrics(state, client.right, client.bottom)
            {
                let slop = scale(4, state.dpi);
                if x >= track.left - slop && x <= track.right + slop && y >= track.top - slop {
                    let thumb_h = thumb.bottom - thumb.top;
                    let travel = ((track.bottom - track.top) - thumb_h).max(0);
                    let grab = if y >= thumb.top && y <= thumb.bottom {
                        y - thumb.top
                    } else {
                        thumb_h / 2
                    };
                    if !(y >= thumb.top && y <= thumb.bottom) && travel > 0 {
                        let top = (y - grab).clamp(track.top, track.top + travel);
                        state.scroll = (((top - track.top) as f32 / travel as f32) * limit as f32)
                            .round() as i32;
                    }
                    state.drag_scroll = Some(grab);
                    let _ = SetCapture(hwnd);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
            }
            if let Some(index) = hit_test(state, client.right, client.bottom, x, y) {
                copy_item(hwnd, state, index);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if state.drag_scroll.take().is_some() && GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            if let Some(grab) = state.drag_scroll {
                if let Some((track, thumb, limit)) =
                    scroll_metrics(state, client.right, client.bottom)
                {
                    let thumb_h = thumb.bottom - thumb.top;
                    let travel = ((track.bottom - track.top) - thumb_h).max(0);
                    if travel > 0 {
                        let top = (y - grab).clamp(track.top, track.top + travel);
                        state.scroll = (((top - track.top) as f32 / travel as f32) * limit as f32)
                            .round() as i32;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                return LRESULT(0);
            }
            if GetFocus() != hwnd {
                let _ = SetFocus(Some(hwnd));
            }
            let hover = hit_test(state, client.right, client.bottom, x, y);
            if hover != state.hover {
                state.hover = hover;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize || wparam.0 == VK_SPACE.0 as usize => {
            state.restore_on_destroy = true;
            state.closing = true;
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            state.restore_on_destroy = true;
            state.closing = true;
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_ACTIVATE if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE => {
            // DestroyWindow itself deactivates the popup before it delivers
            // WM_DESTROY; keep the explicit-close flag and let WM_DESTROY do
            // the focus hand-off.
            if state.closing {
                return LRESULT(0);
            }
            // Another window took focus (user clicked the preview or switched
            // apps): it already owns focus, so do not steal it back.
            state.restore_on_destroy = false;
            state.closing = true;
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            GALLERY.store(0, Ordering::SeqCst);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let restore = state.restore;
            let owner = state.owner;
            let should_restore = state.restore_on_destroy || state.closing;
            drop(Box::from_raw(raw));
            if should_restore {
                let target = if !restore.0.is_null()
                    && IsWindow(Some(restore)).as_bool()
                    && IsWindowVisible(restore).as_bool()
                {
                    restore
                } else {
                    owner
                };
                focus_window(target);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn gallery_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == windows::Win32::UI::WindowsAndMessaging::WM_MOUSEWHEEL {
        let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut GalleryState;
        if !raw.is_null() {
            let state = &mut *raw;
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let step = scale(CELL_H / 2, state.dpi);
            let lines = if delta != 0 { delta / 120 } else { 0 };
            state.scroll = (state.scroll - lines * step)
                .clamp(0, max_scroll(state, client.right, client.bottom));
            let _ = InvalidateRect(Some(hwnd), None, false);
            return LRESULT(0);
        }
    }
    handle_message(hwnd, msg, wparam, lparam)
}

/// Number of images a workbook exposes, without decoding any of them. Used by
/// the title bar to decide whether to show the "图片" entry.
pub fn count_images(path: &Path) -> usize {
    let Ok(file) = File::open(path) else {
        return 0;
    };
    let Ok(archive) = zip::ZipArchive::new(file) else {
        return 0;
    };
    archive
        .file_names()
        .filter(|name| {
            let lower = name.to_ascii_lowercase();
            lower.starts_with("xl/media/")
                && matches!(
                    Path::new(&lower).extension().and_then(|e| e.to_str()),
                    Some("png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "tif" | "tiff")
                )
        })
        .count()
}
