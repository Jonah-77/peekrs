//! Lightweight RTF preview: strip layout control words and show readable text.
//! This is deliberately not a layout engine; it covers the text content of
//! common RTF files without adding a rich-edit control or extra DLLs.

use std::path::Path;

use windows::Win32::Globalization::{MultiByteToWideChar, CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};

use crate::render::Rendered;

const MAX_RTF_BYTES: u64 = 8 * 1024 * 1024;
const MAX_RTF_OUTPUT: usize = 2 * 1024 * 1024;

pub fn preview(path: &Path) -> Option<Rendered> {
    let is_rtf = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rtf"));
    if !is_rtf {
        return None;
    }
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::with_capacity(metadata.len().min(MAX_RTF_BYTES) as usize);
    use std::io::Read;
    file.by_ref()
        .take(MAX_RTF_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if !bytes.starts_with(b"{\\rtf") && !bytes.starts_with(&[0xEF, 0xBB, 0xBF, b'{', b'\\']) {
        // Not RTF after all: fall back to plain text preview.
        return None;
    }
    let truncated = bytes.len() as u64 > MAX_RTF_BYTES;
    if truncated {
        bytes.truncate(MAX_RTF_BYTES as usize);
    }
    let mut text = rtf_to_text(&bytes);
    if truncated {
        text.push_str("\n\n…（RTF 文件较大，只解析前 8 MB）");
    }
    Some(Rendered::Text(text))
}

struct Frame {
    skip: bool,
    uc: usize,
    destination_pending: bool,
}

fn is_destination(word: &str) -> bool {
    matches!(
        word,
        "fonttbl"
            | "colortbl"
            | "stylesheet"
            | "info"
            | "pict"
            | "object"
            | "header"
            | "headerl"
            | "headerr"
            | "headerf"
            | "footer"
            | "footerl"
            | "footerr"
            | "footerf"
            | "fldinst"
            | "listtable"
            | "listoverridetable"
            | "listtext"
            | "generator"
            | "themedata"
            | "colorschememapping"
            | "latentstyles"
            | "rsidtbl"
            | "xmlnstbl"
            | "mmathPr"
            | "filetbl"
            | "revtbl"
            | "pgdsctbl"
            | "datastore"
            | "shp"
            | "shpinst"
            | "shppict"
            | "nonshppict"
            | "footnote"
            | "annotation"
            | "bkmkstart"
            | "bkmkend"
            | "fldpriv"
    )
}

fn rtf_to_text(bytes: &[u8]) -> String {
    // Strip a UTF-8 BOM if one was saved in front of the RTF header.
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let mut frames = vec![Frame {
        skip: false,
        uc: 1,
        destination_pending: true,
    }];
    let mut out: Vec<u16> = Vec::new();
    let mut pending: Vec<u8> = Vec::new();
    let mut skip_fallback = 0usize;
    let mut i = 0usize;

    let flush = |pending: &mut Vec<u8>, out: &mut Vec<u16>| {
        if pending.is_empty() {
            return;
        }
        let wide = decode_acp(pending);
        out.extend(wide);
        pending.clear();
    };

    while i < bytes.len() {
        let byte = bytes[i];
        match byte {
            b'{' => {
                let current = frames.last().unwrap();
                frames.push(Frame {
                    skip: current.skip,
                    uc: current.uc,
                    destination_pending: true,
                });
                i += 1;
            }
            b'}' => {
                flush(&mut pending, &mut out);
                if frames.len() > 1 {
                    frames.pop();
                }
                i += 1;
            }
            b'\\' => {
                if i + 1 >= bytes.len() {
                    break;
                }
                let next = bytes[i + 1];
                if next == b'\'' {
                    // Hex byte (\'hh): decode together with neighbours in the
                    // document's ANSI code page.
                    if i + 3 < bytes.len() {
                        let hi = hex_val(bytes[i + 2]);
                        let lo = hex_val(bytes[i + 3]);
                        if let (Some(hi), Some(lo)) = (hi, lo) {
                            let frame = frames.last_mut().unwrap();
                            frame.destination_pending = false;
                            if !frame.skip {
                                if skip_fallback > 0 {
                                    skip_fallback -= 1;
                                } else {
                                    pending.push((hi << 4) | lo);
                                }
                            }
                            i += 4;
                            continue;
                        }
                    }
                    i += 2;
                    continue;
                }
                if next == b'*' {
                    if let Some(frame) = frames.last_mut() {
                        frame.skip = true;
                    }
                    i += 2;
                    continue;
                }
                if next == b'\\' || next == b'{' || next == b'}' {
                    flush(&mut pending, &mut out);
                    let frame = frames.last_mut().unwrap();
                    frame.destination_pending = false;
                    if !frame.skip {
                        if skip_fallback > 0 {
                            skip_fallback -= 1;
                        } else {
                            out.push(next as u16);
                        }
                    }
                    i += 2;
                    continue;
                }
                if next == b'~' {
                    let frame = frames.last_mut().unwrap();
                    frame.destination_pending = false;
                    if !frame.skip {
                        out.push(b' ' as u16);
                    }
                    i += 2;
                    continue;
                }
                if next == b'-' || next == b'_' {
                    i += 2;
                    continue;
                }
                // Control word: letters, optional signed integer, optional
                // single space delimiter.
                let mut j = i + 1;
                while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                    j += 1;
                }
                if j == i + 1 {
                    i += 2;
                    continue;
                }
                let word = std::str::from_utf8(&bytes[i + 1..j]).unwrap_or("");
                let mut k = j;
                let mut sign = 1i32;
                if k < bytes.len() && bytes[k] == b'-' {
                    sign = -1;
                    k += 1;
                }
                let digits_start = k;
                while k < bytes.len() && bytes[k].is_ascii_digit() {
                    k += 1;
                }
                let param = if k > digits_start {
                    std::str::from_utf8(&bytes[digits_start..k])
                        .ok()
                        .and_then(|value| value.parse::<i32>().ok())
                        .unwrap_or(0)
                        * sign
                } else {
                    0
                };
                if k < bytes.len() && bytes[k] == b' ' {
                    k += 1;
                }
                i = k;

                flush(&mut pending, &mut out);
                let frame = frames.last_mut().unwrap();
                if frame.destination_pending && is_destination(word) {
                    frame.skip = true;
                }
                frame.destination_pending = false;
                if frame.skip {
                    continue;
                }
                match word {
                    "uc" => frame.uc = param.clamp(0, 16) as usize,
                    "u" => {
                        let unit = param as i16 as u16;
                        out.push(unit);
                        skip_fallback = frame.uc;
                    }
                    "par" | "line" | "sect" | "page" | "row" => out.push(b'\n' as u16),
                    "tab" => out.push(b'\t' as u16),
                    "emdash" => out.extend("—".encode_utf16()),
                    "endash" => out.extend("–".encode_utf16()),
                    "lquote" => out.push(b'\'' as u16),
                    "rquote" => out.push(b'\'' as u16),
                    "ldblquote" => out.extend("“".encode_utf16()),
                    "rdblquote" => out.extend("”".encode_utf16()),
                    "bullet" => out.extend("•".encode_utf16()),
                    "cell" => out.push(b'\t' as u16),
                    "plain" => {}
                    _ => {}
                }
                continue;
            }
            b'\r' | b'\n' => {
                i += 1;
            }
            _ => {
                let frame = frames.last_mut().unwrap();
                frame.destination_pending = false;
                if !frame.skip {
                    if skip_fallback > 0 {
                        skip_fallback -= 1;
                    } else {
                        pending.push(byte);
                    }
                }
                i += 1;
            }
        }
    }
    flush(&mut pending, &mut out);

    let text = String::from_utf16_lossy(&out);
    let mut cleaned = String::new();
    let mut blank_run = 0u8;
    let mut last_space = false;
    for line in text.replace('\r', "").split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            blank_run = blank_run.saturating_add(1);
            continue;
        }
        if !cleaned.is_empty() {
            if blank_run >= 2 {
                cleaned.push_str("\n\n");
            } else {
                cleaned.push('\n');
            }
        }
        blank_run = 0;
        // Collapse spaces introduced by RTF formatting commands without
        // touching intentional indentation at the start of a line.
        for ch in trimmed.chars() {
            if ch == ' ' || ch == '\t' {
                if !last_space {
                    cleaned.push(ch);
                    last_space = true;
                }
            } else {
                cleaned.push(ch);
                last_space = false;
            }
        }
        last_space = false;
        if cleaned.len() >= MAX_RTF_OUTPUT {
            cleaned.push_str("\n\n…（内容过长，只显示前 2 MB）");
            break;
        }
    }
    cleaned
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_acp(bytes: &[u8]) -> Vec<u16> {
    if bytes.is_empty() {
        return Vec::new();
    }
    unsafe {
        let len = MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None);
        if len <= 0 {
            return bytes.iter().map(|&byte| byte as u16).collect();
        }
        let mut out = vec![0u16; len as usize];
        MultiByteToWideChar(
            CP_ACP,
            MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
            bytes,
            Some(&mut out),
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_text_and_skips_font_table() {
        let rtf = br"{\rtf1\ansi{\fonttbl{\f0 Arial;}}{\info{\title hidden}}Hello \b bold\b0 \par Second \u20013?\u25991? line\par}";
        let text = rtf_to_text(rtf);
        assert!(text.contains("Hello bold"), "{text}");
        assert!(text.contains("Second 中文 line"), "{text}");
        assert!(!text.contains("Arial"), "{text}");
        assert!(!text.contains("hidden"), "{text}");
    }
}
