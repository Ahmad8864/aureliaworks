//! `ISteamHTTP` requests through the daemon.

use std::collections::HashMap;
use std::ffi::c_char;
use std::sync::{LazyLock, Mutex, MutexGuard};

use aureliaworks_abi::{API_CALL_INVALID, HSteamPipe, HSteamUser, Slot, SteamApiCall};

use crate::guard::guard;
use crate::iface::{Iface, c_str, pipe_user, version_of};
use crate::ipc::{self, Fields, cmd, http_flag, http_outcome, put_blob};
use crate::log;
use crate::state::state;

/// `HTTPRequestCompleted_t` callback ID.
pub const COMPLETED: i32 = 2101;
/// `HTTPRequestHeadersReceived_t` callback ID.
pub const HEADERS_RECEIVED: i32 = 2102;
/// `HTTPRequestDataReceived_t` callback ID.
pub const DATA_RECEIVED: i32 = 2103;
/// Completed size since SDK 1.32.
pub const COMPLETED_LEN: usize = 24;
/// Completed size before SDK 1.32.
pub const COMPLETED_OLD_LEN: usize = 20;
/// Bytes asked per `HTTP_READ`.
pub const CHUNK: u32 = 256 * 1024;
/// Largest response body kept.
pub const MAX_BODY: usize = 256 * 1024 * 1024;
/// Raw bodies must fit one frame.
pub const MAX_POST: usize = 15 * 1024 * 1024;
const MAX_REQUESTS: usize = 256;
/// Steam's agent, per Aurelia-Plus.
pub const USER_AGENT: &str = "Valve/Steam HTTP Client 1.0";

/// `EHTTPMethod` values.
pub mod method {
    pub const GET: u8 = 1;
    pub const POST: u8 = 3;
    pub const PUT: u8 = 4;
    pub const PATCH: u8 = 7;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Phase {
    #[default]
    Created,
    Sent,
    Done,
}

/// One game request.
#[derive(Default)]
struct Request {
    method: u8,
    url: String,
    context: u64,
    headers: Vec<(String, String)>,
    params: Vec<(String, String)>,
    raw_body: Option<(Option<String>, Vec<u8>)>,
    activity_ms: u32,
    total_ms: u32,
    verify: bool,
    agent_info: Option<String>,
    jar: u32,
    /// 001 objects get 20 bytes.
    old_completed: bool,
    phase: Phase,
    streaming: bool,
    headers_in: bool,
    status: u32,
    length: Option<u64>,
    response_headers: Vec<(String, String)>,
    body: Vec<u8>,
    succeeded: bool,
    timed_out: bool,
}

/// One stored cookie.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cookie {
    pub domain: String,
    pub path: String,
    pub name: String,
    pub value: String,
}

/// A cookie container.
#[derive(Default)]
pub struct Jar {
    pub allow_modify: bool,
    pub cookies: Vec<Cookie>,
}

#[derive(Default)]
struct Http {
    next: u32,
    requests: HashMap<u32, Request>,
    next_jar: u32,
    jars: HashMap<u32, Jar>,
}

static HTTP: LazyLock<Mutex<Http>> = LazyLock::new(Mutex::default);

/// Order: HTTP lock, then state.
fn lock() -> MutexGuard<'static, Http> {
    HTTP.lock().unwrap_or_else(|e| e.into_inner())
}

/// Request bodies only for these.
pub fn has_body(m: u8) -> bool {
    matches!(m, method::POST | method::PUT | method::PATCH)
}

