use super::*;

/// Daemon golden bytes: one state.
const STATE: [u8; 50] = [
    1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    1, 0, 0, 0, 1, 0, 0, 0, b'k', 1, 0, 0, 0, b'v', 0, 0, 0, 0,
];

/// Serializes tests using the pipe.
pub static PIPE_LOCK: Mutex<()> = Mutex::new(());

fn drain(pipe: HSteamPipe) -> Vec<(i32, Vec<u8>)> {
    let mut out = Vec::new();
    loop {
        let next = state().next_callback(pipe);
        let Some(msg) = next else { break };
        let len = usize::try_from(msg.param_size).unwrap();
        // SAFETY: queue keeps the buffer.
        let bytes = unsafe { std::slice::from_raw_parts(msg.param, len) }.to_vec();
        out.push((msg.callback, bytes));
        state().free_last_callback(pipe);
    }
    out
}

#[test]
fn reads_daemon_state() {
    let lobby = read_lobby(&mut Fields::new(&STATE)).unwrap();
    assert_eq!((lobby.id, lobby.owner, lobby.max_members), (1, 2, 3));
    assert_eq!(lobby.data, vec![("k".to_string(), "v".to_string())]);
    assert!(read_lobby(&mut Fields::new(&STATE[..20])).is_none());
}

#[test]
fn callback_layouts() {
    let d = data_update(1, 2, true);
    assert_eq!(
        (&d[..8], &d[8..16], d[16]),
        (&1u64.to_le_bytes()[..], &2u64.to_le_bytes()[..], 1)
    );
    let u = chat_update(1, 9, MEMBER_LEFT);
    assert_eq!(&u[24..], &2u32.to_le_bytes());
    assert_eq!(&u[16..24], &9u64.to_le_bytes());
    let m = chat_msg(1, 9, 3);
    assert_eq!((m[16], &m[20..]), (1, &3u32.to_le_bytes()[..]));
    let e = lobby_enter(7, 1);
    assert_eq!(
        (&e[..8], &e[16..]),
        (&7u64.to_le_bytes()[..], &1i32.to_le_bytes()[..])
    );
    assert_eq!(&lobby_created(1, 7)[4..], &7u64.to_le_bytes());
}

#[test]
fn pushes_update_state_and_post_callbacks() {
    let _lock = PIPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let pipe = state().create_pipe();
    state().connect_user(pipe);
    note_pipe(pipe);
    // Null-interface calls keep the pipe.
    request_data(0, 0, 1);
    on_push(push::DATA, &STATE);
    assert_eq!(data(1, "k").as_deref(), Some("v"));
    let mut joined = 1u64.to_le_bytes().to_vec();
    joined.extend_from_slice(&9u64.to_le_bytes());
    put_blob(&mut joined, b"Nine");
    on_push(push::JOINED, &joined);
    assert!(lobby(1).unwrap().members.iter().any(|m| m.steam_id == 9));
    let mut chat = 1u64.to_le_bytes().to_vec();
    chat.extend_from_slice(&9u64.to_le_bytes());
    chat.extend_from_slice(b"gg");
    on_push(push::CHAT, &chat);
    assert_eq!(chat_entry(1, 0), Some((9, b"gg".to_vec())));
    on_push(push::LEFT, &joined[..16]);
    assert!(!lobby(1).unwrap().members.iter().any(|m| m.steam_id == 9));
    // Data push keeps chat history.
    on_push(push::DATA, &STATE);
    assert!(chat_entry(1, 0).is_some());
    let ids: Vec<i32> = drain(pipe).into_iter().map(|(id, _)| id).collect();
    assert_eq!(
        ids,
        [
            cb::DATA_UPDATE,
            cb::CHAT_UPDATE,
            cb::CHAT_MSG,
            cb::CHAT_UPDATE,
            cb::DATA_UPDATE
        ]
    );
    // Not joined: no members exposed.
    assert_eq!(member_count(1), 0);
    on_push(push::CHAT, &[1, 2]);
    on_push(99, &[]);
    state().release_pipe(pipe);
}

#[test]
fn edits_need_membership_and_ownership() {
    assert!(!edit_lobby(1, 1, 424242, |_| {}));
    set_member_data(1, 1, 424242, "k", "v");
    assert!(member_data(424242, 0, "k").is_none());
}

#[test]
fn metadata_set_and_delete() {
    let mut meta = Vec::new();
    set(&mut meta, "a", Some("1"));
    set(&mut meta, "a", Some("2"));
    set(&mut meta, "b", Some("3"));
    set(&mut meta, "a", None);
    set(&mut meta, "zz", None);
    assert_eq!(meta, vec![("b".to_string(), "3".to_string())]);
}

#[test]
fn handed_out_strings_live_on() {
    let p = hand_out("lobby name");
    for i in 0..10 {
        hand_out(&i.to_string());
    }
    // SAFETY: still in the ring.
    let s = unsafe { std::ffi::CStr::from_ptr(p) };
    assert_eq!(s.to_str().unwrap(), "lobby name");
}

#[test]
fn filters_reset_after_request() {
    let _lock = PIPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    add_filter("mode", "ctf", 0, filter::STRING);
    set_result_count(5);
    let call = request_list(0, 0);
    assert_eq!(call, API_CALL_INVALID);
    assert!(lobbies().filters.is_empty());
}

#[test]
fn game_server_is_announced_once() {
    let _lock = PIPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let pipe = state().create_pipe();
    state().connect_user(pipe);
    note_pipe(pipe);
    let mut body = 7001u64.to_le_bytes().to_vec();
    body.extend_from_slice(&90u64.to_le_bytes());
    body.extend_from_slice(&0x7F00_0001u32.to_le_bytes());
    body.extend_from_slice(&27015u32.to_le_bytes());
    assert_eq!(game_server(7001), None);
    on_push(push::GAME_SERVER, &body);
    on_push(push::GAME_SERVER, &body);
    let server = GameServer {
        steam_id: 90,
        ip: 0x7F00_0001,
        port: 27015,
    };
    assert_eq!(game_server(7001), Some(server));
    let posted = drain(pipe);
    assert_eq!(posted, [(cb::GAME_CREATED, game_created(7001, server))]);
    let bytes = &posted[0].1;
    assert_eq!(bytes.len(), 24);
    assert_eq!(&bytes[8..16], &90u64.to_le_bytes());
    assert_eq!(&bytes[20..22], &27015u16.to_le_bytes());
}

#[test]
fn only_owners_change_ownership() {
    assert!(!set_owner(0, 0, 7002, 5));
    assert!(!link(0, 0, 7002, 5));
}
