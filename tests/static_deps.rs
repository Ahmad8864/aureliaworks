//! Self-contained library: deps, exports, loading.
#![cfg(target_os = "linux")]
#![cfg(feature = "networking")]

mod common;

use std::collections::BTreeSet;
use std::ffi::{CString, c_int, c_void};
use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;

/// Libraries a distro always has.
const ALLOWED: [&str; 6] = [
    "libc.so.6",
    "libm.so.6",
    "libstdc++.so.6",
    "libgcc_s.so.1",
    "ld-linux-x86-64.so.2",
    "ld-linux.so.2",
];

/// Entry points loaders resolve.
const STEAM_EXPORTS: [&str; 7] = [
    "CreateInterface",
    "Steam_BGetCallback",
    "Steam_FreeLastCallback",
    "Steam_GetAPICallResult",
    "Steam_IsKnownInterface",
    "Steam_NotifyMissingInterface",
    "Steam_ReleaseThreadLocalMemory",
];

/// Distro libprotobuf of our word size.
const HOST_PROTOBUF: &[&str] = if cfg!(target_pointer_width = "64") {
    &["/usr/lib/libprotobuf.so", "/usr/lib64/libprotobuf.so"]
} else {
    &["/usr/lib32/libprotobuf.so"]
};

/// Interpreters in our ELF header.
const INTERPRETERS: &[&str] = if cfg!(target_pointer_width = "64") {
    &["/lib64/ld-linux-x86-64.so.2", "/lib/ld-linux-x86-64.so.2"]
} else {
    &["/lib/ld-linux.so.2"]
};

/// Env var naming the library.
const SO_ENV: &str = "AURELIA_SW_TEST_SO";
const RTLD_GLOBAL: c_int = 0x100;

