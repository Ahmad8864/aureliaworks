//! Daemon-backed Workshop answers.
//!
//! Queries, subscriptions, item state
//! and downloads; fail closed.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use aurelia_steamworks_abi::{HSteamPipe, HSteamUser, SteamApiCall};

use crate::ipc::{self, Daemon, Error, UgcItem, UgcPage, UgcState, cmd, ugc_flag, ugc_update};
use crate::licensing::eresult;
use crate::log;
use crate::state::state;

/// `k_UGCQueryHandleInvalid`.
pub const INVALID_QUERY: u64 = u64::MAX;
/// `k_EUserUGCList_Subscribed`.
pub const LIST_SUBSCRIBED: u32 = 6;
/// `k_EUserUGCList_Published`.
pub const LIST_PUBLISHED: u32 = 0;
/// `k_UGCUpdateHandleInvalid`.
pub const INVALID_UPDATE: u64 = u64::MAX;
/// Item state answer lifetime.
const STATE_TTL: Duration = Duration::from_secs(2);

/// `EItemUpdateStatus` values.
pub mod update_status {
    pub const INVALID: u32 = 0;
    pub const PREPARING_CONFIG: u32 = 1;
    pub const COMMITTING: u32 = 5;
}

/// Callback IDs.
pub mod callback {
    pub const QUERY_COMPLETED: i32 = 3401;
    pub const ITEM_INSTALLED: i32 = 3405;
    pub const DOWNLOAD_RESULT: i32 = 3406;
    pub const SUBSCRIBED: i32 = 1313;
    pub const UNSUBSCRIBED: i32 = 1315;
    pub const CREATE_ITEM: i32 = 3403;
    pub const SUBMIT_UPDATE: i32 = 3404;
}

/// `EItemState` bits.
pub mod item_state {
    pub const SUBSCRIBED: u32 = 1;
    pub const INSTALLED: u32 = 4;
    pub const NEEDS_UPDATE: u32 = 8;
    pub const DOWNLOADING: u32 = 16;
    pub const DOWNLOAD_PENDING: u32 = 32;
}

/// Struct sizes for one interface version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub query_completed: usize,
    pub details: usize,
    pub item_installed: usize,
}

/// Sizes by `STEAMUGC_INTERFACE_VERSION`.
pub fn layout(version: &str) -> Option<Layout> {
    let n: u32 = version
        .strip_prefix("STEAMUGC_INTERFACE_VERSION")?
        .parse()
        .ok()?;
    let (query_completed, details, item_installed) = match n {
        4..=10 => (24, 9764, 12),
        12..=18 => (280, 9764, 12),
        20 | 21 => (280, 9772, 28),
        _ => return None,
    };
    Some(Layout {
        query_completed,
        details,
        item_installed,
    })
}

/// Field offsets of `SteamUGCDetails_t`.
mod details_at {
    pub const RESULT: usize = 8;
    pub const FILE_TYPE: usize = 12;
    pub const CREATOR_APP: usize = 16;
    pub const CONSUMER_APP: usize = 20;
    pub const TITLE: (usize, usize) = (24, 129);
    pub const DESCRIPTION: (usize, usize) = (153, 8000);
    pub const OWNER: usize = 8156;
    pub const CREATED: usize = 8164;
    pub const UPDATED: usize = 8168;
    pub const VISIBILITY: usize = 8176;
    pub const BANNED: usize = 8180;
    pub const ACCEPTED: usize = 8181;
    pub const TAGS_TRUNCATED: usize = 8182;
    pub const TAGS: (usize, usize) = (8183, 1025);
    pub const FILE: usize = 9208;
    pub const PREVIEW_FILE: usize = 9216;
    pub const FILE_NAME: (usize, usize) = (9224, 260);
    pub const FILE_SIZE: usize = 9484;
    pub const PREVIEW_SIZE: usize = 9488;
    pub const URL: (usize, usize) = (9492, 256);
    pub const VOTES_UP: usize = 9748;
    pub const VOTES_DOWN: usize = 9752;
    pub const SCORE: usize = 9756;
    pub const CHILDREN: usize = 9760;
    pub const TOTAL_SIZE: usize = 9764;
}

