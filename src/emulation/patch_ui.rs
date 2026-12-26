//! Shared per-game editors. Use the metadata editor's panel, field surfaces and actions.
use eframe::egui::{self, *};
use crate::{carousel::oxide, home_dock, tag_editor::{self, desktop::{self, Action}}};

const EDGE: Color32 = Color32::from_rgb(74, 91, 105);
const MUTED: Color32 = Color32::from_rgb(185, 196, 206);

pub(super) fn known(value: &str) -> &str {
    if value.is_empty() { "Unknown" } else { value }
}

pub(super) enum Kind { Patches, Config }

pub(super) struct Editor {
    pub ui: Ui,
    pub k: f32,
    rect: Rect,
    dismiss: bool,
}

impl Editor {
    pub fn begin(parent: &mut Ui, area: Rect, s: f32, id: &str, kind: Kind,
                 shown: bool, open: &mut bool) -> Option<Self> {
        let fade = parent.ctx().animate_bool_with_time_and_easing(
            parent.scope_id().with(id), shown, 0.32, egui::emath::easing::quadratic_in_out,
        );
        if fade <= 0. {
            *open = shown;
            return None;
        }
        if !area.is_positive() { return None; }
        let mut ui = parent.new_child(UiBuilder::new().id_salt(id).max_rect(area));
        ui.set_opacity(fade);
        ui.interact(area, ui.scope_id().with("block"), Sense::click());
        if !shown { ui.disable(); }
        let title = match kind { Kind::Patches => "Patches", Kind::Config => "Custom Config" };
        let (rect, k, dismiss) = crate::audio_ui::panel(&mut ui, area, vec2(1100., 640.), s, title);
        tag_editor::scale_style(ui.style_mut(), k);
        super::mapping::ice_controls(&mut ui, 10. * k);
        let icon = Rect::from_min_size(rect.min + vec2(25., 19.) * k, Vec2::splat(36. * k));
        match kind {
            Kind::Config => crate::transport::icon_sliders(ui.painter(), icon, false, 1.),
            Kind::Patches => {
                // A pair of stacked patch layers.
                let at = |x,y| icon.min + vec2(x,y) * k;
                let stroke = Stroke::new(2. * k, Color32::WHITE);
                ui.painter().add(Shape::closed_line(vec![at(2.,12.), at(18.,4.), at(34.,12.), at(18.,20.)], stroke));
                for y in [18., 24.] {
                    ui.painter().add(Shape::line(vec![at(2.,y), at(18.,y+8.), at(34.,y)], stroke));
                }
            }
        }
        Some(Self { ui, rect, k, dismiss })
    }

    pub fn at(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(self.rect.min + vec2(x, y) * self.k, vec2(w, h) * self.k)
    }

    pub fn context(&mut self, game: &str, detail: &str) {
        let game_rect = self.at(302., 8., 706., 31.);
        let info_rect = self.at(302., 39., 706., 27.);
        label(&mut self.ui, game_rect, game, 20. * self.k, Color32::WHITE);
        label(&mut self.ui, info_rect, detail, 16. * self.k, MUTED);
    }

    pub fn columns(&self, reserve: f32) -> (Rect, Rect) {
        let left = self.at(32., 96., 270., 444. - reserve);
        let right = self.at(326., 96., 742., 444. - reserve);
        desktop::glass(self.ui.painter(), left, 14. * self.k, EDGE);
        (left.shrink(12. * self.k), right)
    }

    pub fn tool(&self, x: f32, width: f32, name: &str, enabled: bool) -> bool {
        button(&self.ui, self.at(x, 556., width, 52.), self.k, name, enabled)
    }

    pub fn download(&self, available: bool, busy: bool) -> bool {
        let label = if busy { "Downloading..." } else { "Download Patches" };
        self.tool(32., 206., label, available && !busy)
    }

    /// The status shares the footer with the secondary actions. Keep full
    /// download progress, long paths and errors available on hover.
    pub fn footer(&mut self, status: &str, start: f32, ready: bool, shown: &mut bool) -> bool {
        let r = self.at(start, 556., 730. - start, 52.);
        label(&mut self.ui, r, status, 16. * self.k, MUTED);
        let cancel = desktop::action(&self.ui, self.at(750.,556.,145.,52.), self.k, Action::Close, true);
        let save = desktop::action(&self.ui, self.at(910.,556.,150.,52.), self.k, Action::Save, ready);
        if self.dismiss || cancel.clicked() || (!Popup::is_any_open(self.ui.ctx())
            && self.ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))) {
            *shown = false;
        }
        *shown && ready && save.clicked()
    }
}

fn label(ui: &mut Ui, r: Rect, text: &str, size: f32, color: Color32) {
    let mut row = ui.new_child(UiBuilder::new().max_rect(r).layout(Layout::left_to_right(Align::Center)));
    row.add(Label::new(RichText::new(text).size(size).color(color)).selectable(false).truncate()).on_hover_text(text);
}

