use super::*;
use crate::iface::{object, vtable_of};
use aureliaworks_abi::slots;

fn slot_of(version: &str, pipe: i32, name: &str) -> (*mut Iface, Slot) {
    let obj = object(version, pipe, 1);
    let index = slots(version).unwrap().iter().position(|s| *s == name);
    (obj.cast(), vtable_of(obj)[index.expect(name)])
}

#[test]
fn browser_request_fails_instead_of_hanging() {
    type Create = extern "C" fn(*mut Iface, *const c_char, *const c_char) -> u64;
    for version in [
        "STEAMHTMLSURFACE_INTERFACE_VERSION_001",
        "STEAMHTMLSURFACE_INTERFACE_VERSION_005",
    ] {
        let pipe = state().create_pipe();
        let (this, init) = slot_of(version, pipe, "Init");
        // SAFETY: matching signatures.
        let init: extern "C" fn(*mut Iface) -> bool = unsafe { std::mem::transmute(init) };
        assert!(!init(this));
        let (_, create) = slot_of(version, pipe, "CreateBrowser");
        let create: Create = unsafe { std::mem::transmute(create) };
        let call = create(this, std::ptr::null(), std::ptr::null());
        assert_ne!(call, 0);
        assert_eq!(state().call_completed(pipe, call), Some(true));
        state().release_pipe(pipe);
    }
}

#[test]
fn timeline_says_no_recording() {
    type Exists = extern "C" fn(*mut Iface, u64) -> u64;
    let pipe = state().create_pipe();
    let (this, exists) = slot_of(
        "STEAMTIMELINE_INTERFACE_V004",
        pipe,
        "DoesEventRecordingExist",
    );
    let exists: Exists = unsafe { std::mem::transmute(exists) };
    let call = exists(this, 77);
    let mut out = [0xffu8; 12];
    let got = state().fetch_result(pipe, call, &mut out, cb::EVENT_RECORDING);
    assert_eq!(got, crate::state::Fetch::Copied { failed: false });
    assert_eq!(&out[..9], &[77, 0, 0, 0, 0, 0, 0, 0, 0]);
    state().release_pipe(pipe);
}

#[test]
fn video_url_callback_arrives() {
    let pipe = state().create_pipe();
    let (this, get) = slot_of("STEAMVIDEO_INTERFACE_V007", pipe, "GetVideoURL");
    let get: extern "C" fn(*mut Iface, u32) = unsafe { std::mem::transmute(get) };
    get(this, 480);
    let msg = state().next_callback(pipe).unwrap();
    assert_eq!(({ msg.callback }, { msg.param_size }), (cb::VIDEO_URL, 264));
    state().release_pipe(pipe);
}

#[test]
fn parental_settings_are_unlocked() {
    let version = "STEAMPARENTALSETTINGS_INTERFACE_VERSION001";
    for name in slots(version).unwrap() {
        let (this, f) = slot_of(version, 9100, name);
        let f: extern "C" fn(*mut Iface, u64) -> u64 = unsafe { std::mem::transmute(f) };
        assert_eq!(f(this, 0), 0, "{name}");
    }
}

#[test]
fn families_are_known_interfaces() {
    for f in FAMILIES {
        assert!(
            aureliaworks_abi::KNOWN_INTERFACES
                .iter()
                .any(|v| family(v) == *f),
            "{f}"
        );
    }
    assert!(!is_client_only("SteamParties002"));
    assert!(!is_client_only("SteamUser023"));
}
