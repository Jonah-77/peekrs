//! Release check and update download.
//!
//! The release check talks to the GitHub releases API over WinHTTP - no extra
//! crate, no bundled TLS stack, and it honours the system proxy. It runs on a
//! worker thread because the message loop must never wait on the network.
//!
//! Checking for updates never installs or restarts anything: when a newer
//! release exists the user is asked whether to download the portable package,
//! and the zip lands on the Desktop.

use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_Desktop, SHGetKnownFolderPath};

const API_HOST: &str = "api.github.com";
const API_PATH: &str = "/repos/Jonah-77/peekrs/releases/latest";
const USER_AGENT: &str = "peekrs-update-check";
const REPO: &str = "https://github.com/Jonah-77/peekrs";
const DOWNLOAD_LIMIT: usize = 64 * 1024 * 1024;
static DOWNLOAD_RECEIVED: AtomicU64 = AtomicU64::new(0);
static DOWNLOAD_TOTAL: AtomicU64 = AtomicU64::new(0);

/// Bytes received and expected total for the update download in progress.
pub fn download_progress() -> (u64, u64) {
    (
        DOWNLOAD_RECEIVED.load(Ordering::Relaxed),
        DOWNLOAD_TOTAL.load(Ordering::Relaxed),
    )
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate { current: String, latest: String },
    Newer { current: String, latest: String },
    Failed(String),
}

pub struct DownloadOutcome {
    pub latest: String,
    pub result: Result<PathBuf, String>,
}

struct Release {
    tag: String,
    download_url: Option<String>,
}

/// Runs on a worker thread: fetch the newest release tag and compare it with
/// this build. The outcome is returned to the settings page, which renders it
/// inline instead of opening message boxes.
pub fn check_latest() -> CheckOutcome {
    crate::log::write("update: checking for updates");
    let release = match latest_release() {
        Ok(release) => release,
        Err(error) => {
            crate::log::write(&format!("update: release lookup failed: {error}"));
            return CheckOutcome::Failed(error);
        }
    };
    crate::log::write(&format!("update: latest release is {}", release.tag));

    let current = format!("v{}", env!("CARGO_PKG_VERSION"));
    if is_newer(&release.tag, &current) {
        CheckOutcome::Newer {
            current,
            latest: release.tag,
        }
    } else {
        crate::log::write("update: already up to date");
        CheckOutcome::UpToDate {
            current,
            latest: release.tag,
        }
    }
}

/// Downloads the portable package for `tag` onto the Desktop. Nothing is
/// unpacked, replaced or restarted here.
pub fn download_by_tag(tag: &str) -> Result<PathBuf, String> {
    DOWNLOAD_RECEIVED.store(0, Ordering::Relaxed);
    DOWNLOAD_TOTAL.store(0, Ordering::Relaxed);
    let release = Release {
        tag: tag.to_string(),
        download_url: None,
    };
    crate::log::write(&format!("update: downloading release {}", release.tag));
    download_update(&release)
}

pub(crate) fn is_newer(latest: &str, current: &str) -> bool {
    let parse = |text: &str| -> Vec<u64> {
        text.trim_start_matches(['v', 'V'])
            .split('.')
            .map(|part| {
                part.chars()
                    .take_while(|ch| ch.is_ascii_digit())
                    .collect::<String>()
                    .parse::<u64>()
                    .unwrap_or(0)
            })
            .collect()
    };
    let latest = parse(latest);
    let current = parse(current);
    let count = latest.len().max(current.len());
    for index in 0..count {
        let a = latest.get(index).copied().unwrap_or(0);
        let b = current.get(index).copied().unwrap_or(0);
        if a != b {
            return a > b;
        }
    }
    false
}

