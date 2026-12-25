//! Built-in renderers: what peekrs can show without any plugin installed.
//!
//! Everything a plugin offers is tried first; this module is the floor, and it
//! only covers the two things that are unreasonable to require a plugin for -
//! pictures and plain text.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// One item in the folder thumbnail grid.
#[derive(Clone)]
pub struct FolderEntry {
    pub name: String,
    pub is_dir: bool,
}

/// What the window is going to show.
pub enum Rendered {
    /// Tightly packed BGRA8, top-down.
    Image {
        bgra: Vec<u8>,
        width: i32,
        height: i32,
        /// Short EXIF/camera summary shown under the title, when available.
        detail: Option<String>,
    },
    /// Plain text; the window puts it in a read-only edit control.
    Text(String),
    /// A folder listing: the window lays it out as a card, not as text.
    Folder {
        /// Up to `MAX_FOLDER_ENTRIES` top-level entries, folders first.
        entries: Vec<FolderEntry>,
        /// Total number of top-level entries (including ones beyond the cap).
        total: usize,
        /// Recursive counts and size inside this folder, like QuickLook's
        /// folder viewer status bar. `stats_complete` is false when a huge
        /// tree hit the scan budget.
        folders: usize,
        files: usize,
        bytes: u64,
        stats_complete: bool,
    },
    /// A ZIP / RAR / 7z / TAR archive listing: the window lays it out as a card
    /// with folders that can be entered and files that unpack for preview on click.
    Archive {
        entries: Vec<(String, bool, u64)>,
        total: usize,
        bytes: u64,
    },
    /// Rendered PDF page; the window treats it like a picture that can turn
    /// pages with PageUp/PageDown.
    Pdf {
        bgra: Vec<u8>,
        width: i32,
        height: i32,
        /// Zero based index of the page that was rendered.
        page: usize,
        pages: usize,
        /// The PDF file the page came from: the original `.pdf`, or the cached
        /// conversion result for an Office document. Turning pages reads this.
        source: PathBuf,
        /// Text layer of the rendered page, in bitmap pixel coordinates.
        text: crate::pdf::PdfPageText,
        /// Embedded image objects with their drawn boxes, in paint order.
        images: Vec<crate::pdf::PdfPageImage>,
        /// Rendered pixel size of every page in the document.
        sizes: Vec<(i32, i32)>,
    },
    /// A child window a plugin created inside the host's content container.
    /// The window stays on screen until the preview closes or is replaced.
    Hwnd { hwnd: isize },
    /// A system Office preview handler hosted inside the content container.
    /// `host` identifies the hosting thread's message window.
    OfficeHost { host: isize },
    /// A `.peekrs` plugin package card: details plus an install action.
    PluginPackage(crate::plugin_package::PackageSummary),
    /// A short explanation instead of a preview.
    Message(String),
}

/// How many top-level names a folder card lists; the rest only live in the
/// total count. Large directories stay scrollable without turning preview into
/// a whole-disk scan.
const MAX_FOLDER_ENTRIES: usize = 1000;
/// Recursive folder statistics are bounded so a network drive or Windows
/// directory cannot stall preview navigation.
const FOLDER_SCAN_MAX_ENTRIES: usize = 20_000;
const FOLDER_SCAN_BUDGET: Duration = Duration::from_millis(450);

const MAX_TEXT_BYTES: u64 = 2 * 1024 * 1024;
/// Preview budget for a decoded picture, in pixels. The window keeps a tight
/// BGRA copy (4 bytes per pixel), so 40 MP caps the on-screen bitmap around
/// 160 MB; a phone photo is typically 12-24 MP and still fits comfortably.
pub const MAX_IMAGE_PIXELS: u64 = 40 * 1024 * 1024;
/// Ceiling for all allocations a decoder may make while unpacking one file
/// (output buffer plus codec scratch space such as PNG row buffers).
const MAX_IMAGE_DECODE_BYTES: u64 = 256 * 1024 * 1024;
/// Largest PSD handed to the parser; the file and its flattened RGBA copy are
/// held in memory together.
const MAX_PSD_BYTES: u64 = 256 * 1024 * 1024;

