//! `ISteamGameServer` sessions and server facts.
//!
//! The daemon holds the Steam session.
//! One server per daemon connection.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::{c_char, c_int, c_void};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use aureliaworks_abi::{HSteamPipe, HSteamUser, Slot};

use crate::auth_sessions;
use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user};
use crate::ipc::{self, AuthTicket, Error, Fields, PeerBegin, Reply, put_blob};
use crate::licensing;
use crate::log;
use crate::pack::Packed;
use crate::query_responder::{self as query, Facts, Listener};
use crate::session_link::cb;
use crate::state::state;
use crate::stubs::SteamIdRet;

/// Game server request and push.
pub const GAME_SERVER: u8 = 217;

/// First byte of a request.
pub mod op {
    pub const LOG_ON: u8 = 0;
    pub const LOG_OFF: u8 = 1;
    pub const UPDATE: u8 = 2;
    pub const BEGIN_AUTH: u8 = 3;
    pub const END_AUTH: u8 = 4;
    pub const CREATE_TICKET: u8 = 5;
    pub const CANCEL_TICKET: u8 = 6;
    pub const USER_STATS: u8 = 7;
    pub const STORE_STATS: u8 = 8;
}

/// First byte of a push.
mod news {
    pub const LOST: u8 = 0;
    pub const SECURE: u8 = 1;
}

/// `k_unServerFlag*` values.
pub mod flag {
    pub const ACTIVE: u32 = 0x01;
    pub const SECURE: u32 = 0x02;
    pub const DEDICATED: u32 = 0x04;
    pub const LINUX: u32 = 0x08;
    pub const PASSWORDED: u32 = 0x10;
    pub const PRIVATE: u32 = 0x20;
}

/// `GSPolicyResponse_t` callback ID.
const POLICY_RESPONSE: i32 = 115;
/// `MASTERSERVERUPDATER_PORT_USEGAMESOCKETSHARE`.
const SHARED_PORT: u16 = 0xFFFF;
/// Spacing of updates to Steam.
const UPDATE_GAP: Duration = Duration::from_secs(1);
const FIRST_RETRY: Duration = Duration::from_secs(5);
const LAST_RETRY: Duration = Duration::from_secs(300);
/// Unsent answers on the game's socket.
const MAX_OUTGOING: usize = 256;

/// `EResult` values used here.
mod eresult {
    pub const OK: i32 = 1;
    pub const FAIL: i32 = 2;
    pub const NO_CONNECTION: i32 = 3;
    pub const BUSY: i32 = 10;
    pub const TIMEOUT: i32 = 16;
    pub const SERVICE_UNAVAILABLE: i32 = 20;
    pub const REMOTE_DISCONNECT: i32 = 38;
    pub const TRY_ANOTHER_CM: i32 = 48;
    pub const RATE_LIMITED: i32 = 84;
}

/// Worth another logon later.
fn transient(result: i32) -> bool {
    matches!(
        result,
        eresult::NO_CONNECTION
            | eresult::BUSY
            | eresult::TIMEOUT
            | eresult::SERVICE_UNAVAILABLE
            | eresult::REMOTE_DISCONNECT
            | eresult::TRY_ANOTHER_CM
            | eresult::RATE_LIMITED
    )
}

/// Request body for an operation.
pub fn body(op: u8, rest: &[u8]) -> Vec<u8> {
    [&[op], rest].concat()
}

/// What the browser and queries show.
#[derive(Debug, Clone, Default, PartialEq)]
struct Shown {
    app_id: u32,
    flags: u32,
    /// Game asked for a listing.
    advertise: bool,
    game_port: u16,
    query_port: u16,
    spectator_port: u16,
    max_players: u32,
    bots: u32,
    /// Old games report it themselves.
    reported_players: Option<u32>,
    dir: String,
    version: String,
    product: String,
    description: String,
    region: String,
    name: String,
    map: String,
    tags: String,
    data: String,
    spectator_name: String,
    rules: BTreeMap<String, String>,
}

impl Shown {
    fn set_flag(&mut self, flag: u32, on: bool) {
        if on {
            self.flags |= flag;
        } else {
            self.flags &= !flag;
        }
    }

    /// Flags for Steam's listing.
    fn wire_flags(&self) -> u32 {
        let keep = flag::SECURE | flag::DEDICATED | flag::PASSWORDED;
        let mut flags = self.flags & keep;
        if self.advertise && self.flags & flag::PRIVATE == 0 {
            flags |= flag::ACTIVE;
        }
        if cfg!(not(windows)) {
            flags |= flag::LINUX;
        }
        flags
    }

    /// Shared queries use the game port.
    fn listed_query_port(&self) -> u16 {
        match self.query_port {
            SHARED_PORT => self.game_port,
            port => port,
        }
    }
}

#[derive(Debug, Clone)]
struct Player {
    name: String,
    score: u32,
    since: Instant,
    /// False for bots and guests.
    authed: bool,
}

impl Player {
    fn new(authed: bool) -> Self {
        Self {
            name: String::new(),
            score: 0,
            since: Instant::now(),
            authed,
        }
    }
}

