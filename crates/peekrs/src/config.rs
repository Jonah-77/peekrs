//! Settings that outlive the process: `%LOCALAPPDATA%\peekrs\config.json`.
//!
//! Hand-rolled JSON because the file holds one string and pulling a serde stack
//! into a 200 KB shell utility to read it would be silly. Unknown keys are
//! ignored, malformed files fall back to defaults, and the write is atomic so a
//! crash mid-save cannot leave an unreadable file behind.

use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::theme::{self, Theme};

/// The settings in force. The message loop is the only writer, so a plain mutex
/// is enough; the tray menu and the config file both go through it.
static CURRENT: Mutex<Config> = Mutex::new(Config {
    theme: Theme::System,
});

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    pub theme: Theme,
}

/// Reads the file, makes its theme current, and remembers it.
pub fn init() -> Config {
    let config = Config::load();
    theme::apply(config.theme);
    if let Ok(mut slot) = CURRENT.lock() {
        *slot = config.clone();
    }
    config
}

pub fn current() -> Config {
    CURRENT.lock().map(|slot| slot.clone()).unwrap_or_default()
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

impl Config {
    pub fn load() -> Config {
        let Some(path) = path() else {
            return Config::default();
        };
        let Ok(text) = fs::read_to_string(&path) else {
            return Config::default();
        };
        Config {
            theme: field(&text, "theme")
                .and_then(|value| Theme::parse(&value))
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

        let body = format!("{{\n  \"theme\": \"{}\"\n}}\n", self.theme.as_str());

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

/// Pulls `"key": "value"` out of the flat object this file holds. Not a JSON
/// parser: no nesting, no escapes, no numbers - just enough for one setting.
fn field(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = text.find(&needle)? + needle.len();
    let rest = &text[start..];
    let colon = rest.find(':')?;
    let rest = rest[colon + 1..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_theme() {
        let text = "{\n  \"theme\": \"light\"\n}\n";
        assert_eq!(field(text, "theme").as_deref(), Some("light"));
        assert_eq!(Theme::parse("light"), Some(Theme::Light));
    }

    #[test]
    fn ignores_what_it_does_not_know() {
        assert_eq!(field("{\"other\": 3}", "theme"), None);
        assert_eq!(Theme::parse("purple"), None);
    }

    #[test]
    fn theme_round_trips() {
        for theme in [Theme::System, Theme::Dark, Theme::Light] {
            assert_eq!(Theme::parse(theme.as_str()), Some(theme));
        }
    }
}
