//! `ISteamInventory` through the daemon.
//!
//! Results are handles filled by callbacks.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{c_char, c_int};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aureliaworks_abi::{API_CALL_INVALID, HSteamPipe, HSteamUser, Slot, SteamApiCall};

use crate::game_calls::split;
use crate::guard::guard;
use crate::iface::{self, Iface, c_str, pipe_user};
use crate::ipc::{self, Fields, put_blob};
use crate::licensing::{self, copy_c_string};
use crate::log;
use crate::pack::Packed;
use crate::state::state;

/// Callback ids, probe-checked.
pub mod cb {
    pub const RESULT_READY: i32 = 4700;
    pub const FULL_UPDATE: i32 = 4701;
    pub const DEFINITIONS: i32 = 4702;
    pub const ELIGIBLE_PROMO: i32 = 4703;
    pub const PURCHASE: i32 = 4704;
    pub const PRICES: i32 = 4705;
}

/// IPC command; first byte is the operation.
const INVENTORY: u8 = 205;

mod op {
    pub const ALL: u8 = 0;
    pub const CONSUME: u8 = 1;
    pub const ADD_PROMO: u8 = 2;
    pub const GRANT_PROMO: u8 = 3;
    pub const EXCHANGE: u8 = 4;
    pub const SPLIT: u8 = 5;
    pub const COMBINE: u8 = 6;
    pub const DROP: u8 = 7;
    pub const MODIFY: u8 = 8;
    pub const INSPECT: u8 = 9;
    pub const DEFINITIONS: u8 = 10;
    pub const ELIGIBLE_PROMO: u8 = 11;
    pub const CURRENCY: u8 = 12;
    pub const PURCHASE: u8 = 13;
    pub const FINALIZE: u8 = 14;
}

/// `EResult` values used here.
mod result {
    pub const OK: i32 = 1;
    pub const INVALID_PARAM: i32 = 8;
    pub const ACCESS_DENIED: i32 = 15;
    pub const PENDING: i32 = 22;
}

/// `k_SteamInventoryResultInvalid`.
const INVALID: i32 = -1;
/// Entries the daemon takes per call.
const MAX_ENTRIES: u32 = 256;
/// Approving in a browser takes time.
const APPROVAL_POLL: Duration = Duration::from_secs(5);
const APPROVAL_POLLS: u32 = 120;

type Properties = Vec<(String, String)>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Item {
    id: u64,
    definition: i32,
    quantity: u16,
    flags: u16,
    properties: Properties,
}

struct Set {
    status: i32,
    time: u32,
    items: Vec<Item>,
}

#[derive(Default)]
struct Inventory {
    next: i32,
    results: HashMap<i32, Set>,
    /// Last complete inventory.
    known: Option<Vec<Item>>,
    definitions: BTreeMap<i32, Properties>,
    /// The whole list arrived.
    loaded: bool,
    loading: bool,
    promo: Vec<i32>,
    /// Set by `RequestPrices`.
    currency: Option<String>,
    next_update: u64,
    /// Change count and wire form.
    updates: HashMap<u64, (u32, Vec<u8>)>,
}

static INVENTORY_STATE: LazyLock<Mutex<Inventory>> = LazyLock::new(Mutex::default);

fn inventory() -> MutexGuard<'static, Inventory> {
    INVENTORY_STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn text(f: &mut Fields) -> Option<String> {
    Some(String::from_utf8_lossy(f.blob()?).into_owned())
}

fn properties(f: &mut Fields) -> Option<Properties> {
    let count = f.u32()?;
    (0..count).map(|_| Some((text(f)?, text(f)?))).collect()
}

/// Definitions by ID.
fn definitions(f: &mut Fields) -> Option<BTreeMap<i32, Properties>> {
    let mut out = BTreeMap::new();
    for _ in 0..f.u32()? {
        let properties = properties(f)?;
        if let Some(id) = get(&properties, "itemdefid").and_then(|v| v.parse().ok()) {
            out.insert(id, properties);
        }
    }
    Some(out)
}

type Answer = (Vec<Item>, BTreeMap<i32, Properties>);

/// Items, then definitions they use.
fn parse_items(body: &[u8]) -> Option<Answer> {
    let mut f = Fields::new(body);
    let mut items = Vec::new();
    for _ in 0..f.u32()? {
        items.push(Item {
            id: f.u64()?,
            definition: f.u32()?.cast_signed(),
            quantity: u16::try_from(f.u32()?).unwrap_or(u16::MAX),
            flags: u16::try_from(f.u32()?).ok()?,
            properties: properties(&mut f)?,
        });
    }
    Some((items, definitions(&mut f)?))
}

