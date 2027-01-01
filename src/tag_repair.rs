//! Scanning files for legacy tag encodings and building repair plans.
//!
//! This module is independent of `egui`/`eframe` and never writes files.
//! `scan_paths` walks the requested files/directories safely, reads each
//! primary tag through [`crate::tagging`], detects legacy encodings through
//! [`crate::legacy_text`], and returns a deterministic, serialisable
//! [`RepairPlan`]. Applying a plan is deliberately a separate step.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use encoding_rs::Encoding;
use serde::{Deserialize, Serialize};

use crate::legacy_text::{
    decode_id3_field, detect_id3_legacy_detailed, encoding_report_name, latin1_bytes,
    repair_unicode_mojibake, LegacyDetection,
};
use crate::tagging::{
    read_tags, write_tags, TagData, TagError, TagFormat, TagKind, TagSnapshot, TagWriteOptions,
};

/// Confidence of a repair decision (alias of the pure detector's enum).
pub use crate::legacy_text::RepairConfidence as Confidence;

pub const REPORT_SCHEMA_VERSION: u32 = 1;
pub const REPORT_TOOL_NAME: &str = "shoal-tags";

const DEFAULT_EXTENSIONS: &[&str] = &[
    "flac", "wav", "wave", "rf64", "bwf", "bw64", "w64", "aiff", "aif", "aifc", "afc", "alac",
    "m4a", "mp4", "m4b", "m4p", "m4r", "m4v", "3gp", "mp3", "mp2", "mp1", "ogg", "oga", "opus",
    "spx", "caf", "dsf", "dff", "wv", "ape", "mpc", "mpp", "mp+", "aac",
];

/// Per-file scan status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanStatus {
    Unchanged,
    Candidate,
    NeedsReview,
    Skipped,
    Error,
}

impl ScanStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unchanged => "unchanged",
            Self::Candidate => "candidate",
            Self::NeedsReview => "needs_review",
            Self::Skipped => "skipped",
            Self::Error => "error",
        }
    }
}

impl fmt::Display for ScanStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A proposed text replacement for one tag field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldChange {
    pub field: String,
    pub before: String,
    pub after: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// File identity captured during scan so `apply` can detect external edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FileStamp {
    pub size: u64,
    pub mtime_secs: i64,
    pub mtime_nanos: u32,
}

impl FileStamp {
    pub fn from_metadata(meta: &fs::Metadata) -> Self {
        let (mtime_secs, mtime_nanos) = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|dur| (dur.as_secs() as i64, dur.subsec_nanos()))
            .unwrap_or((0, 0));
        Self {
            size: meta.len(),
            mtime_secs,
            mtime_nanos,
        }
    }
}

/// Scan result for one file, including path context for readable reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileScan {
    pub root: PathBuf,
    pub absolute_path: PathBuf,
    pub relative_path: PathBuf,
    pub directory: PathBuf,
    pub format: TagFormat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_encoding: Option<String>,
    pub confidence: Confidence,
    pub status: ScanStatus,
    #[serde(default)]
    pub changes: Vec<FieldChange>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip)]
    pub file_stamp: Option<FileStamp>,
}

/// Aggregate counters for a scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScanSummary {
    pub scanned: usize,
    pub candidates: usize,
    pub unchanged: usize,
    pub needs_review: usize,
    pub skipped: usize,
    pub errors: usize,
    pub applied: usize,
}

/// Result of `scan_paths`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairPlan {
    pub roots: Vec<PathBuf>,
    pub summary: ScanSummary,
    pub items: Vec<FileScan>,
    #[serde(skip)]
    pub cancelled: bool,
}

/// Snapshot of scan progress, including a linear-time ETA estimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanProgress {
    pub discovered: usize,
    pub processed: usize,
    pub total: usize,
    pub elapsed: Duration,
    pub eta: Option<Duration>,
    pub cancelled: bool,
}

/// Optional progress callback and cooperative cancellation token.
#[derive(Clone, Default)]
pub struct ScanControl {
    cancel: Arc<AtomicBool>,
    progress: Option<Arc<dyn Fn(ScanProgress) + Send + Sync>>,
}

impl fmt::Debug for ScanControl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScanControl")
            .field("cancelled", &self.is_cancelled())
            .field("has_progress", &self.progress.is_some())
            .finish()
    }
}

impl ScanControl {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_progress<F>(mut self, progress: F) -> Self
    where
        F: Fn(ScanProgress) + Send + Sync + 'static,
    {
        self.progress = Some(Arc::new(progress));
        self
    }

    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn emit(&self, progress: ScanProgress) {
        if let Some(callback) = &self.progress {
            callback(progress);
        }
    }
}

/// Versioned JSON report document matching the `shoal-tags` schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairReport {
    pub schema_version: u32,
    pub tool: String,
    pub version: String,
    pub generated_at: String,
    pub roots: Vec<PathBuf>,
    pub summary: ScanSummary,
    pub items: Vec<FileScan>,
}

impl RepairPlan {
    /// Turn the plan into the public JSON report document.
    pub fn to_report(&self) -> RepairReport {
        RepairReport {
            schema_version: REPORT_SCHEMA_VERSION,
            tool: REPORT_TOOL_NAME.to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            generated_at: iso8601_utc_now(),
            roots: self.roots.clone(),
            summary: self.summary,
            items: self.items.clone(),
        }
    }

    /// Pretty-printed JSON report.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&self.to_report())
    }
}

impl RepairReport {
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

/// Options for scanning.
#[derive(Debug, Clone)]
pub struct ScanOptions {
    /// Follow symlinks while traversing (default: false).
    pub follow_symlinks: bool,
    /// Allow network/FUSE paths (default: false).
    pub include_network: bool,
    /// Include read-only files instead of skipping them (default: false).
    pub include_read_only: bool,
    /// Replace the built-in audio extension filter when set.
    pub include_extensions: Option<Vec<String>>,
    /// Paths/subtrees excluded from scanning.
    pub exclude_paths: Vec<PathBuf>,
    /// Worker count; `0` means `min(available_parallelism, 4)`.
    pub jobs: usize,
    /// Manual encoding override; `None` means conservative auto-detection.
    pub forced_encoding: Option<&'static Encoding>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            follow_symlinks: false,
            include_network: false,
            include_read_only: false,
            include_extensions: None,
            exclude_paths: Vec::new(),
            jobs: 0,
            forced_encoding: None,
        }
    }
}

/// Outcome status for a later `apply_plan` operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyStatus {
    Applied,
    Unchanged,
    Skipped,
    NeedsRescan,
    NeedsReview,
    Error,
}

/// Options for `apply_plan`.
#[derive(Debug, Clone)]
pub struct ApplyOptions {
    pub use_id3v23: bool,
    pub keep_id3v1: bool,
    pub include_needs_review: bool,
    pub backup_dir: Option<PathBuf>,
    pub dry_run: bool,
    pub force_encoding: Option<&'static Encoding>,
    pub follow_symlinks: bool,
    pub include_network: bool,
}

impl Default for ApplyOptions {
    fn default() -> Self {
        Self {
            use_id3v23: false,
            keep_id3v1: false,
            include_needs_review: false,
            backup_dir: None,
            dry_run: false,
            force_encoding: None,
            follow_symlinks: false,
            include_network: false,
        }
    }
}

/// Per-file apply result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyItemResult {
    pub root: PathBuf,
    pub absolute_path: PathBuf,
    pub relative_path: PathBuf,
    pub directory: PathBuf,
    pub format: TagFormat,
    pub status: ApplyStatus,
    #[serde(default)]
    pub changes: Vec<FieldChange>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Aggregate apply result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyReport {
    pub roots: Vec<PathBuf>,
    pub summary: ScanSummary,
    pub items: Vec<ApplyItemResult>,
}

