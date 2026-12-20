//! `ISteamUser` voice recording and playback.
//!
//! Local only; no Steam server.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use aureliaworks_abi::Slot;

use crate::guard::guard;
use crate::iface::Iface;
use crate::microphone::Microphone;
use crate::voice_codec::{self as codec, Bad, Decoder, Encoder, FRAME, Frame, RATE, Resampler};
use crate::{licensing, log};

/// `EVoiceResult` values.
pub mod result {
    pub const OK: i32 = 0;
    pub const NOT_RECORDING: i32 = 2;
    pub const NO_DATA: i32 = 3;
    pub const BUFFER_TOO_SMALL: i32 = 4;
    pub const DATA_CORRUPTED: i32 = 5;
    pub const UNSUPPORTED_CODEC: i32 = 7;
}

/// Output rate of old interfaces.
const OLD_RATE: u32 = 11_025;
/// Recording after the stop call.
const TAIL: Duration = Duration::from_millis(250);
/// Quieter frames count as silence.
const QUIET: f64 = 150.0;
/// Quiet frames ending a talk.
const HANGOVER: u32 = 25;
/// Frames kept from before speech.
const PREROLL: usize = 3;
/// Frames kept for slow games.
const MAX_QUEUED: usize = 250;
/// Speakers decoded at once.
const MAX_SPEAKERS: usize = 64;

/// Drops silence, encodes the rest.
#[derive(Default)]
struct Recorder {
    encoder: Option<Encoder>,
    /// Quiet frames left; 0 is silent.
    open: u32,
    preroll: VecDeque<Vec<i16>>,
    queue: VecDeque<Frame>,
}

fn is_quiet(pcm: &[i16]) -> bool {
    let sum: f64 = pcm.iter().map(|s| f64::from(*s).powi(2)).sum();
    (sum / pcm.len().max(1) as f64).sqrt() < QUIET
}

impl Recorder {
    fn push(&mut self, pcm: &[i16]) {
        if !is_quiet(pcm) {
            self.open = HANGOVER;
        } else if self.open == 0 {
            if self.preroll.len() == PREROLL {
                self.preroll.pop_front();
            }
            self.preroll.push_back(pcm.to_vec());
            return;
        } else {
            self.open -= 1;
        }
        let earlier = std::mem::take(&mut self.preroll);
        for old in &earlier {
            self.encode(old);
        }
        self.encode(pcm);
        if self.open == 0 {
            self.finish();
        }
    }

    fn encode(&mut self, pcm: &[i16]) {
        if self.encoder.is_none() {
            self.encoder = Encoder::new();
        }
        let Some(frame) = self.encoder.as_mut().and_then(|e| e.encode(pcm)) else {
            return;
        };
        if self.queue.len() == MAX_QUEUED {
            self.queue.pop_front();
        }
        self.queue.push_back(frame);
    }

    /// Marks the end of a talk.
    fn finish(&mut self) {
        self.open = 0;
        self.preroll.clear();
        if let Some(last) = self.queue.back_mut() {
            last.last = true;
        }
        if let Some(encoder) = &mut self.encoder {
            encoder.reset();
        }
    }
}

/// The one microphone of the game.
#[derive(Default)]
struct Session {
    recorder: Recorder,
    /// The game started recording.
    recording: bool,
    /// Set once it asked to stop.
    stop_at: Option<Instant>,
    /// The capture thread is alive.
    thread: bool,
}

static SESSION: LazyLock<Mutex<Session>> = LazyLock::new(Mutex::default);

fn session() -> MutexGuard<'static, Session> {
    SESSION.lock().unwrap_or_else(|e| e.into_inner())
}

/// Takes one frame; false ends capture.
fn captured(pcm: &[i16; FRAME]) -> bool {
    let mut s = session();
    if s.stop_at.is_some_and(|at| Instant::now() >= at) {
        s.recorder.finish();
        (s.recording, s.stop_at, s.thread) = (false, None, false);
        return false;
    }
    s.recorder.push(pcm);
    true
}

