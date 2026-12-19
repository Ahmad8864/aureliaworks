//! Cloud files through the vtable.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::{CStr, CString, c_char, c_void};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use common::*;
use steamclient::ipc::{self, Fields, cloud_flag, cmd, frame, status};

const SID: u64 = 76_561_197_960_287_930;
const VERSION: &str = "STEAMREMOTESTORAGE_INTERFACE_VERSION014";

fn serve(mut stream: UnixStream, dir: PathBuf, flags: u8) {
    let Ok((frame::HELLO, _)) = ipc::read_frame(&mut stream) else {
        return;
    };
    let mut welcome = vec![ipc::welcome::OK];
    welcome.extend_from_slice(&SID.to_le_bytes());
    ipc::put_blob(&mut welcome, b"");
    ipc::write_frame(&mut stream, frame::WELCOME, &welcome).unwrap();
    while let Ok((frame::REQUEST, payload)) = ipc::read_frame(&mut stream) {
        let mut f = Fields::new(&payload);
        let id = f.u32().unwrap();
        let (_app, _pipe, _user) = (f.u32(), f.u32(), f.u32());
        let (code, body) = match f.u8().unwrap() {
            cmd::CLOUD_INFO => {
                let mut body = vec![flags];
                ipc::put_blob(&mut body, dir.to_str().unwrap().as_bytes());
                (status::OK, body)
            }
            cmd::CLOUD_QUOTA => {
                let mut body = 1_000u64.to_le_bytes().to_vec();
                body.extend_from_slice(&10u32.to_le_bytes());
                (status::OK, body)
            }
            _ => (status::UNSUPPORTED, Vec::new()),
        };
        let mut out = id.to_le_bytes().to_vec();
        out.push(code);
        out.extend_from_slice(&body);
        ipc::write_frame(&mut stream, frame::RESPONSE, &out).unwrap();
    }
}

fn cloud_daemon(socket: &Path, dir: PathBuf, flags: u8) {
    let _ = std::fs::remove_file(socket);
    let listener = UnixListener::bind(socket).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let dir = dir.clone();
            std::thread::spawn(move || serve(stream, dir, flags));
        }
    });
}

type WriteFn = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_void, i32) -> bool;
type ReadFn = unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void, i32) -> i32;
type NameFn = unsafe extern "C" fn(*mut c_void, *const c_char) -> bool;
type SizeFn = unsafe extern "C" fn(*mut c_void, *const c_char) -> i32;
type CountFn = unsafe extern "C" fn(*mut c_void) -> i32;
type ListFn = unsafe extern "C" fn(*mut c_void, i32, *mut i32) -> *const c_char;
type BoolFn = unsafe extern "C" fn(*mut c_void) -> bool;

#[test]
fn game_writes_lists_and_reads_cloud_files() {
    let tmp = std::env::temp_dir().join(format!("aurelia-sw-cloud-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let remote = tmp.join("userdata/22202/480/remote");
    std::fs::create_dir_all(&remote).unwrap();
    std::fs::write(remote.join("from_cloud.cfg"), b"synced").unwrap();
    let socket = tmp.join("daemon.sock");
    cloud_daemon(
        &socket,
        remote.clone(),
        cloud_flag::ENABLED | cloud_flag::WRITABLE,
    );
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var(ipc::SOCKET_ENV, &socket);
        std::env::set_var("SteamAppId", "480");
    }
    let lib = Lib::open();
    let create: CreateInterface = lib.sym("CreateInterface");
    let v = CString::new("SteamClient020").unwrap();
    let client = Object {
        this: unsafe { create(v.as_ptr(), std::ptr::null_mut()) },
        version: "SteamClient020",
    };
    let pipe = unsafe { client.slot::<CreatePipe>("CreateSteamPipe")(client.this) };
    let user = unsafe { client.slot::<ConnectUser>("ConnectToGlobalUser")(client.this, pipe) };
    assert!(user > 0);
    let version = CString::new(VERSION).unwrap();
    let get = client.slot::<GetIface>("GetISteamRemoteStorage");
    let this = unsafe { get(client.this, user, pipe, version.as_ptr()) };
    assert!(!this.is_null());
    let storage = Object {
        this,
        version: VERSION,
    };

    assert!(unsafe { storage.slot::<BoolFn>("IsCloudEnabledForAccount")(this) });
    let name = c"saves/slot1.sav";
    let data = b"progress";
    let write = storage.slot::<WriteFn>("FileWrite");
    assert!(unsafe { write(this, name.as_ptr(), data.as_ptr().cast(), 8) });
    assert_eq!(std::fs::read(remote.join("saves/slot1.sav")).unwrap(), data);
    let escape = c"../escape.sav";
    assert!(!unsafe { write(this, escape.as_ptr(), data.as_ptr().cast(), 8) });

    assert!(unsafe { storage.slot::<NameFn>("FileExists")(this, name.as_ptr()) });
    assert_eq!(
        unsafe { storage.slot::<SizeFn>("GetFileSize")(this, name.as_ptr()) },
        8
    );
    let mut out = [0u8; 16];
    let read = storage.slot::<ReadFn>("FileRead");
    let n = unsafe {
        read(
            this,
            c"from_cloud.cfg".as_ptr(),
            out.as_mut_ptr().cast(),
            16,
        )
    };
    assert_eq!(&out[..n as usize], b"synced");

    let count = unsafe { storage.slot::<CountFn>("GetFileCount")(this) };
    assert_eq!(count, 2);
    let list = storage.slot::<ListFn>("GetFileNameAndSize");
    let mut names = Vec::new();
    for i in 0..count {
        let mut size = 0;
        let ptr = unsafe { list(this, i, &mut size) };
        let listed = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_owned();
        names.push((listed, size));
    }
    assert_eq!(
        names,
        vec![
            ("from_cloud.cfg".to_string(), 6),
            ("saves/slot1.sav".to_string(), 8),
        ]
    );
    // Quota: PICS total minus folder.
    type Quota64 = unsafe extern "C" fn(*mut c_void, *mut u64, *mut u64) -> bool;
    let (mut total, mut free) = (0u64, 0u64);
    let quota = storage.slot::<Quota64>("GetQuota");
    assert!(unsafe { quota(this, &mut total, &mut free) });
    assert_eq!((total, free), (1_000, 1_000 - 14));
    let old = CString::new("STEAMREMOTESTORAGE_INTERFACE_VERSION012").unwrap();
    let this12 = unsafe { get(client.this, user, pipe, old.as_ptr()) };
    let storage12 = Object {
        this: this12,
        version: "STEAMREMOTESTORAGE_INTERFACE_VERSION012",
    };
    type Quota32 = unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32) -> bool;
    let (mut t32, mut f32_) = (0i32, 0i32);
    let quota12 = storage12.slot::<Quota32>("GetQuota");
    assert!(unsafe { quota12(this12, &mut t32, &mut f32_) });
    assert_eq!((t32, f32_), (1_000, 986));

    let delete = storage.slot::<NameFn>("FileDelete");
    assert!(!unsafe { delete(this, escape.as_ptr()) });
    assert!(unsafe { delete(this, name.as_ptr()) });
    assert!(!remote.join("saves/slot1.sav").exists());
    assert!(!unsafe { delete(this, name.as_ptr()) }, "already gone");
    // Forgotten files would upload again.
    let forget = storage.slot::<NameFn>("FileForget");
    assert!(!unsafe { forget(this, c"from_cloud.cfg".as_ptr()) });
    assert!(remote.join("from_cloud.cfg").exists());
    let _ = std::fs::remove_dir_all(&tmp);
}
