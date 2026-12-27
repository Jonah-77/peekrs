use super::*;

/// One reusable off-screen surface for `WM_PAINT`. Every wheel tick used to
/// create and destroy a full-window compatible bitmap (several MB of GDI
/// memory), which showed up as a small hitch while scrolling PDFs and
/// Word-exported pages. The preview window is painted on one thread, so the
/// surface is kept alive and only reallocated when the client size changes.
struct PaintSurface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    width: i32,
    height: i32,
}

// SAFETY: the GDI handles are only used on the window's UI thread.
unsafe impl Send for PaintSurface {}

static PAINT_SURFACE: OnceLock<Mutex<Option<PaintSurface>>> = OnceLock::new();

/// Repaints the preview at once if it is on screen: the settings window calls
/// this after a theme change so a preview behind it does not keep the old
/// colours until the next message.
pub fn refresh() {
    let hwnd = hwnd();
    if !hwnd.0.is_null() && is_visible() {
        repaint_now(hwnd);
    }
}

/// Repaints at once instead of waiting for the next paint message: a theme
/// change that lands a frame late looks like a glitch.
pub(crate) fn repaint_now(hwnd: HWND) {
    unsafe {
        let _ = RedrawWindow(
            Some(hwnd),
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_UPDATENOW,
        );
    }
}

pub(crate) fn paint(hwnd: HWND) {
    unsafe {
        let mut paint_struct = PAINTSTRUCT::default();
        let device = BeginPaint(hwnd, &mut paint_struct);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let width = client.right - client.left;
        let height = client.bottom - client.top;
        if width > 0 && height > 0 {
            // Paint the whole frame off-screen and blit it in one go. Drawing
            // straight to the window made hover changes on the title card
            // flash the entire preview. Reuse the surface across frames so
            // scrolling does not allocate GDI bitmaps every message.
            let slot = PAINT_SURFACE.get_or_init(|| Mutex::new(None));
            let mut guard = slot.lock().unwrap_or_else(|error| error.into_inner());
            let needs_resize = guard
                .as_ref()
                .is_none_or(|surface| surface.width != width || surface.height != height);
            if needs_resize {
                if let Some(old_surface) = guard.take() {
                    SelectObject(old_surface.dc, old_surface.old);
                    let _ = DeleteObject(HGDIOBJ(old_surface.bitmap.0));
                    let _ = DeleteDC(old_surface.dc);
                }
                let dc = CreateCompatibleDC(None);
                let bitmap = CreateCompatibleBitmap(device, width, height);
                let old = SelectObject(dc, HGDIOBJ(bitmap.0));
                *guard = Some(PaintSurface {
                    dc,
                    bitmap,
                    old,
                    width,
                    height,
                });
            }
            if let Some(surface) = guard.as_ref() {
                draw_client(hwnd, surface.dc);
                let _ = BitBlt(device, 0, 0, width, height, Some(surface.dc), 0, 0, SRCCOPY);
            }
        }
        let _ = EndPaint(hwnd, &paint_struct);
    }
}

