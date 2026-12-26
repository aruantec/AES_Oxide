use super::*;
use crate::carousel::oxide::{bold, sheen};
use egui::{Align2, Color32 as C, FontId, Pos2, Sense, StrokeKind, Vec2, vec2};

const EDGE: C = C::from_rgb(74, 91, 105);

pub(crate) fn glass(p: &egui::Painter, r: Rect, radius: f32, edge: C) {
    sheen(
        p,
        r,
        radius,
        C::from_black_alpha(85),
        C::from_rgba_unmultiplied(15, 23, 31, 145),
    );
    p.rect_stroke(r, radius, Stroke::new(1., edge), StrokeKind::Inside);
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Action {
    Find,
    Promote,
    Artwork,
    Add,
    Remove,
    Close,
    Save,
}

pub(crate) fn action(ui: &egui::Ui, r: Rect, k: f32, kind: Action, enabled: bool) -> egui::Response {
    let label = match kind {
        Action::Add => "Add Image",
        Action::Find => "Find gameplay",
        Action::Promote => "Use as cover",
        Action::Remove => "Remove",
        Action::Close => "Cancel",
        Action::Artwork => "Change artwork",
        Action::Save => "Save",
    };
    let resp = ui.interact(
        r,
        ui.scope_id().with(label),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hot = enabled && (resp.hovered() || resp.has_focus());
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let p = ui.painter();
    let focus = ui.ctx().animate_bool_with_time(resp.id.with("focus"), hot, 0.12);
    crate::home_dock::smoked_button(p, r, enabled && kind == Action::Save, focus,
        crate::song_tint(ui.ctx()).unwrap_or(EDITOR_ACCENT));
    let ink = if enabled { TEXT } else { FAINT };
    let font = FontId::proportional(21. * k);
    let g = p.layout_no_wrap(label.into(), font, ink);
    let c = r.center() - Vec2::X * (g.size().x * 0.5 + 7. * k);
    p.galley(c + vec2(22. * k, -g.size().y * 0.5), g, ink);
    let line = |x, y, u, v| {
        p.line_segment(
            [c + vec2(x, y) * k, c + vec2(u, v) * k],
            Stroke::new(2. * k, ink),
        )
    };
    match kind {
        Action::Save | Action::Promote => {
            line(-9., 0., -3., 6.);
            line(-3., 6., 10., -7.);
        }
        Action::Close => {
            line(-7., -7., 7., 7.);
            line(7., -7., -7., 7.);
        }
        Action::Find => {
            p.circle_stroke(c - Vec2::splat(3. * k), 7. * k, Stroke::new(2. * k, ink));
            line(2., 2., 10., 10.);
        }
        Action::Artwork | Action::Add => {
            line(-10., 0., 10., 0.);
            line(0., -10., 0., 10.);
        }
        Action::Remove => {
            line(-10., -6., 10., -6.);
            line(-4., -10., 4., -10.);
            p.rect_stroke(
                Rect::from_center_size(c + Vec2::Y * 2. * k, vec2(14., 16.) * k),
                2.,
                Stroke::new(1.6 * k, ink),
                StrokeKind::Middle,
            );
            for x in [-2., 2.] {
                line(x, -2., x, 6.);
            }
        }
    }
    resp
}

fn chevron(ui: &egui::Ui, c: Pos2, k: f32, sign: f32) {
    ui.painter().add(egui::Shape::line(
        vec![
            c - vec2(7., 3. * sign) * k,
            c + vec2(0., 3. * sign) * k,
            c + vec2(7., -3. * sign) * k,
        ],
        Stroke::new(2. * k, TEXT),
    ));
}

fn field(ui: &mut egui::Ui, k: f32, r: Rect, label: &str, value: &mut String) -> bool {
    metadata_field(ui, k, r, label, value, &[
                "Alternative",
                "Classical",
                "Electronic",
                "Hip-Hop",
                "Jazz",
                "Metal",
                "Pop",
                "Rock",
                "Soundtrack",
            ])
}

pub(crate) fn metadata_field(ui: &mut egui::Ui, k: f32, r: Rect, label: &str,
                              value: &mut String, genres: &[&str]) -> bool {
    let id = ui.scope_id().with(("metadata", label));
    let number = matches!(label, "Track" | "Year");
    let genre = label == "Genre";
    let multiline = matches!(label, "Lyrics" | "Comments" | "Game Info");
    let p = ui.painter();
    if !multiline {
        let pos = if number || genre || label == "Gameplay URL" {
            r.min - Vec2::Y * 22. * k
        } else {
            r.left_center() - Vec2::X * 124. * k
        };
        p.text(pos, Align2::LEFT_CENTER, label, FontId::proportional(21. * k), TEXT);
    }
    let focus = ui.memory(|m| m.has_focus(id));
    glass(p, r, 12. * k, if focus { crate::song_tint(ui.ctx()).unwrap_or(EDITOR_ACCENT) } else { EDGE });
    let mut edit = r.shrink2(vec2(17., 6.) * k);
    if number || genre {
        edit.max.x -= 32. * k;
    }
    let mut child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(edit));
    child.set_clip_rect(edit.intersect(ui.clip_rect()));
    let font = FontId::proportional(23. * k);
    let mut changed = false;
    if multiline {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                changed = ui
                    .add(
                        egui::TextEdit::multiline(value)
                            .id(id)
                            .frame(egui::Frame::NONE)
                            .margin(0.)
                            .font(font)
                            .text_color(TEXT)
                            .desired_width(edit.width())
                            .min_size(edit.size()),
                    )
                    .changed();
            });
    } else {
        changed = child
            .add_sized(
                edit.size(),
                egui::TextEdit::singleline(value)
                    .id(id)
                    .frame(egui::Frame::NONE)
                    .margin(0.)
                    .font(font)
                    .text_color(TEXT),
            )
            .changed();
    }
    if number {
        for step in [-1, 1] {
            let c = r.right_center() + vec2(-23., -9. * step as f32) * k;
            chevron(ui, c, k * 0.82, -step as f32);
            if ui
                .interact(
                    Rect::from_center_size(c, vec2(40., 18.) * k),
                    id.with(step),
                    Sense::click(),
                )
                .clicked()
            {
                let v = value
                    .parse::<i32>()
                    .unwrap_or(0)
                    .saturating_add(step)
                    .clamp(0, 9999);
                *value = v.to_string();
                changed = true;
            }
        }
    } else if genre {
        let c = r.right_center() - Vec2::X * 25. * k;
        chevron(ui, c, k, 1.);
        let resp = ui.interact(
            Rect::from_center_size(c, Vec2::splat(40. * k)),
            id.with("options"),
            Sense::click(),
        );
        egui::Popup::menu(&resp).width(220. * k).show(|ui| {
            for &name in genres {
                changed |= ui.selectable_value(value, name.to_owned(), name).changed();
            }
        });
    }
    changed
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab { Details, Comments, Lyrics, Artwork }

