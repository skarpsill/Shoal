//! File open, seeks and decoder reads may stall indefinitely on a network mount.
//! Only the I/O thread touches the file. A new seek replaces the receiver, so
//! old samples cannot escape even if an earlier filesystem call returns late.
use super::super::formats::{flac::FlacRawSource, Md5Status, RawSource};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

const FRAMES: usize = 2048;
const STALL: Duration = Duration::from_secs(15);
enum Block {
    Samples(Vec<i32>),
    End(Md5Status),
    Error(String),
}
type Request = (f64, SyncSender<Block>);

pub(super) struct NetworkFlac {
    rate: u32,
    bits: u8,
    duration: f64,
    requests: Sender<Request>,
    input: Receiver<Block>,
    worker: Option<std::thread::JoinHandle<()>>,
    samples: std::vec::IntoIter<i32>,
    error: Option<String>,
    md5: Md5Status,
    ended: bool,
    waiting: Option<Instant>,
    first_block: bool,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

fn decode(
    path: PathBuf,
    rate: u32,
    bits: u8,
    requests: Receiver<Request>,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    let mut decoder = None;
    while let Ok(mut request) = requests.recv() {
        while let Ok(newer) = requests.try_recv() {
            request = newer;
        }
        let (pos, tx) = request;
        if decoder.is_none() {
            let file = crate::media_io::open_with_retry(
                || std::fs::File::open(&path),
                || cancelled.load(std::sync::atomic::Ordering::Relaxed),
            );
            if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            match file
                .map_err(|err| format!("FLAC: {err}"))
                .and_then(FlacRawSource::from_file)
            {
                Ok(src) if src.sample_rate() == rate && src.exact_bits() == Some(bits) => {
                    decoder = Some(src)
                }
                Ok(_) => {
                    let _ = tx.send(Block::Error(
                        "FLAC: format changed, rescan the library".into(),
                    ));
                    continue;
                }
                Err(e) => {
                    let _ = tx.send(Block::Error(e));
                    continue;
                }
            }
        }
        let Some(src) = decoder.as_mut() else {
            continue;
        };
        src.seek(pos);
        loop {
            let mut samples = Vec::with_capacity(FRAMES * 2);
            let ok = src.read_exact_i32(&mut samples, FRAMES);
            if let Some(e) = src.decode_error() {
                let _ = tx.send(Block::Error(e.to_owned()));
                break;
            }
            if !ok || samples.is_empty() {
                let _ = tx.send(Block::End(src.md5_status()));
                break;
            }
            if tx.send(Block::Samples(samples)).is_err() {
                break;
            }
        }
    }
}

impl NetworkFlac {
    pub(super) fn open(path: PathBuf, rate: u32, bits: u8, duration: f64) -> Result<Self, String> {
        let (requests, rx) = mpsc::channel();
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = cancelled.clone();
        let worker = std::thread::Builder::new()
            .name("Shoal FLAC I/O".into())
            .spawn(move || decode(path, rate, bits, rx, stop))
            .map_err(|e| e.to_string())?;
        let mut source = Self {
            rate,
            bits,
            duration,
            requests,
            input: mpsc::channel().1,
            worker: Some(worker),
            samples: Vec::new().into_iter(),
            error: None,
            md5: Md5Status::NotVerified,
            ended: false,
            waiting: None,
            first_block: true,
            cancelled,
        };
        source.seek(0.);
        Ok(source)
    }

    fn next(&mut self) -> bool {
        if self.ended {
            return false;
        }
        if self.samples.len() != 0 {
            return true;
        }
        match self.input.try_recv() {
            Ok(Block::Samples(data)) => {
                self.waiting = None;
                self.first_block = false;
                self.samples = data.into_iter();
                return true;
            }
            Ok(Block::End(status)) => self.md5 = status,
            Ok(Block::Error(e)) => self.error = Some(e),
            Err(TryRecvError::Empty) => {
                let limit = if self.first_block {
                    crate::media_io::WAKE
                } else {
                    STALL
                };
                if self.waiting.get_or_insert_with(Instant::now).elapsed() < limit {
                    return false;
                }
                self.error = Some("FLAC: network read timed out".into());
            }
            Err(TryRecvError::Disconnected) => self.error = Some("FLAC: reader stopped".into()),
        }
        self.ended = true;
        self.waiting = None;
        false
    }

