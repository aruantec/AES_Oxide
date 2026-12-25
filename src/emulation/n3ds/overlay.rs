//! The secondary LCD is a separate texture so scaling and fading it do
//! not require another game frame or a change to the main shader input.

use std::sync::{Arc, Mutex};

use eframe::egui::{self, Color32, ColorImage, Pos2, Rect, TextureHandle, TextureOptions, Vec2};
use crate::settings::{OverlayCorner, ThreeDsOverlay};
use super::Layout;

pub(super) type Inbox = Arc<Mutex<Option<(bool, ColorImage)>>>;

/// Convert on the publisher thread. The 3DS LCD is opaque even when a
/// title leaves the source alpha byte clear. Apply opacity only at draw time.
pub(super) fn publish(inset: &Inbox, top: &[u32], bottom: &[u32], k: usize, swapped: bool) {
    let (src, w) = if swapped { (top, 400 * k) } else { (bottom, 320 * k) };
    let h = 240 * k;
    if src.len() != w * h || src.is_empty() { return; }
    let pixels = src.iter().map(|p| Color32::from_rgb(*p as u8, (p >> 8) as u8, (p >> 16) as u8)).collect();
    let image = ColorImage::new([w, h], pixels);
    *inset.lock().unwrap_or_else(|p| p.into_inner()) = Some((swapped, image));
}

/// Width and opacity of the second screen, 0 to 1, at rest or enlarged.
pub(crate) fn measures(cfg: ThreeDsOverlay, large: bool) -> (f32, f32) {
    // A useful enlargement even when the resting size was set near its maximum.
    let width = cfg.width.clamp(12, 45) as f32;
    let opacity = cfg.opacity.clamp(10, 100) as f32;
    (
        if large { (width * 1.5).clamp(32., 65.) } else { width } / 100.,
        if large { opacity.max(95.) } else { opacity } / 100.,
    )
}

#[derive(Clone, Copy, PartialEq)]
struct View {
    width: f32,
    opacity: f32,
    anchor: Vec2,
}

impl View {
    fn new(cfg: ThreeDsOverlay, large: bool) -> Self {
        use OverlayCorner::*;
        let anchor = match cfg.corner {
            TopLeft => Vec2::ZERO,
            TopRight => Vec2::X,
            BottomLeft => Vec2::Y,
            BottomRight => Vec2::splat(1.),
        };
        let (width, opacity) = measures(cfg, large);
        Self { width, opacity, anchor }
    }

    fn interpolate(self, to: Self, t: f32) -> Self {
        Self {
            width: self.width + (to.width - self.width) * t,
            opacity: self.opacity + (to.opacity - self.opacity) * t,
            anchor: self.anchor + (to.anchor - self.anchor) * t,
        }
    }

    fn placement(self, dest: Rect, swapped: bool) -> Placement {
        let bounds = dest.shrink(dest.width().min(dest.height()) * 0.026);
        let ratio = if swapped { 400. / 240. } else { 320. / 240. };
        let w = (dest.width() * self.width).min(bounds.height() * ratio);
        let size = Vec2::new(w, w / ratio);
        let rect = Rect::from_min_size(bounds.min + self.anchor * (bounds.size() - size), size);
        Placement { rect, radius: (w * 0.08).round().min(255.) as u8 }
    }
}

#[derive(Clone, Copy)]
struct Placement {
    rect: Rect,
    radius: u8,
}

impl Placement {
    fn contains(self, point: Pos2) -> bool {
        let r = f32::from(self.radius);
        self.rect.contains(point) && self.rect.shrink(r).distance_sq_to_pos(point) <= r * r
    }
}

struct Transition {
    from: View,
    target: View,
    elapsed: f32,
}

impl Transition {
    fn current(&self) -> View {
        self.from.interpolate(self.target, crate::ease_in_out_cubic(self.elapsed))
    }

    fn step(&mut self, target: View, dt: f32) -> View {
        if self.target != target {
            self.from = self.current();
            self.target = target;
            self.elapsed = 0.;
        }
        self.elapsed = (self.elapsed + dt / 0.20).min(1.);
        self.current()
    }
}

