//! Anti-aliased shape helpers on top of GDI+.
//!
//! The rest of the interface stays in GDI (ClearType text, fast bitmaps), but
//! GDI's `RoundRect`, `Ellipse` and `Pie` are 1-bit masks with stair-stepped
//! corners. Cards, pills, badges and icons are drawn through GDI+ instead so
//! their edges stay smooth at any DPI.

use std::ptr::null_mut;
use std::sync::Once;

use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::Graphics::GdiPlus::{
    FillModeAlternate, GdipAddPathArc, GdipAddPathLine, GdipClosePathFigure, GdipCreateFromHDC,
    GdipCreatePath, GdipCreatePen1, GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteGraphics,
    GdipDeletePath, GdipDeletePen, GdipDrawEllipse, GdipDrawLine, GdipDrawPath, GdipFillEllipse,
    GdipFillPath, GdipSetPenEndCap, GdipSetPenStartCap, GdipSetPixelOffsetMode,
    GdipSetSmoothingMode, GdiplusStartup, GdiplusStartupInput, GdiplusStartupOutput, GpBrush,
    GpGraphics, GpPath, GpPen, GpSolidFill, LineCapRound, PixelOffsetModeHighQuality,
    SmoothingModeAntiAlias, UnitPixel,
};

static STARTED: Once = Once::new();

fn ensure_started() {
    STARTED.call_once(|| unsafe {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        let mut token = 0usize;
        let mut output = GdiplusStartupOutput::default();
        let status = GdiplusStartup(&mut token, &input, &mut output).0;
        if status != 0 {
            crate::log::write(&format!("gdiplus startup failed: {status}"));
        }
    });
}

unsafe fn begin(hdc: HDC) -> Option<*mut GpGraphics> {
    ensure_started();
    let mut graphics: *mut GpGraphics = null_mut();
    let status = GdipCreateFromHDC(hdc, &mut graphics).0;
    if status != 0 {
        crate::log::write(&format!("gdiplus create from hdc failed: {status}"));
        return None;
    }
    let _ = GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
    let _ = GdipSetPixelOffsetMode(graphics, PixelOffsetModeHighQuality);
    Some(graphics)
}

/// COLORREF stores 0x00BBGGRR; GDI+ wants 0xAARRGGBB.
fn argb(color: COLORREF) -> u32 {
    let red = color.0 & 0xFF;
    let green = color.0 & 0xFF00;
    let blue = (color.0 >> 16) & 0xFF;
    0xFF00_0000 | (red << 16) | green | blue
}

fn radius_for(rect: &RECT, radius: i32) -> f32 {
    let width = (rect.right - rect.left).max(0) as f32;
    let height = (rect.bottom - rect.top).max(0) as f32;
    (radius.max(0) as f32).min(width / 2.0).min(height / 2.0)
}

unsafe fn rounded_path(rect: &RECT, radius: f32) -> Option<*mut GpPath> {
    // GDI+ must be running before the very first GdipCreatePath call, not
    // only before drawing into an HDC.
    ensure_started();
    let mut path: *mut GpPath = null_mut();
    if GdipCreatePath(FillModeAlternate, &mut path).0 != 0 {
        return None;
    }
    let left = rect.left as f32;
    let top = rect.top as f32;
    let right = rect.right as f32;
    let bottom = rect.bottom as f32;
    let diameter = radius * 2.0;
    if diameter > 0.0 {
        // Clockwise from 9 o'clock, one quarter per corner.
        let _ = GdipAddPathArc(path, left, top, diameter, diameter, 180.0, 90.0);
        let _ = GdipAddPathArc(path, right - diameter, top, diameter, diameter, 270.0, 90.0);
        let _ = GdipAddPathArc(
            path,
            right - diameter,
            bottom - diameter,
            diameter,
            diameter,
            0.0,
            90.0,
        );
        let _ = GdipAddPathArc(
            path,
            left,
            bottom - diameter,
            diameter,
            diameter,
            90.0,
            90.0,
        );
    } else {
        // No rounding: four straight edges still make a valid closed figure.
        let _ = GdipAddPathLine(path, left, top, right, top);
        let _ = GdipAddPathLine(path, right, top, right, bottom);
        let _ = GdipAddPathLine(path, right, bottom, left, bottom);
        let _ = GdipAddPathLine(path, left, bottom, left, top);
    }
    let _ = GdipClosePathFigure(path);
    Some(path)
}

