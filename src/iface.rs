//! Interface objects and their vtables.

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, c_char, c_void};
use std::sync::{LazyLock, Mutex};

use aureliaworks_abi::{
    HSteamPipe, HSteamUser, KNOWN_INTERFACES, Slot, VTABLES, family, return_kind, slots,
    tableless_return_kind,
};

use crate::stubs::{self, STUB_SLOTS};
use crate::{
    apps, auth_sessions, auth_tickets, client, client_only, friends, log, matchmaking,
    remote_storage, trace, ugc, user, user_stats, utils,
};

/// C++ object: vtable pointer first.
#[repr(C)]
pub struct Iface {
    vtable: *const Slot,
    pub version: &'static str,
    pub pipe: HSteamPipe,
    pub user: HSteamUser,
}

/// Method name of a slot.
pub fn method_name(version: &str, index: usize) -> Option<&'static str> {
    slots(version).and_then(|s| s.get(index).copied())
}

/// Logs an unimplemented call once.
pub fn report_stub(this: *const Iface, index: usize, outcome: &str) {
    if this.is_null() {
        return;
    }
    // SAFETY: stubs live in our vtables.
    let version = unsafe { (*this).version };
    if client_only::is_client_only(version) {
        // Zero is the answer here.
        log::once(
            &format!("client-only:{version}"),
            &format!("{version} is not available without the Steam client"),
        );
        return;
    }
    let method = method_name(version, index).unwrap_or("?");
    log::once(
        &format!("stub:{version}:{index}"),
        &format!("unimplemented: {version}::{method} (slot {index}) {outcome}"),
    );
}

/// Static name for a supported version.
pub fn intern(version: &str) -> Option<&'static str> {
    VTABLES
        .iter()
        .map(|(v, _)| *v)
        .chain(KNOWN_INTERFACES.iter().copied())
        .find(|v| *v == version)
}

/// Number of at most three digits.
fn number(version: &str) -> Option<u32> {
    let digits = &version[family(version).len()..];
    (digits.len() == 3).then(|| digits.parse().ok()).flatten()
}

/// Newest tabled version below an unknown one.
///
/// Families mostly append methods.
pub fn nearest(version: &str) -> Option<&'static str> {
    let wanted = number(version)?;
    // Wrong client pipes are worse.
    if family(version) == "SteamClient" {
        return None;
    }
    VTABLES
        .iter()
        .map(|(v, _)| *v)
        .filter(|v| family(v) == family(version))
        .filter_map(|v| number(v).filter(|n| *n < wanted).map(|n| (n, v)))
        .max()
        .map(|(_, v)| v)
}

/// Known version, else the nearest.
pub fn resolve(version: &str) -> Option<&'static str> {
    if let Some(version) = intern(version) {
        return Some(version);
    }
    let found = nearest(version);
    match found {
        Some(near) => log::once(
            &format!("nearest:{version}"),
            &format!("unknown interface {version}, serving {near} instead"),
        ),
        None => log::once(&format!("missing:{version}"), &log::missing(version)),
    };
    found
}

