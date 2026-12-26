//! Native GDI child window with a small orthographic software renderer for
//! STL / OBJ / 3MF meshes: drag to orbit, wheel to zoom, double-click to reset.

use std::ffi::c_void;
use std::sync::mpsc;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateSolidBrush,
    DeleteDC, DeleteObject, EndPaint, FillRect, FrameRect, GetTextExtentPoint32W, InvalidateRect,
    SelectObject, SetBkMode, SetTextColor, StretchDIBits, TextOutW, UpdateWindow, BITMAPINFO,
    BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_QUALITY, DIB_RGB_COLORS,
    FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY, FW_NORMAL, HBITMAP,
    HGDIOBJ, OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, LoadCursorW, PostQuitMessage, PostThreadMessageW, RegisterClassW, SetCursor,
    SetWindowLongPtrW, TranslateMessage, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA,
    IDC_ARROW, IDC_SIZEALL, MSG, WINDOW_EX_STYLE, WM_APP, WM_CAPTURECHANGED, WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_PAINT, WM_SIZE, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_VISIBLE,
};

use crate::mesh::Model;

pub const WM_APP_CLOSE: u32 = WM_APP + 0x72;

const CLASS_NAME: PCWSTR = windows::core::w!("peekrs-mesh3d");
const STATUS_H: i32 = 26;
const RESET_BTN_W: i32 = 88;
const RESET_BTN_H: i32 = 20;
const DEFAULT_YAW: f32 = -0.62;
const DEFAULT_PITCH: f32 = 0.42;
const MIN_ZOOM: f32 = 0.15;
const MAX_ZOOM: f32 = 12.0;

struct State {
    model: Model,
    dark: bool,
    yaw: f32,
    pitch: f32,
    zoom: f32,
    last_w: i32,
    last_h: i32,
    dragging: bool,
    drag_x: i32,
    drag_y: i32,
}

pub fn run(
    model: Model,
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
            WS_CHILD | WS_CLIPCHILDREN | WS_VISIBLE,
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
                let _ = ready.send(Err(format!("无法创建 3D 模型预览窗口（{error}）")));
                return;
            }
        };

        let state = Box::new(State {
            model,
            dark,
            yaw: DEFAULT_YAW,
            pitch: DEFAULT_PITCH,
            zoom: 1.0,
            last_w: width.max(1),
            last_h: height.max(1),
            dragging: false,
            drag_x: 0,
            drag_y: 0,
        });
        let ptr = Box::into_raw(state);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);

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

fn reset_button_rect(width: i32, height: i32) -> RECT {
    let top = (height - STATUS_H).max(0) + 3;
    let left = (width - RESET_BTN_W - 10).max(4);
    RECT {
        left,
        top,
        right: left + RESET_BTN_W,
        bottom: top + RESET_BTN_H,
    }
}

fn reset_view(state: &mut State) {
    state.yaw = DEFAULT_YAW;
    state.pitch = DEFAULT_PITCH;
    state.zoom = 1.0;
}

fn colorref(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
}

