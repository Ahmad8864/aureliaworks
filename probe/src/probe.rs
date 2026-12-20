//! Calls one steamclient.so, crash-safe.
//!
//! A child probes; the parent restarts it.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use aureliaworks_abi::{VTABLES, slots};

use crate::returns::{Kind, kind};

/// A call may take this long.
const STUCK: Duration = Duration::from_secs(45);
/// Crashes before giving up.
const MAX_RESTARTS: usize = 400;
const CLIENT: &str = "SteamClient017";

/// Not read-only, or asks Steam's servers.
const SKIPPED: &[&str] = &[
    "GetAllItems",
    "GetAppDependencies",
    "GetAuthSessionTicket",
    "GetAuthTicketForWebApi",
    "GetCertificateRequest",
    "GetDurationControl",
    "GetEligiblePromoItemDefinitionIDs",
    "GetFakeIP",
    "GetFileDetails",
    "GetFollowerCount",
    "GetGameCoordinatorServerLogin",
    "GetItemsByID",
    "GetMarketEligibility",
    "GetNewSession",
    "GetNumberOfCurrentPlayers",
    "GetOPFSettings",
    "GetPublishedFileDetails",
    "GetPublishedItemVoteDetails",
    "GetUserItemVote",
    "GetUserPublishedItemVoteDetails",
    "GetVideoURL",
    "GetWorkshopEULAStatus",
    "IsFollowing",
];

/// Clocks and counters.
const VARYING: &[&str] = &[
    "GetIPCCallCount",
    "GetLocalTimestamp",
    "GetSecondsSinceAppActive",
    "GetSecondsSinceComputerActive",
    "GetServerRealTime",
];