/// Property names ignore case.
fn get<'a>(properties: &'a Properties, name: &str) -> Option<&'a str> {
    let mut named = properties.iter();
    let found = named.find(|(k, _)| k.eq_ignore_ascii_case(name));
    found.map(|(_, v)| v.as_str())
}

/// Language variant first, plain, then English.
fn localized<'a>(properties: &'a Properties, name: &str, language: &str) -> Option<&'a str> {
    get(properties, &format!("{name}_{language}"))
        .or_else(|| get(properties, name))
        .or_else(|| get(properties, &format!("{name}_english")))
}

fn names(properties: &Properties) -> String {
    let names: Vec<&str> = properties.iter().map(|(k, _)| k.as_str()).collect();
    names.join(",")
}

/// `1;USD99,EUR89` in one currency.
fn price_in(price: &str, currency: &str) -> Option<u64> {
    let list = price.split(';').nth(1).unwrap_or(price);
    let find = |code: &str| {
        let mut prices = list.split(',').map(str::trim);
        prices.find_map(|p| p.strip_prefix(code)?.parse().ok())
    };
    // Valve's price points are US cents.
    find(currency).or_else(|| (currency == "USD").then(|| find("VLV")).flatten())
}

impl Inventory {
    fn price(&self, definition: i32) -> Option<u64> {
        let currency = self.currency.as_deref()?;
        let properties = self.definitions.get(&definition)?;
        let price = get(properties, "price").or_else(|| get(properties, "price_category"))?;
        price_in(price, currency)
    }

    fn prices(&self) -> Vec<(i32, u64)> {
        let ids = self.definitions.keys();
        ids.filter_map(|id| Some((*id, self.price(*id)?))).collect()
    }

    fn new_result(&mut self) -> i32 {
        self.next = self.next.checked_add(1).unwrap_or(1);
        let pending = Set {
            status: result::PENDING,
            time: 0,
            items: Vec::new(),
        };
        self.results.insert(self.next, pending);
        self.next
    }
}

fn now() -> u32 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    u32::try_from(now.unwrap_or_default().as_secs()).unwrap_or(0)
}

/// `SteamInventoryResultReady_t` bytes.
fn ready_bytes(handle: i32, status: i32) -> Vec<u8> {
    Packed::new().i32(handle).i32(status).finish()
}

/// What an answer is for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Wanted {
    /// The whole inventory.
    All,
    /// Only these instances.
    Only(Vec<u64>),
    Changed,
}

/// Fills a result and tells the game.
fn finish(pipe: HSteamPipe, handle: i32, wanted: &Wanted, status: i32, body: &[u8]) {
    let (status, (mut items, definitions)) = match parse_items(body) {
        Some(answer) if status == result::OK => (status, answer),
        None if status == result::OK => (2, Answer::default()),
        _ => (status, Answer::default()),
    };
    let mut fresh = false;
    {
        let mut inv = inventory();
        for (id, properties) in definitions {
            inv.definitions.entry(id).or_insert(properties);
        }
        if status == result::OK && !matches!(wanted, Wanted::Changed) {
            fresh = *wanted == Wanted::All && inv.known.as_ref() != Some(&items);
            inv.known = Some(items.clone());
        }
        if let Wanted::Only(ids) = wanted {
            items.retain(|i| ids.contains(&i.id));
        }
        let Some(set) = inv.results.get_mut(&handle) else {
            // Destroyed meanwhile, or never wanted.
            return;
        };
        *set = Set {
            status,
            time: now(),
            items,
        };
    }
    let mut st = state();
    if fresh {
        st.post_callback(pipe, cb::FULL_UPDATE, &handle.to_le_bytes());
    }
    st.post_callback(pipe, cb::RESULT_READY, &ready_bytes(handle, status));
}

/// Starts a call filling `out`.
///
/// # Safety
/// `out` null or writable.
unsafe fn start(this: *const Iface, out: *mut i32, body: Vec<u8>, wanted: Wanted) -> bool {
    let (pipe, user) = pipe_user(this);
    let handle = if out.is_null() {
        // The game does not care.
        INVALID
    } else {
        let handle = inventory().new_result();
        // SAFETY: forwarded caller contract.
        unsafe { out.write_unaligned(handle) };
        handle
    };
    let operation = body.first().copied().unwrap_or(0);
    let done = move |reply: ipc::Reply| {
        let (status, rest) = split(&reply);
        if status != result::OK {
            let why = reply.as_ref().err().map(ToString::to_string);
            log::line(&format!(
                "inventory call {operation} failed: {status} {}",
                why.unwrap_or_default()
            ));
        }
        finish(pipe, handle, &wanted, status, rest);
    };
    match ipc::current() {
        Some(daemon) => daemon.request_async(pipe, user, INVENTORY, &body, done),
        None => done(Err(ipc::Error::Disconnected)),
    }
    true
}

