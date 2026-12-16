//! The settings window, opened from the tray menu.
//!
//! Drawn by hand for the same reason the preview is: the standard dialog
//! controls come in the system's look, cannot follow the dark palette, and on
//! a scaled display look nothing like the rest of peekrs. Four rows of pill
//! choices; clicking one applies and saves it at once, so there is no "OK"
//! button to forget to press. It sits in the middle of the screen like every
//! other window peekrs shows, and closes on Esc or when the user clicks away.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
    FillRect, GetStockObject, InvalidateRect, RedrawWindow, RoundRect, SelectObject, SetBkMode,
    SetTextColor, DEFAULT_GUI_FONT, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FONT_CHARSET, FONT_CLIP_PRECISION,
    FONT_OUTPUT_PRECISION, FONT_QUALITY, HDC, HFONT, HGDIOBJ, PAINTSTRUCT, PS_SOLID, RDW_ERASE,
    RDW_INVALIDATE, RDW_UPDATENOW, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, GetForegroundWindow, IsWindowVisible,
    LoadCursorW, RegisterClassW, SetForegroundWindow, SetWindowPos, ShowWindow, CS_HREDRAW,
    CS_VREDRAW, HWND_TOP, IDC_ARROW, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WM_ACTIVATE, WM_CLOSE,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_PRINTCLIENT,
    WM_SETTINGCHANGE, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::config::{self, TriggerKey};
use crate::theme::{self, Theme};

// Logical pixels at 96 DPI; everything is scaled by the window's DPI.
const WIDTH: i32 = 560;
const HEADER: i32 = 64;
const PAD: i32 = 28;
const ROW_LABEL: i32 = 24;
const ROW_GAP: i32 = 10;
const CHIP_H: i32 = 30;
const CHIP_PAD: i32 = 16;
const CHIP_GAP: i32 = 8;
const FOOTER: i32 = 40;
const ROWS: i32 = 4;
/// How long the window must have been active before losing the foreground
/// counts as "clicked away" rather than "never got to be active".
const FOCUS_GRACE_MS: u128 = 200;

/// Labels for `config::ZOOM_CHOICES`, same order.
const ZOOM_LABELS: [&str; 4] = ["200%", "400%", "800%", "1600%"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Choice {
    Theme(Theme),
    Trigger(TriggerKey),
    Arrow(bool),
    Zoom(u32),
}

struct Row {
    label: &'static str,
    options: Vec<(&'static str, Choice)>,
}

#[derive(Default, Clone, Copy)]
struct Fonts {
    dpi: u32,
    title: HFONT,
    body: HFONT,
    bold: HFONT,
    small: HFONT,
}

struct SettingsState {
    hwnd: HWND,
    fonts: Fonts,
    /// Option rectangles from the last paint, with what clicking them does.
    hits: Vec<(RECT, Choice)>,
    hover: Option<usize>,
    activated_at: Option<Instant>,
}

thread_local! {
    static STATE: RefCell<Option<SettingsState>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&SettingsState) -> R) -> Option<R> {
    STATE.with(|slot| {
        slot.try_borrow()
            .ok()
            .and_then(|state| state.as_ref().map(f))
    })
}

fn with_state_mut<R>(f: impl FnOnce(&mut SettingsState) -> R) -> Option<R> {
    STATE.with(|slot| {
        slot.try_borrow_mut()
            .ok()
            .and_then(|mut state| state.as_mut().map(f))
    })
}

fn scale(pixels: i32, dpi: u32) -> i32 {
    ((pixels as u32 * dpi) / 96) as i32
}

fn row_height(dpi: u32) -> i32 {
    scale(ROW_LABEL + ROW_GAP, dpi) + scale(CHIP_H, dpi)
}

fn window_size(dpi: u32) -> (i32, i32) {
    (
        scale(WIDTH, dpi),
        scale(HEADER, dpi) + scale(12, dpi) + ROWS * row_height(dpi) + scale(FOOTER, dpi),
    )
}

/// Opens the settings window, creating it on first use. Called from the tray
/// menu.
pub fn open() {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let instance = HINSTANCE(module.0);

        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("peekrs-settings"),
            ..Default::default()
        };
        RegisterClassW(&class);

        let existing = with_state(|state| state.hwnd).unwrap_or_default();
        let hwnd = if !existing.0.is_null() {
            // Already created once: reuse the same HWND.
            existing
        } else {
            let Ok(window) = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("peekrs-settings"),
                w!("peekrs 设置"),
                WS_POPUP,
                0,
                0,
                100,
                100,
                None,
                None,
                Some(instance),
                None,
            ) else {
                return;
            };

            let preference = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                window,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &preference as *const _ as *const c_void,
                size_of::<i32>() as u32,
            );

            STATE.with(|slot| {
                *slot.borrow_mut() = Some(SettingsState {
                    hwnd: window,
                    fonts: Fonts::default(),
                    hits: Vec::new(),
                    hover: None,
                    activated_at: None,
                });
            });
            window
        };

        let dpi = GetDpiForWindow(hwnd).max(96);
        let (width, height) = window_size(dpi);
        let (x, y) = crate::window::centered(width, height);
        let _ = SetWindowPos(hwnd, Some(HWND_TOP), x, y, width, height, SWP_SHOWWINDOW);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        with_state_mut(|state| {
            state.activated_at = Some(Instant::now());
            state.hover = None;
        });
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
}

