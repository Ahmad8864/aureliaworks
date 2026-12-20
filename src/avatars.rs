//! Avatars, achievement icons, image handles.
//!
//! Daemon downloads; handles live here.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{HSteamPipe, HSteamUser};

use crate::ipc::{self, Fields, cmd};
use crate::log;
use crate::state::state;

/// `AvatarImageLoaded_t` callback ID.
pub const AVATAR_LOADED: i32 = 334;
/// Wire sizes: small, medium, large.
pub const SMALL: u8 = 0;
pub const MEDIUM: u8 = 1;
pub const LARGE: u8 = 2;
/// Handle meaning "still loading".
pub const LOADING: i32 = -1;
/// `UserAchievementIconFetched_t` callback ID.
pub const ICON_FETCHED: i32 = 1109;

/// What an image shows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Avatar(u64, u8),
    /// Name and achieved flag.
    Icon(String, bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    Loading,
    Ready(i32),
    /// Failed on this connection.
    Failed(usize),
}

/// One decoded RGBA image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
}

#[derive(Default)]
struct Images {
    next: i32,
    by_key: HashMap<Key, Entry>,
    images: HashMap<i32, Image>,
}

static IMAGES: LazyLock<Mutex<Images>> = LazyLock::new(Mutex::default);

fn images() -> MutexGuard<'static, Images> {
    IMAGES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Width, height, RGBA from the daemon.
pub fn parse_avatar(body: &[u8]) -> Option<Image> {
    let mut f = Fields::new(body);
    let (width, height) = (f.u32()?, f.u32()?);
    let rgba = f.rest();
    let expected = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)?;
    (width > 0 && height > 0 && rgba.len() == expected).then(|| Image {
        width,
        height,
        rgba: Arc::new(rgba.to_vec()),
    })
}

/// `AvatarImageLoaded_t` bytes.
pub fn loaded_payload(steam_id: u64, handle: i32, image: &Image) -> [u8; 20] {
    let mut out = [0u8; 20];
    out[..8].copy_from_slice(&steam_id.to_le_bytes());
    out[8..12].copy_from_slice(&handle.to_le_bytes());
    out[12..16].copy_from_slice(&image.width.to_le_bytes());
    out[16..].copy_from_slice(&image.height.to_le_bytes());
    out
}

/// Stores an image; returns its handle.
fn register(key: Key, image: Image) -> i32 {
    let mut images = images();
    images.next = images.next.checked_add(1).filter(|n| *n > 0).unwrap_or(1);
    let handle = images.next;
    images.images.insert(handle, image);
    images.by_key.insert(key, Entry::Ready(handle));
    handle
}

/// Connection identity for retries.
fn conn_of(daemon: &Arc<ipc::Daemon>) -> usize {
    Arc::as_ptr(daemon) as usize
}

/// Known answer, else marks loading.
fn lookup(key: &Key, conn: usize, loading: i32) -> Option<i32> {
    let mut images = images();
    match images.by_key.get(key) {
        Some(Entry::Ready(handle)) => Some(*handle),
        Some(Entry::Loading) => Some(loading),
        // Retry once per reconnect.
        Some(Entry::Failed(at)) if *at == conn => Some(0),
        _ => {
            images.by_key.insert(key.clone(), Entry::Loading);
            None
        }
    }
}

/// Handle, -1 while loading, 0 none.
pub fn avatar(pipe: HSteamPipe, user: HSteamUser, steam_id: u64, size: u8) -> i32 {
    let Some(daemon) = ipc::current() else {
        return 0;
    };
    if steam_id == 0 {
        return 0;
    }
    let key = Key::Avatar(steam_id, size);
    let conn = conn_of(&daemon);
    if let Some(known) = lookup(&key, conn, LOADING) {
        return known;
    }
    let mut body = steam_id.to_le_bytes().to_vec();
    body.push(size);
    daemon.request_async(pipe, user, cmd::AVATAR, &body, move |reply| {
        let image = match reply.map(|b| parse_avatar(&b)) {
            Ok(Some(image)) => image,
            outcome => {
                log::line(&format!("avatar of {steam_id}: {outcome:?}"));
                images().by_key.insert(key, Entry::Failed(conn));
                return;
            }
        };
        let handle = register(key.clone(), image.clone());
        let payload = loaded_payload(steam_id, handle, &image);
        state().post_callback(pipe, AVATAR_LOADED, &payload);
    });
    LOADING
}

/// `UserAchievementIconFetched_t`, 144 bytes.
pub fn icon_payload(game: u64, name: &str, achieved: bool, handle: i32) -> Vec<u8> {
    let mut out = vec![0u8; 144];
    out[..8].copy_from_slice(&game.to_le_bytes());
    let name = name.as_bytes();
    let n = name.len().min(127);
    out[8..8 + n].copy_from_slice(&name[..n]);
    out[136] = u8::from(achieved);
    out[140..].copy_from_slice(&handle.to_le_bytes());
    out
}

