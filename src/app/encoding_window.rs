//! Dedicated metadata encoding repair window.
//!
//! Open from Settings, selected tracks or --encoding-repair.

use super::*;
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use egui::Response;

use shoal::tag_repair::{
    apply_plan, scan_paths_with_control, ApplyOptions, ApplyReport, ApplyStatus, FieldChange,
    FileScan, RepairPlan, ScanControl, ScanOptions, ScanProgress, ScanStatus,
};
use shoal::tag_report::{self, DiffOptions};

static ENCODING_OPEN_ON_START: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_open_on_start(open: bool) {
    ENCODING_OPEN_ON_START.store(open, Ordering::Relaxed);
}

pub(crate) fn open_on_start() -> bool {
    ENCODING_OPEN_ON_START.load(Ordering::Relaxed)
        || std::env::var("SHOAL_ENCODING_REPAIR")
            .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
}

pub(crate) const MANUAL_ENCODINGS: [(&str, Option<&'static encoding_rs::Encoding>); 17] = [
    ("auto", None),
    ("windows-1251", Some(encoding_rs::WINDOWS_1251)),
    ("shift_jis", Some(encoding_rs::SHIFT_JIS)),
    ("euc-jp", Some(encoding_rs::EUC_JP)),
    ("utf-8", Some(encoding_rs::UTF_8)),
    ("windows-1250", Some(encoding_rs::WINDOWS_1250)),
    ("windows-1252", Some(encoding_rs::WINDOWS_1252)),
    ("windows-1253", Some(encoding_rs::WINDOWS_1253)),
    ("windows-1254", Some(encoding_rs::WINDOWS_1254)),
    ("windows-1255", Some(encoding_rs::WINDOWS_1255)),
    ("windows-1256", Some(encoding_rs::WINDOWS_1256)),
    ("windows-1257", Some(encoding_rs::WINDOWS_1257)),
    ("windows-1258", Some(encoding_rs::WINDOWS_1258)),
    ("koi8-r", Some(encoding_rs::KOI8_R)),
    ("ibm866", Some(encoding_rs::IBM866)),
    ("iso-8859-5", Some(encoding_rs::ISO_8859_5)),
    ("euc-kr", Some(encoding_rs::EUC_KR)),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EncodingFilter {
    All,
    Candidates,
    NeedsReview,
    Errors,
}

impl EncodingFilter {
    const ALL: [Self; 4] = [Self::All, Self::Candidates, Self::NeedsReview, Self::Errors];

    fn label_key(self) -> &'static str {
        match self {
            Self::All => "encoding.filter.all",
            Self::Candidates => "encoding.filter.candidates",
            Self::NeedsReview => "encoding.filter.review",
            Self::Errors => "encoding.filter.errors",
        }
    }

    fn matches(self, status: ScanStatus) -> bool {
        match self {
            Self::All => true,
            Self::Candidates => status == ScanStatus::Candidate,
            Self::NeedsReview => status == ScanStatus::NeedsReview,
            Self::Errors => status == ScanStatus::Error,
        }
    }
}

pub(crate) struct EncodingWindowState {
    pub(crate) open: bool,
    pub(crate) plan: Option<RepairPlan>,
    pub(crate) scanning: bool,
    pub(crate) progress: Option<ScanProgress>,
    pub(crate) scan_error: Option<String>,
    scan_rx: Option<Receiver<RepairPlan>>,
    scan_cancel: Option<Arc<AtomicBool>>,
    progress_slot: Option<Arc<Mutex<Option<ScanProgress>>>>,
    pub(crate) scope: Vec<PathBuf>,
    pub(crate) scan_roots: Vec<PathBuf>,
    pub(crate) auto_started: bool,
    pub(crate) search: String,
    pub(crate) filter: EncodingFilter,
    pub(crate) selected: Option<PathBuf>,
    pub(crate) selected_files: HashSet<PathBuf>,
    pub(crate) field_selected: HashMap<PathBuf, Vec<bool>>,
    pub(crate) manual_encoding: usize,
    pub(crate) backup: bool,
    pub(crate) confirm_apply: bool,
    pub(super) writing: Option<Receiver<(ApplyReport, HashMap<PathBuf, crate::model::Track>)>>,
    pub(crate) apply_report: Option<ApplyReport>,
    pub(crate) status_line: Option<String>,
}

impl Default for EncodingWindowState {
    fn default() -> Self {
        Self {
            open: open_on_start(),
            plan: None,
            scanning: false,
            progress: None,
            scan_error: None,
            scan_rx: None,
            scan_cancel: None,
            progress_slot: None,
            scope: vec![],
            scan_roots: Vec::new(),
            auto_started: false,
            search: String::new(),
            filter: EncodingFilter::All,
            selected: None,
            selected_files: HashSet::new(),
            field_selected: HashMap::new(),
            manual_encoding: 0,
            backup: true,
            confirm_apply: false,
            writing: None,
            apply_report: None,
            status_line: None,
        }
    }
}

#[derive(Default)]
struct EncodingActions {
    close: bool,
    scan: bool,
    cancel: bool,
    copy_diff: bool,
    apply_request: bool,
    confirm_apply: bool,
    confirm_cancel: bool,
}

impl ShoalApp {
    fn reset_encoding_selection(&mut self) {
        let state = &mut self.encoding_window;
        state.selected_files.clear();
        state.field_selected.clear();
        state.confirm_apply = false;
        let mut first_interesting: Option<PathBuf> = None;
        if let Some(plan) = &state.plan {
            for item in &plan.items {
                let can_select = item.status == ScanStatus::Candidate
                    && item.confidence == shoal::tag_repair::Confidence::High
                    && state.manual_encoding == 0;
                if can_select {
                    state.selected_files.insert(item.absolute_path.clone());
                    if first_interesting.is_none() && item.status == ScanStatus::Candidate {
                        first_interesting = Some(item.absolute_path.clone());
                    }
                }
                state
                    .field_selected
                    .insert(item.absolute_path.clone(), vec![true; item.changes.len()]);
            }
            if state.selected.is_none()
                || !plan
                    .items
                    .iter()
                    .any(|item| state.selected.as_deref() == Some(item.absolute_path.as_path()))
            {
                state.selected = first_interesting
                    .or_else(|| plan.items.first().map(|item| item.absolute_path.clone()));
            }
        } else {
            state.selected = None;
        }
    }

    pub(super) fn start_encoding_scan(&mut self) {
        if self.encoding_window.scanning {
            if let Some(cancel) = &self.encoding_window.scan_cancel {
                cancel.store(true, Ordering::Relaxed);
            }
        }
        self.encoding_window.scan_rx = None;
        self.encoding_window.scan_cancel = None;
        self.encoding_window.progress_slot = None;
        self.encoding_window.progress = None;
        self.encoding_window.scan_error = None;
        self.encoding_window.confirm_apply = false;
        let roots = if !self.encoding_window.scope.is_empty() {
            self.encoding_window.scope.clone()
        } else if self.library.roots.is_empty() {
            Vec::new()
        } else {
            self.library.roots.clone()
        };
        self.encoding_window.scan_roots = roots.clone();
        if roots.is_empty() {
            self.encoding_window.plan = Some(RepairPlan {
                roots: Vec::new(),
                summary: Default::default(),
                items: Vec::new(),
                cancelled: false,
            });
            self.encoding_window.scanning = false;
            self.encoding_window.selected = None;
            self.encoding_window.selected_files.clear();
            self.encoding_window.field_selected.clear();
            return;
        }
        let progress_slot = Arc::new(Mutex::new(None::<ScanProgress>));
        self.encoding_window.progress_slot = Some(progress_slot.clone());
        let slot = progress_slot.clone();
        let control = ScanControl::new().with_progress(move |progress| {
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(progress);
            }
        });
        self.encoding_window.scan_cancel = Some(control.cancel_handle());
        self.encoding_window.scanning = true;
        let options = ScanOptions {
            forced_encoding: MANUAL_ENCODINGS[self.encoding_window.manual_encoding].1,
            ..Default::default()
        };
        self.encoding_window.plan = None;
        self.encoding_window.selected_files.clear();
        self.encoding_window.field_selected.clear();
        let (tx, rx) = channel::<RepairPlan>();
        std::thread::spawn(move || {
            let plan = scan_paths_with_control(&roots, &options, &control);
            let _ = tx.send(plan);
        });
        self.encoding_window.scan_rx = Some(rx);
    }

    fn cancel_encoding_scan(&mut self) {
        if let Some(cancel) = &self.encoding_window.scan_cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        self.encoding_window.scan_rx = None;
        self.encoding_window.scan_cancel = None;
        self.encoding_window.progress_slot = None;
        self.encoding_window.progress = None;
        self.encoding_window.scanning = false;
    }

    pub(super) fn poll_encoding_scan(&mut self) {
        if let Some(slot) = &self.encoding_window.progress_slot {
            if let Ok(guard) = slot.lock() {
                if let Some(progress) = *guard {
                    self.encoding_window.progress = Some(progress);
                }
            }
        }
        if self.encoding_window.scan_rx.is_none() {
            return;
        }
        let received = match self.encoding_window.scan_rx.as_ref() {
            Some(rx) => match rx.try_recv() {
                Ok(plan) => Some(Ok(plan)),
                Err(TryRecvError::Disconnected) => Some(Err(())),
                Err(TryRecvError::Empty) => None,
            },
            None => None,
        };
        if let Some(result) = received {
            self.encoding_window.scan_rx = None;
            self.encoding_window.scan_cancel = None;
            self.encoding_window.progress_slot = None;
            self.encoding_window.scanning = false;
            self.encoding_window.progress = None;
            match result {
                Ok(plan) => {
                    self.encoding_window.plan = Some(plan);
                    self.reset_encoding_selection();
                }
                Err(()) => {
                    self.encoding_window.scan_error =
                        Some(crate::i18n::t("encoding.scan_failed").to_owned());
                }
            }
        }
    }

    fn encoding_selection_counts(&self) -> (usize, usize, bool) {
        encoding_confirmation_counts(&self.encoding_window, self.encoding_window.plan.as_ref())
    }

    fn request_encoding_apply(&mut self) {
        let (files, _fields, needs_manual) = self.encoding_selection_counts();
        if files == 0 {
            self.encoding_window.status_line = Some(if needs_manual {
                crate::i18n::t("encoding.needs_manual").to_owned()
            } else {
                crate::i18n::t("encoding.apply_none").to_owned()
            });
            return;
        }
        self.encoding_window.confirm_apply = true;
    }

    fn apply_encoding_selection(&mut self) {
        if self.manager.busy() || self.scanning || self.encoding_window.writing.is_some() {
            self.show_toast(crate::i18n::t("cat.busy"), ToastKind::Info);
            return;
        }
        let Some(plan) = self.encoding_window.plan.as_ref() else {
            return;
        };
        let mut items = Vec::new();
        for item in &plan.items {
            if !self
                .encoding_window
                .selected_files
                .contains(&item.absolute_path)
            {
                continue;
            }
            match item.status {
                ScanStatus::Candidate => {
                    let flags = self.encoding_window.field_selected.get(&item.absolute_path);
                    let changes: Vec<FieldChange> = item
                        .changes
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| {
                            flags
                                .and_then(|values| values.get(*index))
                                .copied()
                                .unwrap_or(true)
                        })
                        .map(|(_, change)| change.clone())
                        .collect();
                    if changes.is_empty() {
                        continue;
                    }
                    let mut selected = item.clone();
                    selected.changes = changes;
                    items.push(selected);
                }
                _ => {}
            }
        }
        self.encoding_window.confirm_apply = false;
        if items.is_empty() {
            self.encoding_window.status_line =
                Some(crate::i18n::t("encoding.apply_none").to_owned());
            return;
        }
        let backup_dir = if self.encoding_window.backup {
            Some(crate::storage::data_dir().join("encoding-repair-backup"))
        } else {
            None
        };
        let options = ApplyOptions {
            backup_dir,
            ..ApplyOptions::default()
        };
        let selected_plan = RepairPlan {
            roots: plan.roots.clone(),
            summary: plan.summary.clone(),
            items,
            cancelled: false,
        };
        let (tx, rx) = channel();
        self.encoding_window.writing = Some(rx);
        std::thread::spawn(move || {
            let report = apply_plan(&selected_plan, &options);
            let tracks = report
                .items
                .iter()
                .filter(|i| i.status == ApplyStatus::Applied)
                .filter_map(|i| {
                    let path = &i.absolute_path;
                    Some((path.clone(), crate::model::refresh_file(path)?))
                })
                .collect();
            let _ = tx.send((report, tracks));
        });
    }

    fn finish_encoding_apply(
        &mut self,
        report: ApplyReport,
        refreshed: HashMap<PathBuf, crate::model::Track>,
    ) {
        let summary = tr!(
            "encoding.applied_summary",
            applied = report.summary.applied,
            skipped = report.summary.skipped,
            errors = report.summary.errors
        );
        let paths: std::collections::HashSet<_> = report
            .items
            .iter()
            .filter(|item| item.status == shoal::tag_repair::ApplyStatus::Applied)
            .map(|it| it.absolute_path.clone())
            .collect();
        let mut changed = false;
        for old in &mut self.library.tracks {
            let Some(path) = old.path.as_ref() else {
                continue;
            };
            if paths.contains(path) && !old.is_segment() {
                if let Some(mut x) = refreshed.get(path).cloned() {
                    x.inherit_history(old);
                    x.id = old.id;
                    x.playlist_path = old.playlist_path.clone();
                    x.loudness_lufs = old.loudness_lufs;
                    x.peak_level = old.peak_level;
                    *old = x;
                    changed = true;
                }
            }
        }
        if changed {
            self.library.rebuild_folder_tree();
            self.persist_library();
        }

        self.encoding_window.apply_report = Some(report);
        self.encoding_window.status_line = Some(summary);
        self.encoding_window.manual_encoding = 0;
        if !paths.is_empty() {
            let previous =
                std::mem::replace(&mut self.encoding_window.scope, paths.into_iter().collect());
            self.start_encoding_scan();
            self.encoding_window.scope = previous;
        }
    }

    /// Dedicated metadata encoding repair window.
    pub(super) fn draw_encoding_window(&mut self, ctx: &Context) {
        if !self.encoding_window.open {
            return;
        }
        if let Some(rx) = &self.encoding_window.writing {
            match rx.try_recv() {
                Ok((report, tracks)) => {
                    self.encoding_window.writing = None;
                    self.finish_encoding_apply(report, tracks);
                }
                Err(TryRecvError::Empty) => {
                    egui::Modal::new(Id::unique("encoding_write")).show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(crate::i18n::t("encoding.apply"));
                        });
                    });
                    ctx.request_repaint_after(Duration::from_millis(50));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.encoding_window.writing = None;
                    self.encoding_window.status_line =
                        Some(crate::i18n::t("encoding.scan_failed").to_owned());
                }
            }
        }
        self.poll_encoding_scan();
        if !self.encoding_window.auto_started {
            self.encoding_window.auto_started = true;
            if self.encoding_window.plan.is_none() && !self.encoding_window.scanning {
                self.start_encoding_scan();
            }
        }
        if self.encoding_window.scanning {
            ctx.request_repaint_after(Duration::from_millis(50));
        }

        let screen = ctx.content_rect();
        let card_w = 1220.0_f32.min((screen.width() - 32.0).max(320.0));
        let card_h = 820.0_f32.min((screen.height() - 32.0).max(360.0));
        let pos = Pos2::new(
            screen.center().x - card_w * 0.5,
            screen.center().y - card_h * 0.5,
        );

        let mut actions = EncodingActions::default();
        let prior_encoding = self.encoding_window.manual_encoding;
        let plan_owned = self.encoding_window.plan.take();
        let state = &mut self.encoding_window;

        egui::Area::new(Id::unique("shoal_encoding_dim"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(3, 5, 9, 188));
                if response.clicked() {
                    actions.close = true;
                }
            });

        let inner_w = card_w - 48.0;
        let inner_h = card_h - 48.0;
        egui::Area::new(Id::unique("shoal_encoding_window"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(Color32::from_rgb(15, 22, 33))
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(20)
                    .inner_margin(Margin::same(24))
                    .show(ui, |ui| {
                        ui.set_width(inner_w);
                        ui.set_height(inner_h);
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);

                        ui.horizontal(|ui| {
                            let (icon_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(42.0), Sense::hover());
                            let painter = ui.painter();
                            gradient_round_rect(
                                painter,
                                icon_rect,
                                12.0,
                                GOLD_BRIGHT,
                                GOLD,
                                GOLD_DEEP,
                                Color32::from_rgb(57, 217, 196),
                            );
                            paint_icon(
                                painter,
                                icon_rect.center(),
                                19.0,
                                Icon::Sparkle,
                                Color32::from_rgb(8, 26, 34),
                                2.0,
                            );
                            ui.add_space(4.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.set_max_width((inner_w - 90.0).max(160.0));
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(crate::i18n::t("encoding.title"))
                                            .font(bold(20.0))
                                            .color(TEXT),
                                    )
                                    .wrap(),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(crate::i18n::t("encoding.subtitle"))
                                            .font(regular(12.0))
                                            .color(TEXT_DIM),
                                    )
                                    .wrap(),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if icon_button(
                                    ui,
                                    Icon::Close,
                                    30.0,
                                    TEXT_DIM,
                                    TEXT,
                                    crate::i18n::t("common.close"),
                                )
                                .clicked()
                                {
                                    actions.close = true;
                                }
                            });
                        });
                        ui.add_space(6.0);

                        let body_h = (inner_h - 58.0 - 86.0).max(200.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(inner_w, body_h),
                            Layout::left_to_right(Align::TOP),
                            |ui| {
                                let left_w = 330.0_f32.min((inner_w * 0.38).max(280.0));
                                let right_w = (inner_w - left_w - 14.0).max(240.0);
                                Frame::new()
                                    .fill(Color32::from_rgb(11, 17, 26))
                                    .stroke(Stroke::new(1.0, BORDER_SOFT))
                                    .corner_radius(12)
                                    .inner_margin(Margin::same(10))
                                    .show(ui, |ui| {
                                        ui.vertical(|ui| {
                                            ui.set_width(left_w - 20.0);
                                            encoding_left_panel(
                                                ui,
                                                state,
                                                plan_owned.as_ref(),
                                                left_w - 20.0,
                                                body_h - 20.0,
                                                &mut actions,
                                            );
                                        });
                                    });
                                ui.add_space(14.0);
                                Frame::new()
                                    .fill(Color32::from_rgb(11, 17, 26))
                                    .stroke(Stroke::new(1.0, BORDER_SOFT))
                                    .corner_radius(12)
                                    .inner_margin(Margin::same(12))
                                    .show(ui, |ui| {
                                        ui.vertical(|ui| {
                                            ui.set_width(right_w - 24.0);
                                            encoding_right_panel(
                                                ui,
                                                state,
                                                plan_owned.as_ref(),
                                                right_w - 24.0,
                                                body_h - 24.0,
                                                &mut actions,
                                            );
                                        });
                                    });
                            },
                        );
                        ui.add_space(6.0);
                        encoding_footer(ui, state, inner_w, plan_owned.is_some(), &mut actions);
                    });
            });

        if state.confirm_apply && plan_owned.is_some() {
            encoding_confirmation(ctx, state, plan_owned.as_ref(), &mut actions);
        }

        self.encoding_window.plan = plan_owned;
        if prior_encoding != self.encoding_window.manual_encoding {
            let old = self.encoding_window.scope.clone();
            if self.encoding_window.manual_encoding != 0 {
                // Never force an encoding across unrelated files in the library.
                let targets: Vec<_> = if let Some(path) = self
                    .encoding_window
                    .selected
                    .as_ref()
                    .filter(|p| !self.encoding_window.selected_files.contains(*p))
                {
                    vec![path.clone()]
                } else {
                    self.encoding_window
                        .selected_files
                        .iter()
                        .cloned()
                        .collect()
                };
                if targets.is_empty() {
                    self.encoding_window.manual_encoding = prior_encoding;
                    return;
                }
                self.encoding_window.scope = targets;
            }
            self.start_encoding_scan();
            self.encoding_window.scope = old;
            return;
        }

        if actions.close {
            self.encoding_window.manual_encoding = 0;
            self.encoding_window.plan = None;
            self.encoding_window.scope.clear();
            self.cancel_encoding_scan();
            self.encoding_window.open = false;
            self.encoding_window.auto_started = false;
            return;
        }
        if actions.scan {
            self.encoding_window.manual_encoding = 0;
            self.encoding_window.status_line = None;
            self.start_encoding_scan();
        }
        if actions.cancel {
            self.cancel_encoding_scan();
        }
        if actions.copy_diff {
            if let Some(plan) = &self.encoding_window.plan {
                ctx.copy_text(tag_report::format_diff(plan, &DiffOptions::default()));
                self.encoding_window.status_line =
                    Some(crate::i18n::t("encoding.copied").to_owned());
            }
        }
        if actions.apply_request {
            self.request_encoding_apply();
        }
        if actions.confirm_cancel {
            self.encoding_window.confirm_apply = false;
        }
        if actions.confirm_apply {
            self.apply_encoding_selection();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn encoding_left_panel(
    ui: &mut Ui,
    state: &mut EncodingWindowState,
    plan: Option<&RepairPlan>,
    width: f32,
    height: f32,
    actions: &mut EncodingActions,
) {
    let _ = actions;
    if let Some(plan) = plan {
        let summary = tr!(
            "encoding.summary",
            scanned = plan.summary.scanned,
            candidates = plan.summary.candidates,
            review = plan.summary.needs_review,
            errors = plan.summary.errors
        );
        ui.add(egui::Label::new(RichText::new(summary).font(regular(10.5)).color(TEXT_DIM)).wrap());
    }
    encoding_search_input(ui, &mut state.search, width);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.spacing_mut().item_spacing.y = 4.0;
        for filter in EncodingFilter::ALL {
            if ghost_button(
                ui,
                crate::i18n::t(filter.label_key()),
                None,
                state.filter == filter,
                27.0,
            )
            .clicked()
            {
                state.filter = filter;
            }
        }
    });

    if let Some(error) = &state.scan_error {
        ui.add(egui::Label::new(RichText::new(error).font(regular(11.0)).color(DANGER)).wrap());
    }

    if state.scanning && plan.is_none() {
        ui.add_space(12.0);
        ui.vertical_centered(|ui| {
            ui.add(egui::Spinner::new().size(22.0).color(GOLD));
            ui.add(
                egui::Label::new(
                    RichText::new(crate::i18n::t("encoding.scanning"))
                        .font(regular(11.0))
                        .color(TEXT_SOFT),
                )
                .wrap(),
            );
        });
        return;
    }
    let Some(plan) = plan else {
        return;
    };
    if plan.items.is_empty() {
        let text = if state.scan_roots.is_empty() {
            crate::i18n::t("encoding.empty_paths")
        } else {
            crate::i18n::t("encoding.empty_results")
        };
        ui.add_space(14.0);
        ui.vertical_centered(|ui| {
            let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
            ui.painter()
                .circle_filled(icon_rect.center(), 22.0, with_alpha(GOLD, 20));
            paint_icon(
                ui.painter(),
                icon_rect.center(),
                20.0,
                Icon::Search,
                GOLD,
                1.8,
            );
            ui.add(
                egui::Label::new(
                    RichText::new(crate::i18n::t("encoding.empty_title"))
                        .font(medium(13.0))
                        .color(TEXT),
                )
                .wrap(),
            );
            ui.add(
                egui::Label::new(RichText::new(text).font(regular(11.0)).color(TEXT_DIM)).wrap(),
            );
        });
        return;
    }

    let search = state.search.trim().to_lowercase();
    let filter = state.filter;
    let list_height = (height - 106.0).max(120.0);
    ScrollArea::vertical()
        .id_salt("shoal_encoding_list")
        .max_height(list_height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut groups: BTreeMap<PathBuf, Vec<&FileScan>> = BTreeMap::new();
            for (directory, items) in tag_report::group_by_directory(&plan.items) {
                let visible: Vec<&FileScan> = items
                    .into_iter()
                    .filter(|item| {
                        filter.matches(item.status) && encoding_matches_search(item, &search)
                    })
                    .collect();
                if !visible.is_empty() {
                    groups.insert(directory, visible);
                }
            }
            if groups.is_empty() {
                ui.add_space(12.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(crate::i18n::t("encoding.no_matches"))
                            .font(regular(11.0))
                            .color(TEXT_DIM),
                    )
                    .wrap(),
                );
                return;
            }
            for (directory, items) in groups {
                let first = items[0];
                let group_title = if directory.as_os_str().is_empty() {
                    first.root.display().to_string()
                } else {
                    first.root.join(&directory).display().to_string()
                };
                ui.horizontal_top(|ui| {
                    let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                    paint_icon(
                        ui.painter(),
                        icon_rect.center(),
                        12.0,
                        Icon::Folder,
                        TEXT_DIM,
                        1.6,
                    );
                    let text_w = (width - 22.0).max(60.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(text_w, 0.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.set_max_width(text_w);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(group_title)
                                        .font(medium(10.0))
                                        .color(TEXT_DIM),
                                )
                                .wrap(),
                            );
                        },
                    );
                });
                for item in items {
                    encoding_file_row(ui, state, item, width);
                }
                ui.add_space(4.0);
            }
        });
}

