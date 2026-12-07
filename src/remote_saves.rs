//! Async, stream and batch Cloud saves.

use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::sync::{LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{API_CALL_INVALID, HSteamPipe, Slot, SteamApiCall};

use crate::cloud::{self, MAX_FILE_SIZE, Store};
use crate::guard::guard;
use crate::iface::{Iface, pipe_user};
use crate::licensing::eresult;
use crate::pack::Packed;
use crate::state::state;

/// `RemoteStorageFileWriteAsyncComplete_t`.
pub const WRITE_ASYNC_COMPLETE: i32 = 1331;
/// `RemoteStorageFileReadAsyncComplete_t`.
pub const READ_ASYNC_COMPLETE: i32 = 1332;
/// `k_UGCFileStreamHandleInvalid`.
pub const STREAM_INVALID: u64 = u64::MAX;
/// `k_ERemoteStoragePlatformAll`.
pub const PLATFORM_ALL: u32 = u32::MAX;

/// Open write stream.
#[derive(Debug)]
struct Stream {
    pipe: HSteamPipe,
    name: String,
    data: Vec<u8>,
}

/// Read waiting for its buffer.
#[derive(Debug)]
struct PendingRead {
    pipe: HSteamPipe,
    data: Vec<u8>,
}

#[derive(Debug, Default)]
struct Saves {
    next_stream: u64,
    streams: HashMap<u64, Stream>,
    reads: HashMap<SteamApiCall, PendingRead>,
}

static SAVES: LazyLock<Mutex<Saves>> = LazyLock::new(Mutex::default);

fn saves() -> MutexGuard<'static, Saves> {
    SAVES.lock().unwrap_or_else(|e| e.into_inner())
}

fn store(this: *mut Iface) -> Option<Store> {
    let (pipe, user) = pipe_user(this);
    cloud::store(pipe, user)
}

/// # Safety
/// `name` null or a C string.
unsafe fn name_of(name: *const c_char) -> Option<String> {
    // SAFETY: forwarded caller contract.
    unsafe { crate::iface::c_str(name) }
}

/// # Safety
/// `data` holds `len` bytes.
unsafe fn bytes_of<'a>(data: *const c_void, len: usize) -> Option<&'a [u8]> {
    if len == 0 {
        return Some(&[]);
    }
    if data.is_null() {
        return None;
    }
    // SAFETY: forwarded caller contract.
    Some(unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) })
}

/// `EResult` of a whole-file write.
pub fn write_result(store: Option<&Store>, name: &str, data: &[u8]) -> i32 {
    if store.is_some_and(|s| s.write(name, data)) {
        eresult::OK
    } else {
        eresult::FAIL
    }
}

/// Bytes `offset..offset+len`, clamped to file.
pub fn read_range(store: &Store, name: &str, offset: u32, len: u32) -> Option<Vec<u8>> {
    let size = usize::try_from(store.size(name)?).ok()?;
    let offset = usize::try_from(offset).ok()?;
    if offset >= size {
        return None;
    }
    let mut whole = vec![0u8; size];
    let n = store.read(name, &mut whole)?;
    let end = n.min(offset.saturating_add(usize::try_from(len).ok()?));
    (offset < end).then(|| whole[offset..end].to_vec())
}

pub fn write_async_bytes(result: i32) -> Vec<u8> {
    Packed::new().i32(result).finish()
}

pub fn read_async_bytes(call: SteamApiCall, result: i32, offset: u32, read: u32) -> Vec<u8> {
    Packed::new()
        .u64(call)
        .i32(result)
        .u32(offset)
        .u32(read)
        .finish()
}

extern "C" fn file_write_async(
    this: *mut Iface,
    name: *const c_char,
    data: *const c_void,
    len: u32,
) -> SteamApiCall {
    guard("FileWriteAsync", API_CALL_INVALID, || {
        // SAFETY: caller passes a C string.
        let Some(name) = (unsafe { name_of(name) }) else {
            return API_CALL_INVALID;
        };
        let len = usize::try_from(len).unwrap_or(usize::MAX);
        if len == 0 || len > MAX_FILE_SIZE {
            return API_CALL_INVALID;
        }
        // SAFETY: caller passes `len` bytes.
        let Some(bytes) = (unsafe { bytes_of(data, len) }) else {
            return API_CALL_INVALID;
        };
        let (pipe, _) = pipe_user(this);
        let call = state().start_call(pipe);
        if call == API_CALL_INVALID {
            return call;
        }
        let result = write_result(store(this).as_ref(), &name, bytes);
        state().finish_call(
            call,
            WRITE_ASYNC_COMPLETE,
            &write_async_bytes(result),
            false,
        );
        call
    })
}

extern "C" fn file_read_async(
    this: *mut Iface,
    name: *const c_char,
    offset: u32,
    len: u32,
) -> SteamApiCall {
    guard("FileReadAsync", API_CALL_INVALID, || {
        // SAFETY: caller passes a C string.
        let Some(name) = (unsafe { name_of(name) }) else {
            return API_CALL_INVALID;
        };
        let Some(data) = store(this).and_then(|s| read_range(&s, &name, offset, len)) else {
            return API_CALL_INVALID;
        };
        let (pipe, _) = pipe_user(this);
        let mut st = state();
        let call = st.start_call(pipe);
        if call == API_CALL_INVALID {
            return call;
        }
        let read = u32::try_from(data.len()).unwrap_or(u32::MAX);
        saves().reads.insert(call, PendingRead { pipe, data });
        let bytes = read_async_bytes(call, eresult::OK, offset, read);
        st.finish_call(call, READ_ASYNC_COMPLETE, &bytes, false);
        call
    })
}

