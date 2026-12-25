//! The settings window, opened from the tray menu.
//!
//! Styled after QcClip: a white navigation sidebar, a pale canvas and a
//! rounded white card with pill-shaped segmented controls. Everything is
//! painted in one double-buffered GDI pass (no child controls), so hovering
//! and clicking never flashes and the first frame is never blank.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateSolidBrush,
    DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetMonitorInfoW, GetStockObject,
    GetTextExtentPoint32W, InvalidateRect, MonitorFromPoint, ScreenToClient, SelectObject,
    SetBkMode, SetTextColor, UpdateWindow, CLEARTYPE_QUALITY, DEFAULT_GUI_FONT, DRAW_TEXT_FORMAT,
    DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, DT_WORDBREAK, FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, HBRUSH,
    HDC, HFONT, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE, VK_LEFT,
    VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DrawIconEx, GetClientRect, GetCursorPos,
    GetSystemMetrics, KillTimer, LoadCursorW, LoadIconW, LoadImageW, MessageBoxW, PostMessageW,
    RegisterClassW, SendMessageW, SetCursor, SetForegroundWindow, SetTimer, SetWindowPos,
    ShowWindow, CS_HREDRAW, CS_VREDRAW, DI_NORMAL, HICON, HTCLIENT, HWND_TOP, ICON_SMALL,
    IDC_ARROW, IDC_HAND, IMAGE_ICON, LR_DEFAULTCOLOR, MB_ICONERROR, MB_ICONINFORMATION, MB_OK,
    SM_CXSMICON, SM_CYSMICON, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, SW_SHOWNORMAL, WINDOW_EX_STYLE, WM_CLOSE, WM_DESTROY,
    WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_PAINT,
    WM_PRINTCLIENT, WM_SETCURSOR, WM_SETICON, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_MINIMIZEBOX,
    WS_SYSMENU,
};

use crate::config::{self, TriggerKey};
use crate::theme::{self, Theme};

const WIDTH: i32 = 860;
const HEIGHT: i32 = 570;
const SIDEBAR_W: i32 = 188;
const PANE_PAD: i32 = 26;
const CARD_TOP: i32 = 86;
const ROW_H: i32 = 88;
const CARD_RADIUS: i32 = 12;

// `WM_MOUSELEAVE` lives in WinUser.h's controls section; the windows crate
// exposes it under Win32_UI_Controls, which this binary does not otherwise
// pull in.
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_CHECK_DONE: u32 = 0x8001;
const WM_APP_DOWNLOAD_DONE: u32 = 0x8002;
const WM_APP_PLUGIN_CHECK_DONE: u32 = 0x8003;
const WM_APP_PLUGIN_ACTION_DONE: u32 = 0x8004;
const UPDATE_TIMER_ID: usize = 11;

const REPO_URL: &str = "https://github.com/Jonah-77/peekrs";

/// Labels for `config::ZOOM_CHOICES`, same order.
const ZOOM_LABELS: [&str; 4] = ["200%", "400%", "800%", "1600%"];

const fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    COLORREF(((blue as u32) << 16) | ((green as u32) << 8) | red as u32)
}

const WHITE: COLORREF = rgb(255, 255, 255);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Preview,
    General,
    Plugins,
    Help,
    About,
}

impl Page {
    const ALL: [Page; 5] = [
        Page::Preview,
        Page::General,
        Page::Plugins,
        Page::Help,
        Page::About,
    ];

    fn label(self) -> &'static str {
        match self {
            Page::Preview => "预览",
            Page::General => "常规",
            Page::Plugins => "插件",
            Page::Help => "使用说明",
            Page::About => "关于",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Page::Preview => "预览",
            Page::General => "常规",
            Page::Plugins => "插件",
            Page::Help => "使用说明",
            Page::About => "关于",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Page::Preview => "文件预览的触发方式与浏览习惯",
            Page::General => "外观模式与系统启动行为",
            Page::Plugins => "官方插件的按需安装、校验与更新",
            Page::Help => "快速上手、三种窗口状态与常用快捷键",
            Page::About => "版本信息、更新检查与开源许可",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Choice {
    Theme(Theme),
    Trigger(TriggerKey),
    Arrow(bool),
    Zoom(u32),
    Autostart(bool),
    KeepOpen(bool),
    OfficePrewarm(config::OfficePrewarmMode),
    WindowMode(config::WindowMode),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hit {
    Nav(Page),
    Option(Choice),
    CheckUpdate,
    CheckPlugins,
    PluginAction(&'static str),
    RepoLink,
    ResetDefaults,
    OpenLogs,
    CopyVersion,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum UpdateUi {
    Idle,
    Checking,
    UpToDate { current: String },
    Newer { current: String, latest: String },
    CheckFailed(String),
    Downloading { latest: String },
    Downloaded { latest: String, file: String },
    DownloadFailed { latest: String, message: String },
}

impl UpdateUi {
    fn button_label(&self) -> &'static str {
        match self {
            UpdateUi::Checking => "检查中…",
            UpdateUi::Newer { .. } => "下载更新",
            UpdateUi::CheckFailed(_) => "重试",
            UpdateUi::Downloading { .. } => "下载中…",
            UpdateUi::DownloadFailed { .. } => "重试下载",
            UpdateUi::Idle | UpdateUi::UpToDate { .. } | UpdateUi::Downloaded { .. } => "检查更新",
        }
    }

    fn enabled(&self) -> bool {
        !matches!(self, UpdateUi::Checking | UpdateUi::Downloading { .. })
    }

    fn hint(&self) -> String {
        match self {
            UpdateUi::Idle => "从 GitHub 获取最新版本，有更新时可下载到桌面".to_string(),
            UpdateUi::Checking => "正在从 GitHub 检查更新…".to_string(),
            UpdateUi::UpToDate { current } => format!("已是最新版本（{current}）"),
            UpdateUi::Newer { current, latest } => {
                format!("发现新版本 {latest}（当前 {current}）")
            }
            UpdateUi::CheckFailed(message) => format!("检查失败：{message}"),
            UpdateUi::Downloading { latest } => {
                let (received, total) = crate::update::download_progress();
                if total > 0 {
                    let percent = received
                        .saturating_mul(100)
                        .checked_div(total)
                        .unwrap_or(0)
                        .min(100);
                    format!(
                        "正在下载 {latest} 更新包到桌面… {percent}%（{} / {}）",
                        human_size(received),
                        human_size(total)
                    )
                } else if received > 0 {
                    format!(
                        "正在下载 {latest} 更新包到桌面… 已下载 {}",
                        human_size(received)
                    )
                } else {
                    format!("正在下载 {latest} 更新包到桌面…")
                }
            }
            UpdateUi::Downloaded { file, .. } => format!("已下载到桌面：{file}"),
            UpdateUi::DownloadFailed { message, .. } => format!("下载失败：{message}"),
        }
    }

    fn hint_color(&self, palette: &theme::Palette) -> COLORREF {
        match self {
            UpdateUi::Idle => palette.dim_fg,
            UpdateUi::UpToDate { .. } | UpdateUi::Downloaded { .. } => success_fg(),
            UpdateUi::CheckFailed(_) | UpdateUi::DownloadFailed { .. } => error_fg(),
            UpdateUi::Checking | UpdateUi::Newer { .. } | UpdateUi::Downloading { .. } => {
                palette.accent
            }
        }
    }
}

fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn success_fg() -> COLORREF {
    if theme::is_dark() {
        rgb(74, 222, 128)
    } else {
        rgb(22, 163, 74)
    }
}

fn error_fg() -> COLORREF {
    if theme::is_dark() {
        rgb(248, 113, 113)
    } else {
        rgb(220, 38, 38)
    }
}

#[derive(Clone, Debug)]
enum PluginNote {
    Ok(String),
    Error(String),
}

#[derive(Clone, Debug)]
struct PluginUi {
    checked: bool,
    checking: bool,
    latest_version: Option<String>,
    assets: Vec<crate::plugin_updates::PluginAsset>,
    check_error: Option<String>,
    installed: HashMap<String, String>,
    pending: HashMap<String, String>,
    active: Option<&'static str>,
    notes: HashMap<&'static str, PluginNote>,
}

impl PluginUi {
    fn load() -> Self {
        Self {
            checked: false,
            checking: false,
            latest_version: None,
            assets: Vec::new(),
            check_error: None,
            installed: crate::plugin_updates::installed_versions(),
            pending: crate::plugin_updates::pending_versions(),
            active: None,
            notes: HashMap::new(),
        }
    }
}

struct PluginCheckOutcome {
    result: Result<crate::plugin_updates::OfficialRelease, String>,
}

struct PluginActionOutcome {
    id: &'static str,
    name: &'static str,
    formats: &'static str,
    result: Result<crate::plugin_updates::InstallResult, String>,
}

struct Row {
    label: &'static str,
    hint: &'static str,
    options: Vec<(&'static str, Choice)>,
}

#[derive(Clone, Copy)]
struct Fonts {
    brand: HFONT,
    brand_mark: HFONT,
    page_title: HFONT,
    section: HFONT,
    hint: HFONT,
    body: HFONT,
    option: HFONT,
}

struct SettingsState {
    hwnd: HWND,
    dpi: u32,
    page: Page,
    focus_row: usize,
    hovered: Option<Hit>,
    keyboard: bool,
    fonts: Fonts,
    hits: Vec<(Hit, RECT)>,
    update_ui: UpdateUi,
    plugin_ui: PluginUi,
    diagnostic_note: Option<&'static str>,
}

thread_local! {
    static STATE: RefCell<Option<SettingsState>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&SettingsState) -> R) -> Option<R> {
    STATE.with(|slot| {
        slot.try_borrow()
            .ok()
            .and_then(|state| state.as_ref().map(f))
    })
}

fn with_state_mut<R>(f: impl FnOnce(&mut SettingsState) -> R) -> Option<R> {
    STATE.with(|slot| {
        slot.try_borrow_mut()
            .ok()
            .and_then(|mut state| state.as_mut().map(f))
    })
}

fn scale(pixels: i32, dpi: u32) -> i32 {
    ((pixels as u32 * dpi) / 96) as i32
}

const MARGIN: i32 = 16;
const MIN_UI_DPI: u32 = 60;

struct SettingsLayout {
    dpi: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

fn fit_ui_dpi(actual_dpi: u32, max_client_w: i32, max_client_h: i32) -> u32 {
    let desired = actual_dpi.max(96);
    let fit_w = ((max_client_w.max(1) as u64 * 96) / WIDTH as u64) as u32;
    let fit_h = ((max_client_h.max(1) as u64 * 96) / HEIGHT as u64) as u32;
    desired.min(fit_w).min(fit_h).max(MIN_UI_DPI)
}

fn settings_layout(actual_dpi: u32, work: (i32, i32, i32, i32)) -> SettingsLayout {
    let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let mut chrome = RECT::default();
    let _ = unsafe {
        AdjustWindowRectExForDpi(
            &mut chrome,
            style,
            false,
            WINDOW_EX_STYLE(0),
            actual_dpi.max(96),
        )
    };
    let chrome_w = chrome.right - chrome.left;
    let chrome_h = chrome.bottom - chrome.top;
    let margin = scale(MARGIN, actual_dpi.max(96)).max(8);
    let max_client_w = (work.2 - chrome_w - margin * 2).max(1);
    let max_client_h = (work.3 - chrome_h - margin * 2).max(1);
    let dpi = fit_ui_dpi(actual_dpi, max_client_w, max_client_h);
    let width = scale(WIDTH, dpi) + chrome_w;
    let height = scale(HEIGHT, dpi) + chrome_h;
    let x = work.0 + ((work.2 - width) / 2).max(0);
    let y = work.1 + ((work.3 - height) / 2).max(0);
    SettingsLayout {
        dpi,
        x,
        y,
        width,
        height,
    }
}

fn work_area_of(monitor: windows::Win32::Graphics::Gdi::HMONITOR) -> (i32, i32, i32, i32) {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() } {
        let area = info.rcWork;
        (
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
        )
    } else {
        (0, 0, 1280, 800)
    }
}

fn work_area_for_point(point: POINT) -> (i32, i32, i32, i32) {
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    work_area_of(monitor)
}

fn cursor_dpi_and_work() -> (u32, (i32, i32, i32, i32)) {
    let mut cursor = POINT::default();
    let _ = unsafe { GetCursorPos(&mut cursor) };
    let monitor = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
    let mut dpi_x = 96u32;
    let mut dpi_y = 96u32;
    let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    (dpi_x.max(96), work_area_of(monitor))
}

fn active_bg() -> COLORREF {
    if theme::is_dark() {
        rgb(31, 52, 84)
    } else {
        rgb(232, 241, 255)
    }
}

fn hover_bg() -> COLORREF {
    if theme::is_dark() {
        rgb(43, 48, 56)
    } else {
        rgb(240, 243, 247)
    }
}

fn group_bg() -> COLORREF {
    if theme::is_dark() {
        rgb(35, 39, 46)
    } else {
        rgb(243, 245, 248)
    }
}

fn option_hover_bg() -> COLORREF {
    if theme::is_dark() {
        rgb(53, 59, 69)
    } else {
        rgb(231, 236, 243)
    }
}

/// Saturated blue used for filled controls in both themes; the palette accent
/// is a little too light for white text on a dark background.
fn fill_accent() -> COLORREF {
    rgb(47, 111, 237)
}

/// Opens the settings window, creating it on first use. Called from the tray
/// menu.
pub fn open() {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let instance = HINSTANCE(module.0);
        let icon = LoadIconW(Some(instance), PCWSTR(1 as *const u16)).unwrap_or_default();

        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            // The window paints every pixel itself; leaving the brush empty
            // avoids a white flash before the first frame in dark mode.
            hbrBackground: HBRUSH(std::ptr::null_mut()),
            lpszClassName: w!("peekrs-settings"),
            ..Default::default()
        };
        RegisterClassW(&class);

        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        // Fit the whole card inside the work area of the monitor under the
        // cursor. On small screens or high DPI the UI shrinks uniformly so
        // every setting stays reachable instead of running off the desktop.
        let (actual_dpi, work) = cursor_dpi_and_work();
        let layout = settings_layout(actual_dpi, work);
        let existing = with_state(|state| state.hwnd).unwrap_or_default();
        let hwnd = if !existing.0.is_null() {
            existing
        } else {
            let Ok(window) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("peekrs-settings"),
                w!("peekrs 设置"),
                style,
                0,
                0,
                100,
                100,
                None,
                None,
                Some(instance),
                None,
            ) else {
                return;
            };
            if let Ok(small_icon) = LoadImageW(
                Some(instance),
                PCWSTR(1 as *const u16),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_DEFAULTCOLOR,
            ) {
                let _ = SendMessageW(
                    window,
                    WM_SETICON,
                    Some(WPARAM(ICON_SMALL as usize)),
                    Some(LPARAM(small_icon.0 as isize)),
                );
            }

            let fonts = create_fonts(layout.dpi);
            STATE.with(|slot| {
                *slot.borrow_mut() = Some(SettingsState {
                    hwnd: window,
                    dpi: layout.dpi,
                    page: Page::Preview,
                    focus_row: 0,
                    hovered: None,
                    keyboard: false,
                    fonts,
                    hits: Vec::new(),
                    update_ui: UpdateUi::Idle,
                    plugin_ui: PluginUi::load(),
                    diagnostic_note: None,
                });
            });
            window
        };

        let current_dpi = with_state(|state| state.dpi).unwrap_or(layout.dpi);
        // Reopening settings always starts from the preview page, even if the
        // window was closed while looking at About or Help.
        with_state_mut(|state| {
            state.page = Page::Preview;
            state.focus_row = 0;
            state.hovered = None;
            state.keyboard = false;
            state.plugin_ui.installed = crate::plugin_updates::installed_versions();
            state.plugin_ui.pending = crate::plugin_updates::pending_versions();
        });
        if current_dpi != layout.dpi {
            if let Some(old) = with_state_mut(|state| {
                let old = state.fonts;
                state.dpi = layout.dpi;
                state.fonts = create_fonts(layout.dpi);
                old
            }) {
                delete_fonts(&old);
            }
        }
        sync_titlebar(hwnd);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            layout.x,
            layout.y,
            layout.width,
            layout.height,
            SWP_SHOWWINDOW,
        );
        let _ = InvalidateRect(Some(hwnd), None, true);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);
    }
}

