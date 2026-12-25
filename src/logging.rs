// Copyright (c) 2026 anti-rainer
// SPDX-License-Identifier: MIT

//! The plugin's own log.
//!
//! Only task lifecycle and failures are recorded. Task payloads (SMS body,
//! called number, notification text) and eSIM activation codes are never
//! written here.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Mutex, OnceLock};

use chrono::Local;

const MAX_LINES: usize = 600;

static LINES: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
static FILE: OnceLock<Mutex<std::fs::File>> = OnceLock::new();

pub fn init() {
    let _ = LINES.get_or_init(|| Mutex::new(VecDeque::new()));
    let dir = std::path::Path::new("logs");
    if std::fs::create_dir_all(dir).is_ok()
        && let Ok(file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("autotasks.log"))
    {
        let _ = FILE.set(Mutex::new(file));
    }
}

pub fn info(message: impl AsRef<str>) {
    write("INFO", message.as_ref());
}

pub fn warn(message: impl AsRef<str>) {
    write("WARN", message.as_ref());
}

pub fn error(message: impl AsRef<str>) {
    write("ERROR", message.as_ref());
}

fn write(level: &str, message: &str) {
    let line = format!(
        "{} {level} {}",
        Local::now().format("%Y-%m-%d %H:%M:%S"),
        message.replace(['\r', '\n'], " ")
    );
    let _ = writeln!(std::io::stderr(), "{line}");
    if let Some(lines) = LINES.get()
        && let Ok(mut lines) = lines.lock()
    {
        while lines.len() >= MAX_LINES {
            lines.pop_front();
        }
        lines.push_back(line.clone());
    }
    if let Some(file) = FILE.get()
        && let Ok(mut file) = file.lock()
    {
        let _ = writeln!(file, "{line}");
        let _ = file.flush();
    }
}

pub fn tail(limit: usize) -> Vec<String> {
    LINES
        .get()
        .and_then(|lines| lines.lock().ok())
        .map(|lines| {
            let skip = lines.len().saturating_sub(limit.min(MAX_LINES));
            lines.iter().skip(skip).cloned().collect()
        })
        .unwrap_or_default()
}
