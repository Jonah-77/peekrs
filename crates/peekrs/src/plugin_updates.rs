//! Official plugin catalog and update pipeline.
//!
//! Only packages published under `plugins-v*` releases of `Jonah-77/peekrs` are
//! accepted. Downloads are checked against the SHA-256 digest GitHub reports
//! for the release asset, then inspected as `.peekrs` packages (manifest id,
//! version, flat layout and plugin ABI) before they can be installed.
//!
//! New optional plugins are installed and loaded immediately. Updating or
//! reinstalling an already installed plugin is staged under
//! `%LOCALAPPDATA%\peekrs\plugins\.pending` and swapped in before `Host::load`
//! on the next start, because Windows keeps loaded DLLs locked.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::plugin_package;

const RELEASES_API_PATH: &str = "/repos/Jonah-77/peekrs/releases?per_page=10";
const RELEASES_PAGE_PATH: &str = "/Jonah-77/peekrs/releases";
const TAG_MARKER: &str = "/Jonah-77/peekrs/releases/tag/plugins-v";
const ASSET_PATH_MARKER: &str = "/Jonah-77/peekrs/releases/download/";
const DOWNLOAD_PREFIX: &str = "https://github.com/Jonah-77/peekrs/releases/download/";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OfficialPlugin {
    pub id: &'static str,
    pub name: &'static str,
    /// Bundled plugins ship inside the main program and follow its releases.
    pub bundled: bool,
    pub formats: &'static str,
    pub description: &'static str,
}

/// Offline fallback used before the catalog has been fetched, or when a
/// release was published without `plugins.json`. The live list shown in the
/// settings page comes from the plugin release catalog.
pub const OFFICIAL_PLUGINS: [OfficialPlugin; 6] = [
    OfficialPlugin {
        id: "torrent",
        name: "种子摘要",
        bundled: true,
        formats: ".torrent",
        description: "解析 BitTorrent 种子文件，显示名称、大小、文件数量与主要文件列表。",
    },
    OfficialPlugin {
        id: "web",
        name: "网页与媒体",
        bundled: true,
        formats: ".html .htm .svg .mhtml .mht .mp4 .webm .mov .m4v .mp3 .wav .flac .m4a .aac .ogg .opus .csv .tsv .psv",
        description: "使用系统 WebView2 渲染网页、SVG、MHT 与表格，并播放常见音频和视频；依赖本机 WebView2 运行时。",
    },
    OfficialPlugin {
        id: "fonts",
        name: "字体预览",
        bundled: false,
        formats: ".ttf .otf .ttc .otc .woff .woff2",
        description: "用字体本身绘制样张，支持 TrueType / OpenType 单字体、合集与 WOFF、WOFF2。",
    },
    OfficialPlugin {
        id: "ebook",
        name: "电子书与漫画",
        bundled: false,
        formats: ".epub .mobi .azw3 .fb2 .cbz .cbr",
        description: "电子书显示书名、目录与正文；CBZ / CBR 漫画生成前几页的缩略图总览。纯文字 EPUB / FB2 / 无 DRM 的 PalmDOC MOBI 可直接阅读。",
    },
    OfficialPlugin {
        id: "dxf",
        name: "CAD 图纸",
        bundled: false,
        formats: ".dxf .plt",
        description: "二维 CAD 图纸预览：支持 DXF 与 HP-GL/2 绘图仪 PLT，可滚轮缩放、拖动平移。",
    },
    OfficialPlugin {
        id: "mesh3d",
        name: "3D 模型",
        bundled: false,
        formats: ".stl .obj .3mf",
        description: "3D 模型预览：支持 STL、OBJ 与 3MF，原生软件渲染，可拖动旋转、滚轮缩放、双击复位视图。",
    },
];

pub fn official_plugin(id: &str) -> Option<&'static OfficialPlugin> {
    OFFICIAL_PLUGINS.iter().find(|plugin| plugin.id == id)
}

/// Owned plugin metadata shown in the settings page. It is filled from the
/// release catalog so adding a plugin to the repository does not require a
/// main-program update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub bundled: bool,
    pub formats: String,
    pub description: String,
}

pub fn fallback_plugins() -> Vec<PluginInfo> {
    OFFICIAL_PLUGINS
        .iter()
        .map(|plugin| PluginInfo {
            id: plugin.id.to_string(),
            name: plugin.name.to_string(),
            bundled: plugin.bundled,
            formats: plugin.formats.to_string(),
            description: plugin.description.to_string(),
        })
        .collect()
}

fn is_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
}

