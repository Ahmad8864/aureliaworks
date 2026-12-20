//! `ISteamGameServerStats`: players' stats for servers.
//!
//! Writes need the daemon's switch.

use std::collections::HashMap;
use std::ffi::c_char;
use std::sync::{LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{Slot, SteamApiCall};

use crate::game_server::{GAME_SERVER, body, op};
use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user};
use crate::ipc::{self, Error, Reply, StatsSnapshot, StoreReply};
use crate::licensing::eresult;
use crate::log;
use crate::pack::Packed;
use crate::stats::{self, Own};

/// `GSStatsReceived_t` callback ID.
const RECEIVED: i32 = 1800;
/// `GSStatsStored_t` callback ID.
const STORED: i32 = 1801;

static PLAYERS: LazyLock<Mutex<HashMap<u64, Own>>> = LazyLock::new(Mutex::default);

fn players() -> MutexGuard<'static, HashMap<u64, Own>> {
    PLAYERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Drops everything with the session.
pub fn forget() {
    players().clear();
}

/// Both result structs look alike.
fn result_bytes(result: i32, steam_id: u64) -> Vec<u8> {
    Packed::new().i32(result).steam_id(steam_id).finish()
}

fn failure(reply: &Reply) -> i32 {
    match reply {
        Ok(_) | Err(Error::Failed(_)) => eresult::FAIL,
        Err(_) => eresult::NO_CONNECTION,
    }
}

extern "C" fn request_user_stats(this: *mut Iface, steam_id: u64) -> SteamApiCall {
    guard("RequestUserStats", 0, || {
        let (pipe, user) = pipe_user(this);
        let request = body(op::USER_STATS, &steam_id.to_le_bytes());
        let build = move |reply: &Reply| {
            let parsed = reply.as_ref().ok().and_then(|b| StatsSnapshot::parse(b));
            let result = match parsed {
                Some(snap) => {
                    let result = snap.eresult;
                    if result == eresult::OK {
                        players().insert(steam_id, Own::new(snap));
                    }
                    result
                }
                None => failure(reply),
            };
            result_bytes(result, steam_id)
        };
        ipc::api_call(pipe, user, GAME_SERVER, &request, RECEIVED, build)
    })
}

fn name_of(ptr: *const c_char) -> Option<String> {
    // SAFETY: caller passes a C string.
    unsafe { iface::c_str(ptr) }
}

/// Writes a value the player has.
fn read<T>(
    what: &str,
    steam_id: u64,
    name: *const c_char,
    out: *mut T,
    get: impl FnOnce(&StatsSnapshot, &str) -> Option<T>,
) -> bool {
    guard(what, false, || {
        let Some(name) = name_of(name) else {
            return false;
        };
        let value = players().get(&steam_id).and_then(|p| get(&p.snap, &name));
        let Some(value) = value else { return false };
        if !out.is_null() {
            // SAFETY: caller passes valid pointer.
            unsafe { out.write(value) };
        }
        true
    })
}

fn edit(
    what: &str,
    steam_id: u64,
    name: *const c_char,
    change: impl FnOnce(&mut Own, &str) -> bool,
) -> bool {
    guard(what, false, || {
        let Some(name) = name_of(name) else {
            return false;
        };
        let mut players = players();
        let Some(player) = players.get_mut(&steam_id) else {
            return false;
        };
        if !player.snap.writes {
            log::once(
                "gs-stats:no-writes",
                "server stats refused: stats writes are off",
            );
            return false;
        }
        change(player, &name)
    })
}

extern "C" fn get_i32(_: *mut Iface, id: u64, name: *const c_char, out: *mut i32) -> bool {
    read("GetUserStat", id, name, out, stats::stat_i32)
}

extern "C" fn get_f32(_: *mut Iface, id: u64, name: *const c_char, out: *mut f32) -> bool {
    read("GetUserStat", id, name, out, stats::stat_f32)
}

extern "C" fn get_achievement(_: *mut Iface, id: u64, name: *const c_char, out: *mut bool) -> bool {
    read("GetUserAchievement", id, name, out, |snap, name| {
        stats::achieved(snap, name).map(|(done, _)| done)
    })
}

extern "C" fn set_i32(_: *mut Iface, id: u64, name: *const c_char, value: i32) -> bool {
    edit("SetUserStat", id, name, |p, name| p.set_i32(name, value))
}

extern "C" fn set_f32(_: *mut Iface, id: u64, name: *const c_char, value: f32) -> bool {
    edit("SetUserStat", id, name, |p, name| p.set_f32(name, value))
}

extern "C" fn set_achievement(_: *mut Iface, id: u64, name: *const c_char) -> bool {
    edit("SetUserAchievement", id, name, |p, name| {
        p.set_achieved(name, true, stats::now())
    })
}

extern "C" fn clear_achievement(_: *mut Iface, id: u64, name: *const c_char) -> bool {
    edit("ClearUserAchievement", id, name, |p, name| {
        p.set_achieved(name, false, stats::now())
    })
}

extern "C" fn store_user_stats(this: *mut Iface, steam_id: u64) -> SteamApiCall {
    guard("StoreUserStats", 0, || {
        let (pipe, user) = pipe_user(this);
        let (crc, sent) = players()
            .get(&steam_id)
            .map(|p| (p.snap.crc, p.changes()))
            .unwrap_or_default();
        // Unknown players are refused there.
        let mut rest = steam_id.to_le_bytes().to_vec();
        rest.extend_from_slice(&ipc::store_payload(crc, false, &sent));
        let build = move |reply: &Reply| {
            let parsed = reply.as_ref().ok().and_then(|b| StoreReply::parse(b));
            let result = match parsed {
                Some(stored) => {
                    if let Some(player) = players().get_mut(&steam_id) {
                        player.stored(&stored, &sent);
                    }
                    stored.eresult
                }
                None => failure(reply),
            };
            result_bytes(result, steam_id)
        };
        let request = body(op::STORE_STATS, &rest);
        ipc::api_call(pipe, user, GAME_SERVER, &request, STORED, build)
    })
}

/// Implemented stats slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "RequestUserStats" => request_user_stats as Slot,
        "GetUserStatInt32" => get_i32 as Slot,
        "GetUserStatFloat" => get_f32 as Slot,
        "GetUserAchievement" => get_achievement as Slot,
        "SetUserStatInt32" => set_i32 as Slot,
        "SetUserStatFloat" => set_f32 as Slot,
        "SetUserAchievement" => set_achievement as Slot,
        "ClearUserAchievement" => clear_achievement as Slot,
        "StoreUserStats" => store_user_stats as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_and_unknown_players() {
        assert_eq!(result_bytes(1, 2).len(), 12);
        let mut out = 5i32;
        let this = std::ptr::null_mut();
        assert!(!get_i32(this, 1, c"kills".as_ptr(), &mut out));
        assert!(!set_i32(this, 1, c"kills".as_ptr(), 3));
        assert_eq!(out, 5);
    }
}
