//! `ISteamMatchmaking` lobby methods.

use std::ffi::{c_char, c_int, c_void};

use aureliaworks_abi::{Slot, SteamApiCall};

use crate::favorites::{self, Server};
use crate::guard::guard;
use crate::iface::{Iface, c_str, pipe_user};
use crate::lobbies::{self, GameServer, filter};
use crate::stubs::SteamIdRet;

fn sid(id: u64) -> SteamIdRet {
    SteamIdRet(id.to_le_bytes())
}

/// # Safety
/// Null or a C string.
unsafe fn text(ptr: *const c_char) -> String {
    // SAFETY: forwarded caller contract.
    unsafe { c_str(ptr) }.unwrap_or_default()
}

extern "C" fn request_list(this: *mut Iface) -> SteamApiCall {
    guard("RequestLobbyList", lobbies::NO_CALL, || {
        let (pipe, user) = pipe_user(this);
        lobbies::request_list(pipe, user)
    })
}

extern "C" fn string_filter(_: *mut Iface, key: *const c_char, value: *const c_char, cmp: c_int) {
    guard("AddRequestLobbyListStringFilter", (), || {
        // SAFETY: caller passes C strings.
        let (key, value) = unsafe { (text(key), text(value)) };
        lobbies::add_filter(&key, &value, cmp, filter::STRING);
    })
}

extern "C" fn numerical_filter(_: *mut Iface, key: *const c_char, value: c_int, cmp: c_int) {
    guard("AddRequestLobbyListNumericalFilter", (), || {
        // SAFETY: caller passes a C string.
        let key = unsafe { text(key) };
        lobbies::add_filter(&key, &value.to_string(), cmp, filter::NUMERICAL);
    })
}

extern "C" fn near_filter(_: *mut Iface, key: *const c_char, value: c_int) {
    guard("AddRequestLobbyListNearValueFilter", (), || {
        // SAFETY: caller passes a C string.
        let key = unsafe { text(key) };
        lobbies::add_filter(&key, &value.to_string(), 0, filter::NEAR);
    })
}

extern "C" fn slots_filter(_: *mut Iface, slots: c_int) {
    guard("AddRequestLobbyListFilterSlotsAvailable", (), || {
        lobbies::add_filter("", &slots.to_string(), 0, filter::SLOTS);
    })
}

extern "C" fn distance_filter(_: *mut Iface, distance: c_int) {
    guard("AddRequestLobbyListDistanceFilter", (), || {
        lobbies::add_filter("", &distance.to_string(), 0, filter::DISTANCE);
    })
}

extern "C" fn result_count(_: *mut Iface, count: c_int) {
    guard("AddRequestLobbyListResultCountFilter", (), || {
        lobbies::set_result_count(count);
    })
}

extern "C" fn lobby_by_index(_: *mut Iface, index: c_int) -> SteamIdRet {
    guard("GetLobbyByIndex", sid(0), || {
        sid(usize::try_from(index).map_or(0, lobbies::listed))
    })
}

extern "C" fn create(this: *mut Iface, lobby_type: c_int, max: c_int) -> SteamApiCall {
    guard("CreateLobby", lobbies::NO_CALL, || {
        let (pipe, user) = pipe_user(this);
        lobbies::create(pipe, user, lobby_type, max)
    })
}

extern "C" fn join(this: *mut Iface, lobby: u64) -> SteamApiCall {
    guard("JoinLobby", lobbies::NO_CALL, || {
        let (pipe, user) = pipe_user(this);
        lobbies::join(pipe, user, lobby)
    })
}

extern "C" fn leave(this: *mut Iface, lobby: u64) {
    guard("LeaveLobby", (), || {
        let (pipe, user) = pipe_user(this);
        lobbies::leave(pipe, user, lobby);
    })
}

extern "C" fn member_count(_: *mut Iface, lobby: u64) -> c_int {
    guard("GetNumLobbyMembers", 0, || {
        c_int::try_from(lobbies::member_count(lobby)).unwrap_or(0)
    })
}

extern "C" fn member_by_index(_: *mut Iface, lobby: u64, index: c_int) -> SteamIdRet {
    guard("GetLobbyMemberByIndex", sid(0), || {
        sid(usize::try_from(index).map_or(0, |i| lobbies::member_at(lobby, i)))
    })
}

extern "C" fn get_data(_: *mut Iface, lobby: u64, key: *const c_char) -> *const c_char {
    guard("GetLobbyData", c"".as_ptr(), || {
        // SAFETY: caller passes a C string.
        let key = unsafe { text(key) };
        lobbies::hand_out(&lobbies::data(lobby, &key).unwrap_or_default())
    })
}