fn tool(name: &str, args: &[&str], so: &Path) -> Option<String> {
    let out = Command::new(name).args(args).arg(so).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn needs_only_system_libraries_and_exports_steam_symbols() {
    let so = build_so();
    let Some(dynamic) = tool("readelf", &["-d", "-W"], &so) else {
        eprintln!("skipping: readelf missing");
        return;
    };
    let needed: Vec<&str> = dynamic
        .lines()
        .filter(|l| l.contains("(NEEDED)"))
        .filter_map(|l| l.split('[').nth(1)?.split(']').next())
        .collect();
    for lib in &needed {
        assert!(ALLOWED.contains(lib), "unexpected dependency {lib}");
    }
    assert!(
        !needed
            .iter()
            .any(|l| l.contains("protobuf") || l.contains("crypto"))
    );

    let symbols = tool("nm", &["-D", "--defined-only"], &so).expect("nm");
    let exported: BTreeSet<&str> = symbols
        .lines()
        .filter_map(|l| l.split_whitespace().nth(2))
        .collect();
    let steam: BTreeSet<&str> = STEAM_EXPORTS.into_iter().collect();
    // Test builds add their hooks.
    let extra: Vec<&&str> = exported
        .iter()
        .filter(|s| !steam.contains(*s) && !s.starts_with("Aureliaworks_Test"))
        .collect();
    assert!(extra.is_empty(), "unexpected exports {extra:?}");
    assert!(steam.is_subset(&exported));

    // Nothing left for the host.
    let undefined = tool("nm", &["-D", "--undefined-only"], &so).expect("nm");
    let leaked: Vec<&str> = undefined
        .lines()
        .filter(|l| {
            ["google", "protobuf", "absl", "EVP_", "OPENSSL", "CRYPTO_"]
                .iter()
                .any(|n| l.contains(n))
        })
        .collect();
    assert!(leaked.is_empty(), "unresolved {leaked:?}");
}

/// Runs an ignored test as child.
fn run_child(test: &str, so: &Path, wrap: &[String]) -> std::process::Output {
    let exe = std::env::current_exe().unwrap();
    let mut cmd = match wrap.split_first() {
        Some((first, rest)) => {
            let mut c = Command::new(first);
            c.args(rest).arg(&exe);
            c
        }
        None => Command::new(&exe),
    };
    cmd.args(["--ignored", "--exact", test, "--nocapture"])
        .env(SO_ENV, so)
        .output()
        .unwrap()
}

/// Opens the library; panics on failure.
fn open(path: &Path, flags: c_int) -> *mut c_void {
    let c = CString::new(path.to_str().unwrap()).unwrap();
    let handle = unsafe { dlopen(c.as_ptr(), flags) };
    if handle.is_null() {
        let err = unsafe { std::ffi::CStr::from_ptr(dlerror()) };
        panic!("dlopen {}: {err:?}", path.display());
    }
    handle
}

/// The client interface answers.
fn client_works(handle: *mut c_void) {
    let name = CString::new("CreateInterface").unwrap();
    let sym = unsafe { dlsym(handle, name.as_ptr()) };
    assert!(!sym.is_null());
    let create: CreateInterface = unsafe { std::mem::transmute(sym) };
    let v = CString::new("SteamClient020").unwrap();
    assert!(!unsafe { create(v.as_ptr(), std::ptr::null_mut()) }.is_null());
}

#[test]
#[ignore = "child process"]
fn child_load() {
    let so = PathBuf::from(std::env::var_os(SO_ENV).expect("library path"));
    client_works(open(&so, RTLD_NOW));
    println!("child-ok");
}

#[test]
#[ignore = "child process"]
fn child_two_copies() {
    let so = PathBuf::from(std::env::var_os(SO_ENV).expect("library path"));
    // A game using host protobuf.
    for host in HOST_PROTOBUF {
        if Path::new(host).exists() {
            open(Path::new(host), RTLD_NOW | RTLD_GLOBAL);
            break;
        }
    }
    let dir = so.parent().unwrap().join("second-copy");
    std::fs::create_dir_all(&dir).unwrap();
    let copy = dir.join("libsteamclient.so");
    std::fs::copy(&so, &copy).unwrap();
    let a = open(&so, RTLD_NOW | RTLD_GLOBAL);
    let b = open(&copy, RTLD_NOW);
    assert_ne!(a, b, "two separate copies");
    client_works(a);
    client_works(b);
    println!("child-ok");
}

#[test]
fn two_copies_and_host_protobuf_do_not_abort() {
    let so = build_so();
    let out = run_child("child_two_copies", &so, &[]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("child-ok"), "{out:?}");
}

/// Library paths a binary loads.
fn ldd_paths(bin: &Path) -> Vec<PathBuf> {
    let text = tool("ldd", &[], bin).expect("ldd");
    text.lines()
        .filter_map(|l| {
            let path = match l.split_once("=>") {
                Some((_, rest)) => rest.split_whitespace().next()?,
                None => l.split_whitespace().next()?,
            };
            path.starts_with('/').then(|| PathBuf::from(path))
        })
        .collect()
}

#[test]
fn loads_in_sandbox_with_system_libraries_only() {
    let so = build_so();
    let exe = std::env::current_exe().unwrap();
    let probe = Command::new("bwrap")
        .args(["--dev-bind", "/", "/", "true"])
        .status();
    if !probe.is_ok_and(|s| s.success()) {
        eprintln!("skipping: bwrap unusable");
        return;
    }
    let mut libs: BTreeSet<PathBuf> = ldd_paths(&so).into_iter().collect();
    for lib in &libs {
        let name = lib.file_name().unwrap().to_str().unwrap();
        assert!(ALLOWED.contains(&name), "library needs {name}");
    }
    libs.extend(ldd_paths(&exe));
    let mut wrap: Vec<String> = ["bwrap", "--tmpfs", "/", "--proc", "/proc", "--dev", "/dev"]
        .map(String::from)
        .to_vec();
    let mut bind = |path: &Path| {
        let p = path.to_string_lossy().into_owned();
        // Real file at the link path.
        let real = std::fs::canonicalize(path).unwrap();
        wrap.extend(["--ro-bind".into(), real.to_string_lossy().into_owned(), p]);
    };
    for lib in &libs {
        bind(lib);
    }
    // Interpreter path from the ELF header.
    for interp in INTERPRETERS {
        if Path::new(interp).exists() {
            bind(Path::new(interp));
        }
    }
    bind(&so);
    bind(&exe);
    wrap.push("--".into());
    let out = run_child("child_load", &so, &wrap);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("child-ok"), "{out:?}");
}
