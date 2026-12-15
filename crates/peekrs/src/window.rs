//! The preview window.
//!
//! One borderless window is created at startup and reused for every preview: it
//! is shown, resized and repainted in place, and hidden (never destroyed) when
//! the preview closes. Keeping the HWND alive is the whole point - the crash
//! that motivated this rewrite was a viewer trying to show a window that had
//! already been destroyed.
//!
//! Rendering never happens on this thread. `show_path` puts "正在生成" in the
//! window immediately and hands the file to a worker; when the worker posts
//! `MSG_RENDERED`, the window swaps in the real content. That keeps the space
//! bar responsive when a plugin has to start Word, and it means a plugin that
//! panics costs one preview instead of the whole process.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GetMonitorInfoW,
    GetStockObject, InvalidateRect, MonitorFromPoint, SetStretchBltMode, StretchDIBits, BITMAPINFO,
    BITMAPINFOHEADER, DEFAULT_GUI_FONT, DIB_RGB_COLORS, FONT_CHARSET, FONT_CLIP_PRECISION,
    FONT_OUTPUT_PRECISION, FONT_QUALITY, HALFTONE, HFONT, HGDIOBJ, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_LEFT, VK_RIGHT, VK_SPACE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos,
    GetForegroundWindow, IsWindowVisible, LoadCursorW, LoadIconW, MoveWindow, PostMessageW,
    PostQuitMessage, RegisterClassW, SendMessageW, SetForegroundWindow, SetWindowPos, ShowWindow,
    CS_HREDRAW, CS_VREDRAW, ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY, HWND_TOP, IDC_ARROW,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_APP, WM_CLOSE,
    WM_COMMAND, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_PAINT, WM_SETFONT, WM_SIZE, WNDCLASSW,
    WS_CHILD, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE, WS_VSCROLL,
};

use crate::host::Host;
use crate::render::Rendered;

/// Posted by the keyboard hook: toggle the preview for the current selection.
pub const MSG_TOGGLE: u32 = WM_APP + 1;
/// Posted by the keyboard hook: close the preview.
pub const MSG_CLOSE: u32 = WM_APP + 2;
/// Posted by the keyboard hook: move to the previous/next file (`WPARAM` delta).
pub const MSG_NAV: u32 = WM_APP + 3;
/// Posted by the render worker when a result is waiting in `PENDING`.
pub const MSG_RENDERED: u32 = WM_APP + 4;

/// Fill used behind pictures.
const BACKGROUND: COLORREF = COLORREF(0x0020_2020);
/// How long a preview must have owned the foreground before losing it counts as
/// "the user clicked away" rather than "the window never got the focus".
const FOCUS_GRACE_MS: u128 = 200;

static HOST: Mutex<Option<Host>> = Mutex::new(None);
static RENDER_LOCK: Mutex<()> = Mutex::new(());
static PENDING: Mutex<Option<(u64, Rendered)>> = Mutex::new(None);
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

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
    font: HFONT,
    content: Content,
    path: Option<PathBuf>,
    generation: u64,
    activated_at: Option<Instant>,
}

impl Default for State {
    fn default() -> Self {
        State {
            hwnd: HWND::default(),
            edit: HWND::default(),
            font: HFONT::default(),
            content: Content::Empty,
            path: None,
            generation: 0,
            activated_at: None,
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Runs `f` against the window state, or does nothing when the state is already
/// borrowed. `SetWindowPos` and `ShowWindow` can deliver `WM_PAINT`
/// synchronously from inside a state mutation, so re-entrancy is normal here and
/// must not panic: a skipped paint is re-requested by the `InvalidateRect` at the
/// end of `present`.
fn with_state_mut<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|slot| slot.try_borrow_mut().ok().map(|mut state| f(&mut state)))
}

fn with_state<R>(f: impl FnOnce(&State) -> R) -> Option<R> {
    STATE.with(|slot| slot.try_borrow().ok().map(|state| f(&state)))
}

/// Creates the single preview window (hidden) and installs the tray icon.
pub fn init(host: Host) -> Result<(), String> {
    *HOST.lock().unwrap_or_else(|error| error.into_inner()) = Some(host);

    unsafe {
        let module = GetModuleHandleW(None).map_err(|error| error.to_string())?;
        let instance = HINSTANCE(module.0);

        // Icon resource 1 is the one `build.rs` embeds from `assets/peekrs.ico`.
        let icon = LoadIconW(Some(instance), PCWSTR(1 as *const u16)).unwrap_or_default();

        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hIcon: icon,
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

        // Windows 11 rounds popup corners on request; older builds ignore it.
        let preference = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &preference as *const _ as *const c_void,
            size_of::<i32>() as u32,
        );

        STATE.with(|state| {
            if let Ok(mut state) = state.try_borrow_mut() {
                state.hwnd = hwnd;
            }
        });
        crate::tray::add(hwnd, icon);
    }

