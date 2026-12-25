//! `.peekrs` plugin packages: a small ZIP with a flat `manifest.txt` and one
//! or more DLLs. Selecting a package in Explorer and pressing Space shows its
//! details with an install button; nothing is unpacked until the user confirms.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use libloading::Symbol;
use peekrs_abi::{EntryFn, ENTRY_SYMBOL};

const MANIFEST_NAME: &str = "manifest.txt";
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_PACKAGE_ENTRIES: usize = 24;
const MAX_ENTRY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 192 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub license: String,
    pub entry: String,
    pub extensions: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct PackageSummary {
    pub manifest: Manifest,
    pub installed: bool,
    pub package_bytes: u64,
    pub dll_bytes: u64,
    pub file_count: usize,
}

impl PackageSummary {
    pub fn extensions_text(&self) -> String {
        self.manifest.extensions.join("  ")
    }
}

pub fn is_package(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("peekrs"))
}

/// Per-user install root for unpacked packages.
pub fn install_root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("peekrs")
        .join("plugins")
}

/// Directory a plugin with this id is installed to.
pub fn package_dir(id: &str) -> PathBuf {
    install_root().join(id)
}

/// Reads the manifest of an already unpacked plugin, if it is installed.
pub fn installed_manifest(id: &str) -> Option<Manifest> {
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return None;
    }
    let text = std::fs::read_to_string(package_dir(id).join(MANIFEST_NAME)).ok()?;
    let manifest = parse_manifest(&text).ok()?;
    (manifest.id == id).then_some(manifest)
}

/// Extracts the entry DLL to a temporary file and checks its ABI version before
/// a package is allowed to replace an installed plugin.
pub fn validate_package_abi(path: &Path) -> Result<(), String> {
    let summary = inspect(path)?;
    let entry_name = summary.manifest.entry.clone();
    let file = File::open(path).map_err(|error| format!("无法打开插件包：{error}"))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| format!("不是有效的 .peekrs 插件包：{error}"))?;
    let entry = archive
        .by_name(&entry_name)
        .map_err(|_| format!("插件包里找不到入口文件：{entry_name}"))?;

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp = std::env::temp_dir().join(format!("peekrs-abi-{}-{stamp}.dll", std::process::id()));

    let result = (|| -> Result<(), String> {
        let mut file = File::create(&temp).map_err(|error| format!("无法创建临时 DLL：{error}"))?;
        std::io::copy(&mut entry.take(MAX_ENTRY_BYTES + 1), &mut file)
            .map_err(|error| format!("无法解压入口 DLL：{error}"))?;
        if file.metadata().map(|meta| meta.len()).unwrap_or(0) > MAX_ENTRY_BYTES {
            return Err("入口 DLL 超过 128 MB".into());
        }
        file.flush().ok();
        drop(file);

        // SAFETY: the temporary file was written and closed above; the library
        // and the symbol it returns stay alive until the ABI check completes.
        unsafe {
            let library = libloading::Library::new(&temp)
                .map_err(|error| format!("入口 DLL 无法加载：{error}"))?;
            let symbol: Symbol<EntryFn> = library
                .get(ENTRY_SYMBOL)
                .map_err(|error| format!("缺少 peekrs_plugin_entry_v1：{error}"))?;
            let table = symbol();
            if table.is_null() {
                return Err("插件入口返回了空表".into());
            }
            let table_ref = &*table;
            if !table_ref.is_compatible() {
                return Err(format!(
                    "ABI 不兼容（插件 ABI {}，本程序 ABI {}）",
                    table_ref.abi_version,
                    peekrs_abi::ABI_VERSION
                ));
            }
            drop(library);
        }
        Ok(())
    })();

    let _ = std::fs::remove_file(&temp);
    result
}

