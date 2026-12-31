//! Procedural album covers, icons and brand mark — all drawn with egui shapes.

use egui::{
    Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, TextureId, Vec2,
};

use crate::theme::{
    bold, gradient_round_rect, mix, radial_glow, regular, tracked, with_alpha, GOLD_BRIGHT,
    SHOAL_AQUA, SHOAL_DEEP, SHOAL_TILE_HIGH,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Play,
    Pause,
    Prev,
    Next,
    Shuffle,
    Repeat,
    RepeatOne,
    Heart,
    HeartFilled,
    Search,
    Plus,
    Folder,
    Home,
    Library,
    Album,
    Artist,
    Tracks,
    Playlist,
    Sliders,
    Volume,
    VolumeMute,
    More,
    Close,
    Check,
    ArrowLeft,
    ArrowRight,
    ChevronRight,
    Wave,
    Device,
    Queue,
    Sparkle,
    Trash,
    MusicNote,
    Disc,
    Equalizer,
    Clock,
    Shield,
    Settings,
}

fn p(rect: Rect, x: f32, y: f32) -> Pos2 {
    Pos2::new(
        rect.left() + x * rect.width(),
        rect.top() + y * rect.height(),
    )
}

fn line(painter: &Painter, rect: Rect, pts: &[(f32, f32)], stroke: Stroke) {
    let points: Vec<Pos2> = pts.iter().map(|(x, y)| p(rect, *x, *y)).collect();
    if points.len() >= 2 {
        painter.add(Shape::line(points, stroke));
    }
}

fn fill_poly(painter: &Painter, pts: &[Pos2], color: Color32) {
    if pts.len() >= 3 {
        painter.add(Shape::convex_polygon(pts.to_vec(), color, Stroke::NONE));
    }
}

fn heart_points(rect: Rect) -> (Pos2, Pos2, Pos2, [Pos2; 3]) {
    let c1 = p(rect, 0.35, 0.37);
    let c2 = p(rect, 0.65, 0.37);
    let r = rect.width() * 0.19;
    let tri = [
        p(rect, 0.16, 0.46),
        p(rect, 0.84, 0.46),
        p(rect, 0.50, 0.88),
    ];
    (c1, c2, Pos2::new(r, r), tri)
}