fn encoding_matches_search(item: &FileScan, search: &str) -> bool {
    if search.is_empty() {
        return true;
    }
    let absolute = item.absolute_path.to_string_lossy().to_lowercase();
    let relative = item.relative_path.to_string_lossy().to_lowercase();
    let directory = item.directory.to_string_lossy().to_lowercase();
    absolute.contains(search) || relative.contains(search) || directory.contains(search)
}

fn encoding_search_input(ui: &mut Ui, query: &mut String, width: f32) {
    Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(10)
        .inner_margin(Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.set_width((width - 22.0).max(60.0));
            ui.horizontal(|ui| {
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                paint_icon(
                    ui.painter(),
                    icon_rect.center(),
                    13.0,
                    Icon::Search,
                    TEXT_DIM,
                    1.7,
                );
                ui.add(
                    TextEdit::singleline(query)
                        .id(Id::unique("shoal_encoding_search"))
                        .frame(Frame::NONE)
                        .hint_text(
                            RichText::new(crate::i18n::t("encoding.search_hint"))
                                .color(TEXT_FAINT)
                                .size(11.5),
                        )
                        .font(regular(11.5))
                        .text_color(TEXT)
                        .desired_width((width - 64.0).max(40.0))
                        .margin(Margin::symmetric(2, 2)),
                );
            });
        });
}