fn parse_catalog(text: &str) -> Result<Vec<PluginInfo>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("解析插件目录失败：{error}"))?;
    let list = value
        .get("plugins")
        .and_then(Value::as_array)
        .ok_or("插件目录缺少 plugins 列表")?;
    let mut plugins: Vec<PluginInfo> = Vec::new();
    for item in list {
        let Some(id) = item.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if !is_plugin_id(id) || plugins.iter().any(|plugin| plugin.id == id) {
            continue;
        }
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(id);
        let formats = item
            .get("formats")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let clipped =
            |text: &str, max: usize| -> String { text.chars().take(max).collect::<String>() };
        plugins.push(PluginInfo {
            id: id.to_string(),
            name: clipped(name, 60),
            bundled: item
                .get("bundled")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            formats: clipped(formats, 240),
            description: clipped(description, 400),
        });
    }
    if plugins.is_empty() {
        return Err("插件目录里没有有效插件".into());
    }
    Ok(plugins)
}

fn catalog_url(tag: &str) -> String {
    format!("{DOWNLOAD_PREFIX}{tag}/plugins.json")
}

fn fetch_catalog(url: &str, tag: &str) -> Result<Vec<PluginInfo>, String> {
    if url != catalog_url(tag) {
        return Err("插件目录地址不是官方 Release".into());
    }
    let text = crate::update::github_asset_get(url)?;
    parse_catalog(&text)
}

fn load_catalog(url: Option<&str>, tag: &str) -> Vec<PluginInfo> {
    let Some(url) = url else {
        return fallback_plugins();
    };
    match fetch_catalog(url, tag) {
        Ok(plugins) => {
            crate::log::write(&format!(
                "plugin: catalog loaded from {tag} ({} plugins)",
                plugins.len()
            ));
            plugins
        }
        Err(error) => {
            crate::log::write(&format!(
                "plugin: catalog fetch failed ({error}), using built-in fallback"
            ));
            fallback_plugins()
        }
    }
}

#[derive(Clone, Debug)]
struct RawAsset {
    name: String,
    url: String,
    digest: String,
}