/// `1.2.0.3` becomes 1203.
fn revision(version: &str) -> u32 {
    let digits: String = version.chars().filter(char::is_ascii_digit).collect();
    digits.parse().unwrap_or(0)
}

/// Logon still wanted, and when.
#[derive(Debug, Clone, Copy)]
struct Retry {
    at: Instant,
    wait: Duration,
}

/// What one tick must do.
#[derive(Debug, PartialEq, Eq)]
enum Due {
    Nothing,
    LogOn(Vec<u8>),
    Update(Vec<u8>),
}

#[derive(Default)]
struct Server {
    pipe: HSteamPipe,
    user: HSteamUser,
    /// Grows with each logon or logoff.
    epoch: u64,
    /// Holds a secret; never logged.
    token: String,
    steam_id: u64,
    public_ip: u32,
    secure: bool,
    /// A logon is on its way.
    pending: bool,
    retry: Option<Retry>,
    shown: Shown,
    players: BTreeMap<u64, Player>,
    /// Old user numbers to SteamIDs.
    numbers: BTreeMap<u32, u64>,
    next_guest: u32,
    dirty: bool,
    sent_at: Option<Instant>,
    outgoing: VecDeque<(SocketAddrV4, Vec<u8>)>,
}

impl Server {
    fn logged_on(&self) -> bool {
        self.steam_id != 0
    }

    fn show(&mut self, change: impl FnOnce(&mut Shown)) {
        let before = self.shown.clone();
        change(&mut self.shown);
        self.dirty |= self.shown != before;
    }

    fn update_body(&self) -> Vec<u8> {
        let s = &self.shown;
        let mut out = vec![op::UPDATE];
        for number in [
            revision(&s.version),
            s.wire_flags(),
            u32::from(s.game_port),
            u32::from(s.listed_query_port()),
            u32::from(s.spectator_port),
            s.max_players,
            s.bots,
        ] {
            out.extend_from_slice(&number.to_le_bytes());
        }
        for text in [
            &s.dir,
            &s.version,
            &s.product,
            &s.description,
            &s.region,
            &s.name,
            &s.map,
            &s.tags,
            &s.data,
            &s.spectator_name,
        ] {
            put_blob(&mut out, text.as_bytes());
        }
        let authed: Vec<u64> = self
            .players
            .iter()
            .filter(|(_, p)| p.authed)
            .map(|(id, _)| *id)
            .collect();
        let count = u32::try_from(authed.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&count.to_le_bytes());
        for id in authed {
            out.extend_from_slice(&id.to_le_bytes());
        }
        out
    }

    fn logon_body(&self) -> Vec<u8> {
        let mut out = vec![op::LOG_ON];
        put_blob(&mut out, self.token.as_bytes());
        out
    }

    fn due(&mut self, now: Instant) -> Due {
        if self.retry.is_some_and(|r| r.at <= now) {
            // Set again when it fails.
            if let Some(retry) = &mut self.retry {
                retry.at = now + LAST_RETRY;
            }
            return Due::LogOn(self.logon_body());
        }
        let spaced = self.sent_at.is_none_or(|at| now >= at + UPDATE_GAP);
        if self.logged_on() && self.dirty && spaced {
            self.dirty = false;
            self.sent_at = Some(now);
            return Due::Update(self.update_body());
        }
        Due::Nothing
    }

    /// Plans the next logon attempt.
    fn plan_retry(&mut self, now: Instant) {
        let wait = self
            .retry
            .map_or(FIRST_RETRY, |r| (r.wait * 2).min(LAST_RETRY));
        self.retry = Some(Retry {
            at: now + wait,
            wait,
        });
    }

    /// Logon answer; returns the callbacks.
    fn logged(&mut self, answer: Result<(u64, u32), i32>, now: Instant) -> Vec<(i32, Vec<u8>)> {
        self.pending = false;
        match answer {
            Ok((steam_id, ip)) => {
                self.steam_id = steam_id;
                self.public_ip = ip;
                self.retry = None;
                self.dirty = true;
                self.sent_at = None;
                // Empty struct, one byte long.
                vec![(cb::CONNECTED, vec![0])]
            }
            Err(result) => {
                let again = transient(result);
                if again {
                    self.plan_retry(now);
                } else {
                    self.retry = None;
                }
                let data = Packed::new().i32(result).bool(again).finish();
                vec![(cb::CONNECT_FAILED, data)]
            }
        }
    }

    /// Steam or the daemon went away.
    fn lost(&mut self, result: i32, now: Instant) -> Vec<(i32, Vec<u8>)> {
        if !self.logged_on() {
            return Vec::new();
        }
        self.steam_id = 0;
        self.secure = false;
        self.plan_retry(now);
        vec![(cb::DISCONNECTED, Packed::new().i32(result).finish())]
    }

    fn log_off(&mut self) {
        self.epoch += 1;
        self.pending = false;
        self.steam_id = 0;
        self.public_ip = 0;
        self.secure = false;
        self.retry = None;
        self.token.clear();
        self.players.clear();
        self.numbers.clear();
    }

