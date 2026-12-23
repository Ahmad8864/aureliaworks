//! Stats reads, writes, daemon down.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::{CStr, CString, c_char, c_void};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use aureliaworks_abi::SteamApiCallCompleted;
use common::*;
use steamclient::ipc::{self, Fields, cmd, frame, stats_flag, status};

const SID: u64 = 76_561_197_960_287_930;
const FRIEND: u64 = 76_561_197_960_287_931;
const DIE: u64 = 666;

/// Stores the fake daemon saw.
static STORED: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

fn put_str(out: &mut Vec<u8>, s: &str) {
    ipc::put_blob(out, s.as_bytes());
}

/// Snapshot: Kills, Feet, two achievements.
fn snapshot(writes: bool, kills: i32, a_unlocked: u32) -> Vec<u8> {
    let mut out = 1i32.to_le_bytes().to_vec();
    out.extend_from_slice(&0xC0u32.to_le_bytes());
    out.push(if writes { stats_flag::WRITES } else { 0 });
    out.extend_from_slice(&2u32.to_le_bytes());
    for (id, kind, value, name) in [
        (1u32, 1u8, kills as u32, "Kills"),
        (2, 2, 1.5f32.to_bits(), "Feet"),
    ] {
        out.extend_from_slice(&id.to_le_bytes());
        out.push(kind);
        out.extend_from_slice(&value.to_le_bytes());
        put_str(&mut out, name);
    }
    out.extend_from_slice(&2u32.to_le_bytes());
    for (bit, at, name, display) in [
        (0u8, a_unlocked, "ACH_A", "First"),
        (1, 0, "ACH_B", "Second"),
    ] {
        out.extend_from_slice(&4u32.to_le_bytes());
        out.push(bit);
        out.extend_from_slice(&at.to_le_bytes());
        out.push(u8::from(bit == 1));
        put_str(&mut out, name);
        put_str(&mut out, display);
        put_str(&mut out, "desc");
    }
    out
}

fn serve(mut stream: UnixStream, writes: bool) {
    let Ok((frame::HELLO, _)) = ipc::read_frame(&mut stream) else {
        return;
    };
    let mut welcome = vec![ipc::welcome::OK];
    welcome.extend_from_slice(&SID.to_le_bytes());
    ipc::put_blob(&mut welcome, b"");
    ipc::write_frame(&mut stream, frame::WELCOME, &welcome).unwrap();
    while let Ok((frame::REQUEST, payload)) = ipc::read_frame(&mut stream) {
        let mut f = Fields::new(&payload);
        let id = f.u32().unwrap();
        let _ = (f.u32(), f.u32(), f.u32());
        let (code, body) = match f.u8().unwrap() {
            cmd::USER_STATS => match f.u64().unwrap() {
                DIE => return,
                0 => (status::OK, snapshot(writes, 5, 0)),
                FRIEND => (status::OK, snapshot(false, 77, 1_600_000_000)),
                _ => (status::FAILED, b"private profile".to_vec()),
            },
            cmd::STORE_STATS if !writes => (status::FAILED, b"stats writes are off".to_vec()),
            cmd::STORE_STATS => {
                STORED.lock().unwrap().push(f.rest().to_vec());
                let mut out = 1i32.to_le_bytes().to_vec();
                out.extend_from_slice(&0xC1u32.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes());
                (status::OK, out)
            }
            _ => (status::UNSUPPORTED, Vec::new()),
        };
        let mut out = id.to_le_bytes().to_vec();
        out.push(code);
        out.extend_from_slice(&body);
        ipc::write_frame(&mut stream, frame::RESPONSE, &out).unwrap();
    }
}

fn scripted_daemon(path: &Path, writes: bool) {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || serve(stream, writes));
        }
    });
}

type BoolFn = unsafe extern "C" fn(*mut c_void) -> bool;
type GetI32 = unsafe extern "C" fn(*mut c_void, *const c_char, *mut i32) -> bool;
type GetF32 = unsafe extern "C" fn(*mut c_void, *const c_char, *mut f32) -> bool;
type SetI32 = unsafe extern "C" fn(*mut c_void, *const c_char, i32) -> bool;
type SetF32 = unsafe extern "C" fn(*mut c_void, *const c_char, f32) -> bool;
type NameFn = unsafe extern "C" fn(*mut c_void, *const c_char) -> bool;
type GetAch = unsafe extern "C" fn(*mut c_void, *const c_char, *mut bool, *mut u32) -> bool;
type Attr = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> *const c_char;
type Count = unsafe extern "C" fn(*mut c_void) -> u32;
type Name = unsafe extern "C" fn(*mut c_void, u32) -> *const c_char;
type ReqUser = unsafe extern "C" fn(*mut c_void, u64) -> u64;
type ResetFn = unsafe extern "C" fn(*mut c_void, bool) -> bool;
type UserI32 = unsafe extern "C" fn(*mut c_void, u64, *const c_char, *mut i32) -> bool;

