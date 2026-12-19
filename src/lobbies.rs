//! Lobby state from the daemon.
//!
//! Steam owns lobbies; this mirrors them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{CString, c_char};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{API_CALL_INVALID, HSteamPipe, HSteamUser, SteamApiCall};

use crate::ipc::{self, Fields, put_blob};
use crate::pack::Packed;
use crate::state::state;
use crate::{game_calls, licensing, log};

/// Lobby commands; 60-69 reserved.
pub mod cmd {
    pub const CREATE: u8 = 60;
    pub const JOIN: u8 = 61;
    pub const LIST: u8 = 62;
    pub const LEAVE: u8 = 63;
    pub const SET_DATA: u8 = 64;
    pub const CHAT: u8 = 65;
    pub const REQUEST_DATA: u8 = 66;
}

/// Lobby push kinds.
pub mod push {
    pub const DATA: u8 = 60;
    pub const JOINED: u8 = 61;
    pub const LEFT: u8 = 62;
    pub const CHAT: u8 = 63;
    pub const GAME_SERVER: u8 = 64;
}

/// Callback ids, probe-checked.
pub mod cb {
    pub const LOBBY_ENTER: i32 = 504;
    pub const DATA_UPDATE: i32 = 505;
    pub const CHAT_UPDATE: i32 = 506;
    pub const CHAT_MSG: i32 = 507;
    pub const GAME_CREATED: i32 = 509;
    pub const MATCH_LIST: i32 = 510;
    pub const CREATED: i32 = 513;
}

/// Lobby flag: nobody may join.
pub const FLAG_LOCKED: i32 = 8;
/// `EChatMemberStateChange` bits.
pub const MEMBER_ENTERED: u32 = 1;
pub const MEMBER_LEFT: u32 = 2;
/// `EChatEntryType` chat message.
pub const ENTRY_CHAT: i32 = 1;
/// `EResult` OK and fail.
const OK: i32 = 1;
const FAIL: i32 = 2;
/// Wire filter types.
pub mod filter {
    pub const STRING: i32 = 0;
    pub const NUMERICAL: i32 = 1;
    pub const SLOTS: i32 = 2;
    pub const NEAR: i32 = 3;
    pub const DISTANCE: i32 = 4;
}

