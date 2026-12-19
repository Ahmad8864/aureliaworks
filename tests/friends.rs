//! Friends calls through the loaded library.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use steamclient::ipc::{self, Fields, cmd, frame, status};

const SID: u64 = 76_561_197_960_287_930;
const PAL: u64 = SID + 1;
const ASKER: u64 = SID + 2;

/// What the game sent us.
#[derive(Default)]
struct Seen {
    presence: Vec<Vec<(String, String)>>,
    urls: Vec<String>,
    /// Status push sent once.
    pushed: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SteamIdRet([u8; 8]);

type StrFn = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type IntFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type CountFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type ByIndexFn = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> SteamIdRet;
type NameFn = unsafe extern "C" fn(*mut c_void, u64) -> *const c_char;
type IdIntFn = unsafe extern "C" fn(*mut c_void, u64) -> c_int;
type GameFn = unsafe extern "C" fn(*mut c_void, u64, *mut c_void) -> bool;
type SetRpFn = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> bool;
type GetRpFn = unsafe extern "C" fn(*mut c_void, u64, *const c_char) -> *const c_char;
type IdFn = unsafe extern "C" fn(*mut c_void, u64);
type StoreFn = unsafe extern "C" fn(*mut c_void, u32, c_int);

fn friends_body() -> Vec<u8> {
    let mut out = Vec::new();
    ipc::put_blob(&mut out, b"Me");
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    for (id, rel, state, app, name) in [(PAL, 3u32, 3u32, 480u32, "Pal"), (ASKER, 2, 1, 0, "Asker")]
    {
        out.extend_from_slice(&id.to_le_bytes());
        for v in [rel, state, app] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        ipc::put_blob(&mut out, name.as_bytes());
    }
    out
}

fn serve(mut stream: UnixStream, seen: Arc<Mutex<Seen>>) {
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
        let (_app, _pipe, _user) = (f.u32(), f.u32(), f.u32());
        let command = f.u8().unwrap();
        let body = f.rest();
        let (code, reply) = match command {
            cmd::FRIENDS => (status::OK, friends_body()),
            cmd::SET_RICH_PRESENCE => {
                seen.lock()
                    .unwrap()
                    .presence
                    .push(ipc::parse_pairs(body).unwrap());
                (status::OK, Vec::new())
            }
            cmd::FRIEND_RICH_PRESENCE => {
                let pairs = vec![("status".to_string(), "In lobby".to_string())];
                (status::OK, ipc::pairs_payload(&pairs))
            }
            cmd::OPEN_URL => {
                let url = Fields::new(body).blob().unwrap().to_vec();
                seen.lock()
                    .unwrap()
                    .urls
                    .push(String::from_utf8(url).unwrap());
                (status::OK, vec![1])
            }
            90 => {
                let mut f = Fields::new(body);
                let (who, size) = (f.u64().unwrap(), f.u8().unwrap());
                if who == PAL && size == 2 {
                    let mut out = 2u32.to_le_bytes().to_vec();
                    out.extend_from_slice(&1u32.to_le_bytes());
                    out.extend_from_slice(&[1, 2, 3, 255, 4, 5, 6, 255]);
                    (status::OK, out)
                } else {
                    (status::FAILED, b"no avatar".to_vec())
                }
            }
            _ => (status::UNSUPPORTED, Vec::new()),
        };
        let mut out = id.to_le_bytes().to_vec();
        out.push(code);
        out.extend_from_slice(&reply);
        ipc::write_frame(&mut stream, frame::RESPONSE, &out).unwrap();
        // Refetches after the push; push once.
        if command == cmd::FRIENDS && !std::mem::replace(&mut seen.lock().unwrap().pushed, true) {
            // Pal changed status.
            let mut change = vec![100];
            change.extend_from_slice(&PAL.to_le_bytes());
            change.extend_from_slice(&2u32.to_le_bytes());
            ipc::write_frame(&mut stream, frame::PUSH, &change).unwrap();
        }
    }
}

fn daemon(path: &Path) -> Arc<Mutex<Seen>> {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let shared = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let shared = Arc::clone(&shared);
            std::thread::spawn(move || serve(stream, shared));
        }
    });
    seen
}

