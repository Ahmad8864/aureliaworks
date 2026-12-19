//! `ISteamMatchmakingServers`: the server browser.
//!
//! Workers query; pollers call the game.

use std::collections::{HashMap, VecDeque};
use std::ffi::{CString, c_char, c_int, c_void};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::{LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{HSteamPipe, HSteamUser, Slot};

use crate::a2s::{self, Info, Player};
use crate::game_calls::ok_body;
use crate::guard::guard;
use crate::iface::{Iface, pipe_user};
use crate::ipc::{self, Fields, put_blob};
use crate::{favorites, friends, licensing, log};

/// IPC commands 215 and 216.
mod cmd {
    pub const SERVER_LIST: u8 = 215;
    pub const FRIEND_SERVERS: u8 = 216;
}

/// `EMatchMakingServerResponse`.
mod response {
    pub const RESPONDED: c_int = 0;
    pub const FAILED: c_int = 1;
    pub const NONE_LISTED: c_int = 2;
    use std::ffi::c_int;
}

const FAVORITE: u32 = 1;
const HISTORY: u32 = 2;
/// Friends per daemon request.
const MAX_FRIENDS: usize = 100;
/// More filters are a mistake.
const MAX_FILTERS: u32 = 256;
/// Game callbacks per poll.
const PER_POLL: usize = 256;

/// `gameserveritem_t`, layout probe-checked.
#[repr(C)]
#[derive(Clone)]
pub struct Item {
    conn_port: u16,
    query_port: u16,
    ip: u32,
    ping: i32,
    responded: bool,
    do_not_refresh: bool,
    dir: [u8; 32],
    map: [u8; 32],
    description: [u8; 64],
    app: u32,
    players: i32,
    max_players: i32,
    bots: i32,
    password: bool,
    secure: bool,
    last_played: u32,
    version: i32,
    name: [u8; 64],
    tags: [u8; 128],
    steam_id: [u8; 8],
    friends: i32,
    total_friends: i32,
}

const _: () = {
    assert!(size_of::<Item>() == 380);
    assert!(std::mem::offset_of!(Item, dir) == 14);
    assert!(std::mem::offset_of!(Item, app) == 144);
    assert!(std::mem::offset_of!(Item, last_played) == 164);
    assert!(std::mem::offset_of!(Item, name) == 172);
    assert!(std::mem::offset_of!(Item, steam_id) == 364);
};

/// NUL-ended, cut between characters.
fn fit<const N: usize>(text: &[u8]) -> [u8; N] {
    let mut end = text.len().min(N - 1);
    if end < text.len() {
        while end > 0 && text[end] & 0xC0 == 0x80 {
            end -= 1;
        }
    }
    let mut out = [0; N];
    out[..end].copy_from_slice(&text[..end]);
    out
}

impl Item {
    fn at(ip: u32, query_port: u16, conn_port: u16) -> Self {
        Self {
            conn_port: if conn_port == 0 {
                query_port
            } else {
                conn_port
            },
            query_port,
            ip,
            ping: 0,
            responded: false,
            do_not_refresh: false,
            dir: [0; 32],
            map: [0; 32],
            description: [0; 64],
            app: 0,
            players: 0,
            max_players: 0,
            bots: 0,
            password: false,
            secure: false,
            last_played: 0,
            version: 0,
            name: [0; 64],
            tags: [0; 128],
            steam_id: [0; 8],
            friends: 0,
            total_friends: 0,
        }
    }

    fn address(&self) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::from(self.ip), self.query_port)
    }

    /// Takes over what the server said.
    fn update(&mut self, info: &Info) {
        self.ping = i32::try_from(info.ping).unwrap_or(i32::MAX);
        self.responded = true;
        self.name = fit(&info.name);
        self.map = fit(&info.map);
        self.dir = fit(&info.dir);
        self.description = fit(&info.game);
        self.tags = fit(&info.tags);
        self.app = info.app;
        self.players = i32::from(info.players);
        self.max_players = i32::from(info.max_players);
        self.bots = i32::from(info.bots);
        self.password = info.password;
        self.secure = info.secure;
        if info.version != 0 {
            self.version = i32::try_from(info.version).unwrap_or(0);
        }
        if let Some(port) = info.game_port {
            self.conn_port = port;
        }
        if let Some(id) = info.steam_id {
            self.steam_id = id.to_le_bytes();
        }
    }
}

