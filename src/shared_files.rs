//! Shared Cloud files: share, download, read.

use std::collections::{HashMap, VecDeque};
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{API_CALL_INVALID, HSteamPipe, HSteamUser, Slot, SteamApiCall};

use crate::game_calls::{self, cmd};
use crate::guard::guard;
use crate::http::{self, Answer};
use crate::iface::{Iface, c_str, pipe_user};
use crate::ipc::{self, Fields, http_flag, put_blob};
use crate::licensing::{self, eresult};
use crate::pack::Packed;
use crate::state::state;

/// Callback ids, probe-checked.
pub mod cb {
    pub const FILE_SHARED: i32 = 1307;
    pub const UGC_DOWNLOADED: i32 = 1317;
}

/// `k_cchFilenameMax`.
const NAME_MAX: usize = 260;
/// Our tokens, apart from `ISteamHTTP`.
const TOKEN_BASE: u32 = 0x8000_0000;
/// `k_EUGCRead_Close`.
const READ_CLOSE: i32 = 2;
/// `k_EUGCRead_ContinueReading`.
const READ_KEEP: i32 = 1;

/// Facts of a shared file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shared {
    pub url: String,
    pub app: u32,
    pub name: String,
    pub owner: u64,
    pub size: u32,
}

impl Shared {
    pub fn parse(body: &[u8]) -> Option<Self> {
        let mut f = Fields::new(body);
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        Some(Self {
            url: text(f.blob()?),
            app: f.u32()?,
            name: text(f.blob()?),
            owner: f.u64()?,
            size: f.u32()?,
        })
    }
}

/// One download by handle.
#[derive(Debug, Clone, Default)]
struct Download {
    facts: Shared,
    got: u64,
    total: u64,
    data: Option<Arc<Vec<u8>>>,
}

#[derive(Default)]
struct Downloads {
    by_handle: HashMap<u64, Download>,
    /// Finished handles, oldest first.
    done: VecDeque<u64>,
}

static DOWNLOADS: LazyLock<Mutex<Downloads>> = LazyLock::new(Mutex::default);
static TOKENS: AtomicU32 = AtomicU32::new(0);

fn downloads() -> MutexGuard<'static, Downloads> {
    DOWNLOADS.lock().unwrap_or_else(|e| e.into_inner())
}

/// `RemoteStorageFileShareResult_t` bytes.
fn share_bytes(result: i32, handle: u64, name: &str) -> Vec<u8> {
    Packed::new()
        .i32(result)
        .u64(handle)
        .bytes(cut(name), NAME_MAX)
        .finish()
}

/// Name cut to leave a NUL.
fn cut(name: &str) -> &[u8] {
    &name.as_bytes()[..name.len().min(NAME_MAX - 1)]
}

/// `RemoteStorageDownloadUGCResult_t` bytes.
fn downloaded_bytes(result: i32, handle: u64, facts: &Shared) -> Vec<u8> {
    Packed::new()
        .i32(result)
        .u64(handle)
        .u32(facts.app)
        .u32(facts.size)
        .bytes(cut(&facts.name), NAME_MAX)
        .u64(facts.owner)
        .finish()
}

extern "C" fn file_share(this: *mut Iface, name: *const c_char) -> SteamApiCall {
    guard("FileShare", API_CALL_INVALID, || {
        let (pipe, user) = pipe_user(this);
        // SAFETY: caller passes a C string.
        let name = unsafe { c_str(name) }.unwrap_or_default();
        let name = crate::cloud::normalize(&name).unwrap_or_default();
        let mut body = Vec::new();
        put_blob(&mut body, name.as_bytes());
        let build = move |result: i32, body: &[u8]| {
            let handle = Fields::new(body).u64().unwrap_or(0);
            share_bytes(result, handle, &name)
        };
        game_calls::api_call(pipe, user, cmd::SHARE_FILE, &body, cb::FILE_SHARED, build)
    })
}

