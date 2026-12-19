//! Networking interfaces from embedded GNS.
//!
//! Direct UDP and ICE, no relays.

use std::ffi::c_void;

use aureliaworks_abi::{HSteamPipe, HSteamUser, Slot};

/// Versions GNS implements itself.
pub const SOCKETS: &str = "SteamNetworkingSockets013";
pub const UTILS: &str = "SteamNetworkingUtils004";
pub const MESSAGES: &str = "SteamNetworkingMessages002";

/// Whether GNS owns this version.
pub fn serves(version: &str) -> bool {
    cfg!(gns) && (is_native(version) || adapted(version).is_some())
}

/// GNS's own object fits.
fn is_native(version: &str) -> bool {
    matches!(version, SOCKETS | UTILS | MESSAGES)
}

/// Interface family of an older version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Adapted {
    Sockets(i32),
    Utils,
}

/// Versions with another vtable layout.
fn adapted(version: &str) -> Option<Adapted> {
    if is_native(version) {
        return None;
    }
    if let Some(number) = version.strip_prefix("SteamNetworkingSockets") {
        return number.parse().ok().map(Adapted::Sockets);
    }
    version
        .starts_with("SteamNetworkingUtils")
        .then_some(Adapted::Utils)
}

/// Slot for an older version's method.
pub fn method(version: &str, name: &str) -> Option<Slot> {
    #[cfg(gns)]
    return imp::method(adapted(version)?, name);
    #[cfg(not(gns))]
    {
        let _ = (version, name);
        None
    }
}

#[cfg(gns)]
mod imp {
    use super::*;
    use std::ffi::c_char;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::{Mutex, Once, mpsc};
    use std::time::Duration;

    use crate::networking_cert;

    use crate::state::state;
    use crate::{ipc, log};

    type Post = extern "C" fn(i32, *const c_void, i32);

    unsafe extern "C" {
        fn aurelia_gns_init(steam_id: u64, post: Post, err: *mut c_char, len: i32) -> bool;
        fn aurelia_gns_sockets() -> *mut c_void;
        fn aurelia_gns_utils() -> *mut c_void;
        fn aurelia_gns_messages() -> *mut c_void;
        fn aurelia_gns_run_callbacks();
        fn aurelia_gns_set_app_id(app_id: u32);
        fn aurelia_gns_set_steam_certificate(
            cert: *const c_void,
            len: i32,
            err: *mut c_char,
            err_len: i32,
        ) -> bool;
        fn aurelia_gns_set_signaling(send: Signal) -> bool;
        fn aurelia_gns_received_signal(msg: *const c_void, len: i32) -> bool;
        fn aurelia_gns_configure(ice_enable: i32, stun: *const c_char) -> bool;
        fn aurelia_gns_add_ca_cert(base64: *const c_char, err: *mut c_char, err_len: i32) -> i32;
        fn aurelia_gns_require_signed_peers(on: bool);
        fn aurelia_gns_sockets_method(version: i32, name: *const c_char) -> *const c_void;
        fn aurelia_gns_utils_method(name: *const c_char) -> *const c_void;
    }

    /// Slot calling into GNS.
    pub fn method(kind: Adapted, name: &str) -> Option<Slot> {
        let name = std::ffi::CString::new(name).ok()?;
        // SAFETY: lookup in static tables.
        let slot = unsafe {
            match kind {
                Adapted::Sockets(number) => aurelia_gns_sockets_method(number, name.as_ptr()),
                Adapted::Utils => aurelia_gns_utils_method(name.as_ptr()),
            }
        };
        (!slot.is_null()).then_some(slot)
    }

    type Signal = extern "C" fn(u64, *const c_void, i32);

    /// Private addresses until Steam says.
    const ICE_PRIVATE: i32 = 2;

    /// Wait for the first certificate.
    const FIRST_CERT_WAIT: Duration = Duration::from_secs(5);

    /// Pipe receiving networking callbacks.
    static PIPE: AtomicI32 = AtomicI32::new(0);
    /// SteamID GNS was started with.
    static STARTED: Mutex<Option<u64>> = Mutex::new(None);

