//! Steam session changes as callbacks.
//!
//! The daemon reports; games get 101-103.

use aureliaworks_abi::HSteamPipe;

use crate::guard::guard;
use crate::licensing;
use crate::log;
use crate::pack::Packed;
use crate::state::state;

/// Callback ids, probe-checked.
pub mod cb {
    pub const CONNECTED: i32 = 101;
    pub const CONNECT_FAILED: i32 = 102;
    pub const DISCONNECTED: i32 = 103;
}

/// Daemon push: session came or went.
pub const PUSH_CONNECTION: u8 = 105;
/// `k_EResultNoConnection`.
const NO_CONNECTION: i32 = 3;

/// Callback for a session change.
fn change(online: bool) -> (i32, Vec<u8>) {
    if online {
        // Empty struct, one byte long.
        (cb::CONNECTED, vec![0])
    } else {
        let data = Packed::new().i32(NO_CONNECTION).finish();
        (cb::DISCONNECTED, data)
    }
}

fn announce(online: bool) {
    let (id, data) = change(online);
    let mut st = state();
    for pipe in st.user_pipes() {
        st.post_callback(pipe, id, &data);
    }
}

/// Daemon push into callbacks.
pub fn on_push(body: &[u8]) {
    guard("session push", (), || {
        let Some(&flag) = body.first() else { return };
        let online = flag != 0;
        log::line(if online {
            "Steam session is back"
        } else {
            "Steam session lost"
        });
        licensing::note_session(online);
        announce(online);
    })
}

/// The daemon itself went away.
pub fn daemon_lost() {
    guard("daemon lost", (), || announce(false));
    crate::game_server::daemon_lost();
}

/// Tells a game it starts offline.
pub fn started_offline(pipe: HSteamPipe) {
    let data = Packed::new().i32(NO_CONNECTION).bool(true).finish();
    state().post_callback(pipe, cb::CONNECT_FAILED, &data);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_layouts() {
        assert_eq!(change(true), (101, vec![0]));
        assert_eq!(change(false), (103, vec![3, 0, 0, 0]));
    }

    #[test]
    fn offline_start_is_queued() {
        let pipe = {
            let mut st = state();
            let pipe = st.create_pipe();
            st.connect_user(pipe);
            pipe
        };
        started_offline(pipe);
        let st = state();
        let msg = st.next_callback(pipe).unwrap();
        assert_eq!(msg.callback, cb::CONNECT_FAILED);
    }
}
