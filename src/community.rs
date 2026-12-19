//! Groups, recent players and user lookups.
//!
//! The rest of `ISteamFriends`.

use std::collections::HashMap;
use std::ffi::{c_char, c_int};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use aureliaworks_abi::{API_CALL_INVALID, HSteamPipe, HSteamUser, Slot, SteamApiCall};

use crate::friends;
use crate::game_calls::{self, cmd};
use crate::guard::guard;
use crate::iface::{Iface, pipe_user};
use crate::ipc::{Fields, FriendEntry};
use crate::licensing;
use crate::pack::Packed;
use crate::state::state;
use crate::stubs::SteamIdRet;

/// Callback ids, probe-checked.
pub mod cb {
    pub const OFFICERS: i32 = 335;
    pub const ACTIVITY: i32 = 341;
    pub const PERSONA_NAME: i32 = 347;
    pub const PROFILE_ITEMS: i32 = 351;
}

/// `EPersonaChange` bits.
mod change {
    pub const NAME: u32 = 0x0001;
    pub const STEAM_LEVEL: u32 = 0x2000;
}

/// `EResult` values used here.
mod eresult {
    pub const OK: i32 = 1;
    pub const FAIL: i32 = 2;
    pub const ACCESS_DENIED: i32 = 15;
}

/// `k_EAccountTypeClan`.
const CLAN_ACCOUNT: u64 = 7;
/// Groups the daemon counts per call.
const MAX_CLANS: usize = 100;
/// Unanswered lookups are repeated later.
const ASK_AGAIN: Duration = Duration::from_secs(30);

/// Online, in game, chatting.
type Counts = [u32; 3];

#[derive(Default)]
struct Known {
    names: HashMap<u64, String>,
    levels: HashMap<u64, u32>,
    officers: HashMap<u64, u32>,
    counts: HashMap<u64, Counts>,
    asked: HashMap<(u8, u64), Instant>,
}

static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);

fn known() -> MutexGuard<'static, Known> {
    KNOWN.lock().unwrap_or_else(|e| e.into_inner())
}

/// SteamID of a group, not a user.
pub fn is_clan(id: u64) -> bool {
    (id >> 52) & 0xF == CLAN_ACCOUNT
}

/// Name from an earlier lookup.
pub fn looked_up_name(id: u64) -> Option<String> {
    known().names.get(&id).cloned()
}

/// Whether to ask for this now.
fn may_ask(asked: &mut HashMap<(u8, u64), Instant>, key: (u8, u64), now: Instant) -> bool {
    let recent = asked
        .get(&key)
        .is_some_and(|at| now.duration_since(*at) < ASK_AGAIN);
    if !recent {
        asked.insert(key, now);
    }
    !recent
}

/// Asks once, then posts 304.
fn look_up(
    (pipe, user): (HSteamPipe, HSteamUser),
    command: u8,
    id: u64,
    changed: u32,
    keep: impl FnOnce(&mut Known, &mut Fields) + Send + 'static,
) -> bool {
    if !may_ask(&mut known().asked, (command, id), Instant::now()) {
        return true;
    }
    let body = id.to_le_bytes();
    let sent = game_calls::send(pipe, user, command, &body, move |result, body| {
        if result != eresult::OK {
            return;
        }
        keep(&mut known(), &mut Fields::new(body));
        let data = friends::persona_change(id, changed);
        state().post_callback(pipe, friends::PERSONA_CHANGE, &data);
    });
    if !sent {
        known().asked.remove(&(command, id));
    }
    sent
}

/// Groups the user joined.
fn clans(this: *const Iface) -> Vec<FriendEntry> {
    const MEMBER: u32 = 3;
    let (pipe, user) = pipe_user(this);
    let Some(roster) = friends::friends(pipe, user) else {
        return Vec::new();
    };
    let mut list = roster.entries;
    list.retain(|e| is_clan(e.steam_id) && e.relationship == MEMBER);
    // The roster has no order.
    list.sort_by_key(|e| e.steam_id);
    list
}

