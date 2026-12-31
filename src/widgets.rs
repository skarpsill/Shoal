//! Small custom-drawn interactive controls used across Shoal.

use std::sync::atomic::{AtomicBool, Ordering};

use egui::{
    Align2, Color32, CursorIcon, Id, Pos2, Rect, Response, Sense, Stroke, StrokeKind, TextEdit, Ui,
    Vec2,
};

use crate::art::{paint_icon, Icon};
use crate::theme::{
    bold, medium, regular, text_width, with_alpha, BORDER, CARD, CARD_HOVER, GOLD, GOLD_BRIGHT,
    GOLD_DEEP, MINT, PANEL, TEXT, TEXT_DIM, TEXT_FAINT, TEXT_SOFT,
};

static TOOLTIPS_ENABLED: AtomicBool = AtomicBool::new(true);

/// Screenshot captures disable hover tooltips so the saved picture stays clean.
pub fn set_tooltips_enabled(enabled: bool) {
    TOOLTIPS_ENABLED.store(enabled, Ordering::Relaxed);
}

fn tooltips_enabled() -> bool {
    TOOLTIPS_ENABLED.load(Ordering::Relaxed)
}

pub struct SliderOut {
    pub changed: bool,
    pub response: Response,
}

/// Circular flat icon button with hover highlight.
pub fn icon_button(
    ui: &mut Ui,
    icon: Icon,
    size: f32,
    color: Color32,
    hover_color: Color32,
    tooltip: &str,
) -> Response {
    icon_button_bg(ui, icon, size, color, hover_color, None, tooltip)
}

