use super::*;

#[derive(Clone, Copy, Debug)]
pub(crate) struct ScanProgressView {
    pub preparing: bool,
    pub discovered: usize,
    pub total: usize,
    pub processed: usize,
    pub percent: usize,
    pub eta_secs: Option<f64>,
}

impl ShoalApp {
    pub(crate) fn scan_progress_view(&self) -> Option<ScanProgressView> {
        if !self.scanning {
            return None;
        }
        let snap = self.scan_progress.snapshot();
        let percent = if snap.total > 0 {
            snap.processed.min(snap.total) * 100 / snap.total
        } else {
            0
        };
        let elapsed = self.scan_started.elapsed().as_secs_f64();
        let eta_secs = if !snap.preparing && snap.total > 0 && snap.processed > 0 {
            let remaining = snap.total.saturating_sub(snap.processed);
            (remaining > 0).then(|| elapsed * remaining as f64 / snap.processed as f64)
        } else {
            None
        };
        Some(ScanProgressView {
            preparing: snap.preparing,
            discovered: snap.discovered,
            total: snap.total,
            processed: snap.processed,
            percent,
            eta_secs,
        })
    }
    // ── Scanning / importing ──────────────────────────────────────────
    pub(super) fn start_scan(&mut self, paths: Vec<PathBuf>, label: String) {
        if self.manager.busy() || self.encoding_window.writing.is_some() {
            self.show_toast(crate::i18n::t("cat.busy"), ToastKind::Info);
            return;
        }
        let mut existing: Vec<PathBuf> = Vec::new();
        let mut missing = false;
        for p in paths {
            let remote = crate::model::is_remote_or_fuse_path(&p);
            let p = if remote || p.exists() {
                p
            } else {
                expand_tilde(&p.to_string_lossy())
            };
            if !remote && !p.exists() {
                missing = true;
                continue;
            }
            let resolved = if remote {
                // Never stat/canonicalize an SMB/FUSE path on the UI thread;
                // the scanner probes it in the background with a stall timeout.
                self.library.add_root(&p);
                p
            } else if p.is_dir() {
                let dir = std::fs::canonicalize(&p).unwrap_or(p);
                self.library.add_root(&dir);
                dir
            } else {
                std::fs::canonicalize(&p).unwrap_or(p)
            };
            if !existing.contains(&resolved) {
                existing.push(resolved);
            }
        }
        if existing.is_empty() {
            let _ = missing;
            self.add_error = Some(crate::i18n::t("modal.error_path_not_found").to_owned());
            return;
        }
        self.add_modal_open = false;
        self.add_error = None;
        self.scanning = true;
        self.scan_label = label;
        // Stop any previous background scan before replacing the receiver.
        self.scan_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.scan_cancel = cancel.clone();
        let progress = Arc::new(ScanProgress::new());
        self.scan_progress = progress.clone();
        self.scan_started = Instant::now();
        let known: std::collections::HashMap<PathBuf, crate::model::FileStamp> = self
            .library
            .tracks
            .iter()
            .filter(|t| t.playlist_path.is_none())
            .filter(|t| t.file_identity.is_some() && t.tags_scanned)
            .filter_map(|t| t.path.as_ref().map(|path| (path.clone(), t.file_stamp())))
            .collect();
        crate::diagnostics::log_info("scan", format!("scan started roots={}", existing.len()));
        let (tx, rx) = channel::<ScanReport>();
        std::thread::spawn(move || {
            let report = crate::model::scan_paths_incremental(
                &existing,
                &known,
                Some(&cancel),
                Some(progress.as_ref()),
            );
            let _ = tx.send(report);
        });
        self.scan_rx = Some(rx);
    }

    pub(crate) fn cancel_scan(&mut self) {
        if !self.scanning {
            return;
        }
        self.scan_cancel.store(true, Ordering::Relaxed);
        self.scan_rx = None;
        self.scanning = false;
        crate::diagnostics::log_info("scan", "cancelled");
    }

