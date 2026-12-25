//! peekrs plugin: draws a specimen sheet with the previewed font itself.
//!
//! TTF / OTF / TTC / OTC are handed straight to GDI. WOFF is unpacked to SFNT
//! in memory; WOFF2 is decoded with the pure-Rust `woff2` crate. Both web
//! formats are written to a temporary file only for the duration of the render,
//! because `AddFontResourceExW` works on paths rather than in-memory buffers.

use std::ffi::c_void;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use peekrs_abi::{rc, PluginVTable, PreviewRequest, PreviewResult};
use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{
    AddFontResourceExW, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush,
    DeleteDC, DeleteObject, DrawTextW, GetGlyphIndicesW, RemoveFontResourceExW, SelectObject,
    SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION,
    FONT_QUALITY, FR_PRIVATE, HFONT, HGDIOBJ, TRANSPARENT,
};

const SHEET_WIDTH: i32 = 860;
const SHEET_HEIGHT: i32 = 500;
const MAX_FONT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_DECODED_FONT_BYTES: usize = 128 * 1024 * 1024;

fn supports_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "ttf" | "otf" | "ttc" | "otc" | "woff" | "woff2"
            )
        })
}

/// What a font's `name` table says about itself.
struct FontNames {
    family: String,
    style: String,
    face: String,
}

fn fallback_names(path: &Path) -> FontNames {
    let family = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("字体")
        .to_string();
    FontNames {
        face: family.clone(),
        family,
        style: String::new(),
    }
}

fn preview(path: &Path) -> Result<(Vec<u8>, i32, i32), String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) if bytes.len() as u64 <= MAX_FONT_BYTES => bytes,
        Ok(_) => return Err("字体文件超过 64 MB，跳过预览".into()),
        Err(err) => return Err(format!("无法读取字体文件：{err}")),
    };

    // Decode WOFF / WOFF2 to a temporary SFNT file. Plain font files use their
    // original path and write nothing to disk.
    let (decoded_bytes, temp_font): (Option<Vec<u8>>, Option<TempFont>) =
        if bytes.starts_with(b"wOFF") {
            let sfnt = decode_woff1(&bytes)?;
            let temp = write_temp_font(&sfnt)?;
            (Some(sfnt), Some(temp))
        } else if bytes.starts_with(b"wOF2") {
            let mut cursor = Cursor::new(bytes.as_slice());
            let sfnt = woff2::convert_woff2_to_ttf(&mut cursor)
                .map_err(|error| format!("无法解压 WOFF2 字体：{error}"))?;
            if sfnt.len() > MAX_DECODED_FONT_BYTES {
                return Err("解压后的字体文件过大，跳过预览".into());
            }
            let temp = write_temp_font(&sfnt)?;
            (Some(sfnt), Some(temp))
        } else {
            (None, None)
        };
    let font_path = temp_font
        .as_ref()
        .map(|font| font.path.as_path())
        .unwrap_or(path);
    let sfnt_bytes = decoded_bytes.as_deref().unwrap_or(bytes.as_slice());
    let names = parse_names(sfnt_bytes).unwrap_or_else(|| fallback_names(path));
    render_sheet(font_path, &names)
}

struct TempFont {
    path: PathBuf,
}

impl Drop for TempFont {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn write_temp_font(bytes: &[u8]) -> Result<TempFont, String> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    std::process::id().hash(&mut hasher);
    let dir = std::env::temp_dir().join("peekrs-fonts");
    std::fs::create_dir_all(&dir).map_err(|error| format!("无法创建字体缓存目录：{error}"))?;
    let path = dir.join(format!("{}.ttf", hasher.finish()));
    let mut file =
        std::fs::File::create(&path).map_err(|error| format!("无法写入临时字体：{error}"))?;
    file.write_all(bytes)
        .map_err(|error| format!("无法写入临时字体：{error}"))?;
    Ok(TempFont { path })
}

