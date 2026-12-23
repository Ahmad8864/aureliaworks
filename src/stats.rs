//! Daemon-backed stats and achievements.
//!
//! State lives per daemon connection.
//! Writes need the daemon's switch.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{HSteamPipe, HSteamUser, SteamApiCall};

use crate::ipc::{self, AchievementEntry, Daemon, Error, StatsSnapshot, StoreReply, cmd};
use crate::licensing::eresult;
use crate::log;
use crate::pack::Packed;
use crate::state::state;

/// Stat type codes.
pub mod kind {
    pub const INT: u8 = 1;
    pub const FLOAT: u8 = 2;
    pub const AVG_RATE: u8 = 3;
}

/// Callback IDs.
pub mod callback {
    pub const RECEIVED: i32 = 1101;
    pub const STORED: i32 = 1102;
    pub const ACHIEVEMENT_STORED: i32 = 1103;
}

/// `k_cchStatNameMax`.
const NAME_MAX: usize = 128;

/// `UserStatsReceived_t` bytes.
pub fn received_bytes(game: u64, result: i32, steam_id: u64) -> Vec<u8> {
    Packed::new()
        .u64(game)
        .i32(result)
        .steam_id(steam_id)
        .finish()
}

/// `UserStatsStored_t`.
pub fn stored_bytes(game: u64, result: i32) -> Vec<u8> {
    Packed::new().u64(game).i32(result).finish()
}

/// `UserAchievementStored_t` bytes.
pub fn achievement_stored_bytes(game: u64, name: &str) -> Vec<u8> {
    progress_bytes(game, name, 0, 0)
}

/// Stored callback with progress.
pub fn progress_bytes(game: u64, name: &str, current: u32, max: u32) -> Vec<u8> {
    let name = name.as_bytes();
    let name = &name[..name.len().min(NAME_MAX - 1)];
    Packed::new()
        .u64(game)
        .bool(false)
        .bytes(name, NAME_MAX)
        .u32(current)
        .u32(max)
        .finish()
}

/// Our own stats with local edits.
#[derive(Debug, Clone)]
pub struct Own {
    pub snap: StatsSnapshot,
    /// Stat or block ID to value.
    dirty: BTreeMap<u32, u32>,
    /// Unlocked since the last store.
    unlocked: Vec<String>,
}

impl Own {
    pub fn new(snap: StatsSnapshot) -> Self {
        Self {
            snap,
            dirty: BTreeMap::new(),
            unlocked: Vec::new(),
        }
    }

    pub fn achievement(&self, name: &str) -> Option<&AchievementEntry> {
        self.snap.achievements.iter().find(|a| a.name == name)
    }

    pub fn set_i32(&mut self, name: &str, value: i32) -> bool {
        self.set(name, &[kind::INT], value as u32)
    }

    pub fn set_f32(&mut self, name: &str, value: f32) -> bool {
        self.set(name, &[kind::FLOAT], value.to_bits())
    }

    fn set(&mut self, name: &str, kinds: &[u8], bits: u32) -> bool {
        if !self.snap.writes {
            return false;
        }
        let Some(stat) = self
            .snap
            .stats
            .iter_mut()
            .find(|s| s.name == name && kinds.contains(&s.kind))
        else {
            return false;
        };
        stat.value = bits;
        self.dirty.insert(stat.id, bits);
        true
    }

    fn block_mask(&self, block: u32) -> u32 {
        self.snap
            .achievements
            .iter()
            .filter(|a| a.block == block && a.unlock_time != 0)
            .fold(0, |mask, a| mask | 1u32 << a.bit)
    }

    /// Unlocks or clears; `now` stamps.
    pub fn set_achieved(&mut self, name: &str, achieved: bool, now: u32) -> bool {
        if !self.snap.writes {
            return false;
        }
        let Some(ach) = self.snap.achievements.iter_mut().find(|a| a.name == name) else {
            return false;
        };
        if (ach.unlock_time != 0) == achieved {
            return true;
        }
        ach.unlock_time = if achieved { now.max(1) } else { 0 };
        let block = ach.block;
        if achieved {
            self.unlocked.push(name.to_string());
        } else {
            self.unlocked.retain(|n| n != name);
        }
        let mask = self.block_mask(block);
        self.dirty.insert(block, mask);
        true
    }

    pub fn changes(&self) -> Vec<(u32, u32)> {
        self.dirty.iter().map(|(k, v)| (*k, *v)).collect()
    }

