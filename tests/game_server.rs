//! Hosted game server, loaded library.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use common::*;
use steamclient::ipc::{self, Fields, frame, status, welcome};

const SERVER_ID: u64 = 90_000_000_000_000_123;
const PLAYER: u64 = 76_561_197_960_287_930;
const GAME_SERVER: u8 = 217;
const V15: &str = "SteamGameServer015";

type CreateLocalUser = unsafe extern "C" fn(*mut c_void, *mut i32, c_int) -> i32;
type Init = unsafe extern "C" fn(*mut c_void, u32, u16, u16, u32, u32, *const c_char) -> bool;
type SetText = unsafe extern "C" fn(*mut c_void, *const c_char);
type SetBool = unsafe extern "C" fn(*mut c_void, bool);
type Plain = unsafe extern "C" fn(*mut c_void);
type Flag = unsafe extern "C" fn(*mut c_void) -> bool;
type Begin = unsafe extern "C" fn(*mut c_void, *const c_void, c_int, u64) -> u32;
type Connect = unsafe extern "C" fn(*mut c_void, u32, *const c_void, u32, *mut u64) -> bool;
type Disconnect = unsafe extern "C" fn(*mut c_void, u64);
type GetTicket =
    unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, *mut u32, *const c_void) -> u32;
type Cancel = unsafe extern "C" fn(*mut c_void, u32);
type Incoming = unsafe extern "C" fn(*mut c_void, *const c_void, c_int, u32, u16) -> bool;
type Outgoing = unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, *mut u32, *mut u16) -> c_int;

static STREAM: Mutex<Option<UnixStream>> = Mutex::new(None);

fn logon_reply() -> Vec<u8> {
    let mut out = 1u32.to_le_bytes().to_vec();
    out.extend_from_slice(&SERVER_ID.to_le_bytes());
    out.extend_from_slice(&0x0A00_0001u32.to_le_bytes());
    out
}

fn answer(body: &[u8]) -> Vec<u8> {
    match body[0] {
        0 => logon_reply(),
        3 => {
            let mut out = 0u32.to_le_bytes().to_vec();
            out.extend_from_slice(&0x4000_0007u32.to_le_bytes());
            out.push(1);
            out.extend_from_slice(&0u32.to_le_bytes());
            out
        }
        5 => {
            let mut out = 0x4000_0009u32.to_le_bytes().to_vec();
            out.extend_from_slice(&[0, 0, 0, 0, 1]);
            ipc::put_blob(&mut out, b"ticket");
            out
        }
        _ => vec![1],
    }
}

/// Records server requests, keeps the stream.
fn daemon(path: &std::path::Path) -> mpsc::Receiver<Vec<u8>> {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        ipc::read_frame(&mut stream).unwrap();
        let mut hello = vec![welcome::OK];
        hello.extend_from_slice(&PLAYER.to_le_bytes());
        ipc::put_blob(&mut hello, b"");
        ipc::write_frame(&mut stream, frame::WELCOME, &hello).unwrap();
        *STREAM.lock().unwrap() = Some(stream.try_clone().unwrap());
        while let Ok((_, payload)) = ipc::read_frame(&mut stream) {
            let mut reply = payload[..4].to_vec();
            if payload[16] == GAME_SERVER {
                reply.push(status::OK);
                reply.extend_from_slice(&answer(&payload[17..]));
                let _ = tx.send(payload[17..].to_vec());
            } else {
                reply.push(status::UNSUPPORTED);
            }
            ipc::write_frame(&mut stream, frame::RESPONSE, &reply).unwrap();
        }
    });
    rx
}

fn push(body: &[u8]) {
    let mut stream = STREAM.lock().unwrap();
    ipc::write_frame(stream.as_mut().unwrap(), frame::PUSH, body).unwrap();
}

