//! Daemon-backed licensing answers, cached.
//!
//! Caches live per daemon connection.
//! No connection means fail closed.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use aureliaworks_abi::{HSteamPipe, HSteamUser};

use crate::ipc::{
    self, AppInfo, Beta, Daemon, Dlc, EncryptedTicket, Error, Languages, SessionInfo, cmd,
};
use crate::log;

/// Signature bytes after the body.
pub const TICKET_SIGNATURE_LEN: usize = 128;
/// Body offsets of SteamID, AppID.
pub const TICKET_STEAM_ID_AT: usize = 8;
pub const TICKET_APP_ID_AT: usize = 16;
const TICKET_HEADER_LEN: usize = 40;

/// `BLoggedOn` answer lifetime.
const STATUS_TTL: Duration = Duration::from_secs(5);

/// Where a ticket's parts sit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketLayout {
    pub signature_at: usize,
    pub signature_len: usize,
}

/// Checks body length, app, account.
pub fn ticket_layout(ticket: &[u8], app_id: u32, steam_id: u64) -> Option<TicketLayout> {
    let u32_at = |at: usize| Some(u32::from_le_bytes(ticket.get(at..at + 4)?.try_into().ok()?));
    let body = usize::try_from(u32_at(0)?).ok()?;
    if body < TICKET_HEADER_LEN || body.checked_add(TICKET_SIGNATURE_LEN)? != ticket.len() {
        return None;
    }
    let sid = u64::from_le_bytes(
        ticket
            .get(TICKET_STEAM_ID_AT..TICKET_STEAM_ID_AT + 8)?
            .try_into()
            .ok()?,
    );
    (sid == steam_id && u32_at(TICKET_APP_ID_AT)? == app_id).then_some(TicketLayout {
        signature_at: body,
        signature_len: TICKET_SIGNATURE_LEN,
    })
}

