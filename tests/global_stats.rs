//! Global stats, rarity, icons, leaderboards.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::{CString, c_char, c_void};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use aureliaworks_abi::SteamApiCallCompleted;
use common::*;
use steamclient::ipc::{self, Fields, cmd, frame, status};

const SID: u64 = 76_561_197_960_287_930;
const BOARD: i32 = 77;

/// Uploads the fake daemon saw.
static UPLOADS: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

fn put_i32s(out: &mut Vec<u8>, values: &[i32]) {
    for v in values {
        out.extend_from_slice(&v.to_le_bytes());
    }
}

/// Kills (int), Feet (float), ACH_A, ACH_B.
fn snapshot() -> Vec<u8> {
    let mut out = 1i32.to_le_bytes().to_vec();
    out.extend_from_slice(&0u32.to_le_bytes());
    out.push(0);
    out.extend_from_slice(&2u32.to_le_bytes());
    for (id, kind, name) in [(1u32, 1u8, "Kills"), (2, 2, "Feet")] {
        out.extend_from_slice(&id.to_le_bytes());
        out.push(kind);
        out.extend_from_slice(&0u32.to_le_bytes());
        ipc::put_blob(&mut out, name.as_bytes());
    }
    out.extend_from_slice(&2u32.to_le_bytes());
    for (bit, at, name) in [(0u8, 1_600_000_000u32, "ACH_A"), (1, 0, "ACH_B")] {
        out.extend_from_slice(&4u32.to_le_bytes());
        out.push(bit);
        out.extend_from_slice(&at.to_le_bytes());
        out.push(0);
        for text in [name, name, ""] {
            ipc::put_blob(&mut out, text.as_bytes());
        }
    }
    out
}

fn global_body() -> Vec<u8> {
    let mut out = Vec::new();
    put_i32s(&mut out, &[1, 100, 2]);
    for (day, kills, feet) in [(99u32, 40i64, 1.5f64), (100, 50, 2.5)] {
        out.extend_from_slice(&day.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&kills.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&feet.to_bits().to_le_bytes());
    }
    out
}

fn percents_body() -> Vec<u8> {
    let mut out = 2u32.to_le_bytes().to_vec();
    for (name, p) in [("ACH_B", 5.0f32), ("ACH_A", 60.0)] {
        ipc::put_blob(&mut out, name.as_bytes());
        out.extend_from_slice(&p.to_bits().to_le_bytes());
    }
    out
}

fn answer(command: u8, f: &mut Fields) -> (u8, Vec<u8>) {
    match command {
        cmd::USER_STATS => (status::OK, snapshot()),
        cmd::GLOBAL_STATS => (status::OK, global_body()),
        cmd::ACHIEVEMENT_PERCENTS => (status::OK, percents_body()),
        cmd::ACHIEVEMENT_ICON => {
            let achieved = f.u8().unwrap() != 0;
            if f.blob().unwrap() != b"ACH_A" || !achieved {
                return (status::FAILED, b"no icon".to_vec());
            }
            let mut out = 1u32.to_le_bytes().to_vec();
            out.extend_from_slice(&1u32.to_le_bytes());
            out.extend_from_slice(&[9, 8, 7, 6]);
            (status::OK, out)
        }
        cmd::LEADERBOARD_FIND => {
            let create = f.u8().unwrap();
            let _ = (f.u32(), f.u32());
            let name = f.blob().unwrap().to_vec();
            if name != b"Best" {
                let mut out = Vec::new();
                put_i32s(&mut out, &[1, 0, 0, 0, 0]);
                ipc::put_blob(&mut out, &name);
                return (status::OK, out);
            }
            let mut out = Vec::new();
            put_i32s(&mut out, &[1, BOARD, 3, 2, i32::from(create)]);
            ipc::put_blob(&mut out, &name);
            (status::OK, out)
        }
        cmd::LEADERBOARD_ENTRIES => {
            let (board, request) = (f.u32().unwrap(), f.u32().unwrap());
            assert_eq!(board as i32, BOARD);
            let users = {
                let _ = (f.u32(), f.u32());
                let n = f.u32().unwrap();
                (0..n).map(|_| f.u64().unwrap()).collect::<Vec<_>>()
            };
            let ids = if request == 3 {
                users
            } else {
                vec![SID, SID + 1]
            };
            let mut out = Vec::new();
            put_i32s(&mut out, &[1, 9]);
            out.extend_from_slice(&(ids.len() as u32).to_le_bytes());
            for (i, id) in ids.iter().enumerate() {
                out.extend_from_slice(&id.to_le_bytes());
                put_i32s(&mut out, &[i as i32 + 1, 1000 - i as i32]);
                out.extend_from_slice(&5u64.to_le_bytes());
                ipc::put_blob(&mut out, &[4, 0, 0, 0, 2, 0, 0, 0]);
            }
            (status::OK, out)
        }
        cmd::LEADERBOARD_UPLOAD => {
            UPLOADS.lock().unwrap().push(f.rest().to_vec());
            let mut out = Vec::new();
            put_i32s(&mut out, &[1, 10]);
            out.push(1);
            put_i32s(&mut out, &[3, 7]);
            (status::OK, out)
        }
        _ => (status::UNSUPPORTED, Vec::new()),
    }
}

