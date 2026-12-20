//! Legacy Workshop in `ISteamRemoteStorage`.

use std::collections::HashMap;
use std::ffi::{c_char, c_int};
use std::sync::{LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{API_CALL_INVALID, HSteamPipe, HSteamUser, Slot, SteamApiCall};

use crate::client_only::failed_call;
use crate::game_calls::{self, cmd};
use crate::guard::guard;
use crate::iface::{Iface, c_str, pipe_user};
use crate::ipc::{self, Fields, UgcItem, UgcPage, put_blob, ugc_kind};
use crate::licensing::{self, eresult};
use crate::pack::Packed;
use crate::state::state;
use crate::ugc::{StringArray, read_strings};
use crate::workshop::{self, INVALID_UPDATE, LIST_PUBLISHED, Spec, cut};

/// Callback ids, probe-checked.
pub mod cb {
    pub const PUBLISHED: i32 = 1309;
    pub const DELETED: i32 = 1311;
    pub const USER_PUBLISHED: i32 = 1312;
    pub const USER_SUBSCRIBED: i32 = 1314;
    pub const UPDATED: i32 = 1316;
    pub const DETAILS: i32 = 1318;
    pub const WORKSHOP_FILES: i32 = 1319;
    pub const VOTE_DETAILS: i32 = 1320;
    pub const VOTED: i32 = 1324;
    pub const USER_VOTE: i32 = 1325;
    pub const USER_SHARED: i32 = 1326;
    pub const ACTION_SET: i32 = 1327;
    pub const BY_ACTION: i32 = 1328;
}

/// `k_unEnumeratePublishedFilesMaxResults`.
const PAGE: usize = 50;
/// `GetPublishedFileDetails` struct before file types.
const OLD_DETAILS: usize = crate::pack::by_os(9740, 9744);
/// `k_EWorkshopFileTypeMicrotransaction`.
const CURATED: u32 = 1;

/// Changed fields on the wire.
mod field {
    pub const FILE: u8 = 1;
    pub const PREVIEW: u8 = 2;
    pub const TITLE: u8 = 4;
    pub const DESCRIPTION: u8 = 8;
    pub const VISIBILITY: u8 = 16;
    pub const TAGS: u8 = 32;
}

/// Item fields a game sets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Item {
    file: Option<String>,
    preview: Option<String>,
    title: Option<String>,
    description: Option<String>,
    visibility: Option<u32>,
    tags: Option<Vec<String>>,
    file_type: u32,
    consumer_app: u32,
}

impl Item {
    fn put(&self, out: &mut Vec<u8>) {
        let texts = [
            (&self.file, field::FILE),
            (&self.preview, field::PREVIEW),
            (&self.title, field::TITLE),
            (&self.description, field::DESCRIPTION),
        ];
        let mut bits = 0;
        for (text, bit) in &texts {
            if text.is_some() {
                bits |= bit;
            }
        }
        if self.visibility.is_some() {
            bits |= field::VISIBILITY;
        }
        if self.tags.is_some() {
            bits |= field::TAGS;
        }
        out.push(bits);
        out.extend_from_slice(&self.file_type.to_le_bytes());
        out.extend_from_slice(&self.consumer_app.to_le_bytes());
        for (text, _) in texts {
            if let Some(text) = text {
                put_blob(out, text.as_bytes());
            }
        }
        if let Some(v) = self.visibility {
            out.extend_from_slice(&v.to_le_bytes());
        }
        if let Some(tags) = &self.tags {
            let count = u32::try_from(tags.len()).unwrap_or(u32::MAX);
            out.extend_from_slice(&count.to_le_bytes());
            for tag in tags {
                put_blob(out, tag.as_bytes());
            }
        }
    }
}

/// Cloud name a game means.
fn file_name(name: *const c_char) -> Option<String> {
    // SAFETY: caller passes a C string.
    let name = unsafe { c_str(name) }?;
    crate::cloud::normalize(&name)
}

fn text(ptr: *const c_char) -> Option<String> {
    // SAFETY: caller passes a C string.
    unsafe { c_str(ptr) }
}

/// Publish and update result bytes.
fn item_bytes(result: i32, id: u64) -> Vec<u8> {
    Packed::new().i32(result).u64(id).bool(false).finish()
}

