//! Tiny append-only log at `%TEMP%\peekrs.log`.
//!
//! peekrs runs without a console, and a previewer that silently does nothing is
//! impossible to debug, so every interesting failure lands here. A resident
//! process writing for weeks would otherwise grow the file without bound, so it
//! is rotated once past `MAX_BYTES`: the old file becomes `peekrs.log.1` and the
//! previous `.1` is dropped.

use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// Rotate past this size. A megabyte is thousands of previews.
const MAX_BYTES: u64 = 1024 * 1024;

pub fn path() -> Option<PathBuf> {
    Some(std::env::temp_dir().join("peekrs.log"))
}

pub fn write(message: &str) {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);

    let line = format!("{seconds}  {message}\n");
    let Some(path) = path() else {
        return;
    };

    rotate_if_needed(&path);

    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut file| file.write_all(line.as_bytes()));
}

fn rotate_if_needed(path: &PathBuf) {
    let too_big = std::fs::metadata(path)
        .map(|meta| meta.len() > MAX_BYTES)
        .unwrap_or(false);
    if !too_big {
        return;
    }

    let old = path.with_extension("log.1");
    let _ = std::fs::remove_file(&old);
    let _ = std::fs::rename(path, &old);
}
