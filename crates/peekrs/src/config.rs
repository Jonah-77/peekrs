//! Settings that outlive the process: `%LOCALAPPDATA%\peekrs\config.json`.
//!
//! Hand-rolled JSON because the file holds a handful of flat values and
//! pulling a serde stack into a small shell utility to read them would be
//! silly. Unknown keys are ignored, malformed values fall back to defaults, and
//! the write is atomic so a crash mid-save cannot leave an unreadable file
//! behind.
//!
//! The hook reads the trigger key and the paging switch on every key press, so
//! those live in atomics as well: the message loop stays the only writer, but
//! the reader is on the keyboard hook's hot path.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};
use std::sync::Mutex;

use crate::theme::{self, Theme};

/// How much Office preview work is prewarmed at startup.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum OfficePrewarmMode {
    /// Don't start any Office preview server until a file is previewed.
    Off,
    /// Only warm the Office type most recently previewed (one process).
    #[default]
    Last,
    /// Warm Word, Excel and PowerPoint (three processes, ~500–700MB).
    All,
}

impl OfficePrewarmMode {
    pub fn parse(text: &str) -> Option<OfficePrewarmMode> {
        match text.trim().to_ascii_lowercase().as_str() {
            "off" | "false" | "0" => Some(OfficePrewarmMode::Off),
            "last" | "true" | "1" => Some(OfficePrewarmMode::Last),
            "all" => Some(OfficePrewarmMode::All),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            OfficePrewarmMode::Off => "off",
            OfficePrewarmMode::Last => "last",
            OfficePrewarmMode::All => "all",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            OfficePrewarmMode::Off => "关",
            OfficePrewarmMode::Last => "上次使用",
            OfficePrewarmMode::All => "全部",
        }
    }

    pub const ALL: [OfficePrewarmMode; 3] = [
        OfficePrewarmMode::Off,
        OfficePrewarmMode::Last,
        OfficePrewarmMode::All,
    ];
}

/// Which key opens the preview (and closes it again while it is up).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TriggerKey {
    #[default]
    Space,
    Tab,
    Backtick,
}

impl TriggerKey {
    pub fn parse(text: &str) -> Option<TriggerKey> {
        match text.trim().to_ascii_lowercase().as_str() {
            "space" => Some(TriggerKey::Space),
            "tab" => Some(TriggerKey::Tab),
            "backtick" => Some(TriggerKey::Backtick),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TriggerKey::Space => "space",
            TriggerKey::Tab => "tab",
            TriggerKey::Backtick => "backtick",
        }
    }

    /// How the key is named in menus and the settings window.
    pub fn label(self) -> &'static str {
        match self {
            TriggerKey::Space => "空格",
            TriggerKey::Tab => "Tab",
            TriggerKey::Backtick => "`（反引号）",
        }
    }

    /// One-word name for the tray tooltip.
    pub fn short(self) -> &'static str {
        match self {
            TriggerKey::Space => "空格",
            TriggerKey::Tab => "Tab",
            TriggerKey::Backtick => "`",
        }
    }

    /// Win32 virtual-key code. Kept as plain numbers so this module does not
    /// depend on the input crate for three constants.
    pub fn vk(self) -> u16 {
        match self {
            TriggerKey::Space => 0x20,
            TriggerKey::Tab => 0x09,
            TriggerKey::Backtick => 0xC0,
        }
    }

    pub const ALL: [TriggerKey; 3] = [TriggerKey::Space, TriggerKey::Tab, TriggerKey::Backtick];
}

/// How a newly opened preview sizes itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum WindowMode {
    /// Fit the content up to 86% of the work area, centered (original behavior).
    #[default]
    Adaptive,
    /// Take the adaptive size and scale it proportionally until one side
    /// touches the work-area edge.
    Edge,
    /// Open covering the whole work area, like a title-bar double-click.
    Maximized,
}

impl WindowMode {
    pub fn parse(text: &str) -> Option<WindowMode> {
        match text.trim().to_ascii_lowercase().as_str() {
            "adaptive" | "fit" => Some(WindowMode::Adaptive),
            "edge" => Some(WindowMode::Edge),
            "maximized" | "max" | "maximise" | "maximize" => Some(WindowMode::Maximized),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            WindowMode::Adaptive => "adaptive",
            WindowMode::Edge => "edge",
            WindowMode::Maximized => "maximized",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            WindowMode::Adaptive => "自适应",
            WindowMode::Edge => "贴边模式",
            WindowMode::Maximized => "最大化",
        }
    }

    pub const ALL: [WindowMode; 3] = [
        WindowMode::Adaptive,
        WindowMode::Edge,
        WindowMode::Maximized,
    ];
}

