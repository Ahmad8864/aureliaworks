use super::*;
use crate::state::state;
use std::ffi::c_char;
use std::time::{Duration, Instant};

const SID: u64 = 76_561_197_960_287_930;
const APP: u32 = 480;
/// `k_ESteamNetworkingAvailability_Current`.
const CURRENT: i32 = 100;
/// `SteamNetConnectionStatusChangedCallback_t` id.
const STATUS_CHANGED: i32 = 1221;
/// `k_ESteamNetworkingAvailability_CannotTry`.
const CANNOT_TRY: i32 = -102;

unsafe extern "C" {
    fn aurelia_gns_socket_pair(sockets: *mut c_void, a: *mut u32, b: *mut u32) -> bool;
    fn aurelia_gns_send(sockets: *mut c_void, conn: u32, data: *const u8, len: u32) -> bool;
    fn aurelia_gns_receive(sockets: *mut c_void, conn: u32, out: *mut u8, cap: i32) -> i32;
    fn aurelia_gns_relay_status(utils: *mut c_void) -> i32;
    fn aurelia_gns_close(sockets: *mut c_void, conn: u32) -> bool;
    fn aurelia_gns_auth_status(sockets: *mut c_void) -> i32;
    fn aurelia_gns_requires_signed_peers() -> bool;
    fn aurelia_gns_require_signed_peers(on: bool);
    fn aurelia_gns_remote_unsigned_policy() -> i32;
    fn aurelia_gns_test_root_cert(out: *mut u8, cap: i32) -> i32;
    fn aurelia_gns_set_signaling(send: extern "C" fn(u64, *const c_void, i32)) -> bool;
    fn aurelia_gns_received_signal(msg: *const c_void, len: i32) -> bool;
    fn aurelia_gns_connect_p2p(sockets: *mut c_void, steam_id: u64) -> u32;
    fn aurelia_gns_global_int(key: i32) -> i32;
    fn aurelia_gns_sockets() -> *mut c_void;
    fn aurelia_gns_test_message(conn: u32, data: *const u8, len: i32) -> *mut c_void;
    fn aurelia_gns_test_take(message: *mut c_void, out: *mut u8, cap: i32) -> i32;
}

#[test]
fn all_versions_are_served() {
    assert!(serves(SOCKETS) && serves(UTILS) && serves(MESSAGES));
    for old in [
        "Sockets002",
        "Sockets009",
        "Sockets012",
        "Utils001",
        "Utils003",
    ] {
        assert!(serves(&format!("SteamNetworking{old}")), "{old}");
    }
    assert!(!serves("SteamNetworkingSocketsSerialized003"));
    assert!(!serves("SteamNetworking006"));
}

#[test]
fn every_older_method_is_implemented() {
    let mut checked = 0;
    for (version, names) in aureliaworks_abi::VTABLES {
        if adapted(version).is_none() {
            continue;
        }
        for name in *names {
            assert!(method(version, name).is_some(), "{version}::{name}");
            checked += 1;
        }
    }
    assert!(checked > 350, "{checked}");
    assert!(method("SteamNetworkingSockets012", "Nope").is_none());
}

/// Calls old interfaces like a game.
struct Old {
    object: *mut c_void,
    version: &'static str,
}

impl Old {
    fn new(version: &'static str) -> Self {
        let object = object_as(version, 0, 0, SID, APP);
        assert!(!object.is_null(), "{version}");
        Self { object, version }
    }

    /// `F` must match the header.
    fn slot<F: Copy>(&self, name: &str) -> F {
        let names = aureliaworks_abi::VTABLES
            .iter()
            .find(|(v, _)| *v == self.version)
            .unwrap()
            .1;
        let index = names.iter().position(|n| *n == name).expect(name);
        assert_eq!(size_of::<F>(), size_of::<Slot>());
        // SAFETY: live vtable; pointer-sized `F`.
        unsafe {
            let table = *self.object.cast::<*const Slot>();
            std::mem::transmute_copy(&*table.add(index))
        }
    }
}

