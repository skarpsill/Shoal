use super::*;

use super::test_wav::write_temp_file;
// --- AIFF / AIFF-C streaming PCM ------------------------------------------

fn f80_rate(rate: u32) -> [u8; 10] {
    let value = u64::from(rate).max(1);
    let msb = 63 - value.leading_zeros() as i32;
    let mantissa = value << (63 - msb as u32);
    let exponent = (16383 + msb) as u16;
    let mut out = [0u8; 10];
    out[0] = (exponent >> 8) as u8;
    out[1] = exponent as u8;
    out[2..10].copy_from_slice(&mantissa.to_be_bytes());
    out
}

fn aiff_chunk(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
}

fn build_aiff_form(form_type: &[u8; 4], chunks: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(form_type);
    for (id, payload) in chunks {
        aiff_chunk(&mut body, id, payload);
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"FORM");
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

fn aiff_comm_payload(
    channels: u16,
    frames: u32,
    sample_size: u16,
    rate: u32,
    compression: Option<&[u8; 4]>,
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&channels.to_be_bytes());
    out.extend_from_slice(&frames.to_be_bytes());
    out.extend_from_slice(&sample_size.to_be_bytes());
    out.extend_from_slice(&f80_rate(rate));
    if let Some(code) = compression {
        out.extend_from_slice(code);
        let name = b"NONE";
        out.push(name.len() as u8);
        out.extend_from_slice(name);
    }
    out
}

fn aiff_ssnd_payload(offset_pad: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(offset_pad.len() as u32).to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(offset_pad);
    out.extend_from_slice(data);
    out
}

fn pack_int_bytes(out: &mut Vec<u8>, value: i64, bytes: usize, little: bool) {
    let bytes_arr = (value as u64).to_be_bytes();
    let slice = &bytes_arr[8 - bytes..];
    if little {
        for &b in slice.iter().rev() {
            out.push(b);
        }
    } else {
        out.extend_from_slice(slice);
    }
}

fn aiff_left(value: i64, bits: u32) -> i32 {
    let v = value as i32;
    if bits >= 32 {
        v
    } else {
        (v as u32).wrapping_shl(32 - bits) as i32
    }
}

