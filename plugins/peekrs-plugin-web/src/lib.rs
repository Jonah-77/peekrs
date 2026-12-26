//! peekrs plugin: web pages, audio and video, rendered by the WebView2 runtime.
//!
//! Unlike the torrent plugin, this one does not hand pixels back: the host
//! gives it a container window and the plugin puts a real WebView2 window into
//! it, so links scroll, video has its native controls and CSS animations run.
//! Audio files get a small theme-aware player page with play/pause, seeking
//! and elapsed/total time instead of the browser's bare media document.
//!
//! Each preview runs on its own STA thread that owns a child window and a
//! message loop. `release_window` never touches the WebView2 objects directly
//! (they belong to that thread): it only posts a quit message to it.

use std::cell::RefCell;
use std::ffi::c_void;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

use peekrs_abi::{rc, PluginVTable, PreviewRequest, PreviewResult};

/// `Result` with the message type this plugin passes back to the host.
type Outcome<T> = std::result::Result<T, String>;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Globalization::{MultiByteToWideChar, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    LoadCursorW, PostThreadMessageW, RegisterClassW, SendMessageW, TranslateMessage, IDC_ARROW,
    MSG, WINDOW_EX_STYLE, WM_APP, WM_ERASEBKGND, WM_SIZE, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN,
};

/// Posted to the plugin thread to tear its preview down.
const WM_APP_CLOSE: u32 = WM_APP + 0x51;
/// Sent to the plugin child window from the host UI thread to step through
/// WebView2's own page history. wparam: 0 = Back, 1 = Forward.
const WM_APP_NAVIGATE: u32 = WM_APP + 0x52;

/// Window class of the child window WebView2 is parented to.
const CHILD_CLASS: PCWSTR = w!("peekrs-webview");

/// The viewer currently on screen, so `release_window` can reach its thread.
struct Active {
    hwnd: isize,
    thread_id: u32,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

/// The WebView2 environment is not safe to share between preview threads:
/// it is an STA object and its methods only run on the thread that created
/// it. The prewarmed environment used to be stored in a global, and every
/// preview thread reusing that pointer failed with `RPC_E_WRONG_THREAD`
/// (0x802A000C). Creating the environment on the preview thread itself is the
/// only reliable option; WebView2 reuses the same Edge browser process for
/// the same user-data folder, so the browser stays warm across previews.
/// The runtime is still prewarmed at startup so the browser process is up.
fn prewarm_environment() {
    std::thread::spawn(|| {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        match create_environment_uncached(&user_data_folder()) {
            Ok(_) => log("prewarm: WebView2 environment ready"),
            Err(error) => log(&format!("prewarm: environment failed: {error}")),
        }
    });
}

thread_local! {
    /// The controller lives on the thread that created it; `WM_SIZE` on the
    /// child window runs on that same thread, so a thread local is enough.
    static CONTROLLER: RefCell<Option<ICoreWebView2Controller>> = const { RefCell::new(None) };
}

fn log(message: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("peekrs-web.log");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{message}");
    }
}

/// `file:///C:/a/b%20c.html` for `C:\a\b c.html`.
fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut url = String::from("file:///");
    // `\\server\share` becomes `file://server/share`, not `file:////server`.
    let text = if let Some(rest) = text.strip_prefix("//") {
        url = String::from("file://");
        rest.to_string()
    } else {
        text.trim_start_matches('/').to_string()
    };

    for &byte in text.as_bytes() {
        let keep =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/' | b':');
        if keep {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

fn is_video(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .as_deref(),
        Some("mp4" | "webm" | "mov" | "m4v")
    )
}

fn is_audio(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .as_deref(),
        Some("mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "opus")
    )
}

fn is_svg(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.eq_ignore_ascii_case("svg"))
        .unwrap_or(false)
}

fn is_mht(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| matches!(extension.to_ascii_lowercase().as_str(), "mht" | "mhtml"))
        .unwrap_or(false)
}

fn is_table(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "csv" | "tsv" | "psv"
            )
        })
        .unwrap_or(false)
}

fn table_delimiter(path: &Path) -> char {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("tsv") => '\t',
        Some("psv") => '|',
        _ => ',',
    }
}

/// Plain text decoder shared by the CSV table viewer: UTF-16 with BOM,
/// UTF-8 (with or without BOM), then GB18030 for Chinese CSV exports.
fn decode_table_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    let rest = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(rest) {
        Ok(text) => return text.to_owned(),
        Err(error) => {
            // A file cut at the 2 MB limit can end in the middle of a UTF-8
            // sequence; keep the valid prefix as UTF-8 instead of falling
            // through to the GB18030 decoder.
            if error.valid_up_to() + 4 >= rest.len() {
                return String::from_utf8_lossy(rest).into_owned();
            }
        }
    }
    const CP_GB18030: u32 = 54936;
    let needed =
        unsafe { MultiByteToWideChar(CP_GB18030, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), rest, None) };
    if needed > 0 {
        let mut wide = vec![0u16; needed as usize];
        let written = unsafe {
            MultiByteToWideChar(
                CP_GB18030,
                MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
                rest,
                Some(&mut wide),
            )
        };
        if written > 0 {
            wide.truncate(written as usize);
            return String::from_utf16_lossy(&wide);
        }
    }
    String::from_utf8_lossy(rest).into_owned()
}

const MAX_TABLE_ROWS: usize = 2000;
const MAX_TABLE_COLS: usize = 80;

struct ParsedTable {
    rows: Vec<Vec<String>>,
    truncated_rows: bool,
    truncated_cols: bool,
}

/// RFC 4180-style parsing: quoted fields may contain the delimiter, doubled
/// quotes, and line breaks.
fn parse_table(text: &str, delimiter: char) -> ParsedTable {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut truncated_rows = false;
    let mut truncated_cols = false;
    let mut chars = text.chars().peekable();

    let push_field = |row: &mut Vec<String>, field: &mut String, truncated_cols: &mut bool| {
        if row.len() < MAX_TABLE_COLS {
            row.push(std::mem::take(field));
        } else {
            field.clear();
            *truncated_cols = true;
        }
    };

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else if ch == '"' && field.is_empty() {
            in_quotes = true;
        } else if ch == delimiter {
            push_field(&mut row, &mut field, &mut truncated_cols);
        } else if ch == '\n' {
            push_field(&mut row, &mut field, &mut truncated_cols);
            rows.push(std::mem::take(&mut row));
            if rows.len() >= MAX_TABLE_ROWS {
                truncated_rows = true;
                break;
            }
        } else if ch != '\r' {
            field.push(ch);
        }
    }
    if !truncated_rows && (!field.is_empty() || !row.is_empty()) {
        push_field(&mut row, &mut field, &mut truncated_cols);
        rows.push(row);
    }

    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    for row in &mut rows {
        row.resize(cols, String::new());
    }
    ParsedTable {
        rows,
        truncated_rows,
        truncated_cols,
    }
}

fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn short_hash(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

const TABLE_VIEWER: &str = r##"<!doctype html>
<html><head><meta charset="utf-8"><style>
:root{--bg:#ffffff;--fg:#2f3742;--dim:#7a8492;--line:#e4e8ef;--head:#f6f8fb;--stripe:#fafbfd;--accent:#2f6fed}
html.dark{--bg:#1d2026;--fg:#d3dae2;--dim:#949eaa;--line:#30363f;--head:#262a31;--stripe:#20232a;--accent:#60a5fa}
html,body{margin:0;height:100%;background:var(--bg);color:var(--fg);font-family:"Segoe UI","Microsoft YaHei UI","Microsoft YaHei",sans-serif;font-size:13px}
.wrap{height:100%;overflow:auto;padding:12px 16px 24px;box-sizing:border-box}
.meta{color:var(--dim);font-size:12px;margin:0 0 10px;display:flex;gap:12px;flex-wrap:wrap}
.meta strong{color:var(--accent);font-weight:600}
table{border-collapse:separate;border-spacing:0;min-width:100%;width:max-content;border-top:1px solid var(--line);border-left:1px solid var(--line)}
th,td{padding:7px 12px;border-right:1px solid var(--line);border-bottom:1px solid var(--line);white-space:nowrap;max-width:460px;overflow:hidden;text-overflow:ellipsis;text-align:left;vertical-align:top}
th{position:sticky;top:0;z-index:2;background:var(--head);font-weight:600}
tbody tr:nth-child(even) td{background:var(--stripe)}
tbody tr:hover td{background:color-mix(in srgb,var(--accent) 10%,transparent)}
.empty{color:var(--dim);padding:24px 0}
</style></head><body><div class="wrap"><div class="meta" id="meta"></div><div id="table"></div></div>
<script>
const payload = window.__TABLE__;
document.documentElement.classList.toggle('dark', payload.dark === 1);
const rows = payload.rows;
const cols = rows.length ? rows[0].length : 0;
const notes = [rows.length + ' 行 × ' + cols + ' 列'];
if (payload.truncatedRows) notes.push('只显示前 ' + rows.length + ' 行');
if (payload.truncatedCols) notes.push('只显示前 ' + cols + ' 列');
const meta = document.getElementById('meta');
meta.innerHTML = '<strong>' + payload.kind + '</strong><span>' + notes.join(' · ') + '</span><span>' + payload.name + '</span>';
if (!rows.length) {
  document.getElementById('table').innerHTML = '<div class="empty">空表格</div>';
} else {
  const esc = (s) => s.replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;').replace(/'/g,'&#39;');
  let html = '<table><thead><tr>';
  for (const cell of rows[0]) html += '<th title="' + esc(cell) + '">' + esc(cell) + '</th>';
  html += '</tr></thead><tbody>';
  for (let r = 1; r < rows.length; r++) {
    html += '<tr>';
    for (const cell of rows[r]) html += '<td title="' + esc(cell) + '">' + esc(cell) + '</td>';
    html += '</tr>';
  }
  html += '</tbody></table>';
  document.getElementById('table').innerHTML = html;
}
</script></body></html>"##;

fn table_viewer_url(path: &Path, dark: bool) -> String {
    let folder = user_data_folder();
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) => {
            log(&format!(
                "read table failed: {error} for {}",
                path.display()
            ));
            return file_url(path);
        }
    };
    const MAX_TABLE_BYTES: usize = 2 * 1024 * 1024;
    let mut bytes = Vec::with_capacity(MAX_TABLE_BYTES + 1);
    if let Err(error) = file
        .by_ref()
        .take((MAX_TABLE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
    {
        log(&format!(
            "read table failed: {error} for {}",
            path.display()
        ));
        return file_url(path);
    }
    let truncated = bytes.len() > MAX_TABLE_BYTES;
    if truncated {
        bytes.truncate(MAX_TABLE_BYTES);
    }
    let text = decode_table_text(&bytes);
    let parsed = parse_table(&text, table_delimiter(path));
    let kind = match table_delimiter(path) {
        '\t' => "TSV",
        '|' => "PSV",
        _ => "CSV",
    };
    let mut payload = String::from("{\"dark\":");
    payload.push_str(if dark { "1" } else { "0" });
    payload.push_str(",\"kind\":\"");
    payload.push_str(kind);
    payload.push_str("\",\"name\":\"");
    payload.push_str(
        &html_escape(
            &path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
        )
        .replace('\\', "\\\\"),
    );
    payload.push_str("\",\"truncatedRows\":");
    payload.push_str(if parsed.truncated_rows || truncated {
        "true"
    } else {
        "false"
    });
    payload.push_str(",\"truncatedCols\":");
    payload.push_str(if parsed.truncated_cols {
        "true"
    } else {
        "false"
    });
    payload.push_str(",\"rows\":[");
    for (row_index, row) in parsed.rows.iter().enumerate() {
        if row_index > 0 {
            payload.push(',');
        }
        payload.push('[');
        for (cell_index, cell) in row.iter().enumerate() {
            if cell_index > 0 {
                payload.push(',');
            }
            payload.push('"');
            // JSON string escaping for the generated inline payload. `<` and
            // `>` are escaped too so a cell containing `</script>` cannot end
            // the page's script block.
            let escaped = cell.replace('\\', "\\\\").replace('"', "\\\"");
            payload.push_str(
                &escaped
                    .replace('\n', "\\n")
                    .replace('\r', "\\r")
                    .replace('<', "\\u003c")
                    .replace('>', "\\u003e"),
            );
            payload.push('"');
        }
        payload.push(']');
    }
    payload.push_str("]}");

    let viewer = folder.join(format!("table-view-{:016x}.html", short_hash(&bytes)));
    let html = TABLE_VIEWER.replace("window.__TABLE__", &payload);
    if let Err(error) = std::fs::write(&viewer, html) {
        log(&format!("write table page failed: {error}"));
        return file_url(path);
    }
    file_url(&viewer)
}

/// Single-file web archives saved by browsers. WebView2 does not reliably
/// render local `.mht` navigation, so the MIME parts are unpacked into a
/// mirrored folder under the plugin's data directory and the page opens as
/// plain local HTML with its images, styles and scripts next to it.
fn mht_viewer_url(path: &Path) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    let mut file = std::fs::File::open(path).ok()?;
    const MAX_MHT_BYTES: usize = 96 * 1024 * 1024;
    let mut bytes = Vec::new();
    if file
        .by_ref()
        .take((MAX_MHT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return None;
    }
    if bytes.len() > MAX_MHT_BYTES {
        log("mht is larger than 96 MB");
        return None;
    }

    let parts = parse_mht_parts(&bytes)?;
    let root_index = parts
        .iter()
        .position(|part| part.content_type == "text/html")
        .or_else(|| {
            parts.iter().position(|part| {
                part.location.as_deref().is_some_and(|location| {
                    let location = location.split(['?', '#']).next().unwrap_or(location);
                    location.ends_with(".htm") || location.ends_with(".html")
                })
            })
        })?;

    let mut seed = path.as_os_str().to_string_lossy().into_owned();
    if let Ok(modified) = metadata.modified() {
        seed.push_str(&format!(
            ":{:?}",
            modified.duration_since(std::time::UNIX_EPOCH)
        ));
    }
    seed.push_str(&format!(":{}", metadata.len()));
    let folder = user_data_folder().join(format!("mht-view-{:016x}", short_hash(seed.as_bytes())));
    if std::fs::create_dir_all(&folder).is_err() {
        return None;
    }

    let root_location = parts[root_index].location.as_deref();
    let root_host = root_location.and_then(url_host);
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut local_paths: Vec<PathBuf> = Vec::with_capacity(parts.len());
    for (index, part) in parts.iter().enumerate() {
        let mut relative = mht_local_path(
            part.location.as_deref(),
            root_host.as_deref(),
            index,
            &part.content_type,
            index == root_index,
        );
        let mut candidate = relative.clone();
        let mut suffix = 1usize;
        while !used.insert(candidate.to_string_lossy().to_ascii_lowercase()) {
            let stem = relative
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("part-{index}"));
            let extension = relative
                .extension()
                .map(|extension| format!(".{}", extension.to_string_lossy()))
                .unwrap_or_default();
            candidate = relative.with_file_name(format!("{stem}-{suffix}{extension}"));
            suffix += 1;
        }
        relative = candidate;
        local_paths.push(relative);
    }

    let mut replacements: Vec<(String, String)> = Vec::new();
    for (part, relative) in parts.iter().zip(&local_paths) {
        if let Some(location) = &part.location {
            let target = file_url(&folder.join(relative));
            replacements.push((location.clone(), target.clone()));
            let escaped = html_escape(location);
            if escaped != *location {
                replacements.push((escaped, target));
            }
        }
    }
    replacements.sort_by_key(|left| std::cmp::Reverse(left.0.len()));

    for (index, (part, relative)) in parts.iter().zip(&local_paths).enumerate() {
        let destination = folder.join(relative);
        if let Some(parent) = destination.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let written = if is_mht_text(&part.content_type) {
            let mut text = decode_table_text(&part.body);
            for (needle, replacement) in &replacements {
                if text.contains(needle.as_str()) {
                    text = text.replace(needle.as_str(), replacement);
                }
            }
            if part.content_type == "text/html" || part.content_type == "application/xhtml+xml" {
                text = ensure_utf8_meta(&text);
            }
            std::fs::write(&destination, text.as_bytes())
        } else {
            std::fs::write(&destination, &part.body)
        };
        if written.is_err() {
            log(&format!("write mht part failed: {}", destination.display()));
            return None;
        }
        if index == root_index {
            log(&format!("mht unpacked to {}", destination.display()));
        }
    }
    Some(file_url(&folder.join(&local_paths[root_index])))
}

struct MhtPart {
    content_type: String,
    location: Option<String>,
    body: Vec<u8>,
}

fn parse_mht_parts(bytes: &[u8]) -> Option<Vec<MhtPart>> {
    let (header_bytes, body) = split_header_body(bytes)?;
    let headers = parse_mime_headers(header_bytes);
    let content_type = header_value(&headers, "content-type").unwrap_or_default();
    let boundary = content_type
        .split(';')
        .skip(1)
        .filter_map(|segment| {
            let (key, value) = segment.split_once('=')?;
            key.trim()
                .eq_ignore_ascii_case("boundary")
                .then(|| value.trim().trim_matches('"').to_string())
        })
        .next()?;
    if boundary.is_empty() {
        return None;
    }

    let mut parts = Vec::new();
    for raw in split_multipart(body, &boundary) {
        let Some((part_header_bytes, part_body)) = split_header_body(raw) else {
            continue;
        };
        let part_headers = parse_mime_headers(part_header_bytes);
        let part_type =
            header_value(&part_headers, "content-type").unwrap_or("application/octet-stream");
        let mime = part_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let location =
            header_value(&part_headers, "content-location").map(|value| value.trim().to_string());
        let encoding = header_value(&part_headers, "content-transfer-encoding")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let decoded = if encoding == "quoted-printable" {
            decode_quoted_printable(part_body)
        } else if encoding == "base64" {
            decode_base64(part_body)
        } else {
            part_body.to_vec()
        };
        parts.push(MhtPart {
            content_type: mime,
            location,
            body: decoded,
        });
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts)
    }
}

