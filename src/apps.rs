//! `ISteamApps` and `ISteamAppTicket` methods.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::path::PathBuf;

use aureliaworks_abi::{API_CALL_INVALID, HSteamPipe, Slot, SteamApiCall};

use crate::guard::guard;
use crate::iface::{Iface, pipe_user};
use crate::ipc::{Beta, beta_flag};
use crate::licensing::{self, TICKET_APP_ID_AT, TICKET_STEAM_ID_AT, eresult};
use crate::log;
use crate::state::state;
use crate::stubs::SteamIdRet;

/// `DlcInstalled_t`, 4 bytes.
pub const DLC_INSTALLED: i32 = 1005;
/// `AppProofOfPurchaseKeyResponse007_t`, 248 bytes.
pub const PROOF_KEY_OLD: i32 = 1013;
/// `AppProofOfPurchaseKeyResponse_t`, 252 bytes.
pub const PROOF_KEY: i32 = 1021;
/// `FileDetailsResult_t`, 36 bytes.
pub const FILE_DETAILS: i32 = 1023;
/// `k_cubAppProofOfPurchaseKeyMax`.
const PROOF_KEY_MAX: usize = 240;
/// `k_EResultFileNotFound`.
const ERESULT_FILE_NOT_FOUND: i32 = 9;
/// Join command line from Aurelia.
pub const LAUNCH_COMMAND_LINE_ENV: &str = "AURELIA_LAUNCH_COMMAND_LINE";

extern "C" fn is_subscribed(this: *mut Iface) -> bool {
    guard("BIsSubscribed", false, || {
        let (pipe, user) = pipe_user(this);
        licensing::owns(pipe, user, licensing::app_id())
    })
}

extern "C" fn is_subscribed_app(this: *mut Iface, app: u32) -> bool {
    guard("BIsSubscribedApp", false, || {
        let (pipe, user) = pipe_user(this);
        licensing::owns(pipe, user, app)
    })
}

extern "C" fn is_dlc_installed(this: *mut Iface, app: u32) -> bool {
    guard("BIsDlcInstalled", false, || {
        let (pipe, user) = pipe_user(this);
        licensing::dlc_installed(pipe, user, app)
    })
}

extern "C" fn dlc_count(this: *mut Iface) -> c_int {
    guard("GetDLCCount", 0, || {
        let (pipe, user) = pipe_user(this);
        licensing::dlcs(pipe, user).map_or(0, |l| c_int::try_from(l.len()).unwrap_or(c_int::MAX))
    })
}

extern "C" fn dlc_data_by_index(
    this: *mut Iface,
    index: c_int,
    app: *mut u32,
    available: *mut bool,
    name: *mut c_char,
    name_cap: c_int,
) -> bool {
    guard("BGetDLCDataByIndex", false, || {
        let (pipe, user) = pipe_user(this);
        let Ok(index) = usize::try_from(index) else {
            return false;
        };
        let Some(dlc) = licensing::dlcs(pipe, user).and_then(|l| l.get(index).cloned()) else {
            return false;
        };
        // SAFETY: caller passes valid pointers.
        unsafe {
            if !app.is_null() {
                *app = dlc.app_id;
            }
            if !available.is_null() {
                *available = dlc.available();
            }
            let cap = usize::try_from(name_cap).unwrap_or(0);
            licensing::copy_c_string(&dlc.name, name, cap);
        }
        true
    })
}

extern "C" fn current_game_language(this: *mut Iface) -> *const c_char {
    guard("GetCurrentGameLanguage", c"".as_ptr(), || {
        let (pipe, user) = pipe_user(this);
        let info = licensing::app_info(pipe, user, licensing::app_id());
        licensing::intern(info.as_ref().map_or("", |i| &i.language))
    })
}

/// Daemon's list, else current language.
extern "C" fn available_game_languages(this: *mut Iface) -> *const c_char {
    guard("GetAvailableGameLanguages", c"".as_ptr(), || {
        let (pipe, user) = pipe_user(this);
        if let Some(l) = licensing::languages(pipe, user).filter(|l| !l.available.is_empty()) {
            return licensing::intern(&l.available);
        }
        let info = licensing::app_info(pipe, user, licensing::app_id());
        licensing::intern(info.as_ref().map_or("", |i| &i.language))
    })
}

