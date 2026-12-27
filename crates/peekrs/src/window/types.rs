use super::*;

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
/// A PDF full-text search finished; the matches wait in `PENDING_FIND`.
pub const MSG_FIND_RESULT: u32 = WM_APP + 9;
/// A detached preview window painted its first frame and can replace the
/// resident window (carried in `WPARAM` as the child HWND).
pub const MSG_DETACHED_READY: u32 = WM_APP + 12;
/// A lazily rendered PDF page arrived and waits in `PENDING_PDF_PAGES`.
pub const MSG_PDF_PAGE: u32 = WM_APP + 13;
/// A folder thumbnail arrived and waits in `PENDING_FOLDER_THUMBS`.
pub(crate) const MSG_FOLDER_THUMB: u32 = WM_APP + 14;
/// The Office input shield saw a right-click without drag: open peekrs's own
/// context menu instead of replaying the click into Excel/Word, whose native
/// preview context menu is unreliable and flickers under the shield.
pub(crate) const MSG_OFFICE_MENU: u32 = WM_APP + 16;
/// Posted after the Office context menu closes so the gallery is created once
/// the menu's own focus restore has finished (otherwise the preview steals
/// focus and the mouse wheel scrolls the preview behind the gallery).
pub(crate) const MSG_OFFICE_GALLERY: u32 = WM_APP + 17;
pub(crate) const MENU_OFFICE_COPY: usize = 0x5111;
pub(crate) const MENU_OFFICE_SELECT_ALL: usize = 0x5112;
pub(crate) const MENU_OFFICE_IMAGES: usize = 0x5113;
/// A mouse button went down after an Office context menu was opened; restore
/// the input shield shortly afterwards.
pub(crate) const MSG_OFFICE_RESTORE_SHIELD: u32 = WM_APP + 15;

/// Control id of the find input box.
pub(crate) const ID_FIND_EDIT: usize = 2001;
/// Loading text appears only when a preview is actually slow: fast pictures,
/// PDFs and warmed Office handlers finish within this window and swap in
/// without flashing a "generating preview" message over an empty frame.
pub(crate) const LOADING_NOTICE_DELAY: Duration = Duration::from_millis(400);
pub(crate) const LOADING_TIMER_ID: usize = 1;
/// Drives the loading indicator's animation while a slow preview is loading.
pub(crate) const LOADING_ANIM_TIMER_ID: usize = 7;
/// Polls the file manager selection while the preview follows it.
pub(crate) const SELECTION_TIMER_ID: usize = 2;
pub(crate) const SELECTION_POLL_MS: u32 = 80;
/// Explorer-like hover delay before the full title/meta tooltip appears.
pub(crate) const TOOLTIP_TIMER_ID: usize = 3;
pub(crate) const TOOLTIP_DELAY_MS: u32 = 550;
/// Display caps for the title card: the full strings still feed the tooltip.
pub(crate) const HEADER_TITLE_MAX_CHARS: usize = 48;
pub(crate) const HEADER_META_MAX_CHARS: usize = 96;
pub(crate) const WM_MOUSELEAVE: u32 = 0x02A3;
pub(crate) const WM_CAPTURECHANGED: u32 = 0x0215;
pub(crate) const WM_RBUTTONDBLCLK: u32 = 0x0206;
pub(crate) const WM_HSCROLL: u32 = 0x0114;
pub(crate) const WM_VSCROLL: u32 = 0x0115;
pub(crate) const SB_LINEUP: usize = 0;
pub(crate) const SB_LINELEFT: usize = 0;
pub(crate) const SB_LINEDOWN: usize = 1;
pub(crate) const SB_LINERIGHT: usize = 1;
/// Re-show the transparent Office input shield shortly after replaying a
/// right click, so the injected down/up reaches the Office child first.
pub(crate) const OFFICE_SHIELD_TIMER_ID: usize = 4;
/// Poll the physical left button after handing a scrollbar press through to
/// the Office window; the shield returns as soon as the drag is released.
pub(crate) const OFFICE_SHIELD_SCROLL_TIMER_ID: usize = 5;
/// Polls the Office preview thread's menu state while a replayed right click
/// is opening Excel's in-place context menu.
pub(crate) const OFFICE_SHIELD_MENU_TIMER_ID: usize = 6;
/// Context-menu commands on the title bar.
pub(crate) const MENU_COPY_PATH: usize = 0x5101;
pub(crate) const MENU_COPY_NAME: usize = 0x5102;
pub(crate) const MENU_COPY_FOLDER: usize = 0x5103;
pub(crate) const MENU_OPEN_LOCATION: usize = 0x5104;
pub(crate) const MENU_COPY_CONTENT: usize = 0x5105;
pub(crate) const MENU_SELECT_ALL_CONTENT: usize = 0x5106;
pub(crate) const MENU_COPY_IMAGE: usize = 0x5107;
pub(crate) const MENU_COPY_PDF_PAGE: usize = 0x5108;
pub(crate) const MENU_COPY_PDF_TEXT: usize = 0x5109;
pub(crate) const MENU_COPY_PDF_REGION: usize = 0x510A;
/// Height of the find bar, logical pixels.
pub(crate) const FIND_BAR_HEIGHT: i32 = 46;

