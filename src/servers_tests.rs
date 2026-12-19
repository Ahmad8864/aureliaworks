use super::*;
use crate::a2s::tests::serve;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

type Calls = Mutex<Vec<String>>;

/// C++ object recording its calls.
#[repr(C)]
struct Listener {
    vtable: *const [*const c_void; 3],
    calls: Calls,
}

fn note(this: *const Listener, what: String) {
    // SAFETY: the test's own object.
    unsafe { (*this).calls.lock().unwrap().push(what) };
}

extern "C" fn list_up(this: *const Listener, _handle: *mut c_void, index: c_int) {
    note(this, format!("up {index}"));
}
extern "C" fn list_down(this: *const Listener, _handle: *mut c_void, index: c_int) {
    note(this, format!("down {index}"));
}
extern "C" fn list_done(this: *const Listener, handle: *mut c_void, code: c_int) {
    // Games call back in here.
    assert!(!is_refreshing(std::ptr::null_mut(), handle));
    note(this, format!("done {code}"));
}
extern "C" fn ping_up(this: *const Listener, item: *const Item) {
    // SAFETY: valid during the call.
    let item = unsafe { &*item };
    let name = c_string(&item.name).into_string().unwrap();
    note(this, format!("{name} {} {}", item.conn_port, item.ping > 0));
}
extern "C" fn failed(this: *const Listener) {
    note(this, "failed".into());
}
extern "C" fn complete(this: *const Listener) {
    note(this, "complete".into());
}
extern "C" fn player(this: *const Listener, name: *const c_char, score: c_int, time: f32) {
    // SAFETY: valid during the call.
    let name = unsafe { std::ffi::CStr::from_ptr(name) }.to_str().unwrap();
    note(this, format!("{name} {score} {time}"));
}
extern "C" fn rule(this: *const Listener, key: *const c_char, value: *const c_char) {
    // SAFETY: valid during the call.
    let text = |p| unsafe { std::ffi::CStr::from_ptr(p) }.to_str().unwrap();
    note(this, format!("{}={}", text(key), text(value)));
}

fn listener(slots: [*const c_void; 3]) -> &'static Listener {
    Box::leak(Box::new(Listener {
        vtable: Box::leak(Box::new(slots)),
        calls: Mutex::default(),
    }))
}

fn list_listener() -> &'static Listener {
    listener([
        list_up as *const c_void,
        list_down as *const c_void,
        list_done as *const c_void,
    ])
}

fn object(l: &'static Listener) -> *mut c_void {
    assert!(!l.vtable.is_null());
    (&raw const *l).cast_mut().cast()
}

/// Interface object on its own pipe.
fn iface() -> (*mut Iface, HSteamPipe) {
    static PIPE: AtomicI32 = AtomicI32::new(90_000);
    let pipe = PIPE.fetch_add(1, Ordering::Relaxed);
    let this = crate::iface::object("SteamMatchMakingServers002", pipe, 1);
    (this.cast(), pipe)
}

fn wait(l: &Listener, pipe: HSteamPipe, last: &str) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        pump(pipe);
        let calls = l.calls.lock().unwrap().clone();
        if calls.last().is_some_and(|c| c.starts_with(last)) {
            return calls;
        }
        assert!(Instant::now() < deadline, "{calls:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn list_is_filled_pinged_and_refreshed() {
    let (this, pipe) = iface();
    let l = list_listener();
    let addr = serve("Up", 440);
    let (request, run) = {
        let mut b = browser();
        b.next_request += 1;
        b.next_run += 1;
        let (request, run) = (b.next_request, b.next_run);
        let entry = Request {
            pipe,
            response: object(l) as usize,
            items: Vec::new(),
            run,
            refreshing: true,
        };
        b.requests.insert(request, entry);
        (request, run)
    };
    let handle = request as *mut c_void;
    assert!(is_refreshing(this, handle));
    let item = Item::at(u32::from(*addr.ip()), addr.port(), 0);
    assert!(step(request, run, Step::Listed(vec![item])));
    assert_eq!(count(this, handle), 0, "only polling changes lists");
    assert!(ping_all(request, run, &[addr], 0));
    step(request, run, Step::Complete(response::RESPONDED));
    assert_eq!(wait(l, pipe, "done"), ["up 0", "done 0"]);
    assert_eq!(count(this, handle), 1);
    let shown = details(this, handle, 0);
    // SAFETY: request still open.
    let name = c_string(unsafe { &(*shown).name });
    assert_eq!(name.to_str(), Ok("Up"));
    assert!(details(this, handle, 1).is_null());
    assert!(details(this, handle, -1).is_null());

    refresh(this, handle);
    l.calls.lock().unwrap().clear();
    assert_eq!(wait(l, pipe, "done"), ["up 0", "done 0"]);
    assert_eq!(details(this, handle, 0), shown, "pointers stay valid");

    refresh(this, handle);
    cancel(this, handle);
    l.calls.lock().unwrap().clear();
    std::thread::sleep(Duration::from_millis(100));
    pump(pipe);
    assert!(l.calls.lock().unwrap().is_empty(), "cancelled");
    release(this, handle);
    assert_eq!(count(this, handle), 0);
}

