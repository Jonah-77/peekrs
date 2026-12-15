//! About box and update check.
//!
//! The update check talks to the GitHub releases API over WinHTTP - no extra
//! crate, no bundled TLS stack, and it honours the system proxy. It runs on a
//! worker thread because the message loop must never wait on the network.

use std::ffi::c_void;

use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND,
};

const API_HOST: &str = "api.github.com";
const API_PATH: &str = "/repos/Jonah-77/peekrs/releases/latest";
const USER_AGENT: &str = "peekrs-update-check";
const REPO: &str = "https://github.com/Jonah-77/peekrs";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn message(title: &str, body: &str, flags: u32) {
    let title = wide(title);
    let body = wide(body);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(body.as_ptr()),
            PCWSTR(title.as_ptr()),
            windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE(flags | MB_SETFOREGROUND.0),
        );
    }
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

/// Runs on a worker thread: fetch the newest release tag and tell the user how
/// it compares to this build.
pub fn check_for_update() {
    match latest_release() {
        Ok(tag) => {
            let current = format!("v{}", env!("CARGO_PKG_VERSION"));
            let body = if tag.trim_start_matches('v') == current.trim_start_matches('v') {
                format!("已经是最新版本（{current}）。")
            } else {
                format!("发现新版本 {tag}，当前是 {current}。\n\n{REPO}/releases")
            };
            message("检查更新", &body, MB_OK.0 | MB_ICONINFORMATION.0);
        }
        Err(error) => message(
            "检查更新",
            &format!("没能拿到最新版本：{error}\n\n可以直接看 {REPO}/releases"),
            MB_OK.0 | MB_ICONERROR.0,
        ),
    }
}

fn latest_release() -> Result<String, String> {
    let body = https_get()?;

    // Enough of a JSON parser for one field: the API answer is small and the
    // only thing needed is the tag.
    let key = "\"tag_name\":\"";
    if let Some(start) = body.find(key) {
        let rest = &body[start + key.len()..];
        let end = rest.find('"').ok_or("tag_name 格式不对")?;
        return Ok(rest[..end].to_string());
    }

    // No tag means the API answered with something else - most often a 404
    // because the repository has no published release yet.
    if body.contains("\"message\":\"Not Found\"") {
        return Err("仓库还没有发布 release".to_string());
    }

    let api_message = "\"message\":\"";
    if let Some(start) = body.find(api_message) {
        let rest = &body[start + api_message.len()..];
        if let Some(end) = rest.find('"') {
            return Err(rest[..end].to_string());
        }
    }

    Err("返回内容里没有 tag_name".to_string())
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

fn https_get() -> Result<String, String> {
    let agent = wide(&format!("peekrs/{}", env!("CARGO_PKG_VERSION")));
    let host = wide(API_HOST);
    let path = wide(API_PATH);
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
            return Err(format!("连不上 {API_HOST}"));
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
}