fn hide() {
    with_state(|state| unsafe {
        let _ = KillTimer(Some(state.hwnd), UPDATE_TIMER_ID);
        let _ = ShowWindow(state.hwnd, SW_HIDE);
    });
}

/// Keeps the native caption bar in step with the app palette.
unsafe fn sync_titlebar(hwnd: HWND) {
    let palette = theme::current();
    let dark: i32 = i32::from(theme::is_dark());
    let caption = palette.background;
    let text = palette.title_fg;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark as *const i32 as *const c_void,
        size_of::<i32>() as u32,
    );
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_CAPTION_COLOR,
        &caption as *const COLORREF as *const c_void,
        size_of::<COLORREF>() as u32,
    );
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_TEXT_COLOR,
        &text as *const COLORREF as *const c_void,
        size_of::<COLORREF>() as u32,
    );
    let _ = SetWindowPos(
        hwnd,
        None,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
    );
    let _ = InvalidateRect(Some(hwnd), None, false);
}

unsafe fn create_fonts(dpi: u32) -> Fonts {
    let make = |px: i32, weight: i32| unsafe {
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
            CLEARTYPE_QUALITY,
            0,
            w!("Microsoft YaHei UI"),
        )
    };

    let mut fonts = Fonts {
        brand: make(16, 700),
        brand_mark: make(20, 700),
        page_title: make(21, 700),
        section: make(14, 600),
        hint: make(12, 400),
        body: make(13, 400),
        option: make(13, 600),
    };
    if fonts.body.0.is_null() {
        let stock = HFONT(GetStockObject(DEFAULT_GUI_FONT).0);
        fonts = Fonts {
            brand: stock,
            brand_mark: stock,
            page_title: stock,
            section: stock,
            hint: stock,
            body: stock,
            option: stock,
        };
    }
    fonts
}

unsafe fn delete_fonts(fonts: &Fonts) {
    let stock = GetStockObject(DEFAULT_GUI_FONT).0;
    for font in [
        fonts.brand,
        fonts.brand_mark,
        fonts.page_title,
        fonts.section,
        fonts.hint,
        fonts.body,
        fonts.option,
    ] {
        if !font.0.is_null() && font.0 as isize != stock as isize {
            let _ = DeleteObject(HGDIOBJ(font.0));
        }
    }
}

/// The rows on a page, in display order. The About page is laid out by hand.
fn rows(page: Page) -> Vec<Row> {
    match page {
        Page::Preview => vec![
            Row {
                label: "预览键",
                hint: "在资源管理器里按下这个键打开预览",
                options: TriggerKey::ALL
                    .iter()
                    .map(|key| (key.label(), Choice::Trigger(*key)))
                    .collect(),
            },
            Row {
                label: "方向键跟随",
                hint: "单选时焦点留在资源管理器，多选时方向键切换选中项",
                options: vec![("开", Choice::Arrow(true)), ("关", Choice::Arrow(false))],
            },
            Row {
                label: "失焦保持打开",
                hint: "切到别的窗口时预览不自动关闭（也可点预览窗上的图钉）",
                options: vec![
                    ("开", Choice::KeepOpen(true)),
                    ("关", Choice::KeepOpen(false)),
                ],
            },
            Row {
                label: "图片缩放上限",
                hint: "鼠标滚轮最大可放大到的比例",
                options: config::ZOOM_CHOICES
                    .iter()
                    .zip(ZOOM_LABELS)
                    .map(|(value, label)| (label, Choice::Zoom(*value)))
                    .collect(),
            },
            Row {
                label: "预览窗口大小",
                hint: "自适应按内容定尺寸；贴边等比放大到贴住屏幕一边；最大化铺满工作区",
                options: config::WindowMode::ALL
                    .iter()
                    .map(|mode| (mode.label(), Choice::WindowMode(*mode)))
                    .collect(),
            },
        ],
        Page::General => vec![
            Row {
                label: "外观模式",
                hint: "选择浅色、深色，或跟随系统自动切换",
                options: vec![
                    ("跟随系统", Choice::Theme(Theme::System)),
                    ("深色", Choice::Theme(Theme::Dark)),
                    ("浅色", Choice::Theme(Theme::Light)),
                ],
            },
            Row {
                label: "开机自动运行",
                hint: "登录 Windows 后自动在后台启动 peekrs",
                options: vec![
                    ("开", Choice::Autostart(true)),
                    ("关", Choice::Autostart(false)),
                ],
            },
            Row {
                label: "后台预热 Office",
                hint: "启动时预热哪个预览服务：「上次使用」只常驻一个（约 150–200MB），「全部」会同时常驻三个（约 500–700MB）",
                options: config::OfficePrewarmMode::ALL
                    .iter()
                    .map(|mode| (mode.label(), Choice::OfficePrewarm(*mode)))
                    .collect(),
            },
        ],
        Page::Plugins | Page::Help | Page::About => Vec::new(),
    }
}

fn is_selected(config: &config::Config, choice: Choice) -> bool {
    match choice {
        Choice::Theme(value) => config.theme == value,
        Choice::Trigger(value) => config.trigger == value,
        Choice::Arrow(value) => config.arrow_nav == value,
        Choice::Zoom(value) => config.max_zoom == value,
        Choice::Autostart(value) => crate::tray::autostart_enabled() == value,
        Choice::KeepOpen(value) => config.keep_open == value,
        Choice::OfficePrewarm(value) => config.office_prewarm == value,
        Choice::WindowMode(value) => config.window_mode == value,
    }
}

fn apply(choice: Choice) {
    match choice {
        Choice::Theme(value) => {
            let _ = config::set_theme(value);
            crate::window::refresh();
        }
        Choice::Trigger(value) => {
            config::update(|config| config.trigger = value);
            crate::tray::update_tip(crate::window::hwnd());
        }
        Choice::Arrow(value) => config::update(|config| config.arrow_nav = value),
        Choice::Zoom(value) => config::update(|config| config.max_zoom = value),
        Choice::KeepOpen(value) => {
            config::update(|config| config.keep_open = value);
            crate::window::refresh();
        }
        Choice::Autostart(value) => {
            if let Err(error) = crate::tray::set_autostart(value) {
                crate::log::write(&format!("设置开机自启失败：{error}"));
            }
        }
        Choice::OfficePrewarm(value) => {
            config::update(|config| config.office_prewarm = value);
        }
        Choice::WindowMode(value) => {
            config::update(|config| config.window_mode = value);
        }
    }
    crate::log::write(&format!("设置：{choice:?}"));
    if let Some(hwnd) = with_state(|state| state.hwnd) {
        if !hwnd.0.is_null() {
            // Theme changes also recolour the native caption bar.
            unsafe { sync_titlebar(hwnd) };
        }
    }
}

fn invalidate_settings() {
    if let Some(hwnd) = with_state(|state| state.hwnd) {
        if !hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    }
}

fn trigger_update_check() {
    let Some(hwnd) = with_state(|state| {
        if state.update_ui.enabled() {
            Some(state.hwnd)
        } else {
            None
        }
    })
    .flatten() else {
        return;
    };
    if hwnd.0.is_null() {
        return;
    }
    with_state_mut(|state| {
        state.update_ui = UpdateUi::Checking;
        state.hovered = None;
    });
    invalidate_settings();
    crate::log::write("设置：检查更新");
    let window = hwnd.0 as isize;
    // Network work never touches the message loop.
    std::thread::spawn(move || {
        let outcome = crate::update::check_latest();
        let payload = Box::into_raw(Box::new(outcome)) as isize;
        unsafe {
            let target = HWND(window as *mut c_void);
            if PostMessageW(Some(target), WM_APP_CHECK_DONE, WPARAM(0), LPARAM(payload)).is_err() {
                drop(Box::from_raw(payload as *mut crate::update::CheckOutcome));
            }
        }
    });
}

