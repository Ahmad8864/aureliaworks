//! `ISteamFriends` through the daemon.
//!
//! No connection: empty lists, false.

use std::collections::{HashMap, VecDeque};
use std::ffi::{CString, c_char, c_int, c_void};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use aureliaworks_abi::{HSteamPipe, HSteamUser, Slot};

use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user};
use crate::ipc::{self, Daemon, Error, FriendEntry, Friends, cmd};
use crate::launcher::Event;
use crate::licensing;
use crate::log;
use crate::state::state;
use crate::stubs::SteamIdRet;

/// `FriendRichPresenceUpdate_t` callback ID.
pub const RICH_PRESENCE_UPDATE: i32 = 336;
/// Rich presence limits, NUL included.
pub const MAX_KEYS: usize = 30;
pub const KEY_LEN: usize = 64;
pub const VALUE_LEN: usize = 256;
/// Roster answer lifetime.
const FRIENDS_TTL: Duration = Duration::from_secs(10);
/// Returned strings kept alive.
const TRANSIENT_KEEP: usize = 256;

/// `EFriendFlags` bits.
pub mod flag {
    pub const BLOCKED: u32 = 0x01;
    pub const FRIENDSHIP_REQUESTED: u32 = 0x02;
    pub const IMMEDIATE: u32 = 0x04;
    pub const REQUESTING_FRIENDSHIP: u32 = 0x80;
    pub const IGNORED: u32 = 0x200;
    pub const IGNORED_FRIEND: u32 = 0x400;
}

/// Flag bit for a relationship.
pub fn relationship_flag(relationship: u32) -> u32 {
    match relationship {
        1 => flag::BLOCKED,
        2 => flag::FRIENDSHIP_REQUESTED,
        3 => flag::IMMEDIATE,
        4 => flag::REQUESTING_FRIENDSHIP,
        5 => flag::IGNORED,
        6 => flag::IGNORED_FRIEND,
        _ => 0,
    }
}

/// Groups share the list, never match.
fn has_flag(e: &FriendEntry, flags: u32) -> bool {
    relationship_flag(e.relationship) & flags != 0 && !crate::community::is_clan(e.steam_id)
}

/// Entries matching `flags`, roster order.
pub fn matching(friends: &Friends, flags: u32) -> Vec<&FriendEntry> {
    friends
        .entries
        .iter()
        .filter(|e| has_flag(e, flags))
        .collect()
}

#[derive(Default)]
struct Cache {
    owner: usize,
    friends: Option<(Instant, Friends)>,
    presence: HashMap<u64, Vec<(String, String)>>,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);
/// Our own rich presence.
static OWN: LazyLock<Mutex<Vec<(String, String)>>> = LazyLock::new(Mutex::default);
static TRANSIENT: LazyLock<Mutex<VecDeque<CString>>> = LazyLock::new(Mutex::default);

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Cache for this connection, reset otherwise.
fn cache(daemon: &Arc<Daemon>) -> MutexGuard<'static, Cache> {
    let mut cache = lock(&CACHE);
    let id = Arc::as_ptr(daemon) as usize;
    if cache.owner != id {
        *cache = Cache {
            owner: id,
            ..Cache::default()
        };
    }
    cache
}

/// C string valid for a while.
fn transient(text: &str) -> *const c_char {
    let Ok(owned) = CString::new(text) else {
        return c"".as_ptr();
    };
    let mut kept = lock(&TRANSIENT);
    if kept.len() == TRANSIENT_KEEP {
        kept.pop_front();
    }
    // Heap buffer survives the move.
    let ptr = owned.as_ptr();
    kept.push_back(owned);
    ptr
}

/// `PersonaStateChange_t` callback ID.
pub const PERSONA_CHANGE: i32 = 304;
/// `GameOverlayActivated_t` callback ID.
pub const OVERLAY_ACTIVATED: i32 = 331;
/// Daemon persona pushes.
pub mod push {
    pub const PERSONA_CHANGE: u8 = 100;
    pub const RICH_PRESENCE: u8 = 101;
}