    Ok(())
}

pub fn hwnd() -> HWND {
    with_state(|state| state.hwnd).unwrap_or_default()
}

pub fn is_visible() -> bool {
    with_state(|state| !state.hwnd.0.is_null() && unsafe { IsWindowVisible(state.hwnd).as_bool() })
        .unwrap_or(false)
}

pub fn hide() {
    with_state_mut(State::close_preview);
}

/// Shows `path`, or hides the window when it is already up.
pub fn toggle_selection(foreground: HWND) {
    if is_visible() {
        hide();
        return;
    }

    match crate::selection::selected_path(foreground) {
        Some(path) => {
            crate::log::write(&format!(
                "空格：前台={} 选中={}",
                crate::hook::class_of_window(foreground),
                path.display()
            ));
            show_path(path)
        }
        None => crate::log::write(&format!(
            "空格：前台={} 但没有取到选中项（{}）",
            crate::hook::class_of_window(foreground),
            crate::hook::gate_report(foreground)
        )),
    }
}

/// Starts an asynchronous preview of `path`.
pub fn show_path(path: PathBuf) {
    with_state_mut(|state| state.begin(path));
}

impl State {
    fn begin(&mut self, path: PathBuf) {
        self.generation = NEXT_GENERATION.fetch_add(1, Ordering::SeqCst);

        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());

        // The window appears before the work starts: a preview that takes two
        // seconds to decode should still feel like it answered the key press.
        self.content = Content::Text {
            body: format!("正在生成预览…\n\n{name}"),
            compact: true,
        };
        self.path = Some(path.clone());
        self.present();

        let generation = self.generation;
        // HWND is not `Send`; the raw value is, and the worker only posts to it.
        let window = self.hwnd.0 as isize;

        std::thread::spawn(move || {
            let rendered = render_file(&path);
            *PENDING.lock().unwrap_or_else(|error| error.into_inner()) =
                Some((generation, rendered));
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(window as *mut c_void)),
                    MSG_RENDERED,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
    }

    fn apply_pending(&mut self) {
        let pending = PENDING
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();

        let Some((generation, rendered)) = pending else {
            return;
        };
        // A newer space press or arrow move has already superseded this result.
        if generation != self.generation {
            return;
        }

        self.content = match rendered {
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
        self.present();
    }

    fn close_preview(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }

        if !self.edit.0.is_null() {
            unsafe {
                let _ = DestroyWindow(self.edit);
            }
            self.edit = HWND::default();
        }

        // Bitmaps are the only thing here worth real memory; drop them instead
        // of keeping the last preview alive until the next key press.
        self.content = Content::Empty;
        self.path = None;
        self.generation = NEXT_GENERATION.fetch_add(1, Ordering::SeqCst);
        self.activated_at = None;
    }

    fn step(&mut self, delta: i32) {
        let Some(current) = self.path.clone() else {
            return;
        };
        if let Some(next) = neighbour(&current, delta) {
            self.begin(next);
        }
    }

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
                let font = self.ui_font();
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

        let (width, height) = fit_size(&self.content, self.dpi());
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

    fn dpi(&self) -> u32 {
        unsafe { GetDpiForWindow(self.hwnd) }.max(96)
    }

