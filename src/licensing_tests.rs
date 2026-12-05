use super::*;

const SID: u64 = 76_561_197_960_287_930;

/// Ticket shaped like Steam's.
pub fn ticket(app: u32, steam_id: u64) -> Vec<u8> {
    let mut t = vec![0u8; TICKET_HEADER_LEN + 4];
    let body = u32::try_from(t.len()).unwrap();
    t[..4].copy_from_slice(&body.to_le_bytes());
    t[4..8].copy_from_slice(&4u32.to_le_bytes());
    t[8..16].copy_from_slice(&steam_id.to_le_bytes());
    t[16..20].copy_from_slice(&app.to_le_bytes());
    t.extend_from_slice(&[0x5A; TICKET_SIGNATURE_LEN]);
    t
}

#[test]
fn ticket_layout_checks_fields() {
    let good = ticket(480, SID);
    assert_eq!(
        ticket_layout(&good, 480, SID),
        Some(TicketLayout {
            signature_at: 44,
            signature_len: 128,
        })
    );
    assert_eq!(ticket_layout(&good, 70, SID), None, "other app");
    assert_eq!(ticket_layout(&good, 480, SID + 1), None, "other account");
    assert_eq!(ticket_layout(&good[..good.len() - 1], 480, SID), None);
    assert_eq!(ticket_layout(&[0xAA, 0xBB], 480, SID), None);
    let mut short = good.clone();
    short[..4].copy_from_slice(&8u32.to_le_bytes());
    assert_eq!(ticket_layout(&short, 480, SID), None);
}

#[test]
fn copy_truncates_with_nul() {
    let mut buf = [0x7f as c_char; 4];
    assert_eq!(unsafe { copy_c_string("abcdef", buf.as_mut_ptr(), 4) }, 4);
    assert_eq!(buf.map(|c| c as u8), *b"abc\0");
    assert_eq!(unsafe { copy_c_string("x", buf.as_mut_ptr(), 4) }, 2);
    assert_eq!(unsafe { copy_c_string("x", std::ptr::null_mut(), 4) }, 0);
    assert_eq!(unsafe { copy_c_string("x", buf.as_mut_ptr(), 0) }, 0);
}

#[test]
fn intern_is_stable() {
    let a = intern("german");
    assert_eq!(a, intern("german"));
    assert_eq!(unsafe { CStr::from_ptr(a) }, c"german");
    assert_eq!(unsafe { CStr::from_ptr(intern("a\0b")) }, c"");
}

#[test]
fn no_daemon_answers_nothing() {
    assert_eq!((app_id(), steam_id()), (0, 0));
    assert!(!owns(1, 1, 480));
    assert!(!logged_on(1, 1));
    assert!(ownership_ticket(1, 1, 480).is_none());
    assert!(dlcs(1, 1).is_none());
    assert!(!dlc_installed(1, 1, 1001));
    assert!(app_info(1, 1, 480).is_none());
    assert_eq!(server_time(1, 1), 0);
    assert_eq!(ip_country(1, 1), "");
    store_encrypted(vec![1]);
    assert!(encrypted_ticket().is_none());
}

#[test]
fn wire_parsers() {
    let mut list = 2u32.to_le_bytes().to_vec();
    list.extend_from_slice(&1001u32.to_le_bytes());
    list.push(ipc::dlc_flag::AVAILABLE | ipc::dlc_flag::CONTENT_READY);
    ipc::put_blob(&mut list, b"OST");
    list.extend_from_slice(&1002u32.to_le_bytes());
    list.push(ipc::dlc_flag::CONTENT_READY | ipc::dlc_flag::DISABLED);
    ipc::put_blob(&mut list, b"");
    let parsed = Dlc::parse_list(&list).unwrap();
    assert_eq!(parsed.len(), 2);
    assert!(parsed[0].available() && parsed[0].usable());
    assert!(!parsed[1].available() && !parsed[1].usable());
    assert_eq!(Dlc::parse_list(&list[..list.len() - 1]), None);

    // Same bytes as the daemon tests.
    let info = [5, 0, 0, 0, 2, 0, 0, 0, b'/', b'g', 2, 0, 0, 0, b'd', b'e'];
    let old = AppInfo {
        build_id: 5,
        install_dir: "/g".into(),
        language: "de".into(),
        beta: String::new(),
        depots: Vec::new(),
    };
    assert_eq!(AppInfo::parse(&info), Some(old.clone()), "older daemon");
    // Current daemon: trailing beta blob.
    let mut with_beta = info.to_vec();
    with_beta.extend_from_slice(&[1, 0, 0, 0, b'b']);
    assert_eq!(
        AppInfo::parse(&with_beta),
        Some(AppInfo {
            beta: "b".into(),
            ..old
        })
    );
    // Newest daemon: depot list too.
    let mut with_depots = info.to_vec();
    with_depots.extend_from_slice(&[0, 0, 0, 0, 1, 0, 0, 0, 7, 0, 0, 0]);
    assert_eq!(
        AppInfo::parse(&with_depots).map(|i| i.depots),
        Some(vec![7])
    );
    assert_eq!(
        SessionInfo::parse(&[4, 3, 2, 1, 2, 0, 0, 0, b'U', b'S']),
        Some(SessionInfo {
            server_time: 0x0102_0304,
            country: "US".into(),
        })
    );
    assert_eq!(
        EncryptedTicket::parse(&[1, 0, 0, 0, 1, 0, 0, 0, 7]),
        Some(EncryptedTicket {
            eresult: 1,
            ticket: vec![7],
        })
    );
    let dlc = [1, 0, 0, 0, 0xE9, 3, 0, 0, 3, 1, 0, 0, 0, b'A'];
    assert_eq!(
        Dlc::parse_list(&dlc),
        Some(vec![Dlc {
            app_id: 1001,
            flags: 3,
            name: "A".into(),
        }])
    );
}

#[test]
fn owner_trailer_splits() {
    let mut reply = ticket(480, SID);
    reply.extend_from_slice(&7u64.to_le_bytes());
    let (t, owner) = split_owner(&reply).unwrap();
    assert_eq!((t, owner), (&ticket(480, SID)[..], 7));
    assert_eq!(split_owner(&[1, 2]), None);
    assert_eq!(app_owner(1, 1, 480), 0, "no daemon");
}
