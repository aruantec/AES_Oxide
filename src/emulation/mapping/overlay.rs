use super::controller::{ICE, Layout, Pose, accent, glow, symbol};
use super::{INPUT, NONE, Router, strength};
use crate::settings::{PadMap, PadProfile, PadProfiles};
use eframe::egui::{
    self, Align2, Color32 as C, FontId, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder,
    Vec2, vec2,
};
use std::f32::consts::PI;

const TXT: C = C::from_rgb(237, 244, 250);
const SUB: C = C::from_rgb(166, 185, 202);
const BORDER: C = C::from_rgb(63, 77, 89);
const GLASS: C = C::from_rgba_premultiplied(17, 23, 29, 211);

const PS_NAMES: [&str; 18] = [
    "Create",
    "L3 / Left click",
    "R3 / Right click",
    "Options",
    "D-Pad Up",
    "D-Pad Right",
    "D-Pad Down",
    "D-Pad Left",
    "L2",
    "R2",
    "L1",
    "R1",
    "Triangle",
    "Circle",
    "Cross",
    "Square",
    "Left Stick",
    "Right Stick",
];

pub(crate) fn ice_surface(p: &Painter, area: Rect, opacity: u8) {
    // Limit even white gameplay to a faint silhouette. Broad washes
    // soften the surface without sampling or copying the game texture.
    p.rect_filled(area, 0., C::from_rgba_unmultiplied(11, 21, 33, opacity));
    for (center, tint) in [
        (area.left_top(), C::from_rgba_unmultiplied(152, 206, 236, 43)),
        (area.right_bottom(), C::from_rgba_unmultiplied(113, 182, 232, 34)),
    ] {
        glow(p, center, area.size() * 0.86, tint);
    }
}

pub(crate) fn ice_controls(ui: &mut Ui, radius: f32) {
    let tint = crate::song_tint(ui.ctx());
    let visuals = ui.visuals_mut();
    visuals.override_text_color = Some(TXT);
    visuals.widgets.inactive.weak_bg_fill = C::from_rgb(13, 19, 25);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1., BORDER);
    visuals.widgets.inactive.corner_radius = radius.into();
    visuals.widgets.hovered.weak_bg_fill = tint.map_or(C::from_rgb(39, 59, 76), |c| C::from_gray(24).lerp_to_gamma(c, 0.18));
    visuals.widgets.hovered.bg_stroke = Stroke::new(1., tint.unwrap_or(ICE));
    visuals.selection.bg_fill = tint.map_or(C::from_rgb(40, 84, 116), |c| C::from_gray(24).lerp_to_gamma(c, 0.35));
}

pub(crate) fn settings_controls(ui: &mut Ui, radius: f32) {
    let accent = ui.visuals().selection.stroke.color;
    let v = ui.visuals_mut();
    v.widgets.inactive.weak_bg_fill = C::from_gray(21);
    v.widgets.inactive.bg_stroke = Stroke::new(1., C::from_gray(76));
    v.widgets.inactive.corner_radius = radius.into();
    v.widgets.hovered.weak_bg_fill = C::from_gray(32).lerp_to_gamma(accent, 0.1);
    v.widgets.hovered.bg_stroke = Stroke::new(1., accent);
    v.selection.bg_fill = C::from_gray(30).lerp_to_gamma(accent, 0.25);
    v.popup_shadow.color = C::from_black_alpha(115);
    v.window_fill = C::from_gray(22);
}

/// An item can be activated by its popup button or by stepping a closed field.
pub(crate) struct ComboItem {
    button: Option<egui::Response>,
    clicked: bool,
    changed: bool,
}

impl ComboItem {
    pub(crate) fn clicked(&self) -> bool { self.clicked }
    pub(crate) fn changed(&self) -> bool { self.changed }
    pub(crate) fn on_hover_text(mut self, text: &str) -> Self {
        self.button = self.button.map(|b| b.on_hover_text(text));
        self
    }
}

#[derive(Default)]
pub(crate) struct ComboItems<'a> {
    popup: Option<&'a mut Ui>,
    enabled: Vec<(egui::Id, Rect)>,
    count: usize,
    selected: Option<usize>,
    activate: Option<usize>,
}

impl ComboItems<'_> {
    pub(crate) fn close(&mut self) {
        if let Some(ui) = &mut self.popup { ui.close(); }
    }

    #[cfg(test)]
    fn clip_rect(&self) -> Rect { self.popup.as_ref().unwrap().clip_rect() }

    pub(crate) fn selectable_label<'a>(&mut self, selected: bool, label: impl egui::IntoAtoms<'a>) -> ComboItem {
        let button = self.popup.as_mut().map(|ui| ui.selectable_label(selected, label));
        let clicked = button.as_ref().map_or(self.activate == Some(self.count), |b| b.clicked());
        if let Some(b) = &button {
            self.enabled.push((b.id, b.rect));
            if clicked { self.close(); }
        }
        if selected { self.selected = Some(self.count); }
        self.count += 1;
        ComboItem { button, clicked, changed: false }
    }

    pub(crate) fn selectable_value<'a, T: PartialEq>(&mut self, current: &mut T, value: T,
                                                    label: impl egui::IntoAtoms<'a>) -> ComboItem {
        let mut item = self.selectable_label(*current == value, label);
        if item.clicked() && *current != value {
            *current = value;
            item.changed = true;
        }
        item
    }

    pub(crate) fn disabled(&mut self, selected: bool, label: &str) {
        if let Some(ui) = &mut self.popup {
            ui.add_enabled(false, egui::Button::selectable(selected, label));
        }
    }

    fn navigate(self, opening: bool) {
        let Some(ui) = self.popup else { return };
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            ui.close();
            return;
        }
        let focused = ui.memory(|m| m.focused());
        let index = self.enabled.iter().position(|v| Some(v.0) == focused).or(self.selected);
        if let Some(step) = ArrowStep::take(ui) {
            if let Some(next) = step.target(index, self.count) {
                let (id, rect) = self.enabled[next];
                ui.memory_mut(|m| m.request_focus(id));
                ui.scroll_to_rect(rect, None);
            }
        } else if opening && let Some(i) = self.selected {
            ui.scroll_to_rect(self.enabled[i].1, Some(egui::Align::Center));
        }
    }
}

