//! Local logs, crash reports and manual diagnostics export for beta testing.
//!
//! Nothing here sends data anywhere. Logs stay under `<data_dir>/logs`, and an
//! exported archive is only handed to the mail client for manual attachment.

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::settings::AppSettings;

/// Beta feedback mailbox. Kept in one place so the address can be filled in
/// when the mailbox is ready; until then the UI copies the message template.
pub(crate) const BETA_EMAIL: &str = "";

const LOG_NAME: &str = "shoal.log";
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
const LOG_BACKUPS: usize = 3;
const RING_LINES: usize = 200;
const EXPORT_LOG_BUDGET: usize = 5 * 1024 * 1024;
const MAX_CRASH_FILES: usize = 5;

static GLOBAL: OnceLock<Mutex<Logger>> = OnceLock::new();
static ACTIVE_LOG_DIR: OnceLock<PathBuf> = OnceLock::new();
static PANIC_HOOK: Once = Once::new();
static OPEN_ON_START: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_open_on_start(open: bool) {
    OPEN_ON_START.store(open, Ordering::Relaxed);
}

pub(crate) fn open_on_start() -> bool {
    OPEN_ON_START.load(Ordering::Relaxed)
}

/// UTC date-time helper: `YYYY-MM-DDTHH:MM:SSZ` from Unix seconds.
pub(crate) fn utc_datetime(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn utc_compact(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Rotating text logger with an in-memory ring buffer for crash reports.
pub(crate) struct Logger {
    dir: PathBuf,
    max_bytes: u64,
    backups: usize,
    ring_cap: usize,
    ring: VecDeque<String>,
}

impl Logger {
    fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            max_bytes: MAX_LOG_BYTES,
            backups: LOG_BACKUPS,
            ring_cap: RING_LINES,
            ring: VecDeque::with_capacity(RING_LINES),
        }
    }

    #[cfg(test)]
    fn with_limits(dir: PathBuf, max_bytes: u64, backups: usize, ring_cap: usize) -> Self {
        Self {
            dir,
            max_bytes,
            backups,
            ring_cap,
            ring: VecDeque::with_capacity(ring_cap),
        }
    }

    pub(crate) fn log(&mut self, level: &str, component: &str, message: &str) {
        let clean = message.replace(['\r', '\n'], " ");
        let line = format!(
            "{} {:<5} [{}] {}",
            utc_datetime(now_secs()),
            level,
            component,
            clean
        );
        self.append(&line);
        self.ring.push_back(line);
        while self.ring.len() > self.ring_cap {
            self.ring.pop_front();
        }
    }

    fn append(&self, line: &str) {
        let _ = fs::create_dir_all(&self.dir);
        let path = self.dir.join(LOG_NAME);
        let next_len = line.len() as u64 + 1;
        if fs::metadata(&path)
            .map(|m| m.len() + next_len > self.max_bytes)
            .unwrap_or(false)
        {
            self.rotate();
        }
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(file, "{line}");
        }
    }

    fn rotate(&self) {
        if self.backups == 0 {
            let _ = fs::remove_file(self.dir.join(LOG_NAME));
            return;
        }
        let _ = fs::remove_file(self.dir.join(format!("{LOG_NAME}.{}", self.backups)));
        for index in (1..self.backups).rev() {
            let from = self.dir.join(format!("{LOG_NAME}.{index}"));
            let to = self.dir.join(format!("{LOG_NAME}.{}", index + 1));
            if from.exists() {
                let _ = fs::rename(from, to);
            }
        }
        let current = self.dir.join(LOG_NAME);
        if current.exists() {
            let _ = fs::rename(current, self.dir.join(format!("{LOG_NAME}.1")));
        }
    }

    fn tail(&self) -> String {
        self.ring.iter().cloned().collect::<Vec<_>>().join("\n")
    }
}

fn global() -> Option<&'static Mutex<Logger>> {
    GLOBAL.get()
}