fn encoding_file_row(ui: &mut Ui, state: &mut EncodingWindowState, item: &FileScan, width: f32) {
    let selected = state.selected.as_deref() == Some(item.absolute_path.as_path());
    let selectable = matches!(item.status, ScanStatus::Candidate | ScanStatus::NeedsReview);
    let checked = state.selected_files.contains(&item.absolute_path);
    let status_color = encoding_status_color(item.status);
    let fill = if selected { CARD_HIGH } else { CARD };
    let stroke = if selected {
        Stroke::new(1.0, with_alpha(GOLD, 150))
    } else {
        Stroke::new(1.0, BORDER_SOFT)
    };
    let mut toggle_checkbox = false;
    let frame = Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(8)
        .inner_margin(Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width((width - 16.0).max(60.0));
            ui.horizontal(|ui| {
                if selectable {
                    if encoding_checkbox(ui, checked).clicked() {
                        toggle_checkbox = true;
                    }
                } else {
                    let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                    ui.painter()
                        .circle_filled(dot_rect.center(), 4.0, status_color);
                }
                let label_w = (width - 16.0 - 28.0).max(60.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.set_width(label_w);
                    let relative = if item.relative_path.as_os_str().is_empty() {
                        item.absolute_path.display().to_string()
                    } else {
                        item.relative_path.display().to_string()
                    };
                    let relative_fit = fit_text(ui.painter(), &relative, &medium(11.5), label_w);
                    ui.label(
                        RichText::new(relative_fit)
                            .font(medium(11.5))
                            .color(if selected { TEXT } else { TEXT_SOFT }),
                    );
                    let summary = if item.changes.is_empty() {
                        crate::i18n::t(encoding_status_key(item.status)).to_string()
                    } else {
                        tag_report::first_change_summary(item)
                    };
                    let summary_fit = fit_text(ui.painter(), &summary, &regular(10.5), label_w);
                    let summary_color = if item.status == ScanStatus::Candidate {
                        GOLD
                    } else if item.status == ScanStatus::Error {
                        DANGER
                    } else {
                        TEXT_DIM
                    };
                    ui.label(
                        RichText::new(summary_fit)
                            .font(regular(10.5))
                            .color(summary_color),
                    );
                });
            });
        });
    let rect = frame.response.rect;
    let row_response = ui.interact(
        rect,
        ui.scope_id()
            .with(("shoal_encoding_row", item.absolute_path.clone())),
        Sense::click(),
    );
    if toggle_checkbox {
        if checked {
            state.selected_files.remove(&item.absolute_path);
        } else {
            state.selected_files.insert(item.absolute_path.clone());
        }
    } else if row_response.clicked() {
        state.selected = Some(item.absolute_path.clone());
    }
}