/// Paint a clean line/solid icon inside a square around `center`.
pub fn paint_icon(
    painter: &Painter,
    center: Pos2,
    size: f32,
    icon: Icon,
    color: Color32,
    width: f32,
) {
    let rect = Rect::from_center_size(center, Vec2::splat(size));
    let s = Stroke::new(width, color);
    match icon {
        Icon::Play => {
            fill_poly(
                painter,
                &[
                    p(rect, 0.34, 0.19),
                    p(rect, 0.83, 0.50),
                    p(rect, 0.34, 0.81),
                ],
                color,
            );
        }
        Icon::Pause => {
            let r1 = Rect::from_min_max(p(rect, 0.29, 0.21), p(rect, 0.44, 0.79));
            let r2 = Rect::from_min_max(p(rect, 0.56, 0.21), p(rect, 0.71, 0.79));
            painter.rect_filled(r1, 2.0, color);
            painter.rect_filled(r2, 2.0, color);
        }
        Icon::Prev => {
            fill_poly(
                painter,
                &[
                    p(rect, 0.76, 0.20),
                    p(rect, 0.34, 0.50),
                    p(rect, 0.76, 0.80),
                ],
                color,
            );
            painter.rect_filled(
                Rect::from_min_max(p(rect, 0.22, 0.20), p(rect, 0.29, 0.80)),
                1.5,
                color,
            );
        }
        Icon::Next => {
            fill_poly(
                painter,
                &[
                    p(rect, 0.24, 0.20),
                    p(rect, 0.66, 0.50),
                    p(rect, 0.24, 0.80),
                ],
                color,
            );
            painter.rect_filled(
                Rect::from_min_max(p(rect, 0.71, 0.20), p(rect, 0.78, 0.80)),
                1.5,
                color,
            );
        }
        Icon::Shuffle => {
            line(
                painter,
                rect,
                &[(0.13, 0.30), (0.28, 0.30), (0.62, 0.70), (0.82, 0.70)],
                s,
            );
            line(
                painter,
                rect,
                &[(0.13, 0.70), (0.28, 0.70), (0.62, 0.30), (0.82, 0.30)],
                s,
            );
            fill_poly(
                painter,
                &[
                    p(rect, 0.83, 0.30),
                    p(rect, 0.70, 0.21),
                    p(rect, 0.70, 0.39),
                ],
                color,
            );
            fill_poly(
                painter,
                &[
                    p(rect, 0.83, 0.70),
                    p(rect, 0.70, 0.61),
                    p(rect, 0.70, 0.79),
                ],
                color,
            );
        }
        Icon::Repeat | Icon::RepeatOne => {
            line(
                painter,
                rect,
                &[
                    (0.16, 0.36),
                    (0.24, 0.28),
                    (0.74, 0.28),
                    (0.84, 0.36),
                    (0.84, 0.44),
                ],
                s,
            );
            fill_poly(
                painter,
                &[
                    p(rect, 0.24, 0.28),
                    p(rect, 0.34, 0.20),
                    p(rect, 0.34, 0.36),
                ],
                color,
            );
            line(
                painter,
                rect,
                &[
                    (0.84, 0.64),
                    (0.76, 0.72),
                    (0.26, 0.72),
                    (0.16, 0.64),
                    (0.16, 0.56),
                ],
                s,
            );
            fill_poly(
                painter,
                &[
                    p(rect, 0.76, 0.72),
                    p(rect, 0.66, 0.64),
                    p(rect, 0.66, 0.80),
                ],
                color,
            );
            if icon == Icon::RepeatOne {
                line(
                    painter,
                    rect,
                    &[(0.48, 0.42), (0.53, 0.38), (0.53, 0.62)],
                    s,
                );
                line(painter, rect, &[(0.45, 0.62), (0.61, 0.62)], s);
            }
        }
        Icon::Heart | Icon::HeartFilled => {
            let (c1, c2, r, tri) = heart_points(rect);
            if icon == Icon::HeartFilled {
                painter.circle_filled(c1, r.x, color);
                painter.circle_filled(c2, r.x, color);
                fill_poly(painter, &tri, color);
            } else {
                painter.circle_stroke(c1, r.x, s);
                painter.circle_stroke(c2, r.x, s);
                line(
                    painter,
                    rect,
                    &[(0.16, 0.47), (0.50, 0.88), (0.84, 0.47)],
                    s,
                );
                // Cover the inner arcs with background-like masking is impossible here,
                // so draw a small filled inner triangle in transparent style is skipped:
                // outline heart is assembled from two circles and a V, which reads cleanly.
            }
        }
        Icon::Search => {
            painter.circle_stroke(p(rect, 0.44, 0.43), rect.width() * 0.24, s);
            painter.line_segment([p(rect, 0.62, 0.62), p(rect, 0.83, 0.83)], s);
        }
        Icon::Plus => {
            painter.line_segment([p(rect, 0.5, 0.22), p(rect, 0.5, 0.78)], s);
            painter.line_segment([p(rect, 0.22, 0.5), p(rect, 0.78, 0.5)], s);
        }
        Icon::Folder => {
            line(
                painter,
                rect,
                &[
                    (0.13, 0.34),
                    (0.13, 0.78),
                    (0.87, 0.78),
                    (0.87, 0.36),
                    (0.48, 0.36),
                    (0.42, 0.26),
                    (0.13, 0.26),
                    (0.13, 0.34),
                ],
                s,
            );
        }
        Icon::Home => {
            line(
                painter,
                rect,
                &[
                    (0.13, 0.48),
                    (0.50, 0.16),
                    (0.87, 0.48),
                    (0.87, 0.84),
                    (0.13, 0.84),
                    (0.13, 0.48),
                ],
                s,
            );
        }
        Icon::Library => {
            for (x, y) in [(0.16, 0.16), (0.55, 0.16), (0.16, 0.55), (0.55, 0.55)] {
                painter.rect_stroke(
                    Rect::from_min_size(p(rect, x, y), Vec2::splat(rect.width() * 0.29)),
                    2.5,
                    s,
                    StrokeKind::Middle,
                );
            }
        }
        Icon::Album | Icon::Disc => {
            painter.circle_stroke(rect.center(), rect.width() * 0.33, s);
            painter.circle_stroke(
                rect.center(),
                rect.width() * 0.19,
                Stroke::new(width * 0.75, with_alpha(color, 150)),
            );
            painter.circle_filled(rect.center(), rect.width() * 0.055, color);
        }
        Icon::Artist => {
            painter.circle_stroke(p(rect, 0.50, 0.35), rect.width() * 0.16, s);
            let mut pts = Vec::new();
            for i in 0..=14 {
                let a = std::f32::consts::PI * (i as f32 / 14.0);
                let x = 0.5 - 0.32 * a.cos();
                let y = 0.84 - 0.30 * a.sin();
                pts.push(p(rect, x, y));
            }
            painter.add(Shape::line(pts, s));
        }
        Icon::Tracks | Icon::MusicNote => {
            painter.line_segment([p(rect, 0.40, 0.28), p(rect, 0.40, 0.72)], s);
            painter.line_segment([p(rect, 0.72, 0.20), p(rect, 0.72, 0.64)], s);
            line(
                painter,
                rect,
                &[(0.40, 0.28), (0.72, 0.20)],
                Stroke::new(width * 1.6, color),
            );
            painter.circle_filled(p(rect, 0.31, 0.74), rect.width() * 0.105, color);
            painter.circle_filled(p(rect, 0.63, 0.66), rect.width() * 0.105, color);
        }
        Icon::Playlist => {
            for y in [0.28, 0.50, 0.72] {
                painter.line_segment([p(rect, 0.18, y), p(rect, 0.62, y)], s);
            }
            fill_poly(
                painter,
                &[
                    p(rect, 0.66, 0.24),
                    p(rect, 0.86, 0.36),
                    p(rect, 0.66, 0.48),
                ],
                color,
            );
        }
        Icon::Queue => {
            for y in [0.30, 0.50, 0.70] {
                painter.line_segment([p(rect, 0.18, y), p(rect, 0.74, y)], s);
            }
            fill_poly(
                painter,
                &[
                    p(rect, 0.18, 0.25),
                    p(rect, 0.30, 0.30),
                    p(rect, 0.18, 0.35),
                ],
                color,
            );
        }
        Icon::Sliders | Icon::Equalizer => {
            let rows = [(0.26, 0.62), (0.50, 0.36), (0.74, 0.56)];
            for (y, kx) in rows {
                painter.line_segment(
                    [p(rect, 0.16, y), p(rect, 0.84, y)],
                    Stroke::new(width * 0.85, with_alpha(color, 180)),
                );
                painter.circle_filled(p(rect, kx, y), rect.width() * 0.085, color);
            }
        }
        Icon::Volume | Icon::VolumeMute => {
            fill_poly(
                painter,
                &[
                    p(rect, 0.12, 0.38),
                    p(rect, 0.28, 0.38),
                    p(rect, 0.48, 0.22),
                    p(rect, 0.48, 0.78),
                    p(rect, 0.28, 0.62),
                    p(rect, 0.12, 0.62),
                ],
                color,
            );
            if icon == Icon::Volume {
                for (r, a) in [(0.16, 0.75), (0.29, 0.55)] {
                    let mut pts = Vec::new();
                    for i in 0..=10 {
                        let ang = -0.85 + 1.7 * i as f32 / 10.0;
                        pts.push(Pos2::new(
                            p(rect, 0.48, 0.50).x + r * rect.width() * ang.cos(),
                            p(rect, 0.48, 0.50).y + r * rect.width() * ang.sin(),
                        ));
                    }
                    painter.add(Shape::line(
                        pts,
                        Stroke::new(width * 0.9, with_alpha(color, (255.0 * a) as u8)),
                    ));
                }
            } else {
                line(
                    painter,
                    rect,
                    &[(0.60, 0.38), (0.84, 0.62)],
                    Stroke::new(width * 1.1, color),
                );
                line(
                    painter,
                    rect,
                    &[(0.84, 0.38), (0.60, 0.62)],
                    Stroke::new(width * 1.1, color),
                );
            }
        }
        Icon::More => {
            for x in [0.24, 0.50, 0.76] {
                painter.circle_filled(p(rect, x, 0.5), rect.width() * 0.075, color);
            }
        }
        Icon::Close => {
            painter.line_segment(
                [p(rect, 0.24, 0.24), p(rect, 0.76, 0.76)],
                Stroke::new(width * 1.15, color),
            );
            painter.line_segment(
                [p(rect, 0.76, 0.24), p(rect, 0.24, 0.76)],
                Stroke::new(width * 1.15, color),
            );
        }
        Icon::Check => {
            line(
                painter,
                rect,
                &[(0.18, 0.52), (0.42, 0.76), (0.84, 0.26)],
                Stroke::new(width * 1.2, color),
            );
        }
        Icon::ArrowLeft | Icon::ArrowRight | Icon::ChevronRight => {
            match icon {
                Icon::ArrowLeft => line(painter, rect, &[(0.76, 0.5), (0.22, 0.5)], s),
                Icon::ArrowRight => line(painter, rect, &[(0.24, 0.5), (0.78, 0.5)], s),
                _ => line(
                    painter,
                    rect,
                    &[(0.38, 0.20), (0.68, 0.50), (0.38, 0.80)],
                    s,
                ),
            }
            if icon == Icon::ArrowLeft {
                line(painter, rect, &[(0.22, 0.5), (0.44, 0.28)], s);
                line(painter, rect, &[(0.22, 0.5), (0.44, 0.72)], s);
            } else if icon == Icon::ArrowRight {
                line(painter, rect, &[(0.78, 0.5), (0.56, 0.28)], s);
                line(painter, rect, &[(0.78, 0.5), (0.56, 0.72)], s);
            }
        }
        Icon::Wave => {
            let hs = [0.30, 0.62, 0.92, 0.52, 0.76, 0.36];
            let n = hs.len() as f32;
            for (i, h) in hs.iter().enumerate() {
                let x = 0.14 + (0.72 / (n - 1.0)) * i as f32;
                let hh = h * rect.height();
                let r =
                    Rect::from_center_size(p(rect, x, 0.5), Vec2::new(rect.width() * 0.085, hh));
                painter.rect_filled(r, rect.width() * 0.05, color);
            }
        }
        Icon::Device => {
            painter.rect_stroke(
                Rect::from_min_max(p(rect, 0.16, 0.24), p(rect, 0.84, 0.76)),
                3.0,
                s,
                StrokeKind::Middle,
            );
            painter.line_segment(
                [p(rect, 0.16, 0.58), p(rect, 0.84, 0.58)],
                Stroke::new(width * 0.8, with_alpha(color, 170)),
            );
            painter.circle_filled(p(rect, 0.34, 0.42), rect.width() * 0.07, color);
            painter.circle_filled(p(rect, 0.64, 0.68), rect.width() * 0.045, color);
            painter.circle_filled(p(rect, 0.78, 0.68), rect.width() * 0.045, color);
        }
        Icon::Sparkle => {
            let c = rect.center();
            let a = rect.width() * 0.38;
            let b = rect.width() * 0.10;
            fill_poly(
                painter,
                &[
                    Pos2::new(c.x, c.y - a),
                    Pos2::new(c.x + b, c.y - b),
                    Pos2::new(c.x + a, c.y),
                    Pos2::new(c.x + b, c.y + b),
                    Pos2::new(c.x, c.y + a),
                    Pos2::new(c.x - b, c.y + b),
                    Pos2::new(c.x - a, c.y),
                    Pos2::new(c.x - b, c.y - b),
                ],
                color,
            );
        }
        Icon::Trash => {
            line(painter, rect, &[(0.20, 0.30), (0.80, 0.30)], s);
            line(
                painter,
                rect,
                &[(0.38, 0.30), (0.40, 0.20), (0.60, 0.20), (0.62, 0.30)],
                s,
            );
            line(
                painter,
                rect,
                &[(0.28, 0.30), (0.33, 0.82), (0.67, 0.82), (0.72, 0.30)],
                s,
            );
            painter.line_segment(
                [p(rect, 0.44, 0.42), p(rect, 0.46, 0.70)],
                Stroke::new(width * 0.8, color),
            );
            painter.line_segment(
                [p(rect, 0.56, 0.42), p(rect, 0.54, 0.70)],
                Stroke::new(width * 0.8, color),
            );
        }
        Icon::Settings => {
            painter.circle_stroke(center, size * 0.145, s);
            let outline = (0..32)
                .map(|i| {
                    let angle = (i as f32 + 0.5) * std::f32::consts::TAU / 32.0;
                    center
                        + Vec2::angled(angle)
                            * size
                            * if matches!(i % 4, 0 | 3) { 0.46 } else { 0.345 }
                })
                .collect();
            painter.add(Shape::closed_line(outline, s));
        }
        Icon::Clock => {
            painter.circle_stroke(rect.center(), rect.width() * 0.32, s);
            line(
                painter,
                rect,
                &[(0.50, 0.32), (0.50, 0.52), (0.66, 0.62)],
                s,
            );
        }
        Icon::Shield => {
            line(
                painter,
                rect,
                &[
                    (0.50, 0.16),
                    (0.80, 0.28),
                    (0.80, 0.52),
                    (0.50, 0.86),
                    (0.20, 0.52),
                    (0.20, 0.28),
                    (0.50, 0.16),
                ],
                s,
            );
        }
    }
}

