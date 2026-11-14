//! Log sink for the session log.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{LazyLock, Mutex};

/// Env var naming the log file.
pub const LOG_ENV: &str = "AURELIAWORKS_LOG";
/// Pre-rename name, still read.
pub const OLD_LOG_ENV: &str = "AURELIA_STEAMWORKS_LOG";

/// Log path; true if deprecated.
pub fn log_path(
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<(std::ffi::OsString, bool)> {
    get(LOG_ENV)
        .map(|p| (p, false))
        .or_else(|| get(OLD_LOG_ENV).map(|p| (p, true)))
}

/// Markers Aurelia parses; keep stable.
pub mod marker {
    /// Starts every log line.
    pub const PREFIX: &str = "[aureliaworks] ";
    /// Unknown version requested.
    pub const MISSING: &str = "missing interface: ";
    /// `Steam_NotifyMissingInterface` report.
    pub const REPORTED_MISSING: &str = "game reports missing interface: ";
    /// Then `<version>: <text>`.
    pub const NETWORKING: &str = "game created ";
    /// Then `<kind>: <outcome>`.
    pub const TICKET: &str = "ticket ";
    /// Outcome start for success.
    pub const TICKET_OK: &str = "ok";
}

/// Ticket kinds in log lines.
pub mod ticket_kind {
    pub const OWNERSHIP: &str = "ownership";
    pub const AUTH_SESSION: &str = "auth session";
    pub const WEB_API: &str = "web api";
    pub const ENCRYPTED: &str = "encrypted app";
    pub const CERT: &str = "networking cert";
}

/// Ticket outcome message.
pub fn ticket_line(kind: &str, outcome: &str) -> String {
    format!("{}{kind}: {outcome}", marker::TICKET)
}

/// `EResult` outcome text.
pub fn eresult_outcome(result: i32) -> String {
    if result == 1 {
        marker::TICKET_OK.to_string()
    } else {
        format!("refused (EResult {result})")
    }
}

/// Logs ticket outcomes once per class.
pub fn ticket(kind: &str, outcome: &str) {
    let class = outcome.split([' ', ':']).next().unwrap_or_default();
    once(
        &format!("ticket:{kind}:{class}"),
        &ticket_line(kind, outcome),
    );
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
    let found = log_path(|name| std::env::var_os(name));
    let mut file = found
        .as_ref()
        .and_then(|(path, _)| OpenOptions::new().create(true).append(true).open(path).ok());
    if let (Some(f), Some((_, true))) = (file.as_mut(), &found) {
        // Warn once, at open.
        let _ = writeln!(
            f,
            "{}{OLD_LOG_ENV} is deprecated; set {LOG_ENV} instead",
            marker::PREFIX
        );
    }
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
            ticket_line(ticket_kind::OWNERSHIP, marker::TICKET_OK),
            ticket_line(ticket_kind::ENCRYPTED, &eresult_outcome(15)),
            ticket_line(ticket_kind::CERT, "refused: InsufficientPrivilege"),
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
    fn ticket_outcomes_read_well() {
        assert_eq!(eresult_outcome(1), "ok");
        assert_eq!(eresult_outcome(15), "refused (EResult 15)");
        assert_eq!(
            ticket_line(ticket_kind::WEB_API, "ok"),
            "ticket web api: ok"
        );
    }

    #[test]
    fn new_log_name_wins_old_still_read() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| std::ffi::OsString::from(v))
            }
        };
        let both = env(&[
            ("AURELIAWORKS_LOG", "/new"),
            ("AURELIA_STEAMWORKS_LOG", "/old"),
        ]);
        assert_eq!(log_path(both), Some(("/new".into(), false)));
        let old = env(&[("AURELIA_STEAMWORKS_LOG", "/old")]);
        assert_eq!(log_path(old), Some(("/old".into(), true)), "deprecated");
        assert_eq!(log_path(env(&[])), None);
    }

    #[test]
    fn once_logs_each_key_once() {
        assert!(once("test:once-key", "first"));
        assert!(!once("test:once-key", "second"));
        assert!(once("test:other-key", "third"));
    }
}
