//! Archive previews: ZIP, RAR, 7z and TAR (plain, gzip and bzip2).
//!
//! Every supported archive is previewed like a folder: the entries of the
//! current directory are listed (folders first, then files with their unpacked
//! sizes) and the user can walk into sub folders. Clicking a file unpacks just
//! that entry into a small cache under `%LOCALAPPDATA%\peekrs\cache\archive` so
//! the normal renderers can show it; the archive stays on the navigation trail.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bzip2::read::BzDecoder;
use flate2::read::GzDecoder;
use sevenz_rust2::{ArchiveReader, Password};
use unrar_ng::Archive as RarArchive;
use zip::ZipArchive;

use crate::sort::natural_cmp;

/// How many immediate entries one directory listing keeps. The window clips
/// whatever does not fit anyway; the header still reports the real count.
const MAX_LISTED: usize = 60;
/// Entries larger than this are not extracted for preview (zip bombs, huge
/// media). The listing itself still shows their size.
const MAX_EXTRACT_BYTES: u64 = 64 * 1024 * 1024;
/// The extraction cache is trimmed back to these limits.
const CACHE_MAX_FILES: usize = 300;
const CACHE_MAX_BYTES: u64 = 300 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    Rar,
    SevenZ,
    Tar,
    TarGz,
    TarBz2,
}

impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Format::Zip => "ZIP",
            Format::Rar => "RAR",
            Format::SevenZ => "7Z",
            Format::Tar => "TAR",
            Format::TarGz => "TAR.GZ",
            Format::TarBz2 => "TAR.BZ2",
        }
    }
}

/// Detects the archive type from the file name. Compound tar extensions are
/// checked before the plain extension so `.tar.gz` is not treated as `.gz`.
pub fn format_for(path: &Path) -> Option<Format> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())?;
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        return Some(Format::TarGz);
    }
    if name.ends_with(".tar.bz2") || name.ends_with(".tbz2") || name.ends_with(".tbz") {
        return Some(Format::TarBz2);
    }
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())?;
    match extension.as_str() {
        "zip" | "cbz" => Some(Format::Zip),
        "rar" | "cbr" => Some(Format::Rar),
        "7z" => Some(Format::SevenZ),
        "tar" => Some(Format::Tar),
        _ => None,
    }
}

/// One directory inside an archive.
pub struct Listing {
    /// `(name, is_dir, unpacked_size)` for the current directory only.
    pub entries: Vec<(String, bool, u64)>,
    /// Real number of immediate items, even when `entries` was capped.
    pub total: usize,
    /// Sum of the unpacked sizes of the files in this directory.
    pub bytes: u64,
}

/// Normalizes separators, leading `./` and `/` so all formats share the same
/// directory logic. Archive names are untrusted display strings, never paths
/// we write to directly.
fn normalized(name: &str) -> String {
    let replaced = name.replace('\\', "/");
    let mut text = replaced.as_str();
    while let Some(rest) = text.strip_prefix("./") {
        text = rest;
    }
    text.trim_start_matches('/').to_string()
}

/// Shared tree builder: takes flat `(name, is_dir, size)` entries from any
/// archive backend and returns the immediate children of `parts`.
fn collect(entries: impl IntoIterator<Item = (String, bool, u64)>, parts: &[String]) -> Listing {
    let mut prefix = parts.join("/");
    if !prefix.is_empty() {
        prefix.push('/');
    }

    let mut dirs: BTreeSet<String> = BTreeSet::new();
    let mut files: Vec<(String, u64)> = Vec::new();
    let mut total = 0usize;
    let mut bytes = 0u64;

    for (raw_name, is_dir, size) in entries {
        let raw = normalized(&raw_name);
        let Some(rest) = raw.strip_prefix(&prefix) else {
            continue;
        };
        let rest = rest.trim_start_matches('/');
        if rest.is_empty() {
            continue;
        }
        let (first, more) = match rest.find('/') {
            Some(at) => (&rest[..at], true),
            None => (rest, false),
        };
        if first.is_empty() || first == "." || first == ".." {
            continue;
        }
        if is_dir || more || raw.ends_with('/') {
            dirs.insert(first.to_string());
        } else {
            total += 1;
            bytes = bytes.saturating_add(size);
            if files.len() < MAX_LISTED {
                files.push((first.to_string(), size));
            }
        }
    }

    let mut dir_names: Vec<String> = dirs.into_iter().collect();
    dir_names.sort_by(|a, b| natural_cmp(a, b));
    files.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    total += dir_names.len();

    let mut entries: Vec<(String, bool, u64)> = Vec::new();
    for name in dir_names {
        if entries.len() >= MAX_LISTED {
            break;
        }
        entries.push((name, true, 0));
    }
    for (name, size) in files {
        if entries.len() >= MAX_LISTED {
            break;
        }
        entries.push((name, false, size));
    }

    Listing {
        entries,
        total,
        bytes,
    }
}

