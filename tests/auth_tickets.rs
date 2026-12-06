//! Auth tickets through the loaded library.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::{CString, c_char, c_int, c_void};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use steamclient::ipc::{self, Fields, cmd, frame, push, status, ticket_kind};

const SID: u64 = 76_561_197_960_287_930;
const SESSION_HANDLE: u32 = 11;
const WEB_HANDLE: u32 = 12;

type SessionFn =
    unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, *mut u32, *const c_void) -> u32;
type WebApiFn = unsafe extern "C" fn(*mut c_void, *const c_char) -> u32;
type CancelFn = unsafe extern "C" fn(*mut c_void, u32);

fn auth_ticket(handle: u32, acknowledged: bool, ticket: &[u8]) -> Vec<u8> {
    let mut out = handle.to_le_bytes().to_vec();
    out.extend_from_slice(&0xC0FFEEu32.to_le_bytes());
    out.push(u8::from(acknowledged));
    ipc::put_blob(&mut out, ticket);
    out
}

fn verdict(handle: u32, response: u32) -> Vec<u8> {
    let mut out = vec![push::TICKET_AUTH];
    out.extend_from_slice(&handle.to_le_bytes());
    for v in [SID + 5, SID, 480] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for v in [0xC0FFEEu32, 1, response] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn serve(mut stream: UnixStream, cancelled: Arc<Mutex<Vec<u32>>>) {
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
        let (code, body, after) = match command {
            cmd::CREATE_AUTH_TICKET => match (f.u8(), f.blob()) {
                (Some(ticket_kind::SESSION), _) => (
                    status::OK,
                    auth_ticket(SESSION_HANDLE, true, b"session"),
                    Some(verdict(SESSION_HANDLE, 0)),
                ),
                (Some(ticket_kind::WEB_API), Some(b"svc")) => {
                    (status::OK, auth_ticket(WEB_HANDLE, true, b"web"), None)
                }
                _ => (status::FAILED, b"no game connect token".to_vec(), None),
            },
            cmd::CANCEL_AUTH_TICKET => {
                cancelled.lock().unwrap().push(f.u32().unwrap());
                (status::OK, vec![1], None)
            }
            _ => (status::UNSUPPORTED, Vec::new(), None),
        };
        let mut out = id.to_le_bytes().to_vec();
        out.push(code);
        out.extend_from_slice(&body);
        ipc::write_frame(&mut stream, frame::RESPONSE, &out).unwrap();
        if let Some(push) = after {
            ipc::write_frame(&mut stream, frame::PUSH, &push).unwrap();
        }
    }
}

fn daemon(path: &Path) -> Arc<Mutex<Vec<u32>>> {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).unwrap();
    let cancelled = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&cancelled);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let seen = Arc::clone(&seen);
            std::thread::spawn(move || serve(stream, seen));
        }
    });
    cancelled
}

/// Waits for callback `id`, returns bytes.
fn wait_for(lib: &Lib, pipe: i32, id: c_int) -> Vec<u8> {
    let get: BGetCallback = lib.sym("Steam_BGetCallback");
    let free: FreeLastCallback = lib.sym("Steam_FreeLastCallback");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(msg) = next(get, pipe) {
            let data =
                unsafe { std::slice::from_raw_parts(msg.param, msg.param_size as usize).to_vec() };
            unsafe { free(pipe) };
            if { msg.callback } == id {
                return data;
            }
        }
        assert!(Instant::now() < deadline, "no callback {id}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn session_and_web_api_tickets_with_verdicts() {
    let path = std::env::temp_dir().join(format!("aurelia-sw-auth-{}.sock", std::process::id()));
    let cancelled = daemon(&path);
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
    let uv = CString::new("SteamUser023").unwrap();
    let get_user = client.slot::<GetIface>("GetISteamUser");
    let steam_user = Object {
        this: unsafe { get_user(this, user, pipe, uv.as_ptr()) },
        version: "SteamUser023",
    };

    // Session ticket, then Steam's verdict.
    let mut buf = [0u8; 64];
    let mut len = 0u32;
    let get_session = steam_user.slot::<SessionFn>("GetAuthSessionTicket");
    let handle = unsafe {
        get_session(
            steam_user.this,
            buf.as_mut_ptr().cast(),
            64,
            &mut len,
            std::ptr::null(),
        )
    };
    assert_eq!(handle, SESSION_HANDLE);
    assert_eq!(&buf[..len as usize], b"session");
    let response = wait_for(&lib, pipe, 163);
    assert_eq!(response, [11, 0, 0, 0, 1, 0, 0, 0]);
    let validated = wait_for(&lib, pipe, 143);
    assert_eq!(&validated[..8], &(SID + 5).to_le_bytes());
    assert_eq!(&validated[8..12], &0u32.to_le_bytes());
    assert_eq!(&validated[12..], &SID.to_le_bytes());

    // Buffer too small: invalid, cancelled.
    let handle = unsafe {
        get_session(
            steam_user.this,
            buf.as_mut_ptr().cast(),
            3,
            &mut len,
            std::ptr::null(),
        )
    };
    assert_eq!((handle, len), (0, 0));
    assert_eq!(wait_for(&lib, pipe, 163), [0, 0, 0, 0, 2, 0, 0, 0]);
    assert!(cancelled.lock().unwrap().contains(&SESSION_HANDLE));

    // Web API ticket.
    let get_web = steam_user.slot::<WebApiFn>("GetAuthTicketForWebApi");
    let handle = unsafe { get_web(steam_user.this, c"svc".as_ptr()) };
    assert_eq!(handle, WEB_HANDLE);
    let web = wait_for(&lib, pipe, 168);
    assert_eq!(web.len(), 2572);
    assert_eq!(
        &web[..15],
        &[12, 0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0, b'w', b'e', b'b']
    );

    // No GC token: invalid and failed.
    let handle = unsafe { get_web(steam_user.this, c"other".as_ptr()) };
    assert_eq!(handle, 0);
    let failed = wait_for(&lib, pipe, 168);
    assert_eq!(&failed[..12], &[0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]);

    // Cancel ours only.
    let cancel = steam_user.slot::<CancelFn>("CancelAuthTicket");
    unsafe { cancel(steam_user.this, WEB_HANDLE) };
    unsafe { cancel(steam_user.this, 999) };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !cancelled.lock().unwrap().contains(&WEB_HANDLE) {
        assert!(Instant::now() < deadline, "cancel not sent");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!cancelled.lock().unwrap().contains(&999));

    let _ = std::fs::remove_file(&path);
}
