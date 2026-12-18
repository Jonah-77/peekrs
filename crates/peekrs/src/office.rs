//! Office previews (Word, Excel, PowerPoint).
//!
//! Two routes, tried in order:
//!
//! 1. The system preview handler Office registered for the file's extension
//!    (`office_host`): it draws the document straight into the preview's
//!    content container, using the installed Word / Excel / PowerPoint in a
//!    separate apartment thread. No PDF export, and the layout is whatever the
//!    installed application renders.
//! 2. Fallback: hand the file to an external converter that knows how to lay
//!    it out, get a PDF back, and render that PDF with the same pdfium path
//!    used for `.pdf` files (so paging, zooming and the title band all come
//!    for free).
//!
//! Converters for the fallback, in order:
//!
//! 1. Microsoft Office through COM (`Word.Application` & co.), or WPS Office
//!    (`KWPS.Application` & co.) when Microsoft's is not installed;
//! 2. LibreOffice in headless mode (`soffice.exe`), probably not installed
//!    here but worth asking if it is.
//!
//! The conversion runs on the preview worker thread, so the window still pops
//! up right away and says "正在生成预览…". COM is driven through a small
//! PowerShell script in a separate process: if Word hangs past the timeout the
//! script process is killed and only this preview fails - the main program
//! never loads Office into its own process.
//!
//! Results are cached under `%LOCALAPPDATA%\peekrs\cache\office`, keyed by the
//! document path, size and modification time, so flipping back to a file (or
//! next/prev past it again) is instant.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::render::{HostTarget, Rendered};

/// How long one converter gets before it is given up on.
const CONVERT_TIMEOUT: Duration = Duration::from_secs(90);

/// Cache folder limits; the oldest converted PDFs are removed first.
const CACHE_MAX_FILES: usize = 300;
const CACHE_MAX_BYTES: u64 = 300 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OfficeKind {
    Word,
    Excel,
    PowerPoint,
}

impl OfficeKind {
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
        match extension.as_str() {
            "doc" | "docx" | "docm" => Some(Self::Word),
            "xls" | "xlsx" | "xlsm" => Some(Self::Excel),
            "ppt" | "pptx" | "pptm" => Some(Self::PowerPoint),
            _ => None,
        }
    }

    /// COM program ids to try: Microsoft Office 16 first, then WPS.
    fn com_progids(self) -> &'static [&'static str] {
        match self {
            Self::Word => &["Word.Application", "KWPS.Application"],
            Self::Excel => &["Excel.Application", "KET.Application"],
            Self::PowerPoint => &["PowerPoint.Application", "KWPP.Application"],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Word => "Word 文档",
            Self::Excel => "表格",
            Self::PowerPoint => "幻灯片",
        }
    }
}

/// Built-in entry point: `None` when this is not an Office file, a `Message`
/// explaining the failure when it is one but could not be converted.
pub fn preview(
    path: &Path,
    index: usize,
    host: Option<HostTarget>,
    generation: u64,
) -> Option<Rendered> {
    let kind = OfficeKind::from_path(path)?;
    if let Some(target) = host {
        match crate::office_host::start(
            path,
            target.container,
            target.width,
            target.height,
            generation,
        ) {
            Ok(token) => {
                crate::log::write(&format!("Office 预览：{path:?} 使用系统预览处理器"));
                return Some(Rendered::OfficeHost { host: token });
            }
            Err(message) => {
                if !crate::window::is_current(generation) {
                    return None;
                }
                crate::log::write(&format!(
                    "Office 系统预览不可用，改为导出 PDF：{path:?}：{message}"
                ));
            }
        }
    }
    let pdf = match convert(path, kind) {
        Ok(pdf) => pdf,
        Err(message) => {
            crate::log::write(&format!("Office 转换失败：{path:?}：{message}"));
            return Some(Rendered::Message(message));
        }
    };

    Some(match crate::pdf::render_page(&pdf, index) {
        Ok(page) => Rendered::Pdf {
            bgra: page.bgra,
            width: page.width,
            height: page.height,
            page: page.page,
            pages: page.pages,
            source: pdf,
        },
        Err(message) => Rendered::Message(message),
    })
}

/// Which converter produced the cached PDF. Remembered so the next file does
/// not pay for probing the ones that failed.
#[derive(Clone, PartialEq, Eq)]
enum Mode {
    Office(&'static str),
    LibreOffice,
}

impl Mode {
    fn key(&self) -> String {
        match self {
            Mode::Office(progid) => format!("com:{progid}"),
            Mode::LibreOffice => "libreoffice".to_string(),
        }
    }

