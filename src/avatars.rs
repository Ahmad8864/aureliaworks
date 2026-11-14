//! Friend avatars and image handles.
//!
//! Daemon downloads; handles live here.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use aurelia_steamworks_abi::{HSteamPipe, HSteamUser};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    Loading,
    Ready(i32),
    Failed,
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
    by_key: HashMap<(u64, u8), Entry>,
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
fn register(key: (u64, u8), image: Image) -> i32 {
    let mut images = images();
    images.next = images.next.checked_add(1).filter(|n| *n > 0).unwrap_or(1);
    let handle = images.next;
    images.images.insert(handle, image);
    images.by_key.insert(key, Entry::Ready(handle));
    handle
}

/// Handle, -1 while loading, 0 none.
pub fn avatar(pipe: HSteamPipe, user: HSteamUser, steam_id: u64, size: u8) -> i32 {
    let Some(daemon) = ipc::current() else {
        return 0;
    };
    let key = (steam_id, size);
    {
        let mut images = images();
        match images.by_key.get(&key) {
            Some(Entry::Ready(handle)) => return *handle,
            Some(Entry::Loading) => return LOADING,
            Some(Entry::Failed) => return 0,
            None => {
                images.by_key.insert(key, Entry::Loading);
            }
        }
    }
    let mut body = steam_id.to_le_bytes().to_vec();
    body.push(size);
    daemon.request_async(pipe, user, cmd::AVATAR, &body, move |reply| {
        let image = match reply.map(|b| parse_avatar(&b)) {
            Ok(Some(image)) => image,
            outcome => {
                log::line(&format!("avatar of {steam_id}: {outcome:?}"));
                images().by_key.insert(key, Entry::Failed);
                return;
            }
        };
        let handle = register(key, image.clone());
        let payload = loaded_payload(steam_id, handle, &image);
        state().post_callback(pipe, AVATAR_LOADED, &payload);
    });
    LOADING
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
        let a = register((1, SMALL), parse_avatar(&body(1, 1, 4)).unwrap());
        let b = register((1, LARGE), parse_avatar(&body(1, 1, 4)).unwrap());
        assert!(a > 0 && b > 0 && a != b);
        assert_eq!(image(b).unwrap().width, 1);
        assert!(image(0).is_none());
    }

    #[test]
    fn no_daemon_means_no_avatar() {
        assert_eq!(avatar(1, 1, 76_561_197_960_287_930, MEDIUM), 0);
    }
}
