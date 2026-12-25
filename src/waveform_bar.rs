//! Mirrored audio levels, scrub preview and playback timing.

use eframe::egui::{
    self, Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, Vec2,
};

const SPINNER_R: f32 = 15.0;
const SPINNER_SPOKES: usize = 12;

const UNPLAYED: Color32 = Color32::from_gray(84);
const INDICATOR: Color32 = Color32::WHITE;

struct DesignPalette {
    from: [Color32; 4],
    to: [Color32; 4],
    phase: f32,
}

impl DesignPalette {
    fn current(&self) -> [Color32; 4] {
        let t = self.phase * self.phase * (3. - 2. * self.phase);
        std::array::from_fn(|i| self.from[i].lerp_to_gamma(self.to[i], t))
    }

    fn at([start, pin, near, far]: [Color32; 4], t: f32, progress: f32) -> Color32 {
        if t <= progress {
            start.lerp_to_gamma(pin, t / progress.max(f32::EPSILON))
        } else {
            let ahead = t - progress;
            let tail = near.lerp_to_gamma(far, (ahead / (1. - progress)).sqrt());
            pin.lerp_to_gamma(tail, (ahead / 0.028).min(1.))
        }
    }
}

struct WaveColors {
    start: Color32,
    tint: Color32,
    fade: Color32,
}

impl WaveColors {
    fn new(accent: Option<Color32>) -> Self {
        let Some(tint) = accent.map(readable_accent) else {
            return Self { start: Color32::from_gray(215), tint: Color32::from_gray(215), fade: UNPLAYED };
        };
        // Rotate the cover hue once per frame. Green leads in from lime
        // and trails through cyan. Other artwork shifts the whole ramp.
        let hsv = egui::ecolor::Hsva::from(tint);
        let shifted = |turns: f32| Color32::from(egui::ecolor::Hsva {
            h: (hsv.h + turns).rem_euclid(1.), ..hsv
        });
        Self { start: shifted(-1. / 8.), tint, fade: shifted(1. / 6.) }
    }

    fn at(&self, t: f32, progress: f32) -> Color32 {
        let ahead = t - progress;
        if ahead <= 0. {
            self.start.lerp_to_gamma(self.tint, t / progress.max(f32::EPSILON))
        } else if ahead < 0.09 {
            self.tint.lerp_to_gamma(self.fade, ahead / 0.09)
        } else {
            self.fade.lerp_to_gamma(UNPLAYED, ((ahead - 0.18) / 0.12).clamp(0., 1.))
        }
    }
}

// Lift dark artwork toward white while retaining its hue on black surfaces.
pub(crate) fn readable_accent(c: Color32) -> Color32 {
    let rgb = [c.r(), c.g(), c.b()].map(f32::from);
    let [r, g, b] = rgb;
    let luma = 0.299 * r + 0.587 * g + 0.114 * b;
    let lift = ((165. - luma) / (255. - luma).max(1.)).max(0.);
    let [r, g, b] = rgb.map(|v| (v + lift * (255. - v)).round() as u8);
    Color32::from_rgb(r, g, b)
}

const MINI_TRACK: Color32 = Color32::from_rgb(0x4D, 0x4D, 0x4D);
const MINI_FILL: Color32 = Color32::from_rgb(0xC8, 0xC8, 0xC8);
const MINI_BORDER: Color32 = Color32::from_rgb(0x8A, 0x8A, 0x8A);

// A bar in a long mix can span several seconds. Average its energy so
// isolated beats cannot lift an entire quiet passage to full height.
fn bar_level(levels: &[f32]) -> f32 {
    levels.iter().sum::<f32>() / levels.len().max(1) as f32
}

// Long, mastered mixes can have almost constant mean power. Measure the
// visible columns in dB, then fit the central 96% to the drawing area.
// Unbuffered parts of a stream must not set the noise floor.
fn envelope(waveform: &[f32], count: usize) -> Vec<f32> {
    envelope_prefix(waveform, count, count)
}

