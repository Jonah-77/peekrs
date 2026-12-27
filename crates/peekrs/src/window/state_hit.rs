use super::*;

impl State {
    /// Maps a point in client coordinates to the text position under it. Only
    /// text previews have positions; everything else gets `None`.
    pub(crate) unsafe fn hit_test(&self, hdc: HDC, x: i32, y: i32) -> Option<DocPos> {
        let style = match &self.content {
            Content::Text { style, .. } => *style,
            _ => return None,
        };

        let dpi = self.dpi();
        let mut client = RECT::default();
        let _ = GetClientRect(self.hwnd, &mut client);
        let area = content_area(&client, dpi);
        let pad = scale(TEXT_PADDING, dpi);

        if style == TextStyle::Markdown {
            let layout = self.rich.as_ref()?;
            if layout.lines.is_empty() {
                return None;
            }

            let mut line_top = area.top + pad - self.scroll;
            let mut chosen = layout.lines.len() - 1;
            for (index, line) in layout.lines.iter().enumerate() {
                line_top += line.pad;
                if y < line_top + line.height {
                    chosen = index;
                    break;
                }
                line_top += line.height;
            }

            let line = &layout.lines[chosen];
            let base = style_for_kind(line.kind, &self.fonts).0;
            let mut text_left = area.left
                + pad
                + line.indent
                + match line.kind {
                    markdown::Kind::Quote => scale(12, dpi),
                    markdown::Kind::Code => scale(10, dpi),
                    _ => 0,
                };
            if let Some(marker) = marker_for(&line.kind) {
                text_left += measure(hdc, &marker, base) + scale(6, dpi);
            }

            let runs = vis_runs(line, &self.fonts);
            return Some(DocPos {
                line: chosen,
                offset: offset_at_x(hdc, &runs, x - text_left),
            });
        }

        let layout = self.text.as_ref()?;
        if layout.lines.is_empty() {
            return None;
        }

        let code = matches!(layout.style, TextStyle::Code(_));
        let gutter = if code { scale(48, dpi) } else { 0 };
        let top = area.top + pad;
        let line_height = layout.line_height.max(1);
        let raw = (y - top + self.scroll).div_euclid(line_height);
        let chosen = raw.clamp(0, layout.lines.len() as i32 - 1) as usize;

        let font = match layout.style {
            TextStyle::Prose => self.fonts.body,
            TextStyle::Code(_) => self.fonts.mono,
            _ => self.fonts.grid,
        };
        let text_left = area.left + pad + gutter;
        let runs = vec![(font, layout.lines[chosen].text.clone())];
        Some(DocPos {
            line: chosen,
            offset: offset_at_x(hdc, &runs, x - text_left),
        })
    }

    /// Text of one laid-out line, as a reader sees it.
    pub(crate) fn line_text_at(&self, index: usize) -> Option<String> {
        let style = match &self.content {
            Content::Text { style, .. } => *style,
            _ => return None,
        };
        if style == TextStyle::Markdown {
            let layout = self.rich.as_ref()?;
            let line = layout.lines.get(index)?;
            Some(line.spans.iter().map(|(_, text)| text.as_str()).collect())
        } else {
            Some(self.text.as_ref()?.lines.get(index)?.text.clone())
        }
    }

    /// A double click selects the word under the cursor.
    pub(crate) fn word_at(&self, pos: DocPos) -> Option<(DocPos, DocPos)> {
        let text = self.line_text_at(pos.line)?;
        let (lo, hi) = word_range(&text, pos.offset);
        Some((
            DocPos {
                line: pos.line,
                offset: lo,
            },
            DocPos {
                line: pos.line,
                offset: hi,
            },
        ))
    }

    /// A triple click selects the whole visible line.
    pub(crate) fn line_at(&self, pos: DocPos) -> Option<(DocPos, DocPos)> {
        let text = self.line_text_at(pos.line)?;
        Some((
            DocPos {
                line: pos.line,
                offset: 0,
            },
            DocPos {
                line: pos.line,
                offset: text.encode_utf16().count(),
            },
        ))
    }

    /// Maps a window coordinate to a glyph of the active PDF page.
    pub(crate) fn pdf_glyph_at(&self, x: i32, y: i32) -> Option<usize> {
        let doc = self.pdf_doc.as_ref()?;
        let text = self.pdf_text.as_ref()?;
        let (frame_x, frame_y, draw_w, draw_h) = self.pdf_page_frame(doc.active)?;
        if draw_w <= 0 || draw_h <= 0 {
            return None;
        }
        if x < frame_x || x >= frame_x + draw_w || y < frame_y || y >= frame_y + draw_h {
            return None;
        }
        let slot = doc.slots.get(doc.active)?;
        let width = slot.width.max(1);
        let height = slot.height.max(1);
        let px = (x - frame_x) as f32 * (width as f32 / draw_w as f32);
        let py = (y - frame_y) as f32 * (height as f32 / draw_h as f32);
        crate::pdf::glyph_at(text, px, py)
    }

