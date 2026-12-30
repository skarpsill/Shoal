//! One decoder per DSD → PCM stream. Only the producer touches the decoder.
//! Commands originate on the control thread, never in the render callback.
use super::formats::RawSource;
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

const CHUNK: usize = 2048;
enum Command {
    Seek(f64, Producer<f64>),
    Stop,
}

fn set_error(slot: &Mutex<Option<String>>, message: String) {
    let mut slot = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if slot.is_none() {
        *slot = Some(message);
    }
}

pub(super) struct Prefetch {
    rate: u32,
    duration: f64,
    input: Consumer<f64>,
    command: Arc<Mutex<Option<Command>>>,
    worker: Option<thread::JoinHandle<()>>,
    error: Arc<Mutex<Option<String>>>,
    pending: bool,
}

fn capacity(rate: u32) -> usize {
    // Interleaved stereo. Up to 250 ms, bounded to 8 MiB per ring.
    2 * (rate as usize / 4).clamp(4 * CHUNK, 524288)
}

impl Prefetch {
    pub(super) fn new(mut source: Box<dyn RawSource>) -> Result<Self, String> {
        let rate = source.sample_rate();
        let duration = source.duration();
        let (producer, input) = RingBuffer::new(capacity(rate));
        let command = Arc::new(Mutex::new(None));
        let mailbox = command.clone();
        let error = Arc::new(Mutex::new(None));
        let worker_error = error.clone();
        let (ready, receive) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("Shoal DSD decode".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut output = Some(producer);
                    let mut samples = Vec::with_capacity(CHUNK * 2);
                    let mut ready = Some(ready);
                    loop {
                        let request = mailbox
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .take();
                        match request {
                            Some(Command::Stop) => break,
                            Some(Command::Seek(time, next)) => {
                                source.seek(time);
                                output = Some(next);
                            }
                            None => {}
                        }
                        let Some(tx) = output.as_mut() else {
                            thread::park();
                            continue;
                        };
                        if tx.slots() < CHUNK * 2 {
                            thread::park_timeout(Duration::from_millis(2));
                            continue;
                        }
                        samples.clear();
                        source.read(&mut samples, CHUNK);
                        if let Some(err) = source.decode_error() {
                            set_error(&worker_error, err);
                            if !samples.is_empty() {
                                let _ = tx.push_entire_slice(&samples);
                            }
                            output = None;
                            break;
                        }
                        if samples.is_empty() {
                            // Drop the producer to publish EOF after the last sample.
                            output = None;
                        } else if tx.push_entire_slice(&samples).is_err() {
                            set_error(&worker_error, "DSD buffer overflow".into());
                            output = None;
                            break;
                        }
                        if ready.is_some()
                            && output.as_ref().is_none_or(|tx| {
                                capacity(rate) - tx.slots()
                                    >= 2 * (rate as usize / 25).min(capacity(rate) / 4)
                            })
                        {
                            if ready.take().unwrap().send(()).is_err() {
                                break;
                            }
                        }
                    }
                }));
                if result.is_err() {
                    set_error(&worker_error, "DSD worker stopped unexpectedly".into());
                }
            })
            .map_err(|e| format!("DSD worker: {e}"))?;
        let mut stream = Self {
            rate,
            duration,
            input,
            command,
            worker: Some(worker),
            error,
            pending: false,
        };
        // Prime once on open, outside the audio callback. Short files may already be at EOF.
        if let Err(err) = receive.recv() {
            let detail = stream
                .error
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
                .unwrap_or_else(|| format!("DSD prefill: {err}"));
            stream.shutdown();
            return Err(detail);
        }
        Ok(stream)
    }

    fn send(&self, cmd: Command) {
        *self
            .command
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(cmd);
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }

    fn shutdown(&mut self) {
        self.send(Command::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
impl Drop for Prefetch {
    fn drop(&mut self) {
        self.shutdown();
    }
}
impl RawSource for Prefetch {
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn duration(&self) -> f64 {
        self.duration
    }
    fn decode_error(&self) -> Option<String> {
        self.error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
    fn read(&mut self, out: &mut Vec<f64>, wanted: usize) {
        // Observe producer termination before sampling availability to drain the tail.
        let eof = self.input.is_abandoned();
        let n = self.input.slots().min(wanted.saturating_mul(2));
        self.pending = n == 0 && !eof;
        if n > 0 {
            let chunk = self.input.read_chunk(n).unwrap();
            let (first, second) = chunk.as_slices();
            out.extend_from_slice(first);
            out.extend_from_slice(second);
            chunk.commit_all();
        }
    }
    fn pending(&self) -> bool {
        self.pending
    }
    fn seek(&mut self, secs: f64) {
        // A fresh generation cannot receive old PCM, even mid-decode. The mailbox
        // retains only the most recent request while scrubbing.
        let (producer, input) = RingBuffer::new(capacity(self.rate));
        self.input = input;
        self.pending = true;
        self.send(Command::Seek(secs, producer));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{pipeline::SourcePlayer, EqSettings};
    struct Gated {
        used: bool,
        blocked: bool,
        gate: mpsc::Receiver<()>,
        generation: f64,
    }
    impl RawSource for Gated {
        fn sample_rate(&self) -> u32 {
            8000
        }
        fn duration(&self) -> f64 {
            30.
        }
        fn read(&mut self, out: &mut Vec<f64>, n: usize) {
            if self.used && !self.blocked {
                self.blocked = true;
                self.gate.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            self.used = true;
            out.resize(n * 2, self.generation);
        }
        fn seek(&mut self, t: f64) {
            self.generation = t / 10.;
            self.used = false;
        }
    }

    #[test]
    fn starvation_is_not_eof_and_seek_replaces_old_audio() {
        let (tx, rx) = mpsc::channel();
        let source = Gated {
            used: false,
            blocked: false,
            gate: rx,
            generation: 0.25,
        };
        let mut player = SourcePlayer::new(Box::new(source), 8000, EqSettings::default(), 0.)
            .buffer_dsd()
            .unwrap();
        let mut block = vec![0.; CHUNK * 4];
        let (n, finished) = player.fill_stereo(&mut block, 1.);
        assert!(!finished && n > 0 && n <= CHUNK);
        assert!(block[n * 2..].iter().all(|s| *s == 0.));
        let pos = player.position();
        assert_eq!(player.fill_stereo(&mut block, 1.), (0, false));
        assert_eq!(pos, player.position());
        player.seek(2.);
        player.seek(5.);
        tx.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let (n, finished) = player.fill_stereo(&mut block[..128], 1.);
            assert!(!finished);
            if n > 0 {
                assert_eq!(block[0], 0.5);
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            thread::yield_now();
        }
        let _ = tx.send(());
        drop(player);
    }

    #[test]
    fn drop_joins_worker_and_drops_source() {
        struct Flag {
            alive: Arc<std::sync::atomic::AtomicBool>,
        }
        impl Drop for Flag {
            fn drop(&mut self) {
                self.alive
                    .store(false, std::sync::atomic::Ordering::Release);
            }
        }
        impl RawSource for Flag {
            fn sample_rate(&self) -> u32 {
                8000
            }
            fn duration(&self) -> f64 {
                1.
            }
            fn read(&mut self, _: &mut Vec<f64>, _: usize) {}
            fn seek(&mut self, _: f64) {}
        }
        let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let source = Flag {
            alive: alive.clone(),
        };
        let stream = Prefetch::new(Box::new(source)).unwrap();
        drop(stream);
        assert!(
            !alive.load(std::sync::atomic::Ordering::Acquire),
            "Prefetch::drop must join the decoder thread"
        );
    }

    #[test]
    fn decoder_error_is_propagated_from_worker() {
        struct Failing {
            reads: usize,
            failed: bool,
        }
        impl RawSource for Failing {
            fn sample_rate(&self) -> u32 {
                8000
            }
            fn duration(&self) -> f64 {
                10.
            }
            fn read(&mut self, out: &mut Vec<f64>, n: usize) {
                self.reads += 1;
                if self.reads == 1 {
                    out.resize(n * 2, 0.25);
                } else {
                    self.failed = true;
                }
            }
            fn decode_error(&self) -> Option<String> {
                self.failed.then(|| "decoder exploded".to_string())
            }
            fn seek(&mut self, _: f64) {}
        }
        let mut stream = Prefetch::new(Box::new(Failing {
            reads: 0,
            failed: false,
        }))
        .unwrap();
        let mut out = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let before = out.len();
            stream.read(&mut out, 1024);
            if out.len() == before {
                if stream.decode_error().is_some() {
                    break;
                }
                if !stream.pending() {
                    break;
                }
                assert!(std::time::Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            }
        }
        assert_eq!(stream.decode_error().as_deref(), Some("decoder exploded"));
    }
}

#[cfg(test)]
#[test]
fn ring_wraps_without_reordering_stereo_pairs() {
    struct Ramp(usize);
    impl RawSource for Ramp {
        fn sample_rate(&self) -> u32 {
            48000
        }
        fn duration(&self) -> f64 {
            1.
        }
        fn read(&mut self, out: &mut Vec<f64>, wanted: usize) {
            let end = (self.0 + wanted).min(48000);
            for i in self.0..end {
                out.extend([i as f64, -(i as f64)]);
            }
            self.0 = end;
        }
        fn seek(&mut self, _: f64) {
            unreachable!()
        }
    }
    let mut stream = Prefetch::new(Box::new(Ramp(0))).unwrap();
    let mut out = Vec::new();
    let until = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let before = out.len();
        stream.read(&mut out, 457);
        if before == out.len() {
            if !stream.pending() {
                break;
            }
            assert!(std::time::Instant::now() < until);
            thread::sleep(Duration::from_micros(100));
        }
    }
    assert_eq!(out.len(), 96000);
    for (i, pair) in out.chunks_exact(2).enumerate() {
        assert_eq!(pair, [i as f64, -(i as f64)]);
    }
}
