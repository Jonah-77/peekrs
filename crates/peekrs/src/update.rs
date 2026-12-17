//! About box, release check and one-click self-update.
//!
//! The release check talks to the GitHub releases API over WinHTTP - no extra
//! crate, no bundled TLS stack, and it honours the system proxy. It runs on a
//! worker thread because the message loop must never wait on the network.
//!
//! Installing an update cannot overwrite files that are still in use, so the
//! download is unpacked into a staging folder first and a tiny PowerShell
//! helper takes over: it waits for this process to exit, copies the staged
//! files over the install folder and starts the new build.

use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_SETFOREGROUND,
    MB_YESNO, MESSAGEBOX_STYLE,
};

const API_HOST: &str = "api.github.com";
const API_PATH: &str = "/repos/Jonah-77/peekrs/releases/latest";
const USER_AGENT: &str = "peekrs-update-check";
const REPO: &str = "https://github.com/Jonah-77/peekrs";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DOWNLOAD_LIMIT: usize = 64 * 1024 * 1024;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn message_box(title: &str, body: &str, flags: u32) -> i32 {
    let title = wide(title);
    let body = wide(body);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(body.as_ptr()),
            PCWSTR(title.as_ptr()),
            MESSAGEBOX_STYLE(flags | MB_SETFOREGROUND.0),
        )
        .0
    }
}

fn message(title: &str, body: &str, flags: u32) {
    message_box(title, body, flags);
}

fn ask(title: &str, body: &str) -> bool {
    message_box(title, body, MB_YESNO.0 | MB_ICONQUESTION.0) == IDYES.0
}

pub fn about() {
    let body = format!(
        "peekrs {version}\n\
         选中文件按空格预览，左右键在同目录翻页。\n\n\
         插件 ABI：v{abi}\n\
         程序：{exe}\n\
         日志：{log}\n\
         源码：{repo}\n\n\
         MIT License · Copyright (c) 2026 Jonah-77",
        version = env!("CARGO_PKG_VERSION"),
        abi = peekrs_abi::ABI_VERSION,
        exe = std::env::current_exe()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| "（未知）".to_string()),
        log = crate::log::path()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "（未知）".to_string()),
        repo = REPO,
    );

    message("关于 peekrs", &body, MB_OK.0 | MB_ICONINFORMATION.0);
}

struct Release {
    tag: String,
    download_url: Option<String>,
}

/// Runs on a worker thread: fetch the newest release tag and, when it is newer
/// than this build, offer to download and install it.
pub fn check_for_update() {
    crate::log::write("update: checking for updates");
    let release = match latest_release() {
        Ok(release) => release,
        Err(error) => {
            crate::log::write(&format!("update: release lookup failed: {error}"));
            message(
                "检查更新",
                &format!("没能拿到最新版本：{error}\n\n可以直接看 {REPO}/releases"),
                MB_OK.0 | MB_ICONERROR.0,
            );
            return;
        }
    };
    crate::log::write(&format!("update: latest release is {}", release.tag));

    let current = format!("v{}", env!("CARGO_PKG_VERSION"));
    if !is_newer(&release.tag, &current) {
        crate::log::write("update: already up to date");
        message(
            "检查更新",
            &format!("已经是最新版本（{current}）。"),
            MB_OK.0 | MB_ICONINFORMATION.0,
        );
        return;
    }

    let body = format!(
        "发现新版本 {tag}（当前 {current}）。\n\n\
         是否现在下载并安装？\n\
         安装完成后 peekrs 会自动重启。",
        tag = release.tag,
    );
    if !ask("检查更新", &body) {
        crate::log::write("update: user declined");
        return;
    }
    crate::log::write("update: user accepted");

    match install(&release) {
        Ok(()) => {
            crate::log::write("update: helper started, quitting");
            // The helper script is already waiting for this process to exit.
            crate::window::request_quit();
        }
        Err(error) => {
            crate::log::write(&format!("update: install failed: {error}"));
            message(
                "更新失败",
                &format!("{error}\n\n也可以手动下载：{REPO}/releases"),
                MB_OK.0 | MB_ICONERROR.0,
            );
        }
    }
}

