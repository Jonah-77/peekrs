use super::*;

pub(crate) fn fit_into(width: i32, height: i32, max_w: i32, max_h: i32) -> (i32, i32) {
    if width <= 0 || height <= 0 || max_w <= 0 || max_h <= 0 {
        return (0, 0);
    }

    let scale = (max_w as f32 / width as f32)
        .min(max_h as f32 / height as f32)
        .min(1.0);

    (
        (width as f32 * scale).max(1.0) as i32,
        (height as f32 * scale).max(1.0) as i32,
    )
}

/// Width in pixels of `units` in `font`, without touching the caller's selected
/// object.
pub(crate) unsafe fn units_width(hdc: HDC, units: &[u16], font: HFONT) -> i32 {
    if units.is_empty() || font.0.is_null() {
        return 0;
    }
    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    let mut size = SIZE::default();
    let _ = GetTextExtentPoint32W(hdc, units, &mut size);
    SelectObject(hdc, previous);
    size.cx
}

/// Where `offset` (UTF-16 units into the joined runs) sits, in pixels from the
/// start of the line.
pub(crate) unsafe fn x_of_offset(hdc: HDC, runs: &[(HFONT, String)], offset: usize) -> i32 {
    let mut x = 0;
    let mut left = offset;
    for (font, text) in runs {
        let units: Vec<u16> = text.encode_utf16().collect();
        if left <= units.len() {
            return x + units_width(hdc, &units[..left], *font);
        }
        left -= units.len();
        x += units_width(hdc, &units, *font);
    }
    x
}

/// The offset nearest `x`, measured from the start of the joined runs. Snaps
/// to whichever character boundary the cursor is closer to.
pub(crate) unsafe fn offset_at_x(hdc: HDC, runs: &[(HFONT, String)], x: i32) -> usize {
    let mut acc = 0i32;
    let mut offset = 0usize;
    for (font, text) in runs {
        let units: Vec<u16> = text.encode_utf16().collect();
        if units.is_empty() {
            continue;
        }
        let width = units_width(hdc, &units, *font);
        if x < acc + width {
            let room = (x - acc).max(0);
            let mut fitted: i32 = 0;
            let mut size = SIZE::default();
            let previous = SelectObject(hdc, HGDIOBJ(font.0));
            let _ = GetTextExtentExPointW(
                hdc,
                PCWSTR(units.as_ptr()),
                units.len() as i32,
                room,
                Some(&mut fitted),
                None,
                &mut size,
            );
            SelectObject(hdc, previous);
            let mut index = fitted.clamp(0, units.len() as i32) as usize;
            if index < units.len() {
                let cursor = x - acc;
                let before = units_width(hdc, &units[..index], *font);
                let after = units_width(hdc, &units[..index + 1], *font);
                if (cursor - before) > (after - cursor) {
                    index += 1;
                }
            }
            return offset + index.min(units.len());
        }
        acc += width;
        offset += units.len();
    }
    offset
}

/// The word around `offset`, as a UTF-16 range. Non-word characters (spaces,
/// punctuation) count as a word of their own, so a double click there selects
/// just what was clicked.
pub(crate) fn word_range(text: &str, offset: usize) -> (usize, usize) {
    let mut chars: Vec<(usize, usize, char)> = Vec::new();
    let mut unit = 0usize;
    for ch in text.chars() {
        let len = ch.len_utf16();
        chars.push((unit, unit + len, ch));
        unit += len;
    }
    if chars.is_empty() {
        return (0, 0);
    }

    // The character under the caret; at the very end of the line, the last one.
    let index = chars
        .iter()
        .position(|(_, end, _)| offset < *end)
        .unwrap_or(chars.len() - 1);
    let is_word = |ch: char| ch.is_alphanumeric() || ch == '_';
    let (start, end, ch) = chars[index];
    if !is_word(ch) {
        return (start, end);
    }

    let mut lo = index;
    while lo > 0 && is_word(chars[lo - 1].2) {
        lo -= 1;
    }
    let mut hi = index;
    while hi + 1 < chars.len() && is_word(chars[hi + 1].2) {
        hi += 1;
    }
    (chars[lo].0, chars[hi].1)
}

/// Puts plain text on the clipboard for another window of this process (the
/// settings page uses it for "copy version info").
pub(crate) fn copy_text(hwnd: HWND, text: &str) {
    copy_to_clipboard(hwnd, text);
}