/// Whether a picture of this size fits the preview memory budget. Shared with
/// the plugin host so a plugin cannot hand back a bigger bitmap either.
pub fn image_fits_budget(width: u64, height: u64) -> bool {
    width
        .checked_mul(height)
        .is_some_and(|pixels| pixels <= MAX_IMAGE_PIXELS)
}

/// Where a hosted preview handler may draw: the content container and the
/// size it currently has.
#[derive(Clone, Copy)]
pub struct HostTarget {
    pub container: isize,
    pub width: i32,
    pub height: i32,
}

/// Tries folders, then PDFs, then Office documents, then pictures, then text;
/// `None` means "nothing to show".
pub fn builtin(path: &Path, host: Option<HostTarget>, generation: u64) -> Option<Rendered> {
    if let Some(rendered) = try_folder(path, generation) {
        return Some(rendered);
    }
    if crate::plugin_package::is_package(path) {
        return Some(match crate::plugin_package::inspect(path) {
            Ok(summary) => Rendered::PluginPackage(summary),
            Err(message) => Rendered::Message(format!("插件包无法安装：{message}")),
        });
    }
    if let Some(rendered) = crate::pdf::preview(path, 0) {
        return Some(rendered);
    }
    if let Some(rendered) = crate::office::preview(path, 0, host, generation) {
        return Some(rendered);
    }
    if let Some(text) = crate::mail::preview(path) {
        return Some(Rendered::Text(text));
    }
    if let Some(rendered) = crate::rtf::preview(path) {
        return Some(rendered);
    }
    if let Some(rendered) = crate::subtitle::preview(path) {
        return Some(rendered);
    }
    if let Some(rendered) = try_archive(path) {
        return Some(rendered);
    }
    if let Some(rendered) = crate::metafile::preview(path) {
        return Some(rendered);
    }
    if let Some(rendered) = try_psd(path) {
        return Some(rendered);
    }
    if let Some(rendered) = try_image(path) {
        return Some(rendered);
    }
    if let Some(rendered) = try_wic(path) {
        return Some(rendered);
    }
    try_text(path)
}

/// A folder has no contents to decode, but "nothing here" is a worse answer than
/// saying what it is.
fn try_folder(path: &Path, generation: u64) -> Option<Rendered> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_dir() {
        return None;
    }

    let mut all: Vec<FolderEntry> = Vec::new();
    let mut subfolders: Vec<PathBuf> = Vec::new();
    let mut folders = 0usize;
    let mut files = 0usize;
    let mut bytes = 0u64;

    for entry in std::fs::read_dir(path).ok()?.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let is_dir = kind.is_dir();
        let name = entry.file_name().to_string_lossy().into_owned();

        if is_dir {
            folders += 1;
            subfolders.push(entry.path());
        } else if kind.is_file() {
            files += 1;
            if let Ok(meta) = entry.metadata() {
                bytes = bytes.saturating_add(meta.len());
            }
        }
        all.push(FolderEntry { name, is_dir });
    }

    all.sort_by(|left, right| {
        right
            .is_dir
            .cmp(&left.is_dir)
            .then_with(|| crate::sort::natural_cmp(&left.name, &right.name))
    });

    let total = all.len();
    all.truncate(MAX_FOLDER_ENTRIES);

    let (stats_complete, folders, files, bytes) =
        scan_folder_stats(subfolders, folders, files, bytes, generation);

    Some(Rendered::Folder {
        entries: all,
        total,
        folders,
        files,
        bytes,
        stats_complete,
    })
}

/// Adds nested files and folders to the top-level counts QuickLook shows in
/// its footer. Bounded by entry count, elapsed time, and preview cancellation.
fn scan_folder_stats(
    mut stack: Vec<PathBuf>,
    mut folders: usize,
    mut files: usize,
    mut bytes: u64,
    generation: u64,
) -> (bool, usize, usize, u64) {
    let started = Instant::now();
    let mut visited = 0usize;
    let mut complete = true;

    'walk: while let Some(directory) = stack.pop() {
        if !crate::window::is_current(generation) || started.elapsed() > FOLDER_SCAN_BUDGET {
            complete = false;
            break;
        }
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > FOLDER_SCAN_MAX_ENTRIES || started.elapsed() > FOLDER_SCAN_BUDGET {
                complete = false;
                break 'walk;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                folders += 1;
                stack.push(entry.path());
            } else if kind.is_file() {
                files += 1;
                if let Ok(meta) = entry.metadata() {
                    bytes = bytes.saturating_add(meta.len());
                }
            }
        }
    }

    (complete, folders, files, bytes)
}