/// Result and item ID bytes.
fn result_bytes(result: i32, id: u64) -> Vec<u8> {
    Packed::new().i32(result).u64(id).finish()
}

fn publish(this: *mut Iface, item: &Item) -> SteamApiCall {
    let (pipe, user) = pipe_user(this);
    // Steam needs a file to publish.
    if item.file.is_none() {
        return failed_call(this, cb::PUBLISHED, &item_bytes(eresult::FAIL, 0));
    }
    let mut body = Vec::new();
    item.put(&mut body);
    let build = |result, body: &[u8]| item_bytes(result, Fields::new(body).u64().unwrap_or(0));
    game_calls::api_call(
        pipe,
        user,
        cmd::PUBLISH_CLOUD_ITEM,
        &body,
        cb::PUBLISHED,
        build,
    )
}

#[allow(clippy::too_many_arguments)]
extern "C" fn publish_workshop_file(
    this: *mut Iface,
    file: *const c_char,
    preview: *const c_char,
    app: u32,
    title: *const c_char,
    description: *const c_char,
    visibility: u32,
    tags: *const StringArray,
    file_type: u32,
) -> SteamApiCall {
    guard("PublishWorkshopFile", API_CALL_INVALID, || {
        let item = Item {
            file: file_name(file),
            preview: file_name(preview),
            title: text(title),
            description: text(description),
            visibility: Some(visibility),
            // SAFETY: game passes its array.
            tags: unsafe { read_strings(tags) },
            file_type,
            consumer_app: app,
        };
        publish(this, &item)
    })
}

/// Version 005: community files.
#[allow(clippy::too_many_arguments)]
extern "C" fn publish_file_v005(
    this: *mut Iface,
    file: *const c_char,
    preview: *const c_char,
    app: u32,
    title: *const c_char,
    description: *const c_char,
    visibility: u32,
    tags: *const StringArray,
) -> SteamApiCall {
    publish_workshop_file(
        this,
        file,
        preview,
        app,
        title,
        description,
        visibility,
        tags,
        0,
    )
}

/// Version 005: curated, always public.
extern "C" fn publish_workshop_file_v005(
    this: *mut Iface,
    file: *const c_char,
    preview: *const c_char,
    app: u32,
    title: *const c_char,
    description: *const c_char,
    tags: *const StringArray,
) -> SteamApiCall {
    publish_workshop_file(
        this,
        file,
        preview,
        app,
        title,
        description,
        0,
        tags,
        CURATED,
    )
}

/// Video items need a provider account.
#[allow(clippy::too_many_arguments)]
extern "C" fn publish_video(this: *mut Iface) -> SteamApiCall {
    guard("PublishVideo", API_CALL_INVALID, || {
        failed_call(this, cb::PUBLISHED, &item_bytes(eresult::FAIL, 0))
    })
}

#[derive(Default)]
struct Updates {
    next: u64,
    open: HashMap<u64, (u64, Item)>,
}

static UPDATES: LazyLock<Mutex<Updates>> = LazyLock::new(Mutex::default);

fn updates() -> MutexGuard<'static, Updates> {
    UPDATES.lock().unwrap_or_else(|e| e.into_inner())
}

fn edit(handle: u64, f: impl FnOnce(&mut Item)) -> bool {
    let mut u = updates();
    let found = u.open.get_mut(&handle);
    found.map(|(_, item)| f(item)).is_some()
}

extern "C" fn create_update(_this: *mut Iface, id: u64) -> u64 {
    guard("CreatePublishedFileUpdateRequest", INVALID_UPDATE, || {
        if ipc::current().is_none() || id == 0 {
            return INVALID_UPDATE;
        }
        let mut u = updates();
        u.next += 1;
        let handle = u.next;
        u.open.insert(handle, (id, Item::default()));
        handle
    })
}

extern "C" fn update_file(_this: *mut Iface, handle: u64, file: *const c_char) -> bool {
    guard("UpdatePublishedFileFile", false, || {
        file_name(file).is_some_and(|f| edit(handle, |i| i.file = Some(f)))
    })
}

extern "C" fn update_preview(_this: *mut Iface, handle: u64, file: *const c_char) -> bool {
    guard("UpdatePublishedFilePreviewFile", false, || {
        file_name(file).is_some_and(|f| edit(handle, |i| i.preview = Some(f)))
    })
}

