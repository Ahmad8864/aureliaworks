//! Lobbies through the vtable.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::{CString, c_int, c_void};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::{Duration, Instant};

use common::*;
use steamclient::ipc::{self, Fields, frame, status};

const SID: u64 = 76_561_197_960_287_930;
const LOBBY: u64 = 109_775_240_000_000_001;
const VERSION: &str = "SteamMatchMaking009";

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// Lobby state, daemon wire format.
fn state() -> Vec<u8> {
    let mut out = Vec::new();
    put_u64(&mut out, LOBBY);
    put_u64(&mut out, SID);
    for v in [4i32, 2, 0, 1] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&1u32.to_le_bytes());
    ipc::put_blob(&mut out, b"mode");
    ipc::put_blob(&mut out, b"ctf");
    out.extend_from_slice(&1u32.to_le_bytes());
    put_u64(&mut out, SID);
    ipc::put_blob(&mut out, b"Me");
    out.extend_from_slice(&0u32.to_le_bytes());
    out
}

fn serve(mut stream: UnixStream) {
    let Ok((frame::HELLO, _)) = ipc::read_frame(&mut stream) else {
        return;
    };
    let mut welcome = vec![ipc::welcome::OK];
    put_u64(&mut welcome, SID);
    ipc::put_blob(&mut welcome, b"");
    ipc::write_frame(&mut stream, frame::WELCOME, &welcome).unwrap();
    while let Ok((frame::REQUEST, payload)) = ipc::read_frame(&mut stream) {
        let mut f = Fields::new(&payload);
        let id = f.u32().unwrap();
        let (_app, _pipe, _user) = (f.u32(), f.u32(), f.u32());
        let body = match f.u8().unwrap() {
            60 => {
                let mut out = 1i32.to_le_bytes().to_vec();
                put_u64(&mut out, LOBBY);
                out
            }
            61 => [1i32.to_le_bytes().to_vec(), state()].concat(),
            62 => [
                1i32.to_le_bytes().to_vec(),
                1u32.to_le_bytes().to_vec(),
                state(),
            ]
            .concat(),
            65 => {
                // Steam echoes chat back.
                let mut push = vec![63];
                put_u64(&mut push, LOBBY);
                put_u64(&mut push, SID);
                push.extend_from_slice(&f.rest()[8..]);
                ipc::write_frame(&mut stream, frame::PUSH, &push).unwrap();
                Vec::new()
            }
            _ => Vec::new(),
        };
        let mut out = id.to_le_bytes().to_vec();
        out.push(status::OK);
        out.extend_from_slice(&body);
        ipc::write_frame(&mut stream, frame::RESPONSE, &out).unwrap();
    }
}

fn lobby_daemon(path: &Path) {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || serve(stream));
        }
    });
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SteamIdRet([u8; 8]);

type CallFn = unsafe extern "C" fn(*mut c_void) -> u64;
type CreateFn = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> u64;
type JoinFn = unsafe extern "C" fn(*mut c_void, u64) -> u64;
type IndexFn = unsafe extern "C" fn(*mut c_void, c_int) -> SteamIdRet;
type OwnerFn = unsafe extern "C" fn(*mut c_void, u64) -> SteamIdRet;
type CountFn = unsafe extern "C" fn(*mut c_void, u64) -> c_int;
type ChatFn = unsafe extern "C" fn(*mut c_void, u64, *const c_void, c_int) -> bool;
type EntryFn = unsafe extern "C" fn(
    *mut c_void,
    u64,
    c_int,
    *mut SteamIdRet,
    *mut c_void,
    c_int,
    *mut c_int,
) -> c_int;

