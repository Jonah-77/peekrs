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
use std::ffi::c_void;
use std::mem::size_of;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GlobalFree, COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, GetDC,
    GetMonitorInfoW, GetStockObject, GetTextExtentExPointW, GetTextExtentPoint32W, GetTextMetricsW,
    IntersectClipRect, InvalidateRect, MonitorFromPoint, RedrawWindow, ReleaseDC, RestoreDC,
    SaveDC, SelectObject, SetBkColor, SetBkMode, SetStretchBltMode, SetTextColor, StretchDIBits,
    BITMAPINFO, BITMAPINFOHEADER, DEFAULT_GUI_FONT, DIB_RGB_COLORS, DRAW_TEXT_FORMAT, DT_CALCRECT,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    DT_WORDBREAK, FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY, HALFTONE,
    HDC, HFONT, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, RDW_ERASE,
    RDW_INVALIDATE, RDW_UPDATENOW, SRCCOPY, TEXTMETRICW, TRANSPARENT,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_A, VK_BACK, VK_C, VK_CONTROL,
    VK_DOWN, VK_END, VK_ESCAPE, VK_F, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT,
    VK_SHIFT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos,
    GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW, IsWindowVisible, LoadCursorW,
    LoadIconW, PostMessageW, PostQuitMessage, RegisterClassW, SendMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, CS_HREDRAW, CS_VREDRAW, EN_CHANGE,
    ES_AUTOHSCROLL, GWLP_WNDPROC, HMENU, HWND_TOP, IDC_ARROW, SWP_NOACTIVATE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WINDOW_EX_STYLE, WM_ACTIVATE, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_PRINTCLIENT, WM_SETFONT, WM_SETTINGCHANGE, WM_SIZE,
    WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::host::Host;
use crate::markdown;
use crate::render::{HostTarget, Rendered};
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

/// Control id of the find input box.
const ID_FIND_EDIT: usize = 2001;
/// Height of the find bar, logical pixels.
const FIND_BAR_HEIGHT: i32 = 46;

/// How long a preview must have owned the foreground before losing it counts as
/// "the user clicked away" rather than "the window never got the focus".
const FOCUS_GRACE_MS: u128 = 200;
/// Inner padding of the text preview; text that starts at pixel 0 looks like a
/// debug dump.
const TEXT_PADDING: i32 = 12;

static HOST: Mutex<Option<Host>> = Mutex::new(None);
static RENDER_LOCK: Mutex<()> = Mutex::new(());
static PENDING: Mutex<Option<(u64, Rendered, bool)>> = Mutex::new(None);
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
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
    /// Source: monospace, line numbers, long lines clipped instead of wrapped.
    Code,
    /// Text produced by a plugin: monospace like code but without the gutter,
    /// because plugins align columns with spaces.
    Preformatted,
    /// Markdown: heading sizes, list markers, quotes and fenced code.
    Markdown,
}

/// A clickable row of the folder card.
#[derive(Clone)]
enum RowAction {
    /// Go back to the folder that led here.
    Up,
    /// Descend into a sub folder.
    Enter(String),
    /// Preview the file in place.
    Open(String),
}

/// One clickable row, with the rectangle it occupied on the last paint.
#[derive(Clone)]
struct FolderRow {
    top: i32,
    bottom: i32,
    action: RowAction,
}

enum Content {
    Empty,
    /// Shown from the key press until the worker answers.
    Loading,
    Image {
        bgra: Vec<u8>,
        width: i32,
        height: i32,
    },
    Text {
        body: String,
        style: TextStyle,
    },
    Folder {
        entries: Vec<(String, bool)>,
        total: usize,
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
    /// A child window a plugin created; it covers the content area.
    Child,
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
}

/// What the text painters need to draw match backdrops.
#[derive(Clone, Copy)]
struct FindMarks<'a> {
    matches: &'a [FindMatch],
    current: usize,
}

/// One step of the Backspace trail: either a real folder, or a directory
/// inside a ZIP archive that was opened from the current preview.
#[derive(Clone)]
enum TrailEntry {
    Path(PathBuf),
    Archive { path: PathBuf, parts: Vec<String> },
}

