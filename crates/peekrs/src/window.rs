//! The preview window.
//!
//! One borderless window is created at startup and reused for every preview: it
//! is shown, resized and repainted in place, and hidden (never destroyed) when
//! the preview closes. Keeping the HWND alive is the whole point - the crash
//! that motivated this rewrite was a viewer trying to show a window that had
//! already been destroyed.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GetMonitorInfoW,
    GetStockObject, InvalidateRect, MonitorFromPoint, SetStretchBltMode, StretchDIBits, BITMAPINFO,
    BITMAPINFOHEADER, DEFAULT_GUI_FONT, DIB_RGB_COLORS, HALFTONE, HGDIOBJ, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_SPACE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos,
    GetForegroundWindow, IsWindowVisible, LoadCursorW, MoveWindow, PostQuitMessage, RegisterClassW,
    SendMessageW, SetForegroundWindow, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW,
    ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY, HWND_TOP, IDC_ARROW, SWP_SHOWWINDOW, SW_HIDE,
    SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND,
    WM_KEYDOWN, WM_PAINT, WM_SETFONT, WM_SIZE, WNDCLASSW, WS_CHILD, WS_EX_TOOLWINDOW, WS_POPUP,
    WS_VISIBLE, WS_VSCROLL,
};

use crate::host::Host;
use crate::render::Rendered;

/// Posted by the keyboard hook: toggle the preview for the current selection.
pub const MSG_TOGGLE: u32 = WM_APP + 1;
/// Posted by the keyboard hook: close the preview.
pub const MSG_CLOSE: u32 = WM_APP + 2;

/// Fill used behind pictures.
const BACKGROUND: COLORREF = COLORREF(0x0020_2020);

enum Content {
    Empty,
    Image {
        bgra: Vec<u8>,
        width: i32,
        height: i32,
    },
    Text {
        body: String,
        compact: bool,
    },
}

struct State {
    hwnd: HWND,
    edit: HWND,
    content: Content,
    path: Option<PathBuf>,
    host: Option<Host>,
}

impl Default for State {
    fn default() -> Self {
        State {
            hwnd: HWND::default(),
            edit: HWND::default(),
            content: Content::Empty,
            path: None,
            host: None,
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Creates the single preview window, hidden.
pub fn create(host: Host) -> Result<(), String> {
    unsafe {
        let module = GetModuleHandleW(None).map_err(|error| error.to_string())?;
        let instance = HINSTANCE(module.0);

        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("peekrs-preview"),
            ..Default::default()
        };
        RegisterClassW(&class);

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("peekrs-preview"),
            w!("peekrs"),
            WS_POPUP,
            0,
            0,
            640,
            480,
            None,
            None,
            Some(instance),
            None,
        )
        .map_err(|error| format!("创建预览窗口失败：{error}"))?;

        STATE.with(|state| {
            let mut state = state.borrow_mut();
            state.hwnd = hwnd;
            state.host = Some(host);
        });
    }

    Ok(())
}

pub fn hwnd() -> HWND {
    STATE.with(|state| state.borrow().hwnd)
}

pub fn is_visible() -> bool {
    STATE.with(|state| {
        let state = state.borrow();
        !state.hwnd.0.is_null() && unsafe { IsWindowVisible(state.hwnd).as_bool() }
    })
}

pub fn hide() {
    STATE.with(|state| {
        let state = state.borrow();
        if !state.hwnd.0.is_null() {
            unsafe {
                let _ = ShowWindow(state.hwnd, SW_HIDE);
            }
        }
    });
}

/// Shows `path`, or hides the window when it is already up.
pub fn toggle_selection(foreground: HWND) {
    if is_visible() {
        hide();
        return;
    }

    match crate::selection::selected_path(foreground) {
        Some(path) => show_path(path),
        None => crate::log::write("没有取到资源管理器里的选中项"),
    }
}

/// Renders `path` through plugins first, then the built-in renderers.
pub fn show_path(path: PathBuf) {
    let rendered = render(&path);

    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.path = Some(path);
        state.content = match rendered {
            Rendered::Image {
                bgra,
                width,
                height,
            } => Content::Image {
                bgra,
                width,
                height,
            },
            Rendered::Text(body) => Content::Text {
                body,
                compact: false,
            },
            Rendered::Message(message) => Content::Text {
                body: message,
                compact: true,
            },
        };
        state.present();
    });
}

fn render(path: &Path) -> Rendered {
    let (_, _, width, height) = work_area();
    let plugin_output = STATE.with(|state| {
        state
            .borrow()
            .host
            .as_ref()
            .and_then(|host| host.render(path, width, height, false))
    });

    plugin_output
        .or_else(|| crate::render::builtin(path))
        .unwrap_or_else(|| {
            Rendered::Message(format!("没有可以预览这个文件的方式：{}", path.display()))
        })
}