    /// SteamID for a bot or guest.
    fn guest(&mut self) -> u64 {
        self.next_guest = self.next_guest.wrapping_add(1).max(1);
        // Universe 1, AnonUser, desktop instance.
        let id = 1 << 56 | 10 << 52 | 1 << 32 | u64::from(self.next_guest);
        self.players.insert(id, Player::new(false));
        id
    }

    fn facts(&self) -> Facts {
        let s = &self.shown;
        let bytes = |text: &String| text.clone().into_bytes();
        let present = u32::try_from(self.players.len()).unwrap_or(u32::MAX);
        Facts {
            name: bytes(&s.name),
            map: bytes(&s.map),
            dir: bytes(&s.dir),
            game: bytes(&s.description),
            tags: bytes(&s.tags),
            version: bytes(&s.version),
            app: s.app_id,
            players: s.reported_players.unwrap_or(present),
            max_players: s.max_players,
            bots: s.bots,
            dedicated: s.flags & flag::DEDICATED != 0,
            password: s.flags & flag::PASSWORDED != 0,
            secure: self.secure,
            game_port: s.game_port,
            steam_id: self.steam_id,
            spectator: (s.spectator_port != 0)
                .then(|| (s.spectator_port, bytes(&s.spectator_name))),
            lines: self
                .players
                .values()
                .filter(|p| !p.name.is_empty())
                .map(|p| query::Player {
                    name: bytes(&p.name),
                    score: p.score,
                    seconds: p.since.elapsed().as_secs_f32(),
                })
                .collect(),
            rules: s.rules.iter().map(|(k, v)| (bytes(k), bytes(v))).collect(),
        }
    }
}

static SERVER: LazyLock<Mutex<Server>> = LazyLock::new(Mutex::default);
/// Apart: its thread locks `SERVER`.
static LISTENER: Mutex<Option<Listener>> = Mutex::new(None);

fn server() -> MutexGuard<'static, Server> {
    SERVER.lock().unwrap_or_else(|e| e.into_inner())
}

fn facts() -> Facts {
    server().facts()
}

/// True for a server's own interface.
pub fn is_server(this: *const Iface) -> bool {
    iface::version_of(this).is_some_and(|v| v.starts_with("SteamGameServer"))
}

fn post(pipe: HSteamPipe, callbacks: Vec<(i32, Vec<u8>)>) {
    let mut st = state();
    for (id, data) in callbacks {
        st.post_callback(pipe, id, &data);
    }
}

fn parse_logon(reply: &Reply) -> Result<(u64, u32), i32> {
    let bytes = match reply {
        Ok(bytes) => bytes,
        Err(Error::Timeout) => return Err(eresult::TIMEOUT),
        Err(Error::Disconnected | Error::NoSession | Error::Unreachable(_)) => {
            return Err(eresult::NO_CONNECTION);
        }
        Err(_) => return Err(eresult::FAIL),
    };
    let mut f = Fields::new(bytes);
    let (Some(result), Some(steam_id), Some(ip)) = (f.u32(), f.u64(), f.u32()) else {
        return Err(eresult::FAIL);
    };
    match result.cast_signed() {
        eresult::OK if steam_id != 0 => Ok((steam_id, ip)),
        eresult::OK => Err(eresult::FAIL),
        other => Err(other),
    }
}

fn send_logon(body: &[u8]) {
    let (pipe, user, epoch) = {
        let s = server();
        (s.pipe, s.user, s.epoch)
    };
    let done = move |reply: Reply| {
        let answer = parse_logon(&reply);
        let callbacks = {
            let mut s = server();
            // Logged off in the meantime.
            if s.epoch != epoch {
                return;
            }
            s.logged(answer, Instant::now())
        };
        log::line(&match answer {
            Ok((steam_id, _)) => format!("game server logged on as {steam_id}"),
            Err(result) => format!("game server logon failed: EResult {result}"),
        });
        post(pipe, callbacks);
    };
    match ipc::current() {
        Some(daemon) => daemon.request_async(pipe, user, GAME_SERVER, body, done),
        None => done(Err(Error::Disconnected)),
    }
}

fn log_on(this: *mut Iface, token: String) {
    let (pipe, user) = pipe_user(this);
    let body = {
        let mut s = server();
        if s.logged_on() || s.pending {
            return;
        }
        s.epoch += 1;
        s.pending = true;
        s.pipe = pipe;
        s.user = user;
        s.token = token;
        s.retry = None;
        s.logon_body()
    };
    send_logon(&body);
}

/// Sends what is due, if anything.
pub fn tick() {
    let Some(daemon) = ipc::current() else { return };
    let (due, pipe, user) = {
        let mut s = server();
        (s.due(Instant::now()), s.pipe, s.user)
    };
    match due {
        Due::Nothing => {}
        Due::LogOn(body) => send_logon(&body),
        Due::Update(body) => daemon.request_async(pipe, user, GAME_SERVER, &body, |reply| {
            if let Err(e) = reply {
                log::line(&format!("game server update failed: {e}"));
            }
        }),
    }
}

