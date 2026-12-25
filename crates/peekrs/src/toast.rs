//! Small "started" notice shown in the bottom-right corner for three seconds.
//!
//! It is a plain popup owned by the message-loop thread: no taskbar button, no
//! focus steal, topmost for its short life, and it destroys itself on a timer.
//! Drawn by hand in the current palette so dark and light themes both look
//! intentional.

use std::ffi::c_void;
use std::mem::size_of;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateRoundRectRgn, CreateSolidBrush, DeleteObject, DrawTextW,
    EndPaint, FillRect, SelectObject, SetBkMode, SetTextColor, SetWindowRgn, DRAW_TEXT_FORMAT,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, FONT_CHARSET, FONT_CLIP_PRECISION,
    FONT_OUTPUT_PRECISION, FONT_QUALITY, HDC, HFONT, HGDIOBJ, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetSystemMetrics, KillTimer,
    RegisterClassW, SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW, CS_HREDRAW,
    CS_VREDRAW, HWND_TOPMOST, SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_ERASEBKGND,
    WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::theme;

// Logical pixels at 96 DPI.
const WIDTH: i32 = 360;
const HEIGHT: i32 = 84;
const MARGIN: i32 = 18;
const RADIUS: i32 = 12;
const TOAST_MS: u32 = 3000;
const TIMER_ID: usize = 1;

fn scale(pixels: i32, dpi: u32) -> i32 {
    ((pixels as u32 * dpi) / 96) as i32
}

/// Shows the startup toast once on the current desktop's lower-right corner.
pub fn show_startup() {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let instance = HINSTANCE(module.0);

        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(toast_proc),
            hInstance: instance,
            lpszClassName: w!("peekrs-startup-toast"),
            ..Default::default()
        };
        RegisterClassW(&class);

        let dpi = GetDpiForSystem().max(96);
        let width = scale(WIDTH, dpi);
        let height = scale(HEIGHT, dpi);

        // Work area of the primary monitor: stays above the taskbar.
        let mut work = RECT::default();
        let work_ok = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok();
        let (left, top, right, bottom) =
            if work_ok && work.right > work.left && work.bottom > work.top {
                (work.left, work.top, work.right, work.bottom)
            } else {
                (
                    0,
                    0,
                    GetSystemMetrics(SM_CXSCREEN),
                    GetSystemMetrics(SM_CYSCREEN),
                )
            };
        let x = (right - width - scale(MARGIN, dpi)).max(left);
        let y = (bottom - height - scale(MARGIN, dpi)).max(top);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("peekrs-startup-toast"),
            w!("peekrs"),
            WS_POPUP,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(instance),
            None,
        ) else {
            return;
        };

        // Windows 11 rounds the popup with a smooth DWM-clipped corner; only
        // older systems fall back to a 1-bit window region.
        let preference = DWMWCP_ROUND;
        let rounded = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &preference as *const _ as *const c_void,
            size_of::<i32>() as u32,
        )
        .is_ok();
        if !rounded {
            let radius = scale(RADIUS, dpi);
            let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, radius, radius);
            if !region.0.is_null() && SetWindowRgn(hwnd, Some(region), true) == 0 {
                let _ = DeleteObject(HGDIOBJ(region.0));
            }
        }

        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetTimer(Some(hwnd), TIMER_ID, TOAST_MS, None);
    }
}

unsafe fn fill(hdc: HDC, rect: &RECT, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    FillRect(hdc, rect, brush);
    let _ = DeleteObject(HGDIOBJ(brush.0));
}

unsafe fn text_out(
    hdc: HDC,
    text: &str,
    rect: &mut RECT,
    font: HFONT,
    color: COLORREF,
    flags: DRAW_TEXT_FORMAT,
) {
    if font.0.is_null() {
        return;
    }
    let _ = SelectObject(hdc, HGDIOBJ(font.0));
    let _ = SetBkMode(hdc, TRANSPARENT);
    let _ = SetTextColor(hdc, color);
    let mut units: Vec<u16> = text.encode_utf16().collect();
    let _ = DrawTextW(hdc, &mut units, rect, flags);
}

unsafe fn make_font(dpi: u32, px: i32, weight: i32) -> HFONT {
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
}

unsafe fn paint(hwnd: HWND) {
    let mut paint = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut paint);
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    let palette = theme::current();
    let dpi = GetDpiForSystem().max(96);

    fill(hdc, &client, palette.header_bg);

    // Thin border so the toast still reads as a card on a same-coloured window.
    let one = scale(1, dpi).max(1);
    for edge in [
        RECT {
            left: client.left,
            top: client.top,
            right: client.right,
            bottom: client.top + one,
        },
        RECT {
            left: client.left,
            top: client.bottom - one,
            right: client.right,
            bottom: client.bottom,
        },
        RECT {
            left: client.left,
            top: client.top,
            right: client.left + one,
            bottom: client.bottom,
        },
        RECT {
            left: client.right - one,
            top: client.top,
            right: client.right,
            bottom: client.bottom,
        },
    ] {
        fill(hdc, &edge, palette.rule);
    }

    let accent = RECT {
        left: client.left + one,
        top: client.top + scale(10, dpi),
        right: client.left + scale(5, dpi),
        bottom: client.bottom - scale(10, dpi),
    };
    fill(hdc, &accent, palette.accent);

    let title_font = make_font(dpi, 15, 700);
    let body_font = make_font(dpi, 12, 400);
    let left = scale(20, dpi);
    let right = client.right - scale(14, dpi);

    let mut title_rect = RECT {
        left,
        top: scale(13, dpi),
        right,
        bottom: scale(38, dpi),
    };
    text_out(
        hdc,
        "peekrs 已启动",
        &mut title_rect,
        title_font,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let mut body_rect = RECT {
        left,
        top: scale(42, dpi),
        right,
        bottom: scale(67, dpi),
    };
    text_out(
        hdc,
        "选中文件按空格预览 · 托盘图标可设置或退出",
        &mut body_rect,
        body_font,
        palette.dim_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    for font in [title_font, body_font] {
        if !font.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(font.0));
        }
    }
    let _ = EndPaint(hwnd, &paint);
}

unsafe extern "system" fn toast_proc(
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
        WM_TIMER if wparam.0 == TIMER_ID => {
            let _ = KillTimer(Some(hwnd), TIMER_ID);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_follows_dpi() {
        assert_eq!(scale(96, 96), 96);
        assert_eq!(scale(96, 144), 144);
        assert_eq!(scale(18, 192), 36);
    }
}
