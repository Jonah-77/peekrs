//! peekrs - press space in Explorer, see the file.
//!
//! Layout of the crate:
//!
//! * [`config`] - the settings file under `%LOCALAPPDATA%\peekrs`;
//! * [`theme`] - dark, light, or follow Windows;
//! * [`app`] - process setup, single instance, message loop;
//! * [`hook`] - the low level space bar hook and its filters;
//! * [`selection`] - reads the selected item out of the shell, and out of
//!   other file managers through the clipboard bridge;
//! * [`host`] - loads plugins and dispatches previews to them;
//! * [`render`] - built-in picture and text rendering;
//! * [`pdf`] - PDF pages through pdfium, loaded at run time from `pdfium.dll`;
//! * [`office`] - Office documents: system preview handler, or PDF export;
//! * [`office_host`] - hosts the system's Office preview handlers on an STA thread;
//! * [`markdown`] - the small Markdown reader behind `.md` previews;
//! * [`paint`] - anti-aliased rounded shapes and icons through GDI+;
//! * [`window`] - the one borderless preview window;
//! * [`settings`] - the settings window opened from the tray;
//! * [`tray`] - the notification area icon, its menu and the autostart entry;
//! * [`toast`] - the three-second startup notice in the lower-right corner;
//! * [`update`] - GitHub release check and Desktop download.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod archive;
mod clipboard;
mod config;
mod exif;
mod gallery;
mod highlight;
mod hook;
mod host;
mod log;
mod mail;
mod markdown;
mod metafile;
mod office;
mod office_host;
mod paint;
mod pdf;
mod plugin_package;
mod plugin_updates;
mod render;
mod rtf;
mod selection;
mod settings;
mod shell;
mod sort;
mod subtitle;
mod theme;
mod toast;
mod tray;
mod update;
mod wic;
mod window;
mod word_pdf;

fn main() {
    std::panic::set_hook(Box::new(|info| {
        log::write(&format!("panic：{info}"));
    }));
    app::start_heartbeat();
    if let Err(message) = app::run() {
        log::write(&format!("启动失败：{message}"));
        app::fail(&message);
    }
}