/// Lists the immediate children of `parts` inside the archive at `path`.
pub fn list(path: &Path, parts: &[String]) -> Result<Listing, String> {
    let format = format_for(path).ok_or_else(|| "不支持的压缩包格式。".to_string())?;
    match format {
        Format::Zip => list_zip(path, parts),
        Format::Rar => list_rar(path, parts),
        Format::SevenZ => list_sevenz(path, parts),
        Format::Tar | Format::TarGz | Format::TarBz2 => list_tar(path, format, parts),
    }
}

fn list_zip(path: &Path, parts: &[String]) -> Result<Listing, String> {
    let file = File::open(path).map_err(|error| format!("无法打开压缩包：{error}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|error| format!("这不是有效的 ZIP 压缩包：{error}"))?;

    let mut entries: Vec<(String, bool, u64)> = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let Ok(entry) = archive.by_index_raw(index) else {
            continue;
        };
        let name = entry.name().to_string();
        entries.push((name.clone(), name.ends_with('/'), entry.size()));
    }
    Ok(collect(entries, parts))
}

fn list_rar(path: &Path, parts: &[String]) -> Result<Listing, String> {
    let archive = RarArchive::new(path)
        .as_first_part()
        .open_for_listing()
        .map_err(|error| format!("这不是有效的 RAR 压缩包：{error}"))?;
    let mut entries = Vec::new();
    for header in archive {
        let header = header.map_err(|error| format!("读取 RAR 压缩包失败：{error}"))?;
        entries.push((
            header.filename.to_string_lossy().into_owned(),
            header.is_directory(),
            header.unpacked_size,
        ));
    }
    Ok(collect(entries, parts))
}

fn list_sevenz(path: &Path, parts: &[String]) -> Result<Listing, String> {
    let reader = ArchiveReader::open(path, Password::empty())
        .map_err(|error| format!("这不是有效的 7Z 压缩包：{error}"))?;
    let entries: Vec<(String, bool, u64)> = reader
        .archive()
        .files
        .iter()
        .filter(|entry| !entry.is_anti_item)
        .map(|entry| (entry.name.clone(), entry.is_directory, entry.size))
        .collect();
    Ok(collect(entries, parts))
}

fn tar_reader(path: &Path, format: Format) -> Result<Box<dyn Read>, String> {
    let file = File::open(path).map_err(|error| format!("无法打开压缩包：{error}"))?;
    Ok(match format {
        Format::Tar => Box::new(file),
        Format::TarGz => Box::new(GzDecoder::new(file)),
        Format::TarBz2 => Box::new(BzDecoder::new(file)),
        _ => return Err("不是 TAR 压缩包。".to_string()),
    })
}

fn list_tar(path: &Path, format: Format, parts: &[String]) -> Result<Listing, String> {
    let stream = tar_reader(path, format)?;
    let mut archive = tar::Archive::new(stream);
    let entries = archive
        .entries()
        .map_err(|error| format!("这不是有效的 {} 压缩包：{error}", format.label()))?;
    let mut collected = Vec::new();
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("读取 {} 压缩包失败：{error}", format.label()))?;
        let name = entry
            .path()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        let is_dir = entry.header().entry_type().is_dir();
        let size = entry.size();
        collected.push((name, is_dir, size));
    }
    Ok(collect(collected, parts))
}

