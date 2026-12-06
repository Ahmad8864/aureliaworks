use super::*;

#[test]
fn u64_after_u32_follows_the_pack() {
    let b = Packed::new().u32(1).u64(2).bool(true).finish();
    let (at, len) = if cfg!(windows) { (8, 24) } else { (4, 16) };
    assert_eq!(b.len(), len);
    assert_eq!(b[at..at + 8], 2u64.to_le_bytes());
    assert_eq!(b[at + 8], 1);
}

#[test]
fn steam_id_adds_no_padding() {
    let b = Packed::new().u64(7).i32(1).steam_id(9).finish();
    assert_eq!(b[12..20], 9u64.to_le_bytes());
    assert_eq!(b.len(), by_os(20, 24));
}

#[test]
fn small_fields_pad_to_four() {
    let b = Packed::new().bool(true).u32(5).finish();
    assert_eq!(b, [1, 0, 0, 0, 5, 0, 0, 0]);
}

#[test]
fn byte_arrays_are_cut_and_padded() {
    let b = Packed::new().bytes(b"abcdef", 4).bytes(b"x", 3).finish();
    assert_eq!(b, *b"abcdx\0\0");
}