extern "C" fn update_title(_this: *mut Iface, handle: u64, title: *const c_char) -> bool {
    guard("UpdatePublishedFileTitle", false, || {
        text(title).is_some_and(|t| edit(handle, |i| i.title = Some(t)))
    })
}

extern "C" fn update_description(_this: *mut Iface, handle: u64, desc: *const c_char) -> bool {
    guard("UpdatePublishedFileDescription", false, || {
        text(desc).is_some_and(|t| edit(handle, |i| i.description = Some(t)))
    })
}

extern "C" fn update_visibility(_this: *mut Iface, handle: u64, visibility: u32) -> bool {
    guard("UpdatePublishedFileVisibility", false, || {
        edit(handle, |i| i.visibility = Some(visibility))
    })
}

extern "C" fn update_tags(_this: *mut Iface, handle: u64, tags: *const StringArray) -> bool {
    guard("UpdatePublishedFileTags", false, || {
        // SAFETY: game passes its array.
        let tags = unsafe { read_strings(tags) };
        tags.is_some_and(|t| edit(handle, |i| i.tags = Some(t)))
    })
}

/// Change notes are not sent.
extern "C" fn update_change_note(_this: *mut Iface, handle: u64, _note: *const c_char) -> bool {
    guard("UpdatePublishedFileSetChangeDescription", false, || {
        edit(handle, |_| {})
    })
}

extern "C" fn commit_update(this: *mut Iface, handle: u64) -> SteamApiCall {
    guard("CommitPublishedFileUpdate", API_CALL_INVALID, || {
        let (pipe, user) = pipe_user(this);
        let Some((id, item)) = updates().open.remove(&handle) else {
            return failed_call(this, cb::UPDATED, &item_bytes(eresult::FAIL, 0));
        };
        let mut body = id.to_le_bytes().to_vec();
        item.put(&mut body);
        let build = move |result, _: &[u8]| item_bytes(result, id);
        game_calls::api_call(
            pipe,
            user,
            cmd::UPDATE_CLOUD_ITEM,
            &body,
            cb::UPDATED,
            build,
        )
    })
}

/// `RemoteStorageGetPublishedFileDetailsResult_t` bytes.
fn details_bytes(result: i32, id: u64, item: &UgcItem) -> Vec<u8> {
    let clamp = |n: u64| i32::try_from(n).unwrap_or(i32::MAX);
    let tags = cut(&item.tags, 1025);
    Packed::new()
        .i32(result)
        .u64(id)
        .u32(item.creator_app)
        .u32(item.consumer_app)
        .bytes(cut(&item.title, 129), 129)
        .bytes(cut(&item.description, 8000), 8000)
        .u64(item.file)
        .u64(item.preview_file)
        .u64(item.owner)
        .u32(item.created)
        .u32(item.updated)
        .u32(item.visibility)
        .bool(item.banned)
        .bytes(tags, 1025)
        .bool(tags.len() < item.tags.len())
        .bytes(cut(&item.file_name, 260), 260)
        .i32(clamp(item.file_size))
        .i32(clamp(item.preview_size))
        .bytes(cut(&item.url, 256), 256)
        .u32(item.file_type)
        .bool(item.accepted)
        .finish()
}

/// Item and result of a lookup.
fn only_item(reply: &ipc::Reply) -> (i32, UgcItem) {
    let page = match reply {
        Ok(bytes) => UgcPage::parse(bytes),
        Err(e) => return (crate::auth_tickets::error_result(e), UgcItem::default()),
    };
    match page.and_then(|p| p.items.into_iter().next()) {
        Some(item) => (item.result, item),
        None => (eresult::FAIL, UgcItem::default()),
    }
}

/// Runs a query, then finishes.
fn query(
    this: *mut Iface,
    spec: &Spec,
    done: impl FnOnce(SteamApiCall, &ipc::Reply) + Send + 'static,
) -> SteamApiCall {
    let (pipe, user) = pipe_user(this);
    let call = state().start_call(pipe);
    if call == API_CALL_INVALID {
        return call;
    }
    let payload = spec.payload();
    match ipc::current() {
        Some(daemon) => {
            daemon.request_async(pipe, user, ipc::cmd::UGC_QUERY, &payload, move |r| {
                done(call, &r);
            });
        }
        None => done(call, &Err(ipc::Error::Disconnected)),
    }
    call
}