/// Extracts one entry (an immediate file of `parts`) into the preview cache
/// and returns the unpacked file's path.
pub fn extract(path: &Path, parts: &[String], name: &str) -> Result<PathBuf, String> {
    let format = format_for(path).ok_or_else(|| "不支持的压缩包格式。".to_string())?;
    let full = if parts.is_empty() {
        name.to_string()
    } else {
        format!("{}/{}", parts.join("/"), name)
    };

    let root = cache_root();
    let folder = root.join(format!("{:016x}", cache_key(path, &full)));
    fs::create_dir_all(&folder).map_err(|error| format!("无法创建预览缓存：{error}"))?;
    let target = folder.join(safe_file_name(name));

    let result = match format {
        Format::Zip => extract_zip(path, &full, name, &target),
        Format::Rar => extract_rar(path, &full, name, &target),
        Format::SevenZ => extract_sevenz(path, &full, name, &target),
        Format::Tar | Format::TarGz | Format::TarBz2 => {
            extract_tar(path, format, &full, name, &target)
        }
    };
    if result.is_ok() {
        prune_cache(&root);
    }
    result?;
    Ok(target)
}

fn too_large(name: &str) -> String {
    format!("压缩包里的「{name}」解压后超过 64 MB，暂不支持直接预览。")
}

