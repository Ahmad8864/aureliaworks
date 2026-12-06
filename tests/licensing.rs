//! Owned, not owned, daemon down.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::{Duration, Instant};

use aureliaworks_abi::SteamApiCallCompleted;
use common::*;
use steamclient::ipc::{self, Fields, cmd, dlc_flag, frame, status};

const SID: u64 = 76_561_197_960_287_930;
/// Family member lending the game.
const LENDER: u64 = 76_561_197_960_287_999;
const APP: u32 = 480;
const DIE: u32 = 666;
const TIME: u32 = 1_800_000_000;
const BOUGHT: u32 = 1_500_000_000;
/// Join text Aurelia would export.
const JOIN_LINE: &str = "+connect 10.0.0.2:27015";

/// What one fake daemon answers.
#[derive(Clone)]
struct Script {
    owned: Vec<u32>,
    encrypted_result: u32,
    /// Family Sharing lender, if any.
    lender: Option<u64>,
}

/// Ticket shaped like Steam's.
fn ticket(app: u32) -> Vec<u8> {
    let mut t = vec![0u8; 48];
    t[..4].copy_from_slice(&48u32.to_le_bytes());
    t[8..16].copy_from_slice(&SID.to_le_bytes());
    t[16..20].copy_from_slice(&app.to_le_bytes());
    t.extend_from_slice(&[0x5A; 128]);
    t
}

fn dlc_list() -> Vec<u8> {
    let mut out = 3u32.to_le_bytes().to_vec();
    let rows: [(u32, u8, &[u8]); 3] = [
        (
            1001,
            dlc_flag::AVAILABLE | dlc_flag::CONTENT_READY,
            b"Soundtrack",
        ),
        (1002, dlc_flag::CONTENT_READY, b""),
        (1003, dlc_flag::AVAILABLE, b"Big Expansion"),
    ];
    for (id, flags, name) in rows {
        out.extend_from_slice(&id.to_le_bytes());
        out.push(flags);
        ipc::put_blob(&mut out, name);
    }
    out
}

fn betas() -> Vec<u8> {
    let mut out = 3u32.to_le_bytes().to_vec();
    let rows: [(&[u8], u32, u32, &[u8]); 3] = [
        (b"public", 3, 70, b""),
        (b"experimental", 26, 77, b"Next"),
        (b"qa", 4, 78, b""),
    ];
    for (name, flags, build, desc) in rows {
        ipc::put_blob(&mut out, name);
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&build.to_le_bytes());
        out.extend_from_slice(&TIME.to_le_bytes());
        ipc::put_blob(&mut out, desc);
    }
    out
}

fn answer(script: &Script, app: u32, command: u8, body: &[u8]) -> Option<(u8, Vec<u8>)> {
    let ok = |body: Vec<u8>| Some((status::OK, body));
    match command {
        cmd::STATUS => {
            let mut out = vec![1];
            out.extend_from_slice(&SID.to_le_bytes());
            ok(out)
        }
        cmd::OWNERSHIP_TICKET if app == DIE => None,
        cmd::OWNERSHIP_TICKET if script.owned.contains(&app) => {
            let mut out = ticket(app);
            if body.first() == Some(&ipc::ownership_flag::WITH_OWNER) {
                out.extend_from_slice(&script.lender.unwrap_or(SID).to_le_bytes());
            }
            ok(out)
        }
        cmd::OWNERSHIP_TICKET => Some((status::FAILED, b"not owned".to_vec())),
        cmd::DLC_LIST => ok(dlc_list()),
        cmd::APP_INFO => {
            let mut out = Vec::new();
            if app == APP {
                out.extend_from_slice(&77u32.to_le_bytes());
                ipc::put_blob(&mut out, b"/games/Spacewar");
                ipc::put_blob(&mut out, b"german");
                ipc::put_blob(&mut out, b"experimental");
                for v in [2u32, 481, 482] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            } else {
                out.extend_from_slice(&0u32.to_le_bytes());
                ipc::put_blob(&mut out, b"");
                ipc::put_blob(&mut out, b"english");
            }
            ok(out)
        }
        cmd::SESSION_INFO => {
            let mut out = TIME.to_le_bytes().to_vec();
            ipc::put_blob(&mut out, b"DE");
            ok(out)
        }
        cmd::ENCRYPTED_APP_TICKET => {
            let mut out = script.encrypted_result.to_le_bytes().to_vec();
            let issued = script.encrypted_result == 1;
            let ticket = [b"enc:".as_slice(), body].concat();
            ipc::put_blob(&mut out, if issued { &ticket } else { &[] });
            ok(out)
        }
        cmd::PURCHASE_TIME if app == APP => ok(BOUGHT.to_le_bytes().to_vec()),
        cmd::PURCHASE_TIME => ok(vec![0; 4]),
        cmd::BETAS => ok(betas()),
        cmd::SET_BETA if body[4..] == *b"public" => ok(Vec::new()),
        cmd::SET_BETA => Some((status::FAILED, b"no such branch".to_vec())),
        cmd::SET_DLC => ok(Vec::new()),
        _ => Some((status::UNSUPPORTED, Vec::new())),
    }
}