impl ApplyReport {
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

/// Scan a single file. The root is the file's parent directory.
pub fn scan_file(path: &Path, opts: &ScanOptions) -> FileScan {
    let absolute = absolutize(path);
    let root = absolute
        .parent()
        .map(normalize_root)
        .unwrap_or_else(|| normalize_root(Path::new(".")));
    scan_file_in_root(&absolute, &root, opts)
}

/// Scan a single file with an explicit library root for relative paths.
pub fn scan_file_in_root(path: &Path, root: &Path, opts: &ScanOptions) -> FileScan {
    let absolute = absolutize(path);
    let root = normalize_root(root);
    let relative = absolute
        .strip_prefix(&root)
        .ok()
        .filter(|rel| !rel.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| {
            PathBuf::from(
                absolute
                    .file_name()
                    .map(|name| name.to_os_string())
                    .unwrap_or_default(),
            )
        });
    let directory = relative.parent().map(Path::to_path_buf).unwrap_or_default();
    let ext_format = format_from_extension(&absolute);

    if !extension_allowed(&absolute, opts) {
        return skipped_scan(
            root,
            absolute,
            relative,
            directory,
            ext_format,
            None,
            "unsupported extension",
        );
    }

    let link_meta = match fs::symlink_metadata(&absolute) {
        Ok(meta) => meta,
        Err(err) => {
            return error_scan(
                root,
                absolute,
                relative,
                directory,
                ext_format,
                None,
                format!("failed to stat file: {err}"),
            );
        }
    };
    if link_meta.file_type().is_symlink() && !opts.follow_symlinks {
        return skipped_scan(
            root,
            absolute,
            relative,
            directory,
            ext_format,
            Some(FileStamp::from_metadata(&link_meta)),
            "symlink",
        );
    }
    let meta = if link_meta.file_type().is_symlink() {
        match fs::metadata(&absolute) {
            Ok(meta) => meta,
            Err(err) => {
                return error_scan(
                    root,
                    absolute,
                    relative,
                    directory,
                    ext_format,
                    None,
                    format!("failed to follow symlink: {err}"),
                );
            }
        }
    } else {
        link_meta
    };
    if !meta.is_file() {
        return skipped_scan(
            root,
            absolute,
            relative,
            directory,
            ext_format,
            Some(FileStamp::from_metadata(&meta)),
            "not a regular file",
        );
    }
    let stamp = FileStamp::from_metadata(&meta);
    if !opts.include_network
        && (is_remote_or_fuse_path(&root)
            || is_remote_or_fuse_path(&absolute)
            || fs::canonicalize(&root)
                .is_ok_and(|resolved| resolved != root && is_remote_or_fuse_path(&resolved)))
    {
        return skipped_scan(
            root,
            absolute,
            relative,
            directory,
            ext_format,
            Some(stamp),
            "network/FUSE path",
        );
    }
    if meta.permissions().readonly() && !opts.include_read_only {
        return skipped_scan(
            root,
            absolute,
            relative,
            directory,
            ext_format,
            Some(stamp),
            "read-only",
        );
    }

    let snapshot = match read_tags(&absolute) {
        Ok(snapshot) => snapshot,
        Err(TagError::UnsupportedFormat) => {
            return skipped_scan(
                root,
                absolute,
                relative,
                directory,
                ext_format,
                Some(stamp),
                "unsupported format",
            );
        }
        Err(err) => {
            return error_scan(
                root,
                absolute,
                relative,
                directory,
                ext_format,
                Some(stamp),
                err.to_string(),
            );
        }
    };
    let format = snapshot.format;
    let Some(tag) = select_primary_tag(&snapshot) else {
        return FileScan {
            root,
            absolute_path: absolute,
            relative_path: relative,
            directory,
            format,
            tag: None,
            detected_encoding: None,
            confidence: Confidence::Low,
            status: ScanStatus::Unchanged,
            changes: Vec::new(),
            warnings: Vec::new(),
            reason: None,
            error: None,
            file_stamp: Some(stamp),
        };
    };
    let tag_name = tag_display_name(tag);
    let analysis = analyze_tag(tag, opts);
    FileScan {
        root,
        absolute_path: absolute,
        relative_path: relative,
        directory,
        format,
        tag: Some(tag_name),
        detected_encoding: analysis.detected_encoding,
        confidence: analysis.confidence,
        status: analysis.status,
        changes: analysis.changes,
        warnings: analysis.warnings,
        reason: analysis.reason,
        error: None,
        file_stamp: Some(stamp),
    }
}

/// Recursively scan `paths`, deduplicating by canonical path and preserving
/// deterministic path order in the resulting plan.
pub fn scan_paths(paths: &[PathBuf], opts: &ScanOptions) -> RepairPlan {
    scan_paths_with_control(paths, opts, &ScanControl::default())
}

/// Like [`scan_paths`], with cooperative cancellation and progress/ETA events.
pub fn scan_paths_with_control(
    paths: &[PathBuf],
    opts: &ScanOptions,
    control: &ScanControl,
) -> RepairPlan {
    let started = Instant::now();
    let excludes = normalize_excludes(&opts.exclude_paths);
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut items_out: Vec<FileScan> = Vec::new();
    let mut candidates: Vec<RawCandidate> = Vec::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();

    for input in paths {
        if control.is_cancelled() {
            break;
        }
        collect_input(
            input,
            opts,
            &excludes,
            control,
            &mut roots,
            &mut items_out,
            &mut candidates,
            &mut visited_dirs,
        );
    }

    if control.is_cancelled() {
        let total = items_out.len() + candidates.len();
        control.emit(ScanProgress {
            discovered: total,
            processed: items_out.len(),
            total,
            elapsed: started.elapsed(),
            eta: None,
            cancelled: true,
        });
        let summary = summarize(&items_out);
        return RepairPlan {
            roots,
            summary,
            items: items_out,
            cancelled: true,
        };
    }

    let mut seen_files: HashSet<PathBuf> = HashSet::new();
    let mut unique: Vec<RawCandidate> = Vec::new();
    for candidate in candidates {
        let key = if candidate.pre_skip_reason.is_some()
            || (!opts.include_network && is_remote_or_fuse_path(&candidate.absolute_path))
        {
            candidate.absolute_path.clone()
        } else {
            fs::canonicalize(&candidate.absolute_path).unwrap_or(candidate.absolute_path.clone())
        };
        if seen_files.insert(key) {
            unique.push(candidate);
        }
    }

    let initial_processed = items_out.len();
    let total = initial_processed + unique.len();
    control.emit(ScanProgress {
        discovered: total,
        processed: initial_processed,
        total,
        elapsed: started.elapsed(),
        eta: None,
        cancelled: false,
    });

    let processed = AtomicUsize::new(initial_processed);
    let mut scanned: Vec<Option<FileScan>> = unique.iter().map(|_| None).collect();
    let worker_count = effective_jobs(opts.jobs).min(unique.len().max(1));
    if !unique.is_empty() && !control.is_cancelled() {
        let next = AtomicUsize::new(0);
        let results = Mutex::new(&mut scanned);
        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(|| loop {
                    if control.is_cancelled() {
                        break;
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(candidate) = unique.get(index) else {
                        break;
                    };
                    let scan = if let Some(reason) = candidate.pre_skip_reason {
                        let directory = candidate
                            .relative_path
                            .parent()
                            .map(Path::to_path_buf)
                            .unwrap_or_default();
                        skipped_scan(
                            candidate.root.clone(),
                            candidate.absolute_path.clone(),
                            candidate.relative_path.clone(),
                            directory,
                            format_from_extension(&candidate.absolute_path),
                            None,
                            reason,
                        )
                    } else {
                        scan_file_in_root(&candidate.absolute_path, &candidate.root, opts)
                    };
                    if let Ok(mut guard) = results.lock() {
                        guard[index] = Some(scan);
                    }
                    let done = processed.fetch_add(1, Ordering::Relaxed) + 1;
                    let elapsed = started.elapsed();
                    let remaining = total.saturating_sub(done);
                    let eta = if done > 0 {
                        Some(Duration::from_secs_f64(
                            elapsed.as_secs_f64() * remaining as f64 / done as f64,
                        ))
                    } else {
                        None
                    };
                    control.emit(ScanProgress {
                        discovered: total,
                        processed: done,
                        total,
                        elapsed,
                        eta,
                        cancelled: control.is_cancelled(),
                    });
                });
            }
        });
    }

    let cancelled = control.is_cancelled();
    let processed_final = processed.load(Ordering::Relaxed).min(total);
    control.emit(ScanProgress {
        discovered: total,
        processed: processed_final,
        total,
        elapsed: started.elapsed(),
        eta: Some(if processed_final >= total {
            Duration::ZERO
        } else {
            Duration::from_secs_f64(
                started.elapsed().as_secs_f64() * total.saturating_sub(processed_final) as f64
                    / processed_final.max(1) as f64,
            )
        }),
        cancelled,
    });

    items_out.extend(scanned.into_iter().flatten());
    items_out.sort_by(|a, b| {
        a.absolute_path
            .cmp(&b.absolute_path)
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });

    let summary = summarize(&items_out);
    RepairPlan {
        roots,
        summary,
        items: items_out,
        cancelled,
    }
}

fn summarize(items: &[FileScan]) -> ScanSummary {
    let mut summary = ScanSummary {
        scanned: items.len(),
        ..ScanSummary::default()
    };
    for item in items {
        match item.status {
            ScanStatus::Unchanged => summary.unchanged += 1,
            ScanStatus::Candidate => summary.candidates += 1,
            ScanStatus::NeedsReview => summary.needs_review += 1,
            ScanStatus::Skipped => summary.skipped += 1,
            ScanStatus::Error => summary.errors += 1,
        }
    }
    summary
}

/// Apply a scan plan to disk.
///
/// Only `Candidate` entries are written. Each file is re-checked against the
/// stamp captured during scanning; stale or read-only files are never
/// modified. Writes go through [`crate::tagging::write_tags`], which performs
/// an atomic temp-file replacement and verifies the result before replacing
/// the original file.
pub fn apply_plan(plan: &RepairPlan, opts: &ApplyOptions) -> ApplyReport {
    let items: Vec<ApplyItemResult> = plan
        .items
        .iter()
        .map(|item| apply_one(item, opts))
        .collect();
    let mut summary = ScanSummary {
        scanned: items.len(),
        ..ScanSummary::default()
    };
    summary.candidates = plan
        .items
        .iter()
        .filter(|item| item.status == ScanStatus::Candidate)
        .count();
    for item in &items {
        match item.status {
            ApplyStatus::Applied => summary.applied += 1,
            ApplyStatus::Unchanged => summary.unchanged += 1,
            ApplyStatus::Skipped | ApplyStatus::NeedsRescan => summary.skipped += 1,
            ApplyStatus::NeedsReview => summary.needs_review += 1,
            ApplyStatus::Error => summary.errors += 1,
        }
    }
    ApplyReport {
        roots: plan.roots.clone(),
        summary,
        items,
    }
}

fn apply_one(item: &FileScan, opts: &ApplyOptions) -> ApplyItemResult {
    match item.status {
        ScanStatus::Unchanged => {
            let mut result = apply_base_result(item);
            result.status = ApplyStatus::Unchanged;
            result
        }
        ScanStatus::Skipped => {
            let mut result = apply_base_result(item);
            result.status = ApplyStatus::Skipped;
            result.reason = item.reason.clone();
            result
        }
        ScanStatus::Error => {
            let mut result = apply_base_result(item);
            result.status = ApplyStatus::Error;
            result.error = item.error.clone().or_else(|| item.reason.clone());
            result
        }
        ScanStatus::NeedsReview => {
            if let Some(encoding) = opts.force_encoding {
                apply_forced_needs_review(item, encoding, opts)
            } else {
                let mut result = apply_base_result(item);
                result.status = ApplyStatus::NeedsReview;
                result.reason = item.reason.clone();
                result
            }
        }
        ScanStatus::Candidate => apply_candidate(item, opts),
    }
}

fn apply_base_result(item: &FileScan) -> ApplyItemResult {
    ApplyItemResult {
        root: item.root.clone(),
        absolute_path: item.absolute_path.clone(),
        relative_path: item.relative_path.clone(),
        directory: item.directory.clone(),
        format: item.format,
        status: ApplyStatus::Skipped,
        changes: item.changes.clone(),
        warnings: item.warnings.clone(),
        reason: None,
        error: None,
    }
}

fn skip_apply(mut result: ApplyItemResult, reason: &str) -> ApplyItemResult {
    result.status = ApplyStatus::Skipped;
    result.reason = Some(reason.to_string());
    result
}

fn rescan_apply(mut result: ApplyItemResult, reason: &str) -> ApplyItemResult {
    result.status = ApplyStatus::NeedsRescan;
    result.reason = Some(reason.to_string());
    result
}

fn error_apply(mut result: ApplyItemResult, error: impl Into<String>) -> ApplyItemResult {
    result.status = ApplyStatus::Error;
    result.error = Some(error.into());
    result
}

fn apply_forced_needs_review(
    item: &FileScan,
    encoding: &'static Encoding,
    opts: &ApplyOptions,
) -> ApplyItemResult {
    let result = apply_base_result(item);
    let link_meta = match fs::symlink_metadata(&item.absolute_path) {
        Ok(meta) => meta,
        Err(err) => return error_apply(result, format!("failed to stat file: {err}")),
    };
    if link_meta.file_type().is_symlink() && !opts.follow_symlinks {
        return skip_apply(result, "symlink");
    }
    let meta = match fs::metadata(&item.absolute_path) {
        Ok(meta) => meta,
        Err(err) => return error_apply(result, format!("failed to stat file: {err}")),
    };
    if meta.permissions().readonly() {
        return skip_apply(result, "read-only");
    }
    if !opts.include_network && is_remote_or_fuse_path(&item.absolute_path) {
        return skip_apply(result, "network/FUSE path");
    }
    if let Some(expected) = item.file_stamp {
        if expected != FileStamp::from_metadata(&meta) {
            return rescan_apply(result, "file changed since scan (mtime/size mismatch)");
        }
    }

    let scan_opts = ScanOptions {
        follow_symlinks: opts.follow_symlinks,
        include_network: opts.include_network,
        include_read_only: false,
        forced_encoding: Some(encoding),
        ..ScanOptions::default()
    };
    let forced = scan_file_in_root(&item.absolute_path, &item.root, &scan_opts);
    match forced.status {
        ScanStatus::Candidate => apply_candidate(&forced, opts),
        ScanStatus::Unchanged => {
            let mut result = apply_base_result(&forced);
            result.status = ApplyStatus::Unchanged;
            result.changes.clear();
            result
        }
        ScanStatus::NeedsReview => {
            let mut result = apply_base_result(&forced);
            result.status = ApplyStatus::NeedsReview;
            result.reason = forced.reason.clone();
            result.changes.clear();
            result
        }
        ScanStatus::Skipped => {
            let mut result = apply_base_result(&forced);
            result.status = ApplyStatus::Skipped;
            result.reason = forced.reason.clone();
            result
        }
        ScanStatus::Error => {
            let mut result = apply_base_result(&forced);
            result.status = ApplyStatus::Error;
            result.error = forced.error.clone().or_else(|| forced.reason.clone());
            result
        }
    }
}

