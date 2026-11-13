//! Loads the built .so like lsteamclient.

use std::ffi::{CString, c_char, c_int, c_void};
use std::path::PathBuf;
use std::process::Command;

use aurelia_steamworks_abi::{CallbackMsg, SteamApiCallCompleted, slots};

const RTLD_NOW: c_int = 2;

#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(path: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

/// Target triple matching this test.
const TRIPLE: &str = if cfg!(target_arch = "x86") {
    "i686-unknown-linux-gnu"
} else {
    "x86_64-unknown-linux-gnu"
};

/// Builds the cdylib with test hooks.
fn build_so() -> PathBuf {
    let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("load-so");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = Command::new(cargo)
        .args([
            "build",
            "--lib",
            "--features",
            "test-hooks",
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

struct Lib(*mut c_void);

impl Lib {
    fn open() -> Self {
        let path = build_so();
        let c = CString::new(path.to_str().unwrap()).unwrap();
        let handle = unsafe { dlopen(c.as_ptr(), RTLD_NOW) };
        if handle.is_null() {
            let err = unsafe { std::ffi::CStr::from_ptr(dlerror()) };
            panic!("dlopen failed: {err:?}");
        }
        Self(handle)
    }

    fn sym<T: Copy>(&self, name: &str) -> T {
        let c = CString::new(name).unwrap();
        let ptr = unsafe { dlsym(self.0, c.as_ptr()) };
        assert!(!ptr.is_null(), "missing export {name}");
        unsafe { std::mem::transmute_copy(&ptr) }
    }
}

struct Object {
    this: *mut c_void,
    version: &'static str,
}

impl Object {
    fn slot<T: Copy>(&self, method: &str) -> T {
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

type CreateInterface = unsafe extern "C" fn(*const c_char, *mut c_int) -> *mut c_void;
type BGetCallback = unsafe extern "C" fn(i32, *mut CallbackMsg) -> bool;
type FreeLastCallback = unsafe extern "C" fn(i32);
type GetApiCallResult =
    unsafe extern "C" fn(i32, u64, *mut c_void, c_int, c_int, *mut bool) -> bool;
type IsKnown = unsafe extern "C" fn(*const c_char) -> bool;
type NotifyMissing = unsafe extern "C" fn(i32, *const c_char);
type ReleaseTls = unsafe extern "C" fn(bool);
type PostCallback = unsafe extern "C" fn(i32, c_int, *const u8, c_int) -> bool;
type StartCall = unsafe extern "C" fn(i32) -> u64;
type FinishCall = unsafe extern "C" fn(u64, c_int, *const u8, c_int, bool) -> bool;

type CreatePipe = unsafe extern "C" fn(*mut c_void) -> i32;
type ConnectUser = unsafe extern "C" fn(*mut c_void, i32) -> i32;
type ReleasePipe = unsafe extern "C" fn(*mut c_void, i32) -> bool;
type ReleaseUser = unsafe extern "C" fn(*mut c_void, i32, i32);
type GetIface = unsafe extern "C" fn(*mut c_void, i32, i32, *const c_char) -> *mut c_void;
type GetUtils = unsafe extern "C" fn(*mut c_void, i32, *const c_char) -> *mut c_void;
type AnyCall = unsafe extern "C" fn(*mut c_void) -> u64;

fn next(get: BGetCallback, pipe: i32) -> Option<CallbackMsg> {
    let mut msg = std::mem::MaybeUninit::<CallbackMsg>::zeroed();
    unsafe { get(pipe, msg.as_mut_ptr()) }.then(|| unsafe { msg.assume_init() })
}

#[test]
fn loaded_so_serves_pipes_users_and_callbacks() {
    let log = std::env::temp_dir().join(format!("aurelia-steamworks-{}.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    // SAFETY: single-threaded before loading.
    unsafe { std::env::set_var("AURELIA_STEAMWORKS_LOG", &log) };

    let lib = Lib::open();
    let create: CreateInterface = lib.sym("CreateInterface");
    let get_cb: BGetCallback = lib.sym("Steam_BGetCallback");
    let free_cb: FreeLastCallback = lib.sym("Steam_FreeLastCallback");
    let get_result: GetApiCallResult = lib.sym("Steam_GetAPICallResult");
    let is_known: IsKnown = lib.sym("Steam_IsKnownInterface");
    let notify: NotifyMissing = lib.sym("Steam_NotifyMissingInterface");
    let release_tls: ReleaseTls = lib.sym("Steam_ReleaseThreadLocalMemory");
    let post: PostCallback = lib.sym("AureliaSteamworks_TestPostCallback");
    let start: StartCall = lib.sym("AureliaSteamworks_TestStartCall");
    let finish: FinishCall = lib.sym("AureliaSteamworks_TestFinishCall");

    let version = CString::new("SteamClient020").unwrap();
    let mut rc = -1;
    let this = unsafe { create(version.as_ptr(), &mut rc) };
    assert!(!this.is_null());
    assert_eq!(rc, 0);
    let client = Object {
        this,
        version: "SteamClient020",
    };

    let pipe = unsafe { client.slot::<CreatePipe>("CreateSteamPipe")(this) };
    assert!(pipe > 0);
    let user = unsafe { client.slot::<ConnectUser>("ConnectToGlobalUser")(this, pipe) };
    assert!(user > 0);

    let user_v = CString::new("SteamUser021").unwrap();
    let steam_user =
        unsafe { client.slot::<GetIface>("GetISteamUser")(this, user, pipe, user_v.as_ptr()) };
    assert!(!steam_user.is_null());
    let bad =
        unsafe { client.slot::<GetIface>("GetISteamUser")(this, user + 50, pipe, user_v.as_ptr()) };
    assert!(bad.is_null());
    let missing_v = CString::new("SteamUser999").unwrap();
    let missing =
        unsafe { client.slot::<GetIface>("GetISteamUser")(this, user, pipe, missing_v.as_ptr()) };
    assert!(missing.is_null());

    let user_obj = Object {
        this: steam_user,
        version: "SteamUser021",
    };
    let logged_on = unsafe { user_obj.slot::<AnyCall>("BLoggedOn")(steam_user) };
    assert_eq!(logged_on, 0, "stubs fail closed");
    #[cfg(target_arch = "x86")]
    i386::check_struct_returns(&client, &user_obj, user, pipe);

    assert!(next(get_cb, pipe).is_none());
    let payload = [1u8, 2, 3, 4];
    assert!(unsafe { post(pipe, 101, payload.as_ptr(), 4) });
    let msg = next(get_cb, pipe).expect("queued callback");
    assert_eq!(
        ({ msg.user }, { msg.callback }, { msg.param_size }),
        (user, 101, 4)
    );
    assert_eq!(
        unsafe { std::slice::from_raw_parts(msg.param, 4) },
        &payload
    );
    unsafe { free_cb(pipe) };
    assert!(next(get_cb, pipe).is_none());

    let call = unsafe { start(pipe) };
    assert_ne!(call, 0);
    let result = [7u8; 8];
    assert!(unsafe { finish(call, 1234, result.as_ptr(), 8, false) });
    let msg = next(get_cb, pipe).expect("completion callback");
    assert_eq!({ msg.callback }, SteamApiCallCompleted::ID);
    let done = unsafe { std::slice::from_raw_parts(msg.param, 16) };
    assert_eq!(&done[..8], &call.to_ne_bytes());
    unsafe { free_cb(pipe) };

    let utils_v = CString::new("SteamUtils010").unwrap();
    let utils = unsafe { client.slot::<GetUtils>("GetISteamUtils")(this, pipe, utils_v.as_ptr()) };
    assert!(!utils.is_null());

    let mut out = [0u8; 8];
    let mut failed = true;
    let got = unsafe { get_result(pipe, call, out.as_mut_ptr().cast(), 8, 1234, &mut failed) };
    assert!(got);
    assert!(!failed);
    assert_eq!(out, result);

    let known = CString::new("SteamFriends017").unwrap();
    assert!(unsafe { is_known(known.as_ptr()) });
    let unknown = CString::new("SteamNothing001").unwrap();
    assert!(!unsafe { is_known(unknown.as_ptr()) });
    unsafe { notify(pipe, unknown.as_ptr()) };
    unsafe { release_tls(false) };

    unsafe { client.slot::<ReleaseUser>("ReleaseUser")(this, pipe, user) };
    assert!(unsafe { client.slot::<ReleasePipe>("BReleaseSteamPipe")(this, pipe) });
    assert!(!unsafe { client.slot::<ReleasePipe>("BReleaseSteamPipe")(this, pipe) });

    let text = std::fs::read_to_string(&log).unwrap();
    assert!(
        text.contains("unimplemented: SteamUser021::BLoggedOn"),
        "{text}"
    );
    #[cfg(target_arch = "x86")]
    assert!(
        text.contains("SteamUser021::GetSteamID (slot 2) returns an invalid CSteamID"),
        "{text}"
    );
    assert!(text.contains("missing interface: SteamUser999"), "{text}");
    assert!(
        text.contains("missing interface: SteamNothing001"),
        "{text}"
    );
    assert!(
        text.contains("game reports missing interface: SteamNothing001"),
        "{text}"
    );
    let _ = std::fs::remove_file(&log);
}

/// i386 sret checks through the vtable.
#[cfg(target_arch = "x86")]
mod i386 {
    use super::*;

    /// Calls with sret; returns eax, leftover.
    fn call_sret(f: *const c_void, out: *mut u8, this: *mut c_void) -> (u32, u32) {
        let (eax, left): (u32, u32);
        // SAFETY: cdecl method, sret first.
        unsafe {
            std::arch::asm!(
                "mov edi, esp",
                "sub esp, 8",
                "push {this}",
                "push {out}",
                "call {f}",
                "lea ecx, [edi - 8]",
                "sub ecx, esp",
                "mov esp, edi",
                f = in(reg) f,
                this = in(reg) this,
                out = in(reg) out,
                out("edi") _,
                lateout("eax") eax,
                lateout("ecx") left,
                clobber_abi("C"),
            );
        }
        (eax, left)
    }

    pub fn check_struct_returns(client: &Object, user_obj: &Object, user: i32, pipe: i32) {
        let mut id = [0xaau8; 8];
        let get_id: *const c_void = user_obj.slot("GetSteamID");
        let (eax, left) = call_sret(get_id, id.as_mut_ptr(), user_obj.this);
        assert_eq!(eax, id.as_ptr() as u32);
        assert_eq!(left, 4, "callee pops sret pointer");
        assert_eq!(id, [0; 8], "invalid CSteamID");

        let friends_v = CString::new("SteamFriends017").unwrap();
        let friends = unsafe {
            client.slot::<GetIface>("GetISteamFriends")(client.this, user, pipe, friends_v.as_ptr())
        };
        assert!(!friends.is_null());
        let vtable = unsafe { *(friends as *const *const *const c_void) };
        let entry = unsafe { *vtable.add(12) };
        let mut buf = [0x55u8; 8];
        let (eax, left) = call_sret(entry, buf.as_mut_ptr(), friends);
        assert_eq!(eax, buf.as_ptr() as u32);
        assert_eq!(left, 4, "tableless stub pops sret");
    }
}
