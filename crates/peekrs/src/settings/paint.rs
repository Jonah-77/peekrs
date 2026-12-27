use super::*;

pub(crate) unsafe fn draw_client(hwnd: HWND, hdc: HDC) {
    let Some((
        dpi,
        page,
        focus_row,
        hovered,
        keyboard,
        fonts,
        update_ui,
        plugin_ui,
        plugin_scroll,
        diagnostic_note,
    )) = with_state(|state| {
        (
            state.dpi,
            state.page,
            state.focus_row,
            state.hovered,
            state.keyboard,
            state.fonts,
            state.update_ui.clone(),
            state.plugin_ui.clone(),
            state.plugin_scroll,
            state.diagnostic_note,
        )
    })
    else {
        return;
    };
    let palette = theme::current();
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    if client.right <= 0 || client.bottom <= 0 {
        return;
    }

    fill_rect(hdc, &client, palette.canvas);

    let sidebar = RECT {
        left: 0,
        top: 0,
        right: scale(SIDEBAR_W, dpi),
        bottom: client.bottom,
    };
    fill_rect(hdc, &sidebar, palette.background);
    let divider = RECT {
        left: sidebar.right - 1,
        top: 0,
        right: sidebar.right,
        bottom: client.bottom,
    };
    fill_rect(hdc, &divider, palette.rule);

    let mut hits: Vec<(Hit, RECT)> = Vec::new();

    // Navigation list.
    let nav_left = scale(14, dpi);
    let nav_right = sidebar.right - scale(14, dpi);
    let mut nav_y = scale(24, dpi);
    let nav_h = scale(42, dpi);
    for item in Page::ALL {
        let rect = RECT {
            left: nav_left,
            top: nav_y,
            right: nav_right,
            bottom: nav_y + nav_h,
        };
        let active = item == page;
        let hover = hovered == Some(Hit::Nav(item));
        if active {
            fill_round_rect(hdc, &rect, scale(10, dpi), active_bg());
        } else if hover {
            fill_round_rect(hdc, &rect, scale(10, dpi), hover_bg());
        }
        let color = if active {
            palette.accent
        } else {
            palette.body_fg
        };
        let icon_size = scale(16, dpi);
        draw_nav_icon(
            hdc,
            item,
            rect.left + scale(16, dpi),
            rect.top + (nav_h - icon_size) / 2,
            icon_size,
            color,
            dpi,
        );
        let mut label_rect = RECT {
            left: rect.left + scale(44, dpi),
            top: rect.top,
            right: rect.right - scale(8, dpi),
            bottom: rect.bottom,
        };
        draw_text(
            hdc,
            item.label(),
            &mut label_rect,
            if active { fonts.option } else { fonts.body },
            color,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        hits.push((Hit::Nav(item), rect));
        nav_y += nav_h + scale(6, dpi);
    }

    // Sidebar brand block at the bottom, like QcClip's.
    let brand_size = scale(32, dpi);
    let brand_top = client.bottom - scale(22, dpi) - scale(54, dpi);
    let chip = RECT {
        left: scale(20, dpi),
        top: brand_top + (scale(54, dpi) - brand_size) / 2,
        right: scale(20, dpi) + brand_size,
        bottom: brand_top + (scale(54, dpi) - brand_size) / 2 + brand_size,
    };
    draw_app_mark(hdc, &chip, dpi, &fonts);
    let mut brand_rect = RECT {
        left: chip.right + scale(10, dpi),
        top: brand_top + scale(6, dpi),
        right: sidebar.right - scale(10, dpi),
        bottom: brand_top + scale(28, dpi),
    };
    draw_text(
        hdc,
        "peekrs",
        &mut brand_rect,
        fonts.brand,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let mut version_rect = RECT {
        left: brand_rect.left,
        top: brand_top + scale(29, dpi),
        right: sidebar.right - scale(10, dpi),
        bottom: brand_top + scale(48, dpi),
    };
    draw_text(
        hdc,
        &format!("v{}", env!("CARGO_PKG_VERSION")),
        &mut version_rect,
        fonts.hint,
        palette.dim_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );

    // Right pane heading.
    let pane_left = scale(SIDEBAR_W, dpi) + scale(PANE_PAD, dpi);
    let pane_right = client.right - scale(PANE_PAD, dpi);
    let mut title_rect = RECT {
        left: pane_left,
        top: scale(24, dpi),
        right: pane_right,
        bottom: scale(56, dpi),
    };
    draw_text(
        hdc,
        page.title(),
        &mut title_rect,
        fonts.page_title,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let mut subtitle_rect = RECT {
        left: pane_left,
        top: scale(58, dpi),
        right: pane_right,
        bottom: scale(78, dpi),
    };
    draw_text(
        hdc,
        page.subtitle(),
        &mut subtitle_rect,
        fonts.hint,
        palette.dim_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Right pane card.
    let card_left = pane_left;
    let card_right = pane_right;
    let card_top = scale(CARD_TOP, dpi);
    if page == Page::About {
        draw_about(
            hdc,
            &fonts,
            dpi,
            card_left,
            card_top,
            card_right,
            palette,
            hovered,
            keyboard,
            focus_row,
            &update_ui,
            diagnostic_note,
            &mut hits,
        );
    } else if page == Page::Help {
        draw_help(hdc, &fonts, dpi, card_left, card_top, card_right, palette);
    } else if page == Page::Plugins {
        let metrics = draw_plugins(
            hdc,
            &fonts,
            dpi,
            card_left,
            card_top,
            card_right,
            palette,
            hovered,
            &plugin_ui,
            plugin_scroll,
            &mut hits,
        );
        let scroll_changed = metrics.scroll != plugin_scroll;
        with_state_mut(|state| {
            state.plugin_scroll = metrics.scroll;
            state.plugin_scroll_max = metrics.max_scroll;
            state.plugin_viewport = metrics.viewport;
            state.plugin_scrollbar = metrics.track;
            state.plugin_scrollbar_thumb = metrics.thumb;
        });
        if scroll_changed {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    } else {
        let page_rows = rows(page);
        let action_h = scale(64, dpi);
        let has_reset = page == Page::General;
        let row_left = card_left + scale(24, dpi);
        let row_right = card_right - scale(24, dpi);
        let option_right = card_right - scale(22, dpi);
        let mut row_heights = Vec::with_capacity(page_rows.len());
        let mut row_text_rights = Vec::with_capacity(page_rows.len());
        let mut row_hint_heights = Vec::with_capacity(page_rows.len());
        for row in &page_rows {
            let option_rects = layout_segments(hdc, row, &fonts, dpi, option_right, 0);
            let group_left = option_rects
                .first()
                .map(|rect| rect.left)
                .unwrap_or(row_right);
            let text_right = (group_left - scale(18, dpi)).max(row_left + scale(120, dpi));
            let text_width = (text_right - row_left).max(1);
            let hint_h =
                measure_wrapped_height(hdc, row.hint, fonts.hint, text_width).max(scale(16, dpi));
            let needed = scale(18, dpi) + scale(24, dpi) + scale(4, dpi) + hint_h + scale(14, dpi);
            row_heights.push(needed.max(scale(ROW_H, dpi)));
            row_text_rights.push(text_right);
            row_hint_heights.push(hint_h);
        }
        let rows_total: i32 = row_heights.iter().sum();
        let card_bottom = card_top
            + scale(10, dpi)
            + rows_total
            + if has_reset { action_h } else { 0 }
            + scale(6, dpi);
        let card = RECT {
            left: card_left,
            top: card_top,
            right: card_right,
            bottom: card_bottom,
        };
        fill_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.background);
        stroke_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.rule);

        let config = config::current();
        let mut y = card_top + scale(8, dpi);
        for (index, row) in page_rows.iter().enumerate() {
            let row_h = row_heights[index];
            let text_right = row_text_rights[index];
            let hint_h = row_hint_heights[index];
            let center_y = y + row_h / 2;
            let option_rects = layout_segments(hdc, row, &fonts, dpi, option_right, center_y);
            let content_h = scale(24, dpi) + scale(4, dpi) + hint_h;
            let content_top = y + ((row_h - content_h) / 2).max(scale(12, dpi));

            let mut title = RECT {
                left: row_left,
                top: content_top,
                right: text_right,
                bottom: content_top + scale(24, dpi),
            };
            draw_text(
                hdc,
                row.label,
                &mut title,
                fonts.section,
                palette.title_fg,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            let hint_top = content_top + scale(24, dpi) + scale(4, dpi);
            let mut hint = RECT {
                left: row_left,
                top: hint_top,
                right: text_right,
                bottom: hint_top + hint_h,
            };
            draw_text(
                hdc,
                row.hint,
                &mut hint,
                fonts.hint,
                palette.dim_fg,
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );

            if let (Some(first), Some(last)) = (option_rects.first(), option_rects.last()) {
                let pad = scale(3, dpi);
                let group = RECT {
                    left: first.left - pad,
                    top: first.top - pad,
                    right: last.right + pad,
                    bottom: last.bottom + pad,
                };
                fill_round_rect(hdc, &group, scale(10, dpi), group_bg());
                stroke_round_rect(hdc, &group, scale(10, dpi), palette.rule);

                for ((label, choice), rect) in row.options.iter().zip(option_rects.iter()) {
                    let selected = is_selected(&config, *choice);
                    let is_hovered = hovered == Some(Hit::Option(*choice));
                    if selected {
                        fill_round_rect(hdc, rect, scale(8, dpi), fill_accent());
                    } else if is_hovered {
                        fill_round_rect(hdc, rect, scale(8, dpi), option_hover_bg());
                    }
                    let color = if selected { WHITE } else { palette.body_fg };
                    let mut label_rect = *rect;
                    draw_text(
                        hdc,
                        label,
                        &mut label_rect,
                        if selected { fonts.option } else { fonts.body },
                        color,
                        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
                    );
                    hits.push((Hit::Option(*choice), *rect));
                }

                if keyboard && index == focus_row {
                    let ring = RECT {
                        left: group.left - scale(2, dpi),
                        top: group.top - scale(2, dpi),
                        right: group.right + scale(2, dpi),
                        bottom: group.bottom + scale(2, dpi),
                    };
                    stroke_round_rect(hdc, &ring, scale(11, dpi), palette.accent);
                }
            }

            if index + 1 < page_rows.len() {
                let separator = RECT {
                    left: card_left + scale(24, dpi),
                    top: y + row_h,
                    right: card_right - scale(24, dpi),
                    bottom: y + row_h + 1,
                };
                fill_rect(hdc, &separator, palette.rule);
            }
            y += row_h;
        }

        if has_reset {
            let line = RECT {
                left: card_left + scale(24, dpi),
                top: y,
                right: card_right - scale(24, dpi),
                bottom: y + 1,
            };
            fill_rect(hdc, &line, palette.rule);
            let row_left = card_left + scale(24, dpi);
            let row_right = card_right - scale(22, dpi);
            let button_label = "恢复默认";
            let button_w = measure_text(hdc, button_label, fonts.body) + scale(30, dpi);
            let button_h = scale(30, dpi);
            let button_top = y + (action_h - button_h) / 2;
            let button = RECT {
                left: row_right - button_w,
                top: button_top,
                right: row_right,
                bottom: button_top + button_h,
            };
            let text_right = (button.left - scale(14, dpi)).max(row_left + scale(80, dpi));
            let mut label = RECT {
                left: row_left,
                top: y + scale(11, dpi),
                right: text_right,
                bottom: y + scale(33, dpi),
            };
            draw_text(
                hdc,
                "恢复默认设置",
                &mut label,
                fonts.section,
                palette.title_fg,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            let mut hint = RECT {
                left: row_left,
                top: y + scale(34, dpi),
                right: text_right,
                bottom: y + scale(55, dpi),
            };
            draw_text(
                hdc,
                "把预览与常规设置全部恢复为初始值",
                &mut hint,
                fonts.hint,
                palette.dim_fg,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            let reset_hover = hovered == Some(Hit::ResetDefaults);
            fill_round_rect(
                hdc,
                &button,
                scale(9, dpi),
                if reset_hover { active_bg() } else { group_bg() },
            );
            stroke_round_rect(hdc, &button, scale(9, dpi), palette.rule);
            let mut button_text = button;
            draw_text(
                hdc,
                button_label,
                &mut button_text,
                fonts.body,
                palette.body_fg,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            hits.push((Hit::ResetDefaults, button));
        }
    }

    with_state_mut(|state| state.hits = hits);
}
