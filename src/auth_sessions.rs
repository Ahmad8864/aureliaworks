//! `ISteamUser` auth sessions for peers' tickets.

use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::sync::{LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{HSteamPipe, HSteamUser, Slot};

use crate::auth_tickets::{VALIDATE_TICKET_RESPONSE, validate_response};
use crate::game_server;
use crate::guard::guard;
use crate::iface::{Iface, pipe_user};
use crate::ipc::{self, Error, PeerBegin, Push, TicketAuth};
use crate::licensing;
use crate::log;
use crate::state::state;

/// `EBeginAuthSessionResult` values used here.
pub mod begin_result {
    pub const OK: u32 = 0;
    pub const INVALID_TICKET: u32 = 1;
    pub const DUPLICATE_REQUEST: u32 = 2;
}

/// `EUserHasLicenseForAppResult` values.
pub mod license {
    pub const HAS: u32 = 0;
    pub const DOES_NOT_HAVE: u32 = 1;
    pub const NO_AUTH: u32 = 2;
}

/// `EAuthSessionResponse` OK.
const AUTH_RESPONSE_OK: u32 = 0;

/// One begun session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub pipe: HSteamPipe,
    pub user: HSteamUser,
    pub app_id: u32,
    /// Daemon verdict handle; 0 none.
    pub handle: u32,
    pub dlcs: Vec<u32>,
    /// Owner last reported to the game.
    pub owner: u64,
    /// Joined a server the old way.
    pub legacy: bool,
}

/// Server side or not, and peer.
type Key = (bool, u64);

static SESSIONS: LazyLock<Mutex<HashMap<Key, Session>>> = LazyLock::new(Mutex::default);

pub fn sessions() -> MutexGuard<'static, HashMap<Key, Session>> {
    SESSIONS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Result for the daemon's answer.
pub fn begin_outcome(reply: &Result<PeerBegin, Error>) -> u32 {
    match reply {
        Ok(begin) => begin.result,
        // No verifier: fail closed.
        Err(_) => begin_result::INVALID_TICKET,
    }
}

/// License answer from a session.
pub fn session_license(session: &Session, app: u32) -> u32 {
    if app == session.app_id || session.dlcs.contains(&app) {
        license::HAS
    } else {
        license::DOES_NOT_HAVE
    }
}

/// Callbacks of the old join path.
mod legacy {
    use super::AUTH_RESPONSE_OK;
    use crate::pack::Packed;

    pub const APPROVE: i32 = 201;
    pub const DENY: i32 = 202;
    pub const KICK: i32 = 203;
    /// Text buffer in the denial.
    const TEXT: usize = 128;

    /// `EDenyReason` for an auth response.
    pub fn reason(response: u32) -> u32 {
        match response {
            // No license, or expired.
            2 => 4,
            // VAC or publisher ban.
            3 | 9 => 5,
            // Logged in elsewhere.
            4 => 6,
            _ => 2,
        }
    }

    pub fn deny(steam_id: u64, reason: u32) -> Vec<u8> {
        Packed::new()
            .steam_id(steam_id)
            .u32(reason)
            .bytes(&[], TEXT)
            .finish()
    }

    /// Callback for Steam's answer.
    pub fn callback(steam_id: u64, response: u32, owner: u64) -> (i32, Vec<u8>) {
        let start = Packed::new().steam_id(steam_id);
        if response == AUTH_RESPONSE_OK {
            (APPROVE, start.steam_id(owner).finish())
        } else {
            (KICK, start.u32(reason(response)).finish())
        }
    }
}

/// Refuses a player before joining.
pub fn deny(pipe: HSteamPipe, steam_id: u64) {
    let data = legacy::deny(steam_id, legacy::reason(u32::MAX));
    state().post_callback(pipe, legacy::DENY, &data);
}

fn post_verdict(pipe: HSteamPipe, steam_id: u64, response: u32, owner: u64, old: bool) {
    if old {
        let (id, data) = legacy::callback(steam_id, response, owner);
        state().post_callback(pipe, id, &data);
        return;
    }
    let verdict = TicketAuth {
        handle: 0,
        steam_id,
        owner_steam_id: owner,
        game_id: 0,
        crc: 0,
        estate: 0,
        response,
    };
    state().post_callback(pipe, VALIDATE_TICKET_RESPONSE, &validate_response(&verdict));
}

/// # Safety
/// `data` null or `size` readable bytes.
unsafe fn begin(this: *mut Iface, data: *const c_void, size: c_int, steam_id: u64) -> u32 {
    let len = usize::try_from(size).unwrap_or(0);
    if data.is_null() || len == 0 || steam_id == 0 {
        return begin_result::INVALID_TICKET;
    }
    // SAFETY: caller passes `size` bytes.
    let ticket = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) };
    let (pipe, user) = pipe_user(this);
    begin_with(
        pipe,
        user,
        ticket,
        steam_id,
        game_server::is_server(this),
        false,
    )
}

/// Old join path on a server.
pub fn begin_legacy(pipe: HSteamPipe, user: HSteamUser, ticket: &[u8], steam_id: u64) -> u32 {
    begin_with(pipe, user, ticket, steam_id, true, true)
}

