//! Daemon connection for Steam answers.
//!
//! Frames: kind byte, u32 BE length.
//! Fields inside are little-endian.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use aureliaworks_abi::{API_CALL_INVALID, HSteamPipe, HSteamUser, SteamApiCall};

use crate::host_path::host_path;
use crate::log;
use crate::state::state;

/// Env var naming the daemon socket.
pub const SOCKET_ENV: &str = "AURELIA_DAEMON_SOCKET";

#[cfg(unix)]
#[path = "ipc_unix.rs"]
mod transport;
#[cfg(windows)]
#[path = "ipc_windows.rs"]
mod transport;
pub use transport::*;

/// Must match the daemon.
pub const PROTOCOL_VERSION: u32 = 1;

/// Frame kinds.
pub mod frame {
    pub const HELLO: u8 = 0x21;
    pub const REQUEST: u8 = 0x22;
    pub const WELCOME: u8 = 0x31;
    pub const RESPONSE: u8 = 0x32;
    pub const PUSH: u8 = 0x33;
}

/// Welcome status codes.
pub mod welcome {
    pub const OK: u8 = 0;
    pub const NO_SESSION: u8 = 1;
    pub const REFUSED: u8 = 2;
}

/// Response status codes.
pub mod status {
    pub const OK: u8 = 0;
    pub const FAILED: u8 = 1;
    pub const NO_SESSION: u8 = 2;
    pub const UNSUPPORTED: u8 = 3;
    pub const MALFORMED: u8 = 4;
}

/// Request commands.
pub mod cmd {
    pub const STATUS: u8 = 1;
    pub const OWNERSHIP_TICKET: u8 = 2;
    pub const CREATE_AUTH_TICKET: u8 = 3;
    pub const CANCEL_AUTH_TICKET: u8 = 4;
    pub const ENCRYPTED_APP_TICKET: u8 = 5;
    pub const DLC_LIST: u8 = 6;
    pub const APP_INFO: u8 = 7;
    pub const SESSION_INFO: u8 = 8;
    /// u64 peer, blob ticket.
    pub const BEGIN_AUTH_SESSION: u8 = 9;
    /// u64 peer.
    pub const END_AUTH_SESSION: u8 = 10;
    /// Cloud folder and flags; 40-49 reserved.
    pub const CLOUD_INFO: u8 = 40;
    pub const CLOUD_QUOTA: u8 = 41;
    /// Stats range is 30-39.
    pub const USER_STATS: u8 = 30;
    pub const STORE_STATS: u8 = 31;
    pub const GLOBAL_STATS: u8 = 32;
    pub const ACHIEVEMENT_PERCENTS: u8 = 33;
    pub const LEADERBOARD_FIND: u8 = 34;
    pub const LEADERBOARD_ENTRIES: u8 = 35;
    pub const LEADERBOARD_UPLOAD: u8 = 36;
    pub const ACHIEVEMENT_ICON: u8 = 37;
    pub const FRIENDS: u8 = 50;
    pub const SET_RICH_PRESENCE: u8 = 51;
    pub const FRIEND_RICH_PRESENCE: u8 = 52;
    pub const OPEN_URL: u8 = 53;
    /// Workshop range is 70-79.
    pub const UGC_QUERY: u8 = 70;
    pub const UGC_SUBSCRIBE: u8 = 71;
    pub const UGC_UNSUBSCRIBE: u8 = 72;
    pub const UGC_SUBSCRIBED: u8 = 73;
    pub const UGC_ITEM_STATE: u8 = 74;
    pub const UGC_DOWNLOAD: u8 = 75;
    pub const UGC_CREATE: u8 = 76;
    /// Avatars; 90-94 reserved.
    pub const AVATAR: u8 = 90;
    /// Invites range is 95-99.
    pub const GAME_INVITE: u8 = 95;
    pub const LOBBY_INVITE: u8 = 96;
    /// SDR range is 110-114.
    pub const NETWORKING_CERT: u8 = 110;
    /// SDR signaling range is 115-119.
    pub const P2P_SIGNAL: u8 = 115;
    pub const NETWORK_CONFIG: u8 = 116;
    /// Proton setup range is 120-124.
    pub const LANGUAGES: u8 = 120;
    /// HTTP range is 140-144.
    pub const HTTP_SEND: u8 = 140;
    pub const HTTP_READ: u8 = 141;
    pub const HTTP_CANCEL: u8 = 142;
    /// Apps range is 150-159.
    pub const PURCHASE_TIME: u8 = 150;
    pub const BETAS: u8 = 151;
    pub const SET_BETA: u8 = 152;
    pub const SET_DLC: u8 = 153;
}

/// First byte of HTTP answers.
pub mod http_outcome {
    /// Send: headers follow. Read: data.
    pub const OK: u8 = 0;
    /// Read: body complete.
    pub const END: u8 = 1;
    pub const FAILED: u8 = 2;
    pub const TIMED_OUT: u8 = 3;
}

/// `HTTP_SEND` flag bits.
pub mod http_flag {
    pub const VERIFY_CERT: u8 = 1;
}

/// Cloud info flag bits.
pub mod cloud_flag {
    pub const ENABLED: u8 = 1;
    pub const WRITABLE: u8 = 2;
}

