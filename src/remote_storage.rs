//! `ISteamRemoteStorage` file methods.

use std::ffi::{c_char, c_void};

use aurelia_steamworks_abi::Slot;

use crate::cloud;
use crate::guard::guard;
use crate::iface::{Iface, pipe_user};
use crate::licensing;
use crate::log;

/// Store of the object's pipe.
fn store(this: *mut Iface) -> Option<cloud::Store> {
    let (pipe, user) = pipe_user(this);
    cloud::store(pipe, user)
}

/// # Safety
/// `name` null or a C string.
unsafe fn name_of(name: *const c_char) -> Option<String> {
    // SAFETY: forwarded caller contract.
    unsafe { crate::iface::c_str(name) }
}

extern "C" fn file_write(
    this: *mut Iface,
    name: *const c_char,
    data: *const c_void,
    len: i32,
) -> bool {
    guard("FileWrite", false, || {
        // SAFETY: caller passes a C string.
        let Some(name) = (unsafe { name_of(name) }) else {
            return false;
        };
        let Ok(len) = usize::try_from(len) else {
            return false;
        };
        if data.is_null() && len > 0 {
            return false;
        }
        let bytes = if len == 0 {
            &[][..]
        } else {
            // SAFETY: caller passes `len` bytes.
            unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) }
        };
        store(this).is_some_and(|s| s.write(&name, bytes))
    })
}

extern "C" fn file_read(this: *mut Iface, name: *const c_char, out: *mut c_void, cap: i32) -> i32 {
    guard("FileRead", 0, || {
        // SAFETY: caller passes a C string.
        let Some(name) = (unsafe { name_of(name) }) else {
            return 0;
        };
        let cap = usize::try_from(cap).unwrap_or(0);
        if out.is_null() || cap == 0 {
            return 0;
        }
        // SAFETY: caller passes `cap` writable bytes.
        let buf = unsafe { std::slice::from_raw_parts_mut(out.cast::<u8>(), cap) };
        store(this)
            .and_then(|s| s.read(&name, buf))
            .map_or(0, |n| i32::try_from(n).unwrap_or(i32::MAX))
    })
}

extern "C" fn file_exists(this: *mut Iface, name: *const c_char) -> bool {
    guard("FileExists", false, || {
        // SAFETY: caller passes a C string.
        let name = unsafe { name_of(name) };
        name.zip(store(this)).is_some_and(|(n, s)| s.exists(&n))
    })
}

extern "C" fn file_size(this: *mut Iface, name: *const c_char) -> i32 {
    guard("GetFileSize", 0, || {
        // SAFETY: caller passes a C string.
        let name = unsafe { name_of(name) };
        name.zip(store(this))
            .and_then(|(n, s)| s.size(&n))
            .map_or(0, |n| i32::try_from(n).unwrap_or(i32::MAX))
    })
}

extern "C" fn file_timestamp(this: *mut Iface, name: *const c_char) -> i64 {
    guard("GetFileTimestamp", 0, || {
        // SAFETY: caller passes a C string.
        let name = unsafe { name_of(name) };
        name.zip(store(this))
            .and_then(|(n, s)| s.timestamp(&n))
            .unwrap_or(0)
    })
}

/// Deleting needs Cloud-side deletes.
extern "C" fn file_delete(_this: *mut Iface, name: *const c_char) -> bool {
    guard("FileDelete", false, || {
        // SAFETY: caller passes a C string.
        let name = unsafe { name_of(name) }.unwrap_or_default();
        log::line(&format!("Cloud delete of {name} not supported; refused"));
        false
    })
}

extern "C" fn file_count(this: *mut Iface) -> i32 {
    guard("GetFileCount", 0, || {
        let (pipe, user) = pipe_user(this);
        i32::try_from(cloud::refresh_listing(pipe, user)).unwrap_or(i32::MAX)
    })
}

extern "C" fn file_name_and_size(this: *mut Iface, index: i32, size: *mut i32) -> *const c_char {
    guard("GetFileNameAndSize", c"".as_ptr(), || {
        let (pipe, user) = pipe_user(this);
        let entry = usize::try_from(index)
            .ok()
            .and_then(|i| cloud::listed(pipe, user, i));
        let (name, bytes) = entry.unwrap_or_default();
        if !size.is_null() {
            // SAFETY: caller passes writable int.
            unsafe { *size = i32::try_from(bytes).unwrap_or(i32::MAX) };
        }
        licensing::intern(&name)
    })
}

extern "C" fn cloud_enabled(this: *mut Iface) -> bool {
    guard("IsCloudEnabled", false, || {
        let (pipe, user) = pipe_user(this);
        cloud::info(pipe, user).is_some_and(|i| i.enabled)
    })
}

extern "C" fn set_cloud_enabled(_this: *mut Iface, enabled: bool) {
    guard("SetCloudEnabledForApp", (), || {
        log::line(&format!(
            "SetCloudEnabledForApp({enabled}) ignored; use Aurelia's settings"
        ));
    })
}

/// Implemented remote storage slot.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "FileWrite" => file_write as Slot,
        "FileRead" => file_read as Slot,
        "FileExists" => file_exists as Slot,
        // Present locally is closest.
        "FilePersisted" => file_exists as Slot,
        "GetFileSize" => file_size as Slot,
        "GetFileTimestamp" => file_timestamp as Slot,
        "FileDelete" | "FileForget" => file_delete as Slot,
        "GetFileCount" => file_count as Slot,
        "GetFileNameAndSize" => file_name_and_size as Slot,
        "IsCloudEnabledForAccount" | "IsCloudEnabledForApp" => cloud_enabled as Slot,
        "SetCloudEnabledForApp" => set_cloud_enabled as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_daemon_fails_closed() {
        let this = std::ptr::null_mut();
        let name = c"save.dat".as_ptr();
        let data = [1u8, 2, 3];
        assert!(!file_write(this, name, data.as_ptr().cast(), 3));
        let mut out = [9u8; 4];
        assert_eq!(file_read(this, name, out.as_mut_ptr().cast(), 4), 0);
        assert_eq!(out, [9; 4]);
        assert!(!file_exists(this, name));
        assert_eq!(file_size(this, name), 0);
        assert_eq!(file_timestamp(this, name), 0);
        assert!(!file_delete(this, name));
        assert_eq!(file_count(this), 0);
        let mut size = 7;
        // SAFETY: interned strings are C strings.
        let listed = unsafe { std::ffi::CStr::from_ptr(file_name_and_size(this, 0, &mut size)) };
        assert!(listed.is_empty());
        assert_eq!(size, 0);
        assert!(!cloud_enabled(this));
        set_cloud_enabled(this, true);
    }

    #[test]
    fn every_version_wires_file_methods() {
        for n in 1..=16 {
            let version = format!("STEAMREMOTESTORAGE_INTERFACE_VERSION{n:03}");
            let names = aurelia_steamworks_abi::slots(&version).unwrap();
            for needed in [
                "FileWrite",
                "FileRead",
                "GetFileCount",
                "GetFileNameAndSize",
            ] {
                assert!(names.contains(&needed), "{version} {needed}");
                assert!(method(needed).is_some());
            }
        }
    }
}
