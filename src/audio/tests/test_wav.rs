use super::*;

use super::test_dsd::temp_audio_path;
// --- WAV / RF64 / BWF / Wave64 container ---------------------------------

fn wav_fmt_payload(
    tag: u16,
    channels: u16,
    rate: u32,
    bits: u16,
    valid_bits: u16,
    block_align: u16,
    channel_mask: u32,
    extensible: bool,
) -> Vec<u8> {
    let byte_rate = rate.saturating_mul(u32::from(block_align));
    let mut out = Vec::new();
    let base_tag = if extensible { 0xfffe } else { tag };
    out.extend_from_slice(&base_tag.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    if extensible {
        out.extend_from_slice(&22u16.to_le_bytes());
        out.extend_from_slice(&valid_bits.to_le_bytes());
        out.extend_from_slice(&channel_mask.to_le_bytes());
        out.extend_from_slice(&(tag as u32).to_le_bytes());
        out.extend_from_slice(&[0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]);
    }
    out
}

fn build_riff_wav(chunks: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(b"WAVE");
    for (id, payload) in chunks {
        body.extend_from_slice(id);
        body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        body.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            body.push(0);
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

pub(super) fn pcm16_wav_bytes(channels: u16, rate: u32, frames: &[[i16; 2]]) -> Vec<u8> {
    let block_align = channels * 2;
    let fmt = wav_fmt_payload(1, channels, rate, 16, 16, block_align, 0, false);
    let mut data = Vec::new();
    for frame in frames {
        for &sample in frame.iter().take(channels as usize) {
            data.extend_from_slice(&sample.to_le_bytes());
        }
    }
    build_riff_wav(&[(*b"fmt ", fmt), (*b"data", data)])
}

pub(super) fn write_temp_file(tag: &str, ext: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = temp_audio_path(tag, ext);
    std::fs::write(&path, bytes).expect("write temp file");
    path
}

#[test]
fn wav_pcm_16_24_32_int_sample_exact() {
    // 16-bit stereo.
    let frames16: [[i16; 2]; 4] = [
        [i16::MIN, -1],
        [0, i16::MAX],
        [1234, -4321],
        [i16::MIN + 1, i16::MAX - 1],
    ];
    let path = write_temp_file("wav16", "wav", &pcm16_wav_bytes(2, 48_000, &frames16));
    let info = crate::audio::formats::wav::probe_wav(&path).expect("probe wav16");
    assert_eq!(info.sample_rate, 48_000);
    assert_eq!(info.channels, 2);
    assert_eq!(info.bits_per_sample, 16);
    assert_eq!(info.valid_bits, 16);
    assert!(info.is_lossless && !info.is_float);
    assert_eq!(info.layout, ChannelLayout::Stereo);
    let mut src = super::super::formats::wav::WavRawSource::open(&path).expect("open wav16");
    assert_eq!(src.exact_bits(), Some(16));
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 8));
    let expected16: Vec<i32> = frames16
        .iter()
        .flat_map(|f| [(f[0] as i32) << 16, (f[1] as i32) << 16])
        .collect();
    assert_eq!(exact, expected16);
    src.seek(0.0);
    let mut f64_out = Vec::new();
    src.read(&mut f64_out, 8);
    assert_eq!(f64_out.len(), 8);
    for (got, exp) in f64_out.iter().zip(expected16.iter()) {
        assert_eq!(*got, *exp as f64 / 2_147_483_648.0);
    }
    let _ = std::fs::remove_file(&path);

    // 8-bit unsigned mono.
    let data8 = vec![0x80u8, 0x00, 0xFF, 0xC0];
    let fmt8 = wav_fmt_payload(1, 1, 44_100, 8, 8, 1, 0, false);
    let path = write_temp_file(
        "wav8",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt8), (*b"data", data8)]),
    );
    let mut src = super::super::formats::wav::WavRawSource::open(&path).expect("open wav8");
    assert_eq!(src.exact_bits(), Some(8));
    let mut exact8 = Vec::new();
    assert!(src.read_exact_i32(&mut exact8, 10));
    assert_eq!(
        exact8,
        vec![
            0,
            0,
            i32::MIN,
            i32::MIN,
            0x7F00_0000,
            0x7F00_0000,
            0x4000_0000,
            0x4000_0000,
        ]
    );
    let _ = std::fs::remove_file(&path);

    // 24-bit packed stereo.
    let frames24: [[i32; 2]; 4] = [
        [-8_388_608, 8_388_607],
        [-1, 1],
        [0x12_3456, -0x12_3456],
        [0, -2],
    ];
    let fmt24 = wav_fmt_payload(1, 2, 96_000, 24, 24, 6, 0, false);
    let mut data24 = Vec::new();
    for frame in frames24 {
        for v in frame {
            let u = v as u32;
            data24.extend_from_slice(&[u as u8, (u >> 8) as u8, (u >> 16) as u8]);
        }
    }
    let path = write_temp_file(
        "wav24",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt24), (*b"data", data24)]),
    );
    let mut src = super::super::formats::wav::WavRawSource::open(&path).expect("open wav24");
    assert_eq!(src.sample_rate(), 96_000);
    assert_eq!(src.exact_bits(), Some(24));
    let mut exact24 = Vec::new();
    assert!(src.read_exact_i32(&mut exact24, 10));
    let expected24: Vec<i32> = frames24
        .iter()
        .flat_map(|f| [((f[0] as u32) << 8) as i32, ((f[1] as u32) << 8) as i32])
        .collect();
    assert_eq!(exact24, expected24);
    src.seek(0.0);
    let mut f64_24 = Vec::new();
    src.read(&mut f64_24, 10);
    for (got, exp) in f64_24.iter().zip(expected24.iter()) {
        assert_eq!(*got, *exp as f64 / 2_147_483_648.0);
    }
    let _ = std::fs::remove_file(&path);

    // 32-bit stereo including values whose low bits are significant.
    let frames32: [[i32; 2]; 4] = [
        [0x7FFF_FF01, -0x7FFF_FF01],
        [1, i32::MIN],
        [-1, 0x1234_5678],
        [0, -0x1234_5678],
    ];
    let fmt32 = wav_fmt_payload(1, 2, 192_000, 32, 32, 8, 0, false);
    let mut data32 = Vec::new();
    for frame in frames32 {
        for v in frame {
            data32.extend_from_slice(&v.to_le_bytes());
        }
    }
    let path = write_temp_file(
        "wav32",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt32), (*b"data", data32)]),
    );
    let mut src = super::super::formats::wav::WavRawSource::open(&path).expect("open wav32");
    assert_eq!(src.exact_bits(), Some(32));
    let mut exact32 = Vec::new();
    assert!(src.read_exact_i32(&mut exact32, 8));
    let expected32: Vec<i32> = frames32.iter().flat_map(|f| [f[0], f[1]]).collect();
    assert_eq!(exact32, expected32);
    src.seek(0.0);
    let mut f64_32 = Vec::new();
    src.read(&mut f64_32, 8);
    for (got, exp) in f64_32.iter().zip(expected32.iter()) {
        assert_eq!(*got, *exp as f64 / 2_147_483_648.0);
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wav_24_in_32_valid_bits_are_not_scaled() {
    let raw = [
        [0x1234_5600i32, -0x1234_5600i32],
        [0x7FFF_FF00, -0x7FFF_FF00],
        [0x0000_0100, -0x0000_0100],
        [0, 0],
    ];
    let fmt = wav_fmt_payload(1, 2, 192_000, 32, 24, 8, 0x3, true);
    let mut data = Vec::new();
    for frame in raw {
        for v in frame {
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    let path = write_temp_file(
        "wav_24in32",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt), (*b"data", data)]),
    );
    let info = crate::audio::formats::wav::probe_wav(&path).expect("probe 24-in-32");
    assert_eq!(info.bits_per_sample, 32);
    assert_eq!(info.valid_bits, 24);
    assert_eq!(info.channel_mask, 0x3);
    assert!(info.is_lossless);
    let mut src = super::super::formats::wav::WavRawSource::open(&path).expect("open 24-in-32");
    assert_eq!(src.exact_bits(), Some(24));
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 8));
    assert_eq!(
        exact,
        raw.iter().flat_map(|f| [f[0], f[1]]).collect::<Vec<_>>()
    );
    src.seek(0.0);
    let mut f64_out = Vec::new();
    src.read(&mut f64_out, 8);
    for (i, frame) in raw.iter().enumerate() {
        assert_eq!(f64_out[i * 2], frame[0] as f64 / 2_147_483_648.0);
        assert_eq!(f64_out[i * 2 + 1], frame[1] as f64 / 2_147_483_648.0);
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wav_float32_float64_preserves_bits() {
    let f32_values: [[f32; 2]; 4] = [
        [0.0, -0.0],
        [1.0, -0.5],
        [1.0e-30, 123.456_79],
        [f32::MIN_POSITIVE, -f32::MIN_POSITIVE],
    ];
    let fmt32 = wav_fmt_payload(3, 2, 96_000, 32, 32, 8, 0, false);
    let mut data32 = Vec::new();
    for frame in f32_values {
        for v in frame {
            data32.extend_from_slice(&v.to_le_bytes());
        }
    }
    let path = write_temp_file(
        "wav_f32",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt32), (*b"data", data32)]),
    );
    let mut src = super::super::formats::wav::WavRawSource::open(&path).expect("open float32");
    assert_eq!(src.exact_bits(), None);
    let mut out = Vec::new();
    src.read(&mut out, 8);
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
    let fmt64 = wav_fmt_payload(3, 2, 192_000, 64, 64, 16, 0x3, true);
    let mut data64 = Vec::new();
    for frame in f64_values {
        for v in frame {
            data64.extend_from_slice(&v.to_le_bytes());
        }
    }
    let path = write_temp_file(
        "wav_f64",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt64), (*b"data", data64)]),
    );
    let info = crate::audio::formats::wav::probe_wav(&path).expect("probe float64");
    assert!(info.is_float && info.is_lossless);
    assert_eq!(info.valid_bits, 64);
    let mut src = super::super::formats::wav::WavRawSource::open(&path).expect("open float64");
    let mut out = Vec::new();
    src.read(&mut out, 8);
    for (i, frame) in f64_values.iter().enumerate() {
        assert_eq!(out[i * 2].to_bits(), frame[0].to_bits());
        assert_eq!(out[i * 2 + 1].to_bits(), frame[1].to_bits());
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wave_extensible_uses_valid_bits_and_channel_mask() {
    let c = 0.707_106_781_186_547_5;
    let raw = [
        1000i32 << 8,
        2000 << 8,
        3000 << 8,
        9000 << 8,
        5000 << 8,
        6000 << 8,
    ];
    let fmt = wav_fmt_payload(1, 6, 48_000, 32, 24, 24, 0x3f, true);
    let mut data = Vec::new();
    for v in raw {
        data.extend_from_slice(&v.to_le_bytes());
    }
    let path = write_temp_file(
        "wav_ext51",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt), (*b"data", data)]),
    );
    let info = crate::audio::formats::wav::probe_wav(&path).expect("probe ext 5.1");
    assert_eq!(info.channels, 6);
    assert_eq!(info.bits_per_sample, 32);
    assert_eq!(info.valid_bits, 24);
    assert_eq!(info.channel_mask, 0x3f);
    assert_eq!(info.layout, ChannelLayout::Layout51);
    assert!(info.is_lossless && !info.is_float);
    let mut src = super::super::formats::wav::WavRawSource::open(&path).expect("open ext 5.1");
    assert_eq!(src.exact_bits(), None);
    assert!(!src.read_exact_i32(&mut Vec::new(), 1));
    let mut out = Vec::new();
    src.read(&mut out, 1);
    assert_eq!(out.len(), 2);
    let n = |v: i32| v as f64 / 2_147_483_648.0;
    let exp_l = n(raw[0]) + c * n(raw[2]) + c * n(raw[4]);
    let exp_r = n(raw[1]) + c * n(raw[2]) + c * n(raw[5]);
    assert!((out[0] - exp_l).abs() < 1e-12, "L {} vs {}", out[0], exp_l);
    assert!((out[1] - exp_r).abs() < 1e-12, "R {} vs {}", out[1], exp_r);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wav_adpcm_is_not_lossless() {
    for (tag, bits, block_align) in [(2u16, 4u16, 256u16), (6, 8, 1), (7, 8, 1)] {
        let fmt = wav_fmt_payload(tag, 2, 44_100, bits, bits, block_align, 0, false);
        let data = vec![0u8; block_align as usize];
        let path = write_temp_file(
            &format!("wav_codec_{tag}"),
            "wav",
            &build_riff_wav(&[(*b"fmt ", fmt), (*b"data", data)]),
        );
        let info = crate::audio::formats::wav::probe_wav(&path).expect("probe compressed wav");
        assert!(!info.is_lossless, "tag {tag} must not be lossless");
        assert!(!info.is_float);
        assert!(super::super::formats::wav::WavRawSource::open(&path).is_err());
        let report = crate::model::scan_path(&path);
        assert_eq!(
            report.tracks.len(),
            1,
            "scanner should still index ADPCM WAV"
        );
        assert_eq!(report.tracks[0].format, "WAV");
        assert!(
            !report.tracks[0].is_lossless(),
            "tag {tag} track must be lossy"
        );
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn rf64_ds64_sizes_and_seek() {
    let block_align = 4u32;
    let sample_rate = 48_000u32;
    let data_size = 4_300_000_000u64;
    let frames = data_size / block_align as u64;
    let ds64_len = 28u64;
    let fmt = wav_fmt_payload(1, 2, sample_rate, 16, 16, block_align as u16, 0, false);
    let header_len = 12 + 8 + ds64_len + 8 + fmt.len() as u64 + 8;
    let data_offset = header_len;
    let total_len = data_offset + data_size;
    let mut ds64 = Vec::new();
    ds64.extend_from_slice(&total_len.to_le_bytes());
    ds64.extend_from_slice(&data_size.to_le_bytes());
    ds64.extend_from_slice(&frames.to_le_bytes());
    ds64.extend_from_slice(&0u32.to_le_bytes());

    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RF64");
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"ds64");
    bytes.extend_from_slice(&(ds64_len as u32).to_le_bytes());
    bytes.extend_from_slice(&ds64);
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&fmt);
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    let first_frames: [[i16; 2]; 3] = [[100, -100], [200, -200], [300, -300]];
    for frame in first_frames {
        bytes.extend_from_slice(&frame[0].to_le_bytes());
        bytes.extend_from_slice(&frame[1].to_le_bytes());
    }
    assert_eq!(bytes.len() as u64, data_offset + 12);
    let path = write_temp_file("rf64_sparse", "rf64", &bytes);
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open sparse rf64");
    file.set_len(total_len).expect("set sparse rf64 length");
    drop(file);

    let info = crate::audio::formats::wav::probe_wav(&path).expect("probe rf64");
    assert_eq!(info.sample_rate, sample_rate);
    assert_eq!(info.channels, 2);
    assert_eq!(info.bits_per_sample, 16);
    assert_eq!(info.data_offset, data_offset);
    assert_eq!(info.data_len, data_size);
    assert!(
        (info.duration - frames as f64 / sample_rate as f64).abs() < 1e-6,
        "duration {}",
        info.duration
    );
    let mut src = super::super::formats::wav::WavRawSource::open(&path).expect("open rf64");
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 3));
    let expected: Vec<i32> = first_frames
        .iter()
        .flat_map(|f| [(f[0] as i32) << 16, (f[1] as i32) << 16])
        .collect();
    assert_eq!(exact, expected);
    // Seek near the end of the >4 GB data chunk and read sparse silence.
    let target_frame = frames - 4;
    src.seek(target_frame as f64 / sample_rate as f64);
    let mut tail = Vec::new();
    src.read(&mut tail, 8);
    assert_eq!(tail.len(), 8);
    assert!(tail.iter().all(|v| *v == 0.0));
    src.seek(0.0);
    let mut again = Vec::new();
    src.read(&mut again, 3);
    assert_eq!(again.len(), 6);
    assert_eq!(again[0], expected[0] as f64 / 2_147_483_648.0);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wav_bwf_bext_and_scanner_family() {
    let frames = [[100i16, -100i16], [200, -200]];
    let fmt = wav_fmt_payload(1, 2, 48_000, 16, 16, 4, 0, false);
    let mut bext = vec![0u8; 602];
    bext[..20].copy_from_slice(b"BWF Test Description");
    bext[256..261].copy_from_slice(b"Shoal");
    bext[288..294].copy_from_slice(b"REF001");
    bext[320..330].copy_from_slice(b"2026-12-30");
    bext[330..338].copy_from_slice(b"12:34:56");
    bext[338..342].copy_from_slice(&0x1234_5678u32.to_le_bytes());
    bext[342..346].copy_from_slice(&1u32.to_le_bytes());
    let mut data = Vec::new();
    for frame in frames {
        data.extend_from_slice(&frame[0].to_le_bytes());
        data.extend_from_slice(&frame[1].to_le_bytes());
    }
    let bytes = build_riff_wav(&[(*b"bext", bext), (*b"fmt ", fmt), (*b"data", data)]);
    let path = write_temp_file("bwf_test", "bwf", &bytes);
    let info = crate::audio::formats::wav::probe_wav(&path).expect("probe bwf");
    let bext_info = info.bext.expect("bext metadata");
    assert_eq!(bext_info.description, "BWF Test Description");
    assert_eq!(bext_info.originator, "Shoal");
    assert_eq!(bext_info.originator_reference, "REF001");
    assert_eq!(bext_info.origination_date, "2026-12-30");
    assert_eq!(bext_info.origination_time, "12:34:56");
    assert_eq!(bext_info.time_reference, (1u64 << 32) | 0x1234_5678);
    let mut src = super::super::formats::wav::WavRawSource::open(&path).expect("open bwf");
    let mut out = Vec::new();
    src.read(&mut out, 2);
    assert_eq!(out.len(), 4);
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1);
    assert_eq!(report.tracks[0].format, "WAV");
    assert!(report.tracks[0].is_lossless());
    assert_eq!(report.tracks[0].sample_rate, 48_000);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wave64_reads_64bit_chunks_and_exact_pcm() {
    let guid_riff: [u8; 16] = [
        0x72, 0x69, 0x66, 0x66, 0x2e, 0x91, 0xcf, 0x11, 0xa5, 0xd6, 0x28, 0xdb, 0x04, 0xc1, 0x00,
        0x00,
    ];
    let guid_wave: [u8; 16] = [
        0x77, 0x61, 0x76, 0x65, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb,
        0x8a,
    ];
    let guid_fmt: [u8; 16] = [
        0x66, 0x6d, 0x74, 0x20, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb,
        0x8a,
    ];
    let guid_data: [u8; 16] = [
        0x64, 0x61, 0x74, 0x61, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb,
        0x8a,
    ];
    fn w64_chunk(out: &mut Vec<u8>, guid: &[u8; 16], payload: &[u8]) {
        out.extend_from_slice(guid);
        out.extend_from_slice(&(24u64 + payload.len() as u64).to_le_bytes());
        out.extend_from_slice(payload);
        while out.len() % 8 != 0 {
            out.push(0);
        }
    }
    let frames = [
        [1000i16, -1000i16],
        [2000, -2000],
        [3000, -3000],
        [4000, -4000],
    ];
    let fmt = wav_fmt_payload(1, 2, 192_000, 16, 16, 4, 0, false);
    let mut data = Vec::new();
    for frame in frames {
        data.extend_from_slice(&frame[0].to_le_bytes());
        data.extend_from_slice(&frame[1].to_le_bytes());
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&guid_riff);
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.extend_from_slice(&guid_wave);
    w64_chunk(&mut bytes, &guid_fmt, &fmt);
    w64_chunk(&mut bytes, &guid_data, &data);
    let total = bytes.len() as u64;
    bytes[16..24].copy_from_slice(&total.to_le_bytes());
    let path = write_temp_file("w64_test", "w64", &bytes);
    let info = crate::audio::formats::wav::probe_wav(&path).expect("probe w64");
    assert_eq!(info.sample_rate, 192_000);
    assert_eq!(info.channels, 2);
    assert_eq!(info.valid_bits, 16);
    assert!(info.is_lossless);
    let mut src = super::super::formats::wav::WavRawSource::open(&path).expect("open w64");
    assert_eq!(src.exact_bits(), Some(16));
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 4));
    let expected: Vec<i32> = frames
        .iter()
        .flat_map(|f| [(f[0] as i32) << 16, (f[1] as i32) << 16])
        .collect();
    assert_eq!(exact, expected);
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1);
    assert_eq!(report.tracks[0].format, "WAV");
    assert!(report.tracks[0].is_lossless());
    assert_eq!(report.tracks[0].sample_rate, 192_000);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wav_truncated_chunk_no_panic() {
    let valid = pcm16_wav_bytes(2, 48_000, &[[1, 2], [3, 4]]);
    // Every truncation point from the empty file through the complete data
    // chunk must fail cleanly (or succeed only at the complete valid length).
    for cut in [0usize, 1, 4, 8, 12, 20, 35, 40, valid.len() - 1] {
        let path = write_temp_file(
            &format!("wav_cut_{cut}"),
            "wav",
            &valid[..cut.min(valid.len())],
        );
        assert!(
            super::super::formats::wav::probe_wav(&path).is_err(),
            "truncated WAV ({cut} bytes) must be rejected"
        );
        assert!(super::super::formats::wav::WavRawSource::open(&path).is_err());
        let _ = std::fs::remove_file(&path);
    }
    // Data chunk claims more bytes than the file contains.
    let mut bad = valid.clone();
    let data_size_off = bad.len() - 8 - 8; // data header: 4 id + 4 size
    bad[data_size_off..data_size_off + 4].copy_from_slice(&9_999u32.to_le_bytes());
    let path = write_temp_file("wav_bad_data", "wav", &bad);
    assert!(super::super::formats::wav::probe_wav(&path).is_err());
    assert!(super::super::formats::wav::WavRawSource::open(&path).is_err());
    let _ = std::fs::remove_file(&path);
    // Missing fmt chunk.
    let fmt = wav_fmt_payload(1, 2, 48_000, 16, 16, 4, 0, false);
    let no_fmt = build_riff_wav(&[(*b"fmt ", fmt)]);
    let path = write_temp_file("wav_no_data", "wav", &no_fmt);
    assert!(super::super::formats::wav::probe_wav(&path).is_err());
    let _ = std::fs::remove_file(&path);
}

