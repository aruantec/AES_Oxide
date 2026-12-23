//! About is a temporary view. Assets, pipelines and the clip decoder are
//! created on demand and released on exit. Nothing is extracted to disk.
use eframe::{
    egui::{self, *},
    egui_wgpu::RenderState,
};
use std::time::Instant;

macro_rules! asset {
    ($file:literal) => {
        include_bytes!(concat!("../../assets/about/", $file))
    };
}
mod gpu;
mod media;
pub(crate) use media::Sound;

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    About,
    Updates,
}

pub fn menu(ui: &mut Ui, s: f32, available: bool) -> Option<Action> {
    let (r, response) = ui.allocate_exact_size(vec2(35., 30.) * s, Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let popup = Popup::menu(&response)
        .align(egui::emath::RectAlign::BOTTOM)
        .gap(16. * s)
        .layout(Layout::top_down(Align::Min))
        .frame(
            Frame::new()
                .fill(Color32::from_rgba_unmultiplied(14, 14, 17, 249))
                .stroke(Stroke::new(s, Color32::from_gray(79)))
                .corner_radius(15. * s)
                .inner_margin(8. * s),
        );
    let active = response.hovered() || popup.is_open();
    let highlight = |p: &Painter, r: Rect| {
        p.rect_filled(r, 9. * s, Color32::from_rgba_unmultiplied(199, 131, 38, 39));
        p.rect_stroke(
            r,
            9. * s,
            Stroke::new(1.3 * s, Color32::from_rgb(146, 105, 50)),
            StrokeKind::Inside,
        );
    };
    if active {
        highlight(ui.painter(), r);
    }
    for i in -1..=1 {
        ui.painter().circle_filled(
            r.center() + vec2(8. * i as f32 * s, 0.),
            2. * s,
            if active {
                Color32::WHITE
            } else {
                Color32::LIGHT_GRAY
            },
        );
    }
    let mut result = None;
    popup.show(|ui| {
        ui.spacing_mut().item_spacing.y = 2. * s;
        for (action, label) in [
            (Action::About, "About"),
            (Action::Updates, "Check for Updates"),
        ] {
            let enabled = action != Action::About || available;
            let (rect, resp) = ui.allocate_exact_size(
                vec2(252., 52.) * s,
                if enabled {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            let p = ui.painter();
            if enabled && (resp.hovered() || resp.has_focus()) {
                highlight(p, rect);
            }
            let color = if enabled {
                Color32::WHITE
            } else {
                Color32::GRAY
            };
            let c = rect.left_center() + vec2(35. * s, 0.);
            let stroke = Stroke::new(1.8 * s, color);
            if action == Action::About {
                p.circle_stroke(c, 13. * s, stroke);
                p.circle_filled(c - vec2(0., 6. * s), 1.6 * s, color);
                p.line_segment(
                    [c - vec2(0., 2. * s), c + vec2(0., 7. * s)],
                    Stroke::new(2.6 * s, color),
                );
            } else {
                for sign in [-1., 1.] {
                    let point = |a: f32| c + Vec2::angled(a) * (12. * s * sign);
                    p.add(Shape::line(
                        (0..=20).map(|i| point(-1.3 + i as f32 * 0.135)).collect(),
                        stroke,
                    ));
                    let tip = point(1.4);
                    p.add(Shape::line(
                        vec![
                            tip + vec2(3., -6.) * s * sign,
                            tip,
                            tip + vec2(6., 3.) * s * sign,
                        ],
                        stroke,
                    ));
                }
            }
            p.text(
                c + vec2(40. * s, 0.),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(17. * s),
                color,
            );
            if !enabled {
                resp.on_hover_text("Close the running game to play the credits.");
            } else if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                result = Some(action);
                ui.close();
            }
        }
    });
    result
}

struct Quality {
    level: usize,
    frames: u32,
    elapsed: f32,
    fast: u32,
}
impl Quality {
    fn sample(&mut self, dt: f32) -> bool {
        if dt <= 0. {
            return false;
        }
        self.frames += 1;
        self.elapsed += dt.min(0.35);
        if self.elapsed < 0.85 {
            return false;
        }
        let fps = self.frames as f32 / self.elapsed;
        self.frames = 0;
        self.elapsed = 0.;
        let old = self.level;
        self.fast = if fps > 57. { self.fast + 1 } else { 0 };
        if fps < 50. {
            self.level = self.level.saturating_sub(if fps < 30. { 2 } else { 1 });
        } else if self.fast >= 5 {
            self.level = (self.level + 1).min(3);
            self.fast = 0;
        }
        old != self.level
    }
}

pub struct Show {
    rs: RenderState,
    loading: std::sync::mpsc::Receiver<gpu::Scene>,
    loading_since: Instant,
    ready: Option<(gpu::Scene, TextureId, Instant)>,
    sound: Option<(Sound, u32)>,
    movies: Option<media::Movies>,
    quality: Quality,
    width: u32,
    previous: f32,
    stalled: f32,
    fallback: bool,
    pub closing: bool,
}

fn display_width(ui: &Ui, content: Rect) -> u32 {
    let width = content.width().min(content.height() * 1620. / 1028.) * ui.ctx().pixels_per_point();
    ((width / 96.).ceil() as u32).clamp(6, 20) * 96
}

// The outgoing fade begins on selection. Scene opacity has a separate
// clock so a fast launch overlaps the fades and a slow one waits on black.
const FADE_SECONDS: f32 = 0.4;
const SPINNER_DELAY: f32 = 0.6;

fn fade_in(elapsed: f32) -> f32 {
    crate::ease((elapsed / FADE_SECONDS).clamp(0., 1.))
}

impl Show {
    pub fn start(
        rs: RenderState,
        ui: &Ui,
        content: Rect,
        player: Option<&crate::audio::AudioPlayer>,
    ) -> Self {
        let width = display_width(ui, content);
        let level = match rs.adapter.get_info().device_type {
            wgpu::DeviceType::DiscreteGpu => 3,
            wgpu::DeviceType::Cpu => 0,
            _ => 1,
        };
        let (tx, loading) = std::sync::mpsc::channel();
        let d = rs.device.clone();
        let q = rs.queue.clone();
        std::thread::spawn(move || {
            let _ = tx.send(gpu::Scene::new(&d, &q, level, width));
        });
        Self {
            rs,
            loading,
            loading_since: Instant::now(),
            ready: None,
            sound: player.map(|p| (p.about_sound(), p.output_rate())),
            movies: None,
            quality: Quality {
                level,
                frames: 0,
                elapsed: 0.,
                fast: 0,
            },
            width,
            previous: 0.,
            stalled: 0.,
            fallback: false,
            closing: false,
        }
    }

    pub fn begin_frame(&mut self, ui: &Ui) -> f32 {
        ui.ctx().request_repaint();
        if !Popup::is_any_open(ui.ctx())
            && ui.input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::Escape)
                    || i.consume_key(Modifiers::NONE, Key::Backspace)
            })
        {
            self.closing = true;
            return 0.;
        }
        fade_in(self.loading_since.elapsed().as_secs_f32())
    }

    pub fn draw(&mut self, ui: &mut Ui, content: Rect, outgoing_fade: f32) {
        if self.closing {
            return;
        }
        ui.painter().rect_filled(
            content,
            0.,
            Color32::from_black_alpha((255. * outgoing_fade).round() as u8),
        );
        let rs = &self.rs;
        if self.ready.is_none() {
            match self.loading.try_recv() {
                Ok(scene) => {
                    let id = rs.renderer.write().register_native_texture(
                        &rs.device,
                        &scene.output,
                        wgpu::FilterMode::Linear,
                    );
                    self.ready = Some((scene, id, Instant::now()));
                    if let Some((sound, _)) = &self.sound {
                        sound.start();
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    // Avoid flashing a busy indicator on quick starts.
                    let wait = self.loading_since.elapsed().as_secs_f32();
                    if wait > SPINNER_DELAY {
                        let fade = crate::ease(((wait - SPINNER_DELAY) / 0.18).min(1.));
                        let center = content.right_bottom() - Vec2::splat(34.);
                        ui.painter().circle_filled(
                            center,
                            19.,
                            Color32::from_black_alpha((145. * fade) as u8),
                        );
                        Spinner::new()
                            .color(Color32::from_rgb(106, 202, 255).gamma_multiply(fade))
                            .paint_at(ui, Rect::from_center_size(center, Vec2::splat(26.)));
                    }
                    return;
                }
                Err(_) => {
                    ui.painter().rect_filled(content, 0., Color32::BLACK);
                    ui.painter().text(
                        content.center(),
                        Align2::CENTER_CENTER,
                        "Unable to start the credits. Press Esc to return.",
                        FontId::proportional(18.),
                        Color32::WHITE,
                    );
                    return;
                }
            }
        }
        let (scene, id, start) = self.ready.as_mut().unwrap();
        let wall = start.elapsed().as_secs_f32();
        let mut seconds = self
            .sound
            .as_ref()
            .map_or(wall, |(sound, rate)| sound.elapsed(*rate));
        if seconds != self.previous {
            self.stalled = wall;
        } else if wall - self.stalled > 0.5 {
            self.fallback = true;
        }
        if self.fallback {
            seconds = wall;
        }
        self.previous = seconds;
        if seconds >= 68. {
            self.closing = true;
            return;
        }
        if (30.2..58.95).contains(&seconds) && self.movies.is_none() {
            self.movies = Some(media::Movies::new());
        }
        if seconds >= 58.95 {
            self.movies = None;
        }
        let rgba = self.movies.as_mut().and_then(|m| m.frame(seconds));
        let dt = ui.input(|i| i.unstable_dt);
        let width = display_width(ui, content);
        if self.quality.sample(dt) || width != self.width {
            self.width = width;
            scene.resize(&rs.device, self.quality.level, width);
            let mut renderer = rs.renderer.write();
            renderer.free_texture(id);
            *id = renderer.register_native_texture(
                &rs.device,
                &scene.output,
                wgpu::FilterMode::Linear,
            );
        }
        scene.render(&rs.device, &rs.queue, seconds, rgba.as_deref());
        let size = vec2(1620., 1028.);
        let rect =
            Rect::from_center_size(content.center(), size * (content.size() / size).min_elem());
        let uv = Rect::from_min_max(pos2(0., 52. / 1080.), pos2(1., 1.));
        let alpha = (255. * fade_in(wall)).round() as u8;
        ui.painter()
            .image(*id, rect, uv, Color32::from_white_alpha(alpha));
        if seconds < 59. {
            let back = Rect::from_min_max(
                rect.lerp_inside(vec2(0.918, 0.935)),
                rect.lerp_inside(vec2(0.99, 0.98)),
            );
            if ui
                .interact(back, ui.scope_id().with("about-back"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked()
            {
                self.closing = true;
            }
        }
    }
}
impl Drop for Show {
    fn drop(&mut self) {
        if let Some((sound, _)) = &self.sound {
            sound.stop();
        }
        if let Some((_, id, _)) = &self.ready {
            self.rs.renderer.write().free_texture(id);
        }
    }
}

#[test]
fn opening_blends_smoothly_from_the_current_view() {
    assert_eq!(fade_in(0.), 0.);
    assert!(fade_in(FADE_SECONDS * 0.25) < 0.25);
    assert_eq!(fade_in(FADE_SECONDS * 0.5), 0.5);
    assert!(fade_in(FADE_SECONDS * 0.75) > 0.75);
    assert_eq!(fade_in(FADE_SECONDS), 1.);
    assert_eq!(fade_in(68.), 1.);
}

#[test]
fn adapts_to_sustained_frame_times() {
    let mut quality = Quality {
        level: 3,
        frames: 0,
        elapsed: 0.,
        fast: 0,
    };
    for _ in 0..60 {
        quality.sample(0.04);
    }
    assert_eq!(quality.level, 0);
    for _ in 0..60 {
        quality.sample(0.016);
    }
    assert_eq!(quality.level, 0);
    for _ in 0..240 {
        quality.sample(0.016);
    }
    assert_eq!(quality.level, 1);
}

#[test]
fn popup_routes_both_rows() {
    for (label, expected) in [
        ("About", Action::About),
        ("Check for Updates", Action::Updates),
    ] {
        let ctx = Context::default();
        let frame = |pos: Pos2, pressed: Option<bool>| {
            let mut action = None;
            let mut events = vec![Event::PointerMoved(pos)];
            if let Some(pressed) = pressed {
                events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
            let mut output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960., 600.))),
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    ui.scope_builder(
                        UiBuilder::new()
                            .max_rect(Rect::from_min_size(pos2(720., 10.), vec2(35., 30.))),
                        |ui| {
                            if let Some(clicked) = menu(ui, 1., true) {
                                action = Some(clicked);
                            }
                        },
                    );
                },
            );
            output.textures_delta.clear();
            (action, output.shapes)
        };
        let dots = pos2(735., 25.);
        frame(dots, None);
        frame(dots, Some(true));
        frame(dots, Some(false));
        frame(dots, None);
        let row = frame(dots, None)
            .1
            .into_iter()
            .find_map(|s| match s.shape {
                Shape::Text(t) if t.galley.text() == label => {
                    Some(Rect::from_min_size(t.pos, t.galley.size()).center())
                }
                _ => None,
            })
            .expect("popup row");
        frame(row, None);
        frame(row, Some(true));
        assert!(frame(row, Some(false)).0 == Some(expected));
    }
}
