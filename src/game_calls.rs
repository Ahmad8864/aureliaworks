//! Typed Steam calls via the daemon.
//!
//! Answers are `EResult`, then the body.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use aureliaworks_abi::{HSteamPipe, HSteamUser, SteamApiCall};

use crate::auth_tickets::error_result;
use crate::ipc::{self, Reply};
use crate::licensing::eresult;
use crate::log;

/// Game call range 160-199.
pub mod cmd {
    pub const STEAM_LEVEL: u8 = 160;
    pub const ACCOUNT_FACTS: u8 = 161;
    pub const STORE_AUTH_URL: u8 = 162;
    pub const PLAYER_COUNT: u8 = 163;
    pub const ATTACH_UGC: u8 = 164;
    pub const LOBBY_OWNER: u8 = 165;
    pub const LOBBY_SERVER: u8 = 166;
    pub const LOBBY_LINK: u8 = 167;
    pub const SERVER_FAVORITES: u8 = 168;
    pub const EDIT_FAVORITE: u8 = 169;
    pub const SHARE_FILE: u8 = 170;
    pub const SHARED_FILE: u8 = 171;
    pub const UGC_VOTE: u8 = 172;
    pub const UGC_USER_VOTE: u8 = 173;
    pub const UGC_DELETE: u8 = 174;
    pub const PLAYTIME_START: u8 = 175;
    pub const PLAYTIME_STOP: u8 = 176;
    pub const PLAYTIME_STOP_ALL: u8 = 177;
    pub const UGC_CHILD: u8 = 178;
    pub const UGC_APP: u8 = 179;
    pub const UGC_APPS: u8 = 180;
    pub const UGC_FAVORITE: u8 = 181;
    pub const PUBLISH_CLOUD_ITEM: u8 = 182;
    pub const UPDATE_CLOUD_ITEM: u8 = 183;
    pub const DELETE_FILE: u8 = 184;
    pub const PARTY_CREATE: u8 = 185;
    pub const PARTY_JOIN: u8 = 186;
    pub const PARTY_SLOTS: u8 = 187;
    pub const PARTY_DESTROY: u8 = 188;
    pub const PARTY_JOINED: u8 = 189;
    pub const PARTY_CANCELLED: u8 = 190;
    pub const FOLLOWER_COUNT: u8 = 191;
    pub const IS_FOLLOWING: u8 = 192;
    pub const FOLLOWING: u8 = 193;
    pub const FRIEND_LEVEL: u8 = 194;
    pub const USER_NAME: u8 = 195;
    pub const CLAN_OFFICERS: u8 = 196;
    pub const CLAN_ACTIVITY: u8 = 197;
    pub const PLAYED_WITH: u8 = 198;
    pub const PLAYED_WITH_LIST: u8 = 199;
}

/// How long answers stay fresh.
const FRESH: Duration = Duration::from_secs(600);
/// Failures are retried sooner.
const RETRY: Duration = Duration::from_secs(30);

/// `EResult` and the reply's fields.
pub fn split(reply: &Reply) -> (i32, &[u8]) {
    match reply {
        Ok(bytes) => match bytes.split_first_chunk::<4>() {
            Some((code, rest)) => (i32::from_le_bytes(*code), rest),
            None => (eresult::FAIL, &[]),
        },
        Err(e) => (error_result(e), &[]),
    }
}

/// The fields, only on success.
pub fn ok_body(reply: &Reply) -> Option<&[u8]> {
    let (result, body) = split(reply);
    (result == eresult::OK).then_some(body)
}

/// Daemon call finishing a `SteamAPICall_t`.
pub fn api_call(
    pipe: HSteamPipe,
    user: HSteamUser,
    command: u8,
    body: &[u8],
    callback: i32,
    build: impl FnOnce(i32, &[u8]) -> Vec<u8> + Send + 'static,
) -> SteamApiCall {
    ipc::api_call(pipe, user, command, body, callback, move |reply| {
        let (result, body) = split(reply);
        if result != eresult::OK {
            log::line(&format!("game call {command} failed: {result}"));
        }
        build(result, body)
    })
}

/// Sends without waiting; false offline.
pub fn send(
    pipe: HSteamPipe,
    user: HSteamUser,
    command: u8,
    body: &[u8],
    done: impl FnOnce(i32, &[u8]) + Send + 'static,
) -> bool {
    let Some(daemon) = ipc::current() else {
        return false;
    };
    daemon.request_async(pipe, user, command, body, move |reply| {
        let (result, body) = split(&reply);
        if result != eresult::OK {
            log::line(&format!("game call {command} failed: {result}"));
        }
        done(result, body);
    });
    true
}

struct Kept {
    owner: usize,
    at: Instant,
    body: Option<Vec<u8>>,
}

static KEPT: LazyLock<Mutex<HashMap<u8, Kept>>> = LazyLock::new(Mutex::default);

/// Blocking answer, kept ten minutes.
pub fn cached(pipe: HSteamPipe, user: HSteamUser, command: u8) -> Option<Vec<u8>> {
    let daemon = ipc::current()?;
    let owner = Arc::as_ptr(&daemon) as usize;
    let kept = || KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = kept().get(&command) {
        let life = if k.body.is_some() { FRESH } else { RETRY };
        if k.owner == owner && k.at.elapsed() < life {
            return k.body.clone();
        }
    }
    let reply = daemon.request(pipe, user, command, &[]);
    let body = ok_body(&reply).map(<[u8]>::to_vec);
    kept().insert(
        command,
        Kept {
            owner,
            at: Instant::now(),
            body: body.clone(),
        },
    );
    body
}

/// Drops a kept answer.
pub fn forget(command: u8) {
    KEPT.lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&command);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Error;

    #[test]
    fn splits_result_and_body() {
        let ok = Ok(vec![1, 0, 0, 0, 7]);
        assert_eq!(split(&ok), (eresult::OK, &[7][..]));
        assert_eq!(ok_body(&ok), Some(&[7][..]));
        let denied = Ok(vec![15, 0, 0, 0]);
        assert_eq!(split(&denied), (15, &[][..]));
        assert_eq!(ok_body(&denied), None);
        assert_eq!(split(&Ok(vec![1])).0, eresult::FAIL);
        let down = Err(Error::Disconnected);
        assert_eq!(split(&down).0, eresult::NO_CONNECTION);
    }

    #[test]
    fn no_daemon_means_no_answer() {
        assert_eq!(cached(0, 0, cmd::STEAM_LEVEL), None);
        assert!(!send(0, 0, cmd::LOBBY_OWNER, &[], |_, _| {}));
    }
}