/// A result known to have failed.
///
/// # Safety
/// `out` null or writable.
unsafe fn refuse(this: *const Iface, out: *mut i32, status: i32) -> bool {
    if out.is_null() {
        return true;
    }
    let (pipe, _) = pipe_user(this);
    let handle = inventory().new_result();
    // SAFETY: forwarded caller contract.
    unsafe { out.write_unaligned(handle) };
    finish(pipe, handle, &Wanted::Changed, status, &[]);
    true
}

/// `count` values the game passed.
///
/// # Safety
/// `ptr` null or `count` values.
unsafe fn values<T: Copy>(ptr: *const T, count: u32) -> Option<Vec<T>> {
    if ptr.is_null() || count == 0 || count > MAX_ENTRIES {
        return None;
    }
    // SAFETY: forwarded caller contract.
    Some(
        (0..count as usize)
            .map(|i| unsafe { ptr.add(i).read_unaligned() })
            .collect(),
    )
}

/// Writes text; false when it was cut.
///
/// # Safety
/// `size` null or valid; `out` null or `*size` bytes.
unsafe fn give_text(text: &str, out: *mut c_char, size: *mut u32) -> bool {
    if size.is_null() {
        return false;
    }
    let need = u32::try_from(text.len() + 1).unwrap_or(u32::MAX);
    // SAFETY: forwarded caller contract.
    unsafe {
        let room = size.read_unaligned();
        size.write_unaligned(need);
        if out.is_null() {
            return true;
        }
        copy_c_string(text, out, room as usize);
        room >= need
    }
}

/// Fills an array; null asks its size.
///
/// # Safety
/// `size` null or valid; `out` null or `*size` values.
unsafe fn give_list<T: Copy>(list: &[T], out: *mut T, size: *mut u32) -> bool {
    if size.is_null() {
        return false;
    }
    let need = u32::try_from(list.len()).unwrap_or(u32::MAX);
    // SAFETY: forwarded caller contract.
    unsafe {
        let room = size.read_unaligned();
        size.write_unaligned(need);
        if out.is_null() {
            return true;
        }
        if room < need {
            return false;
        }
        for (i, value) in list.iter().enumerate() {
            out.add(i).write_unaligned(*value);
        }
    }
    true
}

extern "C" fn result_status(_this: *mut Iface, handle: i32) -> c_int {
    guard("GetResultStatus", result::INVALID_PARAM, || {
        let inv = inventory();
        let set = inv.results.get(&handle);
        set.map_or(result::INVALID_PARAM, |s| s.status)
    })
}

/// `SteamItemDetails_t`.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Details {
    id: u64,
    definition: i32,
    quantity: u16,
    flags: u16,
}

extern "C" fn result_items(
    _this: *mut Iface,
    handle: i32,
    out: *mut Details,
    size: *mut u32,
) -> bool {
    guard("GetResultItems", false, || {
        let inv = inventory();
        let set = inv.results.get(&handle).filter(|s| s.status == result::OK);
        let Some(set) = set else { return false };
        let details = |i: &Item| Details {
            id: i.id,
            definition: i.definition,
            quantity: i.quantity,
            flags: i.flags,
        };
        let list: Vec<Details> = set.items.iter().map(details).collect();
        // SAFETY: caller passes `*size` structs.
        unsafe { give_list(&list, out, size) }
    })
}

extern "C" fn result_item_property(
    _this: *mut Iface,
    handle: i32,
    index: u32,
    name: *const c_char,
    out: *mut c_char,
    size: *mut u32,
) -> bool {
    guard("GetResultItemProperty", false, || {
        // SAFETY: caller passes a C string.
        let name = unsafe { c_str(name) }.unwrap_or_default();
        let inv = inventory();
        let set = inv.results.get(&handle).filter(|s| s.status == result::OK);
        let Some(item) = set.and_then(|s| s.items.get(index as usize)) else {
            return false;
        };
        let value = if name.is_empty() {
            Some(names(&item.properties))
        } else {
            // Definitions fill the gaps.
            let shared = inv.definitions.get(&item.definition);
            let own = get(&item.properties, &name);
            own.or_else(|| get(shared?, &name)).map(str::to_string)
        };
        // SAFETY: caller passes `*size` bytes.
        value.is_some_and(|v| unsafe { give_text(&v, out, size) })
    })
}

extern "C" fn result_timestamp(_this: *mut Iface, handle: i32) -> u32 {
    guard("GetResultTimestamp", 0, || {
        inventory().results.get(&handle).map_or(0, |s| s.time)
    })
}