fn envelope_prefix(waveform: &[f32], width: usize, count: usize) -> Vec<f32> {
    let mut db = Vec::with_capacity(count);
    for i in 0..count {
        let start = i * waveform.len() / width;
        let end = ((i + 1) * waveform.len() / width).max(start + 1).min(waveform.len());
        let power = bar_level(&waveform[start..end]);
        db.push(10. * power.clamp(1e-6, 1.).log10());
    }
    let mut levels = Vec::with_capacity(count);
    for i in 0..count {
        if db[i] <= -40. {
            levels.push(-60.);
            continue;
        }
        let at = |d| {
            let neighbor = db[i.saturating_add_signed(d).min(count - 1)];
            if neighbor <= -40. { db[i] } else { neighbor }
        };
        levels.push((at(-2) + 2. * at(-1) + 3. * db[i] + 2. * at(1) + at(2)) / 9.);
    }
    db.clear();
    db.extend(levels.iter().copied().filter(|v| *v > -40.));
    if db.is_empty() {
        levels.fill(0.);
        return levels;
    }
    let trim = db.len() / 50;
    let last = db.len() - 1 - trim;
    let low = *db.select_nth_unstable_by(trim, f32::total_cmp).1;
    let high = *db.select_nth_unstable_by(last, f32::total_cmp).1;
    // Keep steady tones visible without exaggerating tiny fluctuations.
    let span = (high - low).max(2.);
    let floor = (low + high - span) * 0.5;
    for v in &mut levels {
        *v = ((*v - floor) / span).clamp(0., 1.).powf(0.92);
    }
    levels
}

// The volume range of a partially decoded song changes on every update.
// Capture each column once, after normalization, so later chunks can never
// pump the part already on screen. Both players share this timeline.
#[derive(Default)]
struct Fill {
    elapsed: f32,
    decoded: usize,
    complete: bool,
    width: usize,
    columns: Vec<(f32, f32)>, // normalized height and start time
    settle: Option<f32>,
}

impl Fill {
    const RISE: f32 = 0.24;
    const SETTLE: f32 = 0.48;

    fn ease(t: f32) -> f32 {
        let t = t.clamp(0., 1.);
        t * t * (3. - 2. * t)
    }

    fn extend(&mut self, waveform: &[f32], count: usize) {
        if waveform.is_empty() || self.settle.is_some() { return; }
        // Keep the time buckets fixed during resizes and view transitions.
        if self.width == 0 { self.width = count; }
        let ready = if self.complete { self.width } else {
            self.decoded.min(waveform.len()) * self.width / waveform.len()
        };
        let first = self.columns.len();
        if ready > first {
            let targets = envelope_prefix(waveform, self.width, ready);
            let delay = if first == 0 && self.complete { 0.34 } else { 0.13 };
            let step = (delay / (ready - first) as f32).min(0.022);
            let start = self.elapsed.max(self.columns.last().map_or(0., |c| c.1));
            for (i, &target) in targets[first..].iter().enumerate() {
                self.columns.push((target, start + step * i as f32));
            }
        }
        if self.complete {
            self.settle = self.columns.last().map(|c| c.1 + Self::RISE);
        }
    }

    fn heights(&self, waveform: &[f32], count: usize) -> Vec<f32> {
        let blend = self.settle.map_or(0., |start| Self::ease((self.elapsed - start) / Self::SETTLE));
        let mut heights = if blend > 0. { envelope(waveform, count) } else { vec![0.; count] };
        for (i, value) in heights.iter_mut().enumerate() {
            let index = (2 * i + 1) * self.width / (2 * count);
            if let Some(&(target, start)) = self.columns.get(index) {
                let shown = target * Self::ease((self.elapsed - start) / Self::RISE);
                *value = egui::lerp(shown..=*value, blend);
            }
        }
        heights
    }
}

/// Scrub state: while the pointer is held the bar previews `scrub`
/// seconds locally (Lacrima's _dragValue); the player only hears
/// about it on release.
#[derive(Default)]
pub struct WaveformBar {
    fill: Option<Fill>,
    design: Option<DesignPalette>,
    scrub: Option<f64>,
    /// Released scrub target shown until the player reports it — seek
    /// applies asynchronously, so reverting to `position` instantly
    /// snaps the thumb back to the pre-seek spot for a few frames.
    pending: Option<(f64, std::time::Instant)>,
}

