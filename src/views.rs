//! Page bodies for each section of the Shoal window.

mod audio_view;
mod equalizer;
mod folders;
mod library;
mod now_playing;
mod output_view;
mod playlists;
mod processing;
mod settings_view;
mod volume;

use std::collections::HashSet;
use std::path::PathBuf;

use egui::{
    Align, Align2, Color32, Context, CornerRadius, CursorIcon, Id, Layout, Pos2, Rect, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};

use crate::app::{AudioTab, ShoalApp};
use crate::art::{paint_cover, paint_icon, Icon};
use crate::audio::{
    effective_preamp_db, estimated_mp3_cutoff_hz, leveling_gain_db, CrossfeedPreset, DopDspPolicy,
    DsdMode, DsdPcmRatio, EqPreset, EqSettings, LevelingMode, Mp3EnhanceSettings, OutputBitDepth,
    OutputRatePolicy, PeqBand, PeqChannel, PeqFilterKind, ResamplerQuality, VolumeMode,
    EQ_BAND_COUNT, EQ_PRESET_NAMES,
};
use crate::model::{
    Album, BrowseGroup, FolderFile, FolderGroup, FolderNode, Library, SmartKind, SmartPlaylist,
};
use crate::theme::*;
use crate::widgets::*;

const EQ_FREQ_LABELS: [&str; 15] = [
    "25", "40", "63", "100", "160", "250", "400", "630", "1k", "1.6k", "2.5k", "4k", "6.3k", "10k",
    "16k",
];

const EQ_GROUPS: [(&str, usize, usize); 3] = [("LOW", 0, 5), ("MID", 5, 10), ("HIGH", 10, 15)];

const EQ_ZONES: [(&str, usize, usize); 10] = [
    ("SUB", 0, 2),
    ("BASS", 2, 4),
    ("HI BASS", 4, 5),
    ("LO MID", 5, 7),
    ("MID", 7, 9),
    ("HI MID", 9, 10),
    ("PRES", 10, 12),
    ("HIGH", 12, 13),
    ("AIR", 13, 14),
    ("TOP", 14, 15),
];

fn total_duration_label(secs: f64) -> String {
    let mins = (secs / 60.0).round() as u64;
    if mins >= 60 {
        tr!(
            "units.hours_minutes",
            hours = mins / 60,
            minutes = mins % 60
        )
    } else {
        tr!("units.minutes", minutes = mins)
    }
}

fn fmt_rate(rate: u32) -> String {
    if rate == 0 {
        return "—".to_owned();
    }
    let (divisor, key) = if rate >= 1_000_000 {
        (1_000_000., "units.mhz")
    } else {
        (1_000., "units.khz")
    };
    let number = format!("{:.6}", rate as f64 / divisor);
    let value = number
        .trim_end_matches('0')
        .trim_end_matches('.')
        .replace('.', crate::i18n::decimal_point());
    if key == "units.mhz" {
        tr!("units.mhz", value = value)
    } else {
        tr!("units.khz", value = value)
    }
}

impl ShoalApp {
    // ── Shared page helpers ───────────────────────────────────────────
    fn filtered_ids(&self, filter: crate::app::TrackFilter) -> Vec<u64> {
        self.filtered_ids_limited(filter, None)
    }

    fn filtered_ids_limited(
        &self,
        filter: crate::app::TrackFilter,
        limit: Option<usize>,
    ) -> Vec<u64> {
        let tokens = crate::model::search_tokens(&self.search);
        let mut out = Vec::new();
        for (idx, track) in self.library.tracks.iter().enumerate() {
            if let Some(limit) = limit {
                if out.len() >= limit {
                    break;
                }
            }
            if !self.library.matches_search_at(idx, &tokens) {
                continue;
            }
            let ok = match filter {
                crate::app::TrackFilter::All => true,
                crate::app::TrackFilter::Hires => track.is_hires(),
                crate::app::TrackFilter::Lossless => track.is_lossless(),
                crate::app::TrackFilter::Lossy => !track.is_lossless() && !track.is_dsd(),
                crate::app::TrackFilter::Dsd => track.is_dsd(),
                crate::app::TrackFilter::Favorites => track.favorite,
            };
            if ok {
                out.push(track.id);
            }
        }
        out
    }
}

