//! Bounded view over an existing `RawSource` for CUE-sheet virtual tracks.

use super::{Md5Status, RawSource};

pub(crate) struct SegmentRawSource {
    inner: Box<dyn RawSource>,
    sample_rate: u32,
    start_secs: f64,
    total_frames: u64,
    remaining_frames: u64,
}

impl SegmentRawSource {
    pub(crate) fn new(
        mut inner: Box<dyn RawSource>,
        start_secs: f64,
        duration_secs: f64,
    ) -> Result<Self, String> {
        let sample_rate = inner.sample_rate().max(1);
        let full_duration = inner.duration();
        let start = if start_secs.is_finite() {
            start_secs.max(0.0)
        } else {
            0.0
        };
        if full_duration.is_finite() && full_duration > 0.0 && start >= full_duration {
            return Err("Сегмент CUE начинается за пределами файла".into());
        }
        let available = if full_duration.is_finite() && full_duration > 0.0 {
            (full_duration - start).max(0.0)
        } else {
            f64::INFINITY
        };
        let duration = if duration_secs.is_finite() && duration_secs > 0.0 {
            duration_secs.min(available)
        } else {
            available
        };
        if !duration.is_finite() || duration <= 0.0 {
            return Err("Некорректная длина сегмента CUE".into());
        }
        let total_frames = (duration * sample_rate as f64).round().max(1.0) as u64;
        if start > 0.0 {
            inner.seek(start);
        }
        Ok(Self {
            inner,
            sample_rate,
            start_secs: start,
            total_frames,
            remaining_frames: total_frames,
        })
    }
}

impl RawSource for SegmentRawSource {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn duration(&self) -> f64 {
        self.total_frames as f64 / self.sample_rate as f64
    }

    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        if self.remaining_frames == 0 || wanted_frames == 0 {
            return;
        }
        let want = (wanted_frames as u64).min(self.remaining_frames) as usize;
        if want == 0 {
            return;
        }
        let before = out.len() / 2;
        self.inner.read(out, want);
        let got = (out.len() / 2).saturating_sub(before) as u64;
        self.remaining_frames = self.remaining_frames.saturating_sub(got);
    }

    fn waiting_for_storage(&self) -> bool {
        self.inner.waiting_for_storage()
    }

    fn pending(&self) -> bool {
        self.inner.pending()
    }

    fn decode_error(&self) -> Option<String> {
        self.inner.decode_error()
    }

    fn read_exact_i32(&mut self, out: &mut Vec<i32>, wanted_frames: usize) -> bool {
        if self.remaining_frames == 0 || wanted_frames == 0 {
            return true;
        }
        let want = (wanted_frames as u64).min(self.remaining_frames) as usize;
        let before = out.len() / 2;
        if !self.inner.read_exact_i32(out, want) {
            out.truncate(before * 2);
            return false;
        }
        let got = (out.len() / 2).saturating_sub(before) as u64;
        self.remaining_frames = self.remaining_frames.saturating_sub(got);
        true
    }

    fn exact_bits(&self) -> Option<u8> {
        self.inner.exact_bits()
    }

    fn md5_status(&self) -> Md5Status {
        self.inner.md5_status()
    }

    fn seek(&mut self, secs: f64) {
        let rel = if secs.is_finite() {
            secs.clamp(0.0, self.duration())
        } else {
            0.0
        };
        let offset = (rel * self.sample_rate as f64).floor() as u64;
        self.remaining_frames = self.total_frames.saturating_sub(offset);
        self.inner.seek(self.start_secs + rel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RampSource {
        sr: u32,
        frames: u64,
        pos: u64,
    }

    impl RawSource for RampSource {
        fn sample_rate(&self) -> u32 {
            self.sr
        }
        fn duration(&self) -> f64 {
            self.frames as f64 / self.sr as f64
        }
        fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
            let n = (wanted_frames as u64).min(self.frames.saturating_sub(self.pos)) as usize;
            for _ in 0..n {
                let v = self.pos as f64 / self.frames as f64;
                out.push(v);
                out.push(v);
                self.pos += 1;
            }
        }
        fn read_exact_i32(&mut self, out: &mut Vec<i32>, wanted_frames: usize) -> bool {
            let n = (wanted_frames as u64).min(self.frames.saturating_sub(self.pos)) as usize;
            for _ in 0..n {
                let v = (self.pos as i32).saturating_mul(100);
                out.push(v);
                out.push(v);
                self.pos += 1;
            }
            true
        }
        fn exact_bits(&self) -> Option<u8> {
            Some(16)
        }
        fn seek(&mut self, secs: f64) {
            let frame = (secs * self.sr as f64).floor() as u64;
            self.pos = frame.min(self.frames);
        }
    }

    #[test]
    fn segment_reads_only_its_slice_and_seeks_relative() {
        let inner = Box::new(RampSource {
            sr: 100,
            frames: 1000,
            pos: 0,
        });
        let mut seg = SegmentRawSource::new(inner, 2.0, 3.0).unwrap();
        assert!((seg.duration() - 3.0).abs() < 1e-9);
        let mut out = Vec::new();
        seg.read(&mut out, 2_000);
        assert_eq!(out.len(), 600);
        assert!((out[0] - 0.2).abs() < 1e-9);
        assert!((out[598] - 0.499).abs() < 1e-9);
        assert!((out[599] - 0.499).abs() < 1e-9);
        seg.seek(1.0);
        out.clear();
        seg.read(&mut out, 2_000);
        assert_eq!(out.len(), 400);
        assert!((out[0] - 0.3).abs() < 1e-9);
        seg.seek(100.0);
        out.clear();
        seg.read(&mut out, 10);
        assert!(out.is_empty());
    }

    #[test]
    fn segment_exact_i32_respects_bounds() {
        let inner = Box::new(RampSource {
            sr: 100,
            frames: 1000,
            pos: 0,
        });
        let mut seg = SegmentRawSource::new(inner, 1.0, 2.0).unwrap();
        let mut out = Vec::new();
        assert!(seg.read_exact_i32(&mut out, 1000));
        assert_eq!(out.len(), 400);
        assert_eq!(out[0], 10000);
        assert_eq!(out[398], 10000 + 199 * 100);
        assert_eq!(seg.exact_bits(), Some(16));
    }
}
