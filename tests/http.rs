//! `ISteamHTTP` against a scripted daemon.
#![cfg(target_os = "linux")]

mod common;

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_void};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use common::*;

const SID: u64 = 76_561_197_960_287_930;
const VERSION: &str = "STEAMHTTP_INTERFACE_VERSION003";
const HTTP_SEND: u8 = 140;
const HTTP_READ: u8 = 141;
const HTTP_CANCEL: u8 = 142;
const COMPLETED: i32 = 2101;
const HEADERS: i32 = 2102;
const DATA: i32 = 2103;

/// Sent URL, headers and body.
type Sent = (String, Vec<(String, String)>, Vec<u8>);

static SENT: Mutex<Vec<Sent>> = Mutex::new(Vec::new());
static READS: Mutex<Option<HashMap<u32, (String, usize)>>> = Mutex::new(None);
static CANCELLED: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn blob(b: &[u8], at: &mut usize) -> Vec<u8> {
    let len = u32_at(b, *at) as usize;
    *at += 4;
    let out = b[*at..*at + len].to_vec();
    *at += len;
    out
}

fn head(status: u32, length: u64, headers: &[(&str, &str)]) -> Vec<u8> {
    let mut out = vec![0];
    out.extend_from_slice(&status.to_le_bytes());
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&(headers.len() as u32).to_le_bytes());
    for (n, v) in headers {
        ipc::put_blob(&mut out, n.as_bytes());
        ipc::put_blob(&mut out, v.as_bytes());
    }
    out
}

fn outcome(code: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![code];
    ipc::put_blob(&mut out, data);
    out
}

/// Body chunks per path.
fn chunks(path: &str) -> &'static [&'static [u8]] {
    match path {
        "/ok" => &[b"hello ", b"world"],
        "/stream" => &[b"abc", b"defg", b"h"],
        _ => &[],
    }
}

fn answer(_app: u32, command: u8, body: &[u8]) -> (u8, Vec<u8>) {
    let ok = |b| (ipc::status::OK, b);
    match command {
        HTTP_SEND => {
            let token = u32_at(body, 0);
            let mut at = 14;
            let url = String::from_utf8(blob(body, &mut at)).unwrap();
            let count = u32_at(body, at);
            at += 4;
            let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
            let headers = (0..count)
                .map(|_| (text(blob(body, &mut at)), text(blob(body, &mut at))))
                .collect();
            let payload = blob(body, &mut at);
            SENT.lock().unwrap().push((url.clone(), headers, payload));
            let path = url.split("example.com").nth(1).unwrap_or("").to_string();
            let path = path.split('?').next().unwrap().to_string();
            let reply = match path.as_str() {
                "/ok" => head(
                    200,
                    11,
                    &[
                        ("set-cookie", "sid=abc; Path=/"),
                        ("x-a", "1"),
                        ("x-a", "2"),
                    ],
                ),
                "/stream" => head(206, u64::MAX, &[]),
                "/slow" => return ok(outcome(3, b"slow")),
                _ => return ok(outcome(2, b"refused")),
            };
            READS
                .lock()
                .unwrap()
                .get_or_insert_default()
                .insert(token, (path, 0));
            ok(reply)
        }
        HTTP_READ => {
            let token = u32_at(body, 0);
            let mut reads = READS.lock().unwrap();
            let Some((path, n)) = reads.get_or_insert_default().get_mut(&token) else {
                return ok(outcome(2, b"unknown"));
            };
            let list = chunks(path);
            let reply = match list.get(*n) {
                Some(chunk) => outcome(0, chunk),
                None => outcome(1, b""),
            };
            *n += 1;
            ok(reply)
        }
        HTTP_CANCEL => {
            CANCELLED.lock().unwrap().push(u32_at(body, 0));
            ok(vec![1])
        }
        _ => (ipc::status::UNSUPPORTED, Vec::new()),
    }
}

type Create = unsafe extern "C" fn(*mut c_void, i32, *const c_char) -> u32;
type Send = unsafe extern "C" fn(*mut c_void, u32, *mut u64) -> bool;
type Handle = unsafe extern "C" fn(*mut c_void, u32) -> bool;
type SetCtx = unsafe extern "C" fn(*mut c_void, u32, u64) -> bool;
type SetPair = unsafe extern "C" fn(*mut c_void, u32, *const c_char, *const c_char) -> bool;
type HeaderSize = unsafe extern "C" fn(*mut c_void, u32, *const c_char, *mut u32) -> bool;
type HeaderValue = unsafe extern "C" fn(*mut c_void, u32, *const c_char, *mut u8, u32) -> bool;
type BodySize = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> bool;
type BodyData = unsafe extern "C" fn(*mut c_void, u32, *mut u8, u32) -> bool;
type StreamData = unsafe extern "C" fn(*mut c_void, u32, u32, *mut u8, u32) -> bool;
type CreateJar = unsafe extern "C" fn(*mut c_void, bool) -> u32;
type SetJar = unsafe extern "C" fn(*mut c_void, u32, u32) -> bool;
type TimedOut = unsafe extern "C" fn(*mut c_void, u32, *mut bool) -> bool;

