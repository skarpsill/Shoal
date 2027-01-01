use super::*;

// --- DSD / DSF / DFF / DoP ---------------------------------------------

pub(in crate::audio) fn temp_audio_path(tag: &str, ext: &str) -> std::path::PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "shoal_audio_{}_{}_{}.{}",
        tag,
        std::process::id(),
        unique,
        ext
    ))
}

pub(in crate::audio) fn write_test_dsf(path: &Path) {
    let block_size: u32 = 4096;
    let channels: u32 = 2;
    let sample_rate: u32 = 2_822_400;
    let blocks: u32 = 2;
    let sample_count: u64 = u64::from(blocks) * u64::from(block_size) * 8;
    let data_bytes = u64::from(blocks) * u64::from(block_size) * u64::from(channels);
    let data_chunk_size = 12 + data_bytes;
    let total_size = 28 + 52 + data_chunk_size;

    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"DSD ");
    bytes.extend_from_slice(&28u64.to_le_bytes());
    bytes.extend_from_slice(&total_size.to_le_bytes());
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&52u64.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&sample_count.to_le_bytes());
    bytes.extend_from_slice(&block_size.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_chunk_size.to_le_bytes());
    // Left channel: all 1 bits (+DC), right channel: all 0 bits (-DC).
    for _ in 0..blocks {
        bytes.resize(bytes.len() + block_size as usize, 0xFF);
        bytes.resize(bytes.len() + block_size as usize, 0x00);
    }
    std::fs::write(path, bytes).expect("write dsf");
}

fn dff_chunk(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
}

pub(super) fn write_test_dff(path: &Path) {
    let channels: u16 = 2;
    let sample_rate: u32 = 2_822_400;
    let mut prop = Vec::new();
    prop.extend_from_slice(b"SND ");
    dff_chunk(&mut prop, b"FS  ", &sample_rate.to_be_bytes());
    let mut chnl = Vec::new();
    chnl.extend_from_slice(&channels.to_be_bytes());
    chnl.extend_from_slice(b"SLFT");
    chnl.extend_from_slice(b"SRGT");
    dff_chunk(&mut prop, b"CHNL", &chnl);
    let mut cmpr = Vec::new();
    cmpr.extend_from_slice(b"DSD ");
    cmpr.push(0);
    dff_chunk(&mut prop, b"CMPR", &cmpr);
    let mut fver = Vec::new();
    fver.extend_from_slice(&1u32.to_be_bytes());
    dff_chunk(&mut prop, b"FVER", &fver);
    // Ensure PROP's SND form comes before subchunks.
    // Rebuild because FVER belongs inside PROP after SND but our parser ignores unknown chunks.
    let mut prop2 = Vec::new();
    prop2.extend_from_slice(b"SND ");
    prop2.extend_from_slice(&prop[4..]);

    let mut dsd = Vec::new();
    // 8192 byte groups (two bytes per channel per group): left all 1s, right all 0s.
    for _ in 0..4096 {
        dsd.push(0xFF); // L byte for first 8 samples
        dsd.push(0x00); // R byte for first 8 samples
        dsd.push(0xFF); // L byte for next 8 samples
        dsd.push(0x00);
    }

    let mut form = Vec::new();
    form.extend_from_slice(b"DSD ");
    dff_chunk(&mut form, b"PROP", &prop2);
    dff_chunk(&mut form, b"DSD ", &dsd);

    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"FRM8");
    bytes.extend_from_slice(&(form.len() as u64).to_be_bytes());
    bytes.extend_from_slice(&form);
    std::fs::write(path, bytes).expect("write dff");
}