/// Installed per local manifests, any app.
extern "C" fn is_app_installed(this: *mut Iface, app: u32) -> bool {
    guard("BIsAppInstalled", false, || {
        let (pipe, user) = pipe_user(this);
        licensing::app_info(pipe, user, app).is_some_and(|i| !i.install_dir.is_empty())
    })
}

extern "C" fn app_install_dir(this: *mut Iface, app: u32, out: *mut c_char, cap: u32) -> u32 {
    guard("GetAppInstallDir", 0, || {
        let (pipe, user) = pipe_user(this);
        let Some(info) = licensing::app_info(pipe, user, app) else {
            return 0;
        };
        if info.install_dir.is_empty() {
            return 0;
        }
        let cap = usize::try_from(cap).unwrap_or(0);
        // SAFETY: caller passes `cap` bytes.
        let n = unsafe { licensing::copy_c_string(&info.install_dir, out, cap) };
        u32::try_from(n).unwrap_or(0)
    })
}

extern "C" fn app_build_id(this: *mut Iface) -> c_int {
    guard("GetAppBuildId", 0, || {
        let (pipe, user) = pipe_user(this);
        licensing::app_info(pipe, user, licensing::app_id())
            .map_or(0, |i| c_int::try_from(i.build_id).unwrap_or(0))
    })
}

/// Appmanifest beta; false for public.
extern "C" fn current_beta_name(this: *mut Iface, out: *mut c_char, cap: c_int) -> bool {
    guard("GetCurrentBetaName", false, || {
        let (pipe, user) = pipe_user(this);
        let beta = licensing::app_info(pipe, user, licensing::app_id())
            .map(|i| i.beta)
            .unwrap_or_default();
        let cap = usize::try_from(cap).unwrap_or(0);
        // SAFETY: caller passes `cap` bytes.
        unsafe { licensing::copy_c_string(&beta, out, cap) };
        !beta.is_empty()
    })
}

/// Family Sharing lender, else us.
extern "C" fn app_owner(this: *mut Iface) -> SteamIdRet {
    guard("GetAppOwner", SteamIdRet::default(), || {
        let (pipe, user) = pipe_user(this);
        let owner = licensing::app_owner(pipe, user, licensing::app_id());
        SteamIdRet(owner.to_le_bytes())
    })
}

/// Lent by a family member.
extern "C" fn subscribed_from_family_sharing(this: *mut Iface) -> bool {
    guard("BIsSubscribedFromFamilySharing", false, || {
        let (pipe, user) = pipe_user(this);
        let owner = licensing::app_owner(pipe, user, licensing::app_id());
        owner != 0 && owner != licensing::steam_id()
    })
}

/// Deliberately false: Aurelia cannot know.
extern "C" fn unknown_false(_this: *mut Iface) -> bool {
    false
}

/// No timed trials; zeroes outputs.
extern "C" fn timed_trial(_this: *mut Iface, allowed: *mut u32, played: *mut u32) -> bool {
    for out in [allowed, played] {
        if !out.is_null() {
            // SAFETY: caller passes valid pointers.
            unsafe { *out = 0 };
        }
    }
    false
}

/// Accepted and ignored.
extern "C" fn accept_app(_this: *mut Iface, _app: u32) -> bool {
    true
}

/// Performance hint; ignored.
extern "C" fn ignore_setting(_this: *mut Iface, _setting: c_int) {}

/// Render resolution hint; ignored.
extern "C" fn ignore_resolution(_this: *mut Iface, _width: u32, _height: u32) {}

extern "C" fn earliest_purchase(this: *mut Iface, app: u32) -> u32 {
    guard("GetEarliestPurchaseUnixTime", 0, || {
        let (pipe, user) = pipe_user(this);
        licensing::purchase_time(pipe, user, app)
    })
}

/// Listed DLC of this game.
fn is_game_dlc(pipe: HSteamPipe, user: i32, app: u32) -> bool {
    licensing::dlcs(pipe, user).is_some_and(|l| l.iter().any(|d| d.app_id == app))
}

