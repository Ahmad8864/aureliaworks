//! Startup timing in the session log.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::{ipc::cmd, log};

/// Startup ends after this.
const STARTUP: Duration = Duration::from_secs(60);
/// Repeats this slow are logged too.
const SLOW: Duration = Duration::from_millis(250);

struct Startup {
    connected: Instant,
    seen: HashSet<u8>,
}

static STARTUP_LOG: LazyLock<Mutex<Option<Startup>>> = LazyLock::new(Mutex::default);

fn startup() -> MutexGuard<'static, Option<Startup>> {
    STARTUP_LOG.lock().unwrap_or_else(|e| e.into_inner())
}

/// Readable command, for the log.
fn name(command: u8) -> String {
    let name = match command {
        cmd::STATUS => "status",
        cmd::OWNERSHIP_TICKET => "ownership ticket",
        cmd::CREATE_AUTH_TICKET => "auth ticket",
        cmd::ENCRYPTED_APP_TICKET => "encrypted app ticket",
        cmd::DLC_LIST => "DLC list",
        cmd::APP_INFO => "app info",
        cmd::SESSION_INFO => "session info",
        cmd::CLOUD_INFO => "cloud info",
        cmd::CLOUD_QUOTA => "cloud quota",
        other => return format!("command {other}"),
    };
    name.to_owned()
}

impl Startup {
    /// Line for one answer, if notable.
    fn answered(&mut self, command: u8, took: Duration, blocked: bool) -> Option<String> {
        let since = self.connected.elapsed();
        if since > STARTUP || !(self.seen.insert(command) || took >= SLOW) {
            return None;
        }
        let how = if blocked { "game waited" } else { "background" };
        Some(format!(
            "timing: {} {} ms ({how}), answered {} ms after connecting",
            name(command),
            took.as_millis(),
            since.as_millis()
        ))
    }
}

/// A connection is up; startup begins.
pub fn connected(took: Duration) {
    log::line(&format!("timing: welcome {} ms", took.as_millis()));
    *startup() = Some(Startup {
        connected: Instant::now(),
        seen: HashSet::new(),
    });
}

/// One request got its answer.
pub fn answered(command: u8, took: Duration, blocked: bool) {
    let line = startup()
        .as_mut()
        .and_then(|s| s.answered(command, took, blocked));
    if let Some(line) = line {
        log::line(&line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_and_slow_answers_are_logged() {
        let mut s = Startup {
            connected: Instant::now(),
            seen: HashSet::new(),
        };
        let quick = Duration::from_millis(5);
        let line = s.answered(cmd::OWNERSHIP_TICKET, quick, true).unwrap();
        assert!(
            line.starts_with("timing: ownership ticket 5 ms (game waited), answered "),
            "{line}"
        );
        assert!(s.answered(cmd::OWNERSHIP_TICKET, quick, true).is_none());
        assert!(s.answered(cmd::OWNERSHIP_TICKET, SLOW, true).is_some());
        let other = s.answered(120, quick, false).unwrap();
        assert!(other.starts_with("timing: command 120 5 ms (background)"));
    }

    #[test]
    fn startup_ends() {
        let Some(connected) = Instant::now().checked_sub(STARTUP * 2) else {
            return;
        };
        let mut s = Startup {
            connected,
            seen: HashSet::new(),
        };
        assert!(s.answered(cmd::STATUS, SLOW, true).is_none());
    }
}
