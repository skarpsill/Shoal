use super::*;

use super::test_dsd::{temp_audio_path, write_test_dsf};
fn raw_sample_i32(chunk: &[u8], bits: usize) -> i32 {
    match bits {
        8 => chunk[0] as i32 - 128,
        16 => i16::from_le_bytes([chunk[0], chunk[1]]) as i32,
        24 => {
            let sign = if chunk[2] & 0x80 != 0 { 0xffu8 } else { 0x00u8 };
            i32::from_le_bytes([chunk[0], chunk[1], chunk[2], sign])
        }
        32 => i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
        _ => unreachable!(),
    }
}

fn wavpack_assert_pcm_fixture(
    name: &str,
    wv: &[u8],
    raw: &[u8],
    raw_bits: usize,
    channels: usize,
    expect_rate: u32,
    expect_bits: u8,
    expect_channels: u8,
    is_float: bool,
) {
    let path = temp_audio_path(&format!("wv_{name}"), "wv");
    std::fs::write(&path, wv).expect("write wv fixture");

    let wv_flags = u32::from_le_bytes(wv[24..28].try_into().unwrap());
    let source_hybrid = (wv_flags & 0x8) != 0;
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1, "scanner must detect .wv ({name})");
    let track = &report.tracks[0];
    assert_eq!(track.format, "WAVPACK", "{name}: format");
    assert_eq!(track.sample_rate, expect_rate, "{name}: rate");
    assert_eq!(track.bit_depth, expect_bits, "{name}: bit depth");
    assert_eq!(track.channels, expect_channels, "{name}: channels");
    assert_eq!(track.is_lossless(), !source_hybrid, "{name}: lossless flag");

    let mut src = WavPackRawSource::open(&path).expect("open wavpack");
    assert_eq!(src.sample_rate(), expect_rate, "{name}: source rate");
    let bps = raw_bits / 8;
    let frames = raw.len() / (bps * channels);
    assert!(
        (src.duration() - frames as f64 / expect_rate as f64).abs() < 1e-6,
        "{name}: duration {} vs {}",
        src.duration(),
        frames as f64 / expect_rate as f64
    );
    let mut out = Vec::new();
    src.read(&mut out, frames + 8);
    assert_eq!(out.len(), frames * 2, "{name}: decoded frame count");
    let scale = if raw_bits == 32 {
        1.0f64 / 2147483648.0
    } else {
        1.0f64 / (1u64 << (raw_bits - 1)) as f64
    };
    let sample_at = |frame: usize, ch: usize| -> f64 {
        let idx = (frame * channels + ch) * bps;
        let chunk = &raw[idx..idx + bps];
        if is_float {
            f32::from_bits(u32::from_le_bytes(chunk.try_into().unwrap())) as f64
        } else {
            raw_sample_i32(chunk, raw_bits) as f64 * scale
        }
    };
    for frame in 0..frames {
        let expected = if channels == 1 {
            let v = sample_at(frame, 0);
            [v, v]
        } else if channels == 2 {
            [sample_at(frame, 0), sample_at(frame, 1)]
        } else if channels == 6 {
            let c = 0.707_106_781_186_547_5;
            let l = sample_at(frame, 0) + c * sample_at(frame, 2) + c * sample_at(frame, 4);
            let r = sample_at(frame, 1) + c * sample_at(frame, 2) + c * sample_at(frame, 5);
            [l.clamp(-1.0, 1.0), r.clamp(-1.0, 1.0)]
        } else {
            let mut values = [0.0f64; 8];
            for c in 0..channels.min(8) {
                values[c] = sample_at(frame, c);
            }
            downmix_frame(
                &values[..channels.min(8)],
                ChannelLayout::from_channel_count(channels),
            )
        };
        for ch in 0..2 {
            let got = out[frame * 2 + ch];
            if is_float {
                assert_eq!(
                    got.to_bits(),
                    expected[ch].to_bits(),
                    "{name}: float bits frame {frame} ch {ch}"
                );
            } else {
                assert_eq!(got, expected[ch], "{name}: sample frame {frame} ch {ch}");
            }
        }
    }
    if !is_float && channels <= 2 && !source_hybrid {
        assert_eq!(src.exact_bits(), Some(expect_bits), "{name}: exact bits");
        src.seek(0.0);
        let mut exact_out = Vec::new();
        assert!(
            src.read_exact_i32(&mut exact_out, frames + 8),
            "{name}: exact path must be available"
        );
        assert_eq!(exact_out.len(), frames * 2, "{name}: exact frame count");
        let shift = 32 - raw_bits as u32;
        for frame in 0..frames {
            for ch in 0..2 {
                let source_ch = if channels == 1 { 0 } else { ch };
                let idx = (frame * channels + source_ch) * bps;
                let v = raw_sample_i32(&raw[idx..idx + bps], raw_bits) as u32;
                let expected = v.wrapping_shl(shift) as i32;
                assert_eq!(
                    exact_out[frame * 2 + ch],
                    expected,
                    "{name}: exact frame {frame} ch {ch}"
                );
            }
        }
    } else if !is_float {
        assert_eq!(
            src.exact_bits(),
            None,
            "{name}: downmix/lossy hybrid has no exact path"
        );
        let mut dummy = Vec::new();
        assert!(!src.read_exact_i32(&mut dummy, 1));
    } else {
        assert_eq!(src.exact_bits(), None, "{name}: float has no exact path");
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wavpack_decodes_pcm_and_float_fixtures() {
    let fixtures: &[(&str, &[u8], &[u8], usize, usize, u32, u8, u8, bool)] = &[
        (
            "tone16",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_tone16.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_tone16.raw"),
            16,
            2,
            48_000,
            16,
            2,
            false,
        ),
        (
            "tone24",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_tone24.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_tone24.raw"),
            24,
            2,
            96_000,
            24,
            2,
            false,
        ),
        (
            "stereo16_multiblock",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_multiblock.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_multiblock.raw"),
            16,
            2,
            44_100,
            16,
            2,
            false,
        ),
        (
            "stereo16_lr",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_lr.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_lr.raw"),
            16,
            2,
            44_100,
            16,
            2,
            false,
        ),
        (
            "mono24",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_mono24.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_mono24.raw"),
            24,
            1,
            96_000,
            24,
            1,
            false,
        ),
        (
            "stereo32",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo32.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo32.raw"),
            32,
            2,
            48_000,
            32,
            2,
            false,
        ),
        (
            "multi6",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_multi6.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_multi6.raw"),
            16,
            6,
            48_000,
            16,
            6,
            false,
        ),
        (
            "custom_rate",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_custom_rate.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_custom_rate.raw"),
            16,
            1,
            12_345,
            16,
            1,
            false,
        ),
        (
            "mono20",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_mono20.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_mono20.raw"),
            24,
            1,
            48_000,
            20,
            1,
            false,
        ),
        (
            "stereo16_hybrid",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_hybrid.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_hybrid.raw"),
            16,
            2,
            44_100,
            16,
            2,
            false,
        ),
        (
            "mono16_hybrid",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_mono16_hybrid.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_mono16_hybrid.raw"),
            16,
            1,
            44_100,
            16,
            1,
            false,
        ),
        (
            "float",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_float.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_float.raw"),
            32,
            2,
            48_000,
            32,
            2,
            true,
        ),
    ];
    for f in fixtures {
        wavpack_assert_pcm_fixture(f.0, f.1, f.2, f.3, f.4, f.5, f.6, f.7, f.8);
    }
}

#[test]
fn wavpack_pcm_seek_is_sample_exact_across_blocks() {
    let raw = include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_multiblock.raw");
    let path = temp_audio_path("wv_seek", "wv");
    std::fs::write(
        &path,
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_multiblock.wv"),
    )
    .expect("write wv");
    let mut src = WavPackRawSource::open(&path).expect("open wavpack");
    let rate = 44_100u32;
    let frames = raw.len() / 4;
    let expected_at = |frame: usize, ch: usize| -> f64 {
        let idx = (frame * 2 + ch) * 2;
        raw_sample_i32(&raw[idx..idx + 2], 16) as f64 / 32768.0
    };
    for target in [0usize, 1, 127, 511, 512, 513, 1023, 1024, 2047, 2998, 2999] {
        let secs = (target as f64 + 0.25) / rate as f64;
        src.seek(secs);
        let mut out = Vec::new();
        src.read(&mut out, 64);
        let expected_frames = (frames - target).min(64);
        assert_eq!(out.len(), expected_frames * 2, "seek frame {target}");
        for k in 0..expected_frames {
            assert_eq!(
                out[k * 2],
                expected_at(target + k, 0),
                "L at {}",
                target + k
            );
            assert_eq!(
                out[k * 2 + 1],
                expected_at(target + k, 1),
                "R at {}",
                target + k
            );
        }
    }
    src.seek(1000.0);
    let mut out = Vec::new();
    src.read(&mut out, 16);
    assert!(out.is_empty(), "seek past EOF must yield no frames");
    let _ = std::fs::remove_file(&path);
}

fn write_dsf_from_wavpack_raw(raw: &[u8], bytes_per_channel: usize) -> Vec<u8> {
    // `raw` is wvunpack raw: interleaved temporal MSB-first bytes [L,R,L,R...].
    let channels = 2usize;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"DSD ");
    bytes.extend_from_slice(&28u64.to_le_bytes());
    let total_size = (28 + 52 + 12 + channels * bytes_per_channel) as u64;
    bytes.extend_from_slice(&total_size.to_le_bytes());
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&52u64.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&(channels as u32).to_le_bytes());
    bytes.extend_from_slice(&2_822_400u32.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&((bytes_per_channel as u64) * 8).to_le_bytes());
    bytes.extend_from_slice(&(bytes_per_channel as u32).to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&((12 + channels * bytes_per_channel) as u64).to_le_bytes());
    for ch in 0..channels {
        for i in 0..bytes_per_channel {
            // DSF stores LSB-first; reverse bits to temporal MSB-first bytes.
            bytes.push(raw[i * channels + ch].reverse_bits());
        }
    }
    bytes
}

