//! Unix-socket daemon transport.

use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{Daemon, Error, SOCKET_ENV};

/// Stream to the daemon.
pub type Stream = std::os::unix::net::UnixStream;

/// Our effective uid.
fn own_uid() -> Option<u32> {
    // SAFETY: no preconditions, never fails.
    Some(unsafe { libc::geteuid() })
}

impl Daemon {
    /// Connects and says hello.
    pub fn connect(path: &Path, app_id: u32) -> Result<Arc<Self>, Error> {
        let label = path.display().to_string();
        let unreachable = |e: &dyn std::fmt::Display| Error::Unreachable(format!("{label}: {e}"));
        let meta = std::fs::symlink_metadata(path).map_err(|e| unreachable(&e))?;
        if !meta.file_type().is_socket() || Some(meta.uid()) != own_uid() {
            return Err(unreachable(&"not our socket"));
        }
        let stream = Stream::connect(path).map_err(|e| unreachable(&e))?;
        Self::handshake(stream, &label, app_id)
    }
}

/// Default socket connection.
pub fn connect_default(app_id: u32) -> Result<Arc<Daemon>, Error> {
    Daemon::connect(&socket_path(), app_id)
}

/// Socket path the daemon listens on.
pub fn socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os(SOCKET_ENV).filter(|v| !v.is_empty()) {
        return PathBuf::from(path);
    }
    let uid = own_uid().unwrap_or(0);
    let name = format!("aurelia-{uid}.sock");
    match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
        Some(dir) if dir.is_absolute() => dir.join(name),
        _ => std::env::temp_dir()
            .join(format!("aurelia-{uid}"))
            .join(name),
    }
}