fn serve(mut stream: UnixStream) {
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
        let command = f.u8().unwrap();
        if command == cmd::GLOBAL_STATS && f.u32() == Some(13) {
            return;
        }
        let (code, body) = answer(command, &mut f);
        let mut out = id.to_le_bytes().to_vec();
        out.push(code);
        out.extend_from_slice(&body);
        ipc::write_frame(&mut stream, frame::RESPONSE, &out).unwrap();
    }
}

fn scripted_daemon(path: &Path) {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || serve(stream));
        }
    });
}

type BoolFn = unsafe extern "C" fn(*mut c_void) -> bool;
type NameCall = unsafe extern "C" fn(*mut c_void, *const c_char) -> u64;
type FindOrCreate = unsafe extern "C" fn(*mut c_void, *const c_char, i32, i32) -> u64;
type BoardInt = unsafe extern "C" fn(*mut c_void, u64) -> i32;
type BoardName = unsafe extern "C" fn(*mut c_void, u64) -> *const c_char;
type Download = unsafe extern "C" fn(*mut c_void, u64, i32, i32, i32) -> u64;
type ForUsers = unsafe extern "C" fn(*mut c_void, u64, *const u64, i32) -> u64;
type GetEntry = unsafe extern "C" fn(*mut c_void, u64, i32, *mut u8, *mut i32, i32) -> bool;
type Upload = unsafe extern "C" fn(*mut c_void, u64, i32, i32, *const i32, i32) -> u64;
type Upload005 = unsafe extern "C" fn(*mut c_void, u64, i32, *const i32, i32) -> u64;
type IntCall = unsafe extern "C" fn(*mut c_void, i32) -> u64;
type GetI64 = unsafe extern "C" fn(*mut c_void, *const c_char, *mut i64) -> bool;
type GetF64 = unsafe extern "C" fn(*mut c_void, *const c_char, *mut f64) -> bool;
type HistI64 = unsafe extern "C" fn(*mut c_void, *const c_char, *mut i64, u32) -> i32;
type HistF64 = unsafe extern "C" fn(*mut c_void, *const c_char, *mut f64, u32) -> i32;
type Most = unsafe extern "C" fn(*mut c_void, *mut c_char, u32, *mut f32, *mut bool) -> i32;
type NextMost =
    unsafe extern "C" fn(*mut c_void, i32, *mut c_char, u32, *mut f32, *mut bool) -> i32;
type Percent = unsafe extern "C" fn(*mut c_void, *const c_char, *mut f32) -> bool;
type Icon = unsafe extern "C" fn(*mut c_void, *const c_char) -> i32;
type Progress = unsafe extern "C" fn(*mut c_void, *const c_char, u32, u32) -> bool;

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

struct Stats<'a> {
    obj: Object,
    pipe: i32,
    lib: &'a Lib,
}