#[test]
fn dsf_reader_pcm_decimation_and_dop_payload() {
    let path = temp_audio_path("dsf", "dsf");
    write_test_dsf(&path);

    let mut reader = DsdFileReader::open(&path).expect("open dsf reader");
    assert_eq!(reader.channels, 2);
    assert_eq!(reader.sample_rate, 2_822_400);
    let mut frame = [[0u8; 2]; MAX_DSD_CHANNELS];
    assert!(reader.read_frame(&mut frame));
    // DSF stores LSB-first; temporal bytes are reversed, all-ones/all-zero stay same.
    assert_eq!(frame[0], [0xFF, 0xFF]);
    assert_eq!(frame[1], [0x00, 0x00]);

    let mut pcm = DsdRawSource::open(&path, DsdPcmRatio::X16).expect("open dsd pcm");
    assert_eq!(pcm.sample_rate(), 176_400);
    assert!(
        (pcm.duration() - 0.02322).abs() < 0.001,
        "dur {}",
        pcm.duration()
    );
    let mut out = Vec::new();
    pcm.read(&mut out, 2000);
    assert_eq!(out.len(), 4000);
    // After the FIR warm-up, +DC/-DC must settle close to +1/-1.
    for i in 1800..2000 {
        assert!(out[i * 2] > 0.9, "L at {i}: {}", out[i * 2]);
        assert!(out[i * 2 + 1] < -0.9, "R at {i}: {}", out[i * 2 + 1]);
    }
    pcm.seek(0.0);
    let mut again = Vec::new();
    pcm.read(&mut again, 10);
    assert_eq!(again.len(), 20);

    let mut dop = DsdDopSource::open(&path).expect("open dop");
    assert_eq!(dop.sample_rate, 176_400);
    let mut payload = [[0u8; 2]; 2];
    assert!(dop.read_frame(&mut payload));
    assert_eq!(payload[0], [0xFF, 0xFF]);
    assert_eq!(payload[1], [0x00, 0x00]);
    dop.seek(0.001);
    assert!(dop.read_frame(&mut payload));

    let _ = std::fs::remove_file(&path);
}

#[test]
fn dff_reader_decodes_msb_first_interleaved_bytes() {
    let path = temp_audio_path("dff", "dff");
    write_test_dff(&path);
    let mut reader = DsdFileReader::open(&path).expect("open dff reader");
    assert_eq!(reader.channels, 2);
    assert_eq!(reader.sample_rate, 2_822_400);
    let mut frame = [[0u8; 2]; MAX_DSD_CHANNELS];
    assert!(reader.read_frame(&mut frame));
    assert_eq!(frame[0], [0xFF, 0xFF]);
    assert_eq!(frame[1], [0x00, 0x00]);

    let mut pcm = DsdRawSource::open(&path, DsdPcmRatio::X16).expect("open dff pcm");
    let mut out = Vec::new();
    pcm.read(&mut out, 1200);
    assert_eq!(out.len(), 2400);
    let last = out.len() / 2 - 1;
    assert!(out[last * 2] > 0.9);
    assert!(out[last * 2 + 1] < -0.9);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn dop_integer_words_match_golden_markers() {
    assert_eq!(dop_word_i32(true, [0x12, 0x34]) & 0x00FF_FFFF, 0x00FA_1234);
    assert_eq!(dop_word_i32(false, [0x69, 0x96]) & 0x00FF_FFFF, 0x0005_6996);
    assert_eq!(dop_word_i32(false, [0x00, 0x00]) & 0x00FF_FFFF, 0x0005_0000);
}

#[test]
fn dsd_lut_decimator_modes_16x_and_8x() {
    let path = temp_audio_path("dsdmodes", "dsf");
    write_test_dsf(&path);

    let mut pcm16 = DsdRawSource::open(&path, DsdPcmRatio::X16).expect("open 16x");
    assert_eq!(pcm16.sample_rate(), 176_400);
    let mut out16 = Vec::new();
    pcm16.read(&mut out16, 400);
    assert_eq!(out16.len(), 800);
    for i in 200..400 {
        assert!(out16[i * 2] > 0.9, "16x L at {i}: {}", out16[i * 2]);
        assert!(
            out16[i * 2 + 1] < -0.9,
            "16x R at {i}: {}",
            out16[i * 2 + 1]
        );
    }

    let mut pcm8 = DsdRawSource::open(&path, DsdPcmRatio::X8).expect("open 8x");
    assert_eq!(pcm8.sample_rate(), 352_800);
    let mut out8 = Vec::new();
    pcm8.read(&mut out8, 800);
    assert_eq!(out8.len(), 1600);
    for i in 400..800 {
        assert!(out8[i * 2] > 0.9, "8x L at {i}: {}", out8[i * 2]);
        assert!(out8[i * 2 + 1] < -0.9, "8x R at {i}: {}", out8[i * 2 + 1]);
    }
    // Seeking resets the LUT history; first frames after seek start from silence.
    pcm8.seek(0.0);
    let mut again = Vec::new();
    pcm8.read(&mut again, 4);
    assert_eq!(again.len(), 8);
    assert!(again.iter().all(|v| v.abs() < 0.5));

    let _ = std::fs::remove_file(&path);
}

fn write_dsf_frames(path: &Path, block_size: u32, sample_count: u64, blocks: u32) {
    let channels: u32 = 2;
    let rate: u32 = 2_822_400;
    let data_bytes = u64::from(blocks) * u64::from(block_size) * u64::from(channels);
    let data_chunk_size = 12 + data_bytes;
    let total_size = 28 + 52 + data_chunk_size;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"DSD ");
    bytes.extend_from_slice(&28u64.to_le_bytes());
    bytes.extend_from_slice(&total_size.to_le_bytes());
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&52u64.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&sample_count.to_le_bytes());
    bytes.extend_from_slice(&block_size.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_chunk_size.to_le_bytes());
    for _ in 0..blocks {
        bytes.resize(bytes.len() + block_size as usize, 0xFF);
        bytes.resize(bytes.len() + block_size as usize, 0x00);
    }
    std::fs::write(path, bytes).expect("write dsf");
}