impl WaveformBar {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn begin_track(&mut self) {
        self.fill = Some(Fill::default());
        self.pending = None;
        self.scrub = None;
    }

    // Both waveform views read the same transition. Never alter the song
    // palette or touch the volume and seek sliders in the compact player.
    pub fn set_design_palette(&mut self, target: Option<[Color32; 4]>, dt: f32) {
        let Some(to) = target else {
            self.design = None;
            return;
        };
        let p = self.design.get_or_insert(DesignPalette { from: to, to, phase: 1. });
        if p.to != to {
            p.from = p.current();
            p.to = to;
            p.phase = 0.;
        }
        p.phase = (p.phase + dt / 0.4).min(1.);
    }

    // Tick once per app frame, including during transitions where both
    // players can paint. Limit a single step after a stalled download.
    pub fn advance(&mut self, dt: f32, decoded: usize, complete: bool) {
        if let Some(fill) = &mut self.fill {
            fill.elapsed += dt.clamp(0., 0.05);
            fill.decoded = decoded;
            fill.complete = complete;
            if fill.settle.is_some_and(|start| fill.elapsed >= start + Fill::SETTLE) {
                self.fill = None;
            }
        }
    }

    /// Paint + interact. `position`/`duration` are seconds. Returns the
    /// seek position (seconds) when the user releases a scrub.
    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        waveform: &[f32],
        accent: Option<Color32>,
        position: f64,
        duration: f64,
        loading: bool,
        alpha: f32,
        interactive: bool,
        s: f32,
    ) -> Option<f64> {
        let colors = WaveColors::new(accent);
        let design = self.design.as_ref().map(DesignPalette::current);
        let mut seek = None;
        let painter = ui.painter();
        let font = FontId::proportional(22. * s);
        let edge = (if duration >= 3600. { 125. } else { 94. } * s).min(rect.width().max(0.) * 0.24);
        let mut rect = rect;
        if rect.width() > 350. * s {
            for (p, time) in [(rect.left_center() + Vec2::X * edge * 0.5, self.scrub.unwrap_or(position)),
                              (rect.right_center() - Vec2::X * edge * 0.5, duration)] {
                painter.text(p, Align2::CENTER_CENTER, crate::fmt_time(time), font.clone(),
                    Color32::WHITE.gamma_multiply(alpha));
            }
            rect = rect.shrink2(Vec2::new(edge, 0.));
        }
        if !rect.is_positive() { return None; }

        // --- Scrub interaction ----------------------------------------
        let resp = ui.interact(rect, ui.scope_id().with("waveform-bar"), Sense::click_and_drag());
        let pointer = ui.ctx().input(|i| i.pointer.latest_pos());
        if interactive {
            if resp.is_pointer_button_down_on() {
                if let Some(p) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                    let ratio = ((p.x - rect.min.x) / rect.width().max(1.0)) as f64;
                    self.scrub = Some(ratio.clamp(0.0, 1.0) * duration.max(0.0));
                }
            } else if let Some(v) = self.scrub.take() {
                seek = Some(v);
                self.pending = Some((v, std::time::Instant::now()));
            }
        } else if self.scrub.is_some() && !ui.ctx().input(|i| i.pointer.primary_down()) {
            seek = self.scrub.take();
            if let Some(v) = seek {
                self.pending = Some((v, std::time::Instant::now()));
            }
        }

        // Hold the released position until the player converges on it
        // (or the seek silently fails and it times out).
        if let Some((t, when)) = self.pending {
            if (position - t).abs() < 0.25 || when.elapsed().as_secs_f32() > 0.75 {
                self.pending = None;
            } else {
                ui.ctx().request_repaint();
            }
        }
        let shown = self.scrub.or(self.pending.map(|(t, _)| t)).unwrap_or(position);
        let progress = if duration > 0.0 {
            (shown / duration).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        // One sample per visible column. Smooth the envelope over adjacent
        // samples without changing the horizontal time scale.
        let h = rect.height();
        let indicator_x = rect.left() + progress * rect.width();
        let p = painter.with_clip_rect(rect);
        let count = (rect.width() / (11.5 * s).max(4.)).round().max(1.) as usize;
        let pitch = rect.width() / count as f32;
        let width = pitch * 0.61;
        let center_y = rect.center().y;
        let levels = if let Some(fill) = &mut self.fill {
            fill.extend(waveform, count);
            if fill.settle.is_some() || fill.columns.last().is_some_and(|c| fill.elapsed < c.1 + Fill::RISE) {
                ui.ctx().request_repaint();
            }
            fill.heights(waveform, count)
        } else {
            envelope(waveform, count)
        };

        // Fade the light vertically behind the bars in a single mesh.
        let mut glow = egui::epaint::Mesh::default();
        let layer = p.add(Shape::Noop);
        for (i, &level) in levels.iter().enumerate() {
            let height = (0.075 + level * 0.695) * h;
            let t = (i as f32 + 0.5) / count as f32;
            let x = rect.left() + t * rect.width();
            let color = design.map_or_else(|| colors.at(t, progress), |p| DesignPalette::at(p, t, progress));
            let bar = Rect::from_center_size(Pos2::new(x, center_y), Vec2::new(width, height));
            p.rect_filled(bar, width.min(height) * 0.5, color.gamma_multiply(alpha));

            if color != UNPLAYED && (design.is_none() || t <= progress) {
                let idx = glow.vertices.len() as u32;
                let edge = (i.min(count - 1 - i) as f32 * 0.5).min(1.);
                let lit = color.gamma_multiply((0.035 + 0.155 * level) * alpha * edge);
                let radius = (height * 0.5 + h * 0.22).min(h * 0.5);
                for (y, tint) in [(center_y - radius, Color32::TRANSPARENT),
                    (center_y, lit), (center_y + radius, Color32::TRANSPARENT)]
                {
                    glow.colored_vertex(Pos2::new(x, y), tint);
                }
                if idx > 0 {
                    for a in [idx - 3, idx - 2] {
                        glow.add_triangle(a, a + 1, a + 3);
                        glow.add_triangle(a + 3, a + 1, a + 4);
                    }
                }
            }
        }
        if !glow.indices.is_empty() {
            p.set(layer, Shape::mesh(glow));
        }

        // Draw the pin outside the bars' clip so both endpoints stay round.
        let pin = Pos2::new(indicator_x, rect.top() + h * 0.09);
        let stem = Rect::from_min_max(Pos2::new(pin.x - 1.9 * s, pin.y),
            Pos2::new(pin.x + 1.9 * s, rect.bottom()));
        let halo = design.map_or(colors.tint, |p| p[1]);
        for (r, strength) in [(11., 0.07), (6., 0.16), (3., 0.32)] {
            let tint = halo.gamma_multiply(alpha * strength);
            painter.rect_filled(stem.expand2(Vec2::new(r * s, 0.)), r * s, tint);
            painter.circle_filled(pin, (6. + r) * s, tint);
        }
        painter.rect_filled(stem, 2. * s, INDICATOR.gamma_multiply(alpha));
        painter.circle_filled(pin, 6. * s, INDICATOR.gamma_multiply(alpha));

        let tip_x = if self.scrub.is_some() {
            ui.ctx().input(|i| i.pointer.interact_pos())
        } else {
            pointer.filter(|p| interactive && rect.contains(*p))
        };
        if let Some(p) = tip_x {
            if duration > 0.0 {
                let ratio = ((p.x - rect.min.x) / rect.width().max(1.0)).clamp(0.0, 1.0) as f64;
                let text = crate::fmt_time(ratio * duration);
                let x = p.x.clamp(rect.left(), rect.right());
                painter.vline(x, rect.y_range(), Stroke::new(1., Color32::WHITE.gamma_multiply(alpha * 0.7)));
                let galley = painter.layout_no_wrap(text, font, Color32::WHITE.gamma_multiply(alpha));
                let size = galley.size() + Vec2::new(28., 10.) * s;
                let tip = Rect::from_center_size(Pos2::new(x, rect.top() - size.y * 0.5 - 10. * s), size);
                let (mesh, edge) = crate::carousel::oxide::bubble(tip, x, s, alpha);
                painter.add(Shape::mesh(mesh));
                painter.add(Shape::closed_line(edge, Stroke::new(1., INDICATOR.gamma_multiply(alpha * 0.72))));
                painter.galley(tip.center() - galley.size() * 0.5, galley, Color32::WHITE);
            }
        }

        // Once the first data arrives the sweep itself shows progress.
        if loading && waveform.is_empty() {
            self.loading(ui, rect, alpha, s);
        }

        seek
    }

    /// True while the pointer is scrubbing inside the named mini bar
    /// — the mini volume pill stays expanded for the drag's duration.
    /// Each `mini_ui` call site owns its scrub slot keyed by `id`.
    pub fn mini_scrubbing(&self, ctx: &egui::Context, id: &str) -> bool {
        ctx.data_mut(|d| {
            d.get_temp::<f64>(egui::Id::unique(("mini-bar-scrub", id)))
                .is_some()
        })
    }

    /// The mini shell's plain seek track — Lacrima's MinView progress
    /// bar: a full-radius pill with the elapsed portion filled light.
    /// Same scrub-hold/pending plumbing as the waveform strip, but
    /// keyed by `id` so coexisting mini bars (seek + volume) can't
    /// steal each other's in-flight drag.
    pub fn mini_ui(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        position: f64,
        duration: f64,
        interactive: bool,
        id: &str,
        live: bool,
        knob: bool,
    ) -> Option<f64> {
        let mut seek = None;
        let resp = ui.interact(rect, ui.scope_id().with(id), Sense::click_and_drag());
        let sid = egui::Id::unique(("mini-bar-scrub", id));
        let pid = egui::Id::unique(("mini-bar-pending", id));
        let mut scrub: Option<f64> = ui.ctx().data_mut(|d| d.get_temp(sid));
        let mut pending: Option<(f64, std::time::Instant)> =
            ui.ctx().data_mut(|d| d.get_temp(pid));
        if interactive {
            if resp.is_pointer_button_down_on() {
                if let Some(p) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                    let ratio = ((p.x - rect.min.x) / rect.width().max(1.0)) as f64;
                    scrub = Some(ratio.clamp(0.0, 1.0) * duration.max(0.0));
                    // Live bars (volume) apply while dragging; the
                    // seek bar still waits for the release.
                    if live {
                        seek = scrub;
                    }
                }
            } else if let Some(v) = scrub.take() {
                seek = Some(v);
                pending = Some((v, std::time::Instant::now()));
            }
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        } else if scrub.is_some() && !ui.ctx().input(|i| i.pointer.primary_down()) {
            seek = scrub.take();
            if let Some(v) = seek {
                pending = Some((v, std::time::Instant::now()));
            }
        }
        if let Some((t, when)) = pending {
            if (position - t).abs() < 0.25 || when.elapsed().as_secs_f32() > 0.75 {
                pending = None;
            } else {
                ui.ctx().request_repaint();
            }
        }
        let shown = scrub.or(pending.map(|(t, _)| t)).unwrap_or(position);
        ui.ctx().data_mut(|d| {
            if let Some(v) = scrub {
                d.insert_temp(sid, v);
            } else {
                d.remove::<f64>(sid);
            }
            if let Some(v) = pending {
                d.insert_temp(pid, v);
            } else {
                d.remove::<(f64, std::time::Instant)>(pid);
            }
        });
        let progress = if duration > 0.0 {
            (shown / duration).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        let painter = ui.painter();
        let rr = egui::CornerRadius::same((rect.height() * 0.5).round() as u8);
        painter.rect_filled(rect, rr, MINI_TRACK);
        if progress > 0.0 {
            // Minimum width of one diameter so the head always reads
            // as a round cap instead of a flat sliver.
            let w = (progress * rect.width()).max(rect.height());
            let fill =
                Rect::from_min_max(rect.min, Pos2::new(rect.min.x + w, rect.max.y));
            painter.rect_filled(fill, rr, MINI_FILL);
        }
        painter.rect_stroke(
            rect,
            rr,
            Stroke::new(1.0, MINI_BORDER),
            egui::StrokeKind::Inside,
        );
        // Grab knob at the fill's leading edge — the cue that the
        // pill is draggable. Clamped inside the capsule ends;
        // brightens and swells on hover/drag. (UI tab: "Show knob".)
        if knob {
            let hot = resp.hovered() || resp.is_pointer_button_down_on();
            // Eased swell — the knob inflates/deflates over ~120ms
            // instead of popping between sizes.
            let hot_t = ui
                .ctx()
                .animate_bool_with_time(ui.scope_id().with((id, "knob-hot")), hot, 0.12);
            let kr = rect.height() * (0.57 + 0.11 * hot_t);
            let kx = (rect.min.x + rect.width() * progress)
                .clamp(rect.min.x + kr, rect.max.x - kr);
            let kcol = if hot { Color32::WHITE } else { MINI_FILL };
            painter.circle(
                Pos2::new(kx, rect.center().y),
                kr,
                kcol,
                Stroke::new(1.0, MINI_BORDER),
            );
        }
        seek
    }

    /// Spinner used by the strip while a waveform decodes.
    fn loading(&self, ui: &mut egui::Ui, rect: Rect, alpha: f32, s: f32) {
        let painter = ui.painter();
        let angle = ui.ctx().input(|i| i.time) as f32 * 360.0;
        let c = rect.center();
        for i in 0..SPINNER_SPOKES {
            let rad = (angle + i as f32 * (360.0 / SPINNER_SPOKES as f32)).to_radians();
            let (sin, cos) = rad.sin_cos();
            let a = ((i + 1) * 255 / SPINNER_SPOKES) as f32 / 255.0 * alpha;
            painter.line_segment(
                [
                    c + Vec2::new(cos, sin) * (SPINNER_R * 0.5 * s),
                    c + Vec2::new(cos, sin) * (SPINNER_R * s),
                ],
                Stroke::new(3.0 * s, Color32::from_white_alpha((a * 255.0) as u8)),
            );
        }
        ui.ctx().request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn design_palette_blends_and_preserves_played_contrast() {
        let mut bar = WaveformBar::new();
        let a = [Color32::RED, Color32::LIGHT_RED, Color32::DARK_RED, UNPLAYED];
        let b = [Color32::BLUE; 4];
        bar.set_design_palette(Some(a), 0.);
        assert_eq!(DesignPalette::at(a, 0.5, 0.5), a[1]);
        assert_eq!(DesignPalette::at(a, 1., 0.5), a[3]);
        bar.set_design_palette(Some(b), 0.2);
        assert_eq!(bar.design.as_ref().unwrap().current()[0], a[0].lerp_to_gamma(b[0], 0.5));
        bar.set_design_palette(Some(b), 0.2);
        assert_eq!(bar.design.as_ref().unwrap().current(), b);
        bar.set_design_palette(None, 0.);
        assert!(bar.design.is_none());
    }

    #[test]
    fn waveform_mirrors_full_width_bars_at_both_player_sizes() {
        let ctx = egui::Context::default();
        let levels: Vec<_> = (0..1000).map(|i| (i % 200) as f32 / 200.).collect();
        for (width, height, s) in [(1650., 60., 1.), (880., 46., 0.74)] {
            let rect = Rect::from_min_size(egui::pos2(40., 90.), egui::vec2(width, height));
            let mut out = ctx.run_ui(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1800., 240.))),
                ..Default::default()
            }, |ui| {
                WaveformBar::new().ui(ui, rect, &levels, Some(Color32::GREEN), 35., 100., false, 1., true, s);
            });
            out.textures_delta.clear();
            let bars: Vec<_> = out.shapes.iter().filter_map(|sh| match &sh.shape {
                Shape::Rect(r) if r.fill.a() == 255 && r.rect.width() > 5. * s => Some(r),
                _ => None,
            }).collect();
            assert!((80..=135).contains(&bars.len()), "got {} bars", bars.len());
            let pitch = bars[1].rect.center().x - bars[0].rect.center().x;
            for bar in &bars {
                assert!((bar.rect.center().y - rect.center().y).abs() < 0.01);
                assert!((bar.rect.width() - pitch * 0.61).abs() < 0.01);
                assert!(rect.contains_rect(bar.rect));
            }
            assert!(bars.iter().any(|b| b.rect.height() > height * 0.45));
            assert!(bars.iter().any(|b| b.rect.height() < height * 0.1));
            assert!(bars[0].fill.r() > 200 && bars[0].fill.g() > 225);
            assert!(bars.iter().any(|b| b.fill.g() > 220 && b.fill.b() > 220 && b.fill.r() < 40));
            assert_eq!(bars.last().unwrap().fill, UNPLAYED);
            assert!(out.shapes.iter().any(|sh| matches!(&sh.shape,
                Shape::Circle(c) if c.fill == Color32::WHITE && c.center.y < rect.center().y)));
        }
    }

    #[test]
    fn compressed_mix_uses_the_full_height_at_both_sizes() {
        let ctx = egui::Context::default();
        for (width, height, s) in [(1650., 60., 1.), (880., 46., 0.74)] {
            let rect = Rect::from_min_size(egui::pos2(40., 90.), egui::vec2(width, height));
            let levels: Vec<_> = (0..4000).map(|i| 0.19 + 0.08 * (i as f32 * 0.01).sin()).collect();
            let mut out = ctx.run_ui(Default::default(), |ui| {
                WaveformBar::new().ui(ui, rect, &levels, None, 0., 100., false, 1., true, s);
            });
            out.textures_delta.clear();
            let heights: Vec<_> = out.shapes.iter().filter_map(|sh| match &sh.shape {
                Shape::Rect(r) if r.fill == UNPLAYED => Some(r.rect.height() / height),
                _ => None,
            }).collect();
            assert!(heights.iter().any(|&v| v >= 0.70));
            assert!(heights.iter().any(|&v| v < 0.12));
            assert!(heights.iter().all(|&v| (0.06..=0.82).contains(&v)));
        }
    }

    #[test]
    fn later_chunks_do_not_rescale_the_already_visible_bars() {
        let ctx = egui::Context::default();
        let mut bar = WaveformBar::new();
        let rect = Rect::from_min_size(egui::pos2(40., 90.), egui::vec2(1338., 60.));
        bar.begin_track();
        let mut frame = |levels: &[f32], decoded: usize| {
            bar.advance(1. / 60., decoded, false);
            let mut out = ctx.run_ui(Default::default(), |ui| {
                bar.ui(ui, rect, levels, None, 0., 100., true, 1., true, 1.);
            });
            out.textures_delta.clear();
            out.shapes.iter().filter_map(|s| match &s.shape {
                Shape::Rect(r) if r.fill.a() == 255 && r.rect.width() > 5. => Some(r.rect.height()),
                _ => None,
            }).collect::<Vec<_>>()
        };
        let mut mix = vec![0.; 4000];
        for (i, v) in mix[..1200].iter_mut().enumerate() {
            *v = 0.1 + (i % 200) as f32 * 0.0005;
        }
        for _ in 0..30 { frame(&mix, 1200); }
        let first = frame(&mix, 1200);
        assert!(first[..30].iter().any(|h| *h > 18.));
        mix[1200..2400].fill(0.9);
        for _ in 0..30 { frame(&mix, 2400); }
        let louder = frame(&mix, 2400);
        assert_eq!(&first[..30], &louder[..30]);
        mix[2400..3400].fill(0.01);
        for _ in 0..30 { frame(&mix, 3400); }
        let quieter = frame(&mix, 3400);
        assert_eq!(&first[..30], &quieter[..30]);
    }

    #[test]
    fn fill_sweeps_in_order_then_settles_without_overshoot() {
        let levels: Vec<_> = (0..4000).map(|i| if i < 2000 { 0.1 } else { 0.8 }).collect();
        let mut fill = Fill { decoded: 2000, ..Default::default() };
        fill.extend(&levels, 100);
        assert!(fill.heights(&levels, 100).iter().all(|&v| v == 0.));
        fill.elapsed = 0.09;
        let early = fill.heights(&levels, 100);
        assert!(early[0] > early[22] && early[22] > 0. && early[49] == 0.);
        fill.elapsed = 0.6;
        let before = fill.heights(&levels, 100);
        assert!(before[0] > 0. && before[50..].iter().all(|&v| v == 0.));
        fill.complete = true;
        fill.extend(&levels, 100);
        assert_eq!(before, fill.heights(&levels, 100));
        let target = envelope(&levels, 100);
        let mut last = before;
        for _ in 0..65 {
            fill.elapsed += 1. / 60.;
            let next = fill.heights(&levels, 100);
            assert!(next[0] <= last[0] && next[75] >= last[75]);
            assert!(next.iter().zip(&last).all(|(a,b)| (a-b).abs() < 0.11));
            last = next;
        }
        assert_eq!(last, target);
        assert_eq!(fill.heights(&levels, 80), envelope(&levels, 80));
    }

    #[test]
    fn cached_track_grows_once_and_next_track_starts_empty() {
        let mut bar = WaveformBar::new();
        bar.begin_track();
        bar.advance(0., 4000, true);
        let levels = vec![0.4; 4000];
        let fill = bar.fill.as_mut().unwrap();
        fill.extend(&levels, 100);
        fill.elapsed = 0.20;
        let preview = fill.heights(&levels, 100);
        assert!(preview[0] > 0. && preview[99] == 0.);
        for _ in 0..80 { bar.advance(1. / 60., 4000, true); }
        assert!(bar.fill.is_none());
        bar.begin_track();
        assert_eq!(bar.fill.unwrap().heights(&[], 100), vec![0.; 100]);
    }

    #[test]
    fn unloaded_stream_tail_and_silence_stay_at_the_baseline() {
        assert_eq!(envelope(&[], 3), vec![0.; 3]);
        assert_eq!(envelope(&[0.; 32], 8), vec![0.; 8]);
        let mut partial = vec![0.22; 64];
        partial.extend([0.; 64]);
        let trace = envelope(&partial, 32);
        assert!(trace[0] > 0.4 && trace[0] < 0.7);
        assert_eq!(trace[31], 0.);
    }

    #[test]
    fn waveform_gray_and_quiet_passages() {
        assert_eq!(UNPLAYED, Color32::from_gray(84));
        assert!(bar_level(&[0.05, 0.05, 1., 0.05, 0.05]) < 0.25);
        assert_eq!(bar_level(&[0.5; 16]), 0.5);
    }

    #[test]
    fn waveform_tracks_the_song_tint_and_defaults_to_gray() {
        let neutral = WaveColors::new(None);
        for t in [0., 0.35, 0.41, 0.5, 0.7, 1.] {
            let c = neutral.at(t, 0.35);
            assert!(c.r() == c.g() && c.g() == c.b());
        }
        assert!(neutral.at(0., 0.35).r() > UNPLAYED.r());
        for (tint, fade) in [(Color32::GREEN, Color32::CYAN),
            (Color32::RED, Color32::YELLOW), (Color32::BLUE, Color32::MAGENTA)]
        {
            let colors = WaveColors::new(Some(tint));
            assert_eq!(colors.at(0.35, 0.35), readable_accent(tint));
            let derived = colors.at(0.47, 0.35);
            for (a, b) in derived.to_array().into_iter().zip(fade.to_array()) {
                assert_eq!(a == 255, b == 255);
            }
            assert_eq!(colors.at(0.8, 0.35), UNPLAYED);
        }
        let red = WaveColors::new(Some(Color32::from_rgb(110, 22, 22))).tint;
        assert!(red.r() > 180 && red.r() > red.g() && red.g() == red.b());
    }
}