/// ZIP, RAR, 7z and TAR archives get a folder-like listing; anything else is
/// not claimed here.
fn try_archive(path: &Path) -> Option<Rendered> {
    let format = crate::archive::format_for(path)?;
    match crate::archive::list(path, &[]) {
        Ok(listing) => Some(Rendered::Archive {
            entries: listing.entries,
            total: listing.total,
            bytes: listing.bytes,
        }),
        Err(message) => {
            crate::log::write(&format!(
                "{} 压缩包预览失败：{}：{message}",
                format.label(),
                path.display()
            ));
            Some(Rendered::Message(message))
        }
    }
}

fn is_psd(path: &Path) -> bool {
    path.extension()
        .map(|extension| extension.eq_ignore_ascii_case("psd"))
        .unwrap_or(false)
}

fn rgba_to_bgra(mut rgba: Vec<u8>) -> Vec<u8> {
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    rgba
}

/// PSD files are previewed from Photoshop's embedded flattened composite, so
/// the preview matches what the file shows in a thumbnail. Layer visibility
/// and blend modes are not re-evaluated.
fn try_psd(path: &Path) -> Option<Rendered> {
    if !is_psd(path) {
        return None;
    }
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    if metadata.len() > MAX_PSD_BYTES {
        return Some(Rendered::Message(format!(
            "PSD 文件太大（{:.0} MB），超过 {} MB 的预览上限。",
            metadata.len() as f64 / (1024.0 * 1024.0),
            MAX_PSD_BYTES / (1024 * 1024)
        )));
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            return Some(Rendered::Message(format!("无法读取 PSD 文件：{error}")));
        }
    };
    let psd = match psd::Psd::from_bytes(&bytes) {
        Ok(psd) => psd,
        Err(error) => {
            return Some(Rendered::Message(format!("PSD 解析失败：{error}")));
        }
    };
    let width = psd.width();
    let height = psd.height();
    if !image_fits_budget(u64::from(width), u64::from(height)) {
        let megapixels = f64::from(width) * f64::from(height) / (1024.0 * 1024.0);
        let limit = MAX_IMAGE_PIXELS as f64 / (1024.0 * 1024.0);
        return Some(Rendered::Message(format!(
            "PSD 太大（{width} × {height}，约 {megapixels:.1} 百万像素），超过了 {limit:.0} 百万像素的预览内存预算。"
        )));
    }
    let rgba = psd.rgba();
    if rgba.len() != width as usize * height as usize * 4 {
        return Some(Rendered::Message("PSD 的合成图像数据不完整。".to_string()));
    }
    let bgra = rgba_to_bgra(rgba);
    crate::log::write(&format!(
        "PSD 预览：{width}x{height}，位图约 {} MB",
        bgra.len() / (1024 * 1024)
    ));
    Some(Rendered::Image {
        bgra,
        width: width as i32,
        height: height as i32,
        detail: None,
    })
}

