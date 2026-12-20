//! Legacy ISteamNetworking P2P over GNS.

use aureliaworks_abi::Slot;

/// `EP2PSend` to GNS send flags.
pub fn send_flags(send_type: i32) -> Option<i32> {
    /// Legacy sessions reopen themselves.
    const AUTO_RESTART: i32 = 32;
    let base = match send_type {
        // Unreliable, no Nagle.
        0 => 1,
        // UnreliableNoDelay.
        1 => 5,
        // ReliableNoNagle.
        2 => 9,
        // ReliableWithBuffering: Nagle.
        3 => 8,
        _ => return None,
    };
    Some(base | AUTO_RESTART)
}

/// `P2PSessionState_t`, 20 bytes.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct P2PSessionState {
    pub connection_active: u8,
    pub connecting: u8,
    pub session_error: u8,
    pub using_relay: u8,
    pub bytes_queued: i32,
    pub packets_queued: i32,
    pub remote_ip: u32,
    pub remote_port: u16,
}

/// From a GNS connection state.
pub fn session_state(state: i32, queued: i32, ip: u32, port: u16) -> P2PSessionState {
    /// `k_EP2PSessionErrorTimeout`.
    const TIMEOUT: u8 = 4;
    let mut out = P2PSessionState {
        bytes_queued: queued,
        remote_ip: ip,
        remote_port: port,
        ..Default::default()
    };
    match state {
        // Connecting, FindingRoute.
        1 | 2 => out.connecting = 1,
        3 => out.connection_active = 1,
        // Closed or problem.
        4 | 5 => out.session_error = TIMEOUT,
        _ => {}
    }
    out
}

#[cfg(gns)]
mod imp {
    use super::*;
    use std::ffi::c_void;

    use crate::guard::guard;
    use crate::iface::{Iface, pipe_user};
    use crate::{log, networking};

    unsafe extern "C" {
        fn aurelia_p2p_enable();
        fn aurelia_p2p_send(
            msgs: *mut c_void,
            peer: u64,
            data: *const c_void,
            len: u32,
            flags: i32,
            channel: i32,
        ) -> bool;
        fn aurelia_p2p_available(msgs: *mut c_void, channel: i32, size: *mut u32) -> bool;
        fn aurelia_p2p_read(
            msgs: *mut c_void,
            channel: i32,
            dest: *mut c_void,
            cap: u32,
            size: *mut u32,
            peer: *mut u64,
        ) -> bool;
        fn aurelia_p2p_accept(msgs: *mut c_void, peer: u64) -> bool;
        fn aurelia_p2p_close(msgs: *mut c_void, peer: u64, channel: i32) -> bool;
        fn aurelia_p2p_state(
            msgs: *mut c_void,
            peer: u64,
            state: *mut i32,
            queued: *mut i32,
            ip: *mut u32,
            port: *mut u16,
        ) -> bool;
    }

    /// GNS messages object, else null.
    fn messages(this: *mut Iface) -> *mut c_void {
        let (pipe, user) = pipe_user(this);
        let msgs = networking::object(networking::MESSAGES, pipe, user);
        if !msgs.is_null() {
            // SAFETY: plain flag set.
            unsafe { aurelia_p2p_enable() };
        }
        msgs
    }

    extern "C" fn send_p2p_packet(
        this: *mut Iface,
        peer: u64,
        data: *const c_void,
        len: u32,
        send_type: i32,
        channel: i32,
    ) -> bool {
        guard("SendP2PPacket", false, || {
            let Some(flags) = send_flags(send_type) else {
                return false;
            };
            let msgs = messages(this);
            if msgs.is_null() || peer == 0 || (data.is_null() && len > 0) {
                return false;
            }
            // SAFETY: GNS copies `len` bytes.
            unsafe { aurelia_p2p_send(msgs, peer, data, len, flags, channel) }
        })
    }

    extern "C" fn is_p2p_packet_available(this: *mut Iface, size: *mut u32, channel: i32) -> bool {
        guard("IsP2PPacketAvailable", false, || {
            let msgs = messages(this);
            // SAFETY: size null or writable.
            !msgs.is_null() && unsafe { aurelia_p2p_available(msgs, channel, size) }
        })
    }

    extern "C" fn read_p2p_packet(
        this: *mut Iface,
        dest: *mut c_void,
        cap: u32,
        size: *mut u32,
        peer: *mut u64,
        channel: i32,
    ) -> bool {
        guard("ReadP2PPacket", false, || {
            let msgs = messages(this);
            // SAFETY: game owns `cap` bytes.
            !msgs.is_null() && unsafe { aurelia_p2p_read(msgs, channel, dest, cap, size, peer) }
        })
    }

