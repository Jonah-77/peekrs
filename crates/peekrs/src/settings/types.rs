use super::*;

pub(crate) const WIDTH: i32 = 860;
pub(crate) const HEIGHT: i32 = 570;
pub(crate) const SIDEBAR_W: i32 = 188;
pub(crate) const PANE_PAD: i32 = 26;
pub(crate) const CARD_TOP: i32 = 86;
pub(crate) const ROW_H: i32 = 88;
pub(crate) const CARD_RADIUS: i32 = 12;

// `WM_MOUSELEAVE` lives in WinUser.h's controls section; the windows crate
// exposes it under Win32_UI_Controls, which this binary does not otherwise
// pull in.
pub(crate) const WM_MOUSELEAVE: u32 = 0x02A3;
pub(crate) const WM_CAPTURECHANGED: u32 = 0x0215;
pub(crate) const WM_APP_CHECK_DONE: u32 = 0x8001;
pub(crate) const WM_APP_DOWNLOAD_DONE: u32 = 0x8002;
pub(crate) const WM_APP_PLUGIN_CHECK_DONE: u32 = 0x8003;
pub(crate) const WM_APP_PLUGIN_ACTION_DONE: u32 = 0x8004;
pub(crate) const UPDATE_TIMER_ID: usize = 11;

pub(crate) const REPO_URL: &str = "https://github.com/Jonah-77/peekrs";

/// Labels for `config::ZOOM_CHOICES`, same order.
pub(crate) const ZOOM_LABELS: [&str; 4] = ["200%", "400%", "800%", "1600%"];

pub(crate) const fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    COLORREF(((blue as u32) << 16) | ((green as u32) << 8) | red as u32)
}

pub(crate) const WHITE: COLORREF = rgb(255, 255, 255);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Page {
    Preview,
    General,
    Plugins,
    Help,
    About,
}