struct Game {
    lib: Lib,
    pipe: i32,
    http: Object,
}

impl Game {
    fn callbacks_until(&self, id: i32, handle: u32) -> Vec<(i32, Vec<u8>)> {
        let get: BGetCallback = self.lib.sym("Steam_BGetCallback");
        let free: FreeLastCallback = self.lib.sym("Steam_FreeLastCallback");
        let start = Instant::now();
        let mut seen = Vec::new();
        loop {
            while let Some(msg) = next(get, self.pipe) {
                let data =
                    unsafe { std::slice::from_raw_parts(msg.param, msg.param_size as usize) }
                        .to_vec();
                let done = msg.callback == id && u32_at(&data, 0) == handle;
                seen.push((msg.callback, data));
                unsafe { free(self.pipe) };
                if done {
                    return seen;
                }
            }
            assert!(start.elapsed() < Duration::from_secs(10), "{seen:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn result(&self, call: u64, size: usize) -> (Vec<u8>, bool) {
        let fetch: GetApiCallResult = self.lib.sym("Steam_GetAPICallResult");
        let mut out = vec![0u8; size];
        let mut failed = true;
        let got = unsafe {
            fetch(
                self.pipe,
                call,
                out.as_mut_ptr().cast(),
                size as i32,
                COMPLETED,
                &mut failed,
            )
        };
        assert!(got, "call result ready");
        (out, failed)
    }

    fn create(&self, method: i32, url: &str) -> u32 {
        let url = CString::new(url).unwrap();
        let h = unsafe {
            self.http.slot::<Create>("CreateHTTPRequest")(self.http.this, method, url.as_ptr())
        };
        assert_ne!(h, 0);
        h
    }

    fn send(&self, method: &str, handle: u32) -> u64 {
        let mut call = 0u64;
        assert!(unsafe { self.http.slot::<Send>(method)(self.http.this, handle, &mut call) });
        assert_ne!(call, 0);
        call
    }

    fn header(&self, handle: u32, name: &str) -> Option<String> {
        let name = CString::new(name).unwrap();
        let mut size = 0u32;
        let found = unsafe {
            self.http.slot::<HeaderSize>("GetHTTPResponseHeaderSize")(
                self.http.this,
                handle,
                name.as_ptr(),
                &mut size,
            )
        };
        if !found {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        assert!(unsafe {
            self.http.slot::<HeaderValue>("GetHTTPResponseHeaderValue")(
                self.http.this,
                handle,
                name.as_ptr(),
                buf.as_mut_ptr(),
                size,
            )
        });
        assert_eq!(buf.pop(), Some(0));
        Some(String::from_utf8(buf).unwrap())
    }
}

fn connect() -> Game {
    let socket = std::env::temp_dir().join(format!("aurelia-sw-http-{}.sock", std::process::id()));
    fake_daemon_answering(&socket, ipc::welcome::OK, SID, answer);
    // SAFETY: single test, set before loading.
    unsafe {
        std::env::set_var(ipc::SOCKET_ENV, &socket);
        std::env::set_var("SteamAppId", "480");
    }
    let lib = Lib::open();
    let create: CreateInterface = lib.sym("CreateInterface");
    let version = CString::new("SteamClient020").unwrap();
    let this = unsafe { create(version.as_ptr(), std::ptr::null_mut()) };
    let client = Object {
        this,
        version: "SteamClient020",
    };
    let pipe = unsafe { client.slot::<CreatePipe>("CreateSteamPipe")(this) };
    let user = unsafe { client.slot::<ConnectUser>("ConnectToGlobalUser")(this, pipe) };
    assert!(user > 0);
    let v = CString::new(VERSION).unwrap();
    let http = unsafe { client.slot::<GetIface>("GetISteamHTTP")(this, user, pipe, v.as_ptr()) };
    assert!(!http.is_null());
    Game {
        lib,
        pipe,
        http: Object {
            this: http,
            version: VERSION,
        },
    }
}

#[test]
fn requests_round_trip_through_the_daemon() {
    let game = connect();
    let this = game.http.this;
    let jar = unsafe { game.http.slot::<CreateJar>("CreateCookieContainer")(this, true) };
    assert_ne!(jar, 0);

    // GET with params and context.
    let h = game.create(1, "https://example.com/ok");
    let set = game
        .http
        .slot::<SetPair>("SetHTTPRequestGetOrPostParameter");
    let (k, v) = (CString::new("q").unwrap(), CString::new("a b").unwrap());
    assert!(unsafe { set(this, h, k.as_ptr(), v.as_ptr()) });
    assert!(unsafe { game.http.slot::<SetCtx>("SetHTTPRequestContextValue")(this, h, 99) });
    assert!(unsafe { game.http.slot::<SetJar>("SetHTTPRequestCookieContainer")(this, h, jar) });
    let call = game.send("SendHTTPRequest", h);
    let seen = game.callbacks_until(COMPLETED, h);
    let ids: Vec<i32> = seen.iter().map(|(id, _)| *id).collect();
    assert!(!ids.contains(&HEADERS) && !ids.contains(&DATA), "{ids:?}");
    let (result, failed) = game.result(call, 24);
    assert!(!failed);
    assert_eq!(u32_at(&result, 0), h);
    assert_eq!(u64::from_le_bytes(result[4..12].try_into().unwrap()), 99);
    assert_eq!(result[12], 1, "successful");
    assert_eq!((u32_at(&result, 16), u32_at(&result, 20)), (200, 11));
    let mut size = 0u32;
    assert!(unsafe { game.http.slot::<BodySize>("GetHTTPResponseBodySize")(this, h, &mut size) });
    assert_eq!(size, 11);
    let mut body = vec![0u8; 11];
    let data = game.http.slot::<BodyData>("GetHTTPResponseBodyData");
    assert!(
        !unsafe { data(this, h, body.as_mut_ptr(), 4) },
        "short buffer"
    );
    assert!(unsafe { data(this, h, body.as_mut_ptr(), 11) });
    assert_eq!(body, b"hello world");
    assert_eq!(game.header(h, "X-A").as_deref(), Some("1, 2"));
    assert_eq!(game.header(h, "missing"), None);
    {
        let sent = SENT.lock().unwrap();
        let (url, headers, _) = sent.last().unwrap();
        assert_eq!(url, "https://example.com/ok?q=a%20b");
        assert!(headers.contains(&("User-Agent".into(), "Valve/Steam HTTP Client 1.0".into())));
    }
    assert!(unsafe { game.http.slot::<Handle>("ReleaseHTTPRequest")(this, h) });

    // Jar sends the stored cookie.
    let h = game.create(3, "https://example.com/stream");
    assert!(unsafe { game.http.slot::<SetJar>("SetHTTPRequestCookieContainer")(this, h, jar) });
    let call = game.send("SendHTTPRequestAndStreamResponse", h);
    let seen = game.callbacks_until(COMPLETED, h);
    {
        let sent = SENT.lock().unwrap();
        let (_, headers, _) = sent.last().unwrap();
        assert!(
            headers.contains(&("Cookie".into(), "sid=abc".into())),
            "{headers:?}"
        );
    }
    let mine: Vec<&(i32, Vec<u8>)> = seen
        .iter()
        .filter(|(id, d)| *id != 703 && u32_at(d, 0) == h)
        .collect();
    let ids: Vec<i32> = mine.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [HEADERS, DATA, DATA, DATA, COMPLETED]);
    let chunks: Vec<(u32, u32)> = mine
        .iter()
        .filter(|(id, _)| *id == DATA)
        .map(|(_, d)| (u32_at(d, 12), u32_at(d, 16)))
        .collect();
    assert_eq!(chunks, [(0, 3), (3, 4), (7, 1)]);
    let mut part = [0u8; 4];
    let stream = game
        .http
        .slot::<StreamData>("GetHTTPStreamingResponseBodyData");
    assert!(unsafe { stream(this, h, 3, part.as_mut_ptr(), 4) });
    assert_eq!(&part, b"defg");
    assert!(
        !unsafe { stream(this, h, 7, part.as_mut_ptr(), 4) },
        "past the end"
    );
    // Older SDKs fetch 20 bytes.
    let (result, _) = game.result(call, 20);
    assert_eq!(u32_at(&result, 16), 206);

    // Timeout and refusal.
    let h = game.create(1, "https://example.com/slow");
    let call = game.send("SendHTTPRequest", h);
    game.callbacks_until(COMPLETED, h);
    let (result, failed) = game.result(call, 24);
    assert!(!failed);
    assert_eq!(result[12], 0);
    let mut timed_out = false;
    let check = game.http.slot::<TimedOut>("GetHTTPRequestWasTimedOut");
    assert!(unsafe { check(this, h, &mut timed_out) });
    assert!(timed_out);
    let h = game.create(1, "https://example.com/refused");
    let call = game.send("SendHTTPRequest", h);
    game.callbacks_until(COMPLETED, h);
    assert_eq!(game.result(call, 24).0[12], 0);
    assert!(unsafe { check(this, h, &mut timed_out) });
    assert!(!timed_out);
}
