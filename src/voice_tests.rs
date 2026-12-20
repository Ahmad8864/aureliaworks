use super::*;

const NULL: *mut Iface = std::ptr::null_mut();

fn loud() -> Vec<i16> {
    (0..FRAME)
        .map(|i| if i % 50 < 25 { 5000 } else { -5000 })
        .collect()
}

#[test]
fn silence_is_dropped() {
    let mut r = Recorder::default();
    for _ in 0..10 {
        r.push(&[0; FRAME]);
    }
    assert!(r.queue.is_empty());
    r.push(&loud());
    // The start of speech survives.
    assert_eq!(r.queue.len(), PREROLL + 1);
    for _ in 0..100 {
        r.push(&[0; FRAME]);
    }
    assert_eq!(r.queue.len(), PREROLL + 1 + HANGOVER as usize);
    assert!(r.queue.back().unwrap().last);
    r.push(&loud());
    let next = r.queue.iter().skip_while(|f| !f.last).nth(1).unwrap();
    assert_eq!(next.seq, 0, "a new talk");
}

#[test]
fn slow_games_lose_old_audio() {
    let mut r = Recorder::default();
    for _ in 0..MAX_QUEUED + 5 {
        r.push(&loud());
    }
    assert_eq!(r.queue.len(), MAX_QUEUED);
    assert_eq!(r.queue[0].seq, 5);
}

#[test]
fn too_small_buffers_keep_the_audio() {
    let mut encoder = Encoder::new().unwrap();
    let frames: Vec<Frame> = (0..3).map(|_| encoder.encode(&loud()).unwrap()).collect();
    let packet = codec::packet(4242, &frames);
    let needed = FRAME * 3 * 2;
    for _ in 0..2 {
        assert_eq!(
            decompress(&packet, 10, RATE),
            Err((result::BUFFER_TOO_SMALL, needed))
        );
    }
    assert_eq!(decompress(&packet, needed, RATE).unwrap().len(), FRAME * 3);
    assert_eq!(
        decompress(&packet[1..], needed, RATE),
        Err((result::DATA_CORRUPTED, 0))
    );
}

/// One test: the microphone is global.
#[test]
fn record_and_play() {
    let (mut size, mut pcm_size) = (9u32, 9u32);
    let wait = |size: &mut u32, pcm_size: &mut u32, want: i32| {
        for _ in 0..500 {
            if get_available_voice(NULL, size, pcm_size, 48_000) == want {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("never reached {want}");
    };
    assert_eq!(
        get_available_voice(NULL, &mut size, &mut pcm_size, 0),
        result::NOT_RECORDING
    );
    assert_eq!((size, pcm_size), (0, 0));

    start_voice_recording(NULL);
    start_voice_recording(NULL);
    wait(&mut size, &mut pcm_size, result::OK);
    assert!(size > 12 && pcm_size >= 1920, "{size} {pcm_size}");

    let mut tiny = [0u8; 8];
    let mut written = 1;
    let small = get_compressed_voice(NULL, tiny.as_mut_ptr().cast(), 8, &mut written);
    assert_eq!((small, written), (result::BUFFER_TOO_SMALL, 0));

    let mut packet = vec![0u8; 8192];
    let mut raw = vec![0u8; 40_000];
    let mut raw_written = 0;
    let got = get_voice(
        NULL,
        true,
        packet.as_mut_ptr().cast(),
        8192,
        &mut written,
        true,
        raw.as_mut_ptr().cast(),
        40_000,
        &mut raw_written,
        48_000,
    );
    assert_eq!(got, result::OK);
    assert!(written >= size && raw_written >= 1920);

    let mut out = vec![0u8; 400_000];
    let mut heard = 0;
    let played = decompress_voice(
        NULL,
        packet.as_ptr().cast(),
        written,
        out.as_mut_ptr().cast(),
        400_000,
        &mut heard,
        48_000,
    );
    assert_eq!((played, heard), (result::OK, raw_written));
    let old = decompress_voice_old(
        NULL,
        packet.as_ptr().cast(),
        written,
        out.as_mut_ptr().cast(),
        400_000,
        &mut heard,
    );
    assert_eq!(old, result::OK);
    assert!(heard.abs_diff(raw_written * 11_025 / 48_000) <= 4);

    // The tail still arrives.
    stop_voice_recording(NULL);
    std::thread::sleep(TAIL + Duration::from_millis(100));
    while get_compressed_voice(NULL, packet.as_mut_ptr().cast(), 8192, &mut written) == result::OK {
    }
    wait(&mut size, &mut pcm_size, result::NOT_RECORDING);
}

#[test]
fn versions_get_their_signatures() {
    let same = |a: &str, b: &str, name: &str| {
        std::ptr::eq(method(a, name).unwrap(), method(b, name).unwrap())
    };
    assert!(!same("SteamUser015", "SteamUser016", "GetVoice"));
    assert!(!same("SteamUser015", "SteamUser016", "GetAvailableVoice"));
    assert!(!same("SteamUser014", "SteamUser015", "DecompressVoice"));
    assert!(same("SteamUser016", "SteamUser023", "GetVoice"));
    assert!(method("SteamUser023", "GetSteamID").is_none());
}
