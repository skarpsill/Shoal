use super::*;

use super::test_wav::write_temp_file;
// --- FLAC decoder, 32-bit side channels, MD5, MQA and scanner ------------

pub(super) fn flac_fixture_path(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/flac")
        .join(name)
}

pub(super) fn flac_fixture_raw(name: &str) -> Vec<u8> {
    std::fs::read(flac_fixture_path(&format!("{name}.raw"))).expect("read flac raw fixture")
}

fn flac_left(value: i64, bits: u32) -> i32 {
    let v = value as i32;
    if bits >= 32 {
        v
    } else {
        (v as u32).wrapping_shl(32 - bits) as i32
    }
}

fn flac_raw_left_i32(raw: &[u8], bits: usize) -> Vec<i32> {
    match bits {
        4 => raw.iter().map(|b| flac_left(*b as i8 as i64, 4)).collect(),
        16 => raw
            .chunks_exact(2)
            .map(|c| flac_left(i16::from_le_bytes([c[0], c[1]]) as i64, 16))
            .collect(),
        24 => raw
            .chunks_exact(3)
            .map(|c| {
                let u = (c[0] as u32) | ((c[1] as u32) << 8) | ((c[2] as u32) << 16);
                let signed = ((u << 8) as i32) >> 8;
                flac_left(signed as i64, 24)
            })
            .collect(),
        32 => raw
            .chunks_exact(4)
            .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
        _ => unreachable!("unsupported test bit depth {bits}"),
    }
}

#[test]
fn flac_32bit_stereo_all_decorrelations_are_sample_exact() {
    let cases = [
        ("pcm32_192000_stereo_indep", 192_000u32),
        ("pcm32_48000_stereo_ls", 48_000),
        ("pcm32_48000_stereo_rs", 48_000),
        ("pcm32_48000_stereo_ms", 48_000),
    ];
    for (name, rate) in cases {
        let path = flac_fixture_path(&format!("{name}.flac"));
        let raw = flac_fixture_raw(name);
        let expected = flac_raw_left_i32(&raw, 32);
        let frames = expected.len() / 2;
        let mut src = FlacRawSource::open(&path).expect("open 32-bit flac");
        assert_eq!(src.sample_rate(), rate, "{name}");
        assert_eq!(src.exact_bits(), Some(32), "{name}");
        assert!(
            (src.duration() - frames as f64 / rate as f64).abs() < 1e-9,
            "{name}: duration {}",
            src.duration()
        );
        let mut exact = Vec::new();
        assert!(src.read_exact_i32(&mut exact, frames + 16), "{name}");
        assert_eq!(exact, expected, "{name}: sample-exact 32-bit");
        assert!(
            expected.iter().any(|v| (v & 0xff) != 0),
            "{name}: low 8 bits must carry real data"
        );
        src.seek(0.0);
        let mut f64_out = Vec::new();
        src.read(&mut f64_out, frames);
        for (got, exp) in f64_out.iter().zip(expected.iter()) {
            assert_eq!(*got, *exp as f64 / 2_147_483_648.0, "{name}: f64");
        }
    }
}

