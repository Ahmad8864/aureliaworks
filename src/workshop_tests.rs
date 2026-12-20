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
        metadata: String::new(),
        kv_tags: Vec::new(),
        previews: Vec::new(),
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
    assert_eq!(l("STEAMUGC_INTERFACE_VERSION001"), Some((24, 9764, 12)));
    assert_eq!(l("STEAMUGC_INTERFACE_VERSION004"), Some((24, 9764, 12)));
    assert_eq!(l("STEAMUGC_INTERFACE_VERSION010"), Some((24, 9764, 12)));
    assert_eq!(l("STEAMUGC_INTERFACE_VERSION011"), Some((280, 9764, 12)));
    assert_eq!(l("STEAMUGC_INTERFACE_VERSION012"), Some((280, 9764, 12)));
    assert_eq!(l("STEAMUGC_INTERFACE_VERSION018"), Some((280, 9764, 12)));
    assert_eq!(l("STEAMUGC_INTERFACE_VERSION019"), Some((280, 9772, 28)));
    assert_eq!(l("STEAMUGC_INTERFACE_VERSION020"), Some((280, 9772, 28)));
    assert_eq!(l("STEAMUGC_INTERFACE_VERSION021"), Some((280, 9772, 28)));
    for unknown in [
        "STEAMUGC_INTERFACE_VERSION000",
        "STEAMUGC_INTERFACE_VERSION022",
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
        excluded: vec!["x".into()],
        account: 5,
        list: 0,
    };
    let mut expected = vec![
        2, 3, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, b'c', 1, 0, 0, 0, b's',
    ];
    expected.extend_from_slice(&[1, 0, 0, 0, 1, 0, 0, 0, b't', 1, 0, 0, 0]);
    expected.extend_from_slice(&42u64.to_le_bytes());
    expected.extend_from_slice(&[1, 0, 0, 0, 1, 0, 0, 0, b'x', 5, 0, 0, 0, 0, 0, 0, 0]);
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

#[test]
fn publish_result_layouts() {
    assert_eq!(
        create_item_bytes(1, 0x0102_0304_0506_0708, true),
        [1, 0, 0, 0, 8, 7, 6, 5, 4, 3, 2, 1, 1, 0, 0, 0]
    );
    assert_eq!(
        submit_bytes(2, true, 9),
        [2, 0, 0, 0, 1, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0]
    );
}

#[test]
fn update_payload_matches_daemon() {
    let update = ItemUpdate {
        id: 5,
        title: Some("Hi".into()),
        tags: Some(vec!["Maps".into()]),
        content: Some("/m".into()),
        pairs: vec![("k".into(), "v".into())],
        previews: vec![PreviewChange {
            index: Some(3),
            kind: None,
            source: PreviewSource::Id("yt".into()),
        }],
        branch_max: Some("b".into()),
        ..ItemUpdate::default()
    };
    let mut expected = 5u64.to_le_bytes().to_vec();
    // No language, then the title.
    expected.extend_from_slice(&[0, 1, 2, 0, 0, 0, b'H', b'i']);
    // Description, metadata, note, visibility.
    expected.extend_from_slice(&[0; 4]);
    expected.extend_from_slice(&[1, 1, 0, 0, 0, 4, 0, 0, 0, b'M', b'a', b'p', b's']);
    // Admin tags, content, preview, clear.
    expected.extend_from_slice(&[0, 1, 2, 0, 0, 0, b'/', b'm', 0, 0]);
    expected.extend_from_slice(&[0; 4]);
    expected.extend_from_slice(&[1, 0, 0, 0, 1, 0, 0, 0, b'k', 1, 0, 0, 0, b'v']);
    expected.extend_from_slice(&[1, 0, 0, 0, 1, 3, 0, 0, 0, 0, 1, 2, 0, 0, 0, b'y', b't']);
    // Three empty lists, then branches.
    expected.extend_from_slice(&[0; 12]);
    expected.extend_from_slice(&[0, 1, 1, 0, 0, 0, b'b']);
    assert_eq!(update.payload(), expected);
}

#[test]
fn progress_reaches_submitted_updates_only() {
    let mut push = 77_001u64.to_le_bytes().to_vec();
    push.extend_from_slice(&3u32.to_le_bytes());
    push.extend_from_slice(&5u64.to_le_bytes());
    push.extend_from_slice(&9u64.to_le_bytes());
    let open = |handle, status| {
        let update = ItemUpdate {
            id: 77_001,
            progress: (status, 0, 0),
            ..ItemUpdate::default()
        };
        updates().open.insert(handle, update);
    };
    open(9_001, update_status::PREPARING_CONFIG);
    open(9_002, update_status::PREPARING_CONTENT);
    on_progress(&push);
    on_progress(&push[..10]);
    assert_eq!(progress(9_001), (update_status::PREPARING_CONFIG, 0, 0));
    assert_eq!(progress(9_002), (3, 5, 9));
}

#[test]
fn updates_need_a_daemon() {
    assert_eq!(start_update(42), INVALID_UPDATE);
    assert!(!edit_update(77, |_| {}));
    assert_eq!(progress(77), (update_status::INVALID, 0, 0));
    assert_eq!(submit(1, 1, 77, None), 0);
}

#[test]
fn item_golden_bytes_from_daemon() {
    // Daemon's `ugc_golden_bytes` item.
    let mut b = 1u32.to_le_bytes().to_vec();
    b.extend_from_slice(&[0, 0, 0, 0, 1, 0, 0, 0]);
    b.extend_from_slice(&42u64.to_le_bytes());
    b.extend_from_slice(&1i32.to_le_bytes());
    b.extend_from_slice(&[0; 12]);
    b.extend_from_slice(&[3, 0, 0, 0, b'M', b'a', b'p']);
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&[0; 8 + 12 + 2]);
    b.extend_from_slice(&[4, 0, 0, 0, b'M', b'a', b'p', b's']);
    b.extend_from_slice(&999u64.to_le_bytes());
    b.extend_from_slice(&[0; 8 + 4 + 16 + 4 + 8]);
    b.extend_from_slice(&0.5f32.to_bits().to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&[7, 0, 0, 0]);
    b.extend_from_slice(b"{\"v\":2}");
    b.extend_from_slice(&[1, 0, 0, 0, 4, 0, 0, 0, b'm', b'o', b'd', b'e']);
    b.extend_from_slice(&[3, 0, 0, 0, b'c', b't', b'f', 1, 0, 0, 0, 11, 0, 0, 0]);
    b.extend_from_slice(b"dQw4w9WgXcQ");
    b.extend_from_slice(&[0, 0, 0, 0, 1, 0, 0, 0]);
    let page = UgcPage::parse(&b).unwrap();
    let item = &page.items[0];
    assert_eq!((item.id, item.title.as_str(), item.file), (42, "Map", 999));
    assert_eq!(item.metadata, "{\"v\":2}");
    assert_eq!(item.kv_tags, vec![("mode".into(), "ctf".into())]);
    assert_eq!(
        item.previews,
        vec![crate::ipc::UgcPreview {
            url: "dQw4w9WgXcQ".into(),
            file_name: String::new(),
            kind: 1,
        }]
    );
    assert_eq!(UgcPage::parse(&b[..b.len() - 1]), None);
}
