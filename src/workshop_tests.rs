use super::*;
use crate::ipc::ugc_kind;

fn item() -> UgcItem {
    UgcItem {
        id: 42,
        result: 1,
        file_type: 0,
        creator_app: 480,
        consumer_app: 480,
        title: "T".repeat(200),
        description: "desc".into(),
        owner: 76_561_197_960_287_930,
        created: 10,
        updated: 20,
        visibility: 0,
        banned: false,
        accepted: true,
        tags: "Maps,PvP".into(),
        file: 999,
        preview_file: 5,
        file_name: "a.bin".into(),
        file_size: 1 << 40,
        preview_size: 3,
        url: "https://p".into(),
        votes_up: 7,
        votes_down: 2,
        score: 0.5,
        children: 1,
    }
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

fn text_at(b: &[u8], at: usize) -> &str {
    let end = b[at..].iter().position(|c| *c == 0).unwrap();
    std::str::from_utf8(&b[at..at + end]).unwrap()
}

#[test]
fn layouts_by_version() {
    let l = |v: &str| layout(v).map(|l| (l.query_completed, l.details, l.item_installed));
    assert_eq!(l("STEAMUGC_INTERFACE_VERSION004"), Some((24, 9764, 12)));
    assert_eq!(l("STEAMUGC_INTERFACE_VERSION010"), Some((24, 9764, 12)));
    assert_eq!(l("STEAMUGC_INTERFACE_VERSION012"), Some((280, 9764, 12)));
    assert_eq!(l("STEAMUGC_INTERFACE_VERSION018"), Some((280, 9764, 12)));
    assert_eq!(l("STEAMUGC_INTERFACE_VERSION020"), Some((280, 9772, 28)));
    assert_eq!(l("STEAMUGC_INTERFACE_VERSION021"), Some((280, 9772, 28)));
    for unknown in [
        "STEAMUGC_INTERFACE_VERSION003",
        "STEAMUGC_INTERFACE_VERSION011",
        "SteamUser021",
    ] {
        assert_eq!(l(unknown), None, "{unknown}");
    }
}

#[test]
fn details_match_probed_offsets() {
    let b = details_bytes(&item(), 9772);
    assert_eq!(b.len(), 9772);
    assert_eq!(u64_at(&b, 0), 42);
    assert_eq!(u32_at(&b, 8), 1);
    assert_eq!(u32_at(&b, 20), 480);
    assert_eq!(text_at(&b, 24).len(), 128, "title cut with NUL");
    assert_eq!(text_at(&b, 153), "desc");
    assert_eq!(u64_at(&b, 8156), 76_561_197_960_287_930);
    assert_eq!((u32_at(&b, 8164), u32_at(&b, 8168)), (10, 20));
    assert_eq!((b[8180], b[8181], b[8182]), (0, 1, 0));
    assert_eq!(text_at(&b, 8183), "Maps,PvP");
    assert_eq!((u64_at(&b, 9208), u64_at(&b, 9216)), (999, 5));
    assert_eq!(text_at(&b, 9224), "a.bin");
    assert_eq!(u32_at(&b, 9484), i32::MAX as u32, "size clamped");
    assert_eq!(text_at(&b, 9492), "https://p");
    assert_eq!((u32_at(&b, 9748), u32_at(&b, 9752)), (7, 2));
    assert_eq!(f32::from_bits(u32_at(&b, 9756)), 0.5);
    assert_eq!(u32_at(&b, 9760), 1);
    assert_eq!(u64_at(&b, 9764), 1 << 40);
    let old = details_bytes(&item(), 9764);
    assert_eq!(old, b[..9764], "older layout is a prefix");
}

#[test]
fn long_tags_set_truncated() {
    let mut it = item();
    it.tags = "x".repeat(2000);
    let b = details_bytes(&it, 9764);
    assert_eq!(b[8182], 1);
    assert_eq!(text_at(&b, 8183).len(), 1024);
}

#[test]
fn callback_bytes() {
    let page = UgcPage {
        total: 9,
        next_cursor: "c2".into(),
        items: vec![item(), item()],
    };
    let q = query_completed_bytes(7, 1, Some(&page), 280);
    assert_eq!((q.len(), u64_at(&q, 0), u32_at(&q, 8)), (280, 7, 1));
    assert_eq!((u32_at(&q, 12), u32_at(&q, 16), q[20]), (2, 9, 0));
    assert_eq!(text_at(&q, 21), "c2");
    let old = query_completed_bytes(7, 1, Some(&page), 24);
    assert_eq!(old[..21], q[..21]);
    assert_eq!(old[21..], [0, 0, 0], "padding, no cursor");
    let failed = query_completed_bytes(7, 3, None, 24);
    assert_eq!((u32_at(&failed, 8), u32_at(&failed, 12)), (3, 0));
    assert_eq!(
        subscribe_result_bytes(1, 42),
        [1, 0, 0, 0, 42, 0, 0, 0, 0, 0, 0, 0]
    );
    let dl = download_result_bytes(480, 42, 2);
    assert_eq!(
        (dl.len(), u32_at(&dl, 0), u64_at(&dl, 4), u32_at(&dl, 12)),
        (16, 480, 42, 2)
    );
    assert_eq!(item_installed_bytes(480, 42, 28).len(), 28);
    assert_eq!(item_installed_bytes(480, 42, 12)[4], 42);
}

#[test]
fn queries_edit_until_sent() {
    // Without a daemon nothing opens.
    assert_eq!(create(Spec::default()), INVALID_QUERY);
    let handle = {
        let mut q = queries();
        q.next += 1;
        let h = q.next;
        q.open.insert(
            h,
            Query {
                spec: Spec::default(),
                page: None,
            },
        );
        h
    };
    assert!(edit(handle, |s| s.search = "castle".into()));
    assert!(edit(handle, |s| s.tags.push("Maps".into())));
    assert_eq!(queries().open[&handle].spec.search, "castle");
    queries().open.get_mut(&handle).unwrap().page = Some(UgcPage {
        total: 1,
        next_cursor: String::new(),
        items: vec![item()],
    });
    assert!(!edit(handle, |_| {}), "sent queries are frozen");
    assert_eq!(result(handle, 0).map(|i| i.id), Some(42));
    assert_eq!(result(handle, 1), None);
    assert!(release(handle));
    assert!(!release(handle));
    assert_eq!(result(handle, 0), None);
}

#[test]
fn spec_payload_matches_daemon() {
    let spec = Spec {
        kind: ugc_kind::DETAILS,
        query_type: 3,
        page: 2,
        cursor: "c".into(),
        search: "s".into(),
        tags: vec!["t".into()],
        ids: vec![42],
    };
    let mut expected = vec![
        2, 3, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, b'c', 1, 0, 0, 0, b's',
    ];
    expected.extend_from_slice(&[1, 0, 0, 0, 1, 0, 0, 0, b't', 1, 0, 0, 0]);
    expected.extend_from_slice(&42u64.to_le_bytes());
    assert_eq!(spec.payload(), expected);
}

#[test]
fn wire_parsers() {
    // Same bytes as daemon tests.
    let state = [
        5, 5, 0, 0, 0, 0, 0, 0, 0, 6, 0, 0, 0, 2, 0, 0, 0, b'/', b'f', //
        1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert_eq!(
        UgcState::parse(&state),
        Some(UgcState {
            flags: 5,
            size: 5,
            timestamp: 6,
            folder: "/f".into(),
            downloaded: 1,
            total: 2,
        })
    );
    let mut ids = 2u32.to_le_bytes().to_vec();
    ids.extend_from_slice(&1u64.to_le_bytes());
    ids.extend_from_slice(&2u64.to_le_bytes());
    assert_eq!(ipc::parse_ids(&ids), Some(vec![1, 2]));
    assert_eq!(ipc::parse_ids(&ids[..ids.len() - 1]), None);
    assert_eq!(ipc::parse_ids(&u32::MAX.to_le_bytes()), None);
    let push = [70, 0xE0, 1, 0, 0, 42, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0];
    assert_eq!(
        ipc::Push::parse(&push),
        Some(ipc::Push::UgcDownloaded {
            app_id: 480,
            id: 42,
            result: 1,
        })
    );
}

#[test]
fn no_daemon_is_closed() {
    assert!(subscribed(1, 1).is_empty());
    assert_eq!(item_state(1, 1, 42), 0);
    assert!(state_of(1, 1, 42).is_none());
    assert!(!download(
        1,
        1,
        42,
        layout("STEAMUGC_INTERFACE_VERSION021").unwrap()
    ));
    // Unknown push target is ignored.
    downloaded(480, 4242, 1);
}
