use super::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Fresh writable store.
fn temp_store(writable: bool) -> Store {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir: PathBuf =
        std::env::temp_dir().join(format!("aurelia-saves-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Store { dir, writable }
}

#[test]
fn write_result_follows_store() {
    let rw = temp_store(true);
    assert_eq!(
        write_result(Some(&rw), "win64_save/data00.bin", b"abc"),
        eresult::OK
    );
    assert!(rw.exists("win64_save/data00.bin"));
    let ro = temp_store(false);
    assert_eq!(write_result(Some(&ro), "a.sav", b"x"), eresult::FAIL);
    assert_eq!(write_result(None, "a.sav", b"x"), eresult::FAIL);
}

#[test]
fn ranges_clamp_to_the_file() {
    let s = temp_store(true);
    assert!(s.write("f.bin", b"0123456789"));
    assert_eq!(read_range(&s, "f.bin", 2, 3).unwrap(), b"234");
    assert_eq!(read_range(&s, "f.bin", 8, 100).unwrap(), b"89");
    assert!(read_range(&s, "f.bin", 10, 1).is_none());
    assert!(read_range(&s, "missing", 0, 1).is_none());
}

#[test]
fn callback_layouts() {
    assert_eq!(write_async_bytes(eresult::OK), 1i32.to_le_bytes());
    let read = read_async_bytes(7, eresult::OK, 2, 3);
    assert_eq!(read.len(), crate::pack::by_os(20, 24));
    assert_eq!(&read[..8], &7u64.to_le_bytes());
    assert_eq!(&read[8..12], &1i32.to_le_bytes());
    assert_eq!(&read[12..16], &2u32.to_le_bytes());
    assert_eq!(&read[16..20], &3u32.to_le_bytes());
}

#[test]
fn async_read_copies_once_per_pipe() {
    let pipe = state().create_pipe();
    let call = state().start_call(pipe);
    saves().reads.insert(
        call,
        PendingRead {
            pipe,
            data: b"save".to_vec(),
        },
    );
    let mut small = [0u8; 2];
    assert!(!take_read(pipe, call, &mut small));
    let mut out = [0u8; 6];
    assert!(!take_read(pipe + 1, call, &mut out));
    assert!(take_read(pipe, call, &mut out));
    assert_eq!(&out[..4], b"save");
    assert!(!take_read(pipe, call, &mut out));
}

#[test]
fn streams_collect_chunks() {
    let pipe = state().create_pipe();
    assert_eq!(open_stream(pipe, "../x"), STREAM_INVALID);
    let h = open_stream(pipe, "slot1.sav");
    assert_ne!(h, STREAM_INVALID);
    assert!(stream_chunk(pipe, h, b"ab"));
    assert!(stream_chunk(pipe, h, b"cd"));
    assert!(!stream_chunk(pipe + 1, h, b"x"));
    assert!(!stream_chunk(pipe, h, &vec![0; MAX_FILE_SIZE]));
    let (name, data) = take_stream(pipe, h).unwrap();
    assert_eq!(
        (name.as_str(), data.as_slice()),
        ("slot1.sav", &b"abcd"[..])
    );
    assert!(take_stream(pipe, h).is_none());
}

#[test]
fn no_daemon_fails_closed() {
    let this = std::ptr::null_mut();
    let name = c"save.dat".as_ptr();
    let data = [1u8];
    assert_eq!(
        file_write_async(this, name, data.as_ptr().cast(), 1),
        API_CALL_INVALID
    );
    assert_eq!(file_read_async(this, name, 0, 1), API_CALL_INVALID);
    let h = stream_open(this, name);
    assert!(stream_write_chunk(this, h, data.as_ptr().cast(), 1));
    assert!(!stream_close(this, h), "no store, no write");
    assert_eq!(get_sync_platforms(this, name), 0);
    assert!(write_batch(this));
    assert_eq!(local_file_change_count(this), 0);
}

#[test]
fn newest_storage_wires_save_methods() {
    let version = "STEAMREMOTESTORAGE_INTERFACE_VERSION016";
    let names = aureliaworks_abi::slots(version).unwrap();
    for needed in [
        "FileWriteAsync",
        "FileReadAsync",
        "FileReadAsyncComplete",
        "FileWriteStreamOpen",
        "FileWriteStreamWriteChunk",
        "FileWriteStreamClose",
        "FileWriteStreamCancel",
        "BeginFileWriteBatch",
        "EndFileWriteBatch",
        "GetSyncPlatforms",
        "SetSyncPlatforms",
        "GetLocalFileChangeCount",
        "GetLocalFileChange",
    ] {
        assert!(names.contains(&needed), "{needed}");
        assert!(
            crate::remote_storage::method(version, needed).is_some(),
            "{needed}"
        );
    }
}
