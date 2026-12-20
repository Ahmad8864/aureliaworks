//! Steam Voice packets and Opus.
//!
//! SteamID, typed sections, then CRC32.

use std::ptr::NonNull;

use unsafe_libopus::{
    OPUS_APPLICATION_VOIP, OPUS_RESET_STATE, OPUS_SET_BITRATE_REQUEST, OPUS_SET_SIGNAL_REQUEST,
    OPUS_SIGNAL_VOICE, OpusDecoder, OpusEncoder, opus_decode, opus_decoder_create,
    opus_decoder_ctl, opus_decoder_destroy, opus_encode, opus_encoder_create, opus_encoder_ctl,
    opus_encoder_destroy,
};

/// Rate Steam records at.
pub const RATE: u32 = 24_000;
/// Samples in 20 ms.
pub const FRAME: usize = 480;

/// Section types in a packet.
mod section {
    pub const SILENCE: u8 = 0;
    pub const OPUS: u8 = 5;
    pub const OPUS_PLC: u8 = 6;
    pub const RATE: u8 = 11;
}

/// Frame length ending a talk.
const END_OF_TALK: u16 = u16::MAX;
/// SteamID and checksum.
const ENVELOPE: usize = 8 + 4;
/// Envelope, rate and Opus headers.
pub const OVERHEAD: usize = ENVELOPE + 3 + 3;
/// Length and sequence per frame.
pub const FRAME_HEADER: usize = 4;
/// End marker size.
pub const END_SIZE: usize = 2;
/// Lost frames worth concealing.
const MAX_CONCEALED: u16 = 10;
/// Longest Opus packet, 48 kHz.
const MAX_SAMPLES: usize = 5760;
/// Output samples per packet; 60 s.
const MAX_OUTPUT: usize = 48_000 * 60;
const BITRATE: i32 = 32_000;
const MAX_OPUS: usize = 1275;

/// Why a packet does not decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    Corrupted,
    Codec,
}

/// CRC-32 as in zlib.
pub fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
            (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg())
        })
    })
}

/// One encoded 20 ms frame.
#[derive(Clone, Debug)]
pub struct Frame {
    pub opus: Vec<u8>,
    pub seq: u16,
    /// Same audio, not encoded.
    pub pcm: Vec<i16>,
    /// The talk ends here.
    pub last: bool,
}

impl Frame {
    /// Bytes inside a packet.
    pub fn size(&self) -> usize {
        FRAME_HEADER + self.opus.len() + if self.last { END_SIZE } else { 0 }
    }
}

/// Builds one packet.
pub fn packet(steam_id: u64, frames: &[Frame]) -> Vec<u8> {
    let mut body = Vec::new();
    for frame in frames {
        let len = u16::try_from(frame.opus.len()).unwrap_or(0);
        body.extend_from_slice(&len.to_le_bytes());
        body.extend_from_slice(&frame.seq.to_le_bytes());
        body.extend_from_slice(&frame.opus[..usize::from(len)]);
        if frame.last {
            body.extend_from_slice(&END_OF_TALK.to_le_bytes());
        }
    }
    let mut out = steam_id.to_le_bytes().to_vec();
    out.push(section::RATE);
    out.extend_from_slice(&24_000u16.to_le_bytes());
    out.push(section::OPUS_PLC);
    let len = u16::try_from(body.len()).unwrap_or(u16::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&body);
    let crc = crc32(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    out
}

/// Opus voice encoder.
pub struct Encoder {
    raw: NonNull<OpusEncoder>,
    seq: u16,
}

// SAFETY: plain memory, one owner.
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn new() -> Option<Self> {
        let mut error = 0;
        // SAFETY: arguments are valid.
        let raw = unsafe { opus_encoder_create(RATE as i32, 1, OPUS_APPLICATION_VOIP, &mut error) };
        let raw = NonNull::new(raw)?;
        // SAFETY: the encoder is live.
        unsafe {
            opus_encoder_ctl!(raw.as_ptr(), OPUS_SET_BITRATE_REQUEST, BITRATE);
            opus_encoder_ctl!(raw.as_ptr(), OPUS_SET_SIGNAL_REQUEST, OPUS_SIGNAL_VOICE);
        }
        Some(Self { raw, seq: 0 })
    }

    /// Encodes exactly one frame.
    pub fn encode(&mut self, pcm: &[i16]) -> Option<Frame> {
        if pcm.len() != FRAME {
            return None;
        }
        let mut opus = vec![0u8; MAX_OPUS];
        // SAFETY: both buffers fit.
        let len = unsafe {
            opus_encode(
                self.raw.as_ptr(),
                pcm.as_ptr(),
                FRAME as i32,
                opus.as_mut_ptr(),
                MAX_OPUS as i32,
            )
        };
        opus.truncate(usize::try_from(len).ok().filter(|l| *l > 0)?);
        let seq = self.seq;
        self.seq = seq.wrapping_add(1);
        Some(Frame {
            opus,
            seq,
            pcm: pcm.to_vec(),
            last: false,
        })
    }

    /// The next talk starts over.
    pub fn reset(&mut self) {
        // SAFETY: the encoder is live.
        unsafe { opus_encoder_ctl!(self.raw.as_ptr(), OPUS_RESET_STATE) };
        self.seq = 0;
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: freed once.
        unsafe { opus_encoder_destroy(self.raw.as_ptr()) };
    }
}