#[derive(Default)]
pub(crate) struct Overlay {
    pub(super) inset: Inbox,
    texture: Option<(bool, TextureHandle)>,
    transition: Option<Transition>,
    visible: Option<Placement>,
    enlarged: bool,
    r3_down: bool,
}

impl Overlay {
    pub(crate) fn toggle(&mut self) {
        self.enlarged = !self.enlarged;
    }

    pub(crate) fn enlarged(&self) -> bool { self.enlarged }

    pub(crate) fn gamepad(&mut self, enabled: bool, buttons: u16) -> bool {
        let pressed = buttons & aruanps2::pad::BTN_R3 != 0;
        let toggle = enabled && pressed && !self.r3_down;
        self.r3_down = pressed;
        if toggle { self.toggle(); }
        toggle
    }

    pub(crate) fn paint(&mut self, painter: &egui::Painter, dest: Rect, layout: (Layout, bool),
                        cfg: ThreeDsOverlay, alpha: f32) {
        self.visible = None;
        let (mode, swapped) = layout;
        if mode != Layout::Overlay {
            if self.texture.take().is_some() || self.transition.is_some() {
                self.inset.lock().unwrap_or_else(|p| p.into_inner()).take();
            }
            self.transition = None;
            self.enlarged = false;
            return;
        }
        if !dest.is_positive() { return; }
        let ctx = painter.ctx();
        let image = self.inset.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some((sw, image)) = image && sw == swapped {
            if let Some((side, texture)) = &mut self.texture {
                if texture.size() == image.size {
                    texture.set_partial([0, 0], image, TextureOptions::LINEAR);
                } else {
                    texture.set(image, TextureOptions::LINEAR);
                }
                *side = swapped;
            } else {
                self.texture = Some((swapped, ctx.load_texture("3ds-inset", image, TextureOptions::LINEAR)));
            }
        }
        let Some((side, texture)) = &self.texture else { return };
        if *side != swapped { return; }

        let target = View::new(cfg, self.enlarged);
        let anim = self.transition.get_or_insert(Transition {
            from: View { opacity: 0., ..target }, target, elapsed: 0.,
        });
        let view = anim.step(target, ctx.input(|i| i.stable_dt).min(0.05));
        if anim.elapsed < 1. { ctx.request_repaint(); }
        let place = view.placement(dest, swapped);
        self.visible = Some(place);
        let tint = Color32::WHITE.gamma_multiply(alpha * view.opacity);
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.));
        let p = painter.with_clip_rect(dest);
        p.add(egui::epaint::RectShape::filled(place.rect, place.radius, tint).with_texture(texture.id(), uv));
        p.rect_stroke(place.rect, place.radius, egui::Stroke::new(1., tint.gamma_multiply(0.48)),
            egui::StrokeKind::Inside);
    }

    /// The stylus follows the exact drawn rectangle, including during a
    /// transition. A swapped top screen shields the touch layer below it.
    pub(crate) fn touch_at(&self, layout: (Layout, bool), map: (Rect, Rect), p: Pos2) -> Option<(u16, u16)> {
        if layout.0 == Layout::Overlay && let Some(place) = self.visible && place.contains(p) {
            if layout.1 { return None; }
            let uv = (p - place.rect.min) / place.rect.size();
            return Some((((uv.x * 320.) as u16).min(319), ((uv.y * 240.) as u16).min(239)));
        }
        super::super::n3ds_touch_at(layout, map, p)
    }
}