/// User stats flag bits.
pub mod stats_flag {
    /// Config allows stats writes.
    pub const WRITES: u8 = 1;
}

/// `UGC_QUERY` kinds.
pub mod ugc_kind {
    pub const ALL_PAGE: u8 = 0;
    pub const ALL_CURSOR: u8 = 1;
    pub const DETAILS: u8 = 2;
    pub const SUBSCRIBED: u8 = 3;
    pub const USER: u8 = 4;
}

/// `UGC_ITEM_STATE` flag bits.
pub mod ugc_flag {
    pub const INSTALLED: u8 = 1;
    pub const NEEDS_UPDATE: u8 = 2;
    pub const DOWNLOADING: u8 = 4;
}

/// `OWNERSHIP_TICKET` request flags.
pub mod ownership_flag {
    /// Append the owner SteamID.
    pub const WITH_OWNER: u8 = 1;
}

/// Per-DLC flag bits.
pub mod dlc_flag {
    /// Has a store page.
    pub const AVAILABLE: u8 = 1;
    /// Depots on disk or none.
    pub const CONTENT_READY: u8 = 2;
    pub const DISABLED: u8 = 4;
}

/// Pushed message kinds.
pub mod push {
    pub const TICKET_AUTH: u8 = 1;
    pub const MICROTXN_PENDING: u8 = 80;
    pub const MICROTXN_RESULT: u8 = 81;
    /// Workshop download finished.
    pub const UGC_DOWNLOADED: u8 = 70;
    /// Join a friend by connect string.
    pub const JOIN_CONNECT: u8 = 95;
    /// Join a friend's lobby.
    pub const JOIN_LOBBY: u8 = 96;
    /// Signal from a peer.
    pub const P2P_SIGNAL: u8 = 115;
    pub const P2P_SIGNAL_FAILED: u8 = 116;
}

/// Auth ticket kinds.
pub mod ticket_kind {
    pub const SESSION: u8 = 0;
    pub const WEB_API: u8 = 1;
}

const MAX_FRAME: u32 = 16 * 1024 * 1024;
const WELCOME_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_PUSHES: usize = 64;

/// Why a daemon answer is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Unreachable(String),
    NoSession,
    Refused(String),
    Disconnected,
    Timeout,
    Failed(String),
    Unsupported,
    Malformed,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(why) => write!(f, "daemon unreachable: {why}"),
            Self::NoSession => f.write_str("daemon has no Steam session"),
            Self::Refused(why) => write!(f, "daemon refused: {why}"),
            Self::Disconnected => f.write_str("daemon connection lost"),
            Self::Timeout => f.write_str("daemon did not answer"),
            Self::Failed(why) => write!(f, "Steam request failed: {why}"),
            Self::Unsupported => f.write_str("daemon does not support this"),
            Self::Malformed => f.write_str("malformed daemon message"),
        }
    }
}

pub type Reply = Result<Vec<u8>, Error>;

/// Little-endian field reader.
pub struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Some(head)
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    pub fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    pub fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    /// u32 length, then bytes.
    pub fn blob(&mut self) -> Option<&'a [u8]> {
        let len = usize::try_from(self.u32()?).ok()?;
        self.take(len)
    }

    pub fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.0)
    }
}

/// Appends a length-prefixed blob.
pub fn put_blob(out: &mut Vec<u8>, bytes: &[u8]) {
    let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&bytes[..len as usize]);
}

pub fn hello_payload(app_id: u32, pid: u32) -> Vec<u8> {
    let mut out = PROTOCOL_VERSION.to_le_bytes().to_vec();
    out.extend_from_slice(&app_id.to_le_bytes());
    out.extend_from_slice(&pid.to_le_bytes());
    out
}

pub fn request_payload(
    id: u32,
    app_id: u32,
    pipe: HSteamPipe,
    user: HSteamUser,
    command: u8,
    body: &[u8],
) -> Vec<u8> {
    let mut out = id.to_le_bytes().to_vec();
    out.extend_from_slice(&app_id.to_le_bytes());
    out.extend_from_slice(&pipe.to_le_bytes());
    out.extend_from_slice(&user.to_le_bytes());
    out.push(command);
    out.extend_from_slice(body);
    out
}

pub fn write_frame(w: &mut impl Write, kind: u8, payload: &[u8]) -> std::io::Result<()> {
    let len = u32::try_from(payload.len()).map_err(|_| std::io::ErrorKind::InvalidInput)?;
    let mut buf = Vec::with_capacity(5 + payload.len());
    buf.push(kind);
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(payload);
    w.write_all(&buf)
}

pub fn read_frame(r: &mut impl Read) -> std::io::Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 5];
    r.read_exact(&mut head)?;
    let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]);
    if len > MAX_FRAME {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut payload = vec![0u8; len as usize];
    r.read_exact(&mut payload)?;
    Ok((head[0], payload))
}

/// Daemon's verdict on a ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketAuth {
    pub handle: u32,
    pub steam_id: u64,
    pub owner_steam_id: u64,
    pub game_id: u64,
    pub crc: u32,
    pub estate: u32,
    pub response: u32,
}