/// Linear resampler, continuous across calls.
#[derive(Default)]
pub struct Resampler {
    /// Last input of the previous call.
    before: i16,
    /// Position in output-rate steps.
    phase: u64,
}

impl Resampler {
    pub fn run(&mut self, input: &[i16], from: u32, to: u32) -> Vec<i16> {
        if from == to || input.is_empty() {
            return input.to_vec();
        }
        let (from, to) = (u64::from(from), u64::from(to));
        let end = input.len() as u64 * to;
        let mut out = Vec::with_capacity((end / from) as usize + 1);
        while self.phase < end {
            let at = (self.phase / to) as usize;
            let part = (self.phase % to) as i64;
            let left = i64::from(if at == 0 { self.before } else { input[at - 1] });
            let right = i64::from(input[at]);
            out.push((left + (right - left) * part / to as i64) as i16);
            self.phase += from;
        }
        self.phase -= end;
        self.before = input[input.len() - 1];
        out
    }
}

/// Rate Opus decodes to.
fn opus_rate(wanted: u32) -> u32 {
    match wanted {
        8_000 | 12_000 | 16_000 | 24_000 | 48_000 => wanted,
        w if w < RATE => RATE,
        _ => 48_000,
    }
}

/// Decoder for one speaker.
pub struct Decoder {
    raw: NonNull<OpusDecoder>,
    /// Output rate of Opus.
    inner: u32,
    /// Rate the game asked for.
    pub rate: u32,
    seq: u16,
    resampler: Resampler,
    /// Samples in the last frame.
    last: usize,
}

