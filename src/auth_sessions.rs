//! `ISteamUser` auth sessions for peers' tickets.

use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::sync::{LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{HSteamPipe, HSteamUser, Slot};

use crate::auth_tickets::{VALIDATE_TICKET_RESPONSE, validate_response};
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
}

/// Peer SteamID to session.
static SESSIONS: LazyLock<Mutex<HashMap<u64, Session>>> = LazyLock::new(Mutex::default);

pub fn sessions() -> MutexGuard<'static, HashMap<u64, Session>> {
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

fn post_verdict(pipe: HSteamPipe, steam_id: u64, response: u32, owner: u64) {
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
    let (pipe, user) = pipe_user(this);
    let len = usize::try_from(size).unwrap_or(0);
    if data.is_null() || len == 0 || steam_id == 0 {
        return begin_result::INVALID_TICKET;
    }
    if sessions().contains_key(&steam_id) {
        return begin_result::DUPLICATE_REQUEST;
    }
    // SAFETY: caller passes `size` bytes.
    let ticket = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) };
    let reply = ipc::begin_auth_session(pipe, user, steam_id, ticket);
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
    };
    sessions().insert(steam_id, session);
    // Local check passed; Steam may revoke.
    post_verdict(pipe, steam_id, AUTH_RESPONSE_OK, steam_id);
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
        if sessions().remove(&steam_id).is_some() {
            ipc::end_auth_session(pipe, user, steam_id);
        }
    })
}

extern "C" fn user_has_license_for_app(this: *mut Iface, steam_id: u64, app: u32) -> u32 {
    guard("UserHasLicenseForApp", license::NO_AUTH, || {
        if let Some(session) = sessions().get(&steam_id) {
            return session_license(session, app);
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
        let Some((&peer, session)) = map.iter_mut().find(|(_, s)| s.handle == verdict.handle)
        else {
            continue;
        };
        let owner = match verdict.owner_steam_id {
            0 => peer,
            owner => owner,
        };
        if verdict.response != AUTH_RESPONSE_OK {
            // Steam ended it; tell the game.
            let ended = map.remove(&peer).expect("found above");
            drop(map);
            post_verdict(ended.pipe, peer, verdict.response, owner);
            ipc::end_auth_session(ended.pipe, ended.user, peer);
        } else if owner != session.owner {
            session.owner = owner;
            let pipe = session.pipe;
            drop(map);
            post_verdict(pipe, peer, AUTH_RESPONSE_OK, owner);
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