type This = *mut c_void;
type Receive = extern "C" fn(This, u32, *mut *mut c_void, i32) -> i32;

/// Waits for one message's payload.
fn wait_for(old: &Old, name: &str, handle: u32) -> Vec<u8> {
    let receive: Receive = old.slot(name);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let mut msg = std::ptr::null_mut();
        if receive(old.object, handle, &mut msg, 1) == 1 {
            let mut out = [0u8; 64];
            let len = unsafe { aurelia_gns_test_take(msg, out.as_mut_ptr(), 64) };
            return out[..len as usize].to_vec();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("{}::{name}: nothing received", old.version);
}

#[test]
fn old_send_messages_takes_three_arguments() {
    let _lock = PIPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let versions = ["006", "008", "009", "010", "011", "012"];
    for version in versions.map(|n| format!("SteamNetworkingSockets{n}")) {
        let old = Old::new(crate::iface::resolve(&version).unwrap());
        let (mut a, mut b) = (0u32, 0u32);
        assert!(unsafe { aurelia_gns_socket_pair(aurelia_gns_sockets(), &mut a, &mut b) });
        let send: extern "C" fn(This, i32, *const *mut c_void, *mut i64) = old.slot("SendMessages");
        let good = unsafe { aurelia_gns_test_message(a, b"hello".as_ptr(), 5) };
        // No such connection.
        let bad = unsafe { aurelia_gns_test_message(0x7fff_fff1, b"x".as_ptr(), 1) };
        let messages = [good, bad];
        let mut results = [0i64; 2];
        send(old.object, 2, messages.as_ptr(), results.as_mut_ptr());
        assert!(results[0] > 0 && results[1] < 0, "{version}: {results:?}");
        assert_eq!(messages, [good, bad], "array untouched");
        assert_eq!(wait_for(&old, "ReceiveMessagesOnConnection", b), b"hello");
        let close: extern "C" fn(This, u32, i32, *const u8, bool) -> bool =
            old.slot("CloseConnection");
        assert!(close(old.object, a, 0, std::ptr::null(), false));
        close(old.object, b, 0, std::ptr::null(), false);
    }
}

#[test]
fn old_quick_status_reports_the_state() {
    let _lock = PIPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let old = Old::new("SteamNetworkingSockets009");
    let (mut a, mut b) = (0u32, 0u32);
    assert!(unsafe { aurelia_gns_socket_pair(aurelia_gns_sockets(), &mut a, &mut b) });
    let status: extern "C" fn(This, u32, *mut i32) -> bool = old.slot("GetQuickConnectionStatus");
    let mut out = [0i32; 64];
    assert!(status(old.object, a, out.as_mut_ptr()));
    assert_eq!(out[0], 3, "connected");
    assert!(!status(old.object, 0x7fff_fff1, out.as_mut_ptr()));
    unsafe {
        aurelia_gns_close(aurelia_gns_sockets(), a);
        aurelia_gns_close(aurelia_gns_sockets(), b);
    }
}

#[test]
fn version_004_receives_per_listen_socket() {
    let _lock = PIPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let old = Old::new("SteamNetworkingSockets004");
    let pipe = state().create_pipe();
    let user = state().connect_user(pipe);
    object_as(SOCKETS, pipe, user, SID, APP);
    // 127.0.0.1 as a mapped address.
    let mut address = [0u8; 18];
    address[10..16].copy_from_slice(&[0xff, 0xff, 127, 0, 0, 1]);
    let port = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    address[16..].copy_from_slice(&port.to_ne_bytes());
    let listen: extern "C" fn(This, *const u8) -> u32 = old.slot("CreateListenSocketIP");
    let connect: extern "C" fn(This, *const u8) -> u32 = old.slot("ConnectByIPAddress");
    let accept: extern "C" fn(This, u32) -> i32 = old.slot("AcceptConnection");
    let send: extern "C" fn(This, u32, *const u8, u32, i32) -> i32 =
        old.slot("SendMessageToConnection");
    let receive: Receive = old.slot("ReceiveMessagesOnListenSocket");
    let close: extern "C" fn(This, u32) -> bool = old.slot("CloseListenSocket");

    let socket = listen(old.object, address.as_ptr());
    assert_ne!(socket, 0);
    let mut none = std::ptr::null_mut();
    assert_eq!(receive(old.object, socket, &mut none, 1), 0);
    let client = connect(old.object, address.as_ptr());
    assert_ne!(client, 0);

    // The server side arrives by callback.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut accepted = false;
    while !accepted {
        assert!(Instant::now() < deadline, "no incoming connection");
        pump();
        loop {
            // Not `while let`: holds the lock.
            let next = state().next_callback(pipe);
            let Some(msg) = next else { break };
            if { msg.callback } == STATUS_CHANGED {
                let conn = unsafe { msg.param.cast::<u32>().read_unaligned() };
                // Other tests' connections are refused.
                accepted |= conn != client && accept(old.object, conn) == 1;
            }
            state().free_last_callback(pipe);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(send(old.object, client, b"ping".as_ptr(), 4, 8), 1);
    assert_eq!(
        wait_for(&old, "ReceiveMessagesOnListenSocket", socket),
        b"ping"
    );
    assert!(close(old.object, socket));
    assert_eq!(receive(old.object, socket, &mut none, 1), -1);
    state().release_pipe(pipe);
}

#[test]
fn old_config_values_can_be_walked() {
    let old = Old::new("SteamNetworkingUtils003");
    let first: extern "C" fn(This) -> i32 = old.slot("GetFirstConfigValue");
    type Info = extern "C" fn(This, i32, *mut *const c_char, *mut i32, *mut i32, *mut i32) -> bool;
    let info: Info = old.slot("GetConfigValueInfo");
    let mut value = first(old.object);
    let mut seen = 0;
    while value != 0 {
        let (mut name, mut kind, mut scope, mut next) = (std::ptr::null(), 0, 0, 0);
        assert!(info(
            old.object, value, &mut name, &mut kind, &mut scope, &mut next
        ));
        assert!(!name.is_null() && kind > 0 && scope > 0);
        value = next;
        seen += 1;
        assert!(seen < 500, "endless list");
    }
    assert!(seen > 10, "{seen}");
}

#[test]
fn objects_need_a_daemon_session() {
    // Unit tests have no daemon.
    assert!(object(SOCKETS, 1, 1).is_null());
}

/// Tests sharing the callback pipe.
static PIPE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn loopback_pair_sends_and_posts_callbacks() {
    let _lock = PIPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let pipe = state().create_pipe();
    let user = state().connect_user(pipe);
    assert!(user > 0);
    let sockets = object_as(SOCKETS, pipe, user, SID, APP);
    assert!(!sockets.is_null());
    assert!(!object_as(MESSAGES, pipe, user, SID, APP).is_null());

    let (mut a, mut b) = (0u32, 0u32);
    assert!(unsafe { aurelia_gns_socket_pair(sockets, &mut a, &mut b) });
    let payload = b"aurelia";
    assert!(unsafe { aurelia_gns_send(sockets, a, payload.as_ptr(), 7) });

    let mut out = [0u8; 16];
    let deadline = Instant::now() + Duration::from_secs(5);
    let len = loop {
        let n = unsafe { aurelia_gns_receive(sockets, b, out.as_mut_ptr(), 16) };
        if n >= 0 || Instant::now() > deadline {
            break n;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(&out[..7], payload, "len {len}");

    // Closing one end notifies the other.
    assert!(unsafe { aurelia_gns_close(sockets, b) });
    let mut seen = Vec::new();
    while !seen.contains(&(STATUS_CHANGED, user)) && Instant::now() < deadline {
        pump();
        loop {
            let next = state().next_callback(pipe);
            let Some(msg) = next else { break };
            seen.push(({ msg.callback }, { msg.user }));
            state().free_last_callback(pipe);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(seen.contains(&(STATUS_CHANGED, user)), "{seen:?}");
    state().release_pipe(pipe);
}

#[test]
fn relay_network_reports_cannot_try() {
    let _lock = PIPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // Pipe 0 never exists.
    let utils = object_as(UTILS, 0, 0, SID, APP);
    assert!(!utils.is_null());
    assert_eq!(unsafe { aurelia_gns_relay_status(utils) }, CANNOT_TRY);
}

#[test]
fn second_identity_is_refused() {
    start(SID, APP).unwrap();
    assert!(start(SID + 1, APP).is_err());
}

/// RFC 8032 test 1 key pair.
const SEED: [u8; 32] = [
    0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c, 0xc4,
    0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae, 0x7f, 0x60,
];
const PUBLIC: [u8; 32] = [
    0xd7, 0x5a, 0x98, 0x01, 0x82, 0xb1, 0x0a, 0xb7, 0xd5, 0x4b, 0xfe, 0xd3, 0xc9, 0x64, 0x07, 0x3a,
    0x0e, 0xe1, 0x72, 0xf3, 0xda, 0xa6, 0x23, 0x25, 0xaf, 0x02, 0x1a, 0x68, 0xf7, 0x07, 0x51, 0x1a,
];

/// Protobuf length-delimited field.
fn field(out: &mut Vec<u8>, tag: u8, bytes: &[u8]) {
    assert!(bytes.len() < 128);
    out.extend_from_slice(&[tag, bytes.len() as u8]);
    out.extend_from_slice(bytes);
}

/// `CMsgSteamDatagramCertificateSigned` like the daemon's.
fn signed_cert(sid: u64, app: u32, expiry: u32) -> Vec<u8> {
    let mut cert = vec![0x08, 0x01];
    field(&mut cert, 0x12, &PUBLIC);
    field(&mut cert, 0x62, format!("steamid:{sid}").as_bytes());
    cert.push(0x4D);
    cert.extend_from_slice(&expiry.to_le_bytes());
    cert.extend_from_slice(&[0x50, (app & 0x7F) as u8 | 0x80, (app >> 7) as u8]);
    let mut signed = Vec::new();
    field(&mut signed, 0x22, &cert);
    signed.push(0x29);
    signed.extend_from_slice(&0x1234_5678_9abc_def0u64.to_le_bytes());
    field(&mut signed, 0x32, &[7; 64]);
    field(&mut signed, 0x0A, &SEED);
    signed
}

#[test]
fn steam_cert_makes_authentication_current() {
    let _lock = PIPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let sockets = object_as(SOCKETS, 0, 0, SID, APP);
    assert!(!sockets.is_null());
    let expiry = crate::networking_cert::now() + 86_400;
    // Wrong app: GNS refuses.
    let err = install_certificate(&signed_cert(SID, APP + 1, expiry)).unwrap_err();
    assert!(err.contains("appid"), "{err}");
    let err = install_certificate(&signed_cert(SID + 1, APP, expiry)).unwrap_err();
    assert!(err.contains("another identity"), "{err}");
    assert!(install_certificate(b"junk").is_err());
    install_certificate(&signed_cert(SID, APP, expiry)).unwrap();
    assert_eq!(unsafe { aurelia_gns_auth_status(sockets) }, CURRENT);
}

/// `k_ESteamNetworkingConfig_P2P_Transport_ICE_Enable`.
const ICE_ENABLE: i32 = 104;

#[test]
fn configure_sets_ice_policy() {
    let _lock = PIPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert!(!object_as(UTILS, 0, 0, SID, APP).is_null());
    assert!(configure(6, "stun.example:3478"));
    assert_eq!(unsafe { aurelia_gns_global_int(ICE_ENABLE) }, 6);
    assert!(configure(2, ""));
    assert_eq!(unsafe { aurelia_gns_global_int(ICE_ENABLE) }, 2);
}

static SIGNALS: std::sync::Mutex<Vec<(u64, Vec<u8>)>> = std::sync::Mutex::new(Vec::new());

extern "C" fn capture(peer: u64, data: *const c_void, size: i32) {
    let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size as usize) };
    SIGNALS.lock().unwrap().push((peer, bytes.to_vec()));
}

#[test]
fn p2p_connect_signals_the_peer() {
    let _lock = PIPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let sockets = object_as(SOCKETS, 0, 0, SID, APP);
    assert!(!sockets.is_null());
    assert!(unsafe { aurelia_gns_set_signaling(capture) });
    let conn = unsafe { aurelia_gns_connect_p2p(sockets, SID + 1) };
    assert_ne!(conn, 0);
    let deadline = Instant::now() + Duration::from_secs(5);
    while SIGNALS.lock().unwrap().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let signals = SIGNALS.lock().unwrap().clone();
    assert!(!signals.is_empty(), "no signal sent");
    assert!(
        signals
            .iter()
            .all(|(peer, bytes)| *peer == SID + 1 && !bytes.is_empty())
    );
    assert!(unsafe { aurelia_gns_close(sockets, conn) });
    // Garbage is refused, not crashed.
    let junk = [0xFFu8; 8];
    assert!(!unsafe { aurelia_gns_received_signal(junk.as_ptr().cast(), 8) });
    deliver(&[crate::ipc::Push::P2pSignal {
        from: SID + 1,
        rendezvous: junk.to_vec(),
    }]);
}

/// Expired self-signed root, GNS tests.
const EXPIRED_ROOT: &str = "Ii4IARIgGRT96fMmxwMmnQ3VFtiQvQT3BdU7mSs2vyubgkOs0ERFmSm1XE2ZkHdgKak/R3xE6pVwMkBlDV+UgOQHEwEg5GnlKLxK5aqKAWl8J0Eo2pl6+grtk5fitu9U15EXtkHhw1o7q8+sZFvRJw8/zXuohkzVB1AC";
/// Same file: its root is absent.
const ORPHAN_INTERMEDIATE: &str = "IjEIARIgu6bBYQ1oqr6fnHMC98uA45p4u9CqTLgvNTQcjSoGdT9FmSm1XE2ZkHdgUNoFKSnXp45cKrOCMkCPs0eTzHWsN0oDNrxnAvvi3MiDv6Tv4CudquT4D/nss3usW6xUPD3YIbbISWxL8YE1HGYVRILCYWDCqxoBOK4M";

#[test]
fn only_valve_chains_count_as_trusted() {
    let _lock = PIPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert!(!object_as(UTILS, 0, 0, SID, APP).is_null());
    let mut buf = [0u8; 512];
    let len = unsafe { aurelia_gns_test_root_cert(buf.as_mut_ptr(), 512) };
    assert!(len > 0);
    let own_root = String::from_utf8(buf[..len as usize].to_vec()).unwrap();
    // GNS hardcodes Valve's root.
    let none = trust_ca_certs(&[
        "junk".into(),
        EXPIRED_ROOT.into(),
        ORPHAN_INTERMEDIATE.into(),
        own_root,
    ]);
    assert_eq!(none, 0);
    assert!(!unsafe { aurelia_gns_requires_signed_peers() });
    assert_eq!(
        unsafe { aurelia_gns_remote_unsigned_policy() },
        UNSIGNED_ALLOW
    );
}

/// `EUnsignedCert` values in GNS.
const UNSIGNED_ALLOW: i32 = 2;
const UNSIGNED_DISALLOW: i32 = 0;

#[test]
fn strict_policy_reaches_patched_gns() {
    let _lock = PIPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    unsafe { aurelia_gns_require_signed_peers(true) };
    assert_eq!(
        unsafe { aurelia_gns_remote_unsigned_policy() },
        UNSIGNED_DISALLOW
    );
    unsafe { aurelia_gns_require_signed_peers(false) };
    assert_eq!(
        unsafe { aurelia_gns_remote_unsigned_policy() },
        UNSIGNED_ALLOW
    );
}