/// Shoal brand mark: a deep-sea tile carrying a play triangle made of
/// overlapping fish silhouettes.
pub fn paint_logo(painter: &Painter, rect: Rect) {
    let r = rect.width() * 0.21875;
    gradient_round_rect(
        painter,
        rect,
        r,
        SHOAL_TILE_HIGH,
        Color32::from_rgb(9, 66, 80),
        SHOAL_DEEP,
        Color32::from_rgb(6, 46, 60),
    );
    // Bioluminescent halo and a restrained top light, as in the SVG master.
    radial_glow(
        painter,
        Pos2::new(
            rect.left() + rect.width() * 0.42,
            rect.top() + rect.height() * 0.36,
        ),
        rect.width() * 0.62,
        with_alpha(SHOAL_AQUA, 120),
        0.30,
    );
    radial_glow(
        painter,
        Pos2::new(
            rect.left() + rect.width() * 0.24,
            rect.top() + rect.height() * 0.10,
        ),
        rect.width() * 0.58,
        with_alpha(Color32::from_rgb(201, 255, 243), 120),
        0.22,
    );
    let inset = rect.width() * 0.01146;
    painter.rect_stroke(
        rect.shrink(inset),
        CornerRadius::same((r - inset).max(0.0).round() as u8),
        Stroke::new(
            rect.width() * 0.01042,
            with_alpha(Color32::from_rgb(185, 255, 241), 51),
        ),
        StrokeKind::Inside,
    );
    paint_fish_school(painter, rect);
}

