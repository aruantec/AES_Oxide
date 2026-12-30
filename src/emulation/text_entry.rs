//! The window in which a running game asks for a text, like the name of a
//! character. A keyboard types into it at once, and its keys are there for the
//! mouse and for a gamepad.
use aruanpsx::buttons as b;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, vec2};
use std::time::{Duration, Instant};

/// How long a direction is held until it repeats, and the time between two steps.
const REPEAT: (Duration, Duration) = (Duration::from_millis(350), Duration::from_millis(90));
const DIRECTIONS: u16 = b::UP | b::DOWN | b::LEFT | b::RIGHT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Letter(char),
    Shift,
    Space,
    Delete,
    Cancel,
    Done,
}

pub(super) struct TextEntry {
    title: String,
    hint: String,
    text: String,
    /// The longest text in units of UTF-16.
    most: usize,
    digits: bool,
    rows: Vec<Vec<Key>>,
    shift: bool,
    /// Row and column of the key that a gamepad presses.
    place: (usize, usize),
    /// Buttons of the last look, and since when a direction is held.
    before: u16,
    repeat: Option<Instant>,
    result: Option<Option<String>>,
}

impl TextEntry {
    /// `pad` has the buttons that are still held.
    pub fn new(title: &str, hint: &str, text: &str, most: usize, digits: bool, pad: u16) -> Self {
        let line = |text: &str| text.chars().map(Key::Letter).collect::<Vec<_>>();
        let rows = if digits {
            vec![line("1234567890"), vec![Key::Delete, Key::Cancel, Key::Done]]
        } else {
            let last = vec![Key::Shift, Key::Space, Key::Delete, Key::Cancel, Key::Done];
            vec![line("1234567890"), line("qwertyuiop"), line("asdfghjkl'"), line("zxcvbnm,.-"), last]
        };
        Self {
            title: if title.is_empty() { "Enter a text".into() } else { title.into() },
            hint: hint.into(),
            text: text.into(),
            most,
            digits,
            place: (if digits { 0 } else { 1 }, 0),
            shift: text.is_empty(),
            rows,
            before: pad,
            repeat: None,
            result: None,
        }
    }

    /// The text once the user is done, or nothing if there shall be none.
    pub fn take_result(&mut self) -> Option<Option<String>> {
        self.result.take()
    }

    fn add(&mut self, letter: char) {
        let fits = self.text.encode_utf16().count() + letter.len_utf16() <= self.most;
        if fits && !letter.is_control() && (!self.digits || letter.is_ascii_digit()) {
            self.text.push(letter);
        }
    }

    /// The letter as it is with the capitals on or off.
    fn letter(&self, letter: char) -> char {
        if self.shift { letter.to_ascii_uppercase() } else { letter }
    }

    fn press(&mut self, key: Key) {
        match key {
            Key::Letter(letter) => {
                self.add(self.letter(letter));
                self.shift = false;
            }
            Key::Shift => self.shift = !self.shift,
            Key::Space => {
                self.add(' ');
                // Names have several parts.
                self.shift = true;
            }
            Key::Delete => {
                self.text.pop();
            }
            Key::Cancel => self.result = Some(None),
            Key::Done => self.result = Some(Some(self.text.clone())),
        }
    }

    fn step(&mut self, directions: u16) {
        let (row, column) = self.place;
        let count = self.rows.len();
        let next = match directions {
            d if d & b::UP != 0 => (row + count - 1) % count,
            d if d & b::DOWN != 0 => (row + 1) % count,
            _ => row,
        };
        let (old, new) = (self.rows[row].len(), self.rows[next].len());
        // The key above or below, whose row may have wider ones.
        let mut column = ((2 * column + 1) * new / (2 * old)).min(new - 1);
        if directions & b::LEFT != 0 {
            column = (column + new - 1) % new;
        } else if directions & b::RIGHT != 0 {
            column = (column + 1) % new;
        }
        self.place = (next, column);
    }

    fn buttons(&mut self, pad: u16, now: Instant) {
        let pressed = pad & !std::mem::replace(&mut self.before, pad);
        let directions = pad & DIRECTIONS;
        if pressed & DIRECTIONS != 0 {
            self.step(pressed);
            self.repeat = Some(now + REPEAT.0);
        } else if directions == 0 {
            self.repeat = None;
        } else if self.repeat.is_some_and(|at| now >= at) {
            self.step(directions);
            self.repeat = Some(now + REPEAT.1);
        }
        let selected = self.rows[self.place.0][self.place.1];
        for (button, key) in [
            (b::CROSS, selected),
            (b::SQUARE, Key::Delete),
            (b::TRIANGLE, Key::Space),
            (b::L1 | b::L2, Key::Shift),
            (b::CIRCLE, Key::Cancel),
            (b::START | b::R2, Key::Done),
        ] {
            if pressed & button != 0 {
                self.press(key);
            }
        }
    }

