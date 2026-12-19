use super::*;

fn put_properties(out: &mut Vec<u8>, pairs: &[(&str, &str)]) {
    out.extend(u32::try_from(pairs.len()).unwrap().to_le_bytes());
    for (key, value) in pairs {
        put_blob(out, key.as_bytes());
        put_blob(out, value.as_bytes());
    }
}

/// Daemon answer: one item, one definition.
fn answer(id: u64, quantity: u32) -> Vec<u8> {
    let mut out = 1u32.to_le_bytes().to_vec();
    out.extend(id.to_le_bytes());
    out.extend(70i32.to_le_bytes());
    out.extend(quantity.to_le_bytes());
    out.extend(1u32.to_le_bytes());
    put_properties(&mut out, &[("itemid", "9"), ("level", "2")]);
    out.extend(1u32.to_le_bytes());
    put_properties(
        &mut out,
        &[
            ("itemdefid", "70"),
            ("name", "Hat"),
            ("price", "1;USD99,EUR89"),
        ],
    );
    out
}

fn posted(pipe: HSteamPipe) -> Vec<(i32, Vec<u8>)> {
    let mut st = state();
    let mut out = Vec::new();
    while let Some(msg) = st.next_callback(pipe) {
        let len = usize::try_from({ msg.param_size }).unwrap();
        // SAFETY: valid until freed.
        let data = unsafe { std::slice::from_raw_parts(msg.param, len) }.to_vec();
        out.push((msg.callback, data));
        st.free_last_callback(pipe);
    }
    out
}

fn pipe() -> HSteamPipe {
    let mut st = state();
    let pipe = st.create_pipe();
    st.connect_user(pipe);
    pipe
}

#[test]
fn results_are_filled_once_and_read() {
    let this = std::ptr::null_mut();
    let pipe = pipe();
    let handle = inventory().new_result();
    assert_eq!(result_status(this, handle), result::PENDING);
    let mut size = 0u32;
    assert!(!result_items(this, handle, std::ptr::null_mut(), &mut size));

    finish(pipe, handle, &Wanted::All, result::OK, &answer(9, 3));
    let ready = |h: i32, status: i32| (cb::RESULT_READY, ready_bytes(h, status));
    let full = (cb::FULL_UPDATE, handle.to_le_bytes().to_vec());
    assert_eq!(posted(pipe), [full, ready(handle, 1)]);
    assert_eq!(result_status(this, handle), result::OK);
    assert!(result_timestamp(this, handle) > 0);

    assert!(result_items(this, handle, std::ptr::null_mut(), &mut size));
    assert_eq!(size, 1);
    let mut items = [Details {
        id: 0,
        definition: 0,
        quantity: 0,
        flags: 0,
    }];
    assert!(result_items(this, handle, items.as_mut_ptr(), &mut size));
    let [item] = items;
    assert_eq!(size_of::<Details>(), 16);
    assert_eq!(({ item.id }, { item.definition }), (9, 70));
    assert_eq!(({ item.quantity }, { item.flags }), (3, 1));
    size = 0;
    assert!(!result_items(this, handle, items.as_mut_ptr(), &mut size));
    assert_eq!(size, 1, "size it needs");

    let read = |name: &std::ffi::CStr, room: u32| {
        let mut buf = [0 as c_char; 32];
        let mut size = room;
        let ok = result_item_property(this, handle, 0, name.as_ptr(), buf.as_mut_ptr(), &mut size);
        // SAFETY: zeroed, longer than any text.
        let text = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) };
        (ok, text.to_str().unwrap().to_string(), size)
    };
    assert_eq!(read(c"level", 32), (true, "2".into(), 2));
    assert_eq!(read(c"name", 32), (true, "Hat".into(), 4));
    assert_eq!(read(c"name", 3), (false, "Ha".into(), 4));
    assert_eq!(read(c"", 32), (true, "itemid,level".into(), 13));
    assert!(!read(c"missing", 32).0);

    // Unchanged inventories are no news.
    let again = inventory().new_result();
    finish(pipe, again, &Wanted::All, result::OK, &answer(9, 3));
    assert_eq!(posted(pipe), [ready(again, 1)]);

    let one = inventory().new_result();
    let other = Wanted::Only(vec![1]);
    finish(pipe, one, &other, result::OK, &answer(9, 3));
    assert!(result_items(this, one, std::ptr::null_mut(), &mut size));
    assert_eq!(size, 0);

    posted(pipe);
    destroy(this, handle);
    assert_eq!(result_status(this, handle), result::INVALID_PARAM);
    finish(pipe, handle, &Wanted::Changed, result::OK, &answer(9, 3));
    assert!(posted(pipe).is_empty(), "destroyed while pending");
}

