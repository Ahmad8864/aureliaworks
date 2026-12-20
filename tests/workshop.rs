//! Workshop through the .so.
#![cfg(target_os = "linux")]

mod common;

use std::ffi::{CStr, CString, c_char, c_void};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use aureliaworks_abi::SteamApiCallCompleted;
use common::*;
use steamclient::ipc::{self, Fields, cmd, frame, push, status, ugc_flag, ugc_kind};

const SID: u64 = 76_561_197_960_287_930;
const DIE: u64 = 666;

static SUBSCRIBED: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// Item-state requests per item.
static STATE_ASKS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// Publish request and progress push.
const UGC_PUBLISH: u8 = 203;
/// Update bodies the game sent.
static UPDATES: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
/// User-list queries: account, list.
static USER_LISTS: Mutex<Vec<(u32, u32, Vec<String>)>> = Mutex::new(Vec::new());

fn item(out: &mut Vec<u8>, id: u64, title: &str) {
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&1i32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&480u32.to_le_bytes());
    out.extend_from_slice(&480u32.to_le_bytes());
    ipc::put_blob(out, title.as_bytes());
    ipc::put_blob(out, b"about");
    out.extend_from_slice(&SID.to_le_bytes());
    out.extend_from_slice(&[0; 12 + 2]);
    ipc::put_blob(out, b"Maps");
    out.extend_from_slice(&999u64.to_le_bytes());
    out.extend_from_slice(&[0; 8]);
    ipc::put_blob(out, b"");
    out.extend_from_slice(&64u64.to_le_bytes());
    out.extend_from_slice(&[0; 8]);
    ipc::put_blob(out, b"");
    out.extend_from_slice(&[0; 16]);
    ipc::put_blob(out, b"{\"v\":2}");
    out.extend_from_slice(&1u32.to_le_bytes());
    ipc::put_blob(out, b"mode");
    ipc::put_blob(out, b"ctf");
    out.extend_from_slice(&1u32.to_le_bytes());
    ipc::put_blob(out, b"dQw4w9WgXcQ");
    ipc::put_blob(out, b"clip.mp4");
    out.extend_from_slice(&1u32.to_le_bytes());
}

/// Skips to the query trailer.
fn query_trailer(b: &mut Fields) -> (Vec<String>, u32, u32) {
    let text = |x: &[u8]| String::from_utf8_lossy(x).into_owned();
    let _ = (b.u32(), b.u32(), b.blob(), b.blob());
    for _ in 0..b.u32().unwrap() {
        b.blob();
    }
    for _ in 0..b.u32().unwrap() {
        b.u64();
    }
    let excluded = (0..b.u32().unwrap())
        .map(|_| text(b.blob().unwrap()))
        .collect();
    (excluded, b.u32().unwrap(), b.u32().unwrap())
}

fn page(ids: &[u64]) -> Vec<u8> {
    let mut out = 10u32.to_le_bytes().to_vec();
    ipc::put_blob(&mut out, b"next");
    out.extend_from_slice(&(ids.len() as u32).to_le_bytes());
    for id in ids {
        item(&mut out, *id, &format!("Item {id}"));
    }
    out
}

fn respond(stream: &mut UnixStream, id: u32, code: u8, body: &[u8]) {
    let mut out = id.to_le_bytes().to_vec();
    out.push(code);
    out.extend_from_slice(body);
    ipc::write_frame(stream, frame::RESPONSE, &out).unwrap();
}