/// Reads the package's manifest and reports what installing it would do.
pub fn inspect(path: &Path) -> Result<PackageSummary, String> {
    let file = File::open(path).map_err(|error| format!("无法打开插件包：{error}"))?;
    let package_bytes = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| format!("不是有效的 .peekrs 插件包：{error}"))?;
    if archive.len() > MAX_PACKAGE_ENTRIES {
        return Err(format!(
            "插件包里的文件太多（{} 个，最多 {MAX_PACKAGE_ENTRIES} 个）",
            archive.len()
        ));
    }
    let manifest_text = {
        let mut entry = archive
            .by_name(MANIFEST_NAME)
            .map_err(|_| format!("插件包缺少 {MANIFEST_NAME}"))?;
        if entry.size() > MAX_MANIFEST_BYTES {
            return Err(format!("{MANIFEST_NAME} 超过 64 KB"));
        }
        let mut text = String::new();
        entry
            .read_to_string(&mut text)
            .map_err(|error| format!("无法读取 {MANIFEST_NAME}：{error}"))?;
        text
    };
    let manifest = parse_manifest(&manifest_text)?;

    let mut dll_bytes = 0u64;
    let mut has_entry = false;
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|error| format!("无法读取插件包目录：{error}"))?;
        let name = entry.name().to_string();
        if entry.is_dir() || name.ends_with('/') {
            return Err("插件包必须是平铺结构，不能包含文件夹".into());
        }
        validate_member_name(&name)?;
        if name == manifest.entry {
            has_entry = true;
            dll_bytes = entry.size();
        }
    }
    if !has_entry {
        return Err(format!(
            "插件包里找不到清单指定的入口文件：{}",
            manifest.entry
        ));
    }
    let installed = package_dir(&manifest.id).join("manifest.txt").is_file();
    Ok(PackageSummary {
        manifest,
        installed,
        package_bytes,
        dll_bytes,
        file_count: archive.len(),
    })
}

/// Unpacks a package into `%LOCALAPPDATA%\peekrs\plugins\<id>\`.
pub fn install(path: &Path) -> Result<(PackageSummary, PathBuf), String> {
    install_into(&install_root(), path)
}

fn install_into(root: &Path, path: &Path) -> Result<(PackageSummary, PathBuf), String> {
    let summary = inspect(path)?;
    let id = summary.manifest.id.clone();
    std::fs::create_dir_all(root).map_err(|error| format!("无法创建插件目录：{error}"))?;

    let staging = root.join(format!(".install-{id}-{}", std::process::id()));
    if staging.exists() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    std::fs::create_dir_all(&staging).map_err(|error| format!("无法创建临时目录：{error}"))?;

    let result = (|| -> Result<(), String> {
        let file = File::open(path).map_err(|error| format!("无法打开插件包：{error}"))?;
        let mut archive = zip::ZipArchive::new(file)
            .map_err(|error| format!("不是有效的 .peekrs 插件包：{error}"))?;
        let mut total = 0u64;
        for index in 0..archive.len() {
            let mut entry = archive
                .by_index(index)
                .map_err(|error| format!("无法读取插件包目录：{error}"))?;
            let name = entry.name().to_string();
            validate_member_name(&name)?;
            let size = entry.size();
            if size > MAX_ENTRY_BYTES {
                return Err(format!("插件包文件 {name} 超过 128 MB"));
            }
            total = total.saturating_add(size);
            if total > MAX_TOTAL_BYTES {
                return Err("插件包解压后超过 192 MB".into());
            }
            let target = staging.join(&name);
            let mut out =
                File::create(&target).map_err(|error| format!("无法写入 {name}：{error}"))?;
            std::io::copy(&mut entry, &mut out)
                .map_err(|error| format!("解压 {name} 失败：{error}"))?;
            out.flush().ok();
        }
        Ok(())
    })();

    if let Err(error) = result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }

    let target_dir = root.join(&id);
    if target_dir.exists() {
        // A loaded DLL is locked by Windows; replacing it only works after
        // peekrs has exited (or when the old install was never loaded).
        if let Err(error) = std::fs::remove_dir_all(&target_dir) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!(
                "插件「{}」已经安装且正在使用中，无法直接覆盖。更新插件请先退出 peekrs 再重试：{error}",
                summary.manifest.name
            ));
        }
    }
    if let Err(error) = std::fs::rename(&staging, &target_dir) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("无法放入插件目录：{error}"));
    }

    let dll = target_dir.join(&summary.manifest.entry);
    let mut installed = summary.clone();
    installed.installed = true;
    Ok((installed, dll))
}

fn validate_member_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.contains(':')
        || name == "."
        || name == ".."
        || name.starts_with('.')
    {
        return Err(format!("插件包包含不允许的路径：{name}"));
    }
    if name.chars().any(|c| c.is_control()) {
        return Err("插件包包含非法文件名".into());
    }
    Ok(())
}

