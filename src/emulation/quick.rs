use super::{EmuView, Session, dc, psx, state_age_label, toolbar};
use crate::{carousel::oxide::bold, transport};
use eframe::egui::{
    self, Align2, Color32, FontId, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};

#[derive(Default)]
pub(super) struct Menu {
    pub(super) open: bool,
    pub(super) glass: Option<super::cap_shader::MenuGlass>,
    resume: bool,
    index: usize,
    parent: usize,
    page: Page,
    held: u16,
    chord: bool,
    discs: Vec<(u32, std::path::PathBuf)>,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Page {
    #[default]
    Main,
    Slots(bool),
    Discs,
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Resume,
    Save,
    Load,
    Disc,
    Controls,
    Settings,
    Exit,
    Slot(u8),
    Insert(usize),
    Tunnel,
    Library,
    Patches,
}

pub(super) fn focus_ring(p: &egui::Painter, rect: Rect, k: f32) {
    let cyan = Color32::from_rgb(0, 221, 255);
    let radius = 23. * k;
    p.rect_filled(rect, radius, Color32::from_black_alpha(52));
    for (width, strength) in [(32., 0.035), (22., 0.065), (14., 0.12), (9., 0.21), (5., 0.65)] {
        p.rect_stroke(rect, radius, Stroke::new(width * k, cyan.gamma_multiply(strength)), StrokeKind::Middle);
    }
    p.rect_stroke(rect, radius, Stroke::new(2.4 * k, Color32::from_rgb(208, 253, 255)), StrokeKind::Middle);
}

fn glyph(p: &egui::Painter, c: Pos2, s: f32, action: Action, gamepad: egui::TextureId) {
    let rect = Rect::from_center_size(c, Vec2::splat(42. * s));
    let st = Stroke::new(
        2.6 * s,
        if action == Action::Exit {
            Color32::from_rgb(255, 144, 122)
        } else {
            Color32::WHITE
        },
    );
    let at = |x: f32, y: f32| c + Vec2::new(x, y) * s;
    let line = |pts: &[(f32, f32)]| {
        p.add(egui::Shape::line(
            pts.iter().map(|&(x, y)| at(x, y)).collect(),
            st,
        ));
    };
    match action {
        Action::Patches => super::patch_ui::layers(p, at(-20., -18.), 1.12 * s),
        Action::Controls => {
            p.image(gamepad, Rect::from_center_size(c, Vec2::splat(52. * s)),
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)), Color32::WHITE);
        }
        Action::Settings => transport::icon_sliders(p, rect, false, 1.),
        Action::Tunnel => transport::icon_pointer(p, rect, false, 1.),
        Action::Library => transport::icon_game_view(p, rect, false, 1.),
        Action::Save => {
            line(&[
                (-16., 16.),
                (-16., -16.),
                (8., -16.),
                (16., -8.),
                (16., 16.),
                (-16., 16.),
            ]);
            line(&[(-9., -16.), (-9., -4.), (6., -4.), (6., -16.)]);
            line(&[(-9., 16.), (-9., 4.), (9., 4.), (9., 16.)]);
        }
        Action::Load => line(&[
            (-17., 14.),
            (-17., -13.),
            (-4., -13.),
            (1., -8.),
            (15., -8.),
            (15., -3.),
            (-12., -3.),
            (-17., 14.),
            (14., 14.),
            (19., -3.),
            (14., -3.),
        ]),
        Action::Disc | Action::Insert(_) => {
            for radius in [17., 4.] {
                p.circle_stroke(c, radius * s, st);
            }
        }
        Action::Exit => {
            line(&[
                (-13., -16.),
                (12., -16.),
                (12., 14.),
                (-13., 18.),
                (-13., -16.),
            ]);
            p.circle_filled(at(-5., 1.), 2. * s, st.color);
        }
        _ => {
            line(&[(-8., -17.), (-17., -8.), (-8., 1.)]);
            let mut curve = vec![at(-16., -8.)];
            for i in 0..=16 {
                let a = std::f32::consts::PI * (i as f32 / 16. - 0.5);
                curve.push(at(5. + 12. * a.cos(), 4. + 12. * a.sin()));
            }
            curve.push(at(-8., 16.));
            p.add(egui::Shape::line(curve, st));
        }
    }
}

