use super::*;

impl State {
    /// Opens the file (or folder) on screen with whatever Windows uses for it.
    /// A preview with nothing behind it is left alone.
    pub(crate) fn open_default(&mut self) {
        if matches!(
            &self.content,
            Content::PluginPackage { summary, .. } if !summary.installed
        ) {
            self.install_package();
            return;
        }
        let Some(path) = self.path.clone() else {
            crate::log::write("点击打开：当前没有可打开的文件路径");
            return;
        };
        if !path.exists() {
            crate::log::write(&format!("点击打开：路径已不存在：{}", path.display()));
            return;
        }
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let result = unsafe {
            ShellExecuteW(
                Some(self.hwnd),
                w!("open"),
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if result.0 as isize > 32 {
            self.close_preview();
        } else {
            crate::log::write(&format!(
                "无法用默认程序打开：{}（ShellExecute 返回 {}）",
                path.display(),
                result.0 as isize
            ));
        }
    }

    pub(crate) fn header_action_at(&self, x: i32, y: i32) -> Option<HeaderAction> {
        self.header_actions.iter().rev().find_map(|(action, rect)| {
            (x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom)
                .then_some(*action)
        })
    }

    pub(crate) fn run_header_action(&mut self, action: HeaderAction) {
        match action {
            HeaderAction::Back => self.go_back(),
            HeaderAction::Open => self.open_default(),
            HeaderAction::ThemeToggle => self.toggle_theme(),
            HeaderAction::Pin => self.toggle_pin(),
            HeaderAction::TopMost => self.toggle_topmost(),
        }
    }

    /// The floating title card can be dragged to move the borderless window.
    pub(crate) fn header_drag_at(&self, x: i32, y: i32) -> bool {
        if self.header_action_at(x, y).is_some() {
            return false;
        }
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96);
        x >= 0 && x < client.right && y >= 0 && y < header_height(dpi)
    }

    pub(crate) fn is_pinned(&self) -> bool {
        crate::config::keep_open() || self.pinned || self.topmost
    }

    /// Right-click on the title bar: copy path/name/folder or reveal the file.
    pub(crate) fn show_header_menu(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_PATH, w!("复制完整路径"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_NAME, w!("复制文件名"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_FOLDER, w!("复制所在文件夹路径"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                MENU_OPEN_LOCATION,
                w!("在资源管理器中显示"),
            );
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let _ = SetForegroundWindow(self.hwnd);
            let command = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
                cursor.x,
                cursor.y,
                Some(0),
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            self.apply_path_command(command.0 as usize, &path);
        }
    }

    pub(crate) fn apply_path_command(&self, command: usize, path: &Path) {
        match command {
            MENU_COPY_PATH => {
                copy_to_clipboard(self.hwnd, &path.display().to_string());
            }
            MENU_COPY_NAME => {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| self.title.clone());
                copy_to_clipboard(self.hwnd, &name);
            }
            MENU_COPY_FOLDER => {
                if let Some(parent) = path.parent() {
                    copy_to_clipboard(self.hwnd, &parent.display().to_string());
                }
            }
            MENU_OPEN_LOCATION => {
                let argument = format!("/select,\"{}\"", path.display());
                let wide: Vec<u16> = argument.encode_utf16().chain(std::iter::once(0)).collect();
                unsafe {
                    let _ = ShellExecuteW(
                        Some(self.hwnd),
                        w!("open"),
                        w!("explorer.exe"),
                        PCWSTR(wide.as_ptr()),
                        PCWSTR::null(),
                        SW_SHOWNORMAL,
                    );
                }
            }
            _ => {}
        }
    }

    /// Opens the lazy thumbnail gallery for pictures embedded in the workbook.
    pub(crate) fn open_office_gallery(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if !crate::gallery::open(self.hwnd, &path) {
            crate::log::write("内嵌图片：这个工作簿里没有可提取的图片");
        }
    }

    /// Right-click inside an Office preview: peekrs's own menu. Excel's native
    /// preview context menu is unreliable (and cannot be reliably detected as
    /// open), so the menu offers the useful subset directly and leaves Office's
    /// content untouched underneath.
    pub(crate) fn show_office_menu(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let has_images = self.office_image_count > 0;
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let _ = AppendMenuW(menu, MF_STRING, MENU_OFFICE_COPY, w!("复制\tCtrl+C"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_OFFICE_SELECT_ALL, w!("全选\tCtrl+A"));
            if has_images {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(menu, MF_STRING, MENU_OFFICE_IMAGES, w!("内嵌图片提取"));
            }
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_PATH, w!("复制完整路径"));
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                MENU_OPEN_LOCATION,
                w!("在资源管理器中显示"),
            );
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let _ = SetForegroundWindow(self.hwnd);
            let command = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
                cursor.x,
                cursor.y,
                Some(0),
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            match command.0 as usize {
                MENU_OFFICE_COPY => self.send_office_shortcut(VK_C),
                MENU_OFFICE_SELECT_ALL => self.send_office_shortcut(VK_A),
                MENU_OFFICE_IMAGES => {
                    let _ = PostMessageW(Some(self.hwnd), MSG_OFFICE_GALLERY, WPARAM(0), LPARAM(0));
                }
                MENU_COPY_PATH | MENU_OPEN_LOCATION => {
                    self.apply_path_command(command.0 as usize, &path)
                }
                _ => {}
            }
        }
    }

    /// Focuses the Office preview child that was right-clicked and sends a
    /// Ctrl+<key> chord to it, so Copy / Select All reach Excel even though
    /// peekrs owns the foreground window and the shield.
    pub(crate) fn send_office_shortcut(&self, key: VIRTUAL_KEY) {
        unsafe {
            let target = HWND(OFFICE_MENU_TARGET.load(Ordering::SeqCst) as *mut core::ffi::c_void);
            if target.0.is_null() || !IsWindow(Some(target)).as_bool() {
                crate::log::write("Office 右键：找不到预览子窗口，无法发送快捷键");
                return;
            }
            let _ = SetForegroundWindow(self.hwnd);
            let current = GetCurrentThreadId();
            let other = GetWindowThreadProcessId(target, None);
            let attached =
                other != 0 && other != current && AttachThreadInput(current, other, true).as_bool();
            let _ = SetFocus(Some(target));
            let key_input = |vk: VIRTUAL_KEY, up: bool| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: 0,
                        dwFlags: if up {
                            KEYEVENTF_KEYUP
                        } else {
                            KEYBD_EVENT_FLAGS(0)
                        },
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            let inputs = [
                key_input(VK_CONTROL, false),
                key_input(key, false),
                key_input(key, true),
                key_input(VK_CONTROL, true),
            ];
            let sent = SendInput(&inputs, size_of::<INPUT>() as i32);
            if attached {
                let _ = AttachThreadInput(current, other, false);
            }
            crate::log::write(&format!(
                "Office 右键：向预览子窗口发送 Ctrl+{}（SendInput={}）",
                if key == VK_C { "C" } else { "A" },
                sent
            ));
        }
    }

    /// Right-click inside the previewed content: copy the selected text or
    /// image, select all, or fall back to the path menu when the content has
    /// nothing selectable.
    pub(crate) fn show_content_menu(&mut self) {
        if matches!(self.content, Content::Folder { .. }) {
            self.show_header_menu();
            return;
        }
        let is_text = matches!(self.content, Content::Text { .. });
        let is_pdf = matches!(self.content, Content::Pdf);
        let is_image = matches!(self.content, Content::Image { .. });
        if !is_text && !is_pdf && !is_image {
            self.show_header_menu();
            return;
        }

        let pdf_selection = if is_pdf {
            self.pdf_content
                .as_ref()
                .filter(|selection| !selection.is_empty())
        } else {
            None
        };
        let has_text_selection = if is_pdf {
            pdf_selection.is_some()
        } else {
            self.selection
                .is_some_and(|selection| !selection.is_empty())
        };
        let has_pdf_page = is_pdf
            && self
                .pdf_doc
                .as_ref()
                .and_then(|doc| doc.slots.get(doc.active))
                .is_some_and(|slot| slot.data.is_some());
        let image_has_selection = is_image
            && self
                .image_selection
                .is_some_and(|selection| !selection.is_empty());
        let path = self.path.clone();

        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            if is_text || is_pdf {
                let flags = if has_text_selection {
                    MF_STRING
                } else {
                    MF_STRING | MF_GRAYED
                };
                let _ = AppendMenuW(menu, flags, MENU_COPY_CONTENT, w!("复制"));
                if let Some(selection) = pdf_selection {
                    if !selection.glyphs.is_empty() && !selection.images.is_empty() {
                        let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_PDF_TEXT, w!("仅复制文字"));
                        let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_IMAGE, w!("仅复制图片"));
                    }
                    if selection.marquee_rect.is_some() {
                        let _ = AppendMenuW(
                            menu,
                            MF_STRING,
                            MENU_COPY_PDF_REGION,
                            w!("复制选区为图片"),
                        );
                    }
                }
                let can_select = if is_pdf {
                    self.pdf_text
                        .as_ref()
                        .is_some_and(|text| !text.glyphs.is_empty())
                } else {
                    true
                };
                let flags = if can_select {
                    MF_STRING
                } else {
                    MF_STRING | MF_GRAYED
                };
                let _ = AppendMenuW(menu, flags, MENU_SELECT_ALL_CONTENT, w!("全选"));
            }
            if has_pdf_page {
                let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_PDF_PAGE, w!("复制当前页为图片"));
            }
            if is_image {
                let label = if image_has_selection {
                    w!("复制选区")
                } else {
                    w!("复制图片")
                };
                let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_IMAGE, label);
                let _ = AppendMenuW(menu, MF_STRING, MENU_SELECT_ALL_CONTENT, w!("全选"));
            }
            if path.is_some() {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_PATH, w!("复制完整路径"));
                let _ = AppendMenuW(
                    menu,
                    MF_STRING,
                    MENU_OPEN_LOCATION,
                    w!("在资源管理器中显示"),
                );
            }
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let _ = SetForegroundWindow(self.hwnd);
            let command = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
                cursor.x,
                cursor.y,
                Some(0),
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            match command.0 as usize {
                MENU_COPY_CONTENT => self.copy_selection(),
                MENU_SELECT_ALL_CONTENT => {
                    self.select_all();
                    let _ = InvalidateRect(Some(self.hwnd), None, false);
                }
                MENU_COPY_IMAGE => {
                    if is_pdf {
                        if let Some(selection) = self.pdf_content.clone() {
                            self.copy_pdf_selected_images(&selection);
                        }
                    } else {
                        self.copy_image_selection();
                    }
                }
                MENU_COPY_PDF_TEXT => {
                    if let Some(selection) = self.pdf_content.clone() {
                        self.copy_pdf_selected_text(&selection);
                    }
                }
                MENU_COPY_PDF_REGION => {
                    self.copy_pdf_region_as_image();
                }
                MENU_COPY_PDF_PAGE => self.copy_pdf_page_image(),
                other => {
                    if let Some(path) = path.as_deref() {
                        self.apply_path_command(other, path);
                    }
                }
            }
        }
    }

    pub(crate) fn header_tip_at(&self, x: i32, y: i32) -> Option<HeaderTip> {
        if self.header_action_at(x, y).is_some() {
            return None;
        }
        if point_in_rect(&self.header_title_rect, x, y) {
            Some(HeaderTip::Title)
        } else if !self.meta.is_empty() && point_in_rect(&self.header_meta_rect, x, y) {
            Some(HeaderTip::Meta)
        } else {
            None
        }
    }

    pub(crate) fn hide_header_tooltip(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TOOLTIP_TIMER_ID);
            }
        }
        if !self.header_tooltip.0.is_null() {
            unsafe {
                let _ = ShowWindow(self.header_tooltip, SW_HIDE);
            }
        }
        self.header_tip_shown = None;
        self.header_tip_region = None;
    }

    pub(crate) fn set_header_tip_region(&mut self, next: Option<HeaderTip>) {
        if self.header_tip_region == next {
            return;
        }
        self.hide_header_tooltip();
        self.header_tip_region = next;
        if next.is_some() && !self.hwnd.0.is_null() {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TOOLTIP_TIMER_ID, TOOLTIP_DELAY_MS, None);
            }
        }
    }

    pub(crate) fn show_header_tooltip(&mut self, region: HeaderTip) {
        let text = match region {
            HeaderTip::Title => self.title.clone(),
            HeaderTip::Meta => self.meta.clone(),
        };
        if text.is_empty() || self.header_tooltip.0.is_null() {
            return;
        }
        let display = wrap_tooltip_text(&text);
        TIP_TEXT.with(|slot| *slot.borrow_mut() = display.clone());
        unsafe {
            let dpi = GetDpiForWindow(self.hwnd).max(96);
            let pad_x = scale(10, dpi);
            let pad_y = scale(8, dpi);
            let max_text = scale(520, dpi);
            let device = GetDC(Some(self.header_tooltip));
            let font = TIP_FONT.with(|slot| slot.get());
            let old = SelectObject(device, HGDIOBJ(font.0));
            let mut units: Vec<u16> = display.encode_utf16().collect();
            let mut measured = RECT {
                left: 0,
                top: 0,
                right: max_text,
                bottom: 0,
            };
            DrawTextW(
                device,
                &mut units,
                &mut measured,
                DT_LEFT | DT_NOPREFIX | DT_WORDBREAK | DT_CALCRECT,
            );
            let _ = SelectObject(device, old);
            let _ = ReleaseDC(Some(self.header_tooltip), device);

            let width = (measured.right.max(1) + pad_x * 2).min(max_text + pad_x * 2);
            let height = (measured.bottom - measured.top).max(1) + pad_y * 2;

            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let (work_x, work_y, work_w, work_h) = work_area();
            let mut x = cursor.x + scale(14, dpi);
            let mut y = cursor.y + scale(22, dpi);
            if x + width > work_x + work_w {
                x = (work_x + work_w - width).max(work_x);
            }
            if y + height > work_y + work_h {
                y = (cursor.y - height - scale(12, dpi)).max(work_y);
            }
            x = x.clamp(work_x, (work_x + work_w - width).max(work_x));
            y = y.clamp(work_y, (work_y + work_h - height).max(work_y));

            let _ = SetWindowPos(
                self.header_tooltip,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let radius = scale(8, dpi);
            let clip = CreateRoundRectRgn(0, 0, width + 1, height + 1, radius * 2, radius * 2);
            if SetWindowRgn(self.header_tooltip, Some(clip), true) == 0 {
                let _ = DeleteObject(HGDIOBJ(clip.0));
            }
            let _ = ShowWindow(self.header_tooltip, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(Some(self.header_tooltip), None, false);
        }
        self.header_tip_shown = Some(region);
    }

    pub(crate) fn on_header_tooltip_timer(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TOOLTIP_TIMER_ID);
            }
        }
        let Some(region) = self.header_tip_region else {
            return;
        };
        if self.header_tip_shown == Some(region) {
            return;
        }
        self.show_header_tooltip(region);
    }

    /// Hands the background resident role (hook, tray, single-instance slot)
    /// to a fresh process and turns *this* visible window into the independent
    /// pinned preview. The window itself is never replaced, hidden or moved, so
    /// pinning has no handoff frame, border flash or freeze at all.
    pub(crate) fn promote_to_detached(&mut self, topmost: bool) -> bool {
        if self.detached || self.hwnd.0.is_null() {
            return false;
        }
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                crate::log::write(&format!("移交常驻角色失败（找不到程序路径）：{error}"));
                return false;
            }
        };
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut rect) }.is_err() {
            return false;
        }
        match std::process::Command::new(exe)
            .arg("--take-residency")
            .spawn()
        {
            Ok(child) => {
                // Keep the exact current rectangle so later content renders in
                // this pinned window never auto-fit or recenter it.
                self.detached_rect = Some(rect);
                self.detached = true;
                self.detached_activated = true;
                self.pinned = true;
                self.awaiting_detach = false;
                self.source = None;
                self.pending_source = None;
                self.stop_selection_timer();
                // Keep only the detached close-on-Esc/Space hook so plugin
                // child windows that take focus (e.g. the DXF/PLT canvas)
                // cannot swallow the keys that dismiss this window.
                crate::hook::switch_to_detached();
                crate::tray::remove(self.hwnd);
                crate::app::release_instance();
                crate::log::write(&format!(
                    "预览已转为独立固定窗口（原窗口原地保留），新常驻进程 pid={} 置顶={topmost}",
                    child.id()
                ));
                true
            }
            Err(error) => {
                crate::log::write(&format!("移交常驻角色失败：{error}"));
                false
            }
        }
    }

    pub(crate) fn toggle_pin(&mut self) {
        if self.pinned || self.topmost {
            if !self.hwnd.0.is_null() {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_MINIMIZE);
                }
            }
            crate::log::write("预览窗最小化");
            return;
        }
        // Pinning detaches this same window in place: no second window is
        // created, so there is nothing to flash during the transition.
        if !self.detached && self.promote_to_detached(false) {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
            return;
        }
        self.pinned = true;
        crate::log::write("预览窗固定：开（仅本次预览）");
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    pub(crate) fn toggle_theme(&mut self) {
        let target = if theme::is_dark() {
            Theme::Light
        } else {
            Theme::Dark
        };
        self.theme_override = Some(target);
        let _ = theme::apply(target);
        crate::log::write(&format!("预览窗临时外观：{}", target.as_str()));
        if self.hwnd.0.is_null() {
            return;
        }
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    pub(crate) fn reset_theme_override(&mut self) {
        if self.theme_override.take().is_some() {
            let _ = theme::apply(crate::config::current().theme);
        }
    }

    pub(crate) fn set_topmost(&mut self, on: bool) {
        self.topmost = on;
        if !self.hwnd.0.is_null() {
            unsafe {
                let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(after),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    pub(crate) fn toggle_topmost(&mut self) {
        let next = !self.topmost;
        if next && !self.detached && self.promote_to_detached(true) {
            self.set_topmost(true);
            crate::log::write("预览窗置顶：开（原地转为独立固定窗口）");
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
            return;
        }
        self.set_topmost(next);
        // 置顶的窗口一定固定：失焦不自动关闭。
        if next {
            self.pinned = true;
        }
        crate::log::write(&format!("预览窗置顶：{}", if next { "开" } else { "关" }));
    }

    pub(crate) fn copy_current_path(&mut self) {
        let Some(path) = self.path.as_deref() else {
            return;
        };
        copy_to_clipboard(self.hwnd, &path.display().to_string());
    }

    pub(crate) fn close_preview(&mut self) {
        self.reset_theme_override();
        self.pinned = false;
        self.awaiting_detach = false;
        self.set_topmost(false);
        self.hide_header_tooltip();
        self.maximized_rect = None;
        self.maximize_restored = false;
        self.maximized_by_setting = false;
        self.last_header_click = None;
        self.clear_history();
        if !self.hwnd.0.is_null() {
            unsafe {
                if GetCapture() == self.hwnd {
                    let _ = ReleaseCapture();
                }
                // If the user interacted with the preview, our window (or the
                // hosted Office child) took the foreground. Hand it back to
                // the file manager before hiding, otherwise Explorer's first
                // click on a desktop/Explorer icon may only activate it and
                // the following double-click gets eaten.
                let foreground = GetForegroundWindow();
                let ours = foreground == self.hwnd
                    || IsChild(self.hwnd, foreground).as_bool()
                    || (self.office_host.is_some() && foreground_is_hosted_office(foreground));
                if ours {
                    if let Some(source) = self.source {
                        let source = HWND(source as *mut c_void);
                        if IsWindow(Some(source)).as_bool() {
                            let _ = SetForegroundWindow(source);
                        }
                    }
                }
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        let office_cleanup = self.drop_child();
        self.reset_find();

        // Bitmaps and wrapped text are the only things here worth real memory;
        // drop them instead of keeping the last preview alive until the next
        // key press.
        self.content = Content::Empty;
        self.loading_since = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), LOADING_TIMER_ID);
            let _ = KillTimer(Some(self.hwnd), LOADING_ANIM_TIMER_ID);
        }
        self.text = None;
        self.rich = None;
        self.folder_thumbs.clear();
        self.folder_press = None;
        self.rows.clear();
        self.hover = None;
        self.header_actions.clear();
        self.header_hover = None;
        self.image_detail = None;
        self.stop_selection_timer();
        self.source = None;
        self.pending_source = None;
        self.loading_text = "正在生成预览…".to_string();
        PENDING_PDF_PAGES
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
        self.batch.clear();
        self.batch_index = 0;
        self.archive_parts.clear();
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
        self.last_click = None;
        self.scroll = 0;
        self.path = None;
        self.selected_path = None;
        self.bump_generation();
        self.activated_at = None;
        self.foreign_foreground = None;
        self.last_mouse_click = None;
        if self.detached {
            // Detached pinned previews have no tray or hook to return from:
            // closing the window ends the process. Give the Office host thread
            // a moment to run `Unload` while this thread keeps servicing sent
            // window messages, so WPS/Excel's preview server does not stay
            // alive holding the document after the window disappears.
            if let Some(done) = office_cleanup {
                wait_office_unload(done);
            }
            crate::word_pdf::shutdown();
            crate::office_host::shutdown();
            unsafe {
                PostQuitMessage(0);
            }
        }
    }

    pub(crate) fn clear_history(&mut self) {
        self.history_back.clear();
        self.history_forward.clear();
    }

    /// Saves the current folder's thumbnails before switching away so going
    /// back to the folder does not flash placeholders while they reload.
    pub(crate) fn save_folder_thumbs(&mut self) {
        let names: Vec<String> = match &self.content {
            Content::Folder { entries, .. } => {
                entries.iter().map(|entry| entry.name.clone()).collect()
            }
            _ => return,
        };
        let Some(path) = self.path.clone() else {
            return;
        };
        let mut map = HashMap::new();
        for (index, name) in names.into_iter().enumerate() {
            if let Some(slot) = self.folder_thumbs.get_mut(index) {
                if let Some(thumb) = slot.take() {
                    map.insert(name, thumb);
                }
            }
        }
        if !map.is_empty() {
            if self.folder_thumb_cache.len() >= 6 {
                self.folder_thumb_cache.clear();
            }
            self.folder_thumb_cache.insert(path, map);
        }
        self.folder_thumbs.clear();
    }

    /// Where the preview is pointed right now, for the back/forward stacks.
    pub(crate) fn current_location(&self) -> Option<HistoryEntry> {
        let path = self.path.clone()?;
        if matches!(self.content, Content::Archive { .. }) || !self.archive_parts.is_empty() {
            Some(HistoryEntry::Archive {
                path,
                parts: self.archive_parts.clone(),
            })
        } else {
            Some(HistoryEntry::Path(path))
        }
    }

    pub(crate) fn record_navigation(&mut self) {
        if let Some(previous) = self.current_location() {
            self.history_back.push(previous);
        }
        self.history_forward.clear();
    }

    pub(crate) fn navigate_to(&mut self, entry: HistoryEntry) {
        match entry {
            HistoryEntry::Path(path) => self.begin(path),
            HistoryEntry::Archive { path, parts } => self.show_archive_at(path, parts),
        }
    }

    pub(crate) fn go_back(&mut self) {
        let Some(previous) = self.history_back.pop() else {
            return;
        };
        if let Some(current) = self.current_location() {
            self.history_forward.push(current);
        }
        self.navigate_to(previous);
    }

    pub(crate) fn go_forward(&mut self) {
        let Some(next) = self.history_forward.pop() else {
            return;
        };
        if let Some(current) = self.current_location() {
            self.history_back.push(current);
        }
        self.navigate_to(next);
    }

    /// Descends into `name` inside the current folder, remembering the way back.
    pub(crate) fn enter(&mut self, name: &str) {
        let Some(current) = self.path.clone() else {
            return;
        };
        let target = current.join(name);
        if !target.is_dir() {
            return;
        }

        self.record_navigation();
        self.begin(target);
    }

    /// Opens a row of the folder card: a directory is walked into, a file is
    /// previewed in place - and either way the previous view stays on the
    /// back/forward history.
    pub(crate) fn open(&mut self, name: &str) {
        let Some(current) = self.path.clone() else {
            return;
        };
        let target = current.join(name);
        if target.is_dir() {
            self.enter(name);
            return;
        }
        if !target.is_file() {
            return;
        }

        self.record_navigation();
        self.begin(target);
    }

    /// Shows the listing of `parts` inside the ZIP archive at `zip`, replacing
    /// whatever was on screen.
    pub(crate) fn show_archive_at(&mut self, zip: PathBuf, parts: Vec<String>) {
        self.bump_generation();
        let _ = self.drop_child();
        self.reset_find();
        self.text = None;
        self.rich = None;
        self.rows.clear();
        self.hover = None;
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
        self.title = zip
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| zip.display().to_string());
        self.meta = describe(&zip);
        self.apply_batch_suffix();
        self.path = Some(zip.clone());
        self.archive_parts = parts.clone();

        self.content = match crate::archive::list(&zip, &parts) {
            Ok(listing) => Content::Archive {
                entries: listing.entries,
                total: listing.total,
                bytes: listing.bytes,
            },
            Err(message) => {
                crate::log::write(&format!("压缩包目录读取失败：{}：{message}", zip.display()));
                Content::Message(message)
            }
        };
        self.present();
    }

    /// Clicking a folder row of an archive listing.
    pub(crate) fn archive_enter(&mut self, name: &str) {
        let Some(zip) = self.path.clone() else {
            return;
        };
        let previous = self.archive_parts.clone();
        let mut next = previous;
        next.push(name.to_string());
        self.record_navigation();
        self.show_archive_at(zip, next);
    }

    /// Clicking a file row of an archive listing: unpack that single entry
    /// into the preview cache and preview it like any other file.
    pub(crate) fn archive_open(&mut self, name: &str) {
        let Some(zip) = self.path.clone() else {
            return;
        };
        let parts = self.archive_parts.clone();
        self.record_navigation();
        match crate::archive::extract(&zip, &parts, name) {
            Ok(extracted) => {
                self.begin(extracted);
            }
            Err(message) => {
                crate::log::write(&format!("压缩包条目解压失败：{name}：{message}"));
                self.bump_generation();
                let _ = self.drop_child();
                self.reset_find();
                // Drop the listing's click targets: the message card has none.
                self.rows.clear();
                self.hover = None;
                self.text = None;
                self.rich = None;
                self.content = Content::Message(message);
                self.present();
            }
        }
    }

    pub(crate) fn step(&mut self, delta: i32) {
        // Inside a multi-file selection the arrows walk that selection, not the
        // folder: the user picked these files on purpose.
        if self.batch.len() > 1 {
            let next = self.batch_index as i32 + delta;
            if next < 0 || next as usize >= self.batch.len() {
                return;
            }
            self.batch_index = next as usize;
            self.begin(self.batch[self.batch_index].clone());
            return;
        }

        let Some(current) = self.path.clone() else {
            return;
        };
        if let Some(next) = neighbour(&current, delta) {
            self.begin(next);
        }
    }
}
