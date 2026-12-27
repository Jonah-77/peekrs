use super::*;

pub(crate) unsafe fn draw_plugin_package(
    hdc: HDC,
    area: &RECT,
    dpi: u32,
    summary: &crate::plugin_package::PackageSummary,
    status: Option<&Result<String, String>>,
    fonts: &Fonts,
) -> RECT {
    let palette = theme::current();
    let pad = scale(28, dpi);
    let card = RECT {
        left: area.left + pad,
        top: area.top + pad,
        right: area.right - pad,
        bottom: area.bottom - pad,
    };
    fill_round_rect(hdc, &card, scale(14, dpi), palette.header_bg);
    stroke_round_rect(hdc, &card, scale(14, dpi), palette.rule);

    let inner_left = card.left + scale(26, dpi);
    let inner_right = card.right - scale(26, dpi);
    let manifest = &summary.manifest;

    let mut y = card.top + scale(22, dpi);
    let badge = RECT {
        left: inner_left,
        top: y,
        right: inner_left + scale(92, dpi),
        bottom: y + scale(24, dpi),
    };
    fill_round_rect(hdc, &badge, scale(12, dpi), palette.accent);
    let badge_text = RECT {
        top: y + scale(3, dpi),
        ..badge
    };
    text_out(
        hdc,
        "插件包",
        &mut { badge_text },
        fonts.body,
        palette.background,
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let mut where_text = RECT {
        left: badge.right + scale(10, dpi),
        top: y + scale(2, dpi),
        right: inner_right,
        bottom: y + scale(24, dpi),
    };
    text_out(
        hdc,
        "peekrs 扩展 · 确认后才会安装",
        &mut where_text,
        fonts.body,
        palette.dim_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    y += scale(36, dpi);

    let mut title = RECT {
        left: inner_left,
        top: y,
        right: inner_right,
        bottom: y + scale(40, dpi),
    };
    text_out(
        hdc,
        &manifest.name,
        &mut title,
        fonts.h1,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    y += scale(46, dpi);

    let mut meta = RECT {
        left: inner_left,
        top: y,
        right: inner_right,
        bottom: y + scale(24, dpi),
    };
    let mut meta_line = format!("ID  {}   ·   版本  {}", manifest.id, manifest.version);
    if !manifest.author.is_empty() {
        meta_line.push_str(&format!("   ·   作者  {}", manifest.author));
    }
    if !manifest.license.is_empty() {
        meta_line.push_str(&format!("   ·   许可  {}", manifest.license));
    }
    text_out(
        hdc,
        &meta_line,
        &mut meta,
        fonts.body,
        palette.dim_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    y += scale(34, dpi);

    let description = if manifest.description.is_empty() {
        "（这个插件包没有填写说明）"
    } else {
        manifest.description.as_str()
    };
    let mut desc = RECT {
        left: inner_left,
        top: y,
        right: inner_right,
        bottom: y + scale(62, dpi),
    };
    text_out(
        hdc,
        description,
        &mut desc,
        fonts.body,
        palette.body_fg,
        DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    y += scale(68, dpi);

    let row = |label: &str, value: String, y: i32, hdc: HDC| {
        let mut label_rect = RECT {
            left: inner_left,
            top: y,
            right: inner_left + scale(86, dpi),
            bottom: y + scale(24, dpi),
        };
        text_out(
            hdc,
            label,
            &mut label_rect,
            fonts.body,
            palette.dim_fg,
            DT_LEFT | DT_SINGLELINE | DT_NOPREFIX,
        );
        let mut value_rect = RECT {
            left: inner_left + scale(92, dpi),
            top: y,
            right: inner_right,
            bottom: y + scale(24, dpi),
        };
        text_out(
            hdc,
            &value,
            &mut value_rect,
            fonts.body,
            palette.body_fg,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    };
    let kb = |bytes: u64| format!("{:.1} KB", bytes as f64 / 1024.0);
    row("支持的格式", summary.extensions_text(), y, hdc);
    y += scale(28, dpi);
    row(
        "入口文件",
        format!(
            "{}（{}，插件包 {}，共 {} 个文件）",
            manifest.entry,
            kb(summary.dll_bytes),
            kb(summary.package_bytes),
            summary.file_count
        ),
        y,
        hdc,
    );
    y += scale(28, dpi);
    row(
        "安装位置",
        crate::plugin_package::package_dir(&manifest.id)
            .display()
            .to_string(),
        y,
        hdc,
    );

    // Footer: status message on the left, the action button on the right.
    let button = RECT {
        left: inner_right - scale(160, dpi),
        top: card.bottom - scale(58, dpi),
        right: inner_right,
        bottom: card.bottom - scale(20, dpi),
    };
    if manifest.id.is_empty() || summary.installed {
        fill_round_rect(hdc, &button, scale(10, dpi), palette.background);
        stroke_round_rect(hdc, &button, scale(10, dpi), palette.rule);
    } else {
        fill_round_rect(hdc, &button, scale(10, dpi), palette.accent);
    }
    let mut button_text = button;
    text_out(
        hdc,
        if summary.installed {
            "已安装"
        } else {
            "安装插件"
        },
        &mut button_text,
        fonts.body,
        if summary.installed {
            palette.dim_fg
        } else {
            palette.background
        },
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );

    let status_top = card.bottom - scale(84, dpi);
    let (status_text, status_color) = match status {
        Some(Ok(message)) => (message.clone(), palette.accent),
        Some(Err(error)) => (format!("安装失败：{error}"), palette.accent),
        None if summary.installed => (
            "这个插件已经安装。按空格关闭预览，回到资源管理器选中对应文件即可预览。".into(),
            palette.dim_fg,
        ),
        None => (
            "按 Enter 或点击右侧「安装插件」确认安装；Esc 取消。".into(),
            palette.dim_fg,
        ),
    };
    let mut status_rect = RECT {
        left: inner_left,
        top: status_top,
        right: button.left - scale(14, dpi),
        bottom: card.bottom - scale(18, dpi),
    };
    let flags = if status.is_some() {
        DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX
    } else {
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX
    };
    text_out(
        hdc,
        &status_text,
        &mut status_rect,
        fonts.body,
        status_color,
        flags,
    );
    button
}

pub(crate) unsafe fn draw_centered(
    hdc: HDC,
    area: &RECT,
    text: &str,
    fonts: &Fonts,
    color: COLORREF,
) {
    let width = area.right - area.left;

    // Measure first: DT_VCENTER is ignored together with DT_WORDBREAK, so the
    // vertical centring has to be computed.
    let mut measure = RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: 0,
    };
    text_out(
        hdc,
        text,
        &mut measure,
        fonts.body,
        color,
        DT_CENTER | DT_WORDBREAK | DT_CALCRECT,
    );

    let height = measure.bottom - measure.top;
    let mut rect = RECT {
        left: area.left,
        top: area.top + ((area.bottom - area.top) - height).max(0) / 2,
        right: area.right,
        bottom: area.bottom,
    };
    text_out(
        hdc,
        text,
        &mut rect,
        fonts.body,
        color,
        DT_CENTER | DT_WORDBREAK,
    );
}

/// Where a picture lands inside the content area: left, top, width, height.
/// Shared by the painter and by PDF text hit-testing so highlights always line
/// up with the pixels they belong to.
pub(crate) fn image_frame(
    area: &RECT,
    width: i32,
    height: i32,
    zoom: Option<f32>,
    pan: (i32, i32),
) -> (i32, i32, i32, i32) {
    let (fit_w, fit_h) = fit_into(
        width,
        height,
        area.right - area.left,
        area.bottom - area.top,
    );
    if fit_w <= 0 || fit_h <= 0 {
        return (area.left, area.top, 0, 0);
    }
    let (draw_w, draw_h) = match zoom {
        None => (fit_w, fit_h),
        Some(zoom) => (
            ((width as f32 * zoom) as i32).max(1),
            ((height as f32 * zoom) as i32).max(1),
        ),
    };
    let mut x = area.left + ((area.right - area.left) - draw_w) / 2 + pan.0;
    let mut y = area.top + ((area.bottom - area.top) - draw_h) / 2 + pan.1;
    if draw_w > area.right - area.left {
        x = x.clamp(area.right - draw_w, area.left);
    } else {
        x = area.left + ((area.right - area.left) - draw_w) / 2;
    }
    if draw_h > area.bottom - area.top {
        y = y.clamp(area.bottom - draw_h, area.top);
    } else {
        y = area.top + ((area.bottom - area.top) - draw_h) / 2;
    }
    (x, y, draw_w, draw_h)
}

/// Paints PDF selection and find highlights over the rendered page. Each band
/// is a translucent white/coloured bitmap stretched over the glyph boxes;
/// `AlphaBlend` keeps the page text readable underneath.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_pdf_overlays(
    hdc: HDC,
    area: &RECT,
    frame_x: i32,
    frame_y: i32,
    draw_w: i32,
    draw_h: i32,
    width: i32,
    height: i32,
    selection: &[[f32; 4]],
    highlights: &[([f32; 4], bool)],
) {
    if selection.is_empty() && highlights.is_empty() {
        return;
    }
    if draw_w <= 0 || draw_h <= 0 || width <= 0 || height <= 0 {
        return;
    }
    let scale_x = draw_w as f32 / width as f32;
    let scale_y = draw_h as f32 / height as f32;

    let clip = SaveDC(hdc);
    let _ = IntersectClipRect(hdc, area.left, area.top, area.right, area.bottom);
    let memdc = CreateCompatibleDC(Some(hdc));
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = 1;
    info.bmiHeader.biHeight = -1;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = 0;
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bitmap = CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0);
    if let Ok(bitmap) = bitmap {
        if !memdc.0.is_null() && !bits.is_null() {
            let old = SelectObject(memdc, HGDIOBJ(bitmap.0));
            let palette = theme::current();
            let paint = |rects: &[[f32; 4]], color: COLORREF, alpha: u8| {
                // COLORREF is 0x00BBGGRR; a 32-bit DIB pixel is B,G,R,0 in
                // memory, so red and blue need swapping before writing.
                let red = color.0 & 0xFF;
                let green = (color.0 >> 8) & 0xFF;
                let blue = (color.0 >> 16) & 0xFF;
                *(bits as *mut u32) = blue | (green << 8) | (red << 16);
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: alpha,
                    AlphaFormat: 0,
                };
                for rect in rects {
                    let left = frame_x + (rect[0] * scale_x).floor() as i32;
                    let top = frame_y + (rect[1] * scale_y).floor() as i32;
                    let right = frame_x + (rect[2] * scale_x).ceil() as i32;
                    let bottom = frame_y + (rect[3] * scale_y).ceil() as i32;
                    let (w, h) = ((right - left).max(1), (bottom - top).max(1));
                    let _ = AlphaBlend(hdc, left, top, w, h, memdc, 0, 0, 1, 1, blend);
                }
            };
            for (rects, current) in highlights {
                let color = if *current {
                    palette.find_current
                } else {
                    palette.find_match
                };
                paint(std::slice::from_ref(rects), color, 130);
            }
            paint(selection, palette.accent, 76);
            let _ = SelectObject(memdc, old);
        }
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
    }
    if !memdc.0.is_null() {
        let _ = DeleteDC(memdc);
    }
    if clip != 0 {
        let _ = RestoreDC(hdc, clip);
    }
}

/// Fills one rectangle with a translucent theme color using a 1x1 alpha
/// bitmap stretched over it.
pub(crate) unsafe fn fill_translucent_rect(hdc: HDC, rect: &RECT, color: COLORREF, alpha: u8) {
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    let memdc = CreateCompatibleDC(Some(hdc));
    if memdc.0.is_null() {
        return;
    }
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = 1;
    info.bmiHeader.biHeight = -1;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = 0;
    let mut bits: *mut c_void = std::ptr::null_mut();
    if let Ok(bitmap) = CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
        if !bits.is_null() {
            let old = SelectObject(memdc, HGDIOBJ(bitmap.0));
            let red = color.0 & 0xFF;
            let green = (color.0 >> 8) & 0xFF;
            let blue = (color.0 >> 16) & 0xFF;
            *(bits as *mut u32) = blue | (green << 8) | (red << 16);
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: alpha,
                AlphaFormat: 0,
            };
            let _ = AlphaBlend(
                hdc,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                memdc,
                0,
                0,
                1,
                1,
                blend,
            );
            let _ = SelectObject(memdc, old);
        }
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
    }
    let _ = DeleteDC(memdc);
}

