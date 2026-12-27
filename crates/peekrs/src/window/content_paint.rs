use super::*;

pub(crate) fn spawn_folder_thumbnail_worker(
    folder: PathBuf,
    generation: u64,
    hwnd: isize,
    requests: Vec<(usize, String, bool)>,
) {
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        for (index, name, is_dir) in requests {
            if !is_current(generation) {
                break;
            }
            let path = folder.join(&name);
            if let Some(thumb) = folder_thumbnail(&path, is_dir) {
                if let Ok(mut list) = PENDING_FOLDER_THUMBS.lock() {
                    list.push((generation, index, thumb));
                }
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd as *mut c_void)),
                        MSG_FOLDER_THUMB,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
        unsafe {
            CoUninitialize();
        }
    });
}

pub(crate) fn folder_thumbnail(path: &Path, is_dir: bool) -> Option<FolderThumb> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let size = SIZE {
            cx: FOLDER_THUMB_REQUEST,
            cy: FOLDER_THUMB_REQUEST,
        };
        let icon_flags =
            SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK | SIIGBF_RESIZETOFIT | SIIGBF_SCALEUP;
        let bitmap = if is_dir {
            factory.GetImage(size, icon_flags).ok()?
        } else {
            let thumb_flags = SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK | SIIGBF_RESIZETOFIT;
            match factory.GetImage(size, thumb_flags) {
                Ok(bitmap) => bitmap,
                Err(_) => factory.GetImage(size, icon_flags).ok()?,
            }
        };
        let thumb = shell_bitmap_to_thumb(bitmap);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        thumb
    }
}

