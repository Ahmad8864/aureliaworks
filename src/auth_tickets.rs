//! `ISteamUser` auth session tickets.

use std::collections::{HashMap, VecDeque};
use std::ffi::{c_char, c_int, c_void};
use std::sync::{LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{HSteamPipe, HSteamUser, Slot};

use crate::game_server;
use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user};
use crate::ipc::{self, AuthTicket, Error, Push, TicketAuth};
use crate::licensing::eresult;
use crate::log;
use crate::state::state;

/// `GetAuthSessionTicketResponse_t` callback ID.
pub const SESSION_TICKET_RESPONSE: i32 = 163;
/// `GetTicketForWebApiResponse_t` callback ID.
pub const WEB_API_TICKET_RESPONSE: i32 = 168;
/// `ValidateAuthTicketResponse_t` callback ID.
pub const VALIDATE_TICKET_RESPONSE: i32 = 143;
/// Web API ticket buffer size.
pub const WEB_API_TICKET_MAX: usize = 2560;
/// `k_HAuthTicketInvalid`.
pub const INVALID_TICKET: u32 = 0;
/// EAuthSessionResponse OK.
const AUTH_RESPONSE_OK: u32 = 0;

/// Live handles and their pipes.
static TICKETS: LazyLock<Mutex<HashMap<u32, HSteamPipe>>> = LazyLock::new(Mutex::default);

fn tickets() -> MutexGuard<'static, HashMap<u32, HSteamPipe>> {
    TICKETS.lock().unwrap_or_else(|e| e.into_inner())
}

/// `GetAuthSessionTicketResponse_t` bytes.
pub fn session_response(handle: u32, result: i32) -> Vec<u8> {
    let mut out = handle.to_le_bytes().to_vec();
    out.extend_from_slice(&result.to_le_bytes());
    out
}

/// `GetTicketForWebApiResponse_t` bytes.
pub fn web_api_response(handle: u32, result: i32, ticket: &[u8]) -> Vec<u8> {
    let ticket = if result == eresult::OK { ticket } else { &[] };
    let mut out = session_response(handle, result);
    let len = i32::try_from(ticket.len()).unwrap_or(0);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(ticket);
    out.resize(12 + WEB_API_TICKET_MAX, 0);
    out
}

/// `ValidateAuthTicketResponse_t` bytes.
pub fn validate_response(verdict: &TicketAuth) -> Vec<u8> {
    let mut out = verdict.steam_id.to_le_bytes().to_vec();
    out.extend_from_slice(&verdict.response.to_le_bytes());
    out.extend_from_slice(&verdict.owner_steam_id.to_le_bytes());
    out
}

/// `EResult` for a failed request.
pub fn error_result(e: &Error) -> i32 {
    match e {
        Error::Failed(_) | Error::Malformed | Error::Unsupported | Error::Refused(_) => {
            eresult::FAIL
        }
        Error::Unreachable(_) | Error::NoSession | Error::Disconnected | Error::Timeout => {
            eresult::NO_CONNECTION
        }
    }
}

/// Handle and result to report.
pub fn outcome(reply: &Result<AuthTicket, Error>, fits: impl Fn(usize) -> bool) -> (u32, i32) {
    match reply {
        Ok(t) if t.handle == INVALID_TICKET || t.ticket.is_empty() => {
            (INVALID_TICKET, eresult::FAIL)
        }
        Ok(t) if !fits(t.ticket.len()) => (INVALID_TICKET, eresult::FAIL),
        // Unacknowledged: Steam never confirmed.
        Ok(t) if !t.acknowledged => (t.handle, eresult::FAIL),
        Ok(t) => (t.handle, eresult::OK),
        Err(e) => (INVALID_TICKET, error_result(e)),
    }
}

/// Cancel at the daemon, forget locally.
fn drop_ticket(pipe: HSteamPipe, user: HSteamUser, handle: u32) -> bool {
    tickets().remove(&handle);
    if game_server::is_server_ticket(handle) {
        return game_server::cancel_ticket(pipe, user, handle);
    }
    handle != INVALID_TICKET && ipc::cancel_auth_ticket(pipe, user, handle)
}

