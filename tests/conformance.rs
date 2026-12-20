//! Probe answers against a fake daemon.
#![cfg(all(target_os = "linux", target_arch = "x86_64", feature = "networking"))]

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;

const SID: u64 = 76_561_197_960_287_930;
/// Rewrites the checked-in answers.
const UPDATE: &str = "AURELIAWORKS_UPDATE_CONFORMANCE";

fn build_probe() -> PathBuf {
    let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("probe");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = Command::new(cargo)
        .args(["build", "-p", "aureliaworks-probe", "--manifest-path"])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .status()
        .unwrap();
    assert!(status.success(), "probe build failed");
    target.join("debug").join("aureliaworks-probe")
}

#[test]
fn stand_in_answers_as_recorded() {
    let dir = std::env::temp_dir().join(format!("aureliaworks-probe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("daemon.sock");
    fake_daemon_answering(&socket, ipc::welcome::OK, SID, |_, _, _| {
        (ipc::status::UNSUPPORTED, Vec::new())
    });
    let out = dir.join("answers.txt");
    let status = Command::new(build_probe())
        .arg("run")
        .arg(build_so())
        .arg(&out)
        .env(ipc::SOCKET_ENV, &socket)
        .env("AURELIAWORKS_LOG", dir.join("log.txt"))
        .env("HOME", &dir)
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("LC_ALL", "C")
        .current_dir(&dir)
        .status()
        .unwrap();
    assert!(status.success(), "probe failed");
    let answers = std::fs::read_to_string(&out)
        .unwrap()
        .replace(dir.to_str().unwrap(), "<dir>");
    let _ = std::fs::remove_dir_all(&dir);

    let recorded = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/conformance.txt");
    if std::env::var_os(UPDATE).is_some() {
        std::fs::write(&recorded, &answers).unwrap();
    }
    for bad in ["crashed", "timed out"] {
        let lines: Vec<&str> = answers.lines().filter(|l| l.ends_with(bad)).collect();
        assert!(lines.is_empty(), "{lines:#?}");
    }
    let expected = std::fs::read_to_string(&recorded).unwrap();
    let changed: Vec<_> = expected
        .lines()
        .zip(answers.lines())
        .filter(|(a, b)| a != b)
        .take(20)
        .collect();
    assert!(
        changed.is_empty() && expected.lines().count() == answers.lines().count(),
        "answers changed; rerun with {UPDATE}=1 if intended: {changed:#?}"
    );
}
