use super::*;

pub(crate) unsafe fn layout_segments(
    hdc: HDC,
    row: &Row,
    fonts: &Fonts,
    dpi: u32,
    right: i32,
    center_y: i32,
) -> Vec<RECT> {
    let option_h = scale(28, dpi);
    let min_w = scale(46, dpi);
    let text_pad = scale(12, dpi);
    let gap = scale(2, dpi);
    let group_pad = scale(3, dpi);
    let widths: Vec<i32> = row
        .options
        .iter()
        .map(|(label, _)| (measure_text(hdc, label, fonts.option) + text_pad * 2).max(min_w))
        .collect();
    let total =
        widths.iter().sum::<i32>() + gap * (widths.len().saturating_sub(1) as i32) + group_pad * 2;
    let mut x = right - total + group_pad;
    let top = center_y - option_h / 2;
    let mut rects = Vec::with_capacity(widths.len());
    for width in widths {
        rects.push(RECT {
            left: x,
            top,
            right: x + width,
            bottom: top + option_h,
        });
        x += width + gap;
    }
    rects
}

pub(crate) fn intersect_rect(a: &RECT, b: &RECT) -> Option<RECT> {
    let rect = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (rect.right > rect.left && rect.bottom > rect.top).then_some(rect)
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_plugin_item(
    hdc: HDC,
    fonts: &Fonts,
    dpi: u32,
    left: i32,
    top: i32,
    right: i32,
    viewport: &RECT,
    palette: &theme::Palette,
    hovered: Option<Hit>,
    plugin_ui: &PluginUi,
    index: usize,
    hits: &mut Vec<(Hit, RECT)>,
) -> i32 {
    let Some(plugin) = plugin_ui.plugins.get(index) else {
        return 0;
    };
    let card_pad_x = scale(12, dpi);
    let card_pad_y = scale(10, dpi);
    let badge_size = scale(32, dpi);
    let button_w = scale(84, dpi);
    let secondary_w = scale(64, dpi);
    let button_gap = scale(8, dpi);
    let button_h = scale(30, dpi);
    let title_h = scale(20, dpi);
    let hint_min_h = scale(16, dpi);
    let line_gap = scale(2, dpi);
    let item_gap = scale(6, dpi);

    let installed = plugin_ui.installed.get(&plugin.id);
    let pending = plugin_ui.pending.get(&plugin.id);
    let removing = plugin_ui.removing.contains(&plugin.id);
    let asset = plugin_ui.assets.iter().find(|asset| asset.id == plugin.id);
    let latest = asset.map(|asset| asset.version.as_str());
    let active = !plugin.bundled && plugin_ui.active.as_deref() == Some(plugin.id.as_str());
    let show_uninstall = !plugin.bundled && installed.is_some() && !active && !removing;

    let (button_label, button_enabled, primary) = if plugin.bundled {
        ("", false, false)
    } else if active {
        ("处理中…", false, false)
    } else if removing || pending.is_some() {
        ("等待自动重启", false, false)
    } else if let Some(asset) = asset {
        let label = match installed {
            None => "安装",
            Some(current) if crate::update::is_newer(&asset.version, current) => "更新",
            Some(_) => "重新安装",
        };
        (label, true, true)
    } else if plugin_ui.checking {
        ("检查中…", false, false)
    } else {
        ("不可用", false, false)
    };

    let meta_text = if plugin.bundled {
        format!("v{} · 默认内置", env!("CARGO_PKG_VERSION"))
    } else if active {
        "正在下载、校验并安装…".to_string()
    } else if removing {
        match installed {
            Some(current) => format!("v{current} · 重启后卸载"),
            None => "等待自动重启卸载".to_string(),
        }
    } else if let Some(version) = pending {
        format!("v{version} 已就绪，确定后自动重启生效")
    } else {
        match (installed, latest) {
            (Some(current), Some(latest)) if crate::update::is_newer(latest, current) => {
                format!("v{current} · 可更新至 v{latest}")
            }
            (Some(current), Some(_)) => format!("v{current} · 已是最新"),
            (Some(current), None) => format!("v{current} · 已安装"),
            (None, Some(latest)) => format!("未安装 · 最新 v{latest}"),
            (None, None) => "未安装 · 尚未检查".to_string(),
        }
    };

    let text_left = left + card_pad_x + badge_size + scale(10, dpi);
    let text_right = if plugin.bundled {
        right - card_pad_x
    } else {
        let buttons_w = if show_uninstall {
            button_w + button_gap + secondary_w
        } else {
            button_w
        };
        right - card_pad_x - buttons_w - scale(10, dpi)
    };
    let text_w = (text_right - text_left).max(scale(80, dpi));
    let formats_text = if plugin.formats.is_empty() {
        "支持格式见插件说明".to_string()
    } else {
        format!("支持 {}", plugin.formats)
    };
    let formats_h = measure_wrapped_height(hdc, &formats_text, fonts.hint, text_w).max(hint_min_h);
    let (description_text, description_color) = match plugin_ui.notes.get(&plugin.id) {
        Some(PluginNote::Ok(message)) => (message.as_str(), success_fg()),
        Some(PluginNote::Error(message)) => (message.as_str(), error_fg()),
        None => (plugin.description.as_str(), palette.dim_fg),
    };
    let description_h = if description_text.is_empty() {
        hint_min_h
    } else {
        measure_wrapped_height(hdc, description_text, fonts.hint, text_w).max(hint_min_h)
    };
    let text_h = title_h + line_gap + formats_h + line_gap + description_h;
    let card_h = (card_pad_y + text_h.max(badge_size) + card_pad_y).max(scale(80, dpi));
    let card = RECT {
        left,
        top,
        right,
        bottom: top + card_h,
    };
    let waiting = active || pending.is_some() || removing;
    let card_bg = if waiting { active_bg() } else { group_bg() };
    fill_round_rect(hdc, &card, scale(10, dpi), card_bg);
    stroke_round_rect(
        hdc,
        &card,
        scale(10, dpi),
        if waiting {
            palette.accent
        } else {
            palette.rule
        },
    );

    // Letter badge: solid blue for bundled or installed plugins, soft for ones
    // that still need to be installed.
    let badge = RECT {
        left: left + card_pad_x,
        top: top + (card_h - badge_size) / 2,
        right: left + card_pad_x + badge_size,
        bottom: top + (card_h - badge_size) / 2 + badge_size,
    };
    let solid_badge = plugin.bundled || installed.is_some() || removing;
    if solid_badge {
        fill_round_rect(hdc, &badge, scale(9, dpi), fill_accent());
    } else {
        fill_round_rect(hdc, &badge, scale(9, dpi), active_bg());
        stroke_round_rect(hdc, &badge, scale(9, dpi), palette.rule);
    }
    let initial = plugin
        .name
        .chars()
        .next()
        .and_then(|ch| ch.to_uppercase().next())
        .unwrap_or('P')
        .to_string();
    let mut initial_rect = badge;
    draw_text(
        hdc,
        &initial,
        &mut initial_rect,
        fonts.section,
        if solid_badge { WHITE } else { palette.accent },
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );

    let text_top = top + ((card_h - text_h) / 2).max(card_pad_y);
    let name_w = measure_text(hdc, &plugin.name, fonts.section);
    let mut title = RECT {
        left: text_left,
        top: text_top,
        right: (text_left + name_w + scale(4, dpi)).min(text_right),
        bottom: text_top + title_h,
    };
    draw_text(
        hdc,
        &plugin.name,
        &mut title,
        fonts.section,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let meta_left = (text_left + name_w + scale(10, dpi)).min(text_right);
    let mut meta = RECT {
        left: meta_left,
        top: text_top,
        right: text_right,
        bottom: text_top + title_h,
    };
    draw_text(
        hdc,
        &meta_text,
        &mut meta,
        fonts.hint,
        if plugin.bundled || active || pending.is_some() || removing {
            palette.accent
        } else {
            palette.dim_fg
        },
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let formats_top = text_top + title_h + line_gap;
    let mut formats = RECT {
        left: text_left,
        top: formats_top,
        right: text_right,
        bottom: formats_top + formats_h,
    };
    draw_text(
        hdc,
        &formats_text,
        &mut formats,
        fonts.hint,
        palette.body_fg,
        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
    );

    let description_top = formats_top + formats_h + line_gap;
    let mut description = RECT {
        left: text_left,
        top: description_top,
        right: text_right,
        bottom: description_top + description_h,
    };
    draw_text(
        hdc,
        description_text,
        &mut description,
        fonts.hint,
        description_color,
        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
    );

    if !plugin.bundled {
        let button = RECT {
            left: right - card_pad_x - button_w,
            top: top + (card_h - button_h) / 2,
            right: right - card_pad_x,
            bottom: top + (card_h - button_h) / 2 + button_h,
        };
        let hover = button_enabled && hovered == Some(Hit::PluginAction(index));
        let button_bg = if !button_enabled {
            group_bg()
        } else if primary {
            fill_accent()
        } else if hover {
            active_bg()
        } else {
            group_bg()
        };
        fill_round_rect(hdc, &button, scale(8, dpi), button_bg);
        if !button_enabled {
            stroke_round_rect(hdc, &button, scale(8, dpi), palette.rule);
        }
        let mut button_text = button;
        draw_text(
            hdc,
            button_label,
            &mut button_text,
            fonts.body,
            if !button_enabled {
                palette.dim_fg
            } else if primary {
                WHITE
            } else {
                palette.body_fg
            },
            DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        if button_enabled {
            if let Some(visible) = intersect_rect(&button, viewport) {
                hits.push((Hit::PluginAction(index), visible));
            }
        }

        if show_uninstall {
            let secondary = RECT {
                left: button.left - button_gap - secondary_w,
                top: button.top,
                right: button.left - button_gap,
                bottom: button.bottom,
            };
            let hover = hovered == Some(Hit::PluginUninstall(index));
            let secondary_bg = if hover { danger_bg() } else { group_bg() };
            fill_round_rect(hdc, &secondary, scale(8, dpi), secondary_bg);
            stroke_round_rect(
                hdc,
                &secondary,
                scale(8, dpi),
                if hover { error_fg() } else { palette.rule },
            );
            let mut secondary_text = secondary;
            draw_text(
                hdc,
                "卸载",
                &mut secondary_text,
                fonts.body,
                if hover { error_fg() } else { palette.body_fg },
                DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            if let Some(visible) = intersect_rect(&secondary, viewport) {
                hits.push((Hit::PluginUninstall(index), visible));
            }
        }
    }

    card_h + item_gap
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_plugins(
    hdc: HDC,
    fonts: &Fonts,
    dpi: u32,
    left: i32,
    top: i32,
    right: i32,
    palette: &theme::Palette,
    hovered: Option<Hit>,
    plugin_ui: &PluginUi,
    scroll: i32,
    hits: &mut Vec<(Hit, RECT)>,
) -> PluginScrollMetrics {
    let pad_x = scale(16, dpi);
    let pad_y = scale(14, dpi);
    let card = RECT {
        left,
        top,
        right,
        bottom: top + scale(458, dpi),
    };
    fill_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.background);
    stroke_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.rule);

    let inner_left = left + pad_x;
    let inner_right = right - pad_x;
    let inner_w = inner_right - inner_left;
    let hint_h = scale(16, dpi);
    let check_h = scale(28, dpi);

    // Header: title, count badge, release status and refresh action.
    let header_top = top + pad_y;
    let check_enabled = !plugin_ui.checking && plugin_ui.active.is_none();
    let check_label = if plugin_ui.checking {
        "检查中…"
    } else {
        "检查更新"
    };
    let check_w = (measure_text(hdc, check_label, fonts.body) + scale(24, dpi)).max(scale(84, dpi));
    let check_button = RECT {
        left: inner_right - check_w,
        top: header_top,
        right: inner_right,
        bottom: header_top + check_h,
    };

    let heading_text = "官方插件";
    let heading_w = measure_text(hdc, heading_text, fonts.section);
    let mut heading = RECT {
        left: inner_left,
        top: header_top,
        right: inner_left + heading_w + scale(4, dpi),
        bottom: header_top + check_h,
    };
    draw_text(
        hdc,
        heading_text,
        &mut heading,
        fonts.section,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );

    let count_text = format!("{} 个插件", plugin_ui.plugins.len());
    let count_w = measure_text(hdc, &count_text, fonts.hint) + scale(16, dpi);
    let badge_h = scale(20, dpi);
    let count_badge = RECT {
        left: inner_left + heading_w + scale(8, dpi),
        top: header_top + (check_h - badge_h) / 2,
        right: (inner_left + heading_w + scale(8, dpi) + count_w).min(check_button.left),
        bottom: header_top + (check_h - badge_h) / 2 + badge_h,
    };
    if count_badge.right > count_badge.left {
        fill_round_rect(hdc, &count_badge, badge_h / 2, active_bg());
        let mut count_rect = count_badge;
        draw_text(
            hdc,
            &count_text,
            &mut count_rect,
            fonts.hint,
            palette.accent,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
    }

    let (status_text, status_color) = if plugin_ui.checking {
        ("正在获取官方插件列表…".to_string(), palette.accent)
    } else if let Some(error) = &plugin_ui.check_error {
        (format!("检查失败：{error}"), error_fg())
    } else if let Some(version) = &plugin_ui.latest_version {
        (format!("最新版本 v{version}"), success_fg())
    } else {
        ("尚未检查更新".to_string(), palette.dim_fg)
    };
    let mut status_rect = RECT {
        left: (count_badge.right + scale(10, dpi)).min(check_button.left),
        top: header_top,
        right: check_button.left - scale(10, dpi),
        bottom: header_top + check_h,
    };
    if status_rect.right > status_rect.left {
        draw_text(
            hdc,
            &status_text,
            &mut status_rect,
            fonts.hint,
            status_color,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    let check_hover = hovered == Some(Hit::CheckPlugins);
    let check_bg = if !check_enabled {
        group_bg()
    } else if check_hover {
        active_bg()
    } else {
        group_bg()
    };
    fill_round_rect(hdc, &check_button, scale(8, dpi), check_bg);
    stroke_round_rect(hdc, &check_button, scale(8, dpi), palette.rule);
    let mut check_text = check_button;
    draw_text(
        hdc,
        check_label,
        &mut check_text,
        fonts.body,
        if !check_enabled {
            palette.dim_fg
        } else if check_hover {
            palette.accent
        } else {
            palette.body_fg
        },
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    if check_enabled {
        hits.push((Hit::CheckPlugins, check_button));
    }

    let bundled_total = plugin_ui
        .plugins
        .iter()
        .filter(|plugin| plugin.bundled)
        .count();
    let optional_total = plugin_ui.plugins.len().saturating_sub(bundled_total);
    let subtitle_text = format!(
        "共 {} 个官方插件 · 默认内置 {} 个 · 按需安装 {} 个",
        plugin_ui.plugins.len(),
        bundled_total,
        optional_total
    );
    let subtitle_top = header_top + check_h + scale(4, dpi);
    let mut subtitle_rect = RECT {
        left: inner_left,
        top: subtitle_top,
        right: inner_right,
        bottom: subtitle_top + hint_h,
    };
    draw_text(
        hdc,
        &subtitle_text,
        &mut subtitle_rect,
        fonts.hint,
        palette.dim_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let header_bottom = subtitle_top + hint_h + scale(9, dpi);
    let header_line = RECT {
        left: inner_left,
        top: header_bottom,
        right: inner_right,
        bottom: header_bottom + 1,
    };
    fill_rect(hdc, &header_line, palette.rule);
    let viewport_top = header_bottom + scale(8, dpi);

    let (footer_text, footer_color) = if let Some(error) = &plugin_ui.check_error {
        (format!("检查更新失败：{error}"), error_fg())
    } else {
        (
            "插件列表随官方发布自动获取；安装前会校验文件完整性与版本兼容性，更新或卸载占用中的插件后会自动重启并回到本页。"
                .to_string(),
            palette.dim_fg,
        )
    };
    let footer_h = measure_wrapped_height(hdc, &footer_text, fonts.hint, inner_w).max(hint_h);
    let footer_bottom = card.bottom - scale(10, dpi);
    let footer_top = footer_bottom - footer_h;
    let footer_line_y = footer_top - scale(8, dpi);
    let viewport_bottom = footer_line_y - scale(8, dpi);
    let viewport = RECT {
        left: inner_left,
        top: viewport_top,
        right: inner_right,
        bottom: viewport_bottom,
    };

    let content_right = inner_right - scale(16, dpi);
    let origin_y = viewport_top + scale(2, dpi);
    let saved = SaveDC(hdc);
    let _ = IntersectClipRect(
        hdc,
        viewport.left,
        viewport.top,
        viewport.right,
        viewport.bottom,
    );
    let mut y = origin_y - scroll;

    let section_h = scale(26, dpi);
    let bundled_indices: Vec<usize> = plugin_ui
        .plugins
        .iter()
        .enumerate()
        .filter(|(_, plugin)| plugin.bundled)
        .map(|(index, _)| index)
        .collect();
    if !bundled_indices.is_empty() {
        let mut caption = RECT {
            left: inner_left,
            top: y,
            right: content_right,
            bottom: y + section_h,
        };
        draw_text(
            hdc,
            "默认内置",
            &mut caption,
            fonts.option,
            palette.body_fg,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        let mut caption_hint = RECT {
            left: inner_left,
            top: y,
            right: content_right,
            bottom: y + section_h,
        };
        draw_text(
            hdc,
            "随主程序更新，无需单独安装",
            &mut caption_hint,
            fonts.hint,
            palette.dim_fg,
            DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        y += section_h;
        for index in bundled_indices {
            y += draw_plugin_item(
                hdc,
                fonts,
                dpi,
                inner_left,
                y,
                content_right,
                &viewport,
                palette,
                hovered,
                plugin_ui,
                index,
                hits,
            );
        }
        y += scale(8, dpi);
    }

    let optional_indices: Vec<usize> = plugin_ui
        .plugins
        .iter()
        .enumerate()
        .filter(|(_, plugin)| !plugin.bundled)
        .map(|(index, _)| index)
        .collect();
    if !optional_indices.is_empty() {
        let mut caption = RECT {
            left: inner_left,
            top: y,
            right: content_right,
            bottom: y + section_h,
        };
        draw_text(
            hdc,
            "按需安装",
            &mut caption,
            fonts.option,
            palette.body_fg,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        let mut caption_hint = RECT {
            left: inner_left,
            top: y,
            right: content_right,
            bottom: y + section_h,
        };
        draw_text(
            hdc,
            "从官方发布页下载，可随时卸载",
            &mut caption_hint,
            fonts.hint,
            palette.dim_fg,
            DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        y += section_h;
        for index in optional_indices {
            y += draw_plugin_item(
                hdc,
                fonts,
                dpi,
                inner_left,
                y,
                content_right,
                &viewport,
                palette,
                hovered,
                plugin_ui,
                index,
                hits,
            );
        }
    }
    let content_bottom = y;
    let _ = RestoreDC(hdc, saved);

    let viewport_h = (viewport.bottom - viewport.top).max(1);
    let content_h = (content_bottom - origin_y + scroll).max(0);
    let max_scroll = (content_h - (viewport.bottom - origin_y)).max(0);
    let clamped_scroll = scroll.clamp(0, max_scroll);

    // Footer stays pinned below the scrollable list.
    let footer_line = RECT {
        left: inner_left,
        top: footer_line_y,
        right: inner_right,
        bottom: footer_line_y + 1,
    };
    fill_rect(hdc, &footer_line, palette.rule);
    let mut footer = RECT {
        left: inner_left,
        top: footer_top,
        right: inner_right,
        bottom: footer_bottom,
    };
    draw_text(
        hdc,
        &footer_text,
        &mut footer,
        fonts.hint,
        footer_color,
        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
    );

    let track = RECT {
        left: inner_right - scale(8, dpi),
        top: viewport_top + scale(4, dpi),
        right: inner_right - scale(2, dpi),
        bottom: viewport_bottom - scale(4, dpi),
    };
    let mut thumb = RECT::default();
    if max_scroll > 0 && content_h > 0 {
        let track_h = (track.bottom - track.top).max(1);
        let min_thumb = scale(28, dpi).min(track_h);
        let thumb_h = ((track_h as i64 * viewport_h as i64) / content_h as i64)
            .clamp(min_thumb as i64, track_h as i64) as i32;
        let travel = (track_h - thumb_h).max(0);
        let thumb_top =
            track.top + ((travel as i64 * clamped_scroll as i64) / max_scroll.max(1) as i64) as i32;
        thumb = RECT {
            left: track.left,
            top: thumb_top,
            right: track.right,
            bottom: thumb_top + thumb_h,
        };
        fill_round_rect(hdc, &track, scale(3, dpi), group_bg());
        let thumb_color = if matches!(hovered, Some(Hit::PluginScrollbar)) {
            fill_accent()
        } else {
            palette.accent
        };
        fill_round_rect(hdc, &thumb, scale(3, dpi), thumb_color);
        hits.push((Hit::PluginScrollTrack, track));
        hits.push((Hit::PluginScrollbar, thumb));
    }

    PluginScrollMetrics {
        scroll: clamped_scroll,
        max_scroll,
        viewport,
        track,
        thumb,
    }
}
