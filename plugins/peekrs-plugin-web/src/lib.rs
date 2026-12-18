//! peekrs plugin: web pages, audio and video, rendered by the WebView2 runtime.
//!
//! Unlike the torrent plugin, this one does not hand pixels back: the host
//! gives it a container window and the plugin puts a real WebView2 window into
//! it, so links scroll, video has its native controls and CSS animations run.
//! Audio files get a small theme-aware player page with play/pause, seeking
//! and elapsed/total time instead of the browser's bare media document.
//!
//! Each preview runs on its own STA thread that owns a child window and a
//! message loop. `release_window` never touches the WebView2 objects directly
//! (they belong to that thread): it only posts a quit message to it.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

use peekrs_abi::{rc, PluginVTable, PreviewRequest, PreviewResult};

/// `Result` with the message type this plugin passes back to the host.
type Outcome<T> = std::result::Result<T, String>;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    LoadCursorW, PostThreadMessageW, RegisterClassW, TranslateMessage, IDC_ARROW, MSG,
    WINDOW_EX_STYLE, WM_APP, WM_ERASEBKGND, WM_SIZE, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN,
    WS_VISIBLE,
};

/// Posted to the plugin thread to tear its preview down.
const WM_APP_CLOSE: u32 = WM_APP + 0x51;

/// Window class of the child window WebView2 is parented to.
const CHILD_CLASS: PCWSTR = w!("peekrs-webview");

/// The viewer currently on screen, so `release_window` can reach its thread.
struct Active {
    hwnd: isize,
    thread_id: u32,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

thread_local! {
    /// The controller lives on the thread that created it; `WM_SIZE` on the
    /// child window runs on that same thread, so a thread local is enough.
    static CONTROLLER: RefCell<Option<ICoreWebView2Controller>> = const { RefCell::new(None) };
}

fn log(message: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("peekrs-web.log");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{message}");
    }
}

/// `file:///C:/a/b%20c.html` for `C:\a\b c.html`.
fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut url = String::from("file:///");
    // `\\server\share` becomes `file://server/share`, not `file:////server`.
    let text = if let Some(rest) = text.strip_prefix("//") {
        url = String::from("file://");
        rest.to_string()
    } else {
        text.trim_start_matches('/').to_string()
    };

    for &byte in text.as_bytes() {
        let keep =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/' | b':');
        if keep {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

fn is_video(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .as_deref(),
        Some("mp4" | "webm" | "mov" | "m4v")
    )
}

fn is_audio(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .as_deref(),
        Some("mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "opus")
    )
}

fn is_svg(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.eq_ignore_ascii_case("svg"))
        .unwrap_or(false)
}