fn apply_candidate(item: &FileScan, opts: &ApplyOptions) -> ApplyItemResult {
    let result = apply_base_result(item);
    if opts.dry_run {
        return skip_apply(result, "dry-run");
    }

    let link_meta = match fs::symlink_metadata(&item.absolute_path) {
        Ok(meta) => meta,
        Err(err) => return error_apply(result, format!("failed to stat file: {err}")),
    };
    if link_meta.file_type().is_symlink() && !opts.follow_symlinks {
        return skip_apply(result, "symlink");
    }
    let meta = match fs::metadata(&item.absolute_path) {
        Ok(meta) => meta,
        Err(err) => return error_apply(result, format!("failed to stat file: {err}")),
    };
    if !meta.is_file() {
        return skip_apply(result, "not a regular file");
    }
    if !opts.include_network && is_remote_or_fuse_path(&item.absolute_path) {
        return skip_apply(result, "network/FUSE path");
    }
    if meta.permissions().readonly() {
        return skip_apply(result, "read-only");
    }
    let current_stamp = FileStamp::from_metadata(&meta);

    let mut snapshot = match read_tags(&item.absolute_path) {
        Ok(snapshot) => snapshot,
        Err(err) => return error_apply(result, err.to_string()),
    };
    let Some(tag_index) = primary_tag_index(&snapshot) else {
        return rescan_apply(result, "tag disappeared since scan");
    };

    let mut missing = false;
    let mut need_write = false;
    for change in &item.changes {
        let tag = &mut snapshot.tags[tag_index];
        let before_position = tag.fields.iter().position(|field| {
            field.key == change.field
                && field.language == change.language
                && field.description == change.description
                && field.value == change.before
        });
        if let Some(position) = before_position {
            tag.fields[position].value = change.after.clone();
            need_write = true;
        } else {
            let already_applied = tag.fields.iter().any(|field| {
                field.key == change.field
                    && field.language == change.language
                    && field.description == change.description
                    && field.value == change.after
            });
            if !already_applied {
                missing = true;
            }
        }
    }
    if missing {
        return rescan_apply(result, "file tags changed since scan");
    }
    if !need_write {
        let mut result = result;
        result.status = ApplyStatus::Unchanged;
        return result;
    }
    if let Some(expected) = item.file_stamp {
        if expected != current_stamp {
            return rescan_apply(result, "file changed since scan (mtime/size mismatch)");
        }
    }

    if let Some(backup_dir) = &opts.backup_dir {
        if let Err(message) = backup_original(&item.absolute_path, &item.relative_path, backup_dir)
        {
            return error_apply(result, message);
        }
    }

    let write_options = TagWriteOptions {
        use_id3v23: opts.use_id3v23,
        keep_id3v1: opts.keep_id3v1,
    };
    match write_tags(&item.absolute_path, &snapshot, &write_options) {
        Ok(report) => {
            let mut result = result;
            result.warnings.extend(report.warnings);
            if report.written {
                if let Err(message) = verify_changes_on_disk(&item.absolute_path, &item.changes) {
                    return error_apply(result, message);
                }
                result.status = ApplyStatus::Applied;
            } else {
                result.status = ApplyStatus::Unchanged;
            }
            result
        }
        Err(err) => error_apply(result, err.to_string()),
    }
}

fn backup_original(path: &Path, relative_path: &Path, backup_dir: &Path) -> Result<(), String> {
    let relative = if relative_path.as_os_str().is_empty() {
        PathBuf::from(path.file_name().unwrap_or_default())
    } else {
        relative_path.to_path_buf()
    };
    if relative
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err("invalid backup path".into());
    }
    let backup_path = backup_dir.join(relative);
    if backup_path == path {
        return Err("backup directory resolves to the source file".to_string());
    }
    if let Some(parent) = backup_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create backup directory: {err}"))?;
    }
    let parent = backup_path.parent().ok_or("missing backup folder")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    fs::copy(path, temp.path()).map_err(|err| format!("failed to create backup: {err}"))?;
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    for n in 0..10000 {
        let mut target = backup_path.clone();
        if n > 0 {
            let mut name = target.file_name().unwrap().to_owned();
            name.push(format!(".{n}"));
            target.set_file_name(name);
        }
        match temp.persist_noclobber(target) {
            Ok(_) => return Ok(()),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => temp = e.file,
            Err(e) => return Err(format!("failed to create backup: {e}")),
        }
    }
    Err("too many backup name collisions".into())
}