/// Results are always the user's own.
extern "C" fn check_steam_id(_this: *mut Iface, handle: i32, id: u64) -> bool {
    guard("CheckResultSteamID", false, || {
        let known = inventory().results.contains_key(&handle);
        known && id != 0 && id == licensing::steam_id()
    })
}

extern "C" fn destroy(_this: *mut Iface, handle: i32) {
    guard("DestroyResult", (), || {
        inventory().results.remove(&handle);
    })
}

extern "C" fn all_items(this: *mut Iface, out: *mut i32) -> bool {
    guard("GetAllItems", false, || {
        // SAFETY: caller passes a handle pointer.
        unsafe { start(this, out, vec![op::ALL], Wanted::All) }
    })
}

extern "C" fn items_by_id(this: *mut Iface, out: *mut i32, ids: *const u64, count: u32) -> bool {
    guard("GetItemsByID", false, || {
        // SAFETY: caller passes `count` IDs.
        unsafe {
            match values(ids, count) {
                Some(ids) => start(this, out, vec![op::ALL], Wanted::Only(ids)),
                None => refuse(this, out, result::INVALID_PARAM),
            }
        }
    })
}

/// Signed results need Valve's key.
extern "C" fn serialize(_this: *mut Iface, _handle: i32, _out: *mut u8, _size: *mut u32) -> bool {
    log::once(
        "inventory:serialize",
        "SerializeResult: signed inventories are not available",
    );
    false
}

extern "C" fn deserialize(
    _this: *mut Iface,
    out: *mut i32,
    _data: *const u8,
    _size: u32,
    _reserved: bool,
) -> bool {
    if !out.is_null() {
        // SAFETY: caller passes a handle pointer.
        unsafe { out.write_unaligned(INVALID) };
    }
    false
}

/// Only the game's developers may.
extern "C" fn generate(
    this: *mut Iface,
    out: *mut i32,
    _definitions: *const i32,
    _quantities: *const u32,
    _count: u32,
) -> bool {
    guard("GenerateItems", false, || {
        // SAFETY: caller passes a handle pointer.
        unsafe { refuse(this, out, result::ACCESS_DENIED) }
    })
}

extern "C" fn grant_promo(this: *mut Iface, out: *mut i32) -> bool {
    guard("GrantPromoItems", false, || {
        // SAFETY: caller passes a handle pointer.
        unsafe { start(this, out, vec![op::GRANT_PROMO], Wanted::Changed) }
    })
}

/// Count, then each value.
fn put_list<T>(body: &mut Vec<u8>, list: &[T], put: impl Fn(&mut Vec<u8>, &T)) {
    let count = u32::try_from(list.len()).unwrap_or(u32::MAX);
    body.extend_from_slice(&count.to_le_bytes());
    for value in list {
        put(body, value);
    }
}

extern "C" fn add_promos(
    this: *mut Iface,
    out: *mut i32,
    definitions: *const i32,
    count: u32,
) -> bool {
    guard("AddPromoItems", false, || {
        // SAFETY: caller passes `count` IDs.
        unsafe {
            let Some(ids) = values(definitions, count) else {
                return refuse(this, out, result::INVALID_PARAM);
            };
            let mut body = vec![op::ADD_PROMO];
            put_list(&mut body, &ids, |b, id| b.extend(id.to_le_bytes()));
            start(this, out, body, Wanted::Changed)
        }
    })
}

extern "C" fn add_promo(this: *mut Iface, out: *mut i32, definition: i32) -> bool {
    add_promos(this, out, &definition, 1)
}

extern "C" fn consume(this: *mut Iface, out: *mut i32, item: u64, quantity: u32) -> bool {
    guard("ConsumeItem", false, || {
        let mut body = vec![op::CONSUME];
        body.extend(item.to_le_bytes());
        body.extend(quantity.to_le_bytes());
        // SAFETY: caller passes a handle pointer.
        unsafe { start(this, out, body, Wanted::Changed) }
    })
}

/// Items with amounts, if both were given.
///
/// # Safety
/// Both null or `count` values.
unsafe fn amounts<T: Copy>(
    ids: *const T,
    amounts: *const u32,
    count: u32,
) -> Option<Vec<(T, u32)>> {
    // SAFETY: forwarded caller contract.
    let (ids, amounts) = unsafe { (values(ids, count)?, values(amounts, count)?) };
    Some(ids.into_iter().zip(amounts).collect())
}