fn capture() {
    let failed = match Microphone::open() {
        Ok(mut mic) => {
            let mut pcm = [0; FRAME];
            loop {
                if !mic.read(&mut pcm) {
                    break "recording stopped unexpectedly".to_owned();
                }
                if !captured(&pcm) {
                    return;
                }
            }
        }
        Err(e) => e,
    };
    log::once("voice", &format!("voice recording: {failed}"));
    let mut s = session();
    s.recorder.finish();
    s.thread = false;
    if s.stop_at.take().is_some() {
        s.recording = false;
    }
}

fn start() {
    let mut s = session();
    s.recording = true;
    s.stop_at = None;
    if s.thread {
        return;
    }
    s.recorder.queue.clear();
    let spawned = std::thread::Builder::new()
        .name("aurelia-voice".into())
        .spawn(|| {
            guard("voice capture", (), capture);
        });
    s.thread = spawned.is_ok();
}

fn stop() {
    let mut s = session();
    if !s.thread {
        s.recording = false;
    } else if s.stop_at.is_none() {
        s.stop_at = Some(Instant::now() + TAIL);
    }
}

fn clamp_rate(rate: u32) -> u32 {
    if rate == 0 {
        RATE
    } else {
        rate.clamp(8_000, 48_000)
    }
}

/// Bytes of `samples` at `rate`.
fn pcm_size(samples: usize, rate: u32) -> usize {
    (samples as u64 * u64::from(rate)).div_ceil(u64::from(RATE)) as usize * 2
}

/// Voice result without any data.
fn empty(s: &Session) -> i32 {
    if s.recording {
        result::NO_DATA
    } else {
        result::NOT_RECORDING
    }
}

/// Result, packet size, PCM size.
fn available(rate: u32) -> (i32, usize, usize) {
    let s = session();
    let queue = &s.recorder.queue;
    if queue.is_empty() {
        return (empty(&s), 0, 0);
    }
    let packed = codec::OVERHEAD + queue.iter().map(Frame::size).sum::<usize>();
    let samples = queue.iter().map(|f| f.pcm.len()).sum();
    (result::OK, packed, pcm_size(samples, clamp_rate(rate)))
}

/// Room in each wanted buffer.
struct Room {
    packet: Option<usize>,
    pcm: Option<(usize, u32)>,
}

/// Whole frames that fit both buffers.
fn voice(steam_id: u64, room: &Room) -> Result<(Vec<u8>, Vec<i16>), i32> {
    let mut s = session();
    if s.recorder.queue.is_empty() {
        return Err(empty(&s));
    }
    let (mut packed, mut samples, mut count) = (codec::OVERHEAD, 0, 0);
    for frame in &s.recorder.queue {
        packed += frame.size();
        samples += frame.pcm.len();
        let packet_fits = room.packet.is_none_or(|r| packed <= r);
        let pcm_fits = room
            .pcm
            .is_none_or(|(r, rate)| pcm_size(samples, rate) <= r);
        if !packet_fits || !pcm_fits {
            break;
        }
        count += 1;
    }
    if count == 0 {
        return Err(result::BUFFER_TOO_SMALL);
    }
    let frames: Vec<Frame> = s.recorder.queue.drain(..count).collect();
    drop(s);
    let packet = match room.packet {
        Some(_) => codec::packet(steam_id, &frames),
        None => Vec::new(),
    };
    let pcm = room.pcm.map_or(Vec::new(), |(_, rate)| {
        let all: Vec<i16> = frames.iter().flat_map(|f| f.pcm.iter().copied()).collect();
        Resampler::default().run(&all, RATE, rate)
    });
    Ok((packet, pcm))
}

struct Speaker {
    decoder: Decoder,
    used: Instant,
    /// Audio that did not fit.
    kept: Option<(Vec<u8>, Vec<i16>)>,
}

static SPEAKERS: LazyLock<Mutex<HashMap<u64, Speaker>>> = LazyLock::new(Mutex::default);

