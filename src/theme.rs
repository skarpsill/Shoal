//! Visual language for Shoal: colours, fonts and small paint helpers.

use std::sync::Arc;

use egui::{
    epaint::Shadow, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Mesh, Painter,
    Pos2, Rect, Shape, Stroke, StrokeKind, TextStyle, Vec2,
};

// ── Palette ────────────────────────────────────────────────────────────────
pub const BG: Color32 = Color32::from_rgb(9, 12, 18);
pub const SIDEBAR: Color32 = Color32::from_rgb(8, 11, 16);
pub const PANEL: Color32 = Color32::from_rgb(11, 16, 24);
pub const CARD: Color32 = Color32::from_rgb(16, 23, 34);
pub const CARD_HOVER: Color32 = Color32::from_rgb(21, 30, 44);
pub const CARD_HIGH: Color32 = Color32::from_rgb(24, 34, 49);
pub const BORDER: Color32 = Color32::from_rgb(29, 40, 56);
pub const BORDER_SOFT: Color32 = Color32::from_rgb(22, 31, 45);
pub const TEXT: Color32 = Color32::from_rgb(240, 244, 250);
pub const TEXT_SOFT: Color32 = Color32::from_rgb(176, 186, 202);
pub const TEXT_DIM: Color32 = Color32::from_rgb(110, 123, 144);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(74, 86, 105);

// Primary accent (legacy constant names kept for the existing call sites):
// sea-wave mint/aqua from the Shoal icon palette.
pub const GOLD: Color32 = Color32::from_rgb(111, 232, 207);
pub const GOLD_BRIGHT: Color32 = Color32::from_rgb(194, 255, 238);
pub const GOLD_DEEP: Color32 = Color32::from_rgb(19, 143, 152);
pub const MINT: Color32 = Color32::from_rgb(101, 226, 192);
// Shoal brand palette: deep-sea tile with mint/aqua fish silhouettes.
pub const SHOAL_DEEP: Color32 = Color32::from_rgb(3, 25, 36);
pub const SHOAL_TILE_HIGH: Color32 = Color32::from_rgb(13, 83, 96);
pub const SHOAL_MINT: Color32 = Color32::from_rgb(140, 245, 225);
pub const SHOAL_AQUA: Color32 = Color32::from_rgb(57, 217, 196);
pub const SHOAL_TEAL: Color32 = Color32::from_rgb(19, 143, 152);
pub const BLUE: Color32 = Color32::from_rgb(121, 153, 255);
pub const VIOLET: Color32 = Color32::from_rgb(160, 125, 255);
pub const DANGER: Color32 = Color32::from_rgb(242, 125, 125);

// ── Fonts ──────────────────────────────────────────────────────────────────
const FONT_REGULAR: &[u8] = include_bytes!("../assets/fonts/Roboto-Regular.ttf");
const FONT_MEDIUM: &[u8] = include_bytes!("../assets/fonts/Roboto-Medium.ttf");
const FONT_BOLD: &[u8] = include_bytes!("../assets/fonts/NotoSans-Bold.ttf");

pub fn family_bold() -> FontFamily {
    FontFamily::Name("aura-bold".into())
}
pub fn family_medium() -> FontFamily {
    FontFamily::Name("aura-medium".into())
}

pub fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn medium(size: f32) -> FontId {
    FontId::new(size, family_medium())
}
pub fn bold(size: f32) -> FontId {
    FontId::new(size, family_bold())
}