extern "C" fn set_data(
    this: *mut Iface,
    lobby: u64,
    key: *const c_char,
    value: *const c_char,
) -> bool {
    guard("SetLobbyData", false, || {
        let (pipe, user) = pipe_user(this);
        // SAFETY: caller passes C strings.
        let (key, value) = unsafe { (text(key), text(value)) };
        lobbies::edit_lobby(pipe, user, lobby, |l| {
            lobbies::set(&mut l.data, &key, Some(&value));
        })
    })
}

extern "C" fn delete_data(this: *mut Iface, lobby: u64, key: *const c_char) -> bool {
    guard("DeleteLobbyData", false, || {
        let (pipe, user) = pipe_user(this);
        // SAFETY: caller passes a C string.
        let key = unsafe { text(key) };
        lobbies::edit_lobby(pipe, user, lobby, |l| lobbies::set(&mut l.data, &key, None))
    })
}

extern "C" fn data_count(_: *mut Iface, lobby: u64) -> c_int {
    guard("GetLobbyDataCount", 0, || {
        lobbies::lobby(lobby).map_or(0, |l| c_int::try_from(l.data.len()).unwrap_or(0))
    })
}

extern "C" fn data_by_index(
    _: *mut Iface,
    lobby: u64,
    index: c_int,
    key: *mut c_char,
    key_cap: c_int,
    value: *mut c_char,
    value_cap: c_int,
) -> bool {
    guard("GetLobbyDataByIndex", false, || {
        let Some(l) = lobbies::lobby(lobby) else {
            return false;
        };
        let Some((k, v)) = usize::try_from(index).ok().and_then(|i| l.data.get(i)) else {
            return false;
        };
        let cap = |c: c_int| usize::try_from(c).unwrap_or(0);
        // SAFETY: caller passes buffers of `cap`.
        unsafe {
            crate::licensing::copy_c_string(k, key, cap(key_cap));
            crate::licensing::copy_c_string(v, value, cap(value_cap));
        }
        true
    })
}

extern "C" fn get_member_data(
    _: *mut Iface,
    lobby: u64,
    member: u64,
    key: *const c_char,
) -> *const c_char {
    guard("GetLobbyMemberData", c"".as_ptr(), || {
        // SAFETY: caller passes a C string.
        let key = unsafe { text(key) };
        let value = lobbies::member_data(lobby, member, &key).unwrap_or_default();
        lobbies::hand_out(&value)
    })
}

extern "C" fn set_member_data(
    this: *mut Iface,
    lobby: u64,
    key: *const c_char,
    value: *const c_char,
) {
    guard("SetLobbyMemberData", (), || {
        let (pipe, user) = pipe_user(this);
        // SAFETY: caller passes C strings.
        let (key, value) = unsafe { (text(key), text(value)) };
        lobbies::set_member_data(pipe, user, lobby, &key, &value);
    })
}

extern "C" fn send_chat(this: *mut Iface, lobby: u64, body: *const c_void, len: c_int) -> bool {
    guard("SendLobbyChatMsg", false, || {
        let (pipe, user) = pipe_user(this);
        let Ok(len) = usize::try_from(len) else {
            return false;
        };
        if body.is_null() || len == 0 || len > 4096 {
            return false;
        }
        // SAFETY: caller passes `len` bytes.
        let bytes = unsafe { std::slice::from_raw_parts(body.cast::<u8>(), len) };
        lobbies::send_chat(pipe, user, lobby, bytes)
    })
}

extern "C" fn chat_entry(
    _: *mut Iface,
    lobby: u64,
    chat_id: c_int,
    sender: *mut SteamIdRet,
    out: *mut c_void,
    cap: c_int,
    kind: *mut c_int,
) -> c_int {
    guard("GetLobbyChatEntry", 0, || {
        let entry = usize::try_from(chat_id)
            .ok()
            .and_then(|i| lobbies::chat_entry(lobby, i));
        let Some((from, message)) = entry else {
            return 0;
        };
        let n = message.len().min(usize::try_from(cap).unwrap_or(0));
        // SAFETY: caller passes valid out pointers.
        unsafe {
            if !sender.is_null() {
                sender.write_unaligned(sid(from));
            }
            if !kind.is_null() {
                *kind = lobbies::ENTRY_CHAT;
            }
            if !out.is_null() {
                std::ptr::copy_nonoverlapping(message.as_ptr(), out.cast::<u8>(), n);
            }
        }
        c_int::try_from(n).unwrap_or(0)
    })
}

extern "C" fn request_data(this: *mut Iface, lobby: u64) -> bool {
    guard("RequestLobbyData", false, || {
        let (pipe, user) = pipe_user(this);
        lobbies::request_data(pipe, user, lobby)
    })
}

extern "C" fn member_limit(_: *mut Iface, lobby: u64) -> c_int {
    guard("GetLobbyMemberLimit", 0, || {
        lobbies::lobby(lobby).map_or(0, |l| l.max_members)
    })
}

