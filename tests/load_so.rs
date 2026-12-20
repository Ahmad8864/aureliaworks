//! Loads the built .so like lsteamclient.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::CString;

use aureliaworks_abi::SteamApiCallCompleted;
use common::*;

/// Valid SteamID for GNS identities.
const SID: u64 = 76_561_197_960_287_930;

/// Certificates for app 480 only.
fn answer(_app: u32, command: u8, _body: &[u8]) -> (u8, Vec<u8>) {
    if command != ipc::NETWORKING_CERT {
        return (ipc::status::UNSUPPORTED, Vec::new());
    }
    let expiry = unix_now() + 86_400;
    let mut body = expiry.to_le_bytes().to_vec();
    ipc::put_blob(&mut body, &signed_cert(SID, 480, expiry));
    (ipc::status::OK, body)
}

#[test]
fn loaded_so_serves_pipes_users_and_callbacks() {
    let log = std::env::temp_dir().join(format!("aureliaworks-{}.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let socket = std::env::temp_dir().join(format!("aurelia-sw-load-{}.sock", std::process::id()));
    fake_daemon_answering(&socket, ipc::welcome::OK, SID, answer);
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var("AURELIAWORKS_LOG", &log);
        std::env::set_var(ipc::SOCKET_ENV, &socket);
        std::env::set_var("SteamAppId", "480");
    }

    let lib = Lib::open();
    let create: CreateInterface = lib.sym("CreateInterface");
    let get_cb: BGetCallback = lib.sym("Steam_BGetCallback");
    let free_cb: FreeLastCallback = lib.sym("Steam_FreeLastCallback");
    let get_result: GetApiCallResult = lib.sym("Steam_GetAPICallResult");
    let is_known: IsKnown = lib.sym("Steam_IsKnownInterface");
    let notify: NotifyMissing = lib.sym("Steam_NotifyMissingInterface");
    let release_tls: ReleaseTls = lib.sym("Steam_ReleaseThreadLocalMemory");
    let post: PostCallback = lib.sym("Aureliaworks_TestPostCallback");
    let start: StartCall = lib.sym("Aureliaworks_TestStartCall");
    let finish: FinishCall = lib.sym("Aureliaworks_TestFinishCall");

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
    let missing_v = CString::new("SteamNope001").unwrap();
    let missing =
        unsafe { client.slot::<GetIface>("GetISteamUser")(this, user, pipe, missing_v.as_ptr()) };
    assert!(missing.is_null());
    // Newer versions borrow the nearest.
    let newer_v = CString::new("SteamUser999").unwrap();
    let newer =
        unsafe { client.slot::<GetIface>("GetISteamUser")(this, user, pipe, newer_v.as_ptr()) };
    assert!(!newer.is_null());

    // Embedded GNS serves networking.
    #[cfg(all(feature = "networking", target_os = "linux"))]
    for version in [
        "SteamNetworkingSockets013",
        "SteamNetworkingSockets012",
        "SteamNetworkingSockets008",
        "SteamNetworkingUtils004",
        "SteamNetworkingMessages002",
    ] {
        let v = CString::new(version).unwrap();
        let get = client.slot::<GetIface>("GetISteamGenericInterface");
        assert!(
            !unsafe { get(this, user, pipe, v.as_ptr()) }.is_null(),
            "{version}"
        );
    }

    let user_obj = Object {
        this: steam_user,
        version: "SteamUser021",
    };
    let badge = unsafe { user_obj.slot::<AnyCall>("GetGameBadgeLevel")(steam_user) };
    assert_eq!(badge, 0, "stubs fail closed");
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
        text.contains("unimplemented: SteamUser021::GetGameBadgeLevel"),
        "{text}"
    );
    assert!(text.contains("missing interface: SteamNope001"), "{text}");
    assert!(
        text.contains("unknown interface SteamUser999, serving SteamUser023"),
        "{text}"
    );
    assert!(
        text.contains("missing interface: SteamNothing001"),
        "{text}"
    );
    assert!(
        text.contains("game reports missing interface: SteamNothing001"),
        "{text}"
    );
    assert!(text.contains("connected to daemon for app 480"), "{text}");
    assert!(text.contains("timing: welcome "), "{text}");
    assert!(text.contains("(game waited), answered "), "{text}");
    assert!(
        !text.contains("game created SteamNetworkingSockets"),
        "{text}"
    );
    #[cfg(all(feature = "networking", target_os = "linux"))]
    assert!(text.contains("networking certificate installed"), "{text}");
    let _ = std::fs::remove_file(&log);
    let _ = std::fs::remove_file(&socket);
}

/// i386 sret checks through the vtable.
#[cfg(target_arch = "x86")]
mod i386 {
    use super::*;
    use std::ffi::c_void;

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
        assert_eq!(id, SID.to_le_bytes(), "welcome SteamID");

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
