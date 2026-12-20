//! Proton `steamclient_init_registry` call replay.
//!
//! Same calls in Proton 11.0.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::{CStr, CString, c_char, c_int, c_void};

use common::*;

/// Valid SteamID for the welcome.
const SID: u64 = 76_561_197_960_287_930;
/// Runtime apps Proton probes.
const BATTLEYE: u32 = 1_161_040;
const EAC: u32 = 1_826_330;
const VOICE: u32 = 3_086_180;
const SOUNDFONTS: u32 = 3_368_180;
const EAC_DIR: &str = "/steam/common/EasyAntiCheat";

/// Build, folder, language.
fn app_info(build: u32, dir: &str, lang: &str) -> Vec<u8> {
    let mut out = build.to_le_bytes().to_vec();
    ipc::put_blob(&mut out, dir.as_bytes());
    ipc::put_blob(&mut out, lang.as_bytes());
    out
}

fn answer(app: u32, command: u8, _body: &[u8]) -> (u8, Vec<u8>) {
    let ok = |body| (ipc::status::OK, body);
    match (command, app) {
        (ipc::LANGUAGES, _) => {
            let mut body = Vec::new();
            ipc::put_blob(&mut body, b"german");
            ipc::put_blob(&mut body, b"english,german");
            ok(body)
        }
        (ipc::APP_INFO, 480) => ok(app_info(7, "/games/Spacewar", "german")),
        (ipc::APP_INFO, EAC) => ok(app_info(3, EAC_DIR, "english")),
        // Not installed: empty folder.
        (ipc::APP_INFO, _) => ok(app_info(0, "", "")),
        _ => (ipc::status::UNSUPPORTED, Vec::new()),
    }
}

type GetUtils = unsafe extern "C" fn(*mut c_void, i32, *const c_char) -> *mut c_void;
type GetApps = unsafe extern "C" fn(*mut c_void, i32, i32, *const c_char) -> *mut c_void;
type Text = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type AppId = unsafe extern "C" fn(*mut c_void) -> u32;
type Installed = unsafe extern "C" fn(*mut c_void, u32) -> bool;
type InstallDir = unsafe extern "C" fn(*mut c_void, u32, *mut c_char, u32) -> u32;

fn text(ptr: *const c_char) -> String {
    assert!(!ptr.is_null(), "NULL string reached Proton");
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

#[test]
fn proton_registry_setup_sequence() {
    let socket =
        std::env::temp_dir().join(format!("aurelia-sw-proton-{}.sock", std::process::id()));
    fake_daemon_answering(&socket, ipc::welcome::OK, SID, answer);
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var(ipc::SOCKET_ENV, &socket);
        std::env::set_var("SteamAppId", "480");
    }
    let lib = Lib::open();
    let create: CreateInterface = lib.sym("CreateInterface");

    // steamclient_init_registry, in order.
    let version = CString::new("SteamClient017").unwrap();
    let mut rc: c_int = -1;
    let this = unsafe { create(version.as_ptr(), &mut rc) };
    assert!(!this.is_null());
    let client = Object {
        this,
        version: "SteamClient017",
    };
    let pipe = unsafe { client.slot::<CreatePipe>("CreateSteamPipe")(this) };
    assert!(pipe > 0);
    let user = unsafe { client.slot::<ConnectUser>("ConnectToGlobalUser")(this, pipe) };
    assert!(user > 0);

    // setup_steam_registry
    let utils_v = CString::new("SteamUtils009").unwrap();
    let utils = unsafe { client.slot::<GetUtils>("GetISteamUtils")(this, pipe, utils_v.as_ptr()) };
    assert!(!utils.is_null());
    let utils = Object {
        this: utils,
        version: "SteamUtils009",
    };
    let ui = text(unsafe { utils.slot::<Text>("GetSteamUILanguage")(utils.this) });
    assert_eq!(ui, "german");
    assert_eq!(unsafe { utils.slot::<AppId>("GetAppID")(utils.this) }, 480);
    let apps_v = CString::new("STEAMAPPS_INTERFACE_VERSION008").unwrap();
    let apps =
        unsafe { client.slot::<GetApps>("GetISteamApps")(this, user, pipe, apps_v.as_ptr()) };
    assert!(!apps.is_null());
    let apps = Object {
        this: apps,
        version: "STEAMAPPS_INTERFACE_VERSION008",
    };
    let language = text(unsafe { apps.slot::<Text>("GetCurrentGameLanguage")(apps.this) });
    let languages = text(unsafe { apps.slot::<Text>("GetAvailableGameLanguages")(apps.this) });
    assert_eq!(
        (language.as_str(), languages.as_str()),
        ("german", "english,german")
    );

    // Runtime bridges: only EAC installed.
    let installed = apps.slot::<Installed>("BIsAppInstalled");
    let dir = apps.slot::<InstallDir>("GetAppInstallDir");
    for app in [BATTLEYE, EAC, VOICE, SOUNDFONTS] {
        let mut path = [0 as c_char; 2048];
        let is = unsafe { installed(apps.this, app) };
        let n = unsafe { dir(apps.this, app, path.as_mut_ptr(), 2048) };
        if app == EAC {
            assert!(is);
            assert_eq!(n as usize, EAC_DIR.len() + 1);
            assert_eq!(text(path.as_ptr()), EAC_DIR);
        } else {
            assert!(!is, "{app}");
            assert_eq!(n, 0, "{app}");
        }
    }

    assert!(unsafe { client.slot::<ReleasePipe>("BReleaseSteamPipe")(this, pipe) });
    let _ = std::fs::remove_file(&socket);
}