/// Form encoding; unreserved kept.
pub fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn form(params: &[(String, String)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Lowercase host and URL path.
pub fn host_and_path(url: &str) -> Option<(String, String)> {
    let rest = url.split_once("://")?.1;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority.rsplit('@').next()?;
    let host = if let Some(v6) = host.strip_prefix('[') {
        v6.split(']').next()?
    } else {
        host.split(':').next()?
    };
    if host.is_empty() {
        return None;
    }
    let tail = &rest[end..];
    let path = if tail.starts_with('/') {
        tail.split(['?', '#']).next().unwrap_or("/")
    } else {
        "/"
    };
    Some((host.to_ascii_lowercase(), path.to_string()))
}

fn domain_matches(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|head| head.ends_with('.'))
}

fn path_matches(path: &str, prefix: &str) -> bool {
    path.starts_with(prefix)
        && (path.len() == prefix.len()
            || prefix.ends_with('/')
            || path.as_bytes()[prefix.len()] == b'/')
}

impl Jar {
    /// Stores one `Set-Cookie` style line.
    pub fn set(&mut self, host: &str, default_path: &str, line: &str) -> bool {
        let mut parts = line.split(';');
        let Some((name, value)) = parts.next().and_then(|p| p.split_once('=')) else {
            return false;
        };
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        let mut domain = host.to_ascii_lowercase();
        let mut path = default_path.to_string();
        let mut expired = false;
        for attr in parts {
            let (key, val) = attr.split_once('=').unwrap_or((attr, ""));
            let val = val.trim();
            match key.trim().to_ascii_lowercase().as_str() {
                "domain" if !val.is_empty() => {
                    let wanted = val.trim_start_matches('.').to_ascii_lowercase();
                    // Never widen past the host.
                    if !domain_matches(&domain, &wanted) {
                        return false;
                    }
                    domain = wanted;
                }
                "path" if val.starts_with('/') => path = val.to_string(),
                "max-age" => expired = val.parse::<i64>().is_ok_and(|s| s <= 0),
                _ => {}
            }
        }
        self.cookies
            .retain(|c| !(c.name == name && c.domain == domain && c.path == path));
        if !expired {
            self.cookies.push(Cookie {
                domain,
                path,
                name: name.to_string(),
                value: value.trim().to_string(),
            });
        }
        true
    }

    /// `Cookie` header value for a URL.
    pub fn header_for(&self, url: &str) -> Option<String> {
        let (host, path) = host_and_path(url)?;
        let pairs: Vec<String> = self
            .cookies
            .iter()
            .filter(|c| domain_matches(&host, &c.domain) && path_matches(&path, &c.path))
            .map(|c| format!("{}={}", c.name, c.value))
            .collect();
        (!pairs.is_empty()).then(|| pairs.join("; "))
    }
}

/// Directory part of a URL path.
fn default_path(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => path[..i].into(),
    }
}

fn set_header(headers: &mut Vec<(String, String)>, name: &str, value: String) {
    headers.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
    headers.push((name.to_string(), value));
}

fn has_header(headers: &[(String, String)], name: &str) -> bool {
    headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name))
}

/// `HTTP_SEND` body for a request.
fn send_body(token: u32, req: &Request, cookie: Option<String>) -> Vec<u8> {
    let mut url = req.url.clone();
    let mut headers = req.headers.clone();
    let body = match &req.raw_body {
        Some((kind, bytes)) => {
            if let Some(kind) = kind.as_ref().filter(|k| !k.is_empty()) {
                set_header(&mut headers, "Content-Type", kind.clone());
            }
            bytes.clone()
        }
        None if has_body(req.method) && !req.params.is_empty() => {
            if !has_header(&headers, "Content-Type") {
                let kind = "application/x-www-form-urlencoded".to_string();
                headers.push(("Content-Type".into(), kind));
            }
            form(&req.params).into_bytes()
        }
        None => Vec::new(),
    };
    let params_in_url = req.raw_body.is_some() || !has_body(req.method);
    if params_in_url && !req.params.is_empty() {
        let (head, fragment) = match url.split_once('#') {
            Some((h, f)) => (h.to_string(), Some(f.to_string())),
            None => (url.clone(), None),
        };
        let sep = if head.contains('?') { '&' } else { '?' };
        url = format!("{head}{sep}{}", form(&req.params));
        if let Some(f) = fragment {
            url.push('#');
            url.push_str(&f);
        }
    }
    let agent = match &req.agent_info {
        Some(info) if !info.is_empty() => format!("{USER_AGENT} {info}"),
        _ => USER_AGENT.to_string(),
    };
    set_header(&mut headers, "User-Agent", agent);
    if let Some(cookie) = cookie {
        let merged = match headers
            .iter()
            .position(|(n, _)| n.eq_ignore_ascii_case("Cookie"))
        {
            Some(i) => format!("{}; {cookie}", headers.remove(i).1),
            None => cookie,
        };
        headers.push(("Cookie".into(), merged));
    }
    let mut out = token.to_le_bytes().to_vec();
    out.push(req.method);
    out.push(if req.verify {
        http_flag::VERIFY_CERT
    } else {
        0
    });
    out.extend_from_slice(&req.activity_ms.to_le_bytes());
    out.extend_from_slice(&req.total_ms.to_le_bytes());
    put_blob(&mut out, url.as_bytes());
    let count = u32::try_from(headers.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&count.to_le_bytes());
    for (name, value) in &headers {
        put_blob(&mut out, name.as_bytes());
        put_blob(&mut out, value.as_bytes());
    }
    put_blob(&mut out, &body);
    out
}