fn gone(result: i32) {
    let (pipe, callbacks) = {
        let mut s = server();
        (s.pipe, s.lost(result, Instant::now()))
    };
    if callbacks.is_empty() {
        return;
    }
    log::line(&format!("game server session lost: EResult {result}"));
    // Daemon dropped these with the session.
    auth_sessions::forget_server();
    post(pipe, callbacks);
}

/// Daemon push into callbacks.
pub fn on_push(body: &[u8]) {
    guard("game server push", (), || {
        let mut f = Fields::new(body);
        match f.u8() {
            Some(news::LOST) => gone(f.u32().map_or(eresult::NO_CONNECTION, u32::cast_signed)),
            Some(news::SECURE) => {
                let Some(secure) = f.u8() else { return };
                let pipe = {
                    let mut s = server();
                    s.secure = secure != 0;
                    s.pipe
                };
                post(pipe, vec![(POLICY_RESPONSE, vec![u8::from(secure != 0)])]);
            }
            _ => {}
        }
    });
}

/// The daemon itself went away.
pub fn daemon_lost() {
    guard("daemon lost", (), || gone(eresult::NO_CONNECTION));
}

/// Ends everything the pipe hosted.
pub fn released(pipe: HSteamPipe) {
    let (user, online) = {
        let mut s = server();
        if s.pipe != pipe || pipe == 0 {
            return;
        }
        let online = s.logged_on();
        let user = s.user;
        s.log_off();
        let epoch = s.epoch;
        *s = Server {
            epoch,
            ..Server::default()
        };
        (user, online)
    };
    stop_listening();
    end_session(pipe, user, online);
}

fn end_session(pipe: HSteamPipe, user: HSteamUser, online: bool) {
    auth_sessions::forget_server();
    crate::game_server_stats::forget();
    if let Some(daemon) = ipc::current().filter(|_| online) {
        daemon.request_async(pipe, user, GAME_SERVER, &[op::LOG_OFF], |_| {});
    }
}

fn stop_listening() {
    // Dropped outside the lock.
    let old = LISTENER.lock().unwrap_or_else(|e| e.into_inner()).take();
    drop(old);
}

/// Binds the query port when separate.
fn listen(ip: u32, port: u16) -> bool {
    stop_listening();
    if matches!(port, 0 | SHARED_PORT) {
        return true;
    }
    match Listener::bind(Ipv4Addr::from(ip), port, facts) {
        Ok(listener) => {
            *LISTENER.lock().unwrap_or_else(|e| e.into_inner()) = Some(listener);
            true
        }
        Err(e) => {
            log::line(&format!("query port {port} is not usable: {e}"));
            false
        }
    }
}

fn arg(ptr: *const c_char) -> String {
    // SAFETY: caller passes a C string.
    unsafe { iface::c_str(ptr) }.unwrap_or_default()
}

fn count(value: c_int) -> u32 {
    u32::try_from(value).unwrap_or(0)
}

/// Setup shared by all versions.
struct Setup {
    ip: u32,
    game_port: u16,
    spectator_port: u16,
    query_port: u16,
    flags: u32,
    dir: Option<String>,
    version: String,
}

fn set_up(this: *mut Iface, setup: Setup) -> bool {
    if !listen(setup.ip, setup.query_port) {
        return false;
    }
    let (pipe, user) = pipe_user(this);
    let app_id = licensing::app_id();
    let mut s = server();
    s.pipe = pipe;
    s.user = user;
    s.show(|shown| {
        shown.app_id = app_id;
        shown.flags = setup.flags;
        shown.game_port = setup.game_port;
        shown.query_port = setup.query_port;
        shown.spectator_port = setup.spectator_port;
        shown.version = setup.version;
        if let Some(dir) = setup.dir {
            shown.dir = dir;
        }
    });
    true
}

extern "C" fn init_game_server(
    this: *mut Iface,
    ip: u32,
    game_port: u16,
    query_port: u16,
    flags: u32,
    _app: u32,
    version: *const c_char,
) -> bool {
    guard("InitGameServer", false, || {
        let setup = Setup {
            ip,
            game_port,
            spectator_port: 0,
            query_port,
            flags,
            dir: None,
            version: arg(version),
        };
        set_up(this, setup)
    })
}

/// Versions 005 to 010.
#[allow(clippy::too_many_arguments)]
extern "C" fn set_server_type(
    this: *mut Iface,
    flags: u32,
    ip: u32,
    game_port: u16,
    spectator_port: u16,
    query_port: u16,
    dir: *const c_char,
    version: *const c_char,
    _lan: bool,
) -> bool {
    guard("BSetServerType", false, || {
        let setup = Setup {
            ip,
            game_port,
            spectator_port,
            query_port,
            flags,
            dir: Some(arg(dir)),
            version: arg(version),
        };
        set_up(this, setup)
    })
}