impl EmuView {
    pub(crate) fn close_quick(&mut self) {
        if self.quick.resume
            && let Some(s) = &self.session
        {
            s.set_paused(false);
        }
        self.quick.resume = false;
        self.quick.open = false;
        self.quick.discs.clear();
    }

    pub(crate) fn quick_open(&self) -> bool { self.quick.open }

    pub(crate) fn quick_back(&mut self) {
        if self.mapping.open {
            self.close_mapping();
            return;
        }
        if self.render_open {
            self.render_open = false;
            return;
        }
        if self.viewport_dismissed {
            self.toggle_viewport();
            if self.quick.open { return; }
        }
        if self.quick.open {
            if self.quick.page != Page::Main {
                self.quick.page = Page::Main;
                self.quick.index = self.quick.parent;
            } else {
                self.close_quick();
            }
        } else if let Some(session) = &self.session {
            self.quick.open = true;
            self.quick.page = Page::Main;
            self.quick.index = 0;
            self.quick.resume = !session.is_paused() && session.set_paused(true);
            self.quick.discs = session
                .dc()
                .map(|ds| dc::disc_set(&ds.game))
                .unwrap_or_default();
        }
    }

    pub(super) fn quick_menu(&mut self, ui: &mut egui::Ui, area: Rect, active: bool, scale: f32,
                             gamepad: egui::TextureId) {
        let (held, chord) = self
            .session
            .as_mut()
            .and_then(Session::pad_mut)
            .map(|pad| (pad.router.menu_bits, pad.router.menu_chord))
            .unwrap_or_default();
        let pressed = held & !self.quick.held;
        let toggle = chord && !self.quick.chord;
        self.quick.held = held;
        self.quick.chord = chord;
        use aruanpsx::buttons as b;
        if !active || egui::Popup::is_any_open(ui.ctx()) {
            return;
        }
        let back = pressed & b::CIRCLE != 0;
        if self.mapping.open || self.render_open || self.viewport_dismissed {
            // Mapping needs every face button as an assignable input.
            if self.quick.open && (toggle || (back && !self.mapping.open)) {
                self.quick_back();
                ui.ctx().request_repaint();
            }
            return;
        }
        if toggle || (self.quick.open && back) {
            self.quick_back();
            ui.ctx().request_repaint();
            return;
        }
        if !self.quick.open { return; }
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
        let key = |key| ui.input(|i| i.key_pressed(key));
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let slots = session.states();
        let page = self.quick.page;
        let mut rows = Vec::new();
        use Action::*;
        let title = match page {
            Page::Main => {
                rows.push((Resume, "Resume".into()));
                if slots.is_some() {
                    rows.extend([(Save, "Save State".into()), (Load, "Load State".into())]);
                }
                if !self.quick.discs.is_empty() {
                    rows.push((Disc, "Change Disc".into()));
                }
                if session.external().is_none() {
                    rows.push((Controls, "Controls".into()));
                } else if cfg!(windows) || session.embedded() {
                    rows.push((Tunnel, "Control Emulator".into()));
                }
                if session.patches().is_some() {
                    rows.push((Patches, "Patches".into()));
                }
                rows.push((Settings, "Game Settings".into()));
                rows.push((Library, "Browse Library".into()));
                rows.push((Exit, "Close Game".into()));
                self.launch_title.as_str()
            }
            Page::Slots(save) => {
                for slot in 1..=psx::STATE_SLOTS as u8 {
                    rows.push((Slot(slot), format!("Slot {slot:02}")));
                }
                if save { "Save State" } else { "Load State" }
            }
            Page::Discs => {
                for (i, (n, _)) in self.quick.discs.iter().enumerate() {
                    rows.push((Insert(i), format!("Insert disc {n}")));
                }
                "Change Disc"
            }
        };
        let n = rows.len();
        if n == 0 {
            self.quick_back();
            return;
        }
        let up = pressed & b::UP != 0 || key(Key::ArrowUp);
        let down = pressed & b::DOWN != 0 || key(Key::ArrowDown);
        self.quick.index = (self.quick.index + n + down as usize - up as usize) % n;
        let mut choose = pressed & b::CROSS != 0 || key(Key::Enter);
        let p = ui.painter().clone();
        p.rect_filled(area, 0., Color32::from_black_alpha(32));
        let group = |action: Action| matches!(action, Controls | Tunnel | Exit);
        let breaks = rows.iter().filter(|(action, _)| group(*action)).count();
        let size = Vec2::new(612., n as f32 * 80. + 316. + breaks as f32 * 29.);
        let k = (area.width() / 2010.).clamp(scale * 0.92, scale * 1.55)
            .min(area.height() * 0.93 / size.y)
            .min(area.width() * 0.85 / size.x);
        let panel = Rect::from_center_size(
            Pos2::new(area.right() - (size.x / 2. + 28.) * k, area.center().y),
            size * k,
        );
        let at = |x: f32, y: f32| panel.min + Vec2::new(x, y) * k;
        let white = Color32::WHITE;
        let gray = Color32::from_gray(200);
        let rule = |y| {
            p.hline(
                at(40., y).x..=at(572., y).x,
                at(0., y).y,
                Stroke::new(k.max(1.), Color32::from_white_alpha(139)),
            );
        };
        let radius = 29. * k;
        for i in (1..=8).rev() {
            let d = i as f32 * 3. * k;
            p.rect_filled(panel.translate(Vec2::Y * 7. * k).expand(d), radius + d,
                Color32::from_black_alpha(9));
        }
        let frost = self.quick.glass.take();
        let opacity = if frost.is_some() { 207 } else { 231 };
        if let Some(glass) = frost {
            p.add(eframe::egui_wgpu::Callback::new_paint_callback(panel, glass));
        }
        p.rect_filled(panel, radius, Color32::from_rgba_unmultiplied(10, 14, 19, opacity));
        crate::carousel::oxide::sheen(&p, panel, radius,
            Color32::from_white_alpha(13), Color32::from_black_alpha(30));
        p.rect_stroke(panel.shrink(2. * k), radius - 2. * k,
            Stroke::new(2. * k, Color32::from_black_alpha(105)), StrokeKind::Inside);
        p.rect_stroke(panel, radius, Stroke::new((1.35 * k).max(1.),
            Color32::from_rgba_unmultiplied(211, 226, 239, 209)), StrokeKind::Inside);
        let f = bold(&p, 42. * k);
        p.text(
            at(42., 60.),
            Align2::LEFT_CENTER,
            crate::ellipsize(&p, title, &f, 528. * k),
            f,
            white,
        );
        let sub = if page == Page::Main {
            self.cards.album_title()
        } else {
            self.launch_title.clone()
        };
        let f = FontId::proportional(27. * k);
        p.text(
            at(42., 108.),
            Align2::LEFT_CENTER,
            crate::ellipsize(&p, &sub, &f, 528. * k),
            f,
            gray,
        );
        rule(146.);
        let moved = ui.input(|i| i.pointer.delta().length_sq() > 0.);
        let thumbs = if matches!(page, Page::Slots(_)) {
            slots.map(|px| toolbar::previews(ui.ctx(), px))
        } else {
            None
        };
        let mut y = 222.;
        for (i, (action, label)) in rows.iter().enumerate() {
            if group(*action) {
                rule(y - 25.5);
                y += 29.;
            }
            let r = Rect::from_center_size(at(306., y), Vec2::new(538., 76.) * k);
            let resp = ui
                .interact(r, ui.scope_id().with(("quick-action", i)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.clicked() || (resp.hovered() && moved) {
                self.quick.index = i;
            }
            if resp.clicked() {
                choose = true;
            }
            if self.quick.index == i {
                focus_ring(&p, r, k);
            }
            let mut fg = white;
            if let Slot(slot) = action {
                let age = slots.and_then(|px| px.state_age(*slot));
                if age.is_none() && page == Page::Slots(false) {
                    fg = Color32::from_gray(120);
                }
                if let Some(Some(t)) = thumbs
                    .as_ref()
                    .and_then(|v| v.get(i))
                    .and_then(|item| item.preview.get())
                {
                    egui::Image::new(t).corner_radius(5. * k).paint_at(
                        ui,
                        Rect::from_center_size(at(103., y), Vec2::new(96., 54.) * k),
                    );
                }
                p.text(
                    at(550., y),
                    Align2::RIGHT_CENTER,
                    age.map(state_age_label).unwrap_or_else(|| "Empty".into()),
                    FontId::proportional(21. * k),
                    gray,
                );
            } else {
                glyph(&p, at(94., y), k, *action, gamepad);
            }
            p.text(
                at(if thumbs.is_some() { 172. } else { 148. }, y),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(31. * k),
                fg,
            );
            y += 80.;
        }
        rule(size.y - 104.);
        for (x, letter, label) in [(190., "A", "Select"), (390., "B", "Back")] {
            let c = at(x, size.y - 52.);
            p.circle_stroke(c, 18. * k, Stroke::new(2. * k, white));
            p.text(c, Align2::CENTER_CENTER, letter, bold(&p, 23. * k), white);
            p.text(
                c + Vec2::X * 32. * k,
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(26. * k),
                white,
            );
            let r = Rect::from_center_size(c + Vec2::X * 50. * k, Vec2::new(158., 65.) * k);
            if ui
                .interact(
                    r,
                    ui.scope_id().with(("quick-hint", letter)),
                    Sense::click(),
                )
                .clicked()
            {
                if letter == "B" {
                    self.quick_back();
                    return;
                }
                choose = true;
            }
        }
        if !choose {
            return;
        }
        let action = rows[self.quick.index].0;
        match action {
            Save | Load | Disc => {
                self.quick.parent = self.quick.index;
                self.quick.index = 0;
                self.quick.page = match action {
                    Disc => Page::Discs,
                    _ => Page::Slots(action == Save),
                };
            }
            Slot(n) => {
                if let Some(px) = slots {
                    let save = page == Page::Slots(true);
                    if !save && px.state_age(n).is_none() {
                        return;
                    }
                    px.set_quick_slot(n);
                    px.request_state(if save {
                        psx::StateReq::Save(n)
                    } else {
                        psx::StateReq::Load(n)
                    });
                    self.quick_back();
                }
            }
            Insert(i) => {
                if let Some(ds) = session.dc() {
                    ds.request_disc(self.quick.discs[i].1.clone());
                }
                self.quick_back();
            }
            Controls => {
                // Keep the quick menu as the owner of the pause across child views.
                self.mapping.resume = false;
                self.mapping.open = true;
            }
            Settings => self.render_open = true,
            // The game waits for this menu, which is there again afterwards.
            Patches => self.open_patches(),
            Library => {
                self.viewport_dismissed = true;
                self.game_fs = false;
                self.input_tun = false;
            }
            Tunnel => {
                self.close_quick();
                self.toggle_input_tunnel();
            }
            Exit => {
                self.quick.resume = false;
                self.close_quick();
                self.stop_session();
            }
            Resume => self.quick_back(),
        }
    }
}


#[test]
fn close_game_is_one_selection_from_the_main_menu() {
    let mut view = EmuView::with_sections(Vec::new(), None);
    view.session = Some(Session::Cps(super::cps::Session::dummy("test.zip".into())));
    view.quick_back();
    assert!(view.quick_open() && view.session.as_ref().unwrap().is_paused());
    let ctx = egui::Context::default();
    let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920., 1080.));
    let events = [Key::ArrowUp, Key::Enter].map(|key| egui::Event::Key {
        key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default(),
    }).to_vec();
    let _ = ctx.run_ui(egui::RawInput { screen_rect: Some(area), events, ..Default::default() }, |ui| {
        view.quick_menu(ui, area, true, 1., egui::TextureId::Managed(0));
    });
    assert!(!view.quick_open());
    assert!(!view.session.as_ref().unwrap().is_paused());
    assert!(!view.take_close_request());
}
