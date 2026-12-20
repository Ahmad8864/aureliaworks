use super::*;
use crate::iface;

/// Distinct peers per test; shared table.
const PEER: u64 = 76_561_197_960_300_000;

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

fn session(pipe: HSteamPipe, handle: u32, peer: u64) -> Session {
    Session {
        pipe,
        user: 1,
        app_id: 480,
        handle,
        dlcs: vec![1001],
        owner: peer,
        legacy: false,
    }
}

fn verdict(handle: u32, steam_id: u64, owner: u64, response: u32) -> TicketAuth {
    TicketAuth {
        handle,
        steam_id,
        owner_steam_id: owner,
        game_id: 480,
        crc: 1,
        estate: 1,
        response,
    }
}

#[test]
fn outcomes_fail_closed() {
    let ok = PeerBegin {
        result: 0,
        handle: 5,
        acknowledged: true,
        dlcs: vec![],
    };
    assert_eq!(begin_outcome(&Ok(ok.clone())), begin_result::OK);
    let mismatch = PeerBegin { result: 4, ..ok };
    assert_eq!(begin_outcome(&Ok(mismatch)), 4);
    for e in [
        Error::Unsupported,
        Error::Disconnected,
        Error::NoSession,
        Error::Malformed,
    ] {
        assert_eq!(begin_outcome(&Err(e)), begin_result::INVALID_TICKET);
    }
}

#[test]
fn begin_answer_parses() {
    let mut body = 0u32.to_le_bytes().to_vec();
    body.extend_from_slice(&9u32.to_le_bytes());
    body.push(1);
    body.extend_from_slice(&2u32.to_le_bytes());
    body.extend_from_slice(&1001u32.to_le_bytes());
    body.extend_from_slice(&1002u32.to_le_bytes());
    let parsed = PeerBegin::parse(&body).unwrap();
    assert_eq!(
        parsed,
        PeerBegin {
            result: 0,
            handle: 9,
            acknowledged: true,
            dlcs: vec![1001, 1002],
        }
    );
    assert!(PeerBegin::parse(&body[..body.len() - 1]).is_none());
}

#[test]
fn no_daemon_rejects_and_posts_nothing() {
    let (pipe, user) = new_pipe();
    let obj = iface::object("SteamUser023", pipe, user).cast::<Iface>();
    let ticket = [7u8; 64];
    let peer = PEER + 1;
    assert_eq!(
        begin_auth_session(obj, ticket.as_ptr().cast(), 64, peer),
        begin_result::INVALID_TICKET
    );
    assert_eq!(
        begin_auth_session(obj, std::ptr::null(), 64, peer),
        begin_result::INVALID_TICKET
    );
    assert_eq!(
        begin_auth_session(obj, ticket.as_ptr().cast(), 0, peer),
        begin_result::INVALID_TICKET
    );
    assert_eq!(
        begin_auth_session(obj, ticket.as_ptr().cast(), 64, 0),
        begin_result::INVALID_TICKET
    );
    assert!(take_callback(pipe).is_none());
    assert_eq!(user_has_license_for_app(obj, peer, 480), license::NO_AUTH);
    end_auth_session(obj, peer);
}

#[test]
fn duplicate_and_license_from_session() {
    let (pipe, user) = new_pipe();
    let obj = iface::object("SteamUser023", pipe, user).cast::<Iface>();
    let peer = PEER + 2;
    sessions().insert((false, peer), session(pipe, 0, peer));
    let ticket = [7u8; 64];
    assert_eq!(
        begin_auth_session(obj, ticket.as_ptr().cast(), 64, peer),
        begin_result::DUPLICATE_REQUEST
    );
    assert_eq!(user_has_license_for_app(obj, peer, 480), license::HAS);
    assert_eq!(user_has_license_for_app(obj, peer, 1001), license::HAS);
    assert_eq!(
        user_has_license_for_app(obj, peer, 1002),
        license::DOES_NOT_HAVE
    );
    assert_eq!(
        user_has_license_for_app(obj, peer + 50, 480),
        license::NO_AUTH
    );
    end_auth_session(obj, peer);
    assert_eq!(user_has_license_for_app(obj, peer, 480), license::NO_AUTH);
}

#[test]
fn steam_rejection_ends_the_session() {
    let (pipe, _) = new_pipe();
    let peer = PEER + 3;
    sessions().insert((false, peer), session(pipe, 8101, peer));
    // Unrelated handles are ignored.
    deliver(&[Push::TicketAuth(verdict(8199, peer, peer, 6))]);
    assert!(take_callback(pipe).is_none());
    // OK with known owner: nothing new.
    deliver(&[Push::TicketAuth(verdict(8101, peer, peer, 0))]);
    assert!(take_callback(pipe).is_none());

    let revoked = verdict(8101, peer, peer, 6);
    deliver(&[Push::TicketAuth(revoked)]);
    assert_eq!(
        take_callback(pipe),
        Some((VALIDATE_TICKET_RESPONSE, validate_response(&revoked)))
    );
    assert!(!sessions().contains_key(&(false, peer)));
}

#[test]
fn steam_owner_is_reported_once() {
    let (pipe, _) = new_pipe();
    let peer = PEER + 4;
    let lender = PEER + 40;
    sessions().insert((false, peer), session(pipe, 8201, peer));
    let shared = verdict(8201, peer, lender, 0);
    deliver(&[Push::TicketAuth(shared), Push::TicketAuth(shared)]);
    assert_eq!(
        take_callback(pipe),
        Some((VALIDATE_TICKET_RESPONSE, validate_response(&shared)))
    );
    assert!(take_callback(pipe).is_none());
    assert_eq!(sessions()[&(false, peer)].owner, lender);
    sessions().remove(&(false, peer));
}

#[test]
fn slots_resolve_in_every_user_table() {
    let names = ["BeginAuthSession", "EndAuthSession", "UserHasLicenseForApp"];
    let mut seen = 0;
    for (version, slots) in aureliaworks_abi::VTABLES {
        if !version.starts_with("SteamUser") {
            continue;
        }
        for name in names {
            if slots.contains(&name) {
                seen += 1;
                assert!(method(name).is_some(), "{version}::{name}");
            }
        }
    }
    assert!(seen > 0);
}
