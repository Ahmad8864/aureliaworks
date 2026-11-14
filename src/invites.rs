//! Game invites and join requests.
//!
//! Invites go out through the daemon;
//! joins come back as pushes.

use std::ffi::c_char;

use aurelia_steamworks_abi::{HSteamPipe, HSteamUser};

use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user};
use crate::ipc::{self, Push, cmd};
use crate::log;
use crate::state::state;

/// Callback IDs.
pub mod callback {
    pub const LOBBY_JOIN_REQUESTED: i32 = 333;
    pub const RICH_PRESENCE_JOIN_REQUESTED: i32 = 337;
}

/// `k_cchMaxRichPresenceValueLength`.
const CONNECT_MAX: usize = 256;

/// `GameRichPresenceJoinRequested_t`, 264 bytes.
pub fn rich_presence_join_bytes(friend: u64, connect: &str) -> Vec<u8> {
    let mut out = vec![0u8; 8 + CONNECT_MAX];
    out[..8].copy_from_slice(&friend.to_le_bytes());
    let text = connect.as_bytes();
    let n = text.len().min(CONNECT_MAX - 1);
    out[8..8 + n].copy_from_slice(&text[..n]);
    out
}

/// `GameLobbyJoinRequested_t`, 16 bytes.
pub fn lobby_join_bytes(lobby: u64, friend: u64) -> Vec<u8> {
    let mut out = lobby.to_le_bytes().to_vec();
    out.extend_from_slice(&friend.to_le_bytes());
    out
}

/// Posts join requests to every pipe.
pub fn deliver(pushes: &[Push]) {
    let pipes = state().user_pipes();
    deliver_to(pushes, &pipes);
}

pub fn deliver_to(pushes: &[Push], pipes: &[HSteamPipe]) {
    for push in pushes {
        let (id, data) = match push {
            Push::JoinConnect { friend, connect } => (
                callback::RICH_PRESENCE_JOIN_REQUESTED,
                rich_presence_join_bytes(*friend, connect),
            ),
            Push::JoinLobby { lobby, friend } => (
                callback::LOBBY_JOIN_REQUESTED,
                lobby_join_bytes(*lobby, *friend),
            ),
            _ => continue,
        };
        log::line(&format!("join request for the game: {push:?}"));
        let mut st = state();
        for &pipe in pipes {
            st.post_callback(pipe, id, &data);
        }
    }
}

/// True once Steam took it.
fn send(pipe: HSteamPipe, user: HSteamUser, command: u8, body: &[u8], what: &str) -> bool {
    let Some(daemon) = ipc::current() else {
        return false;
    };
    match daemon.request(pipe, user, command, body) {
        Ok(_) => true,
        Err(e) => {
            log::line(&format!("{what} failed: {e}"));
            false
        }
    }
}

/// Invite payload: friend, connect.
pub fn game_invite_payload(friend: u64, connect: &str) -> Vec<u8> {
    let mut body = friend.to_le_bytes().to_vec();
    ipc::put_blob(&mut body, connect.as_bytes());
    body
}

extern "C" fn invite_user_to_game(this: *mut Iface, friend: u64, connect: *const c_char) -> bool {
    guard("InviteUserToGame", false, || {
        let (pipe, user) = pipe_user(this);
        // SAFETY: caller passes C string.
        let connect = unsafe { iface::c_str(connect) }.unwrap_or_default();
        let body = game_invite_payload(friend, &connect);
        send(pipe, user, cmd::GAME_INVITE, &body, "InviteUserToGame")
    })
}

extern "C" fn invite_user_to_lobby(this: *mut Iface, lobby: u64, friend: u64) -> bool {
    guard("InviteUserToLobby", false, || {
        let (pipe, user) = pipe_user(this);
        let mut body = lobby.to_le_bytes().to_vec();
        body.extend_from_slice(&friend.to_le_bytes());
        send(pipe, user, cmd::LOBBY_INVITE, &body, "InviteUserToLobby")
    })
}

/// `ISteamFriends::InviteUserToGame`.
pub fn game_slot() -> aurelia_steamworks_abi::Slot {
    invite_user_to_game as aurelia_steamworks_abi::Slot
}

/// `ISteamMatchmaking::InviteUserToLobby`.
pub fn lobby_slot() -> aurelia_steamworks_abi::Slot {
    invite_user_to_lobby as aurelia_steamworks_abi::Slot
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_layouts() {
        let rp = rich_presence_join_bytes(7, &"x".repeat(300));
        assert_eq!(rp.len(), 264);
        assert_eq!(&rp[..8], &7u64.to_le_bytes());
        assert_eq!(rp[8 + 254], b'x');
        assert_eq!(rp[8 + 255], 0, "NUL-terminated");
        let short = rich_presence_join_bytes(7, "+connect 1.2.3.4:27015");
        assert_eq!(&short[8..30], b"+connect 1.2.3.4:27015");
        assert_eq!(
            lobby_join_bytes(1, 2),
            [1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn pushes_become_callbacks() {
        let pipe = state().create_pipe();
        let pushes = [
            Push::JoinConnect {
                friend: 9,
                connect: "+connect a".into(),
            },
            Push::JoinLobby {
                lobby: 5,
                friend: 9,
            },
            Push::Unknown(1),
        ];
        deliver_to(&pushes, &[pipe]);
        let first = state().next_callback(pipe).unwrap();
        assert_eq!(({ first.callback }, { first.param_size }), (337, 264));
        state().free_last_callback(pipe);
        let second = state().next_callback(pipe).unwrap();
        assert_eq!(({ second.callback }, { second.param_size }), (333, 16));
        state().free_last_callback(pipe);
        assert!(state().next_callback(pipe).is_none());
        state().release_pipe(pipe);
    }

    #[test]
    fn wire_matches_daemon() {
        // Same bytes as daemon tests.
        let push = [95, 9, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, b'+', b'c'];
        assert_eq!(
            Push::parse(&push),
            Some(Push::JoinConnect {
                friend: 9,
                connect: "+c".into(),
            })
        );
        let lobby = [96, 5, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            Push::parse(&lobby),
            Some(Push::JoinLobby {
                lobby: 5,
                friend: 9
            })
        );
        assert_eq!(
            game_invite_payload(9, "+c"),
            [9, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, b'+', b'c']
        );
    }

    #[test]
    fn no_daemon_fails_closed() {
        let this = std::ptr::null_mut();
        assert!(!invite_user_to_game(this, 9, c"+connect a".as_ptr()));
        assert!(!invite_user_to_lobby(this, 5, 9));
    }
}