/// Page used to show an SVG file centred on the window's background instead of
/// letting the browser paint it at its intrinsic size in the top-left corner.
/// It reads the image URL from the fragment and the background colour from the
/// query string.
const SVG_VIEWER: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><style>
html,body{height:100%;margin:0;overflow:hidden;background:#1e1e1e}
body{display:flex;align-items:center;justify-content:center;padding:20px;box-sizing:border-box}
img{max-width:100%;max-height:100%;object-fit:contain;display:block}
</style></head><body><img id="view" alt=""><script>
const bg = new URLSearchParams(location.search).get('bg');
if (bg) { document.documentElement.style.background = '#' + bg; document.body.style.background = '#' + bg; }
const raw = location.hash.slice(1);
if (raw) document.getElementById('view').src = decodeURIComponent(raw);
</script></body></html>"#;

fn svg_viewer_url(svg: &Path, dark: bool) -> String {
    let folder = user_data_folder();
    let viewer = folder.join("svg-view.html");
    let _ = std::fs::write(&viewer, SVG_VIEWER);
    let bg = if dark { "1b1b1f" } else { "f3f3f5" };
    format!(
        "{}?bg={bg}#{}",
        file_url(&viewer),
        encode_component(&file_url(svg))
    )
}

/// Page used for audio files: a compact, theme-aware player reading the file
/// name (`name`) and the encoded file URL (`src`) from the query string.
const AUDIO_VIEWER: &str = r##"<!doctype html>
<html><head><meta charset="utf-8"><style>
:root{--bg:#fcfcfd;--fg:#2c3238;--dim:#707a84;--accent:#0d9488;--track:#dee2e7}
html.dark{--bg:#1e2124;--fg:#d6dde2;--dim:#9aa5ad;--accent:#4fd1c5;--track:#34393e}
html,body{height:100%;margin:0;overflow:hidden;background:var(--bg);color:var(--fg);font-family:"Segoe UI","Microsoft YaHei UI","Microsoft YaHei",sans-serif}
body{display:flex;align-items:center;justify-content:center}
.card{width:min(560px,84vw);display:flex;flex-direction:column;align-items:center;gap:16px;user-select:none}
.art{width:104px;height:104px;border-radius:50%;background:linear-gradient(145deg,rgba(255,255,255,.32),rgba(255,255,255,0) 55%),var(--accent);display:flex;align-items:center;justify-content:center;box-shadow:0 12px 30px rgba(0,0,0,.22)}
.art svg{width:46px;height:46px;fill:var(--bg)}
.name{font-size:20px;font-weight:600;text-align:center;word-break:break-all;line-height:1.35;max-height:3.9em;overflow:hidden}
.hint{font-size:13px;color:var(--dim);margin-top:-6px}
.player{width:100%;display:flex;align-items:center;gap:14px}
button.play{flex:none;width:54px;height:54px;border-radius:50%;border:0;background:var(--accent);color:var(--bg);cursor:pointer;display:flex;align-items:center;justify-content:center;transition:transform .12s ease,filter .12s ease}
button.play:hover{filter:brightness(1.08)}
button.play:active{transform:scale(.95)}
button.play svg{width:22px;height:22px;fill:currentColor}
.time{font-variant-numeric:tabular-nums;font-size:13px;color:var(--dim);min-width:42px;text-align:center}
input[type=range]{-webkit-appearance:none;appearance:none;flex:1;height:6px;border-radius:999px;background:linear-gradient(to right,var(--accent) 0%,var(--accent) var(--p,0%),var(--track) var(--p,0%),var(--track) 100%);outline:none;cursor:pointer}
input[type=range]::-webkit-slider-thumb{-webkit-appearance:none;width:14px;height:14px;border-radius:50%;background:var(--accent);box-shadow:0 0 0 3px var(--bg);cursor:pointer}
.status{font-size:12px;color:var(--dim);min-height:1em;text-align:center}
audio{display:none}
</style></head><body>
<div class="card">
  <div class="art"><svg viewBox="0 0 24 24"><path d="M12 3v10.55c-.59-.34-1.27-.55-2-.55-2.21 0-4 1.79-4 4s1.79 4 4 4 4-1.79 4-4V7h4V3h-6z"/></svg></div>
  <div class="name" id="name"></div>
  <div class="hint">点击播放 · 按空格关闭预览</div>
  <div class="player">
    <button class="play" id="toggle" title="播放 / 暂停"><svg id="icon" viewBox="0 0 24 24"><path d="M8 5v14l11-7z"/></svg></button>
    <span class="time" id="cur">0:00</span>
    <input type="range" id="seek" min="0" max="1000" value="0" aria-label="进度">
    <span class="time" id="dur">0:00</span>
  </div>
  <div class="status" id="status"></div>
  <audio id="audio" preload="metadata"></audio>
</div>
<script>
const audio = document.getElementById('audio');
const toggle = document.getElementById('toggle');
const icon = document.getElementById('icon');
const seek = document.getElementById('seek');
const cur = document.getElementById('cur');
const dur = document.getElementById('dur');
const statusLine = document.getElementById('status');
const nameLine = document.getElementById('name');
const params = new URLSearchParams(location.search);
if (params.get('dark') === '1') document.documentElement.classList.add('dark');
const fileName = params.get('name') || '';
nameLine.textContent = fileName;
nameLine.title = fileName;
const src = params.get('src');
function fmt(value) {
  if (!isFinite(value) || value < 0) return '0:00';
  let total = Math.floor(value);
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  if (hours > 0) return hours + ':' + String(minutes).padStart(2, '0') + ':' + String(seconds).padStart(2, '0');
  return minutes + ':' + String(seconds).padStart(2, '0');
}
function showPlaying(playing) {
  icon.innerHTML = playing ? '<path d="M6 5h4v14H6zm8 0h4v14h-4z"/>' : '<path d="M8 5v14l11-7z"/>';
  toggle.title = playing ? '暂停' : '播放';
}
function paintSeek(ratio) {
  const pct = Math.max(0, Math.min(100, ratio * 100));
  seek.value = String(Math.round(pct * 10));
  seek.style.setProperty('--p', pct + '%');
}
if (src) audio.src = src; else statusLine.textContent = '没有音频地址';
toggle.addEventListener('click', () => {
  if (audio.paused) {
    audio.play().catch((error) => {
      statusLine.textContent = '无法播放：' + (error && error.message ? error.message : error);
    });
  } else {
    audio.pause();
  }
});
audio.addEventListener('play', () => { showPlaying(true); statusLine.textContent = ''; });
audio.addEventListener('pause', () => showPlaying(false));
audio.addEventListener('ended', () => { showPlaying(false); paintSeek(0); cur.textContent = '0:00'; });
audio.addEventListener('loadedmetadata', () => { dur.textContent = fmt(audio.duration); });
audio.addEventListener('durationchange', () => { dur.textContent = fmt(audio.duration); });
audio.addEventListener('timeupdate', () => {
  if (!isFinite(audio.duration) || audio.duration <= 0) return;
  const ratio = Math.min(1, audio.currentTime / audio.duration);
  cur.textContent = fmt(audio.currentTime);
  paintSeek(ratio);
});
seek.addEventListener('input', () => {
  const total = audio.duration;
  if (!isFinite(total) || total <= 0) return;
  const ratio = Number(seek.value) / 1000;
  audio.currentTime = ratio * total;
  cur.textContent = fmt(audio.currentTime);
  seek.style.setProperty('--p', (ratio * 100) + '%');
});
audio.addEventListener('error', () => {
  const code = audio.error ? audio.error.code : 0;
  statusLine.textContent = code === 4 ? '浏览器无法解码这个音频格式' : '无法读取这个音频文件';
});
let autoTried = false;
audio.addEventListener('canplay', () => {
  if (autoTried) return;
  autoTried = true;
  if (audio.paused) audio.play().catch(() => {});
});
document.addEventListener('keydown', (event) => {
  if (event.key === 'Enter') toggle.click();
});
</script></body></html>"##;

fn audio_viewer_url(audio: &Path, dark: bool) -> String {
    let folder = user_data_folder();
    let viewer = folder.join("audio-view.html");
    let _ = std::fs::write(&viewer, AUDIO_VIEWER);
    let name = audio
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!(
        "{}?dark={}&name={}&src={}",
        file_url(&viewer),
        if dark { 1 } else { 0 },
        encode_component(&name),
        encode_component(&file_url(audio))
    )
}

fn encode_component(text: &str) -> String {
    let mut out = String::new();
    for &byte in text.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `%LOCALAPPDATA%\peekrs\webview2`, created on demand.
fn user_data_folder() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let folder = base.join("peekrs").join("webview2");
    let _ = std::fs::create_dir_all(&folder);
    folder
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Keeps the WebView sized to the child window.
unsafe extern "system" fn child_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            let mut client = RECT::default();
            if GetClientRect(hwnd, &mut client).is_ok() {
                let bounds = RECT {
                    left: 0,
                    top: 0,
                    right: client.right - client.left,
                    bottom: client.bottom - client.top,
                };
                CONTROLLER.with(|slot| {
                    if let Some(controller) = slot.borrow().as_ref() {
                        let _ = controller.SetBounds(bounds);
                    }
                });
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

fn create_environment(user_data: &Path) -> Outcome<ICoreWebView2Environment> {
    let folder = wide(&user_data.to_string_lossy());
    let (sender, receiver) = mpsc::channel();

    let started = CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(folder.as_ptr()),
                None::<&ICoreWebView2EnvironmentOptions>,
                &handler,
            )
            .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |error, environment| {
            let outcome = match (error, environment) {
                (Ok(()), Some(environment)) => Ok(environment),
                (Ok(()), None) => Err("WebView2 没有返回环境对象".to_string()),
                (Err(error), _) => Err(error.to_string()),
            };
            let _ = sender.send(outcome);
            Ok(())
        }),
    );

    match started {
        Ok(()) => receiver
            .try_recv()
            .unwrap_or_else(|_| Err("WebView2 初始化未返回结果".to_string())),
        Err(error) => Err(error.to_string()),
    }
}

fn create_controller(
    environment: &ICoreWebView2Environment,
    parent: HWND,
) -> Outcome<ICoreWebView2Controller> {
    let environment = environment.clone();
    let parent_value = parent.0 as isize;
    let (sender, receiver) = mpsc::channel();

    let started = CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            environment
                .CreateCoreWebView2Controller(HWND(parent_value as *mut c_void), &handler)
                .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |error, controller| {
            let outcome = match (error, controller) {
                (Ok(()), Some(controller)) => Ok(controller),
                (Ok(()), None) => Err("WebView2 没有返回控制器".to_string()),
                (Err(error), _) => Err(error.to_string()),
            };
            let _ = sender.send(outcome);
            Ok(())
        }),
    );

    match started {
        Ok(()) => receiver
            .try_recv()
            .unwrap_or_else(|_| Err("WebView2 控制器创建未返回结果".to_string())),
        Err(error) => Err(error.to_string()),
    }
}