/// Versions 002 to 004 name the app.
#[allow(clippy::too_many_arguments)]
extern "C" fn set_server_type_app(
    this: *mut Iface,
    _app: i32,
    flags: u32,
    ip: u32,
    game_port: u16,
    spectator_port: u16,
    query_port: u16,
    dir: *const c_char,
    version: *const c_char,
    lan: bool,
) -> bool {
    set_server_type(
        this,
        flags,
        ip,
        game_port,
        spectator_port,
        query_port,
        dir,
        version,
        lan,
    )
}

/// Version 002, without a query port.
extern "C" fn set_server_type_v002(
    this: *mut Iface,
    app: i32,
    flags: u32,
    ip: u32,
    game_port: u32,
    dir: *const c_char,
    version: *const c_char,
) -> bool {
    let game_port = u16::try_from(game_port).unwrap_or(0);
    set_server_type_app(this, app, flags, ip, game_port, 0, 0, dir, version, false)
}

/// Setter for one text field.
macro_rules! text_setter {
    ($name:ident, $field:ident) => {
        extern "C" fn $name(_this: *mut Iface, value: *const c_char) {
            guard(stringify!($name), (), || {
                let value = arg(value);
                server().show(|s| s.$field = value);
            })
        }
    };
}

text_setter!(set_product, product);
text_setter!(set_game_description, description);
text_setter!(set_mod_dir, dir);
text_setter!(set_server_name, name);
text_setter!(set_map_name, map);
text_setter!(set_spectator_server_name, spectator_name);
text_setter!(set_game_tags, tags);
text_setter!(set_game_data, data);
text_setter!(set_region, region);

extern "C" fn set_dedicated_server(_this: *mut Iface, on: bool) {
    guard("SetDedicatedServer", (), || {
        server().show(|s| s.set_flag(flag::DEDICATED, on));
    })
}

extern "C" fn set_password_protected(_this: *mut Iface, on: bool) {
    guard("SetPasswordProtected", (), || {
        server().show(|s| s.set_flag(flag::PASSWORDED, on));
    })
}

extern "C" fn set_max_player_count(_this: *mut Iface, max: c_int) {
    guard("SetMaxPlayerCount", (), || {
        server().show(|s| s.max_players = count(max));
    })
}

extern "C" fn set_bot_player_count(_this: *mut Iface, bots: c_int) {
    guard("SetBotPlayerCount", (), || {
        server().show(|s| s.bots = count(bots));
    })
}

extern "C" fn set_spectator_port(_this: *mut Iface, port: u16) {
    guard("SetSpectatorPort", (), || {
        server().show(|s| s.spectator_port = port);
    })
}

extern "C" fn set_advertise(_this: *mut Iface, on: bool) {
    guard("SetAdvertiseServerActive", (), || {
        server().show(|s| s.advertise = on);
    })
}

extern "C" fn notify_shutdown(this: *mut Iface) {
    set_advertise(this, false);
}

extern "C" fn clear_key_values(_this: *mut Iface) {
    guard("ClearAllKeyValues", (), || {
        // Rules never reach Steam.
        server().shown.rules.clear();
    })
}

extern "C" fn set_key_value(_this: *mut Iface, key: *const c_char, value: *const c_char) {
    guard("SetKeyValue", (), || {
        let (key, value) = (arg(key), arg(value));
        if !key.is_empty() {
            server().shown.rules.insert(key, value);
        }
    })
}

/// `ISteamMasterServerUpdater`.
#[allow(clippy::too_many_arguments)]
extern "C" fn set_basic_server_data(
    _this: *mut Iface,
    _protocol: u16,
    dedicated: bool,
    region: *const c_char,
    product: *const c_char,
    max_players: u16,
    password: bool,
    description: *const c_char,
) {
    guard("SetBasicServerData", (), || {
        let (region, product, description) = (arg(region), arg(product), arg(description));
        server().show(|s| {
            s.set_flag(flag::DEDICATED, dedicated);
            s.set_flag(flag::PASSWORDED, password);
            s.region = region;
            s.product = product;
            s.description = description;
            s.max_players = u32::from(max_players);
        });
    })
}

/// Counts and names in one call.
extern "C" fn update_status(
    _this: *mut Iface,
    players: c_int,
    max_players: c_int,
    bots: c_int,
    name: *const c_char,
    spectator_name: *const c_char,
    map: *const c_char,
) -> bool {
    guard("UpdateServerStatus", false, || {
        let (name, spectator_name, map) = (arg(name), arg(spectator_name), arg(map));
        server().show(|s| {
            s.reported_players = Some(count(players));
            s.max_players = count(max_players);
            s.bots = count(bots);
            s.name = name;
            s.spectator_name = spectator_name;
            s.map = map;
        });
        true
    })
}

extern "C" fn update_status_v002(
    this: *mut Iface,
    players: c_int,
    max_players: c_int,
    bots: c_int,
    name: *const c_char,
    map: *const c_char,
) -> bool {
    update_status(
        this,
        players,
        max_players,
        bots,
        name,
        std::ptr::null(),
        map,
    )
}