/// Load a system CJK font (Noto CJK, Microsoft YaHei, Meiryo, WenQuanYi ...)
/// so track titles and artist names in Chinese/Japanese/Korean render correctly
/// on both Linux and Windows. Returns the font id inserted into `fonts`.
fn load_cjk_fallback(fonts: &mut FontDefinitions) -> Option<String> {
    const CANDIDATES: &[&str] = &[
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\msyh.ttf",
        "C:\\Windows\\Fonts\\meiryo.ttc",
        "C:\\Windows\\Fonts\\YuGothM.ttc",
        "C:\\Windows\\Fonts\\simsun.ttc",
    ];
    let mut paths: Vec<std::path::PathBuf> =
        CANDIDATES.iter().map(std::path::PathBuf::from).collect();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home = std::path::PathBuf::from(home);
        paths.push(home.join(".local/share/fonts/NotoSansCJK-Regular.ttc"));
        paths.push(home.join("AppData/Local/Microsoft/Windows/Fonts/NotoSansCJK-Regular.ttc"));
    }
    // Extra Linux distributions put CJK fonts in versioned or language-specific paths.
    if let Ok(entries) = std::fs::read_dir("/usr/share/fonts") {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Ok(inner) = std::fs::read_dir(&path) {
                for item in inner.flatten() {
                    let p = item.path();
                    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                        let lower = name.to_lowercase();
                        let family = lower.starts_with("notosanscjk")
                            || lower.starts_with("notoserifcjk")
                            || lower.starts_with("sourcehansans");
                        if family && lower.contains("regular") {
                            paths.push(p);
                        }
                    }
                }
            }
        }
    }
    let path = paths.into_iter().find(|p| p.is_file())?;
    let bytes = std::fs::read(&path).ok()?;
    let id = "shoal-cjk".to_owned();
    fonts
        .font_data
        .insert(id.clone(), Arc::new(FontData::from_owned(bytes)));
    Some(id)
}

pub fn setup(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    fonts.font_data.insert(
        "aura-regular".to_owned(),
        Arc::new(FontData::from_static(FONT_REGULAR)),
    );
    fonts.font_data.insert(
        "aura-medium".to_owned(),
        Arc::new(FontData::from_static(FONT_MEDIUM)),
    );
    fonts.font_data.insert(
        "aura-bold".to_owned(),
        Arc::new(FontData::from_static(FONT_BOLD)),
    );

    // Cyrillic is covered by Roboto. CJK metadata (Japanese/Chinese/Korean)
    // needs a system fallback because the bundled UI fonts are Latin/Cyrillic.
    let cjk_id = load_cjk_fallback(&mut fonts);

    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    prop.insert(0, "aura-regular".to_owned());
    prop.insert(1, "aura-medium".to_owned());
    prop.insert(2, "aura-bold".to_owned());
    if let Some(id) = &cjk_id {
        prop.push(id.clone());
    }

    let mut bold_family = vec![
        "aura-bold".to_owned(),
        "aura-medium".to_owned(),
        "aura-regular".to_owned(),
    ];
    let mut medium_family = vec!["aura-medium".to_owned(), "aura-regular".to_owned()];
    let mut mono_family = vec![
        "aura-medium".to_owned(),
        "aura-regular".to_owned(),
        "Hack".to_owned(),
    ];
    if let Some(id) = &cjk_id {
        bold_family.push(id.clone());
        medium_family.push(id.clone());
        mono_family.push(id.clone());
    }
    fonts.families.insert(family_bold(), bold_family);
    fonts.families.insert(family_medium(), medium_family);
    fonts.families.insert(FontFamily::Monospace, mono_family);

    for path in [
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/noto/NotoSansArabic-Regular.ttf",
        r"C:\Windows\Fonts	ahoma.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/GeezaPro.ttc",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("shoal-ar".into(), Arc::new(FontData::from_owned(bytes)));
            for family in fonts.families.values_mut() {
                family.push("shoal-ar".into());
            }
            break;
        }
    }
    ctx.set_fonts(fonts);

    let mut style = (*ctx.global_style()).clone();
    style.text_styles = [
        (TextStyle::Heading, bold(24.0)),
        (TextStyle::Body, regular(14.0)),
        (TextStyle::Button, medium(13.5)),
        (TextStyle::Small, regular(11.5)),
        (TextStyle::Monospace, medium(12.0)),
    ]
    .into();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 7.0);
    style.spacing.window_margin = egui::Margin::same(0);
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = BG;
    style.visuals.window_fill = CARD;
    style.visuals.extreme_bg_color = PANEL;
    style.visuals.faint_bg_color = CARD;
    style.visuals.override_text_color = Some(TEXT);
    style.visuals.selection.bg_fill = with_alpha(GOLD, 70);
    style.visuals.selection.stroke = Stroke::new(1.0, GOLD_BRIGHT);
    style.visuals.hyperlink_color = GOLD;
    style.visuals.window_stroke = Stroke::new(1.0, BORDER);
    style.visuals.window_corner_radius = egui::CornerRadius::same(18);
    style.visuals.window_shadow = Shadow {
        offset: [0, 18],
        blur: 42,
        spread: 0,
        color: Color32::from_black_alpha(160),
    };
    style.visuals.popup_shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(120),
    };
    style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    style.visuals.widgets.inactive.bg_fill = CARD;
    style.visuals.widgets.inactive.weak_bg_fill = CARD;
    style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_SOFT);
    style.visuals.widgets.hovered.bg_fill = CARD_HOVER;
    style.visuals.widgets.hovered.weak_bg_fill = CARD_HOVER;
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, with_alpha(GOLD, 150));
    style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    style.visuals.widgets.active.bg_fill = CARD_HIGH;
    style.visuals.widgets.active.weak_bg_fill = CARD_HIGH;
    style.visuals.widgets.active.bg_stroke = Stroke::new(1.0, GOLD);
    style.visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT);
    style.visuals.widgets.open.bg_fill = CARD_HOVER;
    ctx.set_global_style(style);
}