fn hide() {
    with_state(|state| unsafe {
        let _ = ShowWindow(state.hwnd, SW_HIDE);
    });
}

/// Repaints the window at once if it is on screen - the tray menu can also
/// change the theme while the settings window is open.
pub fn refresh() {
    with_state(|state| {
        if !state.hwnd.0.is_null() && unsafe { IsWindowVisible(state.hwnd).as_bool() } {
            unsafe {
                let _ = RedrawWindow(
                    Some(state.hwnd),
                    None,
                    None,
                    RDW_INVALIDATE | RDW_ERASE | RDW_UPDATENOW,
                );
            }
        }
    });
}

/// The four rows, in display order.
fn rows() -> [Row; 4] {
    [
        Row {
            label: "外观",
            options: vec![
                ("跟随系统", Choice::Theme(Theme::System)),
                ("深色", Choice::Theme(Theme::Dark)),
                ("浅色", Choice::Theme(Theme::Light)),
            ],
        },
        Row {
            label: "预览键（在资源管理器里按下打开预览）",
            options: TriggerKey::ALL
                .iter()
                .map(|key| (key.label(), Choice::Trigger(*key)))
                .collect(),
        },
        Row {
            label: "方向键翻页（预览时 ← → 切换同目录文件）",
            options: vec![("开", Choice::Arrow(true)), ("关", Choice::Arrow(false))],
        },
        Row {
            label: "图片缩放上限（鼠标滚轮最大放大到）",
            options: config::ZOOM_CHOICES
                .iter()
                .zip(ZOOM_LABELS)
                .map(|(value, label)| (label, Choice::Zoom(*value)))
                .collect(),
        },
    ]
}

fn is_selected(config: &config::Config, choice: Choice) -> bool {
    match choice {
        Choice::Theme(value) => config.theme == value,
        Choice::Trigger(value) => config.trigger == value,
        Choice::Arrow(value) => config.arrow_nav == value,
        Choice::Zoom(value) => config.max_zoom == value,
    }
}

fn apply(choice: Choice) {
    match choice {
        Choice::Theme(value) => {
            let _ = config::set_theme(value);
            crate::window::refresh();
        }
        Choice::Trigger(value) => {
            config::update(|config| config.trigger = value);
            crate::tray::update_tip(crate::window::hwnd());
        }
        Choice::Arrow(value) => config::update(|config| config.arrow_nav = value),
        Choice::Zoom(value) => config::update(|config| config.max_zoom = value),
    }
    crate::log::write(&format!("设置：{choice:?}"));
    refresh();
}

unsafe fn fill(hdc: HDC, rect: &RECT, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    FillRect(hdc, rect, brush);
    let _ = DeleteObject(HGDIOBJ(brush.0));
}

unsafe fn text(
    hdc: HDC,
    text: &str,
    rect: &mut RECT,
    font: HFONT,
    color: COLORREF,
    flags: DRAW_TEXT_FORMAT,
) {
    if font.0.is_null() || text.is_empty() {
        return;
    }
    let _ = SelectObject(hdc, HGDIOBJ(font.0));
    let _ = SetBkMode(hdc, TRANSPARENT);
    let _ = SetTextColor(hdc, color);
    let mut units: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(hdc, &mut units, rect, flags);
}

