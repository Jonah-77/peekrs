use super::*;

impl State {
    /// Opens (or refocuses) the find bar. Only text previews have something to
    /// search, so anything else ignores Ctrl+F.
    pub(crate) fn open_find(&mut self) {
        if !(matches!(self.content, Content::Text { .. }) || self.pdf.is_some())
            || self.hwnd.0.is_null()
        {
            return;
        }
        let edit = find_edit();
        if edit.0.is_null() {
            return;
        }

        let opening = self.find.is_none();
        if opening {
            self.find = Some(FindState::default());
            unsafe {
                let _ = SetWindowTextW(edit, w!(""));
            }
        }

        self.place_find_edit();
        unsafe {
            let _ = ShowWindow(edit, SW_SHOW);
            // Select what was already typed so Ctrl+F again replaces the query.
            if !opening {
                let _ = SendMessageW(edit, 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1)));
            }
            let _ = SetFocus(Some(edit));
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// Closes the find bar and returns keyboard focus to the preview window.
    pub(crate) fn close_find(&mut self) {
        if self.find.take().is_none() {
            return;
        }
        NEXT_FIND_GENERATION.fetch_add(1, Ordering::SeqCst);
        let edit = find_edit();
        if !edit.0.is_null() {
            unsafe {
                let _ = ShowWindow(edit, SW_HIDE);
            }
        }
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = SetFocus(Some(self.hwnd));
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Drops the find bar without touching focus (used when the preview is
    /// closing or switching to another file).
    pub(crate) fn reset_find(&mut self) {
        NEXT_FIND_GENERATION.fetch_add(1, Ordering::SeqCst);
        self.find = None;
        let edit = find_edit();
        if !edit.0.is_null() {
            unsafe {
                let _ = ShowWindow(edit, SW_HIDE);
            }
        }
    }

    pub(crate) fn on_find_changed(&mut self, text: String) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.query = text;
        find.current = 0;
        if self.pdf.is_some() {
            self.begin_pdf_find();
        } else {
            self.recompute_find();
            self.scroll_to_find();
        }
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Starts (or cancels, for an empty box) a full-document PDF search on a
    /// worker thread. The result is posted back as `MSG_FIND_RESULT` so a long
    /// document never blocks the preview window.
    pub(crate) fn begin_pdf_find(&mut self) {
        let Some(source) = self.pdf_source.clone() else {
            return;
        };
        let query = match self.find.as_ref() {
            Some(find) => find.query.clone(),
            None => return,
        };
        let seq = NEXT_FIND_GENERATION.fetch_add(1, Ordering::SeqCst);
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.pdf_matches.clear();
        find.current = 0;
        find.pdf_seq = seq;
        let empty = query.trim().is_empty();
        find.pdf_searching = !empty;
        if empty {
            return;
        }

        let window = self.hwnd.0 as isize;
        std::thread::spawn(move || {
            let result = crate::pdf::search_document(&source, &query);
            if let Ok(mut slot) = PENDING_FIND.lock() {
                *slot = Some((seq, result));
            }
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(window as *mut c_void)),
                    MSG_FIND_RESULT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
    }

    pub(crate) fn on_pdf_find_result(&mut self) {
        let pending = PENDING_FIND.lock().ok().and_then(|mut slot| slot.take());
        let Some((seq, result)) = pending else {
            return;
        };
        let Some(find) = self.find.as_mut() else {
            return;
        };
        if find.pdf_seq != seq || self.pdf.is_none() {
            return;
        }
        match result {
            Ok(matches) => find.pdf_matches = matches,
            Err(message) => {
                crate::log::write(&format!("PDF 查找失败：{message}"));
                find.pdf_matches.clear();
            }
        }
        find.pdf_searching = false;
        find.current = 0;
        self.jump_to_current_pdf_match();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Turns to the page holding the current PDF hit when it is not the page
    /// already on screen.
    pub(crate) fn jump_to_current_pdf_match(&mut self) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        let Some(hit) = find.pdf_matches.get(find.current) else {
            return;
        };
        let target = hit.page;
        if self.pdf.map(|(page, _)| page) != Some(target) {
            self.goto_pdf_page_to(target);
        }
    }

    /// Rebuilds `matches` from the laid-out lines. Runs whenever the query
    /// changes; layout caches hold wrapped visual lines, which is exactly the
    /// coordinate space matches and highlights use.
    pub(crate) fn recompute_find(&mut self) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        let query: Vec<char> = find.query.chars().flat_map(char::to_lowercase).collect();
        let mut matches = Vec::new();
        if !query.is_empty() {
            if let Some(layout) = self.rich.as_ref() {
                for (index, line) in layout.lines.iter().enumerate() {
                    let text = if matches!(line.kind, markdown::Kind::Table { .. }) {
                        line.spans
                            .iter()
                            .map(|(_, text)| text.as_str())
                            .collect::<Vec<_>>()
                            .join("  ")
                    } else {
                        line.spans.iter().map(|(_, text)| text.as_str()).collect()
                    };
                    collect_matches(&text, &query, index, &mut matches);
                }
            }
            if let Some(layout) = self.text.as_ref() {
                for (index, line) in layout.lines.iter().enumerate() {
                    collect_matches(&line.text, &query, index, &mut matches);
                }
            }
        }

        if let Some(find) = self.find.as_mut() {
            find.matches = matches;
            if find.current >= find.matches.len() {
                find.current = 0;
            }
        }
    }

    /// Scrolls so the current match sits comfortably inside the visible area.
    pub(crate) fn scroll_to_find(&mut self) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        if find.matches.is_empty() {
            return;
        }
        let line_index = find.matches[find.current.min(find.matches.len() - 1)].line;

        let (line_top, line_height, total) = if let Some(layout) = self.rich.as_ref() {
            let mut top = 0i32;
            let mut found = None;
            for (index, line) in layout.lines.iter().enumerate() {
                let start = top + line.pad;
                if index == line_index {
                    found = Some((start, line.height));
                    break;
                }
                top = start + line.height;
            }
            let Some((start, height)) = found else {
                return;
            };
            (start, height, layout.total)
        } else if let Some(layout) = self.text.as_ref() {
            (
                line_index as i32 * layout.line_height,
                layout.line_height,
                layout.lines.len() as i32 * layout.line_height,
            )
        } else {
            return;
        };

        let dpi = self.dpi();
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let area = content_area(&client, dpi);
        let viewport = ((area.bottom - area.top) - scale(TEXT_PADDING, dpi) * 2).max(1);

        let bottom = self.scroll + viewport;
        if line_top < self.scroll || line_top + line_height > bottom {
            self.scroll = line_top - (viewport - line_height) / 2;
        }
        self.scroll = self.scroll.clamp(0, (total - viewport).max(0));
    }

    pub(crate) fn step_find(&mut self, delta: i32) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        if self.pdf.is_some() {
            let count = find.pdf_matches.len();
            if count == 0 {
                return;
            }
            let next = (find.current as i32 + delta).rem_euclid(count as i32) as usize;
            find.current = next;
            self.jump_to_current_pdf_match();
            if !self.hwnd.0.is_null() {
                unsafe {
                    let _ = InvalidateRect(Some(self.hwnd), None, false);
                }
            }
            return;
        }
        let count = find.matches.len();
        if count == 0 {
            return;
        }
        let next = (find.current as i32 + delta).rem_euclid(count as i32) as usize;
        find.current = next;
        self.scroll_to_find();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Puts the find box inside the bar drawn at the bottom of the content area.
    pub(crate) fn place_find_edit(&mut self) {
        let edit = find_edit();
        if edit.0.is_null() || self.hwnd.0.is_null() {
            return;
        }
        let dpi = self.dpi();
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let area = content_area(&client, dpi);
        let bar = find_bar_rect(&area, dpi);
        let height = scale(26, dpi);
        let left = bar.left + scale(64, dpi);
        let right = bar.right - scale(78, dpi);
        unsafe {
            let _ = SetWindowPos(
                edit,
                None,
                left,
                bar.top + ((bar.bottom - bar.top) - height) / 2,
                (right - left).max(scale(60, dpi)),
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    pub(crate) fn scroll_metrics(&self) -> Option<(i32, i32)> {
        if self.pdf_doc.is_some() {
            let area = self.image_view_area();
            let zoom = self.pdf_scale_for(area);
            let total = self.pdf_total_height_in(area, zoom);
            return Some((scale(72, self.dpi()).max(1), total));
        }
        if let Some(layout) = self.rich.as_ref() {
            let step = layout.total.max(1) / (layout.lines.len() as i32).max(1);
            return Some((step.max(1), layout.total));
        }

        self.text.as_ref().map(|layout| {
            (
                layout.line_height,
                layout.lines.len() as i32 * layout.line_height,
            )
        })
    }

    /// Arrow, page and home/end handling for the text preview.
    pub(crate) fn scroll_by_key(&mut self, key: u16) {
        let Some((line_height, total)) = self.scroll_metrics() else {
            return;
        };

        let dpi = self.dpi();
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let area = content_area(&client, dpi);
        let viewport = ((area.bottom - area.top) - scale(TEXT_PADDING, dpi) * 2).max(1);
        let page = (viewport - line_height).max(line_height);

        match key {
            key if key == VK_UP.0 => self.scroll -= line_height,
            key if key == VK_DOWN.0 => self.scroll += line_height,
            key if key == VK_PRIOR.0 => self.scroll -= page,
            key if key == VK_NEXT.0 => self.scroll += page,
            key if key == VK_HOME.0 => self.scroll = 0,
            key if key == VK_END.0 => self.scroll = (total - viewport).max(0),
            _ => {}
        }

        self.scroll = self.scroll.clamp(0, (total - viewport).max(0));
        if self.pdf_doc.is_some() {
            self.sync_pdf_active();
            self.ensure_pdf_pages();
            self.meta = self.image_meta();
        }
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
}
