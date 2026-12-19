//! Builds embedded GameNetworkingSockets.

use std::path::Path;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(gns)");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=src/gns_shim.cpp");
    println!("cargo::rerun-if-changed=src/gns_versions.cpp");
    println!("cargo::rerun-if-changed=src/gns_internal.cpp");
    println!("cargo::rerun-if-changed=src/gns_inject.cmake");
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let wanted = std::env::var_os("CARGO_FEATURE_NETWORKING").is_some();
    // Host libraries are 64-bit only.
    if !wanted || !matches!(arch.as_str(), "x86_64" | "x86") || os != "linux" {
        return;
    }
    let gns = Path::new("vendor/GameNetworkingSockets");
    if !gns.join("CMakeLists.txt").is_file() {
        panic!("GameNetworkingSockets missing: run `git submodule update --init`");
    }
    println!("cargo::rerun-if-changed=vendor/GameNetworkingSockets/CMakeLists.txt");

    // Static and PIC; version script hides.
    let openssl = openssl_src::Build::new().build();
    let protobuf_root = protobuf_src::include()
        .parent()
        .expect("protobuf install dir")
        .to_path_buf();
    let protoc = protobuf_src::protoc();
    // The crate builds for the host.
    let protobuf_lib = if arch == "x86" {
        protobuf_i386(&protobuf_root)
    } else {
        protobuf_root.join("lib/libprotobuf.a")
    };

    let ossl_pc = openssl.lib_dir().join("pkgconfig");
    // Fresh dir: no host-protobuf leftovers.
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("gns-bundled");
    let config_dir = protobuf_config(&out, &protobuf_root, &protobuf_lib, &protoc);
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let clientlib = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(gns)
        .join("src/steamnetworkingsockets/clientlib");
    let connections = patch_connections(&clientlib, &out);
    let dst = cmake::Config::new(gns)
        .out_dir(&out)
        // Only the bundled OpenSSL's pkg-config.
        .env("PKG_CONFIG_LIBDIR", &ossl_pc)
        .env("PKG_CONFIG_PATH", &ossl_pc)
        .profile("Release")
        .define("BUILD_STATIC_LIB", "ON")
        .define("BUILD_SHARED_LIB", "OFF")
        .define("BUILD_EXAMPLES", "OFF")
        .define("BUILD_TESTS", "OFF")
        .define("BUILD_TOOLS", "OFF")
        .define("ENABLE_ICE", "ON")
        .define("USE_STEAMWEBRTC", "OFF")
        .define("USE_CRYPTO", "OpenSSL")
        .define("OPENSSL_ROOT_DIR", openssl.lib_dir().parent().unwrap())
        .define("OPENSSL_INCLUDE_DIR", openssl.include_dir())
        .define("OPENSSL_USE_STATIC_LIBS", "ON")
        // Bundled OpenSSL 3 has both.
        .define("OPENSSL_NEW_ENOUGH", "1")
        .define("OPENSSL_HAS_25519_RAW", "1")
        // Our config wins over the host's.
        .define("Protobuf_DIR", &config_dir)
        .define("Protobuf_INCLUDE_DIR", protobuf_src::include())
        .define("Protobuf_LIBRARY", &protobuf_lib)
        .define("Protobuf_PROTOC_EXECUTABLE", &protoc)
        .define("Protobuf_USE_STATIC_LIBS", "ON")
        .define("CMAKE_POSITION_INDEPENDENT_CODE", "ON")
        .define("CMAKE_C_VISIBILITY_PRESET", "hidden")
        .define("CMAKE_CXX_VISIBILITY_PRESET", "hidden")
        .define("CMAKE_VISIBILITY_INLINES_HIDDEN", "ON")
        // Our internal hooks join GNS.
        .define("CMAKE_PROJECT_INCLUDE", src.join("gns_inject.cmake"))
        .define("AURELIA_GNS_INTERNAL", src.join("gns_internal.cpp"))
        .define("AURELIA_GNS_CONNECTIONS", &connections)
        .define("AURELIA_GNS_CLIENTLIB", &clientlib)
        .build_target("GameNetworkingSockets_s")
        .build();

    cc::Build::new()
        .cpp(true)
        .cpp_link_stdlib(None)
        .std("c++17")
        .file("src/gns_shim.cpp")
        .file("src/gns_versions.cpp")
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
    println!(
        "cargo::rustc-link-search=native={}",
        protobuf_lib.parent().expect("library folder").display()
    );
    println!("cargo::rustc-link-lib=static=protobuf");
    println!(
        "cargo::rustc-link-search=native={}",
        openssl.lib_dir().display()
    );
    println!("cargo::rustc-link-lib=static=crypto");
    println!("cargo::rustc-link-lib=stdc++");
    // Missing symbols must fail the build.
    println!("cargo::rustc-link-arg-cdylib=-Wl,-z,defs");
    println!("cargo::rustc-cfg=gns");
}

