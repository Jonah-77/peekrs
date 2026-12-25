//! Decodes image formats that Windows' built-in WIC codecs understand but the
//! `image` crate does not: HEIC/HEIF, AVIF and camera RAW (when the matching
//! Microsoft codec extension is installed).

use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeHighQualityCubic,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};

/// Extensions attempted through WIC after the `image` crate declines them.
pub const WIC_EXTENSIONS: [&str; 13] = [
    "heic", "heif", "avif", "jxl", "cr2", "cr3", "nef", "arw", "dng", "raf", "rw2", "orf", "pef",
];

pub fn is_wic_extension(path: &Path) -> bool {
    path.extension()
        .map(|extension| {
            let lower = extension.to_string_lossy().to_ascii_lowercase();
            WIC_EXTENSIONS.contains(&lower.as_str())
        })
        .unwrap_or(false)
}

/// Returns tightly packed BGRA pixels, top-down, plus the decoded dimensions.
pub fn decode(path: &Path) -> Result<(Vec<u8>, i32, i32), String> {
    let com_initialised = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    let result = decode_inner(path);
    if com_initialised {
        unsafe { CoUninitialize() };
    }
    result
}

fn decode_inner(path: &Path) -> Result<(Vec<u8>, i32, i32), String> {
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(|error| format!("初始化 Windows 图像组件失败：{error}"))?;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let decoder = unsafe {
        factory.CreateDecoderFromFilename(
            PCWSTR(wide.as_ptr()),
            None,
            windows::Win32::Foundation::GENERIC_READ,
            WICDecodeMetadataCacheOnLoad,
        )
    }
    .map_err(|error| format!("系统没有可用的解码器（{error}）"))?;

    let frame = unsafe { decoder.GetFrame(0) }.map_err(|error| format!("读取首帧失败：{error}"))?;
    let mut width = 0u32;
    let mut height = 0u32;
    unsafe { frame.GetSize(&mut width, &mut height) }
        .map_err(|error| format!("读取图片尺寸失败：{error}"))?;
    if width == 0 || height == 0 {
        return Err("图片尺寸无效".to_string());
    }
    if !crate::render::image_fits_budget(u64::from(width), u64::from(height)) {
        return Err(format!(
            "图片太大（{width} × {height}），超过了 {} 百万像素的预览内存预算",
            crate::render::MAX_IMAGE_PIXELS / (1024 * 1024)
        ));
    }

    let converter = unsafe { factory.CreateFormatConverter() }
        .map_err(|error| format!("创建像素转换器失败：{error}"))?;
    unsafe {
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|error| format!("转换像素格式失败：{error}"))?;
        // Keep the high quality mode referenced so the options stay explicit
        // even when a codec performs an internal resize.
        let _ = WICBitmapInterpolationModeHighQualityCubic;
    }

    let stride = width
        .checked_mul(4)
        .ok_or_else(|| "图片宽度过大".to_string())?;
    let length = (stride as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| "图片过大".to_string())?;
    let mut buffer = vec![0u8; length];
    unsafe { converter.CopyPixels(std::ptr::null(), stride, &mut buffer) }
        .map_err(|error| format!("解码像素失败：{error}"))?;

    Ok((buffer, width as i32, height as i32))
}

trait EncodeWide {
    fn encode_wide(&self) -> std::os::windows::ffi::EncodeWide<'_>;
}

impl EncodeWide for std::ffi::OsStr {
    fn encode_wide(&self) -> std::os::windows::ffi::EncodeWide<'_> {
        std::os::windows::ffi::OsStrExt::encode_wide(self)
    }
}