/// `HTTPRequestCompleted_t` bytes.
pub fn completed(handle: u32, context: u64, ok: bool, status: u32, body: u32) -> [u8; 24] {
    let mut out = [0u8; COMPLETED_LEN];
    out[..4].copy_from_slice(&handle.to_le_bytes());
    out[4..12].copy_from_slice(&context.to_le_bytes());
    out[12] = u8::from(ok);
    out[16..20].copy_from_slice(&status.to_le_bytes());
    out[20..].copy_from_slice(&body.to_le_bytes());
    out
}

/// `HTTPRequestHeadersReceived_t` bytes.
pub fn headers_received(handle: u32, context: u64) -> [u8; 12] {
    let mut out = [0u8; 12];
    out[..4].copy_from_slice(&handle.to_le_bytes());
    out[4..].copy_from_slice(&context.to_le_bytes());
    out
}

/// `HTTPRequestDataReceived_t` bytes.
pub fn data_received(handle: u32, context: u64, offset: u32, len: u32) -> [u8; 20] {
    let mut out = [0u8; 20];
    out[..4].copy_from_slice(&handle.to_le_bytes());
    out[4..12].copy_from_slice(&context.to_le_bytes());
    out[12..16].copy_from_slice(&offset.to_le_bytes());
    out[16..].copy_from_slice(&len.to_le_bytes());
    out
}

/// Response head from the daemon.
#[derive(Debug, PartialEq, Eq)]
pub struct Head {
    pub status: u32,
    pub length: Option<u64>,
    pub headers: Vec<(String, String)>,
}

/// What a send or read brought.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    Head(Head),
    Data(Vec<u8>),
    End,
    Failed { timed_out: bool },
}

/// Parses an `HTTP_SEND` reply.
pub fn parse_head(bytes: &[u8]) -> Option<Answer> {
    let mut f = Fields::new(bytes);
    match f.u8()? {
        http_outcome::OK => {
            let status = f.u32()?;
            let length = Some(f.u64()?).filter(|&l| l != u64::MAX);
            let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
            let mut headers = Vec::new();
            for _ in 0..f.u32()? {
                headers.push((text(f.blob()?), text(f.blob()?)));
            }
            Some(Answer::Head(Head {
                status,
                length,
                headers,
            }))
        }
        code => failure(code),
    }
}

/// Parses an `HTTP_READ` reply.
pub fn parse_read(bytes: &[u8]) -> Option<Answer> {
    let mut f = Fields::new(bytes);
    match f.u8()? {
        http_outcome::OK => Some(Answer::Data(f.blob()?.to_vec())),
        http_outcome::END => Some(Answer::End),
        code => failure(code),
    }
}

fn failure(code: u8) -> Option<Answer> {
    match code {
        http_outcome::FAILED => Some(Answer::Failed { timed_out: false }),
        http_outcome::TIMED_OUT => Some(Answer::Failed { timed_out: true }),
        _ => None,
    }
}

/// A sent request's routing.
#[derive(Clone, Copy)]
struct Flight {
    handle: u32,
    call: SteamApiCall,
    pipe: HSteamPipe,
    user: HSteamUser,
}

fn note_error(e: &ipc::Error) {
    if *e == ipc::Error::Unsupported {
        log::once(
            "http:unsupported",
            "ISteamHTTP: daemon too old for HTTP; requests fail",
        );
    }
}

fn cancel(flight: Flight) {
    if let Some(daemon) = ipc::current() {
        let body = flight.handle.to_le_bytes();
        daemon.request_async(flight.pipe, flight.user, cmd::HTTP_CANCEL, &body, |_| {});
    }
}