extern "C" fn exchange(
    this: *mut Iface,
    out: *mut i32,
    make: *const i32,
    make_amounts: *const u32,
    make_count: u32,
    spend: *const u64,
    spend_amounts: *const u32,
    spend_count: u32,
) -> bool {
    guard("ExchangeItems", false, || {
        // SAFETY: caller passes arrays of these sizes.
        unsafe {
            let make = amounts(make, make_amounts, make_count);
            let spend = amounts(spend, spend_amounts, spend_count);
            // Steam makes exactly one item.
            let (Some([(output, 1)]), Some(spend)) = (make.as_deref(), spend) else {
                return refuse(this, out, result::INVALID_PARAM);
            };
            let mut body = vec![op::EXCHANGE];
            body.extend(output.to_le_bytes());
            put_list(&mut body, &spend, |b, (id, n)| {
                b.extend(id.to_le_bytes());
                b.extend(n.to_le_bytes());
            });
            start(this, out, body, Wanted::Changed)
        }
    })
}

extern "C" fn transfer(this: *mut Iface, out: *mut i32, from: u64, quantity: u32, to: u64) -> bool {
    guard("TransferItemQuantity", false, || {
        let mut body;
        if to == u64::MAX {
            // No target: a new stack.
            body = vec![op::SPLIT];
            body.extend(from.to_le_bytes());
        } else {
            body = vec![op::COMBINE];
            body.extend(from.to_le_bytes());
            body.extend(to.to_le_bytes());
        }
        body.extend(quantity.to_le_bytes());
        // SAFETY: caller passes a handle pointer.
        unsafe { start(this, out, body, Wanted::Changed) }
    })
}

extern "C" fn heartbeat(_this: *mut Iface) {}

extern "C" fn trigger_drop(this: *mut Iface, out: *mut i32, list: i32) -> bool {
    guard("TriggerItemDrop", false, || {
        let mut body = vec![op::DROP];
        body.extend(list.to_le_bytes());
        // SAFETY: caller passes a handle pointer.
        unsafe { start(this, out, body, Wanted::Changed) }
    })
}

/// Valve deprecated it; nothing is traded.
extern "C" fn trade(_this: *mut Iface, out: *mut i32) -> bool {
    if !out.is_null() {
        // SAFETY: caller passes a handle pointer.
        unsafe { out.write_unaligned(INVALID) };
    }
    false
}

/// Fetches definitions; blocks.
fn fetch_definitions(pipe: HSteamPipe, user: HSteamUser) -> bool {
    let reply = ipc::request(pipe, user, INVENTORY, &[op::DEFINITIONS]);
    let (status, body) = split(&reply);
    let mut f = Fields::new(body);
    let list = (status == result::OK)
        .then(|| definitions(&mut f))
        .flatten();
    let mut inv = inventory();
    inv.loading = false;
    let Some(list) = list else {
        log::line(&format!("item definitions: failed ({status})"));
        return false;
    };
    inv.definitions = list;
    inv.loaded = true;
    true
}

fn spawn(work: impl FnOnce() + Send + 'static) -> bool {
    std::thread::Builder::new()
        .name("inventory".into())
        .spawn(move || guard("inventory worker", (), work))
        .is_ok()
}

/// Loads once at a time; posts 4702.
fn load(this: *const Iface) -> bool {
    let (pipe, user) = pipe_user(this);
    if std::mem::replace(&mut inventory().loading, true) {
        return true;
    }
    let started = spawn(move || {
        if fetch_definitions(pipe, user) {
            state().post_callback(pipe, cb::DEFINITIONS, &[0]);
        }
    });
    if !started {
        inventory().loading = false;
    }
    started
}

extern "C" fn load_definitions(this: *mut Iface) -> bool {
    guard("LoadItemDefinitions", false, || load(this))
}

extern "C" fn definition_ids(this: *mut Iface, out: *mut i32, size: *mut u32) -> bool {
    guard("GetItemDefinitionIDs", false, || {
        let inv = inventory();
        if !inv.loaded {
            drop(inv);
            load(this);
            return false;
        }
        let ids: Vec<i32> = inv.definitions.keys().copied().collect();
        // SAFETY: caller passes `*size` IDs.
        !ids.is_empty() && unsafe { give_list(&ids, out, size) }
    })
}

/// The game's language; read outside locks.
fn language(this: *const Iface) -> String {
    let (pipe, user) = pipe_user(this);
    let info = licensing::app_info(pipe, user, licensing::app_id());
    info.map_or_else(|| "english".into(), |i| i.language.clone())
}

extern "C" fn definition_property(
    this: *mut Iface,
    definition: i32,
    name: *const c_char,
    out: *mut c_char,
    size: *mut u32,
) -> bool {
    guard("GetItemDefinitionProperty", false, || {
        // SAFETY: caller passes a C string.
        let name = unsafe { c_str(name) }.unwrap_or_default();
        let language = language(this);
        let inv = inventory();
        let Some(properties) = inv.definitions.get(&definition) else {
            return false;
        };
        let value = if name.is_empty() {
            Some(names(properties))
        } else {
            localized(properties, &name, &language).map(str::to_string)
        };
        // SAFETY: caller passes `*size` bytes.
        value.is_some_and(|v| unsafe { give_text(&v, out, size) })
    })
}

