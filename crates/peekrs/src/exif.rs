//! A tiny EXIF reader for the picture preview header.
//!
//! Only a handful of human-readable tags are extracted (camera, lens, focal
//! length, aperture, shutter, ISO and capture time). JPEG APP1 and TIFF/RAW
//! files share the same TIFF IFD structure, so one small reader covers both.

use std::fs::File;
use std::io::Read;
use std::path::Path;

const MAX_HEADER_READ: u64 = 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Endian {
    Little,
    Big,
}

impl Endian {
    fn u16(self, bytes: &[u8]) -> Option<u16> {
        let pair: [u8; 2] = bytes.get(..2)?.try_into().ok()?;
        Some(match self {
            Endian::Little => u16::from_le_bytes(pair),
            Endian::Big => u16::from_be_bytes(pair),
        })
    }

    fn u32(self, bytes: &[u8]) -> Option<u32> {
        let quad: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
        Some(match self {
            Endian::Little => u32::from_le_bytes(quad),
            Endian::Big => u32::from_be_bytes(quad),
        })
    }
}

struct Entry {
    tag: u16,
    kind: u16,
    count: u32,
    value: [u8; 4],
    value_offset: usize,
}

fn read_ifd(tiff: &[u8], endian: Endian, offset: usize) -> Vec<Entry> {
    let Some(count_bytes) = tiff.get(offset..offset + 2) else {
        return Vec::new();
    };
    let Some(count) = endian.u16(count_bytes) else {
        return Vec::new();
    };
    let mut entries = Vec::with_capacity(count as usize);
    let mut cursor = offset + 2;
    for _ in 0..count.min(512) {
        let Some(raw) = tiff.get(cursor..cursor + 12) else {
            break;
        };
        let Some(tag) = endian.u16(&raw[0..2]) else {
            break;
        };
        let Some(kind) = endian.u16(&raw[2..4]) else {
            break;
        };
        let Some(items) = endian.u32(&raw[4..8]) else {
            break;
        };
        let mut value = [0u8; 4];
        value.copy_from_slice(&raw[8..12]);
        let value_offset = endian.u32(&raw[8..12]).unwrap_or(0) as usize;
        entries.push(Entry {
            tag,
            kind,
            count: items,
            value,
            value_offset,
        });
        cursor += 12;
    }
    entries
}

fn inline_bytes(entry: &Entry, size: usize) -> &[u8] {
    &entry.value[..size.min(4)]
}