fn details_spec(id: u64) -> Spec {
    Spec {
        kind: ugc_kind::DETAILS,
        ids: vec![id],
        ..Spec::default()
    }
}

/// Extra age argument is unused.
extern "C" fn file_details(this: *mut Iface, id: u64) -> SteamApiCall {
    guard("GetPublishedFileDetails", API_CALL_INVALID, || {
        query(this, &details_spec(id), move |call, reply| {
            let (result, item) = only_item(reply);
            let data = details_bytes(result, id, &item);
            let failed = reply.is_err();
            state().finish_call_min(call, cb::DETAILS, &data, failed, OLD_DETAILS);
        })
    })
}

/// `RemoteStorageGetPublishedItemVoteDetailsResult_t` bytes.
fn votes_bytes(result: i32, id: u64, item: &UgcItem) -> Vec<u8> {
    let clamp = |n: u32| i32::try_from(n).unwrap_or(i32::MAX);
    Packed::new()
        .i32(result)
        .u64(id)
        .i32(clamp(item.votes_up))
        .i32(clamp(item.votes_down))
        .i32(0)
        .u32(item.score.to_bits())
        .finish()
}

extern "C" fn vote_details(this: *mut Iface, id: u64) -> SteamApiCall {
    guard("GetPublishedItemVoteDetails", API_CALL_INVALID, || {
        query(this, &details_spec(id), move |call, reply| {
            let (result, item) = only_item(reply);
            let data = votes_bytes(result, id, &item);
            state().finish_call(call, cb::VOTE_DETAILS, &data, reply.is_err());
        })
    })
}

/// Enumeration structs' own extras.
#[derive(Clone, Copy)]
enum Listing {
    /// IDs only.
    Plain(i32),
    /// IDs and subscribe times.
    Subscribed,
    /// IDs, scores, app and start.
    Workshop { app: u32, start: u32 },
}

/// Bytes of an enumeration result.
fn listing_bytes(listing: Listing, result: i32, total: u32, items: &[UgcItem]) -> Vec<u8> {
    let items = &items[..items.len().min(PAGE)];
    let count = i32::try_from(items.len()).unwrap_or(0);
    let total = i32::try_from(total).unwrap_or(i32::MAX);
    let mut out = Packed::new().i32(result).i32(count).i32(total);
    for i in 0..PAGE {
        out = out.u64(items.get(i).map_or(0, |item| item.id));
    }
    match listing {
        Listing::Plain(_) => {}
        Listing::Subscribed => out = out.bytes(&[], PAGE * 4),
        Listing::Workshop { app, start } => {
            for i in 0..PAGE {
                let score = items.get(i).map_or(0.0, |item| item.score);
                out = out.u32(score.to_bits());
            }
            out = out.u32(app).u32(start);
        }
    }
    out.finish()
}

fn listing_id(listing: Listing) -> i32 {
    match listing {
        Listing::Plain(id) => id,
        Listing::Subscribed => cb::USER_SUBSCRIBED,
        Listing::Workshop { .. } => cb::WORKSHOP_FILES,
    }
}

/// Lists items from `start` on.
fn enumerate(
    this: *mut Iface,
    listing: Listing,
    mut spec: Spec,
    start: u32,
    count: u32,
) -> SteamApiCall {
    let page = PAGE as u32;
    spec.page = start / page + 1;
    let skip = (start % page) as usize;
    let count = count as usize;
    query(this, &spec, move |call, reply| {
        let parsed = match reply {
            Ok(bytes) => UgcPage::parse(bytes).ok_or(eresult::FAIL),
            Err(e) => Err(crate::auth_tickets::error_result(e)),
        };
        let data = match parsed {
            Ok(p) => {
                let items: Vec<_> = p.items.into_iter().skip(skip).take(count).collect();
                listing_bytes(listing, eresult::OK, p.total, &items)
            }
            Err(result) => listing_bytes(listing, result, 0, &[]),
        };
        state().finish_call(call, listing_id(listing), &data, reply.is_err());
    })
}

fn user_spec(account: u32) -> Spec {
    Spec {
        kind: ugc_kind::USER,
        account,
        list: LIST_PUBLISHED,
        ..Spec::default()
    }
}

