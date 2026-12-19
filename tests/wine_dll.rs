//! Windows DLL and host under Wine.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::mpsc;
use std::time::Duration;

use aureliaworks_abi::slots;

const TRIPLE: &str = "x86_64-pc-windows-gnu";
const SID: u64 = 76_561_197_960_287_930;
const TOKEN: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
const TOKEN_FRAME: u8 = 0x24;
const HELLO: u8 = 0x21;
const REQUEST: u8 = 0x22;
const WELCOME: u8 = 0x31;
const RESPONSE: u8 = 0x32;
const UNSUPPORTED: u8 = 3;
const ACTIVE_PROCESS: &str = r"HKCU\Software\Valve\Steam\ActiveProcess";

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|d| d.join(program).is_file()))
}

/// Throwaway prefix, never a real one.
fn prefix() -> PathBuf {
    let home = std::env::var_os("HOME").expect("HOME");
    PathBuf::from(home).join(".cache/aureliaworks-wine-e2e")
}

fn wine_path(path: &Path) -> String {
    format!("Z:{}", path.display()).replace('/', "\\")
}

fn wine() -> Command {
    let mut cmd = Command::new("wine");
    cmd.env("WINEPREFIX", prefix())
        .env("WINEDEBUG", "-all")
        .env("WINEDLLOVERRIDES", "mscoree,mshtml=")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY");
    cmd
}

fn build(dir: &Path) -> (PathBuf, PathBuf) {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = Command::new(cargo)
        .args(["build", "--lib", "--bin", "aureliaworks-host"])
        .args(["--features", "test-hooks"])
        .args(["--target", TRIPLE, "--manifest-path"])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .arg("--target-dir")
        .arg(dir)
        .status()
        .unwrap();
    assert!(status.success(), "Windows build failed");
    let out = dir.join(TRIPLE).join("debug");
    (
        out.join("steamclient.dll"),
        out.join("aureliaworks-host.exe"),
    )
}

fn compile_probe(dir: &Path) -> PathBuf {
    let exe = dir.join("wine_probe.exe");
    let status = Command::new("x86_64-w64-mingw32-gcc")
        .arg("-O1")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/wine_probe.c"
        ))
        .arg("-o")
        .arg(&exe)
        .status()
        .unwrap();
    assert!(status.success(), "probe build failed");
    exe
}

fn index(version: &str, method: &str) -> String {
    slots(version)
        .unwrap()
        .iter()
        .position(|m| *m == method)
        .unwrap()
        .to_string()
}

fn write_frame(w: &mut impl Write, kind: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut buf = vec![kind];
    buf.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    buf.extend_from_slice(payload);
    w.write_all(&buf)
}

fn read_frame(r: &mut impl Read) -> std::io::Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 5];
    r.read_exact(&mut head)?;
    let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]);
    let mut payload = vec![0u8; len as usize];
    r.read_exact(&mut payload)?;
    Ok((head[0], payload))
}

/// What the fake daemon saw.
#[derive(Debug, PartialEq)]
enum Seen {
    BadToken,
    Hello(u32),
}

/// Token-checking daemon on loopback TCP.
fn fake_daemon() -> (String, mpsc::Receiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let tx = tx.clone();
            std::thread::spawn(move || serve(stream, &tx));
        }
    });
    (addr, rx)
}

fn serve(mut stream: TcpStream, tx: &mpsc::Sender<Seen>) {
    let token = read_frame(&mut stream);
    if !matches!(&token, Ok((TOKEN_FRAME, t)) if t == TOKEN.as_bytes()) {
        let _ = tx.send(Seen::BadToken);
        return;
    }
    let Ok((HELLO, hello)) = read_frame(&mut stream) else {
        return;
    };
    let _ = tx.send(Seen::Hello(u32::from_le_bytes(
        hello[4..8].try_into().unwrap(),
    )));
    let mut welcome = vec![0u8];
    welcome.extend_from_slice(&SID.to_le_bytes());
    welcome.extend_from_slice(&0u32.to_le_bytes());
    write_frame(&mut stream, WELCOME, &welcome).unwrap();
    while let Ok((kind, payload)) = read_frame(&mut stream) {
        if kind != REQUEST || payload.len() < 4 {
            continue;
        }
        let mut reply = payload[..4].to_vec();
        reply.push(UNSUPPORTED);
        if write_frame(&mut stream, RESPONSE, &reply).is_err() {
            return;
        }
    }
}