extern "C" fn log_on_token(this: *mut Iface, token: *const c_char) {
    guard("LogOn", (), || log_on(this, arg(token)))
}

/// Accounts are long gone; stay anonymous.
extern "C" fn log_on_anonymous(this: *mut Iface) {
    guard("LogOnAnonymous", (), || log_on(this, String::new()))
}

extern "C" fn log_off(_this: *mut Iface) {
    guard("LogOff", (), || {
        let (pipe, user, online) = {
            let mut s = server();
            // A logon may still run.
            let online = s.logged_on() || s.epoch != 0;
            s.log_off();
            (s.pipe, s.user, online)
        };
        end_session(pipe, user, online);
    })
}

extern "C" fn logged_on(_this: *mut Iface) -> bool {
    guard("BLoggedOn", false, || server().logged_on())
}

extern "C" fn secure(_this: *mut Iface) -> bool {
    guard("BSecure", false, || server().secure)
}

extern "C" fn get_steam_id(_this: *mut Iface) -> SteamIdRet {
    guard("GetSteamID", SteamIdRet::default(), || {
        SteamIdRet(server().steam_id.to_le_bytes())
    })
}

/// `SteamIPAddress_t`, IPv4 only.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IpAddress {
    /// Host order; the rest unused.
    ip: [u32; 4],
    /// `k_ESteamIPTypeIPv4` is zero.
    kind: u32,
}

extern "C" fn public_ip(_this: *mut Iface) -> IpAddress {
    guard("GetPublicIP", IpAddress::default(), || IpAddress {
        ip: [server().public_ip, 0, 0, 0],
        kind: 0,
    })
}

extern "C" fn public_ip_old(_this: *mut Iface) -> u32 {
    guard("GetPublicIP", 0, || server().public_ip)
}

extern "C" fn no(_this: *mut Iface) -> bool {
    false
}

/// Steam paces heartbeats itself.
extern "C" fn ignore_int(_this: *mut Iface, _value: c_int) {}

extern "C" fn ignore(_this: *mut Iface) {}

/// # Safety
/// `data` null or `size` readable bytes.
unsafe fn bytes<'a>(data: *const c_void, size: usize) -> Option<&'a [u8]> {
    if data.is_null() || size == 0 {
        return None;
    }
    // SAFETY: caller contract.
    Some(unsafe { std::slice::from_raw_parts(data.cast(), size) })
}

extern "C" fn handle_incoming_packet(
    _this: *mut Iface,
    data: *const c_void,
    size: c_int,
    ip: u32,
    port: u16,
) -> bool {
    guard("HandleIncomingPacket", false, || {
        // SAFETY: caller passes `size` bytes.
        let packet = unsafe { bytes(data, usize::try_from(size).unwrap_or(0)) };
        let from = SocketAddrV4::new(Ipv4Addr::from(ip), port);
        let Some(answers) = packet.and_then(|p| query::answer(p, from, facts)) else {
            return false;
        };
        let mut s = server();
        for answer in answers {
            if s.outgoing.len() == MAX_OUTGOING {
                s.outgoing.pop_front();
            }
            s.outgoing.push_back((from, answer));
        }
        true
    })
}

extern "C" fn next_outgoing_packet(
    _this: *mut Iface,
    out: *mut c_void,
    max: c_int,
    ip: *mut u32,
    port: *mut u16,
) -> c_int {
    guard("GetNextOutgoingPacket", 0, || {
        let Some((to, packet)) = server().outgoing.pop_front() else {
            return 0;
        };
        if out.is_null() || usize::try_from(max).unwrap_or(0) < packet.len() {
            return 0;
        }
        // SAFETY: caller passes `max` bytes.
        unsafe { std::ptr::copy_nonoverlapping(packet.as_ptr(), out.cast(), packet.len()) };
        put(ip, u32::from(*to.ip()));
        put(port, to.port());
        c_int::try_from(packet.len()).unwrap_or(0)
    })
}

fn put<T>(out: *mut T, value: T) {
    if !out.is_null() {
        // SAFETY: caller passes valid pointer.
        unsafe { out.write_unaligned(value) };
    }
}

/// Ticket for the server itself.
pub fn create_ticket(pipe: HSteamPipe, user: HSteamUser) -> Result<AuthTicket, Error> {
    let reply = ipc::request(pipe, user, GAME_SERVER, &[op::CREATE_TICKET])?;
    AuthTicket::parse(&reply).ok_or(Error::Malformed)
}

/// Daemon numbers server handles apart.
pub fn is_server_ticket(handle: u32) -> bool {
    handle >= 0x4000_0000
}

pub fn cancel_ticket(pipe: HSteamPipe, user: HSteamUser, handle: u32) -> bool {
    let request = body(op::CANCEL_TICKET, &handle.to_le_bytes());
    ipc::request(pipe, user, GAME_SERVER, &request).is_ok_and(|b| b.first() == Some(&1))
}