fn resolve_release(
    tag: &str,
    plugins: Vec<PluginInfo>,
    raw_assets: &[RawAsset],
) -> Result<OfficialRelease, String> {
    // Each plugin keeps its own version while sharing one `plugins-v*` release
    // tag: the release version tracks the bundle, not every package inside it.
    // Read the package version from `<id>-<semver>.peekrs` instead of assuming
    // every asset matches the release tag. If a release ever carries several
    // packages for the same plugin, prefer the newest semver.
    let release_version = tag.strip_prefix("plugins-v").unwrap_or(tag).to_string();
    let mut assets: Vec<PluginAsset> = Vec::new();
    for plugin in &plugins {
        let prefix = format!("{}-", plugin.id);
        let mut best: Option<((u64, u64, u64), PluginAsset)> = None;
        for raw in raw_assets {
            let Some(stem) = raw.name.strip_suffix(".peekrs") else {
                continue;
            };
            let Some(version) = stem.strip_prefix(&prefix) else {
                continue;
            };
            let Some(key) = parse_version(version) else {
                continue;
            };
            if !is_official_asset_url(&raw.url, &plugin.id, version)
                || !raw.url.starts_with(&format!("{DOWNLOAD_PREFIX}{tag}/"))
            {
                continue;
            }
            let Some(hash) = raw
                .digest
                .strip_prefix("sha256:")
                .filter(|hash| is_hex_digest(hash))
            else {
                continue;
            };
            let candidate = PluginAsset {
                id: plugin.id.clone(),
                version: version.to_string(),
                url: raw.url.clone(),
                digest: format!("sha256:{}", hash.to_ascii_lowercase()),
            };
            if best.as_ref().is_none_or(|(best_key, _)| key > *best_key) {
                best = Some((key, candidate));
            }
        }
        if let Some((_, asset)) = best {
            assets.push(asset);
        }
    }
    if assets.is_empty() {
        return Err(format!("插件发布 {tag} 里没有可用的官方插件包"));
    }
    Ok(OfficialRelease {
        version: release_version,
        plugins,
        assets,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginAsset {
    pub id: String,
    pub version: String,
    pub url: String,
    /// GitHub's `sha256:<hex>` digest for the release asset.
    pub digest: String,
}

#[derive(Clone, Debug)]
pub struct OfficialRelease {
    pub version: String,
    pub plugins: Vec<PluginInfo>,
    pub assets: Vec<PluginAsset>,
}

impl OfficialRelease {
    #[cfg(test)]
    pub fn asset(&self, id: &str) -> Option<&PluginAsset> {
        self.assets.iter().find(|asset| asset.id == id)
    }
}

pub fn check_latest() -> Result<OfficialRelease, String> {
    // The unauthenticated API allows only 60 requests per hour per IP and is
    // commonly rate-limited on shared connections, so try the quota-free
    // releases pages first and keep the API as a structured fallback.
    match latest_release_page() {
        Ok(release) => Ok(release),
        Err(page_error) => {
            crate::log::write(&format!(
                "plugin: releases page check failed ({page_error}), trying API"
            ));
            crate::update::github_api_get(RELEASES_API_PATH)
                .and_then(|body| parse_release_list(&body))
                .map_err(|api_error| format!("{page_error}；备用源也失败：{api_error}"))
        }
    }
}

fn latest_release_page() -> Result<OfficialRelease, String> {
    let page = crate::update::github_web_get(RELEASES_PAGE_PATH)?;
    let version = parse_latest_tag_from_page(&page).ok_or("发布页里没有插件发布")?;
    let tag = format!("plugins-v{version}");
    let html =
        crate::update::github_web_get(&format!("/Jonah-77/peekrs/releases/expanded_assets/{tag}"))?;
    parse_expanded_assets_html(&tag, &html)
}

pub fn installed_versions() -> HashMap<String, String> {
    let mut versions = HashMap::new();
    let Ok(entries) = fs::read_dir(plugin_package::install_root()) else {
        return versions;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let Some(id) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !is_plugin_id(&id) {
            continue;
        }
        if let Some(manifest) = plugin_package::installed_manifest(&id) {
            versions.insert(id, manifest.version);
        }
    }
    versions
}

pub fn pending_versions() -> HashMap<String, String> {
    pending_versions_in(&plugin_package::install_root())
}

fn pending_versions_in(root: &Path) -> HashMap<String, String> {
    let mut versions = HashMap::new();
    let removing = pending_removals_in(root);
    let Ok(entries) = fs::read_dir(root.join(".pending")) else {
        return versions;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_none_or(|extension| !extension.eq_ignore_ascii_case("peekrs"))
        {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if !is_plugin_id(id)
            || removing.contains(id)
            || official_plugin(id).is_some_and(|plugin| plugin.bundled)
        {
            continue;
        }
        if let Ok(summary) = plugin_package::inspect(&path) {
            if summary.manifest.id == id {
                versions.insert(id.to_string(), summary.manifest.version);
            }
        }
    }
    versions
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UninstallResult {
    Removed,
    PendingRestart,
}

/// Plugin ids waiting for their directory to be deleted on the next start.
pub fn pending_removals() -> HashSet<String> {
    pending_removals_in(&plugin_package::install_root())
}

fn pending_removals_in(root: &Path) -> HashSet<String> {
    let mut ids = HashSet::new();
    let Ok(entries) = fs::read_dir(root.join(".remove")) else {
        return ids;
    };
    for entry in entries.flatten() {
        let is_file = entry
            .file_type()
            .map(|kind| kind.is_file())
            .unwrap_or(false);
        let Some(id) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if is_file && is_plugin_id(&id) {
            ids.insert(id);
        }
    }
    ids
}

/// Cancels a staged removal after the plugin has been installed again.
pub(crate) fn cancel_pending_uninstall(id: &str) {
    if is_plugin_id(id) {
        let _ = fs::remove_file(plugin_package::install_root().join(".remove").join(id));
    }
}

/// Deletes an installed optional plugin. A loaded DLL keeps its directory
/// locked on Windows, so in that case a removal marker is written and the
/// directory is deleted before `Host::load` on the next start.
pub fn uninstall_plugin(id: &str) -> Result<UninstallResult, String> {
    if !is_plugin_id(id) {
        return Err(format!("插件 id 无效：{id}"));
    }
    if official_plugin(id).is_some_and(|plugin| plugin.bundled) {
        return Err("内置插件随主程序提供，不能单独卸载".into());
    }
    let result = uninstall_from_root(&plugin_package::install_root(), id)?;
    crate::log::write(&format!(
        "plugin: uninstall {id} -> {}",
        match result {
            UninstallResult::Removed => "removed",
            UninstallResult::PendingRestart => "pending restart",
        }
    ));
    Ok(result)
}

fn uninstall_from_root(root: &Path, id: &str) -> Result<UninstallResult, String> {
    let pending = root.join(".pending");
    let _ = fs::remove_file(pending.join(format!("{id}.peekrs")));
    let _ = fs::remove_file(pending.join(format!("{id}.sha256")));

    let marker_dir = root.join(".remove");
    let marker = marker_dir.join(id);
    let directory = root.join(id);
    if directory.exists() {
        if fs::remove_dir_all(&directory).is_ok() {
            let _ = fs::remove_file(&marker);
            return Ok(UninstallResult::Removed);
        }
        fs::create_dir_all(&marker_dir).map_err(|error| format!("无法创建待卸载目录：{error}"))?;
        fs::write(&marker, "pending\n").map_err(|error| format!("无法记录待卸载插件：{error}"))?;
        return Ok(UninstallResult::PendingRestart);
    }
    let _ = fs::remove_file(&marker);
    Ok(UninstallResult::Removed)
}

fn apply_pending_removals_in(root: &Path) -> usize {
    let marker_dir = root.join(".remove");
    let Ok(entries) = fs::read_dir(&marker_dir) else {
        return 0;
    };
    let mut applied = 0;
    for entry in entries.flatten() {
        let marker = entry.path();
        let is_file = entry
            .file_type()
            .map(|kind| kind.is_file())
            .unwrap_or(false);
        if !is_file {
            continue;
        }
        let Some(id) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !is_plugin_id(&id) {
            continue;
        }
        let pending = root.join(".pending");
        let _ = fs::remove_file(pending.join(format!("{id}.peekrs")));
        let _ = fs::remove_file(pending.join(format!("{id}.sha256")));
        let directory = root.join(&id);
        if directory.exists() {
            if let Err(error) = fs::remove_dir_all(&directory) {
                crate::log::write(&format!(
                    "plugin: removing uninstalled plugin {id} failed: {error}"
                ));
                continue;
            }
        }
        let _ = fs::remove_file(&marker);
        crate::log::write(&format!("plugin: removed {id}"));
        applied += 1;
    }
    applied
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallResult {
    Installed { version: String, loaded: usize },
    PendingRestart { version: String },
}

/// Downloads, verifies and installs one official plugin package.
pub fn download_and_install(
    plugin: &PluginInfo,
    asset: &PluginAsset,
    already_installed: bool,
) -> Result<InstallResult, String> {
    let id = plugin.id.as_str();
    if !is_plugin_id(id) {
        return Err(format!("插件 id 无效：{id}"));
    }
    if plugin.bundled {
        return Err(format!("「{}」随主程序内置，不需要单独安装", plugin.name));
    }
    if asset.id != id {
        return Err("插件包与目标插件不匹配".into());
    }
    if !is_official_asset_url(&asset.url, id, &asset.version) {
        return Err("插件包下载地址不是官方 Release".into());
    }
    let expected = asset
        .digest
        .strip_prefix("sha256:")
        .filter(|digest| is_hex_digest(digest))
        .ok_or("插件发布缺少有效的 SHA-256 校验值")?
        .to_ascii_lowercase();

    let staging = plugin_package::install_root().join(".staging");
    fs::create_dir_all(&staging).map_err(|error| format!("无法创建插件暂存目录：{error}"))?;
    let file_name = format!("{id}-{}.peekrs", asset.version);
    let partial = staging.join(format!("{file_name}.part"));
    let package = staging.join(&file_name);
    let _ = fs::remove_file(&partial);
    let _ = fs::remove_file(&package);

    crate::log::write(&format!(
        "plugin: downloading {} -> {}",
        asset.url,
        package.display()
    ));
    if let Err(error) = crate::update::download_url_to(&asset.url, &partial) {
        let _ = fs::remove_file(&partial);
        return Err(error);
    }
    if let Err(error) = fs::rename(&partial, &package) {
        let _ = fs::remove_file(&partial);
        return Err(format!("无法保存插件包：{error}"));
    }

    let result = finish_package(id, &package, &expected, already_installed);
    let _ = fs::remove_file(&package);
    match result {
        Ok((summary, result)) => {
            crate::log::write(&format!(
                "plugin: {id} v{} verified ({})",
                summary.manifest.version, expected
            ));
            Ok(result)
        }
        Err(error) => {
            crate::log::write(&format!("plugin: {id} failed: {error}"));
            Err(error)
        }
    }
}

fn finish_package(
    id: &str,
    package: &Path,
    expected_sha256: &str,
    already_installed: bool,
) -> Result<(plugin_package::PackageSummary, InstallResult), String> {
    let actual = sha256_file(package)?;
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err("插件包 SHA-256 校验失败，已取消安装".into());
    }
    let summary = plugin_package::inspect(package)?;
    if summary.manifest.id != id {
        return Err(format!(
            "插件包声明的 id 是「{}」，与目标插件「{id}」不一致",
            summary.manifest.id
        ));
    }
    if summary.manifest.version != desired_version(package, id)? {
        return Err("插件包版本与发布版本不一致".into());
    }
    plugin_package::validate_package_abi(package)?;
    cancel_pending_uninstall(id);

    if already_installed {
        let pending = pending_dir();
        fs::create_dir_all(&pending).map_err(|error| format!("无法创建待更新目录：{error}"))?;
        let target = pending.join(format!("{id}.peekrs"));
        let hash_file = pending.join(format!("{id}.sha256"));
        let _ = fs::remove_file(&target);
        let _ = fs::remove_file(&hash_file);
        if let Err(error) = fs::rename(package, &target) {
            return Err(format!("无法保存待更新插件包：{error}"));
        }
        if let Err(error) = fs::write(&hash_file, format!("{expected_sha256}\n")) {
            let _ = fs::remove_file(&target);
            return Err(format!("无法保存待更新校验值：{error}"));
        }
        let version = summary.manifest.version.clone();
        return Ok((summary, InstallResult::PendingRestart { version }));
    }

    let (installed, dll) = plugin_package::install(package)?;
    let directory = dll
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| plugin_package::package_dir(&installed.manifest.id));
    let loaded = match crate::window::load_installed_plugin(&directory) {
        Ok(count) => count,
        Err(error) => {
            crate::log::write(&format!("plugin: installed but not loaded: {error}"));
            0
        }
    };
    let version = installed.manifest.version.clone();
    Ok((installed, InstallResult::Installed { version, loaded }))
}

/// The version encoded in the package file name (`<id>-<version>.peekrs`).
fn desired_version(package: &Path, id: &str) -> Result<String, String> {
    let stem = package
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or("插件包文件名无效")?;
    let prefix = format!("{id}-");
    let version = stem
        .strip_prefix(&prefix)
        .ok_or("插件包文件名与插件 id 不匹配")?;
    if parse_version(version).is_none() {
        return Err("插件包文件名里的版本号无效".into());
    }
    Ok(version.to_string())
}

/// Installs any verified update packages left for this start, before the host
/// maps plugin DLLs. Returns the number of packages applied.
pub fn apply_pending_updates() -> usize {
    apply_pending_removals_in(&plugin_package::install_root());
    let pending = pending_dir();
    let Ok(entries) = fs::read_dir(&pending) else {
        return 0;
    };
    let mut packages: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("peekrs"))
        })
        .collect();
    packages.sort();

    let mut applied = 0;
    for package in packages {
        let Some(id) = package
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if !is_plugin_id(&id) || official_plugin(&id).is_some_and(|plugin| plugin.bundled) {
            crate::log::write(&format!("plugin: ignoring unknown pending package {id}"));
            continue;
        }
        let hash_file = pending.join(format!("{id}.sha256"));
        if let Ok(expected) = fs::read_to_string(&hash_file) {
            match sha256_file(&package) {
                Ok(actual) if actual.eq_ignore_ascii_case(expected.trim()) => {}
                Ok(_) => {
                    crate::log::write(&format!(
                        "plugin: pending package {id} failed SHA-256 check, discarded"
                    ));
                    let _ = fs::remove_file(&package);
                    let _ = fs::remove_file(&hash_file);
                    continue;
                }
                Err(error) => {
                    crate::log::write(&format!(
                        "plugin: cannot hash pending package {id}: {error}"
                    ));
                    continue;
                }
            }
        }
        match plugin_package::install(&package) {
            Ok((summary, _)) => {
                cancel_pending_uninstall(&id);
                crate::log::write(&format!(
                    "plugin: applied pending update {} v{}",
                    summary.manifest.id, summary.manifest.version
                ));
                let _ = fs::remove_file(&package);
                let _ = fs::remove_file(&hash_file);
                applied += 1;
            }
            Err(error) => {
                crate::log::write(&format!(
                    "plugin: applying pending package {id} failed: {error}"
                ));
            }
        }
    }
    applied
}

fn pending_dir() -> PathBuf {
    plugin_package::install_root().join(".pending")
}

fn parse_release_list(body: &str) -> Result<OfficialRelease, String> {
    let value: Value =
        serde_json::from_str(body).map_err(|error| format!("解析插件发布信息失败：{error}"))?;
    let Some(releases) = value.as_array() else {
        let message = value
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|message| !message.is_empty());
        return Err(match message {
            Some(message) if message.to_ascii_lowercase().contains("rate limit") => {
                "GitHub API 请求受到限流，请稍后再试".to_string()
            }
            Some(message) => format!(
                "GitHub API 返回错误：{}",
                message.chars().take(120).collect::<String>()
            ),
            None => "插件发布信息不是列表".to_string(),
        });
    };
    let mut best: Option<(u64, u64, u64, String, &Value)> = None;
    for release in releases {
        if release
            .get("draft")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || release
                .get("prerelease")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            continue;
        }
        let Some(tag) = release.get("tag_name").and_then(Value::as_str) else {
            continue;
        };
        let Some(version) = tag.strip_prefix("plugins-v") else {
            continue;
        };
        let Some(key) = parse_version(version) else {
            continue;
        };
        if best
            .as_ref()
            .is_none_or(|current| key > (current.0, current.1, current.2))
        {
            best = Some((key.0, key.1, key.2, version.to_string(), release));
        }
    }
    let Some((_, _, _, version, release)) = best else {
        return Err("还没有找到官方插件发布".into());
    };
    let tag = format!("plugins-v{version}");
    let mut raw_assets = Vec::new();
    let mut catalog: Option<String> = None;
    if let Some(list) = release.get("assets").and_then(Value::as_array) {
        for asset in list {
            let Some(name) = asset.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(url) = asset.get("browser_download_url").and_then(Value::as_str) else {
                continue;
            };
            if name == "plugins.json" {
                if url == catalog_url(&tag) {
                    catalog = Some(url.to_string());
                }
                continue;
            }
            let Some(digest) = asset.get("digest").and_then(Value::as_str) else {
                continue;
            };
            raw_assets.push(RawAsset {
                name: name.to_string(),
                url: url.to_string(),
                digest: digest.to_string(),
            });
        }
    }
    let plugins = load_catalog(catalog.as_deref(), &tag);
    resolve_release(&tag, plugins, &raw_assets)
}

