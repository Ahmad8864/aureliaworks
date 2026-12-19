//! `ISteamTimeline` events for launchers.
//!
//! Nothing is recorded here.

use std::ffi::{c_char, c_int};
use std::sync::atomic::{AtomicU64, Ordering};

use aureliaworks_abi::Slot;

use crate::guard::guard;
use crate::iface::{self, Iface, pipe_user};
use crate::launcher::Event;

static NEXT: AtomicU64 = AtomicU64::new(1);

/// # Safety
/// `ptr` null or C string.
unsafe fn text(ptr: *const c_char) -> String {
    // SAFETY: forwarded caller contract.
    unsafe { iface::c_str(ptr) }.unwrap_or_default()
}

fn action(name: &str) -> Event {
    Event::new("timeline").text("action", name)
}

fn send(this: *const Iface, event: &Event) {
    let (pipe, user) = pipe_user(this);
    event.send(pipe, user, |_| {});
}

/// What every marker carries.
struct Marker {
    title: *const c_char,
    description: *const c_char,
    icon: *const c_char,
    priority: u32,
    clip: c_int,
}

impl Marker {
    fn add_to(&self, event: Event) -> Event {
        // SAFETY: games pass C strings.
        let (title, description, icon) =
            unsafe { (text(self.title), text(self.description), text(self.icon)) };
        event
            .text("title", &title)
            .text("description", &description)
            .text("icon", &icon)
            .int("priority", i64::from(self.priority))
            .int("clip", i64::from(self.clip))
    }
}

/// Reports a marker; returns its handle.
fn marker(
    this: *const Iface,
    name: &str,
    marker: &Marker,
    start: f32,
    duration: Option<f32>,
) -> u64 {
    let handle = NEXT.fetch_add(1, Ordering::Relaxed);
    let event = marker
        .add_to(action(name).id("handle", handle))
        .float("start", f64::from(start));
    let event = match duration {
        Some(d) => event.float("duration", f64::from(d)),
        None => event,
    };
    send(this, &event);
    handle
}

extern "C" fn set_tooltip(this: *mut Iface, description: *const c_char, delta: f32) {
    guard("SetTimelineTooltip", (), || {
        // SAFETY: caller passes a C string.
        let description = unsafe { text(description) };
        let event = action("tooltip")
            .text("description", &description)
            .float("offset", f64::from(delta));
        send(this, &event);
    })
}

extern "C" fn clear_tooltip(this: *mut Iface, delta: f32) {
    guard("ClearTimelineTooltip", (), || {
        let event = action("clear_tooltip").float("offset", f64::from(delta));
        send(this, &event);
    })
}

extern "C" fn set_mode(this: *mut Iface, mode: c_int) {
    guard("SetTimelineGameMode", (), || {
        send(this, &action("game_mode").int("mode", i64::from(mode)));
    })
}

/// 001: icon first, no handle.
extern "C" fn add_event_v001(
    this: *mut Iface,
    icon: *const c_char,
    title: *const c_char,
    description: *const c_char,
    priority: u32,
    start: f32,
    duration: f32,
    clip: c_int,
) {
    add_range(
        this,
        title,
        description,
        icon,
        priority,
        start,
        duration,
        clip,
    );
}

extern "C" fn add_range(
    this: *mut Iface,
    title: *const c_char,
    description: *const c_char,
    icon: *const c_char,
    priority: u32,
    start: f32,
    duration: f32,
    clip: c_int,
) -> u64 {
    guard("AddRangeTimelineEvent", 0, || {
        let m = Marker {
            title,
            description,
            icon,
            priority,
            clip,
        };
        marker(this, "event", &m, start, Some(duration))
    })
}

extern "C" fn add_instant(
    this: *mut Iface,
    title: *const c_char,
    description: *const c_char,
    icon: *const c_char,
    priority: u32,
    start: f32,
    clip: c_int,
) -> u64 {
    guard("AddInstantaneousTimelineEvent", 0, || {
        let m = Marker {
            title,
            description,
            icon,
            priority,
            clip,
        };
        marker(this, "event", &m, start, Some(0.0))
    })
}

extern "C" fn start_range(
    this: *mut Iface,
    title: *const c_char,
    description: *const c_char,
    icon: *const c_char,
    priority: u32,
    start: f32,
    clip: c_int,
) -> u64 {
    guard("StartRangeTimelineEvent", 0, || {
        let m = Marker {
            title,
            description,
            icon,
            priority,
            clip,
        };
        marker(this, "start_event", &m, start, None)
    })
}

extern "C" fn update_range(
    this: *mut Iface,
    handle: u64,
    title: *const c_char,
    description: *const c_char,
    icon: *const c_char,
    priority: u32,
    clip: c_int,
) {
    guard("UpdateRangeTimelineEvent", (), || {
        let m = Marker {
            title,
            description,
            icon,
            priority,
            clip,
        };
        send(this, &m.add_to(action("update_event").id("handle", handle)));
    })
}