extern "C" fn user_published(this: *mut Iface, start: u32) -> SteamApiCall {
    guard("EnumerateUserPublishedFiles", API_CALL_INVALID, || {
        let spec = user_spec(licensing::steam_id() as u32);
        enumerate(this, Listing::Plain(cb::USER_PUBLISHED), spec, start, 50)
    })
}

extern "C" fn user_subscribed(this: *mut Iface, start: u32) -> SteamApiCall {
    guard("EnumerateUserSubscribedFiles", API_CALL_INVALID, || {
        let spec = Spec {
            kind: ugc_kind::SUBSCRIBED,
            ..Spec::default()
        };
        enumerate(this, Listing::Subscribed, spec, start, 50)
    })
}

extern "C" fn user_shared(
    this: *mut Iface,
    owner: u64,
    start: u32,
    required: *const StringArray,
    excluded: *const StringArray,
) -> SteamApiCall {
    guard("EnumerateUserSharedWorkshopFiles", API_CALL_INVALID, || {
        let spec = Spec {
            // SAFETY: game passes its arrays.
            tags: unsafe { read_strings(required) }.unwrap_or_default(),
            // SAFETY: as above.
            excluded: unsafe { read_strings(excluded) }.unwrap_or_default(),
            ..user_spec(owner as u32)
        };
        enumerate(this, Listing::Plain(cb::USER_SHARED), spec, start, 50)
    })
}

/// `EUGCQuery` for an enumeration type.
fn ranking(kind: u32) -> Option<u32> {
    Some(match kind {
        0 => 0,
        1 => 1,
        2 => 3,
        3 => 4,
        5 => 5,
        6 => 7,
        _ => return None,
    })
}

extern "C" fn workshop_files(
    this: *mut Iface,
    kind: u32,
    start: u32,
    count: u32,
    _days: u32,
    tags: *const StringArray,
    user_tags: *const StringArray,
) -> SteamApiCall {
    guard("EnumeratePublishedWorkshopFiles", API_CALL_INVALID, || {
        let app = licensing::app_id();
        let listing = Listing::Workshop { app, start };
        let Some(query_type) = ranking(kind) else {
            let data = listing_bytes(listing, eresult::FAIL, 0, &[]);
            return failed_call(this, cb::WORKSHOP_FILES, &data);
        };
        // SAFETY: game passes its arrays.
        let mut all = unsafe { read_strings(tags) }.unwrap_or_default();
        // SAFETY: as above.
        all.extend(unsafe { read_strings(user_tags) }.unwrap_or_default());
        let spec = Spec {
            kind: ugc_kind::ALL_PAGE,
            query_type,
            tags: all,
            ..Spec::default()
        };
        enumerate(this, listing, spec, start, count)
    })
}

extern "C" fn delete_file(this: *mut Iface, id: u64) -> SteamApiCall {
    guard("DeletePublishedFile", API_CALL_INVALID, || {
        let (pipe, user) = pipe_user(this);
        let build = move |result, _: &[u8]| result_bytes(result, id);
        let body = id.to_le_bytes();
        game_calls::api_call(pipe, user, cmd::UGC_DELETE, &body, cb::DELETED, build)
    })
}

/// Vote request body.
pub fn vote_body(id: u64, up: bool) -> Vec<u8> {
    let mut body = id.to_le_bytes().to_vec();
    body.push(u8::from(up));
    body
}

extern "C" fn set_vote(this: *mut Iface, id: u64, up: bool) -> SteamApiCall {
    guard("UpdateUserPublishedItemVote", API_CALL_INVALID, || {
        let (pipe, user) = pipe_user(this);
        let build = move |result, _: &[u8]| result_bytes(result, id);
        let body = vote_body(id, up);
        game_calls::api_call(pipe, user, cmd::UGC_VOTE, &body, cb::VOTED, build)
    })
}

/// `RemoteStorageUserVoteDetails_t` bytes.
fn user_vote_bytes(result: i32, id: u64, body: &[u8]) -> Vec<u8> {
    let vote = match body {
        [1, _] => 1,
        [_, 1] => 2,
        _ => 0,
    };
    Packed::new().i32(result).u64(id).i32(vote).finish()
}

