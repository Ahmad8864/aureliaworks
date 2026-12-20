use super::*;
use aureliaworks_abi::slots;

const NOW_ID: u64 = 90_071_992_547_409_921;

fn shown_server() -> Server {
    let mut s = Server::default();
    s.show(|s| {
        s.app_id = 480;
        s.game_port = 27015;
        s.query_port = SHARED_PORT;
        s.name = "name".into();
    });
    s
}

#[test]
fn every_version_is_wired() {
    for (version, names) in aureliaworks_abi::VTABLES {
        if !version.starts_with("SteamGameServer0") && !version.starts_with("SteamMasterServer") {
            continue;
        }
        for name in ["LogOn", "GetSteamID", "BLoggedOn"] {
            if slots(version).unwrap().contains(&name) {
                assert!(method(version, name).is_some(), "{version}::{name}");
            }
        }
        // What stays a stub, and why.
        let stubbed: Vec<_> = names
            .iter()
            .filter(|n| method(version, n).is_none())
            .filter(|n| !n.contains("Auth") && **n != "UserHasLicenseForApp")
            .collect();
        for name in stubbed {
            assert!(
                [
                    "RequestUserGroupStatus",
                    "GetGameplayStats",
                    "GetServerReputation",
                    "AssociateWithClan",
                    "ComputeNewPlayerCompatibility",
                    "BGetUserAchievementStatus",
                    "GSGetUserAchievementStatus",
                    "GSGetSteam2GetEncryptionKeyToSendToNewClient",
                    "GSSendSteam2UserConnect",
                    "GSSendUserStatusResponse",
                    "Obsolete_GSSetStatus",
                    "AddMasterServer",
                    "RemoveMasterServer",
                    "GetNumMasterServers",
                    "GetMasterServerAddress",
                ]
                .contains(name),
                "{version}::{name}"
            );
        }
    }
}

#[test]
fn updates_wait_for_the_session_and_are_spaced() {
    let mut s = shown_server();
    let now = Instant::now();
    assert_eq!(s.due(now), Due::Nothing, "not logged on");
    let posted = s.logged(Ok((NOW_ID, 1)), now);
    assert_eq!(posted, [(101, vec![0])]);
    assert!(matches!(s.due(now), Due::Update(_)));
    assert_eq!(s.due(now), Due::Nothing);
    s.show(|s| s.name = "name".into());
    assert_eq!(s.due(now + UPDATE_GAP), Due::Nothing, "same name");
    s.show(|s| s.name = "other".into());
    assert_eq!(s.due(now), Due::Nothing, "too soon");
    assert!(matches!(s.due(now + UPDATE_GAP), Due::Update(_)));
}

#[test]
fn update_body_layout() {
    let mut s = shown_server();
    s.show(|s| {
        s.version = "1.2".into();
        s.flags = flag::SECURE | flag::ACTIVE;
        s.spectator_port = 9;
    });
    s.players.insert(77, Player::new(true));
    s.guest();
    let body = s.update_body();
    let mut f = Fields::new(&body);
    assert_eq!(f.u8(), Some(op::UPDATE));
    assert_eq!(f.u32(), Some(12));
    let linux = if cfg!(windows) { 0 } else { flag::LINUX };
    assert_eq!(f.u32(), Some(flag::SECURE | linux), "not advertised");
    assert_eq!(f.u32(), Some(27015));
    assert_eq!(f.u32(), Some(27015), "shared query port");
    assert_eq!(f.u32(), Some(9));
    assert_eq!((f.u32(), f.u32()), (Some(0), Some(0)));
    let texts: Vec<_> = (0..10).map(|_| f.blob().unwrap().to_vec()).collect();
    assert_eq!(texts[1], b"1.2");
    assert_eq!(texts[5], b"name");
    assert_eq!((f.u32(), f.u64()), (Some(1), Some(77)), "guests stay out");
    assert!(f.rest().is_empty());
}

#[test]
fn private_servers_are_never_listed() {
    let mut shown = Shown {
        advertise: true,
        ..Shown::default()
    };
    assert_ne!(shown.wire_flags() & flag::ACTIVE, 0);
    shown.set_flag(flag::PRIVATE, true);
    assert_eq!(shown.wire_flags() & flag::ACTIVE, 0);
}

#[test]
fn lost_sessions_come_back_slowly() {
    let mut s = shown_server();
    let now = Instant::now();
    assert!(s.lost(3, now).is_empty(), "never was on");
    s.logged(Ok((NOW_ID, 0)), now);
    assert_eq!(s.lost(3, now), [(103, vec![3, 0, 0, 0])]);
    assert_eq!(s.due(now), Due::Nothing);
    let first = now + FIRST_RETRY;
    assert!(matches!(s.due(first), Due::LogOn(_)));
    assert_eq!(s.due(first), Due::Nothing, "one at a time");
    let failed = s.logged(Err(eresult::RATE_LIMITED), first);
    assert_eq!(failed, [(102, vec![84, 0, 0, 0, 1, 0, 0, 0])]);
    assert_eq!(s.due(first + FIRST_RETRY), Due::Nothing);
    assert!(matches!(s.due(first + FIRST_RETRY * 2), Due::LogOn(_)));
    // Bad tokens are not repeated.
    let failed = s.logged(Err(5), first);
    assert_eq!(failed[0].1[4], 0);
    assert_eq!(s.due(first + LAST_RETRY * 4), Due::Nothing);
}

#[test]
fn logging_off_forgets_the_token() {
    let mut s = shown_server();
    s.token = "SECRET".into();
    s.logged(Ok((NOW_ID, 0)), Instant::now());
    s.log_off();
    assert!(s.token.is_empty() && !s.logged_on());
    assert_eq!(s.logon_body(), [op::LOG_ON, 0, 0, 0, 0]);
}

#[test]
fn guests_are_distinct_anonymous_users() {
    let mut s = Server::default();
    let (a, b) = (s.guest(), s.guest());
    assert_ne!(a, b);
    assert_eq!(a >> 52 & 0xF, 10, "AnonUser");
    assert_eq!(s.facts().players, 2);
}

#[test]
fn logon_answers() {
    let reply = |result: i32, id: u64| {
        let mut out = result.to_le_bytes().to_vec();
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&7u32.to_le_bytes());
        Ok(out)
    };
    assert_eq!(parse_logon(&reply(1, NOW_ID)), Ok((NOW_ID, 7)));
    assert_eq!(parse_logon(&reply(1, 0)), Err(2));
    assert_eq!(parse_logon(&reply(5, 0)), Err(5));
    assert_eq!(parse_logon(&Ok(vec![1])), Err(2));
    assert_eq!(parse_logon(&Err(Error::Disconnected)), Err(3));
}

#[test]
fn ticket_owner_position() {
    let mut blob = 20u32.to_le_bytes().to_vec();
    blob.extend_from_slice(&5u64.to_le_bytes());
    blob.extend_from_slice(&NOW_ID.to_le_bytes());
    assert_eq!(ticket_owner(&blob), Some(NOW_ID));
    assert_eq!(ticket_owner(&blob[..19]), None);
}

#[test]
fn public_address_size() {
    assert_eq!(size_of::<IpAddress>(), 20);
}
