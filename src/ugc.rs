//! `ISteamUGC` methods.

use std::ffi::{c_char, c_void};

use aurelia_steamworks_abi::{Slot, SteamApiCall};

use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user};
use crate::ipc::{ugc_flag, ugc_kind};
use crate::licensing;
use crate::log;
use crate::workshop::{self, INVALID_QUERY, LIST_SUBSCRIBED, Layout, Spec};

/// Struct sizes for `this`.
fn layout_of(this: *const Iface) -> Option<Layout> {
    workshop::layout(iface::version_of(this)?)
}

fn text(ptr: *const c_char) -> Option<String> {
    // SAFETY: caller passes C string.
    unsafe { iface::c_str(ptr) }
}

fn put<T>(out: *mut T, value: T) {
    if !out.is_null() {
        // SAFETY: caller passes valid pointer.
        unsafe { out.write_unaligned(value) };
    }
}

#[allow(clippy::too_many_arguments)]
extern "C" fn create_user_query(
    _this: *mut Iface,
    account: u32,
    list: u32,
    _matching: u32,
    _sort: u32,
    _creator: u32,
    _consumer: u32,
    page: u32,
) -> u64 {
    guard("CreateQueryUserUGCRequest", INVALID_QUERY, || {
        let own = licensing::steam_id() as u32;
        if list != LIST_SUBSCRIBED || account != own {
            log::once(
                &format!("ugc:list:{list}"),
                &format!("CreateQueryUserUGCRequest: list {list} unsupported"),
            );
            return INVALID_QUERY;
        }
        workshop::create(Spec {
            kind: ugc_kind::SUBSCRIBED,
            page,
            ..Spec::default()
        })
    })
}

extern "C" fn create_all_query(
    _this: *mut Iface,
    query_type: u32,
    _matching: u32,
    _creator: u32,
    _consumer: u32,
    page: u32,
) -> u64 {
    guard("CreateQueryAllUGCRequest", INVALID_QUERY, || {
        workshop::create(Spec {
            kind: ugc_kind::ALL_PAGE,
            query_type,
            page,
            ..Spec::default()
        })
    })
}

extern "C" fn create_all_query_cursor(
    _this: *mut Iface,
    query_type: u32,
    _matching: u32,
    _creator: u32,
    _consumer: u32,
    cursor: *const c_char,
) -> u64 {
    guard("CreateQueryAllUGCRequest", INVALID_QUERY, || {
        let cursor = text(cursor).filter(|c| !c.is_empty());
        workshop::create(Spec {
            kind: ugc_kind::ALL_CURSOR,
            query_type,
            cursor: cursor.unwrap_or_else(|| "*".into()),
            ..Spec::default()
        })
    })
}

extern "C" fn create_details_query(_this: *mut Iface, ids: *const u64, count: u32) -> u64 {
    guard("CreateQueryUGCDetailsRequest", INVALID_QUERY, || {
        let n = usize::try_from(count).unwrap_or(0);
        if ids.is_null() || n == 0 {
            return INVALID_QUERY;
        }
        // SAFETY: caller passes `count` IDs.
        let ids = unsafe { std::slice::from_raw_parts(ids, n) }.to_vec();
        workshop::create(Spec {
            kind: ugc_kind::DETAILS,
            ids,
            ..Spec::default()
        })
    })
}

extern "C" fn send_query(this: *mut Iface, handle: u64) -> SteamApiCall {
    guard("SendQueryUGCRequest", 0, || {
        let (pipe, user) = pipe_user(this);
        layout_of(this).map_or(0, |layout| workshop::send(pipe, user, handle, layout))
    })
}

extern "C" fn query_result(this: *mut Iface, handle: u64, index: u32, out: *mut c_void) -> bool {
    guard("GetQueryUGCResult", false, || {
        let (Some(layout), Some(item)) = (layout_of(this), workshop::result(handle, index)) else {
            return false;
        };
        if out.is_null() {
            return false;
        }
        let bytes = workshop::details_bytes(&item, layout.details);
        // SAFETY: game's struct is `details` bytes.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast(), bytes.len()) };
        true
    })
}

