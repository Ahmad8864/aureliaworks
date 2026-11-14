//! Shared helpers for loading the .so.
#![allow(dead_code)]

use std::ffi::{CString, c_char, c_int, c_void};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;

use aurelia_steamworks_abi::{CallbackMsg, slots};

pub const RTLD_NOW: c_int = 2;

#[link(name = "dl")]
unsafe extern "C" {
    pub fn dlopen(path: *const c_char, flags: c_int) -> *mut c_void;
    pub fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    pub fn dlerror() -> *const c_char;
}

/// Builds the cdylib with test hooks.
/// Target triple matching this test.
pub const TRIPLE: &str = if cfg!(target_arch = "x86") {
    "i686-unknown-linux-gnu"
} else {
    "x86_64-unknown-linux-gnu"
};

/// Features matching this test build.
const FEATURES: &str = if cfg!(feature = "networking") {
    "test-hooks,networking"
} else {
    "test-hooks"
};

pub fn build_so() -> PathBuf {
    build_so_with(FEATURES, "load-so")
}

/// Builds with `features` into `dir`.
fn build_so_with(features: &str, dir: &str) -> PathBuf {
    let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(dir);
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = Command::new(cargo)
        .args([
            "build",
            "--lib",
            "--no-default-features",
            "--features",
            features,
            "--target",
            TRIPLE,
            "--manifest-path",
        ])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .status()
        .unwrap();
    assert!(status.success(), "cdylib build failed");
    target.join(TRIPLE).join("debug").join("libsteamclient.so")
}

pub struct Lib(pub *mut c_void);

impl Lib {
    pub fn open() -> Self {
        Self::load(&build_so())
    }

    /// Without GNS, for rlib-linked tests.
    ///
    /// Two GNS copies share host protobuf.
    pub fn open_plain() -> Self {
        Self::load(&build_so_with("test-hooks", "load-so-plain"))
    }

    fn load(path: &Path) -> Self {
        let c = CString::new(path.to_str().unwrap()).unwrap();
        let handle = unsafe { dlopen(c.as_ptr(), RTLD_NOW) };
        if handle.is_null() {
            let err = unsafe { std::ffi::CStr::from_ptr(dlerror()) };
            panic!("dlopen failed: {err:?}");
        }
        Self(handle)
    }

    pub fn sym<T: Copy>(&self, name: &str) -> T {
        let c = CString::new(name).unwrap();
        let ptr = unsafe { dlsym(self.0, c.as_ptr()) };
        assert!(!ptr.is_null(), "missing export {name}");
        unsafe { std::mem::transmute_copy(&ptr) }
    }
}

pub struct Object {
    pub this: *mut c_void,
    pub version: &'static str,
}

impl Object {
    pub fn slot<T: Copy>(&self, method: &str) -> T {
        let index = slots(self.version)
            .unwrap()
            .iter()
            .position(|m| *m == method)
            .unwrap();
        let vtable = unsafe { *(self.this as *const *const *const c_void) };
        let entry = unsafe { *vtable.add(index) };
        unsafe { std::mem::transmute_copy(&entry) }
    }
}

pub type CreateInterface = unsafe extern "C" fn(*const c_char, *mut c_int) -> *mut c_void;
pub type BGetCallback = unsafe extern "C" fn(i32, *mut CallbackMsg) -> bool;
pub type FreeLastCallback = unsafe extern "C" fn(i32);
pub type GetApiCallResult =
    unsafe extern "C" fn(i32, u64, *mut c_void, c_int, c_int, *mut bool) -> bool;
pub type IsKnown = unsafe extern "C" fn(*const c_char) -> bool;
pub type NotifyMissing = unsafe extern "C" fn(i32, *const c_char);
pub type ReleaseTls = unsafe extern "C" fn(bool);
pub type PostCallback = unsafe extern "C" fn(i32, c_int, *const u8, c_int) -> bool;
pub type StartCall = unsafe extern "C" fn(i32) -> u64;
pub type FinishCall = unsafe extern "C" fn(u64, c_int, *const u8, c_int, bool) -> bool;

pub type CreatePipe = unsafe extern "C" fn(*mut c_void) -> i32;
pub type ConnectUser = unsafe extern "C" fn(*mut c_void, i32) -> i32;
pub type ReleasePipe = unsafe extern "C" fn(*mut c_void, i32) -> bool;
pub type ReleaseUser = unsafe extern "C" fn(*mut c_void, i32, i32);
pub type GetIface = unsafe extern "C" fn(*mut c_void, i32, i32, *const c_char) -> *mut c_void;
pub type GetUtils = unsafe extern "C" fn(*mut c_void, i32, *const c_char) -> *mut c_void;
pub type AnyCall = unsafe extern "C" fn(*mut c_void) -> u64;

pub fn next(get: BGetCallback, pipe: i32) -> Option<CallbackMsg> {
    let mut msg = std::mem::MaybeUninit::<CallbackMsg>::zeroed();
    unsafe { get(pipe, msg.as_mut_ptr()) }.then(|| unsafe { msg.assume_init() })
}

/// Fake daemon answering every hello.
pub fn fake_daemon(path: &Path, welcome_code: u8) {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            std::thread::spawn(move || {
                let Ok((ipc::frame::HELLO, _)) = ipc::read_frame(&mut stream) else {
                    return;
                };
                let mut welcome = vec![welcome_code];
                welcome.extend_from_slice(&7u64.to_le_bytes());
                ipc::put_blob(&mut welcome, b"");
                ipc::write_frame(&mut stream, ipc::frame::WELCOME, &welcome).unwrap();
                // Hold until the client hangs up.
                while ipc::read_frame(&mut stream).is_ok() {}
            });
        }
    });
}

/// Daemon wire format, test copy.
///
/// Not the rlib: it embeds GNS.
pub mod ipc {
    use std::io::{Read, Write};

    pub const SOCKET_ENV: &str = "AURELIA_DAEMON_SOCKET";

    pub mod frame {
        pub const HELLO: u8 = 0x21;
        pub const WELCOME: u8 = 0x31;
    }

    pub mod welcome {
        pub const OK: u8 = 0;
        pub const NO_SESSION: u8 = 1;
    }

    pub fn put_blob(out: &mut Vec<u8>, bytes: &[u8]) {
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(bytes);
    }

    pub fn write_frame(w: &mut impl Write, kind: u8, payload: &[u8]) -> std::io::Result<()> {
        let mut buf = vec![kind];
        buf.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        buf.extend_from_slice(payload);
        w.write_all(&buf)
    }

    pub fn read_frame(r: &mut impl Read) -> std::io::Result<(u8, Vec<u8>)> {
        let mut head = [0u8; 5];
        r.read_exact(&mut head)?;
        let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]);
        let mut payload = vec![0u8; len as usize];
        r.read_exact(&mut payload)?;
        Ok((head[0], payload))
    }
}
