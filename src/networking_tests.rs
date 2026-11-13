use super::*;
use crate::state::state;
use std::time::{Duration, Instant};

const SID: u64 = 76_561_197_960_287_930;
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
}

#[test]
fn only_current_versions_are_served() {
    assert!(serves(SOCKETS) && serves(UTILS) && serves(MESSAGES));
    assert!(!serves("SteamNetworkingSockets009"));
    assert!(!serves("SteamNetworking006"));
}

#[test]
fn objects_need_a_daemon_session() {
    // Unit tests have no daemon.
    assert!(object(SOCKETS, 1).is_null());
}

/// Tests sharing the callback pipe.
static PIPE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn loopback_pair_sends_and_posts_callbacks() {
    let _lock = PIPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let pipe = state().create_pipe();
    let user = state().connect_user(pipe);
    assert!(user > 0);
    let sockets = object_as(SOCKETS, pipe, SID);
    assert!(!sockets.is_null());
    assert!(!object_as(MESSAGES, pipe, SID).is_null());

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
    let utils = object_as(UTILS, 0, SID);
    assert!(!utils.is_null());
    assert_eq!(unsafe { aurelia_gns_relay_status(utils) }, CANNOT_TRY);
}

#[test]
fn second_identity_is_refused() {
    start(SID).unwrap();
    assert!(start(SID + 1).is_err());
}