/// Servers from a daemon answer.
fn parse_servers(body: &[u8]) -> Option<Vec<Item>> {
    let mut f = Fields::new(body);
    let count = f.u32()?;
    let mut out = Vec::new();
    for _ in 0..count {
        let ip = f.u32()?;
        let query_port = u16::try_from(f.u32()?).ok()?;
        let game_port = u16::try_from(f.u32()?).ok()?;
        let mut item = Item::at(ip, query_port, game_port);
        item.app = f.u32()?;
        let mut number = || f.u32().map(|v| i32::try_from(v).unwrap_or(i32::MAX));
        item.players = number()?;
        item.max_players = number()?;
        item.bots = number()?;
        item.version = number()?;
        item.steam_id = f.u64()?.to_le_bytes();
        let flags = f.u8()?;
        item.password = flags & 1 != 0;
        item.secure = flags & 2 != 0;
        item.dir = fit(f.blob()?);
        item.map = fit(f.blob()?);
        item.name = fit(f.blob()?);
        item.description = fit(f.blob()?);
        item.tags = fit(f.blob()?);
        out.push(item);
    }
    Some(out)
}

/// Which list a game wants.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    Directory(String),
    Lan,
    Friends,
    /// Favorites or history flag.
    Kept(u32),
}

struct Request {
    pipe: HSteamPipe,
    response: usize,
    /// Boxed: games keep pointers.
    #[allow(clippy::vec_box)]
    items: Vec<Box<Item>>,
    /// Older runs are ignored.
    run: u64,
    refreshing: bool,
}

struct Query {
    pipe: HSteamPipe,
    response: usize,
}

/// Done by a worker for a list.
enum Step {
    /// Fills the list.
    Listed(Vec<Item>),
    /// LAN server with its answer.
    Found(Box<Item>),
    Answer(usize, Option<Box<Info>>),
    Complete(c_int),
}

/// Done by a worker for one server.
enum Detail {
    Ping(Option<Box<Item>>),
    Players(Option<Vec<Player>>),
    Rules(Option<Vec<(Vec<u8>, Vec<u8>)>>),
    Friends,
}

enum Event {
    List {
        request: usize,
        run: u64,
        step: Step,
    },
    Query {
        query: c_int,
        detail: Detail,
    },
}

#[derive(Default)]
struct Browser {
    next_request: usize,
    next_query: c_int,
    next_run: u64,
    requests: HashMap<usize, Request>,
    queries: HashMap<c_int, Query>,
    events: HashMap<HSteamPipe, VecDeque<Event>>,
}

static BROWSER: LazyLock<Mutex<Browser>> = LazyLock::new(Mutex::default);

/// Never held while calling the game.
fn browser() -> MutexGuard<'static, Browser> {
    BROWSER.lock().unwrap_or_else(|e| e.into_inner())
}

impl Browser {
    fn live(&mut self, request: usize, run: u64) -> Option<&mut Request> {
        self.requests.get_mut(&request).filter(|r| r.run == run)
    }
}

/// Queues a step; false when stale.
fn step(request: usize, run: u64, step: Step) -> bool {
    let mut b = browser();
    let Some(pipe) = b.live(request, run).map(|r| r.pipe) else {
        return false;
    };
    let event = Event::List { request, run, step };
    b.events.entry(pipe).or_default().push_back(event);
    true
}

