//! `ISteamUserStats` methods.

use std::ffi::c_char;

use aureliaworks_abi::{Slot, SteamApiCall, slots};

use crate::avatars;
use crate::global_stats::{self, Value};
use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user, version_of};
use crate::leaderboards::{self, KEEP_BEST, MAX_DETAILS, MAX_USERS, NAME_MAX, REQUEST_USERS};
use crate::licensing;
use crate::log;
use crate::stats::{self, Own};

/// C string argument, else none.
fn name_of(ptr: *const c_char) -> Option<String> {
    // SAFETY: caller passes C string.
    unsafe { iface::c_str(ptr) }
}

/// Writes through a nullable pointer.
fn put<T>(out: *mut T, value: T) {
    if !out.is_null() {
        // SAFETY: caller passes valid pointer.
        unsafe { out.write(value) };
    }
}

extern "C" fn request_current_stats(this: *mut Iface) -> bool {
    guard("RequestCurrentStats", false, || {
        let (pipe, user) = pipe_user(this);
        stats::request_current(pipe, user)
    })
}

extern "C" fn get_stat_i32(_this: *mut Iface, name: *const c_char, out: *mut i32) -> bool {
    guard("GetStat", false, || {
        let Some(name) = name_of(name) else {
            return false;
        };
        stats::own(|own: &Own| stats::stat_i32(&own.snap, &name))
            .map(|v| put(out, v))
            .is_some()
    })
}

extern "C" fn get_stat_f32(_this: *mut Iface, name: *const c_char, out: *mut f32) -> bool {
    guard("GetStat", false, || {
        let Some(name) = name_of(name) else {
            return false;
        };
        stats::own(|own: &Own| stats::stat_f32(&own.snap, &name))
            .map(|v| put(out, v))
            .is_some()
    })
}

extern "C" fn set_stat_i32(_this: *mut Iface, name: *const c_char, value: i32) -> bool {
    guard("SetStat", false, || {
        let Some(name) = name_of(name) else {
            return false;
        };
        stats::own_mut(|own| own.set_i32(&name, value))
    })
}

extern "C" fn set_stat_f32(_this: *mut Iface, name: *const c_char, value: f32) -> bool {
    guard("SetStat", false, || {
        let Some(name) = name_of(name) else {
            return false;
        };
        stats::own_mut(|own| own.set_f32(&name, value))
    })
}

extern "C" fn get_achievement(_this: *mut Iface, name: *const c_char, out: *mut bool) -> bool {
    get_achievement_and_unlock_time(_this, name, out, std::ptr::null_mut())
}

extern "C" fn get_achievement_and_unlock_time(
    _this: *mut Iface,
    name: *const c_char,
    out: *mut bool,
    time: *mut u32,
) -> bool {
    guard("GetAchievement", false, || {
        let Some(name) = name_of(name) else {
            return false;
        };
        let Some((done, at)) = stats::own(|own: &Own| stats::achieved(&own.snap, &name)) else {
            return false;
        };
        put(out, done);
        put(time, at);
        true
    })
}

extern "C" fn set_achievement(_this: *mut Iface, name: *const c_char) -> bool {
    guard("SetAchievement", false, || {
        name_of(name).is_some_and(|n| stats::set_achieved(&n, true))
    })
}

extern "C" fn clear_achievement(_this: *mut Iface, name: *const c_char) -> bool {
    guard("ClearAchievement", false, || {
        name_of(name).is_some_and(|n| stats::set_achieved(&n, false))
    })
}

extern "C" fn store_stats(this: *mut Iface) -> bool {
    guard("StoreStats", false, || {
        let (pipe, user) = pipe_user(this);
        stats::store(pipe, user)
    })
}