// SAFETY: plain memory, one owner.
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new(rate: u32) -> Option<Self> {
        let inner = opus_rate(rate);
        let mut error = 0;
        // SAFETY: arguments are valid.
        let raw = unsafe { opus_decoder_create(inner as i32, 1, &mut error) };
        Some(Self {
            raw: NonNull::new(raw)?,
            inner,
            rate,
            seq: 0,
            resampler: Resampler::default(),
            last: inner as usize / 50,
        })
    }

    fn reset(&mut self) {
        // SAFETY: the decoder is live.
        unsafe { opus_decoder_ctl!(self.raw.as_ptr(), OPUS_RESET_STATE) };
        self.seq = 0;
    }

    /// Decodes a frame; `None` conceals one.
    fn frame(&mut self, opus: Option<&[u8]>, out: &mut Vec<i16>) -> Result<(), Bad> {
        let room = if opus.is_some() {
            MAX_SAMPLES
        } else {
            self.last
        };
        let start = out.len();
        out.resize(start + room, 0);
        let (data, len) = opus.map_or((std::ptr::null(), 0), |o| (o.as_ptr(), o.len() as i32));
        // SAFETY: `room` samples are writable.
        let count = unsafe {
            opus_decode(
                self.raw.as_ptr(),
                data,
                len,
                out[start..].as_mut_ptr(),
                room as i32,
                0,
            )
        };
        let count = usize::try_from(count).unwrap_or(0);
        out.truncate(start + count);
        if count == 0 {
            return Err(Bad::Corrupted);
        }
        self.last = count;
        Ok(())
    }

    fn silence(&self, samples: usize, out: &mut Vec<i16>) {
        out.resize(out.len() + samples, 0);
    }

    /// Frames of one Opus section.
    fn frames(&mut self, mut data: &[u8], plc: bool, out: &mut Vec<i16>) -> Result<(), Bad> {
        while !data.is_empty() {
            if out.len() > MAX_OUTPUT {
                return Err(Bad::Corrupted);
            }
            let len = take_u16(&mut data)?;
            if len == END_OF_TALK {
                self.reset();
                continue;
            }
            if plc {
                let seq = take_u16(&mut data)?;
                let lost = seq.wrapping_sub(self.seq);
                if seq < self.seq || lost > MAX_CONCEALED {
                    self.reset();
                } else {
                    for _ in 0..lost {
                        self.frame(None, out)?;
                    }
                }
                self.seq = seq.wrapping_add(1);
            }
            let opus = take(&mut data, usize::from(len))?;
            if opus.is_empty() {
                // Steam sent nothing here.
                self.silence(self.last, out);
            } else {
                self.frame(Some(opus), out)?;
            }
        }
        Ok(())
    }

    /// Decodes the sections of a packet.
    pub fn decode(&mut self, mut data: &[u8]) -> Result<Vec<i16>, Bad> {
        let mut out = Vec::new();
        let mut sent_at = RATE;
        while !data.is_empty() {
            let kind = take(&mut data, 1)?[0];
            match kind {
                section::RATE => sent_at = u32::from(take_u16(&mut data)?).max(1),
                section::SILENCE => {
                    let samples = u64::from(take_u16(&mut data)?) * u64::from(self.inner);
                    let samples = (samples / u64::from(sent_at)) as usize;
                    if out.len() + samples > MAX_OUTPUT {
                        return Err(Bad::Corrupted);
                    }
                    self.silence(samples, &mut out);
                }
                section::OPUS | section::OPUS_PLC => {
                    let len = take_u16(&mut data)?;
                    let body = take(&mut data, usize::from(len))?;
                    self.frames(body, kind == section::OPUS_PLC, &mut out)?;
                }
                _ => return Err(Bad::Codec),
            }
        }
        Ok(self.resampler.run(&out, self.inner, self.rate))
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: freed once.
        unsafe { opus_decoder_destroy(self.raw.as_ptr()) };
    }
}

fn take<'a>(data: &mut &'a [u8], len: usize) -> Result<&'a [u8], Bad> {
    let (head, rest) = data.split_at_checked(len).ok_or(Bad::Corrupted)?;
    *data = rest;
    Ok(head)
}

fn take_u16(data: &mut &[u8]) -> Result<u16, Bad> {
    let bytes = take(data, 2)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

/// Speaker and sections, checksum verified.
pub fn open(packet: &[u8]) -> Result<(u64, &[u8]), Bad> {
    let body = packet
        .len()
        .checked_sub(4)
        .filter(|b| *b >= 8)
        .ok_or(Bad::Corrupted)?;
    let (body, crc) = packet.split_at(body);
    if crc32(body).to_le_bytes() != crc {
        return Err(Bad::Corrupted);
    }
    let (id, sections) = body.split_at(8);
    let id = id.try_into().map_err(|_| Bad::Corrupted)?;
    Ok((u64::from_le_bytes(id), sections))
}

#[cfg(test)]
#[path = "voice_codec_tests.rs"]
mod tests;
