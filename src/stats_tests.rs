use super::*;
use crate::ipc::{StatEntry, store_payload};

fn snap(writes: bool) -> StatsSnapshot {
    let ach = |bit: u8, name: &str, at: u32| AchievementEntry {
        block: 4,
        bit,
        unlock_time: at,
        hidden: false,
        name: name.into(),
        display_name: format!("{name}!"),
        description: String::new(),
    };
    StatsSnapshot {
        eresult: 1,
        crc: 0xC0,
        writes,
        stats: vec![
            StatEntry {
                id: 1,
                kind: kind::INT,
                value: 5,
                name: "Kills".into(),
            },
            StatEntry {
                id: 2,
                kind: kind::FLOAT,
                value: 1.5f32.to_bits(),
                name: "Feet".into(),
            },
            StatEntry {
                id: 3,
                kind: kind::AVG_RATE,
                value: 2.0f32.to_bits(),
                name: "Speed".into(),
            },
        ],
        achievements: vec![ach(0, "ACH_A", 0), ach(3, "ACH_B", 1_600_000_000)],
    }
}

#[test]
fn getters_check_type() {
    let s = snap(false);
    assert_eq!(stat_i32(&s, "Kills"), Some(5));
    assert_eq!(stat_i32(&s, "Feet"), None);
    assert_eq!(stat_f32(&s, "Feet"), Some(1.5));
    assert_eq!(stat_f32(&s, "Speed"), Some(2.0));
    assert_eq!(stat_f32(&s, "Kills"), None);
    assert_eq!(stat_i32(&s, "Nope"), None);
    assert_eq!(achieved(&s, "ACH_A"), Some((false, 0)));
    assert_eq!(achieved(&s, "ACH_B"), Some((true, 1_600_000_000)));
    assert_eq!(achieved(&s, "ACH_C"), None);
}

#[test]
fn writes_off_changes_nothing() {
    let mut own = Own::new(snap(false));
    assert!(!own.set_i32("Kills", 9));
    assert!(!own.set_f32("Feet", 9.0));
    assert!(!own.set_achieved("ACH_A", true, 7));
    assert!(own.changes().is_empty());
    assert_eq!(stat_i32(&own.snap, "Kills"), Some(5));
}

#[test]
fn edits_become_changes() {
    let mut own = Own::new(snap(true));
    assert!(own.set_i32("Kills", -2));
    assert!(own.set_f32("Feet", 3.25));
    assert!(!own.set_f32("Speed", 1.0), "avg rate not settable");
    assert!(!own.set_i32("Feet", 1), "type mismatch");
    assert!(own.set_achieved("ACH_A", true, 77));
    assert!(own.set_achieved("ACH_B", true, 99), "already unlocked");
    assert!(!own.set_achieved("ACH_C", true, 77));
    assert_eq!(achieved(&own.snap, "ACH_A"), Some((true, 77)));
    assert_eq!(achieved(&own.snap, "ACH_B"), Some((true, 1_600_000_000)));
    assert_eq!(
        own.changes(),
        vec![(1, (-2i32) as u32), (2, 3.25f32.to_bits()), (4, 0b1001)]
    );
    assert!(own.set_achieved("ACH_B", false, 0));
    assert_eq!(own.changes().last(), Some(&(4, 0b0001)));
}

#[test]
fn store_reply_clears_and_reverts() {
    let mut own = Own::new(snap(true));
    own.set_i32("Kills", 50);
    own.set_achieved("ACH_A", true, 77);
    let sent = own.changes();
    let reply = StoreReply {
        eresult: 1,
        crc: 0xC1,
        reverted: vec![(1, 5)],
    };
    assert_eq!(own.stored(&reply, &sent), vec!["ACH_A".to_string()]);
    assert!(own.changes().is_empty());
    assert_eq!(own.snap.crc, 0xC1);
    assert_eq!(stat_i32(&own.snap, "Kills"), Some(5), "reverted");

    own.set_achieved("ACH_A", false, 0);
    own.set_achieved("ACH_A", true, 80);
    let sent = own.changes();
    let reverted = StoreReply {
        eresult: 1,
        crc: 0xC2,
        reverted: vec![(4, 0b1000)],
    };
    assert!(own.stored(&reverted, &sent).is_empty(), "unlock rejected");
    assert_eq!(achieved(&own.snap, "ACH_A"), Some((false, 0)));

    own.set_i32("Kills", 6);
    let sent = own.changes();
    let failed = StoreReply {
        eresult: 2,
        crc: 0,
        reverted: Vec::new(),
    };
    assert!(own.stored(&failed, &sent).is_empty());
    assert_eq!(own.changes(), sent, "kept for retry");
}

#[test]
fn callback_layouts() {
    let r = received_bytes(480, 1, 0x0110_0001_0000_0002);
    assert_eq!(r.len(), 20);
    assert_eq!(&r[8..12], &1i32.to_le_bytes());
    assert_eq!(&r[12..], &0x0110_0001_0000_0002u64.to_le_bytes());
    assert_eq!(stored_bytes(480, 2).len(), 12);
    let a = achievement_stored_bytes(480, &"x".repeat(200));
    assert_eq!(a.len(), 148);
    assert_eq!(a[8], 0, "not a group achievement");
    assert_eq!(&a[9..12], b"xxx");
    assert_eq!(a[9 + 127], 0, "name NUL-terminated");
    assert_eq!(&a[140..], &[0; 8]);
    let p = progress_bytes(480, "ACH_A", 3, 10);
    assert_eq!(&p[9..15], b"ACH_A\0");
    assert_eq!(&p[140..144], &3u32.to_le_bytes());
    assert_eq!(&p[144..], &10u32.to_le_bytes());
}

#[test]
fn wire_matches_daemon() {
    // Same bytes as the daemon tests.
    let body = [
        1, 0, 0, 0, 2, 0, 0, 0, 1, //
        1, 0, 0, 0, 3, 0, 0, 0, 2, 4, 0, 0, 0, 1, 0, 0, 0, b'K', //
        1, 0, 0, 0, 5, 0, 0, 0, 6, 7, 0, 0, 0, 1, //
        1, 0, 0, 0, b'A', 1, 0, 0, 0, b'B', 1, 0, 0, 0, b'C',
    ];
    let s = StatsSnapshot::parse(&body).unwrap();
    assert_eq!((s.eresult, s.crc, s.writes), (1, 2, true));
    assert_eq!(
        s.stats,
        vec![StatEntry {
            id: 3,
            kind: 2,
            value: 4,
            name: "K".into(),
        }]
    );
    let a = &s.achievements[0];
    assert_eq!((a.block, a.bit, a.unlock_time, a.hidden), (5, 6, 7, true));
    assert_eq!(
        (&*a.name, &*a.display_name, &*a.description),
        ("A", "B", "C")
    );
    assert_eq!(StatsSnapshot::parse(&body[..body.len() - 1]), None);
    assert_eq!(
        store_payload(9, true, &[(3, 4)]),
        [9, 0, 0, 0, 1, 1, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0]
    );
    assert_eq!(
        StoreReply::parse(&[1, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0]),
        Some(StoreReply {
            eresult: 1,
            crc: 2,
            reverted: vec![(3, 4)],
        })
    );
}

#[test]
fn no_daemon_is_closed() {
    assert!(!request_current(1, 1));
    assert!(!store(1, 1));
    assert!(snapshot_of(5).is_none());
    assert!(!set_achieved("ACH_A", true));
}