/// Next callback within two seconds.
fn wait(lib: &Lib, pipe: i32) -> (i32, Vec<u8>) {
    let get: BGetCallback = lib.sym("Steam_BGetCallback");
    let free: FreeLastCallback = lib.sym("Steam_FreeLastCallback");
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until {
        if let Some(msg) = next(get, pipe) {
            let data =
                unsafe { std::slice::from_raw_parts(msg.param, msg.param_size as usize).to_vec() };
            unsafe { free(pipe) };
            return (msg.callback, data);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no callback");
}

/// Next request with this operation.
fn sent(lib: &Lib, pipe: i32, rx: &mpsc::Receiver<Vec<u8>>, op: u8) -> Vec<u8> {
    let get: BGetCallback = lib.sym("Steam_BGetCallback");
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        // Pumping sends what is due.
        let _ = next(get, pipe);
        if let Ok(body) = rx.recv_timeout(Duration::from_millis(20))
            && body[0] == op
        {
            return body;
        }
    }
    panic!("operation {op} was not sent");
}

#[test]
fn host_auth_query_and_lose_the_session() {
    let path = std::env::temp_dir().join(format!("aurelia-sw-host-{}.sock", std::process::id()));
    let rx = daemon(&path);
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var(ipc::SOCKET_ENV, &path);
        std::env::set_var("SteamAppId", "480");
    }
    let lib = Lib::open();
    let create: CreateInterface = lib.sym("CreateInterface");
    let v = CString::new("SteamClient020").unwrap();
    let client = Object {
        this: unsafe { create(v.as_ptr(), std::ptr::null_mut()) },
        version: "SteamClient020",
    };
    let local = client.slot::<CreateLocalUser>("CreateLocalUser");
    let mut pipe = 0;
    assert_eq!(unsafe { local(client.this, &mut pipe, 1) }, 0, "no logins");
    let user = unsafe { local(client.this, &mut pipe, 3) };
    assert!(pipe > 0 && user > 0);
    let name = CString::new(V15).unwrap();
    let get = client.slot::<GetIface>("GetISteamGameServer");
    let server = Object {
        this: unsafe { get(client.this, user, pipe, name.as_ptr()) },
        version: V15,
    };
    let me = server.this;
    let text = |method: &str, value: &CStr| unsafe {
        server.slot::<SetText>(method)(me, value.as_ptr());
    };
    let init = server.slot::<Init>("InitGameServer");
    assert!(unsafe { init(me, 0, 27015, 0xFFFF, 2, 480, c"1.0.0.0".as_ptr()) });
    text("SetServerName", c"Test host");
    text("SetMapName", c"arena");

    assert!(!unsafe { server.slot::<Flag>("BLoggedOn")(me) });
    text("LogOn", c"TOKEN");
    let logon = sent_raw(&rx, 0);
    assert_eq!(Fields::new(&logon[1..]).blob(), Some(&b"TOKEN"[..]));
    assert_eq!(wait(&lib, pipe), (101, vec![0]));
    assert!(unsafe { server.slot::<Flag>("BLoggedOn")(me) });
    // Returned in memory on i386.
    #[cfg(target_arch = "x86_64")]
    assert_eq!(
        unsafe { server.slot::<AnyCall>("GetSteamID")(me) },
        SERVER_ID
    );

    let update = sent(&lib, pipe, &rx, 2);
    assert!(update.windows(9).any(|w| w == b"Test host"));
    let flags = u32::from_le_bytes(update[5..9].try_into().unwrap());
    assert_eq!(flags & 1, 0, "not advertised yet");
    unsafe { server.slot::<SetBool>("SetAdvertiseServerActive")(me, true) };
    let update = sent(&lib, pipe, &rx, 2);
    assert_eq!(update[5] & 1, 1);

    push(&[GAME_SERVER, 1, 1]);
    assert_eq!(wait(&lib, pipe), (115, vec![1]));
    assert!(unsafe { server.slot::<Flag>("BSecure")(me) });

    // A player with a modern ticket.
    let begin = server.slot::<Begin>("BeginAuthSession");
    let ticket = b"ticket";
    assert_eq!(unsafe { begin(me, ticket.as_ptr().cast(), 6, PLAYER) }, 0);
    let (callback, data) = wait(&lib, pipe);
    assert_eq!((callback, &data[..8]), (143, &PLAYER.to_le_bytes()[..]));
    sent(&lib, pipe, &rx, 2);
    unsafe { server.slot::<Disconnect>("EndAuthSession")(me, PLAYER) };
    sent_raw(&rx, 4);

    // The same player the old way.
    let mut blob = 20u32.to_le_bytes().to_vec();
    blob.extend_from_slice(&[1; 8]);
    blob.extend_from_slice(&PLAYER.to_le_bytes());
    let connect = server.slot::<Connect>("SendUserConnectAndAuthenticate");
    let mut joined = 0u64;
    let (ptr, len) = (blob.as_ptr().cast(), blob.len() as u32);
    assert!(unsafe { connect(me, 0, ptr, len, &mut joined) });
    assert_eq!(joined, PLAYER);
    let (callback, data) = wait(&lib, pipe);
    assert_eq!((callback, data.len()), (201, 16));
    // Steam finds a VAC ban.
    let mut verdict = vec![ipc::push::TICKET_AUTH];
    verdict.extend_from_slice(&0x4000_0007u32.to_le_bytes());
    for id in [PLAYER, PLAYER, 480] {
        verdict.extend_from_slice(&id.to_le_bytes());
    }
    for number in [0u32, 0, 3] {
        verdict.extend_from_slice(&number.to_le_bytes());
    }
    push(&verdict);
    let (callback, data) = wait(&lib, pipe);
    assert_eq!((callback, data.len(), data[8]), (203, 12, 5));

    // The server's own ticket.
    let mut buf = [0u8; 64];
    let mut written = 0;
    let get_ticket = server.slot::<GetTicket>("GetAuthSessionTicket");
    let out = buf.as_mut_ptr().cast();
    let handle = unsafe { get_ticket(me, out, 64, &mut written, std::ptr::null()) };
    assert_eq!((handle, written), (0x4000_0009, 6));
    assert_eq!(wait(&lib, pipe).0, 163);
    unsafe { server.slot::<Cancel>("CancelAuthTicket")(me, handle) };
    sent_raw(&rx, 6);

    // Queries over the game's socket.
    let incoming = server.slot::<Incoming>("HandleIncomingPacket");
    let outgoing = server.slot::<Outgoing>("GetNextOutgoingPacket");
    let ask = |packet: &[u8]| unsafe {
        incoming(
            me,
            packet.as_ptr().cast(),
            packet.len() as c_int,
            0x7F00_0001,
            99,
        )
    };
    let reply = || {
        let mut buf = vec![0u8; 2048];
        let (mut ip, mut port) = (0, 0);
        let n = unsafe { outgoing(me, buf.as_mut_ptr().cast(), 2048, &mut ip, &mut port) };
        buf.truncate(n as usize);
        (buf, ip, port)
    };
    assert!(!ask(b"game traffic"));
    let question = b"\xFF\xFF\xFF\xFFTSource Engine Query\0";
    assert!(ask(question));
    let (challenge, ip, port) = reply();
    assert_eq!((ip, port), (0x7F00_0001, 99));
    assert_eq!(challenge[4], b'A');
    assert!(ask(&[&question[..], &challenge[5..]].concat()));
    let (info, ..) = reply();
    assert!(info.starts_with(b"\xFF\xFF\xFF\xFFI\x11Test host\0arena\0"));
    assert!(reply().0.is_empty());

    push(&[GAME_SERVER, 0, 3, 0, 0, 0]);
    assert_eq!(wait(&lib, pipe), (103, vec![3, 0, 0, 0]));
    assert!(!unsafe { server.slot::<Flag>("BLoggedOn")(me) });
    unsafe { server.slot::<Plain>("LogOff")(me) };
    let release = client.slot::<ReleasePipe>("BReleaseSteamPipe");
    assert!(unsafe { release(client.this, pipe) });
    let _ = std::fs::remove_file(&path);
}

/// Like `sent`, without pumping callbacks.
fn sent_raw(rx: &mpsc::Receiver<Vec<u8>>, op: u8) -> Vec<u8> {
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until {
        if let Ok(body) = rx.recv_timeout(Duration::from_millis(20))
            && body[0] == op
        {
            return body;
        }
    }
    panic!("operation {op} was not sent");
}