/// How long a preview must have owned the foreground before losing it counts as
/// "the user clicked away" rather than "the window never got the focus".
pub(crate) const FOCUS_GRACE_MS: u128 = 200;
/// Folder previews use a large-thumbnail grid like Explorer's high-resolution
/// icon view.
pub(crate) const FOLDER_CELL_MIN_W: i32 = 136;
pub(crate) const FOLDER_CELL_H: i32 = 150;
pub(crate) const FOLDER_THUMB_BOX_W: i32 = 128;
pub(crate) const FOLDER_THUMB_BOX_H: i32 = 96;
/// Shell thumbnails requested at this pixel size (fits 128×96 boxes at 125%
/// DPI without loading megapixel originals into every grid cell).
pub(crate) const FOLDER_THUMB_REQUEST: i32 = 144;
/// Upper bound on eagerly generated folder thumbnails; scrolling further keeps
/// clean extension placeholders instead of spawning a disk-wide shell scan.
pub(crate) const FOLDER_THUMB_MAX: usize = 300;
/// Inner padding of the text preview; text that starts at pixel 0 looks like a
/// debug dump.
pub(crate) const TEXT_PADDING: i32 = 12;
/// Solid brand blue for filled controls such as the file-type badge, so white
/// text keeps the same contrast in both themes.
pub(crate) const ACCENT_FILL: COLORREF = COLORREF(0x00ED_6F2F);

pub(crate) static HOST: Mutex<Option<Host>> = Mutex::new(None);
pub(crate) static RENDER_LOCK: Mutex<()> = Mutex::new(());
pub(crate) static PENDING: Mutex<Option<(u64, Rendered, bool)>> = Mutex::new(None);
pub(crate) static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
/// Generation of the PDF search whose results should be kept.
pub(crate) static NEXT_FIND_GENERATION: AtomicU64 = AtomicU64::new(1);
/// Lazily rendered PDF pages waiting for the UI thread to insert them.
pub(crate) static PENDING_PDF_PAGES: Mutex<Vec<(u64, usize, PdfPageRaster)>> =
    Mutex::new(Vec::new());

pub(crate) struct PdfRenderJob {
    pub(crate) window: isize,
    pub(crate) generation: u64,
    pub(crate) source: PathBuf,
    pub(crate) index: usize,
    /// On-screen size at queue time: pre-scaled on the worker so the UI thread
    /// never downsamples a 2400px page during a wheel scroll.
    pub(crate) draw_w: i32,
    pub(crate) draw_h: i32,
}

#[derive(Default)]
pub(crate) struct PdfRenderQueue {
    /// LIFO, so the page the user is looking at now is rendered before older
    /// prefetches queued while wheeling through the document.
    pub(crate) jobs: VecDeque<PdfRenderJob>,
    /// Pages each live preview still wants rendered. Jobs whose page fell out
    /// of this set are skipped instead of piling up behind pdfium's lock.
    pub(crate) wanted: HashMap<(isize, u64), Vec<usize>>,
}

pub(crate) static PDF_RENDER_QUEUE: OnceLock<(Mutex<PdfRenderQueue>, Condvar)> = OnceLock::new();
pub(crate) static PDF_RENDER_WORKER: OnceLock<()> = OnceLock::new();

pub(crate) fn pdf_render_queue() -> &'static (Mutex<PdfRenderQueue>, Condvar) {
    PDF_RENDER_QUEUE.get_or_init(|| (Mutex::new(PdfRenderQueue::default()), Condvar::new()))
}