    extern "C" fn post(id: i32, data: *const c_void, size: i32) {
        crate::guard::guard("gns callback", (), || {
            let len = usize::try_from(size).unwrap_or(0);
            if data.is_null() || len == 0 {
                return;
            }
            // SAFETY: GNS passes `size` readable bytes.
            let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) };
            state().post_callback(PIPE.load(Ordering::SeqCst), id, bytes);
        })
    }

    /// Signal from GNS to the daemon.
    extern "C" fn send_signal(peer: u64, data: *const c_void, size: i32) {
        crate::guard::guard("gns signal", (), || {
            let len = usize::try_from(size).unwrap_or(0);
            if data.is_null() || len == 0 {
                return;
            }
            // SAFETY: GNS passes `size` readable bytes.
            let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) };
            let Some(daemon) = ipc::current() else {
                log::line("P2P signal dropped: no daemon");
                return;
            };
            let body = ipc::signal_payload(peer, bytes);
            // Never block GNS threads.
            daemon.request_async(0, 0, ipc::cmd::P2P_SIGNAL, &body, |reply| {
                if let Err(e) = reply {
                    log::line(&format!("P2P signal not sent: {e}"));
                }
            });
        })
    }

    /// Adds Steam CAs; strict when trusted.
    pub fn trust_ca_certs(certs: &[String]) -> usize {
        let mut trusted = 0;
        for cert in certs {
            let Ok(text) = std::ffi::CString::new(cert.as_str()) else {
                continue;
            };
            let mut err = [0 as c_char; 256];
            // SAFETY: NUL-terminated; buffer length matches.
            let outcome = unsafe { aurelia_gns_add_ca_cert(text.as_ptr(), err.as_mut_ptr(), 256) };
            if outcome == 2 {
                trusted += 1;
            } else {
                // SAFETY: shim NUL-terminates the buffer.
                let msg = unsafe { std::ffi::CStr::from_ptr(err.as_ptr()) };
                log::line(&format!("CA cert not trusted: {}", msg.to_string_lossy()));
            }
        }
        if trusted > 0 {
            // SAFETY: plain flag set.
            unsafe { aurelia_gns_require_signed_peers(true) };
            log::line(&format!(
                "{trusted} Steam CA certs trusted; peers need signed certs"
            ));
        } else if !certs.is_empty() {
            log::line("no Steam CA trusted; unsigned peer certs still allowed");
        }
        trusted
    }

    /// Applies ICE policy and STUN.
    pub fn configure(ice_enable: i32, stun: &str) -> bool {
        let stun = std::ffi::CString::new(stun).unwrap_or_default();
        // SAFETY: GNS is initialized; NUL-terminated.
        unsafe { aurelia_gns_configure(ice_enable, stun.as_ptr()) }
    }

    /// Signaling now, Steam config later.
    fn setup_p2p() {
        static SETUP: Once = Once::new();
        SETUP.call_once(|| {
            // SAFETY: GNS is initialized.
            unsafe { aurelia_gns_set_signaling(send_signal) };
            configure(ICE_PRIVATE, "");
            let fetch = || {
                let reply = ipc::request(0, 0, ipc::cmd::NETWORK_CONFIG, &[]);
                match reply.map(|b| ipc::NetworkConfig::parse(&b)) {
                    Ok(Some(config)) => {
                        configure(config.ice_enable, &config.stun);
                        trust_ca_certs(&config.certs);
                        log::line(&format!(
                            "SDR config {}: ICE {}, STUN {:?}",
                            config.revision, config.ice_enable, config.stun
                        ));
                    }
                    Ok(None) => log::line("SDR config malformed; private ICE only"),
                    Err(e) => log::line(&format!("SDR config unavailable ({e}); private ICE only")),
                }
            };
            let spawned = std::thread::Builder::new()
                .name("aurelia-sdrconfig".into())
                .spawn(move || crate::guard::guard("sdr config", (), fetch));
            if let Err(e) = spawned {
                log::line(&format!("no SDR config thread: {e}"));
            }
        });
    }

    /// Feeds daemon signal pushes to GNS.
    pub fn deliver(pushes: &[ipc::Push]) {
        let running = STARTED.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        for push in pushes {
            match push {
                ipc::Push::P2pSignal { from, rendezvous } if running => {
                    let len = i32::try_from(rendezvous.len()).unwrap_or(0);
                    // SAFETY: GNS is initialized.
                    let ok =
                        unsafe { aurelia_gns_received_signal(rendezvous.as_ptr().cast(), len) };
                    if !ok {
                        log::line(&format!("GNS rejected a P2P signal from {from}"));
                    }
                }
                ipc::Push::P2pSignalFailed {
                    from,
                    error,
                    close_reason,
                    message,
                } => log::line(&format!(
                    "Steam could not signal {from}: error {error}, reason {close_reason} {message}"
                )),
                _ => {}
            }
        }
    }

    /// Starts GNS once as `steam_id`.
    pub fn start(steam_id: u64, app_id: u32) -> Result<(), String> {
        let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
        match *started {
            Some(id) if id == steam_id => return Ok(()),
            Some(id) => return Err(format!("GNS already runs as {id}")),
            None => {}
        }
        let mut err = [0 as c_char; 1024];
        // SAFETY: buffer length matches.
        let ok = unsafe { aurelia_gns_init(steam_id, post, err.as_mut_ptr(), 1024) };
        if !ok {
            // SAFETY: shim NUL-terminates the buffer.
            let msg = unsafe { std::ffi::CStr::from_ptr(err.as_ptr()) };
            return Err(msg.to_string_lossy().into_owned());
        }
        if app_id != 0 {
            // SAFETY: GNS is initialized.
            unsafe { aurelia_gns_set_app_id(app_id) };
        }
        *started = Some(steam_id);
        Ok(())
    }

    /// Interface object, or null.
    pub fn object(version: &str, pipe: HSteamPipe, user: HSteamUser) -> *mut c_void {
        let Some(daemon) = ipc::current() else {
            log::line(&format!("refused {version}: no daemon session"));
            return std::ptr::null_mut();
        };
        let object = object_as(version, pipe, user, daemon.steam_id(), daemon.app_id());
        if !object.is_null() {
            keep_certificate();
            setup_p2p();
        }
        object
    }

    /// [`object`] with a known account.
    pub fn object_as(
        version: &str,
        pipe: HSteamPipe,
        user: HSteamUser,
        steam_id: u64,
        app_id: u32,
    ) -> *mut c_void {
        if let Err(e) = start(steam_id, app_id) {
            log::line(&format!("refused {version}: GNS init failed: {e}"));
            return std::ptr::null_mut();
        }
        // Keep the first still-open pipe.
        let current = PIPE.load(Ordering::SeqCst);
        if current == 0 || !state().has_pipe(current) {
            PIPE.store(pipe, Ordering::SeqCst);
        }
        if adapted(version).is_some() {
            return crate::iface::object(version, pipe, user);
        }
        // SAFETY: GNS is initialized.
        unsafe {
            match version {
                SOCKETS => aurelia_gns_sockets(),
                UTILS => aurelia_gns_utils(),
                MESSAGES => aurelia_gns_messages(),
                _ => std::ptr::null_mut(),
            }
        }
    }

    /// Hands GNS a signed certificate.
    pub fn install_certificate(signed: &[u8]) -> Result<(), String> {
        let len = i32::try_from(signed.len()).map_err(|_| "certificate too large".to_string())?;
        let mut err = [0 as c_char; 1024];
        // SAFETY: lengths match the buffers.
        let ok = unsafe {
            aurelia_gns_set_steam_certificate(signed.as_ptr().cast(), len, err.as_mut_ptr(), 1024)
        };
        if ok {
            return Ok(());
        }
        // SAFETY: shim NUL-terminates the buffer.
        let msg = unsafe { std::ffi::CStr::from_ptr(err.as_ptr()) };
        Err(msg.to_string_lossy().into_owned())
    }

    /// Fetches and renews certificates forever.
    fn keep_certificate() {
        static KEEPER: Once = Once::new();
        KEEPER.call_once(|| {
            let (tx, rx) = mpsc::channel::<()>();
            let spawned = std::thread::Builder::new()
                .name("aurelia-netcert".into())
                .spawn(move || {
                    let mut failures = 0;
                    let mut first = Some(tx);
                    loop {
                        let next = crate::guard::guard("networking cert", None, || {
                            networking_cert::step(
                                networking_cert::fetch,
                                install_certificate,
                                networking_cert::now(),
                                &mut failures,
                            )
                        });
                        if let Some(tx) = first.take() {
                            let _ = tx.send(());
                        }
                        match next {
                            Some(wait) => std::thread::sleep(wait),
                            None => break,
                        }
                    }
                });
            match spawned {
                // Connections need it early.
                Ok(_) => drop(rx.recv_timeout(FIRST_CERT_WAIT)),
                Err(e) => log::line(&format!("no certificate thread: {e}")),
            }
        });
    }

    /// Queue pending GNS callbacks.
    pub fn pump() {
        let running = STARTED.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        if running {
            // SAFETY: GNS is initialized.
            unsafe { aurelia_gns_run_callbacks() };
        }
    }
}

#[cfg(gns)]
pub use imp::{
    configure, deliver, install_certificate, object, object_as, pump, start, trust_ca_certs,
};

/// Without GNS nothing is served.
#[cfg(not(gns))]
pub fn object(_version: &str, _pipe: HSteamPipe, _user: HSteamUser) -> *mut c_void {
    std::ptr::null_mut()
}

#[cfg(not(gns))]
pub fn pump() {}

#[cfg(not(gns))]
pub fn deliver(_pushes: &[crate::ipc::Push]) {}

#[cfg(all(test, gns))]
#[path = "networking_tests.rs"]
mod tests;