unsafe fn measure(hdc: HDC, text: &str, font: HFONT) -> i32 {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    let _ = SelectObject(hdc, HGDIOBJ(font.0));
    let mut rect = RECT::default();
    DrawTextW(
        hdc,
        &mut units,
        &mut rect,
        DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
    );
    rect.right - rect.left
}

unsafe fn draw_chip(
    hdc: HDC,
    rect: &RECT,
    label: &str,
    font: HFONT,
    selected: bool,
    hovered: bool,
) {
    let palette = theme::current();
    let (background, foreground, border) = if selected {
        (palette.accent, palette.background, palette.accent)
    } else if hovered {
        (palette.rule, palette.title_fg, palette.rule)
    } else {
        (palette.code_bg, palette.body_fg, palette.rule)
    };

    let brush = CreateSolidBrush(background);
    let pen = CreatePen(PS_SOLID, 1, border);
    let previous_brush = SelectObject(hdc, HGDIOBJ(brush.0));
    let previous_pen = SelectObject(hdc, HGDIOBJ(pen.0));
    let radius = rect.bottom - rect.top;
    let _ = RoundRect(
        hdc,
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        radius,
        radius,
    );
    SelectObject(hdc, previous_brush);
    SelectObject(hdc, previous_pen);
    let _ = DeleteObject(HGDIOBJ(brush.0));
    let _ = DeleteObject(HGDIOBJ(pen.0));

    let mut inner = *rect;
    text(
        hdc,
        label,
        &mut inner,
        font,
        foreground,
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut paint_struct = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut paint_struct);
        draw_client(hwnd, hdc);
        let _ = EndPaint(hwnd, &paint_struct);
    }
}

/// Draws the window into `hdc`; shared by `WM_PAINT` and `WM_PRINTCLIENT`.
fn draw_client(hwnd: HWND, hdc: HDC) {
    unsafe {
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);

        let dpi = GetDpiForWindow(hwnd).max(96);
        let palette = theme::current();
        fill(hdc, &client, palette.background);

        // A hairline frame so the card reads as a window on any wallpaper.
        let frame = 1;
        fill(
            hdc,
            &RECT {
                left: 0,
                top: 0,
                right: client.right,
                bottom: frame,
            },
            palette.rule,
        );
        fill(
            hdc,
            &RECT {
                left: 0,
                top: client.bottom - frame,
                right: client.right,
                bottom: client.bottom,
            },
            palette.rule,
        );
        fill(
            hdc,
            &RECT {
                left: 0,
                top: 0,
                right: frame,
                bottom: client.bottom,
            },
            palette.rule,
        );
        fill(
            hdc,
            &RECT {
                left: client.right - frame,
                top: 0,
                right: client.right,
                bottom: client.bottom,
            },
            palette.rule,
        );

        let _ = with_state_mut(|state| {
            state.ensure_fonts(dpi);
            let fonts = state.fonts;
            let config = config::current();

            let mut title = RECT {
                left: scale(PAD, dpi),
                top: scale(14, dpi),
                right: client.right - scale(PAD, dpi),
                bottom: scale(40, dpi),
            };
            text(
                hdc,
                "设置",
                &mut title,
                fonts.title,
                palette.title_fg,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );

            let mut subtitle = RECT {
                left: scale(PAD, dpi),
                top: scale(38, dpi),
                right: client.right - scale(PAD, dpi),
                bottom: scale(58, dpi),
            };
            text(
                hdc,
                &format!(
                    "peekrs {} · 改动立即生效，并写入 %LOCALAPPDATA%\\peekrs\\config.json",
                    env!("CARGO_PKG_VERSION")
                ),
                &mut subtitle,
                fonts.small,
                palette.dim_fg,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );

            fill(
                hdc,
                &RECT {
                    left: 0,
                    top: scale(HEADER, dpi),
                    right: client.right,
                    bottom: scale(HEADER, dpi) + 1,
                },
                palette.rule,
            );

            let mut y = scale(HEADER, dpi) + scale(12, dpi);
            let mut hits: Vec<(RECT, Choice)> = Vec::new();

            for row in rows() {
                let mut label_rect = RECT {
                    left: scale(PAD, dpi),
                    top: y + scale(2, dpi),
                    right: client.right - scale(PAD, dpi),
                    bottom: y + scale(ROW_LABEL + 2, dpi),
                };
                text(
                    hdc,
                    row.label,
                    &mut label_rect,
                    fonts.bold,
                    palette.title_fg,
                    DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
                );

                let chip_top = y + scale(ROW_LABEL + 6, dpi);
                let mut x = scale(PAD, dpi);
                for (label, choice) in &row.options {
                    let width = measure(hdc, label, fonts.body) + 2 * scale(CHIP_PAD, dpi);
                    let rect = RECT {
                        left: x,
                        top: chip_top,
                        right: x + width,
                        bottom: chip_top + scale(CHIP_H, dpi),
                    };
                    let hovered = state.hover == Some(hits.len());
                    draw_chip(
                        hdc,
                        &rect,
                        label,
                        fonts.body,
                        is_selected(&config, *choice),
                        hovered,
                    );
                    hits.push((rect, *choice));
                    x = rect.right + scale(CHIP_GAP, dpi);
                }

                y += row_height(dpi);
            }
            state.hits = hits;

            let mut hint = RECT {
                left: scale(PAD, dpi),
                top: y + scale(6, dpi),
                right: client.right - scale(PAD, dpi),
                bottom: y + scale(28, dpi),
            };
            text(
                hdc,
                "点击选项立即生效 · Esc 关闭 · 点窗口外自动关闭",
                &mut hint,
                fonts.small,
                palette.dim_fg,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
        });
    }
}