pub(crate) unsafe fn shell_bitmap_to_thumb(bitmap: HBITMAP) -> Option<FolderThumb> {
    let mut info = BITMAP::default();
    if GetObjectW(
        HGDIOBJ(bitmap.0),
        size_of::<BITMAP>() as i32,
        Some(&mut info as *mut _ as *mut c_void),
    ) == 0
    {
        return None;
    }
    let width = info.bmWidth;
    let height = info.bmHeight.abs();
    if width <= 0 || height <= 0 || width > 4096 || height > 4096 {
        return None;
    }

    let screen_dc = GetDC(None);
    if screen_dc.0.is_null() {
        return None;
    }
    let mut header = BITMAPINFO::default();
    header.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    header.bmiHeader.biWidth = width;
    header.bmiHeader.biHeight = -height;
    header.bmiHeader.biPlanes = 1;
    header.bmiHeader.biBitCount = 32;
    header.bmiHeader.biCompression = 0;
    let mut bits = vec![0u8; width as usize * height as usize * 4];
    let lines = GetDIBits(
        screen_dc,
        bitmap,
        0,
        height as u32,
        Some(bits.as_mut_ptr() as *mut c_void),
        &mut header,
        DIB_RGB_COLORS,
    );
    let _ = ReleaseDC(None, screen_dc);
    if lines == 0 {
        return None;
    }

    // Shell icons and thumbnails arrive as straight-alpha BGRA. Premultiply
    // once here so `AlphaBlend` composites the anti-aliased edges cleanly, and
    // keep the alpha channel intact so switching between light and dark themes
    // never leaves thumbnails with the old background baked in.
    for pixel in bits.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        if alpha != 0 && alpha != 255 {
            pixel[0] = ((u32::from(pixel[0]) * alpha + 127) / 255) as u8;
            pixel[1] = ((u32::from(pixel[1]) * alpha + 127) / 255) as u8;
            pixel[2] = ((u32::from(pixel[2]) * alpha + 127) / 255) as u8;
        }
    }
    Some(FolderThumb {
        bgra: bits,
        width,
        height,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_image(
    hdc: HDC,
    area: &RECT,
    bgra: &[u8],
    alpha_bitmap: Option<&AlphaBitmap>,
    transparent: bool,
    width: i32,
    height: i32,
    zoom: Option<f32>,
    pan: (i32, i32),
    dpi: u32,
) {
    let (x, y, draw_w, draw_h) = image_frame(area, width, height, zoom, pan);
    if draw_w <= 0 || draw_h <= 0 {
        return;
    }

    // Clip to the content area: a zoomed picture must not paint over the title
    // band.
    let clip = SaveDC(hdc);
    let _ = IntersectClipRect(hdc, area.left, area.top, area.right, area.bottom);

    if transparent {
        let image_rect = RECT {
            left: x,
            top: y,
            right: x + draw_w,
            bottom: y + draw_h,
        };
        draw_checkerboard(hdc, &image_rect, scale(8, dpi));
    }

    if let Some(alpha_bitmap) = alpha_bitmap {
        let memdc = CreateCompatibleDC(Some(hdc));
        if !memdc.0.is_null() {
            let old = SelectObject(memdc, HGDIOBJ(alpha_bitmap.handle.0));
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            SetStretchBltMode(hdc, HALFTONE);
            let _ = AlphaBlend(hdc, x, y, draw_w, draw_h, memdc, 0, 0, width, height, blend);
            SelectObject(memdc, old);
            let _ = DeleteDC(memdc);
        }
    } else if !bgra.is_empty() {
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        // Negative height: rows are stored top-down, like every decoder and
        // every GPU want them.
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = 0; // BI_RGB

        SetStretchBltMode(hdc, HALFTONE);
        StretchDIBits(
            hdc,
            x,
            y,
            draw_w,
            draw_h,
            0,
            0,
            width,
            height,
            Some(bgra.as_ptr() as *const c_void),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }

    // A hairline frame keeps a screenshot of a light page from bleeding into the
    // dark background.
    for edge in [
        RECT {
            left: x - 1,
            top: y - 1,
            right: x + draw_w + 1,
            bottom: y,
        },
        RECT {
            left: x - 1,
            top: y + draw_h,
            right: x + draw_w + 1,
            bottom: y + draw_h + 1,
        },
        RECT {
            left: x - 1,
            top: y,
            right: x,
            bottom: y + draw_h,
        },
        RECT {
            left: x + draw_w,
            top: y,
            right: x + draw_w + 1,
            bottom: y + draw_h,
        },
    ] {
        fill(hdc, &edge, theme::current().rule);
    }

    if clip != 0 {
        let _ = RestoreDC(hdc, clip);
    }
}

/// Geometry shared by the folder painter, wheel scrolling and scrollbar drags.
#[derive(Clone, Copy)]
pub(crate) struct FolderGridGeometry {
    pub(crate) grid: RECT,
    pub(crate) footer: RECT,
    pub(crate) cell_w: i32,
    pub(crate) cell_h: i32,
    pub(crate) cols: usize,
    pub(crate) scroll: i32,
    pub(crate) max_scroll: i32,
    pub(crate) scrollbar: Option<PdfScrollBar>,
}

pub(crate) fn list_inner_area(area: &RECT, dpi: u32) -> RECT {
    RECT {
        left: area.left + scale(14, dpi),
        top: area.top + scale(8, dpi),
        right: (area.right - scale(14, dpi)).max(area.left + scale(14, dpi) + 1),
        bottom: (area.bottom - scale(8, dpi)).max(area.top + scale(8, dpi) + 1),
    }
}

pub(crate) fn folder_grid_geometry(
    area: &RECT,
    dpi: u32,
    count: usize,
    scroll: i32,
) -> FolderGridGeometry {
    let footer_height = scale(32, dpi);
    let footer_top = (area.bottom - footer_height).max(area.top);
    let footer = RECT {
        left: area.left,
        top: footer_top,
        right: area.right,
        bottom: area.bottom,
    };
    let grid = RECT {
        left: area.left,
        top: area.top,
        right: (area.right - scale(10, dpi)).max(area.left + scale(10, dpi) + 1),
        bottom: footer_top,
    };
    let avail_w = (grid.right - grid.left).max(1);
    let min_cell_w = scale(FOLDER_CELL_MIN_W, dpi).max(1);
    let cols = ((avail_w / min_cell_w).max(1)) as usize;
    let cell_w = (avail_w / cols as i32).max(1);
    let cell_h = scale(FOLDER_CELL_H, dpi).max(1);

    let rows = count.div_ceil(cols) as i32;
    let total_h = rows * cell_h;
    let viewport_h = (grid.bottom - grid.top).max(1);
    let max_scroll = (total_h - viewport_h).max(0);
    let scroll = scroll.clamp(0, max_scroll);

    let scrollbar = (max_scroll > 0).then(|| {
        let thickness = scale(6, dpi);
        let track = RECT {
            left: area.right - thickness,
            top: grid.top,
            right: area.right,
            bottom: grid.bottom,
        };
        let track_h = (track.bottom - track.top).max(1);
        let thumb_h = ((viewport_h as f32 / total_h.max(1) as f32) * track_h as f32).round() as i32;
        let thumb_h = thumb_h.max(scale(28, dpi)).min(track_h);
        let travel = (track_h - thumb_h).max(0);
        let top = track.top + ((scroll as f32 / max_scroll as f32) * travel as f32).round() as i32;
        PdfScrollBar {
            track,
            thumb: RECT {
                left: track.left,
                top,
                right: track.right,
                bottom: top + thumb_h,
            },
            vertical: true,
            range: max_scroll,
        }
    });

    FolderGridGeometry {
        grid,
        footer,
        cell_w,
        cell_h,
        cols,
        scroll,
        max_scroll,
        scrollbar,
    }
}

/// Trims a grid label so wrapped text fits the two lines under a thumbnail and
/// ends with an ellipsis instead of spilling into the footer.
pub(crate) unsafe fn fit_wrapped_label(hdc: HDC, text: &str, rect: &RECT, font: HFONT) -> String {
    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    let max_height = (rect.bottom - rect.top).max(1);
    let measure = |candidate: &str| -> i32 {
        let mut units: Vec<u16> = candidate.encode_utf16().collect();
        let mut area = *rect;
        area.bottom = area.top;
        DrawTextW(
            hdc,
            &mut units,
            &mut area,
            DT_CENTER | DT_WORDBREAK | DT_CALCRECT | DT_NOPREFIX,
        )
    };
    let result = if measure(text) <= max_height {
        text.to_string()
    } else {
        let chars: Vec<char> = text.chars().collect();
        let mut low = 0usize;
        let mut high = chars.len();
        while low < high {
            let mid = (low + high).div_ceil(2);
            let mut candidate: String = chars[..mid].iter().collect();
            candidate.push('…');
            if measure(&candidate) <= max_height {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        let mut out: String = chars[..low].iter().collect();
        out.push('…');
        out
    };
    SelectObject(hdc, previous);
    result
}

pub(crate) fn folder_extension_label(name: &str) -> String {
    let extension = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("");
    if extension.is_empty() {
        return "文件".to_string();
    }
    let mut label: String = extension.chars().take(4).collect();
    label.make_ascii_uppercase();
    label
}

/// Draws the folder large-thumbnail grid and returns the clickable cells.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_folder(
    hdc: HDC,
    area: &RECT,
    dpi: u32,
    entries: &[FolderEntry],
    total: usize,
    folders: usize,
    files: usize,
    bytes: u64,
    stats_complete: bool,
    thumbs: &[Option<FolderThumb>],
    fonts: &Fonts,
    hover: Option<usize>,
    scroll: &mut i32,
) -> Vec<FolderRow> {
    let palette = theme::current();
    let geometry = folder_grid_geometry(area, dpi, entries.len(), *scroll);
    *scroll = geometry.scroll;

    // Footer: QuickLook-style folder/file/size statistics.
    fill(
        hdc,
        &RECT {
            left: area.left,
            top: geometry.footer.top,
            right: area.right,
            bottom: geometry.footer.top + 1,
        },
        palette.rule,
    );
    let stats = if stats_complete {
        format!("文件夹 {folders} · 文件 {files} · 共 {}", human_size(bytes))
    } else {
        format!(
            "文件夹 {folders}+ · 文件 {files}+ · 至少 {}",
            human_size(bytes)
        )
    };
    let mut stats_rect = RECT {
        left: area.left + scale(4, dpi),
        top: geometry.footer.top,
        right: area.right - scale(220, dpi),
        bottom: area.bottom,
    };
    text_out(
        hdc,
        &stats,
        &mut stats_rect,
        fonts.body,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    if area.right - area.left > scale(560, dpi) {
        let hint = if total > entries.len() {
            format!("仅显示前 {} 项（共 {total} 项）", entries.len())
        } else {
            "单击文件夹进入 · 单击文件预览".to_string()
        };
        let mut hint_rect = RECT {
            left: area.right - scale(220, dpi),
            top: geometry.footer.top,
            right: area.right - scale(4, dpi),
            bottom: area.bottom,
        };
        text_out(
            hdc,
            &hint,
            &mut hint_rect,
            fonts.body,
            palette.dim_fg,
            DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    let saved = SaveDC(hdc);
    if saved != 0 {
        let _ = IntersectClipRect(
            hdc,
            geometry.grid.left,
            geometry.grid.top,
            geometry.grid.right,
            geometry.grid.bottom,
        );
    }

    if entries.is_empty() {
        draw_centered(hdc, &geometry.grid, "此文件夹为空", fonts, palette.dim_fg);
    }

    let rows_count = entries.len().div_ceil(geometry.cols);
    let first_row = if geometry.cell_h > 0 {
        (geometry.scroll / geometry.cell_h).max(0) as usize
    } else {
        0
    };
    let thumb_w = scale(FOLDER_THUMB_BOX_W, dpi);
    let thumb_h = scale(FOLDER_THUMB_BOX_H, dpi);
    let mut rows = Vec::new();

    for row in first_row..rows_count {
        let row_top = geometry.grid.top + row as i32 * geometry.cell_h - geometry.scroll;
        if row_top >= geometry.grid.bottom {
            break;
        }
        if row_top + geometry.cell_h <= geometry.grid.top {
            continue;
        }
        for col in 0..geometry.cols {
            let index = row * geometry.cols + col;
            if index >= entries.len() {
                break;
            }
            let left = geometry.grid.left + col as i32 * geometry.cell_w;
            let rect = RECT {
                left,
                top: row_top,
                right: left + geometry.cell_w,
                bottom: row_top + geometry.cell_h,
            };
            let hit = RECT {
                left: rect.left + scale(2, dpi),
                top: rect.top + scale(2, dpi),
                right: rect.right - scale(2, dpi),
                bottom: rect.bottom - scale(2, dpi),
            };
            if hover == Some(rows.len()) {
                fill_round_rect(hdc, &hit, scale(10, dpi), palette.header_bg);
            }
            let entry = &entries[index];
            rows.push(FolderRow {
                left: hit.left,
                top: hit.top,
                right: hit.right,
                bottom: hit.bottom,
                index,
                action: if entry.is_dir {
                    RowAction::Enter(entry.name.clone())
                } else {
                    RowAction::Open(entry.name.clone())
                },
            });

            let box_left = left + (geometry.cell_w - thumb_w) / 2;
            let box_top = row_top + scale(8, dpi);
            let thumb_box = RECT {
                left: box_left,
                top: box_top,
                right: box_left + thumb_w,
                bottom: box_top + thumb_h,
            };

            if let Some(Some(thumb)) = thumbs.get(index) {
                let thumb_w_px = thumb.width.max(1);
                let thumb_h_px = thumb.height.max(1);
                let fit =
                    (thumb_w as f32 / thumb_w_px as f32).min(thumb_h as f32 / thumb_h_px as f32);
                let draw_w = ((thumb_w_px as f32 * fit).round() as i32).clamp(1, thumb_w);
                let draw_h = ((thumb_h_px as f32 * fit).round() as i32).clamp(1, thumb_h);
                let draw_x = thumb_box.left + (thumb_w - draw_w) / 2;
                let draw_y = thumb_box.top + (thumb_h - draw_h) / 2;
                draw_alpha_raster_rect(
                    hdc,
                    draw_x,
                    draw_y,
                    draw_w,
                    draw_h,
                    &thumb.bgra,
                    thumb.width,
                    thumb.height,
                );
            } else {
                let placeholder = RECT {
                    left: thumb_box.left + scale(18, dpi),
                    top: thumb_box.top + scale(10, dpi),
                    right: thumb_box.right - scale(18, dpi),
                    bottom: thumb_box.bottom - scale(10, dpi),
                };
                fill_round_rect(hdc, &placeholder, scale(12, dpi), palette.header_bg);
                let label = if entry.is_dir {
                    "文件夹".to_string()
                } else {
                    folder_extension_label(&entry.name)
                };
                let mut label_rect = placeholder;
                text_out(
                    hdc,
                    &label,
                    &mut label_rect,
                    fonts.body,
                    palette.accent,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }

            {
                let mut label_rect = RECT {
                    left: left + scale(4, dpi),
                    top: thumb_box.bottom + scale(4, dpi),
                    right: left + geometry.cell_w - scale(4, dpi),
                    bottom: row_top + geometry.cell_h - scale(2, dpi),
                };
                let label = fit_wrapped_label(hdc, &entry.name, &label_rect, fonts.body);
                text_out(
                    hdc,
                    &label,
                    &mut label_rect,
                    fonts.body,
                    palette.title_fg,
                    DT_CENTER | DT_WORDBREAK | DT_NOPREFIX,
                );
            }
        }
    }

    if saved != 0 {
        let _ = RestoreDC(hdc, saved);
    }

    if let Some(bar) = geometry.scrollbar {
        fill_round_rect(hdc, &bar.track, scale(3, dpi), palette.header_bg);
        fill_round_rect(hdc, &bar.thumb, scale(3, dpi), palette.dim_fg);
    }

    rows
}

/// Lays out one directory of a ZIP archive: a summary line, then the same
/// clickable rows as the folder card, with unpacked sizes on the right.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_archive(
    hdc: HDC,
    area: &RECT,
    dpi: u32,
    entries: &[(String, bool, u64)],
    total: usize,
    bytes: u64,
    parts: &[String],
    fonts: &Fonts,
    hover: Option<usize>,
) -> Vec<FolderRow> {
    let summary_text = if parts.is_empty() {
        format!("{total} 个项目 · 解压后 {}", human_size(bytes))
    } else {
        format!(
            "{}/ · {total} 个项目 · 解压后 {}",
            parts.join("/"),
            human_size(bytes)
        )
    };
    let mut summary = RECT {
        left: area.left,
        top: area.top,
        right: area.right - scale(280, dpi),
        bottom: area.top + scale(30, dpi),
    };
    text_out(
        hdc,
        &summary_text,
        &mut summary,
        fonts.title,
        theme::current().title_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
    );

    let hint = "单击文件夹进入 · 单击文件预览";
    let mut hint_rect = RECT {
        left: area.right - scale(330, dpi),
        top: area.top,
        right: area.right,
        bottom: area.top + scale(30, dpi),
    };
    text_out(
        hdc,
        hint,
        &mut hint_rect,
        fonts.body,
        theme::current().dim_fg,
        DT_RIGHT | DT_SINGLELINE | DT_END_ELLIPSIS,
    );

    let row_height = scale(30, dpi);
    let mut y = area.top + scale(38, dpi);
    let mut rows = Vec::new();

    for (name, is_dir, size) in entries {
        if y + row_height > area.bottom {
            break;
        }

        let rect = RECT {
            left: area.left,
            top: y,
            right: area.right,
            bottom: y + row_height,
        };
        if hover == Some(rows.len()) {
            fill_round_rect(hdc, &rect, scale(6, dpi), theme::current().header_bg);
        }
        rows.push(FolderRow {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
            index: 0,
            action: if *is_dir {
                RowAction::Enter(name.clone())
            } else {
                RowAction::Open(name.clone())
            },
        });

        if !*is_dir {
            let mut size_rect = RECT {
                left: rect.right - scale(110, dpi),
                top: rect.top,
                right: rect.right - scale(8, dpi),
                bottom: rect.bottom,
            };
            text_out(
                hdc,
                &human_size(*size),
                &mut size_rect,
                fonts.body,
                theme::current().dim_fg,
                DT_RIGHT | DT_SINGLELINE,
            );
        }

        let marker = if *is_dir { "▸" } else { "·" };
        let mut row = RECT {
            left: rect.left + scale(4, dpi),
            right: if *is_dir {
                rect.right
            } else {
                rect.right - scale(118, dpi)
            },
            ..rect
        };
        text_out(
            hdc,
            &format!("{marker}   {name}"),
            &mut row,
            fonts.body,
            if *is_dir {
                theme::current().title_fg
            } else {
                theme::current().dim_fg
            },
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        y += row_height;
    }

    if total > entries.len() {
        let mut more = RECT {
            left: area.left + scale(4, dpi),
            top: y + scale(2, dpi),
            right: area.right,
            bottom: y + scale(28, dpi),
        };
        text_out(
            hdc,
            &format!("还有 {} 项未列出", total - entries.len()),
            &mut more,
            fonts.body,
            theme::current().dim_fg,
            DT_LEFT | DT_SINGLELINE,
        );
    }

    rows
}