fn extract_zip(path: &Path, full: &str, name: &str, target: &Path) -> Result<(), String> {
    let file = File::open(path).map_err(|error| format!("无法打开压缩包：{error}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|error| format!("这不是有效的 ZIP 压缩包：{error}"))?;

    let mut found = None;
    for index in 0..archive.len() {
        let Ok(entry) = archive.by_index_raw(index) else {
            continue;
        };
        if normalized(entry.name()) == full {
            found = Some(index);
            break;
        }
    }
    let Some(index) = found else {
        return Err(format!("压缩包里已经找不到「{name}」。"));
    };

    let mut entry = archive
        .by_index(index)
        .map_err(|error| format!("无法读取压缩包里的「{name}」：{error}"))?;
    if entry.size() > MAX_EXTRACT_BYTES {
        return Err(too_large(name));
    }
    if cache_matches(target, entry.size()) {
        return Ok(());
    }

    let mut out = File::create(target).map_err(|error| format!("无法写入预览缓存：{error}"))?;
    let mut limited = (&mut entry).take(MAX_EXTRACT_BYTES + 1);
    let copied = match io::copy(&mut limited, &mut out) {
        Ok(copied) => copied,
        Err(error) => {
            let _ = out.flush();
            drop(out);
            let _ = fs::remove_file(target);
            return Err(format!("解压「{name}」失败：{error}"));
        }
    };
    if copied > MAX_EXTRACT_BYTES {
        drop(out);
        let _ = fs::remove_file(target);
        return Err(too_large(name));
    }
    Ok(())
}

fn extract_rar(path: &Path, full: &str, name: &str, target: &Path) -> Result<(), String> {
    let mut archive = RarArchive::new(path)
        .as_first_part()
        .open_for_processing()
        .map_err(|error| format!("这不是有效的 RAR 压缩包：{error}"))?;
    loop {
        let Some(current) = archive
            .read_header()
            .map_err(|error| format!("读取 RAR 压缩包失败：{error}"))?
        else {
            break;
        };
        let header = current.entry();
        let matches =
            !header.is_directory() && normalized(&header.filename.to_string_lossy()) == full;
        if matches {
            if header.is_encrypted() {
                return Err(format!("压缩包里的「{name}」已加密，暂不支持预览。"));
            }
            if header.unpacked_size > MAX_EXTRACT_BYTES {
                return Err(too_large(name));
            }
            if cache_matches(target, header.unpacked_size) {
                return Ok(());
            }
            let (data, _rest) = current
                .read()
                .map_err(|error| format!("解压「{name}」失败：{error}"))?;
            if data.len() as u64 > MAX_EXTRACT_BYTES {
                return Err(too_large(name));
            }
            fs::write(target, data).map_err(|error| format!("无法写入预览缓存：{error}"))?;
            return Ok(());
        }
        archive = current
            .skip()
            .map_err(|error| format!("读取 RAR 压缩包失败：{error}"))?;
    }
    Err(format!("压缩包里已经找不到「{name}」。"))
}

fn extract_sevenz(path: &Path, full: &str, name: &str, target: &Path) -> Result<(), String> {
    let mut reader = ArchiveReader::open(path, Password::empty())
        .map_err(|error| format!("这不是有效的 7Z 压缩包：{error}"))?;
    let found = reader
        .archive()
        .files
        .iter()
        .find(|entry| !entry.is_directory && normalized(&entry.name) == full)
        .cloned();
    let Some(entry) = found else {
        return Err(format!("压缩包里已经找不到「{name}」。"));
    };
    if entry.size > MAX_EXTRACT_BYTES {
        return Err(too_large(name));
    }
    if cache_matches(target, entry.size) {
        return Ok(());
    }
    let data = reader
        .read_file(&entry.name)
        .map_err(|error| format!("解压「{name}」失败：{error}"))?;
    if data.len() as u64 > MAX_EXTRACT_BYTES {
        return Err(too_large(name));
    }
    fs::write(target, data).map_err(|error| format!("无法写入预览缓存：{error}"))?;
    Ok(())
}

fn extract_tar(
    path: &Path,
    format: Format,
    full: &str,
    name: &str,
    target: &Path,
) -> Result<(), String> {
    let stream = tar_reader(path, format)?;
    let mut archive = tar::Archive::new(stream);
    let entries = archive
        .entries()
        .map_err(|error| format!("这不是有效的 {} 压缩包：{error}", format.label()))?;
    for entry in entries {
        let mut entry =
            entry.map_err(|error| format!("读取 {} 压缩包失败：{error}", format.label()))?;
        let entry_name = entry
            .path()
            .map(|path| normalized(&path.to_string_lossy()))
            .unwrap_or_default();
        if entry_name != full || entry.header().entry_type().is_dir() {
            continue;
        }
        let size = entry.size();
        if size > MAX_EXTRACT_BYTES {
            return Err(too_large(name));
        }
        if cache_matches(target, size) {
            return Ok(());
        }
        let mut out = File::create(target).map_err(|error| format!("无法写入预览缓存：{error}"))?;
        let mut limited = (&mut entry).take(MAX_EXTRACT_BYTES + 1);
        let copied = match io::copy(&mut limited, &mut out) {
            Ok(copied) => copied,
            Err(error) => {
                let _ = out.flush();
                drop(out);
                let _ = fs::remove_file(target);
                return Err(format!("解压「{name}」失败：{error}"));
            }
        };
        if copied > MAX_EXTRACT_BYTES {
            drop(out);
            let _ = fs::remove_file(target);
            return Err(too_large(name));
        }
        return Ok(());
    }
    Err(format!("压缩包里已经找不到「{name}」。"))
}

/// A previous preview of the same entry is still valid when its size matches
/// the archive's record.
fn cache_matches(target: &Path, expected: u64) -> bool {
    fs::metadata(target)
        .map(|meta| meta.is_file() && meta.len() == expected)
        .unwrap_or(false)
}

/// `%LOCALAPPDATA%\peekrs\cache\archive` (or a temp fallback).
fn cache_root() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("peekrs").join("cache").join("archive")
}

/// Keeps the cache bounded: oldest files go first once either limit is hit.
fn prune_cache(root: &Path) {
    let Ok(children) = fs::read_dir(root) else {
        return;
    };
    let mut files: Vec<(PathBuf, SystemTime, u64)> = Vec::new();
    let mut total = 0u64;
    for child in children.flatten() {
        let dir = child.path();
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            total = total.saturating_add(meta.len());
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            files.push((path, modified, meta.len()));
        }
    }
    if files.len() <= CACHE_MAX_FILES && total <= CACHE_MAX_BYTES {
        return;
    }
    files.sort_by_key(|(_, modified, _)| *modified);
    let mut count = files.len();
    for (path, _, len) in files {
        if count <= CACHE_MAX_FILES && total <= CACHE_MAX_BYTES {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            count -= 1;
            total = total.saturating_sub(len);
        }
    }
}

/// FNV-1a over the archive path and the entry's full name. The archive's
/// size and modification time are folded in so an edited archive does not
/// reuse stale unpacked files from the same name.
fn cache_key(path: &Path, full: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut byte = |value: u8| {
        hash ^= value as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    };
    let text = path.to_string_lossy().to_lowercase();
    for b in text.bytes() {
        byte(b);
    }
    byte(0);
    for b in full.as_bytes() {
        byte(*b);
    }
    if let Ok(meta) = fs::metadata(path) {
        for b in meta.len().to_le_bytes() {
            byte(b);
        }
        let modified = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        for b in modified.to_le_bytes() {
            byte(b);
        }
    }
    hash
}