fn note(what: &str, reply: &Result<AuthTicket, Error>) {
    if let Err(e) = reply {
        log::line(&format!("{what}: {e}"));
    }
}

/// # Safety
/// Pointers null or valid for `max`.
unsafe fn session_ticket(this: *mut Iface, out: *mut c_void, max: c_int, written: *mut u32) -> u32 {
    let (pipe, user) = pipe_user(this);
    if !written.is_null() {
        // SAFETY: caller passes valid pointer.
        unsafe { *written = 0 };
    }
    let cap = usize::try_from(max).unwrap_or(0);
    let reply = if game_server::is_server(this) {
        game_server::create_ticket(pipe, user)
    } else {
        ipc::create_auth_ticket(pipe, user, None, false)
    };
    note("GetAuthSessionTicket", &reply);
    let (handle, result) = outcome(&reply, |len| !out.is_null() && len <= cap);
    log::ticket(
        log::ticket_kind::AUTH_SESSION,
        &log::eresult_outcome(result),
    );
    if let Ok(t) = &reply {
        if handle == INVALID_TICKET {
            // Built but unusable here.
            drop_ticket(pipe, user, t.handle);
        } else {
            // SAFETY: `cap` bytes are writable.
            unsafe { std::ptr::copy_nonoverlapping(t.ticket.as_ptr(), out.cast(), t.ticket.len()) };
            if !written.is_null() {
                // SAFETY: caller passes valid pointer.
                unsafe { *written = u32::try_from(t.ticket.len()).unwrap_or(0) };
            }
            tickets().insert(handle, pipe);
        }
    }
    let data = session_response(handle, result);
    state().post_callback(pipe, SESSION_TICKET_RESPONSE, &data);
    handle
}

extern "C" fn get_auth_session_ticket(
    this: *mut Iface,
    out: *mut c_void,
    max: c_int,
    written: *mut u32,
    _identity: *const c_void,
) -> u32 {
    guard("GetAuthSessionTicket", INVALID_TICKET, || {
        // SAFETY: forwarded caller contract.
        unsafe { session_ticket(this, out, max, written) }
    })
}

extern "C" fn get_auth_ticket_for_web_api(this: *mut Iface, identity: *const c_char) -> u32 {
    guard("GetAuthTicketForWebApi", INVALID_TICKET, || {
        let (pipe, user) = pipe_user(this);
        // SAFETY: caller passes a C string.
        let identity = unsafe { iface::c_str(identity) };
        let reply = ipc::create_auth_ticket(pipe, user, identity.as_deref(), true);
        note("GetAuthTicketForWebApi", &reply);
        let (handle, result) = outcome(&reply, |len| len <= WEB_API_TICKET_MAX);
        log::ticket(log::ticket_kind::WEB_API, &log::eresult_outcome(result));
        let ticket = match &reply {
            Ok(t) if handle == INVALID_TICKET => {
                drop_ticket(pipe, user, t.handle);
                &[][..]
            }
            Ok(t) => {
                tickets().insert(handle, pipe);
                &t.ticket[..]
            }
            Err(_) => &[][..],
        };
        let data = web_api_response(handle, result, ticket);
        state().post_callback(pipe, WEB_API_TICKET_RESPONSE, &data);
        handle
    })
}

extern "C" fn cancel_auth_ticket(this: *mut Iface, handle: u32) {
    guard("CancelAuthTicket", (), || {
        let (pipe, user) = pipe_user(this);
        // Only tickets we handed out.
        if tickets().contains_key(&handle) {
            drop_ticket(pipe, user, handle);
        }
    })
}

/// Most old-style connections kept.
const MAX_CONNECTIONS: usize = 16;

/// Server address and its ticket.
type Connection = ((u32, u16), u32);

static CONNECTIONS: Mutex<VecDeque<Connection>> = Mutex::new(VecDeque::new());

fn connections() -> MutexGuard<'static, VecDeque<Connection>> {
    CONNECTIONS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Notes a connection; returns dropped tickets.
fn note_connection(list: &mut VecDeque<Connection>, server: (u32, u16), handle: u32) -> Vec<u32> {
    let mut dropped = end_connection(list, server);
    list.push_back((server, handle));
    while list.len() > MAX_CONNECTIONS {
        dropped.extend(list.pop_front().map(|c| c.1));
    }
    dropped
}