impl SettingsState {
    fn ensure_fonts(&mut self, dpi: u32) {
        if self.fonts.dpi == dpi && !self.fonts.body.0.is_null() {
            return;
        }

        unsafe {
            for font in [
                self.fonts.title,
                self.fonts.body,
                self.fonts.bold,
                self.fonts.small,
            ] {
                if !font.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(font.0));
                }
            }
        }

        let make = |px: i32, weight: i32| unsafe {
            CreateFontW(
                -scale(px, dpi),
                0,
                0,
                0,
                weight,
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

        self.fonts = Fonts {
            dpi,
            title: make(18, 600),
            body: make(13, 400),
            bold: make(13, 700),
            small: make(12, 400),
        };

        if self.fonts.body.0.is_null() {
            let stock = unsafe { HFONT(GetStockObject(DEFAULT_GUI_FONT).0) };
            self.fonts.body = stock;
            self.fonts.bold = stock;
            self.fonts.small = stock;
            self.fonts.title = stock;
        }
    }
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
        WM_PRINTCLIENT => {
            draw_client(hwnd, HDC(wparam.0 as *mut c_void));
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            with_state_mut(|state| {
                let hovered = state.hits.iter().position(|(rect, _)| {
                    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
                });
                if hovered == state.hover {
                    return;
                }
                state.hover = hovered;
                let _ = InvalidateRect(Some(state.hwnd), None, false);
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let choice = with_state(|state| {
                state
                    .hits
                    .iter()
                    .find(|(rect, _)| {
                        x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
                    })
                    .map(|(_, choice)| *choice)
            })
            .flatten();
            if let Some(choice) = choice {
                apply(choice);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                hide();
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            let state = (wparam.0 as u32) & 0xFFFF;
            if state != 0 {
                with_state_mut(|slot| slot.activated_at = Some(Instant::now()));
            } else {
                let close = with_state(|slot| {
                    let settled = slot
                        .activated_at
                        .map(|at| at.elapsed().as_millis() > FOCUS_GRACE_MS)
                        .unwrap_or(false);
                    settled && GetForegroundWindow() != slot.hwnd
                })
                .unwrap_or(false);
                if close {
                    hide();
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            hide();
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if config::current().theme == Theme::System && theme::apply(Theme::System) {
                crate::window::refresh();
                refresh();
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_labels_match_the_offered_values() {
        assert_eq!(ZOOM_LABELS.len(), config::ZOOM_CHOICES.len());
        assert!(config::ZOOM_CHOICES.contains(&config::DEFAULT_MAX_ZOOM));
    }

    #[test]
    fn every_row_has_at_least_two_options() {
        for row in rows() {
            assert!(row.options.len() >= 2, "{} has too few options", row.label);
        }
    }

    #[test]
    fn window_height_adds_up() {
        let (width, height) = window_size(96);
        assert_eq!(width, WIDTH);
        assert_eq!(
            height,
            HEADER + 12 + ROWS * (ROW_LABEL + ROW_GAP + CHIP_H) + FOOTER
        );
    }
}