    fn name(&self) -> &str {
        match self {
            Mode::Office(progid) => progid,
            Mode::LibreOffice => "LibreOffice",
        }
    }
}

static LAST_OK: Mutex<Option<String>> = Mutex::new(None);

fn converter_order(kind: OfficeKind) -> Vec<Mode> {
    let mut order: Vec<Mode> = kind.com_progids().iter().map(|p| Mode::Office(p)).collect();
    if soffice_path().is_some() {
        order.push(Mode::LibreOffice);
    }

    let last = LAST_OK
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    if let Some(last) = last {
        if let Some(index) = order.iter().position(|mode| mode.key() == last) {
            let preferred = order.remove(index);
            order.insert(0, preferred);
        }
    }
    order
}

fn remember(mode: &Mode) {
    *LAST_OK.lock().unwrap_or_else(|error| error.into_inner()) = Some(mode.key());
}

fn convert(path: &Path, kind: OfficeKind) -> Result<PathBuf, String> {
    let dir = cache_dir()?;
    std::fs::create_dir_all(&dir).map_err(|error| format!("创建缓存目录失败：{error}"))?;

    let key = cache_key(path)?;
    let final_path = dir.join(format!("{key:016x}.pdf"));
    if usable(&final_path) {
        return Ok(final_path);
    }

    let temp = dir.join(format!("{key:016x}.tmp.pdf"));
    let _ = std::fs::remove_file(&temp);

    let mut errors = Vec::new();
    for mode in converter_order(kind) {
        let attempt = match mode {
            Mode::Office(progid) => run_office(kind, progid, path, &temp),
            Mode::LibreOffice => run_libreoffice(path, &temp),
        };

        match attempt {
            Ok(()) if usable(&temp) => {
                let size = std::fs::metadata(&temp).map(|meta| meta.len()).unwrap_or(0);
                if let Err(error) = std::fs::rename(&temp, &final_path) {
                    let _ = std::fs::remove_file(&temp);
                    return Err(format!("保存转换结果失败：{error}"));
                }
                remember(&mode);
                crate::log::write(&format!(
                    "Office：{} 由 {} 转成 PDF（{size} 字节）",
                    path.display(),
                    mode.name()
                ));
                prune(&dir, &final_path);
                return Ok(final_path);
            }
            Ok(()) => errors.push(format!("{}：没有产出 PDF", mode.name())),
            Err(error) => {
                crate::log::write(&format!("Office：{} 失败：{error}", mode.name()));
                errors.push(format!("{}：{error}", mode.name()));
            }
        }
        let _ = std::fs::remove_file(&temp);
    }

    Err(format!(
        "无法把这份{}转成预览画面：需要本机安装 Microsoft Office 或 WPS（也可以装 LibreOffice）。{}",
        kind.label(),
        if errors.is_empty() {
            String::new()
        } else {
            format!("详情：{}", errors.join("；"))
        }
    ))
}

fn usable(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.len() > 0)
        .unwrap_or(false)
}

fn cache_dir() -> Result<PathBuf, String> {
    let local =
        std::env::var_os("LOCALAPPDATA").ok_or_else(|| "找不到 %LOCALAPPDATA%".to_string())?;
    Ok(PathBuf::from(local)
        .join("peekrs")
        .join("cache")
        .join("office"))
}

/// FNV-1a over the document path (case-folded, Windows paths are) and its
/// size and modification time. A file that changed gets a new key, so a stale
/// PDF is never served.
fn cache_key(path: &Path) -> Result<u64, String> {
    let metadata = std::fs::metadata(path).map_err(|error| format!("读取文件信息失败：{error}"))?;
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| (duration.as_secs(), duration.subsec_nanos()))
        .unwrap_or((0, 0));

    Ok(hash_key(
        path.to_string_lossy().to_lowercase().as_bytes(),
        metadata.len(),
        modified.0,
        modified.1,
    ))
}

fn hash_key(path_bytes: &[u8], len: u64, seconds: u64, nanos: u32) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    eat(path_bytes);
    eat(&len.to_le_bytes());
    eat(&seconds.to_le_bytes());
    eat(&nanos.to_le_bytes());
    hash
}