#[allow(clippy::too_many_arguments)]
fn encoding_right_panel(
    ui: &mut Ui,
    state: &mut EncodingWindowState,
    plan: Option<&RepairPlan>,
    width: f32,
    height: f32,
    actions: &mut EncodingActions,
) {
    let _ = actions;
    ScrollArea::vertical()
        .id_salt("shoal_encoding_detail")
        .max_height(height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_width(width);
            let Some(plan) = plan else {
                encoding_detail_hint(ui, width);
                return;
            };
            let Some(item) = state
                .selected
                .as_ref()
                .and_then(|path| plan.items.iter().find(|item| &item.absolute_path == path))
            else {
                encoding_detail_hint(ui, width);
                return;
            };

            ui.label(
                RichText::new(crate::i18n::t("encoding.full_path"))
                    .font(medium(10.0))
                    .color(GOLD),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(item.absolute_path.display().to_string())
                        .font(medium(12.5))
                        .color(TEXT),
                )
                .wrap(),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(tr!("encoding.root", path = item.root.display().to_string()))
                        .font(regular(10.5))
                        .color(TEXT_DIM),
                )
                .wrap(),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(tr!(
                        "encoding.relative",
                        path = item.relative_path.display().to_string()
                    ))
                    .font(regular(10.5))
                    .color(TEXT_DIM),
                )
                .wrap(),
            );
            if !item.directory.as_os_str().is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(tr!(
                            "encoding.directory",
                            path = item.directory.display().to_string()
                        ))
                        .font(regular(10.5))
                        .color(TEXT_DIM),
                    )
                    .wrap(),
                );
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                encoding_chip(
                    ui,
                    crate::i18n::t(encoding_status_key(item.status)),
                    encoding_status_color(item.status),
                );
                encoding_chip(
                    ui,
                    &tr!("encoding.tag", tag = item.tag.as_deref().unwrap_or("—")),
                    TEXT_SOFT,
                );
                let encoding = item
                    .detected_encoding
                    .as_deref()
                    .unwrap_or_else(|| crate::i18n::t("encoding.unknown"));
                encoding_chip(ui, &tr!("encoding.encoding", encoding = encoding), GOLD);
                encoding_chip(
                    ui,
                    &tr!(
                        "encoding.confidence",
                        confidence = crate::i18n::t(encoding_confidence_key(item.confidence))
                    ),
                    TEXT_SOFT,
                );
            });
            ui.add_space(4.0);
            ui.separator();

            if let Some(reason) = &item.reason {
                Frame::new()
                    .fill(with_alpha(GOLD, 16))
                    .stroke(Stroke::new(1.0, with_alpha(GOLD, 120)))
                    .corner_radius(9)
                    .inner_margin(Margin::same(9))
                    .show(ui, |ui| {
                        ui.set_width((width - 20.0).max(80.0));
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr!("encoding.reason", reason = reason.clone()))
                                    .font(medium(11.0))
                                    .color(GOLD_BRIGHT),
                            )
                            .wrap(),
                        );
                    });
                ui.add_space(4.0);
            }
            if let Some(error) = &item.error {
                Frame::new()
                    .fill(with_alpha(DANGER, 16))
                    .stroke(Stroke::new(1.0, with_alpha(DANGER, 130)))
                    .corner_radius(9)
                    .inner_margin(Margin::same(9))
                    .show(ui, |ui| {
                        ui.set_width((width - 20.0).max(80.0));
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr!("encoding.error_message", error = error.clone()))
                                    .font(medium(11.0))
                                    .color(DANGER),
                            )
                            .wrap(),
                        );
                    });
                ui.add_space(4.0);
            }
            for warning in &item.warnings {
                ui.add(
                    egui::Label::new(
                        RichText::new(tr!("encoding.warning", warning = warning.clone()))
                            .font(regular(10.5))
                            .color(TEXT_SOFT),
                    )
                    .wrap(),
                );
            }

            if item.changes.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(crate::i18n::t("encoding.no_changes"))
                            .font(regular(11.0))
                            .color(TEXT_DIM),
                    )
                    .wrap(),
                );
            } else {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(crate::i18n::t("encoding.changes"))
                        .font(medium(10.5))
                        .color(GOLD),
                );
                let col_field = 132.0_f32.min((width * 0.25).max(96.0));
                let col_value = ((width - col_field - 16.0) * 0.5).max(70.0);
                ui.horizontal(|ui| {
                    encoding_table_cell(
                        ui,
                        col_field,
                        crate::i18n::t("encoding.field"),
                        medium(10.0),
                        TEXT_DIM,
                    );
                    encoding_table_cell(
                        ui,
                        col_value,
                        crate::i18n::t("encoding.before"),
                        medium(10.0),
                        TEXT_DIM,
                    );
                    encoding_table_cell(
                        ui,
                        col_value,
                        crate::i18n::t("encoding.after"),
                        medium(10.0),
                        TEXT_DIM,
                    );
                });
                let mut flags = state
                    .field_selected
                    .get(&item.absolute_path)
                    .cloned()
                    .unwrap_or_else(|| vec![true; item.changes.len()]);
                if flags.len() != item.changes.len() {
                    flags.resize(item.changes.len(), true);
                }
                for (index, change) in item.changes.iter().enumerate() {
                    let checked = flags.get(index).copied().unwrap_or(true);
                    let mut toggled = false;
                    Frame::new()
                        .fill(CARD)
                        .stroke(Stroke::new(1.0, BORDER_SOFT))
                        .corner_radius(8)
                        .inner_margin(Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.set_width((width - 16.0).max(60.0));
                            ui.horizontal_top(|ui| {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(col_field, 0.0),
                                    Layout::left_to_right(Align::TOP),
                                    |ui| {
                                        if encoding_checkbox(ui, checked).clicked() {
                                            toggled = true;
                                        }
                                        let text_w = (col_field - 24.0).max(50.0);
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(text_w, 0.0),
                                            Layout::top_down(Align::LEFT),
                                            |ui| {
                                                ui.set_max_width(text_w);
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(
                                                            tag_report::field_display_name(change),
                                                        )
                                                        .font(medium(11.0))
                                                        .color(TEXT),
                                                    )
                                                    .wrap(),
                                                );
                                            },
                                        );
                                    },
                                );
                                encoding_table_cell(
                                    ui,
                                    col_value,
                                    &change.before,
                                    regular(11.0),
                                    TEXT_SOFT,
                                );
                                encoding_table_cell(
                                    ui,
                                    col_value,
                                    &change.after,
                                    regular(11.0),
                                    GOLD_BRIGHT,
                                );
                            });
                        });
                    if toggled {
                        flags[index] = !checked;
                    }
                }
                state
                    .field_selected
                    .insert(item.absolute_path.clone(), flags);
            }

            if let Some(line) = &state.status_line {
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(RichText::new(line).font(medium(11.0)).color(GOLD_BRIGHT))
                        .wrap(),
                );
            }
            if let Some(report) = &state.apply_report {
                for result in &report.items {
                    if result.status == ApplyStatus::Error {
                        if let Some(error) = &result.error {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "{}: {}",
                                        result.absolute_path.display(),
                                        error
                                    ))
                                    .font(regular(10.5))
                                    .color(DANGER),
                                )
                                .wrap(),
                            );
                        }
                    }
                }
            }
        });
}