fn latest_release() -> Result<Release, String> {
    match api_release() {
        Ok(release) => Ok(release),
        Err(api_error) => {
            // The API allows only 60 unauthenticated requests per hour per IP,
            // which a shared connection can burn through quickly. The public
            // releases feed has no such quota, so fall back to it before giving
            // up - the download URL can be built from the tag alone.
            crate::log::write(&format!(
                "update: API failed ({api_error}), trying atom feed"
            ));
            atom_release().map_err(|feed_error| format!("{api_error}；备用源也失败：{feed_error}"))
        }
    }
}

fn api_release() -> Result<Release, String> {
    let body = https_get(API_HOST, API_PATH)?;

    let key = "\"tag_name\":\"";
    let tag = if let Some(start) = body.find(key) {
        let rest = &body[start + key.len()..];
        let end = rest.find('"').ok_or("tag_name 格式不对")?;
        rest[..end].to_string()
    } else {
        // No tag means the API answered with something else - most often a 404
        // because the repository has no published release yet.
        if body.contains("\"message\":\"Not Found\"") {
            return Err("仓库还没有发布 release".to_string());
        }
        let api_message = "\"message\":\"";
        if let Some(start) = body.find(api_message) {
            let rest = &body[start + api_message.len()..];
            if let Some(end) = rest.find('"') {
                return Err(rest[..end].trim().to_string());
            }
        }
        return Err("返回内容里没有 tag_name".to_string());
    };

    let download_url = find_download_url(&body, &tag);
    Ok(Release { tag, download_url })
}

fn atom_release() -> Result<Release, String> {
    let body = https_get("github.com", "/Jonah-77/peekrs/releases.atom")?;
    let tag = parse_atom_tag(&body).ok_or("订阅源里没有 release 链接")?;
    Ok(Release {
        tag,
        download_url: None,
    })
}

/// Pulls the newest tag out of GitHub's releases Atom feed (`/releases/tag/...`).
fn parse_atom_tag(body: &str) -> Option<String> {
    let marker = "/releases/tag/";
    let start = body.find(marker)? + marker.len();
    let rest = &body[start..];
    let end = rest.find(['"', '<']).unwrap_or(rest.len());
    let tag = &rest[..end];
    if tag.is_empty() {
        return None;
    }
    Some(tag.to_string())
}

/// Picks the Windows zip asset out of the release JSON. Falls back to the
/// first `.zip` asset or to the URL convention when the field is absent.
fn find_download_url(body: &str, tag: &str) -> Option<String> {
    let key = "\"browser_download_url\":\"";
    let mut rest = body;
    let mut fallback = None;
    let version = tag.trim_start_matches(['v', 'V']);
    while let Some(start) = rest.find(key) {
        let after = &rest[start + key.len()..];
        let Some(end) = after.find('"') else {
            break;
        };
        let url = &after[..end];
        if url.ends_with(".zip") {
            let name = url.rsplit('/').next().unwrap_or("");
            if name.contains(version) && name.contains("win64") {
                return Some(url.to_string());
            }
            if fallback.is_none() {
                fallback = Some(url.to_string());
            }
        }
        rest = &after[end..];
    }
    fallback
}

/// Downloads the release zip straight onto the Desktop. Nothing is unpacked,
/// replaced or restarted: the user gets the package and decides when to switch.
fn download_update(release: &Release) -> Result<PathBuf, String> {
    let version = release.tag.trim_start_matches(['v', 'V']);
    let url = release.download_url.clone().unwrap_or_else(|| {
        format!(
            "{REPO}/releases/download/{tag}/peekrs-{version}-win64-portable.zip",
            tag = release.tag
        )
    });
    let file_name = download_file_name(&url, &release.tag);
    let desktop = desktop_dir()?;
    let target = desktop.join(&file_name);

    // Write under a temporary name first so an interrupted download never
    // leaves a half-written zip looking like a finished update package.
    let partial = desktop.join(format!("{file_name}.part"));
    let _ = fs::remove_file(&partial);
    crate::log::write(&format!(
        "update: downloading {url} -> {}",
        target.display()
    ));
    if let Err(error) = https_download(&url, &partial) {
        let _ = fs::remove_file(&partial);
        return Err(error);
    }
    if target.exists() {
        fs::remove_file(&target).map_err(|error| format!("无法替换旧的更新包：{error}"))?;
    }
    fs::rename(&partial, &target).map_err(|error| {
        let _ = fs::remove_file(&partial);
        format!("无法保存更新包到桌面：{error}")
    })?;
    Ok(target)
}

