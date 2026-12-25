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
    /// Outer backdrop behind the floating cards.
    pub canvas: COLORREF,
    /// Card surface that holds the actual preview content.
    pub background: COLORREF,
    /// Subtle raised surface inside a card (find bar, hover rows, toast).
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
    /// Syntax highlighting colours for source code previews.
    pub syn_keyword: COLORREF,
    pub syn_string: COLORREF,
    pub syn_comment: COLORREF,
    pub syn_number: COLORREF,
    pub syn_type: COLORREF,
    pub syn_function: COLORREF,
}

const DARK: Palette = Palette {
    canvas: rgb(17, 19, 23),
    background: rgb(29, 32, 38),
    header_bg: rgb(38, 42, 49),
    title_fg: rgb(240, 243, 247),
    body_fg: rgb(211, 218, 226),
    dim_fg: rgb(148, 158, 170),
    accent: rgb(96, 165, 250),
    rule: rgb(48, 54, 63),
    code_bg: rgb(23, 26, 31),
    selection: rgb(34, 66, 110),
    find_match: rgb(92, 78, 36),
    find_current: rgb(176, 122, 30),
    syn_keyword: rgb(197, 134, 192),
    syn_string: rgb(206, 145, 120),
    syn_comment: rgb(106, 153, 85),
    syn_number: rgb(181, 206, 168),
    syn_type: rgb(78, 201, 176),
    syn_function: rgb(220, 220, 170),
};

const LIGHT: Palette = Palette {
    canvas: rgb(243, 245, 248),
    background: rgb(255, 255, 255),
    header_bg: rgb(246, 248, 251),
    title_fg: rgb(24, 28, 36),
    body_fg: rgb(47, 55, 66),
    dim_fg: rgb(122, 132, 146),
    accent: rgb(59, 130, 246),
    rule: rgb(228, 232, 239),
    code_bg: rgb(245, 247, 250),
    selection: rgb(219, 234, 254),
    find_match: rgb(255, 235, 150),
    find_current: rgb(255, 190, 70),
    syn_keyword: rgb(175, 0, 219),
    syn_string: rgb(163, 21, 21),
    syn_comment: rgb(0, 128, 0),
    syn_number: rgb(9, 134, 88),
    syn_type: rgb(38, 127, 153),
    syn_function: rgb(121, 94, 38),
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