fn fin_t(lx: f32, ly: f32) -> f32 {
    // SVG gradient: local (x1 .02, y1 .84) -> (x2 .98, y2 .20) of the fish bbox.
    let (x1, y1) = (-55.76_f32, 15.64_f32);
    let (x2, y2) = (51.76_f32, -13.80_f32);
    let (dx, dy) = (x2 - x1, y2 - y1);
    (((lx - x1) * dx + (ly - y1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0)
}

fn fin_color_at(t: f32) -> Color32 {
    const STOPS: [(f32, Color32); 4] = [
        (0.00, crate::theme::SHOAL_TEAL),         // #138F98
        (0.35, Color32::from_rgb(40, 191, 179)),  // #28BFB3
        (0.70, Color32::from_rgb(111, 232, 207)), // #6FE8CF
        (1.00, Color32::from_rgb(194, 255, 238)), // #C2FFEE
    ];
    let t = t.clamp(0.0, 1.0);
    for pair in STOPS.windows(2) {
        let (t0, c0) = pair[0];
        let (t1, c1) = pair[1];
        if t <= t1 {
            return mix(c0, c1, (t - t0) / (t1 - t0));
        }
    }
    STOPS[3].1
}

/// Fill one small convex polygon with a smooth vertex gradient (local fish
/// coordinates map to colour stops along its tail-to-nose axis).
fn fill_fin_poly(painter: &Painter, pts: &[Pos2], local: &[(f32, f32)]) {
    if pts.len() < 3 {
        return;
    }
    let mut mesh = egui::Mesh::default();
    let (mut cx, mut cy, mut ct) = (0.0, 0.0, 0.0);
    for (pos, (lx, ly)) in pts.iter().zip(local.iter()) {
        cx += pos.x;
        cy += pos.y;
        ct += fin_t(*lx, *ly);
    }
    let n = pts.len() as f32;
    mesh.colored_vertex(Pos2::new(cx / n, cy / n), fin_color_at(ct / n));
    for (pos, (lx, ly)) in pts.iter().zip(local.iter()) {
        mesh.colored_vertex(*pos, fin_color_at(fin_t(*lx, *ly)));
    }
    let count = pts.len() as u32;
    for i in 0..count {
        let a = 1 + i;
        let b = 1 + ((i + 1) % count);
        mesh.add_triangle(0, a, b);
    }
    painter.add(Shape::mesh(mesh));
}

/// Eleven rows (27 fish) of overlapping fish silhouettes arranged as a
/// right-pointing play triangle. Geometry follows the `assets/icons/shoal.svg`
/// master; `tile` is the rounded-square tile itself.
pub fn paint_fish_school(painter: &Painter, tile: Rect) {
    // (row v, nose-to-tail length L, fish centres u) in the 512-px master.
    const ROWS: &[(f32, f32, &[f32])] = &[
        (0.2484, 0.1055, &[0.3555]),
        (0.2988, 0.1484, &[0.3867]),
        (0.3490, 0.1758, &[0.3906, 0.4844]),
        (0.3994, 0.1953, &[0.4023, 0.4863, 0.5684]),
        (0.4496, 0.2109, &[0.4082, 0.4883, 0.5684, 0.6465]),
        (0.5000, 0.2266, &[0.4141, 0.5000, 0.5859, 0.6738, 0.7637]),
        (0.5504, 0.2109, &[0.4082, 0.4902, 0.5742, 0.6582]),
        (0.6006, 0.1953, &[0.4023, 0.4863, 0.5742]),
        (0.6510, 0.1758, &[0.3906, 0.4844]),
        (0.7012, 0.1484, &[0.4043]),
        (0.7516, 0.1055, &[0.3555]),
    ];
    // Fish outline in local units (L = 112), split into convex body + forked tail.
    const BODY: &[(f32, f32)] = &[
        (54.0, 0.0),
        (41.0, -14.0),
        (20.0, -21.5),
        (-8.0, -23.0),
        (-30.0, -17.0),
        (-38.0, -7.0),
        (-38.0, 7.0),
        (-30.0, 17.0),
        (-8.0, 23.0),
        (20.0, 21.5),
        (41.0, 14.0),
    ];
    const TAIL_UP: &[(f32, f32)] = &[(-38.0, -7.0), (-58.0, -23.0), (-44.0, 0.0)];
    const TAIL_DOWN: &[(f32, f32)] = &[(-38.0, 7.0), (-44.0, 0.0), (-58.0, 23.0)];

    let unit = tile.width();
    let ox = tile.left();
    let oy = tile.top();
    // Master canvas is 512 px with the tile occupying 0.9375 of it (16 px margin).
    let tile_frac = 0.9375_f32;
    let to_tile = |u: f32, v: f32| -> Pos2 {
        Pos2::new(
            ox + ((u - 0.03125) / tile_frac) * unit,
            oy + ((v - 0.03125) / tile_frac) * unit,
        )
    };
    let keyline_extra = (2.6 / 512.0) / tile_frac * unit;
    let dark_key = with_alpha(Color32::from_rgb(4, 33, 46), 184);

    for pass in 0..2 {
        for (row_idx, &(v, len, centres)) in ROWS.iter().enumerate() {
            for (col_idx, &u) in centres.iter().enumerate() {
                let is_tip = row_idx == 5 && col_idx == 4;
                let angle = if is_tip { 0.0 } else { -8.0_f32.to_radians() };
                let (sin, cos) = angle.sin_cos();
                let c = to_tile(u, v);
                let base_k = (len / tile_frac) * unit / 112.0;
                let k = if pass == 0 {
                    base_k + keyline_extra / 112.0
                } else {
                    base_k
                };
                let transform = |local: &[(f32, f32)]| -> Vec<Pos2> {
                    local
                        .iter()
                        .map(|&(lx, ly)| {
                            Pos2::new(
                                c.x + (lx * cos - ly * sin) * k,
                                c.y + (lx * sin + ly * cos) * k,
                            )
                        })
                        .collect()
                };
                for shape in [TAIL_UP, TAIL_DOWN, BODY] {
                    let pts = transform(shape);
                    if pass == 0 {
                        fill_poly(painter, &pts, dark_key);
                    } else {
                        fill_fin_poly(painter, &pts, shape);
                    }
                }
            }
        }
    }
}

fn stable_hash(s: &str) -> u32 {
    let mut h: u32 = 2166136261;
    for b in s.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(16777619);
    }
    h
}

fn cover_palette(seed: u64, album: &str) -> u8 {
    match album {
        "Полярное сияние" => 0,
        "Стеклянный город" => 1,
        "Комната аналога" => 2,
        _ => ((stable_hash(album) ^ (seed as u32).wrapping_mul(2654435761)) % 6 + 3) as u8,
    }
}

fn base_gradient(
    painter: &Painter,
    rect: Rect,
    radius: f32,
    tl: Color32,
    tr: Color32,
    br: Color32,
    bl: Color32,
) {
    crate::theme::gradient_round_rect(painter, rect, radius, tl, tr, br, bl);
}

/// Draw a texture clipped to a rounded rectangle via a triangle-fan mesh.
fn paint_rounded_image(painter: &Painter, texture: TextureId, rect: Rect, radius: f32) {
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    let pts = crate::theme::rounded_rect_outline(rect, radius, 6);
    if pts.len() < 3 {
        return;
    }
    let mut mesh = egui::Mesh::default();
    mesh.texture_id = texture;
    mesh.vertices.push(egui::epaint::Vertex {
        pos: rect.center(),
        uv: Pos2::new(0.5, 0.5),
        color: Color32::WHITE,
    });
    for point in &pts {
        let u = ((point.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        let v = ((point.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
        mesh.vertices.push(egui::epaint::Vertex {
            pos: *point,
            uv: Pos2::new(u, v),
            color: Color32::WHITE,
        });
    }
    let count = pts.len() as u32;
    for i in 0..count {
        mesh.add_triangle(0, 1 + i, 1 + ((i + 1) % count));
    }
    painter.add(Shape::mesh(mesh));
}

fn fit_tracked_text(
    painter: &Painter,
    text: &str,
    font: &egui::FontId,
    tracking: f32,
    max_width: f32,
) -> String {
    if crate::theme::tracked_width(painter, text, font, tracking) <= max_width {
        return text.to_owned();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while chars.len() > 1 {
        chars.pop();
        let trimmed = chars.iter().collect::<String>().trim_end().to_owned();
        let candidate = format!("{trimmed}…");
        if crate::theme::tracked_width(painter, &candidate, font, tracking) <= max_width {
            return candidate;
        }
    }
    "…".to_owned()
}

fn cover_text(
    painter: &Painter,
    rect: Rect,
    radius: f32,
    album: &str,
    artist: &str,
    tint: Color32,
) {
    if rect.width() < 150.0 {
        return;
    }
    let h = (rect.height() * 0.34).min(100.0);
    let band = Rect::from_min_max(
        Pos2::new(rect.left(), rect.bottom() - h),
        rect.right_bottom(),
    );
    let r = (radius as u8).min(40);
    painter.rect(
        band,
        CornerRadius {
            nw: 0,
            ne: 0,
            sw: r,
            se: r,
        },
        Color32::from_rgba_unmultiplied(4, 7, 11, 92),
        Stroke::NONE,
        StrokeKind::Inside,
    );
    let pad = (rect.width() * 0.065).clamp(10.0, 24.0);
    let title_size = (rect.width() * 0.062).clamp(11.0, 22.0);
    let sub_size = (rect.width() * 0.043).clamp(8.5, 12.0);
    let x = rect.left() + pad;
    let bottom = rect.bottom() - pad;
    let text_w = (rect.width() - pad * 2.0).max(20.0);
    let title_font = bold(title_size);
    let artist_font = regular(sub_size);
    let album_upper = album.to_uppercase();
    let artist_upper = artist.to_uppercase();
    let album_fit = fit_tracked_text(painter, &album_upper, &title_font, 0.7, text_w);
    tracked(
        painter,
        Pos2::new(x, bottom - sub_size * 1.55 - title_size * 1.32),
        &album_fit,
        title_font,
        Color32::from_rgba_unmultiplied(245, 247, 250, 235),
        0.7,
    );
    let artist_fit = fit_tracked_text(painter, &artist_upper, &artist_font, 1.1, text_w);
    tracked(
        painter,
        Pos2::new(x, bottom - sub_size * 1.12),
        &artist_fit,
        artist_font,
        with_alpha(tint, 210),
        1.1,
    );
}

/// Paint album artwork into `rect`. Uses the embedded texture when present; otherwise
/// draws an original procedural cover based on the album and seed.
pub fn paint_cover(
    painter: &Painter,
    rect: Rect,
    seed: u64,
    album: &str,
    artist: &str,
    texture: Option<TextureId>,
) {
    let radius = (rect.width() * 0.075).clamp(8.0, 28.0);
    if let Some(tex) = texture {
        // Soft shadow under the real cover.
        painter.rect_filled(
            rect.translate(Vec2::new(0.0, 5.0)).expand(2.0),
            radius + 2.0,
            Color32::from_black_alpha(70),
        );
        paint_rounded_image(painter, tex, rect, radius);
        cover_text(painter, rect, radius, album, artist, GOLD_BRIGHT);
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, Color32::from_white_alpha(28)),
            StrokeKind::Inside,
        );
        return;
    }

    let palette = cover_palette(seed, album);
    match palette {
        0 => cover_polar(painter, rect, radius, album, artist, seed),
        1 => cover_city(painter, rect, radius, album, artist, seed),
        2 => cover_analog(painter, rect, radius, album, artist, seed),
        _ => cover_generic(painter, rect, radius, album, artist, seed, palette),
    }
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, Color32::from_white_alpha(26)),
        StrokeKind::Inside,
    );
}

fn cover_polar(painter: &Painter, rect: Rect, radius: f32, album: &str, artist: &str, seed: u64) {
    base_gradient(
        painter,
        rect,
        radius,
        Color32::from_rgb(5, 18, 31),
        Color32::from_rgb(10, 42, 57),
        Color32::from_rgb(14, 59, 65),
        Color32::from_rgb(6, 20, 32),
    );
    let w = rect.width();
    let h = rect.height();

    // soft aurora glow
    crate::theme::radial_glow(
        painter,
        Pos2::new(rect.left() + w * 0.32, rect.top() + h * 0.30),
        w * 0.62,
        Color32::from_rgba_unmultiplied(70, 230, 192, 150),
        0.55,
    );
    crate::theme::radial_glow(
        painter,
        Pos2::new(rect.left() + w * 0.70, rect.top() + h * 0.22),
        w * 0.50,
        Color32::from_rgba_unmultiplied(110, 140, 255, 160),
        0.5,
    );

    // stars
    let mut state = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    let mut rng = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((state >> 33) as u32) as f32 / (u32::MAX as f32 + 1.0)
    };
    for _ in 0..34 {
        let x = rect.left() + w * (0.05 + rng() * 0.90);
        let y = rect.top() + h * (0.04 + rng() * 0.58);
        let r = 0.7 + rng() * 1.3;
        let a = (90.0 + rng() * 120.0) as u8;
        painter.circle_filled(
            Pos2::new(x, y),
            r,
            Color32::from_rgba_unmultiplied(235, 244, 255, a),
        );
    }

    // aurora ribbons
    let ribbons: [([f32; 3], Color32); 4] = [
        (
            [0.28, 0.13, 1.2],
            Color32::from_rgba_unmultiplied(96, 235, 200, 110),
        ),
        (
            [0.38, 0.16, 2.4],
            Color32::from_rgba_unmultiplied(92, 143, 255, 105),
        ),
        (
            [0.46, 0.10, 3.7],
            Color32::from_rgba_unmultiplied(156, 126, 255, 80),
        ),
        (
            [0.58, 0.07, 5.1],
            Color32::from_rgba_unmultiplied(238, 197, 124, 75),
        ),
    ];
    for (idx, (params, color)) in ribbons.iter().enumerate() {
        let [base, amp, phase] = *params;
        for pass in 0..3 {
            let mut pts = Vec::new();
            let steps = 32;
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let x = rect.left() + w * (0.02 + t * 0.96);
                let y = rect.top()
                    + h * (base
                        + (t * 5.0 + phase + idx as f32 * 0.5).sin() * amp
                        + (t * 11.0 + phase * 2.0).sin() * amp * 0.32
                        + (0.5 - t) * 0.07);
                pts.push(Pos2::new(x, y));
            }
            let alpha = match pass {
                0 => 18 + idx as u8 * 3,
                1 => 42 + idx as u8 * 4,
                _ => 105,
            };
            let width = match pass {
                0 => w * 0.065,
                1 => w * 0.024,
                _ => w * 0.006,
            };
            painter.add(Shape::line(
                pts,
                Stroke::new(width, with_alpha(*color, alpha)),
            ));
        }
    }

    // pale polar moon
    let mc = Pos2::new(rect.left() + w * 0.72, rect.top() + h * 0.275);
    crate::theme::radial_glow(
        painter,
        mc,
        w * 0.23,
        Color32::from_rgba_unmultiplied(203, 235, 241, 120),
        0.35,
    );
    painter.circle_filled(
        mc,
        w * 0.082,
        Color32::from_rgba_unmultiplied(222, 242, 244, 64),
    );
    painter.circle_stroke(
        mc,
        w * 0.082,
        Stroke::new(1.2, Color32::from_rgba_unmultiplied(220, 245, 248, 125)),
    );

    // layered distant mountains
    fill_poly(
        painter,
        &[
            Pos2::new(rect.left(), rect.top() + h * 0.86),
            Pos2::new(rect.left() + w * 0.26, rect.top() + h * 0.60),
            Pos2::new(rect.left() + w * 0.58, rect.top() + h * 0.86),
        ],
        Color32::from_rgb(9, 41, 53),
    );
    fill_poly(
        painter,
        &[
            Pos2::new(rect.left() + w * 0.34, rect.top() + h * 0.86),
            Pos2::new(rect.left() + w * 0.68, rect.top() + h * 0.63),
            Pos2::new(rect.right(), rect.top() + h * 0.86),
        ],
        Color32::from_rgb(8, 36, 48),
    );
    // moonlit slopes
    fill_poly(
        painter,
        &[
            Pos2::new(rect.left() + w * 0.26, rect.top() + h * 0.60),
            Pos2::new(rect.left() + w * 0.44, rect.top() + h * 0.73),
            Pos2::new(rect.left() + w * 0.33, rect.top() + h * 0.79),
        ],
        Color32::from_rgba_unmultiplied(120, 225, 210, 34),
    );
    fill_poly(
        painter,
        &[
            Pos2::new(rect.left() + w * 0.68, rect.top() + h * 0.63),
            Pos2::new(rect.left() + w * 0.86, rect.top() + h * 0.75),
            Pos2::new(rect.left() + w * 0.74, rect.top() + h * 0.81),
        ],
        Color32::from_rgba_unmultiplied(120, 225, 210, 28),
    );

    // still arctic water
    let band = Rect::from_min_max(
        Pos2::new(rect.left(), rect.top() + h * 0.86),
        rect.right_bottom(),
    );
    crate::theme::gradient_round_rect(
        painter,
        band,
        0.0,
        Color32::from_rgb(7, 31, 43),
        Color32::from_rgb(8, 32, 44),
        Color32::from_rgb(4, 14, 22),
        Color32::from_rgb(4, 14, 22),
    );
    for i in 0..9 {
        let y = rect.top() + h * (0.878 + i as f32 * 0.0125);
        let inset = w * (0.06 + (i % 3) as f32 * 0.055);
        let col = if i < 3 {
            Color32::from_rgba_unmultiplied(108, 226, 208, 42)
        } else {
            Color32::from_rgba_unmultiplied(108, 205, 215, 26)
        };
        painter.line_segment(
            [
                Pos2::new(rect.left() + inset, y),
                Pos2::new(rect.right() - inset * 0.7, y),
            ],
            Stroke::new(1.2, col),
        );
    }
    // aurora reflection glints on the water
    for (gx, col) in [
        (0.22, Color32::from_rgba_unmultiplied(96, 235, 200, 60)),
        (0.36, Color32::from_rgba_unmultiplied(92, 150, 255, 55)),
        (0.66, Color32::from_rgba_unmultiplied(235, 198, 126, 50)),
    ] {
        let x = rect.left() + w * gx;
        painter.line_segment(
            [
                Pos2::new(x, rect.top() + h * 0.885),
                Pos2::new(x + w * 0.016, rect.top() + h * 0.945),
            ],
            Stroke::new(2.0, col),
        );
    }
    cover_text(
        painter,
        rect,
        radius,
        album,
        artist,
        Color32::from_rgb(110, 230, 206),
    );
}

