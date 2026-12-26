//! Glass and reflected light shared by the home dock and library controls.
use eframe::egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Vec2};

pub(crate) const CHARCOAL: Color32 = Color32::from_rgb(14, 15, 19);
pub(crate) const PANEL: Color32 = Color32::from_rgba_premultiplied(19, 20, 24, 211);
pub(crate) const BORDER: Color32 = Color32::from_rgb(74, 76, 82);

/// The same neutral base for a viewport, quick menu or dialog. Keep the
/// overlay's original opacity so bright games stay legible behind the UI.
pub(crate) fn surface(alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(CHARCOAL.r(), CHARCOAL.g(), CHARCOAL.b(), alpha)
}

// Elliptical falloff for both the narrow edge highlights and their wider
// reflections. Batch all the patches of light into a single untextured mesh.
fn light(mesh: &mut Mesh, center: Pos2, radius: Vec2, color: Color32) {
    const STEPS: u32 = 24;
    let start = mesh.vertices.len() as u32;
    mesh.colored_vertex(center, color);
    for i in 0..STEPS {
        let v = Vec2::angled(std::f32::consts::TAU * i as f32 / STEPS as f32) * radius;
        let a = start + 1 + 2 * i;
        let b = start + 1 + 2 * ((i + 1) % STEPS);
        mesh.colored_vertex(center + v * 0.41, color.gamma_multiply(0.35));
        mesh.colored_vertex(center + v, Color32::TRANSPARENT);
        mesh.indices.extend_from_slice(&[start, a, b, a, a+1, b, b, a+1, b+1]);
    }
}

// Interpolate between concentric contours instead of stacking translucent
// strokes. A square capsule is the circular play button.
fn halo(mesh: &mut Mesh, rect: Rect, stops: &[(f32, Color32)]) {
    const STEPS: u32 = 24;
    let stride = stops.len() as u32;
    let radius = rect.height() * 0.5;
    let start = mesh.vertices.len() as u32;
    for side in 0..2 {
        let sign = if side == 0 { 1. } else { -1. };
        let center = rect.center() + Vec2::X * sign * (rect.width() * 0.5 - radius);
        for i in 0..=STEPS {
            let angle = std::f32::consts::PI * (i as f32 / STEPS as f32 - 0.5);
            let dir = Vec2::angled(angle) * sign;
            let col = mesh.vertices.len() as u32;
            let next = if side == 1 && i == STEPS { start } else { col + stride };
            for &(offset, color) in stops {
                mesh.colored_vertex(center + dir * (radius + offset), color);
            }
            for j in 0..stride-1 {
                let (a, b) = (col + j, next + j);
                mesh.indices.extend_from_slice(&[a, a+1, b, b, a+1, b+1]);
            }
        }
    }
}

/// Smoked glass for small action buttons. The broad upper-left reflection
/// fades across the face and stops at the capsule edge.
pub(super) fn smoked_button(p: &Painter, rect: Rect, primary: bool, focus: f32, tint: Color32) {
    if !rect.is_positive() { return; }
    let r = rect.height().min(rect.width()) * 0.5;
    let mut mesh = Mesh::default();
    let base = Color32::from_rgba_unmultiplied(25, 26, 30, 210)
        .lerp_to_gamma(tint, focus * 0.07);
    let shine = Color32::from_rgb(220, 227, 235);
    const ROWS: u32 = 20;
    const COLS: u32 = 8;
    for row in 0..=ROWS {
        let angle = std::f32::consts::PI * row as f32 / ROWS as f32;
        let y = (1. - angle.cos()) * 0.5;
        let inset = r * (1. - angle.sin());
        for col in 0..=COLS {
            let x = col as f32 / COLS as f32;
            let at = rect.min + Vec2::new(inset + x * (rect.width() - 2. * inset), rect.height() * y);
            let sheen = (1. - y).powi(3) * 0.12 + ((1. - x) * (1. - y)).powi(2) * 0.14;
            let lift = if primary { 0.045 } else { 0. };
            mesh.colored_vertex(at, base.lerp_to_gamma(shine, sheen + lift));
            if row > 0 && col > 0 {
                let b = row * (COLS + 1) + col;
                let a = b - COLS - 1;
                mesh.indices.extend_from_slice(&[a - 1, a, b - 1, a, b, b - 1]);
            }
        }
    }
    p.add(Shape::mesh(mesh));
    let edge = Color32::from_white_alpha(if primary { 106 } else { 78 }).lerp_to_gamma(tint, focus * 0.75);
    let width = (rect.height() / 52.).max(0.8) * (1. + focus * 0.55);
    p.rect_stroke(rect, r, eframe::egui::Stroke::new(width, edge), eframe::egui::StrokeKind::Inside);
}