/// Checks a player's ticket at Steam.
pub fn begin_auth(
    pipe: HSteamPipe,
    user: HSteamUser,
    peer: u64,
    ticket: &[u8],
) -> Result<PeerBegin, Error> {
    let mut rest = peer.to_le_bytes().to_vec();
    put_blob(&mut rest, ticket);
    let reply = ipc::request(pipe, user, GAME_SERVER, &body(op::BEGIN_AUTH, &rest))?;
    PeerBegin::parse(&reply).ok_or(Error::Malformed)
}

/// Unlists a player; never waits.
pub fn end_auth(pipe: HSteamPipe, user: HSteamUser, peer: u64) {
    if let Some(daemon) = ipc::current() {
        let request = body(op::END_AUTH, &peer.to_le_bytes());
        daemon.request_async(pipe, user, GAME_SERVER, &request, |_| {});
    }
}

/// SteamID inside a session ticket.
///
/// Length, token, then the SteamID.
fn ticket_owner(blob: &[u8]) -> Option<u64> {
    let id = blob.get(12..20)?;
    Some(u64::from_le_bytes(id.try_into().ok()?)).filter(|id| *id != 0)
}

/// Old join path, checked like tickets.
fn connect(this: *mut Iface, blob: &[u8]) -> Result<u64, u32> {
    let (pipe, user) = pipe_user(this);
    let steam_id = ticket_owner(blob).ok_or(auth_sessions::begin_result::INVALID_TICKET)?;
    // Reconnects replace the old session.
    auth_sessions::end_server(pipe, user, steam_id);
    match auth_sessions::begin_legacy(pipe, user, blob, steam_id) {
        auth_sessions::begin_result::OK => Ok(steam_id),
        refused => Err(refused),
    }
}

extern "C" fn send_user_connect(
    this: *mut Iface,
    _ip: u32,
    blob: *const c_void,
    size: u32,
    out: *mut u64,
) -> bool {
    guard("SendUserConnectAndAuthenticate", false, || {
        // SAFETY: caller passes `size` bytes.
        let Some(blob) = (unsafe { bytes(blob, size as usize) }) else {
            return false;
        };
        let joined = connect(this, blob);
        if let Ok(steam_id) = joined {
            put(out, steam_id);
        }
        joined.is_ok()
    })
}

/// Version 004 names the user first.
extern "C" fn send_user_connect_v004(
    this: *mut Iface,
    steam_id: u64,
    _ip: u32,
    blob: *const c_void,
    size: u32,
) {
    guard("SendUserConnectAndAuthenticate", (), || {
        // SAFETY: caller passes `size` bytes.
        let blob = unsafe { bytes(blob, size as usize) }.unwrap_or_default();
        let matches = ticket_owner(blob) == Some(steam_id);
        if !matches || connect(this, blob).is_err() {
            auth_sessions::deny(pipe_user(this).0, steam_id);
        }
    })
}

/// Version 002 also names the user.
extern "C" fn gs_steam3_connect(
    this: *mut Iface,
    steam_id: u64,
    _ip: u32,
    blob: *const c_void,
    size: u32,
) -> bool {
    guard("GSSendSteam3UserConnect", false, || {
        // SAFETY: caller passes `size` bytes.
        let blob = unsafe { bytes(blob, size as usize) }.unwrap_or_default();
        ticket_owner(blob) == Some(steam_id) && connect(this, blob).is_ok()
    })
}

extern "C" fn gs_user_connect(
    this: *mut Iface,
    number: u32,
    _ip: u32,
    _port: u16,
    blob: *const c_void,
    size: u32,
) -> bool {
    guard("GSSendUserConnect", false, || {
        // SAFETY: caller passes `size` bytes.
        let blob = unsafe { bytes(blob, size as usize) }.unwrap_or_default();
        match connect(this, blob) {
            Ok(steam_id) => {
                server().numbers.insert(number, steam_id);
                true
            }
            Err(_) => false,
        }
    })
}

fn leave(this: *mut Iface, steam_id: u64) -> bool {
    let (pipe, user) = pipe_user(this);
    let known = {
        let mut s = server();
        let known = s.players.remove(&steam_id).is_some();
        s.numbers.retain(|_, id| *id != steam_id);
        s.dirty |= known;
        known
    };
    auth_sessions::end_server(pipe, user, steam_id) || known
}

extern "C" fn send_user_disconnect(this: *mut Iface, steam_id: u64) {
    guard("SendUserDisconnect", (), || {
        leave(this, steam_id);
    })
}

extern "C" fn gs_user_disconnect(this: *mut Iface, steam_id: u64, _number: u32) -> bool {
    guard("GSSendUserDisconnect", false, || leave(this, steam_id))
}

extern "C" fn gs_remove_user(this: *mut Iface, number: u32) -> bool {
    guard("GSRemoveUserConnect", false, || {
        let steam_id = server().numbers.remove(&number);
        steam_id.is_some_and(|id| leave(this, id))
    })
}

extern "C" fn create_guest(_this: *mut Iface) -> SteamIdRet {
    guard(
        "CreateUnauthenticatedUserConnection",
        SteamIdRet::default(),
        || SteamIdRet(server().guest().to_le_bytes()),
    )
}

