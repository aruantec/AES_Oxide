//! One picture from the two screens of a Wii U, the TV and the GamePad. The layouts are
//! those of the 3DS. The mouse is the finger on the GamePad. Most titles show the same on
//! both screens, so a click on the TV touches the same place as one on the GamePad.
use super::super::{n3ds, retro_layout::Layout};
use crate::settings::{Emulation, OverlayCorner, ThreeDsOverlay};
use aruangcx::wiiu::screens::Place;
use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};

/// Widest main screen in a composed picture. Above it a layout costs a lot of memory for
/// detail that no monitor shows.
const WIDEST: u32 = 3840;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Screens {
    pub layout: Layout,
    /// The GamePad takes the place of the TV and the TV that of the GamePad.
    pub swapped: bool,
    pub overlay: ThreeDsOverlay,
    /// How far the small screen is enlarged, 0 to 1.
    pub large: f32,
}

impl Default for Screens {
    fn default() -> Self {
        Self { layout: Layout::Single, swapped: false, overlay: ThreeDsOverlay::default(), large: 0. }
    }
}

impl Screens {
    /// `needed` says that the title cannot be played without a GamePad. The others show the
    /// same picture there or a map, so they get the whole window for the TV.
    pub fn from_settings(cfg: &Emulation, needed: bool) -> Self {
        let (layout, swapped) = n3ds::unpack_layout(cfg.wiiu_layout);
        if cfg.wiiu_gamepad_mode {
            return Self { swapped: true, ..Self::default() };
        }
        if !needed && !cfg.wiiu_gamepad_always {
            return Self::default();
        }
        Self { layout, swapped, overlay: cfg.wiiu_overlay, large: 0. }
    }

    /// Whether the layout needs the picture of the GamePad.
    pub fn gamepad(&self) -> bool {
        self.layout != Layout::Single || self.swapped
    }

    /// Where both screens go if the main one is `width` wide. `None` shows only that one.
    pub fn plan(&self, width: u32) -> Option<Plan> {
        // Even numbers, so that both screens keep their shape to the pixel.
        let w = width.clamp(320, WIDEST) / 16 * 16;
        let h = w / 16 * 9;
        let main = [0, 0, w, h];
        let (size, second, opacity) = match self.layout {
            Layout::Single => return None,
            Layout::Default => ([w, h * 2], [0, h, w, h], 1.),
            Layout::SideBySide => ([w * 2, h], [w, 0, w, h], 1.),
            Layout::Large => {
                let (sw, sh) = (w / 3, h / 3);
                ([w + sw, h], [w, h - sh, sw, sh], 1.)
            }
            Layout::Overlay => {
                use OverlayCorner::*;
                let [(from, seen), (to, full)] =
                    [false, true].map(|large| n3ds::overlay::measures(self.overlay, large));
                let between = |a: f32, b: f32| a + (b - a) * self.large;
                let sw = (w as f32 * between(from, to)).round() as u32;
                let sh = sw * 9 / 16;
                let edge = h * 26 / 1000;
                let right = matches!(self.overlay.corner, TopRight | BottomRight);
                let low = matches!(self.overlay.corner, BottomLeft | BottomRight);
                let x = if right { w - sw - edge } else { edge };
                let y = if low { h - sh - edge } else { edge };
                ([w, h], [x, y, sw, sh], between(seen, full))
            }
        };
        Some(Plan { size, main, second, opacity })
    }

    /// The parts of the picture that are a touch screen.
    pub fn touch(&self, plan: Option<&Plan>) -> Touch {
        let Some(plan) = plan else { return Touch::default() };
        let part = |[x, y, w, h]: Place| {
            let size = vec2(plan.size[0] as f32, plan.size[1] as f32);
            Rect::from_min_size(
                (vec2(x as f32, y as f32) / size).to_pos2(),
                vec2(w as f32, h as f32) / size,
            )
        };
        Touch { main: part(plan.main), second: Some(part(plan.second)) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Plan {
    pub size: [u32; 2],
    pub main: Place,
    pub second: Place,
    /// Of the second screen.
    pub opacity: f32,
}

impl Plan {
    pub fn aspect(&self) -> f32 {
        self.size[0] as f32 / self.size[1] as f32
    }
}

/// Both screens as parts of the picture, 0 to 1. The second one can lie on top of the other.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Touch {
    pub main: Rect,
    pub second: Option<Rect>,
}

impl Default for Touch {
    fn default() -> Self {
        Self { main: Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)), second: None }
    }
}