extern "C" fn release_query(_this: *mut Iface, handle: u64) -> bool {
    guard("ReleaseQueryUGCRequest", false, || {
        workshop::release(handle)
    })
}

extern "C" fn set_search_text(_this: *mut Iface, handle: u64, search: *const c_char) -> bool {
    guard("SetSearchText", false, || {
        let Some(search) = text(search) else {
            return false;
        };
        workshop::edit(handle, |s| s.search = search)
    })
}

extern "C" fn add_required_tag(_this: *mut Iface, handle: u64, tag: *const c_char) -> bool {
    guard("AddRequiredTag", false, || {
        let Some(tag) = text(tag) else {
            return false;
        };
        workshop::edit(handle, |s| s.tags.push(tag))
    })
}

/// Setters that only shape output.
extern "C" fn accept_setter(_this: *mut Iface, handle: u64) -> bool {
    guard("UGC setter", false, || workshop::edit(handle, |_| {}))
}

extern "C" fn subscribe(this: *mut Iface, id: u64) -> SteamApiCall {
    guard("SubscribeItem", 0, || {
        let (pipe, user) = pipe_user(this);
        workshop::set_subscribed(pipe, user, id, true)
    })
}

extern "C" fn unsubscribe(this: *mut Iface, id: u64) -> SteamApiCall {
    guard("UnsubscribeItem", 0, || {
        let (pipe, user) = pipe_user(this);
        workshop::set_subscribed(pipe, user, id, false)
    })
}

extern "C" fn num_subscribed(this: *mut Iface) -> u32 {
    guard("GetNumSubscribedItems", 0, || {
        let (pipe, user) = pipe_user(this);
        u32::try_from(workshop::subscribed(pipe, user).len()).unwrap_or(u32::MAX)
    })
}

extern "C" fn subscribed_items(this: *mut Iface, out: *mut u64, max: u32) -> u32 {
    guard("GetSubscribedItems", 0, || {
        let (pipe, user) = pipe_user(this);
        if out.is_null() {
            return 0;
        }
        let ids = workshop::subscribed(pipe, user);
        let n = ids.len().min(usize::try_from(max).unwrap_or(0));
        // SAFETY: caller passes `max` slots.
        unsafe { std::ptr::copy_nonoverlapping(ids.as_ptr(), out, n) };
        u32::try_from(n).unwrap_or(0)
    })
}

extern "C" fn item_state(this: *mut Iface, id: u64) -> u32 {
    guard("GetItemState", 0, || {
        let (pipe, user) = pipe_user(this);
        workshop::item_state(pipe, user, id)
    })
}

extern "C" fn install_info(
    this: *mut Iface,
    id: u64,
    size: *mut u64,
    folder: *mut c_char,
    cap: u32,
    timestamp: *mut u32,
) -> bool {
    guard("GetItemInstallInfo", false, || {
        let (pipe, user) = pipe_user(this);
        let Some(state) = workshop::state_of(pipe, user, id) else {
            return false;
        };
        if state.flags & ugc_flag::INSTALLED == 0 {
            return false;
        }
        put(size, state.size);
        put(timestamp, state.timestamp);
        let cap = usize::try_from(cap).unwrap_or(0);
        // SAFETY: caller passes `cap` bytes.
        unsafe { licensing::copy_c_string(&state.folder, folder, cap) };
        true
    })
}

extern "C" fn download_info(this: *mut Iface, id: u64, done: *mut u64, total: *mut u64) -> bool {
    guard("GetItemDownloadInfo", false, || {
        let (pipe, user) = pipe_user(this);
        let Some(state) = workshop::state_of(pipe, user, id) else {
            return false;
        };
        if state.flags & ugc_flag::DOWNLOADING == 0 {
            return false;
        }
        put(done, state.downloaded);
        put(total, state.total);
        true
    })
}