/// File name the downloaded package takes on the Desktop. Release assets are
/// named `peekrs-<version>-win64-portable.zip`; anything else gets the standard name.
fn download_file_name(url: &str, tag: &str) -> String {
    let from_url = url
        .rsplit('/')
        .next()
        .map(|name| name.split(['?', '#']).next().unwrap_or(name))
        .filter(|name| {
            !name.is_empty()
                && name.ends_with(".zip")
                && !name.contains(['/', '\\', ':'])
                && name.chars().all(|ch| !ch.is_control())
        });
    from_url.map(str::to_string).unwrap_or_else(|| {
        let version = tag.trim_start_matches(['v', 'V']);
        format!("peekrs-{version}-win64-portable.zip")
    })
}

/// The user's real Desktop folder, including OneDrive-redirected desktops.
fn desktop_dir() -> Result<PathBuf, String> {
    // SAFETY: SHGetKnownFolderPath hands back a CoTaskMem-allocated string that
    // is copied out and freed before returning.
    unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Desktop, Default::default(), None)
            .map_err(|error| format!("找不到桌面文件夹：{error}"))?;
        let path = raw.to_string().map(PathBuf::from);
        CoTaskMemFree(Some(raw.0 as *const c_void));
        let path = path.map_err(|error| format!("桌面路径无效：{error}"))?;
        if !path.is_dir() {
            return Err(format!("桌面文件夹不存在：{}", path.display()));
        }
        Ok(path)
    }
}

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// Reads a small JSON response from GitHub's API.
pub(crate) fn github_api_get(path_text: &str) -> Result<String, String> {
    https_get_with_accept(API_HOST, path_text, "application/vnd.github+json")
}

/// Reads a GitHub web page (used as a quota-free fallback when the API is
/// rate-limited on a shared connection).
pub(crate) fn github_web_get(path_text: &str) -> Result<String, String> {
    https_get_with_accept("github.com", path_text, "text/html")
}

/// Reads a small text asset hosted on an official GitHub release.
pub(crate) fn github_asset_get(url: &str) -> Result<String, String> {
    let (host, path_text) = split_https(url)?;
    if host != "github.com" {
        return Err(format!("资源地址不是 GitHub：{url}"));
    }
    https_get_with_accept(host, path_text, "application/octet-stream")
}

/// Downloads an already-vetted official URL to `dest`.
pub(crate) fn download_url_to(url: &str, dest: &Path) -> Result<(), String> {
    DOWNLOAD_RECEIVED.store(0, Ordering::Relaxed);
    DOWNLOAD_TOTAL.store(0, Ordering::Relaxed);
    https_download(url, dest)
}

fn https_get(host_text: &str, path_text: &str) -> Result<String, String> {
    https_get_with_accept(host_text, path_text, "application/vnd.github+json")
}

