use super::*;

impl State {
    pub(crate) fn show_batch(&mut self, paths: Vec<PathBuf>, source: Option<isize>) {
        let Some(first) = paths.first().cloned() else {
            self.close_preview();
            return;
        };

        // Each newly opened preview starts from the user's settings again:
        // one-off theme, pin and topmost choices belong to the previous
        // preview session.
        self.reset_theme_override();
        self.pinned = false;
        self.awaiting_detach = false;
        self.set_topmost(false);
        self.clear_history();
        self.source = source;
        self.pending_source = None;
        self.batch = paths;
        self.batch_index = 0;
        let multi = self.batch.len() > 1;
        if source.is_some() {
            self.start_selection_timer();
        } else {
            self.stop_selection_timer();
        }
        self.begin(first);
        if multi {
            activate_preview(self.hwnd);
        }
    }

    pub(crate) fn start_selection_timer(&self) {
        if self.hwnd.0.is_null() {
            return;
        }
        unsafe {
            let _ = SetTimer(Some(self.hwnd), SELECTION_TIMER_ID, SELECTION_POLL_MS, None);
        }
    }

    pub(crate) fn stop_selection_timer(&self) {
        if self.hwnd.0.is_null() {
            return;
        }
        unsafe {
            let _ = KillTimer(Some(self.hwnd), SELECTION_TIMER_ID);
        }
    }

    /// Says which of the selection is on screen, when there is more than one.
    pub(crate) fn apply_batch_suffix(&mut self) {
        if self.batch.len() > 1 {
            self.meta = format!(
                "{} · {}/{}",
                self.meta,
                self.batch_index + 1,
                self.batch.len()
            );
        }
    }

