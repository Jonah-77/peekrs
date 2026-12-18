//! Colour scheme: dark, light, or whatever Windows is currently using.
//!
//! The palette is a process-wide value rather than something pumped through
//! every draw call: the preview window paints on demand and always wants "the
//! colours in force right now", and a repaint after a theme change picks them up
//! for free.

use std::sync::atomic::{AtomicU8, Ordering};

use windows::core::PCWSTR;
use windows::Win32::Foundation::COLORREF;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
    REG_DWORD,
};

/// What the user asked for in the settings file.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Theme {
    #[default]
    System,
    Dark,
    Light,
}

impl Theme {
    pub fn parse(text: &str) -> Option<Theme> {
        match text.trim().to_ascii_lowercase().as_str() {
            "dark" => Some(Theme::Dark),
            "light" => Some(Theme::Light),
            "system" | "auto" => Some(Theme::System),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Theme::System => "system",
            Theme::Dark => "dark",
            Theme::Light => "light",
        }
    }
}

/// `COLORREF` is 0x00BBGGRR, not RGB.
const fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    COLORREF(((blue as u32) << 16) | ((green as u32) << 8) | red as u32)
}

pub struct Palette {
    pub background: COLORREF,
    pub header_bg: COLORREF,
    pub title_fg: COLORREF,
    pub body_fg: COLORREF,
    pub dim_fg: COLORREF,
    pub accent: COLORREF,
    pub rule: COLORREF,
    pub code_bg: COLORREF,
    /// Backdrop of selected text.
    pub selection: COLORREF,
    /// Backdrop of a find match; `find_current` marks the match being visited.
    pub find_match: COLORREF,
    pub find_current: COLORREF,
}

const DARK: Palette = Palette {
    background: rgb(30, 33, 36),
    header_bg: rgb(36, 40, 44),
    title_fg: rgb(242, 245, 247),
    body_fg: rgb(214, 221, 226),
    dim_fg: rgb(154, 165, 173),
    accent: rgb(79, 209, 197),
    rule: rgb(52, 57, 62),
    code_bg: rgb(24, 27, 31),
    selection: rgb(45, 88, 93),
    find_match: rgb(92, 78, 36),
    find_current: rgb(176, 122, 30),
};

const LIGHT: Palette = Palette {
    background: rgb(252, 252, 253),
    header_bg: rgb(242, 244, 246),
    title_fg: rgb(24, 27, 30),
    body_fg: rgb(44, 50, 56),
    dim_fg: rgb(112, 122, 132),
    accent: rgb(13, 148, 136),
    rule: rgb(222, 226, 231),
    code_bg: rgb(240, 243, 246),
    selection: rgb(191, 225, 233),
    find_match: rgb(255, 235, 150),
    find_current: rgb(255, 190, 70),
};

/// 0 = dark, 1 = light. Only the resolved palette is shared; the user's choice
/// lives in `config`.
static LIGHT_MODE: AtomicU8 = AtomicU8::new(0);

/// True while the resolved palette is dark; read by worker threads that ask
/// plugins to render with the matching colours.
pub fn is_dark() -> bool {
    LIGHT_MODE.load(Ordering::Relaxed) == 0
}

pub fn current() -> &'static Palette {
    if LIGHT_MODE.load(Ordering::Relaxed) == 1 {
        &LIGHT
    } else {
        &DARK
    }
}

/// Resolves `theme` (following Windows for `Theme::System`) and makes it current.
/// Returns `true` when the resulting palette differs from the previous one, so
/// callers can skip a pointless repaint.
pub fn apply(theme: Theme) -> bool {
    let light = match theme {
        Theme::Light => true,
        Theme::Dark => false,
        Theme::System => system_is_light(),
    };

    let previous = LIGHT_MODE.swap(u8::from(light), Ordering::Relaxed);
    previous != u8::from(light)
}

/// `AppsUseLightTheme` under the personalisation key. Missing value means the
/// user never changed it, and Windows defaults to dark for apps.
fn system_is_light() -> bool {
    let mut key = HKEY::default();
    let path = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");

    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            None,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if opened.is_err() {
        return false;
    }

    let name = wide("AppsUseLightTheme");
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let mut kind = REG_DWORD;

    let read = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind),
            Some(&mut value as *mut u32 as *mut u8),
            Some(&mut size),
        )
    };
    let _ = unsafe { RegCloseKey(key) };

    if read.is_err() || kind != REG_DWORD {
        return false;
    }
    value == 1
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
