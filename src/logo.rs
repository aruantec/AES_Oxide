//! Cyberpunk title logo, a port of AES_Lacrima's
//! `TitleLogoCompositionVisualHandler`: RGB-split title with a periodic
//! glitch burst (channel split, horizontal slices, per-char jitter, flash).

use eframe::egui::{self, Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Vec2};

const GLITCH_CHARSET: &str = "█▓▒░0123456789@#$%&*!?/\\|";
pub const CONSOLAS_BOLD_FAMILY: &str = "ConsolasBold";

struct Slice {
    y: f32,
    h: f32,
    dx: f32,
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^ (z >> 31)
    }

    fn f32(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f32()
    }

    fn int(&mut self, lo: u32, hi: u32) -> u32 {
        lo + (self.next() % (hi - lo + 1) as u64) as u32
    }

    fn chance(&mut self, p: f32) -> bool {
        self.f32() < p
    }
}

fn hash01(seed: u64, i: u64) -> f32 {
    let mut z = seed.wrapping_add(i.wrapping_mul(0x9E3779B97F4A7C15));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
}

pub struct TitleLogo {
    rng: Rng,
    /// Glitch steps left in the current burst.
    glitch_frames: u32,
    /// Seconds until the current step re-rolls (Cyberpunk stutter:
    /// each corrupted state holds, then snaps to the next).
    step_timer: f32,
    next_burst_in: f32,
    display: String,
    offset: Vec2,
    rgb_split: f32,
    flash: bool,
    flash_cyan: bool,
    jitter_seed: u64,
    slices: Vec<Slice>,
    have_font: bool,
}

