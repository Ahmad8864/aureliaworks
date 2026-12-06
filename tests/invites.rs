//! Invites and join requests end-to-end.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::{CStr, CString, c_char, c_void};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use common::*;
use steamclient::ipc::{self, Fields, cmd, frame, push, status};

const SID: u64 = 76_561_197_960_287_930;
const FRIEND: u64 = 76_561_197_960_287_931;
const STRANGER: u64 = 13;
/// Invite that triggers join pushes.
const JOIN_ME: u64 = 777;
const DIE: u64 = 666;

/// Requests the fake daemon saw.
static SEEN: Mutex<Vec<(u8, Vec<u8>)>> = Mutex::new(Vec::new());

fn respond(stream: &mut UnixStream, id: u32, code: u8) {
    let mut out = id.to_le_bytes().to_vec();
    out.push(code);
    ipc::write_frame(stream, frame::RESPONSE, &out).unwrap();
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
        let body = f.rest().to_vec();
        SEEN.lock().unwrap().push((command, body.clone()));
        let target = match command {
            cmd::GAME_INVITE => Fields::new(&body).u64().unwrap(),
            cmd::LOBBY_INVITE => Fields::new(&body[8..]).u64().unwrap(),
            _ => {
                respond(&mut stream, id, status::UNSUPPORTED);
                continue;
            }
        };
        match target {
            DIE => return,
            STRANGER => {
                let mut out = id.to_le_bytes().to_vec();
                out.push(status::FAILED);
                out.extend_from_slice(b"not a friend");
                ipc::write_frame(&mut stream, frame::RESPONSE, &out).unwrap();
            }
            JOIN_ME => {
                respond(&mut stream, id, status::OK);
                let mut p = vec![push::JOIN_CONNECT];
                p.extend_from_slice(&FRIEND.to_le_bytes());
                ipc::put_blob(&mut p, b"+connect 10.0.0.1:27015");
                ipc::write_frame(&mut stream, frame::PUSH, &p).unwrap();
                let mut p = vec![push::JOIN_LOBBY];
                p.extend_from_slice(&5u64.to_le_bytes());
                p.extend_from_slice(&FRIEND.to_le_bytes());
                ipc::write_frame(&mut stream, frame::PUSH, &p).unwrap();
            }
            _ => respond(&mut stream, id, status::OK),
        }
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

type InviteGame = unsafe extern "C" fn(*mut c_void, u64, *const c_char) -> bool;
type InviteLobby = unsafe extern "C" fn(*mut c_void, u64, u64) -> bool;

fn iface(client: &Object, getter: &str, user: i32, pipe: i32, version: &'static str) -> Object {
    let v = CString::new(version).unwrap();
    let get = client.slot::<GetIface>(getter);
    let this = unsafe { get(client.this, user, pipe, v.as_ptr()) };
    assert!(!this.is_null(), "{version}");
    Object { this, version }
}

/// Callbacks until `want` arrive.
fn wait(lib: &Lib, pipe: i32, want: usize) -> Vec<(i32, Vec<u8>)> {
    let get: BGetCallback = lib.sym("Steam_BGetCallback");
    let free: FreeLastCallback = lib.sym("Steam_FreeLastCallback");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut got = Vec::new();
    while got.len() < want {
        if let Some(msg) = next(get, pipe) {
            let data =
                unsafe { std::slice::from_raw_parts(msg.param, msg.param_size as usize) }.to_vec();
            got.push(({ msg.callback }, data));
            unsafe { free(pipe) };
        } else {
            assert!(Instant::now() < deadline, "callbacks missing: {got:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    got
}

#[test]
fn invites_and_join_requests() {
    let socket = std::env::temp_dir().join(format!("aurelia-sw-inv-{}.sock", std::process::id()));
    scripted_daemon(&socket);
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var(ipc::SOCKET_ENV, &socket);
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
    let friends = iface(&client, "GetISteamFriends", user, pipe, "SteamFriends017");
    let mm = iface(
        &client,
        "GetISteamMatchmaking",
        user,
        pipe,
        "SteamMatchMaking009",
    );
    let invite = friends.slot::<InviteGame>("InviteUserToGame");
    let lobby_invite = mm.slot::<InviteLobby>("InviteUserToLobby");

    let connect = CString::new("+connect 10.0.0.1:27015").unwrap();
    assert!(unsafe { invite(friends.this, FRIEND, connect.as_ptr()) });
    assert!(!unsafe { invite(friends.this, STRANGER, connect.as_ptr()) });
    assert!(unsafe { lobby_invite(mm.this, 5, FRIEND) });
    let mut want = FRIEND.to_le_bytes().to_vec();
    ipc::put_blob(&mut want, connect.as_bytes());
    let mut lobby = 5u64.to_le_bytes().to_vec();
    lobby.extend_from_slice(&FRIEND.to_le_bytes());
    let seen = SEEN.lock().unwrap().clone();
    assert_eq!(seen[0], (cmd::GAME_INVITE, want));
    assert_eq!(seen[2], (cmd::LOBBY_INVITE, lobby));

    // The user picked "join".
    assert!(unsafe { invite(friends.this, JOIN_ME, connect.as_ptr()) });
    let got = wait(&lib, pipe, 2);
    assert_eq!(got[0].0, 337);
    assert_eq!(got[0].1.len(), 264);
    assert_eq!(&got[0].1[..8], &FRIEND.to_le_bytes());
    let text = CStr::from_bytes_until_nul(&got[0].1[8..]).unwrap();
    assert_eq!(text.to_str(), Ok("+connect 10.0.0.1:27015"));
    assert_eq!(got[1].0, 333);
    assert_eq!(&got[1].1[..8], &5u64.to_le_bytes());
    assert_eq!(&got[1].1[8..], &FRIEND.to_le_bytes());

    // Daemon dies.
    assert!(!unsafe { invite(friends.this, DIE, connect.as_ptr()) });
    assert!(!unsafe { invite(friends.this, FRIEND, connect.as_ptr()) });
    assert!(!unsafe { lobby_invite(mm.this, 5, FRIEND) });
    let _ = std::fs::remove_file(&socket);
}
