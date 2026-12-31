//! Compact non-modal indicator for a slow storage response.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operation {
    Playback(u64),
    Scan,
}

#[derive(Default)]
pub(super) struct DiskWait {
    active: Option<(Operation, Instant)>,
}

impl DiskWait {
    fn elapsed(&mut self, op: Option<Operation>, now: Instant) -> Option<Duration> {
        let Some(op) = op else {
            self.active = None;
            return None;
        };
        if !matches!(self.active, Some((current,_)) if current==op) {
            self.active = Some((op, now));
        }
        let elapsed = now.saturating_duration_since(self.active?.1);
        (elapsed >= crate::media_io::SHOW_WAIT).then_some(elapsed)
    }
}

fn platter(p: &egui::Painter, c: Pos2, t: f32) {
    // Accelerate from rest, then settle at one revolution per 1.4 s.
    let angle = std::f32::consts::TAU / 1.4 * (t - 0.42 * (1.0 - (-t / 0.42).exp()));
    p.circle_filled(c, 15., SHOAL_DEEP);
    for radius in [6.5, 9.5, 12.5, 14.5] {
        p.circle_stroke(c, radius, Stroke::new(1., with_alpha(SHOAL_AQUA, 62)));
    }
    for i in 0..26 {
        let a = angle + (i as f32 - 26.) * 0.077;
        p.line_segment(
            [c + Vec2::angled(a) * 13., c + Vec2::angled(a + 0.08) * 13.],
            Stroke::new(1.9, with_alpha(SHOAL_MINT, 20 + i * 9)),
        );
    }
    p.circle_filled(c + Vec2::angled(angle) * 13., 1.65, GOLD_BRIGHT);
    p.circle_filled(c, 3.4, SHOAL_TEAL);
    p.circle_filled(c, 1.45, SHOAL_DEEP);
    let pivot = c + Vec2::new(13., 10.);
    let head = pivot + Vec2::angled(-2.0 + 0.17 * (t * 2.2).sin()) * 13.;
    let brass = Color32::from_rgb(255, 206, 132);
    p.line_segment([pivot, head], Stroke::new(3.6, SHOAL_DEEP));
    p.line_segment([pivot, head], Stroke::new(1.6, brass));
    p.circle_filled(pivot, 2.4, brass);
    p.circle_filled(head, 1.9, brass);
}

fn indicator(ctx: &Context, op: Operation, elapsed: Duration) -> bool {
    let title = crate::i18n::t(match op {
        Operation::Playback(_) => "disk.wait_playback",
        Operation::Scan => "disk.wait_scan",
    });
    let time = elapsed.as_secs();
    let t = elapsed
        .saturating_sub(crate::media_io::SHOW_WAIT)
        .as_secs_f32();
    let mut cancel = false;
    egui::Area::new(Id::unique("shoal_disk_wait"))
        .order(egui::Order::Foreground)
        .movable(false)
        .anchor(Align2::CENTER_BOTTOM, [0., -BOTTOM_H - 15.])
        .show(ctx, |ui| {
            Frame::new()
                .fill(Color32::from_rgb(15, 29, 40))
                .stroke(Stroke::new(1., with_alpha(SHOAL_AQUA, 95)))
                .corner_radius(16)
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.;
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(32.), Sense::hover());
                        platter(ui.painter(), r.center(), t);
                        ui.label(RichText::new(title).font(medium(13.)).color(TEXT));
                        let (clock, _) =
                            ui.allocate_exact_size(Vec2::new(40., 22.), Sense::hover());
                        ui.painter().text(
                            clock.center(),
                            Align2::CENTER_CENTER,
                            format!("{:02}:{:02}", time / 60, time % 60),
                            medium(12.),
                            SHOAL_MINT,
                        );
                        cancel = icon_button(
                            ui,
                            Icon::Close,
                            24.,
                            TEXT_SOFT,
                            DANGER,
                            crate::i18n::t("common.cancel"),
                        )
                        .clicked();
                    });
                });
        });
    ctx.request_repaint_after(Duration::from_millis(33));
    cancel
}

impl ShoalApp {
    pub(super) fn draw_disk_wait(&mut self, ctx: &Context) {
        let playback = self.current_id.filter(|_| {
            self.is_playing
                && self
                    .engine
                    .as_ref()
                    .is_some_and(AudioEngine::waiting_for_storage)
        });
        let now = Instant::now();
        let mut op = playback.map(Operation::Playback);
        let mut elapsed = self.disk_wait.elapsed(op, now);
        if op.is_none() && self.scanning {
            op = Some(Operation::Scan);
            elapsed = self
                .scan_progress
                .storage_idle_since()
                .map(|start| now.saturating_duration_since(start))
                .filter(|d| *d >= crate::media_io::SHOW_WAIT);
        }
        self.draw_toast(ctx);
        let (Some(op), Some(elapsed)) = (op, elapsed) else {
            return;
        };
        if indicator(ctx, op, elapsed) {
            match op {
                Operation::Scan => self.cancel_scan(),
                Operation::Playback(_) => {
                    self.cancel_prepared_next();
                    self.engine = None;
                    self.is_playing = false;
                    self.using_fallback = false;
                    self.persist_session();
                }
            }
            self.disk_wait = DiskWait::default();
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_wait_is_hidden_and_track_change_resets_clock() {
        let mut wait = DiskWait::default();
        let now = Instant::now();
        let later = now + crate::media_io::SHOW_WAIT;
        let play = Some(Operation::Playback(2));
        assert_eq!(wait.elapsed(play, now), None);
        assert_eq!(wait.elapsed(play, later), Some(crate::media_io::SHOW_WAIT));
        assert_eq!(wait.elapsed(Some(Operation::Playback(3)), later), None);
        assert_eq!(wait.elapsed(None, later), None);
        assert_eq!(wait.elapsed(Some(Operation::Scan), later), None);
    }
}

#[test]
fn disk_wait_cancel_is_clickable() {
    let ctx = Context::default();
    crate::theme::setup(&ctx);
    let mut pos = Pos2::ZERO;
    let mut clicked = false;
    for i in 0..8 {
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640., 400.))),
            ..Default::default()
        };
        if i >= 5 {
            input.events.push(egui::Event::PointerMoved(pos));
            if i >= 6 {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: i == 6,
                    modifiers: Default::default(),
                });
            }
        }
        let mut output = ctx.run_ui(input, |ui| {
            clicked |= indicator(ui.ctx(), Operation::Scan, Duration::from_secs(3))
        });
        output.textures_delta.clear();
        let rect = ctx
            .memory(|m| m.area_rect(Id::unique("shoal_disk_wait")))
            .unwrap();
        pos = rect.right_center() - Vec2::new(25., 0.);
        if i < 7 {
            assert!(!clicked);
        }
    }
    assert!(clicked);
}
