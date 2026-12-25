//! peekrs plugin: e-book text and comic contact sheets.
//!
//! - EPUB: reads `META-INF/container.xml` → OPF → spine, turns each XHTML
//!   chapter into readable text;
//! - FB2: strips the XML wrapper and keeps titles / paragraphs;
//! - MOBI / AZW3: reads the PalmDB text records (uncompressed or PalmDOC
//!   LZ77) and strips HTML. HUFF/CDIC or DRM-protected books get a message;
//! - CBZ / CBR: decodes the first few image pages into a thumbnail sheet.

use std::ffi::c_void;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use peekrs_abi::{rc, PluginVTable, PreviewRequest, PreviewResult};

const MAX_TEXT_OUTPUT: usize = 2 * 1024 * 1024;
const MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_CHAPTERS: usize = 60;
const MAX_COMIC_PAGES: usize = 8;

enum Outcome {
    Text(String),
    Image {
        bgra: Vec<u8>,
        width: i32,
        height: i32,
    },
    Message(String),
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn preview(path: &Path) -> Outcome {
    match extension(path).as_str() {
        "epub" => match epub_text(path) {
            Ok(text) => Outcome::Text(text),
            Err(message) => Outcome::Message(message),
        },
        "fb2" => match fb2_text(path) {
            Ok(text) => Outcome::Text(text),
            Err(message) => Outcome::Message(message),
        },
        "mobi" | "azw3" => match mobi_text(path) {
            Ok(text) => Outcome::Text(text),
            Err(message) => Outcome::Message(message),
        },
        "cbz" => match cbz_sheet(path) {
            Ok(sheet) => sheet,
            Err(message) => Outcome::Message(message),
        },
        "cbr" => match cbr_sheet(path) {
            Ok(sheet) => sheet,
            Err(message) => Outcome::Message(message),
        },
        _ => Outcome::Message("电子书插件不支持这个扩展名".into()),
    }
}

// ---------------------------------------------------------------------------
// HTML / XML -> readable text
// ---------------------------------------------------------------------------

fn html_to_text(source: &str, drop_head: bool) -> String {
    let bytes = source.as_bytes();
    let mut out = String::new();
    let mut i = 0usize;
    let mut skip_tag: Option<&'static str> = None;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let Some(end_rel) = source[i..].find('>') else {
                break;
            };
            let tag_end = i + end_rel;
            let inner = &source[i + 1..tag_end];
            let trimmed = inner.trim_start_matches('/').trim();
            let closing = inner.starts_with('/');
            let name: String = trimmed
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == ':' || *c == '-')
                .collect::<String>()
                .to_ascii_lowercase();
            let name = name.rsplit(':').next().unwrap_or("").to_string();
            if drop_head && (name == "head" || name == "script" || name == "style") {
                if closing {
                    if skip_tag == Some(tag_static(&name)) {
                        skip_tag = None;
                    }
                } else if !inner.trim_end().ends_with('/') {
                    skip_tag = Some(tag_static(&name));
                }
            }
            if skip_tag.is_none() {
                if matches!(
                    name.as_str(),
                    "p" | "div"
                        | "br"
                        | "li"
                        | "tr"
                        | "section"
                        | "article"
                        | "blockquote"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "title"
                        | "subtitle"
                        | "v"
                        | "empty-line"
                        | "tbody"
                        | "table"
                ) {
                    push_break(&mut out);
                    if matches!(name.as_str(), "h1" | "h2" | "h3" | "title" | "subtitle")
                        && !closing
                        && !out.ends_with("\n\n")
                        && !out.is_empty()
                    {
                        out.push('\n');
                    }
                } else if matches!(name.as_str(), "td" | "th") {
                    out.push(' ');
                }
            }
            i = tag_end + 1;
            continue;
        }
        if skip_tag.is_some() {
            i += 1;
            continue;
        }
        // Text run until the next '<'.
        let end = source[i..]
            .find('<')
            .map(|at| i + at)
            .unwrap_or(bytes.len());
        let text = decode_entities(&source[i..end]);
        for ch in text.chars() {
            if ch == '\r' {
                continue;
            }
            if ch == '\n' || ch == '\t' {
                out.push(' ');
            } else {
                out.push(ch);
            }
        }
        i = end;
    }
    tidy_lines(&out)
}