fn put(buf: &mut [u8], at: usize, bytes: &[u8]) {
    if let Some(dst) = buf.get_mut(at..at + bytes.len()) {
        dst.copy_from_slice(bytes);
    }
}

/// Copies text; returns true if cut.
fn put_text(buf: &mut [u8], (at, cap): (usize, usize), text: &str) -> bool {
    let bytes = text.as_bytes();
    let n = bytes.len().min(cap - 1);
    put(buf, at, &bytes[..n]);
    n < bytes.len()
}

/// `SteamUGCDetails_t` bytes, `size` long.
pub fn details_bytes(item: &UgcItem, size: usize) -> Vec<u8> {
    use details_at::*;
    let mut b = vec![0u8; size];
    let clamp = |n: u64| i32::try_from(n).unwrap_or(i32::MAX).to_le_bytes();
    put(&mut b, 0, &item.id.to_le_bytes());
    put(&mut b, RESULT, &item.result.to_le_bytes());
    put(&mut b, FILE_TYPE, &item.file_type.to_le_bytes());
    put(&mut b, CREATOR_APP, &item.creator_app.to_le_bytes());
    put(&mut b, CONSUMER_APP, &item.consumer_app.to_le_bytes());
    put_text(&mut b, TITLE, &item.title);
    put_text(&mut b, DESCRIPTION, &item.description);
    put(&mut b, OWNER, &item.owner.to_le_bytes());
    put(&mut b, CREATED, &item.created.to_le_bytes());
    put(&mut b, UPDATED, &item.updated.to_le_bytes());
    put(&mut b, VISIBILITY, &item.visibility.to_le_bytes());
    put(&mut b, BANNED, &[u8::from(item.banned)]);
    put(&mut b, ACCEPTED, &[u8::from(item.accepted)]);
    let cut = put_text(&mut b, TAGS, &item.tags);
    put(&mut b, TAGS_TRUNCATED, &[u8::from(cut)]);
    put(&mut b, FILE, &item.file.to_le_bytes());
    put(&mut b, PREVIEW_FILE, &item.preview_file.to_le_bytes());
    put_text(&mut b, FILE_NAME, &item.file_name);
    put(&mut b, FILE_SIZE, &clamp(item.file_size));
    put(&mut b, PREVIEW_SIZE, &clamp(item.preview_size));
    put_text(&mut b, URL, &item.url);
    put(&mut b, VOTES_UP, &item.votes_up.to_le_bytes());
    put(&mut b, VOTES_DOWN, &item.votes_down.to_le_bytes());
    put(&mut b, SCORE, &item.score.to_bits().to_le_bytes());
    put(&mut b, CHILDREN, &item.children.to_le_bytes());
    put(&mut b, TOTAL_SIZE, &item.file_size.to_le_bytes());
    b
}

/// `SteamUGCQueryCompleted_t`, `size` long.
pub fn query_completed_bytes(
    handle: u64,
    result: i32,
    page: Option<&UgcPage>,
    size: usize,
) -> Vec<u8> {
    let mut b = vec![0u8; size];
    put(&mut b, 0, &handle.to_le_bytes());
    put(&mut b, 8, &result.to_le_bytes());
    if let Some(page) = page {
        let returned = u32::try_from(page.items.len()).unwrap_or(u32::MAX);
        put(&mut b, 12, &returned.to_le_bytes());
        put(&mut b, 16, &page.total.to_le_bytes());
        if size >= 280 {
            put_text(&mut b, (21, 256), &page.next_cursor);
        }
    }
    b
}

/// Subscribe or unsubscribe result.
pub fn subscribe_result_bytes(result: i32, id: u64) -> Vec<u8> {
    let mut b = result.to_le_bytes().to_vec();
    b.extend_from_slice(&id.to_le_bytes());
    b
}

