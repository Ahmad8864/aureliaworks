//! `ISteamUser` account facts.

use std::ffi::{c_char, c_int};

use aureliaworks_abi::{API_CALL_INVALID, Slot, SteamApiCall};

use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user};
use crate::ipc::{Fields, put_blob};
use crate::licensing::{self, eresult};
use crate::pack::Packed;
use crate::state::state;
use crate::{activity, cloud, game_calls};

/// Callback ids, probe-checked.
pub mod cb {
    pub const STORE_AUTH_URL: i32 = 165;
    pub const MARKET: i32 = 166;
    pub const DURATION_CONTROL: i32 = 167;
}

/// `StoreAuthURLResponse_t` text size.
const URL_MAX: usize = 512;

/// Order of the facts reply.
#[derive(Clone, Copy)]
enum Fact {
    PhoneVerified,
    TwoFactor,
    PhoneIdentifying,
    PhoneNeedsVerification,
}

fn fact_in(body: &[u8], fact: Fact) -> bool {
    body.get(fact as usize).is_some_and(|b| *b != 0)
}

fn fact(this: *mut Iface, fact: Fact) -> bool {
    let (pipe, user) = pipe_user(this);
    game_calls::cached(pipe, user, game_calls::cmd::ACCOUNT_FACTS)
        .is_some_and(|body| fact_in(&body, fact))
}

extern "C" fn steam_level(this: *mut Iface) -> c_int {
    guard("GetPlayerSteamLevel", 0, || {
        let (pipe, user) = pipe_user(this);
        let body = game_calls::cached(pipe, user, game_calls::cmd::STEAM_LEVEL);
        body.and_then(|b| Fields::new(&b).u64())
            .and_then(|level| c_int::try_from(level).ok())
            .unwrap_or(0)
    })
}

extern "C" fn phone_verified(this: *mut Iface) -> bool {
    guard("BIsPhoneVerified", false, || {
        fact(this, Fact::PhoneVerified)
    })
}

extern "C" fn two_factor(this: *mut Iface) -> bool {
    guard("BIsTwoFactorEnabled", false, || fact(this, Fact::TwoFactor))
}

extern "C" fn phone_identifying(this: *mut Iface) -> bool {
    guard("BIsPhoneIdentifying", false, || {
        fact(this, Fact::PhoneIdentifying)
    })
}

extern "C" fn phone_requires(this: *mut Iface) -> bool {
    guard("BIsPhoneRequiringVerification", false, || {
        fact(this, Fact::PhoneNeedsVerification)
    })
}

/// `StoreAuthURLResponse_t`; empty when refused.
fn store_url_bytes(body: &[u8]) -> Vec<u8> {
    let url = Fields::new(body).blob().unwrap_or_default();
    // A cut URL is useless.
    let url = if url.len() < URL_MAX { url } else { &[] };
    Packed::new().bytes(url, URL_MAX).finish()
}

extern "C" fn store_auth_url(this: *mut Iface, url: *const c_char) -> SteamApiCall {
    guard("RequestStoreAuthURL", API_CALL_INVALID, || {
        let (pipe, user) = pipe_user(this);
        // SAFETY: caller passes a C string.
        let url = unsafe { iface::c_str(url) }.unwrap_or_default();
        let mut body = Vec::new();
        put_blob(&mut body, url.as_bytes());
        game_calls::api_call(
            pipe,
            user,
            game_calls::cmd::STORE_AUTH_URL,
            &body,
            cb::STORE_AUTH_URL,
            |_, body| store_url_bytes(body),
        )
    })
}

/// Unknown here, so a failed call.
extern "C" fn market_eligibility(this: *mut Iface) -> SteamApiCall {
    guard("GetMarketEligibility", API_CALL_INVALID, || {
        let data = Packed::new()
            .bool(false)
            .u32(0)
            .u32(0)
            .i32(0)
            .i32(0)
            .finish();
        crate::client_only::failed_call(this, cb::MARKET, &data)
    })
}

/// `DurationControl_t` without limits.
fn duration_bytes(app: u32) -> Vec<u8> {
    Packed::new()
        .i32(eresult::OK)
        .u32(app)
        .bool(false)
        .i32(0)
        .i32(0)
        .i32(0)
        .i32(0)
        .i32(0)
        .finish()
}

