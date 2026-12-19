//! `ISteamParties` beacons via the daemon.

use std::ffi::{c_char, c_int};

use aureliaworks_abi::{API_CALL_INVALID, Slot, SteamApiCall};

use crate::game_calls::{self, cmd};
use crate::guard::guard;
use crate::iface::{Iface, c_str, pipe_user};
use crate::ipc::{Fields, put_blob};
use crate::log;
use crate::pack::{Packed, by_os};

/// Callback ids, probe-checked.
pub mod cb {
    pub const JOINED: i32 = 5301;
    pub const CREATED: i32 = 5302;
    pub const SLOTS_CHANGED: i32 = 5304;
}

/// Connect string array size.
const CONNECT_MAX: usize = 256;

/// `JoinPartyCallback_t` bytes.
fn joined_bytes(beacon: u64, result: i32, body: &[u8]) -> Vec<u8> {
    let mut f = Fields::new(body);
    let joined = f.u64().filter(|b| *b != 0).unwrap_or(beacon);
    let connect = f.blob().unwrap_or_default();
    let connect = &connect[..connect.len().min(CONNECT_MAX - 1)];
    Packed::new()
        .i32(result)
        .u64(joined)
        // Steam's answer names no owner.
        .steam_id(0)
        .bytes(connect, CONNECT_MAX)
        .finish()
}

extern "C" fn join(this: *mut Iface, beacon: u64) -> SteamApiCall {
    guard("JoinParty", API_CALL_INVALID, || {
        let (pipe, user) = pipe_user(this);
        let build = move |result, body: &[u8]| joined_bytes(beacon, result, body);
        let body = beacon.to_le_bytes();
        game_calls::api_call(pipe, user, cmd::PARTY_JOIN, &body, cb::JOINED, build)
    })
}

/// Type and ID of a location.
///
/// # Safety
/// `location` null or a full struct.
unsafe fn read_location(location: *const u8) -> (u32, u64) {
    if location.is_null() {
        return (0, 0);
    }
    // SAFETY: forwarded caller contract.
    unsafe {
        let kind = location.cast::<u32>().read_unaligned();
        let id = location.add(by_os(4, 8)).cast::<u64>().read_unaligned();
        (kind, id)
    }
}

extern "C" fn create(
    this: *mut Iface,
    slots: u32,
    location: *const u8,
    connect: *const c_char,
    metadata: *const c_char,
) -> SteamApiCall {
    guard("CreateBeacon", API_CALL_INVALID, || {
        let (pipe, user) = pipe_user(this);
        // SAFETY: caller passes valid pointers.
        let ((kind, id), connect, metadata) =
            unsafe { (read_location(location), c_str(connect), c_str(metadata)) };
        let mut body = slots.to_le_bytes().to_vec();
        body.extend_from_slice(&kind.to_le_bytes());
        body.extend_from_slice(&id.to_le_bytes());
        put_blob(&mut body, connect.unwrap_or_default().as_bytes());
        put_blob(&mut body, metadata.unwrap_or_default().as_bytes());
        let build = |result, body: &[u8]| {
            let beacon = Fields::new(body).u64().unwrap_or(0);
            Packed::new().i32(result).u64(beacon).finish()
        };
        game_calls::api_call(pipe, user, cmd::PARTY_CREATE, &body, cb::CREATED, build)
    })
}

extern "C" fn change_slots(this: *mut Iface, beacon: u64, slots: u32) -> SteamApiCall {
    guard("ChangeNumOpenSlots", API_CALL_INVALID, || {
        let (pipe, user) = pipe_user(this);
        let mut body = beacon.to_le_bytes().to_vec();
        body.extend_from_slice(&slots.to_le_bytes());
        let build = |result: i32, _: &[u8]| result.to_le_bytes().to_vec();
        let callback = cb::SLOTS_CHANGED;
        game_calls::api_call(pipe, user, cmd::PARTY_SLOTS, &body, callback, build)
    })
}

fn about_user(this: *mut Iface, command: u8, beacon: u64, member: u64) {
    let (pipe, user) = pipe_user(this);
    let mut body = beacon.to_le_bytes().to_vec();
    body.extend_from_slice(&member.to_le_bytes());
    game_calls::send(pipe, user, command, &body, |_, _| {});
}

extern "C" fn reservation_completed(this: *mut Iface, beacon: u64, member: u64) {
    guard("OnReservationCompleted", (), || {
        about_user(this, cmd::PARTY_JOINED, beacon, member);
    })
}

extern "C" fn cancel_reservation(this: *mut Iface, beacon: u64, member: u64) {
    guard("CancelReservation", (), || {
        about_user(this, cmd::PARTY_CANCELLED, beacon, member);
    })
}

extern "C" fn destroy(this: *mut Iface, beacon: u64) -> bool {
    guard("DestroyBeacon", false, || {
        let (pipe, user) = pipe_user(this);
        let body = beacon.to_le_bytes();
        game_calls::send(pipe, user, cmd::PARTY_DESTROY, &body, |_, _| {})
    })
}

/// Valve's client fills these itself.
extern "C" fn location_count(_this: *mut Iface, count: *mut u32) -> bool {
    guard("GetNumAvailableBeaconLocations", false, || {
        log::once("parties:locations", "ISteamParties: no beacon locations");
        if !count.is_null() {
            // SAFETY: caller passes writable int.
            unsafe { *count = 0 };
        }
        true
    })
}

extern "C" fn locations(_this: *mut Iface, _list: *mut u8, _max: u32) -> bool {
    true
}

extern "C" fn beacon_count(_this: *mut Iface) -> c_int {
    0
}

/// Implemented party slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "GetNumActiveBeacons" => beacon_count as Slot,
        "JoinParty" => join as Slot,
        "CreateBeacon" => create as Slot,
        "ChangeNumOpenSlots" => change_slots as Slot,
        "OnReservationCompleted" => reservation_completed as Slot,
        "CancelReservation" => cancel_reservation as Slot,
        "DestroyBeacon" => destroy as Slot,
        "GetNumAvailableBeaconLocations" => location_count as Slot,
        "GetAvailableBeaconLocations" => locations as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_callback_layout() {
        let mut body = 9u64.to_le_bytes().to_vec();
        put_blob(&mut body, b"+connect 1");
        let b = joined_bytes(5, 1, &body);
        assert_eq!(b.len(), by_os(276, 280));
        assert_eq!(b[by_os(4, 8)], 9);
        let text = by_os(20, 24);
        assert_eq!(&b[text..text + 10], b"+connect 1");
        let failed = joined_bytes(5, 2, &[]);
        assert_eq!((failed[0], failed[by_os(4, 8)]), (2, 5));
    }

    #[test]
    fn locations_follow_the_pack() {
        let mut raw = vec![0u8; by_os(12, 16)];
        raw[0] = 1;
        raw[by_os(4, 8)] = 7;
        // SAFETY: full struct above.
        unsafe {
            assert_eq!(read_location(raw.as_ptr()), (1, 7));
            assert_eq!(read_location(std::ptr::null()), (0, 0));
        }
    }

    #[test]
    fn no_daemon_fails_closed() {
        let this = std::ptr::null_mut();
        assert_eq!(join(this, 5), API_CALL_INVALID);
        assert!(!destroy(this, 5));
        let mut n = 7;
        assert!(location_count(this, &mut n));
        assert_eq!(n, 0);
    }

    #[test]
    fn served_methods_are_in_the_table() {
        let names = aureliaworks_abi::slots("SteamParties002").unwrap();
        let served = names.iter().filter(|n| method(n).is_some()).count();
        assert_eq!(served, 9);
    }
}