/// `DownloadItemResult_t`.
pub fn download_result_bytes(app_id: u32, id: u64, result: i32) -> Vec<u8> {
    let mut b = app_id.to_le_bytes().to_vec();
    b.extend_from_slice(&id.to_le_bytes());
    b.extend_from_slice(&result.to_le_bytes());
    b
}

/// `ItemInstalled_t`, `size` long.
pub fn item_installed_bytes(app_id: u32, id: u64, size: usize) -> Vec<u8> {
    let mut b = vec![0u8; size];
    put(&mut b, 0, &app_id.to_le_bytes());
    put(&mut b, 4, &id.to_le_bytes());
    b
}

/// What a query asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spec {
    pub kind: u8,
    pub query_type: u32,
    pub page: u32,
    pub cursor: String,
    pub search: String,
    pub tags: Vec<String>,
    pub ids: Vec<u64>,
    pub excluded: Vec<String>,
    pub account: u32,
    pub list: u32,
}

impl Spec {
    pub fn payload(&self) -> Vec<u8> {
        let mut out = vec![self.kind];
        out.extend_from_slice(&self.query_type.to_le_bytes());
        out.extend_from_slice(&self.page.to_le_bytes());
        ipc::put_blob(&mut out, self.cursor.as_bytes());
        ipc::put_blob(&mut out, self.search.as_bytes());
        let len = |n: usize| u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes();
        out.extend_from_slice(&len(self.tags.len()));
        for tag in &self.tags {
            ipc::put_blob(&mut out, tag.as_bytes());
        }
        out.extend_from_slice(&len(self.ids.len()));
        for id in &self.ids {
            out.extend_from_slice(&id.to_le_bytes());
        }
        out.extend_from_slice(&len(self.excluded.len()));
        for tag in &self.excluded {
            ipc::put_blob(&mut out, tag.as_bytes());
        }
        out.extend_from_slice(&self.account.to_le_bytes());
        out.extend_from_slice(&self.list.to_le_bytes());
        out
    }
}

struct Query {
    spec: Spec,
    page: Option<UgcPage>,
}

#[derive(Default)]
struct Queries {
    next: u64,
    open: HashMap<u64, Query>,
}

static QUERIES: LazyLock<Mutex<Queries>> = LazyLock::new(Mutex::default);

fn queries() -> MutexGuard<'static, Queries> {
    QUERIES.lock().unwrap_or_else(|e| e.into_inner())
}

/// New handle; invalid without daemon.
pub fn create(spec: Spec) -> u64 {
    if ipc::current().is_none() {
        return INVALID_QUERY;
    }
    let mut q = queries();
    q.next = q.next.wrapping_add(1).max(1);
    if q.next == INVALID_QUERY {
        q.next = 1;
    }
    let handle = q.next;
    q.open.insert(handle, Query { spec, page: None });
    handle
}

/// Edits an unsent query.
pub fn edit(handle: u64, f: impl FnOnce(&mut Spec)) -> bool {
    match queries().open.get_mut(&handle) {
        Some(query) if query.page.is_none() => {
            f(&mut query.spec);
            true
        }
        _ => false,
    }
}

pub fn release(handle: u64) -> bool {
    queries().open.remove(&handle).is_some()
}

fn reply_result(reply: &ipc::Reply) -> i32 {
    match reply {
        Ok(_) | Err(Error::Failed(_)) => eresult::FAIL,
        Err(_) => eresult::NO_CONNECTION,
    }
}

/// Runs the query as call.
pub fn send(pipe: HSteamPipe, user: HSteamUser, handle: u64, layout: Layout) -> SteamApiCall {
    let Some(spec) = queries().open.get(&handle).map(|q| q.spec.clone()) else {
        return 0;
    };
    let build = move |reply: &ipc::Reply| {
        let page = reply.as_ref().ok().and_then(|b| UgcPage::parse(b));
        let result = if page.is_some() {
            eresult::OK
        } else {
            reply_result(reply)
        };
        let bytes = query_completed_bytes(handle, result, page.as_ref(), layout.query_completed);
        if let Some(query) = queries().open.get_mut(&handle) {
            query.page = page;
        }
        bytes
    };
    ipc::api_call(
        pipe,
        user,
        cmd::UGC_QUERY,
        &spec.payload(),
        callback::QUERY_COMPLETED,
        build,
    )
}