/// Tags whose names we need to remember while skipping a subtree.
fn tag_static(name: &str) -> &'static str {
    match name {
        "head" => "head",
        "script" => "script",
        "style" => "style",
        _ => "",
    }
}

fn push_break(out: &mut String) {
    if !out.ends_with('\n') {
        out.push('\n');
    }
}

fn tidy_lines(text: &str) -> String {
    let mut out = String::new();
    let mut blank = 0u8;
    for raw in text.split('\n') {
        let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            blank = blank.saturating_add(1);
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
            if blank >= 1 {
                out.push('\n');
            }
        }
        blank = 0;
        out.push_str(&line);
    }
    out.trim().to_string()
}

fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(';') else {
            out.push_str(rest);
            rest = "";
            break;
        };
        if end > 12 {
            out.push('&');
            rest = &rest[1..];
            continue;
        }
        let entity = &rest[1..end];
        let replacement = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            "mdash" => Some('—'),
            "ndash" => Some('–'),
            "hellip" => Some('…'),
            "ldquo" => Some('“'),
            "rdquo" => Some('”'),
            "lsquo" => Some('‘'),
            "rsquo" => Some('’'),
            _ => {
                if let Some(number) = entity
                    .strip_prefix("#x")
                    .or_else(|| entity.strip_prefix("#X"))
                {
                    u32::from_str_radix(number, 16)
                        .ok()
                        .and_then(char::from_u32)
                } else if let Some(number) = entity.strip_prefix('#') {
                    number.parse::<u32>().ok().and_then(char::from_u32)
                } else {
                    None
                }
            }
        };
        if let Some(ch) = replacement {
            out.push(ch);
            rest = &rest[end + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let needle = name.as_bytes();
    let mut i = 0usize;
    while i + needle.len() <= bytes.len() {
        let boundary_ok = i + needle.len() == bytes.len()
            || bytes[i + needle.len()].is_ascii_whitespace()
            || bytes[i + needle.len()] == b'=';
        if &bytes[i..i + needle.len()] == needle
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
            && boundary_ok
        {
            let mut j = i + needle.len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let quote = bytes[j];
                    let start = j + 1;
                    if let Some(rel) = bytes[start..].iter().position(|&b| b == quote) {
                        let value = &tag[start..start + rel];
                        return Some(decode_entities(value));
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn find_tag_text(source: &str, tag: &str) -> Option<String> {
    let lower = source.to_ascii_lowercase();
    let open = format!("<{tag}");
    let mut from = 0usize;
    while let Some(at) = lower[from..].find(&open) {
        let start = from + at;
        let after = start + open.len();
        if lower
            .as_bytes()
            .get(after)
            .is_some_and(|b| b.is_ascii_alphanumeric())
        {
            from = after;
            continue;
        }
        let open_end = lower[after..].find('>')? + after + 1;
        let close = format!("</{tag}>");
        let close_at = lower[open_end..].find(&close)? + open_end;
        return Some(source[open_end..close_at].to_string());
    }
    None
}

fn file_size(path: &Path) -> Result<u64, String> {
    let metadata = std::fs::metadata(path).map_err(|error| format!("无法读取文件信息：{error}"))?;
    if !metadata.is_file() {
        return Err("这不是一个文件".into());
    }
    Ok(metadata.len())
}

fn finish_text(mut body: String) -> String {
    if body.len() > MAX_TEXT_OUTPUT {
        let mut cut = MAX_TEXT_OUTPUT;
        while cut > 0 && !body.is_char_boundary(cut) {
            cut -= 1;
        }
        body.truncate(cut);
        body.push_str("\n\n…（内容较长，只预览前面的部分）");
    }
    body
}

// ---------------------------------------------------------------------------
// EPUB
// ---------------------------------------------------------------------------

fn urn_percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn join_zip_path(base_dir: &str, href: &str) -> String {
    let href = href.split('#').next().unwrap_or(href);
    let decoded = urn_percent_decode(href).replace('\\', "/");
    let combined = if decoded.starts_with('/') {
        decoded.trim_start_matches('/').to_string()
    } else if base_dir.is_empty() {
        decoded
    } else {
        format!("{base_dir}/{decoded}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in combined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn read_zip(
    archive: &mut zip::ZipArchive<std::fs::File>,
    name: &str,
    limit: u64,
) -> Result<Vec<u8>, String> {
    let wanted = name.replace('\\', "/");
    let mut index = None;
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index_raw(i) {
            if entry.name().replace('\\', "/") == wanted {
                index = Some(i);
                break;
            }
        }
    }
    let Some(index) = index else {
        return Err(format!("压缩包里找不到 {wanted}"));
    };
    let mut entry = archive
        .by_index(index)
        .map_err(|error| format!("无法读取 {wanted}：{error}"))?;
    if entry.size() > limit {
        return Err(format!("{wanted} 超过大小限制"));
    }
    let mut bytes = Vec::with_capacity(entry.size() as usize);
    entry
        .by_ref()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("解压 {wanted} 失败：{error}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{wanted} 解压后超过大小限制"));
    }
    Ok(bytes)
}

fn epub_text(path: &Path) -> Result<String, String> {
    if file_size(path)? > MAX_SOURCE_BYTES {
        return Err("电子书文件超过 64 MB，跳过预览".into());
    }
    let file = std::fs::File::open(path).map_err(|error| format!("无法打开 EPUB：{error}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|error| format!("不是有效的 EPUB：{error}"))?;

    let container = String::from_utf8_lossy(&read_zip(
        &mut archive,
        "META-INF/container.xml",
        1024 * 1024,
    )?)
    .into_owned();
    let opf_path = container
        .split('<')
        .find_map(|tag| {
            let lower = tag.to_ascii_lowercase();
            let is_rootfile = lower
                .strip_prefix("rootfile")
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_whitespace() || c == '/'));
            is_rootfile.then(|| attr(tag, "full-path")).flatten()
        })
        .ok_or("EPUB 的 container.xml 里找不到 OPF 路径")?;
    let opf_path = urn_percent_decode(&opf_path).replace('\\', "/");
    let opf_dir = opf_path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
    let opf =
        String::from_utf8_lossy(&read_zip(&mut archive, &opf_path, 4 * 1024 * 1024)?).into_owned();
    let book_title = find_tag_text(&opf, "dc:title")
        .map(|title| tidy_lines(&html_to_text(&title, false)))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| "电子书".into())
        });

    // Manifest id -> (href, media type)
    let mut manifest: Vec<(String, String, String)> = Vec::new();
    for tag in opf.split('<') {
        let lower = tag.to_ascii_lowercase();
        if lower.starts_with("item ")
            || lower.starts_with("item\t")
            || lower.starts_with("item\r")
            || lower.starts_with("item\n")
        {
            if let (Some(id), Some(href)) = (attr(tag, "id"), attr(tag, "href")) {
                let media = attr(tag, "media-type")
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                manifest.push((id, href, media));
            }
        }
    }
    let mut spine: Vec<String> = Vec::new();
    for tag in opf.split('<') {
        let lower = tag.to_ascii_lowercase();
        if lower.starts_with("itemref") {
            if let Some(idref) = attr(tag, "idref") {
                spine.push(idref);
            }
        }
    }
    let mut chapters: Vec<String> = Vec::new();
    for idref in &spine {
        if let Some((_, href, media)) = manifest.iter().find(|(id, _, _)| id == idref) {
            if !media.contains("html") && !media.contains("xml") {
                continue;
            }
            chapters.push(href.clone());
            if chapters.len() >= MAX_CHAPTERS {
                break;
            }
        }
    }
    if chapters.is_empty() {
        chapters = manifest
            .iter()
            .filter(|(_, _, media)| media.contains("html"))
            .map(|(_, href, _)| href.clone())
            .take(MAX_CHAPTERS)
            .collect();
    }
    if chapters.is_empty() {
        return Err("EPUB 的阅读顺序（spine）为空".into());
    }

    let mut out = format!("《{book_title}》\n\n");
    for (index, href) in chapters.iter().enumerate() {
        let member = join_zip_path(opf_dir, href);
        let Ok(bytes) = read_zip(&mut archive, &member, 4 * 1024 * 1024) else {
            continue;
        };
        let source = String::from_utf8_lossy(&bytes);
        let chapter_title = find_tag_text(&source, "h1")
            .or_else(|| find_tag_text(&source, "h2"))
            .or_else(|| find_tag_text(&source, "title"))
            .map(|title| tidy_lines(&html_to_text(&title, false)))
            .filter(|title| !title.is_empty());
        let text = html_to_text(&source, true);
        if text.trim().is_empty() {
            continue;
        }
        if let Some(title) = chapter_title {
            if !out.ends_with("\n\n") {
                out.push_str("\n\n");
            }
            out.push_str(&format!("──  {title}  ──\n\n"));
        } else if (index > 0 || !text.starts_with(&book_title)) && !out.ends_with("\n\n") {
            out.push_str("\n\n");
        }
        let room = MAX_TEXT_OUTPUT.saturating_sub(out.len());
        if room == 0 {
            out.push_str("\n\n…（本书较长，只预览前面的章节）");
            break;
        }
        if text.len() > room {
            let mut cut = room;
            while cut > 0 && !text.is_char_boundary(cut) {
                cut -= 1;
            }
            out.push_str(&text[..cut]);
            out.push_str("\n\n…（本书较长，只预览前面的章节）");
            break;
        }
        out.push_str(&text);
    }
    if out.trim().is_empty() || out.lines().count() <= 2 {
        return Err("没有从这本 EPUB 中提取到正文".into());
    }
    Ok(finish_text(out))
}

// ---------------------------------------------------------------------------
// FB2
// ---------------------------------------------------------------------------

fn fb2_text(path: &Path) -> Result<String, String> {
    if file_size(path)? > MAX_SOURCE_BYTES {
        return Err("FB2 文件超过 64 MB，跳过预览".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|error| format!("无法打开 FB2：{error}"))?
        .take(MAX_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("读取 FB2 失败：{error}"))?;
    let raw = if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let title = find_tag_text(&raw, "book-title")
        .map(|title| tidy_lines(&html_to_text(&title, false)))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| "FB2 电子书".into())
        });
    // Drop base64 images first so they cannot leak into the text.
    let lower = raw.to_ascii_lowercase();
    let mut cleaned = String::new();
    let mut from = 0usize;
    while let Some(rel) = lower[from..].find("<binary") {
        let start = from + rel;
        cleaned.push_str(&raw[from..start]);
        match lower[start..].find("</binary>") {
            Some(end) => from = start + end + "</binary>".len(),
            None => {
                from = raw.len();
                break;
            }
        }
    }
    cleaned.push_str(&raw[from..]);
    let lower_cleaned = cleaned.to_ascii_lowercase();
    let mut bodies: Vec<&str> = Vec::new();
    let mut from = 0usize;
    while let Some(at) = lower_cleaned[from..].find("<body") {
        let start = from + at;
        let Some(open_end) = lower_cleaned[start..].find('>').map(|end| start + end + 1) else {
            break;
        };
        let Some(close_at) = lower_cleaned[open_end..]
            .find("</body>")
            .map(|end| open_end + end)
        else {
            break;
        };
        bodies.push(&cleaned[open_end..close_at]);
        from = close_at + "</body>".len();
    }
    let text = if bodies.is_empty() {
        html_to_text(&cleaned, true)
    } else {
        bodies
            .iter()
            .map(|body| html_to_text(body, true))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    if text.trim().is_empty() {
        return Err("没有从这本 FB2 中提取到正文".into());
    }
    Ok(finish_text(format!("《{title}》\n\n{text}")))
}