impl Touch {
    /// Place on the touch screen for a place in the picture.
    pub fn at(&self, [x, y]: [f32; 2]) -> Option<[f32; 2]> {
        let p = pos2(x, y);
        let screen = self.second.into_iter().chain([self.main]).find(|r| r.contains(p))?;
        let Vec2 { x, y } = (p - screen.min) / screen.size();
        Some([x, y])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screens(layout: Layout, swapped: bool) -> Screens {
        Screens { layout, swapped, ..Default::default() }
    }

    #[test]
    fn wiiu_screens_fit_every_layout() {
        for layout in Layout::EMBEDDED {
            for width in [1, 854, 1280, 1920, 5124, 7680] {
                for corner in [OverlayCorner::TopLeft, OverlayCorner::TopRight,
                               OverlayCorner::BottomLeft, OverlayCorner::BottomRight] {
                    let overlay = ThreeDsOverlay { width: 45, opacity: 50, corner };
                    let small = Screens { layout, swapped: false, overlay, large: 0. };
                    let Some(p) = small.plan(width) else {
                        assert_eq!(layout, Layout::Single);
                        continue;
                    };
                    for [x, y, w, h] in [p.main, p.second] {
                        assert!(x + w <= p.size[0] && y + h <= p.size[1], "{layout:?} {p:?}");
                        assert!((w as f32 / h as f32 - 16. / 9.).abs() < 0.03, "{layout:?} {p:?}");
                    }
                    let [x, y, w, h] = p.second;
                    let apart = x >= p.main[2] || y >= p.main[3];
                    assert_eq!(apart, layout != Layout::Overlay);
                    assert_eq!(p.opacity, if apart { 1. } else { 0.5 });
                    let large = Screens { large: 1., ..small }.plan(width).unwrap();
                    let [lx, ly, lw, lh] = large.second;
                    assert!(lx + lw <= large.size[0] && ly + lh <= large.size[1]);
                    assert_eq!((lw > w, large.opacity > p.opacity), (!apart, !apart));
                    if !apart {
                        let right = matches!(corner, OverlayCorner::TopRight | OverlayCorner::BottomRight);
                        let low = matches!(corner, OverlayCorner::BottomLeft | OverlayCorner::BottomRight);
                        assert_eq!((x + w / 2 > p.size[0] / 2, y + h / 2 > p.size[1] / 2), (right, low));
                    }
                }
            }
        }
    }

    #[test]
    fn wiiu_touch_works_on_both_screens() {
        let at = |s: Screens, p| s.touch(s.plan(1280).as_ref()).at(p);
        let near = |a: Option<[f32; 2]>, b: [f32; 2]| {
            let a = a.unwrap();
            assert!((a[0] - b[0]).abs() < 0.01 && (a[1] - b[1]).abs() < 0.01, "{a:?} {b:?}");
        };
        // Only one screen: all of it.
        for swapped in [false, true] {
            near(at(screens(Layout::Single, swapped), [0.25, 0.75]), [0.25, 0.75]);
        }
        for swapped in [false, true] {
            let s = |layout| screens(layout, swapped);
            for place in [[0.5, 0.25], [0.5, 0.75]] {
                near(at(s(Layout::Default), place), [0.5, 0.5]);
            }
            for place in [[0.25, 0.5], [0.75, 0.5]] {
                near(at(s(Layout::SideBySide), place), [0.5, 0.5]);
            }
            // The small screen has the lower third of the right quarter.
            near(at(s(Layout::Large), [0.875, 5. / 6.]), [0.5, 0.5]);
            near(at(s(Layout::Large), [0.375, 0.5]), [0.5, 0.5]);
            assert_eq!(at(s(Layout::Large), [0.875, 0.5]), None);
            // In its corner the small screen is on top of the other.
            let s = s(Layout::Overlay);
            near(at(s, [0.5, 0.5]), [0.5, 0.5]);
            let [x, y, w, h] = s.plan(1280).unwrap().second.map(|v| v as f32);
            near(at(s, [(x + w / 4.) / 1280., (y + h / 2.) / 720.]), [0.25, 0.5]);
        }
    }

    #[test]
    fn wiiu_layout_comes_from_the_settings() {
        let mut cfg = Emulation::default();
        assert!(!Screens::default().gamepad());
        // The TV has the whole window and takes the touches too.
        for needed in [true, false] {
            assert_eq!(Screens::from_settings(&cfg, needed).layout, Layout::Single);
            assert!(!Screens::from_settings(&cfg, needed).gamepad());
        }
        for layout in Layout::EMBEDDED {
            cfg.wiiu_layout = n3ds::pack_layout(layout, true);
            cfg.wiiu_gamepad_always = false;
            assert_eq!(Screens::from_settings(&cfg, false), Screens::default());
            for needed in [true, false] {
                let s = Screens::from_settings(&cfg, needed);
                assert_eq!((s.layout, s.swapped, s.gamepad()), (layout, true, true));
                cfg.wiiu_gamepad_always = true;
            }
        }
        // Played on the GamePad, its screen has the whole window in every title.
        cfg.wiiu_gamepad_always = false;
        cfg.wiiu_gamepad_mode = true;
        for needed in [true, false] {
            let s = Screens::from_settings(&cfg, needed);
            assert_eq!((s.layout, s.swapped, s.gamepad()), (Layout::Single, true, true));
        }
    }
}