fn is_mht_text(content_type: &str) -> bool {
    content_type.starts_with("text/")
        || matches!(
            content_type,
            "image/svg+xml"
                | "application/xhtml+xml"
                | "application/xml"
                | "application/javascript"
                | "application/json"
        )
}

fn ensure_utf8_meta(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if let Some(head) = lower.find("<head") {
        if let Some(close) = text[head..].find('>') {
            let insert_at = head + close + 1;
            let mut out = String::with_capacity(text.len() + 32);
            out.push_str(&text[..insert_at]);
            out.push_str("<meta charset=\"utf-8\">");
            out.push_str(&text[insert_at..]);
            return out;
        }
    }
    format!("<meta charset=\"utf-8\">{text}")
}

fn split_header_body(data: &[u8]) -> Option<(&[u8], &[u8])> {
    if let Some(position) = data.windows(4).position(|window| window == b"\r\n\r\n") {
        return Some((&data[..position], &data[position + 4..]));
    }
    if let Some(position) = data.windows(2).position(|window| window == b"\n\n") {
        return Some((&data[..position], &data[position + 2..]));
    }
    None
}

fn parse_mime_headers(raw: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(raw);
    let mut unfolded: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(last) = unfolded.last_mut() {
                last.push(' ');
                last.push_str(line.trim());
            }
        } else {
            unfolded.push(line.trim_end_matches('\r').to_string());
        }
    }
    let mut headers = Vec::new();
    for line in unfolded {
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    headers
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn split_multipart<'a>(body: &'a [u8], boundary: &str) -> Vec<&'a [u8]> {
    let marker = format!("--{boundary}").into_bytes();
    let mut positions = Vec::new();
    let mut index = 0usize;
    while index + marker.len() <= body.len() {
        if &body[index..index + marker.len()] == marker.as_slice()
            && (index == 0 || body[index - 1] == b'\n')
        {
            positions.push(index);
            index += marker.len();
        } else {
            index += 1;
        }
    }
    let mut parts = Vec::new();
    for (part_index, &start) in positions.iter().enumerate() {
        let mut cursor = start + marker.len();
        if body.get(cursor) == Some(&b'-') && body.get(cursor + 1) == Some(&b'-') {
            break;
        }
        while cursor < body.len() && body[cursor] != b'\n' {
            cursor += 1;
        }
        if cursor >= body.len() {
            break;
        }
        cursor += 1;
        let mut end = positions.get(part_index + 1).copied().unwrap_or(body.len());
        if part_index + 1 < positions.len() {
            if end >= 2 && &body[end - 2..end] == b"\r\n" {
                end -= 2;
            } else if end >= 1 && body[end - 1] == b'\n' {
                end -= 1;
            }
        }
        if cursor <= end {
            parts.push(&body[cursor..end]);
        }
    }
    parts
}