/// Draws the whole client area into `device`. `WM_PAINT` is one caller; the
/// other is `WM_PRINTCLIENT`, which is what `PrintWindow` sends - answering it
/// lets window thumbnails and screenshot tools see the content even while the
/// window is covered.
pub(crate) fn draw_client(hwnd: HWND, device: HDC) {
    unsafe {
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        fill(device, &client, theme::current().canvas);

        with_state_mut(|state| {
            if matches!(state.content, Content::Empty) {
                return;
            }
            let dpi = GetDpiForWindow(hwnd).max(96);
            let palette = theme::current();

            let pinned = state.is_pinned();
            let can_back = !state.history_back.is_empty();
            let (title_rect, meta_rect) = draw_header(
                device,
                &client,
                dpi,
                &state.title,
                &state.meta,
                &state.fonts,
                &mut state.header_actions,
                state.header_hover,
                pinned,
                state.topmost,
                can_back,
            );
            state.header_title_rect = title_rect;
            state.header_meta_rect = meta_rect;

            // Everything below the title card lives inside one rounded white
            // card; clipping to the rounded region keeps hover rows, the find
            // bar and zoomed images from spilling past the card border.
            let card = card_rect(&client, dpi);
            let radius = scale(12, dpi).max(1);
            fill_round_rect(device, &card, radius, palette.background);
            let saved = SaveDC(device);
            let region = CreateRoundRectRgn(
                card.left,
                card.top,
                card.right + 1,
                card.bottom + 1,
                radius * 2,
                radius * 2,
            );
            let _ = SelectClipRgn(device, Some(region));

            let full_area = content_area(&client, dpi);
            let fonts = state.fonts;
            let body_font = fonts.body;
            let mono_font = fonts.mono;
            let grid_font = fonts.grid;
            let selection = state.selection.as_ref().map(Selection::ordered);

            // The find bar takes a strip off the bottom of the content area
            // while it is open, so the last line is never hidden behind it.
            let find_open = state.find.is_some()
                && (matches!(state.content, Content::Text { .. }) || state.pdf.is_some());
            let find_marks = state.find.as_ref().map(|find| FindMarks {
                matches: &find.matches,
                current: find.current,
            });
            let bar = find_bar_rect(&full_area, dpi);
            let area = if find_open {
                RECT {
                    bottom: (bar.top - scale(6, dpi)).max(full_area.top),
                    ..full_area
                }
            } else {
                full_area
            };
            // Folder and archive listings sit inside the content card with a
            // comfortable gutter instead of hugging its border.
            let list_area = RECT {
                left: area.left + scale(14, dpi),
                top: area.top + scale(8, dpi),
                right: (area.right - scale(14, dpi)).max(area.left + scale(14, dpi) + 1),
                bottom: (area.bottom - scale(8, dpi)).max(area.top + scale(8, dpi) + 1),
            };

            if matches!(state.content, Content::Pdf) {
                state.paint_pdf(device, &area, &fonts, dpi);
            } else {
                match &mut state.content {
                    Content::Pdf => {}
                    Content::Empty => {}
                    Content::Loading => {
                        if let Some(since) = state.loading_since {
                            if since.elapsed() >= LOADING_NOTICE_DELAY {
                                // A slow Office preview handler can hold the
                                // white card for seconds. Make the loading
                                // state unmistakable with a larger label and a
                                // moving bar instead of a blank-looking frame.
                                let palette = theme::current();
                                let loading_text = state.loading_text.clone();
                                let big = Fonts {
                                    body: fonts.h1,
                                    ..fonts
                                };
                                let cy = (area.top + area.bottom) / 2;
                                let label = RECT {
                                    left: area.left + scale(16, dpi),
                                    top: cy - scale(56, dpi),
                                    right: (area.right - scale(16, dpi))
                                        .max(area.left + scale(16, dpi) + 1),
                                    bottom: cy - scale(4, dpi),
                                };
                                draw_centered(
                                    device,
                                    &label,
                                    &loading_text,
                                    &big,
                                    palette.title_fg,
                                );
                                let half_w = scale(110, dpi)
                                    .min(((area.right - area.left) / 2 - scale(24, dpi)).max(0));
                                let cx = (area.left + area.right) / 2;
                                let track = RECT {
                                    left: cx - half_w,
                                    top: cy + scale(10, dpi),
                                    right: cx + half_w,
                                    bottom: cy + scale(22, dpi),
                                };
                                if track.right > track.left {
                                    fill_round_rect(
                                        device,
                                        &track,
                                        scale(6, dpi),
                                        palette.header_bg,
                                    );
                                    let thumb_w = scale(44, dpi).min(track.right - track.left);
                                    let phase =
                                        (since.elapsed().as_millis() % 1200) as f32 / 1200.0;
                                    let left = track.left
                                        + ((track.right - track.left - thumb_w) as f32 * phase)
                                            .round()
                                            as i32;
                                    let thumb = RECT {
                                        left,
                                        top: track.top,
                                        right: left + thumb_w,
                                        bottom: track.bottom,
                                    };
                                    fill_round_rect(device, &thumb, scale(6, dpi), palette.accent);
                                }
                            }
                        }
                    }
                    Content::Message(text) => {
                        draw_centered(device, &area, text, &fonts, theme::current().dim_fg)
                    }
                    Content::Text { body, style } if *style == TextStyle::Markdown => {
                        draw_markdown(
                            device,
                            &area,
                            dpi,
                            body,
                            &fonts,
                            &mut state.rich,
                            &mut state.scroll,
                            selection,
                            find_marks,
                        )
                    }
                    Content::Text { body, style } => draw_text(
                        device,
                        &area,
                        dpi,
                        body,
                        *style,
                        body_font,
                        mono_font,
                        grid_font,
                        &mut state.text,
                        &mut state.scroll,
                        selection,
                        find_marks,
                    ),
                    Content::Image {
                        bgra,
                        alpha_bitmap,
                        transparent,
                        width,
                        height,
                    } => {
                        draw_image(
                            device,
                            &area,
                            bgra,
                            alpha_bitmap.as_ref(),
                            *transparent,
                            *width,
                            *height,
                            state.zoom,
                            state.pan,
                            dpi,
                        );
                        let (frame_x, frame_y, draw_w, draw_h) =
                            image_frame(&area, *width, *height, state.zoom, state.pan);
                        draw_image_selection_overlay(
                            device,
                            &area,
                            frame_x,
                            frame_y,
                            draw_w,
                            draw_h,
                            *width,
                            *height,
                            state.image_selection,
                            dpi,
                        );
                    }
                    Content::Folder {
                        entries,
                        total,
                        folders,
                        files,
                        bytes,
                        stats_complete,
                    } => {
                        let rows = draw_folder(
                            device,
                            &list_area,
                            dpi,
                            entries,
                            *total,
                            *folders,
                            *files,
                            *bytes,
                            *stats_complete,
                            &state.folder_thumbs,
                            &fonts,
                            state.hover,
                            &mut state.scroll,
                        );
                        state.rows = rows;
                    }
                    Content::Archive {
                        entries,
                        total,
                        bytes,
                    } => {
                        let rows = draw_archive(
                            device,
                            &list_area,
                            dpi,
                            entries,
                            *total,
                            *bytes,
                            &state.archive_parts,
                            &fonts,
                            state.hover,
                        );
                        state.rows = rows;
                    }
                    Content::PluginPackage { summary, status } => {
                        let button = draw_plugin_package(
                            device,
                            &area,
                            dpi,
                            summary,
                            status.as_ref(),
                            &fonts,
                        );
                        state.package_button = button;
                    }
                    // The plugin's own child window covers this area.
                    Content::Child => {}
                }
            }

            if matches!(state.content, Content::Text { .. }) {
                if let Some(bar) = state.text_scrollbar() {
                    fill_round_rect(device, &bar.track, scale(4, dpi), palette.header_bg);
                    fill_round_rect(device, &bar.thumb, scale(4, dpi), palette.dim_fg);
                }
            }

            if find_open {
                if let Some(find) = state.find.as_ref() {
                    let (count, current, searching) = if state.pdf.is_some() {
                        (find.pdf_matches.len(), find.current, find.pdf_searching)
                    } else {
                        (find.matches.len(), find.current, false)
                    };
                    draw_find_bar(
                        device,
                        &bar,
                        dpi,
                        &fonts,
                        &find.query,
                        count,
                        current,
                        searching,
                    );
                }
            }

            if saved != 0 {
                let _ = RestoreDC(device, saved);
            }
            let _ = DeleteObject(HGDIOBJ(region.0));
            stroke_round_rect(device, &card, radius, palette.rule);
        });
    }
}