extern "C" fn achievement_display_attribute(
    _this: *mut Iface,
    name: *const c_char,
    key: *const c_char,
) -> *const c_char {
    guard("GetAchievementDisplayAttribute", c"".as_ptr(), || {
        let (Some(name), Some(key)) = (name_of(name), name_of(key)) else {
            return c"".as_ptr();
        };
        let value = stats::own(|own: &Own| {
            let ach = own.achievement(&name)?;
            match key.as_str() {
                "name" => Some(ach.display_name.clone()),
                "desc" => Some(ach.description.clone()),
                "hidden" => Some(if ach.hidden { "1" } else { "0" }.to_string()),
                _ => None,
            }
        });
        licensing::intern(value.as_deref().unwrap_or_default())
    })
}

extern "C" fn num_achievements(_this: *mut Iface) -> u32 {
    guard("GetNumAchievements", 0, || {
        stats::own(|own: &Own| u32::try_from(own.snap.achievements.len()).ok()).unwrap_or(0)
    })
}

extern "C" fn achievement_name(_this: *mut Iface, index: u32) -> *const c_char {
    guard("GetAchievementName", c"".as_ptr(), || {
        let name = stats::own(|own: &Own| {
            let index = usize::try_from(index).ok()?;
            own.snap.achievements.get(index).map(|a| a.name.clone())
        });
        licensing::intern(name.as_deref().unwrap_or_default())
    })
}

extern "C" fn request_user_stats(this: *mut Iface, steam_id: u64) -> SteamApiCall {
    guard("RequestUserStats", 0, || {
        let (pipe, user) = pipe_user(this);
        stats::request_user(pipe, user, steam_id)
    })
}

extern "C" fn get_user_stat_i32(
    _this: *mut Iface,
    steam_id: u64,
    name: *const c_char,
    out: *mut i32,
) -> bool {
    guard("GetUserStat", false, || {
        let (Some(name), Some(snap)) = (name_of(name), stats::snapshot_of(steam_id)) else {
            return false;
        };
        stats::stat_i32(&snap, &name).map(|v| put(out, v)).is_some()
    })
}

extern "C" fn get_user_stat_f32(
    _this: *mut Iface,
    steam_id: u64,
    name: *const c_char,
    out: *mut f32,
) -> bool {
    guard("GetUserStat", false, || {
        let (Some(name), Some(snap)) = (name_of(name), stats::snapshot_of(steam_id)) else {
            return false;
        };
        stats::stat_f32(&snap, &name).map(|v| put(out, v)).is_some()
    })
}

extern "C" fn get_user_achievement(
    this: *mut Iface,
    steam_id: u64,
    name: *const c_char,
    out: *mut bool,
) -> bool {
    get_user_achievement_and_unlock_time(this, steam_id, name, out, std::ptr::null_mut())
}

extern "C" fn get_user_achievement_and_unlock_time(
    _this: *mut Iface,
    steam_id: u64,
    name: *const c_char,
    out: *mut bool,
    time: *mut u32,
) -> bool {
    guard("GetUserAchievement", false, || {
        let (Some(name), Some(snap)) = (name_of(name), stats::snapshot_of(steam_id)) else {
            return false;
        };
        let Some((done, at)) = stats::achieved(&snap, &name) else {
            return false;
        };
        put(out, done);
        put(time, at);
        true
    })
}

/// Not sent: wipes the account.
extern "C" fn reset_all_stats(_this: *mut Iface, _achievements: bool) -> bool {
    guard("ResetAllStats", false, || {
        log::once("stats:reset", "ResetAllStats refused: not supported");
        false
    })
}

extern "C" fn get_achievement_icon(this: *mut Iface, name: *const c_char) -> i32 {
    guard("GetAchievementIcon", 0, || {
        let Some(name) = name_of(name) else {
            return 0;
        };
        let Some((done, _)) = stats::own(|own: &Own| stats::achieved(&own.snap, &name)) else {
            return 0;
        };
        let (pipe, user) = pipe_user(this);
        avatars::achievement_icon(pipe, user, &name, done)
    })
}

extern "C" fn indicate_achievement_progress(
    this: *mut Iface,
    name: *const c_char,
    current: u32,
    max: u32,
) -> bool {
    guard("IndicateAchievementProgress", false, || {
        let Some(name) = name_of(name) else {
            return false;
        };
        stats::indicate_progress(pipe_user(this).0, &name, current, max)
    })
}