    /// Applies Steam's answer; returns unlocks.
    pub fn stored(&mut self, reply: &StoreReply, sent: &[(u32, u32)]) -> Vec<String> {
        if reply.eresult != eresult::OK {
            return Vec::new();
        }
        self.snap.crc = reply.crc;
        for (id, value) in sent {
            if self.dirty.get(id) == Some(value) {
                self.dirty.remove(id);
            }
        }
        for &(id, value) in &reply.reverted {
            if let Some(stat) = self.snap.stats.iter_mut().find(|s| s.id == id) {
                stat.value = value;
            }
            for ach in self.snap.achievements.iter_mut().filter(|a| a.block == id) {
                if value & 1 << ach.bit == 0 {
                    ach.unlock_time = 0;
                }
            }
        }
        let achievements = &self.snap.achievements;
        let mut unlocked = std::mem::take(&mut self.unlocked);
        unlocked.retain(|n| {
            achievements
                .iter()
                .any(|a| &a.name == n && a.unlock_time != 0)
        });
        unlocked
    }
}

/// Int getter on a snapshot.
pub fn stat_i32(snap: &StatsSnapshot, name: &str) -> Option<i32> {
    snap.stats
        .iter()
        .find(|s| s.name == name && s.kind == kind::INT)
        .map(|s| s.value as i32)
}

/// Float getter on a snapshot.
pub fn stat_f32(snap: &StatsSnapshot, name: &str) -> Option<f32> {
    snap.stats
        .iter()
        .find(|s| s.name == name && matches!(s.kind, kind::FLOAT | kind::AVG_RATE))
        .map(|s| f32::from_bits(s.value))
}

/// Achieved flag and unlock time.
pub fn achieved(snap: &StatsSnapshot, name: &str) -> Option<(bool, u32)> {
    snap.achievements
        .iter()
        .find(|a| a.name == name)
        .map(|a| (a.unlock_time != 0, a.unlock_time))
}

#[derive(Default)]
struct Stats {
    owner: usize,
    own: Option<Own>,
    others: HashMap<u64, StatsSnapshot>,
    /// Store in flight.
    storing: bool,
}

static STATS: LazyLock<Mutex<Stats>> = LazyLock::new(Mutex::default);

fn owner_of(daemon: &Arc<Daemon>) -> usize {
    Arc::as_ptr(daemon) as usize
}

/// State of this connection, reset otherwise.
fn stats_for(owner: usize) -> MutexGuard<'static, Stats> {
    let mut stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
    if stats.owner != owner {
        *stats = Stats {
            owner,
            ..Stats::default()
        };
    }
    stats
}

/// State only if still `owner`'s.
fn stats_if(owner: usize) -> Option<MutexGuard<'static, Stats>> {
    let stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
    (owner != 0 && stats.owner == owner).then_some(stats)
}

/// Runs `f` on live state only.
fn with<R>(f: impl FnOnce(&mut Stats, &Arc<Daemon>) -> R) -> Option<R> {
    let daemon = ipc::current()?;
    let mut stats = stats_for(owner_of(&daemon));
    Some(f(&mut stats, &daemon))
}

fn reply_result(reply: &ipc::Reply) -> i32 {
    match reply {
        Ok(_) => eresult::FAIL,
        Err(Error::Failed(_)) => eresult::FAIL,
        Err(_) => eresult::NO_CONNECTION,
    }
}

pub fn now() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX))
}

/// Fetches ours; posts `UserStatsReceived_t`.
pub fn request_current(pipe: HSteamPipe, user: HSteamUser) -> bool {
    let Some(daemon) = ipc::current() else {
        return false;
    };
    let owner = owner_of(&daemon);
    drop(stats_for(owner));
    let game = u64::from(daemon.app_id());
    let steam_id = daemon.steam_id();
    let done = move |reply: ipc::Reply| {
        let parsed = reply.as_ref().ok().and_then(|b| StatsSnapshot::parse(b));
        let result = match parsed {
            Some(snap) => {
                let result = snap.eresult;
                if let Some(mut stats) = stats_if(owner)
                    // Keep unsent local edits.
                    && stats.own.as_ref().is_none_or(|o| o.dirty.is_empty())
                {
                    stats.own = Some(Own::new(snap));
                }
                result
            }
            None => {
                log::line(&format!("user stats failed: {reply:?}"));
                reply_result(&reply)
            }
        };
        let bytes = received_bytes(game, result, steam_id);
        state().post_callback(pipe, callback::RECEIVED, &bytes);
    };
    let body = 0u64.to_le_bytes();
    daemon.request_async(pipe, user, cmd::USER_STATS, &body, done);
    true
}