pub(crate) fn syntax_color(palette: &theme::Palette, kind: TokenKind) -> COLORREF {
    match kind {
        TokenKind::Plain => palette.body_fg,
        TokenKind::Keyword => palette.syn_keyword,
        TokenKind::Type => palette.syn_type,
        TokenKind::String => palette.syn_string,
        TokenKind::Comment => palette.syn_comment,
        TokenKind::Number => palette.syn_number,
        TokenKind::Function => palette.syn_function,
    }
}

pub(crate) unsafe fn fill(hdc: HDC, rect: &RECT, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    FillRect(hdc, rect, brush);
    let _ = DeleteObject(HGDIOBJ(brush.0));
}

pub(crate) unsafe fn fill_round_rect(hdc: HDC, rect: &RECT, radius: i32, color: COLORREF) {
    crate::paint::fill_round_rect(hdc, rect, radius, color);
}

pub(crate) unsafe fn stroke_round_rect(hdc: HDC, rect: &RECT, radius: i32, color: COLORREF) {
    crate::paint::stroke_round_rect(hdc, rect, radius, 1.0, color);
}

/// Background brush handed back for `WM_CTLCOLOREDIT`, cached per colour so
/// repeated paints do not leak GDI objects.
pub(crate) unsafe fn edit_background_brush(color: COLORREF) -> LRESULT {
    EDIT_BRUSH.with(|cell| {
        let (cached, handle) = cell.get();
        if cached == color.0 && handle != 0 {
            return LRESULT(handle);
        }
        if handle != 0 {
            let _ = DeleteObject(HGDIOBJ(handle as *mut c_void));
        }
        let brush = CreateSolidBrush(color);
        let handle = brush.0 as isize;
        cell.set((color.0, handle));
        LRESULT(handle)
    })
}

