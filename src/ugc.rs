//! `ISteamUGC` methods.

use std::ffi::{c_char, c_void};

use aureliaworks_abi::{Slot, SteamApiCall};

use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user};
use crate::ipc::{ugc_flag, ugc_kind};
use crate::licensing;
use crate::log;
use crate::workshop::{
    self, INVALID_QUERY, INVALID_UPDATE, LIST_FAVORITED, LIST_FOLLOWED, LIST_PUBLISHED,
    LIST_SUBSCRIBED, Layout, Spec,
};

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
        let spec = match list {
            LIST_SUBSCRIBED if account == own => Spec {
                kind: ugc_kind::SUBSCRIBED,
                page,
                ..Spec::default()
            },
            LIST_PUBLISHED | LIST_FAVORITED | LIST_SUBSCRIBED | LIST_FOLLOWED => Spec {
                kind: ugc_kind::USER,
                account,
                list,
                page,
                ..Spec::default()
            },
            _ => {
                log::once(
                    &format!("ugc:list:{list}"),
                    &format!("CreateQueryUserUGCRequest: list {list} unsupported"),
                );
                return INVALID_QUERY;
            }
        };
        workshop::create(spec)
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

extern "C" fn add_excluded_tag(_this: *mut Iface, handle: u64, tag: *const c_char) -> bool {
    guard("AddExcludedTag", false, || {
        let Some(tag) = text(tag) else {
            return false;
        };
        workshop::edit(handle, |s| s.excluded.push(tag))
    })
}

/// Copies into `out`; false if absent.
fn copy_out(value: Option<String>, out: *mut c_char, cap: u32) -> bool {
    let Some(value) = value else {
        return false;
    };
    let cap = usize::try_from(cap).unwrap_or(0);
    // SAFETY: caller passes `cap` bytes.
    unsafe { licensing::copy_c_string(&value, out, cap) > 0 }
}

extern "C" fn query_metadata(
    _this: *mut Iface,
    handle: u64,
    index: u32,
    out: *mut c_char,
    cap: u32,
) -> bool {
    guard("GetQueryUGCMetadata", false, || {
        copy_out(
            workshop::result(handle, index).map(|i| i.metadata),
            out,
            cap,
        )
    })
}

extern "C" fn query_preview_url(
    _this: *mut Iface,
    handle: u64,
    index: u32,
    out: *mut c_char,
    cap: u32,
) -> bool {
    guard("GetQueryUGCPreviewURL", false, || {
        copy_out(workshop::result(handle, index).map(|i| i.url), out, cap)
    })
}

extern "C" fn query_num_kv_tags(_this: *mut Iface, handle: u64, index: u32) -> u32 {
    guard("GetQueryUGCNumKeyValueTags", 0, || {
        workshop::result(handle, index).map_or(0, |i| i.kv_tags.len() as u32)
    })
}

#[allow(clippy::too_many_arguments)]
extern "C" fn query_kv_tag(
    _this: *mut Iface,
    handle: u64,
    index: u32,
    tag: u32,
    key: *mut c_char,
    key_cap: u32,
    value: *mut c_char,
    value_cap: u32,
) -> bool {
    guard("GetQueryUGCKeyValueTag", false, || {
        let pair = workshop::result(handle, index)
            .and_then(|i| i.kv_tags.into_iter().nth(usize::try_from(tag).ok()?));
        let Some((k, v)) = pair else {
            return false;
        };
        copy_out(Some(k), key, key_cap) && copy_out(Some(v), value, value_cap)
    })
}

extern "C" fn query_kv_tag_by_key(
    _this: *mut Iface,
    handle: u64,
    index: u32,
    key: *const c_char,
    value: *mut c_char,
    value_cap: u32,
) -> bool {
    guard("GetQueryUGCKeyValueTag", false, || {
        let Some(key) = text(key) else {
            return false;
        };
        let found = workshop::result(handle, index)
            .and_then(|i| i.kv_tags.into_iter().find(|(k, _)| *k == key))
            .map(|(_, v)| v);
        copy_out(found, value, value_cap)
    })
}

extern "C" fn query_num_previews(_this: *mut Iface, handle: u64, index: u32) -> u32 {
    guard("GetQueryUGCNumAdditionalPreviews", 0, || {
        workshop::result(handle, index).map_or(0, |i| i.previews.len() as u32)
    })
}