/// Something the daemon pushed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Push {
    TicketAuth(TicketAuth),
    /// Purchase waits for web approval.
    MicroTxnPending {
        app_id: u32,
        order_id: u64,
        url: String,
    },
    /// The user's purchase decision.
    MicroTxnResult {
        app_id: u32,
        order_id: u64,
        authorized: bool,
    },
    UgcDownloaded {
        app_id: u32,
        id: u64,
        result: i32,
    },
    /// User chose to join a friend.
    JoinConnect {
        friend: u64,
        connect: String,
    },
    /// User chose a friend's lobby.
    JoinLobby {
        lobby: u64,
        friend: u64,
    },
    /// Serialized GNS rendezvous.
    P2pSignal {
        from: u64,
        rendezvous: Vec<u8>,
    },
    /// Steam could not deliver.
    P2pSignalFailed {
        from: u64,
        error: u32,
        close_reason: u32,
        message: String,
    },
    Unknown(u8),
}

impl Push {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut f = Fields::new(bytes);
        match f.u8()? {
            push::TICKET_AUTH => Some(Self::TicketAuth(TicketAuth {
                handle: f.u32()?,
                steam_id: f.u64()?,
                owner_steam_id: f.u64()?,
                game_id: f.u64()?,
                crc: f.u32()?,
                estate: f.u32()?,
                response: f.u32()?,
            })),
            push::MICROTXN_PENDING => Some(Self::MicroTxnPending {
                app_id: f.u32()?,
                order_id: f.u64()?,
                url: String::from_utf8_lossy(f.blob()?).into_owned(),
            }),
            push::MICROTXN_RESULT => Some(Self::MicroTxnResult {
                app_id: f.u32()?,
                order_id: f.u64()?,
                authorized: f.u8()? != 0,
            }),
            push::UGC_DOWNLOADED => Some(Self::UgcDownloaded {
                app_id: f.u32()?,
                id: f.u64()?,
                result: f.u32()? as i32,
            }),
            push::JOIN_CONNECT => Some(Self::JoinConnect {
                friend: f.u64()?,
                connect: String::from_utf8_lossy(f.blob()?).into_owned(),
            }),
            push::JOIN_LOBBY => Some(Self::JoinLobby {
                lobby: f.u64()?,
                friend: f.u64()?,
            }),
            push::P2P_SIGNAL => Some(Self::P2pSignal {
                from: f.u64()?,
                rendezvous: f.blob()?.to_vec(),
            }),
            push::P2P_SIGNAL_FAILED => Some(Self::P2pSignalFailed {
                from: f.u64()?,
                error: f.u32()?,
                close_reason: f.u32()?,
                message: String::from_utf8_lossy(f.blob()?).into_owned(),
            }),
            other => Some(Self::Unknown(other)),
        }
    }
}

/// One Workshop item from Steam.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UgcItem {
    pub id: u64,
    pub result: i32,
    pub file_type: u32,
    pub creator_app: u32,
    pub consumer_app: u32,
    pub title: String,
    pub description: String,
    pub owner: u64,
    pub created: u32,
    pub updated: u32,
    pub visibility: u32,
    pub banned: bool,
    pub accepted: bool,
    pub tags: String,
    pub file: u64,
    pub preview_file: u64,
    pub file_name: String,
    pub file_size: u64,
    pub preview_size: u64,
    pub url: String,
    pub votes_up: u32,
    pub votes_down: u32,
    pub score: f32,
    pub children: u32,
    pub metadata: String,
    pub kv_tags: Vec<(String, String)>,
    pub previews: Vec<UgcPreview>,
}

/// One extra preview of an item.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UgcPreview {
    /// Image URL or YouTube ID.
    pub url: String,
    pub file_name: String,
    /// `EItemPreviewType`.
    pub kind: u32,
}

impl UgcItem {
    fn read(f: &mut Fields<'_>) -> Option<Self> {
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        Some(Self {
            id: f.u64()?,
            result: f.u32()? as i32,
            file_type: f.u32()?,
            creator_app: f.u32()?,
            consumer_app: f.u32()?,
            title: text(f.blob()?),
            description: text(f.blob()?),
            owner: f.u64()?,
            created: f.u32()?,
            updated: f.u32()?,
            visibility: f.u32()?,
            banned: f.u8()? != 0,
            accepted: f.u8()? != 0,
            tags: text(f.blob()?),
            file: f.u64()?,
            preview_file: f.u64()?,
            file_name: text(f.blob()?),
            file_size: f.u64()?,
            preview_size: f.u64()?,
            url: text(f.blob()?),
            votes_up: f.u32()?,
            votes_down: f.u32()?,
            score: f32::from_bits(f.u32()?),
            children: f.u32()?,
            metadata: text(f.blob()?),
            kv_tags: {
                let n = f.u32()?;
                let mut tags = Vec::new();
                for _ in 0..n {
                    tags.push((text(f.blob()?), text(f.blob()?)));
                }
                tags
            },
            previews: {
                let n = f.u32()?;
                let mut previews = Vec::new();
                for _ in 0..n {
                    previews.push(UgcPreview {
                        url: text(f.blob()?),
                        file_name: text(f.blob()?),
                        kind: f.u32()?,
                    });
                }
                previews
            },
        })
    }
}

/// One page of Workshop results.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UgcPage {
    pub total: u32,
    pub next_cursor: String,
    pub items: Vec<UgcItem>,
}