fn detail(query: c_int, detail: Detail) {
    let mut b = browser();
    let Some(pipe) = b.queries.get(&query).map(|q| q.pipe) else {
        return;
    };
    let event = Event::Query { query, detail };
    b.events.entry(pipe).or_default().push_back(event);
}

/// Slot of the game's C++ object.
///
/// # Safety
/// `object` a live object with `index` slots.
unsafe fn slot(object: usize, index: usize) -> *const c_void {
    let object = object as *const *const *const c_void;
    // SAFETY: forwarded caller contract.
    unsafe { *(*object).add(index) }
}

/// Calls a response method.
///
/// Games cancel before destroying the object.
macro_rules! tell {
    ($object:expr, $index:expr $(, $arg:expr => $ty:ty)*) => {
        if $object != 0 {
            // SAFETY: live per Steam's contract.
            unsafe {
                let f: extern "C" fn(usize $(, $ty)*) =
                    std::mem::transmute(slot($object, $index));
                f($object $(, $arg)*);
            }
        }
    };
}

fn c_string(text: &[u8]) -> CString {
    let end = text.iter().position(|b| *b == 0).unwrap_or(text.len());
    CString::new(&text[..end]).unwrap_or_default()
}

/// Applies a step, then tells the game.
fn run_step(request: usize, run: u64, step: Step) {
    let mut b = browser();
    let Some(r) = b.live(request, run) else {
        return;
    };
    let response = r.response;
    let handle = request as *mut c_void;
    let (method, arg) = match step {
        Step::Listed(items) => {
            r.items = items.into_iter().map(Box::new).collect();
            return;
        }
        Step::Found(item) => {
            r.items.push(item);
            (0, r.items.len() - 1)
        }
        Step::Answer(index, info) => {
            let Some(item) = r.items.get_mut(index) else {
                return;
            };
            match info {
                Some(info) => {
                    item.update(&info);
                    (0, index)
                }
                None => {
                    item.responded = false;
                    (1, index)
                }
            }
        }
        Step::Complete(code) => {
            r.refreshing = false;
            drop(b);
            tell!(response, 2, handle => *mut c_void, code => c_int);
            return;
        }
    };
    drop(b);
    let index = c_int::try_from(arg).unwrap_or(c_int::MAX);
    tell!(response, method, handle => *mut c_void, index => c_int);
}

/// Object, while the query is wanted.
fn wanted(query: c_int) -> Option<usize> {
    browser().queries.get(&query).map(|q| q.response)
}

fn run_detail(query: c_int, detail: Detail) {
    let Some(response) = wanted(query) else {
        return;
    };
    let done = || browser().queries.remove(&query);
    match detail {
        Detail::Ping(Some(mut item)) => {
            done();
            tell!(response, 0, &mut *item => *mut Item);
        }
        Detail::Ping(None) => {
            done();
            tell!(response, 1);
        }
        Detail::Players(Some(players)) => {
            for p in players {
                // Games may cancel midway.
                if wanted(query).is_none() {
                    return;
                }
                let name = c_string(&p.name);
                tell!(response, 0, name.as_ptr() => *const c_char, p.score => c_int, p.seconds => f32);
            }
            if done().is_some() {
                tell!(response, 2);
            }
        }
        Detail::Rules(Some(rules)) => {
            for (key, value) in rules {
                if wanted(query).is_none() {
                    return;
                }
                let (key, value) = (c_string(&key), c_string(&value));
                tell!(response, 0, key.as_ptr() => *const c_char, value.as_ptr() => *const c_char);
            }
            if done().is_some() {
                tell!(response, 2);
            }
        }
        Detail::Players(None) | Detail::Rules(None) | Detail::Friends => {
            done();
            tell!(response, 1);
        }
    }
}

/// Calls the game's response objects.
///
/// Runs where the game polls callbacks.
pub fn pump(pipe: HSteamPipe) {
    for _ in 0..PER_POLL {
        let Some(event) = browser()
            .events
            .get_mut(&pipe)
            .and_then(VecDeque::pop_front)
        else {
            return;
        };
        match event {
            Event::List { request, run, step } => run_step(request, run, step),
            Event::Query { query, detail } => run_detail(query, detail),
        }
    }
}

