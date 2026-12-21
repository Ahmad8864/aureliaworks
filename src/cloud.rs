//! Steam Cloud files in daemon's folder.
//!
//! Aurelia syncs that folder around launches.
//! No daemon means no files.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::UNIX_EPOCH;

use aureliaworks_abi::{HSteamPipe, HSteamUser};

use crate::ipc::{self, Daemon, Fields, cloud_flag, cmd};
use crate::log;

/// Steam's per-file size limit.
pub const MAX_FILE_SIZE: usize = 100 * 1024 * 1024;
/// Suffix of half-written files.
pub const TEMP_SUFFIX: &str = ".aurelia-tmp";

/// Daemon's answer for this app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudInfo {
    pub enabled: bool,
    pub writable: bool,
    pub dir: PathBuf,
}

impl CloudInfo {
    pub fn parse(body: &[u8]) -> Option<Self> {
        let mut f = Fields::new(body);
        let flags = f.u8()?;
        let dir = String::from_utf8(f.blob()?.to_vec()).ok()?;
        let dir = PathBuf::from(crate::host_path::host_path(&dir));
        dir.is_absolute().then_some(Self {
            enabled: flags & cloud_flag::ENABLED != 0,
            writable: flags & cloud_flag::WRITABLE != 0,
            dir,
        })
    }
}

/// Cloud name to relative path.
pub fn normalize(name: &str) -> Option<String> {
    let name = name.trim().replace('\\', "/");
    if name.is_empty() || name.starts_with('/') || name.contains('\0') {
        return None;
    }
    if name.ends_with(TEMP_SUFFIX) {
        return None;
    }
    // Steam reads "." as current folder.
    let parts: Vec<&str> = name.split('/').filter(|part| *part != ".").collect();
    let bad = |part: &&str| part.is_empty() || *part == "..";
    (!parts.is_empty() && !parts.iter().any(bad)).then(|| parts.join("/"))
}

/// File access below one folder.
#[derive(Debug, Clone)]
pub struct Store {
    pub dir: PathBuf,
    pub writable: bool,
}

impl Store {
    /// Path under `dir`, no symlinks.
    fn path(&self, name: &str) -> Option<PathBuf> {
        let rel = normalize(name)?;
        let mut path = self.dir.clone();
        for part in rel.split('/') {
            path.push(part);
            // Missing parts are fine.
            if let Ok(meta) = std::fs::symlink_metadata(&path)
                && meta.file_type().is_symlink()
            {
                log::once(
                    &format!("cloud:symlink:{}", path.display()),
                    &format!("Cloud file refused: {} is a symlink", path.display()),
                );
                return None;
            }
        }
        Some(path)
    }

    fn meta(&self, name: &str) -> Option<std::fs::Metadata> {
        let meta = std::fs::symlink_metadata(self.path(name)?).ok()?;
        meta.is_file().then_some(meta)
    }

    /// Atomic write; false when read-only.
    pub fn write(&self, name: &str, data: &[u8]) -> bool {
        if !self.writable {
            log::once(
                "cloud:read-only",
                "Cloud write refused: writes are off \
                 (aurelia config aureliaworks --cloud-write on)",
            );
            return false;
        }
        if data.len() > MAX_FILE_SIZE {
            return false;
        }
        let Some(path) = self.path(name) else {
            return false;
        };
        write_atomic(&path, data).is_ok()
    }

    /// Bytes copied, or None.
    pub fn read(&self, name: &str, out: &mut [u8]) -> Option<usize> {
        use std::io::Read;
        self.meta(name)?;
        let mut file = open_no_follow(&self.path(name)?).ok()?;
        let mut n = 0;
        while n < out.len() {
            match file.read(&mut out[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(_) => return None,
            }
        }
        Some(n)
    }

    /// Removes one file; false when absent.
    pub fn remove(&self, name: &str) -> bool {
        self.writable
            && self.meta(name).is_some()
            && (self.path(name)).is_some_and(|p| std::fs::remove_file(p).is_ok())
    }

    pub fn exists(&self, name: &str) -> bool {
        self.meta(name).is_some()
    }

    pub fn size(&self, name: &str) -> Option<u64> {
        self.meta(name).map(|m| m.len())
    }

    /// Unix seconds of last change.
    pub fn timestamp(&self, name: &str) -> Option<i64> {
        let modified = self.meta(name)?.modified().ok()?;
        let secs = modified.duration_since(UNIX_EPOCH).ok()?.as_secs();
        i64::try_from(secs).ok()
    }

    /// Files with sizes, sorted.
    pub fn list(&self) -> Vec<(String, u64)> {
        let mut out = Vec::new();
        collect(&self.dir, &self.dir, &mut out);
        out.sort();
        out
    }
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, u64)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            collect(root, &path, out);
            continue;
        }
        if !kind.is_file() {
            continue;
        }
        let Some(name) = path
            .strip_prefix(root)
            .ok()
            .and_then(|p| p.to_str())
            .and_then(normalize)
        else {
            continue;
        };
        let size = entry.metadata().map_or(0, |m| m.len());
        out.push((name, size));
    }
}

