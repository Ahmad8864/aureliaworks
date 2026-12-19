//! Leaderboards through the daemon.
//!
//! Handles are Steam's leaderboard IDs.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{HSteamPipe, HSteamUser, SteamApiCall};

use crate::game_calls;
use crate::global_stats::failure;
use crate::ipc::{self, Daemon, Fields, cmd};
use crate::licensing::eresult;
use crate::pack::Packed;

/// Callback IDs.
pub mod callback {
    pub const FIND_RESULT: i32 = 1104;
    pub const SCORES_DOWNLOADED: i32 = 1105;
    pub const SCORE_UPLOADED: i32 = 1106;
    pub const CURRENT_PLAYERS: i32 = 1107;
    pub const UGC_SET: i32 = 1111;
}

/// `ELeaderboardDataRequest` for users.
pub const REQUEST_USERS: i32 = 3;
/// `KeepBest`, for old uploads.
pub const KEEP_BEST: i32 = 1;
/// `k_cLeaderboardDetailsMax`.
pub const MAX_DETAILS: usize = 64;
/// Steam's per-request user limit.
pub const MAX_USERS: usize = 100;
/// `k_cchLeaderboardNameMax`.
pub const NAME_MAX: usize = 128;
/// Downloads kept for reading.
const KEPT_DOWNLOADS: usize = 32;

/// A found leaderboard.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Board {
    pub name: String,
    pub entries: i32,
    pub sort: i32,
    pub display: i32,
}

/// One downloaded row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row {
    pub steam_id: u64,
    pub rank: i32,
    pub score: i32,
    pub ugc: u64,
    pub details: Vec<i32>,
}

fn i32_of(f: &mut Fields) -> Option<i32> {
    f.u32().map(|v| v as i32)
}

/// Find reply: result, ID, board.
pub fn parse_find(bytes: &[u8]) -> Option<(i32, i32, Board)> {
    let mut f = Fields::new(bytes);
    let (result, id) = (i32_of(&mut f)?, i32_of(&mut f)?);
    let board = Board {
        entries: i32_of(&mut f)?,
        sort: i32_of(&mut f)?,
        display: i32_of(&mut f)?,
        name: String::from_utf8_lossy(f.blob()?).into_owned(),
    };
    f.rest().is_empty().then_some((result, id, board))
}

/// Entries reply: result, total, rows.
pub fn parse_entries(bytes: &[u8]) -> Option<(i32, i32, Vec<Row>)> {
    let mut f = Fields::new(bytes);
    let (result, total) = (i32_of(&mut f)?, i32_of(&mut f)?);
    let mut rows = Vec::new();
    for _ in 0..f.u32()? {
        let mut row = Row {
            steam_id: f.u64()?,
            rank: i32_of(&mut f)?,
            score: i32_of(&mut f)?,
            ugc: f.u64()?,
            details: Vec::new(),
        };
        let details = f.blob()?;
        row.details = details
            .as_chunks::<4>()
            .0
            .iter()
            .take(MAX_DETAILS)
            .map(|c| i32::from_le_bytes(*c))
            .collect();
        rows.push(row);
    }
    f.rest().is_empty().then_some((result, total, rows))
}

/// Upload reply fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Uploaded {
    pub result: i32,
    pub changed: bool,
    pub rank_new: i32,
    pub rank_previous: i32,
}

pub fn parse_upload(bytes: &[u8]) -> Option<Uploaded> {
    let mut f = Fields::new(bytes);
    let result = i32_of(&mut f)?;
    let _entries = i32_of(&mut f)?;
    let up = Uploaded {
        result,
        changed: f.u8()? != 0,
        rank_new: i32_of(&mut f)?,
        rank_previous: i32_of(&mut f)?,
    };
    f.rest().is_empty().then_some(up)
}

/// `LeaderboardFindResult_t` bytes.
pub fn find_bytes(board: u64, found: bool) -> Vec<u8> {
    Packed::new().u64(board).bool(found).finish()
}

/// `LeaderboardScoresDownloaded_t` bytes.
pub fn downloaded_bytes(board: u64, entries: u64, count: i32) -> Vec<u8> {
    Packed::new().u64(board).u64(entries).i32(count).finish()
}

