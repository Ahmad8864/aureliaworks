//! Daemon-backed Workshop answers.
//!
//! Queries, subscriptions, item state
//! and downloads; fail closed.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use aureliaworks_abi::{HSteamPipe, HSteamUser, SteamApiCall};

use crate::ipc::{self, Daemon, Error, Fields, UgcItem, UgcPage, UgcState, cmd, ugc_flag};
use crate::licensing::eresult;
use crate::log;
use crate::pack::{Packed, by_os};
use crate::state::state;

/// `k_UGCQueryHandleInvalid`.
pub const INVALID_QUERY: u64 = u64::MAX;
/// `k_EUserUGCList_Subscribed`.
pub const LIST_SUBSCRIBED: u32 = 6;
/// `k_EUserUGCList_Published`.
pub const LIST_PUBLISHED: u32 = 0;
/// `k_EUserUGCList_Favorited`.
pub const LIST_FAVORITED: u32 = 5;
/// `k_EUserUGCList_Followed`.
pub const LIST_FOLLOWED: u32 = 8;
/// `k_UGCUpdateHandleInvalid`.
pub const INVALID_UPDATE: u64 = u64::MAX;
/// Item state answer lifetime.
const STATE_TTL: Duration = Duration::from_secs(2);

/// `EItemUpdateStatus` values.
pub mod update_status {
    pub const INVALID: u32 = 0;
    pub const PREPARING_CONFIG: u32 = 1;
    pub const PREPARING_CONTENT: u32 = 2;
    pub const COMMITTING: u32 = 5;
}

/// `k_EResultFileNotFound`.
pub const FILE_NOT_FOUND: i32 = 9;
/// Publishes an item; pushed as progress.
pub const UGC_PUBLISH: u8 = 203;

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
    /// `SteamUGCRequestUGCDetailsResult_t` size.
    pub details_result: usize,
}

/// Sizes by `STEAMUGC_INTERFACE_VERSION`.
pub fn layout(version: &str) -> Option<Layout> {
    let n: u32 = version
        .strip_prefix("STEAMUGC_INTERFACE_VERSION")?
        .parse()
        .ok()?;
    let old = (by_os(9764, 9776), by_os(12, 16));
    let new = (by_os(9772, 9784), by_os(28, 32));
    // No child count, no cached flag.
    let first = (by_os(9760, 9768), by_os(12, 16));
    let (query_completed, (details, item_installed)) = match n {
        1 => (24, first),
        2..=10 => (24, old),
        11..=18 => (280, old),
        19..=21 => (280, new),
        _ => return None,
    };
    Some(Layout {
        query_completed,
        details,
        item_installed,
        details_result: if n == 1 {
            details
        } else {
            details + crate::pack::PACK
        },
    })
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
    let clamp = |n: u64| i32::try_from(n).unwrap_or(i32::MAX);
    let tags = cut(&item.tags, TAGS_LEN);
    let mut b = Packed::new()
        .u64(item.id)
        .i32(item.result)
        .u32(item.file_type)
        .u32(item.creator_app)
        .u32(item.consumer_app)
        .bytes(cut(&item.title, 129), 129)
        .bytes(cut(&item.description, 8000), 8000)
        .u64(item.owner)
        .u32(item.created)
        .u32(item.updated)
        .u32(0)
        .u32(item.visibility)
        .bool(item.banned)
        .bool(item.accepted)
        .bool(tags.len() < item.tags.len())
        .bytes(tags, TAGS_LEN)
        .u64(item.file)
        .u64(item.preview_file)
        .bytes(cut(&item.file_name, 260), 260)
        .i32(clamp(item.file_size))
        .i32(clamp(item.preview_size))
        .bytes(cut(&item.url, 256), 256)
        .u32(item.votes_up)
        .u32(item.votes_down)
        .u32(item.score.to_bits())
        .u32(item.children)
        .u64(item.file_size)
        .finish();
    b.resize(size, 0);
    b
}

/// `k_cchTagListMax`.
const TAGS_LEN: usize = 1025;

/// Text cut to leave a NUL.
pub fn cut(text: &str, cap: usize) -> &[u8] {
    let bytes = text.as_bytes();
    &bytes[..bytes.len().min(cap - 1)]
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
    Packed::new().i32(result).u64(id).finish()
}