fn verify_changes_on_disk(path: &Path, changes: &[FieldChange]) -> Result<(), String> {
    let snapshot = read_tags(path)
        .map_err(|err| format!("post-write verification failed to reread tags: {err}"))?;
    let Some(index) = primary_tag_index(&snapshot) else {
        return Err("post-write verification failed: tag disappeared".to_string());
    };
    let tag = &snapshot.tags[index];
    for field in &tag.fields {
        if field.value.contains('\u{FFFD}') {
            return Err(format!(
                "post-write verification found U+FFFD in field `{}`",
                field.key
            ));
        }
    }
    for change in changes {
        let found = tag.fields.iter().any(|field| {
            field.key == change.field
                && field.language == change.language
                && field.description == change.description
                && field.value == change.after
        });
        if !found {
            return Err(format!(
                "post-write verification failed for field `{}`",
                change.field
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct RawCandidate {
    root: PathBuf,
    absolute_path: PathBuf,
    relative_path: PathBuf,
    pre_skip_reason: Option<&'static str>,
}

fn effective_jobs(configured: usize) -> usize {
    if configured > 0 {
        configured.min(64)
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .clamp(1, 4)
    }
}

fn normalize_excludes(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for path in paths {
        let absolute = absolutize(path);
        let normalized = fs::canonicalize(&absolute).unwrap_or(absolute);
        if !out.contains(&normalized) {
            out.push(normalized);
        }
    }
    out
}

fn is_excluded(path: &Path, excludes: &[PathBuf]) -> bool {
    if excludes.is_empty() {
        return false;
    }
    let absolute = absolutize(path);
    let canonical = fs::canonicalize(&absolute).ok();
    excludes.iter().any(|excluded| {
        absolute == *excluded
            || absolute.starts_with(excluded)
            || canonical
                .as_ref()
                .is_some_and(|canonical| canonical == excluded || canonical.starts_with(excluded))
    })
}

fn push_root(roots: &mut Vec<PathBuf>, root: &Path) {
    let root = normalize_root(root);
    if !roots.contains(&root) {
        roots.push(root);
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_input(
    input: &Path,
    opts: &ScanOptions,
    excludes: &[PathBuf],
    control: &ScanControl,
    roots: &mut Vec<PathBuf>,
    items_out: &mut Vec<FileScan>,
    candidates: &mut Vec<RawCandidate>,
    visited_dirs: &mut HashSet<PathBuf>,
) {
    if control.is_cancelled() {
        return;
    }
    let absolute = absolutize(input);
    let link_meta = match fs::symlink_metadata(&absolute) {
        Ok(meta) => meta,
        Err(err) => {
            let root = absolute
                .parent()
                .map(normalize_root)
                .unwrap_or_else(|| normalize_root(Path::new(".")));
            push_root(roots, &root);
            let relative = PathBuf::from(
                absolute
                    .file_name()
                    .map(|name| name.to_os_string())
                    .unwrap_or_default(),
            );
            let directory = relative.parent().map(Path::to_path_buf).unwrap_or_default();
            items_out.push(error_scan(
                root,
                absolute,
                relative,
                directory,
                format_from_extension(input),
                None,
                format!("failed to access path: {err}"),
            ));
            return;
        }
    };

    if link_meta.file_type().is_symlink() && !opts.follow_symlinks {
        let root = absolute
            .parent()
            .map(normalize_root)
            .unwrap_or_else(|| normalize_root(Path::new(".")));
        push_root(roots, &root);
        match fs::metadata(&absolute) {
            Ok(target) if target.is_file() => {
                if extension_allowed(&absolute, opts) {
                    let relative = PathBuf::from(
                        absolute
                            .file_name()
                            .map(|name| name.to_os_string())
                            .unwrap_or_default(),
                    );
                    let directory = relative.parent().map(Path::to_path_buf).unwrap_or_default();
                    items_out.push(skipped_scan(
                        root,
                        absolute,
                        relative,
                        directory,
                        format_from_extension(input),
                        Some(FileStamp::from_metadata(&target)),
                        "symlink",
                    ));
                }
            }
            _ => {}
        }
        return;
    }

    let meta = if link_meta.file_type().is_symlink() {
        match fs::metadata(&absolute) {
            Ok(meta) => meta,
            Err(err) => {
                let root = absolute
                    .parent()
                    .map(normalize_root)
                    .unwrap_or_else(|| normalize_root(Path::new(".")));
                push_root(roots, &root);
                let relative = PathBuf::from(
                    absolute
                        .file_name()
                        .map(|name| name.to_os_string())
                        .unwrap_or_default(),
                );
                let directory = relative.parent().map(Path::to_path_buf).unwrap_or_default();
                items_out.push(error_scan(
                    root,
                    absolute,
                    relative,
                    directory,
                    format_from_extension(input),
                    None,
                    format!("failed to follow symlink: {err}"),
                ));
                return;
            }
        }
    } else {
        link_meta
    };

    if meta.is_dir() {
        let root = normalize_root(&absolute);
        push_root(roots, &root);
        collect_dir(
            &absolute,
            &root,
            0,
            opts,
            excludes,
            control,
            visited_dirs,
            candidates,
        );
    } else if meta.is_file() {
        let root = absolute
            .parent()
            .map(normalize_root)
            .unwrap_or_else(|| normalize_root(Path::new(".")));
        push_root(roots, &root);
        let relative = absolute
            .strip_prefix(&root)
            .ok()
            .filter(|rel| !rel.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| {
                PathBuf::from(
                    absolute
                        .file_name()
                        .map(|name| name.to_os_string())
                        .unwrap_or_default(),
                )
            });
        candidates.push(RawCandidate {
            root,
            absolute_path: absolute,
            relative_path: relative,
            pre_skip_reason: None,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_dir(
    dir: &Path,
    root: &Path,
    depth: u8,
    opts: &ScanOptions,
    excludes: &[PathBuf],
    control: &ScanControl,
    visited_dirs: &mut HashSet<PathBuf>,
    candidates: &mut Vec<RawCandidate>,
) {
    if control.is_cancelled() || depth > 64 || is_excluded(dir, excludes) {
        return;
    }
    if !opts.include_network && is_remote_or_fuse_path(dir) {
        return;
    }
    let dir_key = if opts.follow_symlinks {
        fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
    } else {
        dir.to_path_buf()
    };
    if !visited_dirs.insert(dir_key) {
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<fs::DirEntry> = read_dir.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        if control.is_cancelled() {
            break;
        }
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        if is_excluded(&path, excludes) {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            if !opts.follow_symlinks {
                if extension_allowed(&path, opts) {
                    if let Ok(target) = fs::metadata(&path) {
                        if target.is_file() {
                            let relative = path
                                .strip_prefix(root)
                                .ok()
                                .filter(|rel| !rel.as_os_str().is_empty())
                                .map(Path::to_path_buf)
                                .unwrap_or_else(|| PathBuf::from(&name));
                            candidates.push(RawCandidate {
                                root: root.to_path_buf(),
                                absolute_path: path,
                                relative_path: relative,
                                pre_skip_reason: Some("symlink"),
                            });
                        }
                    }
                }
                continue;
            }
            let Ok(target) = fs::metadata(&path) else {
                continue;
            };
            if target.is_dir() {
                collect_dir(
                    &path,
                    root,
                    depth + 1,
                    opts,
                    excludes,
                    control,
                    visited_dirs,
                    candidates,
                );
            } else if target.is_file() && extension_allowed(&path, opts) {
                let relative = path
                    .strip_prefix(root)
                    .ok()
                    .filter(|rel| !rel.as_os_str().is_empty())
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| PathBuf::from(&name));
                candidates.push(RawCandidate {
                    root: root.to_path_buf(),
                    absolute_path: path,
                    relative_path: relative,
                    pre_skip_reason: None,
                });
            }
            continue;
        }
        if file_type.is_dir() {
            collect_dir(
                &path,
                root,
                depth + 1,
                opts,
                excludes,
                control,
                visited_dirs,
                candidates,
            );
        } else if file_type.is_file() && extension_allowed(&path, opts) {
            let relative = path
                .strip_prefix(root)
                .ok()
                .filter(|rel| !rel.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from(&name));
            candidates.push(RawCandidate {
                root: root.to_path_buf(),
                absolute_path: path,
                relative_path: relative,
                pre_skip_reason: None,
            });
        }
    }
}

fn skipped_scan(
    root: PathBuf,
    absolute_path: PathBuf,
    relative_path: PathBuf,
    directory: PathBuf,
    format: TagFormat,
    file_stamp: Option<FileStamp>,
    reason: &str,
) -> FileScan {
    FileScan {
        root,
        absolute_path,
        relative_path,
        directory,
        format,
        tag: None,
        detected_encoding: None,
        confidence: Confidence::Low,
        status: ScanStatus::Skipped,
        changes: Vec::new(),
        warnings: Vec::new(),
        reason: Some(reason.to_string()),
        error: None,
        file_stamp,
    }
}

#[allow(clippy::too_many_arguments)]
fn error_scan(
    root: PathBuf,
    absolute_path: PathBuf,
    relative_path: PathBuf,
    directory: PathBuf,
    format: TagFormat,
    file_stamp: Option<FileStamp>,
    error: String,
) -> FileScan {
    FileScan {
        root,
        absolute_path,
        relative_path,
        directory,
        format,
        tag: None,
        detected_encoding: None,
        confidence: Confidence::Low,
        status: ScanStatus::Error,
        changes: Vec::new(),
        warnings: Vec::new(),
        reason: None,
        error: Some(error),
        file_stamp,
    }
}

fn tag_preference(format: TagFormat) -> &'static [TagKind] {
    match format {
        TagFormat::Mp3
        | TagFormat::Aac
        | TagFormat::Wav
        | TagFormat::Aiff
        | TagFormat::Dsf
        | TagFormat::Dff => &[
            TagKind::Id3v2,
            TagKind::Id3v1,
            TagKind::Ape,
            TagKind::RiffInfo,
            TagKind::AiffText,
            TagKind::DffText,
            TagKind::Other,
        ],
        TagFormat::Flac | TagFormat::Ogg | TagFormat::Opus | TagFormat::Speex => &[
            TagKind::VorbisComments,
            TagKind::Ape,
            TagKind::Id3v2,
            TagKind::Id3v1,
            TagKind::Other,
        ],
        TagFormat::Mp4 => &[TagKind::Mp4Ilst, TagKind::Other],
        TagFormat::Ape | TagFormat::WavPack | TagFormat::Musepack => {
            &[TagKind::Ape, TagKind::Id3v2, TagKind::Id3v1, TagKind::Other]
        }
        TagFormat::Unknown => &[],
    }
}

fn primary_tag_index(snapshot: &TagSnapshot) -> Option<usize> {
    for kind in tag_preference(snapshot.format) {
        if let Some(index) = snapshot
            .tags
            .iter()
            .position(|tag| tag.kind == *kind && !tag.fields.is_empty())
        {
            return Some(index);
        }
    }
    if let Some(index) = snapshot.tags.iter().position(|tag| !tag.fields.is_empty()) {
        return Some(index);
    }
    (!snapshot.tags.is_empty()).then_some(0)
}

fn select_primary_tag(snapshot: &TagSnapshot) -> Option<&TagData> {
    primary_tag_index(snapshot).map(|index| &snapshot.tags[index])
}

fn tag_display_name(tag: &TagData) -> String {
    match tag.kind {
        TagKind::Id3v2 => match tag.id3v2_version {
            Some(version) => format!("ID3v{}", version.as_str()),
            None => "ID3v2".to_string(),
        },
        TagKind::Id3v1 => "ID3v1".to_string(),
        TagKind::Ape => "APEv2".to_string(),
        TagKind::VorbisComments => "VorbisComments".to_string(),
        TagKind::Mp4Ilst => "MP4".to_string(),
        TagKind::RiffInfo => "RIFF INFO".to_string(),
        TagKind::AiffText => "AIFF".to_string(),
        TagKind::DffText => "DFF".to_string(),
        TagKind::Lyrics3 => "Lyrics3".to_string(),
        TagKind::Lyrics3v2 => "Lyrics3v2".to_string(),
        TagKind::Other => "Other".to_string(),
    }
}

struct TagAnalysis {
    status: ScanStatus,
    detected_encoding: Option<String>,
    confidence: Confidence,
    changes: Vec<FieldChange>,
    warnings: Vec<String>,
    reason: Option<String>,
}

fn analyze_tag(tag: &TagData, opts: &ScanOptions) -> TagAnalysis {
    let mut per_field: Vec<Option<FieldChange>> = tag.fields.iter().map(|_| None).collect();
    let mut confidence = Confidence::Low;
    let mut detected_encoding: Option<String> = None;

    for (index, field) in tag.fields.iter().enumerate() {
        if field.value.is_empty() || !field.value.chars().any(|ch| ch as u32 > 0xFF) {
            continue;
        }
        if let Some(repaired) = repair_unicode_mojibake(&field.value) {
            if repaired.text != field.value && !repaired.text.contains('\u{FFFD}') {
                per_field[index] = Some(change_for_field(field, repaired.text));
                confidence = combine_confidence(confidence, repaired.confidence);
                if detected_encoding.is_none() {
                    detected_encoding = repaired.encoding.map(str::to_string);
                }
            }
        }
    }

    let raw_fields: Vec<(usize, Vec<u8>)> = tag
        .fields
        .iter()
        .enumerate()
        .filter_map(|(index, field)| {
            if per_field[index].is_some() {
                return None;
            }
            let bytes = latin1_bytes(&field.value)?;
            bytes
                .iter()
                .any(|byte| *byte >= 0x80)
                .then_some((index, bytes))
        })
        .collect();

    if !raw_fields.is_empty() {
        let raw_bytes: Vec<Vec<u8>> = raw_fields.iter().map(|(_, bytes)| bytes.clone()).collect();
        let detection = match opts.forced_encoding {
            Some(encoding) => LegacyDetection::Detected {
                encoding,
                confidence: Confidence::High,
            },
            None => detect_id3_legacy_detailed(&raw_bytes),
        };
        match detection {
            LegacyDetection::Ascii | LegacyDetection::NoLegacyEncoding => {}
            LegacyDetection::NeedsReview { reason } => {
                return TagAnalysis {
                    status: ScanStatus::NeedsReview,
                    detected_encoding: None,
                    confidence: Confidence::Low,
                    changes: Vec::new(),
                    warnings: Vec::new(),
                    reason: Some(reason.to_string()),
                };
            }
            LegacyDetection::Detected {
                encoding,
                confidence: detected_confidence,
            } => {
                let mut raw_changes: Vec<(usize, FieldChange)> = Vec::new();
                let mut decode_failed = false;
                for (index, bytes) in &raw_fields {
                    let Some(decoded) = decode_id3_field(bytes, encoding) else {
                        decode_failed = true;
                        break;
                    };
                    if decoded.contains('\u{FFFD}') {
                        decode_failed = true;
                        break;
                    }
                    if decoded != tag.fields[*index].value {
                        raw_changes.push((*index, change_for_field(&tag.fields[*index], decoded)));
                    }
                }
                if decode_failed {
                    return TagAnalysis {
                        status: ScanStatus::NeedsReview,
                        detected_encoding: None,
                        confidence: Confidence::Low,
                        changes: Vec::new(),
                        warnings: Vec::new(),
                        reason: Some("strict decoding failed for legacy encoding".to_string()),
                    };
                }
                if !raw_changes.is_empty() {
                    for (index, change) in raw_changes {
                        per_field[index] = Some(change);
                    }
                    confidence = detected_confidence;
                    detected_encoding = Some(encoding_report_name(encoding).to_string());
                }
            }
        }
    }

    let changes: Vec<FieldChange> = per_field.into_iter().flatten().collect();
    if changes.is_empty() {
        TagAnalysis {
            status: ScanStatus::Unchanged,
            detected_encoding: None,
            confidence: Confidence::Low,
            changes,
            warnings: Vec::new(),
            reason: None,
        }
    } else {
        TagAnalysis {
            status: ScanStatus::Candidate,
            detected_encoding,
            confidence,
            changes,
            warnings: Vec::new(),
            reason: None,
        }
    }
}

fn change_for_field(field: &crate::tagging::TagField, after: String) -> FieldChange {
    FieldChange {
        field: field.key.clone(),
        before: field.value.clone(),
        after,
        language: field.language.clone(),
        description: field.description.clone(),
    }
}

fn combine_confidence(a: Confidence, b: Confidence) -> Confidence {
    fn rank(value: Confidence) -> u8 {
        match value {
            Confidence::Low => 0,
            Confidence::Medium => 1,
            Confidence::High => 2,
        }
    }
    if rank(a) >= rank(b) {
        a
    } else {
        b
    }
}

fn extension_allowed(path: &Path, opts: &ScanOptions) -> bool {
    let Some(ext) = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.trim_start_matches('.').to_ascii_lowercase())
    else {
        return false;
    };
    match &opts.include_extensions {
        Some(list) => list.iter().any(|candidate| {
            candidate
                .trim()
                .trim_start_matches('.')
                .to_ascii_lowercase()
                == ext
        }),
        None => DEFAULT_EXTENSIONS.contains(&ext.as_str()),
    }
}

fn format_from_extension(path: &Path) -> TagFormat {
    let Some(ext) = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
    else {
        return TagFormat::Unknown;
    };
    match ext.as_str() {
        "mp3" | "mp2" | "mp1" => TagFormat::Mp3,
        "aac" => TagFormat::Aac,
        "flac" => TagFormat::Flac,
        "ogg" | "oga" => TagFormat::Ogg,
        "opus" => TagFormat::Opus,
        "spx" => TagFormat::Speex,
        "mp4" | "m4a" | "m4b" | "m4p" | "m4r" | "m4v" | "3gp" | "alac" => TagFormat::Mp4,
        "wav" | "wave" | "rf64" | "bwf" | "bw64" | "w64" => TagFormat::Wav,
        "aiff" | "aif" | "aifc" | "afc" => TagFormat::Aiff,
        "ape" => TagFormat::Ape,
        "wv" => TagFormat::WavPack,
        "mpc" | "mpp" | "mp+" => TagFormat::Musepack,
        "dsf" => TagFormat::Dsf,
        "dff" => TagFormat::Dff,
        _ => TagFormat::Unknown,
    }
}

fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

fn normalize_root(path: &Path) -> PathBuf {
    // Keep reports and backup paths in the same namespace as directory entries.
    // Canonicalization is reserved for identity, exclusions and safety checks.
    absolutize(path)
}

fn is_remote_or_fuse_path(path: &Path) -> bool {
    #[cfg(windows)]
    if let Some(remote) = crate::windows_remote_path(path) {
        return remote || path.to_string_lossy().contains("kio-fuse");
    }
    let text = path.to_string_lossy();
    let lower = text.to_ascii_lowercase();
    const NETWORK_SCHEMES: &[&str] = &[
        "smb://",
        "cifs://",
        "ftp://",
        "ftps://",
        "sftp://",
        "ssh://",
        "nfs://",
        "afp://",
        "dav://",
        "davs://",
        "webdav://",
        "webdavs://",
    ];
    if NETWORK_SCHEMES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        || text.contains("kio-fuse")
        || text.contains("/gvfs/")
        || text.starts_with("\\\\")
        || text.starts_with("//")
        || text.starts_with("/net/")
    {
        return true;
    }
    #[cfg(target_os = "macos")]
    if text.starts_with("/Volumes/") {
        return true;
    }
    #[cfg(target_os = "linux")]
    if let Some(fstype) = mount_fstype_for(path) {
        let ft = fstype.to_ascii_lowercase();
        if ft.starts_with("fuse")
            || ft.starts_with("nfs")
            || matches!(
                ft.as_str(),
                "autofs"
                    | "cifs"
                    | "smb3"
                    | "sshfs"
                    | "davfs"
                    | "9p"
                    | "ceph"
                    | "glusterfs"
                    | "webdav"
                    | "afs"
            )
        {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn unescape_mount_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let ok = bytes[i + 1..i + 4]
                .iter()
                .all(|byte| (b'0'..=b'7').contains(byte));
            if ok {
                let value = u32::from(bytes[i + 1] - b'0') * 64
                    + u32::from(bytes[i + 2] - b'0') * 8
                    + u32::from(bytes[i + 3] - b'0');
                if let Some(ch) = char::from_u32(value) {
                    out.push(ch);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

#[cfg(target_os = "linux")]
fn mount_fstype_for(path: &Path) -> Option<String> {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let target = target.to_string_lossy();
    let info = fs::read_to_string("/proc/self/mountinfo").ok()?;
    let mut best: Option<(usize, String)> = None;
    for line in info.lines() {
        let Some((pre, post)) = line.split_once(" - ") else {
            continue;
        };
        let pre_fields: Vec<&str> = pre.split_whitespace().collect();
        let post_fields: Vec<&str> = post.split_whitespace().collect();
        let Some(mount_raw) = pre_fields.get(4) else {
            continue;
        };
        let mount_point = unescape_mount_path(mount_raw);
        let fstype = post_fields.first().copied().unwrap_or("").to_string();
        if mount_point == "/" || target.starts_with(mount_point.as_str()) {
            let len = mount_point.len();
            if best.as_ref().is_none_or(|(best_len, _)| len >= *best_len) {
                best = Some((len, fstype));
            }
        }
    }
    best.map(|(_, fstype)| fstype)
}

/// Current UTC timestamp in RFC-3339 second precision (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn iso8601_utc_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = (seconds / 86_400) as i64;
    let rem = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::WINDOWS_1251;
    use lofty::prelude::ItemKey;
    use lofty::tag::{Tag, TagExt, TagType};
    use std::fs;
    use std::path::{Path, PathBuf};

    fn cp1251(text: &str) -> Vec<u8> {
        let (bytes, _, had_errors) = WINDOWS_1251.encode(text);
        assert!(!had_errors, "cannot encode {text:?} as windows-1251");
        bytes.into_owned()
    }

    fn latin1_from_bytes(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| *byte as char).collect()
    }

    fn mp3_frame(index: u8) -> Vec<u8> {
        let mut frame = vec![0u8; 417];
        frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        frame[200] = index;
        frame
    }

    fn mp3_audio() -> Vec<u8> {
        let mut audio = Vec::new();
        for index in 0..2 {
            audio.extend_from_slice(&mp3_frame(index));
        }
        audio
    }

    fn push_padded(out: &mut Vec<u8>, data: &[u8], len: usize) {
        let n = data.len().min(len);
        out.extend_from_slice(&data[..n]);
        out.resize(out.len() + (len - n), 0);
    }

    fn id3v1_block(
        title: &[u8],
        artist: &[u8],
        album: &[u8],
        year: &[u8],
        comment: &[u8],
        track: Option<u8>,
        genre: u8,
    ) -> Vec<u8> {
        let mut block = Vec::with_capacity(128);
        block.extend_from_slice(b"TAG");
        push_padded(&mut block, title, 30);
        push_padded(&mut block, artist, 30);
        push_padded(&mut block, album, 30);
        push_padded(&mut block, year, 4);
        match track {
            Some(track) => {
                push_padded(&mut block, comment, 28);
                block.push(0);
                block.push(track);
            }
            None => push_padded(&mut block, comment, 30),
        }
        block.push(genre);
        assert_eq!(block.len(), 128);
        block
    }

    fn write_legacy_id3v1_mp3(path: &Path) {
        let mut bytes = mp3_audio();
        bytes.extend_from_slice(&id3v1_block(
            &cp1251("Группа крови"),
            &cp1251("Кино"),
            &cp1251("Группа крови"),
            b"1990",
            &cp1251("Легенда"),
            None,
            13,
        ));
        fs::write(path, bytes).expect("write legacy mp3");
    }

    fn write_ambiguous_id3v1_mp3(path: &Path) {
        let mut bytes = mp3_audio();
        bytes.extend_from_slice(&id3v1_block(&cp1251("Я"), &[], &[], b"1990", &[], None, 13));
        fs::write(path, bytes).expect("write ambiguous mp3");
    }

    fn item_key(name: &str) -> ItemKey {
        match name {
            "title" => ItemKey::TrackTitle,
            "artist" => ItemKey::TrackArtist,
            "album" => ItemKey::AlbumTitle,
            "genre" => ItemKey::Genre,
            "comment" => ItemKey::Comment,
            _ => panic!("unsupported test key {name}"),
        }
    }

    fn write_id3v2_fields(path: &Path, fields: &[(&str, &str)]) {
        let mut tag = Tag::new(TagType::Id3v2);
        for (key, value) in fields {
            tag.insert_text(item_key(key), (*value).to_string());
        }
        tag.save_to_path(path, lofty::config::WriteOptions::new())
            .expect("write id3v2 tag");
    }

    fn make_mp3_with_fields(path: &Path, fields: &[(&str, &str)]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, mp3_audio()).expect("write mp3 audio");
        write_id3v2_fields(path, fields);
    }

    #[test]
    fn backup_names_never_replace_prior_originals() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("archive");
        let src = dir.path().join("01.mp3");
        for data in [b"first", b"other"] {
            fs::write(&src, data).unwrap();
            backup_original(&src, Path::new("01.mp3"), &store).unwrap();
        }
        assert_eq!(fs::read(store.join("01.mp3")).unwrap(), b"first");
        assert_eq!(fs::read(store.join("01.mp3.1")).unwrap(), b"other");
        assert!(backup_original(&src, Path::new("../file"), &store).is_err());
    }

    #[test]
    fn explicit_windows_code_pages_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        for (enc, title) in [
            (encoding_rs::WINDOWS_1250, "Łódź"),
            (encoding_rs::WINDOWS_1251, "Песня"),
            (encoding_rs::WINDOWS_1252, "Rock ’n’ Roll"),
            (encoding_rs::WINDOWS_1253, "Αθήνα"),
            (encoding_rs::WINDOWS_1254, "İstanbul"),
            (encoding_rs::WINDOWS_1255, "שלום"),
            (encoding_rs::WINDOWS_1256, "مرحبا"),
            (encoding_rs::WINDOWS_1257, "Rīga"),
            (encoding_rs::WINDOWS_1258, "Đêm"),
        ] {
            let path = dir.path().join(format!("{}.mp3", enc.name()));
            let (raw, _, bad) = enc.encode(title);
            assert!(!bad);
            let mut bytes = mp3_audio();
            bytes.extend_from_slice(&id3v1_block(
                &raw,
                b"Artist",
                b"Album",
                b"2000",
                &[],
                None,
                13,
            ));
            fs::write(&path, &bytes).unwrap();
            let plan = scan_paths(
                std::slice::from_ref(&path),
                &ScanOptions {
                    forced_encoding: Some(enc),
                    ..Default::default()
                },
            );
            assert_eq!(fs::read(&path).unwrap(), bytes);
            let item = &plan.items[0];
            assert_eq!(
                item.status,
                ScanStatus::Candidate,
                "{} {item:?}",
                enc.name()
            );
            assert_eq!(find_change(item, "title").after, title);
            let report = apply_plan(&plan, &ApplyOptions::default());
            assert_eq!(
                report.summary.applied,
                1,
                "{} {:?}",
                enc.name(),
                report.items
            );
            let tags = read_tags(&path).unwrap();
            assert_eq!(
                tags.tag(TagKind::Id3v2)
                    .unwrap()
                    .field("title")
                    .unwrap()
                    .value,
                title
            );
            assert_eq!(extract_mp3_audio(&fs::read(&path).unwrap()), mp3_audio());
            assert_ne!(
                scan_file(&path, &ScanOptions::default()).status,
                ScanStatus::Candidate,
                "{}",
                enc.name()
            );
        }
    }

    #[test]
    fn legacy_id3_roundtrip_matrix() {
        let dir = tempfile::tempdir().unwrap();
        for (enc, title, artist) in [
            (encoding_rs::WINDOWS_1251, "Группа крови", "Кино"),
            (encoding_rs::WINDOWS_1251, "Спокойная ночь", "Кино"),
            (encoding_rs::KOI8_R, "Группа крови", "Кино"),
            (encoding_rs::IBM866, "Группа крови", "Кино"),
            (encoding_rs::WINDOWS_1252, "Don’t stop", "Rock ’n’ Roll"),
            (encoding_rs::SHIFT_JIS, "夜に駆ける", "宇多田ヒカル"),
            (encoding_rs::EUC_JP, "夜に駆ける", "宇多田ヒカル"),
            (encoding_rs::UTF_8, "Группа крови", "Кино"),
        ] {
            let path = dir.path().join(format!("{}-{}.mp3", enc.name(), title));
            let mut bytes = mp3_audio();
            bytes.extend_from_slice(&id3v1_block(
                &enc.encode(title).0,
                &enc.encode(artist).0,
                &[],
                b"1988",
                &[],
                None,
                13,
            ));
            fs::write(&path, bytes).unwrap();
            let plan = scan_paths(std::slice::from_ref(&path), &ScanOptions::default());
            let item = &plan.items[0];
            let manual;
            let plan = if item.status == ScanStatus::NeedsReview {
                assert_eq!(enc, encoding_rs::KOI8_R);
                manual = scan_paths(
                    std::slice::from_ref(&path),
                    &ScanOptions {
                        forced_encoding: Some(enc),
                        ..Default::default()
                    },
                );
                &manual
            } else {
                &plan
            };
            let item = &plan.items[0];
            assert_eq!(item.status, ScanStatus::Candidate);
            assert_eq!(find_change(item, "title").after, title);
            assert_eq!(find_change(item, "artist").after, artist);
            let report = apply_plan(plan, &ApplyOptions::default());
            assert_eq!(report.summary.applied, 1, "{:?}", report.items);
            assert_eq!(extract_mp3_audio(&fs::read(&path).unwrap()), mp3_audio());
            assert_eq!(
                scan_file(&path, &ScanOptions::default()).status,
                ScanStatus::Unchanged
            );
        }
    }

    #[test]
    fn scan_detects_shift_jis_id3v1_with_truncated_tail_without_replacement() {
        let (bytes, _, errors) = encoding_rs::SHIFT_JIS.encode("夜に駆ける宇多田ヒカル夜に駆");
        assert!(!errors);
        let mut title = bytes.into_owned();
        assert_eq!(title.len(), 28);
        title.push(b'A');
        let next = encoding_rs::SHIFT_JIS.encode("夜").0;
        title.push(next[0]);
        assert_eq!(title.len(), 30);

        let artist = encoding_rs::SHIFT_JIS.encode("宇多田ヒカル").0.into_owned();
        let album = encoding_rs::SHIFT_JIS.encode("夜に駆ける").0.into_owned();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("japanese.mp3");
        let mut mp3 = mp3_audio();
        mp3.extend_from_slice(&id3v1_block(
            &title,
            &artist,
            &album,
            b"2020",
            &[],
            None,
            13,
        ));
        fs::write(&path, mp3).unwrap();

        let scan = scan_file(&path, &ScanOptions::default());
        assert_eq!(scan.status, ScanStatus::Candidate);
        assert_eq!(scan.detected_encoding.as_deref(), Some("shift_jis"));
        assert_eq!(scan.confidence, Confidence::High);
        let title_change = find_change(&scan, "title");
        assert_eq!(title_change.after, "夜に駆ける宇多田ヒカル夜に駆A");
        assert!(!title_change.after.contains('\u{FFFD}'));
        assert_eq!(find_change(&scan, "artist").after, "宇多田ヒカル");
        assert_eq!(find_change(&scan, "album").after, "夜に駆ける");
    }

    fn find_change<'a>(scan: &'a FileScan, field: &str) -> &'a FieldChange {
        scan.changes
            .iter()
            .find(|change| change.field == field)
            .unwrap_or_else(|| panic!("missing change for {field:?} in {scan:?}"))
    }

    #[test]
    fn scan_file_detects_cp1251_id3v1_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.mp3");
        write_legacy_id3v1_mp3(&path);

        let scan = scan_file(&path, &ScanOptions::default());
        assert_eq!(scan.status, ScanStatus::Candidate);
        assert_eq!(scan.format, TagFormat::Mp3);
        assert_eq!(scan.tag.as_deref(), Some("ID3v1"));
        assert_eq!(scan.detected_encoding.as_deref(), Some("windows-1251"));
        assert_eq!(scan.confidence, Confidence::High);
        let title = find_change(&scan, "title");
        assert_eq!(title.before, latin1_from_bytes(&cp1251("Группа крови")));
        assert_eq!(title.after, "Группа крови");
        assert_eq!(find_change(&scan, "artist").after, "Кино");
        assert_eq!(scan.root, normalize_root(dir.path()));
        assert_eq!(scan.absolute_path, path);
        assert_eq!(
            scan.absolute_path.canonicalize().unwrap(),
            path.canonicalize().unwrap()
        );
        assert_eq!(scan.relative_path, PathBuf::from("legacy.mp3"));
        assert!(scan.directory.as_os_str().is_empty());
    }

    #[test]
    fn scan_paths_reports_paths_changes_statuses_and_summary_without_writes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let legacy = root.join("Кино/Группа крови/01.mp3");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        write_legacy_id3v1_mp3(&legacy);

        let western = root.join("Western/02.mp3");
        make_mp3_with_fields(
            &western,
            &[
                ("title", "Café"),
                ("artist", "Björk"),
                ("album", "Sigur Rós"),
                ("genre", "Señor"),
            ],
        );

        let ambiguous = root.join("Ambiguous/03.mp3");
        fs::create_dir_all(ambiguous.parent().unwrap()).unwrap();
        write_ambiguous_id3v1_mp3(&ambiguous);

        let broken = root.join("Broken/04.mp3");
        fs::create_dir_all(broken.parent().unwrap()).unwrap();
        fs::write(&broken, b"not an mp3 file").unwrap();

        let bytes_before = fs::read(&legacy).unwrap();
        let mtime_before = fs::metadata(&legacy).unwrap().modified().unwrap();

        let plan = scan_paths(&[root.to_path_buf()], &ScanOptions::default());
        assert_eq!(plan.roots, vec![normalize_root(root)]);
        assert_eq!(plan.items.len(), 4);
        assert_eq!(plan.summary.scanned, 4);
        assert_eq!(plan.summary.candidates, 1);
        assert_eq!(plan.summary.unchanged, 1);
        assert_eq!(plan.summary.needs_review, 1);
        assert_eq!(plan.summary.errors, 1);
        assert_eq!(plan.summary.skipped, 0);
        assert_eq!(plan.summary.applied, 0);

        let legacy_scan = plan
            .items
            .iter()
            .find(|item| item.absolute_path == legacy)
            .expect("legacy scan");
        assert_eq!(legacy_scan.root, normalize_root(root));
        assert_eq!(
            legacy_scan.relative_path,
            PathBuf::from("Кино/Группа крови/01.mp3")
        );
        assert_eq!(legacy_scan.directory, PathBuf::from("Кино/Группа крови"));
        assert_eq!(legacy_scan.status, ScanStatus::Candidate);
        assert_eq!(find_change(legacy_scan, "title").after, "Группа крови");
        assert_eq!(
            legacy_scan.absolute_path,
            normalize_root(root).join("Кино/Группа крови/01.mp3")
        );

        let western_scan = plan
            .items
            .iter()
            .find(|item| item.absolute_path == western)
            .expect("western scan");
        assert_eq!(western_scan.status, ScanStatus::Unchanged);
        assert!(western_scan.changes.is_empty());
        assert_eq!(western_scan.tag.as_deref(), Some("ID3v2.4"));
        assert_eq!(western_scan.detected_encoding, None);

        let ambiguous_scan = plan
            .items
            .iter()
            .find(|item| item.absolute_path == ambiguous)
            .expect("ambiguous scan");
        assert_eq!(ambiguous_scan.status, ScanStatus::NeedsReview);
        assert!(ambiguous_scan.changes.is_empty());
        assert!(ambiguous_scan.reason.is_some());
        assert_eq!(ambiguous_scan.confidence, Confidence::Low);

        let broken_scan = plan
            .items
            .iter()
            .find(|item| item.absolute_path == broken)
            .expect("broken scan");
        assert_eq!(broken_scan.status, ScanStatus::Error);
        assert!(broken_scan.error.is_some());

        assert_eq!(fs::read(&legacy).unwrap(), bytes_before);
        assert_eq!(
            fs::metadata(&legacy).unwrap().modified().unwrap(),
            mtime_before
        );
    }

    #[test]
    fn scan_paths_handles_forced_encoding_for_manual_control() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.mp3");
        write_ambiguous_id3v1_mp3(&path);

        let auto = scan_file(&path, &ScanOptions::default());
        assert_eq!(auto.status, ScanStatus::NeedsReview);

        let forced = ScanOptions {
            forced_encoding: Some(WINDOWS_1251),
            ..ScanOptions::default()
        };
        let scan = scan_file(&path, &forced);
        assert_eq!(scan.status, ScanStatus::Candidate);
        assert_eq!(scan.detected_encoding.as_deref(), Some("windows-1251"));
        assert_eq!(find_change(&scan, "title").after, "Я");
    }

    #[test]
    fn scan_detects_unicode_mojibake_and_leaves_western_text_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let mojibake = dir.path().join("mojibake.mp3");
        make_mp3_with_fields(
            &mojibake,
            &[("title", "РџСЂРёРІРµС‚"), ("artist", "ãƒ†ã‚¹ãƒˆ")],
        );
        let scan = scan_file(&mojibake, &ScanOptions::default());
        assert_eq!(scan.status, ScanStatus::Candidate);
        assert_eq!(scan.confidence, Confidence::High);
        assert!(scan.detected_encoding.is_some());
        assert_eq!(find_change(&scan, "title").after, "Привет");
        assert_eq!(find_change(&scan, "artist").after, "テスト");

        let western = dir.path().join("western.mp3");
        make_mp3_with_fields(
            &western,
            &[
                ("title", "Café"),
                ("artist", "Björk"),
                ("album", "Sigur Rós"),
                ("genre", "Señor"),
            ],
        );
        let scan = scan_file(&western, &ScanOptions::default());
        assert_eq!(scan.status, ScanStatus::Unchanged);
        assert!(scan.changes.is_empty());
    }

    #[test]
    fn scan_paths_skips_symlinks_readonly_excludes_and_extension_filters() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("library");
        fs::create_dir_all(&root).unwrap();

        let candidate = root.join("candidate.mp3");
        write_legacy_id3v1_mp3(&candidate);

        let readonly = root.join("readonly.mp3");
        write_legacy_id3v1_mp3(&readonly);
        let mut perms = fs::metadata(&readonly).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&readonly, perms).unwrap();

        let excluded_dir = root.join("skip-me");
        fs::create_dir_all(&excluded_dir).unwrap();
        write_legacy_id3v1_mp3(&excluded_dir.join("excluded.mp3"));

        let hidden = root.join(".hidden.mp3");
        write_legacy_id3v1_mp3(&hidden);
        fs::write(root.join("notes.txt"), b"not audio").unwrap();

        #[cfg(unix)]
        let symlink_path = {
            use std::os::unix::fs::symlink;
            let outside = base.path().join("outside.mp3");
            write_legacy_id3v1_mp3(&outside);
            let link = root.join("link.mp3");
            symlink(&outside, &link).unwrap();
            link
        };

        let opts = ScanOptions {
            exclude_paths: vec![excluded_dir.clone()],
            ..ScanOptions::default()
        };
        let plan = scan_paths(&[root.clone()], &opts);
        let paths: Vec<_> = plan
            .items
            .iter()
            .map(|item| item.absolute_path.clone())
            .collect();
        assert!(paths.contains(&candidate));
        assert!(paths.contains(&readonly));
        assert!(!paths.contains(&excluded_dir.join("excluded.mp3")));
        assert!(!paths.contains(&hidden));
        let expected_skipped = if cfg!(unix) { 2 } else { 1 };
        assert_eq!(plan.summary.skipped, expected_skipped);

        let readonly_scan = plan
            .items
            .iter()
            .find(|item| item.absolute_path == readonly)
            .unwrap();
        assert_eq!(readonly_scan.status, ScanStatus::Skipped);
        assert_eq!(readonly_scan.reason.as_deref(), Some("read-only"));

        #[cfg(unix)]
        {
            let symlink_scan = plan
                .items
                .iter()
                .find(|item| item.absolute_path == symlink_path)
                .expect("symlink skipped item");
            assert_eq!(symlink_scan.status, ScanStatus::Skipped);
            assert_eq!(symlink_scan.reason.as_deref(), Some("symlink"));

            let followed_opts = ScanOptions {
                follow_symlinks: true,
                exclude_paths: vec![excluded_dir.clone()],
                ..ScanOptions::default()
            };
            let followed = scan_paths(&[root.clone()], &followed_opts);
            let followed_symlink = followed
                .items
                .iter()
                .find(|item| item.relative_path == PathBuf::from("link.mp3"))
                .expect("followed symlink candidate");
            assert_eq!(followed_symlink.status, ScanStatus::Candidate);

            let include_readonly_opts = ScanOptions {
                include_read_only: true,
                exclude_paths: vec![excluded_dir.clone()],
                ..ScanOptions::default()
            };
            let included = scan_paths(&[root.clone()], &include_readonly_opts);
            let readonly_included = included
                .items
                .iter()
                .find(|item| item.absolute_path == readonly)
                .unwrap();
            assert_eq!(readonly_included.status, ScanStatus::Candidate);
        }

        let flac = root.join("song.flac");
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/flac/pcm16_44100_stereo.flac"),
            &flac,
        )
        .unwrap();
        let filtered_opts = ScanOptions {
            include_extensions: Some(vec!["flac".to_string()]),
            ..ScanOptions::default()
        };
        let filtered = scan_paths(&[root.clone()], &filtered_opts);
        assert_eq!(filtered.items.len(), 1);
        assert_eq!(filtered.items[0].absolute_path, flac);

        let mut perms = fs::metadata(&readonly).unwrap().permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            perms.set_mode(0o644);
        }
        #[cfg(not(unix))]
        perms.set_readonly(false);
        fs::set_permissions(&readonly, perms).unwrap();
    }

    #[test]
    fn scan_paths_deduplicates_canonical_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dup.mp3");
        write_legacy_id3v1_mp3(&path);
        let plan = scan_paths(
            &[dir.path().to_path_buf(), path.clone(), path.clone()],
            &ScanOptions::default(),
        );
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.summary.scanned, 1);
        assert_eq!(plan.roots.len(), 1);
    }

    #[test]
    fn scan_paths_parallel_jobs_match_and_do_not_drop_errors() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..12 {
            let path = dir.path().join(format!("track-{index:02}.mp3"));
            write_legacy_id3v1_mp3(&path);
        }
        fs::write(dir.path().join("corrupt.mp3"), b"corrupt").unwrap();

        let sequential = scan_paths(
            &[dir.path().to_path_buf()],
            &ScanOptions {
                jobs: 1,
                ..ScanOptions::default()
            },
        );
        let parallel = scan_paths(
            &[dir.path().to_path_buf()],
            &ScanOptions {
                jobs: 4,
                ..ScanOptions::default()
            },
        );
        assert_eq!(sequential, parallel);
        assert_eq!(sequential.summary.candidates, 12);
        assert_eq!(sequential.summary.errors, 1);
    }

    #[test]
    fn scan_paths_skips_network_paths_until_explicitly_included() {
        let dir = tempfile::tempdir().unwrap();
        let remote_like = dir.path().join("kio-fuse-test/remote.mp3");
        fs::create_dir_all(remote_like.parent().unwrap()).unwrap();
        write_legacy_id3v1_mp3(&remote_like);

        let default_plan = scan_paths(
            &[remote_like.parent().unwrap().to_path_buf()],
            &ScanOptions::default(),
        );
        assert!(default_plan.items.is_empty());

        let included_plan = scan_paths(
            &[remote_like.parent().unwrap().to_path_buf()],
            &ScanOptions {
                include_network: true,
                ..ScanOptions::default()
            },
        );
        assert_eq!(included_plan.items.len(), 1);
        assert_eq!(included_plan.items[0].status, ScanStatus::Candidate);
    }

    #[test]
    fn report_json_has_stable_schema_and_required_path_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.mp3");
        write_legacy_id3v1_mp3(&path);
        let plan = scan_paths(&[dir.path().to_path_buf()], &ScanOptions::default());
        let json = plan.to_json().expect("serialize report");
        let value: serde_json::Value = serde_json::from_str(&json).expect("valid json");

        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["tool"], "shoal-tags");
        assert_eq!(value["version"], env!("CARGO_PKG_VERSION"));
        let generated = value["generated_at"].as_str().unwrap();
        assert!(generated.ends_with('Z'));
        assert_eq!(generated.len(), 20);
        assert!(value["roots"].is_array());
        let summary = &value["summary"];
        for key in [
            "scanned",
            "candidates",
            "unchanged",
            "needs_review",
            "skipped",
            "errors",
            "applied",
        ] {
            assert!(summary.get(key).is_some(), "missing summary.{key}");
        }

        let item = &value["items"][0];
        for key in [
            "root",
            "absolute_path",
            "relative_path",
            "directory",
            "format",
            "detected_encoding",
            "confidence",
            "status",
            "changes",
            "warnings",
        ] {
            assert!(item.get(key).is_some(), "missing item.{key}");
        }
        assert_eq!(item["status"], "candidate");
        assert_eq!(item["format"], "mp3");
        assert_eq!(item["detected_encoding"], "windows-1251");
        let change = &item["changes"][0];
        assert!(change.get("field").is_some());
        assert!(change.get("before").is_some());
        assert!(change.get("after").is_some());
        assert!(item.get("file_stamp").is_none());
    }

    #[test]
    fn iso8601_timestamp_is_rfc3339_utc() {
        let stamp = iso8601_utc_now();
        assert_eq!(stamp.len(), 20);
        assert!(stamp.ends_with('Z'));
        assert_eq!(&stamp[4..5], "-");
        assert_eq!(&stamp[7..8], "-");
        assert_eq!(&stamp[10..11], "T");
        assert_eq!(&stamp[13..14], ":");
        assert_eq!(&stamp[16..17], ":");
        let year: i32 = stamp[..4].parse().unwrap();
        assert!(year >= 2020);
    }

    fn synchsafe_decode(bytes: &[u8]) -> usize {
        ((bytes[0] as usize & 0x7F) << 21)
            | ((bytes[1] as usize & 0x7F) << 14)
            | ((bytes[2] as usize & 0x7F) << 7)
            | (bytes[3] as usize & 0x7F)
    }

    fn extract_mp3_audio(bytes: &[u8]) -> Vec<u8> {
        let start = if bytes.len() >= 10 && &bytes[..3] == b"ID3" {
            10 + synchsafe_decode(&bytes[6..10])
        } else {
            0
        };
        let mut end = bytes.len();
        if end >= start + 128 && &bytes[end - 128..end - 125] == b"TAG" {
            end -= 128;
        }
        bytes[start..end].to_vec()
    }

    #[test]
    fn apply_plan_writes_candidate_is_idempotent_and_scan_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("Кино/01.mp3");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_legacy_id3v1_mp3(&path);
        let original = fs::read(&path).unwrap();

        let plan = scan_paths(&[root.to_path_buf()], &ScanOptions::default());
        assert_eq!(plan.summary.candidates, 1);
        let report = apply_plan(&plan, &ApplyOptions::default());
        assert_eq!(report.summary.applied, 1);
        assert_eq!(report.summary.errors, 0);
        assert_eq!(report.items.len(), 1);
        let result = &report.items[0];
        assert_eq!(result.status, ApplyStatus::Applied);
        assert_eq!(result.absolute_path, path);
        assert_eq!(result.relative_path, PathBuf::from("Кино/01.mp3"));
        assert_eq!(result.directory, PathBuf::from("Кино"));
        assert!(!result.changes.is_empty());

        let bytes_after = fs::read(&path).unwrap();
        assert_ne!(bytes_after, original);
        assert_eq!(extract_mp3_audio(&original), mp3_audio());
        assert_eq!(extract_mp3_audio(&bytes_after), mp3_audio());
        let snapshot = read_tags(&path).unwrap();
        let tag = select_primary_tag(&snapshot).unwrap();
        assert_eq!(
            tag.fields
                .iter()
                .find(|field| field.key == "title")
                .unwrap()
                .value,
            "Группа крови"
        );

        let clean_plan = scan_paths(&[root.to_path_buf()], &ScanOptions::default());
        assert_eq!(clean_plan.summary.candidates, 0);
        assert_eq!(clean_plan.summary.unchanged, 1);
        let clean_report = apply_plan(&clean_plan, &ApplyOptions::default());
        assert_eq!(clean_report.summary.applied, 0);
        assert_eq!(clean_report.items[0].status, ApplyStatus::Unchanged);
        assert_eq!(fs::read(&path).unwrap(), bytes_after);

        let mtime = fs::metadata(&path).unwrap().modified().unwrap();
        let repeat_report = apply_plan(&plan, &ApplyOptions::default());
        assert_eq!(repeat_report.summary.applied, 0);
        assert_eq!(repeat_report.items[0].status, ApplyStatus::Unchanged);
        assert_eq!(fs::read(&path).unwrap(), bytes_after);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), mtime);
    }

    #[test]
    fn apply_plan_dry_run_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.mp3");
        write_legacy_id3v1_mp3(&path);
        let before = fs::read(&path).unwrap();
        let mtime = fs::metadata(&path).unwrap().modified().unwrap();

        let plan = scan_paths(&[dir.path().to_path_buf()], &ScanOptions::default());
        let report = apply_plan(
            &plan,
            &ApplyOptions {
                dry_run: true,
                ..ApplyOptions::default()
            },
        );
        assert_eq!(report.summary.applied, 0);
        assert_eq!(report.items[0].status, ApplyStatus::Skipped);
        assert_eq!(report.items[0].reason.as_deref(), Some("dry-run"));
        assert!(!report.items[0].changes.is_empty());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), mtime);
    }

    #[test]
    fn apply_plan_backup_preserves_original_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("A/01.mp3");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_legacy_id3v1_mp3(&path);
        let original = fs::read(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o640);
            fs::set_permissions(&path, perms).unwrap();
        }

        let plan = scan_paths(&[root.to_path_buf()], &ScanOptions::default());
        let backup_dir = dir.path().join("backups");
        let report = apply_plan(
            &plan,
            &ApplyOptions {
                backup_dir: Some(backup_dir.clone()),
                ..ApplyOptions::default()
            },
        );
        assert_eq!(report.summary.applied, 1);
        assert_eq!(report.items[0].status, ApplyStatus::Applied);

        let backup_path = backup_dir.join("A/01.mp3");
        assert_eq!(fs::read(&backup_path).unwrap(), original);
        assert_ne!(fs::read(&path).unwrap(), original);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o640
            );
            assert_eq!(
                fs::metadata(&backup_path).unwrap().permissions().mode() & 0o777,
                0o640
            );
        }
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".shoal-tags-")
            })
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn apply_plan_skips_stale_readonly_and_preserves_errors() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("stale.mp3");
        write_legacy_id3v1_mp3(&path);
        let plan = scan_paths(&[root.to_path_buf()], &ScanOptions::default());
        let mut modified = fs::read(&path).unwrap();
        modified.push(0);
        fs::write(&path, &modified).unwrap();
        let report = apply_plan(&plan, &ApplyOptions::default());
        assert_eq!(report.items[0].status, ApplyStatus::NeedsRescan);
        assert_eq!(report.summary.skipped, 1);
        assert_eq!(fs::read(&path).unwrap(), modified);

        let readonly = root.join("readonly.mp3");
        write_legacy_id3v1_mp3(&readonly);
        let readonly_plan = scan_paths(&[readonly.clone()], &ScanOptions::default());
        let readonly_before = fs::read(&readonly).unwrap();
        let mut perms = fs::metadata(&readonly).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&readonly, perms).unwrap();
        let readonly_report = apply_plan(&readonly_plan, &ApplyOptions::default());
        assert_eq!(readonly_report.items[0].status, ApplyStatus::Skipped);
        assert_eq!(
            readonly_report.items[0].reason.as_deref(),
            Some("read-only")
        );
        assert_eq!(fs::read(&readonly).unwrap(), readonly_before);
        let mut perms = fs::metadata(&readonly).unwrap().permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            perms.set_mode(0o644);
        }
        #[cfg(not(unix))]
        perms.set_readonly(false);
        fs::set_permissions(&readonly, perms).unwrap();

        let broken = root.join("broken.mp3");
        fs::write(&broken, b"not audio").unwrap();
        let broken_plan = scan_paths(&[broken.clone()], &ScanOptions::default());
        assert_eq!(broken_plan.items[0].status, ScanStatus::Error);
        let broken_report = apply_plan(&broken_plan, &ApplyOptions::default());
        assert_eq!(broken_report.items[0].status, ApplyStatus::Error);
        assert!(broken_report.items[0].error.is_some());
        assert_eq!(fs::read(&broken).unwrap(), b"not audio");
    }

    #[test]
    fn apply_plan_id3v23_keep_id3v1_and_forced_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let v23_path = root.join("v23.mp3");
        write_legacy_id3v1_mp3(&v23_path);
        let plan = scan_paths(&[root.to_path_buf()], &ScanOptions::default());
        let report = apply_plan(
            &plan,
            &ApplyOptions {
                use_id3v23: true,
                keep_id3v1: true,
                ..ApplyOptions::default()
            },
        );
        assert_eq!(report.items[0].status, ApplyStatus::Applied);
        let raw = fs::read(&v23_path).unwrap();
        assert_eq!(&raw[..4], b"ID3\x03");
        let snapshot = read_tags(&v23_path).unwrap();
        let v2 = snapshot.tag(TagKind::Id3v2).expect("id3v2");
        assert_eq!(v2.id3v2_version, Some(crate::tagging::Id3v2Version::V3));
        assert_eq!(
            v2.fields
                .iter()
                .find(|field| field.key == "title")
                .unwrap()
                .value,
            "Группа крови"
        );
        let v1 = snapshot.tag(TagKind::Id3v1).expect("kept id3v1");
        let v1_title = v1.fields.iter().find(|field| field.key == "title").unwrap();
        assert_eq!(
            crate::legacy_text::latin1_bytes(&v1_title.value)
                .map(|bytes| crate::legacy_text::decode_id3_field(&bytes, WINDOWS_1251))
                .flatten()
                .as_deref(),
            Some("Группа крови")
        );

        let forced_path = root.join("forced.mp3");
        write_ambiguous_id3v1_mp3(&forced_path);
        let forced_plan = scan_paths(&[forced_path.clone()], &ScanOptions::default());
        assert_eq!(forced_plan.items[0].status, ScanStatus::NeedsReview);
        let before = fs::read(&forced_path).unwrap();
        let needs_review = apply_plan(&forced_plan, &ApplyOptions::default());
        assert_eq!(needs_review.items[0].status, ApplyStatus::NeedsReview);
        assert_eq!(fs::read(&forced_path).unwrap(), before);

        let forced_report = apply_plan(
            &forced_plan,
            &ApplyOptions {
                force_encoding: Some(WINDOWS_1251),
                ..ApplyOptions::default()
            },
        );
        assert_eq!(forced_report.items[0].status, ApplyStatus::Applied);
        let snapshot = read_tags(&forced_path).unwrap();
        let tag = select_primary_tag(&snapshot).unwrap();
        assert_eq!(
            tag.fields
                .iter()
                .find(|field| field.key == "title")
                .unwrap()
                .value,
            "Я"
        );
    }

    #[test]
    fn apply_plan_mojibake_and_backup_error_leaves_original_intact() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("mojibake.mp3");
        make_mp3_with_fields(&path, &[("title", "РџСЂРёРІРµС‚"), ("artist", "ãƒ†ã‚¹ãƒˆ")]);
        let plan = scan_paths(&[root.to_path_buf()], &ScanOptions::default());
        assert_eq!(plan.items[0].status, ScanStatus::Candidate);
        let report = apply_plan(&plan, &ApplyOptions::default());
        assert_eq!(report.items[0].status, ApplyStatus::Applied);
        let snapshot = read_tags(&path).unwrap();
        let tag = select_primary_tag(&snapshot).unwrap();
        assert_eq!(
            tag.fields
                .iter()
                .find(|field| field.key == "title")
                .unwrap()
                .value,
            "Привет"
        );
        assert_eq!(
            tag.fields
                .iter()
                .find(|field| field.key == "artist")
                .unwrap()
                .value,
            "テスト"
        );
        let after = scan_paths(&[root.to_path_buf()], &ScanOptions::default());
        assert_eq!(after.summary.candidates, 0);
        assert_eq!(after.summary.unchanged, 1);

        let failure_path = root.join("backup-fail.mp3");
        write_legacy_id3v1_mp3(&failure_path);
        let failure_plan = scan_paths(&[failure_path.clone()], &ScanOptions::default());
        let original = fs::read(&failure_path).unwrap();
        let blocker = dir.path().join("blocker");
        fs::write(&blocker, b"not a directory").unwrap();
        let failed = apply_plan(
            &failure_plan,
            &ApplyOptions {
                backup_dir: Some(blocker),
                ..ApplyOptions::default()
            },
        );
        assert_eq!(failed.items[0].status, ApplyStatus::Error);
        assert!(failed.items[0].error.is_some());
        assert_eq!(fs::read(&failure_path).unwrap(), original);
    }

    #[test]
    fn apply_report_json_contains_paths_changes_and_status() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.mp3");
        write_legacy_id3v1_mp3(&path);
        let plan = scan_paths(&[dir.path().to_path_buf()], &ScanOptions::default());
        let report = apply_plan(&plan, &ApplyOptions::default());
        let json = report.to_json().expect("serialize apply report");
        let value: serde_json::Value = serde_json::from_str(&json).expect("valid json");
        assert_eq!(value["summary"]["applied"], 1);
        let item = &value["items"][0];
        for key in [
            "root",
            "absolute_path",
            "relative_path",
            "directory",
            "format",
            "status",
            "changes",
            "warnings",
        ] {
            assert!(item.get(key).is_some(), "missing apply item.{key}");
        }
        assert_eq!(item["status"], "applied");
        let change = &item["changes"][0];
        assert!(change.get("field").is_some());
        assert!(change.get("before").is_some());
        assert!(change.get("after").is_some());
    }

    #[test]
    fn scan_paths_reports_progress_eta_and_final_total() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..5 {
            write_legacy_id3v1_mp3(&dir.path().join(format!("track-{index}.mp3")));
        }
        let events: Arc<Mutex<Vec<ScanProgress>>> = Arc::new(Mutex::new(Vec::new()));
        let collected = Arc::clone(&events);
        let control = ScanControl::new().with_progress(move |progress| {
            collected.lock().unwrap().push(progress);
        });
        let plan = scan_paths_with_control(
            &[dir.path().to_path_buf()],
            &ScanOptions {
                jobs: 1,
                ..ScanOptions::default()
            },
            &control,
        );
        assert!(!plan.cancelled);
        assert_eq!(plan.items.len(), 5);
        let events = events.lock().unwrap();
        assert_eq!(events.first().unwrap().processed, 0);
        assert!(events.first().unwrap().eta.is_none());
        let last = events.last().unwrap();
        assert_eq!(last.total, 5);
        assert_eq!(last.processed, 5);
        assert_eq!(last.discovered, 5);
        assert_eq!(last.eta, Some(Duration::ZERO));
        assert!(!last.cancelled);
        assert!(events
            .windows(2)
            .all(|window| window[0].processed <= window[1].processed));
    }

    #[test]
    fn scan_paths_cooperative_cancellation_stops_and_marks_plan() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..20 {
            write_legacy_id3v1_mp3(&dir.path().join(format!("track-{index}.mp3")));
        }
        let control = ScanControl::new();
        control.cancel();
        let stopped = scan_paths_with_control(
            &[dir.path().to_path_buf()],
            &ScanOptions::default(),
            &control,
        );
        assert!(stopped.cancelled);
        assert!(stopped.items.is_empty());

        let control = ScanControl::new();
        let cancel = control.cancel_handle();
        let control = control.with_progress(move |progress| {
            if progress.processed >= 1 && progress.total > 1 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        let partial = scan_paths_with_control(
            &[dir.path().to_path_buf()],
            &ScanOptions {
                jobs: 1,
                ..ScanOptions::default()
            },
            &control,
        );
        assert!(partial.cancelled);
        assert!(!partial.items.is_empty());
        assert!(partial.items.len() < 20);
    }

    #[test]
    #[ignore = "creates many temporary files; run explicitly for performance smoke"]
    fn benchmark_scan_large_collection() {
        let count: usize = std::env::var("SHOAL_TAGS_BENCH_FILES")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(10_000);
        let dir = tempfile::tempdir().unwrap();
        for index in 0..count {
            let folder = dir.path().join(format!("folder-{:03}", index / 100));
            fs::create_dir_all(&folder).unwrap();
            let path = folder.join(format!("track-{index:05}.mp3"));
            let mut bytes = mp3_audio();
            bytes.extend_from_slice(&id3v1_block(
                &cp1251("Группа крови"),
                &cp1251("Кино"),
                &cp1251("Группа крови"),
                b"1990",
                &[],
                None,
                13,
            ));
            fs::write(path, bytes).unwrap();
        }
        let started = Instant::now();
        let plan = scan_paths(&[dir.path().to_path_buf()], &ScanOptions::default());
        let elapsed = started.elapsed();
        let rss = fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|status| {
                status
                    .lines()
                    .find(|line| line.starts_with("VmRSS:"))
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "VmRSS: n/a".to_string());
        eprintln!(
            "scanned {} files in {:?} (candidates={}, {rss})",
            plan.summary.scanned, elapsed, plan.summary.candidates
        );
        assert_eq!(plan.summary.scanned, count);
        assert_eq!(plan.summary.candidates, count);
    }
}
