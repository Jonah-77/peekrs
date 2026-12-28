use super::*;

impl State {
    /// Content area available to the current image or rendered PDF page.
    pub(crate) fn image_view_area(&self) -> RECT {
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let dpi = self.dpi();
        let full = content_area(&client, dpi);
        if self.find.is_some() && self.pdf.is_some() {
            let bar = find_bar_rect(&full, dpi);
            RECT {
                bottom: (bar.top - scale(6, dpi)).max(full.top),
                ..full
            }
        } else {
            full
        }
    }

    /// Keeps the pan offset inside the range where the image still covers the
    /// viewport (or zero when it fits), so dragging back responds immediately.
    pub(crate) fn clamp_image_pan(&mut self) {
        let Content::Image { width, height, .. } = &self.content else {
            return;
        };
        let (width, height) = (*width, *height);
        let area = self.image_view_area();
        let (fit_w, fit_h) = fit_into(
            width,
            height,
            area.right - area.left,
            area.bottom - area.top,
        );
        let (draw_w, draw_h) = match self.zoom {
            None => (fit_w, fit_h),
            Some(zoom) => (
                ((width as f32 * zoom) as i32).max(1),
                ((height as f32 * zoom) as i32).max(1),
            ),
        };
        let slack_x = ((draw_w - (area.right - area.left)).max(0)) / 2;
        let slack_y = ((draw_h - (area.bottom - area.top)).max(0)) / 2;
        self.pan.0 = self.pan.0.clamp(-slack_x, slack_x);
        self.pan.1 = self.pan.1.clamp(-slack_y, slack_y);
    }

    /// Maps a client point to source-image pixels. `inside` is false when the
    /// point is on the letterbox around the picture rather than on it.
    pub(crate) fn image_point(&self, x: i32, y: i32) -> Option<((i32, i32), bool)> {
        let Content::Image { width, height, .. } = &self.content else {
            return None;
        };
        let (width, height) = (*width, *height);
        let area = self.image_view_area();
        let (fx, fy, draw_w, draw_h) = image_frame(&area, width, height, self.zoom, self.pan);
        if draw_w <= 0 || draw_h <= 0 {
            return None;
        }
        let inside = x >= fx && x < fx + draw_w && y >= fy && y < fy + draw_h;
        let px = ((x - fx) as f32 / draw_w as f32 * width as f32).round() as i32;
        let py = ((y - fy) as f32 / draw_h as f32 * height as f32).round() as i32;
        Some(((px.clamp(0, width), py.clamp(0, height)), inside))
    }

    pub(crate) fn begin_image_selection(&mut self, x: i32, y: i32) -> bool {
        let Some((point, inside)) = self.image_point(x, y) else {
            return false;
        };
        if !inside {
            self.image_selection = None;
            return false;
        }
        self.image_selection = Some(ImageSelection {
            anchor: point,
            focus: point,
            dragging: true,
        });
        true
    }

    pub(crate) fn update_image_selection(&mut self, x: i32, y: i32) {
        let Some((point, _)) = self.image_point(x, y) else {
            return;
        };
        if let Some(selection) = self.image_selection.as_mut() {
            selection.focus = point;
        }
    }

    pub(crate) fn finish_image_selection(&mut self) {
        let Some(mut selection) = self.image_selection.take() else {
            return;
        };
        selection.dragging = false;
        let Content::Image { width, height, .. } = &self.content else {
            return;
        };
        let (width, height) = (*width, *height);
        let too_small = selection
            .pixel_rect(width, height)
            .map(|(x0, y0, x1, y1)| (x1 - x0) < 3 || (y1 - y0) < 3)
            .unwrap_or(true);
        if too_small {
            // A plain click selects the whole picture so Ctrl+C copies it.
            self.image_selection = Some(ImageSelection {
                anchor: (0, 0),
                focus: (width, height),
                dragging: false,
            });
        }
    }

    pub(crate) fn select_all_image(&mut self) {
        let Content::Image { width, height, .. } = &self.content else {
            return;
        };
        self.image_selection = Some(ImageSelection {
            anchor: (0, 0),
            focus: (*width, *height),
            dragging: false,
        });
    }

    pub(crate) fn copy_image_selection(&mut self) {
        if self.pdf.is_some() {
            self.copy_pdf_content_selection();
            return;
        }
        let Content::Image {
            bgra,
            width,
            height,
            transparent,
            ..
        } = &self.content
        else {
            return;
        };
        let (width, height, transparent) = (*width, *height, *transparent);
        let crop = self
            .image_selection
            .and_then(|selection| selection.pixel_rect(width, height));
        copy_image_to_clipboard(self.hwnd, bgra, width, height, transparent, crop);
        crate::log::write("已复制图片");
    }