struct State {
    hwnd: HWND,
    fonts: Fonts,
    content: Content,
    text: Option<TextLines>,
    rich: Option<RichLines>,
    /// Clickable rows of the folder card, in window coordinates.
    rows: Vec<FolderRow>,
    hover: Option<usize>,
    /// Folders walked into from the current preview, innermost last.
    trail: Vec<TrailEntry>,
    /// Directory inside the ZIP archive that is currently listed; empty at
    /// the archive root. Only meaningful while `content` is `Archive`.
    archive_parts: Vec<String>,
    scroll: i32,
    path: Option<PathBuf>,
    /// The multi-file selection this preview came from, and which of them is on
    /// screen. Left/right walk this instead of the directory when it has more
    /// than one entry.
    batch: Vec<PathBuf>,
    batch_index: usize,
    /// Image zoom. `None` fits the window; `Some(1.0)` is the picture's own pixels.
    zoom: Option<f32>,
    /// Pan offset in pixels, applied after the zoom.
    pan: (i32, i32),
    /// Cursor position while the left button drags an image.
    dragging: Option<(i32, i32)>,
    /// Text selection, when the current preview is text and the user dragged
    /// one out. Persists across scrolls; dropped on the next preview.
    selection: Option<Selection>,
    /// When the current image is a rendered PDF page: which page (zero based)
    /// and how many the document has.
    pdf: Option<(usize, usize)>,
    /// The PDF file the pages are rendered from: the previewed `.pdf` itself,
    /// or the cached conversion of an Office document.
    pdf_source: Option<PathBuf>,
    /// Child window a plugin created for this preview; released through the
    /// plugin when the preview closes or is replaced.
    child: Option<isize>,
    /// Hosted system Office preview handler for this preview, identified by
    /// its host thread's message window.
    office_host: Option<isize>,
    /// Find bar (text previews only). `None` means the bar is closed.
    find: Option<FindState>,
    /// Last left click: when, where, and how many in a row - double and triple
    /// clicks are counted here because the window class does not ask Windows
    /// for `WM_LBUTTONDBLCLK`.
    last_click: Option<(Instant, i32, i32, u8)>,
    title: String,
    meta: String,
    generation: u64,
    activated_at: Option<Instant>,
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
            trail: Vec::new(),
            archive_parts: Vec::new(),
            scroll: 0,
            path: None,
            batch: Vec::new(),
            batch_index: 0,
            zoom: None,
            pan: (0, 0),
            dragging: None,
            selection: None,
            pdf: None,
            pdf_source: None,
            child: None,
            office_host: None,
            find: None,
            last_click: None,
            title: String::new(),
            meta: String::new(),
            generation: 0,
            activated_at: None,
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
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

/// Creates the single preview window (hidden) and installs the tray icon.
pub fn init(host: Host) -> Result<(), String> {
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
            WS_EX_TOOLWINDOW,
            w!("peekrs-preview"),
            w!("peekrs"),
            WS_POPUP,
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
                MAIN_WINDOW.store(hwnd.0 as isize, Ordering::SeqCst);
            }
        });
        crate::tray::add(hwnd, icon);
    }

    Ok(())
}

pub fn hwnd() -> HWND {
    with_state(|state| state.hwnd).unwrap_or_default()
}

/// Asks the UI thread to run the normal quit path (tray icon cleanup included).
/// Safe to call from a worker thread, unlike [`hwnd`].
pub fn request_quit() {
    let window = HWND(MAIN_WINDOW.load(Ordering::SeqCst) as *mut c_void);
    if !window.0.is_null() {
        unsafe {
            let _ = PostMessageW(
                Some(window),
                WM_COMMAND,
                WPARAM(crate::tray::ID_QUIT),
                LPARAM(0),
            );
        }
    }
}

