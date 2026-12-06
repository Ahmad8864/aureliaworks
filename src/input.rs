//! `ISteamInput` and `ISteamController`, unavailable.
//!
//! Remapping needs Valve's client: none.

use std::ffi::c_char;

use aureliaworks_abi::Slot;

use crate::iface::Iface;

/// `InputDigitalActionData_t`, packed, 2 bytes.
#[repr(C, packed)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DigitalData {
    pub state: bool,
    pub active: bool,
}

/// `InputAnalogActionData_t`, packed, 13 bytes.
#[repr(C, packed)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AnalogData {
    pub mode: i32,
    pub x: f32,
    pub y: f32,
    pub active: bool,
}

/// `InputMotionData_t`, packed, 40 bytes.
#[repr(C, packed)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MotionData {
    pub values: [f32; 10],
}

/// Init fails: no Steam Input.
extern "C" fn no(_this: *mut Iface) -> bool {
    false
}

extern "C" fn nothing(_this: *mut Iface) {}

/// Zero handles, counts and origins.
extern "C" fn zero(_this: *mut Iface) -> u64 {
    0
}

/// Not a gamepad.
extern "C" fn minus_one(_this: *mut Iface) -> i32 {
    -1
}

extern "C" fn empty(_this: *mut Iface) -> *const c_char {
    c"".as_ptr()
}

extern "C" fn digital(_this: *mut Iface) -> DigitalData {
    DigitalData::default()
}

extern "C" fn analog(_this: *mut Iface) -> AnalogData {
    AnalogData::default()
}

extern "C" fn motion(_this: *mut Iface) -> MotionData {
    MotionData::default()
}

/// Every input slot by name.
pub fn method(name: &str) -> Option<Slot> {
    let slot = match name {
        "Init"
        | "Shutdown"
        | "SetInputActionManifestFilePath"
        | "BWaitForData"
        | "BNewDataAvailable"
        | "ShowBindingPanel"
        | "GetDeviceBindingRevision"
        | "GetControllerBindingRevision" => no as Slot,
        "RunFrame"
        | "EnableDeviceCallbacks"
        | "EnableActionEventCallbacks"
        | "ActivateActionSet"
        | "ActivateActionSetLayer"
        | "DeactivateActionSetLayer"
        | "DeactivateAllActionSetLayers"
        | "StopAnalogActionMomentum"
        | "TriggerHapticPulse"
        | "TriggerRepeatedHapticPulse"
        | "TriggerVibration"
        | "TriggerVibrationExtended"
        | "TriggerSimpleHapticEvent"
        | "SetLEDColor"
        | "Legacy_TriggerHapticPulse"
        | "Legacy_TriggerRepeatedHapticPulse"
        | "SetDualSenseTriggerEffect" => nothing as Slot,
        "GetConnectedControllers"
        | "GetActionSetHandle"
        | "GetCurrentActionSet"
        | "GetActiveActionSetLayers"
        | "GetDigitalActionHandle"
        | "GetDigitalActionOrigins"
        | "GetAnalogActionHandle"
        | "GetAnalogActionOrigins"
        | "GetInputTypeForHandle"
        | "GetControllerForGamepadIndex"
        | "GetActionOriginFromXboxOrigin"
        | "TranslateActionOrigin"
        | "GetRemotePlaySessionID"
        | "GetSessionInputConfigurationSettings" => zero as Slot,
        "GetGamepadIndexForController" => minus_one as Slot,
        "GetStringForDigitalActionName"
        | "GetStringForAnalogActionName"
        | "GetGlyphPNGForActionOrigin"
        | "GetGlyphSVGForActionOrigin"
        | "GetGlyphForActionOrigin_Legacy"
        | "GetGlyphForActionOrigin"
        | "GetStringForActionOrigin"
        | "GetStringForXboxOrigin"
        | "GetGlyphForXboxOrigin" => empty as Slot,
        "GetDigitalActionData" => sret_slot!(digital, DigitalData),
        "GetAnalogActionData" => sret_slot!(analog, AnalogData),
        "GetMotionData" => sret_slot!(motion, MotionData),
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aureliaworks_abi::slots;

    #[test]
    fn every_slot_implemented() {
        for version in ["SteamInput006", "SteamInput007", "SteamController008"] {
            for name in slots(version).unwrap() {
                assert!(method(name).is_some(), "{version}::{name}");
            }
        }
    }

    #[test]
    fn layouts_match_probe() {
        assert_eq!(std::mem::size_of::<DigitalData>(), 2);
        assert_eq!(std::mem::size_of::<AnalogData>(), 13);
        assert_eq!(std::mem::size_of::<MotionData>(), 40);
    }

    #[test]
    fn reports_nothing() {
        let this = std::ptr::null_mut();
        assert!(!no(this));
        assert_eq!(zero(this), 0);
        assert_eq!(minus_one(this), -1);
        assert_eq!(analog(this), AnalogData::default());
        assert_eq!(motion(this), MotionData::default());
        assert_eq!(digital(this), DigitalData::default());
        // SAFETY: static C string.
        assert!(unsafe { std::ffi::CStr::from_ptr(empty(this)) }.is_empty());
    }
}
