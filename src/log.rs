//! Log sink for the session log.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{LazyLock, Mutex};

/// Env var naming the log file.
pub const LOG_ENV: &str = "AURELIA_STEAMWORKS_LOG";

/// Markers Aurelia parses; keep stable.
pub mod marker {
    /// Starts every log line.
    pub const PREFIX: &str = "[aurelia-steamworks] ";
    /// Unknown version requested.
    pub const MISSING: &str = "missing interface: ";
    /// `Steam_NotifyMissingInterface` report.
    pub const REPORTED_MISSING: &str = "game reports missing interface: ";
    /// Then `<version>: <text>`.
    pub const NETWORKING: &str = "game created ";
}

/// Missing interface message.
pub fn missing(version: &str) -> String {
    format!("{}{version}", marker::MISSING)
}

/// Reported missing interface message.
pub fn reported_missing(version: &str, pipe: i32) -> String {
    format!("{}{version} (pipe {pipe})", marker::REPORTED_MISSING)
}

static SINK: LazyLock<Mutex<Option<File>>> = LazyLock::new(|| {
    let file = std::env::var_os(LOG_ENV)
        .and_then(|path| OpenOptions::new().create(true).append(true).open(path).ok());
    Mutex::new(file)
});

static SEEN: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// Writes one log line.
pub fn line(msg: &str) {
    let text = format!("{}{msg}\n", marker::PREFIX);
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

    /// Golden lines Aurelia's parser reads.
    const FIXTURE: &str = include_str!("../tests/fixtures/stand-in-markers.log");

    /// Builds the fixture from real messages.
    fn fixture_lines() -> String {
        let lines = [
            missing("SteamFoo001"),
            reported_missing("SteamBar002", 3),
            crate::iface::networking_warning("SteamNetworkingSockets012").unwrap(),
            "unimplemented: SteamUtils010::RunFrame (slot 14) returned 0".to_string(),
        ];
        lines
            .iter()
            .map(|l| format!("{}{l}\n", marker::PREFIX))
            .collect()
    }

    #[test]
    fn fixture_matches_emitted_lines() {
        assert_eq!(
            FIXTURE,
            fixture_lines(),
            "update tests/fixtures/stand-in-markers.log and Aurelia's parser"
        );
    }

    #[test]
    fn once_logs_each_key_once() {
        assert!(once("test:once-key", "first"));
        assert!(!once("test:once-key", "second"));
        assert!(once("test:other-key", "third"));
    }
}