// ---------------------------------------------------------------------------
// MOBI / AZW3
// ---------------------------------------------------------------------------

fn be_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}
fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn palm_doc_decompress(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(data.len() * 2);
    let mut i = 0usize;
    while i < data.len() && out.len() < max_out {
        let c = data[i];
        i += 1;
        match c {
            0x01..=0x08 => {
                let count = c as usize;
                let end = (i + count).min(data.len());
                out.extend_from_slice(&data[i..end]);
                i = end;
            }
            0x09..=0x7F => out.push(c),
            0x80..=0xBF => {
                if i >= data.len() {
                    break;
                }
                let next = data[i];
                i += 1;
                let pair = ((c as usize) << 8) | next as usize;
                let distance = (pair >> 3) & 0x07FF;
                let length = (pair & 0x07) + 3;
                if distance == 0 || distance > out.len() {
                    return Err("MOBI 文本压缩数据损坏".into());
                }
                let start = out.len() - distance;
                for k in 0..length {
                    if out.len() >= max_out {
                        break;
                    }
                    let index = start + k;
                    let byte = if index < out.len() {
                        out[index]
                    } else {
                        out[out.len() - distance]
                    };
                    out.push(byte);
                }
            }
            0xC0..=0xFF => {
                out.push(b' ');
                out.push(c ^ 0x80);
            }
            _ => {}
        }
    }
    Ok(out)
}