pub type Metadata = Vec<(String, String)>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Member {
    pub steam_id: u64,
    pub data: Metadata,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lobby {
    pub id: u64,
    pub owner: u64,
    pub max_members: i32,
    pub lobby_type: i32,
    pub flags: i32,
    pub data: Metadata,
    pub members: Vec<Member>,
    pub chat: Vec<(u64, Vec<u8>)>,
}

fn i32_of(f: &mut Fields<'_>) -> Option<i32> {
    f.u32().map(|v| v as i32)
}

fn read_metadata(f: &mut Fields<'_>) -> Option<Metadata> {
    let n = f.u32()?;
    (0..n)
        .map(|_| {
            let k = String::from_utf8_lossy(f.blob()?).into_owned();
            let v = String::from_utf8_lossy(f.blob()?).into_owned();
            Some((k, v))
        })
        .collect()
}

pub fn put_metadata(out: &mut Vec<u8>, meta: &Metadata) {
    out.extend_from_slice(&u32::try_from(meta.len()).unwrap_or(0).to_le_bytes());
    for (k, v) in meta {
        put_blob(out, k.as_bytes());
        put_blob(out, v.as_bytes());
    }
}

/// Lobby state from the wire.
pub fn read_lobby(f: &mut Fields<'_>) -> Option<Lobby> {
    let id = f.u64()?;
    let owner = f.u64()?;
    let max_members = i32_of(f)?;
    let lobby_type = i32_of(f)?;
    let flags = i32_of(f)?;
    let _num = i32_of(f)?;
    let data = read_metadata(f)?;
    let n = f.u32()?;
    let members = (0..n)
        .map(|_| {
            let steam_id = f.u64()?;
            let _name = f.blob()?;
            Some(Member {
                steam_id,
                data: read_metadata(f)?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Lobby {
        id,
        owner,
        max_members,
        lobby_type,
        flags,
        data,
        members,
        chat: Vec::new(),
    })
}

fn get<'a>(meta: &'a Metadata, key: &str) -> Option<&'a str> {
    meta.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// Insert, replace or remove a key.
pub fn set(meta: &mut Metadata, key: &str, value: Option<&str>) {
    match (meta.iter().position(|(k, _)| k == key), value) {
        (Some(i), Some(v)) => meta[i].1 = v.to_owned(),
        (Some(i), None) => {
            meta.remove(i);
        }
        (None, Some(v)) => meta.push((key.to_owned(), v.to_owned())),
        (None, None) => {}
    }
}

#[derive(Default)]
struct Lobbies {
    filters: Vec<(String, String, i32, i32)>,
    count: i32,
    list: Vec<u64>,
    known: HashMap<u64, Lobby>,
    joined: HashSet<u64>,
    servers: HashMap<u64, GameServer>,
}

/// Game server set on a lobby.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GameServer {
    pub steam_id: u64,
    pub ip: u32,
    pub port: u16,
}

static LOBBIES: LazyLock<Mutex<Lobbies>> = LazyLock::new(Mutex::default);
/// Pipe receiving lobby callbacks.
static PIPE: AtomicI32 = AtomicI32::new(0);

fn lobbies() -> MutexGuard<'static, Lobbies> {
    LOBBIES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Remember the game's pipe.
pub fn note_pipe(pipe: HSteamPipe) {
    // Null interfaces must not redirect.
    if pipe != 0 {
        PIPE.store(pipe, Ordering::SeqCst);
    }
}

fn post(id: i32, data: &[u8]) {
    state().post_callback(PIPE.load(Ordering::SeqCst), id, data);
}

pub fn data_update(lobby: u64, member: u64, success: bool) -> Vec<u8> {
    Packed::new().u64(lobby).u64(member).bool(success).finish()
}

pub fn chat_update(lobby: u64, user: u64, change: u32) -> Vec<u8> {
    Packed::new()
        .u64(lobby)
        .u64(user)
        .u64(user)
        .u32(change)
        .finish()
}

pub fn chat_msg(lobby: u64, user: u64, chat_id: u32) -> [u8; 24] {
    let mut out = [0u8; 24];
    out[..8].copy_from_slice(&lobby.to_le_bytes());
    out[8..16].copy_from_slice(&user.to_le_bytes());
    out[16] = ENTRY_CHAT as u8;
    out[20..].copy_from_slice(&chat_id.to_le_bytes());
    out
}

pub fn lobby_enter(lobby: u64, response: i32) -> Vec<u8> {
    Packed::new()
        .u64(lobby)
        .u32(0)
        .bool(false)
        .i32(response)
        .finish()
}

pub fn lobby_created(eresult: i32, lobby: u64) -> Vec<u8> {
    Packed::new().i32(eresult).u64(lobby).finish()
}

pub fn game_created(lobby: u64, server: GameServer) -> Vec<u8> {
    Packed::new()
        .u64(lobby)
        .u64(server.steam_id)
        .u32(server.ip)
        .u16(server.port)
        .finish()
}

/// Keeps and announces a new server.
fn server_set(lobby: u64, server: GameServer) {
    let old = lobbies().servers.insert(lobby, server);
    // Reply and push both land here.
    if old != Some(server) {
        post(cb::GAME_CREATED, &game_created(lobby, server));
    }
}

/// Server of a lobby, if set.
pub fn game_server(lobby: u64) -> Option<GameServer> {
    lobbies().servers.get(&lobby).copied()
}

/// `SetLobbyGameServer`; members learn via Steam.
pub fn set_game_server(pipe: HSteamPipe, user: HSteamUser, id: u64, server: GameServer) {
    let mut body = id.to_le_bytes().to_vec();
    body.extend_from_slice(&server.ip.to_le_bytes());
    body.extend_from_slice(&u32::from(server.port).to_le_bytes());
    body.extend_from_slice(&server.steam_id.to_le_bytes());
    note_pipe(pipe);
    game_calls::send(
        pipe,
        user,
        game_calls::cmd::LOBBY_SERVER,
        &body,
        move |r, _| {
            if r == OK {
                server_set(id, server);
            }
        },
    );
}

/// Hands our lobby to a member.
pub fn set_owner(pipe: HSteamPipe, user: HSteamUser, id: u64, owner: u64) -> bool {
    let me = licensing::steam_id();
    let allowed = joined(id)
        .is_some_and(|l| me != 0 && l.owner == me && l.members.iter().any(|m| m.steam_id == owner));
    if !allowed {
        return false;
    }
    let mut body = id.to_le_bytes().to_vec();
    body.extend_from_slice(&owner.to_le_bytes());
    note_pipe(pipe);
    game_calls::send(
        pipe,
        user,
        game_calls::cmd::LOBBY_OWNER,
        &body,
        move |r, _| {
            if r != OK {
                return;
            }
            if let Some(lobby) = lobbies().known.get_mut(&id) {
                lobby.owner = owner;
            }
            post(cb::DATA_UPDATE, &data_update(id, id, true));
        },
    )
}

/// Links a dependent lobby to ours.
pub fn link(pipe: HSteamPipe, user: HSteamUser, id: u64, other: u64) -> bool {
    let me = licensing::steam_id();
    if !joined(id).is_some_and(|l| me != 0 && l.owner == me) {
        return false;
    }
    let mut body = id.to_le_bytes().to_vec();
    body.extend_from_slice(&other.to_le_bytes());
    game_calls::send(pipe, user, game_calls::cmd::LOBBY_LINK, &body, |_, _| {})
}

/// Daemon push into state and callbacks.
pub fn on_push(kind: u8, body: &[u8]) {
    crate::guard::guard("lobby push", (), || {
        let mut f = Fields::new(body);
        match kind {
            push::DATA => {
                let Some(mut lobby) = read_lobby(&mut f) else {
                    return;
                };
                let id = lobby.id;
                {
                    let mut l = lobbies();
                    if let Some(old) = l.known.get(&id) {
                        lobby.chat = old.chat.clone();
                    }
                    l.known.insert(id, lobby);
                }
                post(cb::DATA_UPDATE, &data_update(id, id, true));
            }
            push::JOINED | push::LEFT => {
                let (Some(id), Some(user)) = (f.u64(), f.u64()) else {
                    return;
                };
                let entered = kind == push::JOINED;
                if let Some(lobby) = lobbies().known.get_mut(&id) {
                    lobby.members.retain(|m| m.steam_id != user);
                    if entered {
                        lobby.members.push(Member {
                            steam_id: user,
                            data: Vec::new(),
                        });
                    }
                }
                let change = if entered { MEMBER_ENTERED } else { MEMBER_LEFT };
                post(cb::CHAT_UPDATE, &chat_update(id, user, change));
            }
            push::CHAT => {
                let (Some(id), Some(sender)) = (f.u64(), f.u64()) else {
                    return;
                };
                let message = f.rest().to_vec();
                let index = {
                    let mut l = lobbies();
                    let Some(lobby) = l.known.get_mut(&id) else {
                        return;
                    };
                    lobby.chat.push((sender, message));
                    lobby.chat.len() - 1
                };
                let index = u32::try_from(index).unwrap_or(u32::MAX);
                post(cb::CHAT_MSG, &chat_msg(id, sender, index));
            }
            push::GAME_SERVER => {
                let fields = (f.u64(), f.u64(), f.u32(), f.u32());
                let (Some(id), Some(steam_id), Some(ip), Some(port)) = fields else {
                    return;
                };
                let port = u16::try_from(port).unwrap_or(0);
                server_set(id, GameServer { steam_id, ip, port });
            }
            _ => log::line(&format!("unknown lobby push {kind}")),
        }
    })
}

/// Next list request's filter.
pub fn add_filter(key: &str, value: &str, comparison: i32, kind: i32) {
    lobbies()
        .filters
        .push((key.to_owned(), value.to_owned(), comparison, kind));
}

pub fn set_result_count(count: i32) {
    lobbies().count = count;
}

/// Starts RequestLobbyList.
pub fn request_list(pipe: HSteamPipe, user: HSteamUser) -> SteamApiCall {
    note_pipe(pipe);
    let (filters, count) = {
        let mut l = lobbies();
        (std::mem::take(&mut l.filters), std::mem::take(&mut l.count))
    };
    let mut body = (if count > 0 { count } else { 50 }).to_le_bytes().to_vec();
    body.extend_from_slice(&u32::try_from(filters.len()).unwrap_or(0).to_le_bytes());
    for (k, v, cmp, kind) in &filters {
        put_blob(&mut body, k.as_bytes());
        put_blob(&mut body, v.as_bytes());
        body.extend_from_slice(&cmp.to_le_bytes());
        body.extend_from_slice(&kind.to_le_bytes());
    }
    ipc::api_call(pipe, user, cmd::LIST, &body, cb::MATCH_LIST, |reply| {
        let parsed = reply.as_ref().ok().and_then(|b| {
            let mut f = Fields::new(b);
            let eresult = i32_of(&mut f)?;
            let n = f.u32()?;
            let list = (0..n)
                .map(|_| read_lobby(&mut f))
                .collect::<Option<Vec<_>>>()?;
            Some((eresult, list))
        });
        let mut l = lobbies();
        l.list.clear();
        if let Some((OK, list)) = parsed {
            for lobby in list {
                l.list.push(lobby.id);
                l.known.entry(lobby.id).or_insert(lobby);
            }
        }
        u32::try_from(l.list.len())
            .unwrap_or(0)
            .to_le_bytes()
            .to_vec()
    })
}

/// Lobby at list position.
pub fn listed(index: usize) -> u64 {
    lobbies().list.get(index).copied().unwrap_or(0)
}

/// Starts CreateLobby.
pub fn create(pipe: HSteamPipe, user: HSteamUser, lobby_type: i32, max: i32) -> SteamApiCall {
    note_pipe(pipe);
    let mut body = lobby_type.to_le_bytes().to_vec();
    body.extend_from_slice(&max.to_le_bytes());
    let me = licensing::steam_id();
    ipc::api_call(pipe, user, cmd::CREATE, &body, cb::CREATED, move |reply| {
        let (eresult, id) = reply
            .as_ref()
            .ok()
            .and_then(|b| {
                let mut f = Fields::new(b);
                Some((i32_of(&mut f)?, f.u64()?))
            })
            .unwrap_or((FAIL, 0));
        if eresult == OK && id != 0 {
            let mut l = lobbies();
            l.joined.insert(id);
            l.known.insert(
                id,
                Lobby {
                    id,
                    owner: me,
                    max_members: max,
                    lobby_type,
                    members: vec![Member {
                        steam_id: me,
                        data: Vec::new(),
                    }],
                    ..Lobby::default()
                },
            );
            drop(l);
            // Creators enter their lobby.
            post(cb::LOBBY_ENTER, &lobby_enter(id, 1));
        }
        lobby_created(eresult, id).to_vec()
    })
}

/// Starts JoinLobby.
pub fn join(pipe: HSteamPipe, user: HSteamUser, id: u64) -> SteamApiCall {
    note_pipe(pipe);
    ipc::api_call(
        pipe,
        user,
        cmd::JOIN,
        &id.to_le_bytes(),
        cb::LOBBY_ENTER,
        move |reply| {
            let parsed = reply.as_ref().ok().and_then(|b| {
                let mut f = Fields::new(b);
                Some((i32_of(&mut f)?, read_lobby(&mut f)?))
            });
            // Enter response 2 is generic error.
            let Some((response, lobby)) = parsed else {
                return lobby_enter(id, 2).to_vec();
            };
            if response == 1 {
                let mut l = lobbies();
                l.joined.insert(id);
                l.known.insert(id, lobby);
            }
            lobby_enter(id, response).to_vec()
        },
    )
}

/// Leaves; Steam answer not awaited.
pub fn leave(pipe: HSteamPipe, user: HSteamUser, id: u64) {
    let was_in = {
        let mut l = lobbies();
        l.servers.remove(&id);
        l.joined.remove(&id)
    };
    if was_in && let Some(daemon) = ipc::current() {
        daemon.request_async(pipe, user, cmd::LEAVE, &id.to_le_bytes(), |_| {});
    }
}

fn joined(id: u64) -> Option<Lobby> {
    let l = lobbies();
    l.joined
        .contains(&id)
        .then(|| l.known.get(&id).cloned())
        .flatten()
}

/// Known lobby, joined or listed.
pub fn lobby(id: u64) -> Option<Lobby> {
    lobbies().known.get(&id).cloned()
}

pub fn member_count(id: u64) -> usize {
    joined(id).map_or(0, |l| l.members.len())
}

pub fn member_at(id: u64, index: usize) -> u64 {
    joined(id)
        .and_then(|l| l.members.get(index).map(|m| m.steam_id))
        .unwrap_or(0)
}

pub fn data(id: u64, key: &str) -> Option<String> {
    lobby(id).and_then(|l| get(&l.data, key).map(str::to_owned))
}

pub fn member_data(id: u64, member: u64, key: &str) -> Option<String> {
    let l = joined(id)?;
    let m = l.members.iter().find(|m| m.steam_id == member)?;
    get(&m.data, key).map(str::to_owned)
}

/// Sends a full update to Steam.
fn send_update(pipe: HSteamPipe, user: HSteamUser, lobby: &Lobby, member: u64, meta: &Metadata) {
    let Some(daemon) = ipc::current() else {
        return;
    };
    let mut body = lobby.id.to_le_bytes().to_vec();
    body.extend_from_slice(&member.to_le_bytes());
    for v in [lobby.max_members, lobby.lobby_type, lobby.flags] {
        body.extend_from_slice(&v.to_le_bytes());
    }
    put_metadata(&mut body, meta);
    daemon.request_async(pipe, user, cmd::SET_DATA, &body, |r| {
        if let Err(e) = r {
            log::line(&format!("lobby update failed: {e}"));
        }
    });
}

/// Owner edits lobby fields.
pub fn edit_lobby(
    pipe: HSteamPipe,
    user: HSteamUser,
    id: u64,
    edit: impl FnOnce(&mut Lobby),
) -> bool {
    let me = licensing::steam_id();
    let updated = {
        let mut l = lobbies();
        if !l.joined.contains(&id) {
            return false;
        }
        let Some(lobby) = l.known.get_mut(&id).filter(|l| l.owner == me && me != 0) else {
            return false;
        };
        edit(lobby);
        lobby.clone()
    };
    send_update(pipe, user, &updated, 0, &updated.data);
    true
}

/// Sets own member data.
pub fn set_member_data(pipe: HSteamPipe, user: HSteamUser, id: u64, key: &str, value: &str) {
    let me = licensing::steam_id();
    let (lobby, meta) = {
        let mut l = lobbies();
        if !l.joined.contains(&id) {
            return;
        }
        let Some(lobby) = l.known.get_mut(&id) else {
            return;
        };
        let Some(m) = lobby.members.iter_mut().find(|m| m.steam_id == me) else {
            return;
        };
        set(&mut m.data, key, Some(value));
        let meta = m.data.clone();
        (lobby.clone(), meta)
    };
    send_update(pipe, user, &lobby, me, &meta);
}

pub fn send_chat(pipe: HSteamPipe, user: HSteamUser, id: u64, message: &[u8]) -> bool {
    if joined(id).is_none() {
        return false;
    }
    let Some(daemon) = ipc::current() else {
        return false;
    };
    let mut body = id.to_le_bytes().to_vec();
    body.extend_from_slice(message);
    daemon.request_async(pipe, user, cmd::CHAT, &body, |_| {});
    true
}

pub fn chat_entry(id: u64, index: usize) -> Option<(u64, Vec<u8>)> {
    lobby(id)?.chat.get(index).cloned()
}

pub fn request_data(pipe: HSteamPipe, user: HSteamUser, id: u64) -> bool {
    note_pipe(pipe);
    let Some(daemon) = ipc::current() else {
        return false;
    };
    daemon.request_async(pipe, user, cmd::REQUEST_DATA, &id.to_le_bytes(), |_| {});
    true
}

/// Returned strings stay valid a while.
static RETURNED: LazyLock<Mutex<VecDeque<CString>>> = LazyLock::new(Mutex::default);
const RETURNED_KEEP: usize = 256;

/// C string kept for the caller.
pub fn hand_out(text: &str) -> *const c_char {
    let Ok(owned) = CString::new(text) else {
        return c"".as_ptr();
    };
    let ptr = owned.as_ptr();
    let mut ring = RETURNED.lock().unwrap_or_else(|e| e.into_inner());
    if ring.len() == RETURNED_KEEP {
        ring.pop_front();
    }
    ring.push_back(owned);
    ptr
}

/// Invalid call handle.
pub const NO_CALL: SteamApiCall = API_CALL_INVALID;

#[cfg(test)]
#[path = "lobbies_tests.rs"]
pub(crate) mod tests;