/// Argument of a scripted call.
#[derive(Clone, Copy)]
enum Arg {
    Int(u64),
    App,
    Me,
    Text(&'static CStr),
    /// Output buffer, shown as text.
    Buffer,
    /// Size of the buffer.
    Size,
    /// Output number, shown afterwards.
    Number,
}

/// Family, method, arguments.
const SCRIPTED: &[(&str, &str, &[Arg])] = &[
    ("STEAMAPPS_INTERFACE", "BIsSubscribedApp", &[Arg::App]),
    ("STEAMAPPS_INTERFACE", "BIsAppInstalled", &[Arg::App]),
    ("STEAMAPPS_INTERFACE", "BIsDlcInstalled", &[Arg::App]),
    (
        "STEAMAPPS_INTERFACE",
        "GetAppInstallDir",
        &[Arg::App, Arg::Buffer, Arg::Size],
    ),
    (
        "STEAMAPPS_INTERFACE",
        "GetCurrentBetaName",
        &[Arg::Buffer, Arg::Size],
    ),
    (
        "STEAMAPPS_INTERFACE",
        "BGetDLCDataByIndex",
        &[
            Arg::Int(0),
            Arg::Number,
            Arg::Number,
            Arg::Buffer,
            Arg::Size,
        ],
    ),
    (
        "STEAMAPPS_INTERFACE",
        "GetLaunchQueryParam",
        &[Arg::Text(c"none")],
    ),
    ("SteamFriends", "GetFriendCount", &[Arg::Int(4)]),
    ("SteamFriends", "GetFriendPersonaName", &[Arg::Me]),
    ("SteamFriends", "GetFriendPersonaState", &[Arg::Me]),
    ("SteamFriends", "GetFriendRelationship", &[Arg::Me]),
    ("SteamFriends", "GetFriendSteamLevel", &[Arg::Me]),
    (
        "SteamFriends",
        "GetFriendRichPresence",
        &[Arg::Me, Arg::Text(c"none")],
    ),
    (
        "STEAMREMOTESTORAGE_INTERFACE",
        "FileExists",
        &[Arg::Text(c"none")],
    ),
    (
        "STEAMREMOTESTORAGE_INTERFACE",
        "GetFileSize",
        &[Arg::Text(c"none")],
    ),
    (
        "STEAMREMOTESTORAGE_INTERFACE",
        "GetQuota",
        &[Arg::Number, Arg::Number],
    ),
    (
        "STEAMREMOTESTORAGE_INTERFACE",
        "GetFileNameAndSize",
        &[Arg::Int(0), Arg::Number],
    ),
    (
        "STEAMUSERSTATS_INTERFACE",
        "GetAchievementName",
        &[Arg::Int(0)],
    ),
    (
        "STEAMUSERSTATS_INTERFACE",
        "GetAchievement",
        &[Arg::Text(c"none"), Arg::Number],
    ),
    (
        "STEAMUSERSTATS_INTERFACE",
        "GetStatInt32",
        &[Arg::Text(c"none"), Arg::Number],
    ),
    (
        "SteamUtils",
        "GetImageSize",
        &[Arg::Int(1), Arg::Number, Arg::Number],
    ),
    ("SteamUser", "GetUserDataFolder", &[Arg::Buffer, Arg::Size]),
    (
        "SteamUser",
        "GetGameBadgeLevel",
        &[Arg::Int(1), Arg::Int(0)],
    ),
];

struct Call {
    version: &'static str,
    method: &'static str,
    kind: Kind,
    args: &'static [Arg],
}

/// Every call, in a stable order.
fn plan() -> Vec<Call> {
    let mut calls = Vec::new();
    for (version, names) in VTABLES {
        // Servers need their own pipe.
        if ["SteamClient", "SteamGameServer", "SteamMasterServer"]
            .iter()
            .any(|f| version.starts_with(f))
        {
            continue;
        }
        for method in *names {
            let Some(kind) = kind(version, method).filter(|_| !SKIPPED.contains(method)) else {
                continue;
            };
            let call = |args| Call {
                version,
                method,
                kind,
                args,
            };
            calls.push(call(&[]));
            let scripted = SCRIPTED
                .iter()
                .filter(|(f, m, _)| version.starts_with(f) && m == method);
            calls.extend(scripted.map(|(_, _, args)| call(args)));
        }
    }
    calls
}

/// Steam methods with zeroed spare arguments.
type Plain<R> =
    unsafe extern "C" fn(*mut c_void, u64, u64, u64, u64, u64, u64, u64, u64, u64, f64, f64) -> R;
/// The same with a hidden result.
type Hidden = unsafe extern "C" fn(
    *mut u8,
    *mut c_void,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
    f64,
    f64,
) -> *mut u8;

struct Session {
    create: unsafe extern "C" fn(*const c_char, *mut c_int) -> *mut c_void,
    client: *mut c_void,
    pipe: i32,
    user: i32,
    me: u64,
    app: u64,
}

/// Vtable entry as a function.
///
/// # Safety
/// `this` is an object, `T` fits the slot.
unsafe fn entry<T: Copy>(this: *mut c_void, index: usize) -> T {
    unsafe {
        let vtable = *(this as *const *const *const c_void);
        std::mem::transmute_copy(&*vtable.add(index))
    }
}

fn index(version: &str, method: &str) -> Result<usize, String> {
    slots(version)
        .and_then(|t| t.iter().position(|m| *m == method))
        .ok_or_else(|| format!("no slot for {version}::{method}"))
}

impl Session {
    fn open(lib: &str) -> Result<Self, String> {
        let app = std::env::var("SteamAppId")
            .ok()
            .and_then(|a| a.parse().ok());
        let app = app.ok_or("SteamAppId is not set")?;
        let path = CString::new(lib).map_err(|e| e.to_string())?;
        let version = CString::new(CLIENT).map_err(|e| e.to_string())?;
        // SAFETY: the library stays loaded.
        unsafe {
            let handle = libc::dlopen(path.as_ptr(), libc::RTLD_NOW);
            if handle.is_null() {
                let why = CStr::from_ptr(libc::dlerror());
                return Err(format!("{lib}: {}", why.to_string_lossy()));
            }
            let found = libc::dlsym(handle, c"CreateInterface".as_ptr());
            if found.is_null() {
                return Err("no CreateInterface export".into());
            }
            let create: unsafe extern "C" fn(*const c_char, *mut c_int) -> *mut c_void =
                std::mem::transmute(found);
            let client = create(version.as_ptr(), std::ptr::null_mut());
            if client.is_null() {
                return Err(format!("no {CLIENT}"));
            }
            let pipe: unsafe extern "C" fn(*mut c_void) -> i32 =
                entry(client, index(CLIENT, "CreateSteamPipe")?);
            let pipe = pipe(client);
            let user: unsafe extern "C" fn(*mut c_void, i32) -> i32 =
                entry(client, index(CLIENT, "ConnectToGlobalUser")?);
            let user = if pipe == 0 { 0 } else { user(client, pipe) };
            if user == 0 {
                return Err("cannot connect: is Steam or the Aurelia daemon running?".into());
            }
            let mut session = Self {
                create,
                client,
                pipe,
                user,
                me: 0,
                app,
            };
            let steam_user = session.object("SteamUser021");
            if !steam_user.is_null() {
                let id: Hidden = entry(steam_user, index("SteamUser021", "GetSteamID")?);
                let mut out = [0u8; 64];
                id(
                    out.as_mut_ptr(),
                    steam_user,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0.0,
                    0.0,
                );
                session.me = u64::from_le_bytes(out[..8].try_into().map_err(|_| "id")?);
            }
            Ok(session)
        }
    }