    pub(crate) fn copy_pdf_page_image(&mut self) {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return;
        };
        let Some(page) = doc.slots.get(doc.active) else {
            return;
        };
        let Some(data) = page.data.as_ref() else {
            return;
        };
        copy_image_to_clipboard(self.hwnd, &data.bgra, data.width, data.height, false, None);
        crate::log::write("已复制 PDF 当前页图片");
    }

    pub(crate) fn copy_pdf_crop(&mut self, page: usize, rect: (i32, i32, i32, i32)) -> bool {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return false;
        };
        let Some(data) = doc.slots.get(page).and_then(|slot| slot.data.as_ref()) else {
            return false;
        };
        let x0 = rect.0.clamp(0, data.width);
        let y0 = rect.1.clamp(0, data.height);
        let x1 = rect.2.clamp(0, data.width);
        let y1 = rect.3.clamp(0, data.height);
        if x1 <= x0 || y1 <= y0 {
            return false;
        }
        copy_image_to_clipboard(
            self.hwnd,
            &data.bgra,
            data.width,
            data.height,
            false,
            Some((x0, y0, x1, y1)),
        );
        crate::log::write(&format!("已复制 PDF 选区图片（{}×{}）", x1 - x0, y1 - y0));
        true
    }

    pub(crate) fn copy_pdf_embedded_image(&mut self, page: usize, index: usize) -> bool {
        let Some(source) = self.pdf_source.clone() else {
            return false;
        };
        let object_index = self
            .pdf_doc
            .as_ref()
            .and_then(|doc| doc.slots.get(page))
            .and_then(|slot| slot.data.as_ref())
            .and_then(|data| data.images.get(index))
            .map(|image| image.object_index);
        let Some(object_index) = object_index else {
            return false;
        };
        match crate::pdf::extract_image(&source, page, object_index) {
            Ok(Some(image)) => {
                copy_image_to_clipboard(
                    self.hwnd,
                    &image.bgra,
                    image.width,
                    image.height,
                    image.transparent,
                    None,
                );
                crate::log::write(&format!(
                    "已复制 PDF 内嵌图片（{}×{}）",
                    image.width, image.height
                ));
                true
            }
            Ok(None) => {
                crate::log::write("提取 PDF 内嵌图片失败：对象不可用");
                false
            }
            Err(message) => {
                crate::log::write(&format!("提取 PDF 内嵌图片失败：{message}"));
                false
            }
        }
    }

    pub(crate) fn pdf_selection_bbox(
        &self,
        selection: &PdfContentSelection,
    ) -> Option<(i32, i32, i32, i32)> {
        let doc = self.pdf_doc.as_ref()?;
        let data = doc.slots.get(selection.page)?.data.as_ref()?;
        let mut bounds: Option<[f32; 4]> = None;
        let mut add = |rect: [f32; 4]| {
            bounds = Some(match bounds {
                Some(b) => [
                    b[0].min(rect[0]),
                    b[1].min(rect[1]),
                    b[2].max(rect[2]),
                    b[3].max(rect[3]),
                ],
                None => rect,
            });
        };
        if let Some(text) = self.pdf_text.as_ref() {
            for &index in &selection.glyphs {
                if let Some(rect) = text.glyphs.get(index).and_then(|glyph| glyph.rect) {
                    add(rect);
                }
            }
        }
        for &index in &selection.images {
            if let Some(image) = data.images.get(index) {
                add(image.rect);
            }
        }
        let b = bounds?;
        let x0 = (b[0].floor() as i32).clamp(0, data.width);
        let y0 = (b[1].floor() as i32).clamp(0, data.height);
        let x1 = (b[2].ceil() as i32).clamp(0, data.width);
        let y1 = (b[3].ceil() as i32).clamp(0, data.height);
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
    }

    pub(crate) fn pdf_selected_text(&self, selection: &PdfContentSelection) -> Option<String> {
        let text = self.pdf_text.as_ref()?;
        let mut indices = selection.glyphs.clone();
        indices.sort_unstable();
        indices.dedup();
        let mut out = String::new();
        let mut previous: Option<[f32; 4]> = None;
        for index in indices {
            let Some(glyph) = text.glyphs.get(index) else {
                continue;
            };
            if let Some(rect) = glyph.rect {
                if let Some(prev) = previous {
                    let height = (rect[3] - rect[1]).max(prev[3] - prev[1]).max(1.0);
                    if rect[1] - prev[1] > height * 0.5 {
                        if !out.ends_with('\n') {
                            out.push('\n');
                        }
                    } else if rect[0] - prev[2] > height * 0.35
                        && !out.ends_with(' ')
                        && !out.ends_with('\n')
                    {
                        out.push(' ');
                    }
                }
                out.push(glyph.ch);
                previous = Some(rect);
            } else if glyph.ch == '\n' || glyph.ch == '\r' {
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                previous = None;
            } else if glyph.ch.is_whitespace() {
                if !out.ends_with(' ') && !out.ends_with('\n') {
                    out.push(' ');
                }
            } else {
                out.push(glyph.ch);
            }
        }
        Some(out)
    }

    pub(crate) fn copy_pdf_selected_text(&mut self, selection: &PdfContentSelection) -> bool {
        let Some(text) = self.pdf_selected_text(selection) else {
            return false;
        };
        if text.is_empty() {
            return false;
        }
        copy_to_clipboard(self.hwnd, &text);
        crate::log::write(&format!(
            "已复制 PDF 选中文字（{} 字符）",
            text.chars().count()
        ));
        true
    }

    pub(crate) fn copy_pdf_selected_images(&mut self, selection: &PdfContentSelection) -> bool {
        if selection.images.len() == 1 {
            return self.copy_pdf_embedded_image(selection.page, selection.images[0]);
        }
        let Some(rect) = selection
            .marquee_rect
            .or_else(|| self.pdf_selection_bbox(selection))
        else {
            return false;
        };
        self.copy_pdf_crop(selection.page, rect)
    }

    pub(crate) fn copy_pdf_region_as_image(&mut self) -> bool {
        let Some(selection) = self.pdf_content.clone() else {
            return false;
        };
        let Some(rect) = selection
            .marquee_rect
            .or_else(|| self.pdf_selection_bbox(&selection))
        else {
            return false;
        };
        self.copy_pdf_crop(selection.page, rect)
    }

    pub(crate) fn copy_pdf_content_selection(&mut self) {
        let Some(selection) = self.pdf_content.clone() else {
            return;
        };
        if selection.is_empty() {
            return;
        }
        if selection.glyphs.is_empty() {
            self.copy_pdf_selected_images(&selection);
            return;
        }
        if selection.images.is_empty() {
            self.copy_pdf_selected_text(&selection);
            return;
        }
        // Mixed text and images: copy what the marquee framed as one picture.
        let Some(rect) = selection
            .marquee_rect
            .or_else(|| self.pdf_selection_bbox(&selection))
        else {
            return;
        };
        self.copy_pdf_crop(selection.page, rect);
    }

    pub(crate) fn focus_pdf_page_at(&mut self, x: i32, y: i32) {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return;
        };
        let area = self.image_view_area();
        let scale = self.pdf_scale_for(area);
        let mut hit = None;
        for index in 0..doc.slots.len() {
            let (fx, fy, fw, fh) = self.pdf_page_frame_in(index, area, scale);
            if x >= fx && x < fx + fw && y >= fy && y < fy + fh {
                hit = Some(index);
                break;
            }
        }
        let Some(index) = hit else { return };
        if doc.active == index {
            return;
        }
        let total = doc.slots.len();
        if let Some(doc) = self.pdf_doc.as_mut() {
            doc.active = index;
        }
        self.pdf = Some((index, total));
        self.pdf_content = None;
        self.pdf_marquee = None;
        self.pdf_text = self
            .pdf_doc
            .as_ref()
            .and_then(|doc| doc.slots.get(index))
            .and_then(|slot| slot.data.as_ref())
            .map(|data| data.text.clone());
        self.meta = self.image_meta();
        self.ensure_pdf_pages();
    }

    /// Wheel zoom: starting from whatever is on screen, each notch is a quarter
    /// step, clamped so the image cannot be shrunk into a dot or blown up past
    /// the cap chosen in the settings (8x by default). When the cursor is over
    /// the content, the image point under it stays under it after zooming.
    pub(crate) fn zoom_by(&mut self, notches: i32, cursor: Option<(i32, i32)>) {
        let Content::Image { width, height, .. } = &self.content else {
            return;
        };
        let (width, height) = (*width, *height);
        if notches == 0 {
            return;
        }

        let ceiling = crate::config::max_zoom() as f32 / 100.0;
        let current = match self.zoom {
            Some(zoom) => zoom,
            None => self.fit_scale(),
        };
        let next = (current * (1.0 + 0.25 * notches as f32)).clamp(0.05, ceiling.max(0.05));

        let area = self.image_view_area();
        if let Some((cx, cy)) = cursor {
            if cx >= area.left && cx < area.right && cy >= area.top && cy < area.bottom {
                let (frame_x, frame_y, draw_w, draw_h) =
                    image_frame(&area, width, height, self.zoom, self.pan);
                if draw_w > 0 && draw_h > 0 {
                    let anchor_x = (cx - frame_x) as f32 / draw_w as f32;
                    let anchor_y = (cy - frame_y) as f32 / draw_h as f32;
                    let new_w = ((width as f32 * next) as i32).max(1) as f32;
                    let new_h = ((height as f32 * next) as i32).max(1) as f32;
                    let centered_x =
                        area.left as f32 + ((area.right - area.left) as f32 - new_w) / 2.0;
                    let centered_y =
                        area.top as f32 + ((area.bottom - area.top) as f32 - new_h) / 2.0;
                    let desired_x = cx as f32 - anchor_x * new_w;
                    let desired_y = cy as f32 - anchor_y * new_h;
                    self.pan = (
                        (desired_x - centered_x).round() as i32,
                        (desired_y - centered_y).round() as i32,
                    );
                }
            }
        }

        self.zoom = Some(next);
        self.clamp_image_pan();
        self.meta = self.image_meta();
    }

    pub(crate) fn pdf_scale_for(&self, area: RECT) -> f32 {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return 1.0;
        };
        if let Some(zoom) = self.zoom {
            return zoom.max(0.05);
        }
        let pad = scale(16, self.dpi());
        let viewport_w = (area.right - area.left - 2 * pad).max(1) as f32;
        let max_w = doc.slots.iter().map(|slot| slot.width).max().unwrap_or(1) as f32;
        (viewport_w / max_w.max(1.0)).clamp(0.05, 4.0)
    }

    pub(crate) fn pdf_scale(&self) -> f32 {
        let area = self.image_view_area();
        self.pdf_scale_for(area)
    }

    pub(crate) fn pdf_page_frame_in(
        &self,
        index: usize,
        area: RECT,
        zoom: f32,
    ) -> (i32, i32, i32, i32) {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return (0, 0, 0, 0);
        };
        let gap = scale(14, self.dpi());
        let mut y = area.top + gap - self.scroll;
        for slot in doc.slots.iter().take(index) {
            y += (slot.height as f32 * zoom).round() as i32 + gap;
        }
        let slot = doc.slots.get(index);
        let width = (slot.map(|slot| slot.width).unwrap_or(1) as f32 * zoom)
            .round()
            .max(1.0) as i32;
        let height = (slot.map(|slot| slot.height).unwrap_or(1) as f32 * zoom)
            .round()
            .max(1.0) as i32;
        let x = area.left + ((area.right - area.left) - width) / 2 + self.pan.0;
        (x, y, width, height)
    }

    pub(crate) fn pdf_page_frame(&self, index: usize) -> Option<(i32, i32, i32, i32)> {
        self.pdf_doc.as_ref()?;
        let area = self.image_view_area();
        let scale = self.pdf_scale_for(area);
        Some(self.pdf_page_frame_in(index, area, scale))
    }

    pub(crate) fn pdf_total_height_in(&self, area: RECT, zoom: f32) -> i32 {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return 0;
        };
        let gap = scale(14, self.dpi());
        let mut total = gap;
        for slot in &doc.slots {
            total += (slot.height as f32 * zoom).round().max(1.0) as i32 + gap;
        }
        total.max(area.bottom - area.top)
    }

    pub(crate) fn pdf_max_scroll(&self) -> i32 {
        if self.pdf_doc.is_none() {
            return 0;
        }
        let area = self.image_view_area();
        let scale = self.pdf_scale_for(area);
        (self.pdf_total_height_in(area, scale) - (area.bottom - area.top)).max(0)
    }

    pub(crate) fn clamp_pdf_view(&mut self) {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return;
        };
        let area = self.image_view_area();
        let scale = self.pdf_scale_for(area);
        let max_w = doc
            .slots
            .iter()
            .map(|slot| (slot.width as f32 * scale).round() as i32)
            .max()
            .unwrap_or(0);
        let slack_x = ((max_w - (area.right - area.left)).max(0)) / 2;
        self.pan.0 = self.pan.0.clamp(-slack_x, slack_x);
        let max_scroll = self.pdf_max_scroll();
        self.scroll = self.scroll.clamp(0, max_scroll);
    }

    /// Updates which page is considered current from the visible overlap and
    /// exposes its text layer for selection/copy.
    pub(crate) fn sync_pdf_active(&mut self) {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return;
        };
        let area = self.image_view_area();
        let scale = self.pdf_scale_for(area);
        let mut best = doc.active.min(doc.slots.len().saturating_sub(1));
        let mut best_overlap = -1i32;
        for index in 0..doc.slots.len() {
            let (_, y, _, h) = self.pdf_page_frame_in(index, area, scale);
            let overlap = (y + h).min(area.bottom) - y.max(area.top);
            if overlap > best_overlap {
                best_overlap = overlap;
                best = index;
            }
        }
        let total = doc.slots.len();
        let changed = doc.active != best;
        if let Some(doc) = self.pdf_doc.as_mut() {
            doc.active = best;
        }
        self.pdf = Some((best, total));
        if changed {
            self.pdf_content = None;
            self.pdf_marquee = None;
        }
        if changed || self.pdf_text.is_none() {
            self.pdf_text = self
                .pdf_doc
                .as_ref()
                .and_then(|doc| doc.slots.get(best))
                .and_then(|slot| slot.data.as_ref())
                .map(|data| data.text.clone());
            self.meta = self.image_meta();
        }
    }

    /// Requests nearby pages that have not been rendered yet and drops pages far
    /// away from the viewport so a long PDF stays within a few pages of memory.
    pub(crate) fn ensure_pdf_pages(&mut self) {
        self.clamp_pdf_view();
        self.sync_pdf_active();
        let area = self.image_view_area();
        let zoom = self.pdf_scale_for(area);
        let Some(doc) = self.pdf_doc.as_mut() else {
            return;
        };
        let active = doc.active;
        let total = doc.slots.len();
        for (index, slot) in doc.slots.iter_mut().enumerate() {
            if index.abs_diff(active) > 2 && slot.data.is_some() {
                slot.data = None;
                slot.requested = false;
            }
        }
        let source = doc.source.clone();
        let first = active.saturating_sub(1);
        let last = (active + 1).min(total.saturating_sub(1));
        let mut wanted = Vec::new();
        for index in first..=last {
            let Some(slot) = doc.slots.get(index) else {
                continue;
            };
            if slot.data.is_none() && !slot.failed {
                wanted.push(index);
            }
        }
        // A page the user wheeled past is no longer wanted; clear its pending
        // flag so returning to it asks for it again. Its old queue entry (if
        // still waiting) is either skipped or reused via the dedupe check.
        for (index, slot) in doc.slots.iter_mut().enumerate() {
            if slot.requested && slot.data.is_none() && !wanted.contains(&index) {
                slot.requested = false;
            }
        }
        let mut requests = Vec::new();
        for &index in &wanted {
            if let Some(slot) = doc.slots.get_mut(index) {
                if !slot.requested {
                    slot.requested = true;
                    requests.push(index);
                }
            }
        }
        let generation = self.generation;
        let window = self.hwnd.0 as isize;
        {
            let (lock, _) = pdf_render_queue();
            let mut queue = lock.lock().unwrap_or_else(|error| error.into_inner());
            queue.wanted.insert((window, generation), wanted);
        }
        // Active page last: the queue pops from the back, so it renders first.
        requests.sort_by_key(|&index| std::cmp::Reverse(index.abs_diff(active)));
        let draw_sizes: Vec<(i32, i32)> = requests
            .iter()
            .map(|&index| {
                let slot = &doc.slots[index];
                (
                    (slot.width as f32 * zoom).round().max(1.0) as i32,
                    (slot.height as f32 * zoom).round().max(1.0) as i32,
                )
            })
            .collect();
        for (index, (draw_w, draw_h)) in requests.into_iter().zip(draw_sizes) {
            queue_pdf_render(window, generation, source.clone(), index, draw_w, draw_h);
        }
    }
    pub(crate) fn on_folder_thumbs_ready(&mut self) {
        let pending: Vec<(u64, usize, FolderThumb)> = PENDING_FOLDER_THUMBS
            .lock()
            .ok()
            .map(|mut list| list.drain(..).collect())
            .unwrap_or_default();
        let generation = self.generation;
        let count = match &self.content {
            Content::Folder { entries, .. } => entries.len(),
            _ => 0,
        };
        let mut changed = false;
        for (thumb_generation, index, thumb) in pending {
            if thumb_generation != generation || index >= count {
                continue;
            }
            if let Some(slot) = self.folder_thumbs.get_mut(index) {
                if slot.is_none() {
                    *slot = Some(thumb);
                    changed = true;
                }
            }
        }
        if changed && !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    pub(crate) fn on_pdf_pages_ready(&mut self) {
        let pending: Vec<(u64, usize, PdfPageRaster)> = PENDING_PDF_PAGES
            .lock()
            .ok()
            .map(|mut list| list.drain(..).collect())
            .unwrap_or_default();
        let generation = self.generation;
        let mut changed = false;
        for (page_generation, index, raster) in pending {
            if page_generation != generation {
                continue;
            }
            let Some(doc) = self.pdf_doc.as_mut() else {
                continue;
            };
            let Some(slot) = doc.slots.get_mut(index) else {
                continue;
            };
            slot.requested = false;
            slot.failed = false;
            slot.width = raster.width;
            slot.height = raster.height;
            slot.data = Some(raster);
            changed = true;
        }
        if changed {
            self.sync_pdf_active();
            self.ensure_pdf_pages();
            if !self.hwnd.0.is_null() {
                unsafe {
                    let _ = InvalidateRect(Some(self.hwnd), None, false);
                }
            }
        }
    }

    /// Scrolls the continuous PDF view to the top of `target` page.
    pub(crate) fn goto_pdf_page_to(&mut self, target: usize) {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return;
        };
        if target >= doc.slots.len() {
            return;
        }
        let area = self.image_view_area();
        let zoom = self.pdf_scale_for(area);
        let gap = scale(14, self.dpi());
        let mut y = gap;
        for slot in doc.slots.iter().take(target) {
            y += (slot.height as f32 * zoom).round() as i32 + gap;
        }
        self.scroll = y;
        self.clamp_pdf_view();
        self.sync_pdf_active();
        self.ensure_pdf_pages();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    pub(crate) fn scroll_pdf_by(&mut self, pixels: i32) {
        self.scroll = self.scroll.saturating_add(pixels);
        self.clamp_pdf_view();
        self.sync_pdf_active();
        self.ensure_pdf_pages();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Ctrl+wheel zoom for a PDF; the point under the cursor stays anchored.
    pub(crate) fn pdf_zoom_by(&mut self, notches: i32, cursor: Option<(i32, i32)>) {
        if self.pdf_doc.is_none() || notches == 0 {
            return;
        }
        let area = self.image_view_area();
        let old_scale = self.pdf_scale_for(area);
        let ceiling = (crate::config::max_zoom() as f32 / 100.0).max(0.05);
        let next = (old_scale * (1.0 + 0.25 * notches as f32)).clamp(0.05, ceiling);
        let (active, total) = self.pdf.unwrap_or((0, 0));
        let (index, cx, cy) = match cursor {
            Some((cx, cy))
                if cx >= area.left && cx < area.right && cy >= area.top && cy < area.bottom =>
            {
                let index = (0..total)
                    .find(|&index| {
                        let (_, y, _, h) = self.pdf_page_frame_in(index, area, old_scale);
                        cy >= y && cy < y + h
                    })
                    .unwrap_or(active);
                (index, cx, cy)
            }
            _ => (
                active,
                area.left + (area.right - area.left) / 2,
                area.top + (area.bottom - area.top) / 2,
            ),
        };
        let (x, y, w, h) = self.pdf_page_frame_in(index, area, old_scale);
        let anchor_x = ((cx - x) as f32 / w.max(1) as f32).clamp(0.0, 1.0);
        let anchor_y = ((cy - y) as f32 / h.max(1) as f32).clamp(0.0, 1.0);
        self.zoom = Some(next);
        let (_, new_w, new_h) = {
            let Some(doc) = self.pdf_doc.as_ref() else {
                return;
            };
            let slot = &doc.slots[index];
            (
                index,
                (slot.width as f32 * next).round().max(1.0) as i32,
                (slot.height as f32 * next).round().max(1.0) as i32,
            )
        };
        let gap = scale(14, self.dpi());
        let mut above = gap;
        if let Some(doc) = self.pdf_doc.as_ref() {
            for slot in doc.slots.iter().take(index) {
                above += (slot.height as f32 * next).round().max(1.0) as i32 + gap;
            }
        }
        let desired_top = cy as f32 - anchor_y * new_h as f32;
        self.scroll = (area.top as f32 + above as f32 - desired_top).round() as i32;
        let centered_x = area.left as f32 + ((area.right - area.left) as f32 - new_w as f32) / 2.0;
        let desired_left = cx as f32 - anchor_x * new_w as f32;
        self.pan.0 = (desired_left - centered_x).round() as i32;
        self.clamp_pdf_view();
        self.sync_pdf_active();
        self.ensure_pdf_pages();
        self.meta = self.image_meta();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// `1` shows the picture at 100%, `0` fits it to the window again.
    pub(crate) fn set_zoom(&mut self, fit: bool) {
        if self.pdf_doc.is_some() {
            self.zoom = if fit { None } else { Some(1.0) };
            self.pan = (0, 0);
            self.scroll = 0;
            self.clamp_pdf_view();
            self.sync_pdf_active();
            self.ensure_pdf_pages();
            self.meta = self.image_meta();
            return;
        }
        if !matches!(self.content, Content::Image { .. }) {
            return;
        }
        self.zoom = if fit { None } else { Some(1.0) };
        self.pan = (0, 0);
        self.meta = self.image_meta();
    }

    /// Scale that makes the image exactly fill the content area.
    pub(crate) fn fit_scale(&self) -> f32 {
        let Content::Image { width, height, .. } = &self.content else {
            return self.pdf_scale();
        };
        let area = self.image_view_area();
        let (fit_w, fit_h) = fit_into(
            *width,
            *height,
            area.right - area.left,
            area.bottom - area.top,
        );
        let sx = fit_w as f32 / (*width).max(1) as f32;
        let sy = fit_h as f32 / (*height).max(1) as f32;
        sx.min(sy)
    }

    pub(crate) fn image_meta(&self) -> String {
        let mut base = self
            .path
            .as_deref()
            .map(describe)
            .unwrap_or_else(|| "图片".to_string());
        if let Some((page, pages)) = self.pdf {
            base = format!("{base} · 第 {}/{} 页", page + 1, pages);
        } else if let Content::Image { width, height, .. } = &self.content {
            base = format!("{base} · {width} × {height}");
            if let Some(detail) = &self.image_detail {
                base = format!("{base} · {detail}");
            }
        }
        match self.zoom {
            None if self.pdf_doc.is_some() => format!("{base} · 适应宽度"),
            None => format!("{base} · 适应窗口"),
            Some(zoom) => format!("{base} · {}%", (zoom * 100.0).round() as i32),
        }
    }

    /// Overlay vertical scrollbar for plain text and Markdown previews. It
    /// uses the same geometry and colours as the PDF bars so every scrollable
    /// preview has a visible, draggable thumb inside the card.
    pub(crate) fn text_scrollbar(&self) -> Option<PdfScrollBar> {
        if !matches!(self.content, Content::Text { .. }) {
            return None;
        }
        let dpi = self.dpi();
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let full_area = content_area(&client, dpi);
        let area = if self.find.is_some() {
            RECT {
                bottom: (find_bar_rect(&full_area, dpi).top - scale(6, dpi)).max(full_area.top),
                ..full_area
            }
        } else {
            full_area
        };
        let pad = scale(TEXT_PADDING, dpi);
        let viewport = ((area.bottom - area.top) - pad * 2).max(1);
        let total = if let Some(layout) = self.rich.as_ref() {
            layout.total
        } else {
            let layout = self.text.as_ref()?;
            layout.lines.len() as i32 * layout.line_height
        };
        text_overlay_scrollbar(area, dpi, viewport, total, self.scroll)
    }

    pub(crate) fn drag_text_scrollbar_to(&mut self, y: i32) {
        let Some(drag) = self.pdf_scroll_drag.as_ref() else {
            return;
        };
        let grab = drag.grab;
        let Some(bar) = self.text_scrollbar() else {
            return;
        };
        let thumb_size = bar.thumb.bottom - bar.thumb.top;
        let travel = ((bar.track.bottom - bar.track.top) - thumb_size).max(0);
        let offset = (y - grab - bar.track.top).clamp(0, travel);
        let ratio = if travel <= 0 {
            0.0
        } else {
            offset as f32 / travel as f32
        };
        self.scroll = (ratio * bar.range as f32).round() as i32;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Overlay scrollbars shown only when the PDF actually overflows: a
    /// vertical bar for long documents / zoomed pages, a horizontal bar when
    /// zoomed wider than the viewport.
    pub(crate) fn pdf_scroll_bars(&self, area: RECT) -> Vec<PdfScrollBar> {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return Vec::new();
        };
        let dpi = self.dpi();
        let thickness = scale(8, dpi).max(6);
        let margin = scale(4, dpi);
        let zoom = self.pdf_scale_for(area);
        let viewport_w = (area.right - area.left).max(1);
        let max_w = doc
            .slots
            .iter()
            .map(|slot| (slot.width as f32 * zoom).round() as i32)
            .max()
            .unwrap_or(0);
        let max_scroll = self.pdf_max_scroll();
        let vertical = max_scroll > 0;
        let horizontal = max_w > viewport_w;
        let mut bars = Vec::new();
        if vertical {
            let track_bottom =
                area.bottom - margin - if horizontal { thickness + margin } else { 0 };
            let track = RECT {
                left: area.right - margin - thickness,
                top: area.top + margin,
                right: area.right - margin,
                bottom: track_bottom.max(area.top + margin + 1),
            };
            let track_h = (track.bottom - track.top).max(1);
            let total = track_h + max_scroll;
            let thumb_h = ((track_h as f32 * track_h as f32 / total as f32).round() as i32)
                .max(scale(30, dpi))
                .min(track_h);
            let travel = (track_h - thumb_h).max(0);
            let top = track.top
                + ((self.scroll as f32 / max_scroll.max(1) as f32) * travel as f32).round() as i32;
            bars.push(PdfScrollBar {
                track,
                thumb: RECT {
                    left: track.left,
                    top,
                    right: track.right,
                    bottom: top + thumb_h,
                },
                vertical: true,
                range: max_scroll,
            });
        }
        if horizontal {
            let track_right = area.right - margin - if vertical { thickness + margin } else { 0 };
            let track = RECT {
                left: area.left + margin,
                top: area.bottom - margin - thickness,
                right: track_right.max(area.left + margin + 1),
                bottom: area.bottom - margin,
            };
            let track_w = (track.right - track.left).max(1);
            let thumb_w = ((track_w as f32 * viewport_w as f32 / max_w as f32).round() as i32)
                .max(scale(30, dpi))
                .min(track_w);
            let travel = (track_w - thumb_w).max(0);
            let slack = ((max_w - viewport_w).max(0) + 1) / 2;
            // Scrollbars read left-to-right: the leftmost thumb is the left
            // edge of the page, which is a positive pan offset because pan.x
            // shifts the centred page rightwards.
            let ratio = if slack <= 0 {
                0.5
            } else {
                ((slack - self.pan.0) as f32 / (2 * slack) as f32).clamp(0.0, 1.0)
            };
            let left = track.left + (ratio * travel as f32).round() as i32;
            bars.push(PdfScrollBar {
                track,
                thumb: RECT {
                    left,
                    top: track.top,
                    right: left + thumb_w,
                    bottom: track.bottom,
                },
                vertical: false,
                range: slack,
            });
        }
        bars
    }

    pub(crate) fn pdf_scrollbar_at(&self, x: i32, y: i32) -> Option<(PdfScrollAxis, bool, i32)> {
        let area = self.image_view_area();
        for bar in self.pdf_scroll_bars(area) {
            if x >= bar.track.left
                && x < bar.track.right
                && y >= bar.track.top
                && y < bar.track.bottom
            {
                let (pos, thumb_start, thumb_end) = if bar.vertical {
                    (y, bar.thumb.top, bar.thumb.bottom)
                } else {
                    (x, bar.thumb.left, bar.thumb.right)
                };
                let on_thumb = pos >= thumb_start && pos < thumb_end;
                let grab = if on_thumb {
                    pos - thumb_start
                } else {
                    ((thumb_end - thumb_start) / 2).max(1)
                };
                let axis = if bar.vertical {
                    PdfScrollAxis::Vertical
                } else {
                    PdfScrollAxis::Horizontal
                };
                return Some((axis, on_thumb, grab));
            }
        }
        None
    }

    pub(crate) fn folder_grid_geometry(&self) -> Option<FolderGridGeometry> {
        let count = match &self.content {
            Content::Folder { entries, .. } => entries.len(),
            _ => return None,
        };
        let dpi = self.dpi();
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let area = list_inner_area(&content_area(&client, dpi), dpi);
        Some(folder_grid_geometry(&area, dpi, count, self.scroll))
    }

    pub(crate) fn drag_folder_scrollbar_to(&mut self, _x: i32, y: i32) {
        let Some(drag) = self.pdf_scroll_drag.as_ref() else {
            return;
        };
        let grab = drag.grab;
        let Some(geometry) = self.folder_grid_geometry() else {
            return;
        };
        let Some(bar) = geometry.scrollbar else {
            return;
        };
        let thumb_size = bar.thumb.bottom - bar.thumb.top;
        let travel = ((bar.track.bottom - bar.track.top) - thumb_size).max(0);
        let offset = (y - grab - bar.track.top).clamp(0, travel);
        let ratio = if travel <= 0 {
            0.0
        } else {
            offset as f32 / travel as f32
        };
        self.scroll = (ratio * geometry.max_scroll as f32).round() as i32;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Starts dragging a PDF scrollbar if the click landed on one. Returns true
    /// when the click was consumed.
    pub(crate) fn begin_pdf_scrollbar_drag(&mut self, x: i32, y: i32) -> bool {
        if matches!(self.content, Content::Text { .. }) {
            let Some(bar) = self.text_scrollbar() else {
                return false;
            };
            if x < bar.track.left
                || x >= bar.track.right
                || y < bar.track.top
                || y >= bar.track.bottom
            {
                return false;
            }
            let on_thumb = y >= bar.thumb.top && y < bar.thumb.bottom;
            let grab = if on_thumb {
                y - bar.thumb.top
            } else {
                ((bar.thumb.bottom - bar.thumb.top) / 2).max(1)
            };
            self.pdf_scroll_drag = Some(PdfScrollDrag {
                axis: PdfScrollAxis::Vertical,
                grab,
            });
            unsafe {
                let _ = SetCapture(self.hwnd);
            }
            if !on_thumb {
                self.drag_text_scrollbar_to(y);
            }
            return true;
        }
        if matches!(self.content, Content::Folder { .. }) {
            let Some(geometry) = self.folder_grid_geometry() else {
                return false;
            };
            let Some(bar) = geometry.scrollbar else {
                return false;
            };
            if x < bar.track.left
                || x >= bar.track.right
                || y < bar.track.top
                || y >= bar.track.bottom
            {
                return false;
            }
            let on_thumb = y >= bar.thumb.top && y < bar.thumb.bottom;
            let grab = if on_thumb {
                y - bar.thumb.top
            } else {
                ((bar.thumb.bottom - bar.thumb.top) / 2).max(1)
            };
            self.pdf_scroll_drag = Some(PdfScrollDrag {
                axis: PdfScrollAxis::Vertical,
                grab,
            });
            unsafe {
                let _ = SetCapture(self.hwnd);
            }
            if !on_thumb {
                self.drag_folder_scrollbar_to(x, y);
            }
            return true;
        }
        let Some((axis, on_thumb, grab)) = self.pdf_scrollbar_at(x, y) else {
            return false;
        };
        self.pdf_scroll_drag = Some(PdfScrollDrag { axis, grab });
        unsafe {
            let _ = SetCapture(self.hwnd);
        }
        if !on_thumb {
            self.drag_pdf_scrollbar_to(x, y);
        }
        true
    }

    pub(crate) fn drag_pdf_scrollbar_to(&mut self, x: i32, y: i32) {
        if matches!(self.content, Content::Text { .. }) {
            self.drag_text_scrollbar_to(y);
            return;
        }
        if matches!(self.content, Content::Folder { .. }) {
            self.drag_folder_scrollbar_to(x, y);
            return;
        }
        let Some(drag) = self.pdf_scroll_drag.as_ref() else {
            return;
        };
        let axis = drag.axis;
        let grab = drag.grab;
        let area = self.image_view_area();
        let Some(bar) = self
            .pdf_scroll_bars(area)
            .into_iter()
            .find(|bar| bar.vertical == (axis == PdfScrollAxis::Vertical))
        else {
            return;
        };
        let vertical = bar.vertical;
        let (pos, track_start, track_end, thumb_size) = if vertical {
            (
                y,
                bar.track.top,
                bar.track.bottom,
                bar.thumb.bottom - bar.thumb.top,
            )
        } else {
            (
                x,
                bar.track.left,
                bar.track.right,
                bar.thumb.right - bar.thumb.left,
            )
        };
        let travel = ((track_end - track_start) - thumb_size).max(0);
        let offset = (pos - grab - track_start).clamp(0, travel);
        let ratio = if travel <= 0 {
            0.0
        } else {
            offset as f32 / travel as f32
        };
        if vertical {
            self.scroll = (ratio * bar.range as f32).round() as i32;
        } else {
            self.pan.0 = (bar.range as f32 - ratio * (2 * bar.range) as f32).round() as i32;
        }
        self.clamp_pdf_view();
        self.sync_pdf_active();
        self.ensure_pdf_pages();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Resamples one page to its on-screen size once and caches the result.
    /// Scrolling then blits a 1:1 bitmap instead of asking GDI to halftone a
    /// 2400px raster twice per frame; zoom changes or a window resize invalidate
    /// it by simply not matching the requested size.
    pub(crate) fn cache_scaled_pdf_page(&mut self, index: usize, draw_w: i32, draw_h: i32) {
        if draw_w <= 0 || draw_h <= 0 {
            return;
        }
        // Huge zoom levels would reserve a display-sized copy per page for
        // little benefit; those keep using the straight GDI stretch path.
        if draw_w as i64 * draw_h as i64 > 4_000_000 {
            return;
        }
        let Some(slot) = self
            .pdf_doc
            .as_mut()
            .and_then(|doc| doc.slots.get_mut(index))
        else {
            return;
        };
        let Some(data) = slot.data.as_mut() else {
            return;
        };
        if data
            .scaled
            .as_ref()
            .is_some_and(|scaled| scaled.width == draw_w && scaled.height == draw_h)
        {
            return;
        }
        if data.bgra.is_empty() || data.width <= 0 || data.height <= 0 {
            return;
        }
        let bgra = crate::pdf::resize_bgra(&data.bgra, data.width, data.height, draw_w, draw_h);
        data.scaled = Some(PdfScaledRaster {
            width: draw_w,
            height: draw_h,
            bgra,
        });
    }

    /// Paints the visible slice of the continuous PDF page stack.
    pub(crate) fn paint_pdf(&mut self, device: HDC, area: &RECT, fonts: &Fonts, _dpi: u32) {
        let Some(zoom) = self.pdf_doc.as_ref().map(|_| self.pdf_scale_for(*area)) else {
            return;
        };
        let total = self
            .pdf_doc
            .as_ref()
            .map(|doc| doc.slots.len())
            .unwrap_or(0);
        let mut visible = Vec::new();
        for index in 0..total {
            let (x, y, w, h) = self.pdf_page_frame_in(index, *area, zoom);
            if y + h >= area.top && y <= area.bottom {
                visible.push((index, x, y, w, h));
            }
        }
        for &(index, _, _, w, h) in &visible {
            self.cache_scaled_pdf_page(index, w, h);
        }
        let Some(doc) = self.pdf_doc.as_ref() else {
            return;
        };
        let active = doc.active;
        let saved = unsafe { SaveDC(device) };
        unsafe {
            let _ = IntersectClipRect(device, area.left, area.top, area.right, area.bottom);
        }
        for &(index, x, y, w, h) in &visible {
            let page_rect = RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            unsafe {
                fill(device, &page_rect, COLORREF(0x00FF_FFFF));
            }
            let slot = &doc.slots[index];
            let width = slot.width.max(1);
            let height = slot.height.max(1);
            if let Some(data) = slot.data.as_ref() {
                if let Some(scaled) = data
                    .scaled
                    .as_ref()
                    .filter(|scaled| scaled.width == w && scaled.height == h)
                {
                    unsafe {
                        draw_raster_rect(
                            device,
                            x,
                            y,
                            w,
                            h,
                            &scaled.bgra,
                            scaled.width,
                            scaled.height,
                        );
                    }
                } else {
                    unsafe {
                        draw_raster_rect(device, x, y, w, h, &data.bgra, data.width, data.height);
                    }
                }
            } else {
                let label = format!("正在渲染第 {} 页…", index + 1);
                unsafe {
                    draw_centered(device, &page_rect, &label, fonts, theme::current().dim_fg);
                }
            }
            // Hairline frame separates white pages from both themes.
            let frame_color = theme::current().rule;
            unsafe {
                for edge in [
                    RECT {
                        left: x - 1,
                        top: y - 1,
                        right: x + w + 1,
                        bottom: y,
                    },
                    RECT {
                        left: x - 1,
                        top: y + h,
                        right: x + w + 1,
                        bottom: y + h + 1,
                    },
                    RECT {
                        left: x - 1,
                        top: y,
                        right: x,
                        bottom: y + h,
                    },
                    RECT {
                        left: x + w,
                        top: y,
                        right: x + w + 1,
                        bottom: y + h,
                    },
                ] {
                    fill(device, &edge, frame_color);
                }
            }
            let mut highlights: Vec<([f32; 4], bool)> = Vec::new();
            if let Some(find) = self.find.as_ref() {
                for (match_index, hit) in find.pdf_matches.iter().enumerate() {
                    if hit.page == index {
                        let current = match_index == find.current;
                        for rect in &hit.rects {
                            highlights.push((*rect, current));
                        }
                    }
                }
            }
            let selection_rects = if index == active {
                match (self.pdf_text.as_ref(), self.pdf_content.as_ref()) {
                    (Some(text), Some(selection))
                        if selection.page == index && !selection.glyphs.is_empty() =>
                    {
                        selection
                            .glyphs
                            .iter()
                            .filter_map(|&glyph| text.glyphs.get(glyph).and_then(|g| g.rect))
                            .collect()
                    }
                    _ => Vec::new(),
                }
            } else {
                Vec::new()
            };
            unsafe {
                draw_pdf_overlays(
                    device,
                    area,
                    x,
                    y,
                    w,
                    h,
                    width,
                    height,
                    &selection_rects,
                    &highlights,
                );
            }
            if index == active {
                if let Some(selection) = self
                    .pdf_content
                    .as_ref()
                    .filter(|selection| selection.page == index && !selection.images.is_empty())
                {
                    for &image_index in &selection.images {
                        let overlay = doc.slots[index]
                            .data
                            .as_ref()
                            .and_then(|data| data.images.get(image_index))
                            .map(|image| ImageSelection {
                                anchor: (
                                    image.rect[0].round() as i32,
                                    image.rect[1].round() as i32,
                                ),
                                focus: (image.rect[2].round() as i32, image.rect[3].round() as i32),
                                dragging: false,
                            });
                        if overlay.is_some() {
                            unsafe {
                                draw_image_selection_overlay(
                                    device,
                                    area,
                                    x,
                                    y,
                                    w,
                                    h,
                                    width,
                                    height,
                                    overlay,
                                    self.dpi(),
                                );
                            }
                        }
                    }
                }
                if let Some(marquee) = self
                    .pdf_marquee
                    .as_ref()
                    .filter(|marquee| marquee.page == index && marquee.dragging)
                {
                    let data = doc.slots[index].data.as_ref();
                    if let (Some(data), Some(rect)) = (data, marquee.pixel_rect(width, height)) {
                        unsafe {
                            draw_pdf_marquee_overlay(
                                device,
                                area,
                                x,
                                y,
                                w,
                                h,
                                data.width,
                                data.height,
                                rect,
                                marquee.is_crossing(),
                                self.dpi(),
                            );
                        }
                    }
                }
            }
        }
        let bars = self.pdf_scroll_bars(*area);
        for bar in bars {
            unsafe {
                let palette = theme::current();
                fill_round_rect(device, &bar.track, scale(4, self.dpi()), palette.header_bg);
                fill_round_rect(device, &bar.thumb, scale(4, self.dpi()), palette.dim_fg);
            }
        }
        if saved != 0 {
            unsafe {
                let _ = RestoreDC(device, saved);
            }
        }
    }
    pub(crate) fn present(&mut self) {
        if self.hwnd.0.is_null() {
            return;
        }

        // Text is drawn by `paint`, so the only state it needs is the font set.
        self.ensure_fonts();
        self.text = None;
        self.rich = None;

        // Markdown is laid out here as well as in `paint`: the result is both
        // the window height (a three-line note should not open a screen-tall
        // window) and the cache the paint pass reuses.
        let mut measured: Option<RichLines> = None;
        if let Content::Text { body, style } = &self.content {
            if *style == TextStyle::Markdown {
                let dpi = self.dpi();
                // Must match `draw_markdown`: the content area minus its own
                // padding. A couple of pixels off and the paint pass throws the
                // measurement away and re-lays the text.
                let width = scale(880, dpi) - 2 * scale(16, dpi) - 2 * scale(TEXT_PADDING, dpi);
                unsafe {
                    let hdc = GetDC(Some(self.hwnd));
                    if !hdc.is_invalid() {
                        measured = Some(layout_markdown(hdc, body, width, dpi, &self.fonts));
                        let _ = ReleaseDC(Some(self.hwnd), hdc);
                    }
                }
            }
        }

        let visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        let (fit_w, fit_h) =
            if matches!(self.content, Content::Child) && is_audio_file(self.path.as_deref()) {
                audio_window_size(self.dpi())
            } else if matches!(self.content, Content::Loading) {
                loading_size(self.path.as_deref(), self.dpi())
            } else {
                fit_size(
                    &self.content,
                    self.dpi(),
                    measured.as_ref().map(|layout| layout.total),
                )
            };
        let (mut width, mut height) = (fit_w, fit_h);
        let (mut x, mut y) = centered(width, height);
        let mut opened_maximized = None;
        if visible && (self.detached || self.maximized_rect.is_some()) {
            // A pinned detached or title-bar-maximized window keeps wherever
            // the user put it; it must never refit or recenter when content
            // changes.
            let mut current = RECT::default();
            if unsafe { GetWindowRect(self.hwnd, &mut current) }.is_ok() {
                x = current.left;
                y = current.top;
                width = (current.right - current.left).max(1);
                height = (current.bottom - current.top).max(1);
            }
        } else if let Some(rect) = self.detached_rect {
            x = rect.left;
            y = rect.top;
            width = (rect.right - rect.left).max(1);
            height = (rect.bottom - rect.top).max(1);
        } else if !self.detached {
            match crate::config::window_mode() {
                crate::config::WindowMode::Adaptive => {}
                crate::config::WindowMode::Edge => {
                    // Nothing to preview: enlarging an explanation message to
                    // the screen edge adds no content, so keep the adaptive
                    // size just like adaptive mode does.
                    if !matches!(self.content, Content::Message(_)) {
                        let (ex, ey, ew, eh) = edge_placement(fit_w, fit_h);
                        x = ex;
                        y = ey;
                        width = ew;
                        height = eh;
                    }
                }
                crate::config::WindowMode::Maximized if !self.maximize_restored => {
                    let (wx, wy, ww, wh) = work_area();
                    opened_maximized = Some(RECT {
                        left: x,
                        top: y,
                        right: x + fit_w,
                        bottom: y + fit_h,
                    });
                    x = wx;
                    y = wy;
                    width = ww.max(1);
                    height = wh.max(1);
                }
                crate::config::WindowMode::Maximized => {
                    // The user double-clicked out of maximize; keep the
                    // adaptive size for this preview session.
                }
            }
        }
        if let Some(saved) = opened_maximized {
            self.maximized_rect = Some(saved);
            self.maximized_by_setting = true;
        } else if self.maximized_by_setting && !self.detached && !self.maximize_restored {
            // The image/document may finish decoding after the first present,
            // changing the adaptive size. Keep the restore target in step so
            // double-clicking out of a setting-opened maximized window lands on
            // the real adaptive size rather than the pre-load placeholder.
            let (ax, ay) = centered(fit_w, fit_h);
            self.maximized_rect = Some(RECT {
                left: ax,
                top: ay,
                right: ax + fit_w,
                bottom: ay + fit_h,
            });
        }

        self.rich = measured;

        unsafe {
            if visible {
                // Resize in place without touching z-order, visibility or
                // activation: the same HWND simply becomes the new size and
                // repaints once, so switching files never flashes.
                let mut current = RECT::default();
                let moved = GetWindowRect(self.hwnd, &mut current).is_err()
                    || current.left != x
                    || current.top != y
                    || current.right - current.left != width
                    || current.bottom - current.top != height;
                if moved {
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        x,
                        y,
                        width,
                        height,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            } else if self.detached && matches!(self.content, Content::Loading) {
                // Still loading: stay invisible behind the resident window that
                // is handing this preview over, already sized to its rectangle.
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    x,
                    y,
                    width,
                    height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            } else {
                // Fast previews finish measuring before the loading notice is
                // due. Keep the window hidden until then so it opens straight
                // at its final size instead of flashing a placeholder box and
                // resizing a frame later. Slow previews reveal the loading
                // window when the notice timer fires.
                let waiting_for_size = matches!(self.content, Content::Loading)
                    && self
                        .loading_since
                        .is_some_and(|at| at.elapsed() < LOADING_NOTICE_DELAY);
                if waiting_for_size {
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        x,
                        y,
                        width,
                        height,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                } else {
                    let after = if self.topmost { HWND_TOPMOST } else { HWND_TOP };
                    // A background process cannot raise an inactive window above
                    // the current foreground window with HWND_TOP on its own.
                    // Temporarily join the foreground window's input queue so the
                    // SetWindowPos below actually lands in front while the
                    // foreground (Explorer) keeps keyboard focus and its selected
                    // icon stays active.
                    let foreground = GetForegroundWindow();
                    let current = GetCurrentThreadId();
                    let other = if foreground.0.is_null() {
                        0
                    } else {
                        GetWindowThreadProcessId(foreground, None)
                    };
                    let attached = other != 0
                        && other != current
                        && AttachThreadInput(current, other, true).as_bool();
                    let _ = SetWindowPos(self.hwnd, None, x, y, width, height, SWP_NOACTIVATE);
                    let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(after),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                    if attached {
                        let _ = AttachThreadInput(current, other, false);
                    }
                    let _ = InvalidateRect(Some(self.hwnd), None, true);
                }
            }
        }

        // A plugin child window covers the content area: make sure the
        // container sits right there and is visible before the child shows.
        layout_container(self.hwnd);
        if self.find.is_some() {
            self.place_find_edit();
        }
        if matches!(self.content, Content::Child)
            && (self.child.is_some() || self.office_host.is_some())
        {
            unsafe {
                let container = container();
                if !container.0.is_null() {
                    let _ = ShowWindow(container, SW_SHOW);
                    if let Some(child) = self.child {
                        let _ = ShowWindow(HWND(child as *mut c_void), SW_SHOW);
                    }
                    let _ = InvalidateRect(Some(container), None, true);
                }
            }
        }
        if self.office_host.is_some() {
            // Raise the input shield above the previewer's child window: this
            // runs after the container is shown, when that child exists.
            show_office_shield();
        } else {
            hide_office_shield();
        }
        if let Some(host) = self.office_host {
            crate::office_host::resize(host);
        }
        // A detached window takes focus only after MSG_RENDERED has painted its
        // first complete frame; activating here would let DWM briefly present
        // the still-unpainted surface (a gray ring / flash around the window).
    }

    pub(crate) fn dpi(&self) -> u32 {
        unsafe { GetDpiForWindow(self.hwnd) }.max(96)
    }

    /// Creates (or recreates, after a DPI change) the three faces the layout needs.
    pub(crate) fn ensure_fonts(&mut self) {
        let dpi = self.dpi();
        if self.fonts.dpi == dpi && !self.fonts.body.0.is_null() {
            return;
        }

        unsafe {
            for font in [self.fonts.title, self.fonts.body, self.fonts.mono] {
                if !font.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(font.0));
                }
            }
        }

        let make = |px: i32, weight: i32, face: PCWSTR| unsafe {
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
                face,
            )
        };

        self.fonts = Fonts {
            dpi,
            title: make(16, 600, w!("Microsoft YaHei UI")),
            body: make(13, 400, w!("Microsoft YaHei UI")),
            bold: make(13, 700, w!("Microsoft YaHei UI")),
            mono: make(13, 400, w!("Cascadia Mono")),
            grid: make(13, 400, w!("NSimSun")),
            h1: make(21, 700, w!("Microsoft YaHei UI")),
            h2: make(17, 700, w!("Microsoft YaHei UI")),
            h3: make(15, 700, w!("Microsoft YaHei UI")),
        };

        if self.fonts.body.0.is_null() {
            self.fonts.body = unsafe { HFONT(GetStockObject(DEFAULT_GUI_FONT).0) };
        }
        if self.fonts.title.0.is_null() {
            self.fonts.title = self.fonts.body;
        }
        if self.fonts.bold.0.is_null() {
            self.fonts.bold = self.fonts.body;
        }
        if self.fonts.mono.0.is_null() {
            self.fonts.mono = make(13, 400, w!("Consolas"));
        }
        if self.fonts.grid.0.is_null() {
            self.fonts.grid = self.fonts.mono;
        }
        for font in [&mut self.fonts.h1, &mut self.fonts.h2, &mut self.fonts.h3] {
            if font.0.is_null() {
                *font = self.fonts.bold;
            }
        }
        TIP_FONT.with(|slot| slot.set(self.fonts.body));

        let edit = find_edit();
        if !edit.0.is_null() {
            unsafe {
                let _ = SendMessageW(
                    edit,
                    WM_SETFONT,
                    Some(WPARAM(self.fonts.body.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
        }
    }
}