extern "C" fn clan_count(this: *mut Iface) -> c_int {
    guard("GetClanCount", 0, || clans(this).len() as c_int)
}

extern "C" fn clan_by_index(this: *mut Iface, index: c_int) -> SteamIdRet {
    guard("GetClanByIndex", SteamIdRet::default(), || {
        let index = usize::try_from(index).ok();
        let id = index.and_then(|i| clans(this).get(i).map(|e| e.steam_id));
        SteamIdRet(id.unwrap_or(0).to_le_bytes())
    })
}

extern "C" fn clan_name(this: *mut Iface, id: u64) -> *const c_char {
    guard("GetClanName", c"".as_ptr(), || {
        let clan = clans(this).into_iter().find(|e| e.steam_id == id);
        licensing::intern(&clan.map(|e| e.name).unwrap_or_default())
    })
}

/// `ClanOfficerListResponse_t` bytes.
fn officers_bytes(clan: u64, result: i32, count: u32) -> Vec<u8> {
    Packed::new()
        .steam_id(clan)
        .u32(count)
        .bool(result == eresult::OK)
        .finish()
}

extern "C" fn request_officers(this: *mut Iface, clan: u64) -> SteamApiCall {
    guard("RequestClanOfficerList", API_CALL_INVALID, || {
        let (pipe, user) = pipe_user(this);
        let build = move |result, body: &[u8]| {
            let count = Fields::new(body).u64().unwrap_or(0);
            let count = u32::try_from(count).unwrap_or(u32::MAX);
            if result == eresult::OK {
                known().officers.insert(clan, count);
            }
            officers_bytes(clan, result, count)
        };
        let body = clan.to_le_bytes();
        game_calls::api_call(pipe, user, cmd::CLAN_OFFICERS, &body, cb::OFFICERS, build)
    })
}

/// Steam names only the count.
extern "C" fn officer_count(_this: *mut Iface, clan: u64) -> c_int {
    guard("GetClanOfficerCount", 0, || {
        known().officers.get(&clan).map_or(0, |n| *n as c_int)
    })
}

/// Per-group counts from the daemon.
fn parse_counts(body: &[u8]) -> Vec<(u64, Counts)> {
    let mut f = Fields::new(body);
    let count = f.u32().unwrap_or(0);
    (0..count)
        .map_while(|_| Some((f.u64()?, [f.u32()?, f.u32()?, f.u32()?])))
        .collect()
}

extern "C" fn download_activity(this: *mut Iface, ids: *const u64, count: c_int) -> SteamApiCall {
    guard("DownloadClanActivityCounts", API_CALL_INVALID, || {
        let count = usize::try_from(count).unwrap_or(0).min(MAX_CLANS);
        if ids.is_null() || count == 0 {
            return API_CALL_INVALID;
        }
        let (pipe, user) = pipe_user(this);
        let mut body = (count as u32).to_le_bytes().to_vec();
        for i in 0..count {
            // SAFETY: caller passes `count` SteamIDs.
            let id = unsafe { ids.add(i).read_unaligned() };
            body.extend_from_slice(&id.to_le_bytes());
        }
        let build = |result, body: &[u8]| {
            known().counts.extend(parse_counts(body));
            vec![u8::from(result == eresult::OK)]
        };
        game_calls::api_call(pipe, user, cmd::CLAN_ACTIVITY, &body, cb::ACTIVITY, build)
    })
}

extern "C" fn activity(
    _this: *mut Iface,
    clan: u64,
    online: *mut c_int,
    in_game: *mut c_int,
    chatting: *mut c_int,
) -> bool {
    guard("GetClanActivityCounts", false, || {
        let Some(counts) = known().counts.get(&clan).copied() else {
            return false;
        };
        for (out, value) in [online, in_game, chatting].into_iter().zip(counts) {
            if !out.is_null() {
                // SAFETY: caller passes int outputs.
                unsafe { out.write_unaligned(value as c_int) };
            }
        }
        true
    })
}