/// `HTTP_SEND` body for a plain GET.
fn get_body(token: u32, url: &str) -> Vec<u8> {
    let mut out = token.to_le_bytes().to_vec();
    out.push(http::method::GET);
    out.push(http_flag::VERIFY_CERT);
    // No limits beyond the daemon's.
    out.extend_from_slice(&[0; 8]);
    put_blob(&mut out, url.as_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    put_blob(&mut out, &[]);
    out
}

/// Blocking download through the daemon.
fn fetch(pipe: HSteamPipe, user: HSteamUser, url: &str, progress: impl Fn(u64)) -> Option<Vec<u8>> {
    let token = TOKEN_BASE | TOKENS.fetch_add(1, Ordering::Relaxed);
    let head = ipc::request(pipe, user, ipc::cmd::HTTP_SEND, &get_body(token, url)).ok()?;
    let mut data = Vec::new();
    let ok = match http::parse_head(&head)? {
        Answer::Head(head) if (200..300).contains(&head.status) => loop {
            let mut body = token.to_le_bytes().to_vec();
            body.extend_from_slice(&http::CHUNK.to_le_bytes());
            let reply = ipc::request(pipe, user, ipc::cmd::HTTP_READ, &body);
            match reply.ok().and_then(|b| http::parse_read(&b)) {
                Some(Answer::Data(chunk)) if data.len() + chunk.len() <= http::MAX_BODY => {
                    data.extend_from_slice(&chunk);
                    progress(data.len() as u64);
                }
                Some(Answer::End) => break true,
                _ => break false,
            }
        },
        _ => false,
    };
    if !ok {
        let token = token.to_le_bytes();
        let _ = ipc::request(pipe, user, ipc::cmd::HTTP_CANCEL, &token);
    }
    ok.then_some(data)
}

/// Looks up, downloads and keeps one.
fn run(pipe: HSteamPipe, user: HSteamUser, handle: u64) -> (i32, Shared) {
    let reply = ipc::request(pipe, user, cmd::SHARED_FILE, &handle.to_le_bytes());
    let (result, body) = game_calls::split(&reply);
    if result != eresult::OK {
        return (result, Shared::default());
    }
    let Some(facts) = Shared::parse(body) else {
        return (eresult::FAIL, Shared::default());
    };
    downloads().by_handle.insert(
        handle,
        Download {
            total: u64::from(facts.size),
            facts: facts.clone(),
            ..Download::default()
        },
    );
    let progress = |got| {
        if let Some(d) = downloads().by_handle.get_mut(&handle) {
            d.got = got;
        }
    };
    let data = fetch(pipe, user, &facts.url, progress);
    let mut d = downloads();
    match data {
        Some(data) => {
            if let Some(known) = d.by_handle.get_mut(&handle) {
                known.data = Some(Arc::new(data));
            }
            d.done.retain(|h| *h != handle);
            d.done.push_back(handle);
            (eresult::OK, facts)
        }
        None => {
            d.by_handle.remove(&handle);
            (eresult::FAIL, facts)
        }
    }
}

/// Starts a download; optionally to disk.
fn download(this: *mut Iface, handle: u64, location: Option<String>) -> SteamApiCall {
    let (pipe, user) = pipe_user(this);
    let call = state().start_call(pipe);
    if call == API_CALL_INVALID {
        return call;
    }
    let finish = move |result: i32, facts: &Shared| {
        let data = downloaded_bytes(result, handle, facts);
        let offline = result == eresult::NO_CONNECTION;
        state().finish_call(call, cb::UGC_DOWNLOADED, &data, offline);
    };
    if ipc::current().is_none() {
        finish(eresult::NO_CONNECTION, &Shared::default());
        return call;
    }
    let work = move || {
        let kept = downloads().by_handle.get(&handle).cloned();
        let (mut result, facts) = match kept {
            Some(d) if d.data.is_some() => (eresult::OK, d.facts),
            _ => run(pipe, user, handle),
        };
        if let Some(path) = location.filter(|_| result == eresult::OK) {
            let data = take(handle);
            let written = data.is_some_and(|d| std::fs::write(&path, &*d).is_ok());
            if !written {
                crate::log::line(&format!("UGCDownloadToLocation: cannot write {path}"));
                result = eresult::FAIL;
            }
        }
        finish(result, &facts);
    };
    let name = "aurelia-ugc".to_owned();
    if std::thread::Builder::new().name(name).spawn(work).is_err() {
        finish(eresult::FAIL, &Shared::default());
    }
    call
}

/// Data out of the kept files.
fn take(handle: u64) -> Option<Arc<Vec<u8>>> {
    let mut d = downloads();
    d.done.retain(|h| *h != handle);
    d.by_handle.get_mut(&handle)?.data.take()
}

extern "C" fn ugc_download(this: *mut Iface, handle: u64, _priority: u32) -> SteamApiCall {
    guard("UGCDownload", API_CALL_INVALID, || {
        download(this, handle, None)
    })
}

extern "C" fn ugc_download_to(
    this: *mut Iface,
    handle: u64,
    location: *const c_char,
    _priority: u32,
) -> SteamApiCall {
    guard("UGCDownloadToLocation", API_CALL_INVALID, || {
        // SAFETY: caller passes a C string.
        let location = unsafe { c_str(location) }.filter(|l| !l.is_empty());
        match location {
            Some(location) => download(this, handle, Some(location)),
            None => API_CALL_INVALID,
        }
    })
}

/// Writes through nullable pointers.
fn put<T>(out: *mut T, value: T) {
    if !out.is_null() {
        // SAFETY: caller passes valid pointer.
        unsafe { out.write_unaligned(value) };
    }
}

fn clamp(v: u64) -> i32 {
    i32::try_from(v).unwrap_or(i32::MAX)
}

extern "C" fn ugc_progress(_this: *mut Iface, handle: u64, got: *mut i32, total: *mut i32) -> bool {
    guard("GetUGCDownloadProgress", false, || {
        let d = downloads().by_handle.get(&handle).cloned();
        let Some(d) = d else { return false };
        put(got, clamp(d.got));
        put(total, clamp(d.total));
        true
    })
}

extern "C" fn ugc_details(
    _this: *mut Iface,
    handle: u64,
    app: *mut u32,
    name: *mut *const c_char,
    size: *mut i32,
    owner: *mut u64,
) -> bool {
    guard("GetUGCDetails", false, || {
        let d = downloads().by_handle.get(&handle).cloned();
        let Some(d) = d else { return false };
        put(app, d.facts.app);
        put(name, licensing::intern(&d.facts.name));
        put(size, clamp(u64::from(d.facts.size)));
        put(owner, d.facts.owner);
        true
    })
}

/// Copies a part; may drop it.
fn read_part(handle: u64, out: &mut [u8], offset: usize, action: i32) -> Option<usize> {
    let data = downloads().by_handle.get(&handle)?.data.clone()?;
    let part = data.get(offset..).unwrap_or_default();
    let n = part.len().min(out.len());
    out[..n].copy_from_slice(&part[..n]);
    let finished = offset + n >= data.len();
    if action == READ_CLOSE || (action != READ_KEEP && finished) {
        take(handle);
    }
    Some(n)
}

extern "C" fn ugc_read(
    _this: *mut Iface,
    handle: u64,
    out: *mut c_void,
    cap: i32,
    offset: u32,
    action: i32,
) -> i32 {
    guard("UGCRead", -1, || {
        let Ok(cap) = usize::try_from(cap) else {
            return -1;
        };
        let buf: &mut [u8] = if out.is_null() || cap == 0 {
            &mut []
        } else {
            // SAFETY: caller passes `cap` bytes.
            unsafe { std::slice::from_raw_parts_mut(out.cast(), cap) }
        };
        let offset = usize::try_from(offset).unwrap_or(usize::MAX);
        read_part(handle, buf, offset, action).map_or(-1, |n| clamp(n as u64))
    })
}

/// Versions 009 to 011: no action.
extern "C" fn ugc_read_v009(
    this: *mut Iface,
    handle: u64,
    out: *mut c_void,
    cap: i32,
    offset: u32,
) -> i32 {
    ugc_read(this, handle, out, cap, offset, 0)
}

/// Before 009: always from the start.
extern "C" fn ugc_read_v003(this: *mut Iface, handle: u64, out: *mut c_void, cap: i32) -> i32 {
    ugc_read(this, handle, out, cap, 0, 0)
}

extern "C" fn cached_count(_this: *mut Iface) -> i32 {
    guard("GetCachedUGCCount", 0, || {
        clamp(downloads().done.len() as u64)
    })
}

/// `k_UGCHandleInvalid` past the end.
extern "C" fn cached_handle(_this: *mut Iface, index: i32) -> u64 {
    guard("GetCachedUGCHandle", u64::MAX, || {
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        downloads().done.get(index).copied().unwrap_or(u64::MAX)
    })
}

/// Implemented shared file slot.
pub fn method(number: u32, name: &str) -> Option<Slot> {
    let slot = match name {
        "FileShare" => file_share as Slot,
        // The priority came in 010.
        "UGCDownload" => ugc_download as Slot,
        "UGCDownloadToLocation" => ugc_download_to as Slot,
        "GetUGCDownloadProgress" => ugc_progress as Slot,
        "GetUGCDetails" => ugc_details as Slot,
        "UGCRead" if number >= 12 => ugc_read as Slot,
        "UGCRead" if number >= 9 => ugc_read_v009 as Slot,
        "UGCRead" => ugc_read_v003 as Slot,
        "GetCachedUGCCount" => cached_count as Slot,
        "GetCachedUGCHandle" => cached_handle as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Shared {
        Shared {
            url: "https://x/y".into(),
            app: 480,
            name: "save.dat".into(),
            owner: 99,
            size: 5,
        }
    }

    #[test]
    fn facts_parse_in_wire_order() {
        let f = facts();
        let mut body = Vec::new();
        put_blob(&mut body, f.url.as_bytes());
        body.extend_from_slice(&f.app.to_le_bytes());
        put_blob(&mut body, f.name.as_bytes());
        body.extend_from_slice(&f.owner.to_le_bytes());
        body.extend_from_slice(&f.size.to_le_bytes());
        assert_eq!(Shared::parse(&body), Some(f));
        assert_eq!(Shared::parse(&body[..body.len() - 1]), None);
    }

    #[test]
    fn callback_layouts() {
        let by_os = crate::pack::by_os;
        let s = share_bytes(1, 7, "a");
        assert_eq!(s.len(), by_os(272, 280));
        assert_eq!(s[by_os(4, 8)], 7);
        assert_eq!(s[by_os(12, 16)], b'a');
        let d = downloaded_bytes(1, 7, &facts());
        assert_eq!(d.len(), by_os(288, 296));
        let at = by_os(12, 16);
        assert_eq!(&d[at..at + 4], &480u32.to_le_bytes());
        assert_eq!(&d[at + 4..at + 8], &5u32.to_le_bytes());
        assert_eq!(&d[at + 8..at + 16], b"save.dat");
        assert_eq!(&d[by_os(280, 288)..][..8], &99u64.to_le_bytes());
    }

    #[test]
    fn reads_close_by_action() {
        let keep = |handle| {
            let mut d = downloads();
            let data = Some(Arc::new(b"hello".to_vec()));
            let download = Download {
                facts: facts(),
                data,
                ..Download::default()
            };
            d.by_handle.insert(handle, download);
            d.done.push_back(handle);
        };
        let mut buf = [0u8; 3];
        keep(71);
        assert_eq!(read_part(71, &mut buf, 0, 0), Some(3));
        assert_eq!(&buf, b"hel");
        assert_eq!(read_part(71, &mut buf, 3, 0), Some(2));
        assert_eq!(read_part(71, &mut buf, 0, 0), None, "closed at the end");
        keep(72);
        assert_eq!(read_part(72, &mut buf, 9, READ_KEEP), Some(0));
        assert_eq!(read_part(72, &mut buf, 0, READ_CLOSE), Some(3));
        assert_eq!(read_part(72, &mut buf, 0, 0), None);
    }

    #[test]
    fn no_daemon_fails_closed() {
        let this = std::ptr::null_mut();
        assert_eq!(file_share(this, c"a".as_ptr()), API_CALL_INVALID);
        assert_eq!(ugc_download(this, 5, 0), API_CALL_INVALID);
        assert_eq!(ugc_read_v003(this, 5, std::ptr::null_mut(), 0), -1);
        assert_eq!(cached_handle(this, 999), u64::MAX);
    }
}