/// Play limits only exist in China.
extern "C" fn duration_control(this: *mut Iface) -> SteamApiCall {
    guard("GetDurationControl", API_CALL_INVALID, || {
        let (pipe, _) = pipe_user(this);
        let data = duration_bytes(licensing::app_id());
        let mut s = state();
        let call = s.start_call(pipe);
        if call != API_CALL_INVALID {
            s.finish_call(call, cb::DURATION_CONTROL, &data, false);
        }
        call
    })
}

extern "C" fn online_state(_this: *mut Iface, _state: c_int) -> bool {
    true
}

/// `userdata/<account>/<app>/local`, like Steam.
fn local_folder(remote: &std::path::Path) -> Option<std::path::PathBuf> {
    Some(remote.parent()?.join("local"))
}

extern "C" fn user_data_folder(this: *mut Iface, out: *mut c_char, cap: c_int) -> bool {
    guard("GetUserDataFolder", false, || {
        let (pipe, user) = pipe_user(this);
        let Some(dir) = cloud::info(pipe, user).and_then(|i| local_folder(&i.dir)) else {
            return false;
        };
        let text = dir.to_string_lossy();
        let cap = usize::try_from(cap).unwrap_or(0);
        if out.is_null() || cap <= text.len() || std::fs::create_dir_all(&dir).is_err() {
            return false;
        }
        // SAFETY: caller passes `cap` bytes.
        unsafe { licensing::copy_c_string(&text, out, cap) };
        true
    })
}

extern "C" fn behind_nat(_this: *mut Iface) -> bool {
    guard("BIsBehindNAT", true, activity::behind_nat)
}

/// Implemented account slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "GetPlayerSteamLevel" => steam_level as Slot,
        "BIsPhoneVerified" => phone_verified as Slot,
        "BIsTwoFactorEnabled" => two_factor as Slot,
        "BIsPhoneIdentifying" => phone_identifying as Slot,
        "BIsPhoneRequiringVerification" => phone_requires as Slot,
        "RequestStoreAuthURL" => store_auth_url as Slot,
        "GetMarketEligibility" => market_eligibility as Slot,
        "GetDurationControl" => duration_control as Slot,
        "BSetDurationControlOnlineState" => online_state as Slot,
        "GetUserDataFolder" => user_data_folder as Slot,
        "BIsBehindNAT" => behind_nat as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fact_order_matches_the_daemon() {
        let body = [0, 1, 0, 1];
        assert!(!fact_in(&body, Fact::PhoneVerified));
        assert!(fact_in(&body, Fact::TwoFactor));
        assert!(!fact_in(&body, Fact::PhoneIdentifying));
        assert!(fact_in(&body, Fact::PhoneNeedsVerification));
        assert!(!fact_in(&[], Fact::PhoneVerified));
    }

    #[test]
    fn callback_layouts() {
        let mut body = Vec::new();
        put_blob(&mut body, b"https://x");
        let url = store_url_bytes(&body);
        assert_eq!((url.len(), &url[..10]), (512, &b"https://x\0"[..]));
        let mut long = Vec::new();
        put_blob(&mut long, &[b'a'; 600]);
        assert_eq!(store_url_bytes(&long), vec![0; 512]);
        assert_eq!(store_url_bytes(&[]), vec![0; 512]);
        let d = duration_bytes(480);
        assert_eq!(d.len(), 32);
        assert_eq!((d[0], &d[4..8], d[8]), (1, &480u32.to_le_bytes()[..], 0));
    }

    #[test]
    fn data_folder_sits_beside_remote() {
        let remote = std::path::Path::new("/s/userdata/1/480/remote");
        let local = local_folder(remote).unwrap();
        assert_eq!(local, std::path::Path::new("/s/userdata/1/480/local"));
    }

    #[test]
    fn no_daemon_fails_closed() {
        let this = std::ptr::null_mut();
        assert_eq!(steam_level(this), 0);
        assert!(!phone_verified(this) && !two_factor(this));
        assert!(!phone_identifying(this) && !phone_requires(this));
        let mut out = [0 as c_char; 64];
        assert!(!user_data_folder(this, out.as_mut_ptr(), 64));
    }
}
