//! `ISteamScreenshots` through the daemon.
//!
//! The daemon fills Steam's library.

use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use aureliaworks_abi::{HSteamPipe, HSteamUser, Slot};

use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user};
use crate::ipc::{self, put_blob};
use crate::log;
use crate::pack::Packed;
use crate::state::state;

/// Callback ids, probe-checked.
pub mod cb {
    pub const READY: i32 = 2301;
    pub const REQUESTED: i32 = 2302;
}

/// IPC command storing one shot.
const SCREENSHOT: u8 = 200;
/// `INVALID_SCREENSHOT_HANDLE`.
const INVALID: u32 = 0;
const RESULT_OK: i32 = 1;
const RESULT_FAIL: i32 = 2;
/// Fits one daemon frame.
const MAX_BYTES: usize = 48 * 1024 * 1024;

static NEXT: AtomicU32 = AtomicU32::new(1);
static HOOKED: AtomicBool = AtomicBool::new(false);

/// `ScreenshotReady_t` bytes.
fn ready_bytes(handle: u32, result: i32) -> Vec<u8> {
    Packed::new().u32(handle).i32(result).finish()
}

/// Hands a shot over; returns its handle.
fn submit(pipe: HSteamPipe, user: HSteamUser, body: &[u8]) -> u32 {
    let Some(daemon) = ipc::current() else {
        return INVALID;
    };
    let handle = NEXT.fetch_add(1, Ordering::Relaxed).max(1);
    daemon.request_async(pipe, user, SCREENSHOT, body, move |reply| {
        let result = match reply {
            Ok(_) => RESULT_OK,
            Err(e) => {
                log::line(&format!("screenshot: {e}"));
                RESULT_FAIL
            }
        };
        state().post_callback(pipe, cb::READY, &ready_bytes(handle, result));
    });
    handle
}

/// Raw shot body, when sizes agree.
fn raw_body(data: &[u8], width: c_int, height: c_int) -> Option<Vec<u8>> {
    let width = u32::try_from(width).ok().filter(|v| *v > 0)?;
    let height = u32::try_from(height).ok().filter(|v| *v > 0)?;
    let want = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(3)?;
    if want > MAX_BYTES || data.len() < want {
        return None;
    }
    let mut body = vec![0u8];
    body.extend_from_slice(&width.to_le_bytes());
    body.extend_from_slice(&height.to_le_bytes());
    put_blob(&mut body, &data[..want]);
    Some(body)
}

extern "C" fn write(
    this: *mut Iface,
    rgb: *const c_void,
    size: u32,
    width: c_int,
    height: c_int,
) -> u32 {
    guard("WriteScreenshot", INVALID, || {
        if rgb.is_null() || size as usize > MAX_BYTES {
            return INVALID;
        }
        // SAFETY: caller passes `size` bytes.
        let data = unsafe { std::slice::from_raw_parts(rgb.cast::<u8>(), size as usize) };
        let Some(body) = raw_body(data, width, height) else {
            log::line(&format!(
                "WriteScreenshot: {size} bytes for {width}x{height}"
            ));
            return INVALID;
        };
        let (pipe, user) = pipe_user(this);
        submit(pipe, user, &body)
    })
}

/// File the game may read itself.
fn read_file(path: *const c_char) -> Option<Vec<u8>> {
    // SAFETY: caller passes a C string.
    let path = unsafe { iface::c_str(path) }.filter(|p| !p.is_empty())?;
    let size = std::fs::metadata(&path).ok()?.len();
    if size > MAX_BYTES as u64 / 2 {
        return None;
    }
    std::fs::read(&path).ok()
}

extern "C" fn add(
    this: *mut Iface,
    file: *const c_char,
    thumbnail: *const c_char,
    _width: c_int,
    _height: c_int,
) -> u32 {
    guard("AddScreenshotToLibrary", INVALID, || {
        let Some(image) = read_file(file) else {
            log::line("AddScreenshotToLibrary: file unreadable or too large");
            return INVALID;
        };
        let mut body = vec![1u8];
        put_blob(&mut body, &image);
        put_blob(&mut body, &read_file(thumbnail).unwrap_or_default());
        let (pipe, user) = pipe_user(this);
        submit(pipe, user, &body)
    })
}

/// Only hooked games take shots.
extern "C" fn trigger(this: *mut Iface) {
    guard("TriggerScreenshot", (), || {
        if HOOKED.load(Ordering::SeqCst) {
            let (pipe, _) = pipe_user(this);
            state().post_callback(pipe, cb::REQUESTED, &[0]);
        } else {
            log::once(
                "screenshot:trigger",
                "TriggerScreenshot: no overlay takes the picture",
            );
        }
    })
}

extern "C" fn hook(_this: *mut Iface, on: bool) {
    HOOKED.store(on, Ordering::SeqCst);
}

extern "C" fn is_hooked(_this: *mut Iface) -> bool {
    HOOKED.load(Ordering::SeqCst)
}

/// Implemented screenshot slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "WriteScreenshot" => write as Slot,
        "AddScreenshotToLibrary" => add as Slot,
        "TriggerScreenshot" => trigger as Slot,
        "HookScreenshots" => hook as Slot,
        "IsScreenshotsHooked" => is_hooked as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_sizes_must_agree() {
        let body = raw_body(&[7; 12], 2, 2).unwrap();
        assert_eq!(body.len(), 1 + 4 + 4 + 4 + 12);
        assert_eq!((body[0], body[1], body[5], body[9]), (0, 2, 2, 12));
        assert!(raw_body(&[7; 11], 2, 2).is_none());
        assert!(raw_body(&[7; 12], -2, 2).is_none());
        assert!(raw_body(&[], i32::MAX, i32::MAX).is_none());
    }

    #[test]
    fn ready_layout() {
        assert_eq!(ready_bytes(5, 1), [5, 0, 0, 0, 1, 0, 0, 0]);
    }

    #[test]
    fn offline_shots_get_no_handle() {
        let data = [0u8; 3];
        let handle = write(std::ptr::null_mut(), data.as_ptr().cast(), 3, 1, 1);
        assert_eq!(handle, INVALID);
    }
}
