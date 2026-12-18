use super::*;
use crate::carousel::oxide::{bold, sheen};
use egui::{Align2, Color32 as C, FontId, Pos2, Sense, StrokeKind, Vec2, vec2};

const EDGE: C = C::from_rgb(74, 91, 105);

fn wash(p: &egui::Painter, center: Pos2, radius: Vec2, color: C) {
    let mut m = egui::Mesh::default();
    m.colored_vertex(center, color);
    for i in 0..=40 {
        let v = Vec2::angled(std::f32::consts::TAU * i as f32 / 40.);
        m.colored_vertex(center + v * radius, C::TRANSPARENT);
        if i > 0 {
            m.add_triangle(0, i, i + 1);
        }
    }
    p.add(egui::Shape::mesh(m));
}

fn glass(p: &egui::Painter, r: Rect, radius: f32, edge: C) {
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
enum Action {
    Add,
    Remove,
    Close,
    Save,
}

fn action(ui: &egui::Ui, r: Rect, k: f32, kind: Action, enabled: bool) -> egui::Response {
    let label = match kind {
        Action::Add => "Add Image",
        Action::Remove => "Remove",
        Action::Close => "Close",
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
    let hot = enabled && resp.hovered();
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let p = ui.painter();
    let primary = kind == Action::Save;
    let radius = 13. * k;
    if primary {
        wash(
            p,
            r.center(),
            r.size() * vec2(0.83, 1.22),
            C::from_rgba_unmultiplied(69, 144, 190, 53),
        );
        sheen(
            p,
            r,
            radius,
            if hot {
                C::from_rgb(54, 96, 123)
            } else {
                crate::song_tint(ui.ctx()).map_or(SAVE_FILL, |c| C::from_gray(20).lerp_to_gamma(c, 0.32))
            },
            C::from_rgb(20, 42, 60),
        );
        wash(
            &p.with_clip_rect(r.shrink(4. * k)),
            r.center_bottom(),
            r.size() * vec2(0.58, 0.62),
            crate::song_tint(ui.ctx()).unwrap_or(EDITOR_ACCENT).gamma_multiply(0.20),
        );
        p.rect_stroke(
            r,
            radius,
            Stroke::new(1.2, crate::song_tint(ui.ctx()).unwrap_or(EDITOR_ACCENT)),
            StrokeKind::Inside,
        );
    } else {
        glass(p, r, radius, if hot { crate::song_tint(ui.ctx()).unwrap_or(EDITOR_ACCENT) } else { EDGE });
        if hot {
            p.rect_filled(r, radius, crate::song_tint(ui.ctx()).unwrap_or(EDITOR_ACCENT).gamma_multiply(0.12));
        }
    }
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
        Action::Save => {
            line(-9., 0., -3., 6.);
            line(-3., 6., 10., -7.);
        }
        Action::Close => {
            line(-7., -7., 7., 7.);
            line(7., -7., -7., 7.);
        }
        Action::Add => {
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
    let id = ui.scope_id().with(("metadata", label));
    let number = matches!(label, "Track" | "Year");
    let genre = label == "Genre";
    let multiline = label == "Lyrics";
    let p = ui.painter();
    let x = if label == "Year" { 114. } else { 131. };
    p.text(
        r.min + vec2(-x, 22.) * k,
        Align2::LEFT_CENTER,
        label,
        bold(p, 23. * k),
        TEXT,
    );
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
            for name in [
                "Alternative",
                "Classical",
                "Electronic",
                "Hip-Hop",
                "Jazz",
                "Metal",
                "Pop",
                "Rock",
                "Soundtrack",
            ] {
                changed |= ui.selectable_value(value, name.to_owned(), name).changed();
            }
        });
    }
    changed
}
impl TagEditor {
    pub(super) fn desktop(&mut self, ui: &mut egui::Ui, area: Rect, s: f32) {
        let k = (area.height() / 963.)
            .min(area.width() / 1500.)
            .min(1.65 * s);
        let p = ui.painter().clone().with_clip_rect(area);
        let at = |x, y| area.min + vec2(x, y) * k;
        let bottom = area.bottom() - 108. * k;
        let right = area.right() - 51. * k;
        wash(
            &p,
            area.center(),
            area.size() * 0.59,
            C::from_rgba_unmultiplied(83, 106, 122, 29),
        );
        wash(
            &p,
            at(784., 123.),
            vec2(335., 215.) * k,
            C::from_rgba_unmultiplied(205, 163, 134, 27),
        );
        wash(
            &p,
            at(375., 76.),
            vec2(277., 184.) * k,
            C::from_rgba_unmultiplied(81, 137, 175, 20),
        );
        crate::transport::icon_tag(
            &p,
            Rect::from_center_size(at(58., 42.), Vec2::splat(43. * k)),
            1.,
        );
        p.line_segment([at(108., 25.), at(108., 59.)], Stroke::new(1., EDGE));
        p.text(
            at(135., 42.),
            Align2::LEFT_CENTER,
            "Metadata Editor",
            bold(&p, 29. * k),
            TEXT,
        );
        let panel = Rect::from_min_max(at(29., 85.), egui::pos2(right + 24. * k, bottom - 18. * k));
        glass(&p, panel, 19. * k, EDGE.gamma_multiply(0.25));
        let images = panel.with_max_x(at(516., 0.).x);
        sheen(
            &p,
            images,
            19. * k,
            C::from_white_alpha(12),
            C::from_black_alpha(58),
        );
        p.rect_stroke(
            images,
            19. * k,
            Stroke::new(1., EDGE.gamma_multiply(0.68)),
            StrokeKind::Inside,
        );
        self.desktop_images(ui, images, k);

        let left = at(681., 0.).x;
        let line = |y, h| {
            Rect::from_min_max(
                egui::pos2(left, at(0., y).y),
                egui::pos2(right, at(0., y + h).y),
            )
        };
        let pair = line(313., 46.);
        self.dirty |= field(ui, k, line(117., 44.), "Title", &mut self.title);
        self.dirty |= field(ui, k, line(182., 44.), "Album", &mut self.album);
        self.dirty |= field(ui, k, line(247., 44.), "Artists", &mut self.artist);
        self.dirty |= field(
            ui,
            k,
            pair.with_max_x(pair.center().x - 111. * k),
            "Track",
            &mut self.track,
        );
        self.dirty |= field(
            ui,
            k,
            pair.with_min_x(pair.center().x + 97. * k),
            "Year",
            &mut self.year,
        );
        self.dirty |= field(ui, k, line(384., 44.), "Genre", &mut self.genres);
        self.dirty |= field(ui, k, line(453., 57.), "Comments", &mut self.comment);
        self.dirty |= field(
            ui,
            k,
            line(533., 50.).with_max_y(bottom - 51. * k),
            "Lyrics",
            &mut self.lyrics,
        );

        p.hline(area.x_range(), bottom, Stroke::new(1., EDGE));
        wash(
            &p,
            egui::pos2(images.center().x, bottom),
            vec2(306., 5.) * k,
            crate::song_tint(ui.ctx()).unwrap_or(EDITOR_ACCENT).gamma_multiply(0.35),
        );
        let save = Rect::from_center_size(
            egui::pos2(right - 64. * k, bottom + 51. * k),
            vec2(177., 56.) * k,
        );
        let close = save
            .translate(-Vec2::X * 202. * k)
            .expand2(vec2(3., 0.) * k);
        let apply = action(ui, save, k, Action::Save, true).clicked();
        let cancel = action(ui, close, k, Action::Close, true).clicked();
        let status = Rect::from_min_max(
            egui::pos2(images.left(), save.top()),
            close.left_bottom() - Vec2::X * 22. * k,
        );
        let mut footer = ui.new_child(
            UiBuilder::new()
                .max_rect(status)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        if let Some(message) = &self.err {
            footer
                .add(egui::Label::new(egui::RichText::new(message).color(C::LIGHT_RED)).truncate())
                .on_hover_text(message);
        } else {
            let path = self.path.to_string_lossy();
            footer
                .add(
                    egui::Label::new(egui::RichText::new(path.as_ref()).color(FAINT))
                        .selectable(true)
                        .truncate(),
                )
                .on_hover_text(path.as_ref());
        }
        self.finish(apply, cancel);
    }

    fn desktop_images(&mut self, ui: &mut egui::Ui, r: Rect, k: f32) {
        let p = ui.painter().clone();
        let rect = |x, y, w, h| Rect::from_min_size(r.min + vec2(x, y) * k, vec2(w, h) * k);
        p.text(
            rect(37., 39., 0., 0.).min,
            Align2::LEFT_CENTER,
            "Images",
            bold(&p, 24. * k),
            TEXT,
        );
        let active = self
            .images
            .iter()
            .position(|im| im.kind == PictureType::CoverFront);
        let mut i = self
            .selected_image
            .or(active)
            .unwrap_or(0)
            .min(self.images.len().saturating_sub(1));
        let mut kind = self.images.get(i).map_or(self.add_kind, |im| im.kind);
        let old = kind;
        crate::emulation::ice_combo(
            ui,
            rect(38., 73., 412., 46.),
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
        let preview = rect(40., 141., 410., 377.);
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
        let mut strip = ui.new_child(UiBuilder::new().max_rect(rect(36., 544., 421., 109.)));
        egui::ScrollArea::horizontal()
            .id_salt("art-filmstrip")
            .show(&mut strip, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 11. * k;
                    for (j, im) in self.images.iter_mut().enumerate() {
                        let (tile, resp) =
                            ui.allocate_exact_size(Vec2::splat(96. * k), Sense::click());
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
        let add = action(ui, rect(33., 673., 218., 48.), k, Action::Add, true);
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
            rect(266., 673., 196., 48.),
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

fn artwork(ui: &egui::Ui, r: Rect, tex: &egui::TextureHandle, k: f32, selected: bool) {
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