impl UgcPage {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut f = Fields::new(bytes);
        let total = f.u32()?;
        let next_cursor = String::from_utf8_lossy(f.blob()?).into_owned();
        let mut items = Vec::new();
        for _ in 0..f.u32()? {
            items.push(UgcItem::read(&mut f)?);
        }
        Some(Self {
            total,
            next_cursor,
            items,
        })
    }
}

/// Local state of one item.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UgcState {
    pub flags: u8,
    pub size: u64,
    pub timestamp: u32,
    pub folder: String,
    pub downloaded: u64,
    pub total: u64,
}

impl UgcState {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut f = Fields::new(bytes);
        Some(Self {
            flags: f.u8()?,
            size: f.u64()?,
            timestamp: f.u32()?,
            folder: host_path(&String::from_utf8_lossy(f.blob()?)),
            downloaded: f.u64()?,
            total: f.u64()?,
        })
    }
}

/// Subscribed item IDs.
pub fn parse_ids(bytes: &[u8]) -> Option<Vec<u64>> {
    let mut f = Fields::new(bytes);
    let count = usize::try_from(f.u32()?).ok()?;
    if count > bytes.len() / 8 {
        return None;
    }
    (0..count).map(|_| f.u64()).collect()
}

/// Ticket built by the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthTicket {
    pub handle: u32,
    pub crc: u32,
    pub acknowledged: bool,
    pub ticket: Vec<u8>,
}

impl AuthTicket {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut f = Fields::new(bytes);
        Some(Self {
            handle: f.u32()?,
            crc: f.u32()?,
            acknowledged: f.u8()? != 0,
            ticket: f.blob()?.to_vec(),
        })
    }
}

/// Daemon's answer to a peer ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerBegin {
    /// `EBeginAuthSessionResult`.
    pub result: u32,
    /// Steam verdict handle; 0 none.
    pub handle: u32,
    pub acknowledged: bool,
    /// DLC apps the ticket lists.
    pub dlcs: Vec<u32>,
}

impl PeerBegin {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut f = Fields::new(bytes);
        let result = f.u32()?;
        let handle = f.u32()?;
        let acknowledged = f.u8()? != 0;
        let count = f.u32()?;
        let dlcs = (0..count).map(|_| f.u32()).collect::<Option<_>>()?;
        Some(Self {
            result,
            handle,
            acknowledged,
            dlcs,
        })
    }
}

/// Encrypted app ticket answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptedTicket {
    pub eresult: i32,
    pub ticket: Vec<u8>,
}

impl EncryptedTicket {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut f = Fields::new(bytes);
        Some(Self {
            eresult: f.u32()? as i32,
            ticket: f.blob()?.to_vec(),
        })
    }
}

/// One DLC of the game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dlc {
    pub app_id: u32,
    pub flags: u8,
    pub name: String,
}

impl Dlc {
    pub fn parse_list(bytes: &[u8]) -> Option<Vec<Self>> {
        let mut f = Fields::new(bytes);
        let count = f.u32()?;
        let mut out = Vec::new();
        for _ in 0..count {
            out.push(Self {
                app_id: f.u32()?,
                flags: f.u8()?,
                name: String::from_utf8_lossy(f.blob()?).into_owned(),
            });
        }
        Some(out)
    }

    pub fn available(&self) -> bool {
        self.flags & dlc_flag::AVAILABLE != 0
    }

    /// Content present and not disabled.
    pub fn usable(&self) -> bool {
        self.flags & dlc_flag::CONTENT_READY != 0 && self.flags & dlc_flag::DISABLED == 0
    }
}

/// Install facts of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub build_id: u32,
    /// Empty when not installed.
    pub install_dir: String,
    pub language: String,
    /// Beta branch; empty for public.
    pub beta: String,
    /// Installed depots; older daemons none.
    pub depots: Vec<u32>,
}

impl AppInfo {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut f = Fields::new(bytes);
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        Some(Self {
            build_id: f.u32()?,
            install_dir: host_path(&text(f.blob()?)),
            language: text(f.blob()?),
            // Older daemons stop here.
            beta: f.blob().map(text).unwrap_or_default(),
            depots: f.u32().map_or(Some(Vec::new()), |n| {
                (0..n.min(1024)).map(|_| f.u32()).collect()
            })?,
        })
    }
}

/// One beta branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Beta {
    pub name: String,
    /// `EBetaBranchFlags` bits.
    pub flags: u32,
    pub build_id: u32,
    pub time_updated: u32,
    pub description: String,
}

/// `EBetaBranchFlags` bits used.
pub mod beta_flag {
    pub const PRIVATE: u32 = 4;
}

impl Beta {
    pub fn parse_list(bytes: &[u8]) -> Option<Vec<Self>> {
        let mut f = Fields::new(bytes);
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let count = f.u32()?;
        let mut out = Vec::new();
        for _ in 0..count.min(1024) {
            out.push(Self {
                name: text(f.blob()?),
                flags: f.u32()?,
                build_id: f.u32()?,
                time_updated: f.u32()?,
                description: text(f.blob()?),
            });
        }
        Some(out)
    }
}

/// GNS settings from the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkConfig {
    pub revision: u64,
    /// ICE enable bits.
    pub ice_enable: i32,
    /// Comma-separated STUN servers.
    pub stun: String,
    /// Base64 CA certs from Steam.
    pub certs: Vec<String>,
}