/// The whole preview, start to finish, on its own STA thread.
fn run(
    path: PathBuf,
    parent_value: isize,
    width: i32,
    height: i32,
    video: bool,
    dark: bool,
    ready: mpsc::Sender<Outcome<isize>>,
) {
    let parent = HWND(parent_value as *mut c_void);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let hinstance = unsafe { GetModuleHandleW(None) }
        .map(|module| HINSTANCE(module.0))
        .unwrap_or_default();

    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(child_wndproc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CHILD_CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);

        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CHILD_CLASS,
            w!(""),
            WS_CHILD | WS_CLIPCHILDREN | WS_VISIBLE,
            0,
            0,
            width.max(1),
            height.max(1),
            Some(parent),
            None,
            Some(hinstance),
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(error) => {
                log(&format!("create child failed: {error}"));
                let _ = ready.send(Err("无法创建网页预览窗口".to_string()));
                return;
            }
        };

        let environment = match create_environment(&user_data_folder()) {
            Ok(environment) => environment,
            Err(error) => {
                log(&format!("environment failed: {error}"));
                let _ = DestroyWindow(hwnd);
                let _ = ready.send(Err(format!(
                    "网页、音频与视频预览需要 Microsoft Edge WebView2 运行时（{error}）"
                )));
                return;
            }
        };

        let controller = match create_controller(&environment, hwnd) {
            Ok(controller) => controller,
            Err(error) => {
                log(&format!("controller failed: {error}"));
                let _ = DestroyWindow(hwnd);
                let _ = ready.send(Err(format!("WebView2 控制器创建失败（{error}）")));
                return;
            }
        };

        CONTROLLER.with(|slot| *slot.borrow_mut() = Some(controller.clone()));

        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let _ = controller.SetBounds(RECT {
            left: 0,
            top: 0,
            right: client.right.max(1),
            bottom: client.bottom.max(1),
        });
        let shade = if video { 0 } else { 255 };
        let audio = is_audio(&path);
        let (red, green, blue) = if video {
            (0, 0, 0)
        } else if is_svg(&path) {
            if dark {
                (0x1b, 0x1b, 0x1f)
            } else {
                (0xf3, 0xf3, 0xf5)
            }
        } else if audio {
            if dark {
                (0x1e, 0x21, 0x24)
            } else {
                (0xfc, 0xfc, 0xfd)
            }
        } else {
            (shade, shade, shade)
        };
        if let Ok(background) = controller.cast::<ICoreWebView2Controller2>() {
            let _ = background.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: 255,
                R: red,
                G: green,
                B: blue,
            });
        }
        let _ = controller.SetIsVisible(true);

        match controller.CoreWebView2() {
            Ok(webview) => {
                if let Ok(settings) = webview.Settings() {
                    let _ = settings.SetAreDevToolsEnabled(false);
                    let _ = settings.SetAreDefaultContextMenusEnabled(false);
                    let _ = settings.SetIsStatusBarEnabled(false);
                }

                let url = if is_svg(&path) {
                    svg_viewer_url(&path, dark)
                } else if audio {
                    audio_viewer_url(&path, dark)
                } else {
                    file_url(&path)
                };
                let url_wide = wide(&url);
                if let Err(error) = webview.Navigate(PCWSTR(url_wide.as_ptr())) {
                    log(&format!("navigate failed: {error} for {url}"));
                } else {
                    log(&format!("navigate {url}"));
                }
            }
            Err(error) => log(&format!("CoreWebView2 failed: {error}")),
        }

        let thread_id = windows::Win32::System::Threading::GetCurrentThreadId();
        *ACTIVE.lock().unwrap_or_else(|error| error.into_inner()) = Some(Active {
            hwnd: hwnd.0 as isize,
            thread_id,
        });

        // If the caller gave up waiting (timeout), the send fails and the
        // loop below still cleans everything up.
        let _ = ready.send(Ok(hwnd.0 as isize));

        let mut message = MSG::default();
        loop {
            let result = GetMessageW(&mut message, None, 0, 0);
            if result.0 <= 0 {
                break;
            }
            if message.hwnd.0.is_null() && message.message == WM_APP_CLOSE {
                break;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }

        // Teardown happens on this thread, where the WebView2 objects live.
        let _ = controller.SetIsVisible(false);
        let _ = controller.Close();
        CONTROLLER.with(|slot| {
            let _ = slot.borrow_mut().take();
        });
        let _ = DestroyWindow(hwnd);
        {
            let mut active = ACTIVE.lock().unwrap_or_else(|error| error.into_inner());
            if active.as_ref().map(|entry| entry.hwnd) == Some(hwnd.0 as isize) {
                *active = None;
            }
        }
    }
}