    /// Takes the buttons of a gamepad and what the keyboard types. Nobody else
    /// gets these keys then.
    pub fn input(&mut self, ui: &egui::Ui, pad: u16, [x, y]: [f32; 2]) {
        const FAR: f32 = 0.6;
        let sides = [(x < -FAR, b::LEFT), (x > FAR, b::RIGHT), (y > FAR, b::UP), (y < -FAR, b::DOWN)];
        let stick = sides.iter().filter(|side| side.0).fold(0, |all, side| all | side.1);
        self.buttons(pad | stick, Instant::now());
        ui.ctx().input_mut(|input| input.events.retain(|event| self.keep(event)));
        ui.ctx().request_repaint_after(Duration::from_millis(30));
    }

    /// Whether an event is one for others.
    fn keep(&mut self, event: &egui::Event) -> bool {
        match event {
            egui::Event::Text(text) | egui::Event::Paste(text) => {
                text.chars().for_each(|letter| self.add(letter));
                false
            }
            egui::Event::Key { key, pressed, modifiers, .. } => {
                let own = !modifiers.any() || modifiers.shift_only();
                let key = match key {
                    egui::Key::Backspace | egui::Key::Delete => Some(Key::Delete),
                    egui::Key::Enter => Some(Key::Done),
                    _ => None,
                };
                if let Some(key) = key.filter(|_| *pressed && own) {
                    self.press(key);
                }
                // Keys without a letter keep what they do elsewhere.
                !own || matches!(event, egui::Event::Key { key, .. } if key.name().len() > 1 && key.name().starts_with('F'))
                    || matches!(event, egui::Event::Key { key: egui::Key::Escape, .. })
            }
            _ => true,
        }
    }