    /// Starts a new generation: everything older is stale from this moment on.
    pub(crate) fn bump_generation(&mut self) -> u64 {
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::SeqCst);
        CURRENT_GENERATION.store(generation, Ordering::SeqCst);
        self.generation = generation;
        generation
    }

    pub(crate) fn begin(&mut self, path: PathBuf) {
        // Capture the folder thumbnails while `path`/`content` still describe
        // the old folder; after this point `path` already points at the new item.
        self.save_folder_thumbs();
        let selected_path = path;
        let path = resolve_shortcuts(selected_path.clone());
        // A file switch on an already visible preview keeps the old picture on
        // screen until the new render arrives: dropping to a loading frame and
        // resizing twice is what made the window blink and jump.
        let was_visible = !self.hwnd.0.is_null() && unsafe { IsWindowVisible(self.hwnd).as_bool() };

        self.bump_generation();
        if !was_visible || self.office_host.is_some() || self.child.is_some() {
            // Whatever plugin window was on screen belongs to the preview we
            // are leaving; tell the plugin to tear it down. A hosted Office
            // handler must be released before the new file starts too: it owns
            // the shared child container and blocks the Office worker's message
            // loop until its WM_CLOSE arrives, so waiting for the new render to
            // call `drop_child` deadlocks the switch.
            let _ = self.drop_child();
        }
        self.reset_find();

        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());

        // The window appears before the work starts: a preview that takes two
        // seconds to decode should still feel like it answered the key press.
        self.title = name;
        self.meta = describe(&path);
        self.apply_batch_suffix();
        self.loading_text = loading_message(&path);
        self.header_hover = None;
        self.hide_header_tooltip();
        self.header_actions.clear();
        self.loading_since = Some(Instant::now());
        self.selected_path = Some(selected_path);
        self.office_image_count = if is_workbook_path(&path) {
            crate::gallery::count_images(&path)
        } else {
            0
        };
        self.path = Some(path.clone());

        if was_visible {
            // Leaving a folder: do not leave the old grid (and a highlighted
            // cell) under the new title while the target loads. Blank the card
            // in place, keeping the window rect, until `apply_pending` swaps in
            // the real content.
            if matches!(self.content, Content::Folder { .. }) {
                // Keep the current rect but show the loading text instead of a
                // blank card; slow formats such as Word would otherwise look
                // empty for several seconds after leaving a folder preview.
                self.content = Content::Message(self.loading_text.clone());
                self.rows.clear();
                self.hover = None;
                self.folder_press = None;
                self.scroll = 0;
            }
            // Old content, text layout and pan/zoom stay untouched until
            // `apply_pending` swaps in the new result in one repaint.
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        } else {
            self.content = Content::Loading;
            self.image_detail = None;
            self.text = None;
            self.rich = None;
            self.rows.clear();
            self.hover = None;
            self.folder_thumbs.clear();
            self.scroll = 0;
            self.zoom = None;
            self.pan = (0, 0);
            self.dragging = None;
            self.right_press = None;
            self.image_selection = None;
            self.selection = None;
            self.pdf = None;
            self.pdf_doc = None;
            self.pdf_scroll_drag = None;
            self.pdf_source = None;
            self.pdf_text = None;
            self.pdf_content = None;
            self.pdf_marquee = None;
            self.archive_parts.clear();
            self.present();
        }
        unsafe {
            let _ = SetTimer(
                Some(self.hwnd),
                LOADING_TIMER_ID,
                LOADING_NOTICE_DELAY.as_millis() as u32,
                None,
            );
            let _ = SetTimer(Some(self.hwnd), LOADING_ANIM_TIMER_ID, 90, None);
        }

        let generation = self.generation;
        // HWND is not `Send`; the raw value is, and the worker only posts to it.
        let window = self.hwnd.0 as isize;

        // The container has to be at its final size before the plugin runs so
        // the child window it creates is born with the right dimensions.
        let dpi = self.dpi();
        let (predicted_w, predicted_h) = if is_audio_file(Some(&path)) {
            audio_window_size(dpi)
        } else {
            fit_size(&Content::Child, dpi, None)
        };
        let area = content_area(
            &RECT {
                left: 0,
                top: 0,
                right: predicted_w,
                bottom: predicted_h,
            },
            dpi,
        );
        let dpi_scale = dpi as f32 / 96.0;
        let content_w = (area.right - area.left).max(0);
        let content_h = (area.bottom - area.top).max(0);
        let parent = container().0 as isize;
        if parent != 0 {
            unsafe {
                let _ = SetWindowPos(
                    container(),
                    None,
                    area.left,
                    area.top,
                    content_w,
                    content_h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }

        std::thread::spawn(move || {
            if !is_current(generation) {
                return;
            }
            if let Some((rendered, from_plugin)) =
                render_file(&path, parent, content_w, content_h, dpi_scale, generation)
            {
                deliver(generation, window, rendered, from_plugin);
            }
        });
    }

    pub(crate) fn apply_pending(&mut self) {
        let pending = PENDING
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();

        let Some((generation, rendered, from_plugin)) = pending else {
            return;
        };
        // A newer space press or arrow move has already superseded this result.
        if generation != self.generation {
            release_result(rendered);
            return;
        }

        let style = if from_plugin {
            TextStyle::Preformatted
        } else if is_markdown(self.path.as_deref()) {
            TextStyle::Markdown
        } else if let Some(language) = self.path.as_deref().and_then(highlight::language_for) {
            TextStyle::Code(language)
        } else {
            TextStyle::Prose
        };

        // Turning pages of the same PDF keeps the find bar, its matches, and
        // the query; any other result starts with a closed bar.
        let same_pdf = match &rendered {
            Rendered::Pdf { source, .. } => self.pdf_source.as_deref() == Some(source.as_path()),
            _ => false,
        };
        self.text = None;
        self.rich = None;
        self.rows.clear();
        self.hover = None;
        self.folder_thumbs.clear();
        self.folder_press = None;
        self.scroll = 0;
        self.zoom = None;
        self.pan = (0, 0);
        self.dragging = None;
        self.right_press = None;
        self.image_selection = None;
        self.selection = None;
        self.pdf = None;
        self.pdf_doc = None;
        self.pdf_scroll_drag = None;
        self.pdf_source = None;
        self.pdf_text = None;
        self.pdf_content = None;
        self.pdf_marquee = None;
        self.archive_parts.clear();
        self.image_detail = None;
        let _ = self.drop_child();
        if !same_pdf {
            self.reset_find();
        }

        self.content = match rendered {
            Rendered::Image {
                mut bgra,
                width,
                height,
                detail,
            } => {
                self.image_detail = detail;
                let transparent = prepare_transparency(&mut bgra);
                let alpha_bitmap = if transparent {
                    unsafe { create_alpha_bitmap(self.hwnd, &bgra, width, height) }
                } else {
                    None
                };
                // The DIB owns the premultiplied pixels once it is created, so
                // the CPU copy is no longer needed.
                if alpha_bitmap.is_some() {
                    bgra.clear();
                    bgra.shrink_to_fit();
                }
                Content::Image {
                    bgra,
                    alpha_bitmap,
                    transparent,
                    width,
                    height,
                }
            }
            Rendered::Pdf {
                bgra,
                width,
                height,
                page,
                pages,
                source,
                text,
                images,
                sizes,
            } => {
                self.pdf = Some((page, pages));
                self.pdf_source = Some(source.clone());
                self.pdf_text = Some(text.clone());
                let mut slots: Vec<PdfPageSlot> = sizes
                    .iter()
                    .map(|&(width, height)| PdfPageSlot {
                        width,
                        height,
                        ..Default::default()
                    })
                    .collect();
                if slots.len() < pages {
                    slots.resize_with(pages, PdfPageSlot::default);
                }
                if let Some(slot) = slots.get_mut(page) {
                    slot.width = width;
                    slot.height = height;
                    slot.data = Some(PdfPageRaster {
                        bgra,
                        width,
                        height,
                        text,
                        images,
                        scaled: None,
                    });
                }
                self.pdf_doc = Some(PdfDoc {
                    source,
                    slots,
                    active: page,
                });
                Content::Pdf
            }
            Rendered::Text(body) => Content::Text { body, style },
            Rendered::Hwnd { hwnd } => {
                self.child = Some(hwnd);
                Content::Child
            }
            Rendered::OfficeHost { host } => {
                self.office_host = Some(host);
                Content::Child
            }
            Rendered::Folder {
                entries,
                total,
                folders,
                files,
                bytes,
                stats_complete,
            } => {
                self.folder_thumbs = vec![None; entries.len()];
                if let Some(folder) = self.path.clone() {
                    // Reuse thumbnails decoded the last time this folder was
                    // shown so returning from a file does not flash placeholders.
                    if let Some(mut cached) = self.folder_thumb_cache.remove(&folder) {
                        for (index, entry) in entries.iter().enumerate() {
                            if let Some(thumb) = cached.remove(&entry.name) {
                                self.folder_thumbs[index] = Some(thumb);
                            }
                        }
                    }
                    let requests: Vec<(usize, String, bool)> = entries
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| {
                            self.folder_thumbs.get(*index).is_none_or(Option::is_none)
                        })
                        .take(FOLDER_THUMB_MAX)
                        .map(|(index, entry)| (index, entry.name.clone(), entry.is_dir))
                        .collect();
                    if !requests.is_empty() {
                        spawn_folder_thumbnail_worker(
                            folder,
                            self.generation,
                            self.hwnd.0 as isize,
                            requests,
                        );
                    }
                }
                Content::Folder {
                    entries,
                    total,
                    folders,
                    files,
                    bytes,
                    stats_complete,
                }
            }
            Rendered::Archive {
                entries,
                total,
                bytes,
            } => Content::Archive {
                entries,
                total,
                bytes,
            },
            Rendered::PluginPackage(summary) => Content::PluginPackage {
                summary,
                status: None,
            },
            Rendered::Message(message) => Content::Message(message),
        };
        self.loading_since = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), LOADING_TIMER_ID);
            let _ = KillTimer(Some(self.hwnd), LOADING_ANIM_TIMER_ID);
        }
        if self.pdf.is_some() {
            self.ensure_pdf_pages();
        }

        // A folder only knows its item count once it has been read.
        if let Some(path) = self.path.clone() {
            self.meta = describe(&path);
            self.apply_batch_suffix();
        }

        // An image says how it is being shown: fit, or a zoom percentage.
        if matches!(self.content, Content::Image { .. } | Content::Pdf) {
            self.meta = self.image_meta();
            if self.batch.len() > 1 {
                self.apply_batch_suffix();
            }
        }

        self.present();
    }

    /// Tells the plugin that owned the child window on screen to tear it
    /// down, and hides the container it lived in.
    pub(crate) fn drop_child(&mut self) -> Option<std::sync::mpsc::Receiver<()>> {
        hide_office_shield();
        let office = self.office_host.take().and_then(crate::office_host::close);
        if let Some(hwnd) = self.child.take() {
            crate::host::release_window(hwnd);
        }
        hide_container();
        office
    }

    /// Installs the `.peekrs` package currently on screen after the user
    /// confirms with Enter or the install button. Runs on the UI thread; the
    /// package is small and unpacking takes a fraction of a second.
    pub(crate) fn install_package(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let already = matches!(
            &self.content,
            Content::PluginPackage { summary, .. } if summary.installed
        );
        if already {
            return;
        }
        let outcome = crate::plugin_package::install(&path);
        let mut popup: Option<String> = None;
        let (summary, result) = match outcome {
            Ok((summary, dll)) => {
                crate::plugin_updates::cancel_pending_uninstall(&summary.manifest.id);
                let directory = dll
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| crate::plugin_package::package_dir(&summary.manifest.id));
                let loaded = load_installed_plugin(&directory);
                let name = summary.manifest.name.clone();
                let extensions = summary.extensions_text();
                let message = match loaded {
                    Ok(0) => {
                        popup = Some(format!(
                            "插件「{name}」已安装成功。\n\n请重启 peekrs 使插件生效。"
                        ));
                        format!(
                            "已安装到 {}。文件已就位，重启 peekrs 后生效。",
                            directory.display()
                        )
                    }
                    Ok(_) => {
                        popup = Some(format!(
                            "插件「{name}」已安装成功，并已立即加载生效。\n\n现在按空格即可预览：{extensions}"
                        ));
                        format!("已安装并立即生效：{extensions}。现在按空格即可预览对应文件。")
                    }
                    Err(error) => format!(
                        "文件已安装到 {}，但本次运行未能加载：{error}。重启 peekrs 后再试。",
                        directory.display()
                    ),
                };
                (summary, Ok(message))
            }
            Err(error) => {
                let summary = match &self.content {
                    Content::PluginPackage { summary, .. } => summary.clone(),
                    _ => return,
                };
                (summary, Err(error))
            }
        };
        crate::log::write(&format!(
            "插件包安装 {path:?}：{}",
            match &result {
                Ok(message) => message.clone(),
                Err(error) => format!("失败：{error}"),
            }
        ));
        self.content = Content::PluginPackage {
            summary,
            status: Some(result),
        };
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
        if let Some(text) = popup {
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            unsafe {
                MessageBoxW(
                    Some(self.hwnd),
                    PCWSTR(wide.as_ptr()),
                    w!("peekrs"),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
        }
    }
}