/// Result `index` of a finished query.
pub fn result(handle: u64, index: u32) -> Option<UgcItem> {
    let q = queries();
    let page = q.open.get(&handle)?.page.as_ref()?;
    page.items.get(usize::try_from(index).ok()?).cloned()
}

/// Per-connection subscription and state cache.
#[derive(Default)]
struct Cache {
    owner: usize,
    subscribed: Option<Vec<u64>>,
    /// Item to pipe and layout.
    downloads: HashMap<u64, (HSteamPipe, Layout)>,
    /// Recent item states.
    states: HashMap<u64, (Instant, Option<UgcState>)>,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

fn cache(daemon: &Arc<Daemon>) -> MutexGuard<'static, Cache> {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let owner = Arc::as_ptr(daemon) as usize;
    if cache.owner != owner {
        *cache = Cache {
            owner,
            ..Cache::default()
        };
    }
    cache
}

/// Subscribed IDs; empty when unknown.
pub fn subscribed(pipe: HSteamPipe, user: HSteamUser) -> Vec<u64> {
    let Some(d) = ipc::current() else {
        return Vec::new();
    };
    if let Some(ids) = &cache(&d).subscribed {
        return ids.clone();
    }
    let reply = d.request(pipe, user, cmd::UGC_SUBSCRIBED, &[]);
    match reply.as_ref().ok().and_then(|b| ipc::parse_ids(b)) {
        Some(ids) => {
            cache(&d).subscribed = Some(ids.clone());
            ids
        }
        None => {
            log::line(&format!("subscribed items failed: {reply:?}"));
            Vec::new()
        }
    }
}

/// Subscribe or unsubscribe call.
pub fn set_subscribed(pipe: HSteamPipe, user: HSteamUser, id: u64, on: bool) -> SteamApiCall {
    let (command, callback) = if on {
        (cmd::UGC_SUBSCRIBE, callback::SUBSCRIBED)
    } else {
        (cmd::UGC_UNSUBSCRIBE, callback::UNSUBSCRIBED)
    };
    let build = move |reply: &ipc::Reply| {
        let result = if reply.is_ok() {
            if let Some(d) = ipc::current() {
                let mut c = cache(&d);
                c.subscribed = None;
                c.states.remove(&id);
            }
            eresult::OK
        } else {
            reply_result(reply)
        };
        subscribe_result_bytes(result, id)
    };
    ipc::api_call(pipe, user, command, &id.to_le_bytes(), callback, build)
}

/// Install facts of one item, cached.
pub fn state_of(pipe: HSteamPipe, user: HSteamUser, id: u64) -> Option<UgcState> {
    let d = ipc::current()?;
    if let Some((at, state)) = cache(&d).states.get(&id)
        && at.elapsed() < STATE_TTL
    {
        return state.clone();
    }
    let reply = d.request(pipe, user, cmd::UGC_ITEM_STATE, &id.to_le_bytes());
    let state = reply.as_ref().ok().and_then(|b| UgcState::parse(b));
    // Downloads change fast; don't cache.
    let busy = state
        .as_ref()
        .is_some_and(|s| s.flags & ugc_flag::DOWNLOADING != 0);
    if !busy {
        cache(&d).states.insert(id, (Instant::now(), state.clone()));
    }
    state
}

/// `EItemState` bits for one item.
pub fn item_state(pipe: HSteamPipe, user: HSteamUser, id: u64) -> u32 {
    let Some(d) = ipc::current() else {
        return 0;
    };
    let mut flags = 0;
    if subscribed(pipe, user).contains(&id) {
        flags |= item_state::SUBSCRIBED;
    }
    if let Some(state) = state_of(pipe, user, id) {
        if state.flags & ugc_flag::INSTALLED != 0 {
            flags |= item_state::INSTALLED;
        }
        if state.flags & ugc_flag::NEEDS_UPDATE != 0 {
            flags |= item_state::NEEDS_UPDATE;
        }
        if state.flags & ugc_flag::DOWNLOADING != 0 {
            flags |= item_state::DOWNLOADING;
        }
    }
    if flags & item_state::DOWNLOADING == 0 && cache(&d).downloads.contains_key(&id) {
        flags |= item_state::DOWNLOAD_PENDING;
    }
    flags
}

