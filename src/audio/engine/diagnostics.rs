//! Optional PCM observations from the control thread. Never log in a callback.
use super::{AudioEngine, AudioSettings, EngineStats, OutputInfo, Track};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(super) struct Trace {
    start: Instant,
    next: Instant,
    last_report: Instant,
    previous: Option<(u64, u64, u64, bool)>,
}

fn unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

impl Trace {
    fn new(now: Instant) -> Self {
        Self {
            start: now,
            next: now,
            last_report: now,
            previous: None,
        }
    }

    pub(super) fn start(
        track: &Track,
        info: &OutputInfo,
        settings: &AudioSettings,
    ) -> Option<Self> {
        if std::env::var("SHOAL_PCM_TRACE").as_deref() != Ok("1") {
            return None;
        }
        let bitrate = track.bitrate_kbps.min(u16::MAX as u32) as u16;
        let mp3_active = track.is_mp3() && settings.mp3_enhance.enabled && info.mp3_enhance_active;
        let mp3_cutoff = settings.mp3_enhance.cutoff_hz_or_auto(bitrate);
        crate::diagnostics::pcm_trace(&format!(
            "shoal-pcm unix_ms={} event=start version={} channel={} build={} input={:?} input_hz={} dsd={} ratio_setting={:?} pcm_hz={} output_hz={} format={:?} path={:?} device={:?} eq={} mp3={} mp3_bitrate={} mp3_cutoff={}",
            unix_ms(), crate::version::VERSION, crate::version::CHANNEL, crate::version::BUILD.unwrap_or("local"), track.format, track.sample_rate, track.is_dsd(),
            settings.dsd_pcm_ratio, info.source_rate, info.sample_rate, info.format_label,
            info.path, info.device_name, settings.eq_any_active(), mp3_active, bitrate,
            mp3_cutoff));
        Some(Self::new(Instant::now()))
    }

    fn report(&mut self, now: Instant, s: &EngineStats, waiting: bool, closing: bool) -> bool {
        self.next = now + Duration::from_millis(200);
        let state = (s.lock_misses, s.data_underruns, s.device_errors, waiting);
        if !closing
            && self.previous == Some(state)
            && now.duration_since(self.last_report) < Duration::from_secs(10)
        {
            return false;
        }
        self.previous = Some(state);
        self.last_report = now;
        true
    }
}

impl AudioEngine {
    pub(crate) fn trace_pcm(&mut self, closing: bool) {
        let Some(trace) = self.trace.as_ref() else {
            return;
        };
        let now = Instant::now();
        if !closing && now < trace.next {
            return;
        }
        let Some(s) = self.pcm_stats() else { return };
        let waiting = self.waiting_for_storage();
        let trace = self.trace.as_mut().unwrap();
        if !trace.report(now, &s, waiting, closing) {
            return;
        }
        let elapsed = now.duration_since(trace.start).as_millis();
        crate::diagnostics::pcm_trace(&format!(
            "shoal-pcm unix_ms={} event={} elapsed_ms={} position_s={:.3} callbacks={} block_frames={} max_block_frames={} lock_misses={} data_underruns={} device_errors={} storage_wait={} min_fill_permille={} decode_p99_ns={} dsp_p99_ns={} render_p99_ns={} max_render_permille={}",
            unix_ms(), if closing {"stop"} else {"sample"}, elapsed, self.position_secs(),
            s.callbacks, s.last_block_frames, s.max_block_frames, s.lock_misses, s.data_underruns, s.device_errors, waiting,
            s.min_fill_permille, s.decode.p99_ns, s.dsp.p99_ns, s.render.p99_ns, s.max_render_permille));
    }
}

#[test]
fn pcm_trace_reports_changes_heartbeat_and_stop() {
    let start = Instant::now();
    let mut trace = Trace::new(start);
    let mut stats = EngineStats::default();
    let mut sample = |sec, stats: &EngineStats, wait, end| {
        trace.report(start + Duration::from_secs(sec), stats, wait, end)
    };
    assert!(sample(0, &stats, false, false));
    stats.callbacks += 1;
    assert!(!sample(1, &stats, false, false));
    stats.data_underruns += 1;
    assert!(sample(2, &stats, false, false));
    stats.device_errors += 1;
    assert!(sample(3, &stats, false, false));
    assert!(sample(4, &stats, true, false));
    assert!(sample(5, &stats, false, false));
    assert!(!sample(14, &stats, false, false));
    assert!(sample(15, &stats, false, false));
    assert!(sample(16, &stats, false, true));
}