fn cover_city(painter: &Painter, rect: Rect, radius: f32, album: &str, artist: &str, seed: u64) {
    base_gradient(
        painter,
        rect,
        radius,
        Color32::from_rgb(23, 12, 48),
        Color32::from_rgb(63, 22, 72),
        Color32::from_rgb(96, 35, 78),
        Color32::from_rgb(24, 13, 44),
    );
    let w = rect.width();
    let h = rect.height();
    // sun
    crate::theme::radial_glow(
        painter,
        Pos2::new(rect.left() + w * 0.70, rect.top() + h * 0.28),
        w * 0.46,
        Color32::from_rgba_unmultiplied(255, 170, 105, 170),
        0.65,
    );
    painter.circle_filled(
        Pos2::new(rect.left() + w * 0.70, rect.top() + h * 0.28),
        w * 0.155,
        Color32::from_rgb(255, 174, 112),
    );
    painter.circle_filled(
        Pos2::new(rect.left() + w * 0.70, rect.top() + h * 0.28),
        w * 0.115,
        Color32::from_rgb(255, 203, 144),
    );

    // horizon haze
    crate::theme::gradient_round_rect(
        painter,
        Rect::from_min_max(
            Pos2::new(rect.left(), rect.top() + h * 0.52),
            Pos2::new(rect.right(), rect.top() + h * 0.86),
        ),
        0.0,
        Color32::from_rgba_unmultiplied(255, 110, 160, 0),
        Color32::from_rgba_unmultiplied(255, 126, 160, 0),
        Color32::from_rgba_unmultiplied(255, 118, 150, 95),
        Color32::from_rgba_unmultiplied(255, 118, 150, 95),
    );

    // skyline: deterministic towers
    let mut state = seed
        .wrapping_mul(2862933555777941757)
        .wrapping_add(3037000493);
    let mut rng = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((state >> 33) as u32) as f32 / (u32::MAX as f32 + 1.0)
    };
    let n = 9usize;
    for layer in 0..2 {
        for i in 0..n {
            let bw = w / n as f32;
            let x0 = rect.left() + i as f32 * bw + bw * 0.07;
            let x1 = rect.left() + (i + 1) as f32 * bw - bw * 0.07;
            let max_h = if layer == 0 { 0.22 } else { 0.36 };
            let bh = h * (0.10 + rng() * max_h);
            let base_y = rect.top() + h * (if layer == 0 { 0.72 } else { 0.86 });
            let tower = Rect::from_min_max(Pos2::new(x0, base_y - bh), Pos2::new(x1, base_y));
            let top = if layer == 0 {
                mixed_color(
                    Color32::from_rgb(64, 35, 94),
                    Color32::from_rgb(104, 48, 112),
                    0.45,
                )
            } else {
                Color32::from_rgb(30, 18, 56)
            };
            let bottom = if layer == 0 {
                Color32::from_rgb(52, 27, 82)
            } else {
                Color32::from_rgb(18, 11, 38)
            };
            crate::theme::gradient_round_rect(painter, tower, 2.5, top, top, bottom, bottom);
            // glass highlight along one edge
            painter.line_segment(
                [
                    Pos2::new(x0 + 1.5, tower.top() + 4.0),
                    Pos2::new(x0 + 1.5, tower.bottom() - 2.0),
                ],
                Stroke::new(
                    1.0,
                    Color32::from_rgba_unmultiplied(
                        255,
                        190,
                        170,
                        if layer == 0 { 38 } else { 60 },
                    ),
                ),
            );
            // windows on foreground towers
            if layer == 1 && bw > 16.0 {
                let cols = 2;
                let rows = ((bh / (bw * 0.36)).floor() as usize).min(10);
                for r in 0..rows {
                    for c in 0..cols {
                        let wx = x0 + (x1 - x0) * (0.24 + c as f32 * 0.42);
                        let wy = tower.top() + 6.0 + r as f32 * (bw * 0.36);
                        if wy + 4.0 < tower.bottom() - 4.0 {
                            let lit = rng() > 0.38;
                            let col = if lit {
                                Color32::from_rgba_unmultiplied(255, 198, 128, 150)
                            } else {
                                Color32::from_rgba_unmultiplied(120, 110, 190, 45)
                            };
                            painter.rect_filled(
                                Rect::from_min_size(
                                    Pos2::new(wx, wy),
                                    Vec2::new(bw * 0.12, bw * 0.16),
                                ),
                                1.0,
                                col,
                            );
                        }
                    }
                }
            }
        }
    }

    // wet street reflections at bottom
    let street = Rect::from_min_max(
        Pos2::new(rect.left(), rect.top() + h * 0.86),
        rect.right_bottom(),
    );
    crate::theme::gradient_round_rect(
        painter,
        street,
        0.0,
        Color32::from_rgb(27, 15, 50),
        Color32::from_rgb(36, 17, 58),
        Color32::from_rgb(14, 9, 30),
        Color32::from_rgb(12, 8, 26),
    );
    for i in 0..14 {
        let x = rect.left() + w * (0.06 + i as f32 * 0.066);
        let len = h * (0.03 + (i % 4) as f32 * 0.012);
        let col = if i % 3 == 0 {
            Color32::from_rgba_unmultiplied(255, 180, 120, 80)
        } else if i % 3 == 1 {
            Color32::from_rgba_unmultiplied(255, 110, 170, 70)
        } else {
            Color32::from_rgba_unmultiplied(130, 140, 255, 60)
        };
        painter.line_segment(
            [
                Pos2::new(x, rect.bottom() - 10.0),
                Pos2::new(x, rect.bottom() - 10.0 - len),
            ],
            Stroke::new(2.2, col),
        );
    }

    cover_text(
        painter,
        rect,
        radius,
        album,
        artist,
        Color32::from_rgb(255, 194, 140),
    );
}