pub(crate) fn controls(ui: &mut egui::Ui, cfg: &mut ThreeDsOverlay, overlay: &mut Overlay) -> bool {
    use OverlayCorner::*;
    let before = *cfg;
    let size = ui.add(egui::Slider::new(&mut cfg.width, 12..=45).suffix("%").text("Size"));
    let opacity = ui.add(egui::Slider::new(&mut cfg.opacity, 10..=100).suffix("%").text("Opacity"));
    // The sliders edit the resting view. Follow a drag directly instead
    // of restarting the 200 ms enlargement animation on each mouse move.
    let dragging = size.dragged() || opacity.dragged();
    if *cfg != before {
        overlay.enlarged = false;
        if dragging {
            let target = View::new(*cfg, false);
            overlay.transition = Some(Transition { from: target, target, elapsed: 1. });
            ui.ctx().request_repaint();
        }
    }
    ui.label("Corner");
    for pair in [[(TopLeft, "Top left"), (TopRight, "Top right")],
                 [(BottomLeft, "Bottom left"), (BottomRight, "Bottom right")]] {
        ui.horizontal(|ui| {
            for (value, label) in pair {
                ui.selectable_value(&mut cfg.corner, value, label);
            }
        });
    }
    // AES writes the complete settings file when a change is committed.
    size.drag_stopped() || opacity.drag_stopped() || (!dragging && *cfg != before)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Session, pack_layout};
    use crate::settings::{Emulation, OverlayCorner::*};

    fn viewport() -> Rect {
        Rect::from_min_size(Pos2::new(30., 80.), Vec2::new(1600., 1000.))
    }

    #[test]
    fn overlay_settings_keep_old_indices_and_persist_choices() {
        let mut cfg: Emulation = serde_json::from_str(r#"{"ThreeDsLayout":130}"#).unwrap();
        assert_eq!(cfg.three_ds_layout, pack_layout(Layout::Large, true));
        assert_eq!(cfg.three_ds_overlay, ThreeDsOverlay::default());
        cfg.three_ds_layout = pack_layout(Layout::Overlay, true);
        cfg.three_ds_overlay = ThreeDsOverlay { width: 21, opacity: 48, corner: TopLeft };
        let saved: Emulation = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(saved.three_ds_overlay, cfg.three_ds_overlay);
        assert_eq!(saved.three_ds_layout, 132);
    }

    #[test]
    fn r3_toggles_once_per_press_and_ignores_held_input_from_menus() {
        let mut overlay = Overlay::default();
        let r3 = aruanps2::pad::BTN_R3;
        assert!(!overlay.gamepad(false, r3));
        assert!(!overlay.gamepad(true, r3));
        overlay.gamepad(true, 0);
        assert!(overlay.gamepad(true, r3));
        assert!(!overlay.gamepad(true, r3));
        assert!(overlay.enlarged());
        overlay.gamepad(true, 0);
        assert!(overlay.gamepad(true, r3));
        assert!(!overlay.enlarged());
    }

    #[test]
    fn slider_previews_during_drag_and_saves_on_release() {
        use egui::{Event, Modifiers, PointerButton};
        let ctx = egui::Context::default();
        let mut overlay = Overlay::default();
        overlay.toggle();
        let mut cfg = ThreeDsOverlay::default();
        let mut draw = |events| {
            let mut start = Pos2::ZERO;
            let mut commit = false;
            let _ = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                ui.spacing_mut().slider_width = 140.;
                start = ui.next_widget_position() + Vec2::new(28., 9.);
                commit |= controls(ui, &mut cfg, &mut overlay);
            });
            (start, cfg.width, commit, overlay.enlarged())
        };
        let button = |pos, pressed| Event::PointerButton {
            pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE,
        };
        let start = draw(vec![]).0;
        draw(vec![Event::PointerMoved(start)]);
        draw(vec![button(start, true)]);
        let end = start + Vec2::new(73., 0.);
        let (_, width, commit, enlarged) = draw(vec![Event::PointerMoved(end)]);
        assert!(width > 30 && !commit && !enlarged);
        assert!(draw(vec![button(end, false)]).2);
        assert!(!draw(vec![]).2);
    }

    #[test]
    fn rounded_touch_bounds_track_moving_and_swapped_screens() {
        let dest = viewport();
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.));
        let map = (dest, uv);
        let mut overlay = Overlay::default();
        let start = View::new(ThreeDsOverlay::default(), false);
        assert_eq!((start.width, start.opacity), (0.18, 0.35));
        for corner in [TopLeft, TopRight, BottomLeft, BottomRight] {
            let end = View::new(ThreeDsOverlay { corner, ..Default::default() }, true);
            assert_eq!((end.width, end.opacity), (0.32, 0.95));
            let mut transition = Transition { from: start, target: start, elapsed: 1. };
            for dt in [0., 0.1, 0.1] {
                let v = transition.step(end, dt);
                let place = v.placement(dest, false);
                overlay.visible = Some(place);
                let at = |p| overlay.touch_at((Layout::Overlay, false), map, p);
                assert!(dest.contains_rect(place.rect));
                assert!((place.rect.aspect_ratio() - 4. / 3.).abs() < 0.001);
                assert_eq!(at(place.rect.min), None);
                let (x, y) = at(place.rect.center()).unwrap();
                assert!(x.abs_diff(160) <= 1 && y.abs_diff(120) <= 1);
                assert_eq!(at(place.rect.right_center()).unwrap().0, 319);
            }
            assert!((transition.current().width - 0.32).abs() < 0.001);
            let top = end.placement(dest, true);
            assert!((top.rect.aspect_ratio() - 5. / 3.).abs() < 0.001);
            overlay.visible = Some(top);
            assert_eq!(overlay.touch_at((Layout::Overlay, true), map, top.rect.center()), None);
            assert_eq!(overlay.touch_at((Layout::Overlay, true), map, dest.center()), Some((160, 120)));
        }
    }

    #[test]
    fn inset_uses_second_lcd_and_paints_a_rounded_gpu_texture() {
        let screens = aruannex::n3ds::gpu::Screens {
            top: vec![0x000000ff; 400*240], bottom: vec![0x00ff0000; 320*240], scale: 1,
        };
        let ctx = egui::Context::default();
        let mut overlay = Overlay::default();
        let target = View::new(ThreeDsOverlay::default(), false);
        overlay.transition = Some(Transition { from: target, target, elapsed: 1. });
        for (swapped, width, color) in [(false, 320, Color32::BLUE), (true, 400, Color32::RED)] {
            publish(&overlay.inset, &screens.top, &screens.bottom, screens.scale as usize, swapped);
            let out = ctx.run_ui(Default::default(), |ui| {
                overlay.paint(ui.painter(), viewport(), (Layout::Overlay, swapped), Default::default(), 1.);
            });
            let id = overlay.texture.as_ref().unwrap().1.id();
            let delta = &out.textures_delta.set[&id][0];
            let egui::ImageData::Color(image) = &delta.image;
            assert_eq!(image.size, [width, 240]);
            assert_eq!(image.pixels[0], color);
            let meshes = ctx.tessellate(out.shapes, out.pixels_per_point);
            assert!(meshes.iter().any(|m| matches!(&m.primitive, egui::epaint::Primitive::Mesh(mesh)
                if mesh.texture_id == id && mesh.vertices.len() > 8)));
        }
    }

    #[test]
    #[ignore = "set AES_3DS_GAME to a local 3DS game"]
    fn overlay_live_screen_switch() {
        let game = std::path::PathBuf::from(std::env::var_os("AES_3DS_GAME").unwrap());
        let _gpu_guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();
        let s = Session::start(&game, pack_layout(Layout::Overlay, false)).unwrap();
        s.set_upscale(1);
        s.set_turbo(true);
        for (layout, sw, size, secondary) in [
            (Layout::Overlay, false, (400, 240), Some([320, 240])),
            (Layout::Overlay, true, (320, 240), Some([400, 240])),
            (Layout::Default, false, (400, 480), None),
            (Layout::Overlay, false, (400, 240), Some([320, 240])),
        ] {
            s.set_layout(layout, sw);
            let start = std::time::Instant::now();
            loop {
                assert!(start.elapsed().as_secs() < 60, "timeout waiting for {layout:?}");
                std::thread::sleep(std::time::Duration::from_millis(25));
                let frame = s.frames().lock().unwrap();
                if (frame.w, frame.h) != size || frame.seq < 150 { continue; }
                let lit = frame.rgba.chunks_exact(4).filter(|p| p[0].max(p[1]).max(p[2]) > 50).count();
                if lit < 2000 { continue; }
                if let Some(expected) = secondary {
                    let lock = s.overlay.inset.lock().unwrap();
                    let Some((side, image)) = lock.as_ref() else {continue};
                    if *side != sw || image.size != expected {continue;}
                    if image.pixels.iter().filter(|p| p.r().max(p.g()).max(p.b()) > 50).count() < 2000 {continue;}
                }
                println!("{layout:?} swap={sw} main={size:?} inset={secondary:?} GPU={} seq={}", s.gpu_active(), frame.seq);
                break;
            }
        }
    }
}