/// Ends a released request's call.
fn finish_orphan(flight: Flight) {
    let data = completed(flight.handle, 0, false, 0, 0);
    state().finish_call(flight.call, COMPLETED, &data, true);
}

fn finish(flight: Flight, ok: bool, timed_out: bool) {
    let mut http = lock();
    let Some(req) = http.requests.get_mut(&flight.handle) else {
        drop(http);
        finish_orphan(flight);
        return;
    };
    req.phase = Phase::Done;
    req.succeeded = ok;
    req.timed_out = timed_out;
    let (status, size) = if ok {
        let size = u32::try_from(req.body.len()).unwrap_or(u32::MAX);
        (req.status, size)
    } else {
        (0, 0)
    };
    let full = completed(flight.handle, req.context, ok, status, size);
    let data = if req.old_completed {
        &full[..COMPLETED_OLD_LEN]
    } else {
        &full[..]
    };
    let mut st = state();
    st.finish_call_min(flight.call, COMPLETED, data, false, COMPLETED_OLD_LEN);
    st.post_callback(flight.pipe, COMPLETED, data);
}

fn read_next(flight: Flight) {
    let Some(daemon) = ipc::current() else {
        finish(flight, false, false);
        return;
    };
    let mut body = flight.handle.to_le_bytes().to_vec();
    body.extend_from_slice(&CHUNK.to_le_bytes());
    daemon.request_async(flight.pipe, flight.user, cmd::HTTP_READ, &body, move |r| {
        on_chunk(flight, r);
    });
}

fn on_head(flight: Flight, reply: ipc::Reply) {
    let answer = match reply {
        Ok(bytes) => parse_head(&bytes),
        Err(e) => {
            note_error(&e);
            None
        }
    };
    let head = match answer {
        Some(Answer::Head(head)) => head,
        Some(Answer::Failed { timed_out }) => return finish(flight, false, timed_out),
        _ => return finish(flight, false, false),
    };
    let mut http = lock();
    let Http { requests, jars, .. } = &mut *http;
    let Some(req) = requests.get_mut(&flight.handle) else {
        drop(http);
        cancel(flight);
        finish_orphan(flight);
        return;
    };
    if let Some(jar) = jars.get_mut(&req.jar).filter(|j| j.allow_modify)
        && let Some((host, path)) = host_and_path(&req.url)
    {
        let dir = default_path(&path);
        for (_, line) in head
            .headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie"))
        {
            jar.set(&host, &dir, line);
        }
    }
    req.status = head.status;
    req.length = head.length;
    req.response_headers = head.headers;
    req.headers_in = true;
    let streamed = req.streaming.then_some(req.context);
    drop(http);
    if let Some(context) = streamed {
        let data = headers_received(flight.handle, context);
        state().post_callback(flight.pipe, HEADERS_RECEIVED, &data);
    }
    read_next(flight);
}

fn on_chunk(flight: Flight, reply: ipc::Reply) {
    let answer = match reply {
        Ok(bytes) => parse_read(&bytes),
        Err(e) => {
            note_error(&e);
            None
        }
    };
    let data = match answer {
        Some(Answer::Data(data)) => data,
        Some(Answer::End) => return finish(flight, true, false),
        Some(Answer::Failed { timed_out }) => return finish(flight, false, timed_out),
        _ => return finish(flight, false, false),
    };
    let mut http = lock();
    let Some(req) = http.requests.get_mut(&flight.handle) else {
        drop(http);
        cancel(flight);
        finish_orphan(flight);
        return;
    };
    if req.body.len() + data.len() > MAX_BODY {
        drop(http);
        log::once("http:too-big", "ISteamHTTP: response body too large");
        cancel(flight);
        return finish(flight, false, false);
    }
    let offset = u32::try_from(req.body.len()).unwrap_or(u32::MAX);
    req.body.extend_from_slice(&data);
    let streamed = req.streaming.then_some(req.context);
    drop(http);
    if let Some(context) = streamed {
        let len = u32::try_from(data.len()).unwrap_or(u32::MAX);
        let cb = data_received(flight.handle, context, offset, len);
        state().post_callback(flight.pipe, DATA_RECEIVED, &cb);
    }
    read_next(flight);
}