fn https_get_with_accept(host_text: &str, path_text: &str, accept: &str) -> Result<String, String> {
    let agent = wide(&format!("peekrs/{}", env!("CARGO_PKG_VERSION")));
    let host = wide(host_text);
    let path = wide(path_text);
    let verb = wide("GET");

    // SAFETY: every handle is wrapped in `Handle` so it is closed on every path,
    // including the early returns below.
    unsafe {
        let session = WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("无法初始化 WinHTTP".to_string());
        }
        let session = Handle(session);
        let _ = WinHttpSetTimeouts(session.0, 4_000, 4_000, 4_000, 8_000);

        let connection = WinHttpConnect(session.0, PCWSTR(host.as_ptr()), 443, 0);
        if connection.is_null() {
            return Err(format!("连不上 {host_text}"));
        }
        let connection = Handle(connection);

        let request = WinHttpOpenRequest(
            connection.0,
            PCWSTR(verb.as_ptr()),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if request.is_null() {
            return Err("无法创建请求".to_string());
        }
        let request = Handle(request);
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS.to_le_bytes();
        let _ = WinHttpSetOption(
            Some(request.0 as *const c_void),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy),
        );

        // GitHub rejects requests without a User-Agent. The length passed to WinHTTP
        // excludes the trailing NUL, so this vector is built without one - an embedded
        // NUL makes the call fail with E_INVALIDARG.
        let headers: Vec<u16> = format!("User-Agent: {USER_AGENT}\r\nAccept: {accept}\r\n")
            .encode_utf16()
            .collect();

        WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0)
            .map_err(|error| format!("发送请求失败：{error}"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|error| format!("没有收到响应：{error}"))?;

        let mut body = Vec::new();
        loop {
            let mut chunk = [0u8; 4096];
            let mut read = 0u32;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr() as *mut c_void,
                chunk.len() as u32,
                &mut read,
            )
            .map_err(|error| format!("读取响应失败：{error}"))?;

            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read as usize]);

            // The release payload is normally a few KiB; the plugin release
            // list can be larger, so allow up to 512 KiB before truncating.
            if body.len() > 512 * 1024 {
                break;
            }
        }

        Ok(String::from_utf8_lossy(&body).into_owned())
    }
}

/// Splits an `https://host/path` URL into its two halves.
fn split_https(url: &str) -> Result<(&str, &str), String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| format!("更新地址不是 HTTPS：{url}"))?;
    let (host, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if host.is_empty() {
        return Err("更新地址缺少主机名".to_string());
    }
    Ok((host, path))
}