fn decode_quoted_printable(input: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(input.len());
    let mut index = 0usize;
    while index < input.len() {
        if input[index] == b'=' {
            if input.get(index + 1) == Some(&b'\r') && input.get(index + 2) == Some(&b'\n') {
                index += 3;
                continue;
            }
            if input.get(index + 1) == Some(&b'\n') {
                index += 2;
                continue;
            }
            if index + 2 < input.len() {
                if let (Some(high), Some(low)) =
                    (hex_digit(input[index + 1]), hex_digit(input[index + 2]))
                {
                    output.push((high << 4) | low);
                    index += 3;
                    continue;
                }
            }
        }
        output.push(input[index]);
        index += 1;
    }
    output
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_base64(input: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for &byte in input {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => continue,
        };
        buffer = ((buffer << 6) | u32::from(value)) & 0xFFFF;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push(((buffer >> bits) & 0xFF) as u8);
        }
    }
    output
}

fn url_host(location: &str) -> Option<String> {
    let (_, rest) = location.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

fn sanitize_segment(segment: &str) -> String {
    let mut cleaned = String::new();
    for ch in segment.chars() {
        match ch {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\' | '/' | '\0' => cleaned.push('_'),
            ch if ch.is_control() => cleaned.push('_'),
            _ => cleaned.push(ch),
        }
    }
    let trimmed = cleaned.trim().trim_end_matches('.').to_string();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        String::new()
    } else {
        trimmed
    }
}

fn extension_for_mime(content_type: &str) -> &'static str {
    match content_type {
        "text/html" | "application/xhtml+xml" => "html",
        "text/css" => "css",
        "text/javascript" | "application/javascript" => "js",
        "image/svg+xml" => "svg",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/x-icon" | "image/vnd.microsoft.icon" => "ico",
        "font/woff2" | "application/font-woff2" => "woff2",
        "font/woff" | "application/font-woff" => "woff",
        "font/ttf" | "application/x-font-ttf" => "ttf",
        "application/json" => "json",
        "text/xml" | "application/xml" => "xml",
        _ => "bin",
    }
}

fn mht_local_path(
    location: Option<&str>,
    root_host: Option<&str>,
    index: usize,
    content_type: &str,
    is_root: bool,
) -> PathBuf {
    let default_extension = extension_for_mime(content_type);
    let Some(location) = location else {
        return PathBuf::from(format!("resource-{index}.{default_extension}"));
    };
    let without_scheme = location
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(location);
    let (host, rest) = match without_scheme.split_once('/') {
        Some((host, rest)) => (host.to_ascii_lowercase(), rest),
        None => (without_scheme.to_ascii_lowercase(), ""),
    };
    let path = rest.split(['?', '#']).next().unwrap_or("");
    let mut relative = PathBuf::new();
    if root_host.is_some_and(|root| !root.eq_ignore_ascii_case(&host)) && !host.is_empty() {
        relative.push("__host");
        let host_folder = sanitize_segment(&host);
        if !host_folder.is_empty() {
            relative.push(host_folder);
        }
    }
    let mut segments = Vec::new();
    for raw in path.split('/') {
        let segment = sanitize_segment(raw);
        if !segment.is_empty() {
            segments.push(segment);
        }
    }
    if segments.is_empty() {
        segments.push(if is_root {
            "index".to_string()
        } else {
            format!("part-{index}")
        });
    }
    let last = segments.len() - 1;
    let current_ext = Path::new(&segments[last])
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase());
    let needs_extension = if is_root {
        !matches!(current_ext.as_deref(), Some("html" | "htm" | "xhtml"))
    } else {
        match content_type {
            "text/css" => current_ext.as_deref() != Some("css"),
            "text/javascript" | "application/javascript" => current_ext.as_deref() != Some("js"),
            "text/html" | "application/xhtml+xml" => {
                !matches!(current_ext.as_deref(), Some("html" | "htm" | "xhtml"))
            }
            "image/svg+xml" => current_ext.as_deref() != Some("svg"),
            _ => current_ext.is_none(),
        }
    };
    if needs_extension {
        segments[last] = format!("{}.{}", segments[last], default_extension);
    }
    for segment in segments {
        relative.push(segment);
    }
    relative
}