/// Draws the image's left-drag selection rectangle (in source pixels) over the
/// displayed picture.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_image_selection_overlay(
    hdc: HDC,
    area: &RECT,
    frame_x: i32,
    frame_y: i32,
    draw_w: i32,
    draw_h: i32,
    width: i32,
    height: i32,
    selection: Option<ImageSelection>,
    dpi: u32,
) {
    let Some((x0, y0, x1, y1)) =
        selection.and_then(|selection| selection.pixel_rect(width, height))
    else {
        return;
    };
    if draw_w <= 0 || draw_h <= 0 || width <= 0 || height <= 0 {
        return;
    }
    let left = frame_x + ((x0 as f32 / width as f32) * draw_w as f32).round() as i32;
    let top = frame_y + ((y0 as f32 / height as f32) * draw_h as f32).round() as i32;
    let right = frame_x + ((x1 as f32 / width as f32) * draw_w as f32).round() as i32;
    let bottom = frame_y + ((y1 as f32 / height as f32) * draw_h as f32).round() as i32;
    if right <= left || bottom <= top {
        return;
    }
    let palette = theme::current();
    let clip = SaveDC(hdc);
    let _ = IntersectClipRect(hdc, area.left, area.top, area.right, area.bottom);
    let rect = RECT {
        left,
        top,
        right,
        bottom,
    };
    fill_translucent_rect(hdc, &rect, palette.accent, 64);
    let thickness = scale(2, dpi).max(1);
    fill(
        hdc,
        &RECT {
            left,
            top,
            right,
            bottom: (top + thickness).min(bottom),
        },
        palette.accent,
    );
    fill(
        hdc,
        &RECT {
            left,
            top: (bottom - thickness).max(top),
            right,
            bottom,
        },
        palette.accent,
    );
    fill(
        hdc,
        &RECT {
            left,
            top,
            right: (left + thickness).min(right),
            bottom,
        },
        palette.accent,
    );
    fill(
        hdc,
        &RECT {
            left: (right - thickness).max(left),
            top,
            right,
            bottom,
        },
        palette.accent,
    );
    if clip != 0 {
        let _ = RestoreDC(hdc, clip);
    }
}

