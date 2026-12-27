use super::*;

/// Renders one file, plugins first. Panics are contained here so a broken
/// plugin can only fail its own preview. The flag says whether a plugin
/// produced the result: its text keeps its own spacing instead of being
/// re-flowed as prose.
pub(crate) fn render_file(
    path: &Path,
    parent: isize,
    content_width: i32,
    content_height: i32,
    dpi_scale: f32,
    generation: u64,
) -> Option<(Rendered, bool)> {
    let _guard = RENDER_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    // Waiting behind another render can outlive the preview that asked for it.
    // Leave before doing any work for a file the user has already moved past.
    if !is_current(generation) {
        return None;
    }

    let from_plugin = catch_unwind(AssertUnwindSafe(|| {
        let host = HOST.lock().unwrap_or_else(|error| error.into_inner());
        host.as_ref().and_then(|host| {
            let (_, _, work_w, work_h) = work_area();
            // The ABI reports the scale of the monitor the preview lands on and
            // expresses the offered size in logical pixels; `work_area` is in
            // physical pixels because the process is per-monitor DPI aware.
            let scale = if dpi_scale.is_finite() && dpi_scale > 0.0 {
                dpi_scale
            } else {
                1.0
            };
            let width = (work_w as f32 / scale).round() as i32;
            let height = (work_h as f32 / scale).round() as i32;
            host.render(
                path,
                width,
                height,
                scale,
                crate::theme::is_dark(),
                parent,
                content_width,
                content_height,
            )
        })
    }))
    .unwrap_or_else(|_| {
        crate::log::write("插件渲染时 panic，已隔离");
        None
    });

    if let Some(rendered) = from_plugin {
        return Some((rendered, true));
    }

    if !is_current(generation) {
        return None;
    }

    let target = HostTarget {
        container: parent,
        width: content_width,
        height: content_height,
    };
    let rendered = catch_unwind(AssertUnwindSafe(|| {
        crate::render::builtin(path, Some(target), generation)
    }))
    .unwrap_or(None)
    .unwrap_or_else(|| {
        Rendered::Message(format!("没有可以预览这个文件的方式：{}", path.display()))
    });

    Some((rendered, false))
}

/// True while `generation` is still the preview the user wants to see.
pub(crate) fn is_current(generation: u64) -> bool {
    CURRENT_GENERATION.load(Ordering::SeqCst) == generation
}

