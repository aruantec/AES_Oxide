//! Player-one controls shared by the embedded arcade machines.
use std::cell::Cell;
use std::time::Duration;

use aruanpsx::buttons as b;
use eframe::egui::{Color32, Painter, Rect, Vec2};

#[derive(Default)]
pub(super) struct Panel {
    coin_down: bool,
    start_down: bool,
    pass_start: bool,
    credit: Cell<bool>,
}

impl Panel {
    pub fn clear_credit(&self) {
        self.credit.set(false);
    }

    /// The first Start after a coin belongs to the cabinet. Latch its
    /// destination until release so a held press never toggles twice.
    /// Keyboard 1 always reaches the cabinet (free play, extra credits).
    pub fn route(&mut self, bits: u16, direct: bool, paused: bool) -> (u16, bool) {
        let coin = bits & b::SELECT != 0;
        let start = bits & b::START != 0;
        if coin && !self.coin_down && !paused {
            self.credit.set(true);
        }
        let edge = start && !self.start_down;
        self.coin_down = coin;
        self.start_down = start;
        if edge {
            self.pass_start = !paused && self.credit.replace(false);
        }
        if direct && !paused {
            self.clear_credit();
        }
        let toggle = edge && !self.pass_start && !direct;
        if paused || toggle {
            return (0, toggle);
        }
        let forward = direct || (start && self.pass_start);
        (
            (bits & !b::START) | if forward { b::START } else { 0 },
            false,
        )
    }
}

/// Map the stick to eight directions. D-pad and keyboard win on each
/// axis so holding the opposite direction cannot press both switches.
pub(super) fn directions(bits: u16, [x, y]: [f32; 2]) -> u16 {
    let mut out = bits;
    for (axis, negative, positive) in [(x, b::LEFT, b::RIGHT), (y, b::DOWN, b::UP)] {
        if bits & (negative | positive) == 0 {
            if axis < -0.4 {
                out |= negative;
            }
            if axis > 0.4 {
                out |= positive;
            }
        }
    }
    out
}

/// The overlay is drawn on the host. A paused game produces no new frames.
pub(super) fn draw_pause(painter: &Painter, rect: Rect, alpha: f32) {
    const GLYPHS: [[u8; 7]; 5] = [
        [30, 17, 17, 30, 16, 16, 16],
        [14, 17, 17, 31, 17, 17, 17],
        [17, 17, 17, 17, 17, 17, 14],
        [15, 16, 16, 14, 1, 1, 30],
        [31, 16, 16, 30, 16, 16, 31],
    ];
    // Only shade the displayed image. Letterbox art and saved frames
    // retain their original colors, and resume needs no texture upload.
    painter.rect_filled(
        rect,
        0.0,
        Color32::from_black_alpha(96).gamma_multiply(alpha),
    );
    let ctx = painter.ctx();
    let phase = ctx.input(|i| i.time).rem_euclid(1.0);
    ctx.request_repaint_after(Duration::from_secs_f64(if phase < 0.6 {
        0.6 - phase
    } else {
        1.0 - phase
    }));
    let px = (rect.height().min(rect.width()) / 145.0).round().max(1.0);
    let origin = rect.center() - Vec2::new(16.5, 3.5) * px;
    let ink = if phase < 0.6 {
        Color32::WHITE
    } else {
        Color32::from_gray(165)
    };
    for (border, color) in [(0.48, Color32::BLACK), (0.0, ink)] {
        for (i, glyph) in GLYPHS.iter().enumerate() {
            for (row, line) in glyph.iter().enumerate() {
                for col in 0..5 {
                    if line & (16 >> col) != 0 {
                        let pos = origin + Vec2::new((i * 7 + col) as f32, row as f32) * px;
                        let dot = Rect::from_min_size(pos, Vec2::splat(px));
                        painter.rect_filled(
                            dot.expand(border * px),
                            0.0,
                            color.gamma_multiply(alpha),
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_frame_stays_dim_while_letters_blink() {
        use eframe::egui::{Context, Pos2, RawInput, Shape};
        let ctx = Context::default();
        let rect = Rect::from_min_size(Pos2::new(80.0, 0.0), Vec2::new(640.0, 480.0));
        for (t, bright) in [(0.1, 255), (0.8, 165), (1.1, 255)] {
            let input = RawInput {
                time: Some(t),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| draw_pause(ui.painter(), rect, 1.0));
            out.textures_delta.clear();
            let mut fills = out.shapes.iter().filter_map(|s| match &s.shape {
                Shape::Rect(r) => Some((r.rect, r.fill)),
                _ => None,
            });
            assert_eq!(fills.next(), Some((rect, Color32::from_black_alpha(96))));
            assert!(
                fills.any(|(bounds, color)| rect.contains_rect(bounds)
                    && color == Color32::from_gray(bright))
            );
        }
    }

    #[test]
    fn stick_dead_zone_and_axis_priority() {
        assert_eq!(directions(0, [0.2, -0.25]), 0);
        assert_eq!(directions(b::LEFT, [1.0, -0.8]), b::LEFT | b::DOWN);
        assert_eq!(directions(b::DOWN, [-1.0, 1.0]), b::DOWN | b::LEFT);
    }

    #[test]
    fn direct_start_and_hold_do_not_pause() {
        let mut p = Panel::default();
        assert_eq!(p.route(0, true, false), (b::START, false));
        p.route(b::SELECT, false, false);
        for _ in 0..10 {
            assert_eq!(
                p.route(b::START, false, false),
                (b::START, false)
            );
        }
        p.route(0, false, false);
        assert_eq!(p.route(b::START, false, false), (0, true));
        assert_eq!(p.route(b::START, false, true), (0, false));
    }

    // Exercise the real session workers with read-only local ROMs.
    #[test]
    #[ignore]
    fn arcade_live_pause() {
        use super::super::{Session, cps, dc};
        use std::{path::PathBuf, thread::sleep, time::Instant};
        let sega = PathBuf::from(std::env::var_os("AES_CART_TEST").unwrap());
        let capcom = PathBuf::from(std::env::var_os("AES_CPS_TEST").unwrap());
        for path in [
            sega.join("zerogu2.zip"),
            sega.join("dolphin.zip"),
            capcom.join("cps1/ffight.zip"),
            capcom.join("cps2/sfa2.zip"),
            capcom.join("cps3/sfiii3.zip"),
        ] {
            let mut session = if path.starts_with(&sega) {
                Session::Dc(dc::Session::start(&path).unwrap())
            } else {
                Session::Cps(cps::Session::start(&path).unwrap())
            };
            let seq = |s: &Session| s.frames().lock().unwrap().seq;
            let input = |s: &mut Session, bits| match s {
                Session::Dc(dc) => dc.controls(0, bits, [0.0; 2], false),
                Session::Cps(cps) => cps.controls(bits, [0.0; 2], false),
                _ => unreachable!(),
            };
            let wait = |s: &Session, n| {
                let t = Instant::now();
                while seq(s) <= n {
                    assert!(t.elapsed().as_secs() < 60, "{}", path.display());
                    sleep(Duration::from_millis(10));
                }
            };
            wait(&session, 15);
            input(&mut session, b::START);
            assert!(session.is_paused());
            sleep(Duration::from_millis(200));
            let frozen = seq(&session);
            input(&mut session, b::START);
            sleep(Duration::from_millis(200));
            assert_eq!(seq(&session), frozen);
            input(&mut session, 0);
            input(&mut session, b::START);
            assert!(!session.is_paused());
            wait(&session, frozen + 4);
            eprintln!("{} paused at {} and resumed", path.display(), frozen);
            session.stop();
        }
    }
}
