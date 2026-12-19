//! Server queries over UDP.
//!
//! Valve's documented "Server queries" protocol.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

const INFO: &[u8] = b"\xFF\xFF\xFF\xFFTSource Engine Query\0";
const SINGLE: [u8; 4] = [0xFF; 4];
const SPLIT: [u8; 4] = [0xFE, 0xFF, 0xFF, 0xFF];
pub const PLAYERS: u8 = b'U';
pub const RULES: u8 = b'V';
const CHALLENGE: u8 = b'A';
/// Longest wait per server.
const WAIT: Duration = Duration::from_millis(2500);
/// LAN servers answer quickly.
const LAN_WAIT: Duration = Duration::from_millis(1500);
/// Pings running at once.
const WINDOW: usize = 64;
/// Ports Steam searches on a LAN.
const LAN_PORTS: std::ops::RangeInclusive<u16> = 27015..=27020;
const MAX_PARTS: usize = 32;
/// Most servers taken from a LAN.
const MAX_LAN: usize = 256;

/// `A2S_INFO` answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Info {
    pub name: Vec<u8>,
    pub map: Vec<u8>,
    pub dir: Vec<u8>,
    pub game: Vec<u8>,
    pub tags: Vec<u8>,
    pub app: u32,
    pub players: u8,
    pub max_players: u8,
    pub bots: u8,
    pub password: bool,
    pub secure: bool,
    pub version: u32,
    pub game_port: Option<u16>,
    pub steam_id: Option<u64>,
    /// Milliseconds, at least one.
    pub ping: u32,
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|[b]| b)
    }

    fn u16(&mut self) -> Option<u16> {
        self.take().map(u16::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }

    fn text(&mut self) -> Option<Vec<u8>> {
        let end = self.0.iter().position(|b| *b == 0)?;
        let text = self.0[..end].to_vec();
        self.0 = &self.0[end + 1..];
        Some(text)
    }
}

/// `1.38.7.9` becomes 13879.
fn version_number(text: &[u8]) -> u32 {
    let digits: String = text
        .iter()
        .filter(|b| b.is_ascii_digit())
        .map(|b| char::from(*b))
        .collect();
    digits.parse().unwrap_or(0)
}

/// Body after the four `FF`.
fn parse_info(packet: &[u8]) -> Option<Info> {
    let mut r = Reader(packet.strip_prefix(&SINGLE)?.strip_prefix(b"I")?);
    r.u8()?;
    let mut info = Info {
        name: r.text()?,
        map: r.text()?,
        dir: r.text()?,
        game: r.text()?,
        app: u32::from(r.u16()?),
        players: r.u8()?,
        max_players: r.u8()?,
        bots: r.u8()?,
        ..Info::default()
    };
    // Server type and system.
    r.take::<2>()?;
    info.password = r.u8()? != 0;
    info.secure = r.u8()? != 0;
    if info.app == 2400 {
        // The Ship adds three bytes.
        r.take::<3>()?;
    }
    info.version = version_number(&r.text().unwrap_or_default());
    let extra = r.u8().unwrap_or(0);
    let _ = (|| {
        if extra & 0x80 != 0 {
            info.game_port = Some(r.u16()?);
        }
        if extra & 0x10 != 0 {
            info.steam_id = Some(r.u64()?);
        }
        if extra & 0x40 != 0 {
            r.u16()?;
            r.text()?;
        }
        if extra & 0x20 != 0 {
            info.tags = r.text()?;
        }
        if extra & 0x01 != 0 {
            // Low 24 bits: full app id.
            info.app = (r.u64()? & 0xFF_FFFF) as u32;
        }
        Some(())
    })();
    Some(info)
}

/// One line of the player list.
#[derive(Debug, Clone, PartialEq)]
pub struct Player {
    pub name: Vec<u8>,
    pub score: i32,
    pub seconds: f32,
}

pub fn parse_players(packet: &[u8]) -> Option<Vec<Player>> {
    let mut r = Reader(packet.strip_prefix(&SINGLE)?.strip_prefix(b"D")?);
    let count = r.u8()?;
    let mut out = Vec::new();
    for _ in 0..count {
        let next = (|| {
            r.u8()?;
            Some(Player {
                name: r.text()?,
                score: r.take().map(i32::from_le_bytes)?,
                seconds: r.take().map(f32::from_le_bytes)?,
            })
        })();
        match next {
            Some(player) => out.push(player),
            // Truncated lists are common.
            None => break,
        }
    }
    Some(out)
}

pub fn parse_rules(packet: &[u8]) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut r = Reader(packet.strip_prefix(&SINGLE)?.strip_prefix(b"E")?);
    let count = r.u16()?;
    let mut out = Vec::new();
    for _ in 0..count {
        let (Some(key), Some(value)) = (r.text(), r.text()) else {
            break;
        };
        out.push((key, value));
    }
    Some(out)
}

/// Joins a split answer.
#[derive(Default)]
struct Parts {
    id: Option<[u8; 4]>,
    parts: Vec<Option<Vec<u8>>>,
}

impl Parts {
    /// The whole packet, once complete.
    fn add(&mut self, packet: &[u8]) -> Option<Vec<u8>> {
        let mut r = Reader(packet.strip_prefix(&SPLIT)?);
        let id = r.take::<4>()?;
        let (total, number) = (usize::from(r.u8()?), usize::from(r.u8()?));
        r.u16()?;
        // Top bit: bzip2, long unused.
        if id[3] & 0x80 != 0 || total == 0 || total > MAX_PARTS || number >= total {
            return None;
        }
        if self.id != Some(id) || self.parts.len() != total {
            self.id = Some(id);
            self.parts = vec![None; total];
        }
        self.parts[number] = Some(r.0.to_vec());
        let parts: Option<Vec<&[u8]>> = self.parts.iter().map(Option::as_deref).collect();
        parts.map(|p| p.concat())
    }
}