/// Hands a finished render to the UI thread. Results for a preview that has
/// already been replaced or closed are dropped on the spot: holding a huge
/// bitmap around just to have the UI throw it away wastes the whole budget.
pub(crate) fn deliver(generation: u64, window: isize, rendered: Rendered, from_plugin: bool) {
    if !is_current(generation) {
        release_result(rendered);
        return;
    }
    {
        let mut pending = PENDING.lock().unwrap_or_else(|error| error.into_inner());
        // Never let a slow older worker overwrite a newer result that is
        // already waiting for the UI thread.
        if pending
            .as_ref()
            .is_some_and(|(waiting, _, _)| *waiting > generation)
        {
            drop(pending);
            release_result(rendered);
            return;
        }
        *pending = Some((generation, rendered, from_plugin));
    }
    unsafe {
        let _ = PostMessageW(
            Some(HWND(window as *mut c_void)),
            MSG_RENDERED,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

pub(crate) fn release_result(rendered: Rendered) {
    match rendered {
        Rendered::Hwnd { hwnd } => crate::host::release_window(hwnd),
        Rendered::OfficeHost { host } => {
            let _ = crate::office_host::close(host);
        }
        _ => {}
    }
}

/// Previous/next file in the same folder, in case-insensitive name order.
pub(crate) fn neighbour(current: &Path, delta: i32) -> Option<PathBuf> {
    let folder = current.parent()?;
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();

    files.sort_by(|left, right| {
        let name = |path: &PathBuf| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        crate::sort::natural_cmp(&name(left), &name(right))
    });

    let index = files.iter().position(|path| path == current)?;
    let target = index as i32 + delta;
    if target < 0 || target as usize >= files.len() {
        return None;
    }

    Some(files[target as usize].clone())
}

pub(crate) fn fit_size(content: &Content, dpi: u32, markdown_height: Option<i32>) -> (i32, i32) {
    let (_, _, work_w, work_h) = work_area();
    let max_w = (work_w as f32 * 0.86) as i32;
    let max_h = (work_h as f32 * 0.86) as i32;
    let clamp = |width: i32, height: i32| (width.min(max_w), height.min(max_h));

    match content {
        Content::Image { width, height, .. } => {
            // The image shares the window with the title band and the padding,
            // so it is fitted into what is left rather than into the whole
            // client area; a 256 px icon should not open a 256 px window.
            let chrome_w = scale(32, dpi);
            let chrome_h = header_height(dpi) + scale(22, dpi);
            let room_w = (max_w - chrome_w).max(1);
            let room_h = (max_h - chrome_h).max(1);

            let fit = (room_w as f32 / *width as f32)
                .min(room_h as f32 / *height as f32)
                .min(1.0);

            let draw_w = (*width as f32 * fit) as i32;
            let draw_h = (*height as f32 * fit) as i32;

            (
                (draw_w + chrome_w).max(scale(420, dpi)).min(max_w),
                (draw_h + chrome_h).max(scale(340, dpi)).min(max_h),
            )
        }
        Content::Text { body, style } => {
            let width = match style {
                TextStyle::Prose => 900,
                TextStyle::Markdown => 880,
                _ => 1000,
            };

            // Markdown already knows how tall it is: the header band, the
            // content padding and the laid-out lines, and nothing else.
            if let (TextStyle::Markdown, Some(total)) = (style, markdown_height) {
                // Title band, the content area's own top/bottom margins and the
                // text pad above and below - the same arithmetic
                // `draw_markdown` does, plus a hairline so a document that
                // fits shows no scroll bar.
                let pad = scale(TEXT_PADDING, dpi);
                let chrome = header_height(dpi) + scale(10, dpi) + scale(12, dpi) + 2 * pad;
                let height = chrome + total + scale(2, dpi);
                return clamp(scale(width, dpi), height.max(scale(240, dpi)));
            }

            // A plugin card is a handful of lines; opening a screen-filling
            // window for it would be mostly empty.
            let height = if *style == TextStyle::Preformatted {
                let lines = body.lines().count().max(1) as i32;
                (64 + 10 + 24 + lines * 26 + 16).min(660)
            } else {
                660
            };
            clamp(scale(width, dpi), scale(height, dpi))
        }
        Content::Folder { .. } => folder_window_size(dpi),
        Content::Archive { entries, .. } => {
            let rows = entries.len() as i32;
            let height = header_height(dpi)
                + scale(10, dpi)
                + scale(38, dpi)
                + rows.max(1) * scale(30, dpi)
                + scale(28, dpi);
            clamp(scale(760, dpi), height.max(scale(240, dpi)))
        }
        Content::Pdf => clamp(scale(1040, dpi), scale(820, dpi)),
        Content::PluginPackage { .. } => clamp(scale(760, dpi), scale(560, dpi)),
        Content::Message(_) | Content::Loading => clamp(scale(600, dpi), scale(300, dpi)),
        Content::Child => clamp(scale(1040, dpi), scale(760, dpi)),
        Content::Empty => clamp(scale(600, dpi), scale(400, dpi)),
    }
}

/// Extensions the web plugin plays as audio; they get a compact player window.
pub(crate) fn is_audio_file(path: Option<&Path>) -> bool {
    path.and_then(|path| path.extension())
        .map(|extension| {
            matches!(
                extension.to_string_lossy().to_ascii_lowercase().as_str(),
                "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "opus"
            )
        })
        .unwrap_or(false)
}

/// Folders have no intrinsic aspect ratio, so every folder listing uses the
/// same landscape window instead of growing tall or wide with its item count.
pub(crate) fn folder_window_size(dpi: u32) -> (i32, i32) {
    // Match the default size of hosted child previews (web pages, CSV,
    // Office, video). Entering such a file from a folder listing then swaps
    // content without the window suddenly jumping to a different rectangle.
    fit_size(&Content::Child, dpi, None)
}

/// A slow preview may have to show the loading window before its content is
/// measured. Give types with a known final window size (Office documents, PDFs,
/// audio, folders) that size up front so they do not jump when the preview arrives.
pub(crate) fn loading_size(path: Option<&Path>, dpi: u32) -> (i32, i32) {
    let Some(path) = path else {
        return fit_size(&Content::Loading, dpi, None);
    };
    if std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
        return folder_window_size(dpi);
    }
    if is_audio_file(Some(path)) {
        return audio_window_size(dpi);
    }
    if crate::office::OfficeKind::from_path(path).is_some() || is_plugin_web_path(path) {
        return fit_size(&Content::Child, dpi, None);
    }
    let is_pdf = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"));
    if is_pdf {
        return fit_size(&Content::Pdf, dpi, None);
    }
    fit_size(&Content::Loading, dpi, None)
}

pub(crate) fn is_plugin_web_path(path: &Path) -> bool {
    path.extension()
        .map(|extension| {
            matches!(
                extension.to_string_lossy().to_ascii_lowercase().as_str(),
                "html"
                    | "htm"
                    | "svg"
                    | "mhtml"
                    | "mht"
                    | "csv"
                    | "tsv"
                    | "psv"
                    | "mp4"
                    | "webm"
                    | "mov"
                    | "m4v"
            )
        })
        .unwrap_or(false)
}

/// Audio previews are a player card, not a full-size web page.
pub(crate) fn audio_window_size(dpi: u32) -> (i32, i32) {
    let (_, _, work_w, work_h) = work_area();
    let max_w = (work_w as f32 * 0.86) as i32;
    let max_h = (work_h as f32 * 0.86) as i32;
    (scale(640, dpi).min(max_w), scale(420, dpi).min(max_h))
}

pub(crate) fn scale(pixels: i32, dpi: u32) -> i32 {
    ((pixels as u32 * dpi) / 96) as i32
}

pub(crate) fn header_height(dpi: u32) -> i32 {
    scale(64, dpi)
}

/// Floating card behind the preview content, drawn on the gray canvas.
pub(crate) fn card_rect(client: &RECT, dpi: u32) -> RECT {
    let pad = scale(12, dpi);
    RECT {
        left: pad,
        top: header_height(dpi) + scale(6, dpi),
        right: (client.right - pad).max(pad + 1),
        bottom: (client.bottom - pad).max(header_height(dpi) + scale(6, dpi) + 1),
    }
}

/// Region inside the content card that content may use (the card border plus
/// a small breathing gap).
pub(crate) fn content_area(client: &RECT, dpi: u32) -> RECT {
    let card = card_rect(client, dpi);
    let inset = scale(4, dpi);
    RECT {
        left: card.left + inset,
        top: card.top + inset,
        right: (card.right - inset).max(card.left + inset + 1),
        bottom: (card.bottom - inset).max(card.top + inset + 1),
    }
}

/// Strip at the bottom of the content area that holds the find bar.
pub(crate) fn find_bar_rect(area: &RECT, dpi: u32) -> RECT {
    let height = scale(FIND_BAR_HEIGHT, dpi);
    RECT {
        left: area.left,
        top: (area.bottom - height).max(area.top),
        right: area.right,
        bottom: area.bottom,
    }
}

/// `<kind> · <size>`, or `<kind> · <n> 项` for folders.
pub(crate) fn describe(path: &Path) -> String {
    let kind = kind_of(path);
    let Ok(metadata) = std::fs::metadata(path) else {
        return kind.to_string();
    };

    if metadata.is_dir() {
        let count = std::fs::read_dir(path)
            .map(|entries| entries.flatten().count())
            .unwrap_or(0);
        return format!("{kind} · {count} 项");
    }

    format!("{kind} · {}", human_size(metadata.len()))
}

pub(crate) fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;

    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub(crate) fn kind_of(path: &Path) -> &'static str {
    if std::fs::metadata(path)
        .map(|meta| meta.is_dir())
        .unwrap_or(false)
    {
        return "文件夹";
    }

    match path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
        .as_str()
    {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "ico" | "svg"
        | "psd" => "图片",
        "csv" | "tsv" | "psv" => "表格",
        "txt" | "log" | "md" | "json" | "xml" | "toml" | "yaml" | "yml" | "ini" | "cfg" => "文本",
        "rs" | "py" | "js" | "ts" | "c" | "h" | "cpp" | "hpp" | "cs" | "go" | "java" | "sh"
        | "css" | "sql" => "代码",
        "html" | "htm" | "mhtml" | "mht" => "网页",
        "torrent" => "种子",
        "pdf" => "PDF",
        "ai" => "设计稿",
        "doc" | "docx" | "wps" => "Word 文档",
        "xls" | "xlsx" | "et" => "表格",
        "ppt" | "pptx" | "dps" => "幻灯片",
        "zip" | "rar" | "7z" | "tar" | "gz" => "压缩包",
        "mp4" | "mkv" | "mov" | "m4v" | "avi" | "webm" => "视频",
        "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "opus" => "音频",
        "lnk" => "快捷方式",
        "ttf" | "otf" | "ttc" | "otc" => "字体",
        "exe" | "dll" | "sys" => "程序",
        _ => "文件",
    }
}

/// Code is shown in a monospace face so columns line up.
/// `.md` / `.markdown` get the light Markdown renderer instead of raw text.
pub(crate) fn is_markdown(path: Option<&Path>) -> bool {
    path.map(|path| {
        let extension = path
            .extension()
            .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        matches!(extension.as_str(), "md" | "markdown" | "mdown")
            || crate::mail::is_mail_extension(path)
    })
    .unwrap_or(false)
}

/// The loading line shown when a preview takes longer than the notice delay.
/// Naming the component in use makes the wait understandable, especially when
/// the machine's Office/WPS preview handler is being started.
pub(crate) fn loading_message(path: &Path) -> String {
    if crate::office::OfficeKind::from_path(path).is_some() {
        return match crate::office::OfficeKind::from_path(path) {
            Some(crate::office::OfficeKind::Word) => "正在导出 Word 页面并生成预览…",
            Some(crate::office::OfficeKind::Excel) => "正在调用本机 Excel/WPS 表格预览组件…",
            Some(crate::office::OfficeKind::PowerPoint) => {
                "正在调用本机 PowerPoint/WPS 演示预览组件…"
            }
            None => "正在生成预览…",
        }
        .to_string();
    }
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "eml" | "msg" => "正在读取邮件内容…".to_string(),
        "pdf" | "ai" => "正在渲染 PDF 页面…".to_string(),
        "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "xz" => {
            "正在读取压缩包目录…".to_string()
        }
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "ico" | "svg"
        | "psd" => "正在解码图片…".to_string(),
        _ if crate::wic::is_wic_extension(path) => "正在调用 Windows 图像组件解码…".to_string(),
        _ => "正在生成预览…".to_string(),
    }
}