pub fn icon_button_bg(
    ui: &mut Ui,
    icon: Icon,
    size: f32,
    color: Color32,
    hover_color: Color32,
    bg: Option<Color32>,
    tooltip: &str,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let painter = ui.painter();
    if let Some(fill) = bg {
        painter.circle_filled(rect.center(), rect.width() * 0.5, fill);
    }
    if hovered {
        painter.circle_filled(
            rect.center(),
            rect.width() * 0.5,
            with_alpha(hover_color, if bg.is_some() { 24 } else { 20 }),
        );
    }
    paint_icon(
        painter,
        rect.center(),
        rect.width() * 0.52,
        icon,
        if hovered { hover_color } else { color },
        1.8,
    );
    if tooltip.is_empty() || !tooltips_enabled() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

/// Primary mint-gradient button.
pub fn gold_button(ui: &mut Ui, label: &str, icon: Option<Icon>, height: f32) -> Response {
    let font = bold(13.5);
    let text_w = text_width(ui.painter(), label, &font);
    let icon_w = if icon.is_some() { 22.0 } else { 0.0 };
    let width = text_w + icon_w + 34.0;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let painter = ui.painter();
    let (left, right) = if hovered {
        (Color32::from_rgb(222, 255, 246), GOLD_BRIGHT)
    } else {
        (GOLD_BRIGHT, GOLD)
    };
    if hovered {
        crate::theme::radial_glow(
            painter,
            rect.center(),
            rect.width() * 0.9,
            with_alpha(GOLD, 70),
            0.45,
        );
    }
    crate::theme::gradient_h_round_rect(painter, rect, 11.0, left, right);
    let mut x = rect.left() + 17.0;
    if let Some(ic) = icon {
        paint_icon(
            painter,
            Pos2::new(x + 7.0, rect.center().y),
            16.0,
            ic,
            Color32::from_rgb(8, 26, 34),
            2.0,
        );
        x += 22.0;
    }
    painter.text(
        Pos2::new(x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        Color32::from_rgb(8, 26, 34),
    );
    response
}

/// Secondary dark pill button with optional leading icon and active state.
pub fn ghost_button(
    ui: &mut Ui,
    label: &str,
    icon: Option<Icon>,
    active: bool,
    height: f32,
) -> Response {
    let font = medium(12.5);
    let text_w = text_width(ui.painter(), label, &font);
    let icon_w = if icon.is_some() { 21.0 } else { 0.0 };
    let width = text_w + icon_w + 26.0;
    ghost_button_sized(ui, label, icon, active, height, width)
}

pub fn ghost_button_sized(
    ui: &mut Ui,
    label: &str,
    icon: Option<Icon>,
    active: bool,
    height: f32,
    width: f32,
) -> Response {
    let font = medium(12.5);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let painter = ui.painter();
    let fill = if active {
        with_alpha(GOLD, 26)
    } else if hovered {
        CARD_HOVER
    } else {
        CARD
    };
    let stroke = if active {
        Stroke::new(1.0, with_alpha(GOLD, 130))
    } else if hovered {
        Stroke::new(1.0, with_alpha(GOLD, 80))
    } else {
        Stroke::new(1.0, BORDER)
    };
    painter.rect(rect, 11.0, fill, stroke, StrokeKind::Inside);
    let tw = text_width(painter, label, &font);
    let icon_w = if icon.is_some() { 20.0 } else { 0.0 };
    let start = rect.center().x - (tw + icon_w) * 0.5;
    let tcol = if active {
        GOLD_BRIGHT
    } else if hovered {
        TEXT
    } else {
        TEXT_SOFT
    };
    let mut x = start;
    if let Some(ic) = icon {
        paint_icon(
            painter,
            Pos2::new(x + 7.0, rect.center().y),
            14.0,
            ic,
            tcol,
            1.8,
        );
        x += 20.0;
    }
    painter.text(
        Pos2::new(x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        tcol,
    );
    response
}

/// Roundish icon-only secondary button with visible background.
pub fn square_button(ui: &mut Ui, icon: Icon, size: f32, active: bool, tooltip: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let painter = ui.painter();
    let fill = if active {
        with_alpha(GOLD, 24)
    } else if hovered {
        CARD_HOVER
    } else {
        CARD
    };
    let stroke = if active || hovered {
        Stroke::new(1.0, with_alpha(GOLD, if active { 120 } else { 70 }))
    } else {
        Stroke::new(1.0, BORDER)
    };
    painter.rect(rect, 10.0, fill, stroke, StrokeKind::Inside);
    paint_icon(
        painter,
        rect.center(),
        size * 0.46,
        icon,
        if active || hovered {
            GOLD_BRIGHT
        } else {
            TEXT_SOFT
        },
        1.8,
    );
    if tooltip.is_empty() || !tooltips_enabled() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

/// Large mint play/pause button for the transport bar: a filled accent disc
/// with the classic dark play triangle or pause bars.
pub fn play_button(ui: &mut Ui, playing: bool, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let t = ui.ctx().animate_bool(response.id, hovered);
    let r = size * 0.5 * (1.0 + 0.04 * t);
    let center = rect.center();
    let painter = ui.painter();
    crate::theme::radial_glow(
        painter,
        center,
        r * (2.0 + 0.25 * t),
        with_alpha(GOLD, if hovered { 100 } else { 55 }),
        0.45,
    );
    painter.circle_filled(
        center,
        r,
        if hovered {
            Color32::from_rgb(222, 255, 246)
        } else {
            GOLD_BRIGHT
        },
    );
    painter.circle_stroke(center, r, Stroke::new(1.2, with_alpha(Color32::WHITE, 70)));
    painter.circle_stroke(
        center + Vec2::new(0.0, 1.0),
        r - 1.0,
        Stroke::new(2.0, with_alpha(GOLD_DEEP, 90)),
    );
    paint_icon(
        painter,
        center
            + if playing {
                Vec2::new(0.0, 0.0)
            } else {
                Vec2::new(1.5, 0.0)
            },
        size * 0.46,
        if playing { Icon::Pause } else { Icon::Play },
        Color32::from_rgb(8, 26, 34),
        2.2,
    );
    if tooltips_enabled() {
        response.on_hover_text(if playing {
            crate::i18n::t("play_button.pause_tooltip")
        } else {
            crate::i18n::t("play_button.play_tooltip")
        })
    } else {
        response
    }
}

/// Horizontal custom slider. Returns new-value-was-requested alongside the Response.
pub fn slider(
    ui: &mut Ui,
    width: f32,
    value: f32,
    accent: Color32,
    track_color: Color32,
    height: f32,
) -> SliderOut {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, height.max(22.0)), Sense::click_and_drag());
    let hovered = response.hovered() || response.dragged();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let mut value = value.clamp(0.0, 1.0);
    let mut changed = false;
    if response.clicked() || response.dragged() {
        if let Some(pos) = response.interact_pointer_pos() {
            let pad = 7.0;
            let usable = (rect.width() - pad * 2.0).max(1.0);
            let nv = ((pos.x - rect.left() - pad) / usable).clamp(0.0, 1.0);
            if (nv - value).abs() > f32::EPSILON {
                value = nv;
                changed = true;
            }
        }
    }
    let pad = 7.0;
    let x0 = rect.left() + pad;
    let x1 = rect.right() - pad;
    let y = rect.center().y;
    let knob_x = x0 + (x1 - x0) * value;
    let track_h = if hovered { 5.5 } else { 4.0 };
    let painter = ui.painter();
    let track = Rect::from_min_max(
        Pos2::new(x0, y - track_h * 0.5),
        Pos2::new(x1, y + track_h * 0.5),
    );
    painter.rect_filled(track, track_h * 0.5, track_color);
    if knob_x > x0 + 0.5 {
        let fill = Rect::from_min_max(
            Pos2::new(x0, y - track_h * 0.5),
            Pos2::new(knob_x, y + track_h * 0.5),
        );
        crate::theme::gradient_h_round_rect(
            painter,
            fill,
            track_h * 0.5,
            with_alpha(accent, 150),
            accent,
        );
    }
    let kr = if hovered { 7.0 } else { 5.5 };
    painter.circle_filled(
        Pos2::new(knob_x, y),
        kr + 5.0,
        with_alpha(accent, if hovered { 36 } else { 0 }),
    );
    painter.circle_filled(Pos2::new(knob_x, y), kr, Color32::from_rgb(250, 247, 240));
    painter.circle_stroke(
        Pos2::new(knob_x, y),
        kr,
        Stroke::new(1.2, with_alpha(accent, 220)),
    );
    SliderOut { changed, response }
}

/// Toggle switch. Returns true if toggled.
pub fn toggle_switch(ui: &mut Ui, on: &mut bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(42.0, 24.0), Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let mut changed = false;
    if response.clicked() {
        *on = !*on;
        changed = true;
    }
    let t = ui.ctx().animate_bool(response.id, *on);
    let painter = ui.painter();
    let bg = crate::theme::mix(BORDER, MINT, t);
    painter.rect_filled(rect, rect.height() * 0.5, bg);
    if *on {
        painter.rect_stroke(
            rect,
            rect.height() * 0.5,
            Stroke::new(1.0, with_alpha(MINT, 110)),
            StrokeKind::Inside,
        );
    }
    let knob_r = 9.0;
    let knob_x = rect.left() + knob_r + 3.0 + (rect.width() - knob_r * 2.0 - 6.0) * t;
    painter.circle_filled(
        Pos2::new(knob_x, rect.center().y),
        knob_r,
        if *on {
            Color32::from_rgb(10, 22, 20)
        } else {
            Color32::from_rgb(190, 200, 214)
        },
    );
    if *on {
        painter.circle_filled(Pos2::new(knob_x, rect.center().y), 3.2, MINT);
    }
    changed
}

/// Search field with leading icon, subtle background and hint.
pub fn search_field(ui: &mut Ui, query: &mut String, width: f32) -> Response {
    let height = 38.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let painter = ui.painter().clone();
    let hovered_or_focus =
        ui.rect_contains_pointer(rect) || ui.memory(|m| m.has_focus(Id::unique("aura_search")));
    let fill = if hovered_or_focus { CARD_HOVER } else { PANEL };
    let stroke = if hovered_or_focus {
        Stroke::new(1.0, with_alpha(GOLD, 85))
    } else {
        Stroke::new(1.0, BORDER)
    };
    (&painter).rect(rect, 11.0, fill, stroke, StrokeKind::Inside);
    paint_icon(
        &painter,
        Pos2::new(rect.left() + 20.0, rect.center().y),
        15.0,
        Icon::Search,
        TEXT_DIM,
        1.8,
    );
    let edit_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 36.0, rect.top() + 5.0),
        Pos2::new(rect.right() - 10.0, rect.bottom() - 5.0),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(edit_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let response = child.add(
        TextEdit::singleline(query)
            .id(Id::unique("aura_search"))
            .frame(egui::Frame::NONE)
            .hint_text(
                egui::RichText::new(crate::i18n::t("search.placeholder"))
                    .color(TEXT_DIM)
                    .size(13.0),
            )
            .desired_width(edit_rect.width())
            .font(regular(13.0))
            .text_color(TEXT),
    );
    // Clear button
    if !query.is_empty() {
        let crect = Rect::from_center_size(
            Pos2::new(rect.right() - 19.0, rect.center().y),
            Vec2::splat(20.0),
        );
        let cresp = ui.interact(crect, Id::unique("aura_search_clear"), Sense::click());
        if cresp.hovered() {
            (&painter).circle_filled(crect.center(), 10.0, with_alpha(Color32::WHITE, 18));
        }
        paint_icon(
            &painter,
            crect.center(),
            10.0,
            Icon::Close,
            if cresp.hovered() { TEXT } else { TEXT_DIM },
            1.8,
        );
        if cresp.clicked() {
            query.clear();
        }
    }
    response
}

/// Tiny vertical scrollbar-ish separator label helper.
pub fn section_label(ui: &mut Ui, label: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::hover());
    let p = ui.painter();
    crate::theme::tracked(
        p,
        Pos2::new(rect.left(), rect.center().y - 6.0),
        label,
        medium(10.0),
        TEXT_FAINT,
        1.6,
    );
}

/// Draw an empty-state block centered inside the available space.
pub fn empty_state(
    ui: &mut Ui,
    icon: Icon,
    title: &str,
    subtitle: &str,
    action: Option<(&str, Icon)>,
) -> Option<Response> {
    let (rect, _) = ui.allocate_exact_size(ui.available_size_before_wrap(), Sense::hover());
    let painter = ui.painter();
    let c = Pos2::new(rect.center().x, rect.center().y - 22.0);
    crate::theme::radial_glow(painter, c, 110.0, with_alpha(GOLD, 50), 0.45);
    let circle = Rect::from_center_size(c, Vec2::splat(72.0));
    painter.circle_filled(circle.center(), 36.0, CARD);
    painter.circle_stroke(circle.center(), 36.0, Stroke::new(1.0, BORDER));
    paint_icon(painter, c, 28.0, icon, GOLD, 1.8);
    painter.text(
        Pos2::new(c.x, c.y + 62.0),
        Align2::CENTER_CENTER,
        title,
        bold(20.0),
        TEXT,
    );
    painter.text(
        Pos2::new(c.x, c.y + 88.0),
        Align2::CENTER_CENTER,
        subtitle,
        regular(13.0),
        TEXT_SOFT,
    );
    if let Some((label, ic)) = action {
        let w = 200.0;
        let btn_rect = Rect::from_center_size(Pos2::new(c.x, c.y + 136.0), Vec2::new(w, 42.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(btn_rect).layout(
            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
        ));
        let resp = gold_button(&mut child, label, Some(ic), 40.0);
        return Some(resp);
    }
    None
}
