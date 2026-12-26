//! DXF/PLT child window: GDI rendering, wheel zoom, drag pan, rotation and scrollbars.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::mpsc;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateHatchBrush,
    CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, EndPaint, FillRect, FrameRect,
    GetTextExtentPoint32W, InvalidateRect, PolyPolygon, Polyline, SelectObject, SetBkMode,
    SetPolyFillMode, SetTextColor, TextOutW, UpdateWindow, ALTERNATE, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_QUALITY, FONT_CHARSET, FONT_CLIP_PRECISION,
    FONT_OUTPUT_PRECISION, FONT_QUALITY, FW_NORMAL, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ, HPEN,
    HS_BDIAGONAL, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_DASH, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetScrollInfo, GetWindowLongPtrW, LoadCursorW, PostQuitMessage, PostThreadMessageW,
    RegisterClassW, SetCursor, SetWindowLongPtrW, TranslateMessage, CS_DBLCLKS, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, IDC_ARROW, IDC_SIZEALL, MSG, SB_HORZ, SB_LEFT, SB_LINELEFT,
    SB_LINERIGHT, SB_PAGELEFT, SB_PAGERIGHT, SB_RIGHT, SB_THUMBPOSITION, SB_THUMBTRACK, SB_VERT,
    SCROLLINFO, SCROLLINFO_MASK, SIF_ALL, SIF_DISABLENOSCROLL, WINDOW_EX_STYLE, WM_APP, WM_DESTROY,
    WM_ERASEBKGND, WM_HSCROLL, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_SIZE, WM_VSCROLL, WNDCLASSW, WS_CHILD,
    WS_CLIPCHILDREN, WS_HSCROLL, WS_VISIBLE, WS_VSCROLL,
};

use crate::parse::{ColorRef, LayerStyle, ParsedDrawing, Prim};

/// Posted to the viewer thread to tear its window down.
pub const WM_APP_CLOSE: u32 = WM_APP + 0x71;

const CLASS_NAME: PCWSTR = windows::core::w!("peekrs-dxf");

#[link(name = "user32")]
extern "system" {
    #[link_name = "SetScrollInfo"]
    fn raw_set_scroll_info(hwnd: HWND, nbar: i32, info: *const SCROLLINFO, redraw: i32) -> i32;
    #[link_name = "SetScrollPos"]
    fn raw_set_scroll_pos(hwnd: HWND, nbar: i32, pos: i32, redraw: i32) -> i32;
}
const STATUS_H: i32 = 26;
const FIT_MARGIN: f64 = 18.0;
const SCROLL_PAD: f64 = 48.0;
const ROTATE_BTN_W: i32 = 88;
const ROTATE_BTN_H: i32 = 20;

pub struct Scene {
    pub prims: Vec<Prim>,
    pub layers: HashMap<String, LayerStyle>,
    pub bounds: [f64; 4],
    pub warnings: Vec<String>,
}

struct State {
    scene: Scene,
    /// Bounds after the current view rotation, in world coordinates.
    bounds: [f64; 4],
    /// Clockwise quarter turns applied to the drawing for display.
    rotation: i32,
    dark: bool,
    scale: f64,
    world_left: f64,
    world_top: f64,
    fit_scale: f64,
    fitted: bool,
    /// True once the user zoomed, panned, rotated or scrolled. Until then every
    /// WM_SIZE (including the host's first real layout pass after the child
    /// window is created) re-fits the drawing to the actual client area.
    user_moved: bool,
    last_w: i32,
    last_h: i32,
    dragging: bool,
    drag_x: i32,
    drag_y: i32,
}