fn implemented(version: &str, method: &str) -> Option<Slot> {
    if version.starts_with("SteamClient") {
        client::method(method)
    } else if version.starts_with("SteamUtils") {
        utils::method(version, method)
    } else if version.starts_with("SteamFriends") {
        friends::method(version, method)
    } else if version.starts_with("SteamUser") {
        user::method(method)
            .or_else(|| auth_tickets::method(version, method))
            .or_else(|| crate::account::method(method))
            .or_else(|| crate::voice::method(version, method))
            .or_else(|| auth_sessions::method(method))
    } else if version.starts_with("SteamGameServerStats") {
        crate::game_server_stats::method(method)
    } else if version.starts_with("SteamGameServer")
        || version.starts_with("SteamMasterServerUpdater")
    {
        crate::game_server::method(version, method)
            .or_else(|| auth_tickets::server_method(method))
            .or_else(|| auth_sessions::method(method))
    } else if version.starts_with("STEAMAPPS_INTERFACE_VERSION") {
        apps::method(version, method)
    } else if version.starts_with("STEAMAPPTICKET_INTERFACE_VERSION") {
        apps::ticket_method(method)
    } else if version.starts_with("STEAMREMOTESTORAGE_INTERFACE_VERSION") {
        remote_storage::method(version, method)
    } else if version.starts_with("SteamNetworkingSockets")
        || version.starts_with("SteamNetworkingUtils")
    {
        crate::networking::method(version, method)
    } else if family(version) == "SteamNetworking" {
        crate::p2p::method(version, method)
    } else if version.starts_with("SteamMatchMakingServers") {
        crate::servers::method(method)
    } else if version == "SteamMatchMaking009" {
        matchmaking::method(method)
    } else if version.starts_with("STEAMUSERSTATS_INTERFACE_VERSION") {
        user_stats::method(version, method)
    } else if version.starts_with("STEAMSCREENSHOTS_INTERFACE_VERSION") {
        crate::screenshots::method(method)
    } else if version.starts_with("STEAMTIMELINE_INTERFACE_V") {
        crate::timeline::method(version, method).or_else(|| client_only::method(version, method))
    } else if version.starts_with("SteamGameCoordinator") {
        crate::coordinator::method(method)
    } else if version.starts_with("STEAMINVENTORY_INTERFACE_V") {
        crate::inventory::method(version, method)
    } else if version.starts_with("SteamParties") {
        crate::parties::method(method)
    } else if version.starts_with("STEAMHTTP_INTERFACE_VERSION") {
        crate::http::method(method)
    } else if version.starts_with("STEAMUGC_INTERFACE_VERSION") {
        ugc::method(version, method)
    } else if matches!(
        version,
        "SteamInput006" | "SteamInput007" | "SteamController008"
    ) {
        crate::input::method(method)
    } else {
        client_only::method(version, method)
    }
}

/// Interface version of an object.
pub fn version_of(this: *const Iface) -> Option<&'static str> {
    if this.is_null() {
        return None;
    }
    // SAFETY: always our own object.
    Some(unsafe { (*this).version })
}

/// Pipe and user of an object.
pub fn pipe_user(this: *const Iface) -> (HSteamPipe, HSteamUser) {
    if this.is_null() {
        return (0, 0);
    }
    // SAFETY: always our own object.
    unsafe { ((*this).pipe, (*this).user) }
}

fn build_vtable(version: &'static str) -> Box<[Slot]> {
    match slots(version) {
        Some(names) => names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let slot = implemented(version, name)
                    .unwrap_or_else(|| stubs::slot(i, return_kind(version, name)));
                if trace::enabled() {
                    trace::wrap(version, i, name, slot)
                } else {
                    slot
                }
            })
            .collect(),
        None => (0..STUB_SLOTS)
            .map(|i| stubs::slot(i, tableless_return_kind(version, i)))
            .collect(),
    }
}

#[derive(Default)]
struct Registry {
    vtables: HashMap<&'static str, usize>,
    objects: HashMap<(&'static str, HSteamPipe, HSteamUser), usize>,
    addresses: HashSet<usize>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Mutex::default);

/// Warning for unsupported networking interfaces.
pub fn networking_warning(version: &str) -> Option<String> {
    let networking =
        version.starts_with("SteamNetworking") && !version.starts_with("SteamNetworkingUtils");
    let networking = networking && !crate::networking::serves(version);
    networking.then(|| networking_line(version))
}

/// Log line Aurelia's parser reads.
pub fn networking_line(version: &str) -> String {
    format!(
        "{}{version}: no Steam Datagram Relay, P2P only \
         over direct or ICE paths, so its multiplayer may not connect",
        log::marker::NETWORKING
    )
}

/// Object for version, or null.
pub fn object(version: &str, pipe: HSteamPipe, user: HSteamUser) -> *mut c_void {
    if let Some(warning) = networking_warning(version) {
        log::once(&format!("networking:{version}"), &warning);
    }
    let Some(version) = resolve(version) else {
        return std::ptr::null_mut();
    };
    let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ptr) = reg.objects.get(&(version, pipe, user)) {
        return *ptr as *mut c_void;
    }
    if !version.starts_with("SteamClient") && slots(version).is_none() {
        log::once(
            &format!("tableless:{version}"),
            &format!("interface without method table: {version}, all calls return 0"),
        );
    }
    let vtable = *reg
        .vtables
        .entry(version)
        .or_insert_with(|| Box::leak(build_vtable(version)).as_ptr() as usize);
    let obj = Box::into_raw(Box::new(Iface {
        vtable: vtable as *const Slot,
        version,
        pipe,
        user,
    }));
    reg.objects.insert((version, pipe, user), obj as usize);
    reg.addresses.insert(obj as usize);
    drop(reg);
    if version.starts_with("STEAMUSERSTATS_INTERFACE_VERSION") {
        user_stats::on_created(version, pipe, user);
    }
    obj.cast()
}