/// Starts a download; result comes pushed.
pub fn download(pipe: HSteamPipe, user: HSteamUser, id: u64, layout: Layout) -> bool {
    let Some(d) = ipc::current() else {
        return false;
    };
    if id == 0 {
        return false;
    }
    {
        let mut c = cache(&d);
        c.downloads.insert(id, (pipe, layout));
        c.states.remove(&id);
    }
    let app_id = d.app_id();
    let mut body = id.to_le_bytes().to_vec();
    body.push(1);
    d.request_async(pipe, user, cmd::UGC_DOWNLOAD, &body, move |reply| {
        if let Err(e) = reply {
            log::line(&format!("DownloadItem {id} failed: {e}"));
            downloaded(app_id, id, reply_result(&Err(e)));
        }
    });
    true
}

/// Pushed or failed download end.
pub fn downloaded(app_id: u32, id: u64, result: i32) {
    let target = {
        let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        c.states.remove(&id);
        c.downloads.remove(&id)
    };
    let Some((pipe, layout)) = target else {
        return;
    };
    let mut st = state();
    let bytes = download_result_bytes(app_id, id, result);
    st.post_callback(pipe, callback::DOWNLOAD_RESULT, &bytes);
    if result == eresult::OK {
        let bytes = item_installed_bytes(app_id, id, layout.item_installed);
        st.post_callback(pipe, callback::ITEM_INSTALLED, &bytes);
    }
}

/// `CreateItemResult_t` bytes.
pub fn create_item_bytes(result: i32, id: u64, needs_legal: bool) -> [u8; 16] {
    let mut b = [0u8; 16];
    put(&mut b, 0, &result.to_le_bytes());
    put(&mut b, 4, &id.to_le_bytes());
    b[12] = u8::from(needs_legal);
    b
}

/// `SubmitItemUpdateResult_t` bytes.
pub fn submit_bytes(result: i32, needs_legal: bool, id: u64) -> [u8; 16] {
    let mut b = [0u8; 16];
    put(&mut b, 0, &result.to_le_bytes());
    b[4] = u8::from(needs_legal);
    put(&mut b, 8, &id.to_le_bytes());
    b
}

/// Creates an item through the daemon.
pub fn create_item(pipe: HSteamPipe, user: HSteamUser, file_type: u32) -> SteamApiCall {
    let build = |reply: &ipc::Reply| {
        let id = reply
            .as_ref()
            .ok()
            .and_then(|b| Some(u64::from_le_bytes(b.get(..8)?.try_into().ok()?)));
        match id {
            Some(id) => create_item_bytes(eresult::OK, id, false).to_vec(),
            None => {
                if let Err(e) = reply {
                    log::line(&format!("CreateItem failed: {e}"));
                }
                create_item_bytes(reply_result(reply), 0, false).to_vec()
            }
        }
    };
    ipc::api_call(
        pipe,
        user,
        cmd::UGC_CREATE,
        &file_type.to_le_bytes(),
        callback::CREATE_ITEM,
        build,
    )
}

/// Changes a game collects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemUpdate {
    pub id: u64,
    pub title: Option<String>,
    pub description: Option<String>,
    pub visibility: Option<u32>,
    pub tags: Option<Vec<String>>,
    /// First change we cannot make.
    pub refused: Option<String>,
    pub status: u32,
}