#[test]
fn flac_bitdepths_rates_channels_matrix() {
    let cases = [
        ("pcm16_44100_stereo", 16usize, 2usize, 44_100u32),
        ("pcm24_96000_stereo", 24, 2, 96_000),
        ("pcm24_352800_stereo", 24, 2, 352_800),
        ("pcm16_384000_mono", 16, 1, 384_000),
        ("pcm16_768000_stereo", 16, 2, 768_000),
        ("pcm24_48000_5_1_flac", 24, 6, 48_000),
        ("pcm4_8000_mono", 4, 1, 8_000),
    ];
    let c = 0.707_106_781_186_547_5;
    for (name, bits, channels, rate) in cases {
        let path = flac_fixture_path(&format!("{name}.flac"));
        let raw = flac_fixture_raw(name);
        let expected = flac_raw_left_i32(&raw, bits);
        let frames = expected.len() / channels;
        let info = super::super::formats::flac::probe_flac(&path).expect("probe flac");
        assert_eq!(info.sample_rate, rate, "{name}");
        assert_eq!(info.bits_per_sample as usize, bits, "{name}");
        assert_eq!(info.channels as usize, channels, "{name}");
        assert_eq!(info.duration, frames as f64 / rate as f64, "{name}");
        let mut src = FlacRawSource::open(&path).expect("open flac");
        assert_eq!(src.sample_rate(), rate, "{name}");
        if channels <= 2 {
            assert_eq!(src.exact_bits(), Some(bits as u8), "{name}");
            let expected_stereo: Vec<i32> = if channels == 1 {
                expected.iter().flat_map(|&v| [v, v]).collect()
            } else {
                expected.clone()
            };
            let mut exact = Vec::new();
            assert!(src.read_exact_i32(&mut exact, frames + 8), "{name}");
            assert_eq!(exact, expected_stereo, "{name}: exact samples");
            src.seek(0.0);
            let mut f64_out = Vec::new();
            src.read(&mut f64_out, frames);
            for (got, exp) in f64_out.iter().zip(expected_stereo.iter()) {
                assert_eq!(*got, *exp as f64 / 2_147_483_648.0, "{name}: f64");
            }
        } else {
            assert_eq!(src.exact_bits(), None, "{name}");
            assert!(!src.read_exact_i32(&mut Vec::new(), 1), "{name}");
            let mut out = Vec::new();
            src.read(&mut out, frames);
            assert_eq!(out.len(), frames * 2, "{name}");
            let norm = |v: i32| v as f64 / 2_147_483_648.0;
            for f in 0..frames {
                let base = f * channels;
                let l = norm(expected[base])
                    + c * norm(expected[base + 2])
                    + c * norm(expected[base + 4]);
                let r = norm(expected[base + 1])
                    + c * norm(expected[base + 2])
                    + c * norm(expected[base + 5]);
                assert!((out[f * 2] - l).abs() < 1e-12, "{name}: L frame {f}");
                assert!((out[f * 2 + 1] - r).abs() < 1e-12, "{name}: R frame {f}");
            }
        }
    }
}

#[test]
fn cue_split_flac_reassembles_exact_stereo_pcm() {
    use crate::audio::formats::segment::SegmentRawSource;
    let name = "pcm16_44100_stereo";
    let expected = flac_raw_left_i32(&flac_fixture_raw(name), 16);
    let path = flac_fixture_path(&format!("{name}.flac"));
    let mut actual = Vec::new();
    for (start, duration) in [(0., 1. / 75.), (1. / 75., 0.)] {
        let source = FlacRawSource::open(&path).unwrap();
        let mut part = SegmentRawSource::new(Box::new(source), start, duration).unwrap();
        part.seek(0.);
        assert!(part.read_exact_i32(&mut actual, 2000));
    }
    assert_eq!(actual, expected);
}

#[test]
fn flac_seek_is_sample_exact_and_variable_blocks() {
    let name = "pcm16_44100_stereo";
    let path = flac_fixture_path(&format!("{name}.flac"));
    let expected = flac_raw_left_i32(&flac_fixture_raw(name), 16);
    let frames = expected.len() / 2;
    let rate = 44_100u32;
    let mut src = FlacRawSource::open(&path).expect("open flac");
    for target in [0usize, 1, 100, 191, 192, 193, 500, 960, 999] {
        src.seek((target as f64 + 0.25) / rate as f64);
        let mut out = Vec::new();
        assert!(src.read_exact_i32(&mut out, 10));
        let count = (frames - target).min(10);
        assert_eq!(out.len(), count * 2, "seek {target}");
        assert_eq!(
            out,
            expected[target * 2..target * 2 + count * 2],
            "seek {target}"
        );
    }

    // Synthetic variable-block-size stream: frames of 5 and 3 samples with
    // blocking strategy = variable and sample numbers 0 / 5.
    let var_path = flac_fixture_path("var_16_stereo.flac");
    let var_expected = flac_raw_left_i32(&flac_fixture_raw("var_16_stereo"), 16);
    let mut var = FlacRawSource::open(&var_path).expect("open variable flac");
    assert_eq!(var.sample_rate(), 44_100);
    let mut all = Vec::new();
    assert!(var.read_exact_i32(&mut all, 16));
    assert_eq!(all, var_expected);
    assert_eq!(var.md5_status(), Md5Status::Verified);
    var.seek((6.0 + 0.25) / 44_100.0);
    let mut tail = Vec::new();
    assert!(var.read_exact_i32(&mut tail, 4));
    assert_eq!(tail, var_expected[6 * 2..8 * 2]);
}