/// Enables owned DLC; posts when ready.
extern "C" fn install_dlc(this: *mut Iface, app: u32) {
    guard("InstallDLC", (), || {
        let (pipe, user) = pipe_user(this);
        if !is_game_dlc(pipe, user, app) || !licensing::owns(pipe, user, app) {
            log::line(&format!("InstallDLC {app}: not an owned DLC of this game"));
            return;
        }
        if !licensing::set_dlc(pipe, user, app, true) {
            return;
        }
        if licensing::dlc_installed(pipe, user, app) {
            state().post_callback(pipe, DLC_INSTALLED, &app.to_le_bytes());
        } else {
            log::line(&format!(
                "InstallDLC {app}: enabled, content missing; run `aurelia install {app}`"
            ));
        }
    });
}

/// Disables the DLC; content stays.
extern "C" fn uninstall_dlc(this: *mut Iface, app: u32) {
    guard("UninstallDLC", (), || {
        let (pipe, user) = pipe_user(this);
        if is_game_dlc(pipe, user, app) {
            licensing::set_dlc(pipe, user, app, false);
        }
    });
}

/// No in-game downloads; zeroes outputs.
extern "C" fn dlc_download_progress(
    _this: *mut Iface,
    _app: u32,
    done: *mut u64,
    total: *mut u64,
) -> bool {
    for out in [done, total] {
        if !out.is_null() {
            // SAFETY: caller passes valid pointers.
            unsafe { *out = 0 };
        }
    }
    false
}

