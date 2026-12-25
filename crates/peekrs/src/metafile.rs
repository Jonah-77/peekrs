//! Built-in preview for Windows metafiles (`.emf` and `.wmf`): replay the
//! vector commands onto a DIB and hand the bitmap to the normal image viewer.
//! No extra runtime is needed; both formats are decoded by gdi32.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC, DeleteEnhMetaFile,
    DeleteMetaFile, DeleteObject, FillRect, GetEnhMetaFileHeader, GetEnhMetaFileW, PlayEnhMetaFile,
    PlayMetaFile, SelectObject, SetMetaFileBitsEx, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
    ENHMETAHEADER, HGDIOBJ,
};

use crate::render::Rendered;

const MAX_METAFILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SIDE: i32 = 4096;

pub fn preview(path: &Path) -> Option<Rendered> {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())?;
    match ext.as_str() {
        "emf" => Some(render_metafile(path, true)),
        "wmf" => Some(render_metafile(path, false)),
        _ => None,
    }
}

fn render_metafile(path: &Path, enhanced: bool) -> Rendered {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata,
        _ => return Rendered::Message("无法读取这个图元文件".into()),
    };
    if metadata.len() > MAX_METAFILE_BYTES {
        return Rendered::Message("图元文件超过 64 MB，跳过预览".into());
    }
    match if enhanced {
        draw_emf(path)
    } else {
        draw_wmf(path)
    } {
        Ok((bgra, width, height)) => Rendered::Image {
            bgra,
            width,
            height,
            detail: None,
        },
        Err(message) => Rendered::Message(message),
    }
}

fn fit_dimensions(raw_w: i32, raw_h: i32) -> (i32, i32) {
    (raw_w.clamp(16, MAX_SIDE), raw_h.clamp(16, MAX_SIDE))
}

unsafe fn new_canvas(
    width: i32,
    height: i32,
) -> Result<
    (
        windows::Win32::Graphics::Gdi::HDC,
        windows::Win32::Graphics::Gdi::HBITMAP,
        *mut c_void,
    ),
    String,
> {
    let screen = CreateCompatibleDC(None);
    if screen.0.is_null() {
        return Err("无法创建图元预览画布".into());
    }
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = -height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = 0;
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bitmap = match CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
        Ok(bitmap) if !bitmap.0.is_null() && !bits.is_null() => bitmap,
        _ => {
            let _ = DeleteDC(screen);
            return Err("无法创建图元预览画布".into());
        }
    };
    Ok((screen, bitmap, bits))
}

unsafe fn finish_canvas(
    screen: windows::Win32::Graphics::Gdi::HDC,
    bitmap: windows::Win32::Graphics::Gdi::HBITMAP,
    old: HGDIOBJ,
    bits: *mut c_void,
    width: i32,
    height: i32,
) -> (Vec<u8>, i32, i32) {
    let len = (width as usize) * (height as usize) * 4;
    let slice = std::slice::from_raw_parts_mut(bits as *mut u8, len);
    for pixel in slice.chunks_exact_mut(4) {
        pixel[3] = 255;
    }
    let mut out = vec![0u8; len];
    out.copy_from_slice(slice);
    let _ = SelectObject(screen, old);
    let _ = DeleteObject(HGDIOBJ(bitmap.0));
    let _ = DeleteDC(screen);
    (out, width, height)
}

unsafe fn paint_background(screen: windows::Win32::Graphics::Gdi::HDC, width: i32, height: i32) {
    let white = CreateSolidBrush(COLORREF(0x00FF_FFFF));
    let full = RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
    };
    let _ = FillRect(screen, &full, white);
    let _ = DeleteObject(HGDIOBJ(white.0));
}