// ── Free painting helpers ──────────────────────────────────────────

fn draw_folder_node(
    ui: &mut Ui,
    node: &FolderNode,
    depth: usize,
    expanded: &HashSet<PathBuf>,
    library: &Library,
    current_id: Option<u64>,
    reveal: &mut bool,
    context_queue: &[u64],
    toggle: &mut Option<PathBuf>,
    play: &mut Option<(u64, Vec<u64>)>,
    remove_root: &mut Option<PathBuf>,
) {
    let is_expanded = expanded.contains(&node.path);
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::click());
    let hovered = resp.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let indent = (depth as f32 * 18.0).min(rect.width() * 0.35);
    let x = rect.left() + 6.0 + indent;
    let cy = rect.center().y;
    let count = node.track_count();
    let play_rect = Rect::from_center_size(Pos2::new(rect.right() - 18.0, cy), Vec2::splat(22.0));
    let pointer_on_play = resp
        .interact_pointer_pos()
        .is_some_and(|p| play_rect.contains(p));
    let play_resp = if count > 0 {
        Some(ui.interact(
            play_rect,
            Id::unique(("shoal_folder_tree_play", node.path.clone())),
            Sense::click(),
        ))
    } else {
        None
    };
    let play_hover = play_resp.as_ref().is_some_and(|r| r.hovered());
    let delete_rect = if depth == 0 {
        Some(Rect::from_center_size(
            Pos2::new(
                if count > 0 {
                    rect.right() - 45.0
                } else {
                    rect.right() - 18.0
                },
                cy,
            ),
            Vec2::splat(22.0),
        ))
    } else {
        None
    };
    let delete_resp = delete_rect.map(|r| {
        ui.interact(
            r,
            Id::unique(("shoal_folder_tree_remove", node.path.clone())),
            Sense::click(),
        )
    });
    let delete_hover = delete_resp.as_ref().is_some_and(|r| r.hovered());
    let pointer_on_delete = delete_resp
        .as_ref()
        .is_some_and(|r| r.clicked() || r.hovered());

    let p = ui.painter();
    if hovered {
        p.rect_filled(rect, 7.0, with_alpha(CARD_HOVER, 120));
    }
    if !node.dirs.is_empty() || !node.files.is_empty() {
        p.text(
            Pos2::new(x, cy),
            Align2::LEFT_CENTER,
            if is_expanded { "▾" } else { "▸" },
            regular(10.5),
            TEXT_DIM,
        );
    }
    paint_icon(
        p,
        Pos2::new(x + 20.0, cy),
        15.0,
        Icon::Folder,
        GOLD_BRIGHT,
        1.6,
    );
    let name_left = x + 34.0;
    let actions_left = delete_rect.map_or(play_rect.left(), |r| r.left());
    let count_right = actions_left - 8.;
    let count_width = if count > 0 {
        p.layout_no_wrap(count.to_string(), regular(10.), TEXT_DIM)
            .size()
            .x
            + 8.
    } else {
        0.
    };
    let name_right = count_right - count_width;
    let name = fit_text(
        p,
        &node.name,
        &medium(12.5),
        (name_right - name_left).max(0.),
    );
    p.text(
        Pos2::new(name_left, cy),
        Align2::LEFT_CENTER,
        name,
        medium(12.5),
        TEXT,
    );
    if count > 0 {
        p.text(
            Pos2::new(count_right, cy),
            Align2::RIGHT_CENTER,
            count.to_string(),
            regular(10.0),
            TEXT_DIM,
        );
    }
    if let (Some(dr), Some(dresp)) = (delete_rect, delete_resp.as_ref()) {
        if delete_hover {
            p.circle_filled(dr.center(), 11.0, with_alpha(DANGER, 28));
        }
        paint_icon(
            p,
            dr.center(),
            13.0,
            Icon::Trash,
            if delete_hover { DANGER } else { TEXT_FAINT },
            1.5,
        );
        if dresp.clicked() {
            *remove_root = Some(node.path.clone());
        }
    }
    if let Some(pr) = &play_resp {
        let c = play_rect.center();
        p.circle_filled(
            c,
            11.0,
            if play_hover {
                GOLD_BRIGHT
            } else {
                with_alpha(GOLD, 26)
            },
        );
        paint_icon(
            p,
            c,
            10.0,
            Icon::Play,
            if play_hover {
                Color32::from_rgb(18, 20, 24)
            } else {
                GOLD_BRIGHT
            },
            1.5,
        );
        if pr.clicked() {
            let ids = node.track_ids();
            if let Some(first) = ids.first().copied() {
                *play = Some((first, ids));
            }
        }
    }
    if resp.clicked() && !pointer_on_play && !pointer_on_delete {
        *toggle = Some(node.path.clone());
    }

    if is_expanded {
        for dir in &node.dirs {
            draw_folder_node(
                ui,
                dir,
                depth + 1,
                expanded,
                library,
                current_id,
                reveal,
                context_queue,
                toggle,
                play,
                remove_root,
            );
        }
        for file in &node.files {
            draw_folder_file(
                ui,
                file,
                depth + 1,
                library,
                current_id,
                reveal,
                context_queue,
                play,
            );
        }
    }
}

