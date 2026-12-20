//! Workshop votes, favorites, links, playtime.

use aureliaworks_abi::{API_CALL_INVALID, Slot, SteamApiCall};

use crate::game_calls::{self, cmd};
use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user};
use crate::ipc::{self, Fields, UgcPage, ugc_kind};
use crate::licensing::{self, eresult};
use crate::pack::Packed;
use crate::published_files::vote_body;
use crate::state::state;
use crate::workshop::{self, Spec};

/// Callback ids, probe-checked.
pub mod cb {
    pub const DETAILS: i32 = 3402;
    pub const FAVORITE: i32 = 3407;
    pub const SET_VOTE: i32 = 3408;
    pub const GET_VOTE: i32 = 3409;
    pub const PLAYTIME_STARTED: i32 = 3410;
    pub const PLAYTIME_STOPPED: i32 = 3411;
    pub const CHILD_ADDED: i32 = 3412;
    pub const CHILD_REMOVED: i32 = 3413;
    pub const APP_ADDED: i32 = 3414;
    pub const APP_REMOVED: i32 = 3415;
    pub const APPS: i32 = 3416;
    pub const DELETED: i32 = 3417;
    pub const EULA: i32 = 3420;
}

/// App dependencies one callback holds.
const APPS_MAX: usize = 32;
/// Items one playtime call takes.
const PLAYTIME_MAX: usize = 100;

fn call(
    this: *mut Iface,
    command: u8,
    body: &[u8],
    callback: i32,
    build: impl FnOnce(i32, &[u8]) -> Vec<u8> + Send + 'static,
) -> SteamApiCall {
    let (pipe, user) = pipe_user(this);
    game_calls::api_call(pipe, user, command, body, callback, build)
}

/// Item, result and one flag.
fn flagged(id: u64, result: i32, flag: bool) -> Vec<u8> {
    Packed::new().u64(id).i32(result).bool(flag).finish()
}

extern "C" fn set_vote(this: *mut Iface, id: u64, up: bool) -> SteamApiCall {
    guard("SetUserItemVote", API_CALL_INVALID, || {
        let build = move |result, _: &[u8]| flagged(id, result, up);
        call(this, cmd::UGC_VOTE, &vote_body(id, up), cb::SET_VOTE, build)
    })
}

/// `GetUserItemVoteResult_t` bytes.
fn vote_bytes(id: u64, result: i32, body: &[u8]) -> Vec<u8> {
    let up = body.first().is_some_and(|b| *b != 0);
    let down = body.get(1).is_some_and(|b| *b != 0);
    Packed::new()
        .u64(id)
        .i32(result)
        .bool(up)
        .bool(down)
        .bool(result == eresult::OK && !up && !down)
        .finish()
}

extern "C" fn get_vote(this: *mut Iface, id: u64) -> SteamApiCall {
    guard("GetUserItemVote", API_CALL_INVALID, || {
        let build = move |result, body: &[u8]| vote_bytes(id, result, body);
        let body = id.to_le_bytes();
        call(this, cmd::UGC_USER_VOTE, &body, cb::GET_VOTE, build)
    })
}

fn favorite(this: *mut Iface, app: u32, id: u64, add: bool) -> SteamApiCall {
    let mut body = vec![u8::from(add)];
    body.extend_from_slice(&id.to_le_bytes());
    body.extend_from_slice(&app.to_le_bytes());
    let build = move |result, _: &[u8]| flagged(id, result, add);
    call(this, cmd::UGC_FAVORITE, &body, cb::FAVORITE, build)
}

extern "C" fn add_favorite(this: *mut Iface, app: u32, id: u64) -> SteamApiCall {
    guard("AddItemToFavorites", API_CALL_INVALID, || {
        favorite(this, app, id, true)
    })
}

extern "C" fn remove_favorite(this: *mut Iface, app: u32, id: u64) -> SteamApiCall {
    guard("RemoveItemFromFavorites", API_CALL_INVALID, || {
        favorite(this, app, id, false)
    })
}

fn result_only(result: i32, _: &[u8]) -> Vec<u8> {
    result.to_le_bytes().to_vec()
}

fn playtime(this: *mut Iface, start: bool, ids: *const u64, count: u32) -> SteamApiCall {
    let n = usize::try_from(count).unwrap_or(0);
    if ids.is_null() || n == 0 || n > PLAYTIME_MAX {
        return API_CALL_INVALID;
    }
    let mut body = count.to_le_bytes().to_vec();
    for i in 0..n {
        // SAFETY: caller passes `count` ids.
        let id = unsafe { ids.add(i).read_unaligned() };
        body.extend_from_slice(&id.to_le_bytes());
    }
    let (command, callback) = if start {
        (cmd::PLAYTIME_START, cb::PLAYTIME_STARTED)
    } else {
        (cmd::PLAYTIME_STOP, cb::PLAYTIME_STOPPED)
    };
    call(this, command, &body, callback, result_only)
}