extern "C" fn set_member_limit(this: *mut Iface, lobby: u64, max: c_int) -> bool {
    guard("SetLobbyMemberLimit", false, || {
        let (pipe, user) = pipe_user(this);
        lobbies::edit_lobby(pipe, user, lobby, |l| l.max_members = max)
    })
}

extern "C" fn set_type(this: *mut Iface, lobby: u64, lobby_type: c_int) -> bool {
    guard("SetLobbyType", false, || {
        let (pipe, user) = pipe_user(this);
        lobbies::edit_lobby(pipe, user, lobby, |l| l.lobby_type = lobby_type)
    })
}

extern "C" fn owner(_: *mut Iface, lobby: u64) -> SteamIdRet {
    guard("GetLobbyOwner", sid(0), || {
        sid(lobbies::lobby(lobby).map_or(0, |l| l.owner))
    })
}

extern "C" fn set_owner(this: *mut Iface, lobby: u64, owner: u64) -> bool {
    guard("SetLobbyOwner", false, || {
        let (pipe, user) = pipe_user(this);
        lobbies::set_owner(pipe, user, lobby, owner)
    })
}

extern "C" fn set_linked(this: *mut Iface, lobby: u64, other: u64) -> bool {
    guard("SetLinkedLobby", false, || {
        let (pipe, user) = pipe_user(this);
        lobbies::link(pipe, user, lobby, other)
    })
}

extern "C" fn set_joinable(this: *mut Iface, lobby: u64, joinable: bool) -> bool {
    guard("SetLobbyJoinable", false, || {
        let (pipe, user) = pipe_user(this);
        lobbies::edit_lobby(pipe, user, lobby, |l| {
            if joinable {
                l.flags &= !lobbies::FLAG_LOCKED;
            } else {
                l.flags |= lobbies::FLAG_LOCKED;
            }
        })
    })
}

extern "C" fn set_game_server(this: *mut Iface, lobby: u64, ip: u32, port: u16, server: u64) {
    guard("SetLobbyGameServer", (), || {
        let (pipe, user) = pipe_user(this);
        let server = GameServer {
            steam_id: server,
            ip,
            port,
        };
        lobbies::set_game_server(pipe, user, lobby, server);
    })
}

/// Writes through a nullable pointer.
fn put<T>(out: *mut T, value: T) {
    if !out.is_null() {
        // SAFETY: caller passes valid pointers.
        unsafe { out.write_unaligned(value) };
    }
}

extern "C" fn get_game_server(
    _: *mut Iface,
    lobby: u64,
    ip: *mut u32,
    port: *mut u16,
    server: *mut u64,
) -> bool {
    guard("GetLobbyGameServer", false, || {
        let Some(set) = lobbies::game_server(lobby) else {
            return false;
        };
        put(ip, set.ip);
        put(port, set.port);
        put(server, set.steam_id);
        true
    })
}

/// Steam ignores this filter too.
extern "C" fn compatible_members(_: *mut Iface, _lobby: u64) {}

extern "C" fn favorite_count(this: *mut Iface) -> c_int {
    guard("GetFavoriteGameCount", 0, || {
        let (pipe, user) = pipe_user(this);
        c_int::try_from(favorites::list(pipe, user).len()).unwrap_or(0)
    })
}

#[allow(clippy::too_many_arguments)]
extern "C" fn favorite(
    this: *mut Iface,
    index: c_int,
    app: *mut u32,
    ip: *mut u32,
    conn_port: *mut u16,
    query_port: *mut u16,
    flags: *mut u32,
    last_played: *mut u32,
) -> bool {
    guard("GetFavoriteGame", false, || {
        let (pipe, user) = pipe_user(this);
        let list = favorites::list(pipe, user);
        let Some(s) = usize::try_from(index).ok().and_then(|i| list.get(i)) else {
            return false;
        };
        put(app, s.app);
        put(ip, s.ip);
        put(conn_port, s.conn_port);
        put(query_port, s.query_port);
        put(flags, s.flags);
        put(last_played, s.last_played);
        true
    })
}

extern "C" fn add_favorite(
    this: *mut Iface,
    app: u32,
    ip: u32,
    conn_port: u16,
    query_port: u16,
    flags: u32,
    last_played: u32,
) -> c_int {
    guard("AddFavoriteGame", -1, || {
        let (pipe, user) = pipe_user(this);
        let server = Server {
            app,
            ip,
            conn_port,
            query_port,
            flags,
            last_played,
        };
        favorites::add_server(pipe, user, server)
    })
}

extern "C" fn remove_favorite(
    this: *mut Iface,
    app: u32,
    ip: u32,
    conn_port: u16,
    query_port: u16,
    flags: u32,
) -> bool {
    guard("RemoveFavoriteGame", false, || {
        let (pipe, user) = pipe_user(this);
        let server = Server {
            app,
            ip,
            conn_port,
            query_port,
            flags,
            last_played: 0,
        };
        favorites::remove_server(pipe, user, server)
    })
}