/// Page used to show an SVG file centred on the window's background instead of
/// letting the browser paint it at its intrinsic size in the top-left corner.
/// It reads the image URL from the fragment and the background colour from the
/// query string.
const SVG_VIEWER: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><style>
html,body{height:100%;margin:0;overflow:hidden;background:#1e1e1e}
body{display:flex;align-items:center;justify-content:center;padding:20px;box-sizing:border-box}
img{max-width:100%;max-height:100%;object-fit:contain;display:block}
</style></head><body><img id="view" alt=""><script>
const bg = new URLSearchParams(location.search).get('bg');
if (bg) { document.documentElement.style.background = '#' + bg; document.body.style.background = '#' + bg; }
const raw = location.hash.slice(1);
if (raw) document.getElementById('view').src = decodeURIComponent(raw);
</script></body></html>"#;

fn svg_viewer_url(svg: &Path, dark: bool) -> String {
    let folder = user_data_folder();
    let viewer = folder.join("svg-view.html");
    let _ = std::fs::write(&viewer, SVG_VIEWER);
    let bg = if dark { "1b1b1f" } else { "f3f3f5" };
    format!(
        "{}?bg={bg}#{}",
        file_url(&viewer),
        encode_component(&file_url(svg))
    )
}

/// Page used for audio files: a compact, theme-aware player reading the file
/// name (`name`) and the encoded file URL (`src`) from the query string.
const AUDIO_VIEWER: &str = r##"<!doctype html>
<html><head><meta charset="utf-8"><style>
:root{--bg:#ffffff;--fg:#2f3742;--dim:#7a8492;--accent:#2f6fed;--track:#e4e8ef}
html.dark{--bg:#1d2026;--fg:#d3dae2;--dim:#949eaa;--accent:#60a5fa;--track:#30363f}
html,body{height:100%;margin:0;overflow:hidden;background:var(--bg);color:var(--fg);font-family:"Segoe UI","Microsoft YaHei UI","Microsoft YaHei",sans-serif}
body{display:flex;align-items:center;justify-content:center}
.card{width:min(560px,84vw);display:flex;flex-direction:column;align-items:center;gap:16px;user-select:none}
.art{width:104px;height:104px;border-radius:50%;background:linear-gradient(145deg,rgba(255,255,255,.32),rgba(255,255,255,0) 55%),var(--accent);display:flex;align-items:center;justify-content:center;box-shadow:0 12px 30px rgba(0,0,0,.22)}
.art svg{width:46px;height:46px;fill:var(--bg)}
.name{font-size:20px;font-weight:600;text-align:center;word-break:break-all;line-height:1.35;max-height:3.9em;overflow:hidden}
.hint{font-size:13px;color:var(--dim);margin-top:-6px}
.player{width:100%;display:flex;align-items:center;gap:14px}
button.play{flex:none;width:54px;height:54px;border-radius:50%;border:0;background:var(--accent);color:var(--bg);cursor:pointer;display:flex;align-items:center;justify-content:center;transition:transform .12s ease,filter .12s ease}
button.play:hover{filter:brightness(1.08)}
button.play:active{transform:scale(.95)}
button.play svg{width:22px;height:22px;fill:currentColor}
.time{font-variant-numeric:tabular-nums;font-size:13px;color:var(--dim);min-width:42px;text-align:center}
input[type=range]{-webkit-appearance:none;appearance:none;flex:1;height:6px;border-radius:999px;background:linear-gradient(to right,var(--accent) 0%,var(--accent) var(--p,0%),var(--track) var(--p,0%),var(--track) 100%);outline:none;cursor:pointer}
input[type=range]::-webkit-slider-thumb{-webkit-appearance:none;width:14px;height:14px;border-radius:50%;background:var(--accent);box-shadow:0 0 0 3px var(--bg);cursor:pointer}
.status{font-size:12px;color:var(--dim);min-height:1em;text-align:center}
audio{display:none}
</style></head><body>
<div class="card">
  <div class="art"><svg viewBox="0 0 24 24"><path d="M12 3v10.55c-.59-.34-1.27-.55-2-.55-2.21 0-4 1.79-4 4s1.79 4 4 4 4-1.79 4-4V7h4V3h-6z"/></svg></div>
  <div class="name" id="name"></div>
  <div class="hint">点击播放 · 按空格关闭预览</div>
  <div class="player">
    <button class="play" id="toggle" title="播放 / 暂停"><svg id="icon" viewBox="0 0 24 24"><path d="M8 5v14l11-7z"/></svg></button>
    <span class="time" id="cur">0:00</span>
    <input type="range" id="seek" min="0" max="1000" value="0" aria-label="进度">
    <span class="time" id="dur">0:00</span>
  </div>
  <div class="status" id="status"></div>
  <audio id="audio" preload="metadata"></audio>
</div>
<script>
const audio = document.getElementById('audio');
const toggle = document.getElementById('toggle');
const icon = document.getElementById('icon');
const seek = document.getElementById('seek');
const cur = document.getElementById('cur');
const dur = document.getElementById('dur');
const statusLine = document.getElementById('status');
const nameLine = document.getElementById('name');
const params = new URLSearchParams(location.search);
if (params.get('dark') === '1') document.documentElement.classList.add('dark');
const fileName = params.get('name') || '';
nameLine.textContent = fileName;
nameLine.title = fileName;
const src = params.get('src');
function fmt(value) {
  if (!isFinite(value) || value < 0) return '0:00';
  let total = Math.floor(value);
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  if (hours > 0) return hours + ':' + String(minutes).padStart(2, '0') + ':' + String(seconds).padStart(2, '0');
  return minutes + ':' + String(seconds).padStart(2, '0');
}
function showPlaying(playing) {
  icon.innerHTML = playing ? '<path d="M6 5h4v14H6zm8 0h4v14h-4z"/>' : '<path d="M8 5v14l11-7z"/>';
  toggle.title = playing ? '暂停' : '播放';
}
function paintSeek(ratio) {
  const pct = Math.max(0, Math.min(100, ratio * 100));
  seek.value = String(Math.round(pct * 10));
  seek.style.setProperty('--p', pct + '%');
}
if (src) audio.src = src; else statusLine.textContent = '没有音频地址';
toggle.addEventListener('click', () => {
  if (audio.paused) {
    audio.play().catch((error) => {
      statusLine.textContent = '无法播放：' + (error && error.message ? error.message : error);
    });
  } else {
    audio.pause();
  }
});
audio.addEventListener('play', () => { showPlaying(true); statusLine.textContent = ''; });
audio.addEventListener('pause', () => showPlaying(false));
audio.addEventListener('ended', () => { showPlaying(false); paintSeek(0); cur.textContent = '0:00'; });
audio.addEventListener('loadedmetadata', () => { dur.textContent = fmt(audio.duration); });
audio.addEventListener('durationchange', () => { dur.textContent = fmt(audio.duration); });
audio.addEventListener('timeupdate', () => {
  if (!isFinite(audio.duration) || audio.duration <= 0) return;
  const ratio = Math.min(1, audio.currentTime / audio.duration);
  cur.textContent = fmt(audio.currentTime);
  paintSeek(ratio);
});
seek.addEventListener('input', () => {
  const total = audio.duration;
  if (!isFinite(total) || total <= 0) return;
  const ratio = Number(seek.value) / 1000;
  audio.currentTime = ratio * total;
  cur.textContent = fmt(audio.currentTime);
  seek.style.setProperty('--p', (ratio * 100) + '%');
});
audio.addEventListener('error', () => {
  const code = audio.error ? audio.error.code : 0;
  statusLine.textContent = code === 4 ? '浏览器无法解码这个音频格式' : '无法读取这个音频文件';
});
let autoTried = false;
audio.addEventListener('canplay', () => {
  if (autoTried) return;
  autoTried = true;
  if (audio.paused) audio.play().catch(() => {});
});
document.addEventListener('keydown', (event) => {
  if (event.key === 'Enter') toggle.click();
});
</script></body></html>"##;

fn audio_viewer_url(audio: &Path, dark: bool) -> String {
    let folder = user_data_folder();
    let viewer = folder.join("audio-view.html");
    let _ = std::fs::write(&viewer, AUDIO_VIEWER);
    let name = audio
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!(
        "{}?dark={}&name={}&src={}",
        file_url(&viewer),
        if dark { 1 } else { 0 },
        encode_component(&name),
        encode_component(&file_url(audio))
    )
}

fn encode_component(text: &str) -> String {
    let mut out = String::new();
    for &byte in text.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `%LOCALAPPDATA%\peekrs\webview2`, created on demand.
fn user_data_folder() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let folder = base.join("peekrs").join("webview2");
    let _ = std::fs::create_dir_all(&folder);
    folder
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Keeps the WebView sized to the child window.
unsafe extern "system" fn child_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_ERASEBKGND => LRESULT(1),
        WM_APP_NAVIGATE => {
            // Runs on the plugin thread, where the WebView2 objects live.
            let handled = CONTROLLER.with(|slot| {
                let Some(controller) = slot.borrow().clone() else {
                    return false;
                };
                let Ok(webview) = controller.CoreWebView2() else {
                    return false;
                };
                let back = wparam.0 == 0;
                let mut can = windows::core::BOOL(0);
                let queried = if back {
                    webview.CanGoBack(&mut can)
                } else {
                    webview.CanGoForward(&mut can)
                };
                if queried.is_err() || can.0 == 0 {
                    return false;
                }
                let moved = if back {
                    webview.GoBack()
                } else {
                    webview.GoForward()
                };
                moved.is_ok()
            });
            LRESULT(i32::from(handled) as isize)
        }
        WM_SIZE => {
            let mut client = RECT::default();
            if GetClientRect(hwnd, &mut client).is_ok() {
                let bounds = RECT {
                    left: 0,
                    top: 0,
                    right: client.right - client.left,
                    bottom: client.bottom - client.top,
                };
                CONTROLLER.with(|slot| {
                    if let Some(controller) = slot.borrow().as_ref() {
                        let _ = controller.SetBounds(bounds);
                    }
                });
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

fn create_environment_uncached(user_data: &Path) -> Outcome<ICoreWebView2Environment> {
    let folder = wide(&user_data.to_string_lossy());
    let (sender, receiver) = mpsc::channel();

    let started = CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(folder.as_ptr()),
                None::<&ICoreWebView2EnvironmentOptions>,
                &handler,
            )
            .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |error, environment| {
            let outcome = match (error, environment) {
                (Ok(()), Some(environment)) => Ok(environment),
                (Ok(()), None) => Err("WebView2 没有返回环境对象".to_string()),
                (Err(error), _) => Err(error.to_string()),
            };
            let _ = sender.send(outcome);
            Ok(())
        }),
    );

    match started {
        Ok(()) => receiver
            .try_recv()
            .unwrap_or_else(|_| Err("WebView2 初始化未返回结果".to_string())),
        Err(error) => Err(error.to_string()),
    }
}

fn create_controller(
    environment: &ICoreWebView2Environment,
    parent: HWND,
) -> Outcome<ICoreWebView2Controller> {
    let environment = environment.clone();
    let parent_value = parent.0 as isize;
    let (sender, receiver) = mpsc::channel();

    let started = CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            environment
                .CreateCoreWebView2Controller(HWND(parent_value as *mut c_void), &handler)
                .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |error, controller| {
            let outcome = match (error, controller) {
                (Ok(()), Some(controller)) => Ok(controller),
                (Ok(()), None) => Err("WebView2 没有返回控制器".to_string()),
                (Err(error), _) => Err(error.to_string()),
            };
            let _ = sender.send(outcome);
            Ok(())
        }),
    );

    match started {
        Ok(()) => receiver
            .try_recv()
            .unwrap_or_else(|_| Err("WebView2 控制器创建未返回结果".to_string())),
        Err(error) => Err(error.to_string()),
    }
}

/// The whole preview, start to finish, on its own STA thread.
fn run(
    path: PathBuf,
    parent_value: isize,
    width: i32,
    height: i32,
    video: bool,
    dark: bool,
    ready: mpsc::Sender<Outcome<isize>>,
) {
    let parent = HWND(parent_value as *mut c_void);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let hinstance = unsafe { GetModuleHandleW(None) }
        .map(|module| HINSTANCE(module.0))
        .unwrap_or_default();

    let mht_url = if is_mht(&path) {
        match mht_viewer_url(&path) {
            Some(url) => Some(url),
            None => {
                let _ = ready.send(Err("无法解析这个 MHT 网页归档文件".to_string()));
                return;
            }
        }
    } else {
        None
    };

    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(child_wndproc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CHILD_CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);

        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CHILD_CLASS,
            w!(""),
            // Start hidden: the host sizes the child to the final content
            // rectangle and shows it in one step when the preview is swapped
            // in, so a half-sized WebView never flashes over the old preview.
            WS_CHILD | WS_CLIPCHILDREN,
            0,
            0,
            width.max(1),
            height.max(1),
            Some(parent),
            None,
            Some(hinstance),
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(error) => {
                log(&format!("create child failed: {error}"));
                let _ = ready.send(Err("无法创建网页预览窗口".to_string()));
                return;
            }
        };

        let environment = match create_environment_uncached(&user_data_folder()) {
            Ok(environment) => environment,
            Err(error) => {
                log(&format!("environment failed: {error}"));
                let _ = DestroyWindow(hwnd);
                let _ = ready.send(Err(format!(
                    "网页、音频与视频预览需要 Microsoft Edge WebView2 运行时（{error}）"
                )));
                return;
            }
        };

        let controller = match create_controller(&environment, hwnd) {
            Ok(controller) => controller,
            Err(error) => {
                log(&format!("controller failed: {error}"));
                let _ = DestroyWindow(hwnd);
                let _ = ready.send(Err(format!("WebView2 控制器创建失败（{error}）")));
                return;
            }
        };

        CONTROLLER.with(|slot| *slot.borrow_mut() = Some(controller.clone()));

        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let _ = controller.SetBounds(RECT {
            left: 0,
            top: 0,
            right: client.right.max(1),
            bottom: client.bottom.max(1),
        });
        let shade = if video { 0 } else { 255 };
        let audio = is_audio(&path);
        let table = is_table(&path);
        let (red, green, blue) = if video {
            (0, 0, 0)
        } else if is_svg(&path) {
            if dark {
                (0x1b, 0x1b, 0x1f)
            } else {
                (0xf3, 0xf3, 0xf5)
            }
        } else if audio || table {
            if dark {
                (0x1e, 0x21, 0x24)
            } else {
                (0xfc, 0xfc, 0xfd)
            }
        } else {
            (shade, shade, shade)
        };
        if let Ok(background) = controller.cast::<ICoreWebView2Controller2>() {
            let _ = background.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: 255,
                R: red,
                G: green,
                B: blue,
            });
        }
        let _ = controller.SetIsVisible(true);

        match controller.CoreWebView2() {
            Ok(webview) => {
                if let Ok(settings) = webview.Settings() {
                    let _ = settings.SetAreDevToolsEnabled(false);
                    let _ = settings.SetAreDefaultContextMenusEnabled(false);
                    let _ = settings.SetIsStatusBarEnabled(false);
                }

                let url = if is_svg(&path) {
                    svg_viewer_url(&path, dark)
                } else if audio {
                    audio_viewer_url(&path, dark)
                } else if table {
                    table_viewer_url(&path, dark)
                } else if let Some(url) = mht_url {
                    url
                } else {
                    file_url(&path)
                };
                let url_wide = wide(&url);
                if let Err(error) = webview.Navigate(PCWSTR(url_wide.as_ptr())) {
                    log(&format!("navigate failed: {error} for {url}"));
                } else {
                    log(&format!("navigate {url}"));
                }
            }
            Err(error) => log(&format!("CoreWebView2 failed: {error}")),
        }

        let thread_id = windows::Win32::System::Threading::GetCurrentThreadId();
        *ACTIVE.lock().unwrap_or_else(|error| error.into_inner()) = Some(Active {
            hwnd: hwnd.0 as isize,
            thread_id,
        });

        // If the caller gave up waiting (timeout), the send fails and the
        // loop below still cleans everything up.
        let _ = ready.send(Ok(hwnd.0 as isize));

        let mut message = MSG::default();
        loop {
            let result = GetMessageW(&mut message, None, 0, 0);
            if result.0 <= 0 {
                break;
            }
            if message.hwnd.0.is_null() && message.message == WM_APP_CLOSE {
                break;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }

        // Teardown happens on this thread, where the WebView2 objects live.
        let _ = controller.SetIsVisible(false);
        let _ = controller.Close();
        CONTROLLER.with(|slot| {
            let _ = slot.borrow_mut().take();
        });
        let _ = DestroyWindow(hwnd);
        {
            let mut active = ACTIVE.lock().unwrap_or_else(|error| error.into_inner());
            if active.as_ref().map(|entry| entry.hwnd) == Some(hwnd.0 as isize) {
                *active = None;
            }
        }
    }
}

