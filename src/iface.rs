//! Interface objects and their vtables.

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::sync::{LazyLock, Mutex};

use aurelia_steamworks_abi::{HSteamPipe, HSteamUser, KNOWN_INTERFACES, Slot, VTABLES, slots};

use crate::{client, guard::guard, log, utils};

/// C++ object: vtable pointer first.
#[repr(C)]
pub struct Iface {
    vtable: *const Slot,
    pub version: &'static str,
    pub pipe: HSteamPipe,
    pub user: HSteamUser,
}

type StubFn = extern "C" fn(*const Iface) -> u64;

/// Slots for tableless known interfaces.
pub const STUB_SLOTS: usize = 256;

extern "C" fn stub<const N: usize>(this: *const Iface) -> u64 {
    guard("stub", 0, || {
        report_stub(this, N);
        0
    })
}

macro_rules! stub_row {
    ($r:literal) => {
        [
            stub::<{ $r * 16 }>,
            stub::<{ $r * 16 + 1 }>,
            stub::<{ $r * 16 + 2 }>,
            stub::<{ $r * 16 + 3 }>,
            stub::<{ $r * 16 + 4 }>,
            stub::<{ $r * 16 + 5 }>,
            stub::<{ $r * 16 + 6 }>,
            stub::<{ $r * 16 + 7 }>,
            stub::<{ $r * 16 + 8 }>,
            stub::<{ $r * 16 + 9 }>,
            stub::<{ $r * 16 + 10 }>,
            stub::<{ $r * 16 + 11 }>,
            stub::<{ $r * 16 + 12 }>,
            stub::<{ $r * 16 + 13 }>,
            stub::<{ $r * 16 + 14 }>,
            stub::<{ $r * 16 + 15 }>,
        ]
    };
}

const STUBS: [[StubFn; 16]; 16] = [
    stub_row!(0),
    stub_row!(1),
    stub_row!(2),
    stub_row!(3),
    stub_row!(4),
    stub_row!(5),
    stub_row!(6),
    stub_row!(7),
    stub_row!(8),
    stub_row!(9),
    stub_row!(10),
    stub_row!(11),
    stub_row!(12),
    stub_row!(13),
    stub_row!(14),
    stub_row!(15),
];

fn stub_slot(index: usize) -> Slot {
    STUBS[index / 16][index % 16] as Slot
}

/// Method name of a slot.
pub fn method_name(version: &str, index: usize) -> Option<&'static str> {
    slots(version).and_then(|s| s.get(index).copied())
}

fn report_stub(this: *const Iface, index: usize) {
    if this.is_null() {
        return;
    }
    // SAFETY: stubs live in our vtables.
    let version = unsafe { (*this).version };
    let method = method_name(version, index).unwrap_or("?");
    log::once(
        &format!("stub:{version}:{index}"),
        &format!("unimplemented: {version}::{method} (slot {index}) returns 0"),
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

fn implemented(version: &str, method: &str) -> Option<Slot> {
    if version.starts_with("SteamClient") {
        client::method(method)
    } else if version.starts_with("SteamUtils") {
        utils::method(method)
    } else {
        None
    }
}

fn build_vtable(version: &str) -> Box<[Slot]> {
    match slots(version) {
        Some(names) => names
            .iter()
            .enumerate()
            .map(|(i, name)| implemented(version, name).unwrap_or_else(|| stub_slot(i)))
            .collect(),
        None => (0..STUB_SLOTS).map(stub_slot).collect(),
    }
}

#[derive(Default)]
struct Registry {
    vtables: HashMap<&'static str, usize>,
    objects: HashMap<(&'static str, HSteamPipe, HSteamUser), usize>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Mutex::default);

/// Object for version, or null.
pub fn object(version: &str, pipe: HSteamPipe, user: HSteamUser) -> *mut c_void {
    let Some(version) = intern(version) else {
        log::once(
            &format!("missing:{version}"),
            &format!("missing interface: {version}"),
        );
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
    obj.cast()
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

    #[test]
    fn every_table_fits_the_stubs() {
        for (version, names) in VTABLES {
            assert!(names.len() <= STUB_SLOTS, "{version}");
        }
    }

    #[test]
    fn stub_slots_are_distinct() {
        let mut seen = std::collections::HashSet::new();
        assert!((0..STUB_SLOTS).all(|i| seen.insert(stub_slot(i) as usize)));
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
    fn method_names_resolve() {
        assert_eq!(method_name("SteamClient023", 0), Some("CreateSteamPipe"));
        assert_eq!(method_name("SteamClient023", 999), None);
    }
}