unsafe fn fill_with_path(hdc: HDC, path: *mut GpPath, color: COLORREF) {
    let Some(graphics) = begin(hdc) else {
        let _ = GdipDeletePath(path);
        return;
    };
    let mut brush: *mut GpSolidFill = null_mut();
    if GdipCreateSolidFill(argb(color), &mut brush).0 == 0 {
        let _ = GdipFillPath(graphics, brush as *mut GpBrush, path);
        let _ = GdipDeleteBrush(brush as *mut GpBrush);
    }
    let _ = GdipDeletePath(path);
    let _ = GdipDeleteGraphics(graphics);
}

unsafe fn stroke_with_path(hdc: HDC, path: *mut GpPath, width: f32, color: COLORREF) {
    let Some(graphics) = begin(hdc) else {
        let _ = GdipDeletePath(path);
        return;
    };
    let mut pen: *mut GpPen = null_mut();
    if GdipCreatePen1(argb(color), width.max(0.5), UnitPixel, &mut pen).0 == 0 {
        let _ = GdipDrawPath(graphics, pen, path);
        let _ = GdipDeletePen(pen);
    }
    let _ = GdipDeletePath(path);
    let _ = GdipDeleteGraphics(graphics);
}

pub unsafe fn fill_round_rect(hdc: HDC, rect: &RECT, radius: i32, color: COLORREF) {
    if let Some(path) = rounded_path(rect, radius_for(rect, radius)) {
        fill_with_path(hdc, path, color);
    }
}

pub unsafe fn stroke_round_rect(hdc: HDC, rect: &RECT, radius: i32, width: f32, color: COLORREF) {
    if let Some(path) = rounded_path(rect, radius_for(rect, radius)) {
        stroke_with_path(hdc, path, width, color);
    }
}

pub unsafe fn fill_ellipse(hdc: HDC, rect: &RECT, color: COLORREF) {
    let Some(graphics) = begin(hdc) else {
        return;
    };
    let mut brush: *mut GpSolidFill = null_mut();
    if GdipCreateSolidFill(argb(color), &mut brush).0 == 0 {
        let _ = GdipFillEllipse(
            graphics,
            brush as *mut GpBrush,
            rect.left as f32,
            rect.top as f32,
            (rect.right - rect.left) as f32,
            (rect.bottom - rect.top) as f32,
        );
        let _ = GdipDeleteBrush(brush as *mut GpBrush);
    }
    let _ = GdipDeleteGraphics(graphics);
}

pub unsafe fn stroke_ellipse(hdc: HDC, rect: &RECT, width: f32, color: COLORREF) {
    let Some(graphics) = begin(hdc) else {
        return;
    };
    let mut pen: *mut GpPen = null_mut();
    if GdipCreatePen1(argb(color), width.max(0.5), UnitPixel, &mut pen).0 == 0 {
        let _ = GdipDrawEllipse(
            graphics,
            pen,
            rect.left as f32,
            rect.top as f32,
            (rect.right - rect.left) as f32,
            (rect.bottom - rect.top) as f32,
        );
        let _ = GdipDeletePen(pen);
    }
    let _ = GdipDeleteGraphics(graphics);
}

pub unsafe fn stroke_line(
    hdc: HDC,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    width: f32,
    color: COLORREF,
) {
    let Some(graphics) = begin(hdc) else {
        return;
    };
    let mut pen: *mut GpPen = null_mut();
    if GdipCreatePen1(argb(color), width.max(0.5), UnitPixel, &mut pen).0 == 0 {
        let _ = GdipSetPenStartCap(pen, LineCapRound);
        let _ = GdipSetPenEndCap(pen, LineCapRound);
        let _ = GdipDrawLine(graphics, pen, x1, y1, x2, y2);
        let _ = GdipDeletePen(pen);
    }
    let _ = GdipDeleteGraphics(graphics);
}