impl TitleLogo {
    pub fn new(have_font: bool) -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64)
            .unwrap_or(0x1234);
        let mut rng = Rng(seed | 1);
        let next_burst_in = rng.range(1.0, 3.0);
        Self {
            rng,
            glitch_frames: 0,
            step_timer: 0.0,
            next_burst_in,
            display: String::new(),
            offset: Vec2::ZERO,
            rgb_split: 2.5,
            flash: false,
            flash_cyan: false,
            jitter_seed: 0,
            slices: Vec::new(),
            have_font,
        }
    }

    /// Whether a glitch burst is in progress — the caller must keep
    /// repainting while this is true, otherwise the last scrambled
    /// frame stays on screen forever (egui only repaints on demand).
    pub fn glitching(&self) -> bool {
        self.glitch_frames > 0
    }

    pub fn next_step(&self) -> std::time::Duration {
        let delay = if self.glitching() { self.step_timer } else { self.next_burst_in };
        std::time::Duration::from_secs_f32(delay.max(0.0))
    }

    /// Advance animation state. Call once per frame; `dt` in seconds.
    /// A burst is 5–9 discrete steps of ~40–110ms each — the glitch
    /// holds frozen inside a step and snaps to a new state at each
    /// step boundary, like Cyberpunk 2077's title glitch.
    pub fn advance(&mut self, dt: f32, title: &str) {
        if self.glitch_frames == 0 {
            self.next_burst_in -= dt;
            if self.next_burst_in <= 0.0 {
                self.glitch_frames = self.rng.int(5, 9);
                self.step_timer = 0.0; // roll the first step below
            } else {
                return;
            }
        }

        self.step_timer -= dt;
        if self.step_timer > 0.0 {
            return;
        }
        self.glitch_frames -= 1;
        if self.glitch_frames == 0 {
            self.display = title.to_owned();
            self.offset = Vec2::ZERO;
            self.rgb_split = 2.5;
            self.flash = false;
            self.slices.clear();
            self.next_burst_in = self.rng.range(2.8, 5.5);
            return;
        }

        // New glitch step: everything re-rolls and then holds.
        self.step_timer = self.rng.range(0.04, 0.11);
        self.offset = Vec2::new(self.rng.range(-8.0, 8.0), self.rng.range(-1.25, 1.25));
        self.rgb_split = self.rng.range(6.0, 15.0);
        self.flash = self.rng.chance(0.35);
        self.flash_cyan = self.rng.chance(0.5);
        self.jitter_seed = self.rng.next();
        self.display = if self.rng.chance(0.65) {
            corrupt(title, self.rng.int(4, 8), &mut self.rng)
        } else {
            title.to_owned()
        };
        let n = self.rng.int(2, 4);
        self.slices = (0..n)
            .map(|_| Slice {
                y: self.rng.f32(),
                h: 0.1 + self.rng.f32() * 0.16,
                dx: self.rng.range(-16.0, 16.0),
            })
            .collect();
    }

    /// Paint the title centered in `rect`. `elapsed` in seconds.
    /// With `animate` off (Settings > "Animate title"), render the plain
    /// title — no RGB split or glitch — like Lacrima's static TextBlock.
    pub fn paint(&self, painter: &egui::Painter, rect: Rect, elapsed: f32, title: &str, animate: bool) {
        let glitching = self.glitch_frames > 0;
        let pulse = if glitching {
            1.0
        } else {
            0.82 + 0.18 * (elapsed * 1.8).sin()
        };
        let font = self.compact_font(rect);
        let text_size = font.size;
        let display = if self.display.is_empty() {
            title
        } else {
            self.display.as_str()
        };

        let galley = painter.layout_no_wrap(display.to_owned(), font.clone(), Color32::WHITE);
        let text_w = galley.rect.width();
        // The title has no descenders, so centering the galley (which
        // reserves descender space in its line height) leaves it
        // visibly high. Center the caps instead: baseline - half cap
        // height is the visual middle.
        let baseline = galley
            .rows
            .first()
            .and_then(|r| r.glyphs.first())
            .map(|g| g.pos.y)
            .unwrap_or(galley.rect.height() * 0.8);
        let cap_h = text_size * 0.72;
        let cap_dy = galley.rect.height() * 0.5 - baseline + cap_h * 0.5;

        // Burst offset only applies while animated — a static title
        // must stay put even if the burst state machine keeps running.
        let (cx, cy) = if animate {
            (rect.center().x + self.offset.x, rect.center().y + self.offset.y + cap_dy)
        } else {
            (rect.center().x, rect.center().y + cap_dy)
        };

        // The whole title renders at 30% opacity.
        const TITLE_OPACITY: f32 = 0.3;
        let shadow = Color32::from_black_alpha(150).gamma_multiply(TITLE_OPACITY);
        let cyan =
            Color32::from_rgba_unmultiplied(0, 245, 255, (110.0 * pulse) as u8)
                .gamma_multiply(TITLE_OPACITY);
        let magenta =
            Color32::from_rgba_unmultiplied(255, 0, 180, (90.0 * pulse) as u8)
                .gamma_multiply(TITLE_OPACITY);
        let main = Color32::from_rgb(
            (225.0 + 30.0 * pulse) as u8,
            (245.0 + 10.0 * pulse) as u8,
            255,
        )
        .gamma_multiply(TITLE_OPACITY);

        painter.text(
            Pos2::new(cx + 1.0, cy + 1.0),
            Align2::CENTER_CENTER,
            title,
            font.clone(),
            shadow,
        );

        if !animate {
            painter.text(
                Pos2::new(cx, cy),
                Align2::CENTER_CENTER,
                title,
                font,
                Color32::from_rgb(245, 250, 255).gamma_multiply(TITLE_OPACITY),
            );
            return;
        }

        if !glitching {
            painter.text(
                Pos2::new(cx - self.rgb_split, cy),
                Align2::CENTER_CENTER,
                display,
                font.clone(),
                magenta,
            );
            painter.text(
                Pos2::new(cx + self.rgb_split, cy),
                Align2::CENTER_CENTER,
                display,
                font.clone(),
                cyan,
            );
            painter.text(
                Pos2::new(cx, cy),
                Align2::CENTER_CENTER,
                display,
                font,
                main,
            );
            return;
        }

        if self.flash {
            let flash_rect = Rect::from_min_max(
                Pos2::new(cx - text_w / 2.0 - 4.0, cy - text_size * 0.72),
                Pos2::new(cx + text_w / 2.0 + 4.0, cy + text_size * 0.18),
            );
            let color = if self.flash_cyan {
                Color32::from_rgba_unmultiplied(0, 240, 255, 38)
            } else {
                Color32::from_rgba_unmultiplied(255, 0, 170, 34)
            }
            .gamma_multiply(TITLE_OPACITY);
            painter.rect_filled(flash_rect, CornerRadius::ZERO, color);
        }

        let rgb = self.rgb_split;
        painter.text(
            Pos2::new(cx - rgb * 1.4, cy - 1.0),
            Align2::CENTER_CENTER,
            display,
            font.clone(),
            magenta,
        );
        painter.text(
            Pos2::new(cx + rgb * 1.4, cy + 1.0),
            Align2::CENTER_CENTER,
            display,
            font.clone(),
            cyan,
        );
        painter.text(
            Pos2::new(cx - rgb * 0.55, cy),
            Align2::CENTER_CENTER,
            display,
            font.clone(),
            magenta,
        );
        painter.text(
            Pos2::new(cx + rgb * 0.55, cy),
            Align2::CENTER_CENTER,
            display,
            font.clone(),
            cyan,
        );

        for slice in &self.slices {
            let top = cy - text_size * 0.62 + slice.y * text_size * 0.72;
            let h = (text_size * slice.h).max(3.0);
            let clip = Rect::from_min_max(
                Pos2::new(cx - text_w / 2.0 - 6.0, top),
                Pos2::new(cx + text_w / 2.0 + 6.0, top + h),
            );
            painter.with_clip_rect(clip).text(
                Pos2::new(cx + slice.dx, cy),
                Align2::CENTER_CENTER,
                display,
                font.clone(),
                cyan,
            );
            painter.with_clip_rect(clip).text(
                Pos2::new(cx + slice.dx * 0.65, cy),
                Align2::CENTER_CENTER,
                display,
                font.clone(),
                main,
            );
        }

        // Per-character jitter with accumulated spacing drift; a random
        // subset of characters gets kicked harder.
        let mut x = cx - text_w / 2.0;
        let mut drift = 0.0f32;
        for (i, c) in display.chars().enumerate() {
            let glyph = c.to_string();
            let strong = hash01(self.jitter_seed, i as u64 + 2000) > 0.6;
            let amp = if strong { 9.0 } else { 5.0 };
            let jx = hash01(self.jitter_seed, i as u64) * amp - amp / 2.0;
            let jy = hash01(self.jitter_seed, i as u64 + 1000) * if strong { 5.0 } else { 2.0 }
                - if strong { 2.5 } else { 1.0 };
            drift += (hash01(self.jitter_seed, i as u64 + 3000) - 0.5) * 2.4;
            painter.text(
                Pos2::new(x + drift + jx, cy + jy),
                Align2::LEFT_CENTER,
                glyph.clone(),
                font.clone(),
                main,
            );
            x += painter
                .layout_no_wrap(glyph, font.clone(), main)
                .rect
                .width();
        }
    }
}