fn lock_global() -> Option<std::sync::MutexGuard<'static, Logger>> {
    global().map(|m| m.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Initialize local logs and install the panic hook. Safe to call once at startup.
pub(crate) fn init() {
    let dir = crate::storage::data_dir().join("logs");
    let _ = fs::create_dir_all(&dir);
    let _ = ACTIVE_LOG_DIR.set(dir.clone());
    let _ = GLOBAL.set(Mutex::new(Logger::new(dir)));
    install_panic_hook();
}

fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_owned()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "non-string panic payload".to_owned()
            };
            let location = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown".to_owned());
            let thread = std::thread::current()
                .name()
                .unwrap_or("<unnamed>")
                .to_owned();
            let backtrace = std::backtrace::Backtrace::force_capture().to_string();
            let (dir, tail) = match ACTIVE_LOG_DIR.get() {
                Some(dir) => {
                    let tail = global()
                        .and_then(|m| m.try_lock().ok().map(|l| l.tail()))
                        .unwrap_or_default();
                    (Some(dir.clone()), tail)
                }
                None => (None, String::new()),
            };
            let report = format_crash_report(&payload, &location, &thread, &backtrace, &tail);
            if let Some(dir) = dir {
                if let Some(name) = record_crash_to(&dir, &report) {
                    if let Some(mutex) = global() {
                        if let Ok(mut logger) = mutex.try_lock() {
                            logger.log("ERROR", "panic", &format!("crash report saved: {name}"));
                        }
                    }
                }
            }
            previous(info);
        }));
    });
}

fn format_crash_report(
    payload: &str,
    location: &str,
    thread: &str,
    backtrace: &str,
    tail: &str,
) -> String {
    format!(
        "Shoal crash report\n\
         version: {} {}\n\
         build: {}\n\
         os: {} / {}\n\
         pid: {}\n\
         time: {}\n\
         thread: {thread}\n\
         location: {location}\n\
         panic: {payload}\n\
         \n--- backtrace ---\n{backtrace}\n\
         \n--- recent log ---\n{tail}\n",
        crate::version::VERSION,
        crate::version::CHANNEL,
        crate::version::BUILD.unwrap_or("local"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::process::id(),
        utc_datetime(now_secs()),
    )
}

fn record_crash_to(dir: &Path, report: &str) -> Option<String> {
    let _ = fs::create_dir_all(dir);
    let base = format!("crash-{}.txt", utc_compact(now_secs()));
    let mut name = base.clone();
    let mut path = dir.join(&name);
    let mut suffix = 1;
    while path.exists() {
        name = format!(
            "{}-{suffix}.txt",
            base.strip_suffix(".txt").unwrap_or(&base)
        );
        path = dir.join(&name);
        suffix += 1;
        if suffix > 1000 {
            return None;
        }
    }
    fs::write(&path, report).ok()?;
    let _ = fs::write(dir.join("last-crash.txt"), format!("{name}\n"));
    Some(name)
}

pub(crate) fn log_info(component: &str, message: impl AsRef<str>) {
    if let Some(mut logger) = lock_global() {
        logger.log("INFO", component, message.as_ref());
    }
}

pub(crate) fn log_warn(component: &str, message: impl AsRef<str>) {
    if let Some(mut logger) = lock_global() {
        logger.log("WARN", component, message.as_ref());
    }
}

pub(crate) fn log_error(component: &str, message: impl AsRef<str>) {
    if let Some(mut logger) = lock_global() {
        logger.log("ERROR", component, message.as_ref());
    }
}

/// Directory containing local logs and crash reports.
pub(crate) fn log_dir() -> PathBuf {
    ACTIVE_LOG_DIR
        .get()
        .cloned()
        .unwrap_or_else(|| crate::storage::data_dir().join("logs"))
}

/// Write optional PCM trace lines to stderr and a rotating `logs/pcm-trace.log`.
pub(crate) fn pcm_trace(line: &str) {
    eprintln!("{line}");
    let dir = log_dir();
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("pcm-trace.log");
    if fs::metadata(&path)
        .map(|m| m.len() >= MAX_LOG_BYTES)
        .unwrap_or(false)
    {
        let _ = fs::rename(&path, dir.join("pcm-trace.log.1"));
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{line}");
    }
}

/// Read and consume the crash marker left by a previous failed run.
pub(crate) fn take_pending_crash() -> Option<String> {
    take_pending_crash_from(&log_dir())
}

fn take_pending_crash_from(dir: &Path) -> Option<String> {
    let marker = dir.join("last-crash.txt");
    let name = fs::read_to_string(&marker).ok()?.trim().to_owned();
    let _ = fs::remove_file(&marker);
    if name.is_empty() || !dir.join(&name).is_file() {
        return None;
    }
    Some(name)
}

pub(crate) fn beta_email() -> Option<&'static str> {
    let address = BETA_EMAIL.trim();
    (!address.is_empty()).then_some(address)
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len() * 2);
    for byte in value.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub(crate) fn mailto_url(address: &str, subject: &str, body: &str) -> String {
    format!(
        "mailto:{}?subject={}&body={}",
        percent_encode(address),
        percent_encode(subject),
        percent_encode(body)
    )
}