/// Board name within Steam's limit.
fn board_name(ptr: *const c_char) -> Option<String> {
    name_of(ptr).filter(|n| !n.is_empty() && n.len() < NAME_MAX)
}

extern "C" fn find_or_create_leaderboard(
    this: *mut Iface,
    name: *const c_char,
    sort: i32,
    display: i32,
) -> SteamApiCall {
    guard("FindOrCreateLeaderboard", 0, || {
        let Some(name) = board_name(name) else {
            return 0;
        };
        let (pipe, user) = pipe_user(this);
        leaderboards::find(pipe, user, &name, Some((sort, display)))
    })
}

extern "C" fn find_leaderboard(this: *mut Iface, name: *const c_char) -> SteamApiCall {
    guard("FindLeaderboard", 0, || {
        let Some(name) = board_name(name) else {
            return 0;
        };
        let (pipe, user) = pipe_user(this);
        leaderboards::find(pipe, user, &name, None)
    })
}

extern "C" fn leaderboard_name(_this: *mut Iface, board: u64) -> *const c_char {
    guard("GetLeaderboardName", c"".as_ptr(), || {
        let name = leaderboards::board(board).map(|b| b.name);
        licensing::intern(name.as_deref().unwrap_or_default())
    })
}

extern "C" fn leaderboard_entry_count(_this: *mut Iface, board: u64) -> i32 {
    guard("GetLeaderboardEntryCount", 0, || {
        leaderboards::board(board).map_or(0, |b| b.entries)
    })
}

extern "C" fn leaderboard_sort_method(_this: *mut Iface, board: u64) -> i32 {
    guard("GetLeaderboardSortMethod", 0, || {
        leaderboards::board(board).map_or(0, |b| b.sort)
    })
}

extern "C" fn leaderboard_display_type(_this: *mut Iface, board: u64) -> i32 {
    guard("GetLeaderboardDisplayType", 0, || {
        leaderboards::board(board).map_or(0, |b| b.display)
    })
}

extern "C" fn download_leaderboard_entries(
    this: *mut Iface,
    board: u64,
    request: i32,
    start: i32,
    end: i32,
) -> SteamApiCall {
    guard("DownloadLeaderboardEntries", 0, || {
        let (pipe, user) = pipe_user(this);
        leaderboards::download(pipe, user, board, request, (start, end), &[])
    })
}

extern "C" fn download_leaderboard_entries_for_users(
    this: *mut Iface,
    board: u64,
    users: *const u64,
    count: i32,
) -> SteamApiCall {
    guard("DownloadLeaderboardEntriesForUsers", 0, || {
        let Some(count) = usize::try_from(count).ok().filter(|n| *n <= MAX_USERS) else {
            return 0;
        };
        if users.is_null() || count == 0 {
            return 0;
        }
        // SAFETY: caller passes `count` IDs.
        let ids = unsafe { std::slice::from_raw_parts(users, count) }.to_vec();
        let (pipe, user) = pipe_user(this);
        leaderboards::download(pipe, user, board, REQUEST_USERS, (0, 0), &ids)
    })
}

extern "C" fn get_downloaded_leaderboard_entry(
    this: *mut Iface,
    entries: u64,
    index: i32,
    out: *mut u8,
    details: *mut i32,
    max: i32,
) -> bool {
    guard("GetDownloadedLeaderboardEntry", false, || {
        let Some(row) = leaderboards::row(entries, index) else {
            return false;
        };
        // UGC field came with AttachLeaderboardUGC.
        let with_ugc = version_of(this)
            .and_then(slots)
            .is_some_and(|s| s.contains(&"AttachLeaderboardUGC"));
        if !out.is_null() {
            let bytes = leaderboards::entry_bytes(&row, with_ugc);
            // SAFETY: caller passes a LeaderboardEntry_t.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
        }
        let room = usize::try_from(max).unwrap_or(0);
        if !details.is_null() {
            for (i, d) in row.details.iter().take(room).enumerate() {
                // SAFETY: caller has `max` slots.
                unsafe { details.add(i).write(*d) };
            }
        }
        true
    })
}