pub fn run(
    scene: ParsedDrawing,
    parent_value: isize,
    width: i32,
    height: i32,
    dark: bool,
    ready: mpsc::Sender<Result<(isize, u32), String>>,
) {
    let parent = HWND(parent_value as *mut c_void);
    let hinstance = unsafe { GetModuleHandleW(None) }
        .map(|module| HINSTANCE(module.0))
        .unwrap_or_default();
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };

    unsafe {
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: hinstance,
            hCursor: cursor,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        let _ = RegisterClassW(&class);

        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS_NAME,
            windows::core::w!(""),
            WS_CHILD | WS_CLIPCHILDREN | WS_VSCROLL | WS_HSCROLL | WS_VISIBLE,
            0,
            0,
            width.max(1),
            height.max(1),
            Some(parent),
            None,
            Some(hinstance),
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(error) => {
                let _ = ready.send(Err(format!("无法创建 CAD 图纸预览窗口（{error}）")));
                return;
            }
        };

        let base_bounds = scene.bounds;
        let state = Box::new(State {
            scene: Scene {
                prims: scene.prims,
                layers: scene.layers,
                bounds: base_bounds,
                warnings: scene.warnings,
            },
            bounds: base_bounds,
            rotation: 0,
            dark,
            scale: 1.0,
            world_left: 0.0,
            world_top: 0.0,
            fit_scale: 1.0,
            fitted: false,
            user_moved: false,
            last_w: 0,
            last_h: 0,
            dragging: false,
            drag_x: 0,
            drag_y: 0,
        });
        let ptr = Box::into_raw(state);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);

        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let state_ref = &mut *ptr;
        state_ref.last_w = client.right.max(1);
        state_ref.last_h = client.bottom.max(1);
        fit_view(state_ref, state_ref.last_w, state_ref.last_h);
        update_scrollbars(hwnd, state_ref);
        let _ = InvalidateRect(Some(hwnd), None, false);
        let _ = UpdateWindow(hwnd);
        let _ = ready.send(Ok((hwnd.0 as isize, GetCurrentThreadId())));

        let mut message = MSG::default();
        loop {
            let result = GetMessageW(&mut message, None, 0, 0);
            if result.0 <= 0 {
                break;
            }
            if message.hwnd.0.is_null() && message.message == WM_APP_CLOSE {
                break;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }

        let _ = DestroyWindow(hwnd);
    }
}

pub fn close_thread(thread_id: u32) {
    unsafe {
        let _ = PostThreadMessageW(thread_id, WM_APP_CLOSE, WPARAM(0), LPARAM(0));
    }
}

fn fit_view(state: &mut State, width: i32, height: i32) {
    let [min_x, min_y, max_x, max_y] = state.bounds;
    let bw = (max_x - min_x).max(1e-9);
    let bh = (max_y - min_y).max(1e-9);
    let draw_h = (height - STATUS_H).max(32);
    let avail_w = (width as f64 - FIT_MARGIN * 2.0).max(16.0);
    let avail_h = (draw_h as f64 - FIT_MARGIN * 2.0).max(16.0);
    let scale = (avail_w / bw).min(avail_h / bh);
    let scale = scale.clamp(1e-10, 1e10);
    let content_w = bw * scale;
    let content_h = bh * scale;
    let left = (width as f64 - content_w) * 0.5;
    let top = FIT_MARGIN + (draw_h as f64 - FIT_MARGIN * 2.0 - content_h) * 0.5;
    state.scale = scale;
    state.fit_scale = scale;
    state.world_left = min_x - left / scale;
    state.world_top = max_y + top / scale;
    state.fitted = true;
}

fn draw_rect_height(_state: &State, height: i32) -> f64 {
    (height - STATUS_H).max(32) as f64
}

/// One clockwise quarter turn in world coordinates (Y points up).
fn rotate_delta_once(dx: f64, dy: f64) -> (f64, f64) {
    (dy, -dx)
}

fn rotate_point_about_bounds(bounds: [f64; 4], x: f64, y: f64, turns: i32) -> (f64, f64) {
    let [min_x, min_y, max_x, max_y] = bounds;
    let cx = (min_x + max_x) * 0.5;
    let cy = (min_y + max_y) * 0.5;
    let mut dx = x - cx;
    let mut dy = y - cy;
    for _ in 0..turns.rem_euclid(4) {
        let (nx, ny) = rotate_delta_once(dx, dy);
        dx = nx;
        dy = ny;
    }
    (cx + dx, cy + dy)
}