unsafe extern "C" fn render(
    _instance: *mut c_void,
    request: *const PreviewRequest,
    result: *mut PreviewResult,
) -> i32 {
    let request = unsafe { &*request };
    let Some(path_string) = request.path_string() else {
        return rc::DECLINED;
    };
    let path = PathBuf::from(path_string);

    if request.parent_hwnd == 0 {
        unsafe { *result = PreviewResult::message("当前环境不支持内嵌网页预览") };
        return rc::OK;
    }

    let parent_value = request.parent_hwnd;
    let width = request.content_width.max(1);
    let height = request.content_height.max(1);
    let video = is_video(&path);
    let audio = is_audio(&path);
    let dark = request.dark != 0;
    log(&format!(
        "render {} parent={:#x} {width}x{height} video={video} audio={audio} dark={dark}",
        path.display(),
        request.parent_hwnd
    ));

    let (sender, receiver) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("peekrs-webview".to_string())
        .spawn(move || run(path, parent_value, width, height, video, dark, sender));

    if let Err(error) = spawned {
        unsafe {
            *result = PreviewResult::message(&format!("无法启动预览线程（{error}）"))
        };
        return rc::OK;
    }

    match receiver.recv_timeout(Duration::from_secs(25)) {
        Ok(Ok(hwnd)) => unsafe {
            *result = PreviewResult::window(hwnd);
        },
        Ok(Err(message)) => unsafe {
            *result = PreviewResult::message(&message);
        },
        Err(_) => unsafe {
            *result = PreviewResult::message("网页预览启动超时");
        },
    }
    rc::OK
}