/// Zoom steps the settings window offers for the upper bound of the picture zoom.
pub const ZOOM_CHOICES: [u32; 4] = [200, 400, 800, 1600];
pub const DEFAULT_MAX_ZOOM: u32 = 800;
pub const MIN_MAX_ZOOM: u32 = 100;
pub const MAX_MAX_ZOOM: u32 = 1600;

/// The settings in force. The message loop is the only writer, so a plain mutex
/// is enough; the tray menu, the settings window and the config file all go
/// through it.
static CURRENT: Mutex<Config> = Mutex::new(Config {
    theme: Theme::System,
    trigger: TriggerKey::Space,
    arrow_nav: true,
    max_zoom: DEFAULT_MAX_ZOOM,
    keep_open: false,
    office_prewarm: OfficePrewarmMode::Last,
    last_office_kind: String::new(),
    window_mode: WindowMode::Adaptive,
});

/// Mirror of the fields the keyboard hook and the zoom code read without
/// touching the mutex.
static TRIGGER_VK: AtomicU16 = AtomicU16::new(0x20);
static ARROW_NAV: AtomicBool = AtomicBool::new(true);
static MAX_ZOOM: AtomicU32 = AtomicU32::new(DEFAULT_MAX_ZOOM);
static KEEP_OPEN: AtomicBool = AtomicBool::new(false);
static OFFICE_PREWARM: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(OfficePrewarmMode::Last as u8);
static WINDOW_MODE: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(WindowMode::Adaptive as u8);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub theme: Theme,
    pub trigger: TriggerKey,
    /// Whether ← / → walk the directory (or the multi-selection) while previewing.
    pub arrow_nav: bool,
    /// Upper bound of the wheel zoom, in percent.
    pub max_zoom: u32,
    /// Keep the preview open when another window takes focus.
    pub keep_open: bool,
    /// How much Office preview work is warmed at startup.
    pub office_prewarm: OfficePrewarmMode,
    /// Last Office preview kind ("excel" / "word" / "powerpoint").
    pub last_office_kind: String,
    /// How a newly opened preview window is sized.
    pub window_mode: WindowMode,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            theme: Theme::System,
            trigger: TriggerKey::Space,
            arrow_nav: true,
            max_zoom: DEFAULT_MAX_ZOOM,
            keep_open: false,
            office_prewarm: OfficePrewarmMode::Last,
            last_office_kind: String::new(),
            window_mode: WindowMode::Adaptive,
        }
    }
}

impl Config {
    fn publish(&self) {
        TRIGGER_VK.store(self.trigger.vk(), Ordering::Relaxed);
        ARROW_NAV.store(self.arrow_nav, Ordering::Relaxed);
        MAX_ZOOM.store(self.max_zoom, Ordering::Relaxed);
        KEEP_OPEN.store(self.keep_open, Ordering::Relaxed);
        OFFICE_PREWARM.store(self.office_prewarm as u8, Ordering::Relaxed);
        WINDOW_MODE.store(self.window_mode as u8, Ordering::Relaxed);
    }
}

/// Reads the file, makes its theme current, and remembers it.
pub fn init() -> Config {
    let config = Config::load();
    theme::apply(config.theme);
    config.publish();
    if let Ok(mut slot) = CURRENT.lock() {
        *slot = config.clone();
    }
    config
}

pub fn current() -> Config {
    CURRENT.lock().map(|slot| slot.clone()).unwrap_or_default()
}

/// Virtual-key code of the preview key, for the low level hook.
pub fn trigger_vk() -> u16 {
    TRIGGER_VK.load(Ordering::Relaxed)
}

/// Whether the arrow keys page through neighbouring files while previewing.
pub fn arrow_nav() -> bool {
    ARROW_NAV.load(Ordering::Relaxed)
}

/// Upper bound of the picture zoom, in percent.
pub fn max_zoom() -> u32 {
    MAX_ZOOM.load(Ordering::Relaxed)
}

/// Whether the preview stays open when it loses foreground.
pub fn keep_open() -> bool {
    KEEP_OPEN.load(Ordering::Relaxed)
}

/// How a newly opened preview window sizes itself.
pub fn window_mode() -> WindowMode {
    match WINDOW_MODE.load(Ordering::Relaxed) {
        1 => WindowMode::Edge,
        2 => WindowMode::Maximized,
        _ => WindowMode::Adaptive,
    }
}

