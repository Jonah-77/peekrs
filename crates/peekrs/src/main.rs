//! peekrs - press space in Explorer, see the file.
//!
//! Layout of the crate:
//!
//! * [`config`] - the settings file under `%LOCALAPPDATA%\peekrs`;
//! * [`theme`] - dark, light, or follow Windows;
//! * [`app`] - process setup, single instance, message loop;
//! * [`hook`] - the low level space bar hook and its filters;
//! * [`selection`] - reads the selected item out of the shell;
//! * [`host`] - loads plugins and dispatches previews to them;
//! * [`render`] - built-in picture and text rendering;
//! * [`markdown`] - the small Markdown reader behind `.md` previews;
//! * [`window`] - the one borderless preview window;
//! * [`tray`] - the notification area icon, its menu and the autostart entry;
//! * [`update`] - about box and the GitHub release check.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod hook;
mod host;
mod log;
mod markdown;
mod render;
mod selection;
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