/// Decodes into `room` bytes.
fn decompress(packet: &[u8], room: usize, rate: u32) -> Result<Vec<i16>, (i32, usize)> {
    let rate = clamp_rate(rate);
    let bad = |e| match e {
        Bad::Corrupted => (result::DATA_CORRUPTED, 0),
        Bad::Codec => (result::UNSUPPORTED_CODEC, 0),
    };
    let (id, sections) = codec::open(packet).map_err(bad)?;
    let mut speakers = SPEAKERS.lock().unwrap_or_else(|e| e.into_inner());
    if speakers.get(&id).is_none_or(|s| s.decoder.rate != rate) {
        if speakers.len() >= MAX_SPEAKERS {
            let oldest = speakers.iter().min_by_key(|(_, s)| s.used).map(|(k, _)| *k);
            oldest.and_then(|k| speakers.remove(&k));
        }
        let decoder = Decoder::new(rate).ok_or((result::DATA_CORRUPTED, 0))?;
        let speaker = Speaker {
            decoder,
            used: Instant::now(),
            kept: None,
        };
        speakers.insert(id, speaker);
    }
    let speaker = speakers.get_mut(&id).ok_or((result::DATA_CORRUPTED, 0))?;
    speaker.used = Instant::now();
    // Retries must not decode twice.
    let pcm = match speaker.kept.take() {
        Some((kept, pcm)) if kept == packet => pcm,
        _ => speaker.decoder.decode(sections).map_err(bad)?,
    };
    let size = pcm.len() * 2;
    if size > room {
        speaker.kept = Some((packet.to_vec(), pcm));
        return Err((result::BUFFER_TOO_SMALL, size));
    }
    Ok(pcm)
}

fn put(out: *mut u32, value: usize) {
    if !out.is_null() {
        // SAFETY: caller passes valid pointer.
        unsafe { out.write_unaligned(u32::try_from(value).unwrap_or(u32::MAX)) };
    }
}

/// Copies to a checked game buffer.
fn copy(out: *mut c_void, bytes: &[u8]) {
    if !out.is_null() {
        // SAFETY: callers checked the size.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast(), bytes.len()) };
    }
}

fn bytes_of(pcm: &[i16]) -> Vec<u8> {
    pcm.iter().flat_map(|s| s.to_le_bytes()).collect()
}

/// A game's output buffer.
struct Out {
    wanted: bool,
    data: *mut c_void,
    size: u32,
    written: *mut u32,
}

impl Out {
    fn room(&self) -> Option<usize> {
        (self.wanted && !self.data.is_null()).then_some(self.size as usize)
    }
}

fn get_voice_into(packet: &Out, pcm: &Out, rate: u32) -> i32 {
    put(packet.written, 0);
    put(pcm.written, 0);
    let room = Room {
        packet: packet.room(),
        pcm: pcm.room().map(|r| (r, clamp_rate(rate))),
    };
    if room.packet.is_none() && room.pcm.is_none() {
        let (result, ..) = available(rate);
        return if result == result::OK {
            result::BUFFER_TOO_SMALL
        } else {
            result
        };
    }
    match voice(licensing::steam_id(), &room) {
        Ok((bytes, samples)) => {
            if room.packet.is_some() {
                copy(packet.data, &bytes);
                put(packet.written, bytes.len());
            }
            if room.pcm.is_some() {
                copy(pcm.data, &bytes_of(&samples));
                put(pcm.written, samples.len() * 2);
            }
            result::OK
        }
        Err(e) => e,
    }
}

fn decompress_into(data: *const c_void, size: u32, out: &Out, rate: u32) -> i32 {
    put(out.written, 0);
    if data.is_null() {
        return result::DATA_CORRUPTED;
    }
    // SAFETY: caller passes `size` bytes.
    let packet = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size as usize) };
    match decompress(packet, out.room().unwrap_or(0), rate) {
        Ok(pcm) => {
            copy(out.data, &bytes_of(&pcm));
            put(out.written, pcm.len() * 2);
            result::OK
        }
        Err((error, needed)) => {
            put(out.written, needed);
            error
        }
    }
}

extern "C" fn start_voice_recording(_this: *mut Iface) {
    guard("StartVoiceRecording", (), start)
}

extern "C" fn stop_voice_recording(_this: *mut Iface) {
    guard("StopVoiceRecording", (), stop)
}

