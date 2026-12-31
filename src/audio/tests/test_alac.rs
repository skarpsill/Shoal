use super::*;

use super::test_wav::write_temp_file;
// --- ALAC in M4A/CAF: detection, 32-bit exact path, gapless ---------------

pub(super) fn alac_fixture_path(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/alac")
        .join(name)
}

pub(super) fn alac_fixture_raw(name: &str) -> Vec<u8> {
    std::fs::read(alac_fixture_path(&format!("{name}.raw"))).expect("read alac raw fixture")
}

pub(super) fn raw_s16_left(raw: &[u8]) -> Vec<i32> {
    raw.chunks_exact(2)
        .map(|c| (i16::from_le_bytes([c[0], c[1]]) as i32) << 16)
        .collect()
}

pub(super) fn raw_s32_left(raw: &[u8]) -> Vec<i32> {
    raw.chunks_exact(4)
        .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

struct TestBitWriter {
    bits: Vec<u8>,
}

impl TestBitWriter {
    fn new() -> Self {
        Self { bits: Vec::new() }
    }
    fn write(&mut self, value: u64, n: u32) {
        for i in (0..n).rev() {
            self.bits.push(((value >> i) & 1) as u8);
        }
    }
    fn finish(mut self) -> Vec<u8> {
        while self.bits.len() % 8 != 0 {
            self.bits.push(0);
        }
        let mut out = Vec::with_capacity(self.bits.len() / 8);
        for chunk in self.bits.chunks_exact(8) {
            let mut b = 0u8;
            for &bit in chunk {
                b = (b << 1) | bit;
            }
            out.push(b);
        }
        out
    }
}

fn alac_uncompressed_packet(samples: &[Vec<i64>], bits: u8) -> Vec<u8> {
    let channels = samples[0].len();
    let mut bw = TestBitWriter::new();
    bw.write(if channels == 2 { 1 } else { 0 }, 3); // CPE / SCE
    bw.write(0, 4); // element instance tag
    bw.write(0, 12); // unused header bits
    bw.write(0, 1); // not partial: frame_length equals packet frames
    bw.write(0, 2); // shift
    bw.write(1, 1); // uncompressed
    let mask = if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    };
    for frame in samples {
        for &value in frame {
            bw.write((value as u64) & mask, u32::from(bits));
        }
    }
    bw.finish()
}

fn caf_chunk(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    out.extend_from_slice(payload);
}

fn caf_varint(mut value: u64) -> Vec<u8> {
    let mut groups = vec![(value & 0x7f) as u8];
    value >>= 7;
    while value > 0 {
        groups.push((value & 0x7f) as u8);
        value >>= 7;
    }
    groups.reverse();
    let last = groups.len() - 1;
    for (i, b) in groups.iter_mut().enumerate() {
        if i != last {
            *b |= 0x80;
        }
    }
    groups
}