unsafe extern "C" fn render(
    _instance: *mut c_void,
    request: *const PreviewRequest,
    result: *mut PreviewResult,
) -> i32 {
    let request = unsafe { &*request };
    let Some(path_string) = request.path_string() else {
        return rc::DECLINED;
    };
    let path = PathBuf::from(path_string);

    if request.parent_hwnd == 0 {
        unsafe { *result = PreviewResult::message("当前环境不支持内嵌网页预览") };
        return rc::OK;
    }

    let parent_value = request.parent_hwnd;
    let width = request.content_width.max(1);
    let height = request.content_height.max(1);
    let video = is_video(&path);
    let audio = is_audio(&path);
    let dark = request.dark != 0;
    log(&format!(
        "render {} parent={:#x} {width}x{height} video={video} audio={audio} dark={dark}",
        path.display(),
        request.parent_hwnd
    ));

    let (sender, receiver) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("peekrs-webview".to_string())
        .spawn(move || run(path, parent_value, width, height, video, dark, sender));

    if let Err(error) = spawned {
        unsafe {
            *result = PreviewResult::message(&format!("无法启动预览线程（{error}）"))
        };
        return rc::OK;
    }

    match receiver.recv_timeout(Duration::from_secs(25)) {
        Ok(Ok(hwnd)) => unsafe {
            *result = PreviewResult::window(hwnd);
        },
        Ok(Err(message)) => unsafe {
            *result = PreviewResult::message(&message);
        },
        Err(_) => unsafe {
            *result = PreviewResult::message("网页预览启动超时");
        },
    }
    rc::OK
}

