//! The page with the patches of a running game. It covers the view while the game waits,
//! and works with a gamepad, the arrow keys and a mouse.
use super::{EmuView, Session, patch_ui::{self, Row, Switches}, quick};
use crate::{carousel::oxide::{self, bold}, home_dock, tag_editor::desktop};
use aruanpsx::buttons as b;
use eframe::egui::{self, Align2, Color32, FontId, Key, Pos2, Rect, Sense, Stroke, UiBuilder, Vec2, pos2, vec2};
use std::time::{Duration, Instant};

/// How long a direction is held until it repeats, and the time between two steps.
const REPEAT: (Duration, Duration) = (Duration::from_millis(350), Duration::from_millis(110));
const DIRECTIONS: u16 = b::UP | b::DOWN | b::LEFT | b::RIGHT;
/// The buttons below the list.
const BELOW: [&str; 3] = ["Reload", "Open Folder", "Close"];

#[derive(Default)]
pub(super) struct Panel {
    open: bool,
    /// The game ran before and goes on afterwards.
    resume: bool,
    /// The selected patch, or behind them one of `BELOW`.
    index: usize,
    /// Brings the selected one into sight.
    follow: bool,
    held: u16,
    repeat: Option<Instant>,
    status: String,
}

impl Session {
    /// The patches of the running game, for the cores that have some.
    pub(super) fn patches(&self) -> Option<&dyn Switches> {
        match self {
            Self::Ps2(s) => Some(s.patches()),
            Self::Ps4(s) => Some(s.patches()),
            _ => None,
        }
    }
}

/// The next place in a list of `n` patches in `columns`, with `BELOW` behind them.
fn step(at: usize, n: usize, columns: usize, directions: u16) -> usize {
    let (up, down) = (directions & b::UP != 0, directions & b::DOWN != 0);
    let (left, right) = (directions & b::LEFT != 0, directions & b::RIGHT != 0);
    let last = n + BELOW.len() - 1;
    if at >= n {
        match () {
            _ if up && n > 0 => n - 1,
            _ if down && n > 0 => 0,
            _ if left => at.saturating_sub(1).max(n),
            _ if right => (at + 1).min(last),
            _ => at,
        }
    } else {
        match () {
            _ if up => at.checked_sub(columns).unwrap_or(last),
            _ if down && at / columns < (n - 1) / columns => (at + columns).min(n - 1),
            _ if down => n,
            _ if left && at % columns > 0 => at - 1,
            _ if right && at % columns + 1 < columns => (at + 1).min(n - 1),
            _ => at,
        }
    }
}

impl Panel {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// What was pressed since the last look, with the repeats of a held direction.
    fn pressed(&mut self, pad: u16, now: Instant) -> u16 {
        let pressed = pad & !std::mem::replace(&mut self.held, pad);
        let directions = pad & DIRECTIONS;
        if pressed & DIRECTIONS != 0 {
            self.repeat = Some(now + REPEAT.0);
        } else if directions == 0 {
            self.repeat = None;
        } else if self.repeat.is_some_and(|at| now >= at) {
            self.repeat = Some(now + REPEAT.1);
            return pressed | directions;
        }
        pressed
    }