pub(super) fn icon_button(p: &Painter, bounds: Rect, tint: Color32, selected: bool, alpha: f32) {
    let mut glass = p.clone();
    glass.multiply_opacity(alpha);
    smoked_button(&glass, bounds, selected, if selected { 0.8 } else { 0.45 }, tint);
}

#[test]
fn smoked_button_lighting_stays_inside_the_control() {
    let ctx = eframe::egui::Context::default();
    let button = Rect::from_min_size(Pos2::new(50., 30.), Vec2::new(160., 36.));
    let out = ctx.run_ui(Default::default(), |ui| {
        smoked_button(ui.painter(), button, true, 1., Color32::WHITE);
    });
    let mut found = false;
    for shape in out.shapes {
        if let Shape::Mesh(m) = shape.shape {
            assert!(m.is_valid());
            assert!(button.expand(0.01).contains_rect(m.calc_bounds()));
            found = true;
        }
    }
    assert!(found);
}

// The wide home dock retains its original light and floor reflections.
pub(super) fn glass(p: &Painter, dock: Rect, accent: Option<Color32>) {
    // Match the neutral settings glass until the current song supplies a tint.
    let tint = crate::settings_accent(accent);
    let r = dock.height() * 0.5;
    let s = dock.height() / 88.;
    let rim = tint.lerp_to_gamma(Color32::WHITE, 0.67);
    // The eight shadow layers also overlap the translucent glass.
    for i in 1..=8 {
        let blur = i as f32 * 2. * s;
        p.rect_filled(dock.translate(Vec2::Y * 9. * s).expand(blur), r + blur,
            Color32::from_black_alpha(12));
    }
    let body = accent.map_or(CHARCOAL, |c| CHARCOAL.lerp_to_gamma(c, 0.043));
    p.rect_filled(dock, r, body.gamma_multiply(0.68));
    // A brighter upper lip and a softly lit inner edge follow both end caps.
    crate::carousel::oxide::sheen(p, dock, r, rim.gamma_multiply(0.07), Color32::TRANSPARENT);
    let mut mesh = Mesh::default();
    halo(&mut mesh, dock, &[
        (-20. * s, Color32::TRANSPARENT),
        (-9. * s, rim.gamma_multiply(0.026)),
        (-4. * s, rim.gamma_multiply(0.075)),
        (-1.6 * s, rim.gamma_multiply(0.145)),
        (-0.8 * s, rim.gamma_multiply(0.56)),
        (0.25 * s, rim.gamma_multiply(0.32)),
        (1. * s, Color32::TRANSPARENT),
    ]);
    reflections(&mut mesh, dock, r, s, tint, true);
    p.add(Shape::mesh(mesh));
}