pub(crate) fn header<T: Copy + PartialEq>(ui: &mut egui::Ui, area: Rect, s: f32,
    current: &mut T, tabs: [(T, &str); 4]) -> (Rect, f32, bool) {
    let (r, k, dismiss) = crate::audio_ui::panel(ui, area, vec2(1100., 550.), s, "Metadata Editor");
    scale_style(ui.style_mut(), k);
    let p = ui.painter().clone();
    let rect = |x, y, w, h| Rect::from_min_size(r.min + vec2(x, y) * k, vec2(w, h) * k);
    crate::transport::icon_tag(&p, rect(25., 19., 36., 36.), 1.);
    let accent = crate::song_tint(ui.ctx()).unwrap_or(EDITOR_ACCENT);
    for (i, (tab, label)) in tabs.into_iter().enumerate() {
        let hit = rect(356. + 152. * i as f32, 8., 150., 65.);
        let response = ui.interact(hit, ui.scope_id().with(("tab", label)), Sense::click());
        if response.clicked() { *current = tab; }
        let selected = *current == tab;
        if response.hovered() || response.has_focus() {
            p.rect_filled(hit.shrink(5. * k), 10. * k, C::from_white_alpha(20));
        }
        if selected {
            p.hline(hit.shrink(14. * k).x_range(), hit.bottom(), Stroke::new(3. * k, accent));
        }
        p.text(hit.center(), Align2::CENTER_CENTER, label, FontId::proportional(21. * k),
               if selected { C::WHITE } else { TEXT.gamma_multiply(0.75) });
    }
    (r, k, dismiss)
}