/// Pipe and user for pushed callbacks.
static TARGET: Mutex<Option<(HSteamPipe, HSteamUser)>> = Mutex::new(None);

fn note_target(pipe: HSteamPipe, user: HSteamUser) {
    if pipe != 0 {
        *TARGET.lock().unwrap_or_else(|e| e.into_inner()) = Some((pipe, user));
    }
}

fn target() -> Option<(HSteamPipe, HSteamUser)> {
    *TARGET.lock().unwrap_or_else(|e| e.into_inner())
}

/// `PersonaStateChange_t` bytes.
pub fn persona_change(steam_id: u64, flags: u32) -> Vec<u8> {
    crate::pack::Packed::new().u64(steam_id).u32(flags).finish()
}

/// `GameOverlayActivated_t` bytes.
pub fn overlay_activated(active: bool, app: u32) -> [u8; 12] {
    let mut out = [0u8; 12];
    out[0] = u8::from(active);
    out[4..8].copy_from_slice(&app.to_le_bytes());
    out
}

/// Daemon push into callbacks.
pub fn on_push(kind: u8, body: &[u8]) {
    guard("persona push", (), || {
        let Some((pipe, user)) = target() else { return };
        let mut f = ipc::Fields::new(body);
        let (Some(id), Some(value)) = (f.u64(), f.u32()) else {
            return;
        };
        match kind {
            push::PERSONA_CHANGE => {
                if let Some(d) = ipc::current() {
                    cache(&d).friends = None;
                }
                state().post_callback(pipe, PERSONA_CHANGE, &persona_change(id, value));
            }
            push::RICH_PRESENCE => {
                // Fetch, then post 336.
                request_presence(pipe, user, id);
            }
            _ => log::line(&format!("unknown persona push {kind}")),
        }
    })
}

/// Roster from the daemon, cached.
pub fn friends(pipe: HSteamPipe, user: HSteamUser) -> Option<Friends> {
    note_target(pipe, user);
    let d = ipc::current()?;
    if let Some((at, list)) = &cache(&d).friends
        && at.elapsed() < FRIENDS_TTL
    {
        return Some(list.clone());
    }
    let parsed = match d.request(pipe, user, cmd::FRIENDS, &[]) {
        Ok(body) => Friends::parse(&body),
        Err(e) => {
            log::line(&format!("friends: {e}"));
            return None;
        }
    };
    let Some(list) = parsed else {
        log::line(&format!("friends: {}", Error::Malformed));
        return None;
    };
    cache(&d).friends = Some((Instant::now(), list.clone()));
    Some(list)
}

fn entry(pipe: HSteamPipe, user: HSteamUser, id: u64) -> Option<FriendEntry> {
    friends(pipe, user)?
        .entries
        .into_iter()
        .find(|e| e.steam_id == id)
}

/// Name of any user seen, else empty.
pub fn name_of(pipe: HSteamPipe, user: HSteamUser, id: u64) -> String {
    let listed = entry(pipe, user, id).map(|e| e.name);
    listed
        .filter(|n| !n.is_empty())
        .or_else(|| crate::community::looked_up_name(id))
        .unwrap_or_default()
}

/// Applies one change; false if refused.
pub fn apply_presence(pairs: &mut Vec<(String, String)>, key: &str, value: &str) -> bool {
    if key.is_empty() || key.len() >= KEY_LEN || value.len() >= VALUE_LEN {
        return false;
    }
    let at = pairs.iter().position(|(k, _)| k == key);
    match (at, value.is_empty()) {
        (Some(at), true) => {
            pairs.remove(at);
        }
        (None, true) => {}
        (Some(at), false) => pairs[at].1 = value.to_string(),
        (None, false) if pairs.len() >= MAX_KEYS => return false,
        (None, false) => pairs.push((key.to_string(), value.to_string())),
    }
    true
}