/// Probe arguments after the exe.
fn probe_args(dll: &Path, exit: u8) -> Vec<String> {
    vec![
        wine_path(dll),
        index("SteamClient020", "CreateSteamPipe"),
        index("SteamClient020", "ConnectToGlobalUser"),
        index("SteamClient020", "GetISteamUser"),
        index("SteamUser021", "GetSteamID"),
        "1".into(),
        exit.to_string(),
    ]
}

fn run(cmd: &mut Command, addr: &str, token: &str, log: &Path) -> (Output, String) {
    let out = cmd
        .env("AURELIAWORKS_DAEMON_TCP", addr)
        .env("AURELIAWORKS_TOKEN", token)
        .env("AURELIAWORKS_LOG", wine_path(log))
        .env("SteamAppId", "480")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).replace('\r', "");
    eprintln!("{stdout}{}", String::from_utf8_lossy(&out.stderr));
    (out, stdout)
}

fn reg(args: &[&str]) -> String {
    let out = wine().arg("reg").args(args).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn dll_and_host_work_under_wine() {
    if !on_path("wine") || !on_path("x86_64-w64-mingw32-gcc") {
        eprintln!("skipped: wine or x86_64-w64-mingw32-gcc missing");
        return;
    }
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("wine-dll");
    let (dll, host) = build(&dir);
    let work = dir.join(format!("run-{}", std::process::id()));
    std::fs::create_dir_all(&work).unwrap();
    let dll64 = work.join("steamclient64.dll");
    std::fs::copy(&dll, &dll64).unwrap();
    let probe = compile_probe(&work);
    let log = work.join("steamworks.log");
    let (addr, seen) = fake_daemon();
    let wait = |rx: &mpsc::Receiver<Seen>| rx.recv_timeout(Duration::from_secs(60)).unwrap();

    // Direct load with a good token.
    let mut cmd = wine();
    // Traced, to cover the Windows thunks.
    cmd.env("AURELIAWORKS_TRACE", "1");
    cmd.arg(&probe).args(probe_args(&dll64, 0));
    let (out, stdout) = run(&mut cmd, &addr, TOKEN, &log);
    assert_eq!(out.status.code(), Some(0), "probe failed");
    let traced = std::fs::read_to_string(&log).unwrap();
    assert!(
        traced.contains("ret  #1 SteamUser021::GetSteamID"),
        "{traced}"
    );
    assert!(stdout.contains("client=1 rc=0"));
    assert!(!stdout.contains("user=0"));
    assert!(stdout.contains(&format!("steam_id={SID} same_ptr=1")));
    assert!(stdout.contains("callback=1 id=4321 size=5 byte4=5"));
    assert_eq!(wait(&seen), Seen::Hello(480));
    assert!(log.is_file(), "log at the Z: path");

    // Wrong token: closed before welcome.
    let bad = "f".repeat(64);
    let mut cmd = wine();
    cmd.arg(&probe).args(probe_args(&dll64, 0));
    let (out, stdout) = run(&mut cmd, &addr, &bad, &log);
    assert_eq!(out.status.code(), Some(0));
    assert!(stdout.contains("user=0"), "refused without a welcome");
    assert_eq!(wait(&seen), Seen::BadToken);

    // Through the host: pid swapped, restored.
    reg(&[
        "add",
        ACTIVE_PROCESS,
        "/v",
        "pid",
        "/t",
        "REG_DWORD",
        "/d",
        "4242",
        "/f",
    ]);
    let mut cmd = wine();
    cmd.arg(&host)
        .arg(wine_path(&probe))
        .args(probe_args(&dll64, 7));
    let (out, stdout) = run(&mut cmd, &addr, TOKEN, &log);
    assert_eq!(out.status.code(), Some(7), "game exit code passed on");
    assert!(stdout.contains("steam_running=1"));
    assert_eq!(wait(&seen), Seen::Hello(480));
    let after = reg(&["query", ACTIVE_PROCESS, "/v", "pid"]);
    assert!(after.contains("0x1092"), "old pid restored: {after}");
    reg(&["delete", ACTIVE_PROCESS, "/v", "pid", "/f"]);
    let _ = std::fs::remove_dir_all(&work);
}