/// Full bounds of the monitor under the cursor. The preview is centred on these
/// and not on the work area: "middle of the screen" is what the eye checks, and
/// a taskbar-sized offset is enough to make the window look lopsided.
pub(crate) fn monitor_bounds() -> RECT {
    unsafe {
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);

        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };

        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            return info.rcMonitor;
        }
    }

    RECT {
        left: 0,
        top: 0,
        right: 1280,
        bottom: 800,
    }
}

/// Top-left corner that puts a `width` x `height` window in the exact middle of
/// the monitor under the cursor, nudged back inside when it does not fit.
pub(crate) fn centered(width: i32, height: i32) -> (i32, i32) {
    let bounds = monitor_bounds();
    let span_w = bounds.right - bounds.left;
    let span_h = bounds.bottom - bounds.top;

    (
        bounds.left + ((span_w - width) / 2).max(0),
        bounds.top + ((span_h - height) / 2).max(0),
    )
}

pub(crate) fn work_area() -> (i32, i32, i32, i32) {
    unsafe {
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);

        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };

        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let area = info.rcWork;
            return (
                area.left,
                area.top,
                area.right - area.left,
                area.bottom - area.top,
            );
        }
    }

    (0, 0, 1280, 800)
}

/// Edge mode: take the adaptive window size and scale it proportionally
/// (never shrinking) until one side exactly touches the monitor work area.
pub(crate) fn edge_placement(width: i32, height: i32) -> (i32, i32, i32, i32) {
    let (wx, wy, ww, wh) = work_area();
    edge_placement_in(width, height, (wx, wy, ww, wh))
}