    /// One look at the page. False once the user leaves it.
    fn ui(&mut self, ui: &mut egui::Ui, area: Rect, title: &str, pad: u16, patches: &dyn Switches) -> bool {
        let mut ui = ui.new_child(UiBuilder::new().id_salt("patch page").max_rect(area));
        ui.interact(area, ui.scope_id().with("block"), Sense::click_and_drag());
        ui.ctx().request_repaint_after(Duration::from_millis(16));
        let rows = patches.rows();
        let n = rows.len();
        let k = (area.width() / 1600.).min(area.height() / 900.).max(0.4);
        let inner = Rect::from_center_size(area.center(), vec2((area.width() - 110. * k).min(1500. * k), area.height()));
        let columns = if inner.width() >= 1100. * k && n > 4 { 2 } else { 1 };

        let mut pressed = self.pressed(pad, Instant::now());
        ui.input_mut(|input| {
            for (key, button) in [(Key::ArrowUp, b::UP), (Key::ArrowDown, b::DOWN), (Key::ArrowLeft, b::LEFT),
                (Key::ArrowRight, b::RIGHT), (Key::Enter, b::CROSS), (Key::Space, b::CROSS), (Key::Escape, b::CIRCLE)] {
                if input.consume_key(egui::Modifiers::NONE, key) { pressed |= button; }
            }
        });
        self.index = self.index.min(n + BELOW.len() - 1);
        if pressed & DIRECTIONS != 0 {
            self.index = step(self.index, n, columns, pressed);
            self.follow = true;
        }
        let mut choose = pressed & b::CROSS != 0;
        let mut stay = pressed & b::CIRCLE == 0;
        let moved = ui.input(|input| input.pointer.delta().length_sq() > 0.);

        let p = ui.painter().clone();
        let soft = Color32::from_gray(190);
        let font = |size: f32| FontId::proportional(size * k);
        p.rect_filled(area, 0., Color32::from_rgba_unmultiplied(9, 13, 18, 243));
        let rule = |y: f32| {
            p.hline(inner.x_range(), y, Stroke::new(k.max(1.), Color32::from_white_alpha(70)));
        };
        let top = area.top() + 38. * k;
        patch_ui::layers(&p, pos2(inner.left(), top + 6. * k), 1.5 * k);
        p.text(pos2(inner.left() + 76. * k, top + 16. * k), Align2::LEFT_CENTER, "Patches", bold(&p, 40. * k), Color32::WHITE);
        let small = font(22.);
        let name = crate::ellipsize(&p, title, &small, inner.width() * 0.6);
        p.text(pos2(inner.left() + 76. * k, top + 54. * k), Align2::LEFT_CENTER, name, small.clone(), soft);
        let on = rows.iter().filter(|row| row.on).count();
        let count = if n == 0 { String::new() } else { format!("{on} of {n} on") };
        p.text(pos2(inner.right(), top + 16. * k), Align2::RIGHT_CENTER, count, small.clone(), Color32::WHITE);
        let status = crate::ellipsize(&p, &self.status, &font(18.), inner.width() * 0.38);
        p.text(pos2(inner.right(), top + 54. * k), Align2::RIGHT_CENTER, status, font(18.), soft);
        rule(top + 88. * k);
        let foot = area.bottom() - 96. * k;
        rule(foot);

        // The glow of the selected one needs some room at the sides.
        let edge = 16. * k;
        let list = Rect::from_min_max(pos2(inner.left() - edge, top + 90. * k), pos2(inner.right() + edge, foot - 2. * k));
        let mut body = ui.new_child(UiBuilder::new().id_salt("patches").max_rect(list));
        body.set_clip_rect(list.intersect(ui.clip_rect()));
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(&mut body, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.add_space(edge);
            if n == 0 {
                let text = "There are no patches for this game yet. You can put your own files into the folder.";
                ui.horizontal(|ui| {
                    ui.add_space(edge);
                    ui.label(egui::RichText::new(text).size(22. * k).color(soft));
                });
            }
            let gap = 16. * k;
            let width = (inner.width() - gap * (columns - 1) as f32) / columns as f32;
            for (line, rows) in rows.chunks(columns).enumerate() {
                let texts: Vec<_> = rows.iter().map(|row| {
                    let wrap = width - 130. * k;
                    let name = p.layout(row.name.clone(), font(25.), Color32::WHITE, wrap);
                    let about = p.layout(row.about.clone(), font(18.), soft, wrap);
                    let height = name.size().y + if row.about.is_empty() { 0. } else { 5. * k + about.size().y };
                    (name, about, height)
                }).collect();
                let height = texts.iter().fold(56. * k, |most, text| most.max(text.2)) + 28. * k;
                let (place, _) = ui.allocate_exact_size(vec2(ui.available_width(), height + gap), Sense::hover());
                for (column, (row, (name, about, high))) in rows.iter().zip(texts).enumerate() {
                    let at = line * columns + column;
                    let left = inner.left() + (width + gap) * column as f32;
                    let cell = Rect::from_min_size(pos2(left, place.top()), vec2(width, height));
                    if self.index == at && std::mem::take(&mut self.follow) {
                        ui.scroll_to_rect(cell.expand2(vec2(0., gap)), None);
                    }
                    if !ui.is_rect_visible(cell) { continue; }
                    let answer = ui.interact(cell, ui.scope_id().with(("patch", at)), Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if answer.clicked() || (answer.hovered() && moved) { self.index = at; }
                    if answer.clicked() { choose = true; }
                    desktop::glass(ui.painter(), cell, 14. * k, patch_ui::EDGE);
                    if self.index == at { quick::focus_ring(ui.painter(), cell, 0.62 * k); }
                    let text = pos2(cell.left() + 24. * k, cell.center().y - high / 2.);
                    let below = text + vec2(0., name.size().y + 5. * k);
                    ui.painter().galley(text, name, Color32::WHITE);
                    ui.painter().galley(below, about, soft);
                    let knob = Rect::from_center_size(cell.right_center() - vec2(56. * k, 0.), vec2(62., 34.) * k);
                    patch_ui::knob(ui.painter(), knob, 1.3 * k, row.on, self.index == at);
                }
            }
        });

        let middle = (foot + area.bottom()) / 2.;
        for (x, letter, label) in [(20., "A", "Switch"), (190., "B", "Back")] {
            let c = pos2(inner.left() + x * k, middle);
            p.circle_stroke(c, 17. * k, Stroke::new(2. * k, Color32::WHITE));
            p.text(c, Align2::CENTER_CENTER, letter, bold(&p, 21. * k), Color32::WHITE);
            p.text(c + vec2(30. * k, 0.), Align2::LEFT_CENTER, label, font(23.), Color32::WHITE);
        }
        let accent = crate::song_tint(ui.ctx()).unwrap_or(oxide::ICE);
        for (i, label) in BELOW.iter().enumerate() {
            let right = inner.right() - (BELOW.len() - 1 - i) as f32 * 206. * k;
            let r = Rect::from_min_max(pos2(right - 190. * k, middle - 27. * k), Pos2::new(right, middle + 27. * k));
            let answer = ui.interact(r, ui.scope_id().with(("below", i)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if answer.clicked() || (answer.hovered() && moved) { self.index = n + i; }
            if answer.clicked() { choose = true; }
            let selected = self.index == n + i;
            home_dock::smoked_button(&p, r, false, if selected { 1. } else { 0. }, accent);
            p.text(r.center(), Align2::CENTER_CENTER, label, font(21.), Color32::WHITE);
        }
        if choose {
            match self.index.checked_sub(n) {
                None => {
                    let Row { name, on, .. } = &rows[self.index];
                    patches.enable(name, !on);
                    self.status.clear();
                }
                Some(0) => self.status = patches.reload(),
                Some(1) => patches.open_folder(),
                Some(_) => stay = false,
            }
        }
        stay
    }
}

impl EmuView {
    pub(super) fn open_patches(&mut self) {
        let Some(session) = self.session.as_ref().filter(|session| session.patches().is_some()) else { return };
        let resume = !session.is_paused() && session.set_paused(true);
        // Buttons that are held now have to be released first.
        self.patch_panel = Panel { open: true, resume, held: u16::MAX, ..Default::default() };
    }

    pub(super) fn close_patches(&mut self) {
        let panel = std::mem::take(&mut self.patch_panel);
        if panel.resume && let Some(session) = &self.session {
            session.set_paused(false);
        }
    }

    pub(super) fn patch_page(&mut self, ui: &mut egui::Ui, area: Rect) {
        if !self.patch_panel.open { return; }
        let pad = self.session.as_mut().and_then(Session::pad_mut).map_or(0, |pad| pad.router.menu_bits);
        let Some(patches) = self.session.as_ref().and_then(Session::patches) else {
            self.patch_panel = Default::default();
            return;
        };
        if !self.patch_panel.ui(ui, area, &self.launch_title, pad, patches) {
            self.close_patches();
        }
        ui.ctx().request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake(RefCell<Vec<Row>>);

    impl Switches for Fake {
        fn get(&self, name: &str) -> Option<bool> {
            self.0.borrow().iter().find(|row| row.name == name).map(|row| row.on)
        }
        fn enable(&self, name: &str, on: bool) {
            self.0.borrow_mut().iter_mut().filter(|row| row.name == name).for_each(|row| row.on = on);
        }
        fn rows(&self) -> Vec<Row> {
            self.0.borrow().clone()
        }
        fn open_folder(&self) {}
        fn reload(&self) -> String {
            "Read again".into()
        }
    }

    fn patches(n: usize) -> Fake {
        Fake(RefCell::new((0..n).map(|i| Row { name: format!("Patch {i}"), about: "About it.".into(), on: i == 0 }).collect()))
    }

    /// Everything on the page is within reach of a gamepad.
    #[test]
    fn a_gamepad_switches_patches() {
        let (list, ctx) = (patches(5), egui::Context::default());
        let area = Rect::from_min_size(Pos2::ZERO, vec2(1600., 900.));
        let mut panel = Panel { open: true, held: u16::MAX, ..Default::default() };
        let mut look = |pad: u16| {
            let mut stay = true;
            let _ = ctx.run_ui(egui::RawInput { screen_rect: Some(area), ..Default::default() }, |ui| {
                stay = panel.ui(ui, area, "A game", pad, &list);
            });
            (stay, panel.index, panel.status.clone())
        };
        // The button that opened the page does nothing in it.
        assert!(look(b::CROSS).0 && look(0).0);
        assert_eq!(list.get("Patch 0"), Some(true));
        for button in [b::CROSS, 0, b::DOWN, 0, b::RIGHT, 0, b::CROSS, b::CROSS, 0] {
            assert!(look(button).0);
        }
        let on: Vec<bool> = list.rows().iter().map(|row| row.on).collect();
        assert_eq!(on, [false, false, false, true, false]);
        for button in [b::DOWN, 0, b::DOWN, 0] { look(button); }
        assert_eq!(look(b::CROSS), (true, 5, "Read again".into()));
        look(0);
        assert!(!look(b::CIRCLE).0);
    }

    #[test]
    fn directions_reach_every_place() {
        for (n, columns) in [(0, 1), (1, 1), (4, 1), (5, 2), (10, 2)] {
            let mut seen = std::collections::BTreeSet::from([0]);
            let mut open = vec![0];
            while let Some(at) = open.pop() {
                for direction in [b::UP, b::DOWN, b::LEFT, b::RIGHT] {
                    let next = step(at, n, columns, direction);
                    if seen.insert(next) { open.push(next); }
                }
            }
            assert_eq!(seen.into_iter().collect::<Vec<_>>(), (0..n + BELOW.len()).collect::<Vec<_>>());
        }
    }

    /// Pictures of the page, for a look at its layout.
    #[test]
    #[ignore = "requires AES_PICTURES (a folder) and a GPU"]
    fn the_page_as_a_picture() {
        let out = std::path::PathBuf::from(std::env::var_os("AES_PICTURES").unwrap());
        let list = aruanps4::patches::for_game("CUSA03173 01.09", []).into_iter()
            .map(|patch| Row { on: patch.name.contains("60"), name: patch.name, about: patch.about }).collect();
        let list = Fake(RefCell::new(list));
        for (w, h) in [(1920, 1080), (1000, 700)] {
            let mut panel = Panel { open: true, index: 1, ..Default::default() };
            patch_ui::picture([w, h], &out.join(format!("patch-page-{w}.png")), |ui, area| {
                panel.ui(ui, area, "Bloodborne", 0, &list);
            });
        }
    }
}