pub(crate) unsafe fn text_out(
    hdc: HDC,
    text: &str,
    rect: &mut RECT,
    font: HFONT,
    color: COLORREF,
    flags: DRAW_TEXT_FORMAT,
) -> i32 {
    if font.0.is_null() || text.is_empty() {
        return 0;
    }

    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, color);

    let mut units: Vec<u16> = text.encode_utf16().collect();
    let height = DrawTextW(hdc, &mut units, rect, flags);

    SelectObject(hdc, previous);
    height
}

/// The find bar drawn along the bottom of the content area. The input box is
/// a real child window placed inside it; this paints the frame and the status
/// on either side of that box.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_find_bar(
    hdc: HDC,
    bar: &RECT,
    dpi: u32,
    fonts: &Fonts,
    query: &str,
    count: usize,
    current: usize,
    searching: bool,
) {
    let palette = theme::current();
    fill_round_rect(hdc, bar, scale(10, dpi), palette.header_bg);
    stroke_round_rect(hdc, bar, scale(10, dpi), palette.rule);

    let mut label = RECT {
        left: bar.left + scale(12, dpi),
        top: bar.top,
        right: bar.left + scale(60, dpi),
        bottom: bar.bottom,
    };
    text_out(
        hdc,
        "查找",
        &mut label,
        fonts.body,
        palette.dim_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );

    let status = if query.trim().is_empty() {
        String::new()
    } else if searching && count == 0 {
        "搜索中…".to_string()
    } else if count == 0 {
        "无结果".to_string()
    } else {
        format!("{}/{}", current + 1, count)
    };
    if !status.is_empty() {
        let mut rect = RECT {
            left: bar.right - scale(74, dpi),
            top: bar.top,
            right: bar.right - scale(10, dpi),
            bottom: bar.bottom,
        };
        let color = if count == 0 {
            palette.dim_fg
        } else {
            palette.accent
        };
        text_out(
            hdc,
            &status,
            &mut rect,
            fonts.body,
            color,
            DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
    }
}

/// Short label for the blue file-type badge in the title card.
pub(crate) fn badge_label(title: &str, meta: &str) -> String {
    if meta.starts_with("文件夹") {
        return "DIR".to_string();
    }
    if let Some(extension) = Path::new(title).extension().and_then(|ext| ext.to_str()) {
        let upper = extension.to_ascii_uppercase();
        let mapped = match upper.as_str() {
            "JPEG" | "JPG" => "JPG",
            "MARKDOWN" | "MDOWN" => "MD",
            "DOCX" | "DOC" => "DOC",
            "XLSX" | "XLS" => "XLS",
            "PPTX" | "PPT" => "PPT",
            "TORRENT" => "BT",
            "HTML" | "HTM" | "MHTML" => "WEB",
            "MP4" | "MKV" | "MOV" | "M4V" | "AVI" | "WEBM" => "VID",
            "MP3" | "WAV" | "FLAC" | "M4A" | "AAC" | "OGG" | "OPUS" => "AUD",
            _ => upper.as_str(),
        };
        if !mapped.is_empty()
            && mapped.len() <= 4
            && mapped.chars().all(|ch| ch.is_ascii_alphanumeric())
        {
            return mapped.to_string();
        }
    }
    let kind = meta.split(" · ").next().unwrap_or("");
    match kind {
        "图片" => "IMG",
        "表格" => "XLS",
        "文本" => "TXT",
        "代码" => "<>",
        "网页" => "WEB",
        "种子" => "BT",
        "PDF" => "PDF",
        "设计稿" => "AI",
        "Word 文档" => "DOC",
        "幻灯片" => "PPT",
        "压缩包" => "ZIP",
        "视频" => "VID",
        "音频" => "AUD",
        "快捷方式" => "LNK",
        "字体" => "TTF",
        "程序" => "EXE",
        _ => "P",
    }
    .to_string()
}

/// Bold left-pointing arrow for the title-card back chip. Drawn as strokes
/// instead of a font glyph so it stays thick and readable at every DPI.
pub(crate) unsafe fn draw_back_arrow(hdc: HDC, rect: &RECT, dpi: u32, color: COLORREF) {
    let cx = ((rect.left + rect.right) as f32) / 2.0;
    let cy = ((rect.top + rect.bottom) as f32) / 2.0;
    let half = scale(10, dpi) as f32;
    let head = scale(8, dpi) as f32;
    let width = (scale(34, dpi) as f32) / 10.0;
    let tip = cx - half;
    let tail = cx + half;
    crate::paint::stroke_line(hdc, tail, cy, tip, cy, width, color);
    crate::paint::stroke_line(hdc, tip, cy, tip + head, cy - head, width, color);
    crate::paint::stroke_line(hdc, tip, cy, tip + head, cy + head, width, color);
}

/// Draws the sun (current dark -> switch to day) or crescent moon (current
/// light -> switch to night) inside the theme button.
pub(crate) unsafe fn draw_theme_icon(
    hdc: HDC,
    rect: &RECT,
    dpi: u32,
    dark: bool,
    color: COLORREF,
    background: COLORREF,
) {
    let width = (rect.right - rect.left) as f32;
    let height = (rect.bottom - rect.top) as f32;
    let radius = width.min(height) / 2.0;
    if radius <= 0.0 {
        return;
    }
    let cx = (rect.left + rect.right) as f32 / 2.0;
    let cy = (rect.top + rect.bottom) as f32 / 2.0;

    if dark {
        // Sun: filled core and eight round-capped rays.
        let core = radius * 0.42;
        crate::paint::fill_ellipse(
            hdc,
            &RECT {
                left: (cx - core).round() as i32,
                top: (cy - core).round() as i32,
                right: (cx + core).round() as i32,
                bottom: (cy + core).round() as i32,
            },
            color,
        );
        let inner = radius * 0.66;
        let outer = radius * 0.98;
        let stroke = scale(1, dpi).max(1) as f32;
        for step in 0..8 {
            let angle = step as f32 * std::f32::consts::PI / 4.0;
            let (sin, cos) = angle.sin_cos();
            crate::paint::stroke_line(
                hdc,
                cx + cos * inner,
                cy + sin * inner,
                cx + cos * outer,
                cy + sin * outer,
                stroke,
                color,
            );
        }
    } else {
        // Crescent: draw the full disc, then carve the lit side with the
        // button's own fill colour.
        let disc = radius * 0.94;
        crate::paint::fill_ellipse(
            hdc,
            &RECT {
                left: (cx - disc - radius * 0.08).round() as i32,
                top: (cy - disc).round() as i32,
                right: (cx + disc - radius * 0.08).round() as i32,
                bottom: (cy + disc).round() as i32,
            },
            color,
        );
        let cut = radius * 0.86;
        let cut_x = cx + radius * 0.34;
        let cut_y = cy - radius * 0.22;
        crate::paint::fill_ellipse(
            hdc,
            &RECT {
                left: (cut_x - cut).round() as i32,
                top: (cut_y - cut).round() as i32,
                right: (cut_x + cut).round() as i32,
                bottom: (cut_y + cut).round() as i32,
            },
            background,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_header(
    hdc: HDC,
    client: &RECT,
    dpi: u32,
    title: &str,
    meta: &str,
    fonts: &Fonts,
    actions: &mut Vec<(HeaderAction, RECT)>,
    hover: Option<HeaderAction>,
    pinned: bool,
    topmost: bool,
    can_back: bool,
) -> (RECT, RECT) {
    let palette = theme::current();
    let pad = scale(12, dpi);
    let card = RECT {
        left: pad,
        top: scale(10, dpi),
        right: (client.right - pad).max(pad + 1),
        bottom: (header_height(dpi) - scale(2, dpi)).max(scale(10, dpi) + 1),
    };
    let radius = scale(12, dpi);
    fill_round_rect(hdc, &card, radius, palette.background);
    stroke_round_rect(hdc, &card, radius, palette.rule);

    let chip_size = scale(38, dpi);
    let chip_top = card.top + ((card.bottom - card.top) - chip_size) / 2;
    let chip = RECT {
        left: card.left + scale(12, dpi),
        top: chip_top,
        right: card.left + scale(12, dpi) + chip_size,
        bottom: chip_top + chip_size,
    };
    actions.clear();
    let back_hover = hover == Some(HeaderAction::Back);
    let chip_bg = if can_back && back_hover {
        palette.header_bg
    } else {
        ACCENT_FILL
    };
    fill_round_rect(hdc, &chip, scale(10, dpi), chip_bg);
    if can_back && back_hover {
        stroke_round_rect(hdc, &chip, scale(10, dpi), palette.rule);
    }
    let badge = badge_label(title, meta);
    let chip_fg = if can_back && back_hover {
        palette.body_fg
    } else {
        COLORREF(0x00FF_FFFF)
    };
    if can_back {
        draw_back_arrow(hdc, &chip, dpi, chip_fg);
    } else {
        let mut chip_rect = chip;
        text_out(
            hdc,
            &badge,
            &mut chip_rect,
            fonts.bold,
            chip_fg,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
    }
    if can_back {
        actions.push((HeaderAction::Back, chip));
    }

    let text_left = chip.right + scale(12, dpi);
    let mut right_bound = card.right - scale(14, dpi);

    // Quick actions on the right edge of the title card, left to right:
    // open with the system default app, one-off theme toggle, topmost, and
    // pin (becomes minimize once pinned). Text labels next to the sun/moon
    // glyph are easier to read than mystery icons.
    let button_height = scale(28, dpi);
    let button_pad = scale(9, dpi);
    let button_gap = scale(6, dpi);
    let button_top = card.top + ((card.bottom - card.top) - button_height) / 2;
    let dark = crate::theme::is_dark();
    let items: [(HeaderAction, &str, bool); 4] = [
        (HeaderAction::Open, "打开", false),
        (
            HeaderAction::ThemeToggle,
            if dark { "日间" } else { "夜间" },
            true,
        ),
        (HeaderAction::TopMost, "置顶", false),
        (
            HeaderAction::Pin,
            if pinned { "最小化" } else { "固定" },
            false,
        ),
    ];
    let icon_size = scale(14, dpi);
    let icon_gap = scale(4, dpi);
    let pin_width = measure(hdc, "最小化", fonts.body);
    let widths: Vec<i32> = items
        .iter()
        .map(|(action, label, has_icon)| {
            // Reserve the widest label ("最小化") for the pin button even
            // while it reads "固定", so toggling pin never shifts the buttons
            // to its left.
            let label_width = if matches!(action, HeaderAction::Pin) {
                pin_width
            } else {
                measure(hdc, label, fonts.body)
            };
            label_width + button_pad * 2 + if *has_icon { icon_size + icon_gap } else { 0 }
        })
        .collect();
    let actions_width: i32 = widths.iter().sum::<i32>() + button_gap * (items.len() as i32 - 1);
    let mut bx = right_bound - actions_width;
    for ((action, label, has_icon), width) in items.into_iter().zip(widths) {
        let rect = RECT {
            left: bx,
            top: button_top,
            right: bx + width,
            bottom: button_top + button_height,
        };
        let active = match action {
            HeaderAction::Back => false,
            HeaderAction::Open => false,
            HeaderAction::Pin => false,
            HeaderAction::TopMost => topmost,
            HeaderAction::ThemeToggle => false,
        };
        let is_hover = hover == Some(action);
        let button_bg = if is_hover {
            palette.header_bg
        } else {
            palette.background
        };
        if active {
            fill_round_rect(hdc, &rect, scale(8, dpi), ACCENT_FILL);
        } else {
            if is_hover {
                fill_round_rect(hdc, &rect, scale(8, dpi), palette.header_bg);
            }
            stroke_round_rect(hdc, &rect, scale(8, dpi), palette.rule);
        }
        let color = if active {
            COLORREF(0x00FF_FFFF)
        } else {
            palette.body_fg
        };
        if has_icon {
            let icon_rect = RECT {
                left: rect.left + button_pad,
                top: rect.top + (button_height - icon_size) / 2,
                right: rect.left + button_pad + icon_size,
                bottom: rect.top + (button_height + icon_size) / 2,
            };
            draw_theme_icon(hdc, &icon_rect, dpi, dark, color, button_bg);
            let mut label_rect = RECT {
                left: icon_rect.right + icon_gap,
                right: rect.right - button_pad,
                ..rect
            };
            text_out(
                hdc,
                label,
                &mut label_rect,
                fonts.body,
                color,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
        } else {
            let mut label_rect = rect;
            text_out(
                hdc,
                label,
                &mut label_rect,
                fonts.body,
                color,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
        }
        actions.push((action, rect));
        bx += width + button_gap;
    }
    right_bound -= actions_width + scale(8, dpi);

    let title_top = card.top + scale(6, dpi);
    let mut title_hit = RECT {
        left: text_left,
        top: title_top,
        right: right_bound.max(text_left + scale(40, dpi)),
        bottom: title_top + scale(24, dpi),
    };
    let mut title_rect = title_hit;
    let title_display = clamp_header_text(title, HEADER_TITLE_MAX_CHARS);
    text_out(
        hdc,
        &title_display,
        &mut title_rect,
        fonts.title,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let mut meta_hit = RECT::default();
    if !meta.is_empty() {
        meta_hit = RECT {
            left: text_left,
            top: title_top + scale(22, dpi),
            right: right_bound.max(text_left + scale(40, dpi)),
            bottom: (card.bottom - scale(5, dpi)).max(title_top + scale(38, dpi)),
        };
        // Keep the title/meta hover regions disjoint even though their text
        // rows are packed tightly together.
        title_hit.bottom = meta_hit.top.max(title_hit.top + 1);
        let mut meta_rect = meta_hit;
        let meta_display = clamp_header_text(meta, HEADER_META_MAX_CHARS);
        text_out(
            hdc,
            &meta_display,
            &mut meta_rect,
            fonts.body,
            palette.dim_fg,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
    (title_hit, meta_hit)
}
