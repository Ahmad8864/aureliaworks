//! `ActiveProcess\pid` save and restore.

use std::ffi::c_void;
use std::io::{Error, Result};

type Hkey = *mut c_void;

const HKEY_CURRENT_USER: Hkey = 0x8000_0001_usize as Hkey;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_DWORD: u32 = 4;
const ERROR_SUCCESS: i32 = 0;
const ERROR_FILE_NOT_FOUND: i32 = 2;

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegCreateKeyExW(
        key: Hkey,
        sub_key: *const u16,
        reserved: u32,
        class: *const u16,
        options: u32,
        sam: u32,
        security: *const c_void,
        result: *mut Hkey,
        disposition: *mut u32,
    ) -> i32;
    fn RegQueryValueExW(
        key: Hkey,
        name: *const u16,
        reserved: *mut u32,
        kind: *mut u32,
        data: *mut u8,
        len: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        key: Hkey,
        name: *const u16,
        reserved: u32,
        kind: u32,
        data: *const u8,
        len: u32,
    ) -> i32;
    fn RegDeleteValueW(key: Hkey, name: *const u16) -> i32;
    fn RegCloseKey(key: Hkey) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn check(code: i32) -> Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(Error::from_raw_os_error(code))
    }
}

/// Open `ActiveProcess` key.
struct Key(Hkey);

impl Key {
    fn open() -> Result<Self> {
        let path = wide(r"Software\Valve\Steam\ActiveProcess");
        let mut key: Hkey = std::ptr::null_mut();
        // SAFETY: valid strings and out pointers.
        check(unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                std::ptr::null(),
                &mut key,
                std::ptr::null_mut(),
            )
        })?;
        Ok(Self(key))
    }

    fn pid(&self) -> Result<Option<u32>> {
        let name = wide("pid");
        let (mut kind, mut value, mut len) = (0u32, 0u32, 4u32);
        // SAFETY: four-byte buffer, len matches.
        let code = unsafe {
            RegQueryValueExW(
                self.0,
                name.as_ptr(),
                std::ptr::null_mut(),
                &mut kind,
                (&raw mut value).cast(),
                &mut len,
            )
        };
        if code == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(code)?;
        Ok((kind == REG_DWORD && len == 4).then_some(value))
    }

    fn set_pid(&self, pid: u32) -> Result<()> {
        let name = wide("pid");
        // SAFETY: four bytes of data.
        check(unsafe {
            RegSetValueExW(
                self.0,
                name.as_ptr(),
                0,
                REG_DWORD,
                (&raw const pid).cast(),
                4,
            )
        })
    }

    fn delete_pid(&self) -> Result<()> {
        let name = wide("pid");
        // SAFETY: valid key and name.
        match unsafe { RegDeleteValueW(self.0, name.as_ptr()) } {
            ERROR_FILE_NOT_FOUND => Ok(()),
            code => check(code),
        }
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: key from RegCreateKeyExW.
        unsafe { RegCloseKey(self.0) };
    }
}

/// Writes `pid`; returns the old one.
pub fn swap_pid(pid: u32) -> Result<Option<u32>> {
    let key = Key::open()?;
    let old = key.pid()?;
    key.set_pid(pid)?;
    Ok(old)
}

/// Puts back `old` if still ours.
pub fn restore_pid(ours: u32, old: Option<u32>) -> Result<()> {
    let key = Key::open()?;
    if key.pid()? != Some(ours) {
        return Ok(());
    }
    match old {
        Some(old) => key.set_pid(old),
        None => key.delete_pid(),
    }
}