fn is_newer(latest: &str, current: &str) -> bool {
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

/// Downloads the release zip, unpacks it and hands over to the helper script.
fn install(release: &Release) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| format!("找不到当前程序路径：{error}"))?;
    let install_dir = exe
        .parent()
        .ok_or_else(|| "找不到安装目录".to_string())?
        .to_path_buf();
    let exe_name = exe
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("peekrs.exe")
        .to_string();

    // Fail fast when the install folder is read-only (for example Program
    // Files without elevation): do not download anything in that case.
    let probe = install_dir.join(".peekrs-update-probe");
    fs::write(&probe, b"peekrs")
        .map_err(|error| format!("安装目录不可写（{error}），请手动下载更新包"))?;
    let _ = fs::remove_file(&probe);
    crate::log::write(&format!("update: install dir {}", install_dir.display()));

    let update_dir = base_dir()?.join("update");
    fs::create_dir_all(&update_dir).map_err(|error| format!("无法创建更新目录：{error}"))?;
    let staging = update_dir.join("staging");
    if staging.exists() {
        fs::remove_dir_all(&staging).map_err(|error| format!("无法清理旧的更新缓存：{error}"))?;
    }
    let zip_path = update_dir.join("peekrs-update.zip");

    let version = release.tag.trim_start_matches(['v', 'V']);
    let url = release.download_url.clone().unwrap_or_else(|| {
        format!(
            "{REPO}/releases/download/{tag}/peekrs-{version}-win64.zip",
            tag = release.tag
        )
    });
    crate::log::write(&format!("update: downloading {url}"));
    https_download(&url, &zip_path)?;
    crate::log::write("update: download finished");
    if let Err(error) = extract_zip(&zip_path, &staging) {
        let _ = fs::remove_file(&zip_path);
        return Err(format!("更新包解压失败：{error}"));
    }
    let _ = fs::remove_file(&zip_path);
    crate::log::write("update: unpacked");

    if !staging.join(&exe_name).is_file() {
        return Err("更新包里没有 peekrs.exe，已放弃安装".to_string());
    }

    let script = update_dir.join("apply-update.ps1");
    fs::write(&script, APPLY_SCRIPT).map_err(|error| format!("无法写入更新脚本：{error}"))?;
    let log = update_dir.join("apply-update.log");

    let powershell = std::env::var_os("SystemRoot")
        .map(|root| {
            PathBuf::from(root)
                .join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe")
        })
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("powershell.exe"));

    let mut command = Command::new(powershell);
    command
        .arg("-NoProfile")
        .arg("-ExecutionPolicy")
        .arg("Bypass")
        .arg("-WindowStyle")
        .arg("Hidden")
        .arg("-File")
        .arg(&script)
        .arg("-WaitPid")
        .arg(std::process::id().to_string())
        .arg("-From")
        .arg(&staging)
        .arg("-To")
        .arg(&install_dir)
        .arg("-Exe")
        .arg(&exe_name)
        .arg("-Log")
        .arg(&log)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    command
        .spawn()
        .map_err(|error| format!("无法启动更新脚本：{error}"))?;
    crate::log::write("update: apply script launched");
    Ok(())
}

fn base_dir() -> Result<PathBuf, String> {
    if let Some(config) = crate::config::path() {
        if let Some(dir) = config.parent() {
            return Ok(dir.to_path_buf());
        }
    }
    Ok(std::env::temp_dir().join("peekrs"))
}

fn extract_zip(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|error| error.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|error| error.to_string())?;
    fs::create_dir_all(dest).map_err(|error| error.to_string())?;
    let mut total: u64 = 0;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|error| error.to_string())?;
        let Some(relative) = entry.enclosed_name() else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        let out = dest.join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(&out).map_err(|error| error.to_string())?;
            continue;
        }
        total = total.saturating_add(entry.size());
        if total > 256 * 1024 * 1024 {
            return Err("解压后体积超过上限".to_string());
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let mut output = File::create(&out).map_err(|error| error.to_string())?;
        std::io::copy(&mut entry, &mut output).map_err(|error| error.to_string())?;
    }
    Ok(())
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