/// Directory filter names Steam's servers use.
///
/// Expanded pairs: "nor 1" plus filter.
fn directory_pairs(key: &str, value: &str) -> Vec<(String, String)> {
    let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
    let not = |k: &str| vec![pair("nor", "1"), pair(k, value)];
    match key {
        "gametagsand" => vec![pair("gametype", value)],
        "gametagsnor" => not("gametype"),
        "gamedataand" => vec![pair("gamedata", value)],
        "gamedatanor" => not("gamedata"),
        "notfull" => vec![pair("full", "1")],
        "hasplayers" => vec![pair("empty", "1")],
        "noplayers" | "dedicated" | "secure" | "linux" => vec![pair(key, "1")],
        _ => vec![pair(key, value)],
    }
}

/// `\key\value` text for the directory.
fn filter_text(app: u32, filters: &[(String, String)]) -> String {
    let expanded: Vec<_> = filters.iter().map(|(k, v)| directory_pairs(k, v)).collect();
    let mut out = format!("\\appid\\{app}");
    for (i, pairs) in expanded.iter().enumerate() {
        for (key, value) in pairs {
            let value = match key.as_str() {
                // Operands count pairs; some grew.
                "and" | "or" | "nand" | "nor" if pairs.len() == 1 => {
                    let covered = value.parse::<usize>().unwrap_or(0);
                    let after = expanded.iter().skip(i + 1).take(covered);
                    after.map(Vec::len).sum::<usize>().to_string()
                }
                _ => value.replace('\\', ""),
            };
            out.push_str(&format!("\\{key}\\{value}"));
        }
    }
    out
}

/// Key and value of each filter.
///
/// # Safety
/// `*filters` points at `count` pairs.
unsafe fn read_filters(filters: *const *const [[u8; 256]; 2], count: u32) -> Vec<(String, String)> {
    if filters.is_null() || count == 0 || count > MAX_FILTERS {
        return Vec::new();
    }
    // SAFETY: forwarded caller contract.
    let pairs = unsafe { *filters };
    if pairs.is_null() {
        return Vec::new();
    }
    // SAFETY: one array of `count` pairs.
    let pairs = unsafe { std::slice::from_raw_parts(pairs, count as usize) };
    let text = |b: &[u8; 256]| c_string(b).to_string_lossy().into_owned();
    pairs
        .iter()
        .map(|[key, value]| (text(key).replace('\\', ""), text(value)))
        .filter(|(key, _)| !key.is_empty())
        .collect()
}

/// Servers to ping, none when offline.
fn listed(pipe: HSteamPipe, user: HSteamUser, app: u32, source: &Source) -> Option<Vec<Item>> {
    let ask = |command: u8, body: &[u8]| {
        let reply = ipc::request(pipe, user, command, body);
        ok_body(&reply).and_then(parse_servers)
    };
    match source {
        Source::Directory(filter) => {
            let mut body = app.to_le_bytes().to_vec();
            put_blob(&mut body, filter.as_bytes());
            ask(cmd::SERVER_LIST, &body)
        }
        Source::Friends => {
            let playing: Vec<u64> = friends::friends(pipe, user)?
                .entries
                .iter()
                .filter(|f| f.game_app_id == app)
                .map(|f| f.steam_id)
                .take(MAX_FRIENDS)
                .collect();
            if playing.is_empty() {
                return Some(Vec::new());
            }
            let mut body = u32::try_from(playing.len()).ok()?.to_le_bytes().to_vec();
            for id in playing {
                body.extend_from_slice(&id.to_le_bytes());
            }
            let mut servers = ask(cmd::FRIEND_SERVERS, &body)?;
            servers.retain(|s| s.app == app);
            Some(servers)
        }
        Source::Kept(flag) => {
            ipc::current()?;
            let kept = favorites::list(pipe, user);
            let kept = kept.iter().filter(|s| s.app == app && s.flags & flag != 0);
            Some(
                kept.map(|s| {
                    let mut item = Item::at(s.ip, s.query_port, s.conn_port);
                    item.app = s.app;
                    item.last_played = s.last_played;
                    item
                })
                .collect(),
            )
        }
        Source::Lan => Some(Vec::new()),
    }
}

