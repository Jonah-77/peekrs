use super::*;

/// Draws the text preview: wrapped lines inside the content area, with a line
/// gutter for source code and a thin scroll indicator when the file overflows.
///
/// This used to be a read-only `EDIT` child. The control has no padding, no
/// measure of its own, and drops word wrap as soon as `EM_SETRECT` sets a
/// formatting rectangle, so a long paragraph ran off the right edge. Wrapping
/// against the real text metrics costs a few calls and gives full control.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_text(
    hdc: HDC,
    area: &RECT,
    dpi: u32,
    body: &str,
    style: TextStyle,
    body_font: HFONT,
    mono_font: HFONT,
    grid_font: HFONT,
    cache: &mut Option<TextLines>,
    scroll: &mut i32,
    selection: Option<(DocPos, DocPos)>,
    find: Option<FindMarks<'_>>,
) {
    let pad = scale(TEXT_PADDING, dpi);
    let code_language = match style {
        TextStyle::Code(language) => Some(language),
        _ => None,
    };
    let code = code_language.is_some();
    let font = match style {
        TextStyle::Prose => body_font,
        TextStyle::Code(_) => mono_font,
        TextStyle::Preformatted => grid_font,
        // Markdown has its own path in `draw_markdown`; this is the fallback if
        // it ever reaches the plain renderer.
        TextStyle::Markdown => body_font,
    };
    let gutter = if code { scale(48, dpi) } else { 0 };

    let left = area.left + pad;
    let top = area.top + pad;
    let right = area.right - pad;
    let bottom = area.bottom - pad;
    let width = (right - left - gutter).max(1);
    let viewport = (bottom - top).max(1);

    let stale = cache
        .as_ref()
        .map(|layout| layout.width != width || layout.dpi != dpi || layout.style != style)
        .unwrap_or(true);

    if stale {
        let previous = SelectObject(hdc, HGDIOBJ(font.0));
        let mut metrics = TEXTMETRICW::default();
        let _ = GetTextMetricsW(hdc, &mut metrics);

        let line_height = (metrics.tmHeight + metrics.tmExternalLeading + scale(4, dpi)).max(1);
        let lines = wrap(body, hdc, width, style != TextStyle::Prose);
        let column = if style == TextStyle::Preformatted {
            column_width(hdc, &lines, dpi)
        } else {
            0
        };
        let tokens = code_language
            .map(|language| {
                let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
                highlight::highlight_lines(&texts, language)
            })
            .unwrap_or_default();
        SelectObject(hdc, previous);

        *cache = Some(TextLines {
            width,
            dpi,
            style,
            line_height,
            column,
            lines,
            tokens,
        });
    }

    let Some(layout) = cache.as_ref() else {
        return;
    };

    let total = layout.lines.len() as i32 * layout.line_height;
    *scroll = (*scroll).clamp(0, (total - viewport).max(0));

    let first = (*scroll / layout.line_height).max(0) as usize;
    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    SetBkMode(hdc, TRANSPARENT);

    let digits = layout.lines.len().to_string().len().max(2);
    for (offset, line) in layout.lines.iter().skip(first).enumerate() {
        let index = first + offset;
        let y = top + offset as i32 * layout.line_height - (*scroll % layout.line_height);
        if y + layout.line_height > bottom {
            break;
        }

        if code {
            let mut number = RECT {
                left,
                top: y,
                right: left + gutter - scale(10, dpi),
                bottom: y + layout.line_height,
            };
            SetTextColor(hdc, theme::current().rule);
            let label = format!("{:>width$}", index + 1, width = digits);
            text_units(
                hdc,
                &label,
                &mut number,
                DT_RIGHT | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        // Selected text gets a backdrop before the glyphs go on top of it.
        if let Some((start, end)) = selection {
            if index >= start.line && index <= end.line {
                let units: Vec<u16> = line.text.encode_utf16().collect();
                let lo = if index == start.line { start.offset } else { 0 }.min(units.len());
                let hi = if index == end.line {
                    end.offset
                } else {
                    units.len()
                }
                .min(units.len());
                if hi > lo {
                    let x0 = left + gutter + units_width(hdc, &units[..lo], font);
                    let x1 = left + gutter + units_width(hdc, &units[..hi], font);
                    fill(
                        hdc,
                        &RECT {
                            left: x0,
                            top: y,
                            right: x1.max(x0 + 1),
                            bottom: y + layout.line_height,
                        },
                        theme::current().selection,
                    );
                }
            }
        }

        // Find hits are painted over the selection backdrop; the current hit
        // uses the stronger colour so stepping is easy to follow.
        if let Some(marks) = find {
            let first_hit = marks.matches.partition_point(|hit| hit.line < index);
            if marks.matches.get(first_hit).map(|hit| hit.line) == Some(index) {
                let units: Vec<u16> = line.text.encode_utf16().collect();
                let mut at = first_hit;
                while let Some(hit) = marks.matches.get(at) {
                    if hit.line != index {
                        break;
                    }
                    let lo = hit.start.min(units.len());
                    let hi = hit.end.min(units.len());
                    if hi > lo {
                        let x0 = left + gutter + units_width(hdc, &units[..lo], font);
                        let x1 = left + gutter + units_width(hdc, &units[..hi], font);
                        let palette = theme::current();
                        fill(
                            hdc,
                            &RECT {
                                left: x0,
                                top: y,
                                right: x1.max(x0 + 1),
                                bottom: y + layout.line_height,
                            },
                            if at == marks.current {
                                palette.find_current
                            } else {
                                palette.find_match
                            },
                        );
                    }
                    at += 1;
                }
            }
        }

        let mut rect = RECT {
            left: left + gutter,
            top: y,
            right,
            bottom: y + layout.line_height,
        };
        SetTextColor(hdc, theme::current().body_fg);

        // Plugin text may use `label\tvalue`: the value starts on the shared
        // column so the card reads as a table even when the labels mix CJK and
        // Latin, which no font keeps aligned by spaces alone.
        if !code && layout.column > 0 {
            if let Some((label, value)) = line.text.split_once('\t') {
                text_units(hdc, label, &mut rect, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX);
                let mut value_rect = RECT {
                    left: rect.left + layout.column,
                    top: y,
                    right,
                    bottom: y + layout.line_height,
                };
                text_units(
                    hdc,
                    value,
                    &mut value_rect,
                    DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
                continue;
            }
        }
        // Syntax-coloured source lines are drawn span by span; the selection and
        // find backdrops above are already in place underneath them.
        if let Some(spans) = layout.tokens.get(index) {
            let units: Vec<u16> = line.text.encode_utf16().collect();
            let base_left = left + gutter;
            let palette = theme::current();
            let mut x = 0i32;
            for span in spans {
                let lo = span.start.min(units.len());
                let hi = span.end.min(units.len()).max(lo);
                let width = units_width(hdc, &units[lo..hi], font);
                let x0 = base_left + x;
                x += width;
                if x0 >= right {
                    break;
                }
                if hi <= lo {
                    continue;
                }
                let mut span_rect = RECT {
                    left: x0,
                    top: y,
                    right: (x0 + width).min(right),
                    bottom: y + layout.line_height,
                };
                if span_rect.right <= span_rect.left {
                    continue;
                }
                SetTextColor(hdc, syntax_color(palette, span.kind));
                let mut part = units[lo..hi].to_vec();
                DrawTextW(
                    hdc,
                    &mut part,
                    &mut span_rect,
                    DT_LEFT | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
            continue;
        }

        // Long lines in code are clipped, not wrapped: a wrapped source line is
        // harder to read than one that runs off the edge.
        let flags = DT_LEFT
            | DT_SINGLELINE
            | DT_NOPREFIX
            | if code {
                DRAW_TEXT_FORMAT(0)
            } else {
                DT_END_ELLIPSIS
            };
        text_units(hdc, &line.text, &mut rect, flags);
    }

    SelectObject(hdc, previous);
}

/// Breaks `body` into lines that fit `width` pixels, using the real font
/// metrics; `GetTextExtentExPointW` reports how many characters fit, so this
/// stays correct for CJK, emoji and proportional fonts alike.
pub(crate) fn wrap(body: &str, hdc: HDC, width: i32, verbatim: bool) -> Vec<TextLine> {
    /// Enough for any preview worth reading, small enough to stay instant.
    const MAX_LINES: usize = 6000;

    let mut lines: Vec<TextLine> = Vec::new();

    for (id, raw) in body.split('\n').enumerate() {
        let line = raw.replace('\t', "    ");
        let units: Vec<u16> = line.encode_utf16().collect();

        if units.is_empty() {
            lines.push(TextLine {
                text: String::new(),
                source_line: id,
                space_before: false,
            });
            continue;
        }

        if verbatim {
            lines.push(TextLine {
                text: line,
                source_line: id,
                space_before: false,
            });
            if lines.len() >= MAX_LINES {
                break;
            }
            continue;
        }

        let mut start = 0usize;
        let mut space_before = false;
        while start < units.len() {
            if lines.len() >= MAX_LINES {
                lines.push(TextLine {
                    text: "…（内容过长，已截断）".to_string(),
                    source_line: id,
                    space_before: false,
                });
                return lines;
            }

            let rest = &units[start..];
            let mut fitted: i32 = 0;
            let mut size = SIZE::default();
            unsafe {
                let _ = GetTextExtentExPointW(
                    hdc,
                    PCWSTR(rest.as_ptr()),
                    rest.len() as i32,
                    width,
                    Some(&mut fitted),
                    None,
                    &mut size,
                );
            }

            if fitted <= 0 {
                fitted = 1;
            }
            let take = break_point(rest, (fitted as usize).min(rest.len()));

            let piece = String::from_utf16_lossy(&rest[..take]);
            let trimmed = piece.trim_end();
            let text = if trimmed.is_empty() && !piece.is_empty() {
                String::new()
            } else {
                trimmed.to_string()
            };
            lines.push(TextLine {
                text,
                source_line: id,
                space_before,
            });

            start += take;
            let mut skipped = false;
            while start < units.len() && units[start] == u16::from(b' ') {
                start += 1;
                skipped = true;
            }
            space_before = skipped;
        }
    }

    lines
}

/// Widest `label` before the tab in a preformatted block, plus a gap: the two
/// columns of a plugin card then start at the same x on every row.
pub(crate) fn column_width(hdc: HDC, lines: &[TextLine], dpi: u32) -> i32 {
    let mut widest = 0;

    for line in lines {
        if let Some((label, _)) = line.text.split_once('\t') {
            let units: Vec<u16> = label.encode_utf16().collect();
            if units.is_empty() {
                continue;
            }
            let mut size = SIZE::default();
            unsafe {
                let _ = GetTextExtentPoint32W(hdc, &units, &mut size);
            }
            widest = widest.max(size.cx);
        }
    }

    if widest == 0 {
        0
    } else {
        widest + scale(18, dpi)
    }
}

/// Picks the cut inside a run of characters that fits the width: at the last
/// space when there is one, so a Latin word is never split, and at the measured
/// boundary otherwise - CJK has no spaces and wraps per character.
pub(crate) fn break_point(run: &[u16], fitted: usize) -> usize {
    if fitted == 0 {
        return 1;
    }
    if fitted >= run.len() {
        return fitted;
    }

    match run[..fitted]
        .iter()
        .rposition(|unit| *unit == u16::from(b' '))
    {
        Some(space) if space > 0 => space + 1,
        _ => fitted,
    }
}

/// `text_out` without the font switch: the caller already selected it.
pub(crate) unsafe fn text_units(hdc: HDC, text: &str, rect: &mut RECT, flags: DRAW_TEXT_FORMAT) {
    if text.is_empty() {
        return;
    }
    let mut units: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(hdc, &mut units, rect, flags);
}

/// Draws a Markdown preview: headings at their own sizes, list markers, quote
/// bars, fenced code on a slightly lighter band. Layout is cached per width.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_markdown(
    hdc: HDC,
    area: &RECT,
    dpi: u32,
    body: &str,
    fonts: &Fonts,
    cache: &mut Option<RichLines>,
    scroll: &mut i32,
    selection: Option<(DocPos, DocPos)>,
    find: Option<FindMarks<'_>>,
) {
    let pad = scale(TEXT_PADDING, dpi);
    let left = area.left + pad;
    let right = area.right - pad;
    let top = area.top + pad;
    let bottom = area.bottom - pad;
    let width = (right - left).max(1);
    let viewport = (bottom - top).max(1);

    let stale = cache
        .as_ref()
        .map(|layout| layout.width != width || layout.dpi != dpi)
        .unwrap_or(true);

    if stale {
        *cache = Some(layout_markdown(hdc, body, width, dpi, fonts));
    }

    let Some(layout) = cache.as_ref() else {
        return;
    };

    *scroll = (*scroll).clamp(0, (layout.total - viewport).max(0));

    let mut y = top - *scroll;
    for (index, line) in layout.lines.iter().enumerate() {
        y += line.pad;
        if y + line.height < top {
            y += line.height;
            continue;
        }
        if y > bottom {
            break;
        }

        let line_left = left + line.indent;
        match line.kind {
            markdown::Kind::Rule => {
                let rule = RECT {
                    left: line_left,
                    top: y + line.height / 2,
                    right,
                    bottom: y + line.height / 2 + scale(1, dpi).max(1),
                };
                fill(hdc, &rule, theme::current().rule);
                y += line.height;
                continue;
            }
            markdown::Kind::Code => {
                // One continuous band per block, padded where the block starts
                // and ends so the surrounding prose does not touch it.
                let first = index == 0 || layout.lines[index - 1].kind != markdown::Kind::Code;
                let last = layout
                    .lines
                    .get(index + 1)
                    .map(|next| next.kind != markdown::Kind::Code)
                    .unwrap_or(true);
                let band = RECT {
                    left: area.left,
                    top: y - if first { scale(6, dpi) } else { 0 },
                    right: area.right,
                    bottom: y + line.height + if last { scale(6, dpi) } else { 0 },
                };
                fill(hdc, &band, theme::current().code_bg);
                let bar = RECT {
                    left: area.left,
                    top: band.top,
                    right: area.left + scale(2, dpi),
                    bottom: band.bottom,
                };
                fill(hdc, &bar, theme::current().accent);
            }
            markdown::Kind::Quote => {
                let bar = RECT {
                    left: line_left,
                    top: y + scale(2, dpi),
                    right: line_left + scale(2, dpi),
                    bottom: y + line.height - scale(2, dpi),
                };
                fill(hdc, &bar, theme::current().rule);
            }
            markdown::Kind::Table { header } => {
                // A hairline under the header row is what makes a padded grid
                // read as a table and not as an aligned paragraph.
                if header {
                    let rule = RECT {
                        left,
                        top: y + line.height - scale(6, dpi),
                        right,
                        bottom: y + line.height - scale(6, dpi) + scale(1, dpi).max(1),
                    };
                    fill(hdc, &rule, theme::current().rule);
                }
            }
            _ => {}
        }

        let (font, color) = style_for_kind(line.kind, fonts);
        let marker = marker_for(&line.kind);

        let mut x = line_left
            + if matches!(line.kind, markdown::Kind::Quote) {
                scale(12, dpi)
            } else if matches!(line.kind, markdown::Kind::Code) {
                scale(10, dpi)
            } else {
                0
            };

        if let Some(marker) = marker {
            let marker_color = if matches!(line.kind, markdown::Kind::Task(false)) {
                theme::current().rule
            } else {
                theme::current().accent
            };
            let mut rect = RECT {
                left: x,
                top: y,
                right,
                bottom: y + line.height,
            };
            draw_run(hdc, &marker, font, marker_color, &mut rect);
            x += measure(hdc, &marker, font) + scale(6, dpi);
            // The marker was drawn with the body face; the text follows it.
        }

        // Selected text: backdrop under the glyphs, from the first selected
        // character to the last.
        if let Some((start, end)) = selection {
            if index >= start.line && index <= end.line {
                let runs = vis_runs(line, fonts);
                let total: usize = runs
                    .iter()
                    .map(|(_, text)| text.encode_utf16().count())
                    .sum();
                let lo = if index == start.line { start.offset } else { 0 }.min(total);
                let hi = if index == end.line { end.offset } else { total }.min(total);
                if hi > lo {
                    let x0 = x + x_of_offset(hdc, &runs, lo);
                    let x1 = x + x_of_offset(hdc, &runs, hi);
                    fill(
                        hdc,
                        &RECT {
                            left: x0,
                            top: y,
                            right: x1.max(x0 + 1),
                            bottom: y + line.height,
                        },
                        theme::current().selection,
                    );
                }
            }
        }

        // Find hits: same span-to-pixel mapping as the selection backdrop.
        if let Some(marks) = find {
            let first_hit = marks.matches.partition_point(|hit| hit.line < index);
            if marks.matches.get(first_hit).map(|hit| hit.line) == Some(index) {
                let runs = vis_runs(line, fonts);
                let total: usize = runs
                    .iter()
                    .map(|(_, text)| text.encode_utf16().count())
                    .sum();
                let mut at = first_hit;
                while let Some(hit) = marks.matches.get(at) {
                    if hit.line != index {
                        break;
                    }
                    let lo = hit.start.min(total);
                    let hi = hit.end.min(total);
                    if hi > lo {
                        let x0 = x + x_of_offset(hdc, &runs, lo);
                        let x1 = x + x_of_offset(hdc, &runs, hi);
                        let palette = theme::current();
                        fill(
                            hdc,
                            &RECT {
                                left: x0,
                                top: y,
                                right: x1.max(x0 + 1),
                                bottom: y + line.height,
                            },
                            if at == marks.current {
                                palette.find_current
                            } else {
                                palette.find_match
                            },
                        );
                    }
                    at += 1;
                }
            }
        }

        // A table row is one pre-padded string in a fixed-cell face, so it is
        // drawn whole: per-span runs would break the column alignment.
        if matches!(line.kind, markdown::Kind::Table { .. }) {
            let text: String = line
                .spans
                .iter()
                .map(|(_, text)| text.as_str())
                .collect::<Vec<_>>()
                .join("  ");
            let mut rect = RECT {
                left: x,
                top: y,
                right,
                bottom: y + line.height,
            };
            draw_run(hdc, &text, font, color, &mut rect);
            y += line.height;
            continue;
        }

        for (span, text) in &line.spans {
            let span_font = span_font(span, line.kind, fonts, font);
            let span_color = match span {
                markdown::Span::Code => theme::current().accent,
                _ => color,
            };

            let mut rect = RECT {
                left: x,
                top: y,
                right,
                bottom: y + line.height,
            };
            draw_run(hdc, text, span_font, span_color, &mut rect);
            x += measure(hdc, text, span_font);
        }

        y += line.height;
    }
}

pub(crate) fn style_for_kind(kind: markdown::Kind, fonts: &Fonts) -> (HFONT, COLORREF) {
    match kind {
        markdown::Kind::H1 => (fonts.h1, theme::current().title_fg),
        markdown::Kind::H2 => (fonts.h2, theme::current().title_fg),
        markdown::Kind::H3 => (fonts.h3, theme::current().title_fg),
        markdown::Kind::Quote => (fonts.body, theme::current().dim_fg),
        markdown::Kind::Code => (fonts.mono, theme::current().body_fg),
        // Cells are padded with spaces, which only line up in a fixed-cell
        // face; the header row is the only thing that differs in colour.
        markdown::Kind::Table { header: true } => (fonts.grid, theme::current().title_fg),
        markdown::Kind::Table { header: false } => (fonts.grid, theme::current().body_fg),
        _ => (fonts.body, theme::current().body_fg),
    }
}

pub(crate) fn marker_for(kind: &markdown::Kind) -> Option<String> {
    match kind {
        markdown::Kind::Bullet => Some("•".to_string()),
        markdown::Kind::Numbered(number) => Some(format!("{number}.")),
        markdown::Kind::Task(true) => Some("☑".to_string()),
        markdown::Kind::Task(false) => Some("☐".to_string()),
        _ => None,
    }
}

/// The face a span is drawn with, given the line's base face. Drawing,
/// measuring and hit-testing all go through here so they cannot disagree.
pub(crate) fn span_font(
    span: &markdown::Span,
    kind: markdown::Kind,
    fonts: &Fonts,
    base: HFONT,
) -> HFONT {
    match span {
        markdown::Span::Code => fonts.mono,
        markdown::Span::Strong
            if matches!(kind, markdown::Kind::Body)
                | matches!(kind, markdown::Kind::Bullet)
                | matches!(kind, markdown::Kind::Numbered(_))
                | matches!(kind, markdown::Kind::Quote) =>
        {
            fonts.bold
        }
        _ => base,
    }
}

/// The runs a laid-out Markdown line is made of, in order - the same grouping
/// `draw_markdown` draws with, so offsets measured on them agree with the
/// glyphs on screen.
pub(crate) fn vis_runs(line: &VisLine, fonts: &Fonts) -> Vec<(HFONT, String)> {
    let (base, _) = style_for_kind(line.kind, fonts);
    if matches!(line.kind, markdown::Kind::Table { .. }) {
        let text = line
            .spans
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("  ");
        return vec![(base, text)];
    }
    line.spans
        .iter()
        .map(|(span, text)| (span_font(span, line.kind, fonts, base), text.clone()))
        .collect()
}

/// Draws one run at `rect.left` and advances the rect past it.
pub(crate) unsafe fn draw_run(hdc: HDC, text: &str, font: HFONT, color: COLORREF, rect: &mut RECT) {
    if text.is_empty() || font.0.is_null() {
        return;
    }

    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, color);
    let mut units: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(hdc, &mut units, rect, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(hdc, previous);
}

pub(crate) unsafe fn measure(hdc: HDC, text: &str, font: HFONT) -> i32 {
    if text.is_empty() || font.0.is_null() {
        return 0;
    }

    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut size = SIZE::default();
    let _ = GetTextExtentPoint32W(hdc, &units, &mut size);
    SelectObject(hdc, previous);
    size.cx
}

/// Breaks Markdown lines into visual lines at `width`, keeping spans intact
/// where they fit.
pub(crate) unsafe fn layout_markdown(
    hdc: HDC,
    body: &str,
    width: i32,
    dpi: u32,
    fonts: &Fonts,
) -> RichLines {
    let mut lines: Vec<VisLine> = Vec::new();
    let mut total = 0;
    let parsed = markdown::parse(body);
    let mut index = 0;
    // Numbers the source lines that actually produce visible output, so a copy
    // knows where a soft wrap has to be joined again.
    let mut source_id = 0usize;

    while index < parsed.len() {
        // A table is laid out as a whole: the columns are only known once every
        // row in the block has been read.
        if matches!(parsed[index].kind, markdown::Kind::Table { .. }) {
            let mut end = index;
            while end < parsed.len() && matches!(parsed[end].kind, markdown::Kind::Table { .. }) {
                end += 1;
            }
            let (font, _) = style_for_kind(markdown::Kind::Table { header: false }, fonts);
            let height = font_height(font) + scale(8, dpi);
            for (row, text) in table_rows(hdc, &parsed[index..end], width, fonts)
                .into_iter()
                .enumerate()
            {
                let header = row == 0
                    && matches!(parsed[index].kind, markdown::Kind::Table { header: true });
                total += height;
                source_id += 1;
                lines.push(VisLine {
                    kind: markdown::Kind::Table { header },
                    indent: 0,
                    pad: 0,
                    height,
                    spans: vec![(markdown::Span::Text, text)],
                    source_line: source_id,
                    space_before: false,
                });
            }
            index = end;
            continue;
        }

        let source = &parsed[index];
        index += 1;

        let (font, _) = style_for_kind(source.kind, fonts);
        let px = font_height(font);
        let height = match source.kind {
            markdown::Kind::H1 => px + scale(26, dpi),
            markdown::Kind::H2 => px + scale(20, dpi),
            markdown::Kind::H3 => px + scale(16, dpi),
            markdown::Kind::Rule => scale(14, dpi),
            markdown::Kind::Code => px + scale(6, dpi),
            _ => px + scale(9, dpi),
        };

        let indent = source.indent * scale(18, dpi)
            + if matches!(
                source.kind,
                markdown::Kind::Bullet | markdown::Kind::Numbered(_)
            ) {
                scale(8, dpi)
            } else {
                0
            };

        // Rule and blank lines have nothing to wrap. A blank source line is
        // dropped outright: every block already carries its own breathing room,
        // and honouring the empty line again doubles every gap.
        if source.spans.iter().all(|(_, text)| text.is_empty()) {
            if source.kind == markdown::Kind::Body {
                continue;
            }
            total += height;
            source_id += 1;
            lines.push(VisLine {
                kind: source.kind,
                indent,
                pad: 0,
                height,
                spans: Vec::new(),
                source_line: source_id,
                space_before: false,
            });
            continue;
        }

        let marker_width = match marker_for(&source.kind) {
            Some(marker) => measure(hdc, &marker, font) + scale(6, dpi),
            None => 0,
        };
        let available = (width - indent - marker_width).max(scale(80, dpi));

        // Code blocks keep their own line breaks and are clipped, not wrapped.
        let wrapped = if source.kind == markdown::Kind::Code {
            vec![(source.spans.clone(), false)]
        } else {
            wrap_spans(hdc, &source.spans, available, font, fonts)
        };

        source_id += 1;
        for (part, (spans, space_before)) in wrapped.into_iter().enumerate() {
            total += height;
            lines.push(VisLine {
                kind: if part == 0 {
                    source.kind
                } else {
                    // Continuation lines lose the bullet/number marker, so they
                    // take over its width to keep the text flush.
                    markdown::Kind::Body
                },
                indent: if part == 0 {
                    indent
                } else {
                    indent + marker_width
                },
                pad: 0,
                height,
                spans,
                source_line: source_id,
                space_before,
            });
        }
    }

    // Blocks separate by the space above them: headings breathe, a paragraph
    // that follows a code block or a rule is pushed off it, and the lines of a
    // single block stay tight.
    let mut previous: Option<markdown::Kind> = None;
    for line in &mut lines {
        let pad = match line.kind {
            markdown::Kind::H1 => 14,
            markdown::Kind::H2 => 22,
            markdown::Kind::H3 => 18,
            markdown::Kind::Quote => 12,
            markdown::Kind::Rule => 16,
            markdown::Kind::Code => 8,
            markdown::Kind::Table { header: true } => 14,
            _ => 0,
        };
        // Within a quote, a code block or a table the padding only belongs at
        // the top.
        let same_block = matches!(
            (previous, line.kind),
            (Some(markdown::Kind::Code), markdown::Kind::Code)
                | (Some(markdown::Kind::Quote), markdown::Kind::Quote)
                | (
                    Some(markdown::Kind::Table { .. }),
                    markdown::Kind::Table { .. }
                )
        );
        let after_block = matches!(
            previous,
            Some(markdown::Kind::Code) | Some(markdown::Kind::Rule)
        );

        line.pad = if same_block {
            0
        } else if after_block && pad == 0 {
            scale(10, dpi)
        } else {
            scale(pad, dpi)
        };
        total += line.pad;
        previous = Some(line.kind);
    }

    RichLines {
        width,
        dpi,
        total,
        lines,
    }
}

/// Lays a pipe table out as pre-padded rows: one string per row, cells padded
/// to the widest cell of their column. The face used for tables is fixed-cell
/// with a two-cell East Asian glyph, so space counting is enough to align; the
/// columns are squeezed evenly if the table would not fit the width.
pub(crate) unsafe fn table_rows(
    hdc: HDC,
    rows: &[markdown::Line],
    width: i32,
    fonts: &Fonts,
) -> Vec<String> {
    let columns = rows.iter().map(|row| row.spans.len()).max().unwrap_or(0);
    if columns == 0 {
        return Vec::new();
    }

    let mut widths = vec![0usize; columns];
    for row in rows {
        for (column, (_, text)) in row.spans.iter().enumerate() {
            widths[column] = widths[column].max(display_width(text));
        }
    }

    const GAP: usize = 2;
    let unit = measure(hdc, "0", fonts.grid).max(1);
    let budget = ((width / unit) as usize).saturating_sub(GAP * (columns - 1));
    // Shrink the widest column first, so a long note does not flatten a column
    // of numbers.
    while widths.iter().sum::<usize>() > budget {
        let Some((widest, _)) = widths
            .iter()
            .enumerate()
            .filter(|(_, width)| **width > 4)
            .max_by_key(|(_, width)| **width)
        else {
            break;
        };
        widths[widest] -= 1;
    }

    rows.iter()
        .map(|row| {
            let mut text = String::new();
            for (column, width) in widths.iter().enumerate().take(columns) {
                if column > 0 {
                    text.push_str(&" ".repeat(GAP));
                }
                let cell = row
                    .spans
                    .get(column)
                    .map(|(_, cell)| cell.as_str())
                    .unwrap_or("");
                text.push_str(cell);
                text.push_str(&" ".repeat(width.saturating_sub(display_width(cell))));
            }
            text.trim_end().to_string()
        })
        .collect()
}

/// Cells a string takes in a fixed-cell face with two-cell CJK glyphs.
pub(crate) fn display_width(text: &str) -> usize {
    text.chars()
        .map(|ch| match wide_char(ch) {
            true => 2,
            false => 1,
        })
        .sum()
}

pub(crate) fn wide_char(ch: char) -> bool {
    let code = ch as u32;
    matches!(code,
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x20000..=0x3FFFD)
}

/// Greedy wrap across spans: measure with the span's own face so bold and code
/// runs break at the same place they are drawn.
pub(crate) unsafe fn wrap_spans(
    hdc: HDC,
    spans: &[(markdown::Span, String)],
    width: i32,
    line_font: HFONT,
    fonts: &Fonts,
) -> Vec<(Vec<(markdown::Span, String)>, bool)> {
    // Each entry is a visual line, and whether the wrapper ate a space where it
    // begins - a copy puts that space back.
    let mut out: Vec<(Vec<(markdown::Span, String)>, bool)> = vec![(Vec::new(), false)];
    let mut used = 0;

    for (span, text) in spans {
        let font = span_font(span, markdown::Kind::Body, fonts, line_font);

        let units: Vec<u16> = text.encode_utf16().collect();
        let mut start = 0;

        while start < units.len() {
            let rest = &units[start..];
            let room = (width - used).max(1);

            let mut fitted: i32 = 0;
            let mut size = SIZE::default();
            let previous = SelectObject(hdc, HGDIOBJ(font.0));
            let _ = GetTextExtentExPointW(
                hdc,
                PCWSTR(rest.as_ptr()),
                rest.len() as i32,
                room,
                Some(&mut fitted),
                None,
                &mut size,
            );
            SelectObject(hdc, previous);

            if fitted <= 0 {
                // Not even one glyph fits: start a new line unless this one is
                // already empty, in which case a single character must go out.
                if out.last().map(|(line, _)| line.is_empty()).unwrap_or(true) {
                    fitted = 1;
                } else {
                    out.push((Vec::new(), false));
                    used = 0;
                    continue;
                }
            }

            let take = break_point(rest, (fitted as usize).min(rest.len()));
            let piece = String::from_utf16_lossy(&rest[..take]);
            used += measure(hdc, &piece, font);

            if let Some((last, _)) = out.last_mut() {
                // Only the span that ends the line may absorb the piece: the
                // runs of one visual line are laid out in order, so merging
                // into an earlier run would shuffle the text.
                match last.last_mut() {
                    Some((kind, existing)) if *kind == *span => existing.push_str(&piece),
                    _ => last.push((*span, piece)),
                }
            }

            start += take;
            let mut skipped = false;
            while start < units.len() && units[start] == u16::from(b' ') {
                used += measure(hdc, " ", font);
                start += 1;
                skipped = true;
            }

            if start < units.len() {
                out.push((Vec::new(), skipped));
                used = 0;
            }
        }
    }

    out
}

pub(crate) fn font_height(font: HFONT) -> i32 {
    unsafe {
        let hdc = windows::Win32::Graphics::Gdi::GetDC(None);
        if hdc.is_invalid() {
            return 20;
        }
        let previous = SelectObject(hdc, HGDIOBJ(font.0));
        let mut metrics = TEXTMETRICW::default();
        let _ = GetTextMetricsW(hdc, &mut metrics);
        SelectObject(hdc, previous);
        let _ = windows::Win32::Graphics::Gdi::ReleaseDC(None, hdc);
        (metrics.tmHeight + metrics.tmExternalLeading).max(1)
    }
}
