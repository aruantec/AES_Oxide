//! Live comparison is local to the game session. Nothing in RenderOpts changes.
use eframe::egui::{self, Color32, CursorIcon, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Vec2};
use super::cap_shader::{CapCallback, CaptureShader};

#[derive(Default)]
pub(super) struct Comparison {
    // None means disabled. A fraction survives DPI, aspect and fullscreen changes.
    cut: Option<f32>,
    ready: bool,
    textures: bool,
}

impl Comparison {
    pub fn enabled(&self) -> bool { self.cut.is_some() }

    pub fn textures(&mut self, on: bool) -> Option<f32> {
        if self.textures != on {
            self.cut = on.then_some(0.5);
            self.textures = on;
        }
        if on {
            self.ready = true;
            Some(*self.cut.get_or_insert(0.5))
        } else {
            None
        }
    }

    pub fn menu(&mut self, ui: &mut egui::Ui) {
        if self.textures { return; }
        let mut on = self.enabled();
        if ui.add_enabled(self.ready, egui::Checkbox::new(&mut on, "Compare Shader"))
            .on_disabled_hover_text("Select an active display shader first.")
            .on_hover_text("Drag to compare. Double-click to center the divider.")
            .changed()
        {
            self.cut = on.then_some(0.5);
            ui.close();
        }
    }

    // The existing capture response owns clicks and its context menu. Never
    // register a second layer over it that could absorb right-clicks.
    pub fn capture(&mut self, ui: &mut egui::Ui, rect: Rect, id: &'static str,
                   image: Option<Rect>, interactive: bool) -> Option<egui::Response> {
        self.ready = false;
        if !interactive { return None; }
        let sense = if self.enabled() { Sense::click_and_drag() } else { Sense::click() };
        let response = ui.interact(rect, ui.scope_id().with(id), sense);
        if let (Some(cut), Some(image)) = (&mut self.cut, image.filter(|r| r.is_positive())) {
            if response.hovered() || response.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            }
            if response.double_clicked() {
                *cut = 0.5;
            } else if (response.clicked() || response.dragged_by(egui::PointerButton::Primary))
                && let Some(p) = response.interact_pointer_pos()
            {
                *cut = ((p.x - image.left()) / image.width()).clamp(0., 1.);
            }
        }
        Some(response)
    }

    pub fn bind(&mut self, cs: &mut CaptureShader, cb: &mut CapCallback, name: &str) {
        self.ready = cs.compare(cb, name, self.cut);
    }

    pub fn finish(&mut self, painter: &egui::Painter, image: Option<Rect>,
                  render: &crate::settings::RenderOpts, scale: f32, alpha: f32) {
        if !self.ready {
            self.cut = None;
            return;
        }
        let (Some(cut), Some(rect)) = (self.cut, image.filter(|r| r.is_positive())) else { return };
        let tint = border_tint(render.tint, crate::carousel::oxide::highlight(painter.ctx()));
        let p = painter.with_clip_rect(rect);
        let x = rect.left() + rect.width() * cut;
        let s = scale.min(rect.height() / 64.).min(rect.width() / 64.);
        let center = Pos2::new(x, rect.center().y);
        let dark = Color32::from_black_alpha(165).gamma_multiply(alpha);
        let ice = tint.gamma_multiply(alpha);
        let rail = [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())];
        p.line_segment(rail, Stroke::new(3.5 * s, dark));
        p.line_segment(rail, Stroke::new(1.6 * s, ice));

        // Four rounded tips around a smoked-glass center, with a matching halo.
        let diamond = |radius: f32| {
            let mut points = Vec::with_capacity(24);
            for (dx, dy, start) in [(0., -1., -135.), (1., 0., -45.),
                                    (0., 1., 45.), (-1., 0., 135.)] {
                let origin = center + Vec2::new(dx, dy) * ((radius - 7.) * s);
                for step in 0..=5 {
                    let a = (start + step as f32 * 18.).to_radians();
                    points.push(origin + Vec2::angled(a) * (7. * s));
                }
            }
            points
        };
        p.add(Shape::convex_polygon(diamond(25.), dark, Stroke::NONE));
        p.add(Shape::convex_polygon(diamond(23.), ice.gamma_multiply(0.22), Stroke::NONE));
        let fill = Color32::from_rgb(12, 16, 25).lerp_to_gamma(tint, 0.10).gamma_multiply(alpha);
        p.add(Shape::convex_polygon(diamond(20.), fill, Stroke::new(2.2 * s, ice)));
        for sign in [-1., 1.] {
            let arrow = [(3., -5.), (8., 0.), (3., 5.)].map(|(dx,dy)|
                center + Vec2::new(dx * sign, dy) * s);
            p.add(Shape::line(arrow.to_vec(), Stroke::new(2. * s,
                tint.lerp_to_gamma(Color32::WHITE, 0.75).gamma_multiply(alpha))));
        }

        let right = if self.textures { "HD textures".to_owned() } else { render.shader.replace('_', " ") };
        for (left, text) in [(true, "Original".to_owned()), (false, right)] {
            let label = p.layout_no_wrap(text, FontId::proportional(14. * s), Color32::WHITE);
            let size = label.size() + Vec2::new(24., 14.) * s;
            let margin = 16. * s;
            let start = if left { rect.left() + margin } else { rect.right() - margin - size.x };
            let b = Rect::from_min_size(Pos2::new(start, rect.top() + margin), size);
            if (left && b.right() + margin > x) || (!left && b.left() - margin < x)
                || b.bottom() > center.y - 24. * s { continue; }
            p.rect_filled(b, 8. * s, Color32::from_rgba_unmultiplied(10, 15, 23, 222).gamma_multiply(alpha));
            p.rect_stroke(b, 8. * s, Stroke::new(s, ice.gamma_multiply(0.78)), StrokeKind::Inside);
            p.galley_with_override_text_color(b.center() - label.size() * 0.5, label, Color32::WHITE.gamma_multiply(alpha));
        }
    }
}