#[test]
fn aiff_pcm_be_16_24_32_sample_exact() {
    let cases: &[(usize, &[[i64; 2]])] = &[
        (8, &[[-128, -1], [0, 127], [10, -10], [-64, 64]]),
        (
            16,
            &[
                [-32768, -1],
                [0, 32767],
                [1234, -4321],
                [i16::MIN as i64 + 1, i16::MAX as i64 - 1],
            ],
        ),
        (
            24,
            &[
                [-8_388_608, 8_388_607],
                [-1, 1],
                [0x12_3456, -0x12_3456],
                [0, -2],
            ],
        ),
        (
            32,
            &[
                [i32::MIN as i64, i32::MAX as i64],
                [1, -1],
                [0x1234_5678, -0x1234_5678],
                [0, 42],
                [7, -7],
            ],
        ),
    ];
    for &(bits, frames) in cases {
        let bytes = bits / 8;
        let mut data = Vec::new();
        for frame in frames {
            for &v in frame {
                pack_int_bytes(&mut data, v, bytes, false);
            }
        }
        let comm = aiff_comm_payload(2, frames.len() as u32, bits as u16, 48_000, None);
        let ssnd = aiff_ssnd_payload(&[], &data);
        let file = build_aiff_form(b"AIFF", &[(*b"COMM", comm), (*b"SSND", ssnd)]);
        let path = write_temp_file(&format!("aiff_be_{bits}"), "aiff", &file);
        let info = probe_aiff(&path).expect("probe aiff");
        assert_eq!(info.sample_rate, 48_000);
        assert_eq!(info.channels, 2);
        assert_eq!(info.bits_per_sample as usize, bits);
        assert_eq!(info.layout, ChannelLayout::Stereo);
        assert!(info.is_lossless && !info.is_float);
        let mut src = AiffRawSource::open(&path).expect("open aiff");
        assert_eq!(src.exact_bits(), Some(bits as u8));
        let expected: Vec<i32> = frames
            .iter()
            .flat_map(|f| [aiff_left(f[0], bits as u32), aiff_left(f[1], bits as u32)])
            .collect();
        let mut exact = Vec::new();
        assert!(src.read_exact_i32(&mut exact, frames.len() + 4));
        assert_eq!(exact, expected, "bits {bits}");
        src.seek(0.0);
        let mut f64_out = Vec::new();
        src.read(&mut f64_out, frames.len());
        for (got, exp) in f64_out.iter().zip(expected.iter()) {
            assert_eq!(*got, *exp as f64 / 2_147_483_648.0, "bits {bits} f64");
        }
        if bits == 32 {
            let src = AiffRawSource::open(&path).expect("reopen aiff32");
            let mut player = SourcePlayer::new(Box::new(src), 48_000, EqSettings::default(), 0.0);
            assert_eq!(player.exact_bypass_possible(), Some(32));
            let mut out = [0i32; 8];
            let (w, _) = player
                .fill_exact_i32_into(&mut out, 4)
                .expect("aiff bypass");
            assert_eq!(w, 4);
            assert_eq!(&out[..], &expected[..8]);
        }
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn aiffc_sowt_is_little_endian() {
    for &(bits, compression) in &[(16usize, b"sowt"), (24, b"sowt"), (32, b"SOWT")] {
        let bytes = bits / 8;
        let frames: Vec<[i64; 2]> = match bits {
            16 => vec![[0x1234, -0x1234], [-32768, 32767], [1, -1]],
            24 => vec![[0x12_3456, -0x12_3456], [-8_388_608, 8_388_607], [1, -1]],
            _ => vec![
                [0x1234_5678, -0x1234_5678],
                [i32::MIN as i64, i32::MAX as i64],
                [1, -1],
            ],
        };
        let mut data = Vec::new();
        for frame in &frames {
            for &v in frame {
                pack_int_bytes(&mut data, v, bytes, true);
            }
        }
        let comm = aiff_comm_payload(
            2,
            frames.len() as u32,
            bits as u16,
            44_100,
            Some(compression),
        );
        let ssnd = aiff_ssnd_payload(&[], &data);
        let file = build_aiff_form(b"AIFC", &[(*b"COMM", comm), (*b"SSND", ssnd)]);
        let path = write_temp_file(&format!("aiff_sowt_{bits}"), "aifc", &file);
        let info = probe_aiff(&path).expect("probe sowt");
        assert_eq!(info.bits_per_sample as usize, bits);
        assert_eq!(&info.compression, compression);
        assert!(info.is_lossless && !info.is_float);
        let mut src = AiffRawSource::open(&path).expect("open sowt");
        assert_eq!(src.exact_bits(), Some(bits as u8));
        let expected: Vec<i32> = frames
            .iter()
            .flat_map(|f| [aiff_left(f[0], bits as u32), aiff_left(f[1], bits as u32)])
            .collect();
        let mut exact = Vec::new();
        assert!(src.read_exact_i32(&mut exact, frames.len() + 2));
        assert_eq!(exact, expected, "sowt {bits}");
        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1);
        assert_eq!(report.tracks[0].format, "AIFF");
        assert_eq!(report.tracks[0].bit_depth as usize, bits);
        assert!(report.tracks[0].is_lossless());
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn aiffc_float32_float64_bit_exact() {
    let f32_values: [[f32; 2]; 3] = [[0.0, -0.0], [1.0, -0.5], [1.0e-30, 123.456_79]];
    let mut data = Vec::new();
    for frame in f32_values {
        for v in frame {
            data.extend_from_slice(&v.to_be_bytes());
        }
    }
    let comm = aiff_comm_payload(2, 3, 32, 96_000, Some(b"fl32"));
    let file = build_aiff_form(
        b"AIFC",
        &[(*b"COMM", comm), (*b"SSND", aiff_ssnd_payload(&[], &data))],
    );
    let path = write_temp_file("aiff_fl32", "aifc", &file);
    let info = probe_aiff(&path).expect("probe fl32");
    assert!(info.is_float && info.is_lossless);
    assert_eq!(info.bits_per_sample, 32);
    let mut src = AiffRawSource::open(&path).expect("open fl32");
    assert_eq!(src.exact_bits(), None);
    let mut out = Vec::new();
    src.read(&mut out, 3);
    for (i, frame) in f32_values.iter().enumerate() {
        assert_eq!((out[i * 2] as f32).to_bits(), frame[0].to_bits());
        assert_eq!((out[i * 2 + 1] as f32).to_bits(), frame[1].to_bits());
    }
    assert!(!src.read_exact_i32(&mut Vec::new(), 1));
    let _ = std::fs::remove_file(&path);

    let f64_values: [[f64; 2]; 3] = [
        [1.234_567_890_123_456_7, -0.000_000_000_000_000_123],
        [f64::MIN_POSITIVE, f64::MAX],
        [0.0, -0.0],
    ];
    let mut data64 = Vec::new();
    for frame in f64_values {
        for v in frame {
            data64.extend_from_slice(&v.to_be_bytes());
        }
    }
    let comm = aiff_comm_payload(2, 3, 64, 192_000, Some(b"fl64"));
    let file = build_aiff_form(
        b"AIFC",
        &[
            (*b"COMM", comm),
            (*b"SSND", aiff_ssnd_payload(&[], &data64)),
        ],
    );
    let path = write_temp_file("aiff_fl64", "aifc", &file);
    let info = probe_aiff(&path).expect("probe fl64");
    assert!(info.is_float && info.is_lossless);
    assert_eq!(info.bits_per_sample, 64);
    let mut src = AiffRawSource::open(&path).expect("open fl64");
    let mut out = Vec::new();
    src.read(&mut out, 3);
    for (i, frame) in f64_values.iter().enumerate() {
        assert_eq!(out[i * 2].to_bits(), frame[0].to_bits());
        assert_eq!(out[i * 2 + 1].to_bits(), frame[1].to_bits());
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn aiffc_in24_in32_and_23ni_42ni() {
    let cases: &[(&[u8; 4], usize, bool, &[[i64; 2]])] = &[
        (
            b"in24",
            24,
            false,
            &[[0x12_3456, -0x12_3456], [-8_388_608, 8_388_607]],
        ),
        (
            b"in32",
            32,
            false,
            &[
                [0x1234_5678, -0x1234_5678],
                [i32::MIN as i64, i32::MAX as i64],
            ],
        ),
        (b"42ni", 24, true, &[[0x12_3456, -0x12_3456], [-1, 1]]),
        (b"23ni", 32, true, &[[0x1234_5678, -0x1234_5678], [-1, 1]]),
    ];
    for &(code, bits, little, frames) in cases {
        let bytes = bits / 8;
        let mut data = Vec::new();
        for frame in frames {
            for &v in frame {
                pack_int_bytes(&mut data, v, bytes, little);
            }
        }
        let comm = aiff_comm_payload(2, frames.len() as u32, bits as u16, 48_000, Some(code));
        let file = build_aiff_form(
            b"AIFC",
            &[(*b"COMM", comm), (*b"SSND", aiff_ssnd_payload(&[], &data))],
        );
        let name = String::from_utf8_lossy(code).to_string();
        let path = write_temp_file(&format!("aiff_{name}"), "aifc", &file);
        let info = probe_aiff(&path).expect("probe in24/in32");
        assert_eq!(info.bits_per_sample as usize, bits, "{name}");
        assert!(info.is_lossless && !info.is_float);
        let mut src = AiffRawSource::open(&path).expect("open in24/in32");
        let expected: Vec<i32> = frames
            .iter()
            .flat_map(|f| [aiff_left(f[0], bits as u32), aiff_left(f[1], bits as u32)])
            .collect();
        let mut exact = Vec::new();
        assert!(src.read_exact_i32(&mut exact, frames.len() + 2), "{name}");
        assert_eq!(exact, expected, "{name}");
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn aiff_extended_rate_parsing() {
    for rate in [
        44_100u32, 48_000, 96_000, 176_400, 192_000, 352_800, 384_000, 768_000,
    ] {
        let comm = aiff_comm_payload(1, 0, 16, rate, None);
        let ssnd = aiff_ssnd_payload(&[], &[]);
        let file = build_aiff_form(b"AIFF", &[(*b"COMM", comm), (*b"SSND", ssnd)]);
        let path = write_temp_file(&format!("aiff_rate_{rate}"), "aiff", &file);
        let info = probe_aiff(&path).expect("probe rate");
        assert_eq!(info.sample_rate, rate, "f80 rate {rate}");
        assert_eq!(info.duration, 0.0);
        let _ = std::fs::remove_file(&path);
    }
    // Invalid extended rates: zero and NaN/Inf must be rejected, not become 0.
    for (tag, bytes) in [
        ("zero", [0u8; 10]),
        ("inf", [0x7f, 0xff, 0, 0, 0, 0, 0, 0, 0, 0]),
    ] {
        let mut comm = Vec::new();
        comm.extend_from_slice(&1u16.to_be_bytes());
        comm.extend_from_slice(&0u32.to_be_bytes());
        comm.extend_from_slice(&16u16.to_be_bytes());
        comm.extend_from_slice(&bytes);
        let file = build_aiff_form(
            b"AIFF",
            &[(*b"COMM", comm), (*b"SSND", aiff_ssnd_payload(&[], &[]))],
        );
        let path = write_temp_file(&format!("aiff_bad_rate_{tag}"), "aiff", &file);
        assert!(probe_aiff(&path).is_err(), "invalid f80 {tag}");
        assert!(AiffRawSource::open(&path).is_err());
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn aiff_ssnd_offset_and_padding() {
    let frames: [[i64; 2]; 4] = [[100, -100], [2000, -2000], [-3000, 3000], [40, -40]];
    let mut data = Vec::new();
    for frame in frames {
        for v in frame {
            pack_int_bytes(&mut data, v, 2, false);
        }
    }
    let pad = vec![0xAAu8; 7];
    let file = build_aiff_form(
        b"AIFF",
        &[
            (*b"ANNO", vec![1, 2, 3, 4, 5]),
            (*b"COMM", aiff_comm_payload(2, 4, 16, 48_000, None)),
            (*b"SSND", aiff_ssnd_payload(&pad, &data)),
        ],
    );
    let path = write_temp_file("aiff_ssnd_offset", "aif", &file);
    let mut src = AiffRawSource::open(&path).expect("open offset aiff");
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 4));
    let expected: Vec<i32> = frames
        .iter()
        .flat_map(|f| [aiff_left(f[0], 16), aiff_left(f[1], 16)])
        .collect();
    assert_eq!(exact, expected);
    src.seek((2.0 + 0.25) / 48_000.0);
    let mut tail = Vec::new();
    src.read(&mut tail, 10);
    assert_eq!(tail.len(), 4);
    assert_eq!(tail[0], expected[4] as f64 / 2_147_483_648.0);
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1);
    assert_eq!(report.tracks[0].format, "AIFF");
    assert_eq!(report.tracks[0].sample_rate, 48_000);
    assert_eq!(report.tracks[0].bit_depth, 16);
    assert!(report.tracks[0].is_lossless());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn aiff_truncated_or_unknown_chunk_no_panic() {
    let frames = [[100i64, -100i64], [200, -200]];
    let mut data = Vec::new();
    for frame in frames {
        for v in frame {
            pack_int_bytes(&mut data, v, 2, false);
        }
    }
    let valid = build_aiff_form(
        b"AIFF",
        &[
            (*b"COMM", aiff_comm_payload(2, 2, 16, 48_000, None)),
            (*b"SSND", aiff_ssnd_payload(&[], &data)),
        ],
    );
    for cut in [0usize, 1, 4, 8, 12, 20, valid.len() - 1] {
        let path = write_temp_file(&format!("aiff_cut_{cut}"), "aiff", &valid[..cut]);
        assert!(probe_aiff(&path).is_err(), "truncated aiff {cut} must fail");
        assert!(AiffRawSource::open(&path).is_err());
        let _ = std::fs::remove_file(&path);
    }
    // COMM claims more frames than SSND provides.
    let short = build_aiff_form(
        b"AIFF",
        &[
            (*b"COMM", aiff_comm_payload(2, 3, 16, 48_000, None)),
            (*b"SSND", aiff_ssnd_payload(&[], &data)),
        ],
    );
    let path = write_temp_file("aiff_short_ssnd", "aiff", &short);
    assert!(probe_aiff(&path).is_err());
    assert!(AiffRawSource::open(&path).is_err());
    let _ = std::fs::remove_file(&path);
    // Missing COMM.
    let no_comm = build_aiff_form(b"AIFF", &[(*b"SSND", aiff_ssnd_payload(&[], &data))]);
    let path = write_temp_file("aiff_no_comm", "aiff", &no_comm);
    assert!(probe_aiff(&path).is_err());
    let _ = std::fs::remove_file(&path);
    // Unknown chunk with odd size and padding is skipped cleanly.
    let ok = build_aiff_form(
        b"AIFF",
        &[
            (*b"junk", vec![0x55; 13]),
            (*b"COMM", aiff_comm_payload(2, 2, 16, 48_000, None)),
            (*b"SSND", aiff_ssnd_payload(&[], &data)),
        ],
    );
    let path = write_temp_file("aiff_unknown_odd", "aiff", &ok);
    assert!(probe_aiff(&path).is_ok());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn aiff_ima4_is_not_lossless() {
    let comm = aiff_comm_payload(2, 100, 16, 44_100, Some(b"ima4"));
    let file = build_aiff_form(
        b"AIFC",
        &[
            (*b"COMM", comm),
            (*b"SSND", aiff_ssnd_payload(&[], &vec![0u8; 128])),
        ],
    );
    let path = write_temp_file("aiff_ima4", "aifc", &file);
    let info = probe_aiff(&path).expect("probe ima4 aifc");
    assert!(!info.is_lossless);
    assert!(!info.is_float);
    assert!(AiffRawSource::open(&path).is_err());
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1);
    assert_eq!(report.tracks[0].format, "AIFF");
    assert!(!report.tracks[0].is_lossless());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn aiff_24bit_scanner_and_5_1_downmix() {
    let frames = [[1000i64, 2000i64], [3000, 4000], [-5000, 6000]];
    let mut data = Vec::new();
    for frame in frames {
        for v in frame {
            pack_int_bytes(&mut data, v, 3, false);
        }
    }
    let file = build_aiff_form(
        b"AIFF",
        &[
            (*b"COMM", aiff_comm_payload(2, 3, 24, 192_000, None)),
            (*b"SSND", aiff_ssnd_payload(&[], &data)),
        ],
    );
    let path = write_temp_file("aiff_scan24", "aiff", &file);
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1);
    let track = &report.tracks[0];
    assert_eq!(track.format, "AIFF");
    assert_eq!(track.bit_depth, 24);
    assert_eq!(track.sample_rate, 192_000);
    assert_eq!(track.channels, 2);
    assert!(track.is_lossless());
    let _ = std::fs::remove_file(&path);

    let c = 0.707_106_781_186_547_5f64;
    let raw = [
        1000i64 << 8,
        2000 << 8,
        3000 << 8,
        9000 << 8,
        5000 << 8,
        6000 << 8,
    ];
    let mut data = Vec::new();
    for v in raw {
        pack_int_bytes(&mut data, v, 4, false);
    }
    let file = build_aiff_form(
        b"AIFF",
        &[
            (*b"COMM", aiff_comm_payload(6, 1, 32, 48_000, None)),
            (*b"SSND", aiff_ssnd_payload(&[], &data)),
        ],
    );
    let path = write_temp_file("aiff_51", "aiff", &file);
    let mut src = AiffRawSource::open(&path).expect("open 5.1 aiff");
    assert_eq!(src.exact_bits(), None);
    assert!(!src.read_exact_i32(&mut Vec::new(), 1));
    let mut out = Vec::new();
    src.read(&mut out, 1);
    assert_eq!(out.len(), 2);
    let n = |v: i64| aiff_left(v, 32) as f64 / 2_147_483_648.0;
    let exp_l = n(raw[0]) + c * n(raw[2]) + c * n(raw[4]);
    let exp_r = n(raw[1]) + c * n(raw[2]) + c * n(raw[5]);
    assert!((out[0] - exp_l).abs() < 1e-12);
    assert!((out[1] - exp_r).abs() < 1e-12);
    let _ = std::fs::remove_file(&path);
}