impl NetworkConfig {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut f = Fields::new(bytes);
        let revision = f.u64()?;
        let ice_enable = f.u32()? as i32;
        let stun = String::from_utf8_lossy(f.blob()?).into_owned();
        // Older daemons send no certs.
        let mut certs = Vec::new();
        if let Some(count) = f.u32() {
            for _ in 0..count.min(64) {
                certs.push(String::from_utf8(f.blob()?.to_vec()).ok()?);
            }
        }
        Some(Self {
            revision,
            ice_enable,
            stun,
            certs,
        })
    }
}

/// Signal request body.
pub fn signal_payload(to: u64, signal: &[u8]) -> Vec<u8> {
    let mut out = to.to_le_bytes().to_vec();
    put_blob(&mut out, signal);
    out
}

/// UI language and game languages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Languages {
    pub ui: String,
    /// Comma-separated, Steam names.
    pub available: String,
}

impl Languages {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut f = Fields::new(bytes);
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        Some(Self {
            ui: text(f.blob()?),
            available: text(f.blob()?),
        })
    }
}

/// Server time and logon country.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub server_time: u32,
    pub country: String,
}

impl SessionInfo {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut f = Fields::new(bytes);
        Some(Self {
            server_time: f.u32()?,
            country: String::from_utf8_lossy(f.blob()?).into_owned(),
        })
    }
}

/// One value stat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatEntry {
    pub id: u32,
    pub kind: u8,
    /// Raw bits; floats as `f32`.
    pub value: u32,
    pub name: String,
}

/// One achievement and its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AchievementEntry {
    pub block: u32,
    pub bit: u8,
    /// Zero while locked.
    pub unlock_time: u32,
    pub hidden: bool,
    pub name: String,
    pub display_name: String,
    pub description: String,
}

/// A user's stats for the game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatsSnapshot {
    pub eresult: i32,
    pub crc: u32,
    pub writes: bool,
    pub stats: Vec<StatEntry>,
    pub achievements: Vec<AchievementEntry>,
}

impl StatsSnapshot {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut f = Fields::new(bytes);
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let eresult = f.u32()? as i32;
        let crc = f.u32()?;
        let writes = f.u8()? & stats_flag::WRITES != 0;
        let mut stats = Vec::new();
        for _ in 0..f.u32()? {
            stats.push(StatEntry {
                id: f.u32()?,
                kind: f.u8()?,
                value: f.u32()?,
                name: text(f.blob()?),
            });
        }
        let mut achievements = Vec::new();
        for _ in 0..f.u32()? {
            achievements.push(AchievementEntry {
                block: f.u32()?,
                bit: f.u8()?,
                unlock_time: f.u32()?,
                hidden: f.u8()? != 0,
                name: text(f.blob()?),
                display_name: text(f.blob()?),
                description: text(f.blob()?),
            });
        }
        Some(Self {
            eresult,
            crc,
            writes,
            stats,
            achievements,
        })
    }
}

/// One roster entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FriendEntry {
    pub steam_id: u64,
    pub relationship: u32,
    pub state: u32,
    pub game_app_id: u32,
    pub name: String,
}

/// Own persona and roster.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Friends {
    pub name: String,
    pub state: u32,
    pub entries: Vec<FriendEntry>,
}

impl Friends {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut f = Fields::new(bytes);
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let name = text(f.blob()?);
        let state = f.u32()?;
        let count = f.u32()?;
        let mut entries = Vec::new();
        for _ in 0..count {
            entries.push(FriendEntry {
                steam_id: f.u64()?,
                relationship: f.u32()?,
                state: f.u32()?,
                game_app_id: f.u32()?,
                name: text(f.blob()?),
            });
        }
        Some(Self {
            name,
            state,
            entries,
        })
    }
}

/// Store request body.
pub fn store_payload(crc: u32, reset: bool, changes: &[(u32, u32)]) -> Vec<u8> {
    let mut out = crc.to_le_bytes().to_vec();
    out.push(u8::from(reset));
    let count = u32::try_from(changes.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&count.to_le_bytes());
    for (id, value) in changes.iter().take(count as usize) {
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

/// Key/value pairs body.
pub fn pairs_payload(pairs: &[(String, String)]) -> Vec<u8> {
    let count = u32::try_from(pairs.len()).unwrap_or(u32::MAX);
    let mut out = count.to_le_bytes().to_vec();
    for (key, value) in pairs.iter().take(count as usize) {
        put_blob(&mut out, key.as_bytes());
        put_blob(&mut out, value.as_bytes());
    }
    out
}

/// Steam's answer to a store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreReply {
    pub eresult: i32,
    pub crc: u32,
    pub reverted: Vec<(u32, u32)>,
}

impl StoreReply {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut f = Fields::new(bytes);
        let eresult = f.u32()? as i32;
        let crc = f.u32()?;
        let mut reverted = Vec::new();
        for _ in 0..f.u32()? {
            reverted.push((f.u32()?, f.u32()?));
        }
        Some(Self {
            eresult,
            crc,
            reverted,
        })
    }
}