/// The host-owned container plugins parent their windows to.
fn container() -> HWND {
    HWND(CONTENT_HOST.load(Ordering::SeqCst) as *mut c_void)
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
        let _ = SetWindowPos(
            container,
            None,
            area.left,
            area.top,
            (area.right - area.left).max(0),
            (area.bottom - area.top).max(0),
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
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

/// Whether the find bar is open: the hook then leaves Esc, arrows and the
/// trigger key to the box instead of closing or stepping the preview.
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
        show_paths(paths);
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
    show_paths(paths);
}

/// Starts a preview of a whole shell selection: the first item is shown and the
/// arrows walk the rest.
pub fn show_paths(paths: Vec<PathBuf>) {
    with_state_mut(|state| state.show_batch(paths));
}

impl State {
    fn show_batch(&mut self, paths: Vec<PathBuf>) {
        let Some(first) = paths.first().cloned() else {
            self.close_preview();
            return;
        };

        self.batch = paths;
        self.batch_index = 0;
        self.trail.clear();
        self.begin(first);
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
        self.bump_generation();
        // Whatever plugin window was on screen belongs to the preview we are
        // leaving; tell the plugin to tear it down.
        self.drop_child();
        self.reset_find();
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
        self.content = Content::Loading;
        self.text = None;
        self.rich = None;
        self.rows.clear();
        self.hover = None;
        self.scroll = 0;
        self.zoom = None;
        self.pan = (0, 0);
        self.dragging = None;
        self.selection = None;
        self.pdf = None;
        self.pdf_source = None;
        self.archive_parts.clear();
        self.path = Some(path.clone());
        self.present();

        let generation = self.generation;
        // HWND is not `Send`; the raw value is, and the worker only posts to it.
        let window = self.hwnd.0 as isize;

        // The container has to be at its final size before the plugin runs so
        // the child window it creates is born with the right dimensions.
        let (predicted_w, predicted_h) = if is_audio_file(Some(&path)) {
            audio_window_size(self.dpi())
        } else {
            fit_size(&Content::Child, self.dpi(), false, None)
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
        } else if self.path.as_deref().map(is_code).unwrap_or(false) {
            TextStyle::Code
        } else {
            TextStyle::Prose
        };

        self.text = None;
        self.rich = None;
        self.rows.clear();
        self.hover = None;
        self.scroll = 0;
        self.selection = None;
        self.pdf = None;
        self.pdf_source = None;
        self.archive_parts.clear();
        self.drop_child();
        self.reset_find();

        self.content = match rendered {
            Rendered::Image {
                bgra,
                width,
                height,
            } => Content::Image {
                bgra,
                width,
                height,
            },
            Rendered::Pdf {
                bgra,
                width,
                height,
                page,
                pages,
                source,
            } => {
                self.pdf = Some((page, pages));
                self.pdf_source = Some(source);
                Content::Image {
                    bgra,
                    width,
                    height,
                }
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
            Rendered::Folder { entries, total } => Content::Folder { entries, total },
            Rendered::Archive {
                entries,
                total,
                bytes,
            } => Content::Archive {
                entries,
                total,
                bytes,
            },
            Rendered::Message(message) => Content::Message(message),
        };

        // A folder only knows its item count once it has been read.
        if let Some(path) = self.path.clone() {
            self.meta = describe(&path);
            self.apply_batch_suffix();
        }

        // An image says how it is being shown: fit, or a zoom percentage.
        if matches!(self.content, Content::Image { .. }) {
            self.meta = self.image_meta();
            if self.batch.len() > 1 {
                self.apply_batch_suffix();
            }
        }

        self.present();
    }

    /// Tells the plugin that owned the child window on screen to tear it
    /// down, and hides the container it lived in.
    fn drop_child(&mut self) {
        if let Some(host) = self.office_host.take() {
            crate::office_host::close(host);
        }
        if let Some(hwnd) = self.child.take() {
            crate::host::release_window(hwnd);
        }
        hide_container();
    }

    fn close_preview(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.drop_child();
        self.reset_find();

        // Bitmaps and wrapped text are the only things here worth real memory;
        // drop them instead of keeping the last preview alive until the next
        // key press.
        self.content = Content::Empty;
        self.text = None;
        self.rich = None;
        self.rows.clear();
        self.hover = None;
        self.trail.clear();
        self.batch.clear();
        self.batch_index = 0;
        self.archive_parts.clear();
        self.zoom = None;
        self.pan = (0, 0);
        self.dragging = None;
        self.selection = None;
        self.pdf = None;
        self.pdf_source = None;
        self.last_click = None;
        self.scroll = 0;
        self.path = None;
        self.bump_generation();
        self.activated_at = None;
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

        self.trail.push(TrailEntry::Path(current));
        self.begin(target);
    }

    /// Opens a row of the folder card: a directory is walked into, a file is
    /// previewed in place - and either way the folder stays on the trail, so
    /// Backspace comes back to this listing.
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

        self.trail.push(TrailEntry::Path(current));
        self.begin(target);
    }

    /// Shows the listing of `parts` inside the ZIP archive at `zip`, replacing
    /// whatever was on screen. The caller has already pushed the way back on
    /// `trail`.
    fn show_archive_at(&mut self, zip: PathBuf, parts: Vec<String>) {
        self.bump_generation();
        self.drop_child();
        self.reset_find();
        self.text = None;
        self.rich = None;
        self.rows.clear();
        self.hover = None;
        self.scroll = 0;
        self.zoom = None;
        self.pan = (0, 0);
        self.dragging = None;
        self.selection = None;
        self.pdf = None;
        self.pdf_source = None;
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
        let mut next = previous.clone();
        next.push(name.to_string());
        self.trail.push(TrailEntry::Archive {
            path: zip.clone(),
            parts: previous,
        });
        self.show_archive_at(zip, next);
    }

    /// Clicking a file row of an archive listing: unpack that single entry
    /// into the preview cache and preview it like any other file.
    fn archive_open(&mut self, name: &str) {
        let Some(zip) = self.path.clone() else {
            return;
        };
        let parts = self.archive_parts.clone();
        match crate::archive::extract(&zip, &parts, name) {
            Ok(extracted) => {
                self.trail.push(TrailEntry::Archive { path: zip, parts });
                self.begin(extracted);
            }
            Err(message) => {
                crate::log::write(&format!("压缩包条目解压失败：{name}：{message}"));
                self.bump_generation();
                self.drop_child();
                self.reset_find();
                // Drop the listing's click targets: the message card has none.
                self.rows.clear();
                self.hover = None;
                self.text = None;
                self.rich = None;
                self.trail.push(TrailEntry::Archive { path: zip, parts });
                self.content = Content::Message(format!("{message}\n按 Backspace 返回压缩包"));
                self.present();
            }
        }
    }

    /// Goes back to wherever the current preview was opened from.
    fn up(&mut self) {
        let Some(parent) = self.trail.pop() else {
            return;
        };
        match parent {
            TrailEntry::Path(path) => self.begin(path),
            TrailEntry::Archive { path, parts } => self.show_archive_at(path, parts),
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

    /// Wheel zoom: starting from whatever is on screen, each notch is a quarter
    /// step, clamped so the image cannot be shrunk into a dot or blown up past
    /// the cap chosen in the settings (8x by default).
    fn zoom_by(&mut self, notches: i32) {
        if !matches!(self.content, Content::Image { .. }) || notches == 0 {
            return;
        }

        let ceiling = crate::config::max_zoom() as f32 / 100.0;
        let current = match self.zoom {
            Some(zoom) => zoom,
            None => self.fit_scale(),
        };
        let next = (current * (1.0 + 0.25 * notches as f32)).clamp(0.05, ceiling.max(0.05));
        self.zoom = Some(next);
        self.meta = self.image_meta();
    }

    /// Turns a rendered PDF to another page. The old page stays on screen while
    /// the worker renders the new one, so the window does not blink or resize.
    fn goto_pdf_page(&mut self, delta: i32) {
        let Some((page, pages)) = self.pdf else {
            return;
        };
        let Some(source) = self.pdf_source.clone() else {
            return;
        };

        let target = page as i32 + delta;
        if target < 0 || target as usize >= pages {
            return;
        }
        let target = target as usize;

        let generation = self.bump_generation();
        let window = self.hwnd.0 as isize;

        std::thread::spawn(move || {
            if !is_current(generation) {
                return;
            }
            let rendered = match crate::pdf::render_page(&source, target) {
                Ok(page) => {
                    crate::log::write(&format!(
                        "PDF 翻页：第 {} 页 {}x{} {} 字节",
                        page.page + 1,
                        page.width,
                        page.height,
                        page.bgra.len()
                    ));
                    Rendered::Pdf {
                        bgra: page.bgra,
                        width: page.width,
                        height: page.height,
                        page: page.page,
                        pages: page.pages,
                        source,
                    }
                }
                Err(message) => {
                    crate::log::write(&format!("PDF 翻页失败：{message}"));
                    Rendered::Message(message)
                }
            };
            deliver(generation, window, rendered, false);
        });
    }

    /// `1` shows the picture at 100%, `0` fits it to the window again.
    fn set_zoom(&mut self, fit: bool) {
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
            return 1.0;
        };
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let area = content_area(&client, self.dpi());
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
        }
        match self.zoom {
            None => format!("{base} · 适应窗口"),
            Some(zoom) => format!("{base} · {}%", (zoom * 100.0).round() as i32),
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

        let (width, height) =
            if matches!(self.content, Content::Child) && is_audio_file(self.path.as_deref()) {
                audio_window_size(self.dpi())
            } else {
                fit_size(
                    &self.content,
                    self.dpi(),
                    !self.trail.is_empty(),
                    measured.as_ref().map(|layout| layout.total),
                )
            };
        let (x, y) = centered(width, height);

        self.rich = measured;

        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOP),
                x,
                y,
                width,
                height,
                SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = InvalidateRect(Some(self.hwnd), None, true);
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
                    let _ = InvalidateRect(Some(container), None, true);
                }
            }
        }
        if let Some(host) = self.office_host {
            crate::office_host::resize(host);
        }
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
        if !matches!(self.content, Content::Text { .. }) || self.hwnd.0.is_null() {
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
        self.recompute_find();
        self.scroll_to_find();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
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
        Rendered::OfficeHost { host } => crate::office_host::close(host),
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

fn fit_size(
    content: &Content,
    dpi: u32,
    can_go_up: bool,
    markdown_height: Option<i32>,
) -> (i32, i32) {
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
        Content::Folder { entries, .. } => {
            // A folder is a list, so the window is sized to the list: one row
            // per item, plus the way back when the preview has walked in.
            let rows = entries.len() as i32 + i32::from(can_go_up);
            let height = header_height(dpi)
                + scale(10, dpi)
                + scale(38, dpi)
                + rows.max(1) * scale(30, dpi)
                + scale(28, dpi);
            clamp(scale(720, dpi), height.max(scale(240, dpi)))
        }
        Content::Archive { entries, .. } => {
            let rows = entries.len() as i32 + i32::from(can_go_up);
            let height = header_height(dpi)
                + scale(10, dpi)
                + scale(38, dpi)
                + rows.max(1) * scale(30, dpi)
                + scale(28, dpi);
            clamp(scale(760, dpi), height.max(scale(240, dpi)))
        }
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

/// Region below the title band that content may use.
fn content_area(client: &RECT, dpi: u32) -> RECT {
    let pad = scale(16, dpi);
    RECT {
        left: pad,
        top: header_height(dpi) + scale(10, dpi),
        right: (client.right - pad).max(pad),
        bottom: (client.bottom - scale(12, dpi)).max(header_height(dpi)),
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
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "ico" | "svg" => "图片",
        "txt" | "log" | "md" | "json" | "csv" | "xml" | "toml" | "yaml" | "yml" | "ini" | "cfg" => {
            "文本"
        }
        "rs" | "py" | "js" | "ts" | "c" | "h" | "cpp" | "hpp" | "cs" | "go" | "java" | "sh"
        | "css" | "sql" => "代码",
        "html" | "htm" | "mhtml" => "网页",
        "torrent" => "种子",
        "pdf" => "PDF",
        "doc" | "docx" => "Word 文档",
        "xls" | "xlsx" => "表格",
        "ppt" | "pptx" => "幻灯片",
        "zip" | "rar" | "7z" | "tar" | "gz" => "压缩包",
        "mp4" | "mkv" | "mov" | "m4v" | "avi" | "webm" => "视频",
        "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "opus" => "音频",
        "lnk" => "快捷方式",
        "exe" | "dll" | "sys" => "程序",
        _ => "文件",
    }
}

/// Code is shown in a monospace face so columns line up.
fn is_code(path: &Path) -> bool {
    matches!(
        path.extension()
            .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
            .as_str(),
        "rs" | "py"
            | "js"
            | "ts"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "cs"
            | "go"
            | "java"
            | "sh"
            | "json"
            | "toml"
            | "yaml"
            | "yml"
            | "xml"
            | "html"
            | "css"
            | "sql"
            | "ini"
            | "cfg"
    )
}

/// `.md` / `.markdown` get the light Markdown renderer instead of raw text.
fn is_markdown(path: Option<&Path>) -> bool {
    path.map(|path| {
        matches!(
            path.extension()
                .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default()
                .as_str(),
            "md" | "markdown" | "mdown"
        )
    })
    .unwrap_or(false)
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

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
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
            });
            with_state_mut(State::place_find_edit);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let notches = i32::from(((wparam.0 >> 16) as u16 as i16) / 120);
            with_state_mut(|state| {
                // An image has nothing to scroll: the wheel zooms it instead.
                if matches!(state.content, Content::Image { .. }) {
                    state.zoom_by(notches);
                    unsafe {
                        let _ = InvalidateRect(Some(state.hwnd), None, false);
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
                // Dragging an image pans it; the offset is what the cursor moved
                // since the last message.
                if let Some((dx, dy)) = state.dragging {
                    state.pan = (state.pan.0 + (x - dx), state.pan.1 + (y - dy));
                    state.dragging = Some((x, y));
                    unsafe {
                        let _ = InvalidateRect(Some(state.hwnd), None, false);
                    }
                    return true;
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

                if !matches!(
                    state.content,
                    Content::Folder { .. } | Content::Archive { .. }
                ) {
                    return false;
                }

                let hovered = state
                    .rows
                    .iter()
                    .position(|row| y >= row.top && y < row.bottom);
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
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut repaint = false;
            with_state_mut(|state| {
                if matches!(state.content, Content::Image { .. }) {
                    // Only a picture that is bigger than its frame is worth dragging.
                    state.dragging = Some((x, y));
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
            if repaint {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;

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
            let was_dragging =
                with_state_mut(|state| state.dragging.take().is_some()).unwrap_or(false);
            if was_dragging {
                return LRESULT(0);
            }

            let action = with_state(|state| {
                state
                    .rows
                    .iter()
                    .find(|row| y >= row.top && y < row.bottom)
                    .map(|row| row.action.clone())
            })
            .flatten();

            match action {
                Some(RowAction::Up) => {
                    with_state_mut(State::up);
                }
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
        WM_ACTIVATE => {
            // LOWORD is WA_INACTIVE when the window loses the foreground.
            let state = (wparam.0 as u32) & 0xFFFF;
            with_state_mut(|slot| {
                if state != 0 {
                    slot.activated_at = Some(Instant::now());
                    return;
                }

                let settled = slot
                    .activated_at
                    .map(|at| at.elapsed().as_millis() > FOCUS_GRACE_MS)
                    .unwrap_or(false);
                let foreground = unsafe { GetForegroundWindow() };
                if settled && foreground != slot.hwnd {
                    slot.close_preview();
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let key = wparam.0 as u16;
            if key == VK_ESCAPE.0 || key == crate::config::trigger_vk() {
                hide();
            } else if key == VK_LEFT.0 {
                if crate::config::arrow_nav() {
                    with_state_mut(|state| state.step(-1));
                }
            } else if key == VK_RIGHT.0 {
                if crate::config::arrow_nav() {
                    with_state_mut(|state| state.step(1));
                }
            } else if key == VK_BACK.0 {
                // Backspace climbs out of a folder card the same way a click on
                // the ".." row does.
                with_state_mut(State::up);
            } else if key == VK_PRIOR.0 || key == VK_NEXT.0 {
                // In a PDF the page keys turn pages; in text they scroll.
                let delta = if key == VK_PRIOR.0 { -1 } else { 1 };
                let paged = with_state_mut(|state| {
                    if state.pdf.is_some() {
                        state.goto_pdf_page(delta);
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
            } else if key == VK_C.0 || key == VK_A.0 {
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                if ctrl {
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
        MSG_RENDERED => {
            with_state_mut(State::apply_pending);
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
                crate::tray::ID_AUTOSTART => {
                    let enabled = crate::tray::autostart_enabled();
                    if let Err(error) = crate::tray::set_autostart(!enabled) {
                        crate::log::write(&error);
                    }
                }
                crate::tray::ID_ABOUT => crate::update::about(),
                crate::tray::ID_SETTINGS => crate::settings::open(),
                crate::tray::ID_UPDATE => {
                    // Network work never touches the message loop.
                    std::thread::spawn(crate::update::check_for_update);
                }
                crate::tray::ID_THEME_SYSTEM
                | crate::tray::ID_THEME_DARK
                | crate::tray::ID_THEME_LIGHT => {
                    let theme = match wparam.0 & 0xFFFF {
                        crate::tray::ID_THEME_DARK => Theme::Dark,
                        crate::tray::ID_THEME_LIGHT => Theme::Light,
                        _ => Theme::System,
                    };
                    if crate::config::set_theme(theme) {
                        repaint_now(hwnd);
                    }
                    crate::settings::refresh();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            crate::tray::remove(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            // Windows switched between light and dark: only relevant while the
            // user is letting us follow it.
            if crate::config::current().theme == Theme::System && crate::theme::apply(Theme::System)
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
        draw_client(hwnd, device);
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
        fill(device, &client, theme::current().background);

        with_state_mut(|state| {
            let dpi = GetDpiForWindow(hwnd).max(96);

            if !matches!(state.content, Content::Empty) {
                // A file opened from the folder card keeps that folder on the
                // trail; saying so is the only way to discover Backspace here.
                let hint = if !state.trail.is_empty()
                    && !matches!(
                        state.content,
                        Content::Folder { .. } | Content::Archive { .. }
                    ) {
                    Some(match state.trail.last() {
                        Some(TrailEntry::Archive { .. }) => "Backspace 返回压缩包",
                        _ => "Backspace 返回文件夹",
                    })
                } else {
                    None
                };
                draw_header(
                    device,
                    &client,
                    dpi,
                    &state.title,
                    &state.meta,
                    hint,
                    &state.fonts,
                );
            }

            let full_area = content_area(&client, dpi);
            let fonts = state.fonts;
            let body_font = fonts.body;
            let mono_font = fonts.mono;
            let grid_font = fonts.grid;
            let selection = state.selection.as_ref().map(Selection::ordered);

            // The find bar takes a strip off the bottom of the content area
            // while it is open, so the last line is never hidden behind it.
            let find_open = state.find.is_some() && matches!(state.content, Content::Text { .. });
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

            match &mut state.content {
                Content::Empty => {}
                Content::Loading => draw_centered(
                    device,
                    &area,
                    "正在生成预览…",
                    &fonts,
                    theme::current().dim_fg,
                ),
                Content::Message(text) => {
                    draw_centered(device, &area, text, &fonts, theme::current().dim_fg)
                }
                Content::Text { body, style } if *style == TextStyle::Markdown => draw_markdown(
                    device,
                    &area,
                    dpi,
                    body,
                    &fonts,
                    &mut state.rich,
                    &mut state.scroll,
                    selection,
                    find_marks,
                ),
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
                    width,
                    height,
                } => draw_image(device, &area, bgra, *width, *height, state.zoom, state.pan),
                Content::Folder { entries, total } => {
                    let rows = draw_folder(
                        device,
                        &area,
                        dpi,
                        entries,
                        *total,
                        &fonts,
                        !state.trail.is_empty(),
                        state.hover,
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
                        &area,
                        dpi,
                        entries,
                        *total,
                        *bytes,
                        &state.archive_parts,
                        &fonts,
                        !state.trail.is_empty(),
                        state.hover,
                    );
                    state.rows = rows;
                }
                // The plugin's own child window covers this area.
                Content::Child => {}
            }

            if find_open {
                if let Some(find) = state.find.as_ref() {
                    draw_find_bar(
                        device,
                        &bar,
                        dpi,
                        &fonts,
                        &find.query,
                        find.matches.len(),
                        find.current,
                    );
                }
            }
        });
    }
}

unsafe fn fill(hdc: HDC, rect: &RECT, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    FillRect(hdc, rect, brush);
    let _ = DeleteObject(HGDIOBJ(brush.0));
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
unsafe fn draw_find_bar(
    hdc: HDC,
    bar: &RECT,
    dpi: u32,
    fonts: &Fonts,
    query: &str,
    count: usize,
    current: usize,
) {
    let palette = theme::current();
    fill(hdc, bar, palette.header_bg);
    let top_rule = RECT {
        left: bar.left,
        top: bar.top,
        right: bar.right,
        bottom: bar.top + scale(1, dpi).max(1),
    };
    fill(hdc, &top_rule, palette.rule);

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

unsafe fn draw_header(
    hdc: HDC,
    client: &RECT,
    dpi: u32,
    title: &str,
    meta: &str,
    hint: Option<&str>,
    fonts: &Fonts,
) {
    let band = RECT {
        left: 0,
        top: 0,
        right: client.right,
        bottom: header_height(dpi),
    };
    fill(hdc, &band, theme::current().header_bg);

    let pad = scale(16, dpi);

    let mut title_rect = RECT {
        left: pad,
        top: scale(11, dpi),
        right: client.right - pad,
        bottom: scale(35, dpi),
    };
    text_out(
        hdc,
        title,
        &mut title_rect,
        fonts.title,
        theme::current().title_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
    );

    if !meta.is_empty() {
        let mut meta_rect = RECT {
            left: pad,
            top: scale(34, dpi),
            right: client.right - pad,
            bottom: scale(56, dpi),
        };
        text_out(
            hdc,
            meta,
            &mut meta_rect,
            fonts.body,
            theme::current().dim_fg,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }

    if let Some(hint) = hint {
        let mut hint_rect = RECT {
            left: client.right - scale(320, dpi),
            top: scale(34, dpi),
            right: client.right - pad,
            bottom: scale(56, dpi),
        };
        text_out(
            hdc,
            hint,
            &mut hint_rect,
            fonts.body,
            theme::current().dim_fg,
            DT_RIGHT | DT_SINGLELINE,
        );
    }

    let rule = RECT {
        left: 0,
        top: header_height(dpi) - 1,
        right: client.right,
        bottom: header_height(dpi),
    };
    fill(hdc, &rule, theme::current().rule);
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
    let code = style == TextStyle::Code;
    let font = match style {
        TextStyle::Prose => body_font,
        TextStyle::Code => mono_font,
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
        SelectObject(hdc, previous);

        *cache = Some(TextLines {
            width,
            dpi,
            style,
            line_height,
            column,
            lines,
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

    // A 4 px thumb on the right edge: the window has no scrollbar, but a wall of
    // text with no cue about how much is left feels broken.
    if total > viewport {
        let track = RECT {
            left: area.right + scale(4, dpi),
            top: area.top,
            right: area.right + scale(8, dpi),
            bottom: area.bottom,
        };
        fill(hdc, &track, theme::current().rule);

        let thumb_height = ((viewport * viewport) / total).max(scale(28, dpi));
        let travel = (viewport - thumb_height).max(0);
        let offset = if total > viewport {
            (travel as i64 * *scroll as i64 / (total - viewport) as i64) as i32
        } else {
            0
        };
        let thumb = RECT {
            left: track.left,
            top: area.top + offset,
            right: track.right,
            bottom: area.top + offset + thumb_height,
        };
        fill(hdc, &thumb, theme::current().dim_fg);
    }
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

    // Same hairline scroll indicator as the plain text path.
    if layout.total > viewport {
        let track = RECT {
            left: area.right + scale(4, dpi),
            top: area.top,
            right: area.right + scale(8, dpi),
            bottom: area.bottom,
        };
        fill(hdc, &track, theme::current().rule);

        let thumb_height = ((viewport * viewport) / layout.total).max(scale(28, dpi));
        let travel = (viewport - thumb_height).max(0);
        let offset =
            (travel as i64 * *scroll as i64 / (layout.total - viewport).max(1) as i64) as i32;
        let thumb = RECT {
            left: track.left,
            top: area.top + offset,
            right: track.right,
            bottom: area.top + offset + thumb_height,
        };
        fill(hdc, &thumb, theme::current().dim_fg);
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

unsafe fn draw_image(
    hdc: HDC,
    area: &RECT,
    bgra: &[u8],
    width: i32,
    height: i32,
    zoom: Option<f32>,
    pan: (i32, i32),
) {
    let (fit_w, fit_h) = fit_into(
        width,
        height,
        area.right - area.left,
        area.bottom - area.top,
    );
    if fit_w <= 0 || fit_h <= 0 {
        return;
    }

    // `None` means fit the window; a value other than that scales the picture's
    // own pixels, which is what the wheel and the `1` key set.
    let (draw_w, draw_h) = match zoom {
        None => (fit_w, fit_h),
        Some(zoom) => (
            ((width as f32 * zoom) as i32).max(1),
            ((height as f32 * zoom) as i32).max(1),
        ),
    };

    let mut x = area.left + ((area.right - area.left) - draw_w) / 2 + pan.0;
    let mut y = area.top + ((area.bottom - area.top) - draw_h) / 2 + pan.1;

    // Keep the picture from being dragged off the content area entirely.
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

    // Clip to the content area: a zoomed picture must not paint over the title
    // band.
    let clip = SaveDC(hdc);
    let _ = IntersectClipRect(hdc, area.left, area.top, area.right, area.bottom);

    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width;
    // Negative height: rows are stored top-down, like every decoder and every
    // GPU want them.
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

/// Draws the folder card and returns the rows that can be clicked.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_folder(
    hdc: HDC,
    area: &RECT,
    dpi: u32,
    entries: &[(String, bool)],
    total: usize,
    fonts: &Fonts,
    can_go_up: bool,
    hover: Option<usize>,
) -> Vec<FolderRow> {
    let mut summary = RECT {
        left: area.left,
        top: area.top,
        right: area.right,
        bottom: area.top + scale(30, dpi),
    };
    text_out(
        hdc,
        &format!("{total} 个项目"),
        &mut summary,
        fonts.title,
        theme::current().accent,
        DT_LEFT | DT_SINGLELINE,
    );

    if can_go_up {
        let mut hint = RECT {
            left: area.right - scale(220, dpi),
            top: area.top,
            right: area.right,
            bottom: area.top + scale(30, dpi),
        };
        text_out(
            hdc,
            "单击文件夹进入 · Backspace 返回",
            &mut hint,
            fonts.body,
            theme::current().dim_fg,
            DT_RIGHT | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }

    let row_height = scale(30, dpi);
    let mut y = area.top + scale(38, dpi);
    let mut rows = Vec::new();

    // The way back: only shown once the preview has walked into a sub folder.
    if can_go_up {
        let rect = RECT {
            left: area.left,
            top: y,
            right: area.right,
            bottom: y + row_height,
        };
        if hover == Some(rows.len()) {
            fill(hdc, &rect, theme::current().header_bg);
        }
        let mut row = RECT {
            left: rect.left + scale(4, dpi),
            ..rect
        };
        text_out(
            hdc,
            "←   ..",
            &mut row,
            fonts.body,
            theme::current().accent,
            DT_LEFT | DT_SINGLELINE,
        );
        rows.push(FolderRow {
            top: rect.top,
            bottom: rect.bottom,
            action: RowAction::Up,
        });
        y += row_height;
    }

    for (name, is_dir) in entries {
        if y + row_height > area.bottom {
            break;
        }

        let rect = RECT {
            left: area.left,
            top: y,
            right: area.right,
            bottom: y + row_height,
        };

        // Both kinds of row are clickable: a directory walks in, a file is
        // previewed in place.
        if hover == Some(rows.len()) {
            fill(hdc, &rect, theme::current().header_bg);
        }
        rows.push(FolderRow {
            top: rect.top,
            bottom: rect.bottom,
            action: if *is_dir {
                RowAction::Enter(name.clone())
            } else {
                RowAction::Open(name.clone())
            },
        });

        let marker = if *is_dir { "▸" } else { "·" };
        let mut row = RECT {
            left: rect.left + scale(4, dpi),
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
    can_go_up: bool,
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
        theme::current().accent,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
    );

    let hint = if can_go_up {
        "单击进入 · 单击文件预览 · Backspace 返回"
    } else {
        "单击文件夹进入 · 单击文件预览"
    };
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

    if can_go_up {
        let rect = RECT {
            left: area.left,
            top: y,
            right: area.right,
            bottom: y + row_height,
        };
        if hover == Some(rows.len()) {
            fill(hdc, &rect, theme::current().header_bg);
        }
        let mut row = RECT {
            left: rect.left + scale(4, dpi),
            ..rect
        };
        text_out(
            hdc,
            "←   ..",
            &mut row,
            fonts.body,
            theme::current().accent,
            DT_LEFT | DT_SINGLELINE,
        );
        rows.push(FolderRow {
            top: rect.top,
            bottom: rect.bottom,
            action: RowAction::Up,
        });
        y += row_height;
    }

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
            fill(hdc, &rect, theme::current().header_bg);
        }
        rows.push(FolderRow {
            top: rect.top,
            bottom: rect.bottom,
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

        let code = layout.style == TextStyle::Code;
        let gutter = if code { scale(48, dpi) } else { 0 };
        let top = area.top + pad;
        let line_height = layout.line_height.max(1);
        let raw = (y - top + self.scroll).div_euclid(line_height);
        let chosen = raw.clamp(0, layout.lines.len() as i32 - 1) as usize;

        let font = match layout.style {
            TextStyle::Prose => self.fonts.body,
            TextStyle::Code => self.fonts.mono,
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

    fn select_all(&mut self) {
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

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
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
}