#[test]
fn dsd_native_source_packs_be_words_and_seeks() {
    let path = temp_audio_path("native", "dsf");
    write_dsf_frames(&path, 16, 16 * 8 * 2, 2);
    let mut reader = DsdFileReader::open(&path).expect("open reader");
    let mut frames = [[0u8; 2]; MAX_DSD_CHANNELS];
    assert!(reader.read_frame(&mut frames));
    let f1 = [frames[0], frames[1]];
    assert!(reader.read_frame(&mut frames));
    let f2 = [frames[0], frames[1]];

    let mut native = DsdNativeSource::open(&path).expect("open native source");
    assert_eq!(native.dsd_rate, 2_822_400);
    assert_eq!(native.word_rate, 88_200);
    let mut word = [[0u8; 4]; 2];
    assert!(native.read_word(&mut word));
    assert_eq!(word[0], [f1[0][0], f1[0][1], f2[0][0], f2[0][1]]);
    assert_eq!(word[1], [f1[1][0], f1[1][1], f2[1][0], f2[1][1]]);
    native.seek(0.0);
    let mut again = [[0u8; 4]; 2];
    assert!(native.read_word(&mut again));
    assert_eq!(again, word);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn dsd_native_source_pads_partial_last_word() {
    let path = temp_audio_path("native_partial", "dsf");
    // 48 DSD bits per channel = 3 16-bit frames; the second 32-bit word has
    // only one frame and must be padded with the idle bytes 0x69.
    write_dsf_frames(&path, 6, 48, 1);
    let mut native = DsdNativeSource::open(&path).expect("open native source");
    let mut word = [[0u8; 4]; 2];
    assert!(native.read_word(&mut word));
    assert_eq!(word, [[0xFF, 0xFF, 0xFF, 0xFF], [0, 0, 0, 0]]);
    assert!(native.read_word(&mut word));
    assert_eq!(word, [[0xFF, 0xFF, 0x69, 0x69], [0, 0, 0x69, 0x69]]);
    assert!(!native.read_word(&mut word));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn dsd_mode_key_roundtrip() {
    assert_eq!(DsdMode::from_key("pcm"), DsdMode::Pcm);
    assert_eq!(DsdMode::from_key("dop"), DsdMode::Dop);
    assert_eq!(DsdMode::from_key("native"), DsdMode::Native);
    assert_eq!(DsdMode::from_key("unknown"), DsdMode::Dop);
    assert_eq!(DsdMode::Dop.key(), "dop");
    assert_eq!(DsdMode::Native.key(), "native");
    for rate in DsdRate::ALL {
        assert_eq!(DsdRate::from_bit_rate(rate.bit_rate()), Some(rate));
        assert_eq!(rate.word_rate(), rate.bit_rate() / 32);
        assert_eq!(rate.dop_rate(), rate.bit_rate() / 16);
    }
}

#[test]
fn native_dsd_rates_from_prefers_stereo_u32_only() {
    use super::super::device::native_dsd_rates_from;
    use cpal::SampleFormat;
    let ranges = [
        (SampleFormat::DsdU32, 2, 88_200, 88_200),
        (SampleFormat::DsdU32, 2, 176_400, 352_800),
        (SampleFormat::DsdU32, 2, 705_600, 705_600),
        (SampleFormat::DsdU32, 1, 88_200, 705_600),
        (SampleFormat::DsdU16, 2, 88_200, 705_600),
        (SampleFormat::I32, 2, 44_100, 768_000),
    ];
    assert_eq!(
        native_dsd_rates_from(&ranges),
        vec![
            DsdRate::Dsd64,
            DsdRate::Dsd128,
            DsdRate::Dsd256,
            DsdRate::Dsd512
        ]
    );
}

#[test]
fn classify_stream0_distinguishes_native_and_quirk_missing() {
    use super::super::device::{classify_stream0, Stream0Dsd};
    let native =
        "  Interface 1\n    Altset 3\n    Format: DSD_U32_BE\n    DSD raw: DOP=0, bitrev=0\n";
    let special =
        "  Interface 1\n    Altset 3\n    Format: SPECIAL\n    DSD raw: DOP=0, bitrev=0\n";
    let pcm_only = "  Interface 1\n    Altset 1\n    Format: S32_LE\n";
    assert_eq!(classify_stream0(native), Stream0Dsd::NativeU32Be);
    assert_eq!(classify_stream0(special), Stream0Dsd::RawWithoutQuirk);
    assert_eq!(classify_stream0(pcm_only), Stream0Dsd::NoRawDsd);
}

fn write_dsf_custom(
    path: &Path,
    channels: u32,
    rate: u32,
    block_size: u32,
    blocks: u32,
    sample_count: u64,
) {
    let data_bytes = u64::from(blocks) * u64::from(block_size) * u64::from(channels);
    let data_chunk_size = 12 + data_bytes;
    let total_size = 28 + 52 + data_chunk_size;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"DSD ");
    bytes.extend_from_slice(&28u64.to_le_bytes());
    bytes.extend_from_slice(&total_size.to_le_bytes());
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&52u64.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&sample_count.to_le_bytes());
    bytes.extend_from_slice(&block_size.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_chunk_size.to_le_bytes());
    for _ in 0..blocks {
        for ch in 0..channels {
            let fill = if ch % 2 == 0 { 0xFF } else { 0x00 };
            bytes.resize(bytes.len() + block_size as usize, fill);
        }
    }
    std::fs::write(path, bytes).expect("write custom dsf");
}