fn parse_manifest(text: &str) -> Result<Manifest, String> {
    let mut id = String::new();
    let mut name = String::new();
    let mut version = String::new();
    let mut author = String::new();
    let mut description = String::new();
    let mut license = String::new();
    let mut entry = String::new();
    let mut extensions = Vec::new();

    for (line_number, raw) in text.lines().enumerate() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("manifest.txt 第 {} 行缺少 =", line_number + 1));
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().to_string();
        match key.as_str() {
            "id" => id = value,
            "name" => name = value,
            "version" => version = value,
            "author" => author = value,
            "description" => description = value,
            "license" => license = value,
            "entry" => entry = value,
            "extensions" => {
                for part in value.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
                    let part = part.trim().to_ascii_lowercase();
                    if part.is_empty() {
                        continue;
                    }
                    let ext = if let Some(rest) = part.strip_prefix('.') {
                        format!(".{rest}")
                    } else {
                        format!(".{part}")
                    };
                    if ext.len() < 2
                        || !ext[1..]
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                    {
                        return Err(format!("扩展名写法无效：{part}"));
                    }
                    if !extensions.contains(&ext) {
                        extensions.push(ext);
                    }
                }
            }
            _ => {}
        }
    }

    if id.is_empty()
        || id.len() > 40
        || !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err("manifest.txt 的 id 只能是小写字母、数字、- 和 _，且不能为空".into());
    }
    if name.is_empty() {
        name = id.clone();
    }
    if version.is_empty() {
        version = "0.0.0".into();
    }
    if entry.is_empty() {
        return Err("manifest.txt 缺少 entry（插件 DLL 文件名）".into());
    }
    if !entry.to_ascii_lowercase().ends_with(".dll") || entry.contains(['/', '\\', ':']) {
        return Err("entry 必须是不带路径的 .dll 文件名".into());
    }
    if extensions.is_empty() {
        return Err("manifest.txt 至少需要一个 extensions 扩展名".into());
    }
    validate_member_name(&entry)?;
    Ok(Manifest {
        id,
        name,
        version,
        author,
        description,
        license,
        entry,
        extensions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn sample_zip(manifest: &str, dll: &[u8]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file(MANIFEST_NAME, options).unwrap();
            zip.write_all(manifest.as_bytes()).unwrap();
            zip.start_file("demo.dll", options).unwrap();
            zip.write_all(dll).unwrap();
            zip.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn parses_manifest_and_extensions() {
        let manifest = parse_manifest(
            "# comment\nid=demo\nname=Demo\nversion=1.0.0\nauthor=me\nentry=demo.dll\nextensions=.abc, def;.ABC\n",
        )
        .unwrap();
        assert_eq!(manifest.id, "demo");
        assert_eq!(manifest.entry, "demo.dll");
        assert_eq!(manifest.extensions, vec![".abc", ".def"]);
    }

    #[test]
    fn rejects_bad_ids_and_entries() {
        assert!(parse_manifest("id=Bad\nextensions=.a\nentry=a.dll").is_err());
        assert!(parse_manifest("id=ok\nextensions=.a\nentry=../a.dll").is_err());
        assert!(parse_manifest("id=ok\nentry=a.dll").is_err());
    }

    #[test]
    fn inspect_reads_flat_package() {
        let dir = std::env::temp_dir().join(format!("peekrs-pkg-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("demo.peekrs");
        let bytes = sample_zip(
            "id=demo-test\nname=Demo\nversion=1.2.3\nentry=demo.dll\nextensions=.abc\n",
            b"MZ",
        );
        std::fs::write(&path, bytes).unwrap();
        let summary = inspect(&path).unwrap();
        assert_eq!(summary.manifest.name, "Demo");
        assert_eq!(summary.manifest.extensions, vec![".abc"]);
        assert_eq!(summary.file_count, 2);
        assert_eq!(summary.dll_bytes, 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn install_unpacks_and_replaces_existing_package() {
        let dir =
            std::env::temp_dir().join(format!("peekrs-pkg-install-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("demo.peekrs");
        let bytes = sample_zip(
            "id=demo-install\nname=Demo\nversion=1.2.3\nentry=demo.dll\nextensions=.abc\n",
            b"MZ",
        );
        std::fs::write(&path, bytes).unwrap();

        let root = dir.join("plugins");
        let (summary, dll) = install_into(&root, &path).unwrap();
        assert!(summary.installed);
        assert_eq!(dll, root.join("demo-install").join("demo.dll"));
        assert_eq!(std::fs::read(&dll).unwrap(), b"MZ");
        assert!(root.join("demo-install").join(MANIFEST_NAME).is_file());

        let (summary, _) = install_into(&root, &path).unwrap();
        assert!(summary.installed);
        std::fs::remove_dir_all(&dir).ok();
    }
}