/// Runs `f` on an unsent request.
fn with_new(handle: u32, f: impl FnOnce(&mut Request) -> bool) -> bool {
    let mut http = lock();
    match http.requests.get_mut(&handle) {
        Some(req) if req.phase == Phase::Created => f(req),
        _ => false,
    }
}

/// Runs `f` on any live request.
fn with_req<T>(handle: u32, fallback: T, f: impl FnOnce(&Request) -> T) -> T {
    let http = lock();
    http.requests.get(&handle).map_or(fallback, f)
}

/// # Safety
/// `ptr` null or a C string.
unsafe fn text(ptr: *const c_char) -> Option<String> {
    // SAFETY: forwarded caller contract.
    unsafe { c_str(ptr) }
}

extern "C" fn create_request(this: *mut Iface, method: i32, url: *const c_char) -> u32 {
    guard("CreateHTTPRequest", 0, || {
        let Ok(method) = u8::try_from(method) else {
            return 0;
        };
        if !(method::GET..=method::PATCH).contains(&method) {
            return 0;
        }
        // SAFETY: caller passes a C string.
        let Some(url) = (unsafe { text(url) }) else {
            return 0;
        };
        let lower = url.to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://"))
            || host_and_path(&url).is_none()
        {
            return 0;
        }
        let old_completed = version_of(this) == Some("STEAMHTTP_INTERFACE_VERSION001");
        let mut http = lock();
        if http.requests.len() >= MAX_REQUESTS {
            log::once("http:full", "ISteamHTTP: too many unreleased requests");
            return 0;
        }
        let mut handle = http.next;
        loop {
            handle = handle.wrapping_add(1);
            if handle != 0 && !http.requests.contains_key(&handle) {
                break;
            }
        }
        http.next = handle;
        http.requests.insert(
            handle,
            Request {
                method,
                url,
                verify: true,
                old_completed,
                ..Request::default()
            },
        );
        handle
    })
}

extern "C" fn set_context(_this: *mut Iface, handle: u32, context: u64) -> bool {
    guard("SetHTTPRequestContextValue", false, || {
        with_new(handle, |r| {
            r.context = context;
            true
        })
    })
}

extern "C" fn set_activity_timeout(_this: *mut Iface, handle: u32, seconds: u32) -> bool {
    guard("SetHTTPRequestNetworkActivityTimeout", false, || {
        with_new(handle, |r| {
            r.activity_ms = seconds.saturating_mul(1000);
            true
        })
    })
}

extern "C" fn set_absolute_timeout(_this: *mut Iface, handle: u32, ms: u32) -> bool {
    guard("SetHTTPRequestAbsoluteTimeoutMS", false, || {
        with_new(handle, |r| {
            r.total_ms = ms;
            true
        })
    })
}

/// Header names: RFC 9110 token.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

extern "C" fn set_header_value(
    _this: *mut Iface,
    handle: u32,
    name: *const c_char,
    value: *const c_char,
) -> bool {
    guard("SetHTTPRequestHeaderValue", false, || {
        // SAFETY: caller passes C strings.
        let (Some(name), Some(value)) = (unsafe { text(name) }, unsafe { text(value) }) else {
            return false;
        };
        // Agent goes through UserAgentInfo.
        if !valid_name(&name) || name.eq_ignore_ascii_case("User-Agent") {
            return false;
        }
        if value.contains(['\r', '\n']) {
            return false;
        }
        with_new(handle, |r| {
            set_header(&mut r.headers, &name, value);
            true
        })
    })
}

extern "C" fn set_parameter(
    _this: *mut Iface,
    handle: u32,
    name: *const c_char,
    value: *const c_char,
) -> bool {
    guard("SetHTTPRequestGetOrPostParameter", false, || {
        // SAFETY: caller passes C strings.
        let (Some(name), Some(value)) = (unsafe { text(name) }, unsafe { text(value) }) else {
            return false;
        };
        with_new(handle, |r| {
            if r.raw_body.is_some() {
                return false;
            }
            r.params.push((name, value));
            true
        })
    })
}