/// Pings everything; false when cancelled.
fn ping_all(request: usize, run: u64, targets: &[SocketAddrV4], first: usize) -> bool {
    let mut live = true;
    a2s::ping(targets, |index, info| {
        live = step(
            request,
            run,
            Step::Answer(first + index, info.map(Box::new)),
        );
        live
    });
    live
}

/// Worker: fetches a list, pings it.
fn gather(
    request: usize,
    run: u64,
    (pipe, user): (HSteamPipe, HSteamUser),
    app: u32,
    source: &Source,
) {
    if *source == Source::Lan {
        let mut any = false;
        a2s::lan(|from, info| {
            if app != 0 && info.app != app {
                return true;
            }
            let mut item = Item::at(u32::from(*from.ip()), from.port(), 0);
            item.update(&info);
            any = true;
            step(request, run, Step::Found(Box::new(item)))
        });
        let code = if any {
            response::RESPONDED
        } else {
            response::NONE_LISTED
        };
        step(request, run, Step::Complete(code));
        return;
    }
    let Some(items) = listed(pipe, user, app, source) else {
        log::line("server list: no answer from Steam");
        step(request, run, Step::Complete(response::FAILED));
        return;
    };
    let targets: Vec<SocketAddrV4> = items.iter().map(Item::address).collect();
    log::line(&format!("server list: {} servers", targets.len()));
    if targets.is_empty() {
        step(request, run, Step::Complete(response::NONE_LISTED));
    } else if step(request, run, Step::Listed(items)) && ping_all(request, run, &targets, 0) {
        step(request, run, Step::Complete(response::RESPONDED));
    }
}

fn spawn(work: impl FnOnce() + Send + 'static) -> bool {
    std::thread::Builder::new()
        .name("server-query".into())
        .spawn(move || guard("server query", (), work))
        .is_ok()
}

fn start(this: *const Iface, app: u32, source: Source, response: *mut c_void) -> *mut c_void {
    let (pipe, user) = pipe_user(this);
    let app = if app == 0 { licensing::app_id() } else { app };
    let (request, run) = {
        let mut b = browser();
        b.next_request += 1;
        b.next_run += 1;
        let (request, run) = (b.next_request, b.next_run);
        let entry = Request {
            pipe,
            response: response as usize,
            items: Vec::new(),
            run,
            refreshing: true,
        };
        b.requests.insert(request, entry);
        (request, run)
    };
    if !spawn(move || gather(request, run, (pipe, user), app, &source)) {
        step(request, run, Step::Complete(response::FAILED));
    }
    request as *mut c_void
}

type Filters = *const *const [[u8; 256]; 2];

extern "C" fn internet(
    this: *mut Iface,
    app: u32,
    filters: Filters,
    count: u32,
    response: *mut c_void,
) -> *mut c_void {
    guard("RequestInternetServerList", std::ptr::null_mut(), || {
        // SAFETY: caller passes `count` pairs.
        let filter = filter_text(app, &unsafe { read_filters(filters, count) });
        start(this, app, Source::Directory(filter), response)
    })
}

/// Servers relaying a match.
extern "C" fn spectator(
    this: *mut Iface,
    app: u32,
    filters: Filters,
    count: u32,
    response: *mut c_void,
) -> *mut c_void {
    guard("RequestSpectatorServerList", std::ptr::null_mut(), || {
        // SAFETY: caller passes `count` pairs.
        let mut filters = unsafe { read_filters(filters, count) };
        filters.push(("proxy".into(), "1".into()));
        let filter = filter_text(app, &filters);
        start(this, app, Source::Directory(filter), response)
    })
}

