//! Linux/ALSA native DSD output (`DSD_U32_BE`) and its shared stream state.
//!
//! Only ALSA `hw:` PCM devices are accepted. The backend never resamples,
//! applies EQ or changes gain; only a full mute swaps the stream to the DSD
//! idle pattern. All ALSA calls stay on the dedicated writer thread.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(target_os = "linux")]
use std::thread;
use std::thread::JoinHandle;

#[cfg(target_os = "linux")]
use crate::audio::formats::dsd::DsdNativeSource;
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct StreamErrorSlot(Mutex<Option<String>>);

impl StreamErrorSlot {
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn set(&self, err: String) {
        let mut slot = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if slot.is_none() {
            *slot = Some(err);
        }
    }
    pub(crate) fn get(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
    #[cfg(test)]
    pub(crate) fn take(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }
}

pub(crate) struct NativeDsdShared {
    // Never hold this lock over I/O. Serializes seek and position commit.
    // File coordinates. Seek requests and the UI clock stay track-relative.
    window: std::ops::Range<u64>,
    seek: Mutex<(u64, u64)>,
    pub(crate) waiting: AtomicBool,
    pub(crate) playing: AtomicBool,
    pub(crate) finished: AtomicBool,
    pub(crate) muted: AtomicBool,
    pub(crate) frames: AtomicU64,
    pub(crate) error: StreamErrorSlot,
}

impl NativeDsdShared {
    pub(crate) fn new(frames: u64, muted: bool) -> Self {
        Self {
            window: 0..u64::MAX,
            seek: Mutex::new((0, frames)),
            waiting: AtomicBool::new(false),
            playing: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            muted: AtomicBool::new(muted),
            frames: AtomicU64::new(frames),
            error: StreamErrorSlot::default(),
        }
    }

    pub(crate) fn with_segment(mut self, start: f64, duration: f64, rate: u32) -> Self {
        let word = |seconds: f64| (seconds * f64::from(rate)).round() as u64;
        self.window = word(start)..word(start + duration);
        self
    }

