//! Lightweight subtitle preview: SRT / WebVTT / ASS / SSA shown as a tidy
//! timeline instead of raw markup. Falls back to the original text when no
//! cues can be recognised.

use std::path::Path;

use crate::render::{decode_text, Rendered};

const MAX_SUBTITLE_BYTES: u64 = 4 * 1024 * 1024;

pub fn preview(path: &Path) -> Option<Rendered> {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())?;
    if !matches!(ext.as_str(), "srt" | "vtt" | "ass" | "ssa") {
        return None;
    }
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::with_capacity(metadata.len().min(MAX_SUBTITLE_BYTES) as usize);
    file.by_ref()
        .take(MAX_SUBTITLE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let truncated = bytes.len() as u64 > MAX_SUBTITLE_BYTES;
    if truncated {
        bytes.truncate(MAX_SUBTITLE_BYTES as usize);
    }
    let raw = decode_text(&bytes);
    let body = if ext == "ass" || ext == "ssa" {
        format_ass(&raw)
    } else {
        format_srt_vtt(&raw, ext == "vtt")
    };
    let mut out = body.unwrap_or_else(|| raw.trim().to_string());
    if truncated {
        out.push_str("\n\n…（字幕文件较大，只显示前 4 MB）");
    }
    Some(Rendered::Text(out))
}

fn format_ass(raw: &str) -> Option<String> {
    let mut in_events = false;
    let mut start_col = 1usize;
    let mut end_col = 2usize;
    let mut text_col = 9usize;
    let mut lines = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_events = trimmed.eq_ignore_ascii_case("[Events]");
            continue;
        }
        if !in_events {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Format:") {
            let fields: Vec<String> = rest
                .split(',')
                .map(|field| field.trim().to_ascii_lowercase())
                .collect();
            for (index, field) in fields.iter().enumerate() {
                match field.as_str() {
                    "start" => start_col = index,
                    "end" => end_col = index,
                    "text" => text_col = index,
                    _ => {}
                }
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Dialogue:") {
            let fields: Vec<&str> = rest.splitn(10, ',').collect();
            if fields.len() <= text_col || fields.len() <= start_col || fields.len() <= end_col {
                continue;
            }
            let start = short_ass_time(fields[start_col].trim());
            let end = short_ass_time(fields[end_col].trim());
            let text = clean_ass_text(fields[text_col]);
            if !text.is_empty() {
                lines.push(format!("{start} → {end}  {}", indent_lines(&text)));
            }
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn short_ass_time(value: &str) -> String {
    // 0:00:01.00 -> 00:01
    let value = value.split('.').next().unwrap_or(value);
    let parts: Vec<&str> = value.split(':').collect();
    match parts.as_slice() {
        [h, m, s] => {
            let hours: u32 = h.parse().unwrap_or(0);
            let minutes: u32 = m.parse().unwrap_or(0);
            let seconds: u32 = s.parse().unwrap_or(0);
            if hours > 0 {
                format!("{hours}:{minutes:02}:{seconds:02}")
            } else {
                format!("{minutes:02}:{seconds:02}")
            }
        }
        _ => value.to_string(),
    }
}

fn clean_ass_text(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '{' => {
                for inner in chars.by_ref() {
                    if inner == '}' {
                        break;
                    }
                }
            }
            '\\' => match chars.next() {
                Some('N') | Some('n') => out.push('\n'),
                Some('h') => out.push('\u{00A0}'),
                Some(_) => {
                    // Other `\tag` escapes are single-letter formatting marks.
                }
                None => {}
            },
            _ => out.push(ch),
        }
    }
    out.trim().to_string()
}