struct ArrowStep { up: usize, down: usize }

impl ArrowStep {
    fn take(ui: &Ui) -> Option<Self> {
        use egui::{Key, Modifiers};
        let step = ui.input_mut(|i| Self {
            up: i.count_and_consume_key(Modifiers::NONE, Key::ArrowUp),
            down: i.count_and_consume_key(Modifiers::NONE, Key::ArrowDown),
        });
        if step.up + step.down == 0 { return None; }
        ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
        ui.ctx().request_repaint();
        Some(step)
    }

    fn target(&self, index: Option<usize>, count: usize) -> Option<usize> {
        let last = count.checked_sub(1)?;
        Some(index.map_or(if self.down > 0 { 0 } else { last },
            |i| (i + self.down).saturating_sub(self.up).min(last)))
    }
}

pub(crate) fn show_combo<'a>(ui: &mut Ui, salt: impl egui::AsIdSalt,
    configure: impl FnOnce(egui::ComboBox<'a>) -> egui::ComboBox<'a>,
    mut items: impl FnMut(&mut ComboItems<'_>)) -> egui::Response {
    // Match ComboBox's IdSalt wrapping so only the opening frame recenters.
    let id = ui.make_persistent_id(egui::IdSalt::new(&salt));
    let was_open = egui::ComboBox::is_open(ui.ctx(), id);
    let result = configure(egui::ComboBox::from_id_salt(salt)).show_ui(ui, |ui| {
        let mut list = ComboItems { popup: Some(ui), ..Default::default() };
        items(&mut list);
        list.navigate(!was_open);
    });
    let mut button = result.response;
    if result.inner.is_some() {
        if !egui::ComboBox::is_open(ui.ctx(), id) { button.request_focus(); }
    } else if button.enabled() && !egui::Popup::is_any_open(ui.ctx())
        && (button.has_focus() || (button.hovered() && ui.memory(|m| m.focused().is_none())))
        && let Some(step) = ArrowStep::take(ui)
    {
        button.request_focus();
        // Only on a keypress, enumerate enabled choices without building a
        // popup. Replay the same handlers for exactly one changed choice.
        let mut list = ComboItems::default();
        items(&mut list);
        let activate = step.target(list.selected, list.count);
        if activate.is_some() && activate != list.selected {
            items(&mut ComboItems { activate, ..Default::default() });
            button.mark_changed();
        }
    }
    button
}

/// Full-size field for controller mapping and metadata editing.
pub(crate) fn ice_combo(ui: &mut Ui, r: Rect, k: f32, id: &str, current: &str,
    items: impl FnMut(&mut ComboItems<'_>)) -> egui::Response {
    combo_field(ui, r, k, id, current, false, items)
}

/// Fit the same control to the smaller fixed rows in the global settings tabs.
pub(crate) fn settings_combo(ui: &mut Ui, r: Rect, s: f32, id: &str, current: &str,
    items: impl FnMut(&mut ComboItems<'_>)) -> egui::Response {
    combo_field(ui, r, s, id, current, true, items)
}

fn combo_field(ui: &mut Ui, r: Rect, k: f32, id: &str, current: &str, compact: bool,
    items: impl FnMut(&mut ComboItems<'_>)) -> egui::Response {
    let mut row = ui.new_child(
        UiBuilder::new()
            .id_salt(id)
            .max_rect(r)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    row.style_mut().override_font_id = Some(FontId::proportional((19. * k).max(10.)));
    row.spacing_mut().interact_size.y = r.height();
    row.spacing_mut().button_padding = vec2(13., 4.) * k;
    row.spacing_mut().icon_width = 18. * k;
    row.spacing_mut().combo_width = r.width();
    let mut height = (340. * k).max(140.);
    let compact_font = FontId::proportional((r.height() - 12. * k).min(18. * k));
    if compact {
        row.style_mut().override_font_id = Some(compact_font.clone());
        row.spacing_mut().button_padding = vec2(8., 1.) * k;
        row.spacing_mut().icon_width = 14. * k;
        row.spacing_mut().icon_spacing = 4. * k;
        let screen = ui.ctx().content_rect();
        let room = (r.top() - screen.top()).max(screen.bottom() - r.bottom());
        height = (6. * r.height()).min((room - 24.).max(r.height()));
    }
    if compact {
        settings_controls(&mut row, 7. * k);
    } else {
        ice_controls(&mut row, 11. * k);
    }
    let mut items = items;
    show_combo(&mut row, id, |combo| combo.selected_text(current).truncate().width(r.width()).height(height), |list| {
        if let Some(ui) = &mut list.popup {
            if compact {
                ui.style_mut().override_font_id = Some(compact_font.clone());
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                ui.spacing_mut().button_padding = vec2(5., 1.) * k;
                ui.spacing_mut().interact_size.y = r.height();
                ui.spacing_mut().item_spacing.y = 0.;
            } else {
                ui.spacing_mut().interact_size.y = (34. * k).max(21.);
            }
        }
        items(list);
    })
}

pub(crate) struct Editor {
    pub open: bool,
    pub resume: bool,
    pad: usize,
    selected: usize,
    pending: Option<u8>,
    pose: Pose,
    transition: Option<f32>,
    tilted: [[bool; 2]; 4],
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            open: false,
            resume: false,
            pad: 0,
            selected: 14,
            pending: None,
            pose: Pose::default(),
            transition: None,
            tilted: Default::default(),
        }
    }
}

#[derive(Clone)]
struct Canvas {
    p: Painter,
    origin: Pos2,
    k: f32,
    ps: bool,
}

impl Canvas {
    fn xy(&self, x: f32, y: f32) -> Pos2 {
        self.origin + vec2(x, y) * self.k
    }
    fn rect(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(self.xy(x, y), vec2(w, h) * self.k)
    }
    fn panel(&self, r: Rect, radius: f32, fill: C, edge: C) {
        self.p.rect_filled(r, radius * self.k, fill);
        self.p.rect_stroke(
            r,
            radius * self.k,
            Stroke::new((1.4 * self.k).max(0.8), edge),
            StrokeKind::Inside,
        );
    }
    fn text(&self, pos: Pos2, anchor: Align2, label: &str, size: f32, color: C) {
        self.p.text(
            pos,
            anchor,
            label,
            FontId::proportional((size * self.k).max(9.)),
            color,
        );
    }
    fn title(&self, x: f32, y: f32, label: &str, size: f32, color: C) {
        self.text(self.xy(x, y), Align2::LEFT_CENTER, label, size, color);
    }
    fn line(&self, a: Pos2, b: Pos2, c: C) {
        self.p.line_segment([a, b], Stroke::new(self.k.max(0.9), c));
    }
    fn action(&self, ui: &Ui, r: Rect, name: &str, primary: bool, enabled: bool) -> bool {
        let response = ui.interact(
            r,
            ui.scope_id().with(name),
            if enabled { Sense::click() } else { Sense::hover() },
        );
        let hover = enabled && response.hovered();
        let fill = if primary && enabled {
            if hover { TXT } else { crate::song_tint(ui.ctx()).unwrap_or(ICE) }
        } else if hover {
            C::from_rgb(47, 65, 80)
        } else {
            GLASS
        };
        self.panel(
            r,
            12.,
            fill,
            if hover || primary && enabled { crate::song_tint(ui.ctx()).unwrap_or(ICE) } else { BORDER },
        );
        let ink = if !enabled {
            C::from_gray(115)
        } else if primary {
            C::from_gray(15)
        } else {
            TXT
        };
        if enabled && primary {
            glow(
                &self.p,
                r.center_top() + vec2(0., 2.) * self.k,
                vec2(70., 7.) * self.k,
                TXT,
            );
        }
        self.text(r.center(), Align2::CENTER_CENTER, name, 19., ink);
        if enabled {
            response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
        } else {
            false
        }
    }
    fn combo(&self, ui: &mut Ui, r: Rect, id: &str, current: &str, items: impl FnMut(&mut ComboItems<'_>)) {
        ice_combo(ui, r, self.k, id, current, items);
    }
    fn platform_icon(&self, ui: &Ui, ps: bool, active: bool) -> bool {
        let r = self.rect(if ps { 451. } else { 375. }, 7., 66., 62.);
        let name = if ps { "PlayStation layout" } else { "Xbox layout" };
        let hit = ui
            .interact(r, ui.scope_id().with(("layout", ps)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(name);
        hit.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, name));
        let p = &self.p;
        let ink = if active {
            TXT
        } else if hit.hovered() || hit.has_focus() {
            crate::song_tint(ui.ctx()).unwrap_or(ICE)
        } else {
            C::from_rgb(123, 143, 161)
        };
        let k = self.k;
        let at = |x: f32, y: f32| r.center() + vec2(x, y) * k;
        if active {
            glow(
                p,
                r.center(),
                vec2(36., 32.) * k,
                crate::song_tint(ui.ctx()).unwrap_or(C::from_rgb(91, 177, 243)).gamma_multiply(92. / 255.),
            );
            p.line_segment([at(-14., 29.), at(14., 29.)], Stroke::new(2. * k, crate::song_tint(ui.ctx()).unwrap_or(ICE)));
            glow(p, at(0., 29.), vec2(26., 5.) * k, crate::song_tint(ui.ctx()).unwrap_or(ICE).gamma_multiply(0.58));
        }
        if ps {
            // Upright P and the split, foreshortened S underneath.
            let polygon = |pts: &[(f32, f32)]| {
                p.add(egui::Shape::convex_polygon(
                    pts.iter().map(|&(x, y)| at(x, y)).collect(),
                    ink,
                    Stroke::NONE,
                ));
            };
            polygon(&[(-6., -18.), (1., -16.), (1., 18.), (-6., 15.)]);
            polygon(&[
                (-1., -16.6),
                (8., -13.6),
                (11., -11.),
                (8., -9.),
                (5., -10.),
                (3., -12.),
                (-1., -13.),
            ]);
            polygon(&[
                (4., -11.),
                (9., -13.),
                (12., -10.),
                (13., -5.),
                (12., -1.),
                (10., 1.),
                (7., 1.),
                (4., 0.),
            ]);
            for side in [-1., 1.] {
                let x = if side < 0. { -8. } else { 3. };
                let y = if side < 0. { 6. } else { 10. };
                let path = |dx: f32, dy: f32| at(x + dx * side, y + dy * side);
                let pts = vec![
                    path(0., -4.),
                    path(7., -6.),
                    path(12., -6.),
                    path(17., -4.8),
                    path(18., -3.6),
                    path(15., -2.),
                    path(0., 3.2),
                ];
                p.add(egui::Shape::line(pts, Stroke::new(3.4 * k, ink)));
            }
        } else {
            p.circle_filled(r.center(), 18. * k, ink);
            let cut = C::from_rgb(12, 25, 36);
            for side in [-1., 1.] {
                let mut m = egui::Mesh::default();
                for i in 0..=32 {
                    let t = i as f32 / 32.;
                    let x = side * (-11.3 + 25. * t);
                    let y = -14. + 27. * t * t + 3.4 * (t * PI).sin();
                    let width = (PI * t).sin() * 3.2;
                    m.colored_vertex(at(x - width, y), cut);
                    m.colored_vertex(at(x + width, y), cut);
                    if i > 0 {
                        let j = i * 2;
                        m.add_triangle(j - 2, j - 1, j);
                        m.add_triangle(j - 1, j, j + 1);
                    }
                }
                p.add(m);
            }
        }
        hit.clicked()
    }

    fn badge(&self, center: Pos2, index: usize) {
        let c = accent(index, self.ps);
        if self.ps && (12..=15).contains(&index) {
            symbol(&self.p, center, index, 11. * self.k, c);
            return;
        }
        let tag = if self.ps && matches!(index, 0 | 3 | 8..=11) {
            match index {
                0 => "CR",
                3 => "OP",
                _ => PS_NAMES[index],
            }
        } else {
            [
                "SEL", "L3", "R3", "ST", "", "", "", "", "LT", "RT", "LB", "RB", "Y", "B", "A", "X", "L",
                "R",
            ][index]
        };
        self.p.circle(
            center,
            15. * self.k,
            C::from_rgb(10, 14, 18),
            Stroke::new(1.7 * self.k, c),
        );
        if (4..8).contains(&index) {
            let d = Vec2::angled((index as f32 - 5.) * std::f32::consts::FRAC_PI_2);
            let tip = center + d * 7. * self.k;
            for v in [-d * 14., -d * 6. + d.rot90() * 6., -d * 6. - d.rot90() * 6.] {
                self.p
                    .line_segment([tip, tip + v * self.k], Stroke::new(1.9 * self.k, c));
            }
            return;
        }
        self.text(
            center,
            Align2::CENTER_CENTER,
            tag,
            if index == 0 {
                11.
            } else if tag.len() == 2 {
                14.
            } else {
                20.
            },
            c,
        );
    }
}

impl Editor {
    fn select(&mut self, pad: usize, index: usize) {
        if (self.pad, self.selected) != (pad, index) {
            self.pending = None;
            self.pad = pad;
            self.selected = index;
        }
    }

    fn listen(&mut self, router: &Router) {
        for (i, s) in router.samples.iter().enumerate() {
            for j in 0..2 {
                let v = strength(s.sticks[j]);
                if !self.tilted[i][j] && v > 0.36 {
                    self.select(i, 16 + j);
                    self.tilted[i][j] = true;
                } else if v < 0.12 {
                    self.tilted[i][j] = false;
                }
            }
            if s.pressed != 0 {
                self.select(i, s.pressed.trailing_zeros() as usize);
            }
        }
    }

    fn sidebar(&mut self, ui: &mut Ui, c: &Canvas, router: &Router, bank: &mut PadProfiles) -> bool {
        let mut changed = false;
        c.panel(c.rect(24., 98., 260., 630.), 19., GLASS, BORDER);
        c.title(44., 128., "Profile", 21., TXT);
        let mut index = bank.active;
        c.combo(
            ui,
            c.rect(40., 153., 228., 46.),
            "profiles",
            &bank.profiles[index].name,
            |ui| {
                for (n, item) in bank.profiles.iter().enumerate() {
                    ui.selectable_value(&mut index, n, &item.name);
                }
            },
        );
        if index != bank.active {
            bank.active = index;
            self.pending = None;
            changed = true;
        }
        c.line(c.xy(43., 221.), c.xy(265., 221.), BORDER);
        c.title(44., 249., "Controllers", 20., TXT);
        for i in 0..4 {
            let r = c.rect(38., 272. + i as f32 * 54., 232., 48.);
            let hit = ui
                .interact(r, ui.scope_id().with(("controller", i)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if hit.clicked() {
                self.select(i, self.selected);
            }
            let active = i == self.pad;
            if active || hit.hovered() {
                c.panel(
                    r,
                    10.,
                    if active {
                        crate::song_tint(ui.ctx()).map_or(C::from_rgb(47, 74, 96), |c| C::from_gray(24).lerp_to_gamma(c, 0.3))
                    } else {
                        C::from_rgb(27, 38, 49)
                    },
                    if active { crate::song_tint(ui.ctx()).unwrap_or(ICE) } else { BORDER },
                );
            }
            let pos = r.left_center();
            let online = router.devices[i].is_some();
            c.p.circle_filled(
                pos + vec2(21., 0.) * c.k,
                4.5 * c.k,
                if online {
                    C::from_rgb(116, 235, 166)
                } else {
                    C::from_gray(101)
                },
            );
            c.text(
                pos + vec2(39., 0.) * c.k,
                Align2::LEFT_CENTER,
                &format!("Pad {}", i + 1),
                20.,
                TXT,
            );
            c.text(
                r.right_center() - vec2(14., 0.) * c.k,
                Align2::RIGHT_CENTER,
                if online { "Connected" } else { "Offline" },
                15.,
                SUB,
            );
        }
        c.line(c.xy(43., 506.), c.xy(265., 506.), BORDER);
        let room = bank.profiles.len() < 32;
        let new = c.action(ui, c.rect(40., 528., 228., 48.), "New Profile", false, room);
        let copy = c.action(ui, c.rect(40., 590., 228., 48.), "Duplicate", false, room);
        if new || copy {
            let mut profile = if new {
                PadProfile::default()
            } else {
                bank.profiles[bank.active].clone()
            };
            profile.name = format!("Profile {}", bank.profiles.len() + 1);
            bank.active = bank.profiles.len();
            bank.profiles.push(profile);
            self.pending = None;
            changed = true;
        }
        if c.action(ui, c.rect(40., 652., 228., 48.), "Reset Pad", false, true) {
            bank.profiles[bank.active].pads[self.pad] = PadMap::default();
            self.pending = None;
            changed = true;
        }
        changed
    }

    fn diagram(&mut self, ui: &Ui, c: &Canvas, router: &Router) {
        let sample = router.samples[self.pad];
        self.pose.update(sample, self.selected, ui.input(|i| i.stable_dt));
        let anchors = self.pose.draw(&c.p, c.xy(861., 350.), c.k, self.selected);
        // Control, label, left, top, width, height. The label and its actual
        // physical hit target share the same selection, including while tilted.
        let labels = [
            (8, "LT / L2", 386., 108., 116., 38.),
            (10, "LB / L1", 386., 153., 116., 38.),
            (9, "RT / R2", 1218., 108., 116., 38.),
            (11, "RB / R1", 1218., 153., 116., 38.),
            (0, "Select", 757., 132., 94., 36.),
            (3, "Start", 871., 132., 94., 36.),
            (16, "Left Stick", 310., 221., 194., 44.),
            (1, "Left click", 310., 272., 194., 42.),
            (4, "D-Pad Up", 310., 337., 194., 44.),
            (7, "D-Pad Left", 310., 389., 194., 44.),
            (5, "D-Pad Right", 310., 441., 194., 44.),
            (6, "D-Pad Down", 310., 493., 194., 44.),
            (12, "Y / Triangle", 1218., 213., 233., 48.),
            (15, "X / Square", 1218., 269., 233., 48.),
            (13, "B / Circle", 1218., 325., 233., 48.),
            (14, "A / Cross", 1218., 381., 233., 48.),
            (17, "Right Stick", 1218., 453., 233., 44.),
            (2, "Right click", 1218., 505., 233., 42.),
        ];
        // The left callouts change order as the D-pad and stick trade
        // places. Fade them through the crossover to avoid crossed leaders.
        let mut moving = c.clone();
        let opacity = ((self.pose.layout.0 - 0.5).abs() * 3. - 0.5).clamp(0., 1.);
        moving.p.multiply_opacity(opacity);
        for (i, label, x, y, w, h) in labels {
            let c = if matches!(i, 1 | 4..=7 | 16) { &moving } else { c };
            let label = if c.ps && matches!(i, 0 | 3 | 8..=15) {
                PS_NAMES[i]
            } else {
                label
            };
            let y = match (c.ps, i) {
                (true, 4..=7) => y - 116.,
                (true, 1 | 16) => y + 232.,
                _ => y,
            };
            let x = match i {
                0 => x - 36. * self.pose.layout.0,
                3 => x + 36. * self.pose.layout.0,
                _ => x,
            };
            let r = c.rect(x, y, w, h);
            let hit = ui
                .interact(r, ui.scope_id().with(("tag", i)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let point = anchors[i];
            let mut clicked = hit.clicked();
            if i < 16 {
                let radius = match i {
                    1 | 2 => 39.,
                    4..=7 => 14.,
                    0 | 3 => 17.,
                    _ => 21.,
                };
                let button = ui
                    .interact(
                        Rect::from_center_size(point, Vec2::splat(2. * radius * c.k)),
                        ui.scope_id().with(("key", i)),
                        Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                clicked |= button.clicked();
            }
            if clicked {
                self.select(self.pad, i);
            }
            let active = i == self.selected || (i < 16 && sample.held & (1 << i) != 0);
            let edge = if active {
                accent(i, c.ps)
            } else if hit.hovered() {
                TXT
            } else {
                C::from_rgb(100, 119, 135)
            };
            let left = x < 730.;
            let menu = i == 0 || i == 3;
            let source = if menu {
                r.center_bottom()
            } else if left {
                r.right_center()
            } else {
                r.left_center()
            };
            let line = if active {
                edge
            } else {
                C::from_rgba_unmultiplied(197, 218, 235, 145)
            };
            // Only the selected direction and stick mode need their own line.
            if !matches!(i, 1 | 2 | 4..=7 | 16 | 17)
                || active
                || (i == 16 && self.selected != 1)
                || (i == 17 && self.selected != 2)
                || (i == 7 && !(4..=7).contains(&self.selected))
            {
                let dir = if menu {
                    vec2(0., -1.)
                } else if left {
                    vec2(-1., 0.)
                } else {
                    vec2(1., 0.)
                };
                let offset = match i {
                    1 | 2 | 16 | 17 => 40.,
                    4..=7 => 10.,
                    8..=11 => 5.,
                    0 | 3 => 16.,
                    _ => 24.,
                };
                let end = if i == 15 {
                    point + vec2(17., -17.) * c.k
                } else {
                    point + dir * offset * c.k
                };
                let elbow = if menu {
                    Pos2::new(source.x, end.y - 32. * c.k)
                } else {
                    Pos2::new(
                        end.x + dir.x * ((end.y - source.y).abs().min(64. * c.k) + 14. * c.k),
                        source.y,
                    )
                };
                if i == 15 {
                    // Route above the adjacent B key.
                    let bend = end + vec2(15., -14.) * c.k;
                    let turn = Pos2::new(source.x - 50. * c.k, bend.y);
                    c.line(source, turn, line);
                    c.line(turn, bend, line);
                    c.line(bend, end, line);
                } else {
                    c.line(source, elbow, line);
                    c.line(elbow, end, line);
                }
                c.p.circle_filled(end, 3.3 * c.k, if active { edge } else { TXT });
            }
            c.panel(
                r,
                12.,
                if active {
                    C::from_rgb(34, 54, 70)
                } else {
                    C::from_rgba_unmultiplied(14, 20, 26, 219)
                },
                edge,
            );
            if w > 120. {
                c.badge(r.left_center() + vec2(27., 0.) * c.k, i);
                c.text(
                    r.left_center() + vec2(54., 0.) * c.k,
                    Align2::LEFT_CENTER,
                    label,
                    19.,
                    TXT,
                );
            } else {
                c.text(r.center(), Align2::CENTER_CENTER, label, 18., TXT);
            }
        }
    }

    fn assignment(&mut self, ui: &mut Ui, c: &Canvas, map: &mut PadMap, targets: [&str; 16]) -> bool {
        c.panel(c.rect(308., 585., 1145., 143.), 18., GLASS, BORDER);
        c.title(332., 615., "Button Assignment", 22., TXT);
        c.title(
            574.,
            615.,
            "Press a button or select a control on the diagram.",
            18.,
            SUB,
        );
        c.line(c.xy(330., 640.), c.xy(1430., 640.), BORDER);
        let i = self.selected;
        let src = c.rect(332., 656., 261., 52.);
        c.panel(src, 12., C::from_rgb(10, 16, 22), accent(i, c.ps));
        glow(
            &c.p,
            src.center_bottom(),
            vec2(115., 6.) * c.k,
            C::from_rgb(255, 201, 128),
        );
        c.badge(src.left_center() + vec2(30., 0.) * c.k, i);
        c.text(
            src.left_center() + vec2(62., 0.) * c.k,
            Align2::LEFT_CENTER,
            if c.ps { PS_NAMES[i] } else { INPUT[i] },
            20.,
            TXT,
        );
        let head = c.xy(659., 682.);
        for v in [vec2(-33., 0.), vec2(-10., -10.), vec2(-10., 10.)] {
            c.p.line_segment([head + v * c.k, head], Stroke::new(2. * c.k, TXT));
        }
        let current = if i >= 16 {
            (i ^ usize::from(map.swap_sticks)) as u8
        } else {
            map.buttons[i]
        };
        let name = |v: u8| {
            if v == 16 || v == 17 {
                INPUT[v as usize]
            } else {
                targets
                    .get(v as usize)
                    .copied()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Unassigned")
            }
        };
        let mut chosen = self.pending.unwrap_or(current);
        c.combo(ui, c.rect(693., 656., 340., 52.), "assign", name(chosen), |ui| {
            if i >= 16 {
                for j in [16, 17] {
                    ui.selectable_value(&mut chosen, j, name(j));
                }
            } else {
                ui.selectable_value(&mut chosen, NONE, "Unassigned");
                for j in [14, 13, 15, 12, 10, 11, 8, 9, 0, 3, 1, 2, 4, 7, 5, 6] {
                    if !targets[j as usize].is_empty() {
                        ui.selectable_value(&mut chosen, j, name(j));
                    }
                }
            }
        });
        self.pending = (chosen != current).then_some(chosen);
        if c.action(
            ui,
            c.rect(1084., 656., 154., 52.),
            "Cancel",
            false,
            self.pending.is_some(),
        ) {
            self.pending = None;
        }
        if c.action(
            ui,
            c.rect(1256., 656., 172., 52.),
            "Apply",
            true,
            self.pending.is_some(),
        ) {
            if i >= 16 {
                map.swap_sticks = i != chosen as usize;
            } else {
                map.buttons[i] = chosen;
            }
            self.pending = None;
            return true;
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::emulation) fn show(
        &mut self,
        parent: &mut Ui,
        area: Rect,
        router: &Router,
        bank: &mut PadProfiles,
        targets: [&str; 16],
        interactive: bool,
        alpha: f32,
    ) -> bool {
        if !area.is_positive() {
            return false;
        }
        if bank.profiles.is_empty() {
            *bank = PadProfiles::default();
        }
        if bank.active >= bank.profiles.len() {
            bank.active = 0;
        }
        let mut ui = parent.new_child(UiBuilder::new().id_salt("mapping-overlay").max_rect(area));
        ui.set_clip_rect(area.intersect(parent.clip_rect()));
        ui.set_opacity(alpha);
        if !interactive {
            ui.disable();
        } else {
            self.listen(router);
        }
        ui.interact(area, ui.scope_id().with("shade"), Sense::click());
        let k = (area.width() / 1480.).min(area.height() / 752.);
        let body = Canvas {
            p: ui.painter().clone(),
            ps: bank.playstation,
            origin: area.center() - vec2(740., 376.) * k,
            k,
        };
        // One translucent surface, clipped to the actual game viewport. The header
        // spans it even when the controller needs horizontal or vertical padding.
        let c = Canvas {
            p: body.p.clone(),
            origin: area.min,
            ps: bank.playstation,
            k,
        };
        ice_surface(&c.p, area, 244);
        let header = Rect::from_min_size(area.min, vec2(area.width(), 76. * k));
        c.p.rect_filled(header, 0., C::from_black_alpha(56));
        glow(
            &c.p,
            body.xy(861., 298.),
            vec2(538., 276.) * k,
            C::from_rgba_unmultiplied(61, 99, 136, 135),
        );
        c.line(header.left_bottom(), header.right_bottom(), BORDER);
        crate::transport::icon_mapping(&c.p, c.rect(25., 14., 48., 48.), true, 1.);
        c.title(87., 38., "Controller Mapping", 27., TXT);
        let previous = bank.playstation;
        let progress = self.transition.get_or_insert(u8::from(previous) as f32);
        for ps in [false, true] {
            if c.platform_icon(&ui, ps, previous == ps) {
                bank.playstation = ps;
            }
        }
        let delta = ui.input(|i| i.stable_dt.min(0.08)) / 0.34;
        *progress = (*progress + if bank.playstation { delta } else { -delta }).clamp(0., 1.);
        let t = *progress;
        self.pose.layout = Layout(t * t * (3. - 2. * t));
        let status = if router.devices[self.pad].is_some() {
            "Connected"
        } else {
            "Offline"
        };
        c.text(
            header.right_center() - vec2(30. * k, 0.),
            Align2::RIGHT_CENTER,
            &format!("Pad {}   /   {status}", self.pad + 1),
            18.,
            SUB,
        );
        let c = Canvas {
            ps: self.pose.layout.ps(),
            ..body
        };
        let mut changed = previous != bank.playstation;
        #[cfg(windows)]
        {
            use crate::settings::PadSource::*;
            let source = &mut bank.profiles[bank.active].source;
            let name = match *source {
                Auto => router.auto_label(),
                XInput => "XInput",
                DirectInput => "DirectInput",
                WindowsGamingInput => "Windows Gaming Input",
            };
            let header_canvas = Canvas { origin: area.min, ..c.clone() };
            header_canvas.title(561., 38., "Input", 18., SUB);
            header_canvas.combo(&mut ui, header_canvas.rect(626., 15., 360., 46.), "pad-source", name, |ui| {
                for (value, label) in [(Auto,"Auto"), (XInput,"XInput"), (DirectInput,"DirectInput"), (WindowsGamingInput,"Windows Gaming Input")] {
                    if ui.selectable_value(source, value, label).changed() {
                        changed = true;
                        self.pending = None;
                        ui.close();
                    }
                }
            });
        }
        changed |= self.sidebar(&mut ui, &c, router, bank);
        self.diagram(&ui, &c, router);
        changed |= self.assignment(
            &mut ui,
            &c,
            &mut bank.profiles[bank.active].pads[self.pad],
            targets,
        );
        ui.ctx().request_repaint();
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_dropdown_steps_only_the_active_field_without_opening() {
        use egui::{Event, Key, Modifiers};
        for compact in [true, false] {
            let ctx = egui::Context::default();
            let rect = Rect::from_min_size(egui::pos2(32., 48.), vec2(240., 32.));
            let mut selected = [0, 0];
            let mut frame = |events| {
                let mut ids = [egui::Id::NULL; 2];
                let _ = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                    for (n, current) in selected.iter_mut().enumerate() {
                        let r = rect.translate(vec2(0., n as f32 * 60.));
                        let response = combo_field(ui, r, 1., ["first", "second"][n], "Current", compact, |list| {
                            list.selectable_value(current, 0, "One");
                            list.disabled(false, "Unavailable");
                            if list.selectable_label(*current == 2, "Three").clicked() {
                                *current = 2;
                                list.close();
                            }
                            list.selectable_value(current, 3, "Four");
                        });
                        ids[n] = response.id;
                    }
                    assert!(!egui::Popup::is_any_open(ui.ctx()));
                });
                (ids, selected)
            };
            let key = |key| vec![Event::Key { key, physical_key: None, pressed: true,
                repeat: false, modifiers: Modifiers::NONE }, Event::Key { key, physical_key: None,
                pressed: false, repeat: false, modifiers: Modifiers::NONE }];
            let (ids, _) = frame(vec![]);
            assert_eq!(frame(key(Key::ArrowDown)).1, [0, 0]);
            ctx.memory_mut(|m| m.request_focus(ids[1]));
            frame(vec![Event::PointerMoved(rect.center())]);
            assert_eq!(frame(key(Key::ArrowDown)).1, [0, 2]);
            assert_eq!(frame(key(Key::ArrowDown)).1, [0, 3]);
            assert_eq!(frame(key(Key::ArrowDown)).1, [0, 3]);
            assert_eq!(frame(key(Key::ArrowUp)).1, [0, 2]);
            assert_eq!(frame(key(Key::ArrowUp)).1, [0, 0]);
            assert_eq!(frame(key(Key::ArrowUp)).1, [0, 0]);
            ctx.memory_mut(|m| m.surrender_focus(ids[1]));
            assert_eq!(frame(key(Key::ArrowDown)).1, [2, 0]);
        }
    }

    #[test]
    fn dropdown_arrows_move_from_selection_and_skip_disabled_rows() {
        use egui::{Event, Key, Modifiers};
        for compact in [true, false] {
            let ctx = egui::Context::default();
            let rect = Rect::from_min_size(egui::pos2(32., 48.), vec2(240., 32.));
            let pos = rect.center();
            let mut selected = 14;
            let mut frame = |events| {
                let mut open = false;
                let _ = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                    combo_field(ui, rect, 1., "keyboard", "Current", compact, |list| {
                        open = true;
                        for n in 0..28 {
                            if n == 15 { list.disabled(false, "Unavailable"); }
                            else { list.selectable_value(&mut selected, n, format!("Option {n}")); }
                        }
                    });
                });
                (open, selected)
            };
            let key = |key| vec![Event::Key { key, physical_key: None, pressed: true,
                repeat: false, modifiers: Modifiers::NONE }, Event::Key { key, physical_key: None,
                pressed: false, repeat: false, modifiers: Modifiers::NONE }];
            for accept in [false, true] {
                frame(vec![Event::PointerMoved(pos)]);
                for pressed in [true, false] {
                    frame(vec![Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed,
                        modifiers: Modifiers::NONE }]);
                }
                assert_eq!(frame(vec![]), (true, 14));
                assert_eq!(frame(key(Key::ArrowDown)), (true, 14));
                frame(key(Key::ArrowDown));
                frame(key(Key::ArrowUp));
                frame(key(if accept { Key::Enter } else { Key::Escape }));
                assert_eq!(frame(vec![]), (false, if accept { 16 } else { 14 }));
            }
        }
    }

    #[test]
    fn bios_dropdown_wheel_reaches_and_selects_last_row() {
        use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, TouchPhase};
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(egui::pos2(32., 48.), vec2(240., 30.));
        let mut selected = 0;
        let mut time = 0.;
        let mut frame = |events| {
            time += 1. / 60.;
            let mut last = None;
            let _ = ctx.run_ui(egui::RawInput { events, time: Some(time), ..Default::default() }, |ui| {
                settings_combo(ui, rect, 1., "bios-select-aruanpsx", "BIOS", |list| {
                    for i in 0..28 {
                        let Some(item) = list.selectable_value(&mut selected, i, format!("BIOS {i}")).button else { continue };
                        if i == 27 && list.clip_rect().contains(item.rect.center()) {
                            last = Some(item.rect.center());
                        }
                    }
                });
            });
            (last, selected)
        };
        let click = |pos, pressed| Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
        };
        let pos = rect.center();
        frame(vec![Event::PointerMoved(pos)]);
        frame(vec![click(pos, true)]);
        frame(vec![click(pos, false)]);
        let pointer = pos + vec2(0., 80.);
        frame(vec![Event::PointerMoved(pointer)]);
        for _ in 0..20 {
            frame(vec![Event::MouseWheel {
                unit: MouseWheelUnit::Point, delta: vec2(0., -60.),
                phase: TouchPhase::Move, source: MouseWheelSource::Unknown, modifiers: Modifiers::NONE,
            }]);
        }
        // Wait for wheel smoothing and any pending scroll animation.
        for _ in 0..40 { frame(vec![]); }
        let last = frame(vec![]).0.expect("last BIOS must stay in view");
        frame(vec![Event::PointerMoved(last)]);
        frame(vec![click(last, true)]);
        frame(vec![click(last, false)]);
        assert_eq!(frame(vec![]).1, 27);
        let up = Event::Key { key: egui::Key::ArrowUp, physical_key: None, pressed: true,
            repeat: false, modifiers: Modifiers::NONE };
        assert_eq!(frame(vec![up]).1, 26);
    }

    #[test]
    fn settings_combo_fits_row_and_bounds_long_lists() {
        for (width, height, scale) in [(110., 30., 1.), (210., 26., 0.6), (250., 30., 1.5)] {
            let ctx = egui::Context::default();
            let rect = Rect::from_min_size(egui::pos2(32., 48.), vec2(width, height) * scale);
            let pos = rect.center();
            let label = "A very long shader or emulator name ".repeat(5);
            let mut opened = false;
            for press in [None, Some(true), Some(false), None, None] {
                let mut events = vec![egui::Event::PointerMoved(pos)];
                if let Some(pressed) = press {
                    events.push(egui::Event::PointerButton {
                        pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
                    });
                }
                let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                    let response = settings_combo(ui, rect, scale, "size-test", &label, |ui| {
                        opened = true;
                        assert!(ui.clip_rect().height() <= rect.height() * 6. + 10.);
                        for _ in 0..40 {
                            let item = ui.selectable_label(false, &label).button.unwrap();
                            assert!(item.rect.width() <= rect.width() + 1.);
                            assert!(item.rect.height() <= rect.height() + 1., "item {:?} field {:?}", item.rect, rect);
                        }
                    });
                    assert!((response.rect.width() - rect.width()).abs() < 1.);
                    assert!((response.rect.height() - rect.height()).abs() < 1.);
                });
                out.textures_delta.clear();
            }
            assert!(opened);
        }
    }

    #[test]
    fn overlay_covers_offset_viewport_with_one_square_translucent_backdrop() {
        let ctx = egui::Context::default();
        for size in [vec2(1510., 832.), vec2(1100., 430.)] {
            let area = Rect::from_min_size(egui::pos2(11., 33.), size);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                Editor::default().show(
                    ui,
                    area,
                    &Router::default(),
                    &mut PadProfiles::default(),
                    [""; 16],
                    true,
                    1.,
                );
            });
            out.textures_delta.clear();
            let labels: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text()),
                    _ => None,
                })
                .collect();
            assert!(labels.contains(&"Controller Mapping"));
            #[cfg(windows)]
            assert!(labels.contains(&"Input") && labels.contains(&"Auto"));
            assert!(
                !labels.contains(&"Mapping"),
                "redundant tab in a single-view editor"
            );
            let panels: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Rect(r) if r.rect.contains(area.center()) => Some(r),
                    _ => None,
                })
                .collect();
            assert_eq!(panels.len(), 1);
            let bg = panels[0];
            assert_eq!(bg.rect, area);
            assert_eq!(bg.corner_radius, egui::CornerRadius::ZERO);
            // Preserve a hint of gameplay while limiting bright backgrounds.
            assert!((240..255).contains(&bg.fill.a()));
            assert!(bg.fill.b() > bg.fill.g() && bg.fill.g() > bg.fill.r());
        }
    }

    #[test]
    fn layout_switch_animates_both_ways_without_touching_an_assignment() {
        let ctx = egui::Context::default();
        let bounds = Rect::from_min_size(Pos2::ZERO, vec2(1480., 752.));
        let mut editor = Editor {
            pending: Some(13),
            ..Default::default()
        };
        let mut bank = PadProfiles::default();
        let original = bank.profiles.clone();
        let mut frame = 0;
        let mut run = |x: f32, y: f32, action: u8, editor: &mut Editor, bank: &mut PadProfiles| {
            let pos = egui::pos2(x, y);
            let mut raw = egui::RawInput {
                screen_rect: Some(bounds),
                time: Some(frame as f64 / 30.),
                ..Default::default()
            };
            frame += 1;
            raw.events.push(egui::Event::PointerMoved(pos));
            if action != 0 {
                raw.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: action == 1,
                    modifiers: Default::default(),
                });
            }
            let mut dirty = false;
            let mut out = ctx.run_ui(raw, |ui| {
                dirty |= editor.show(ui, bounds, &Router::default(), bank, ["button"; 16], true, 1.);
            });
            out.textures_delta.clear();
            dirty
        };
        for (x, ps) in [(484., true), (408., false)] {
            for step in [0, 0, 1, 2] {
                assert_eq!(run(x, 38., step, &mut editor, &mut bank), step == 2);
            }
            assert_eq!(bank.playstation, ps);
            assert!((0.0..1.0).contains(&editor.pose.layout.0) && editor.pose.layout.0 > 0.);
            for _ in 0..15 {
                run(x, 38., 0, &mut editor, &mut bank);
            }
            assert_eq!(editor.pose.layout.0, u8::from(ps) as f32);
            assert_eq!(editor.pending, Some(13));
            assert_eq!(editor.selected, 14);
            assert!(bank.profiles == original);
        }
        // Open directly on a saved PlayStation layout and hit the relocated D-pad.
        bank.playstation = true;
        let mut reopened = Editor::default();
        for step in [0, 0, 1, 2] {
            run(680., 274., step, &mut reopened, &mut bank);
        }
        assert_eq!(reopened.pose.layout.0, 1.);
        assert_eq!(reopened.selected, 4);
        for step in [0, 0, 1, 2] {
            run(768., 407., step, &mut reopened, &mut bank);
        }
        assert_eq!(reopened.selected, 1);
    }

    #[test]
    fn raw_pad_selects_physical_controls_before_mapping() {
        let mut editor = Editor::default();
        let mut router = Router::default();
        router.samples[2].sticks[1] = [0.9, 0.];
        editor.listen(&router);
        assert_eq!((editor.pad, editor.selected), (2, 17));
        router.samples[2].pressed = 1 << 12;
        editor.listen(&router);
        router.samples[2].pressed = 0;
        editor.listen(&router);
        assert_eq!((editor.pad, editor.selected), (2, 12));
    }

    #[test]
    fn remap_requires_apply_and_can_be_cancelled() {
        let ctx = egui::Context::default();
        let mut editor = Editor::default();
        let router = Router::default();
        let mut bank = PadProfiles::default();
        let bounds = Rect::from_min_size(Pos2::ZERO, vec2(1200., 650.));
        let targets = [
            "Select", "L3", "R3", "Start", "Up", "Right", "Down", "Left", "L2", "R2", "L1", "R1",
            "Triangle", "Circle", "Cross", "Square",
        ];
        let mut time = 0.;
        let mut click = |x: f32, y: f32, bank: &mut PadProfiles| {
            let pos = egui::pos2(x, y);
            let mut changed = false;
            for step in [0, 0, 1, 2, 0, 0] {
                time += 1. / 30.;
                let mut raw = egui::RawInput {
                    screen_rect: Some(bounds),
                    time: Some(time),
                    ..Default::default()
                };
                raw.events.push(egui::Event::PointerMoved(pos));
                if step != 0 {
                    raw.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: step == 1,
                        modifiers: Default::default(),
                    });
                }
                let mut out = ctx.run_ui(raw, |ui| {
                    changed |= editor.show(ui, bounds, &router, bank, targets, true, 1.);
                });
                out.textures_delta.clear();
            }
            changed
        };
        assert!(!click(1040., 301., &mut bank)); // B
        for apply in [false, true] {
            assert!(!click(720., 565., &mut bank)); // assignment drop-down
            assert!(!click(620., 315., &mut bank)); // Cross
            assert_eq!(bank.profiles[0].pads[0].buttons[13], 13);
            assert_eq!(click(if apply { 1070. } else { 930. }, 568., &mut bank), apply);
        }
        assert_eq!(bank.profiles[0].pads[0].buttons[13], 14);
    }
}
