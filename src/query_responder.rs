//! Answers server queries for a hosted game.
//!
//! Valve's documented "Server queries" protocol.

use std::hash::{BuildHasher, RandomState};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock};
use std::thread::JoinHandle;
use std::time::Duration;

const SINGLE: [u8; 4] = [0xFF; 4];
const SPLIT: [u8; 4] = [0xFE, 0xFF, 0xFF, 0xFF];
const INFO: &[u8] = b"TSource Engine Query\0";
/// Largest unsplit packet.
const MAX_SINGLE: usize = 1400;
/// Payload bytes per split part.
const PART: usize = 1248;
/// Stop checks between packets.
const POLL: Duration = Duration::from_millis(200);

/// One player line.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Player {
    pub name: Vec<u8>,
    pub score: u32,
    pub seconds: f32,
}

/// Everything a query can ask.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    pub name: Vec<u8>,
    pub map: Vec<u8>,
    pub dir: Vec<u8>,
    pub game: Vec<u8>,
    pub tags: Vec<u8>,
    pub version: Vec<u8>,
    pub app: u32,
    pub players: u32,
    pub max_players: u32,
    pub bots: u32,
    pub dedicated: bool,
    pub password: bool,
    pub secure: bool,
    pub game_port: u16,
    pub steam_id: u64,
    pub spectator: Option<(u16, Vec<u8>)>,
    pub lines: Vec<Player>,
    pub rules: Vec<(Vec<u8>, Vec<u8>)>,
}

fn text(out: &mut Vec<u8>, value: &[u8]) {
    out.extend(value.iter().copied().take_while(|b| *b != 0));
    out.push(0);
}

fn small(count: u32) -> u8 {
    u8::try_from(count).unwrap_or(u8::MAX)
}

fn info(f: &Facts) -> Vec<u8> {
    let mut out = [&SINGLE[..], b"I\x11"].concat();
    for value in [&f.name, &f.map, &f.dir, &f.game] {
        text(&mut out, value);
    }
    // Wide ids follow at the end.
    out.extend_from_slice(&(f.app as u16).to_le_bytes());
    out.extend([small(f.players), small(f.max_players), small(f.bots)]);
    out.push(if f.dedicated { b'd' } else { b'l' });
    out.push(if cfg!(windows) { b'w' } else { b'l' });
    out.extend([u8::from(f.password), u8::from(f.secure)]);
    text(&mut out, &f.version);
    let spectator = if f.spectator.is_some() { 0x40 } else { 0 };
    out.push(0x80 | 0x10 | spectator | 0x20 | 0x01);
    out.extend_from_slice(&f.game_port.to_le_bytes());
    out.extend_from_slice(&f.steam_id.to_le_bytes());
    if let Some((port, name)) = &f.spectator {
        out.extend_from_slice(&port.to_le_bytes());
        text(&mut out, name);
    }
    text(&mut out, &f.tags);
    out.extend_from_slice(&u64::from(f.app).to_le_bytes());
    out
}

fn players(f: &Facts) -> Vec<u8> {
    let count = small(u32::try_from(f.lines.len()).unwrap_or(u32::MAX));
    let mut out = [&SINGLE[..], &[b'D', count]].concat();
    for line in f.lines.iter().take(usize::from(count)) {
        out.push(0);
        text(&mut out, &line.name);
        out.extend_from_slice(&line.score.to_le_bytes());
        out.extend_from_slice(&line.seconds.to_le_bytes());
    }
    out
}

fn rules(f: &Facts) -> Vec<u8> {
    let count = u16::try_from(f.rules.len()).unwrap_or(u16::MAX);
    let mut out = [&SINGLE[..], b"E", &count.to_le_bytes()].concat();
    for (key, value) in f.rules.iter().take(usize::from(count)) {
        text(&mut out, key);
        text(&mut out, value);
    }
    out
}

static SECRET: LazyLock<RandomState> = LazyLock::new(RandomState::new);

/// Number only this address learns.
fn challenge(from: SocketAddrV4) -> [u8; 4] {
    let number = SECRET.hash_one(from) as u32;
    // All ones means "none yet".
    number.min(u32::MAX - 1).to_le_bytes()
}

/// Splits an answer that is too long.
fn split(packet: Vec<u8>) -> Vec<Vec<u8>> {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    if packet.len() <= MAX_SINGLE {
        return vec![packet];
    }
    let Ok(total) = u8::try_from(packet.len().div_ceil(PART)) else {
        return Vec::new();
    };
    // Top bit would mean compressed.
    let id = NEXT.fetch_add(1, Ordering::Relaxed) & 0x7FFF_FFFF;
    let head = [&SPLIT[..], &id.to_le_bytes(), &[total]].concat();
    let size = (PART as u16).to_le_bytes();
    (0u8..)
        .zip(packet.chunks(PART))
        .map(|(number, part)| [&head[..], &[number], &size, part].concat())
        .collect()
}

/// Answer packets; none for other traffic.
pub fn answer(
    packet: &[u8],
    from: SocketAddrV4,
    facts: impl FnOnce() -> Facts,
) -> Option<Vec<Vec<u8>>> {
    let body = packet.strip_prefix(&SINGLE)?;
    let (build, given): (fn(&Facts) -> Vec<u8>, _) = match body.first()? {
        b'T' => (info, body.strip_prefix(INFO)?),
        b'U' => (players, &body[1..]),
        b'V' => (rules, &body[1..]),
        // Old way to ask for one.
        b'W' => (info, &[][..]),
        _ => return None,
    };
    let expected = challenge(from);
    if !given.starts_with(&expected) {
        // Keeps forged senders from amplifying.
        return Some(vec![[&SINGLE[..], b"A", &expected].concat()]);
    }
    Some(split(build(&facts())))
}

/// Own query port and its thread.
pub struct Listener {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    #[cfg(test)]
    pub port: u16,
}

impl Listener {
    /// Fails when the port is taken.
    pub fn bind(
        ip: Ipv4Addr,
        port: u16,
        facts: impl Fn() -> Facts + Send + 'static,
    ) -> std::io::Result<Self> {
        let socket = UdpSocket::bind((ip, port))?;
        socket.set_read_timeout(Some(POLL))?;
        #[cfg(test)]
        let port = socket.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("aurelia-query".into())
            .spawn(move || serve(&socket, &stopped, facts))?;
        Ok(Self {
            stop,
            thread: Some(thread),
            #[cfg(test)]
            port,
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Frees the port before returning.
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(socket: &UdpSocket, stop: &AtomicBool, facts: impl Fn() -> Facts) {
    let mut buf = [0u8; 2048];
    while !stop.load(Ordering::SeqCst) {
        match socket.recv_from(&mut buf) {
            Ok((n, SocketAddr::V4(from))) => {
                for packet in answer(&buf[..n], from, &facts).unwrap_or_default() {
                    let _ = socket.send_to(&packet, from);
                }
            }
            Ok(_) => {}
            Err(e) => {
                use std::io::ErrorKind::{TimedOut, WouldBlock};
                if !matches!(e.kind(), TimedOut | WouldBlock) {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "query_responder_tests.rs"]
mod tests;