/// Sends our presence, fire and forget.
fn upload(d: &Daemon, pipe: HSteamPipe, user: HSteamUser, pairs: &[(String, String)]) {
    let body = ipc::pairs_payload(pairs);
    d.request_async(pipe, user, cmd::SET_RICH_PRESENCE, &body, |reply| {
        if let Err(e) = reply {
            log::line(&format!("rich presence upload: {e}"));
        }
    });
}

/// Presence of `id`, own or cached.
fn presence_of(id: u64) -> Option<Vec<(String, String)>> {
    let d = ipc::current()?;
    if id == d.steam_id() {
        return Some(lock(&OWN).clone());
    }
    cache(&d).presence.get(&id).cloned()
}

/// Posts the update callback when fetched.
fn request_presence(pipe: HSteamPipe, user: HSteamUser, id: u64) {
    let Some(d) = ipc::current() else { return };
    let app = d.app_id();
    let daemon = Arc::clone(&d);
    let body = id.to_le_bytes();
    d.request_async(pipe, user, cmd::FRIEND_RICH_PRESENCE, &body, move |reply| {
        let pairs = match reply.map(|b| ipc::parse_pairs(&b)) {
            Ok(Some(pairs)) => pairs,
            Ok(None) => return log::line(&format!("rich presence of {id}: malformed")),
            Err(e) => return log::line(&format!("rich presence of {id}: {e}")),
        };
        cache(&daemon).presence.insert(id, pairs);
        let mut data = id.to_le_bytes().to_vec();
        data.extend_from_slice(&app.to_le_bytes());
        state().post_callback(pipe, RICH_PRESENCE_UPDATE, &data);
    });
}

/// NULL means "no nickname" to games.
extern "C" fn player_nickname(_this: *mut Iface, _id: u64) -> *const c_char {
    std::ptr::null()
}

extern "C" fn small_avatar(this: *mut Iface, id: u64) -> c_int {
    guard("GetSmallFriendAvatar", 0, || {
        let (pipe, user) = pipe_user(this);
        crate::avatars::avatar(pipe, user, id, crate::avatars::SMALL)
    })
}

extern "C" fn medium_avatar(this: *mut Iface, id: u64) -> c_int {
    guard("GetMediumFriendAvatar", 0, || {
        let (pipe, user) = pipe_user(this);
        crate::avatars::avatar(pipe, user, id, crate::avatars::MEDIUM)
    })
}

extern "C" fn large_avatar(this: *mut Iface, id: u64) -> c_int {
    guard("GetLargeFriendAvatar", 0, || {
        let (pipe, user) = pipe_user(this);
        crate::avatars::avatar(pipe, user, id, crate::avatars::LARGE)
    })
}

/// Web page for an overlay target.
pub fn overlay_url(dialog: &str, target: Option<u64>, app: u32) -> Option<String> {
    const COMMUNITY: &str = "https://steamcommunity.com";
    let profile = |id: u64| format!("{COMMUNITY}/profiles/{id}");
    match (dialog.to_ascii_lowercase().as_str(), target) {
        ("steamid", Some(id)) => Some(profile(id)),
        ("stats" | "achievements", Some(id)) => {
            Some(format!("{}/stats/{app}/achievements", profile(id)))
        }
        ("community", _) => Some(format!("{COMMUNITY}/")),
        ("officialgamegroup", _) => Some(format!("{COMMUNITY}/games/{app}")),
        ("store", _) => Some(store_url(app)),
        _ => None,
    }
}

pub fn store_url(app: u32) -> String {
    format!("https://store.steampowered.com/app/{app}")
}

/// Launcher first, else the browser.
fn open(pipe: HSteamPipe, user: HSteamUser, what: &str, url: Option<String>, event: Event) {
    let what = what.to_string();
    let event = match &url {
        Some(url) => event.text("url", url),
        None => event,
    };
    event.send(pipe, user, move |reached| {
        if reached {
            log::line(&format!("overlay {what}: shown by the launcher"));
        } else {
            open_browser(pipe, user, &what, url);
        }
    });
}