pub(crate) fn footer(ui: &mut egui::Ui, r: Rect, k: f32, path: &std::path::Path,
                     err: Option<&str>, enabled: bool) -> (bool, bool) {
    let rect = |x, y, w, h| Rect::from_min_size(r.min + vec2(x, y) * k, vec2(w, h) * k);
    let cancel = action(ui, rect(750., 466., 145., 52.), k, Action::Close, true).clicked();
    let apply = action(ui, rect(910., 466., 150., 52.), k, Action::Save, enabled).clicked();
    let status = rect(385., 466., 335., 52.);
    let mut footer = ui.new_child(
        UiBuilder::new()
            .max_rect(status)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    if let Some(message) = err {
        footer
            .add(egui::Label::new(egui::RichText::new(message).color(C::LIGHT_RED)).truncate())
            .on_hover_text(message);
    } else {
        let path = path.to_string_lossy();
        footer
            .add(
                egui::Label::new(egui::RichText::new(path.as_ref()).color(FAINT))
                    .selectable(true)
                    .truncate(),
            )
            .on_hover_text(path.as_ref());
    }
    (apply && enabled, cancel)
}

impl TagEditor {
    pub(super) fn desktop(&mut self, ui: &mut egui::Ui, area: Rect, s: f32) {
        let (r, k, dismiss) = header(ui, area, s, &mut self.tab, [
            (Tab::Details, "Details"), (Tab::Comments, "Comments"),
            (Tab::Lyrics, "Lyrics"), (Tab::Artwork, "Artwork"),
        ]);
        let rect = |x, y, w, h| Rect::from_min_size(r.min + vec2(x, y) * k, vec2(w, h) * k);
        self.desktop_images(ui, r, k);
        let body = rect(385., 108., 675., 321.);
        match self.tab {
            Tab::Details => {
                self.dirty |= field(ui, k, rect(509., 109., 551., 50.), "Title", &mut self.title);
                self.dirty |= field(ui, k, rect(509., 188., 551., 50.), "Artists", &mut self.artist);
                self.dirty |= field(ui, k, rect(509., 267., 551., 50.), "Album", &mut self.album);
                self.dirty |= field(ui, k, rect(385., 376., 140., 50.), "Track", &mut self.track);
                self.dirty |= field(ui, k, rect(550., 376., 150., 50.), "Year", &mut self.year);
                self.dirty |= field(ui, k, rect(725., 376., 335., 50.), "Genre", &mut self.genres);
            }
            Tab::Comments => self.dirty |= field(ui, k, body, "Comments", &mut self.comment),
            Tab::Lyrics => self.dirty |= field(ui, k, body, "Lyrics", &mut self.lyrics),
            Tab::Artwork => {}
        }
        let (apply, cancel) = footer(ui, r, k, &self.path, self.err.as_deref(), true);
        let cancel = dismiss || cancel;
        self.finish(apply, cancel);
    }

    fn desktop_images(&mut self, ui: &mut egui::Ui, r: Rect, k: f32) {
        let p = ui.painter().clone();
        let rect = |x, y, w, h| Rect::from_min_size(r.min + vec2(x, y) * k, vec2(w, h) * k);
        if action(ui, rect(40., 434., 300., 50.), k, Action::Artwork, true).clicked() {
            self.tab = Tab::Artwork;
        }
        let active = self
            .images
            .iter()
            .position(|im| im.kind == PictureType::CoverFront);
        let mut i = self
            .selected_image
            .or(active)
            .unwrap_or(0)
            .min(self.images.len().saturating_sub(1));
        if self.tab != Tab::Artwork { i = active.unwrap_or(0); }
        let preview = rect(40., 108., 300., 300.);
        let ph = self.placeholder.get_or_insert_with(|| {
            crate::shared_tex::load_tex(
                ui.ctx(),
                "meta_cover_placeholder",
                crate::library::placeholder_image(),
                egui::TextureOptions::LINEAR,
            )
        });
        if let Some(image) = self.images.get_mut(i) {
            Self::art_texture(ui, image, i);
        }
        let tex = self
            .images
            .get(i)
            .and_then(|im| im.tex.as_ref())
            .unwrap_or(ph);
        artwork(ui, preview, tex, k, true);
        if let Some(image) = self.images.get(i).filter(|im| !im.desc.is_empty()) {
            ui.interact(
                preview,
                ui.scope_id().with("image-description"),
                Sense::hover(),
            )
            .on_hover_text(&image.desc);
        }
        if self.tab != Tab::Artwork { return; }
        p.text(rect(385., 119., 0., 0.).min, Align2::LEFT_CENTER, "Image type", bold(&p, 20. * k), TEXT);
        let mut kind = self.images.get(i).map_or(self.add_kind, |im| im.kind);
        let old = kind;
        crate::emulation::ice_combo(
            ui,
            rect(385., 148., 675., 48.),
            k,
            "art-kind",
            kind_label(kind),
            |ui| {
                for &(key, name) in KINDS {
                    ui.selectable_value(&mut kind, key, name);
                }
            },
        );
        if old != kind {
            if self.images.is_empty() {
                self.add_kind = kind;
            } else {
                if kind == PictureType::CoverFront {
                    for im in &mut self.images {
                        if im.kind == PictureType::CoverFront {
                            im.kind = PictureType::Other;
                        }
                    }
                }
                self.images[i].kind = kind;
                self.dirty = true;
            }
        }
        let mut strip = ui.new_child(UiBuilder::new().max_rect(rect(385., 223., 675., 121.)));
        egui::ScrollArea::horizontal()
            .id_salt("art-filmstrip")
            .show(&mut strip, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 11. * k;
                    for (j, im) in self.images.iter_mut().enumerate() {
                        let (tile, resp) =
                            ui.allocate_exact_size(Vec2::splat(96. * k), Sense::click());
                        if resp.has_focus() { ui.painter().rect_filled(tile.expand(3. * k), 12. * k, C::WHITE); }
                        if resp.clicked() {
                            i = j;
                            self.selected_image = Some(j);
                        }
                        if ui.is_rect_visible(tile) {
                            Self::art_texture(ui, im, j);
                            artwork(ui, tile, im.tex.as_ref().unwrap_or(ph), k, j == i);
                        }
                    }
                });
            });
        let add = action(ui, rect(385., 371., 218., 48.), k, Action::Add, true);
        let before = self.images.len();
        egui::Popup::menu(&add)
            .width(460. * k)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                Self::kind_combo(ui, k, "add-kind", 220. * k, &mut self.add_kind);
                self.cover_from_box(ui, k);
                if self.images.len() != before {
                    ui.close();
                }
            });
        if self.images.len() > before {
            self.selected_image = Some(before);
        }
        if action(
            ui,
            rect(623., 371., 196., 48.),
            k,
            Action::Remove,
            !self.images.is_empty(),
        )
        .clicked()
            && !self.images.is_empty()
        {
            self.images.remove(i);
            self.selected_image = None;
            self.dirty = true;
        }
    }
}

pub(crate) fn artwork(ui: &egui::Ui, r: Rect, tex: &egui::TextureHandle, k: f32, selected: bool) {
    let p = ui.painter();
    if selected {
        for w in [4., 9., 15.] {
            p.rect_stroke(
                r,
                12. * k,
                Stroke::new(w * k, crate::song_tint(ui.ctx()).unwrap_or(EDITOR_ACCENT).gamma_multiply(0.035)),
                StrokeKind::Outside,
            );
        }
    }
    egui::Image::new(tex)
        .uv(cover_uv(tex.size_vec2(), r.size()))
        .corner_radius(11. * k)
        .paint_at(ui, r);
    p.rect_stroke(
        r,
        11. * k,
        Stroke::new(
            1.6 * k,
            if selected {
                crate::song_tint(ui.ctx()).unwrap_or(EDITOR_ACCENT)
            } else {
                EDGE.gamma_multiply(0.37)
            },
        ),
        StrokeKind::Inside,
    );
}
