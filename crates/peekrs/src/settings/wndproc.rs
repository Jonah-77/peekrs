use super::*;

/// Paints the application mark (the same eye icon embedded in the exe) into
/// `rect`, falling back to the old blue "p" tile if the icon resource is
/// missing.
pub(crate) unsafe fn draw_app_mark(hdc: HDC, rect: &RECT, dpi: u32, fonts: &Fonts) {
    let size = rect.right - rect.left;
    if size > 0 {
        if let Ok(module) = GetModuleHandleW(None) {
            if let Ok(handle) = LoadImageW(
                Some(HINSTANCE(module.0)),
                PCWSTR(1 as *const u16),
                IMAGE_ICON,
                size,
                size,
                LR_DEFAULTCOLOR,
            ) {
                let icon = HICON(handle.0);
                let _ = DrawIconEx(
                    hdc, rect.left, rect.top, icon, size, size, 0, None, DI_NORMAL,
                );
                let _ = DestroyIcon(icon);
                return;
            }
        }
    }
    fill_round_rect(hdc, rect, scale(10, dpi), fill_accent());
    let mut text = *rect;
    draw_text(
        hdc,
        "p",
        &mut text,
        fonts.brand_mark,
        WHITE,
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
}

// ---------------------------------------------------------------------------
// Painting
// ---------------------------------------------------------------------------

pub(crate) unsafe fn fill_rect(hdc: HDC, rect: &RECT, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    let _ = FillRect(hdc, rect, brush);
    let _ = DeleteObject(HGDIOBJ(brush.0));
}

pub(crate) unsafe fn fill_round_rect(hdc: HDC, rect: &RECT, radius: i32, color: COLORREF) {
    crate::paint::fill_round_rect(hdc, rect, radius, color);
}

pub(crate) unsafe fn stroke_round_rect(hdc: HDC, rect: &RECT, radius: i32, color: COLORREF) {
    crate::paint::stroke_round_rect(hdc, rect, radius, 1.0, color);
}

pub(crate) unsafe fn draw_text(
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

pub(crate) unsafe fn measure_text(hdc: HDC, text: &str, font: HFONT) -> i32 {
    if font.0.is_null() || text.is_empty() {
        return 0;
    }
    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut size = SIZE::default();
    let _ = GetTextExtentPoint32W(hdc, &units, &mut size);
    SelectObject(hdc, previous);
    size.cx
}

/// Height needed to draw `text` wrapped inside `width`, using the same flags
/// as the hint painter so the row can reserve the right number of lines.
pub(crate) unsafe fn measure_wrapped_height(hdc: HDC, text: &str, font: HFONT, width: i32) -> i32 {
    if font.0.is_null() || text.is_empty() {
        return 0;
    }
    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    let mut units: Vec<u16> = text.encode_utf16().collect();
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: width.max(1),
        bottom: 0,
    };
    let height = DrawTextW(
        hdc,
        &mut units,
        &mut rect,
        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_CALCRECT,
    );
    SelectObject(hdc, previous);
    height
}

pub(crate) fn point_in(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

pub(crate) unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            let mut paint_struct = PAINTSTRUCT::default();
            let device = BeginPaint(hwnd, &mut paint_struct);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let width = client.right - client.left;
            let height = client.bottom - client.top;
            if width > 0 && height > 0 {
                let memory = CreateCompatibleDC(Some(device));
                let bitmap = CreateCompatibleBitmap(device, width, height);
                let old = SelectObject(memory, HGDIOBJ(bitmap.0));
                draw_client(hwnd, memory);
                let _ = BitBlt(device, 0, 0, width, height, Some(memory), 0, 0, SRCCOPY);
                SelectObject(memory, old);
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                let _ = DeleteDC(memory);
            }
            let _ = EndPaint(hwnd, &paint_struct);
            LRESULT(0)
        }
        WM_PRINTCLIENT => {
            draw_client(hwnd, HDC(wparam.0 as *mut c_void));
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let dragging = with_state_mut(|state| {
                let (start_y, start_scroll) = state.plugin_scroll_drag?;
                let track_h = (state.plugin_scrollbar.bottom - state.plugin_scrollbar.top).max(1);
                let thumb_h =
                    (state.plugin_scrollbar_thumb.bottom - state.plugin_scrollbar_thumb.top).max(1);
                let travel = (track_h - thumb_h).max(1) as i64;
                let max_scroll = state.plugin_scroll_max.max(0) as i64;
                let next = (start_scroll as i64 + ((y - start_y) as i64 * max_scroll) / travel)
                    .clamp(0, max_scroll) as i32;
                let changed = next != state.plugin_scroll;
                state.plugin_scroll = next;
                Some(changed)
            })
            .flatten();
            if let Some(changed) = dragging {
                if changed {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            let hit = with_state(|state| hit_at(state, x, y)).flatten();
            let changed = with_state_mut(|state| {
                let changed = state.hovered != hit || state.keyboard;
                state.hovered = hit;
                state.keyboard = false;
                changed
            })
            .unwrap_or(false);
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut track);
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let changed = with_state_mut(|state| {
                let changed = state.hovered.is_some();
                state.hovered = None;
                changed
            })
            .unwrap_or(false);
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let mut point = POINT::default();
                let _ = GetCursorPos(&mut point);
                let _ = ScreenToClient(hwnd, &mut point);
                let hit = with_state(|state| hit_at(state, point.x, point.y)).flatten();
                if hit.is_some_and(|hit| {
                    !matches!(hit, Hit::PluginScrollbar | Hit::PluginScrollTrack)
                }) {
                    if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                        let _ = SetCursor(Some(cursor));
                    }
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let hit = with_state(|state| hit_at(state, x, y)).flatten();
            if let Some(hit) = hit {
                match hit {
                    Hit::Nav(page) => {
                        with_state_mut(|state| {
                            state.page = page;
                            state.focus_row = 0;
                            state.keyboard = false;
                            state.hovered = Some(hit);
                            state.diagnostic_note = None;
                            state.plugin_scroll = 0;
                            state.plugin_scroll_max = 0;
                            state.plugin_scroll_drag = None;
                        });
                        ensure_plugins_checked();
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::Option(choice) => {
                        let row_index = with_state(|state| {
                            rows(state.page)
                                .iter()
                                .position(|row| row.options.iter().any(|(_, item)| *item == choice))
                        })
                        .flatten()
                        .unwrap_or(0);
                        apply(choice);
                        with_state_mut(|state| {
                            state.focus_row = row_index;
                            state.keyboard = false;
                            state.hovered = Some(hit);
                        });
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::CheckUpdate => {
                        with_state_mut(|state| {
                            state.keyboard = false;
                        });
                        activate_update_action();
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::CheckPlugins => {
                        trigger_plugin_check();
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::PluginAction(index) => {
                        trigger_plugin_action(index);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::PluginUninstall(index) => {
                        trigger_plugin_uninstall(index);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::PluginScrollbar => {
                        let started = with_state_mut(|state| {
                            if state.plugin_scroll_max <= 0 {
                                return false;
                            }
                            state.plugin_scroll_drag = Some((y, state.plugin_scroll));
                            state.hovered = Some(hit);
                            true
                        })
                        .unwrap_or(false);
                        if started {
                            let _ = SetCapture(hwnd);
                        }
                    }
                    Hit::PluginScrollTrack => {
                        let changed = with_state_mut(|state| {
                            if state.plugin_scroll_max <= 0 {
                                return false;
                            }
                            let page = (state.plugin_viewport.bottom - state.plugin_viewport.top)
                                * 85
                                / 100;
                            let thumb_mid = (state.plugin_scrollbar_thumb.top
                                + state.plugin_scrollbar_thumb.bottom)
                                / 2;
                            let delta = if y < thumb_mid { -page } else { page };
                            let next =
                                (state.plugin_scroll + delta).clamp(0, state.plugin_scroll_max);
                            let changed = next != state.plugin_scroll;
                            state.plugin_scroll = next;
                            changed
                        })
                        .unwrap_or(false);
                        if changed {
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                    }
                    Hit::RepoLink => {
                        open_repo();
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::ResetDefaults => {
                        with_state_mut(|state| {
                            state.keyboard = false;
                        });
                        reset_defaults();
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::OpenLogs => {
                        crate::shell::open_log_folder();
                        with_state_mut(|state| {
                            state.keyboard = false;
                            state.diagnostic_note = Some("已打开日志目录");
                        });
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::CopyVersion => {
                        copy_version_info(hwnd);
                        with_state_mut(|state| {
                            state.keyboard = false;
                            state.diagnostic_note = Some("已复制版本信息到剪贴板");
                        });
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let was_dragging =
                with_state_mut(|state| state.plugin_scroll_drag.take().is_some()).unwrap_or(false);
            if was_dragging {
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with_state_mut(|state| {
                state.plugin_scroll_drag = None;
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let changed = with_state_mut(|state| {
                if state.page != Page::Plugins || state.plugin_scroll_max <= 0 {
                    return false;
                }
                let step = (delta * scale(72, state.dpi)) / 120;
                let amount = if step == 0 && delta != 0 {
                    delta.signum() * scale(8, state.dpi).max(1)
                } else {
                    step
                };
                let next = (state.plugin_scroll - amount).clamp(0, state.plugin_scroll_max);
                let changed = next != state.plugin_scroll;
                state.plugin_scroll = next;
                changed
            })
            .unwrap_or(false);
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            handle_key(hwnd, wparam.0 as u16);
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == UPDATE_TIMER_ID {
                let downloading =
                    with_state(|state| matches!(state.update_ui, UpdateUi::Downloading { .. }))
                        .unwrap_or(false);
                if downloading {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                } else {
                    let _ = KillTimer(Some(hwnd), UPDATE_TIMER_ID);
                }
            }
            LRESULT(0)
        }
        WM_APP_CHECK_DONE => {
            let pointer = lparam.0 as *mut crate::update::CheckOutcome;
            if !pointer.is_null() {
                let outcome = unsafe { *Box::from_raw(pointer) };
                let next = match outcome {
                    crate::update::CheckOutcome::UpToDate { current, .. } => {
                        UpdateUi::UpToDate { current }
                    }
                    crate::update::CheckOutcome::Newer { current, latest } => {
                        UpdateUi::Newer { current, latest }
                    }
                    crate::update::CheckOutcome::Failed(message) => UpdateUi::CheckFailed(message),
                };
                with_state_mut(|state| {
                    state.update_ui = next;
                    state.hovered = None;
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_APP_DOWNLOAD_DONE => {
            let _ = KillTimer(Some(hwnd), UPDATE_TIMER_ID);
            let pointer = lparam.0 as *mut crate::update::DownloadOutcome;
            if !pointer.is_null() {
                let outcome = unsafe { *Box::from_raw(pointer) };
                let next = match outcome.result {
                    Ok(path) => {
                        let file = path
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        UpdateUi::Downloaded {
                            latest: outcome.latest,
                            file,
                        }
                    }
                    Err(message) => UpdateUi::DownloadFailed {
                        latest: outcome.latest,
                        message,
                    },
                };
                with_state_mut(|state| {
                    state.update_ui = next;
                    state.hovered = None;
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_APP_PLUGIN_CHECK_DONE => {
            let pointer = lparam.0 as *mut PluginCheckOutcome;
            if !pointer.is_null() {
                let outcome = unsafe { *Box::from_raw(pointer) };
                with_state_mut(|state| {
                    state.plugin_ui.checking = false;
                    state.plugin_ui.checked = true;
                    match outcome.result {
                        Ok(release) => {
                            state.plugin_ui.latest_version = Some(release.version);
                            state.plugin_ui.plugins = release.plugins;
                            state.plugin_ui.assets = release.assets;
                            state.plugin_ui.check_error = None;
                        }
                        Err(error) => {
                            state.plugin_ui.check_error = Some(error);
                        }
                    }
                    state.plugin_ui.refresh_disk();
                    state.hovered = None;
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_APP_PLUGIN_ACTION_DONE => {
            let pointer = lparam.0 as *mut PluginActionOutcome;
            if !pointer.is_null() {
                let outcome = unsafe { *Box::from_raw(pointer) };
                let mut popup: Option<(String, String, bool)> = None;
                let mut restart = false;
                with_state_mut(|state| {
                    state.plugin_ui.active = None;
                    state.plugin_ui.refresh_disk();
                    match &outcome.result {
                        Ok(crate::plugin_updates::InstallResult::Installed { version, loaded }) => {
                            if *loaded > 0 {
                                let note = format!("已安装 v{version}，并已立即加载生效");
                                state
                                    .plugin_ui
                                    .notes
                                    .insert(outcome.id.clone(), PluginNote::Ok(note));
                                popup = Some((
                                    "插件安装成功".to_string(),
                                    format!(
                                        "插件「{}」已安装成功，并已立即加载生效。\n\n现在选中对应文件，按预览键即可预览：{}",
                                        outcome.name, outcome.formats
                                    ),
                                    false,
                                ));
                            } else {
                                restart = true;
                                let note = format!("已安装 v{version}，确定后自动重启生效");
                                state
                                    .plugin_ui
                                    .notes
                                    .insert(outcome.id.clone(), PluginNote::Ok(note));
                                popup = Some((
                                    "插件安装成功".to_string(),
                                    format!(
                                        "插件「{}」已安装成功。\n\n点击「确定」后 peekrs 将自动重启并加载该插件。",
                                        outcome.name
                                    ),
                                    false,
                                ));
                            }
                        }
                        Ok(crate::plugin_updates::InstallResult::PendingRestart { version }) => {
                            restart = true;
                            let note = "已下载并通过校验，确定后自动重启生效".to_string();
                            state
                                .plugin_ui
                                .notes
                                .insert(outcome.id.clone(), PluginNote::Ok(note));
                            popup = Some((
                                "插件更新已准备好".to_string(),
                                format!(
                                    "插件「{}」的 v{version} 已下载并通过校验。\n\n点击「确定」后 peekrs 将自动重启并加载新版本。",
                                    outcome.name
                                ),
                                false,
                            ));
                        }
                        Err(message) => {
                            state
                                .plugin_ui
                                .notes
                                .insert(outcome.id.clone(), PluginNote::Error(message.clone()));
                            popup = Some((
                                "插件操作失败".to_string(),
                                format!("插件「{}」处理失败：\n\n{message}", outcome.name),
                                true,
                            ));
                        }
                    }
                    state.hovered = None;
                });
                crate::log::write(&format!(
                    "设置：插件 {} 操作结束：{}",
                    outcome.name,
                    match &outcome.result {
                        Ok(crate::plugin_updates::InstallResult::Installed { version, loaded }) =>
                            format!("已安装 v{version}（加载 {loaded} 个）"),
                        Ok(crate::plugin_updates::InstallResult::PendingRestart { version }) => {
                            format!("v{version} 已就绪，等待自动重启")
                        }
                        Err(error) => format!("失败：{error}"),
                    }
                ));
                if let Some((title, body, error)) = popup {
                    show_settings_message(&title, &body, error);
                }
                if restart {
                    restart_after_plugin_change();
                    return LRESULT(0);
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let actual_dpi = (((wparam.0 >> 16) & 0xFFFF) as u32).max(96);
            let anchor = if lparam.0 != 0 {
                let rect = *(lparam.0 as *const RECT);
                POINT {
                    x: (rect.left + rect.right) / 2,
                    y: (rect.top + rect.bottom) / 2,
                }
            } else {
                let mut cursor = POINT::default();
                let _ = GetCursorPos(&mut cursor);
                cursor
            };
            let layout = settings_layout(actual_dpi, work_area_for_point(anchor));
            let _ = SetWindowPos(
                hwnd,
                None,
                layout.x,
                layout.y,
                layout.width,
                layout.height,
                SWP_NOZORDER,
            );
            let old = with_state_mut(|state| {
                if state.dpi == layout.dpi {
                    None
                } else {
                    let old = state.fonts;
                    state.dpi = layout.dpi;
                    state.fonts = create_fonts(layout.dpi);
                    Some(old)
                }
            })
            .flatten();
            if let Some(old) = old {
                delete_fonts(&old);
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_CLOSE => {
            hide();
            LRESULT(0)
        }
        WM_DESTROY => {
            STATE.with(|slot| {
                if let Some(state) = slot.borrow_mut().take() {
                    unsafe { delete_fonts(&state.fonts) };
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

pub(crate) fn hit_at(state: &SettingsState, x: i32, y: i32) -> Option<Hit> {
    state
        .hits
        .iter()
        .rev()
        .find(|(_, rect)| point_in(rect, x, y))
        .map(|(hit, _)| *hit)
}

pub(crate) fn handle_key(hwnd: HWND, key: u16) {
    if key == VK_ESCAPE.0 {
        hide();
        return;
    }

    let Some((page, focus_row)) = with_state(|state| (state.page, state.focus_row)) else {
        return;
    };
    let page_rows = rows(page);

    if key == VK_TAB.0 {
        let current = Page::ALL.iter().position(|item| *item == page).unwrap_or(0);
        let delta = if unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0 {
            -1
        } else {
            1
        };
        let next = (current as i32 + delta).rem_euclid(Page::ALL.len() as i32) as usize;
        with_state_mut(|state| {
            state.page = Page::ALL[next];
            state.focus_row = 0;
            state.keyboard = true;
            state.hovered = None;
            state.diagnostic_note = None;
            state.plugin_scroll = 0;
            state.plugin_scroll_max = 0;
            state.plugin_scroll_drag = None;
        });
        ensure_plugins_checked();
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        return;
    }

    if page == Page::Plugins {
        let scroll_delta = match key {
            k if k == VK_HOME.0 => Some(i32::MIN),
            k if k == VK_END.0 => Some(i32::MAX),
            k if k == VK_PRIOR.0 => Some(-1),
            k if k == VK_NEXT.0 => Some(1),
            k if k == VK_UP.0 => Some(-2),
            k if k == VK_DOWN.0 => Some(2),
            _ => None,
        };
        if let Some(direction) = scroll_delta {
            let changed = with_state_mut(|state| {
                if state.plugin_scroll_max <= 0 {
                    return false;
                }
                let page_step = ((state.plugin_viewport.bottom - state.plugin_viewport.top) * 85
                    / 100)
                    .max(scale(40, state.dpi));
                let next = match direction {
                    i32::MIN => 0,
                    i32::MAX => state.plugin_scroll_max,
                    -1 => state.plugin_scroll - page_step,
                    1 => state.plugin_scroll + page_step,
                    -2 => state.plugin_scroll - scale(36, state.dpi),
                    2 => state.plugin_scroll + scale(36, state.dpi),
                    _ => state.plugin_scroll,
                }
                .clamp(0, state.plugin_scroll_max);
                let changed = next != state.plugin_scroll;
                state.plugin_scroll = next;
                state.keyboard = true;
                changed
            })
            .unwrap_or(false);
            if changed {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
        }
        return;
    }

    if page == Page::About {
        if key == VK_RETURN.0 {
            activate_update_action();
            with_state_mut(|state| state.keyboard = true);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
        return;
    }

    if page_rows.is_empty() {
        return;
    }

    if key == VK_UP.0 || key == VK_DOWN.0 {
        let delta = if key == VK_UP.0 { -1 } else { 1 };
        let next = (focus_row as i32 + delta).rem_euclid(page_rows.len() as i32) as usize;
        with_state_mut(|state| {
            state.focus_row = next;
            state.keyboard = true;
        });
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        return;
    }

    if key == VK_LEFT.0 || key == VK_RIGHT.0 {
        let row = &page_rows[focus_row.min(page_rows.len() - 1)];
        let config = config::current();
        let selected = row
            .options
            .iter()
            .position(|(_, choice)| is_selected(&config, *choice))
            .unwrap_or(0);
        let delta = if key == VK_LEFT.0 { -1 } else { 1 };
        let next = (selected as i32 + delta).rem_euclid(row.options.len() as i32) as usize;
        let choice = row.options[next].1;
        apply(choice);
        with_state_mut(|state| {
            state.focus_row = focus_row.min(page_rows.len() - 1);
            state.keyboard = true;
            state.hovered = None;
        });
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}