/// How much Office preview work is warmed at startup.
pub fn office_prewarm_mode() -> OfficePrewarmMode {
    match OFFICE_PREWARM.load(Ordering::Relaxed) {
        0 => OfficePrewarmMode::Off,
        2 => OfficePrewarmMode::All,
        _ => OfficePrewarmMode::Last,
    }
}

/// Last Office preview kind, used by `OfficePrewarmMode::Last`.
pub fn last_office_kind() -> String {
    let kind = current().last_office_kind;
    if kind.is_empty() {
        "excel".to_string()
    } else {
        kind
    }
}

/// Remembers which Office type was just previewed so the next start warms it.
pub fn remember_office_kind(kind: &str) {
    let mut config = current();
    if config.last_office_kind == kind {
        return;
    }
    config.last_office_kind = kind.to_string();
    if let Ok(mut slot) = CURRENT.lock() {
        *slot = config.clone();
    }
    if let Err(error) = config.save() {
        crate::log::write(&format!("保存设置失败：{error}"));
    }
}

/// Applies and persists a theme choice. Returns the repaint-worthy flag from
/// `theme::apply`.
pub fn set_theme(value: Theme) -> bool {
    let changed = theme::apply(value);

    let mut config = current();
    config.theme = value;
    if let Ok(mut slot) = CURRENT.lock() {
        *slot = config.clone();
    }
    if let Err(error) = config.save() {
        crate::log::write(&format!("保存设置失败：{error}"));
    }

    changed
}

/// Changes any setting, persists it and publishes the parts other threads read.
pub fn update(change: impl FnOnce(&mut Config)) {
    let mut config = current();
    change(&mut config);
    config.max_zoom = config.max_zoom.clamp(MIN_MAX_ZOOM, MAX_MAX_ZOOM);
    config.publish();
    if let Ok(mut slot) = CURRENT.lock() {
        *slot = config.clone();
    }
    if let Err(error) = config.save() {
        crate::log::write(&format!("保存设置失败：{error}"));
    }
}

impl Config {
    pub fn load() -> Config {
        let Some(path) = path() else {
            return Config::default();
        };
        let Ok(text) = fs::read_to_string(&path) else {
            return Config::default();
        };
        Config {
            theme: token(&text, "theme")
                .and_then(|value| Theme::parse(&value))
                .unwrap_or_default(),
            trigger: token(&text, "trigger")
                .and_then(|value| TriggerKey::parse(&value))
                .unwrap_or_default(),
            arrow_nav: token(&text, "arrow_nav")
                .and_then(|value| parse_bool(&value))
                .unwrap_or(true),
            max_zoom: token(&text, "max_zoom")
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(DEFAULT_MAX_ZOOM)
                .clamp(MIN_MAX_ZOOM, MAX_MAX_ZOOM),
            keep_open: token(&text, "keep_open")
                .and_then(|value| parse_bool(&value))
                .unwrap_or(false),
            office_prewarm: token(&text, "office_prewarm")
                .and_then(|value| OfficePrewarmMode::parse(&value))
                .unwrap_or_default(),
            last_office_kind: token(&text, "last_office_kind").unwrap_or_default(),
            window_mode: token(&text, "window_mode")
                .and_then(|value| WindowMode::parse(&value))
                .unwrap_or_default(),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let Some(path) = path() else {
            return Err("找不到 LOCALAPPDATA".to_string());
        };
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|error| error.to_string())?;
        }

        let body = format!(
            "{{\n  \"theme\": \"{}\",\n  \"trigger\": \"{}\",\n  \"arrow_nav\": {},\n  \"max_zoom\": {},\n  \"keep_open\": {},\n  \"office_prewarm\": \"{}\",\n  \"last_office_kind\": \"{}\",\n  \"window_mode\": \"{}\"\n}}\n",
            self.theme.as_str(),
            self.trigger.as_str(),
            self.arrow_nav,
            self.max_zoom,
            self.keep_open,
            self.office_prewarm.as_str(),
            self.last_office_kind,
            self.window_mode.as_str()
        );

        // Write beside the target and rename: a half-written config is worse
        // than an old one.
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, body).map_err(|error| error.to_string())?;
        fs::rename(&temporary, &path).map_err(|error| error.to_string())
    }
}

pub fn path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let mut path = PathBuf::from(base);
    path.push("peekrs");
    path.push("config.json");
    Some(path)
}

