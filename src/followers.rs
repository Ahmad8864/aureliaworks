//! Followers in `ISteamFriends`.

use aureliaworks_abi::{API_CALL_INVALID, Slot, SteamApiCall};

use crate::game_calls::{self, cmd};
use crate::guard::guard;
use crate::iface::{Iface, pipe_user};
use crate::ipc::Fields;
use crate::pack::Packed;

/// Callback ids, probe-checked.
pub mod cb {
    pub const COUNT: i32 = 344;
    pub const IS_FOLLOWING: i32 = 345;
    pub const FOLLOWING: i32 = 346;
}

/// `k_cEnumerateFollowersMax`.
const FOLLOWING_MAX: usize = 50;

fn clamp(v: u64) -> i32 {
    i32::try_from(v).unwrap_or(i32::MAX)
}

/// `FriendsGetFollowerCount_t` bytes.
fn count_bytes(id: u64, result: i32, body: &[u8]) -> Vec<u8> {
    let count = clamp(Fields::new(body).u64().unwrap_or(0));
    Packed::new().i32(result).steam_id(id).i32(count).finish()
}

/// `FriendsIsFollowing_t` bytes.
fn following_bytes(id: u64, result: i32, body: &[u8]) -> Vec<u8> {
    let yes = Fields::new(body).u64().is_some_and(|v| v != 0);
    Packed::new().i32(result).steam_id(id).bool(yes).finish()
}

/// `FriendsEnumerateFollowingList_t` bytes.
fn list_bytes(result: i32, body: &[u8]) -> Vec<u8> {
    let mut f = Fields::new(body);
    let total = f.u32().unwrap_or(0);
    let count = f.u32().unwrap_or(0);
    let ids: Vec<u64> = (0..count)
        .map_while(|_| f.u64())
        .take(FOLLOWING_MAX)
        .collect();
    let mut out = Packed::new().i32(result);
    for i in 0..FOLLOWING_MAX {
        out = out.steam_id(ids.get(i).copied().unwrap_or(0));
    }
    out.i32(clamp(ids.len() as u64)).u32(total).finish()
}

extern "C" fn follower_count(this: *mut Iface, id: u64) -> SteamApiCall {
    guard("GetFollowerCount", API_CALL_INVALID, || {
        let (pipe, user) = pipe_user(this);
        let build = move |result, body: &[u8]| count_bytes(id, result, body);
        let body = id.to_le_bytes();
        game_calls::api_call(pipe, user, cmd::FOLLOWER_COUNT, &body, cb::COUNT, build)
    })
}

extern "C" fn is_following(this: *mut Iface, id: u64) -> SteamApiCall {
    guard("IsFollowing", API_CALL_INVALID, || {
        let (pipe, user) = pipe_user(this);
        let build = move |result, body: &[u8]| following_bytes(id, result, body);
        let body = id.to_le_bytes();
        let callback = cb::IS_FOLLOWING;
        game_calls::api_call(pipe, user, cmd::IS_FOLLOWING, &body, callback, build)
    })
}

extern "C" fn following(this: *mut Iface, start: u32) -> SteamApiCall {
    guard("EnumerateFollowingList", API_CALL_INVALID, || {
        let (pipe, user) = pipe_user(this);
        let body = start.to_le_bytes();
        game_calls::api_call(pipe, user, cmd::FOLLOWING, &body, cb::FOLLOWING, list_bytes)
    })
}

/// Implemented follower slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "GetFollowerCount" => follower_count as Slot,
        "IsFollowing" => is_following as Slot,
        "EnumerateFollowingList" => following as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_layouts() {
        let count = count_bytes(9, 1, &300u64.to_le_bytes());
        assert_eq!(count.len(), 16);
        assert_eq!((count[0], count[4]), (1, 9));
        assert_eq!(&count[12..], &300i32.to_le_bytes());
        let yes = following_bytes(9, 1, &1u64.to_le_bytes());
        assert_eq!((yes.len(), yes[12]), (16, 1));
        assert_eq!(following_bytes(9, 2, &[])[12], 0);
        let mut body = 70i32.to_le_bytes().to_vec();
        body.extend_from_slice(&2u32.to_le_bytes());
        body.extend_from_slice(&5u64.to_le_bytes());
        body.extend_from_slice(&6u64.to_le_bytes());
        let list = list_bytes(1, &body);
        assert_eq!(list.len(), 412);
        assert_eq!((list[4], list[12]), (5, 6));
        assert_eq!((list[404], list[408]), (2, 70));
    }
}