/// One recently played-with user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Played {
    id: u64,
    time: u32,
    app: u32,
}

fn parse_played(body: &[u8]) -> Vec<Played> {
    let mut f = Fields::new(body);
    let count = f.u32().unwrap_or(0);
    (0..count)
        .map_while(|_| {
            Some(Played {
                id: f.u64()?,
                time: f.u32()?,
                app: f.u32()?,
            })
        })
        .collect()
}

fn played(this: *const Iface) -> Vec<Played> {
    let (pipe, user) = pipe_user(this);
    let body = game_calls::cached(pipe, user, cmd::PLAYED_WITH_LIST);
    body.map(|b| parse_played(&b)).unwrap_or_default()
}

extern "C" fn set_played_with(this: *mut Iface, id: u64) {
    guard("SetPlayedWith", (), || {
        let (pipe, user) = pipe_user(this);
        if id == 0 || id == licensing::steam_id() {
            return;
        }
        // Games repeat this every round.
        if !may_ask(&mut known().asked, (cmd::PLAYED_WITH, id), Instant::now()) {
            return;
        }
        let body = id.to_le_bytes();
        game_calls::send(pipe, user, cmd::PLAYED_WITH, &body, |_, _| {
            game_calls::forget(cmd::PLAYED_WITH_LIST);
        });
    })
}

extern "C" fn coplay_count(this: *mut Iface) -> c_int {
    guard("GetCoplayFriendCount", 0, || played(this).len() as c_int)
}

extern "C" fn coplay_friend(this: *mut Iface, index: c_int) -> SteamIdRet {
    guard("GetCoplayFriend", SteamIdRet::default(), || {
        let index = usize::try_from(index).ok();
        let id = index.and_then(|i| played(this).get(i).map(|p| p.id));
        SteamIdRet(id.unwrap_or(0).to_le_bytes())
    })
}

extern "C" fn coplay_time(this: *mut Iface, id: u64) -> c_int {
    guard("GetFriendCoplayTime", 0, || {
        let user = played(this).into_iter().find(|p| p.id == id);
        user.map_or(0, |p| p.time as c_int)
    })
}

extern "C" fn coplay_game(this: *mut Iface, id: u64) -> u32 {
    guard("GetFriendCoplayGame", 0, || {
        let user = played(this).into_iter().find(|p| p.id == id);
        user.map_or(0, |p| p.app)
    })
}

/// True while the answer is pending.
extern "C" fn request_user(this: *mut Iface, id: u64, _name_only: bool) -> bool {
    guard("RequestUserInformation", false, || {
        let (pipe, user) = pipe_user(this);
        if !friends::name_of(pipe, user, id).is_empty() {
            return false;
        }
        look_up(
            (pipe, user),
            cmd::USER_NAME,
            id,
            change::NAME,
            move |k, f| {
                if let Some(name) = f.blob() {
                    let name = String::from_utf8_lossy(name).into_owned();
                    k.names.insert(id, name);
                }
            },
        )
    })
}

/// Zero until Steam answers.
extern "C" fn friend_level(this: *mut Iface, id: u64) -> c_int {
    guard("GetFriendSteamLevel", 0, || {
        if let Some(level) = known().levels.get(&id) {
            return *level as c_int;
        }
        let target = pipe_user(this);
        look_up(
            target,
            cmd::FRIEND_LEVEL,
            id,
            change::STEAM_LEVEL,
            move |k, f| {
                let level = f.u64().and_then(|v| u32::try_from(v).ok());
                k.levels.insert(id, level.unwrap_or(0));
            },
        );
        0
    })
}

/// Finished at once, not failed.
fn refuse(this: *const Iface, callback: i32, data: &[u8]) -> SteamApiCall {
    let (pipe, _) = pipe_user(this);
    let mut s = state();
    let call = s.start_call(pipe);
    if call != API_CALL_INVALID {
        s.finish_call(call, callback, data, false);
    }
    call
}

