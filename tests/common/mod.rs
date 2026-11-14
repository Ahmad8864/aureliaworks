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
    fake_daemon_answering(path, welcome_code, 7, |_, _, _| {
        (ipc::status::UNSUPPORTED, Vec::new())
    });
}

/// Answers requests: app, command, body.
pub type Answer = fn(u32, u8, &[u8]) -> (u8, Vec<u8>);

/// Fake daemon as `steam_id` with answers.
pub fn fake_daemon_answering(path: &Path, welcome_code: u8, steam_id: u64, answer: Answer) {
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
                welcome.extend_from_slice(&steam_id.to_le_bytes());
                ipc::put_blob(&mut welcome, b"");
                ipc::write_frame(&mut stream, ipc::frame::WELCOME, &welcome).unwrap();
                // Answer until the client hangs up.
                while let Ok((kind, payload)) = ipc::read_frame(&mut stream) {
                    if kind != ipc::frame::REQUEST || payload.len() < 17 {
                        continue;
                    }
                    let app = u32::from_le_bytes(payload[4..8].try_into().unwrap());
                    let (code, body) = answer(app, payload[16], &payload[17..]);
                    let mut reply = payload[..4].to_vec();
                    reply.push(code);
                    reply.extend_from_slice(&body);
                    if ipc::write_frame(&mut stream, ipc::frame::RESPONSE, &reply).is_err() {
                        return;
                    }
                }
            });
        }
    });
}

/// RFC 8032 test 1 key pair.
pub const CERT_SEED: [u8; 32] = [
    0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c, 0xc4,
    0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae, 0x7f, 0x60,
];
pub const CERT_PUBLIC: [u8; 32] = [
    0xd7, 0x5a, 0x98, 0x01, 0x82, 0xb1, 0x0a, 0xb7, 0xd5, 0x4b, 0xfe, 0xd3, 0xc9, 0x64, 0x07, 0x3a,
    0x0e, 0xe1, 0x72, 0xf3, 0xda, 0xa6, 0x23, 0x25, 0xaf, 0x02, 0x1a, 0x68, 0xf7, 0x07, 0x51, 0x1a,
];

/// Protobuf length-delimited field.
fn field(out: &mut Vec<u8>, tag: u8, bytes: &[u8]) {
    assert!(bytes.len() < 128);
    out.extend_from_slice(&[tag, bytes.len() as u8]);
    out.extend_from_slice(bytes);
}

/// Daemon-style signed cert with key.
pub fn signed_cert(steam_id: u64, app: u32, expiry: u32) -> Vec<u8> {
    let mut cert = vec![0x08, 0x01];
    field(&mut cert, 0x12, &CERT_PUBLIC);
    field(&mut cert, 0x62, format!("steamid:{steam_id}").as_bytes());
    cert.push(0x4D);
    cert.extend_from_slice(&expiry.to_le_bytes());
    cert.extend_from_slice(&[0x50, (app & 0x7F) as u8 | 0x80, (app >> 7) as u8]);
    let mut signed = Vec::new();
    field(&mut signed, 0x22, &cert);
    signed.push(0x29);
    signed.extend_from_slice(&0x1234_5678_9abc_def0u64.to_le_bytes());
    field(&mut signed, 0x32, &[7; 64]);
    field(&mut signed, 0x0A, &CERT_SEED);
    signed
}

/// Unix time now.
pub fn unix_now() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as u32
}

/// Daemon wire format, test copy.
///
/// Not the rlib: it embeds GNS.
pub mod ipc {
    use std::io::{Read, Write};

    pub const SOCKET_ENV: &str = "AURELIA_DAEMON_SOCKET";

    pub mod frame {
        pub const HELLO: u8 = 0x21;
        pub const REQUEST: u8 = 0x22;
        pub const WELCOME: u8 = 0x31;
        pub const RESPONSE: u8 = 0x32;
    }

    pub mod welcome {
        pub const OK: u8 = 0;
        pub const NO_SESSION: u8 = 1;
    }

    pub mod status {
        pub const OK: u8 = 0;
        pub const UNSUPPORTED: u8 = 3;
    }

    pub const NETWORKING_CERT: u8 = 110;
    pub const APP_INFO: u8 = 7;
    pub const LANGUAGES: u8 = 120;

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