#[allow(clippy::too_many_arguments)]
extern "C" fn query_preview(
    _this: *mut Iface,
    handle: u64,
    index: u32,
    preview: u32,
    url: *mut c_char,
    url_cap: u32,
    name: *mut c_char,
    name_cap: u32,
    kind: *mut u32,
) -> bool {
    guard("GetQueryUGCAdditionalPreview", false, || {
        let found = workshop::result(handle, index)
            .and_then(|i| i.previews.into_iter().nth(usize::try_from(preview).ok()?));
        let Some(p) = found else {
            return false;
        };
        put(kind, p.kind);
        if !name.is_null() && name_cap > 0 {
            copy_out(Some(p.file_name), name, name_cap);
        }
        copy_out(Some(p.url), url, url_cap)
    })
}

extern "C" fn create_item(this: *mut Iface, _app: u32, file_type: u32) -> SteamApiCall {
    guard("CreateItem", 0, || {
        let (pipe, user) = pipe_user(this);
        workshop::create_item(pipe, user, file_type)
    })
}

extern "C" fn start_item_update(_this: *mut Iface, _app: u32, id: u64) -> u64 {
    guard("StartItemUpdate", INVALID_UPDATE, || {
        workshop::start_update(id)
    })
}

extern "C" fn set_item_title(_this: *mut Iface, handle: u64, title: *const c_char) -> bool {
    guard("SetItemTitle", false, || {
        let Some(title) = text(title) else {
            return false;
        };
        workshop::edit_update(handle, |u| u.title = Some(title))
    })
}

extern "C" fn set_item_description(_this: *mut Iface, handle: u64, desc: *const c_char) -> bool {
    guard("SetItemDescription", false, || {
        let Some(desc) = text(desc) else {
            return false;
        };
        workshop::edit_update(handle, |u| u.description = Some(desc))
    })
}

extern "C" fn set_item_language(_this: *mut Iface, handle: u64, lang: *const c_char) -> bool {
    guard("SetItemUpdateLanguage", false, || {
        let lang = text(lang).unwrap_or_default();
        // Only the default language.
        if lang.is_empty() || lang.eq_ignore_ascii_case("english") {
            workshop::edit_update(handle, |_| {})
        } else {
            workshop::refuse(handle, "localized title/description")
        }
    })
}

extern "C" fn set_item_visibility(_this: *mut Iface, handle: u64, visibility: u32) -> bool {
    guard("SetItemVisibility", false, || {
        workshop::edit_update(handle, |u| u.visibility = Some(visibility))
    })
}

/// `SteamParamStringArray_t`, 4-byte packed.
#[repr(C, packed(4))]
pub struct StringArray {
    strings: *const *const c_char,
    count: i32,
}

/// Strings of a game array.
///
/// # Safety
/// `array` null or valid.
pub unsafe fn read_strings(array: *const StringArray) -> Option<Vec<String>> {
    if array.is_null() {
        return None;
    }
    // SAFETY: caller passes a valid array.
    let (strings, count) = unsafe { ((*array).strings, (*array).count) };
    let n = usize::try_from(count).ok()?;
    if n > 0 && strings.is_null() {
        return None;
    }
    (0..n)
        // SAFETY: `count` pointers follow.
        .map(|i| text(unsafe { *strings.add(i) }))
        .collect()
}

extern "C" fn set_item_tags(_this: *mut Iface, handle: u64, tags: *const StringArray) -> bool {
    guard("SetItemTags", false, || {
        // SAFETY: game passes its array.
        let Some(tags) = (unsafe { read_strings(tags) }) else {
            return false;
        };
        workshop::edit_update(handle, |u| u.tags = Some(tags))
    })
}

/// Changes needing uploads we lack.
extern "C" fn refuse_change(_this: *mut Iface, handle: u64) -> bool {
    guard("UGC upload setter", false, || {
        workshop::refuse(handle, "content, preview or metadata change")
    })
}

extern "C" fn submit_item_update(
    this: *mut Iface,
    handle: u64,
    _note: *const c_char,
) -> SteamApiCall {
    guard("SubmitItemUpdate", 0, || {
        let (pipe, user) = pipe_user(this);
        workshop::submit(pipe, user, handle)
    })
}