fn rotated_bounds(bounds: [f64; 4], turns: i32) -> [f64; 4] {
    let [min_x, min_y, max_x, max_y] = bounds;
    if turns.rem_euclid(4) == 0 {
        return bounds;
    }
    let corners = [
        (min_x, min_y),
        (min_x, max_y),
        (max_x, min_y),
        (max_x, max_y),
    ];
    let mut out = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for (x, y) in corners {
        let (rx, ry) = rotate_point_about_bounds(bounds, x, y, turns);
        out[0] = out[0].min(rx);
        out[1] = out[1].min(ry);
        out[2] = out[2].max(rx);
        out[3] = out[3].max(ry);
    }
    out
}

fn rotated_world(state: &State, x: f64, y: f64) -> (f64, f64) {
    rotate_point_about_bounds(state.scene.bounds, x, y, state.rotation)
}

fn sx_of(state: &State, x: f64, y: f64) -> i32 {
    let (rx, _) = rotated_world(state, x, y);
    (((rx - state.world_left) * state.scale).round()).clamp(-30000.0, 30000.0) as i32
}

fn sy_of(state: &State, x: f64, y: f64) -> i32 {
    let (_, ry) = rotated_world(state, x, y);
    (((state.world_top - ry) * state.scale).round()).clamp(-30000.0, 30000.0) as i32
}

fn rotate_button_rect(width: i32, height: i32) -> RECT {
    let top = (height - STATUS_H).max(0) + 3;
    let left = (width - ROTATE_BTN_W - 10).max(4);
    RECT {
        left,
        top,
        right: left + ROTATE_BTN_W,
        bottom: top + ROTATE_BTN_H,
    }
}

fn update_scrollbars(hwnd: HWND, state: &State) {
    unsafe {
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let w = client.right.max(1);
        let h = client.bottom.max(1);
        let draw_h = draw_rect_height(state, h) as i32;
        let [min_x, min_y, max_x, max_y] = state.bounds;
        let content_w = ((max_x - min_x) * state.scale).max(1.0);
        let content_h = ((max_y - min_y) * state.scale).max(1.0);
        let total_w = content_w + SCROLL_PAD * 2.0;
        let total_h = content_h + SCROLL_PAD * 2.0;

        let max_scroll_x = (total_w - w as f64).max(0.0);
        let x_pos = if max_scroll_x > 0.0 {
            let raw = SCROLL_PAD - (min_x - state.world_left) * state.scale;
            raw.round().clamp(0.0, max_scroll_x) as i32
        } else {
            0
        };
        // Win32 exposes a scroll range of nMax - nPage + 1, so nMax must be the
        // content extent (minus one), not the maximum scroll position.
        let x_nmax = if max_scroll_x > 0.0 {
            (total_w - 1.0).round().clamp(0.0, 1.0e9) as i32
        } else {
            0
        };
        let info_x = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SCROLLINFO_MASK(SIF_ALL.0 | SIF_DISABLENOSCROLL.0),
            nMin: 0,
            nMax: x_nmax,
            nPage: w as u32,
            nPos: x_pos,
            nTrackPos: x_pos,
        };
        let _ = raw_set_scroll_info(hwnd, SB_HORZ.0, &info_x, 1);

        let max_scroll_y = (total_h - draw_h as f64).max(0.0);
        let y_pos = if max_scroll_y > 0.0 {
            let raw = SCROLL_PAD - (state.world_top - max_y) * state.scale;
            raw.round().clamp(0.0, max_scroll_y) as i32
        } else {
            0
        };
        let y_nmax = if max_scroll_y > 0.0 {
            (total_h - 1.0).round().clamp(0.0, 1.0e9) as i32
        } else {
            0
        };
        let info_y = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SCROLLINFO_MASK(SIF_ALL.0 | SIF_DISABLENOSCROLL.0),
            nMin: 0,
            nMax: y_nmax,
            nPage: draw_h as u32,
            nPos: y_pos,
            nTrackPos: y_pos,
        };
        let _ = raw_set_scroll_info(hwnd, SB_VERT.0, &info_y, 1);
    }
}