fn be_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// WOFF 1.0 is a container around ordinary SFNT tables, each optionally
/// zlib-compressed. Rebuild a plain TTF/OTF so GDI can load it.
fn decode_woff1(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.len() < 44 || &bytes[0..4] != b"wOFF" {
        return Err("不是有效的 WOFF 字体".into());
    }
    let flavor = &bytes[4..8];
    if flavor == b"ttcf" {
        return Err("暂不支持 WOFF 字体集合，请解包后再预览".into());
    }
    let num_tables = be_u16(bytes, 12).ok_or("WOFF 头部不完整")? as usize;
    if num_tables == 0 || num_tables > 2048 {
        return Err("WOFF 表数量无效".into());
    }
    let directory_end = 44 + num_tables * 20;
    if directory_end > bytes.len() {
        return Err("WOFF 目录不完整".into());
    }

    let mut tables: Vec<(&[u8; 4], u32, Vec<u8>)> = Vec::with_capacity(num_tables);
    let mut total: usize = 12 + num_tables * 16;
    let mut raw_total: u64 = 0;
    for index in 0..num_tables {
        let at = 44 + index * 20;
        let tag: &[u8; 4] = bytes[at..at + 4].try_into().unwrap();
        let offset = be_u32(bytes, at + 4).ok_or("WOFF 表目录损坏")? as usize;
        let comp_len = be_u32(bytes, at + 8).ok_or("WOFF 表目录损坏")? as usize;
        let orig_len = be_u32(bytes, at + 12).ok_or("WOFF 表目录损坏")? as usize;
        let checksum = be_u32(bytes, at + 16).ok_or("WOFF 表目录损坏")?;
        if orig_len as u64 > MAX_DECODED_FONT_BYTES as u64 {
            return Err("WOFF 字体表过大".into());
        }
        let end = offset.checked_add(comp_len).ok_or("WOFF 表偏移无效")?;
        let slice = bytes.get(offset..end).ok_or("WOFF 表数据越界")?;
        let data = if comp_len < orig_len {
            let mut decoder = flate2::read::ZlibDecoder::new(slice);
            let mut out = Vec::with_capacity(orig_len);
            decoder
                .read_to_end(&mut out)
                .map_err(|error| format!("WOFF 表解压失败：{error}"))?;
            out
        } else {
            slice.to_vec()
        };
        if data.len() != orig_len {
            return Err("WOFF 表长度与声明不符".into());
        }
        raw_total = raw_total.saturating_add(orig_len as u64);
        if raw_total > MAX_DECODED_FONT_BYTES as u64 {
            return Err("解压后的 WOFF 字体过大".into());
        }
        total = total
            .checked_add((orig_len + 3) & !3)
            .ok_or("WOFF 字体过大")?;
        tables.push((tag, checksum, data));
    }

    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(flavor);
    out.extend_from_slice(&(num_tables as u16).to_be_bytes());
    let mut power = 1usize;
    let mut selector = 0u16;
    while power * 2 <= num_tables {
        power *= 2;
        selector += 1;
    }
    let search_range = (power * 16) as u16;
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&selector.to_be_bytes());
    out.extend_from_slice(&((num_tables * 16 - search_range as usize) as u16).to_be_bytes());

    let mut data_offset = 12 + num_tables * 16;
    for (tag, checksum, data) in &tables {
        out.extend_from_slice(*tag);
        out.extend_from_slice(&checksum.to_be_bytes());
        out.extend_from_slice(&(data_offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        data_offset += (data.len() + 3) & !3;
    }
    for (_, _, data) in &tables {
        out.extend_from_slice(data);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }
    Ok(out)
}

/// Pulls the family / style / full name out of the OpenType `name` table.
/// Works for TTF, OTF and the first face of a TTC collection.
fn parse_names(bytes: &[u8]) -> Option<FontNames> {
    let base = if bytes.starts_with(b"ttcf") {
        be_u32(bytes, 12)? as usize
    } else {
        0
    };
    if base + 12 > bytes.len() {
        return None;
    }
    let count = be_u16(bytes, base + 4)? as usize;
    let mut name_table = None;
    for i in 0..count {
        let record = base + 12 + i * 16;
        if record + 16 > bytes.len() {
            break;
        }
        if &bytes[record..record + 4] == b"name" {
            let offset = be_u32(bytes, record + 8)? as usize;
            let length = be_u32(bytes, record + 12)? as usize;
            if offset.checked_add(length)? <= bytes.len() {
                name_table = Some(&bytes[offset..offset + length]);
            }
            break;
        }
    }
    let table = name_table?;
    let count = be_u16(table, 2)? as usize;
    let string_offset = be_u16(table, 4)? as usize;
    let mut family: Option<(u8, String)> = None;
    let mut full: Option<(u8, String)> = None;
    let mut style: Option<(u8, String)> = None;

    let take = |slot: &mut Option<(u8, String)>, priority: u8, value: String| {
        if value.is_empty() {
            return;
        }
        if slot.as_ref().is_none_or(|(best, _)| priority > *best) {
            *slot = Some((priority, value));
        }
    };

    for i in 0..count {
        let record = 6 + i * 12;
        if record + 12 > table.len() {
            break;
        }
        let platform = be_u16(table, record)?;
        let encoding = be_u16(table, record + 2)?;
        let language = be_u16(table, record + 4)?;
        let name_id = be_u16(table, record + 6)?;
        if !(1..=4).contains(&name_id) {
            continue;
        }
        let length = be_u16(table, record + 8)? as usize;
        let offset = be_u16(table, record + 10)? as usize;
        let start = string_offset + offset;
        let Some(raw) = table.get(start..start + length) else {
            continue;
        };
        let decoded = if platform == 3 || platform == 0 {
            decode_utf16be(raw)
        } else if platform == 1 && encoding == 0 {
            raw.iter().map(|&byte| char::from(byte)).collect::<String>()
        } else {
            continue;
        };
        let priority = match (platform, language) {
            (3, 0x0409) | (0, 0x0409) => 3,
            (3, _) | (0, _) => 2,
            _ => 1,
        };
        match name_id {
            1 => take(&mut family, priority, decoded),
            2 => take(&mut style, priority, decoded),
            4 => take(&mut full, priority, decoded),
            _ => {}
        }
    }

    let family = family?.1;
    let style = style.map(|(_, text)| text).unwrap_or_default();
    let face = full.map(|(_, text)| text).unwrap_or_else(|| family.clone());
    Some(FontNames {
        family,
        style,
        face,
    })
}

fn decode_utf16be(raw: &[u8]) -> String {
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
        .collect();
    String::from_utf16_lossy(&units)
        .trim_matches('\0')
        .trim()
        .to_string()
}

struct FontResource {
    wide_path: Vec<u16>,
    loaded: bool,
}

impl Drop for FontResource {
    fn drop(&mut self) {
        if self.loaded {
            unsafe {
                let _ = RemoveFontResourceExW(PCWSTR(self.wide_path.as_ptr()), FR_PRIVATE.0, None);
            }
        }
    }
}

fn render_sheet(path: &Path, names: &FontNames) -> Result<(Vec<u8>, i32, i32), String> {
    use std::os::windows::ffi::OsStrExt;
    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let loaded = unsafe { AddFontResourceExW(PCWSTR(wide_path.as_ptr()), FR_PRIVATE, None) };
    if loaded == 0 {
        return Err("无法加载这个字体文件：可能已损坏，或是当前系统不支持的字体格式".into());
    }
    let _resource = FontResource {
        wide_path,
        loaded: true,
    };

    unsafe {
        let screen = CreateCompatibleDC(None);
        if screen.0.is_null() {
            return Err("无法创建字体预览画布".into());
        }
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = SHEET_WIDTH;
        info.bmiHeader.biHeight = -SHEET_HEIGHT;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = 0;
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = match CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0)
        {
            Ok(bitmap) if !bitmap.0.is_null() && !bits.is_null() => bitmap,
            _ => {
                let _ = DeleteDC(screen);
                return Err("无法创建字体预览画布".into());
            }
        };
        let old = SelectObject(screen, HGDIOBJ(bitmap.0));

        let white = CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x00FF_FFFF));
        let full = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: SHEET_WIDTH,
            bottom: SHEET_HEIGHT,
        };
        let _ = windows::Win32::Graphics::Gdi::FillRect(screen, &full, white);
        let _ = DeleteObject(HGDIOBJ(white.0));

        let line = CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x00E9_E6E2));
        let divider = windows::Win32::Foundation::RECT {
            left: 48,
            top: 122,
            right: SHEET_WIDTH - 48,
            bottom: 123,
        };
        let _ = windows::Win32::Graphics::Gdi::FillRect(screen, &divider, line);
        let _ = DeleteObject(HGDIOBJ(line.0));

        let _ = SetBkMode(screen, TRANSPARENT);

        let face = if names.face.is_empty() {
            names.family.clone()
        } else {
            names.face.clone()
        };
        let target_font = |px: i32| -> HFONT {
            let face_wide: Vec<u16> = face.encode_utf16().chain(std::iter::once(0)).collect();
            CreateFontW(
                -px,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                FONT_CHARSET(1),
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                FONT_QUALITY(5),
                0,
                PCWSTR(face_wide.as_ptr()),
            )
        };

        let draw = |text: &str, x: i32, y: i32, width: i32, height: i32, px: i32, color: u32| {
            let font = target_font(px);
            if font.0.is_null() {
                return;
            }
            let previous = SelectObject(screen, HGDIOBJ(font.0));
            let _ = SetTextColor(screen, windows::Win32::Foundation::COLORREF(color));
            let mut units: Vec<u16> = text.encode_utf16().collect();
            let mut rect = windows::Win32::Foundation::RECT {
                left: x,
                top: y,
                right: x + width,
                bottom: y + height,
            };
            let flags = DT_LEFT | DT_NOPREFIX | DT_SINGLELINE | DT_END_ELLIPSIS;
            let _ = DrawTextW(screen, &mut units, &mut rect, flags);
            let _ = SelectObject(screen, previous);
            let _ = DeleteObject(HGDIOBJ(font.0));
        };

        let ink = 0x0022_1B17;
        let muted = 0x008A_8077;
        let accent = 0x008F_8F0E;

        draw(&names.family, 48, 38, 600, 56, 42, ink);
        if !names.style.is_empty() && !names.style.eq_ignore_ascii_case("Regular") {
            draw(&names.style, 650, 54, 160, 30, 16, muted);
        }

        let left_width = 580;
        draw(
            "The quick brown fox jumps over the lazy dog",
            48,
            146,
            left_width,
            40,
            24,
            ink,
        );
        draw(
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            48,
            200,
            left_width,
            34,
            24,
            ink,
        );
        draw(
            "abcdefghijklmnopqrstuvwxyz 0123456789",
            48,
            240,
            left_width,
            32,
            22,
            ink,
        );
        draw(
            "!@#$%^&*()_+-=[]{};:'\",.<>/?\\|",
            48,
            278,
            left_width,
            28,
            18,
            muted,
        );

        let chinese = "永字八法 字体预览 中文示例";
        let probe_font = target_font(26);
        if !probe_font.0.is_null() {
            let previous = SelectObject(screen, HGDIOBJ(probe_font.0));
            let units: Vec<u16> = chinese.encode_utf16().collect();
            let mut glyphs = vec![0u16; units.len()];
            let ok = GetGlyphIndicesW(
                screen,
                PCWSTR(units.as_ptr()),
                units.len() as i32,
                glyphs.as_mut_ptr(),
                1,
            ) != 0;
            let _ = SelectObject(screen, previous);
            let _ = DeleteObject(HGDIOBJ(probe_font.0));
            if ok && glyphs.iter().all(|&glyph| glyph != 0xFFFF) {
                draw(chinese, 48, 322, left_width, 40, 26, ink);
            }
        }

        draw("Aa", 610, 190, 214, 180, 136, accent);
        draw("peekrs 字体预览", 48, 456, 300, 24, 14, muted);

        let len = (SHEET_WIDTH as usize) * (SHEET_HEIGHT as usize) * 4;
        let slice = std::slice::from_raw_parts_mut(bits as *mut u8, len);
        for pixel in slice.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        let mut out = vec![0u8; len];
        out.copy_from_slice(slice);

        let _ = SelectObject(screen, old);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(screen);
        Ok((out, SHEET_WIDTH, SHEET_HEIGHT))
    }
}