#[derive(Default)]
struct Cache {
    /// Connection the entries belong to.
    owner: usize,
    owned: HashMap<u32, bool>,
    dlcs: Option<Vec<Dlc>>,
    apps: HashMap<u32, AppInfo>,
    session: Option<(Instant, SessionInfo)>,
    status: Option<(Instant, bool)>,
    encrypted: Option<Vec<u8>>,
    /// App to owner SteamID.
    owners: HashMap<u32, u64>,
    languages: Option<Languages>,
    /// App to purchase time.
    purchases: HashMap<u32, u32>,
    betas: Option<Vec<Beta>>,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

/// Cache for this connection, reset otherwise.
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

/// Live connection or nothing.
fn daemon() -> Option<Arc<Daemon>> {
    ipc::current()
}

fn note(what: &str, e: &Error) {
    log::line(&format!("{what}: {e}"));
}

/// Game's own app ID.
pub fn app_id() -> u32 {
    daemon().map_or(0, |d| d.app_id())
}

/// Account SteamID; 0 when down.
pub fn steam_id() -> u64 {
    daemon().map_or(0, |d| d.steam_id())
}

/// The daemon reported a change.
pub fn note_session(online: bool) {
    if let Some(d) = daemon() {
        cache(&d).status = Some((Instant::now(), online));
    }
}

/// Session alive per the daemon.
pub fn logged_on(pipe: HSteamPipe, user: HSteamUser) -> bool {
    let Some(d) = daemon() else { return false };
    if let Some((at, on)) = cache(&d).status
        && at.elapsed() < STATUS_TTL
    {
        return on;
    }
    let on = match d.request(pipe, user, cmd::STATUS, &[]) {
        Ok(body) => body.first() == Some(&1),
        Err(e) => {
            note("BLoggedOn", &e);
            return false;
        }
    };
    cache(&d).status = Some((Instant::now(), on));
    on
}

/// Outcome for an unusable ticket.
const EMPTY_TICKET: &str = "refused (empty or invalid ticket)";

/// Outcome text for a failed request.
fn ownership_failure(e: &Error) -> String {
    match e {
        Error::Failed(why) => format!("refused: {why}"),
        other => format!("failed: {other}"),
    }
}

/// Steam-signed ownership ticket for `app`.
pub fn ownership_ticket(pipe: HSteamPipe, user: HSteamUser, app: u32) -> Option<Vec<u8>> {
    let d = daemon()?;
    let ticket = match d.request_for(app, pipe, user, cmd::OWNERSHIP_TICKET, &[]) {
        Ok(ticket) => ticket,
        Err(e) => {
            note(&format!("ownership ticket {app}"), &e);
            log::ticket(log::ticket_kind::OWNERSHIP, &ownership_failure(&e));
            return None;
        }
    };
    if ticket_layout(&ticket, app, d.steam_id()).is_none() {
        log::line(&format!(
            "ownership ticket {app}: wrong app, account or size"
        ));
        log::ticket(log::ticket_kind::OWNERSHIP, EMPTY_TICKET);
        return None;
    }
    log::ticket(log::ticket_kind::OWNERSHIP, log::marker::TICKET_OK);
    Some(ticket)
}

/// Splits ticket and owner trailer.
pub fn split_owner(reply: &[u8]) -> Option<(&[u8], u64)> {
    let at = reply.len().checked_sub(8)?;
    let (ticket, owner) = reply.split_at(at);
    Some((ticket, u64::from_le_bytes(owner.try_into().ok()?)))
}

/// Owner per Steam; 0 when unknown.
pub fn app_owner(pipe: HSteamPipe, user: HSteamUser, app: u32) -> u64 {
    let Some(d) = daemon() else { return 0 };
    if let Some(&owner) = cache(&d).owners.get(&app) {
        return owner;
    }
    let flags = [ipc::ownership_flag::WITH_OWNER];
    let reply = match d.request_for(app, pipe, user, cmd::OWNERSHIP_TICKET, &flags) {
        Ok(reply) => reply,
        Err(e) => {
            note(&format!("owner of {app}"), &e);
            return 0;
        }
    };
    let Some((ticket, owner)) = split_owner(&reply) else {
        return 0;
    };
    if ticket_layout(ticket, app, d.steam_id()).is_none() {
        log::line(&format!("owner of {app}: ticket does not check out"));
        return 0;
    }
    if owner != 0 {
        cache(&d).owners.insert(app, owner);
    }
    owner
}

/// True only with a valid ticket.
pub fn owns(pipe: HSteamPipe, user: HSteamUser, app: u32) -> bool {
    let Some(d) = daemon() else { return false };
    if app == 0 {
        return false;
    }
    if let Some(&owned) = cache(&d).owned.get(&app) {
        return owned;
    }
    let owned = match d.request_for(app, pipe, user, cmd::OWNERSHIP_TICKET, &[]) {
        Ok(ticket) => {
            let valid = ticket_layout(&ticket, app, d.steam_id()).is_some();
            let outcome = if valid {
                log::marker::TICKET_OK
            } else {
                EMPTY_TICKET
            };
            log::ticket(log::ticket_kind::OWNERSHIP, outcome);
            valid
        }
        // Steam answered: not licensed.
        Err(Error::Failed(why)) => {
            log::line(&format!("app {app} not owned: {why}"));
            log::ticket(log::ticket_kind::OWNERSHIP, &format!("refused: {why}"));
            false
        }
        Err(e) => {
            note(&format!("ownership of {app}"), &e);
            log::ticket(log::ticket_kind::OWNERSHIP, &ownership_failure(&e));
            return false;
        }
    };
    cache(&d).owned.insert(app, owned);
    owned
}

/// The game's DLC list.
pub fn dlcs(pipe: HSteamPipe, user: HSteamUser) -> Option<Vec<Dlc>> {
    let d = daemon()?;
    if let Some(list) = &cache(&d).dlcs {
        return Some(list.clone());
    }
    let reply = d.request(pipe, user, cmd::DLC_LIST, &[]);
    let list = match reply.map(|b| Dlc::parse_list(&b)) {
        Ok(Some(list)) => list,
        Ok(None) => {
            note("DLC list", &Error::Malformed);
            return None;
        }
        Err(e) => {
            note("DLC list", &e);
            return None;
        }
    };
    cache(&d).dlcs = Some(list.clone());
    Some(list)
}

/// Owned, listed, content ready.
pub fn dlc_installed(pipe: HSteamPipe, user: HSteamUser, app: u32) -> bool {
    let usable = dlcs(pipe, user)
        .is_some_and(|list| list.iter().any(|dlc| dlc.app_id == app && dlc.usable()));
    usable && owns(pipe, user, app)
}

/// Earliest purchase; 0 when unknown.
pub fn purchase_time(pipe: HSteamPipe, user: HSteamUser, app: u32) -> u32 {
    let Some(d) = daemon() else { return 0 };
    if app == 0 {
        return 0;
    }
    if let Some(&time) = cache(&d).purchases.get(&app) {
        return time;
    }
    let reply = d.request_for(app, pipe, user, cmd::PURCHASE_TIME, &[]);
    let time = match reply.map(|b| ipc::Fields::new(&b).u32()) {
        Ok(Some(time)) => time,
        Ok(None) => {
            note("purchase time", &Error::Malformed);
            return 0;
        }
        Err(e) => {
            note(&format!("purchase time {app}"), &e);
            return 0;
        }
    };
    cache(&d).purchases.insert(app, time);
    time
}

/// The game's beta branches.
pub fn betas(pipe: HSteamPipe, user: HSteamUser) -> Option<Vec<Beta>> {
    let d = daemon()?;
    if let Some(list) = &cache(&d).betas {
        return Some(list.clone());
    }
    let reply = d.request(pipe, user, cmd::BETAS, &[]);
    let list = match reply.map(|b| Beta::parse_list(&b)) {
        Ok(Some(list)) => list,
        Ok(None) => {
            note("betas", &Error::Malformed);
            return None;
        }
        Err(e) => {
            note("betas", &e);
            return None;
        }
    };
    cache(&d).betas = Some(list.clone());
    Some(list)
}

/// Asks the daemon to switch branch.
pub fn set_beta(pipe: HSteamPipe, user: HSteamUser, name: &str) -> bool {
    let Some(d) = daemon() else { return false };
    let mut body = Vec::new();
    ipc::put_blob(&mut body, name.as_bytes());
    let result = d.request(pipe, user, cmd::SET_BETA, &body);
    // Manifest changed either way.
    let app = d.app_id();
    let mut c = cache(&d);
    c.betas = None;
    c.apps.remove(&app);
    drop(c);
    match result {
        Ok(_) => true,
        Err(e) => {
            note(&format!("set beta {name:?}"), &e);
            false
        }
    }
}

/// Enables or disables a DLC.
pub fn set_dlc(pipe: HSteamPipe, user: HSteamUser, dlc: u32, enable: bool) -> bool {
    let Some(d) = daemon() else { return false };
    let mut body = dlc.to_le_bytes().to_vec();
    body.push(u8::from(enable));
    let result = d.request(pipe, user, cmd::SET_DLC, &body);
    cache(&d).dlcs = None;
    match result {
        Ok(_) => true,
        Err(e) => {
            note(&format!("set DLC {dlc}"), &e);
            false
        }
    }
}

/// Install facts of `app`.
pub fn app_info(pipe: HSteamPipe, user: HSteamUser, app: u32) -> Option<AppInfo> {
    let d = daemon()?;
    if let Some(info) = cache(&d).apps.get(&app) {
        return Some(info.clone());
    }
    let reply = d.request_for(app, pipe, user, cmd::APP_INFO, &[]);
    let info = match reply.map(|b| AppInfo::parse(&b)) {
        Ok(Some(info)) => info,
        Ok(None) => {
            note("app info", &Error::Malformed);
            return None;
        }
        Err(e) => {
            note(&format!("app info {app}"), &e);
            return None;
        }
    };
    cache(&d).apps.insert(app, info.clone());
    Some(info)
}

fn session(pipe: HSteamPipe, user: HSteamUser) -> Option<(Instant, SessionInfo)> {
    let d = daemon()?;
    if let Some(found) = &cache(&d).session {
        return Some(found.clone());
    }
    let reply = d.request(pipe, user, cmd::SESSION_INFO, &[]);
    let info = match reply.map(|b| SessionInfo::parse(&b)) {
        Ok(Some(info)) => info,
        Ok(None) => {
            note("session info", &Error::Malformed);
            return None;
        }
        Err(e) => {
            note("session info", &e);
            return None;
        }
    };
    let found = (Instant::now(), info);
    cache(&d).session = Some(found.clone());
    Some(found)
}

/// Daemon time plus elapsed.
pub fn server_time(pipe: HSteamPipe, user: HSteamUser) -> u32 {
    session(pipe, user).map_or(0, |(at, info)| {
        let elapsed = u32::try_from(at.elapsed().as_secs()).unwrap_or(u32::MAX);
        info.server_time.saturating_add(elapsed)
    })
}

/// UI and game languages, cached.
pub fn languages(pipe: HSteamPipe, user: HSteamUser) -> Option<Languages> {
    let d = daemon()?;
    if let Some(found) = &cache(&d).languages {
        return Some(found.clone());
    }
    let reply = d.request(pipe, user, cmd::LANGUAGES, &[]);
    let found = match reply.map(|b| Languages::parse(&b)) {
        Ok(Some(found)) => found,
        Ok(None) => {
            note("languages", &Error::Malformed);
            return None;
        }
        Err(e) => {
            note("languages", &e);
            return None;
        }
    };
    cache(&d).languages = Some(found.clone());
    Some(found)
}

/// Logon country, else empty.
pub fn ip_country(pipe: HSteamPipe, user: HSteamUser) -> String {
    session(pipe, user)
        .map(|(_, info)| info.country)
        .unwrap_or_default()
}

/// `EResult` values used here.
pub mod eresult {
    pub const OK: i32 = 1;
    pub const FAIL: i32 = 2;
    pub const NO_CONNECTION: i32 = 3;
}

/// Turns a reply into an `EResult`.
pub fn encrypted_reply(reply: &ipc::Reply) -> (i32, Option<Vec<u8>>) {
    match reply {
        Ok(body) => match EncryptedTicket::parse(body) {
            Some(t) if t.eresult == eresult::OK && !t.ticket.is_empty() => {
                (eresult::OK, Some(t.ticket))
            }
            Some(t) if t.eresult == eresult::OK => (eresult::FAIL, None),
            Some(t) => (t.eresult, None),
            None => (eresult::FAIL, None),
        },
        Err(Error::Failed(_)) => (eresult::FAIL, None),
        Err(_) => (eresult::NO_CONNECTION, None),
    }
}

/// Keeps the last issued ticket.
pub fn store_encrypted(ticket: Vec<u8>) {
    if let Some(d) = daemon() {
        cache(&d).encrypted = Some(ticket);
    }
}

/// Last issued encrypted ticket.
pub fn encrypted_ticket() -> Option<Vec<u8>> {
    let d = daemon()?;
    cache(&d).encrypted.clone()
}

static STRINGS: LazyLock<Mutex<HashMap<String, &'static CStr>>> = LazyLock::new(Mutex::default);

/// Stable C string for `text`.
pub fn intern(text: &str) -> *const c_char {
    let mut strings = STRINGS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = strings.get(text) {
        return found.as_ptr();
    }
    let Ok(owned) = CString::new(text) else {
        return c"".as_ptr();
    };
    let leaked: &'static CStr = Box::leak(owned.into_boxed_c_str());
    strings.insert(text.to_owned(), leaked);
    leaked.as_ptr()
}

/// Copies with NUL; returns bytes written.
///
/// # Safety
/// `out` null or `cap` writable bytes.
pub unsafe fn copy_c_string(text: &str, out: *mut c_char, cap: usize) -> usize {
    if out.is_null() || cap == 0 {
        return 0;
    }
    let bytes = text.as_bytes();
    let n = bytes.len().min(cap - 1);
    // SAFETY: caller guarantees `cap` bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast::<u8>(), n);
        *out.add(n) = 0;
    }
    n + 1
}

#[cfg(test)]
#[path = "licensing_tests.rs"]
mod tests;
