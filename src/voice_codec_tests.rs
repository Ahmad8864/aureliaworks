use super::*;

/// A 440 Hz tone.
pub fn tone(samples: usize) -> Vec<i16> {
    (0..samples)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            ((t * 440.0 * std::f32::consts::TAU).sin() * 9000.0) as i16
        })
        .collect()
}

fn loudness(pcm: &[i16]) -> f64 {
    let sum: f64 = pcm.iter().map(|s| f64::from(*s).powi(2)).sum();
    (sum / pcm.len().max(1) as f64).sqrt()
}

fn encoded(count: usize) -> Vec<Frame> {
    let mut encoder = Encoder::new().unwrap();
    tone(FRAME * count)
        .chunks(FRAME)
        .map(|c| encoder.encode(c).unwrap())
        .collect()
}

fn decode(decoder: &mut Decoder, packet: &[u8]) -> Result<Vec<i16>, Bad> {
    decoder.decode(open(packet)?.1)
}

#[test]
fn crc_matches_zlib() {
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
}

#[test]
fn packet_has_steams_layout() {
    let frames = encoded(2);
    let bytes = packet(76_561_198_258_702_230, &frames);
    assert_eq!(&bytes[..8], &76_561_198_258_702_230u64.to_le_bytes());
    // As in captured packets.
    assert_eq!(&bytes[8..12], &[0x0B, 0xC0, 0x5D, 0x06]);
    let body = usize::from(u16::from_le_bytes([bytes[12], bytes[13]]));
    assert_eq!(bytes.len(), 14 + body + 4);
    let first = frames[0].opus.len() as u16;
    assert_eq!(&bytes[14..16], &first.to_le_bytes());
    assert_eq!(&bytes[16..18], &[0, 0]);
    assert_eq!(bytes.len(), OVERHEAD + frames[0].size() + frames[1].size());
}

#[test]
fn audio_survives_at_every_rate() {
    let bytes = packet(1, &encoded(25));
    for rate in [11_025, 16_000, 22_050, 24_000, 44_100, 48_000] {
        let mut decoder = Decoder::new(rate).unwrap();
        let pcm = decode(&mut decoder, &bytes).unwrap();
        let expected = rate as usize / 2;
        assert!(pcm.len().abs_diff(expected) <= 2, "{rate}: {}", pcm.len());
        let level = loudness(&pcm[expected / 2..]);
        assert!((4000.0..9000.0).contains(&level), "{rate}: {level}");
    }
}

#[test]
fn lost_frames_are_concealed() {
    let mut frames = encoded(10);
    frames.drain(3..5);
    let mut decoder = Decoder::new(RATE).unwrap();
    let pcm = decode(&mut decoder, &packet(1, &frames)).unwrap();
    assert_eq!(pcm.len(), FRAME * 10);
}

#[test]
fn a_new_talk_is_not_loss() {
    let mut frames = encoded(3);
    frames[2].last = true;
    let mut decoder = Decoder::new(RATE).unwrap();
    for _ in 0..2 {
        let pcm = decode(&mut decoder, &packet(1, &frames)).unwrap();
        assert_eq!(pcm.len(), FRAME * 3);
    }
    // Joining late conceals nothing.
    let mut late = encoded(1);
    late[0].seq = 5000;
    let mut decoder = Decoder::new(RATE).unwrap();
    let pcm = decode(&mut decoder, &packet(1, &late)).unwrap();
    assert_eq!(pcm.len(), FRAME);
}

fn sealed(sections: &[u8]) -> Vec<u8> {
    let mut out = 1u64.to_le_bytes().to_vec();
    out.extend_from_slice(sections);
    let crc = crc32(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    out
}

#[test]
fn silence_is_scaled() {
    let mut decoder = Decoder::new(48_000).unwrap();
    let bytes = sealed(&[11, 0xC0, 0x5D, 0, 100, 0]);
    assert_eq!(decode(&mut decoder, &bytes).unwrap(), vec![0; 200]);
}

#[test]
fn bad_packets_are_refused() {
    let mut decoder = Decoder::new(RATE).unwrap();
    let good = packet(1, &encoded(1));
    for len in 0..good.len() {
        assert_eq!(decode(&mut decoder, &good[..len]), Err(Bad::Corrupted));
    }
    // SILK came before Opus.
    let silk = sealed(&[4, 0, 0]);
    assert_eq!(decode(&mut decoder, &silk), Err(Bad::Codec));
    for sections in [&[6u8, 9, 0, 1][..], &[6, 4, 0, 9, 0, 0, 0], &[11, 1]] {
        let bytes = sealed(sections);
        assert_eq!(decode(&mut decoder, &bytes), Err(Bad::Corrupted));
    }
}

#[test]
fn resampler_keeps_the_count() {
    let mut resampler = Resampler::default();
    let total: usize = (0..50)
        .map(|_| resampler.run(&[5; 480], RATE, 11_025).len())
        .sum();
    assert_eq!(total, 11_025);
}