fn overlay_event(dialog: &str) -> Event {
    Event::new("overlay").text("dialog", dialog)
}

/// Asks the daemon to show `url`.
fn open_browser(pipe: HSteamPipe, user: HSteamUser, what: &str, url: Option<String>) {
    let Some(url) = url else {
        log::line(&format!("overlay {what}: no Steam overlay in Aurelia"));
        return;
    };
    log::line(&format!("overlay {what}: open {url}"));
    let Some(d) = ipc::current() else { return };
    // Browser stands in: open, close.
    let app = d.app_id();
    state().post_callback(pipe, OVERLAY_ACTIVATED, &overlay_activated(true, app));
    state().post_callback(pipe, OVERLAY_ACTIVATED, &overlay_activated(false, app));
    let mut body = Vec::new();
    ipc::put_blob(&mut body, url.as_bytes());
    d.request_async(pipe, user, cmd::OPEN_URL, &body, |_| {});
}

/// # Safety
/// `ptr` null or C string.
unsafe fn text(ptr: *const c_char) -> String {
    // SAFETY: forwarded caller contract.
    unsafe { iface::c_str(ptr) }.unwrap_or_default()
}

extern "C" fn get_persona_name(this: *mut Iface) -> *const c_char {
    guard("GetPersonaName", c"".as_ptr(), || {
        let (pipe, user) = pipe_user(this);
        let name = friends(pipe, user).map(|f| f.name).unwrap_or_default();
        licensing::intern(&name)
    })
}

extern "C" fn get_persona_state(this: *mut Iface) -> c_int {
    guard("GetPersonaState", 0, || {
        let (pipe, user) = pipe_user(this);
        friends(pipe, user).map_or(0, |f| f.state as c_int)
    })
}

extern "C" fn get_friend_count(this: *mut Iface, flags: c_int) -> c_int {
    guard("GetFriendCount", 0, || {
        let (pipe, user) = pipe_user(this);
        friends(pipe, user).map_or(0, |f| matching(&f, flags as u32).len() as c_int)
    })
}

extern "C" fn get_friend_by_index(this: *mut Iface, index: c_int, flags: c_int) -> SteamIdRet {
    guard("GetFriendByIndex", SteamIdRet::default(), || {
        let (pipe, user) = pipe_user(this);
        let id = friends(pipe, user).and_then(|f| {
            let index = usize::try_from(index).ok()?;
            matching(&f, flags as u32).get(index).map(|e| e.steam_id)
        });
        SteamIdRet(id.unwrap_or(0).to_le_bytes())
    })
}

extern "C" fn get_friend_relationship(this: *mut Iface, id: u64) -> c_int {
    guard("GetFriendRelationship", 0, || {
        let (pipe, user) = pipe_user(this);
        entry(pipe, user, id).map_or(0, |e| e.relationship as c_int)
    })
}

extern "C" fn get_friend_persona_state(this: *mut Iface, id: u64) -> c_int {
    guard("GetFriendPersonaState", 0, || {
        let (pipe, user) = pipe_user(this);
        entry(pipe, user, id).map_or(0, |e| e.state as c_int)
    })
}

extern "C" fn get_friend_persona_name(this: *mut Iface, id: u64) -> *const c_char {
    guard("GetFriendPersonaName", c"".as_ptr(), || {
        let (pipe, user) = pipe_user(this);
        licensing::intern(&name_of(pipe, user, id))
    })
}

extern "C" fn has_friend(this: *mut Iface, id: u64, flags: c_int) -> bool {
    guard("HasFriend", false, || {
        let (pipe, user) = pipe_user(this);
        entry(pipe, user, id).is_some_and(|e| has_flag(&e, flags as u32))
    })
}

/// `FriendGameInfo_t` bytes: game only.
pub fn game_info(app: u32) -> [u8; 24] {
    let mut out = [0u8; 24];
    out[..8].copy_from_slice(&u64::from(app).to_le_bytes());
    out
}

