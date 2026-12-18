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
//! * [`window`] - the one borderless preview window;
//! * [`settings`] - the settings window opened from the tray;
//! * [`tray`] - the notification area icon, its menu and the autostart entry;
//! * [`update`] - about box and the GitHub release check.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod archive;
mod clipboard;
mod config;
mod hook;
mod host;
mod log;
mod markdown;
mod office;
mod office_host;
mod pdf;
mod render;
mod selection;
mod settings;
mod sort;
mod theme;
mod tray;
mod update;
mod window;

fn main() {
    if let Err(message) = app::run() {
        log::write(&format!("启动失败：{message}"));
        app::fail(&message);
    }
}