/// Paints the live CAD-style marquee over a PDF page. Left-to-right window
/// selections use the theme accent (blue); right-to-left crossing selections
/// switch to orange so the different selection rule is obvious.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_pdf_marquee_overlay(
    hdc: HDC,
    area: &RECT,
    frame_x: i32,
    frame_y: i32,
    draw_w: i32,
    draw_h: i32,
    width: i32,
    height: i32,
    rect: (i32, i32, i32, i32),
    crossing: bool,
    dpi: u32,
) {
    if draw_w <= 0 || draw_h <= 0 || width <= 0 || height <= 0 {
        return;
    }
    let (x0, y0, x1, y1) = rect;
    let left = frame_x + ((x0 as f32 / width as f32) * draw_w as f32).round() as i32;
    let top = frame_y + ((y0 as f32 / height as f32) * draw_h as f32).round() as i32;
    let right = frame_x + ((x1 as f32 / width as f32) * draw_w as f32).round() as i32;
    let bottom = frame_y + ((y1 as f32 / height as f32) * draw_h as f32).round() as i32;
    if right <= left || bottom <= top {
        return;
    }
    let color = if crossing {
        COLORREF(0x00008CFF) // orange
    } else {
        theme::current().accent
    };
    let clip = SaveDC(hdc);
    let _ = IntersectClipRect(hdc, area.left, area.top, area.right, area.bottom);
    let box_rect = RECT {
        left,
        top,
        right,
        bottom,
    };
    fill_translucent_rect(hdc, &box_rect, color, 44);
    let thickness = scale(2, dpi).max(1);
    fill(
        hdc,
        &RECT {
            left,
            top,
            right,
            bottom: (top + thickness).min(bottom),
        },
        color,
    );
    fill(
        hdc,
        &RECT {
            left,
            top: (bottom - thickness).max(top),
            right,
            bottom,
        },
        color,
    );
    fill(
        hdc,
        &RECT {
            left,
            top,
            right: (left + thickness).min(right),
            bottom,
        },
        color,
    );
    fill(
        hdc,
        &RECT {
            left: (right - thickness).max(left),
            top,
            right,
            bottom,
        },
        color,
    );
    if clip != 0 {
        let _ = RestoreDC(hdc, clip);
    }
}