#[test]
fn wavpack_dsd_modes_scanning_and_pcm_pipeline() {
    let cases: &[(&str, &[u8], &[u8], usize, usize)] = &[
        (
            "dsd_fast",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd_fast.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd_fast.raw"),
            2,
            4096,
        ),
        (
            "dsd_raw",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd_raw.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd_raw.raw"),
            2,
            4096,
        ),
        (
            "dsd_mono",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd_mono.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd_mono.raw"),
            1,
            4096,
        ),
        (
            "dsd_high",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd_high.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd_high.raw"),
            2,
            512,
        ),
    ];
    for (name, wv, raw, channels, bytes_per_channel) in cases {
        let path = temp_audio_path(&format!("wv_{name}"), "wv");
        std::fs::write(&path, wv).expect("write dsd wv");
        let mut reader = WavPackDsdReader::open(&path).expect("open wavpack dsd");
        assert_eq!(reader.channels, *channels, "{name}: channels");
        assert_eq!(reader.native_rate, 2_822_400, "{name}: native rate");
        assert_eq!(reader.byte_rate, 352_800, "{name}: byte rate");
        assert!(
            (reader.duration - *bytes_per_channel as f64 / 352_800.0).abs() < 1e-9,
            "{name}: duration"
        );
        let mut got = Vec::new();
        let mut pair = [0u8; 2];
        while reader.read_byte(&mut pair) {
            got.push(pair[0]);
            got.push(pair[1]);
        }
        if *channels == 2 {
            assert_eq!(got, *raw, "{name}: raw DSD bytes");
        } else {
            assert_eq!(got.len(), raw.len() * 2, "{name}: mono duplicated");
            for i in 0..raw.len() {
                assert_eq!(got[i * 2], raw[i], "{name}: mono L {i}");
                assert_eq!(got[i * 2 + 1], raw[i], "{name}: mono R {i}");
            }
        }

        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1);
        let track = &report.tracks[0];
        assert_eq!(track.format, "DSD64", "{name}: dsd format");
        assert_eq!(track.sample_rate, 2_822_400, "{name}: dsd rate");
        assert_eq!(track.bit_depth, 1, "{name}: dsd bits");
        assert_eq!(track.channels as usize, *channels);
        assert!(track.is_dsd(), "{name}: is_dsd");
        assert!(track.is_lossless(), "{name}: lossless");
        let _ = std::fs::remove_file(&path);
    }

    // DSD fast stereo fixture -> both FIR modes and DoP must match the
    // equivalent DSF produced from the same raw DSD bytes.
    let wv = include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd_fast.wv");
    let raw = include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd_fast.raw");
    let wv_path = temp_audio_path("wv_dsd_pipe", "wv");
    let dsf_path = temp_audio_path("wv_dsd_pipe", "dsf");
    std::fs::write(&wv_path, wv).expect("write wv");
    std::fs::write(&dsf_path, write_dsf_from_wavpack_raw(raw, 4096)).expect("write dsf");

    for ratio in [DsdPcmRatio::X16, DsdPcmRatio::X8] {
        let mut a = WavPackRawSource::open_with_ratio(&wv_path, ratio).expect("wv dsd pcm");
        let mut b = DsdRawSource::open(&dsf_path, ratio).expect("dsf pcm");
        assert_eq!(a.sample_rate(), b.sample_rate(), "${ratio:?}");
        assert!((a.duration() - b.duration()).abs() < 1e-9);
        let mut oa = Vec::new();
        let mut ob = Vec::new();
        a.read(&mut oa, 1200);
        b.read(&mut ob, 1200);
        assert_eq!(oa.len(), ob.len());
        assert_eq!(
            oa, ob,
            "WavPack DSD PCM must match DSF pipeline ({ratio:?})"
        );
        if ratio == DsdPcmRatio::X16 {
            a.seek(0.005);
            b.seek(0.005);
            oa.clear();
            ob.clear();
            a.read(&mut oa, 200);
            b.read(&mut ob, 200);
            assert_eq!(oa, ob, "WavPack DSD X16 seek vs DSF");
        }
    }

    let mut dop_a = DsdDopSource::open(&wv_path).expect("wv dop");
    let mut dop_b = DsdDopSource::open(&dsf_path).expect("dsf dop");
    assert_eq!(dop_a.sample_rate, 176_400);
    assert_eq!(dop_a.dsd_rate, 2_822_400);
    assert_eq!(dop_a.sample_rate, dop_b.sample_rate);
    for i in 0..256 {
        let mut fa = [[0u8; 2]; 2];
        let mut fb = [[0u8; 2]; 2];
        assert!(dop_a.read_frame(&mut fa));
        assert!(dop_b.read_frame(&mut fb));
        assert_eq!(fa, fb, "DoP frame {i}");
    }
    dop_a.seek(0.005);
    dop_b.seek(0.005);
    for i in 0..64 {
        let mut fa = [[0u8; 2]; 2];
        let mut fb = [[0u8; 2]; 2];
        assert!(dop_a.read_frame(&mut fa));
        assert!(dop_b.read_frame(&mut fb));
        assert_eq!(fa, fb, "DoP seek frame {i}");
    }
    let _ = std::fs::remove_file(&wv_path);
    let _ = std::fs::remove_file(&dsf_path);
}