impl Stats<'_> {
    fn slot<T: Copy>(&self, method: &str) -> T {
        self.obj.slot(method)
    }

    /// Waits for callback `id`.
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

    /// Waits for `call`; returns result, failed.
    fn result(&self, call: u64, id: i32, size: usize) -> (Vec<u8>, bool) {
        assert_ne!(call, 0);
        loop {
            let done = self.wait(SteamApiCallCompleted::ID);
            if done[..8] == call.to_ne_bytes() {
                break;
            }
        }
        let get: GetApiCallResult = self.lib.sym("Steam_GetAPICallResult");
        let mut out = vec![0u8; size];
        let mut failed = false;
        let size = size as i32;
        let ok = unsafe {
            get(
                self.pipe,
                call,
                out.as_mut_ptr().cast(),
                size,
                id,
                &mut failed,
            )
        };
        assert!(ok);
        (out, failed)
    }
}

fn open<'a>(lib: &'a Lib, client: &Object, pipe: i32, version: &'static str) -> Stats<'a> {
    let user = unsafe { client.slot::<ConnectUser>("ConnectToGlobalUser")(client.this, pipe) };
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

fn game_result(result: i32) -> Vec<u8> {
    let mut out = 480u64.to_le_bytes().to_vec();
    out.extend_from_slice(&result.to_le_bytes());
    out
}

#[test]
fn global_stats_and_leaderboards() {
    let path = std::env::temp_dir().join(format!("aurelia-sw-global-{}.sock", std::process::id()));
    scripted_daemon(&path);
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var(ipc::SOCKET_ENV, &path);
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
    let s = open(&lib, &client, pipe, "STEAMUSERSTATS_INTERFACE_VERSION012");
    let me = s.obj.this;

    // Global stats need the schema.
    let get_i64 = s.slot::<GetI64>("GetGlobalStatInt64");
    let mut kills = 0i64;
    assert!(!unsafe { get_i64(me, c("Kills").as_ptr(), &mut kills) });
    assert!(unsafe { s.slot::<BoolFn>("RequestCurrentStats")(me) });
    s.wait(1101);
    let call = unsafe { s.slot::<IntCall>("RequestGlobalStats")(me, 7) };
    let (bytes, failed) = s.result(call, 1112, 12);
    assert_eq!((bytes, failed), (game_result(1), false));
    assert!(unsafe { get_i64(me, c("Kills").as_ptr(), &mut kills) });
    assert_eq!(kills, 50, "newest day");
    let mut feet = 0f64;
    let get_f64 = s.slot::<GetF64>("GetGlobalStatDouble");
    assert!(unsafe { get_f64(me, c("Feet").as_ptr(), &mut feet) });
    assert_eq!(feet, 2.5);
    assert!(
        !unsafe { get_f64(me, c("Kills").as_ptr(), &mut feet) },
        "wrong type"
    );
    let mut hist = [0i64; 4];
    let hist_i64 = s.slot::<HistI64>("GetGlobalStatHistoryInt64");
    let n = unsafe { hist_i64(me, c("Kills").as_ptr(), hist.as_mut_ptr(), 32) };
    assert_eq!((n, &hist[..2]), (2, &[50, 40][..]));
    assert_eq!(
        unsafe { hist_i64(me, c("Kills").as_ptr(), hist.as_mut_ptr(), 8) },
        1
    );
    let mut fhist = [0f64; 2];
    let hist_f64 = s.slot::<HistF64>("GetGlobalStatHistoryDouble");
    let n = unsafe { hist_f64(me, c("Feet").as_ptr(), fhist.as_mut_ptr(), 16) };
    assert_eq!((n, fhist), (2, [2.5, 1.5]));

    // Rarity, most achieved first.
    let call = unsafe { s.slot::<AnyCall>("RequestGlobalAchievementPercentages")(me) };
    assert_eq!(s.result(call, 1110, 12), (game_result(1), false));
    let mut name = [0 as c_char; 4];
    let (mut p, mut done) = (0f32, false);
    let most = s.slot::<Most>("GetMostAchievedAchievementInfo");
    let it = unsafe { most(me, name.as_mut_ptr(), 4, &mut p, &mut done) };
    let short: Vec<u8> = name.iter().map(|&b| b as u8).collect();
    assert_eq!((it, short, p, done), (0, b"ACH\0".to_vec(), 60.0, true));
    let next_most = s.slot::<NextMost>("GetNextMostAchievedAchievementInfo");
    let it = unsafe { next_most(me, it, name.as_mut_ptr(), 4, &mut p, &mut done) };
    assert_eq!((it, p, done), (1, 5.0, false));
    assert_eq!(
        unsafe { next_most(me, it, name.as_mut_ptr(), 4, &mut p, &mut done) },
        -1
    );
    let percent = s.slot::<Percent>("GetAchievementAchievedPercent");
    assert!(unsafe { percent(me, c("ACH_B").as_ptr(), &mut p) });
    assert_eq!(p, 5.0);
    assert!(!unsafe { percent(me, c("ACH_Z").as_ptr(), &mut p) });

    // Icons load, then post.
    let icon = s.slot::<Icon>("GetAchievementIcon");
    assert_eq!(unsafe { icon(me, c("ACH_A").as_ptr()) }, 0);
    let fetched = s.wait(1109);
    assert_eq!(fetched.len(), 144);
    assert_eq!(&fetched[8..14], b"ACH_A\0");
    assert_eq!(fetched[136], 1);
    let handle = i32::from_le_bytes(fetched[140..].try_into().unwrap());
    assert!(handle > 0);
    assert_eq!(unsafe { icon(me, c("ACH_A").as_ptr()) }, handle);
    assert_eq!(unsafe { icon(me, c("ACH_B").as_ptr()) }, 0);
    let missing = s.wait(1109);
    assert_eq!((missing[136], &missing[140..]), (0, &[0u8; 4][..]));
    assert_eq!(unsafe { icon(me, c("ACH_Z").as_ptr()) }, 0, "unknown");

    // Progress only for locked ones.
    let progress = s.slot::<Progress>("IndicateAchievementProgress");
    assert!(!unsafe { progress(me, c("ACH_A").as_ptr(), 1, 2) });
    assert!(unsafe { progress(me, c("ACH_B").as_ptr(), 3, 10) });
    let stored = s.wait(1103);
    assert_eq!(&stored[140..], &[3, 0, 0, 0, 10, 0, 0, 0]);

    // Leaderboards.
    let find = s.slot::<NameCall>("FindLeaderboard");
    let (bytes, _) = s.result(unsafe { find(me, c("Nope").as_ptr()) }, 1104, 12);
    assert_eq!(bytes, vec![0; 12], "not found");
    let foc = s.slot::<FindOrCreate>("FindOrCreateLeaderboard");
    let (bytes, failed) = s.result(unsafe { foc(me, c("Best").as_ptr(), 2, 1) }, 1104, 12);
    assert!(!failed);
    let board = u64::from_le_bytes(bytes[..8].try_into().unwrap());
    assert_eq!((board, bytes[8]), (BOARD as u64, 1));
    let name_of = s.slot::<BoardName>("GetLeaderboardName");
    let name = unsafe { std::ffi::CStr::from_ptr(name_of(me, board)) };
    assert_eq!(name.to_str().unwrap(), "Best");
    let count = s.slot::<BoardInt>("GetLeaderboardEntryCount");
    assert_eq!(unsafe { count(me, board) }, 3);
    assert_eq!(
        unsafe { s.slot::<BoardInt>("GetLeaderboardSortMethod")(me, board) },
        2
    );
    assert_eq!(
        unsafe { s.slot::<BoardInt>("GetLeaderboardDisplayType")(me, board) },
        1
    );

    let download = s.slot::<Download>("DownloadLeaderboardEntries");
    let (bytes, _) = s.result(unsafe { download(me, board, 0, 1, 10) }, 1105, 20);
    assert_eq!(&bytes[..8], &board.to_le_bytes());
    let entries = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    assert_eq!(&bytes[16..], &2i32.to_le_bytes());
    assert_eq!(unsafe { count(me, board) }, 9, "Steam's total");
    let get = s.slot::<GetEntry>("GetDownloadedLeaderboardEntry");
    let mut entry = [0xEEu8; 32];
    let mut details = [0i32; 1];
    assert!(unsafe { get(me, entries, 1, entry.as_mut_ptr(), details.as_mut_ptr(), 1) });
    assert_eq!(&entry[..8], &(SID + 1).to_le_bytes());
    assert_eq!(&entry[8..16], &[2, 0, 0, 0, 0xE7, 3, 0, 0]);
    assert_eq!(&entry[16..20], &2i32.to_le_bytes(), "all details counted");
    assert_eq!(&entry[20..28], &5u64.to_le_bytes());
    assert_eq!(&entry[28..], &[0xEE; 4], "28 bytes only");
    assert_eq!(details, [4]);
    assert!(!unsafe { get(me, entries, 2, entry.as_mut_ptr(), details.as_mut_ptr(), 1) });

    let for_users = s.slot::<ForUsers>("DownloadLeaderboardEntriesForUsers");
    let ids = [SID + 5];
    let (bytes, _) = s.result(unsafe { for_users(me, board, ids.as_ptr(), 1) }, 1105, 20);
    let by_user = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    assert_ne!(by_user, entries);
    assert!(unsafe { get(me, by_user, 0, entry.as_mut_ptr(), std::ptr::null_mut(), 0) });
    assert_eq!(&entry[..8], &(SID + 5).to_le_bytes());
    assert_eq!(
        unsafe { for_users(me, board, ids.as_ptr(), 101) },
        0,
        "limit"
    );

    let upload = s.slot::<Upload>("UploadLeaderboardScore");
    let det = [1i32, 2];
    let (bytes, failed) = s.result(
        unsafe { upload(me, board, 2, 500, det.as_ptr(), 2) },
        1106,
        28,
    );
    assert!(!failed);
    assert_eq!(bytes[0], 1);
    assert_eq!(&bytes[4..12], &board.to_le_bytes());
    assert_eq!(&bytes[12..16], &500i32.to_le_bytes());
    assert_eq!(
        (bytes[16], &bytes[20..]),
        (1, &[3, 0, 0, 0, 7, 0, 0, 0][..])
    );
    let mut sent = Vec::new();
    put_i32s(&mut sent, &[BOARD, 2, 500]);
    ipc::put_blob(&mut sent, &[1, 0, 0, 0, 2, 0, 0, 0]);
    assert_eq!(UPLOADS.lock().unwrap().last(), Some(&sent));
    assert_eq!(
        unsafe { upload(me, board, 2, 1, det.as_ptr(), 65) },
        0,
        "limit"
    );

    // Version 005: short entries, no method.
    let old = open(&lib, &client, pipe, "STEAMUSERSTATS_INTERFACE_VERSION005");
    let mut entry = [0xEEu8; 28];
    let get = old.slot::<GetEntry>("GetDownloadedLeaderboardEntry");
    let ptr = entry.as_mut_ptr();
    assert!(unsafe { get(old.obj.this, entries, 0, ptr, std::ptr::null_mut(), 0) });
    assert_eq!(&entry[..8], &SID.to_le_bytes());
    assert_eq!(&entry[20..], &[0xEE; 8], "20 bytes only");
    let upload = old.slot::<Upload005>("UploadLeaderboardScore");
    let call = unsafe { upload(old.obj.this, board, 9, std::ptr::null(), 0) };
    let (bytes, _) = old.result(call, 1106, 28);
    assert_eq!(&bytes[12..16], &9i32.to_le_bytes());
    let mut sent = Vec::new();
    put_i32s(&mut sent, &[BOARD, 1, 9]);
    ipc::put_blob(&mut sent, &[]);
    assert_eq!(UPLOADS.lock().unwrap().last(), Some(&sent), "keep best");

    // Daemon dies: everything fails closed.
    let call = unsafe { s.slot::<IntCall>("RequestGlobalStats")(me, 13) };
    let (bytes, failed) = s.result(call, 1112, 12);
    assert!(failed);
    assert_ne!(bytes[8..12], 1i32.to_le_bytes());
    assert!(!unsafe { get_i64(me, c("Kills").as_ptr(), &mut kills) });
    assert!(!unsafe { percent(me, c("ACH_B").as_ptr(), &mut p) });
    assert_eq!(unsafe { count(me, board) }, 0);
    let get = s.slot::<GetEntry>("GetDownloadedLeaderboardEntry");
    let mut entry = [0u8; 28];
    assert!(!unsafe { get(me, entries, 0, entry.as_mut_ptr(), std::ptr::null_mut(), 0) });
    assert_eq!(unsafe { icon(me, c("ACH_A").as_ptr()) }, 0);
    assert!(!unsafe { progress(me, c("ACH_B").as_ptr(), 1, 2) });

    let _ = std::fs::remove_file(&path);
}