/// Rotates a point around Y (yaw) then X (pitch); returns view-space x/y/z
/// where +z points toward the viewer.
fn rotate_point(point: [f32; 3], yaw: f32, pitch: f32) -> [f32; 3] {
    let (sin_y, cos_y) = yaw.sin_cos();
    let (sin_p, cos_p) = pitch.sin_cos();
    let x = point[0] * cos_y + point[2] * sin_y;
    let z = -point[0] * sin_y + point[2] * cos_y;
    let y = point[1] * cos_p - z * sin_p;
    let z = point[1] * sin_p + z * cos_p;
    [x, y, z]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn render_pixels(
    model: &Model,
    width: i32,
    draw_height: i32,
    yaw: f32,
    pitch: f32,
    zoom: f32,
    dark: bool,
) -> Vec<u32> {
    let width = width.max(1) as usize;
    let draw_height = draw_height.max(1) as usize;
    let bg_rgb: u32 = if dark { 0x1e1f22 } else { 0xfbfbfc };
    let bg = bg_rgb;
    let mut pixels = vec![bg; width * draw_height];
    let mut depth = vec![f32::NEG_INFINITY; width * draw_height];

    let cx = width as f32 * 0.5;
    let cy = draw_height as f32 * 0.5;
    let unit = 0.40 * width.min(draw_height) as f32 * zoom;
    if unit <= 0.01 {
        return pixels;
    }
    let base = if dark {
        [116.0f32, 166.0, 232.0]
    } else {
        [54.0f32, 112.0, 190.0]
    };
    let light_raw = [0.32f32, 0.46, 0.83];
    let light_len =
        (light_raw[0] * light_raw[0] + light_raw[1] * light_raw[1] + light_raw[2] * light_raw[2])
            .sqrt();
    let light = [
        light_raw[0] / light_len,
        light_raw[1] / light_len,
        light_raw[2] / light_len,
    ];

    for triangle in &model.triangles {
        let a = rotate_point(triangle[0], yaw, pitch);
        let b = rotate_point(triangle[1], yaw, pitch);
        let c = rotate_point(triangle[2], yaw, pitch);
        let mut normal = cross(sub(b, a), sub(c, a));
        let normal_len =
            (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
        if normal_len <= 1e-8 {
            continue;
        }
        normal = [
            normal[0] / normal_len,
            normal[1] / normal_len,
            normal[2] / normal_len,
        ];
        if normal[2] < 0.0 {
            normal = [-normal[0], -normal[1], -normal[2]];
        }
        let diffuse =
            (normal[0] * light[0] + normal[1] * light[1] + normal[2] * light[2]).clamp(0.0, 1.0);
        let shade = 0.28 + 0.72 * diffuse;
        let rgb = [
            (base[0] * shade).round().clamp(0.0, 255.0) as u32,
            (base[1] * shade).round().clamp(0.0, 255.0) as u32,
            (base[2] * shade).round().clamp(0.0, 255.0) as u32,
        ];
        let color = (rgb[0] << 16) | (rgb[1] << 8) | rgb[2];

        let x0 = cx + a[0] * unit;
        let y0 = cy - a[1] * unit;
        let z0 = a[2];
        let mut x1 = cx + b[0] * unit;
        let mut y1 = cy - b[1] * unit;
        let mut z1 = b[2];
        let mut x2 = cx + c[0] * unit;
        let mut y2 = cy - c[1] * unit;
        let mut z2 = c[2];
        let mut area = (x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0);
        if area.abs() < 1e-4 {
            continue;
        }
        if area < 0.0 {
            std::mem::swap(&mut x1, &mut x2);
            std::mem::swap(&mut y1, &mut y2);
            std::mem::swap(&mut z1, &mut z2);
            area = -area;
        }

        let min_x = x0.min(x1).min(x2).floor().max(0.0) as i32;
        let max_x = (x0.max(x1).max(x2).ceil() as i32).min(width as i32 - 1);
        let min_y = y0.min(y1).min(y2).floor().max(0.0) as i32;
        let max_y = (y0.max(y1).max(y2).ceil() as i32).min(draw_height as i32 - 1);
        if min_x > max_x || min_y > max_y {
            continue;
        }
        let inv_area = 1.0 / area;
        for py in min_y..=max_y {
            let fy = py as f32 + 0.5;
            for px in min_x..=max_x {
                let fx = px as f32 + 0.5;
                let w0 = ((x1 - fx) * (y2 - fy) - (x2 - fx) * (y1 - fy)) * inv_area;
                let w1 = ((x2 - fx) * (y0 - fy) - (x0 - fx) * (y2 - fy)) * inv_area;
                let w2 = 1.0 - w0 - w1;
                if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                    continue;
                }
                let z = w0 * z0 + w1 * z1 + w2 * z2;
                let index = py as usize * width + px as usize;
                if z > depth[index] {
                    depth[index] = z;
                    pixels[index] = color;
                }
            }
        }
    }
    pixels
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
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            unsafe { paint_window(hwnd, state) };
            LRESULT(0)
        }
        WM_SIZE => {
            let mut client = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut client) };
            state.last_w = client.right.max(1);
            state.last_h = client.bottom.max(1);
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            reset_view(state);
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut client = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut client) };
            let button = reset_button_rect(client.right.max(1), client.bottom.max(1));
            if x >= button.left && x <= button.right && y >= button.top && y <= button.bottom {
                reset_view(state);
                let _ = unsafe { SetFocus(Some(hwnd)) };
                let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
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
        WM_MOUSEMOVE => {
            if state.dragging {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let dx = x - state.drag_x;
                let dy = y - state.drag_y;
                state.drag_x = x;
                state.drag_y = y;
                if dx != 0 || dy != 0 {
                    state.yaw += dx as f32 * 0.012;
                    state.pitch = (state.pitch + dy as f32 * 0.012).clamp(-1.55, 1.55);
                    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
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
        WM_CAPTURECHANGED => {
            state.dragging = false;
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            if delta != 0 {
                state.zoom =
                    (state.zoom * (delta as f32 / 120.0 * 0.14).exp()).clamp(MIN_ZOOM, MAX_ZOOM);
                let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == 0x52 {
                reset_view(state);
                let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            }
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

unsafe fn paint_window(hwnd: HWND, state: &State) {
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

        let bg_rgb: u32 = if state.dark { 0x1e1f22 } else { 0xfbfbfc };
        let bg = CreateSolidBrush(colorref(bg_rgb));
        FillRect(memory, &client, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));
        let _ = SetBkMode(memory, TRANSPARENT);

        let draw_height = (h - STATUS_H).max(1);
        let pixels = render_pixels(
            &state.model,
            w,
            draw_height,
            state.yaw,
            state.pitch,
            state.zoom,
            state.dark,
        );
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -draw_height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = 0;
        let _ = StretchDIBits(
            memory,
            0,
            0,
            w,
            draw_height,
            0,
            0,
            w,
            draw_height,
            Some(pixels.as_ptr() as *const c_void),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );

        let status_top = (h - STATUS_H).max(0);
        if h > STATUS_H + 30 {
            let strip = RECT {
                left: 0,
                top: status_top,
                right: w,
                bottom: h,
            };
            let strip_rgb: u32 = if state.dark { 0x17181b } else { 0xf0f0f3 };
            let brush = CreateSolidBrush(colorref(strip_rgb));
            FillRect(memory, &strip, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));

            let mut message = format!(
                "{} · {} 个三角面 · 左键拖动旋转 · 滚轮缩放 · 双击复位视图",
                state.model.format, state.model.triangle_count
            );
            if !state.model.warnings.is_empty() {
                message.push_str("   ·   ");
                message.push_str(&state.model.warnings.join("；"));
            }
            let text_width = (w - RESET_BTN_W - 36).max(80) as f64;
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
            let status_text_rgb: u32 = if state.dark { 0x9a9da3 } else { 0x70747c };
            let _ = SetTextColor(memory, colorref(status_text_rgb));
            let units: Vec<u16> = message.encode_utf16().collect();
            let _ = TextOutW(memory, 12, status_top + 5, &units);

            let button = reset_button_rect(w, h);
            let button_bg_rgb: u32 = if state.dark { 0x2b2d31 } else { 0xffffff };
            let button_border_rgb: u32 = if state.dark { 0x4a4d55 } else { 0xcfd2d9 };
            let button_bg = CreateSolidBrush(colorref(button_bg_rgb));
            let _ = FillRect(memory, &button, button_bg);
            let _ = DeleteObject(HGDIOBJ(button_bg.0));
            let button_border = CreateSolidBrush(colorref(button_border_rgb));
            let _ = FrameRect(memory, &button, button_border);
            let _ = DeleteObject(HGDIOBJ(button_border.0));
            let button_text = "复位视图";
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::Model;

    #[test]
    fn rotation_preserves_vector_length() {
        let rotated = rotate_point([1.0, 2.0, -3.0], 0.7, -0.5);
        let len =
            (rotated[0] * rotated[0] + rotated[1] * rotated[1] + rotated[2] * rotated[2]).sqrt();
        let expected = (1.0f32 + 4.0 + 9.0).sqrt();
        assert!((len - expected).abs() < 1e-4);
    }

    #[test]
    fn renders_centered_triangle() {
        let model = Model {
            triangles: vec![[[-0.5, -0.5, 0.0], [0.5, -0.5, 0.0], [0.0, 0.5, 0.0]]],
            format: "STL",
            triangle_count: 1,
            warnings: vec![],
        };
        let pixels = render_pixels(&model, 200, 160, 0.0, 0.0, 1.0, false);
        let background = pixels[0];
        assert!(pixels.iter().any(|pixel| *pixel != background));
    }
}