/// Starts the single PDF page renderer. pdfium itself is serialised by a
/// mutex, so running one job at a time keeps requests ordered and lets stale
/// jobs be dropped before spending time rendering them.
pub(crate) fn ensure_pdf_render_worker() {
    PDF_RENDER_WORKER.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("pdf-render".into())
            .spawn(pdf_render_worker);
    });
}

pub(crate) fn pdf_render_worker() {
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
                let scaled = if job.draw_w > 0
                    && job.draw_h > 0
                    && job.draw_w as i64 * job.draw_h as i64 <= 4_000_000
                {
                    let bgra = crate::pdf::resize_bgra(
                        &page.bgra,
                        page.width,
                        page.height,
                        job.draw_w,
                        job.draw_h,
                    );
                    (!bgra.is_empty()).then_some(PdfScaledRaster {
                        width: job.draw_w,
                        height: job.draw_h,
                        bgra,
                    })
                } else {
                    None
                };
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
                            scaled,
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

pub(crate) fn queue_pdf_render(
    window: isize,
    generation: u64,
    source: PathBuf,
    index: usize,
    draw_w: i32,
    draw_h: i32,
) {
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
            draw_w,
            draw_h,
        });
        ready.notify_one();
    }
}
pub(crate) static PENDING_FOLDER_THUMBS: Mutex<Vec<(u64, usize, FolderThumb)>> =
    Mutex::new(Vec::new());
pub(crate) type PdfFindResult = Result<Vec<crate::pdf::PdfFindMatch>, String>;
pub(crate) static PENDING_FIND: Mutex<Option<(u64, PdfFindResult)>> = Mutex::new(None);
/// Generation of the preview that should own the screen right now. Worker
/// threads read it to drop work for a preview the user has already left.
pub(crate) static CURRENT_GENERATION: AtomicU64 = AtomicU64::new(0);
/// HWND of the child window plugins put their own windows into.
pub(crate) static CONTENT_HOST: AtomicIsize = AtomicIsize::new(0);
/// HWND of the preview window, readable from worker threads (the per-window
/// state below is thread-local and only valid on the UI thread).
pub(crate) static MAIN_WINDOW: AtomicIsize = AtomicIsize::new(0);
/// HWND of the find input box (an `EDIT` child of the preview window).
pub(crate) static FIND_EDIT: AtomicIsize = AtomicIsize::new(0);
/// The edit control's original window procedure, before subclassing.
pub(crate) static FIND_EDIT_OLD_PROC: AtomicIsize = AtomicIsize::new(0);
/// Near-invisible layered child laid over a hosted Office preview. It receives
/// all mouse input so the preview stays read-only (no dragging embedded
/// pictures or editing cells), while wheel / right-drag are forwarded as
/// scrolling and a plain right click is replayed to the Office window.
pub(crate) static OFFICE_SHIELD: AtomicIsize = AtomicIsize::new(0);
/// Mouse-wheel hook installed only while the Office shield is visible. Wheel
/// messages otherwise follow keyboard focus (often Explorer), not the preview
/// window under the cursor, so the shield never sees them.
pub(crate) static OFFICE_WHEEL_HOOK: AtomicIsize = AtomicIsize::new(0);
/// True while an Office context menu session is open. Excel renders its
/// context menu inside the preview child window, so the shield must stay
/// hidden for the whole session; re-showing it (even from a normal repaint)
/// would cover the menu and make it flash and vanish.
pub(crate) static OFFICE_MENU_ACTIVE: AtomicBool = AtomicBool::new(false);
/// A real click that dismisses the Office context menu has gone down; wait
/// for its mouse-up (when Excel actually runs the chosen command) before
/// bringing the shield back.
pub(crate) static OFFICE_MENU_WAIT_RELEASE: AtomicBool = AtomicBool::new(false);
/// The replayed right-button press has gone out without its release yet.
pub(crate) static OFFICE_MENU_PENDING_UP: AtomicBool = AtomicBool::new(false);
/// Menu-timer ticks since the replayed right-button press.
pub(crate) static OFFICE_MENU_TICKS: AtomicU32 = AtomicU32::new(0);
/// Consecutive menu-timer ticks without any real user input.
pub(crate) static OFFICE_MENU_IDLE_TICKS: AtomicU32 = AtomicU32::new(0);
/// Consecutive left-button scroll/passthrough timer ticks that saw the
/// physical left button already released, before the shield returns.
pub(crate) static OFFICE_LEFT_UP_TICKS: AtomicU32 = AtomicU32::new(0);
/// Office child window (EXCEL7 etc.) that was under the cursor when peekrs's
/// own context menu was requested; keyboard shortcuts are routed here.
pub(crate) static OFFICE_MENU_TARGET: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone, Copy)]
pub(crate) struct OfficeShieldDrag {
    pub(crate) active: bool,
    pub(crate) dragging: bool,
    pub(crate) start: (i32, i32),
    pub(crate) last: (i32, i32),
    pub(crate) accum_x: i32,
    pub(crate) accum_y: i32,
}