fn cp1252_to_string(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&byte| match byte {
            0x80 => '€',
            0x82 => '‚',
            0x83 => 'ƒ',
            0x84 => '„',
            0x85 => '…',
            0x86 => '†',
            0x87 => '‡',
            0x88 => 'ˆ',
            0x89 => '‰',
            0x8A => 'Š',
            0x8B => '‹',
            0x8C => 'Œ',
            0x8E => 'Ž',
            0x91 => '‘',
            0x92 => '’',
            0x93 => '“',
            0x94 => '”',
            0x95 => '•',
            0x96 => '–',
            0x97 => '—',
            0x98 => '˜',
            0x99 => '™',
            0x9A => 'š',
            0x9B => '›',
            0x9C => 'œ',
            0x9E => 'ž',
            0x9F => 'Ÿ',
            other => char::from(other),
        })
        .collect()
}

fn mobi_text(path: &Path) -> Result<String, String> {
    if file_size(path)? > MAX_SOURCE_BYTES {
        return Err("电子书文件超过 64 MB，跳过预览".into());
    }
    let bytes = std::fs::read(path).map_err(|error| format!("无法读取电子书：{error}"))?;
    if bytes.len() < 86 {
        return Err("这不是有效的 MOBI / AZW3 文件".into());
    }
    let num_records = be_u16(&bytes, 76).ok_or("MOBI 文件头不完整")? as usize;
    if num_records < 2 || 78 + num_records * 8 > bytes.len() {
        return Err("MOBI 记录表不完整".into());
    }
    let record_offset = |index: usize| -> Option<usize> {
        if index >= num_records {
            return None;
        }
        be_u32(&bytes, 78 + index * 8).map(|value| value as usize)
    };
    let record_end = |index: usize| -> usize {
        record_offset(index + 1)
            .unwrap_or(bytes.len())
            .min(bytes.len())
    };
    let r0_start = record_offset(0).ok_or("MOBI 记录表损坏")?;
    if r0_start + 24 > bytes.len() {
        return Err("MOBI 第一段记录不完整".into());
    }
    let r0 = &bytes[r0_start..record_end(0)];
    let compression = be_u16(r0, 0).ok_or("MOBI PalmDOC 头损坏")?;
    let text_length = be_u32(r0, 4).ok_or("MOBI PalmDOC 头损坏")? as usize;
    let text_records = be_u16(r0, 8).ok_or("MOBI PalmDOC 头损坏")? as usize;
    let encryption = be_u16(r0, 12).unwrap_or(0);
    if encryption != 0 {
        return Err("这本 MOBI / AZW3 带有 DRM 保护，无法预览正文".into());
    }
    if compression == 17480 {
        return Err("这本 MOBI / AZW3 使用 HUFF/CDIC 压缩，当前电子书插件不支持解压".into());
    }
    if !matches!(compression, 1 | 2) {
        return Err(format!("不支持的 MOBI 压缩方式（{compression}）"));
    }
    // Text encoding lives in the MOBI header at record-0 offset 16 + 12 = 28.
    let encoding = if r0.len() >= 32 && &r0[16..20] == b"MOBI" {
        be_u32(r0, 28).unwrap_or(65001)
    } else {
        1252
    };
    let mut raw_text: Vec<u8> = Vec::with_capacity(text_length.min(MAX_TEXT_OUTPUT * 2));
    let count = text_records.min(num_records.saturating_sub(1));
    for index in 0..count {
        let Some(start) = record_offset(index + 1) else {
            break;
        };
        let end = record_end(index + 1);
        if start >= end || start >= bytes.len() {
            continue;
        }
        let record = &bytes[start..end];
        let piece = if compression == 1 {
            record.to_vec()
        } else {
            palm_doc_decompress(record, MAX_TEXT_OUTPUT * 2)?
        };
        let room = text_length.saturating_sub(raw_text.len());
        if room == 0 {
            break;
        }
        let take = piece.len().min(room);
        raw_text.extend_from_slice(&piece[..take]);
        if raw_text.len() >= MAX_TEXT_OUTPUT * 2 {
            break;
        }
    }
    if raw_text.is_empty() {
        return Err("没有从这本电子书中读取到正文".into());
    }
    let html = if encoding == 65001 {
        String::from_utf8_lossy(&raw_text).into_owned()
    } else {
        cp1252_to_string(&raw_text)
    };
    let title = find_tag_text(&html, "title")
        .map(|title| tidy_lines(&html_to_text(&title, false)))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| "电子书".into())
        });
    // MOBI wraps text in HTML, and encoding sometimes prefixes an EXTH-like
    // header if the file is malformed; `<body` is a reliable starting point.
    let lower = html.to_ascii_lowercase();
    let body = lower
        .find("<body")
        .and_then(|at| html[at..].find('>').map(|end| &html[at + end + 1..]))
        .unwrap_or(html.as_str());
    let text = html_to_text(body, true);
    if text.trim().is_empty() {
        return Err("没有从这本电子书中提取到正文".into());
    }
    Ok(finish_text(format!("《{title}》\n\n{text}")))
}

