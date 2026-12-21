use super::*;
use crate::ipc::put_blob;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Fresh empty temp folder.
fn temp_dir() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("aurelia-cloud-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn store(writable: bool) -> Store {
    Store {
        dir: temp_dir(),
        writable,
    }
}

#[test]
fn names_stay_inside_the_folder() {
    assert_eq!(normalize("save.dat").as_deref(), Some("save.dat"));
    assert_eq!(normalize(" a\\b.sav ").as_deref(), Some("a/b.sav"));
    assert_eq!(
        normalize("./win64_save/data000.bin").as_deref(),
        Some("win64_save/data000.bin")
    );
    assert_eq!(normalize("a/./b").as_deref(), Some("a/b"));
    for bad in [
        "",
        "/etc/passwd",
        "../x",
        "a/../b",
        "a//b",
        ".",
        "./",
        "./../x",
        "a\0b",
        "x.aurelia-tmp",
    ] {
        assert_eq!(normalize(bad), None, "{bad:?}");
    }
}

#[test]
fn info_parses_flags_and_folder() {
    let mut body = vec![cloud_flag::ENABLED | cloud_flag::WRITABLE];
    put_blob(&mut body, b"/cloud/remote");
    assert_eq!(
        CloudInfo::parse(&body),
        Some(CloudInfo {
            enabled: true,
            writable: true,
            dir: "/cloud/remote".into(),
        })
    );
    let mut relative = vec![cloud_flag::ENABLED];
    put_blob(&mut relative, b"remote");
    assert_eq!(CloudInfo::parse(&relative), None);
    assert_eq!(CloudInfo::parse(&[1]), None);
    // Same bytes the daemon tests use.
    let info = CloudInfo::parse(&[3, 2, 0, 0, 0, b'/', b'r']).unwrap();
    assert!(info.enabled && info.writable);
}

#[test]
fn read_only_store_refuses_writes() {
    let s = store(false);
    assert!(!s.write("save.dat", b"data"));
    assert!(!s.exists("save.dat"));
    std::fs::write(s.dir.join("save.dat"), b"cloud copy").unwrap();
    let mut out = [0u8; 32];
    assert_eq!(s.read("save.dat", &mut out), Some(10));
    assert_eq!(&out[..10], b"cloud copy");
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn writable_store_round_trips() {
    let s = store(true);
    assert!(s.write("slots/one.sav", b"hello"));
    assert!(s.exists("slots/one.sav"));
    assert!(!s.exists("slots"));
    assert_eq!(s.size("slots/one.sav"), Some(5));
    assert!(s.timestamp("slots/one.sav").is_some_and(|t| t > 0));
    let mut small = [0u8; 3];
    assert_eq!(s.read("slots/one.sav", &mut small), Some(3));
    assert_eq!(&small, b"hel");
    assert!(s.write("a.cfg", b""));
    assert!(!s.write("../escape", b"x"));
    assert_eq!(
        s.list(),
        vec![("a.cfg".to_string(), 0), ("slots/one.sav".to_string(), 5)]
    );
    // No temp files left behind.
    assert!(!s.dir.join("slots/one.sav.aurelia-tmp").exists());
    assert_eq!(s.read("missing", &mut small), None);
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn listing_skips_temp_files() {
    let s = store(true);
    std::fs::write(s.dir.join("x.sav.aurelia-tmp"), b"half").unwrap();
    std::fs::write(s.dir.join("x.sav"), b"whole").unwrap();
    assert_eq!(s.list(), vec![("x.sav".to_string(), 5)]);
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn no_daemon_no_store() {
    assert!(info(1, 1).is_none());
    assert!(super::store(1, 1).is_none());
    assert_eq!(refresh_listing(1, 1), 0);
    assert!(listed(1, 1, 0).is_none());
}

#[test]
#[cfg(unix)]
fn symlinks_are_never_followed() {
    use std::os::unix::fs::symlink;
    let s = store(true);
    let outside = temp_dir();
    std::fs::write(outside.join("secret"), b"outside").unwrap();
    std::fs::create_dir_all(outside.join("dir")).unwrap();
    std::fs::write(outside.join("dir/f"), b"inner").unwrap();
    // File link, dir link, dangling link.
    symlink(outside.join("secret"), s.dir.join("link.sav")).unwrap();
    symlink(outside.join("dir"), s.dir.join("sub")).unwrap();
    symlink(outside.join("nowhere"), s.dir.join("dangling.sav")).unwrap();
    std::fs::write(s.dir.join("real.sav"), b"ok").unwrap();

    let mut buf = [0u8; 16];
    assert_eq!(s.read("link.sav", &mut buf), None);
    assert_eq!(s.read("sub/f", &mut buf), None);
    assert!(!s.exists("link.sav") && !s.exists("sub/f"));
    assert_eq!(s.size("link.sav"), None);
    assert_eq!(s.timestamp("sub/f"), None);
    // Writes refuse, outside untouched.
    assert!(!s.write("link.sav", b"pwned"));
    assert!(!s.write("sub/new.sav", b"pwned"));
    assert!(!s.write("dangling.sav", b"pwned"));
    assert_eq!(std::fs::read(outside.join("secret")).unwrap(), b"outside");
    assert!(!outside.join("dir/new.sav").exists());
    assert!(!outside.join("nowhere").exists());
    // Listing shows real files only.
    assert_eq!(s.list(), vec![("real.sav".to_string(), 2)]);
    assert_eq!(s.read("real.sav", &mut buf), Some(2));
}

#[test]
#[cfg(unix)]
fn planted_temp_link_is_not_written_through() {
    use std::os::unix::fs::symlink;
    let s = store(true);
    let outside = temp_dir();
    let target = outside.join("victim");
    std::fs::write(&target, b"keep").unwrap();
    symlink(&target, s.dir.join(format!("save.sav{TEMP_SUFFIX}"))).unwrap();
    assert!(s.write("save.sav", b"data"));
    assert_eq!(std::fs::read(&target).unwrap(), b"keep");
    let mut buf = [0u8; 8];
    assert_eq!(s.read("save.sav", &mut buf), Some(4));
}
