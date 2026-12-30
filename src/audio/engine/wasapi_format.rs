use crate::audio::OutputBitDepth;
use cpal::SampleFormat;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    Pcm32,
    Valid24,
    Packed24,
    Pcm16,
    Float,
}

impl Format {
    pub fn candidates(depth: OutputBitDepth, dop: bool) -> &'static [Self] {
        use Format::*;
        if dop {
            return &[Valid24, Packed24];
        }
        match depth {
            OutputBitDepth::Auto => &[Pcm32, Valid24, Packed24, Float, Pcm16],
            OutputBitDepth::Bits16 => &[Pcm16],
            OutputBitDepth::Bits24 => &[Valid24, Packed24],
            OutputBitDepth::Bits32 => &[Pcm32],
            OutputBitDepth::Float32 => &[Float],
        }
    }
    pub fn sample(self) -> SampleFormat {
        match self {
            Self::Pcm32 => SampleFormat::I32,
            Self::Valid24 | Self::Packed24 => SampleFormat::I24,
            Self::Pcm16 => SampleFormat::I16,
            Self::Float => SampleFormat::F32,
        }
    }
    pub fn bytes(self) -> usize {
        match self {
            Self::Packed24 => 3,
            Self::Pcm16 => 2,
            _ => 4,
        }
    }
    // PCM and DoP renderers both provide left-justified i32 samples.
    pub fn pack(self, samples: &[i32], data: &mut [u8]) {
        let bytes = self.bytes();
        for (word, out) in samples.iter().zip(data.chunks_exact_mut(bytes)) {
            out.copy_from_slice(&word.to_le_bytes()[4 - bytes..]);
            if self == Self::Valid24 {
                out[0] = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Format::*;
    #[test]
    fn wasapi_depth_and_dop() {
        assert_eq!(
            Format::candidates(OutputBitDepth::Bits24, false),
            &[Valid24, Packed24]
        );
        assert_eq!(
            Format::candidates(OutputBitDepth::Float32, true),
            &[Valid24, Packed24]
        );
        assert_eq!(Format::candidates(OutputBitDepth::Auto, false)[0], Pcm32);
        assert_eq!(Valid24.sample(), SampleFormat::I24);
    }
    #[test]
    fn wasapi_dop_candidates_are_24bit_only() {
        for depth in [
            OutputBitDepth::Auto,
            OutputBitDepth::Bits16,
            OutputBitDepth::Bits24,
            OutputBitDepth::Bits32,
            OutputBitDepth::Float32,
        ] {
            assert_eq!(Format::candidates(depth, true), &[Valid24, Packed24]);
        }
    }
    #[test]
    fn wasapi_payload_alignment() {
        let words = [0x05123400u32 as i32, 0xfa987600u32 as i32];
        let mut out = [0; 8];
        Packed24.pack(&words, &mut out[..6]);
        assert_eq!(&out[..6], &[0x34, 0x12, 5, 0x76, 0x98, 0xfa]);
        Valid24.pack(&words, &mut out);
        assert_eq!(out, [0, 0x34, 0x12, 5, 0, 0x76, 0x98, 0xfa]);
        Pcm16.pack(&[i32::MIN, i32::MAX], &mut out[..4]);
        assert_eq!(&out[..4], &[0, 128, 255, 127]);
    }
    #[test]
    fn wasapi_dop_payload_packing() {
        use crate::audio::dop::dop_word_i32;
        // The DoP renderer's i32 sample type shifts low-aligned DoP words left
        // by 8 bits, matching Format::pack's left-justified contract.
        let frames = [
            dop_word_i32(false, [0x12, 0x34]) << 8,
            dop_word_i32(true, [0xAB, 0xCD]) << 8,
        ];
        let mut valid = [0xEE; 8];
        Valid24.pack(&frames, &mut valid);
        assert_eq!(valid, [0, 0x34, 0x12, 0x05, 0, 0xCD, 0xAB, 0xFA]);
        let mut packed = [0xEE; 6];
        Packed24.pack(&frames, &mut packed);
        assert_eq!(packed, [0x34, 0x12, 0x05, 0xCD, 0xAB, 0xFA]);
    }
    #[test]
    fn wasapi_dop_word_0005abcd_exact_bytes() {
        let frame = 0x05AB_CD00i32; // left-justified 24-bit DoP word 0x0005ABCD
        let mut valid = [0xEE; 4];
        Valid24.pack(&[frame], &mut valid);
        assert_eq!(valid, [0x00, 0xCD, 0xAB, 0x05]);
        let mut packed = [0xEE; 3];
        Packed24.pack(&[frame], &mut packed);
        assert_eq!(packed, [0xCD, 0xAB, 0x05]);
        // Pcm32 is never a DoP candidate even though it is 24-bit-capable.
        for depth in [
            OutputBitDepth::Auto,
            OutputBitDepth::Bits24,
            OutputBitDepth::Bits32,
            OutputBitDepth::Float32,
        ] {
            assert!(!Format::candidates(depth, true).contains(&Pcm32));
        }
    }
}
