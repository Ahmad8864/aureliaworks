//! Global stats and achievement percentages.
//!
//! Steam answers; cached per connection.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use aurelia_steamworks_abi::{HSteamPipe, HSteamUser, SteamApiCall};

use crate::ipc::{self, Daemon, Fields, cmd};
use crate::licensing::eresult;
use crate::stats::{self, Own, kind};

/// Callback IDs.
pub mod callback {
    pub const PERCENTAGES_READY: i32 = 1110;
    pub const GLOBAL_STATS_RECEIVED: i32 = 1112;
}

/// Most history days Steam keeps.
pub const MAX_HISTORY_DAYS: i32 = 60;

/// Days newest first, stat values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GlobalDays {
    pub eresult: i32,
    pub days: Vec<(u32, HashMap<u32, i64>)>,
}

impl GlobalDays {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut f = Fields::new(bytes);
        let eresult = f.u32()? as i32;
        let _day_current = f.u32()?;
        let count = f.u32()?;
        let mut days = Vec::new();
        for _ in 0..count {
            let day = f.u32()?;
            let mut stats = HashMap::new();
            for _ in 0..f.u32()? {
                let id = f.u32()?;
                stats.insert(id, f.u64()? as i64);
            }
            days.push((day, stats));
        }
        days.sort_by_key(|d| std::cmp::Reverse(d.0));
        f.rest().is_empty().then_some(Self { eresult, days })
    }

    /// Values for `id`, newest first.
    pub fn history(&self, id: u32) -> Vec<i64> {
        self.days
            .iter()
            .filter_map(|(_, stats)| stats.get(&id).copied())
            .collect()
    }
}

/// Names and percents, most achieved first.
pub fn parse_percents(bytes: &[u8]) -> Option<Vec<(String, f32)>> {
    let mut f = Fields::new(bytes);
    let mut out = Vec::new();
    for _ in 0..f.u32()? {
        let name = String::from_utf8_lossy(f.blob()?).into_owned();
        let percent = f32::from_bits(f.u32()?);
        out.push((name, if percent.is_finite() { percent } else { 0.0 }));
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    f.rest().is_empty().then_some(out)
}

/// Global value as int or double.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    Int(i64),
    Double(f64),
}

/// Raw data typed by stat kind.
pub fn typed(stat_kind: u8, raw: i64) -> Option<Value> {
    match stat_kind {
        kind::INT => Some(Value::Int(raw)),
        // Doubles travel as raw bits.
        kind::FLOAT | kind::AVG_RATE => Some(Value::Double(f64::from_bits(raw as u64))),
        _ => None,
    }
}

#[derive(Default)]
struct Global {
    owner: usize,
    days: Option<GlobalDays>,
    percents: Option<Vec<(String, f32)>>,
}

static GLOBAL: LazyLock<Mutex<Global>> = LazyLock::new(Mutex::default);

fn owner_of(daemon: &Arc<Daemon>) -> usize {
    Arc::as_ptr(daemon) as usize
}

/// State of `owner`, reset otherwise.
fn global_for(owner: usize) -> MutexGuard<'static, Global> {
    let mut global = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
    if global.owner != owner {
        *global = Global {
            owner,
            ..Global::default()
        };
    }
    global
}

/// Live connection's state only.
fn with<R>(f: impl FnOnce(&mut Global) -> Option<R>) -> Option<R> {
    let daemon = ipc::current()?;
    f(&mut global_for(owner_of(&daemon)))
}

/// `EResult` for a missing answer.
pub fn failure(reply: &ipc::Reply) -> i32 {
    use ipc::Error::{Disconnected, NoSession, Timeout, Unreachable};
    match reply {
        Err(Disconnected | NoSession | Timeout | Unreachable(_)) => eresult::NO_CONNECTION,
        _ => eresult::FAIL,
    }
}

/// Starts an API call for `owner`.
fn call(
    pipe: HSteamPipe,
    user: HSteamUser,
    command: u8,
    body: &[u8],
    callback: i32,
    store: impl FnOnce(&mut Global, &[u8]) -> Option<i32> + Send + 'static,
) -> SteamApiCall {
    let daemon = ipc::current();
    let owner = daemon.as_ref().map_or(0, owner_of);
    let game = u64::from(daemon.as_ref().map_or(0, |d| d.app_id()));
    let build = move |reply: &ipc::Reply| {
        let stored = reply.as_ref().ok().and_then(|bytes| {
            let mut global = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
            (owner != 0 && global.owner == owner)
                .then(|| store(&mut global, bytes))
                .flatten()
        });
        let result = stored.unwrap_or_else(|| failure(reply));
        stats::stored_bytes(game, result)
    };
    if owner != 0 {
        drop(global_for(owner));
    }
    ipc::api_call(pipe, user, command, body, callback, build)
}