extern "C" fn set_raw_body(
    _this: *mut Iface,
    handle: u32,
    content_type: *const c_char,
    body: *const u8,
    len: u32,
) -> bool {
    guard("SetHTTPRequestRawPostBody", false, || {
        let Ok(len) = usize::try_from(len) else {
            return false;
        };
        if len > MAX_POST || (body.is_null() && len > 0) {
            return false;
        }
        // SAFETY: caller passes a C string.
        let kind = unsafe { text(content_type) };
        if kind.as_deref().is_some_and(|k| k.contains(['\r', '\n'])) {
            return false;
        }
        let bytes = if len == 0 {
            Vec::new()
        } else {
            // SAFETY: caller passes `len` bytes.
            unsafe { std::slice::from_raw_parts(body, len) }.to_vec()
        };
        with_new(handle, |r| {
            r.raw_body = Some((kind, bytes));
            true
        })
    })
}

extern "C" fn set_verify(_this: *mut Iface, handle: u32, verify: u8) -> bool {
    guard("SetHTTPRequestRequiresVerifiedCertificate", false, || {
        with_new(handle, |r| {
            r.verify = verify != 0;
            true
        })
    })
}

extern "C" fn set_agent_info(_this: *mut Iface, handle: u32, info: *const c_char) -> bool {
    guard("SetHTTPRequestUserAgentInfo", false, || {
        // SAFETY: caller passes a C string.
        let Some(info) = (unsafe { text(info) }) else {
            return false;
        };
        if info.contains(['\r', '\n']) {
            return false;
        }
        with_new(handle, |r| {
            r.agent_info = Some(info);
            true
        })
    })
}

extern "C" fn set_request_jar(_this: *mut Iface, handle: u32, jar: u32) -> bool {
    guard("SetHTTPRequestCookieContainer", false, || {
        let mut http = lock();
        if !http.jars.contains_key(&jar) {
            return false;
        }
        match http.requests.get_mut(&handle) {
            Some(req) if req.phase == Phase::Created => {
                req.jar = jar;
                true
            }
            _ => false,
        }
    })
}

fn send(this: *mut Iface, handle: u32, out: *mut SteamApiCall, streaming: bool) -> bool {
    let (pipe, user) = pipe_user(this);
    let mut http = lock();
    let Http { requests, jars, .. } = &mut *http;
    let Some(req) = requests
        .get_mut(&handle)
        .filter(|r| r.phase == Phase::Created)
    else {
        return false;
    };
    let call = state().start_call(pipe);
    if call == API_CALL_INVALID {
        return false;
    }
    req.phase = Phase::Sent;
    req.streaming = streaming;
    let cookie = jars.get(&req.jar).and_then(|j| j.header_for(&req.url));
    let body = send_body(handle, req, cookie);
    drop(http);
    if !out.is_null() {
        // SAFETY: caller passes a writable handle.
        unsafe { out.write_unaligned(call) };
    }
    let flight = Flight {
        handle,
        call,
        pipe,
        user,
    };
    match ipc::current() {
        Some(daemon) => {
            daemon.request_async(pipe, user, cmd::HTTP_SEND, &body, move |r| {
                on_head(flight, r);
            });
        }
        // No daemon: fail closed.
        None => finish(flight, false, false),
    }
    true
}

extern "C" fn send_request(this: *mut Iface, handle: u32, call: *mut SteamApiCall) -> bool {
    guard("SendHTTPRequest", false, || send(this, handle, call, false))
}

extern "C" fn send_streaming(this: *mut Iface, handle: u32, call: *mut SteamApiCall) -> bool {
    guard("SendHTTPRequestAndStreamResponse", false, || {
        send(this, handle, call, true)
    })
}

extern "C" fn is_valid(_this: *mut Iface, handle: u32) -> bool {
    guard("DeferHTTPRequest", false, || {
        with_req(handle, false, |_| true)
    })
}

