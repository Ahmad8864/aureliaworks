//! Log sink for the session log.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{LazyLock, Mutex};

/// Env var naming the log file.
pub const LOG_ENV: &str = "AURELIA_STEAMWORKS_LOG";

static SINK: LazyLock<Mutex<Option<File>>> = LazyLock::new(|| {
    let file = std::env::var_os(LOG_ENV)
        .and_then(|path| OpenOptions::new().create(true).append(true).open(path).ok());
    Mutex::new(file)
});

static SEEN: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// Writes one log line.
pub fn line(msg: &str) {
    let text = format!("[aurelia-steamworks] {msg}\n");
    let mut sink = SINK.lock().unwrap_or_else(|e| e.into_inner());
    let written = match sink.as_mut() {
        Some(file) => file.write_all(text.as_bytes()).is_ok(),
        None => false,
    };
    if !written {
        let _ = std::io::stderr().write_all(text.as_bytes());
    }
}

/// Logs once per key; returns true.
pub fn once(key: &str, msg: &str) -> bool {
    let fresh = SEEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.to_owned());
    if fresh {
        line(msg);
    }
    fresh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn once_logs_each_key_once() {
        assert!(once("test:once-key", "first"));
        assert!(!once("test:once-key", "second"));
        assert!(once("test:other-key", "third"));
    }
}
