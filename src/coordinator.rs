//! `ISteamGameCoordinator` through the daemon.

use std::collections::{HashMap, VecDeque};
use std::ffi::{c_int, c_void};
use std::sync::{LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{HSteamPipe, Slot};

use crate::guard::guard;
use crate::iface::{Iface, pipe_user};
use crate::ipc::{self, Fields, put_blob};
use crate::log;
use crate::state::state;

/// Callback ids, probe-checked.
pub mod cb {
    pub const AVAILABLE: i32 = 1701;
    pub const FAILED: i32 = 1702;
}

/// `EGCResults`.
mod result {
    pub const OK: i32 = 0;
    pub const NO_MESSAGE: i32 = 1;
    pub const BUFFER_TOO_SMALL: i32 = 2;
    pub const NOT_LOGGED_ON: i32 = 3;
    pub const INVALID_MESSAGE: i32 = 4;
}

/// IPC command and push kind.
pub const GC: u8 = 201;
/// The daemon's limit too.
const MAX_PAYLOAD: usize = 4 * 1024 * 1024;
/// Unread messages kept per pipe.
const MAX_QUEUED: usize = 1024;

struct Message {
    kind: u32,
    payload: Vec<u8>,
}

type Queues = HashMap<HSteamPipe, VecDeque<Message>>;

static QUEUES: LazyLock<Mutex<Queues>> = LazyLock::new(Mutex::default);

fn queues() -> MutexGuard<'static, Queues> {
    QUEUES.lock().unwrap_or_else(|e| e.into_inner())
}

fn size_of(payload: &[u8]) -> u32 {
    u32::try_from(payload.len()).unwrap_or(u32::MAX)
}

/// Queues one message for `pipes`.
fn arrived(body: &[u8], pipes: &[HSteamPipe]) {
    let mut f = Fields::new(body);
    let (Some(kind), Some(payload)) = (f.u32(), f.blob()) else {
        return log::line("coordinator push: malformed");
    };
    for &pipe in pipes {
        {
            let mut queues = queues();
            let queue = queues.entry(pipe).or_default();
            if queue.len() == MAX_QUEUED {
                log::once("gc:full", "coordinator queue full; oldest dropped");
                queue.pop_front();
            }
            queue.push_back(Message {
                kind,
                payload: payload.to_vec(),
            });
        }
        let size = size_of(payload).to_le_bytes();
        state().post_callback(pipe, cb::AVAILABLE, &size);
    }
}

/// Daemon push into the queues.
pub fn on_push(body: &[u8]) {
    guard("coordinator push", (), || {
        let pipes = state().user_pipes();
        arrived(body, &pipes);
    })
}

extern "C" fn send(this: *mut Iface, kind: u32, data: *const c_void, size: u32) -> c_int {
    guard("SendMessage", result::INVALID_MESSAGE, || {
        let size = size as usize;
        if (data.is_null() && size != 0) || size > MAX_PAYLOAD {
            return result::INVALID_MESSAGE;
        }
        let (pipe, user) = pipe_user(this);
        let Some(daemon) = ipc::current() else {
            return result::NOT_LOGGED_ON;
        };
        let mut body = kind.to_le_bytes().to_vec();
        if size == 0 {
            put_blob(&mut body, &[]);
        } else {
            // SAFETY: caller passes `size` bytes.
            let data = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size) };
            put_blob(&mut body, data);
        }
        daemon.request_async(pipe, user, GC, &body, move |reply| {
            if let Err(e) = reply {
                log::line(&format!("coordinator message: {e}"));
                state().post_callback(pipe, cb::FAILED, &[0]);
            }
        });
        result::OK
    })
}

extern "C" fn available(this: *mut Iface, size: *mut u32) -> bool {
    guard("IsMessageAvailable", false, || {
        let (pipe, _) = pipe_user(this);
        let queues = queues();
        let Some(next) = queues.get(&pipe).and_then(VecDeque::front) else {
            return false;
        };
        if !size.is_null() {
            // SAFETY: caller passes an output.
            unsafe { size.write_unaligned(size_of(&next.payload)) };
        }
        true
    })
}

extern "C" fn retrieve(
    this: *mut Iface,
    kind: *mut u32,
    out: *mut c_void,
    room: u32,
    size: *mut u32,
) -> c_int {
    guard("RetrieveMessage", result::NO_MESSAGE, || {
        let (pipe, _) = pipe_user(this);
        let mut queues = queues();
        let queue = queues.entry(pipe).or_default();
        let Some(next) = queue.front() else {
            return result::NO_MESSAGE;
        };
        let len = size_of(&next.payload);
        // SAFETY: caller passes outputs.
        unsafe {
            if !kind.is_null() {
                kind.write_unaligned(next.kind);
            }
            if !size.is_null() {
                size.write_unaligned(len);
            }
        }
        if len > room || (out.is_null() && len != 0) {
            return result::BUFFER_TOO_SMALL;
        }
        if len != 0 {
            // SAFETY: `room` covers the payload.
            unsafe {
                std::ptr::copy_nonoverlapping(next.payload.as_ptr(), out.cast(), len as usize);
            }
        }
        queue.pop_front();
        result::OK
    })
}

/// Implemented coordinator slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "SendMessage" => send as Slot,
        "IsMessageAvailable" => available as Slot,
        "RetrieveMessage" => retrieve as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_wait_until_read() {
        let pipe = {
            let mut st = state();
            let pipe = st.create_pipe();
            st.connect_user(pipe);
            pipe
        };
        let obj = crate::iface::object("SteamGameCoordinator001", pipe, 1).cast();
        let mut size = 0;
        assert!(!available(obj, &mut size));
        let mut body = 0x8000_0FA6u32.to_le_bytes().to_vec();
        put_blob(&mut body, b"hello");
        arrived(&body, &[pipe]);
        {
            let st = state();
            assert_eq!(st.next_callback(pipe).unwrap().callback, cb::AVAILABLE);
        }
        assert!(available(obj, &mut size));
        assert_eq!(size, 5);

        let (mut kind, mut out) = (0u32, [0u8; 8]);
        let small = retrieve(obj, &mut kind, out.as_mut_ptr().cast(), 4, &mut size);
        assert_eq!(
            (small, out[0]),
            (result::BUFFER_TOO_SMALL, 0),
            "kept, untouched"
        );
        let ok = retrieve(obj, &mut kind, out.as_mut_ptr().cast(), 8, &mut size);
        assert_eq!(
            (ok, kind, &out[..5]),
            (result::OK, 0x8000_0FA6, &b"hello"[..])
        );
        let none = retrieve(obj, &mut kind, out.as_mut_ptr().cast(), 8, &mut size);
        assert_eq!(none, result::NO_MESSAGE);
    }

    #[test]
    fn every_method_is_served() {
        for name in aureliaworks_abi::slots("SteamGameCoordinator001").unwrap() {
            assert!(method(name).is_some(), "{name}");
        }
    }

    #[test]
    fn offline_is_not_logged_on() {
        let sent = send(std::ptr::null_mut(), 1, b"x".as_ptr().cast(), 1);
        assert_eq!(sent, result::NOT_LOGGED_ON);
        let bad = send(std::ptr::null_mut(), 1, std::ptr::null(), 1);
        assert_eq!(bad, result::INVALID_MESSAGE);
    }
}