fn mixed_color(a: Color32, b: Color32, t: f32) -> Color32 {
    mix(a, b, t)
}

fn cover_analog(painter: &Painter, rect: Rect, radius: f32, album: &str, artist: &str, seed: u64) {
    base_gradient(
        painter,
        rect,
        radius,
        Color32::from_rgb(36, 21, 14),
        Color32::from_rgb(66, 40, 22),
        Color32::from_rgb(38, 23, 15),
        Color32::from_rgb(22, 13, 10),
    );
    let w = rect.width();
    let h = rect.height();
    crate::theme::radial_glow(
        painter,
        Pos2::new(rect.left() + w * 0.68, rect.top() + h * 0.48),
        w * 0.58,
        Color32::from_rgba_unmultiplied(246, 180, 96, 170),
        0.6,
    );
    // warm beam
    fill_poly(
        painter,
        &[
            Pos2::new(rect.left() - w * 0.05, rect.top() + h * 0.02),
            Pos2::new(rect.left() + w * 0.30, rect.top() + h * 0.02),
            Pos2::new(rect.left() + w * 0.95, rect.bottom()),
            Pos2::new(rect.left() + w * 0.25, rect.bottom()),
        ],
        Color32::from_rgba_unmultiplied(255, 200, 130, 16),
    );

    // vinyl record
    let center = Pos2::new(rect.left() + w * 0.62, rect.top() + h * 0.48);
    let rr = w * 0.315;
    painter.circle_filled(
        center + Vec2::new(0.0, w * 0.016),
        rr * 1.02,
        Color32::from_black_alpha(110),
    );
    painter.circle_filled(center, rr, Color32::from_rgb(13, 10, 9));
    for i in 1..=10 {
        let t = i as f32 / 10.0;
        let r = rr * (0.42 + 0.56 * t);
        painter.circle_stroke(
            center,
            r,
            Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(106, 82, 58, (20.0 + 36.0 * (1.0 - t)) as u8),
            ),
        );
    }
    // groove glints
    for k in 0..3 {
        let mut pts = Vec::new();
        for i in 0..=18 {
            let a = -0.9 + 0.45 * i as f32 / 18.0 + k as f32 * 0.0;
            let r = rr * (0.62 + k as f32 * 0.11);
            pts.push(Pos2::new(center.x + r * a.cos(), center.y + r * a.sin()));
        }
        painter.add(Shape::line(
            pts,
            Stroke::new(1.3, Color32::from_rgba_unmultiplied(255, 208, 150, 60)),
        ));
    }
    // label
    painter.circle_filled(center, rr * 0.31, Color32::from_rgb(188, 130, 68));
    painter.circle_stroke(
        center,
        rr * 0.31,
        Stroke::new(1.2, Color32::from_rgba_unmultiplied(255, 224, 166, 120)),
    );
    painter.circle_stroke(
        center,
        rr * 0.22,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(92, 55, 24, 140)),
    );
    painter.circle_filled(center, rr * 0.055, Color32::from_rgb(18, 12, 9));
    painter.circle_stroke(
        center,
        rr * 0.085,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 230, 180, 100)),
    );

    // warm waveform along bottom-left
    let base_y = rect.top() + h * 0.80;
    for i in 0..20 {
        let t = i as f32 / 19.0;
        let x = rect.left() + w * (0.07 + t * 0.42);
        let amp = (t * std::f32::consts::PI).sin();
        let len = h * 0.055 * amp * (0.35 + 0.65 * ((i as f32 * 1.7 + seed as f32).sin().abs()));
        painter.line_segment(
            [Pos2::new(x, base_y - len), Pos2::new(x, base_y + len)],
            Stroke::new(1.8, Color32::from_rgba_unmultiplied(245, 194, 122, 110)),
        );
    }

    cover_text(
        painter,
        rect,
        radius,
        album,
        artist,
        Color32::from_rgb(240, 192, 132),
    );
}

