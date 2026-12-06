//! Without a daemon, no users.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::CString;

use common::*;

fn client(lib: &Lib) -> Object {
    let create: CreateInterface = lib.sym("CreateInterface");
    let version = CString::new("SteamClient020").unwrap();
    let this = unsafe { create(version.as_ptr(), std::ptr::null_mut()) };
    assert!(!this.is_null());
    Object {
        this,
        version: "SteamClient020",
    }
}

#[test]
fn missing_or_logged_out_daemon_yields_no_user() {
    let dir = std::env::temp_dir();
    let missing = dir.join(format!("aurelia-sw-none-{}.sock", std::process::id()));
    let logged_out = dir.join(format!("aurelia-sw-out-{}.sock", std::process::id()));
    fake_daemon(&logged_out, ipc::welcome::NO_SESSION);
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var(ipc::SOCKET_ENV, &missing);
        std::env::set_var("SteamAppId", "480");
    }
    let lib = Lib::open();
    let client = client(&lib);
    let this = client.this;
    let pipe = unsafe { client.slot::<CreatePipe>("CreateSteamPipe")(this) };
    assert!(pipe > 0);
    let connect = client.slot::<ConnectUser>("ConnectToGlobalUser");
    assert_eq!(unsafe { connect(this, pipe) }, 0, "missing daemon");

    unsafe { std::env::set_var(ipc::SOCKET_ENV, &logged_out) };
    assert_eq!(unsafe { connect(this, pipe) }, 0, "logged-out daemon");

    // Interfaces stay unavailable without a user.
    let user_v = CString::new("SteamUser021").unwrap();
    let get = client.slot::<GetIface>("GetISteamUser");
    assert!(unsafe { get(this, 1, pipe, user_v.as_ptr()) }.is_null());
    let _ = std::fs::remove_file(&logged_out);
}