extern "C" fn item_update_progress(
    _this: *mut Iface,
    handle: u64,
    done: *mut u64,
    total: *mut u64,
) -> u32 {
    guard("GetItemUpdateProgress", 0, || {
        let (status, d, t) = workshop::progress(handle);
        put(done, d);
        put(total, t);
        status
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

/// Version 002 has no fifth argument.
extern "C" fn install_info_v002(
    this: *mut Iface,
    id: u64,
    size: *mut u64,
    folder: *mut c_char,
    cap: u32,
) -> bool {
    install_info(this, id, size, folder, cap, std::ptr::null_mut())
}

/// Version 003 asks for legacy content.
extern "C" fn install_info_v003(
    this: *mut Iface,
    id: u64,
    size: *mut u64,
    folder: *mut c_char,
    cap: u32,
    legacy: *mut bool,
) -> bool {
    let found = install_info(this, id, size, folder, cap, std::ptr::null_mut());
    put(legacy, false);
    found
}

/// Versions 002 and 003 only.
extern "C" fn update_info(
    this: *mut Iface,
    id: u64,
    needs_update: *mut bool,
    downloading: *mut bool,
    done: *mut u64,
    total: *mut u64,
) -> bool {
    guard("GetItemUpdateInfo", false, || {
        let (pipe, user) = pipe_user(this);
        let Some(state) = workshop::state_of(pipe, user, id) else {
            return false;
        };
        put(needs_update, state.flags & ugc_flag::NEEDS_UPDATE != 0);
        put(downloading, state.flags & ugc_flag::DOWNLOADING != 0);
        put(done, state.downloaded);
        put(total, state.total);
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

/// Interface number of a UGC version.
fn version_number(version: &str) -> u32 {
    version
        .strip_prefix("STEAMUGC_INTERFACE_VERSION")
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// Implemented UGC slot by name.
pub fn method(version: &str, name: &str) -> Option<Slot> {
    let number = version_number(version);
    let slot = match name {
        "AddExcludedTag" => add_excluded_tag as Slot,
        "GetQueryUGCMetadata" => query_metadata as Slot,
        "GetQueryUGCPreviewURL" => query_preview_url as Slot,
        "GetQueryUGCNumKeyValueTags" => query_num_kv_tags as Slot,
        "GetQueryUGCKeyValueTag" => query_kv_tag as Slot,
        // Table name of the key overload.
        "GetQueryFirstUGCKeyValueTag" => query_kv_tag_by_key as Slot,
        "GetQueryUGCNumAdditionalPreviews" => query_num_previews as Slot,
        // Older ones return a bool flag.
        "GetQueryUGCAdditionalPreview" if number >= 8 => query_preview as Slot,
        "CreateItem" => create_item as Slot,
        "StartItemUpdate" => start_item_update as Slot,
        "SetItemTitle" => set_item_title as Slot,
        "SetItemDescription" => set_item_description as Slot,
        "SetItemUpdateLanguage" => set_item_language as Slot,
        "SetItemVisibility" => set_item_visibility as Slot,
        "SetItemTags" => set_item_tags as Slot,
        "SetItemMetadata"
        | "SetItemContent"
        | "SetItemPreview"
        | "AddItemKeyValueTag"
        | "RemoveItemKeyValueTags"
        | "AddItemPreviewFile"
        | "AddItemPreviewVideo"
        | "UpdateItemPreviewFile"
        | "UpdateItemPreviewVideo"
        | "RemoveItemPreview"
        | "SetAllowLegacyUpload" => refuse_change as Slot,
        "SubmitItemUpdate" => submit_item_update as Slot,
        "GetItemUpdateProgress" => item_update_progress as Slot,
        "CreateQueryUserUGCRequest" => create_user_query as Slot,
        // 011 only pages by cursor.
        "CreateQueryAllUGCRequest" if number == 11 => create_all_query_cursor as Slot,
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
        "GetItemInstallInfo" if number == 2 => install_info_v002 as Slot,
        "GetItemInstallInfo" if number == 3 => install_info_v003 as Slot,
        "GetItemUpdateInfo" => update_info as Slot,
        "GetItemInstallInfo" => install_info as Slot,
        "GetItemDownloadInfo" => download_info as Slot,
        "DownloadItem" => download_item as Slot,
        _ => return crate::ugc_social::method(name),
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aureliaworks_abi::slots;

    #[test]
    fn every_table_wires_core_methods() {
        for v in 4..=21 {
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
                assert!(method(&version, needed).is_some());
            }
            assert!(workshop::layout(&version).is_some());
        }
    }

    #[test]
    fn odd_versions_get_their_signatures() {
        let slot = |n: u32, name: &str| {
            let version = format!("STEAMUGC_INTERFACE_VERSION{n:03}");
            assert!(slots(&version).unwrap().contains(&name), "{n} {name}");
            method(&version, name).unwrap() as usize
        };
        let page = slot(10, "CreateQueryAllUGCRequest");
        let cursor = create_all_query_cursor as Slot as usize;
        assert_ne!(page, cursor);
        assert_eq!(slot(11, "CreateQueryAllUGCRequest"), cursor);
        let installs: std::collections::HashSet<_> =
            (2..=4).map(|n| slot(n, "GetItemInstallInfo")).collect();
        assert_eq!(installs.len(), 3);
        slot(3, "GetItemUpdateInfo");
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