impl Page {
    pub(crate) const ALL: [Page; 5] = [
        Page::Preview,
        Page::General,
        Page::Plugins,
        Page::Help,
        Page::About,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Page::Preview => "预览",
            Page::General => "常规",
            Page::Plugins => "插件",
            Page::Help => "使用说明",
            Page::About => "关于",
        }
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            Page::Preview => "预览",
            Page::General => "常规",
            Page::Plugins => "插件",
            Page::Help => "使用说明",
            Page::About => "关于",
        }
    }

    pub(crate) fn subtitle(self) -> &'static str {
        match self {
            Page::Preview => "预览键、窗口行为与浏览习惯",
            Page::General => "外观显示、开机启动与后台预热",
            Page::Plugins => "内置与可选插件的安装、更新与卸载",
            Page::Help => "快速上手、三种窗口状态与常用快捷键",
            Page::About => "版本信息、更新检查与开源许可",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Choice {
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
pub(crate) enum Hit {
    Nav(Page),
    Option(Choice),
    CheckUpdate,
    CheckPlugins,
    PluginAction(usize),
    PluginUninstall(usize),
    PluginScrollbar,
    PluginScrollTrack,
    RepoLink,
    ResetDefaults,
    OpenLogs,
    CopyVersion,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UpdateUi {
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
    pub(crate) fn button_label(&self) -> &'static str {
        match self {
            UpdateUi::Checking => "检查中…",
            UpdateUi::Newer { .. } => "下载更新",
            UpdateUi::CheckFailed(_) => "重试",
            UpdateUi::Downloading { .. } => "下载中…",
            UpdateUi::DownloadFailed { .. } => "重试下载",
            UpdateUi::Idle | UpdateUi::UpToDate { .. } | UpdateUi::Downloaded { .. } => "检查更新",
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        !matches!(self, UpdateUi::Checking | UpdateUi::Downloading { .. })
    }

    pub(crate) fn hint(&self) -> String {
        match self {
            UpdateUi::Idle => "从 GitHub 检查最新版本，有更新时可下载便携版到桌面".to_string(),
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
                        "正在下载 {latest} 便携版到桌面… {percent}%（{} / {}）",
                        human_size(received),
                        human_size(total)
                    )
                } else if received > 0 {
                    format!(
                        "正在下载 {latest} 便携版到桌面… 已下载 {}",
                        human_size(received)
                    )
                } else {
                    format!("正在下载 {latest} 便携版到桌面…")
                }
            }
            UpdateUi::Downloaded { file, .. } => format!("已下载到桌面：{file}"),
            UpdateUi::DownloadFailed { message, .. } => format!("下载失败：{message}"),
        }
    }

    pub(crate) fn hint_color(&self, palette: &theme::Palette) -> COLORREF {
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

pub(crate) fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub(crate) fn success_fg() -> COLORREF {
    if theme::is_dark() {
        rgb(74, 222, 128)
    } else {
        rgb(22, 163, 74)
    }
}

pub(crate) fn error_fg() -> COLORREF {
    if theme::is_dark() {
        rgb(248, 113, 113)
    } else {
        rgb(220, 38, 38)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum PluginNote {
    Ok(String),
    Error(String),
}

#[derive(Clone, Debug)]
pub(crate) struct PluginUi {
    pub(crate) checked: bool,
    pub(crate) checking: bool,
    pub(crate) latest_version: Option<String>,
    pub(crate) plugins: Vec<crate::plugin_updates::PluginInfo>,
    pub(crate) assets: Vec<crate::plugin_updates::PluginAsset>,
    pub(crate) check_error: Option<String>,
    pub(crate) installed: HashMap<String, String>,
    pub(crate) pending: HashMap<String, String>,
    pub(crate) removing: HashSet<String>,
    pub(crate) active: Option<String>,
    pub(crate) notes: HashMap<String, PluginNote>,
}

impl PluginUi {
    pub(crate) fn load() -> Self {
        let mut ui = Self {
            checked: false,
            checking: false,
            latest_version: None,
            plugins: crate::plugin_updates::fallback_plugins(),
            assets: Vec::new(),
            check_error: None,
            installed: HashMap::new(),
            pending: HashMap::new(),
            removing: HashSet::new(),
            active: None,
            notes: HashMap::new(),
        };
        ui.refresh_disk();
        ui
    }

    pub(crate) fn refresh_disk(&mut self) {
        self.installed = crate::plugin_updates::installed_versions();
        self.pending = crate::plugin_updates::pending_versions();
        self.removing = crate::plugin_updates::pending_removals();
    }
}

pub(crate) struct PluginCheckOutcome {
    pub(crate) result: Result<crate::plugin_updates::OfficialRelease, String>,
}

pub(crate) struct PluginActionOutcome {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) formats: String,
    pub(crate) result: Result<crate::plugin_updates::InstallResult, String>,
}

#[derive(Clone, Copy)]
pub(crate) struct PluginScrollMetrics {
    pub(crate) scroll: i32,
    pub(crate) max_scroll: i32,
    pub(crate) viewport: RECT,
    pub(crate) track: RECT,
    pub(crate) thumb: RECT,
}

pub(crate) struct Row {
    pub(crate) label: &'static str,
    pub(crate) hint: &'static str,
    pub(crate) options: Vec<(&'static str, Choice)>,
}

#[derive(Clone, Copy)]
pub(crate) struct Fonts {
    pub(crate) brand: HFONT,
    pub(crate) brand_mark: HFONT,
    pub(crate) page_title: HFONT,
    pub(crate) section: HFONT,
    pub(crate) hint: HFONT,
    pub(crate) body: HFONT,
    pub(crate) option: HFONT,
}

pub(crate) struct SettingsState {
    pub(crate) hwnd: HWND,
    pub(crate) dpi: u32,
    pub(crate) page: Page,
    pub(crate) focus_row: usize,
    pub(crate) hovered: Option<Hit>,
    pub(crate) keyboard: bool,
    pub(crate) fonts: Fonts,
    pub(crate) hits: Vec<(Hit, RECT)>,
    pub(crate) update_ui: UpdateUi,
    pub(crate) plugin_ui: PluginUi,
    pub(crate) plugin_scroll: i32,
    pub(crate) plugin_scroll_max: i32,
    pub(crate) plugin_viewport: RECT,
    pub(crate) plugin_scrollbar: RECT,
    pub(crate) plugin_scrollbar_thumb: RECT,
    pub(crate) plugin_scroll_drag: Option<(i32, i32)>,
    pub(crate) diagnostic_note: Option<&'static str>,
}

thread_local! {
    pub(crate) static STATE: RefCell<Option<SettingsState>> = const { RefCell::new(None) };
}

pub(crate) fn with_state<R>(f: impl FnOnce(&SettingsState) -> R) -> Option<R> {
    STATE.with(|slot| {
        slot.try_borrow()
            .ok()
            .and_then(|state| state.as_ref().map(f))
    })
}

pub(crate) fn with_state_mut<R>(f: impl FnOnce(&mut SettingsState) -> R) -> Option<R> {
    STATE.with(|slot| {
        slot.try_borrow_mut()
            .ok()
            .and_then(|mut state| state.as_mut().map(f))
    })
}

pub(crate) fn scale(pixels: i32, dpi: u32) -> i32 {
    ((pixels as u32 * dpi) / 96) as i32
}

pub(crate) const MARGIN: i32 = 16;
pub(crate) const MIN_UI_DPI: u32 = 60;

pub(crate) struct SettingsLayout {
    pub(crate) dpi: u32,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: i32,
    pub(crate) height: i32,
}

pub(crate) fn fit_ui_dpi(actual_dpi: u32, max_client_w: i32, max_client_h: i32) -> u32 {
    let desired = actual_dpi.max(96);
    let fit_w = ((max_client_w.max(1) as u64 * 96) / WIDTH as u64) as u32;
    let fit_h = ((max_client_h.max(1) as u64 * 96) / HEIGHT as u64) as u32;
    desired.min(fit_w).min(fit_h).max(MIN_UI_DPI)
}

pub(crate) fn settings_layout(actual_dpi: u32, work: (i32, i32, i32, i32)) -> SettingsLayout {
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

pub(crate) fn work_area_of(
    monitor: windows::Win32::Graphics::Gdi::HMONITOR,
) -> (i32, i32, i32, i32) {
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

pub(crate) fn work_area_for_point(point: POINT) -> (i32, i32, i32, i32) {
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    work_area_of(monitor)
}

pub(crate) fn cursor_dpi_and_work() -> (u32, (i32, i32, i32, i32)) {
    let mut cursor = POINT::default();
    let _ = unsafe { GetCursorPos(&mut cursor) };
    let monitor = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
    let mut dpi_x = 96u32;
    let mut dpi_y = 96u32;
    let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    (dpi_x.max(96), work_area_of(monitor))
}

pub(crate) fn active_bg() -> COLORREF {
    if theme::is_dark() {
        rgb(31, 52, 84)
    } else {
        rgb(232, 241, 255)
    }
}

pub(crate) fn hover_bg() -> COLORREF {
    if theme::is_dark() {
        rgb(43, 48, 56)
    } else {
        rgb(240, 243, 247)
    }
}

pub(crate) fn danger_bg() -> COLORREF {
    if theme::is_dark() {
        rgb(64, 36, 38)
    } else {
        rgb(254, 236, 236)
    }
}

pub(crate) fn group_bg() -> COLORREF {
    if theme::is_dark() {
        rgb(35, 39, 46)
    } else {
        rgb(243, 245, 248)
    }
}

pub(crate) fn option_hover_bg() -> COLORREF {
    if theme::is_dark() {
        rgb(53, 59, 69)
    } else {
        rgb(231, 236, 243)
    }
}

/// Saturated blue used for filled controls in both themes; the palette accent
/// is a little too light for white text on a dark background.
pub(crate) fn fill_accent() -> COLORREF {
    rgb(47, 111, 237)
}