/// `RequestGlobalStats` API call.
pub fn request_stats(pipe: HSteamPipe, user: HSteamUser, days: i32) -> SteamApiCall {
    let days = days.clamp(0, MAX_HISTORY_DAYS) as u32;
    let store = |global: &mut Global, bytes: &[u8]| {
        let parsed = GlobalDays::parse(bytes)?;
        let result = parsed.eresult;
        if result == eresult::OK {
            global.days = Some(parsed);
        }
        Some(result)
    };
    call(
        pipe,
        user,
        cmd::GLOBAL_STATS,
        &days.to_le_bytes(),
        callback::GLOBAL_STATS_RECEIVED,
        store,
    )
}

/// `RequestGlobalAchievementPercentages` API call.
pub fn request_percents(pipe: HSteamPipe, user: HSteamUser) -> SteamApiCall {
    let store = |global: &mut Global, bytes: &[u8]| {
        global.percents = Some(parse_percents(bytes)?);
        Some(eresult::OK)
    };
    call(
        pipe,
        user,
        cmd::ACHIEVEMENT_PERCENTS,
        &[],
        callback::PERCENTAGES_READY,
        store,
    )
}

/// Stat ID and kind by name.
fn stat_of(name: &str) -> Option<(u32, u8)> {
    stats::own(|own: &Own| {
        own.snap
            .stats
            .iter()
            .find(|s| s.name == name)
            .map(|s| (s.id, s.kind))
    })
}

/// History, newest first, typed.
pub fn history(name: &str) -> Option<Vec<Value>> {
    let (id, stat_kind) = stat_of(name)?;
    let raw = with(|g| g.days.as_ref().map(|d| d.history(id)))?;
    raw.into_iter().map(|v| typed(stat_kind, v)).collect()
}

/// Newest aggregated value.
pub fn value(name: &str) -> Option<Value> {
    history(name)?.into_iter().next()
}

/// Percent of players with `name`.
pub fn percent(name: &str) -> Option<f32> {
    with(|g| {
        g.percents
            .as_ref()?
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, p)| *p)
    })
}

/// Rank `index` by rarity.
pub fn ranked(index: i32) -> Option<(String, f32)> {
    let index = usize::try_from(index).ok()?;
    with(|g| g.percents.as_ref()?.get(index).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn days_body(days: &[(u32, &[(u32, i64)])]) -> Vec<u8> {
        let mut out = 1i32.to_le_bytes().to_vec();
        out.extend_from_slice(&9u32.to_le_bytes());
        out.extend_from_slice(&(days.len() as u32).to_le_bytes());
        for (day, stats) in days {
            out.extend_from_slice(&day.to_le_bytes());
            out.extend_from_slice(&(stats.len() as u32).to_le_bytes());
            for (id, v) in *stats {
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        out
    }

    #[test]
    fn days_sort_newest_first() {
        let body = days_body(&[(7, &[(1, 10)]), (9, &[(1, 30), (2, 5)]), (8, &[])]);
        let days = GlobalDays::parse(&body).unwrap();
        assert_eq!(days.eresult, 1);
        assert_eq!(days.history(1), vec![30, 10]);
        assert_eq!(days.history(2), vec![5]);
        assert!(days.history(3).is_empty());
        let mut long = body.clone();
        long.push(0);
        assert!(GlobalDays::parse(&long).is_none());
        assert!(GlobalDays::parse(&body[..body.len() - 1]).is_none());
    }

    #[test]
    fn percents_sort_by_rarity() {
        let mut body = 3u32.to_le_bytes().to_vec();
        for (name, p) in [("B", 10.0f32), ("A", 50.0), ("C", f32::NAN)] {
            ipc::put_blob(&mut body, name.as_bytes());
            body.extend_from_slice(&p.to_bits().to_le_bytes());
        }
        let got = parse_percents(&body).unwrap();
        let names: Vec<_> = got.iter().map(|(n, p)| (n.as_str(), *p)).collect();
        assert_eq!(names, vec![("A", 50.0), ("B", 10.0), ("C", 0.0)]);
        assert!(parse_percents(&[1, 0, 0, 0]).is_none());
    }

    #[test]
    fn values_follow_stat_kind() {
        assert_eq!(typed(kind::INT, -4), Some(Value::Int(-4)));
        let bits = 2.5f64.to_bits() as i64;
        assert_eq!(typed(kind::FLOAT, bits), Some(Value::Double(2.5)));
        assert_eq!(typed(kind::AVG_RATE, bits), Some(Value::Double(2.5)));
        assert_eq!(typed(9, 1), None);
    }

    #[test]
    fn no_daemon_fails_closed() {
        assert_eq!(value("Kills"), None);
        assert_eq!(percent("ACH_A"), None);
        assert_eq!(ranked(0), None);
    }
}