/// `SteamInventoryEligiblePromoItemDefIDs_t` bytes.
fn eligible_bytes(status: i32, id: u64, count: usize) -> Vec<u8> {
    Packed::new()
        .i32(status)
        .steam_id(id)
        .i32(i32::try_from(count).unwrap_or(0))
        .bool(false)
        .finish()
}

extern "C" fn request_eligible(this: *mut Iface, id: u64) -> SteamApiCall {
    guard(
        "RequestEligiblePromoItemDefinitionsIDs",
        API_CALL_INVALID,
        || {
            let (pipe, user) = pipe_user(this);
            let own = id == licensing::steam_id();
            let body = [op::ELIGIBLE_PROMO];
            let callback = cb::ELIGIBLE_PROMO;
            ipc::api_call(pipe, user, INVENTORY, &body, callback, move |reply| {
                let (status, rest) = split(reply);
                if !own {
                    // Others' offers stay theirs.
                    return eligible_bytes(result::ACCESS_DENIED, id, 0);
                }
                let mut f = Fields::new(rest);
                let count = f.u32().unwrap_or(0);
                let ids: Vec<i32> = (0..count)
                    .map_while(|_| f.u32().map(u32::cast_signed))
                    .collect();
                let bytes = eligible_bytes(status, id, ids.len());
                inventory().promo = ids;
                bytes
            })
        },
    )
}

extern "C" fn eligible(_this: *mut Iface, id: u64, out: *mut i32, size: *mut u32) -> bool {
    guard("GetEligiblePromoItemDefinitionIDs", false, || {
        let own = id == licensing::steam_id();
        // SAFETY: caller passes `*size` IDs.
        own && unsafe { give_list(&inventory().promo, out, size) }
    })
}

/// `SteamInventoryStartPurchaseResult_t` bytes.
fn purchase_bytes(status: i32, order: u64, transaction: u64) -> Vec<u8> {
    Packed::new()
        .i32(status)
        .u64(order)
        .u64(transaction)
        .finish()
}

/// Waits for the approval, then delivers.
fn await_approval(pipe: HSteamPipe, user: HSteamUser, order: u64) {
    let mut body = vec![op::FINALIZE];
    body.extend(order.to_le_bytes());
    for _ in 0..APPROVAL_POLLS {
        std::thread::sleep(APPROVAL_POLL);
        if ipc::current().is_none() {
            return;
        }
        let reply = ipc::request(pipe, user, INVENTORY, &body);
        let (status, rest) = split(&reply);
        if status == result::OK {
            log::line(&format!("purchase {order}: items arrived"));
            let handle = inventory().new_result();
            finish(pipe, handle, &Wanted::Changed, status, rest);
            return;
        }
    }
    log::line(&format!("purchase {order}: not approved in time"));
}

extern "C" fn start_purchase(
    this: *mut Iface,
    definitions: *const i32,
    quantities: *const u32,
    count: u32,
) -> SteamApiCall {
    guard("StartPurchase", API_CALL_INVALID, || {
        // SAFETY: caller passes arrays of `count`.
        let Some(lines) = (unsafe { amounts(definitions, quantities, count) }) else {
            return API_CALL_INVALID;
        };
        let (pipe, user) = pipe_user(this);
        let mut body = vec![op::PURCHASE];
        put_blob(&mut body, language(this).as_bytes());
        put_list(&mut body, &lines, |b, (id, n)| {
            b.extend(id.to_le_bytes());
            b.extend(n.to_le_bytes());
        });
        ipc::api_call(pipe, user, INVENTORY, &body, cb::PURCHASE, move |reply| {
            let (status, rest) = split(reply);
            let mut f = Fields::new(rest);
            let (order, transaction) = (f.u64().unwrap_or(0), f.u64().unwrap_or(0));
            if status == result::OK && order != 0 {
                spawn(move || await_approval(pipe, user, order));
            }
            purchase_bytes(status, order, transaction)
        })
    })
}

/// `SteamInventoryRequestPricesResult_t` bytes.
fn prices_bytes(status: i32, currency: &str) -> Vec<u8> {
    let code = &currency.as_bytes()[..currency.len().min(3)];
    Packed::new().i32(status).bytes(code, 4).finish()
}

