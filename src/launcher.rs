//! Requests a launcher shows instead.
//!
//! See `docs/launcher-events.md`.

use std::ffi::{c_char, c_int};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use aureliaworks_abi::{HSteamPipe, HSteamUser, Slot};

use crate::friends::{OVERLAY_ACTIVATED, overlay_activated};
use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user};
use crate::ipc::{self, Fields, put_blob};
use crate::licensing;
use crate::pack::Packed;
use crate::state::state;

/// Callback ids, probe-checked.
pub mod cb {
    pub const TEXT_DISMISSED: i32 = 714;
    pub const KEYBOARD_DISMISSED: i32 = 738;
}

/// IPC command and push kind.
pub const LAUNCHER: u8 = 202;

/// What a launcher answered.
mod answer {
    pub const OVERLAY_ENABLED: u8 = 1;
    pub const OVERLAY_SHOWN: u8 = 2;
    pub const TEXT_INPUT: u8 = 3;
    pub const KEYBOARD_CLOSED: u8 = 4;
}

/// Named event with typed fields.
pub struct Event {
    name: &'static str,
    count: u32,
    fields: Vec<u8>,
}

impl Event {
    pub fn new(name: &'static str) -> Self {
        Self {
            name,
            count: 0,
            fields: Vec::new(),
        }
    }

    fn field(mut self, key: &str, kind: u8) -> Self {
        put_blob(&mut self.fields, key.as_bytes());
        self.fields.push(kind);
        self.count += 1;
        self
    }

    pub fn text(self, key: &str, value: &str) -> Self {
        let mut out = self.field(key, 0);
        put_blob(&mut out.fields, value.as_bytes());
        out
    }

    /// IDs as text, for JavaScript.
    pub fn id(self, key: &str, value: u64) -> Self {
        self.text(key, &value.to_string())
    }

    pub fn int(self, key: &str, value: i64) -> Self {
        let mut out = self.field(key, 1);
        out.fields.extend_from_slice(&value.to_le_bytes());
        out
    }

    pub fn float(self, key: &str, value: f64) -> Self {
        let mut out = self.field(key, 2);
        out.fields.extend_from_slice(&value.to_bits().to_le_bytes());
        out
    }

    pub fn flag(self, key: &str, value: bool) -> Self {
        let mut out = self.field(key, 3);
        out.fields.push(u8::from(value));
        out
    }

    fn body(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_blob(&mut out, self.name.as_bytes());
        out.extend_from_slice(&self.count.to_le_bytes());
        out.extend_from_slice(&self.fields);
        out
    }

    /// `done` learns whether one listened.
    pub fn send(
        &self,
        pipe: HSteamPipe,
        user: HSteamUser,
        done: impl FnOnce(bool) + Send + 'static,
    ) {
        let Some(daemon) = ipc::current() else {
            return done(false);
        };
        daemon.request_async(pipe, user, LAUNCHER, &self.body(), move |reply| {
            done(reached(&reply));
        });
    }

    /// Waits for the daemon's answer.
    fn ask(&self, pipe: HSteamPipe, user: HSteamUser) -> bool {
        reached(&ipc::request(pipe, user, LAUNCHER, &self.body()))
    }
}

fn reached(reply: &ipc::Reply) -> bool {
    matches!(reply, Ok(body) if body.first() == Some(&1))
}

/// A launcher draws an overlay.
static ENABLED: AtomicBool = AtomicBool::new(false);
static KEYBOARD: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Input {
    open: bool,
    /// Characters the game accepts.
    max: usize,
    text: String,
}

static INPUT: Mutex<Option<Input>> = Mutex::new(None);

fn input() -> MutexGuard<'static, Option<Input>> {
    INPUT.lock().unwrap_or_else(|e| e.into_inner())
}

/// `GamepadTextInputDismissed_t` bytes.
fn dismissed_bytes(submitted: bool, len: usize, app: u32) -> Vec<u8> {
    let len = u32::try_from(len).unwrap_or(u32::MAX);
    Packed::new().bool(submitted).u32(len).u32(app).finish()
}