fn corrupt(title: &str, count: u32, rng: &mut Rng) -> String {
    let charset: Vec<char> = GLITCH_CHARSET.chars().collect();
    let mut chars: Vec<char> = title.chars().collect();
    for _ in 0..count {
        if chars.is_empty() {
            break;
        }
        let i = rng.int(0, chars.len() as u32 - 1) as usize;
        if chars[i] == ' ' {
            continue;
        }
        let r = rng.f32();
        if r < 0.65 {
            chars[i] = charset[rng.int(0, charset.len() as u32 - 1) as usize];
        } else if r < 0.85 {
            let c = chars[i];
            chars[i] = if c.is_uppercase() {
                c.to_lowercase().next().unwrap_or(c)
            } else {
                c.to_uppercase().next().unwrap_or(c)
            };
        } else {
            chars.remove(i);
        }
    }
    if rng.chance(0.3) && !chars.is_empty() {
        let i = rng.int(0, chars.len() as u32 - 1) as usize;
        let c = chars[i];
        if c != ' ' {
            chars.insert(i, c);
        }
    }
    chars.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_link_handles_ribbon_words_compact_and_drag() {
        use egui::{Event, PointerButton, Sense, pos2};
        for (x, compact, back, opens) in [
            (32., false, 0., true), (113., false, 1., true),
            (194., false, 1., true), (294., false, 1., true),
            (450., true, 0., true), (490., false, 1., false), (30., false, 1., false),
        ] {
            let ctx = egui::Context::default();
            let logo = TitleLogo::new(false);
            let run = |events: Vec<Event>| {
                let mut drag = false;
                let mut output = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                    let bar = Rect::from_min_size(Pos2::ZERO, Vec2::new(900., 70.));
                    let parent = ui.interact(bar, ui.scope_id().with("title_bar"), Sense::click_and_drag());
                    drag = parent.drag_started_by(PointerButton::Primary);
                    logo.site_link(ui, bar, 1., back, compact, TitleColors::default());
                });
                output.textures_delta.clear();
                let urls: Vec<_> = output.platform_output.commands.iter().filter_map(|c| match c {
                    egui::OutputCommand::OpenUrl(url) => Some(url.url.as_str()),
                    _ => None,
                }).collect();
                assert!(urls.iter().all(|u| *u == "https://www.aruantec.com"));
                assert!(!output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Path(path) if path.closed && path.points.len() == 3)),
                    "site hover must not draw a triangular halo");
                let glow = output.shapes.iter().filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) if matches!(t.galley.text(), "AES" | "Oxide" | "AES Oxide") => Some(t.fallback_color.a() as u32),
                    _ => None,
                }).sum::<u32>();
                (urls.len(), drag, output.platform_output.cursor_icon, glow)
            };
            let pos = pos2(x, 35.);
            let button = |pos, pressed| Event::PointerButton {
                pos, button: PointerButton::Primary, pressed, modifiers: Default::default(),
            };
            run(vec![]);
            let hover = run(vec![Event::PointerMoved(pos)]);
            assert_eq!(hover.2 == egui::CursorIcon::PointingHand, opens, "x={x}");
            for _ in 0..10 { run(vec![]); }
            let intensity = run(vec![]).3;
            assert_eq!(intensity > 0, opens, "hover glow x={x}");
            let down = run(vec![button(pos, true)]);
            assert_eq!(down.0, 0);
            if opens { assert!(down.3 > intensity, "click glow x={x}"); }
            assert_eq!(run(vec![button(pos, false)]).0, usize::from(opens));
            assert_eq!(run(vec![Event::PointerMoved(pos2(800., 35.))]).3, 0, "left link x={x}");
            run(vec![Event::PointerMoved(pos)]);
            let end = pos + Vec2::new(50., 0.);
            run(vec![button(pos, true)]);
            assert!(run(vec![Event::PointerMoved(end)]).1);
            assert_eq!(run(vec![button(end, false)]).0, 0);
        }
    }

    #[test]
    fn oxide_follows_track_color_and_resets_without_tinting_aes() {
        let ctx = egui::Context::default();
        let logo = TitleLogo::new(false);
        for accent in [Some(Color32::GOLD), Some(Color32::LIGHT_GREEN), None] {
            let mut frame = ctx.run_ui(Default::default(), |ui| {
                logo.oxide(ui.painter(), Rect::from_min_size(Pos2::ZERO, Vec2::new(900., 80.)),
                    1., 0., false, TitleColors::new(accent, None));
            });
            frame.textures_delta.clear();
            let colors: Vec<_> = frame.shapes.into_iter().filter_map(|shape| match shape.shape {
                egui::Shape::Text(t) => Some(t.galley.job.sections[0].format.color),
                _ => None,
            }).collect();
            assert_eq!(colors, [Color32::WHITE, accent.unwrap_or(Color32::from_rgb(71, 183, 246))]);
        }
    }

    #[test]
    fn ribbon_uses_cover_colors_and_restores_the_original_gradients() {
        let ctx = egui::Context::default();
        let logo = TitleLogo::new(false);
        let edges = |colors| {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                logo.oxide(ui.painter(), Rect::from_min_size(Pos2::ZERO, Vec2::new(900., 80.)),
                    1., 0., false, colors);
            });
            out.textures_delta.clear();
            out.shapes.into_iter().filter_map(|s| match s.shape {
                egui::Shape::LineSegment { stroke, .. } => Some(stroke.color),
                _ => None,
            }).collect::<Vec<_>>()
        };
        let original = edges(TitleColors::default());
        assert_eq!(original.len(), 72);
        assert_eq!(original[0], Color32::from_rgb(25, 77, 156));
        assert_eq!(original[24], Color32::from_rgb(145, 130, 244));
        assert_eq!(original[48], Color32::from_rgb(90, 139, 235));
        let palette = [Color32::GOLD, Color32::CYAN, Color32::LIGHT_GREEN];
        let tinted = edges(TitleColors::new(Some(Color32::GOLD), Some(&palette)));
        assert_eq!(tinted.len(), 72);
        for (face, color) in tinted.chunks_exact(24).zip(palette) {
            assert_eq!(face[0], color);
            assert_ne!(face[0], face[23]);
        }
        assert_eq!(edges(TitleColors::new(None, Some(&palette))), original);
        assert_eq!(edges(TitleColors::new(Some(Color32::GOLD), None)), original);
    }

    #[test]
    fn oxide_toggle_covers_ribbon_and_words_during_a_burst() {
        let ctx = egui::Context::default();
        let mut logo = TitleLogo::new(false);
        logo.advance(4., "AES Oxide");
        // A flash replaces each gradient edge with a single solid stroke.
        // Measure the extra RGB layers against the same gradient base.
        logo.flash = false;
        logo.display = "AES Oxide".into();
        assert!(logo.glitching());
        let frame = |animate| {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                logo.oxide(ui.painter(), Rect::from_min_size(Pos2::ZERO, Vec2::new(900., 80.)),
                    1., 0., animate, TitleColors::default());
            });
            out.textures_delta.clear();
            let mut lines = 0;
            let mut words = Vec::new();
            for shape in out.shapes {
                match shape.shape {
                    egui::Shape::LineSegment { .. } => lines += 1,
                    egui::Shape::Text(t) => words.push(t.galley.text().to_owned()),
                    _ => {}
                }
            }
            (lines, words)
        };
        let (lines, words) = frame(false);
        assert_eq!(words, ["AES", "Oxide"]);
        let (animated_lines, animated_words) = frame(true);
        assert!(animated_lines > lines && animated_words.len() > words.len());
        assert_eq!(frame(false), (lines, words));
    }

    /// A burst must always play out and restore the real title —
    /// if repaints stop mid-burst the scrambled frame would freeze
    /// on screen forever (the "garbled logo" report).
    #[test]
    fn hover_glow_preserves_distortion_in_both_title_sizes() {
        for compact in [false, true] {
            let ctx = egui::Context::default();
            let mut logo = TitleLogo::new(false);
            logo.advance(4., "AES Oxide");
            assert!(logo.glitching());
            let frame = |animate: bool| {
                let input = egui::RawInput {
                    events: vec![egui::Event::PointerMoved(Pos2::new(if compact { 450. } else { 40. }, 35.))],
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(900., 70.));
                    let colors = TitleColors::default();
                    logo.site_link(ui, rect, 1., 0., compact, colors);
                    if compact {
                        logo.paint(ui.painter(), rect, 0., "AES Oxide", animate);
                    } else {
                        logo.oxide(ui.painter(), rect, 1., 0., animate, colors);
                    }
                });
                out.textures_delta.clear();
                let hover = out.platform_output.cursor_icon == egui::CursorIcon::PointingHand;
                let texts = out.shapes.iter().filter(|s| matches!(s.shape, egui::Shape::Text(_))).count();
                (hover, texts)
            };
            for _ in 0..12 { frame(false); }
            let steady = frame(false);
            let burst = frame(true);
            assert!(steady.0 && burst.0 && steady.1 > 20);
            assert!(burst.1 > steady.1);
            assert_eq!(frame(false), steady);
        }
    }

    #[test]
    fn glitch_burst_always_terminates() {
        let title = "AES Oxide";
        let mut logo = TitleLogo::new(false);
        // 60s at 60fps: whenever a burst is active it must finish
        // within 2s of steady frames (5-9 steps of ≤110ms each) and
        // restore the clean title — a frozen burst leaves scrambled
        // text on screen when repaints stop.
        let mut saw_burst = false;
        for _ in 0..60 * 60 {
            logo.advance(1.0 / 60.0, title);
            if !logo.glitching() {
                continue;
            }
            saw_burst = true;
            for _ in 0..120 {
                logo.advance(1.0 / 60.0, title);
            }
            assert!(!logo.glitching(), "burst never terminated");
            assert_eq!(logo.display, title);
        }
        assert!(saw_burst, "no burst fired in 60s");
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct TitleColors {
    accent: Option<Color32>,
    ribbon: Option<[Color32; 3]>,
}

impl TitleColors {
    pub(crate) fn new(accent: Option<Color32>, palette: Option<&[Color32]>) -> Self {
        // A decoded palette can outlive playback. Gate it on the active
        // title accent so stopping or disabling tint resets the whole mark.
        let ribbon = match (accent, palette) {
            (Some(_), Some(&[a, b, c, ..])) => Some([a, b, c]),
            (Some(_), Some(&[a, b])) => Some([a, b, a.lerp_to_gamma(b, 0.5)]),
            _ => None,
        };
        Self { accent, ribbon }
    }
}

impl TitleLogo {
    fn compact_font(&self, rect: Rect) -> FontId {
        let size = (rect.width() / 10.0).min(rect.height() * 0.5).clamp(13.0, 28.0);
        let family = if self.have_font {
            FontFamily::Name(CONSOLAS_BOLD_FAMILY.into())
        } else {
            FontFamily::Monospace
        };
        FontId::new(size, family)
    }

    /// Keep a stable target during RGB bursts. The parent title bar owns
    /// drags, so only a completed click can open the web browser.
    pub(crate) fn site_link(&self, ui: &mut egui::Ui, bar: Rect, s: f32, back: f32,
                             compact: bool, colors: TitleColors) {
        const URL: &str = "https://www.aruantec.com";
        let p = ui.painter().with_clip_rect(bar);
        let measure = |text: &str, font| {
            p.layout_no_wrap(text.to_owned(), font, Color32::WHITE).size()
        };
        let bounds = if compact {
            let size = measure("AES Oxide", self.compact_font(bar));
            Rect::from_center_size(bar.center(), size + Vec2::new(14., 4.) * s)
        } else {
            let font = crate::carousel::oxide::bold(&p, 38. * s);
            let text = measure("AES", font.clone()).x + measure("Oxide", font).x;
            let x = bar.left() - brand_offset(back) * s;
            Rect::from_min_max(
                Pos2::new(x + 92. * s, bar.center().y - 28. * s),
                Pos2::new(x + (WORD_START + 18.) * s + text, bar.center().y + 28. * s),
            )
        }.intersect(bar.shrink2(Vec2::new(0., 4. * s)));
        if !bounds.is_positive() { return; }
        let id = ui.scope_id().with("aruantec-site");
        let link = ui.interact(bounds, id, egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Open www.aruantec.com");
        link.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, "AES Oxide website"));
        let hot = link.hovered() && link.contains_pointer();
        let t = ui.ctx().animate_bool_with_time(id.with("hover"), hot, 0.13);
        if hot && t > 0. {
            let accent = colors.accent.unwrap_or(Color32::from_rgb(71, 183, 246));
            let pressed = link.is_pointer_button_down_on() || link.clicked();
            let strength = if pressed { 1.65 } else { t };
            let glow = |center: Pos2, word: &str, font: FontId| {
                let galley = p.layout_no_wrap(word.into(), font, Color32::PLACEHOLDER);
                let origin = center - 0.5 * galley.size();
                // Reuse the glyph mask around the original title. No blur pass
                // or extra textures, and no work while the pointer is away.
                for (radius, alpha, taps) in [(7., 0.028, 12), (4., 0.055, 8), (1.7, 0.085, 6)] {
                    for i in 0..taps {
                        let angle = std::f32::consts::TAU * (i as f32 + 0.5) / taps as f32;
                        let offset = Vec2::angled(angle) * radius * s;
                        p.galley(origin + offset, galley.clone(), accent.gamma_multiply(alpha * strength));
                    }
                }
            };
            if compact {
                glow(bar.center(), "AES Oxide", self.compact_font(bar));
            } else {
                let anchor = Pos2::new(bar.left() - brand_offset(back) * s, bar.center().y);
                // The icon remains clickable. Only the wordmark gets a halo.
                let font = crate::carousel::oxide::bold(&p, 38. * s);
                let mut x = anchor.x + WORD_START * s;
                for word in ["AES", "Oxide"] {
                    let width = measure(word, font.clone()).x;
                    glow(Pos2::new(x + 0.5 * width, anchor.y), word, font.clone());
                    x += width + 10. * s;
                }
            }
        }
        if link.clicked() && !link.double_clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(URL));
        }
    }

    /// Share the compact title's burst clock with the full-size branding.
    pub(crate) fn oxide(&self, p: &egui::Painter, rect: Rect, s: f32, back: f32, animate: bool, colors: TitleColors) {
        let p = p.with_clip_rect(rect);
        let burst = animate && self.glitching();
        let base = if burst { rect.translate(self.offset * s) } else { rect };
        let words = if burst { self.display.split_once(' ').unwrap_or(("AES", "Oxide")) }
                    else { ("AES", "Oxide") };
        let draw = |p: &egui::Painter, dx: f32, tint| {
            brand(p, base.translate(Vec2::new(dx * s, 0.)), s, back, words, colors, tint);
        };
        let cyan = Color32::from_rgb(0, 245, 255);
        let pink = Color32::from_rgb(255, 0, 180);
        if animate {
            let strength = if burst { 0.48 } else { 0.18 };
            draw(&p, -self.rgb_split, Some(pink.gamma_multiply(strength)));
            draw(&p, self.rgb_split, Some(cyan.gamma_multiply(strength)));
        }
        let flash = (burst && self.flash).then_some(if self.flash_cyan { cyan } else { Color32::WHITE });
        draw(&p, 0., flash);
        if burst {
            for slice in &self.slices {
                let top = base.center().y + (slice.y - 0.5) * 50. * s;
                let clip = Rect::from_min_max(Pos2::new(rect.left(), top),
                    Pos2::new(rect.right(), top + slice.h * 50. * s));
                draw(&p.with_clip_rect(clip), slice.dx, Some(if slice.dx < 0. { pink } else { cyan }));
            }
        }
    }
}