/// True for our interface objects.
#[cfg(any(target_arch = "x86", test))]
pub fn is_object(addr: usize) -> bool {
    let reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    reg.addresses.contains(&addr)
}

/// Reads a C string, lossy.
///
/// # Safety
/// `ptr` null or C string.
pub unsafe fn c_str(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: caller passes C string.
    Some(
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned(),
    )
}

#[cfg(test)]
pub(crate) fn vtable_of(obj: *mut c_void) -> &'static [Slot] {
    // SAFETY: obj came from `object`.
    let iface = unsafe { &*(obj as *const Iface) };
    let len = slots(iface.version).map_or(STUB_SLOTS, <[_]>::len);
    // SAFETY: leaked vtable, table-sized.
    unsafe { std::slice::from_raw_parts(iface.vtable, len) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aureliaworks_abi::{Ret, TABLELESS_STRING_SLOTS};

    type StubFn = extern "C" fn(*const Iface) -> u64;

    #[test]
    fn every_table_fits_the_stubs() {
        for (version, names) in VTABLES {
            assert!(names.len() <= STUB_SLOTS, "{version}");
        }
    }

    #[test]
    fn objects_are_cached_per_pipe_and_user() {
        let a = object("SteamApps008", 1, 1);
        assert!(a.is_null(), "unknown version string");
        let a = object("STEAMAPPS_INTERFACE_VERSION008", 1, 1);
        let b = object("STEAMAPPS_INTERFACE_VERSION008", 1, 1);
        let c = object("STEAMAPPS_INTERFACE_VERSION008", 2, 1);
        assert!(!a.is_null());
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(vtable_of(a).len(), 33);
    }

    #[test]
    fn stubs_return_zero() {
        let obj = object("STEAMAPPS_INTERFACE_VERSION008", 3, 3);
        let first: StubFn = unsafe { std::mem::transmute(vtable_of(obj)[0]) };
        assert_eq!(first(obj.cast()), 0);
    }

    #[test]
    fn tableless_known_interface_gets_stubs() {
        let version = KNOWN_INTERFACES
            .iter()
            .find(|v| slots(v).is_none())
            .expect("a tableless known interface");
        let obj = object(version, 4, 4);
        assert!(!obj.is_null());
        let table = vtable_of(obj);
        assert_eq!(table.len(), STUB_SLOTS);
        let last: StubFn = unsafe { std::mem::transmute(table[STUB_SLOTS - 1]) };
        assert_eq!(last(obj.cast()), 0);
    }

    #[test]
    fn steam_id_methods_get_typed_stubs() {
        let version = "SteamFriends017";
        let obj = object(version, 5, 5);
        let index = slots(version)
            .unwrap()
            .iter()
            .position(|m| *m == "GetClanOwner")
            .unwrap();
        assert_eq!(vtable_of(obj)[index], stubs::slot(index, Ret::SteamId));
        assert!(is_object(obj as usize));
        assert!(!is_object(obj as usize + 1));
    }

    #[test]
    fn every_ugc_version_serves_queries() {
        for v in 1..=21 {
            let version = format!("STEAMUGC_INTERFACE_VERSION{v:03}");
            for name in ["SendQueryUGCRequest", "GetQueryUGCResult"] {
                assert!(
                    slots(&version).unwrap().contains(&name),
                    "{version}::{name}"
                );
                assert!(implemented(&version, name).is_some(), "{version}::{name}");
            }
        }
    }

    #[test]
    fn unknown_version_borrows_the_nearest() {
        let obj = object("SteamFriends019", 7, 7);
        assert!(!obj.is_null());
        assert_eq!(version_of(obj.cast()), Some("SteamFriends018"));
        assert!(!log::once("nearest:SteamFriends019", "logged above"));
        assert_eq!(nearest("SteamUtils099"), Some("SteamUtils011"));
        // A gap takes the one below.
        assert_eq!(
            nearest("STEAMUGC_INTERFACE_VERSION022"),
            Some("STEAMUGC_INTERFACE_VERSION021")
        );
        for v in [
            "SteamFoo003",
            "SteamFriends",
            "SteamClient099",
            "x",
            "SteamUser1",
        ] {
            assert_eq!(nearest(v), None, "{v}");
        }
        assert!(object("SteamFoo003", 7, 7).is_null());
    }

    #[test]
    fn networking_interfaces_warn() {
        for version in ["SteamNetworking006", "SteamNetworkingSocketsSerialized003"] {
            let warning = networking_warning(version).expect(version);
            assert!(warning.contains(version));
            assert!(warning.contains("multiplayer may not connect"));
        }
        for version in ["SteamNetworkingSockets012", "SteamNetworkingMessages002"] {
            assert_eq!(networking_warning(version).is_none(), cfg!(gns));
        }
        assert_eq!(networking_warning("SteamNetworkingUtils004"), None);
        assert_eq!(networking_warning("SteamUser021"), None);
    }

    #[test]
    fn networking_objects_still_served() {
        let obj = object("SteamNetworking006", 6, 6);
        assert!(!obj.is_null());
    }

    /// Six zero args beyond `this`.
    type AnyStrFn = extern "C" fn(*const c_void, u64, u64, u64, u64, u64, u64) -> *const c_char;

    #[test]
    fn string_slots_never_return_null() {
        let mut checked = 0;
        for (n, (version, names)) in VTABLES.iter().enumerate() {
            let pipe = 1000 + n as i32;
            let obj = object(version, pipe, pipe);
            assert!(!obj.is_null(), "{version}");
            let table = vtable_of(obj);
            for (i, name) in names.iter().enumerate() {
                // Valve returns NULL: no nickname.
                if return_kind(version, name) != Ret::Str || *name == "GetPlayerNickname" {
                    continue;
                }
                // SAFETY: extra zero args are ignored.
                let f: AnyStrFn = unsafe { std::mem::transmute(table[i]) };
                let ptr = f(obj, 0, 0, 0, 0, 0, 0);
                assert!(!ptr.is_null(), "{version}::{name} returned NULL");
                checked += 1;
            }
        }
        assert!(checked > 50, "{checked}");
    }

    #[test]
    fn tableless_string_slots_never_return_null() {
        let mut checked = 0;
        for (n, (version, indexes)) in TABLELESS_STRING_SLOTS.iter().enumerate() {
            let pipe = 3000 + n as i32;
            let obj = object(version, pipe, pipe);
            assert!(!obj.is_null(), "{version}");
            let table = vtable_of(obj);
            for &i in *indexes {
                // SAFETY: extra zero args are ignored.
                let f: AnyStrFn = unsafe { std::mem::transmute(table[i]) };
                assert!(!f(obj, 0, 0, 0, 0, 0, 0).is_null(), "{version} slot {i}");
                checked += 1;
            }
        }
        assert!(checked >= 30, "{checked}");
    }

    #[test]
    fn method_names_resolve() {
        assert_eq!(method_name("SteamClient023", 0), Some("CreateSteamPipe"));
        assert_eq!(method_name("SteamClient023", 999), None);
    }
}