/// Parses a key/value list.
pub fn parse_pairs(bytes: &[u8]) -> Option<Vec<(String, String)>> {
    let mut f = Fields::new(bytes);
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let count = f.u32()?;
    let mut out = Vec::new();
    for _ in 0..count {
        out.push((text(f.blob()?), text(f.blob()?)));
    }
    Some(out)
}

type Done = Box<dyn FnOnce(Reply) + Send>;

/// Reply wiped unless taken.
pub struct Sealed(Option<Reply>);

impl Sealed {
    pub fn new(reply: Reply) -> Self {
        Self(Some(reply))
    }

    /// Takes the reply out.
    pub fn open(mut self) -> Reply {
        self.0.take().unwrap_or(Err(Error::Disconnected))
    }
}

impl Sealed {
    /// Zeroes unclaimed reply bytes.
    fn scrub(&mut self) {
        if let Some(Ok(bytes)) = self.0.as_mut() {
            wipe(bytes);
        }
    }
}

impl Drop for Sealed {
    fn drop(&mut self) {
        // Unclaimed bytes may hold keys.
        self.scrub();
    }
}

enum Waiter {
    Sync(mpsc::Sender<Sealed>),
    Async(Done),
}

impl Waiter {
    fn deliver(self, reply: Reply) {
        match self {
            // Failed send drops: wiped.
            Self::Sync(tx) => {
                let _ = tx.send(Sealed::new(reply));
            }
            Self::Async(done) => done(reply),
        }
    }
}

/// A request without its answer.
struct Pending {
    waiter: Waiter,
    command: u8,
    sent: Instant,
}

impl Pending {
    fn new(command: u8, waiter: Waiter) -> Self {
        Self {
            waiter,
            command,
            sent: Instant::now(),
        }
    }
}

#[derive(Default)]
struct Shared {
    pending: Mutex<HashMap<u32, Pending>>,
    alive: AtomicBool,
    pushes: Mutex<VecDeque<Push>>,
    /// We hung up ourselves.
    closing: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Turns a response into a reply.
fn decode_response(payload: &[u8]) -> Option<(u32, Reply)> {
    let mut f = Fields::new(payload);
    let id = f.u32()?;
    let code = f.u8()?;
    let body = f.rest();
    let text = || String::from_utf8_lossy(body).into_owned();
    let reply = match code {
        status::OK => Ok(body.to_vec()),
        status::NO_SESSION => Err(Error::NoSession),
        status::UNSUPPORTED => Err(Error::Unsupported),
        status::MALFORMED => Err(Error::Malformed),
        _ => Err(Error::Failed(text())),
    };
    Some((id, reply))
}

/// Zeroes a buffer the optimizer keeps.
pub fn wipe(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: valid exclusive pointer.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

/// Hands a response over, then wipes.
fn route_response(shared: &Shared, payload: &mut [u8]) -> bool {
    let decoded = decode_response(payload);
    // Replies may hold key material.
    wipe(payload);
    let Some((id, reply)) = decoded else {
        return false;
    };
    let pending = lock(&shared.pending).remove(&id);
    match pending {
        Some(p) => {
            let (took, blocked) = (p.sent.elapsed(), matches!(p.waiter, Waiter::Sync(_)));
            p.waiter.deliver(reply);
            crate::timing::answered(p.command, took, blocked);
            true
        }
        // Requester gave up: wipe.
        None => {
            drop(Sealed::new(reply));
            false
        }
    }
}

fn read_loop(mut stream: Stream, shared: Arc<Shared>) {
    while let Ok((kind, mut payload)) = read_frame(&mut stream) {
        match kind {
            frame::RESPONSE => {
                route_response(&shared, &mut payload);
            }
            frame::PUSH if payload.first().is_some_and(|k| (60..70).contains(k)) => {
                crate::lobbies::on_push(payload[0], &payload[1..]);
            }
            frame::PUSH if payload.first().is_some_and(|k| (100..105).contains(k)) => {
                crate::friends::on_push(payload[0], &payload[1..]);
            }
            frame::PUSH if payload.first() == Some(&crate::launcher::LAUNCHER) => {
                crate::launcher::on_push(&payload[1..]);
            }
            frame::PUSH if payload.first() == Some(&crate::coordinator::GC) => {
                crate::coordinator::on_push(&payload[1..]);
            }
            frame::PUSH if payload.first() == Some(&crate::session_link::PUSH_CONNECTION) => {
                crate::session_link::on_push(&payload[1..]);
            }
            frame::PUSH if payload.first() == Some(&crate::workshop::UGC_PUBLISH) => {
                crate::workshop::on_progress(&payload[1..]);
            }
            frame::PUSH if payload.first() == Some(&crate::game_server::GAME_SERVER) => {
                crate::game_server::on_push(&payload[1..]);
            }
            frame::PUSH => {
                if let Some(Push::UgcDownloaded { app_id, id, result }) = Push::parse(&payload) {
                    crate::workshop::downloaded(app_id, id, result);
                } else if let Some(push) = Push::parse(&payload) {
                    log::line(&format!("daemon push: {push:?}"));
                    let mut pushes = lock(&shared.pushes);
                    if pushes.len() == MAX_PUSHES {
                        pushes.pop_front();
                    }
                    pushes.push_back(push);
                }
            }
            _ => {}
        }
    }
    // Fail everything still waiting.
    let drained: Vec<Waiter> = {
        let mut pending = lock(&shared.pending);
        shared.alive.store(false, Ordering::SeqCst);
        pending.drain().map(|(_, p)| p.waiter).collect()
    };
    log::line("daemon connection closed");
    if !shared.closing.load(Ordering::SeqCst) {
        crate::session_link::daemon_lost();
    }
    for waiter in drained {
        waiter.deliver(Err(Error::Disconnected));
    }
}

/// One live daemon connection.
pub struct Daemon {
    writer: Mutex<Stream>,
    shared: Arc<Shared>,
    next_id: AtomicU32,
    app_id: u32,
    steam_id: u64,
    offline: bool,
}

impl Daemon {
    /// Hello, welcome, reader thread.
    fn handshake(mut stream: Stream, label: &str, app_id: u32) -> Result<Arc<Self>, Error> {
        let unreachable = |e: &dyn fmt::Display| Error::Unreachable(format!("{label}: {e}"));
        let hello = hello_payload(app_id, std::process::id());
        write_frame(&mut stream, frame::HELLO, &hello).map_err(|e| unreachable(&e))?;
        stream
            .set_read_timeout(Some(WELCOME_TIMEOUT))
            .map_err(|e| unreachable(&e))?;
        let (kind, payload) = read_frame(&mut stream).map_err(|e| welcome_error(&e))?;
        if kind != frame::WELCOME {
            return Err(Error::Malformed);
        }
        let mut f = Fields::new(&payload);
        let (code, steam_id) = f.u8().zip(f.u64()).ok_or(Error::Malformed)?;
        let message = String::from_utf8_lossy(f.blob().unwrap_or_default()).into_owned();
        match code {
            welcome::OK => {}
            welcome::NO_SESSION => return Err(Error::NoSession),
            _ => return Err(Error::Refused(message)),
        }
        stream.set_read_timeout(None).map_err(|e| unreachable(&e))?;
        let reader = stream.try_clone().map_err(|e| unreachable(&e))?;
        let shared = Arc::new(Shared::default());
        shared.alive.store(true, Ordering::SeqCst);
        let reader_shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("aurelia-ipc".into())
            .spawn(move || read_loop(reader, reader_shared))
            .map_err(|e| unreachable(&e))?;
        Ok(Arc::new(Self {
            writer: Mutex::new(stream),
            shared,
            next_id: AtomicU32::new(1),
            app_id,
            steam_id,
            offline: message.starts_with("offline"),
        }))
    }

    pub fn app_id(&self) -> u32 {
        self.app_id
    }

    /// SteamID from the welcome.
    pub fn steam_id(&self) -> u64 {
        self.steam_id
    }

    /// Connected without a Steam session.
    pub fn started_offline(&self) -> bool {
        self.offline
    }

    pub fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::SeqCst)
    }