    extern "C" fn accept_p2p_session(this: *mut Iface, peer: u64) -> bool {
        guard("AcceptP2PSessionWithUser", false, || {
            let msgs = messages(this);
            // SAFETY: GNS is initialized.
            !msgs.is_null() && unsafe { aurelia_p2p_accept(msgs, peer) }
        })
    }

    extern "C" fn close_p2p_session(this: *mut Iface, peer: u64) -> bool {
        guard("CloseP2PSessionWithUser", false, || {
            let msgs = messages(this);
            // SAFETY: GNS is initialized.
            !msgs.is_null() && unsafe { aurelia_p2p_close(msgs, peer, -1) }
        })
    }

    extern "C" fn close_p2p_channel(this: *mut Iface, peer: u64, channel: i32) -> bool {
        guard("CloseP2PChannelWithUser", false, || {
            let msgs = messages(this);
            // SAFETY: GNS is initialized.
            !msgs.is_null() && channel >= 0 && unsafe { aurelia_p2p_close(msgs, peer, channel) }
        })
    }

    extern "C" fn get_p2p_session_state(
        this: *mut Iface,
        peer: u64,
        out: *mut P2PSessionState,
    ) -> bool {
        guard("GetP2PSessionState", false, || {
            let msgs = messages(this);
            if msgs.is_null() {
                return false;
            }
            let (mut state, mut queued, mut ip, mut port) = (0, 0, 0, 0);
            // SAFETY: out params are locals.
            let found = unsafe {
                aurelia_p2p_state(msgs, peer, &mut state, &mut queued, &mut ip, &mut port)
            };
            if !out.is_null() {
                // SAFETY: game passes the struct.
                unsafe { out.write_unaligned(session_state(state, queued, ip, port)) };
            }
            found
        })
    }

    extern "C" fn allow_p2p_packet_relay(_this: *mut Iface, allow: bool) -> bool {
        guard("AllowP2PPacketRelay", false, || {
            if allow {
                log::once("p2p:relay", "game allows P2P relay; no SDR relay available");
            }
            true
        })
    }

    // Version 003 has no channels.

    extern "C" fn send_p2p_packet_003(
        this: *mut Iface,
        peer: u64,
        data: *const c_void,
        len: u32,
        send_type: i32,
    ) -> bool {
        send_p2p_packet(this, peer, data, len, send_type, 0)
    }

    extern "C" fn is_p2p_packet_available_003(this: *mut Iface, size: *mut u32) -> bool {
        is_p2p_packet_available(this, size, 0)
    }

    extern "C" fn read_p2p_packet_003(
        this: *mut Iface,
        dest: *mut c_void,
        cap: u32,
        size: *mut u32,
        peer: *mut u64,
    ) -> bool {
        read_p2p_packet(this, dest, cap, size, peer, 0)
    }

    pub fn method(version: &str, name: &str) -> Option<Slot> {
        Some(match (version, name) {
            ("SteamNetworking003", "SendP2PPacket") => send_p2p_packet_003 as Slot,
            ("SteamNetworking003", "IsP2PPacketAvailable") => is_p2p_packet_available_003 as Slot,
            ("SteamNetworking003", "ReadP2PPacket") => read_p2p_packet_003 as Slot,
            _ => return current(name),
        })
    }

    fn current(name: &str) -> Option<Slot> {
        Some(match name {
            "SendP2PPacket" => send_p2p_packet as Slot,
            "IsP2PPacketAvailable" => is_p2p_packet_available as Slot,
            "ReadP2PPacket" => read_p2p_packet as Slot,
            "AcceptP2PSessionWithUser" => accept_p2p_session as Slot,
            "CloseP2PSessionWithUser" => close_p2p_session as Slot,
            "CloseP2PChannelWithUser" => close_p2p_channel as Slot,
            "GetP2PSessionState" => get_p2p_session_state as Slot,
            "AllowP2PPacketRelay" => allow_p2p_packet_relay as Slot,
            _ => return None,
        })
    }
}

/// Valve's answer, whatever the socket.
extern "C" fn max_packet_size(_this: *mut crate::iface::Iface, _socket: u32) -> i32 {
    1200
}

/// P2P methods; stubs without GNS.
pub fn method(version: &str, name: &str) -> Option<Slot> {
    if name == "GetMaxPacketSize" {
        return Some(max_packet_size as Slot);
    }
    #[cfg(gns)]
    return imp::method(version, name);
    #[cfg(not(gns))]
    {
        let _ = (version, name);
        None
    }
}

#[cfg(test)]
#[path = "p2p_tests.rs"]
mod tests;
