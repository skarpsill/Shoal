use super::*;

impl ShoalApp {
    // ── Scanning / importing ──────────────────────────────────────────
    pub(super) fn start_scan(&mut self, paths: Vec<PathBuf>, label: String) {
        let mut existing: Vec<PathBuf> = Vec::new();
        let mut missing = false;
        for p in paths {
            let p = if p.exists() {
                p
            } else {
                expand_tilde(&p.to_string_lossy())
            };
            if !p.exists() {
                missing = true;
                continue;
            }
            let resolved = if p.is_dir() {
                let dir = std::fs::canonicalize(&p).unwrap_or(p);
                self.library.add_root(&dir);
                dir
            } else {
                p
            };
            if !existing.contains(&resolved) {
                existing.push(resolved);
            }
        }
        if existing.is_empty() {
            let _ = missing;
            self.add_error = Some("Путь не найден. Проверьте адрес папки или файла.".to_owned());
            return;
        }
        self.add_modal_open = false;
        self.add_error = None;
        self.scanning = true;
        self.scan_label = label;
        let (tx, rx) = channel::<ScanReport>();
        std::thread::spawn(move || {
            let mut merged = ScanReport::default();
            for path in existing {
                if path.is_dir() {
                    merged.from_dirs += 1;
                }
                let r = scan_path(&path);
                merged.tracks.extend(r.tracks);
                merged.scanned_files += r.scanned_files;
                merged.skipped_files += r.skipped_files;
                merged.dsd_found += r.dsd_found;
                merged.from_dirs += r
                    .from_dirs
                    .saturating_sub(if path.is_dir() { 1 } else { 0 });
            }
            let _ = tx.send(merged);
        });
        self.scan_rx = Some(rx);
    }

    pub(super) fn poll_scan(&mut self) {
        let Some(rx) = &self.scan_rx else { return };
        match rx.try_recv() {
            Ok(report) => {
                self.scan_rx = None;
                self.scanning = false;
                self.finish_import(report);
            }
            Err(TryRecvError::Disconnected) => {
                self.scan_rx = None;
                self.scanning = false;
                self.show_toast("Не удалось завершить сканирование.", ToastKind::Error);
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    fn finish_import(&mut self, report: ScanReport) {
        let mut notes: Vec<String> = Vec::new();
        if report.dsd_found > 0 {
            notes.push(format!("DSD-файлов: {}", report.dsd_found));
        }
        if report.skipped_files > 0 {
            notes.push(format!("пропущено файлов: {}", report.skipped_files));
        }
        let suffix = if notes.is_empty() {
            String::new()
        } else {
            format!(" {}", notes.join(", "))
        };

        if report.tracks.is_empty() {
            let msg = if report.scanned_files == 0 {
                "Аудиофайлы не найдены. Поддерживаются FLAC, WAV, AIFF, ALAC, M4A, MP3, OGG, AAC и DSD (DSF/DFF).".to_owned()
            } else {
                format!(
                    "Не удалось прочитать аудиофайлы: {}.",
                    report.skipped_files.max(1)
                )
            };
            self.show_toast(msg, ToastKind::Warn);
            self.library.rebuild_folder_tree();
            self.persist_library();
            return;
        }

        let was_demo = self.library.tracks.iter().any(|t| t.is_demo);
        let old_ids: HashSet<u64> = self.library.tracks.iter().map(|t| t.id).collect();
        let before = self.library.tracks.len();
        let _ = before;
        self.library.install_imported(report.tracks);
        let imported_ids: Vec<u64> = self
            .library
            .tracks
            .iter()
            .filter(|t| !old_ids.contains(&t.id) && !t.is_demo)
            .map(|t| t.id)
            .collect();
        let added = imported_ids.len();

        if was_demo {
            self.engine = None;
            self.engine_error = None;
            self.using_fallback = false;
            self.is_playing = false;
            self.position = 0.0;
            self.queue = self.library.tracks.iter().map(|t| t.id).collect();
            self.queue_pos = 0;
            self.current_id = self.queue.first().copied();
            self.clear_detail_selections();
            self.view = View::Library;
            self.scrubbing = false;
            self.show_toast(
                format!("Импортировано треков: {added}. Демо-коллекция скрыта.{suffix}"),
                ToastKind::Success,
            );
        } else {
            let mut added_set: HashSet<u64> = imported_ids.iter().copied().collect();
            for id in &self.queue {
                added_set.remove(id);
            }
            self.queue.extend(imported_ids.iter().copied());
            if self.current_id.is_none() {
                self.current_id = imported_ids
                    .first()
                    .copied()
                    .or_else(|| self.library.tracks.first().map(|t| t.id));
                self.position = 0.0;
            }
            if added == 0 {
                self.show_toast(
                    "Новых треков не найдено — эти файлы уже есть в медиатеке.",
                    ToastKind::Info,
                );
            } else {
                self.show_toast(
                    format!("Добавлено треков: {added}.{suffix}"),
                    ToastKind::Success,
                );
            }
        }
        self.library.rebuild_folder_tree();
        self.expanded_folders
            .extend(self.library.folder_tree.iter().map(|n| n.path.clone()));
        self.persist_library();
        if !self.screenshot_mode {
            self.start_loudness_analysis();
        }
    }
}
