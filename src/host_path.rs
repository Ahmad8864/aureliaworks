//! Daemon paths as games see them.

/// Unix path as Wine `Z:` path.
pub fn wine_path(path: &str) -> String {
    match path.strip_prefix('/') {
        Some(rest) => format!("Z:\\{}", rest.replace('/', "\\")),
        None => path.to_owned(),
    }
}

/// Daemon path in this build's form.
pub fn host_path(path: &str) -> String {
    if cfg!(windows) {
        wine_path(path)
    } else {
        path.to_owned()
    }
}

#[cfg(test)]
#[path = "host_path_tests.rs"]
mod tests;