fn encoding_detail_hint(ui: &mut Ui, width: f32) {
    ui.add_space(24.0);
    ui.vertical_centered(|ui| {
        let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(52.0), Sense::hover());
        ui.painter()
            .circle_filled(icon_rect.center(), 26.0, with_alpha(GOLD, 18));
        paint_icon(
            ui.painter(),
            icon_rect.center(),
            24.0,
            Icon::Sparkle,
            GOLD,
            1.8,
        );
        ui.add(
            egui::Label::new(
                RichText::new(crate::i18n::t("encoding.select_file"))
                    .font(regular(12.0))
                    .color(TEXT_DIM),
            )
            .wrap(),
        );
        let _ = width;
    });
}

fn encoding_table_cell(ui: &mut Ui, width: f32, text: &str, font: egui::FontId, color: Color32) {
    ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::LEFT), |ui| {
        ui.set_max_width(width);
        ui.add(egui::Label::new(RichText::new(text).font(font).color(color)).wrap());
    });
}

fn encoding_footer(
    ui: &mut Ui,
    state: &mut EncodingWindowState,
    width: f32,
    has_plan: bool,
    actions: &mut EncodingActions,
) {
    ui.set_width(width);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(crate::i18n::t("encoding.manual_encoding"))
                .font(medium(10.0))
                .color(TEXT_DIM),
        );
        let selected_label = if state.manual_encoding == 0 {
            crate::i18n::t("encoding.encoding_auto")
        } else {
            MANUAL_ENCODINGS[state.manual_encoding.min(MANUAL_ENCODINGS.len() - 1)].0
        };
        egui::ComboBox::from_id_salt("shoal_encoding_manual")
            .selected_text(
                RichText::new(selected_label)
                    .font(regular(11.0))
                    .color(TEXT),
            )
            .width(142.0)
            .show_ui(ui, |ui| {
                for (index, (name, _)) in MANUAL_ENCODINGS.iter().enumerate() {
                    let label = if index == 0 {
                        crate::i18n::t("encoding.encoding_auto")
                    } else {
                        *name
                    };
                    ui.selectable_value(&mut state.manual_encoding, index, label);
                }
            });
        ui.add_space(6.0);
        let backup_resp = encoding_checkbox(ui, state.backup);
        if backup_resp.clicked() {
            state.backup = !state.backup;
        }
        ui.label(
            RichText::new(crate::i18n::t("encoding.backup"))
                .font(regular(10.5))
                .color(TEXT_SOFT),
        );
    });
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(7.0, 4.0);
        if state.scanning {
            ui.add(egui::Spinner::new().size(16.0).color(GOLD));
            let progress_text = if let Some(progress) = state.progress {
                if progress.total > 0 {
                    let percent =
                        (progress.processed.min(progress.total) * 100 / progress.total) as u32;
                    format!(
                        "{} · {percent}%",
                        tr!(
                            "encoding.progress",
                            processed = progress.processed,
                            total = progress.total
                        )
                    )
                } else {
                    crate::i18n::t("encoding.scanning").to_string()
                }
            } else {
                crate::i18n::t("encoding.scanning").to_string()
            };
            ui.label(
                RichText::new(progress_text)
                    .font(regular(10.5))
                    .color(TEXT_SOFT),
            );
            if let Some(eta) = state.progress.as_ref().and_then(|p| p.eta) {
                if eta.as_secs_f32() >= 0.5 {
                    ui.label(
                        RichText::new(tr!(
                            "encoding.eta",
                            seconds = format!("{:.0}", eta.as_secs_f64())
                        ))
                        .font(regular(10.0))
                        .color(TEXT_DIM),
                    );
                }
            }
            if ghost_button(
                ui,
                crate::i18n::t("encoding.cancel"),
                Some(Icon::Close),
                false,
                30.0,
            )
            .clicked()
            {
                actions.cancel = true;
            }
        } else {
            if ghost_button(
                ui,
                if has_plan {
                    crate::i18n::t("encoding.rescan")
                } else {
                    crate::i18n::t("encoding.scan")
                },
                Some(Icon::Search),
                false,
                30.0,
            )
            .clicked()
            {
                actions.scan = true;
            }
            if has_plan
                && ghost_button(ui, crate::i18n::t("encoding.copy_diff"), None, false, 30.0)
                    .clicked()
            {
                actions.copy_diff = true;
            }
            if gold_button(
                ui,
                crate::i18n::t("encoding.apply"),
                Some(Icon::Check),
                30.0,
            )
            .clicked()
            {
                actions.apply_request = true;
            }
        }
    });
}