/// Games may not rename the account.
extern "C" fn set_persona_name(this: *mut Iface, _name: *const c_char) -> SteamApiCall {
    guard("SetPersonaName", API_CALL_INVALID, || {
        let data = Packed::new()
            .bool(false)
            .bool(false)
            .i32(eresult::ACCESS_DENIED)
            .finish();
        refuse(this, cb::PERSONA_NAME, &data)
    })
}

/// No profile items are fetched.
extern "C" fn profile_items(this: *mut Iface, id: u64) -> SteamApiCall {
    guard("RequestEquippedProfileItems", API_CALL_INVALID, || {
        let data = Packed::new()
            .i32(eresult::FAIL)
            .steam_id(id)
            .bytes(&[], 8)
            .finish();
        refuse(this, cb::PROFILE_ITEMS, &data)
    })
}

/// Implemented community slot by name.
pub fn method(number: u32, name: &str) -> Option<Slot> {
    let slot = match name {
        "GetClanCount" => clan_count as Slot,
        "GetClanByIndex" => sret_slot!(clan_by_index, SteamIdRet, index: c_int),
        "GetClanName" => clan_name as Slot,
        "RequestClanOfficerList" => request_officers as Slot,
        "GetClanOfficerCount" => officer_count as Slot,
        "DownloadClanActivityCounts" => download_activity as Slot,
        "GetClanActivityCounts" => activity as Slot,
        "SetPlayedWith" => set_played_with as Slot,
        "GetCoplayFriendCount" => coplay_count as Slot,
        "GetCoplayFriend" => sret_slot!(coplay_friend, SteamIdRet, index: c_int),
        "GetFriendCoplayTime" => coplay_time as Slot,
        "GetFriendCoplayGame" => coplay_game as Slot,
        "RequestUserInformation" => request_user as Slot,
        "GetFriendSteamLevel" => friend_level as Slot,
        // Returns nothing before 012.
        "SetPersonaName" if number >= 12 => set_persona_name as Slot,
        "RequestEquippedProfileItems" => profile_items as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAN: u64 = 103_582_791_429_521_408;

    #[test]
    fn callback_layouts() {
        let b = officers_bytes(CLAN, 1, 4);
        assert_eq!((b.len(), b[8], b[12]), (16, 4, 1));
        let items = Packed::new().i32(2).steam_id(9).bytes(&[], 8).finish();
        assert_eq!((items.len(), items[4]), (20, 9));
        let name = Packed::new().bool(false).bool(false).i32(15).finish();
        assert_eq!((name.len(), name[4]), (8, 15));
    }

    #[test]
    fn lists_parse_and_stop_short() {
        let mut body = 2u32.to_le_bytes().to_vec();
        body.extend_from_slice(&CLAN.to_le_bytes());
        for v in [3u32, 2, 1] {
            body.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(parse_counts(&body), [(CLAN, [3, 2, 1])]);
        let mut body = 1u32.to_le_bytes().to_vec();
        body.extend_from_slice(&9u64.to_le_bytes());
        body.extend_from_slice(&100u32.to_le_bytes());
        body.extend_from_slice(&480u32.to_le_bytes());
        let want = Played {
            id: 9,
            time: 100,
            app: 480,
        };
        assert_eq!(parse_played(&body), [want]);
        assert!(parse_played(&[]).is_empty());
    }

    #[test]
    fn questions_wait_between_repeats() {
        let mut asked = HashMap::new();
        let now = Instant::now();
        assert!(may_ask(&mut asked, (1, 5), now));
        assert!(!may_ask(&mut asked, (1, 5), now));
        assert!(may_ask(&mut asked, (2, 5), now));
        assert!(may_ask(&mut asked, (1, 5), now + ASK_AGAIN));
    }

    #[test]
    fn groups_by_account_type() {
        assert!(is_clan(CLAN));
        assert!(!is_clan(76_561_197_960_287_930));
    }
}
