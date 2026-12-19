use super::*;

fn entry(steam_id: u64, relationship: u32) -> FriendEntry {
    FriendEntry {
        steam_id,
        relationship,
        state: 1,
        game_app_id: 0,
        name: format!("f{steam_id}"),
    }
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn flags_select_relationships() {
    let list = Friends {
        name: "me".into(),
        state: 1,
        entries: vec![
            entry(1, 3),
            entry(2, 2),
            entry(3, 3),
            entry(4, 5),
            entry(5, 0),
            // A group, also relationship 3.
            entry(103_582_791_429_521_408, 3),
        ],
    };
    let ids = |flags| {
        matching(&list, flags)
            .iter()
            .map(|e| e.steam_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(flag::IMMEDIATE), vec![1, 3]);
    assert_eq!(ids(flag::FRIENDSHIP_REQUESTED), vec![2]);
    assert_eq!(ids(flag::IMMEDIATE | flag::IGNORED), vec![1, 3, 4]);
    assert_eq!(ids(0xFFFF), vec![1, 2, 3, 4]);
    assert!(ids(0).is_empty());
}

#[test]
fn presence_rules() {
    let mut own = Vec::new();
    assert!(apply_presence(&mut own, "status", "Menu"));
    assert!(apply_presence(&mut own, "status", "Match"));
    assert_eq!(own, pairs(&[("status", "Match")]));
    assert!(apply_presence(&mut own, "status", ""), "empty deletes");
    assert!(own.is_empty());
    assert!(!apply_presence(&mut own, "", "x"));
    assert!(!apply_presence(&mut own, &"k".repeat(KEY_LEN), "x"));
    assert!(apply_presence(&mut own, &"k".repeat(KEY_LEN - 1), "x"));
    assert!(!apply_presence(&mut own, "v", &"x".repeat(VALUE_LEN)));
    own.clear();
    for i in 0..MAX_KEYS {
        assert!(apply_presence(&mut own, &format!("k{i}"), "x"));
    }
    assert!(!apply_presence(&mut own, "one_more", "x"));
    assert!(
        apply_presence(&mut own, "k0", "changed"),
        "updates still fit"
    );
}

#[test]
fn overlay_targets() {
    assert_eq!(
        overlay_url("steamid", Some(7), 480).as_deref(),
        Some("https://steamcommunity.com/profiles/7")
    );
    assert_eq!(
        overlay_url("Achievements", Some(7), 480).as_deref(),
        Some("https://steamcommunity.com/profiles/7/stats/480/achievements")
    );
    assert_eq!(
        overlay_url("officialgamegroup", None, 480).as_deref(),
        Some("https://steamcommunity.com/games/480")
    );
    assert_eq!(overlay_url("friends", None, 480), None);
    assert_eq!(overlay_url("chat", Some(7), 480), None);
    assert_eq!(store_url(480), "https://store.steampowered.com/app/480");
}

#[test]
fn game_info_layout() {
    let info = game_info(480);
    assert_eq!(&info[..8], &480u64.to_le_bytes());
    assert!(info[8..].iter().all(|&b| b == 0));
}

#[test]
fn no_daemon_fails_closed() {
    let none: *mut Iface = std::ptr::null_mut();
    let name = unsafe { std::ffi::CStr::from_ptr(get_persona_name(none)) };
    assert!(name.is_empty());
    assert_eq!(get_friend_count(none, 0xFFFF), 0);
    assert_eq!(get_friend_by_index(none, 0, 0xFFFF), SteamIdRet::default());
    assert!(!has_friend(none, 1, 0xFFFF));
    assert!(!set_rich_presence(none, c"status".as_ptr(), c"x".as_ptr()));
    let mut info = [0xAAu8; 24];
    assert!(!get_friend_game_played(none, 1, info.as_mut_ptr().cast()));
    assert_eq!(info, [0xAA; 24]);
    let value =
        unsafe { std::ffi::CStr::from_ptr(get_friend_rich_presence(none, 1, c"status".as_ptr())) };
    assert!(value.is_empty());
}

#[test]
fn slots_by_version() {
    assert!(method("SteamFriends001", "GetFriendCount").is_none());
    assert!(method("SteamFriends004", "GetFriendGamePlayed").is_none());
    assert!(method("SteamFriends005", "GetFriendGamePlayed").is_some());
    assert!(method("SteamFriends017", "SetRichPresence").is_some());
    assert!(method("SteamFriends017", "GetSmallFriendAvatar").is_some());
    assert!(method("SteamFriends017", "GetFriendAvatar").is_none());
}

#[test]
fn transient_strings_stay_valid() {
    let first = transient("hello");
    for i in 0..TRANSIENT_KEEP / 2 {
        transient(&i.to_string());
    }
    assert_eq!(unsafe { std::ffi::CStr::from_ptr(first) }, c"hello");
}

#[test]
fn persona_and_overlay_layouts() {
    let p = persona_change(7, 0x4002);
    assert_eq!(&p[..8], &7u64.to_le_bytes());
    assert_eq!(&p[8..], &0x4002u32.to_le_bytes());
    let o = overlay_activated(true, 480);
    assert_eq!(o, [1, 0, 0, 0, 0xE0, 1, 0, 0, 0, 0, 0, 0]);
    assert_eq!(overlay_activated(false, 480)[0], 0);
}

#[test]
fn persona_push_posts_callback() {
    let pipe = state().create_pipe();
    state().connect_user(pipe);
    note_target(pipe, 1);
    let mut body = 9u64.to_le_bytes().to_vec();
    body.extend_from_slice(&1u32.to_le_bytes());
    on_push(push::PERSONA_CHANGE, &body);
    on_push(push::PERSONA_CHANGE, &body[..4]);
    let msg = state().next_callback(pipe).unwrap();
    assert_eq!({ msg.callback }, PERSONA_CHANGE);
    // SAFETY: queue keeps the buffer.
    let data = unsafe { std::slice::from_raw_parts(msg.param, 12) };
    assert_eq!(data, persona_change(9, 1));
    state().free_last_callback(pipe);
    assert!(state().next_callback(pipe).is_none());
    // Rich presence needs a daemon.
    on_push(push::RICH_PRESENCE, &body);
    assert!(state().next_callback(pipe).is_none());
    state().release_pipe(pipe);
}