/// Callback ids seen until `want` arrives.
fn wait_for(get: BGetCallback, free: FreeLastCallback, pipe: i32, want: i32) -> Vec<i32> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen = Vec::new();
    while !seen.contains(&want) && Instant::now() < deadline {
        while let Some(msg) = next(get, pipe) {
            seen.push(msg.callback);
            unsafe { free(pipe) };
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    seen
}

#[test]
fn create_join_list_and_chat() {
    let socket = std::env::temp_dir().join(format!("aurelia-sw-mm-{}.sock", std::process::id()));
    lobby_daemon(&socket);
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var(ipc::SOCKET_ENV, &socket);
        std::env::set_var("SteamAppId", "480");
    }
    let lib = Lib::open();
    let create_iface: CreateInterface = lib.sym("CreateInterface");
    let get: BGetCallback = lib.sym("Steam_BGetCallback");
    let free: FreeLastCallback = lib.sym("Steam_FreeLastCallback");
    let result: GetApiCallResult = lib.sym("Steam_GetAPICallResult");
    let v = CString::new("SteamClient020").unwrap();
    let client = Object {
        this: unsafe { create_iface(v.as_ptr(), std::ptr::null_mut()) },
        version: "SteamClient020",
    };
    let pipe = unsafe { client.slot::<CreatePipe>("CreateSteamPipe")(client.this) };
    let user = unsafe { client.slot::<ConnectUser>("ConnectToGlobalUser")(client.this, pipe) };
    let version = CString::new(VERSION).unwrap();
    let get_mm = client.slot::<GetIface>("GetISteamMatchmaking");
    let this = unsafe { get_mm(client.this, user, pipe, version.as_ptr()) };
    assert!(!this.is_null());
    let mm = Object {
        this,
        version: VERSION,
    };

    let call = unsafe { mm.slot::<CreateFn>("CreateLobby")(this, 2, 4) };
    assert_ne!(call, 0);
    let seen = wait_for(get, free, pipe, 504);
    assert!(seen.contains(&703) && seen.contains(&504), "{seen:?}");
    let mut created = [0u8; 12];
    let mut failed = true;
    let ok = unsafe {
        result(
            pipe,
            call,
            created.as_mut_ptr().cast(),
            12,
            513,
            &mut failed,
        )
    };
    assert!(ok && !failed);
    assert_eq!(&created[..4], &1i32.to_le_bytes());
    assert_eq!(&created[4..], &LOBBY.to_le_bytes());
    let owner = unsafe { mm.slot::<OwnerFn>("GetLobbyOwner")(this, LOBBY) };
    assert_eq!(owner, SteamIdRet(SID.to_le_bytes()));
    assert_eq!(
        unsafe { mm.slot::<CountFn>("GetNumLobbyMembers")(this, LOBBY) },
        1
    );

    let list = unsafe { mm.slot::<CallFn>("RequestLobbyList")(this) };
    wait_for(get, free, pipe, 703);
    let mut matched = [0u8; 4];
    let ok = unsafe { result(pipe, list, matched.as_mut_ptr().cast(), 4, 510, &mut failed) };
    assert!(ok && !failed);
    assert_eq!(u32::from_le_bytes(matched), 1);
    let first = unsafe { mm.slot::<IndexFn>("GetLobbyByIndex")(this, 0) };
    assert_eq!(first, SteamIdRet(LOBBY.to_le_bytes()));

    let join = unsafe { mm.slot::<JoinFn>("JoinLobby")(this, LOBBY) };
    wait_for(get, free, pipe, 703);
    let mut enter = [0u8; 20];
    let ok = unsafe { result(pipe, join, enter.as_mut_ptr().cast(), 20, 504, &mut failed) };
    assert!(ok && !failed);
    assert_eq!(&enter[16..], &1i32.to_le_bytes());

    let msg = b"gg";
    assert!(unsafe { mm.slot::<ChatFn>("SendLobbyChatMsg")(this, LOBBY, msg.as_ptr().cast(), 2) });
    let seen = wait_for(get, free, pipe, 507);
    assert!(seen.contains(&507), "{seen:?}");
    let mut from = SteamIdRet([0; 8]);
    let mut out = [0u8; 8];
    let mut kind = 0;
    let n = unsafe {
        mm.slot::<EntryFn>("GetLobbyChatEntry")(
            this,
            LOBBY,
            0,
            &mut from,
            out.as_mut_ptr().cast(),
            8,
            &mut kind,
        )
    };
    assert_eq!((n, &out[..2], kind), (2, &msg[..], 1));
    assert_eq!(from, SteamIdRet(SID.to_le_bytes()));
    let _ = std::fs::remove_file(&socket);
}