impl State {
    fn present(&mut self) {
        if self.hwnd.0.is_null() {
            return;
        }

        if !self.edit.0.is_null() {
            unsafe {
                let _ = DestroyWindow(self.edit);
            }
            self.edit = HWND::default();
        }

        if let Content::Text { body, .. } = &self.content {
            let mut units: Vec<u16> = body.encode_utf16().collect();
            units.push(0);

            let style = WS_CHILD.0
                | WS_VISIBLE.0
                | WS_VSCROLL.0
                | ES_MULTILINE as u32
                | ES_READONLY as u32
                | ES_AUTOVSCROLL as u32;

            let edit = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("EDIT"),
                    PCWSTR(units.as_ptr()),
                    WINDOW_STYLE(style),
                    0,
                    0,
                    100,
                    100,
                    Some(self.hwnd),
                    None,
                    None,
                    None,
                )
            };

            if let Ok(edit) = edit {
                self.edit = edit;
                let font = unsafe { GetStockObject(DEFAULT_GUI_FONT) };
                unsafe {
                    SendMessageW(
                        edit,
                        WM_SETFONT,
                        Some(WPARAM(font.0 as usize)),
                        Some(LPARAM(1)),
                    );
                }
            }
        }

        let (width, height) = fit_size(&self.content);
        let (left, top, work_w, work_h) = work_area();
        let x = left + (work_w - width).max(0) / 2;
        let y = top + (work_h - height).max(0) / 2;

        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOP),
                x,
                y,
                width,
                height,
                SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = InvalidateRect(Some(self.hwnd), None, true);
        }

        self.resize_child();
    }

    fn resize_child(&mut self) {
        if self.edit.0.is_null() {
            return;
        }

        let mut rect = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rect);
            let _ = MoveWindow(self.edit, 0, 0, rect.right, rect.bottom, true);
        }
    }
}

fn fit_size(content: &Content) -> (i32, i32) {
    let (_, _, work_w, work_h) = work_area();
    let max_w = (work_w as f32 * 0.86) as i32;
    let max_h = (work_h as f32 * 0.86) as i32;

    match content {
        Content::Image { width, height, .. } => {
            let scale = (max_w as f32 / *width as f32)
                .min(max_h as f32 / *height as f32)
                .min(1.0);
            (
                ((*width as f32 * scale) as i32).clamp(240, max_w),
                ((*height as f32 * scale) as i32).clamp(180, max_h),
            )
        }
        Content::Text { compact, .. } => {
            if *compact {
                (560.min(max_w), 340.min(max_h))
            } else {
                (960.min(max_w), 700.min(max_h))
            }
        }
        Content::Empty => (600.min(max_w), 400.min(max_h)),
    }
}

fn work_area() -> (i32, i32, i32, i32) {
    unsafe {
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);

        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };

        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let area = info.rcWork;
            return (
                area.left,
                area.top,
                area.right - area.left,
                area.bottom - area.top,
            );
        }
    }

    (0, 0, 1280, 800)
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            STATE.with(|state| state.borrow_mut().resize_child());
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let key = wparam.0 as u16;
            if key == VK_ESCAPE.0 || key == VK_SPACE.0 {
                hide();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            hide();
            LRESULT(0)
        }
        MSG_TOGGLE => {
            toggle_selection(GetForegroundWindow());
            LRESULT(0)
        }
        MSG_CLOSE => {
            hide();
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut paint_struct = PAINTSTRUCT::default();
        let device = BeginPaint(hwnd, &mut paint_struct);

        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);

        let brush = CreateSolidBrush(BACKGROUND);
        FillRect(device, &client, brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));

        STATE.with(|state| {
            let state = state.borrow();
            if let Content::Image {
                bgra,
                width,
                height,
            } = &state.content
            {
                let (draw_w, draw_h) = fit_into(*width, *height, client.right, client.bottom);
                let x = (client.right - draw_w) / 2;
                let y = (client.bottom - draw_h) / 2;

                let mut info = BITMAPINFO::default();
                info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
                info.bmiHeader.biWidth = *width;
                // Negative height: rows are stored top-down, like every decoder
                // and every GPU want them.
                info.bmiHeader.biHeight = -*height;
                info.bmiHeader.biPlanes = 1;
                info.bmiHeader.biBitCount = 32;
                info.bmiHeader.biCompression = 0; // BI_RGB

                SetStretchBltMode(device, HALFTONE);
                StretchDIBits(
                    device,
                    x,
                    y,
                    draw_w,
                    draw_h,
                    0,
                    0,
                    *width,
                    *height,
                    Some(bgra.as_ptr() as *const c_void),
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
        });

        let _ = EndPaint(hwnd, &paint_struct);
    }
}

fn fit_into(width: i32, height: i32, max_w: i32, max_h: i32) -> (i32, i32) {
    if width <= 0 || height <= 0 || max_w <= 0 || max_h <= 0 {
        return (0, 0);
    }

    let scale = (max_w as f32 / width as f32)
        .min(max_h as f32 / height as f32)
        .min(1.0);

    (
        (width as f32 * scale).max(1.0) as i32,
        (height as f32 * scale).max(1.0) as i32,
    )
}