fn serve(mut stream: UnixStream) {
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
        let _ = (f.u32(), f.u32(), f.u32());
        let command = f.u8().unwrap();
        let body = f.rest().to_vec();
        let mut b = Fields::new(&body);
        match command {
            cmd::UGC_QUERY => match b.u8().unwrap() {
                ugc_kind::ALL_PAGE | ugc_kind::ALL_CURSOR => {
                    respond(&mut stream, id, status::OK, &page(&[42, 43]))
                }
                ugc_kind::DETAILS => respond(&mut stream, id, status::OK, &page(&[42])),
                ugc_kind::USER => {
                    let (excluded, account, list) = query_trailer(&mut b);
                    USER_LISTS.lock().unwrap().push((account, list, excluded));
                    respond(&mut stream, id, status::OK, &page(&[77]));
                }
                _ => {
                    let subs = SUBSCRIBED.lock().unwrap().clone();
                    respond(&mut stream, id, status::OK, &page(&subs));
                }
            },
            cmd::UGC_SUBSCRIBE | cmd::UGC_UNSUBSCRIBE => {
                let item = b.u64().unwrap();
                let mut subs = SUBSCRIBED.lock().unwrap();
                subs.retain(|s| *s != item);
                if command == cmd::UGC_SUBSCRIBE {
                    subs.push(item);
                }
                respond(&mut stream, id, status::OK, &[]);
            }
            cmd::UGC_SUBSCRIBED => {
                let subs = SUBSCRIBED.lock().unwrap().clone();
                let mut out = (subs.len() as u32).to_le_bytes().to_vec();
                for s in subs {
                    out.extend_from_slice(&s.to_le_bytes());
                }
                respond(&mut stream, id, status::OK, &out);
            }
            cmd::UGC_ITEM_STATE => {
                let item = b.u64().unwrap();
                if item == DIE {
                    return;
                }
                STATE_ASKS.lock().unwrap().push(item);
                let installed = item == 42;
                let mut out = vec![if installed { ugc_flag::INSTALLED } else { 0 }];
                out.extend_from_slice(&64u64.to_le_bytes());
                out.extend_from_slice(&20u32.to_le_bytes());
                ipc::put_blob(&mut out, if installed { b"/w/42" } else { b"" });
                out.extend_from_slice(&[0; 16]);
                respond(&mut stream, id, status::OK, &out);
            }
            cmd::UGC_DOWNLOAD => {
                let item = b.u64().unwrap();
                respond(&mut stream, id, status::OK, &[]);
                let mut p = vec![push::UGC_DOWNLOADED];
                p.extend_from_slice(&480u32.to_le_bytes());
                p.extend_from_slice(&item.to_le_bytes());
                p.extend_from_slice(&(if item == 13 { 2i32 } else { 1 }).to_le_bytes());
                ipc::write_frame(&mut stream, frame::PUSH, &p).unwrap();
            }
            cmd::UGC_CREATE => {
                let file_type = b.u32().unwrap();
                let mut out = (900 + u64::from(file_type)).to_le_bytes().to_vec();
                out.push(1);
                respond(&mut stream, id, status::OK, &out);
            }
            UGC_PUBLISH => {
                UPDATES.lock().unwrap().push(body.clone());
                let mut p = vec![UGC_PUBLISH];
                p.extend_from_slice(&b.u64().unwrap().to_le_bytes());
                p.extend_from_slice(&3u32.to_le_bytes());
                p.extend_from_slice(&4u64.to_le_bytes());
                p.extend_from_slice(&8u64.to_le_bytes());
                ipc::write_frame(&mut stream, frame::PUSH, &p).unwrap();
                // Time to see the progress.
                std::thread::sleep(std::time::Duration::from_millis(300));
                let mut out = 1i32.to_le_bytes().to_vec();
                out.push(1);
                out.extend_from_slice(&55u64.to_le_bytes());
                respond(&mut stream, id, status::OK, &out);
            }
            _ => respond(&mut stream, id, status::UNSUPPORTED, &[]),
        }
    }
}

fn scripted_daemon(path: &Path) {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || serve(stream));
        }
    });
}

type Page = unsafe extern "C" fn(*mut c_void, u32, u32, u32, u32, u32) -> u64;
type User = unsafe extern "C" fn(*mut c_void, u32, u32, u32, u32, u32, u32, u32) -> u64;
type Details = unsafe extern "C" fn(*mut c_void, *const u64, u32) -> u64;
type Send = unsafe extern "C" fn(*mut c_void, u64) -> u64;
type Result = unsafe extern "C" fn(*mut c_void, u64, u32, *mut c_void) -> bool;
type Handle = unsafe extern "C" fn(*mut c_void, u64) -> bool;
type Text = unsafe extern "C" fn(*mut c_void, u64, *const c_char) -> bool;
type ById = unsafe extern "C" fn(*mut c_void, u64) -> u64;
type Count = unsafe extern "C" fn(*mut c_void) -> u32;
type Items = unsafe extern "C" fn(*mut c_void, *mut u64, u32) -> u32;
type State = unsafe extern "C" fn(*mut c_void, u64) -> u32;
type Install = unsafe extern "C" fn(*mut c_void, u64, *mut u64, *mut c_char, u32, *mut u32) -> bool;
type Download = unsafe extern "C" fn(*mut c_void, u64, bool) -> bool;

