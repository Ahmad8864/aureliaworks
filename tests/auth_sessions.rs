//! Peer auth sessions, loaded library.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::{CString, c_int, c_void};
use std::time::{Duration, Instant};

use common::*;
use steamclient::ipc::{self, Fields, cmd, status};

const SID: u64 = 76_561_197_960_287_930;
const PEER: u64 = SID + 1;
/// Daemon says: wrong game.
const MISMATCH_PEER: u64 = SID + 2;
/// Old daemon without the command.
const OLD_PEER: u64 = SID + 3;

type BeginFn = unsafe extern "C" fn(*mut c_void, *const c_void, c_int, u64) -> u32;
type EndFn = unsafe extern "C" fn(*mut c_void, u64);
type LicenseFn = unsafe extern "C" fn(*mut c_void, u64, u32) -> u32;

fn begun(result: u32, handle: u32, dlcs: &[u32]) -> Vec<u8> {
    let mut out = result.to_le_bytes().to_vec();
    out.extend_from_slice(&handle.to_le_bytes());
    out.push(1);
    out.extend_from_slice(&(dlcs.len() as u32).to_le_bytes());
    for d in dlcs {
        out.extend_from_slice(&d.to_le_bytes());
    }
    out
}

fn answer(_app: u32, command: u8, body: &[u8]) -> (u8, Vec<u8>) {
    let mut f = Fields::new(body);
    match command {
        cmd::BEGIN_AUTH_SESSION => match (f.u64(), f.blob()) {
            (Some(PEER), Some(b"ticket")) => (status::OK, begun(0, 41, &[1001])),
            (Some(MISMATCH_PEER), Some(_)) => (status::OK, begun(4, 0, &[])),
            (Some(OLD_PEER), _) => (status::UNSUPPORTED, b"unknown command".to_vec()),
            _ => (status::MALFORMED, Vec::new()),
        },
        cmd::END_AUTH_SESSION => (status::OK, vec![1]),
        _ => (status::UNSUPPORTED, Vec::new()),
    }
}

/// Callbacks with `id` seen within `wait`.
fn collect(lib: &Lib, pipe: i32, id: c_int, wait: Duration) -> Vec<Vec<u8>> {
    let get: BGetCallback = lib.sym("Steam_BGetCallback");
    let free: FreeLastCallback = lib.sym("Steam_FreeLastCallback");
    let deadline = Instant::now() + wait;
    let mut found = Vec::new();
    while Instant::now() < deadline {
        if let Some(msg) = next(get, pipe) {
            let data =
                unsafe { std::slice::from_raw_parts(msg.param, msg.param_size as usize).to_vec() };
            unsafe { free(pipe) };
            if { msg.callback } == id {
                found.push(data);
            }
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    found
}

#[test]
fn begin_license_and_end() {
    let path = std::env::temp_dir().join(format!("aurelia-sw-peer-{}.sock", std::process::id()));
    fake_daemon_answering(&path, ipc::welcome::OK, SID, answer);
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
    let uv = CString::new("SteamUser021").unwrap();
    let get_user = client.slot::<GetIface>("GetISteamUser");
    let steam_user = Object {
        this: unsafe { get_user(this, user, pipe, uv.as_ptr()) },
        version: "SteamUser021",
    };
    let begin = steam_user.slot::<BeginFn>("BeginAuthSession");
    let end = steam_user.slot::<EndFn>("EndAuthSession");
    let license = steam_user.slot::<LicenseFn>("UserHasLicenseForApp");
    let me = steam_user.this;
    let ticket = b"ticket";
    let call = |peer: u64| unsafe { begin(me, ticket.as_ptr().cast(), 6, peer) };

    assert_eq!(unsafe { license(me, PEER, 480) }, 2);
    assert_eq!(call(PEER), 0);
    let verdicts = collect(&lib, pipe, 143, Duration::from_millis(300));
    assert_eq!(verdicts.len(), 1);
    assert_eq!(&verdicts[0][..8], &PEER.to_le_bytes());
    assert_eq!(&verdicts[0][8..12], &0u32.to_le_bytes());
    assert_eq!(&verdicts[0][12..], &PEER.to_le_bytes());

    assert_eq!(call(PEER), 2, "duplicate");
    assert_eq!(unsafe { license(me, PEER, 480) }, 0);
    assert_eq!(unsafe { license(me, PEER, 1001) }, 0);
    assert_eq!(unsafe { license(me, PEER, 1002) }, 1);

    // Refusals begin nothing, post nothing.
    assert_eq!(call(MISMATCH_PEER), 4);
    assert_eq!(call(OLD_PEER), 1);
    assert_eq!(unsafe { license(me, MISMATCH_PEER, 480) }, 2);
    assert_eq!(unsafe { license(me, OLD_PEER, 480) }, 2);
    assert!(collect(&lib, pipe, 143, Duration::from_millis(100)).is_empty());

    unsafe { end(me, PEER) };
    assert_eq!(unsafe { license(me, PEER, 480) }, 2);
    assert_eq!(call(PEER), 0, "begins again after end");
}