fn serve(mut stream: UnixStream, script: Script) {
    let Ok((frame::HELLO, _)) = ipc::read_frame(&mut stream) else {
        return;
    };
    let mut welcome = vec![ipc::welcome::OK];
    welcome.extend_from_slice(&SID.to_le_bytes());
    ipc::put_blob(&mut welcome, b"");
    ipc::write_frame(&mut stream, frame::WELCOME, &welcome).unwrap();
    while let Ok((frame::REQUEST, payload)) = ipc::read_frame(&mut stream) {
        let mut f = Fields::new(&payload);
        let (id, app) = (f.u32().unwrap(), f.u32().unwrap());
        let (_pipe, _user) = (f.u32(), f.u32());
        let command = f.u8().unwrap();
        // Hang up: the daemon died.
        let Some((code, body)) = answer(&script, app, command, f.rest()) else {
            return;
        };
        let mut out = id.to_le_bytes().to_vec();
        out.push(code);
        out.extend_from_slice(&body);
        ipc::write_frame(&mut stream, frame::RESPONSE, &out).unwrap();
    }
}

fn scripted_daemon(path: &Path, script: Script) {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let script = script.clone();
            std::thread::spawn(move || serve(stream, script));
        }
    });
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SteamIdRet([u8; 8]);

type BoolFn = unsafe extern "C" fn(*mut c_void) -> bool;
type BoolAppFn = unsafe extern "C" fn(*mut c_void, u32) -> bool;
type IntFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type U32Fn = unsafe extern "C" fn(*mut c_void) -> u32;
type StrFn = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type SteamIdFn = unsafe extern "C" fn(*mut c_void) -> SteamIdRet;
type DlcDataFn =
    unsafe extern "C" fn(*mut c_void, c_int, *mut u32, *mut bool, *mut c_char, c_int) -> bool;
type InstallDirFn = unsafe extern "C" fn(*mut c_void, u32, *mut c_char, u32) -> u32;
type TicketDataFn = unsafe extern "C" fn(
    *mut c_void,
    u32,
    *mut c_void,
    u32,
    *mut u32,
    *mut u32,
    *mut u32,
    *mut u32,
) -> u32;
type RequestEncFn = unsafe extern "C" fn(*mut c_void, *const c_void, c_int) -> u64;
type GetEncFn = unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, *mut u32) -> bool;

/// Interfaces of one connected user.
struct Session {
    pipe: i32,
    user: Object,
    apps: Object,
    utils: Object,
    ticket: Object,
    get_cb: BGetCallback,
    free_cb: FreeLastCallback,
    get_result: GetApiCallResult,
}

fn iface(client: &Object, getter: &str, user: i32, pipe: i32, version: &'static str) -> Object {
    let v = CString::new(version).unwrap();
    let this = unsafe { client.slot::<GetIface>(getter)(client.this, user, pipe, v.as_ptr()) };
    assert!(!this.is_null(), "{version}");
    Object { this, version }
}