/// Returns true when the picture has any pixel that is not fully opaque.
/// Transparent pixels are premultiplied in place so `AlphaBlend` can draw them
/// over the checkerboard.
pub(crate) fn prepare_transparency(bgra: &mut [u8]) -> bool {
    if !bgra.chunks_exact(4).any(|pixel| pixel[3] != 255) {
        return false;
    }
    for pixel in bgra.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        pixel[0] = (u32::from(pixel[0]) * alpha / 255) as u8;
        pixel[1] = (u32::from(pixel[1]) * alpha / 255) as u8;
        pixel[2] = (u32::from(pixel[2]) * alpha / 255) as u8;
    }
    true
}

/// Copies premultiplied BGRA pixels into a top-down DIB section that
/// `AlphaBlend` can sample directly.
pub(crate) unsafe fn create_alpha_bitmap(
    hwnd: HWND,
    bgra: &[u8],
    width: i32,
    height: i32,
) -> Option<AlphaBitmap> {
    if width <= 0
        || height <= 0
        || bgra.len() < width as usize * height as usize * 4
        || hwnd.0.is_null()
    {
        return None;
    }
    let screen = GetDC(Some(hwnd));
    if screen.0.is_null() {
        return None;
    }
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = -height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = 0;
    let mut bits: *mut c_void = std::ptr::null_mut();
    let created = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0);
    let _ = ReleaseDC(Some(hwnd), screen);
    let Ok(bitmap) = created else {
        return None;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        return None;
    }
    std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
    Some(AlphaBitmap { handle: bitmap })
}