// ---------------------------------------------------------------------------
// CBZ / CBR comic contact sheet
// ---------------------------------------------------------------------------

fn is_comic_image(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.rsplit('.').next(),
        Some("jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp")
    ) && !lower.rsplit('/').next().unwrap_or("").starts_with('.')
}

fn comic_sheet(images: &[Vec<u8>], total_pages: usize) -> Result<Outcome, String> {
    if images.is_empty() {
        return Err("没有找到可以显示的漫画图片".into());
    }
    const COLS: u32 = 4;
    const CELL_W: u32 = 270;
    const CELL_H: u32 = 380;
    const PAD: u32 = 12;
    let count = images.len();
    let cols = (count.min(COLS as usize)) as u32;
    let rows = (count as u32).div_ceil(COLS);
    let width = cols * CELL_W + (cols + 1) * PAD;
    let height = rows * CELL_H + (rows + 1) * PAD;
    let mut canvas = image::RgbImage::from_pixel(width, height, image::Rgb([30, 32, 37]));

    for (index, bytes) in images.iter().enumerate() {
        let probe = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|error| format!("无法识别第 {} 页图片：{error}", index + 1))?;
        let (w, h) = probe
            .into_dimensions()
            .map_err(|error| format!("无法读取第 {} 页图片尺寸：{error}", index + 1))?;
        if w == 0 || h == 0 || (w as u64) * (h as u64) > 30_000_000 {
            continue;
        }
        let Ok(decoded) = image::load_from_memory(bytes) else {
            continue;
        };
        let thumb = image::imageops::thumbnail(&decoded.to_rgb8(), CELL_W - 16, CELL_H - 16);
        let col = index as u32 % COLS;
        let row = index as u32 / COLS;
        let cell_x = PAD + col * (CELL_W + PAD);
        let cell_y = PAD + row * (CELL_H + PAD);
        let x = cell_x + (CELL_W - thumb.width()) / 2;
        let y = cell_y + (CELL_H - thumb.height()) / 2;
        image::imageops::overlay(&mut canvas, &thumb, x as i64, y as i64);
    }

    let mut bgra = Vec::with_capacity((width * height * 4) as usize);
    for pixel in canvas.pixels() {
        bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
    }
    let _ = total_pages;
    Ok(Outcome::Image {
        bgra,
        width: width as i32,
        height: height as i32,
    })
}