extern "C" fn start_playtime(this: *mut Iface, ids: *const u64, count: u32) -> SteamApiCall {
    guard("StartPlaytimeTracking", API_CALL_INVALID, || {
        playtime(this, true, ids, count)
    })
}

extern "C" fn stop_playtime(this: *mut Iface, ids: *const u64, count: u32) -> SteamApiCall {
    guard("StopPlaytimeTracking", API_CALL_INVALID, || {
        playtime(this, false, ids, count)
    })
}

extern "C" fn stop_all_playtime(this: *mut Iface) -> SteamApiCall {
    guard("StopPlaytimeTrackingForAllItems", API_CALL_INVALID, || {
        call(
            this,
            cmd::PLAYTIME_STOP_ALL,
            &[],
            cb::PLAYTIME_STOPPED,
            result_only,
        )
    })
}

fn child(this: *mut Iface, add: bool, parent: u64, child: u64) -> SteamApiCall {
    let mut body = vec![u8::from(add)];
    body.extend_from_slice(&parent.to_le_bytes());
    body.extend_from_slice(&child.to_le_bytes());
    let callback = if add {
        cb::CHILD_ADDED
    } else {
        cb::CHILD_REMOVED
    };
    let build = move |r, _: &[u8]| Packed::new().i32(r).u64(parent).u64(child).finish();
    call(this, cmd::UGC_CHILD, &body, callback, build)
}

extern "C" fn add_child(this: *mut Iface, parent: u64, item: u64) -> SteamApiCall {
    guard("AddDependency", API_CALL_INVALID, || {
        child(this, true, parent, item)
    })
}

extern "C" fn remove_child(this: *mut Iface, parent: u64, item: u64) -> SteamApiCall {
    guard("RemoveDependency", API_CALL_INVALID, || {
        child(this, false, parent, item)
    })
}

fn app_link(this: *mut Iface, add: bool, id: u64, app: u32) -> SteamApiCall {
    let mut body = vec![u8::from(add)];
    body.extend_from_slice(&id.to_le_bytes());
    body.extend_from_slice(&app.to_le_bytes());
    let callback = if add { cb::APP_ADDED } else { cb::APP_REMOVED };
    let build = move |r, _: &[u8]| Packed::new().i32(r).u64(id).u32(app).finish();
    call(this, cmd::UGC_APP, &body, callback, build)
}

extern "C" fn add_app(this: *mut Iface, id: u64, app: u32) -> SteamApiCall {
    guard("AddAppDependency", API_CALL_INVALID, || {
        app_link(this, true, id, app)
    })
}

extern "C" fn remove_app(this: *mut Iface, id: u64, app: u32) -> SteamApiCall {
    guard("RemoveAppDependency", API_CALL_INVALID, || {
        app_link(this, false, id, app)
    })
}

/// `GetAppDependenciesResult_t` bytes.
fn apps_bytes(id: u64, result: i32, body: &[u8]) -> Vec<u8> {
    let mut f = Fields::new(body);
    let total = f.u32().unwrap_or(0);
    let apps: Vec<u32> = (0..total).map_while(|_| f.u32()).take(APPS_MAX).collect();
    let mut out = Packed::new().i32(result).u64(id);
    for i in 0..APPS_MAX {
        out = out.u32(apps.get(i).copied().unwrap_or(0));
    }
    let shown = u32::try_from(apps.len()).unwrap_or(0);
    out.u32(shown).u32(total).finish()
}

extern "C" fn app_links(this: *mut Iface, id: u64) -> SteamApiCall {
    guard("GetAppDependencies", API_CALL_INVALID, || {
        let build = move |result, body: &[u8]| apps_bytes(id, result, body);
        let body = id.to_le_bytes();
        call(this, cmd::UGC_APPS, &body, cb::APPS, build)
    })
}

extern "C" fn delete_item(this: *mut Iface, id: u64) -> SteamApiCall {
    guard("DeleteItem", API_CALL_INVALID, || {
        let build = move |r, _: &[u8]| Packed::new().i32(r).u64(id).finish();
        let body = id.to_le_bytes();
        call(this, cmd::UGC_DELETE, &body, cb::DELETED, build)
    })
}

/// No EULA known: nothing to accept.
fn eula_bytes(app: u32) -> Vec<u8> {
    Packed::new()
        .i32(eresult::OK)
        .u32(app)
        .u32(0)
        .u32(0)
        .bool(true)
        .bool(false)
        .finish()
}

extern "C" fn eula_status(this: *mut Iface) -> SteamApiCall {
    guard("GetWorkshopEULAStatus", API_CALL_INVALID, || {
        let (pipe, _) = pipe_user(this);
        let data = eula_bytes(licensing::app_id());
        let mut s = state();
        let call = s.start_call(pipe);
        if call != API_CALL_INVALID {
            s.finish_call(call, cb::EULA, &data, false);
        }
        call
    })
}

