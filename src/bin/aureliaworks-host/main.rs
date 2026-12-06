//! Keeps a live Steam pid.

#[cfg(windows)]
mod job;
#[cfg(windows)]
mod registry;

#[cfg(windows)]
fn main() {
    std::process::exit(run());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("aureliaworks-host: Windows only");
    std::process::exit(2);
}

/// Log prefix for host lines.
#[cfg(windows)]
const PREFIX: &str = "[aureliaworks-host]";

#[cfg(windows)]
fn run() -> i32 {
    use std::path::Path;
    use std::process::Command;

    let mut args = std::env::args_os().skip(1);
    let Some(game) = args.next() else {
        eprintln!("{PREFIX} usage: aureliaworks-host.exe <game.exe> [args...]");
        return 2;
    };
    // Children inherit our job.
    let job = match job::Job::adopt_self() {
        Ok(job) => Some(job),
        Err(e) => {
            eprintln!("{PREFIX} no job object, waiting on the game only: {e}");
            None
        }
    };
    let saved = registry::swap_pid(std::process::id());
    if let Err(e) = &saved {
        eprintln!("{PREFIX} could not write ActiveProcess pid: {e}");
    }
    let mut cmd = Command::new(&game);
    cmd.args(args);
    if let Some(dir) = Path::new(&game)
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
    {
        cmd.current_dir(dir);
    }
    let code = match cmd.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("{PREFIX} could not start {}: {e}", game.to_string_lossy());
            1
        }
    };
    if let Some(job) = &job {
        job.wait_for_others();
    }
    if let Ok(old) = saved
        && let Err(e) = registry::restore_pid(std::process::id(), old)
    {
        eprintln!("{PREFIX} could not restore ActiveProcess pid: {e}");
    }
    code
}