#[derive(Clone, Copy)]
pub(crate) struct OfficeShieldLeft {
    pub(crate) active: bool,
    pub(crate) dragging: bool,
    pub(crate) start: (i32, i32),
}

thread_local! {
    pub(crate) static OFFICE_SHIELD_DRAG: Cell<OfficeShieldDrag> = const {
        Cell::new(OfficeShieldDrag {
            active: false,
            dragging: false,
            start: (0, 0),
            last: (0, 0),
            accum_x: 0,
            accum_y: 0,
        })
    };
    pub(crate) static OFFICE_SHIELD_LEFT: Cell<OfficeShieldLeft> = const {
        Cell::new(OfficeShieldLeft {
            active: false,
            dragging: false,
            start: (0, 0),
        })
    };
}

pub(crate) fn office_shield() -> HWND {
    HWND(OFFICE_SHIELD.load(Ordering::SeqCst) as *mut c_void)
}

/// The find input box, or a null handle before `init` created it.
pub(crate) fn find_edit() -> HWND {
    HWND(FIND_EDIT.load(Ordering::SeqCst) as *mut c_void)
}

pub(crate) fn edit_text(hwnd: HWND) -> String {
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
pub(crate) unsafe extern "system" fn find_edit_proc(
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
    pub(crate) static EDIT_BRUSH: Cell<(u32, isize)> = const { Cell::new((0, 0)) };
}

/// Finds the first match of `query` (already lower-cased) inside one laid-out
/// line and appends UTF-16 ranges in that line's own coordinates.
pub(crate) fn collect_matches(text: &str, query: &[char], line: usize, out: &mut Vec<FindMatch>) {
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
pub(crate) enum TextStyle {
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
pub(crate) enum HeaderAction {
    Back,
    Open,
    ThemeToggle,
    TopMost,
    Pin,
}

/// One step of preview navigation history: a real path (folder or file) or a
/// directory inside an open archive.
#[derive(Clone)]
pub(crate) enum HistoryEntry {
    Path(PathBuf),
    Archive { path: PathBuf, parts: Vec<String> },
}

/// A clickable row of the folder card.
#[derive(Clone)]
pub(crate) enum RowAction {
    /// Descend into a sub folder.
    Enter(String),
    /// Preview the file in place.
    Open(String),
}

/// One clickable row/cell, with the rectangle it occupied on the last paint.
#[derive(Clone)]
pub(crate) struct FolderRow {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
    /// Index into the folder's entry list (0 for archive rows).
    pub(crate) index: usize,
    pub(crate) action: RowAction,
}

/// Left button held on a folder cell: opens on release if the pointer is
/// still inside the same cell.
#[derive(Clone, Copy)]
pub(crate) struct FolderPress {
    pub(crate) index: usize,
}

/// One decoded folder thumbnail, top-down opaque BGRA.
#[derive(Clone)]
pub(crate) struct FolderThumb {
    pub(crate) bgra: Vec<u8>,
    pub(crate) width: i32,
    pub(crate) height: i32,
}

pub(crate) enum Content {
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
pub(crate) struct PdfPageSlot {
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) data: Option<PdfPageRaster>,
    pub(crate) requested: bool,
    pub(crate) failed: bool,
}

pub(crate) struct PdfPageRaster {
    pub(crate) bgra: Vec<u8>,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) text: crate::pdf::PdfPageText,
    /// Embedded image objects on this page, in rendered-bitmap pixels.
    pub(crate) images: Vec<crate::pdf::PdfPageImage>,
    /// Display-sized copy of `bgra`, resampled once per zoom level so scrolling
    /// only has to blit a same-size bitmap instead of running GDI's halftone
    /// resampler for every page on every wheel tick.
    pub(crate) scaled: Option<PdfScaledRaster>,
}

pub(crate) struct PdfScaledRaster {
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) bgra: Vec<u8>,
}

pub(crate) struct PdfDoc {
    pub(crate) source: PathBuf,
    pub(crate) slots: Vec<PdfPageSlot>,
    pub(crate) active: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PdfScrollAxis {
    Vertical,
    Horizontal,
}

pub(crate) struct PdfScrollDrag {
    pub(crate) axis: PdfScrollAxis,
    pub(crate) grab: i32,
}

#[derive(Clone, Copy)]
pub(crate) struct PdfScrollBar {
    pub(crate) track: RECT,
    pub(crate) thumb: RECT,
    pub(crate) vertical: bool,
    /// Full scroll range: `state.scroll` for vertical, half range for pan.x.
    pub(crate) range: i32,
}

/// Shared overlay geometry for plain text and Markdown previews. Returns
/// `None` when everything already fits, so no bar is shown for short files.
pub(crate) fn text_overlay_scrollbar(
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
pub(crate) struct AlphaBitmap {
    pub(crate) handle: HBITMAP,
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
pub(crate) struct Fonts {
    pub(crate) dpi: u32,
    pub(crate) title: HFONT,
    pub(crate) body: HFONT,
    /// Same size as `body`, heavier: `**strong**` runs.
    pub(crate) bold: HFONT,
    pub(crate) mono: HFONT,
    /// Fixed-cell face with East Asian glyphs: plugins align columns with
    /// spaces, and a CJK label has to occupy exactly two cells for that to hold.
    pub(crate) grid: HFONT,
    pub(crate) h1: HFONT,
    pub(crate) h2: HFONT,
    pub(crate) h3: HFONT,
}

/// One wrapped line of plain text. `source_line` and `space_before` let a
/// selection put back together what wrapping took apart: two lines that came
/// from the same source line join without a newline, and a space the wrapper
/// dropped at the break comes back as one.
pub(crate) struct TextLine {
    pub(crate) text: String,
    pub(crate) source_line: usize,
    pub(crate) space_before: bool,
}

/// Wrapped text, cached per size: wrapping every line of a 2 MB log on every
/// paint would make scrolling crawl.
pub(crate) struct TextLines {
    pub(crate) width: i32,
    pub(crate) dpi: u32,
    pub(crate) style: TextStyle,
    pub(crate) line_height: i32,
    /// X offset of the second column in preformatted text, derived from the
    /// widest `label\tvalue` prefix so plugin cards line up.
    pub(crate) column: i32,
    pub(crate) lines: Vec<TextLine>,
    /// Syntax spans parallel to `lines`, empty unless `style` is `Code`.
    pub(crate) tokens: Vec<Vec<highlight::Span>>,
}

/// One laid-out line of a Markdown preview.
pub(crate) struct VisLine {
    pub(crate) kind: markdown::Kind,
    pub(crate) indent: i32,
    /// Space above the line, so blocks separate even with blank lines dropped.
    pub(crate) pad: i32,
    pub(crate) height: i32,
    pub(crate) spans: Vec<(markdown::Span, String)>,
    /// Source line this visual line came from: continuation lines of one
    /// paragraph share it, so a copy does not turn a soft wrap into a newline.
    pub(crate) source_line: usize,
    /// The wrapper dropped a space where this line begins.
    pub(crate) space_before: bool,
}

/// Markdown laid out at a given width; rebuilt when the width or DPI changes.
pub(crate) struct RichLines {
    pub(crate) width: i32,
    pub(crate) dpi: u32,
    pub(crate) total: i32,
    pub(crate) lines: Vec<VisLine>,
}

/// A spot in the laid-out text: which visible line, and how many UTF-16 units
/// into that line's text. Ordered the same way a reader would order them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct DocPos {
    pub(crate) line: usize,
    pub(crate) offset: usize,
}

/// A text selection. The focus moves with the drag; the anchor stays put, and
/// `ordered` puts them in document order for drawing and copying.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Selection {
    pub(crate) anchor: DocPos,
    pub(crate) focus: DocPos,
    pub(crate) dragging: bool,
}

impl Selection {
    pub(crate) fn ordered(&self) -> (DocPos, DocPos) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }
}

/// One occurrence found by the find bar: a visual line plus a UTF-16 range in
/// that line's text (the same coordinates the selection uses).
#[derive(Clone, Copy, Debug)]
pub(crate) struct FindMatch {
    pub(crate) line: usize,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// State of the find bar while it is open.
#[derive(Default)]
pub(crate) struct FindState {
    pub(crate) query: String,
    pub(crate) matches: Vec<FindMatch>,
    /// Index into `matches` of the match currently highlighted as "current".
    pub(crate) current: usize,
    /// PDF matches live in a parallel list because each hit carries its own
    /// boxes on a page. `pdf_matches[current]` is current when non-empty.
    pub(crate) pdf_matches: Vec<crate::pdf::PdfFindMatch>,
    pub(crate) pdf_seq: u64,
    pub(crate) pdf_searching: bool,
}

/// A rectangular selection over the image on screen, stored in source-pixel
/// coordinates so it stays attached while zooming or panning.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ImageSelection {
    pub(crate) anchor: (i32, i32),
    pub(crate) focus: (i32, i32),
    pub(crate) dragging: bool,
}

impl ImageSelection {
    pub(crate) fn ordered(&self) -> ((i32, i32), (i32, i32)) {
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

    pub(crate) fn pixel_rect(&self, width: i32, height: i32) -> Option<(i32, i32, i32, i32)> {
        let ((x0, y0), (x1, y1)) = self.ordered();
        let x0 = x0.clamp(0, width);
        let y0 = y0.clamp(0, height);
        let x1 = x1.clamp(0, width);
        let y1 = y1.clamp(0, height);
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }
}

/// A live CAD-style marquee on one PDF page, stored in the page's
/// rendered-bitmap pixels. Left-to-right is a window selection (an item has to
/// be fully covered); right-to-left is a crossing selection (touching is
/// enough) and is painted in a different colour.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PdfMarquee {
    pub(crate) page: usize,
    pub(crate) start: (i32, i32),
    pub(crate) current: (i32, i32),
    /// Client coordinates where the left button went down; drags have to pass
    /// a small threshold before they become a marquee instead of a click.
    pub(crate) start_screen: (i32, i32),
    pub(crate) dragging: bool,
}

impl PdfMarquee {
    pub(crate) fn ordered(&self) -> ((i32, i32), (i32, i32)) {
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

    pub(crate) fn is_crossing(&self) -> bool {
        self.current.0 < self.start.0
    }

    pub(crate) fn pixel_rect(&self, width: i32, height: i32) -> Option<(i32, i32, i32, i32)> {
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
pub(crate) struct PdfContentSelection {
    pub(crate) page: usize,
    pub(crate) glyphs: Vec<usize>,
    pub(crate) images: Vec<usize>,
    /// Gesture box when the selection came from a drag; `None` for clicks and
    /// select-all.
    pub(crate) marquee_rect: Option<(i32, i32, i32, i32)>,
}

impl PdfContentSelection {
    pub(crate) fn is_empty(&self) -> bool {
        self.glyphs.is_empty() && self.images.is_empty()
    }
}

/// What the text painters need to draw match backdrops.
#[derive(Clone, Copy)]
pub(crate) struct FindMarks<'a> {
    pub(crate) matches: &'a [FindMatch],
    pub(crate) current: usize,
}

/// Which part of the title card the cursor is hovering for the delayed tooltip.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeaderTip {
    Title,
    Meta,
}

pub(crate) struct State {
    pub(crate) hwnd: HWND,
    pub(crate) fonts: Fonts,
    pub(crate) content: Content,
    pub(crate) text: Option<TextLines>,
    pub(crate) rich: Option<RichLines>,
    /// Clickable rows/cells of the folder card, in window coordinates.
    pub(crate) rows: Vec<FolderRow>,
    pub(crate) hover: Option<usize>,
    /// Shell thumbnails for the current folder grid, indexed like its entries.
    pub(crate) folder_thumbs: Vec<Option<FolderThumb>>,
    /// Thumbnails saved when leaving a folder preview, keyed by folder path
    /// then entry name. Returning from a file to the folder reuses them so the
    /// icons do not flash placeholder -> real thumbnail again.
    pub(crate) folder_thumb_cache: HashMap<PathBuf, HashMap<String, FolderThumb>>,
    /// Click tracking for the folder grid: opens on release if the pointer is
    /// still inside the same cell.
    pub(crate) folder_press: Option<FolderPress>,
    /// Directory inside the ZIP archive that is currently listed; empty at
    /// the archive root. Only meaningful while `content` is `Archive`.
    pub(crate) archive_parts: Vec<String>,
    /// Browser-style back/forward history inside the current preview session.
    pub(crate) history_back: Vec<HistoryEntry>,
    pub(crate) history_forward: Vec<HistoryEntry>,
    pub(crate) scroll: i32,
    pub(crate) path: Option<PathBuf>,
    /// Path the file manager selected for this preview, before `.lnk`
    /// shortcuts were resolved to their target. Kept so selection tracking can
    /// match Explorer's selected shortcut against the target being previewed.
    pub(crate) selected_path: Option<PathBuf>,
    /// The multi-file selection this preview came from, and which of them is on
    /// screen. Left/right walk this instead of the directory when it has more
    /// than one entry.
    pub(crate) batch: Vec<PathBuf>,
    pub(crate) batch_index: usize,
    /// Image zoom. `None` fits the window; `Some(1.0)` is the picture's own pixels.
    pub(crate) zoom: Option<f32>,
    /// Pan offset in pixels, applied after the zoom.
    pub(crate) pan: (i32, i32),
    /// Cursor position while the right button drags an image or PDF page.
    pub(crate) dragging: Option<(i32, i32)>,
    /// Right button pressed in the content area, before it moves far enough to
    /// count as a pan; released without moving it opens the content menu.
    pub(crate) right_press: Option<(i32, i32)>,
    /// Rectangle selected on an ordinary image with the left button.
    pub(crate) image_selection: Option<ImageSelection>,
    /// Text selection, when the current preview is text and the user dragged
    /// one out. Persists across scrolls; dropped on the next preview.
    pub(crate) selection: Option<Selection>,
    /// When the current image is a rendered PDF page: which page (zero based)
    /// and how many the document has.
    pub(crate) pdf: Option<(usize, usize)>,
    /// Multi-page PDF document state for continuous scrolling and lazy pages.
    pub(crate) pdf_doc: Option<PdfDoc>,
    /// Active drag on a PDF overlay scrollbar thumb.
    pub(crate) pdf_scroll_drag: Option<PdfScrollDrag>,
    /// The PDF file the pages are rendered from: the previewed `.pdf` itself,
    /// or the cached conversion of an Office document.
    pub(crate) pdf_source: Option<PathBuf>,
    /// Text layer of the PDF page on screen, in bitmap pixels.
    pub(crate) pdf_text: Option<crate::pdf::PdfPageText>,
    /// Selected text glyphs and embedded images on the active PDF page.
    pub(crate) pdf_content: Option<PdfContentSelection>,
    /// Live left-drag marquee on a PDF page; only shown while dragging.
    pub(crate) pdf_marquee: Option<PdfMarquee>,
    /// Child window a plugin created for this preview; released through the
    /// plugin when the preview closes or is replaced.
    pub(crate) child: Option<isize>,
    /// Hosted system Office preview handler for this preview, identified by
    /// its host thread's message window.
    pub(crate) office_host: Option<isize>,
    /// Number of `xl/media/*` pictures in the current workbook, cached at
    /// `begin()` so repainting never reopens the zip.
    pub(crate) office_image_count: usize,
    /// Find bar (text previews only). `None` means the bar is closed.
    pub(crate) find: Option<FindState>,
    /// Hit rectangles of the title-card action buttons, refreshed on paint.
    pub(crate) header_actions: Vec<(HeaderAction, RECT)>,
    /// Install button on a `.peekrs` package card, refreshed on paint.
    pub(crate) package_button: RECT,
    pub(crate) header_hover: Option<HeaderAction>,
    /// Last painted title/meta rectangles, used for hover tooltips.
    pub(crate) header_title_rect: RECT,
    pub(crate) header_meta_rect: RECT,
    /// Region under the cursor (arrow pending/active) and the native tooltip
    /// control owned by the preview window.
    pub(crate) header_tip_region: Option<HeaderTip>,
    pub(crate) header_tip_shown: Option<HeaderTip>,
    pub(crate) header_tooltip: HWND,
    pub(crate) mouse_tracked: bool,
    pub(crate) last_header_click: Option<(Instant, i32, i32)>,
    /// File-manager window this preview follows; `None` for command-line
    /// previews, which do not track any selection.
    pub(crate) source: Option<isize>,
    /// Foreground captured before an asynchronous clipboard bridge, restored as
    /// `source` once the third-party manager's selection arrives.
    pub(crate) pending_source: Option<isize>,
    /// Whether this preview session was pinned from the title bar. Unlike the
    /// settings default it is one-way and disappears when the preview closes.
    pub(crate) pinned: bool,
    /// Theme chosen just for this preview session from the title bar; reset
    /// when the preview closes so the next one follows the settings again.
    pub(crate) theme_override: Option<Theme>,
    /// Whether the preview window is kept above other windows. Topmost implies
    /// pinned (it never closes on blur).
    pub(crate) topmost: bool,
    /// Text shown while a slow preview is still loading.
    pub(crate) loading_text: String,
    /// EXIF/camera summary for the picture currently on screen.
    pub(crate) image_detail: Option<String>,
    /// Last left click: when, where, and how many in a row - double and triple
    /// clicks are counted here because the window class does not ask Windows
    /// for `WM_LBUTTONDBLCLK`.
    pub(crate) last_click: Option<(Instant, i32, i32, u8)>,
    /// When the current preview switched to "loading"; `None` once a result
    /// arrived. Used to delay the loading notice on fast previews.
    pub(crate) loading_since: Option<Instant>,
    pub(crate) title: String,
    pub(crate) meta: String,
    pub(crate) generation: u64,
    pub(crate) activated_at: Option<Instant>,
    /// Tracks a foreign foreground window long enough to rule out transient
    /// focus blips from Office preview helper processes before closing.
    pub(crate) foreign_foreground: Option<(isize, Instant)>,
    /// Last observed left click in the file manager while following selection.
    /// Delays switching preview long enough for a double-click to open the
    /// clicked file instead of re-rendering between the two clicks.
    pub(crate) last_mouse_click: Option<Instant>,
    /// Whether this process was launched as a detached pinned preview. Such a
    /// process owns no tray icon or keyboard hook and exits when its window
    /// closes.
    pub(crate) detached: bool,
    /// Exact window rectangle inherited from the resident preview when this
    /// process is detached; while set, `present` keeps this size/position
    /// instead of auto-fitting and centering.
    pub(crate) detached_rect: Option<RECT>,
    /// Resident preview HWND to notify once this detached process has painted
    /// its first frame and is ready to replace it.
    pub(crate) detach_parent: isize,
    /// Set on the resident window after launching a detached copy and cleared
    /// when the copy reports ready or the preview closes.
    pub(crate) awaiting_detach: bool,
    /// True once a detached window has taken focus after its first painted
    /// frame, so later renders don't re-activate it.
    pub(crate) detached_activated: bool,
    /// Pre-maximize rectangle while the title bar's double-click maximize is
    /// active. Manual so the borderless popup covers the work area exactly on
    /// every Windows 10/11 DPI without system-frame padding.
    pub(crate) maximized_rect: Option<RECT>,
    /// Set when the user double-clicks a maximized window back to normal, so
    /// present() does not immediately re-maximize it under WindowMode::Maximized.
    pub(crate) maximize_restored: bool,
    /// True while the window is maximized because the "maximized" window-size
    /// setting opened it this way. present() keeps refreshing the saved
    /// adaptive rectangle as async content measures itself; a title-bar
    /// double-click clears this so the user's own rectangle is left alone.
    pub(crate) maximized_by_setting: bool,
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
            maximized_rect: None,
            maximize_restored: false,
            maximized_by_setting: false,
        }
    }
}

thread_local! {
    pub(crate) static STATE: RefCell<State> = RefCell::new(State::default());
}

pub(crate) fn point_in_rect(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

/// Caps a title-card string by character count for display. The full value
/// stays in `State` so the hover tooltip can still show all of it.
pub(crate) fn clamp_header_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

thread_local! {
    pub(crate) static TIP_TEXT: RefCell<String> = const { RefCell::new(String::new()) };
    pub(crate) static TIP_FONT: Cell<HFONT> = Cell::new(HFONT::default());
}

/// Adds zero-width break opportunities so long paths/names wrap inside the
/// tooltip instead of stretching it across the monitor.
pub(crate) fn wrap_tooltip_text(text: &str) -> String {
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
pub(crate) unsafe fn create_header_tooltip(owner: HWND, instance: HINSTANCE) -> HWND {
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

pub(crate) unsafe extern "system" fn tooltip_wndproc(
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
pub(crate) fn with_state_mut<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|slot| slot.try_borrow_mut().ok().map(|mut state| f(&mut state)))
}

pub(crate) fn with_state<R>(f: impl FnOnce(&State) -> R) -> Option<R> {
    STATE.with(|slot| slot.try_borrow().ok().map(|state| f(&state)))
}