fn try_image(path: &Path) -> Option<Rendered> {
    let reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let (width, height) = reader.into_dimensions().ok()?;

    if !image_fits_budget(u64::from(width), u64::from(height)) {
        let megapixels = f64::from(width) * f64::from(height) / (1024.0 * 1024.0);
        let limit = MAX_IMAGE_PIXELS as f64 / (1024.0 * 1024.0);
        return Some(Rendered::Message(format!(
            "图片太大（{width} × {height}，约 {megapixels:.1} 百万像素），超过了 {limit:.0} 百万像素的预览内存预算。"
        )));
    }

    let mut reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(65_535);
    limits.max_image_height = Some(65_535);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_BYTES);
    reader.limits(limits);
    let decoded = match reader.decode() {
        Ok(decoded) => decoded,
        Err(error) => {
            return Some(Rendered::Message(format!(
                "图片解码失败或超出了内存预算：{error}"
            )));
        }
    };
    // `into_rgba8` moves the buffer when the decoder already produced RGBA,
    // avoiding a full second copy of a large photo.
    let rgba = decoded.into_rgba8();
    let (width, height) = rgba.dimensions();

    let bgra = rgba_to_bgra(rgba.into_raw());

    crate::log::write(&format!(
        "图片预览：{width}x{height}，位图约 {} MB",
        bgra.len() / (1024 * 1024)
    ));

    let detail = has_exif_extension(path)
        .then(|| crate::exif::summary(path))
        .flatten();
    Some(Rendered::Image {
        bgra,
        width: width as i32,
        height: height as i32,
        detail,
    })
}

fn try_wic(path: &Path) -> Option<Rendered> {
    if !crate::wic::is_wic_extension(path) {
        return None;
    }
    match crate::wic::decode(path) {
        Ok((bgra, width, height)) => Some(Rendered::Image {
            bgra,
            width,
            height,
            detail: crate::exif::summary(path),
        }),
        Err(message) => Some(Rendered::Message(format!(
            "无法预览这个图片：{message}\n\nHEIC/HEIF、AVIF 和相机 RAW 使用 Windows 自带的图像扩展解码。如果提示没有可用的解码器，请安装对应的 Microsoft 图像扩展（例如“HEIF 图像扩展”或“Raw Image Extension”）。"
        ))),
    }
}

fn has_exif_extension(path: &Path) -> bool {
    path.extension()
        .map(|extension| {
            let lower = extension.to_string_lossy().to_ascii_lowercase();
            matches!(lower.as_str(), "jpg" | "jpeg" | "tif" | "tiff")
        })
        .unwrap_or(false)
}

fn try_text(path: &Path) -> Option<Rendered> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }

    let mut file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::with_capacity(MAX_TEXT_BYTES.min(metadata.len()) as usize);
    file.by_ref()
        .take(MAX_TEXT_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;

    if bytes.is_empty() {
        return Some(Rendered::Text(String::new()));
    }

    // Two cheap tests separate text from everything else: UTF-16 is the one
    // format that legitimately carries NUL bytes, and a high share of control
    // characters means this is a binary container that happened to hold no NUL
    // in its first block (zip and mp4 both do that).
    if !looks_like_utf16(&bytes) && looks_binary(&bytes) {
        return None;
    }

    let truncated = bytes.len() as u64 > MAX_TEXT_BYTES;
    if truncated {
        bytes.truncate(MAX_TEXT_BYTES as usize);
    }

    let mut body = decode(&bytes);
    if truncated {
        body.push_str("\n\n…（文件较大，只显示前 2 MB）");
    }

    Some(Rendered::Text(body))
}

fn looks_like_utf16(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF])
}

/// True when the bytes are clearly not text: any NUL at all, or more than 3%
/// control characters other than tab/CR/LF.
fn looks_binary(bytes: &[u8]) -> bool {
    if bytes.contains(&0) {
        return true;
    }

    let sample = &bytes[..bytes.len().min(8192)];
    let controls = sample
        .iter()
        .filter(|byte| **byte < 0x09 || (**byte > 0x0D && **byte < 0x20))
        .count();

    controls * 100 / sample.len().max(1) > 3
}

pub(crate) fn decode_text(bytes: &[u8]) -> String {
    decode(bytes)
}

fn decode(bytes: &[u8]) -> String {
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
    if let Ok(text) = std::str::from_utf8(rest) {
        return text.to_owned();
    }
    // Chinese Windows editors still save plenty of plain text and CSV as the
    // system ANSI code page (GBK). GB18030 is its superset, and refusing
    // invalid sequences keeps arbitrary non-UTF-8 data from turning into
    // plausible-looking mojibake when it was really just an unknown binary.
    decode_gb18030(rest).unwrap_or_else(|| String::from_utf8_lossy(rest).into_owned())
}