/// Drops the oldest cached PDFs when the folder has grown past its limits.
fn prune(dir: &Path, keep: &Path) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };

    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = read
        .flatten()
        .filter(|entry| {
            entry
                .path()
                .extension()
                .map(|ext| ext.eq_ignore_ascii_case("pdf"))
                .unwrap_or(false)
        })
        .filter_map(|entry| {
            let metadata = entry.metadata().ok()?;
            Some((metadata.modified().ok()?, metadata.len(), entry.path()))
        })
        .collect();

    let total: u64 = files.iter().map(|(_, size, _)| *size).sum();
    if files.len() <= CACHE_MAX_FILES && total <= CACHE_MAX_BYTES {
        return;
    }

    files.sort_by_key(|(modified, _, _)| *modified);
    let mut count = files.len();
    let mut bytes = total;
    for (_, size, path) in files {
        if count <= CACHE_MAX_FILES && bytes <= CACHE_MAX_BYTES {
            break;
        }
        if path == keep {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            count -= 1;
            bytes = bytes.saturating_sub(size);
        }
    }
}

fn run_office(kind: OfficeKind, progid: &str, source: &Path, target: &Path) -> Result<(), String> {
    let body = match kind {
        OfficeKind::Word => WORD_SCRIPT,
        OfficeKind::Excel => EXCEL_SCRIPT,
        OfficeKind::PowerPoint => POWERPOINT_SCRIPT,
    };
    let script = format!(
        "$ErrorActionPreference = 'Stop'\n[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\ntry {{\n{body}\n  exit 0\n}} catch {{\n  [Console]::Error.WriteLine($_.Exception.Message)\n  exit 1\n}}"
    );

    let mut command = Command::new(powershell_path());
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
        ])
        .arg(script)
        .env("PEEKRS_IN", source)
        .env("PEEKRS_OUT", target)
        .env("PEEKRS_PROGID", progid)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    hide_console(&mut command);

    run_with_timeout(command, CONVERT_TIMEOUT)
}

/// Exports the opened document to PDF (`17` = `wdExportFormatPDF`).
const WORD_SCRIPT: &str = r#"  $app = New-Object -ComObject $env:PEEKRS_PROGID
  $app.Visible = $false
  $app.DisplayAlerts = 0
  try { $app.AutomationSecurity = 3 } catch { }
  try {
    $doc = $app.Documents.Open($env:PEEKRS_IN, $false, $true)
    $doc.ExportAsFixedFormat($env:PEEKRS_OUT, 17)
    $doc.Close(0)
  } finally {
    try { $app.Quit(0) } catch { }
  }"#;

/// `0` = `xlTypePDF`. `Open` gets UpdateLinks=0 and ReadOnly=$true so it
/// never asks to update external links.
const EXCEL_SCRIPT: &str = r#"  $app = New-Object -ComObject $env:PEEKRS_PROGID
  $app.Visible = $false
  $app.DisplayAlerts = $false
  try { $app.AskToUpdateLinks = $false } catch { }
  try { $app.AutomationSecurity = 3 } catch { }
  try {
    $wb = $app.Workbooks.Open($env:PEEKRS_IN, 0, $true)
    $wb.ExportAsFixedFormat(0, $env:PEEKRS_OUT)
    $wb.Close($false)
  } finally {
    try { $app.Quit() } catch { }
  }"#;

/// `SaveAs(..., 32)` = `ppSaveAsPDF`, opened ReadOnly and without a window.
const POWERPOINT_SCRIPT: &str = r#"  $app = New-Object -ComObject $env:PEEKRS_PROGID
  try {
    $pres = $app.Presentations.Open($env:PEEKRS_IN, $true, $false, $false)
    $pres.SaveAs($env:PEEKRS_OUT, 32)
    $pres.Close()
  } finally {
    try { $app.Quit() } catch { }
  }"#;

fn powershell_path() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let path = PathBuf::from(root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if path.is_file() {
        path
    } else {
        PathBuf::from("powershell.exe")
    }
}