    /// Maps any client point to a page's bitmap pixels, clamping to the page
    /// edge so a drag that leaves the page still updates the selection.
    pub(crate) fn pdf_page_point_clamped(
        &self,
        page_index: usize,
        x: i32,
        y: i32,
    ) -> Option<(i32, i32)> {
        let doc = self.pdf_doc.as_ref()?;
        let slot = doc.slots.get(page_index)?;
        let area = self.image_view_area();
        let scale = self.pdf_scale_for(area);
        let (fx, fy, fw, fh) = self.pdf_page_frame_in(page_index, area, scale);
        if fw <= 0 || fh <= 0 {
            return None;
        }
        let width = slot.width.max(1);
        let height = slot.height.max(1);
        let px = ((x - fx) as f32 / fw as f32 * width as f32).round() as i32;
        let py = ((y - fy) as f32 / fh as f32 * height as f32).round() as i32;
        Some((px.clamp(0, width), py.clamp(0, height)))
    }

    /// Finds the PDF page under a client point and maps it to bitmap pixels.
    pub(crate) fn pdf_page_point_at(&self, x: i32, y: i32) -> Option<(usize, (i32, i32))> {
        let doc = self.pdf_doc.as_ref()?;
        let area = self.image_view_area();
        let scale = self.pdf_scale_for(area);
        for index in 0..doc.slots.len() {
            let (fx, fy, fw, fh) = self.pdf_page_frame_in(index, area, scale);
            if x >= fx && x < fx + fw && y >= fy && y < fy + fh {
                return self
                    .pdf_page_point_clamped(index, x, y)
                    .map(|point| (index, point));
            }
        }
        None
    }

    /// Topmost embedded image under a client point on the active PDF page.
    pub(crate) fn pdf_image_at(&self, x: i32, y: i32) -> Option<(usize, usize)> {
        let (page, point) = self.pdf_page_point_at(x, y)?;
        let doc = self.pdf_doc.as_ref()?;
        if page != doc.active {
            return None;
        }
        let data = doc.slots.get(page)?.data.as_ref()?;
        for (index, image) in data.images.iter().enumerate().rev() {
            let [x0, y0, x1, y1] = image.rect;
            let px = point.0 as f32;
            let py = point.1 as f32;
            if px >= x0 && px <= x1 && py >= y0 && py <= y1 {
                return Some((page, index));
            }
        }
        None
    }

    pub(crate) fn pdf_selection_for_marquee(
        &self,
        marquee: &PdfMarquee,
    ) -> Option<PdfContentSelection> {
        if !marquee.dragging {
            return None;
        }
        let doc = self.pdf_doc.as_ref()?;
        if doc.active != marquee.page {
            return None;
        }
        let data = doc.slots.get(marquee.page)?.data.as_ref()?;
        let (x0, y0, x1, y1) = marquee.pixel_rect(data.width, data.height)?;
        let (bx0, by0, bx1, by1) = (x0 as f32, y0 as f32, x1 as f32, y1 as f32);
        let crossing = marquee.is_crossing();
        let check = |rect: [f32; 4]| -> bool {
            if crossing {
                // Crossing (right to left): any touch selects the item.
                bx0 <= rect[2] && bx1 >= rect[0] && by0 <= rect[3] && by1 >= rect[1]
            } else {
                // Window (left to right): the box has to cover it completely.
                bx0 <= rect[0] && by0 <= rect[1] && bx1 >= rect[2] && by1 >= rect[3]
            }
        };
        let mut glyphs = Vec::new();
        if let Some(text) = self.pdf_text.as_ref() {
            for (index, glyph) in text.glyphs.iter().enumerate() {
                if glyph.rect.is_some_and(check) {
                    glyphs.push(index);
                }
            }
        }
        let mut images = Vec::new();
        for (index, image) in data.images.iter().enumerate() {
            if check(image.rect) {
                images.push(index);
            }
        }
        if glyphs.is_empty() && images.is_empty() {
            return None;
        }
        Some(PdfContentSelection {
            page: marquee.page,
            glyphs,
            images,
            marquee_rect: Some((x0, y0, x1, y1)),
        })
    }

    /// Double click: the word around the glyph, using the same word rules as
    /// the plain-text viewer (Latin runs, CJK runs, punctuation on its own).
    pub(crate) fn pdf_word_at(&self, index: usize) -> Option<(usize, usize)> {
        let text = self.pdf_text.as_ref()?;
        let glyphs = &text.glyphs;
        if index >= glyphs.len() || glyphs[index].ch.is_whitespace() {
            return None;
        }
        let full: String = glyphs.iter().map(|glyph| glyph.ch).collect();
        let offset16: usize = glyphs[..index]
            .iter()
            .map(|glyph| glyph.ch.len_utf16())
            .sum();
        let (start16, end16) = word_range(&full, offset16);
        if end16 <= start16 {
            return None;
        }
        let mut consumed = 0usize;
        let mut start = None;
        let mut end = None;
        for (i, glyph) in glyphs.iter().enumerate() {
            if start.is_none() && consumed >= start16 {
                start = Some(i);
            }
            consumed += glyph.ch.len_utf16();
            if consumed >= end16 {
                end = Some(i);
                break;
            }
        }
        Some((start?, end?))
    }

