//! Daemon paths as games see them.

/// Unix path as Wine `Z:` path.
pub fn wine_path(path: &str) -> String {
    match path.strip_prefix('/') {
        Some(rest) => format!("Z:\\{}", rest.replace('/', "\\")),
        None => path.to_owned(),
    }
}

/// Daemon path in this build's form.
pub fn host_path(path: &str) -> String {
    if cfg!(windows) {
        wine_path(path)
    } else {
        path.to_owned()
    }
}

/// Game path as the daemon sees it.
#[cfg(not(windows))]
pub fn unix_path(path: &str) -> Option<String> {
    Some(path.to_owned())
}

/// Game path as the daemon sees it.
///
/// Wine knows its drives; `Z:` is root.
#[cfg(windows)]
pub fn unix_path(path: &str) -> Option<String> {
    use std::ffi::{CStr, c_char, c_void};
    use std::os::windows::ffi::OsStrExt;

    type ToUnix = unsafe extern "C" fn(*const u16) -> *mut c_char;
    unsafe extern "system" {
        fn GetModuleHandleA(name: *const c_char) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *const c_void;
        fn GetProcessHeap() -> *mut c_void;
        fn HeapFree(heap: *mut c_void, flags: u32, data: *mut c_void) -> i32;
    }
    let wide: Vec<u16> = std::ffi::OsStr::new(path)
        .encode_wide()
        .chain([0])
        .collect();
    // SAFETY: kernel32 is always loaded.
    let convert = unsafe {
        let module = GetModuleHandleA(c"kernel32.dll".as_ptr());
        GetProcAddress(module, c"wine_get_unix_file_name".as_ptr())
    };
    if convert.is_null() {
        return drive_z(path);
    }
    // SAFETY: Wine's documented signature.
    unsafe {
        let convert: ToUnix = std::mem::transmute(convert);
        let found = convert(wide.as_ptr());
        if found.is_null() {
            return drive_z(path);
        }
        let out = CStr::from_ptr(found).to_str().ok().map(str::to_owned);
        HeapFree(GetProcessHeap(), 0, found.cast());
        out
    }
}

/// `Z:` path back to Unix.
#[cfg(any(windows, test))]
pub fn drive_z(path: &str) -> Option<String> {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let rest = path
        .strip_prefix("Z:")
        .or_else(|| path.strip_prefix("z:"))?;
    Some(rest.replace('\\', "/"))
}

#[cfg(test)]
#[path = "host_path_tests.rs"]
mod tests;