extern "C" fn lan(this: *mut Iface, app: u32, response: *mut c_void) -> *mut c_void {
    guard("RequestLANServerList", std::ptr::null_mut(), || {
        start(this, app, Source::Lan, response)
    })
}

extern "C" fn friends_list(
    this: *mut Iface,
    app: u32,
    _filters: Filters,
    _count: u32,
    response: *mut c_void,
) -> *mut c_void {
    guard("RequestFriendsServerList", std::ptr::null_mut(), || {
        start(this, app, Source::Friends, response)
    })
}

extern "C" fn favorites_list(
    this: *mut Iface,
    app: u32,
    _filters: Filters,
    _count: u32,
    response: *mut c_void,
) -> *mut c_void {
    guard("RequestFavoritesServerList", std::ptr::null_mut(), || {
        start(this, app, Source::Kept(FAVORITE), response)
    })
}

extern "C" fn history_list(
    this: *mut Iface,
    app: u32,
    _filters: Filters,
    _count: u32,
    response: *mut c_void,
) -> *mut c_void {
    guard("RequestHistoryServerList", std::ptr::null_mut(), || {
        start(this, app, Source::Kept(HISTORY), response)
    })
}

extern "C" fn release(_this: *mut Iface, request: *mut c_void) {
    guard("ReleaseRequest", (), || {
        browser().requests.remove(&(request as usize));
    })
}

extern "C" fn details(_this: *mut Iface, request: *mut c_void, index: c_int) -> *mut Item {
    guard("GetServerDetails", std::ptr::null_mut(), || {
        let mut b = browser();
        let found = b.requests.get_mut(&(request as usize));
        let item = found.and_then(|r| r.items.get_mut(usize::try_from(index).ok()?));
        item.map_or(std::ptr::null_mut(), |i| &raw mut **i)
    })
}

extern "C" fn cancel(_this: *mut Iface, request: *mut c_void) {
    guard("CancelQuery", (), || {
        let mut b = browser();
        b.next_run += 1;
        let run = b.next_run;
        if let Some(r) = b.requests.get_mut(&(request as usize)) {
            r.run = run;
            r.refreshing = false;
        }
    })
}

/// Pings the known servers again.
extern "C" fn refresh(_this: *mut Iface, request: *mut c_void) {
    guard("RefreshQuery", (), || {
        let request = request as usize;
        let (run, targets) = {
            let mut b = browser();
            b.next_run += 1;
            let run = b.next_run;
            let Some(r) = b.requests.get_mut(&request) else {
                return;
            };
            r.run = run;
            r.refreshing = true;
            let targets: Vec<_> = r.items.iter().map(|i| i.address()).collect();
            (run, targets)
        };
        let started = spawn(move || {
            let code = if targets.is_empty() {
                response::NONE_LISTED
            } else {
                response::RESPONDED
            };
            if ping_all(request, run, &targets, 0) {
                step(request, run, Step::Complete(code));
            }
        });
        if !started {
            step(request, run, Step::Complete(response::FAILED));
        }
    })
}

extern "C" fn is_refreshing(_this: *mut Iface, request: *mut c_void) -> bool {
    guard("IsRefreshing", false, || {
        let b = browser();
        b.requests
            .get(&(request as usize))
            .is_some_and(|r| r.refreshing)
    })
}

extern "C" fn count(_this: *mut Iface, request: *mut c_void) -> c_int {
    guard("GetServerCount", 0, || {
        let b = browser();
        let len = b.requests.get(&(request as usize));
        c_int::try_from(len.map_or(0, |r| r.items.len())).unwrap_or(c_int::MAX)
    })
}