/// `LeaderboardScoreUploaded_t` bytes.
pub fn uploaded_bytes(board: u64, score: i32, up: Option<Uploaded>) -> Vec<u8> {
    let up = up.filter(|u| u.result == eresult::OK);
    Packed::new()
        .bool(up.is_some())
        .u64(board)
        .i32(score)
        .bool(up.is_some_and(|u| u.changed))
        .i32(up.map_or(0, |u| u.rank_new))
        .i32(up.map_or(0, |u| u.rank_previous))
        .finish()
}

/// `LeaderboardEntry_t`; UGC handle optional.
pub fn entry_bytes(row: &Row, with_ugc: bool) -> Vec<u8> {
    let count = i32::try_from(row.details.len()).unwrap_or(0);
    let out = Packed::new()
        .steam_id(row.steam_id)
        .i32(row.rank)
        .i32(row.score)
        .i32(count);
    if with_ugc { out.u64(row.ugc) } else { out }.finish()
}

#[derive(Default)]
struct Boards {
    owner: usize,
    boards: HashMap<u64, Board>,
    downloads: BTreeMap<u64, Vec<Row>>,
    next: u64,
}

impl Boards {
    fn keep(&mut self, rows: Vec<Row>) -> u64 {
        self.next += 1;
        self.downloads.insert(self.next, rows);
        while self.downloads.len() > KEPT_DOWNLOADS {
            self.downloads.pop_first();
        }
        self.next
    }
}

static BOARDS: LazyLock<Mutex<Boards>> = LazyLock::new(Mutex::default);

fn owner_of(daemon: &Arc<Daemon>) -> usize {
    Arc::as_ptr(daemon) as usize
}

/// State of `owner`, reset otherwise.
fn boards_for(owner: usize) -> MutexGuard<'static, Boards> {
    let mut boards = BOARDS.lock().unwrap_or_else(|e| e.into_inner());
    if boards.owner != owner {
        *boards = Boards {
            owner,
            ..Boards::default()
        };
    }
    boards
}

fn boards_if(owner: usize) -> Option<MutexGuard<'static, Boards>> {
    let boards = BOARDS.lock().unwrap_or_else(|e| e.into_inner());
    (owner != 0 && boards.owner == owner).then_some(boards)
}

/// Live connection's state only.
fn with<R>(f: impl FnOnce(&mut Boards) -> Option<R>) -> Option<R> {
    let daemon = ipc::current()?;
    f(&mut boards_for(owner_of(&daemon)))
}

/// Current owner, state reset.
fn current_owner() -> usize {
    let owner = ipc::current().as_ref().map_or(0, owner_of);
    if owner != 0 {
        drop(boards_for(owner));
    }
    owner
}

/// Finds, or creates with `create`.
pub fn find(
    pipe: HSteamPipe,
    user: HSteamUser,
    name: &str,
    create: Option<(i32, i32)>,
) -> SteamApiCall {
    let owner = current_owner();
    let (sort, display) = create.unwrap_or((0, 0));
    let mut body = vec![u8::from(create.is_some())];
    body.extend_from_slice(&sort.to_le_bytes());
    body.extend_from_slice(&display.to_le_bytes());
    ipc::put_blob(&mut body, name.as_bytes());
    let build = move |reply: &ipc::Reply| {
        let found = reply.as_ref().ok().and_then(|b| parse_find(b));
        match found {
            Some((eresult::OK, id, board)) if id > 0 => {
                let handle = id as u64;
                if let Some(mut boards) = boards_if(owner) {
                    boards.boards.insert(handle, board);
                }
                find_bytes(handle, true)
            }
            _ => find_bytes(0, false),
        }
    };
    let callback = callback::FIND_RESULT;
    ipc::api_call(pipe, user, cmd::LEADERBOARD_FIND, &body, callback, build)
}