#[test]
fn flac_corrupt_frame_is_error_not_panic() {
    let path = flac_fixture_path("pcm16_44100_stereo.flac");
    let mut bytes = std::fs::read(&path).expect("read fixture");
    let info = super::super::formats::flac::probe_flac(&path).expect("probe");
    let idx = info.audio_offset as usize + 12;
    bytes[idx] ^= 0x55;
    let broken = write_temp_file("flac_corrupt_frame", "flac", &bytes);
    let mut src = FlacRawSource::open(&broken).expect("metadata still valid");
    let mut total = 0usize;
    loop {
        let mut out = Vec::new();
        src.read(&mut out, 1024);
        if out.is_empty() {
            break;
        }
        assert!(out.iter().all(|v| v.is_finite()));
        total += out.len() / 2;
        assert!(
            total < 100_000,
            "decoder must not loop forever on corrupt data"
        );
    }
    assert!(
        src.decode_error().is_some(),
        "corrupt frame must surface a CRC/decode error"
    );
    let _ = std::fs::remove_file(&broken);

    // Test both a partial frame and a clean boundary with missing audio.
    for end in [bytes.len() / 2, info.audio_offset as usize] {
        let truncated = write_temp_file("flac_truncated", "flac", &bytes[..end]);
        let mut src = FlacRawSource::open(&truncated).expect("metadata still present");
        let mut out = Vec::new();
        src.read(&mut out, 10_000);
        assert!(out.iter().all(|v| v.is_finite()));
        assert!(src.decode_error().is_some());
        let _ = std::fs::remove_file(&truncated);
    }
}

#[test]
fn flac_md5_verifies_clean_file() {
    let path = flac_fixture_path("pcm16_44100_stereo.flac");
    let mut src = FlacRawSource::open(&path).expect("open flac");
    assert_eq!(src.md5_status(), Md5Status::NotVerified);
    loop {
        let mut out = Vec::new();
        src.read(&mut out, 200);
        if out.is_empty() {
            break;
        }
    }
    assert_eq!(src.md5_status(), Md5Status::Verified);
    assert!(src.decode_error().is_none());
}

#[test]
fn flac_md5_detects_corrupted_audio() {
    let path = flac_fixture_path("pcm16_44100_stereo.flac");
    let original = std::fs::read(&path).expect("read fixture");
    // Metadata block header is 4 bytes after "fLaC"; MD5 is at STREAMINFO
    // payload offset 18 => absolute offset 26.
    let mut tampered = original.clone();
    tampered[26] ^= 0x01;
    let bad_md5 = write_temp_file("flac_bad_md5", "flac", &tampered);
    let mut src = FlacRawSource::open(&bad_md5).expect("open tampered md5");
    loop {
        let mut out = Vec::new();
        src.read(&mut out, 256);
        if out.is_empty() {
            break;
        }
    }
    assert_eq!(src.md5_status(), Md5Status::Mismatch);
    let _ = std::fs::remove_file(&bad_md5);

    let info = super::super::formats::flac::probe_flac(&path).expect("probe");
    let mut corrupt_frame = original.clone();
    corrupt_frame[info.audio_offset as usize + 12] ^= 0x55;
    let bad_frame = write_temp_file("flac_corrupt_md5", "flac", &corrupt_frame);
    let mut src = FlacRawSource::open(&bad_frame).expect("open corrupt frame");
    loop {
        let mut out = Vec::new();
        src.read(&mut out, 256);
        if out.is_empty() {
            break;
        }
    }
    assert!(
        src.decode_error().is_some() || src.md5_status() == Md5Status::Mismatch,
        "corrupted audio must be detected by CRC or MD5"
    );
    let _ = std::fs::remove_file(&bad_frame);
}