/// Icon handle, else 0 and fetch.
pub fn achievement_icon(pipe: HSteamPipe, user: HSteamUser, name: &str, achieved: bool) -> i32 {
    let Some(daemon) = ipc::current() else {
        return 0;
    };
    let key = Key::Icon(name.to_string(), achieved);
    let conn = conn_of(&daemon);
    if let Some(known) = lookup(&key, conn, 0) {
        return known;
    }
    let game = u64::from(daemon.app_id());
    let name = name.to_string();
    let mut body = vec![u8::from(achieved)];
    ipc::put_blob(&mut body, name.as_bytes());
    daemon.request_async(pipe, user, cmd::ACHIEVEMENT_ICON, &body, move |reply| {
        let handle = match reply.map(|b| parse_avatar(&b)) {
            Ok(Some(image)) => register(key, image),
            outcome => {
                log::line(&format!("icon of {name}: {outcome:?}"));
                images().by_key.insert(key, Entry::Failed(conn));
                0
            }
        };
        let payload = icon_payload(game, &name, achieved, handle);
        state().post_callback(pipe, ICON_FETCHED, &payload);
    });
    0
}

/// Image behind a handle.
pub fn image(handle: i32) -> Option<Image> {
    images().images.get(&handle).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(w: u32, h: u32, n: usize) -> Vec<u8> {
        let mut out = w.to_le_bytes().to_vec();
        out.extend_from_slice(&h.to_le_bytes());
        out.extend(std::iter::repeat_n(9u8, n));
        out
    }

    #[test]
    fn parses_daemon_avatar() {
        let image = parse_avatar(&body(2, 2, 16)).unwrap();
        assert_eq!((image.width, image.height, image.rgba.len()), (2, 2, 16));
        assert!(parse_avatar(&body(2, 2, 15)).is_none());
        assert!(parse_avatar(&body(0, 2, 0)).is_none());
        assert!(parse_avatar(&[1, 0]).is_none());
        let huge = body(u32::MAX, u32::MAX, 0);
        assert!(parse_avatar(&huge).is_none());
    }

    #[test]
    fn loaded_callback_layout() {
        let image = parse_avatar(&body(3, 4, 48)).unwrap();
        let p = loaded_payload(7, 5, &image);
        assert_eq!(&p[..8], &7u64.to_le_bytes());
        assert_eq!(&p[8..12], &5i32.to_le_bytes());
        assert_eq!(&p[12..16], &3u32.to_le_bytes());
        assert_eq!(&p[16..], &4u32.to_le_bytes());
    }

    #[test]
    fn handles_are_distinct_and_positive() {
        let a = register(Key::Avatar(1, SMALL), parse_avatar(&body(1, 1, 4)).unwrap());
        let b = register(
            Key::Icon("A".into(), true),
            parse_avatar(&body(1, 1, 4)).unwrap(),
        );
        assert!(a > 0 && b > 0 && a != b);
        assert_eq!(image(b).unwrap().width, 1);
        assert!(image(0).is_none());
    }

    #[test]
    fn failures_retry_once_per_connection() {
        let key = Key::Avatar(42, LARGE);
        assert_eq!(lookup(&key, 1, LOADING), None, "first fetch");
        assert_eq!(lookup(&key, 1, LOADING), Some(LOADING));
        images().by_key.insert(key.clone(), Entry::Failed(1));
        assert_eq!(lookup(&key, 1, LOADING), Some(0), "same connection");
        assert_eq!(lookup(&key, 2, LOADING), None, "retry after reconnect");
        images().by_key.insert(key.clone(), Entry::Failed(2));
        assert_eq!(lookup(&key, 2, LOADING), Some(0), "only once");
    }

    #[test]
    fn no_daemon_means_no_avatar() {
        assert_eq!(avatar(1, 1, 76_561_197_960_287_930, MEDIUM), 0);
        assert_eq!(achievement_icon(1, 1, "ACH_A", true), 0);
    }

    #[test]
    fn icon_callback_layout() {
        let p = icon_payload(480, "ACH_A", true, 9);
        assert_eq!(p.len(), 144);
        assert_eq!(&p[..8], &480u64.to_le_bytes());
        assert_eq!(&p[8..14], b"ACH_A\0");
        assert_eq!(p[136], 1);
        assert_eq!(&p[140..], &9i32.to_le_bytes());
        let long = icon_payload(1, &"x".repeat(300), false, 0);
        assert_eq!(long[134], b'x');
        assert_eq!(long[135], 0, "name stays terminated");
    }
}
