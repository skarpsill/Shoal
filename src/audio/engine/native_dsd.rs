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

use crate::audio::formats::dsd::DsdNativeSource;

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
    pub(crate) source: Mutex<DsdNativeSource>,
    pub(crate) playing: AtomicBool,
    pub(crate) finished: AtomicBool,
    pub(crate) muted: AtomicBool,
    pub(crate) frames: AtomicU64,
    pub(crate) error: StreamErrorSlot,
}

impl NativeDsdShared {
    pub(crate) fn new(source: DsdNativeSource, frames: u64, muted: bool) -> Self {
        Self {
            source: Mutex::new(source),
            playing: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            muted: AtomicBool::new(muted),
            frames: AtomicU64::new(frames),
            error: StreamErrorSlot::default(),
        }
    }

    pub(crate) fn request_seek(&self, target: f64, word_rate: u32) {
        let target = if target.is_finite() {
            target.max(0.0)
        } else {
            0.0
        };
        let mut source = self
            .source
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        source.seek(target);
        self.frames.store(
            (target * word_rate as f64).floor() as u64,
            Ordering::Relaxed,
        );
        self.finished.store(false, Ordering::Relaxed);
    }
}

pub(crate) struct NativeDsdHandle {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for NativeDsdHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn build_native_dsd_output(
    pcm_id: &str,
    word_rate: u32,
    shared: Arc<NativeDsdShared>,
) -> Result<NativeDsdHandle, String> {
    use alsa::pcm::{Access, Format, HwParams, PCM};
    use alsa::{Direction, ValueOr};
    use std::sync::mpsc;

    if !pcm_id.starts_with("hw:") {
        return Err("Native DSD требует ALSA hw: устройство".into());
    }
    if word_rate == 0 {
        return Err("Некорректная частота слов Native DSD".into());
    }
    let pcm_id = pcm_id.to_string();
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let (tx, rx) = mpsc::channel::<Result<(), String>>();
    let thread = thread::Builder::new()
        .name("Shoal Native DSD".into())
        .spawn(move || {
            let result = (|| -> Result<(), String> {
                let pcm = PCM::new(&pcm_id, Direction::Playback, false)
                    .map_err(|e| format!("Native DSD: не удалось открыть {pcm_id}: {e}"))?;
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
                let _ = tx.send(Ok(()));
                let io = pcm.io_bytes();
                let frame_bytes = 2 * 4;
                let mut buf = vec![0x69u8; period * frame_bytes];
                let mut words = [[0u8; 4]; 2];
                let mut consecutive_epipe = 0usize;
                while !stopping.load(Ordering::Acquire) {
                    let playing = shared.playing.load(Ordering::Relaxed);
                    let finished = shared.finished.load(Ordering::Relaxed);
                    let muted = shared.muted.load(Ordering::Relaxed);
                    let mut written_words = 0usize;
                    if playing && !finished && !muted {
                        let mut source = shared
                            .source
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        while written_words < period {
                            if !source.read_word(&mut words) {
                                if let Some(err) = source.decode_error() {
                                    shared.error.set(err);
                                }
                                shared.finished.store(true, Ordering::Relaxed);
                                shared.playing.store(false, Ordering::Relaxed);
                                break;
                            }
                            let off = written_words * frame_bytes;
                            buf[off..off + 4].copy_from_slice(&words[0]);
                            buf[off + 4..off + 8].copy_from_slice(&words[1]);
                            written_words += 1;
                        }
                    }
                    for i in written_words..period {
                        let off = i * frame_bytes;
                        buf[off..off + frame_bytes].fill(0x69);
                    }
                    let mut offset = 0usize;
                    while offset < period {
                        match io.writei(&buf[offset * frame_bytes..]) {
                            Ok(0) => {
                                shared
                                    .error
                                    .set("Native DSD: ALSA write вернул 0 кадров".into());
                                let _ = pcm.drop();
                                return Ok(());
                            }
                            Ok(n) => {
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
                    shared
                        .frames
                        .fetch_add(written_words as u64, Ordering::Relaxed);
                }
                let _ = pcm.drop();
                Ok(())
            })();
            if let Err(err) = result {
                let _ = tx.send(Err(err));
            }
        })
        .map_err(|e| e.to_string())?;
    rx.recv()
        .map_err(|_| "Native DSD: поток закрыт при открытии".to_string())??;
    Ok(NativeDsdHandle {
        stop,
        thread: Some(thread),
    })
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn build_native_dsd_output(
    pcm_id: &str,
    word_rate: u32,
    shared: Arc<NativeDsdShared>,
) -> Result<NativeDsdHandle, String> {
    let _ = (pcm_id, word_rate, shared);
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