/// Details from the caller's array.
fn details_of(ptr: *const i32, count: i32) -> Option<Vec<i32>> {
    let count = usize::try_from(count).ok().filter(|n| *n <= MAX_DETAILS)?;
    if count == 0 || ptr.is_null() {
        return Some(Vec::new());
    }
    // SAFETY: caller passes `count` ints.
    Some(unsafe { std::slice::from_raw_parts(ptr, count) }.to_vec())
}

extern "C" fn upload_leaderboard_score(
    this: *mut Iface,
    board: u64,
    method: i32,
    score: i32,
    details: *const i32,
    count: i32,
) -> SteamApiCall {
    guard("UploadLeaderboardScore", 0, || {
        let Some(details) = details_of(details, count) else {
            return 0;
        };
        let (pipe, user) = pipe_user(this);
        leaderboards::upload(pipe, user, board, method, score, &details)
    })
}

extern "C" fn attach_leaderboard_ugc(this: *mut Iface, board: u64, ugc: u64) -> SteamApiCall {
    guard("AttachLeaderboardUGC", 0, || {
        let (pipe, user) = pipe_user(this);
        leaderboards::attach_ugc(pipe, user, board, ugc)
    })
}

extern "C" fn number_of_current_players(this: *mut Iface) -> SteamApiCall {
    guard("GetNumberOfCurrentPlayers", 0, || {
        let (pipe, user) = pipe_user(this);
        leaderboards::player_count(pipe, user)
    })
}

/// Version 005: no upload method.
extern "C" fn upload_leaderboard_score_v005(
    this: *mut Iface,
    board: u64,
    score: i32,
    details: *const i32,
    count: i32,
) -> SteamApiCall {
    upload_leaderboard_score(this, board, KEEP_BEST, score, details, count)
}

extern "C" fn request_global_achievement_percentages(this: *mut Iface) -> SteamApiCall {
    guard("RequestGlobalAchievementPercentages", 0, || {
        let (pipe, user) = pipe_user(this);
        global_stats::request_percents(pipe, user)
    })
}

/// Fills one ranked achievement; iterator.
fn ranked_info(
    index: i32,
    name: *mut c_char,
    len: u32,
    percent: *mut f32,
    achieved: *mut bool,
) -> i32 {
    let Some((api_name, value)) = global_stats::ranked(index) else {
        return -1;
    };
    let room = usize::try_from(len).unwrap_or(0);
    if !name.is_null() && room > 0 {
        let n = api_name.len().min(room - 1);
        // SAFETY: caller has `len` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(api_name.as_ptr().cast(), name, n);
            name.add(n).write(0);
        }
    }
    put(percent, value);
    let done = stats::own(|own: &Own| stats::achieved(&own.snap, &api_name));
    put(achieved, done.is_some_and(|d| d.0));
    index
}

extern "C" fn most_achieved_info(
    _this: *mut Iface,
    name: *mut c_char,
    len: u32,
    percent: *mut f32,
    achieved: *mut bool,
) -> i32 {
    guard("GetMostAchievedAchievementInfo", -1, || {
        ranked_info(0, name, len, percent, achieved)
    })
}

extern "C" fn next_most_achieved_info(
    _this: *mut Iface,
    previous: i32,
    name: *mut c_char,
    len: u32,
    percent: *mut f32,
    achieved: *mut bool,
) -> i32 {
    guard("GetNextMostAchievedAchievementInfo", -1, || {
        let Some(next) = previous.checked_add(1).filter(|n| *n > 0) else {
            return -1;
        };
        ranked_info(next, name, len, percent, achieved)
    })
}

extern "C" fn achievement_achieved_percent(
    _this: *mut Iface,
    name: *const c_char,
    out: *mut f32,
) -> bool {
    guard("GetAchievementAchievedPercent", false, || {
        name_of(name)
            .and_then(|n| global_stats::percent(&n))
            .map(|p| put(out, p))
            .is_some()
    })
}