    pub(crate) fn request_seek(&self, target: f64, word_rate: u32) {
        let target = if target.is_finite() {
            target.max(0.0)
        } else {
            0.0
        };
        let frames = (target * word_rate as f64).floor() as u64;
        let mut seek = self.seek.lock().unwrap();
        *seek = (seek.0.wrapping_add(1), frames);
        self.frames.store(frames, Ordering::Relaxed);
        self.finished.store(false, Ordering::Relaxed);
    }
    #[cfg(any(target_os = "linux", test))]
    fn commit(&self, generation: u64, count: u64, end: bool) {
        let seek = self.seek.lock().unwrap();
        if seek.0 != generation {
            return;
        }
        self.frames.fetch_add(count, Ordering::Relaxed);
        if end {
            self.finished.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(target_os = "linux")]
struct Block {
    generation: u64,
    bytes: Vec<u8>,
    end: bool,
    error: Option<String>,
}

#[cfg(target_os = "linux")]
fn read_native(
    path: PathBuf,
    rate: u32,
    period: usize,
    shared: Arc<NativeDsdShared>,
    stop: Arc<AtomicBool>,
    output: mpsc::SyncSender<Block>,
) {
    let mut source = match DsdNativeSource::open(&path) {
        Ok(source) if source.word_rate == rate && source.dsd_rate == rate.saturating_mul(32) => {
            source
        }
        Ok(_) => {
            shared
                .error
                .set("Native DSD: частота файла изменилась".into());
            return;
        }
        Err(e) => {
            shared.error.set(e);
            return;
        }
    };
    let mut cursor = 0;
    let mut previous = None;
    let mut eof = false;
    while !stop.load(Ordering::Acquire) {
        let (generation, word) = *shared.seek.lock().unwrap();
        if previous != Some(generation) {
            cursor = shared
                .window
                .start
                .saturating_add(word)
                .min(shared.window.end);
            source.seek_word(cursor);
            previous = Some(generation);
            eof = false;
        }
        if eof {
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        let mut bytes = Vec::with_capacity(period * 8);
        let mut words = [[0; 4]; 2];
        for _ in 0..period {
            if cursor >= shared.window.end || !source.read_word(&mut words) {
                eof = true;
                break;
            }
            cursor += 1;
            bytes.extend_from_slice(&words[0]);
            bytes.extend_from_slice(&words[1]);
        }
        eof |= cursor == shared.window.end;
        let error = source.decode_error();
        if output
            .send(Block {
                generation,
                bytes,
                end: eof,
                error,
            })
            .is_err()
        {
            break;
        }
    }
}

pub(crate) struct NativeDsdHandle {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Drop for NativeDsdHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Reap completed workers on the next start. A blocked NAS read
        // must never keep the UI in Drop.
        super::STOPPING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .append(&mut self.threads);
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn build_native_dsd_output(
    pcm_id: &str,
    word_rate: u32,
    shared: Arc<NativeDsdShared>,
    path: PathBuf,
) -> Result<NativeDsdHandle, String> {
    use alsa::pcm::{Access, Format, HwParams, PCM};
    use alsa::{Direction, ValueOr};

    if !pcm_id.starts_with("hw:") {
        return Err("Native DSD требует ALSA hw: устройство".into());
    }
    if word_rate == 0 {
        return Err("Некорректная частота слов Native DSD".into());
    }
    let pcm_id = pcm_id.to_string();
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let (tx, rx) = mpsc::channel::<Result<usize, String>>();
    let (output, input) = mpsc::sync_channel::<Block>(8);
    let reader_shared = shared.clone();
    let thread = thread::Builder::new()
        .name("Shoal Native DSD".into())
        .spawn(move || {
            let result = (|| -> Result<(), String> {
                // The previous writer releases hw: asynchronously. Give it a
                // short handover window without joining its file reader.
                let deadline = Instant::now() + Duration::from_millis(50);
                let pcm = loop {
                    match PCM::new(&pcm_id, Direction::Playback, true) {
                        Ok(pcm) => break pcm,
                        Err(e)
                            if std::io::Error::from_raw_os_error(e.errno()).kind()
                                == std::io::ErrorKind::ResourceBusy
                                && Instant::now() < deadline =>
                        {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(e) => {
                            return Err(format!("Native DSD: не удалось открыть {pcm_id}: {e}"))
                        }
                    }
                };
                let period = {
                    let hwp =
                        HwParams::any(&pcm).map_err(|e| format!("Native DSD: HwParams: {e}"))?;
                    hwp.set_channels(2)
                        .map_err(|e| format!("Native DSD: stereo: {e}"))?;
                    hwp.set_rate(word_rate, ValueOr::Nearest)
                        .map_err(|e| format!("Native DSD: частота {word_rate} Гц: {e}"))?;
                    hwp.set_format(Format::DSDU32BE)
                        .map_err(|e| format!("Native DSD: формат DSD_U32_BE недоступен: {e}"))?;
                    hwp.set_access(Access::RWInterleaved)
                        .map_err(|e| format!("Native DSD: interleaved: {e}"))?;
                    let period = hwp
                        .set_period_size_near(1024, ValueOr::Nearest)
                        .map_err(|e| format!("Native DSD: period: {e}"))?;
                    let _ = hwp.set_buffer_size_near(period.saturating_mul(4));
                    pcm.hw_params(&hwp)
                        .map_err(|e| format!("Native DSD: hw_params: {e}"))?;
                    let current = pcm
                        .hw_params_current()
                        .map_err(|e| format!("Native DSD: hw_params_current: {e}"))?;
                    if current
                        .get_rate()
                        .map_err(|e| format!("Native DSD: rate: {e}"))?
                        != word_rate
                    {
                        return Err(format!(
                            "Native DSD: ALSA не принял точную частоту {word_rate} Гц"
                        ));
                    }
                    current
                        .get_period_size()
                        .map_err(|e| format!("Native DSD: period read: {e}"))?
                        .max(1) as usize
                };
                pcm.prepare()
                    .map_err(|e| format!("Native DSD: prepare: {e}"))?;
                if !(1..=65536).contains(&period) {
                    return Err("Native DSD: недопустимый период ALSA".into());
                }
                if tx.send(Ok(period)).is_err() {
                    return Ok(());
                }
                let io = pcm.io_bytes();
                let idle = vec![0x69; period * 8];
                let mut consecutive_epipe = 0;
                let mut generation = 0;
                let mut started = false;
                let mut stalled = None;
                while !stopping.load(Ordering::Acquire) {
                    let current = shared.seek.lock().unwrap().0;
                    if generation != current {
                        generation = current;
                        started = false;
                        stalled = None;
                        if pcm.state() != alsa::pcm::State::Setup {
                            pcm.drop().map_err(|e| e.to_string())?;
                        }
                        pcm.prepare().map_err(|e| e.to_string())?;
                    }
                    if shared.finished.load(Ordering::Relaxed) {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    let active = shared.playing.load(Ordering::Relaxed)
                        && !shared.muted.load(Ordering::Relaxed);
                    let block = if active {
                        match input.try_recv() {
                            Ok(block) if block.generation != generation => continue,
                            Ok(block) => Some(block),
                            Err(mpsc::TryRecvError::Empty) => None,
                            Err(mpsc::TryRecvError::Disconnected) => {
                                return Err("Native DSD: поток чтения завершился".into())
                            }
                        }
                    } else {
                        None
                    };
                    shared
                        .waiting
                        .store(active && block.is_none(), Ordering::Relaxed);
                    if active && block.is_none() {
                        if stalled.get_or_insert_with(Instant::now).elapsed()
                            >= if started {
                                Duration::from_secs(15)
                            } else {
                                crate::media_io::WAKE
                            }
                        {
                            return Err("Native DSD: истекло время ожидания накопителя".into());
                        }
                    } else {
                        stalled = None;
                    }
                    let bytes = block
                        .as_ref()
                        .map_or(idle.as_slice(), |b| b.bytes.as_slice());
                    let mut offset = 0;
                    let mut last_write = Instant::now();
                    while offset < bytes.len() / 8 && !stopping.load(Ordering::Acquire) {
                        if shared.seek.lock().unwrap().0 != generation {
                            break;
                        }
                        match io.writei(&bytes[offset * 8..]) {
                            Err(e)
                                if std::io::Error::from_raw_os_error(e.errno()).kind()
                                    == std::io::ErrorKind::WouldBlock =>
                            {
                                if last_write.elapsed() > Duration::from_secs(2) {
                                    return Err("Native DSD: ALSA не принимает данные".into());
                                }
                                thread::sleep(Duration::from_millis(1));
                            }
                            Ok(0) => {
                                shared
                                    .error
                                    .set("Native DSD: ALSA write вернул 0 кадров".into());
                                let _ = pcm.drop();
                                return Ok(());
                            }
                            Ok(n) => {
                                last_write = Instant::now();
                                offset += n;
                                consecutive_epipe = 0;
                            }
                            Err(e) if e.errno() == 32 => {
                                consecutive_epipe += 1;
                                if consecutive_epipe > 16 {
                                    shared.error.set(
                                        "Native DSD: ALSA не восстанавливается после EPIPE".into(),
                                    );
                                    let _ = pcm.drop();
                                    return Ok(());
                                }
                                let _ = pcm.prepare();
                            }
                            Err(e) => {
                                shared
                                    .error
                                    .set(format!("Native DSD: ошибка вывода ALSA: {e}"));
                                let _ = pcm.drop();
                                return Ok(());
                            }
                        }
                    }
                    if let Some(block) = block {
                        if let Some(err) = block.error {
                            if shared.seek.lock().unwrap().0 == generation {
                                shared.error.set(err);
                            }
                        }
                        started = true;
                        // EOF is visible only after ALSA has consumed the last
                        // short period. Never wait for the device on the UI.
                        if block.end {
                            let deadline = Instant::now() + Duration::from_secs(2);
                            while !stopping.load(Ordering::Acquire)
                                && shared.seek.lock().unwrap().0 == generation
                            {
                                // Nonblocking drain may return EAGAIN even when
                                // the previous request has already reached SETUP.
                                if pcm.state() == alsa::pcm::State::Setup {
                                    break;
                                }
                                match pcm.drain() {
                                    Ok(()) => break,
                                    Err(e)
                                        if std::io::Error::from_raw_os_error(e.errno()).kind()
                                            == std::io::ErrorKind::WouldBlock
                                            && Instant::now() < deadline =>
                                    {
                                        thread::sleep(Duration::from_millis(2));
                                    }
                                    Err(e) => return Err(format!("Native DSD: ALSA drain: {e}")),
                                }
                            }
                        }
                        shared.commit(generation, offset as u64, block.end);
                    }
                }
                let _ = pcm.drop();
                Ok(())
            })();
            if let Err(err) = result {
                shared.error.set(err.clone());
                let _ = tx.send(Err(err));
            }
        })
        .map_err(|e| e.to_string())?;
    let mut handle = NativeDsdHandle {
        stop,
        threads: vec![thread],
    };
    let period = rx
        .recv_timeout(Duration::from_millis(500))
        .map_err(|_| "Native DSD: нет ответа ALSA".to_string())??;
    let stop = handle.stop.clone();
    handle.threads.push(
        thread::Builder::new()
            .name("Shoal Native DSD reader".into())
            .spawn(move || read_native(path, word_rate, period, reader_shared, stop, output))
            .map_err(|e| e.to_string())?,
    );
    Ok(handle)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn build_native_dsd_output(
    pcm_id: &str,
    word_rate: u32,
    shared: Arc<NativeDsdShared>,
    path: PathBuf,
) -> Result<NativeDsdHandle, String> {
    let _ = (pcm_id, word_rate, shared, path);
    Err("Native DSD поддерживается только на Linux/ALSA".into())
}

#[cfg(test)]
pub(crate) fn dsd_attempt_order(mode: crate::audio::DsdMode) -> &'static [crate::audio::DsdMode] {
    use crate::audio::DsdMode::*;
    match mode {
        Native => &[Native, Dop, Pcm],
        Dop => &[Dop, Pcm],
        Pcm => &[Pcm],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsd_attempt_order_and_error_slot() {
        use crate::audio::DsdMode::*;
        assert_eq!(dsd_attempt_order(Native), &[Native, Dop, Pcm]);
        assert_eq!(dsd_attempt_order(Dop), &[Dop, Pcm]);
        assert_eq!(dsd_attempt_order(Pcm), &[Pcm]);
        let slot = StreamErrorSlot::default();
        assert_eq!(slot.take(), None);
        slot.set("stream failed".into());
        assert_eq!(slot.take().as_deref(), Some("stream failed"));
        assert_eq!(slot.take(), None);
    }
}

#[test]
fn native_seek_rejects_stale_position_and_eof() {
    let shared = NativeDsdShared::new(0, false);
    shared.request_seek(2., 88200);
    shared.request_seek(1., 88200);
    shared.commit(0, 1024, true);
    shared.commit(1, 1024, true);
    assert_eq!(shared.frames.load(Ordering::Relaxed), 88200);
    assert!(!shared.finished.load(Ordering::Relaxed));
    shared.commit(2, 10, true);
    assert_eq!(shared.frames.load(Ordering::Relaxed), 88210);
    assert!(shared.finished.load(Ordering::Relaxed));
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn native_reader_recovers_from_seek_with_full_queue() {
    use crate::audio::tests::test_dsd::{temp_audio_path, write_test_dsf};
    let path = temp_audio_path("native-reader", "dsf");
    write_test_dsf(&path);
    let shared = Arc::new(NativeDsdShared::new(0, false));
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::sync_channel(1);
    let reader = {
        let (path, state, stop) = (path.clone(), shared.clone(), stop.clone());
        thread::spawn(move || read_native(path, 88200, 128, state, stop, tx))
    };
    let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(first.generation, 0);
    assert_eq!(&first.bytes[..8], &[255, 255, 255, 255, 0, 0, 0, 0]);
    shared.request_seek(2046.5 / 88200., 88200);
    let tail = loop {
        let b = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        if b.generation == 1 {
            break b;
        }
    };
    assert!(tail.end);
    assert_eq!(tail.bytes.len(), 16);
    stop.store(true, Ordering::Release);
    drop(rx);
    reader.join().unwrap();
    std::fs::remove_file(path).unwrap();
}
#[cfg(all(test, target_os = "linux"))]
#[test]
fn native_segment_seek_and_end_are_track_relative() {
    use crate::audio::tests::test_dsd::{temp_audio_path, write_test_dsf};
    let path = temp_audio_path("native-segment", "dsf");
    write_test_dsf(&path);
    let shared =
        Arc::new(NativeDsdShared::new(0, false).with_segment(1024. / 88200., 300. / 88200., 88200));
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::sync_channel(1);
    let reader = {
        let (path, state, stop) = (path.clone(), shared.clone(), stop.clone());
        thread::spawn(move || read_native(path, 88200, 128, state, stop, tx))
    };
    let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(first.generation, 0);
    let mut reference = DsdNativeSource::open(&path).unwrap();
    let mut words = [[0; 4]; 2];
    for _ in 0..=1024 {
        assert!(reference.read_word(&mut words));
    }
    assert_eq!(&first.bytes[..8], words.concat());
    shared.request_seek(298.5 / 88200., 88200);
    let tail = loop {
        let b = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        if b.generation == 1 {
            break b;
        }
    };
    assert!(tail.end);
    assert_eq!(tail.bytes.len(), 16);
    stop.store(true, Ordering::Release);
    drop(rx);
    reader.join().unwrap();
    std::fs::remove_file(path).unwrap();
}