    /// Paints the window over the picture of the game.
    pub fn draw(&mut self, ui: &egui::Ui, rect: Rect, alpha: f32) {
        const ACCENT: Color32 = Color32::from_rgb(119, 212, 255);
        const KEY: Color32 = Color32::from_rgb(36, 45, 56);
        let a = |colour: Color32| colour.gamma_multiply(alpha);
        let s = (rect.width() / 860.).min(rect.height() / 520.).clamp(0.15, 1.5);
        let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        let font = |size: f32| FontId::proportional(size * s);
        p.rect_filled(rect, 0., a(Color32::from_black_alpha(150)));
        let height = 172. + 50. * self.rows.len() as f32;
        let panel = Rect::from_center_size(rect.center(), vec2(760., height) * s);
        p.rect_filled(panel, 14. * s, a(Color32::from_rgb(14, 19, 26)));
        p.rect_stroke(panel, 14. * s, Stroke::new(s, a(Color32::from_rgb(74, 91, 105))), StrokeKind::Inside);
        let inner = panel.shrink2(vec2(28., 20.) * s);
        p.text(inner.min, Align2::LEFT_TOP, &self.title, font(24.), a(Color32::WHITE));
        let count = format!("{} / {}", self.text.encode_utf16().count(), self.most);
        p.text(Pos2::new(inner.max.x, inner.min.y + 6. * s), Align2::RIGHT_TOP, count, font(16.), a(Color32::from_gray(150)));

        let field = Rect::from_min_size(inner.min + vec2(0., 44.) * s, vec2(inner.width(), 52. * s));
        p.rect_filled(field, 8. * s, a(Color32::from_rgb(28, 35, 44)));
        let line = p.with_clip_rect(field.shrink(4. * s).intersect(p.clip_rect()));
        let middle = field.left_center() + vec2(16. * s, 0.);
        let mut end = middle;
        if self.text.is_empty() {
            line.text(middle, Align2::LEFT_CENTER, &self.hint, font(24.), a(Color32::from_gray(110)));
        } else {
            let text = line.layout_no_wrap(self.text.clone(), font(24.), a(Color32::WHITE));
            // The end of a long text is in sight.
            let hidden = (text.size().x - field.width() + 34. * s).max(0.);
            end.x += text.size().x - hidden + 2. * s;
            line.galley(middle - vec2(hidden, text.size().y / 2.), text, a(Color32::WHITE));
        }
        if ui.input(|input| input.time % 1.) < 0.55 {
            line.vline(end.x, end.y - 15. * s..=end.y + 15. * s, Stroke::new(2. * s, a(ACCENT)));
        }

        let mut pressed = None;
        let mut top = field.max.y + 18. * s;
        for (r, row) in self.rows.iter().enumerate() {
            let step = (inner.width() + 8. * s) / row.len() as f32;
            for (c, key) in row.iter().enumerate() {
                let place = Pos2::new(inner.min.x + step * c as f32, top);
                let area = Rect::from_min_size(place, Vec2::new(step - 8. * s, 42. * s));
                let answer = ui.interact(area, ui.scope_id().with(("text entry", r, c)), Sense::click());
                let selected = self.place == (r, c);
                let colour = if selected || *key == Key::Shift && self.shift {
                    ACCENT.gamma_multiply(if selected { 1. } else { 0.45 })
                } else if answer.hovered() {
                    Color32::from_rgb(56, 70, 86)
                } else {
                    KEY
                };
                p.rect_filled(area, 7. * s, a(colour));
                let (label, size) = match *key {
                    Key::Letter(letter) => (self.letter(letter).to_string(), 22.),
                    Key::Shift => ("Shift".into(), 17.),
                    Key::Space => ("Space".into(), 17.),
                    Key::Delete => ("Delete".into(), 17.),
                    Key::Cancel => ("Cancel".into(), 17.),
                    Key::Done => ("Done".into(), 17.),
                };
                let ink = if selected { Color32::from_rgb(8, 20, 28) } else { Color32::from_gray(228) };
                p.text(area.center(), Align2::CENTER_CENTER, label, font(size), a(ink));
                if answer.clicked() {
                    pressed = Some((r, c, *key));
                }
            }
            top += 50. * s;
        }
        let help = "Keyboard: type, then Enter    Gamepad: Cross types, Square deletes, Triangle is a space, Options is done";
        p.text(Pos2::new(inner.center().x, top + 12. * s), Align2::CENTER_CENTER, help, font(14.), a(Color32::from_gray(140)));
        if let Some((r, c, key)) = pressed {
            self.place = (r, c);
            self.press(key);
        }
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(entry: &mut TextEntry, buttons: &[u16]) {
        let now = Instant::now();
        for button in buttons {
            entry.buttons(*button, now);
            entry.buttons(0, now);
        }
    }

    #[test]
    fn a_gamepad_writes_a_name() {
        // The button that opened the window does not type.
        let mut entry = TextEntry::new("Name", "", "", 4, false, b::CROSS);
        entry.buttons(b::CROSS, Instant::now());
        entry.buttons(0, Instant::now());
        assert_eq!(entry.text, "");
        // Q, then E and W as small letters, and a space with a capital after it.
        press(&mut entry, &[b::CROSS, b::RIGHT, b::RIGHT, b::CROSS, b::LEFT, b::CROSS]);
        assert_eq!(entry.text, "Qew");
        press(&mut entry, &[b::SQUARE, b::TRIANGLE, b::DOWN, b::CROSS, b::CROSS]);
        assert_eq!(entry.text, "Qe S", "no more than four");
        assert_eq!(entry.take_result(), None);
        press(&mut entry, &[b::START]);
        assert_eq!(entry.take_result(), Some(Some("Qe S".into())));
        press(&mut entry, &[b::CIRCLE]);
        assert_eq!(entry.take_result(), Some(None));
    }

    #[test]
    fn rows_with_wider_keys_are_above_each_other() {
        let mut entry = TextEntry::new("", "", "a", 9, false, 0);
        press(&mut entry, &[b::LEFT]);
        assert_eq!(entry.place, (1, 9));
        press(&mut entry, &[b::UP, b::UP]);
        assert_eq!((entry.place, entry.rows[4][4]), ((4, 4), Key::Done));
        press(&mut entry, &[b::UP]);
        assert_eq!(entry.place, (3, 9));
        // A held direction goes on after a while.
        let now = Instant::now();
        entry.buttons(b::LEFT, now);
        entry.buttons(b::LEFT, now + Duration::from_millis(100));
        assert_eq!(entry.place, (3, 8));
        entry.buttons(b::LEFT, now + Duration::from_millis(400));
        entry.buttons(b::LEFT, now + Duration::from_millis(500));
        assert_eq!(entry.place, (3, 6));
    }

    #[test]
    fn a_keyboard_types_and_its_keys_are_used_up() {
        let mut entry = TextEntry::new("", "", "", 3, false, 0);
        let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        let none = egui::Modifiers::NONE;
        assert!(!entry.keep(&egui::Event::Text("Zo\u{1f600}".into())));
        // The last one has two units and does not fit.
        assert_eq!(entry.text, "Zo");
        assert!(!entry.keep(&key(egui::Key::Backspace, none)) && !entry.keep(&key(egui::Key::A, none)));
        assert_eq!(entry.text, "Z");
        assert!(entry.keep(&key(egui::Key::F11, none)) && entry.keep(&key(egui::Key::Escape, none)));
        assert!(!entry.keep(&key(egui::Key::F, none)) && entry.keep(&key(egui::Key::S, egui::Modifiers::CTRL)));
        assert!(!entry.keep(&key(egui::Key::Enter, none)));
        assert_eq!(entry.take_result(), Some(Some("Z".into())));
        let mut number = TextEntry::new("", "", "", 9, true, 0);
        number.keep(&egui::Event::Paste("4a2".into()));
        assert_eq!(number.text, "42");
    }

    /// Pictures of the window, for a look at its layout.
    #[test]
    #[ignore = "requires AES_PICTURES (a folder) and a GPU"]
    fn the_window_as_a_picture() {
        let out = std::path::PathBuf::from(std::env::var_os("AES_PICTURES").unwrap());
        for (name, size, text, digits) in [("name", [1440, 810], "Aruan", false), ("empty", [640, 360], "", false), ("number", [900, 560], "42", true)] {
            let mut entry = TextEntry::new("Please Enter Name", "Up to 16 letters", text, 16, digits, 0);
            let file = out.join(format!("text-{name}.png"));
            super::super::patch_ui::picture(size, &file, |ui, area| entry.draw(ui, area, 1.));
        }
    }
}