/// Opens without following a final symlink.
#[cfg(unix)]
fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

/// Opens links, never their targets.
#[cfg(windows)]
fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_FLAG_OPEN_REPARSE_POINT.
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(0x0020_0000)
        .open(path)
}

fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(TEMP_SUFFIX);
    let tmp = PathBuf::from(tmp);
    let _ = std::fs::remove_file(&tmp);
    // Never write through a planted link.
    let result = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, data))
        .and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[derive(Default)]
struct Cache {
    /// Connection the entry belongs to.
    owner: usize,
    info: Option<CloudInfo>,
    listing: Vec<(String, u64)>,
    /// Asked once per connection.
    quota: Option<Option<Quota>>,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

fn cache(daemon: &Arc<Daemon>) -> MutexGuard<'static, Cache> {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let id = Arc::as_ptr(daemon) as usize;
    if cache.owner != id {
        *cache = Cache {
            owner: id,
            ..Cache::default()
        };
    }
    cache
}

/// Daemon's Cloud info, cached.
pub fn info(pipe: HSteamPipe, user: HSteamUser) -> Option<CloudInfo> {
    let daemon = ipc::current()?;
    if let Some(info) = cache(&daemon).info.clone() {
        return Some(info);
    }
    let info = match daemon.request(pipe, user, cmd::CLOUD_INFO, &[]) {
        Ok(body) => CloudInfo::parse(&body),
        Err(e) => {
            log::line(&format!("Cloud info: {e}"));
            return None;
        }
    };
    let Some(info) = info else {
        log::line("Cloud info: malformed reply");
        return None;
    };
    cache(&daemon).info = Some(info.clone());
    Some(info)
}

/// Steam's Cloud limits for the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    pub bytes: u64,
    /// 0 when unset.
    pub max_files: u32,
}

impl Quota {
    pub fn parse(body: &[u8]) -> Option<Self> {
        let mut f = Fields::new(body);
        let quota = Self {
            bytes: f.u64()?,
            max_files: f.u32()?,
        };
        (quota.bytes > 0).then_some(quota)
    }

    /// Bytes left after `used`.
    pub fn available(&self, used: u64) -> u64 {
        self.bytes.saturating_sub(used)
    }
}

/// Daemon's quota answer, cached.
pub fn quota(pipe: HSteamPipe, user: HSteamUser) -> Option<Quota> {
    let daemon = ipc::current()?;
    if let Some(known) = cache(&daemon).quota {
        return known;
    }
    let quota = match daemon.request(pipe, user, cmd::CLOUD_QUOTA, &[]) {
        Ok(body) => Quota::parse(&body),
        Err(e) => {
            log::line(&format!("Cloud quota: {e}"));
            None
        }
    };
    cache(&daemon).quota = Some(quota);
    quota
}

/// Bytes the game's files use.
pub fn used_bytes(pipe: HSteamPipe, user: HSteamUser) -> u64 {
    store(pipe, user).map_or(0, |s| s.list().iter().map(|(_, size)| size).sum())
}

/// Store for this game, if any.
pub fn store(pipe: HSteamPipe, user: HSteamUser) -> Option<Store> {
    info(pipe, user).map(|i| Store {
        dir: i.dir,
        writable: i.writable,
    })
}

/// Refresh and count the listing.
pub fn refresh_listing(pipe: HSteamPipe, user: HSteamUser) -> usize {
    let Some(daemon) = ipc::current() else {
        return 0;
    };
    let listing = store(pipe, user).map(|s| s.list()).unwrap_or_default();
    let n = listing.len();
    cache(&daemon).listing = listing;
    n
}

/// Entry `index` of the last listing.
pub fn listed(pipe: HSteamPipe, user: HSteamUser, index: usize) -> Option<(String, u64)> {
    let daemon = ipc::current()?;
    if cache(&daemon).listing.is_empty() {
        refresh_listing(pipe, user);
    }
    cache(&daemon).listing.get(index).cloned()
}

#[cfg(test)]
#[path = "cloud_tests.rs"]
mod tests;