#[test]
fn offline_and_bad_calls_still_answer() {
    let pipe = pipe();
    let this: *mut Iface = iface::object("STEAMINVENTORY_INTERFACE_V003", pipe, 1).cast();
    let mut handle = 0;
    assert!(all_items(this, &mut handle));
    assert_eq!(posted(pipe), [(cb::RESULT_READY, ready_bytes(handle, 3))]);
    assert!(exchange(
        this,
        &mut handle,
        std::ptr::null(),
        std::ptr::null(),
        0,
        std::ptr::null(),
        std::ptr::null(),
        0
    ));
    assert_eq!(result_status(this, handle), result::INVALID_PARAM);
    assert!(generate(
        this,
        &mut handle,
        std::ptr::null(),
        std::ptr::null(),
        0
    ));
    assert_eq!(result_status(this, handle), result::ACCESS_DENIED);
    posted(pipe);
    assert!(all_items(this, std::ptr::null_mut()));
    assert!(posted(pipe).is_empty(), "no handle, no callback");
}

#[test]
fn updates_collect_changes() {
    let this = std::ptr::null_mut();
    let handle = start_update(this);
    assert!(set_int(this, handle, 9, c"level".as_ptr(), -4));
    assert!(remove_property(this, handle, 9, c"old".as_ptr()));
    assert!(!set_bool(this, handle, 9, c"".as_ptr(), true));
    assert!(!set_float(this, handle + 1000, 9, c"x".as_ptr(), 1.0));
    let (count, body) = inventory().updates.get(&handle).cloned().unwrap();
    assert_eq!(count, 2);
    let mut f = Fields::new(&body);
    assert_eq!((f.u64(), f.blob()), (Some(9), Some(&b"level"[..])));
    assert_eq!((f.u8(), f.u64()), (Some(3), Some((-4i64).cast_unsigned())));
    assert_eq!((f.u64(), f.blob()), (Some(9), Some(&b"old"[..])));
    assert_eq!((f.u8(), f.rest()), (Some(0), &[][..]));
}

#[test]
fn prices_need_the_users_currency() {
    let price = "1;USD99,EUR89";
    assert_eq!(price_in(price, "EUR"), Some(89));
    assert_eq!(price_in(price, "USD"), Some(99));
    assert_eq!(price_in(price, "JPY"), None);
    assert_eq!(price_in("1;VLV100", "USD"), Some(100));
    assert_eq!(price_in("1;VLV100", "EUR"), None);
    assert_eq!(price_in("", "USD"), None);
}

#[test]
fn texts_prefer_the_games_language() {
    let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
    let hat = vec![
        pair("name", "Hat"),
        pair("name_german", "Hut"),
        pair("description_english", "A hat"),
    ];
    assert_eq!(localized(&hat, "name", "german"), Some("Hut"));
    assert_eq!(localized(&hat, "name", "french"), Some("Hat"));
    assert_eq!(localized(&hat, "description", "french"), Some("A hat"));
    assert_eq!(localized(&hat, "NAME", "french"), Some("Hat"));
}

#[test]
fn every_inventory_method_is_served() {
    for v in 1..=3 {
        let version = format!("STEAMINVENTORY_INTERFACE_V{v:03}");
        for name in aureliaworks_abi::slots(&version).unwrap() {
            assert!(method(&version, name).is_some(), "{version}::{name}");
        }
    }
}

#[test]
fn callback_sizes() {
    let by_os = crate::pack::by_os;
    assert_eq!(eligible_bytes(1, 7, 2).len(), 20);
    assert_eq!(purchase_bytes(1, 7, 2).len(), by_os(20, 24));
    assert_eq!(prices_bytes(1, "EUR"), *b"\x01\0\0\0EUR\0");
}