/// `RequestUserStats` as an API call.
pub fn request_user(pipe: HSteamPipe, user: HSteamUser, steam_id: u64) -> SteamApiCall {
    let daemon = ipc::current();
    let owner = daemon.as_ref().map_or(0, owner_of);
    if owner != 0 {
        drop(stats_for(owner));
    }
    let game = u64::from(daemon.as_ref().map_or(0, |d| d.app_id()));
    let build = move |reply: &ipc::Reply| {
        let parsed = reply.as_ref().ok().and_then(|b| StatsSnapshot::parse(b));
        let result = match parsed {
            Some(snap) => {
                let result = snap.eresult;
                if let Some(mut stats) = stats_if(owner) {
                    stats.others.insert(steam_id, snap);
                }
                result
            }
            None => reply_result(reply),
        };
        received_bytes(game, result, steam_id)
    };
    let body = steam_id.to_le_bytes();
    ipc::api_call(
        pipe,
        user,
        cmd::USER_STATS,
        &body,
        callback::RECEIVED,
        build,
    )
}

/// Reads our loaded stats.
pub fn own<R>(f: impl FnOnce(&Own) -> Option<R>) -> Option<R> {
    with(|stats, _| stats.own.as_ref().and_then(f)).flatten()
}

/// Edits our loaded stats.
pub fn own_mut(f: impl FnOnce(&mut Own) -> bool) -> bool {
    with(|stats, _| stats.own.as_mut().is_some_and(f)).unwrap_or(false)
}

/// Unlocks or clears now.
pub fn set_achieved(name: &str, achieved: bool) -> bool {
    let at = now();
    own_mut(|own| own.set_achieved(name, achieved, at))
}

/// Another user's, or ours.
pub fn snapshot_of(steam_id: u64) -> Option<StatsSnapshot> {
    with(|stats, daemon| {
        if steam_id == daemon.steam_id() {
            return stats.own.as_ref().map(|o| o.snap.clone());
        }
        stats.others.get(&steam_id).cloned()
    })
    .flatten()
}

/// Progress notice for a locked achievement.
pub fn indicate_progress(pipe: HSteamPipe, name: &str, current: u32, max: u32) -> bool {
    let Some(daemon) = ipc::current() else {
        return false;
    };
    let locked = own(|own: &Own| own.achievement(name).map(|a| a.unlock_time == 0));
    if locked != Some(true) {
        return false;
    }
    let game = u64::from(daemon.app_id());
    let bytes = progress_bytes(game, name, current, max);
    state().post_callback(pipe, callback::ACHIEVEMENT_STORED, &bytes)
}

/// Sends edits; posts stored callbacks.
pub fn store(pipe: HSteamPipe, user: HSteamUser) -> bool {
    let Some(daemon) = ipc::current() else {
        return false;
    };
    let owner = owner_of(&daemon);
    let game = u64::from(daemon.app_id());
    let (crc, sent) = {
        let mut stats = stats_for(owner);
        if stats.storing {
            return false;
        }
        let Some(own) = stats.own.as_ref() else {
            log::once(
                "stats:not-loaded",
                "StoreStats refused: stats are not loaded yet",
            );
            return false;
        };
        if !own.snap.writes {
            log::once(
                "stats:no-writes",
                "StoreStats refused: stats writes are off",
            );
            return false;
        }
        let pending = (own.snap.crc, own.changes());
        stats.storing = true;
        pending
    };
    let body = ipc::store_payload(crc, false, &sent);
    let done = move |reply: ipc::Reply| {
        let parsed = reply.as_ref().ok().and_then(|b| StoreReply::parse(b));
        let (result, unlocked) = match stats_if(owner) {
            Some(mut stats) => {
                stats.storing = false;
                match (&parsed, stats.own.as_mut()) {
                    (Some(r), Some(own)) => (r.eresult, own.stored(r, &sent)),
                    (Some(r), None) => (r.eresult, Vec::new()),
                    _ => (reply_result(&reply), Vec::new()),
                }
            }
            None => (reply_result(&reply), Vec::new()),
        };
        if result != eresult::OK {
            log::line(&format!("StoreStats failed: {reply:?}"));
        }
        for name in &unlocked {
            let title = own(|o: &Own| o.achievement(name).map(|a| a.display_name.clone()));
            crate::launcher::achievement(pipe, user, name, &title.unwrap_or_default());
        }
        let mut st = state();
        st.post_callback(pipe, callback::STORED, &stored_bytes(game, result));
        for name in unlocked {
            let bytes = achievement_stored_bytes(game, &name);
            st.post_callback(pipe, callback::ACHIEVEMENT_STORED, &bytes);
        }
    };
    daemon.request_async(pipe, user, cmd::STORE_STATS, &body, done);
    true
}

#[cfg(test)]
#[path = "stats_tests.rs"]
mod tests;