// ── Colour helpers ─────────────────────────────────────────────────────────
pub fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        lerp(a.r(), b.r()),
        lerp(a.g(), b.g()),
        lerp(a.b(), b.b()),
        lerp(a.a(), b.a()),
    )
}

/// Brighten/darken a colour in linear-ish space.
// ── Paint helpers ──────────────────────────────────────────────────────────
pub fn text_width(painter: &Painter, value: &str, font: &FontId) -> f32 {
    painter
        .layout_no_wrap(value.to_owned(), font.clone(), Color32::WHITE)
        .size()
        .x
}

/// Letter-spaced text. Returns the width drawn.
pub fn tracked(
    painter: &Painter,
    left_top: Pos2,
    value: &str,
    font: FontId,
    color: Color32,
    tracking: f32,
) -> f32 {
    if crate::i18n::current().code == "ar" {
        return painter
            .text(left_top, Align2::LEFT_TOP, value, font, color)
            .width();
    }
    let mut x = left_top.x;
    for ch in value.chars() {
        if ch == ' ' {
            x += text_width(painter, " ", &font) + tracking;
            continue;
        }
        let s = ch.to_string();
        let galley = painter.layout_no_wrap(s, font.clone(), color);
        let w = galley.size().x;
        painter.galley(Pos2::new(x, left_top.y), galley, color);
        x += w + tracking;
    }
    (x - left_top.x - tracking).max(0.0)
}

pub fn tracked_width(painter: &Painter, value: &str, font: &FontId, tracking: f32) -> f32 {
    if crate::i18n::current().code == "ar" {
        return text_width(painter, value, font);
    }
    let mut w = 0.0;
    for ch in value.chars() {
        let s = if ch == ' ' { " " } else { &ch.to_string()[..] };
        w += text_width(painter, s, font) + tracking;
    }
    (w - tracking).max(0.0)
}

/// Truncate text with an ellipsis so it fits into `max_width` pixels.
pub fn fit_text(painter: &Painter, value: &str, font: &FontId, max_width: f32) -> String {
    if max_width <= 0.0 {
        return String::new();
    }
    if text_width(painter, value, font) <= max_width {
        return value.to_owned();
    }
    let ell = "…";
    let ell_w = text_width(painter, ell, font);
    if ell_w > max_width {
        return String::new();
    }
    let mut out = String::new();
    for ch in value.chars() {
        let mut candidate = out.clone();
        candidate.push(ch);
        if text_width(painter, &candidate, font) + ell_w > max_width {
            break;
        }
        out = candidate;
    }
    out.push('…');
    out
}