extern "C" fn user_vote(this: *mut Iface, id: u64) -> SteamApiCall {
    guard("GetUserPublishedItemVoteDetails", API_CALL_INVALID, || {
        let (pipe, user) = pipe_user(this);
        let build = move |result, body: &[u8]| user_vote_bytes(result, id, body);
        let body = id.to_le_bytes();
        game_calls::api_call(pipe, user, cmd::UGC_USER_VOTE, &body, cb::USER_VOTE, build)
    })
}

fn subscription(this: *mut Iface, id: u64, on: bool) -> SteamApiCall {
    let (pipe, user): (HSteamPipe, HSteamUser) = pipe_user(this);
    // Games this old use UGC 002.
    let layout = workshop::layout("STEAMUGC_INTERFACE_VERSION002");
    workshop::set_subscribed(pipe, user, id, on, layout)
}

extern "C" fn subscribe(this: *mut Iface, id: u64) -> SteamApiCall {
    guard("SubscribePublishedFile", API_CALL_INVALID, || {
        subscription(this, id, true)
    })
}

extern "C" fn unsubscribe(this: *mut Iface, id: u64) -> SteamApiCall {
    guard("UnsubscribePublishedFile", API_CALL_INVALID, || {
        subscription(this, id, false)
    })
}

/// Played marks: Steam dropped them.
extern "C" fn set_action(this: *mut Iface, id: u64, action: c_int) -> SteamApiCall {
    guard("SetUserPublishedFileAction", API_CALL_INVALID, || {
        let data = Packed::new().i32(eresult::FAIL).u64(id).i32(action);
        failed_call(this, cb::ACTION_SET, &data.finish())
    })
}

extern "C" fn files_by_action(this: *mut Iface, action: c_int, _start: u32) -> SteamApiCall {
    guard(
        "EnumeratePublishedFilesByUserAction",
        API_CALL_INVALID,
        || {
            let data = Packed::new()
                .i32(eresult::FAIL)
                .i32(action)
                .i32(0)
                .i32(0)
                // Empty IDs, then update times.
                .u64(0)
                .bytes(&[], PAGE * 8 - 8)
                .bytes(&[], PAGE * 4)
                .finish();
            failed_call(this, cb::BY_ACTION, &data)
        },
    )
}

/// Implemented legacy Workshop slot.
pub fn method(number: u32, name: &str) -> Option<Slot> {
    let slot = match name {
        "PublishFile" => publish_file_v005 as Slot,
        "PublishWorkshopFile" if number == 5 => publish_workshop_file_v005 as Slot,
        "PublishWorkshopFile" => publish_workshop_file as Slot,
        "PublishVideo" => publish_video as Slot,
        "CreatePublishedFileUpdateRequest" => create_update as Slot,
        "UpdatePublishedFileFile" => update_file as Slot,
        "UpdatePublishedFilePreviewFile" => update_preview as Slot,
        "UpdatePublishedFileTitle" => update_title as Slot,
        "UpdatePublishedFileDescription" => update_description as Slot,
        "UpdatePublishedFileVisibility" => update_visibility as Slot,
        "UpdatePublishedFileTags" => update_tags as Slot,
        "UpdatePublishedFileSetChangeDescription" => update_change_note as Slot,
        "CommitPublishedFileUpdate" => commit_update as Slot,
        "GetPublishedFileDetails" => file_details as Slot,
        "DeletePublishedFile" => delete_file as Slot,
        "EnumerateUserPublishedFiles" => user_published as Slot,
        "SubscribePublishedFile" => subscribe as Slot,
        "EnumerateUserSubscribedFiles" => user_subscribed as Slot,
        "UnsubscribePublishedFile" => unsubscribe as Slot,
        "GetPublishedItemVoteDetails" => vote_details as Slot,
        "UpdateUserPublishedItemVote" => set_vote as Slot,
        "GetUserPublishedItemVoteDetails" => user_vote as Slot,
        "EnumerateUserSharedWorkshopFiles" => user_shared as Slot,
        "SetUserPublishedFileAction" => set_action as Slot,
        "EnumeratePublishedFilesByUserAction" => files_by_action as Slot,
        "EnumeratePublishedWorkshopFiles" => workshop_files as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
#[path = "published_files_tests.rs"]
mod tests;
