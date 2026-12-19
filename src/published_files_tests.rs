use super::*;
use crate::pack::by_os;

fn item(id: u64) -> UgcItem {
    UgcItem {
        id,
        result: 1,
        title: "Map".into(),
        file: 70,
        owner: 99,
        url: "https://x".into(),
        file_type: 4,
        accepted: true,
        score: 0.5,
        votes_up: 3,
        votes_down: 1,
        ..UgcItem::default()
    }
}

#[test]
fn item_puts_only_set_fields() {
    let item = Item {
        file: Some("a".into()),
        tags: Some(vec!["t".into()]),
        file_type: 2,
        consumer_app: 480,
        ..Item::default()
    };
    let mut out = Vec::new();
    item.put(&mut out);
    let want = [
        33, 2, 0, 0, 0, 224, 1, 0, 0, 1, 0, 0, 0, b'a', 1, 0, 0, 0, 1, 0, 0, 0, b't',
    ];
    assert_eq!(out, want);
}

/// Offsets from the header probe.
#[test]
#[cfg(not(windows))]
fn details_layout() {
    let d = details_bytes(1, 5, &item(5));
    assert_eq!(d.len(), 9748);
    assert_eq!(&d[4..12], &5u64.to_le_bytes());
    assert_eq!(&d[20..23], b"Map");
    assert_eq!(&d[8152..8160], &70u64.to_le_bytes());
    assert_eq!(&d[8168..8176], &99u64.to_le_bytes());
    assert_eq!(&d[9484..9493], b"https://x");
    assert_eq!((d[9740], d[9744]), (4, 1));
}

#[test]
fn listing_layouts() {
    let items = [item(5), item(6)];
    let plain = listing_bytes(Listing::Plain(1312), 1, 9, &items);
    assert_eq!(plain.len(), by_os(412, 416));
    let ids = by_os(12, 16);
    assert_eq!((plain[4], plain[8]), (2, 9));
    assert_eq!((plain[ids], plain[ids + 8]), (5, 6));
    let subs = listing_bytes(Listing::Subscribed, 1, 2, &items);
    assert_eq!(subs.len(), by_os(612, 616));
    let shop = Listing::Workshop { app: 480, start: 3 };
    let files = listing_bytes(shop, 1, 2, &items);
    assert_eq!(files.len(), by_os(620, 624));
    let scores = ids + 400;
    assert_eq!(&files[scores..scores + 4], &0.5f32.to_le_bytes());
    assert_eq!(&files[scores + 200..][..4], &480u32.to_le_bytes());
    assert_eq!(files[scores + 204], 3);
    let many: Vec<_> = (0..60).map(item).collect();
    assert_eq!(listing_bytes(shop, 1, 60, &many)[4], 50);
}

#[test]
fn vote_layouts() {
    let votes = votes_bytes(1, 5, &item(5));
    assert_eq!(votes.len(), by_os(28, 32));
    let at = by_os(12, 16);
    assert_eq!((votes[at], votes[at + 4], votes[at + 8]), (3, 1, 0));
    let vote = |body: &[u8]| user_vote_bytes(1, 5, body)[at];
    assert_eq!(
        (vote(&[1, 0]), vote(&[0, 1]), vote(&[0, 0]), vote(&[])),
        (1, 2, 0, 0)
    );
}

#[test]
fn every_tabled_method_is_served() {
    // By-value struct and server calls.
    let skipped = [
        "UpdatePublishedFile",
        "GetFileListFromServer",
        "FileFetch",
        "FilePersist",
        "SynchronizeToClient",
        "SynchronizeToServer",
        "ResetFileRequestState",
    ];
    for n in 3..=16 {
        let version = format!("STEAMREMOTESTORAGE_INTERFACE_VERSION{n:03}");
        for name in aureliaworks_abi::slots(&version).unwrap() {
            let served = crate::remote_storage::method(&version, name).is_some();
            assert_eq!(served, !skipped.contains(name), "{version} {name}");
        }
    }
}

#[test]
fn offline_calls_finish_failed() {
    let pipe = state().create_pipe();
    let obj = crate::iface::object("STEAMREMOTESTORAGE_INTERFACE_VERSION014", pipe, 0);
    let this = obj.cast::<Iface>();
    for call in [
        file_details(this, 5),
        user_published(this, 0),
        workshop_files(this, 4, 0, 50, 0, std::ptr::null(), std::ptr::null()),
        commit_update(this, 1),
        set_vote(this, 5, true),
        files_by_action(this, 0, 0),
    ] {
        assert_ne!(call, API_CALL_INVALID);
        assert_eq!(state().call_completed(pipe, call), Some(true));
    }
    assert_eq!(create_update(this, 5), INVALID_UPDATE);
    assert!(!update_title(this, 1, c"t".as_ptr()));
    state().release_pipe(pipe);
}