fn build_rf64_bytes(magic: &[u8; 4], frames: &[[i16; 2]], rate: u32) -> Vec<u8> {
    let fmt = wav_fmt_payload(1, 2, rate, 16, 16, 4, 0, false);
    let data_len = (frames.len() * 4) as u64;
    let ds64_len = 28u64;
    let total_len = 12 + 8 + ds64_len + 8 + fmt.len() as u64 + 8 + data_len;
    let mut ds64 = Vec::new();
    ds64.extend_from_slice(&total_len.to_le_bytes());
    ds64.extend_from_slice(&data_len.to_le_bytes());
    ds64.extend_from_slice(&(frames.len() as u64).to_le_bytes());
    ds64.extend_from_slice(&0u32.to_le_bytes());
    let mut bytes = Vec::new();
    bytes.extend_from_slice(magic);
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"ds64");
    bytes.extend_from_slice(&(ds64_len as u32).to_le_bytes());
    bytes.extend_from_slice(&ds64);
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&fmt);
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    for frame in frames {
        bytes.extend_from_slice(&frame[0].to_le_bytes());
        bytes.extend_from_slice(&frame[1].to_le_bytes());
    }
    bytes
}

#[test]
fn wav_rf64_and_bw64_extensions_scanned() {
    let frames = [[100i16, -100i16], [200, -200], [300, -300]];
    for (magic, ext, tag) in [
        (b"RF64", "rf64", "rf64_scan"),
        (b"BW64", "bw64", "bw64_scan"),
    ] {
        let bytes = build_rf64_bytes(magic, &frames, 96_000);
        let path = write_temp_file(tag, ext, &bytes);
        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1, "{ext} should be accepted");
        let track = &report.tracks[0];
        assert_eq!(track.format, "WAV");
        assert_eq!(track.sample_rate, 96_000);
        assert_eq!(track.channels, 2);
        assert_eq!(track.bit_depth, 16);
        assert!(track.is_lossless());
        assert!((track.duration - 3.0 / 96_000.0).abs() < 1e-9);
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn wav_32bit_exact_bypass_through_source_player() {
    let frames: [[i32; 2]; 5] = [
        [0x7FFF_FF01, -0x7FFF_FF01],
        [1, i32::MIN],
        [-1, 0x1234_5678],
        [0, -0x1234_5678],
        [99, -99],
    ];
    let fmt = wav_fmt_payload(1, 2, 192_000, 32, 32, 8, 0, false);
    let mut data = Vec::new();
    for frame in frames {
        for v in frame {
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    let path = write_temp_file(
        "wav32_bypass",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt), (*b"data", data)]),
    );
    let src = super::super::formats::wav::WavRawSource::open(&path).expect("open wav32");
    let mut player = SourcePlayer::new(Box::new(src), 192_000, EqSettings::default(), 0.0);
    assert_eq!(player.exact_bypass_possible(), Some(32));
    let mut out = [0i32; 8];
    let (w, _) = player
        .fill_exact_i32_into(&mut out, 4)
        .expect("wav exact bypass");
    assert_eq!(w, 4);
    let expected: Vec<i32> = frames[..4].iter().flat_map(|f| [f[0], f[1]]).collect();
    assert_eq!(&out[..], expected.as_slice());

    let mut eq_settings = AudioSettings::default();
    eq_settings.eq.enabled = true;
    eq_settings.eq.gains_db[8] = 3.0;
    let src = super::super::formats::wav::WavRawSource::open(&path).expect("reopen wav32");
    let player = SourcePlayer::with_audio(Box::new(src), 192_000, &eq_settings, 0.0);
    assert_eq!(player.exact_bypass_possible(), None);
    let _ = std::fs::remove_file(&path);
}