#[test]
fn wavpack_dsd_multiblock_seek_and_eof() {
    let wv = include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd_multiblock.wv");
    let path = temp_audio_path("wv_dsd_multi", "wv");
    std::fs::write(&path, wv).expect("write wv");
    let mut reader = WavPackDsdReader::open(&path).expect("open wv dsd multiblock");
    let mut baseline = Vec::new();
    let mut pair = [0u8; 2];
    while reader.read_byte(&mut pair) {
        baseline.push(pair);
    }
    assert_eq!(baseline.len(), 102_400, "multiblock DSD byte count");
    for target in [
        0usize, 1, 4095, 4096, 44099, 44100, 44101, 73249, 73250, 73251, 102_399,
    ] {
        reader.seek_bytes(target as u64);
        let count = 24.min(baseline.len() - target);
        for k in 0..count {
            assert!(reader.read_byte(&mut pair), "seek {target} byte {k}");
            assert_eq!(pair, baseline[target + k], "seek {target} byte {k}");
        }
    }
    reader.seek_bytes(baseline.len() as u64);
    assert!(!reader.read_byte(&mut pair), "EOF after seek to end");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wavpack_dsd_rates_64_to_512_scanning_and_reader() {
    let cases: &[(&str, &[u8], &str, u32)] = &[
        (
            "64",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd_raw.wv"),
            "DSD64",
            2_822_400,
        ),
        (
            "128",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd128.wv"),
            "DSD128",
            5_644_800,
        ),
        (
            "256",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd256.wv"),
            "DSD256",
            11_289_600,
        ),
        (
            "512",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd512.wv"),
            "DSD512",
            22_579_200,
        ),
    ];
    for (name, wv, format, rate) in cases {
        let path = temp_audio_path(&format!("wv_dsd_rate_{name}"), "wv");
        std::fs::write(&path, wv).expect("write dsd wv");
        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1, "dsd {name}");
        let track = &report.tracks[0];
        assert_eq!(track.format, *format, "dsd {name}: format");
        assert_eq!(track.sample_rate, *rate, "dsd {name}: rate");
        assert_eq!(track.bit_depth, 1, "dsd {name}: bits");
        assert_eq!(track.channels, 2, "dsd {name}: channels");
        assert!(track.is_dsd(), "dsd {name}: is_dsd");
        assert!(track.is_lossless(), "dsd {name}: lossless");

        let mut reader = WavPackDsdReader::open(&path).expect("open wv dsd");
        assert_eq!(reader.channels, 2, "dsd {name}: reader channels");
        assert_eq!(reader.native_rate, *rate, "dsd {name}: native rate");
        let byte_rate = rate / 8;
        assert_eq!(reader.byte_rate, byte_rate, "dsd {name}: byte rate");
        assert!(
            (reader.duration - 4096.0 / byte_rate as f64).abs() < 1e-9,
            "dsd {name}: duration {}",
            reader.duration
        );
        let mut pairs = 0usize;
        let mut pair = [0u8; 2];
        while reader.read_byte(&mut pair) {
            if *name != "64" {
                assert_eq!(pair, [0xFF, 0x00], "dsd {name}: raw DSD pair {pairs}");
            }
            pairs += 1;
        }
        assert_eq!(pairs, 4096, "dsd {name}: decoded DSD byte count");
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn wavpack_truncated_and_mutated_files_do_not_panic() {
    let fixtures: &[(&str, &[u8])] = &[
        (
            "pcm16",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_multiblock.wv"),
        ),
        (
            "pcm32",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo32.wv"),
        ),
        (
            "dsd_fast",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd_fast.wv"),
        ),
        (
            "dsd_raw",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd_raw.wv"),
        ),
    ];
    for (name, data) in fixtures {
        for cut in [
            0usize,
            1,
            4,
            31,
            32,
            33,
            data.len() / 4,
            data.len() / 2,
            data.len() - 1,
        ] {
            let cut = cut.min(data.len());
            let path = temp_audio_path(&format!("wv_fuzz_{name}"), "wv");
            std::fs::write(&path, &data[..cut]).expect("write truncated wv");
            if let Ok(mut src) = WavPackRawSource::open(&path) {
                let mut out = Vec::new();
                src.read(&mut out, 64);
                src.seek(0.05);
                out.clear();
                src.read(&mut out, 64);
            }
            let _ = std::fs::remove_file(&path);
        }
        let mut rng = 0x1234_5678u32;
        for round in 0..24 {
            let mut mutated = data.to_vec();
            for _ in 0..4 {
                rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let idx = (rng as usize) % mutated.len();
                mutated[idx] ^= 1u8 << ((rng >> 8) & 7);
            }
            let path = temp_audio_path(&format!("wv_fuzz_{name}_{round}"), "wv");
            std::fs::write(&path, &mutated).expect("write mutated wv");
            if let Ok(mut src) = WavPackRawSource::open(&path) {
                let mut out = Vec::new();
                src.read(&mut out, 256);
            }
            let _ = std::fs::remove_file(&path);
        }
    }
}

// --- WavPack hybrid (.wvc), exact integer depth and MD5 -------------------

fn raw_i32_at(raw: &[u8], raw_bits: usize, frame: usize, ch: usize, channels: usize) -> i32 {
    let bps = raw_bits / 8;
    let idx = (frame * channels + ch) * bps;
    let chunk = &raw[idx..idx + bps];
    match raw_bits {
        8 => chunk[0] as i32 - 128,
        16 => i16::from_le_bytes([chunk[0], chunk[1]]) as i32,
        24 => {
            let sign = if chunk[2] & 0x80 != 0 { 0xffu8 } else { 0x00u8 };
            i32::from_le_bytes([chunk[0], chunk[1], chunk[2], sign])
        }
        32 => i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
        _ => unreachable!(),
    }
}

fn wavpack_exact_at(
    raw: &[u8],
    raw_bits: usize,
    channels: usize,
    frame: usize,
    out_ch: usize,
) -> i32 {
    let src_ch = if channels == 1 { 0 } else { out_ch };
    let v = raw_i32_at(raw, raw_bits, frame, src_ch, channels);
    (v as u32).wrapping_shl(32 - raw_bits as u32) as i32
}

fn wavpack_write_temp_pair(
    tag: &str,
    wv: &[u8],
    wvc: &[u8],
) -> (std::path::PathBuf, std::path::PathBuf) {
    let wv_path = temp_audio_path(&format!("wv_pair_{tag}"), "wv");
    let wvc_path = wv_path.with_extension("wvc");
    std::fs::write(&wv_path, wv).expect("write wv fixture");
    std::fs::write(&wvc_path, wvc).expect("write wvc fixture");
    (wv_path, wvc_path)
}

fn tamper_wavpack_md5(data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    let mut off = 0usize;
    while off + 32 <= out.len() && &out[off..off + 4] == b"wvpk" {
        let ck = u32::from_le_bytes(out[off + 4..off + 8].try_into().unwrap()) as usize;
        let end = (off + ck + 8).min(out.len());
        let mut pos = off + 32;
        while pos + 2 <= end {
            let raw_id = out[pos];
            let mut len = (out[pos + 1] as usize) << 1;
            pos += 2;
            if raw_id & 0x80 != 0 {
                len += (out[pos] as usize) << 9;
                len += (out[pos + 1] as usize) << 17;
                pos += 2;
            }
            let mut id = raw_id & !0x80;
            if raw_id & 0x40 != 0 {
                len -= 1;
                id &= !0x40;
            }
            if id == 0x26 && len == 16 && pos + len <= out.len() {
                out[pos] ^= 0x5a;
                return out;
            }
            pos += len + (len & 1);
        }
        off = end;
    }
    panic!("WavPack MD5 metadata block not found");
}

fn wavpack_assert_hybrid_pair(
    tag: &str,
    wv: &[u8],
    wvc: &[u8],
    raw: &[u8],
    raw_bits: usize,
    channels: usize,
    rate: u32,
    expect_bits: u8,
) {
    let (wv_path, wvc_path) = wavpack_write_temp_pair(tag, wv, wvc);
    let probe = probe_wavpack(&wv_path).expect("probe hybrid pair");
    assert!(probe.hybrid, "{tag}: selected hybrid .wv path");
    assert!(probe.lossless, "{tag}: sidecar must be detected");
    let report = crate::model::scan_path(&wv_path);
    assert_eq!(report.tracks.len(), 1, "{tag}: scanner must see .wv only");
    let sidecar_report = crate::model::scan_path(&wvc_path);
    assert_eq!(sidecar_report.tracks.len(), 0, "{tag}: .wvc is not a track");
    let track = &report.tracks[0];
    assert_eq!(track.format, "WAVPACK", "{tag}");
    assert_eq!(track.sample_rate, rate, "{tag}: rate");
    assert_eq!(track.bit_depth, expect_bits, "{tag}: bit depth");
    assert_eq!(track.channels as usize, channels, "{tag}: channels");
    assert!(track.is_lossless(), "{tag}: hybrid + wvc must be lossless");

    let mut src = WavPackRawSource::open(&wv_path).expect("open hybrid lossless pair");
    assert_eq!(src.exact_bits(), Some(expect_bits), "{tag}: exact bits");
    let frames = raw.len() / ((raw_bits / 8) * channels);
    let mut exact = Vec::new();
    assert!(
        src.read_exact_i32(&mut exact, frames + 16),
        "{tag}: exact path must work"
    );
    assert_eq!(exact.len(), frames * 2, "{tag}: frame count");
    for frame in 0..frames {
        for ch in 0..2 {
            let expected = wavpack_exact_at(raw, raw_bits, channels, frame, ch);
            assert_eq!(
                exact[frame * 2 + ch],
                expected,
                "{tag}: exact frame {frame} ch {ch}"
            );
        }
    }
    assert_eq!(
        src.md5_status(),
        Md5Status::Verified,
        "{tag}: embedded MD5 must verify"
    );

    // Hybrid exact seek must return the same lossless samples.
    if frames > 200 {
        src.seek(100.25 / rate as f64);
        let mut tail = Vec::new();
        assert!(src.read_exact_i32(&mut tail, 16));
        for frame in 0..16 {
            for ch in 0..2 {
                let expected = wavpack_exact_at(raw, raw_bits, channels, 100 + frame, ch);
                assert_eq!(tail[frame * 2 + ch], expected, "{tag}: seek frame {frame}");
            }
        }
    }
    let _ = std::fs::remove_file(&wv_path);
    let _ = std::fs::remove_file(&wvc_path);
}

#[test]
fn wavpack_hybrid_with_wvc_is_lossless_exact() {
    let stereo_raw = include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_hybrid.raw");
    wavpack_assert_hybrid_pair(
        "stereo16",
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_hybrid_wvc.wv"),
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_hybrid_wvc.wvc"),
        stereo_raw,
        16,
        2,
        44_100,
        16,
    );
    wavpack_assert_hybrid_pair(
        "stereo16_cross",
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_hybrid_wvc_cross.wv"),
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_hybrid_wvc_cross.wvc"),
        stereo_raw,
        16,
        2,
        44_100,
        16,
    );
    wavpack_assert_hybrid_pair(
        "mono16",
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_mono16_hybrid_wvc.wv"),
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_mono16_hybrid_wvc.wvc"),
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_mono16_hybrid.raw"),
        16,
        1,
        44_100,
        16,
    );
    wavpack_assert_hybrid_pair(
        "stereo24",
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo24_hybrid_wvc.wv"),
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo24_hybrid_wvc.wvc"),
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo24_hybrid_wvc.raw"),
        24,
        2,
        48_000,
        24,
    );
    wavpack_assert_hybrid_pair(
        "stereo32_wvx",
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo32_hybrid_wvc.wv"),
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo32_hybrid_wvc.wvc"),
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo32.raw"),
        32,
        2,
        48_000,
        32,
    );
}

#[test]
fn wavpack_hybrid_without_wvc_is_marked_lossy() {
    // Existing hybrid lossy fixture without a sidecar must be honest about it.
    let path = temp_audio_path("wv_hybrid_lossy", "wv");
    let wvc_path = path.with_extension("wvc");
    std::fs::write(
        &path,
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_hybrid.wv"),
    )
    .expect("write hybrid wv");
    let probe = probe_wavpack(&path).expect("probe hybrid lossy");
    assert!(probe.hybrid);
    assert!(!probe.lossless);
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1);
    let track = &report.tracks[0];
    assert_eq!(track.format, "WAVPACK");
    assert!(
        !track.is_lossless(),
        "hybrid without .wvc must not be marked lossless"
    );
    let mut src = WavPackRawSource::open(&path).expect("open hybrid lossy");
    assert_eq!(
        src.exact_bits(),
        None,
        "lossy hybrid must not advertise bit-exact bypass"
    );
    assert!(!src.read_exact_i32(&mut Vec::new(), 1));
    let mut out = Vec::new();
    src.read(&mut out, 256);
    assert_eq!(out.len(), 256 * 2, "lossy hybrid still decodes");
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&wvc_path);

    // Pure lossless WavPack stays lossless.
    let pure = temp_audio_path("wv_pure_lossless", "wv");
    std::fs::write(
        &pure,
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_tone16.wv"),
    )
    .expect("write pure wv");
    let probe = probe_wavpack(&pure).expect("probe pure lossless");
    assert!(!probe.hybrid);
    assert!(probe.lossless);
    let report = crate::model::scan_path(&pure);
    assert_eq!(report.tracks.len(), 1);
    assert!(
        report.tracks[0].is_lossless(),
        "pure lossless stays lossless"
    );
    let _ = std::fs::remove_file(&pure);
}