fn parse_latest_tag_from_page(page: &str) -> Option<String> {
    let mut best: Option<((u64, u64, u64), String)> = None;
    for (index, _) in page.match_indices(TAG_MARKER) {
        let after = &page[index + TAG_MARKER.len()..];
        let end = after
            .find(|ch: char| !(ch.is_ascii_digit() || ch == '.'))
            .unwrap_or(after.len());
        let version = &after[..end];
        let Some(key) = parse_version(version) else {
            continue;
        };
        if best.as_ref().is_none_or(|current| key > current.0) {
            best = Some((key, version.to_string()));
        }
    }
    best.map(|(_, version)| version)
}

fn parse_expanded_assets_html(tag: &str, html: &str) -> Result<OfficialRelease, String> {
    let positions: Vec<usize> = html
        .match_indices(ASSET_PATH_MARKER)
        .map(|(index, _)| index)
        .collect();
    let mut raw_assets: Vec<RawAsset> = Vec::new();
    let mut catalog: Option<String> = None;
    for (index, position) in positions.iter().enumerate() {
        let end = positions.get(index + 1).copied().unwrap_or(html.len());
        let segment = &html[*position..end];
        let after_marker = &segment[ASSET_PATH_MARKER.len()..];
        let Some(quote) = after_marker.find('"') else {
            continue;
        };
        let path_tail = &after_marker[..quote];
        let Some((url_tag, name)) = path_tail.split_once('/') else {
            continue;
        };
        if url_tag != tag {
            continue;
        }
        let url = format!("https://github.com{ASSET_PATH_MARKER}{path_tail}");
        if name == "plugins.json" {
            if url == catalog_url(tag) {
                catalog = Some(url);
            }
            continue;
        }
        if !name.ends_with(".peekrs") {
            continue;
        }
        let Some(digest_at) = segment.find("sha256:") else {
            continue;
        };
        let digest_rest = &segment[digest_at + "sha256:".len()..];
        if digest_rest.len() < 64 {
            continue;
        }
        let hash = &digest_rest[..64];
        if !is_hex_digest(hash) {
            continue;
        }
        raw_assets.push(RawAsset {
            name: name.to_string(),
            url,
            digest: format!("sha256:{}", hash.to_ascii_lowercase()),
        });
    }
    let plugins = load_catalog(catalog.as_deref(), tag);
    resolve_release(tag, plugins, &raw_assets)
}

