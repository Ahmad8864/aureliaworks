//! Internet server list through the library.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::{CString, c_int, c_void};
use std::net::UdpSocket;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use common::*;
use steamclient::ipc::{self, Fields, status};

const VERSION: &str = "SteamMatchMakingServers002";
static PORT: AtomicU32 = AtomicU32::new(0);
static CALLS: std::sync::Mutex<Vec<(usize, c_int)>> = std::sync::Mutex::new(Vec::new());

/// One listed server on loopback.
fn answer(app: u32, command: u8, body: &[u8]) -> (u8, Vec<u8>) {
    if command != 215 {
        return (status::UNSUPPORTED, Vec::new());
    }
    let mut f = Fields::new(body);
    assert_eq!((app, f.u32()), (480, Some(480)));
    assert_eq!(f.blob(), Some(&b"\\appid\\480\\map\\x"[..]));
    let mut out = 1i32.to_le_bytes().to_vec();
    let port = PORT.load(Ordering::SeqCst);
    for v in [1, 0x7F00_0001, port, 27015, 480, 0, 24, 0, 1] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&9u64.to_le_bytes());
    out.push(0);
    for text in ["dir", "x", "Listed", "game", ""] {
        ipc::put_blob(&mut out, text.as_bytes());
    }
    (status::OK, out)
}

fn game_server() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    PORT.store(
        u32::from(socket.local_addr().unwrap().port()),
        Ordering::SeqCst,
    );
    std::thread::spawn(move || {
        let mut buf = [0u8; 256];
        while let Ok((_, from)) = socket.recv_from(&mut buf) {
            let mut p = b"\xFF\xFF\xFF\xFFI\x11Live\0x\0dir\0game\0".to_vec();
            p.extend_from_slice(&480u16.to_le_bytes());
            p.extend_from_slice(&[5, 24, 0, b'd', b'l', 0, 0]);
            p.extend_from_slice(b"1\0\0");
            let _ = socket.send_to(&p, from);
        }
    });
}

extern "C" fn up(_this: *mut c_void, _request: *mut c_void, index: c_int) {
    CALLS.lock().unwrap().push((0, index));
}
extern "C" fn down(_this: *mut c_void, _request: *mut c_void, index: c_int) {
    CALLS.lock().unwrap().push((1, index));
}
extern "C" fn done(_this: *mut c_void, _request: *mut c_void, code: c_int) {
    CALLS.lock().unwrap().push((2, code));
}

type ListFn = unsafe extern "C" fn(
    *mut c_void,
    u32,
    *const *const [[u8; 256]; 2],
    u32,
    *mut c_void,
) -> *mut c_void;
type DetailsFn = unsafe extern "C" fn(*mut c_void, *mut c_void, c_int) -> *const u8;

#[test]
fn internet_list_reaches_the_game() {
    let socket = std::env::temp_dir().join(format!("aurelia-sw-sb-{}.sock", std::process::id()));
    game_server();
    fake_daemon_answering(&socket, ipc::welcome::OK, 7, answer);
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var(ipc::SOCKET_ENV, &socket);
        std::env::set_var("SteamAppId", "480");
    }
    let lib = Lib::open();
    let create: CreateInterface = lib.sym("CreateInterface");
    let get: BGetCallback = lib.sym("Steam_BGetCallback");
    let free: FreeLastCallback = lib.sym("Steam_FreeLastCallback");
    let name = CString::new("SteamClient020").unwrap();
    let client = Object {
        this: unsafe { create(name.as_ptr(), std::ptr::null_mut()) },
        version: "SteamClient020",
    };
    unsafe {
        let pipe = client.slot::<CreatePipe>("CreateSteamPipe")(client.this);
        let user = client.slot::<ConnectUser>("ConnectToGlobalUser")(client.this, pipe);
        let version = CString::new(VERSION).unwrap();
        let getter = client.slot::<GetIface>("GetISteamMatchmakingServers");
        let browser = Object {
            this: getter(client.this, user, pipe, version.as_ptr()),
            version: VERSION,
        };
        assert!(!browser.this.is_null());

        let mut filter = [[0u8; 256]; 2];
        filter[0][..3].copy_from_slice(b"map");
        filter[1][0] = b'x';
        let filters: *const [[u8; 256]; 2] = &raw const filter;
        let vtable = [
            up as *const c_void,
            down as *const c_void,
            done as *const c_void,
        ];
        let mut object = vtable.as_ptr();
        let list = browser.slot::<ListFn>("RequestInternetServerList");
        let request = list(browser.this, 480, &filters, 1, (&raw mut object).cast());
        let deadline = Instant::now() + Duration::from_secs(10);
        while CALLS.lock().unwrap().last().is_none_or(|c| c.0 != 2) {
            assert!(Instant::now() < deadline, "list never finished");
            while next(get, pipe).is_some() {
                free(pipe);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*CALLS.lock().unwrap(), [(0, 0), (2, 0)]);
        let item = browser.slot::<DetailsFn>("GetServerDetails")(browser.this, request, 0);
        assert!(!item.is_null());
        // Pinged name replaces the listed one.
        let item = std::slice::from_raw_parts(item, 380);
        assert_eq!(&item[172..177], b"Live\0");
        assert_eq!(item[148], 5, "players");
        assert_eq!(item[364], 9, "SteamID from the list");
    }
}