/// Forgets a server; returns its tickets.
fn end_connection(list: &mut VecDeque<Connection>, server: (u32, u16)) -> Vec<u32> {
    let (gone, kept) = list.drain(..).partition(|c| c.0 == server);
    *list = kept;
    let gone: VecDeque<Connection> = gone;
    gone.into_iter().map(|c| c.1).collect()
}

/// Old auth path: a session ticket.
extern "C" fn initiate_connection(
    this: *mut Iface,
    out: *mut c_void,
    max: c_int,
    _server: u64,
    ip: u32,
    port: u16,
    _secure: bool,
) -> c_int {
    guard("InitiateGameConnection", 0, || {
        let (pipe, user) = pipe_user(this);
        let cap = usize::try_from(max).unwrap_or(0);
        let reply = ipc::create_auth_ticket(pipe, user, None, false);
        note("InitiateGameConnection", &reply);
        let (handle, result) = outcome(&reply, |len| !out.is_null() && len <= cap);
        log::ticket(
            log::ticket_kind::AUTH_SESSION,
            &log::eresult_outcome(result),
        );
        let Ok(t) = &reply else { return 0 };
        if handle == INVALID_TICKET {
            drop_ticket(pipe, user, t.handle);
            return 0;
        }
        // SAFETY: `cap` bytes are writable.
        unsafe { std::ptr::copy_nonoverlapping(t.ticket.as_ptr(), out.cast(), t.ticket.len()) };
        tickets().insert(handle, pipe);
        let dropped = note_connection(&mut connections(), (ip, port), handle);
        for old in dropped {
            drop_ticket(pipe, user, old);
        }
        c_int::try_from(t.ticket.len()).unwrap_or(0)
    })
}

/// Version 009 also names the game.
#[allow(clippy::too_many_arguments)]
extern "C" fn initiate_connection_v009(
    this: *mut Iface,
    out: *mut c_void,
    max: c_int,
    server: u64,
    _game: u64,
    ip: u32,
    port: u16,
    secure: bool,
) -> c_int {
    initiate_connection(this, out, max, server, ip, port, secure)
}

extern "C" fn terminate_connection(this: *mut Iface, ip: u32, port: u16) {
    guard("TerminateGameConnection", (), || {
        let (pipe, user) = pipe_user(this);
        let dropped = end_connection(&mut connections(), (ip, port));
        for old in dropped {
            drop_ticket(pipe, user, old);
        }
    })
}

/// Queue callbacks for daemon verdicts.
pub fn deliver(pushes: &[Push]) {
    for push in pushes {
        let Push::TicketAuth(verdict) = *push else {
            continue;
        };
        let pipe = {
            let mut map = tickets();
            let pipe = map.get(&verdict.handle).copied();
            // Steam dropped a rejected ticket.
            if verdict.response != AUTH_RESPONSE_OK {
                map.remove(&verdict.handle);
            }
            pipe
        };
        let Some(pipe) = pipe else { continue };
        let data = validate_response(&verdict);
        state().post_callback(pipe, VALIDATE_TICKET_RESPONSE, &data);
    }
}

/// Slots a game server shares.
pub fn server_method(name: &str) -> Option<Slot> {
    matches!(name, "GetAuthSessionTicket" | "CancelAuthTicket")
        .then(|| method("", name))
        .flatten()
}

/// Implemented ticket slot by name.
pub fn method(version: &str, name: &str) -> Option<Slot> {
    let slot = match name {
        "GetAuthSessionTicket" => get_auth_session_ticket as Slot,
        "GetAuthTicketForWebApi" => get_auth_ticket_for_web_api as Slot,
        "CancelAuthTicket" => cancel_auth_ticket as Slot,
        "InitiateGameConnection" => {
            if version == "SteamUser009" {
                initiate_connection_v009 as Slot
            } else {
                initiate_connection as Slot
            }
        }
        "TerminateGameConnection" => terminate_connection as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
#[path = "auth_tickets_tests.rs"]
mod tests;