pub(super) fn button(ui: &Ui, r: Rect, k: f32, name: &str, enabled: bool) -> bool {
    let response = ui.interact(r, ui.scope_id().with(name), if enabled { Sense::click() } else { Sense::hover() });
    let focus = enabled && (response.hovered() || response.has_focus());
    let accent = crate::song_tint(ui.ctx()).unwrap_or(oxide::ICE);
    let amount = ui.ctx().animate_bool_with_time(response.id.with("focus"), focus, 0.12);
    home_dock::smoked_button(ui.painter(), r, false, amount, accent);
    if focus {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    ui.painter().text(r.center(), Align2::CENTER_CENTER, name, FontId::proportional(18. * k),
        if enabled { Color32::WHITE } else { Color32::GRAY });
    enabled && response.clicked()
}

pub(super) fn sidebar(ui: &mut Ui, r: Rect, k: f32, title: &str, items: impl Iterator<Item=String>,
                      selected: usize) -> Option<usize> {
    let mut list = ui.new_child(UiBuilder::new().max_rect(r).layout(Layout::top_down(Align::Min)));
    list.set_clip_rect(r.intersect(ui.clip_rect()));
    list.label(RichText::new(title).size(21. * k).strong());
    list.add_space(8. * k);
    let mut clicked = None;
    ScrollArea::vertical().id_salt("sections").auto_shrink([false,false]).show(&mut list, |ui| {
        for (i, name) in items.enumerate() {
            let (row, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40. * k), Sense::click());
            if selected == i || resp.hovered() || resp.has_focus() {
                home_dock::focused_row(ui.painter(), row.shrink(k), 9. * k, k,
                    if selected == i { 1. } else { 0.45 });
            }
            if resp.clicked() { clicked = Some(i); }
            label(ui, row.shrink2(vec2(10. * k, 0.)), &name, 18. * k,
                if selected == i { Color32::WHITE } else { MUTED });
        }
    });
    clicked
}

pub(super) fn switch(ui: &Ui, r: Rect, k: f32, enabled: &mut bool) -> bool {
    let resp = ui.interact(r, ui.scope_id().with("toggle"), Sense::click());
    if resp.clicked() { *enabled = !*enabled; }
    let accent = crate::song_tint(ui.ctx()).unwrap_or(oxide::ICE);
    let p = ui.painter();
    p.rect(r, 13. * k, if *enabled { accent.gamma_multiply(0.26) } else { Color32::from_black_alpha(90) },
        Stroke::new(k, if *enabled || resp.hovered() || resp.has_focus() { accent } else { EDGE }),
        StrokeKind::Inside);
    let dx = if *enabled { 11. } else { -11. };
    p.circle_filled(r.center() + vec2(dx * k, 0.), 9. * k, if *enabled { accent } else { MUTED });
    resp.clicked()
}

pub(super) fn patches<T>(ui: &mut Ui, r: Rect, k: f32, entries: &mut [T], loading: bool,
    status: &mut String, describe: impl Fn(&T) -> (&str, String),
    enabled: impl Fn(&mut T) -> &mut bool) -> bool {
    let mut dirty = false;
    let p = ui.painter();
    p.text(r.min + vec2(0., 20.) * k, Align2::LEFT_CENTER, "Patches", oxide::bold(p, 22. * k), Color32::WHITE);
    for (x, text, value) in [(268., "Enable All", true), (128., "Disable All", false)] {
        let hit = Rect::from_min_size(r.right_top() - vec2(x * k, 0.), vec2(128., 40.) * k);
        if button(ui, hit, k, text, !entries.is_empty()) {
            for e in entries.iter_mut() { *enabled(e) = value; }
            dirty = true;
            *status = format!("{} {} patch option(s).", if value { "Enabled" } else { "Disabled" }, entries.len());
        }
    }
    let r = r.with_min_y(r.top() + 52. * k);
    let mut list = ui.new_child(UiBuilder::new().max_rect(r).layout(Layout::top_down(Align::Min)));
    list.set_clip_rect(r.intersect(ui.clip_rect()));
    ScrollArea::vertical().id_salt("entries").auto_shrink([false,false]).show(&mut list, |ui| {
        if entries.is_empty() {
            ui.label(RichText::new(if loading { "Loading patches..." } else { "No patches match this game." })
                .size(18. * k).color(MUTED));
        }
        let w = ui.available_width() - 8. * k;
        for (i, entry) in entries.iter_mut().enumerate() {
            let (name, notes) = describe(entry);
            let wrap = w - 104. * k;
            let name = ui.painter().layout(name.to_owned(), FontId::proportional(19. * k), Color32::WHITE, wrap);
            let notes = (!notes.is_empty()).then(|| ui.painter().layout(notes, FontId::proportional(16. * k), MUTED, wrap));
            let h = name.size().y + notes.as_ref().map_or(0., |g| g.size().y + 4. * k);
            let (row, resp) = ui.allocate_exact_size(vec2(w, (h + 22. * k).max(54. * k)), Sense::hover());
            if ui.is_rect_visible(row) {
                let edge = if resp.contains_pointer() { MUTED } else { EDGE };
                desktop::glass(ui.painter(), row, 12. * k, edge);
                let top = row.left_center() + vec2(15. * k, -0.5 * h);
                let next = top + vec2(0., name.size().y + 4. * k);
                ui.painter().galley(top, name, Color32::WHITE);
                if let Some(notes) = notes { ui.painter().galley(next, notes, MUTED); }
                let tr = Rect::from_center_size(row.right_center() - vec2(40. * k, 0.), vec2(48.,26.) * k);
                let control = ui.new_child(UiBuilder::new().id_salt(("patch",i)).max_rect(tr));
                dirty |= switch(&control, tr, k, enabled(entry));
            }
            ui.add_space(5. * k);
        }
    });
    dirty
}