fn draw_folder_file(
    ui: &mut Ui,
    file: &FolderFile,
    depth: usize,
    library: &Library,
    current_id: Option<u64>,
    reveal: &mut bool,
    context_queue: &[u64],
    play: &mut Option<(u64, Vec<u64>)>,
) {
    let Some(track) = library.track(file.track_id) else {
        return;
    };
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 25.0), Sense::click());
    let hovered = resp.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let is_current = current_id == Some(file.track_id);
    if is_current && *reveal {
        resp.scroll_to_me(Some(Align::Center));
        *reveal = false;
    }
    let indent = (depth as f32 * 18.0).min(rect.width() * 0.35);
    let x = rect.left() + 10.0 + indent;
    let cy = rect.center().y;
    let p = ui.painter();
    if is_current {
        p.rect_filled(rect, 6.0, with_alpha(GOLD_BRIGHT, 22));
    } else if hovered {
        p.rect_filled(rect, 6.0, with_alpha(CARD_HOVER, 100));
    }
    paint_icon(
        p,
        Pos2::new(x + 6.0, cy),
        13.0,
        Icon::MusicNote,
        if is_current { GOLD_BRIGHT } else { TEXT_DIM },
        1.5,
    );
    let name = fit_text(
        p,
        &file.name,
        &regular(11.5),
        (rect.right() - (x + 20.0) - 56.0).max(40.0),
    );
    p.text(
        Pos2::new(x + 20.0, cy),
        Align2::LEFT_CENTER,
        name,
        regular(11.5),
        if is_current {
            GOLD_BRIGHT
        } else if hovered {
            TEXT
        } else {
            TEXT_SOFT
        },
    );
    p.text(
        Pos2::new(rect.right() - 10.0, cy),
        Align2::RIGHT_CENTER,
        fmt_time(track.duration),
        regular(10.0),
        TEXT_DIM,
    );
    if resp.clicked() {
        *play = Some((file.track_id, context_queue.to_vec()));
    }
}

fn section_header(ui: &mut Ui, title: &str, link: &str) -> bool {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::hover());
    let link_font = medium(11.2);
    let link_w = text_width(ui.painter(), link, &link_font) + 24.0;
    let link_rect = Rect::from_min_size(
        Pos2::new(r.right() - link_w, r.center().y - 13.0),
        Vec2::new(link_w, 26.0),
    );
    let resp = ui.interact(
        link_rect,
        Id::unique(("aura_sec_link", title)),
        Sense::click(),
    );
    let hovered = resp.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    {
        let p = ui.painter();
        p.text(
            Pos2::new(r.left(), r.center().y),
            Align2::LEFT_CENTER,
            title,
            bold(18.0),
            TEXT,
        );
        let lf = link_font;
        let txt = link;
        let txt_w = text_width(p, txt, &lf);
        let x = link_rect.right() - 14.0 - txt_w;
        p.text(
            Pos2::new(x, r.center().y),
            Align2::LEFT_CENTER,
            txt,
            lf,
            if hovered { GOLD_BRIGHT } else { TEXT_DIM },
        );
        paint_icon(
            p,
            Pos2::new(link_rect.right() - 7.0, r.center().y),
            11.0,
            Icon::ChevronRight,
            if hovered { GOLD_BRIGHT } else { TEXT_DIM },
            1.7,
        );
    }
    resp.clicked()
}

