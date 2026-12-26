//! Ten-band EQ shared by the desktop overlay and the mini player's drawer.
//!
//! The control mirrors EqualizerCompositionVisualHandler: one knob per
//! band on a vertical track, the knob positions joined by a polyline
//! with a soft fill under the curve, left-side "10dB/0dB/-10dB" labels
//! and a frequency label under each track. Input mirrors
//! TryUpdateGain — the pointer grabs the *nearest* band by x, so a
//! horizontal drag paints the whole curve in one stroke.

use eframe::egui::epaint::Vertex;
use eframe::egui::{
    self, Align2, Color32, FontId, Mesh, Pos2, Rect, Sense, Shape, Stroke,
};

/// Drawer height in virtual px (MiniEqualizerView Height=180, Margin=5).
pub const PANEL_H: f32 = 340.0;

/// Display range — the visual handler's MinGain/MaxGain (the DSP
/// accepts a little more; the UI stays on Lacrima's ±10).
const MIN_DB: f32 = -10.0;
const MAX_DB: f32 = 10.0;

/// Frequency labels for `audio::EQ_BANDS` (31..16k ISO centers).
const LABELS: [&str; 10] = [
    "31", "62", "125", "250", "500", "1K", "2K", "4K", "8K", "16K",
];

// Visual-handler palette (tint rgb(90,140,200), active rgb(100,180,255)).
const TINT: Color32 = Color32::from_rgb(55, 180, 246);
const ACTIVE: Color32 = Color32::from_rgb(52, 213, 255);
const CURVE: Color32 = Color32::from_rgb(92, 238, 255);
const TEXT: Color32 = Color32::from_rgb(210, 210, 210);

/// (TINT, ACTIVE, CURVE) derived from one base color — the mini shell
/// tints the drawer with the playing cover's palette, so the muted
/// track color and the two bright shades keep the same offsets from
/// the base as the defaults do.
fn shades(base: Color32) -> (Color32, Color32, Color32) {
    let lighten = |c: Color32, f: f32| {
        let [r, g, b, _] = c.to_array();
        Color32::from_rgb(
            (r as f32 + (255.0 - r as f32) * f) as u8,
            (g as f32 + (255.0 - g as f32) * f) as u8,
            (b as f32 + (255.0 - b as f32) * f) as u8,
        )
    };
    (base.gamma_multiply(0.6), lighten(base, 0.3), lighten(base, 0.45))
}

struct BandGeom {
    /// Knob center per band.
    points: [Pos2; 10],
    /// First/last knob x and the vertical track span — needed again
    /// for pointer mapping.
    x0: f32,
    step: f32,
    track_top: f32,
    track_bottom: f32,
    knob_r: f32,
}

/// The drawer's content inside `rect` — which is the already-animated,
/// possibly partially revealed strip. Layout is computed in a
/// full-height strip anchored to `rect`'s bottom and clipped to `rect`,
/// so the lifting transport band uncovers it like a drawer rather than
/// the bars squashing into the growing space.
///
/// Returns true while any band gain is changing (drags, double-click
/// resets), so the caller can push gains to the DSP and persist.
pub fn panel(
    ui: &mut egui::Ui,
    rect: Rect,
    bands: &mut [f32; 10],
    alpha: f32,
    interactive: bool,
    s: f32,
    tint: Option<Color32>,
) -> bool {
    graph(ui, rect, bands, alpha, interactive, s, tint, false)
}

pub fn overlay(
    ui: &mut egui::Ui, area: Rect, bands: &mut [f32; 10], open: &mut bool,
    alpha: f32, interactive: bool, s: f32,
) -> bool {
    use egui::{vec2, UiBuilder};
    if !area.is_positive() { return false; }
    let mut child = ui.new_child(UiBuilder::new().id_salt("audio-eq").max_rect(area));
    child.set_opacity(alpha);
    if !interactive { child.disable(); }
    let (r, k, close) = crate::audio_ui::panel(&mut child, area, vec2(1000., 400.), s, "Equalizer");
    if close { *open = false; }
    let p = child.painter();
    crate::transport::icon_eq(p, Rect::from_center_size(r.min + vec2(43., 37.) * k, vec2(36., 36.) * k), false, 1.);
    let reset = Rect::from_center_size(r.right_top() + vec2(-137., 37.) * k, vec2(106., 42.) * k);
    let response = child.interact(reset, child.scope_id().with("reset"), Sense::click());
    let accent = crate::song_tint(ui.ctx());
    let hot = response.hovered() || response.has_focus();
    let focus = ui.ctx().animate_bool_with_time(response.id.with("focus"), hot, 0.12);
    crate::home_dock::smoked_button(p, reset, false, focus, accent.unwrap_or(ACTIVE));
    p.text(reset.center(), Align2::CENTER_CENTER, "Reset", FontId::proportional(19. * k), Color32::WHITE);
    let reset = response.clicked();
    if reset { bands.fill(0.); }
    let plot = Rect::from_min_max(r.min + vec2(29., 95.) * k, r.max - vec2(14., 18.) * k);
    graph(&mut child, plot, bands, 1., interactive, k, accent, true) || reset
}