fn trigger_update_download(latest: String) {
    let Some(hwnd) = with_state(|state| {
        if matches!(
            state.update_ui,
            UpdateUi::Newer { .. } | UpdateUi::DownloadFailed { .. }
        ) {
            Some(state.hwnd)
        } else {
            None
        }
    })
    .flatten() else {
        return;
    };
    if hwnd.0.is_null() {
        return;
    }
    with_state_mut(|state| {
        state.update_ui = UpdateUi::Downloading {
            latest: latest.clone(),
        };
        state.hovered = None;
    });
    unsafe {
        let _ = SetTimer(Some(hwnd), UPDATE_TIMER_ID, 200, None);
    }
    invalidate_settings();
    let window = hwnd.0 as isize;
    std::thread::spawn(move || {
        crate::log::write(&format!("设置：下载更新包 {latest}"));
        let result = crate::update::download_by_tag(&latest);
        match &result {
            Ok(path) => crate::log::write(&format!("update: downloaded to {}", path.display())),
            Err(error) => crate::log::write(&format!("update: download failed: {error}")),
        }
        let outcome = crate::update::DownloadOutcome { latest, result };
        let payload = Box::into_raw(Box::new(outcome)) as isize;
        unsafe {
            let target = HWND(window as *mut c_void);
            if PostMessageW(
                Some(target),
                WM_APP_DOWNLOAD_DONE,
                WPARAM(0),
                LPARAM(payload),
            )
            .is_err()
            {
                drop(Box::from_raw(
                    payload as *mut crate::update::DownloadOutcome,
                ));
            }
        }
    });
}

fn activate_update_action() {
    let Some(ui) = with_state(|state| state.update_ui.clone()) else {
        return;
    };
    match ui {
        UpdateUi::Checking | UpdateUi::Downloading { .. } => {}
        UpdateUi::Newer { latest, .. } | UpdateUi::DownloadFailed { latest, .. } => {
            trigger_update_download(latest);
        }
        UpdateUi::Idle
        | UpdateUi::UpToDate { .. }
        | UpdateUi::CheckFailed(_)
        | UpdateUi::Downloaded { .. } => trigger_update_check(),
    }
}

fn post_to_settings<T>(hwnd: HWND, message: u32, value: T) {
    let payload = Box::into_raw(Box::new(value)) as isize;
    unsafe {
        if PostMessageW(Some(hwnd), message, WPARAM(0), LPARAM(payload)).is_err() {
            drop(Box::from_raw(payload as *mut T));
        }
    }
}