/// Classic transparency checkerboard: white with light gray squares.
pub(crate) unsafe fn draw_checkerboard(hdc: HDC, rect: &RECT, cell: i32) {
    let cell = cell.max(2);
    fill(hdc, rect, COLORREF(0x00FF_FFFF));
    let brush = CreateSolidBrush(COLORREF(0x00CC_CCCC));
    let mut y = rect.top;
    let mut row = 0;
    while y < rect.bottom {
        let bottom = (y + cell).min(rect.bottom);
        let mut x = rect.left + if row % 2 == 0 { 0 } else { cell };
        while x < rect.right {
            let square = RECT {
                left: x,
                top: y,
                right: (x + cell).min(rect.right),
                bottom,
            };
            FillRect(hdc, &square, brush);
            x += cell * 2;
        }
        y += cell;
        row += 1;
    }
    let _ = DeleteObject(HGDIOBJ(brush.0));
}

/// Draws a decoded BGRA raster into an explicit rectangle.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_raster_rect(
    hdc: HDC,
    x: i32,
    y: i32,
    draw_w: i32,
    draw_h: i32,
    bgra: &[u8],
    width: i32,
    height: i32,
) {
    if bgra.is_empty() || draw_w <= 0 || draw_h <= 0 || width <= 0 || height <= 0 {
        return;
    }
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = -height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = 0;
    SetStretchBltMode(
        hdc,
        if draw_w == width && draw_h == height {
            COLORONCOLOR
        } else {
            HALFTONE
        },
    );
    StretchDIBits(
        hdc,
        x,
        y,
        draw_w,
        draw_h,
        0,
        0,
        width,
        height,
        Some(bgra.as_ptr() as *const c_void),
        &info,
        DIB_RGB_COLORS,
        SRCCOPY,
    );
}

/// Draws a premultiplied-alpha BGRA raster at an explicit rectangle. Unlike
/// `draw_raster_rect`, transparent pixels let the current canvas show through,
/// which is what folder thumbnails need for live theme switching.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_alpha_raster_rect(
    hdc: HDC,
    x: i32,
    y: i32,
    draw_w: i32,
    draw_h: i32,
    bgra: &[u8],
    width: i32,
    height: i32,
) {
    if bgra.is_empty() || draw_w <= 0 || draw_h <= 0 || width <= 0 || height <= 0 {
        return;
    }
    let memdc = CreateCompatibleDC(Some(hdc));
    if memdc.0.is_null() {
        return;
    }
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = -height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = 0;
    let mut bits: *mut c_void = std::ptr::null_mut();
    if let Ok(bitmap) = CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(
                bgra.as_ptr(),
                bits as *mut u8,
                bgra.len().min(width as usize * height as usize * 4),
            );
            let old = SelectObject(memdc, HGDIOBJ(bitmap.0));
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            SetStretchBltMode(
                hdc,
                if draw_w == width && draw_h == height {
                    COLORONCOLOR
                } else {
                    HALFTONE
                },
            );
            let _ = AlphaBlend(hdc, x, y, draw_w, draw_h, memdc, 0, 0, width, height, blend);
            SelectObject(memdc, old);
        }
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
    }
    let _ = DeleteDC(memdc);
}
