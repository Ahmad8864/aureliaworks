//! Default audio source, via PulseAudio.
//!
//! PipeWire answers the same library.

use crate::voice_codec::FRAME;
#[cfg(any(target_os = "linux", test))]
use crate::voice_codec::RATE;

#[cfg(test)]
pub use fake::Microphone;
#[cfg(not(any(target_os = "linux", test)))]
pub use none::Microphone;
#[cfg(all(target_os = "linux", not(test)))]
pub use pulse::Microphone;

#[cfg(target_os = "linux")]
#[cfg_attr(test, allow(dead_code))]
mod pulse {
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::ptr::null;

    use super::{FRAME, RATE};

    const RECORD: c_int = 2;
    const S16LE: c_int = 3;

    #[repr(C)]
    struct SampleSpec {
        format: c_int,
        rate: u32,
        channels: u8,
    }

    #[repr(C)]
    struct BufferAttr {
        maxlength: u32,
        tlength: u32,
        prebuf: u32,
        minreq: u32,
        fragsize: u32,
    }

    type New = unsafe extern "C" fn(
        *const c_char,
        *const c_char,
        c_int,
        *const c_char,
        *const c_char,
        *const SampleSpec,
        *const c_void,
        *const BufferAttr,
        *mut c_int,
    ) -> *mut c_void;
    type ReadAudio = unsafe extern "C" fn(*mut c_void, *mut c_void, usize, *mut c_int) -> c_int;
    type Free = unsafe extern "C" fn(*mut c_void);

    /// Open recording stream.
    pub struct Microphone {
        stream: *mut c_void,
        read: ReadAudio,
        free: Free,
    }

    impl Microphone {
        /// Default source; may block briefly.
        pub fn open() -> Result<Self, String> {
            Self::open_at(None)
        }

        pub fn open_at(server: Option<&CStr>) -> Result<Self, String> {
            // SAFETY: the library stays loaded.
            unsafe {
                let name = c"libpulse-simple.so.0";
                let lib = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
                if lib.is_null() {
                    return Err("libpulse-simple.so.0 not found".into());
                }
                let symbol = |name: &CStr| {
                    let found = libc::dlsym(lib, name.as_ptr());
                    (!found.is_null())
                        .then_some(found)
                        .ok_or_else(|| format!("{} missing", name.to_string_lossy()))
                };
                let new: New = std::mem::transmute(symbol(c"pa_simple_new")?);
                let read: ReadAudio = std::mem::transmute(symbol(c"pa_simple_read")?);
                let free: Free = std::mem::transmute(symbol(c"pa_simple_free")?);
                let spec = SampleSpec {
                    format: S16LE,
                    rate: RATE,
                    channels: 1,
                };
                let attr = BufferAttr {
                    maxlength: u32::MAX,
                    tlength: u32::MAX,
                    prebuf: u32::MAX,
                    minreq: u32::MAX,
                    fragsize: FRAME as u32 * 2,
                };
                let mut error = 0;
                let stream = new(
                    server.map_or(null(), CStr::as_ptr),
                    c"Game voice chat".as_ptr(),
                    RECORD,
                    null(),
                    c"Voice".as_ptr(),
                    &spec,
                    null(),
                    &attr,
                    &mut error,
                );
                if stream.is_null() {
                    return Err(format!("no recording device (PulseAudio error {error})"));
                }
                Ok(Self { stream, read, free })
            }
        }

        /// Blocks until a frame is there.
        pub fn read(&mut self, pcm: &mut [i16; FRAME]) -> bool {
            let mut error = 0;
            let size = std::mem::size_of_val(pcm);
            // SAFETY: the buffer has `size` bytes.
            unsafe { (self.read)(self.stream, pcm.as_mut_ptr().cast(), size, &mut error) == 0 }
        }
    }

    impl Drop for Microphone {
        fn drop(&mut self) {
            // SAFETY: freed once.
            unsafe { (self.free)(self.stream) };
        }
    }

    #[cfg(test)]
    #[test]
    fn unreachable_server_is_an_error() {
        // Never touches a real microphone.
        let server = c"unix:/nonexistent/pulse";
        assert!(Microphone::open_at(Some(server)).is_err());
    }
}

#[cfg(not(any(target_os = "linux", test)))]
mod none {
    use super::FRAME;

    /// No capture on this platform.
    pub struct Microphone;

    impl Microphone {
        pub fn open() -> Result<Self, String> {
            Err("voice recording is not supported here".into())
        }

        pub fn read(&mut self, _pcm: &mut [i16; FRAME]) -> bool {
            false
        }
    }
}

/// Loud tone instead of hardware.
#[cfg(test)]
mod fake {
    use super::{FRAME, RATE};

    pub struct Microphone(usize);

    impl Microphone {
        pub fn open() -> Result<Self, String> {
            Ok(Self(0))
        }

        pub fn read(&mut self, pcm: &mut [i16; FRAME]) -> bool {
            for sample in pcm.iter_mut() {
                let t = self.0 as f32 / RATE as f32;
                *sample = ((t * 440.0 * std::f32::consts::TAU).sin() * 9000.0) as i16;
                self.0 += 1;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
            true
        }
    }
}