struct Stats<'a> {
    obj: Object,
    pipe: i32,
    lib: &'a Lib,
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn text(p: *const c_char) -> String {
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

impl Stats<'_> {
    fn get_i32(&self, name: &str) -> Option<i32> {
        let mut v = 0;
        let f = self.obj.slot::<GetI32>("GetStatInt32");
        unsafe { f(self.obj.this, c(name).as_ptr(), &mut v) }.then_some(v)
    }

    fn get_f32(&self, name: &str) -> Option<f32> {
        let mut v = 0.0;
        let f = self.obj.slot::<GetF32>("GetStatFloat");
        unsafe { f(self.obj.this, c(name).as_ptr(), &mut v) }.then_some(v)
    }

    fn set_i32(&self, name: &str, v: i32) -> bool {
        let f = self.obj.slot::<SetI32>("SetStatInt32");
        unsafe { f(self.obj.this, c(name).as_ptr(), v) }
    }

    fn set_f32(&self, name: &str, v: f32) -> bool {
        let f = self.obj.slot::<SetF32>("SetStatFloat");
        unsafe { f(self.obj.this, c(name).as_ptr(), v) }
    }

    fn achievement(&self, name: &str) -> Option<(bool, u32)> {
        let (mut done, mut at) = (false, 0);
        let f = self.obj.slot::<GetAch>("GetAchievementAndUnlockTime");
        unsafe { f(self.obj.this, c(name).as_ptr(), &mut done, &mut at) }.then_some((done, at))
    }

    fn call(&self, method: &str, name: &str) -> bool {
        unsafe { self.obj.slot::<NameFn>(method)(self.obj.this, c(name).as_ptr()) }
    }

    fn plain(&self, method: &str) -> bool {
        unsafe { self.obj.slot::<BoolFn>(method)(self.obj.this) }
    }

    fn attr(&self, name: &str, key: &str) -> String {
        let f = self.obj.slot::<Attr>("GetAchievementDisplayAttribute");
        text(unsafe { f(self.obj.this, c(name).as_ptr(), c(key).as_ptr()) })
    }

    /// Waits for callback `id`; returns payload.
    fn wait(&self, id: i32) -> Vec<u8> {
        let get: BGetCallback = self.lib.sym("Steam_BGetCallback");
        let free: FreeLastCallback = self.lib.sym("Steam_FreeLastCallback");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(msg) = next(get, self.pipe) {
                let data =
                    unsafe { std::slice::from_raw_parts(msg.param, msg.param_size as usize) }
                        .to_vec();
                unsafe { free(self.pipe) };
                if { msg.callback } == id {
                    return data;
                }
            }
            assert!(Instant::now() < deadline, "no callback {id}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn received(game: u64, result: i32, steam_id: u64) -> Vec<u8> {
    let mut out = game.to_le_bytes().to_vec();
    out.extend_from_slice(&result.to_le_bytes());
    out.extend_from_slice(&steam_id.to_le_bytes());
    out
}

fn open_stats<'a>(lib: &'a Lib, client: &Object, pipe: i32, version: &'static str) -> Stats<'a> {
    let user = unsafe { client.slot::<ConnectUser>("ConnectToGlobalUser")(client.this, pipe) };
    assert!(user > 0);
    let v = c(version);
    let get = client.slot::<GetIface>("GetISteamUserStats");
    let this = unsafe { get(client.this, user, pipe, v.as_ptr()) };
    assert!(!this.is_null());
    Stats {
        obj: Object { this, version },
        pipe,
        lib,
    }
}

#[test]
fn stats_reads_writes_and_daemon_down() {
    let dir = std::env::temp_dir();
    let id = std::process::id();
    let writer = dir.join(format!("aurelia-sw-stats-w-{id}.sock"));
    let reader = dir.join(format!("aurelia-sw-stats-r-{id}.sock"));
    scripted_daemon(&writer, true);
    scripted_daemon(&reader, false);
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var(ipc::SOCKET_ENV, &writer);
        std::env::set_var("SteamAppId", "480");
    }
    let lib = Lib::open();
    let create: CreateInterface = lib.sym("CreateInterface");
    let v = c("SteamClient020");
    let this = unsafe { create(v.as_ptr(), std::ptr::null_mut()) };
    let client = Object {
        this,
        version: "SteamClient020",
    };
    let pipe = unsafe { client.slot::<CreatePipe>("CreateSteamPipe")(this) };

    // Writes on.
    let s = open_stats(&lib, &client, pipe, "STEAMUSERSTATS_INTERFACE_VERSION012");
    assert_eq!(s.wait(1101), received(480, 1, SID), "loads by itself");
    assert_eq!(s.get_i32("Kills"), Some(5));
    assert!(s.plain("RequestCurrentStats"));
    assert_eq!(s.wait(1101), received(480, 1, SID));
    assert_eq!(s.get_f32("Feet"), Some(1.5));
    assert_eq!(s.get_i32("Feet"), None, "wrong type");
    assert_eq!(s.achievement("ACH_A"), Some((false, 0)));
    assert_eq!(s.attr("ACH_A", "name"), "First");
    assert_eq!(s.attr("ACH_B", "hidden"), "1");
    assert_eq!(s.attr("ACH_Z", "name"), "");
    let count = unsafe { s.obj.slot::<Count>("GetNumAchievements")(s.obj.this) };
    assert_eq!(count, 2);
    let second = unsafe { s.obj.slot::<Name>("GetAchievementName")(s.obj.this, 1) };
    assert_eq!(text(second), "ACH_B");

    assert!(s.set_i32("Kills", 9));
    assert!(s.set_f32("Feet", 2.5));
    assert!(s.call("SetAchievement", "ACH_A"));
    assert_eq!(s.achievement("ACH_A").map(|a| a.0), Some(true));
    assert!(s.plain("StoreStats"));
    let mut stored = received(480, 1, 0);
    stored.truncate(12);
    assert_eq!(s.wait(1102), stored);
    let unlocked = s.wait(1103);
    assert_eq!(unlocked.len(), 148);
    assert_eq!(&unlocked[9..15], b"ACH_A\0");
    let sent = STORED.lock().unwrap().clone();
    assert_eq!(
        sent,
        vec![ipc::store_payload(
            0xC0,
            false,
            &[(1, 9), (2, 2.5f32.to_bits()), (4, 1)]
        )]
    );
    let reset = s.obj.slot::<ResetFn>("ResetAllStats");
    assert!(!unsafe { reset(s.obj.this, true) }, "never wipes");

    // Other users.
    let req = s.obj.slot::<ReqUser>("RequestUserStats");
    let call = unsafe { req(s.obj.this, FRIEND) };
    assert_ne!(call, 0);
    let done = s.wait(SteamApiCallCompleted::ID);
    assert_eq!(&done[..8], &call.to_ne_bytes());
    let get_result: GetApiCallResult = lib.sym("Steam_GetAPICallResult");
    let mut out = [0u8; 20];
    let mut failed = true;
    assert!(unsafe { get_result(pipe, call, out.as_mut_ptr().cast(), 20, 1101, &mut failed) });
    assert_eq!((out.to_vec(), failed), (received(480, 1, FRIEND), false));
    let user_stat = s.obj.slot::<UserI32>("GetUserStatInt32");
    let mut kills = 0;
    assert!(unsafe { user_stat(s.obj.this, FRIEND, c("Kills").as_ptr(), &mut kills) });
    assert_eq!(kills, 77);
    assert!(!unsafe { user_stat(s.obj.this, 42, c("Kills").as_ptr(), &mut kills) });

    // Version 013 has no RequestCurrentStats.
    let user13 = {
        let v = c("STEAMUSERSTATS_INTERFACE_VERSION013");
        let get = client.slot::<GetIface>("GetISteamUserStats");
        let connect = client.slot::<ConnectUser>("ConnectToGlobalUser");
        let user = unsafe { connect(this, pipe) };
        unsafe { get(this, user, pipe, v.as_ptr()) }
    };
    assert!(!user13.is_null());
    assert_eq!(s.wait(1101), received(480, 1, SID));

    // Daemon dies.
    assert_ne!(unsafe { req(s.obj.this, DIE) }, 0);
    s.wait(SteamApiCallCompleted::ID);
    assert_eq!(s.get_i32("Kills"), None);
    assert!(!s.set_i32("Kills", 1));
    assert!(!s.plain("StoreStats"));
    assert!(!s.plain("RequestCurrentStats"));
    assert_eq!(s.achievement("ACH_A"), None);
    assert!(!unsafe { user_stat(s.obj.this, FRIEND, c("Kills").as_ptr(), &mut kills) });

    // Writes off.
    unsafe { std::env::set_var(ipc::SOCKET_ENV, &reader) };
    let s = open_stats(&lib, &client, pipe, "STEAMUSERSTATS_INTERFACE_VERSION011");
    assert!(s.plain("RequestCurrentStats"));
    assert_eq!(s.wait(1101), received(480, 1, SID));
    assert_eq!(s.get_i32("Kills"), Some(5));
    assert!(!s.set_i32("Kills", 9));
    assert!(!s.call("SetAchievement", "ACH_A"));
    assert!(!s.plain("StoreStats"));
    assert_eq!(s.get_i32("Kills"), Some(5));
    assert_eq!(STORED.lock().unwrap().len(), 1, "nothing new sent");

    let _ = std::fs::remove_file(&writer);
    let _ = std::fs::remove_file(&reader);
}
