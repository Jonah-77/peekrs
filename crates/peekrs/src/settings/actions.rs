use super::*;

/// Opens the settings window, creating it on first use. Called from the tray
/// menu.
pub fn open() {
    open_at(Page::Preview);
}

/// Opens settings directly on the plugins page, used after an automatic restart
/// that applied a plugin update or uninstall.
pub fn open_plugins() {
    open_at(Page::Plugins);
}

/// Launches a fresh process to finish replacing/removing a mapped plugin DLL,
/// then asks the resident window to shut down. Called only after the user
/// confirms the result dialog.
pub(crate) fn restart_after_plugin_change() {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            crate::log::write(&format!(
                "插件变更后自动重启失败（找不到程序路径）：{error}"
            ));
            show_settings_message(
                "自动重启失败",
                &format!("无法定位 peekrs 程序：\n\n{error}\n\n请手动退出并重新打开 peekrs。"),
                true,
            );
            return;
        }
    };
    match std::process::Command::new(exe).arg("--restart").spawn() {
        Ok(child) => {
            crate::log::write(&format!(
                "插件变更需要重启：已启动新进程 pid={}",
                child.id()
            ));
            crate::window::request_restart_exit();
        }
        Err(error) => {
            crate::log::write(&format!("插件变更后自动重启失败：{error}"));
            show_settings_message(
                "自动重启失败",
                &format!("无法启动新的 peekrs 进程：\n\n{error}\n\n请手动退出并重新打开 peekrs。"),
                true,
            );
        }
    }
}

pub(crate) fn open_at(initial_page: Page) {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let instance = HINSTANCE(module.0);
        let icon = LoadIconW(Some(instance), PCWSTR(1 as *const u16)).unwrap_or_default();

        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            // The window paints every pixel itself; leaving the brush empty
            // avoids a white flash before the first frame in dark mode.
            hbrBackground: HBRUSH(std::ptr::null_mut()),
            lpszClassName: w!("peekrs-settings"),
            ..Default::default()
        };
        RegisterClassW(&class);

        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        // Fit the whole card inside the work area of the monitor under the
        // cursor. On small screens or high DPI the UI shrinks uniformly so
        // every setting stays reachable instead of running off the desktop.
        let (actual_dpi, work) = cursor_dpi_and_work();
        let layout = settings_layout(actual_dpi, work);
        let existing = with_state(|state| state.hwnd).unwrap_or_default();
        let hwnd = if !existing.0.is_null() {
            existing
        } else {
            let Ok(window) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("peekrs-settings"),
                w!("peekrs 设置"),
                style,
                0,
                0,
                100,
                100,
                None,
                None,
                Some(instance),
                None,
            ) else {
                return;
            };
            if let Ok(small_icon) = LoadImageW(
                Some(instance),
                PCWSTR(1 as *const u16),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_DEFAULTCOLOR,
            ) {
                let _ = SendMessageW(
                    window,
                    WM_SETICON,
                    Some(WPARAM(ICON_SMALL as usize)),
                    Some(LPARAM(small_icon.0 as isize)),
                );
            }

            let fonts = create_fonts(layout.dpi);
            STATE.with(|slot| {
                *slot.borrow_mut() = Some(SettingsState {
                    hwnd: window,
                    dpi: layout.dpi,
                    page: initial_page,
                    focus_row: 0,
                    hovered: None,
                    keyboard: false,
                    fonts,
                    hits: Vec::new(),
                    update_ui: UpdateUi::Idle,
                    plugin_ui: PluginUi::load(),
                    plugin_scroll: 0,
                    plugin_scroll_max: 0,
                    plugin_viewport: RECT::default(),
                    plugin_scrollbar: RECT::default(),
                    plugin_scrollbar_thumb: RECT::default(),
                    plugin_scroll_drag: None,
                    diagnostic_note: None,
                });
            });
            window
        };

        let current_dpi = with_state(|state| state.dpi).unwrap_or(layout.dpi);
        // Reopening from the tray starts on the preview page; an automatic
        // restart after a plugin change asks for the plugins page explicitly.
        with_state_mut(|state| {
            state.page = initial_page;
            state.focus_row = 0;
            state.hovered = None;
            state.keyboard = false;
            state.plugin_ui.refresh_disk();
            state.plugin_scroll = 0;
            state.plugin_scroll_max = 0;
            state.plugin_scroll_drag = None;
        });
        if current_dpi != layout.dpi {
            if let Some(old) = with_state_mut(|state| {
                let old = state.fonts;
                state.dpi = layout.dpi;
                state.fonts = create_fonts(layout.dpi);
                old
            }) {
                delete_fonts(&old);
            }
        }
        sync_titlebar(hwnd);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            layout.x,
            layout.y,
            layout.width,
            layout.height,
            SWP_SHOWWINDOW,
        );
        let _ = InvalidateRect(Some(hwnd), None, true);
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let _ = UpdateWindow(hwnd);
        activate_foreground(hwnd);
    }
}

