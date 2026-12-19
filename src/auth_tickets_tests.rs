use super::*;
use crate::ipc::TicketAuth;

const SID: u64 = 76_561_197_960_287_930;

fn ticket(handle: u32, acknowledged: bool, len: usize) -> Result<AuthTicket, Error> {
    Ok(AuthTicket {
        handle,
        crc: 1,
        acknowledged,
        ticket: vec![7; len],
    })
}

/// Pops the front callback.
fn take_callback(pipe: HSteamPipe) -> Option<(i32, Vec<u8>)> {
    let mut st = state();
    let msg = st.next_callback(pipe)?;
    let len = usize::try_from(msg.param_size).unwrap();
    let data = unsafe { std::slice::from_raw_parts(msg.param, len) }.to_vec();
    st.free_last_callback(pipe);
    Some((msg.callback, data))
}

fn new_pipe() -> (HSteamPipe, HSteamUser) {
    let mut st = state();
    let pipe = st.create_pipe();
    let user = st.connect_user(pipe);
    (pipe, user)
}

#[test]
fn callback_layouts() {
    assert_eq!(session_response(5, eresult::OK), [5, 0, 0, 0, 1, 0, 0, 0]);
    let web = web_api_response(6, eresult::OK, &[9, 8]);
    assert_eq!(web.len(), 2572);
    assert_eq!(&web[..14], &[6, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 9, 8]);
    assert!(web[14..].iter().all(|&b| b == 0));
    let failed = web_api_response(0, eresult::FAIL, &[9, 8]);
    assert_eq!(&failed[..12], &[0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]);
    let verdict = TicketAuth {
        handle: 3,
        steam_id: SID,
        owner_steam_id: SID + 1,
        game_id: 480,
        crc: 1,
        estate: 2,
        response: 5,
    };
    let v = validate_response(&verdict);
    assert_eq!(v.len(), 20);
    assert_eq!(&v[..8], &SID.to_le_bytes());
    assert_eq!(&v[8..12], &5u32.to_le_bytes());
    assert_eq!(&v[12..], &(SID + 1).to_le_bytes());
}

#[test]
fn outcomes_fail_closed() {
    let fits = |len: usize| len <= 4;
    assert_eq!(outcome(&ticket(9, true, 4), fits), (9, eresult::OK));
    assert_eq!(outcome(&ticket(9, false, 4), fits), (9, eresult::FAIL));
    assert_eq!(outcome(&ticket(9, true, 5), fits), (0, eresult::FAIL));
    assert_eq!(outcome(&ticket(0, true, 4), fits), (0, eresult::FAIL));
    assert_eq!(outcome(&ticket(9, true, 0), fits), (0, eresult::FAIL));
    let no_token = Err(Error::Failed("no game connect token".into()));
    assert_eq!(outcome(&no_token, fits), (0, eresult::FAIL));
    assert_eq!(
        outcome(&Err(Error::Disconnected), fits),
        (0, eresult::NO_CONNECTION)
    );
    assert_eq!(
        outcome(&Err(Error::NoSession), fits),
        (0, eresult::NO_CONNECTION)
    );
}

#[test]
fn no_daemon_gives_invalid_and_failed_callbacks() {
    let (pipe, user) = new_pipe();
    let obj = iface::object("SteamUser023", pipe, user).cast::<Iface>();
    let mut buf = [0u8; 64];
    let mut n = 99u32;
    let handle =
        get_auth_session_ticket(obj, buf.as_mut_ptr().cast(), 64, &mut n, std::ptr::null());
    assert_eq!((handle, n), (INVALID_TICKET, 0));
    assert_eq!(
        take_callback(pipe),
        Some((
            SESSION_TICKET_RESPONSE,
            session_response(0, eresult::NO_CONNECTION)
        ))
    );

    let handle = get_auth_ticket_for_web_api(obj, c"svc".as_ptr());
    assert_eq!(handle, INVALID_TICKET);
    let (id, data) = take_callback(pipe).unwrap();
    assert_eq!(id, WEB_API_TICKET_RESPONSE);
    assert_eq!(data, web_api_response(0, eresult::NO_CONNECTION, &[]));
    assert!(take_callback(pipe).is_none());

    cancel_auth_ticket(obj, 1234);
    assert!(take_callback(pipe).is_none());
}

#[test]
fn verdicts_go_to_the_ticket_pipe() {
    let (pipe, _) = new_pipe();
    let (other, _) = new_pipe();
    tickets().insert(7001, pipe);
    let verdict = TicketAuth {
        handle: 7001,
        steam_id: SID,
        owner_steam_id: SID,
        game_id: 480,
        crc: 1,
        estate: 1,
        response: 0,
    };
    let stray = TicketAuth {
        handle: 7999,
        ..verdict
    };
    deliver(&[
        Push::TicketAuth(stray),
        Push::TicketAuth(verdict),
        Push::Unknown(9),
    ]);
    assert_eq!(
        take_callback(pipe),
        Some((VALIDATE_TICKET_RESPONSE, validate_response(&verdict)))
    );
    assert!(take_callback(pipe).is_none());
    assert!(take_callback(other).is_none());
    assert!(tickets().contains_key(&7001));

    // A rejection forgets the ticket.
    let rejected = TicketAuth {
        response: 6,
        ..verdict
    };
    deliver(&[Push::TicketAuth(rejected)]);
    assert!(take_callback(pipe).is_some());
    assert!(!tickets().contains_key(&7001));
}

#[test]
fn slots_resolve_in_every_user_table() {
    for (version, names) in aureliaworks_abi::VTABLES {
        if !version.starts_with("SteamUser") {
            continue;
        }
        for name in [
            "GetAuthSessionTicket",
            "CancelAuthTicket",
            "GetAuthTicketForWebApi",
        ] {
            if names.contains(&name) {
                assert!(method(version, name).is_some(), "{version}::{name}");
            }
        }
    }
    assert!(method("SteamUser023", "BLoggedOn").is_none());
}

#[test]
fn old_connections_replace_and_stay_bounded() {
    let mut list = VecDeque::new();
    assert!(note_connection(&mut list, (1, 2), 10).is_empty());
    assert_eq!(note_connection(&mut list, (1, 2), 11), [10]);
    for i in 0..MAX_CONNECTIONS as u32 - 1 {
        assert!(note_connection(&mut list, (9, i as u16), 100 + i).is_empty());
    }
    assert_eq!(note_connection(&mut list, (8, 8), 12), [11]);
    assert_eq!(end_connection(&mut list, (8, 8)), [12]);
    assert!(end_connection(&mut list, (8, 8)).is_empty());
}

#[test]
fn no_daemon_gives_no_connection_blob() {
    let this = std::ptr::null_mut();
    let mut buf = [0u8; 64];
    let out = buf.as_mut_ptr().cast();
    assert_eq!(initiate_connection(this, out, 64, SID, 1, 2, true), 0);
    assert_eq!(
        initiate_connection_v009(this, out, 64, SID, 480, 1, 2, true),
        0
    );
    terminate_connection(this, 1, 2);
    let old = method("SteamUser009", "InitiateGameConnection").unwrap();
    let new = method("SteamUser023", "InitiateGameConnection").unwrap();
    assert_ne!(old as usize, new as usize);
}
