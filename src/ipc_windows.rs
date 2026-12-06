//! Localhost TCP daemon transport.

use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use super::{Daemon, Error, write_frame};

/// Stream to the daemon.
pub type Stream = TcpStream;

/// Env var: `127.0.0.1:<port>`.
pub const TCP_ENV: &str = "AURELIAWORKS_DAEMON_TCP";
/// Env var: 64 hex characters.
pub const TOKEN_ENV: &str = "AURELIAWORKS_TOKEN";
/// Token frame kind.
pub const TOKEN_FRAME: u8 = 0x24;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Loopback address, else `None`.
pub fn parse_addr(text: &str) -> Option<SocketAddr> {
    let addr: SocketAddr = text.trim().parse().ok()?;
    // Never send the token off-host.
    addr.ip().is_loopback().then_some(addr)
}

/// 64 hex characters, else `None`.
pub fn parse_token(text: &str) -> Option<&str> {
    let text = text.trim();
    (text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())).then_some(text)
}

impl Daemon {
    /// Token frame, then hello.
    pub fn connect_tcp(addr: SocketAddr, token: &str, app_id: u32) -> Result<Arc<Self>, Error> {
        let label = addr.to_string();
        let unreachable = |e: &dyn std::fmt::Display| Error::Unreachable(format!("{label}: {e}"));
        let mut stream =
            TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|e| unreachable(&e))?;
        let _ = stream.set_nodelay(true);
        write_frame(&mut stream, TOKEN_FRAME, token.as_bytes()).map_err(|e| unreachable(&e))?;
        Self::handshake(stream, &label, app_id)
    }
}

/// Connection from the launch env.
pub fn connect_default(app_id: u32) -> Result<Arc<Daemon>, Error> {
    let env = |key: &str| std::env::var(key).ok().filter(|v| !v.trim().is_empty());
    let addr = env(TCP_ENV)
        .as_deref()
        .and_then(parse_addr)
        .ok_or_else(|| Error::Unreachable(format!("{TCP_ENV} missing or not loopback")))?;
    let token = env(TOKEN_ENV).ok_or_else(|| Error::Unreachable(format!("{TOKEN_ENV} missing")))?;
    let token = parse_token(&token)
        .ok_or_else(|| Error::Unreachable(format!("{TOKEN_ENV} is not 64 hex characters")))?;
    Daemon::connect_tcp(addr, token, app_id)
}