fn is_official_asset_url(url: &str, id: &str, version: &str) -> bool {
    let Some(rest) = url.strip_prefix(DOWNLOAD_PREFIX) else {
        return false;
    };
    let Some((tag, name)) = rest.split_once('/') else {
        return false;
    };
    tag.strip_prefix("plugins-v")
        .and_then(parse_version)
        .is_some()
        && name == format!("{id}-{version}.peekrs")
}

fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn is_hex_digest(text: &str) -> bool {
    text.len() == 64 && text.chars().all(|ch| ch.is_ascii_hexdigit())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|error| format!("无法打开插件包校验：{error}"))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("读取插件包失败：{error}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release_json(tag: &str, assets: &[(&str, &str, &str)]) -> String {
        let assets: Vec<String> = assets
            .iter()
            .map(|(name, url, digest)| {
                format!(r#"{{"name":"{name}","browser_download_url":"{url}","digest":"{digest}"}}"#)
            })
            .collect();
        format!(
            r#"[{{"tag_name":"{tag}","draft":false,"prerelease":false,"assets":[{}]}}]"#,
            assets.join(",")
        )
    }

    #[test]
    fn parses_latest_plugin_release_and_assets() {
        let hash = "a".repeat(64);
        let tag = "plugins-v1.2.3";
        let fonts_url =
            "https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.2.3/fonts-1.2.3.peekrs";
        let body = release_json(
            tag,
            &[
                ("fonts-1.2.3.peekrs", fonts_url, &format!("sha256:{hash}")),
                (
                    "torrent-1.2.3.peekrs",
                    "https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.2.3/torrent-1.2.3.peekrs",
                    &format!("sha256:{hash}"),
                ),
            ],
        );
        let release = parse_release_list(&body).unwrap();
        assert_eq!(release.version, "1.2.3");
        let fonts = release.asset("fonts").unwrap();
        assert_eq!(fonts.url, fonts_url);
        assert_eq!(fonts.digest, format!("sha256:{hash}"));
        assert!(release.asset("torrent").is_some());
    }

    #[test]
    fn picks_newest_plugin_release() {
        let hash = "b".repeat(64);
        let old_url =
            "https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.0/fonts-1.0.0.peekrs";
        let new_url =
            "https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.1.0/fonts-1.1.0.peekrs";
        let body = format!(
            "[{},{},{}]",
            r#"{"tag_name":"v2.0.0","assets":[]}"#,
            release_json(
                "plugins-v1.0.0",
                &[("fonts-1.0.0.peekrs", old_url, &format!("sha256:{hash}"))]
            )
            .trim_start_matches('[')
            .trim_end_matches(']'),
            release_json(
                "plugins-v1.1.0",
                &[("fonts-1.1.0.peekrs", new_url, &format!("sha256:{hash}"))]
            )
            .trim_start_matches('[')
            .trim_end_matches(']')
        );
        let release = parse_release_list(&body).unwrap();
        assert_eq!(release.version, "1.1.0");
        assert_eq!(release.asset("fonts").unwrap().url, new_url);
    }

    #[test]
    fn parses_plugin_versions_independent_from_release_version() {
        let hash = "f".repeat(64);
        let release = release_json(
            "plugins-v1.0.3",
            &[
                (
                    "mesh3d-1.0.0.peekrs",
                    "https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.3/mesh3d-1.0.0.peekrs",
                    &format!("sha256:{hash}"),
                ),
                (
                    "web-1.0.1.peekrs",
                    "https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.3/web-1.0.1.peekrs",
                    &format!("sha256:{hash}"),
                ),
                (
                    "web-1.0.2.peekrs",
                    "https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.3/web-1.0.2.peekrs",
                    &format!("sha256:{hash}"),
                ),
            ],
        );
        let release = parse_release_list(&release).unwrap();
        assert_eq!(release.version, "1.0.3");
        let mesh3d = release.asset("mesh3d").unwrap();
        assert_eq!(mesh3d.version, "1.0.0");
        assert!(mesh3d.url.ends_with("/mesh3d-1.0.0.peekrs"));
        let web = release.asset("web").unwrap();
        assert_eq!(web.version, "1.0.2");
        assert!(release.asset("dxf").is_none());
    }

    #[test]
    fn rejects_non_official_assets() {
        let hash = "c".repeat(64);
        let bad = release_json(
            "plugins-v1.0.0",
            &[
                (
                    "fonts-1.0.0.peekrs",
                    "https://example.com/fonts-1.0.0.peekrs",
                    &format!("sha256:{hash}"),
                ),
                (
                    "ebook-1.0.0.peekrs",
                    "https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.0/ebook-1.0.0.peekrs",
                    "md5:1234",
                ),
            ],
        );
        assert!(parse_release_list(&bad).is_err());
    }

    #[test]
    fn falls_back_to_release_page_tags_and_digests() {
        let hash = "d".repeat(64);
        let page = r#"
            <a href="/Jonah-77/peekrs/releases/tag/v1.0.0">v1.0.0</a>
            <a href="/Jonah-77/peekrs/releases/tag/plugins-v1.0.0">plugins-v1.0.0</a>
            <a href="/Jonah-77/peekrs/releases/tag/plugins-v1.1.0">plugins-v1.1.0</a>
        "#;
        assert_eq!(parse_latest_tag_from_page(page).as_deref(), Some("1.1.0"));

        let html = format!(
            r#"
            <a href="/Jonah-77/peekrs/releases/download/plugins-v1.1.0/fonts-1.1.0.peekrs" rel="nofollow">fonts</a>
            <span>sha256:{hash}</span>
            <a href="/Jonah-77/peekrs/releases/download/plugins-v1.1.0/SHA256SUMS.txt">sums</a>
            "#
        );
        let release = parse_expanded_assets_html("plugins-v1.1.0", &html).unwrap();
        assert_eq!(release.version, "1.1.0");
        let fonts = release.asset("fonts").unwrap();
        assert_eq!(
            fonts.url,
            "https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.1.0/fonts-1.1.0.peekrs"
        );
        assert_eq!(fonts.digest, format!("sha256:{hash}"));
        assert!(release.asset("ebook").is_none());
    }

    #[test]
    fn parses_catalog_and_accepts_repo_added_plugin() {
        let catalog = r#"{
            "plugins": [
                {"id":"torrent","name":"种子摘要","bundled":true,"formats":".torrent","description":"d"},
                {"id":"new-format","name":"新格式","bundled":false,"formats":".a .b","description":"测试"}
            ]
        }"#;
        let plugins = parse_catalog(catalog).unwrap();
        assert_eq!(plugins.len(), 2);
        assert!(plugins[0].bundled);
        assert_eq!(plugins[1].id, "new-format");
        assert_eq!(plugins[1].formats, ".a .b");

        let hash = "e".repeat(64);
        let raw = vec![RawAsset {
            name: "new-format-2.0.0.peekrs".into(),
            url: "https://github.com/Jonah-77/peekrs/releases/download/plugins-v2.0.0/new-format-2.0.0.peekrs".into(),
            digest: format!("sha256:{hash}"),
        }];
        let release = resolve_release("plugins-v2.0.0", plugins, &raw).unwrap();
        assert_eq!(release.plugins.len(), 2);
        assert_eq!(release.asset("new-format").unwrap().version, "2.0.0");
        assert!(release.asset("torrent").is_none());
    }

    #[test]
    fn reports_api_rate_limit_in_plain_language() {
        let error = parse_release_list(r#"{"message":"API rate limit exceeded for 192.0.2.1."}"#)
            .unwrap_err();
        assert!(error.contains("限流"));
        let other = parse_release_list(r#"{"message":"Not Found"}"#).unwrap_err();
        assert!(other.contains("Not Found"));
    }

    #[test]
    fn rejects_catalog_without_valid_plugins() {
        assert!(parse_catalog(r#"{"plugins":[]}"#).is_err());
        assert!(parse_catalog(r#"{"plugins":[{"id":"BAD ID"}]}"#).is_err());
    }

    #[test]
    fn checks_official_asset_url() {
        assert!(is_official_asset_url(
            "https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.0/fonts-1.0.0.peekrs",
            "fonts",
            "1.0.0"
        ));
        assert!(!is_official_asset_url(
            "https://github.com/other/peekrs/releases/download/plugins-v1.0.0/fonts-1.0.0.peekrs",
            "fonts",
            "1.0.0"
        ));
        assert!(!is_official_asset_url(
            "https://github.com/Jonah-77/peekrs/releases/download/plugins-v1.0.0/ebook-1.0.0.peekrs",
            "fonts",
            "1.0.0"
        ));
    }

    #[test]
    fn uninstall_removes_plugin_and_queued_update() {
        let root =
            std::env::temp_dir().join(format!("peekrs-uninstall-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("fonts")).unwrap();
        fs::write(root.join("fonts").join("manifest.txt"), "id=fonts").unwrap();
        fs::create_dir_all(root.join(".pending")).unwrap();
        fs::write(root.join(".pending").join("fonts.peekrs"), b"zip").unwrap();
        fs::write(root.join(".pending").join("fonts.sha256"), b"hash").unwrap();

        assert_eq!(
            uninstall_from_root(&root, "fonts").unwrap(),
            UninstallResult::Removed
        );
        assert!(!root.join("fonts").exists());
        assert!(!root.join(".pending").join("fonts.peekrs").exists());
        assert!(!root.join(".pending").join("fonts.sha256").exists());
        assert!(pending_removals_in(&root).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pending_uninstall_is_applied_before_loading() {
        let root =
            std::env::temp_dir().join(format!("peekrs-pending-remove-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("dxf")).unwrap();
        fs::write(root.join("dxf").join("manifest.txt"), "id=dxf").unwrap();
        fs::create_dir_all(root.join(".pending")).unwrap();
        fs::write(root.join(".pending").join("dxf.peekrs"), b"zip").unwrap();
        fs::create_dir_all(root.join(".remove")).unwrap();
        fs::write(root.join(".remove").join("dxf"), b"pending\n").unwrap();

        assert_eq!(pending_removals_in(&root).len(), 1);
        assert_eq!(apply_pending_removals_in(&root), 1);
        assert!(!root.join("dxf").exists());
        assert!(!root.join(".pending").join("dxf.peekrs").exists());
        assert!(pending_removals_in(&root).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bundled_plugin_cannot_be_uninstalled() {
        assert!(uninstall_plugin("web").is_err());
        assert!(uninstall_plugin("torrent").is_err());
        assert!(uninstall_plugin("../x").is_err());
    }
}