fn run_libreoffice(source: &Path, target: &Path) -> Result<(), String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let soffice = soffice_path().ok_or_else(|| "未找到 LibreOffice".to_string())?;
    let serial = COUNTER.fetch_add(1, Ordering::SeqCst);
    let outdir = std::env::temp_dir().join(format!("peekrs-lo-{}-{serial}", std::process::id()));
    std::fs::create_dir_all(&outdir).map_err(|error| format!("创建临时目录失败：{error}"))?;

    // A private profile keeps this run from handing the job to an already open
    // LibreOffice window and returning without writing anything.
    let profile = std::env::temp_dir().join(format!("peekrs-lo-profile-{}", std::process::id()));
    let profile_url = format!(
        "file:///{}",
        profile.display().to_string().replace('\\', "/")
    );

    let mut command = Command::new(&soffice);
    command
        .args(["--headless", "--norestore", "--nodefault", "--nolockcheck"])
        .arg(format!("-env:UserInstallation={profile_url}"))
        .args(["--convert-to", "pdf", "--outdir"])
        .arg(&outdir)
        .arg(source)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    hide_console(&mut command);

    let result = run_with_timeout(command, CONVERT_TIMEOUT);

    let produced = std::fs::read_dir(&outdir).ok().and_then(|mut entries| {
        entries.find_map(|entry| {
            let path = entry.ok()?.path();
            path.extension()
                .map(|ext| ext.eq_ignore_ascii_case("pdf"))
                .unwrap_or(false)
                .then_some(path)
        })
    });

    let outcome = match (result, produced) {
        (Ok(()), Some(path)) if usable(&path) => {
            std::fs::rename(&path, target).map_err(|error| format!("保存转换结果失败：{error}"))
        }
        (Err(error), _) => Err(error),
        _ => Err("没有产出 PDF".to_string()),
    };

    let _ = std::fs::remove_dir_all(&outdir);
    let _ = std::fs::remove_dir_all(&profile);
    outcome
}

fn soffice_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PEEKRS_SOFFICE") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }

    let common = [
        r"C:\Program Files\LibreOffice\program\soffice.exe",
        r"C:\Program Files (x86)\LibreOffice\program\soffice.exe",
    ];
    for candidate in common {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }

    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let path = dir.join("soffice.exe");
            if path.is_file() {
                return Some(path);
            }
        }
    }

    None
}

/// Runs the converter to completion or kills it when it overruns. Only the
/// converter process is killed; a document window the user opened themselves
/// would never be touched.
fn run_with_timeout(mut command: Command, timeout: Duration) -> Result<(), String> {
    let mut child = command
        .spawn()
        .map_err(|error| format!("启动转换器失败：{error}"))?;
    let started = Instant::now();

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    return Ok(());
                }
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    let mut bytes = Vec::new();
                    let _ = pipe.read_to_end(&mut bytes);
                    stderr = String::from_utf8_lossy(&bytes).trim().to_string();
                }
                let line = stderr
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .unwrap_or("转换器异常退出");
                return Err(shorten(line, 160));
            }
            Ok(None) => {
                if started.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("{} 秒内没有完成，已放弃", timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(60));
            }
            Err(error) => return Err(format!("等待转换器失败：{error}")),
        }
    }
}

fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(limit).collect();
    cut.push('…');
    cut
}

fn hide_console(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = command;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_office_extensions() {
        assert_eq!(
            OfficeKind::from_path(Path::new(r"C:\a\合同.DOCX")),
            Some(OfficeKind::Word)
        );
        assert_eq!(
            OfficeKind::from_path(Path::new("a.doc")),
            Some(OfficeKind::Word)
        );
        assert_eq!(
            OfficeKind::from_path(Path::new("账单.XLS")),
            Some(OfficeKind::Excel)
        );
        assert_eq!(
            OfficeKind::from_path(Path::new("幻灯片.pptx")),
            Some(OfficeKind::PowerPoint)
        );
        assert_eq!(OfficeKind::from_path(Path::new("x.pdf")), None);
        assert_eq!(OfficeKind::from_path(Path::new("docx")), None);
    }

    #[test]
    fn key_changes_with_size_and_time() {
        let base = hash_key(b"c:\\a.docx", 100, 1_700_000_000, 5);
        assert_eq!(base, hash_key(b"c:\\a.docx", 100, 1_700_000_000, 5));
        assert_ne!(base, hash_key(b"c:\\a.docx", 101, 1_700_000_000, 5));
        assert_ne!(base, hash_key(b"c:\\a.docx", 100, 1_700_000_001, 5));
        assert_ne!(base, hash_key(b"c:\\b.docx", 100, 1_700_000_000, 5));
    }

    #[test]
    fn shorten_respects_char_boundaries() {
        assert_eq!(shorten("转换失败", 10), "转换失败");
        let cut = shorten("一二三四五六", 3);
        assert_eq!(cut, "一二三…");
    }
}