/// Downloads rows for `board`.
pub fn download(
    pipe: HSteamPipe,
    user: HSteamUser,
    board: u64,
    request: i32,
    range: (i32, i32),
    users: &[u64],
) -> SteamApiCall {
    let owner = current_owner();
    let id = i32::try_from(board).unwrap_or(0);
    let mut body = Vec::new();
    for v in [id, request, range.0, range.1] {
        body.extend_from_slice(&v.to_le_bytes());
    }
    let count = u32::try_from(users.len()).unwrap_or(0);
    body.extend_from_slice(&count.to_le_bytes());
    for user in users {
        body.extend_from_slice(&user.to_le_bytes());
    }
    let build = move |reply: &ipc::Reply| {
        let parsed = reply.as_ref().ok().and_then(|b| parse_entries(b));
        let Some((eresult::OK, total, rows)) = parsed else {
            return downloaded_bytes(board, 0, 0);
        };
        let Some(mut boards) = boards_if(owner) else {
            return downloaded_bytes(board, 0, 0);
        };
        if let Some(known) = boards.boards.get_mut(&board) {
            known.entries = total;
        }
        let count = i32::try_from(rows.len()).unwrap_or(0);
        let handle = boards.keep(rows);
        downloaded_bytes(board, handle, count)
    };
    let callback = callback::SCORES_DOWNLOADED;
    ipc::api_call(pipe, user, cmd::LEADERBOARD_ENTRIES, &body, callback, build)
}

/// Uploads our score; daemon gates writes.
pub fn upload(
    pipe: HSteamPipe,
    user: HSteamUser,
    board: u64,
    method: i32,
    score: i32,
    details: &[i32],
) -> SteamApiCall {
    let id = i32::try_from(board).unwrap_or(0);
    let mut body = Vec::new();
    for v in [id, method, score] {
        body.extend_from_slice(&v.to_le_bytes());
    }
    let bytes: Vec<u8> = details
        .iter()
        .take(MAX_DETAILS)
        .flat_map(|d| d.to_le_bytes())
        .collect();
    ipc::put_blob(&mut body, &bytes);
    let build = move |reply: &ipc::Reply| {
        let up = reply.as_ref().ok().and_then(|b| parse_upload(b));
        if up.is_none() {
            let why = failure(reply);
            crate::log::line(&format!("leaderboard upload failed ({why}): {reply:?}"));
        }
        uploaded_bytes(board, score, up)
    };
    let callback = callback::SCORE_UPLOADED;
    ipc::api_call(pipe, user, cmd::LEADERBOARD_UPLOAD, &body, callback, build)
}

/// `LeaderboardUGCSet_t` bytes.
fn ugc_set_bytes(result: i32, board: u64) -> Vec<u8> {
    Packed::new().i32(result).u64(board).finish()
}

/// Attaches shared UGC to our entry.
pub fn attach_ugc(pipe: HSteamPipe, user: HSteamUser, board: u64, ugc: u64) -> SteamApiCall {
    let id = i32::try_from(board).unwrap_or(0);
    let mut body = id.to_le_bytes().to_vec();
    body.extend_from_slice(&ugc.to_le_bytes());
    game_calls::api_call(
        pipe,
        user,
        game_calls::cmd::ATTACH_UGC,
        &body,
        callback::UGC_SET,
        move |result, _| ugc_set_bytes(result, board),
    )
}

/// `NumberOfCurrentPlayers_t` bytes.
fn players_bytes(result: i32, body: &[u8]) -> Vec<u8> {
    let count = Fields::new(body)
        .u64()
        .and_then(|n| i32::try_from(n).ok())
        .filter(|_| result == eresult::OK);
    Packed::new()
        .bool(count.is_some())
        .i32(count.unwrap_or(0))
        .finish()
}

/// Players in the game now.
pub fn player_count(pipe: HSteamPipe, user: HSteamUser) -> SteamApiCall {
    game_calls::api_call(
        pipe,
        user,
        game_calls::cmd::PLAYER_COUNT,
        &[],
        callback::CURRENT_PLAYERS,
        players_bytes,
    )
}

/// A found board's facts.
pub fn board(handle: u64) -> Option<Board> {
    with(|b| b.boards.get(&handle).cloned())
}