impl Session {
    fn connect(lib: &Lib, client: &Object, pipe: i32) -> Self {
        let user = unsafe { client.slot::<ConnectUser>("ConnectToGlobalUser")(client.this, pipe) };
        assert!(user > 0, "daemon refused");
        let utils_v = CString::new("SteamUtils010").unwrap();
        let get_utils = client.slot::<GetUtils>("GetISteamUtils");
        let utils = unsafe { get_utils(client.this, pipe, utils_v.as_ptr()) };
        assert!(!utils.is_null());
        Self {
            pipe,
            user: iface(client, "GetISteamUser", user, pipe, "SteamUser023"),
            apps: iface(
                client,
                "GetISteamApps",
                user,
                pipe,
                "STEAMAPPS_INTERFACE_VERSION008",
            ),
            utils: Object {
                this: utils,
                version: "SteamUtils010",
            },
            ticket: iface(
                client,
                "GetISteamGenericInterface",
                user,
                pipe,
                "STEAMAPPTICKET_INTERFACE_VERSION001",
            ),
            get_cb: lib.sym("Steam_BGetCallback"),
            free_cb: lib.sym("Steam_FreeLastCallback"),
            get_result: lib.sym("Steam_GetAPICallResult"),
        }
    }

    fn subscribed(&self) -> bool {
        unsafe { self.apps.slot::<BoolFn>("BIsSubscribed")(self.apps.this) }
    }

    fn subscribed_app(&self, app: u32) -> bool {
        unsafe { self.apps.slot::<BoolAppFn>("BIsSubscribedApp")(self.apps.this, app) }
    }

    fn dlc_installed(&self, app: u32) -> bool {
        unsafe { self.apps.slot::<BoolAppFn>("BIsDlcInstalled")(self.apps.this, app) }
    }

    fn dlc_count(&self) -> c_int {
        unsafe { self.apps.slot::<IntFn>("GetDLCCount")(self.apps.this) }
    }

    fn dlc(&self, index: c_int) -> Option<(u32, bool, String)> {
        let mut app = 0;
        let mut available = false;
        let mut name = [0 as c_char; 8];
        let f = self.apps.slot::<DlcDataFn>("BGetDLCDataByIndex");
        let ok = unsafe {
            f(
                self.apps.this,
                index,
                &mut app,
                &mut available,
                name.as_mut_ptr(),
                8,
            )
        };
        let name = unsafe { CStr::from_ptr(name.as_ptr()) };
        ok.then(|| (app, available, name.to_string_lossy().into_owned()))
    }

    fn language(&self) -> String {
        let f = self.apps.slot::<StrFn>("GetCurrentGameLanguage");
        let s = unsafe { CStr::from_ptr(f(self.apps.this)) };
        s.to_string_lossy().into_owned()
    }

    fn install_dir(&self, app: u32) -> (u32, String) {
        let mut buf = [0 as c_char; 64];
        let f = self.apps.slot::<InstallDirFn>("GetAppInstallDir");
        let n = unsafe { f(self.apps.this, app, buf.as_mut_ptr(), 64) };
        let s = unsafe { CStr::from_ptr(buf.as_ptr()) };
        (n, s.to_string_lossy().into_owned())
    }

    fn build_id(&self) -> c_int {
        unsafe { self.apps.slot::<IntFn>("GetAppBuildId")(self.apps.this) }
    }

    fn beta(&self) -> (bool, String) {
        type BetaFn = unsafe extern "C" fn(*mut c_void, *mut c_char, c_int) -> bool;
        let mut buf = [0 as c_char; 32];
        let f = self.apps.slot::<BetaFn>("GetCurrentBetaName");
        let on = unsafe { f(self.apps.this, buf.as_mut_ptr(), 32) };
        let s = unsafe { CStr::from_ptr(buf.as_ptr()) };
        (on, s.to_string_lossy().into_owned())
    }