extern "C" fn get_friend_game_played(this: *mut Iface, id: u64, info: *mut c_void) -> bool {
    guard("GetFriendGamePlayed", false, || {
        let (pipe, user) = pipe_user(this);
        let Some(app) = entry(pipe, user, id)
            .map(|e| e.game_app_id)
            .filter(|&a| a != 0)
        else {
            return false;
        };
        if !info.is_null() {
            let bytes = game_info(app);
            // SAFETY: caller passes a FriendGameInfo_t.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), info.cast(), bytes.len()) };
        }
        true
    })
}

extern "C" fn set_rich_presence(
    this: *mut Iface,
    key: *const c_char,
    value: *const c_char,
) -> bool {
    guard("SetRichPresence", false, || {
        let (pipe, user) = pipe_user(this);
        let Some(d) = ipc::current() else {
            return false;
        };
        // SAFETY: caller passes C strings.
        let (key, value) = unsafe { (text(key), text(value)) };
        let mut own = lock(&OWN);
        let before = own.clone();
        if !apply_presence(&mut own, &key, &value) {
            return false;
        }
        if *own != before {
            upload(&d, pipe, user, &own);
        }
        true
    })
}

extern "C" fn clear_rich_presence(this: *mut Iface) {
    guard("ClearRichPresence", (), || {
        let (pipe, user) = pipe_user(this);
        let mut own = lock(&OWN);
        own.clear();
        if let Some(d) = ipc::current() {
            upload(&d, pipe, user, &own);
        }
    })
}

extern "C" fn get_friend_rich_presence(
    _this: *mut Iface,
    id: u64,
    key: *const c_char,
) -> *const c_char {
    guard("GetFriendRichPresence", c"".as_ptr(), || {
        // SAFETY: caller passes a C string.
        let key = unsafe { text(key) };
        let value = presence_of(id)
            .and_then(|pairs| pairs.into_iter().find(|(k, _)| *k == key))
            .map(|(_, v)| v)
            .unwrap_or_default();
        transient(&value)
    })
}

extern "C" fn get_friend_rich_presence_key_count(_this: *mut Iface, id: u64) -> c_int {
    guard("GetFriendRichPresenceKeyCount", 0, || {
        presence_of(id).map_or(0, |p| p.len() as c_int)
    })
}

extern "C" fn get_friend_rich_presence_key_by_index(
    _this: *mut Iface,
    id: u64,
    index: c_int,
) -> *const c_char {
    guard("GetFriendRichPresenceKeyByIndex", c"".as_ptr(), || {
        let key = usize::try_from(index)
            .ok()
            .and_then(|i| presence_of(id)?.into_iter().nth(i))
            .map(|(k, _)| k)
            .unwrap_or_default();
        transient(&key)
    })
}

extern "C" fn request_friend_rich_presence(this: *mut Iface, id: u64) {
    guard("RequestFriendRichPresence", (), || {
        let (pipe, user) = pipe_user(this);
        request_presence(pipe, user, id);
    })
}

extern "C" fn activate_game_overlay(this: *mut Iface, dialog: *const c_char) {
    guard("ActivateGameOverlay", (), || {
        let (pipe, user) = pipe_user(this);
        // SAFETY: caller passes a C string.
        let dialog = unsafe { text(dialog) };
        let me = licensing::steam_id();
        let url = overlay_url(&dialog, (me != 0).then_some(me), licensing::app_id());
        open(pipe, user, &dialog, url, overlay_event(&dialog));
    })
}

extern "C" fn activate_game_overlay_to_user(this: *mut Iface, dialog: *const c_char, id: u64) {
    guard("ActivateGameOverlayToUser", (), || {
        let (pipe, user) = pipe_user(this);
        // SAFETY: caller passes a C string.
        let dialog = unsafe { text(dialog) };
        let url = overlay_url(&dialog, Some(id), licensing::app_id());
        let event = overlay_event(&dialog).id("user", id);
        open(pipe, user, &dialog, url, event);
    })
}