/// Peer cert policy, before the patch.
const UNSIGNED_ALLOW: &str = "\t#ifdef STEAMNETWORKINGSOCKETS_OPENSOURCE\n\t\t// We don't have a cert authority.  We probably ought to make this customizable\n\t\treturn k_EUnsignedCert_Allow;\n";

/// Copy with a switchable peer policy.
fn patch_connections(clientlib: &Path, out: &Path) -> std::path::PathBuf {
    let original = clientlib.join("steamnetworkingsockets_connections.cpp");
    println!("cargo::rerun-if-changed={}", original.display());
    let text = std::fs::read_to_string(&original).expect("GNS connections source");
    let head = "EUnsignedCert CSteamNetworkConnectionBase::AllowRemoteUnsignedCert()";
    assert_eq!(
        text.matches(UNSIGNED_ALLOW).count(),
        1,
        "GNS changed: peer policy"
    );
    assert_eq!(
        text.matches(head).count(),
        1,
        "GNS changed: policy function"
    );
    let patched = text
        .replace(
            UNSIGNED_ALLOW,
            "\t#ifdef STEAMNETWORKINGSOCKETS_OPENSOURCE\n\t\treturn AureliaRemoteUnsignedCert();\n",
        )
        .replace(
            head,
            &format!("EUnsignedCert AureliaRemoteUnsignedCert();\n{head}"),
        );
    std::fs::create_dir_all(out).expect("out dir");
    let path = out.join("aurelia_gns_connections.cpp");
    // Unchanged files keep cmake quiet.
    if std::fs::read_to_string(&path).ok().as_deref() != Some(patched.as_str()) {
        std::fs::write(&path, patched).expect("patched connections");
    }
    path
}

/// Protobuf's runtime for i386.
fn protobuf_i386(installed: &Path) -> std::path::PathBuf {
    let makefile = installed.with_file_name("build").join("src/Makefile");
    let text = std::fs::read_to_string(&makefile).expect("protobuf-src Makefile");
    let src = text
        .lines()
        .find_map(|l| l.strip_prefix("srcdir = "))
        .map(Path::new)
        .expect("protobuf source folder");
    let list = std::fs::read_to_string(src.join("Makefile.am")).expect("protobuf Makefile.am");
    let sources = |name: &str| -> Vec<std::path::PathBuf> {
        list.lines()
            .skip_while(|l| !l.starts_with(name))
            .skip(1)
            .take_while(|l| !l.trim().is_empty())
            .map(|l| l.trim_end_matches('\\').trim())
            .filter(|l| l.ends_with(".cc"))
            .map(|l| src.join(l))
            .collect()
    };
    let mut files = sources("libprotobuf_lite_la_SOURCES");
    files.extend(sources("libprotobuf_la_SOURCES"));
    assert!(files.len() > 70, "protobuf changed: source list");
    let out = Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("protobuf-i386");
    cc::Build::new()
        .cpp(true)
        .cpp_link_stdlib(None)
        .std("c++17")
        .files(files)
        .include(src)
        .define("HAVE_PTHREAD", None)
        .flag("-fvisibility=hidden")
        .cargo_metadata(false)
        .warnings(false)
        .out_dir(&out)
        .compile("protobuf");
    out.join("libprotobuf.a")
}

/// Config pointing at the bundled protobuf.
fn protobuf_config(out: &Path, root: &Path, lib: &Path, protoc: &Path) -> std::path::PathBuf {
    let dir = out.join("protobuf-config");
    std::fs::create_dir_all(&dir).expect("config dir");
    let text = format!(
        "set(Protobuf_USE_STATIC_LIBS ON)\n\
         set(Protobuf_INCLUDE_DIR \"{inc}\" CACHE PATH \"\" FORCE)\n\
         set(Protobuf_LIBRARY \"{lib}\" CACHE FILEPATH \"\" FORCE)\n\
         set(Protobuf_PROTOC_EXECUTABLE \"{protoc}\" CACHE FILEPATH \"\" FORCE)\n\
         include(\"${{CMAKE_ROOT}}/Modules/FindProtobuf.cmake\")\n",
        inc = root.join("include").display(),
        lib = lib.display(),
        protoc = protoc.display(),
    );
    std::fs::write(dir.join("protobuf-config.cmake"), text).expect("protobuf config");
    dir
}