fn show_settings_message(title: &str, body: &str, error: bool) {
    let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let body: Vec<u16> = body.encode_utf16().chain(std::iter::once(0)).collect();
    let hwnd = with_state(|state| state.hwnd).unwrap_or_default();
    let parent = (!hwnd.0.is_null()).then_some(hwnd);
    unsafe {
        MessageBoxW(
            parent,
            PCWSTR(body.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK
                | if error {
                    MB_ICONERROR
                } else {
                    MB_ICONINFORMATION
                },
        );
    }
}

fn ensure_plugins_checked() {
    let should_check = with_state(|state| {
        state.page == Page::Plugins
            && !state.plugin_ui.checked
            && !state.plugin_ui.checking
            && state.plugin_ui.active.is_none()
    })
    .unwrap_or(false);
    if should_check {
        trigger_plugin_check();
    }
}

fn trigger_plugin_check() {
    let Some(hwnd) = with_state(|state| {
        if state.plugin_ui.checking || state.plugin_ui.active.is_some() {
            None
        } else {
            Some(state.hwnd)
        }
    })
    .flatten() else {
        return;
    };
    if hwnd.0.is_null() {
        return;
    }
    with_state_mut(|state| {
        state.plugin_ui.checking = true;
        state.plugin_ui.check_error = None;
        state.hovered = None;
        state.keyboard = false;
    });
    invalidate_settings();
    crate::log::write("设置：检查官方插件更新");
    let window = hwnd.0 as isize;
    std::thread::spawn(move || {
        let result = crate::plugin_updates::check_latest();
        if let Err(error) = &result {
            crate::log::write(&format!("plugin: release check failed: {error}"));
        }
        let target = HWND(window as *mut c_void);
        post_to_settings(
            target,
            WM_APP_PLUGIN_CHECK_DONE,
            PluginCheckOutcome { result },
        );
    });
}

fn trigger_plugin_action(id: &'static str) {
    let Some((hwnd, asset, already_installed)) = with_state(|state| {
        if state.plugin_ui.checking || state.plugin_ui.active.is_some() {
            return None;
        }
        if state.plugin_ui.pending.contains_key(id) {
            return None;
        }
        let plugin = crate::plugin_updates::official_plugin(id)?;
        if plugin.bundled {
            return None;
        }
        let asset = state
            .plugin_ui
            .assets
            .iter()
            .find(|asset| asset.id == id)?
            .clone();
        let already_installed = state.plugin_ui.installed.contains_key(id);
        Some((state.hwnd, asset, already_installed))
    })
    .flatten() else {
        return;
    };
    if hwnd.0.is_null() {
        return;
    }
    let Some(plugin) = crate::plugin_updates::official_plugin(id) else {
        return;
    };
    with_state_mut(|state| {
        state.plugin_ui.active = Some(id);
        state.plugin_ui.notes.remove(id);
        state.hovered = None;
        state.keyboard = false;
    });
    invalidate_settings();
    crate::log::write(&format!(
        "设置：{}插件 {id} v{}",
        if already_installed {
            "更新"
        } else {
            "安装"
        },
        asset.version
    ));
    let window = hwnd.0 as isize;
    std::thread::spawn(move || {
        let result = crate::plugin_updates::download_and_install(id, &asset, already_installed);
        let target = HWND(window as *mut c_void);
        post_to_settings(
            target,
            WM_APP_PLUGIN_ACTION_DONE,
            PluginActionOutcome {
                id,
                name: plugin.name,
                formats: plugin.formats,
                result,
            },
        );
    });
}

fn reset_defaults() {
    let defaults = config::Config::default();
    let _ = config::set_theme(defaults.theme);
    config::update(|config| *config = defaults.clone());
    if crate::tray::autostart_enabled() {
        if let Err(error) = crate::tray::set_autostart(false) {
            crate::log::write(&format!("恢复默认设置：关闭开机自启失败：{error}"));
        }
    }
    crate::tray::update_tip(crate::window::hwnd());
    crate::window::refresh();
    crate::log::write("设置：恢复默认设置");
    if let Some(hwnd) = with_state(|state| state.hwnd) {
        if !hwnd.0.is_null() {
            unsafe { sync_titlebar(hwnd) };
        }
    }
}

fn copy_version_info(hwnd: HWND) {
    let mut info = format!(
        "peekrs v{}（{} / {}）",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    if let Some(path) = config::path() {
        info.push_str(&format!("\n配置文件：{}", path.display()));
    }
    if let Some(path) = crate::log::path() {
        info.push_str(&format!("\n日志文件：{}", path.display()));
    }
    crate::window::copy_text(hwnd, &info);
    crate::log::write("设置：复制版本信息");
}

fn open_repo() {
    crate::log::write("设置：打开项目仓库");
    let url: Vec<u16> = REPO_URL.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(url.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Paints the application mark (the same eye icon embedded in the exe) into
/// `rect`, falling back to the old blue "p" tile if the icon resource is
/// missing.
unsafe fn draw_app_mark(hdc: HDC, rect: &RECT, dpi: u32, fonts: &Fonts) {
    let size = rect.right - rect.left;
    if size > 0 {
        if let Ok(module) = GetModuleHandleW(None) {
            if let Ok(handle) = LoadImageW(
                Some(HINSTANCE(module.0)),
                PCWSTR(1 as *const u16),
                IMAGE_ICON,
                size,
                size,
                LR_DEFAULTCOLOR,
            ) {
                let icon = HICON(handle.0);
                let _ = DrawIconEx(
                    hdc, rect.left, rect.top, icon, size, size, 0, None, DI_NORMAL,
                );
                let _ = DestroyIcon(icon);
                return;
            }
        }
    }
    fill_round_rect(hdc, rect, scale(10, dpi), fill_accent());
    let mut text = *rect;
    draw_text(
        hdc,
        "p",
        &mut text,
        fonts.brand_mark,
        WHITE,
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
}

// ---------------------------------------------------------------------------
// Painting
// ---------------------------------------------------------------------------

unsafe fn fill_rect(hdc: HDC, rect: &RECT, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    let _ = FillRect(hdc, rect, brush);
    let _ = DeleteObject(HGDIOBJ(brush.0));
}

unsafe fn fill_round_rect(hdc: HDC, rect: &RECT, radius: i32, color: COLORREF) {
    crate::paint::fill_round_rect(hdc, rect, radius, color);
}

unsafe fn stroke_round_rect(hdc: HDC, rect: &RECT, radius: i32, color: COLORREF) {
    crate::paint::stroke_round_rect(hdc, rect, radius, 1.0, color);
}

unsafe fn draw_text(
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

unsafe fn measure_text(hdc: HDC, text: &str, font: HFONT) -> i32 {
    if font.0.is_null() || text.is_empty() {
        return 0;
    }
    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut size = SIZE::default();
    let _ = GetTextExtentPoint32W(hdc, &units, &mut size);
    SelectObject(hdc, previous);
    size.cx
}

/// Height needed to draw `text` wrapped inside `width`, using the same flags
/// as the hint painter so the row can reserve the right number of lines.
unsafe fn measure_wrapped_height(hdc: HDC, text: &str, font: HFONT, width: i32) -> i32 {
    if font.0.is_null() || text.is_empty() {
        return 0;
    }
    let previous = SelectObject(hdc, HGDIOBJ(font.0));
    let mut units: Vec<u16> = text.encode_utf16().collect();
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: width.max(1),
        bottom: 0,
    };
    let height = DrawTextW(
        hdc,
        &mut units,
        &mut rect,
        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_CALCRECT,
    );
    SelectObject(hdc, previous);
    height
}

fn point_in(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            let mut paint_struct = PAINTSTRUCT::default();
            let device = BeginPaint(hwnd, &mut paint_struct);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let width = client.right - client.left;
            let height = client.bottom - client.top;
            if width > 0 && height > 0 {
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
            LRESULT(0)
        }
        WM_PRINTCLIENT => {
            draw_client(hwnd, HDC(wparam.0 as *mut c_void));
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let hit = with_state(|state| hit_at(state, x, y)).flatten();
            let changed = with_state_mut(|state| {
                let changed = state.hovered != hit || state.keyboard;
                state.hovered = hit;
                state.keyboard = false;
                changed
            })
            .unwrap_or(false);
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut track);
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let changed = with_state_mut(|state| {
                let changed = state.hovered.is_some();
                state.hovered = None;
                changed
            })
            .unwrap_or(false);
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let mut point = POINT::default();
                let _ = GetCursorPos(&mut point);
                let _ = ScreenToClient(hwnd, &mut point);
                let hit = with_state(|state| hit_at(state, point.x, point.y)).flatten();
                if hit.is_some() {
                    if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                        let _ = SetCursor(Some(cursor));
                    }
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let hit = with_state(|state| hit_at(state, x, y)).flatten();
            if let Some(hit) = hit {
                match hit {
                    Hit::Nav(page) => {
                        with_state_mut(|state| {
                            state.page = page;
                            state.focus_row = 0;
                            state.keyboard = false;
                            state.hovered = Some(hit);
                            state.diagnostic_note = None;
                        });
                        ensure_plugins_checked();
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::Option(choice) => {
                        let row_index = with_state(|state| {
                            rows(state.page)
                                .iter()
                                .position(|row| row.options.iter().any(|(_, item)| *item == choice))
                        })
                        .flatten()
                        .unwrap_or(0);
                        apply(choice);
                        with_state_mut(|state| {
                            state.focus_row = row_index;
                            state.keyboard = false;
                            state.hovered = Some(hit);
                        });
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::CheckUpdate => {
                        with_state_mut(|state| {
                            state.keyboard = false;
                        });
                        activate_update_action();
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::CheckPlugins => {
                        trigger_plugin_check();
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::PluginAction(id) => {
                        trigger_plugin_action(id);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::RepoLink => {
                        open_repo();
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::ResetDefaults => {
                        with_state_mut(|state| {
                            state.keyboard = false;
                        });
                        reset_defaults();
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::OpenLogs => {
                        crate::shell::open_log_folder();
                        with_state_mut(|state| {
                            state.keyboard = false;
                            state.diagnostic_note = Some("已打开日志目录");
                        });
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    Hit::CopyVersion => {
                        copy_version_info(hwnd);
                        with_state_mut(|state| {
                            state.keyboard = false;
                            state.diagnostic_note = Some("已复制版本信息到剪贴板");
                        });
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            handle_key(hwnd, wparam.0 as u16);
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == UPDATE_TIMER_ID {
                let downloading =
                    with_state(|state| matches!(state.update_ui, UpdateUi::Downloading { .. }))
                        .unwrap_or(false);
                if downloading {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                } else {
                    let _ = KillTimer(Some(hwnd), UPDATE_TIMER_ID);
                }
            }
            LRESULT(0)
        }
        WM_APP_CHECK_DONE => {
            let pointer = lparam.0 as *mut crate::update::CheckOutcome;
            if !pointer.is_null() {
                let outcome = unsafe { *Box::from_raw(pointer) };
                let next = match outcome {
                    crate::update::CheckOutcome::UpToDate { current, .. } => {
                        UpdateUi::UpToDate { current }
                    }
                    crate::update::CheckOutcome::Newer { current, latest } => {
                        UpdateUi::Newer { current, latest }
                    }
                    crate::update::CheckOutcome::Failed(message) => UpdateUi::CheckFailed(message),
                };
                with_state_mut(|state| {
                    state.update_ui = next;
                    state.hovered = None;
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_APP_DOWNLOAD_DONE => {
            let _ = KillTimer(Some(hwnd), UPDATE_TIMER_ID);
            let pointer = lparam.0 as *mut crate::update::DownloadOutcome;
            if !pointer.is_null() {
                let outcome = unsafe { *Box::from_raw(pointer) };
                let next = match outcome.result {
                    Ok(path) => {
                        let file = path
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        UpdateUi::Downloaded {
                            latest: outcome.latest,
                            file,
                        }
                    }
                    Err(message) => UpdateUi::DownloadFailed {
                        latest: outcome.latest,
                        message,
                    },
                };
                with_state_mut(|state| {
                    state.update_ui = next;
                    state.hovered = None;
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_APP_PLUGIN_CHECK_DONE => {
            let pointer = lparam.0 as *mut PluginCheckOutcome;
            if !pointer.is_null() {
                let outcome = unsafe { *Box::from_raw(pointer) };
                with_state_mut(|state| {
                    state.plugin_ui.checking = false;
                    state.plugin_ui.checked = true;
                    match outcome.result {
                        Ok(release) => {
                            state.plugin_ui.latest_version = Some(release.version);
                            state.plugin_ui.assets = release.assets;
                            state.plugin_ui.check_error = None;
                        }
                        Err(error) => {
                            state.plugin_ui.check_error = Some(error);
                        }
                    }
                    state.plugin_ui.installed = crate::plugin_updates::installed_versions();
                    state.plugin_ui.pending = crate::plugin_updates::pending_versions();
                    state.hovered = None;
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_APP_PLUGIN_ACTION_DONE => {
            let pointer = lparam.0 as *mut PluginActionOutcome;
            if !pointer.is_null() {
                let outcome = unsafe { *Box::from_raw(pointer) };
                let mut popup: Option<(String, String, bool)> = None;
                with_state_mut(|state| {
                    state.plugin_ui.active = None;
                    state.plugin_ui.installed = crate::plugin_updates::installed_versions();
                    state.plugin_ui.pending = crate::plugin_updates::pending_versions();
                    match &outcome.result {
                        Ok(crate::plugin_updates::InstallResult::Installed { version, loaded }) => {
                            if *loaded > 0 {
                                let note = format!("已安装 v{version}，并已立即加载生效");
                                state
                                    .plugin_ui
                                    .notes
                                    .insert(outcome.id, PluginNote::Ok(note));
                                popup = Some((
                                    "插件安装成功".to_string(),
                                    format!(
                                        "插件「{}」已安装成功，并已立即加载生效。\n\n现在按空格即可预览：{}",
                                        outcome.name, outcome.formats
                                    ),
                                    false,
                                ));
                            } else {
                                let note = format!("已安装 v{version}，重启 peekrs 后生效");
                                state
                                    .plugin_ui
                                    .notes
                                    .insert(outcome.id, PluginNote::Ok(note));
                                popup = Some((
                                    "插件安装成功".to_string(),
                                    format!(
                                        "插件「{}」已安装成功。\n\n重启 peekrs 后生效。",
                                        outcome.name
                                    ),
                                    false,
                                ));
                            }
                        }
                        Ok(crate::plugin_updates::InstallResult::PendingRestart { version }) => {
                            let note = "插件包已通过 SHA-256 与 ABI 校验，重启后自动替换旧版本"
                                .to_string();
                            state
                                .plugin_ui
                                .notes
                                .insert(outcome.id, PluginNote::Ok(note));
                            popup = Some((
                                "插件更新已准备好".to_string(),
                                format!(
                                    "插件「{}」的 v{version} 已下载并通过校验。\n\n重启 peekrs 后生效。",
                                    outcome.name
                                ),
                                false,
                            ));
                        }
                        Err(message) => {
                            state
                                .plugin_ui
                                .notes
                                .insert(outcome.id, PluginNote::Error(message.clone()));
                            popup = Some((
                                "插件操作失败".to_string(),
                                format!("插件「{}」处理失败：\n\n{message}", outcome.name),
                                true,
                            ));
                        }
                    }
                    state.hovered = None;
                });
                crate::log::write(&format!(
                    "设置：插件 {} 操作结束：{}",
                    outcome.name,
                    match &outcome.result {
                        Ok(crate::plugin_updates::InstallResult::Installed { version, loaded }) =>
                            format!("已安装 v{version}（加载 {loaded} 个）"),
                        Ok(crate::plugin_updates::InstallResult::PendingRestart { version }) => {
                            format!("v{version} 已就绪，等待重启")
                        }
                        Err(error) => format!("失败：{error}"),
                    }
                ));
                if let Some((title, body, error)) = popup {
                    show_settings_message(&title, &body, error);
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let actual_dpi = (((wparam.0 >> 16) & 0xFFFF) as u32).max(96);
            let anchor = if lparam.0 != 0 {
                let rect = *(lparam.0 as *const RECT);
                POINT {
                    x: (rect.left + rect.right) / 2,
                    y: (rect.top + rect.bottom) / 2,
                }
            } else {
                let mut cursor = POINT::default();
                let _ = GetCursorPos(&mut cursor);
                cursor
            };
            let layout = settings_layout(actual_dpi, work_area_for_point(anchor));
            let _ = SetWindowPos(
                hwnd,
                None,
                layout.x,
                layout.y,
                layout.width,
                layout.height,
                SWP_NOZORDER,
            );
            let old = with_state_mut(|state| {
                if state.dpi == layout.dpi {
                    None
                } else {
                    let old = state.fonts;
                    state.dpi = layout.dpi;
                    state.fonts = create_fonts(layout.dpi);
                    Some(old)
                }
            })
            .flatten();
            if let Some(old) = old {
                delete_fonts(&old);
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_CLOSE => {
            hide();
            LRESULT(0)
        }
        WM_DESTROY => {
            STATE.with(|slot| {
                if let Some(state) = slot.borrow_mut().take() {
                    unsafe { delete_fonts(&state.fonts) };
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

fn hit_at(state: &SettingsState, x: i32, y: i32) -> Option<Hit> {
    state
        .hits
        .iter()
        .rev()
        .find(|(_, rect)| point_in(rect, x, y))
        .map(|(hit, _)| *hit)
}

fn handle_key(hwnd: HWND, key: u16) {
    if key == VK_ESCAPE.0 {
        hide();
        return;
    }

    let Some((page, focus_row)) = with_state(|state| (state.page, state.focus_row)) else {
        return;
    };
    let page_rows = rows(page);

    if key == VK_TAB.0 {
        let current = Page::ALL.iter().position(|item| *item == page).unwrap_or(0);
        let delta = if unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0 {
            -1
        } else {
            1
        };
        let next = (current as i32 + delta).rem_euclid(Page::ALL.len() as i32) as usize;
        with_state_mut(|state| {
            state.page = Page::ALL[next];
            state.focus_row = 0;
            state.keyboard = true;
            state.hovered = None;
            state.diagnostic_note = None;
        });
        ensure_plugins_checked();
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        return;
    }

    if page == Page::About {
        if key == VK_RETURN.0 {
            activate_update_action();
            with_state_mut(|state| state.keyboard = true);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
        return;
    }

    if page_rows.is_empty() {
        return;
    }

    if key == VK_UP.0 || key == VK_DOWN.0 {
        let delta = if key == VK_UP.0 { -1 } else { 1 };
        let next = (focus_row as i32 + delta).rem_euclid(page_rows.len() as i32) as usize;
        with_state_mut(|state| {
            state.focus_row = next;
            state.keyboard = true;
        });
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        return;
    }

    if key == VK_LEFT.0 || key == VK_RIGHT.0 {
        let row = &page_rows[focus_row.min(page_rows.len() - 1)];
        let config = config::current();
        let selected = row
            .options
            .iter()
            .position(|(_, choice)| is_selected(&config, *choice))
            .unwrap_or(0);
        let delta = if key == VK_LEFT.0 { -1 } else { 1 };
        let next = (selected as i32 + delta).rem_euclid(row.options.len() as i32) as usize;
        let choice = row.options[next].1;
        apply(choice);
        with_state_mut(|state| {
            state.focus_row = focus_row.min(page_rows.len() - 1);
            state.keyboard = true;
            state.hovered = None;
        });
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

unsafe fn draw_client(hwnd: HWND, hdc: HDC) {
    let Some((
        dpi,
        page,
        focus_row,
        hovered,
        keyboard,
        fonts,
        update_ui,
        plugin_ui,
        diagnostic_note,
    )) = with_state(|state| {
        (
            state.dpi,
            state.page,
            state.focus_row,
            state.hovered,
            state.keyboard,
            state.fonts,
            state.update_ui.clone(),
            state.plugin_ui.clone(),
            state.diagnostic_note,
        )
    })
    else {
        return;
    };
    let palette = theme::current();
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    if client.right <= 0 || client.bottom <= 0 {
        return;
    }

    fill_rect(hdc, &client, palette.canvas);

    let sidebar = RECT {
        left: 0,
        top: 0,
        right: scale(SIDEBAR_W, dpi),
        bottom: client.bottom,
    };
    fill_rect(hdc, &sidebar, palette.background);
    let divider = RECT {
        left: sidebar.right - 1,
        top: 0,
        right: sidebar.right,
        bottom: client.bottom,
    };
    fill_rect(hdc, &divider, palette.rule);

    let mut hits: Vec<(Hit, RECT)> = Vec::new();

    // Navigation list.
    let nav_left = scale(14, dpi);
    let nav_right = sidebar.right - scale(14, dpi);
    let mut nav_y = scale(24, dpi);
    let nav_h = scale(42, dpi);
    for item in Page::ALL {
        let rect = RECT {
            left: nav_left,
            top: nav_y,
            right: nav_right,
            bottom: nav_y + nav_h,
        };
        let active = item == page;
        let hover = hovered == Some(Hit::Nav(item));
        if active {
            fill_round_rect(hdc, &rect, scale(10, dpi), active_bg());
        } else if hover {
            fill_round_rect(hdc, &rect, scale(10, dpi), hover_bg());
        }
        let color = if active {
            palette.accent
        } else {
            palette.body_fg
        };
        let icon_size = scale(16, dpi);
        draw_nav_icon(
            hdc,
            item,
            rect.left + scale(16, dpi),
            rect.top + (nav_h - icon_size) / 2,
            icon_size,
            color,
            dpi,
        );
        let mut label_rect = RECT {
            left: rect.left + scale(44, dpi),
            top: rect.top,
            right: rect.right - scale(8, dpi),
            bottom: rect.bottom,
        };
        draw_text(
            hdc,
            item.label(),
            &mut label_rect,
            if active { fonts.option } else { fonts.body },
            color,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        hits.push((Hit::Nav(item), rect));
        nav_y += nav_h + scale(6, dpi);
    }

    // Sidebar brand block at the bottom, like QcClip's.
    let brand_size = scale(32, dpi);
    let brand_top = client.bottom - scale(22, dpi) - scale(54, dpi);
    let chip = RECT {
        left: scale(20, dpi),
        top: brand_top + (scale(54, dpi) - brand_size) / 2,
        right: scale(20, dpi) + brand_size,
        bottom: brand_top + (scale(54, dpi) - brand_size) / 2 + brand_size,
    };
    draw_app_mark(hdc, &chip, dpi, &fonts);
    let mut brand_rect = RECT {
        left: chip.right + scale(10, dpi),
        top: brand_top + scale(6, dpi),
        right: sidebar.right - scale(10, dpi),
        bottom: brand_top + scale(28, dpi),
    };
    draw_text(
        hdc,
        "peekrs",
        &mut brand_rect,
        fonts.brand,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let mut version_rect = RECT {
        left: brand_rect.left,
        top: brand_top + scale(29, dpi),
        right: sidebar.right - scale(10, dpi),
        bottom: brand_top + scale(48, dpi),
    };
    draw_text(
        hdc,
        &format!("v{}", env!("CARGO_PKG_VERSION")),
        &mut version_rect,
        fonts.hint,
        palette.dim_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );

    // Right pane heading.
    let pane_left = scale(SIDEBAR_W, dpi) + scale(PANE_PAD, dpi);
    let pane_right = client.right - scale(PANE_PAD, dpi);
    let mut title_rect = RECT {
        left: pane_left,
        top: scale(24, dpi),
        right: pane_right,
        bottom: scale(56, dpi),
    };
    draw_text(
        hdc,
        page.title(),
        &mut title_rect,
        fonts.page_title,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let mut subtitle_rect = RECT {
        left: pane_left,
        top: scale(58, dpi),
        right: pane_right,
        bottom: scale(78, dpi),
    };
    draw_text(
        hdc,
        page.subtitle(),
        &mut subtitle_rect,
        fonts.hint,
        palette.dim_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Right pane card.
    let card_left = pane_left;
    let card_right = pane_right;
    let card_top = scale(CARD_TOP, dpi);
    if page == Page::About {
        draw_about(
            hdc,
            &fonts,
            dpi,
            card_left,
            card_top,
            card_right,
            palette,
            hovered,
            keyboard,
            focus_row,
            &update_ui,
            diagnostic_note,
            &mut hits,
        );
    } else if page == Page::Help {
        draw_help(hdc, &fonts, dpi, card_left, card_top, card_right, palette);
    } else if page == Page::Plugins {
        draw_plugins(
            hdc, &fonts, dpi, card_left, card_top, card_right, palette, hovered, &plugin_ui,
            &mut hits,
        );
    } else {
        let page_rows = rows(page);
        let action_h = scale(64, dpi);
        let has_reset = page == Page::General;
        let row_left = card_left + scale(24, dpi);
        let row_right = card_right - scale(24, dpi);
        let option_right = card_right - scale(22, dpi);
        let mut row_heights = Vec::with_capacity(page_rows.len());
        let mut row_text_rights = Vec::with_capacity(page_rows.len());
        let mut row_hint_heights = Vec::with_capacity(page_rows.len());
        for row in &page_rows {
            let option_rects = layout_segments(hdc, row, &fonts, dpi, option_right, 0);
            let group_left = option_rects
                .first()
                .map(|rect| rect.left)
                .unwrap_or(row_right);
            let text_right = (group_left - scale(18, dpi)).max(row_left + scale(120, dpi));
            let text_width = (text_right - row_left).max(1);
            let hint_h =
                measure_wrapped_height(hdc, row.hint, fonts.hint, text_width).max(scale(16, dpi));
            let needed = scale(18, dpi) + scale(24, dpi) + scale(4, dpi) + hint_h + scale(14, dpi);
            row_heights.push(needed.max(scale(ROW_H, dpi)));
            row_text_rights.push(text_right);
            row_hint_heights.push(hint_h);
        }
        let rows_total: i32 = row_heights.iter().sum();
        let card_bottom = card_top
            + scale(10, dpi)
            + rows_total
            + if has_reset { action_h } else { 0 }
            + scale(6, dpi);
        let card = RECT {
            left: card_left,
            top: card_top,
            right: card_right,
            bottom: card_bottom,
        };
        fill_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.background);
        stroke_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.rule);

        let config = config::current();
        let mut y = card_top + scale(8, dpi);
        for (index, row) in page_rows.iter().enumerate() {
            let row_h = row_heights[index];
            let text_right = row_text_rights[index];
            let hint_h = row_hint_heights[index];
            let center_y = y + row_h / 2;
            let option_rects = layout_segments(hdc, row, &fonts, dpi, option_right, center_y);
            let content_h = scale(24, dpi) + scale(4, dpi) + hint_h;
            let content_top = y + ((row_h - content_h) / 2).max(scale(12, dpi));

            let mut title = RECT {
                left: row_left,
                top: content_top,
                right: text_right,
                bottom: content_top + scale(24, dpi),
            };
            draw_text(
                hdc,
                row.label,
                &mut title,
                fonts.section,
                palette.title_fg,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            let hint_top = content_top + scale(24, dpi) + scale(4, dpi);
            let mut hint = RECT {
                left: row_left,
                top: hint_top,
                right: text_right,
                bottom: hint_top + hint_h,
            };
            draw_text(
                hdc,
                row.hint,
                &mut hint,
                fonts.hint,
                palette.dim_fg,
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );

            if let (Some(first), Some(last)) = (option_rects.first(), option_rects.last()) {
                let pad = scale(3, dpi);
                let group = RECT {
                    left: first.left - pad,
                    top: first.top - pad,
                    right: last.right + pad,
                    bottom: last.bottom + pad,
                };
                fill_round_rect(hdc, &group, scale(10, dpi), group_bg());
                stroke_round_rect(hdc, &group, scale(10, dpi), palette.rule);

                for ((label, choice), rect) in row.options.iter().zip(option_rects.iter()) {
                    let selected = is_selected(&config, *choice);
                    let is_hovered = hovered == Some(Hit::Option(*choice));
                    if selected {
                        fill_round_rect(hdc, rect, scale(8, dpi), fill_accent());
                    } else if is_hovered {
                        fill_round_rect(hdc, rect, scale(8, dpi), option_hover_bg());
                    }
                    let color = if selected { WHITE } else { palette.body_fg };
                    let mut label_rect = *rect;
                    draw_text(
                        hdc,
                        label,
                        &mut label_rect,
                        if selected { fonts.option } else { fonts.body },
                        color,
                        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
                    );
                    hits.push((Hit::Option(*choice), *rect));
                }

                if keyboard && index == focus_row {
                    let ring = RECT {
                        left: group.left - scale(2, dpi),
                        top: group.top - scale(2, dpi),
                        right: group.right + scale(2, dpi),
                        bottom: group.bottom + scale(2, dpi),
                    };
                    stroke_round_rect(hdc, &ring, scale(11, dpi), palette.accent);
                }
            }

            if index + 1 < page_rows.len() {
                let separator = RECT {
                    left: card_left + scale(24, dpi),
                    top: y + row_h,
                    right: card_right - scale(24, dpi),
                    bottom: y + row_h + 1,
                };
                fill_rect(hdc, &separator, palette.rule);
            }
            y += row_h;
        }

        if has_reset {
            let line = RECT {
                left: card_left + scale(24, dpi),
                top: y,
                right: card_right - scale(24, dpi),
                bottom: y + 1,
            };
            fill_rect(hdc, &line, palette.rule);
            let row_left = card_left + scale(24, dpi);
            let row_right = card_right - scale(22, dpi);
            let button_label = "恢复默认";
            let button_w = measure_text(hdc, button_label, fonts.body) + scale(30, dpi);
            let button_h = scale(30, dpi);
            let button_top = y + (action_h - button_h) / 2;
            let button = RECT {
                left: row_right - button_w,
                top: button_top,
                right: row_right,
                bottom: button_top + button_h,
            };
            let text_right = (button.left - scale(14, dpi)).max(row_left + scale(80, dpi));
            let mut label = RECT {
                left: row_left,
                top: y + scale(11, dpi),
                right: text_right,
                bottom: y + scale(33, dpi),
            };
            draw_text(
                hdc,
                "恢复默认设置",
                &mut label,
                fonts.section,
                palette.title_fg,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            let mut hint = RECT {
                left: row_left,
                top: y + scale(34, dpi),
                right: text_right,
                bottom: y + scale(55, dpi),
            };
            draw_text(
                hdc,
                "把预览与常规设置全部恢复为初始值",
                &mut hint,
                fonts.hint,
                palette.dim_fg,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            let reset_hover = hovered == Some(Hit::ResetDefaults);
            fill_round_rect(
                hdc,
                &button,
                scale(9, dpi),
                if reset_hover { active_bg() } else { group_bg() },
            );
            stroke_round_rect(hdc, &button, scale(9, dpi), palette.rule);
            let mut button_text = button;
            draw_text(
                hdc,
                button_label,
                &mut button_text,
                fonts.body,
                palette.body_fg,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            hits.push((Hit::ResetDefaults, button));
        }
    }

    with_state_mut(|state| state.hits = hits);
}

unsafe fn layout_segments(
    hdc: HDC,
    row: &Row,
    fonts: &Fonts,
    dpi: u32,
    right: i32,
    center_y: i32,
) -> Vec<RECT> {
    let option_h = scale(28, dpi);
    let min_w = scale(46, dpi);
    let text_pad = scale(12, dpi);
    let gap = scale(2, dpi);
    let group_pad = scale(3, dpi);
    let widths: Vec<i32> = row
        .options
        .iter()
        .map(|(label, _)| (measure_text(hdc, label, fonts.option) + text_pad * 2).max(min_w))
        .collect();
    let total =
        widths.iter().sum::<i32>() + gap * (widths.len().saturating_sub(1) as i32) + group_pad * 2;
    let mut x = right - total + group_pad;
    let top = center_y - option_h / 2;
    let mut rects = Vec::with_capacity(widths.len());
    for width in widths {
        rects.push(RECT {
            left: x,
            top,
            right: x + width,
            bottom: top + option_h,
        });
        x += width + gap;
    }
    rects
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_plugins(
    hdc: HDC,
    fonts: &Fonts,
    dpi: u32,
    left: i32,
    top: i32,
    right: i32,
    palette: &theme::Palette,
    hovered: Option<Hit>,
    plugin_ui: &PluginUi,
    hits: &mut Vec<(Hit, RECT)>,
) {
    let pad_x = scale(16, dpi);
    let card = RECT {
        left,
        top,
        right,
        bottom: top + scale(458, dpi),
    };
    fill_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.background);
    stroke_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.rule);

    let inner_left = left + pad_x;
    let inner_right = right - pad_x;
    let inner_w = inner_right - inner_left;
    let row_pad_y = scale(10, dpi);
    let title_h = scale(20, dpi);
    let line_gap = scale(1, dpi);
    let hint_min_h = scale(16, dpi);
    let mut y = top + scale(14, dpi);

    // Header row: title, latest-version hint and the refresh button.
    let check_enabled = !plugin_ui.checking && plugin_ui.active.is_none();
    let check_label = if plugin_ui.checking {
        "检查中…"
    } else {
        "检查更新"
    };
    let check_w = (measure_text(hdc, check_label, fonts.body) + scale(24, dpi)).max(scale(84, dpi));
    let check_h = scale(28, dpi);
    let check_button = RECT {
        left: inner_right - check_w,
        top: y,
        right: inner_right,
        bottom: y + check_h,
    };
    let mut heading = RECT {
        left: inner_left,
        top: y,
        right: check_button.left - scale(10, dpi),
        bottom: y + check_h,
    };
    draw_text(
        hdc,
        "官方插件",
        &mut heading,
        fonts.section,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let heading_w = measure_text(hdc, "官方插件", fonts.section);
    let mut status_rect = RECT {
        left: inner_left + heading_w + scale(12, dpi),
        top: y,
        right: check_button.left - scale(10, dpi),
        bottom: y + check_h,
    };
    let (status_text, status_color) = if plugin_ui.checking {
        ("正在检查官方插件发布…".to_string(), palette.accent)
    } else if let Some(error) = &plugin_ui.check_error {
        (format!("检查失败：{error}"), error_fg())
    } else if let Some(version) = &plugin_ui.latest_version {
        (format!("最新版本 v{version}"), success_fg())
    } else {
        ("尚未检查".to_string(), palette.dim_fg)
    };
    draw_text(
        hdc,
        &status_text,
        &mut status_rect,
        fonts.hint,
        status_color,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let check_hover = hovered == Some(Hit::CheckPlugins);
    let check_bg = if !check_enabled {
        group_bg()
    } else if check_hover {
        active_bg()
    } else {
        group_bg()
    };
    fill_round_rect(hdc, &check_button, scale(8, dpi), check_bg);
    stroke_round_rect(hdc, &check_button, scale(8, dpi), palette.rule);
    let mut check_text = check_button;
    draw_text(
        hdc,
        check_label,
        &mut check_text,
        fonts.body,
        if !check_enabled {
            palette.dim_fg
        } else if check_hover {
            palette.accent
        } else {
            palette.body_fg
        },
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    if check_enabled {
        hits.push((Hit::CheckPlugins, check_button));
    }
    y += check_h;

    let header_line = RECT {
        left: inner_left,
        top: y + scale(4, dpi),
        right: inner_right,
        bottom: y + scale(4, dpi) + 1,
    };
    fill_rect(hdc, &header_line, palette.rule);
    y += scale(4, dpi) + 1 + scale(6, dpi);

    // Section 1: bundled plugins, one clean list row per plugin.
    let caption_h = scale(18, dpi);
    let mut section = RECT {
        left: inner_left,
        top: y,
        right: inner_right,
        bottom: y + caption_h,
    };
    draw_text(
        hdc,
        "随主程序内置",
        &mut section,
        fonts.option,
        palette.body_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let mut section_hint = RECT {
        left: inner_left,
        top: y,
        right: inner_right,
        bottom: y + caption_h,
    };
    draw_text(
        hdc,
        "随主程序一起更新，无需单独安装",
        &mut section_hint,
        fonts.hint,
        palette.dim_fg,
        DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    y += caption_h + scale(2, dpi);

    let bundled_count = crate::plugin_updates::OFFICIAL_PLUGINS
        .iter()
        .filter(|plugin| plugin.bundled)
        .count();
    for (index, plugin) in crate::plugin_updates::OFFICIAL_PLUGINS
        .iter()
        .filter(|plugin| plugin.bundled)
        .enumerate()
    {
        let formats_text = format!("支持 {}", plugin.formats);
        let formats_h =
            measure_wrapped_height(hdc, &formats_text, fonts.hint, inner_w).max(hint_min_h);
        let description_h =
            measure_wrapped_height(hdc, plugin.description, fonts.hint, inner_w).max(hint_min_h);
        let row_h =
            row_pad_y + title_h + line_gap + formats_h + line_gap + description_h + row_pad_y;

        let title_top = y + row_pad_y;
        let name_w = measure_text(hdc, plugin.name, fonts.section);
        let mut title = RECT {
            left: inner_left,
            top: title_top,
            right: (inner_left + name_w + scale(8, dpi)).min(inner_right),
            bottom: title_top + title_h,
        };
        draw_text(
            hdc,
            plugin.name,
            &mut title,
            fonts.section,
            palette.title_fg,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        let meta_left = (inner_left + name_w + scale(10, dpi)).min(inner_right);
        let mut meta = RECT {
            left: meta_left,
            top: title_top,
            right: inner_right,
            bottom: title_top + title_h,
        };
        draw_text(
            hdc,
            &format!("v{} · 随主程序内置", env!("CARGO_PKG_VERSION")),
            &mut meta,
            fonts.hint,
            palette.accent,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let formats_top = title_top + title_h + line_gap;
        let mut formats = RECT {
            left: inner_left,
            top: formats_top,
            right: inner_right,
            bottom: formats_top + formats_h,
        };
        draw_text(
            hdc,
            &formats_text,
            &mut formats,
            fonts.hint,
            palette.body_fg,
            DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
        );

        let description_top = formats_top + formats_h + line_gap;
        let mut description = RECT {
            left: inner_left,
            top: description_top,
            right: inner_right,
            bottom: description_top + description_h,
        };
        draw_text(
            hdc,
            plugin.description,
            &mut description,
            fonts.hint,
            palette.dim_fg,
            DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
        );

        y += row_h;
        if index + 1 < bundled_count {
            let separator = RECT {
                left: inner_left,
                top: y,
                right: inner_right,
                bottom: y + 1,
            };
            fill_rect(hdc, &separator, palette.rule);
        }
    }
    y += scale(8, dpi);

    // Section 2: optional plugins with their install / update action.
    let mut section = RECT {
        left: inner_left,
        top: y,
        right: inner_right,
        bottom: y + caption_h,
    };
    draw_text(
        hdc,
        "按需安装",
        &mut section,
        fonts.option,
        palette.body_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let mut section_hint = RECT {
        left: inner_left,
        top: y,
        right: inner_right,
        bottom: y + caption_h,
    };
    draw_text(
        hdc,
        "从官方 Release 下载，校验后安装",
        &mut section_hint,
        fonts.hint,
        palette.dim_fg,
        DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    y += caption_h + scale(2, dpi);

    let optional_count = crate::plugin_updates::OFFICIAL_PLUGINS
        .iter()
        .filter(|plugin| !plugin.bundled)
        .count();
    let button_w = scale(88, dpi);
    let button_h = scale(30, dpi);
    for (index, plugin) in crate::plugin_updates::OFFICIAL_PLUGINS
        .iter()
        .filter(|plugin| !plugin.bundled)
        .enumerate()
    {
        let installed = plugin_ui.installed.get(plugin.id);
        let pending = plugin_ui.pending.get(plugin.id);
        let asset = plugin_ui.assets.iter().find(|asset| asset.id == plugin.id);
        let latest = asset.map(|asset| asset.version.as_str());
        let active = plugin_ui.active == Some(plugin.id);
        let (button_label, button_enabled, primary) = if active {
            ("处理中…", false, false)
        } else if pending.is_some() {
            ("等待重启", false, false)
        } else if let Some(asset) = asset {
            let label = match installed {
                None => "安装",
                Some(current) if crate::update::is_newer(&asset.version, current) => "更新",
                Some(_) => "重新安装",
            };
            (label, true, true)
        } else if plugin_ui.checking {
            ("检查中…", false, false)
        } else {
            ("不可用", false, false)
        };

        let meta_text = if active {
            "正在下载、校验并安装…".to_string()
        } else if let Some(version) = pending {
            format!("v{version} 已下载并通过校验，重启后生效")
        } else {
            match (installed, latest) {
                (Some(current), Some(latest)) if crate::update::is_newer(latest, current) => {
                    format!("已安装 v{current} · 可更新到 v{latest}")
                }
                (Some(current), Some(latest)) => {
                    format!("已安装 v{current} · 已是最新 v{latest}")
                }
                (Some(current), None) => format!("已安装 v{current} · 尚未检查最新版本"),
                (None, Some(latest)) => format!("未安装 · 最新 v{latest}"),
                (None, None) => "未安装 · 尚未检查更新".to_string(),
            }
        };

        let text_right = inner_right - button_w - scale(14, dpi);
        let text_w = (text_right - inner_left).max(scale(80, dpi));
        let formats_text = format!("支持 {}", plugin.formats);
        let formats_h =
            measure_wrapped_height(hdc, &formats_text, fonts.hint, text_w).max(hint_min_h);
        let (description_text, description_color) = match plugin_ui.notes.get(plugin.id) {
            Some(PluginNote::Ok(message)) => (message.as_str(), success_fg()),
            Some(PluginNote::Error(message)) => (message.as_str(), error_fg()),
            None => (plugin.description, palette.dim_fg),
        };
        let description_h =
            measure_wrapped_height(hdc, description_text, fonts.hint, text_w).max(hint_min_h);
        let row_h =
            row_pad_y + title_h + line_gap + formats_h + line_gap + description_h + row_pad_y;

        let button_top = y + ((row_h - button_h) / 2).max(0);
        let button = RECT {
            left: inner_right - button_w,
            top: button_top,
            right: inner_right,
            bottom: button_top + button_h,
        };

        let title_top = y + row_pad_y;
        let name_w = measure_text(hdc, plugin.name, fonts.section);
        let mut title = RECT {
            left: inner_left,
            top: title_top,
            right: (inner_left + name_w + scale(8, dpi)).min(text_right),
            bottom: title_top + title_h,
        };
        draw_text(
            hdc,
            plugin.name,
            &mut title,
            fonts.section,
            palette.title_fg,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        let meta_left = (inner_left + name_w + scale(10, dpi)).min(text_right);
        let mut meta = RECT {
            left: meta_left,
            top: title_top,
            right: text_right,
            bottom: title_top + title_h,
        };
        draw_text(
            hdc,
            &meta_text,
            &mut meta,
            fonts.hint,
            if active || pending.is_some() {
                palette.accent
            } else {
                palette.dim_fg
            },
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let formats_top = title_top + title_h + line_gap;
        let mut formats = RECT {
            left: inner_left,
            top: formats_top,
            right: text_right,
            bottom: formats_top + formats_h,
        };
        draw_text(
            hdc,
            &formats_text,
            &mut formats,
            fonts.hint,
            palette.body_fg,
            DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
        );

        let description_top = formats_top + formats_h + line_gap;
        let mut description = RECT {
            left: inner_left,
            top: description_top,
            right: text_right,
            bottom: description_top + description_h,
        };
        draw_text(
            hdc,
            description_text,
            &mut description,
            fonts.hint,
            description_color,
            DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
        );

        let hover = hovered == Some(Hit::PluginAction(plugin.id));
        let button_bg = if !button_enabled {
            group_bg()
        } else if primary {
            fill_accent()
        } else if hover {
            active_bg()
        } else {
            group_bg()
        };
        fill_round_rect(hdc, &button, scale(8, dpi), button_bg);
        if !primary || !button_enabled {
            stroke_round_rect(hdc, &button, scale(8, dpi), palette.rule);
        }
        let mut button_text = button;
        draw_text(
            hdc,
            button_label,
            &mut button_text,
            fonts.body,
            if !button_enabled {
                palette.dim_fg
            } else if primary {
                WHITE
            } else if hover {
                palette.accent
            } else {
                palette.body_fg
            },
            DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        if button_enabled {
            hits.push((Hit::PluginAction(plugin.id), button));
        }

        y += row_h;
        if index + 1 < optional_count {
            let separator = RECT {
                left: inner_left,
                top: y,
                right: inner_right,
                bottom: y + 1,
            };
            fill_rect(hdc, &separator, palette.rule);
        }
    }

    let (footer_text, footer_color) = if let Some(error) = &plugin_ui.check_error {
        (format!("检查更新失败：{error}"), error_fg())
    } else {
        (
            "内置插件随主程序更新；按需插件从官方 Release 下载，校验 SHA-256 与 ABI 后安装。"
                .to_string(),
            palette.dim_fg,
        )
    };
    let footer_h = measure_wrapped_height(hdc, &footer_text, fonts.hint, inner_w).max(hint_min_h);
    let footer_bottom = card.bottom - scale(8, dpi);
    let footer_top = footer_bottom - footer_h;
    let mut footer = RECT {
        left: inner_left,
        top: footer_top,
        right: inner_right,
        bottom: footer_bottom,
    };
    draw_text(
        hdc,
        &footer_text,
        &mut footer,
        fonts.hint,
        footer_color,
        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
    );
}

unsafe fn draw_help(
    hdc: HDC,
    fonts: &Fonts,
    dpi: u32,
    left: i32,
    top: i32,
    right: i32,
    palette: &theme::Palette,
) {
    let pad = scale(18, dpi);
    let card = RECT {
        left,
        top,
        right,
        bottom: top + scale(432, dpi),
    };
    fill_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.background);
    stroke_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.rule);

    let inner_left = left + pad;
    let inner_right = right - pad;
    let inner_w = inner_right - inner_left;

    // Quick-start banner.
    let banner = RECT {
        left: inner_left,
        top: top + pad,
        right: inner_right,
        bottom: top + pad + scale(64, dpi),
    };
    fill_round_rect(hdc, &banner, scale(10, dpi), active_bg());
    let bar = RECT {
        left: banner.left,
        top: banner.top + scale(10, dpi),
        right: banner.left + scale(3, dpi),
        bottom: banner.bottom - scale(10, dpi),
    };
    fill_round_rect(hdc, &bar, scale(2, dpi), fill_accent());
    let mut banner_title = RECT {
        left: banner.left + scale(18, dpi),
        top: banner.top + scale(8, dpi),
        right: banner.right - scale(14, dpi),
        bottom: banner.top + scale(30, dpi),
    };
    draw_text(
        hdc,
        "空格快速预览",
        &mut banner_title,
        fonts.section,
        palette.accent,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let mut banner_hint = RECT {
        left: banner.left + scale(18, dpi),
        top: banner.top + scale(32, dpi),
        right: banner.right - scale(14, dpi),
        bottom: banner.bottom - scale(8, dpi),
    };
    draw_text(
        hdc,
        "选中文件按空格打开；单选时焦点留在资源管理器，方向键移动自动跟随；多选时左右键切换",
        &mut banner_hint,
        fonts.hint,
        palette.body_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Three window states.
    let mut caption = RECT {
        left: inner_left,
        top: banner.bottom + scale(12, dpi),
        right: inner_right,
        bottom: banner.bottom + scale(32, dpi),
    };
    draw_text(
        hdc,
        "三种窗口状态",
        &mut caption,
        fonts.section,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let cards_top = banner.bottom + scale(36, dpi);
    let states: [(&str, &[&str]); 3] = [
        (
            "普通",
            &["按空格打开", "再按空格 / Esc，或", "点击其他窗口即关闭"],
        ),
        (
            "固定",
            &[
                "独立窗口，不再跟随选择",
                "按钮变为「最小化」",
                "再按空格可预览新文件",
                "按空格 / Esc 关闭",
            ],
        ),
        (
            "置顶",
            &[
                "独立窗口，自动同时固定",
                "始终显示在其他窗口前",
                "再按空格可预览新文件",
                "按空格 / Esc 关闭",
            ],
        ),
    ];
    let gap = scale(10, dpi);
    let card_w = (inner_w - gap * 2) / 3;
    let card_h = scale(134, dpi);
    for (index, (title, lines)) in states.iter().enumerate() {
        let state_left = inner_left + (card_w + gap) * index as i32;
        let rect = RECT {
            left: state_left,
            top: cards_top,
            right: state_left + card_w,
            bottom: cards_top + card_h,
        };
        fill_round_rect(hdc, &rect, scale(10, dpi), group_bg());
        stroke_round_rect(hdc, &rect, scale(10, dpi), palette.rule);
        let mut title_rect = RECT {
            left: rect.left + scale(12, dpi),
            top: rect.top + scale(10, dpi),
            right: rect.right - scale(10, dpi),
            bottom: rect.top + scale(34, dpi),
        };
        draw_text(
            hdc,
            title,
            &mut title_rect,
            fonts.section,
            palette.title_fg,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        for (line_index, line) in lines.iter().enumerate() {
            let line_top = rect.top + scale(42 + line_index as i32 * 19, dpi);
            let mut line_rect = RECT {
                left: rect.left + scale(12, dpi),
                top: line_top,
                right: rect.right - scale(8, dpi),
                bottom: line_top + scale(18, dpi),
            };
            draw_text(
                hdc,
                line,
                &mut line_rect,
                fonts.hint,
                palette.dim_fg,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }

    // Common shortcuts.
    let shortcut_caption_top = cards_top + card_h + scale(14, dpi);
    let mut shortcut_caption = RECT {
        left: inner_left,
        top: shortcut_caption_top,
        right: inner_right,
        bottom: shortcut_caption_top + scale(20, dpi),
    };
    draw_text(
        hdc,
        "常用快捷键",
        &mut shortcut_caption,
        fonts.section,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let shortcuts: [(&str, &str); 8] = [
        ("空格", "打开 / 关闭预览"),
        ("Esc", "关闭预览或查找栏"),
        ("Enter", "用默认程序打开"),
        ("F11", "切换全屏"),
        ("← / →", "移动选择 / 多选切换"),
        ("Ctrl+Shift+P", "固定当前预览"),
        ("Ctrl+F", "在文本 / PDF 中查找"),
        ("Ctrl+Shift+C", "复制当前文件路径"),
    ];
    let grid_top = shortcut_caption_top + scale(24, dpi);
    let grid_gap = scale(12, dpi);
    let col_w = (inner_w - grid_gap) / 2;
    let row_h = scale(26, dpi);
    let key_h = scale(21, dpi);
    let key_pad = scale(7, dpi);
    for (index, (key, description)) in shortcuts.iter().enumerate() {
        let col = index % 2;
        let row = index / 2;
        let x = inner_left + col as i32 * (col_w + grid_gap);
        let y = grid_top + row as i32 * row_h;
        let key_w = (measure_text(hdc, key, fonts.hint) + key_pad * 2).max(scale(36, dpi));
        let key_rect = RECT {
            left: x,
            top: y + (row_h - key_h) / 2,
            right: x + key_w,
            bottom: y + (row_h - key_h) / 2 + key_h,
        };
        fill_round_rect(hdc, &key_rect, scale(6, dpi), group_bg());
        stroke_round_rect(hdc, &key_rect, scale(6, dpi), palette.rule);
        let mut key_text = key_rect;
        draw_text(
            hdc,
            key,
            &mut key_text,
            fonts.hint,
            palette.title_fg,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        let mut desc_rect = RECT {
            left: key_rect.right + scale(8, dpi),
            top: y,
            right: x + col_w,
            bottom: y + row_h,
        };
        draw_text(
            hdc,
            description,
            &mut desc_rect,
            fonts.hint,
            palette.dim_fg,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_nav_icon(
    hdc: HDC,
    page: Page,
    x: i32,
    y: i32,
    size: i32,
    color: COLORREF,
    dpi: u32,
) {
    let stroke = scale(1, dpi).max(1) as f32;
    match page {
        Page::Preview => {
            let frame = RECT {
                left: x,
                top: y,
                right: x + size,
                bottom: y + size,
            };
            crate::paint::stroke_round_rect(hdc, &frame, scale(3, dpi), stroke, color);
            let line_w = scale(2, dpi).max(1) as f32;
            let inset = scale(4, dpi) as f32;
            let left = x as f32 + inset;
            let right = (x + size) as f32 - inset;
            let first_y = y as f32 + scale(6, dpi) as f32;
            crate::paint::stroke_line(hdc, left, first_y, right, first_y, line_w, color);
            let second_y = y as f32 + scale(10, dpi) as f32;
            crate::paint::stroke_line(
                hdc,
                left,
                second_y,
                right - scale(2, dpi) as f32,
                second_y,
                line_w,
                color,
            );
        }
        Page::General => {
            // Three sliders: a compact "general settings" glyph.
            let left = x as f32 + scale(1, dpi) as f32;
            let right = (x + size) as f32 - scale(1, dpi) as f32;
            for (slot, knob_t) in [0.64f32, 0.34, 0.56].into_iter().enumerate() {
                let center_y = y as f32 + scale(3 + slot as i32 * 5, dpi) as f32;
                crate::paint::stroke_line(hdc, left, center_y, right, center_y, stroke, color);
                let center_x = left + (right - left) * knob_t;
                let radius = scale(2, dpi).max(2) as f32;
                let knob = RECT {
                    left: (center_x - radius).round() as i32,
                    top: (center_y - radius).round() as i32,
                    right: (center_x + radius).round() as i32,
                    bottom: (center_y + radius).round() as i32,
                };
                crate::paint::fill_ellipse(hdc, &knob, color);
            }
        }
        Page::Plugins => {
            // Puzzle block: a rounded tile with one knob on top.
            let body = RECT {
                left: x + scale(1, dpi),
                top: y + scale(4, dpi),
                right: x + size - scale(1, dpi),
                bottom: y + size - scale(2, dpi),
            };
            crate::paint::stroke_round_rect(hdc, &body, scale(3, dpi), stroke, color);
            let knob = RECT {
                left: x + size / 2 - scale(2, dpi),
                top: y + scale(1, dpi),
                right: x + size / 2 + scale(2, dpi),
                bottom: y + scale(7, dpi),
            };
            crate::paint::fill_ellipse(hdc, &knob, color);
            let notch = RECT {
                left: x + size - scale(4, dpi),
                top: y + size / 2 - scale(2, dpi),
                right: x + size - scale(1, dpi),
                bottom: y + size / 2 + scale(2, dpi),
            };
            crate::paint::fill_ellipse(hdc, &notch, color);
        }
        Page::Help => {
            // Open manual: two page outlines with a center spine.
            let top = y + scale(2, dpi);
            let bottom = y + size - scale(2, dpi);
            let mid = x + size / 2;
            let left_page = RECT {
                left: x + scale(1, dpi),
                top,
                right: mid - scale(1, dpi),
                bottom,
            };
            let right_page = RECT {
                left: mid + scale(1, dpi),
                top,
                right: x + size - scale(1, dpi),
                bottom,
            };
            crate::paint::stroke_round_rect(hdc, &left_page, scale(2, dpi), stroke, color);
            crate::paint::stroke_round_rect(hdc, &right_page, scale(2, dpi), stroke, color);
            let line_w = scale(1, dpi).max(1) as f32;
            for offset in [scale(5, dpi), scale(9, dpi)] {
                let line_y = y as f32 + offset as f32;
                crate::paint::stroke_line(
                    hdc,
                    left_page.left as f32 + scale(3, dpi) as f32,
                    line_y,
                    left_page.right as f32 - scale(3, dpi) as f32,
                    line_y,
                    line_w,
                    color,
                );
                crate::paint::stroke_line(
                    hdc,
                    right_page.left as f32 + scale(3, dpi) as f32,
                    line_y,
                    right_page.right as f32 - scale(3, dpi) as f32,
                    line_y,
                    line_w,
                    color,
                );
            }
        }
        Page::About => {
            let circle = RECT {
                left: x,
                top: y,
                right: x + size,
                bottom: y + size,
            };
            crate::paint::stroke_ellipse(hdc, &circle, stroke, color);
            let dot = scale(2, dpi).max(1);
            let center_x = x + size / 2;
            let dot_rect = RECT {
                left: center_x - dot / 2,
                top: y + scale(3, dpi),
                right: center_x - dot / 2 + dot,
                bottom: y + scale(3, dpi) + dot,
            };
            crate::paint::fill_ellipse(hdc, &dot_rect, color);
            let line_w = scale(2, dpi).max(1) as f32;
            let axis = x as f32 + size as f32 / 2.0;
            crate::paint::stroke_line(
                hdc,
                axis,
                y as f32 + scale(7, dpi) as f32,
                axis,
                (y + size) as f32 - scale(3, dpi) as f32,
                line_w,
                color,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_about(
    hdc: HDC,
    fonts: &Fonts,
    dpi: u32,
    left: i32,
    top: i32,
    right: i32,
    palette: &theme::Palette,
    hovered: Option<Hit>,
    keyboard: bool,
    focus_row: usize,
    update_ui: &UpdateUi,
    diagnostic_note: Option<&'static str>,
    hits: &mut Vec<(Hit, RECT)>,
) {
    let info_rows = 3;
    let info_h = scale(64, dpi);
    let header_h = scale(104, dpi);
    let action_h = scale(64, dpi);
    let bottom = top + header_h + info_h * info_rows + action_h * 2 + scale(6, dpi);
    let card = RECT {
        left,
        top,
        right,
        bottom,
    };
    fill_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.background);
    stroke_round_rect(hdc, &card, scale(CARD_RADIUS, dpi), palette.rule);

    // Hero block: app mark, name, version pill, tagline.
    let mark_size = scale(48, dpi);
    let mark = RECT {
        left: left + scale(26, dpi),
        top: top + scale(24, dpi),
        right: left + scale(26, dpi) + mark_size,
        bottom: top + scale(24, dpi) + mark_size,
    };
    draw_app_mark(hdc, &mark, dpi, fonts);

    let name_left = mark.right + scale(16, dpi);
    let mut name_rect = RECT {
        left: name_left,
        top: top + scale(22, dpi),
        right: right - scale(24, dpi),
        bottom: top + scale(50, dpi),
    };
    draw_text(
        hdc,
        "peekrs",
        &mut name_rect,
        fonts.page_title,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let name_w = measure_text(hdc, "peekrs", fonts.page_title);
    let version_text = format!("v{}", env!("CARGO_PKG_VERSION"));
    let pill_w = measure_text(hdc, &version_text, fonts.option) + scale(22, dpi);
    let pill = RECT {
        left: name_left + name_w + scale(10, dpi),
        top: top + scale(27, dpi),
        right: name_left + name_w + scale(10, dpi) + pill_w,
        bottom: top + scale(27, dpi) + scale(24, dpi),
    };
    fill_round_rect(hdc, &pill, scale(8, dpi), active_bg());
    let mut pill_text = pill;
    draw_text(
        hdc,
        &version_text,
        &mut pill_text,
        fonts.option,
        palette.accent,
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let mut tagline = RECT {
        left: name_left,
        top: top + scale(52, dpi),
        right: right - scale(24, dpi),
        bottom: top + scale(74, dpi),
    };
    draw_text(
        hdc,
        "轻量、快速的 Windows 文件快速预览工具",
        &mut tagline,
        fonts.hint,
        palette.dim_fg,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );

    let separator = RECT {
        left: left + scale(24, dpi),
        top: top + header_h,
        right: right - scale(24, dpi),
        bottom: top + header_h + 1,
    };
    fill_rect(hdc, &separator, palette.rule);

    let items = [
        ("版本", "当前程序版本", version_text.as_str()),
        ("开源许可", "可自由使用、修改与分发", "MIT License"),
        (
            "项目仓库",
            "问题反馈与更新发布",
            "github.com/Jonah-77/peekrs",
        ),
    ];
    let mut y = top + header_h + scale(6, dpi);
    for (index, (label, hint, value)) in items.iter().enumerate() {
        let row_left = left + scale(26, dpi);
        let row_right = right - scale(26, dpi);
        let mut label_rect = RECT {
            left: row_left,
            top: y + scale(12, dpi),
            right: row_right,
            bottom: y + scale(34, dpi),
        };
        draw_text(
            hdc,
            label,
            &mut label_rect,
            fonts.section,
            palette.title_fg,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        let mut hint_rect = RECT {
            left: row_left,
            top: y + scale(36, dpi),
            right: row_right,
            bottom: y + scale(56, dpi),
        };
        draw_text(
            hdc,
            hint,
            &mut hint_rect,
            fonts.hint,
            palette.dim_fg,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let is_repo = *label == "项目仓库";
        let link_hovered = is_repo && hovered == Some(Hit::RepoLink);
        let value_w = measure_text(hdc, value, fonts.option);
        let mut value_rect = RECT {
            left: (row_right - value_w - scale(8, dpi)).max(row_left),
            top: y,
            right: row_right,
            bottom: y + info_h,
        };
        let flags = DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
        draw_text(
            hdc,
            value,
            &mut value_rect,
            if is_repo { fonts.body } else { fonts.option },
            if is_repo {
                if link_hovered {
                    fill_accent()
                } else {
                    palette.accent
                }
            } else {
                palette.title_fg
            },
            flags,
        );
        if is_repo {
            if link_hovered {
                let text_w = measure_text(hdc, value, fonts.body);
                let underline_y = y + info_h / 2 + scale(11, dpi);
                let underline = RECT {
                    left: (value_rect.right - text_w - scale(2, dpi)).max(value_rect.left),
                    top: underline_y,
                    right: value_rect.right - scale(2, dpi),
                    bottom: underline_y + scale(1, dpi).max(1),
                };
                fill_rect(hdc, &underline, fill_accent());
            }
            hits.push((Hit::RepoLink, value_rect));
        }

        if index + 1 < items.len() {
            let line = RECT {
                left: left + scale(24, dpi),
                top: y + info_h,
                right: right - scale(24, dpi),
                bottom: y + info_h + 1,
            };
            fill_rect(hdc, &line, palette.rule);
        }
        y += info_h;
    }

    // Update check: a primary button inside the About card so the tray menu
    // only has to carry "settings" and "quit".
    let line = RECT {
        left: left + scale(24, dpi),
        top: y,
        right: right - scale(24, dpi),
        bottom: y + 1,
    };
    fill_rect(hdc, &line, palette.rule);

    let row_left = left + scale(26, dpi);
    let row_right = right - scale(26, dpi);
    let mut label_rect = RECT {
        left: row_left,
        top: y + scale(10, dpi),
        right: row_right - scale(130, dpi),
        bottom: y + scale(32, dpi),
    };
    draw_text(
        hdc,
        "检查更新",
        &mut label_rect,
        fonts.section,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let action_enabled = update_ui.enabled();
    let mut hint_rect = RECT {
        left: row_left,
        top: y + scale(34, dpi),
        right: row_right - scale(130, dpi),
        bottom: y + scale(54, dpi),
    };
    draw_text(
        hdc,
        &update_ui.hint(),
        &mut hint_rect,
        fonts.hint,
        update_ui.hint_color(palette),
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let button_label = update_ui.button_label();
    let button_w = measure_text(hdc, button_label, fonts.option) + scale(34, dpi);
    let button_h = scale(30, dpi);
    let button_top = y + (action_h - button_h) / 2;
    let button = RECT {
        left: row_right - button_w,
        top: button_top,
        right: row_right,
        bottom: button_top + button_h,
    };
    let hover = action_enabled && hovered == Some(Hit::CheckUpdate);
    fill_round_rect(
        hdc,
        &button,
        scale(9, dpi),
        if !action_enabled {
            group_bg()
        } else if hover {
            rgb(59, 130, 246)
        } else {
            fill_accent()
        },
    );
    let mut button_text = button;
    draw_text(
        hdc,
        button_label,
        &mut button_text,
        fonts.option,
        if action_enabled {
            WHITE
        } else {
            palette.dim_fg
        },
        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    if keyboard && focus_row == 0 && action_enabled {
        let ring = RECT {
            left: button.left - scale(2, dpi),
            top: button.top - scale(2, dpi),
            right: button.right + scale(2, dpi),
            bottom: button.bottom + scale(2, dpi),
        };
        stroke_round_rect(hdc, &ring, scale(11, dpi), palette.accent);
    }
    if action_enabled {
        hits.push((Hit::CheckUpdate, button));
    }

    // Diagnostics row: log folder and copyable version details for bug reports.
    y += action_h;
    let line = RECT {
        left: left + scale(24, dpi),
        top: y,
        right: right - scale(24, dpi),
        bottom: y + 1,
    };
    fill_rect(hdc, &line, palette.rule);

    let diagnostics = [
        ("打开日志目录", Hit::OpenLogs),
        ("复制版本信息", Hit::CopyVersion),
    ];
    let diag_h = scale(30, dpi);
    let diag_gap = scale(8, dpi);
    let diag_widths: Vec<i32> = diagnostics
        .iter()
        .map(|(label, _)| measure_text(hdc, label, fonts.body) + scale(24, dpi))
        .collect();
    let diag_total = diag_widths.iter().sum::<i32>() + diag_gap;
    let diag_left = row_right - diag_total;
    let diag_top = y + (action_h - diag_h) / 2;
    let mut diag_x = diag_left;
    for ((label, hit), width) in diagnostics.iter().zip(diag_widths.iter()) {
        let rect = RECT {
            left: diag_x,
            top: diag_top,
            right: diag_x + width,
            bottom: diag_top + diag_h,
        };
        let hover = hovered == Some(*hit);
        fill_round_rect(
            hdc,
            &rect,
            scale(9, dpi),
            if hover { active_bg() } else { group_bg() },
        );
        stroke_round_rect(hdc, &rect, scale(9, dpi), palette.rule);
        let mut text = rect;
        draw_text(
            hdc,
            label,
            &mut text,
            fonts.body,
            palette.body_fg,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        hits.push((*hit, rect));
        diag_x += width + diag_gap;
    }

    let text_right = (diag_left - scale(14, dpi)).max(row_left + scale(80, dpi));
    let mut label_rect = RECT {
        left: row_left,
        top: y + scale(10, dpi),
        right: text_right,
        bottom: y + scale(32, dpi),
    };
    draw_text(
        hdc,
        "诊断信息",
        &mut label_rect,
        fonts.section,
        palette.title_fg,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let mut hint_rect = RECT {
        left: row_left,
        top: y + scale(34, dpi),
        right: text_right,
        bottom: y + scale(54, dpi),
    };
    let (hint_text, hint_color) = match diagnostic_note {
        Some(note) => (note, success_fg()),
        None => ("打开日志目录，或复制版本信息用于问题反馈", palette.dim_fg),
    };
    draw_text(
        hdc,
        hint_text,
        &mut hint_rect,
        fonts.hint,
        hint_color,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_labels_match_the_offered_values() {
        assert_eq!(ZOOM_LABELS.len(), config::ZOOM_CHOICES.len());
        assert!(config::ZOOM_CHOICES.contains(&config::DEFAULT_MAX_ZOOM));
    }

    #[test]
    fn every_row_has_at_least_two_options() {
        for page in [Page::Preview, Page::General] {
            for row in rows(page) {
                assert!(row.options.len() >= 2, "{} has too few options", row.label);
            }
        }
    }

    #[test]
    fn every_setting_choice_appears_once() {
        let all: Vec<Choice> = [Page::Preview, Page::General]
            .into_iter()
            .flat_map(rows)
            .flat_map(|row| row.options)
            .map(|(_, choice)| choice)
            .collect();
        for theme in [Theme::System, Theme::Dark, Theme::Light] {
            assert_eq!(
                all.iter()
                    .filter(|item| **item == Choice::Theme(theme))
                    .count(),
                1
            );
        }
        for key in TriggerKey::ALL {
            assert_eq!(
                all.iter()
                    .filter(|item| **item == Choice::Trigger(key))
                    .count(),
                1
            );
        }
        assert_eq!(
            all.iter()
                .filter(|item| matches!(item, Choice::Arrow(_)))
                .count(),
            2
        );
        for zoom in config::ZOOM_CHOICES {
            assert_eq!(
                all.iter()
                    .filter(|item| **item == Choice::Zoom(zoom))
                    .count(),
                1
            );
        }
        for enabled in [true, false] {
            assert_eq!(
                all.iter()
                    .filter(|item| **item == Choice::Autostart(enabled))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn pages_are_listed_in_order() {
        assert_eq!(Page::ALL.len(), 5);
        assert_eq!(Page::ALL[0], Page::Preview);
        assert_eq!(Page::ALL[1], Page::General);
        assert_eq!(Page::ALL[2], Page::Plugins);
        assert_eq!(Page::ALL[3], Page::Help);
        assert_eq!(Page::ALL[4], Page::About);
        assert!(rows(Page::Plugins).is_empty());
        assert!(rows(Page::Help).is_empty());
    }

    #[test]
    fn settings_window_fits_common_screens_and_dpi() {
        let cases = [
            (96, (0, 0, 1024, 728)),
            (120, (0, 0, 1366, 728)),
            (144, (0, 0, 1366, 728)),
            (144, (0, 0, 1920, 1032)),
            (192, (0, 0, 2560, 1400)),
            (192, (0, 0, 3840, 2120)),
            (288, (0, 0, 3840, 2120)),
            (96, (0, 0, 800, 560)),
        ];
        for (actual_dpi, work) in cases {
            let layout = settings_layout(actual_dpi, work);
            assert!(
                layout.width <= work.2,
                "{actual_dpi} DPI {work:?} too wide: {}x{}",
                layout.width,
                layout.height
            );
            assert!(
                layout.height <= work.3,
                "{actual_dpi} DPI {work:?} too tall: {}x{}",
                layout.width,
                layout.height
            );
            assert!(layout.x >= work.0);
            assert!(layout.y >= work.1);
            assert!(layout.x + layout.width <= work.0 + work.2);
            assert!(layout.y + layout.height <= work.1 + work.3);
            assert!(layout.dpi >= MIN_UI_DPI);
            assert!(layout.dpi <= actual_dpi.max(96));
        }
    }
}