extern "C" fn request_prices(this: *mut Iface) -> SteamApiCall {
    guard("RequestPrices", API_CALL_INVALID, || {
        let (pipe, user) = pipe_user(this);
        let call = state().start_call(pipe);
        if call == API_CALL_INVALID {
            return call;
        }
        let work = move || {
            let loaded = inventory().loaded;
            if !loaded {
                // Prices are part of definitions.
                fetch_definitions(pipe, user);
            }
            let reply = ipc::request(pipe, user, INVENTORY, &[op::CURRENCY]);
            let (status, rest) = split(&reply);
            let code = text(&mut Fields::new(rest)).filter(|_| status == result::OK);
            let data = prices_bytes(status, code.as_deref().unwrap_or_default());
            if code.is_some() {
                inventory().currency = code;
            }
            state().finish_call(call, cb::PRICES, &data, reply.is_err());
        };
        if !spawn(work) {
            let data = prices_bytes(2, "");
            state().finish_call(call, cb::PRICES, &data, true);
        }
        call
    })
}

extern "C" fn price_count(_this: *mut Iface) -> u32 {
    guard("GetNumItemsWithPrices", 0, || {
        u32::try_from(inventory().prices().len()).unwrap_or(u32::MAX)
    })
}

/// # Safety
/// Arrays null or `count` long.
unsafe fn give_prices(ids: *mut i32, prices: *mut u64, base: *mut u64, count: u32) -> bool {
    let list = inventory().prices();
    if ids.is_null() || prices.is_null() || list.is_empty() {
        return false;
    }
    for (i, (id, price)) in list.iter().take(count as usize).enumerate() {
        // SAFETY: forwarded caller contract.
        unsafe {
            ids.add(i).write_unaligned(*id);
            prices.add(i).write_unaligned(*price);
            if !base.is_null() {
                base.add(i).write_unaligned(*price);
            }
        }
    }
    count as usize >= list.len()
}

extern "C" fn items_with_prices(
    _this: *mut Iface,
    ids: *mut i32,
    prices: *mut u64,
    base: *mut u64,
    count: u32,
) -> bool {
    guard("GetItemsWithPrices", false, || {
        // SAFETY: caller passes arrays of `count`.
        unsafe { give_prices(ids, prices, base, count) }
    })
}

/// 002 knows no base prices.
extern "C" fn items_with_prices_v002(
    _this: *mut Iface,
    ids: *mut i32,
    prices: *mut u64,
    count: u32,
) -> bool {
    guard("GetItemsWithPrices", false, || {
        // SAFETY: caller passes arrays of `count`.
        unsafe { give_prices(ids, prices, std::ptr::null_mut(), count) }
    })
}

extern "C" fn item_price(
    _this: *mut Iface,
    definition: i32,
    price: *mut u64,
    base: *mut u64,
) -> bool {
    guard("GetItemPrice", false, || {
        let Some(value) = inventory().price(definition) else {
            return false;
        };
        for out in [price, base] {
            if !out.is_null() {
                // SAFETY: caller passes valid pointers.
                unsafe { out.write_unaligned(value) };
            }
        }
        true
    })
}

extern "C" fn item_price_v002(this: *mut Iface, definition: i32, price: *mut u64) -> bool {
    item_price(this, definition, price, std::ptr::null_mut())
}

extern "C" fn start_update(_this: *mut Iface) -> u64 {
    guard("StartUpdateProperties", u64::MAX, || {
        let mut inv = inventory();
        inv.next_update += 1;
        let handle = inv.next_update;
        inv.updates.insert(handle, Default::default());
        handle
    })
}

/// Adds one change to an update.
///
/// # Safety
/// `name` null or a C string.
unsafe fn change(handle: u64, item: u64, name: *const c_char, kind: u8, value: &[u8]) -> bool {
    // SAFETY: forwarded caller contract.
    let Some(name) = unsafe { iface::c_str(name) }.filter(|n| !n.is_empty()) else {
        return false;
    };
    let mut inv = inventory();
    let Some((count, body)) = inv.updates.get_mut(&handle) else {
        return false;
    };
    if *count == MAX_ENTRIES {
        return false;
    }
    *count += 1;
    body.extend(item.to_le_bytes());
    put_blob(body, name.as_bytes());
    body.push(kind);
    body.extend_from_slice(value);
    true
}

extern "C" fn remove_property(
    _this: *mut Iface,
    handle: u64,
    item: u64,
    name: *const c_char,
) -> bool {
    guard("RemoveProperty", false, || {
        // SAFETY: caller passes a C string.
        unsafe { change(handle, item, name, 0, &[]) }
    })
}

extern "C" fn set_string(
    _this: *mut Iface,
    handle: u64,
    item: u64,
    name: *const c_char,
    value: *const c_char,
) -> bool {
    guard("SetProperty", false, || {
        // SAFETY: caller passes C strings.
        unsafe {
            let Some(text) = c_str(value) else {
                return false;
            };
            let mut blob = Vec::new();
            put_blob(&mut blob, text.as_bytes());
            change(handle, item, name, 1, &blob)
        }
    })
}