extern "C" fn activate_game_overlay_to_web_page(this: *mut Iface, url: *const c_char) {
    guard("ActivateGameOverlayToWebPage", (), || {
        let (pipe, user) = pipe_user(this);
        // SAFETY: caller passes a C string.
        let url = unsafe { text(url) };
        open(pipe, user, "web page", Some(url), overlay_event("web"));
    })
}

extern "C" fn activate_game_overlay_to_store(this: *mut Iface, app: u32) {
    guard("ActivateGameOverlayToStore", (), || {
        let (pipe, user) = pipe_user(this);
        let event = overlay_event("store").int("app_id", i64::from(app));
        open(pipe, user, "store", Some(store_url(app)), event);
    })
}

extern "C" fn activate_invite_dialog(this: *mut Iface, lobby: u64) {
    guard("ActivateGameOverlayInviteDialog", (), || {
        let (pipe, user) = pipe_user(this);
        let event = overlay_event("invite").id("lobby", lobby);
        open(pipe, user, "invite", None, event);
    })
}

extern "C" fn activate_connect_dialog(this: *mut Iface, connect: *const c_char) {
    guard("ActivateGameOverlayInviteDialogConnectString", (), || {
        let (pipe, user) = pipe_user(this);
        // SAFETY: caller passes a C string.
        let connect = unsafe { text(connect) };
        let event = overlay_event("invite").text("connect", &connect);
        open(pipe, user, "invite", None, event);
    })
}

/// Interface number of a friends version.
fn version_number(version: &str) -> u32 {
    version
        .strip_prefix("SteamFriends")
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// Implemented friends slot by name.
pub fn method(version: &str, name: &str) -> Option<Slot> {
    let number = version_number(version);
    // 001 lacks flag arguments.
    if number < 2 {
        return None;
    }
    let slot = match name {
        "GetPersonaName" => get_persona_name as Slot,
        "GetPersonaState" => get_persona_state as Slot,
        "GetFriendCount" => get_friend_count as Slot,
        "GetFriendByIndex" => {
            sret_slot!(get_friend_by_index, SteamIdRet, index: c_int, flags: c_int)
        }
        "GetFriendRelationship" => get_friend_relationship as Slot,
        "GetFriendPersonaState" => get_friend_persona_state as Slot,
        "GetFriendPersonaName" => get_friend_persona_name as Slot,
        "HasFriend" => has_friend as Slot,
        // Older ones use out pointers.
        "GetFriendGamePlayed" if number >= 5 => get_friend_game_played as Slot,
        "SetRichPresence" => set_rich_presence as Slot,
        "ClearRichPresence" => clear_rich_presence as Slot,
        "GetFriendRichPresence" => get_friend_rich_presence as Slot,
        "GetFriendRichPresenceKeyCount" => get_friend_rich_presence_key_count as Slot,
        "GetFriendRichPresenceKeyByIndex" => get_friend_rich_presence_key_by_index as Slot,
        "RequestFriendRichPresence" => request_friend_rich_presence as Slot,
        "ActivateGameOverlay" => activate_game_overlay as Slot,
        "ActivateGameOverlayToUser" => activate_game_overlay_to_user as Slot,
        "ActivateGameOverlayToWebPage" => activate_game_overlay_to_web_page as Slot,
        "ActivateGameOverlayToStore" => activate_game_overlay_to_store as Slot,
        "ActivateGameOverlayInviteDialog" => activate_invite_dialog as Slot,
        "ActivateGameOverlayInviteDialogConnectString" => activate_connect_dialog as Slot,
        "GetPlayerNickname" => player_nickname as Slot,
        "GetSmallFriendAvatar" => small_avatar as Slot,
        "GetMediumFriendAvatar" => medium_avatar as Slot,
        "GetLargeFriendAvatar" => large_avatar as Slot,
        "InviteUserToGame" => crate::invites::game_slot(),
        _ => {
            return crate::followers::method(name)
                .or_else(|| crate::community::method(number, name));
        }
    };
    Some(slot)
}

#[cfg(test)]
#[path = "friends_tests.rs"]
mod tests;