/// Callback for a launcher's answer.
fn callback_of(body: &[u8], app: u32) -> Option<(i32, Vec<u8>)> {
    let mut f = Fields::new(body);
    match f.u8()? {
        answer::OVERLAY_ENABLED => {
            ENABLED.store(f.u8()? != 0, Ordering::SeqCst);
            None
        }
        answer::OVERLAY_SHOWN => {
            let data = overlay_activated(f.u8()? != 0, app);
            Some((OVERLAY_ACTIVATED, data.to_vec()))
        }
        answer::TEXT_INPUT => {
            let submitted = f.u8()? != 0;
            let typed = String::from_utf8_lossy(f.blob()?).into_owned();
            let mut input = input();
            let current = input.as_mut().filter(|i| i.open)?;
            current.open = false;
            current.text = if submitted {
                let typed = typed.replace('\0', "");
                typed.chars().take(current.max).collect()
            } else {
                String::new()
            };
            let len = current.text.len();
            Some((cb::TEXT_DISMISSED, dismissed_bytes(submitted, len, app)))
        }
        answer::KEYBOARD_CLOSED => KEYBOARD
            .swap(false, Ordering::SeqCst)
            .then(|| (cb::KEYBOARD_DISMISSED, vec![0])),
        _ => None,
    }
}

/// Launcher answer into callbacks.
pub fn on_push(body: &[u8]) {
    guard("launcher push", (), || {
        let Some((id, data)) = callback_of(body, licensing::app_id()) else {
            return;
        };
        let mut st = state();
        for pipe in st.user_pipes() {
            st.post_callback(pipe, id, &data);
        }
    })
}

/// Unlocks a launcher can announce.
pub fn achievement(pipe: HSteamPipe, user: HSteamUser, name: &str, title: &str) {
    Event::new("achievement")
        .text("name", name)
        .text("title", title)
        .send(pipe, user, |_| {});
}

/// # Safety
/// `ptr` null or C string.
unsafe fn text(ptr: *const c_char) -> String {
    // SAFETY: forwarded caller contract.
    unsafe { iface::c_str(ptr) }.unwrap_or_default()
}

extern "C" fn is_overlay_enabled(_this: *mut Iface) -> bool {
    ENABLED.load(Ordering::SeqCst) && ipc::current().is_some()
}

fn show_text_input(
    this: *const Iface,
    (mode, lines): (c_int, c_int),
    description: *const c_char,
    max: u32,
    existing: *const c_char,
) -> bool {
    let (pipe, user) = pipe_user(this);
    // SAFETY: caller passes C strings.
    let (description, existing) = unsafe { (text(description), text(existing)) };
    // Ready before a fast answer.
    *input() = Some(Input {
        open: true,
        max: max as usize,
        text: String::new(),
    });
    let shown = Event::new("text_input")
        .flag("password", mode == 1)
        .flag("multiline", lines == 1)
        .text("description", &description)
        .int("max_length", i64::from(max))
        .text("text", &existing)
        .ask(pipe, user);
    if !shown {
        *input() = None;
    }
    shown
}

extern "C" fn text_input(
    this: *mut Iface,
    mode: c_int,
    lines: c_int,
    description: *const c_char,
    max: u32,
    existing: *const c_char,
) -> bool {
    guard("ShowGamepadTextInput", false, || {
        show_text_input(this, (mode, lines), description, max, existing)
    })
}

/// Before 007: no existing text.
extern "C" fn text_input_v005(
    this: *mut Iface,
    mode: c_int,
    lines: c_int,
    description: *const c_char,
    max: u32,
) -> bool {
    guard("ShowGamepadTextInput", false, || {
        show_text_input(this, (mode, lines), description, max, std::ptr::null())
    })
}

extern "C" fn entered_length(_this: *mut Iface) -> u32 {
    guard("GetEnteredGamepadTextLength", 0, || {
        let len = input().as_ref().map_or(0, |i| i.text.len());
        u32::try_from(len).unwrap_or(u32::MAX)
    })
}

extern "C" fn entered_text(_this: *mut Iface, out: *mut c_char, room: u32) -> bool {
    guard("GetEnteredGamepadTextInput", false, || {
        let input = input();
        let Some(done) = input.as_ref().filter(|i| !i.open) else {
            return false;
        };
        if out.is_null() || room == 0 {
            return false;
        }
        // SAFETY: caller passes `room` bytes.
        unsafe { licensing::copy_c_string(&done.text, out, room as usize) };
        true
    })
}

extern "C" fn keyboard(
    this: *mut Iface,
    mode: c_int,
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
) -> bool {
    guard("ShowFloatingGamepadTextInput", false, || {
        let (pipe, user) = pipe_user(this);
        KEYBOARD.store(true, Ordering::SeqCst);
        let shown = Event::new("keyboard")
            .int("mode", i64::from(mode))
            .int("x", i64::from(x))
            .int("y", i64::from(y))
            .int("width", i64::from(width))
            .int("height", i64::from(height))
            .ask(pipe, user);
        if !shown {
            KEYBOARD.store(false, Ordering::SeqCst);
        }
        shown
    })
}

