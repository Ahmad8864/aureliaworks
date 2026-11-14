//! `ISteamApps` and `ISteamAppTicket` methods.

use std::ffi::{c_char, c_int, c_void};

use aurelia_steamworks_abi::Slot;

use crate::guard::guard;
use crate::iface::{Iface, pipe_user};
use crate::licensing::{self, TICKET_APP_ID_AT, TICKET_STEAM_ID_AT};
use crate::stubs::SteamIdRet;

extern "C" fn is_subscribed(this: *mut Iface) -> bool {
    guard("BIsSubscribed", false, || {
        let (pipe, user) = pipe_user(this);
        licensing::owns(pipe, user, licensing::app_id())
    })
}

extern "C" fn is_subscribed_app(this: *mut Iface, app: u32) -> bool {
    guard("BIsSubscribedApp", false, || {
        let (pipe, user) = pipe_user(this);
        licensing::owns(pipe, user, app)
    })
}

extern "C" fn is_dlc_installed(this: *mut Iface, app: u32) -> bool {
    guard("BIsDlcInstalled", false, || {
        let (pipe, user) = pipe_user(this);
        licensing::dlc_installed(pipe, user, app)
    })
}

extern "C" fn dlc_count(this: *mut Iface) -> c_int {
    guard("GetDLCCount", 0, || {
        let (pipe, user) = pipe_user(this);
        licensing::dlcs(pipe, user).map_or(0, |l| c_int::try_from(l.len()).unwrap_or(c_int::MAX))
    })
}

extern "C" fn dlc_data_by_index(
    this: *mut Iface,
    index: c_int,
    app: *mut u32,
    available: *mut bool,
    name: *mut c_char,
    name_cap: c_int,
) -> bool {
    guard("BGetDLCDataByIndex", false, || {
        let (pipe, user) = pipe_user(this);
        let Ok(index) = usize::try_from(index) else {
            return false;
        };
        let Some(dlc) = licensing::dlcs(pipe, user).and_then(|l| l.get(index).cloned()) else {
            return false;
        };
        // SAFETY: caller passes valid pointers.
        unsafe {
            if !app.is_null() {
                *app = dlc.app_id;
            }
            if !available.is_null() {
                *available = dlc.available();
            }
            let cap = usize::try_from(name_cap).unwrap_or(0);
            licensing::copy_c_string(&dlc.name, name, cap);
        }
        true
    })
}

extern "C" fn current_game_language(this: *mut Iface) -> *const c_char {
    guard("GetCurrentGameLanguage", c"".as_ptr(), || {
        let (pipe, user) = pipe_user(this);
        let info = licensing::app_info(pipe, user, licensing::app_id());
        licensing::intern(info.as_ref().map_or("", |i| &i.language))
    })
}

/// Daemon's list, else current language.
extern "C" fn available_game_languages(this: *mut Iface) -> *const c_char {
    guard("GetAvailableGameLanguages", c"".as_ptr(), || {
        let (pipe, user) = pipe_user(this);
        if let Some(l) = licensing::languages(pipe, user).filter(|l| !l.available.is_empty()) {
            return licensing::intern(&l.available);
        }
        let info = licensing::app_info(pipe, user, licensing::app_id());
        licensing::intern(info.as_ref().map_or("", |i| &i.language))
    })
}

/// Installed per local manifests, any app.
extern "C" fn is_app_installed(this: *mut Iface, app: u32) -> bool {
    guard("BIsAppInstalled", false, || {
        let (pipe, user) = pipe_user(this);
        licensing::app_info(pipe, user, app).is_some_and(|i| !i.install_dir.is_empty())
    })
}

extern "C" fn app_install_dir(this: *mut Iface, app: u32, out: *mut c_char, cap: u32) -> u32 {
    guard("GetAppInstallDir", 0, || {
        let (pipe, user) = pipe_user(this);
        let Some(info) = licensing::app_info(pipe, user, app) else {
            return 0;
        };
        if info.install_dir.is_empty() {
            return 0;
        }
        let cap = usize::try_from(cap).unwrap_or(0);
        // SAFETY: caller passes `cap` bytes.
        let n = unsafe { licensing::copy_c_string(&info.install_dir, out, cap) };
        u32::try_from(n).unwrap_or(0)
    })
}

extern "C" fn app_build_id(this: *mut Iface) -> c_int {
    guard("GetAppBuildId", 0, || {
        let (pipe, user) = pipe_user(this);
        licensing::app_info(pipe, user, licensing::app_id())
            .map_or(0, |i| c_int::try_from(i.build_id).unwrap_or(0))
    })
}