    /// Hangs up; pending calls fail.
    pub fn close(&self) {
        self.shared.closing.store(true, Ordering::SeqCst);
        let _ = lock(&self.writer).shutdown(std::net::Shutdown::Both);
    }

    /// Pushes received so far.
    pub fn take_pushes(&self) -> Vec<Push> {
        lock(&self.shared.pushes).drain(..).collect()
    }

    /// Registers a waiter, sends the request.
    fn send(
        &self,
        app_id: u32,
        pipe: HSteamPipe,
        user: HSteamUser,
        command: u8,
        body: &[u8],
        waiter: Waiter,
    ) -> Result<u32, (Error, Waiter)> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut pending = lock(&self.shared.pending);
            if !self.is_alive() {
                return Err((Error::Disconnected, waiter));
            }
            pending.insert(id, Pending::new(command, waiter));
        }
        let payload = request_payload(id, app_id, pipe, user, command, body);
        let sent = write_frame(&mut *lock(&self.writer), frame::REQUEST, &payload);
        if sent.is_err()
            && let Some(Pending { waiter, .. }) = lock(&self.shared.pending).remove(&id)
        {
            return Err((Error::Disconnected, waiter));
        }
        Ok(id)
    }

    /// Blocking request with timeout.
    pub fn request(&self, pipe: HSteamPipe, user: HSteamUser, command: u8, body: &[u8]) -> Reply {
        self.request_for(self.app_id, pipe, user, command, body)
    }

    /// Blocking request about another app.
    pub fn request_for(
        &self,
        app_id: u32,
        pipe: HSteamPipe,
        user: HSteamUser,
        command: u8,
        body: &[u8],
    ) -> Reply {
        let (tx, rx) = mpsc::channel();
        let id = self
            .send(app_id, pipe, user, command, body, Waiter::Sync(tx))
            .map_err(|(e, _)| e)?;
        // Late replies wipe on drop.
        match rx.recv_timeout(REQUEST_TIMEOUT) {
            Ok(sealed) => sealed.open(),
            Err(_) => {
                lock(&self.shared.pending).remove(&id);
                crate::timing::answered(command, REQUEST_TIMEOUT, true);
                Err(Error::Timeout)
            }
        }
    }

    /// Reply runs `done` on the reader.
    pub fn request_async(
        &self,
        pipe: HSteamPipe,
        user: HSteamUser,
        command: u8,
        body: &[u8],
        done: impl FnOnce(Reply) + Send + 'static,
    ) {
        let waiter = Waiter::Async(Box::new(done));
        if let Err((e, waiter)) = self.send(self.app_id, pipe, user, command, body, waiter) {
            waiter.deliver(Err(e));
        }
    }
}