fn graph(
    ui: &mut egui::Ui, rect: Rect, bands: &mut [f32; 10], alpha: f32,
    interactive: bool, s: f32, tint: Option<Color32>, desktop: bool,
) -> bool {
    let (tint, active, curve) = tint.map(shades).unwrap_or((TINT, ACTIVE, CURVE));
    // Full-size layout rect, bottom-anchored into the animated strip.
    let full = if desktop { rect } else { Rect::from_min_max(
        Pos2::new(rect.min.x, rect.max.y - PANEL_H * s),
        rect.max,
    ) };
    let painter = ui.painter().with_clip_rect(rect);
    let font = FontId::proportional(15. * s);
    if !desktop && tint == TINT {
        crate::carousel::oxide::sheen(&painter, full, 0.,
            crate::BAND_BG.gamma_multiply(alpha),
            crate::GRID_BG.gamma_multiply(alpha));
        for n in 0..=10 {
            let y = full.top() + 14. * s + (full.height() - 38. * s) * n as f32 / 10.;
            painter.hline(full.left() + 80. * s..=full.right() - 24. * s, y,
                Stroke::new(1., curve.gamma_multiply(if n == 5 { 0.23 } else { 0.055 } * alpha)));
        }
    }

    // Left dB label block (right-aligned "10dB/0dB/-10dB") then the
    // slider span — the same paddings as the visual handler scaled in.
    let track_top = full.min.y + 14.0 * s;
    let track_bottom = full.max.y - if desktop { 61. } else { 24. } * s;
    let label_x = full.min.x + 16.0 * s + 40.0 * s;
    for (text, y) in [
        ("10dB", track_top),
        ("0dB", (track_top + track_bottom) * 0.5),
        ("-10dB", track_bottom),
    ] {
        painter.text(
            Pos2::new(label_x, y),
            Align2::RIGHT_CENTER,
            text,
            font.clone(),
            TEXT.gamma_multiply(0.7 * alpha),
        );
    }
    let x0 = label_x + 40.0 * s;
    let x1 = full.max.x - if desktop { 46. } else { 24. } * s;
    if desktop {
        for n in 0..=4 {
            let y = egui::lerp(track_top..=track_bottom, n as f32 * 0.25);
            painter.hline(x0 - 20. * s..=x1 + 20. * s, y,
                Stroke::new(s, Color32::from_white_alpha(if n == 2 { 55 } else { 22 })));
        }
    }
    let step = (x1 - x0).max(1.0) / 9.0;
    let knob_r = (step * 0.18).clamp(5.0 * s, 11.0 * s);

    let mut points = [Pos2::ZERO; 10];
    for (i, db) in bands.iter().enumerate() {
        let t = (db.clamp(MIN_DB, MAX_DB) - MIN_DB) / (MAX_DB - MIN_DB);
        points[i] = Pos2::new(
            x0 + step * i as f32,
            track_bottom - t * (track_bottom - track_top),
        );
    }
    let geom = BandGeom {
        points,
        x0,
        step,
        track_top,
        track_bottom,
        knob_r,
    };

    // Input mirrors TryUpdateGain: a press/drag anywhere in the strip
    // snaps to the nearest band by x and maps y to gain — a horizontal
    // sweep reshapes the curve in one stroke. Double-click zeroes the
    // band under the pointer.
    let mut changed = false;
    let mut active_band: Option<usize> = None;
    let hit = if desktop { rect.with_max_y(track_bottom + knob_r) } else { rect };
    let resp = ui.interact(hit, ui.scope_id().with("eq-drawer"), Sense::click_and_drag());
    if interactive {
        let pointer = ui.ctx().input(|i| i.pointer.interact_pos());
        if resp.is_pointer_button_down_on() {
            if let Some(p) = pointer {
                let nearest = (((p.x - geom.x0).max(0.0) / geom.step).round() as usize).min(9);
                let cy = p.y.clamp(geom.track_top, geom.track_bottom);
                let gain = MIN_DB
                    + ((geom.track_bottom - cy) / (geom.track_bottom - geom.track_top).max(1.0))
                        * (MAX_DB - MIN_DB);
                if (bands[nearest] - gain).abs() > 0.001 {
                    bands[nearest] = gain;
                    changed = true;
                }
                active_band = Some(nearest);
            }
        } else if resp.double_clicked() {
            if let Some(p) = ui.ctx().input(|i| i.pointer.latest_pos()) {
                let nearest = (((p.x - geom.x0).max(0.0) / geom.step).round() as usize).min(9);
                if bands[nearest] != 0.0 {
                    bands[nearest] = 0.0;
                    changed = true;
                }
            }
        }
        if desktop {
            if resp.has_focus() {
                ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter {
                    horizontal_arrows: true, vertical_arrows: true, ..Default::default()
                }));
            }
            let mut index = ui.data_mut(|d| d.get_temp::<usize>(resp.id)).unwrap_or(0);
            if let Some(i) = active_band {
                index = i;
                resp.request_focus();
            } else if resp.has_focus() {
                let key = |key| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
                if key(egui::Key::ArrowLeft) { index = index.saturating_sub(1); }
                if key(egui::Key::ArrowRight) { index = (index + 1).min(9); }
                let step = key(egui::Key::ArrowUp) as i32 - key(egui::Key::ArrowDown) as i32;
                if step != 0 {
                    bands[index] = (bands[index] + 0.5 * step as f32).clamp(MIN_DB, MAX_DB);
                    changed = true;
                }
                active_band = Some(index);
            }
            ui.data_mut(|d| d.insert_temp(resp.id, index));
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }

    if changed { ui.ctx().request_repaint(); }

    // --- Paint (visual handler order): curve fill, curve line, then
    // per-band tracks, knobs and labels ------------------------------

    // Fill under the knob polyline down to the track bottoms — built
    // as a triangle strip per segment since the curve isn't convex.
    if (rect.width() as i32) > 0 && (rect.height() as i32) > 0 {
        let mut mesh = Mesh::default();
        let fill = tint.gamma_multiply(0.12 * alpha);
        for i in 0..9 {
            let base = mesh.vertices.len() as u32;
            let (a, b) = (geom.points[i], geom.points[i + 1]);
            for p in [
                Pos2::new(a.x, geom.track_bottom),
                Pos2::new(a.x, a.y),
                Pos2::new(b.x, b.y),
                Pos2::new(b.x, geom.track_bottom),
            ] {
                mesh.vertices.push(Vertex {
                    pos: p,
                    uv: Pos2::ZERO,
                    color: if p.y == geom.track_bottom { Color32::TRANSPARENT } else { fill.gamma_multiply(2.) },
                });
            }
            mesh.indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        painter.add(Shape::mesh(mesh));
        // The 3px connecting line through the knobs.
        painter.add(Shape::line(
            geom.points.to_vec(),
            Stroke::new(3.0 * s, curve.gamma_multiply(0.86 * alpha)),
        ));
    }

    for (i, &p) in geom.points.iter().enumerate() {
        // Faint hint track above the knob; solid segment below it.
        painter.line_segment(
            [Pos2::new(p.x, geom.track_top), p],
            Stroke::new(2.0 * s, tint.gamma_multiply(0.16 * alpha)),
        );
        painter.circle_filled(
            Pos2::new(p.x, geom.track_bottom),
            2.5 * s,
            tint.gamma_multiply(0.35 * alpha),
        );
        painter.line_segment(
            [Pos2::new(p.x, geom.track_bottom), p],
            Stroke::new(2.0 * s, active.gamma_multiply(0.65 * alpha)),
        );
        // Pressed knob gets the double glow halo.
        if active_band == Some(i) {
            painter.circle_stroke(
                p,
                geom.knob_r + 5.0 * s,
                Stroke::new(6.0 * s, active.gamma_multiply(0.3 * alpha)),
            );
        }
        painter.circle_filled(p, geom.knob_r * 1.6, active.gamma_multiply(0.14 * alpha));
        painter.circle_filled(p, geom.knob_r * 0.78, active.gamma_multiply(alpha));
        painter.circle_stroke(p, geom.knob_r * 0.78, Stroke::new(2. * s, Color32::WHITE.gamma_multiply(alpha)));
        // Frequency label under the track.
        painter.text(
            Pos2::new(p.x, geom.track_bottom + if desktop { 20. } else { 14. } * s),
            Align2::CENTER_CENTER,
            LABELS[i],
            font.clone(),
            TEXT.gamma_multiply(0.7 * alpha),
        );
        if desktop {
            painter.text(Pos2::new(p.x, geom.track_bottom + 43. * s), Align2::CENTER_CENTER,
                format!("{:+.1} dB", bands[i]), FontId::proportional(16. * s), curve);
        }
    }
    changed
}