#[test]
fn flac_md5_unknown_if_stream_ended_early() {
    let path = flac_fixture_path("pcm16_44100_stereo.flac");
    let mut src = FlacRawSource::open(&path).expect("open flac");
    let mut out = Vec::new();
    src.read(&mut out, 100);
    assert_eq!(out.len(), 200);
    assert_eq!(src.md5_status(), Md5Status::NotVerified);
}

#[test]
fn flac_mqa_marker_scanner_and_32bit_track() {
    let mqa_path = flac_fixture_path("mqa_16_44100.flac");
    let info = super::super::formats::flac::probe_flac(&mqa_path).expect("probe mqa");
    assert!(info.is_mqa);
    assert_eq!(info.bits_per_sample, 16);
    let report = crate::model::scan_path(&mqa_path);
    assert_eq!(report.tracks.len(), 1);
    let track = &report.tracks[0];
    assert!(track.format.contains("FLAC"));
    assert!(track.format.contains("MQA"));
    assert!(track.format.contains("без unfold"));
    assert!(track.is_lossless());
    assert_eq!(track.bit_depth, 16);
    assert_eq!(track.sample_rate, 44_100);
    // MQA files play as ordinary FLAC (no MQA processing).
    let mut mqa = FlacRawSource::open(&mqa_path).expect("open mqa flac");
    let mut out = Vec::new();
    mqa.read_exact_i32(&mut out, 16);
    assert!(!out.is_empty());

    let p32_path = flac_fixture_path("pcm32_192000_stereo_indep.flac");
    let report = crate::model::scan_path(&p32_path);
    assert_eq!(report.tracks.len(), 1);
    let track = &report.tracks[0];
    assert_eq!(track.format, "FLAC");
    assert_eq!(track.bit_depth, 32);
    assert_eq!(track.sample_rate, 192_000);
    assert_eq!(track.channels, 2);
    assert!(track.is_lossless());
}

#[test]
fn flac_32bit_exact_bypass_through_source_player() {
    let name = "pcm32_192000_stereo_indep";
    let path = flac_fixture_path(&format!("{name}.flac"));
    let expected = flac_raw_left_i32(&flac_fixture_raw(name), 32);
    let src = FlacRawSource::open(&path).expect("open 32-bit flac");
    let mut player = SourcePlayer::new(Box::new(src), 192_000, EqSettings::default(), 0.0);
    assert_eq!(player.exact_bypass_possible(), Some(32));
    let mut out = [0i32; 32];
    let (w, _) = player
        .fill_exact_i32_into(&mut out, 16)
        .expect("flac exact bypass");
    assert_eq!(w, 16);
    assert_eq!(&out[..32], &expected[..32]);

    let mut eq_settings = AudioSettings::default();
    eq_settings.eq.enabled = true;
    eq_settings.eq.gains_db[8] = 3.0;
    let src = FlacRawSource::open(&path).expect("reopen flac");
    let player = SourcePlayer::with_audio(Box::new(src), 192_000, &eq_settings, 0.0);
    assert_eq!(player.exact_bypass_possible(), None);
}

#[test]
fn flac_7_1_downmix_uses_bs775_and_ignores_lfe() {
    let name = "pcm24_48000_7_1";
    let path = flac_fixture_path(&format!("{name}.flac"));
    let expected = flac_raw_left_i32(&flac_fixture_raw(name), 24);
    let frames = expected.len() / 8;
    let mut src = FlacRawSource::open(&path).expect("open 7.1 flac");
    assert_eq!(src.exact_bits(), None);
    let mut out = Vec::new();
    src.read(&mut out, frames);
    assert_eq!(out.len(), frames * 2);
    let c = 0.707_106_781_186_547_5f64;
    let norm = |v: i32| v as f64 / 2_147_483_648.0;
    for f in 0..frames {
        let b = f * 8;
        let l = norm(expected[b])
            + c * norm(expected[b + 2])
            + c * norm(expected[b + 4])
            + c * norm(expected[b + 6]);
        let r = norm(expected[b + 1])
            + c * norm(expected[b + 2])
            + c * norm(expected[b + 5])
            + c * norm(expected[b + 7]);
        assert!((out[f * 2] - l).abs() < 1e-12, "L frame {f}");
        assert!((out[f * 2 + 1] - r).abs() < 1e-12, "R frame {f}");
    }
}