impl ItemUpdate {
    /// `UGC_UPDATE` request body.
    pub fn payload(&self) -> Vec<u8> {
        let mut fields = 0;
        let mut set = |on: bool, bit: u8| {
            if on {
                fields |= bit;
            }
        };
        set(self.title.is_some(), ugc_update::TITLE);
        set(self.description.is_some(), ugc_update::DESCRIPTION);
        set(self.visibility.is_some(), ugc_update::VISIBILITY);
        set(self.tags.is_some(), ugc_update::TAGS);
        let mut out = self.id.to_le_bytes().to_vec();
        out.push(fields);
        ipc::put_blob(&mut out, self.title.as_deref().unwrap_or("").as_bytes());
        ipc::put_blob(
            &mut out,
            self.description.as_deref().unwrap_or("").as_bytes(),
        );
        out.extend_from_slice(&self.visibility.unwrap_or(0).to_le_bytes());
        let tags = self.tags.as_deref().unwrap_or(&[]);
        let n = u32::try_from(tags.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&n.to_le_bytes());
        for tag in tags.iter().take(n as usize) {
            ipc::put_blob(&mut out, tag.as_bytes());
        }
        out
    }
}

#[derive(Default)]
struct Updates {
    next: u64,
    open: HashMap<u64, ItemUpdate>,
}

static UPDATES: LazyLock<Mutex<Updates>> = LazyLock::new(Mutex::default);

fn updates() -> MutexGuard<'static, Updates> {
    UPDATES.lock().unwrap_or_else(|e| e.into_inner())
}

/// New update handle; invalid offline.
pub fn start_update(id: u64) -> u64 {
    if ipc::current().is_none() || id == 0 {
        return INVALID_UPDATE;
    }
    let mut u = updates();
    u.next = u.next.wrapping_add(1).max(1);
    if u.next == INVALID_UPDATE {
        u.next = 1;
    }
    let handle = u.next;
    u.open.insert(
        handle,
        ItemUpdate {
            id,
            status: update_status::PREPARING_CONFIG,
            ..ItemUpdate::default()
        },
    );
    handle
}

/// Edits an open update.
pub fn edit_update(handle: u64, f: impl FnOnce(&mut ItemUpdate)) -> bool {
    match updates().open.get_mut(&handle) {
        Some(update) => {
            f(update);
            true
        }
        None => false,
    }
}

/// Marks a change we cannot make.
pub fn refuse(handle: u64, what: &str) -> bool {
    log::once(
        &format!("ugc:refuse:{what}"),
        &format!("Workshop {what} is not supported; SubmitItemUpdate will fail"),
    );
    edit_update(handle, |u| {
        u.refused.get_or_insert_with(|| what.to_string());
    });
    false
}

/// Status and byte counts.
pub fn progress(handle: u64) -> (u32, u64, u64) {
    let status = updates()
        .open
        .get(&handle)
        .map_or(update_status::INVALID, |u| u.status);
    (status, 0, 0)
}

/// Sends the update as call.
pub fn submit(pipe: HSteamPipe, user: HSteamUser, handle: u64) -> SteamApiCall {
    let Some(update) = updates().open.get(&handle).cloned() else {
        return 0;
    };
    let id = update.id;
    if let Some(what) = &update.refused {
        // Fail without asking Steam.
        let call = state().start_call(pipe);
        if call != 0 {
            log::line(&format!("SubmitItemUpdate {id}: {what} unsupported"));
            let bytes = submit_bytes(eresult::FAIL, false, id);
            state().finish_call(call, callback::SUBMIT_UPDATE, &bytes, false);
        }
        updates().open.remove(&handle);
        return call;
    }
    edit_update(handle, |u| u.status = update_status::COMMITTING);
    let build = move |reply: &ipc::Reply| {
        updates().open.remove(&handle);
        let result = match reply {
            Ok(_) => eresult::OK,
            Err(e) => {
                log::line(&format!("SubmitItemUpdate {id} failed: {e}"));
                reply_result(reply)
            }
        };
        submit_bytes(result, false, id).to_vec()
    };
    ipc::api_call(
        pipe,
        user,
        cmd::UGC_UPDATE,
        &update.payload(),
        callback::SUBMIT_UPDATE,
        build,
    )
}

#[cfg(test)]
#[path = "workshop_tests.rs"]
mod tests;