#[test]
fn wavpack_hybrid_corrupted_wvc_reports_error() {
    let wv_bytes = include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_hybrid_wvc.wv");
    let good_wvc =
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_hybrid_wvc.wvc");
    let mut mutated = good_wvc.to_vec();
    // Flip a byte inside the first correction block (block checksum must catch it).
    mutated[40] ^= 0x5a;
    let variants: [&[u8]; 2] = [b"truncated-correction", &mutated];
    for (idx, bad_wvc) in variants.into_iter().enumerate() {
        let (wv_path, wvc_path) =
            wavpack_write_temp_pair(&format!("corrupt_wvc_{idx}"), wv_bytes, bad_wvc);
        let probe = probe_wavpack(&wv_path).expect("probe corrupt wvc");
        assert!(probe.hybrid);
        assert!(!probe.lossless, "broken .wvc must be detected");
        let report = crate::model::scan_path(&wv_path);
        assert_eq!(report.tracks.len(), 1);
        assert!(
            !report.tracks[0].is_lossless(),
            "broken .wvc must mark the file lossy"
        );
        // Decoding must not panic and must fall back to lossy audio.
        let mut src = WavPackRawSource::open(&wv_path).expect("open hybrid with broken wvc");
        assert_eq!(src.exact_bits(), None);
        let mut out = Vec::new();
        src.read(&mut out, 256);
        assert_eq!(out.len(), 256 * 2, "fallback lossy decode produces frames");
        let _ = std::fs::remove_file(&wv_path);
        let _ = std::fs::remove_file(&wvc_path);
    }
}