extern "C" fn gs_create_guest(_this: *mut Iface, out: *mut u64) -> bool {
    guard("GSCreateUnauthenticatedUser", false, || {
        if out.is_null() {
            return false;
        }
        put(out, server().guest());
        true
    })
}

extern "C" fn update_user_data(
    _this: *mut Iface,
    steam_id: u64,
    name: *const c_char,
    score: u32,
) -> bool {
    guard("BUpdateUserData", false, || {
        let name = arg(name);
        let mut s = server();
        let Some(player) = s.players.get_mut(&steam_id) else {
            return false;
        };
        player.name = name;
        player.score = score;
        true
    })
}

/// A ticket session began.
pub fn player_joined(steam_id: u64) {
    let mut s = server();
    s.players.insert(steam_id, Player::new(true));
    s.dirty = true;
}

/// A ticket session ended.
pub fn player_left(steam_id: u64) {
    let mut s = server();
    s.dirty |= s.players.remove(&steam_id).is_some();
}

/// `SteamGameServer002` is `2`.
fn number(version: &str) -> u32 {
    version[version.len().saturating_sub(3)..]
        .parse()
        .unwrap_or(0)
}

/// Implemented server slot by name.
pub fn method(version: &str, name: &str) -> Option<Slot> {
    let v = number(version);
    let slot = match name {
        "InitGameServer" => init_game_server as Slot,
        "SetProduct" => set_product as Slot,
        "SetGameDescription" => set_game_description as Slot,
        "SetModDir" => set_mod_dir as Slot,
        "SetDedicatedServer" => set_dedicated_server as Slot,
        "SetMaxPlayerCount" => set_max_player_count as Slot,
        "SetBotPlayerCount" => set_bot_player_count as Slot,
        "SetServerName" => set_server_name as Slot,
        "SetMapName" => set_map_name as Slot,
        "SetPasswordProtected" => set_password_protected as Slot,
        "SetSpectatorPort" | "UpdateSpectatorPort" | "GSUpdateSpectatorPort" => {
            set_spectator_port as Slot
        }
        "SetSpectatorServerName" => set_spectator_server_name as Slot,
        "ClearAllKeyValues" => clear_key_values as Slot,
        "SetKeyValue" => set_key_value as Slot,
        "SetGameTags" | "SetGameType" | "GSSetGameType" => set_game_tags as Slot,
        "SetGameData" => set_game_data as Slot,
        "SetRegion" => set_region as Slot,
        "SetAdvertiseServerActive" | "EnableHeartbeats" | "SetActive" => set_advertise as Slot,
        "NotifyShutdown" => notify_shutdown as Slot,
        "SetBasicServerData" => set_basic_server_data as Slot,
        "BSetServerType" if v == 4 => set_server_type_app as Slot,
        "BSetServerType" => set_server_type as Slot,
        "GSSetServerType" if v == 2 => set_server_type_v002 as Slot,
        "GSSetServerType" | "GSSetServerType2" => set_server_type_app as Slot,
        "GSUpdateStatus" if v == 2 => update_status_v002 as Slot,
        "UpdateServerStatus" | "GSUpdateStatus" | "GSUpdateStatus2" => update_status as Slot,
        // Version 011 took account and password.
        "LogOn" if v >= 12 => log_on_token as Slot,
        "LogOn" | "LogOnAnonymous" => log_on_anonymous as Slot,
        "LogOff" => log_off as Slot,
        "BLoggedOn" => logged_on as Slot,
        "BSecure" => secure as Slot,
        "GetSteamID" => sret_slot!(get_steam_id, SteamIdRet),
        "GetPublicIP" if v < 13 => public_ip_old as Slot,
        "GetPublicIP" => sret_slot!(public_ip, IpAddress),
        "WasRestartRequested" => no as Slot,
        "SetHeartbeatInterval" | "SetMasterServerHeartbeatInterval" | "GSSetSpawnCount" => {
            ignore_int as Slot
        }
        "ForceHeartbeat" | "ForceMasterServerHeartbeat" => ignore as Slot,
        "HandleIncomingPacket" => handle_incoming_packet as Slot,
        "GetNextOutgoingPacket" => next_outgoing_packet as Slot,
        "SendUserConnectAndAuthenticate" if v == 4 => send_user_connect_v004 as Slot,
        "SendUserConnectAndAuthenticate" => send_user_connect as Slot,
        "GSSendSteam3UserConnect" => gs_steam3_connect as Slot,
        "GSSendUserConnect" => gs_user_connect as Slot,
        "SendUserDisconnect" => send_user_disconnect as Slot,
        "GSSendUserDisconnect" => gs_user_disconnect as Slot,
        "GSRemoveUserConnect" => gs_remove_user as Slot,
        "CreateUnauthenticatedUserConnection" => sret_slot!(create_guest, SteamIdRet),
        "GSCreateUnauthenticatedUser" => gs_create_guest as Slot,
        "BUpdateUserData" | "GSSetUserData" => update_user_data as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
#[path = "game_server_tests.rs"]
mod tests;