struct Ugc<'a> {
    obj: Object,
    pipe: i32,
    lib: &'a Lib,
}

impl Ugc<'_> {
    fn f<T: Copy>(&self, name: &str) -> T {
        self.obj.slot(name)
    }

    /// Next callback `id`; returns payload.
    fn wait(&self, id: i32) -> Vec<u8> {
        let get: BGetCallback = self.lib.sym("Steam_BGetCallback");
        let free: FreeLastCallback = self.lib.sym("Steam_FreeLastCallback");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(msg) = next(get, self.pipe) {
                let data =
                    unsafe { std::slice::from_raw_parts(msg.param, msg.param_size as usize) }
                        .to_vec();
                unsafe { free(self.pipe) };
                if { msg.callback } == id {
                    return data;
                }
            }
            assert!(Instant::now() < deadline, "no callback {id}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits for `call`; returns result bytes.
    fn result(&self, call: u64, id: i32, size: usize) -> (Vec<u8>, bool) {
        assert_ne!(call, 0);
        loop {
            let done = self.wait(SteamApiCallCompleted::ID);
            if done[..8] == call.to_ne_bytes() {
                break;
            }
        }
        let get: GetApiCallResult = self.lib.sym("Steam_GetAPICallResult");
        let mut out = vec![0u8; size];
        let mut failed = true;
        let ok = unsafe {
            get(
                self.pipe,
                call,
                out.as_mut_ptr().cast(),
                size as i32,
                id,
                &mut failed,
            )
        };
        assert!(ok, "call result {id}");
        (out, failed)
    }

    fn run(&self, handle: u64, size: usize) -> Vec<u8> {
        let call = unsafe { self.f::<Send>("SendQueryUGCRequest")(self.obj.this, handle) };
        self.result(call, 3401, size).0
    }

    fn title(&self, handle: u64, index: u32, size: usize) -> Option<String> {
        let mut buf = vec![0u8; size];
        let f = self.f::<Result>("GetQueryUGCResult");
        unsafe { f(self.obj.this, handle, index, buf.as_mut_ptr().cast()) }.then(|| {
            let t = unsafe { CStr::from_ptr(buf[24..].as_ptr().cast()) };
            t.to_string_lossy().into_owned()
        })
    }
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn open<'a>(lib: &'a Lib, client: &Object, pipe: i32, user: i32, version: &'static str) -> Ugc<'a> {
    let v = CString::new(version).unwrap();
    let get = client.slot::<GetIface>("GetISteamUGC");
    let this = unsafe { get(client.this, user, pipe, v.as_ptr()) };
    assert!(!this.is_null(), "{version}");
    Ugc {
        obj: Object { this, version },
        pipe,
        lib,
    }
}

#[test]
fn workshop_queries_subscriptions_downloads() {
    let socket = std::env::temp_dir().join(format!("aurelia-sw-ugc-{}.sock", std::process::id()));
    scripted_daemon(&socket);
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var(ipc::SOCKET_ENV, &socket);
        std::env::set_var("SteamAppId", "480");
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
    let user = unsafe { client.slot::<ConnectUser>("ConnectToGlobalUser")(this, pipe) };
    assert!(user > 0);
    let u = open(&lib, &client, pipe, user, "STEAMUGC_INTERFACE_VERSION021");

    // Queries, newest layout.
    let page =
        unsafe { u.f::<Page>("CreateQueryAllUGCRequestPage")(u.obj.this, 0, 0, 480, 480, 1) };
    assert_ne!(page, u64::MAX);
    let search = CString::new("castle").unwrap();
    assert!(unsafe { u.f::<Text>("SetSearchText")(u.obj.this, page, search.as_ptr()) });
    assert!(unsafe { u.f::<Handle>("SetReturnLongDescription")(u.obj.this, page) });
    let done = u.run(page, 280);
    assert_eq!(
        (u32_at(&done, 8), u32_at(&done, 12), u32_at(&done, 16)),
        (1, 2, 10)
    );
    assert_eq!(
        CStr::from_bytes_until_nul(&done[21..]).unwrap().to_str(),
        Ok("next")
    );
    assert_eq!(u.title(page, 1, 9772).as_deref(), Some("Item 43"));
    assert_eq!(u.title(page, 2, 9772), None);
    assert!(!unsafe { u.f::<Text>("SetSearchText")(u.obj.this, page, search.as_ptr()) });
    assert!(unsafe { u.f::<Handle>("ReleaseQueryUGCRequest")(u.obj.this, page) });
    assert_eq!(u.title(page, 0, 9772), None);

    let ids = [42u64];
    let details =
        unsafe { u.f::<Details>("CreateQueryUGCDetailsRequest")(u.obj.this, ids.as_ptr(), 1) };
    u.run(details, 280);
    assert_eq!(u.title(details, 0, 9772).as_deref(), Some("Item 42"));
    extras(&u, details);

    // Another user's published items.
    let other =
        unsafe { u.f::<User>("CreateQueryUserUGCRequest")(u.obj.this, 5, 0, 0, 0, 480, 480, 1) };
    let nsfw = CString::new("NSFW").unwrap();
    assert!(unsafe { u.f::<Text>("AddExcludedTag")(u.obj.this, other, nsfw.as_ptr()) });
    u.run(other, 280);
    assert_eq!(u.title(other, 0, 9772).as_deref(), Some("Item 77"));
    assert_eq!(
        USER_LISTS.lock().unwrap().clone(),
        vec![(5, 0, vec!["NSFW".to_string()])]
    );
    let voted =
        unsafe { u.f::<User>("CreateQueryUserUGCRequest")(u.obj.this, 5, 1, 0, 0, 480, 480, 1) };
    assert_eq!(voted, u64::MAX, "other lists unsupported");

    publishing(&u);

    missing_subscriptions(&u);

    // Subscriptions.
    let sub = unsafe { u.f::<ById>("SubscribeItem")(u.obj.this, 42) };
    let (bytes, failed) = u.result(sub, 1313, 12);
    assert_eq!(
        (u32_at(&bytes, 0), &bytes[4..], failed),
        (1, &42u64.to_le_bytes()[..], false)
    );
    assert_eq!(
        unsafe { u.f::<Count>("GetNumSubscribedItems")(u.obj.this) },
        1
    );
    let mut out = [0u64; 4];
    assert_eq!(
        unsafe { u.f::<Items>("GetSubscribedItems")(u.obj.this, out.as_mut_ptr(), 4) },
        1
    );
    assert_eq!(out[0], 42);
    let mine = SID as u32;
    let subs =
        unsafe { u.f::<User>("CreateQueryUserUGCRequest")(u.obj.this, mine, 6, 0, 0, 480, 480, 1) };
    u.run(subs, 280);
    assert_eq!(u.title(subs, 0, 9772).as_deref(), Some("Item 42"));

    // Item state and downloads.
    assert_eq!(
        unsafe { u.f::<State>("GetItemState")(u.obj.this, 42) },
        1 | 4
    );
    let asked = asks(42);
    assert_eq!(unsafe { u.f::<State>("GetItemState")(u.obj.this, 43) }, 0);
    let (mut size, mut ts) = (0u64, 0u32);
    let mut folder = [0 as c_char; 32];
    let install = u.f::<Install>("GetItemInstallInfo");
    assert!(unsafe { install(u.obj.this, 42, &mut size, folder.as_mut_ptr(), 32, &mut ts) });
    assert_eq!((size, ts), (64, 20));
    assert_eq!(
        unsafe { CStr::from_ptr(folder.as_ptr()) }.to_str(),
        Ok("/w/42")
    );
    assert!(!unsafe { install(u.obj.this, 43, &mut size, folder.as_mut_ptr(), 32, &mut ts) });
    assert_eq!(asks(42), asked, "state cached between calls");
    let download = u.f::<Download>("DownloadItem");
    assert!(unsafe { download(u.obj.this, 42, true) });
    let result = u.wait(3406);
    assert_eq!((u32_at(&result, 0), u32_at(&result, 12)), (480, 1));
    assert_eq!(u.wait(3405).len(), 28, "newest ItemInstalled_t");
    assert!(unsafe { download(u.obj.this, 13, false) });
    assert_eq!(u32_at(&u.wait(3406), 12), 2);

    let unsub = unsafe { u.f::<ById>("UnsubscribeItem")(u.obj.this, 42) };
    assert_eq!(u32_at(&u.result(unsub, 1315, 12).0, 0), 1);
    assert_eq!(
        unsafe { u.f::<Count>("GetNumSubscribedItems")(u.obj.this) },
        0
    );

    // Older layouts.
    let old = open(&lib, &client, pipe, user, "STEAMUGC_INTERFACE_VERSION010");
    let q = unsafe { old.f::<Page>("CreateQueryAllUGCRequest")(old.obj.this, 0, 0, 480, 480, 1) };
    let done = old.run(q, 24);
    assert_eq!((done.len(), u32_at(&done, 12)), (24, 2));
    let mut guard = vec![0xAAu8; 9764 + 8];
    let f = old.f::<Result>("GetQueryUGCResult");
    assert!(unsafe { f(old.obj.this, q, 0, guard.as_mut_ptr().cast()) });
    assert_eq!(&guard[9764..], &[0xAA; 8], "no write past old struct");
    assert!(unsafe { old.f::<Download>("DownloadItem")(old.obj.this, 42, true) });
    old.wait(3406);
    assert_eq!(old.wait(3405).len(), 12, "old ItemInstalled_t");

    // Daemon dies.
    assert_eq!(unsafe { u.f::<State>("GetItemState")(u.obj.this, DIE) }, 0);
    assert_eq!(unsafe { u.f::<State>("GetItemState")(u.obj.this, 42) }, 0);
    assert_eq!(
        unsafe { u.f::<Count>("GetNumSubscribedItems")(u.obj.this) },
        0
    );
    let q = unsafe { u.f::<Page>("CreateQueryAllUGCRequestPage")(u.obj.this, 0, 0, 480, 480, 1) };
    assert_eq!(q, u64::MAX);
    assert!(!unsafe { download(u.obj.this, 42, true) });
    assert!(!unsafe { install(u.obj.this, 42, &mut size, folder.as_mut_ptr(), 32, &mut ts) });
    let sub = unsafe { u.f::<ById>("SubscribeItem")(u.obj.this, 42) };
    let (bytes, failed) = u.result(sub, 1313, 12);
    assert_eq!((u32_at(&bytes, 0), failed), (3, true));

    let _ = std::fs::remove_file(&socket);
}

fn asks(id: u64) -> usize {
    let asked = STATE_ASKS.lock().unwrap();
    asked.iter().filter(|i| **i == id).count()
}

/// Subscribed items download by themselves.
fn missing_subscriptions(u: &Ugc) {
    let count = || unsafe { u.f::<Count>("GetNumSubscribedItems")(u.obj.this) };
    let installed = |id: u64| {
        let result = u.wait(3406);
        assert_eq!(result[4..12], id.to_le_bytes());
        assert_eq!(u32_at(&result, 12), 1);
        assert_eq!(u.wait(3405).len(), 28);
    };
    // Subscribed earlier; one is installed.
    *SUBSCRIBED.lock().unwrap() = vec![44, 42, 45];
    assert_eq!(count(), 3);
    installed(44);
    installed(45);
    assert_eq!((count(), asks(44)), (3, 1), "looked up once");
    let unsubscribe = |id: u64| {
        let call = unsafe { u.f::<ById>("UnsubscribeItem")(u.obj.this, id) };
        u.result(call, 1315, 12);
    };
    [44, 42, 45].into_iter().for_each(unsubscribe);

    // Subscribed; Steam's list lags behind.
    let sub = unsafe { u.f::<ById>("SubscribeItem")(u.obj.this, 46) };
    assert_eq!(u32_at(&u.result(sub, 1313, 12).0, 0), 1);
    SUBSCRIBED.lock().unwrap().clear();
    installed(46);
    assert_eq!(count(), 1);
    unsubscribe(46);
    assert_eq!(count(), 0);
}

type Meta = unsafe extern "C" fn(*mut c_void, u64, u32, *mut c_char, u32) -> bool;
type Num = unsafe extern "C" fn(*mut c_void, u64, u32) -> u32;
type KvAt =
    unsafe extern "C" fn(*mut c_void, u64, u32, u32, *mut c_char, u32, *mut c_char, u32) -> bool;
type KvByKey = unsafe extern "C" fn(*mut c_void, u64, u32, *const c_char, *mut c_char, u32) -> bool;
type PreviewAt = unsafe extern "C" fn(
    *mut c_void,
    u64,
    u32,
    u32,
    *mut c_char,
    u32,
    *mut c_char,
    u32,
    *mut u32,
) -> bool;
type CreateItem = unsafe extern "C" fn(*mut c_void, u32, u32) -> u64;
type StartUpdate = unsafe extern "C" fn(*mut c_void, u32, u64) -> u64;
type SetText = unsafe extern "C" fn(*mut c_void, u64, *const c_char) -> bool;
type SetVis = unsafe extern "C" fn(*mut c_void, u64, u32) -> bool;
type SetTags = unsafe extern "C" fn(*mut c_void, u64, *const StringArray) -> bool;
type Submit = unsafe extern "C" fn(*mut c_void, u64, *const c_char) -> u64;
type Progress = unsafe extern "C" fn(*mut c_void, u64, *mut u64, *mut u64) -> u32;

#[repr(C, packed(4))]
struct StringArray {
    strings: *const *const c_char,
    count: i32,
}

fn c_text(buf: &[c_char]) -> String {
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

/// Metadata, key-value tags, previews.
fn extras(u: &Ugc, q: u64) {
    let mut a = [0 as c_char; 64];
    let mut b = [0 as c_char; 64];
    unsafe {
        assert!(u.f::<Meta>("GetQueryUGCMetadata")(
            u.obj.this,
            q,
            0,
            a.as_mut_ptr(),
            64
        ));
        assert_eq!(c_text(&a), "{\"v\":2}");
        assert!(!u.f::<Meta>("GetQueryUGCMetadata")(
            u.obj.this,
            q,
            5,
            a.as_mut_ptr(),
            64
        ));
        assert_eq!(
            u.f::<Num>("GetQueryUGCNumKeyValueTags")(u.obj.this, q, 0),
            1
        );
        let by_index = u.f::<KvAt>("GetQueryUGCKeyValueTag");
        // The key overload's table name.
        let by_key = u.f::<KvByKey>("GetQueryFirstUGCKeyValueTag");
        assert!(by_index(
            u.obj.this,
            q,
            0,
            0,
            a.as_mut_ptr(),
            64,
            b.as_mut_ptr(),
            64
        ));
        assert_eq!((c_text(&a), c_text(&b)), ("mode".into(), "ctf".into()));
        assert!(!by_index(
            u.obj.this,
            q,
            0,
            1,
            a.as_mut_ptr(),
            64,
            b.as_mut_ptr(),
            64
        ));
        assert!(by_key(
            u.obj.this,
            q,
            0,
            c"mode".as_ptr(),
            b.as_mut_ptr(),
            64
        ));
        assert_eq!(c_text(&b), "ctf");
        assert!(!by_key(
            u.obj.this,
            q,
            0,
            c"map".as_ptr(),
            b.as_mut_ptr(),
            64
        ));
        assert_eq!(
            u.f::<Num>("GetQueryUGCNumAdditionalPreviews")(u.obj.this, q, 0),
            1
        );
        let mut kind = 9u32;
        let preview = u.f::<PreviewAt>("GetQueryUGCAdditionalPreview");
        assert!(preview(
            u.obj.this,
            q,
            0,
            0,
            a.as_mut_ptr(),
            64,
            b.as_mut_ptr(),
            64,
            &mut kind
        ));
        assert_eq!(
            (c_text(&a), c_text(&b), kind),
            ("dQw4w9WgXcQ".into(), "clip.mp4".into(), 1)
        );
    }
}

/// Create, edit, submit, upload.
fn publishing(u: &Ugc) {
    unsafe {
        let call = u.f::<CreateItem>("CreateItem")(u.obj.this, 480, 0);
        let (bytes, failed) = u.result(call, 3403, 16);
        assert!(!failed);
        assert_eq!(u32_at(&bytes, 0), 1);
        assert_eq!(&bytes[4..12], &900u64.to_le_bytes());
        assert_eq!(bytes[12], 1, "agreement needed");

        let handle = u.f::<StartUpdate>("StartItemUpdate")(u.obj.this, 480, 900);
        assert_ne!(handle, u64::MAX);
        let mut done = 7u64;
        let mut total = 7u64;
        let progress = u.f::<Progress>("GetItemUpdateProgress");
        assert_eq!(progress(u.obj.this, handle, &mut done, &mut total), 1);
        assert!(u.f::<SetText>("SetItemTitle")(
            u.obj.this,
            handle,
            c"Castle".as_ptr()
        ));
        assert!(u.f::<SetVis>("SetItemVisibility")(u.obj.this, handle, 2));
        let tags = [c"Maps".as_ptr(), c"PvP".as_ptr()];
        let array = StringArray {
            strings: tags.as_ptr(),
            count: 2,
        };
        assert!(u.f::<SetTags>("SetItemTags")(u.obj.this, handle, &array));
        let call = u.f::<Submit>("SubmitItemUpdate")(u.obj.this, handle, c"note".as_ptr());
        let (bytes, failed) = u.result(call, 3404, 16);
        assert_eq!((u32_at(&bytes, 0), failed), (1, false));
        assert_eq!(bytes[4], 1, "agreement needed");
        assert_eq!(&bytes[8..16], &900u64.to_le_bytes());
        let sent = UPDATES.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        let mut f = Fields::new(&sent[0]);
        assert_eq!((f.u64(), f.u8(), f.u8()), (Some(900), Some(0), Some(1)));
        assert_eq!(f.blob(), Some(&b"Castle"[..]));
        assert_eq!(
            progress(u.obj.this, handle, &mut done, &mut total),
            0,
            "handle done"
        );

        // A real folder gets uploaded.
        let folder = std::env::temp_dir();
        let text = std::ffi::CString::new(folder.to_str().unwrap()).unwrap();
        let handle = u.f::<StartUpdate>("StartItemUpdate")(u.obj.this, 480, 900);
        assert!(u.f::<SetText>("SetItemContent")(
            u.obj.this,
            handle,
            text.as_ptr()
        ));
        let call = u.f::<Submit>("SubmitItemUpdate")(u.obj.this, handle, std::ptr::null());
        let mut seen = (0, 0, 0);
        for _ in 0..100 {
            let status = progress(u.obj.this, handle, &mut done, &mut total);
            seen = (status, done, total);
            if status == 3 || status == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(seen, (3, 4, 8), "uploading");
        let (bytes, _) = u.result(call, 3404, 16);
        assert_eq!(u32_at(&bytes, 0), 1);
        let sent = UPDATES.lock().unwrap().clone();
        let path = folder.to_str().unwrap().as_bytes();
        assert!(sent[1].windows(path.len()).any(|w| w == path));

        // Missing folders fail locally.
        let handle = u.f::<StartUpdate>("StartItemUpdate")(u.obj.this, 480, 900);
        assert!(!u.f::<SetText>("SetItemContent")(
            u.obj.this,
            handle,
            c"/nonexistent/mod".as_ptr()
        ));
        assert!(u.f::<SetText>("SetItemTitle")(
            u.obj.this,
            handle,
            c"X".as_ptr()
        ));
        let call = u.f::<Submit>("SubmitItemUpdate")(u.obj.this, handle, std::ptr::null());
        let (bytes, _) = u.result(call, 3404, 16);
        assert_eq!(u32_at(&bytes, 0), 9);
        assert_eq!(UPDATES.lock().unwrap().len(), 2, "nothing sent");
    }
}
