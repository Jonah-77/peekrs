//! ZIP archive previews.
//!
//! A `.zip` is previewed like a folder: the entries of the current directory
//! are listed (folders first, then files with their unpacked sizes) and the
//! user can walk into sub folders. Clicking a file unpacks just that entry
//! into a small cache under `%LOCALAPPDATA%\peekrs\cache\archive` so the
//! normal renderers can show it; the archive stays on the navigation trail.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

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

/// One directory inside a ZIP archive.
pub struct Listing {
    /// `(name, is_dir, unpacked_size)` for the current directory only.
    pub entries: Vec<(String, bool, u64)>,
    /// Real number of immediate items, even when `entries` was capped.
    pub total: usize,
    /// Sum of the unpacked sizes of the files in this directory.
    pub bytes: u64,
}

fn normalized(name: &str) -> String {
    name.replace('\\', "/")
}

/// Lists the immediate children of `parts` inside the archive at `path`.
pub fn list(path: &Path, parts: &[String]) -> Result<Listing, String> {
    let file = File::open(path).map_err(|error| format!("无法打开压缩包：{error}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|error| format!("这不是有效的 ZIP 压缩包：{error}"))?;

    let mut prefix = parts.join("/");
    if !prefix.is_empty() {
        prefix.push('/');
    }

    let mut dirs: BTreeSet<String> = BTreeSet::new();
    let mut files: Vec<(String, u64)> = Vec::new();
    let mut total = 0usize;
    let mut bytes = 0u64;

    for index in 0..archive.len() {
        let Ok(entry) = archive.by_index_raw(index) else {
            continue;
        };
        let raw = normalized(entry.name());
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
        if more || raw.ends_with('/') {
            dirs.insert(first.to_string());
        } else {
            total += 1;
            let size = entry.size();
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

    Ok(Listing {
        entries,
        total,
        bytes,
    })
}

/// Extracts one entry (an immediate file of `parts`) into the preview cache
/// and returns the unpacked file's path.
pub fn extract(path: &Path, parts: &[String], name: &str) -> Result<PathBuf, String> {
    let full = if parts.is_empty() {
        name.to_string()
    } else {
        format!("{}/{}", parts.join("/"), name)
    };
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
        return Err(format!(
            "压缩包里的「{name}」解压后超过 64 MB，暂不支持直接预览。"
        ));
    }

    let root = cache_root();
    let folder = root.join(format!("{:016x}", cache_key(path, &full)));
    fs::create_dir_all(&folder).map_err(|error| format!("无法创建预览缓存：{error}"))?;
    let target = folder.join(safe_file_name(name));

    // A previous preview of the same entry is still valid when its size
    // matches the archive's record.
    if let Ok(meta) = fs::metadata(&target) {
        if meta.is_file() && meta.len() == entry.size() {
            return Ok(target);
        }
    }

    let mut out = File::create(&target).map_err(|error| format!("无法写入预览缓存：{error}"))?;
    let mut limited = (&mut entry).take(MAX_EXTRACT_BYTES + 1);
    let copied = match io::copy(&mut limited, &mut out) {
        Ok(copied) => copied,
        Err(error) => {
            let _ = out.flush();
            drop(out);
            let _ = fs::remove_file(&target);
            return Err(format!("解压「{name}」失败：{error}"));
        }
    };
    if copied > MAX_EXTRACT_BYTES {
        drop(out);
        let _ = fs::remove_file(&target);
        return Err(format!(
            "压缩包里的「{name}」解压后超过 64 MB，暂不支持直接预览。"
        ));
    }
    drop(out);
    prune_cache(&root);
    Ok(target)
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
/// size and modification time are folded in so an edited zip does not reuse
/// stale unpacked files from the same name.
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

    fn sample_zip() -> PathBuf {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("peekrs-archive-test-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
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
        // Second call reuses the cached file.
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
    fn sanitizes_untrusted_entry_names() {
        assert_eq!(safe_file_name("../../evil.txt"), "evil.txt");
        assert_eq!(safe_file_name("a<b>:c?.txt"), "a_b__c_.txt");
    }
}