/// Failed proof-of-purchase answer.
fn proof_key_failure(app: u32) -> Vec<u8> {
    let mut out = eresult::FAIL.to_le_bytes().to_vec();
    out.extend_from_slice(&app.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.resize(12 + PROOF_KEY_MAX, 0);
    out
}

/// Legacy layout has no length.
fn proof_key_failure_old(app: u32) -> Vec<u8> {
    let mut out = eresult::FAIL.to_le_bytes().to_vec();
    out.extend_from_slice(&app.to_le_bytes());
    out.resize(8 + PROOF_KEY_MAX, 0);
    out
}

/// No CD keys; fails at once.
extern "C" fn request_proof_key(this: *mut Iface, app: u32) {
    guard("RequestAppProofOfPurchaseKey", (), || {
        let (pipe, _) = pipe_user(this);
        state().post_callback(pipe, PROOF_KEY, &proof_key_failure(app));
    });
}

extern "C" fn request_proof_key_old(this: *mut Iface, app: u32) {
    guard("RequestAppProofOfPurchaseKey_OLD", (), || {
        let (pipe, _) = pipe_user(this);
        state().post_callback(pipe, PROOF_KEY_OLD, &proof_key_failure_old(app));
    });
}

/// Game, its DLC, then app 0.
extern "C" fn request_all_proof_keys(this: *mut Iface) {
    guard("RequestAllProofOfPurchaseKeys", (), || {
        let (pipe, user) = pipe_user(this);
        let mut apps = vec![licensing::app_id()];
        let dlcs = licensing::dlcs(pipe, user).unwrap_or_default();
        apps.extend(dlcs.iter().map(|d| d.app_id));
        apps.push(0);
        let mut st = state();
        for app in apps {
            st.post_callback(pipe, PROOF_KEY, &proof_key_failure(app));
        }
    });
}

/// Logs a verify hint; true online.
extern "C" fn mark_content_corrupt(_this: *mut Iface, missing_only: bool) -> bool {
    guard("MarkContentCorrupt", false, || {
        let app = licensing::app_id();
        if app == 0 {
            return false;
        }
        let what = if missing_only { "missing" } else { "corrupt" };
        log::line(&format!(
            "MarkContentCorrupt: game reports {what} files; run `aurelia verify {app}`"
        ));
        true
    })
}

/// Copies up to `max` depot ids.
fn copy_depots(pipe: HSteamPipe, user: i32, app: u32, out: *mut u32, max: u32) -> u32 {
    if out.is_null() {
        return 0;
    }
    let depots = licensing::app_info(pipe, user, app)
        .filter(|i| !i.install_dir.is_empty())
        .map(|i| i.depots)
        .unwrap_or_default();
    let n = depots.len().min(usize::try_from(max).unwrap_or(0));
    // SAFETY: caller passes `max` slots.
    unsafe { std::ptr::copy_nonoverlapping(depots.as_ptr(), out, n) };
    u32::try_from(n).unwrap_or(0)
}

extern "C" fn installed_depots(this: *mut Iface, app: u32, out: *mut u32, max: u32) -> u32 {
    guard("GetInstalledDepots", 0, || {
        let (pipe, user) = pipe_user(this);
        copy_depots(pipe, user, app, out, max)
    })
}

/// Version 005: the game's own.
extern "C" fn installed_depots_005(this: *mut Iface, out: *mut u32, max: u32) -> u32 {
    guard("GetInstalledDepots", 0, || {
        let (pipe, user) = pipe_user(this);
        copy_depots(pipe, user, licensing::app_id(), out, max)
    })
}

/// `FileDetailsResult_t` for `path`.
pub fn file_details(path: &std::path::Path) -> Vec<u8> {
    let mut out = vec![0u8; 36];
    let hashed = std::fs::File::open(path).and_then(|mut file| {
        if !file.metadata()?.is_file() {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        let mut sha = sha1_smol::Sha1::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut size = 0u64;
        loop {
            let n = std::io::Read::read(&mut file, &mut buf)?;
            if n == 0 {
                break;
            }
            sha.update(&buf[..n]);
            size += n as u64;
        }
        Ok((size, sha.digest().bytes()))
    });
    let result = match hashed {
        Ok((size, digest)) => {
            out[4..12].copy_from_slice(&size.to_le_bytes());
            out[12..32].copy_from_slice(&digest);
            eresult::OK
        }
        Err(_) => ERESULT_FILE_NOT_FOUND,
    };
    out[..4].copy_from_slice(&result.to_le_bytes());
    out
}

/// Hashes the local file off-thread.
extern "C" fn get_file_details(this: *mut Iface, name: *const c_char) -> SteamApiCall {
    guard("GetFileDetails", API_CALL_INVALID, || {
        let (pipe, _) = pipe_user(this);
        let call = state().start_call(pipe);
        if call == API_CALL_INVALID {
            return call;
        }
        let path = (!name.is_null())
            // SAFETY: caller passes a C string.
            .then(|| {
                unsafe { CStr::from_ptr(name) }
                    .to_string_lossy()
                    .into_owned()
            })
            .filter(|p| !p.is_empty())
            .map(PathBuf::from);
        let online = licensing::app_id() != 0;
        let work = move || {
            let data = match path {
                Some(path) if online => file_details(&path),
                Some(_) => {
                    let mut out = vec![0u8; 36];
                    out[..4].copy_from_slice(&eresult::NO_CONNECTION.to_le_bytes());
                    out
                }
                None => {
                    let mut out = vec![0u8; 36];
                    out[..4].copy_from_slice(&ERESULT_FILE_NOT_FOUND.to_le_bytes());
                    out
                }
            };
            state().finish_call(call, FILE_DETAILS, &data, false);
        };
        if std::thread::Builder::new()
            .name("aurelia-file-sha".into())
            .spawn(work)
            .is_err()
        {
            let mut out = vec![0u8; 36];
            out[..4].copy_from_slice(&eresult::FAIL.to_le_bytes());
            state().finish_call(call, FILE_DETAILS, &out, true);
        }
        call
    })
}

/// Join command line from Aurelia.
pub fn launch_command_line_text() -> String {
    std::env::var(LAUNCH_COMMAND_LINE_ENV).unwrap_or_default()
}

/// Copied bytes with NUL, else 0.
extern "C" fn launch_command_line(_this: *mut Iface, out: *mut c_char, cap: c_int) -> c_int {
    guard("GetLaunchCommandLine", 0, || {
        let text = launch_command_line_text();
        let cap = usize::try_from(cap).unwrap_or(0);
        // SAFETY: caller passes `cap` bytes.
        let n = unsafe { licensing::copy_c_string(&text, out, cap) };
        if text.is_empty() {
            return 0;
        }
        c_int::try_from(n).unwrap_or(0)
    })
}

/// No steam:// URLs, so none.
extern "C" fn launch_query_param(_this: *mut Iface, _key: *const c_char) -> *const c_char {
    c"".as_ptr()
}

extern "C" fn num_betas(this: *mut Iface, available: *mut c_int, private: *mut c_int) -> c_int {
    guard("GetNumBetas", 0, || {
        let (pipe, user) = pipe_user(this);
        let list = licensing::betas(pipe, user).unwrap_or_default();
        let count = |private: bool| {
            let n = list.iter().filter(|b| is_private(b) == private).count();
            c_int::try_from(n).unwrap_or(c_int::MAX)
        };
        for (out, value) in [(available, count(false)), (private, count(true))] {
            if !out.is_null() {
                // SAFETY: caller passes valid pointers.
                unsafe { *out = value };
            }
        }
        c_int::try_from(list.len()).unwrap_or(c_int::MAX)
    })
}

fn is_private(beta: &Beta) -> bool {
    beta.flags & beta_flag::PRIVATE != 0
}

/// Where `GetBetaInfo` writes.
struct BetaOut {
    flags: *mut u32,
    build_id: *mut u32,
    name: *mut c_char,
    name_cap: c_int,
    description: *mut c_char,
    description_cap: c_int,
    updated: *mut u32,
}

fn beta_info(this: *mut Iface, index: c_int, out: &BetaOut) -> bool {
    let (pipe, user) = pipe_user(this);
    let beta = usize::try_from(index)
        .ok()
        .and_then(|i| licensing::betas(pipe, user)?.get(i).cloned());
    let Some(beta) = beta else {
        return false;
    };
    // SAFETY: caller passes valid pointers.
    unsafe {
        for (ptr, value) in [
            (out.flags, beta.flags),
            (out.build_id, beta.build_id),
            (out.updated, beta.time_updated),
        ] {
            if !ptr.is_null() {
                *ptr = value;
            }
        }
        let cap = |c: c_int| usize::try_from(c).unwrap_or(0);
        licensing::copy_c_string(&beta.name, out.name, cap(out.name_cap));
        licensing::copy_c_string(&beta.description, out.description, cap(out.description_cap));
    }
    true
}

/// Version 008 without the time.
#[allow(clippy::too_many_arguments)]
extern "C" fn beta_info_008(
    this: *mut Iface,
    index: c_int,
    flags: *mut u32,
    build_id: *mut u32,
    name: *mut c_char,
    name_cap: c_int,
    description: *mut c_char,
    description_cap: c_int,
) -> bool {
    guard("GetBetaInfo", false, || {
        let out = BetaOut {
            flags,
            build_id,
            name,
            name_cap,
            description,
            description_cap,
            updated: std::ptr::null_mut(),
        };
        beta_info(this, index, &out)
    })
}

#[allow(clippy::too_many_arguments)]
extern "C" fn beta_info_009(
    this: *mut Iface,
    index: c_int,
    flags: *mut u32,
    build_id: *mut u32,
    name: *mut c_char,
    name_cap: c_int,
    description: *mut c_char,
    description_cap: c_int,
    updated: *mut u32,
) -> bool {
    guard("GetBetaInfo", false, || {
        let out = BetaOut {
            flags,
            build_id,
            name,
            name_cap,
            description,
            description_cap,
            updated,
        };
        beta_info(this, index, &out)
    })
}

/// Listed public branches only.
extern "C" fn set_active_beta(this: *mut Iface, name: *const c_char) -> bool {
    guard("SetActiveBeta", false, || {
        let (pipe, user) = pipe_user(this);
        if name.is_null() {
            return false;
        }
        // SAFETY: caller passes a C string.
        let Ok(name) = unsafe { CStr::from_ptr(name) }.to_str() else {
            return false;
        };
        let listed = licensing::betas(pipe, user)
            .is_some_and(|l| l.iter().any(|b| b.name == name && !is_private(b)));
        listed && licensing::set_beta(pipe, user, name)
    })
}

/// Implemented apps slot by name.
pub fn method(version: &str, name: &str) -> Option<Slot> {
    let slot = match name {
        "BIsSubscribed" => is_subscribed as Slot,
        "BIsSubscribedApp" => is_subscribed_app as Slot,
        "BIsDlcInstalled" => is_dlc_installed as Slot,
        "GetDLCCount" => dlc_count as Slot,
        "BGetDLCDataByIndex" => dlc_data_by_index as Slot,
        "GetCurrentGameLanguage" => current_game_language as Slot,
        "GetAppInstallDir" => app_install_dir as Slot,
        "GetAvailableGameLanguages" => available_game_languages as Slot,
        "BIsAppInstalled" => is_app_installed as Slot,
        "GetAppBuildId" => app_build_id as Slot,
        "GetCurrentBetaName" => current_beta_name as Slot,
        "GetAppOwner" => app_owner as Slot,
        "BIsSubscribedFromFamilySharing" => subscribed_from_family_sharing as Slot,
        "BIsLowViolence" | "BIsCybercafe" | "BIsVACBanned" | "BIsSubscribedFromFreeWeekend" => {
            unknown_false as Slot
        }
        "BIsTimedTrial" => timed_trial as Slot,
        "SetDlcContext" => accept_app as Slot,
        "SetGamePerformanceSetting" => ignore_setting as Slot,
        "SetGameRenderResolution" => ignore_resolution as Slot,
        "GetEarliestPurchaseUnixTime" => earliest_purchase as Slot,
        "InstallDLC" => install_dlc as Slot,
        "UninstallDLC" => uninstall_dlc as Slot,
        "GetDlcDownloadProgress" => dlc_download_progress as Slot,
        "RequestAppProofOfPurchaseKey" => request_proof_key as Slot,
        "RequestAppProofOfPurchaseKey_OLD" => request_proof_key_old as Slot,
        "RequestAllProofOfPurchaseKeys" => request_all_proof_keys as Slot,
        "MarkContentCorrupt" => mark_content_corrupt as Slot,
        "GetInstalledDepots" if version.ends_with("005") => installed_depots_005 as Slot,
        "GetInstalledDepots" => installed_depots as Slot,
        "GetFileDetails" => get_file_details as Slot,
        "GetLaunchCommandLine" => launch_command_line as Slot,
        "GetLaunchQueryParam" => launch_query_param as Slot,
        "GetNumBetas" => num_betas as Slot,
        "GetBetaInfo" if version.ends_with("008") => beta_info_008 as Slot,
        "GetBetaInfo" => beta_info_009 as Slot,
        "SetActiveBeta" => set_active_beta as Slot,
        _ => return None,
    };
    Some(slot)
}

#[allow(clippy::too_many_arguments)]
extern "C" fn ownership_ticket_data(
    this: *mut Iface,
    app: u32,
    out: *mut c_void,
    cap: u32,
    app_at: *mut u32,
    steam_id_at: *mut u32,
    signature_at: *mut u32,
    signature_len: *mut u32,
) -> u32 {
    guard("GetAppOwnershipTicketData", 0, || {
        let (pipe, user) = pipe_user(this);
        let Some(ticket) = licensing::ownership_ticket(pipe, user, app) else {
            return 0;
        };
        let Some(layout) = licensing::ticket_layout(&ticket, app, licensing::steam_id()) else {
            return 0;
        };
        if out.is_null() || usize::try_from(cap).is_ok_and(|c| c < ticket.len()) {
            return 0;
        }
        let as_u32 = |n: usize| u32::try_from(n).unwrap_or(0);
        // SAFETY: caller passes `cap` bytes, pointers.
        unsafe {
            std::ptr::copy_nonoverlapping(ticket.as_ptr(), out.cast::<u8>(), ticket.len());
            for (ptr, value) in [
                (app_at, TICKET_APP_ID_AT),
                (steam_id_at, TICKET_STEAM_ID_AT),
                (signature_at, layout.signature_at),
                (signature_len, layout.signature_len),
            ] {
                if !ptr.is_null() {
                    *ptr = as_u32(value);
                }
            }
        }
        as_u32(ticket.len())
    })
}

/// Implemented app ticket slot.
pub fn ticket_method(name: &str) -> Option<Slot> {
    (name == "GetAppOwnershipTicketData").then_some(ownership_ticket_data as Slot)
}

#[cfg(test)]
#[path = "apps_tests.rs"]
mod tests;