fn build_alac_caf(
    samples: &[Vec<i64>],
    bits: u8,
    rate: u32,
    priming: u32,
    remainder: u32,
    valid_frames: u64,
) -> Vec<u8> {
    let frames = samples.len();
    let channels = samples[0].len();
    let packet = alac_uncompressed_packet(samples, bits);
    let mut cookie = Vec::with_capacity(24);
    cookie.extend_from_slice(&(frames as u32).to_be_bytes());
    cookie.extend_from_slice(&[0, bits, 40, 10, 14, channels as u8]);
    cookie.extend_from_slice(&0u16.to_be_bytes());
    cookie.extend_from_slice(&(packet.len() as u32).to_be_bytes());
    cookie.extend_from_slice(&0u32.to_be_bytes());
    cookie.extend_from_slice(&rate.to_be_bytes());
    let mut kuki = Vec::new();
    kuki.extend_from_slice(&12u32.to_be_bytes());
    kuki.extend_from_slice(b"frma");
    kuki.extend_from_slice(b"alac");
    kuki.extend_from_slice(&36u32.to_be_bytes());
    kuki.extend_from_slice(b"alac");
    kuki.extend_from_slice(&0u32.to_be_bytes());
    kuki.extend_from_slice(&cookie);

    let mut desc = Vec::new();
    desc.extend_from_slice(&f64::from(rate).to_be_bytes());
    desc.extend_from_slice(b"alac");
    desc.extend_from_slice(&0u32.to_be_bytes());
    desc.extend_from_slice(&0u32.to_be_bytes());
    desc.extend_from_slice(&0u32.to_be_bytes());
    desc.extend_from_slice(&(channels as u32).to_be_bytes());
    desc.extend_from_slice(&0u32.to_be_bytes());

    let mut data = Vec::new();
    data.extend_from_slice(&0u32.to_be_bytes());
    data.extend_from_slice(&packet);

    let mut pakt = Vec::new();
    pakt.extend_from_slice(&1i64.to_be_bytes());
    pakt.extend_from_slice(&(valid_frames as i64).to_be_bytes());
    pakt.extend_from_slice(&(priming as i32).to_be_bytes());
    pakt.extend_from_slice(&(remainder as i32).to_be_bytes());
    pakt.extend_from_slice(&caf_varint(packet.len() as u64));
    pakt.extend_from_slice(&caf_varint(frames as u64));

    let mut file = Vec::new();
    file.extend_from_slice(b"caff");
    file.extend_from_slice(&1u16.to_be_bytes());
    file.extend_from_slice(&0u16.to_be_bytes());
    caf_chunk(&mut file, b"desc", &desc);
    caf_chunk(&mut file, b"kuki", &kuki);
    caf_chunk(&mut file, b"data", &data);
    caf_chunk(&mut file, b"pakt", &pakt);
    file
}

#[test]
fn alac_in_m4a_detected_as_lossless_alac() {
    let cases = [
        ("pcm16_48000_stereo.m4a", 16u8, 2u16, 1000u64),
        ("pcm24_48000_stereo.m4a", 24, 2, 400),
        ("pcm24_48000_5_1_alac.m4a", 24, 6, 300),
        ("pcm16_48000_stereo.caf", 16, 2, 1000),
    ];
    for (file, bits, channels, frames) in cases {
        let path = alac_fixture_path(file);
        let probe = probe_codec(&path).expect("probe container");
        assert!(probe.is_alac, "{file}: must detect ALAC");
        assert_eq!(probe.sample_rate, 48_000, "{file}");
        assert_eq!(probe.bits_per_sample, bits, "{file}");
        assert_eq!(probe.channels, channels, "{file}");
        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1, "{file}");
        let track = &report.tracks[0];
        assert_eq!(track.format, "ALAC", "{file}");
        assert!(track.is_lossless(), "{file}: ALAC must be lossless");
        assert_eq!(track.bit_depth, bits, "{file}");
        assert_eq!(track.channels as u16, channels, "{file}");
        assert_eq!(track.sample_rate, 48_000, "{file}");
        assert!(
            (track.duration - frames as f64 / 48_000.0).abs() < 1e-6,
            "{file}: duration {}",
            track.duration
        );
    }

    let aac_path = alac_fixture_path("aac_48000_stereo.m4a");
    let probe = probe_codec(&aac_path).expect("probe AAC");
    assert!(!probe.is_alac, "AAC must not be reported as ALAC");
    let report = crate::model::scan_path(&aac_path);
    assert_eq!(report.tracks.len(), 1);
    assert_eq!(report.tracks[0].format, "M4A");
    assert!(!report.tracks[0].is_lossless(), "AAC remains lossy");
}

