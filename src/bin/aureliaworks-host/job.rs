//! Job object around the game tree.

use std::ffi::c_void;
use std::io::{Error, Result};
use std::time::Duration;

type Handle = *mut c_void;

/// `JobObjectBasicAccountingInformation`.
const BASIC_ACCOUNTING: i32 = 1;
/// Poll step while children run.
const POLL: Duration = Duration::from_millis(250);

#[repr(C)]
#[derive(Default)]
struct BasicAccounting {
    total_user_time: i64,
    total_kernel_time: i64,
    this_period_user_time: i64,
    this_period_kernel_time: i64,
    total_page_faults: u32,
    total_processes: u32,
    active_processes: u32,
    total_terminated: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(security: *const c_void, name: *const u16) -> Handle;
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn QueryInformationJobObject(
        job: Handle,
        class: i32,
        info: *mut c_void,
        len: u32,
        ret_len: *mut u32,
    ) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
}

/// Job holding us and the game.
pub struct Job(Handle);

impl Job {
    /// New job holding this process.
    pub fn adopt_self() -> Result<Self> {
        // SAFETY: unnamed job, default security.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(Error::last_os_error());
        }
        let job = Self(handle);
        // SAFETY: both handles are valid.
        if unsafe { AssignProcessToJobObject(job.0, GetCurrentProcess()) } == 0 {
            return Err(Error::last_os_error());
        }
        Ok(job)
    }

    fn active(&self) -> Option<u32> {
        let mut info = BasicAccounting::default();
        let len = u32::try_from(size_of::<BasicAccounting>()).ok()?;
        // SAFETY: buffer matches the class.
        let ok = unsafe {
            QueryInformationJobObject(
                self.0,
                BASIC_ACCOUNTING,
                (&raw mut info).cast(),
                len,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(info.active_processes)
    }

    /// Waits until only we remain.
    pub fn wait_for_others(&self) {
        while self.active().is_some_and(|n| n > 1) {
            std::thread::sleep(POLL);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: handle from CreateJobObjectW.
        unsafe { CloseHandle(self.0) };
    }
}
