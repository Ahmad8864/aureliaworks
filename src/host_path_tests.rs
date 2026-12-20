use super::*;

#[test]
fn absolute_paths_map_to_drive_z() {
    assert_eq!(
        wine_path("/home/u/.local/share/Steam/steamapps/common/Game"),
        "Z:\\home\\u\\.local\\share\\Steam\\steamapps\\common\\Game"
    );
    assert_eq!(wine_path("/"), "Z:\\");
}

#[test]
fn empty_and_relative_paths_stay() {
    assert_eq!(wine_path(""), "");
    assert_eq!(wine_path("rel/dir"), "rel/dir");
}

#[test]
fn host_path_matches_the_target() {
    let p = host_path("/srv/x");
    assert_eq!(
        p,
        if cfg!(windows) {
            "Z:\\srv\\x"
        } else {
            "/srv/x"
        }
    );
}

#[test]
fn drive_z_goes_back() {
    assert_eq!(drive_z("Z:\\home\\u").as_deref(), Some("/home/u"));
    assert_eq!(drive_z("\\\\?\\z:\\a").as_deref(), Some("/a"));
    assert_eq!(drive_z("C:\\mods"), None);
}

#[cfg(not(windows))]
#[test]
fn unix_paths_pass_through() {
    assert_eq!(unix_path("/a/b").as_deref(), Some("/a/b"));
}