/// `DownloadItemResult_t`.
pub fn download_result_bytes(app_id: u32, id: u64, result: i32) -> Vec<u8> {
    Packed::new().u32(app_id).u64(id).i32(result).finish()
}

/// `ItemInstalled_t`, `size` long.
pub fn item_installed_bytes(app_id: u32, id: u64, size: usize) -> Vec<u8> {
    let mut b = Packed::new().u32(app_id).u64(id).u64(0).u64(0).finish();
    b.resize(size, 0);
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
    /// Subscribed items to download, in order.
    waiting: VecDeque<Wanted>,
    /// Item being checked or downloaded.
    fetching: Option<u64>,
    /// Missing subscriptions were looked up.
    swept: bool,
}

/// One subscribed item to download.
#[derive(Debug, Clone, Copy)]
struct Wanted {
    id: u64,
    pipe: HSteamPipe,
    user: HSteamUser,
    layout: Layout,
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

/// Downloads missing subscriptions, once per connection.
pub fn fetch_missing(pipe: HSteamPipe, user: HSteamUser, ids: &[u64], layout: Layout) {
    let Some(d) = ipc::current() else {
        return;
    };
    if ids.is_empty() || std::mem::replace(&mut cache(&d).swept, true) {
        return;
    }
    fetch(pipe, user, ids, layout);
}

/// Queues items; installed ones are skipped.
fn fetch(pipe: HSteamPipe, user: HSteamUser, ids: &[u64], layout: Layout) {
    let Some(d) = ipc::current() else {
        return;
    };
    {
        let mut c = cache(&d);
        for &id in ids {
            let known = c.fetching == Some(id)
                || c.downloads.contains_key(&id)
                || c.waiting.iter().any(|w| w.id == id);
            if !known {
                c.waiting.push_back(Wanted {
                    id,
                    pipe,
                    user,
                    layout,
                });
            }
        }
    }
    fetch_next();
}

/// Starts the next queued item.
fn fetch_next() {
    let Some(d) = ipc::current() else {
        return;
    };
    let next = {
        let mut c = cache(&d);
        if c.fetching.is_some() {
            return;
        }
        let Some(next) = c.waiting.pop_front() else {
            return;
        };
        c.fetching = Some(next.id);
        next
    };
    let Wanted {
        id,
        pipe,
        user,
        layout,
    } = next;
    let checked = move |reply: ipc::Reply| {
        let Some(state) = reply.as_ref().ok().and_then(|b| UgcState::parse(b)) else {
            log::line(&format!("Workshop item {id} not checked: {reply:?}"));
            if let Some(d) = ipc::current() {
                let mut c = cache(&d);
                c.fetching = None;
                c.waiting.clear();
            }
            return;
        };
        if state.flags & ugc_flag::INSTALLED != 0 {
            fetch_done(id);
            return;
        }
        log::line(&format!("downloading subscribed Workshop item {id}"));
        if !download(pipe, user, id, layout) {
            fetch_done(id);
        }
    };
    d.request_async(pipe, user, cmd::UGC_ITEM_STATE, &id.to_le_bytes(), checked);
}

/// Moves on when `id` was current.
fn fetch_done(id: u64) {
    let Some(d) = ipc::current() else {
        return;
    };
    {
        let mut c = cache(&d);
        if c.fetching != Some(id) {
            return;
        }
        c.fetching = None;
    }
    fetch_next();
}

/// Subscribe or unsubscribe call.
///
/// Subscribing also downloads, like Steam.
pub fn set_subscribed(
    pipe: HSteamPipe,
    user: HSteamUser,
    id: u64,
    on: bool,
    layout: Option<Layout>,
) -> SteamApiCall {
    let (command, callback) = if on {
        (cmd::UGC_SUBSCRIBE, callback::SUBSCRIBED)
    } else {
        (cmd::UGC_UNSUBSCRIBE, callback::UNSUBSCRIBED)
    };
    let build = move |reply: &ipc::Reply| {
        let result = if reply.is_ok() {
            if let Some(d) = ipc::current() {
                let mut c = cache(&d);
                // Steam's list may lag behind.
                if let Some(ids) = &mut c.subscribed {
                    ids.retain(|s| *s != id);
                    if on {
                        ids.push(id);
                    }
                }
                c.states.remove(&id);
                c.waiting.retain(|w| w.id != id);
            }
            if let Some(layout) = layout.filter(|_| on) {
                fetch(pipe, user, &[id], layout);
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
    let pending = {
        let c = cache(&d);
        c.downloads.contains_key(&id) || c.waiting.iter().any(|w| w.id == id)
    };
    if flags & item_state::DOWNLOADING == 0 && pending {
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
    drop(st);
    fetch_done(id);
}

/// `CreateItemResult_t` bytes.
pub fn create_item_bytes(result: i32, id: u64, needs_legal: bool) -> Vec<u8> {
    Packed::new().i32(result).u64(id).bool(needs_legal).finish()
}

/// `SubmitItemUpdateResult_t` bytes.
pub fn submit_bytes(result: i32, needs_legal: bool, id: u64) -> Vec<u8> {
    Packed::new().i32(result).bool(needs_legal).u64(id).finish()
}

/// Creates an item through the daemon.
pub fn create_item(pipe: HSteamPipe, user: HSteamUser, file_type: u32) -> SteamApiCall {
    let build = |reply: &ipc::Reply| {
        let id = reply
            .as_ref()
            .ok()
            .and_then(|b| Some(u64::from_le_bytes(b.get(..8)?.try_into().ok()?)));
        match id {
            Some(id) => {
                // Older daemons send no flag.
                let agreement = reply.as_ref().is_ok_and(|b| b.get(8) == Some(&1));
                create_item_bytes(eresult::OK, id, agreement)
            }
            None => {
                if let Err(e) = reply {
                    log::line(&format!("CreateItem failed: {e}"));
                }
                create_item_bytes(reply_result(reply), 0, false)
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

/// Where an extra preview comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewSource {
    File(String),
    Id(String),
}

/// One extra preview to set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewChange {
    /// Existing one to replace.
    pub index: Option<u32>,
    pub kind: Option<u32>,
    pub source: PreviewSource,
}

/// Changes a game collects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemUpdate {
    pub id: u64,
    /// `ELanguage` of title and text.
    pub language: Option<u32>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub metadata: Option<String>,
    pub note: Option<String>,
    pub visibility: Option<u32>,
    pub tags: Option<Vec<String>>,
    pub admin_tags: bool,
    pub content: Option<String>,
    pub preview: Option<String>,
    pub clear_pairs: bool,
    pub removed_pairs: Vec<String>,
    pub pairs: Vec<(String, String)>,
    pub previews: Vec<PreviewChange>,
    pub removed_previews: Vec<u32>,
    pub descriptors: Vec<u32>,
    pub removed_descriptors: Vec<u32>,
    pub branch_min: Option<String>,
    pub branch_max: Option<String>,
    /// A given file does not exist.
    pub missing: bool,
    /// Status, bytes done and total.
    pub progress: (u32, u64, u64),
}

/// Builds a request body.
#[derive(Default)]
struct Body(Vec<u8>);

impl Body {
    fn flag(&mut self, on: bool) {
        self.0.push(u8::from(on));
    }

    fn number(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn text(&mut self, value: &str) {
        ipc::put_blob(&mut self.0, value.as_bytes());
    }

    /// Presence byte, then the value.
    fn optional<T>(&mut self, value: Option<&T>, put: impl FnOnce(&mut Self, &T)) {
        self.flag(value.is_some());
        if let Some(value) = value {
            put(self, value);
        }
    }

    fn list<T>(&mut self, values: &[T], put: impl Fn(&mut Self, &T)) {
        let count = u32::try_from(values.len()).unwrap_or(u32::MAX);
        self.number(count);
        for value in values.iter().take(count as usize) {
            put(self, value);
        }
    }
}

impl ItemUpdate {
    /// `UGC_PUBLISH` request body.
    pub fn payload(&self) -> Vec<u8> {
        let number = |b: &mut Body, v: &u32| b.number(*v);
        let text = |b: &mut Body, v: &String| b.text(v);
        let mut out = Body(self.id.to_le_bytes().to_vec());
        out.optional(self.language.as_ref(), number);
        for value in [&self.title, &self.description, &self.metadata, &self.note] {
            out.optional(value.as_ref(), text);
        }
        out.optional(self.visibility.as_ref(), number);
        out.optional(self.tags.as_ref(), |b, tags| b.list(tags, text));
        out.flag(self.admin_tags);
        out.optional(self.content.as_ref(), text);
        out.optional(self.preview.as_ref(), text);
        out.flag(self.clear_pairs);
        out.list(&self.removed_pairs, text);
        out.list(&self.pairs, |b, (key, value)| {
            b.text(key);
            b.text(value);
        });
        out.list(&self.previews, |b, p| {
            b.optional(p.index.as_ref(), number);
            b.optional(p.kind.as_ref(), number);
            let (id, value) = match &p.source {
                PreviewSource::File(path) => (false, path),
                PreviewSource::Id(id) => (true, id),
            };
            b.flag(id);
            b.text(value);
        });
        out.list(&self.removed_previews, number);
        out.list(&self.descriptors, number);
        out.list(&self.removed_descriptors, number);
        out.optional(self.branch_min.as_ref(), text);
        out.optional(self.branch_max.as_ref(), text);
        out.0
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
            progress: (update_status::PREPARING_CONFIG, 0, 0),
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

/// Status and byte counts.
pub fn progress(handle: u64) -> (u32, u64, u64) {
    updates()
        .open
        .get(&handle)
        .map_or((update_status::INVALID, 0, 0), |u| u.progress)
}

/// Daemon push: an upload moved on.
pub fn on_progress(body: &[u8]) {
    let mut f = Fields::new(body);
    let (Some(id), Some(status), Some(done), Some(total)) = (f.u64(), f.u32(), f.u64(), f.u64())
    else {
        return;
    };
    for update in updates().open.values_mut().filter(|u| u.id == id) {
        // Only submitted ones upload.
        if update.progress.0 != update_status::PREPARING_CONFIG {
            update.progress = (status, done, total);
        }
    }
}

/// Result and agreement flag.
fn submit_outcome(reply: &ipc::Reply) -> (i32, bool) {
    let Ok(body) = reply else {
        return (reply_result(reply), false);
    };
    let mut f = Fields::new(body);
    match (f.u32(), f.u8()) {
        (Some(result), Some(agreement)) => (result.cast_signed(), agreement != 0),
        _ => (eresult::FAIL, false),
    }
}

/// Sends the update as call.
pub fn submit(
    pipe: HSteamPipe,
    user: HSteamUser,
    handle: u64,
    note: Option<String>,
) -> SteamApiCall {
    let update = {
        let mut all = updates();
        let Some(update) = all.open.get_mut(&handle) else {
            return 0;
        };
        update.note = note.filter(|n| !n.is_empty());
        update.progress.0 = match update.content {
            Some(_) => update_status::PREPARING_CONTENT,
            None => update_status::COMMITTING,
        };
        update.clone()
    };
    let id = update.id;
    if update.missing {
        // Half an item helps nobody.
        updates().open.remove(&handle);
        let call = state().start_call(pipe);
        let bytes = submit_bytes(FILE_NOT_FOUND, false, id);
        state().finish_call(call, callback::SUBMIT_UPDATE, &bytes, false);
        return call;
    }
    let build = move |reply: &ipc::Reply| {
        updates().open.remove(&handle);
        let (result, agreement) = submit_outcome(reply);
        match reply {
            Ok(_) if result == eresult::OK => {}
            Ok(_) => log::line(&format!("SubmitItemUpdate {id}: EResult {result}")),
            Err(e) => log::line(&format!("SubmitItemUpdate {id} failed: {e}")),
        }
        submit_bytes(result, agreement, id)
    };
    ipc::api_call(
        pipe,
        user,
        UGC_PUBLISH,
        &update.payload(),
        callback::SUBMIT_UPDATE,
        build,
    )
}

#[cfg(test)]
#[path = "workshop_tests.rs"]
mod tests;