fn format_srt_vtt(raw: &str, is_vtt: bool) -> Option<String> {
    let mut lines = Vec::new();
    let mut block: Vec<&str> = Vec::new();
    let mut saw_cue = false;
    let flush = |block: &mut Vec<&str>, lines: &mut Vec<String>| {
        if block.is_empty() {
            return;
        }
        let mut timeline_index = None;
        let mut timeline = None;
        for (index, line) in block.iter().enumerate() {
            if let Some((start, end)) = parse_timeline(line) {
                timeline_index = Some(index);
                timeline = Some((start, end));
                break;
            }
        }
        if let (Some(index), Some((start, end))) = (timeline_index, timeline) {
            let text = block[index + 1..]
                .iter()
                .map(|line| strip_markup(line))
                .filter(|line| !line.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            if !text.trim().is_empty() {
                lines.push(format!(
                    "{start} → {end}  {}",
                    text.trim().replace('\n', "\n            ")
                ));
            }
        }
        block.clear();
    };

    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            flush(&mut block, &mut lines);
            continue;
        }
        let trimmed = line.trim();
        if is_vtt
            && (trimmed.starts_with("WEBVTT")
                || trimmed.starts_with("NOTE")
                || trimmed.starts_with("STYLE")
                || trimmed.starts_with("REGION"))
            && lines.is_empty()
            && block.is_empty()
        {
            continue;
        }
        if is_vtt && trimmed.starts_with("NOTE") {
            continue;
        }
        if parse_timeline(line).is_some() {
            if !block.is_empty() && block.iter().any(|item| parse_timeline(item).is_some()) {
                flush(&mut block, &mut lines);
            }
            saw_cue = true;
        }
        block.push(line);
    }
    flush(&mut block, &mut lines);
    let filtered: Vec<String> = lines
        .into_iter()
        .filter(|line| saw_cue || !line.is_empty())
        .collect();
    (!filtered.is_empty()).then(|| filtered.join("\n"))
}

/// Parses `00:00:01,000 --> 00:00:04,500` (or VTT's dot and optional cue
/// settings) into short `00:01` / `00:04` labels.
fn parse_timeline(line: &str) -> Option<(String, String)> {
    let (left, right) = line.split_once("-->")?;
    let start = short_cue_time(left.trim())?;
    let end = short_cue_time(right.split_whitespace().next()?)?;
    Some((start, end))
}

fn short_cue_time(value: &str) -> Option<String> {
    let normalized = value.replace(',', ".");
    let parts: Vec<&str> = normalized.split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [h, m, s] => (
            h.parse::<u32>().ok()?,
            m.parse::<u32>().ok()?,
            s.split('.').next()?.parse::<u32>().ok()?,
        ),
        [m, s] => (
            0,
            m.parse::<u32>().ok()?,
            s.split('.').next()?.parse::<u32>().ok()?,
        ),
        _ => return None,
    };
    if hours > 0 {
        Some(format!("{hours}:{minutes:02}:{seconds:02}"))
    } else {
        Some(format!("{minutes:02}:{seconds:02}"))
    }
}

fn strip_markup(line: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in line.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    // Collapse ASS-style override blocks if a file mixed both conventions.
    if out.contains('{') {
        let mut cleaned = String::new();
        let mut in_block = false;
        for ch in out.chars() {
            match ch {
                '{' => in_block = true,
                '}' => in_block = false,
                _ if !in_block => cleaned.push(ch),
                _ => {}
            }
        }
        return cleaned;
    }
    out
}

fn indent_lines(text: &str) -> String {
    text.replace('\n', "\n            ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_srt_blocks() {
        let raw = "1\r\n00:00:01,000 --> 00:00:04,500\r\n<i>Hello</i>\r\nworld\r\n\r\n2\r\n00:01:02,000 --> 00:01:05,000\r\nSecond\r\n";
        let out = format_srt_vtt(raw, false).unwrap();
        assert!(out.contains("00:01 → 00:04  Hello"), "{out}");
        assert!(out.contains("01:02 → 01:05  Second"), "{out}");
        assert!(!out.contains("<i>"), "{out}");
    }

    #[test]
    fn formats_ass_dialogue() {
        let raw = "[Script Info]\nTitle: x\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:03.20,Default,,0,0,0,,{\\an8}Hello\\Nworld\n";
        let out = format_ass(raw).unwrap();
        assert_eq!(out, "00:01 → 00:03  Hello\n            world");
    }
}