/// Copies a finished async read.
pub fn take_read(pipe: HSteamPipe, call: SteamApiCall, out: &mut [u8]) -> bool {
    let mut s = saves();
    let Some(read) = s.reads.get(&call).filter(|r| r.pipe == pipe) else {
        return false;
    };
    if out.len() < read.data.len() {
        return false;
    }
    out[..read.data.len()].copy_from_slice(&read.data);
    s.reads.remove(&call);
    true
}

extern "C" fn file_read_async_complete(
    this: *mut Iface,
    call: SteamApiCall,
    out: *mut c_void,
    len: u32,
) -> bool {
    guard("FileReadAsyncComplete", false, || {
        let len = usize::try_from(len).unwrap_or(0);
        if out.is_null() {
            return false;
        }
        // SAFETY: caller passes `len` writable bytes.
        let buf = unsafe { std::slice::from_raw_parts_mut(out.cast::<u8>(), len) };
        take_read(pipe_user(this).0, call, buf)
    })
}

/// New stream handle for a name.
pub fn open_stream(pipe: HSteamPipe, name: &str) -> u64 {
    if cloud::normalize(name).is_none() {
        return STREAM_INVALID;
    }
    let mut s = saves();
    s.next_stream = s.next_stream.wrapping_add(1).max(1);
    if s.next_stream == STREAM_INVALID {
        s.next_stream = 1;
    }
    let handle = s.next_stream;
    let stream = Stream {
        pipe,
        name: name.to_owned(),
        data: Vec::new(),
    };
    s.streams.insert(handle, stream);
    handle
}

/// Appends a chunk; false past limits.
pub fn stream_chunk(pipe: HSteamPipe, handle: u64, chunk: &[u8]) -> bool {
    let mut s = saves();
    let Some(stream) = s.streams.get_mut(&handle).filter(|st| st.pipe == pipe) else {
        return false;
    };
    if stream.data.len().saturating_add(chunk.len()) > MAX_FILE_SIZE {
        return false;
    }
    stream.data.extend_from_slice(chunk);
    true
}

/// Removes a stream; name and data.
pub fn take_stream(pipe: HSteamPipe, handle: u64) -> Option<(String, Vec<u8>)> {
    let mut s = saves();
    s.streams.get(&handle).filter(|st| st.pipe == pipe)?;
    s.streams.remove(&handle).map(|st| (st.name, st.data))
}

extern "C" fn stream_open(this: *mut Iface, name: *const c_char) -> u64 {
    guard("FileWriteStreamOpen", STREAM_INVALID, || {
        // SAFETY: caller passes a C string.
        let Some(name) = (unsafe { name_of(name) }) else {
            return STREAM_INVALID;
        };
        open_stream(pipe_user(this).0, &name)
    })
}

extern "C" fn stream_write_chunk(
    this: *mut Iface,
    handle: u64,
    data: *const c_void,
    len: i32,
) -> bool {
    guard("FileWriteStreamWriteChunk", false, || {
        let Ok(len) = usize::try_from(len) else {
            return false;
        };
        // SAFETY: caller passes `len` bytes.
        let Some(chunk) = (unsafe { bytes_of(data, len) }) else {
            return false;
        };
        stream_chunk(pipe_user(this).0, handle, chunk)
    })
}

extern "C" fn stream_close(this: *mut Iface, handle: u64) -> bool {
    guard("FileWriteStreamClose", false, || {
        let Some((name, data)) = take_stream(pipe_user(this).0, handle) else {
            return false;
        };
        write_result(store(this).as_ref(), &name, &data) == eresult::OK
    })
}

extern "C" fn stream_cancel(this: *mut Iface, handle: u64) -> bool {
    guard("FileWriteStreamCancel", false, || {
        take_stream(pipe_user(this).0, handle).is_some()
    })
}

/// Writes are atomic per file already.
extern "C" fn write_batch(_this: *mut Iface) -> bool {
    true
}

extern "C" fn get_sync_platforms(this: *mut Iface, name: *const c_char) -> u32 {
    guard("GetSyncPlatforms", 0, || {
        // SAFETY: caller passes a C string.
        let name = unsafe { name_of(name) };
        let exists = name.zip(store(this)).is_some_and(|(n, s)| s.exists(&n));
        if exists { PLATFORM_ALL } else { 0 }
    })
}

/// Every file syncs everywhere.
extern "C" fn set_sync_platforms(_this: *mut Iface, _name: *const c_char, _p: u32) -> bool {
    true
}

/// No changes pushed mid-session.
extern "C" fn local_file_change_count(_this: *mut Iface) -> i32 {
    0
}

extern "C" fn local_file_change(
    _this: *mut Iface,
    _index: i32,
    change: *mut i32,
    path_type: *mut i32,
) -> *const c_char {
    for out in [change, path_type] {
        if !out.is_null() {
            // SAFETY: caller passes writable ints.
            unsafe { *out = 0 };
        }
    }
    c"".as_ptr()
}

/// Save slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "FileWriteAsync" => file_write_async as Slot,
        "FileReadAsync" => file_read_async as Slot,
        "FileReadAsyncComplete" => file_read_async_complete as Slot,
        "FileWriteStreamOpen" => stream_open as Slot,
        "FileWriteStreamWriteChunk" => stream_write_chunk as Slot,
        "FileWriteStreamClose" => stream_close as Slot,
        "FileWriteStreamCancel" => stream_cancel as Slot,
        "BeginFileWriteBatch" | "EndFileWriteBatch" => write_batch as Slot,
        "GetSyncPlatforms" => get_sync_platforms as Slot,
        "SetSyncPlatforms" => set_sync_platforms as Slot,
        "GetLocalFileChangeCount" => local_file_change_count as Slot,
        "GetLocalFileChange" => local_file_change as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
#[path = "remote_saves_tests.rs"]
mod tests;