fn border_tint(tint: [u8; 3], accent: Color32) -> Color32 {
    if tint == [255; 3] { accent } else { Color32::from_rgb(tint[0], tint[1], tint[2]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn divider_tracks_render_tint_and_theme() {
        let accent = Color32::from_rgb(25, 166, 212);
        assert_eq!(border_tint([255; 3], accent), accent);
        assert_eq!(border_tint([212, 53, 95], accent), Color32::from_rgb(212, 53, 95));
    }

    #[test]
    fn divider_drag_uses_picture_insets_and_stops_without_a_shader() {
        use egui::{Event, PointerButton, RawInput};
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900., 500.));
        let pic = screen.shrink2(Vec2::new(150., 25.));
        let mut state = Comparison { cut: Some(0.5), ready: true, ..Default::default() };
        let mut frame = |events, present| {
            let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                state.capture(ui, screen, "test", Some(pic), true);
                state.ready = present;
                state.finish(ui.painter(), Some(pic), &Default::default(), 1., 1.);
            });
            out.textures_delta.clear();
            state.cut
        };
        let pos = pic.center();
        let press = Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Default::default() };
        frame(vec![], true);
        frame(vec![Event::PointerMoved(pos), press], true);
        assert_eq!(frame(vec![Event::PointerMoved(Pos2::new(600., 250.))], true), Some(0.75));
        assert_eq!(frame(vec![Event::PointerMoved(Pos2::new(820., 250.))], true), Some(1.));
        assert_eq!(frame(vec![], false), None);
    }

    #[test]
    fn texture_split_is_independent_of_the_display_shader() {
        let mut state = Comparison::default();
        assert_eq!(state.textures(true), Some(0.5));
        state.cut = Some(0.78);
        assert_eq!(state.textures(true), Some(0.78));
        assert_eq!(state.textures(false), None);
        assert!(!state.enabled());
        state.cut = Some(0.2);
        assert_eq!(state.textures(false), None);
        assert_eq!(state.cut, Some(0.2));
    }
}

