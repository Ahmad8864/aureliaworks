//! Differences between two runs.

use std::collections::BTreeMap;
use std::process::ExitCode;

/// `Version::Method(args)` and its answer.
type Answers<'a> = BTreeMap<&'a str, &'a str>;

fn answers(text: &str) -> Answers<'_> {
    text.lines().filter_map(|l| l.split_once(" = ")).collect()
}

/// `SteamUser023::X` and `SteamUser::X` match.
fn is_accepted(call: &str, accepted: &[&str]) -> bool {
    let short = call.split_once("::").map_or(String::new(), |(v, m)| {
        let family = v.trim_end_matches(|c: char| c.is_ascii_digit());
        format!("{family}::{m}")
    });
    accepted.iter().any(|a| *a == call || *a == short)
}

/// Lines that differ without an excuse.
fn differences(valve: &str, ours: &str, accepted: &str) -> Vec<String> {
    let (valve, ours) = (answers(valve), answers(ours));
    let accepted: Vec<&str> = accepted
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split(' ').next())
        .filter(|l| !l.is_empty())
        .collect();
    let mut calls: Vec<&str> = valve.keys().chain(ours.keys()).copied().collect();
    calls.sort_unstable();
    calls.dedup();
    let answer =
        |from: &Answers<'_>, call| from.get(call).copied().unwrap_or("not called").to_owned();
    calls
        .into_iter()
        .filter(|call| !is_accepted(call, &accepted))
        .filter_map(|call| {
            let (theirs, mine) = (answer(&valve, call), answer(&ours, call));
            (theirs != mine).then(|| format!("{call}: Valve {theirs}, stand-in {mine}"))
        })
        .collect()
}

/// Prints differences; failure if any.
pub fn files(valve: &str, ours: &str, accepted: Option<&str>) -> Result<ExitCode, String> {
    let read = |path: &str| std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"));
    let accepted = accepted.map(read).transpose()?.unwrap_or_default();
    let found = differences(&read(valve)?, &read(ours)?, &accepted);
    for line in &found {
        println!("{line}");
    }
    eprintln!("{} differences", found.len());
    Ok(ExitCode::from(u8::from(!found.is_empty())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unexcused_lines_remain() {
        let valve = "SteamUser023::A() = 1\nSteamUser022::B() = true\nSteamUtils010::C() = 5\n";
        let ours = "SteamUser023::A() = 1\nSteamUser022::B() = false\nSteamUtils010::D() = 5\n";
        let all = differences(valve, ours, "");
        assert_eq!(
            all,
            [
                "SteamUser022::B(): Valve true, stand-in false",
                "SteamUtils010::C(): Valve 5, stand-in not called",
                "SteamUtils010::D(): Valve not called, stand-in 5",
            ]
        );
        let accepted = "# why\nSteamUser::B() no reason\nSteamUtils010::C() gone\n";
        assert_eq!(differences(valve, ours, accepted).len(), 1);
    }
}