/// Why the welcome never came.
fn welcome_error(e: &std::io::Error) -> Error {
    match e.kind() {
        // Closed unanswered: token refused.
        std::io::ErrorKind::UnexpectedEof => {
            Error::Refused("daemon closed the connection before its welcome".into())
        }
        _ => Error::Timeout,
    }
}

/// App id from env or file.
pub fn app_id_from_env() -> Option<u32> {
    let parse = |key: &str| std::env::var(key).ok()?.trim().parse::<u64>().ok();
    let app = parse("SteamAppId")
        .or_else(|| parse("SteamGameId").map(|game| game & 0xFF_FFFF))
        .or_else(|| {
            let text = std::fs::read_to_string("steam_appid.txt").ok()?;
            text.trim().parse::<u64>().ok()
        })?;
    u32::try_from(app).ok().filter(|&a| a != 0)
}

static DAEMON: LazyLock<Mutex<Option<Arc<Daemon>>>> = LazyLock::new(Mutex::default);

/// Live connection, else connect now.
pub fn ensure_connected() -> Result<Arc<Daemon>, Error> {
    let mut slot = lock(&DAEMON);
    if let Some(daemon) = slot.as_ref().filter(|d| d.is_alive()) {
        return Ok(Arc::clone(daemon));
    }
    *slot = None;
    let app_id = app_id_from_env().ok_or_else(|| Error::Refused("no SteamAppId".into()))?;
    let started = Instant::now();
    let daemon = connect_default(app_id)?;
    crate::timing::connected(started.elapsed());
    log::line(&format!("connected to daemon for app {app_id}"));
    *slot = Some(Arc::clone(&daemon));
    Ok(daemon)
}

/// Drops the connection, ending the launch.
pub fn disconnect() {
    if let Some(daemon) = lock(&DAEMON).take() {
        daemon.close();
    }
}

/// Live connection; never connects.
pub fn current() -> Option<Arc<Daemon>> {
    lock(&DAEMON).as_ref().filter(|d| d.is_alive()).cloned()
}

/// Blocking request on the connection.
pub fn request(pipe: HSteamPipe, user: HSteamUser, command: u8, body: &[u8]) -> Reply {
    let daemon = current().ok_or(Error::Disconnected)?;
    daemon.request(pipe, user, command, body)
}

/// Starts a daemon-answered SteamAPICall.
///
/// `build` makes the result struct.
pub fn api_call(
    pipe: HSteamPipe,
    user: HSteamUser,
    command: u8,
    body: &[u8],
    callback: i32,
    build: impl FnOnce(&Reply) -> Vec<u8> + Send + 'static,
) -> SteamApiCall {
    let call = state().start_call(pipe);
    if call == API_CALL_INVALID {
        return call;
    }
    let done = move |reply: Reply| {
        let data = build(&reply);
        state().finish_call(call, callback, &data, reply.is_err());
    };
    match current() {
        Some(daemon) => daemon.request_async(pipe, user, command, body, done),
        None => done(Err(Error::Disconnected)),
    }
    call
}

/// Ownership ticket for the app.
pub fn ownership_ticket(pipe: HSteamPipe, user: HSteamUser) -> Reply {
    request(pipe, user, cmd::OWNERSHIP_TICKET, &[])
}

/// Session or web API ticket.
pub fn create_auth_ticket(
    pipe: HSteamPipe,
    user: HSteamUser,
    identity: Option<&str>,
    web_api: bool,
) -> Result<AuthTicket, Error> {
    let kind = if web_api {
        ticket_kind::WEB_API
    } else {
        ticket_kind::SESSION
    };
    let mut body = vec![kind];
    put_blob(&mut body, identity.unwrap_or_default().as_bytes());
    let reply = request(pipe, user, cmd::CREATE_AUTH_TICKET, &body)?;
    AuthTicket::parse(&reply).ok_or(Error::Malformed)
}

/// Checks and lists a peer's ticket.
pub fn begin_auth_session(
    pipe: HSteamPipe,
    user: HSteamUser,
    peer: u64,
    ticket: &[u8],
) -> Result<PeerBegin, Error> {
    let mut body = peer.to_le_bytes().to_vec();
    put_blob(&mut body, ticket);
    let reply = request(pipe, user, cmd::BEGIN_AUTH_SESSION, &body)?;
    PeerBegin::parse(&reply).ok_or(Error::Malformed)
}

/// Unlists a peer; never waits.
pub fn end_auth_session(pipe: HSteamPipe, user: HSteamUser, peer: u64) {
    if let Some(daemon) = current() {
        let body = peer.to_le_bytes();
        daemon.request_async(pipe, user, cmd::END_AUTH_SESSION, &body, |_| {});
    }
}

/// False when unknown or failed.
pub fn cancel_auth_ticket(pipe: HSteamPipe, user: HSteamUser, handle: u32) -> bool {
    request(pipe, user, cmd::CANCEL_AUTH_TICKET, &handle.to_le_bytes())
        .is_ok_and(|body| body.first() == Some(&1))
}

#[cfg(all(test, unix))]
#[path = "ipc_tests.rs"]
mod tests;