    fn ticket_data(&self, app: u32, cap: u32) -> (u32, [u32; 4], Vec<u8>) {
        let mut buf = vec![0u8; 512];
        let mut at = [0u32; 4];
        let [a, b, c, d] = &mut at;
        let f = self
            .ticket
            .slot::<TicketDataFn>("GetAppOwnershipTicketData");
        let n = unsafe {
            f(
                self.ticket.this,
                app,
                buf.as_mut_ptr().cast(),
                cap,
                a,
                b,
                c,
                d,
            )
        };
        buf.truncate(n as usize);
        (n, at, buf)
    }

    fn app_owner(&self) -> u64 {
        let f = self.apps.slot::<SteamIdFn>("GetAppOwner");
        u64::from_le_bytes(unsafe { f(self.apps.this) }.0)
    }

    fn steam_id(&self) -> u64 {
        let f = self.user.slot::<SteamIdFn>("GetSteamID");
        u64::from_le_bytes(unsafe { f(self.user.this) }.0)
    }

    fn logged_on(&self) -> bool {
        unsafe { self.user.slot::<BoolFn>("BLoggedOn")(self.user.this) }
    }

    /// Returns eresult and IO failure.
    fn encrypted(&self, data: &[u8]) -> (i32, bool) {
        let f = self.user.slot::<RequestEncFn>("RequestEncryptedAppTicket");
        let call = unsafe { f(self.user.this, data.as_ptr().cast(), data.len() as c_int) };
        assert_ne!(call, 0);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(msg) = next(self.get_cb, self.pipe) {
                unsafe { (self.free_cb)(self.pipe) };
                if { msg.callback } == SteamApiCallCompleted::ID {
                    break;
                }
            }
            assert!(Instant::now() < deadline, "no call result");
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut result = [0u8; 4];
        let mut failed = false;
        let ok = unsafe {
            (self.get_result)(
                self.pipe,
                call,
                result.as_mut_ptr().cast(),
                4,
                154,
                &mut failed,
            )
        };
        assert!(ok);
        (i32::from_le_bytes(result), failed)
    }

    fn encrypted_ticket(&self) -> Option<Vec<u8>> {
        let mut buf = [0u8; 64];
        let mut len = 0u32;
        let f = self.user.slot::<GetEncFn>("GetEncryptedAppTicket");
        let ok = unsafe { f(self.user.this, buf.as_mut_ptr().cast(), 64, &mut len) };
        ok.then(|| buf[..len as usize].to_vec())
    }

    fn app_id(&self) -> u32 {
        unsafe { self.utils.slot::<U32Fn>("GetAppID")(self.utils.this) }
    }

    fn server_time(&self) -> u32 {
        unsafe { self.utils.slot::<U32Fn>("GetServerRealTime")(self.utils.this) }
    }

    fn country(&self) -> String {
        let f = self.utils.slot::<StrFn>("GetIPCountry");
        let s = unsafe { CStr::from_ptr(f(self.utils.this)) };
        s.to_string_lossy().into_owned()
    }

    fn overlay(&self) -> bool {
        unsafe { self.utils.slot::<BoolFn>("IsOverlayEnabled")(self.utils.this) }
    }

    fn family_shared(&self) -> bool {
        let f = self.apps.slot::<BoolFn>("BIsSubscribedFromFamilySharing");
        unsafe { f(self.apps.this) }
    }

    fn purchased(&self, app: u32) -> u32 {
        type F = unsafe extern "C" fn(*mut c_void, u32) -> u32;
        let f = self.apps.slot::<F>("GetEarliestPurchaseUnixTime");
        unsafe { f(self.apps.this, app) }
    }

    fn depots(&self, app: u32) -> Vec<u32> {
        type F = unsafe extern "C" fn(*mut c_void, u32, *mut u32, u32) -> u32;
        let mut out = [0u32; 8];
        let f = self.apps.slot::<F>("GetInstalledDepots");
        let n = unsafe { f(self.apps.this, app, out.as_mut_ptr(), 8) };
        out[..n as usize].to_vec()
    }