unsafe extern "C" fn free_result(_instance: *mut c_void, result: *mut PreviewResult) {
    unsafe { peekrs_abi::free_owned(&mut *result) };
}

unsafe extern "C" fn release_window(_instance: *mut c_void, hwnd: isize) {
    let taken = {
        let mut active = ACTIVE.lock().unwrap_or_else(|error| error.into_inner());
        if active.as_ref().map(|entry| entry.hwnd) == Some(hwnd) {
            active.take()
        } else {
            None
        }
    };

    if let Some(active) = taken {
        // The window and the WebView2 objects belong to that thread: ask it to
        // tear down and return straight away.
        unsafe {
            let _ = PostThreadMessageW(active.thread_id, WM_APP_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

/// `PluginVTable` holds raw pointers, so it cannot be `Sync` on its own; the
/// table is immutable once built, which makes the promise sound.
struct Table(PluginVTable);
unsafe impl Sync for Table {}
unsafe impl Send for Table {}

static NAME: &[u8] = b"web\0";
static VERSION: &[u8] = b"0.2.0\0";
static EXTENSIONS: &[u8] =
    b";.html;.htm;.svg;.mhtml;.mp4;.webm;.mov;.m4v;.mp3;.wav;.flac;.m4a;.aac;.ogg;.opus\0";

static TABLE: std::sync::OnceLock<Table> = std::sync::OnceLock::new();

fn table() -> &'static Table {
    TABLE.get_or_init(|| {
        Table(PluginVTable {
            name: NAME.as_ptr(),
            version: VERSION.as_ptr(),
            extensions: EXTENSIONS.as_ptr(),
            render: Some(render),
            free_result: Some(free_result),
            release_window: Some(release_window),
            ..PluginVTable::default()
        })
    })
}

/// The plugin's function table, read by the host's loader.
#[no_mangle]
pub extern "C" fn peekrs_plugin_entry_v1() -> *const PluginVTable {
    &table().0
}