fn begin_with(
    pipe: HSteamPipe,
    user: HSteamUser,
    ticket: &[u8],
    steam_id: u64,
    server: bool,
    legacy: bool,
) -> u32 {
    let key = (server, steam_id);
    if sessions().contains_key(&key) {
        return begin_result::DUPLICATE_REQUEST;
    }
    let reply = if server {
        game_server::begin_auth(pipe, user, steam_id, ticket)
    } else {
        ipc::begin_auth_session(pipe, user, steam_id, ticket)
    };
    let result = begin_outcome(&reply);
    match &reply {
        Err(e) => log::line(&format!("BeginAuthSession {steam_id}: {e}")),
        Ok(b) => log::line(&format!(
            "BeginAuthSession {steam_id}: result {result}, listed {}",
            b.handle != 0
        )),
    }
    let Ok(begun) = reply else { return result };
    if result != begin_result::OK {
        return result;
    }
    let session = Session {
        pipe,
        user,
        app_id: licensing::app_id(),
        handle: begun.handle,
        dlcs: begun.dlcs,
        owner: steam_id,
        legacy,
    };
    sessions().insert(key, session);
    if server {
        game_server::player_joined(steam_id);
    }
    // Local check passed; Steam may revoke.
    post_verdict(pipe, steam_id, AUTH_RESPONSE_OK, steam_id, legacy);
    result
}

extern "C" fn begin_auth_session(
    this: *mut Iface,
    data: *const c_void,
    size: c_int,
    steam_id: u64,
) -> u32 {
    guard("BeginAuthSession", begin_result::INVALID_TICKET, || {
        // SAFETY: forwarded caller contract.
        unsafe { begin(this, data, size, steam_id) }
    })
}

extern "C" fn end_auth_session(this: *mut Iface, steam_id: u64) {
    guard("EndAuthSession", (), || {
        let (pipe, user) = pipe_user(this);
        if game_server::is_server(this) {
            end_server(pipe, user, steam_id);
        } else if sessions().remove(&(false, steam_id)).is_some() {
            ipc::end_auth_session(pipe, user, steam_id);
        }
    })
}

/// Ends a player's session; false if none.
pub fn end_server(pipe: HSteamPipe, user: HSteamUser, steam_id: u64) -> bool {
    let known = sessions().remove(&(true, steam_id)).is_some();
    if known {
        game_server::player_left(steam_id);
        game_server::end_auth(pipe, user, steam_id);
    }
    known
}

/// Server session gone, players with it.
pub fn forget_server() {
    let gone: Vec<u64> = {
        let mut map = sessions();
        let gone = map.keys().filter(|k| k.0).map(|k| k.1).collect();
        map.retain(|key, _| !key.0);
        gone
    };
    for steam_id in gone {
        game_server::player_left(steam_id);
    }
}

extern "C" fn user_has_license_for_app(this: *mut Iface, steam_id: u64, app: u32) -> u32 {
    guard("UserHasLicenseForApp", license::NO_AUTH, || {
        let server = game_server::is_server(this);
        if let Some(session) = sessions().get(&(server, steam_id)) {
            return session_license(session, app);
        }
        if server {
            return license::NO_AUTH;
        }
        let me = licensing::steam_id();
        if me == 0 || steam_id != me {
            return license::NO_AUTH;
        }
        let (pipe, user) = pipe_user(this);
        if licensing::owns(pipe, user, app) {
            license::HAS
        } else {
            license::DOES_NOT_HAVE
        }
    })
}

/// Steam's verdicts on peer tickets.
pub fn deliver(pushes: &[Push]) {
    for push in pushes {
        let Push::TicketAuth(verdict) = *push else {
            continue;
        };
        if verdict.handle == 0 {
            continue;
        }
        let mut map = sessions();
        let Some((&key, session)) = map.iter_mut().find(|(_, s)| s.handle == verdict.handle) else {
            continue;
        };
        let peer = key.1;
        let owner = match verdict.owner_steam_id {
            0 => peer,
            owner => owner,
        };
        if verdict.response != AUTH_RESPONSE_OK {
            // Steam ended it; tell the game.
            let ended = map.remove(&key).expect("found above");
            drop(map);
            post_verdict(ended.pipe, peer, verdict.response, owner, ended.legacy);
            if key.0 {
                game_server::player_left(peer);
                game_server::end_auth(ended.pipe, ended.user, peer);
            } else {
                ipc::end_auth_session(ended.pipe, ended.user, peer);
            }
        } else if owner != session.owner {
            session.owner = owner;
            let (pipe, legacy) = (session.pipe, session.legacy);
            drop(map);
            post_verdict(pipe, peer, AUTH_RESPONSE_OK, owner, legacy);
        }
    }
}

/// Implemented session slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "BeginAuthSession" => begin_auth_session as Slot,
        "EndAuthSession" => end_auth_session as Slot,
        "UserHasLicenseForApp" => user_has_license_for_app as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
#[path = "auth_sessions_tests.rs"]
mod tests;