unsafe extern "C" fn render(
    _instance: *mut c_void,
    request: *const PreviewRequest,
    result: *mut PreviewResult,
) -> i32 {
    let request = unsafe { &*request };
    let Some(path) = request.path_string().map(PathBuf::from) else {
        return rc::DECLINED;
    };
    if !supports_extension(&path) {
        return rc::DECLINED;
    }
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| preview(&path)));
    let response = match outcome {
        Ok(Ok((bgra, width, height))) => PreviewResult::image(width, height, &bgra),
        Ok(Err(message)) => PreviewResult::message(&message),
        Err(_) => PreviewResult::message("字体预览时发生内部错误"),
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

static NAME: &[u8] = b"fonts\0";
static VERSION: &[u8] = b"1.0.0\0";
static EXTENSIONS: &[u8] = b";.ttf;.otf;.ttc;.otc;.woff;.woff2\0";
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
    fn rejects_bad_woff_header() {
        assert!(decode_woff1(b"not a font").is_err());
        let mut header = vec![0u8; 44];
        header[0..4].copy_from_slice(b"wOFF");
        header[4..8].copy_from_slice(b"\0\x01\0\0");
        assert!(decode_woff1(&header).is_err());
    }

    #[test]
    fn recognises_web_and_desktop_font_extensions() {
        for name in ["a.ttf", "a.OTF", "a.ttc", "a.otc", "a.woff", "a.woff2"] {
            assert!(supports_extension(Path::new(name)), "{name}");
        }
        assert!(!supports_extension(Path::new("a.txt")));
    }

    #[test]
    fn renders_external_sample_font() {
        let Ok(sample) = std::env::var("PEEKRS_TEST_FONT") else {
            return;
        };
        let (bgra, width, height) = preview(Path::new(&sample)).expect("sample font renders");
        assert_eq!((width, height), (SHEET_WIDTH, SHEET_HEIGHT));
        assert_eq!(bgra.len(), (width as usize) * (height as usize) * 4);
        // An empty canvas would be uniformly white; a real specimen has ink.
        assert!(bgra.chunks_exact(4).any(|pixel| pixel[0] < 80));
    }
}
