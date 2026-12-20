//! Return kinds from `returns.txt`.

const TABLE: &str = include_str!("returns.txt");

/// What a method returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    allow(dead_code)
)]
pub enum Kind {
    Void,
    Bool,
    U16,
    I32,
    U64,
    F32,
    F64,
    Ptr,
    Str,
    SteamId,
    Ip,
}

fn parse(kind: &str) -> Option<Kind> {
    Some(match kind {
        "void" => Kind::Void,
        "bool" => Kind::Bool,
        "u16" => Kind::U16,
        "i32" => Kind::I32,
        "u64" => Kind::U64,
        "f32" => Kind::F32,
        "f64" => Kind::F64,
        "ptr" => Kind::Ptr,
        "str" => Kind::Str,
        "steamid" => Kind::SteamId,
        "ip" => Kind::Ip,
        _ => return None,
    })
}

/// `SteamUser023` gives `SteamUser`.
fn family(version: &str) -> &str {
    let name = version.trim_end_matches(|c: char| c.is_ascii_digit());
    name.trim_end_matches("_VERSION_")
        .trim_end_matches("_VERSION")
        .trim_end_matches("_V")
}

/// Kind of a probed method.
#[cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    allow(dead_code)
)]
pub fn kind(version: &str, method: &str) -> Option<Kind> {
    let family = family(version);
    TABLE
        .lines()
        .filter(|l| !l.starts_with('#'))
        .find_map(|line| {
            let mut words = line.split(' ');
            let scope = words.next()?;
            let kind = words.next()?;
            let fits = scope == version || scope == family;
            (fits && words.any(|w| w == method)).then(|| parse(kind))?
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_parses() {
        for line in TABLE.lines().filter(|l| !l.starts_with('#')) {
            let word = line.split(' ').nth(1).unwrap();
            assert!(parse(word).is_some(), "{line}");
        }
    }

    #[test]
    fn versions_find_their_family() {
        assert_eq!(kind("SteamUser023", "GetSteamID"), Some(Kind::SteamId));
        let apps = "STEAMAPPS_INTERFACE_VERSION008";
        assert_eq!(kind(apps, "GetCurrentGameLanguage"), Some(Kind::Str));
        assert_eq!(kind("SteamGameServer012", "GetPublicIP"), Some(Kind::I32));
        assert_eq!(kind("SteamGameServer013", "GetPublicIP"), Some(Kind::Ip));
        assert_eq!(kind("SteamUser023", "StartVoiceRecording"), None);
    }
}