#[test]
fn wavpack_hybrid_later_corrupt_wvc_falls_back_lossy() {
    let good = include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_hybrid_wvc.wvc");
    // Flip a byte in the second correction block (first block stays valid).
    let first_block_len = u32::from_le_bytes(good[4..8].try_into().unwrap()) as usize + 8;
    let mut bad = good.to_vec();
    let flip = (first_block_len + 100).min(bad.len() - 1);
    bad[flip] ^= 0x5a;
    let (wv_path, wvc_path) = wavpack_write_temp_pair(
        "corrupt_later_wvc",
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_hybrid_wvc.wv"),
        &bad,
    );
    let mut src = WavPackRawSource::open(&wv_path).expect("open with later corrupt wvc");
    let frames =
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_hybrid.raw").len() / 4;
    let mut out = Vec::new();
    src.read(&mut out, frames + 16);
    assert_eq!(
        out.len(),
        frames * 2,
        "later corrupt .wvc must fall back to lossy"
    );
    assert!(out.iter().all(|v| v.is_finite()));
    assert_eq!(
        src.md5_status(),
        Md5Status::NotVerified,
        "lossy fallback must not report MD5 mismatch"
    );
    let _ = std::fs::remove_file(&wv_path);
    let _ = std::fs::remove_file(&wvc_path);
}

#[test]
fn wavpack_hybrid_without_wvc_does_not_report_md5_mismatch() {
    let path = temp_audio_path("wv_hybrid_md5_no_wvc", "wv");
    let wvc_path = path.with_extension("wvc");
    std::fs::write(
        &path,
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_hybrid_wvc.wv"),
    )
    .expect("write hybrid wv with md5");
    let probe = probe_wavpack(&path).expect("probe hybrid md5 without wvc");
    assert!(probe.hybrid);
    assert!(!probe.lossless);
    let mut src = WavPackRawSource::open(&path).expect("open lossy hybrid with md5");
    let frames =
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo16_hybrid.raw").len() / 4;
    let mut out = Vec::new();
    src.read(&mut out, frames + 16);
    assert_eq!(out.len(), frames * 2);
    assert_eq!(
        src.md5_status(),
        Md5Status::NotVerified,
        "hybrid lossy without .wvc must not verify MD5 as mismatch"
    );
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&wvc_path);
}

#[test]
fn wavpack_md5_clean_mismatch_and_eight_bit_exact() {
    // 8-bit stereo WAV fixture (unsigned bytes in .raw, MD5 embedded).
    let path8 = temp_audio_path("wv_md5_8", "wv");
    std::fs::write(
        &path8,
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_md5_8.wv"),
    )
    .expect("write wv md5 8");
    let raw8 = include_bytes!("../../../tests/fixtures/wavpack/wavpack_md5_8.raw");
    let report = crate::model::scan_path(&path8);
    assert_eq!(report.tracks.len(), 1);
    assert_eq!(report.tracks[0].bit_depth, 8);
    assert_eq!(report.tracks[0].channels, 2);
    assert_eq!(report.tracks[0].sample_rate, 8_000);
    assert!(report.tracks[0].is_lossless());
    let mut src8 = WavPackRawSource::open(&path8).expect("open 8-bit md5");
    assert_eq!(src8.md5_status(), Md5Status::NotVerified);
    let frames8 = raw8.len() / 2;
    let mut exact8 = Vec::new();
    assert!(src8.read_exact_i32(&mut exact8, frames8 + 8));
    assert_eq!(exact8.len(), frames8 * 2);
    for frame in 0..frames8 {
        for ch in 0..2 {
            let expected = wavpack_exact_at(raw8, 8, 2, frame, ch);
            assert_eq!(
                exact8[frame * 2 + ch],
                expected,
                "8-bit frame {frame} ch {ch}"
            );
        }
    }
    assert_eq!(src8.md5_status(), Md5Status::Verified, "8-bit MD5 verified");
    let _ = std::fs::remove_file(&path8);

    // 16-bit lossless WavPack MD5 verified via exact path.
    let path16 = temp_audio_path("wv_md5_16", "wv");
    std::fs::write(
        &path16,
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_md5_16.wv"),
    )
    .expect("write wv md5 16");
    let raw16 = include_bytes!("../../../tests/fixtures/wavpack/wavpack_tone16.raw");
    let mut src16 = WavPackRawSource::open(&path16).expect("open 16-bit md5");
    assert_eq!(src16.md5_status(), Md5Status::NotVerified);
    let frames16 = raw16.len() / 4;
    let mut exact16 = Vec::new();
    assert!(src16.read_exact_i32(&mut exact16, frames16 + 8));
    assert_eq!(
        src16.md5_status(),
        Md5Status::Verified,
        "16-bit MD5 verified"
    );
    // Non-zero seek invalidates incremental MD5 verification.
    src16.seek(0.05);
    assert_eq!(src16.md5_status(), Md5Status::NotVerified);
    let _ = std::fs::remove_file(&path16);

    // Tampered embedded MD5 must be reported as Mismatch (f64 read path too).
    let tampered = tamper_wavpack_md5(include_bytes!(
        "../../../tests/fixtures/wavpack/wavpack_md5_16.wv"
    ));
    let bad_path = temp_audio_path("wv_md5_bad", "wv");
    std::fs::write(&bad_path, &tampered).expect("write tampered md5");
    let mut bad = WavPackRawSource::open(&bad_path).expect("open tampered md5");
    let mut out = Vec::new();
    bad.read(&mut out, frames16 + 8);
    assert_eq!(
        bad.md5_status(),
        Md5Status::Mismatch,
        "tampered MD5 mismatch"
    );
    let _ = std::fs::remove_file(&bad_path);
}

