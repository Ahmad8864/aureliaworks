//! Idle time, battery and NAT.

use std::net::{IpAddr, UdpSocket};

/// No battery, or mains powered.
pub const ON_MAINS: u8 = 255;

/// Seconds since the user's last input.
#[cfg(windows)]
pub fn computer_idle() -> u32 {
    #[repr(C)]
    struct LastInput {
        size: u32,
        tick: u32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetLastInputInfo(info: *mut LastInput) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetTickCount() -> u32;
    }
    let mut info = LastInput { size: 8, tick: 0 };
    // SAFETY: correctly sized struct.
    unsafe {
        if GetLastInputInfo(&mut info) == 0 {
            return 0;
        }
        GetTickCount().wrapping_sub(info.tick) / 1000
    }
}

/// Unknown without Valve's client: active.
#[cfg(not(windows))]
pub fn computer_idle() -> u32 {
    0
}

/// Whether our window is in front.
#[cfg(windows)]
fn focused() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetForegroundWindow() -> *mut std::ffi::c_void;
        fn GetWindowThreadProcessId(window: *mut std::ffi::c_void, pid: *mut u32) -> u32;
    }
    let mut pid = 0;
    // SAFETY: null windows are refused.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid) };
    pid == std::process::id()
}

#[cfg(not(windows))]
fn focused() -> bool {
    true
}

/// Seconds since the game had focus.
pub fn app_idle() -> u32 {
    use std::sync::Mutex;
    use std::time::Instant;
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if focused() || last.is_none() {
        *last = Some(Instant::now());
    }
    let secs = last.map_or(0, |at| at.elapsed().as_secs());
    u32::try_from(secs).unwrap_or(u32::MAX)
}

/// Battery percent from `(type, value)` pairs.
fn percent(supplies: &[(String, u8)]) -> u8 {
    let of = |kind: &str| supplies.iter().find(|(k, _)| k == kind).map(|(_, v)| *v);
    if supplies.iter().any(|(k, v)| k == "Mains" && *v == 1) {
        return ON_MAINS;
    }
    of("Battery").map_or(ON_MAINS, |v| v.min(100))
}

/// Battery percent; 255 on mains.
#[cfg(target_os = "linux")]
pub fn battery() -> u8 {
    let Ok(dir) = std::fs::read_dir("/sys/class/power_supply") else {
        return ON_MAINS;
    };
    let read = |p: std::path::PathBuf| std::fs::read_to_string(p).map(|t| t.trim().to_owned());
    let supplies: Vec<_> = dir
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            // Skip mice and controllers.
            if read(path.join("scope")).is_ok_and(|s| s == "Device") {
                return None;
            }
            let kind = read(path.join("type")).ok()?;
            let file = if kind == "Mains" {
                "online"
            } else {
                "capacity"
            };
            Some((kind, read(path.join(file)).ok()?.parse().ok()?))
        })
        .collect();
    percent(&supplies)
}

#[cfg(not(target_os = "linux"))]
pub fn battery() -> u8 {
    percent(&[])
}

/// Private, shared or local address.
fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            let carrier = a == 100 && (64..128).contains(&b);
            v4.is_private() || v4.is_link_local() || v4.is_loopback() || carrier
        }
        IpAddr::V6(_) => false,
    }
}

/// Whether our outgoing address is private.
pub fn behind_nat() -> bool {
    let route = || {
        let socket = UdpSocket::bind("0.0.0.0:0")?;
        // Picks a route; sends nothing.
        socket.connect("192.0.2.1:9")?;
        socket.local_addr()
    };
    route().map_or(true, |addr: std::net::SocketAddr| is_private(addr.ip()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_prefers_mains() {
        let s = |k: &str, v| (k.to_owned(), v);
        assert_eq!(percent(&[]), ON_MAINS);
        assert_eq!(percent(&[s("Battery", 40), s("Mains", 1)]), ON_MAINS);
        assert_eq!(percent(&[s("Mains", 0), s("Battery", 40)]), 40);
    }

    #[test]
    fn nat_ranges() {
        for ip in ["192.168.1.2", "10.1.1.1", "172.20.0.1", "100.64.0.1"] {
            assert!(is_private(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "100.128.0.1", "2001:db8::1"] {
            assert!(!is_private(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn a_running_game_is_active() {
        assert_eq!(app_idle(), 0);
    }
}
