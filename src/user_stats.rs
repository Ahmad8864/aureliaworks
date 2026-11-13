//! `ISteamUserStats` methods.

use std::ffi::c_char;

use aurelia_steamworks_abi::{Slot, SteamApiCall, slots};

use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user};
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

/// Implemented user stats slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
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
                assert!(method(needed).is_some());
            }
        }
    }
}
