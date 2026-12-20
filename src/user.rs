//! `ISteamUser` licensing methods.

use std::ffi::{c_int, c_void};

use aureliaworks_abi::{Slot, SteamApiCall};

use crate::guard::guard;
use crate::iface::{Iface, pipe_user};
use crate::ipc::{self, cmd};
use crate::licensing;
use crate::stubs::SteamIdRet;

/// `EncryptedAppTicketResponse_t` callback ID.
pub const ENCRYPTED_TICKET_RESPONSE: i32 = 154;

extern "C" fn get_steam_id(_this: *mut Iface) -> SteamIdRet {
    guard("GetSteamID", SteamIdRet::default(), || {
        SteamIdRet(licensing::steam_id().to_le_bytes())
    })
}

extern "C" fn get_hsteam_user(this: *mut Iface) -> i32 {
    guard("GetHSteamUser", 0, || pipe_user(this).1)
}

extern "C" fn logged_on(this: *mut Iface) -> bool {
    guard("BLoggedOn", false, || {
        let (pipe, user) = pipe_user(this);
        licensing::logged_on(pipe, user)
    })
}

extern "C" fn request_encrypted_app_ticket(
    this: *mut Iface,
    data: *const c_void,
    size: c_int,
) -> SteamApiCall {
    guard("RequestEncryptedAppTicket", 0, || {
        let (pipe, user) = pipe_user(this);
        let body = match usize::try_from(size) {
            Ok(len) if len > 0 && !data.is_null() => {
                // SAFETY: caller passes `size` bytes.
                unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) }.to_vec()
            }
            _ => Vec::new(),
        };
        let build = |reply: &ipc::Reply| {
            let (result, ticket) = licensing::encrypted_reply(reply);
            crate::log::ticket(
                crate::log::ticket_kind::ENCRYPTED,
                &crate::log::eresult_outcome(result),
            );
            if let Some(ticket) = ticket {
                licensing::store_encrypted(ticket);
            }
            result.to_le_bytes().to_vec()
        };
        ipc::api_call(
            pipe,
            user,
            cmd::ENCRYPTED_APP_TICKET,
            &body,
            ENCRYPTED_TICKET_RESPONSE,
            build,
        )
    })
}

extern "C" fn get_encrypted_app_ticket(
    _this: *mut Iface,
    out: *mut c_void,
    max: c_int,
    written: *mut u32,
) -> bool {
    guard("GetEncryptedAppTicket", false, || {
        let Some(ticket) = licensing::encrypted_ticket() else {
            return false;
        };
        let len = u32::try_from(ticket.len()).unwrap_or(u32::MAX);
        if !written.is_null() {
            // SAFETY: caller passes valid pointer.
            unsafe { *written = len };
        }
        let fits = usize::try_from(max).is_ok_and(|max| max >= ticket.len());
        if out.is_null() || !fits {
            return false;
        }
        // SAFETY: `max` bytes are writable.
        unsafe { std::ptr::copy_nonoverlapping(ticket.as_ptr(), out.cast(), ticket.len()) };
        true
    })
}

/// Implemented user slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "GetSteamID" => sret_slot!(get_steam_id, SteamIdRet),
        "GetHSteamUser" => get_hsteam_user as Slot,
        "BLoggedOn" => logged_on as Slot,
        "RequestEncryptedAppTicket" => request_encrypted_app_ticket as Slot,
        "GetEncryptedAppTicket" => get_encrypted_app_ticket as Slot,
        _ => return None,
    };
    Some(slot)
}

/// Unit check of reply mapping.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Error;
    use crate::licensing::eresult;

    #[test]
    fn encrypted_reply_maps_results() {
        let mut ok = 1u32.to_le_bytes().to_vec();
        ipc::put_blob(&mut ok, &[9, 9]);
        assert_eq!(
            licensing::encrypted_reply(&Ok(ok)),
            (eresult::OK, Some(vec![9, 9]))
        );
        let mut denied = 15u32.to_le_bytes().to_vec();
        ipc::put_blob(&mut denied, &[]);
        assert_eq!(licensing::encrypted_reply(&Ok(denied)), (15, None));
        let mut empty = 1u32.to_le_bytes().to_vec();
        ipc::put_blob(&mut empty, &[]);
        assert_eq!(licensing::encrypted_reply(&Ok(empty)).0, eresult::FAIL);
        let failed = Err(Error::Failed("x".into()));
        assert_eq!(licensing::encrypted_reply(&failed).0, eresult::FAIL);
        let down = Err(Error::Disconnected);
        assert_eq!(licensing::encrypted_reply(&down).0, eresult::NO_CONNECTION);
    }

    #[test]
    fn no_daemon_fails_closed() {
        assert_eq!(get_steam_id(std::ptr::null_mut()), SteamIdRet::default());
        assert!(!logged_on(std::ptr::null_mut()));
        let mut buf = [0u8; 8];
        let mut n = 7u32;
        assert!(!get_encrypted_app_ticket(
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            8,
            &mut n
        ));
        assert_eq!(n, 7);
    }
}
