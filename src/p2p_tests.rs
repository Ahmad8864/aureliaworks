use super::*;

#[test]
fn send_types_map_to_gns_flags() {
    assert_eq!(send_flags(0), Some(1 | 32));
    assert_eq!(send_flags(1), Some(5 | 32));
    assert_eq!(send_flags(2), Some(9 | 32));
    assert_eq!(send_flags(3), Some(8 | 32));
    assert_eq!(send_flags(4), None);
    assert_eq!(send_flags(-1), None);
}

#[test]
fn session_state_layout_matches_sdk() {
    // Probe: 20 bytes, both arches.
    assert_eq!(std::mem::size_of::<P2PSessionState>(), 20);
    assert_eq!(std::mem::offset_of!(P2PSessionState, session_error), 2);
    assert_eq!(std::mem::offset_of!(P2PSessionState, bytes_queued), 4);
    assert_eq!(std::mem::offset_of!(P2PSessionState, packets_queued), 8);
    assert_eq!(std::mem::offset_of!(P2PSessionState, remote_ip), 12);
    assert_eq!(std::mem::offset_of!(P2PSessionState, remote_port), 16);
}

#[test]
fn gns_states_map_to_legacy_flags() {
    let connecting = session_state(1, 10, 0x7F00_0001, 27015);
    assert_eq!(
        (connecting.connecting, connecting.connection_active),
        (1, 0)
    );
    assert_eq!(connecting.bytes_queued, 10);
    assert_eq!(
        (connecting.remote_ip, connecting.remote_port),
        (0x7F00_0001, 27015)
    );
    assert_eq!(session_state(2, 0, 0, 0).connecting, 1);
    assert_eq!(session_state(3, 0, 0, 0).connection_active, 1);
    assert_eq!(session_state(4, 0, 0, 0).session_error, 4);
    assert_eq!(session_state(5, 0, 0, 0).session_error, 4);
    assert_eq!(session_state(0, 0, 0, 0), P2PSessionState::default());
}

#[test]
fn legacy_tables_list_p2p_first() {
    for version in ["SteamNetworking005", "SteamNetworking006"] {
        let names = aurelia_steamworks_abi::slots(version).unwrap();
        assert_eq!(names.len(), 22, "{version}");
        assert_eq!(names[0], "SendP2PPacket");
        assert_eq!(names[7], "AllowP2PPacketRelay");
        assert_eq!(names[21], "GetMaxPacketSize");
    }
}

#[cfg(gns)]
mod gns {
    use super::*;
    use crate::iface;
    use std::ffi::c_void;

    const SID: u64 = 76_561_197_960_287_930;

    unsafe extern "C" {
        fn aurelia_p2p_available(msgs: *mut c_void, channel: i32, size: *mut u32) -> bool;
        fn aurelia_p2p_read(
            msgs: *mut c_void,
            channel: i32,
            dest: *mut c_void,
            cap: u32,
            size: *mut u32,
            peer: *mut u64,
        ) -> bool;
        fn aurelia_p2p_state(
            msgs: *mut c_void,
            peer: u64,
            state: *mut i32,
            queued: *mut i32,
            ip: *mut u32,
            port: *mut u16,
        ) -> bool;
        fn aurelia_p2p_close(msgs: *mut c_void, peer: u64, channel: i32) -> bool;
    }

    type Send = extern "C" fn(*mut c_void, u64, *const c_void, u32, i32, i32) -> bool;
    type Read = extern "C" fn(*mut c_void, *mut c_void, u32, *mut u32, *mut u64, i32) -> bool;
    type State = extern "C" fn(*mut c_void, u64, *mut P2PSessionState) -> bool;

    fn slot<T: Copy>(obj: *mut c_void, name: &str) -> T {
        let index = aurelia_steamworks_abi::slots("SteamNetworking006")
            .unwrap()
            .iter()
            .position(|m| *m == name)
            .unwrap();
        let entry = iface::vtable_of(obj)[index];
        unsafe { std::mem::transmute_copy(&entry) }
    }

    #[test]
    fn without_daemon_calls_fail_closed() {
        let obj = iface::object("SteamNetworking006", 61, 61);
        assert!(!obj.is_null());
        let data = [1u8; 4];
        let send: Send = slot(obj, "SendP2PPacket");
        assert!(!send(obj, SID + 1, data.as_ptr().cast(), 4, 2, 0));
        let read: Read = slot(obj, "ReadP2PPacket");
        let (mut size, mut peer) = (7u32, 7u64);
        let mut buf = [0u8; 4];
        assert!(!read(
            obj,
            buf.as_mut_ptr().cast(),
            4,
            &mut size,
            &mut peer,
            0
        ));
        assert_eq!((size, peer), (7, 7));
        let state: State = slot(obj, "GetP2PSessionState");
        let mut out = P2PSessionState {
            connecting: 9,
            ..Default::default()
        };
        assert!(!state(obj, SID + 1, &mut out));
        assert_eq!(out.connecting, 9, "untouched without GNS");
    }

    #[test]
    fn empty_gns_session_has_nothing() {
        let msgs = crate::networking::object_as(crate::networking::MESSAGES, 0, SID, 480);
        assert!(!msgs.is_null());
        let mut size = 0u32;
        assert!(!unsafe { aurelia_p2p_available(msgs, 3, &mut size) });
        let mut buf = [0u8; 8];
        let mut peer = 0u64;
        assert!(!unsafe {
            aurelia_p2p_read(msgs, 3, buf.as_mut_ptr().cast(), 8, &mut size, &mut peer)
        });
        let (mut st, mut queued, mut ip, mut port) = (9, 9, 9, 9);
        assert!(!unsafe {
            aurelia_p2p_state(msgs, SID + 1, &mut st, &mut queued, &mut ip, &mut port)
        });
        assert_eq!(session_state(st, queued, ip, port).connection_active, 0);
        assert!(!unsafe { aurelia_p2p_close(msgs, SID + 1, -1) });
    }
}