fn text(ptr: *const c_char) -> String {
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

/// Waits until `check` holds.
fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

type ImageSizeFn = unsafe extern "C" fn(*mut c_void, i32, *mut u32, *mut u32) -> bool;
type ImageRgbaFn = unsafe extern "C" fn(*mut c_void, i32, *mut u8, i32) -> bool;

#[test]
fn roster_presence_and_overlay() {
    let path = std::env::temp_dir().join(format!("aurelia-sw-friends-{}.sock", std::process::id()));
    let seen = daemon(&path);
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var(ipc::SOCKET_ENV, &path);
        std::env::set_var("SteamAppId", "480");
    }
    let lib = Lib::open();
    let create: CreateInterface = lib.sym("CreateInterface");
    let v = CString::new("SteamClient020").unwrap();
    let this = unsafe { create(v.as_ptr(), std::ptr::null_mut()) };
    let client = Object {
        this,
        version: "SteamClient020",
    };
    let pipe = unsafe { client.slot::<CreatePipe>("CreateSteamPipe")(this) };
    let user = unsafe { client.slot::<ConnectUser>("ConnectToGlobalUser")(this, pipe) };
    assert!(user > 0);
    let fv = CString::new("SteamFriends017").unwrap();
    let get = client.slot::<GetIface>("GetISteamFriends");
    let fr = Object {
        this: unsafe { get(this, user, pipe, fv.as_ptr()) },
        version: "SteamFriends017",
    };
    assert!(!fr.this.is_null());

    unsafe {
        assert_eq!(text(fr.slot::<StrFn>("GetPersonaName")(fr.this)), "Me");
        assert_eq!(fr.slot::<IntFn>("GetPersonaState")(fr.this), 1);
        let count = fr.slot::<CountFn>("GetFriendCount");
        assert_eq!(count(fr.this, 0x04), 1);
        assert_eq!(count(fr.this, 0xFFFF), 2);
        let by_index = fr.slot::<ByIndexFn>("GetFriendByIndex");
        assert_eq!(u64::from_le_bytes(by_index(fr.this, 0, 0x04).0), PAL);
        assert_eq!(u64::from_le_bytes(by_index(fr.this, 1, 0xFFFF).0), ASKER);
        assert_eq!(u64::from_le_bytes(by_index(fr.this, 2, 0xFFFF).0), 0);
        assert_eq!(
            text(fr.slot::<NameFn>("GetFriendPersonaName")(fr.this, PAL)),
            "Pal"
        );
        assert_eq!(
            fr.slot::<IdIntFn>("GetFriendRelationship")(fr.this, ASKER),
            2
        );
        assert_eq!(fr.slot::<IdIntFn>("GetFriendPersonaState")(fr.this, PAL), 3);
        let mut info = [0u8; 24];
        assert!(fr.slot::<GameFn>("GetFriendGamePlayed")(
            fr.this,
            PAL,
            info.as_mut_ptr().cast()
        ));
        assert_eq!(&info[..8], &480u64.to_le_bytes());
        assert!(!fr.slot::<GameFn>("GetFriendGamePlayed")(
            fr.this,
            ASKER,
            info.as_mut_ptr().cast()
        ));

        // Own presence: changes only.
        let set = fr.slot::<SetRpFn>("SetRichPresence");
        assert!(set(fr.this, c"status".as_ptr(), c"Menu".as_ptr()));
        assert!(set(fr.this, c"status".as_ptr(), c"Menu".as_ptr()));
        assert!(set(fr.this, c"steam_display".as_ptr(), c"#Menu".as_ptr()));
        let long = CString::new("x".repeat(300)).unwrap();
        assert!(!set(fr.this, c"status".as_ptr(), long.as_ptr()));
        let get_rp = fr.slot::<GetRpFn>("GetFriendRichPresence");
        assert_eq!(
            text(get_rp(fr.this, SID, c"steam_display".as_ptr())),
            "#Menu"
        );
        eventually("presence uploads", || {
            seen.lock().unwrap().presence.len() == 2
        });
        let last = seen.lock().unwrap().presence[1].clone();
        assert_eq!(last.len(), 2);
        assert_eq!(last[1], ("steam_display".to_string(), "#Menu".to_string()));

        // Friend presence arrives as callback.
        assert_eq!(text(get_rp(fr.this, PAL, c"status".as_ptr())), "");
        fr.slot::<IdFn>("RequestFriendRichPresence")(fr.this, PAL);
        let get_cb: BGetCallback = lib.sym("Steam_BGetCallback");
        let free_cb: FreeLastCallback = lib.sym("Steam_FreeLastCallback");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut persona = Vec::new();
        let data = loop {
            if let Some(msg) = next(get_cb, pipe) {
                let data = std::slice::from_raw_parts(msg.param, msg.param_size as usize).to_vec();
                free_cb(pipe);
                if { msg.callback } == 304 {
                    persona.push(data.clone());
                }
                if { msg.callback } == 336 {
                    break data;
                }
            }
            assert!(Instant::now() < deadline, "no rich presence update");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(&data[..8], &PAL.to_le_bytes());
        assert_eq!(&data[8..], &480u32.to_le_bytes());
        assert_eq!(text(get_rp(fr.this, PAL, c"status".as_ptr())), "In lobby");

        // Status change pushed by daemon.
        let mut expected = PAL.to_le_bytes().to_vec();
        expected.extend_from_slice(&2u32.to_le_bytes());
        assert_eq!(persona, vec![expected]);

        // Overlay falls back to a browser.
        while next(get_cb, pipe).is_some() {
            free_cb(pipe);
        }
        fr.slot::<StoreFn>("ActivateGameOverlayToStore")(fr.this, 480, 0);
        let mut overlay = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while overlay.len() < 2 {
            assert!(Instant::now() < deadline, "no overlay callbacks");
            let Some(msg) = next(get_cb, pipe) else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            let data = std::slice::from_raw_parts(msg.param, msg.param_size as usize).to_vec();
            free_cb(pipe);
            overlay.push(({ msg.callback }, data[0], data[4..8].to_vec()));
        }
        let app = 480u32.to_le_bytes().to_vec();
        assert_eq!(overlay, vec![(331, 1, app.clone()), (331, 0, app)]);
        eventually("store page opened", || {
            !seen.lock().unwrap().urls.is_empty()
        });
        assert_eq!(
            seen.lock().unwrap().urls[0],
            "https://store.steampowered.com/app/480"
        );

        // Avatar: loading, callback, image.
        let large = fr.slot::<IdIntFn>("GetLargeFriendAvatar");
        assert_eq!(large(fr.this, PAL), -1);
        let deadline = Instant::now() + Duration::from_secs(10);
        let loaded = loop {
            if let Some(msg) = next(get_cb, pipe) {
                let data = std::slice::from_raw_parts(msg.param, msg.param_size as usize).to_vec();
                free_cb(pipe);
                if { msg.callback } == 334 {
                    break data;
                }
            }
            assert!(Instant::now() < deadline, "no avatar callback");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(loaded.len(), 20);
        assert_eq!(&loaded[..8], &PAL.to_le_bytes());
        let handle = i32::from_le_bytes(loaded[8..12].try_into().unwrap());
        assert!(handle > 0);
        assert_eq!(large(fr.this, PAL), handle);
        let uv = CString::new("SteamUtils010").unwrap();
        let get_utils = client.slot::<GetUtils>("GetISteamUtils");
        let utils = Object {
            this: get_utils(this, pipe, uv.as_ptr()),
            version: "SteamUtils010",
        };
        let (mut w, mut h) = (0u32, 0u32);
        assert!(utils.slot::<ImageSizeFn>("GetImageSize")(
            utils.this, handle, &mut w, &mut h
        ));
        assert_eq!((w, h), (2, 1));
        let mut rgba = [0u8; 8];
        let get_rgba = utils.slot::<ImageRgbaFn>("GetImageRGBA");
        assert!(!get_rgba(utils.this, handle, rgba.as_mut_ptr(), 7));
        assert!(get_rgba(utils.this, handle, rgba.as_mut_ptr(), 8));
        assert_eq!(rgba, [1, 2, 3, 255, 4, 5, 6, 255]);
        // Failed fetch: no handle.
        let small = fr.slot::<IdIntFn>("GetSmallFriendAvatar");
        assert_eq!(small(fr.this, PAL), -1);
        eventually("small avatar failed", || small(fr.this, PAL) == 0);
    }
    let _ = std::fs::remove_file(&path);
}