fn https_download(url: &str, dest: &Path) -> Result<(), String> {
    let (host_text, path_text) = split_https(url)?;
    let agent = wide(&format!("peekrs/{}", env!("CARGO_PKG_VERSION")));
    let host = wide(host_text);
    let path = wide(path_text);
    let verb = wide("GET");

    unsafe {
        let session = WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("无法初始化 WinHTTP".to_string());
        }
        let session = Handle(session);
        let _ = WinHttpSetTimeouts(session.0, 6_000, 6_000, 10_000, 30_000);

        let connection = WinHttpConnect(session.0, PCWSTR(host.as_ptr()), 443, 0);
        if connection.is_null() {
            return Err(format!("连不上 {host_text}"));
        }
        let connection = Handle(connection);

        let request = WinHttpOpenRequest(
            connection.0,
            PCWSTR(verb.as_ptr()),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if request.is_null() {
            return Err("无法创建下载请求".to_string());
        }
        let request = Handle(request);

        // Release downloads redirect to GitHub's object storage.
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS.to_le_bytes();
        let _ = WinHttpSetOption(
            Some(request.0 as *const c_void),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy),
        );

        let headers: Vec<u16> =
            format!("User-Agent: {USER_AGENT}\r\nAccept: application/octet-stream\r\n")
                .encode_utf16()
                .collect();
        WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0)
            .map_err(|error| format!("发送下载请求失败：{error}"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|error| format!("下载没有响应：{error}"))?;

        let mut status: u32 = 0;
        let mut length = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut length,
            std::ptr::null_mut(),
        );
        if !(200..300).contains(&status) {
            return Err(format!("下载地址返回 HTTP {status}"));
        }

        let mut content_length: u32 = 0;
        let mut length = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut content_length as *mut u32 as *mut c_void),
            &mut length,
            std::ptr::null_mut(),
        );
        DOWNLOAD_TOTAL.store(u64::from(content_length), Ordering::Relaxed);

        let mut file = File::create(dest).map_err(|error| format!("无法写入下载文件：{error}"))?;
        let mut total = 0usize;
        loop {
            let mut chunk = [0u8; 64 * 1024];
            let mut read = 0u32;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr() as *mut c_void,
                chunk.len() as u32,
                &mut read,
            )
            .map_err(|error| format!("下载中断：{error}"))?;
            if read == 0 {
                break;
            }
            total += read as usize;
            DOWNLOAD_RECEIVED.store(total as u64, Ordering::Relaxed);
            if total > DOWNLOAD_LIMIT {
                return Err("更新包超过大小上限".to_string());
            }
            file.write_all(&chunk[..read as usize])
                .map_err(|error| format!("写入更新包失败：{error}"))?;
        }
        if total == 0 {
            return Err("下载到的更新包是空的".to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_tag() {
        let body = r#"{"url":"x","tag_name":"v0.3.0","name":"0.3.0"}"#;
        let key = "\"tag_name\":\"";
        let start = body.find(key).unwrap() + key.len();
        let rest = &body[start..];
        assert_eq!(&rest[..rest.find('"').unwrap()], "v0.3.0");
    }

    #[test]
    fn wide_is_nul_terminated() {
        let text = wide("hi");
        assert_eq!(text.last(), Some(&0));
    }

    #[test]
    fn version_comparison_is_numeric() {
        assert!(is_newer("v0.10.0", "v0.9.0"));
        assert!(is_newer("v1.0.0", "v0.9.9"));
        assert!(is_newer("v0.9.1", "v0.9.0"));
        assert!(!is_newer("v0.9.0", "v0.9.0"));
        assert!(!is_newer("v0.8.9", "v0.9.0"));
        assert!(!is_newer("v0.9", "v0.9.0"));
    }

    #[test]
    fn picks_windows_zip_asset() {
        let body = r#"{"tag_name":"v0.10.0","assets":[
            {"name":"peekrs-0.10.0-win64-portable.zip","browser_download_url":"https://github.com/Jonah-77/peekrs/releases/download/v0.10.0/peekrs-0.10.0-win64-portable.zip"},
            {"name":"other.zip","browser_download_url":"https://github.com/Jonah-77/peekrs/releases/download/v0.10.0/other.zip"}
        ]}"#;
        assert_eq!(
            find_download_url(body, "v0.10.0").as_deref(),
            Some("https://github.com/Jonah-77/peekrs/releases/download/v0.10.0/peekrs-0.10.0-win64-portable.zip")
        );
    }

    #[test]
    fn splits_https_url() {
        assert_eq!(
            split_https("https://github.com/a/b.zip").unwrap(),
            ("github.com", "/a/b.zip")
        );
        assert!(split_https("http://example.com/x").is_err());
    }

    #[test]
    fn parses_atom_feed_tag() {
        let feed = r#"<entry><id>tag:github.com,2008:Repository/1/v0.9.0</id><link rel="alternate" type="text/html" href="https://github.com/Jonah-77/peekrs/releases/tag/v0.9.0"/></entry>"#;
        assert_eq!(parse_atom_tag(feed).as_deref(), Some("v0.9.0"));
        assert_eq!(parse_atom_tag("<feed></feed>"), None);
    }

    #[test]
    fn download_name_comes_from_the_asset_url() {
        let url =
            "https://github.com/Jonah-77/peekrs/releases/download/v0.17.0/peekrs-0.17.0-win64-portable.zip";
        assert_eq!(
            download_file_name(url, "v0.17.0"),
            "peekrs-0.17.0-win64-portable.zip"
        );
    }

    #[test]
    fn download_name_falls_back_to_the_standard_name() {
        assert_eq!(
            download_file_name("https://example.com/not-a-zip", "v0.17.0"),
            "peekrs-0.17.0-win64-portable.zip"
        );
        assert_eq!(
            download_file_name("https://example.com/x/peekrs.exe", "v0.17.0"),
            "peekrs-0.17.0-win64-portable.zip"
        );
    }

    #[test]
    fn desktop_folder_resolves() {
        let desktop = desktop_dir().expect("desktop folder should resolve");
        assert!(desktop.is_dir());
    }
}