pub(crate) fn edge_placement_in(
    width: i32,
    height: i32,
    work: (i32, i32, i32, i32),
) -> (i32, i32, i32, i32) {
    let (wx, wy, work_w, work_h) = work;
    let (work_w, work_h) = (work_w.max(1), work_h.max(1));
    let (width, height) = (width.max(1), height.max(1));
    let scale_x = work_w as f32 / width as f32;
    let scale_y = work_h as f32 / height as f32;
    let (w, h) = if scale_x <= scale_y {
        (
            work_w,
            ((height as f32 * scale_x).round() as i32).clamp(1, work_h),
        )
    } else {
        (
            ((width as f32 * scale_y).round() as i32).clamp(1, work_w),
            work_h,
        )
    };
    (wx + (work_w - w) / 2, wy + (work_h - h) / 2, w, h)
}
/// Hit-test for resizing the borderless preview window. The window has
/// `WS_THICKFRAME` plus a full-window client rect, so returning one of the
/// HT* edge codes lets Windows run its native resize loop.
pub(crate) unsafe fn resize_hit_test(hwnd: HWND, lparam: LPARAM) -> LRESULT {
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err() {
        return LRESULT(HTCLIENT as isize);
    }
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    let local_x = x - rect.left;
    let local_y = y - rect.top;
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if local_x < 0 || local_y < 0 || local_x >= width || local_y >= height {
        return LRESULT(HTCLIENT as isize);
    }
    let border = scale(6, GetDpiForWindow(hwnd).max(96)).max(4);
    let left = local_x < border;
    let right = local_x >= width - border;
    let top = local_y < border;
    let bottom = local_y >= height - border;
    let hit = match (left, right, top, bottom) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, _, _, _) => HTLEFT,
        (_, true, _, _) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (_, _, _, true) => HTBOTTOM,
        _ => HTCLIENT,
    };
    LRESULT(hit as isize)
}
