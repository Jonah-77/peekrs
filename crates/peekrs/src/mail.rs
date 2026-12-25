//! E-mail message preview for `.eml` (MIME) and Outlook `.msg` (OLE/MAPI).
//!
//! Both formats are turned into a small Markdown document that the existing
//! Markdown previewer renders: headers at the top, readable body text, then an
//! attachment list. No HTML engine is involved, so a message previews as fast
//! as a text file.

use std::io::Read;
use std::path::Path;

const MAX_MAIL_BYTES: u64 = 16 * 1024 * 1024;

/// Returns Markdown text for an `.eml` or `.msg` file, or `None` if the file
/// cannot be interpreted as a message.
pub fn preview(path: &Path) -> Option<String> {
    let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
    match extension.as_str() {
        "eml" => preview_eml(path),
        "msg" => preview_msg(path),
        _ => None,
    }
}

pub fn is_mail_extension(path: &Path) -> bool {
    path.extension()
        .map(|extension| {
            matches!(
                extension.to_string_lossy().to_ascii_lowercase().as_str(),
                "eml" | "msg"
            )
        })
        .unwrap_or(false)
}

fn read_limited(path: &Path) -> Option<Vec<u8>> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_MAIL_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    std::fs::File::open(path)
        .ok()?
        .take(MAX_MAIL_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

// ---------------------------------------------------------------------------
// Shared rendering helpers
// ---------------------------------------------------------------------------

fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn clean_field(text: &str) -> String {
    text.replace(['\r', '\n'], " ").trim().to_string()
}

fn build_markdown(
    subject: &str,
    from: &str,
    to: &str,
    cc: &str,
    date: &str,
    body: &str,
    attachments: &[(String, Option<u64>)],
) -> String {
    let subject = clean_field(subject);
    let mut out = String::new();
    out.push_str(&format!(
        "# {}\n\n",
        if subject.is_empty() {
            "（无主题）"
        } else {
            &subject
        }
    ));
    let mut header = |label: &str, value: &str| {
        let value = clean_field(value);
        if !value.is_empty() {
            out.push_str(&format!("**{label}：** {value}\n\n"));
        }
    };
    header("发件人", from);
    header("收件人", to);
    header("抄送", cc);
    header("时间", date);

    let body = body.trim();
    out.push_str("---\n\n");
    if body.is_empty() {
        out.push_str("（无正文）\n");
    } else {
        out.push_str(body);
        out.push('\n');
    }

    if !attachments.is_empty() {
        out.push_str(&format!("\n---\n\n**附件（{}）**\n\n", attachments.len()));
        for (name, size) in attachments {
            match size {
                Some(size) => out.push_str(&format!(
                    "- {}（{}）\n",
                    clean_field(name),
                    human_size(*size)
                )),
                None => out.push_str(&format!("- {}\n", clean_field(name))),
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// EML / MIME
// ---------------------------------------------------------------------------

#[derive(Default)]
struct EmlParts {
    plain: Option<String>,
    html: Option<String>,
    attachments: Vec<(String, Option<u64>)>,
}

fn preview_eml(path: &Path) -> Option<String> {
    let bytes = read_limited(path)?;
    let (header_bytes, body) = split_header_body(&bytes);
    let headers = parse_headers(header_bytes);
    let mut parts = EmlParts::default();
    parse_entity(&headers, body, 0, &mut parts);

    let get = |name: &str| headers_value(&headers, name).map(decode_words);
    let subject = get("subject").unwrap_or_default();
    let from = get("from").unwrap_or_default();
    let to = get("to").unwrap_or_default();
    let cc = get("cc").unwrap_or_default();
    let date = get("date").unwrap_or_default();

    let body = parts
        .plain
        .filter(|text| !text.trim().is_empty())
        .or_else(|| parts.html.map(|html| html_to_text(&html)))
        .unwrap_or_default();

    Some(build_markdown(
        &subject,
        &from,
        &to,
        &cc,
        &date,
        &body,
        &parts.attachments,
    ))
}

fn split_header_body(bytes: &[u8]) -> (&[u8], &[u8]) {
    if let Some(index) = find_bytes(bytes, b"\r\n\r\n") {
        (&bytes[..index], &bytes[index + 4..])
    } else if let Some(index) = find_bytes(bytes, b"\n\n") {
        (&bytes[..index], &bytes[index + 2..])
    } else {
        (bytes, &[])
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn parse_headers(bytes: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(bytes);
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(last) = headers.last_mut() {
                last.1.push(' ');
                last.1.push_str(line.trim());
            }
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    headers
}

fn headers_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn header_params(value: &str) -> (String, Vec<(String, String)>) {
    let mut pieces = split_semicolon(value);
    let main = pieces
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let mut params = Vec::new();
    for piece in pieces {
        if let Some((key, raw)) = piece.split_once('=') {
            let mut val = raw.trim().to_string();
            if val.len() >= 2 && val.starts_with('"') && val.ends_with('"') {
                val = val[1..val.len() - 1].to_string();
            }
            params.push((key.trim().to_ascii_lowercase(), val));
        }
    }
    (main, params)
}

fn split_semicolon(value: &str) -> impl Iterator<Item = &str> {
    let mut pieces = Vec::new();
    let mut start = 0usize;
    let mut in_quotes = false;
    for (index, ch) in value.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                pieces.push(&value[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    pieces.push(&value[start..]);
    pieces.into_iter()
}

fn param<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

fn parse_entity(headers: &[(String, String)], body: &[u8], depth: usize, parts: &mut EmlParts) {
    if depth > 8 {
        return;
    }
    let (mime, type_params) = headers_value(headers, "content-type")
        .map(header_params)
        .unwrap_or_else(|| ("text/plain".to_string(), Vec::new()));
    let (disposition, dispo_params) = headers_value(headers, "content-disposition")
        .map(header_params)
        .unwrap_or_else(|| ("inline".to_string(), Vec::new()));

    if mime == "multipart/alternative" || mime.starts_with("multipart/") {
        let Some(boundary) = param(&type_params, "boundary") else {
            return;
        };
        for part in split_multipart(body, boundary) {
            let (part_header, part_body) = split_header_body(part);
            let part_headers = parse_headers(part_header);
            parse_entity(&part_headers, part_body, depth + 1, parts);
        }
        return;
    }

    let filename = param(&dispo_params, "filename")
        .or_else(|| param(&type_params, "name"))
        .map(decode_words);
    let transfer = headers_value(headers, "content-transfer-encoding")
        .unwrap_or("7bit")
        .trim()
        .to_ascii_lowercase();
    let decoded = decode_transfer(body, &transfer);

    if let Some(filename) = &filename {
        // File name with extension is an attachment; a text part without one
        // is an inline body (or HTML body).
        parts
            .attachments
            .push((filename.clone(), Some(decoded.len() as u64)));
        return;
    }
    if disposition == "attachment" {
        let name = format!("附件 {}", parts.attachments.len() + 1);
        parts.attachments.push((name, Some(decoded.len() as u64)));
        return;
    }

    let charset = param(&type_params, "charset").unwrap_or("utf-8");
    if mime == "text/plain" {
        let text = decode_charset(&decoded, charset);
        if parts.plain.as_ref().map(|old| old.len()).unwrap_or(0) < text.len() {
            parts.plain = Some(text);
        }
    } else if mime == "text/html" {
        parts.html = Some(decode_charset(&decoded, charset));
    }
}

fn split_multipart<'a>(body: &'a [u8], boundary: &str) -> Vec<&'a [u8]> {
    let marker = format!("--{boundary}");
    let marker = marker.as_bytes();
    let mut positions = Vec::new();
    let mut cursor = 0usize;
    while cursor < body.len() {
        let Some(index) = find_bytes(&body[cursor..], marker) else {
            break;
        };
        let start = cursor + index + marker.len();
        // Skip an optional CRLF right after the boundary.
        let line_start = if body.get(start..start + 2) == Some(b"\r\n") {
            start + 2
        } else if body.get(start..start + 1) == Some(b"\n") {
            start + 1
        } else if body.get(start..start + 2) == Some(b"--") {
            break;
        } else {
            cursor = start;
            continue;
        };
        positions.push((start, line_start));
        cursor = line_start;
    }
    let mut chunks = Vec::new();
    for (index, (_, line_start)) in positions.iter().enumerate() {
        let end = if index + 1 < positions.len() {
            positions[index + 1].0.saturating_sub(1)
        } else {
            body.len()
        };
        if *line_start <= end {
            chunks.push(&body[*line_start..end]);
        }
    }
    chunks
}

fn decode_transfer(body: &[u8], encoding: &str) -> Vec<u8> {
    match encoding {
        "base64" => decode_base64(body),
        "quoted-printable" => decode_quoted_printable(body),
        _ => body.to_vec(),
    }
}

fn decode_base64(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in input {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => continue,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xFF) as u8);
        }
    }
    out
}

fn decode_quoted_printable(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut index = 0usize;
    while index < input.len() {
        if input[index] == b'=' {
            if index + 2 < input.len() && input[index + 1] == b'\r' && input[index + 2] == b'\n' {
                index += 3;
                continue;
            }
            if index + 1 < input.len() && input[index + 1] == b'\n' {
                index += 2;
                continue;
            }
            if index + 2 < input.len() {
                let high = hex_value(input[index + 1]);
                let low = hex_value(input[index + 2]);
                if let (Some(high), Some(low)) = (high, low) {
                    out.push((high << 4) | low);
                    index += 3;
                    continue;
                }
            }
        }
        out.push(input[index]);
        index += 1;
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_charset(bytes: &[u8], charset: &str) -> String {
    let charset = charset.trim().trim_matches('"').to_ascii_lowercase();
    if charset.starts_with("iso-8859-1")
        || charset.starts_with("latin")
        || charset.starts_with("windows-1252")
    {
        return bytes.iter().map(|byte| char::from(*byte)).collect();
    }
    if charset.starts_with("utf-8") || charset.starts_with("us-ascii") || charset.is_empty() {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    crate::render::decode_text(bytes)
}

/// Decodes RFC 2047 encoded words (`=?utf-8?B?...?=` / `?Q?...?=`).
fn decode_words(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("=?") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(first) = after.find('?') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let charset = &after[..first];
        let after = &after[first + 1..];
        let Some(second) = after.find('?') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let encoding = &after[..second];
        let after = &after[second + 1..];
        let Some(end) = after.find("?=") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let payload = &after[..end];
        let bytes = match encoding.to_ascii_uppercase().as_str() {
            "B" => decode_base64(payload.as_bytes()),
            "Q" => decode_quoted_printable(payload.replace('_', " ").as_bytes()),
            _ => payload.as_bytes().to_vec(),
        };
        out.push_str(&decode_charset(&bytes, charset));
        rest = &after[end + 2..];
        while rest.starts_with(' ') && rest[1..].starts_with("=?") {
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut chars = html.chars().peekable();
    let in_tag = false;
    let mut skip_tag: Option<String> = None;
    let mut pending_space = false;
    while let Some(ch) = chars.next() {
        if !in_tag {
            if ch == '<' {
                let mut tag = String::new();
                for inner in chars.by_ref() {
                    if inner == '>' {
                        break;
                    }
                    if tag.len() < 16 {
                        tag.push(inner);
                    }
                }
                let tag = tag.trim().to_ascii_lowercase();
                let name: String = tag
                    .trim_start_matches('/')
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                let closing = tag.starts_with('/');
                if matches!(name.as_str(), "script" | "style" | "head") && !closing {
                    skip_tag = Some(name.clone());
                } else if skip_tag.as_deref() == Some(name.as_str()) && closing {
                    skip_tag = None;
                }
                if matches!(
                    name.as_str(),
                    "br" | "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "blockquote"
                ) {
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                    if matches!(name.as_str(), "li") && !closing {
                        out.push_str("- ");
                    }
                }
                continue;
            }
            if skip_tag.is_some() {
                continue;
            }
            if ch == '&' {
                let mut entity = String::new();
                for inner in chars.by_ref() {
                    if inner == ';' {
                        break;
                    }
                    if entity.len() > 12 {
                        break;
                    }
                    entity.push(inner);
                }
                let decoded = match entity.as_str() {
                    "nbsp" => ' ',
                    "amp" => '&',
                    "lt" => '<',
                    "gt" => '>',
                    "quot" => '"',
                    "apos" => '\'',
                    other if other.starts_with("#x") || other.starts_with("#X") => {
                        u32::from_str_radix(&other[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                            .unwrap_or(' ')
                    }
                    other if other.starts_with('#') => other[1..]
                        .parse::<u32>()
                        .ok()
                        .and_then(char::from_u32)
                        .unwrap_or(' '),
                    _ => ' ',
                };
                if decoded == ' ' {
                    pending_space = true;
                } else {
                    if pending_space
                        && !out.is_empty()
                        && !out.ends_with('\n')
                        && !out.ends_with(' ')
                    {
                        out.push(' ');
                    }
                    pending_space = false;
                    out.push(decoded);
                }
                continue;
            }
            if ch.is_whitespace() {
                pending_space = true;
            } else {
                if pending_space && !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') {
                    out.push(' ');
                }
                pending_space = false;
                out.push(ch);
            }
        } else {
            let mut tag = String::new();
            tag.push(ch);
            for inner in chars.by_ref() {
                if inner == '>' {
                    break;
                }
                if tag.len() < 32 {
                    tag.push(inner);
                }
            }
            let tag = tag.trim().to_ascii_lowercase();
            let name: String = tag
                .trim_start_matches('/')
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            let closing = tag.starts_with('/');
            if matches!(name.as_str(), "script" | "style" | "head") && !closing {
                skip_tag = Some(name.clone());
            } else if skip_tag.as_deref() == Some(name.as_str()) && closing {
                skip_tag = None;
            }
            if matches!(
                name.as_str(),
                "br" | "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "blockquote"
            ) {
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                if name == "li" && !closing {
                    out.push_str("- ");
                }
            }
        }
    }
    // Collapse runs of blank lines.
    let mut cleaned = String::new();
    let mut blank = 0usize;
    for line in out.lines() {
        if line.trim().is_empty() {
            blank += 1;
            if blank <= 1 {
                cleaned.push('\n');
            }
        } else {
            blank = 0;
            cleaned.push_str(line.trim_end());
            cleaned.push('\n');
        }
    }
    cleaned.trim().to_string()
}

// ---------------------------------------------------------------------------
// Outlook MSG (Compound File / MAPI properties)
// ---------------------------------------------------------------------------

fn preview_msg(path: &Path) -> Option<String> {
    let mut compound = cfb::open(path).ok()?;
    let read = |compound: &mut cfb::CompoundFile<std::fs::File>, name: &str| -> Option<Vec<u8>> {
        let mut stream = compound.open_stream(name).ok()?;
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).ok()?;
        Some(bytes)
    };

    let string_prop =
        |compound: &mut cfb::CompoundFile<std::fs::File>, id: &str| -> Option<String> {
            let unicode = read(compound, &format!("__substg1.0_{id}001F"));
            if let Some(bytes) = unicode {
                let text = utf16le(&bytes);
                if !text.is_empty() {
                    return Some(text);
                }
            }
            let ansi = read(compound, &format!("__substg1.0_{id}001E"))?;
            let text = crate::render::decode_text(&ansi);
            if text.is_empty() {
                None
            } else {
                Some(text)
            }
        };

    let subject = string_prop(&mut compound, "0037").unwrap_or_default();
    let sender_name = string_prop(&mut compound, "0C1A")
        .or_else(|| string_prop(&mut compound, "0042"))
        .unwrap_or_default();
    let sender_email = string_prop(&mut compound, "0C1F").unwrap_or_default();
    let from = if sender_email.is_empty() {
        sender_name
    } else if sender_name.is_empty() {
        sender_email
    } else {
        format!("{sender_name} <{sender_email}>")
    };
    let to = string_prop(&mut compound, "0E04").unwrap_or_default();
    let cc = string_prop(&mut compound, "0E03").unwrap_or_default();
    let date = read(&mut compound, "__substg1.0_00390040")
        .and_then(|bytes| filetime(&bytes))
        .unwrap_or_default();

    let body = string_prop(&mut compound, "1000")
        .filter(|text| !text.trim().is_empty())
        .or_else(|| {
            read(&mut compound, "__substg1.0_1013001F")
                .map(|bytes| html_to_text(&crate::render::decode_text(&bytes)))
                .filter(|text| !text.trim().is_empty())
        })
        .unwrap_or_default();

    // Attachment storages are child storages named __attach_version1.0_#NNNNNNNN.
    let mut attachment_paths: Vec<String> = Vec::new();
    for entry in compound.walk() {
        if entry.is_storage() {
            let rendered = entry.path().to_string_lossy().into_owned();
            if rendered.contains("__attach_version1.0_#") {
                attachment_paths.push(rendered);
            }
        }
    }
    attachment_paths.sort();
    attachment_paths.dedup();

    let mut attachments = Vec::new();
    for (index, storage) in attachment_paths.iter().enumerate() {
        let base = storage.trim_start_matches('/');
        let filename = read(&mut compound, &format!("{base}/__substg1.0_3707001F"))
            .map(|bytes| utf16le(&bytes))
            .filter(|name| !name.trim().is_empty())
            .or_else(|| {
                read(&mut compound, &format!("{base}/__substg1.0_3704001E"))
                    .map(|bytes| crate::render::decode_text(&bytes))
            })
            .unwrap_or_else(|| format!("附件 {}", index + 1));
        let size = read(&mut compound, &format!("{base}/__substg1.0_0E200003")).and_then(|bytes| {
            bytes.get(..4).map(|bytes| {
                u64::from(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            })
        });
        attachments.push((filename, size));
    }

    Some(build_markdown(
        &subject,
        &from,
        &to,
        &cc,
        &date,
        &body,
        &attachments,
    ))
}

fn utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    String::from_utf16_lossy(&units)
        .trim_end_matches('\0')
        .to_string()
}

fn filetime(bytes: &[u8]) -> Option<String> {
    let raw: [u8; 8] = bytes.get(..8)?.try_into().ok()?;
    let ticks = u64::from_le_bytes(raw);
    if ticks == 0 {
        return None;
    }
    let seconds_since_1601 = ticks / 10_000_000;
    if seconds_since_1601 < 11_644_473_600 {
        return None;
    }
    let unix = seconds_since_1601 - 11_644_473_600;
    format_unix_local(unix + 8 * 3600)
}

fn format_unix_local(unix: u64) -> Option<String> {
    let days = (unix / 86_400) as i64;
    let seconds = unix % 86_400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = year + i64::from(month <= 2);
    Some(format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        seconds / 3600,
        (seconds % 3600) / 60
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn decodes_rfc2047_subject() {
        assert_eq!(decode_words("=?UTF-8?B?5L2g5aW9?="), "你好");
    }

    #[test]
    fn strips_html_to_readable_text() {
        let text = html_to_text(
            "<html><style>p{}</style><body><p>你好 &amp; 再见</p><br>下一行</body></html>",
        );
        assert!(text.contains("你好 & 再见"), "{text}");
        assert!(text.contains("下一行"), "{text}");
        assert!(!text.contains('<'), "{text}");
    }

    #[test]
    fn previews_eml_headers_and_attachment() {
        let eml = "From: Alice <alice@example.com>\nTo: Bob <bob@example.com>\nSubject: =?UTF-8?B?5rWL6K+V6YKu5Lu2?=\nContent-Type: multipart/mixed; boundary=\"b1\"\n\n--b1\nContent-Type: text/plain; charset=utf-8\n\n你好！\n--b1\nContent-Type: application/pdf; name=\"quote.pdf\"\nContent-Disposition: attachment; filename=\"quote.pdf\"\nContent-Transfer-Encoding: base64\n\nJVBERi0=\n--b1--\n";
        let path = std::env::temp_dir().join("peekrs-mail-test.eml");
        std::fs::write(&path, eml).unwrap();
        let text = preview(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(text.contains("测试邮件"), "{text}");
        assert!(text.contains("你好！"), "{text}");
        assert!(text.contains("quote.pdf"), "{text}");
    }

    #[test]
    fn previews_minimal_msg_compound_file() {
        let path = std::env::temp_dir().join("peekrs-mail-test.msg");
        let _ = std::fs::remove_file(&path);
        {
            let mut cfb = cfb::create(&path).unwrap();
            cfb.create_stream("/__substg1.0_0037001F")
                .unwrap()
                .write_all(
                    &"MSG 主题"
                        .encode_utf16()
                        .flat_map(|u| u.to_le_bytes())
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            cfb.create_storage("/__attach_version1.0_#00000000")
                .unwrap();
            cfb.create_stream("/__attach_version1.0_#00000000/__substg1.0_3707001F")
                .unwrap()
                .write_all(
                    &"附件.txt"
                        .encode_utf16()
                        .flat_map(|u| u.to_le_bytes())
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            cfb.create_stream("/__substg1.0_1000001F")
                .unwrap()
                .write_all(
                    &"正文内容"
                        .encode_utf16()
                        .flat_map(|u| u.to_le_bytes())
                        .collect::<Vec<_>>(),
                )
                .unwrap();
        }
        let text = preview(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(text.contains("MSG 主题"), "{text}");
        assert!(text.contains("正文内容"), "{text}");
        assert!(text.contains("附件.txt"), "{text}");
    }
}
