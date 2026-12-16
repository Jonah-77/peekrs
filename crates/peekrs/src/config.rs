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
});

/// Mirror of the fields the keyboard hook and the zoom code read without
/// touching the mutex.
static TRIGGER_VK: AtomicU16 = AtomicU16::new(0x20);
static ARROW_NAV: AtomicBool = AtomicBool::new(true);
static MAX_ZOOM: AtomicU32 = AtomicU32::new(DEFAULT_MAX_ZOOM);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub theme: Theme,
    pub trigger: TriggerKey,
    /// Whether ← / → walk the directory (or the multi-selection) while previewing.
    pub arrow_nav: bool,
    /// Upper bound of the wheel zoom, in percent.
    pub max_zoom: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            theme: Theme::System,
            trigger: TriggerKey::Space,
            arrow_nav: true,
            max_zoom: DEFAULT_MAX_ZOOM,
        }
    }
}

impl Config {
    fn publish(&self) {
        TRIGGER_VK.store(self.trigger.vk(), Ordering::Relaxed);
        ARROW_NAV.store(self.arrow_nav, Ordering::Relaxed);
        MAX_ZOOM.store(self.max_zoom, Ordering::Relaxed);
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
            "{{\n  \"theme\": \"{}\",\n  \"trigger\": \"{}\",\n  \"arrow_nav\": {},\n  \"max_zoom\": {}\n}}\n",
            self.theme.as_str(),
            self.trigger.as_str(),
            self.arrow_nav,
            self.max_zoom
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
        };
        let body = format!(
            "{{\n  \"theme\": \"{}\",\n  \"trigger\": \"{}\",\n  \"arrow_nav\": {},\n  \"max_zoom\": {}\n}}\n",
            config.theme.as_str(),
            config.trigger.as_str(),
            config.arrow_nav,
            config.max_zoom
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
    }

    #[test]
    fn zoom_bounds_stay_sane() {
        assert_eq!(80u32.clamp(MIN_MAX_ZOOM, MAX_MAX_ZOOM), 100);
        assert_eq!(99999u32.clamp(MIN_MAX_ZOOM, MAX_MAX_ZOOM), 1600);
        assert_eq!(DEFAULT_MAX_ZOOM, 800);
    }
}