fn socket() -> Option<UdpSocket> {
    UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()
}

/// Next packet before `until`.
///
/// Send errors surface here; skip them.
fn receive(socket: &UdpSocket, buf: &mut [u8], until: Instant) -> Option<(usize, SocketAddrV4)> {
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        // Zero would mean forever.
        let left = left.max(Duration::from_millis(1));
        socket.set_read_timeout(Some(left)).ok()?;
        match socket.recv_from(buf) {
            Ok((n, SocketAddr::V4(from))) => return Some((n, from)),
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}

/// Player or rule packet.
pub fn ask(to: SocketAddrV4, kind: u8) -> Option<Vec<u8>> {
    let socket = socket()?;
    let request = |challenge: &[u8]| [&SINGLE[..], &[kind], challenge].concat();
    socket.send_to(&request(&[0xFF; 4]), to).ok()?;
    let until = Instant::now() + WAIT;
    let mut parts = Parts::default();
    let mut challenged = false;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let (n, from) = receive(&socket, &mut buf, until)?;
        if from != to {
            continue;
        }
        let packet = &buf[..n];
        let whole = if packet.starts_with(&SPLIT) {
            match parts.add(packet) {
                Some(whole) => whole,
                None => continue,
            }
        } else {
            packet.to_vec()
        };
        let Some((&what, body)) = whole.strip_prefix(&SINGLE).and_then(<[u8]>::split_first) else {
            continue;
        };
        if what != CHALLENGE {
            return Some(whole);
        }
        if let Some(challenge) = body.first_chunk::<4>().filter(|_| !challenged) {
            challenged = true;
            socket.send_to(&request(challenge), to).ok()?;
        }
    }
}

struct Waiting {
    index: usize,
    to: SocketAddrV4,
    sent: Instant,
    until: Instant,
    challenged: bool,
}

/// Pings servers, a window at once.
///
/// `done` returns false to stop.
pub fn ping(targets: &[SocketAddrV4], mut done: impl FnMut(usize, Option<Info>) -> bool) {
    let Some(socket) = socket() else {
        for index in 0..targets.len() {
            if !done(index, None) {
                return;
            }
        }
        return;
    };
    let mut next = targets.iter().copied().enumerate();
    let mut waiting: Vec<Waiting> = Vec::new();
    let mut buf = [0u8; 2048];
    loop {
        while waiting.len() < WINDOW
            && let Some((index, to)) = next.next()
        {
            let _ = socket.send_to(INFO, to);
            let sent = Instant::now();
            waiting.push(Waiting {
                index,
                to,
                sent,
                until: sent + WAIT,
                challenged: false,
            });
        }
        let Some(until) = waiting.iter().map(|w| w.until).min() else {
            return;
        };
        if let Some((n, from)) = receive(&socket, &mut buf, until) {
            let packet = &buf[..n];
            let Some(at) = waiting.iter().position(|w| w.to == from) else {
                continue;
            };
            let w = &mut waiting[at];
            let challenge = packet
                .strip_prefix(&SINGLE)
                .and_then(|p| p.strip_prefix(&[CHALLENGE]))
                .and_then(|p| p.first_chunk::<4>());
            if let Some(challenge) = challenge {
                if !std::mem::replace(&mut w.challenged, true) {
                    let _ = socket.send_to(&[INFO, challenge].concat(), from);
                    w.sent = Instant::now();
                }
            } else if let Some(mut info) = parse_info(packet) {
                let ms = u32::try_from(w.sent.elapsed().as_millis()).unwrap_or(u32::MAX);
                info.ping = ms.max(1);
                let index = waiting.swap_remove(at).index;
                if !done(index, Some(info)) {
                    return;
                }
            }
        }
        let now = Instant::now();
        while let Some(at) = waiting.iter().position(|w| w.until <= now) {
            if !done(waiting.swap_remove(at).index, None) {
                return;
            }
        }
    }
}

/// Servers answering a LAN broadcast.
pub fn lan(found: impl FnMut(SocketAddrV4, Info) -> bool) {
    let targets: Vec<SocketAddrV4> = LAN_PORTS
        .map(|port| SocketAddrV4::new(Ipv4Addr::BROADCAST, port))
        .collect();
    search(&targets, found);
}

fn search(targets: &[SocketAddrV4], mut found: impl FnMut(SocketAddrV4, Info) -> bool) {
    let Some(socket) = socket().filter(|s| s.set_broadcast(true).is_ok()) else {
        return;
    };
    let sent = Instant::now();
    for to in targets {
        let _ = socket.send_to(INFO, to);
    }
    let until = sent + LAN_WAIT;
    let mut buf = [0u8; 2048];
    let mut seen = Vec::new();
    while seen.len() < MAX_LAN {
        let Some((n, from)) = receive(&socket, &mut buf, until) else {
            return;
        };
        let packet = &buf[..n];
        if packet.len() >= 9 && packet[..4] == SINGLE && packet[4] == CHALLENGE {
            let _ = socket.send_to(&[INFO, &packet[5..9]].concat(), from);
            continue;
        }
        let Some(mut info) = parse_info(packet).filter(|_| !seen.contains(&from)) else {
            continue;
        };
        let ms = u32::try_from(sent.elapsed().as_millis()).unwrap_or(u32::MAX);
        info.ping = ms.max(1);
        seen.push(from);
        if !found(from, info) {
            return;
        }
    }
}

#[cfg(test)]
#[path = "a2s_tests.rs"]
pub(crate) mod tests;