/// Lay out wrapped text at `left_top`, clamped to `wrap_width`; returns the height used.
/// Format seconds as m:ss (or h:mm:ss for long tracks).
pub fn fmt_time(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn bilerp(tl: Color32, tr: Color32, br: Color32, bl: Color32, u: f32, v: f32) -> Color32 {
    let top = mix(tl, tr, u);
    let bottom = mix(bl, br, u);
    mix(top, bottom, v)
}

pub fn rounded_rect_outline(rect: Rect, radius: f32, steps: usize) -> Vec<Pos2> {
    let r = radius
        .min(rect.width() * 0.5)
        .min(rect.height() * 0.5)
        .max(0.0);
    if r < 0.5 {
        return vec![
            rect.left_top(),
            rect.right_top(),
            rect.right_bottom(),
            rect.left_bottom(),
        ];
    }
    let mut pts = Vec::with_capacity(steps * 4 + 8);
    let corners = [
        (
            Pos2::new(rect.right() - r, rect.top() + r),
            -std::f32::consts::FRAC_PI_2,
        ),
        (Pos2::new(rect.right() - r, rect.bottom() - r), 0.0),
        (
            Pos2::new(rect.left() + r, rect.bottom() - r),
            std::f32::consts::FRAC_PI_2,
        ),
        (
            Pos2::new(rect.left() + r, rect.top() + r),
            std::f32::consts::PI,
        ),
    ];
    for (center, start) in corners {
        for i in 0..=steps {
            let a = start + (std::f32::consts::FRAC_PI_2) * (i as f32 / steps as f32);
            pts.push(Pos2::new(center.x + r * a.cos(), center.y + r * a.sin()));
        }
    }
    pts
}

/// Fill a rounded rectangle with a smooth bilinear four-corner gradient.
pub fn gradient_round_rect(
    painter: &Painter,
    rect: Rect,
    radius: f32,
    tl: Color32,
    tr: Color32,
    br: Color32,
    bl: Color32,
) {
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    let pts = rounded_rect_outline(rect, radius, 6);
    let mut mesh = Mesh::default();
    let w = rect.width().max(1.0);
    let h = rect.height().max(1.0);
    mesh.colored_vertex(rect.center(), bilerp(tl, tr, br, bl, 0.5, 0.5));
    for p in &pts {
        let u = ((p.x - rect.left()) / w).clamp(0.0, 1.0);
        let v = ((p.y - rect.top()) / h).clamp(0.0, 1.0);
        mesh.colored_vertex(*p, bilerp(tl, tr, br, bl, u, v));
    }
    let n = pts.len() as u32;
    for i in 0..n {
        let a = 1 + i;
        let b = 1 + ((i + 1) % n);
        mesh.add_triangle(0, a, b);
    }
    painter.add(Shape::mesh(mesh));
}

/// Horizontal three-stop gradient rounded rectangle (approximated by a mesh strip layout).
pub fn gradient_h_round_rect(
    painter: &Painter,
    rect: Rect,
    radius: f32,
    left: Color32,
    right: Color32,
) {
    gradient_round_rect(painter, rect, radius, left, right, right, left);
}

/// Soft radial glow painted as a set of translucent concentric circles.
pub fn radial_glow(painter: &Painter, center: Pos2, radius: f32, color: Color32, strength: f32) {
    let steps = 14;
    let base_a = (color.a() as f32 * strength).clamp(0.0, 255.0);
    for i in (0..steps).rev() {
        let t = i as f32 / steps as f32;
        let r = radius * (0.25 + 0.75 * t);
        let a = (base_a * (1.0 - t).powf(1.6) * 0.5) as u8;
        if a > 0 {
            painter.circle_filled(center, r, with_alpha(color, a));
        }
    }
}

pub fn hairline(painter: &Painter, y: f32, x0: f32, x1: f32, color: Color32) {
    painter.line_segment(
        [Pos2::new(x0, y), Pos2::new(x1, y)],
        Stroke::new(1.0, color),
    );
}

pub fn vline(painter: &Painter, x: f32, y0: f32, y1: f32, color: Color32) {
    painter.line_segment(
        [Pos2::new(x, y0), Pos2::new(x, y1)],
        Stroke::new(1.0, color),
    );
}

/// A pill-shaped label with optional dot.
pub fn pill(
    painter: &Painter,
    rect: Rect,
    fill: Color32,
    border: Color32,
    text_value: &str,
    font: FontId,
    text_color: Color32,
    dot: Option<Color32>,
    tracking: f32,
) {
    painter.rect(
        rect,
        rect.height() * 0.5,
        fill,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    let mut x = rect.left() + 11.0;
    if let Some(d) = dot {
        painter.circle_filled(Pos2::new(x + 3.0, rect.center().y), 3.0, d);
        painter.circle_filled(Pos2::new(x + 3.0, rect.center().y), 5.5, with_alpha(d, 35));
        x += 13.0;
    }
    let font_h = font.size * 1.3;
    let y = rect.center().y - font_h * 0.56;
    if tracking.abs() > 0.01 {
        let _ = tracked(
            painter,
            Pos2::new(x, y),
            text_value,
            font,
            text_color,
            tracking,
        );
    } else {
        painter.text(
            Pos2::new(x, rect.center().y),
            Align2::LEFT_CENTER,
            text_value,
            font,
            text_color,
        );
    }
}