/// Implemented matchmaking slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "RequestLobbyList" => request_list as Slot,
        "AddRequestLobbyListStringFilter" => string_filter as Slot,
        "AddRequestLobbyListNumericalFilter" => numerical_filter as Slot,
        "AddRequestLobbyListNearValueFilter" => near_filter as Slot,
        "AddRequestLobbyListFilterSlotsAvailable" => slots_filter as Slot,
        "AddRequestLobbyListDistanceFilter" => distance_filter as Slot,
        "AddRequestLobbyListResultCountFilter" => result_count as Slot,
        "GetLobbyByIndex" => sret_slot!(lobby_by_index, SteamIdRet, index: c_int),
        "CreateLobby" => create as Slot,
        "JoinLobby" => join as Slot,
        "LeaveLobby" => leave as Slot,
        "GetNumLobbyMembers" => member_count as Slot,
        "GetLobbyMemberByIndex" => {
            sret_slot!(member_by_index, SteamIdRet, lobby: u64, index: c_int)
        }
        "GetLobbyData" => get_data as Slot,
        "SetLobbyData" => set_data as Slot,
        "GetLobbyDataCount" => data_count as Slot,
        "GetLobbyDataByIndex" => data_by_index as Slot,
        "DeleteLobbyData" => delete_data as Slot,
        "GetLobbyMemberData" => get_member_data as Slot,
        "SetLobbyMemberData" => set_member_data as Slot,
        "SendLobbyChatMsg" => send_chat as Slot,
        "GetLobbyChatEntry" => chat_entry as Slot,
        "RequestLobbyData" => request_data as Slot,
        "SetLobbyMemberLimit" => set_member_limit as Slot,
        "GetLobbyMemberLimit" => member_limit as Slot,
        "SetLobbyType" => set_type as Slot,
        "GetLobbyOwner" => sret_slot!(owner, SteamIdRet, lobby: u64),
        "SetLobbyOwner" => set_owner as Slot,
        "SetLinkedLobby" => set_linked as Slot,
        "SetLobbyJoinable" => set_joinable as Slot,
        "SetLobbyGameServer" => set_game_server as Slot,
        "GetLobbyGameServer" => get_game_server as Slot,
        "AddRequestLobbyListCompatibleMembersFilter" => compatible_members as Slot,
        "GetFavoriteGameCount" => favorite_count as Slot,
        "GetFavoriteGame" => favorite as Slot,
        "AddFavoriteGame" => add_favorite as Slot,
        "RemoveFavoriteGame" => remove_favorite as Slot,
        "InviteUserToLobby" => crate::invites::lobby_slot(),
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::state;

    #[test]
    fn no_daemon_fails_closed() {
        let this = std::ptr::null_mut();
        assert_eq!(member_count(this, 5), 0);
        assert_eq!(owner(this, 5), sid(0));
        assert_eq!(lobby_by_index(this, 0), sid(0));
        assert!(!set_data(this, 5, c"k".as_ptr(), c"v".as_ptr()));
        assert!(!send_chat(this, 5, c"hi".as_ptr().cast(), 2));
        assert!(!request_data(this, 5));
        // SAFETY: handed-out strings are C strings.
        let empty = unsafe { std::ffi::CStr::from_ptr(get_data(this, 5, c"k".as_ptr())) };
        assert!(empty.is_empty());
        assert_eq!(
            chat_entry(
                this,
                5,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut()
            ),
            0
        );
    }

    #[test]
    fn calls_without_daemon_finish_failed() {
        let _lock = crate::lobbies::tests::PIPE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let pipe = state().create_pipe();
        let call = lobbies::create(pipe, 1, 2, 4);
        assert_ne!(call, lobbies::NO_CALL);
        assert_eq!(state().call_completed(pipe, call), Some(true));
        let mut out = [0u8; 12];
        state().fetch_result(pipe, call, &mut out, lobbies::cb::CREATED);
        assert_eq!(out[..], lobbies::lobby_created(2, 0)[..]);
        let join = lobbies::join(pipe, 1, 77);
        assert_eq!(state().call_completed(pipe, join), Some(true));
        state().release_pipe(pipe);
    }

    #[test]
    fn current_version_wires_lobby_methods() {
        let names = aureliaworks_abi::slots("SteamMatchMaking009").unwrap();
        for name in names {
            let _ = method(name);
        }
        for needed in [
            "CreateLobby",
            "JoinLobby",
            "RequestLobbyList",
            "GetLobbyOwner",
        ] {
            assert!(names.contains(&needed) && method(needed).is_some());
        }
    }
}