#[test]
fn wavpack_md5_big_endian_alt_checksum() {
    let raw_be = include_bytes!("../../../tests/fixtures/wavpack/wavpack_md5_be.raw");
    let path = temp_audio_path("wv_md5_be", "wv");
    std::fs::write(
        &path,
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_md5_be.wv"),
    )
    .expect("write wv md5 be");
    let mut src = WavPackRawSource::open(&path).expect("open BE md5 wv");
    assert_eq!(src.exact_bits(), Some(16));
    let frames = raw_be.len() / 4;
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, frames + 8));
    assert_eq!(exact.len(), frames * 2);
    for frame in 0..frames {
        let l = i16::from_be_bytes([raw_be[frame * 4], raw_be[frame * 4 + 1]]) as i32;
        let r = i16::from_be_bytes([raw_be[frame * 4 + 2], raw_be[frame * 4 + 3]]) as i32;
        assert_eq!(exact[frame * 2], l << 16, "BE frame {frame} L");
        assert_eq!(exact[frame * 2 + 1], r << 16, "BE frame {frame} R");
    }
    assert_eq!(
        src.md5_status(),
        Md5Status::Verified,
        "big-endian qmode MD5 must verify (ID_ALT_MD5_CHECKSUM)"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wavpack_32bit_is_sample_exact_i32() {
    let raw = include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo32.raw");
    let path = temp_audio_path("wv_32_exact", "wv");
    std::fs::write(
        &path,
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo32.wv"),
    )
    .expect("write wv 32");
    let mut src = WavPackRawSource::open(&path).expect("open 32-bit wv");
    assert_eq!(src.exact_bits(), Some(32));
    let frames = raw.len() / 8;
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, frames + 8));
    assert_eq!(exact.len(), frames * 2);
    for frame in 0..frames {
        let l = i32::from_le_bytes(raw[frame * 8..frame * 8 + 4].try_into().unwrap());
        let r = i32::from_le_bytes(raw[frame * 8 + 4..frame * 8 + 8].try_into().unwrap());
        assert_eq!(exact[frame * 2], l, "32-bit L frame {frame}");
        assert_eq!(exact[frame * 2 + 1], r, "32-bit R frame {frame}");
    }
    // Check low bit survives (not quantized through f32).
    assert!(exact.iter().any(|v| (v & 1) != 0));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wavpack_all_lossless_depths_exact_i32() {
    let cases: &[(&str, &[u8], &[u8], usize, u8, usize, u32)] = &[
        (
            "8",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_md5_8.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_md5_8.raw"),
            8,
            8,
            2,
            8_000,
        ),
        (
            "16",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_tone16.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_tone16.raw"),
            16,
            16,
            2,
            48_000,
        ),
        (
            "20",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_mono20.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_mono20.raw"),
            24,
            20,
            1,
            48_000,
        ),
        (
            "24",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_tone24.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_tone24.raw"),
            24,
            24,
            2,
            96_000,
        ),
        (
            "32",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo32.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo32.raw"),
            32,
            32,
            2,
            48_000,
        ),
    ];
    for (name, wv, raw, raw_bits, expect_bits, channels, rate) in cases {
        let path = temp_audio_path(&format!("wv_depth_{name}"), "wv");
        std::fs::write(&path, wv).expect("write wv depth");
        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1, "{name}");
        assert_eq!(report.tracks[0].bit_depth, *expect_bits, "{name}");
        assert_eq!(report.tracks[0].sample_rate, *rate, "{name}");
        let mut src = WavPackRawSource::open(&path).expect("open wv depth");
        assert_eq!(src.exact_bits(), Some(*expect_bits), "{name}");
        let frames = raw.len() / ((raw_bits / 8) * channels);
        let mut exact = Vec::new();
        assert!(src.read_exact_i32(&mut exact, frames + 8), "{name}");
        assert_eq!(exact.len(), frames * 2, "{name}");
        for frame in 0..frames {
            for ch in 0..2 {
                let expected = wavpack_exact_at(raw, *raw_bits, *channels, frame, ch);
                assert_eq!(
                    exact[frame * 2 + ch],
                    expected,
                    "{name}: frame {frame} ch {ch}"
                );
            }
        }
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn wavpack_float_exact_f32() {
    let raw = include_bytes!("../../../tests/fixtures/wavpack/wavpack_float.raw");
    let path = temp_audio_path("wv_float_exact", "wv");
    std::fs::write(
        &path,
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_float.wv"),
    )
    .expect("write wv float");
    let mut src = WavPackRawSource::open(&path).expect("open float wv");
    assert_eq!(src.exact_bits(), None);
    let frames = raw.len() / 8;
    let mut out = Vec::new();
    src.read(&mut out, frames + 8);
    assert_eq!(out.len(), frames * 2);
    for frame in 0..frames {
        for ch in 0..2 {
            let bits = u32::from_le_bytes(
                raw[frame * 8 + ch * 4..frame * 8 + ch * 4 + 4]
                    .try_into()
                    .unwrap(),
            );
            let expected = f32::from_bits(bits) as f64;
            assert_eq!(
                out[frame * 2 + ch].to_bits(),
                expected.to_bits(),
                "float frame {frame} ch {ch}"
            );
        }
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wavpack_seek_exact_i32() {
    let raw = include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo32.raw");
    let path = temp_audio_path("wv_seek_exact", "wv");
    std::fs::write(
        &path,
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_stereo32.wv"),
    )
    .expect("write wv seek");
    let mut src = WavPackRawSource::open(&path).expect("open wv seek");
    let rate = 48_000u32;
    let frames = raw.len() / 8;
    for target in [0usize, 1, 127, 511, 512, 1024, frames - 16] {
        src.seek((target as f64 + 0.25) / rate as f64);
        let mut exact = Vec::new();
        assert!(src.read_exact_i32(&mut exact, 16));
        assert_eq!(exact.len(), 16 * 2, "seek target {target}");
        for frame in 0..16 {
            for ch in 0..2 {
                let expected = wavpack_exact_at(raw, 32, 2, target + frame, ch);
                assert_eq!(
                    exact[frame * 2 + ch],
                    expected,
                    "seek {target} frame {frame} ch {ch}"
                );
            }
        }
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wavpack_multichannel_channel_masks_quad_and_five0() {
    let cases: &[(&str, &[u8], &[u8], u32)] = &[
        (
            "quad",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_quad.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_quad.raw"),
            0x33,
        ),
        (
            "five0",
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_five0.wv"),
            include_bytes!("../../../tests/fixtures/wavpack/wavpack_five0.raw"),
            0x37,
        ),
    ];
    let c = 0.707_106_781_186_547_5f64;
    for (name, wv, raw, mask) in cases {
        let path = temp_audio_path(&format!("wv_mask_{name}"), "wv");
        std::fs::write(&path, wv).expect("write mask wv");
        let channels = mask.count_ones() as usize;
        let frames = raw.len() / (channels * 2);
        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1, "{name}");
        assert_eq!(report.tracks[0].channels as usize, channels, "{name}");
        let mut src = WavPackRawSource::open(&path).expect("open mask wv");
        assert_eq!(src.exact_bits(), None, "{name}");
        let mut out = Vec::new();
        src.read(&mut out, frames);
        assert_eq!(out.len(), frames * 2, "{name}");
        let sample = |frame: usize, ch: usize| -> f64 {
            raw_i32_at(raw, 16, frame, ch, channels) as f64 / 32768.0
        };
        for frame in 0..frames {
            let (mut l, mut r) = (0.0f64, 0.0f64);
            let mut idx = 0usize;
            for bit in 0..18u32 {
                if mask & (1 << bit) == 0 {
                    continue;
                }
                let v = sample(frame, idx);
                idx += 1;
                match bit {
                    0 => l += v,
                    1 => r += v,
                    2 => {
                        l += c * v;
                        r += c * v;
                    }
                    4 | 9 => l += c * v,
                    5 | 10 => r += c * v,
                    _ => {}
                }
            }
            let l = l.clamp(-1.0, 1.0);
            let r = r.clamp(-1.0, 1.0);
            assert_eq!(out[frame * 2], l, "{name}: L frame {frame}");
            assert_eq!(out[frame * 2 + 1], r, "{name}: R frame {frame}");
        }
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn wavpack_multichannel_51_downmix() {
    let raw = include_bytes!("../../../tests/fixtures/wavpack/wavpack_multi6.raw");
    let path = temp_audio_path("wv_multi6_downmix", "wv");
    std::fs::write(
        &path,
        include_bytes!("../../../tests/fixtures/wavpack/wavpack_multi6.wv"),
    )
    .expect("write wv multi6");
    let mut src = WavPackRawSource::open(&path).expect("open multi6");
    assert_eq!(src.exact_bits(), None);
    let frames = raw.len() / 12;
    let mut out = Vec::new();
    src.read(&mut out, frames);
    assert_eq!(out.len(), frames * 2);
    let c = 0.707_106_781_186_547_5f64;
    let norm = |frame: usize, ch: usize| raw_i32_at(raw, 16, frame, ch, 6) as f64 / 32768.0;
    for frame in 0..frames {
        let l = (norm(frame, 0) + c * norm(frame, 2) + c * norm(frame, 4)).clamp(-1.0, 1.0);
        let r = (norm(frame, 1) + c * norm(frame, 2) + c * norm(frame, 5)).clamp(-1.0, 1.0);
        assert_eq!(out[frame * 2], l, "5.1 L frame {frame}");
        assert_eq!(out[frame * 2 + 1], r, "5.1 R frame {frame}");
    }
    // LFE-only content must not leak into the mix.
    let lfe_idx = |frame: usize| raw_i32_at(raw, 16, frame, 3, 6);
    let near = (0..frames)
        .filter(|&f| {
            let l = out[f * 2] - (norm(f, 0) + c * norm(f, 2) + c * norm(f, 4)).clamp(-1.0, 1.0);
            let r =
                out[f * 2 + 1] - (norm(f, 1) + c * norm(f, 2) + c * norm(f, 5)).clamp(-1.0, 1.0);
            l == 0.0 && r == 0.0 && lfe_idx(f) != 0
        })
        .count();
    assert_eq!(near, frames, "LFE is ignored in BS.775 downmix");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn ds_format_detection_and_dop_word_packing() {
    let path = temp_audio_path("garbage", "dsf");
    std::fs::write(&path, b"not a dsd stream").expect("write garbage");
    assert!(DsdFileReader::open(&path).is_err());
    let _ = std::fs::remove_file(&path);

    // 0xFA marker + payload 0x12 0x34 -> 24-bit word 0xFA1234.
    let f = dop_word_f32(true, [0x12, 0x34]);
    let back = (f * 8_388_608.0) as i32;
    let word = (back as u32) & 0x00FF_FFFF;
    assert_eq!(word, 0x00FA_1234);
    let f2 = dop_word_f32(false, [0x69, 0x96]);
    let back2 = (f2 * 8_388_608.0) as i32;
    let word2 = (back2 as u32) & 0x00FF_FFFF;
    assert_eq!(word2, 0x0005_6996);
}

#[test]
#[ignore = "requires a working system audio output device"]
fn dsd_engine_pcm_and_dop_fallback_smoke() {
    let path = temp_audio_path("engine", "dsf");
    write_test_dsf(&path);
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1);
    let track = &report.tracks[0];
    assert_eq!(track.format, "DSD64");
    let dev_idx = list_output_devices()
        .iter()
        .position(|d| !d.is_direct())
        .or(Some(0));
    // Real DSF decoding to PCM through the output device.
    let mut engine = AudioEngine::start(
        track,
        dev_idx,
        0.0,
        0.5,
        EqSettings::default(),
        true,
        true,
        DsdMode::Pcm,
        DsdPcmRatio::X16,
    )
    .expect("open output for DSD PCM");
    println!("dsd pcm info: {:?}", engine.info());
    std::thread::sleep(std::time::Duration::from_millis(400));
    engine.trace_pcm(false);
    let pos = engine.position_secs();
    println!("dsd pcm position: {pos}");
    assert!(pos > 0.01, "DSD PCM position did not advance: {pos}");
    drop(engine);
    // DoP request must either open a DoP stream or fall back to PCM cleanly.
    let engine = AudioEngine::start(
        track,
        dev_idx,
        0.0,
        0.5,
        EqSettings::default(),
        true,
        true,
        DsdMode::Dop,
        DsdPcmRatio::X16,
    )
    .expect("open output for DSD DoP or fallback");
    println!("dsd dop info: {:?}", engine.info());
    std::thread::sleep(std::time::Duration::from_millis(300));
    let pos2 = engine.position_secs();
    println!("dsd dop position: {pos2}");
    assert!(
        pos2 > 0.01,
        "DSD DoP/fallback position did not advance: {pos2}"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
#[ignore = "set SHOAL_TEST_MEDIA to a folder or audio file and run manually"]
fn real_media_library_scan_decode_and_play_smoke() {
    let media =
        crate::env_first(&["SHOAL_TEST_MEDIA", "PLAYCRAFT_TEST_MEDIA"]).expect("SHOAL_TEST_MEDIA");
    let report = crate::model::scan_path(Path::new(&media));
    println!(
        "scan: files={} skipped={} dsd={} from_dirs={} tracks={}",
        report.scanned_files,
        report.skipped_files,
        report.dsd_found,
        report.from_dirs,
        report.tracks.len()
    );
    assert!(!report.tracks.is_empty(), "scan found no tracks in {media}");

    for track in &report.tracks {
        let file = track.path.as_ref().expect("scanned track path");
        println!(
            "track: {:?} / {:?} / {:?} | {} {} Hz {} bit {} ch {:.2}s | hires={} dsd={}",
            track.title,
            track.artist,
            track.album,
            track.format,
            track.sample_rate,
            track.bit_depth,
            track.channels,
            track.duration,
            track.is_hires(),
            track.is_dsd()
        );
        if track.is_dsd() {
            let mut pcm = DsdRawSource::open(file, DsdPcmRatio::X16).expect("open DSD PCM decoder");
            assert_eq!(pcm.sample_rate(), track.sample_rate / 16);
            let seek_to = (track.duration * 0.2).min(10.0);
            pcm.seek(seek_to);
            let mut out = Vec::new();
            pcm.read(&mut out, 4096);
            assert_eq!(out.len(), 8192, "DSD PCM decoder produced no audio");
            assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
            assert!(
                out.iter().any(|s| s.abs() > 0.002),
                "decoded DSD section is silent"
            );
            let mut dop = DsdDopSource::open(file).expect("open DSD DoP source");
            assert_eq!(dop.sample_rate, track.sample_rate / 16);
            dop.seek(seek_to);
            let mut payload = [[0u8; 2]; 2];
            assert!(dop.read_frame(&mut payload));
        } else {
            let mut pcm = SymphoniaRawSource::open(file, track.duration, track.sample_rate)
                .expect("open PCM decoder");
            let seek_to = (track.duration * 0.2).min(10.0);
            pcm.seek(seek_to);
            let mut out = Vec::new();
            pcm.read(&mut out, 4096);
            assert!(!out.is_empty(), "PCM decoder produced no audio");
            assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
            assert!(
                out.iter().any(|s| s.abs() > 0.002),
                "decoded PCM section is silent"
            );
        }
    }

    // Exercise the real device with the first DSD track (or the first track).
    let target = report
        .tracks
        .iter()
        .find(|t| t.is_dsd())
        .unwrap_or(&report.tracks[0]);
    let dev_idx = list_output_devices()
        .iter()
        .position(|d| !d.is_direct())
        .or(Some(0));
    let start = (target.duration * 0.2).min(10.0);
    let modes: &[DsdMode] = if target.is_dsd() {
        &[DsdMode::Dop, DsdMode::Pcm]
    } else {
        &[DsdMode::Pcm]
    };
    for mode in modes {
        let engine = AudioEngine::start(
            target,
            dev_idx,
            start,
            0.1,
            EqSettings::default(),
            true,
            true,
            *mode,
            DsdPcmRatio::X16,
        )
        .expect("open output for real media");
        println!("real media output ({mode:?}): {:?}", engine.info());
        std::thread::sleep(std::time::Duration::from_millis(350));
        let pos = engine.position_secs();
        println!("real media position after 350ms: {pos}");
        assert!(
            pos > start + 0.02,
            "real media playback did not advance from {start}: {pos}"
        );
    }

    // Probe a direct hardware device when one is present. On a desktop
    // where PipeWire already owns it, opening may legitimately fail and the
    // app falls back to the normal output; that is not a test failure.
    let native_target = report
        .tracks
        .iter()
        .find(|t| !t.is_dsd() && t.is_hires())
        .unwrap_or(target);
    if let Some((idx, dev)) = list_output_devices()
        .iter()
        .enumerate()
        .find(|(_, d)| d.is_direct())
    {
        match AudioEngine::start(
            native_target,
            Some(idx),
            start,
            0.05,
            EqSettings::default(),
            true,
            true,
            DsdMode::Pcm,
            DsdPcmRatio::X16,
        ) {
            Ok(engine) => {
                println!(
                    "native output {} with {}: {:?}",
                    dev.display_name,
                    native_target.format,
                    engine.info()
                );
                std::thread::sleep(std::time::Duration::from_millis(300));
                let pos = engine.position_secs();
                println!("native output position after 300ms: {pos}");
                assert!(
                    pos > start + 0.02,
                    "native output did not advance from {start}: {pos}"
                );
            }
            Err(err) => {
                println!(
                    "native output {} could not open (expected if busy): {err}",
                    dev.display_name
                );
            }
        }
    }
}

#[test]
#[ignore = "prints output devices for manual diagnostics"]
fn print_output_devices() {
    for (i, d) in list_output_devices().iter().enumerate() {
        println!(
            "{i}: host={} native={} default={} raw={:?} display={:?}",
            d.host_id,
            d.is_direct(),
            d.is_default,
            d.raw_name,
            d.display_name
        );
    }
    let host = cpal::default_host();
    if let Ok(devs) = host.output_devices() {
        for (i, d) in devs.enumerate() {
            println!(
                "cpal {i}: name={:?} id={:?}",
                d.to_string(),
                d.id().map(|id| id.to_string())
            );
        }
    }
}

#[test]
#[ignore = "set SHOAL_TEST_WV to a long stereo 192 kHz WavPack file"]
fn real_wv_downsample() {
    let path = std::env::var_os("SHOAL_TEST_WV").unwrap();
    let start = std::time::Instant::now();
    let raw = WavPackRawSource::open(std::path::Path::new(&path)).unwrap();
    eprintln!("open elapsed {:?}", start.elapsed());
    assert_eq!(raw.sample_rate(), 192000);
    let late = raw.duration() * 0.9;
    let mut player = SourcePlayer::new(Box::new(raw), 96000, EqSettings::default(), 0.0);
    for offset in [0.0, late] {
        let now = std::time::Instant::now();
        if offset > 0.0 {
            player.seek(offset);
        }
        eprintln!("seek elapsed {:?}", now.elapsed());
        let mut buf = vec![0.0; 1920];
        for _ in 0..3000 {
            assert_eq!(player.fill_stereo(&mut buf, 1.0), (960, false));
            assert!(buf.iter().all(|x| x.is_finite()));
        }
        eprintln!("30s elapsed {:?}", now.elapsed());
    }
}
