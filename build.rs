//! Builds embedded GameNetworkingSockets.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(gns)");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=src/gns_shim.cpp");
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let wanted = std::env::var_os("CARGO_FEATURE_NETWORKING").is_some();
    // Host libraries are 64-bit only.
    if !wanted || arch != "x86_64" || os != "linux" {
        return;
    }
    let gns = Path::new("vendor/GameNetworkingSockets");
    if !gns.join("CMakeLists.txt").is_file() {
        panic!("GameNetworkingSockets missing: run `git submodule update --init`");
    }
    println!("cargo::rerun-if-changed=vendor/GameNetworkingSockets/CMakeLists.txt");

    let dst = cmake::Config::new(gns)
        .profile("Release")
        .define("BUILD_STATIC_LIB", "ON")
        .define("BUILD_SHARED_LIB", "OFF")
        .define("BUILD_EXAMPLES", "OFF")
        .define("BUILD_TESTS", "OFF")
        .define("BUILD_TOOLS", "OFF")
        .define("ENABLE_ICE", "ON")
        .define("USE_STEAMWEBRTC", "OFF")
        .define("USE_CRYPTO", "OpenSSL")
        .define("CMAKE_POSITION_INDEPENDENT_CODE", "ON")
        .define("CMAKE_C_VISIBILITY_PRESET", "hidden")
        .define("CMAKE_CXX_VISIBILITY_PRESET", "hidden")
        .define("CMAKE_VISIBILITY_INLINES_HIDDEN", "ON")
        .build_target("GameNetworkingSockets_s")
        .build();

    cc::Build::new()
        .cpp(true)
        .cpp_link_stdlib(None)
        .std("c++17")
        .file("src/gns_shim.cpp")
        .include(gns.join("include"))
        .define("STEAMNETWORKINGSOCKETS_STATIC_LINK", None)
        .define("POSIX", None)
        .define("LINUX", None)
        .flag("-fvisibility=hidden")
        .warnings(false)
        .compile("aurelia_gns_shim");

    println!(
        "cargo::rustc-link-search=native={}",
        dst.join("build/src").display()
    );
    println!("cargo::rustc-link-lib=static=GameNetworkingSockets_s");
    for flag in pkg_config_libs(&["protobuf", "libcrypto"]) {
        if let Some(dir) = flag.strip_prefix("-L") {
            println!("cargo::rustc-link-search=native={dir}");
        } else if let Some(lib) = flag.strip_prefix("-l") {
            println!("cargo::rustc-link-lib={lib}");
        }
    }
    println!("cargo::rustc-link-lib=stdc++");
    println!("cargo::rustc-cfg=gns");
}

/// Link flags from pkg-config.
fn pkg_config_libs(packages: &[&str]) -> Vec<String> {
    let out = Command::new("pkg-config")
        .arg("--libs")
        .args(packages)
        .output()
        .expect("pkg-config is required to link GameNetworkingSockets");
    assert!(
        out.status.success(),
        "pkg-config {packages:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}