    /// A UI font scaled for the current monitor; the stock font is bitmap based
    /// and would stay tiny on a 150% display.
    fn ui_font(&mut self) -> HFONT {
        if !self.font.0.is_null() {
            return self.font;
        }

        let height = -(((14 * self.dpi()) / 96).max(12) as i32);
        self.font = unsafe {
            CreateFontW(
                height,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                FONT_CHARSET(1),
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                FONT_QUALITY(5),
                0,
                w!("Microsoft YaHei UI"),
            )
        };

        if self.font.0.is_null() {
            self.font = unsafe { HFONT(GetStockObject(DEFAULT_GUI_FONT).0) };
        }

        self.font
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

/// Renders one file, plugins first. Panics are contained here so a broken
/// plugin can only fail its own preview.
fn render_file(path: &Path) -> Rendered {
    let _guard = RENDER_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());

    let from_plugin = catch_unwind(AssertUnwindSafe(|| {
        let host = HOST.lock().unwrap_or_else(|error| error.into_inner());
        host.as_ref().and_then(|host| {
            let (_, _, width, height) = work_area();
            host.render(path, width, height, false)
        })
    }))
    .unwrap_or_else(|_| {
        crate::log::write("插件渲染时 panic，已隔离");
        None
    });

    from_plugin
        .or_else(|| catch_unwind(AssertUnwindSafe(|| crate::render::builtin(path))).unwrap_or(None))
        .unwrap_or_else(|| {
            Rendered::Message(format!("没有可以预览这个文件的方式：{}", path.display()))
        })
}

/// Previous/next file in the same folder, in case-insensitive name order.
fn neighbour(current: &Path, delta: i32) -> Option<PathBuf> {
    let folder = current.parent()?;
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();

    files.sort_by_key(|path| {
        path.file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    });

    let index = files.iter().position(|path| path == current)?;
    let target = index as i32 + delta;
    if target < 0 || target as usize >= files.len() {
        return None;
    }

    Some(files[target as usize].clone())
}

fn fit_size(content: &Content, dpi: u32) -> (i32, i32) {
    let (_, _, work_w, work_h) = work_area();
    let max_w = (work_w as f32 * 0.86) as i32;
    let max_h = (work_h as f32 * 0.86) as i32;
    let scale = |value: i32| -> i32 { (value as u32 * dpi / 96) as i32 };

    match content {
        Content::Image { width, height, .. } => {
            let fit = (max_w as f32 / *width as f32)
                .min(max_h as f32 / *height as f32)
                .min(1.0);
            (
                ((*width as f32 * fit) as i32).clamp(240, max_w),
                ((*height as f32 * fit) as i32).clamp(180, max_h),
            )
        }
        Content::Text { compact, .. } => {
            if *compact {
                (scale(560).min(max_w), scale(340).min(max_h))
            } else {
                (scale(960).min(max_w), scale(700).min(max_h))
            }
        }
        Content::Empty => (scale(600).min(max_w), scale(400).min(max_h)),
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
            with_state_mut(State::resize_child);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            // LOWORD is WA_INACTIVE when the window loses the foreground.
            let state = (wparam.0 as u32) & 0xFFFF;
            with_state_mut(|slot| {
                if state != 0 {
                    slot.activated_at = Some(Instant::now());
                    return;
                }

                let settled = slot
                    .activated_at
                    .map(|at| at.elapsed().as_millis() > FOCUS_GRACE_MS)
                    .unwrap_or(false);
                let foreground = unsafe { GetForegroundWindow() };
                if settled && foreground != slot.hwnd {
                    slot.close_preview();
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let key = wparam.0 as u16;
            if key == VK_ESCAPE.0 || key == VK_SPACE.0 {
                hide();
            } else if key == VK_LEFT.0 {
                with_state_mut(|state| state.step(-1));
            } else if key == VK_RIGHT.0 {
                with_state_mut(|state| state.step(1));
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
        MSG_NAV => {
            let delta = wparam.0 as isize as i32;
            with_state_mut(|state| state.step(delta));
            LRESULT(0)
        }
        MSG_RENDERED => {
            with_state_mut(State::apply_pending);
            LRESULT(0)
        }
        crate::tray::WM_TRAY => {
            crate::tray::handle_message(hwnd, lparam);
            LRESULT(0)
        }
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                crate::tray::ID_QUIT => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                crate::tray::ID_AUTOSTART => {
                    let enabled = crate::tray::autostart_enabled();
                    if let Err(error) = crate::tray::set_autostart(!enabled) {
                        crate::log::write(&error);
                    }
                }
                crate::tray::ID_ABOUT => crate::update::about(),
                crate::tray::ID_UPDATE => {
                    // Network work never touches the message loop.
                    std::thread::spawn(crate::update::check_for_update);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            crate::tray::remove(hwnd);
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

        with_state(|state| {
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