    fn install_dlc(&self, app: u32) {
        type F = unsafe extern "C" fn(*mut c_void, u32);
        unsafe { self.apps.slot::<F>("InstallDLC")(self.apps.this, app) }
    }

    fn proof_keys(&self) {
        type F = unsafe extern "C" fn(*mut c_void);
        let f = self.apps.slot::<F>("RequestAllProofOfPurchaseKeys");
        unsafe { f(self.apps.this) }
    }

    fn num_betas(&self) -> (c_int, c_int, c_int) {
        type F = unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int) -> c_int;
        let (mut available, mut private) = (0, 0);
        let f = self.apps.slot::<F>("GetNumBetas");
        let n = unsafe { f(self.apps.this, &mut available, &mut private) };
        (n, available, private)
    }

    fn beta_info(&self, index: c_int) -> Option<(String, u32, u32, String)> {
        type F = unsafe extern "C" fn(
            *mut c_void,
            c_int,
            *mut u32,
            *mut u32,
            *mut c_char,
            c_int,
            *mut c_char,
            c_int,
        ) -> bool;
        let (mut flags, mut build) = (0, 0);
        let mut name = [0 as c_char; 32];
        let mut desc = [0 as c_char; 32];
        let f = self.apps.slot::<F>("GetBetaInfo");
        let ok = unsafe {
            f(
                self.apps.this,
                index,
                &mut flags,
                &mut build,
                name.as_mut_ptr(),
                32,
                desc.as_mut_ptr(),
                32,
            )
        };
        let text = |b: &[c_char]| {
            unsafe { CStr::from_ptr(b.as_ptr()) }
                .to_string_lossy()
                .into_owned()
        };
        ok.then(|| (text(&name), flags, build, text(&desc)))
    }

    fn set_beta(&self, name: &CStr) -> bool {
        type F = unsafe extern "C" fn(*mut c_void, *const c_char) -> bool;
        unsafe { self.apps.slot::<F>("SetActiveBeta")(self.apps.this, name.as_ptr()) }
    }

    fn launch_line(&self) -> (c_int, String) {
        type F = unsafe extern "C" fn(*mut c_void, *mut c_char, c_int) -> c_int;
        let mut buf = [0 as c_char; 64];
        let f = self.apps.slot::<F>("GetLaunchCommandLine");
        let n = unsafe { f(self.apps.this, buf.as_mut_ptr(), 64) };
        let s = unsafe { CStr::from_ptr(buf.as_ptr()) };
        (n, s.to_string_lossy().into_owned())
    }

    /// Queued callbacks, freed.
    fn callbacks(&self) -> Vec<(i32, Vec<u8>)> {
        let mut out = Vec::new();
        while let Some(msg) = next(self.get_cb, self.pipe) {
            let (param, size) = ({ msg.param }, { msg.param_size });
            let data = unsafe { std::slice::from_raw_parts(param, size as usize) }.to_vec();
            out.push(({ msg.callback }, data));
            unsafe { (self.free_cb)(self.pipe) };
        }
        out
    }

    /// Waits; returns result and failed.
    fn wait_call(&self, call: u64, id: i32, size: usize) -> (Vec<u8>, bool) {
        assert_ne!(call, 0);
        let deadline = Instant::now() + Duration::from_secs(10);
        'wait: loop {
            for (cb, data) in self.callbacks() {
                if cb == SteamApiCallCompleted::ID && data[..8] == call.to_le_bytes() {
                    break 'wait;
                }
            }
            assert!(Instant::now() < deadline, "no call result");
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut result = vec![0u8; size];
        let mut failed = false;
        let ok = unsafe {
            (self.get_result)(
                self.pipe,
                call,
                result.as_mut_ptr().cast(),
                size as c_int,
                id,
                &mut failed,
            )
        };
        assert!(ok);
        (result, failed)
    }

    fn file_details(&self, path: &Path) -> (Vec<u8>, bool) {
        type F = unsafe extern "C" fn(*mut c_void, *const c_char) -> u64;
        let name = CString::new(path.to_str().unwrap()).unwrap();
        let f = self.apps.slot::<F>("GetFileDetails");
        let call = unsafe { f(self.apps.this, name.as_ptr()) };
        self.wait_call(call, 1023, 36)
    }
}

