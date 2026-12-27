use super::*;

pub(crate) unsafe fn draw_help(
    hdc: HDC,
    fonts: &Fonts,
    dpi: u32,
    left: i32,
    top: i32,
    right: i32,
    palette: &theme::Palette,
) {
    let pad = scale(18, dpi);
    let card = RECT {
        left,
        top,
        right,
        bottom: top + scale(432, dpi),
    };
    fill_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.background);
    stroke_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.rule);

    let inner_left = left + pad;
    let inner_right = right - pad;
    let inner_w = inner_right - inner_left;

    // Quick-start banner.
    let banner = RECT {
        left: inner_left,
        top: top + pad,
        right: inner_right,
        bottom: top + pad + scale(64, dpi),
    };
    fill_round_rect(hdc, &banner, scale(10, dpi), active_bg());
    let bar = RECT {
        left: banner.left,
        top: banner.top + scale(10, dpi),
        right: banner.left + scale(3, dpi),
        bottom: banner.bottom - scale(10, dpi),
    };
    fill_round_rect(hdc, &bar, scale(2, dpi), fill_accent());
    let mut banner_title = RECT {
        left: banner.left + scale(18, dpi),
        top: banner.top + scale(8, dpi),
        right: banner.right - scale(14, dpi),
        bottom: banner.top + scale(30, dpi),
    };
    draw_text(
        hdc,
        "按预览键快速预览",
        &mut banner_title,
        fonts.section,
        palette.accent,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let mut banner_hint = RECT {
        left: banner.left + scale(18, dpi),
        top: banner.top + scale(32, dpi),
        right: banner.right - scale(14, dpi),
        bottom: banner.bottom - scale(8, dpi),
    };
    draw_text(
        hdc,
        "选中文件按预览键打开；单选时焦点留在资源管理器，方向键自动跟随；多选时用 ← / → 切换",
        &mut banner_hint,
        fonts.hint,
        palette.body_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Three window states.
    let mut caption = RECT {
        left: inner_left,
        top: banner.bottom + scale(12, dpi),
        right: inner_right,
        bottom: banner.bottom + scale(32, dpi),
    };
    draw_text(
        hdc,
        "三种窗口状态",
        &mut caption,
        fonts.section,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let cards_top = banner.bottom + scale(36, dpi);
    let states: [(&str, &[&str]); 3] = [
        (
            "普通",
            &["按预览键打开", "再按预览键 / Esc，或", "点击其他窗口即关闭"],
        ),
        (
            "固定",
            &[
                "独立窗口，不再跟随选择",
                "「固定」按钮变为「最小化」",
                "再按预览键可预览新文件",
                "按预览键 / Esc 关闭",
            ],
        ),
        (
            "置顶",
            &[
                "独立窗口，同时保持固定",
                "始终显示在其他窗口前",
                "再按预览键可预览新文件",
                "按预览键 / Esc 关闭",
            ],
        ),
    ];
    let gap = scale(10, dpi);
    let card_w = (inner_w - gap * 2) / 3;
    let card_h = scale(134, dpi);
    for (index, (title, lines)) in states.iter().enumerate() {
        let state_left = inner_left + (card_w + gap) * index as i32;
        let rect = RECT {
            left: state_left,
            top: cards_top,
            right: state_left + card_w,
            bottom: cards_top + card_h,
        };
        fill_round_rect(hdc, &rect, scale(10, dpi), group_bg());
        stroke_round_rect(hdc, &rect, scale(10, dpi), palette.rule);
        let mut title_rect = RECT {
            left: rect.left + scale(12, dpi),
            top: rect.top + scale(10, dpi),
            right: rect.right - scale(10, dpi),
            bottom: rect.top + scale(34, dpi),
        };
        draw_text(
            hdc,
            title,
            &mut title_rect,
            fonts.section,
            palette.title_fg,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        for (line_index, line) in lines.iter().enumerate() {
            let line_top = rect.top + scale(42 + line_index as i32 * 19, dpi);
            let mut line_rect = RECT {
                left: rect.left + scale(12, dpi),
                top: line_top,
                right: rect.right - scale(8, dpi),
                bottom: line_top + scale(18, dpi),
            };
            draw_text(
                hdc,
                line,
                &mut line_rect,
                fonts.hint,
                palette.dim_fg,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }

    // Common shortcuts.
    let shortcut_caption_top = cards_top + card_h + scale(14, dpi);
    let mut shortcut_caption = RECT {
        left: inner_left,
        top: shortcut_caption_top,
        right: inner_right,
        bottom: shortcut_caption_top + scale(20, dpi),
    };
    draw_text(
        hdc,
        "常用快捷键",
        &mut shortcut_caption,
        fonts.section,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let preview_key = config::current().trigger.short();
    let shortcuts: [(&str, &str); 7] = [
        (preview_key, "打开 / 关闭预览"),
        ("Esc", "关闭预览或查找栏"),
        ("Enter", "用默认程序打开"),
        ("← / →", "移动选择 / 多选切换"),
        ("Ctrl+Shift+P", "固定当前预览"),
        ("Ctrl+F", "在文本 / PDF 中查找"),
        ("Ctrl+Shift+C", "复制当前文件路径"),
    ];
    let grid_top = shortcut_caption_top + scale(24, dpi);
    let grid_gap = scale(12, dpi);
    let col_w = (inner_w - grid_gap) / 2;
    let row_h = scale(26, dpi);
    let key_h = scale(21, dpi);
    let key_pad = scale(7, dpi);
    for (index, (key, description)) in shortcuts.iter().enumerate() {
        let col = index % 2;
        let row = index / 2;
        let x = inner_left + col as i32 * (col_w + grid_gap);
        let y = grid_top + row as i32 * row_h;
        let key_w = (measure_text(hdc, key, fonts.hint) + key_pad * 2).max(scale(36, dpi));
        let key_rect = RECT {
            left: x,
            top: y + (row_h - key_h) / 2,
            right: x + key_w,
            bottom: y + (row_h - key_h) / 2 + key_h,
        };
        fill_round_rect(hdc, &key_rect, scale(6, dpi), group_bg());
        stroke_round_rect(hdc, &key_rect, scale(6, dpi), palette.rule);
        let mut key_text = key_rect;
        draw_text(
            hdc,
            key,
            &mut key_text,
            fonts.hint,
            palette.title_fg,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        let mut desc_rect = RECT {
            left: key_rect.right + scale(8, dpi),
            top: y,
            right: x + col_w,
            bottom: y + row_h,
        };
        draw_text(
            hdc,
            description,
            &mut desc_rect,
            fonts.hint,
            palette.dim_fg,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_nav_icon(
    hdc: HDC,
    page: Page,
    x: i32,
    y: i32,
    size: i32,
    color: COLORREF,
    dpi: u32,
) {
    let stroke = scale(1, dpi).max(1) as f32;
    match page {
        Page::Preview => {
            let frame = RECT {
                left: x,
                top: y,
                right: x + size,
                bottom: y + size,
            };
            crate::paint::stroke_round_rect(hdc, &frame, scale(3, dpi), stroke, color);
            let line_w = scale(2, dpi).max(1) as f32;
            let inset = scale(4, dpi) as f32;
            let left = x as f32 + inset;
            let right = (x + size) as f32 - inset;
            let first_y = y as f32 + scale(6, dpi) as f32;
            crate::paint::stroke_line(hdc, left, first_y, right, first_y, line_w, color);
            let second_y = y as f32 + scale(10, dpi) as f32;
            crate::paint::stroke_line(
                hdc,
                left,
                second_y,
                right - scale(2, dpi) as f32,
                second_y,
                line_w,
                color,
            );
        }
        Page::General => {
            // Three sliders: a compact "general settings" glyph.
            let left = x as f32 + scale(1, dpi) as f32;
            let right = (x + size) as f32 - scale(1, dpi) as f32;
            for (slot, knob_t) in [0.64f32, 0.34, 0.56].into_iter().enumerate() {
                let center_y = y as f32 + scale(3 + slot as i32 * 5, dpi) as f32;
                crate::paint::stroke_line(hdc, left, center_y, right, center_y, stroke, color);
                let center_x = left + (right - left) * knob_t;
                let radius = scale(2, dpi).max(2) as f32;
                let knob = RECT {
                    left: (center_x - radius).round() as i32,
                    top: (center_y - radius).round() as i32,
                    right: (center_x + radius).round() as i32,
                    bottom: (center_y + radius).round() as i32,
                };
                crate::paint::fill_ellipse(hdc, &knob, color);
            }
        }
        Page::Plugins => {
            // Puzzle block: a rounded tile with one knob on top.
            let body = RECT {
                left: x + scale(1, dpi),
                top: y + scale(4, dpi),
                right: x + size - scale(1, dpi),
                bottom: y + size - scale(2, dpi),
            };
            crate::paint::stroke_round_rect(hdc, &body, scale(3, dpi), stroke, color);
            let knob = RECT {
                left: x + size / 2 - scale(2, dpi),
                top: y + scale(1, dpi),
                right: x + size / 2 + scale(2, dpi),
                bottom: y + scale(7, dpi),
            };
            crate::paint::fill_ellipse(hdc, &knob, color);
            let notch = RECT {
                left: x + size - scale(4, dpi),
                top: y + size / 2 - scale(2, dpi),
                right: x + size - scale(1, dpi),
                bottom: y + size / 2 + scale(2, dpi),
            };
            crate::paint::fill_ellipse(hdc, &notch, color);
        }
        Page::Help => {
            // Open manual: two page outlines with a center spine.
            let top = y + scale(2, dpi);
            let bottom = y + size - scale(2, dpi);
            let mid = x + size / 2;
            let left_page = RECT {
                left: x + scale(1, dpi),
                top,
                right: mid - scale(1, dpi),
                bottom,
            };
            let right_page = RECT {
                left: mid + scale(1, dpi),
                top,
                right: x + size - scale(1, dpi),
                bottom,
            };
            crate::paint::stroke_round_rect(hdc, &left_page, scale(2, dpi), stroke, color);
            crate::paint::stroke_round_rect(hdc, &right_page, scale(2, dpi), stroke, color);
            let line_w = scale(1, dpi).max(1) as f32;
            for offset in [scale(5, dpi), scale(9, dpi)] {
                let line_y = y as f32 + offset as f32;
                crate::paint::stroke_line(
                    hdc,
                    left_page.left as f32 + scale(3, dpi) as f32,
                    line_y,
                    left_page.right as f32 - scale(3, dpi) as f32,
                    line_y,
                    line_w,
                    color,
                );
                crate::paint::stroke_line(
                    hdc,
                    right_page.left as f32 + scale(3, dpi) as f32,
                    line_y,
                    right_page.right as f32 - scale(3, dpi) as f32,
                    line_y,
                    line_w,
                    color,
                );
            }
        }
        Page::About => {
            let circle = RECT {
                left: x,
                top: y,
                right: x + size,
                bottom: y + size,
            };
            crate::paint::stroke_ellipse(hdc, &circle, stroke, color);
            let dot = scale(2, dpi).max(1);
            let center_x = x + size / 2;
            let dot_rect = RECT {
                left: center_x - dot / 2,
                top: y + scale(3, dpi),
                right: center_x - dot / 2 + dot,
                bottom: y + scale(3, dpi) + dot,
            };
            crate::paint::fill_ellipse(hdc, &dot_rect, color);
            let line_w = scale(2, dpi).max(1) as f32;
            let axis = x as f32 + size as f32 / 2.0;
            crate::paint::stroke_line(
                hdc,
                axis,
                y as f32 + scale(7, dpi) as f32,
                axis,
                (y + size) as f32 - scale(3, dpi) as f32,
                line_w,
                color,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_about(
    hdc: HDC,
    fonts: &Fonts,
    dpi: u32,
    left: i32,
    top: i32,
    right: i32,
    palette: &theme::Palette,
    hovered: Option<Hit>,
    keyboard: bool,
    focus_row: usize,
    update_ui: &UpdateUi,
    diagnostic_note: Option<&'static str>,
    hits: &mut Vec<(Hit, RECT)>,
) {
    let info_rows = 3;
    let info_h = scale(64, dpi);
    let header_h = scale(104, dpi);
    let action_h = scale(64, dpi);
    let bottom = top + header_h + info_h * info_rows + action_h * 2 + scale(6, dpi);
    let card = RECT {
        left,
        top,
        right,
        bottom,
    };
    fill_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.background);
    stroke_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.rule);

    // Hero block: app mark, name, version pill, tagline.
    let mark_size = scale(48, dpi);
    let mark = RECT {
        left: left + scale(26, dpi),
        top: top + scale(24, dpi),
        right: left + scale(26, dpi) + mark_size,
        bottom: top + scale(24, dpi) + mark_size,
    };
    draw_app_mark(hdc, &mark, dpi, fonts);

    let name_left = mark.right + scale(16, dpi);
    let mut name_rect = RECT {
        left: name_left,
        top: top + scale(22, dpi),
        right: right - scale(24, dpi),
        bottom: top + scale(50, dpi),
    };
    draw_text(
        hdc,
        "peekrs",
        &mut name_rect,
        fonts.page_title,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let name_w = measure_text(hdc, "peekrs", fonts.page_title);
    let version_text = format!("v{}", env!("CARGO_PKG_VERSION"));
    let pill_w = measure_text(hdc, &version_text, fonts.option) + scale(22, dpi);
    let pill = RECT {
        left: name_left + name_w + scale(10, dpi),
        top: top + scale(27, dpi),
        right: name_left + name_w + scale(10, dpi) + pill_w,
        bottom: top + scale(27, dpi) + scale(24, dpi),
    };
    fill_round_rect(hdc, &pill, scale(8, dpi), active_bg());
    let mut pill_text = pill;
    draw_text(
        hdc,
        &version_text,
        &mut pill_text,
        fonts.option,
        palette.accent,
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let mut tagline = RECT {
        left: name_left,
        top: top + scale(52, dpi),
        right: right - scale(24, dpi),
        bottom: top + scale(74, dpi),
    };
    draw_text(
        hdc,
        "轻量、顺手的 Windows 文件预览工具",
        &mut tagline,
        fonts.hint,
        palette.dim_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );

    let separator = RECT {
        left: left + scale(24, dpi),
        top: top + header_h,
        right: right - scale(24, dpi),
        bottom: top + header_h + 1,
    };
    fill_rect(hdc, &separator, palette.rule);

    let items = [
        ("版本", "当前程序版本", version_text.as_str()),
        ("开源许可", "可自由使用、修改与分发", "MIT License"),
        (
            "项目仓库",
            "问题反馈与版本发布",
            "github.com/Jonah-77/peekrs",
        ),
    ];
    let mut y = top + header_h + scale(6, dpi);
    for (index, (label, hint, value)) in items.iter().enumerate() {
        let row_left = left + scale(26, dpi);
        let row_right = right - scale(26, dpi);
        let mut label_rect = RECT {
            left: row_left,
            top: y + scale(12, dpi),
            right: row_right,
            bottom: y + scale(34, dpi),
        };
        draw_text(
            hdc,
            label,
            &mut label_rect,
            fonts.section,
            palette.title_fg,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        let mut hint_rect = RECT {
            left: row_left,
            top: y + scale(36, dpi),
            right: row_right,
            bottom: y + scale(56, dpi),
        };
        draw_text(
            hdc,
            hint,
            &mut hint_rect,
            fonts.hint,
            palette.dim_fg,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let is_repo = *label == "项目仓库";
        let link_hovered = is_repo && hovered == Some(Hit::RepoLink);
        let value_w = measure_text(hdc, value, fonts.option);
        let mut value_rect = RECT {
            left: (row_right - value_w - scale(8, dpi)).max(row_left),
            top: y,
            right: row_right,
            bottom: y + info_h,
        };
        let flags = DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
        draw_text(
            hdc,
            value,
            &mut value_rect,
            if is_repo { fonts.body } else { fonts.option },
            if is_repo {
                if link_hovered {
                    fill_accent()
                } else {
                    palette.accent
                }
            } else {
                palette.title_fg
            },
            flags,
        );
        if is_repo {
            if link_hovered {
                let text_w = measure_text(hdc, value, fonts.body);
                let underline_y = y + info_h / 2 + scale(11, dpi);
                let underline = RECT {
                    left: (value_rect.right - text_w - scale(2, dpi)).max(value_rect.left),
                    top: underline_y,
                    right: value_rect.right - scale(2, dpi),
                    bottom: underline_y + scale(1, dpi).max(1),
                };
                fill_rect(hdc, &underline, fill_accent());
            }
            hits.push((Hit::RepoLink, value_rect));
        }

        if index + 1 < items.len() {
            let line = RECT {
                left: left + scale(24, dpi),
                top: y + info_h,
                right: right - scale(24, dpi),
                bottom: y + info_h + 1,
            };
            fill_rect(hdc, &line, palette.rule);
        }
        y += info_h;
    }

    // Update check: a primary button inside the About card so the tray menu
    // only has to carry "settings" and "quit".
    let line = RECT {
        left: left + scale(24, dpi),
        top: y,
        right: right - scale(24, dpi),
        bottom: y + 1,
    };
    fill_rect(hdc, &line, palette.rule);

    let row_left = left + scale(26, dpi);
    let row_right = right - scale(26, dpi);
    let mut label_rect = RECT {
        left: row_left,
        top: y + scale(10, dpi),
        right: row_right - scale(130, dpi),
        bottom: y + scale(32, dpi),
    };
    draw_text(
        hdc,
        "检查更新",
        &mut label_rect,
        fonts.section,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let action_enabled = update_ui.enabled();
    let mut hint_rect = RECT {
        left: row_left,
        top: y + scale(34, dpi),
        right: row_right - scale(130, dpi),
        bottom: y + scale(54, dpi),
    };
    draw_text(
        hdc,
        &update_ui.hint(),
        &mut hint_rect,
        fonts.hint,
        update_ui.hint_color(palette),
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let button_label = update_ui.button_label();
    let button_w = measure_text(hdc, button_label, fonts.option) + scale(34, dpi);
    let button_h = scale(30, dpi);
    let button_top = y + (action_h - button_h) / 2;
    let button = RECT {
        left: row_right - button_w,
        top: button_top,
        right: row_right,
        bottom: button_top + button_h,
    };
    let hover = action_enabled && hovered == Some(Hit::CheckUpdate);
    fill_round_rect(
        hdc,
        &button,
        scale(9, dpi),
        if !action_enabled {
            group_bg()
        } else if hover {
            rgb(59, 130, 246)
        } else {
            fill_accent()
        },
    );
    let mut button_text = button;
    draw_text(
        hdc,
        button_label,
        &mut button_text,
        fonts.option,
        if action_enabled {
            WHITE
        } else {
            palette.dim_fg
        },
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    if keyboard && focus_row == 0 && action_enabled {
        let ring = RECT {
            left: button.left - scale(2, dpi),
            top: button.top - scale(2, dpi),
            right: button.right + scale(2, dpi),
            bottom: button.bottom + scale(2, dpi),
        };
        stroke_round_rect(hdc, &ring, scale(11, dpi), palette.accent);
    }
    if action_enabled {
        hits.push((Hit::CheckUpdate, button));
    }

    // Diagnostics row: log folder and copyable version details for bug reports.
    y += action_h;
    let line = RECT {
        left: left + scale(24, dpi),
        top: y,
        right: right - scale(24, dpi),
        bottom: y + 1,
    };
    fill_rect(hdc, &line, palette.rule);

    let diagnostics = [
        ("打开日志目录", Hit::OpenLogs),
        ("复制版本信息", Hit::CopyVersion),
    ];
    let diag_h = scale(30, dpi);
    let diag_gap = scale(8, dpi);
    let diag_widths: Vec<i32> = diagnostics
        .iter()
        .map(|(label, _)| measure_text(hdc, label, fonts.body) + scale(24, dpi))
        .collect();
    let diag_total = diag_widths.iter().sum::<i32>() + diag_gap;
    let diag_left = row_right - diag_total;
    let diag_top = y + (action_h - diag_h) / 2;
    let mut diag_x = diag_left;
    for ((label, hit), width) in diagnostics.iter().zip(diag_widths.iter()) {
        let rect = RECT {
            left: diag_x,
            top: diag_top,
            right: diag_x + width,
            bottom: diag_top + diag_h,
        };
        let hover = hovered == Some(*hit);
        fill_round_rect(
            hdc,
            &rect,
            scale(9, dpi),
            if hover { active_bg() } else { group_bg() },
        );
        stroke_round_rect(hdc, &rect, scale(9, dpi), palette.rule);
        let mut text = rect;
        draw_text(
            hdc,
            label,
            &mut text,
            fonts.body,
            palette.body_fg,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        hits.push((*hit, rect));
        diag_x += width + diag_gap;
    }

    let text_right = (diag_left - scale(14, dpi)).max(row_left + scale(80, dpi));
    let mut label_rect = RECT {
        left: row_left,
        top: y + scale(10, dpi),
        right: text_right,
        bottom: y + scale(32, dpi),
    };
    draw_text(
        hdc,
        "诊断信息",
        &mut label_rect,
        fonts.section,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let mut hint_rect = RECT {
        left: row_left,
        top: y + scale(34, dpi),
        right: text_right,
        bottom: y + scale(54, dpi),
    };
    let (hint_text, hint_color) = match diagnostic_note {
        Some(note) => (note, success_fg()),
        None => ("打开日志目录，或复制版本信息用于问题反馈", palette.dim_fg),
    };
    draw_text(
        hdc,
        hint_text,
        &mut hint_rect,
        fonts.hint,
        hint_color,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}
