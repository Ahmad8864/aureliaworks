//! Purchases approved outside the overlay.

use aurelia_steamworks_abi::HSteamPipe;

use crate::ipc::Push;
use crate::log;
use crate::state::state;

/// `MicroTxnAuthorizationResponse_t` callback ID.
pub const AUTHORIZATION_RESPONSE: i32 = 152;

/// `MicroTxnAuthorizationResponse_t` bytes.
pub fn authorization_response(app_id: u32, order_id: u64, authorized: bool) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[..4].copy_from_slice(&app_id.to_le_bytes());
    out[4..12].copy_from_slice(&order_id.to_le_bytes());
    out[12] = u8::from(authorized);
    out
}

/// Log prompts; queue decisions.
pub fn deliver(pushes: &[Push]) {
    let pipes = state().user_pipes();
    deliver_to(pushes, &pipes);
}

/// Decisions go to `pipes`.
pub fn deliver_to(pushes: &[Push], pipes: &[HSteamPipe]) {
    for push in pushes {
        match push {
            Push::MicroTxnPending {
                app_id,
                order_id,
                url,
            } => log::line(&format!(
                "purchase {order_id} for app {app_id} needs approval: open {url}, \
                 then run `aurelia microtxn approve {order_id}`"
            )),
            Push::MicroTxnResult {
                app_id,
                order_id,
                authorized,
            } => {
                let data = authorization_response(*app_id, *order_id, *authorized);
                let mut st = state();
                for &pipe in pipes {
                    st.post_callback(pipe, AUTHORIZATION_RESPONSE, &data);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_layout() {
        assert_eq!(
            authorization_response(480, 0x0102_0304_0506_0708, true),
            [0xE0, 1, 0, 0, 8, 7, 6, 5, 4, 3, 2, 1, 1, 0, 0, 0]
        );
    }

    #[test]
    fn decisions_reach_user_pipes() {
        let (with_user, without_user) = {
            let mut st = state();
            let a = st.create_pipe();
            st.connect_user(a);
            (a, st.create_pipe())
        };
        let pending = Push::MicroTxnPending {
            app_id: 480,
            order_id: 9,
            url: "https://checkout.steampowered.com/checkout/approvetxn/1/".into(),
        };
        let result = Push::MicroTxnResult {
            app_id: 480,
            order_id: 9,
            authorized: false,
        };
        assert!(state().user_pipes().contains(&with_user));
        assert!(!state().user_pipes().contains(&without_user));
        deliver_to(&[pending, result, Push::Unknown(7)], &[with_user]);
        let mut st = state();
        let msg = st.next_callback(with_user).expect("callback queued");
        assert_eq!({ msg.callback }, AUTHORIZATION_RESPONSE);
        let data = unsafe { std::slice::from_raw_parts(msg.param, msg.param_size as usize) };
        assert_eq!(data, authorization_response(480, 9, false));
        st.free_last_callback(with_user);
        assert!(st.next_callback(with_user).is_none());
        assert!(st.next_callback(without_user).is_none());
    }
}
