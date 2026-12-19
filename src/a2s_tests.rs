use super::*;

/// `A2S_INFO` answer named `name`.
pub fn info_packet(name: &str, app: u16) -> Vec<u8> {
    let mut p = [&SINGLE[..], b"I\x11"].concat();
    for text in [name, "ctf_2fort", "tf", "Team Fortress"] {
        p.extend_from_slice(text.as_bytes());
        p.push(0);
    }
    p.extend_from_slice(&app.to_le_bytes());
    p.extend_from_slice(&[12, 24, 3, b'd', b'l', 1, 1]);
    p.extend_from_slice(b"1.38.7.9\0");
    p.push(0x80 | 0x10 | 0x20);
    p.extend_from_slice(&27015u16.to_le_bytes());
    p.extend_from_slice(&9u64.to_le_bytes());
    p.extend_from_slice(b"ctf,nocrits\0");
    p
}

/// Server wanting a challenge first.
pub fn serve(name: &'static str, app: u16) -> SocketAddrV4 {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let Ok(SocketAddr::V4(addr)) = socket.local_addr() else {
        unreachable!()
    };
    std::thread::spawn(move || {
        let mut buf = [0u8; 256];
        while let Ok((n, from)) = socket.recv_from(&mut buf) {
            let packet = &buf[..n];
            let kind = packet[4];
            let answers: Vec<Vec<u8>> = if !packet.ends_with(b"key!") {
                vec![[&SINGLE[..], b"Akey!"].concat()]
            } else if kind == PLAYERS {
                let mut p = [&SINGLE[..], b"D\x02\x00Ann\0"].concat();
                p.extend_from_slice(&7i32.to_le_bytes());
                p.extend_from_slice(&1.5f32.to_le_bytes());
                // Second player cut off.
                p.extend_from_slice(b"\x01Bo");
                vec![p]
            } else if kind == RULES {
                let whole = [&SINGLE[..], b"E\x02\x00sv_a\x001\x00sv_b\x00two\x00"].concat();
                let (a, b) = whole.split_at(9);
                let part = |number: u8, data: &[u8]| {
                    [&SPLIT[..], &[1, 0, 0, 0, 2, number, 0xE0, 4], data].concat()
                };
                // Out of order on purpose.
                vec![part(1, b), part(0, a)]
            } else {
                vec![info_packet(name, app)]
            };
            for answer in answers {
                let _ = socket.send_to(&answer, from);
            }
        }
    });
    addr
}

#[test]
fn info_with_extras() {
    let info = parse_info(&info_packet("One", 440)).unwrap();
    assert_eq!(
        (&info.name[..], &info.map[..]),
        (&b"One"[..], &b"ctf_2fort"[..])
    );
    assert_eq!((info.players, info.max_players, info.bots), (12, 24, 3));
    assert!(info.password && info.secure);
    assert_eq!((info.version, info.app), (13879, 440));
    assert_eq!((info.game_port, info.steam_id), (Some(27015), Some(9)));
    assert_eq!(info.tags, b"ctf,nocrits");
}

#[test]
fn cut_off_packets_are_survived() {
    let whole = info_packet("One", 440);
    for n in 0..whole.len() {
        let _ = parse_info(&whole[..n]);
        let _ = parse_players(&whole[..n]);
        let _ = parse_rules(&whole[..n]);
        let _ = Parts::default().add(&whole[..n]);
    }
    assert!(parse_info(&whole[..20]).is_none());
}

#[test]
fn pings_challenged_and_silent_servers() {
    let up = serve("Up", 440);
    // Bound but never answering.
    let silent = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let Ok(SocketAddr::V4(down)) = silent.local_addr() else {
        unreachable!()
    };
    let mut seen = Vec::new();
    ping(&[down, up], |index, info| {
        seen.push((index, info.map(|i| (i.name, i.ping >= 1))));
        true
    });
    assert_eq!(seen, [(1, Some((b"Up".to_vec(), true))), (0, None)]);
}

#[test]
fn players_and_split_rules() {
    let addr = serve("One", 440);
    let players = parse_players(&ask(addr, PLAYERS).unwrap()).unwrap();
    let ann = Player {
        name: b"Ann".to_vec(),
        score: 7,
        seconds: 1.5,
    };
    assert_eq!(players, [ann]);
    let rules = parse_rules(&ask(addr, RULES).unwrap()).unwrap();
    let rule = |k: &[u8], v: &[u8]| (k.to_vec(), v.to_vec());
    assert_eq!(rules, [rule(b"sv_a", b"1"), rule(b"sv_b", b"two")]);
}

#[test]
fn search_finds_each_server_once() {
    let addr = serve("Lan", 440);
    let mut found = Vec::new();
    search(&[addr, addr], |from, info| {
        found.push((from, info.name));
        true
    });
    assert_eq!(found, [(addr, b"Lan".to_vec())]);
}