#[test]
fn alac_16_20_24_32_sample_exact_i32() {
    // 16-bit ALAC M4A + sample-exact seek inside a 4096-frame packet.
    let path = alac_fixture_path("pcm16_48000_stereo.m4a");
    let raw = raw_s16_left(&alac_fixture_raw("pcm16_48000_stereo"));
    let frames = raw.len() / 2;
    let mut src = AlacRawSource::open(&path).expect("open alac16");
    assert_eq!(src.exact_bits(), Some(16));
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, frames + 8));
    assert_eq!(exact, raw, "16-bit ALAC sample-exact");
    src.seek(0.0);
    let mut f64_out = Vec::new();
    src.read(&mut f64_out, frames);
    for (got, exp) in f64_out.iter().zip(raw.iter()) {
        assert_eq!(*got, *exp as f64 / 2_147_483_648.0);
    }
    for target in [0usize, 1, 250, 999] {
        src.seek((target as f64 + 0.25) / 48_000.0);
        let mut out = Vec::new();
        assert!(src.read_exact_i32(&mut out, 10));
        let count = (frames - target).min(10);
        assert_eq!(
            out,
            raw[target * 2..target * 2 + count * 2],
            "seek {target}"
        );
    }

    // 24-bit ALAC M4A: low 8 bits are zero padding in the 32-bit container.
    let name = "pcm24_48000_stereo";
    let path = alac_fixture_path(&format!("{name}.m4a"));
    let raw32 = raw_s32_left(&alac_fixture_raw(name));
    let frames24 = raw32.len() / 2;
    let mut src = AlacRawSource::open(&path).expect("open alac24");
    assert_eq!(src.exact_bits(), Some(24));
    let mut exact24 = Vec::new();
    assert!(src.read_exact_i32(&mut exact24, frames24 + 8));
    assert_eq!(exact24, raw32, "24-bit ALAC sample-exact");
    let mut player = SourcePlayer::new(
        Box::new(AlacRawSource::open(&path).expect("reopen alac24")),
        48_000,
        EqSettings::default(),
        0.0,
    );
    assert_eq!(player.exact_bypass_possible(), Some(24));
    let mut bp = vec![0i32; 32];
    let (w, _) = player
        .fill_exact_i32_into(&mut bp, 16)
        .expect("alac bypass");
    assert_eq!(w, 16);
    assert_eq!(&bp[..32], &raw32[..32]);
    let mut eq_settings = AudioSettings::default();
    eq_settings.eq.enabled = true;
    eq_settings.eq.gains_db[8] = 3.0;
    let player = SourcePlayer::with_audio(
        Box::new(AlacRawSource::open(&path).expect("reopen alac24 eq")),
        48_000,
        &eq_settings,
        0.0,
    );
    assert_eq!(player.exact_bypass_possible(), None);

    // Synthetic 20-bit stereo CAF ALAC.
    let samples20: Vec<Vec<i64>> = (0..120)
        .map(|i| {
            vec![
                ((i * 7919) % (1 << 19)) as i64 - (1 << 18),
                -(((i * 3571) % (1 << 19)) as i64 - (1 << 18)),
            ]
        })
        .collect();
    let caf20 = build_alac_caf(&samples20, 20, 48_000, 0, 0, 120);
    let path20 = write_temp_file("alac20", "caf", &caf20);
    let probe20 = probe_codec(&path20).expect("probe 20-bit caf");
    assert!(probe20.is_alac);
    assert_eq!(probe20.bits_per_sample, 20);
    assert_eq!(probe20.channels, 2);
    let mut src20 = AlacRawSource::open(&path20).expect("open alac20");
    assert_eq!(src20.exact_bits(), Some(20));
    let mut exact20 = Vec::new();
    assert!(src20.read_exact_i32(&mut exact20, 130));
    let expected20: Vec<i32> = samples20
        .iter()
        .flat_map(|f| [(f[0] as i32) << 12, (f[1] as i32) << 12])
        .collect();
    assert_eq!(exact20, expected20, "20-bit ALAC sample-exact");
    let _ = std::fs::remove_file(&path20);

    // Synthetic 32-bit stereo CAF ALAC: all 32 bits must survive.
    let samples32: Vec<Vec<i64>> = (0..100)
        .map(|i| {
            vec![
                (0x7FFF_FF01i64 - (i as i64 * 13_579)) as i64,
                (-0x8000_0000i64 + (i as i64 * 9_173)) as i64,
            ]
        })
        .collect();
    let caf32 = build_alac_caf(&samples32, 32, 48_000, 0, 0, 100);
    let path32 = write_temp_file("alac32", "caf", &caf32);
    let probe32 = probe_codec(&path32).expect("probe 32-bit caf");
    assert!(probe32.is_alac);
    assert_eq!(probe32.bits_per_sample, 32);
    let mut src32 = AlacRawSource::open(&path32).expect("open alac32");
    assert_eq!(src32.exact_bits(), Some(32));
    let expected32: Vec<i32> = samples32
        .iter()
        .flat_map(|f| [f[0] as i32, f[1] as i32])
        .collect();
    let mut exact32 = Vec::new();
    assert!(src32.read_exact_i32(&mut exact32, 110));
    assert_eq!(exact32, expected32, "32-bit ALAC sample-exact");
    assert!(expected32.iter().any(|v| (v & 0xff) != 0));
    src32.seek(37.25 / 48_000.0);
    let mut tail32 = Vec::new();
    assert!(src32.read_exact_i32(&mut tail32, 8));
    assert_eq!(tail32, expected32[37 * 2..45 * 2]);
    src32.seek(0.0);
    let mut f64_32 = Vec::new();
    src32.read(&mut f64_32, 100);
    for (got, exp) in f64_32.iter().zip(expected32.iter()) {
        assert_eq!(*got, *exp as f64 / 2_147_483_648.0);
    }
    let _ = std::fs::remove_file(&path32);
}