/// Joined value of a response header.
fn header_value(req: &Request, name: &str) -> Option<String> {
    if !req.headers_in {
        return None;
    }
    let values: Vec<&str> = req
        .response_headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

extern "C" fn header_size(
    _this: *mut Iface,
    handle: u32,
    name: *const c_char,
    size: *mut u32,
) -> bool {
    guard("GetHTTPResponseHeaderSize", false, || {
        // SAFETY: caller passes a C string.
        let Some(name) = (unsafe { text(name) }) else {
            return false;
        };
        let Some(value) = with_req(handle, None, |r| header_value(r, &name)) else {
            return false;
        };
        if !size.is_null() {
            let n = u32::try_from(value.len() + 1).unwrap_or(u32::MAX);
            // SAFETY: caller passes a writable u32.
            unsafe { size.write_unaligned(n) };
        }
        true
    })
}

extern "C" fn header_get(
    _this: *mut Iface,
    handle: u32,
    name: *const c_char,
    out: *mut u8,
    cap: u32,
) -> bool {
    guard("GetHTTPResponseHeaderValue", false, || {
        // SAFETY: caller passes a C string.
        let Some(name) = (unsafe { text(name) }) else {
            return false;
        };
        let Some(value) = with_req(handle, None, |r| header_value(r, &name)) else {
            return false;
        };
        let cap = usize::try_from(cap).unwrap_or(0);
        if out.is_null() || cap < value.len() + 1 {
            return false;
        }
        // SAFETY: caller passes `cap` writable bytes.
        let buf = unsafe { std::slice::from_raw_parts_mut(out, cap) };
        buf[..value.len()].copy_from_slice(value.as_bytes());
        buf[value.len()] = 0;
        true
    })
}

fn finished(req: &Request) -> bool {
    req.phase == Phase::Done && req.succeeded
}

extern "C" fn body_size(_this: *mut Iface, handle: u32, size: *mut u32) -> bool {
    guard("GetHTTPResponseBodySize", false, || {
        let Some(n) = with_req(handle, None, |r| finished(r).then_some(r.body.len())) else {
            return false;
        };
        if !size.is_null() {
            let n = u32::try_from(n).unwrap_or(u32::MAX);
            // SAFETY: caller passes a writable u32.
            unsafe { size.write_unaligned(n) };
        }
        true
    })
}

extern "C" fn body_data(_this: *mut Iface, handle: u32, out: *mut u8, cap: u32) -> bool {
    guard("GetHTTPResponseBodyData", false, || {
        let cap = usize::try_from(cap).unwrap_or(0);
        with_req(handle, false, |r| {
            if !finished(r) || cap < r.body.len() || (out.is_null() && !r.body.is_empty()) {
                return false;
            }
            if !r.body.is_empty() {
                // SAFETY: caller passes `cap` writable bytes.
                let buf = unsafe { std::slice::from_raw_parts_mut(out, r.body.len()) };
                buf.copy_from_slice(&r.body);
            }
            true
        })
    })
}

extern "C" fn streaming_data(
    _this: *mut Iface,
    handle: u32,
    offset: u32,
    out: *mut u8,
    size: u32,
) -> bool {
    guard("GetHTTPStreamingResponseBodyData", false, || {
        let (Ok(offset), Ok(size)) = (usize::try_from(offset), usize::try_from(size)) else {
            return false;
        };
        with_req(handle, false, |r| {
            let Some(range) = r.body.get(offset..offset.saturating_add(size)) else {
                return false;
            };
            if r.phase == Phase::Created || (out.is_null() && size > 0) {
                return false;
            }
            if size > 0 {
                // SAFETY: caller passes `size` writable bytes.
                unsafe { std::slice::from_raw_parts_mut(out, size) }.copy_from_slice(range);
            }
            true
        })
    })
}

extern "C" fn release_request(this: *mut Iface, handle: u32) -> bool {
    guard("ReleaseHTTPRequest", false, || {
        let Some(req) = lock().requests.remove(&handle) else {
            return false;
        };
        // Daemon drops its transfer too.
        if req.phase == Phase::Sent
            && let Some(daemon) = ipc::current()
        {
            let (pipe, user) = pipe_user(this);
            let body = handle.to_le_bytes();
            daemon.request_async(pipe, user, cmd::HTTP_CANCEL, &body, |_| {});
        }
        true
    })
}

/// Percent of the body received.
fn progress(req: &Request) -> f32 {
    match (req.phase, req.length) {
        (Phase::Done, _) => 100.0,
        (_, Some(len)) if len > 0 => (req.body.len() as f64 * 100.0 / len as f64).min(100.0) as f32,
        _ => 0.0,
    }
}

extern "C" fn download_progress(_this: *mut Iface, handle: u32, pct: *mut f32) -> bool {
    guard("GetHTTPDownloadProgressPct", false, || {
        let Some(value) = with_req(handle, None, |r| {
            (r.phase != Phase::Created).then(|| progress(r))
        }) else {
            return false;
        };
        if !pct.is_null() {
            // SAFETY: caller passes a writable float.
            unsafe { pct.write_unaligned(value) };
        }
        true
    })
}

extern "C" fn was_timed_out(_this: *mut Iface, handle: u32, out: *mut u8) -> bool {
    guard("GetHTTPRequestWasTimedOut", false, || {
        let Some(timed_out) = with_req(handle, None, |r| Some(r.timed_out)) else {
            return false;
        };
        if !out.is_null() {
            // SAFETY: caller passes a writable bool.
            unsafe { out.write(u8::from(timed_out)) };
        }
        true
    })
}

extern "C" fn create_jar(_this: *mut Iface, allow_modify: u8) -> u32 {
    guard("CreateCookieContainer", 0, || {
        let mut http = lock();
        let mut handle = http.next_jar;
        loop {
            handle = handle.wrapping_add(1);
            if handle != 0 && !http.jars.contains_key(&handle) {
                break;
            }
        }
        http.next_jar = handle;
        let jar = Jar {
            allow_modify: allow_modify != 0,
            cookies: Vec::new(),
        };
        http.jars.insert(handle, jar);
        handle
    })
}

extern "C" fn release_jar(_this: *mut Iface, jar: u32) -> bool {
    guard("ReleaseCookieContainer", false, || {
        lock().jars.remove(&jar).is_some()
    })
}

extern "C" fn set_cookie(
    _this: *mut Iface,
    jar: u32,
    host: *const c_char,
    url: *const c_char,
    cookie: *const c_char,
) -> bool {
    guard("SetCookie", false, || {
        // SAFETY: caller passes C strings.
        let (host, url, cookie) = unsafe { (text(host), text(url), text(cookie)) };
        let Some(cookie) = cookie else {
            return false;
        };
        let from_url = url.as_deref().and_then(host_and_path);
        let host = host
            .filter(|h| !h.is_empty())
            .or_else(|| from_url.as_ref().map(|(h, _)| h.clone()));
        let Some(host) = host else {
            return false;
        };
        let path = from_url.map_or_else(|| "/".to_string(), |(_, p)| default_path(&p));
        let mut http = lock();
        http.jars
            .get_mut(&jar)
            .is_some_and(|j| j.set(&host, &path, &cookie))
    })
}

/// Slot for an `ISteamHTTP` method.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "CreateHTTPRequest" => create_request as Slot,
        "SetHTTPRequestContextValue" => set_context as Slot,
        "SetHTTPRequestNetworkActivityTimeout" => set_activity_timeout as Slot,
        "SetHTTPRequestHeaderValue" => set_header_value as Slot,
        "SetHTTPRequestGetOrPostParameter" => set_parameter as Slot,
        "SendHTTPRequest" => send_request as Slot,
        "SendHTTPRequestAndStreamResponse" => send_streaming as Slot,
        "DeferHTTPRequest" | "PrioritizeHTTPRequest" => is_valid as Slot,
        "GetHTTPResponseHeaderSize" => header_size as Slot,
        "GetHTTPResponseHeaderValue" => header_get as Slot,
        "GetHTTPResponseBodySize" => body_size as Slot,
        "GetHTTPResponseBodyData" => body_data as Slot,
        "GetHTTPStreamingResponseBodyData" => streaming_data as Slot,
        "ReleaseHTTPRequest" => release_request as Slot,
        "GetHTTPDownloadProgressPct" => download_progress as Slot,
        "SetHTTPRequestRawPostBody" => set_raw_body as Slot,
        "CreateCookieContainer" => create_jar as Slot,
        "ReleaseCookieContainer" => release_jar as Slot,
        "SetCookie" => set_cookie as Slot,
        "SetHTTPRequestCookieContainer" => set_request_jar as Slot,
        "SetHTTPRequestUserAgentInfo" => set_agent_info as Slot,
        "SetHTTPRequestRequiresVerifiedCertificate" => set_verify as Slot,
        "SetHTTPRequestAbsoluteTimeoutMS" => set_absolute_timeout as Slot,
        "GetHTTPRequestWasTimedOut" => was_timed_out as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
