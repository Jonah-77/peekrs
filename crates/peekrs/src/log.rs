//! Tiny append-only log at `%TEMP%\peekrs.log`.
//!
//! peekrs runs without a console, and a previewer that silently does nothing is
//! impossible to debug, so every interesting failure lands here.

use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn path() -> Option<std::path::PathBuf> {
    Some(std::env::temp_dir().join("peekrs.log"))
}

pub fn write(message: &str) {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);

    let line = format!("{seconds}  {message}\n");
    let path = std::env::temp_dir().join("peekrs.log");
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(line.as_bytes()));
}
