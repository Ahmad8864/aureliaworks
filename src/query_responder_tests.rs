use super::*;
use crate::a2s;

const FROM: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), 4000);

fn facts() -> Facts {
    Facts {
        name: b"My server".to_vec(),
        map: b"arena".to_vec(),
        dir: b"mygame".to_vec(),
        game: b"My Game".to_vec(),
        tags: b"pvp,eu".to_vec(),
        version: b"1.2.3".to_vec(),
        app: 1_234_567,
        players: 2,
        max_players: 300,
        bots: 1,
        dedicated: true,
        password: true,
        secure: false,
        game_port: 27015,
        steam_id: 90_000_000_000_000_001,
        spectator: Some((27020, b"tv".to_vec())),
        lines: vec![Player {
            name: b"Ann".to_vec(),
            score: 7,
            seconds: 1.5,
        }],
        rules: vec![(b"mode".to_vec(), b"ctf".to_vec())],
    }
}

fn ask(listener: &Listener, kind: u8) -> Vec<u8> {
    let to = SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.port);
    a2s::ask(to, kind).expect("an answer")
}

#[test]
fn our_own_browser_understands_it() {
    let listener = Listener::bind(Ipv4Addr::LOCALHOST, 0, facts).unwrap();
    let to = SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.port);
    let mut seen = None;
    a2s::ping(&[to], |_, info| {
        seen = info;
        true
    });
    let info = seen.expect("an info answer");
    assert_eq!(info.name, b"My server");
    assert_eq!(info.app, 1_234_567);
    assert_eq!((info.players, info.max_players, info.bots), (2, 255, 1));
    assert!(info.password && !info.secure);
    assert_eq!(info.version, 123);
    assert_eq!(info.game_port, Some(27015));
    assert_eq!(info.steam_id, Some(90_000_000_000_000_001));
    assert_eq!(info.tags, b"pvp,eu");
    let players = a2s::parse_players(&ask(&listener, a2s::PLAYERS)).unwrap();
    assert_eq!(players.len(), 1);
    assert_eq!((&players[0].name[..], players[0].score), (&b"Ann"[..], 7));
    let rules = a2s::parse_rules(&ask(&listener, a2s::RULES)).unwrap();
    assert_eq!(rules, facts().rules);
}

#[test]
fn long_answers_are_split() {
    let many = || Facts {
        rules: (0..200)
            .map(|i| (format!("rule{i}").into_bytes(), vec![b'x'; 20]))
            .collect(),
        ..facts()
    };
    let listener = Listener::bind(Ipv4Addr::LOCALHOST, 0, many).unwrap();
    let rules = a2s::parse_rules(&ask(&listener, a2s::RULES)).unwrap();
    assert_eq!(rules, many().rules);
}

#[test]
fn facts_need_the_challenge() {
    for request in [
        &b"\xFF\xFF\xFF\xFFTSource Engine Query\0"[..],
        b"\xFF\xFF\xFF\xFFU\xFF\xFF\xFF\xFF",
        b"\xFF\xFF\xFF\xFFV",
        b"\xFF\xFF\xFF\xFFW",
    ] {
        let got = answer(request, FROM, || panic!("not yet")).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(&got[0][..5], b"\xFF\xFF\xFF\xFFA");
        // Never longer than the question.
        assert!(got[0].len() <= request.len() + 4);
    }
}

#[test]
fn other_traffic_is_left_alone() {
    for packet in [
        &b""[..],
        b"\xFF\xFF\xFF\xFF",
        b"\xFF\xFF\xFF\xFFTnot it",
        b"game data",
        b"\xFF\xFF\xFF\xFFI",
    ] {
        assert!(answer(packet, FROM, facts).is_none());
    }
}

#[test]
fn taken_ports_fail_and_drop_frees() {
    let first = Listener::bind(Ipv4Addr::LOCALHOST, 0, facts).unwrap();
    let port = first.port;
    assert!(Listener::bind(Ipv4Addr::LOCALHOST, port, facts).is_err());
    drop(first);
    assert!(Listener::bind(Ipv4Addr::LOCALHOST, port, facts).is_ok());
}
