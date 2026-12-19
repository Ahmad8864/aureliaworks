//! Favorite and recent game servers.
//!
//! The daemon keeps them in Cloud.

use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{HSteamPipe, HSteamUser};

use crate::game_calls::{self, cmd};
use crate::ipc::{self, Fields};
use crate::licensing;
use crate::pack::Packed;
use crate::state::state;

/// `FavoritesListChanged_t`.
pub const LIST_CHANGED: i32 = 502;

/// One row; a flag each.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Server {
    pub app: u32,
    pub ip: u32,
    pub conn_port: u16,
    pub query_port: u16,
    pub flags: u32,
    pub last_played: u32,
}

impl Server {
    fn same(&self, other: &Self) -> bool {
        (self.app, self.ip, self.conn_port) == (other.app, other.ip, other.conn_port)
            && self.flags & other.flags != 0
    }

    fn put(&self, out: &mut Vec<u8>) {
        for v in [
            self.app,
            self.ip,
            u32::from(self.conn_port),
            u32::from(self.query_port),
            self.flags,
            self.last_played,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
}

/// Rows from a daemon reply.
pub fn parse(body: &[u8]) -> Option<Vec<Server>> {
    let mut f = Fields::new(body);
    let count = f.u32()?;
    (0..count)
        .map(|_| {
            Some(Server {
                app: f.u32()?,
                ip: f.u32()?,
                conn_port: u16::try_from(f.u32()?).ok()?,
                query_port: u16::try_from(f.u32()?).ok()?,
                flags: f.u32()?,
                last_played: f.u32()?,
            })
        })
        .collect()
}

/// Adds or updates; returns its index.
fn add(list: &mut Vec<Server>, server: Server) -> usize {
    if let Some(i) = list.iter().position(|s| s.same(&server)) {
        list[i] = server;
        return i;
    }
    list.push(server);
    list.len() - 1
}

/// `FavoritesListChanged_t` bytes.
fn changed(server: &Server, added: bool, account: u32) -> Vec<u8> {
    Packed::new()
        .u32(server.ip)
        .u32(u32::from(server.query_port))
        .u32(u32::from(server.conn_port))
        .u32(server.app)
        .u32(server.flags)
        .bool(added)
        .u32(account)
        .finish()
}

#[derive(Default)]
struct Known {
    owner: usize,
    list: Option<Vec<Server>>,
}

static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);

fn known() -> MutexGuard<'static, Known> {
    KNOWN.lock().unwrap_or_else(|e| e.into_inner())
}

fn owner() -> usize {
    ipc::current().map_or(0, |d| Arc::as_ptr(&d) as usize)
}

/// The list, read once per connection.
pub fn list(pipe: HSteamPipe, user: HSteamUser) -> Vec<Server> {
    let owner = owner();
    if owner == 0 {
        return Vec::new();
    }
    {
        let known = known();
        if known.owner == owner
            && let Some(list) = &known.list
        {
            return list.clone();
        }
    }
    let reply = ipc::request(pipe, user, cmd::SERVER_FAVORITES, &[]);
    let list = game_calls::ok_body(&reply)
        .and_then(parse)
        .unwrap_or_default();
    *known() = Known {
        owner,
        list: Some(list.clone()),
    };
    list
}

/// Local edit first, then the daemon.
fn edit(pipe: HSteamPipe, user: HSteamUser, added: bool, server: Server, next: Vec<Server>) {
    let owner = owner();
    let before = {
        let mut known = known();
        known.owner = owner;
        known.list.replace(next)
    };
    let account = licensing::steam_id() as u32;
    let mut body = vec![u8::from(added)];
    server.put(&mut body);
    game_calls::send(
        pipe,
        user,
        cmd::EDIT_FAVORITE,
        &body,
        move |result, body| {
            let mut known = known();
            if known.owner != owner {
                return;
            }
            // Refused edits are undone.
            if result != licensing::eresult::OK {
                known.list = before;
            } else if let Some(list) = parse(body) {
                known.list = Some(list);
            }
            drop(known);
            state().post_callback(pipe, LIST_CHANGED, &changed(&server, added, account));
        },
    );
}

/// `AddFavoriteGame`; index or -1.
pub fn add_server(pipe: HSteamPipe, user: HSteamUser, server: Server) -> i32 {
    if ipc::current().is_none() || server.flags & 3 == 0 {
        return -1;
    }
    let mut next = list(pipe, user);
    let index = add(&mut next, server);
    edit(pipe, user, true, server, next);
    i32::try_from(index).unwrap_or(-1)
}

/// `RemoveFavoriteGame`; false when not listed.
pub fn remove_server(pipe: HSteamPipe, user: HSteamUser, server: Server) -> bool {
    let mut next = list(pipe, user);
    let before = next.len();
    next.retain(|s| !s.same(&server));
    if next.len() == before {
        return false;
    }
    edit(pipe, user, false, server, next);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(ip: u32, flags: u32) -> Server {
        Server {
            app: 480,
            ip,
            conn_port: 27015,
            query_port: 27016,
            flags,
            last_played: 9,
        }
    }

    #[test]
    fn rows_round_trip() {
        let mut body = 2u32.to_le_bytes().to_vec();
        server(1, 1).put(&mut body);
        server(2, 2).put(&mut body);
        assert_eq!(parse(&body), Some(vec![server(1, 1), server(2, 2)]));
        assert_eq!(parse(&body[..body.len() - 1]), None);
    }

    #[test]
    fn adding_twice_updates_one_row() {
        let mut list = Vec::new();
        assert_eq!(add(&mut list, server(1, 1)), 0);
        assert_eq!(add(&mut list, server(1, 2)), 1);
        let again = Server {
            last_played: 50,
            ..server(1, 2)
        };
        assert_eq!(add(&mut list, again), 1);
        assert_eq!(list, vec![server(1, 1), again]);
    }

    #[test]
    fn changed_callback_layout() {
        let b = changed(&server(7, 1), true, 33);
        assert_eq!(b.len(), 28);
        assert_eq!(&b[..4], &7u32.to_le_bytes());
        assert_eq!(&b[4..8], &27016u32.to_le_bytes());
        assert_eq!(&b[8..12], &27015u32.to_le_bytes());
        assert_eq!(&b[12..16], &480u32.to_le_bytes());
        assert_eq!((b[16], b[20], b[24]), (1, 1, 33));
    }

    #[test]
    fn no_daemon_fails_closed() {
        assert!(list(0, 0).is_empty());
        assert_eq!(add_server(0, 0, server(1, 1)), -1);
        assert!(!remove_server(0, 0, server(1, 1)));
    }
}