/// Brings the settings window to the foreground even when the tray click
/// leaves another process owning the foreground lock.
pub(crate) unsafe fn activate_foreground(hwnd: HWND) {
    if GetForegroundWindow() == hwnd {
        return;
    }
    let foreground = GetForegroundWindow();
    let foreground_thread = if foreground.0.is_null() {
        0
    } else {
        GetWindowThreadProcessId(foreground, None)
    };
    let current_thread = GetCurrentThreadId();
    let attached = foreground_thread != 0
        && foreground_thread != current_thread
        && AttachThreadInput(current_thread, foreground_thread, true).as_bool();
    let _ = BringWindowToTop(hwnd);
    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus(Some(hwnd));
    if attached {
        let _ = AttachThreadInput(current_thread, foreground_thread, false);
    }
    if GetForegroundWindow() != hwnd {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_NOTOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(hwnd);
    }
}

pub(crate) fn hide() {
    let was_dragging = with_state_mut(|state| unsafe {
        let _ = KillTimer(Some(state.hwnd), UPDATE_TIMER_ID);
        let _ = ShowWindow(state.hwnd, SW_HIDE);
        state.plugin_scroll_drag.take().is_some()
    })
    .unwrap_or(false);
    if was_dragging {
        unsafe {
            let _ = ReleaseCapture();
        }
    }
}

/// Keeps the native caption bar in step with the app palette.
pub(crate) unsafe fn sync_titlebar(hwnd: HWND) {
    let palette = theme::current();
    let dark: i32 = i32::from(theme::is_dark());
    let caption = palette.background;
    let text = palette.title_fg;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark as *const i32 as *const c_void,
        size_of::<i32>() as u32,
    );
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_CAPTION_COLOR,
        &caption as *const COLORREF as *const c_void,
        size_of::<COLORREF>() as u32,
    );
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_TEXT_COLOR,
        &text as *const COLORREF as *const c_void,
        size_of::<COLORREF>() as u32,
    );
    let _ = SetWindowPos(
        hwnd,
        None,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
    );
    let _ = InvalidateRect(Some(hwnd), None, false);
}

pub(crate) unsafe fn create_fonts(dpi: u32) -> Fonts {
    let make = |px: i32, weight: i32| unsafe {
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
            CLEARTYPE_QUALITY,
            0,
            w!("Microsoft YaHei UI"),
        )
    };

    let mut fonts = Fonts {
        brand: make(16, 700),
        brand_mark: make(20, 700),
        page_title: make(21, 700),
        section: make(14, 600),
        hint: make(12, 400),
        body: make(13, 400),
        option: make(13, 600),
    };
    if fonts.body.0.is_null() {
        let stock = HFONT(GetStockObject(DEFAULT_GUI_FONT).0);
        fonts = Fonts {
            brand: stock,
            brand_mark: stock,
            page_title: stock,
            section: stock,
            hint: stock,
            body: stock,
            option: stock,
        };
    }
    fonts
}

pub(crate) unsafe fn delete_fonts(fonts: &Fonts) {
    let stock = GetStockObject(DEFAULT_GUI_FONT).0;
    for font in [
        fonts.brand,
        fonts.brand_mark,
        fonts.page_title,
        fonts.section,
        fonts.hint,
        fonts.body,
        fonts.option,
    ] {
        if !font.0.is_null() && font.0 as isize != stock as isize {
            let _ = DeleteObject(HGDIOBJ(font.0));
        }
    }
}