extern "C" fn request_global_stats(this: *mut Iface, days: i32) -> SteamApiCall {
    guard("RequestGlobalStats", 0, || {
        let (pipe, user) = pipe_user(this);
        global_stats::request_stats(pipe, user, days)
    })
}

extern "C" fn global_stat_i64(_this: *mut Iface, name: *const c_char, out: *mut i64) -> bool {
    guard("GetGlobalStat", false, || {
        match name_of(name).and_then(|n| global_stats::value(&n)) {
            Some(Value::Int(v)) => {
                put(out, v);
                true
            }
            _ => false,
        }
    })
}

extern "C" fn global_stat_f64(_this: *mut Iface, name: *const c_char, out: *mut f64) -> bool {
    guard("GetGlobalStat", false, || {
        match name_of(name).and_then(|n| global_stats::value(&n)) {
            Some(Value::Double(v)) => {
                put(out, v);
                true
            }
            _ => false,
        }
    })
}

/// Writes history into `bytes` bytes.
fn history_into<T>(
    name: *const c_char,
    out: *mut T,
    bytes: u32,
    pick: impl Fn(Value) -> Option<T>,
) -> i32 {
    let Some(values) = name_of(name).and_then(|n| global_stats::history(&n)) else {
        return 0;
    };
    if out.is_null() {
        return 0;
    }
    let room = usize::try_from(bytes).unwrap_or(0) / std::mem::size_of::<T>();
    let mut written = 0;
    for value in values.into_iter().take(room) {
        let Some(v) = pick(value) else {
            return 0;
        };
        // SAFETY: caller has `bytes` bytes.
        unsafe { out.add(written).write(v) };
        written += 1;
    }
    i32::try_from(written).unwrap_or(0)
}

extern "C" fn global_stat_history_i64(
    _this: *mut Iface,
    name: *const c_char,
    out: *mut i64,
    bytes: u32,
) -> i32 {
    guard("GetGlobalStatHistory", 0, || {
        history_into(name, out, bytes, |v| match v {
            Value::Int(i) => Some(i),
            Value::Double(_) => None,
        })
    })
}

extern "C" fn global_stat_history_f64(
    _this: *mut Iface,
    name: *const c_char,
    out: *mut f64,
    bytes: u32,
) -> i32 {
    guard("GetGlobalStatHistory", 0, || {
        history_into(name, out, bytes, |v| match v {
            Value::Double(d) => Some(d),
            Value::Int(_) => None,
        })
    })
}