    pub(super) fn poll_scan(&mut self) {
        let Some(rx) = &self.scan_rx else { return };
        match rx.try_recv() {
            Ok(report) => {
                self.scan_rx = None;
                self.scanning = false;
                if !report.cancelled {
                    self.finish_import(report);
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.scan_rx = None;
                self.scanning = false;
                crate::diagnostics::log_error("scan", "scan worker disconnected");
                self.show_toast(crate::i18n::t("toast.scan_failed"), ToastKind::Error);
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    pub(crate) fn invalidate_interface_scan(&mut self) {
        // Scanner reports contain translated diagnostics, including driver messages.
        self.interface_scan_rx = None;
        self.interface_scanning = false;
        self.interface_scan_at = None;
        self.interface_scan_error = None;
        self.interface_reports.clear();
    }

    pub(crate) fn start_interface_scan(&mut self) {
        if self.interface_scanning {
            return;
        }
        self.interface_scanning = true;
        self.interface_scan_error = None;
        let (tx, rx) = channel::<crate::audio::InterfaceScanReport>();
        std::thread::spawn(move || {
            let report = crate::audio::scan_output_interfaces();
            let _ = tx.send(report);
        });
        self.interface_scan_rx = Some(rx);
    }

    pub(crate) fn poll_interface_scan(&mut self) {
        let Some(rx) = &self.interface_scan_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(report) => {
                self.interface_scan_rx = None;
                self.interface_scanning = false;
                self.interface_scan_at = Some(report.scanned_at);
                self.interface_reports = report.interfaces;
                self.interface_scan_error = None;
            }
            Err(TryRecvError::Disconnected) => {
                self.interface_scan_rx = None;
                self.interface_scanning = false;
                self.interface_scan_error = Some(crate::i18n::t("scanner.failed").to_string());
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    fn finish_import(&mut self, mut report: ScanReport) {
        let mut notes: Vec<String> = Vec::new();
        if report.dsd_found > 0 {
            notes.push(tr!("scan.dsd_files", count = report.dsd_found));
        }
        if report.skipped_files > 0 {
            notes.push(tr!("scan.skipped_files", count = report.skipped_files));
        }
        let suffix = if notes.is_empty() {
            String::new()
        } else {
            format!(" {}", notes.join(", "))
        };

        if !report.has_scan_result() {
            let msg = if report.scanned_files == 0 {
                crate::i18n::t("scan.no_audio_found").to_owned()
            } else {
                tr!("scan.read_failed", count = report.skipped_files.max(1))
            };
            self.show_toast(msg, ToastKind::Warn);
            self.library.rebuild_folder_tree();
            self.persist_library();
            return;
        }

        self.cancel_prepared_next();
        let previous_roots: HashSet<_> = self
            .library
            .folder_tree
            .iter()
            .map(|n| n.path.clone())
            .collect();
        let update = self.library.apply_scan(&mut report);
        let added = update.added_ids.len();
        crate::diagnostics::log_info(
            "scan",
            format!(
                "scan finished added={} updated={} removed={} moved={} skipped={}",
                added,
                update.updated_ids.len(),
                update.removed_ids.len(),
                update.moved_ids.len(),
                report.skipped_files
            ),
        );
        let added_ids = update.added_ids.clone();
        let had_demo = update.had_demo;
        for id in update
            .updated_ids
            .iter()
            .chain(update.removed_ids.iter())
            .chain(update.moved_ids.iter())
        {
            self.cover_cache.remove(*id);
        }
        for id in update.updated_ids.iter().chain(&update.removed_ids) {
            crate::storage::remove_cached_cover(*id);
        }
        let removed_set: HashSet<u64> = update.removed_ids.iter().copied().collect();
        if !removed_set.is_empty() {
            let was_playing = self.is_playing;
            self.queue.retain(|id| !removed_set.contains(id));
            if self.queue_pos >= self.queue.len() {
                self.queue_pos = self.queue.len().saturating_sub(1);
            }
            if self
                .current_id
                .is_some_and(|current| removed_set.contains(&current))
            {
                self.engine = None;
                self.gapless_engine_armed_for = None;
                self.is_playing = false;
                self.position = 0.0;
                self.current_id = self.queue.get(self.queue_pos).copied().or_else(|| {
                    if self.prior_modes.is_some() {
                        None
                    } else {
                        self.library.tracks.first().map(|t| t.id)
                    }
                });
                if let Some(next) = self.current_id {
                    if was_playing {
                        self.start_track(next, 0.0, true);
                    }
                }
            }
        }

        if had_demo {
            self.engine = None;
            self.gapless_engine_armed_for = None;
            self.engine_error = None;
            self.using_fallback = false;
            self.is_playing = false;
            self.position = 0.0;
            self.restore_queue_modes();
            self.play_next.clear();
            self.queue = self.library.tracks.iter().map(|t| t.id).collect();
            self.queue_pos = 0;
            self.current_id = self.queue.first().copied();
            self.clear_detail_selections();
            self.view = View::Library;
            self.scrubbing = false;
            self.show_toast(
                tr!("import.demo_replaced", added = added, suffix = suffix),
                ToastKind::Success,
            );
        } else {
            // A browse queue contains only the IDs selected at playback start.
            if self.prior_modes.is_none() {
                let mut added_set: HashSet<u64> = added_ids.iter().copied().collect();
                for id in &self.queue {
                    added_set.remove(id);
                }
                self.queue
                    .extend(added_ids.iter().copied().filter(|id| added_set.remove(id)));
                if self.current_id.is_none() {
                    self.current_id = added_ids
                        .first()
                        .copied()
                        .or_else(|| self.library.tracks.first().map(|t| t.id));
                    self.position = 0.0;
                }
            } else if self.queue.is_empty() {
                self.restore_queue_modes();
            }
            if added == 0 {
                self.show_toast(crate::i18n::t("import.no_new"), ToastKind::Info);
            } else {
                self.show_toast(
                    tr!("import.added", added = added, suffix = suffix),
                    ToastKind::Success,
                );
            }
        }
        let changed = update.identities_added
            || update.had_demo
            || !added_ids.is_empty()
            || !update.updated_ids.is_empty()
            || !update.moved_ids.is_empty()
            || !update.removed_ids.is_empty();
        if changed {
            self.library.rebuild_folder_tree();
            expand_new_roots(
                &mut self.expanded_folders,
                &previous_roots,
                self.library.folder_tree.iter().map(|n| &n.path),
            );
            self.persist_session();
            self.persist_library();
            if !self.screenshot_mode && (!added_ids.is_empty() || !update.updated_ids.is_empty()) {
                self.start_loudness_analysis();
            }
        }
    }
}

fn expand_new_roots<'a>(
    expanded: &mut HashSet<PathBuf>,
    previous: &HashSet<PathBuf>,
    roots: impl Iterator<Item = &'a PathBuf>,
) {
    expanded.extend(roots.filter(|path| !previous.contains(*path)).cloned());
}

#[test]
fn import_preserves_collapsed_roots_and_nested_expansion() {
    let roots = ["closed", "open", "new"].map(PathBuf::from);
    let previous = HashSet::from([roots[0].clone(), roots[1].clone()]);
    let mut expanded = HashSet::from([roots[1].clone(), roots[1].join("album")]);
    expand_new_roots(&mut expanded, &previous, roots.iter());
    assert_eq!(
        expanded,
        HashSet::from([roots[1].clone(), roots[1].join("album"), roots[2].clone()])
    );
    expanded.clear();
    expand_new_roots(
        &mut expanded,
        &roots.iter().cloned().collect(),
        roots.iter(),
    );
    assert!(expanded.is_empty());
}