#[test]
fn offline_list_fails() {
    let (this, pipe) = iface();
    let l = list_listener();
    let handle = internet(this, 440, std::ptr::null(), 0, object(l));
    assert!(!handle.is_null());
    assert_eq!(wait(l, pipe, "done"), ["done 1"]);
    release(this, handle);
}

#[test]
fn single_server_queries() {
    let (this, pipe) = iface();
    let addr = serve("One", 440);
    let (ip, port) = (u32::from(*addr.ip()), addr.port());
    let [f, c] = [failed as *const c_void, complete as *const c_void];

    let ping = listener([ping_up as *const c_void, f, c]);
    assert!(ping_server(this, ip, port, object(ping)) > 0);
    assert_eq!(wait(ping, pipe, "One"), ["One 27015 true"]);

    let players = listener([player as *const c_void, f, c]);
    player_details(this, ip, port, object(players));
    assert_eq!(wait(players, pipe, "complete"), ["Ann 7 1.5", "complete"]);

    let rules = listener([rule as *const c_void, f, c]);
    server_rules(this, ip, port, object(rules));
    let want = ["sv_a=1", "sv_b=two", "complete"];
    assert_eq!(wait(rules, pipe, "complete"), want);

    let friends = listener([f, f, c]);
    server_friends(this, ip, port, object(friends));
    assert_eq!(wait(friends, pipe, "failed"), ["failed"]);

    let gone = listener([rule as *const c_void, f, c]);
    let id = server_rules(this, ip, port, object(gone));
    cancel_server_query(this, id);
    std::thread::sleep(Duration::from_millis(100));
    pump(pipe);
    assert!(gone.calls.lock().unwrap().is_empty(), "cancelled");
}

#[test]
fn filters_become_directory_text() {
    let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
    let filters = [
        pair("or", "2"),
        pair("map", "a\\b"),
        pair("gametagsnor", "x"),
        pair("notfull", ""),
    ];
    assert_eq!(
        filter_text(440, &filters),
        "\\appid\\440\\or\\3\\map\\ab\\nor\\1\\gametype\\x\\full\\1"
    );
}

#[test]
fn filters_are_one_array() {
    let cell = |t: &str| fit::<256>(t.as_bytes());
    let pairs = [
        [cell("map"), cell("x")],
        [cell(""), cell("skipped")],
        [cell("secure"), cell("")],
    ];
    let start = pairs.as_ptr();
    // SAFETY: three pairs.
    let read = unsafe { read_filters(&start, 3) };
    let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
    assert_eq!(read, [pair("map", "x"), pair("secure", "")]);
    // SAFETY: null is allowed.
    assert!(unsafe { read_filters(std::ptr::null(), 3) }.is_empty());
}

#[test]
fn text_is_cut_between_characters() {
    assert_eq!(fit::<4>("aüb".as_bytes()), [b'a', 0xC3, 0xBC, 0]);
    assert_eq!(fit::<3>("aü".as_bytes()), [b'a', 0, 0]);
}

#[test]
fn daemon_servers_parse() {
    let mut body = 1u32.to_le_bytes().to_vec();
    for v in [5u32, 27016, 27015, 440, 12, 24, 3, 99] {
        body.extend_from_slice(&v.to_le_bytes());
    }
    body.extend_from_slice(&9u64.to_le_bytes());
    body.push(2);
    for t in ["tf", "ctf_2fort", "One", "TF2", "ctf"] {
        put_blob(&mut body, t.as_bytes());
    }
    let servers = parse_servers(&body).unwrap();
    let s = &servers[0];
    assert_eq!((s.ip, s.query_port, s.conn_port), (5, 27016, 27015));
    assert_eq!((s.app, s.players, s.version), (440, 12, 99));
    assert!(s.secure && !s.password);
    assert_eq!(&s.tags[..4], b"ctf\0");
    assert!(parse_servers(&body[..60]).is_none());
}
