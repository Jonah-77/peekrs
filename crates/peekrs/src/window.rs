//! The preview window.
//!
//! One borderless window is created at startup and reused for every preview: it
//! is shown, resized and repainted in place, and hidden (never destroyed) when
//! the preview closes. Keeping the HWND alive is the whole point - the crash
//! that motivated this rewrite was a viewer trying to show a window that had
//! already been destroyed.
//!
//! Rendering never happens on this thread. `show_path` puts "正在生成" in the
//! window immediately and hands the file to a worker; when the worker posts
//! `MSG_RENDERED`, the window swaps in the real content. That keeps the space
//! bar responsive when a plugin has to start Word, and it means a plugin that
//! panics costs one preview instead of the whole process.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{
    GlobalFree, COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_DONOTROUND, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    AlphaBlend, BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, CreateRoundRectRgn, CreateSolidBrush, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, FillRect, GetDC, GetDIBits, GetMonitorInfoW, GetObjectW, GetStockObject,
    GetTextExtentExPointW, GetTextExtentPoint32W, GetTextMetricsW, IntersectClipRect,
    InvalidateRect, MonitorFromPoint, RedrawWindow, ReleaseDC, RestoreDC, SaveDC, ScreenToClient,
    SelectClipRgn, SelectObject, SetBkColor, SetBkMode, SetStretchBltMode, SetTextColor,
    SetWindowRgn, StretchDIBits, AC_SRC_ALPHA, AC_SRC_OVER, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BLENDFUNCTION, COLORONCOLOR, DEFAULT_GUI_FONT, DIB_RGB_COLORS, DRAW_TEXT_FORMAT, DT_CALCRECT,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    DT_WORDBREAK, FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY, HALFTONE,
    HBITMAP, HDC, HFONT, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, RDW_ERASE,
    RDW_INVALIDATE, RDW_UPDATENOW, SRCCOPY, TEXTMETRICW, TRANSPARENT,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetCapture, GetDoubleClickTime, GetFocus, GetKeyState, ReleaseCapture,
    SendInput, SetCapture, SetFocus, TrackMouseEvent, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEINPUT, MOUSE_EVENT_FLAGS, TME_LEAVE, TRACKMOUSEEVENT, VIRTUAL_KEY, VK_A, VK_BACK, VK_C,
    VK_CONTROL, VK_DOWN, VK_E, VK_END, VK_ESCAPE, VK_F, VK_F11, VK_HOME, VK_LBUTTON, VK_LEFT,
    VK_NEXT, VK_P, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, ShellExecuteW, SIIGBF_BIGGERSIZEOK,
    SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT, SIIGBF_SCALEUP, SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallNextHookEx, CallWindowProcW, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, EnumChildWindows, GetClassNameW, GetClientRect, GetCursorPos,
    GetForegroundWindow, GetWindow, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsChild, IsWindow, IsWindowVisible, KillTimer, LoadCursorW,
    LoadIconW, MessageBoxW, PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassW,
    SendMessageW, SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW,
    SetWindowPos, SetWindowTextW, SetWindowsHookExW, ShowWindow, TrackPopupMenu,
    UnhookWindowsHookEx, WindowFromPoint, CS_HREDRAW, CS_VREDRAW, EN_CHANGE, ES_AUTOHSCROLL,
    GWLP_WNDPROC, GW_CHILD, GW_HWNDNEXT, GW_OWNER, HHOOK, HMENU, HTBOTTOM, HTBOTTOMLEFT,
    HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT,
    HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, IDC_ARROW, LWA_ALPHA, MB_ICONINFORMATION, MB_OK,
    MF_GRAYED, MF_SEPARATOR, MF_STRING, MINMAXINFO, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_MINIMIZE,
    SW_SHOW, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TPM_TOPALIGN, WH_MOUSE_LL, WINDOW_EX_STYLE, WM_ACTIVATE, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_DESTROY, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCHITTEST, WM_NCLBUTTONDOWN,
    WM_NCPAINT, WM_NULL, WM_PAINT, WM_PRINTCLIENT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETFONT,
    WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSW, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_THICKFRAME, XBUTTON1, XBUTTON2,
};

use crate::highlight::{self, Language, TokenKind};
use crate::host::Host;
use crate::markdown;
use crate::render::{FolderEntry, HostTarget, Rendered};
use crate::theme::{self, Theme};

/// Posted by the keyboard hook: toggle the preview for the current selection.
pub const MSG_TOGGLE: u32 = WM_APP + 1;
/// Posted by the keyboard hook: close the preview.
pub const MSG_CLOSE: u32 = WM_APP + 2;
/// Posted by the keyboard hook: move to the previous/next file (`WPARAM` delta).
pub const MSG_NAV: u32 = WM_APP + 3;
/// Posted by the render worker when a result is waiting in `PENDING`.
pub const MSG_RENDERED: u32 = WM_APP + 4;
/// Open (or refocus) the find bar; posted by the hook and Ctrl+F in the box.
pub const MSG_FIND_OPEN: u32 = WM_APP + 5;
/// Close the find bar but keep the preview; posted by the hook or the box.
pub const MSG_FIND_CLOSE: u32 = WM_APP + 6;
/// Go to the next (`+1`) or previous (`-1`) match.
pub const MSG_FIND_STEP: u32 = WM_APP + 7;
/// A clipboard-bridge result for a third-party file manager is waiting.
pub const MSG_BRIDGE: u32 = WM_APP + 8;
/// Open the previewed file in the system default application.
pub const MSG_OPEN: u32 = WM_APP + 10;
/// Toggle borderless full-screen cover of the current monitor.
pub const MSG_FULLSCREEN: u32 = WM_APP + 11;
/// A PDF full-text search finished; the matches wait in `PENDING_FIND`.
pub const MSG_FIND_RESULT: u32 = WM_APP + 9;
/// A detached preview window painted its first frame and can replace the
/// resident window (carried in `WPARAM` as the child HWND).
pub const MSG_DETACHED_READY: u32 = WM_APP + 12;
/// A lazily rendered PDF page arrived and waits in `PENDING_PDF_PAGES`.
pub const MSG_PDF_PAGE: u32 = WM_APP + 13;
/// A folder thumbnail arrived and waits in `PENDING_FOLDER_THUMBS`.
const MSG_FOLDER_THUMB: u32 = WM_APP + 14;
/// The Office input shield saw a right-click without drag: open peekrs's own
/// context menu instead of replaying the click into Excel/Word, whose native
/// preview context menu is unreliable and flickers under the shield.
const MSG_OFFICE_MENU: u32 = WM_APP + 16;
/// Posted after the Office context menu closes so the gallery is created once
/// the menu's own focus restore has finished (otherwise the preview steals
/// focus and the mouse wheel scrolls the preview behind the gallery).
const MSG_OFFICE_GALLERY: u32 = WM_APP + 17;
const MENU_OFFICE_COPY: usize = 0x5111;
const MENU_OFFICE_SELECT_ALL: usize = 0x5112;
const MENU_OFFICE_IMAGES: usize = 0x5113;
/// A mouse button went down after an Office context menu was opened; restore
/// the input shield shortly afterwards.
const MSG_OFFICE_RESTORE_SHIELD: u32 = WM_APP + 15;

/// Control id of the find input box.
const ID_FIND_EDIT: usize = 2001;
/// Loading text appears only when a preview is actually slow: fast pictures,
/// PDFs and warmed Office handlers finish within this window and swap in
/// without flashing a "generating preview" message over an empty frame.
const LOADING_NOTICE_DELAY: Duration = Duration::from_millis(400);
const LOADING_TIMER_ID: usize = 1;
/// Polls the file manager selection while the preview follows it.
const SELECTION_TIMER_ID: usize = 2;
const SELECTION_POLL_MS: u32 = 80;
/// Explorer-like hover delay before the full title/meta tooltip appears.
const TOOLTIP_TIMER_ID: usize = 3;
const TOOLTIP_DELAY_MS: u32 = 550;
/// Display caps for the title card: the full strings still feed the tooltip.
const HEADER_TITLE_MAX_CHARS: usize = 48;
const HEADER_META_MAX_CHARS: usize = 96;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_CAPTURECHANGED: u32 = 0x0215;
const WM_RBUTTONDBLCLK: u32 = 0x0206;
const WM_HSCROLL: u32 = 0x0114;
const WM_VSCROLL: u32 = 0x0115;
const SB_LINEUP: usize = 0;
const SB_LINELEFT: usize = 0;
const SB_LINEDOWN: usize = 1;
const SB_LINERIGHT: usize = 1;
/// Re-show the transparent Office input shield shortly after replaying a
/// right click, so the injected down/up reaches the Office child first.
const OFFICE_SHIELD_TIMER_ID: usize = 4;
/// Poll the physical left button after handing a scrollbar press through to
/// the Office window; the shield returns as soon as the drag is released.
const OFFICE_SHIELD_SCROLL_TIMER_ID: usize = 5;
/// Polls the Office preview thread's menu state while a replayed right click
/// is opening Excel's in-place context menu.
const OFFICE_SHIELD_MENU_TIMER_ID: usize = 6;
/// Context-menu commands on the title bar.
const MENU_COPY_PATH: usize = 0x5101;
const MENU_COPY_NAME: usize = 0x5102;
const MENU_COPY_FOLDER: usize = 0x5103;
const MENU_OPEN_LOCATION: usize = 0x5104;
const MENU_COPY_CONTENT: usize = 0x5105;
const MENU_SELECT_ALL_CONTENT: usize = 0x5106;
const MENU_COPY_IMAGE: usize = 0x5107;
const MENU_COPY_PDF_PAGE: usize = 0x5108;
const MENU_COPY_PDF_TEXT: usize = 0x5109;
const MENU_COPY_PDF_REGION: usize = 0x510A;
/// Height of the find bar, logical pixels.
const FIND_BAR_HEIGHT: i32 = 46;

/// How long a preview must have owned the foreground before losing it counts as
/// "the user clicked away" rather than "the window never got the focus".
const FOCUS_GRACE_MS: u128 = 200;
/// Folder previews use a large-thumbnail grid like Explorer's high-resolution
/// icon view.
const FOLDER_CELL_MIN_W: i32 = 136;
const FOLDER_CELL_H: i32 = 150;
const FOLDER_THUMB_BOX_W: i32 = 128;
const FOLDER_THUMB_BOX_H: i32 = 96;
/// Shell thumbnails requested at this pixel size (fits 128×96 boxes at 125%
/// DPI without loading megapixel originals into every grid cell).
const FOLDER_THUMB_REQUEST: i32 = 144;
/// Upper bound on eagerly generated folder thumbnails; scrolling further keeps
/// clean extension placeholders instead of spawning a disk-wide shell scan.
const FOLDER_THUMB_MAX: usize = 300;
/// Inner padding of the text preview; text that starts at pixel 0 looks like a
/// debug dump.
const TEXT_PADDING: i32 = 12;
/// Solid brand blue for filled controls such as the file-type badge, so white
/// text keeps the same contrast in both themes.
const ACCENT_FILL: COLORREF = COLORREF(0x00ED_6F2F);

static HOST: Mutex<Option<Host>> = Mutex::new(None);
static RENDER_LOCK: Mutex<()> = Mutex::new(());
static PENDING: Mutex<Option<(u64, Rendered, bool)>> = Mutex::new(None);
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
/// Generation of the PDF search whose results should be kept.
static NEXT_FIND_GENERATION: AtomicU64 = AtomicU64::new(1);
/// Lazily rendered PDF pages waiting for the UI thread to insert them.
static PENDING_PDF_PAGES: Mutex<Vec<(u64, usize, PdfPageRaster)>> = Mutex::new(Vec::new());

struct PdfRenderJob {
    window: isize,
    generation: u64,
    source: PathBuf,
    index: usize,
}

#[derive(Default)]
struct PdfRenderQueue {
    /// LIFO, so the page the user is looking at now is rendered before older
    /// prefetches queued while wheeling through the document.
    jobs: VecDeque<PdfRenderJob>,
    /// Pages each live preview still wants rendered. Jobs whose page fell out
    /// of this set are skipped instead of piling up behind pdfium's lock.
    wanted: HashMap<(isize, u64), Vec<usize>>,
}

static PDF_RENDER_QUEUE: OnceLock<(Mutex<PdfRenderQueue>, Condvar)> = OnceLock::new();
static PDF_RENDER_WORKER: OnceLock<()> = OnceLock::new();

fn pdf_render_queue() -> &'static (Mutex<PdfRenderQueue>, Condvar) {
    PDF_RENDER_QUEUE.get_or_init(|| (Mutex::new(PdfRenderQueue::default()), Condvar::new()))
}

/// Starts the single PDF page renderer. pdfium itself is serialised by a
/// mutex, so running one job at a time keeps requests ordered and lets stale
/// jobs be dropped before spending time rendering them.
fn ensure_pdf_render_worker() {
    PDF_RENDER_WORKER.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("pdf-render".into())
            .spawn(pdf_render_worker);
    });
}

fn pdf_render_worker() {
    let (lock, ready) = pdf_render_queue();
    loop {
        let job = {
            let mut queue = lock.lock().unwrap_or_else(|error| error.into_inner());
            loop {
                let Some(job) = queue.jobs.pop_back() else {
                    queue = ready.wait(queue).unwrap_or_else(|error| error.into_inner());
                    continue;
                };
                let wanted = queue
                    .wanted
                    .get(&(job.window, job.generation))
                    .is_some_and(|pages| pages.contains(&job.index));
                if wanted && is_current(job.generation) {
                    break job;
                }
            }
        };
        match crate::pdf::render_page(&job.source, job.index) {
            Ok(page) => {
                if !is_current(job.generation) {
                    continue;
                }
                crate::log::write(&format!(
                    "PDF 渲染：第 {} 页 {}x{} {} 字节",
                    page.page + 1,
                    page.width,
                    page.height,
                    page.bgra.len()
                ));
                if let Ok(mut pending) = PENDING_PDF_PAGES.lock() {
                    pending.push((
                        job.generation,
                        job.index,
                        PdfPageRaster {
                            bgra: page.bgra,
                            width: page.width,
                            height: page.height,
                            text: page.text,
                            images: page.images,
                            scaled: None,
                        },
                    ));
                }
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(job.window as *mut c_void)),
                        MSG_PDF_PAGE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            Err(message) => {
                crate::log::write(&format!(
                    "PDF 渲染失败（第 {} 页）：{message}",
                    job.index + 1
                ));
            }
        }
    }
}

fn queue_pdf_render(window: isize, generation: u64, source: PathBuf, index: usize) {
    ensure_pdf_render_worker();
    let (lock, ready) = pdf_render_queue();
    let mut queue = lock.lock().unwrap_or_else(|error| error.into_inner());
    let already_queued = queue
        .jobs
        .iter()
        .any(|job| job.window == window && job.generation == generation && job.index == index);
    if !already_queued {
        queue.jobs.push_back(PdfRenderJob {
            window,
            generation,
            source,
            index,
        });
        ready.notify_one();
    }
}
static PENDING_FOLDER_THUMBS: Mutex<Vec<(u64, usize, FolderThumb)>> = Mutex::new(Vec::new());
type PdfFindResult = Result<Vec<crate::pdf::PdfFindMatch>, String>;
static PENDING_FIND: Mutex<Option<(u64, PdfFindResult)>> = Mutex::new(None);
/// Generation of the preview that should own the screen right now. Worker
/// threads read it to drop work for a preview the user has already left.
static CURRENT_GENERATION: AtomicU64 = AtomicU64::new(0);
/// HWND of the child window plugins put their own windows into.
static CONTENT_HOST: AtomicIsize = AtomicIsize::new(0);
/// HWND of the preview window, readable from worker threads (the per-window
/// state below is thread-local and only valid on the UI thread).
static MAIN_WINDOW: AtomicIsize = AtomicIsize::new(0);
/// HWND of the find input box (an `EDIT` child of the preview window).
static FIND_EDIT: AtomicIsize = AtomicIsize::new(0);
/// The edit control's original window procedure, before subclassing.
static FIND_EDIT_OLD_PROC: AtomicIsize = AtomicIsize::new(0);
/// Near-invisible layered child laid over a hosted Office preview. It receives
/// all mouse input so the preview stays read-only (no dragging embedded
/// pictures or editing cells), while wheel / right-drag are forwarded as
/// scrolling and a plain right click is replayed to the Office window.
static OFFICE_SHIELD: AtomicIsize = AtomicIsize::new(0);
/// Mouse-wheel hook installed only while the Office shield is visible. Wheel
/// messages otherwise follow keyboard focus (often Explorer), not the preview
/// window under the cursor, so the shield never sees them.
static OFFICE_WHEEL_HOOK: AtomicIsize = AtomicIsize::new(0);
/// True while an Office context menu session is open. Excel renders its
/// context menu inside the preview child window, so the shield must stay
/// hidden for the whole session; re-showing it (even from a normal repaint)
/// would cover the menu and make it flash and vanish.
static OFFICE_MENU_ACTIVE: AtomicBool = AtomicBool::new(false);
/// A real click that dismisses the Office context menu has gone down; wait
/// for its mouse-up (when Excel actually runs the chosen command) before
/// bringing the shield back.
static OFFICE_MENU_WAIT_RELEASE: AtomicBool = AtomicBool::new(false);
/// The replayed right-button press has gone out without its release yet.
static OFFICE_MENU_PENDING_UP: AtomicBool = AtomicBool::new(false);
/// Menu-timer ticks since the replayed right-button press.
static OFFICE_MENU_TICKS: AtomicU32 = AtomicU32::new(0);
/// Consecutive menu-timer ticks without any real user input.
static OFFICE_MENU_IDLE_TICKS: AtomicU32 = AtomicU32::new(0);
/// Consecutive left-button scroll/passthrough timer ticks that saw the
/// physical left button already released, before the shield returns.
static OFFICE_LEFT_UP_TICKS: AtomicU32 = AtomicU32::new(0);
/// Office child window (EXCEL7 etc.) that was under the cursor when peekrs's
/// own context menu was requested; keyboard shortcuts are routed here.
static OFFICE_MENU_TARGET: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone, Copy)]
struct OfficeShieldDrag {
    active: bool,
    dragging: bool,
    start: (i32, i32),
    last: (i32, i32),
    accum_x: i32,
    accum_y: i32,
}

#[derive(Clone, Copy)]
struct OfficeShieldLeft {
    active: bool,
    dragging: bool,
    start: (i32, i32),
}

thread_local! {
    static OFFICE_SHIELD_DRAG: Cell<OfficeShieldDrag> = const {
        Cell::new(OfficeShieldDrag {
            active: false,
            dragging: false,
            start: (0, 0),
            last: (0, 0),
            accum_x: 0,
            accum_y: 0,
        })
    };
    static OFFICE_SHIELD_LEFT: Cell<OfficeShieldLeft> = const {
        Cell::new(OfficeShieldLeft {
            active: false,
            dragging: false,
            start: (0, 0),
        })
    };
}

fn office_shield() -> HWND {
    HWND(OFFICE_SHIELD.load(Ordering::SeqCst) as *mut c_void)
}

/// The find input box, or a null handle before `init` created it.
fn find_edit() -> HWND {
    HWND(FIND_EDIT.load(Ordering::SeqCst) as *mut c_void)
}

fn edit_text(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    let length = unsafe { GetWindowTextLengthW(hwnd) };
    if length <= 0 {
        return String::new();
    }
    let mut buffer = vec![0u16; length as usize + 1];
    let copied = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..copied.max(0) as usize])
}

/// Subclass of the find box: Esc closes the bar, Enter steps through matches,
/// Ctrl+F refocuses the box - instead of an `EDIT` control simply beeping.
unsafe extern "system" fn find_edit_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_KEYDOWN {
        let key = wparam.0 as u16;
        let main = hwnd();
        if key == VK_ESCAPE.0 {
            let _ = PostMessageW(Some(main), MSG_FIND_CLOSE, WPARAM(0), LPARAM(0));
            return LRESULT(0);
        }
        if key == VK_RETURN.0 {
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let delta: isize = if shift { -1 } else { 1 };
            let _ = PostMessageW(Some(main), MSG_FIND_STEP, WPARAM(delta as usize), LPARAM(0));
            return LRESULT(0);
        }
        if key == VK_F.0 && GetKeyState(VK_CONTROL.0 as i32) < 0 {
            let _ = PostMessageW(Some(main), MSG_FIND_OPEN, WPARAM(0), LPARAM(0));
            return LRESULT(0);
        }
    }

    let old = FIND_EDIT_OLD_PROC.load(Ordering::SeqCst);
    if old != 0 {
        let previous: windows::Win32::UI::WindowsAndMessaging::WNDPROC = std::mem::transmute(old);
        return CallWindowProcW(previous, window, message, wparam, lparam);
    }
    DefWindowProcW(window, message, wparam, lparam)
}

thread_local! {
    /// Background brush handed to the edit control for `WM_CTLCOLOREDIT`,
    /// rebuilt when the theme changes.
    static EDIT_BRUSH: Cell<(u32, isize)> = const { Cell::new((0, 0)) };
}

/// Finds the first match of `query` (already lower-cased) inside one laid-out
/// line and appends UTF-16 ranges in that line's own coordinates.
fn collect_matches(text: &str, query: &[char], line: usize, out: &mut Vec<FindMatch>) {
    if query.is_empty() {
        return;
    }
    // Folded sequence with each folded character remembering which UTF-16
    // unit range of the original it came from: `İ` lower-cases to two chars,
    // and offsets in the document stay UTF-16.
    let mut folded: Vec<(char, usize, usize)> = Vec::new();
    let mut offset = 0usize;
    for ch in text.chars() {
        let width = ch.len_utf16();
        for lower in ch.to_lowercase() {
            folded.push((lower, offset, offset + width));
        }
        offset += width;
    }

    if folded.len() < query.len() {
        return;
    }

    let mut index = 0;
    while index + query.len() <= folded.len() {
        let hit = folded[index..index + query.len()]
            .iter()
            .zip(query)
            .all(|((folded_char, _, _), wanted)| folded_char == wanted);
        if hit {
            out.push(FindMatch {
                line,
                start: folded[index].1,
                end: folded[index + query.len() - 1].2,
            });
            index += query.len();
        } else {
            index += 1;
        }
    }
}

/// How a text preview is laid out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TextStyle {
    /// Prose: proportional face, wrapped to the content width.
    Prose,
    /// Source: monospace, line numbers, syntax colours, long lines clipped instead
    /// of wrapped.
    Code(Language),
    /// Text produced by a plugin: monospace like code but without the gutter,
    /// because plugins align columns with spaces.
    Preformatted,
    /// Markdown: heading sizes, list markers, quotes and fenced code.
    Markdown,
}

/// Buttons drawn at the right edge of the floating title card.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HeaderAction {
    Back,
    Open,
    ThemeToggle,
    TopMost,
    Pin,
}

/// One step of preview navigation history: a real path (folder or file) or a
/// directory inside an open archive.
#[derive(Clone)]
enum HistoryEntry {
    Path(PathBuf),
    Archive { path: PathBuf, parts: Vec<String> },
}

/// A clickable row of the folder card.
#[derive(Clone)]
enum RowAction {
    /// Descend into a sub folder.
    Enter(String),
    /// Preview the file in place.
    Open(String),
}

/// One clickable row/cell, with the rectangle it occupied on the last paint.
#[derive(Clone)]
struct FolderRow {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    /// Index into the folder's entry list (0 for archive rows).
    index: usize,
    action: RowAction,
}

/// Left button held on a folder cell: opens on release if the pointer is
/// still inside the same cell.
#[derive(Clone, Copy)]
struct FolderPress {
    index: usize,
}

/// One decoded folder thumbnail, top-down opaque BGRA.
#[derive(Clone)]
struct FolderThumb {
    bgra: Vec<u8>,
    width: i32,
    height: i32,
}

enum Content {
    Empty,
    /// Shown from the key press until the worker answers.
    Loading,
    Image {
        bgra: Vec<u8>,
        /// Premultiplied DIB cached for pictures with an alpha channel. The
        /// GDI bitmap is owned by this value and deleted when the preview is
        /// replaced.
        alpha_bitmap: Option<AlphaBitmap>,
        transparent: bool,
        width: i32,
        height: i32,
    },
    Text {
        body: String,
        style: TextStyle,
    },
    Folder {
        entries: Vec<FolderEntry>,
        total: usize,
        folders: usize,
        files: usize,
        bytes: u64,
        stats_complete: bool,
    },
    /// A directory inside a ZIP archive: same rows as a folder, plus the
    /// unpacked size of every file.
    Archive {
        entries: Vec<(String, bool, u64)>,
        total: usize,
        bytes: u64,
    },
    /// A sentence, not content: "no renderer", "too large to decode".
    Message(String),
    /// A `.peekrs` plugin package card with an install button.
    PluginPackage {
        summary: crate::plugin_package::PackageSummary,
        status: Option<Result<String, String>>,
    },
    /// A PDF shown as a continuously scrollable stack of lazily rendered pages.
    Pdf,
    /// A child window a plugin created; it covers the content area.
    Child,
}

#[derive(Default)]
struct PdfPageSlot {
    width: i32,
    height: i32,
    data: Option<PdfPageRaster>,
    requested: bool,
    failed: bool,
}

struct PdfPageRaster {
    bgra: Vec<u8>,
    width: i32,
    height: i32,
    text: crate::pdf::PdfPageText,
    /// Embedded image objects on this page, in rendered-bitmap pixels.
    images: Vec<crate::pdf::PdfPageImage>,
    /// Display-sized copy of `bgra`, resampled once per zoom level so scrolling
    /// only has to blit a same-size bitmap instead of running GDI's halftone
    /// resampler for every page on every wheel tick.
    scaled: Option<PdfScaledRaster>,
}

struct PdfScaledRaster {
    width: i32,
    height: i32,
    bgra: Vec<u8>,
}

struct PdfDoc {
    source: PathBuf,
    slots: Vec<PdfPageSlot>,
    active: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PdfScrollAxis {
    Vertical,
    Horizontal,
}

struct PdfScrollDrag {
    axis: PdfScrollAxis,
    grab: i32,
}

#[derive(Clone, Copy)]
struct PdfScrollBar {
    track: RECT,
    thumb: RECT,
    vertical: bool,
    /// Full scroll range: `state.scroll` for vertical, half range for pan.x.
    range: i32,
}

/// Shared overlay geometry for plain text and Markdown previews. Returns
/// `None` when everything already fits, so no bar is shown for short files.
fn text_overlay_scrollbar(
    area: RECT,
    dpi: u32,
    viewport: i32,
    total: i32,
    scroll: i32,
) -> Option<PdfScrollBar> {
    if total <= viewport {
        return None;
    }
    let thickness = scale(8, dpi).max(6);
    let margin = scale(4, dpi);
    let track = RECT {
        left: area.right - margin - thickness,
        top: area.top + margin,
        right: area.right - margin,
        bottom: area.bottom - margin,
    };
    let track_h = (track.bottom - track.top).max(1);
    let max_scroll = (total - viewport).max(1);
    let content_h = track_h + max_scroll;
    let thumb_h = ((track_h as f32 * track_h as f32 / content_h as f32).round() as i32)
        .max(scale(30, dpi))
        .min(track_h);
    let travel = (track_h - thumb_h).max(0);
    let top = track.top
        + ((scroll.clamp(0, max_scroll) as f32 / max_scroll as f32) * travel as f32).round() as i32;
    Some(PdfScrollBar {
        track,
        thumb: RECT {
            left: track.left,
            top,
            right: track.right,
            bottom: top + thumb_h,
        },
        vertical: true,
        range: max_scroll,
    })
}

/// A GDI DIB section holding premultiplied BGRA pixels. Windows' `AlphaBlend`
/// requires premultiplied alpha when `AC_SRC_ALPHA` is set, so transparent
/// pictures keep this bitmap instead of copying the pixels on every repaint.
struct AlphaBitmap {
    handle: HBITMAP,
}

impl Drop for AlphaBitmap {
    fn drop(&mut self) {
        if !self.handle.0.is_null() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.handle.0));
            }
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Fonts {
    dpi: u32,
    title: HFONT,
    body: HFONT,
    /// Same size as `body`, heavier: `**strong**` runs.
    bold: HFONT,
    mono: HFONT,
    /// Fixed-cell face with East Asian glyphs: plugins align columns with
    /// spaces, and a CJK label has to occupy exactly two cells for that to hold.
    grid: HFONT,
    h1: HFONT,
    h2: HFONT,
    h3: HFONT,
}

/// One wrapped line of plain text. `source_line` and `space_before` let a
/// selection put back together what wrapping took apart: two lines that came
/// from the same source line join without a newline, and a space the wrapper
/// dropped at the break comes back as one.
struct TextLine {
    text: String,
    source_line: usize,
    space_before: bool,
}

/// Wrapped text, cached per size: wrapping every line of a 2 MB log on every
/// paint would make scrolling crawl.
struct TextLines {
    width: i32,
    dpi: u32,
    style: TextStyle,
    line_height: i32,
    /// X offset of the second column in preformatted text, derived from the
    /// widest `label\tvalue` prefix so plugin cards line up.
    column: i32,
    lines: Vec<TextLine>,
    /// Syntax spans parallel to `lines`, empty unless `style` is `Code`.
    tokens: Vec<Vec<highlight::Span>>,
}

/// One laid-out line of a Markdown preview.
struct VisLine {
    kind: markdown::Kind,
    indent: i32,
    /// Space above the line, so blocks separate even with blank lines dropped.
    pad: i32,
    height: i32,
    spans: Vec<(markdown::Span, String)>,
    /// Source line this visual line came from: continuation lines of one
    /// paragraph share it, so a copy does not turn a soft wrap into a newline.
    source_line: usize,
    /// The wrapper dropped a space where this line begins.
    space_before: bool,
}

/// Markdown laid out at a given width; rebuilt when the width or DPI changes.
struct RichLines {
    width: i32,
    dpi: u32,
    total: i32,
    lines: Vec<VisLine>,
}

/// A spot in the laid-out text: which visible line, and how many UTF-16 units
/// into that line's text. Ordered the same way a reader would order them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct DocPos {
    line: usize,
    offset: usize,
}

/// A text selection. The focus moves with the drag; the anchor stays put, and
/// `ordered` puts them in document order for drawing and copying.
#[derive(Clone, Copy, Debug)]
struct Selection {
    anchor: DocPos,
    focus: DocPos,
    dragging: bool,
}

impl Selection {
    fn ordered(&self) -> (DocPos, DocPos) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }
}

/// One occurrence found by the find bar: a visual line plus a UTF-16 range in
/// that line's text (the same coordinates the selection uses).
#[derive(Clone, Copy, Debug)]
struct FindMatch {
    line: usize,
    start: usize,
    end: usize,
}

/// State of the find bar while it is open.
#[derive(Default)]
struct FindState {
    query: String,
    matches: Vec<FindMatch>,
    /// Index into `matches` of the match currently highlighted as "current".
    current: usize,
    /// PDF matches live in a parallel list because each hit carries its own
    /// boxes on a page. `pdf_matches[current]` is current when non-empty.
    pdf_matches: Vec<crate::pdf::PdfFindMatch>,
    pdf_seq: u64,
    pdf_searching: bool,
}

/// A rectangular selection over the image on screen, stored in source-pixel
/// coordinates so it stays attached while zooming or panning.
#[derive(Clone, Copy, Debug)]
struct ImageSelection {
    anchor: (i32, i32),
    focus: (i32, i32),
    dragging: bool,
}

impl ImageSelection {
    fn ordered(&self) -> ((i32, i32), (i32, i32)) {
        if self.anchor.0 <= self.focus.0 && self.anchor.1 <= self.focus.1 {
            (self.anchor, self.focus)
        } else {
            (
                (
                    self.anchor.0.min(self.focus.0),
                    self.anchor.1.min(self.focus.1),
                ),
                (
                    self.anchor.0.max(self.focus.0),
                    self.anchor.1.max(self.focus.1),
                ),
            )
        }
    }

    fn pixel_rect(&self, width: i32, height: i32) -> Option<(i32, i32, i32, i32)> {
        let ((x0, y0), (x1, y1)) = self.ordered();
        let x0 = x0.clamp(0, width);
        let y0 = y0.clamp(0, height);
        let x1 = x1.clamp(0, width);
        let y1 = y1.clamp(0, height);
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
    }

    fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }
}

/// A live CAD-style marquee on one PDF page, stored in the page's
/// rendered-bitmap pixels. Left-to-right is a window selection (an item has to
/// be fully covered); right-to-left is a crossing selection (touching is
/// enough) and is painted in a different colour.
#[derive(Clone, Copy, Debug)]
struct PdfMarquee {
    page: usize,
    start: (i32, i32),
    current: (i32, i32),
    /// Client coordinates where the left button went down; drags have to pass
    /// a small threshold before they become a marquee instead of a click.
    start_screen: (i32, i32),
    dragging: bool,
}

impl PdfMarquee {
    fn ordered(&self) -> ((i32, i32), (i32, i32)) {
        (
            (
                self.start.0.min(self.current.0),
                self.start.1.min(self.current.1),
            ),
            (
                self.start.0.max(self.current.0),
                self.start.1.max(self.current.1),
            ),
        )
    }

    fn is_crossing(&self) -> bool {
        self.current.0 < self.start.0
    }

    fn pixel_rect(&self, width: i32, height: i32) -> Option<(i32, i32, i32, i32)> {
        let ((x0, y0), (x1, y1)) = self.ordered();
        let x0 = x0.clamp(0, width);
        let y0 = y0.clamp(0, height);
        let x1 = x1.clamp(0, width);
        let y1 = y1.clamp(0, height);
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
    }
}

/// Multi-item selection on a PDF page: glyph indices (into `pdf_text`) plus
/// embedded-image indices (into the page raster's `images`). Persists after
/// the marquee box disappears on mouse-up.
#[derive(Clone, Debug, Default)]
struct PdfContentSelection {
    page: usize,
    glyphs: Vec<usize>,
    images: Vec<usize>,
    /// Gesture box when the selection came from a drag; `None` for clicks and
    /// select-all.
    marquee_rect: Option<(i32, i32, i32, i32)>,
}

impl PdfContentSelection {
    fn is_empty(&self) -> bool {
        self.glyphs.is_empty() && self.images.is_empty()
    }
}

/// What the text painters need to draw match backdrops.
#[derive(Clone, Copy)]
struct FindMarks<'a> {
    matches: &'a [FindMatch],
    current: usize,
}

/// Which part of the title card the cursor is hovering for the delayed tooltip.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HeaderTip {
    Title,
    Meta,
}

struct State {
    hwnd: HWND,
    fonts: Fonts,
    content: Content,
    text: Option<TextLines>,
    rich: Option<RichLines>,
    /// Clickable rows/cells of the folder card, in window coordinates.
    rows: Vec<FolderRow>,
    hover: Option<usize>,
    /// Shell thumbnails for the current folder grid, indexed like its entries.
    folder_thumbs: Vec<Option<FolderThumb>>,
    /// Thumbnails saved when leaving a folder preview, keyed by folder path
    /// then entry name. Returning from a file to the folder reuses them so the
    /// icons do not flash placeholder -> real thumbnail again.
    folder_thumb_cache: HashMap<PathBuf, HashMap<String, FolderThumb>>,
    /// Click tracking for the folder grid: opens on release if the pointer is
    /// still inside the same cell.
    folder_press: Option<FolderPress>,
    /// Directory inside the ZIP archive that is currently listed; empty at
    /// the archive root. Only meaningful while `content` is `Archive`.
    archive_parts: Vec<String>,
    /// Browser-style back/forward history inside the current preview session.
    history_back: Vec<HistoryEntry>,
    history_forward: Vec<HistoryEntry>,
    scroll: i32,
    path: Option<PathBuf>,
    /// Path the file manager selected for this preview, before `.lnk`
    /// shortcuts were resolved to their target. Kept so selection tracking can
    /// match Explorer's selected shortcut against the target being previewed.
    selected_path: Option<PathBuf>,
    /// The multi-file selection this preview came from, and which of them is on
    /// screen. Left/right walk this instead of the directory when it has more
    /// than one entry.
    batch: Vec<PathBuf>,
    batch_index: usize,
    /// Image zoom. `None` fits the window; `Some(1.0)` is the picture's own pixels.
    zoom: Option<f32>,
    /// Pan offset in pixels, applied after the zoom.
    pan: (i32, i32),
    /// Cursor position while the right button drags an image or PDF page.
    dragging: Option<(i32, i32)>,
    /// Right button pressed in the content area, before it moves far enough to
    /// count as a pan; released without moving it opens the content menu.
    right_press: Option<(i32, i32)>,
    /// Rectangle selected on an ordinary image with the left button.
    image_selection: Option<ImageSelection>,
    /// Text selection, when the current preview is text and the user dragged
    /// one out. Persists across scrolls; dropped on the next preview.
    selection: Option<Selection>,
    /// When the current image is a rendered PDF page: which page (zero based)
    /// and how many the document has.
    pdf: Option<(usize, usize)>,
    /// Multi-page PDF document state for continuous scrolling and lazy pages.
    pdf_doc: Option<PdfDoc>,
    /// Active drag on a PDF overlay scrollbar thumb.
    pdf_scroll_drag: Option<PdfScrollDrag>,
    /// The PDF file the pages are rendered from: the previewed `.pdf` itself,
    /// or the cached conversion of an Office document.
    pdf_source: Option<PathBuf>,
    /// Text layer of the PDF page on screen, in bitmap pixels.
    pdf_text: Option<crate::pdf::PdfPageText>,
    /// Selected text glyphs and embedded images on the active PDF page.
    pdf_content: Option<PdfContentSelection>,
    /// Live left-drag marquee on a PDF page; only shown while dragging.
    pdf_marquee: Option<PdfMarquee>,
    /// Child window a plugin created for this preview; released through the
    /// plugin when the preview closes or is replaced.
    child: Option<isize>,
    /// Hosted system Office preview handler for this preview, identified by
    /// its host thread's message window.
    office_host: Option<isize>,
    /// Number of `xl/media/*` pictures in the current workbook, cached at
    /// `begin()` so repainting never reopens the zip.
    office_image_count: usize,
    /// Find bar (text previews only). `None` means the bar is closed.
    find: Option<FindState>,
    /// Hit rectangles of the title-card action buttons, refreshed on paint.
    header_actions: Vec<(HeaderAction, RECT)>,
    /// Install button on a `.peekrs` package card, refreshed on paint.
    package_button: RECT,
    header_hover: Option<HeaderAction>,
    /// Last painted title/meta rectangles, used for hover tooltips.
    header_title_rect: RECT,
    header_meta_rect: RECT,
    /// Region under the cursor (arrow pending/active) and the native tooltip
    /// control owned by the preview window.
    header_tip_region: Option<HeaderTip>,
    header_tip_shown: Option<HeaderTip>,
    header_tooltip: HWND,
    mouse_tracked: bool,
    last_header_click: Option<(Instant, i32, i32)>,
    /// File-manager window this preview follows; `None` for command-line
    /// previews, which do not track any selection.
    source: Option<isize>,
    /// Foreground captured before an asynchronous clipboard bridge, restored as
    /// `source` once the third-party manager's selection arrives.
    pending_source: Option<isize>,
    /// Whether this preview session was pinned from the title bar. Unlike the
    /// settings default it is one-way and disappears when the preview closes.
    pinned: bool,
    /// Theme chosen just for this preview session from the title bar; reset
    /// when the preview closes so the next one follows the settings again.
    theme_override: Option<Theme>,
    /// Whether the preview window is kept above other windows. Topmost implies
    /// pinned (it never closes on blur).
    topmost: bool,
    /// Text shown while a slow preview is still loading.
    loading_text: String,
    /// EXIF/camera summary for the picture currently on screen.
    image_detail: Option<String>,
    /// Last left click: when, where, and how many in a row - double and triple
    /// clicks are counted here because the window class does not ask Windows
    /// for `WM_LBUTTONDBLCLK`.
    last_click: Option<(Instant, i32, i32, u8)>,
    /// When the current preview switched to "loading"; `None` once a result
    /// arrived. Used to delay the loading notice on fast previews.
    loading_since: Option<Instant>,
    title: String,
    meta: String,
    generation: u64,
    activated_at: Option<Instant>,
    /// Tracks a foreign foreground window long enough to rule out transient
    /// focus blips from Office preview helper processes before closing.
    foreign_foreground: Option<(isize, Instant)>,
    /// Last observed left click in the file manager while following selection.
    /// Delays switching preview long enough for a double-click to open the
    /// clicked file instead of re-rendering between the two clicks.
    last_mouse_click: Option<Instant>,
    /// Whether this process was launched as a detached pinned preview. Such a
    /// process owns no tray icon or keyboard hook and exits when its window
    /// closes.
    detached: bool,
    /// Exact window rectangle inherited from the resident preview when this
    /// process is detached; while set, `present` keeps this size/position
    /// instead of auto-fitting and centering.
    detached_rect: Option<RECT>,
    /// Resident preview HWND to notify once this detached process has painted
    /// its first frame and is ready to replace it.
    detach_parent: isize,
    /// Set on the resident window after launching a detached copy and cleared
    /// when the copy reports ready or the preview closes.
    awaiting_detach: bool,
    /// True once a detached window has taken focus after its first painted
    /// frame, so later renders don't re-activate it.
    detached_activated: bool,
    /// Saved window rectangle while borderless full-screen is active.
    fullscreen_rect: Option<RECT>,
    /// Pre-maximize rectangle while the title bar's double-click maximize is
    /// active. Manual so the borderless popup covers the work area exactly on
    /// every Windows 10/11 DPI without system-frame padding.
    maximized_rect: Option<RECT>,
    /// Set when the user double-clicks a maximized window back to normal, so
    /// present() does not immediately re-maximize it under WindowMode::Maximized.
    maximize_restored: bool,
    /// True while the window is maximized because the "maximized" window-size
    /// setting opened it this way. present() keeps refreshing the saved
    /// adaptive rectangle as async content measures itself; a title-bar
    /// double-click clears this so the user's own rectangle is left alone.
    maximized_by_setting: bool,
}

impl Default for State {
    fn default() -> Self {
        State {
            hwnd: HWND::default(),
            fonts: Fonts::default(),
            content: Content::Empty,
            text: None,
            rich: None,
            rows: Vec::new(),
            hover: None,
            folder_thumbs: Vec::new(),
            folder_thumb_cache: HashMap::new(),
            folder_press: None,
            archive_parts: Vec::new(),
            history_back: Vec::new(),
            history_forward: Vec::new(),
            scroll: 0,
            path: None,
            selected_path: None,
            batch: Vec::new(),
            batch_index: 0,
            zoom: None,
            pan: (0, 0),
            dragging: None,
            right_press: None,
            image_selection: None,
            selection: None,
            pdf: None,
            pdf_doc: None,
            pdf_scroll_drag: None,
            pdf_source: None,
            pdf_text: None,
            pdf_content: None,
            pdf_marquee: None,
            child: None,
            office_host: None,
            office_image_count: 0,
            find: None,
            header_actions: Vec::new(),
            package_button: RECT::default(),
            header_hover: None,
            header_title_rect: RECT::default(),
            header_meta_rect: RECT::default(),
            header_tip_region: None,
            header_tip_shown: None,
            header_tooltip: HWND::default(),
            mouse_tracked: false,
            last_header_click: None,
            source: None,
            pending_source: None,
            pinned: false,
            theme_override: None,
            topmost: false,
            loading_text: "正在生成预览…".to_string(),
            image_detail: None,
            last_click: None,
            loading_since: None,
            title: String::new(),
            meta: String::new(),
            generation: 0,
            activated_at: None,
            foreign_foreground: None,
            last_mouse_click: None,
            detached: false,
            detached_rect: None,
            detach_parent: 0,
            awaiting_detach: false,
            detached_activated: false,
            fullscreen_rect: None,
            maximized_rect: None,
            maximize_restored: false,
            maximized_by_setting: false,
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn point_in_rect(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

/// Caps a title-card string by character count for display. The full value
/// stays in `State` so the hover tooltip can still show all of it.
fn clamp_header_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

thread_local! {
    static TIP_TEXT: RefCell<String> = const { RefCell::new(String::new()) };
    static TIP_FONT: Cell<HFONT> = Cell::new(HFONT::default());
}

/// Adds zero-width break opportunities so long paths/names wrap inside the
/// tooltip instead of stretching it across the monitor.
fn wrap_tooltip_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut since_break = 0usize;
    for ch in text.chars() {
        out.push(ch);
        since_break += 1;
        let separator = matches!(
            ch,
            '\\' | '/' | ' ' | '\t' | '_' | '-' | '.' | '·' | '，' | ',' | '；' | ';'
        );
        if separator || since_break >= 36 {
            out.push('\u{200B}');
            since_break = 0;
        }
    }
    out
}

/// Creates the custom tooltip window used for the delayed title/meta hover.
unsafe fn create_header_tooltip(owner: HWND, instance: HINSTANCE) -> HWND {
    let class = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(tooltip_wndproc),
        hInstance: instance,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        lpszClassName: w!("peekrs-tooltip"),
        ..Default::default()
    };
    let _ = RegisterClassW(&class);
    CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
        w!("peekrs-tooltip"),
        PCWSTR::null(),
        WS_POPUP,
        0,
        0,
        0,
        0,
        Some(owner),
        None,
        Some(instance),
        None,
    )
    .unwrap_or_default()
}

unsafe extern "system" fn tooltip_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(-1),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let device = BeginPaint(hwnd, &mut paint);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let dpi = GetDpiForWindow(hwnd).max(96);
            let palette = theme::current();
            fill_round_rect(device, &client, scale(8, dpi), palette.background);
            stroke_round_rect(device, &client, scale(8, dpi), palette.rule);
            let font = TIP_FONT.with(|slot| slot.get());
            TIP_TEXT.with(|slot| {
                if let Ok(text) = slot.try_borrow() {
                    let pad_x = scale(10, dpi);
                    let pad_y = scale(8, dpi);
                    let mut text_rect = RECT {
                        left: client.left + pad_x,
                        top: client.top + pad_y,
                        right: client.right - pad_x,
                        bottom: client.bottom - pad_y,
                    };
                    text_out(
                        device,
                        &text,
                        &mut text_rect,
                        font,
                        palette.title_fg,
                        DT_LEFT | DT_NOPREFIX | DT_WORDBREAK,
                    );
                }
            });
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Runs `f` against the window state, or does nothing when the state is already
/// borrowed. `SetWindowPos` and `ShowWindow` can deliver `WM_PAINT`
/// synchronously from inside a state mutation, so re-entrancy is normal here and
/// must not panic: a skipped paint is re-requested by the `InvalidateRect` at the
/// end of `present`.
fn with_state_mut<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|slot| slot.try_borrow_mut().ok().map(|mut state| f(&mut state)))
}

fn with_state<R>(f: impl FnOnce(&State) -> R) -> Option<R> {
    STATE.with(|slot| slot.try_borrow().ok().map(|state| f(&state)))
}

/// Double-click on the title bar: cover the current monitor's work area, or
/// restore the exact pre-maximize rectangle. Done manually so the borderless
/// popup has no system frame padding at any DPI.
///
/// `SetWindowPos` must run without holding a `State` borrow: Windows posts
/// `WM_SIZE` synchronously from inside it, and that handler needs `&mut State`
/// to resize hosted Office previews. Holding the borrow across the call made
/// the nested `with_state_mut` silently skip, leaving a larger window wrapped
/// around an unscaled Office preview.
fn toggle_maximize() {
    let Some((hwnd, fullscreen, saved)) =
        with_state(|state| (state.hwnd, state.fullscreen_rect, state.maximized_rect))
    else {
        return;
    };
    if hwnd.0.is_null() || fullscreen.is_some() {
        return;
    }
    if let Some(saved) = saved {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                saved.left,
                saved.top,
                (saved.right - saved.left).max(1),
                (saved.bottom - saved.top).max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        with_state_mut(|state| {
            state.maximized_rect = None;
            state.maximize_restored = true;
            state.maximized_by_setting = false;
        });
    } else {
        let mut current = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut current) }.is_err() {
            return;
        }
        let (x, y, width, height) = work_area();
        if unsafe {
            SetWindowPos(
                hwnd,
                None,
                x,
                y,
                width.max(1),
                height.max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        }
        .is_ok()
        {
            with_state_mut(|state| {
                state.maximized_rect = Some(current);
                state.maximize_restored = false;
                state.maximized_by_setting = false;
            });
        }
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn reset_office_menu_state() {
    OFFICE_MENU_ACTIVE.store(false, Ordering::SeqCst);
    OFFICE_MENU_WAIT_RELEASE.store(false, Ordering::SeqCst);
    OFFICE_MENU_PENDING_UP.store(false, Ordering::SeqCst);
    OFFICE_MENU_TICKS.store(0, Ordering::SeqCst);
    OFFICE_MENU_IDLE_TICKS.store(0, Ordering::SeqCst);
}

fn send_office_mouse(flags: MOUSE_EVENT_FLAGS) -> bool {
    let inputs = [INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }];
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) == inputs.len() as u32 }
}

fn hide_office_shield() {
    // Keep the low-level mouse hook installed for the whole preview window
    // lifetime: it also catches the mouse side buttons over non-Office content.
    reset_office_menu_state();
    let shield = office_shield();
    if !shield.0.is_null() {
        unsafe {
            let _ = KillTimer(Some(shield), OFFICE_SHIELD_TIMER_ID);
            let _ = KillTimer(Some(shield), OFFICE_SHIELD_SCROLL_TIMER_ID);
            let _ = KillTimer(Some(shield), OFFICE_SHIELD_MENU_TIMER_ID);
            if GetCapture() == shield {
                let _ = ReleaseCapture();
            }
            let _ = ShowWindow(shield, SW_HIDE);
        }
    }
    OFFICE_SHIELD_DRAG.with(|cell| {
        cell.set(OfficeShieldDrag {
            active: false,
            dragging: false,
            start: (0, 0),
            last: (0, 0),
            accum_x: 0,
            accum_y: 0,
        });
    });
    OFFICE_SHIELD_LEFT.with(|cell| {
        cell.set(OfficeShieldLeft {
            active: false,
            dragging: false,
            start: (0, 0),
        });
    });
}

fn show_office_shield() {
    // Never bring the shield back on top of an open Office context menu.
    if OFFICE_MENU_ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    let container = container();
    if container.0.is_null() {
        return;
    }
    unsafe {
        if !IsWindowVisible(container).as_bool() {
            return;
        }
        let mut client = RECT::default();
        let _ = GetClientRect(container, &mut client);
        let width = client.right.max(0);
        let height = client.bottom.max(0);
        if width <= 0 || height <= 0 {
            return;
        }
        let mut shield = office_shield();
        if shield.0.is_null() {
            // Create hidden first so the layered alpha is in place before the
            // shield is ever painted, avoiding a one-frame solid flash.
            let created = CreateWindowExW(
                WS_EX_LAYERED,
                w!("STATIC"),
                w!(""),
                WS_CHILD,
                0,
                0,
                width,
                height,
                Some(container),
                None,
                None,
                None,
            );
            let Ok(created) = created else {
                crate::log::write(&format!("Office 输入保护层创建失败：{created:?}"));
                return;
            };
            shield = created;
            let _ = SetLayeredWindowAttributes(shield, COLORREF(0), 1, LWA_ALPHA);
            let _ = SetWindowLongPtrW(
                shield,
                GWLP_WNDPROC,
                office_shield_wndproc as *const () as usize as isize,
            );
            OFFICE_SHIELD.store(shield.0 as isize, Ordering::SeqCst);
        }
        // Always bring the shield to the top of the container's children:
        // the Office preview handler creates its own child window asynchronously.
        let _ = SetWindowPos(
            shield,
            Some(HWND_TOP),
            0,
            0,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
    install_office_wheel_hook();
}

struct OfficeTargetSearch {
    point: POINT,
    best: HWND,
    best_area: i64,
    fallback: HWND,
    fallback_area: i64,
}

unsafe extern "system" fn office_target_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = &mut *(lparam.0 as *mut OfficeTargetSearch);
    let shield = office_shield();
    if hwnd == shield || !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err() {
        return BOOL(1);
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        return BOOL(1);
    }
    let area = i64::from(width) * i64::from(height);
    if area < search.fallback_area {
        search.fallback = hwnd;
        search.fallback_area = area;
    }
    if search.point.x >= rect.left
        && search.point.x < rect.right
        && search.point.y >= rect.top
        && search.point.y < rect.bottom
        && area <= search.best_area
    {
        search.best = hwnd;
        search.best_area = area;
    }
    BOOL(1)
}

fn is_workbook_path(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        matches!(
            extension.to_string_lossy().to_ascii_lowercase().as_str(),
            "xlsx" | "xlsm" | "xltx" | "xltm"
        )
    })
}

/// Deepest visible Office window under a screen point, ignoring our shield.
fn office_target_at(point: POINT) -> HWND {
    let container = container();
    if container.0.is_null() {
        return HWND::default();
    }
    let mut search = OfficeTargetSearch {
        point,
        best: HWND::default(),
        best_area: i64::MAX,
        fallback: HWND::default(),
        fallback_area: i64::MAX,
    };
    unsafe {
        let _ = EnumChildWindows(
            Some(container),
            Some(office_target_proc),
            LPARAM(&mut search as *mut _ as isize),
        );
    }
    if !search.best.0.is_null() {
        search.best
    } else if !search.fallback.0.is_null() {
        search.fallback
    } else {
        container
    }
}

fn post_office_wheel(cursor: POINT, horizontal: bool, delta: i32) {
    if delta == 0 {
        return;
    }
    if scroll_excel_at(cursor, horizontal, delta) {
        return;
    }
    let target = office_target_at(cursor);
    if target.0.is_null() {
        return;
    }
    let mut wparam = ((delta as u32) & 0xFFFF) << 16;
    if horizontal {
        // Excel / Word treat Shift+wheel as horizontal scrolling.
        wparam |= 0x0004;
    }
    let lparam =
        LPARAM(((((cursor.y as u32) & 0xFFFF) << 16) | ((cursor.x as u32) & 0xFFFF)) as isize);
    unsafe {
        let _ = PostMessageW(Some(target), WM_MOUSEWHEEL, WPARAM(wparam as usize), lparam);
    }
}

/// Excel previews are COM/OLE child windows inside Excel itself. Excel refuses
/// WM_MOUSEWHEEL while its window is inactive, so hovering a normal preview
/// did nothing until the user clicked inside the sheet to activate Excel.
/// WM_VSCROLL/WM_HSCROLL with the sheet's own scrollbar handle scrolls the
/// inactive sheet directly, matching PDF/image wheel scrolling without
/// stealing keyboard focus from Explorer.
struct ExcelScrollTargets {
    sheet: HWND,
    vertical: HWND,
    horizontal: HWND,
}

unsafe extern "system" fn excel_scroll_target_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let targets = &mut *(lparam.0 as *mut ExcelScrollTargets);
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let class = window_class_name(hwnd).to_ascii_lowercase();
    if class == "excel7" {
        targets.sheet = hwnd;
    }
    if class.contains("scrollbar") {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok() {
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            if width > 0 && height > 0 {
                if height > width && targets.vertical.0.is_null() {
                    targets.vertical = hwnd;
                } else if width > height && targets.horizontal.0.is_null() {
                    targets.horizontal = hwnd;
                }
            }
        }
    }
    BOOL(1)
}

fn excel_scroll_targets() -> Option<ExcelScrollTargets> {
    let container = container();
    if container.0.is_null() {
        return None;
    }
    let mut targets = ExcelScrollTargets {
        sheet: HWND::default(),
        vertical: HWND::default(),
        horizontal: HWND::default(),
    };
    unsafe {
        let _ = EnumChildWindows(
            Some(container),
            Some(excel_scroll_target_proc),
            LPARAM(&mut targets as *mut _ as isize),
        );
    }
    if targets.sheet.0.is_null() {
        return None;
    }
    Some(targets)
}

/// Returns true when the wheel was handled through Excel's native scroll
/// messages. `delta` uses wheel sign (positive = up/left, negative =
/// down/right), matching `WM_MOUSEWHEEL` semantics.
fn scroll_excel_at(_cursor: POINT, horizontal: bool, delta: i32) -> bool {
    if delta == 0 {
        return false;
    }
    let Some(targets) = excel_scroll_targets() else {
        return false;
    };
    let bar = if horizontal {
        targets.horizontal
    } else {
        targets.vertical
    };
    if bar.0.is_null() {
        return false;
    }
    let notches = ((delta.abs() + 60) / 120).max(1);
    // Excel's own wheel scroll jumps three rows per notch, which is unusable
    // for sheets with tall rows (e.g. a photo product table where one row is
    // taller than the preview). Scroll one row/column per notch instead, so
    // one notch advances exactly one line/item regardless of row height.
    let steps = notches;
    let backward = delta < 0;
    let (message, code) = if horizontal {
        if backward {
            (WM_HSCROLL, SB_LINERIGHT)
        } else {
            (WM_HSCROLL, SB_LINELEFT)
        }
    } else if backward {
        (WM_VSCROLL, SB_LINEDOWN)
    } else {
        (WM_VSCROLL, SB_LINEUP)
    };
    for _ in 0..steps {
        unsafe {
            let _ = PostMessageW(
                Some(targets.sheet),
                message,
                WPARAM(code),
                LPARAM(bar.0 as isize),
            );
        }
    }
    true
}

fn forward_office_wheel(message: u32, wparam: WPARAM, lparam: LPARAM) {
    let point = POINT {
        x: (lparam.0 & 0xFFFF) as i16 as i32,
        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    };
    forward_office_wheel_at(point, message, ((wparam.0 >> 16) as u16 as i16) as i32);
}

fn forward_office_wheel_at(point: POINT, message: u32, delta: i32) {
    if delta == 0 {
        return;
    }
    if message == WM_MOUSEHWHEEL {
        // Horizontal wheel positive means scroll right; our helper uses
        // positive for left, like a drag toward the left.
        if scroll_excel_at(point, true, -delta) {
            return;
        }
    } else {
        let horizontal = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        if scroll_excel_at(point, horizontal, delta) {
            return;
        }
    }
    let target = office_target_at(point);
    if target.0.is_null() {
        return;
    }
    let wparam = WPARAM((((delta as u32) & 0xFFFF) << 16) as usize);
    let lparam =
        LPARAM(((((point.y as u32) & 0xFFFF) << 16) | ((point.x as u32) & 0xFFFF)) as isize);
    unsafe {
        let _ = PostMessageW(Some(target), message, wparam, lparam);
    }
}

fn window_class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 64];
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) };
    let length = length.max(0) as usize;
    String::from_utf16_lossy(&buffer[..length.min(buffer.len())])
}

fn is_scrollbar_window(hwnd: HWND) -> bool {
    let container = container();
    let mut current = hwnd;
    while !current.0.is_null() && current != container {
        let class = window_class_name(current).to_ascii_lowercase();
        if class.contains("scrollbar") {
            return true;
        }
        current = unsafe { windows::Win32::UI::WindowsAndMessaging::GetParent(current) }
            .unwrap_or_default();
    }
    false
}

/// Wheel messages go to the focused window, which is usually Explorer (or the
/// app underneath) for an inactive preview. Catch them while the pointer is
/// inside the Office content and hand them to the Office child under the
/// cursor, so the sheet scrolls without activating the preview.
unsafe extern "system" fn office_wheel_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0
        && !OFFICE_MENU_ACTIVE.load(Ordering::SeqCst)
        && (wparam.0 == WM_XBUTTONDOWN as usize || wparam.0 == WM_XBUTTONUP as usize)
    {
        let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        // A WebView2 child may own the real foreground window even though it
        // is hosted under our preview; either the foreground belongs to us or
        // the pointer is over our window (WindowFromPoint returns the deepest
        // child, which is still a descendant of the preview HWND).
        let main = HWND(MAIN_WINDOW.load(Ordering::SeqCst) as *mut c_void);
        let visible = !main.0.is_null() && IsWindowVisible(main).as_bool();
        let under = if visible {
            WindowFromPoint(info.pt)
        } else {
            HWND::default()
        };
        let foreground = if visible {
            GetForegroundWindow()
        } else {
            HWND::default()
        };
        let under_belongs = window_belongs_to(under, main);
        let foreground_belongs = window_belongs_to(foreground, main);
        let over_preview = visible && (under_belongs || foreground_belongs);
        let button = ((info.mouseData >> 16) & 0xFFFF) as u16;
        crate::log::write(&format!(
            "侧键: btn={} under={:?}({}) fg={:?}({}) under_belongs={} fg_belongs={} fg_ours={} visible={}",
            button,
            under.0,
            window_class_name(under),
            foreground.0,
            window_class_name(foreground),
            under_belongs,
            foreground_belongs,
            foreground_is_our_preview(),
            visible
        ));
        if (foreground_is_our_preview() || over_preview) && info.flags & 0x0000_0001 == 0 {
            if wparam.0 == WM_XBUTTONDOWN as usize
                && (button == XBUTTON1 || button == XBUTTON2)
                && !main.0.is_null()
            {
                let _ = PostMessageW(
                    Some(main),
                    WM_XBUTTONDOWN,
                    WPARAM((button as usize) << 16),
                    lparam,
                );
            }
            // Consume both down and up so a focused WebView2 never also runs
            // its own side-button handler.
            return LRESULT(1);
        }
    }
    if code >= 0 && OFFICE_MENU_ACTIVE.load(Ordering::SeqCst) {
        let message = wparam.0 as u32;
        let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        // Ignore the synthetic right-button events we sent to open the menu.
        if info.flags & 0x0000_0001 == 0 {
            if message == WM_MOUSEMOVE {
                OFFICE_MENU_IDLE_TICKS.store(0, Ordering::SeqCst);
            } else if matches!(
                message,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
            ) {
                // A real click on a menu command (or outside to dismiss it):
                // wait for the matching release, because Excel runs the chosen
                // command on mouse-up.
                OFFICE_MENU_WAIT_RELEASE.store(true, Ordering::SeqCst);
                OFFICE_MENU_IDLE_TICKS.store(0, Ordering::SeqCst);
            } else if matches!(
                message,
                WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP
            ) && OFFICE_MENU_WAIT_RELEASE.swap(false, Ordering::SeqCst)
            {
                let shield = office_shield();
                if !shield.0.is_null() {
                    let _ = PostMessageW(
                        Some(shield),
                        MSG_OFFICE_RESTORE_SHIELD,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }
    if code >= 0
        && OFFICE_MENU_ACTIVE.load(Ordering::SeqCst)
        && (wparam.0 == WM_MOUSEWHEEL as usize || wparam.0 == WM_MOUSEHWHEEL as usize)
    {
        // Do not scroll the sheet behind an open context menu.
        return LRESULT(1);
    }
    if code >= 0 && (wparam.0 == WM_MOUSEWHEEL as usize || wparam.0 == WM_MOUSEHWHEEL as usize) {
        let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        let container = container();
        let mut rect = RECT::default();
        let over_own_surface = with_state(|state| {
            if state.office_host.is_none() {
                return false;
            }
            let under = WindowFromPoint(info.pt);
            under == state.hwnd || unsafe { IsChild(state.hwnd, under).as_bool() }
        })
        .unwrap_or(false);
        if over_own_surface
            && !container.0.is_null()
            && IsWindowVisible(container).as_bool()
            && GetWindowRect(container, &mut rect).is_ok()
            && info.pt.x >= rect.left
            && info.pt.x < rect.right
            && info.pt.y >= rect.top
            && info.pt.y < rect.bottom
        {
            let delta = ((info.mouseData >> 16) as u16 as i16) as i32;
            forward_office_wheel_at(info.pt, wparam.0 as u32, delta);
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn install_office_wheel_hook() {
    if OFFICE_WHEEL_HOOK.load(Ordering::SeqCst) != 0 {
        return;
    }
    unsafe {
        match SetWindowsHookExW(WH_MOUSE_LL, Some(office_wheel_hook_proc), None, 0) {
            Ok(hook) => {
                OFFICE_WHEEL_HOOK.store(hook.0 as isize, Ordering::SeqCst);
            }
            Err(error) => {
                crate::log::write(&format!("安装 Office 滚轮钩子失败：{error}"));
            }
        }
    }
}

fn uninstall_office_wheel_hook() {
    let hook = OFFICE_WHEEL_HOOK.swap(0, Ordering::SeqCst);
    if hook != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(hook as *mut c_void));
        }
    }
}

/// A scrollbar, cell range or text range needs real press/move/release input.
/// Hide the shield and hand a left press to the Office child under the cursor.
/// Posting the press directly avoids depending on synthetic system input
/// (SendInput can be rejected or swallowed by security/hook software), and the
/// matching physical release still reaches the Office window because the
/// shield is hidden; Excel captures the mouse for drag selection on its own.
fn begin_office_drag_passthrough(shield: HWND) {
    unsafe {
        if GetCapture() == shield {
            let _ = ReleaseCapture();
        }
        let mut cursor = POINT::default();
        let target = if GetCursorPos(&mut cursor).is_ok() {
            office_target_at(cursor)
        } else {
            HWND::default()
        };
        let _ = ShowWindow(shield, SW_HIDE);

        let mut delivered = false;
        if !target.0.is_null() {
            let mut client = cursor;
            if ScreenToClient(target, &mut client).as_bool() {
                let lparam = LPARAM(
                    (((client.y as u32) & 0xFFFF) << 16 | ((client.x as u32) & 0xFFFF)) as isize,
                );
                delivered =
                    PostMessageW(Some(target), WM_LBUTTONDOWN, WPARAM(0x0001), lparam).is_ok();
            }
        }
        if !delivered {
            let inputs = [INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_LEFTDOWN,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            }];
            let sent = SendInput(&inputs, size_of::<INPUT>() as i32);
            if sent == 0 {
                crate::log::write("Office 左键：投递按下失败，无法开始选择");
            }
        }
        OFFICE_LEFT_UP_TICKS.store(0, Ordering::SeqCst);
        let _ = SetTimer(Some(shield), OFFICE_SHIELD_SCROLL_TIMER_ID, 20, None);
    }
}

fn reset_office_drag() {
    OFFICE_SHIELD_DRAG.with(|cell| {
        cell.set(OfficeShieldDrag {
            active: false,
            dragging: false,
            start: (0, 0),
            last: (0, 0),
            accum_x: 0,
            accum_y: 0,
        });
    });
    OFFICE_SHIELD_LEFT.with(|cell| {
        cell.set(OfficeShieldLeft {
            active: false,
            dragging: false,
            start: (0, 0),
        });
    });
}

/// Near-invisible child covering a hosted Office preview. All mouse input is
/// stopped here so Excel/Word/PowerPoint cannot edit the document while
/// previewing; scrolling and right-button panning are forwarded to the real
/// preview child window.
unsafe extern "system" fn office_shield_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut paint);
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut cursor = POINT::default();
            if GetCursorPos(&mut cursor).is_ok() {
                let target = office_target_at(cursor);
                if is_scrollbar_window(target) {
                    begin_office_drag_passthrough(hwnd);
                    return LRESULT(0);
                }
            }
            // Let Excel/Word/PowerPoint receive the real press/move/release so
            // the left button can select text, cells or embedded pictures
            // natively; the timer brings the shield back once the button is up.
            begin_office_drag_passthrough(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            OFFICE_SHIELD_LEFT.with(|cell| {
                cell.set(OfficeShieldLeft {
                    active: false,
                    dragging: false,
                    start: (0, 0),
                });
            });
            LRESULT(0)
        }
        // Double click could enter edit mode inside Excel; keep it as a plain
        // click selection instead.
        WM_LBUTTONDBLCLK | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_MBUTTONDBLCLK => LRESULT(0),
        WM_XBUTTONDOWN => handle_xbutton(wparam),
        WM_XBUTTONUP => LRESULT(1),
        WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            OFFICE_SHIELD_DRAG.with(|cell| {
                cell.set(OfficeShieldDrag {
                    active: true,
                    dragging: false,
                    start: (x, y),
                    last: (x, y),
                    accum_x: 0,
                    accum_y: 0,
                });
            });
            let _ = SetCapture(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            OFFICE_SHIELD_LEFT.with(|cell| {
                let mut left = cell.get();
                if left.active
                    && !left.dragging
                    && ((x - left.start.0).abs() >= 4 || (y - left.start.1).abs() >= 4)
                {
                    left.dragging = true;
                    cell.set(left);
                }
            });
            let mut send = (0i32, 0i32);
            OFFICE_SHIELD_DRAG.with(|cell| {
                let mut drag = cell.get();
                if !drag.active {
                    return;
                }
                let dx = x - drag.last.0;
                let dy = y - drag.last.1;
                drag.last = (x, y);
                if !drag.dragging {
                    if (x - drag.start.0).abs() < 4 && (y - drag.start.1).abs() < 4 {
                        cell.set(drag);
                        return;
                    }
                    drag.dragging = true;
                }
                // 60 physical pixels of drag = one wheel notch (120 units),
                // which is rougly the same visual travel as PDF/image panning.
                drag.accum_y += dy * 2;
                drag.accum_x += dx * 2;
                if drag.accum_y.abs() >= 120 {
                    let delta = (drag.accum_y / 120) * 120;
                    drag.accum_y -= delta;
                    send.0 = delta;
                }
                if drag.accum_x.abs() >= 120 {
                    let delta = (drag.accum_x / 120) * 120;
                    drag.accum_x -= delta;
                    send.1 = delta;
                }
                cell.set(drag);
            });
            let mut cursor = POINT { x, y };
            unsafe {
                let _ = ClientToScreen(hwnd, &mut cursor);
            }
            if send.0 != 0 {
                post_office_wheel(cursor, false, send.0);
            }
            if send.1 != 0 {
                post_office_wheel(cursor, true, send.1);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let drag = OFFICE_SHIELD_DRAG.with(|cell| {
                let drag = cell.get();
                cell.set(OfficeShieldDrag {
                    active: false,
                    dragging: false,
                    start: (0, 0),
                    last: (0, 0),
                    accum_x: 0,
                    accum_y: 0,
                });
                drag
            });
            if drag.active {
                let left_active = OFFICE_SHIELD_LEFT.with(|cell| cell.get().active);
                if !left_active && GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
                if !drag.dragging {
                    let mut cursor = POINT::default();
                    let target = if GetCursorPos(&mut cursor).is_ok() {
                        office_target_at(cursor)
                    } else {
                        HWND::default()
                    };
                    OFFICE_MENU_TARGET.store(target.0 as isize, Ordering::SeqCst);
                    if let Some(main) = with_state(|state| state.hwnd) {
                        let _ = PostMessageW(Some(main), MSG_OFFICE_MENU, WPARAM(0), LPARAM(0));
                    }
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            reset_office_drag();
            LRESULT(0)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            forward_office_wheel(message, wparam, lparam);
            LRESULT(0)
        }
        MSG_OFFICE_RESTORE_SHIELD => {
            let _ = KillTimer(Some(hwnd), OFFICE_SHIELD_MENU_TIMER_ID);
            reset_office_menu_state();
            if with_state(|state| state.office_host.is_some()).unwrap_or(false) {
                let _ = SetTimer(Some(hwnd), OFFICE_SHIELD_TIMER_ID, 180, None);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == OFFICE_SHIELD_TIMER_ID {
                let _ = KillTimer(Some(hwnd), OFFICE_SHIELD_TIMER_ID);
                if with_state(|state| state.office_host.is_some()).unwrap_or(false) {
                    show_office_shield();
                }
                LRESULT(0)
            } else if wparam.0 == OFFICE_SHIELD_MENU_TIMER_ID {
                let ticks = OFFICE_MENU_TICKS.fetch_add(1, Ordering::SeqCst) + 1;
                if OFFICE_MENU_PENDING_UP.load(Ordering::SeqCst) && ticks >= 1 {
                    let _ = send_office_mouse(MOUSEEVENTF_RIGHTUP);
                    OFFICE_MENU_PENDING_UP.store(false, Ordering::SeqCst);
                    crate::log::write("Office 右键：已发送右键按下与松开，等待菜单关闭");
                }
                if OFFICE_MENU_ACTIVE.load(Ordering::SeqCst)
                    && !OFFICE_MENU_WAIT_RELEASE.load(Ordering::SeqCst)
                {
                    // Excel's modern context menu is not a classic HMENU, so
                    // there is no reliable "menu open" window to poll. Keep the
                    // shield hidden until the user clicks a command / outside
                    // (the hook observes that) or no input happens for a while.
                    let idle = OFFICE_MENU_IDLE_TICKS.fetch_add(1, Ordering::SeqCst) + 1;
                    if idle >= 300 {
                        crate::log::write("Office 右键：菜单长时间无操作，恢复保护层");
                        let _ = KillTimer(Some(hwnd), OFFICE_SHIELD_MENU_TIMER_ID);
                        reset_office_menu_state();
                        if with_state(|state| state.office_host.is_some()).unwrap_or(false) {
                            show_office_shield();
                        }
                    }
                } else {
                    OFFICE_MENU_IDLE_TICKS.store(0, Ordering::SeqCst);
                }
                LRESULT(0)
            } else if wparam.0 == OFFICE_SHIELD_SCROLL_TIMER_ID {
                let down = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 } & 0x8000;
                if down == 0 {
                    // Physical key-up is visible to GetAsyncKeyState before
                    // Excel's thread finishes dispatching the matching
                    // WM_LBUTTONUP. Keep the shield hidden a little longer so
                    // the release reaches the preview and object selection
                    // (e.g. an embedded picture) completes, not just the press.
                    let ticks = OFFICE_LEFT_UP_TICKS.fetch_add(1, Ordering::SeqCst) + 1;
                    if ticks >= 3 {
                        let _ = KillTimer(Some(hwnd), OFFICE_SHIELD_SCROLL_TIMER_ID);
                        OFFICE_LEFT_UP_TICKS.store(0, Ordering::SeqCst);
                        if with_state(|state| state.office_host.is_some()).unwrap_or(false) {
                            show_office_shield();
                        }
                    }
                } else {
                    OFFICE_LEFT_UP_TICKS.store(0, Ordering::SeqCst);
                }
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, message, wparam, lparam)
            }
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

/// Creates the single preview window (hidden) and, for the resident process,
/// installs the tray icon. A detached pinned preview skips the tray.
pub fn init(host: Host, detached: bool) -> Result<(), String> {
    *HOST.lock().unwrap_or_else(|error| error.into_inner()) = Some(host);

    unsafe {
        let module = GetModuleHandleW(None).map_err(|error| error.to_string())?;
        let instance = HINSTANCE(module.0);

        // Icon resource 1 is the one `build.rs` embeds from `assets/peekrs.ico`.
        let icon = LoadIconW(Some(instance), PCWSTR(1 as *const u16)).unwrap_or_default();

        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("peekrs-preview"),
            ..Default::default()
        };
        RegisterClassW(&class);

        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            w!("peekrs-preview"),
            w!("peekrs"),
            // Clip children out of the main window's DC: Office preview
            // handlers and WebView2 live in child windows, and without this
            // the buffered repaint of the card covers them with white.
            WS_POPUP | WS_THICKFRAME | WS_CLIPCHILDREN,
            0,
            0,
            640,
            480,
            None,
            None,
            Some(instance),
            None,
        )
        .map_err(|error| format!("创建预览窗口失败：{error}"))?;

        // Windows 11 rounds popup corners on request; older builds ignore it.
        let preference = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &preference as *const _ as *const c_void,
            size_of::<i32>() as u32,
        );
        // Windows 11 paints an accent/gray active-window border on top of the
        // custom client frame. It flashes on activation (clicking a header
        // button) and looks like a gray ring around the preview. Suppress it;
        // the canvas and cards draw the whole visual frame themselves.
        let border = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const _ as *const c_void,
            size_of::<u32>() as u32,
        );

        let tooltip = create_header_tooltip(hwnd, instance);

        // The child window plugin previews are parented to. It lives on this
        // thread with the preview window and is only shown while a plugin's
        // own child window is on screen.
        let content_class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(content_wndproc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("peekrs-content"),
            ..Default::default()
        };
        RegisterClassW(&content_class);
        let container = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("peekrs-content"),
            w!(""),
            WS_CHILD | WS_CLIPCHILDREN,
            0,
            0,
            10,
            10,
            Some(hwnd),
            None,
            Some(instance),
            None,
        )
        .map_err(|error| format!("创建内容容器失败：{error}"))?;
        CONTENT_HOST.store(container.0 as isize, Ordering::SeqCst);

        // The find box: a real EDIT control so typing, caret movement and IME
        // composition all come from Windows instead of being re-invented.
        let find_edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | windows::Win32::UI::WindowsAndMessaging::WS_VISIBLE
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            0,
            0,
            10,
            10,
            Some(hwnd),
            Some(HMENU(ID_FIND_EDIT as *mut c_void)),
            Some(instance),
            None,
        )
        .map_err(|error| format!("创建查找框失败：{error}"))?;
        let _ = ShowWindow(find_edit, SW_HIDE);
        FIND_EDIT.store(find_edit.0 as isize, Ordering::SeqCst);
        let previous = SetWindowLongPtrW(
            find_edit,
            GWLP_WNDPROC,
            find_edit_proc as *const () as usize as isize,
        );
        FIND_EDIT_OLD_PROC.store(previous, Ordering::SeqCst);

        STATE.with(|state| {
            if let Ok(mut state) = state.try_borrow_mut() {
                state.hwnd = hwnd;
                state.header_tooltip = tooltip;
                state.detached = detached;
                MAIN_WINDOW.store(hwnd.0 as isize, Ordering::SeqCst);
            }
        });
        if !detached {
            crate::tray::add(hwnd, icon);
        }
        // Installed for the whole preview window lifetime: besides forwarding
        // wheel input to hosted Office content it also catches mouse side
        // buttons while focus is inside a plugin child (WebView2 etc.), where
        // the child would otherwise swallow XBUTTON and never let the host
        // return to the previous file or folder.
        install_office_wheel_hook();
    }

    Ok(())
}

pub fn hwnd() -> HWND {
    with_state(|state| state.hwnd).unwrap_or_default()
}

/// Loads a freshly installed plugin directory into the running host. Used by
/// the settings page after an optional plugin finishes installing.
pub(crate) fn load_installed_plugin(directory: &Path) -> Result<usize, String> {
    let mut guard = HOST.lock().unwrap_or_else(|error| error.into_inner());
    guard
        .as_mut()
        .map(|host| host.load_installed(directory))
        .unwrap_or_else(|| Err("插件宿主尚未初始化".into()))
}

/// The host-owned container plugins parent their windows to.
fn container() -> HWND {
    HWND(CONTENT_HOST.load(Ordering::SeqCst) as *mut c_void)
}

/// Fits a plugin-owned child window to the host container. Child windows do
/// not resize themselves when their parent changes size, so switching from a
/// folder/other-sized preview into a WebView2/plugin preview used to leave
/// the plugin drawing at the old size inside the new window.
unsafe fn fit_child_to_container(child: HWND) {
    if child.0.is_null() {
        return;
    }
    let container = container();
    if container.0.is_null() {
        return;
    }
    let mut client = RECT::default();
    if GetClientRect(container, &mut client).is_ok() {
        let _ = SetWindowPos(
            child,
            None,
            0,
            0,
            client.right.max(1),
            client.bottom.max(1),
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

fn hide_container() {
    let container = container();
    if !container.0.is_null() {
        unsafe {
            let _ = ShowWindow(container, SW_HIDE);
        }
    }
}

/// Moves and resizes the container to cover the preview window's content area.
/// Called before a render request (so the plugin sees the final size) and
/// whenever the window moves or resizes.
fn layout_container(hwnd: HWND) {
    let container = container();
    if container.0.is_null() || hwnd.0.is_null() {
        return;
    }
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let area = content_area(&client, dpi);
        let width = (area.right - area.left).max(0);
        let height = (area.bottom - area.top).max(0);
        let _ = SetWindowPos(
            container,
            None,
            area.left,
            area.top,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        // A hosted plugin child must follow the container to the new size.
        let mut child = GetWindow(container, GW_CHILD).unwrap_or_default();
        while !child.0.is_null() {
            fit_child_to_container(child);
            match GetWindow(child, GW_HWNDNEXT) {
                Ok(next) => child = next,
                Err(_) => break,
            }
        }
        // Round the plugin host to match the card it sits in.
        if width > 0 && height > 0 {
            let radius = scale(8, dpi).max(1);
            let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, radius * 2, radius * 2);
            if SetWindowRgn(container, Some(region), true) == 0 {
                let _ = DeleteObject(HGDIOBJ(region.0));
            }
        }
        // Keep the Office input shield covering the container after every
        // move/resize; `present` raises it above the Office window.
        let shield = office_shield();
        if !shield.0.is_null() {
            let _ = SetWindowPos(
                shield,
                None,
                0,
                0,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

/// Paints the container background (visible for a moment before a plugin's
/// window covers it, or when the plugin paints nothing).
unsafe extern "system" fn content_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut paint_struct = PAINTSTRUCT::default();
            let device = BeginPaint(hwnd, &mut paint_struct);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            fill(device, &client, theme::current().background);
            let _ = EndPaint(hwnd, &paint_struct);
            LRESULT(0)
        }
        WM_PRINTCLIENT => {
            let device = HDC(wparam.0 as *mut c_void);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            fill(device, &client, theme::current().background);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

pub fn is_visible() -> bool {
    with_state(|state| !state.hwnd.0.is_null() && unsafe { IsWindowVisible(state.hwnd).as_bool() })
        .unwrap_or(false)
}

/// Whether the current preview stays open when focus leaves it (pinned,
/// topmost or the keep-open setting). The trigger key and Esc close it even
/// while another application owns the foreground.
pub fn keeps_open() -> bool {
    crate::config::keep_open() || with_state(|state| state.pinned || state.topmost).unwrap_or(false)
}

/// Whether the find bar is open: the hook then leaves Esc, arrows and the
/// trigger key to the box instead of closing or stepping the preview.
/// True when the preview was opened for more than one selected file. The
/// keyboard hook only lets arrows switch files in that case; a single-file
/// preview that happens to have focus keeps its arrow keys.
pub fn owns_multiple_files() -> bool {
    with_state(|state| state.batch.len() > 1).unwrap_or(false)
}

pub fn find_active() -> bool {
    with_state(|state| state.find.is_some()).unwrap_or(false)
}

/// Whether the find input box currently holds keyboard focus. The hook only
/// hands keys to the box when it is really focused, so clicking back into the
/// preview restores normal space / arrow behavior.
pub fn find_edit_focused() -> bool {
    let edit = find_edit();
    !edit.0.is_null() && unsafe { GetFocus() == edit }
}

pub fn hide() {
    with_state_mut(State::close_preview);
}

/// Waits briefly for the Office host thread to finish `Unload` while keeping
/// this UI thread responsive to window messages sent by the COM server. Does
/// not dispatch queued messages, so it is safe inside the close path.
fn wait_office_unload(done: std::sync::mpsc::Receiver<()>) {
    let deadline = Instant::now() + Duration::from_millis(1200);
    while Instant::now() < deadline {
        if done.try_recv().is_ok() {
            break;
        }
        let mut message = MSG::default();
        unsafe {
            let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Shows `path`, or hides the window when it is already up.
pub fn toggle_selection(foreground: HWND) {
    if is_visible() {
        hide();
        return;
    }

    let paths = crate::selection::selected_paths_direct(foreground);
    if !paths.is_empty() {
        crate::log::write(&format!(
            "空格：前台={} 选中 {} 项，首项={}",
            crate::hook::class_of_window(foreground),
            paths.len(),
            paths[0].display()
        ));
        show_selection(paths, Some(foreground));
        return;
    }

    // Third-party file managers have no shell view to ask. Ask them to copy
    // their selection on a worker thread and keep the UI pumping messages; the
    // result comes back as MSG_BRIDGE.
    if crate::selection::is_file_manager_window(foreground) {
        crate::log::write(&format!(
            "空格：前台={} 开始剪贴板桥接",
            crate::hook::class_of_window(foreground)
        ));
        with_state_mut(|state| state.pending_source = Some(foreground.0 as isize));
        crate::selection::start_clipboard_bridge(foreground);
        return;
    }

    crate::log::write(&format!(
        "空格：前台={} 但没有取到选中项（{}）",
        crate::hook::class_of_window(foreground),
        crate::hook::gate_report(foreground)
    ));
}

/// Posts `MSG_BRIDGE` to the preview window from a worker thread.
pub fn notify_bridge_ready() {
    let window = MAIN_WINDOW.load(Ordering::SeqCst);
    if window == 0 {
        return;
    }
    unsafe {
        let _ = PostMessageW(
            Some(HWND(window as *mut c_void)),
            MSG_BRIDGE,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

fn handle_bridge_result() {
    let Some(paths) = crate::selection::take_bridge_result() else {
        return;
    };
    if paths.is_empty() {
        crate::log::write("剪贴板桥接没有取到文件");
        return;
    }
    crate::log::write(&format!(
        "剪贴板桥接：选中 {} 项，首项={}",
        paths.len(),
        paths[0].display()
    ));
    let source = with_state_mut(|state| state.pending_source.take()).flatten();
    with_state_mut(|state| state.show_batch(paths, source));
}

/// Starts a preview of a whole shell selection without stealing focus from the
/// file manager: the first item is shown, the preview follows the selection as
/// the user moves around, and a multi-selection gets title-bar arrows.
fn show_selection(paths: Vec<PathBuf>, source: Option<HWND>) {
    with_state_mut(|state| {
        state.show_batch(paths, source.map(|window| window.0 as isize));
    });
}

/// Previews paths given on the command line. There is no selection to follow.
pub fn show_paths(paths: Vec<PathBuf>) {
    with_state_mut(|state| state.show_batch(paths, None));
}

/// Opens this process as a detached pinned preview with the exact rectangle and
/// theme of the window it replaces. It has no keyboard hook or tray icon, so
/// space on an Explorer icon opens a separate preview instead of touching this
/// window; closing this window exits its process.
pub fn show_detached(
    path: PathBuf,
    rect: RECT,
    topmost: bool,
    theme_override: Theme,
    parent: isize,
) {
    let _ = theme::apply(theme_override);
    with_state_mut(|state| state.detached_rect = Some(rect));
    // `begin` only pre-positions the hidden window for detached previews; the
    // window stays hidden until the first real render arrives, then appears at
    // the exact inherited rectangle over the resident window.
    show_paths(vec![path]);
    with_state_mut(|state| {
        state.detached = true;
        state.detach_parent = parent;
        state.theme_override = Some(theme_override);
        state.pinned = true;
        state.topmost = topmost;
        if !state.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(state.hwnd), None, false);
            }
        }
    });
}

/// True when the preview still represents exactly the shell selection `paths`.
fn selection_matches(state: &State, paths: &[PathBuf]) -> bool {
    if state.batch != paths {
        return false;
    }
    let Some(current) = state.selected_path.as_ref() else {
        return false;
    };
    if paths.len() > 1 {
        state.batch.get(state.batch_index) == Some(current)
    } else {
        state.batch_index == 0 && state.batch.first() == Some(current)
    }
}

/// True while an Office preview handler is still being attached to the
/// container; Windows may briefly hand foreground to a helper frame then.
fn office_attaching(state: &State) -> bool {
    state.loading_since.is_some() && state.loading_text.starts_with("正在调用本机")
}

/// True when a window belongs to the Office preview process currently hosted
/// inside our content container. Excel / Word / PowerPoint preview servers run
/// out of process and may keep a helper frame as the foreground window even
/// after their child attaches; such windows must count as "still in preview".
struct OfficePidSearch {
    pid: u32,
    found: bool,
}

unsafe extern "system" fn office_pid_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = &mut *(lparam.0 as *mut OfficePidSearch);
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid != 0 && pid == search.pid {
        search.found = true;
        return BOOL(0);
    }
    BOOL(1)
}

/// True when `window` is `main`, a child of it, or reached through its
/// parent/owner chain. WebView2 and Office host windows can live in another
/// process and hang off our window through an owned top-level window, which
/// plain `GetAncestor(GA_ROOT)` does not always resolve back to `main`.
fn window_belongs_to(mut window: HWND, main: HWND) -> bool {
    if window.0.is_null() || main.0.is_null() {
        return false;
    }
    for _ in 0..32 {
        if window == main {
            return true;
        }
        if unsafe { IsChild(main, window).as_bool() } {
            return true;
        }
        let parent = unsafe { windows::Win32::UI::WindowsAndMessaging::GetParent(window) }
            .unwrap_or_default();
        if !parent.0.is_null() && parent != window {
            window = parent;
            continue;
        }
        let owner = unsafe { GetWindow(window, GW_OWNER) }.unwrap_or_default();
        if !owner.0.is_null() && owner != window {
            window = owner;
            continue;
        }
        break;
    }
    false
}

fn foreground_is_our_preview() -> bool {
    let main = HWND(MAIN_WINDOW.load(Ordering::SeqCst) as *mut c_void);
    if main.0.is_null() || !unsafe { IsWindowVisible(main).as_bool() } {
        return false;
    }
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.0.is_null() {
        return false;
    }
    if foreground == main || unsafe { IsChild(main, foreground).as_bool() } {
        return true;
    }
    // Embedded Office owns top-level windows of its own process while active.
    with_state(|state| state.office_host.is_some()).unwrap_or(false)
        && foreground_is_hosted_office(foreground)
}

fn foreground_is_hosted_office(foreground: HWND) -> bool {
    if foreground.0.is_null() {
        return true;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(foreground, Some(&mut pid));
    }
    if pid == 0 {
        return false;
    }
    let container = container();
    if container.0.is_null() {
        return false;
    }
    let mut search = OfficePidSearch { pid, found: false };
    unsafe {
        let _ = EnumChildWindows(
            Some(container),
            Some(office_pid_proc),
            LPARAM(&mut search as *mut _ as isize),
        );
    }
    search.found
}

/// Runs on the selection timer while a preview is visible. The preview never
/// takes focus from Explorer: Explorer handles the arrow keys itself, this poll
/// notices the new selected item, and the preview swaps to it in place. When
/// the user moves to an unrelated app the preview closes like QuickLook, unless
/// it was pinned or made topmost.
fn selection_tick() {
    let Some((hwnd_raw, source, office_loading, office_hosted)) = with_state(|state| {
        if state.hwnd.0.is_null() || !unsafe { IsWindowVisible(state.hwnd).as_bool() } {
            return None;
        }
        Some((
            state.hwnd.0 as isize,
            state.source,
            office_attaching(state),
            state.office_host.is_some(),
        ))
    })
    .flatten() else {
        return;
    };
    let hwnd = HWND(hwnd_raw as *mut c_void);
    let foreground = unsafe { GetForegroundWindow() };
    let ours = foreground == hwnd || unsafe { IsChild(hwnd, foreground).as_bool() };

    if ours {
        // Clicked into the preview to scroll/copy. Keep it open and leave any
        // manual multi-selection index alone; following resumes if focus goes
        // back to the file manager.
        with_state_mut(|state| {
            state.activated_at = Some(Instant::now());
            state.foreign_foreground = None;
        });
        return;
    }

    let file_manager = crate::hook::is_explorer_window(foreground)
        || crate::selection::is_file_manager_window(foreground);
    if !file_manager {
        if office_loading || (office_hosted && foreground_is_hosted_office(foreground)) {
            with_state_mut(|state| state.foreign_foreground = None);
            return;
        }
        let now = Instant::now();
        let stable = with_state_mut(|state| match state.foreign_foreground {
            Some((last, since)) if last == foreground.0 as isize => {
                now.duration_since(since) >= Duration::from_millis(300)
            }
            _ => {
                state.foreign_foreground = Some((foreground.0 as isize, now));
                false
            }
        })
        .unwrap_or(false);
        if !stable {
            return;
        }
        let pinned = crate::config::keep_open()
            || with_state(|state| state.pinned || state.topmost).unwrap_or(false);
        if !pinned {
            hide();
        }
        return;
    }

    with_state_mut(|state| state.foreign_foreground = None);
    if source != Some(foreground.0 as isize) {
        // Another Explorer window became active; adopt its selection.
        with_state_mut(|state| state.source = Some(foreground.0 as isize));
    }

    // Once pinned (固定) or topmost (置顶), this preview is independent from
    // the file manager: selecting other icons in Explorer must not replace
    // what is on screen.
    if crate::config::keep_open()
        || with_state(|state| state.pinned || state.topmost).unwrap_or(false)
    {
        return;
    }

    if !crate::config::arrow_nav() || !crate::hook::is_explorer_window(foreground) {
        return;
    }

    // A double-click in Explorer must not start re-rendering the newly
    // selected file between its two clicks: that steals/loses activation and
    // the file never opens. Defer following briefly after a real mouse click;
    // keyboard navigation has no such delay.
    let mouse = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 };
    if mouse & 0x8001 != 0 {
        with_state_mut(|state| state.last_mouse_click = Some(Instant::now()));
    }
    if with_state(|state| {
        state
            .last_mouse_click
            .is_some_and(|at| at.elapsed() < Duration::from_millis(450))
    })
    .unwrap_or(false)
    {
        return;
    }

    let paths = crate::selection::selected_paths_direct_quiet(foreground);
    if paths.is_empty() || with_state(|state| selection_matches(state, &paths)).unwrap_or(false) {
        return;
    }

    let multi = paths.len() > 1;
    with_state_mut(|state| {
        state.source = Some(foreground.0 as isize);
        // Keep the current file if it is still part of a changed multi-select;
        // otherwise start from the first selected item.
        let index = if multi {
            paths
                .iter()
                .position(|path| state.selected_path.as_ref() == Some(path))
                .unwrap_or(0)
        } else {
            0
        };
        let target = paths[index].clone();
        state.batch = paths;
        state.batch_index = index;
        state.clear_history();
        state.begin(target);
    });
    // A single selection stays in Explorer so the arrows move the icon there;
    // a multi-selection hands the keyboard to the preview so ←/→ walk the
    // selected files instead.
    if multi {
        activate_preview(hwnd);
    }
}

/// Brings the preview to the foreground even when the process is not currently
/// allowed to change focus, by briefly attaching to the foreground thread.
fn activate_preview(hwnd: HWND) {
    unsafe {
        if hwnd.0.is_null() || GetForegroundWindow() == hwnd {
            return;
        }
        let foreground = GetForegroundWindow();
        let current = GetCurrentThreadId();
        let other = if foreground.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(foreground, None)
        };
        let attached =
            other != 0 && other != current && AttachThreadInput(current, other, true).as_bool();
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        if attached {
            let _ = AttachThreadInput(current, other, false);
        }
    }
}

/// Resolves a chain of `.lnk` shortcuts to the existing file or folder they
/// point at. Falls back to the last path when a shortcut is broken or loops.
fn resolve_shortcuts(path: PathBuf) -> PathBuf {
    let mut current = path;
    let mut seen = Vec::new();
    while current
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
    {
        if seen.contains(&current) {
            break;
        }
        let Some(target) = crate::shell::resolve_shortcut(&current) else {
            break;
        };
        if target == current || !target.exists() {
            break;
        }
        seen.push(current);
        current = target;
    }
    current
}

impl State {
    fn show_batch(&mut self, paths: Vec<PathBuf>, source: Option<isize>) {
        let Some(first) = paths.first().cloned() else {
            self.close_preview();
            return;
        };

        // Each newly opened preview starts from the user's settings again:
        // one-off theme, pin and topmost choices belong to the previous
        // preview session.
        self.reset_theme_override();
        self.pinned = false;
        self.awaiting_detach = false;
        self.set_topmost(false);
        self.clear_history();
        self.source = source;
        self.pending_source = None;
        self.batch = paths;
        self.batch_index = 0;
        let multi = self.batch.len() > 1;
        if source.is_some() {
            self.start_selection_timer();
        } else {
            self.stop_selection_timer();
        }
        self.begin(first);
        if multi {
            activate_preview(self.hwnd);
        }
    }

    fn start_selection_timer(&self) {
        if self.hwnd.0.is_null() {
            return;
        }
        unsafe {
            let _ = SetTimer(Some(self.hwnd), SELECTION_TIMER_ID, SELECTION_POLL_MS, None);
        }
    }

    fn stop_selection_timer(&self) {
        if self.hwnd.0.is_null() {
            return;
        }
        unsafe {
            let _ = KillTimer(Some(self.hwnd), SELECTION_TIMER_ID);
        }
    }

    /// Says which of the selection is on screen, when there is more than one.
    fn apply_batch_suffix(&mut self) {
        if self.batch.len() > 1 {
            self.meta = format!(
                "{} · {}/{}",
                self.meta,
                self.batch_index + 1,
                self.batch.len()
            );
        }
    }

    /// Starts a new generation: everything older is stale from this moment on.
    fn bump_generation(&mut self) -> u64 {
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::SeqCst);
        CURRENT_GENERATION.store(generation, Ordering::SeqCst);
        self.generation = generation;
        generation
    }

    fn begin(&mut self, path: PathBuf) {
        // Capture the folder thumbnails while `path`/`content` still describe
        // the old folder; after this point `path` already points at the new item.
        self.save_folder_thumbs();
        let selected_path = path;
        let path = resolve_shortcuts(selected_path.clone());
        // A file switch on an already visible preview keeps the old picture on
        // screen until the new render arrives: dropping to a loading frame and
        // resizing twice is what made the window blink and jump.
        let was_visible = !self.hwnd.0.is_null() && unsafe { IsWindowVisible(self.hwnd).as_bool() };

        self.bump_generation();
        if !was_visible {
            // Whatever plugin window was on screen belongs to the preview we
            // are leaving; tell the plugin to tear it down.
            let _ = self.drop_child();
        }
        self.reset_find();

        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());

        // The window appears before the work starts: a preview that takes two
        // seconds to decode should still feel like it answered the key press.
        self.title = name;
        self.meta = describe(&path);
        self.apply_batch_suffix();
        self.loading_text = loading_message(&path);
        self.header_hover = None;
        self.hide_header_tooltip();
        self.header_actions.clear();
        self.loading_since = Some(Instant::now());
        self.selected_path = Some(selected_path);
        self.office_image_count = if is_workbook_path(&path) {
            crate::gallery::count_images(&path)
        } else {
            0
        };
        self.path = Some(path.clone());

        if was_visible {
            // Leaving a folder: do not leave the old grid (and a highlighted
            // cell) under the new title while the target loads. Blank the card
            // in place, keeping the window rect, until `apply_pending` swaps in
            // the real content.
            if matches!(self.content, Content::Folder { .. }) {
                // Keep the current rect but show the loading text instead of a
                // blank card; slow formats such as Word would otherwise look
                // empty for several seconds after leaving a folder preview.
                self.content = Content::Message(self.loading_text.clone());
                self.rows.clear();
                self.hover = None;
                self.folder_press = None;
                self.scroll = 0;
            }
            // Old content, text layout and pan/zoom stay untouched until
            // `apply_pending` swaps in the new result in one repaint.
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        } else {
            self.content = Content::Loading;
            self.image_detail = None;
            self.text = None;
            self.rich = None;
            self.rows.clear();
            self.hover = None;
            self.folder_thumbs.clear();
            self.scroll = 0;
            self.zoom = None;
            self.pan = (0, 0);
            self.dragging = None;
            self.right_press = None;
            self.image_selection = None;
            self.selection = None;
            self.pdf = None;
            self.pdf_doc = None;
            self.pdf_scroll_drag = None;
            self.pdf_source = None;
            self.pdf_text = None;
            self.pdf_content = None;
            self.pdf_marquee = None;
            self.archive_parts.clear();
            self.present();
        }
        unsafe {
            let _ = SetTimer(
                Some(self.hwnd),
                LOADING_TIMER_ID,
                LOADING_NOTICE_DELAY.as_millis() as u32,
                None,
            );
        }

        let generation = self.generation;
        // HWND is not `Send`; the raw value is, and the worker only posts to it.
        let window = self.hwnd.0 as isize;

        // The container has to be at its final size before the plugin runs so
        // the child window it creates is born with the right dimensions.
        let (predicted_w, predicted_h) = if is_audio_file(Some(&path)) {
            audio_window_size(self.dpi())
        } else {
            fit_size(&Content::Child, self.dpi(), None)
        };
        let area = content_area(
            &RECT {
                left: 0,
                top: 0,
                right: predicted_w,
                bottom: predicted_h,
            },
            self.dpi(),
        );
        let content_w = (area.right - area.left).max(0);
        let content_h = (area.bottom - area.top).max(0);
        let parent = container().0 as isize;
        if parent != 0 {
            unsafe {
                let _ = SetWindowPos(
                    container(),
                    None,
                    area.left,
                    area.top,
                    content_w,
                    content_h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }

        std::thread::spawn(move || {
            if !is_current(generation) {
                return;
            }
            if let Some((rendered, from_plugin)) =
                render_file(&path, parent, content_w, content_h, generation)
            {
                deliver(generation, window, rendered, from_plugin);
            }
        });
    }

    fn apply_pending(&mut self) {
        let pending = PENDING
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();

        let Some((generation, rendered, from_plugin)) = pending else {
            return;
        };
        // A newer space press or arrow move has already superseded this result.
        if generation != self.generation {
            release_result(rendered);
            return;
        }

        let style = if from_plugin {
            TextStyle::Preformatted
        } else if is_markdown(self.path.as_deref()) {
            TextStyle::Markdown
        } else if let Some(language) = self.path.as_deref().and_then(highlight::language_for) {
            TextStyle::Code(language)
        } else {
            TextStyle::Prose
        };

        // Turning pages of the same PDF keeps the find bar, its matches, and
        // the query; any other result starts with a closed bar.
        let same_pdf = match &rendered {
            Rendered::Pdf { source, .. } => self.pdf_source.as_deref() == Some(source.as_path()),
            _ => false,
        };
        self.text = None;
        self.rich = None;
        self.rows.clear();
        self.hover = None;
        self.folder_thumbs.clear();
        self.folder_press = None;
        self.scroll = 0;
        self.zoom = None;
        self.pan = (0, 0);
        self.dragging = None;
        self.right_press = None;
        self.image_selection = None;
        self.selection = None;
        self.pdf = None;
        self.pdf_doc = None;
        self.pdf_scroll_drag = None;
        self.pdf_source = None;
        self.pdf_text = None;
        self.pdf_content = None;
        self.pdf_marquee = None;
        self.archive_parts.clear();
        self.image_detail = None;
        let _ = self.drop_child();
        if !same_pdf {
            self.reset_find();
        }

        self.content = match rendered {
            Rendered::Image {
                mut bgra,
                width,
                height,
                detail,
            } => {
                self.image_detail = detail;
                let transparent = prepare_transparency(&mut bgra);
                let alpha_bitmap = if transparent {
                    unsafe { create_alpha_bitmap(self.hwnd, &bgra, width, height) }
                } else {
                    None
                };
                // The DIB owns the premultiplied pixels once it is created, so
                // the CPU copy is no longer needed.
                if alpha_bitmap.is_some() {
                    bgra.clear();
                    bgra.shrink_to_fit();
                }
                Content::Image {
                    bgra,
                    alpha_bitmap,
                    transparent,
                    width,
                    height,
                }
            }
            Rendered::Pdf {
                bgra,
                width,
                height,
                page,
                pages,
                source,
                text,
                images,
                sizes,
            } => {
                self.pdf = Some((page, pages));
                self.pdf_source = Some(source.clone());
                self.pdf_text = Some(text.clone());
                let mut slots: Vec<PdfPageSlot> = sizes
                    .iter()
                    .map(|&(width, height)| PdfPageSlot {
                        width,
                        height,
                        ..Default::default()
                    })
                    .collect();
                if slots.len() < pages {
                    slots.resize_with(pages, PdfPageSlot::default);
                }
                if let Some(slot) = slots.get_mut(page) {
                    slot.width = width;
                    slot.height = height;
                    slot.data = Some(PdfPageRaster {
                        bgra,
                        width,
                        height,
                        text,
                        images,
                        scaled: None,
                    });
                }
                self.pdf_doc = Some(PdfDoc {
                    source,
                    slots,
                    active: page,
                });
                Content::Pdf
            }
            Rendered::Text(body) => Content::Text { body, style },
            Rendered::Hwnd { hwnd } => {
                self.child = Some(hwnd);
                Content::Child
            }
            Rendered::OfficeHost { host } => {
                self.office_host = Some(host);
                Content::Child
            }
            Rendered::Folder {
                entries,
                total,
                folders,
                files,
                bytes,
                stats_complete,
            } => {
                self.folder_thumbs = vec![None; entries.len()];
                if let Some(folder) = self.path.clone() {
                    // Reuse thumbnails decoded the last time this folder was
                    // shown so returning from a file does not flash placeholders.
                    if let Some(mut cached) = self.folder_thumb_cache.remove(&folder) {
                        for (index, entry) in entries.iter().enumerate() {
                            if let Some(thumb) = cached.remove(&entry.name) {
                                self.folder_thumbs[index] = Some(thumb);
                            }
                        }
                    }
                    let requests: Vec<(usize, String, bool)> = entries
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| {
                            self.folder_thumbs.get(*index).is_none_or(Option::is_none)
                        })
                        .take(FOLDER_THUMB_MAX)
                        .map(|(index, entry)| (index, entry.name.clone(), entry.is_dir))
                        .collect();
                    if !requests.is_empty() {
                        spawn_folder_thumbnail_worker(
                            folder,
                            self.generation,
                            self.hwnd.0 as isize,
                            requests,
                        );
                    }
                }
                Content::Folder {
                    entries,
                    total,
                    folders,
                    files,
                    bytes,
                    stats_complete,
                }
            }
            Rendered::Archive {
                entries,
                total,
                bytes,
            } => Content::Archive {
                entries,
                total,
                bytes,
            },
            Rendered::PluginPackage(summary) => Content::PluginPackage {
                summary,
                status: None,
            },
            Rendered::Message(message) => Content::Message(message),
        };
        self.loading_since = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), LOADING_TIMER_ID);
        }
        if self.pdf.is_some() {
            self.ensure_pdf_pages();
        }

        // A folder only knows its item count once it has been read.
        if let Some(path) = self.path.clone() {
            self.meta = describe(&path);
            self.apply_batch_suffix();
        }

        // An image says how it is being shown: fit, or a zoom percentage.
        if matches!(self.content, Content::Image { .. } | Content::Pdf) {
            self.meta = self.image_meta();
            if self.batch.len() > 1 {
                self.apply_batch_suffix();
            }
        }

        self.present();
    }

    /// Tells the plugin that owned the child window on screen to tear it
    /// down, and hides the container it lived in.
    fn drop_child(&mut self) -> Option<std::sync::mpsc::Receiver<()>> {
        hide_office_shield();
        let office = self.office_host.take().and_then(crate::office_host::close);
        if let Some(hwnd) = self.child.take() {
            crate::host::release_window(hwnd);
        }
        hide_container();
        office
    }

    /// Toggles the preview between its normal centred size and a borderless
    /// cover of the current monitor. The saved rectangle is restored on exit,
    /// including when the preview is dismissed while still full-screen.
    fn toggle_fullscreen(&mut self) {
        if self.hwnd.0.is_null() {
            return;
        }
        let entering = self.fullscreen_rect.is_none();
        let (x, y, width, height) = if let Some(saved) = self.fullscreen_rect.take() {
            (
                saved.left,
                saved.top,
                saved.right - saved.left,
                saved.bottom - saved.top,
            )
        } else {
            let mut saved = RECT::default();
            unsafe {
                let _ = GetWindowRect(self.hwnd, &mut saved);
            }
            self.fullscreen_rect = Some(saved);
            let bounds = monitor_bounds();
            (
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
            )
        };
        let preference = if entering {
            DWMWCP_DONOTROUND
        } else {
            DWMWCP_ROUND
        };
        unsafe {
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &preference as *const _ as *const c_void,
                size_of::<i32>() as u32,
            );
            let _ = SetWindowPos(
                self.hwnd,
                None,
                x,
                y,
                width.max(1),
                height.max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        layout_container(self.hwnd);
        // Called from inside `with_state_mut` closures (keyboard/close paths),
        // so only schedule a paint; a synchronous WM_PAINT here would re-enter
        // the state lock and draw a blank background.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn leave_fullscreen(&mut self) {
        if self.fullscreen_rect.is_some() {
            self.toggle_fullscreen();
        }
    }

    /// Installs the `.peekrs` package currently on screen after the user
    /// confirms with Enter or the install button. Runs on the UI thread; the
    /// package is small and unpacking takes a fraction of a second.
    fn install_package(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let already = matches!(
            &self.content,
            Content::PluginPackage { summary, .. } if summary.installed
        );
        if already {
            return;
        }
        let outcome = crate::plugin_package::install(&path);
        let mut popup: Option<String> = None;
        let (summary, result) = match outcome {
            Ok((summary, dll)) => {
                crate::plugin_updates::cancel_pending_uninstall(&summary.manifest.id);
                let directory = dll
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| crate::plugin_package::package_dir(&summary.manifest.id));
                let loaded = load_installed_plugin(&directory);
                let name = summary.manifest.name.clone();
                let extensions = summary.extensions_text();
                let message = match loaded {
                    Ok(0) => {
                        popup = Some(format!(
                            "插件「{name}」已安装成功。\n\n请重启 peekrs 使插件生效。"
                        ));
                        format!(
                            "已安装到 {}。文件已就位，重启 peekrs 后生效。",
                            directory.display()
                        )
                    }
                    Ok(_) => {
                        popup = Some(format!(
                            "插件「{name}」已安装成功，并已立即加载生效。\n\n现在按空格即可预览：{extensions}"
                        ));
                        format!("已安装并立即生效：{extensions}。现在按空格即可预览对应文件。")
                    }
                    Err(error) => format!(
                        "文件已安装到 {}，但本次运行未能加载：{error}。重启 peekrs 后再试。",
                        directory.display()
                    ),
                };
                (summary, Ok(message))
            }
            Err(error) => {
                let summary = match &self.content {
                    Content::PluginPackage { summary, .. } => summary.clone(),
                    _ => return,
                };
                (summary, Err(error))
            }
        };
        crate::log::write(&format!(
            "插件包安装 {path:?}：{}",
            match &result {
                Ok(message) => message.clone(),
                Err(error) => format!("失败：{error}"),
            }
        ));
        self.content = Content::PluginPackage {
            summary,
            status: Some(result),
        };
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
        if let Some(text) = popup {
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            unsafe {
                MessageBoxW(
                    Some(self.hwnd),
                    PCWSTR(wide.as_ptr()),
                    w!("peekrs"),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
        }
    }

    /// Opens the file (or folder) on screen with whatever Windows uses for it.
    /// A preview with nothing behind it is left alone.
    fn open_default(&mut self) {
        if matches!(
            &self.content,
            Content::PluginPackage { summary, .. } if !summary.installed
        ) {
            self.install_package();
            return;
        }
        let Some(path) = self.path.clone() else {
            crate::log::write("点击打开：当前没有可打开的文件路径");
            return;
        };
        if !path.exists() {
            crate::log::write(&format!("点击打开：路径已不存在：{}", path.display()));
            return;
        }
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let result = unsafe {
            ShellExecuteW(
                Some(self.hwnd),
                w!("open"),
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if result.0 as isize > 32 {
            self.close_preview();
        } else {
            crate::log::write(&format!(
                "无法用默认程序打开：{}（ShellExecute 返回 {}）",
                path.display(),
                result.0 as isize
            ));
        }
    }

    fn header_action_at(&self, x: i32, y: i32) -> Option<HeaderAction> {
        self.header_actions.iter().rev().find_map(|(action, rect)| {
            (x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom)
                .then_some(*action)
        })
    }

    fn run_header_action(&mut self, action: HeaderAction) {
        match action {
            HeaderAction::Back => self.go_back(),
            HeaderAction::Open => self.open_default(),
            HeaderAction::ThemeToggle => self.toggle_theme(),
            HeaderAction::Pin => self.toggle_pin(),
            HeaderAction::TopMost => self.toggle_topmost(),
        }
    }

    /// The floating title card can be dragged to move the borderless window.
    fn header_drag_at(&self, x: i32, y: i32) -> bool {
        if self.header_action_at(x, y).is_some() {
            return false;
        }
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96);
        x >= 0 && x < client.right && y >= 0 && y < header_height(dpi)
    }

    fn is_pinned(&self) -> bool {
        crate::config::keep_open() || self.pinned || self.topmost
    }

    /// Right-click on the title bar: copy path/name/folder or reveal the file.
    fn show_header_menu(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_PATH, w!("复制完整路径"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_NAME, w!("复制文件名"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_FOLDER, w!("复制所在文件夹路径"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                MENU_OPEN_LOCATION,
                w!("在资源管理器中显示"),
            );
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let _ = SetForegroundWindow(self.hwnd);
            let command = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
                cursor.x,
                cursor.y,
                Some(0),
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            self.apply_path_command(command.0 as usize, &path);
        }
    }

    fn apply_path_command(&self, command: usize, path: &Path) {
        match command {
            MENU_COPY_PATH => {
                copy_to_clipboard(self.hwnd, &path.display().to_string());
            }
            MENU_COPY_NAME => {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| self.title.clone());
                copy_to_clipboard(self.hwnd, &name);
            }
            MENU_COPY_FOLDER => {
                if let Some(parent) = path.parent() {
                    copy_to_clipboard(self.hwnd, &parent.display().to_string());
                }
            }
            MENU_OPEN_LOCATION => {
                let argument = format!("/select,\"{}\"", path.display());
                let wide: Vec<u16> = argument.encode_utf16().chain(std::iter::once(0)).collect();
                unsafe {
                    let _ = ShellExecuteW(
                        Some(self.hwnd),
                        w!("open"),
                        w!("explorer.exe"),
                        PCWSTR(wide.as_ptr()),
                        PCWSTR::null(),
                        SW_SHOWNORMAL,
                    );
                }
            }
            _ => {}
        }
    }

    /// Opens the lazy thumbnail gallery for pictures embedded in the workbook.
    fn open_office_gallery(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if !crate::gallery::open(self.hwnd, &path) {
            crate::log::write("内嵌图片：这个工作簿里没有可提取的图片");
        }
    }

    /// Right-click inside an Office preview: peekrs's own menu. Excel's native
    /// preview context menu is unreliable (and cannot be reliably detected as
    /// open), so the menu offers the useful subset directly and leaves Office's
    /// content untouched underneath.
    fn show_office_menu(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let has_images = self.office_image_count > 0;
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let _ = AppendMenuW(menu, MF_STRING, MENU_OFFICE_COPY, w!("复制\tCtrl+C"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_OFFICE_SELECT_ALL, w!("全选\tCtrl+A"));
            if has_images {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(menu, MF_STRING, MENU_OFFICE_IMAGES, w!("内嵌图片提取"));
            }
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_PATH, w!("复制完整路径"));
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                MENU_OPEN_LOCATION,
                w!("在资源管理器中显示"),
            );
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let _ = SetForegroundWindow(self.hwnd);
            let command = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
                cursor.x,
                cursor.y,
                Some(0),
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            match command.0 as usize {
                MENU_OFFICE_COPY => self.send_office_shortcut(VK_C),
                MENU_OFFICE_SELECT_ALL => self.send_office_shortcut(VK_A),
                MENU_OFFICE_IMAGES => {
                    let _ = PostMessageW(Some(self.hwnd), MSG_OFFICE_GALLERY, WPARAM(0), LPARAM(0));
                }
                MENU_COPY_PATH | MENU_OPEN_LOCATION => {
                    self.apply_path_command(command.0 as usize, &path)
                }
                _ => {}
            }
        }
    }

    /// Focuses the Office preview child that was right-clicked and sends a
    /// Ctrl+<key> chord to it, so Copy / Select All reach Excel even though
    /// peekrs owns the foreground window and the shield.
    fn send_office_shortcut(&self, key: VIRTUAL_KEY) {
        unsafe {
            let target = HWND(OFFICE_MENU_TARGET.load(Ordering::SeqCst) as *mut core::ffi::c_void);
            if target.0.is_null() || !IsWindow(Some(target)).as_bool() {
                crate::log::write("Office 右键：找不到预览子窗口，无法发送快捷键");
                return;
            }
            let _ = SetForegroundWindow(self.hwnd);
            let current = GetCurrentThreadId();
            let other = GetWindowThreadProcessId(target, None);
            let attached =
                other != 0 && other != current && AttachThreadInput(current, other, true).as_bool();
            let _ = SetFocus(Some(target));
            let key_input = |vk: VIRTUAL_KEY, up: bool| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: 0,
                        dwFlags: if up {
                            KEYEVENTF_KEYUP
                        } else {
                            KEYBD_EVENT_FLAGS(0)
                        },
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            let inputs = [
                key_input(VK_CONTROL, false),
                key_input(key, false),
                key_input(key, true),
                key_input(VK_CONTROL, true),
            ];
            let sent = SendInput(&inputs, size_of::<INPUT>() as i32);
            if attached {
                let _ = AttachThreadInput(current, other, false);
            }
            crate::log::write(&format!(
                "Office 右键：向预览子窗口发送 Ctrl+{}（SendInput={}）",
                if key == VK_C { "C" } else { "A" },
                sent
            ));
        }
    }

    /// Right-click inside the previewed content: copy the selected text or
    /// image, select all, or fall back to the path menu when the content has
    /// nothing selectable.
    fn show_content_menu(&mut self) {
        if matches!(self.content, Content::Folder { .. }) {
            self.show_header_menu();
            return;
        }
        let is_text = matches!(self.content, Content::Text { .. });
        let is_pdf = matches!(self.content, Content::Pdf);
        let is_image = matches!(self.content, Content::Image { .. });
        if !is_text && !is_pdf && !is_image {
            self.show_header_menu();
            return;
        }

        let pdf_selection = if is_pdf {
            self.pdf_content
                .as_ref()
                .filter(|selection| !selection.is_empty())
        } else {
            None
        };
        let has_text_selection = if is_pdf {
            pdf_selection.is_some()
        } else {
            self.selection
                .is_some_and(|selection| !selection.is_empty())
        };
        let has_pdf_page = is_pdf
            && self
                .pdf_doc
                .as_ref()
                .and_then(|doc| doc.slots.get(doc.active))
                .is_some_and(|slot| slot.data.is_some());
        let image_has_selection = is_image
            && self
                .image_selection
                .is_some_and(|selection| !selection.is_empty());
        let path = self.path.clone();

        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            if is_text || is_pdf {
                let flags = if has_text_selection {
                    MF_STRING
                } else {
                    MF_STRING | MF_GRAYED
                };
                let _ = AppendMenuW(menu, flags, MENU_COPY_CONTENT, w!("复制"));
                if let Some(selection) = pdf_selection {
                    if !selection.glyphs.is_empty() && !selection.images.is_empty() {
                        let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_PDF_TEXT, w!("仅复制文字"));
                        let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_IMAGE, w!("仅复制图片"));
                    }
                    if selection.marquee_rect.is_some() {
                        let _ = AppendMenuW(
                            menu,
                            MF_STRING,
                            MENU_COPY_PDF_REGION,
                            w!("复制选区为图片"),
                        );
                    }
                }
                let can_select = if is_pdf {
                    self.pdf_text
                        .as_ref()
                        .is_some_and(|text| !text.glyphs.is_empty())
                } else {
                    true
                };
                let flags = if can_select {
                    MF_STRING
                } else {
                    MF_STRING | MF_GRAYED
                };
                let _ = AppendMenuW(menu, flags, MENU_SELECT_ALL_CONTENT, w!("全选"));
            }
            if has_pdf_page {
                let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_PDF_PAGE, w!("复制当前页为图片"));
            }
            if is_image {
                let label = if image_has_selection {
                    w!("复制选区")
                } else {
                    w!("复制图片")
                };
                let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_IMAGE, label);
                let _ = AppendMenuW(menu, MF_STRING, MENU_SELECT_ALL_CONTENT, w!("全选"));
            }
            if path.is_some() {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(menu, MF_STRING, MENU_COPY_PATH, w!("复制完整路径"));
                let _ = AppendMenuW(
                    menu,
                    MF_STRING,
                    MENU_OPEN_LOCATION,
                    w!("在资源管理器中显示"),
                );
            }
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let _ = SetForegroundWindow(self.hwnd);
            let command = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
                cursor.x,
                cursor.y,
                Some(0),
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            match command.0 as usize {
                MENU_COPY_CONTENT => self.copy_selection(),
                MENU_SELECT_ALL_CONTENT => {
                    self.select_all();
                    let _ = InvalidateRect(Some(self.hwnd), None, false);
                }
                MENU_COPY_IMAGE => {
                    if is_pdf {
                        if let Some(selection) = self.pdf_content.clone() {
                            self.copy_pdf_selected_images(&selection);
                        }
                    } else {
                        self.copy_image_selection();
                    }
                }
                MENU_COPY_PDF_TEXT => {
                    if let Some(selection) = self.pdf_content.clone() {
                        self.copy_pdf_selected_text(&selection);
                    }
                }
                MENU_COPY_PDF_REGION => {
                    self.copy_pdf_region_as_image();
                }
                MENU_COPY_PDF_PAGE => self.copy_pdf_page_image(),
                other => {
                    if let Some(path) = path.as_deref() {
                        self.apply_path_command(other, path);
                    }
                }
            }
        }
    }

    fn header_tip_at(&self, x: i32, y: i32) -> Option<HeaderTip> {
        if self.header_action_at(x, y).is_some() {
            return None;
        }
        if point_in_rect(&self.header_title_rect, x, y) {
            Some(HeaderTip::Title)
        } else if !self.meta.is_empty() && point_in_rect(&self.header_meta_rect, x, y) {
            Some(HeaderTip::Meta)
        } else {
            None
        }
    }

    fn hide_header_tooltip(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TOOLTIP_TIMER_ID);
            }
        }
        if !self.header_tooltip.0.is_null() {
            unsafe {
                let _ = ShowWindow(self.header_tooltip, SW_HIDE);
            }
        }
        self.header_tip_shown = None;
        self.header_tip_region = None;
    }

    fn set_header_tip_region(&mut self, next: Option<HeaderTip>) {
        if self.header_tip_region == next {
            return;
        }
        self.hide_header_tooltip();
        self.header_tip_region = next;
        if next.is_some() && !self.hwnd.0.is_null() {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TOOLTIP_TIMER_ID, TOOLTIP_DELAY_MS, None);
            }
        }
    }

    fn show_header_tooltip(&mut self, region: HeaderTip) {
        let text = match region {
            HeaderTip::Title => self.title.clone(),
            HeaderTip::Meta => self.meta.clone(),
        };
        if text.is_empty() || self.header_tooltip.0.is_null() {
            return;
        }
        let display = wrap_tooltip_text(&text);
        TIP_TEXT.with(|slot| *slot.borrow_mut() = display.clone());
        unsafe {
            let dpi = GetDpiForWindow(self.hwnd).max(96);
            let pad_x = scale(10, dpi);
            let pad_y = scale(8, dpi);
            let max_text = scale(520, dpi);
            let device = GetDC(Some(self.header_tooltip));
            let font = TIP_FONT.with(|slot| slot.get());
            let old = SelectObject(device, HGDIOBJ(font.0));
            let mut units: Vec<u16> = display.encode_utf16().collect();
            let mut measured = RECT {
                left: 0,
                top: 0,
                right: max_text,
                bottom: 0,
            };
            DrawTextW(
                device,
                &mut units,
                &mut measured,
                DT_LEFT | DT_NOPREFIX | DT_WORDBREAK | DT_CALCRECT,
            );
            let _ = SelectObject(device, old);
            let _ = ReleaseDC(Some(self.header_tooltip), device);

            let width = (measured.right.max(1) + pad_x * 2).min(max_text + pad_x * 2);
            let height = (measured.bottom - measured.top).max(1) + pad_y * 2;

            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let (work_x, work_y, work_w, work_h) = work_area();
            let mut x = cursor.x + scale(14, dpi);
            let mut y = cursor.y + scale(22, dpi);
            if x + width > work_x + work_w {
                x = (work_x + work_w - width).max(work_x);
            }
            if y + height > work_y + work_h {
                y = (cursor.y - height - scale(12, dpi)).max(work_y);
            }
            x = x.clamp(work_x, (work_x + work_w - width).max(work_x));
            y = y.clamp(work_y, (work_y + work_h - height).max(work_y));

            let _ = SetWindowPos(
                self.header_tooltip,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let radius = scale(8, dpi);
            let clip = CreateRoundRectRgn(0, 0, width + 1, height + 1, radius * 2, radius * 2);
            if SetWindowRgn(self.header_tooltip, Some(clip), true) == 0 {
                let _ = DeleteObject(HGDIOBJ(clip.0));
            }
            let _ = ShowWindow(self.header_tooltip, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(Some(self.header_tooltip), None, false);
        }
        self.header_tip_shown = Some(region);
    }

    fn on_header_tooltip_timer(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TOOLTIP_TIMER_ID);
            }
        }
        let Some(region) = self.header_tip_region else {
            return;
        };
        if self.header_tip_shown == Some(region) {
            return;
        }
        self.show_header_tooltip(region);
    }

    /// Hands the background resident role (hook, tray, single-instance slot)
    /// to a fresh process and turns *this* visible window into the independent
    /// pinned preview. The window itself is never replaced, hidden or moved, so
    /// pinning has no handoff frame, border flash or freeze at all.
    fn promote_to_detached(&mut self, topmost: bool) -> bool {
        if self.detached || self.hwnd.0.is_null() {
            return false;
        }
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                crate::log::write(&format!("移交常驻角色失败（找不到程序路径）：{error}"));
                return false;
            }
        };
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut rect) }.is_err() {
            return false;
        }
        match std::process::Command::new(exe)
            .arg("--take-residency")
            .spawn()
        {
            Ok(child) => {
                // Keep the exact current rectangle so later content renders in
                // this pinned window never auto-fit or recenter it.
                self.detached_rect = Some(rect);
                self.detached = true;
                self.detached_activated = true;
                self.pinned = true;
                self.awaiting_detach = false;
                self.source = None;
                self.pending_source = None;
                self.stop_selection_timer();
                crate::hook::uninstall();
                crate::tray::remove(self.hwnd);
                crate::app::release_instance();
                crate::log::write(&format!(
                    "预览已转为独立固定窗口（原窗口原地保留），新常驻进程 pid={} 置顶={topmost}",
                    child.id()
                ));
                true
            }
            Err(error) => {
                crate::log::write(&format!("移交常驻角色失败：{error}"));
                false
            }
        }
    }

    fn toggle_pin(&mut self) {
        if self.pinned || self.topmost {
            if !self.hwnd.0.is_null() {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_MINIMIZE);
                }
            }
            crate::log::write("预览窗最小化");
            return;
        }
        // Pinning detaches this same window in place: no second window is
        // created, so there is nothing to flash during the transition.
        if !self.detached && self.promote_to_detached(false) {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
            return;
        }
        self.pinned = true;
        crate::log::write("预览窗固定：开（仅本次预览）");
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn toggle_theme(&mut self) {
        let target = if theme::is_dark() {
            Theme::Light
        } else {
            Theme::Dark
        };
        self.theme_override = Some(target);
        let _ = theme::apply(target);
        crate::log::write(&format!("预览窗临时外观：{}", target.as_str()));
        if self.hwnd.0.is_null() {
            return;
        }
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn reset_theme_override(&mut self) {
        if self.theme_override.take().is_some() {
            let _ = theme::apply(crate::config::current().theme);
        }
    }

    fn set_topmost(&mut self, on: bool) {
        self.topmost = on;
        if !self.hwnd.0.is_null() {
            unsafe {
                let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(after),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    fn toggle_topmost(&mut self) {
        let next = !self.topmost;
        if next && !self.detached && self.promote_to_detached(true) {
            self.set_topmost(true);
            crate::log::write("预览窗置顶：开（原地转为独立固定窗口）");
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
            return;
        }
        self.set_topmost(next);
        // 置顶的窗口一定固定：失焦不自动关闭。
        if next {
            self.pinned = true;
        }
        crate::log::write(&format!("预览窗置顶：{}", if next { "开" } else { "关" }));
    }

    fn copy_current_path(&mut self) {
        let Some(path) = self.path.as_deref() else {
            return;
        };
        copy_to_clipboard(self.hwnd, &path.display().to_string());
    }

    fn close_preview(&mut self) {
        self.leave_fullscreen();
        self.reset_theme_override();
        self.pinned = false;
        self.awaiting_detach = false;
        self.set_topmost(false);
        self.hide_header_tooltip();
        self.maximized_rect = None;
        self.maximize_restored = false;
        self.maximized_by_setting = false;
        self.last_header_click = None;
        self.clear_history();
        if !self.hwnd.0.is_null() {
            unsafe {
                if GetCapture() == self.hwnd {
                    let _ = ReleaseCapture();
                }
                // If the user interacted with the preview, our window (or the
                // hosted Office child) took the foreground. Hand it back to
                // the file manager before hiding, otherwise Explorer's first
                // click on a desktop/Explorer icon may only activate it and
                // the following double-click gets eaten.
                let foreground = GetForegroundWindow();
                let ours = foreground == self.hwnd
                    || IsChild(self.hwnd, foreground).as_bool()
                    || (self.office_host.is_some() && foreground_is_hosted_office(foreground));
                if ours {
                    if let Some(source) = self.source {
                        let source = HWND(source as *mut c_void);
                        if IsWindow(Some(source)).as_bool() {
                            let _ = SetForegroundWindow(source);
                        }
                    }
                }
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        let office_cleanup = self.drop_child();
        self.reset_find();

        // Bitmaps and wrapped text are the only things here worth real memory;
        // drop them instead of keeping the last preview alive until the next
        // key press.
        self.content = Content::Empty;
        self.loading_since = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), LOADING_TIMER_ID);
        }
        self.text = None;
        self.rich = None;
        self.folder_thumbs.clear();
        self.folder_press = None;
        self.rows.clear();
        self.hover = None;
        self.header_actions.clear();
        self.header_hover = None;
        self.image_detail = None;
        self.stop_selection_timer();
        self.source = None;
        self.pending_source = None;
        self.loading_text = "正在生成预览…".to_string();
        PENDING_PDF_PAGES
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
        self.batch.clear();
        self.batch_index = 0;
        self.archive_parts.clear();
        self.zoom = None;
        self.pan = (0, 0);
        self.dragging = None;
        self.right_press = None;
        self.image_selection = None;
        self.selection = None;
        self.pdf = None;
        self.pdf_doc = None;
        self.pdf_scroll_drag = None;
        self.pdf_source = None;
        self.pdf_text = None;
        self.pdf_content = None;
        self.pdf_marquee = None;
        self.last_click = None;
        self.scroll = 0;
        self.path = None;
        self.selected_path = None;
        self.bump_generation();
        self.activated_at = None;
        self.foreign_foreground = None;
        self.last_mouse_click = None;
        if self.detached {
            // Detached pinned previews have no tray or hook to return from:
            // closing the window ends the process. Give the Office host thread
            // a moment to run `Unload` while this thread keeps servicing sent
            // window messages, so WPS/Excel's preview server does not stay
            // alive holding the document after the window disappears.
            if let Some(done) = office_cleanup {
                wait_office_unload(done);
            }
            crate::word_pdf::shutdown();
            crate::office_host::shutdown();
            unsafe {
                PostQuitMessage(0);
            }
        }
    }

    fn clear_history(&mut self) {
        self.history_back.clear();
        self.history_forward.clear();
    }

    /// Saves the current folder's thumbnails before switching away so going
    /// back to the folder does not flash placeholders while they reload.
    fn save_folder_thumbs(&mut self) {
        let names: Vec<String> = match &self.content {
            Content::Folder { entries, .. } => {
                entries.iter().map(|entry| entry.name.clone()).collect()
            }
            _ => return,
        };
        let Some(path) = self.path.clone() else {
            return;
        };
        let mut map = HashMap::new();
        for (index, name) in names.into_iter().enumerate() {
            if let Some(slot) = self.folder_thumbs.get_mut(index) {
                if let Some(thumb) = slot.take() {
                    map.insert(name, thumb);
                }
            }
        }
        if !map.is_empty() {
            if self.folder_thumb_cache.len() >= 6 {
                self.folder_thumb_cache.clear();
            }
            self.folder_thumb_cache.insert(path, map);
        }
        self.folder_thumbs.clear();
    }

    /// Where the preview is pointed right now, for the back/forward stacks.
    fn current_location(&self) -> Option<HistoryEntry> {
        let path = self.path.clone()?;
        if matches!(self.content, Content::Archive { .. }) || !self.archive_parts.is_empty() {
            Some(HistoryEntry::Archive {
                path,
                parts: self.archive_parts.clone(),
            })
        } else {
            Some(HistoryEntry::Path(path))
        }
    }

    fn record_navigation(&mut self) {
        if let Some(previous) = self.current_location() {
            self.history_back.push(previous);
        }
        self.history_forward.clear();
    }

    fn navigate_to(&mut self, entry: HistoryEntry) {
        match entry {
            HistoryEntry::Path(path) => self.begin(path),
            HistoryEntry::Archive { path, parts } => self.show_archive_at(path, parts),
        }
    }

    fn go_back(&mut self) {
        let Some(previous) = self.history_back.pop() else {
            return;
        };
        if let Some(current) = self.current_location() {
            self.history_forward.push(current);
        }
        self.navigate_to(previous);
    }

    fn go_forward(&mut self) {
        let Some(next) = self.history_forward.pop() else {
            return;
        };
        if let Some(current) = self.current_location() {
            self.history_back.push(current);
        }
        self.navigate_to(next);
    }

    /// Descends into `name` inside the current folder, remembering the way back.
    fn enter(&mut self, name: &str) {
        let Some(current) = self.path.clone() else {
            return;
        };
        let target = current.join(name);
        if !target.is_dir() {
            return;
        }

        self.record_navigation();
        self.begin(target);
    }

    /// Opens a row of the folder card: a directory is walked into, a file is
    /// previewed in place - and either way the previous view stays on the
    /// back/forward history.
    fn open(&mut self, name: &str) {
        let Some(current) = self.path.clone() else {
            return;
        };
        let target = current.join(name);
        if target.is_dir() {
            self.enter(name);
            return;
        }
        if !target.is_file() {
            return;
        }

        self.record_navigation();
        self.begin(target);
    }

    /// Shows the listing of `parts` inside the ZIP archive at `zip`, replacing
    /// whatever was on screen.
    fn show_archive_at(&mut self, zip: PathBuf, parts: Vec<String>) {
        self.bump_generation();
        let _ = self.drop_child();
        self.reset_find();
        self.text = None;
        self.rich = None;
        self.rows.clear();
        self.hover = None;
        self.scroll = 0;
        self.zoom = None;
        self.pan = (0, 0);
        self.dragging = None;
        self.right_press = None;
        self.image_selection = None;
        self.selection = None;
        self.pdf = None;
        self.pdf_doc = None;
        self.pdf_scroll_drag = None;
        self.pdf_source = None;
        self.pdf_text = None;
        self.pdf_content = None;
        self.pdf_marquee = None;
        self.title = zip
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| zip.display().to_string());
        self.meta = describe(&zip);
        self.apply_batch_suffix();
        self.path = Some(zip.clone());
        self.archive_parts = parts.clone();

        self.content = match crate::archive::list(&zip, &parts) {
            Ok(listing) => Content::Archive {
                entries: listing.entries,
                total: listing.total,
                bytes: listing.bytes,
            },
            Err(message) => {
                crate::log::write(&format!("压缩包目录读取失败：{}：{message}", zip.display()));
                Content::Message(message)
            }
        };
        self.present();
    }

    /// Clicking a folder row of an archive listing.
    fn archive_enter(&mut self, name: &str) {
        let Some(zip) = self.path.clone() else {
            return;
        };
        let previous = self.archive_parts.clone();
        let mut next = previous;
        next.push(name.to_string());
        self.record_navigation();
        self.show_archive_at(zip, next);
    }

    /// Clicking a file row of an archive listing: unpack that single entry
    /// into the preview cache and preview it like any other file.
    fn archive_open(&mut self, name: &str) {
        let Some(zip) = self.path.clone() else {
            return;
        };
        let parts = self.archive_parts.clone();
        self.record_navigation();
        match crate::archive::extract(&zip, &parts, name) {
            Ok(extracted) => {
                self.begin(extracted);
            }
            Err(message) => {
                crate::log::write(&format!("压缩包条目解压失败：{name}：{message}"));
                self.bump_generation();
                let _ = self.drop_child();
                self.reset_find();
                // Drop the listing's click targets: the message card has none.
                self.rows.clear();
                self.hover = None;
                self.text = None;
                self.rich = None;
                self.content = Content::Message(message);
                self.present();
            }
        }
    }

    fn step(&mut self, delta: i32) {
        // Inside a multi-file selection the arrows walk that selection, not the
        // folder: the user picked these files on purpose.
        if self.batch.len() > 1 {
            let next = self.batch_index as i32 + delta;
            if next < 0 || next as usize >= self.batch.len() {
                return;
            }
            self.batch_index = next as usize;
            self.begin(self.batch[self.batch_index].clone());
            return;
        }

        let Some(current) = self.path.clone() else {
            return;
        };
        if let Some(next) = neighbour(&current, delta) {
            self.begin(next);
        }
    }

    /// Content area available to the current image or rendered PDF page.
    fn image_view_area(&self) -> RECT {
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let dpi = self.dpi();
        let full = content_area(&client, dpi);
        if self.find.is_some() && self.pdf.is_some() {
            let bar = find_bar_rect(&full, dpi);
            RECT {
                bottom: (bar.top - scale(6, dpi)).max(full.top),
                ..full
            }
        } else {
            full
        }
    }

    /// Keeps the pan offset inside the range where the image still covers the
    /// viewport (or zero when it fits), so dragging back responds immediately.
    fn clamp_image_pan(&mut self) {
        let Content::Image { width, height, .. } = &self.content else {
            return;
        };
        let (width, height) = (*width, *height);
        let area = self.image_view_area();
        let (fit_w, fit_h) = fit_into(
            width,
            height,
            area.right - area.left,
            area.bottom - area.top,
        );
        let (draw_w, draw_h) = match self.zoom {
            None => (fit_w, fit_h),
            Some(zoom) => (
                ((width as f32 * zoom) as i32).max(1),
                ((height as f32 * zoom) as i32).max(1),
            ),
        };
        let slack_x = ((draw_w - (area.right - area.left)).max(0)) / 2;
        let slack_y = ((draw_h - (area.bottom - area.top)).max(0)) / 2;
        self.pan.0 = self.pan.0.clamp(-slack_x, slack_x);
        self.pan.1 = self.pan.1.clamp(-slack_y, slack_y);
    }

    /// Maps a client point to source-image pixels. `inside` is false when the
    /// point is on the letterbox around the picture rather than on it.
    fn image_point(&self, x: i32, y: i32) -> Option<((i32, i32), bool)> {
        let Content::Image { width, height, .. } = &self.content else {
            return None;
        };
        let (width, height) = (*width, *height);
        let area = self.image_view_area();
        let (fx, fy, draw_w, draw_h) = image_frame(&area, width, height, self.zoom, self.pan);
        if draw_w <= 0 || draw_h <= 0 {
            return None;
        }
        let inside = x >= fx && x < fx + draw_w && y >= fy && y < fy + draw_h;
        let px = ((x - fx) as f32 / draw_w as f32 * width as f32).round() as i32;
        let py = ((y - fy) as f32 / draw_h as f32 * height as f32).round() as i32;
        Some(((px.clamp(0, width), py.clamp(0, height)), inside))
    }

    fn begin_image_selection(&mut self, x: i32, y: i32) -> bool {
        let Some((point, inside)) = self.image_point(x, y) else {
            return false;
        };
        if !inside {
            self.image_selection = None;
            return false;
        }
        self.image_selection = Some(ImageSelection {
            anchor: point,
            focus: point,
            dragging: true,
        });
        true
    }

    fn update_image_selection(&mut self, x: i32, y: i32) {
        let Some((point, _)) = self.image_point(x, y) else {
            return;
        };
        if let Some(selection) = self.image_selection.as_mut() {
            selection.focus = point;
        }
    }

    fn finish_image_selection(&mut self) {
        let Some(selection) = self.image_selection.as_mut() else {
            return;
        };
        selection.dragging = false;
        let Content::Image { width, height, .. } = &self.content else {
            return;
        };
        let (width, height) = (*width, *height);
        let too_small = selection
            .pixel_rect(width, height)
            .map(|(x0, y0, x1, y1)| (x1 - x0) < 3 || (y1 - y0) < 3)
            .unwrap_or(true);
        if too_small {
            // A plain click selects the whole picture so Ctrl+C copies it.
            *selection = ImageSelection {
                anchor: (0, 0),
                focus: (width, height),
                dragging: false,
            };
        }
    }

    fn select_all_image(&mut self) {
        let Content::Image { width, height, .. } = &self.content else {
            return;
        };
        self.image_selection = Some(ImageSelection {
            anchor: (0, 0),
            focus: (*width, *height),
            dragging: false,
        });
    }

    fn copy_image_selection(&mut self) {
        if self.pdf.is_some() {
            self.copy_pdf_content_selection();
            return;
        }
        let Content::Image {
            bgra,
            width,
            height,
            transparent,
            ..
        } = &self.content
        else {
            return;
        };
        let (width, height, transparent) = (*width, *height, *transparent);
        let crop = self
            .image_selection
            .and_then(|selection| selection.pixel_rect(width, height));
        copy_image_to_clipboard(self.hwnd, bgra, width, height, transparent, crop);
        crate::log::write("已复制图片");
    }

    fn copy_pdf_page_image(&mut self) {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return;
        };
        let Some(page) = doc.slots.get(doc.active) else {
            return;
        };
        let Some(data) = page.data.as_ref() else {
            return;
        };
        copy_image_to_clipboard(self.hwnd, &data.bgra, data.width, data.height, false, None);
        crate::log::write("已复制 PDF 当前页图片");
    }

    fn copy_pdf_crop(&mut self, page: usize, rect: (i32, i32, i32, i32)) -> bool {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return false;
        };
        let Some(data) = doc.slots.get(page).and_then(|slot| slot.data.as_ref()) else {
            return false;
        };
        let x0 = rect.0.clamp(0, data.width);
        let y0 = rect.1.clamp(0, data.height);
        let x1 = rect.2.clamp(0, data.width);
        let y1 = rect.3.clamp(0, data.height);
        if x1 <= x0 || y1 <= y0 {
            return false;
        }
        copy_image_to_clipboard(
            self.hwnd,
            &data.bgra,
            data.width,
            data.height,
            false,
            Some((x0, y0, x1, y1)),
        );
        crate::log::write(&format!("已复制 PDF 选区图片（{}×{}）", x1 - x0, y1 - y0));
        true
    }

    fn copy_pdf_embedded_image(&mut self, page: usize, index: usize) -> bool {
        let Some(source) = self.pdf_source.clone() else {
            return false;
        };
        let object_index = self
            .pdf_doc
            .as_ref()
            .and_then(|doc| doc.slots.get(page))
            .and_then(|slot| slot.data.as_ref())
            .and_then(|data| data.images.get(index))
            .map(|image| image.object_index);
        let Some(object_index) = object_index else {
            return false;
        };
        match crate::pdf::extract_image(&source, page, object_index) {
            Ok(Some(image)) => {
                copy_image_to_clipboard(
                    self.hwnd,
                    &image.bgra,
                    image.width,
                    image.height,
                    image.transparent,
                    None,
                );
                crate::log::write(&format!(
                    "已复制 PDF 内嵌图片（{}×{}）",
                    image.width, image.height
                ));
                true
            }
            Ok(None) => {
                crate::log::write("提取 PDF 内嵌图片失败：对象不可用");
                false
            }
            Err(message) => {
                crate::log::write(&format!("提取 PDF 内嵌图片失败：{message}"));
                false
            }
        }
    }

    fn pdf_selection_bbox(&self, selection: &PdfContentSelection) -> Option<(i32, i32, i32, i32)> {
        let doc = self.pdf_doc.as_ref()?;
        let data = doc.slots.get(selection.page)?.data.as_ref()?;
        let mut bounds: Option<[f32; 4]> = None;
        let mut add = |rect: [f32; 4]| {
            bounds = Some(match bounds {
                Some(b) => [
                    b[0].min(rect[0]),
                    b[1].min(rect[1]),
                    b[2].max(rect[2]),
                    b[3].max(rect[3]),
                ],
                None => rect,
            });
        };
        if let Some(text) = self.pdf_text.as_ref() {
            for &index in &selection.glyphs {
                if let Some(rect) = text.glyphs.get(index).and_then(|glyph| glyph.rect) {
                    add(rect);
                }
            }
        }
        for &index in &selection.images {
            if let Some(image) = data.images.get(index) {
                add(image.rect);
            }
        }
        let b = bounds?;
        let x0 = (b[0].floor() as i32).clamp(0, data.width);
        let y0 = (b[1].floor() as i32).clamp(0, data.height);
        let x1 = (b[2].ceil() as i32).clamp(0, data.width);
        let y1 = (b[3].ceil() as i32).clamp(0, data.height);
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
    }

    fn pdf_selected_text(&self, selection: &PdfContentSelection) -> Option<String> {
        let text = self.pdf_text.as_ref()?;
        let mut indices = selection.glyphs.clone();
        indices.sort_unstable();
        indices.dedup();
        let mut out = String::new();
        let mut previous: Option<[f32; 4]> = None;
        for index in indices {
            let Some(glyph) = text.glyphs.get(index) else {
                continue;
            };
            if let Some(rect) = glyph.rect {
                if let Some(prev) = previous {
                    let height = (rect[3] - rect[1]).max(prev[3] - prev[1]).max(1.0);
                    if rect[1] - prev[1] > height * 0.5 {
                        if !out.ends_with('\n') {
                            out.push('\n');
                        }
                    } else if rect[0] - prev[2] > height * 0.35
                        && !out.ends_with(' ')
                        && !out.ends_with('\n')
                    {
                        out.push(' ');
                    }
                }
                out.push(glyph.ch);
                previous = Some(rect);
            } else if glyph.ch == '\n' || glyph.ch == '\r' {
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                previous = None;
            } else if glyph.ch.is_whitespace() {
                if !out.ends_with(' ') && !out.ends_with('\n') {
                    out.push(' ');
                }
            } else {
                out.push(glyph.ch);
            }
        }
        Some(out)
    }

    fn copy_pdf_selected_text(&mut self, selection: &PdfContentSelection) -> bool {
        let Some(text) = self.pdf_selected_text(selection) else {
            return false;
        };
        if text.is_empty() {
            return false;
        }
        copy_to_clipboard(self.hwnd, &text);
        crate::log::write(&format!(
            "已复制 PDF 选中文字（{} 字符）",
            text.chars().count()
        ));
        true
    }

    fn copy_pdf_selected_images(&mut self, selection: &PdfContentSelection) -> bool {
        if selection.images.len() == 1 {
            return self.copy_pdf_embedded_image(selection.page, selection.images[0]);
        }
        let Some(rect) = selection
            .marquee_rect
            .or_else(|| self.pdf_selection_bbox(selection))
        else {
            return false;
        };
        self.copy_pdf_crop(selection.page, rect)
    }

    fn copy_pdf_region_as_image(&mut self) -> bool {
        let Some(selection) = self.pdf_content.clone() else {
            return false;
        };
        let Some(rect) = selection
            .marquee_rect
            .or_else(|| self.pdf_selection_bbox(&selection))
        else {
            return false;
        };
        self.copy_pdf_crop(selection.page, rect)
    }

    fn copy_pdf_content_selection(&mut self) {
        let Some(selection) = self.pdf_content.clone() else {
            return;
        };
        if selection.is_empty() {
            return;
        }
        if selection.glyphs.is_empty() {
            self.copy_pdf_selected_images(&selection);
            return;
        }
        if selection.images.is_empty() {
            self.copy_pdf_selected_text(&selection);
            return;
        }
        // Mixed text and images: copy what the marquee framed as one picture.
        let Some(rect) = selection
            .marquee_rect
            .or_else(|| self.pdf_selection_bbox(&selection))
        else {
            return;
        };
        self.copy_pdf_crop(selection.page, rect);
    }

    fn focus_pdf_page_at(&mut self, x: i32, y: i32) {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return;
        };
        let area = self.image_view_area();
        let scale = self.pdf_scale_for(area);
        let mut hit = None;
        for index in 0..doc.slots.len() {
            let (fx, fy, fw, fh) = self.pdf_page_frame_in(index, area, scale);
            if x >= fx && x < fx + fw && y >= fy && y < fy + fh {
                hit = Some(index);
                break;
            }
        }
        let Some(index) = hit else { return };
        if doc.active == index {
            return;
        }
        let total = doc.slots.len();
        if let Some(doc) = self.pdf_doc.as_mut() {
            doc.active = index;
        }
        self.pdf = Some((index, total));
        self.pdf_content = None;
        self.pdf_marquee = None;
        self.pdf_text = self
            .pdf_doc
            .as_ref()
            .and_then(|doc| doc.slots.get(index))
            .and_then(|slot| slot.data.as_ref())
            .map(|data| data.text.clone());
        self.meta = self.image_meta();
        self.ensure_pdf_pages();
    }

    /// Wheel zoom: starting from whatever is on screen, each notch is a quarter
    /// step, clamped so the image cannot be shrunk into a dot or blown up past
    /// the cap chosen in the settings (8x by default). When the cursor is over
    /// the content, the image point under it stays under it after zooming.
    fn zoom_by(&mut self, notches: i32, cursor: Option<(i32, i32)>) {
        let Content::Image { width, height, .. } = &self.content else {
            return;
        };
        let (width, height) = (*width, *height);
        if notches == 0 {
            return;
        }

        let ceiling = crate::config::max_zoom() as f32 / 100.0;
        let current = match self.zoom {
            Some(zoom) => zoom,
            None => self.fit_scale(),
        };
        let next = (current * (1.0 + 0.25 * notches as f32)).clamp(0.05, ceiling.max(0.05));

        let area = self.image_view_area();
        if let Some((cx, cy)) = cursor {
            if cx >= area.left && cx < area.right && cy >= area.top && cy < area.bottom {
                let (frame_x, frame_y, draw_w, draw_h) =
                    image_frame(&area, width, height, self.zoom, self.pan);
                if draw_w > 0 && draw_h > 0 {
                    let anchor_x = (cx - frame_x) as f32 / draw_w as f32;
                    let anchor_y = (cy - frame_y) as f32 / draw_h as f32;
                    let new_w = ((width as f32 * next) as i32).max(1) as f32;
                    let new_h = ((height as f32 * next) as i32).max(1) as f32;
                    let centered_x =
                        area.left as f32 + ((area.right - area.left) as f32 - new_w) / 2.0;
                    let centered_y =
                        area.top as f32 + ((area.bottom - area.top) as f32 - new_h) / 2.0;
                    let desired_x = cx as f32 - anchor_x * new_w;
                    let desired_y = cy as f32 - anchor_y * new_h;
                    self.pan = (
                        (desired_x - centered_x).round() as i32,
                        (desired_y - centered_y).round() as i32,
                    );
                }
            }
        }

        self.zoom = Some(next);
        self.clamp_image_pan();
        self.meta = self.image_meta();
    }

    fn pdf_scale_for(&self, area: RECT) -> f32 {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return 1.0;
        };
        if let Some(zoom) = self.zoom {
            return zoom.max(0.05);
        }
        let pad = scale(16, self.dpi());
        let viewport_w = (area.right - area.left - 2 * pad).max(1) as f32;
        let max_w = doc.slots.iter().map(|slot| slot.width).max().unwrap_or(1) as f32;
        (viewport_w / max_w.max(1.0)).clamp(0.05, 4.0)
    }

    fn pdf_scale(&self) -> f32 {
        let area = self.image_view_area();
        self.pdf_scale_for(area)
    }

    fn pdf_page_frame_in(&self, index: usize, area: RECT, zoom: f32) -> (i32, i32, i32, i32) {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return (0, 0, 0, 0);
        };
        let gap = scale(14, self.dpi());
        let mut y = area.top + gap - self.scroll;
        for slot in doc.slots.iter().take(index) {
            y += (slot.height as f32 * zoom).round() as i32 + gap;
        }
        let slot = doc.slots.get(index);
        let width = (slot.map(|slot| slot.width).unwrap_or(1) as f32 * zoom)
            .round()
            .max(1.0) as i32;
        let height = (slot.map(|slot| slot.height).unwrap_or(1) as f32 * zoom)
            .round()
            .max(1.0) as i32;
        let x = area.left + ((area.right - area.left) - width) / 2 + self.pan.0;
        (x, y, width, height)
    }

    fn pdf_page_frame(&self, index: usize) -> Option<(i32, i32, i32, i32)> {
        self.pdf_doc.as_ref()?;
        let area = self.image_view_area();
        let scale = self.pdf_scale_for(area);
        Some(self.pdf_page_frame_in(index, area, scale))
    }

    fn pdf_total_height_in(&self, area: RECT, zoom: f32) -> i32 {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return 0;
        };
        let gap = scale(14, self.dpi());
        let mut total = gap;
        for slot in &doc.slots {
            total += (slot.height as f32 * zoom).round().max(1.0) as i32 + gap;
        }
        total.max(area.bottom - area.top)
    }

    fn pdf_max_scroll(&self) -> i32 {
        if self.pdf_doc.is_none() {
            return 0;
        }
        let area = self.image_view_area();
        let scale = self.pdf_scale_for(area);
        (self.pdf_total_height_in(area, scale) - (area.bottom - area.top)).max(0)
    }

    fn clamp_pdf_view(&mut self) {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return;
        };
        let area = self.image_view_area();
        let scale = self.pdf_scale_for(area);
        let max_w = doc
            .slots
            .iter()
            .map(|slot| (slot.width as f32 * scale).round() as i32)
            .max()
            .unwrap_or(0);
        let slack_x = ((max_w - (area.right - area.left)).max(0)) / 2;
        self.pan.0 = self.pan.0.clamp(-slack_x, slack_x);
        let max_scroll = self.pdf_max_scroll();
        self.scroll = self.scroll.clamp(0, max_scroll);
    }

    /// Updates which page is considered current from the visible overlap and
    /// exposes its text layer for selection/copy.
    fn sync_pdf_active(&mut self) {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return;
        };
        let area = self.image_view_area();
        let scale = self.pdf_scale_for(area);
        let mut best = doc.active.min(doc.slots.len().saturating_sub(1));
        let mut best_overlap = -1i32;
        for index in 0..doc.slots.len() {
            let (_, y, _, h) = self.pdf_page_frame_in(index, area, scale);
            let overlap = (y + h).min(area.bottom) - y.max(area.top);
            if overlap > best_overlap {
                best_overlap = overlap;
                best = index;
            }
        }
        let total = doc.slots.len();
        let changed = doc.active != best;
        if let Some(doc) = self.pdf_doc.as_mut() {
            doc.active = best;
        }
        self.pdf = Some((best, total));
        if changed {
            self.pdf_content = None;
            self.pdf_marquee = None;
        }
        if changed || self.pdf_text.is_none() {
            self.pdf_text = self
                .pdf_doc
                .as_ref()
                .and_then(|doc| doc.slots.get(best))
                .and_then(|slot| slot.data.as_ref())
                .map(|data| data.text.clone());
            self.meta = self.image_meta();
        }
    }

    /// Requests nearby pages that have not been rendered yet and drops pages far
    /// away from the viewport so a long PDF stays within a few pages of memory.
    fn ensure_pdf_pages(&mut self) {
        self.clamp_pdf_view();
        self.sync_pdf_active();
        let Some(doc) = self.pdf_doc.as_mut() else {
            return;
        };
        let active = doc.active;
        let total = doc.slots.len();
        for (index, slot) in doc.slots.iter_mut().enumerate() {
            if index.abs_diff(active) > 2 && slot.data.is_some() {
                slot.data = None;
                slot.requested = false;
            }
        }
        let source = doc.source.clone();
        let first = active.saturating_sub(1);
        let last = (active + 1).min(total.saturating_sub(1));
        let mut wanted = Vec::new();
        for index in first..=last {
            let Some(slot) = doc.slots.get(index) else {
                continue;
            };
            if slot.data.is_none() && !slot.failed {
                wanted.push(index);
            }
        }
        // A page the user wheeled past is no longer wanted; clear its pending
        // flag so returning to it asks for it again. Its old queue entry (if
        // still waiting) is either skipped or reused via the dedupe check.
        for (index, slot) in doc.slots.iter_mut().enumerate() {
            if slot.requested && slot.data.is_none() && !wanted.contains(&index) {
                slot.requested = false;
            }
        }
        let mut requests = Vec::new();
        for &index in &wanted {
            if let Some(slot) = doc.slots.get_mut(index) {
                if !slot.requested {
                    slot.requested = true;
                    requests.push(index);
                }
            }
        }
        let generation = self.generation;
        let window = self.hwnd.0 as isize;
        {
            let (lock, _) = pdf_render_queue();
            let mut queue = lock.lock().unwrap_or_else(|error| error.into_inner());
            queue.wanted.insert((window, generation), wanted);
        }
        // Active page last: the queue pops from the back, so it renders first.
        requests.sort_by_key(|&index| std::cmp::Reverse(index.abs_diff(active)));
        for index in requests {
            queue_pdf_render(window, generation, source.clone(), index);
        }
    }
    fn on_folder_thumbs_ready(&mut self) {
        let pending: Vec<(u64, usize, FolderThumb)> = PENDING_FOLDER_THUMBS
            .lock()
            .ok()
            .map(|mut list| list.drain(..).collect())
            .unwrap_or_default();
        let generation = self.generation;
        let count = match &self.content {
            Content::Folder { entries, .. } => entries.len(),
            _ => 0,
        };
        let mut changed = false;
        for (thumb_generation, index, thumb) in pending {
            if thumb_generation != generation || index >= count {
                continue;
            }
            if let Some(slot) = self.folder_thumbs.get_mut(index) {
                if slot.is_none() {
                    *slot = Some(thumb);
                    changed = true;
                }
            }
        }
        if changed && !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    fn on_pdf_pages_ready(&mut self) {
        let pending: Vec<(u64, usize, PdfPageRaster)> = PENDING_PDF_PAGES
            .lock()
            .ok()
            .map(|mut list| list.drain(..).collect())
            .unwrap_or_default();
        let generation = self.generation;
        let mut changed = false;
        for (page_generation, index, raster) in pending {
            if page_generation != generation {
                continue;
            }
            let Some(doc) = self.pdf_doc.as_mut() else {
                continue;
            };
            let Some(slot) = doc.slots.get_mut(index) else {
                continue;
            };
            slot.requested = false;
            slot.failed = false;
            slot.width = raster.width;
            slot.height = raster.height;
            slot.data = Some(raster);
            changed = true;
        }
        if changed {
            self.sync_pdf_active();
            self.ensure_pdf_pages();
            if !self.hwnd.0.is_null() {
                unsafe {
                    let _ = InvalidateRect(Some(self.hwnd), None, false);
                }
            }
        }
    }

    /// Scrolls the continuous PDF view to the top of `target` page.
    fn goto_pdf_page_to(&mut self, target: usize) {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return;
        };
        if target >= doc.slots.len() {
            return;
        }
        let area = self.image_view_area();
        let zoom = self.pdf_scale_for(area);
        let gap = scale(14, self.dpi());
        let mut y = gap;
        for slot in doc.slots.iter().take(target) {
            y += (slot.height as f32 * zoom).round() as i32 + gap;
        }
        self.scroll = y;
        self.clamp_pdf_view();
        self.sync_pdf_active();
        self.ensure_pdf_pages();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    fn scroll_pdf_by(&mut self, pixels: i32) {
        self.scroll = self.scroll.saturating_add(pixels);
        self.clamp_pdf_view();
        self.sync_pdf_active();
        self.ensure_pdf_pages();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Ctrl+wheel zoom for a PDF; the point under the cursor stays anchored.
    fn pdf_zoom_by(&mut self, notches: i32, cursor: Option<(i32, i32)>) {
        if self.pdf_doc.is_none() || notches == 0 {
            return;
        }
        let area = self.image_view_area();
        let old_scale = self.pdf_scale_for(area);
        let ceiling = (crate::config::max_zoom() as f32 / 100.0).max(0.05);
        let next = (old_scale * (1.0 + 0.25 * notches as f32)).clamp(0.05, ceiling);
        let (active, total) = self.pdf.unwrap_or((0, 0));
        let (index, cx, cy) = match cursor {
            Some((cx, cy))
                if cx >= area.left && cx < area.right && cy >= area.top && cy < area.bottom =>
            {
                let index = (0..total)
                    .find(|&index| {
                        let (_, y, _, h) = self.pdf_page_frame_in(index, area, old_scale);
                        cy >= y && cy < y + h
                    })
                    .unwrap_or(active);
                (index, cx, cy)
            }
            _ => (
                active,
                area.left + (area.right - area.left) / 2,
                area.top + (area.bottom - area.top) / 2,
            ),
        };
        let (x, y, w, h) = self.pdf_page_frame_in(index, area, old_scale);
        let anchor_x = ((cx - x) as f32 / w.max(1) as f32).clamp(0.0, 1.0);
        let anchor_y = ((cy - y) as f32 / h.max(1) as f32).clamp(0.0, 1.0);
        self.zoom = Some(next);
        let (_, new_w, new_h) = {
            let Some(doc) = self.pdf_doc.as_ref() else {
                return;
            };
            let slot = &doc.slots[index];
            (
                index,
                (slot.width as f32 * next).round().max(1.0) as i32,
                (slot.height as f32 * next).round().max(1.0) as i32,
            )
        };
        let gap = scale(14, self.dpi());
        let mut above = gap;
        if let Some(doc) = self.pdf_doc.as_ref() {
            for slot in doc.slots.iter().take(index) {
                above += (slot.height as f32 * next).round().max(1.0) as i32 + gap;
            }
        }
        let desired_top = cy as f32 - anchor_y * new_h as f32;
        self.scroll = (area.top as f32 + above as f32 - desired_top).round() as i32;
        let centered_x = area.left as f32 + ((area.right - area.left) as f32 - new_w as f32) / 2.0;
        let desired_left = cx as f32 - anchor_x * new_w as f32;
        self.pan.0 = (desired_left - centered_x).round() as i32;
        self.clamp_pdf_view();
        self.sync_pdf_active();
        self.ensure_pdf_pages();
        self.meta = self.image_meta();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// `1` shows the picture at 100%, `0` fits it to the window again.
    fn set_zoom(&mut self, fit: bool) {
        if self.pdf_doc.is_some() {
            self.zoom = if fit { None } else { Some(1.0) };
            self.pan = (0, 0);
            self.scroll = 0;
            self.clamp_pdf_view();
            self.sync_pdf_active();
            self.ensure_pdf_pages();
            self.meta = self.image_meta();
            return;
        }
        if !matches!(self.content, Content::Image { .. }) {
            return;
        }
        self.zoom = if fit { None } else { Some(1.0) };
        self.pan = (0, 0);
        self.meta = self.image_meta();
    }

    /// Scale that makes the image exactly fill the content area.
    fn fit_scale(&self) -> f32 {
        let Content::Image { width, height, .. } = &self.content else {
            return self.pdf_scale();
        };
        let area = self.image_view_area();
        let (fit_w, fit_h) = fit_into(
            *width,
            *height,
            area.right - area.left,
            area.bottom - area.top,
        );
        let sx = fit_w as f32 / (*width).max(1) as f32;
        let sy = fit_h as f32 / (*height).max(1) as f32;
        sx.min(sy)
    }

    fn image_meta(&self) -> String {
        let mut base = self
            .path
            .as_deref()
            .map(describe)
            .unwrap_or_else(|| "图片".to_string());
        if let Some((page, pages)) = self.pdf {
            base = format!("{base} · 第 {}/{} 页", page + 1, pages);
        } else if let Content::Image { width, height, .. } = &self.content {
            base = format!("{base} · {width} × {height}");
            if let Some(detail) = &self.image_detail {
                base = format!("{base} · {detail}");
            }
        }
        match self.zoom {
            None if self.pdf_doc.is_some() => format!("{base} · 适应宽度"),
            None => format!("{base} · 适应窗口"),
            Some(zoom) => format!("{base} · {}%", (zoom * 100.0).round() as i32),
        }
    }

    /// Overlay vertical scrollbar for plain text and Markdown previews. It
    /// uses the same geometry and colours as the PDF bars so every scrollable
    /// preview has a visible, draggable thumb inside the card.
    fn text_scrollbar(&self) -> Option<PdfScrollBar> {
        if !matches!(self.content, Content::Text { .. }) {
            return None;
        }
        let dpi = self.dpi();
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let full_area = content_area(&client, dpi);
        let area = if self.find.is_some() {
            RECT {
                bottom: (find_bar_rect(&full_area, dpi).top - scale(6, dpi)).max(full_area.top),
                ..full_area
            }
        } else {
            full_area
        };
        let pad = scale(TEXT_PADDING, dpi);
        let viewport = ((area.bottom - area.top) - pad * 2).max(1);
        let total = if let Some(layout) = self.rich.as_ref() {
            layout.total
        } else {
            let layout = self.text.as_ref()?;
            layout.lines.len() as i32 * layout.line_height
        };
        text_overlay_scrollbar(area, dpi, viewport, total, self.scroll)
    }

    fn drag_text_scrollbar_to(&mut self, y: i32) {
        let Some(drag) = self.pdf_scroll_drag.as_ref() else {
            return;
        };
        let grab = drag.grab;
        let Some(bar) = self.text_scrollbar() else {
            return;
        };
        let thumb_size = bar.thumb.bottom - bar.thumb.top;
        let travel = ((bar.track.bottom - bar.track.top) - thumb_size).max(0);
        let offset = (y - grab - bar.track.top).clamp(0, travel);
        let ratio = if travel <= 0 {
            0.0
        } else {
            offset as f32 / travel as f32
        };
        self.scroll = (ratio * bar.range as f32).round() as i32;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Overlay scrollbars shown only when the PDF actually overflows: a
    /// vertical bar for long documents / zoomed pages, a horizontal bar when
    /// zoomed wider than the viewport.
    fn pdf_scroll_bars(&self, area: RECT) -> Vec<PdfScrollBar> {
        let Some(doc) = self.pdf_doc.as_ref() else {
            return Vec::new();
        };
        let dpi = self.dpi();
        let thickness = scale(8, dpi).max(6);
        let margin = scale(4, dpi);
        let zoom = self.pdf_scale_for(area);
        let viewport_w = (area.right - area.left).max(1);
        let max_w = doc
            .slots
            .iter()
            .map(|slot| (slot.width as f32 * zoom).round() as i32)
            .max()
            .unwrap_or(0);
        let max_scroll = self.pdf_max_scroll();
        let vertical = max_scroll > 0;
        let horizontal = max_w > viewport_w;
        let mut bars = Vec::new();
        if vertical {
            let track_bottom =
                area.bottom - margin - if horizontal { thickness + margin } else { 0 };
            let track = RECT {
                left: area.right - margin - thickness,
                top: area.top + margin,
                right: area.right - margin,
                bottom: track_bottom.max(area.top + margin + 1),
            };
            let track_h = (track.bottom - track.top).max(1);
            let total = track_h + max_scroll;
            let thumb_h = ((track_h as f32 * track_h as f32 / total as f32).round() as i32)
                .max(scale(30, dpi))
                .min(track_h);
            let travel = (track_h - thumb_h).max(0);
            let top = track.top
                + ((self.scroll as f32 / max_scroll.max(1) as f32) * travel as f32).round() as i32;
            bars.push(PdfScrollBar {
                track,
                thumb: RECT {
                    left: track.left,
                    top,
                    right: track.right,
                    bottom: top + thumb_h,
                },
                vertical: true,
                range: max_scroll,
            });
        }
        if horizontal {
            let track_right = area.right - margin - if vertical { thickness + margin } else { 0 };
            let track = RECT {
                left: area.left + margin,
                top: area.bottom - margin - thickness,
                right: track_right.max(area.left + margin + 1),
                bottom: area.bottom - margin,
            };
            let track_w = (track.right - track.left).max(1);
            let thumb_w = ((track_w as f32 * viewport_w as f32 / max_w as f32).round() as i32)
                .max(scale(30, dpi))
                .min(track_w);
            let travel = (track_w - thumb_w).max(0);
            let slack = ((max_w - viewport_w).max(0) + 1) / 2;
            // Scrollbars read left-to-right: the leftmost thumb is the left
            // edge of the page, which is a positive pan offset because pan.x
            // shifts the centred page rightwards.
            let ratio = if slack <= 0 {
                0.5
            } else {
                ((slack - self.pan.0) as f32 / (2 * slack) as f32).clamp(0.0, 1.0)
            };
            let left = track.left + (ratio * travel as f32).round() as i32;
            bars.push(PdfScrollBar {
                track,
                thumb: RECT {
                    left,
                    top: track.top,
                    right: left + thumb_w,
                    bottom: track.bottom,
                },
                vertical: false,
                range: slack,
            });
        }
        bars
    }

    fn pdf_scrollbar_at(&self, x: i32, y: i32) -> Option<(PdfScrollAxis, bool, i32)> {
        let area = self.image_view_area();
        for bar in self.pdf_scroll_bars(area) {
            if x >= bar.track.left
                && x < bar.track.right
                && y >= bar.track.top
                && y < bar.track.bottom
            {
                let (pos, thumb_start, thumb_end) = if bar.vertical {
                    (y, bar.thumb.top, bar.thumb.bottom)
                } else {
                    (x, bar.thumb.left, bar.thumb.right)
                };
                let on_thumb = pos >= thumb_start && pos < thumb_end;
                let grab = if on_thumb {
                    pos - thumb_start
                } else {
                    ((thumb_end - thumb_start) / 2).max(1)
                };
                let axis = if bar.vertical {
                    PdfScrollAxis::Vertical
                } else {
                    PdfScrollAxis::Horizontal
                };
                return Some((axis, on_thumb, grab));
            }
        }
        None
    }

    fn folder_grid_geometry(&self) -> Option<FolderGridGeometry> {
        let count = match &self.content {
            Content::Folder { entries, .. } => entries.len(),
            _ => return None,
        };
        let dpi = self.dpi();
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let area = list_inner_area(&content_area(&client, dpi), dpi);
        Some(folder_grid_geometry(&area, dpi, count, self.scroll))
    }

    fn drag_folder_scrollbar_to(&mut self, _x: i32, y: i32) {
        let Some(drag) = self.pdf_scroll_drag.as_ref() else {
            return;
        };
        let grab = drag.grab;
        let Some(geometry) = self.folder_grid_geometry() else {
            return;
        };
        let Some(bar) = geometry.scrollbar else {
            return;
        };
        let thumb_size = bar.thumb.bottom - bar.thumb.top;
        let travel = ((bar.track.bottom - bar.track.top) - thumb_size).max(0);
        let offset = (y - grab - bar.track.top).clamp(0, travel);
        let ratio = if travel <= 0 {
            0.0
        } else {
            offset as f32 / travel as f32
        };
        self.scroll = (ratio * geometry.max_scroll as f32).round() as i32;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Starts dragging a PDF scrollbar if the click landed on one. Returns true
    /// when the click was consumed.
    fn begin_pdf_scrollbar_drag(&mut self, x: i32, y: i32) -> bool {
        if matches!(self.content, Content::Text { .. }) {
            let Some(bar) = self.text_scrollbar() else {
                return false;
            };
            if x < bar.track.left
                || x >= bar.track.right
                || y < bar.track.top
                || y >= bar.track.bottom
            {
                return false;
            }
            let on_thumb = y >= bar.thumb.top && y < bar.thumb.bottom;
            let grab = if on_thumb {
                y - bar.thumb.top
            } else {
                ((bar.thumb.bottom - bar.thumb.top) / 2).max(1)
            };
            self.pdf_scroll_drag = Some(PdfScrollDrag {
                axis: PdfScrollAxis::Vertical,
                grab,
            });
            unsafe {
                let _ = SetCapture(self.hwnd);
            }
            if !on_thumb {
                self.drag_text_scrollbar_to(y);
            }
            return true;
        }
        if matches!(self.content, Content::Folder { .. }) {
            let Some(geometry) = self.folder_grid_geometry() else {
                return false;
            };
            let Some(bar) = geometry.scrollbar else {
                return false;
            };
            if x < bar.track.left
                || x >= bar.track.right
                || y < bar.track.top
                || y >= bar.track.bottom
            {
                return false;
            }
            let on_thumb = y >= bar.thumb.top && y < bar.thumb.bottom;
            let grab = if on_thumb {
                y - bar.thumb.top
            } else {
                ((bar.thumb.bottom - bar.thumb.top) / 2).max(1)
            };
            self.pdf_scroll_drag = Some(PdfScrollDrag {
                axis: PdfScrollAxis::Vertical,
                grab,
            });
            unsafe {
                let _ = SetCapture(self.hwnd);
            }
            if !on_thumb {
                self.drag_folder_scrollbar_to(x, y);
            }
            return true;
        }
        let Some((axis, on_thumb, grab)) = self.pdf_scrollbar_at(x, y) else {
            return false;
        };
        self.pdf_scroll_drag = Some(PdfScrollDrag { axis, grab });
        unsafe {
            let _ = SetCapture(self.hwnd);
        }
        if !on_thumb {
            self.drag_pdf_scrollbar_to(x, y);
        }
        true
    }

    fn drag_pdf_scrollbar_to(&mut self, x: i32, y: i32) {
        if matches!(self.content, Content::Text { .. }) {
            self.drag_text_scrollbar_to(y);
            return;
        }
        if matches!(self.content, Content::Folder { .. }) {
            self.drag_folder_scrollbar_to(x, y);
            return;
        }
        let Some(drag) = self.pdf_scroll_drag.as_ref() else {
            return;
        };
        let axis = drag.axis;
        let grab = drag.grab;
        let area = self.image_view_area();
        let Some(bar) = self
            .pdf_scroll_bars(area)
            .into_iter()
            .find(|bar| bar.vertical == (axis == PdfScrollAxis::Vertical))
        else {
            return;
        };
        let vertical = bar.vertical;
        let (pos, track_start, track_end, thumb_size) = if vertical {
            (
                y,
                bar.track.top,
                bar.track.bottom,
                bar.thumb.bottom - bar.thumb.top,
            )
        } else {
            (
                x,
                bar.track.left,
                bar.track.right,
                bar.thumb.right - bar.thumb.left,
            )
        };
        let travel = ((track_end - track_start) - thumb_size).max(0);
        let offset = (pos - grab - track_start).clamp(0, travel);
        let ratio = if travel <= 0 {
            0.0
        } else {
            offset as f32 / travel as f32
        };
        if vertical {
            self.scroll = (ratio * bar.range as f32).round() as i32;
        } else {
            self.pan.0 = (bar.range as f32 - ratio * (2 * bar.range) as f32).round() as i32;
        }
        self.clamp_pdf_view();
        self.sync_pdf_active();
        self.ensure_pdf_pages();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Resamples one page to its on-screen size once and caches the result.
    /// Scrolling then blits a 1:1 bitmap instead of asking GDI to halftone a
    /// 2400px raster twice per frame; zoom changes or a window resize invalidate
    /// it by simply not matching the requested size.
    fn cache_scaled_pdf_page(&mut self, index: usize, draw_w: i32, draw_h: i32) {
        if draw_w <= 0 || draw_h <= 0 {
            return;
        }
        // Huge zoom levels would reserve a display-sized copy per page for
        // little benefit; those keep using the straight GDI stretch path.
        if draw_w as i64 * draw_h as i64 > 4_000_000 {
            return;
        }
        let Some(slot) = self
            .pdf_doc
            .as_mut()
            .and_then(|doc| doc.slots.get_mut(index))
        else {
            return;
        };
        let Some(data) = slot.data.as_mut() else {
            return;
        };
        if data
            .scaled
            .as_ref()
            .is_some_and(|scaled| scaled.width == draw_w && scaled.height == draw_h)
        {
            return;
        }
        if data.bgra.is_empty() || data.width <= 0 || data.height <= 0 {
            return;
        }
        let bgra = crate::pdf::resize_bgra(&data.bgra, data.width, data.height, draw_w, draw_h);
        data.scaled = Some(PdfScaledRaster {
            width: draw_w,
            height: draw_h,
            bgra,
        });
    }

    /// Paints the visible slice of the continuous PDF page stack.
    fn paint_pdf(&mut self, device: HDC, area: &RECT, fonts: &Fonts, _dpi: u32) {
        let Some(zoom) = self.pdf_doc.as_ref().map(|_| self.pdf_scale_for(*area)) else {
            return;
        };
        let total = self
            .pdf_doc
            .as_ref()
            .map(|doc| doc.slots.len())
            .unwrap_or(0);
        let mut visible = Vec::new();
        for index in 0..total {
            let (x, y, w, h) = self.pdf_page_frame_in(index, *area, zoom);
            if y + h >= area.top && y <= area.bottom {
                visible.push((index, x, y, w, h));
            }
        }
        for &(index, _, _, w, h) in &visible {
            self.cache_scaled_pdf_page(index, w, h);
        }
        let Some(doc) = self.pdf_doc.as_ref() else {
            return;
        };
        let active = doc.active;
        let saved = unsafe { SaveDC(device) };
        unsafe {
            let _ = IntersectClipRect(device, area.left, area.top, area.right, area.bottom);
        }
        for &(index, x, y, w, h) in &visible {
            let page_rect = RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            unsafe {
                fill(device, &page_rect, COLORREF(0x00FF_FFFF));
            }
            let slot = &doc.slots[index];
            let width = slot.width.max(1);
            let height = slot.height.max(1);
            if let Some(data) = slot.data.as_ref() {
                if let Some(scaled) = data
                    .scaled
                    .as_ref()
                    .filter(|scaled| scaled.width == w && scaled.height == h)
                {
                    unsafe {
                        draw_raster_rect(
                            device,
                            x,
                            y,
                            w,
                            h,
                            &scaled.bgra,
                            scaled.width,
                            scaled.height,
                        );
                    }
                } else {
                    unsafe {
                        draw_raster_rect(device, x, y, w, h, &data.bgra, data.width, data.height);
                    }
                }
            } else {
                let label = format!("正在渲染第 {} 页…", index + 1);
                unsafe {
                    draw_centered(device, &page_rect, &label, fonts, theme::current().dim_fg);
                }
            }
            // Hairline frame separates white pages from both themes.
            let frame_color = theme::current().rule;
            unsafe {
                for edge in [
                    RECT {
                        left: x - 1,
                        top: y - 1,
                        right: x + w + 1,
                        bottom: y,
                    },
                    RECT {
                        left: x - 1,
                        top: y + h,
                        right: x + w + 1,
                        bottom: y + h + 1,
                    },
                    RECT {
                        left: x - 1,
                        top: y,
                        right: x,
                        bottom: y + h,
                    },
                    RECT {
                        left: x + w,
                        top: y,
                        right: x + w + 1,
                        bottom: y + h,
                    },
                ] {
                    fill(device, &edge, frame_color);
                }
            }
            let mut highlights: Vec<([f32; 4], bool)> = Vec::new();
            if let Some(find) = self.find.as_ref() {
                for (match_index, hit) in find.pdf_matches.iter().enumerate() {
                    if hit.page == index {
                        let current = match_index == find.current;
                        for rect in &hit.rects {
                            highlights.push((*rect, current));
                        }
                    }
                }
            }
            let selection_rects = if index == active {
                match (self.pdf_text.as_ref(), self.pdf_content.as_ref()) {
                    (Some(text), Some(selection))
                        if selection.page == index && !selection.glyphs.is_empty() =>
                    {
                        selection
                            .glyphs
                            .iter()
                            .filter_map(|&glyph| text.glyphs.get(glyph).and_then(|g| g.rect))
                            .collect()
                    }
                    _ => Vec::new(),
                }
            } else {
                Vec::new()
            };
            unsafe {
                draw_pdf_overlays(
                    device,
                    area,
                    x,
                    y,
                    w,
                    h,
                    width,
                    height,
                    &selection_rects,
                    &highlights,
                );
            }
            if index == active {
                if let Some(selection) = self
                    .pdf_content
                    .as_ref()
                    .filter(|selection| selection.page == index && !selection.images.is_empty())
                {
                    for &image_index in &selection.images {
                        let overlay = doc.slots[index]
                            .data
                            .as_ref()
                            .and_then(|data| data.images.get(image_index))
                            .map(|image| ImageSelection {
                                anchor: (
                                    image.rect[0].round() as i32,
                                    image.rect[1].round() as i32,
                                ),
                                focus: (image.rect[2].round() as i32, image.rect[3].round() as i32),
                                dragging: false,
                            });
                        if overlay.is_some() {
                            unsafe {
                                draw_image_selection_overlay(
                                    device,
                                    area,
                                    x,
                                    y,
                                    w,
                                    h,
                                    width,
                                    height,
                                    overlay,
                                    self.dpi(),
                                );
                            }
                        }
                    }
                }
                if let Some(marquee) = self
                    .pdf_marquee
                    .as_ref()
                    .filter(|marquee| marquee.page == index && marquee.dragging)
                {
                    let data = doc.slots[index].data.as_ref();
                    if let (Some(data), Some(rect)) = (data, marquee.pixel_rect(width, height)) {
                        unsafe {
                            draw_pdf_marquee_overlay(
                                device,
                                area,
                                x,
                                y,
                                w,
                                h,
                                data.width,
                                data.height,
                                rect,
                                marquee.is_crossing(),
                                self.dpi(),
                            );
                        }
                    }
                }
            }
        }
        let bars = self.pdf_scroll_bars(*area);
        for bar in bars {
            unsafe {
                let palette = theme::current();
                fill_round_rect(device, &bar.track, scale(4, self.dpi()), palette.header_bg);
                fill_round_rect(device, &bar.thumb, scale(4, self.dpi()), palette.dim_fg);
            }
        }
        if saved != 0 {
            unsafe {
                let _ = RestoreDC(device, saved);
            }
        }
    }
    fn present(&mut self) {
        if self.hwnd.0.is_null() {
            return;
        }

        // Text is drawn by `paint`, so the only state it needs is the font set.
        self.ensure_fonts();
        self.text = None;
        self.rich = None;

        // Markdown is laid out here as well as in `paint`: the result is both
        // the window height (a three-line note should not open a screen-tall
        // window) and the cache the paint pass reuses.
        let mut measured: Option<RichLines> = None;
        if let Content::Text { body, style } = &self.content {
            if *style == TextStyle::Markdown {
                let dpi = self.dpi();
                // Must match `draw_markdown`: the content area minus its own
                // padding. A couple of pixels off and the paint pass throws the
                // measurement away and re-lays the text.
                let width = scale(880, dpi) - 2 * scale(16, dpi) - 2 * scale(TEXT_PADDING, dpi);
                unsafe {
                    let hdc = GetDC(Some(self.hwnd));
                    if !hdc.is_invalid() {
                        measured = Some(layout_markdown(hdc, body, width, dpi, &self.fonts));
                        let _ = ReleaseDC(Some(self.hwnd), hdc);
                    }
                }
            }
        }

        let visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        let (fit_w, fit_h) =
            if matches!(self.content, Content::Child) && is_audio_file(self.path.as_deref()) {
                audio_window_size(self.dpi())
            } else if matches!(self.content, Content::Loading) {
                loading_size(self.path.as_deref(), self.dpi())
            } else {
                fit_size(
                    &self.content,
                    self.dpi(),
                    measured.as_ref().map(|layout| layout.total),
                )
            };
        let (mut width, mut height) = (fit_w, fit_h);
        let (mut x, mut y) = centered(width, height);
        let mut opened_maximized = None;
        if visible && (self.detached || self.maximized_rect.is_some()) {
            // A pinned detached or title-bar-maximized window keeps wherever
            // the user put it; it must never refit or recenter when content
            // changes.
            let mut current = RECT::default();
            if unsafe { GetWindowRect(self.hwnd, &mut current) }.is_ok() {
                x = current.left;
                y = current.top;
                width = (current.right - current.left).max(1);
                height = (current.bottom - current.top).max(1);
            }
        } else if let Some(rect) = self.detached_rect {
            x = rect.left;
            y = rect.top;
            width = (rect.right - rect.left).max(1);
            height = (rect.bottom - rect.top).max(1);
        } else if !self.detached {
            match crate::config::window_mode() {
                crate::config::WindowMode::Adaptive => {}
                crate::config::WindowMode::Edge => {
                    // Nothing to preview: enlarging an explanation message to
                    // the screen edge adds no content, so keep the adaptive
                    // size just like adaptive mode does.
                    if !matches!(self.content, Content::Message(_)) {
                        let (ex, ey, ew, eh) = edge_placement(fit_w, fit_h);
                        x = ex;
                        y = ey;
                        width = ew;
                        height = eh;
                    }
                }
                crate::config::WindowMode::Maximized if !self.maximize_restored => {
                    let (wx, wy, ww, wh) = work_area();
                    opened_maximized = Some(RECT {
                        left: x,
                        top: y,
                        right: x + fit_w,
                        bottom: y + fit_h,
                    });
                    x = wx;
                    y = wy;
                    width = ww.max(1);
                    height = wh.max(1);
                }
                crate::config::WindowMode::Maximized => {
                    // The user double-clicked out of maximize; keep the
                    // adaptive size for this preview session.
                }
            }
        }
        if let Some(saved) = opened_maximized {
            self.maximized_rect = Some(saved);
            self.maximized_by_setting = true;
        } else if self.maximized_by_setting && !self.detached && !self.maximize_restored {
            // The image/document may finish decoding after the first present,
            // changing the adaptive size. Keep the restore target in step so
            // double-clicking out of a setting-opened maximized window lands on
            // the real adaptive size rather than the pre-load placeholder.
            let (ax, ay) = centered(fit_w, fit_h);
            self.maximized_rect = Some(RECT {
                left: ax,
                top: ay,
                right: ax + fit_w,
                bottom: ay + fit_h,
            });
        }

        self.rich = measured;

        unsafe {
            if visible {
                // Resize in place without touching z-order, visibility or
                // activation: the same HWND simply becomes the new size and
                // repaints once, so switching files never flashes.
                let mut current = RECT::default();
                let moved = GetWindowRect(self.hwnd, &mut current).is_err()
                    || current.left != x
                    || current.top != y
                    || current.right - current.left != width
                    || current.bottom - current.top != height;
                if moved {
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        x,
                        y,
                        width,
                        height,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            } else if self.detached && matches!(self.content, Content::Loading) {
                // Still loading: stay invisible behind the resident window that
                // is handing this preview over, already sized to its rectangle.
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    x,
                    y,
                    width,
                    height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            } else {
                // Fast previews finish measuring before the loading notice is
                // due. Keep the window hidden until then so it opens straight
                // at its final size instead of flashing a placeholder box and
                // resizing a frame later. Slow previews reveal the loading
                // window when the notice timer fires.
                let waiting_for_size = matches!(self.content, Content::Loading)
                    && self
                        .loading_since
                        .is_some_and(|at| at.elapsed() < LOADING_NOTICE_DELAY);
                if waiting_for_size {
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        x,
                        y,
                        width,
                        height,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                } else {
                    let after = if self.topmost { HWND_TOPMOST } else { HWND_TOP };
                    // A background process cannot raise an inactive window above
                    // the current foreground window with HWND_TOP on its own.
                    // Temporarily join the foreground window's input queue so the
                    // SetWindowPos below actually lands in front while the
                    // foreground (Explorer) keeps keyboard focus and its selected
                    // icon stays active.
                    let foreground = GetForegroundWindow();
                    let current = GetCurrentThreadId();
                    let other = if foreground.0.is_null() {
                        0
                    } else {
                        GetWindowThreadProcessId(foreground, None)
                    };
                    let attached = other != 0
                        && other != current
                        && AttachThreadInput(current, other, true).as_bool();
                    let _ = SetWindowPos(self.hwnd, None, x, y, width, height, SWP_NOACTIVATE);
                    let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(after),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                    if attached {
                        let _ = AttachThreadInput(current, other, false);
                    }
                    let _ = InvalidateRect(Some(self.hwnd), None, true);
                }
            }
        }

        // A plugin child window covers the content area: make sure the
        // container sits right there and is visible before the child shows.
        layout_container(self.hwnd);
        if self.find.is_some() {
            self.place_find_edit();
        }
        if matches!(self.content, Content::Child)
            && (self.child.is_some() || self.office_host.is_some())
        {
            unsafe {
                let container = container();
                if !container.0.is_null() {
                    let _ = ShowWindow(container, SW_SHOW);
                    if let Some(child) = self.child {
                        let _ = ShowWindow(HWND(child as *mut c_void), SW_SHOW);
                    }
                    let _ = InvalidateRect(Some(container), None, true);
                }
            }
        }
        if self.office_host.is_some() {
            // Raise the input shield above the previewer's child window: this
            // runs after the container is shown, when that child exists.
            show_office_shield();
        } else {
            hide_office_shield();
        }
        if let Some(host) = self.office_host {
            crate::office_host::resize(host);
        }
        // A detached window takes focus only after MSG_RENDERED has painted its
        // first complete frame; activating here would let DWM briefly present
        // the still-unpainted surface (a gray ring / flash around the window).
    }

    fn dpi(&self) -> u32 {
        unsafe { GetDpiForWindow(self.hwnd) }.max(96)
    }

    /// Creates (or recreates, after a DPI change) the three faces the layout needs.
    fn ensure_fonts(&mut self) {
        let dpi = self.dpi();
        if self.fonts.dpi == dpi && !self.fonts.body.0.is_null() {
            return;
        }

        unsafe {
            for font in [self.fonts.title, self.fonts.body, self.fonts.mono] {
                if !font.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(font.0));
                }
            }
        }

        let make = |px: i32, weight: i32, face: PCWSTR| unsafe {
            CreateFontW(
                -scale(px, dpi),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                FONT_CHARSET(1),
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                FONT_QUALITY(5),
                0,
                face,
            )
        };

        self.fonts = Fonts {
            dpi,
            title: make(16, 600, w!("Microsoft YaHei UI")),
            body: make(13, 400, w!("Microsoft YaHei UI")),
            bold: make(13, 700, w!("Microsoft YaHei UI")),
            mono: make(13, 400, w!("Cascadia Mono")),
            grid: make(13, 400, w!("NSimSun")),
            h1: make(21, 700, w!("Microsoft YaHei UI")),
            h2: make(17, 700, w!("Microsoft YaHei UI")),
            h3: make(15, 700, w!("Microsoft YaHei UI")),
        };

        if self.fonts.body.0.is_null() {
            self.fonts.body = unsafe { HFONT(GetStockObject(DEFAULT_GUI_FONT).0) };
        }
        if self.fonts.title.0.is_null() {
            self.fonts.title = self.fonts.body;
        }
        if self.fonts.bold.0.is_null() {
            self.fonts.bold = self.fonts.body;
        }
        if self.fonts.mono.0.is_null() {
            self.fonts.mono = make(13, 400, w!("Consolas"));
        }
        if self.fonts.grid.0.is_null() {
            self.fonts.grid = self.fonts.mono;
        }
        for font in [&mut self.fonts.h1, &mut self.fonts.h2, &mut self.fonts.h3] {
            if font.0.is_null() {
                *font = self.fonts.bold;
            }
        }
        TIP_FONT.with(|slot| slot.set(self.fonts.body));

        let edit = find_edit();
        if !edit.0.is_null() {
            unsafe {
                let _ = SendMessageW(
                    edit,
                    WM_SETFONT,
                    Some(WPARAM(self.fonts.body.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
        }
    }

    /// Opens (or refocuses) the find bar. Only text previews have something to
    /// search, so anything else ignores Ctrl+F.
    fn open_find(&mut self) {
        if !(matches!(self.content, Content::Text { .. }) || self.pdf.is_some())
            || self.hwnd.0.is_null()
        {
            return;
        }
        let edit = find_edit();
        if edit.0.is_null() {
            return;
        }

        let opening = self.find.is_none();
        if opening {
            self.find = Some(FindState::default());
            unsafe {
                let _ = SetWindowTextW(edit, w!(""));
            }
        }

        self.place_find_edit();
        unsafe {
            let _ = ShowWindow(edit, SW_SHOW);
            // Select what was already typed so Ctrl+F again replaces the query.
            if !opening {
                let _ = SendMessageW(edit, 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1)));
            }
            let _ = SetFocus(Some(edit));
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// Closes the find bar and returns keyboard focus to the preview window.
    fn close_find(&mut self) {
        if self.find.take().is_none() {
            return;
        }
        NEXT_FIND_GENERATION.fetch_add(1, Ordering::SeqCst);
        let edit = find_edit();
        if !edit.0.is_null() {
            unsafe {
                let _ = ShowWindow(edit, SW_HIDE);
            }
        }
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = SetFocus(Some(self.hwnd));
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Drops the find bar without touching focus (used when the preview is
    /// closing or switching to another file).
    fn reset_find(&mut self) {
        NEXT_FIND_GENERATION.fetch_add(1, Ordering::SeqCst);
        self.find = None;
        let edit = find_edit();
        if !edit.0.is_null() {
            unsafe {
                let _ = ShowWindow(edit, SW_HIDE);
            }
        }
    }

    fn on_find_changed(&mut self, text: String) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.query = text;
        find.current = 0;
        if self.pdf.is_some() {
            self.begin_pdf_find();
        } else {
            self.recompute_find();
            self.scroll_to_find();
        }
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Starts (or cancels, for an empty box) a full-document PDF search on a
    /// worker thread. The result is posted back as `MSG_FIND_RESULT` so a long
    /// document never blocks the preview window.
    fn begin_pdf_find(&mut self) {
        let Some(source) = self.pdf_source.clone() else {
            return;
        };
        let query = match self.find.as_ref() {
            Some(find) => find.query.clone(),
            None => return,
        };
        let seq = NEXT_FIND_GENERATION.fetch_add(1, Ordering::SeqCst);
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.pdf_matches.clear();
        find.current = 0;
        find.pdf_seq = seq;
        let empty = query.trim().is_empty();
        find.pdf_searching = !empty;
        if empty {
            return;
        }

        let window = self.hwnd.0 as isize;
        std::thread::spawn(move || {
            let result = crate::pdf::search_document(&source, &query);
            if let Ok(mut slot) = PENDING_FIND.lock() {
                *slot = Some((seq, result));
            }
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(window as *mut c_void)),
                    MSG_FIND_RESULT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
    }

    fn on_pdf_find_result(&mut self) {
        let pending = PENDING_FIND.lock().ok().and_then(|mut slot| slot.take());
        let Some((seq, result)) = pending else {
            return;
        };
        let Some(find) = self.find.as_mut() else {
            return;
        };
        if find.pdf_seq != seq || self.pdf.is_none() {
            return;
        }
        match result {
            Ok(matches) => find.pdf_matches = matches,
            Err(message) => {
                crate::log::write(&format!("PDF 查找失败：{message}"));
                find.pdf_matches.clear();
            }
        }
        find.pdf_searching = false;
        find.current = 0;
        self.jump_to_current_pdf_match();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Turns to the page holding the current PDF hit when it is not the page
    /// already on screen.
    fn jump_to_current_pdf_match(&mut self) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        let Some(hit) = find.pdf_matches.get(find.current) else {
            return;
        };
        let target = hit.page;
        if self.pdf.map(|(page, _)| page) != Some(target) {
            self.goto_pdf_page_to(target);
        }
    }

    /// Rebuilds `matches` from the laid-out lines. Runs whenever the query
    /// changes; layout caches hold wrapped visual lines, which is exactly the
    /// coordinate space matches and highlights use.
    fn recompute_find(&mut self) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        let query: Vec<char> = find.query.chars().flat_map(char::to_lowercase).collect();
        let mut matches = Vec::new();
        if !query.is_empty() {
            if let Some(layout) = self.rich.as_ref() {
                for (index, line) in layout.lines.iter().enumerate() {
                    let text = if matches!(line.kind, markdown::Kind::Table { .. }) {
                        line.spans
                            .iter()
                            .map(|(_, text)| text.as_str())
                            .collect::<Vec<_>>()
                            .join("  ")
                    } else {
                        line.spans.iter().map(|(_, text)| text.as_str()).collect()
                    };
                    collect_matches(&text, &query, index, &mut matches);
                }
            }
            if let Some(layout) = self.text.as_ref() {
                for (index, line) in layout.lines.iter().enumerate() {
                    collect_matches(&line.text, &query, index, &mut matches);
                }
            }
        }

        if let Some(find) = self.find.as_mut() {
            find.matches = matches;
            if find.current >= find.matches.len() {
                find.current = 0;
            }
        }
    }

    /// Scrolls so the current match sits comfortably inside the visible area.
    fn scroll_to_find(&mut self) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        if find.matches.is_empty() {
            return;
        }
        let line_index = find.matches[find.current.min(find.matches.len() - 1)].line;

        let (line_top, line_height, total) = if let Some(layout) = self.rich.as_ref() {
            let mut top = 0i32;
            let mut found = None;
            for (index, line) in layout.lines.iter().enumerate() {
                let start = top + line.pad;
                if index == line_index {
                    found = Some((start, line.height));
                    break;
                }
                top = start + line.height;
            }
            let Some((start, height)) = found else {
                return;
            };
            (start, height, layout.total)
        } else if let Some(layout) = self.text.as_ref() {
            (
                line_index as i32 * layout.line_height,
                layout.line_height,
                layout.lines.len() as i32 * layout.line_height,
            )
        } else {
            return;
        };

        let dpi = self.dpi();
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let area = content_area(&client, dpi);
        let viewport = ((area.bottom - area.top) - scale(TEXT_PADDING, dpi) * 2).max(1);

        let bottom = self.scroll + viewport;
        if line_top < self.scroll || line_top + line_height > bottom {
            self.scroll = line_top - (viewport - line_height) / 2;
        }
        self.scroll = self.scroll.clamp(0, (total - viewport).max(0));
    }

    fn step_find(&mut self, delta: i32) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        if self.pdf.is_some() {
            let count = find.pdf_matches.len();
            if count == 0 {
                return;
            }
            let next = (find.current as i32 + delta).rem_euclid(count as i32) as usize;
            find.current = next;
            self.jump_to_current_pdf_match();
            if !self.hwnd.0.is_null() {
                unsafe {
                    let _ = InvalidateRect(Some(self.hwnd), None, false);
                }
            }
            return;
        }
        let count = find.matches.len();
        if count == 0 {
            return;
        }
        let next = (find.current as i32 + delta).rem_euclid(count as i32) as usize;
        find.current = next;
        self.scroll_to_find();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Puts the find box inside the bar drawn at the bottom of the content area.
    fn place_find_edit(&mut self) {
        let edit = find_edit();
        if edit.0.is_null() || self.hwnd.0.is_null() {
            return;
        }
        let dpi = self.dpi();
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let area = content_area(&client, dpi);
        let bar = find_bar_rect(&area, dpi);
        let height = scale(26, dpi);
        let left = bar.left + scale(64, dpi);
        let right = bar.right - scale(78, dpi);
        unsafe {
            let _ = SetWindowPos(
                edit,
                None,
                left,
                bar.top + ((bar.bottom - bar.top) - height) / 2,
                (right - left).max(scale(60, dpi)),
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    fn scroll_metrics(&self) -> Option<(i32, i32)> {
        if self.pdf_doc.is_some() {
            let area = self.image_view_area();
            let zoom = self.pdf_scale_for(area);
            let total = self.pdf_total_height_in(area, zoom);
            return Some((scale(72, self.dpi()).max(1), total));
        }
        if let Some(layout) = self.rich.as_ref() {
            let step = layout.total.max(1) / (layout.lines.len() as i32).max(1);
            return Some((step.max(1), layout.total));
        }

        self.text.as_ref().map(|layout| {
            (
                layout.line_height,
                layout.lines.len() as i32 * layout.line_height,
            )
        })
    }

    /// Arrow, page and home/end handling for the text preview.
    fn scroll_by_key(&mut self, key: u16) {
        let Some((line_height, total)) = self.scroll_metrics() else {
            return;
        };

        let dpi = self.dpi();
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let area = content_area(&client, dpi);
        let viewport = ((area.bottom - area.top) - scale(TEXT_PADDING, dpi) * 2).max(1);
        let page = (viewport - line_height).max(line_height);

        match key {
            key if key == VK_UP.0 => self.scroll -= line_height,
            key if key == VK_DOWN.0 => self.scroll += line_height,
            key if key == VK_PRIOR.0 => self.scroll -= page,
            key if key == VK_NEXT.0 => self.scroll += page,
            key if key == VK_HOME.0 => self.scroll = 0,
            key if key == VK_END.0 => self.scroll = (total - viewport).max(0),
            _ => {}
        }

        self.scroll = self.scroll.clamp(0, (total - viewport).max(0));
        if self.pdf_doc.is_some() {
            self.sync_pdf_active();
            self.ensure_pdf_pages();
            self.meta = self.image_meta();
        }
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
}

/// Renders one file, plugins first. Panics are contained here so a broken
/// plugin can only fail its own preview. The flag says whether a plugin
/// produced the result: its text keeps its own spacing instead of being
/// re-flowed as prose.
fn render_file(
    path: &Path,
    parent: isize,
    content_width: i32,
    content_height: i32,
    generation: u64,
) -> Option<(Rendered, bool)> {
    let _guard = RENDER_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    // Waiting behind another render can outlive the preview that asked for it.
    // Leave before doing any work for a file the user has already moved past.
    if !is_current(generation) {
        return None;
    }

    let from_plugin = catch_unwind(AssertUnwindSafe(|| {
        let host = HOST.lock().unwrap_or_else(|error| error.into_inner());
        host.as_ref().and_then(|host| {
            let (_, _, width, height) = work_area();
            host.render(
                path,
                width,
                height,
                crate::theme::is_dark(),
                parent,
                content_width,
                content_height,
            )
        })
    }))
    .unwrap_or_else(|_| {
        crate::log::write("插件渲染时 panic，已隔离");
        None
    });

    if let Some(rendered) = from_plugin {
        return Some((rendered, true));
    }

    if !is_current(generation) {
        return None;
    }

    let target = HostTarget {
        container: parent,
        width: content_width,
        height: content_height,
    };
    let rendered = catch_unwind(AssertUnwindSafe(|| {
        crate::render::builtin(path, Some(target), generation)
    }))
    .unwrap_or(None)
    .unwrap_or_else(|| {
        Rendered::Message(format!("没有可以预览这个文件的方式：{}", path.display()))
    });

    Some((rendered, false))
}

/// True while `generation` is still the preview the user wants to see.
pub(crate) fn is_current(generation: u64) -> bool {
    CURRENT_GENERATION.load(Ordering::SeqCst) == generation
}

/// Hands a finished render to the UI thread. Results for a preview that has
/// already been replaced or closed are dropped on the spot: holding a huge
/// bitmap around just to have the UI throw it away wastes the whole budget.
fn deliver(generation: u64, window: isize, rendered: Rendered, from_plugin: bool) {
    if !is_current(generation) {
        release_result(rendered);
        return;
    }
    {
        let mut pending = PENDING.lock().unwrap_or_else(|error| error.into_inner());
        // Never let a slow older worker overwrite a newer result that is
        // already waiting for the UI thread.
        if pending
            .as_ref()
            .is_some_and(|(waiting, _, _)| *waiting > generation)
        {
            drop(pending);
            release_result(rendered);
            return;
        }
        *pending = Some((generation, rendered, from_plugin));
    }
    unsafe {
        let _ = PostMessageW(
            Some(HWND(window as *mut c_void)),
            MSG_RENDERED,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

fn release_result(rendered: Rendered) {
    match rendered {
        Rendered::Hwnd { hwnd } => crate::host::release_window(hwnd),
        Rendered::OfficeHost { host } => {
            let _ = crate::office_host::close(host);
        }
        _ => {}
    }
}

/// Previous/next file in the same folder, in case-insensitive name order.
fn neighbour(current: &Path, delta: i32) -> Option<PathBuf> {
    let folder = current.parent()?;
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();

    files.sort_by(|left, right| {
        let name = |path: &PathBuf| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        crate::sort::natural_cmp(&name(left), &name(right))
    });

    let index = files.iter().position(|path| path == current)?;
    let target = index as i32 + delta;
    if target < 0 || target as usize >= files.len() {
        return None;
    }

    Some(files[target as usize].clone())
}

fn fit_size(content: &Content, dpi: u32, markdown_height: Option<i32>) -> (i32, i32) {
    let (_, _, work_w, work_h) = work_area();
    let max_w = (work_w as f32 * 0.86) as i32;
    let max_h = (work_h as f32 * 0.86) as i32;
    let clamp = |width: i32, height: i32| (width.min(max_w), height.min(max_h));

    match content {
        Content::Image { width, height, .. } => {
            // The image shares the window with the title band and the padding,
            // so it is fitted into what is left rather than into the whole
            // client area; a 256 px icon should not open a 256 px window.
            let chrome_w = scale(32, dpi);
            let chrome_h = header_height(dpi) + scale(22, dpi);
            let room_w = (max_w - chrome_w).max(1);
            let room_h = (max_h - chrome_h).max(1);

            let fit = (room_w as f32 / *width as f32)
                .min(room_h as f32 / *height as f32)
                .min(1.0);

            let draw_w = (*width as f32 * fit) as i32;
            let draw_h = (*height as f32 * fit) as i32;

            (
                (draw_w + chrome_w).max(scale(420, dpi)).min(max_w),
                (draw_h + chrome_h).max(scale(340, dpi)).min(max_h),
            )
        }
        Content::Text { body, style } => {
            let width = match style {
                TextStyle::Prose => 900,
                TextStyle::Markdown => 880,
                _ => 1000,
            };

            // Markdown already knows how tall it is: the header band, the
            // content padding and the laid-out lines, and nothing else.
            if let (TextStyle::Markdown, Some(total)) = (style, markdown_height) {
                // Title band, the content area's own top/bottom margins and the
                // text pad above and below - the same arithmetic
                // `draw_markdown` does, plus a hairline so a document that
                // fits shows no scroll bar.
                let pad = scale(TEXT_PADDING, dpi);
                let chrome = header_height(dpi) + scale(10, dpi) + scale(12, dpi) + 2 * pad;
                let height = chrome + total + scale(2, dpi);
                return clamp(scale(width, dpi), height.max(scale(240, dpi)));
            }

            // A plugin card is a handful of lines; opening a screen-filling
            // window for it would be mostly empty.
            let height = if *style == TextStyle::Preformatted {
                let lines = body.lines().count().max(1) as i32;
                (64 + 10 + 24 + lines * 26 + 16).min(660)
            } else {
                660
            };
            clamp(scale(width, dpi), scale(height, dpi))
        }
        Content::Folder { .. } => folder_window_size(dpi),
        Content::Archive { entries, .. } => {
            let rows = entries.len() as i32;
            let height = header_height(dpi)
                + scale(10, dpi)
                + scale(38, dpi)
                + rows.max(1) * scale(30, dpi)
                + scale(28, dpi);
            clamp(scale(760, dpi), height.max(scale(240, dpi)))
        }
        Content::Pdf => clamp(scale(1040, dpi), scale(820, dpi)),
        Content::PluginPackage { .. } => clamp(scale(760, dpi), scale(560, dpi)),
        Content::Message(_) | Content::Loading => clamp(scale(600, dpi), scale(300, dpi)),
        Content::Child => clamp(scale(1040, dpi), scale(760, dpi)),
        Content::Empty => clamp(scale(600, dpi), scale(400, dpi)),
    }
}

/// Extensions the web plugin plays as audio; they get a compact player window.
fn is_audio_file(path: Option<&Path>) -> bool {
    path.and_then(|path| path.extension())
        .map(|extension| {
            matches!(
                extension.to_string_lossy().to_ascii_lowercase().as_str(),
                "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "opus"
            )
        })
        .unwrap_or(false)
}

/// Folders have no intrinsic aspect ratio, so every folder listing uses the
/// same landscape window instead of growing tall or wide with its item count.
fn folder_window_size(dpi: u32) -> (i32, i32) {
    // Match the default size of hosted child previews (web pages, CSV,
    // Office, video). Entering such a file from a folder listing then swaps
    // content without the window suddenly jumping to a different rectangle.
    fit_size(&Content::Child, dpi, None)
}

/// A slow preview may have to show the loading window before its content is
/// measured. Give types with a known final window size (Office documents, PDFs,
/// audio, folders) that size up front so they do not jump when the preview arrives.
fn loading_size(path: Option<&Path>, dpi: u32) -> (i32, i32) {
    let Some(path) = path else {
        return fit_size(&Content::Loading, dpi, None);
    };
    if std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
        return folder_window_size(dpi);
    }
    if is_audio_file(Some(path)) {
        return audio_window_size(dpi);
    }
    if crate::office::OfficeKind::from_path(path).is_some() || is_plugin_web_path(path) {
        return fit_size(&Content::Child, dpi, None);
    }
    let is_pdf = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"));
    if is_pdf {
        return fit_size(&Content::Pdf, dpi, None);
    }
    fit_size(&Content::Loading, dpi, None)
}

fn is_plugin_web_path(path: &Path) -> bool {
    path.extension()
        .map(|extension| {
            matches!(
                extension.to_string_lossy().to_ascii_lowercase().as_str(),
                "html"
                    | "htm"
                    | "svg"
                    | "mhtml"
                    | "csv"
                    | "tsv"
                    | "psv"
                    | "mp4"
                    | "webm"
                    | "mov"
                    | "m4v"
            )
        })
        .unwrap_or(false)
}

/// Audio previews are a player card, not a full-size web page.
fn audio_window_size(dpi: u32) -> (i32, i32) {
    let (_, _, work_w, work_h) = work_area();
    let max_w = (work_w as f32 * 0.86) as i32;
    let max_h = (work_h as f32 * 0.86) as i32;
    (scale(640, dpi).min(max_w), scale(420, dpi).min(max_h))
}

fn scale(pixels: i32, dpi: u32) -> i32 {
    ((pixels as u32 * dpi) / 96) as i32
}

fn header_height(dpi: u32) -> i32 {
    scale(64, dpi)
}

/// Floating card behind the preview content, drawn on the gray canvas.
fn card_rect(client: &RECT, dpi: u32) -> RECT {
    let pad = scale(12, dpi);
    RECT {
        left: pad,
        top: header_height(dpi) + scale(6, dpi),
        right: (client.right - pad).max(pad + 1),
        bottom: (client.bottom - pad).max(header_height(dpi) + scale(6, dpi) + 1),
    }
}

/// Region inside the content card that content may use (the card border plus
/// a small breathing gap).
fn content_area(client: &RECT, dpi: u32) -> RECT {
    let card = card_rect(client, dpi);
    let inset = scale(4, dpi);
    RECT {
        left: card.left + inset,
        top: card.top + inset,
        right: (card.right - inset).max(card.left + inset + 1),
        bottom: (card.bottom - inset).max(card.top + inset + 1),
    }
}

/// Strip at the bottom of the content area that holds the find bar.
fn find_bar_rect(area: &RECT, dpi: u32) -> RECT {
    let height = scale(FIND_BAR_HEIGHT, dpi);
    RECT {
        left: area.left,
        top: (area.bottom - height).max(area.top),
        right: area.right,
        bottom: area.bottom,
    }
}

/// `<kind> · <size>`, or `<kind> · <n> 项` for folders.
fn describe(path: &Path) -> String {
    let kind = kind_of(path);
    let Ok(metadata) = std::fs::metadata(path) else {
        return kind.to_string();
    };

    if metadata.is_dir() {
        let count = std::fs::read_dir(path)
            .map(|entries| entries.flatten().count())
            .unwrap_or(0);
        return format!("{kind} · {count} 项");
    }

    format!("{kind} · {}", human_size(metadata.len()))
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;

    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn kind_of(path: &Path) -> &'static str {
    if std::fs::metadata(path)
        .map(|meta| meta.is_dir())
        .unwrap_or(false)
    {
        return "文件夹";
    }

    match path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
        .as_str()
    {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "ico" | "svg"
        | "psd" => "图片",
        "csv" | "tsv" | "psv" => "表格",
        "txt" | "log" | "md" | "json" | "xml" | "toml" | "yaml" | "yml" | "ini" | "cfg" => "文本",
        "rs" | "py" | "js" | "ts" | "c" | "h" | "cpp" | "hpp" | "cs" | "go" | "java" | "sh"
        | "css" | "sql" => "代码",
        "html" | "htm" | "mhtml" => "网页",
        "torrent" => "种子",
        "pdf" => "PDF",
        "ai" => "设计稿",
        "doc" | "docx" => "Word 文档",
        "xls" | "xlsx" => "表格",
        "ppt" | "pptx" => "幻灯片",
        "zip" | "rar" | "7z" | "tar" | "gz" => "压缩包",
        "mp4" | "mkv" | "mov" | "m4v" | "avi" | "webm" => "视频",
        "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "opus" => "音频",
        "lnk" => "快捷方式",
        "ttf" | "otf" | "ttc" | "otc" => "字体",
        "exe" | "dll" | "sys" => "程序",
        _ => "文件",
    }
}

/// Code is shown in a monospace face so columns line up.
/// `.md` / `.markdown` get the light Markdown renderer instead of raw text.
fn is_markdown(path: Option<&Path>) -> bool {
    path.map(|path| {
        let extension = path
            .extension()
            .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        matches!(extension.as_str(), "md" | "markdown" | "mdown")
            || crate::mail::is_mail_extension(path)
    })
    .unwrap_or(false)
}

/// The loading line shown when a preview takes longer than the notice delay.
/// Naming the component in use makes the wait understandable, especially when
/// the machine's Office/WPS preview handler is being started.
fn loading_message(path: &Path) -> String {
    if crate::office::OfficeKind::from_path(path).is_some() {
        return match crate::office::OfficeKind::from_path(path) {
            Some(crate::office::OfficeKind::Word) => "正在导出 Word 页面并生成预览…",
            Some(crate::office::OfficeKind::Excel) => "正在调用本机 Excel/WPS 表格预览组件…",
            Some(crate::office::OfficeKind::PowerPoint) => {
                "正在调用本机 PowerPoint/WPS 演示预览组件…"
            }
            None => "正在生成预览…",
        }
        .to_string();
    }
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "eml" | "msg" => "正在读取邮件内容…".to_string(),
        "pdf" | "ai" => "正在渲染 PDF 页面…".to_string(),
        "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "xz" => {
            "正在读取压缩包目录…".to_string()
        }
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "ico" | "svg"
        | "psd" => "正在解码图片…".to_string(),
        _ if crate::wic::is_wic_extension(path) => "正在调用 Windows 图像组件解码…".to_string(),
        _ => "正在生成预览…".to_string(),
    }
}

/// Full bounds of the monitor under the cursor. The preview is centred on these
/// and not on the work area: "middle of the screen" is what the eye checks, and
/// a taskbar-sized offset is enough to make the window look lopsided.
fn monitor_bounds() -> RECT {
    unsafe {
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);

        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };

        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            return info.rcMonitor;
        }
    }

    RECT {
        left: 0,
        top: 0,
        right: 1280,
        bottom: 800,
    }
}

/// Top-left corner that puts a `width` x `height` window in the exact middle of
/// the monitor under the cursor, nudged back inside when it does not fit.
pub(crate) fn centered(width: i32, height: i32) -> (i32, i32) {
    let bounds = monitor_bounds();
    let span_w = bounds.right - bounds.left;
    let span_h = bounds.bottom - bounds.top;

    (
        bounds.left + ((span_w - width) / 2).max(0),
        bounds.top + ((span_h - height) / 2).max(0),
    )
}

fn work_area() -> (i32, i32, i32, i32) {
    unsafe {
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);

        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };

        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let area = info.rcWork;
            return (
                area.left,
                area.top,
                area.right - area.left,
                area.bottom - area.top,
            );
        }
    }

    (0, 0, 1280, 800)
}

/// Edge mode: take the adaptive window size and scale it proportionally
/// (never shrinking) until one side exactly touches the monitor work area.
fn edge_placement(width: i32, height: i32) -> (i32, i32, i32, i32) {
    let (wx, wy, ww, wh) = work_area();
    edge_placement_in(width, height, (wx, wy, ww, wh))
}

fn edge_placement_in(width: i32, height: i32, work: (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    let (wx, wy, work_w, work_h) = work;
    let (work_w, work_h) = (work_w.max(1), work_h.max(1));
    let (width, height) = (width.max(1), height.max(1));
    let scale_x = work_w as f32 / width as f32;
    let scale_y = work_h as f32 / height as f32;
    let (w, h) = if scale_x <= scale_y {
        (
            work_w,
            ((height as f32 * scale_x).round() as i32).clamp(1, work_h),
        )
    } else {
        (
            ((width as f32 * scale_y).round() as i32).clamp(1, work_w),
            work_h,
        )
    };
    (wx + (work_w - w) / 2, wy + (work_h - h) / 2, w, h)
}
/// Hit-test for resizing the borderless preview window. The window has
/// `WS_THICKFRAME` plus a full-window client rect, so returning one of the
/// HT* edge codes lets Windows run its native resize loop.
unsafe fn resize_hit_test(hwnd: HWND, lparam: LPARAM) -> LRESULT {
    if with_state(|state| state.fullscreen_rect.is_some()).unwrap_or(false) {
        return LRESULT(HTCLIENT as isize);
    }
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err() {
        return LRESULT(HTCLIENT as isize);
    }
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    let local_x = x - rect.left;
    let local_y = y - rect.top;
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if local_x < 0 || local_y < 0 || local_x >= width || local_y >= height {
        return LRESULT(HTCLIENT as isize);
    }
    let border = scale(6, GetDpiForWindow(hwnd).max(96)).max(4);
    let left = local_x < border;
    let right = local_x >= width - border;
    let top = local_y < border;
    let bottom = local_y >= height - border;
    let hit = match (left, right, top, bottom) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, _, _, _) => HTLEFT,
        (_, true, _, _) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (_, _, _, true) => HTBOTTOM,
        _ => HTCLIENT,
    };
    LRESULT(hit as isize)
}

/// Mouse side buttons: XBUTTON1 is Back, XBUTTON2 is Forward, matching
/// Explorer and browsers. Returning TRUE marks the message as consumed.
fn handle_xbutton(wparam: WPARAM) -> LRESULT {
    let button = ((wparam.0 >> 16) & 0xFFFF) as u16;
    if button == XBUTTON1 {
        // Inside a plugin view (WebView2 page, CSV table, video...) step
        // through its own history first; only leave the file for the folder
        // when the plugin has nothing left to go back to.
        if !crate::host::navigate_child(-1) {
            with_state_mut(State::go_back);
        }
    } else if button == XBUTTON2 && !crate::host::navigate_child(1) {
        with_state_mut(State::go_forward);
    }
    LRESULT(1)
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_XBUTTONDOWN => handle_xbutton(wparam),
        WM_XBUTTONUP => LRESULT(1),
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_PRINTCLIENT => {
            // `PrintWindow`: paint into the DC the caller lent us.
            draw_client(hwnd, HDC(wparam.0 as *mut c_void));
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_NCACTIVATE => {
            // The window is fully client-painted. Letting DefWindowProc draw
            // the non-client area on activation paints a classic white/gray
            // 3D thick-frame INSIDE our client rect for a few frames (seen as a
            // gray ring flashing around the preview when a header button is
            // clicked). Suppress the non-client paint completely.
            LRESULT(1)
        }
        WM_NCPAINT => LRESULT(0),
        WM_NCCALCSIZE => {
            if wparam.0 != 0 {
                // Keep the client area covering the whole window even with
                // WS_THICKFRAME, so the custom card layout stays edge to edge.
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, message, wparam, lparam)
            }
        }
        WM_NCHITTEST => resize_hit_test(hwnd, lparam),
        WM_GETMINMAXINFO => {
            let info = &mut *(lparam.0 as *mut MINMAXINFO);
            let dpi = GetDpiForWindow(hwnd).max(96);
            info.ptMinTrackSize.x = scale(430, dpi);
            info.ptMinTrackSize.y = scale(280, dpi);
            LRESULT(0)
        }
        WM_SIZE => {
            // Wrapped lines depend on the width, so the cache is dropped and the
            // next paint re-flows the text.
            with_state_mut(|state| {
                state.text = None;
                state.rich = None;
                state.rows.clear();
                // Offsets refer to the old wrap: after a re-flow they point at
                // the wrong characters.
                state.selection = None;
            });
            layout_container(hwnd);
            with_state_mut(|state| {
                if let Some(host) = state.office_host {
                    crate::office_host::resize(host);
                }
                state.clamp_image_pan();
            });
            with_state_mut(State::place_find_edit);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let notches = i32::from(((wparam.0 >> 16) as u16 as i16) / 120);
            let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
            with_state_mut(|state| {
                state.hide_header_tooltip();
                if state.pdf_doc.is_some() {
                    let mut point = POINT {
                        x: (lparam.0 & 0xFFFF) as i16 as i32,
                        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                    };
                    unsafe {
                        let _ = ScreenToClient(state.hwnd, &mut point);
                    }
                    if ctrl {
                        state.pdf_zoom_by(notches, Some((point.x, point.y)));
                    } else if notches != 0 {
                        let step = scale(72, state.dpi());
                        state.scroll_pdf_by(-notches * step);
                    }
                    return;
                }
                // An ordinary image has nothing to scroll: the wheel zooms it
                // instead, keeping the point under the cursor anchored.
                if matches!(state.content, Content::Image { .. }) {
                    let mut point = POINT {
                        x: (lparam.0 & 0xFFFF) as i16 as i32,
                        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                    };
                    unsafe {
                        let _ = ScreenToClient(state.hwnd, &mut point);
                    }
                    state.zoom_by(notches, Some((point.x, point.y)));
                    unsafe {
                        let _ = InvalidateRect(Some(state.hwnd), None, false);
                    }
                    return;
                }

                if matches!(state.content, Content::Folder { .. }) {
                    if notches != 0 {
                        if let Some(geometry) = state.folder_grid_geometry() {
                            let next = (state.scroll - notches * geometry.cell_h)
                                .clamp(0, geometry.max_scroll);
                            if next != state.scroll {
                                state.scroll = next;
                                state.hover = None;
                                unsafe {
                                    let _ = InvalidateRect(Some(state.hwnd), None, false);
                                }
                            }
                        }
                    }
                    return;
                }

                let Some((step, total)) = state.scroll_metrics() else {
                    return;
                };

                let dpi = state.dpi();
                let mut client = RECT::default();
                unsafe {
                    let _ = GetClientRect(state.hwnd, &mut client);
                }
                let area = content_area(&client, dpi);
                let viewport = (area.bottom - area.top) - scale(TEXT_PADDING, dpi) * 2;

                state.scroll =
                    (state.scroll - notches * step * 3).clamp(0, (total - viewport.max(1)).max(0));

                unsafe {
                    let _ = InvalidateRect(Some(state.hwnd), None, false);
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            // Hover feedback for the folder card: only repaint when the row under
            // the cursor actually changes.
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;

            let changed = with_state_mut(|state| {
                if !state.mouse_tracked && !state.hwnd.0.is_null() {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: state.hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut track);
                    state.mouse_tracked = true;
                }
                if state.pdf_scroll_drag.is_some() {
                    state.drag_pdf_scrollbar_to(x, y);
                    return true;
                }
                if let Some((sx, sy)) = state.right_press {
                    if ((x - sx).abs() >= 4 || (y - sy).abs() >= 4)
                        && (matches!(state.content, Content::Image { .. })
                            || state.pdf_doc.is_some())
                    {
                        state.right_press = None;
                        state.dragging = Some((sx, sy));
                    }
                }
                // Dragging an image/PDF page pans it; the offset is what the
                // cursor moved since the last message.
                if let Some((dx, dy)) = state.dragging {
                    if state.pdf_doc.is_some() {
                        state.pan.0 += x - dx;
                        state.scroll = state.scroll.saturating_sub(y - dy);
                        state.clamp_pdf_view();
                        state.sync_pdf_active();
                        state.ensure_pdf_pages();
                    } else {
                        state.pan = (state.pan.0 + (x - dx), state.pan.1 + (y - dy));
                        state.clamp_image_pan();
                    }
                    state.dragging = Some((x, y));
                    unsafe {
                        let _ = InvalidateRect(Some(state.hwnd), None, false);
                    }
                    return true;
                }

                // Dragging across an image moves the corner of its pixel selection.
                if state
                    .image_selection
                    .is_some_and(|selection| selection.dragging)
                {
                    state.update_image_selection(x, y);
                    unsafe {
                        let _ = InvalidateRect(Some(state.hwnd), None, false);
                    }
                    return true;
                }

                // Left-dragging on a PDF page draws a CAD-style marquee: the box
                // is visible only while dragging, and the items under it stay
                // selected after release.
                if let Some(mut marquee) = state.pdf_marquee {
                    if marquee.dragging
                        || (x - marquee.start_screen.0).abs() >= 4
                        || (y - marquee.start_screen.1).abs() >= 4
                    {
                        if let Some(point) = state.pdf_page_point_clamped(marquee.page, x, y) {
                            if !marquee.dragging {
                                marquee.dragging = true;
                                state.pdf_content = None;
                            }
                            marquee.current = point;
                            state.pdf_content = state.pdf_selection_for_marquee(&marquee);
                            state.pdf_marquee = Some(marquee);
                            unsafe {
                                let _ = InvalidateRect(Some(state.hwnd), None, false);
                            }
                            return true;
                        }
                    }
                }

                // Dragging across text moves the far end of the selection.
                if state
                    .selection
                    .map(|selection| selection.dragging)
                    .unwrap_or(false)
                {
                    let hdc = unsafe { GetDC(Some(state.hwnd)) };
                    if !hdc.0.is_null() {
                        unsafe {
                            if let Some(pos) = state.hit_test(hdc, x, y) {
                                if let Some(selection) = state.selection.as_mut() {
                                    selection.focus = pos;
                                }
                            }
                            let _ = ReleaseDC(Some(state.hwnd), hdc);
                            let _ = InvalidateRect(Some(state.hwnd), None, false);
                        }
                    }
                    return true;
                }

                let tip = state.header_tip_at(x, y);
                state.set_header_tip_region(tip);

                let header_hit = state.header_action_at(x, y);
                if header_hit != state.header_hover {
                    state.header_hover = header_hit;
                    unsafe {
                        let _ = InvalidateRect(Some(state.hwnd), None, false);
                    }
                    return true;
                }

                if !matches!(
                    state.content,
                    Content::Folder { .. } | Content::Archive { .. }
                ) {
                    return false;
                }

                let hovered = state.rows.iter().position(|row| {
                    x >= row.left && x < row.right && y >= row.top && y < row.bottom
                });
                if hovered == state.hover {
                    return false;
                }
                state.hover = hovered;
                unsafe {
                    let _ = InvalidateRect(Some(state.hwnd), None, false);
                }
                true
            })
            .unwrap_or(false);

            if !changed {
                return LRESULT(0);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let repaint = with_state_mut(|state| {
                state.mouse_tracked = false;
                state.hide_header_tooltip();
                let had_hover = state.header_hover.take().is_some();
                if state.hover.take().is_some() {
                    return true;
                }
                had_hover
            })
            .unwrap_or(false);
            if repaint {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut repaint = false;
            let mut start_drag = false;
            let mut toggle_maximized = false;
            with_state_mut(|state| {
                state.hide_header_tooltip();
                if let Some(action) = state.header_action_at(x, y) {
                    state.last_header_click = None;
                    state.run_header_action(action);
                    repaint = true;
                    return;
                }
                if state.header_drag_at(x, y) {
                    let now = Instant::now();
                    let double_click = state.last_header_click.is_some_and(|(at, lx, ly)| {
                        now.duration_since(at)
                            <= Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() }))
                            && (lx - x).abs() <= 4
                            && (ly - y).abs() <= 4
                    });
                    if double_click {
                        state.last_header_click = None;
                        toggle_maximized = true;
                        return;
                    }
                    state.last_header_click = Some((now, x, y));
                    start_drag = true;
                    return;
                }
                state.last_header_click = None;
                if state.pdf.is_some() {
                    if state.begin_pdf_scrollbar_drag(x, y) {
                        repaint = true;
                        return;
                    }
                    state.focus_pdf_page_at(x, y);
                    let count = match state.last_click {
                        Some((at, lx, ly, count))
                            if at.elapsed().as_millis() < 400
                                && (lx - x).abs() <= 4
                                && (ly - y).abs() <= 4 =>
                        {
                            (count + 1).min(3)
                        }
                        _ => 1,
                    };
                    state.last_click = Some((Instant::now(), x, y, count));
                    if let Some((page, point)) = state.pdf_page_point_at(x, y) {
                        state.pdf_marquee = Some(PdfMarquee {
                            page,
                            start: point,
                            current: point,
                            start_screen: (x, y),
                            dragging: false,
                        });
                        unsafe {
                            let _ = SetCapture(state.hwnd);
                        }
                    } else {
                        state.pdf_marquee = None;
                        state.pdf_content = None;
                    }
                    repaint = true;
                    return;
                }
                if matches!(state.content, Content::Folder { .. }) {
                    if state.begin_pdf_scrollbar_drag(x, y) {
                        repaint = true;
                        return;
                    }
                    let hit = state
                        .rows
                        .iter()
                        .find(|row| {
                            x >= row.left && x < row.right && y >= row.top && y < row.bottom
                        })
                        .map(|row| row.index);
                    state.folder_press = hit.map(|index| FolderPress { index });
                    repaint = true;
                    return;
                }
                if matches!(state.content, Content::Image { .. }) {
                    // Left drag selects a rectangle of the picture; panning
                    // moved to the right button.
                    if state.begin_image_selection(x, y) {
                        unsafe {
                            let _ = SetCapture(state.hwnd);
                        }
                    }
                    repaint = true;
                    return;
                }
                if matches!(state.content, Content::Text { .. })
                    && state.begin_pdf_scrollbar_drag(x, y)
                {
                    repaint = true;
                    return;
                }
                if !matches!(state.content, Content::Text { .. }) {
                    return;
                }

                let hdc = unsafe { GetDC(Some(state.hwnd)) };
                if hdc.0.is_null() {
                    return;
                }
                let pos = unsafe { state.hit_test(hdc, x, y) };
                unsafe {
                    let _ = ReleaseDC(Some(state.hwnd), hdc);
                }
                let Some(pos) = pos else { return };

                // Count consecutive clicks in the same spot: the window class
                // does not ask Windows for WM_LBUTTONDBLCLK, so it is counted
                // here instead.
                let count = match state.last_click {
                    Some((at, lx, ly, count))
                        if at.elapsed().as_millis() < 400
                            && (lx - x).abs() <= 4
                            && (ly - y).abs() <= 4 =>
                    {
                        (count + 1).min(3)
                    }
                    _ => 1,
                };
                state.last_click = Some((Instant::now(), x, y, count));

                // One click starts a drag, two take the word, three the line.
                let (anchor, focus) = match count {
                    2 => state.word_at(pos).unwrap_or((pos, pos)),
                    3 => state.line_at(pos).unwrap_or((pos, pos)),
                    _ => (pos, pos),
                };
                state.selection = Some(Selection {
                    anchor,
                    focus,
                    dragging: count == 1,
                });
                if count == 1 {
                    unsafe {
                        let _ = SetCapture(state.hwnd);
                    }
                }
                repaint = true;
            });
            if toggle_maximized {
                toggle_maximize();
                return LRESULT(0);
            }
            if start_drag {
                unsafe {
                    let _ = ReleaseCapture();
                    let _ = SendMessageW(
                        hwnd,
                        WM_NCLBUTTONDOWN,
                        Some(WPARAM(HTCAPTION as usize)),
                        Some(LPARAM(0)),
                    );
                }
            } else if repaint {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let armed = with_state_mut(|state| {
                state.hide_header_tooltip();
                if state.header_action_at(x, y).is_some() || state.header_drag_at(x, y) {
                    return false;
                }
                // Hold the right button and drag to pan; release without
                // moving and the content menu opens instead.
                state.right_press = Some((x, y));
                unsafe {
                    let _ = SetCapture(state.hwnd);
                }
                true
            })
            .unwrap_or(false);
            if armed {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, message, wparam, lparam)
            }
        }
        WM_RBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let action = with_state_mut(|state| {
                state.hide_header_tooltip();
                if state.dragging.take().is_some() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    return 1u8;
                }
                if state.right_press.take().is_some() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    return 2u8;
                }
                0u8
            })
            .unwrap_or(0);
            match action {
                1 => return LRESULT(0),
                2 => {
                    with_state_mut(State::show_content_menu);
                    return LRESULT(0);
                }
                _ => {}
            }
            let show_menu =
                with_state_mut(|state| state.header_drag_at(x, y) && state.path.is_some())
                    .unwrap_or(false);
            if show_menu {
                with_state_mut(State::show_header_menu);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;

            let was_scrollbar_drag = with_state_mut(|state| {
                if state.pdf_scroll_drag.take().is_some() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if was_scrollbar_drag {
                return LRESULT(0);
            }

            let package_click = with_state_mut(|state| {
                let Content::PluginPackage { summary, .. } = &state.content else {
                    return false;
                };
                if summary.installed {
                    return false;
                }
                let button = state.package_button;
                x >= button.left && x < button.right && y >= button.top && y < button.bottom
            })
            .unwrap_or(false);
            if package_click {
                with_state_mut(State::install_package);
                return LRESULT(0);
            }

            // Folder grid: a plain click on a cell falls through to the
            // existing click-to-open row handler below.
            let folder_gesture = with_state_mut(|state| {
                if !matches!(state.content, Content::Folder { .. }) {
                    return 0u8;
                }
                if let Some(press) = state.folder_press.take() {
                    let inside = state.rows.iter().any(|row| {
                        row.index == press.index
                            && x >= row.left
                            && x < row.right
                            && y >= row.top
                            && y < row.bottom
                    });
                    return if inside { 0 } else { 1 };
                }
                0u8
            })
            .unwrap_or(0);
            if folder_gesture == 1 {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }

            let was_image_drag = with_state_mut(|state| {
                if state
                    .image_selection
                    .is_some_and(|selection| selection.dragging)
                {
                    state.finish_image_selection();
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    return true;
                }
                false
            })
            .unwrap_or(false);
            if was_image_drag {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }

            // Releasing a PDF left-button gesture: a drag keeps the marquee's
            // selection (the box itself disappears), a plain click selects
            // a glyph/word/line or an embedded image.
            let was_pdf = with_state_mut(|state| {
                let Some(mut marquee) = state.pdf_marquee.take() else {
                    return false;
                };
                if marquee.dragging {
                    if let Some(point) = state.pdf_page_point_clamped(marquee.page, x, y) {
                        marquee.current = point;
                        state.pdf_content = state.pdf_selection_for_marquee(&marquee);
                    }
                } else if let Some(index) = state.pdf_glyph_at(x, y) {
                    let count = state.last_click.map(|(_, _, _, c)| c).unwrap_or(1);
                    let (anchor, focus) = match count {
                        2 => state.pdf_word_at(index).unwrap_or((index, index)),
                        3 => state.pdf_line_at(index).unwrap_or((index, index)),
                        _ => (index, index),
                    };
                    let glyphs: Vec<usize> = state
                        .pdf_text
                        .as_ref()
                        .map(|text| {
                            let total = text.glyphs.len();
                            if total == 0 {
                                Vec::new()
                            } else {
                                let lo = anchor.min(focus).min(total - 1);
                                let hi = anchor.max(focus).min(total - 1);
                                (lo..=hi).collect()
                            }
                        })
                        .unwrap_or_default();
                    if glyphs.is_empty() {
                        state.pdf_content = None;
                    } else {
                        state.pdf_content = Some(PdfContentSelection {
                            page: marquee.page,
                            glyphs,
                            images: Vec::new(),
                            marquee_rect: None,
                        });
                    }
                } else if let Some((page, index)) = state.pdf_image_at(x, y) {
                    state.pdf_content = Some(PdfContentSelection {
                        page,
                        glyphs: Vec::new(),
                        images: vec![index],
                        marquee_rect: None,
                    });
                } else {
                    state.pdf_content = None;
                }
                unsafe {
                    let _ = ReleaseCapture();
                }
                true
            })
            .unwrap_or(false);
            if was_pdf {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }

            // Finishing a text drag ends the selection gesture, not a folder row
            // click.
            let was_text_drag = with_state_mut(|state| {
                if let Some(selection) = state.selection.as_mut() {
                    if selection.dragging {
                        selection.dragging = false;
                        unsafe {
                            let _ = ReleaseCapture();
                        }
                        return true;
                    }
                }
                false
            })
            .unwrap_or(false);
            if was_text_drag {
                return LRESULT(0);
            }

            // A click that ends a drag belongs to the pan, not to a folder row.
            let was_dragging = with_state_mut(|state| {
                if state.dragging.take().is_some() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if was_dragging {
                return LRESULT(0);
            }

            let action = with_state(|state| {
                state
                    .rows
                    .iter()
                    .find(|row| x >= row.left && x < row.right && y >= row.top && y < row.bottom)
                    .map(|row| row.action.clone())
            })
            .flatten();

            match action {
                Some(RowAction::Enter(name)) => {
                    with_state_mut(|state| {
                        if matches!(state.content, Content::Archive { .. }) {
                            state.archive_enter(&name);
                        } else {
                            state.enter(&name);
                        }
                    });
                }
                Some(RowAction::Open(name)) => {
                    with_state_mut(|state| {
                        if matches!(state.content, Content::Archive { .. }) {
                            state.archive_open(&name);
                        } else {
                            state.open(&name);
                        }
                    });
                }
                None => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                LOADING_TIMER_ID => {
                    with_state_mut(|state| {
                        unsafe {
                            let _ = KillTimer(Some(state.hwnd), LOADING_TIMER_ID);
                        }
                        if matches!(state.content, Content::Loading) {
                            // If the preview was kept hidden waiting for the
                            // first content size, now is when the loading
                            // window becomes visible.
                            state.loading_since = Some(Instant::now() - LOADING_NOTICE_DELAY);
                            state.present();
                        }
                    });
                }
                SELECTION_TIMER_ID => selection_tick(),
                TOOLTIP_TIMER_ID => {
                    with_state_mut(State::on_header_tooltip_timer);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with_state_mut(|state| {
                state.pdf_marquee = None;
            });
            LRESULT(0)
        }
        WM_ACTIVATE => {
            // LOWORD is WA_INACTIVE when the window loses the foreground.
            let state = (wparam.0 as u32) & 0xFFFF;
            with_state_mut(|slot| {
                if state != 0 {
                    slot.activated_at = Some(Instant::now());
                    return;
                }

                if crate::config::keep_open() || slot.pinned || slot.topmost {
                    slot.activated_at = None;
                    return;
                }
                let settled = slot
                    .activated_at
                    .map(|at| at.elapsed().as_millis() > FOCUS_GRACE_MS)
                    .unwrap_or(false);
                let foreground = unsafe { GetForegroundWindow() };
                if !settled || foreground == slot.hwnd || foreground.0.is_null() {
                    return;
                }
                if crate::hook::is_explorer_window(foreground)
                    || crate::selection::is_file_manager_window(foreground)
                {
                    // Clicking back to Explorer resumes following its selection
                    // instead of treating that as "clicked away".
                    slot.source = Some(foreground.0 as isize);
                    slot.activated_at = None;
                    slot.start_selection_timer();
                    return;
                }
                if office_attaching(slot)
                    || slot.office_host.is_some()
                        && (foreground.0.is_null() || foreground_is_hosted_office(foreground))
                {
                    return;
                }
                slot.close_preview();
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let key = wparam.0 as u16;
            with_state_mut(State::hide_header_tooltip);
            if key == VK_ESCAPE.0 || key == crate::config::trigger_vk() {
                hide();
            } else if key == VK_RETURN.0 {
                with_state_mut(State::open_default);
            } else if key == VK_F11.0 {
                with_state_mut(State::toggle_fullscreen);
            } else if key == VK_LEFT.0 {
                // The preview only owns the arrow keys for a multi-selection.
                // Once a single-file preview has focus (e.g. the user clicked
                // in it), arrows must not swap to a neighbouring file.
                with_state_mut(|state| {
                    if crate::config::arrow_nav() && state.batch.len() > 1 {
                        state.step(-1);
                    }
                });
            } else if key == VK_RIGHT.0 {
                with_state_mut(|state| {
                    if crate::config::arrow_nav() && state.batch.len() > 1 {
                        state.step(1);
                    }
                });
            } else if key == VK_BACK.0 {
                // Backspace is the keyboard equivalent of the mouse back
                // button: walk to the previous folder/file or archive folder.
                with_state_mut(State::go_back);
            } else if key == VK_PRIOR.0 || key == VK_NEXT.0 {
                // In a PDF the page keys turn pages; in text they scroll.
                let delta = if key == VK_PRIOR.0 { -1 } else { 1 };
                let paged = with_state_mut(|state| {
                    if state.pdf_doc.is_some() {
                        let area = state.image_view_area();
                        let viewport = (area.bottom - area.top).max(1);
                        state.scroll_pdf_by(delta * (viewport - scale(48, state.dpi())).max(1));
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if !paged {
                    with_state_mut(|state| state.scroll_by_key(key));
                }
            } else if [VK_UP.0, VK_DOWN.0, VK_HOME.0, VK_END.0].contains(&key) {
                with_state_mut(|state| state.scroll_by_key(key));
            } else if [VK_C.0, VK_A.0, VK_E.0, VK_P.0].contains(&key) {
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                if ctrl && shift {
                    if key == VK_C.0 {
                        with_state_mut(|state| {
                            state.copy_current_path();
                            unsafe {
                                let _ = InvalidateRect(Some(state.hwnd), None, false);
                            }
                        });
                    } else if key == VK_E.0 {
                        with_state_mut(|state| {
                            if let Some(path) = state.path.clone() {
                                crate::shell::reveal_in_explorer(&path);
                            }
                        });
                    } else if key == VK_P.0 {
                        with_state_mut(|state| {
                            state.toggle_pin();
                            unsafe {
                                let _ = InvalidateRect(Some(state.hwnd), None, false);
                            }
                        });
                    }
                } else if ctrl && (key == VK_C.0 || key == VK_A.0) {
                    with_state_mut(|state| {
                        if key == VK_A.0 {
                            state.select_all();
                        } else {
                            state.copy_selection();
                        }
                        unsafe {
                            let _ = InvalidateRect(Some(state.hwnd), None, false);
                        }
                    });
                }
            } else if key == VK_F.0 {
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                if ctrl {
                    with_state_mut(State::open_find);
                }
            } else if key == 0x30 || key == 0x31 {
                // `0` fits the picture to the window, `1` shows it at 100%.
                let fit = key == 0x30;
                with_state_mut(|state| {
                    state.set_zoom(fit);
                    unsafe {
                        let _ = InvalidateRect(Some(state.hwnd), None, false);
                    }
                });
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            hide();
            LRESULT(0)
        }
        MSG_TOGGLE => {
            toggle_selection(GetForegroundWindow());
            LRESULT(0)
        }
        MSG_BRIDGE => {
            handle_bridge_result();
            LRESULT(0)
        }
        MSG_CLOSE => {
            hide();
            LRESULT(0)
        }
        MSG_NAV => {
            if crate::config::arrow_nav() {
                let delta = wparam.0 as isize as i32;
                with_state_mut(|state| state.step(delta));
            }
            LRESULT(0)
        }
        MSG_PDF_PAGE => {
            with_state_mut(State::on_pdf_pages_ready);
            LRESULT(0)
        }
        MSG_FOLDER_THUMB => {
            with_state_mut(State::on_folder_thumbs_ready);
            LRESULT(0)
        }
        MSG_OFFICE_MENU => {
            with_state_mut(State::show_office_menu);
            LRESULT(0)
        }
        MSG_OFFICE_GALLERY => {
            with_state_mut(State::open_office_gallery);
            LRESULT(0)
        }
        MSG_RENDERED => {
            with_state_mut(State::apply_pending);
            // Paint outside the state borrow: repainting synchronously from
            // inside `apply_pending` would see the borrowed state and draw only
            // the empty canvas.
            let detached_visible = with_state(|state| {
                state.detached
                    && !state.hwnd.0.is_null()
                    && unsafe { IsWindowVisible(state.hwnd).as_bool() }
            })
            .unwrap_or(false);
            if detached_visible {
                // Paint first, then take focus, then tell the resident window
                // to hide. On Windows 11 DWM will otherwise briefly show the
                // unpainted frame and its border around the handoff window.
                repaint_now(hwnd);
                let activate = with_state_mut(|state| {
                    if state.detached && !state.detached_activated {
                        state.detached_activated = true;
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if activate {
                    activate_preview(hwnd);
                }
                // Tell the resident window this replacement has painted its
                // first frame so it can hide itself; it kept the preview alive
                // (and pinned) until now, without waiting on this thread.
                let parent = with_state_mut(|state| std::mem::replace(&mut state.detach_parent, 0))
                    .unwrap_or(0);
                if parent != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(parent as *mut c_void)),
                            MSG_DETACHED_READY,
                            WPARAM(hwnd.0 as usize),
                            LPARAM(0),
                        );
                    }
                }
            }
            LRESULT(0)
        }
        MSG_DETACHED_READY => {
            let hide =
                with_state(|state| state.awaiting_detach && !state.detached).unwrap_or(false);
            if hide {
                with_state_mut(State::close_preview);
                crate::log::write("固定预览已分离为独立窗口，原窗口隐藏");
            }
            LRESULT(0)
        }
        MSG_FIND_OPEN => {
            with_state_mut(State::open_find);
            LRESULT(0)
        }
        MSG_FIND_CLOSE => {
            with_state_mut(State::close_find);
            LRESULT(0)
        }
        MSG_FIND_STEP => {
            let delta = wparam.0 as isize as i32;
            with_state_mut(|state| state.step_find(delta));
            LRESULT(0)
        }
        MSG_OPEN => {
            with_state_mut(State::open_default);
            LRESULT(0)
        }
        MSG_FULLSCREEN => {
            with_state_mut(State::toggle_fullscreen);
            LRESULT(0)
        }
        MSG_FIND_RESULT => {
            with_state_mut(State::on_pdf_find_result);
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let device = HDC(wparam.0 as *mut c_void);
            let palette = theme::current();
            unsafe {
                SetTextColor(device, palette.body_fg);
                SetBkColor(device, palette.code_bg);
            }
            edit_background_brush(palette.code_bg)
        }
        crate::tray::WM_TRAY => {
            crate::tray::handle_message(hwnd, lparam);
            LRESULT(0)
        }
        WM_COMMAND => {
            let low = wparam.0 & 0xFFFF;
            let high = (wparam.0 >> 16) & 0xFFFF;
            if low == ID_FIND_EDIT && high == EN_CHANGE as usize {
                let text = edit_text(find_edit());
                with_state_mut(|state| state.on_find_changed(text));
                return LRESULT(0);
            }

            match low {
                crate::tray::ID_QUIT => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                crate::tray::ID_SETTINGS => crate::settings::open(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            uninstall_office_wheel_hook();
            crate::tray::remove(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            // Windows switched between light and dark: only relevant while the
            // preview is following the system setting rather than a one-off
            // title-bar override.
            let overridden = with_state(|state| state.theme_override.is_some()).unwrap_or(false);
            if !overridden
                && crate::config::current().theme == Theme::System
                && crate::theme::apply(Theme::System)
            {
                repaint_now(hwnd);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

/// Repaints the preview at once if it is on screen: the settings window calls
/// this after a theme change so a preview behind it does not keep the old
/// colours until the next message.
pub fn refresh() {
    let hwnd = hwnd();
    if !hwnd.0.is_null() && is_visible() {
        repaint_now(hwnd);
    }
}

/// Repaints at once instead of waiting for the next paint message: a theme
/// change that lands a frame late looks like a glitch.
fn repaint_now(hwnd: HWND) {
    unsafe {
        let _ = RedrawWindow(
            Some(hwnd),
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_UPDATENOW,
        );
    }
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut paint_struct = PAINTSTRUCT::default();
        let device = BeginPaint(hwnd, &mut paint_struct);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let width = client.right - client.left;
        let height = client.bottom - client.top;
        if width > 0 && height > 0 {
            // Paint the whole frame off-screen and blit it in one go. Drawing
            // straight to the window made hover changes on the title card
            // flash the entire preview.
            let memory = CreateCompatibleDC(Some(device));
            let bitmap = CreateCompatibleBitmap(device, width, height);
            let old = SelectObject(memory, HGDIOBJ(bitmap.0));
            draw_client(hwnd, memory);
            let _ = BitBlt(device, 0, 0, width, height, Some(memory), 0, 0, SRCCOPY);
            SelectObject(memory, old);
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(memory);
        }
        let _ = EndPaint(hwnd, &paint_struct);
    }
}

/// Draws the whole client area into `device`. `WM_PAINT` is one caller; the
/// other is `WM_PRINTCLIENT`, which is what `PrintWindow` sends - answering it
/// lets window thumbnails and screenshot tools see the content even while the
/// window is covered.
fn draw_client(hwnd: HWND, device: HDC) {
    unsafe {
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        fill(device, &client, theme::current().canvas);

        with_state_mut(|state| {
            if matches!(state.content, Content::Empty) {
                return;
            }
            let dpi = GetDpiForWindow(hwnd).max(96);
            let palette = theme::current();

            let pinned = state.is_pinned();
            let can_back = !state.history_back.is_empty();
            let (title_rect, meta_rect) = draw_header(
                device,
                &client,
                dpi,
                &state.title,
                &state.meta,
                &state.fonts,
                &mut state.header_actions,
                state.header_hover,
                pinned,
                state.topmost,
                can_back,
            );
            state.header_title_rect = title_rect;
            state.header_meta_rect = meta_rect;

            // Everything below the title card lives inside one rounded white
            // card; clipping to the rounded region keeps hover rows, the find
            // bar and zoomed images from spilling past the card border.
            let card = card_rect(&client, dpi);
            let radius = scale(12, dpi).max(1);
            fill_round_rect(device, &card, radius, palette.background);
            let saved = SaveDC(device);
            let region = CreateRoundRectRgn(
                card.left,
                card.top,
                card.right + 1,
                card.bottom + 1,
                radius * 2,
                radius * 2,
            );
            let _ = SelectClipRgn(device, Some(region));

            let full_area = content_area(&client, dpi);
            let fonts = state.fonts;
            let body_font = fonts.body;
            let mono_font = fonts.mono;
            let grid_font = fonts.grid;
            let selection = state.selection.as_ref().map(Selection::ordered);

            // The find bar takes a strip off the bottom of the content area
            // while it is open, so the last line is never hidden behind it.
            let find_open = state.find.is_some()
                && (matches!(state.content, Content::Text { .. }) || state.pdf.is_some());
            let find_marks = state.find.as_ref().map(|find| FindMarks {
                matches: &find.matches,
                current: find.current,
            });
            let bar = find_bar_rect(&full_area, dpi);
            let area = if find_open {
                RECT {
                    bottom: (bar.top - scale(6, dpi)).max(full_area.top),
                    ..full_area
                }
            } else {
                full_area
            };
            // Folder and archive listings sit inside the content card with a
            // comfortable gutter instead of hugging its border.
            let list_area = RECT {
                left: area.left + scale(14, dpi),
                top: area.top + scale(8, dpi),
                right: (area.right - scale(14, dpi)).max(area.left + scale(14, dpi) + 1),
                bottom: (area.bottom - scale(8, dpi)).max(area.top + scale(8, dpi) + 1),
            };

            if matches!(state.content, Content::Pdf) {
                state.paint_pdf(device, &area, &fonts, dpi);
            } else {
                match &mut state.content {
                    Content::Pdf => {}
                    Content::Empty => {}
                    Content::Loading => {
                        if state
                            .loading_since
                            .is_some_and(|at| at.elapsed() >= LOADING_NOTICE_DELAY)
                        {
                            let loading_text = state.loading_text.clone();
                            draw_centered(
                                device,
                                &area,
                                &loading_text,
                                &fonts,
                                theme::current().dim_fg,
                            );
                        }
                    }
                    Content::Message(text) => {
                        draw_centered(device, &area, text, &fonts, theme::current().dim_fg)
                    }
                    Content::Text { body, style } if *style == TextStyle::Markdown => {
                        draw_markdown(
                            device,
                            &area,
                            dpi,
                            body,
                            &fonts,
                            &mut state.rich,
                            &mut state.scroll,
                            selection,
                            find_marks,
                        )
                    }
                    Content::Text { body, style } => draw_text(
                        device,
                        &area,
                        dpi,
                        body,
                        *style,
                        body_font,
                        mono_font,
                        grid_font,
                        &mut state.text,
                        &mut state.scroll,
                        selection,
                        find_marks,
                    ),
                    Content::Image {
                        bgra,
                        alpha_bitmap,
                        transparent,
                        width,
                        height,
                    } => {
                        draw_image(
                            device,
                            &area,
                            bgra,
                            alpha_bitmap.as_ref(),
                            *transparent,
                            *width,
                            *height,
                            state.zoom,
                            state.pan,
                            dpi,
                        );
                        let (frame_x, frame_y, draw_w, draw_h) =
                            image_frame(&area, *width, *height, state.zoom, state.pan);
                        draw_image_selection_overlay(
                            device,
                            &area,
                            frame_x,
                            frame_y,
                            draw_w,
                            draw_h,
                            *width,
                            *height,
                            state.image_selection,
                            dpi,
                        );
                    }
                    Content::Folder {
                        entries,
                        total,
                        folders,
                        files,
                        bytes,
                        stats_complete,
                    } => {
                        let rows = draw_folder(
                            device,
                            &list_area,
                            dpi,
                            entries,
                            *total,
                            *folders,
                            *files,
                            *bytes,
                            *stats_complete,
                            &state.folder_thumbs,
                            &fonts,
                            state.hover,
                            &mut state.scroll,
                        );
                        state.rows = rows;
                    }
                    Content::Archive {
                        entries,
                        total,
                        bytes,
                    } => {
                        let rows = draw_archive(
                            device,
                            &list_area,
                            dpi,
                            entries,
                            *total,
                            *bytes,
                            &state.archive_parts,
                            &fonts,
                            state.hover,
                        );
                        state.rows = rows;
                    }
                    Content::PluginPackage { summary, status } => {
                        let button = draw_plugin_package(
                            device,
                            &area,
                            dpi,
                            summary,
                            status.as_ref(),
                            &fonts,
                        );
                        state.package_button = button;
                    }
                    // The plugin's own child window covers this area.
                    Content::Child => {}
                }
            }

            if matches!(state.content, Content::Text { .. }) {
                if let Some(bar) = state.text_scrollbar() {
                    fill_round_rect(device, &bar.track, scale(4, dpi), palette.header_bg);
                    fill_round_rect(device, &bar.thumb, scale(4, dpi), palette.dim_fg);
                }
            }

            if find_open {
                if let Some(find) = state.find.as_ref() {
                    let (count, current, searching) = if state.pdf.is_some() {
                        (find.pdf_matches.len(), find.current, find.pdf_searching)
                    } else {
                        (find.matches.len(), find.current, false)
                    };
                    draw_find_bar(
                        device,
                        &bar,
                        dpi,
                        &fonts,
                        &find.query,
                        count,
                        current,
                        searching,
                    );
                }
            }

            if saved != 0 {
                let _ = RestoreDC(device, saved);
            }
            let _ = DeleteObject(HGDIOBJ(region.0));
            stroke_round_rect(device, &card, radius, palette.rule);
        });
    }
}

fn syntax_color(palette: &theme::Palette, kind: TokenKind) -> COLORREF {
    match kind {
        TokenKind::Plain => palette.body_fg,
        TokenKind::Keyword => palette.syn_keyword,
        TokenKind::Type => palette.syn_type,
        TokenKind::String => palette.syn_string,
        TokenKind::Comment => palette.syn_comment,
        TokenKind::Number => palette.syn_number,
        TokenKind::Function => palette.syn_function,
    }
}

unsafe fn fill(hdc: HDC, rect: &RECT, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    FillRect(hdc, rect, brush);
    let _ = DeleteObject(HGDIOBJ(brush.0));
}

unsafe fn fill_round_rect(hdc: HDC, rect: &RECT, radius: i32, color: COLORREF) {
    crate::paint::fill_round_rect(hdc, rect, radius, color);
}

unsafe fn stroke_round_rect(hdc: HDC, rect: &RECT, radius: i32, color: COLORREF) {
    crate::paint::stroke_round_rect(hdc, rect, radius, 1.0, color);
}

/// Background brush handed back for `WM_CTLCOLOREDIT`, cached per colour so
/// repeated paints do not leak GDI objects.
unsafe fn edit_background_brush(color: COLORREF) -> LRESULT {
    EDIT_BRUSH.with(|cell| {
        let (cached, handle) = cell.get();
        if cached == color.0 && handle != 0 {
            return LRESULT(handle);
        }
        if handle != 0 {
            let _ = DeleteObject(HGDIOBJ(handle as *mut c_void));
        }
        let brush = CreateSolidBrush(color);
        let handle = brush.0 as isize;
        cell.set((color.0, handle));
        LRESULT(handle)
    })
}

unsafe fn text_out(
    hdc: HDC,
    text: &str,
    rect: &mut RECT,
    font: HFONT,
    color: COLORREF,
    flags: DRAW_TEXT_FORMAT,
) -> i32 {
    if font.0.is_null() || text.is_empty() {
        return 0;
    }

    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, color);

    let mut units: Vec<u16> = text.encode_utf16().collect();
    let height = DrawTextW(hdc, &mut units, rect, flags);

    SelectObject(hdc, previous);
    height
}

/// The find bar drawn along the bottom of the content area. The input box is
/// a real child window placed inside it; this paints the frame and the status
/// on either side of that box.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_find_bar(
    hdc: HDC,
    bar: &RECT,
    dpi: u32,
    fonts: &Fonts,
    query: &str,
    count: usize,
    current: usize,
    searching: bool,
) {
    let palette = theme::current();
    fill_round_rect(hdc, bar, scale(10, dpi), palette.header_bg);
    stroke_round_rect(hdc, bar, scale(10, dpi), palette.rule);

    let mut label = RECT {
        left: bar.left + scale(12, dpi),
        top: bar.top,
        right: bar.left + scale(60, dpi),
        bottom: bar.bottom,
    };
    text_out(
        hdc,
        "查找",
        &mut label,
        fonts.body,
        palette.dim_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );

    let status = if query.trim().is_empty() {
        String::new()
    } else if searching && count == 0 {
        "搜索中…".to_string()
    } else if count == 0 {
        "无结果".to_string()
    } else {
        format!("{}/{}", current + 1, count)
    };
    if !status.is_empty() {
        let mut rect = RECT {
            left: bar.right - scale(74, dpi),
            top: bar.top,
            right: bar.right - scale(10, dpi),
            bottom: bar.bottom,
        };
        let color = if count == 0 {
            palette.dim_fg
        } else {
            palette.accent
        };
        text_out(
            hdc,
            &status,
            &mut rect,
            fonts.body,
            color,
            DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
    }
}

/// Short label for the blue file-type badge in the title card.
fn badge_label(title: &str, meta: &str) -> String {
    if meta.starts_with("文件夹") {
        return "DIR".to_string();
    }
    if let Some(extension) = Path::new(title).extension().and_then(|ext| ext.to_str()) {
        let upper = extension.to_ascii_uppercase();
        let mapped = match upper.as_str() {
            "JPEG" | "JPG" => "JPG",
            "MARKDOWN" | "MDOWN" => "MD",
            "DOCX" | "DOC" => "DOC",
            "XLSX" | "XLS" => "XLS",
            "PPTX" | "PPT" => "PPT",
            "TORRENT" => "BT",
            "HTML" | "HTM" | "MHTML" => "WEB",
            "MP4" | "MKV" | "MOV" | "M4V" | "AVI" | "WEBM" => "VID",
            "MP3" | "WAV" | "FLAC" | "M4A" | "AAC" | "OGG" | "OPUS" => "AUD",
            _ => upper.as_str(),
        };
        if !mapped.is_empty()
            && mapped.len() <= 4
            && mapped.chars().all(|ch| ch.is_ascii_alphanumeric())
        {
            return mapped.to_string();
        }
    }
    let kind = meta.split(" · ").next().unwrap_or("");
    match kind {
        "图片" => "IMG",
        "表格" => "XLS",
        "文本" => "TXT",
        "代码" => "<>",
        "网页" => "WEB",
        "种子" => "BT",
        "PDF" => "PDF",
        "设计稿" => "AI",
        "Word 文档" => "DOC",
        "幻灯片" => "PPT",
        "压缩包" => "ZIP",
        "视频" => "VID",
        "音频" => "AUD",
        "快捷方式" => "LNK",
        "字体" => "TTF",
        "程序" => "EXE",
        _ => "P",
    }
    .to_string()
}

/// Bold left-pointing arrow for the title-card back chip. Drawn as strokes
/// instead of a font glyph so it stays thick and readable at every DPI.
unsafe fn draw_back_arrow(hdc: HDC, rect: &RECT, dpi: u32, color: COLORREF) {
    let cx = ((rect.left + rect.right) as f32) / 2.0;
    let cy = ((rect.top + rect.bottom) as f32) / 2.0;
    let half = scale(10, dpi) as f32;
    let head = scale(8, dpi) as f32;
    let width = (scale(34, dpi) as f32) / 10.0;
    let tip = cx - half;
    let tail = cx + half;
    crate::paint::stroke_line(hdc, tail, cy, tip, cy, width, color);
    crate::paint::stroke_line(hdc, tip, cy, tip + head, cy - head, width, color);
    crate::paint::stroke_line(hdc, tip, cy, tip + head, cy + head, width, color);
}

/// Draws the sun (current dark -> switch to day) or crescent moon (current
/// light -> switch to night) inside the theme button.
unsafe fn draw_theme_icon(
    hdc: HDC,
    rect: &RECT,
    dpi: u32,
    dark: bool,
    color: COLORREF,
    background: COLORREF,
) {
    let width = (rect.right - rect.left) as f32;
    let height = (rect.bottom - rect.top) as f32;
    let radius = width.min(height) / 2.0;
    if radius <= 0.0 {
        return;
    }
    let cx = (rect.left + rect.right) as f32 / 2.0;
    let cy = (rect.top + rect.bottom) as f32 / 2.0;

    if dark {
        // Sun: filled core and eight round-capped rays.
        let core = radius * 0.42;
        crate::paint::fill_ellipse(
            hdc,
            &RECT {
                left: (cx - core).round() as i32,
                top: (cy - core).round() as i32,
                right: (cx + core).round() as i32,
                bottom: (cy + core).round() as i32,
            },
            color,
        );
        let inner = radius * 0.66;
        let outer = radius * 0.98;
        let stroke = scale(1, dpi).max(1) as f32;
        for step in 0..8 {
            let angle = step as f32 * std::f32::consts::PI / 4.0;
            let (sin, cos) = angle.sin_cos();
            crate::paint::stroke_line(
                hdc,
                cx + cos * inner,
                cy + sin * inner,
                cx + cos * outer,
                cy + sin * outer,
                stroke,
                color,
            );
        }
    } else {
        // Crescent: draw the full disc, then carve the lit side with the
        // button's own fill colour.
        let disc = radius * 0.94;
        crate::paint::fill_ellipse(
            hdc,
            &RECT {
                left: (cx - disc - radius * 0.08).round() as i32,
                top: (cy - disc).round() as i32,
                right: (cx + disc - radius * 0.08).round() as i32,
                bottom: (cy + disc).round() as i32,
            },
            color,
        );
        let cut = radius * 0.86;
        let cut_x = cx + radius * 0.34;
        let cut_y = cy - radius * 0.22;
        crate::paint::fill_ellipse(
            hdc,
            &RECT {
                left: (cut_x - cut).round() as i32,
                top: (cut_y - cut).round() as i32,
                right: (cut_x + cut).round() as i32,
                bottom: (cut_y + cut).round() as i32,
            },
            background,
        );
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_header(
    hdc: HDC,
    client: &RECT,
    dpi: u32,
    title: &str,
    meta: &str,
    fonts: &Fonts,
    actions: &mut Vec<(HeaderAction, RECT)>,
    hover: Option<HeaderAction>,
    pinned: bool,
    topmost: bool,
    can_back: bool,
) -> (RECT, RECT) {
    let palette = theme::current();
    let pad = scale(12, dpi);
    let card = RECT {
        left: pad,
        top: scale(10, dpi),
        right: (client.right - pad).max(pad + 1),
        bottom: (header_height(dpi) - scale(2, dpi)).max(scale(10, dpi) + 1),
    };
    let radius = scale(12, dpi);
    fill_round_rect(hdc, &card, radius, palette.background);
    stroke_round_rect(hdc, &card, radius, palette.rule);

    let chip_size = scale(38, dpi);
    let chip_top = card.top + ((card.bottom - card.top) - chip_size) / 2;
    let chip = RECT {
        left: card.left + scale(12, dpi),
        top: chip_top,
        right: card.left + scale(12, dpi) + chip_size,
        bottom: chip_top + chip_size,
    };
    actions.clear();
    let back_hover = hover == Some(HeaderAction::Back);
    let chip_bg = if can_back && back_hover {
        palette.header_bg
    } else {
        ACCENT_FILL
    };
    fill_round_rect(hdc, &chip, scale(10, dpi), chip_bg);
    if can_back && back_hover {
        stroke_round_rect(hdc, &chip, scale(10, dpi), palette.rule);
    }
    let badge = badge_label(title, meta);
    let chip_fg = if can_back && back_hover {
        palette.body_fg
    } else {
        COLORREF(0x00FF_FFFF)
    };
    if can_back {
        draw_back_arrow(hdc, &chip, dpi, chip_fg);
    } else {
        let mut chip_rect = chip;
        text_out(
            hdc,
            &badge,
            &mut chip_rect,
            fonts.bold,
            chip_fg,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
    }
    if can_back {
        actions.push((HeaderAction::Back, chip));
    }

    let text_left = chip.right + scale(12, dpi);
    let mut right_bound = card.right - scale(14, dpi);

    // Quick actions on the right edge of the title card, left to right:
    // open with the system default app, one-off theme toggle, topmost, and
    // pin (becomes minimize once pinned). Text labels next to the sun/moon
    // glyph are easier to read than mystery icons.
    let button_height = scale(28, dpi);
    let button_pad = scale(9, dpi);
    let button_gap = scale(6, dpi);
    let button_top = card.top + ((card.bottom - card.top) - button_height) / 2;
    let dark = crate::theme::is_dark();
    let items: [(HeaderAction, &str, bool); 4] = [
        (HeaderAction::Open, "打开", false),
        (
            HeaderAction::ThemeToggle,
            if dark { "日间" } else { "夜间" },
            true,
        ),
        (HeaderAction::TopMost, "置顶", false),
        (
            HeaderAction::Pin,
            if pinned { "最小化" } else { "固定" },
            false,
        ),
    ];
    let icon_size = scale(14, dpi);
    let icon_gap = scale(4, dpi);
    let pin_width = measure(hdc, "最小化", fonts.body);
    let widths: Vec<i32> = items
        .iter()
        .map(|(action, label, has_icon)| {
            // Reserve the widest label ("最小化") for the pin button even
            // while it reads "固定", so toggling pin never shifts the buttons
            // to its left.
            let label_width = if matches!(action, HeaderAction::Pin) {
                pin_width
            } else {
                measure(hdc, label, fonts.body)
            };
            label_width + button_pad * 2 + if *has_icon { icon_size + icon_gap } else { 0 }
        })
        .collect();
    let actions_width: i32 = widths.iter().sum::<i32>() + button_gap * (items.len() as i32 - 1);
    let mut bx = right_bound - actions_width;
    for ((action, label, has_icon), width) in items.into_iter().zip(widths) {
        let rect = RECT {
            left: bx,
            top: button_top,
            right: bx + width,
            bottom: button_top + button_height,
        };
        let active = match action {
            HeaderAction::Back => false,
            HeaderAction::Open => false,
            HeaderAction::Pin => false,
            HeaderAction::TopMost => topmost,
            HeaderAction::ThemeToggle => false,
        };
        let is_hover = hover == Some(action);
        let button_bg = if is_hover {
            palette.header_bg
        } else {
            palette.background
        };
        if active {
            fill_round_rect(hdc, &rect, scale(8, dpi), ACCENT_FILL);
        } else {
            if is_hover {
                fill_round_rect(hdc, &rect, scale(8, dpi), palette.header_bg);
            }
            stroke_round_rect(hdc, &rect, scale(8, dpi), palette.rule);
        }
        let color = if active {
            COLORREF(0x00FF_FFFF)
        } else {
            palette.body_fg
        };
        if has_icon {
            let icon_rect = RECT {
                left: rect.left + button_pad,
                top: rect.top + (button_height - icon_size) / 2,
                right: rect.left + button_pad + icon_size,
                bottom: rect.top + (button_height + icon_size) / 2,
            };
            draw_theme_icon(hdc, &icon_rect, dpi, dark, color, button_bg);
            let mut label_rect = RECT {
                left: icon_rect.right + icon_gap,
                right: rect.right - button_pad,
                ..rect
            };
            text_out(
                hdc,
                label,
                &mut label_rect,
                fonts.body,
                color,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
        } else {
            let mut label_rect = rect;
            text_out(
                hdc,
                label,
                &mut label_rect,
                fonts.body,
                color,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
        }
        actions.push((action, rect));
        bx += width + button_gap;
    }
    right_bound -= actions_width + scale(8, dpi);

    let title_top = card.top + scale(6, dpi);
    let mut title_hit = RECT {
        left: text_left,
        top: title_top,
        right: right_bound.max(text_left + scale(40, dpi)),
        bottom: title_top + scale(24, dpi),
    };
    let mut title_rect = title_hit;
    let title_display = clamp_header_text(title, HEADER_TITLE_MAX_CHARS);
    text_out(
        hdc,
        &title_display,
        &mut title_rect,
        fonts.title,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let mut meta_hit = RECT::default();
    if !meta.is_empty() {
        meta_hit = RECT {
            left: text_left,
            top: title_top + scale(22, dpi),
            right: right_bound.max(text_left + scale(40, dpi)),
            bottom: (card.bottom - scale(5, dpi)).max(title_top + scale(38, dpi)),
        };
        // Keep the title/meta hover regions disjoint even though their text
        // rows are packed tightly together.
        title_hit.bottom = meta_hit.top.max(title_hit.top + 1);
        let mut meta_rect = meta_hit;
        let meta_display = clamp_header_text(meta, HEADER_META_MAX_CHARS);
        text_out(
            hdc,
            &meta_display,
            &mut meta_rect,
            fonts.body,
            palette.dim_fg,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
    (title_hit, meta_hit)
}

/// Draws the text preview: wrapped lines inside the content area, with a line
/// gutter for source code and a thin scroll indicator when the file overflows.
///
/// This used to be a read-only `EDIT` child. The control has no padding, no
/// measure of its own, and drops word wrap as soon as `EM_SETRECT` sets a
/// formatting rectangle, so a long paragraph ran off the right edge. Wrapping
/// against the real text metrics costs a few calls and gives full control.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_text(
    hdc: HDC,
    area: &RECT,
    dpi: u32,
    body: &str,
    style: TextStyle,
    body_font: HFONT,
    mono_font: HFONT,
    grid_font: HFONT,
    cache: &mut Option<TextLines>,
    scroll: &mut i32,
    selection: Option<(DocPos, DocPos)>,
    find: Option<FindMarks<'_>>,
) {
    let pad = scale(TEXT_PADDING, dpi);
    let code_language = match style {
        TextStyle::Code(language) => Some(language),
        _ => None,
    };
    let code = code_language.is_some();
    let font = match style {
        TextStyle::Prose => body_font,
        TextStyle::Code(_) => mono_font,
        TextStyle::Preformatted => grid_font,
        // Markdown has its own path in `draw_markdown`; this is the fallback if
        // it ever reaches the plain renderer.
        TextStyle::Markdown => body_font,
    };
    let gutter = if code { scale(48, dpi) } else { 0 };

    let left = area.left + pad;
    let top = area.top + pad;
    let right = area.right - pad;
    let bottom = area.bottom - pad;
    let width = (right - left - gutter).max(1);
    let viewport = (bottom - top).max(1);

    let stale = cache
        .as_ref()
        .map(|layout| layout.width != width || layout.dpi != dpi || layout.style != style)
        .unwrap_or(true);

    if stale {
        let previous = SelectObject(hdc, HGDIOBJ(font.0));
        let mut metrics = TEXTMETRICW::default();
        let _ = GetTextMetricsW(hdc, &mut metrics);

        let line_height = (metrics.tmHeight + metrics.tmExternalLeading + scale(4, dpi)).max(1);
        let lines = wrap(body, hdc, width, style != TextStyle::Prose);
        let column = if style == TextStyle::Preformatted {
            column_width(hdc, &lines, dpi)
        } else {
            0
        };
        let tokens = code_language
            .map(|language| {
                let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
                highlight::highlight_lines(&texts, language)
            })
            .unwrap_or_default();
        SelectObject(hdc, previous);

        *cache = Some(TextLines {
            width,
            dpi,
            style,
            line_height,
            column,
            lines,
            tokens,
        });
    }

    let Some(layout) = cache.as_ref() else {
        return;
    };

    let total = layout.lines.len() as i32 * layout.line_height;
    *scroll = (*scroll).clamp(0, (total - viewport).max(0));

    let first = (*scroll / layout.line_height).max(0) as usize;
    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    SetBkMode(hdc, TRANSPARENT);

    let digits = layout.lines.len().to_string().len().max(2);
    for (offset, line) in layout.lines.iter().skip(first).enumerate() {
        let index = first + offset;
        let y = top + offset as i32 * layout.line_height - (*scroll % layout.line_height);
        if y + layout.line_height > bottom {
            break;
        }

        if code {
            let mut number = RECT {
                left,
                top: y,
                right: left + gutter - scale(10, dpi),
                bottom: y + layout.line_height,
            };
            SetTextColor(hdc, theme::current().rule);
            let label = format!("{:>width$}", index + 1, width = digits);
            text_units(
                hdc,
                &label,
                &mut number,
                DT_RIGHT | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        // Selected text gets a backdrop before the glyphs go on top of it.
        if let Some((start, end)) = selection {
            if index >= start.line && index <= end.line {
                let units: Vec<u16> = line.text.encode_utf16().collect();
                let lo = if index == start.line { start.offset } else { 0 }.min(units.len());
                let hi = if index == end.line {
                    end.offset
                } else {
                    units.len()
                }
                .min(units.len());
                if hi > lo {
                    let x0 = left + gutter + units_width(hdc, &units[..lo], font);
                    let x1 = left + gutter + units_width(hdc, &units[..hi], font);
                    fill(
                        hdc,
                        &RECT {
                            left: x0,
                            top: y,
                            right: x1.max(x0 + 1),
                            bottom: y + layout.line_height,
                        },
                        theme::current().selection,
                    );
                }
            }
        }

        // Find hits are painted over the selection backdrop; the current hit
        // uses the stronger colour so stepping is easy to follow.
        if let Some(marks) = find {
            let first_hit = marks.matches.partition_point(|hit| hit.line < index);
            if marks.matches.get(first_hit).map(|hit| hit.line) == Some(index) {
                let units: Vec<u16> = line.text.encode_utf16().collect();
                let mut at = first_hit;
                while let Some(hit) = marks.matches.get(at) {
                    if hit.line != index {
                        break;
                    }
                    let lo = hit.start.min(units.len());
                    let hi = hit.end.min(units.len());
                    if hi > lo {
                        let x0 = left + gutter + units_width(hdc, &units[..lo], font);
                        let x1 = left + gutter + units_width(hdc, &units[..hi], font);
                        let palette = theme::current();
                        fill(
                            hdc,
                            &RECT {
                                left: x0,
                                top: y,
                                right: x1.max(x0 + 1),
                                bottom: y + layout.line_height,
                            },
                            if at == marks.current {
                                palette.find_current
                            } else {
                                palette.find_match
                            },
                        );
                    }
                    at += 1;
                }
            }
        }

        let mut rect = RECT {
            left: left + gutter,
            top: y,
            right,
            bottom: y + layout.line_height,
        };
        SetTextColor(hdc, theme::current().body_fg);

        // Plugin text may use `label\tvalue`: the value starts on the shared
        // column so the card reads as a table even when the labels mix CJK and
        // Latin, which no font keeps aligned by spaces alone.
        if !code && layout.column > 0 {
            if let Some((label, value)) = line.text.split_once('\t') {
                text_units(hdc, label, &mut rect, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX);
                let mut value_rect = RECT {
                    left: rect.left + layout.column,
                    top: y,
                    right,
                    bottom: y + layout.line_height,
                };
                text_units(
                    hdc,
                    value,
                    &mut value_rect,
                    DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
                continue;
            }
        }
        // Syntax-coloured source lines are drawn span by span; the selection and
        // find backdrops above are already in place underneath them.
        if let Some(spans) = layout.tokens.get(index) {
            let units: Vec<u16> = line.text.encode_utf16().collect();
            let base_left = left + gutter;
            let palette = theme::current();
            let mut x = 0i32;
            for span in spans {
                let lo = span.start.min(units.len());
                let hi = span.end.min(units.len()).max(lo);
                let width = units_width(hdc, &units[lo..hi], font);
                let x0 = base_left + x;
                x += width;
                if x0 >= right {
                    break;
                }
                if hi <= lo {
                    continue;
                }
                let mut span_rect = RECT {
                    left: x0,
                    top: y,
                    right: (x0 + width).min(right),
                    bottom: y + layout.line_height,
                };
                if span_rect.right <= span_rect.left {
                    continue;
                }
                SetTextColor(hdc, syntax_color(palette, span.kind));
                let mut part = units[lo..hi].to_vec();
                DrawTextW(
                    hdc,
                    &mut part,
                    &mut span_rect,
                    DT_LEFT | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
            continue;
        }

        // Long lines in code are clipped, not wrapped: a wrapped source line is
        // harder to read than one that runs off the edge.
        let flags = DT_LEFT
            | DT_SINGLELINE
            | DT_NOPREFIX
            | if code {
                DRAW_TEXT_FORMAT(0)
            } else {
                DT_END_ELLIPSIS
            };
        text_units(hdc, &line.text, &mut rect, flags);
    }

    SelectObject(hdc, previous);
}

/// Breaks `body` into lines that fit `width` pixels, using the real font
/// metrics; `GetTextExtentExPointW` reports how many characters fit, so this
/// stays correct for CJK, emoji and proportional fonts alike.
fn wrap(body: &str, hdc: HDC, width: i32, verbatim: bool) -> Vec<TextLine> {
    /// Enough for any preview worth reading, small enough to stay instant.
    const MAX_LINES: usize = 6000;

    let mut lines: Vec<TextLine> = Vec::new();

    for (id, raw) in body.split('\n').enumerate() {
        let line = raw.replace('\t', "    ");
        let units: Vec<u16> = line.encode_utf16().collect();

        if units.is_empty() {
            lines.push(TextLine {
                text: String::new(),
                source_line: id,
                space_before: false,
            });
            continue;
        }

        if verbatim {
            lines.push(TextLine {
                text: line,
                source_line: id,
                space_before: false,
            });
            if lines.len() >= MAX_LINES {
                break;
            }
            continue;
        }

        let mut start = 0usize;
        let mut space_before = false;
        while start < units.len() {
            if lines.len() >= MAX_LINES {
                lines.push(TextLine {
                    text: "…（内容过长，已截断）".to_string(),
                    source_line: id,
                    space_before: false,
                });
                return lines;
            }

            let rest = &units[start..];
            let mut fitted: i32 = 0;
            let mut size = SIZE::default();
            unsafe {
                let _ = GetTextExtentExPointW(
                    hdc,
                    PCWSTR(rest.as_ptr()),
                    rest.len() as i32,
                    width,
                    Some(&mut fitted),
                    None,
                    &mut size,
                );
            }

            if fitted <= 0 {
                fitted = 1;
            }
            let take = break_point(rest, (fitted as usize).min(rest.len()));

            let piece = String::from_utf16_lossy(&rest[..take]);
            let trimmed = piece.trim_end();
            let text = if trimmed.is_empty() && !piece.is_empty() {
                String::new()
            } else {
                trimmed.to_string()
            };
            lines.push(TextLine {
                text,
                source_line: id,
                space_before,
            });

            start += take;
            let mut skipped = false;
            while start < units.len() && units[start] == u16::from(b' ') {
                start += 1;
                skipped = true;
            }
            space_before = skipped;
        }
    }

    lines
}

/// Widest `label` before the tab in a preformatted block, plus a gap: the two
/// columns of a plugin card then start at the same x on every row.
fn column_width(hdc: HDC, lines: &[TextLine], dpi: u32) -> i32 {
    let mut widest = 0;

    for line in lines {
        if let Some((label, _)) = line.text.split_once('\t') {
            let units: Vec<u16> = label.encode_utf16().collect();
            if units.is_empty() {
                continue;
            }
            let mut size = SIZE::default();
            unsafe {
                let _ = GetTextExtentPoint32W(hdc, &units, &mut size);
            }
            widest = widest.max(size.cx);
        }
    }

    if widest == 0 {
        0
    } else {
        widest + scale(18, dpi)
    }
}

/// Picks the cut inside a run of characters that fits the width: at the last
/// space when there is one, so a Latin word is never split, and at the measured
/// boundary otherwise - CJK has no spaces and wraps per character.
fn break_point(run: &[u16], fitted: usize) -> usize {
    if fitted == 0 {
        return 1;
    }
    if fitted >= run.len() {
        return fitted;
    }

    match run[..fitted]
        .iter()
        .rposition(|unit| *unit == u16::from(b' '))
    {
        Some(space) if space > 0 => space + 1,
        _ => fitted,
    }
}

/// `text_out` without the font switch: the caller already selected it.
unsafe fn text_units(hdc: HDC, text: &str, rect: &mut RECT, flags: DRAW_TEXT_FORMAT) {
    if text.is_empty() {
        return;
    }
    let mut units: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(hdc, &mut units, rect, flags);
}

/// Draws a Markdown preview: headings at their own sizes, list markers, quote
/// bars, fenced code on a slightly lighter band. Layout is cached per width.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_markdown(
    hdc: HDC,
    area: &RECT,
    dpi: u32,
    body: &str,
    fonts: &Fonts,
    cache: &mut Option<RichLines>,
    scroll: &mut i32,
    selection: Option<(DocPos, DocPos)>,
    find: Option<FindMarks<'_>>,
) {
    let pad = scale(TEXT_PADDING, dpi);
    let left = area.left + pad;
    let right = area.right - pad;
    let top = area.top + pad;
    let bottom = area.bottom - pad;
    let width = (right - left).max(1);
    let viewport = (bottom - top).max(1);

    let stale = cache
        .as_ref()
        .map(|layout| layout.width != width || layout.dpi != dpi)
        .unwrap_or(true);

    if stale {
        *cache = Some(layout_markdown(hdc, body, width, dpi, fonts));
    }

    let Some(layout) = cache.as_ref() else {
        return;
    };

    *scroll = (*scroll).clamp(0, (layout.total - viewport).max(0));

    let mut y = top - *scroll;
    for (index, line) in layout.lines.iter().enumerate() {
        y += line.pad;
        if y + line.height < top {
            y += line.height;
            continue;
        }
        if y > bottom {
            break;
        }

        let line_left = left + line.indent;
        match line.kind {
            markdown::Kind::Rule => {
                let rule = RECT {
                    left: line_left,
                    top: y + line.height / 2,
                    right,
                    bottom: y + line.height / 2 + scale(1, dpi).max(1),
                };
                fill(hdc, &rule, theme::current().rule);
                y += line.height;
                continue;
            }
            markdown::Kind::Code => {
                // One continuous band per block, padded where the block starts
                // and ends so the surrounding prose does not touch it.
                let first = index == 0 || layout.lines[index - 1].kind != markdown::Kind::Code;
                let last = layout
                    .lines
                    .get(index + 1)
                    .map(|next| next.kind != markdown::Kind::Code)
                    .unwrap_or(true);
                let band = RECT {
                    left: area.left,
                    top: y - if first { scale(6, dpi) } else { 0 },
                    right: area.right,
                    bottom: y + line.height + if last { scale(6, dpi) } else { 0 },
                };
                fill(hdc, &band, theme::current().code_bg);
                let bar = RECT {
                    left: area.left,
                    top: band.top,
                    right: area.left + scale(2, dpi),
                    bottom: band.bottom,
                };
                fill(hdc, &bar, theme::current().accent);
            }
            markdown::Kind::Quote => {
                let bar = RECT {
                    left: line_left,
                    top: y + scale(2, dpi),
                    right: line_left + scale(2, dpi),
                    bottom: y + line.height - scale(2, dpi),
                };
                fill(hdc, &bar, theme::current().rule);
            }
            markdown::Kind::Table { header } => {
                // A hairline under the header row is what makes a padded grid
                // read as a table and not as an aligned paragraph.
                if header {
                    let rule = RECT {
                        left,
                        top: y + line.height - scale(6, dpi),
                        right,
                        bottom: y + line.height - scale(6, dpi) + scale(1, dpi).max(1),
                    };
                    fill(hdc, &rule, theme::current().rule);
                }
            }
            _ => {}
        }

        let (font, color) = style_for_kind(line.kind, fonts);
        let marker = marker_for(&line.kind);

        let mut x = line_left
            + if matches!(line.kind, markdown::Kind::Quote) {
                scale(12, dpi)
            } else if matches!(line.kind, markdown::Kind::Code) {
                scale(10, dpi)
            } else {
                0
            };

        if let Some(marker) = marker {
            let marker_color = if matches!(line.kind, markdown::Kind::Task(false)) {
                theme::current().rule
            } else {
                theme::current().accent
            };
            let mut rect = RECT {
                left: x,
                top: y,
                right,
                bottom: y + line.height,
            };
            draw_run(hdc, &marker, font, marker_color, &mut rect);
            x += measure(hdc, &marker, font) + scale(6, dpi);
            // The marker was drawn with the body face; the text follows it.
        }

        // Selected text: backdrop under the glyphs, from the first selected
        // character to the last.
        if let Some((start, end)) = selection {
            if index >= start.line && index <= end.line {
                let runs = vis_runs(line, fonts);
                let total: usize = runs
                    .iter()
                    .map(|(_, text)| text.encode_utf16().count())
                    .sum();
                let lo = if index == start.line { start.offset } else { 0 }.min(total);
                let hi = if index == end.line { end.offset } else { total }.min(total);
                if hi > lo {
                    let x0 = x + x_of_offset(hdc, &runs, lo);
                    let x1 = x + x_of_offset(hdc, &runs, hi);
                    fill(
                        hdc,
                        &RECT {
                            left: x0,
                            top: y,
                            right: x1.max(x0 + 1),
                            bottom: y + line.height,
                        },
                        theme::current().selection,
                    );
                }
            }
        }

        // Find hits: same span-to-pixel mapping as the selection backdrop.
        if let Some(marks) = find {
            let first_hit = marks.matches.partition_point(|hit| hit.line < index);
            if marks.matches.get(first_hit).map(|hit| hit.line) == Some(index) {
                let runs = vis_runs(line, fonts);
                let total: usize = runs
                    .iter()
                    .map(|(_, text)| text.encode_utf16().count())
                    .sum();
                let mut at = first_hit;
                while let Some(hit) = marks.matches.get(at) {
                    if hit.line != index {
                        break;
                    }
                    let lo = hit.start.min(total);
                    let hi = hit.end.min(total);
                    if hi > lo {
                        let x0 = x + x_of_offset(hdc, &runs, lo);
                        let x1 = x + x_of_offset(hdc, &runs, hi);
                        let palette = theme::current();
                        fill(
                            hdc,
                            &RECT {
                                left: x0,
                                top: y,
                                right: x1.max(x0 + 1),
                                bottom: y + line.height,
                            },
                            if at == marks.current {
                                palette.find_current
                            } else {
                                palette.find_match
                            },
                        );
                    }
                    at += 1;
                }
            }
        }

        // A table row is one pre-padded string in a fixed-cell face, so it is
        // drawn whole: per-span runs would break the column alignment.
        if matches!(line.kind, markdown::Kind::Table { .. }) {
            let text: String = line
                .spans
                .iter()
                .map(|(_, text)| text.as_str())
                .collect::<Vec<_>>()
                .join("  ");
            let mut rect = RECT {
                left: x,
                top: y,
                right,
                bottom: y + line.height,
            };
            draw_run(hdc, &text, font, color, &mut rect);
            y += line.height;
            continue;
        }

        for (span, text) in &line.spans {
            let span_font = span_font(span, line.kind, fonts, font);
            let span_color = match span {
                markdown::Span::Code => theme::current().accent,
                _ => color,
            };

            let mut rect = RECT {
                left: x,
                top: y,
                right,
                bottom: y + line.height,
            };
            draw_run(hdc, text, span_font, span_color, &mut rect);
            x += measure(hdc, text, span_font);
        }

        y += line.height;
    }
}

fn style_for_kind(kind: markdown::Kind, fonts: &Fonts) -> (HFONT, COLORREF) {
    match kind {
        markdown::Kind::H1 => (fonts.h1, theme::current().title_fg),
        markdown::Kind::H2 => (fonts.h2, theme::current().title_fg),
        markdown::Kind::H3 => (fonts.h3, theme::current().title_fg),
        markdown::Kind::Quote => (fonts.body, theme::current().dim_fg),
        markdown::Kind::Code => (fonts.mono, theme::current().body_fg),
        // Cells are padded with spaces, which only line up in a fixed-cell
        // face; the header row is the only thing that differs in colour.
        markdown::Kind::Table { header: true } => (fonts.grid, theme::current().title_fg),
        markdown::Kind::Table { header: false } => (fonts.grid, theme::current().body_fg),
        _ => (fonts.body, theme::current().body_fg),
    }
}

fn marker_for(kind: &markdown::Kind) -> Option<String> {
    match kind {
        markdown::Kind::Bullet => Some("•".to_string()),
        markdown::Kind::Numbered(number) => Some(format!("{number}.")),
        markdown::Kind::Task(true) => Some("☑".to_string()),
        markdown::Kind::Task(false) => Some("☐".to_string()),
        _ => None,
    }
}

/// The face a span is drawn with, given the line's base face. Drawing,
/// measuring and hit-testing all go through here so they cannot disagree.
fn span_font(span: &markdown::Span, kind: markdown::Kind, fonts: &Fonts, base: HFONT) -> HFONT {
    match span {
        markdown::Span::Code => fonts.mono,
        markdown::Span::Strong
            if matches!(kind, markdown::Kind::Body)
                | matches!(kind, markdown::Kind::Bullet)
                | matches!(kind, markdown::Kind::Numbered(_))
                | matches!(kind, markdown::Kind::Quote) =>
        {
            fonts.bold
        }
        _ => base,
    }
}

/// The runs a laid-out Markdown line is made of, in order - the same grouping
/// `draw_markdown` draws with, so offsets measured on them agree with the
/// glyphs on screen.
fn vis_runs(line: &VisLine, fonts: &Fonts) -> Vec<(HFONT, String)> {
    let (base, _) = style_for_kind(line.kind, fonts);
    if matches!(line.kind, markdown::Kind::Table { .. }) {
        let text = line
            .spans
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("  ");
        return vec![(base, text)];
    }
    line.spans
        .iter()
        .map(|(span, text)| (span_font(span, line.kind, fonts, base), text.clone()))
        .collect()
}

/// Draws one run at `rect.left` and advances the rect past it.
unsafe fn draw_run(hdc: HDC, text: &str, font: HFONT, color: COLORREF, rect: &mut RECT) {
    if text.is_empty() || font.0.is_null() {
        return;
    }

    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, color);
    let mut units: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(hdc, &mut units, rect, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(hdc, previous);
}

unsafe fn measure(hdc: HDC, text: &str, font: HFONT) -> i32 {
    if text.is_empty() || font.0.is_null() {
        return 0;
    }

    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut size = SIZE::default();
    let _ = GetTextExtentPoint32W(hdc, &units, &mut size);
    SelectObject(hdc, previous);
    size.cx
}

/// Breaks Markdown lines into visual lines at `width`, keeping spans intact
/// where they fit.
unsafe fn layout_markdown(hdc: HDC, body: &str, width: i32, dpi: u32, fonts: &Fonts) -> RichLines {
    let mut lines: Vec<VisLine> = Vec::new();
    let mut total = 0;
    let parsed = markdown::parse(body);
    let mut index = 0;
    // Numbers the source lines that actually produce visible output, so a copy
    // knows where a soft wrap has to be joined again.
    let mut source_id = 0usize;

    while index < parsed.len() {
        // A table is laid out as a whole: the columns are only known once every
        // row in the block has been read.
        if matches!(parsed[index].kind, markdown::Kind::Table { .. }) {
            let mut end = index;
            while end < parsed.len() && matches!(parsed[end].kind, markdown::Kind::Table { .. }) {
                end += 1;
            }
            let (font, _) = style_for_kind(markdown::Kind::Table { header: false }, fonts);
            let height = font_height(font) + scale(8, dpi);
            for (row, text) in table_rows(hdc, &parsed[index..end], width, fonts)
                .into_iter()
                .enumerate()
            {
                let header = row == 0
                    && matches!(parsed[index].kind, markdown::Kind::Table { header: true });
                total += height;
                source_id += 1;
                lines.push(VisLine {
                    kind: markdown::Kind::Table { header },
                    indent: 0,
                    pad: 0,
                    height,
                    spans: vec![(markdown::Span::Text, text)],
                    source_line: source_id,
                    space_before: false,
                });
            }
            index = end;
            continue;
        }

        let source = &parsed[index];
        index += 1;

        let (font, _) = style_for_kind(source.kind, fonts);
        let px = font_height(font);
        let height = match source.kind {
            markdown::Kind::H1 => px + scale(26, dpi),
            markdown::Kind::H2 => px + scale(20, dpi),
            markdown::Kind::H3 => px + scale(16, dpi),
            markdown::Kind::Rule => scale(14, dpi),
            markdown::Kind::Code => px + scale(6, dpi),
            _ => px + scale(9, dpi),
        };

        let indent = source.indent * scale(18, dpi)
            + if matches!(
                source.kind,
                markdown::Kind::Bullet | markdown::Kind::Numbered(_)
            ) {
                scale(8, dpi)
            } else {
                0
            };

        // Rule and blank lines have nothing to wrap. A blank source line is
        // dropped outright: every block already carries its own breathing room,
        // and honouring the empty line again doubles every gap.
        if source.spans.iter().all(|(_, text)| text.is_empty()) {
            if source.kind == markdown::Kind::Body {
                continue;
            }
            total += height;
            source_id += 1;
            lines.push(VisLine {
                kind: source.kind,
                indent,
                pad: 0,
                height,
                spans: Vec::new(),
                source_line: source_id,
                space_before: false,
            });
            continue;
        }

        let marker_width = match marker_for(&source.kind) {
            Some(marker) => measure(hdc, &marker, font) + scale(6, dpi),
            None => 0,
        };
        let available = (width - indent - marker_width).max(scale(80, dpi));

        // Code blocks keep their own line breaks and are clipped, not wrapped.
        let wrapped = if source.kind == markdown::Kind::Code {
            vec![(source.spans.clone(), false)]
        } else {
            wrap_spans(hdc, &source.spans, available, font, fonts)
        };

        source_id += 1;
        for (part, (spans, space_before)) in wrapped.into_iter().enumerate() {
            total += height;
            lines.push(VisLine {
                kind: if part == 0 {
                    source.kind
                } else {
                    // Continuation lines lose the bullet/number marker, so they
                    // take over its width to keep the text flush.
                    markdown::Kind::Body
                },
                indent: if part == 0 {
                    indent
                } else {
                    indent + marker_width
                },
                pad: 0,
                height,
                spans,
                source_line: source_id,
                space_before,
            });
        }
    }

    // Blocks separate by the space above them: headings breathe, a paragraph
    // that follows a code block or a rule is pushed off it, and the lines of a
    // single block stay tight.
    let mut previous: Option<markdown::Kind> = None;
    for line in &mut lines {
        let pad = match line.kind {
            markdown::Kind::H1 => 14,
            markdown::Kind::H2 => 22,
            markdown::Kind::H3 => 18,
            markdown::Kind::Quote => 12,
            markdown::Kind::Rule => 16,
            markdown::Kind::Code => 8,
            markdown::Kind::Table { header: true } => 14,
            _ => 0,
        };
        // Within a quote, a code block or a table the padding only belongs at
        // the top.
        let same_block = matches!(
            (previous, line.kind),
            (Some(markdown::Kind::Code), markdown::Kind::Code)
                | (Some(markdown::Kind::Quote), markdown::Kind::Quote)
                | (
                    Some(markdown::Kind::Table { .. }),
                    markdown::Kind::Table { .. }
                )
        );
        let after_block = matches!(
            previous,
            Some(markdown::Kind::Code) | Some(markdown::Kind::Rule)
        );

        line.pad = if same_block {
            0
        } else if after_block && pad == 0 {
            scale(10, dpi)
        } else {
            scale(pad, dpi)
        };
        total += line.pad;
        previous = Some(line.kind);
    }

    RichLines {
        width,
        dpi,
        total,
        lines,
    }
}

/// Lays a pipe table out as pre-padded rows: one string per row, cells padded
/// to the widest cell of their column. The face used for tables is fixed-cell
/// with a two-cell East Asian glyph, so space counting is enough to align; the
/// columns are squeezed evenly if the table would not fit the width.
unsafe fn table_rows(hdc: HDC, rows: &[markdown::Line], width: i32, fonts: &Fonts) -> Vec<String> {
    let columns = rows.iter().map(|row| row.spans.len()).max().unwrap_or(0);
    if columns == 0 {
        return Vec::new();
    }

    let mut widths = vec![0usize; columns];
    for row in rows {
        for (column, (_, text)) in row.spans.iter().enumerate() {
            widths[column] = widths[column].max(display_width(text));
        }
    }

    const GAP: usize = 2;
    let unit = measure(hdc, "0", fonts.grid).max(1);
    let budget = ((width / unit) as usize).saturating_sub(GAP * (columns - 1));
    // Shrink the widest column first, so a long note does not flatten a column
    // of numbers.
    while widths.iter().sum::<usize>() > budget {
        let Some((widest, _)) = widths
            .iter()
            .enumerate()
            .filter(|(_, width)| **width > 4)
            .max_by_key(|(_, width)| **width)
        else {
            break;
        };
        widths[widest] -= 1;
    }

    rows.iter()
        .map(|row| {
            let mut text = String::new();
            for (column, width) in widths.iter().enumerate().take(columns) {
                if column > 0 {
                    text.push_str(&" ".repeat(GAP));
                }
                let cell = row
                    .spans
                    .get(column)
                    .map(|(_, cell)| cell.as_str())
                    .unwrap_or("");
                text.push_str(cell);
                text.push_str(&" ".repeat(width.saturating_sub(display_width(cell))));
            }
            text.trim_end().to_string()
        })
        .collect()
}

/// Cells a string takes in a fixed-cell face with two-cell CJK glyphs.
fn display_width(text: &str) -> usize {
    text.chars()
        .map(|ch| match wide_char(ch) {
            true => 2,
            false => 1,
        })
        .sum()
}

fn wide_char(ch: char) -> bool {
    let code = ch as u32;
    matches!(code,
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x20000..=0x3FFFD)
}

/// Greedy wrap across spans: measure with the span's own face so bold and code
/// runs break at the same place they are drawn.
unsafe fn wrap_spans(
    hdc: HDC,
    spans: &[(markdown::Span, String)],
    width: i32,
    line_font: HFONT,
    fonts: &Fonts,
) -> Vec<(Vec<(markdown::Span, String)>, bool)> {
    // Each entry is a visual line, and whether the wrapper ate a space where it
    // begins - a copy puts that space back.
    let mut out: Vec<(Vec<(markdown::Span, String)>, bool)> = vec![(Vec::new(), false)];
    let mut used = 0;

    for (span, text) in spans {
        let font = span_font(span, markdown::Kind::Body, fonts, line_font);

        let units: Vec<u16> = text.encode_utf16().collect();
        let mut start = 0;

        while start < units.len() {
            let rest = &units[start..];
            let room = (width - used).max(1);

            let mut fitted: i32 = 0;
            let mut size = SIZE::default();
            let previous = SelectObject(hdc, HGDIOBJ(font.0));
            let _ = GetTextExtentExPointW(
                hdc,
                PCWSTR(rest.as_ptr()),
                rest.len() as i32,
                room,
                Some(&mut fitted),
                None,
                &mut size,
            );
            SelectObject(hdc, previous);

            if fitted <= 0 {
                // Not even one glyph fits: start a new line unless this one is
                // already empty, in which case a single character must go out.
                if out.last().map(|(line, _)| line.is_empty()).unwrap_or(true) {
                    fitted = 1;
                } else {
                    out.push((Vec::new(), false));
                    used = 0;
                    continue;
                }
            }

            let take = break_point(rest, (fitted as usize).min(rest.len()));
            let piece = String::from_utf16_lossy(&rest[..take]);
            used += measure(hdc, &piece, font);

            if let Some((last, _)) = out.last_mut() {
                // Only the span that ends the line may absorb the piece: the
                // runs of one visual line are laid out in order, so merging
                // into an earlier run would shuffle the text.
                match last.last_mut() {
                    Some((kind, existing)) if *kind == *span => existing.push_str(&piece),
                    _ => last.push((*span, piece)),
                }
            }

            start += take;
            let mut skipped = false;
            while start < units.len() && units[start] == u16::from(b' ') {
                used += measure(hdc, " ", font);
                start += 1;
                skipped = true;
            }

            if start < units.len() {
                out.push((Vec::new(), skipped));
                used = 0;
            }
        }
    }

    out
}

fn font_height(font: HFONT) -> i32 {
    unsafe {
        let hdc = windows::Win32::Graphics::Gdi::GetDC(None);
        if hdc.is_invalid() {
            return 20;
        }
        let previous = SelectObject(hdc, HGDIOBJ(font.0));
        let mut metrics = TEXTMETRICW::default();
        let _ = GetTextMetricsW(hdc, &mut metrics);
        SelectObject(hdc, previous);
        let _ = windows::Win32::Graphics::Gdi::ReleaseDC(None, hdc);
        (metrics.tmHeight + metrics.tmExternalLeading).max(1)
    }
}

unsafe fn draw_plugin_package(
    hdc: HDC,
    area: &RECT,
    dpi: u32,
    summary: &crate::plugin_package::PackageSummary,
    status: Option<&Result<String, String>>,
    fonts: &Fonts,
) -> RECT {
    let palette = theme::current();
    let pad = scale(28, dpi);
    let card = RECT {
        left: area.left + pad,
        top: area.top + pad,
        right: area.right - pad,
        bottom: area.bottom - pad,
    };
    fill_round_rect(hdc, &card, scale(14, dpi), palette.header_bg);
    stroke_round_rect(hdc, &card, scale(14, dpi), palette.rule);

    let inner_left = card.left + scale(26, dpi);
    let inner_right = card.right - scale(26, dpi);
    let manifest = &summary.manifest;

    let mut y = card.top + scale(22, dpi);
    let badge = RECT {
        left: inner_left,
        top: y,
        right: inner_left + scale(92, dpi),
        bottom: y + scale(24, dpi),
    };
    fill_round_rect(hdc, &badge, scale(12, dpi), palette.accent);
    let badge_text = RECT {
        top: y + scale(3, dpi),
        ..badge
    };
    text_out(
        hdc,
        "插件包",
        &mut { badge_text },
        fonts.body,
        palette.background,
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let mut where_text = RECT {
        left: badge.right + scale(10, dpi),
        top: y + scale(2, dpi),
        right: inner_right,
        bottom: y + scale(24, dpi),
    };
    text_out(
        hdc,
        "peekrs 扩展 · 确认后才会安装",
        &mut where_text,
        fonts.body,
        palette.dim_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    y += scale(36, dpi);

    let mut title = RECT {
        left: inner_left,
        top: y,
        right: inner_right,
        bottom: y + scale(40, dpi),
    };
    text_out(
        hdc,
        &manifest.name,
        &mut title,
        fonts.h1,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    y += scale(46, dpi);

    let mut meta = RECT {
        left: inner_left,
        top: y,
        right: inner_right,
        bottom: y + scale(24, dpi),
    };
    let mut meta_line = format!("ID  {}   ·   版本  {}", manifest.id, manifest.version);
    if !manifest.author.is_empty() {
        meta_line.push_str(&format!("   ·   作者  {}", manifest.author));
    }
    if !manifest.license.is_empty() {
        meta_line.push_str(&format!("   ·   许可  {}", manifest.license));
    }
    text_out(
        hdc,
        &meta_line,
        &mut meta,
        fonts.body,
        palette.dim_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    y += scale(34, dpi);

    let description = if manifest.description.is_empty() {
        "（这个插件包没有填写说明）"
    } else {
        manifest.description.as_str()
    };
    let mut desc = RECT {
        left: inner_left,
        top: y,
        right: inner_right,
        bottom: y + scale(62, dpi),
    };
    text_out(
        hdc,
        description,
        &mut desc,
        fonts.body,
        palette.body_fg,
        DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    y += scale(68, dpi);

    let row = |label: &str, value: String, y: i32, hdc: HDC| {
        let mut label_rect = RECT {
            left: inner_left,
            top: y,
            right: inner_left + scale(86, dpi),
            bottom: y + scale(24, dpi),
        };
        text_out(
            hdc,
            label,
            &mut label_rect,
            fonts.body,
            palette.dim_fg,
            DT_LEFT | DT_SINGLELINE | DT_NOPREFIX,
        );
        let mut value_rect = RECT {
            left: inner_left + scale(92, dpi),
            top: y,
            right: inner_right,
            bottom: y + scale(24, dpi),
        };
        text_out(
            hdc,
            &value,
            &mut value_rect,
            fonts.body,
            palette.body_fg,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    };
    let kb = |bytes: u64| format!("{:.1} KB", bytes as f64 / 1024.0);
    row("支持的格式", summary.extensions_text(), y, hdc);
    y += scale(28, dpi);
    row(
        "入口文件",
        format!(
            "{}（{}，插件包 {}，共 {} 个文件）",
            manifest.entry,
            kb(summary.dll_bytes),
            kb(summary.package_bytes),
            summary.file_count
        ),
        y,
        hdc,
    );
    y += scale(28, dpi);
    row(
        "安装位置",
        crate::plugin_package::package_dir(&manifest.id)
            .display()
            .to_string(),
        y,
        hdc,
    );

    // Footer: status message on the left, the action button on the right.
    let button = RECT {
        left: inner_right - scale(160, dpi),
        top: card.bottom - scale(58, dpi),
        right: inner_right,
        bottom: card.bottom - scale(20, dpi),
    };
    if manifest.id.is_empty() || summary.installed {
        fill_round_rect(hdc, &button, scale(10, dpi), palette.background);
        stroke_round_rect(hdc, &button, scale(10, dpi), palette.rule);
    } else {
        fill_round_rect(hdc, &button, scale(10, dpi), palette.accent);
    }
    let mut button_text = button;
    text_out(
        hdc,
        if summary.installed {
            "已安装"
        } else {
            "安装插件"
        },
        &mut button_text,
        fonts.body,
        if summary.installed {
            palette.dim_fg
        } else {
            palette.background
        },
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );

    let status_top = card.bottom - scale(84, dpi);
    let (status_text, status_color) = match status {
        Some(Ok(message)) => (message.clone(), palette.accent),
        Some(Err(error)) => (format!("安装失败：{error}"), palette.accent),
        None if summary.installed => (
            "这个插件已经安装。按空格关闭预览，回到资源管理器选中对应文件即可预览。".into(),
            palette.dim_fg,
        ),
        None => (
            "按 Enter 或点击右侧「安装插件」确认安装；Esc 取消。".into(),
            palette.dim_fg,
        ),
    };
    let mut status_rect = RECT {
        left: inner_left,
        top: status_top,
        right: button.left - scale(14, dpi),
        bottom: card.bottom - scale(18, dpi),
    };
    let flags = if status.is_some() {
        DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX
    } else {
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX
    };
    text_out(
        hdc,
        &status_text,
        &mut status_rect,
        fonts.body,
        status_color,
        flags,
    );
    button
}

unsafe fn draw_centered(hdc: HDC, area: &RECT, text: &str, fonts: &Fonts, color: COLORREF) {
    let width = area.right - area.left;

    // Measure first: DT_VCENTER is ignored together with DT_WORDBREAK, so the
    // vertical centring has to be computed.
    let mut measure = RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: 0,
    };
    text_out(
        hdc,
        text,
        &mut measure,
        fonts.body,
        color,
        DT_CENTER | DT_WORDBREAK | DT_CALCRECT,
    );

    let height = measure.bottom - measure.top;
    let mut rect = RECT {
        left: area.left,
        top: area.top + ((area.bottom - area.top) - height).max(0) / 2,
        right: area.right,
        bottom: area.bottom,
    };
    text_out(
        hdc,
        text,
        &mut rect,
        fonts.body,
        color,
        DT_CENTER | DT_WORDBREAK,
    );
}

/// Where a picture lands inside the content area: left, top, width, height.
/// Shared by the painter and by PDF text hit-testing so highlights always line
/// up with the pixels they belong to.
fn image_frame(
    area: &RECT,
    width: i32,
    height: i32,
    zoom: Option<f32>,
    pan: (i32, i32),
) -> (i32, i32, i32, i32) {
    let (fit_w, fit_h) = fit_into(
        width,
        height,
        area.right - area.left,
        area.bottom - area.top,
    );
    if fit_w <= 0 || fit_h <= 0 {
        return (area.left, area.top, 0, 0);
    }
    let (draw_w, draw_h) = match zoom {
        None => (fit_w, fit_h),
        Some(zoom) => (
            ((width as f32 * zoom) as i32).max(1),
            ((height as f32 * zoom) as i32).max(1),
        ),
    };
    let mut x = area.left + ((area.right - area.left) - draw_w) / 2 + pan.0;
    let mut y = area.top + ((area.bottom - area.top) - draw_h) / 2 + pan.1;
    if draw_w > area.right - area.left {
        x = x.clamp(area.right - draw_w, area.left);
    } else {
        x = area.left + ((area.right - area.left) - draw_w) / 2;
    }
    if draw_h > area.bottom - area.top {
        y = y.clamp(area.bottom - draw_h, area.top);
    } else {
        y = area.top + ((area.bottom - area.top) - draw_h) / 2;
    }
    (x, y, draw_w, draw_h)
}

/// Paints PDF selection and find highlights over the rendered page. Each band
/// is a translucent white/coloured bitmap stretched over the glyph boxes;
/// `AlphaBlend` keeps the page text readable underneath.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_pdf_overlays(
    hdc: HDC,
    area: &RECT,
    frame_x: i32,
    frame_y: i32,
    draw_w: i32,
    draw_h: i32,
    width: i32,
    height: i32,
    selection: &[[f32; 4]],
    highlights: &[([f32; 4], bool)],
) {
    if selection.is_empty() && highlights.is_empty() {
        return;
    }
    if draw_w <= 0 || draw_h <= 0 || width <= 0 || height <= 0 {
        return;
    }
    let scale_x = draw_w as f32 / width as f32;
    let scale_y = draw_h as f32 / height as f32;

    let clip = SaveDC(hdc);
    let _ = IntersectClipRect(hdc, area.left, area.top, area.right, area.bottom);
    let memdc = CreateCompatibleDC(Some(hdc));
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = 1;
    info.bmiHeader.biHeight = -1;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = 0;
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bitmap = CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0);
    if let Ok(bitmap) = bitmap {
        if !memdc.0.is_null() && !bits.is_null() {
            let old = SelectObject(memdc, HGDIOBJ(bitmap.0));
            let palette = theme::current();
            let paint = |rects: &[[f32; 4]], color: COLORREF, alpha: u8| {
                // COLORREF is 0x00BBGGRR; a 32-bit DIB pixel is B,G,R,0 in
                // memory, so red and blue need swapping before writing.
                let red = color.0 & 0xFF;
                let green = (color.0 >> 8) & 0xFF;
                let blue = (color.0 >> 16) & 0xFF;
                *(bits as *mut u32) = blue | (green << 8) | (red << 16);
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: alpha,
                    AlphaFormat: 0,
                };
                for rect in rects {
                    let left = frame_x + (rect[0] * scale_x).floor() as i32;
                    let top = frame_y + (rect[1] * scale_y).floor() as i32;
                    let right = frame_x + (rect[2] * scale_x).ceil() as i32;
                    let bottom = frame_y + (rect[3] * scale_y).ceil() as i32;
                    let (w, h) = ((right - left).max(1), (bottom - top).max(1));
                    let _ = AlphaBlend(hdc, left, top, w, h, memdc, 0, 0, 1, 1, blend);
                }
            };
            for (rects, current) in highlights {
                let color = if *current {
                    palette.find_current
                } else {
                    palette.find_match
                };
                paint(std::slice::from_ref(rects), color, 130);
            }
            paint(selection, palette.accent, 76);
            let _ = SelectObject(memdc, old);
        }
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
    }
    if !memdc.0.is_null() {
        let _ = DeleteDC(memdc);
    }
    if clip != 0 {
        let _ = RestoreDC(hdc, clip);
    }
}

/// Fills one rectangle with a translucent theme color using a 1x1 alpha
/// bitmap stretched over it.
unsafe fn fill_translucent_rect(hdc: HDC, rect: &RECT, color: COLORREF, alpha: u8) {
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    let memdc = CreateCompatibleDC(Some(hdc));
    if memdc.0.is_null() {
        return;
    }
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = 1;
    info.bmiHeader.biHeight = -1;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = 0;
    let mut bits: *mut c_void = std::ptr::null_mut();
    if let Ok(bitmap) = CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
        if !bits.is_null() {
            let old = SelectObject(memdc, HGDIOBJ(bitmap.0));
            let red = color.0 & 0xFF;
            let green = (color.0 >> 8) & 0xFF;
            let blue = (color.0 >> 16) & 0xFF;
            *(bits as *mut u32) = blue | (green << 8) | (red << 16);
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: alpha,
                AlphaFormat: 0,
            };
            let _ = AlphaBlend(
                hdc,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                memdc,
                0,
                0,
                1,
                1,
                blend,
            );
            let _ = SelectObject(memdc, old);
        }
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
    }
    let _ = DeleteDC(memdc);
}

/// Draws the image's left-drag selection rectangle (in source pixels) over the
/// displayed picture.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_image_selection_overlay(
    hdc: HDC,
    area: &RECT,
    frame_x: i32,
    frame_y: i32,
    draw_w: i32,
    draw_h: i32,
    width: i32,
    height: i32,
    selection: Option<ImageSelection>,
    dpi: u32,
) {
    let Some((x0, y0, x1, y1)) =
        selection.and_then(|selection| selection.pixel_rect(width, height))
    else {
        return;
    };
    if draw_w <= 0 || draw_h <= 0 || width <= 0 || height <= 0 {
        return;
    }
    let left = frame_x + ((x0 as f32 / width as f32) * draw_w as f32).round() as i32;
    let top = frame_y + ((y0 as f32 / height as f32) * draw_h as f32).round() as i32;
    let right = frame_x + ((x1 as f32 / width as f32) * draw_w as f32).round() as i32;
    let bottom = frame_y + ((y1 as f32 / height as f32) * draw_h as f32).round() as i32;
    if right <= left || bottom <= top {
        return;
    }
    let palette = theme::current();
    let clip = SaveDC(hdc);
    let _ = IntersectClipRect(hdc, area.left, area.top, area.right, area.bottom);
    let rect = RECT {
        left,
        top,
        right,
        bottom,
    };
    fill_translucent_rect(hdc, &rect, palette.accent, 64);
    let thickness = scale(2, dpi).max(1);
    fill(
        hdc,
        &RECT {
            left,
            top,
            right,
            bottom: (top + thickness).min(bottom),
        },
        palette.accent,
    );
    fill(
        hdc,
        &RECT {
            left,
            top: (bottom - thickness).max(top),
            right,
            bottom,
        },
        palette.accent,
    );
    fill(
        hdc,
        &RECT {
            left,
            top,
            right: (left + thickness).min(right),
            bottom,
        },
        palette.accent,
    );
    fill(
        hdc,
        &RECT {
            left: (right - thickness).max(left),
            top,
            right,
            bottom,
        },
        palette.accent,
    );
    if clip != 0 {
        let _ = RestoreDC(hdc, clip);
    }
}

/// Paints the live CAD-style marquee over a PDF page. Left-to-right window
/// selections use the theme accent (blue); right-to-left crossing selections
/// switch to orange so the different selection rule is obvious.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_pdf_marquee_overlay(
    hdc: HDC,
    area: &RECT,
    frame_x: i32,
    frame_y: i32,
    draw_w: i32,
    draw_h: i32,
    width: i32,
    height: i32,
    rect: (i32, i32, i32, i32),
    crossing: bool,
    dpi: u32,
) {
    if draw_w <= 0 || draw_h <= 0 || width <= 0 || height <= 0 {
        return;
    }
    let (x0, y0, x1, y1) = rect;
    let left = frame_x + ((x0 as f32 / width as f32) * draw_w as f32).round() as i32;
    let top = frame_y + ((y0 as f32 / height as f32) * draw_h as f32).round() as i32;
    let right = frame_x + ((x1 as f32 / width as f32) * draw_w as f32).round() as i32;
    let bottom = frame_y + ((y1 as f32 / height as f32) * draw_h as f32).round() as i32;
    if right <= left || bottom <= top {
        return;
    }
    let color = if crossing {
        COLORREF(0x00008CFF) // orange
    } else {
        theme::current().accent
    };
    let clip = SaveDC(hdc);
    let _ = IntersectClipRect(hdc, area.left, area.top, area.right, area.bottom);
    let box_rect = RECT {
        left,
        top,
        right,
        bottom,
    };
    fill_translucent_rect(hdc, &box_rect, color, 44);
    let thickness = scale(2, dpi).max(1);
    fill(
        hdc,
        &RECT {
            left,
            top,
            right,
            bottom: (top + thickness).min(bottom),
        },
        color,
    );
    fill(
        hdc,
        &RECT {
            left,
            top: (bottom - thickness).max(top),
            right,
            bottom,
        },
        color,
    );
    fill(
        hdc,
        &RECT {
            left,
            top,
            right: (left + thickness).min(right),
            bottom,
        },
        color,
    );
    fill(
        hdc,
        &RECT {
            left: (right - thickness).max(left),
            top,
            right,
            bottom,
        },
        color,
    );
    if clip != 0 {
        let _ = RestoreDC(hdc, clip);
    }
}

/// Returns true when the picture has any pixel that is not fully opaque.
/// Transparent pixels are premultiplied in place so `AlphaBlend` can draw them
/// over the checkerboard.
fn prepare_transparency(bgra: &mut [u8]) -> bool {
    if !bgra.chunks_exact(4).any(|pixel| pixel[3] != 255) {
        return false;
    }
    for pixel in bgra.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        pixel[0] = (u32::from(pixel[0]) * alpha / 255) as u8;
        pixel[1] = (u32::from(pixel[1]) * alpha / 255) as u8;
        pixel[2] = (u32::from(pixel[2]) * alpha / 255) as u8;
    }
    true
}

/// Copies premultiplied BGRA pixels into a top-down DIB section that
/// `AlphaBlend` can sample directly.
unsafe fn create_alpha_bitmap(
    hwnd: HWND,
    bgra: &[u8],
    width: i32,
    height: i32,
) -> Option<AlphaBitmap> {
    if width <= 0
        || height <= 0
        || bgra.len() < width as usize * height as usize * 4
        || hwnd.0.is_null()
    {
        return None;
    }
    let screen = GetDC(Some(hwnd));
    if screen.0.is_null() {
        return None;
    }
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = -height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = 0;
    let mut bits: *mut c_void = std::ptr::null_mut();
    let created = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0);
    let _ = ReleaseDC(Some(hwnd), screen);
    let Ok(bitmap) = created else {
        return None;
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        return None;
    }
    std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
    Some(AlphaBitmap { handle: bitmap })
}

/// Classic transparency checkerboard: white with light gray squares.
unsafe fn draw_checkerboard(hdc: HDC, rect: &RECT, cell: i32) {
    let cell = cell.max(2);
    fill(hdc, rect, COLORREF(0x00FF_FFFF));
    let brush = CreateSolidBrush(COLORREF(0x00CC_CCCC));
    let mut y = rect.top;
    let mut row = 0;
    while y < rect.bottom {
        let bottom = (y + cell).min(rect.bottom);
        let mut x = rect.left + if row % 2 == 0 { 0 } else { cell };
        while x < rect.right {
            let square = RECT {
                left: x,
                top: y,
                right: (x + cell).min(rect.right),
                bottom,
            };
            FillRect(hdc, &square, brush);
            x += cell * 2;
        }
        y += cell;
        row += 1;
    }
    let _ = DeleteObject(HGDIOBJ(brush.0));
}

/// Draws a decoded BGRA raster into an explicit rectangle.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_raster_rect(
    hdc: HDC,
    x: i32,
    y: i32,
    draw_w: i32,
    draw_h: i32,
    bgra: &[u8],
    width: i32,
    height: i32,
) {
    if bgra.is_empty() || draw_w <= 0 || draw_h <= 0 || width <= 0 || height <= 0 {
        return;
    }
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = -height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = 0;
    SetStretchBltMode(
        hdc,
        if draw_w == width && draw_h == height {
            COLORONCOLOR
        } else {
            HALFTONE
        },
    );
    StretchDIBits(
        hdc,
        x,
        y,
        draw_w,
        draw_h,
        0,
        0,
        width,
        height,
        Some(bgra.as_ptr() as *const c_void),
        &info,
        DIB_RGB_COLORS,
        SRCCOPY,
    );
}

/// Draws a premultiplied-alpha BGRA raster at an explicit rectangle. Unlike
/// `draw_raster_rect`, transparent pixels let the current canvas show through,
/// which is what folder thumbnails need for live theme switching.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_alpha_raster_rect(
    hdc: HDC,
    x: i32,
    y: i32,
    draw_w: i32,
    draw_h: i32,
    bgra: &[u8],
    width: i32,
    height: i32,
) {
    if bgra.is_empty() || draw_w <= 0 || draw_h <= 0 || width <= 0 || height <= 0 {
        return;
    }
    let memdc = CreateCompatibleDC(Some(hdc));
    if memdc.0.is_null() {
        return;
    }
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = -height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = 0;
    let mut bits: *mut c_void = std::ptr::null_mut();
    if let Ok(bitmap) = CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(
                bgra.as_ptr(),
                bits as *mut u8,
                bgra.len().min(width as usize * height as usize * 4),
            );
            let old = SelectObject(memdc, HGDIOBJ(bitmap.0));
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            SetStretchBltMode(
                hdc,
                if draw_w == width && draw_h == height {
                    COLORONCOLOR
                } else {
                    HALFTONE
                },
            );
            let _ = AlphaBlend(hdc, x, y, draw_w, draw_h, memdc, 0, 0, width, height, blend);
            SelectObject(memdc, old);
        }
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
    }
    let _ = DeleteDC(memdc);
}

fn spawn_folder_thumbnail_worker(
    folder: PathBuf,
    generation: u64,
    hwnd: isize,
    requests: Vec<(usize, String, bool)>,
) {
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        for (index, name, is_dir) in requests {
            if !is_current(generation) {
                break;
            }
            let path = folder.join(&name);
            if let Some(thumb) = folder_thumbnail(&path, is_dir) {
                if let Ok(mut list) = PENDING_FOLDER_THUMBS.lock() {
                    list.push((generation, index, thumb));
                }
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd as *mut c_void)),
                        MSG_FOLDER_THUMB,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
        unsafe {
            CoUninitialize();
        }
    });
}

fn folder_thumbnail(path: &Path, is_dir: bool) -> Option<FolderThumb> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let size = SIZE {
            cx: FOLDER_THUMB_REQUEST,
            cy: FOLDER_THUMB_REQUEST,
        };
        let icon_flags =
            SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK | SIIGBF_RESIZETOFIT | SIIGBF_SCALEUP;
        let bitmap = if is_dir {
            factory.GetImage(size, icon_flags).ok()?
        } else {
            let thumb_flags = SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK | SIIGBF_RESIZETOFIT;
            match factory.GetImage(size, thumb_flags) {
                Ok(bitmap) => bitmap,
                Err(_) => factory.GetImage(size, icon_flags).ok()?,
            }
        };
        let thumb = shell_bitmap_to_thumb(bitmap);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        thumb
    }
}

unsafe fn shell_bitmap_to_thumb(bitmap: HBITMAP) -> Option<FolderThumb> {
    let mut info = BITMAP::default();
    if GetObjectW(
        HGDIOBJ(bitmap.0),
        size_of::<BITMAP>() as i32,
        Some(&mut info as *mut _ as *mut c_void),
    ) == 0
    {
        return None;
    }
    let width = info.bmWidth;
    let height = info.bmHeight.abs();
    if width <= 0 || height <= 0 || width > 4096 || height > 4096 {
        return None;
    }

    let screen_dc = GetDC(None);
    if screen_dc.0.is_null() {
        return None;
    }
    let mut header = BITMAPINFO::default();
    header.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    header.bmiHeader.biWidth = width;
    header.bmiHeader.biHeight = -height;
    header.bmiHeader.biPlanes = 1;
    header.bmiHeader.biBitCount = 32;
    header.bmiHeader.biCompression = 0;
    let mut bits = vec![0u8; width as usize * height as usize * 4];
    let lines = GetDIBits(
        screen_dc,
        bitmap,
        0,
        height as u32,
        Some(bits.as_mut_ptr() as *mut c_void),
        &mut header,
        DIB_RGB_COLORS,
    );
    let _ = ReleaseDC(None, screen_dc);
    if lines == 0 {
        return None;
    }

    // Shell icons and thumbnails arrive as straight-alpha BGRA. Premultiply
    // once here so `AlphaBlend` composites the anti-aliased edges cleanly, and
    // keep the alpha channel intact so switching between light and dark themes
    // never leaves thumbnails with the old background baked in.
    for pixel in bits.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        if alpha != 0 && alpha != 255 {
            pixel[0] = ((u32::from(pixel[0]) * alpha + 127) / 255) as u8;
            pixel[1] = ((u32::from(pixel[1]) * alpha + 127) / 255) as u8;
            pixel[2] = ((u32::from(pixel[2]) * alpha + 127) / 255) as u8;
        }
    }
    Some(FolderThumb {
        bgra: bits,
        width,
        height,
    })
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_image(
    hdc: HDC,
    area: &RECT,
    bgra: &[u8],
    alpha_bitmap: Option<&AlphaBitmap>,
    transparent: bool,
    width: i32,
    height: i32,
    zoom: Option<f32>,
    pan: (i32, i32),
    dpi: u32,
) {
    let (x, y, draw_w, draw_h) = image_frame(area, width, height, zoom, pan);
    if draw_w <= 0 || draw_h <= 0 {
        return;
    }

    // Clip to the content area: a zoomed picture must not paint over the title
    // band.
    let clip = SaveDC(hdc);
    let _ = IntersectClipRect(hdc, area.left, area.top, area.right, area.bottom);

    if transparent {
        let image_rect = RECT {
            left: x,
            top: y,
            right: x + draw_w,
            bottom: y + draw_h,
        };
        draw_checkerboard(hdc, &image_rect, scale(8, dpi));
    }

    if let Some(alpha_bitmap) = alpha_bitmap {
        let memdc = CreateCompatibleDC(Some(hdc));
        if !memdc.0.is_null() {
            let old = SelectObject(memdc, HGDIOBJ(alpha_bitmap.handle.0));
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            SetStretchBltMode(hdc, HALFTONE);
            let _ = AlphaBlend(hdc, x, y, draw_w, draw_h, memdc, 0, 0, width, height, blend);
            SelectObject(memdc, old);
            let _ = DeleteDC(memdc);
        }
    } else if !bgra.is_empty() {
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        // Negative height: rows are stored top-down, like every decoder and
        // every GPU want them.
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = 0; // BI_RGB

        SetStretchBltMode(hdc, HALFTONE);
        StretchDIBits(
            hdc,
            x,
            y,
            draw_w,
            draw_h,
            0,
            0,
            width,
            height,
            Some(bgra.as_ptr() as *const c_void),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }

    // A hairline frame keeps a screenshot of a light page from bleeding into the
    // dark background.
    for edge in [
        RECT {
            left: x - 1,
            top: y - 1,
            right: x + draw_w + 1,
            bottom: y,
        },
        RECT {
            left: x - 1,
            top: y + draw_h,
            right: x + draw_w + 1,
            bottom: y + draw_h + 1,
        },
        RECT {
            left: x - 1,
            top: y,
            right: x,
            bottom: y + draw_h,
        },
        RECT {
            left: x + draw_w,
            top: y,
            right: x + draw_w + 1,
            bottom: y + draw_h,
        },
    ] {
        fill(hdc, &edge, theme::current().rule);
    }

    if clip != 0 {
        let _ = RestoreDC(hdc, clip);
    }
}

/// Geometry shared by the folder painter, wheel scrolling and scrollbar drags.
#[derive(Clone, Copy)]
struct FolderGridGeometry {
    grid: RECT,
    footer: RECT,
    cell_w: i32,
    cell_h: i32,
    cols: usize,
    scroll: i32,
    max_scroll: i32,
    scrollbar: Option<PdfScrollBar>,
}

fn list_inner_area(area: &RECT, dpi: u32) -> RECT {
    RECT {
        left: area.left + scale(14, dpi),
        top: area.top + scale(8, dpi),
        right: (area.right - scale(14, dpi)).max(area.left + scale(14, dpi) + 1),
        bottom: (area.bottom - scale(8, dpi)).max(area.top + scale(8, dpi) + 1),
    }
}

fn folder_grid_geometry(area: &RECT, dpi: u32, count: usize, scroll: i32) -> FolderGridGeometry {
    let footer_height = scale(32, dpi);
    let footer_top = (area.bottom - footer_height).max(area.top);
    let footer = RECT {
        left: area.left,
        top: footer_top,
        right: area.right,
        bottom: area.bottom,
    };
    let grid = RECT {
        left: area.left,
        top: area.top,
        right: (area.right - scale(10, dpi)).max(area.left + scale(10, dpi) + 1),
        bottom: footer_top,
    };
    let avail_w = (grid.right - grid.left).max(1);
    let min_cell_w = scale(FOLDER_CELL_MIN_W, dpi).max(1);
    let cols = ((avail_w / min_cell_w).max(1)) as usize;
    let cell_w = (avail_w / cols as i32).max(1);
    let cell_h = scale(FOLDER_CELL_H, dpi).max(1);

    let rows = count.div_ceil(cols) as i32;
    let total_h = rows * cell_h;
    let viewport_h = (grid.bottom - grid.top).max(1);
    let max_scroll = (total_h - viewport_h).max(0);
    let scroll = scroll.clamp(0, max_scroll);

    let scrollbar = (max_scroll > 0).then(|| {
        let thickness = scale(6, dpi);
        let track = RECT {
            left: area.right - thickness,
            top: grid.top,
            right: area.right,
            bottom: grid.bottom,
        };
        let track_h = (track.bottom - track.top).max(1);
        let thumb_h = ((viewport_h as f32 / total_h.max(1) as f32) * track_h as f32).round() as i32;
        let thumb_h = thumb_h.max(scale(28, dpi)).min(track_h);
        let travel = (track_h - thumb_h).max(0);
        let top = track.top + ((scroll as f32 / max_scroll as f32) * travel as f32).round() as i32;
        PdfScrollBar {
            track,
            thumb: RECT {
                left: track.left,
                top,
                right: track.right,
                bottom: top + thumb_h,
            },
            vertical: true,
            range: max_scroll,
        }
    });

    FolderGridGeometry {
        grid,
        footer,
        cell_w,
        cell_h,
        cols,
        scroll,
        max_scroll,
        scrollbar,
    }
}

/// Trims a grid label so wrapped text fits the two lines under a thumbnail and
/// ends with an ellipsis instead of spilling into the footer.
unsafe fn fit_wrapped_label(hdc: HDC, text: &str, rect: &RECT, font: HFONT) -> String {
    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    let max_height = (rect.bottom - rect.top).max(1);
    let measure = |candidate: &str| -> i32 {
        let mut units: Vec<u16> = candidate.encode_utf16().collect();
        let mut area = *rect;
        area.bottom = area.top;
        DrawTextW(
            hdc,
            &mut units,
            &mut area,
            DT_CENTER | DT_WORDBREAK | DT_CALCRECT | DT_NOPREFIX,
        )
    };
    let result = if measure(text) <= max_height {
        text.to_string()
    } else {
        let chars: Vec<char> = text.chars().collect();
        let mut low = 0usize;
        let mut high = chars.len();
        while low < high {
            let mid = (low + high).div_ceil(2);
            let mut candidate: String = chars[..mid].iter().collect();
            candidate.push('…');
            if measure(&candidate) <= max_height {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        let mut out: String = chars[..low].iter().collect();
        out.push('…');
        out
    };
    SelectObject(hdc, previous);
    result
}

fn folder_extension_label(name: &str) -> String {
    let extension = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("");
    if extension.is_empty() {
        return "文件".to_string();
    }
    let mut label: String = extension.chars().take(4).collect();
    label.make_ascii_uppercase();
    label
}

/// Draws the folder large-thumbnail grid and returns the clickable cells.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_folder(
    hdc: HDC,
    area: &RECT,
    dpi: u32,
    entries: &[FolderEntry],
    total: usize,
    folders: usize,
    files: usize,
    bytes: u64,
    stats_complete: bool,
    thumbs: &[Option<FolderThumb>],
    fonts: &Fonts,
    hover: Option<usize>,
    scroll: &mut i32,
) -> Vec<FolderRow> {
    let palette = theme::current();
    let geometry = folder_grid_geometry(area, dpi, entries.len(), *scroll);
    *scroll = geometry.scroll;

    // Footer: QuickLook-style folder/file/size statistics.
    fill(
        hdc,
        &RECT {
            left: area.left,
            top: geometry.footer.top,
            right: area.right,
            bottom: geometry.footer.top + 1,
        },
        palette.rule,
    );
    let stats = if stats_complete {
        format!("文件夹 {folders} · 文件 {files} · 共 {}", human_size(bytes))
    } else {
        format!(
            "文件夹 {folders}+ · 文件 {files}+ · 至少 {}",
            human_size(bytes)
        )
    };
    let mut stats_rect = RECT {
        left: area.left + scale(4, dpi),
        top: geometry.footer.top,
        right: area.right - scale(220, dpi),
        bottom: area.bottom,
    };
    text_out(
        hdc,
        &stats,
        &mut stats_rect,
        fonts.body,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    if area.right - area.left > scale(560, dpi) {
        let hint = if total > entries.len() {
            format!("仅显示前 {} 项（共 {total} 项）", entries.len())
        } else {
            "单击文件夹进入 · 单击文件预览".to_string()
        };
        let mut hint_rect = RECT {
            left: area.right - scale(220, dpi),
            top: geometry.footer.top,
            right: area.right - scale(4, dpi),
            bottom: area.bottom,
        };
        text_out(
            hdc,
            &hint,
            &mut hint_rect,
            fonts.body,
            palette.dim_fg,
            DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    let saved = SaveDC(hdc);
    if saved != 0 {
        let _ = IntersectClipRect(
            hdc,
            geometry.grid.left,
            geometry.grid.top,
            geometry.grid.right,
            geometry.grid.bottom,
        );
    }

    if entries.is_empty() {
        draw_centered(hdc, &geometry.grid, "此文件夹为空", fonts, palette.dim_fg);
    }

    let rows_count = entries.len().div_ceil(geometry.cols);
    let first_row = if geometry.cell_h > 0 {
        (geometry.scroll / geometry.cell_h).max(0) as usize
    } else {
        0
    };
    let thumb_w = scale(FOLDER_THUMB_BOX_W, dpi);
    let thumb_h = scale(FOLDER_THUMB_BOX_H, dpi);
    let mut rows = Vec::new();

    for row in first_row..rows_count {
        let row_top = geometry.grid.top + row as i32 * geometry.cell_h - geometry.scroll;
        if row_top >= geometry.grid.bottom {
            break;
        }
        if row_top + geometry.cell_h <= geometry.grid.top {
            continue;
        }
        for col in 0..geometry.cols {
            let index = row * geometry.cols + col;
            if index >= entries.len() {
                break;
            }
            let left = geometry.grid.left + col as i32 * geometry.cell_w;
            let rect = RECT {
                left,
                top: row_top,
                right: left + geometry.cell_w,
                bottom: row_top + geometry.cell_h,
            };
            let hit = RECT {
                left: rect.left + scale(2, dpi),
                top: rect.top + scale(2, dpi),
                right: rect.right - scale(2, dpi),
                bottom: rect.bottom - scale(2, dpi),
            };
            if hover == Some(rows.len()) {
                fill_round_rect(hdc, &hit, scale(10, dpi), palette.header_bg);
            }
            let entry = &entries[index];
            rows.push(FolderRow {
                left: hit.left,
                top: hit.top,
                right: hit.right,
                bottom: hit.bottom,
                index,
                action: if entry.is_dir {
                    RowAction::Enter(entry.name.clone())
                } else {
                    RowAction::Open(entry.name.clone())
                },
            });

            let box_left = left + (geometry.cell_w - thumb_w) / 2;
            let box_top = row_top + scale(8, dpi);
            let thumb_box = RECT {
                left: box_left,
                top: box_top,
                right: box_left + thumb_w,
                bottom: box_top + thumb_h,
            };

            if let Some(Some(thumb)) = thumbs.get(index) {
                let thumb_w_px = thumb.width.max(1);
                let thumb_h_px = thumb.height.max(1);
                let fit =
                    (thumb_w as f32 / thumb_w_px as f32).min(thumb_h as f32 / thumb_h_px as f32);
                let draw_w = ((thumb_w_px as f32 * fit).round() as i32).clamp(1, thumb_w);
                let draw_h = ((thumb_h_px as f32 * fit).round() as i32).clamp(1, thumb_h);
                let draw_x = thumb_box.left + (thumb_w - draw_w) / 2;
                let draw_y = thumb_box.top + (thumb_h - draw_h) / 2;
                draw_alpha_raster_rect(
                    hdc,
                    draw_x,
                    draw_y,
                    draw_w,
                    draw_h,
                    &thumb.bgra,
                    thumb.width,
                    thumb.height,
                );
            } else {
                let placeholder = RECT {
                    left: thumb_box.left + scale(18, dpi),
                    top: thumb_box.top + scale(10, dpi),
                    right: thumb_box.right - scale(18, dpi),
                    bottom: thumb_box.bottom - scale(10, dpi),
                };
                fill_round_rect(hdc, &placeholder, scale(12, dpi), palette.header_bg);
                let label = if entry.is_dir {
                    "文件夹".to_string()
                } else {
                    folder_extension_label(&entry.name)
                };
                let mut label_rect = placeholder;
                text_out(
                    hdc,
                    &label,
                    &mut label_rect,
                    fonts.body,
                    palette.accent,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }

            {
                let mut label_rect = RECT {
                    left: left + scale(4, dpi),
                    top: thumb_box.bottom + scale(4, dpi),
                    right: left + geometry.cell_w - scale(4, dpi),
                    bottom: row_top + geometry.cell_h - scale(2, dpi),
                };
                let label = fit_wrapped_label(hdc, &entry.name, &label_rect, fonts.body);
                text_out(
                    hdc,
                    &label,
                    &mut label_rect,
                    fonts.body,
                    palette.title_fg,
                    DT_CENTER | DT_WORDBREAK | DT_NOPREFIX,
                );
            }
        }
    }

    if saved != 0 {
        let _ = RestoreDC(hdc, saved);
    }

    if let Some(bar) = geometry.scrollbar {
        fill_round_rect(hdc, &bar.track, scale(3, dpi), palette.header_bg);
        fill_round_rect(hdc, &bar.thumb, scale(3, dpi), palette.dim_fg);
    }

    rows
}

/// Lays out one directory of a ZIP archive: a summary line, then the same
/// clickable rows as the folder card, with unpacked sizes on the right.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_archive(
    hdc: HDC,
    area: &RECT,
    dpi: u32,
    entries: &[(String, bool, u64)],
    total: usize,
    bytes: u64,
    parts: &[String],
    fonts: &Fonts,
    hover: Option<usize>,
) -> Vec<FolderRow> {
    let summary_text = if parts.is_empty() {
        format!("{total} 个项目 · 解压后 {}", human_size(bytes))
    } else {
        format!(
            "{}/ · {total} 个项目 · 解压后 {}",
            parts.join("/"),
            human_size(bytes)
        )
    };
    let mut summary = RECT {
        left: area.left,
        top: area.top,
        right: area.right - scale(280, dpi),
        bottom: area.top + scale(30, dpi),
    };
    text_out(
        hdc,
        &summary_text,
        &mut summary,
        fonts.title,
        theme::current().title_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
    );

    let hint = "单击文件夹进入 · 单击文件预览";
    let mut hint_rect = RECT {
        left: area.right - scale(330, dpi),
        top: area.top,
        right: area.right,
        bottom: area.top + scale(30, dpi),
    };
    text_out(
        hdc,
        hint,
        &mut hint_rect,
        fonts.body,
        theme::current().dim_fg,
        DT_RIGHT | DT_SINGLELINE | DT_END_ELLIPSIS,
    );

    let row_height = scale(30, dpi);
    let mut y = area.top + scale(38, dpi);
    let mut rows = Vec::new();

    for (name, is_dir, size) in entries {
        if y + row_height > area.bottom {
            break;
        }

        let rect = RECT {
            left: area.left,
            top: y,
            right: area.right,
            bottom: y + row_height,
        };
        if hover == Some(rows.len()) {
            fill_round_rect(hdc, &rect, scale(6, dpi), theme::current().header_bg);
        }
        rows.push(FolderRow {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
            index: 0,
            action: if *is_dir {
                RowAction::Enter(name.clone())
            } else {
                RowAction::Open(name.clone())
            },
        });

        if !*is_dir {
            let mut size_rect = RECT {
                left: rect.right - scale(110, dpi),
                top: rect.top,
                right: rect.right - scale(8, dpi),
                bottom: rect.bottom,
            };
            text_out(
                hdc,
                &human_size(*size),
                &mut size_rect,
                fonts.body,
                theme::current().dim_fg,
                DT_RIGHT | DT_SINGLELINE,
            );
        }

        let marker = if *is_dir { "▸" } else { "·" };
        let mut row = RECT {
            left: rect.left + scale(4, dpi),
            right: if *is_dir {
                rect.right
            } else {
                rect.right - scale(118, dpi)
            },
            ..rect
        };
        text_out(
            hdc,
            &format!("{marker}   {name}"),
            &mut row,
            fonts.body,
            if *is_dir {
                theme::current().title_fg
            } else {
                theme::current().dim_fg
            },
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        y += row_height;
    }

    if total > entries.len() {
        let mut more = RECT {
            left: area.left + scale(4, dpi),
            top: y + scale(2, dpi),
            right: area.right,
            bottom: y + scale(28, dpi),
        };
        text_out(
            hdc,
            &format!("还有 {} 项未列出", total - entries.len()),
            &mut more,
            fonts.body,
            theme::current().dim_fg,
            DT_LEFT | DT_SINGLELINE,
        );
    }

    rows
}

fn fit_into(width: i32, height: i32, max_w: i32, max_h: i32) -> (i32, i32) {
    if width <= 0 || height <= 0 || max_w <= 0 || max_h <= 0 {
        return (0, 0);
    }

    let scale = (max_w as f32 / width as f32)
        .min(max_h as f32 / height as f32)
        .min(1.0);

    (
        (width as f32 * scale).max(1.0) as i32,
        (height as f32 * scale).max(1.0) as i32,
    )
}

/// Width in pixels of `units` in `font`, without touching the caller's selected
/// object.
unsafe fn units_width(hdc: HDC, units: &[u16], font: HFONT) -> i32 {
    if units.is_empty() || font.0.is_null() {
        return 0;
    }
    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    let mut size = SIZE::default();
    let _ = GetTextExtentPoint32W(hdc, units, &mut size);
    SelectObject(hdc, previous);
    size.cx
}

/// Where `offset` (UTF-16 units into the joined runs) sits, in pixels from the
/// start of the line.
unsafe fn x_of_offset(hdc: HDC, runs: &[(HFONT, String)], offset: usize) -> i32 {
    let mut x = 0;
    let mut left = offset;
    for (font, text) in runs {
        let units: Vec<u16> = text.encode_utf16().collect();
        if left <= units.len() {
            return x + units_width(hdc, &units[..left], *font);
        }
        left -= units.len();
        x += units_width(hdc, &units, *font);
    }
    x
}

/// The offset nearest `x`, measured from the start of the joined runs. Snaps
/// to whichever character boundary the cursor is closer to.
unsafe fn offset_at_x(hdc: HDC, runs: &[(HFONT, String)], x: i32) -> usize {
    let mut acc = 0i32;
    let mut offset = 0usize;
    for (font, text) in runs {
        let units: Vec<u16> = text.encode_utf16().collect();
        if units.is_empty() {
            continue;
        }
        let width = units_width(hdc, &units, *font);
        if x < acc + width {
            let room = (x - acc).max(0);
            let mut fitted: i32 = 0;
            let mut size = SIZE::default();
            let previous = SelectObject(hdc, HGDIOBJ(font.0));
            let _ = GetTextExtentExPointW(
                hdc,
                PCWSTR(units.as_ptr()),
                units.len() as i32,
                room,
                Some(&mut fitted),
                None,
                &mut size,
            );
            SelectObject(hdc, previous);
            let mut index = fitted.clamp(0, units.len() as i32) as usize;
            if index < units.len() {
                let cursor = x - acc;
                let before = units_width(hdc, &units[..index], *font);
                let after = units_width(hdc, &units[..index + 1], *font);
                if (cursor - before) > (after - cursor) {
                    index += 1;
                }
            }
            return offset + index.min(units.len());
        }
        acc += width;
        offset += units.len();
    }
    offset
}

/// The word around `offset`, as a UTF-16 range. Non-word characters (spaces,
/// punctuation) count as a word of their own, so a double click there selects
/// just what was clicked.
fn word_range(text: &str, offset: usize) -> (usize, usize) {
    let mut chars: Vec<(usize, usize, char)> = Vec::new();
    let mut unit = 0usize;
    for ch in text.chars() {
        let len = ch.len_utf16();
        chars.push((unit, unit + len, ch));
        unit += len;
    }
    if chars.is_empty() {
        return (0, 0);
    }

    // The character under the caret; at the very end of the line, the last one.
    let index = chars
        .iter()
        .position(|(_, end, _)| offset < *end)
        .unwrap_or(chars.len() - 1);
    let is_word = |ch: char| ch.is_alphanumeric() || ch == '_';
    let (start, end, ch) = chars[index];
    if !is_word(ch) {
        return (start, end);
    }

    let mut lo = index;
    while lo > 0 && is_word(chars[lo - 1].2) {
        lo -= 1;
    }
    let mut hi = index;
    while hi + 1 < chars.len() && is_word(chars[hi + 1].2) {
        hi += 1;
    }
    (chars[lo].0, chars[hi].1)
}

/// Puts plain text on the clipboard for another window of this process (the
/// settings page uses it for "copy version info").
pub(crate) fn copy_text(hwnd: HWND, text: &str) {
    copy_to_clipboard(hwnd, text);
}

/// Copies BGRA pixels (optionally cropped) to the clipboard as PNG and DIB.
/// `transparent` means `bgra` carries premultiplied alpha; opaque sources
/// ignore their stored alpha byte and force full opacity.
pub(crate) fn copy_image_to_clipboard(
    hwnd: HWND,
    bgra: &[u8],
    width: i32,
    height: i32,
    transparent: bool,
    crop: Option<(i32, i32, i32, i32)>,
) {
    if width <= 0 || height <= 0 || bgra.len() < width as usize * height as usize * 4 {
        return;
    }
    let (x0, y0, x1, y1) = crop
        .map(|(x0, y0, x1, y1)| {
            (
                x0.clamp(0, width),
                y0.clamp(0, height),
                x1.clamp(0, width),
                y1.clamp(0, height),
            )
        })
        .unwrap_or((0, 0, width, height));
    let (cw, ch) = (x1 - x0, y1 - y0);
    if cw <= 0 || ch <= 0 || (cw as u64) * (ch as u64) > 100_000_000 {
        return;
    }

    let mut rgba = Vec::with_capacity(cw as usize * ch as usize * 4);
    for y in y0..y1 {
        for x in x0..x1 {
            let index = ((y as usize * width as usize) + x as usize) * 4;
            let b = u32::from(bgra[index]);
            let g = u32::from(bgra[index + 1]);
            let r = u32::from(bgra[index + 2]);
            let a = if transparent {
                u32::from(bgra[index + 3])
            } else {
                255
            };
            let (r, g, b) = if transparent && a > 0 && a < 255 {
                (
                    (r * 255 / a).min(255) as u8,
                    (g * 255 / a).min(255) as u8,
                    (b * 255 / a).min(255) as u8,
                )
            } else {
                (r as u8, g as u8, b as u8)
            };
            rgba.extend_from_slice(&[r, g, b, a as u8]);
        }
    }

    // Uncompressed 24-bit DIB on a white background for apps that only know
    // CF_DIB; PNG carries the original alpha for apps that understand it.
    let stride = ((cw * 3 + 3) / 4) * 4;
    let mut dib = Vec::with_capacity(40 + stride as usize * ch as usize);
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&cw.to_le_bytes());
    dib.extend_from_slice(&ch.to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&24u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&(stride * ch).to_le_bytes());
    dib.extend_from_slice(&[0u8; 16]);
    for row in (0..ch).rev() {
        for x in 0..cw {
            let index = ((row * cw + x) * 4) as usize;
            let a = u32::from(rgba[index + 3]);
            let blend =
                |channel: u8| -> u8 { ((u32::from(channel) * a + 255 * (255 - a)) / 255) as u8 };
            dib.push(blend(rgba[index + 2]));
            dib.push(blend(rgba[index + 1]));
            dib.push(blend(rgba[index]));
        }
        dib.resize(dib.len() + (stride - cw * 3) as usize, 0);
    }

    let mut png = Vec::new();
    let png_encoded = image::RgbaImage::from_raw(cw as u32, ch as u32, rgba)
        .map(|image| {
            image::DynamicImage::ImageRgba8(image)
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .is_ok()
        })
        .unwrap_or(false);

    unsafe fn put_clipboard_format(format: u32, bytes: &[u8]) {
        if format == 0 || bytes.is_empty() {
            return;
        }
        if let Ok(handle) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) {
            if !handle.0.is_null() {
                let ptr = GlobalLock(handle);
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
                    let _ = GlobalUnlock(handle);
                }
                if SetClipboardData(format, Some(HANDLE(handle.0))).is_err() {
                    let _ = GlobalFree(Some(handle));
                }
            }
        }
    }

    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        put_clipboard_format(CF_DIB.0 as u32, &dib);
        if png_encoded {
            let format = RegisterClipboardFormatW(w!("PNG"));
            put_clipboard_format(format, &png);
        }
        let _ = CloseClipboard();
    }
}

/// Puts `text` on the clipboard as CF_UNICODETEXT.
fn copy_to_clipboard(hwnd: HWND, text: &str) {
    if text.is_empty() {
        return;
    }

    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return;
        }
        let _ = EmptyClipboard();

        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = units.len() * size_of::<u16>();
        if let Ok(handle) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
            if !handle.0.is_null() {
                let ptr = GlobalLock(handle);
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(units.as_ptr(), ptr as *mut u16, units.len());
                    let _ = GlobalUnlock(handle);
                }

                if SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(handle.0))).is_err() {
                    // The clipboard refused it, so the block is still ours.
                    let _ = GlobalFree(Some(handle));
                }
            }
        }

        let _ = CloseClipboard();
    }
}

impl State {
    /// Maps a point in client coordinates to the text position under it. Only
    /// text previews have positions; everything else gets `None`.
    unsafe fn hit_test(&self, hdc: HDC, x: i32, y: i32) -> Option<DocPos> {
        let style = match &self.content {
            Content::Text { style, .. } => *style,
            _ => return None,
        };

        let dpi = self.dpi();
        let mut client = RECT::default();
        let _ = GetClientRect(self.hwnd, &mut client);
        let area = content_area(&client, dpi);
        let pad = scale(TEXT_PADDING, dpi);

        if style == TextStyle::Markdown {
            let layout = self.rich.as_ref()?;
            if layout.lines.is_empty() {
                return None;
            }

            let mut line_top = area.top + pad - self.scroll;
            let mut chosen = layout.lines.len() - 1;
            for (index, line) in layout.lines.iter().enumerate() {
                line_top += line.pad;
                if y < line_top + line.height {
                    chosen = index;
                    break;
                }
                line_top += line.height;
            }

            let line = &layout.lines[chosen];
            let base = style_for_kind(line.kind, &self.fonts).0;
            let mut text_left = area.left
                + pad
                + line.indent
                + match line.kind {
                    markdown::Kind::Quote => scale(12, dpi),
                    markdown::Kind::Code => scale(10, dpi),
                    _ => 0,
                };
            if let Some(marker) = marker_for(&line.kind) {
                text_left += measure(hdc, &marker, base) + scale(6, dpi);
            }

            let runs = vis_runs(line, &self.fonts);
            return Some(DocPos {
                line: chosen,
                offset: offset_at_x(hdc, &runs, x - text_left),
            });
        }

        let layout = self.text.as_ref()?;
        if layout.lines.is_empty() {
            return None;
        }

        let code = matches!(layout.style, TextStyle::Code(_));
        let gutter = if code { scale(48, dpi) } else { 0 };
        let top = area.top + pad;
        let line_height = layout.line_height.max(1);
        let raw = (y - top + self.scroll).div_euclid(line_height);
        let chosen = raw.clamp(0, layout.lines.len() as i32 - 1) as usize;

        let font = match layout.style {
            TextStyle::Prose => self.fonts.body,
            TextStyle::Code(_) => self.fonts.mono,
            _ => self.fonts.grid,
        };
        let text_left = area.left + pad + gutter;
        let runs = vec![(font, layout.lines[chosen].text.clone())];
        Some(DocPos {
            line: chosen,
            offset: offset_at_x(hdc, &runs, x - text_left),
        })
    }

    /// Text of one laid-out line, as a reader sees it.
    fn line_text_at(&self, index: usize) -> Option<String> {
        let style = match &self.content {
            Content::Text { style, .. } => *style,
            _ => return None,
        };
        if style == TextStyle::Markdown {
            let layout = self.rich.as_ref()?;
            let line = layout.lines.get(index)?;
            Some(line.spans.iter().map(|(_, text)| text.as_str()).collect())
        } else {
            Some(self.text.as_ref()?.lines.get(index)?.text.clone())
        }
    }

    /// A double click selects the word under the cursor.
    fn word_at(&self, pos: DocPos) -> Option<(DocPos, DocPos)> {
        let text = self.line_text_at(pos.line)?;
        let (lo, hi) = word_range(&text, pos.offset);
        Some((
            DocPos {
                line: pos.line,
                offset: lo,
            },
            DocPos {
                line: pos.line,
                offset: hi,
            },
        ))
    }

    /// A triple click selects the whole visible line.
    fn line_at(&self, pos: DocPos) -> Option<(DocPos, DocPos)> {
        let text = self.line_text_at(pos.line)?;
        Some((
            DocPos {
                line: pos.line,
                offset: 0,
            },
            DocPos {
                line: pos.line,
                offset: text.encode_utf16().count(),
            },
        ))
    }

    /// Maps a window coordinate to a glyph of the active PDF page.
    fn pdf_glyph_at(&self, x: i32, y: i32) -> Option<usize> {
        let doc = self.pdf_doc.as_ref()?;
        let text = self.pdf_text.as_ref()?;
        let (frame_x, frame_y, draw_w, draw_h) = self.pdf_page_frame(doc.active)?;
        if draw_w <= 0 || draw_h <= 0 {
            return None;
        }
        if x < frame_x || x >= frame_x + draw_w || y < frame_y || y >= frame_y + draw_h {
            return None;
        }
        let slot = doc.slots.get(doc.active)?;
        let width = slot.width.max(1);
        let height = slot.height.max(1);
        let px = (x - frame_x) as f32 * (width as f32 / draw_w as f32);
        let py = (y - frame_y) as f32 * (height as f32 / draw_h as f32);
        crate::pdf::glyph_at(text, px, py)
    }

    /// Maps any client point to a page's bitmap pixels, clamping to the page
    /// edge so a drag that leaves the page still updates the selection.
    fn pdf_page_point_clamped(&self, page_index: usize, x: i32, y: i32) -> Option<(i32, i32)> {
        let doc = self.pdf_doc.as_ref()?;
        let slot = doc.slots.get(page_index)?;
        let area = self.image_view_area();
        let scale = self.pdf_scale_for(area);
        let (fx, fy, fw, fh) = self.pdf_page_frame_in(page_index, area, scale);
        if fw <= 0 || fh <= 0 {
            return None;
        }
        let width = slot.width.max(1);
        let height = slot.height.max(1);
        let px = ((x - fx) as f32 / fw as f32 * width as f32).round() as i32;
        let py = ((y - fy) as f32 / fh as f32 * height as f32).round() as i32;
        Some((px.clamp(0, width), py.clamp(0, height)))
    }

    /// Finds the PDF page under a client point and maps it to bitmap pixels.
    fn pdf_page_point_at(&self, x: i32, y: i32) -> Option<(usize, (i32, i32))> {
        let doc = self.pdf_doc.as_ref()?;
        let area = self.image_view_area();
        let scale = self.pdf_scale_for(area);
        for index in 0..doc.slots.len() {
            let (fx, fy, fw, fh) = self.pdf_page_frame_in(index, area, scale);
            if x >= fx && x < fx + fw && y >= fy && y < fy + fh {
                return self
                    .pdf_page_point_clamped(index, x, y)
                    .map(|point| (index, point));
            }
        }
        None
    }

    /// Topmost embedded image under a client point on the active PDF page.
    fn pdf_image_at(&self, x: i32, y: i32) -> Option<(usize, usize)> {
        let (page, point) = self.pdf_page_point_at(x, y)?;
        let doc = self.pdf_doc.as_ref()?;
        if page != doc.active {
            return None;
        }
        let data = doc.slots.get(page)?.data.as_ref()?;
        for (index, image) in data.images.iter().enumerate().rev() {
            let [x0, y0, x1, y1] = image.rect;
            let px = point.0 as f32;
            let py = point.1 as f32;
            if px >= x0 && px <= x1 && py >= y0 && py <= y1 {
                return Some((page, index));
            }
        }
        None
    }

    fn pdf_selection_for_marquee(&self, marquee: &PdfMarquee) -> Option<PdfContentSelection> {
        if !marquee.dragging {
            return None;
        }
        let doc = self.pdf_doc.as_ref()?;
        if doc.active != marquee.page {
            return None;
        }
        let data = doc.slots.get(marquee.page)?.data.as_ref()?;
        let (x0, y0, x1, y1) = marquee.pixel_rect(data.width, data.height)?;
        let (bx0, by0, bx1, by1) = (x0 as f32, y0 as f32, x1 as f32, y1 as f32);
        let crossing = marquee.is_crossing();
        let check = |rect: [f32; 4]| -> bool {
            if crossing {
                // Crossing (right to left): any touch selects the item.
                bx0 <= rect[2] && bx1 >= rect[0] && by0 <= rect[3] && by1 >= rect[1]
            } else {
                // Window (left to right): the box has to cover it completely.
                bx0 <= rect[0] && by0 <= rect[1] && bx1 >= rect[2] && by1 >= rect[3]
            }
        };
        let mut glyphs = Vec::new();
        if let Some(text) = self.pdf_text.as_ref() {
            for (index, glyph) in text.glyphs.iter().enumerate() {
                if glyph.rect.is_some_and(check) {
                    glyphs.push(index);
                }
            }
        }
        let mut images = Vec::new();
        for (index, image) in data.images.iter().enumerate() {
            if check(image.rect) {
                images.push(index);
            }
        }
        if glyphs.is_empty() && images.is_empty() {
            return None;
        }
        Some(PdfContentSelection {
            page: marquee.page,
            glyphs,
            images,
            marquee_rect: Some((x0, y0, x1, y1)),
        })
    }

    /// Double click: the word around the glyph, using the same word rules as
    /// the plain-text viewer (Latin runs, CJK runs, punctuation on its own).
    fn pdf_word_at(&self, index: usize) -> Option<(usize, usize)> {
        let text = self.pdf_text.as_ref()?;
        let glyphs = &text.glyphs;
        if index >= glyphs.len() || glyphs[index].ch.is_whitespace() {
            return None;
        }
        let full: String = glyphs.iter().map(|glyph| glyph.ch).collect();
        let offset16: usize = glyphs[..index]
            .iter()
            .map(|glyph| glyph.ch.len_utf16())
            .sum();
        let (start16, end16) = word_range(&full, offset16);
        if end16 <= start16 {
            return None;
        }
        let mut consumed = 0usize;
        let mut start = None;
        let mut end = None;
        for (i, glyph) in glyphs.iter().enumerate() {
            if start.is_none() && consumed >= start16 {
                start = Some(i);
            }
            consumed += glyph.ch.len_utf16();
            if consumed >= end16 {
                end = Some(i);
                break;
            }
        }
        Some((start?, end?))
    }

    /// Triple click: the whole visual line around the glyph.
    fn pdf_line_at(&self, index: usize) -> Option<(usize, usize)> {
        let text = self.pdf_text.as_ref()?;
        if text.glyphs.is_empty() {
            return None;
        }
        Some(crate::pdf::line_range(&text.glyphs, index))
    }

    fn select_all(&mut self) {
        if matches!(self.content, Content::Image { .. }) {
            self.select_all_image();
            return;
        }
        if self.pdf.is_some() {
            let page = self.pdf_doc.as_ref().map(|doc| doc.active).unwrap_or(0);
            if let Some(text) = self.pdf_text.as_ref() {
                if !text.glyphs.is_empty() {
                    self.pdf_content = Some(PdfContentSelection {
                        page,
                        glyphs: (0..text.glyphs.len()).collect(),
                        images: Vec::new(),
                        marquee_rect: None,
                    });
                }
            }
            return;
        }
        let style = match &self.content {
            Content::Text { style, .. } => *style,
            _ => return,
        };

        let last = if style == TextStyle::Markdown {
            let Some(layout) = self.rich.as_ref() else {
                return;
            };
            let Some(last) = layout.lines.len().checked_sub(1) else {
                return;
            };
            let total: usize = layout.lines[last]
                .spans
                .iter()
                .map(|(_, text)| text.encode_utf16().count())
                .sum();
            (last, total)
        } else {
            let Some(layout) = self.text.as_ref() else {
                return;
            };
            let Some(last) = layout.lines.len().checked_sub(1) else {
                return;
            };
            (last, layout.lines[last].text.encode_utf16().count())
        };

        self.selection = Some(Selection {
            anchor: DocPos { line: 0, offset: 0 },
            focus: DocPos {
                line: last.0,
                offset: last.1,
            },
            dragging: false,
        });
    }

    /// Rebuilds the selected text. Lines cut by the wrapper from the same
    /// source line are stitched back together - with the space the wrapper
    /// ate, if it ate one - and everything else keeps a newline between lines.
    fn selection_text(&self, start: DocPos, end: DocPos) -> Option<String> {
        let style = match &self.content {
            Content::Text { style, .. } => *style,
            _ => return None,
        };

        let mut pieces: Vec<(Vec<u16>, usize, bool)> = Vec::new();
        if style == TextStyle::Markdown {
            let layout = self.rich.as_ref()?;
            for index in start.line..=end.line {
                let line = layout.lines.get(index)?;
                let mut units: Vec<u16> = Vec::new();
                for (_, text) in &line.spans {
                    units.extend(text.encode_utf16());
                }
                let lo = if index == start.line { start.offset } else { 0 }.min(units.len());
                let hi = if index == end.line {
                    end.offset
                } else {
                    units.len()
                }
                .min(units.len());
                pieces.push((units[lo..hi].to_vec(), line.source_line, line.space_before));
            }
        } else {
            let layout = self.text.as_ref()?;
            for index in start.line..=end.line {
                let line = layout.lines.get(index)?;
                let units: Vec<u16> = line.text.encode_utf16().collect();
                let lo = if index == start.line { start.offset } else { 0 }.min(units.len());
                let hi = if index == end.line {
                    end.offset
                } else {
                    units.len()
                }
                .min(units.len());
                pieces.push((units[lo..hi].to_vec(), line.source_line, line.space_before));
            }
        }

        let mut out = String::new();
        let mut previous: Option<usize> = None;
        for (units, source_line, space_before) in pieces {
            if let Some(prev) = previous {
                if prev == source_line {
                    if space_before {
                        out.push(' ');
                    }
                } else {
                    out.push('\n');
                }
            }
            out.push_str(&String::from_utf16_lossy(&units));
            previous = Some(source_line);
        }
        Some(out)
    }

    fn copy_selection(&mut self) {
        if matches!(self.content, Content::Image { .. }) {
            self.copy_image_selection();
            return;
        }
        if matches!(self.content, Content::Pdf) {
            self.copy_pdf_content_selection();
            return;
        }
        let Some(selection) = self.selection else {
            return;
        };
        if selection.is_empty() {
            return;
        }
        let (start, end) = selection.ordered();
        if let Some(text) = self.selection_text(start, end) {
            if !text.is_empty() {
                copy_to_clipboard(self.hwnd, &text);
                crate::log::write(&format!("已复制选中内容（{} 字符）", text.chars().count()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_scrollbar_stays_inside_the_card_and_tracks_progress() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 300,
        };
        assert!(text_overlay_scrollbar(area, 96, 300, 300, 0).is_none());

        let top = text_overlay_scrollbar(area, 96, 300, 900, 0).unwrap();
        let bottom = text_overlay_scrollbar(area, 96, 300, 900, 600).unwrap();
        assert!(top.track.left >= area.left);
        assert!(top.track.right <= area.right);
        assert!(top.track.top >= area.top);
        assert!(top.track.bottom <= area.bottom);
        assert_eq!(top.range, 600);
        assert!(bottom.thumb.top > top.thumb.top);
        assert!(bottom.thumb.bottom <= bottom.track.bottom);
    }

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn image_selection_orders_and_clamps_to_picture() {
        let reversed = ImageSelection {
            anchor: (120, 90),
            focus: (20, 10),
            dragging: false,
        };
        assert_eq!(reversed.pixel_rect(100, 100), Some((20, 10, 100, 90)));
        let click = ImageSelection {
            anchor: (5, 5),
            focus: (5, 5),
            dragging: false,
        };
        assert!(click.is_empty());
        assert_eq!(click.pixel_rect(100, 100), None);
    }

    #[test]
    fn pdf_marquee_orders_clamps_and_detects_crossing() {
        let window = PdfMarquee {
            page: 0,
            start: (20, 10),
            current: (120, 90),
            start_screen: (0, 0),
            dragging: true,
        };
        assert_eq!(window.pixel_rect(100, 100), Some((20, 10, 100, 90)));
        assert!(!window.is_crossing());

        let crossing = PdfMarquee {
            page: 0,
            start: (120, 90),
            current: (20, 10),
            start_screen: (0, 0),
            dragging: true,
        };
        assert_eq!(crossing.pixel_rect(100, 100), Some((20, 10, 100, 90)));
        assert!(crossing.is_crossing());

        let tiny = PdfMarquee {
            page: 0,
            start: (5, 5),
            current: (5, 5),
            start_screen: (0, 0),
            dragging: false,
        };
        assert_eq!(tiny.pixel_rect(100, 100), None);
    }

    #[test]
    fn transparency_detection_and_premultiplication() {
        let mut opaque = vec![10, 20, 30, 255];
        assert!(!prepare_transparency(&mut opaque));
        assert_eq!(opaque, vec![10, 20, 30, 255]);

        // Half-transparent pixel: RGB is scaled by alpha/255.
        let mut rgba = vec![10, 20, 30, 255, 100, 200, 50, 128];
        assert!(prepare_transparency(&mut rgba));
        assert_eq!(&rgba[..4], &[10, 20, 30, 255]);
        assert_eq!(&rgba[4..], &[50, 100, 25, 128]);
    }

    #[test]
    fn break_prefers_spaces_for_latin_text() {
        let run = units("hello brave world");
        // The measurement says 13 characters fit, which would cut "brave" in
        // half; the break moves back to the last space instead.
        assert_eq!(break_point(&run, 13), 12);
        assert_eq!(String::from_utf16_lossy(&run[..12]), "hello brave ");
    }

    #[test]
    fn break_falls_back_to_the_measured_edge_for_cjk() {
        let run = units("中文没有空格可以切");
        assert_eq!(break_point(&run, 4), 4);
    }

    #[test]
    fn break_keeps_the_whole_run_when_it_fits() {
        let run = units("short");
        assert_eq!(break_point(&run, run.len()), run.len());
    }

    #[test]
    fn break_never_returns_zero() {
        // A width narrower than one glyph still has to advance the cursor,
        // otherwise wrapping would loop forever.
        assert_eq!(break_point(&units("x"), 0), 1);
    }

    #[test]
    fn centered_puts_the_window_in_the_middle() {
        // Same arithmetic as `centered`, without needing a monitor attached.
        let (span_w, span_h) = (2560, 1440);
        let (width, height) = (1350, 990);
        assert_eq!((span_w - width) / 2, 605);
        assert_eq!((span_h - height) / 2, 225);
    }

    #[test]
    fn word_range_takes_the_whole_latin_word() {
        let text = "let total = count_1 + 2;";
        let at = text.find("total").unwrap();
        assert_eq!(word_range(text, at + 2), (at, at + 5));
        let at = text.find("count_1").unwrap();
        assert_eq!(word_range(text, at), (at, at + 7));
    }

    #[test]
    fn word_range_treats_cjk_runs_as_words() {
        let text = "这是中文，后面还有";
        assert_eq!(word_range(text, 1), (0, 4));
        // The fullwidth comma is punctuation, so it is a word of its own.
        assert_eq!(word_range(text, 4), (4, 5));
    }

    #[test]
    fn word_range_handles_the_edges_and_empty_text() {
        assert_eq!(word_range("", 0), (0, 0));
        assert_eq!(word_range("hi there", 100), (3, 8));
        assert_eq!(word_range("  word", 0), (0, 1));
        // Astral characters take two UTF-16 units.
        let text = "a😀b";
        assert_eq!(word_range(text, 1), (1, 3));
    }
    #[test]
    fn folder_window_size_does_not_depend_on_item_count() {
        let empty = Content::Folder {
            entries: Vec::new(),
            total: 0,
            folders: 0,
            files: 0,
            bytes: 0,
            stats_complete: true,
        };
        let many = Content::Folder {
            entries: (0..200)
                .map(|index| FolderEntry {
                    name: format!("item-{index}"),
                    is_dir: false,
                })
                .collect(),
            total: 200,
            folders: 0,
            files: 200,
            bytes: 0,
            stats_complete: true,
        };
        assert_eq!(fit_size(&empty, 96, None), fit_size(&many, 96, None));
    }

    #[test]
    fn edge_placement_scales_to_touch_width_or_height() {
        // Wide adaptive window: touches the left/right work-area edges.
        let (x, y, w, h) = edge_placement_in(1000, 400, (100, 50, 1200, 900));
        assert_eq!((x, y, w, h), (100, 260, 1200, 480));
        // Tall adaptive window: touches the top/bottom work-area edges.
        let (x, y, w, h) = edge_placement_in(600, 800, (0, 0, 1200, 900));
        assert_eq!((x, y, w, h), (262, 0, 675, 900));
    }

    #[test]
    fn edge_placement_keeps_aspect_ratio_and_centers() {
        let (x, y, w, h) = edge_placement_in(600, 450, (10, 20, 1200, 720));
        assert_eq!((x, y, w, h), (130, 20, 960, 720));
        assert!(x >= 10 && y >= 20);
        assert!(x + w <= 1210 && y + h <= 740);
    }
}