/// Copies BGRA pixels (optionally cropped) to the clipboard as PNG and DIB.
/// `transparent` means `bgra` carries premultiplied alpha; opaque sources
/// ignore their stored alpha byte and force full opacity.
pub(crate) fn copy_image_to_clipboard(
    hwnd: HWND,
    bgra: &[u8],
    width: i32,
    height: i32,
    transparent: bool,
    crop: Option<(i32, i32, i32, i32)>,
) {
    if width <= 0 || height <= 0 || bgra.len() < width as usize * height as usize * 4 {
        return;
    }
    let (x0, y0, x1, y1) = crop
        .map(|(x0, y0, x1, y1)| {
            (
                x0.clamp(0, width),
                y0.clamp(0, height),
                x1.clamp(0, width),
                y1.clamp(0, height),
            )
        })
        .unwrap_or((0, 0, width, height));
    let (cw, ch) = (x1 - x0, y1 - y0);
    if cw <= 0 || ch <= 0 || (cw as u64) * (ch as u64) > 100_000_000 {
        return;
    }

    let mut rgba = Vec::with_capacity(cw as usize * ch as usize * 4);
    for y in y0..y1 {
        for x in x0..x1 {
            let index = ((y as usize * width as usize) + x as usize) * 4;
            let b = u32::from(bgra[index]);
            let g = u32::from(bgra[index + 1]);
            let r = u32::from(bgra[index + 2]);
            let a = if transparent {
                u32::from(bgra[index + 3])
            } else {
                255
            };
            let (r, g, b) = if transparent && a > 0 && a < 255 {
                (
                    (r * 255 / a).min(255) as u8,
                    (g * 255 / a).min(255) as u8,
                    (b * 255 / a).min(255) as u8,
                )
            } else {
                (r as u8, g as u8, b as u8)
            };
            rgba.extend_from_slice(&[r, g, b, a as u8]);
        }
    }

    // Uncompressed 24-bit DIB on a white background for apps that only know
    // CF_DIB; PNG carries the original alpha for apps that understand it.
    let stride = ((cw * 3 + 3) / 4) * 4;
    let mut dib = Vec::with_capacity(40 + stride as usize * ch as usize);
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&cw.to_le_bytes());
    dib.extend_from_slice(&ch.to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&24u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&(stride * ch).to_le_bytes());
    dib.extend_from_slice(&[0u8; 16]);
    for row in (0..ch).rev() {
        for x in 0..cw {
            let index = ((row * cw + x) * 4) as usize;
            let a = u32::from(rgba[index + 3]);
            let blend =
                |channel: u8| -> u8 { ((u32::from(channel) * a + 255 * (255 - a)) / 255) as u8 };
            dib.push(blend(rgba[index + 2]));
            dib.push(blend(rgba[index + 1]));
            dib.push(blend(rgba[index]));
        }
        dib.resize(dib.len() + (stride - cw * 3) as usize, 0);
    }

    let mut png = Vec::new();
    let png_encoded = image::RgbaImage::from_raw(cw as u32, ch as u32, rgba)
        .map(|image| {
            image::DynamicImage::ImageRgba8(image)
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .is_ok()
        })
        .unwrap_or(false);

    pub(crate) unsafe fn put_clipboard_format(format: u32, bytes: &[u8]) {
        if format == 0 || bytes.is_empty() {
            return;
        }
        if let Ok(handle) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) {
            if !handle.0.is_null() {
                let ptr = GlobalLock(handle);
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
                    let _ = GlobalUnlock(handle);
                }
                if SetClipboardData(format, Some(HANDLE(handle.0))).is_err() {
                    let _ = GlobalFree(Some(handle));
                }
            }
        }
    }

    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        put_clipboard_format(CF_DIB.0 as u32, &dib);
        if png_encoded {
            let format = RegisterClipboardFormatW(w!("PNG"));
            put_clipboard_format(format, &png);
        }
        let _ = CloseClipboard();
    }
}

/// Puts `text` on the clipboard as CF_UNICODETEXT.
pub(crate) fn copy_to_clipboard(hwnd: HWND, text: &str) {
    if text.is_empty() {
        return;
    }

    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return;
        }
        let _ = EmptyClipboard();

        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = units.len() * size_of::<u16>();
        if let Ok(handle) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
            if !handle.0.is_null() {
                let ptr = GlobalLock(handle);
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(units.as_ptr(), ptr as *mut u16, units.len());
                    let _ = GlobalUnlock(handle);
                }

                if SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(handle.0))).is_err() {
                    // The clipboard refused it, so the block is still ours.
                    let _ = GlobalFree(Some(handle));
                }
            }
        }

        let _ = CloseClipboard();
    }
}