    fn take<T>(&mut self, out: &mut Vec<T>, frames: usize, convert: impl Fn(i32) -> T) {
        let mut left = frames.saturating_mul(2);
        while left > 0 && self.next() {
            let n = left.min(self.samples.len());
            out.extend(self.samples.by_ref().take(n).map(&convert));
            left -= n;
        }
    }
}

impl RawSource for NetworkFlac {
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn duration(&self) -> f64 {
        self.duration
    }
    fn exact_bits(&self) -> Option<u8> {
        Some(self.bits)
    }
    fn waiting_for_storage(&self) -> bool {
        self.pending()
    }
    fn pending(&self) -> bool {
        self.waiting.is_some()
    }
    fn decode_error(&self) -> Option<String> {
        self.error.clone()
    }
    fn md5_status(&self) -> Md5Status {
        self.md5
    }
    fn read(&mut self, out: &mut Vec<f64>, n: usize) {
        self.take(out, n, |s| s as f64 / 2_147_483_648.0);
    }
    fn read_exact_i32(&mut self, out: &mut Vec<i32>, n: usize) -> bool {
        self.take(out, n, |s| s);
        true
    }
    fn seek(&mut self, pos: f64) {
        let (tx, input) = mpsc::sync_channel(8);
        self.input = input;
        self.samples = Vec::new().into_iter();
        self.waiting = None;
        self.first_block = true;
        self.ended = false;
        self.error = None;
        self.md5 = Md5Status::NotVerified;
        let _ = self.requests.send((pos, tx));
    }
}

impl Drop for NetworkFlac {
    fn drop(&mut self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Relaxed);
        // Closing both channels releases either a full producer or an idle decoder.
        self.input = mpsc::channel().1;
        self.requests = mpsc::channel().0;
        if let Some(worker) = self.worker.take() {
            let mut stopping = super::STOPPING.lock().unwrap_or_else(|e| e.into_inner());
            super::retire_workers(&mut stopping);
            stopping.push(worker);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{pipeline::SourcePlayer, types::EqSettings};

    fn fixture() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/flac/pcm16_44100_stereo.flac")
    }

    #[test]
    fn cd_flac_exact_and_seek_match_fixture() {
        let expected: Vec<i32> = std::fs::read(fixture().with_extension("raw"))
            .unwrap()
            .chunks_exact(2)
            .map(|v| i32::from(i16::from_le_bytes([v[0], v[1]])) << 16)
            .collect();
        let raw = NetworkFlac::open(fixture(), 44100, 16, 1000. / 44100.).unwrap();
        let mut player = SourcePlayer::new(Box::new(raw), 44100, EqSettings::default(), 0.);
        for frame in [0, 192, 500, 999, 0] {
            player.seek((frame as f64 + 0.25) / 44100.);
            let mut samples = vec![];
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let mut block = [0; 128];
                let (n, eof) = player.fill_exact_i32_into(&mut block, 64).unwrap();
                samples.extend_from_slice(&block[..n * 2]);
                assert_eq!(player.decode_error(), None);
                if eof {
                    break;
                }
                assert!(Instant::now() < deadline);
                if n == 0 {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            assert_eq!(samples.as_slice(), &expected[frame * 2..]);
        }
    }

    #[test]
    fn delayed_read_is_neither_eof_nor_stale_data() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut raw = NetworkFlac::open(fixture(), 44100, 16, 1.).unwrap();
        raw.input = rx;
        let mut out = vec![];
        raw.read(&mut out, 1);
        assert!(out.is_empty() && raw.pending() && raw.decode_error().is_none());
        raw.waiting = Some(Instant::now() - Duration::from_secs(25));
        raw.read(&mut out, 1);
        assert!(raw.pending() && raw.decode_error().is_none());
        tx.send(Block::Samples(vec![1 << 30, -(1 << 30)])).unwrap();
        raw.read(&mut out, 1);
        assert_eq!(out, vec![0.5, -0.5]);
        assert!(!raw.pending());
        raw.waiting = Some(Instant::now() - STALL);
        raw.read(&mut out, 1);
        assert!(raw.decode_error().unwrap().contains("timed out"));
        assert!(!raw.pending());
        raw.seek(1.0);
        let (_tx, rx) = mpsc::sync_channel(1);
        raw.input = rx;
        raw.waiting = Some(Instant::now() - crate::media_io::WAKE);
        raw.read(&mut out, 1);
        assert!(raw.decode_error().is_some() && !raw.pending());
    }

    #[test]
    fn missing_file_reports_open_failure() {
        let mut raw =
            NetworkFlac::open(fixture().with_extension("missing"), 44100, 16, 1.).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while raw.decode_error().is_none() {
            raw.read(&mut vec![], 1);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!raw.pending());
    }
}