fn cover_generic(
    painter: &Painter,
    rect: Rect,
    radius: f32,
    album: &str,
    artist: &str,
    seed: u64,
    palette: u8,
) {
    let palettes: [([Color32; 4], Color32, Color32); 6] = [
        (
            [
                Color32::from_rgb(10, 23, 42),
                Color32::from_rgb(18, 48, 72),
                Color32::from_rgb(15, 58, 74),
                Color32::from_rgb(8, 20, 36),
            ],
            Color32::from_rgb(96, 224, 210),
            Color32::from_rgb(238, 190, 112),
        ),
        (
            [
                Color32::from_rgb(34, 15, 45),
                Color32::from_rgb(74, 28, 78),
                Color32::from_rgb(104, 45, 68),
                Color32::from_rgb(30, 14, 40),
            ],
            Color32::from_rgb(255, 154, 178),
            Color32::from_rgb(255, 202, 138),
        ),
        (
            [
                Color32::from_rgb(16, 30, 24),
                Color32::from_rgb(32, 66, 46),
                Color32::from_rgb(56, 80, 48),
                Color32::from_rgb(14, 25, 21),
            ],
            Color32::from_rgb(190, 230, 130),
            Color32::from_rgb(246, 212, 134),
        ),
        (
            [
                Color32::from_rgb(14, 24, 48),
                Color32::from_rgb(34, 48, 98),
                Color32::from_rgb(54, 50, 106),
                Color32::from_rgb(14, 18, 40),
            ],
            Color32::from_rgb(132, 164, 255),
            Color32::from_rgb(236, 196, 138),
        ),
        (
            [
                Color32::from_rgb(35, 22, 16),
                Color32::from_rgb(78, 48, 28),
                Color32::from_rgb(100, 66, 38),
                Color32::from_rgb(28, 18, 14),
            ],
            Color32::from_rgb(240, 182, 106),
            Color32::from_rgb(255, 226, 168),
        ),
        (
            [
                Color32::from_rgb(22, 16, 44),
                Color32::from_rgb(54, 40, 100),
                Color32::from_rgb(90, 56, 116),
                Color32::from_rgb(18, 14, 36),
            ],
            Color32::from_rgb(190, 154, 255),
            Color32::from_rgb(120, 222, 232),
        ),
    ];
    let idx = ((palette as usize).saturating_sub(3)) % palettes.len();
    let ([tl, tr, br, bl], c1, c2) = palettes[idx];
    base_gradient(painter, rect, radius, tl, tr, br, bl);
    let w = rect.width();
    let h = rect.height();
    let mut state = seed.wrapping_mul(6364136223846793005).wrapping_add(17);
    let mut rng = || {
        state = state
            .wrapping_mul(2862933555777941757)
            .wrapping_add(3037000493);
        ((state >> 33) as u32) as f32 / (u32::MAX as f32 + 1.0)
    };
    // soft orbiting discs
    for i in 0..3 {
        let cx = rect.left() + w * (0.24 + rng() * 0.54);
        let cy = rect.top() + h * (0.20 + rng() * 0.42);
        let r = w * (0.18 + rng() * 0.16);
        let col = if i % 2 == 0 { c1 } else { c2 };
        crate::theme::radial_glow(
            painter,
            Pos2::new(cx, cy),
            r * 1.5,
            with_alpha(col, 170),
            0.55,
        );
        painter.circle_stroke(Pos2::new(cx, cy), r, Stroke::new(1.2, with_alpha(col, 90)));
        painter.circle_stroke(
            Pos2::new(cx, cy),
            r * 0.68,
            Stroke::new(1.0, with_alpha(col, 50)),
        );
    }
    // sine ribbon
    let mut pts = Vec::new();
    for i in 0..=40 {
        let t = i as f32 / 40.0;
        let x = rect.left() + w * (0.06 + t * 0.88);
        let y = rect.top()
            + h * (0.62
                + 0.14 * (t * 8.0 + seed as f32 * 0.07).sin() * (0.5 + 0.5 * (t * 3.0).sin()));
        pts.push(Pos2::new(x, y));
    }
    painter.add(Shape::line(
        pts.clone(),
        Stroke::new(w * 0.016, with_alpha(c1, 36)),
    ));
    painter.add(Shape::line(pts, Stroke::new(1.5, with_alpha(c1, 155))));

    // small equalizer dots
    for i in 0..12 {
        let x = rect.left() + w * (0.09 + i as f32 * 0.07);
        let hh = h * (0.02 + 0.075 * (0.5 + 0.5 * (i as f32 * 1.9 + seed as f32).sin()));
        painter.rect_filled(
            Rect::from_center_size(
                Pos2::new(x, rect.top() + h * 0.82),
                Vec2::new(w * 0.022, hh),
            ),
            w * 0.011,
            with_alpha(c2, 95),
        );
    }
    cover_text(painter, rect, radius, album, artist, c2);
}