    /// Triple click: the whole visual line around the glyph.
    pub(crate) fn pdf_line_at(&self, index: usize) -> Option<(usize, usize)> {
        let text = self.pdf_text.as_ref()?;
        if text.glyphs.is_empty() {
            return None;
        }
        Some(crate::pdf::line_range(&text.glyphs, index))
    }

    pub(crate) fn select_all(&mut self) {
        if matches!(self.content, Content::Image { .. }) {
            self.select_all_image();
            return;
        }
        if self.pdf.is_some() {
            let page = self.pdf_doc.as_ref().map(|doc| doc.active).unwrap_or(0);
            if let Some(text) = self.pdf_text.as_ref() {
                if !text.glyphs.is_empty() {
                    self.pdf_content = Some(PdfContentSelection {
                        page,
                        glyphs: (0..text.glyphs.len()).collect(),
                        images: Vec::new(),
                        marquee_rect: None,
                    });
                }
            }
            return;
        }
        let style = match &self.content {
            Content::Text { style, .. } => *style,
            _ => return,
        };

        let last = if style == TextStyle::Markdown {
            let Some(layout) = self.rich.as_ref() else {
                return;
            };
            let Some(last) = layout.lines.len().checked_sub(1) else {
                return;
            };
            let total: usize = layout.lines[last]
                .spans
                .iter()
                .map(|(_, text)| text.encode_utf16().count())
                .sum();
            (last, total)
        } else {
            let Some(layout) = self.text.as_ref() else {
                return;
            };
            let Some(last) = layout.lines.len().checked_sub(1) else {
                return;
            };
            (last, layout.lines[last].text.encode_utf16().count())
        };

        self.selection = Some(Selection {
            anchor: DocPos { line: 0, offset: 0 },
            focus: DocPos {
                line: last.0,
                offset: last.1,
            },
            dragging: false,
        });
    }

    /// Rebuilds the selected text. Lines cut by the wrapper from the same
    /// source line are stitched back together - with the space the wrapper
    /// ate, if it ate one - and everything else keeps a newline between lines.
    pub(crate) fn selection_text(&self, start: DocPos, end: DocPos) -> Option<String> {
        let style = match &self.content {
            Content::Text { style, .. } => *style,
            _ => return None,
        };

        let mut pieces: Vec<(Vec<u16>, usize, bool)> = Vec::new();
        if style == TextStyle::Markdown {
            let layout = self.rich.as_ref()?;
            for index in start.line..=end.line {
                let line = layout.lines.get(index)?;
                let mut units: Vec<u16> = Vec::new();
                for (_, text) in &line.spans {
                    units.extend(text.encode_utf16());
                }
                let lo = if index == start.line { start.offset } else { 0 }.min(units.len());
                let hi = if index == end.line {
                    end.offset
                } else {
                    units.len()
                }
                .min(units.len());
                pieces.push((units[lo..hi].to_vec(), line.source_line, line.space_before));
            }
        } else {
            let layout = self.text.as_ref()?;
            for index in start.line..=end.line {
                let line = layout.lines.get(index)?;
                let units: Vec<u16> = line.text.encode_utf16().collect();
                let lo = if index == start.line { start.offset } else { 0 }.min(units.len());
                let hi = if index == end.line {
                    end.offset
                } else {
                    units.len()
                }
                .min(units.len());
                pieces.push((units[lo..hi].to_vec(), line.source_line, line.space_before));
            }
        }

        let mut out = String::new();
        let mut previous: Option<usize> = None;
        for (units, source_line, space_before) in pieces {
            if let Some(prev) = previous {
                if prev == source_line {
                    if space_before {
                        out.push(' ');
                    }
                } else {
                    out.push('\n');
                }
            }
            out.push_str(&String::from_utf16_lossy(&units));
            previous = Some(source_line);
        }
        Some(out)
    }

    pub(crate) fn copy_selection(&mut self) {
        if matches!(self.content, Content::Image { .. }) {
            self.copy_image_selection();
            return;
        }
        if matches!(self.content, Content::Pdf) {
            self.copy_pdf_content_selection();
            return;
        }
        let Some(selection) = self.selection else {
            return;
        };
        if selection.is_empty() {
            return;
        }
        let (start, end) = selection.ordered();
        if let Some(text) = self.selection_text(start, end) {
            if !text.is_empty() {
                copy_to_clipboard(self.hwnd, &text);
                crate::log::write(&format!("已复制选中内容（{} 字符）", text.chars().count()));
            }
        }
    }
}
