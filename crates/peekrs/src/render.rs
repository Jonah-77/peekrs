//! Built-in renderers: what peekrs can show without any plugin installed.
//!
//! Everything a plugin offers is tried first; this module is the floor, and it
//! only covers the two things that are unreasonable to require a plugin for -
//! pictures and plain text.

use std::io::Read;
use std::path::{Path, PathBuf};

/// What the window is going to show.
pub enum Rendered {
    /// Tightly packed BGRA8, top-down.
    Image {
        bgra: Vec<u8>,
        width: i32,
        height: i32,
    },
    /// Plain text; the window puts it in a read-only edit control.
    Text(String),
    /// A folder listing: the window lays it out as a card, not as text.
    Folder {
        /// Up to `MAX_FOLDER_ENTRIES` names, with a flag for directories.
        entries: Vec<(String, bool)>,
        total: usize,
    },
    /// A ZIP archive listing: the window lays it out as a card with folders
    /// that can be entered and files that unpack for preview on click.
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
    },
    /// A child window a plugin created inside the host's content container.
    /// The window stays on screen until the preview closes or is replaced.
    Hwnd { hwnd: isize },
    /// A system Office preview handler hosted inside the content container.
    /// `host` identifies the hosting thread's message window.
    OfficeHost { host: isize },
    /// A short explanation instead of a preview.
    Message(String),
}

/// How many names a folder card shows before folding the rest into a count.
const MAX_FOLDER_ENTRIES: usize = 40;

const MAX_TEXT_BYTES: u64 = 2 * 1024 * 1024;
/// Preview budget for a decoded picture, in pixels. The window keeps a tight
/// BGRA copy (4 bytes per pixel), so 40 MP caps the on-screen bitmap around
/// 160 MB; a phone photo is typically 12-24 MP and still fits comfortably.
pub const MAX_IMAGE_PIXELS: u64 = 40 * 1024 * 1024;
/// Ceiling for all allocations a decoder may make while unpacking one file
/// (output buffer plus codec scratch space such as PNG row buffers).
const MAX_IMAGE_DECODE_BYTES: u64 = 256 * 1024 * 1024;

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
    if let Some(rendered) = try_folder(path) {
        return Some(rendered);
    }
    if let Some(rendered) = crate::pdf::preview(path, 0) {
        return Some(rendered);
    }
    if let Some(rendered) = crate::office::preview(path, 0, host, generation) {
        return Some(rendered);
    }
    if let Some(rendered) = try_archive(path) {
        return Some(rendered);
    }
    if let Some(rendered) = try_image(path) {
        return Some(rendered);
    }
    try_text(path)
}

/// A folder has no contents to decode, but "nothing here" is a worse answer than
/// saying what it is.
fn try_folder(path: &Path) -> Option<Rendered> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_dir() {
        return None;
    }

    let mut all: Vec<(String, bool)> = std::fs::read_dir(path)
        .ok()?
        .flatten()
        .map(|entry| {
            let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
            (entry.file_name().to_string_lossy().into_owned(), is_dir)
        })
        .collect();

    all.sort_by(|(left, left_dir), (right, right_dir)| {
        right_dir
            .cmp(left_dir)
            .then_with(|| crate::sort::natural_cmp(left, right))
    });

    let total = all.len();
    all.truncate(MAX_FOLDER_ENTRIES);

    Some(Rendered::Folder {
        entries: all,
        total,
    })
}

/// ZIP archives get a folder-like listing; other compression formats are not
/// claimed here.
fn try_archive(path: &Path) -> Option<Rendered> {
    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())?;
    if extension != "zip" {
        return None;
    }
    match crate::archive::list(path, &[]) {
        Ok(listing) => Some(Rendered::Archive {
            entries: listing.entries,
            total: listing.total,
            bytes: listing.bytes,
        }),
        Err(message) => {
            crate::log::write(&format!("压缩包预览失败：{}：{message}", path.display()));
            Some(Rendered::Message(message))
        }
    }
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

    let mut bgra = rgba.into_raw();
    for pixel in bgra.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }

    crate::log::write(&format!(
        "图片预览：{width}x{height}，位图约 {} MB",
        bgra.len() / (1024 * 1024)
    ));

    Some(Rendered::Image {
        bgra,
        width: width as i32,
        height: height as i32,
    })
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
    String::from_utf8_lossy(rest).into_owned()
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
    fn text_is_not_binary() {
        assert!(!looks_binary("款号,数量\n17618,120\n".as_bytes()));
        assert!(!looks_binary("# 标题\n\n- 列表项\n".as_bytes()));
        assert!(!looks_binary(b"{\"name\":\"peekrs\"}"));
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