fn encoding_confirmation(
    ctx: &Context,
    state: &EncodingWindowState,
    plan: Option<&RepairPlan>,
    actions: &mut EncodingActions,
) {
    let screen = ctx.content_rect();
    egui::Area::new(Id::unique("shoal_encoding_confirm_dim"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(3, 5, 9, 205));
        });
    let (files, fields, _) = encoding_confirmation_counts(state, plan);
    let card_w = 560.0_f32.min((screen.width() - 40.0).max(320.0));
    let pos = Pos2::new(screen.center().x - card_w * 0.5, screen.center().y - 130.0);
    egui::Area::new(Id::unique("shoal_encoding_confirm"))
        .order(egui::Order::Tooltip)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            Frame::new()
                .fill(Color32::from_rgb(15, 22, 33))
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(16)
                .inner_margin(Margin::same(20))
                .show(ui, |ui| {
                    ui.set_width(card_w - 40.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(crate::i18n::t("encoding.confirm_title"))
                                .font(bold(17.0))
                                .color(TEXT),
                        )
                        .wrap(),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(tr!(
                                "encoding.confirm_body",
                                files = files,
                                fields = fields
                            ))
                            .font(regular(12.0))
                            .color(TEXT_SOFT),
                        )
                        .wrap(),
                    );
                    if state.backup {
                        let backup_path = crate::storage::data_dir()
                            .join("encoding-repair-backup")
                            .display()
                            .to_string();
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr!("encoding.confirm_backup", path = backup_path))
                                    .font(regular(10.5))
                                    .color(TEXT_DIM),
                            )
                            .wrap(),
                        );
                    } else {
                        ui.add(
                            egui::Label::new(
                                RichText::new(crate::i18n::t("encoding.confirm_no_backup"))
                                    .font(regular(10.5))
                                    .color(TEXT_DIM),
                            )
                            .wrap(),
                        );
                    }
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if ghost_button(ui, crate::i18n::t("encoding.cancel"), None, false, 32.0)
                            .clicked()
                        {
                            actions.confirm_cancel = true;
                        }
                        if gold_button(
                            ui,
                            crate::i18n::t("encoding.confirm"),
                            Some(Icon::Check),
                            32.0,
                        )
                        .clicked()
                        {
                            actions.confirm_apply = true;
                        }
                    });
                });
        });
}

