use super::*;

/// Mouse side buttons: XBUTTON1 is Back, XBUTTON2 is Forward, matching
/// Explorer and browsers. Returning TRUE marks the message as consumed.
pub(crate) fn handle_xbutton(wparam: WPARAM) -> LRESULT {
    let button = ((wparam.0 >> 16) & 0xFFFF) as u16;
    if button == XBUTTON1 {
        // Inside a plugin view (WebView2 page, CSV table, video...) step
        // through its own history first; only leave the file for the folder
        // when the plugin has nothing left to go back to.
        if !crate::host::navigate_child(-1) {
            with_state_mut(State::go_back);
        }
    } else if button == XBUTTON2 && !crate::host::navigate_child(1) {
        with_state_mut(State::go_forward);
    }
    LRESULT(1)
}

pub(crate) unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_XBUTTONDOWN => handle_xbutton(wparam),
        WM_XBUTTONUP => LRESULT(1),
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_PRINTCLIENT => {
            // `PrintWindow`: paint into the DC the caller lent us.
            draw_client(hwnd, HDC(wparam.0 as *mut c_void));
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_NCACTIVATE => {
            // The window is fully client-painted. Letting DefWindowProc draw
            // the non-client area on activation paints a classic white/gray
            // 3D thick-frame INSIDE our client rect for a few frames (seen as a
            // gray ring flashing around the preview when a header button is
            // clicked). Suppress the non-client paint completely.
            LRESULT(1)
        }
        WM_NCPAINT => LRESULT(0),
        WM_NCCALCSIZE => {
            if wparam.0 != 0 {
                // Keep the client area covering the whole window even with
                // WS_THICKFRAME, so the custom card layout stays edge to edge.
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, message, wparam, lparam)
            }
        }
        WM_NCHITTEST => resize_hit_test(hwnd, lparam),
        WM_GETMINMAXINFO => {
            let info = &mut *(lparam.0 as *mut MINMAXINFO);
            let dpi = GetDpiForWindow(hwnd).max(96);
            info.ptMinTrackSize.x = scale(430, dpi);
            info.ptMinTrackSize.y = scale(280, dpi);
            LRESULT(0)
        }
        WM_SIZE => {
            // Wrapped lines depend on the width, so the cache is dropped and the
            // next paint re-flows the text.
            with_state_mut(|state| {
                state.text = None;
                state.rich = None;
                state.rows.clear();
                // Offsets refer to the old wrap: after a re-flow they point at
                // the wrong characters.
                state.selection = None;
            });
            layout_container(hwnd);
            with_state_mut(|state| {
                if let Some(host) = state.office_host {
                    crate::office_host::resize(host);
                }
                state.clamp_image_pan();
            });
            with_state_mut(State::place_find_edit);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let notches = i32::from(((wparam.0 >> 16) as u16 as i16) / 120);
            let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
            with_state_mut(|state| {
                state.hide_header_tooltip();
                if state.pdf_doc.is_some() {
                    let mut point = POINT {
                        x: (lparam.0 & 0xFFFF) as i16 as i32,
                        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                    };
                    unsafe {
                        let _ = ScreenToClient(state.hwnd, &mut point);
                    }
                    if ctrl {
                        state.pdf_zoom_by(notches, Some((point.x, point.y)));
                    } else if notches != 0 {
                        let step = scale(72, state.dpi());
                        state.scroll_pdf_by(-notches * step);
                    }
                    return;
                }
                // An ordinary image has nothing to scroll: the wheel zooms it
                // instead, keeping the point under the cursor anchored.
                if matches!(state.content, Content::Image { .. }) {
                    let mut point = POINT {
                        x: (lparam.0 & 0xFFFF) as i16 as i32,
                        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                    };
                    unsafe {
                        let _ = ScreenToClient(state.hwnd, &mut point);
                    }
                    state.zoom_by(notches, Some((point.x, point.y)));
                    unsafe {
                        let _ = InvalidateRect(Some(state.hwnd), None, false);
                    }
                    return;
                }

                if matches!(state.content, Content::Folder { .. }) {
                    if notches != 0 {
                        if let Some(geometry) = state.folder_grid_geometry() {
                            let next = (state.scroll - notches * geometry.cell_h)
                                .clamp(0, geometry.max_scroll);
                            if next != state.scroll {
                                state.scroll = next;
                                state.hover = None;
                                unsafe {
                                    let _ = InvalidateRect(Some(state.hwnd), None, false);
                                }
                            }
                        }
                    }
                    return;
                }

                let Some((step, total)) = state.scroll_metrics() else {
                    return;
                };

                let dpi = state.dpi();
                let mut client = RECT::default();
                unsafe {
                    let _ = GetClientRect(state.hwnd, &mut client);
                }
                let area = content_area(&client, dpi);
                let viewport = (area.bottom - area.top) - scale(TEXT_PADDING, dpi) * 2;

                state.scroll =
                    (state.scroll - notches * step * 3).clamp(0, (total - viewport.max(1)).max(0));

                unsafe {
                    let _ = InvalidateRect(Some(state.hwnd), None, false);
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            // Hover feedback for the folder card: only repaint when the row under
            // the cursor actually changes.
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;

            let changed = with_state_mut(|state| {
                if !state.mouse_tracked && !state.hwnd.0.is_null() {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: state.hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut track);
                    state.mouse_tracked = true;
                }
                if state.pdf_scroll_drag.is_some() {
                    state.drag_pdf_scrollbar_to(x, y);
                    return true;
                }
                if let Some((sx, sy)) = state.right_press {
                    if ((x - sx).abs() >= 4 || (y - sy).abs() >= 4)
                        && (matches!(state.content, Content::Image { .. })
                            || state.pdf_doc.is_some())
                    {
                        state.right_press = None;
                        state.dragging = Some((sx, sy));
                    }
                }
                // Dragging an image/PDF page pans it; the offset is what the
                // cursor moved since the last message.
                if let Some((dx, dy)) = state.dragging {
                    if state.pdf_doc.is_some() {
                        state.pan.0 += x - dx;
                        state.scroll = state.scroll.saturating_sub(y - dy);
                        state.clamp_pdf_view();
                        state.sync_pdf_active();
                        state.ensure_pdf_pages();
                    } else {
                        state.pan = (state.pan.0 + (x - dx), state.pan.1 + (y - dy));
                        state.clamp_image_pan();
                    }
                    state.dragging = Some((x, y));
                    unsafe {
                        let _ = InvalidateRect(Some(state.hwnd), None, false);
                    }
                    return true;
                }

                // Dragging across an image moves the corner of its pixel selection.
                if state
                    .image_selection
                    .is_some_and(|selection| selection.dragging)
                {
                    state.update_image_selection(x, y);
                    unsafe {
                        let _ = InvalidateRect(Some(state.hwnd), None, false);
                    }
                    return true;
                }

                // Left-dragging on a PDF page draws a CAD-style marquee: the box
                // is visible only while dragging, and the items under it stay
                // selected after release.
                if let Some(mut marquee) = state.pdf_marquee {
                    if marquee.dragging
                        || (x - marquee.start_screen.0).abs() >= 4
                        || (y - marquee.start_screen.1).abs() >= 4
                    {
                        if let Some(point) = state.pdf_page_point_clamped(marquee.page, x, y) {
                            if !marquee.dragging {
                                marquee.dragging = true;
                                state.pdf_content = None;
                            }
                            marquee.current = point;
                            state.pdf_content = state.pdf_selection_for_marquee(&marquee);
                            state.pdf_marquee = Some(marquee);
                            unsafe {
                                let _ = InvalidateRect(Some(state.hwnd), None, false);
                            }
                            return true;
                        }
                    }
                }

                // Dragging across text moves the far end of the selection.
                if state
                    .selection
                    .map(|selection| selection.dragging)
                    .unwrap_or(false)
                {
                    let hdc = unsafe { GetDC(Some(state.hwnd)) };
                    if !hdc.0.is_null() {
                        unsafe {
                            if let Some(pos) = state.hit_test(hdc, x, y) {
                                if let Some(selection) = state.selection.as_mut() {
                                    selection.focus = pos;
                                }
                            }
                            let _ = ReleaseDC(Some(state.hwnd), hdc);
                            let _ = InvalidateRect(Some(state.hwnd), None, false);
                        }
                    }
                    return true;
                }

                let tip = state.header_tip_at(x, y);
                state.set_header_tip_region(tip);

                let header_hit = state.header_action_at(x, y);
                if header_hit != state.header_hover {
                    state.header_hover = header_hit;
                    unsafe {
                        let _ = InvalidateRect(Some(state.hwnd), None, false);
                    }
                    return true;
                }

                if !matches!(
                    state.content,
                    Content::Folder { .. } | Content::Archive { .. }
                ) {
                    return false;
                }

                let hovered = state.rows.iter().position(|row| {
                    x >= row.left && x < row.right && y >= row.top && y < row.bottom
                });
                if hovered == state.hover {
                    return false;
                }
                state.hover = hovered;
                unsafe {
                    let _ = InvalidateRect(Some(state.hwnd), None, false);
                }
                true
            })
            .unwrap_or(false);

            if !changed {
                return LRESULT(0);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let repaint = with_state_mut(|state| {
                state.mouse_tracked = false;
                state.hide_header_tooltip();
                let had_hover = state.header_hover.take().is_some();
                if state.hover.take().is_some() {
                    return true;
                }
                had_hover
            })
            .unwrap_or(false);
            if repaint {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut repaint = false;
            let mut start_drag = false;
            let mut toggle_maximized = false;
            with_state_mut(|state| {
                state.hide_header_tooltip();
                if let Some(action) = state.header_action_at(x, y) {
                    state.last_header_click = None;
                    state.run_header_action(action);
                    repaint = true;
                    return;
                }
                if state.header_drag_at(x, y) {
                    let now = Instant::now();
                    let double_click = state.last_header_click.is_some_and(|(at, lx, ly)| {
                        now.duration_since(at)
                            <= Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() }))
                            && (lx - x).abs() <= 4
                            && (ly - y).abs() <= 4
                    });
                    if double_click {
                        state.last_header_click = None;
                        toggle_maximized = true;
                        return;
                    }
                    state.last_header_click = Some((now, x, y));
                    start_drag = true;
                    return;
                }
                state.last_header_click = None;
                if state.pdf.is_some() {
                    if state.begin_pdf_scrollbar_drag(x, y) {
                        repaint = true;
                        return;
                    }
                    state.focus_pdf_page_at(x, y);
                    let count = match state.last_click {
                        Some((at, lx, ly, count))
                            if at.elapsed().as_millis() < 400
                                && (lx - x).abs() <= 4
                                && (ly - y).abs() <= 4 =>
                        {
                            (count + 1).min(3)
                        }
                        _ => 1,
                    };
                    state.last_click = Some((Instant::now(), x, y, count));
                    if let Some((page, point)) = state.pdf_page_point_at(x, y) {
                        state.pdf_marquee = Some(PdfMarquee {
                            page,
                            start: point,
                            current: point,
                            start_screen: (x, y),
                            dragging: false,
                        });
                        unsafe {
                            let _ = SetCapture(state.hwnd);
                        }
                    } else {
                        state.pdf_marquee = None;
                        state.pdf_content = None;
                    }
                    repaint = true;
                    return;
                }
                if matches!(state.content, Content::Folder { .. }) {
                    if state.begin_pdf_scrollbar_drag(x, y) {
                        repaint = true;
                        return;
                    }
                    let hit = state
                        .rows
                        .iter()
                        .find(|row| {
                            x >= row.left && x < row.right && y >= row.top && y < row.bottom
                        })
                        .map(|row| row.index);
                    state.folder_press = hit.map(|index| FolderPress { index });
                    repaint = true;
                    return;
                }
                if matches!(state.content, Content::Image { .. }) {
                    // Left drag selects a rectangle of the picture; panning
                    // moved to the right button.
                    if state.begin_image_selection(x, y) {
                        unsafe {
                            let _ = SetCapture(state.hwnd);
                        }
                    }
                    repaint = true;
                    return;
                }
                if matches!(state.content, Content::Text { .. })
                    && state.begin_pdf_scrollbar_drag(x, y)
                {
                    repaint = true;
                    return;
                }
                if !matches!(state.content, Content::Text { .. }) {
                    return;
                }

                let hdc = unsafe { GetDC(Some(state.hwnd)) };
                if hdc.0.is_null() {
                    return;
                }
                let pos = unsafe { state.hit_test(hdc, x, y) };
                unsafe {
                    let _ = ReleaseDC(Some(state.hwnd), hdc);
                }
                let Some(pos) = pos else { return };

                // Count consecutive clicks in the same spot: the window class
                // does not ask Windows for WM_LBUTTONDBLCLK, so it is counted
                // here instead.
                let count = match state.last_click {
                    Some((at, lx, ly, count))
                        if at.elapsed().as_millis() < 400
                            && (lx - x).abs() <= 4
                            && (ly - y).abs() <= 4 =>
                    {
                        (count + 1).min(3)
                    }
                    _ => 1,
                };
                state.last_click = Some((Instant::now(), x, y, count));

                // One click starts a drag, two take the word, three the line.
                let (anchor, focus) = match count {
                    2 => state.word_at(pos).unwrap_or((pos, pos)),
                    3 => state.line_at(pos).unwrap_or((pos, pos)),
                    _ => (pos, pos),
                };
                state.selection = Some(Selection {
                    anchor,
                    focus,
                    dragging: count == 1,
                });
                if count == 1 {
                    unsafe {
                        let _ = SetCapture(state.hwnd);
                    }
                }
                repaint = true;
            });
            if toggle_maximized {
                toggle_maximize();
                return LRESULT(0);
            }
            if start_drag {
                unsafe {
                    let _ = ReleaseCapture();
                    let _ = SendMessageW(
                        hwnd,
                        WM_NCLBUTTONDOWN,
                        Some(WPARAM(HTCAPTION as usize)),
                        Some(LPARAM(0)),
                    );
                }
            } else if repaint {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let armed = with_state_mut(|state| {
                state.hide_header_tooltip();
                if state.header_action_at(x, y).is_some() || state.header_drag_at(x, y) {
                    return false;
                }
                // Hold the right button and drag to pan; release without
                // moving and the content menu opens instead.
                state.right_press = Some((x, y));
                unsafe {
                    let _ = SetCapture(state.hwnd);
                }
                true
            })
            .unwrap_or(false);
            if armed {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, message, wparam, lparam)
            }
        }
        WM_RBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let action = with_state_mut(|state| {
                state.hide_header_tooltip();
                if state.dragging.take().is_some() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    return 1u8;
                }
                if state.right_press.take().is_some() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    return 2u8;
                }
                0u8
            })
            .unwrap_or(0);
            match action {
                1 => return LRESULT(0),
                2 => {
                    with_state_mut(State::show_content_menu);
                    return LRESULT(0);
                }
                _ => {}
            }
            let show_menu =
                with_state_mut(|state| state.header_drag_at(x, y) && state.path.is_some())
                    .unwrap_or(false);
            if show_menu {
                with_state_mut(State::show_header_menu);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;

            let was_scrollbar_drag = with_state_mut(|state| {
                if state.pdf_scroll_drag.take().is_some() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if was_scrollbar_drag {
                return LRESULT(0);
            }

            let package_click = with_state_mut(|state| {
                let Content::PluginPackage { summary, .. } = &state.content else {
                    return false;
                };
                if summary.installed {
                    return false;
                }
                let button = state.package_button;
                x >= button.left && x < button.right && y >= button.top && y < button.bottom
            })
            .unwrap_or(false);
            if package_click {
                with_state_mut(State::install_package);
                return LRESULT(0);
            }

            // Folder grid: a plain click on a cell falls through to the
            // existing click-to-open row handler below.
            let folder_gesture = with_state_mut(|state| {
                if !matches!(state.content, Content::Folder { .. }) {
                    return 0u8;
                }
                if let Some(press) = state.folder_press.take() {
                    let inside = state.rows.iter().any(|row| {
                        row.index == press.index
                            && x >= row.left
                            && x < row.right
                            && y >= row.top
                            && y < row.bottom
                    });
                    return if inside { 0 } else { 1 };
                }
                0u8
            })
            .unwrap_or(0);
            if folder_gesture == 1 {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }

            let was_image_drag = with_state_mut(|state| {
                if state
                    .image_selection
                    .is_some_and(|selection| selection.dragging)
                {
                    state.finish_image_selection();
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    return true;
                }
                false
            })
            .unwrap_or(false);
            if was_image_drag {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }

            // Releasing a PDF left-button gesture: a drag keeps the marquee's
            // selection (the box itself disappears), a plain click selects
            // a glyph/word/line or an embedded image.
            let was_pdf = with_state_mut(|state| {
                let Some(mut marquee) = state.pdf_marquee.take() else {
                    return false;
                };
                if marquee.dragging {
                    if let Some(point) = state.pdf_page_point_clamped(marquee.page, x, y) {
                        marquee.current = point;
                        state.pdf_content = state.pdf_selection_for_marquee(&marquee);
                    }
                } else if let Some(index) = state.pdf_glyph_at(x, y) {
                    let count = state.last_click.map(|(_, _, _, c)| c).unwrap_or(1);
                    let (anchor, focus) = match count {
                        2 => state.pdf_word_at(index).unwrap_or((index, index)),
                        3 => state.pdf_line_at(index).unwrap_or((index, index)),
                        _ => (index, index),
                    };
                    let glyphs: Vec<usize> = state
                        .pdf_text
                        .as_ref()
                        .map(|text| {
                            let total = text.glyphs.len();
                            if total == 0 {
                                Vec::new()
                            } else {
                                let lo = anchor.min(focus).min(total - 1);
                                let hi = anchor.max(focus).min(total - 1);
                                (lo..=hi).collect()
                            }
                        })
                        .unwrap_or_default();
                    if glyphs.is_empty() {
                        state.pdf_content = None;
                    } else {
                        state.pdf_content = Some(PdfContentSelection {
                            page: marquee.page,
                            glyphs,
                            images: Vec::new(),
                            marquee_rect: None,
                        });
                    }
                } else if let Some((page, index)) = state.pdf_image_at(x, y) {
                    state.pdf_content = Some(PdfContentSelection {
                        page,
                        glyphs: Vec::new(),
                        images: vec![index],
                        marquee_rect: None,
                    });
                } else {
                    state.pdf_content = None;
                }
                unsafe {
                    let _ = ReleaseCapture();
                }
                true
            })
            .unwrap_or(false);
            if was_pdf {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }

            // Finishing a text drag ends the selection gesture, not a folder row
            // click.
            let was_text_drag = with_state_mut(|state| {
                if let Some(selection) = state.selection.as_mut() {
                    if selection.dragging {
                        selection.dragging = false;
                        unsafe {
                            let _ = ReleaseCapture();
                        }
                        return true;
                    }
                }
                false
            })
            .unwrap_or(false);
            if was_text_drag {
                return LRESULT(0);
            }

            // A click that ends a drag belongs to the pan, not to a folder row.
            let was_dragging = with_state_mut(|state| {
                if state.dragging.take().is_some() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if was_dragging {
                return LRESULT(0);
            }

            let action = with_state(|state| {
                state
                    .rows
                    .iter()
                    .find(|row| x >= row.left && x < row.right && y >= row.top && y < row.bottom)
                    .map(|row| row.action.clone())
            })
            .flatten();

            match action {
                Some(RowAction::Enter(name)) => {
                    with_state_mut(|state| {
                        if matches!(state.content, Content::Archive { .. }) {
                            state.archive_enter(&name);
                        } else {
                            state.enter(&name);
                        }
                    });
                }
                Some(RowAction::Open(name)) => {
                    with_state_mut(|state| {
                        if matches!(state.content, Content::Archive { .. }) {
                            state.archive_open(&name);
                        } else {
                            state.open(&name);
                        }
                    });
                }
                None => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                LOADING_TIMER_ID => {
                    with_state_mut(|state| {
                        unsafe {
                            let _ = KillTimer(Some(state.hwnd), LOADING_TIMER_ID);
                        }
                        if matches!(state.content, Content::Loading) {
                            // If the preview was kept hidden waiting for the
                            // first content size, now is when the loading
                            // window becomes visible.
                            state.loading_since = Some(Instant::now() - LOADING_NOTICE_DELAY);
                            state.present();
                        }
                    });
                }
                LOADING_ANIM_TIMER_ID => {
                    with_state_mut(|state| {
                        if matches!(state.content, Content::Loading)
                            && !state.hwnd.0.is_null()
                            && unsafe { IsWindowVisible(state.hwnd).as_bool() }
                        {
                            unsafe {
                                let _ = InvalidateRect(Some(state.hwnd), None, false);
                            }
                        } else {
                            unsafe {
                                let _ = KillTimer(Some(state.hwnd), LOADING_ANIM_TIMER_ID);
                            }
                        }
                    });
                }
                SELECTION_TIMER_ID => selection_tick(),
                TOOLTIP_TIMER_ID => {
                    with_state_mut(State::on_header_tooltip_timer);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with_state_mut(|state| {
                state.pdf_marquee = None;
            });
            LRESULT(0)
        }
        WM_ACTIVATE => {
            // LOWORD is WA_INACTIVE when the window loses the foreground.
            let state = (wparam.0 as u32) & 0xFFFF;
            with_state_mut(|slot| {
                if state != 0 {
                    slot.activated_at = Some(Instant::now());
                    return;
                }

                if crate::config::keep_open() || slot.pinned || slot.topmost {
                    slot.activated_at = None;
                    return;
                }
                let settled = slot
                    .activated_at
                    .map(|at| at.elapsed().as_millis() > FOCUS_GRACE_MS)
                    .unwrap_or(false);
                let foreground = unsafe { GetForegroundWindow() };
                if !settled || foreground == slot.hwnd || foreground.0.is_null() {
                    return;
                }
                if crate::hook::is_explorer_window(foreground)
                    || crate::selection::is_file_manager_window(foreground)
                {
                    // Clicking back to Explorer resumes following its selection
                    // instead of treating that as "clicked away".
                    slot.source = Some(foreground.0 as isize);
                    slot.activated_at = None;
                    slot.start_selection_timer();
                    return;
                }
                if office_attaching(slot)
                    || slot.office_host.is_some()
                        && (foreground.0.is_null() || foreground_is_hosted_office(foreground))
                {
                    return;
                }
                slot.close_preview();
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let key = wparam.0 as u16;
            with_state_mut(State::hide_header_tooltip);
            if key == VK_ESCAPE.0 || key == crate::config::trigger_vk() {
                hide();
            } else if key == VK_RETURN.0 {
                with_state_mut(State::open_default);
            } else if key == VK_LEFT.0 {
                // The preview only owns the arrow keys for a multi-selection.
                // Once a single-file preview has focus (e.g. the user clicked
                // in it), arrows must not swap to a neighbouring file.
                with_state_mut(|state| {
                    if crate::config::arrow_nav() && state.batch.len() > 1 {
                        state.step(-1);
                    }
                });
            } else if key == VK_RIGHT.0 {
                with_state_mut(|state| {
                    if crate::config::arrow_nav() && state.batch.len() > 1 {
                        state.step(1);
                    }
                });
            } else if key == VK_BACK.0 {
                // Backspace is the keyboard equivalent of the mouse back
                // button: walk to the previous folder/file or archive folder.
                with_state_mut(State::go_back);
            } else if key == VK_PRIOR.0 || key == VK_NEXT.0 {
                // In a PDF the page keys turn pages; in text they scroll.
                let delta = if key == VK_PRIOR.0 { -1 } else { 1 };
                let paged = with_state_mut(|state| {
                    if state.pdf_doc.is_some() {
                        let area = state.image_view_area();
                        let viewport = (area.bottom - area.top).max(1);
                        state.scroll_pdf_by(delta * (viewport - scale(48, state.dpi())).max(1));
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if !paged {
                    with_state_mut(|state| state.scroll_by_key(key));
                }
            } else if [VK_UP.0, VK_DOWN.0, VK_HOME.0, VK_END.0].contains(&key) {
                with_state_mut(|state| state.scroll_by_key(key));
            } else if [VK_C.0, VK_A.0, VK_E.0, VK_P.0].contains(&key) {
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                if ctrl && shift {
                    if key == VK_C.0 {
                        with_state_mut(|state| {
                            state.copy_current_path();
                            unsafe {
                                let _ = InvalidateRect(Some(state.hwnd), None, false);
                            }
                        });
                    } else if key == VK_E.0 {
                        with_state_mut(|state| {
                            if let Some(path) = state.path.clone() {
                                crate::shell::reveal_in_explorer(&path);
                            }
                        });
                    } else if key == VK_P.0 {
                        with_state_mut(|state| {
                            state.toggle_pin();
                            unsafe {
                                let _ = InvalidateRect(Some(state.hwnd), None, false);
                            }
                        });
                    }
                } else if ctrl && (key == VK_C.0 || key == VK_A.0) {
                    with_state_mut(|state| {
                        if key == VK_A.0 {
                            state.select_all();
                        } else {
                            state.copy_selection();
                        }
                        unsafe {
                            let _ = InvalidateRect(Some(state.hwnd), None, false);
                        }
                    });
                }
            } else if key == VK_F.0 {
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                if ctrl {
                    with_state_mut(State::open_find);
                }
            } else if key == 0x30 || key == 0x31 {
                // `0` fits the picture to the window, `1` shows it at 100%.
                let fit = key == 0x30;
                with_state_mut(|state| {
                    state.set_zoom(fit);
                    unsafe {
                        let _ = InvalidateRect(Some(state.hwnd), None, false);
                    }
                });
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            hide();
            LRESULT(0)
        }
        MSG_TOGGLE => {
            toggle_selection(GetForegroundWindow());
            LRESULT(0)
        }
        MSG_BRIDGE => {
            handle_bridge_result();
            LRESULT(0)
        }
        MSG_CLOSE => {
            hide();
            LRESULT(0)
        }
        MSG_NAV => {
            if crate::config::arrow_nav() {
                let delta = wparam.0 as isize as i32;
                with_state_mut(|state| state.step(delta));
            }
            LRESULT(0)
        }
        MSG_PDF_PAGE => {
            with_state_mut(State::on_pdf_pages_ready);
            LRESULT(0)
        }
        MSG_FOLDER_THUMB => {
            with_state_mut(State::on_folder_thumbs_ready);
            LRESULT(0)
        }
        MSG_OFFICE_MENU => {
            with_state_mut(State::show_office_menu);
            LRESULT(0)
        }
        MSG_OFFICE_GALLERY => {
            with_state_mut(State::open_office_gallery);
            LRESULT(0)
        }
        MSG_RENDERED => {
            with_state_mut(State::apply_pending);
            // Paint outside the state borrow: repainting synchronously from
            // inside `apply_pending` would see the borrowed state and draw only
            // the empty canvas.
            let detached_visible = with_state(|state| {
                state.detached
                    && !state.hwnd.0.is_null()
                    && unsafe { IsWindowVisible(state.hwnd).as_bool() }
            })
            .unwrap_or(false);
            if detached_visible {
                // Paint first, then take focus, then tell the resident window
                // to hide. On Windows 11 DWM will otherwise briefly show the
                // unpainted frame and its border around the handoff window.
                repaint_now(hwnd);
                let activate = with_state_mut(|state| {
                    if state.detached && !state.detached_activated {
                        state.detached_activated = true;
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if activate {
                    activate_preview(hwnd);
                }
                // Tell the resident window this replacement has painted its
                // first frame so it can hide itself; it kept the preview alive
                // (and pinned) until now, without waiting on this thread.
                let parent = with_state_mut(|state| std::mem::replace(&mut state.detach_parent, 0))
                    .unwrap_or(0);
                if parent != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(parent as *mut c_void)),
                            MSG_DETACHED_READY,
                            WPARAM(hwnd.0 as usize),
                            LPARAM(0),
                        );
                    }
                }
            }
            LRESULT(0)
        }
        MSG_DETACHED_READY => {
            let hide =
                with_state(|state| state.awaiting_detach && !state.detached).unwrap_or(false);
            if hide {
                with_state_mut(State::close_preview);
                crate::log::write("固定预览已分离为独立窗口，原窗口隐藏");
            }
            LRESULT(0)
        }
        MSG_FIND_OPEN => {
            with_state_mut(State::open_find);
            LRESULT(0)
        }
        MSG_FIND_CLOSE => {
            with_state_mut(State::close_find);
            LRESULT(0)
        }
        MSG_FIND_STEP => {
            let delta = wparam.0 as isize as i32;
            with_state_mut(|state| state.step_find(delta));
            LRESULT(0)
        }
        MSG_OPEN => {
            with_state_mut(State::open_default);
            LRESULT(0)
        }
        MSG_FIND_RESULT => {
            with_state_mut(State::on_pdf_find_result);
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let device = HDC(wparam.0 as *mut c_void);
            let palette = theme::current();
            unsafe {
                SetTextColor(device, palette.body_fg);
                SetBkColor(device, palette.code_bg);
            }
            edit_background_brush(palette.code_bg)
        }
        crate::tray::WM_TRAY => {
            crate::tray::handle_message(hwnd, lparam);
            LRESULT(0)
        }
        WM_COMMAND => {
            let low = wparam.0 & 0xFFFF;
            let high = (wparam.0 >> 16) & 0xFFFF;
            if low == ID_FIND_EDIT && high == EN_CHANGE as usize {
                let text = edit_text(find_edit());
                with_state_mut(|state| state.on_find_changed(text));
                return LRESULT(0);
            }

            match low {
                crate::tray::ID_QUIT => unsafe {
                    crate::log::write("托盘菜单退出");
                    let _ = DestroyWindow(hwnd);
                },
                crate::tray::ID_SETTINGS => crate::settings::open(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            crate::log::write("预览窗销毁");
            uninstall_office_wheel_hook();
            crate::tray::remove(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            // Windows switched between light and dark: only relevant while the
            // preview is following the system setting rather than a one-off
            // title-bar override.
            let overridden = with_state(|state| state.theme_override.is_some()).unwrap_or(false);
            if !overridden
                && crate::config::current().theme == Theme::System
                && crate::theme::apply(Theme::System)
            {
                repaint_now(hwnd);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}
