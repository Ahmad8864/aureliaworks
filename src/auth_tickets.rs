//! `ISteamUser` auth session tickets.

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void};
use std::sync::{LazyLock, Mutex, MutexGuard};

use aurelia_steamworks_abi::{HSteamPipe, HSteamUser, Slot};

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
    let reply = ipc::create_auth_ticket(pipe, user, None, false);
    note("GetAuthSessionTicket", &reply);
    let (handle, result) = outcome(&reply, |len| !out.is_null() && len <= cap);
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

/// Queue callbacks for daemon verdicts.
pub fn deliver(pushes: Vec<Push>) {
    for push in pushes {
        let Push::TicketAuth(verdict) = push else {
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

/// Drain pushes from the connection.
pub fn pump() {
    if let Some(daemon) = ipc::current() {
        let pushes = daemon.take_pushes();
        if !pushes.is_empty() {
            deliver(pushes);
        }
    }
}

/// Implemented ticket slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "GetAuthSessionTicket" => get_auth_session_ticket as Slot,
        "GetAuthTicketForWebApi" => get_auth_ticket_for_web_api as Slot,
        "CancelAuthTicket" => cancel_auth_ticket as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
#[path = "auth_tickets_tests.rs"]
mod tests;