extern "C" fn set_bool(
    _this: *mut Iface,
    handle: u64,
    item: u64,
    name: *const c_char,
    value: bool,
) -> bool {
    guard("SetProperty", false, || {
        // SAFETY: caller passes a C string.
        unsafe { change(handle, item, name, 2, &[u8::from(value)]) }
    })
}

extern "C" fn set_int(
    _this: *mut Iface,
    handle: u64,
    item: u64,
    name: *const c_char,
    value: i64,
) -> bool {
    guard("SetProperty", false, || {
        // SAFETY: caller passes a C string.
        unsafe { change(handle, item, name, 3, &value.to_le_bytes()) }
    })
}

extern "C" fn set_float(
    _this: *mut Iface,
    handle: u64,
    item: u64,
    name: *const c_char,
    value: f32,
) -> bool {
    guard("SetProperty", false, || {
        // SAFETY: caller passes a C string.
        unsafe { change(handle, item, name, 4, &value.to_bits().to_le_bytes()) }
    })
}

extern "C" fn submit_update(this: *mut Iface, handle: u64, out: *mut i32) -> bool {
    guard("SubmitUpdateProperties", false, || {
        let taken = inventory().updates.remove(&handle);
        let Some((count, changes)) = taken.filter(|(count, _)| *count > 0) else {
            return false;
        };
        let mut body = vec![op::MODIFY];
        body.extend(count.to_le_bytes());
        body.extend(changes);
        // SAFETY: caller passes a handle pointer.
        unsafe { start(this, out, body, Wanted::Changed) }
    })
}

extern "C" fn inspect(this: *mut Iface, out: *mut i32, token: *const c_char) -> bool {
    guard("InspectItem", false, || {
        // SAFETY: caller passes valid pointers.
        unsafe {
            let Some(token) = c_str(token).filter(|t| !t.is_empty()) else {
                return false;
            };
            let mut body = vec![op::INSPECT];
            put_blob(&mut body, token.as_bytes());
            start(this, out, body, Wanted::Changed)
        }
    })
}

/// Implemented inventory slot by name.
pub fn method(version: &str, name: &str) -> Option<Slot> {
    let v002 = version.ends_with("V002");
    let slot = match name {
        "GetResultStatus" => result_status as Slot,
        "GetResultItems" => result_items as Slot,
        "GetResultItemProperty" => result_item_property as Slot,
        "GetResultTimestamp" => result_timestamp as Slot,
        "CheckResultSteamID" => check_steam_id as Slot,
        "DestroyResult" => destroy as Slot,
        "GetAllItems" => all_items as Slot,
        "GetItemsByID" => items_by_id as Slot,
        "SerializeResult" => serialize as Slot,
        "DeserializeResult" => deserialize as Slot,
        "GenerateItems" => generate as Slot,
        "GrantPromoItems" => grant_promo as Slot,
        "AddPromoItem" => add_promo as Slot,
        "AddPromoItems" => add_promos as Slot,
        "ConsumeItem" => consume as Slot,
        "ExchangeItems" => exchange as Slot,
        "TransferItemQuantity" => transfer as Slot,
        "SendItemDropHeartbeat" => heartbeat as Slot,
        "TriggerItemDrop" => trigger_drop as Slot,
        "TradeItems" => trade as Slot,
        "LoadItemDefinitions" => load_definitions as Slot,
        "GetItemDefinitionIDs" => definition_ids as Slot,
        "GetItemDefinitionProperty" => definition_property as Slot,
        "RequestEligiblePromoItemDefinitionsIDs" => request_eligible as Slot,
        "GetEligiblePromoItemDefinitionIDs" => eligible as Slot,
        "StartPurchase" => start_purchase as Slot,
        "RequestPrices" => request_prices as Slot,
        "GetNumItemsWithPrices" => price_count as Slot,
        "GetItemsWithPrices" if v002 => items_with_prices_v002 as Slot,
        "GetItemsWithPrices" => items_with_prices as Slot,
        "GetItemPrice" if v002 => item_price_v002 as Slot,
        "GetItemPrice" => item_price as Slot,
        "StartUpdateProperties" => start_update as Slot,
        "RemoveProperty" => remove_property as Slot,
        "SetPropertyString" => set_string as Slot,
        "SetPropertyBool" => set_bool as Slot,
        "SetPropertyInt64" => set_int as Slot,
        "SetPropertyFloat" => set_float as Slot,
        "SubmitUpdateProperties" => submit_update as Slot,
        "InspectItem" => inspect as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
#[path = "inventory_tests.rs"]
mod tests;
