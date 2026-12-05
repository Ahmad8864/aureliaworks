use super::*;
use crate::iface;

#[test]
fn callback_layouts() {
    let c = completed(7, 0x0102_0304_0506_0708, true, 200, 11);
    assert_eq!(&c[..4], &7u32.to_le_bytes());
    assert_eq!(&c[4..12], &0x0102_0304_0506_0708u64.to_le_bytes());
    assert_eq!(c[12], 1);
    assert_eq!(&c[13..16], &[0, 0, 0]);
    assert_eq!(&c[16..20], &200u32.to_le_bytes());
    assert_eq!(&c[20..], &11u32.to_le_bytes());
    let h = headers_received(3, 9);
    assert_eq!(h, [3, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0]);
    let d = data_received(3, 9, 4096, 512);
    assert_eq!(&d[12..16], &4096u32.to_le_bytes());
    assert_eq!(&d[16..], &512u32.to_le_bytes());
}

#[test]
fn encodes_form_values() {
    assert_eq!(url_encode("a b&c=d/é~"), "a%20b%26c%3Dd%2F%C3%A9~");
    let params = [
        ("k".to_string(), "v 1".to_string()),
        ("x".into(), "".into()),
    ];
    assert_eq!(form(&params), "k=v%201&x=");
}

#[test]
fn splits_host_and_path() {
    let hp = |u: &str| host_and_path(u).map(|(h, p)| format!("{h}|{p}"));
    assert_eq!(
        hp("https://API.Example.com/a/b?x#y").unwrap(),
        "api.example.com|/a/b"
    );
    assert_eq!(hp("http://u:p@host:8080").unwrap(), "host|/");
    assert_eq!(hp("http://[::1]:80/x").unwrap(), "::1|/x");
    assert_eq!(hp("http://h?q=1").unwrap(), "h|/");
    assert!(hp("http:///x").is_none());
    assert!(hp("nothing").is_none());
    assert_eq!(default_path("/a/b"), "/a");
    assert_eq!(default_path("/a"), "/");
}

#[test]
fn jar_matches_domain_and_path() {
    let mut jar = Jar::default();
    assert!(jar.set("api.example.com", "/", "sid=1; Path=/game; HttpOnly"));
    assert!(jar.set("api.example.com", "/", "lang=en; Domain=.example.com"));
    // Unrelated domain refused.
    assert!(!jar.set("api.example.com", "/", "evil=1; Domain=other.com"));
    assert!(!jar.set("api.example.com", "/", "novalue"));
    assert_eq!(
        jar.header_for("https://api.example.com/game/x").as_deref(),
        Some("sid=1; lang=en")
    );
    assert_eq!(
        jar.header_for("https://www.example.com/").as_deref(),
        Some("lang=en")
    );
    assert_eq!(
        jar.header_for("https://api.example.com/gamer"),
        Some("lang=en".into())
    );
    assert_eq!(jar.header_for("https://notexample.com/"), None);
    // Replacing and expiring.
    assert!(jar.set("api.example.com", "/", "lang=de; Domain=example.com"));
    assert_eq!(
        jar.header_for("https://example.com/").as_deref(),
        Some("lang=de")
    );
    assert!(jar.set(
        "api.example.com",
        "/",
        "lang=; Domain=example.com; Max-Age=0"
    ));
    assert_eq!(jar.header_for("https://example.com/"), None);
}

fn request(method: u8, url: &str) -> Request {
    Request {
        method,
        url: url.into(),
        verify: true,
        ..Request::default()
    }
}

struct Sent {
    flags: u8,
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn decode(bytes: &[u8]) -> Sent {
    let mut f = Fields::new(bytes);
    let _token = f.u32().unwrap();
    let _method = f.u8().unwrap();
    let flags = f.u8().unwrap();
    let (_activity, _total) = (f.u32().unwrap(), f.u32().unwrap());
    let text = |b: &[u8]| String::from_utf8(b.to_vec()).unwrap();
    let url = text(f.blob().unwrap());
    let headers = (0..f.u32().unwrap())
        .map(|_| (text(f.blob().unwrap()), text(f.blob().unwrap())))
        .collect();
    let body = f.blob().unwrap().to_vec();
    assert!(f.rest().is_empty());
    Sent {
        flags,
        url,
        headers,
        body,
    }
}

fn header<'a>(sent: &'a Sent, name: &str) -> Option<&'a str> {
    sent.headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

