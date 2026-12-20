//! Conformance probe for steamclient.so.
//!
//! Calls read-only methods, compares two runs.

mod compare;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod probe;
mod returns;

use std::process::ExitCode;

const USAGE: &str = "usage:
  aureliaworks-probe run <steamclient.so> <output.txt> [app id, default 480]
  aureliaworks-probe diff <valve.txt> <stand-in.txt> [accepted.txt]

`run` needs a running Steam client (Valve's library) or Aurelia daemon.
The output names your account, friends and folders: do not share it.";

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn run(args: &[&str]) -> Result<ExitCode, String> {
    match args {
        ["child", lib, out, skip] => {
            let skip = skip.parse().map_err(|_| "bad skip count")?;
            probe::child(lib, out, skip).map(|()| ExitCode::SUCCESS)
        }
        ["run", lib, out] => probe::run(lib, out, "480").map(|()| ExitCode::SUCCESS),
        ["run", lib, out, app] => probe::run(lib, out, app).map(|()| ExitCode::SUCCESS),
        _ => Err(USAGE.into()),
    }
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn run(_args: &[&str]) -> Result<ExitCode, String> {
    Err(format!("`run` needs x86_64 Linux\n{USAGE}"))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args.as_slice() {
        ["diff", valve, ours] => compare::files(valve, ours, None),
        ["diff", valve, ours, accepted] => compare::files(valve, ours, Some(accepted)),
        other => run(other),
    };
    done.unwrap_or_else(|e| {
        eprintln!("{e}");
        ExitCode::from(2)
    })
}