/// The rows on a page, in display order. The About page is laid out by hand.
pub(crate) fn rows(page: Page) -> Vec<Row> {
    match page {
        Page::Preview => vec![
            Row {
                label: "预览键",
                hint: "在资源管理器里按下这个键打开或关闭预览",
                options: TriggerKey::ALL
                    .iter()
                    .map(|key| (key.label(), Choice::Trigger(*key)))
                    .collect(),
            },
            Row {
                label: "方向键跟随",
                hint: "开启后，在资源管理器里用方向键移动选择时自动跟随；多选时用 ← / → 切换",
                options: vec![("开", Choice::Arrow(true)), ("关", Choice::Arrow(false))],
            },
            Row {
                label: "切换窗口时保持打开",
                hint: "切到其他窗口时预览不自动关闭，也可点预览窗上的图钉临时固定",
                options: vec![
                    ("开", Choice::KeepOpen(true)),
                    ("关", Choice::KeepOpen(false)),
                ],
            },
            Row {
                label: "图片缩放上限",
                hint: "鼠标滚轮缩放时允许放大的最大比例",
                options: config::ZOOM_CHOICES
                    .iter()
                    .zip(ZOOM_LABELS)
                    .map(|(value, label)| (label, Choice::Zoom(*value)))
                    .collect(),
            },
            Row {
                label: "预览窗口大小",
                hint: "自适应：按内容决定大小；贴边：等比放大到贴近屏幕边缘；最大化：铺满工作区",
                options: config::WindowMode::ALL
                    .iter()
                    .map(|mode| (mode.label(), Choice::WindowMode(*mode)))
                    .collect(),
            },
        ],
        Page::General => vec![
            Row {
                label: "外观模式",
                hint: "选择浅色、深色，或跟随系统自动切换",
                options: vec![
                    ("跟随系统", Choice::Theme(Theme::System)),
                    ("深色", Choice::Theme(Theme::Dark)),
                    ("浅色", Choice::Theme(Theme::Light)),
                ],
            },
            Row {
                label: "开机自动运行",
                hint: "登录 Windows 后自动在后台启动 peekrs",
                options: vec![
                    ("开", Choice::Autostart(true)),
                    ("关", Choice::Autostart(false)),
                ],
            },
            Row {
                label: "后台预热 Office",
                hint: "启动时预热哪个 Office 预览服务：「关」不预热；「上次使用」只常驻一个（约 150–200MB）；「全部」同时常驻三个（约 500–700MB）",
                options: config::OfficePrewarmMode::ALL
                    .iter()
                    .map(|mode| (mode.label(), Choice::OfficePrewarm(*mode)))
                    .collect(),
            },
        ],
        Page::Plugins | Page::Help | Page::About => Vec::new(),
    }
}

pub(crate) fn is_selected(config: &config::Config, choice: Choice) -> bool {
    match choice {
        Choice::Theme(value) => config.theme == value,
        Choice::Trigger(value) => config.trigger == value,
        Choice::Arrow(value) => config.arrow_nav == value,
        Choice::Zoom(value) => config.max_zoom == value,
        Choice::Autostart(value) => crate::tray::autostart_enabled() == value,
        Choice::KeepOpen(value) => config.keep_open == value,
        Choice::OfficePrewarm(value) => config.office_prewarm == value,
        Choice::WindowMode(value) => config.window_mode == value,
    }
}

pub(crate) fn apply(choice: Choice) {
    match choice {
        Choice::Theme(value) => {
            let _ = config::set_theme(value);
            crate::window::refresh();
        }
        Choice::Trigger(value) => {
            config::update(|config| config.trigger = value);
            crate::tray::update_tip(crate::window::hwnd());
        }
        Choice::Arrow(value) => config::update(|config| config.arrow_nav = value),
        Choice::Zoom(value) => config::update(|config| config.max_zoom = value),
        Choice::KeepOpen(value) => {
            config::update(|config| config.keep_open = value);
            crate::window::refresh();
        }
        Choice::Autostart(value) => {
            if let Err(error) = crate::tray::set_autostart(value) {
                crate::log::write(&format!("设置开机自启失败：{error}"));
            }
        }
        Choice::OfficePrewarm(value) => {
            config::update(|config| config.office_prewarm = value);
        }
        Choice::WindowMode(value) => {
            config::update(|config| config.window_mode = value);
        }
    }
    crate::log::write(&format!("设置：{choice:?}"));
    if let Some(hwnd) = with_state(|state| state.hwnd) {
        if !hwnd.0.is_null() {
            // Theme changes also recolour the native caption bar.
            unsafe { sync_titlebar(hwnd) };
        }
    }
}