extern "C" fn get_available_voice(
    _this: *mut Iface,
    packet: *mut u32,
    pcm: *mut u32,
    rate: u32,
) -> i32 {
    guard("GetAvailableVoice", result::NOT_RECORDING, || {
        let (result, packed, samples) = available(rate);
        put(packet, packed);
        put(pcm, samples);
        result
    })
}

/// Versions before 016.
extern "C" fn get_available_voice_old(this: *mut Iface, packet: *mut u32, pcm: *mut u32) -> i32 {
    get_available_voice(this, packet, pcm, OLD_RATE)
}

extern "C" fn get_voice(
    _this: *mut Iface,
    want_packet: bool,
    data: *mut c_void,
    size: u32,
    written: *mut u32,
    want_pcm: bool,
    pcm: *mut c_void,
    pcm_size: u32,
    pcm_written: *mut u32,
    rate: u32,
) -> i32 {
    guard("GetVoice", result::NOT_RECORDING, || {
        let packet = Out {
            wanted: want_packet,
            data,
            size,
            written,
        };
        let pcm = Out {
            wanted: want_pcm,
            data: pcm,
            size: pcm_size,
            written: pcm_written,
        };
        get_voice_into(&packet, &pcm, rate)
    })
}

/// Versions before 016.
extern "C" fn get_voice_old(
    this: *mut Iface,
    want_packet: bool,
    data: *mut c_void,
    size: u32,
    written: *mut u32,
    want_pcm: bool,
    pcm: *mut c_void,
    pcm_size: u32,
    pcm_written: *mut u32,
) -> i32 {
    get_voice(
        this,
        want_packet,
        data,
        size,
        written,
        want_pcm,
        pcm,
        pcm_size,
        pcm_written,
        OLD_RATE,
    )
}

/// Versions 011 and 012.
extern "C" fn get_compressed_voice(
    this: *mut Iface,
    data: *mut c_void,
    size: u32,
    written: *mut u32,
) -> i32 {
    let none = std::ptr::null_mut();
    let no_count = std::ptr::null_mut();
    get_voice_old(this, true, data, size, written, false, none, 0, no_count)
}

extern "C" fn decompress_voice(
    _this: *mut Iface,
    packet: *const c_void,
    packet_size: u32,
    data: *mut c_void,
    size: u32,
    written: *mut u32,
    rate: u32,
) -> i32 {
    guard("DecompressVoice", result::DATA_CORRUPTED, || {
        let out = Out {
            wanted: true,
            data,
            size,
            written,
        };
        decompress_into(packet, packet_size, &out, rate)
    })
}

/// Versions before 015.
extern "C" fn decompress_voice_old(
    this: *mut Iface,
    packet: *const c_void,
    packet_size: u32,
    data: *mut c_void,
    size: u32,
    written: *mut u32,
) -> i32 {
    decompress_voice(this, packet, packet_size, data, size, written, OLD_RATE)
}

extern "C" fn optimal_rate(_this: *mut Iface) -> u32 {
    RATE
}

/// Implemented voice slot by name.
pub fn method(version: &str, name: &str) -> Option<Slot> {
    let number: u32 = version.strip_prefix("SteamUser")?.parse().ok()?;
    let slot = match name {
        "StartVoiceRecording" => start_voice_recording as Slot,
        "StopVoiceRecording" => stop_voice_recording as Slot,
        "GetCompressedVoice" => get_compressed_voice as Slot,
        "GetAvailableVoice" if number < 16 => get_available_voice_old as Slot,
        "GetAvailableVoice" => get_available_voice as Slot,
        "GetVoice" if number < 16 => get_voice_old as Slot,
        "GetVoice" => get_voice as Slot,
        "DecompressVoice" if number < 15 => decompress_voice_old as Slot,
        "DecompressVoice" => decompress_voice as Slot,
        "GetVoiceOptimalSampleRate" => optimal_rate as Slot,
        _ => return None,
    };
    Some(slot)
}

#[cfg(test)]
#[path = "voice_tests.rs"]
mod tests;
