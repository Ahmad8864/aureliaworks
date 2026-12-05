use super::*;

#[test]
fn no_daemon_fails_closed() {
    let this = std::ptr::null_mut();
    assert!(!is_subscribed(this));
    assert!(!is_subscribed_app(this, 480));
    assert!(!is_dlc_installed(this, 1001));
    assert_eq!(dlc_count(this), 0);
    let mut app = 5u32;
    let mut available = true;
    let mut name = [b'x' as c_char; 4];
    assert!(!dlc_data_by_index(
        this,
        0,
        &mut app,
        &mut available,
        name.as_mut_ptr(),
        4
    ));
    assert_eq!((app, available, name[0]), (5, true, b'x' as c_char));
    // SAFETY: interned strings are C strings.
    let lang = unsafe { std::ffi::CStr::from_ptr(current_game_language(this)) };
    assert!(lang.is_empty());
    assert_eq!(app_install_dir(this, 480, name.as_mut_ptr(), 4), 0);
    assert_eq!(app_build_id(this), 0);
    let mut beta = [b'x' as c_char; 8];
    assert!(!current_beta_name(this, beta.as_mut_ptr(), 8));
    assert_eq!(beta[0], 0, "empty when unknown");
    let mut buf = [0u8; 256];
    let mut at = [9u32; 4];
    let [a, b, c, d] = &mut at;
    let n = ownership_ticket_data(this, 480, buf.as_mut_ptr().cast(), 256, a, b, c, d);
    assert_eq!((n, at), (0, [9; 4]));
}

#[test]
fn new_calls_fail_closed_without_daemon() {
    let this = std::ptr::null_mut();
    assert!(!subscribed_from_family_sharing(this));
    assert_eq!(earliest_purchase(this, 480), 0);
    let (mut a, mut b) = (7u32, 7u32);
    assert!(!timed_trial(this, &mut a, &mut b));
    assert_eq!((a, b), (0, 0));
    let (mut done, mut total) = (7u64, 7u64);
    assert!(!dlc_download_progress(this, 1001, &mut done, &mut total));
    assert_eq!((done, total), (0, 0));
    assert!(!mark_content_corrupt(this, true));
    let mut depots = [9u32; 4];
    assert_eq!(installed_depots(this, 480, depots.as_mut_ptr(), 4), 0);
    assert_eq!(installed_depots_005(this, depots.as_mut_ptr(), 4), 0);
    assert_eq!(depots, [9; 4]);
    let (mut avail, mut private) = (7, 7);
    assert_eq!(num_betas(this, &mut avail, &mut private), 0);
    assert_eq!((avail, private), (0, 0));
    let mut name = [b'x' as c_char; 8];
    let none = std::ptr::null_mut();
    assert!(!beta_info_009(
        this,
        0,
        none,
        none,
        name.as_mut_ptr(),
        8,
        std::ptr::null_mut(),
        0,
        none
    ));
    assert!(!set_active_beta(this, c"public".as_ptr()));
    assert!(!set_active_beta(this, std::ptr::null()));
    // SAFETY: returns a static C string.
    let param = unsafe { CStr::from_ptr(launch_query_param(this, c"k".as_ptr())) };
    assert!(param.is_empty());
}

#[test]
fn proof_key_failures_match_layouts() {
    let new = proof_key_failure(480);
    assert_eq!(new.len(), 252);
    assert_eq!(new[..12], [2, 0, 0, 0, 0xE0, 1, 0, 0, 0, 0, 0, 0]);
    let old = proof_key_failure_old(480);
    assert_eq!(old.len(), 248);
    assert_eq!(old[..8], [2, 0, 0, 0, 0xE0, 1, 0, 0]);
}

#[test]
fn file_details_hash_and_missing() {
    let dir = std::env::temp_dir().join(format!("aw-file-details-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("data.pak");
    std::fs::write(&file, b"abc").unwrap();
    let out = file_details(&file);
    assert_eq!(out.len(), 36);
    assert_eq!(out[..4], 1i32.to_le_bytes());
    assert_eq!(out[4..12], 3u64.to_le_bytes());
    // SHA-1 of "abc", FIPS 180 example.
    assert_eq!(
        out[12..32],
        [
            0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e, 0x25, 0x71, 0x78, 0x50,
            0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d
        ]
    );
    assert_eq!(out[32..], [0; 4]);
    assert_eq!(file_details(&dir.join("gone"))[..4], 9i32.to_le_bytes());
    assert_eq!(file_details(&dir)[..4], 9i32.to_le_bytes(), "folder");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn version_picks_overloads() {
    let v8 = method("STEAMAPPS_INTERFACE_VERSION008", "GetBetaInfo");
    let v9 = method("STEAMAPPS_INTERFACE_VERSION009", "GetBetaInfo");
    assert_eq!(v8, Some(beta_info_008 as Slot));
    assert_eq!(v9, Some(beta_info_009 as Slot));
    let d5 = method("STEAMAPPS_INTERFACE_VERSION005", "GetInstalledDepots");
    let d6 = method("STEAMAPPS_INTERFACE_VERSION006", "GetInstalledDepots");
    assert_eq!(d5, Some(installed_depots_005 as Slot));
    assert_eq!(d6, Some(installed_depots as Slot));
}