pub(crate) fn invalidate_settings() {
    if let Some(hwnd) = with_state(|state| state.hwnd) {
        if !hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    }
}

pub(crate) fn trigger_update_check() {
    let Some(hwnd) = with_state(|state| {
        if state.update_ui.enabled() {
            Some(state.hwnd)
        } else {
            None
        }
    })
    .flatten() else {
        return;
    };
    if hwnd.0.is_null() {
        return;
    }
    with_state_mut(|state| {
        state.update_ui = UpdateUi::Checking;
        state.hovered = None;
    });
    invalidate_settings();
    crate::log::write("设置：检查更新");
    let window = hwnd.0 as isize;
    // Network work never touches the message loop.
    std::thread::spawn(move || {
        let outcome = crate::update::check_latest();
        let payload = Box::into_raw(Box::new(outcome)) as isize;
        unsafe {
            let target = HWND(window as *mut c_void);
            if PostMessageW(Some(target), WM_APP_CHECK_DONE, WPARAM(0), LPARAM(payload)).is_err() {
                drop(Box::from_raw(payload as *mut crate::update::CheckOutcome));
            }
        }
    });
}

pub(crate) fn trigger_update_download(latest: String) {
    let Some(hwnd) = with_state(|state| {
        if matches!(
            state.update_ui,
            UpdateUi::Newer { .. } | UpdateUi::DownloadFailed { .. }
        ) {
            Some(state.hwnd)
        } else {
            None
        }
    })
    .flatten() else {
        return;
    };
    if hwnd.0.is_null() {
        return;
    }
    with_state_mut(|state| {
        state.update_ui = UpdateUi::Downloading {
            latest: latest.clone(),
        };
        state.hovered = None;
    });
    unsafe {
        let _ = SetTimer(Some(hwnd), UPDATE_TIMER_ID, 200, None);
    }
    invalidate_settings();
    let window = hwnd.0 as isize;
    std::thread::spawn(move || {
        crate::log::write(&format!("设置：下载便携版 {latest}"));
        let result = crate::update::download_by_tag(&latest);
        match &result {
            Ok(path) => crate::log::write(&format!("update: downloaded to {}", path.display())),
            Err(error) => crate::log::write(&format!("update: download failed: {error}")),
        }
        let outcome = crate::update::DownloadOutcome { latest, result };
        let payload = Box::into_raw(Box::new(outcome)) as isize;
        unsafe {
            let target = HWND(window as *mut c_void);
            if PostMessageW(
                Some(target),
                WM_APP_DOWNLOAD_DONE,
                WPARAM(0),
                LPARAM(payload),
            )
            .is_err()
            {
                drop(Box::from_raw(
                    payload as *mut crate::update::DownloadOutcome,
                ));
            }
        }
    });
}

pub(crate) fn activate_update_action() {
    let Some(ui) = with_state(|state| state.update_ui.clone()) else {
        return;
    };
    match ui {
        UpdateUi::Checking | UpdateUi::Downloading { .. } => {}
        UpdateUi::Newer { latest, .. } | UpdateUi::DownloadFailed { latest, .. } => {
            trigger_update_download(latest);
        }
        UpdateUi::Idle
        | UpdateUi::UpToDate { .. }
        | UpdateUi::CheckFailed(_)
        | UpdateUi::Downloaded { .. } => trigger_update_check(),
    }
}

pub(crate) fn post_to_settings<T>(hwnd: HWND, message: u32, value: T) {
    let payload = Box::into_raw(Box::new(value)) as isize;
    unsafe {
        if PostMessageW(Some(hwnd), message, WPARAM(0), LPARAM(payload)).is_err() {
            drop(Box::from_raw(payload as *mut T));
        }
    }
}