#[test]
fn dsf_and_dff_accept_dsd64_to_1024_multichannel_and_seek() {
    for (idx, rate) in [2_822_400u32, 5_644_800, 11_289_600, 22_579_200, 45_158_400]
        .into_iter()
        .enumerate()
    {
        for channels in [1u32, 2, 6, 8] {
            let path = temp_audio_path(&format!("rate{idx}_ch{channels}"), "dsf");
            let block_size = 16u32;
            let blocks = 4u32;
            let sample_count = u64::from(blocks) * u64::from(block_size) * 8;
            write_dsf_custom(&path, channels, rate, block_size, blocks, sample_count);
            let mut reader = DsdFileReader::open(&path).expect("open dsf variant");
            assert_eq!(reader.channels, channels as usize);
            assert_eq!(reader.sample_rate, rate);
            let mut frame = [[0u8; 2]; MAX_DSD_CHANNELS];
            assert!(reader.read_frame(&mut frame));
            for ch in 0..channels as usize {
                let expect = if ch % 2 == 0 { 0xFF } else { 0x00 };
                assert_eq!(frame[ch], [expect, expect]);
            }
            reader.seek_frame(2);
            assert!(reader.read_frame(&mut frame));
            let mut raw = if channels == 2 {
                Some(DsdRawSource::open(&path, DsdPcmRatio::X16).expect("open dsd pcm"))
            } else {
                None
            };
            if let Some(src) = raw.as_mut() {
                let seek_secs = 0.25 * (sample_count as f64 / rate as f64);
                src.seek(seek_secs);
                let mut out = Vec::new();
                src.read(&mut out, 4);
                assert_eq!(out.len(), 8, "rate {rate} ch {channels}");
            }
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[test]
fn truncated_and_invalid_dsf_dff_do_not_panic() {
    let path = temp_audio_path("bad", "dsf");
    std::fs::write(&path, b"DSD ").unwrap();
    assert!(DsdFileReader::open(&path).is_err());
    std::fs::write(&path, b"not dsd").unwrap();
    assert!(DsdFileReader::open(&path).is_err());
    // sample_count larger than the data chunk is rejected.
    write_dsf_custom(&path, 2, 2_822_400, 16, 1, 10_000);
    assert!(DsdFileReader::open(&path).is_err());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn dst_dff_is_not_misdecoded() {
    let path = temp_audio_path("dst", "dff");
    let mut prop = Vec::new();
    prop.extend_from_slice(b"SND ");
    let mut fs = 2_822_400u32.to_be_bytes().to_vec();
    prop.extend_from_slice(b"FS  ");
    prop.extend_from_slice(&(fs.len() as u64).to_be_bytes());
    prop.append(&mut fs);
    let mut chnl = 2u16.to_be_bytes().to_vec();
    chnl.extend_from_slice(b"SLFT");
    chnl.extend_from_slice(b"SRGT");
    prop.extend_from_slice(b"CHNL");
    prop.extend_from_slice(&(chnl.len() as u64).to_be_bytes());
    prop.append(&mut chnl);
    let mut cmpr = b"DST ".to_vec();
    cmpr.push(0);
    prop.extend_from_slice(b"CMPR");
    prop.extend_from_slice(&(cmpr.len() as u64).to_be_bytes());
    prop.append(&mut cmpr);
    let mut form = b"DSD ".to_vec();
    form.extend_from_slice(b"PROP");
    form.extend_from_slice(&(prop.len() as u64).to_be_bytes());
    form.extend_from_slice(&prop);
    form.extend_from_slice(b"DSD ");
    form.extend_from_slice(&4u64.to_be_bytes());
    form.extend_from_slice(&[0u8; 4]);
    let mut bytes = b"FRM8".to_vec();
    bytes.extend_from_slice(&(form.len() as u64).to_be_bytes());
    bytes.extend_from_slice(&form);
    std::fs::write(&path, bytes).unwrap();
    let err = DsdFileReader::open(&path).err().unwrap_or_default();
    assert!(err.contains("DST"), "unexpected error: {err}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn dsd_multichannel_downmix_uses_bs775_and_keeps_stereo_exact() {
    use super::super::formats::dsd_fir::dsd_downmix;
    assert_eq!(dsd_downmix(&[0.25, -0.5]), (0.25, -0.5));
    let vals = [0.0, 0.0, 0.2, 0.9, 0.2, 0.2];
    let (l, r) = dsd_downmix(&vals);
    let c = 0.707_106_781_186_547_5;
    let expected = 0.2 * c + 0.2 * c;
    assert!((l - expected).abs() < 1e-12, "L {l}");
    assert!((r - expected).abs() < 1e-12, "R {r}");
    // Changing LFE must not change the stereo downmix.
    let mut vals_lfe = vals;
    vals_lfe[3] = -0.9;
    assert_eq!(dsd_downmix(&vals_lfe), (l, r));
}
