//! Steam-signed networking certificates for GNS.

use std::time::Duration;

use crate::ipc::{self, Error, Fields, cmd};

/// GNS renews two hours early.
pub const RENEW_LEAD: u32 = 2 * 3600;
/// Shortest wait between checks.
pub const MIN_WAIT: Duration = Duration::from_secs(60);
/// First retry after a failure.
pub const RETRY: Duration = Duration::from_secs(30);
/// Longest retry wait.
pub const MAX_RETRY: Duration = Duration::from_secs(600);

/// Daemon answer to `NETWORKING_CERT`.
pub struct CertReply {
    pub expiry: u32,
    /// Holds the private key.
    pub signed: Vec<u8>,
}

impl CertReply {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut f = Fields::new(bytes);
        let expiry = f.u32()?;
        let signed = f.blob()?.to_vec();
        (f.rest().is_empty() && !signed.is_empty()).then_some(Self { expiry, signed })
    }
}

impl Drop for CertReply {
    fn drop(&mut self) {
        // Wipe the key bytes.
        ipc::wipe(&mut self.signed);
    }
}

/// Asks the daemon for a certificate.
pub fn fetch() -> Result<CertReply, Error> {
    let mut reply = ipc::request(0, 0, cmd::NETWORKING_CERT, &[])?;
    let parsed = CertReply::parse(&reply);
    // Raw reply holds the key.
    ipc::wipe(&mut reply);
    parsed.ok_or(Error::Malformed)
}

/// Wait before checking again.
pub fn renew_after(expiry: u32, now: u32) -> Duration {
    let left = expiry.saturating_sub(now);
    let secs = if left > RENEW_LEAD + 60 {
        left - RENEW_LEAD
    } else {
        // Short-lived cert: halve.
        left / 2
    };
    Duration::from_secs(u64::from(secs)).max(MIN_WAIT)
}

/// Backoff after `failures` misses.
pub fn retry_after(failures: u32) -> Duration {
    RETRY.saturating_mul(1 << failures.min(5)).min(MAX_RETRY)
}

/// Fetch, install; `None` stops.
pub fn step(
    fetch: impl FnOnce() -> Result<CertReply, Error>,
    install: impl FnOnce(&[u8]) -> Result<(), String>,
    now: u32,
    failures: &mut u32,
) -> Option<Duration> {
    match fetch() {
        Ok(reply) => match install(&reply.signed) {
            Ok(()) => {
                *failures = 0;
                crate::log::ticket(crate::log::ticket_kind::CERT, crate::log::marker::TICKET_OK);
                crate::log::line(&format!(
                    "networking certificate installed, expires {}",
                    reply.expiry
                ));
                Some(renew_after(reply.expiry, now))
            }
            Err(e) => {
                crate::log::line(&format!("GNS refused the networking certificate: {e}"));
                crate::log::ticket(crate::log::ticket_kind::CERT, &format!("failed: {e}"));
                None
            }
        },
        Err(Error::Unsupported | Error::Disconnected) => None,
        Err(e) => {
            crate::log::line(&format!("networking certificate unavailable: {e}"));
            let outcome = match &e {
                Error::Failed(why) => format!("refused: {why}"),
                other => format!("failed: {other}"),
            };
            crate::log::ticket(crate::log::ticket_kind::CERT, &outcome);
            let wait = retry_after(*failures);
            *failures = failures.saturating_add(1);
            Some(wait)
        }
    }
}

/// Unix time now.
pub fn now() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX))
}

#[cfg(test)]
#[path = "networking_cert_tests.rs"]
mod tests;