extern "C" fn end_range(this: *mut Iface, handle: u64, end: f32) {
    guard("EndRangeTimelineEvent", (), || {
        let event = action("end_event").id("handle", handle);
        send(this, &event.float("end", f64::from(end)));
    })
}

extern "C" fn remove(this: *mut Iface, handle: u64) {
    guard("RemoveTimelineEvent", (), || {
        send(this, &action("remove_event").id("handle", handle));
    })
}

extern "C" fn start_phase(this: *mut Iface) {
    guard("StartGamePhase", (), || send(this, &action("start_phase")))
}

extern "C" fn end_phase(this: *mut Iface) {
    guard("EndGamePhase", (), || send(this, &action("end_phase")))
}

extern "C" fn phase_id(this: *mut Iface, id: *const c_char) {
    guard("SetGamePhaseID", (), || {
        // SAFETY: caller passes a C string.
        let id = unsafe { text(id) };
        send(this, &action("phase_id").text("phase", &id));
    })
}

extern "C" fn phase_tag(
    this: *mut Iface,
    name: *const c_char,
    icon: *const c_char,
    group: *const c_char,
    priority: u32,
) {
    guard("AddGamePhaseTag", (), || {
        // SAFETY: caller passes C strings.
        let (name, icon, group) = unsafe { (text(name), text(icon), text(group)) };
        let event = action("phase_tag")
            .text("name", &name)
            .text("icon", &icon)
            .text("group", &group)
            .int("priority", i64::from(priority));
        send(this, &event);
    })
}

extern "C" fn phase_attribute(
    this: *mut Iface,
    group: *const c_char,
    value: *const c_char,
    priority: u32,
) {
    guard("SetGamePhaseAttribute", (), || {
        // SAFETY: caller passes C strings.
        let (group, value) = unsafe { (text(group), text(value)) };
        let event = action("phase_attribute")
            .text("group", &group)
            .text("value", &value)
            .int("priority", i64::from(priority));
        send(this, &event);
    })
}

extern "C" fn open_phase(this: *mut Iface, id: *const c_char) {
    guard("OpenOverlayToGamePhase", (), || {
        // SAFETY: caller passes a C string.
        let id = unsafe { text(id) };
        send(this, &action("open_phase").text("phase", &id));
    })
}

extern "C" fn open_event(this: *mut Iface, handle: u64) {
    guard("OpenOverlayToTimelineEvent", (), || {
        send(this, &action("open_event").id("handle", handle));
    })
}

/// Implemented timeline slot by name.
pub fn method(version: &str, name: &str) -> Option<Slot> {
    let slot = match name {
        "SetTimelineTooltip" | "SetTimelineStateDescription" => set_tooltip as Slot,
        "ClearTimelineTooltip" | "ClearTimelineStateDescription" => clear_tooltip as Slot,
        "SetTimelineGameMode" => set_mode as Slot,
        "AddTimelineEvent" if version == "STEAMTIMELINE_INTERFACE_V001" => add_event_v001 as Slot,
        "AddTimelineEvent" | "AddRangeTimelineEvent" => add_range as Slot,
        "AddInstantaneousTimelineEvent" => add_instant as Slot,
        "StartRangeTimelineEvent" => start_range as Slot,
        "UpdateRangeTimelineEvent" => update_range as Slot,
        "EndRangeTimelineEvent" => end_range as Slot,
        "RemoveTimelineEvent" => remove as Slot,
        "StartGamePhase" => start_phase as Slot,
        "EndGamePhase" => end_phase as Slot,
        "SetGamePhaseID" => phase_id as Slot,
        "AddGamePhaseTag" => phase_tag as Slot,
        "SetGamePhaseAttribute" => phase_attribute as Slot,
        "OpenOverlayToGamePhase" => open_phase as Slot,
        "OpenOverlayToTimelineEvent" => open_event as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_are_distinct_without_a_daemon() {
        let this = std::ptr::null_mut();
        let title = c"Boss".as_ptr();
        let a = add_instant(this, title, title, title, 1, 0.0, 0);
        let b = start_range(this, title, title, title, 1, 0.0, 0);
        assert!(a != 0 && b != 0 && a != b);
        end_range(this, b, 1.0);
        remove(this, a);
    }

    #[test]
    fn every_named_method_is_served() {
        for v in 1..=4 {
            let version = format!("STEAMTIMELINE_INTERFACE_V{v:03}");
            for name in aureliaworks_abi::slots(&version).unwrap() {
                let elsewhere = name.starts_with("unknown") || name.ends_with("RecordingExist");
                assert_eq!(method(&version, name).is_none(), elsewhere, "{name}");
            }
        }
    }
}