pub(crate) fn show_settings_message(title: &str, body: &str, error: bool) {
    let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let body: Vec<u16> = body.encode_utf16().chain(std::iter::once(0)).collect();
    let hwnd = with_state(|state| state.hwnd).unwrap_or_default();
    let parent = (!hwnd.0.is_null()).then_some(hwnd);
    unsafe {
        MessageBoxW(
            parent,
            PCWSTR(body.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK
                | if error {
                    MB_ICONERROR
                } else {
                    MB_ICONINFORMATION
                },
        );
    }
}

pub(crate) fn confirm_settings_message(title: &str, body: &str) -> bool {
    let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let body: Vec<u16> = body.encode_utf16().chain(std::iter::once(0)).collect();
    let hwnd = with_state(|state| state.hwnd).unwrap_or_default();
    let parent = (!hwnd.0.is_null()).then_some(hwnd);
    let answer = unsafe {
        MessageBoxW(
            parent,
            PCWSTR(body.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        )
    };
    answer == IDYES
}

pub(crate) fn ensure_plugins_checked() {
    let should_check = with_state(|state| {
        state.page == Page::Plugins
            && !state.plugin_ui.checked
            && !state.plugin_ui.checking
            && state.plugin_ui.active.is_none()
    })
    .unwrap_or(false);
    if should_check {
        trigger_plugin_check();
    }
}

pub(crate) fn trigger_plugin_check() {
    let Some(hwnd) = with_state(|state| {
        if state.plugin_ui.checking || state.plugin_ui.active.is_some() {
            None
        } else {
            Some(state.hwnd)
        }
    })
    .flatten() else {
        return;
    };
    if hwnd.0.is_null() {
        return;
    }
    with_state_mut(|state| {
        state.plugin_ui.checking = true;
        state.plugin_ui.check_error = None;
        state.hovered = None;
        state.keyboard = false;
    });
    invalidate_settings();
    crate::log::write("设置：检查官方插件更新");
    let window = hwnd.0 as isize;
    std::thread::spawn(move || {
        let result = crate::plugin_updates::check_latest();
        if let Err(error) = &result {
            crate::log::write(&format!("plugin: release check failed: {error}"));
        }
        let target = HWND(window as *mut c_void);
        post_to_settings(
            target,
            WM_APP_PLUGIN_CHECK_DONE,
            PluginCheckOutcome { result },
        );
    });
}

pub(crate) fn trigger_plugin_action(index: usize) {
    let Some((hwnd, plugin, asset, already_installed)) = with_state(|state| {
        if state.plugin_ui.checking || state.plugin_ui.active.is_some() {
            return None;
        }
        let plugin = state.plugin_ui.plugins.get(index)?.clone();
        if plugin.bundled || state.plugin_ui.pending.contains_key(&plugin.id) {
            return None;
        }
        let asset = state
            .plugin_ui
            .assets
            .iter()
            .find(|asset| asset.id == plugin.id)?
            .clone();
        let already_installed = state.plugin_ui.installed.contains_key(&plugin.id);
        Some((state.hwnd, plugin, asset, already_installed))
    })
    .flatten() else {
        return;
    };
    if hwnd.0.is_null() {
        return;
    }
    let id = plugin.id.clone();
    with_state_mut(|state| {
        state.plugin_ui.active = Some(id.clone());
        state.plugin_ui.notes.remove(&id);
        state.hovered = None;
        state.keyboard = false;
    });
    invalidate_settings();
    crate::log::write(&format!(
        "设置：{}插件 {id} v{}",
        if already_installed {
            "更新"
        } else {
            "安装"
        },
        asset.version
    ));
    let window = hwnd.0 as isize;
    std::thread::spawn(move || {
        let result =
            crate::plugin_updates::download_and_install(&plugin, &asset, already_installed);
        let target = HWND(window as *mut c_void);
        post_to_settings(
            target,
            WM_APP_PLUGIN_ACTION_DONE,
            PluginActionOutcome {
                id: plugin.id,
                name: plugin.name,
                formats: plugin.formats,
                result,
            },
        );
    });
}

pub(crate) fn trigger_plugin_uninstall(index: usize) {
    let Some((hwnd, plugin, current, formats)) = with_state(|state| {
        if state.plugin_ui.active.is_some() {
            return None;
        }
        let plugin = state.plugin_ui.plugins.get(index)?.clone();
        if plugin.bundled || state.plugin_ui.removing.contains(&plugin.id) {
            return None;
        }
        let current = state.plugin_ui.installed.get(&plugin.id)?.clone();
        let formats = plugin.formats.clone();
        Some((state.hwnd, plugin, current, formats))
    })
    .flatten() else {
        return;
    };
    if hwnd.0.is_null() {
        return;
    }
    let formats_text = if formats.is_empty() {
        "见插件说明".to_string()
    } else {
        formats.clone()
    };
    let body = format!(
        "确定要卸载插件「{}」吗？\n\n当前版本：v{}\n支持格式：{}\n\n卸载后可在「插件」页重新安装；确认后会重启 peekrs 并完成移除。",
        plugin.name, current, formats_text
    );
    if !confirm_settings_message("卸载插件", &body) {
        return;
    }
    with_state_mut(|state| {
        state.plugin_ui.notes.remove(&plugin.id);
        state.hovered = None;
        state.keyboard = false;
    });
    let result = crate::plugin_updates::uninstall_plugin(&plugin.id);
    let mut popup: Option<(String, String, bool)> = None;
    let mut restart = false;
    with_state_mut(|state| {
        state.plugin_ui.refresh_disk();
        match &result {
            Ok(crate::plugin_updates::UninstallResult::Removed) => {
                state
                    .plugin_ui
                    .notes
                    .insert(plugin.id.clone(), PluginNote::Ok("已卸载".to_string()));
                popup = Some((
                    "插件已卸载".to_string(),
                    format!(
                        "插件「{}」已卸载，文件已从本机移除。\n\n以后仍可在「插件」页重新安装。",
                        plugin.name
                    ),
                    false,
                ));
            }
            Ok(crate::plugin_updates::UninstallResult::PendingRestart) => {
                restart = true;
                state.plugin_ui.notes.insert(
                    plugin.id.clone(),
                    PluginNote::Ok("已卸载，确定后自动重启生效".to_string()),
                );
                popup = Some((
                    "插件已卸载".to_string(),
                    format!(
                        "插件「{}」已卸载。\n\n点击「确定」后 peekrs 将自动重启并完成移除，之后以下格式不再由该插件预览：{}",
                        plugin.name, formats_text
                    ),
                    false,
                ));
            }
            Err(message) => {
                state
                    .plugin_ui
                    .notes
                    .insert(plugin.id.clone(), PluginNote::Error(message.clone()));
                popup = Some((
                    "插件卸载失败".to_string(),
                    format!("插件「{}」卸载失败：\n\n{message}", plugin.name),
                    true,
                ));
            }
        }
        state.hovered = None;
    });
    crate::log::write(&format!(
        "设置：卸载插件 {} v{} -> {}",
        plugin.name,
        current,
        match &result {
            Ok(crate::plugin_updates::UninstallResult::Removed) => "已移除".to_string(),
            Ok(crate::plugin_updates::UninstallResult::PendingRestart) => {
                "等待自动重启移除".to_string()
            }
            Err(error) => format!("失败：{error}"),
        }
    ));
    if let Some((title, body, error)) = popup {
        show_settings_message(&title, &body, error);
    }
    if restart {
        restart_after_plugin_change();
        return;
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

pub(crate) fn reset_defaults() {
    let defaults = config::Config::default();
    let _ = config::set_theme(defaults.theme);
    config::update(|config| *config = defaults.clone());
    if crate::tray::autostart_enabled() {
        if let Err(error) = crate::tray::set_autostart(false) {
            crate::log::write(&format!("恢复默认设置：关闭开机自启失败：{error}"));
        }
    }
    crate::tray::update_tip(crate::window::hwnd());
    crate::window::refresh();
    crate::log::write("设置：恢复默认设置");
    if let Some(hwnd) = with_state(|state| state.hwnd) {
        if !hwnd.0.is_null() {
            unsafe { sync_titlebar(hwnd) };
        }
    }
}

pub(crate) fn copy_version_info(hwnd: HWND) {
    let mut info = format!(
        "peekrs v{}（{} / {}）",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    if let Some(path) = config::path() {
        info.push_str(&format!("\n配置文件：{}", path.display()));
    }
    if let Some(path) = crate::log::path() {
        info.push_str(&format!("\n日志文件：{}", path.display()));
    }
    crate::window::copy_text(hwnd, &info);
    crate::log::write("设置：复制版本信息");
}

pub(crate) fn open_repo() {
    crate::log::write("设置：打开项目仓库");
    let url: Vec<u16> = REPO_URL.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(url.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}