/// Appmanifest beta; false for public.
extern "C" fn current_beta_name(this: *mut Iface, out: *mut c_char, cap: c_int) -> bool {
    guard("GetCurrentBetaName", false, || {
        let (pipe, user) = pipe_user(this);
        let beta = licensing::app_info(pipe, user, licensing::app_id())
            .map(|i| i.beta)
            .unwrap_or_default();
        let cap = usize::try_from(cap).unwrap_or(0);
        // SAFETY: caller passes `cap` bytes.
        unsafe { licensing::copy_c_string(&beta, out, cap) };
        !beta.is_empty()
    })
}

/// Family Sharing lender, else us.
extern "C" fn app_owner(this: *mut Iface) -> SteamIdRet {
    guard("GetAppOwner", SteamIdRet::default(), || {
        let (pipe, user) = pipe_user(this);
        let owner = licensing::app_owner(pipe, user, licensing::app_id());
        SteamIdRet(owner.to_le_bytes())
    })
}

/// Implemented apps slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "BIsSubscribed" => is_subscribed as Slot,
        "BIsSubscribedApp" => is_subscribed_app as Slot,
        "BIsDlcInstalled" => is_dlc_installed as Slot,
        "GetDLCCount" => dlc_count as Slot,
        "BGetDLCDataByIndex" => dlc_data_by_index as Slot,
        "GetCurrentGameLanguage" => current_game_language as Slot,
        "GetAppInstallDir" => app_install_dir as Slot,
        "GetAvailableGameLanguages" => available_game_languages as Slot,
        "BIsAppInstalled" => is_app_installed as Slot,
        "GetAppBuildId" => app_build_id as Slot,
        "GetCurrentBetaName" => current_beta_name as Slot,
        "GetAppOwner" => app_owner as Slot,
        _ => return None,
    };
    Some(slot)
}

#[allow(clippy::too_many_arguments)]
extern "C" fn ownership_ticket_data(
    this: *mut Iface,
    app: u32,
    out: *mut c_void,
    cap: u32,
    app_at: *mut u32,
    steam_id_at: *mut u32,
    signature_at: *mut u32,
    signature_len: *mut u32,
) -> u32 {
    guard("GetAppOwnershipTicketData", 0, || {
        let (pipe, user) = pipe_user(this);
        let Some(ticket) = licensing::ownership_ticket(pipe, user, app) else {
            return 0;
        };
        let Some(layout) = licensing::ticket_layout(&ticket, app, licensing::steam_id()) else {
            return 0;
        };
        if out.is_null() || usize::try_from(cap).is_ok_and(|c| c < ticket.len()) {
            return 0;
        }
        let as_u32 = |n: usize| u32::try_from(n).unwrap_or(0);
        // SAFETY: caller passes `cap` bytes, pointers.
        unsafe {
            std::ptr::copy_nonoverlapping(ticket.as_ptr(), out.cast::<u8>(), ticket.len());
            for (ptr, value) in [
                (app_at, TICKET_APP_ID_AT),
                (steam_id_at, TICKET_STEAM_ID_AT),
                (signature_at, layout.signature_at),
                (signature_len, layout.signature_len),
            ] {
                if !ptr.is_null() {
                    *ptr = as_u32(value);
                }
            }
        }
        as_u32(ticket.len())
    })
}

/// Implemented app ticket slot.
pub fn ticket_method(name: &str) -> Option<Slot> {
    (name == "GetAppOwnershipTicketData").then_some(ownership_ticket_data as Slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_daemon_fails_closed() {
        let this = std::ptr::null_mut();
        assert!(!is_subscribed(this));
        assert!(!is_subscribed_app(this, 480));
        assert!(!is_dlc_installed(this, 1001));
        assert_eq!(dlc_count(this), 0);
        let mut app = 5u32;
        let mut available = true;
        let mut name = [b'x' as c_char; 4];
        assert!(!dlc_data_by_index(
            this,
            0,
            &mut app,
            &mut available,
            name.as_mut_ptr(),
            4
        ));
        assert_eq!((app, available, name[0]), (5, true, b'x' as c_char));
        // SAFETY: interned strings are C strings.
        let lang = unsafe { std::ffi::CStr::from_ptr(current_game_language(this)) };
        assert!(lang.is_empty());
        assert_eq!(app_install_dir(this, 480, name.as_mut_ptr(), 4), 0);
        assert_eq!(app_build_id(this), 0);
        let mut beta = [b'x' as c_char; 8];
        assert!(!current_beta_name(this, beta.as_mut_ptr(), 8));
        assert_eq!(beta[0], 0, "empty when unknown");
        let mut buf = [0u8; 256];
        let mut at = [9u32; 4];
        let [a, b, c, d] = &mut at;
        let n = ownership_ticket_data(this, 480, buf.as_mut_ptr().cast(), 256, a, b, c, d);
        assert_eq!((n, at), (0, [9; 4]));
    }
}