#[test]
fn get_parameters_go_into_the_query() {
    let mut req = request(method::GET, "https://h/p?a=1#frag");
    req.params.push(("b".into(), "2 3".into()));
    req.agent_info = Some("MyGame/1.0".into());
    req.verify = false;
    let sent = decode(&send_body(1, &req, Some("c=d".into())));
    assert_eq!(sent.url, "https://h/p?a=1&b=2%203#frag");
    assert_eq!(sent.flags, 0);
    assert!(sent.body.is_empty());
    assert_eq!(
        header(&sent, "User-Agent"),
        Some("Valve/Steam HTTP Client 1.0 MyGame/1.0")
    );
    assert_eq!(header(&sent, "Cookie"), Some("c=d"));
    assert_eq!(header(&sent, "Content-Type"), None);
}

#[test]
fn post_parameters_become_a_form() {
    let mut req = request(method::POST, "https://h/login");
    req.params.push(("user".into(), "a&b".into()));
    req.params.push(("pw".into(), "x".into()));
    req.headers.push(("Cookie".into(), "own=1".into()));
    let sent = decode(&send_body(2, &req, Some("jar=2".into())));
    assert_eq!(sent.url, "https://h/login");
    assert_eq!(sent.flags, http_flag::VERIFY_CERT);
    assert_eq!(sent.body, b"user=a%26b&pw=x");
    assert_eq!(
        header(&sent, "Content-Type"),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(header(&sent, "Cookie"), Some("own=1; jar=2"));
    assert_eq!(header(&sent, "User-Agent"), Some(USER_AGENT));
}

#[test]
fn raw_body_wins_with_its_type() {
    let mut req = request(method::PUT, "https://h/x");
    req.raw_body = Some((Some("application/json".into()), b"{}".to_vec()));
    let sent = decode(&send_body(3, &req, None));
    assert_eq!(sent.body, b"{}");
    assert_eq!(header(&sent, "Content-Type"), Some("application/json"));
    assert_eq!(header(&sent, "Cookie"), None);
}

#[test]
fn parses_daemon_answers() {
    let mut head = vec![http_outcome::OK];
    head.extend_from_slice(&404u32.to_le_bytes());
    head.extend_from_slice(&u64::MAX.to_le_bytes());
    head.extend_from_slice(&1u32.to_le_bytes());
    put_blob(&mut head, b"x-a");
    put_blob(&mut head, b"1");
    let Some(Answer::Head(h)) = parse_head(&head) else {
        panic!("head");
    };
    assert_eq!((h.status, h.length), (404, None));
    assert_eq!(h.headers, vec![("x-a".to_string(), "1".to_string())]);
    let mut fail = vec![http_outcome::TIMED_OUT];
    put_blob(&mut fail, b"slow");
    assert_eq!(parse_head(&fail), Some(Answer::Failed { timed_out: true }));
    let mut data = vec![http_outcome::OK];
    put_blob(&mut data, b"abc");
    assert_eq!(parse_read(&data), Some(Answer::Data(b"abc".to_vec())));
    assert_eq!(
        parse_read(&[http_outcome::END, 0, 0, 0, 0]),
        Some(Answer::End)
    );
    assert_eq!(parse_read(&[9]), None);
    assert_eq!(parse_head(&[]), None);
}

type CreateFn = extern "C" fn(*mut Iface, i32, *const c_char) -> u32;

fn object(version: &str) -> (*mut Iface, HSteamPipe) {
    let (pipe, user) = {
        let mut st = state();
        let pipe = st.create_pipe();
        (pipe, st.connect_user(pipe))
    };
    (iface::object(version, pipe, user).cast(), pipe)
}

#[test]
fn every_version_is_wired() {
    for version in [
        "STEAMHTTP_INTERFACE_VERSION001",
        "STEAMHTTP_INTERFACE_VERSION002",
        "STEAMHTTP_INTERFACE_VERSION003",
    ] {
        let names = aureliaworks_abi::slots(version).unwrap();
        for name in names {
            assert!(method(name).is_some(), "{version}::{name}");
        }
    }
}

#[test]
fn create_checks_method_and_url() {
    let (this, _) = object("STEAMHTTP_INTERFACE_VERSION003");
    let url = c"https://example.com/";
    assert_eq!(create_request(this, 0, url.as_ptr()), 0);
    assert_eq!(create_request(this, 8, url.as_ptr()), 0);
    assert_eq!(create_request(this, 1, std::ptr::null()), 0);
    assert_eq!(create_request(this, 1, c"file:///etc/passwd".as_ptr()), 0);
    assert_eq!(create_request(this, 1, c"https://".as_ptr()), 0);
    let a = create_request(this, 1, url.as_ptr());
    let b = create_request(this, 3, url.as_ptr());
    assert!(a != 0 && b != 0 && a != b);
    assert!(release_request(this, a));
    assert!(!release_request(this, a));
    assert!(release_request(this, b));
    let _: CreateFn = create_request;
}

#[test]
fn setters_refuse_bad_input() {
    let (this, _) = object("STEAMHTTP_INTERFACE_VERSION003");
    let h = create_request(
        this,
        i32::from(method::POST),
        c"https://example.com/".as_ptr(),
    );
    assert!(set_header_value(this, h, c"X-Game".as_ptr(), c"1".as_ptr()));
    assert!(!set_header_value(
        this,
        h,
        c"User-Agent".as_ptr(),
        c"x".as_ptr()
    ));
    assert!(!set_header_value(
        this,
        h,
        c"Bad Name".as_ptr(),
        c"x".as_ptr()
    ));
    assert!(!set_header_value(
        this,
        h,
        c"X".as_ptr(),
        c"a\r\nB: c".as_ptr()
    ));
    assert!(!set_header_value(
        this,
        h + 1000,
        c"X".as_ptr(),
        c"1".as_ptr()
    ));
    assert!(set_parameter(this, h, c"k".as_ptr(), c"v".as_ptr()));
    assert!(set_raw_body(
        this,
        h,
        c"text/plain".as_ptr(),
        b"hi".as_ptr(),
        2
    ));
    // Raw body set: no more params.
    assert!(!set_parameter(this, h, c"k".as_ptr(), c"v".as_ptr()));
    assert!(!set_raw_body(
        this,
        h,
        std::ptr::null(),
        std::ptr::null(),
        4
    ));
    assert!(set_context(this, h, 42));
    assert!(set_activity_timeout(this, h, 5));
    assert!(set_absolute_timeout(this, h, 900));
    assert!(set_verify(this, h, 0));
    assert!(set_agent_info(this, h, c"Game/2".as_ptr()));
    assert!(!set_request_jar(this, h, 999_999));
    let jar = create_jar(this, 1);
    assert_ne!(jar, 0);
    assert!(set_request_jar(this, h, jar));
    assert!(set_cookie(
        this,
        jar,
        c"example.com".as_ptr(),
        c"https://example.com/".as_ptr(),
        c"a=b".as_ptr()
    ));
    assert!(!set_cookie(
        this,
        jar + 1000,
        c"example.com".as_ptr(),
        std::ptr::null(),
        c"a=b".as_ptr()
    ));
    assert!(is_valid(this, h));
    let mut pct = 5.0f32;
    assert!(!download_progress(this, h, &mut pct), "not sent yet");
    assert!(release_jar(this, jar));
    assert!(!release_jar(this, jar));
    assert!(release_request(this, h));
    assert!(!is_valid(this, h));
}

#[test]
fn send_without_daemon_fails_closed() {
    for (version, len) in [
        ("STEAMHTTP_INTERFACE_VERSION003", COMPLETED_LEN),
        ("STEAMHTTP_INTERFACE_VERSION001", COMPLETED_OLD_LEN),
    ] {
        let (this, pipe) = object(version);
        let h = create_request(
            this,
            i32::from(method::GET),
            c"https://example.com/".as_ptr(),
        );
        assert!(set_context(this, h, 77));
        let mut call: SteamApiCall = 0;
        assert!(send_request(this, h, &mut call));
        assert_ne!(call, API_CALL_INVALID);
        // Sent: setters refuse now.
        assert!(!set_context(this, h, 1));
        assert!(!send_request(this, h, &mut call));
        let mut st = state();
        let mut seen = Vec::new();
        while let Some(msg) = st.next_callback(pipe) {
            seen.push(({ msg.callback }, { msg.param_size }));
            st.free_last_callback(pipe);
        }
        let len = len as i32;
        assert_eq!(seen, vec![(703, 16), (COMPLETED, len)], "{version}");
        let mut out = [0u8; COMPLETED_LEN];
        let fetched = st.fetch_result(pipe, call, &mut out[..COMPLETED_OLD_LEN], COMPLETED);
        assert_eq!(fetched, crate::state::Fetch::Copied { failed: false });
        drop(st);
        assert_eq!(&out[..4], &h.to_le_bytes());
        assert_eq!(&out[4..12], &77u64.to_le_bytes());
        assert_eq!(out[12], 0, "not successful");
        let mut size = 9u32;
        assert!(!body_size(this, h, &mut size));
        let mut timed_out = 7u8;
        assert!(was_timed_out(this, h, &mut timed_out));
        assert_eq!(timed_out, 0);
        let mut pct = 0.0f32;
        assert!(download_progress(this, h, &mut pct));
        assert_eq!(pct, 100.0);
        assert!(release_request(this, h));
    }
}