/// Open a directory or file in the platform file manager.
pub(crate) fn open_in_file_manager(path: &Path) -> Result<(), String> {
    let mut command = if cfg!(target_os = "windows") {
        let mut c = std::process::Command::new("explorer");
        c.arg(path);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg(path);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(path);
        c
    };
    command.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Hand a `mailto:` URL to the default mail client.
pub(crate) fn open_mailto(url: &str) -> Result<(), String> {
    let mut command = if cfg!(target_os = "windows") {
        let mut c = std::process::Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg(url);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    command.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Export diagnostics into `<data_dir>/diagnostics/`.
pub(crate) fn export_diagnostics(include_audio: bool) -> Result<PathBuf, String> {
    export_diagnostics_to(&crate::storage::data_dir(), None, include_audio)
}

struct Sanitizer {
    pairs: Vec<(String, String)>,
}

impl Sanitizer {
    fn new(data_dir: &Path) -> Self {
        let mut pairs: Vec<(String, String)> = Vec::new();
        let mut add = |raw: &str, tag: &str| {
            let trimmed = raw.trim();
            if trimmed.len() < 3 {
                return;
            }
            let replacement = tag.to_owned();
            let value = trimmed.to_owned();
            if !pairs.iter().any(|(p, _)| p == &value) {
                pairs.push((value, replacement.clone()));
            }
        };
        for dir in [
            Some(data_dir.to_path_buf()),
            dirs::home_dir(),
            dirs::document_dir(),
            dirs::data_dir(),
            dirs::data_local_dir(),
        ]
        .into_iter()
        .flatten()
        {
            let tag = if dir == data_dir { "<DATA>" } else { "<HOME>" };
            let shown = dir.to_string_lossy().into_owned();
            add(&shown, tag);
            if let Ok(canonical) = fs::canonicalize(&dir) {
                add(&canonical.to_string_lossy(), tag);
            }
        }
        for var in ["HOME", "USERPROFILE"] {
            if let Ok(value) = std::env::var(var) {
                add(&value, "<HOME>");
            }
        }
        // Library roots are known sensitive paths; mask them when logs mention them.
        if let Ok(bytes) = fs::read(data_dir.join("library.json")) {
            if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if let Some(roots) = json.get("roots").and_then(|v| v.as_array()) {
                    for root in roots {
                        if let Some(root) = root.as_str() {
                            add(root, "<LIBRARY>");
                            if let Ok(canonical) = fs::canonicalize(root) {
                                add(&canonical.to_string_lossy(), "<LIBRARY>");
                            }
                        }
                    }
                }
            }
        }
        pairs.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
        Self { pairs }
    }

    fn apply(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for (from, to) in &self.pairs {
            if out.contains(from) {
                out = out.replace(from, to);
            }
        }
        out
    }
}

fn truncate_tail(text: &str, max_len: usize) -> String {
    if text.len() <= max_len {
        return text.to_owned();
    }
    let mut start = text.len() - max_len;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    format!("... (truncated)\n{}", &text[start..])
}

fn read_optional_text(path: &Path) -> Option<String> {
    fs::read(path)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn config_summary(settings: &AppSettings, include_audio: bool) -> String {
    let audio = &settings.audio;
    let mp3 = &audio.mp3_enhance;
    format!(
        "application: Shoal {} {} (build {})\n\
         os: {} / {}\n\
         language: {}\n\
         show_quality: {}\n\
         button_tips: {}\n\
         updates.auto: {}\n\
         updates.beta: {}\n\
         audio.readahead_mb: {}\n\
         audio.dsd_mode: {}\n\
         audio.dsd_pcm_ratio: {}\n\
         audio.dop_dsp_policy: {:?}\n\
         audio.output.rate_policy: {:?}\n\
         audio.output.fixed_rate: {}\n\
         audio.output.bit_depth: {:?}\n\
         audio.output.dither: {}\n\
         audio.output.resampler_quality: {:?}\n\
         audio.mp3_enhance.enabled: {}\n\
         audio.mp3_enhance.cutoff: {}\n\
         audio.mp3_enhance.master_mix: {:.2}\n\
         audio.mp3_enhance.air: {:.2}\n\
         audio.mp3_enhance.softness: {:.2}\n\
         audio.mp3_enhance.drive: {:.2}\n\
         audio.mp3_enhance.limiter_ceiling_db: {:.1}\n\
         audio.eq_active: {}\n\
         audio.dsp_active: {}\n\
         audio.leveling.mode: {:?}\n\
         audio.leveling.target_lufs: {:.1}\n\
         audio.volume.mode: {:?}\n\
         audio.volume.muted: {}\n\
         audio.include_device_diagnostics: {}\n",
        crate::version::VERSION,
        crate::version::CHANNEL,
        crate::version::BUILD.unwrap_or("local"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        settings.language,
        settings.show_quality,
        settings.button_tips,
        settings.updates.auto,
        settings.updates.beta,
        audio.readahead_mb_clamped(),
        audio.dsd_mode.key(),
        audio.dsd_pcm_ratio.key(),
        audio.dop_dsp_policy,
        audio.output_format.rate_policy,
        audio.output_format.fixed_rate,
        audio.output_format.bit_depth,
        audio.output_format.dither,
        audio.output_format.resampler_quality,
        mp3.enabled,
        mp3.cutoff_hz
            .map(|hz| format!("{hz} Hz"))
            .unwrap_or_else(|| "auto".to_owned()),
        mp3.master_mix,
        mp3.air,
        mp3.softness,
        mp3.drive,
        mp3.limiter_ceiling_db,
        audio.eq_any_active(),
        audio.dsp_active(),
        audio.leveling.mode,
        audio.leveling.target_lufs,
        audio.volume.mode,
        audio.volume.muted,
        include_audio,
    )
}

fn readme_text(archive_name: &str, include_audio: bool) -> String {
    let mut out = format!(
        "Shoal diagnostics archive\n\
         =========================\n\
         Created: {}\n\
         Version: {} {} (build {})\n\
         OS: {} / {}\n\
         Archive: {archive_name}\n\n\
         Contents:\n\
         - logs/: recent application logs\n\
         - logs/crash-*.txt: recent crash reports (if any)\n\
         - config-summary.txt: safe summary of application and audio settings\n\
         - audio-diag.txt: audio devices and formats\n\n\
         Privacy:\n\
         - Paths to your home folder, application data and music library are replaced\n\
           with <HOME>, <DATA> and <LIBRARY>.\n\
         - The archive does not contain music files.\n\
         - Nothing is sent automatically. Attach this ZIP to the email manually.\n",
        utc_datetime(now_secs()),
        crate::version::VERSION,
        crate::version::CHANNEL,
        crate::version::BUILD.unwrap_or("local"),
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    if !include_audio {
        out.push_str("\nNote: audio device diagnostics were not included in this archive.\n");
    }
    if let Some(email) = beta_email() {
        out.push_str(&format!("\nBeta feedback address: {email}\n"));
    }
    out
}

#[derive(Serialize)]
struct ManifestFile {
    name: String,
    size: usize,
    sha256: String,
}

#[derive(Serialize)]
struct Manifest {
    app: &'static str,
    version: &'static str,
    channel: &'static str,
    build: Option<&'static str>,
    os: &'static str,
    arch: &'static str,
    exported_at: String,
    files: Vec<ManifestFile>,
}

fn unique_archive_path(dir: &Path, file_name: &str) -> PathBuf {
    let mut path = dir.join(file_name);
    if !path.exists() {
        return path;
    }
    let stem = file_name.strip_suffix(".zip").unwrap_or(file_name);
    for suffix in 2..1000 {
        path = dir.join(format!("{stem}-{suffix}.zip"));
        if !path.exists() {
            return path;
        }
    }
    path
}

/// Export to an explicit data directory and destination (used by tests and CLI).
pub(crate) fn export_diagnostics_to(
    data_dir: &Path,
    dest_dir: Option<&Path>,
    include_audio: bool,
) -> Result<PathBuf, String> {
    let timestamp = now_secs();
    let dest = dest_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| data_dir.join("diagnostics"));
    fs::create_dir_all(&dest).map_err(|e| format!("cannot create diagnostics directory: {e}"))?;
    let file_name = format!(
        "shoal-diagnostics-{}-{}.zip",
        crate::version::VERSION,
        utc_compact(timestamp)
    );
    let out_path = unique_archive_path(&dest, &file_name);
    let archive_name = out_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| file_name.clone());

    let sanitizer = Sanitizer::new(data_dir);
    let log_dir = data_dir.join("logs");
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();

    entries.push((
        "README.txt".to_owned(),
        readme_text(&archive_name, include_audio).into_bytes(),
    ));

    // Logs, newest first, capped to the export budget.
    let mut budget = EXPORT_LOG_BUDGET;
    for name in std::iter::once(LOG_NAME.to_owned())
        .chain((1..=LOG_BACKUPS).map(|index| format!("{LOG_NAME}.{index}")))
    {
        let path = log_dir.join(&name);
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if budget == 0 {
            break;
        }
        let slice = if bytes.len() > budget {
            &bytes[bytes.len() - budget..]
        } else {
            &bytes[..]
        };
        budget = budget.saturating_sub(slice.len());
        let text = sanitizer.apply(&String::from_utf8_lossy(slice));
        entries.push((format!("logs/{name}"), text.into_bytes()));
    }

    // Recent crash reports.
    if let Ok(read_dir) = fs::read_dir(&log_dir) {
        let mut crashes: Vec<(String, PathBuf)> = read_dir
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                (name.starts_with("crash-") && name.ends_with(".txt")).then(|| (name, entry.path()))
            })
            .collect();
        crashes.sort_by(|a, b| b.0.cmp(&a.0));
        for (name, path) in crashes.into_iter().take(MAX_CRASH_FILES) {
            if let Some(text) = read_optional_text(&path) {
                entries.push((format!("logs/{name}"), sanitizer.apply(&text).into_bytes()));
            }
        }
    }

    // Optional PCM trace log.
    let trace_path = log_dir.join("pcm-trace.log");
    if let Some(text) = read_optional_text(&trace_path) {
        let text = sanitizer.apply(&truncate_tail(&text, EXPORT_LOG_BUDGET));
        entries.push(("trace/pcm-trace.log".to_owned(), text.into_bytes()));
    }

    // Optional audio device report.
    if include_audio {
        let report = sanitizer.apply(&crate::audio::diagnostics_report());
        entries.push(("audio-diag.txt".to_owned(), report.into_bytes()));
    }

    // Settings without device keys, paths or library contents.
    let settings = fs::read(data_dir.join("settings.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<AppSettings>(&bytes).ok())
        .unwrap_or_default();
    entries.push((
        "config-summary.txt".to_owned(),
        config_summary(&settings, include_audio).into_bytes(),
    ));

    let files: Vec<ManifestFile> = entries
        .iter()
        .map(|(name, bytes)| ManifestFile {
            name: name.clone(),
            size: bytes.len(),
            sha256: {
                let digest = Sha256::digest(bytes);
                digest.iter().map(|b| format!("{b:02x}")).collect()
            },
        })
        .collect();
    let manifest = Manifest {
        app: "Shoal",
        version: crate::version::VERSION,
        channel: crate::version::CHANNEL,
        build: crate::version::BUILD,
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        exported_at: utc_datetime(timestamp),
        files,
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| format!("cannot serialize manifest: {e}"))?;
    entries.push(("manifest.json".to_owned(), manifest_bytes));

    let archive = zip_store(&entries, timestamp);
    fs::write(&out_path, archive).map_err(|e| format!("cannot write archive: {e}"))?;
    log_info("diagnostics", "diagnostics archive exported");
    Ok(out_path)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn dos_datetime(secs: u64) -> (u16, u16) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    let year = year.clamp(1980, 2107) as u16;
    let date = ((year - 1980) << 9) | ((month as u16) << 5) | day as u16;
    let time =
        ((rem / 3600) as u16) << 11 | (((rem % 3600) / 60) as u16) << 5 | ((rem % 60) / 2) as u16;
    (time, date)
}

/// Minimal ZIP writer using the STORE method, UTF-8 names and no extra fields.
fn zip_store(entries: &[(String, Vec<u8>)], timestamp: u64) -> Vec<u8> {
    let (time, date) = dos_datetime(timestamp);
    let mut out = Vec::new();
    let mut central = Vec::new();
    let push_u16 = |buf: &mut Vec<u8>, value: u16| buf.extend_from_slice(&value.to_le_bytes());
    let push_u32 = |buf: &mut Vec<u8>, value: u32| buf.extend_from_slice(&value.to_le_bytes());

    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32(data);
        let size = data.len() as u32;
        let offset = out.len() as u32;

        push_u32(&mut out, 0x0403_4B50);
        push_u16(&mut out, 20);
        push_u16(&mut out, 0x0800); // UTF-8 names
        push_u16(&mut out, 0); // stored
        push_u16(&mut out, time);
        push_u16(&mut out, date);
        push_u32(&mut out, crc);
        push_u32(&mut out, size);
        push_u32(&mut out, size);
        push_u16(&mut out, name_bytes.len() as u16);
        push_u16(&mut out, 0);
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        push_u32(&mut central, 0x0201_4B50);
        push_u16(&mut central, 20); // version made by
        push_u16(&mut central, 20); // version needed
        push_u16(&mut central, 0x0800);
        push_u16(&mut central, 0);
        push_u16(&mut central, time);
        push_u16(&mut central, date);
        push_u32(&mut central, crc);
        push_u32(&mut central, size);
        push_u32(&mut central, size);
        push_u16(&mut central, name_bytes.len() as u16);
        push_u16(&mut central, 0); // extra
        push_u16(&mut central, 0); // comment
        push_u16(&mut central, 0); // disk
        push_u16(&mut central, 0); // internal attrs
        push_u32(&mut central, 0); // external attrs
        push_u32(&mut central, offset);
        central.extend_from_slice(name_bytes);
    }

    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    push_u32(&mut out, 0x0605_4B50);
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u16(&mut out, entries.len() as u16);
    push_u16(&mut out, entries.len() as u16);
    push_u32(&mut out, central_size);
    push_u32(&mut out, central_offset);
    push_u16(&mut out, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "shoal_diag_test_{tag}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn read_zip_store(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
        let eocd = bytes
            .windows(4)
            .rposition(|w| w == [0x50, 0x4B, 0x05, 0x06])
            .expect("EOCD");
        let total = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
        let cd_offset =
            u32::from_le_bytes(bytes[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
        let mut cursor = cd_offset;
        let mut out = Vec::new();
        for _ in 0..total {
            assert_eq!(
                u32::from_le_bytes(bytes[cursor..cursor + 4].try_into().unwrap()),
                0x0201_4B50
            );
            let method = u16::from_le_bytes([bytes[cursor + 10], bytes[cursor + 11]]);
            assert_eq!(method, 0);
            let crc = u32::from_le_bytes(bytes[cursor + 16..cursor + 20].try_into().unwrap());
            let size = u32::from_le_bytes(bytes[cursor + 24..cursor + 28].try_into().unwrap());
            let name_len = u16::from_le_bytes([bytes[cursor + 28], bytes[cursor + 29]]) as usize;
            let extra_len = u16::from_le_bytes([bytes[cursor + 30], bytes[cursor + 31]]) as usize;
            let comment_len = u16::from_le_bytes([bytes[cursor + 32], bytes[cursor + 33]]) as usize;
            let local_offset =
                u32::from_le_bytes(bytes[cursor + 42..cursor + 46].try_into().unwrap()) as usize;
            let name =
                String::from_utf8(bytes[cursor + 46..cursor + 46 + name_len].to_vec()).unwrap();
            assert_eq!(
                u32::from_le_bytes(bytes[local_offset..local_offset + 4].try_into().unwrap()),
                0x0403_4B50
            );
            let local_name_len =
                u16::from_le_bytes([bytes[local_offset + 26], bytes[local_offset + 27]]) as usize;
            let local_extra_len =
                u16::from_le_bytes([bytes[local_offset + 28], bytes[local_offset + 29]]) as usize;
            let data_start = local_offset + 30 + local_name_len + local_extra_len;
            let data = bytes[data_start..data_start + size as usize].to_vec();
            assert_eq!(crc32(&data), crc);
            out.push((name, data));
            cursor += 46 + name_len + extra_len + comment_len;
        }
        out
    }

    #[test]
    fn timestamp_conversion_handles_known_dates() {
        assert_eq!(utc_datetime(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_datetime(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(utc_compact(1_700_000_000), "20231114-221320");
    }

    #[test]
    fn logger_rotates_and_keeps_recent_ring_lines() {
        let dir = temp_dir("logger");
        let mut logger = Logger::with_limits(dir.clone(), 120, 2, 3);
        for i in 0..8 {
            logger.log("INFO", "test", &format!("line-{i}-abcdefghij"));
        }
        assert!(dir.join("shoal.log").is_file());
        assert!(dir.join("shoal.log.1").is_file());
        assert!(dir.join("shoal.log.2").is_file());
        assert!(!dir.join("shoal.log.3").exists());
        let tail = logger.tail();
        assert!(tail.contains("line-7-"));
        assert!(!tail.contains("line-0-"));
        assert_eq!(tail.lines().count(), 3);
        let newest = fs::read_to_string(dir.join("shoal.log")).unwrap();
        assert!(newest.contains("line-7-"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_lines_are_single_line_and_timestamped() {
        let dir = temp_dir("single");
        let mut logger = Logger::with_limits(dir.clone(), 4096, 1, 10);
        logger.log("WARN", "scan", "first\nsecond");
        let text = fs::read_to_string(dir.join("shoal.log")).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains("WARN  [scan] first second"));
        assert!(text.ends_with('\n'));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_crash_marker_is_consumed_once() {
        let dir = temp_dir("crash");
        let name = record_crash_to(&dir, "boom").unwrap();
        assert_eq!(fs::read_to_string(dir.join(&name)).unwrap(), "boom");
        assert_eq!(take_pending_crash_from(&dir), Some(name));
        assert_eq!(take_pending_crash_from(&dir), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_creates_store_zip_with_sanitized_logs() {
        let data = temp_dir("export_data");
        let dest = temp_dir("export_dest");
        let logs = data.join("logs");
        fs::create_dir_all(&logs).unwrap();
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/home/nobody"));
        let sensitive = format!(
            "library root: {}\npath: {}/Music/album.flac\n",
            data.display(),
            home.display()
        );
        fs::write(logs.join("shoal.log"), &sensitive).unwrap();
        fs::write(logs.join("crash-20270101-000000.txt"), &sensitive).unwrap();
        let settings = AppSettings::default();
        fs::write(
            data.join("settings.json"),
            serde_json::to_vec(&settings).unwrap(),
        )
        .unwrap();

        let path = export_diagnostics_to(&data, Some(&dest), false).unwrap();
        assert!(path.starts_with(&dest));
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some("zip"));
        let bytes = fs::read(&path).unwrap();
        let entries = read_zip_store(&bytes);
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"README.txt"));
        assert!(names.contains(&"manifest.json"));
        assert!(names.contains(&"config-summary.txt"));
        assert!(names.contains(&"logs/shoal.log"));
        assert!(names.contains(&"logs/crash-20270101-000000.txt"));
        assert!(!names.contains(&"audio-diag.txt"));

        let log = entries
            .iter()
            .find(|(n, _)| n == "logs/shoal.log")
            .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
            .unwrap();
        assert!(log.contains("<DATA>"));
        assert!(log.contains("<HOME>"));
        assert!(!log.contains(&data.to_string_lossy().into_owned()));
        assert!(!log.contains(&home.to_string_lossy().into_owned()));

        let summary = entries
            .iter()
            .find(|(n, _)| n == "config-summary.txt")
            .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
            .unwrap();
        assert!(summary.contains("audio.include_device_diagnostics: false"));
        assert!(!summary.contains(&data.to_string_lossy().into_owned()));
        let manifest: serde_json::Value = serde_json::from_slice(
            &entries
                .iter()
                .find(|(n, _)| n == "manifest.json")
                .unwrap()
                .1,
        )
        .unwrap();
        assert_eq!(manifest["app"], "Shoal");
        assert!(manifest["files"].as_array().unwrap().len() >= 4);
        let _ = fs::remove_dir_all(&data);
        let _ = fs::remove_dir_all(&dest);
    }

    #[test]
    fn mailto_encodes_utf8_and_reserved_characters() {
        let url = mailto_url("beta@example.org", "Тема письма", "a&b=c\nстрока");
        assert!(url.starts_with("mailto:beta%40example.org?subject="));
        assert!(url.contains("%D0%A2%D0%B5%D0%BC%D0%B0"));
        assert!(url.contains("a%26b%3Dc%0A"));
    }

    #[test]
    fn zip_writer_roundtrips_unicode_names() {
        let entries = vec![
            ("logs/файл.txt".to_owned(), b"hello".to_vec()),
            ("empty.txt".to_owned(), Vec::new()),
        ];
        let bytes = zip_store(&entries, 1_700_000_000);
        let parsed = read_zip_store(&bytes);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, "logs/файл.txt");
        assert_eq!(parsed[0].1, b"hello");
        assert_eq!(parsed[1].1, b"");
    }
}