fn encoding_confirmation_counts(
    state: &EncodingWindowState,
    plan: Option<&RepairPlan>,
) -> (usize, usize, bool) {
    let Some(plan) = plan else {
        return (0, 0, false);
    };

    let mut files = 0usize;
    let mut fields = 0usize;
    let mut needs_manual = false;
    for item in &plan.items {
        if !state.selected_files.contains(&item.absolute_path) {
            continue;
        }
        match item.status {
            ScanStatus::Candidate => {
                let flags = state.field_selected.get(&item.absolute_path);
                let selected = item
                    .changes
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| {
                        flags
                            .and_then(|values| values.get(*index))
                            .copied()
                            .unwrap_or(true)
                    })
                    .count();
                if selected > 0 {
                    files += 1;
                    fields += selected;
                }
            }
            ScanStatus::NeedsReview => needs_manual = true,
            _ => {}
        }
    }
    (files, fields, needs_manual)
}

fn encoding_checkbox(ui: &mut Ui, checked: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let painter = ui.painter();
    let fill = if checked {
        with_alpha(GOLD, 240)
    } else if response.hovered() {
        CARD_HOVER
    } else {
        PANEL
    };
    let stroke = if checked || response.hovered() {
        Stroke::new(1.0, GOLD_BRIGHT)
    } else {
        Stroke::new(1.0, BORDER)
    };
    painter.rect(rect, 4.0, fill, stroke, StrokeKind::Inside);
    if checked {
        paint_icon(
            painter,
            rect.center(),
            11.0,
            Icon::Check,
            Color32::from_rgb(8, 26, 34),
            2.0,
        );
    }
    response
}

fn encoding_chip(ui: &mut Ui, text: &str, color: Color32) {
    let font = medium(10.0);
    let width = crate::theme::text_width(ui.painter(), text, &font) + 18.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::hover());
    let painter = ui.painter();
    painter.rect(
        rect,
        rect.height() * 0.5,
        with_alpha(color, 22),
        Stroke::new(1.0, with_alpha(color, 120)),
        StrokeKind::Inside,
    );
    painter.text(rect.center(), Align2::CENTER_CENTER, text, font, color);
}

fn encoding_status_key(status: ScanStatus) -> &'static str {
    match status {
        ScanStatus::Unchanged => "encoding.status_unchanged",
        ScanStatus::Candidate => "encoding.status_candidate",
        ScanStatus::NeedsReview => "encoding.status_needs_review",
        ScanStatus::Skipped => "encoding.status_skipped",
        ScanStatus::Error => "encoding.status_error",
    }
}

fn encoding_status_color(status: ScanStatus) -> Color32 {
    match status {
        ScanStatus::Unchanged => MINT,
        ScanStatus::Candidate => GOLD,
        ScanStatus::NeedsReview => BLUE,
        ScanStatus::Skipped => TEXT_DIM,
        ScanStatus::Error => DANGER,
    }
}