/// Pulls the value written after `"key":` out of the flat object this file
/// holds, as text: quoted strings lose their quotes, numbers and `true`/`false`
/// come back verbatim. Not a JSON parser: no nesting, no escapes.
fn token(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = text.find(&needle)? + needle.len();
    let rest = &text[start..];
    let colon = rest.find(':')?;
    let rest = rest[colon + 1..].trim_start();
    if let Some(inner) = rest.strip_prefix('"') {
        let end = inner.find('"')?;
        return Some(inner[..end].to_string());
    }
    let end = rest
        .find(|ch: char| ch == ',' || ch == '}' || ch.is_whitespace())
        .unwrap_or(rest.len());
    let value = rest[..end].trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "on" => Some(true),
        "false" | "0" | "off" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_theme() {
        let text = "{\n  \"theme\": \"light\"\n}\n";
        assert_eq!(token(text, "theme").as_deref(), Some("light"));
        assert_eq!(Theme::parse("light"), Some(Theme::Light));
    }

    #[test]
    fn ignores_what_it_does_not_know() {
        assert_eq!(token("{\"other\": 3}", "theme"), None);
        assert_eq!(Theme::parse("purple"), None);
        assert_eq!(TriggerKey::parse("f12"), None);
    }

    #[test]
    fn theme_round_trips() {
        for theme in [Theme::System, Theme::Dark, Theme::Light] {
            assert_eq!(Theme::parse(theme.as_str()), Some(theme));
        }
    }

    #[test]
    fn trigger_round_trips() {
        for trigger in TriggerKey::ALL {
            assert_eq!(TriggerKey::parse(trigger.as_str()), Some(trigger));
        }
    }

    #[test]
    fn reads_numbers_and_booleans() {
        let text = "{\n  \"theme\": \"dark\",\n  \"trigger\": \"tab\",\n  \"arrow_nav\": false,\n  \"max_zoom\": 1600\n}\n";
        assert_eq!(token(text, "arrow_nav").as_deref(), Some("false"));
        assert_eq!(parse_bool("false"), Some(false));
        assert_eq!(parse_bool("true"), Some(true));
        assert_eq!(token(text, "max_zoom").as_deref(), Some("1600"));
        assert_eq!(parse_bool("maybe"), None);
    }

    #[test]
    fn save_body_round_trips_through_the_reader() {
        let config = Config {
            theme: Theme::Dark,
            trigger: TriggerKey::Backtick,
            arrow_nav: false,
            max_zoom: 400,
            keep_open: true,
            office_prewarm: OfficePrewarmMode::Last,
            last_office_kind: "word".to_string(),
            window_mode: WindowMode::Edge,
        };
        let body = format!(
            "{{\n  \"theme\": \"{}\",\n  \"trigger\": \"{}\",\n  \"arrow_nav\": {},\n  \"max_zoom\": {},\n  \"keep_open\": {},\n  \"office_prewarm\": \"{}\",\n  \"last_office_kind\": \"{}\",\n  \"window_mode\": \"{}\"\n}}\n",
            config.theme.as_str(),
            config.trigger.as_str(),
            config.arrow_nav,
            config.max_zoom,
            config.keep_open,
            config.office_prewarm.as_str(),
            config.last_office_kind,
            config.window_mode.as_str()
        );
        assert_eq!(
            token(&body, "keep_open").and_then(|v| parse_bool(&v)),
            Some(true)
        );
        assert_eq!(
            token(&body, "theme").and_then(|v| Theme::parse(&v)),
            Some(Theme::Dark)
        );
        assert_eq!(
            token(&body, "trigger").and_then(|v| TriggerKey::parse(&v)),
            Some(TriggerKey::Backtick)
        );
        assert_eq!(
            token(&body, "arrow_nav").and_then(|v| parse_bool(&v)),
            Some(false)
        );
        assert_eq!(
            token(&body, "max_zoom").and_then(|v| v.parse::<u32>().ok()),
            Some(400)
        );
        assert_eq!(
            token(&body, "office_prewarm").and_then(|v| OfficePrewarmMode::parse(&v)),
            Some(OfficePrewarmMode::Last)
        );
        assert_eq!(token(&body, "last_office_kind").as_deref(), Some("word"));
        assert_eq!(
            token(&body, "window_mode").and_then(|v| WindowMode::parse(&v)),
            Some(WindowMode::Edge)
        );
    }

    #[test]
    fn window_mode_round_trips() {
        for mode in WindowMode::ALL {
            assert_eq!(WindowMode::parse(mode.as_str()), Some(mode));
        }
    }

    #[test]
    fn zoom_bounds_stay_sane() {
        assert_eq!(80u32.clamp(MIN_MAX_ZOOM, MAX_MAX_ZOOM), 100);
        assert_eq!(99999u32.clamp(MIN_MAX_ZOOM, MAX_MAX_ZOOM), 1600);
        assert_eq!(DEFAULT_MAX_ZOOM, 800);
    }
}