// Keep the highlights on the straight part of a capsule. A short toggle
// needs narrower reflections than the wide home dock, even at the same height.
fn reflections(mesh: &mut Mesh, rect: Rect, radius: f32, s: f32, tint: Color32, floor: bool) {
    let rim = tint.lerp_to_gamma(Color32::WHITE, 0.67);
    let span = (rect.width() - 2. * radius).max(0.);
    let offset = (rect.width() * 0.31).min(span * 0.34);
    let sx = s.min((rect.width() * 0.5 - offset) / 176.);
    for sign in [-1., 1.] {
        if sign > 0. && offset < 1. { break; }
        let x = rect.center().x + sign * offset;
        if floor {
            light(mesh, Pos2::new(x, rect.bottom() + 21. * s),
                Vec2::new(116. * sx, 17. * s), tint.gamma_multiply(0.27));
            light(mesh, Pos2::new(x, rect.bottom() - 13. * s),
                Vec2::new(168. * sx, 34. * s), tint.gamma_multiply(0.08));
        }
        for y in [rect.top() + 0.7 * s, rect.bottom() - 0.7 * s] {
            let at = Pos2::new(x, y);
            light(mesh, at, Vec2::new(176. * sx, 7. * s), tint.gamma_multiply(0.62));
            light(mesh, at, Vec2::new(156. * sx, 2.1 * s), rim);
            light(mesh, at, Vec2::new(49. * sx, 1.55 * s), Color32::WHITE);
        }
    }
}

/// Highlight a rectangular selection without painting glass over its artwork.
pub(super) fn frame(p: &Painter, rect: Rect, radius: f32, scale: f32, amount: f32) {
    let mut p = p.clone();
    p.multiply_opacity(amount);
    let tint = crate::settings_accent(crate::song_tint(p.ctx()));
    let rim = tint.lerp_to_gamma(Color32::WHITE, 0.67);
    for (width, weight) in [(12., 0.035), (6., 0.075), (3., 0.13), (1.5, 0.8)] {
        p.rect_stroke(rect, radius, eframe::egui::Stroke::new(
            (width * scale).max(1.), rim.gamma_multiply(weight)), eframe::egui::StrokeKind::Middle);
    }
    let mut mesh = Mesh::default();
    reflections(&mut mesh, rect, radius, scale, tint, false);
    p.add(Shape::mesh(mesh));
}

pub(super) fn focused_row(p: &Painter, rect: Rect, radius: f32, scale: f32, amount: f32) {
    let tint = crate::settings_accent(crate::song_tint(p.ctx()));
    p.rect_filled(rect, radius, PANEL.gamma_multiply(amount));
    crate::carousel::oxide::sheen(p, rect, radius, tint.gamma_multiply(0.12 * amount),
        tint.gamma_multiply(0.025 * amount));
    frame(p, rect, radius, scale, amount);
}

pub(super) fn selection(p: &Painter, hit: Rect, tint: Color32, amount: f32) {
    let mut mesh = Mesh::default();
    light(&mut mesh, hit.center(), hit.size() * 0.48, tint.gamma_multiply(0.27 * amount));
    for y in [hit.top(), hit.bottom()] {
        light(&mut mesh, Pos2::new(hit.center().x, y), hit.size() * Vec2::new(0.39, 0.045),
            tint.gamma_multiply(0.85 * amount));
    }
    p.add(Shape::mesh(mesh));
}

pub(super) fn play_glow(p: &Painter, button: Rect, tint: Color32) {
    let d = button.height();
    // Match the exact outline radius used by transport::icon_play.
    let ring = Rect::from_center_size(button.center(), Vec2::splat(d * 0.92));
    let mut mesh = Mesh::default();
    halo(&mut mesh, ring, &[
        (-0.26 * d, Color32::TRANSPARENT),
        (-0.13 * d, tint.gamma_multiply(0.05)),
        (-0.07 * d, tint.gamma_multiply(0.20)),
        (0., tint.gamma_multiply(0.85)),
        (0.07 * d, tint.gamma_multiply(0.31)),
        (0.14 * d, tint.gamma_multiply(0.11)),
        (0.23 * d, tint.gamma_multiply(0.03)),
        (0.32 * d, Color32::TRANSPARENT),
    ]);
    p.add(Shape::mesh(mesh));
}