extern "C" fn refresh_server(_this: *mut Iface, request: *mut c_void, index: c_int) {
    guard("RefreshServer", (), || {
        let request = request as usize;
        let found = {
            let b = browser();
            b.requests.get(&request).and_then(|r| {
                let index = usize::try_from(index).ok()?;
                Some((r.run, index, r.items.get(index)?.address()))
            })
        };
        if let Some((run, index, to)) = found {
            spawn(move || {
                ping_all(request, run, &[to], index);
            });
        }
    })
}

/// Starts a query for one server.
fn query(
    this: *const Iface,
    response: *mut c_void,
    work: impl FnOnce() -> Detail + Send + 'static,
) -> c_int {
    let (pipe, _) = pipe_user(this);
    let id = {
        let mut b = browser();
        b.next_query = b.next_query.checked_add(1).unwrap_or(1);
        let id = b.next_query;
        let response = response as usize;
        b.queries.insert(id, Query { pipe, response });
        id
    };
    if spawn(move || detail(id, work())) {
        id
    } else {
        browser().queries.remove(&id);
        // `HSERVERQUERY_INVALID`.
        -1
    }
}

extern "C" fn ping_server(this: *mut Iface, ip: u32, port: u16, response: *mut c_void) -> c_int {
    guard("PingServer", -1, || {
        query(this, response, move || {
            let mut item = Item::at(ip, port, port);
            let mut up = false;
            a2s::ping(&[item.address()], |_, info| {
                if let Some(info) = info {
                    item.update(&info);
                    up = true;
                }
                true
            });
            Detail::Ping(up.then(|| Box::new(item)))
        })
    })
}

extern "C" fn player_details(this: *mut Iface, ip: u32, port: u16, response: *mut c_void) -> c_int {
    guard("PlayerDetails", -1, || {
        query(this, response, move || {
            let to = SocketAddrV4::new(Ipv4Addr::from(ip), port);
            let answer = a2s::ask(to, a2s::PLAYERS);
            Detail::Players(answer.and_then(|p| a2s::parse_players(&p)))
        })
    })
}

extern "C" fn server_rules(this: *mut Iface, ip: u32, port: u16, response: *mut c_void) -> c_int {
    guard("ServerRules", -1, || {
        query(this, response, move || {
            let to = SocketAddrV4::new(Ipv4Addr::from(ip), port);
            let answer = a2s::ask(to, a2s::RULES);
            Detail::Rules(answer.and_then(|p| a2s::parse_rules(&p)))
        })
    })
}

/// Friends who played there: unknown here.
extern "C" fn server_friends(
    this: *mut Iface,
    _ip: u32,
    _port: u16,
    response: *mut c_void,
) -> c_int {
    guard("ServerFriends", -1, || {
        query(this, response, || Detail::Friends)
    })
}

extern "C" fn cancel_server_query(_this: *mut Iface, query: c_int) {
    guard("CancelServerQuery", (), || {
        browser().queries.remove(&query);
    })
}

/// Implemented server browser slot.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "RequestInternetServerList" => internet as Slot,
        "RequestLANServerList" => lan as Slot,
        "RequestFriendsServerList" => friends_list as Slot,
        "RequestFavoritesServerList" => favorites_list as Slot,
        "RequestHistoryServerList" => history_list as Slot,
        "RequestSpectatorServerList" => spectator as Slot,
        "ReleaseRequest" => release as Slot,
        "GetServerDetails" => details as Slot,
        "CancelQuery" => cancel as Slot,
        "RefreshQuery" => refresh as Slot,
        "IsRefreshing" => is_refreshing as Slot,
        "GetServerCount" => count as Slot,
        "RefreshServer" => refresh_server as Slot,
        "PingServer" => ping_server as Slot,
        "PlayerDetails" => player_details as Slot,
        "ServerRules" => server_rules as Slot,
        "ServerFriends" => server_friends as Slot,
        "CancelServerQuery" => cancel_server_query as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
#[path = "servers_tests.rs"]
mod tests;