fn draw_emf(path: &Path) -> Result<(Vec<u8>, i32, i32), String> {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let hemf = GetEnhMetaFileW(PCWSTR(wide.as_ptr()));
        if hemf.0.is_null() {
            return Err("无法打开这个 EMF 图元文件：文件可能已损坏".into());
        }
        let mut header = ENHMETAHEADER::default();
        let got = GetEnhMetaFileHeader(
            hemf,
            std::mem::size_of::<ENHMETAHEADER>() as u32,
            Some(&mut header),
        );
        let raw_w = if got > 0 {
            let from_bounds = header.rclBounds.right - header.rclBounds.left;
            let from_frame = if header.szlMillimeters.cx > 0 && header.szlDevice.cx > 0 {
                let per_mm = header.szlDevice.cx as f32 / header.szlMillimeters.cx as f32;
                ((header.rclFrame.right - header.rclFrame.left) as f32 * per_mm / 100.0) as i32
            } else {
                0
            };
            if (1..=MAX_SIDE * 4).contains(&from_bounds) {
                from_bounds
            } else {
                from_frame
            }
        } else {
            0
        };
        let raw_h = if got > 0 {
            let from_bounds = header.rclBounds.bottom - header.rclBounds.top;
            let from_frame = if header.szlMillimeters.cy > 0 && header.szlDevice.cy > 0 {
                let per_mm = header.szlDevice.cy as f32 / header.szlMillimeters.cy as f32;
                ((header.rclFrame.bottom - header.rclFrame.top) as f32 * per_mm / 100.0) as i32
            } else {
                0
            };
            if (1..=MAX_SIDE * 4).contains(&from_bounds) {
                from_bounds
            } else {
                from_frame
            }
        } else {
            0
        };
        let (width, height) = if raw_w > 0 && raw_h > 0 {
            // Keep aspect ratio when clamping oversized bounds.
            let scale = (MAX_SIDE as f32 / raw_w as f32)
                .min(MAX_SIDE as f32 / raw_h as f32)
                .min(1.0);
            (
                ((raw_w as f32 * scale) as i32).clamp(16, MAX_SIDE),
                ((raw_h as f32 * scale) as i32).clamp(16, MAX_SIDE),
            )
        } else {
            (800, 600)
        };
        let (screen, bitmap, bits) = match new_canvas(width, height) {
            Ok(canvas) => canvas,
            Err(error) => {
                let _ = DeleteEnhMetaFile(Some(hemf));
                return Err(error);
            }
        };
        let old = SelectObject(screen, HGDIOBJ(bitmap.0));
        paint_background(screen, width, height);
        let target = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        let played = PlayEnhMetaFile(screen, hemf, &target).as_bool();
        let out = finish_canvas(screen, bitmap, old, bits, width, height);
        let _ = DeleteEnhMetaFile(Some(hemf));
        if !played {
            return Err("EMF 图元文件播放失败：文件可能不完整".into());
        }
        Ok(out)
    }
}

fn draw_wmf(path: &Path) -> Result<(Vec<u8>, i32, i32), String> {
    let mut bytes = std::fs::read(path).map_err(|error| format!("无法读取 WMF 文件：{error}"))?;
    let mut raw_w = 0i32;
    let mut raw_h = 0i32;
    let mut bbox_twips: Option<(i32, i32)> = None;
    // Aldus placeable header: 22 bytes, key 0x9AC6CDD7, bounding box in twips.
    if bytes.len() >= 22 && u32::from_le_bytes(bytes[0..4].try_into().unwrap()) == 0x9AC6_CDD7 {
        let left = i16::from_le_bytes(bytes[6..8].try_into().unwrap()) as i32;
        let top = i16::from_le_bytes(bytes[8..10].try_into().unwrap()) as i32;
        let right = i16::from_le_bytes(bytes[10..12].try_into().unwrap()) as i32;
        let bottom = i16::from_le_bytes(bytes[12..14].try_into().unwrap()) as i32;
        if right > left && bottom > top {
            bbox_twips = Some((right - left, bottom - top));
            // Twips (1440 per inch) -> 96 DPI pixels.
            raw_w = (right - left) * 96 / 1440;
            raw_h = (bottom - top) * 96 / 1440;
        }
        bytes.drain(0..22);
    }
    if bytes.len() < 18 {
        return Err("WMF 图元文件不完整".into());
    }
    let (width, height) = if raw_w > 0 && raw_h > 0 {
        let scale = (MAX_SIDE as f32 / raw_w as f32)
            .min(MAX_SIDE as f32 / raw_h as f32)
            .min(1.0);
        fit_dimensions((raw_w as f32 * scale) as i32, (raw_h as f32 * scale) as i32)
    } else {
        (800, 600)
    };
    unsafe {
        let hmf = SetMetaFileBitsEx(&bytes);
        if hmf.0.is_null() {
            return Err("无法打开这个 WMF 图元文件：文件可能已损坏".into());
        }
        let (screen, bitmap, bits) = match new_canvas(width, height) {
            Ok(canvas) => canvas,
            Err(error) => {
                let _ = DeleteMetaFile(hmf);
                return Err(error);
            }
        };
        let old = SelectObject(screen, HGDIOBJ(bitmap.0));
        paint_background(screen, width, height);
        // A placeable header tells us the source rectangle in twips: map that
        // rectangle onto the bitmap so wide/tall drawings letterbox instead of
        // clipping. Non-placeable WMFs keep their own recorded extents.
        if let Some((tw, th)) = bbox_twips {
            let _ = windows::Win32::Graphics::Gdi::SetMapMode(
                screen,
                windows::Win32::Graphics::Gdi::MM_ANISOTROPIC,
            );
            let _ =
                windows::Win32::Graphics::Gdi::SetWindowExtEx(screen, tw.max(1), th.max(1), None);
            let _ = windows::Win32::Graphics::Gdi::SetViewportExtEx(
                screen,
                width.max(1),
                height.max(1),
                None,
            );
        }
        let played = PlayMetaFile(screen, hmf).as_bool();
        let out = finish_canvas(screen, bitmap, old, bits, width, height);
        let _ = DeleteMetaFile(hmf);
        if !played {
            return Err("WMF 图元文件播放失败：文件可能不完整".into());
        }
        Ok(out)
    }
}