/// Implemented user stats slot by name.
pub fn method(version: &str, name: &str) -> Option<Slot> {
    if version == "STEAMUSERSTATS_INTERFACE_VERSION005" && name == "UploadLeaderboardScore" {
        return Some(upload_leaderboard_score_v005 as Slot);
    }
    let slot = match name {
        "GetAchievementIcon" => get_achievement_icon as Slot,
        "IndicateAchievementProgress" => indicate_achievement_progress as Slot,
        "FindOrCreateLeaderboard" => find_or_create_leaderboard as Slot,
        "FindLeaderboard" => find_leaderboard as Slot,
        "GetLeaderboardName" => leaderboard_name as Slot,
        "GetLeaderboardEntryCount" => leaderboard_entry_count as Slot,
        "GetLeaderboardSortMethod" => leaderboard_sort_method as Slot,
        "GetLeaderboardDisplayType" => leaderboard_display_type as Slot,
        "DownloadLeaderboardEntries" => download_leaderboard_entries as Slot,
        "DownloadLeaderboardEntriesForUsers" => download_leaderboard_entries_for_users as Slot,
        "GetDownloadedLeaderboardEntry" => get_downloaded_leaderboard_entry as Slot,
        "UploadLeaderboardScore" => upload_leaderboard_score as Slot,
        "RequestGlobalAchievementPercentages" => request_global_achievement_percentages as Slot,
        "GetMostAchievedAchievementInfo" => most_achieved_info as Slot,
        "GetNextMostAchievedAchievementInfo" => next_most_achieved_info as Slot,
        "GetAchievementAchievedPercent" => achievement_achieved_percent as Slot,
        "RequestGlobalStats" => request_global_stats as Slot,
        "GetGlobalStatInt64" => global_stat_i64 as Slot,
        "GetGlobalStatDouble" => global_stat_f64 as Slot,
        "GetGlobalStatHistoryInt64" => global_stat_history_i64 as Slot,
        "GetGlobalStatHistoryDouble" => global_stat_history_f64 as Slot,
        "RequestCurrentStats" => request_current_stats as Slot,
        "GetStatInt32" => get_stat_i32 as Slot,
        "GetStatFloat" => get_stat_f32 as Slot,
        "SetStatInt32" => set_stat_i32 as Slot,
        "SetStatFloat" => set_stat_f32 as Slot,
        "GetAchievement" => get_achievement as Slot,
        "GetAchievementAndUnlockTime" => get_achievement_and_unlock_time as Slot,
        "SetAchievement" => set_achievement as Slot,
        "ClearAchievement" => clear_achievement as Slot,
        "StoreStats" => store_stats as Slot,
        "GetAchievementDisplayAttribute" => achievement_display_attribute as Slot,
        "GetNumAchievements" => num_achievements as Slot,
        "GetAchievementName" => achievement_name as Slot,
        "RequestUserStats" => request_user_stats as Slot,
        "GetUserStatInt32" => get_user_stat_i32 as Slot,
        "GetUserStatFloat" => get_user_stat_f32 as Slot,
        "GetUserAchievement" => get_user_achievement as Slot,
        "GetUserAchievementAndUnlockTime" => get_user_achievement_and_unlock_time as Slot,
        "ResetAllStats" => reset_all_stats as Slot,
        "AttachLeaderboardUGC" => attach_leaderboard_ugc as Slot,
        "GetNumberOfCurrentPlayers" => number_of_current_players as Slot,
        _ => return None,
    };
    Some(slot)
}

/// New interface without `RequestCurrentStats`.
pub fn on_created(version: &str, pipe: i32, user: i32) {
    let fetches_itself = slots(version).is_some_and(|s| !s.contains(&"RequestCurrentStats"));
    if fetches_itself && user != 0 {
        stats::request_current(pipe, user);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_daemon_fails_closed() {
        let this = std::ptr::null_mut();
        let name = c"NumGames".as_ptr();
        let mut i = 7;
        let mut f = 7.0f32;
        let mut b = true;
        let mut t = 7u32;
        assert!(!request_current_stats(this));
        assert!(!get_stat_i32(this, name, &mut i));
        assert!(!get_stat_f32(this, name, &mut f));
        assert!(!set_stat_i32(this, name, 1));
        assert!(!set_stat_f32(this, name, 1.0));
        assert!(!get_achievement_and_unlock_time(this, name, &mut b, &mut t));
        assert!(!set_achievement(this, name));
        assert!(!clear_achievement(this, name));
        assert!(!store_stats(this));
        assert_eq!(num_achievements(this), 0);
        assert!(!get_user_stat_i32(this, 5, name, &mut i));
        assert!(!get_user_achievement(this, 5, name, &mut b));
        assert!(!reset_all_stats(this, true));
        assert_eq!((i, f, b, t), (7, 7.0, true, 7), "outputs untouched");
        let attr = achievement_display_attribute(this, name, c"name".as_ptr());
        // SAFETY: interned C string.
        assert!(unsafe { std::ffi::CStr::from_ptr(attr) }.is_empty());
    }

    #[test]
    fn every_table_wires_reads() {
        for v in 3..=13 {
            let version = format!("STEAMUSERSTATS_INTERFACE_VERSION{v:03}");
            let names = slots(&version).unwrap();
            for needed in [
                "GetStatInt32",
                "GetStatFloat",
                "GetAchievement",
                "StoreStats",
            ] {
                assert!(names.contains(&needed), "{version} {needed}");
                assert!(method(&version, needed).is_some());
            }
        }
    }
}