fn ascii(tiff: &[u8], endian: Endian, entry: &Entry) -> Option<String> {
    let _ = endian;
    let size = entry.count as usize;
    let bytes = if size <= 4 {
        inline_bytes(entry, size)
    } else {
        tiff.get(entry.value_offset..entry.value_offset.checked_add(size)?)?
    };
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_matches(|ch: char| ch == '\0' || ch.is_whitespace());
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

fn unsigned(tiff: &[u8], endian: Endian, entry: &Entry) -> Option<u32> {
    match entry.kind {
        3 => {
            let bytes = if entry.count <= 2 {
                inline_bytes(entry, 2)
            } else {
                tiff.get(entry.value_offset..entry.value_offset + 2)?
            };
            endian.u16(bytes).map(u32::from)
        }
        4 => {
            let bytes = if entry.count == 1 {
                &entry.value[..]
            } else {
                tiff.get(entry.value_offset..entry.value_offset + 4)?
            };
            endian.u32(bytes)
        }
        _ => None,
    }
}

fn rational(tiff: &[u8], endian: Endian, entry: &Entry) -> Option<f64> {
    let bytes = tiff.get(entry.value_offset..entry.value_offset + 8)?;
    let numerator = endian.u32(&bytes[0..4])?;
    let denominator = endian.u32(&bytes[4..8])?;
    if denominator == 0 {
        return None;
    }
    Some(f64::from(numerator) / f64::from(denominator))
}

fn trim_number(value: f64, decimals: usize) -> String {
    let formatted = format!("{value:.decimals$}");
    formatted
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string()
}

fn parse_tiff(tiff: &[u8]) -> Option<String> {
    if tiff.len() < 8 {
        return None;
    }
    let endian = match &tiff[0..2] {
        b"II" => Endian::Little,
        b"MM" => Endian::Big,
        _ => return None,
    };
    if endian.u16(&tiff[2..4])? != 42 {
        return None;
    }
    let first_ifd = endian.u32(&tiff[4..8])? as usize;
    let ifd0 = read_ifd(tiff, endian, first_ifd);

    let mut make = None;
    let mut model = None;
    let mut exif_offset = None;
    let mut date_fallback = None;
    for entry in &ifd0 {
        match entry.tag {
            0x010F => make = ascii(tiff, endian, entry),
            0x0110 => model = ascii(tiff, endian, entry),
            0x0132 => date_fallback = ascii(tiff, endian, entry),
            0x8769 => exif_offset = unsigned(tiff, endian, entry).map(|value| value as usize),
            _ => {}
        }
    }

    let mut lens = None;
    let mut date = None;
    let mut focal = None;
    let mut aperture = None;
    let mut shutter = None;
    let mut iso = None;
    if let Some(offset) = exif_offset {
        for entry in read_ifd(tiff, endian, offset) {
            match entry.tag {
                0x9003 => date = ascii(tiff, endian, &entry),
                0x829A => shutter = rational(tiff, endian, &entry),
                0x829D => aperture = rational(tiff, endian, &entry),
                0x8827 => iso = unsigned(tiff, endian, &entry),
                0x920A => focal = rational(tiff, endian, &entry),
                0xA434 => lens = ascii(tiff, endian, &entry),
                _ => {}
            }
        }
    }

    let mut parts: Vec<String> = Vec::new();
    let camera = match (make, model) {
        (Some(make), Some(model)) => {
            if model.to_lowercase().contains(&make.to_lowercase()) {
                Some(model)
            } else {
                Some(format!("{make} {model}"))
            }
        }
        (None, Some(model)) => Some(model),
        (Some(make), None) => Some(make),
        (None, None) => None,
    };
    if let Some(camera) = camera {
        let cleaned = camera.split_whitespace().collect::<Vec<_>>().join(" ");
        if !cleaned.is_empty() {
            parts.push(cleaned.chars().take(32).collect());
        }
    }
    if let Some(lens) = lens.filter(|value| !value.is_empty()) {
        if !parts.iter().any(|part| part.contains(&lens)) {
            parts.push(lens.chars().take(24).collect());
        }
    }
    if let Some(focal) = focal.filter(|value| *value > 0.0 && *value < 2000.0) {
        parts.push(format!("{}mm", trim_number(focal, 1)));
    }
    if let Some(aperture) = aperture.filter(|value| *value > 0.0 && *value < 128.0) {
        parts.push(format!("f/{}", trim_number(aperture, 1)));
    }
    if let Some(shutter) = shutter.filter(|value| *value > 0.0) {
        if shutter >= 1.0 {
            parts.push(format!("{}s", trim_number(shutter, 1)));
        } else {
            parts.push(format!("1/{}s", (1.0 / shutter).round() as i64));
        }
    }
    if let Some(iso) = iso.filter(|value| *value > 0 && *value < 1_000_000) {
        parts.push(format!("ISO {iso}"));
    }
    if let Some(date) = date.or(date_fallback) {
        // "2026:12:21 10:30:00" -> "2026-12-21 10:30"
        let cleaned = date.trim().replace(':', "-");
        let cleaned = if cleaned.len() >= 16 {
            cleaned[..16].to_string()
        } else {
            cleaned
        };
        // The first two dashes came from date separators, undo them for the
        // time part: "2026-12-21 10-30" -> "2026-12-21 10:30".
        let cleaned = if cleaned.len() >= 16 {
            format!("{}{}", &cleaned[..10], cleaned[10..].replace('-', ":"))
        } else {
            cleaned
        };
        parts.push(cleaned);
    }

    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}

/// Reads a short EXIF summary such as
/// `SONY ILCE-7M3 · 50mm · f/1.8 · 1/125s · ISO 100`.
pub fn summary(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut head = Vec::new();
    file.by_ref()
        .take(MAX_HEADER_READ)
        .read_to_end(&mut head)
        .ok()?;

    if head.starts_with(b"\xFF\xD8") {
        let mut cursor = 2usize;
        while cursor + 4 <= head.len() {
            if head[cursor] != 0xFF {
                break;
            }
            let marker = head[cursor + 1];
            if marker == 0xDA || marker == 0xD9 {
                break;
            }
            let length = u16::from_be_bytes([head[cursor + 2], head[cursor + 3]]) as usize;
            if length < 2 || cursor + 2 + length > head.len() {
                break;
            }
            let payload = &head[cursor + 4..cursor + 2 + length];
            if marker == 0xE1 && payload.starts_with(b"Exif\0\0") {
                if let Some(summary) = parse_tiff(&payload[6..]) {
                    return Some(summary);
                }
            }
            cursor += 2 + length;
        }
        return None;
    }

    // TIFF and TIFF-based RAW files start with the same header directly.
    parse_tiff(&head)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn le_tiff() -> Vec<u8> {
        let mut tiff = vec![b'I', b'I', 42, 0, 8, 0, 0, 0];
        // IFD0: 3 entries (Make, Model, ExifOffset)
        tiff.extend_from_slice(&3u16.to_le_bytes());
        let make_offset = 8 + 2 + 3 * 12 + 4;
        let make = b"TestCam\0";
        let model = b"X1 Camera\0";
        let model_offset = make_offset + make.len();
        let exif_offset = model_offset + model.len();
        tiff.extend_from_slice(&0x010Fu16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&(make.len() as u32).to_le_bytes());
        tiff.extend_from_slice(&(make_offset as u32).to_le_bytes());
        tiff.extend_from_slice(&0x0110u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&(model.len() as u32).to_le_bytes());
        tiff.extend_from_slice(&(model_offset as u32).to_le_bytes());
        tiff.extend_from_slice(&0x8769u16.to_le_bytes());
        tiff.extend_from_slice(&4u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&(exif_offset as u32).to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());
        tiff.extend_from_slice(make);
        tiff.extend_from_slice(model);

        // Exif IFD: FNumber 2.8, ExposureTime 1/125, ISO 200.
        let exif_start = tiff.len();
        let rational_offset = exif_start + 2 + 3 * 12 + 4;
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&0x829Du16.to_le_bytes());
        tiff.extend_from_slice(&5u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&(rational_offset as u32).to_le_bytes());
        tiff.extend_from_slice(&0x829Au16.to_le_bytes());
        tiff.extend_from_slice(&5u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&((rational_offset + 8) as u32).to_le_bytes());
        tiff.extend_from_slice(&0x8827u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&200u16.to_le_bytes().repeat(2) as &[u8]);
        tiff.extend_from_slice(&0u32.to_le_bytes());
        // f/2.8
        tiff.extend_from_slice(&28u32.to_le_bytes());
        tiff.extend_from_slice(&10u32.to_le_bytes());
        // 1/125
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&125u32.to_le_bytes());
        tiff
    }

    #[test]
    fn reads_core_exif_tags() {
        let summary = parse_tiff(&le_tiff()).unwrap();
        assert!(summary.contains("TestCam X1 Camera"), "{summary}");
        assert!(summary.contains("f/2.8"), "{summary}");
        assert!(summary.contains("1/125s"), "{summary}");
        assert!(summary.contains("ISO 200"), "{summary}");
    }

    #[test]
    fn ignores_non_exif_bytes() {
        assert!(parse_tiff(b"not a tiff file").is_none());
    }
}