#[test]
fn alac_m4a_gapless_metadata_trim() {
    let raw = raw_s16_left(&alac_fixture_raw("pcm16_48000_stereo"));
    for file in [
        "pcm16_48000_stereo_itunsmpb.m4a",
        "pcm16_48000_stereo_elst.m4a",
    ] {
        let path = alac_fixture_path(file);
        let probe = probe_codec(&path).expect("probe gapless m4a");
        assert!(probe.is_alac, "{file}");
        assert_eq!(probe.trim_start, 10, "{file}");
        assert_eq!(probe.valid_frames, Some(980), "{file}");
        assert!(
            (probe.duration - 980.0 / 48_000.0).abs() < 1e-9,
            "{file}: duration {}",
            probe.duration
        );
        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1, "{file}");
        assert!(
            (report.tracks[0].duration - 980.0 / 48_000.0).abs() < 1e-9,
            "{file}: scanned duration {}",
            report.tracks[0].duration
        );
        let mut src = AlacRawSource::open(&path).expect("open gapless m4a");
        let mut exact = Vec::new();
        assert!(src.read_exact_i32(&mut exact, 1200));
        assert_eq!(exact, raw[20..1980], "{file}: trimmed to valid frames");
        src.seek(100.25 / 48_000.0);
        let mut tail = Vec::new();
        assert!(src.read_exact_i32(&mut tail, 8));
        assert_eq!(
            tail,
            raw[(10 + 100) * 2..(10 + 108) * 2],
            "{file}: seek within valid frames"
        );
    }

    let path = alac_fixture_path("pcm16_48000_stereo_noelst.m4a");
    let probe = probe_codec(&path).expect("probe no metadata");
    assert!(probe.is_alac);
    assert_eq!(probe.trim_start, 0);
    assert_eq!(probe.valid_frames, None);
    assert!((probe.duration - 1000.0 / 48_000.0).abs() < 1e-9);
    let mut src = AlacRawSource::open(&path).expect("open no metadata");
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 1200));
    assert_eq!(exact, raw, "no gapless metadata must not trim");
}