#[test]
fn owned_not_owned_and_daemon_down() {
    let dir = std::env::temp_dir();
    let id = std::process::id();
    let owner = dir.join(format!("aurelia-sw-lic-owner-{id}.sock"));
    let stranger = dir.join(format!("aurelia-sw-lic-none-{id}.sock"));
    scripted_daemon(
        &owner,
        Script {
            owned: vec![APP, 1001, 1003],
            encrypted_result: 1,
            lender: Some(LENDER),
        },
    );
    scripted_daemon(
        &stranger,
        Script {
            owned: Vec::new(),
            encrypted_result: 15,
            lender: None,
        },
    );
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var(ipc::SOCKET_ENV, &owner);
        std::env::set_var("SteamAppId", "480");
        std::env::set_var("AURELIA_LAUNCH_COMMAND_LINE", JOIN_LINE);
    }
    let lib = Lib::open();
    let create: CreateInterface = lib.sym("CreateInterface");
    let v = CString::new("SteamClient020").unwrap();
    let this = unsafe { create(v.as_ptr(), std::ptr::null_mut()) };
    let client = Object {
        this,
        version: "SteamClient020",
    };
    let pipe = unsafe { client.slot::<CreatePipe>("CreateSteamPipe")(this) };

    // Owned.
    let s = Session::connect(&lib, &client, pipe);
    assert!(s.subscribed());
    assert!(s.subscribed_app(APP) && s.subscribed_app(1001));
    assert!(!s.subscribed_app(70) && !s.subscribed_app(0));
    assert!(s.dlc_installed(1001));
    assert!(!s.dlc_installed(1002), "not owned");
    assert!(!s.dlc_installed(1003), "content missing");
    assert!(!s.dlc_installed(4242), "not listed");
    assert_eq!(s.dlc_count(), 3);
    assert_eq!(s.dlc(0), Some((1001, true, "Soundtr".into())));
    assert_eq!(s.dlc(1), Some((1002, false, String::new())));
    assert_eq!(s.dlc(3), None);
    assert_eq!(s.dlc(-1), None);
    let (n, at, bytes) = s.ticket_data(APP, 512);
    assert_eq!((n, at), (176, [16, 8, 48, 128]));
    assert_eq!(bytes, ticket(APP));
    assert_eq!(s.ticket_data(APP, 100).0, 0, "buffer too small");
    assert_eq!(s.ticket_data(70, 512).0, 0, "not owned");
    assert_eq!(s.steam_id(), SID);
    assert_eq!(s.app_owner(), LENDER);
    assert!(s.logged_on());
    assert_eq!(s.encrypted(b"hi"), (1, false));
    assert_eq!(s.encrypted_ticket(), Some(b"enc:hi".to_vec()));
    assert_eq!(s.language(), "german");
    assert_eq!(s.install_dir(APP), (16, "/games/Spacewar".into()));
    assert_eq!(s.install_dir(70), (0, String::new()), "not installed");
    assert_eq!(s.build_id(), 77);
    assert_eq!(s.beta(), (true, "experimental".into()));
    assert_eq!(s.app_id(), APP);
    assert!(s.server_time() >= TIME);
    assert_eq!(s.country(), "DE");
    assert!(!s.overlay());

    // ISteamApps extras.
    assert!(s.family_shared(), "lent by LENDER");
    assert_eq!(s.purchased(APP), BOUGHT);
    assert_eq!(s.purchased(70), 0);
    assert_eq!(s.depots(APP), [481, 482]);
    assert!(s.depots(70).is_empty(), "not installed");
    s.callbacks();
    s.install_dlc(1001);
    s.install_dlc(1003);
    s.install_dlc(1002);
    assert_eq!(s.callbacks(), [(1005, 1001u32.to_le_bytes().to_vec())]);
    s.proof_keys();
    let keys: Vec<(i32, i32, u32)> = s
        .callbacks()
        .into_iter()
        .map(|(id, d)| {
            assert_eq!(d.len(), 252);
            let at = |i: usize| u32::from_le_bytes(d[i..i + 4].try_into().unwrap());
            (id, at(0) as i32, at(4))
        })
        .collect();
    let want: Vec<(i32, i32, u32)> = [APP, 1001, 1002, 1003, 0]
        .into_iter()
        .map(|app| (1021, 2, app))
        .collect();
    assert_eq!(keys, want, "fail at once, end with 0");
    assert_eq!(s.num_betas(), (3, 2, 1));
    assert_eq!(
        s.beta_info(0),
        Some(("public".into(), 3, 70, String::new()))
    );
    assert_eq!(
        s.beta_info(1),
        Some(("experimental".into(), 26, 77, "Next".into()))
    );
    assert_eq!(s.beta_info(3), None);
    assert!(s.set_beta(c"public"));
    assert!(!s.set_beta(c"qa"), "private");
    assert!(!s.set_beta(c"nightly"), "not listed");
    assert_eq!(s.launch_line(), (24, JOIN_LINE.into()));
    let file = std::env::temp_dir().join(format!("aw-lic-file-{id}"));
    std::fs::write(&file, b"abc").unwrap();
    let (details, failed) = s.file_details(&file);
    assert!(!failed);
    assert_eq!(details[..12], [1, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(details[12..14], [0xa9, 0x99]);
    let _ = std::fs::remove_file(&file);
    let (details, _) = s.file_details(&file);
    assert_eq!(details[..4], [9, 0, 0, 0], "file not found");

    // Daemon dies mid-session.
    assert!(!s.subscribed_app(DIE));
    assert!(!s.subscribed(), "cache dropped with connection");
    assert!(!s.subscribed_app(1001));
    assert!(!s.dlc_installed(1001));
    assert_eq!(s.dlc_count(), 0);
    assert_eq!(s.dlc(0), None);
    assert_eq!(s.ticket_data(APP, 512).0, 0);
    assert_eq!(s.steam_id(), 0);
    assert_eq!(s.app_owner(), 0, "daemon down");
    assert!(!s.logged_on());
    assert_eq!(s.encrypted(b"hi"), (3, true));
    assert_eq!(s.encrypted_ticket(), None);
    assert_eq!(s.language(), "");
    assert_eq!(s.install_dir(APP).0, 0);
    assert_eq!(s.build_id(), 0);
    assert_eq!(s.beta(), (false, String::new()));
    assert_eq!(s.app_id(), 0);
    assert_eq!(s.server_time(), 0);
    assert_eq!(s.country(), "");
    assert!(!s.overlay());
    assert!(!s.family_shared());
    assert_eq!(s.purchased(1001), 0);
    assert!(s.depots(APP).is_empty());
    assert_eq!(s.num_betas(), (0, 0, 0));
    assert!(!s.set_beta(c"public"));
    s.callbacks();
    s.install_dlc(1001);
    assert!(s.callbacks().is_empty(), "no daemon, no DLC");

    // Account owns nothing.
    unsafe { std::env::set_var(ipc::SOCKET_ENV, &stranger) };
    let s = Session::connect(&lib, &client, pipe);
    assert!(!s.subscribed());
    assert!(!s.subscribed_app(APP) && !s.subscribed_app(1001));
    assert!(!s.dlc_installed(1001));
    assert_eq!(s.dlc_count(), 3, "list is not ownership");
    assert_eq!(s.ticket_data(APP, 512).0, 0);
    assert_eq!(s.steam_id(), SID);
    assert_eq!(s.app_owner(), 0, "not owned");
    assert!(!s.family_shared());
    assert_eq!(s.encrypted(b"hi"), (15, false));
    assert_eq!(s.encrypted_ticket(), None);

    let _ = std::fs::remove_file(&owner);
    let _ = std::fs::remove_file(&stranger);
}