/// Archive entry names are untrusted: only the last path component is kept
/// and characters Windows refuses in file names are replaced.
fn safe_file_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let mut cleaned: String = last
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    while cleaned.ends_with(' ') || cleaned.ends_with('.') {
        cleaned.pop();
    }
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        cleaned = "file".to_string();
    }
    // Keep the name comfortably below MAX_PATH even with the cache prefix.
    let chars: Vec<char> = cleaned.chars().collect();
    if chars.len() > 96 {
        let extension = Path::new(&cleaned)
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| format!(".{ext}"))
            .unwrap_or_default();
        let keep = 96usize.saturating_sub(extension.chars().count());
        cleaned = chars[..keep].iter().collect::<String>() + &extension;
    }
    cleaned
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use zip::write::SimpleFileOptions;

    static NEXT: AtomicU32 = AtomicU32::new(0);

    fn test_dir() -> PathBuf {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("peekrs-archive-test-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_zip() -> PathBuf {
        let dir = test_dir();
        let path = dir.join("样例.zip");
        let file = File::create(&path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options = SimpleFileOptions::default();
        writer.add_directory("docs/", options).unwrap();
        writer.start_file("docs/说明.txt", options).unwrap();
        writer.write_all("压缩包里的说明".as_bytes()).unwrap();
        writer.start_file("readme.txt", options).unwrap();
        writer.write_all("hello archive".as_bytes()).unwrap();
        writer.start_file("文件10.txt", options).unwrap();
        writer.write_all("ten".as_bytes()).unwrap();
        writer.start_file("文件2.txt", options).unwrap();
        writer.write_all("two".as_bytes()).unwrap();
        writer.finish().unwrap();
        path
    }

    fn sample_tar(compressed: bool) -> PathBuf {
        let dir = test_dir();
        let path = dir.join(if compressed {
            "样例.tar.gz"
        } else {
            "样例.tar"
        });
        let file = File::create(&path).unwrap();
        if compressed {
            let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            let mut builder = tar::Builder::new(encoder);
            append_tar_entries(&mut builder);
            builder.into_inner().unwrap().finish().unwrap();
        } else {
            let mut builder = tar::Builder::new(file);
            append_tar_entries(&mut builder);
            builder.finish().unwrap();
        }
        path
    }

    fn append_tar_entries<W: Write>(builder: &mut tar::Builder<W>) {
        let mut header = tar::Header::new_gnu();
        header.set_size(0);
        header.set_entry_type(tar::EntryType::Directory);
        header.set_cksum();
        builder
            .append_data(&mut header, "docs/", std::io::empty())
            .unwrap();

        let content = "压缩包里的说明".as_bytes();
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "docs/说明.txt", content)
            .unwrap();

        let content = b"hello archive";
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "readme.txt", &content[..])
            .unwrap();
    }

    #[test]
    fn detects_supported_formats() {
        assert_eq!(format_for(Path::new("a.zip")), Some(Format::Zip));
        assert_eq!(format_for(Path::new("a.rar")), Some(Format::Rar));
        assert_eq!(format_for(Path::new("a.7z")), Some(Format::SevenZ));
        assert_eq!(format_for(Path::new("a.tar")), Some(Format::Tar));
        assert_eq!(format_for(Path::new("a.tar.gz")), Some(Format::TarGz));
        assert_eq!(format_for(Path::new("a.tgz")), Some(Format::TarGz));
        assert_eq!(format_for(Path::new("a.tar.bz2")), Some(Format::TarBz2));
        assert_eq!(format_for(Path::new("a.txt")), None);
    }

    #[test]
    fn lists_root_and_sub_folder() {
        let zip = sample_zip();
        let root = list(&zip, &[]).unwrap();
        assert_eq!(root.total, 4);
        let names: Vec<(String, bool)> = root
            .entries
            .iter()
            .map(|(name, is_dir, _)| (name.clone(), *is_dir))
            .collect();
        assert_eq!(names[0], ("docs".to_string(), true));
        assert_eq!(names[1], ("readme.txt".to_string(), false));
        // Natural order: 文件2 before 文件10.
        assert_eq!(names[2].0, "文件2.txt");
        assert_eq!(names[3].0, "文件10.txt");
        assert_eq!(root.bytes, 13 + 3 + 3);

        let nested = list(&zip, &["docs".to_string()]).unwrap();
        assert_eq!(nested.total, 1);
        assert_eq!(nested.entries[0].0, "说明.txt");
        assert_eq!(nested.entries[0].2, "压缩包里的说明".len() as u64);
    }

    #[test]
    fn extracts_file_into_cache() {
        let zip = sample_zip();
        let extracted = extract(&zip, &[], "readme.txt").unwrap();
        assert!(extracted.starts_with(cache_root()));
        assert_eq!(fs::read_to_string(&extracted).unwrap(), "hello archive");
        let again = extract(&zip, &[], "readme.txt").unwrap();
        assert_eq!(again, extracted);
        let nested = extract(&zip, &["docs".to_string()], "说明.txt").unwrap();
        assert_eq!(fs::read_to_string(&nested).unwrap(), "压缩包里的说明");
        let _ = fs::remove_file(&extracted);
        let _ = fs::remove_file(&nested);
        if let Some(parent) = zip.parent() {
            let _ = fs::remove_dir_all(parent);
        }
    }

    #[test]
    fn tar_and_tar_gz_list_and_extract() {
        for compressed in [false, true] {
            let archive = sample_tar(compressed);
            let root = list(&archive, &[]).unwrap();
            let names: Vec<&str> = root
                .entries
                .iter()
                .map(|(name, _, _)| name.as_str())
                .collect();
            assert_eq!(names, vec!["docs", "readme.txt"]);
            let nested = list(&archive, &["docs".to_string()]).unwrap();
            assert_eq!(nested.entries[0].0, "说明.txt");
            let extracted = extract(&archive, &[], "readme.txt").unwrap();
            assert_eq!(fs::read_to_string(&extracted).unwrap(), "hello archive");
            let _ = fs::remove_file(&extracted);
            if let Some(parent) = archive.parent() {
                let _ = fs::remove_dir_all(parent);
            }
        }
    }

    #[test]
    fn rar_lists_and_extracts() {
        let dir = test_dir();
        let path = dir.join("version.rar");
        // 87-byte sample from the unrar-ng test data; it holds one VERSION file.
        fs::write(
            &path,
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/version.rar"
            )),
        )
        .unwrap();
        let root = list(&path, &[]).unwrap();
        assert_eq!(root.total, 1);
        let name = root.entries[0].0.clone();
        assert!(!root.entries[0].1);
        let extracted = extract(&path, &[], &name).unwrap();
        let text = fs::read_to_string(&extracted).unwrap();
        assert!(text.contains("unrar"));
        let _ = fs::remove_file(&extracted);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sevenz_lists_and_extracts() {
        let dir = test_dir();
        let path = dir.join("样例.7z");
        let mut writer = sevenz_rust2::ArchiveWriter::create(&path).unwrap();
        let content = b"hello 7z";
        let mut file = sevenz_rust2::ArchiveEntry::new_file("readme.txt");
        file.size = content.len() as u64;
        writer.push_archive_entry(file, Some(&content[..])).unwrap();
        let nested = b"nested text";
        let mut nested_entry = sevenz_rust2::ArchiveEntry::new_file("docs/说明.txt");
        nested_entry.size = nested.len() as u64;
        writer
            .push_archive_entry(nested_entry, Some(&nested[..]))
            .unwrap();
        writer.finish().unwrap();

        let root = list(&path, &[]).unwrap();
        let names: Vec<&str> = root
            .entries
            .iter()
            .map(|(name, _, _)| name.as_str())
            .collect();
        assert_eq!(names, vec!["docs", "readme.txt"]);
        let extracted = extract(&path, &[], "readme.txt").unwrap();
        assert_eq!(fs::read_to_string(&extracted).unwrap(), "hello 7z");
        let nested = extract(&path, &["docs".to_string()], "说明.txt").unwrap();
        assert_eq!(fs::read_to_string(&nested).unwrap(), "nested text");
        let _ = fs::remove_file(&extracted);
        let _ = fs::remove_file(&nested);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitizes_untrusted_entry_names() {
        assert_eq!(safe_file_name("../../evil.txt"), "evil.txt");
        assert_eq!(safe_file_name("a<b>:c?.txt"), "a_b__c_.txt");
    }
}