fn handle_scroll(hwnd: HWND, state: &mut State, horizontal: bool, code: i32, pos_word: i32) {
    unsafe {
        let bar = if horizontal { SB_HORZ } else { SB_VERT };
        let mut info = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_ALL,
            ..Default::default()
        };
        if GetScrollInfo(hwnd, bar, &mut info).is_err() {
            return;
        }
        let page = info.nPage as i32;
        let max_pos = (info.nMax - page + 1).max(0);
        let target = if code == SB_LINELEFT.0 {
            info.nPos - 28
        } else if code == SB_LINERIGHT.0 {
            info.nPos + 28
        } else if code == SB_PAGELEFT.0 {
            info.nPos - page.max(28)
        } else if code == SB_PAGERIGHT.0 {
            info.nPos + page.max(28)
        } else if code == SB_THUMBTRACK.0 {
            info.nTrackPos
        } else if code == SB_THUMBPOSITION.0 {
            pos_word
        } else if code == SB_LEFT.0 {
            0
        } else if code == SB_RIGHT.0 {
            max_pos
        } else {
            info.nPos
        }
        .clamp(0, max_pos);
        if target == info.nPos && code != SB_THUMBTRACK.0 && code != SB_THUMBPOSITION.0 {
            return;
        }
        let _ = raw_set_scroll_pos(hwnd, bar.0, target, 1);
        state.user_moved = true;
        let [min_x, _min_y, _max_x, max_y] = state.bounds;
        if horizontal {
            state.world_left = min_x - (SCROLL_PAD - target as f64) / state.scale;
        } else {
            state.world_top = max_y + (SCROLL_PAD - target as f64) / state.scale;
        }
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn rotate_view(hwnd: HWND, state: &mut State) {
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
    }
    let w = client.right.max(1);
    let h = client.bottom.max(1);
    if w <= 0 || h <= 0 || state.scale <= 0.0 {
        return;
    }
    let draw_h = draw_rect_height(state, h);
    let was_moved = state.user_moved;
    let center_x = state.world_left + w as f64 * 0.5 / state.scale;
    let center_y = state.world_top - draw_h * 0.5 / state.scale;
    let (rotated_center_x, rotated_center_y) =
        rotate_point_about_bounds(state.scene.bounds, center_x, center_y, 1);
    state.rotation = (state.rotation + 1).rem_euclid(4);
    state.bounds = rotated_bounds(state.scene.bounds, state.rotation);
    if was_moved {
        state.world_left = rotated_center_x - w as f64 * 0.5 / state.scale;
        state.world_top = rotated_center_y + draw_h * 0.5 / state.scale;
    } else {
        fit_view(state, w, h);
    }
    state.last_w = w;
    state.last_h = h;
    update_scrollbars(hwnd, state);
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut State;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }
    let state = unsafe { &mut *ptr };

    match message {
        WM_SIZE => {
            let w = (lparam.0 & 0xFFFF) as i32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as i32;
            if w <= 0 || h <= 0 {
                return LRESULT(0);
            }
            if !state.fitted || !state.user_moved || state.last_w <= 0 || state.last_h <= 0 {
                state.last_w = w;
                state.last_h = h;
                fit_view(state, w, h);
            } else if w != state.last_w || h != state.last_h {
                let old_w = state.last_w.max(1);
                let old_h = state.last_h.max(1);
                let old_draw_h = draw_rect_height(state, old_h);
                let cx = state.world_left + old_w as f64 * 0.5 / state.scale;
                let cy = state.world_top - old_draw_h * 0.5 / state.scale;
                let new_draw_h = draw_rect_height(state, h);
                state.world_left = cx - w as f64 * 0.5 / state.scale;
                state.world_top = cy + new_draw_h * 0.5 / state.scale;
                state.last_w = w;
                state.last_h = h;
            }
            update_scrollbars(hwnd, state);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            unsafe { paint_window(hwnd, state) };
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = (((wparam.0 >> 16) & 0xFFFF) as i16) as i32;
            if delta == 0 {
                return LRESULT(0);
            }
            let screen_x = (lparam.0 & 0xFFFF) as i16 as i32;
            let mut point = POINT {
                x: screen_x,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut point);
            let mx = point.x as f64;
            let my = point.y as f64;
            let world_x = state.world_left + mx / state.scale;
            let world_y = state.world_top - my / state.scale;
            let factor = (delta as f64 / 120.0 * 0.16).exp();
            let min_scale = state.fit_scale * 0.01;
            let max_scale = state.fit_scale * 4000.0;
            let new_scale = (state.scale * factor).clamp(min_scale.max(1e-10), max_scale.min(1e10));
            if (new_scale - state.scale).abs() > 1e-15 {
                state.scale = new_scale;
                state.user_moved = true;
                state.world_left = world_x - mx / state.scale;
                state.world_top = world_y + my / state.scale;
                update_scrollbars(hwnd, state);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut client = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut client) };
            let rotate_rect = rotate_button_rect(client.right.max(1), client.bottom.max(1));
            if x >= rotate_rect.left
                && x <= rotate_rect.right
                && y >= rotate_rect.top
                && y <= rotate_rect.bottom
            {
                unsafe {
                    let _ = SetFocus(Some(hwnd));
                }
                rotate_view(hwnd, state);
                return LRESULT(0);
            }
            state.dragging = true;
            state.drag_x = x;
            state.drag_y = y;
            unsafe {
                SetCapture(hwnd);
                let _ = SetFocus(Some(hwnd));
                let _ = SetCursor(LoadCursorW(None, IDC_SIZEALL).ok());
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            // R rotates the drawing 90° clockwise; Shift is not required.
            if wparam.0 == 0x52 {
                rotate_view(hwnd, state);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if state.dragging {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let dx = x - state.drag_x;
                let dy = y - state.drag_y;
                state.drag_x = x;
                state.drag_y = y;
                if dx != 0 || dy != 0 {
                    state.user_moved = true;
                    state.world_left -= dx as f64 / state.scale;
                    state.world_top += dy as f64 / state.scale;
                    update_scrollbars(hwnd, state);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if state.dragging {
                state.dragging = false;
                unsafe {
                    let _ = ReleaseCapture();
                    let _ = SetCursor(LoadCursorW(None, IDC_ARROW).ok());
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let mut client = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut client) };
            fit_view(state, client.right.max(1), client.bottom.max(1));
            state.user_moved = false;
            state.last_w = client.right.max(1);
            state.last_h = client.bottom.max(1);
            update_scrollbars(hwnd, state);
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            LRESULT(0)
        }
        WM_HSCROLL => {
            let code = (wparam.0 & 0xFFFF) as i32;
            let pos = ((wparam.0 >> 16) & 0xFFFF) as i32;
            handle_scroll(hwnd, state, true, code, pos);
            LRESULT(0)
        }
        WM_VSCROLL => {
            let code = (wparam.0 & 0xFFFF) as i32;
            let pos = ((wparam.0 >> 16) & 0xFFFF) as i32;
            handle_scroll(hwnd, state, false, code, pos);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
            unsafe {
                drop(Box::from_raw(ptr));
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

// ---------------------------------------------------------------------------
// Painting

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct PenKey {
    color: u32,
    width: i32,
    dash: bool,
}

unsafe fn paint_window(hwnd: HWND, state: &mut State) {
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let device = BeginPaint(hwnd, &mut paint);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let w = client.right.max(1);
        let h = client.bottom.max(1);
        let memory = CreateCompatibleDC(Some(device));
        let bitmap: HBITMAP = CreateCompatibleBitmap(device, w, h);
        let old_bitmap = SelectObject(memory, HGDIOBJ(bitmap.0));

        let bg_rgb = if state.dark { 0x1e1f22 } else { 0xfbfbfc };
        let bg = CreateSolidBrush(colorref(bg_rgb));
        FillRect(memory, &client, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));
        let _ = SetBkMode(memory, TRANSPARENT);
        let _ = SetPolyFillMode(memory, ALTERNATE);

        // Fills first so outlines stay readable.
        for prim in &state.scene.prims {
            if let Prim::Fill {
                loops,
                color,
                layer,
                pattern,
            } = prim
            {
                draw_fill(
                    memory,
                    state,
                    loops,
                    resolve_color(*color, layer, &state.scene.layers, state.dark),
                    pattern.as_deref(),
                    bg_rgb,
                );
            }
        }

        // Strokes, with a small pen cache so repeated layers reuse handles.
        let mut pens: HashMap<PenKey, HPEN> = HashMap::new();
        for prim in &state.scene.prims {
            if let Prim::Stroke {
                pts,
                color,
                layer,
                width,
                dash,
            } = prim
            {
                if pts.len() < 2 {
                    continue;
                }
                let rgb = resolve_color(*color, layer, &state.scene.layers, state.dark);
                let width_px = ((*width * 3.8).round() as i32).clamp(1, 8);
                let use_dash = *dash && width_px <= 1;
                let key = PenKey {
                    color: rgb,
                    width: if use_dash { 1 } else { width_px },
                    dash: use_dash,
                };
                let pen = *pens.entry(key).or_insert_with(|| {
                    CreatePen(
                        if use_dash { PS_DASH } else { PS_SOLID },
                        key.width,
                        colorref(rgb),
                    )
                });
                let old_pen = SelectObject(memory, HGDIOBJ(pen.0));
                let screen_pts: Vec<POINT> = pts
                    .iter()
                    .map(|p| POINT {
                        x: sx_of(state, p[0], p[1]),
                        y: sy_of(state, p[0], p[1]),
                    })
                    .collect();
                let _ = Polyline(memory, &screen_pts);
                let _ = SelectObject(memory, old_pen);
            }
        }
        for (_, pen) in pens {
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }

        // Labels.
        let mut fonts: HashMap<(i32, i32), HFONT> = HashMap::new();
        for prim in &state.scene.prims {
            if let Prim::Text {
                at,
                height,
                rot,
                text,
                color,
                layer,
                halign,
                valign,
            } = prim
            {
                if text.is_empty() {
                    continue;
                }
                let rgb = resolve_color(*color, layer, &state.scene.layers, state.dark);
                let height_px = ((height * state.scale).round() as i32).clamp(3, 2000);
                if height_px < 5 {
                    continue;
                }
                let angle_deg = *rot - state.rotation as f64 * 90.0;
                let esc = (angle_deg.rem_euclid(360.0) * 10.0).round() as i32;
                let key = (height_px, esc);
                let font = *fonts.entry(key).or_insert_with(|| {
                    let height_px = height_px.clamp(5, 640);
                    CreateFontW(
                        -height_px,
                        0,
                        esc,
                        esc,
                        FW_NORMAL.0 as i32,
                        0,
                        0,
                        0,
                        FONT_CHARSET(DEFAULT_CHARSET.0),
                        FONT_OUTPUT_PRECISION(OUT_DEFAULT_PRECIS.0),
                        FONT_CLIP_PRECISION(CLIP_DEFAULT_PRECIS.0),
                        FONT_QUALITY(CLEARTYPE_QUALITY.0),
                        0,
                        windows::core::w!("Microsoft YaHei UI"),
                    )
                });
                let old_font = SelectObject(memory, HGDIOBJ(font.0));
                let units: Vec<u16> = text.encode_utf16().collect();
                let mut size = SIZE::default();
                let _ = GetTextExtentPoint32W(memory, &units, &mut size);
                let width_px = size.cx as f64;
                let (sin, cos) = angle_deg.to_radians().sin_cos();
                // Screen direction of local +x and local +y (up).
                let dir_x = cos;
                let dir_y = -sin;
                let down_x = sin;
                let down_y = cos;
                let mut ox = sx_of(state, at[0], at[1]) as f64;
                let mut oy = sy_of(state, at[0], at[1]) as f64;
                let h_off = match *halign {
                    1 | 4 => width_px * 0.5,
                    2 | 5 => width_px,
                    _ => 0.0,
                };
                ox -= dir_x * h_off;
                oy -= dir_y * h_off;
                let v_off = match *valign {
                    1 => 0.0,
                    2 => 0.35 * height_px as f64,
                    3 => 0.82 * height_px as f64,
                    _ => 0.0,
                };
                ox += down_x * v_off;
                oy += down_y * v_off;
                let _ = SetTextColor(memory, colorref(rgb));
                let _ = TextOutW(memory, ox.round() as i32, oy.round() as i32, &units);
                let _ = SelectObject(memory, old_font);
            }
        }
        for (_, font) in fonts {
            let _ = DeleteObject(HGDIOBJ(font.0));
        }

        // Bottom status strip.
        let status_top = (h - STATUS_H).max(0);
        if h > STATUS_H + 30 {
            let strip = RECT {
                left: 0,
                top: status_top,
                right: w,
                bottom: h,
            };
            let strip_rgb = if state.dark { 0x17181b } else { 0xf0f0f3 };
            let brush = CreateSolidBrush(colorref(strip_rgb));
            FillRect(memory, &strip, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));

            let mut message = String::from("滚轮缩放 · 左键拖动平移 · 双击适应窗口 · R 旋转");
            if !state.scene.warnings.is_empty() {
                message.push_str("   ·   ");
                message.push_str(&state.scene.warnings.join("；"));
            }
            let text_width = (w - ROTATE_BTN_W - 36).max(80) as f64;
            let max_chars = ((text_width / 13.0).floor() as usize).max(8);
            if message.chars().count() > max_chars {
                message = message
                    .chars()
                    .take(max_chars.saturating_sub(1))
                    .collect::<String>()
                    + "…";
            }
            let status_font = CreateFontW(
                -13,
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                FONT_CHARSET(DEFAULT_CHARSET.0),
                FONT_OUTPUT_PRECISION(OUT_DEFAULT_PRECIS.0),
                FONT_CLIP_PRECISION(CLIP_DEFAULT_PRECIS.0),
                FONT_QUALITY(DEFAULT_QUALITY.0),
                0,
                windows::core::w!("Microsoft YaHei UI"),
            );
            let old_font = SelectObject(memory, HGDIOBJ(status_font.0));
            let status_text_rgb = if state.dark { 0x9a9da3 } else { 0x70747c };
            let _ = SetTextColor(memory, colorref(status_text_rgb));
            let units: Vec<u16> = message.encode_utf16().collect();
            let _ = TextOutW(memory, 12, status_top + 5, &units);

            // Clickable rotate control at the right end of the status strip.
            let button = rotate_button_rect(w, h);
            let button_bg_rgb = if state.dark { 0x2b2d31 } else { 0xffffff };
            let button_border_rgb = if state.dark { 0x4a4d55 } else { 0xcfd2d9 };
            let button_bg = CreateSolidBrush(colorref(button_bg_rgb));
            let _ = FillRect(memory, &button, button_bg);
            let _ = DeleteObject(HGDIOBJ(button_bg.0));
            let button_border = CreateSolidBrush(colorref(button_border_rgb));
            let _ = FrameRect(memory, &button, button_border);
            let _ = DeleteObject(HGDIOBJ(button_border.0));
            let button_text = "旋转 90°";
            let button_units: Vec<u16> = button_text.encode_utf16().collect();
            let mut button_size = SIZE::default();
            let _ = GetTextExtentPoint32W(memory, &button_units, &mut button_size);
            let _ = SetTextColor(
                memory,
                colorref(if state.dark { 0xd8dadd } else { 0x2b2d31 }),
            );
            let tx = button.left + ((button.right - button.left) - button_size.cx) / 2;
            let ty = button.top + ((button.bottom - button.top) - button_size.cy) / 2;
            let _ = TextOutW(
                memory,
                tx.max(button.left + 2),
                ty.max(button.top + 1),
                &button_units,
            );

            let _ = SelectObject(memory, old_font);
            let _ = DeleteObject(HGDIOBJ(status_font.0));
        }

        let _ = BitBlt(device, 0, 0, w, h, Some(memory), 0, 0, SRCCOPY);
        let _ = SelectObject(memory, old_bitmap);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(memory);
        let _ = EndPaint(hwnd, &paint);
    }
}

unsafe fn draw_fill(
    hdc: HDC,
    state: &State,
    loops: &[Vec<[f64; 2]>],
    rgb: u32,
    pattern: Option<&str>,
    bg_rgb: u32,
) {
    unsafe {
        let mut counts: Vec<i32> = Vec::with_capacity(loops.len());
        let mut points: Vec<POINT> = Vec::new();
        for lp in loops {
            if lp.len() < 3 {
                continue;
            }
            let start = points.len();
            for p in lp {
                points.push(POINT {
                    x: sx_of(state, p[0], p[1]),
                    y: sy_of(state, p[0], p[1]),
                });
            }
            counts.push((points.len() - start) as i32);
        }
        if counts.is_empty() {
            return;
        }
        let brush: HBRUSH = if pattern.is_some() {
            CreateHatchBrush(HS_BDIAGONAL, colorref(rgb))
        } else {
            CreateSolidBrush(colorref(rgb))
        };
        let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
        let old_bk = windows::Win32::Graphics::Gdi::SetBkColor(hdc, colorref(bg_rgb));
        let _ = PolyPolygon(hdc, points.as_ptr(), &counts);
        let _ = windows::Win32::Graphics::Gdi::SetBkColor(hdc, old_bk);
        let _ = SelectObject(hdc, old_brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

fn resolve_color(
    color: ColorRef,
    layer: &str,
    layers: &HashMap<String, LayerStyle>,
    dark: bool,
) -> u32 {
    let layer_color = layers
        .get(layer)
        .map(|style| style.color)
        .unwrap_or(ColorRef::Aci(7));
    let chosen = match color {
        ColorRef::ByLayer | ColorRef::ByBlock => layer_color,
        ColorRef::Aci(0) => layer_color,
        other => other,
    };
    match chosen {
        ColorRef::Rgb(rgb) => rgb & 0x00FF_FFFF,
        ColorRef::Aci(index) => aci_rgb(index, dark),
        ColorRef::ByLayer | ColorRef::ByBlock => aci_rgb(7, dark),
    }
}

fn aci_rgb(index: u8, dark: bool) -> u32 {
    match index {
        0 => {
            if dark {
                0xFFFFFF
            } else {
                0x000000
            }
        }
        1 => 0xFF0000,
        2 => 0xFFFF00,
        3 => 0x00FF00,
        4 => 0x00FFFF,
        5 => 0x0000FF,
        6 => 0xFF00FF,
        7 => {
            if dark {
                0xFFFFFF
            } else {
                0x000000
            }
        }
        8 => 0x808080,
        9 => 0xC0C0C0,
        10..=249 => {
            let i = index as usize - 10;
            let group = i / 10;
            let sub = i % 10;
            let hue = (group as f64 * 15.0) % 360.0;
            let value = (0.95 - sub as f64 * 0.065).clamp(0.25, 0.95);
            let (r, g, b) = hsv_to_rgb(hue, 0.9, value);
            ((r as u32) << 16) | ((g as u32) << 8) | b as u32
        }
        250..=255 => {
            let step = (index - 245) as u32;
            let level = (0x20 + step * 0x22).min(0xFF);
            (level << 16) | (level << 8) | level
        }
    }
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (u8, u8, u8) {
    let c = v * s;
    let h6 = (h / 60.0) % 6.0;
    let x = c * (1.0 - ((h6 % 2.0) - 1.0).abs());
    let (r, g, b) = match h6 as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    (
        ((r + m) * 255.0).round() as u8,
        ((g + m) * 255.0).round() as u8,
        ((b + m) * 255.0).round() as u8,
    )
}

fn colorref(rgb: u32) -> COLORREF {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    COLORREF(r | (g << 8) | (b << 16))
}

/// Small helper used by tests to exercise the view transform without a window.
#[allow(dead_code)]
fn view_point(state: &State, p: [f64; 2]) -> (i32, i32) {
    (sx_of(state, p[0], p[1]), sy_of(state, p[0], p[1]))
}

#[cfg(test)]
mod tests {
    use super::{rotate_point_about_bounds, rotated_bounds};

    #[test]
    fn quarter_turn_swaps_width_and_height_around_center() {
        let bounds = [0.0, 0.0, 100.0, 50.0];
        let turned = rotated_bounds(bounds, 1);
        assert!((turned[0] - 25.0).abs() < 1e-9);
        assert!((turned[1] + 25.0).abs() < 1e-9);
        assert!((turned[2] - 75.0).abs() < 1e-9);
        assert!((turned[3] - 75.0).abs() < 1e-9);
    }

    #[test]
    fn four_turns_restore_the_original_bounds() {
        let bounds = [-12.0, 4.0, 36.0, 20.0];
        let turned = rotated_bounds(bounds, 4);
        for (a, b) in bounds.iter().zip(turned.iter()) {
            assert!((a - b).abs() < 1e-9);
        }
        let (x, y) = rotate_point_about_bounds(bounds, 10.0, 8.0, 4);
        assert!((x - 10.0).abs() < 1e-9 && (y - 8.0).abs() < 1e-9);
    }
}