/// `SteamUGCRequestUGCDetailsResult_t` bytes.
fn details_result(reply: &ipc::Reply, layout: workshop::Layout) -> Vec<u8> {
    let page = reply.as_ref().ok().and_then(|b| UgcPage::parse(b));
    let mut item = page
        .and_then(|p| p.items.into_iter().next())
        .unwrap_or_default();
    if item.result == 0 {
        item.result = eresult::FAIL;
    }
    let mut out = workshop::details_bytes(&item, layout.details);
    // Cached flag, padded.
    out.resize(layout.details_result, 0);
    out
}

extern "C" fn request_details(this: *mut Iface, id: u64, _max_age: u32) -> SteamApiCall {
    guard("RequestUGCDetails", API_CALL_INVALID, || {
        let (pipe, user) = pipe_user(this);
        let Some(layout) = iface::version_of(this).and_then(workshop::layout) else {
            return API_CALL_INVALID;
        };
        let spec = Spec {
            kind: ugc_kind::DETAILS,
            ids: vec![id],
            ..Spec::default()
        };
        let payload = spec.payload();
        let build = move |reply: &ipc::Reply| details_result(reply, layout);
        ipc::api_call(
            pipe,
            user,
            ipc::cmd::UGC_QUERY,
            &payload,
            cb::DETAILS,
            build,
        )
    })
}

/// Implemented social Workshop slot.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "SetUserItemVote" => set_vote as Slot,
        "GetUserItemVote" => get_vote as Slot,
        "AddItemToFavorites" => add_favorite as Slot,
        "RemoveItemFromFavorites" => remove_favorite as Slot,
        "StartPlaytimeTracking" => start_playtime as Slot,
        "StopPlaytimeTracking" => stop_playtime as Slot,
        "StopPlaytimeTrackingForAllItems" => stop_all_playtime as Slot,
        "AddDependency" => add_child as Slot,
        "RemoveDependency" => remove_child as Slot,
        "AddAppDependency" => add_app as Slot,
        "RemoveAppDependency" => remove_app as Slot,
        "GetAppDependencies" => app_links as Slot,
        "DeleteItem" => delete_item as Slot,
        "GetWorkshopEULAStatus" => eula_status as Slot,
        "RequestUGCDetails" => request_details as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::by_os;

    #[test]
    fn vote_results() {
        let voted = vote_bytes(5, 1, &[0, 1]);
        assert_eq!(voted.len(), 16);
        assert_eq!((voted[0], voted[8]), (5, 1));
        assert_eq!(voted[12..15], [0, 1, 0]);
        assert_eq!(vote_bytes(5, 1, &[0, 0])[12..15], [0, 0, 1]);
        assert_eq!(vote_bytes(5, 2, &[])[12..15], [0, 0, 0]);
        assert_eq!(flagged(5, 1, true)[12], 1);
    }

    #[test]
    fn app_lists_are_cut_at_the_array() {
        let mut body = 40u32.to_le_bytes().to_vec();
        for app in 100u32..140 {
            body.extend_from_slice(&app.to_le_bytes());
        }
        let b = apps_bytes(5, 1, &body);
        assert_eq!(b.len(), by_os(148, 152));
        let ids = by_os(12, 16);
        assert_eq!((b[ids], b[ids + 4]), (100, 101));
        assert_eq!((b[ids + 128], b[ids + 132]), (32, 40));
        let none = apps_bytes(5, 2, &[]);
        assert_eq!((none[ids + 128], none[ids + 132]), (0, 0));
    }

    #[test]
    fn eula_needs_no_action() {
        let b = eula_bytes(480);
        assert_eq!(b.len(), 20);
        assert_eq!(b[16..18], [1, 0]);
    }

    #[test]
    fn missing_details_fail() {
        let version = |n| workshop::layout(&format!("STEAMUGC_INTERFACE_VERSION{n}"));
        let b = details_result(&Err(ipc::Error::Timeout), version("012").unwrap());
        assert_eq!(b.len(), by_os(9768, 9784));
        // 001 has no cached flag.
        let first = details_result(&Err(ipc::Error::Timeout), version("001").unwrap());
        assert_eq!(first.len(), by_os(9760, 9768));
        assert_eq!(b[8], 2);
    }

    #[test]
    fn bad_playtime_lists_are_refused() {
        let this = std::ptr::null_mut();
        let ids = [1u64];
        assert_eq!(start_playtime(this, std::ptr::null(), 1), API_CALL_INVALID);
        assert_eq!(start_playtime(this, ids.as_ptr(), 0), API_CALL_INVALID);
        assert_eq!(start_playtime(this, ids.as_ptr(), 101), API_CALL_INVALID);
    }
}
