use super::*;
use crate::state::failure;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;

const SID: u64 = 76_561_197_960_287_930;
const SLOW: u8 = 0x7C;
const HANG_UP: u8 = 0x7D;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Serve,
    NoSession,
    Refuse,
}

/// Scripted daemon on a temp socket.
struct FakeDaemon {
    path: PathBuf,
    hellos: mpsc::Receiver<Vec<u8>>,
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn temp_socket() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("aurelia-sw-ipc-{}-{n}.sock", std::process::id()))
}

fn reply(stream: &mut UnixStream, id: u32, code: u8, body: &[u8]) {
    let mut out = id.to_le_bytes().to_vec();
    out.push(code);
    out.extend_from_slice(body);
    write_frame(stream, frame::RESPONSE, &out).unwrap();
}

fn serve(mut stream: UnixStream, mode: Mode, hellos: mpsc::Sender<Vec<u8>>) {
    let (kind, hello) = read_frame(&mut stream).unwrap();
    assert_eq!(kind, frame::HELLO);
    let _ = hellos.send(hello);
    let (code, msg) = match mode {
        Mode::Serve => (welcome::OK, ""),
        Mode::NoSession => (welcome::NO_SESSION, "not logged in"),
        Mode::Refuse => (welcome::REFUSED, "another client is playing"),
    };
    let mut payload = vec![code];
    payload.extend_from_slice(&SID.to_le_bytes());
    put_blob(&mut payload, msg.as_bytes());
    write_frame(&mut stream, frame::WELCOME, &payload).unwrap();
    if mode != Mode::Serve {
        return;
    }
    while let Ok((kind, payload)) = read_frame(&mut stream) {
        assert_eq!(kind, frame::REQUEST);
        let mut f = Fields::new(&payload);
        let id = f.u32().unwrap();
        let app = f.u32().unwrap();
        let pipe = f.u32().unwrap();
        let _user = f.u32().unwrap();
        match f.u8().unwrap() {
            cmd::STATUS => {
                let mut body = vec![1];
                body.extend_from_slice(&SID.to_le_bytes());
                reply(&mut stream, id, status::OK, &body);
            }
            cmd::OWNERSHIP_TICKET if app == 480 => {
                reply(&mut stream, id, status::OK, &[0xAA, 0xBB]);
            }
            cmd::OWNERSHIP_TICKET => reply(&mut stream, id, status::FAILED, b"not owned"),
            cmd::CREATE_AUTH_TICKET => {
                let mut verdict = vec![push::TICKET_AUTH];
                verdict.extend_from_slice(&(100 + pipe).to_le_bytes());
                for v in [SID, SID, 480] {
                    verdict.extend_from_slice(&v.to_le_bytes());
                }
                for v in [7u32, 3, 0] {
                    verdict.extend_from_slice(&v.to_le_bytes());
                }
                write_frame(&mut stream, frame::PUSH, &verdict).unwrap();
                let mut body = (100 + pipe).to_le_bytes().to_vec();
                body.extend_from_slice(&7u32.to_le_bytes());
                body.push(1);
                put_blob(&mut body, &[1, 2, 3]);
                reply(&mut stream, id, status::OK, &body);
            }
            SLOW => {
                std::thread::sleep(Duration::from_millis(50));
                reply(&mut stream, id, status::OK, &[SLOW]);
            }
            HANG_UP => return,
            _ => reply(&mut stream, id, status::UNSUPPORTED, &[]),
        }
    }
}

fn fake_daemon(mode: Mode) -> FakeDaemon {
    let path = temp_socket();
    let listener = UnixListener::bind(&path).unwrap();
    let (tx, hellos) = mpsc::channel();
    std::thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            serve(stream, mode, tx);
        }
    });
    FakeDaemon { path, hellos }
}

