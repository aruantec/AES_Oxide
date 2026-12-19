//! Glass and reflected light for the main view only.
use eframe::egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Vec2};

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
    let charcoal = Color32::from_rgb(14, 15, 19);
    let body = accent.map_or(charcoal, |c| charcoal.lerp_to_gamma(c, 0.043));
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
    for t in [0.19, 0.81] {
        let x = dock.left() + t * dock.width();
        light(&mut mesh, Pos2::new(x, dock.bottom() + 21. * s),
            Vec2::new(116., 17.) * s, tint.gamma_multiply(0.27));
        light(&mut mesh, Pos2::new(x, dock.bottom() - 13. * s),
            Vec2::new(168., 34.) * s, tint.gamma_multiply(0.08));
        for y in [dock.top() + 0.7 * s, dock.bottom() - 0.7 * s] {
            let at = Pos2::new(x, y);
            light(&mut mesh, at, Vec2::new(176., 7.) * s, tint.gamma_multiply(0.62));
            light(&mut mesh, at, Vec2::new(156., 2.1) * s, rim);
            light(&mut mesh, at, Vec2::new(49., 1.55) * s, Color32::WHITE);
        }
    }
    p.add(Shape::mesh(mesh));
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