fn decode_gb18030(bytes: &[u8]) -> Option<String> {
    use windows::Win32::Globalization::{MultiByteToWideChar, MB_ERR_INVALID_CHARS};

    const CP_GB18030: u32 = 54936;

    if bytes.is_empty() {
        return Some(String::new());
    }
    let needed = unsafe { MultiByteToWideChar(CP_GB18030, MB_ERR_INVALID_CHARS, bytes, None) };
    if needed <= 0 {
        return None;
    }
    let mut wide = vec![0u16; needed as usize];
    let written =
        unsafe { MultiByteToWideChar(CP_GB18030, MB_ERR_INVALID_CHARS, bytes, Some(&mut wide)) };
    if written <= 0 {
        return None;
    }
    wide.truncate(written as usize);
    Some(String::from_utf16_lossy(&wide))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf8_bom() {
        let body = decode(&[0xEF, 0xBB, 0xBF, b'a', b'b']);
        assert_eq!(body, "ab");
    }

    #[test]
    fn decodes_utf16le() {
        let body = decode(&[0xFF, 0xFE, 0x60, 0x4F, 0x7D, 0x59]);
        assert_eq!(body, "你好");
    }

    #[test]
    fn decodes_gbk_without_bom() {
        // "你好" in GBK / GB18030.
        let body = decode(&[0xC4, 0xE3, 0xBA, 0xC3]);
        assert_eq!(body, "你好");
    }

    #[test]
    fn keeps_valid_utf8_chinese() {
        let body = decode("你好".as_bytes());
        assert_eq!(body, "你好");
    }

    #[test]
    fn falls_back_lossily_for_invalid_bytes() {
        let body = decode(&[0xFF, 0xFF, 0xFF]);
        assert!(body.contains('\u{FFFD}'));
    }

    #[test]
    fn text_is_not_binary() {
        assert!(!looks_binary("款号,数量\n17618,120\n".as_bytes()));
        assert!(!looks_binary("# 标题\n\n- 列表项\n".as_bytes()));
        assert!(!looks_binary(b"{\"name\":\"peekrs\"}"));
    }

    #[test]
    fn previews_psd_embedded_composite() {
        // Smallest valid 1x1 RGB PSD: header, three empty sections, raw R/G/B planes.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"8BPS");
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&[0u8; 6]);
        bytes.extend_from_slice(&3u16.to_be_bytes());
        bytes.extend_from_slice(&1u32.to_be_bytes());
        bytes.extend_from_slice(&1u32.to_be_bytes());
        bytes.extend_from_slice(&8u16.to_be_bytes());
        bytes.extend_from_slice(&3u16.to_be_bytes());
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&[10, 20, 30]);

        let path = std::env::temp_dir().join("peekrs-psd-test.psd");
        std::fs::write(&path, &bytes).unwrap();
        let rendered = try_psd(&path);
        let _ = std::fs::remove_file(&path);
        match rendered {
            Some(Rendered::Image {
                bgra,
                width,
                height,
                ..
            }) => {
                assert_eq!((width, height), (1, 1));
                assert_eq!(bgra, vec![30, 20, 10, 255]);
            }
            _ => panic!("PSD should decode to an image"),
        }
    }

    #[test]
    fn image_budget_accepts_phone_photos_and_rejects_giant_pictures() {
        assert!(image_fits_budget(4032, 3024)); // 12 MP phone photo
        assert!(image_fits_budget(8192, 4096)); // 32 MP high-end camera
        assert!(image_fits_budget(4096, 10240)); // exactly 40 MP
        assert!(!image_fits_budget(4097, 10240));
        assert!(!image_fits_budget(20_000, 20_000)); // 400 MP panorama
        assert!(!image_fits_budget(u64::MAX, 2)); // would overflow
    }

    #[test]
    fn containers_are_binary() {
        // A run of low control bytes with no NUL in sight - the shape that used
        // to slip through and get dumped into the text control.
        let bytes: Vec<u8> = (1..=64u8).collect();
        assert!(looks_binary(&bytes));
        assert!(looks_binary(&[0x50, 0x4B, 0x03, 0x04, 0x00, 0x00]));
    }
}