#[test]
fn round_trip_through_fake_daemon() {
    let fake = fake_daemon(Mode::Serve);
    let daemon = Daemon::connect(&fake.path, 480).unwrap();
    let hello = fake.hellos.recv().unwrap();
    assert_eq!(hello, hello_payload(480, std::process::id()));
    assert_eq!(daemon.steam_id(), SID);
    assert!(daemon.is_alive());

    let status = daemon.request(1, 1, cmd::STATUS, &[]).unwrap();
    assert_eq!(status[0], 1);
    assert_eq!(Fields::new(&status[1..]).u64(), Some(SID));
    assert_eq!(
        daemon.request(1, 1, cmd::OWNERSHIP_TICKET, &[]),
        Ok(vec![0xAA, 0xBB])
    );
    assert_eq!(daemon.request(1, 1, 0x60, &[]), Err(Error::Unsupported));
}

#[test]
fn unowned_app_is_a_failure() {
    let fake = fake_daemon(Mode::Serve);
    let daemon = Daemon::connect(&fake.path, 70).unwrap();
    assert_eq!(
        daemon.request(1, 1, cmd::OWNERSHIP_TICKET, &[]),
        Err(Error::Failed("not owned".into()))
    );
}

#[test]
fn auth_ticket_reply_and_push() {
    let fake = fake_daemon(Mode::Serve);
    let daemon = Daemon::connect(&fake.path, 480).unwrap();
    let mut body = vec![ticket_kind::SESSION];
    put_blob(&mut body, b"");
    let reply = daemon
        .request(2, 1, cmd::CREATE_AUTH_TICKET, &body)
        .unwrap();
    assert_eq!(
        AuthTicket::parse(&reply),
        Some(AuthTicket {
            handle: 102,
            crc: 7,
            acknowledged: true,
            ticket: vec![1, 2, 3],
        })
    );
    // Push precedes the reply.
    assert_eq!(
        daemon.take_pushes(),
        vec![Push::TicketAuth(TicketAuth {
            handle: 102,
            steam_id: SID,
            owner_steam_id: SID,
            game_id: 480,
            crc: 7,
            estate: 3,
            response: 0,
        })]
    );
    assert!(daemon.take_pushes().is_empty());
}

#[test]
fn async_reply_runs_callback() {
    let fake = fake_daemon(Mode::Serve);
    let daemon = Daemon::connect(&fake.path, 480).unwrap();
    let (tx, rx) = mpsc::channel();
    daemon.request_async(1, 1, SLOW, &[], move |reply| tx.send(reply).unwrap());
    assert_eq!(daemon.request(1, 1, cmd::STATUS, &[]).map(|b| b[0]), Ok(1));
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        Ok(vec![SLOW])
    );
}

#[test]
fn hang_up_fails_pending_and_later_calls() {
    let fake = fake_daemon(Mode::Serve);
    let daemon = Daemon::connect(&fake.path, 480).unwrap();
    assert_eq!(daemon.request(1, 1, HANG_UP, &[]), Err(Error::Disconnected));
    assert!(!daemon.is_alive());
    assert_eq!(
        daemon.request(1, 1, cmd::OWNERSHIP_TICKET, &[]),
        Err(Error::Disconnected)
    );
    let (tx, rx) = mpsc::channel();
    daemon.request_async(1, 1, cmd::OWNERSHIP_TICKET, &[], move |r| {
        tx.send(r).unwrap();
    });
    assert_eq!(rx.recv().unwrap(), Err(Error::Disconnected));
}

#[test]
fn close_ends_connection() {
    let fake = fake_daemon(Mode::Serve);
    let daemon = Daemon::connect(&fake.path, 480).unwrap();
    daemon.close();
    assert!(daemon.request(1, 1, cmd::STATUS, &[]).is_err());
}

#[test]
fn logged_out_daemon_refuses() {
    let fake = fake_daemon(Mode::NoSession);
    assert!(matches!(
        Daemon::connect(&fake.path, 480),
        Err(Error::NoSession)
    ));
    let fake = fake_daemon(Mode::Refuse);
    assert!(matches!(
        Daemon::connect(&fake.path, 480),
        Err(Error::Refused(msg)) if msg == "another client is playing"
    ));
}