const MARK_SCALE: f32 = 0.86;
const WORD_START: f32 = 170.0 - 42.5 * (1.0 - MARK_SCALE);
fn brand_offset(back: f32) -> f32 { 76.0 * (1.0 - back) }

fn brand(p: &egui::Painter, rect: Rect, s: f32, back: f32, words: (&str, &str), colors: TitleColors, tint: Option<Color32>) {
    use egui::Stroke;
    let point = |x, y| Pos2::new(rect.left() + (x - brand_offset(back)) * s, rect.center().y + y * s);
    // Scale all three ribbon edges around the same anchor, including
    // the tinted passes, while keeping the wordmark at its original size.
    let mark = MARK_SCALE;
    let a = point(105.0, -21.0 * mark);
    let b = point(105.0, 21.0 * mark);
    let c = point(105.0 + 37.0 * mark, 0.0);
    let gradients = if let Some([one, two, three]) = colors.ribbon {
        // Darken the fold just before the next face starts.
        let edge = |from: Color32, to: Color32| {
            let end = to.lerp_to_gamma(Color32::BLACK, 0.32);
            ([from.r(), from.g(), from.b()], [end.r(), end.g(), end.b()])
        };
        [edge(one, two), edge(two, three), edge(three, one)]
    } else {
        [
            ([25, 77, 156], [102, 144, 241]),
            ([145, 130, 244], [87, 100, 207]),
            ([90, 139, 235], [82, 200, 250]),
        ]
    };
    for ((from, to), (start, end)) in [(a, b), (b, c), (c, a)].into_iter().zip(gradients) {
        if let Some(color) = tint {
            p.line_segment([from, to], Stroke::new(11.0 * mark * s, color));
            continue;
        }
        for i in 0..24 {
            let t = i as f32 / 24.0;
            let col = |i: usize| egui::lerp(start[i] as f32..=end[i] as f32, t) as u8;
            p.line_segment(
                [from.lerp(to, t), from.lerp(to, t + 1.0 / 24.0)],
                Stroke::new(11.0 * mark * s, Color32::from_rgb(col(0), col(1), col(2))),
            );
        }
    }
    let mut x = WORD_START;
    for (word, color) in [
        (words.0, Color32::WHITE),
        (words.1, colors.accent.unwrap_or(Color32::from_rgb(71, 183, 246))),
    ] {
        let font = crate::carousel::oxide::bold(p, 38.0 * s);
        let r = p.text(point(x, 0.0), Align2::LEFT_CENTER, word, font, tint.unwrap_or(color));
        x += r.width() / s + 10.0;
    }
}