extern "C" fn download_item(this: *mut Iface, id: u64, _high_priority: bool) -> bool {
    guard("DownloadItem", false, || {
        let (pipe, user) = pipe_user(this);
        layout_of(this).is_some_and(|layout| workshop::download(pipe, user, id, layout))
    })
}

/// Implemented UGC slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "CreateQueryUserUGCRequest" => create_user_query as Slot,
        "CreateQueryAllUGCRequest" | "CreateQueryAllUGCRequestPage" => create_all_query as Slot,
        "CreateQueryAllUGCRequestCursor" => create_all_query_cursor as Slot,
        "CreateQueryUGCDetailsRequest" => create_details_query as Slot,
        "SendQueryUGCRequest" => send_query as Slot,
        "GetQueryUGCResult" => query_result as Slot,
        "ReleaseQueryUGCRequest" => release_query as Slot,
        "SetSearchText" => set_search_text as Slot,
        "AddRequiredTag" => add_required_tag as Slot,
        "SetReturnLongDescription"
        | "SetReturnMetadata"
        | "SetReturnChildren"
        | "SetReturnAdditionalPreviews"
        | "SetReturnTotalOnly"
        | "SetReturnKeyValueTags"
        | "SetReturnOnlyIDs"
        | "SetReturnPlaytimeStats"
        | "SetLanguage"
        | "SetAllowCachedResponse"
        | "SetMatchAnyTag"
        | "SetRankedByTrendDays" => accept_setter as Slot,
        "SubscribeItem" => subscribe as Slot,
        "UnsubscribeItem" => unsubscribe as Slot,
        "GetNumSubscribedItems" => num_subscribed as Slot,
        "GetSubscribedItems" => subscribed_items as Slot,
        "GetItemState" => item_state as Slot,
        "GetItemInstallInfo" => install_info as Slot,
        "GetItemDownloadInfo" => download_info as Slot,
        "DownloadItem" => download_item as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aurelia_steamworks_abi::slots;

    #[test]
    fn every_table_wires_core_methods() {
        for v in [4, 5, 10, 12, 18, 20, 21] {
            let version = format!("STEAMUGC_INTERFACE_VERSION{v:03}");
            let names = slots(&version).unwrap();
            for needed in [
                "SendQueryUGCRequest",
                "GetQueryUGCResult",
                "SubscribeItem",
                "GetItemState",
                "DownloadItem",
            ] {
                assert!(names.contains(&needed), "{version} {needed}");
                assert!(method(needed).is_some());
            }
            assert!(workshop::layout(&version).is_some());
        }
    }

    #[test]
    fn no_daemon_fails_closed() {
        let this = std::ptr::null_mut();
        assert_eq!(create_all_query(this, 0, 0, 480, 480, 1), INVALID_QUERY);
        assert_eq!(
            create_user_query(this, 0, LIST_SUBSCRIBED, 0, 0, 0, 0, 1),
            INVALID_QUERY
        );
        let ids = [42u64];
        assert_eq!(create_details_query(this, ids.as_ptr(), 1), INVALID_QUERY);
        assert_eq!(send_query(this, 1), 0);
        let mut buf = vec![0u8; 9772];
        assert!(!query_result(this, 1, 0, buf.as_mut_ptr().cast()));
        assert_eq!(num_subscribed(this), 0);
        let mut out = [0u64; 4];
        assert_eq!(subscribed_items(this, out.as_mut_ptr(), 4), 0);
        assert_eq!(item_state(this, 42), 0);
        let (mut size, mut ts) = (7u64, 7u32);
        let mut folder = [0 as c_char; 8];
        assert!(!install_info(
            this,
            42,
            &mut size,
            folder.as_mut_ptr(),
            8,
            &mut ts
        ));
        assert_eq!((size, ts), (7, 7));
        assert!(!download_info(this, 42, &mut size, &mut size));
        assert!(!download_item(this, 42, true));
        assert!(!accept_setter(this, 1));
    }
}