#[test]
fn missing_daemon_is_unreachable() {
    let path = temp_socket();
    assert!(matches!(
        Daemon::connect(&path, 480),
        Err(Error::Unreachable(_))
    ));
    // Plain files are not sockets.
    std::fs::write(&path, b"").unwrap();
    assert!(matches!(
        Daemon::connect(&path, 480),
        Err(Error::Unreachable(_))
    ));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn no_daemon_fails_requests_and_calls() {
    // Unit tests never connect globally.
    assert!(current().is_none());
    assert_eq!(ownership_ticket(1, 1), Err(Error::Disconnected));
    assert!(create_auth_ticket(1, 1, None, false).is_err());
    assert!(!cancel_auth_ticket(1, 1, 5));

    let pipe = state().create_pipe();
    let call = api_call(pipe, 1, cmd::OWNERSHIP_TICKET, &[], 4242, |reply| {
        assert_eq!(*reply, Err(Error::Disconnected));
        vec![0; 4]
    });
    assert_ne!(call, API_CALL_INVALID);
    assert_eq!(state().call_completed(pipe, call), Some(true));
    assert_eq!(state().failure_reason(pipe, call), failure::NETWORK);
    state().release_pipe(pipe);
    assert_eq!(
        api_call(pipe, 1, cmd::STATUS, &[], 1, |_| Vec::new()),
        API_CALL_INVALID
    );
}

/// Same bytes the daemon tests use.
#[test]
fn wire_golden_bytes() {
    assert_eq!(
        hello_payload(480, 12345),
        [1, 0, 0, 0, 0xE0, 1, 0, 0, 0x39, 0x30, 0, 0]
    );
    assert_eq!(
        request_payload(9, 480, 2, 3, cmd::OWNERSHIP_TICKET, &[0xAB]),
        [9, 0, 0, 0, 0xE0, 1, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 2, 0xAB]
    );
    let welcome = [0, 2, 0, 0, 0, 1, 0, 0x10, 1, 2, 0, 0, 0, b'h', b'i'];
    let mut f = Fields::new(&welcome);
    assert_eq!(f.u8(), Some(welcome::OK));
    assert_eq!(f.u64(), Some(0x0110_0001_0000_0002));
    assert_eq!(f.blob(), Some(&b"hi"[..]));
    assert_eq!(
        decode_response(&[9, 0, 0, 0, 1, b'x']),
        Some((9, Err(Error::Failed("x".into()))))
    );
    assert_eq!(
        AuthTicket::parse(&[5, 0, 0, 0, 6, 0, 0, 0, 0, 1, 0, 0, 0, 7]),
        Some(AuthTicket {
            handle: 5,
            crc: 6,
            acknowledged: false,
            ticket: vec![7],
        })
    );
    let mut buf = Vec::new();
    write_frame(&mut buf, frame::HELLO, &[1, 2]).unwrap();
    assert_eq!(buf, [0x21, 0, 0, 0, 2, 1, 2]);
    assert_eq!(read_frame(&mut &buf[..]).unwrap(), (0x21, vec![1, 2]));
}

/// Daemon golden bytes for signaling.
#[test]
fn signaling_wire_format() {
    assert_eq!(
        Push::parse(&[115, 2, 1, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0xAA]),
        Some(Push::P2pSignal {
            from: 0x0102,
            rendezvous: vec![0xAA]
        })
    );
    assert_eq!(
        Push::parse(&[
            116, 1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, b'x'
        ]),
        Some(Push::P2pSignalFailed {
            from: 1,
            error: 2,
            close_reason: 3,
            message: "x".into()
        })
    );
    assert_eq!(Push::parse(&[115, 1, 0]), None);
    assert_eq!(
        NetworkConfig::parse(&[1, 0, 0, 0, 0, 0, 0, 0, 6, 0, 0, 0, 1, 0, 0, 0, b's']),
        Some(NetworkConfig {
            revision: 1,
            ice_enable: 6,
            stun: "s".into(),
            certs: Vec::new()
        })
    );
    // Daemon golden bytes with certs.
    assert_eq!(
        NetworkConfig::parse(&[
            1, 0, 0, 0, 0, 0, 0, 0, 6, 0, 0, 0, 1, 0, 0, 0, b's', 1, 0, 0, 0, 1, 0, 0, 0, b'c'
        ])
        .map(|c| c.certs),
        Some(vec!["c".to_string()])
    );
    assert_eq!(
        NetworkConfig::parse(&[
            1, 0, 0, 0, 0, 0, 0, 0, 6, 0, 0, 0, 1, 0, 0, 0, b's', 1, 0, 0, 0
        ]),
        None
    );
    assert_eq!(
        signal_payload(0x0102, &[0xAA]),
        vec![2, 1, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0xAA]
    );
    assert_eq!((cmd::P2P_SIGNAL, cmd::NETWORK_CONFIG), (115, 116));
}

#[test]
fn wipe_zeroes_every_byte() {
    let mut buf = vec![0xAAu8; 64];
    wipe(&mut buf);
    assert!(buf.iter().all(|&b| b == 0));
    wipe(&mut []);
}

#[test]
fn sealed_replies_wipe_unless_opened() {
    let sealed = Sealed::new(Ok(vec![7u8; 8]));
    assert_eq!(sealed.open(), Ok(vec![7u8; 8]));
    let mut sealed = Sealed::new(Ok(vec![9u8; 8]));
    sealed.scrub();
    assert_eq!(sealed.0, Some(Ok(vec![0u8; 8])));
    let errors = Sealed::new(Err(Error::Timeout));
    assert_eq!(errors.open(), Err(Error::Timeout));
    // Unreceived sends drop, and wipe.
    let (tx, rx) = std::sync::mpsc::channel::<Sealed>();
    drop(rx);
    assert!(tx.send(Sealed::new(Ok(vec![1]))).is_err());
}

fn ok_frame(id: u32, body: &[u8]) -> Vec<u8> {
    let mut out = id.to_le_bytes().to_vec();
    out.push(status::OK);
    out.extend_from_slice(body);
    out
}

#[test]
fn orphan_and_late_replies_are_wiped() {
    let shared = Shared::default();
    // No waiter: timed out already.
    let mut frame = ok_frame(5, b"secret");
    assert!(!route_response(&shared, &mut frame));
    assert!(frame.iter().all(|&b| b == 0), "frame wiped");
    // Receiver gone: handover lost.
    let (tx, rx) = std::sync::mpsc::channel();
    drop(rx);
    lock(&shared.pending).insert(6, Pending::new(1, Waiter::Sync(tx)));
    let mut frame = ok_frame(6, b"secret");
    assert!(route_response(&shared, &mut frame));
    assert!(frame.iter().all(|&b| b == 0));
    // Live receiver gets the bytes.
    let (tx, rx) = std::sync::mpsc::channel();
    lock(&shared.pending).insert(7, Pending::new(1, Waiter::Sync(tx)));
    let mut frame = ok_frame(7, b"cert");
    assert!(route_response(&shared, &mut frame));
    assert_eq!(rx.recv().unwrap().open(), Ok(b"cert".to_vec()));
}

#[test]
fn app_info_depots_are_optional() {
    let mut body = 5u32.to_le_bytes().to_vec();
    for text in [b"/g".as_slice(), b"de", b""] {
        put_blob(&mut body, text);
    }
    assert!(
        AppInfo::parse(&body).unwrap().depots.is_empty(),
        "old daemon"
    );
    let mut with = body.clone();
    with.extend_from_slice(&2u32.to_le_bytes());
    with.extend_from_slice(&481u32.to_le_bytes());
    with.extend_from_slice(&482u32.to_le_bytes());
    assert_eq!(AppInfo::parse(&with).unwrap().depots, [481, 482]);
    with.truncate(with.len() - 4);
    assert_eq!(AppInfo::parse(&with), None, "cut short");
}

#[test]
fn beta_list_parses() {
    let mut body = 1u32.to_le_bytes().to_vec();
    put_blob(&mut body, b"beta");
    for v in [10u32, 12, 1_700_000_000] {
        body.extend_from_slice(&v.to_le_bytes());
    }
    put_blob(&mut body, b"Next");
    let list = Beta::parse_list(&body).unwrap();
    assert_eq!(
        list,
        [Beta {
            name: "beta".into(),
            flags: 10,
            build_id: 12,
            time_updated: 1_700_000_000,
            description: "Next".into(),
        }]
    );
    assert_eq!(Beta::parse_list(&body[..body.len() - 1]), None);
}