#[test]
fn alac_mono_stereo_51() {
    let c = 0.707_106_781_186_547_5f64;
    let name = "pcm24_48000_5_1_alac";
    let path = alac_fixture_path(&format!("{name}.m4a"));
    let raw = raw_s32_left(&alac_fixture_raw(name));
    let frames = raw.len() / 6;
    let mut src = AlacRawSource::open(&path).expect("open alac 5.1");
    assert_eq!(src.exact_bits(), None);
    assert!(!src.read_exact_i32(&mut Vec::new(), 1));
    let mut out = Vec::new();
    src.read(&mut out, frames);
    assert_eq!(out.len(), frames * 2);
    let norm = |v: i32| v as f64 / 2_147_483_648.0;
    for f in 0..frames {
        let b = f * 6;
        let l = (norm(raw[b]) + c * norm(raw[b + 2]) + c * norm(raw[b + 4])).clamp(-1.0, 1.0);
        let r = (norm(raw[b + 1]) + c * norm(raw[b + 2]) + c * norm(raw[b + 5])).clamp(-1.0, 1.0);
        assert!(
            (out[f * 2] - l).abs() < 1e-12,
            "5.1 L frame {f}: got {} exp {l}",
            out[f * 2]
        );
        assert!(
            (out[f * 2 + 1] - r).abs() < 1e-12,
            "5.1 R frame {f}: got {} exp {r}",
            out[f * 2 + 1]
        );
    }

    // Synthetic mono CAF ALAC: mono is duplicated to stereo and sample-exact.
    let mono: Vec<Vec<i64>> = (0..64).map(|i| vec![(i * 200 - 6400) as i64]).collect();
    let caf = build_alac_caf(&mono, 16, 44_100, 0, 0, 64);
    let mono_path = write_temp_file("alac_mono", "caf", &caf);
    let probe = probe_codec(&mono_path).expect("probe mono alac");
    assert!(probe.is_alac);
    assert_eq!(probe.channels, 1);
    let report = crate::model::scan_path(&mono_path);
    assert_eq!(report.tracks.len(), 1);
    assert_eq!(report.tracks[0].channels, 1);
    assert_eq!(report.tracks[0].format, "ALAC");
    assert!(report.tracks[0].is_lossless());
    let mut src = AlacRawSource::open(&mono_path).expect("open mono alac");
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 64));
    let expected: Vec<i32> = mono
        .iter()
        .flat_map(|f| {
            let l = (f[0] as i32) << 16;
            [l, l]
        })
        .collect();
    assert_eq!(exact, expected);
    let _ = std::fs::remove_file(&mono_path);
}

#[test]
fn alac_gapless_trim_and_seek() {
    // CAF packet table: 18 encoded frames = 5 priming + 10 valid + 3 remainder.
    let samples: Vec<Vec<i64>> = (0..18).map(|i| vec![i * 100, -i * 100]).collect();
    let caf = build_alac_caf(&samples, 16, 48_000, 5, 3, 10);
    let path = write_temp_file("alac_gapless", "caf", &caf);
    let probe = probe_codec(&path).expect("probe gapless");
    assert!(probe.is_alac);
    assert_eq!(probe.trim_start, 5);
    assert_eq!(probe.valid_frames, Some(10));
    assert!((probe.duration - 10.0 / 48_000.0).abs() < 1e-9);
    let mut src = AlacRawSource::open(&path).expect("open gapless");
    assert!((src.duration() - 10.0 / 48_000.0).abs() < 1e-9);
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 100));
    let expected: Vec<i32> = samples[5..15]
        .iter()
        .flat_map(|f| [(f[0] as i32) << 16, (f[1] as i32) << 16])
        .collect();
    assert_eq!(exact, expected, "priming/remainder must be trimmed");
    // Seek within the valid region: frame 2 => absolute encoded frame 7.
    src.seek(2.25 / 48_000.0);
    let mut tail = Vec::new();
    assert!(src.read_exact_i32(&mut tail, 100));
    let expected_tail: Vec<i32> = samples[7..15]
        .iter()
        .flat_map(|f| [(f[0] as i32) << 16, (f[1] as i32) << 16])
        .collect();
    assert_eq!(tail, expected_tail, "gapless seek");
    src.seek(9.25 / 48_000.0);
    let mut last = Vec::new();
    assert!(src.read_exact_i32(&mut last, 10));
    let last_frame = &samples[14];
    assert_eq!(
        last,
        vec![(last_frame[0] as i32) << 16, (last_frame[1] as i32) << 16]
    );
    let _ = std::fs::remove_file(&path);

    // iTunSMPB field parser (MP4 freeform layout).
    let mut ctx = Vec::new();
    ctx.extend_from_slice(b"iTunSMPB");
    ctx.extend_from_slice(&[0u8; 6]);
    ctx.extend_from_slice(b"data");
    ctx.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 0]);
    ctx.extend_from_slice(
        b" 00000000 00000005 00000003 000000000000000A 00000000 00000000 00000000 0000000000000000",
    );
    let parsed = parse_itunsmpb_context(&ctx).expect("parse iTunSMPB");
    assert_eq!(parsed.delay, 5);
    assert_eq!(parsed.padding, 3);
    assert_eq!(parsed.valid_frames, 10);
    assert!(parse_itunsmpb_context(b"iTunSMPB garbage").is_none());
}