/// One downloaded row.
pub fn row(entries: u64, index: i32) -> Option<Row> {
    let index = usize::try_from(index).ok()?;
    with(|b| b.downloads.get(&entries)?.get(index).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_reply_and_callback() {
        let mut body = Vec::new();
        for v in [1i32, 77, 3, 2, 1] {
            body.extend_from_slice(&v.to_le_bytes());
        }
        ipc::put_blob(&mut body, b"Best");
        let (result, id, board) = parse_find(&body).unwrap();
        assert_eq!((result, id), (1, 77));
        assert_eq!(
            board,
            Board {
                name: "Best".into(),
                entries: 3,
                sort: 2,
                display: 1
            }
        );
        let bytes = find_bytes(77, true);
        assert_eq!(bytes.len(), 12);
        assert_eq!((&bytes[..8], bytes[8]), (&77u64.to_le_bytes()[..], 1));
    }

    #[test]
    fn entries_and_row_layouts() {
        let mut body = 1i32.to_le_bytes().to_vec();
        body.extend_from_slice(&40i32.to_le_bytes());
        body.extend_from_slice(&1u32.to_le_bytes());
        body.extend_from_slice(&7u64.to_le_bytes());
        body.extend_from_slice(&2i32.to_le_bytes());
        body.extend_from_slice(&(-3i32).to_le_bytes());
        body.extend_from_slice(&11u64.to_le_bytes());
        ipc::put_blob(&mut body, &[5, 0, 0, 0, 6, 0, 0, 0, 9]);
        let (result, total, rows) = parse_entries(&body).unwrap();
        assert_eq!((result, total), (1, 40));
        let row = &rows[0];
        assert_eq!(row.details, vec![5, 6]);
        let new = entry_bytes(row, true);
        assert_eq!(new.len(), 28);
        assert_eq!(&new[8..12], &2i32.to_le_bytes());
        assert_eq!(&new[12..16], &(-3i32).to_le_bytes());
        assert_eq!(&new[16..20], &2i32.to_le_bytes());
        assert_eq!(&new[20..], &11u64.to_le_bytes());
        assert_eq!(entry_bytes(row, false), new[..20].to_vec());
        assert!(parse_entries(&body[..body.len() - 1]).is_none());
    }

    #[test]
    fn upload_callback_layout() {
        let mut body = 1i32.to_le_bytes().to_vec();
        body.extend_from_slice(&4i32.to_le_bytes());
        body.push(1);
        body.extend_from_slice(&1i32.to_le_bytes());
        body.extend_from_slice(&2i32.to_le_bytes());
        let up = parse_upload(&body);
        let bytes = uploaded_bytes(77, 500, up);
        assert_eq!(bytes.len(), 28);
        assert_eq!(bytes[0], 1);
        assert_eq!(&bytes[4..12], &77u64.to_le_bytes());
        assert_eq!(&bytes[12..16], &500i32.to_le_bytes());
        assert_eq!(bytes[16], 1);
        assert_eq!(&bytes[20..24], &1i32.to_le_bytes());
        assert_eq!(&bytes[24..], &2i32.to_le_bytes());
        let failed = uploaded_bytes(77, 500, None);
        assert_eq!((failed[0], failed[16]), (0, 0));
        let mut refused = up.unwrap();
        refused.result = 2;
        assert_eq!(uploaded_bytes(77, 500, Some(refused))[0], 0);
    }

    #[test]
    fn ugc_and_player_callbacks() {
        let set = ugc_set_bytes(1, 77);
        assert_eq!(set[..4], 1i32.to_le_bytes());
        assert_eq!(set[set.len() - 8..], 77u64.to_le_bytes());
        assert_eq!(set.len(), crate::pack::by_os(12, 16));
        let body = 1234u64.to_le_bytes();
        let players = players_bytes(eresult::OK, &body);
        assert_eq!(players.len(), 8);
        assert_eq!((players[0], &players[4..]), (1, &1234i32.to_le_bytes()[..]));
        assert_eq!(players_bytes(2, &body), vec![0; 8]);
    }

    #[test]
    fn downloads_are_bounded() {
        let mut boards = Boards::default();
        let first = boards.keep(Vec::new());
        for _ in 0..KEPT_DOWNLOADS {
            boards.keep(Vec::new());
        }
        assert!(!boards.downloads.contains_key(&first));
        assert_eq!(boards.downloads.len(), KEPT_DOWNLOADS);
    }

    #[test]
    fn no_daemon_fails_closed() {
        assert_eq!(board(77), None);
        assert_eq!(row(1, 0), None);
    }
}