fn draw_settings_card(
    p: &egui::Painter,
    rect: Rect,
    icon: Icon,
    title: &str,
    subtitle: &str,
    compact: bool,
) {
    gradient_round_rect(
        p,
        rect,
        18.0,
        Color32::from_rgb(17, 25, 38),
        Color32::from_rgb(14, 22, 34),
        Color32::from_rgb(11, 17, 27),
        Color32::from_rgb(12, 19, 30),
    );
    p.rect_stroke(rect, 18.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    let ic = Pos2::new(
        rect.left() + if compact { 31.0 } else { 35.0 },
        rect.top() + if compact { 26.0 } else { 30.0 },
    );
    let ir = if compact { 14.5 } else { 17.0 };
    p.circle_filled(ic, ir, with_alpha(GOLD, 22));
    paint_icon(p, ic, ir + 1.0, icon, GOLD_BRIGHT, 1.7);
    p.text(
        Pos2::new(ic.x + 26.0, ic.y - if compact { 8.0 } else { 9.0 }),
        Align2::LEFT_CENTER,
        title,
        medium(if compact { 13.8 } else { 15.0 }),
        TEXT,
    );
    p.text(
        Pos2::new(ic.x + 26.0, ic.y + if compact { 8.0 } else { 9.0 }),
        Align2::LEFT_CENTER,
        subtitle,
        regular(if compact { 9.6 } else { 10.6 }),
        TEXT_DIM,
    );
}

fn paint_waveform(
    p: &egui::Painter,
    rect: Rect,
    seed: u64,
    progress: f32,
    playing: bool,
    time: f32,
    accent: Color32,
) {
    let bars = ((rect.width() / 7.0).floor() as usize).clamp(28, 72);
    let gap = 3.4;
    let bw = ((rect.width() - gap * (bars as f32 - 1.0)) / bars as f32).max(1.8);
    let cy = rect.center().y;
    let phase = seed as f32 * 0.37;
    for i in 0..bars {
        let t = i as f32 / (bars as f32 - 1.0);
        let raw = ((i as f32 * 12.9898 + seed as f32 * 78.233).sin() * 43758.5453).abs();
        let n = raw - raw.floor();
        let env = (t * std::f32::consts::PI).sin().powf(0.55);
        let mut amp = (0.25 + 0.75 * n) * env;
        if playing {
            amp *= 0.80 + 0.20 * (time * (3.2 + n * 2.0) + phase + i as f32 * 0.58).sin();
        }
        let h = (amp * (rect.height() * 0.92)).max(3.0);
        let x = rect.left() + i as f32 * (bw + gap);
        let played = t <= progress;
        let bar = Rect::from_center_size(Pos2::new(x + bw * 0.5, cy), Vec2::new(bw, h));
        let col = if played {
            with_alpha(accent, 195)
        } else {
            Color32::from_rgb(44, 59, 80)
        };
        p.rect_filled(bar, bw * 0.5, col);
    }
    // progress dot
    let px = rect.left() + rect.width() * progress.clamp(0.0, 1.0);
    p.circle_filled(Pos2::new(px, cy), 7.0, with_alpha(accent, 42));
    p.circle_filled(Pos2::new(px, cy), 3.4, Color32::from_rgb(250, 247, 240));
}

fn paint_avatar(p: &egui::Painter, center: Pos2, radius: f32, seed: u64, name: &str) {
    let h = (seed % 360) as f32;
    let c1 = hsv_to_rgb(h, 0.55, 0.72);
    let c2 = hsv_to_rgb((h + 48.0) % 360.0, 0.62, 0.42);
    let rect = Rect::from_center_size(center, Vec2::splat(radius * 2.0));
    gradient_round_rect(p, rect, radius, c1, mix(c1, c2, 0.4), c2, mix(c1, c2, 0.6));
    // initials
    let initials: String = name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    p.text(
        center,
        Align2::CENTER_CENTER,
        if initials.is_empty() {
            "A".to_owned()
        } else {
            initials
        },
        bold(radius * 0.64),
        Color32::from_rgba_unmultiplied(255, 255, 255, 225),
    );
    p.circle_stroke(
        center,
        radius,
        Stroke::new(1.2, Color32::from_white_alpha(50)),
    );
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> Color32 {
    let c = v * s;
    let hp = (h % 360.0) / 60.0;
    let x = c * (1.0 - ((hp % 2.0) - 1.0).abs());
    let (r, g, b) = match hp as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    Color32::from_rgb(
        ((r + m) * 255.0).round() as u8,
        ((g + m) * 255.0).round() as u8,
        ((b + m) * 255.0).round() as u8,
    )
}

fn wrap_lines(
    p: &egui::Painter,
    text: &str,
    font: &egui::FontId,
    width: f32,
    max_lines: usize,
) -> Vec<String> {
    if max_lines == 0 || width <= 0.0 {
        return Vec::new();
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut truncated = false;
    for (idx, raw) in words.iter().enumerate() {
        let word = fit_text(p, raw, font, width);
        let candidate = if current.is_empty() {
            word.clone()
        } else {
            format!("{current} {word}")
        };
        if text_width(p, &candidate, font) <= width || current.is_empty() {
            current = candidate;
            if idx + 1 < words.len() && lines.len() + 1 >= max_lines {
                truncated = true;
                break;
            }
        } else if lines.len() + 1 >= max_lines {
            truncated = true;
            break;
        } else {
            lines.push(std::mem::take(&mut current));
            current = word;
        }
    }
    if !current.is_empty() && lines.len() < max_lines {
        lines.push(current);
    }
    if truncated {
        if let Some(last) = lines.last_mut() {
            if !last.ends_with('…') {
                last.push('…');
            }
        }
    }
    for line in &mut lines {
        if text_width(p, line, font) > width {
            *line = fit_text(p, line, font, width);
        }
    }
    lines
}

fn allocate_audio_card(
    ui: &mut Ui,
    width: f32,
    height: f32,
    icon: Icon,
    title: &str,
    subtitle: &str,
    compact: bool,
) -> Rect {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    draw_settings_card(ui.painter(), rect, icon, title, subtitle, compact);
    rect
}

fn section_caption(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(medium(8.2)).color(GOLD));
}

pub(crate) fn audio_row_toggle(ui: &mut Ui, title: &str, subtitle: &str, value: &mut bool) -> bool {
    let rtl = crate::i18n::current().code == "ar";
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 38.0), Sense::hover());
    let x = if rtl { rect.right() } else { rect.left() };
    let align = if rtl {
        Align2::RIGHT_CENTER
    } else {
        Align2::LEFT_CENTER
    };
    let p = ui.painter();
    p.text(
        Pos2::new(x, rect.center().y - 7.8),
        align,
        title,
        medium(11.2),
        if *value { TEXT } else { TEXT_SOFT },
    );
    let sub = fit_text(p, subtitle, &regular(9.2), width - 64.0);
    p.text(
        Pos2::new(x, rect.center().y + 7.8),
        align,
        sub,
        regular(9.2),
        TEXT_DIM,
    );
    let sw_rect = Rect::from_center_size(
        Pos2::new(
            if rtl {
                rect.left() + 23.0
            } else {
                rect.right() - 23.0
            },
            rect.center().y,
        ),
        Vec2::new(42.0, 24.0),
    );
    let mut sui = ui.new_child(
        UiBuilder::new()
            .max_rect(sw_rect)
            .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
    );
    toggle_switch(&mut sui, value)
}

fn chip_row(ui: &mut Ui, labels: &[&str], selected: usize) -> Option<usize> {
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
        for (i, label) in labels.iter().enumerate() {
            if ghost_button(ui, label, None, selected == i, 25.0).clicked() {
                clicked = Some(i);
            }
        }
    });
    clicked
}

fn custom_slider_value(ui: &mut Ui, width: f32, value: f32, accent: Color32) -> Option<f32> {
    let so = slider(
        ui,
        width,
        value,
        accent,
        Color32::from_rgb(35, 47, 65),
        26.0,
    );
    if so.changed || so.response.clicked() || so.response.dragged() {
        if let Some(pos) = so.response.interact_pointer_pos() {
            let r = so.response.rect;
            let pad = 7.0;
            let usable = (r.width() - pad * 2.0).max(1.0);
            return Some(((pos.x - r.left() - pad) / usable).clamp(0.0, 1.0));
        }
    }
    None
}

fn text_gold_or_soft() -> Color32 {
    GOLD
}