fn dismiss(this: *const Iface, what: &str) {
    let (pipe, user) = pipe_user(this);
    Event::new("input_dismissed")
        .text("input", what)
        .send(pipe, user, |_| {});
}

extern "C" fn dismiss_keyboard(this: *mut Iface) -> bool {
    guard("DismissFloatingGamepadTextInput", false, || {
        let open = KEYBOARD.load(Ordering::SeqCst);
        if open {
            dismiss(this, "keyboard");
        }
        open
    })
}

extern "C" fn dismiss_text_input(this: *mut Iface) -> bool {
    guard("DismissGamepadTextInput", false, || {
        let open = input().as_ref().is_some_and(|i| i.open);
        if open {
            dismiss(this, "text_input");
        }
        open
    })
}

/// `ISteamUtils` slots a launcher serves.
pub fn utils_method(version: &str, name: &str) -> Option<Slot> {
    let slot = match name {
        "IsOverlayEnabled" => is_overlay_enabled as Slot,
        "ShowGamepadTextInput" if matches!(version, "SteamUtils005" | "SteamUtils006") => {
            text_input_v005 as Slot
        }
        "ShowGamepadTextInput" => text_input as Slot,
        "GetEnteredGamepadTextLength" => entered_length as Slot,
        "GetEnteredGamepadTextInput" => entered_text as Slot,
        "ShowFloatingGamepadTextInput" => keyboard as Slot,
        "DismissFloatingGamepadTextInput" => dismiss_keyboard as Slot,
        "DismissGamepadTextInput" => dismiss_text_input as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_wire_layout() {
        let body = Event::new("overlay").flag("a", true).int("b", -1).body();
        let mut want = Vec::new();
        put_blob(&mut want, b"overlay");
        want.extend_from_slice(&2u32.to_le_bytes());
        put_blob(&mut want, b"a");
        want.extend_from_slice(&[3, 1]);
        put_blob(&mut want, b"b");
        want.push(1);
        want.extend_from_slice(&[0xFF; 8]);
        assert_eq!(body, want);
    }

    /// Shared statics: one test.
    #[test]
    fn typed_text_reaches_the_game_once() {
        let typed = |submitted: u8, text: &str| {
            let mut body = vec![answer::TEXT_INPUT, submitted];
            put_blob(&mut body, text.as_bytes());
            body
        };
        assert!(callback_of(&typed(1, "x"), 480).is_none(), "nothing open");
        *input() = Some(Input {
            open: true,
            max: 5,
            text: String::new(),
        });
        let null = std::ptr::null_mut();
        let mut out = [1 as c_char; 8];
        assert!(!entered_text(null, out.as_mut_ptr(), 8), "still typing");
        let (id, data) = callback_of(&typed(1, "Grüße Welt"), 480).unwrap();
        assert_eq!(id, cb::TEXT_DISMISSED);
        // Five characters, seven bytes.
        assert_eq!(data, [1, 0, 0, 0, 7, 0, 0, 0, 0xE0, 1, 0, 0]);
        assert_eq!(entered_length(null), 7);
        assert!(entered_text(null, out.as_mut_ptr(), 8));
        // SAFETY: just written, NUL-ended.
        let got = unsafe { std::ffi::CStr::from_ptr(out.as_ptr()) };
        assert_eq!(got.to_str().unwrap(), "Grüße");
        assert!(callback_of(&typed(1, "again"), 480).is_none());
        *input() = None;
        assert!(!text_input(null, 0, 0, null.cast(), 5, null.cast()));
        assert!(input().is_none(), "no launcher, no input");
    }

    #[test]
    fn keyboard_closes_only_when_open() {
        let closed = [answer::KEYBOARD_CLOSED];
        assert!(callback_of(&closed, 480).is_none());
        KEYBOARD.store(true, Ordering::SeqCst);
        assert_eq!(
            callback_of(&closed, 480),
            Some((cb::KEYBOARD_DISMISSED, vec![0]))
        );
    }

    #[test]
    fn overlay_needs_a_daemon() {
        assert!(callback_of(&[answer::OVERLAY_ENABLED, 1], 480).is_none());
        assert!(!is_overlay_enabled(std::ptr::null_mut()));
        ENABLED.store(false, Ordering::SeqCst);
        let (id, data) = callback_of(&[answer::OVERLAY_SHOWN, 1], 480).unwrap();
        assert_eq!((id, data[0]), (OVERLAY_ACTIVATED, 1));
    }
}