fn encoding_confidence_key(confidence: shoal::tag_repair::Confidence) -> &'static str {
    match confidence {
        shoal::tag_repair::Confidence::High => "encoding.trust_high",
        shoal::tag_repair::Confidence::Medium => "encoding.trust_medium",
        shoal::tag_repair::Confidence::Low => "encoding.trust_low",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::App;
    use shoal::tag_repair::ScanSummary;
    use shoal::tag_report::DiffOptions;
    use shoal::tagging::TagFormat;

    fn sample_item(
        directory: &str,
        file_name: &str,
        status: ScanStatus,
        changes: Vec<FieldChange>,
    ) -> FileScan {
        let root = PathBuf::from("/home/user/Music");
        let relative = PathBuf::from(directory).join(file_name);
        FileScan {
            root: root.clone(),
            absolute_path: root.join(&relative),
            relative_path: relative,
            directory: PathBuf::from(directory),
            format: TagFormat::Mp3,
            tag: Some("ID3v2.3".into()),
            detected_encoding: Some("windows-1251".into()),
            confidence: shoal::tag_repair::Confidence::High,
            status,
            changes,
            warnings: Vec::new(),
            reason: None,
            error: None,
            file_stamp: None,
        }
    }

    fn sample_plan() -> RepairPlan {
        let long_ru = "Очень длинное название композиции, которое должно переноситься по строкам без потери текста и без обрезания";
        let long_ja = "夜に駆けるとても長いタイトルが折り返されてもすべて表示されることを確認するためのテキスト";
        let mut candidate = sample_item(
            "Кино/Группа крови/Очень длинный каталог с названием альбома",
            "01 — очень длинное имя файла с японским 夜に駆ける и русским названием.mp3",
            ScanStatus::Candidate,
            vec![
                FieldChange {
                    field: "title".into(),
                    before: "Ãðóïïà êðîâè".into(),
                    after: "Группа крови".into(),
                    language: None,
                    description: String::new(),
                },
                FieldChange {
                    field: "artist".into(),
                    before: "Êèíî".into(),
                    after: "Кино".into(),
                    language: None,
                    description: String::new(),
                },
                FieldChange {
                    field: "comment".into(),
                    before: "ïåðâûé êîììåíòàðèé".into(),
                    after: long_ru.into(),
                    language: Some("rus".into()),
                    description: "описание".into(),
                },
                FieldChange {
                    field: "album".into(),
                    before: "ôîí".into(),
                    after: long_ja.into(),
                    language: None,
                    description: String::new(),
                },
            ],
        );
        candidate.tag = Some("ID3v2.3".into());
        let mut review = sample_item(
            "Unknown/Очень длинный путь каталога для проверки переноса",
            "02 — неоднозначный файл 夜に駆ける.mp3",
            ScanStatus::NeedsReview,
            Vec::new(),
        );
        review.detected_encoding = None;
        review.confidence = shoal::tag_repair::Confidence::Low;
        review.reason =
            Some("legacy text is too short or ambiguous; possible Shift_JIS/GBK candidate".into());
        let mut error = sample_item("Broken", "03.mp3", ScanStatus::Error, Vec::new());
        error.error = Some("failed to parse tags: invalid frame header in ID3v2".into());
        let mut unchanged = sample_item("Café/Björk", "04.flac", ScanStatus::Unchanged, Vec::new());
        unchanged.format = TagFormat::Flac;
        unchanged.tag = Some("VorbisComments".into());
        unchanged.detected_encoding = None;
        unchanged.confidence = shoal::tag_repair::Confidence::Low;
        RepairPlan {
            roots: vec![PathBuf::from("/home/user/Music")],
            summary: ScanSummary {
                scanned: 4,
                candidates: 1,
                unchanged: 1,
                needs_review: 1,
                skipped: 0,
                errors: 1,
                applied: 0,
            },
            items: vec![candidate, review, error, unchanged],
            cancelled: false,
        }
    }

    fn prepare_layout_app(app: &mut ShoalApp) {
        let plan = sample_plan();
        let selected = plan.items[0].absolute_path.clone();
        app.encoding_window.open = true;
        app.encoding_window.auto_started = true;
        app.encoding_window.scanning = false;
        app.encoding_window.scan_roots = plan.roots.clone();
        app.encoding_window.plan = Some(plan);
        app.encoding_window.selected = Some(selected.clone());
        app.encoding_window.selected_files.clear();
        app.encoding_window.selected_files.insert(selected);
        app.encoding_window.field_selected.clear();
        app.encoding_window.field_selected.insert(
            app.encoding_window.plan.as_ref().unwrap().items[0]
                .absolute_path
                .clone(),
            vec![true; 4],
        );
        app.encoding_window.manual_encoding = 0;
        app.encoding_window.backup = true;
        app.encoding_window.confirm_apply = false;
    }

    fn assert_text_layout_ok(
        ctx: &Context,
        screen: Rect,
        app: &mut ShoalApp,
        frame: &mut eframe::Frame,
        failures: &mut std::collections::BTreeSet<String>,
        language: &str,
        label: &str,
        marker: &str,
    ) {
        let mut draw = || {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| app.ui(ui, frame),
            )
        };
        draw().textures_delta.clear();
        let mut output = draw();
        output.textures_delta.clear();
        let Some(card_index) = output.shapes.iter().position(|clipped| {
            matches!(&clipped.shape, egui::Shape::Text(text)
                if text.galley.text() == marker)
        }) else {
            failures.insert(format!("{language} {label} missing marker {marker:?}"));
            return;
        };
        let mut labels: Vec<(String, Rect)> = Vec::new();
        for clipped in &output.shapes[card_index..] {
            let egui::Shape::Text(text) = &clipped.shape else {
                continue;
            };
            let bounds = text.visual_bounding_rect();
            let text_value = text.galley.text().to_string();
            let visible = bounds.intersect(clipped.clip_rect).intersect(screen);
            if !visible.is_positive() || text_value.trim().is_empty() {
                continue;
            }
            if visible.width() + 4.0 < bounds.width() && visible.height() > 6.0 {
                failures.insert(format!(
                    "{language} {label} clip {text_value:?} {bounds:?} {visible:?}"
                ));
            }
            if visible.right() > screen.right() + 1.0
                || visible.bottom() > screen.bottom() + 1.0
                || visible.left() < screen.left() - 1.0
                || visible.top() < screen.top() - 1.0
            {
                failures.insert(format!(
                    "{language} {label} outside {text_value:?} {visible:?}"
                ));
            }
            for (other, rect) in &labels {
                let overlap = visible.intersect(*rect);
                if overlap.width() > 3.0 && overlap.height() > 5.0 {
                    failures.insert(format!(
                        "{language} {label} overlap {other:?} {text_value:?} {overlap:?}"
                    ));
                }
            }
            labels.push((text_value, visible));
        }
    }

    #[test]
    #[ignore = "Run with SHOAL_DEMO=1 and isolated SHOAL_DATA_DIR"]
    fn encoding_window_apply_roundtrip() {
        assert_eq!(std::env::var("SHOAL_DEMO").as_deref(), Ok("1"));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.mp3");
        let mut frame = vec![0; 417];
        frame[..4].copy_from_slice(&[255, 251, 144, 0]);
        let mut bytes = frame.repeat(2);
        let mut tag = [0u8; 128];
        tag[..3].copy_from_slice(b"TAG");
        let text = "Спокойная ночь";
        let (raw, _, _) = encoding_rs::WINDOWS_1251.encode(text);
        tag[3..3 + raw.len()].copy_from_slice(&raw);
        bytes.extend_from_slice(&tag);
        std::fs::write(&path, &bytes).unwrap();
        let mut app = ShoalApp::new(
            &CreationContext::_new_kittest(Context::default()),
            Some("unused.png".into()),
        );
        app.encoding_window.plan = Some(sample_plan());
        app.reset_encoding_selection();
        assert_eq!(app.encoding_selection_counts(), (1, 4, false));
        app.encoding_window.manual_encoding = 1;
        app.reset_encoding_selection();
        assert!(app.encoding_window.selected_files.is_empty());
        app.encoding_window.manual_encoding = 0;
        app.encoding_window.scope = vec![path.clone()];
        app.start_encoding_scan();
        let wait = |app: &mut ShoalApp| {
            let start = std::time::Instant::now();
            while app.encoding_window.scanning {
                app.poll_encoding_scan();
                assert!(start.elapsed() < Duration::from_secs(10));
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait(&mut app);
        assert_eq!(app.encoding_selection_counts().0, 1);
        app.request_encoding_apply();
        assert!(app.encoding_window.confirm_apply);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        app.encoding_window.backup = false;
        app.apply_encoding_selection();
        let (report, tracks) = app
            .encoding_window
            .writing
            .take()
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        assert_eq!(report.summary.applied, 1);
        app.finish_encoding_apply(report, tracks);
        wait(&mut app);
        assert_eq!(app.encoding_selection_counts().0, 0);
        assert_eq!(
            shoal::tagging::read_tags(&path)
                .unwrap()
                .tag(shoal::tagging::TagKind::Id3v2)
                .unwrap()
                .field("title")
                .unwrap()
                .value,
            text
        );
    }

    #[test]
    #[ignore = "Run alone with SHOAL_DEMO=1 and system CJK/Arabic fonts"]
    fn encoding_window_layouts() {
        assert_eq!(std::env::var("SHOAL_DEMO").as_deref(), Ok("1"));
        let mut failures = std::collections::BTreeSet::new();
        for language in &crate::i18n::LANGUAGES {
            crate::i18n::set(language.code);
            let ctx = Context::default();
            let mut app = ShoalApp::new(
                &CreationContext::_new_kittest(ctx.clone()),
                Some("unused.png".into()),
            );
            let mut frame = eframe::Frame::_new_kittest();
            prepare_layout_app(&mut app);
            for (width, height) in [(1180.0, 760.0), (1440.0, 900.0)] {
                let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height));
                assert_text_layout_ok(
                    &ctx,
                    screen,
                    &mut app,
                    &mut frame,
                    &mut failures,
                    language.code,
                    "encoding",
                    crate::i18n::t("encoding.title"),
                );
                app.encoding_window.confirm_apply = true;
                assert_text_layout_ok(
                    &ctx,
                    screen,
                    &mut app,
                    &mut frame,
                    &mut failures,
                    language.code,
                    "confirm",
                    crate::i18n::t("encoding.confirm_title"),
                );
                app.encoding_window.confirm_apply = false;
            }
        }
        crate::i18n::set("ru");
        for failure in &failures {
            eprintln!("layout {failure}");
        }
        assert!(failures.is_empty(), "{} layout problems", failures.len());
    }

    #[test]
    fn tag_report_can_format_sample_plan_for_copy() {
        let plan = sample_plan();
        let diff = tag_report::format_diff(&plan, &DiffOptions::default());
        assert!(diff.contains(&format!("== /home/user/Music{}", std::path::MAIN_SEPARATOR)));
        assert!(diff.contains("Группа крови"));
    }
}