unsafe extern "C" fn free_result(_instance: *mut c_void, result: *mut PreviewResult) {
    unsafe { peekrs_abi::free_owned(&mut *result) };
}

unsafe extern "C" fn release_window(_instance: *mut c_void, hwnd: isize) {
    let taken = {
        let mut active = ACTIVE.lock().unwrap_or_else(|error| error.into_inner());
        if active.as_ref().map(|entry| entry.hwnd) == Some(hwnd) {
            active.take()
        } else {
            None
        }
    };

    if let Some(active) = taken {
        // The window and the WebView2 objects belong to that thread: ask it to
        // tear down and return straight away.
        unsafe {
            let _ = PostThreadMessageW(active.thread_id, WM_APP_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "C" fn navigate(_instance: *mut c_void, hwnd: isize, direction: i32) -> i32 {
    if hwnd == 0 {
        return 0;
    }
    let forward = usize::from(direction > 0);
    // Synchronous is deliberate: the host needs to know whether the in-page
    // step happened before it decides to leave the file for the previous one.
    let handled = unsafe {
        SendMessageW(
            HWND(hwnd as *mut c_void),
            WM_APP_NAVIGATE,
            Some(WPARAM(forward)),
            Some(LPARAM(0)),
        )
    };
    i32::from(handled.0 != 0)
}

/// `PluginVTable` holds raw pointers, so it cannot be `Sync` on its own; the
/// table is immutable once built, which makes the promise sound.
struct Table(PluginVTable);
unsafe impl Sync for Table {}
unsafe impl Send for Table {}

static NAME: &[u8] = b"web\0";
static VERSION: &[u8] = b"1.0.1\0";
static EXTENSIONS: &[u8] =
    b";.html;.htm;.svg;.mhtml;.mht;.mp4;.webm;.mov;.m4v;.mp3;.wav;.flac;.m4a;.aac;.ogg;.opus;.csv;.tsv;.psv\0";

static TABLE: std::sync::OnceLock<Table> = std::sync::OnceLock::new();

fn table() -> &'static Table {
    TABLE.get_or_init(|| {
        Table(PluginVTable {
            name: NAME.as_ptr(),
            version: VERSION.as_ptr(),
            extensions: EXTENSIONS.as_ptr(),
            render: Some(render),
            free_result: Some(free_result),
            release_window: Some(release_window),
            navigate: Some(navigate),
            ..PluginVTable::default()
        })
    })
}

/// The plugin's function table, read by the host's loader.
#[no_mangle]
pub extern "C" fn peekrs_plugin_entry_v1() -> *const PluginVTable {
    &table().0
}

/// Optional hook called by the host at startup: starts the WebView2 runtime in
/// the background so the first page/video preview appears sooner.
#[no_mangle]
pub extern "C" fn peekrs_plugin_prewarm_v1() {
    prewarm_environment();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quoted_csv_fields() {
        let parsed = parse_table(
            "款号,名称,备注\r\n17618,\"短裤, 深蓝\",\"含 \"\"特殊\"\" 标记\"\r\n",
            ',',
        );
        assert!(!parsed.truncated_rows);
        assert!(!parsed.truncated_cols);
        assert_eq!(parsed.rows.len(), 2);
        assert_eq!(parsed.rows[0], vec!["款号", "名称", "备注"]);
        assert_eq!(parsed.rows[1][1], "短裤, 深蓝");
        assert_eq!(parsed.rows[1][2], "含 \"特殊\" 标记");
    }

    #[test]
    fn parses_multiline_fields_and_tsv_delimiters() {
        let parsed = parse_table("a\tb\n\"line1\nline2\"\t2\n", '\t');
        assert_eq!(parsed.rows.len(), 2);
        assert_eq!(parsed.rows[1][0], "line1\nline2");
        assert_eq!(parsed.rows[1][1], "2");
    }

    #[test]
    fn pads_ragged_rows_and_detects_empty_columns() {
        let parsed = parse_table("a,b,c\n1,2\n", ',');
        assert_eq!(parsed.rows[1].len(), 3);
        assert_eq!(parsed.rows[1][2], "");
        assert_eq!(parsed.rows[0].len(), 3);
    }

    #[test]
    fn parses_mht_parts_with_quoted_printable_and_base64() {
        let raw = b"From: <Saved by a browser>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"BOUND\"\r\n\r\n--BOUND\r\nContent-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\nContent-Location: https://example.com/dir/page.html\r\n\r\n<html><body><h1>MHT =E4=B8=AD=E6=96=87</h1><img src=3D\"https://example.com/dir/a.png\"></body></html>\r\n--BOUND\r\nContent-Type: image/png\r\nContent-Transfer-Encoding: base64\r\nContent-Location: https://example.com/dir/a.png\r\n\r\niVBORw0KGgo=\r\n--BOUND--\r\n";
        let parts = parse_mht_parts(raw).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].content_type, "text/html");
        let html = String::from_utf8(parts[0].body.clone()).unwrap();
        assert!(html.contains("MHT 中文"));
        assert!(html.contains("src=\"https://example.com/dir/a.png\""));
        assert_eq!(parts[1].body, b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn maps_mht_parts_into_mirrored_folders() {
        let page = mht_local_path(
            Some("https://example.com/dir/page.html"),
            Some("example.com"),
            0,
            "text/html",
            true,
        );
        assert_eq!(page, PathBuf::from("dir").join("page.html"));
        let image = mht_local_path(
            Some("https://example.com/dir/logo.png?x=1"),
            Some("example.com"),
            1,
            "image/png",
            false,
        );
        assert_eq!(image, PathBuf::from("dir").join("logo.png"));
        let css = mht_local_path(
            Some("https://cdn.example.com/style.php"),
            Some("example.com"),
            2,
            "text/css",
            false,
        );
        assert!(css.starts_with("__host"));
        assert!(css.to_string_lossy().ends_with("style.php.css"));
    }
}