    fn object(&self, version: &str) -> *mut c_void {
        let (Ok(name), Ok(slot)) = (
            CString::new(version),
            index(CLIENT, "GetISteamGenericInterface"),
        ) else {
            return std::ptr::null_mut();
        };
        // SAFETY: matches `GetISteamGenericInterface`.
        let object = unsafe {
            let get: unsafe extern "C" fn(*mut c_void, i32, i32, *const c_char) -> *mut c_void =
                entry(self.client, slot);
            get(self.client, self.user, self.pipe, name.as_ptr())
        };
        if !object.is_null() {
            return object;
        }
        // SAFETY: export takes a C string.
        unsafe { (self.create)(name.as_ptr(), std::ptr::null_mut()) }
    }

    fn number(&self, value: u64) -> String {
        if value == self.me && value != 0 {
            "<me>".into()
        } else {
            value.to_string()
        }
    }

    /// Calls it, describes the answer.
    fn answer(&self, call: &Call, this: *mut c_void, slot: usize) -> String {
        let mut texts = [[0u8; 1024]; 5];
        let mut numbers = [0u64; 5];
        let mut raw = [0u64; 9];
        for (i, arg) in call.args.iter().enumerate() {
            raw[i] = match arg {
                Arg::Int(n) => *n,
                Arg::App => self.app,
                Arg::Me => self.me,
                Arg::Text(t) => t.as_ptr() as u64,
                Arg::Buffer => texts[i].as_mut_ptr() as u64,
                Arg::Size => 1024,
                Arg::Number => &raw mut numbers[i] as u64,
            };
        }
        let [a, b, c, d, e, f, g, h, i] = raw;
        // SAFETY: spare arguments are ignored.
        macro_rules! call {
            ($kind:ty) => {{
                let f_: Plain<$kind> = unsafe { entry(this, slot) };
                unsafe { f_(this, a, b, c, d, e, f, g, h, i, 0.0, 0.0) }
            }};
        }
        let hidden = |len: usize| {
            let mut out = [0u8; 64];
            // SAFETY: results are under 64 bytes.
            unsafe {
                let f_: Hidden = entry(this, slot);
                f_(out.as_mut_ptr(), this, a, b, c, d, e, f, g, h, 0.0, 0.0);
            }
            out[..len].to_vec()
        };
        let varies = VARYING.contains(&call.method);
        let mut text = match call.kind {
            Kind::Void => {
                call!(());
                "void".into()
            }
            // Upper bits are garbage.
            Kind::Bool => (call!(u64) as u8 != 0).to_string(),
            Kind::U16 => (call!(u64) as u16).to_string(),
            Kind::I32 => (call!(u64) as u32).cast_signed().to_string(),
            Kind::U64 => self.number(call!(u64)),
            Kind::F32 => call!(f32).to_string(),
            Kind::F64 => call!(f64).to_string(),
            Kind::Ptr => if call!(*const c_void).is_null() {
                "null"
            } else {
                "object"
            }
            .into(),
            Kind::Str => {
                let found = call!(*const c_char);
                if found.is_null() {
                    "null".into()
                } else {
                    // SAFETY: the client returned a string.
                    format!("{:?}", unsafe { CStr::from_ptr(found) })
                }
            }
            Kind::SteamId => {
                let bytes = hidden(8);
                self.number(bytes.iter().rev().fold(0, |n, b| n << 8 | u64::from(*b)))
            }
            Kind::Ip => format!("{:?}", hidden(20)),
        };
        if varies {
            text = "varies".into();
        }
        for (i, arg) in call.args.iter().enumerate() {
            match arg {
                Arg::Number => text.push_str(&format!(", out {}", numbers[i])),
                Arg::Buffer => {
                    let end = texts[i].iter().position(|b| *b == 0).unwrap_or(1024);
                    text.push_str(&format!(
                        ", {:?}",
                        String::from_utf8_lossy(&texts[i][..end])
                    ));
                }
                _ => {}
            }
        }
        text
    }
}

fn describe(call: &Call) -> String {
    let args: Vec<String> = call
        .args
        .iter()
        .map(|arg| match arg {
            Arg::Int(n) => n.to_string(),
            Arg::App => "app".into(),
            Arg::Me => "me".into(),
            Arg::Text(t) => format!("{t:?}"),
            Arg::Buffer => "buffer".into(),
            Arg::Size => "size".into(),
            Arg::Number => "out".into(),
        })
        .collect();
    format!("{}::{}({})", call.version, call.method, args.join(", ")).replace(" = ", " ")
}

/// Probes from `skip` on, appending lines.
pub fn child(lib: &str, out: &str, skip: usize) -> Result<(), String> {
    let session = Session::open(lib)?;
    let mut file = OpenOptions::new()
        .append(true)
        .open(out)
        .map_err(|e| e.to_string())?;
    let mut write = |text: &str| file.write_all(text.as_bytes()).map_err(|e| e.to_string());
    for call in plan().iter().skip(skip) {
        // The parent sees unfinished lines.
        write(&format!("{} = ", describe(call)))?;
        let this = session.object(call.version);
        let text = if this.is_null() {
            "no interface".into()
        } else {
            session.answer(call, this, index(call.version, call.method)?)
        };
        write(&format!("{}\n", text.replace('\n', "\\n")))?;
    }
    Ok(())
}

/// Runs children until all calls answered.
pub fn run(lib: &str, out: &str, app: &str) -> Result<(), String> {
    if !Path::new(lib).is_file() {
        return Err(format!("{lib} not found"));
    }
    File::create(out).map_err(|e| format!("{out}: {e}"))?;
    let total = plan().len();
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    for _ in 0..MAX_RESTARTS {
        let read = || std::fs::read_to_string(out).map_err(|e| format!("{out}: {e}"));
        let done = read()?.lines().count();
        if done >= total {
            return Ok(());
        }
        let mut child = Command::new(&exe)
            .args(["child", lib, out, &done.to_string()])
            .env("SteamAppId", app)
            .env("SteamGameId", app)
            .spawn()
            .map_err(|e| e.to_string())?;
        let (mut size, mut moved) = (0, Instant::now());
        let ended = loop {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                break if status.success() { "" } else { "crashed" };
            }
            let now = std::fs::metadata(out).map_or(0, |m| m.len());
            if now != size {
                (size, moved) = (now, Instant::now());
            } else if moved.elapsed() > STUCK {
                let _ = child.kill();
                let _ = child.wait();
                break "timed out";
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let text = read()?;
        if text.is_empty() || text.ends_with('\n') {
            if ended.is_empty() {
                return Ok(());
            }
            return Err(format!("the probe {ended} between calls"));
        }
        let mut file = OpenOptions::new()
            .append(true)
            .open(out)
            .map_err(|e| e.to_string())?;
        writeln!(file, "{ended}").map_err(|e| e.to_string())?;
    }
    Err("too many crashes".into())
}