fn https_get(host_text: &str, path_text: &str) -> Result<String, String> {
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
        let headers: Vec<u16> =
            format!("User-Agent: {USER_AGENT}\r\nAccept: application/vnd.github+json\r\n")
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

            // The release payload is a few KiB; anything larger is not something
            // this check needs.
            if body.len() > 64 * 1024 {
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

/// Helper run after peekrs exits: copies the staged files over the install
/// folder (the exe last) and starts the new build. Kept ASCII-only because it
/// is passed to Windows PowerShell, and paths arrive as arguments so spaces and
/// non-ASCII folder names survive.
const APPLY_SCRIPT: &str = r#"param(
    [int]$WaitPid,
    [string]$From,
    [string]$To,
    [string]$Exe,
    [string]$Log
)
$ErrorActionPreference = 'Stop'
try {
    $deadline = (Get-Date).AddSeconds(45)
    while ((Get-Date) -lt $deadline) {
        $running = Get-Process -Id $WaitPid -ErrorAction SilentlyContinue
        if (-not $running) { break }
        Start-Sleep -Milliseconds 200
    }
    Start-Sleep -Milliseconds 500
    $fromFull = [System.IO.Path]::GetFullPath($From)
    $files = Get-ChildItem -LiteralPath $fromFull -Recurse -File | Sort-Object { if ($_.Name -eq $Exe) { 1 } else { 0 } }
    foreach ($item in $files) {
        $rel = $item.FullName.Substring($fromFull.Length).TrimStart('\')
        $dest = Join-Path $To $rel
        $dir = Split-Path -Parent $dest
        if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
        Copy-Item -LiteralPath $item.FullName -Destination $dest -Force
    }
    Start-Process -FilePath (Join-Path $To $Exe) -WorkingDirectory $To
    Set-Content -LiteralPath $Log -Value ("ok " + (Get-Date -Format o)) -Encoding UTF8
    Remove-Item -LiteralPath $fromFull -Recurse -Force -ErrorAction SilentlyContinue
} catch {
    Set-Content -LiteralPath $Log -Value ("error " + $_.Exception.Message) -Encoding UTF8
    try { Start-Process -FilePath (Join-Path $To $Exe) -WorkingDirectory $To } catch { }
}
"#;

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
            {"name":"peekrs-0.10.0-win64.zip","browser_download_url":"https://github.com/Jonah-77/peekrs/releases/download/v0.10.0/peekrs-0.10.0-win64.zip"},
            {"name":"other.zip","browser_download_url":"https://github.com/Jonah-77/peekrs/releases/download/v0.10.0/other.zip"}
        ]}"#;
        assert_eq!(
            find_download_url(body, "v0.10.0").as_deref(),
            Some("https://github.com/Jonah-77/peekrs/releases/download/v0.10.0/peekrs-0.10.0-win64.zip")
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
    fn extracts_zip_entries() {
        let dir = std::env::temp_dir().join(format!("peekrs-zip-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("sample.zip");
        {
            let mut writer = zip::ZipWriter::new(File::create(&zip_path).unwrap());
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            writer.start_file("peekrs.exe", options).unwrap();
            writer.write_all(b"exe-bytes").unwrap();
            writer.start_file("plugins/demo.dll", options).unwrap();
            writer.write_all(b"dll-bytes").unwrap();
            writer.finish().unwrap();
        }
        let dest = dir.join("out");
        extract_zip(&zip_path, &dest).unwrap();
        assert_eq!(fs::read(dest.join("peekrs.exe")).unwrap(), b"exe-bytes");
        assert_eq!(
            fs::read(dest.join("plugins").join("demo.dll")).unwrap(),
            b"dll-bytes"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