fn cbz_sheet(path: &Path) -> Result<Outcome, String> {
    if file_size(path)? > 512 * 1024 * 1024 {
        return Err("漫画压缩包超过 512 MB，跳过预览".into());
    }
    let file = std::fs::File::open(path).map_err(|error| format!("无法打开 CBZ：{error}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|error| format!("不是有效的 CBZ：{error}"))?;
    let mut names: Vec<(usize, String)> = Vec::new();
    for index in 0..archive.len() {
        if let Ok(entry) = archive.by_index_raw(index) {
            let name = entry.name().replace('\\', "/");
            if !name.ends_with('/') && is_comic_image(&name) {
                names.push((index, name));
            }
        }
    }
    names.sort_by_key(|page| page.1.to_ascii_lowercase());
    let total = names.len();
    let mut images = Vec::new();
    for (index, _) in names.iter().take(MAX_COMIC_PAGES) {
        let Ok(mut entry) = archive.by_index(*index) else {
            continue;
        };
        if entry.size() > 32 * 1024 * 1024 {
            continue;
        }
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        if entry
            .by_ref()
            .take(32 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() > 32 * 1024 * 1024
        {
            continue;
        }
        images.push(bytes);
    }
    comic_sheet(&images, total)
}

fn cbr_sheet(path: &Path) -> Result<Outcome, String> {
    if file_size(path)? > 512 * 1024 * 1024 {
        return Err("漫画压缩包超过 512 MB，跳过预览".into());
    }
    let open = unrar_ng::Archive::new(path)
        .as_first_part()
        .open_for_processing()
        .map_err(|error| format!("不是有效的 CBR：{error}"))?;
    let mut archive = open
        .read_header()
        .map_err(|error| format!("读取 CBR 失败：{error}"))?;
    let mut items: Vec<(String, Vec<u8>)> = Vec::new();
    let mut total = 0usize;
    while let Some(file) = archive {
        let name = file
            .entry()
            .filename
            .to_string_lossy()
            .into_owned()
            .replace('\\', "/");
        let wanted = !file.entry().is_directory()
            && is_comic_image(&name)
            && items.len() < MAX_COMIC_PAGES
            && file.entry().unpacked_size <= 32 * 1024 * 1024;
        if wanted {
            total += 1;
            let (data, next) = file
                .read()
                .map_err(|error| format!("解压 CBR 图片失败：{error}"))?;
            items.push((name, data));
            archive = next
                .read_header()
                .map_err(|error| format!("读取 CBR 失败：{error}"))?;
        } else {
            if !file.entry().is_directory() && is_comic_image(&name) {
                total += 1;
            }
            archive = file
                .skip()
                .map_err(|error| format!("跳过 CBR 条目失败：{error}"))?
                .read_header()
                .map_err(|error| format!("读取 CBR 失败：{error}"))?;
        }
    }
    // Keep reading wasn't necessary for total accuracy; the first pages are
    // what the sheet shows. Sort by filename so page order follows the names.
    items.sort_by_key(|item| item.0.to_ascii_lowercase());
    let images: Vec<Vec<u8>> = items.into_iter().map(|(_, data)| data).collect();
    comic_sheet(&images, total.max(images.len()))
}

// ---------------------------------------------------------------------------
// ABI entry
// ---------------------------------------------------------------------------

unsafe extern "C" fn render(
    _instance: *mut c_void,
    request: *const PreviewRequest,
    result: *mut PreviewResult,
) -> i32 {
    let request = unsafe { &*request };
    let Some(path) = request.path_string().map(PathBuf::from) else {
        return rc::DECLINED;
    };
    if !matches!(
        extension(&path).as_str(),
        "epub" | "mobi" | "azw3" | "fb2" | "cbz" | "cbr"
    ) {
        return rc::DECLINED;
    }
    let response = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| preview(&path))) {
        Ok(Outcome::Text(text)) => PreviewResult::text(&text),
        Ok(Outcome::Image {
            bgra,
            width,
            height,
        }) => PreviewResult::image(width, height, &bgra),
        Ok(Outcome::Message(message)) => PreviewResult::message(&message),
        Err(_) => PreviewResult::message("电子书预览时发生内部错误"),
    };
    unsafe { *result = response };
    rc::OK
}

unsafe extern "C" fn free_result(_instance: *mut c_void, result: *mut PreviewResult) {
    unsafe { peekrs_abi::free_owned(&mut *result) };
}

struct Table(PluginVTable);
unsafe impl Sync for Table {}
unsafe impl Send for Table {}

static NAME: &[u8] = b"ebook\0";
static VERSION: &[u8] = b"1.0.0\0";
static EXTENSIONS: &[u8] = b";.epub;.mobi;.azw3;.fb2;.cbz;.cbr\0";
static TABLE: std::sync::OnceLock<Table> = std::sync::OnceLock::new();

#[no_mangle]
pub extern "C" fn peekrs_plugin_entry_v1() -> *const PluginVTable {
    &TABLE
        .get_or_init(|| {
            Table(PluginVTable {
                name: NAME.as_ptr(),
                version: VERSION.as_ptr(),
                extensions: EXTENSIONS.as_ptr(),
                render: Some(render),
                free_result: Some(free_result),
                ..PluginVTable::default()
            })
        })
        .0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_html_and_decodes_entities() {
        let html = "<html><head><title>x</title></head><body><h1>Title</h1><p>Hello &amp; world</p><script>bad()</script><p>第二段</p></body></html>";
        let text = html_to_text(html, true);
        assert_eq!(text, "Title\nHello & world\n第二段");
    }

    #[test]
    fn palm_doc_lz77_round_trip() {
        // Literal "abc", then copy distance 3 length 3 (pair = 3<<3 | 0 = 0x18).
        let data = [0x03, b'a', b'b', b'c', 0x80, 0x18];
        let out = palm_doc_decompress(&data, 1024).unwrap();
        assert_eq!(&out, b"abcabc");
    }

    #[test]
    fn joins_epub_relative_paths() {
        assert_eq!(
            join_zip_path("OEBPS/Text", "../Images/a%20b.png"),
            "OEBPS/Images/a b.png"
        );
    }

    #[test]
    fn previews_external_sample() {
        let Ok(sample) = std::env::var("PEEKRS_TEST_EBOOK") else {
            return;
        };
        match preview(Path::new(&sample)) {
            Outcome::Text(text) => {
                assert!(text.len() > 20, "sample text too short: {text:?}");
                assert!(!text.contains("<html"), "markup leaked: {text}");
            }
            Outcome::Image {
                bgra,
                width,
                height,
            } => {
                assert!(width > 100 && height > 100);
                assert_eq!(bgra.len(), (width * height * 4) as usize);
            }
            Outcome::Message(message) => panic!("sample failed: {message}"),
        }
    }
}
