//! Home for controls supplied by the active ShaderToy.
use super::*;
use crate::{settings::Effects, shadertoy::scenes};
use std::sync::mpsc;

pub struct ShaderWidget {
    frame: WidgetFrame,
    thumbs: [Option<egui::TextureHandle>; 6],
    loading: [Option<mpsc::Receiver<(usize, egui::ColorImage)>>; 2],
}

fn top_right(area: Rect, _: Rect, scale: f32) -> Rect {
    let size = Vec2::new(244., 44.) * scale;
    Rect::from_min_size(area.right_top() + Vec2::new(-size.x - 24.*scale, 22.*scale), size)
}

fn step(index: u8, delta: u8) -> u8 {
    (index.min(2) + delta) % 3
}

impl ShaderWidget {
    pub fn new(e: &Effects) -> Self {
        let saved = e.shader_widget_anchor.zip(e.shader_widget_size)
            .map(|(a, b)| (Vec2::from(a), Vec2::from(b), true))
            .filter(|(a, b, _)| a.is_finite() && b.is_finite() && b.min_elem() > 0.);
        Self {
            frame: WidgetFrame::new(saved, top_right, Vec2::new(202., 36.), "shader-controls", |r| r.center()),
            thumbs: Default::default(),
            loading: Default::default(),
        }
    }

    // Only decode the three thumbnails when the panel is first opened.
    fn thumbnails(&mut self, ctx: &egui::Context, family: usize) {
        let rx = self.loading[family].get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                for i in family*3..family*3+3 {
                    let Ok(img) = image::load_from_memory(scenes::DESIGNS[i].portrait) else { continue };
                    let crop = img.crop_imm(480, 0, 680, 480).thumbnail(136, 96).into_rgba8();
                    let thumb = egui::ColorImage::from_rgba_unmultiplied(
                        [crop.width() as usize, crop.height() as usize], crop.as_raw());
                    if tx.send((i, thumb)).is_err() { break; }
                }
            });
            rx
        });
        for (i, thumb) in rx.try_iter() {
            self.thumbs[i] = Some(ctx.load_texture(scenes::DESIGNS[i].key, thumb, egui::TextureOptions::LINEAR));
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, e: &mut Effects, area: Rect, frame: Rect,
              edit: bool, interactive: bool, elapsed: f32, scale: f32, accent: Option<Color32>) -> WidgetOut {
        let mut out = WidgetOut::default();
        let Some(family) = scenes::active(e) else { return out };
        if e.hide_shader_widget || !area.is_positive() { return out; }
        if !interactive || !edit { self.frame.dragging = false; }
        if e.shader_widget_anchor.is_none() && !self.frame.dragging {
            self.frame.anchor = None;
        }
        self.frame.begin(area, frame, scale);
        let r = self.frame.rect;
        let s = (r.width()/244.).min(r.height()/44.);
        if s <= 0. { return out; }
        let color = if family == 1 { scenes::RED } else { accent.unwrap_or(Color32::from_rgb(255, 115, 208)) };
        let current = e.shader_designs[family].min(2);
        let label = scenes::DESIGNS[family*3 + current as usize].label;
        let pill = CornerRadius::same((r.height()*0.5).round() as u8);
        let p = ui.painter();
        p.rect_filled(r.translate(Vec2::Y * 3.*s), pill, Color32::from_black_alpha(48));
        p.rect_filled(r, pill, Color32::from_rgba_unmultiplied(13, 12, 21, 161));
        p.rect_stroke(r, pill, Stroke::new(1.25*s, Color32::from_white_alpha(93)), egui::StrokeKind::Inside);
        p.rect_stroke(r.shrink(2.*s), pill, Stroke::new(1.5*s, color.gamma_multiply(0.19)), egui::StrokeKind::Inside);
        let cy = r.center().y;
        let split = r.right()-45.*s;
        p.vline(split, cy-11.*s..=cy+11.*s, Stroke::new(s, Color32::from_white_alpha(72)));
        let enabled = interactive && !edit;
        let id = ui.scope_id().with(("scene", family));
        let mut choice = current;
        let mut buttons = Vec::new();
        for (x, sign, delta) in [(r.left()+22.*s, -1., 2), (split-21.*s, 1., 1)] {
            let center = Pos2::new(x, cy);
            if enabled {
                let b = ui.interact(Rect::from_center_size(center, Vec2::new(39.*s,r.height())),
                    id.with(delta), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                if b.hovered() || b.has_focus() { p.circle_filled(center, 16.*s, Color32::from_white_alpha(33)); }
                if b.clicked() { choice = step(current, delta); }
                buttons.push(b);
            }
            for y in [-5., 5.] {
                p.line_segment([center+Vec2::new(-2.5*sign,y)*s,center+Vec2::X*(2.5*sign*s)], Stroke::new(1.9*s,Color32::WHITE));
            }
        }
        let gem = Pos2::new(r.center().x-76.*s,cy);
        p.circle_filled(gem, 10.*s, color.gamma_multiply(0.16));
        p.add(egui::Shape::convex_polygon([(-5.,0.),(0.,-8.),(5.,0.),(0.,8.)]
            .map(|(x,y)| gem+Vec2::new(x,y)*s).to_vec(),color,Stroke::new(s,Color32::from_white_alpha(146))));
        p.text(Pos2::new(r.center().x-12.*s,cy),egui::Align2::CENTER_CENTER,label,FontId::proportional(15.*s),Color32::WHITE);
        let knob = Pos2::new(split+21.*s,cy);
        for j in -1..=1 {
            let y = knob.y + j as f32 * 6.*s;
            p.hline(knob.x-8.*s..=knob.x+8.*s,y,Stroke::new(1.4*s,Color32::WHITE));
            p.circle_filled(Pos2::new(knob.x+if j==0 {3.5*s} else {-3.5*s},y),2.3*s,Color32::WHITE);
        }
        if edit && interactive {
            out = self.frame.chrome(ui, area, frame, elapsed, scale);
            if out.ended {
                e.shader_widget_anchor = Some(self.frame.anchor_offset(frame).into());
                e.shader_widget_size = Some(self.frame.preferred_size().into());
            }
        } else if enabled {
            let region = |a,b| Rect::from_min_max(Pos2::new(a,r.top()),Pos2::new(b,r.bottom()));
            let label = ui.interact(region(r.left()+42.*s,split-41.*s),id.with("label"),Sense::click());
            let sliders = ui.interact(region(split,r.right()),id.with("settings"),Sense::click());
            let resp = sliders.union(label).on_hover_cursor(CursorIcon::PointingHand);
            if resp.hovered() { p.circle_filled(knob, 16.*s, Color32::from_white_alpha(25)); }
            let panel = egui::Frame::popup(ui.style()).fill(Color32::from_rgba_unmultiplied(14,12,23,218))
                .stroke(Stroke::new(1.,Color32::from_white_alpha(80))).corner_radius(15.);
            egui::Popup::from_toggle_button_response(&resp).anchor(r)
                .align(egui::RectAlign::BOTTOM_END).gap(7.*s).width(231.*s).frame(panel)
                .show(|ui| {
                    self.thumbnails(ui.ctx(),family);
                    ui.label(egui::RichText::new(&e.shadertoy).size(15.*s).strong().color(Color32::WHITE));
                    ui.separator();
                    for j in 0..3 {
                        let i = family*3+j;
                        let (row, b) = ui.allocate_exact_size(Vec2::new(224.*s,50.*s),Sense::click());
                        let p = ui.painter();
                        if j == current as usize || b.hovered() {
                            p.rect_filled(row,9.,color.gamma_multiply(if b.hovered() {0.32} else {0.21}));
                        }
                        let thumb = Rect::from_center_size(row.left_center()+Vec2::X*37.*s,Vec2::new(60.,42.)*s);
                        p.rect_filled(thumb,7.,Color32::from_black_alpha(98));
                        if let Some(t) = &self.thumbs[i] {
                            p.image(t.id(),thumb,Rect::from_min_max(Pos2::ZERO,Pos2::new(1.,1.)),Color32::WHITE);
                        }
                        p.text(row.left_center()+Vec2::X*78.*s,egui::Align2::LEFT_CENTER,scenes::DESIGNS[i].label,
                            FontId::proportional(15.*s),Color32::WHITE);
                        if j == current as usize { p.circle_filled(row.right_center()-Vec2::X*14.*s,4.*s,color); }
                        if b.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                            choice = j as u8;
                            ui.close();
                        }
                    }
                });
            out.menu_resp = Some(buttons.into_iter().fold(resp, |all, b| all.union(b)));
            if choice != current {
                e.shader_designs[family] = choice;
                out.ended = true;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portrait_scenes_widget() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1080., 720.));
        let mut e: Effects = serde_json::from_str("{}").unwrap();
        assert_eq!(scenes::active(&e), None);
        let mut widget = ShaderWidget::new(&e);
        let mut run = |effects: &mut Effects, edit, events| {
            let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                widget.ui(ui, effects, screen, screen, edit, true, 1., 1., None);
            });
            output.textures_delta.clear();
        };
        let button = |pos,pressed| egui::Event::PointerButton {
            pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default(),
        };
        let rect = top_right(screen,screen,1.);
        let left = rect.left_center()+Vec2::X*22.;
        let right = rect.right_center()-Vec2::X*66.;
        for (family,pos,want) in [(scenes::SAKURA,left,[2,1]),(scenes::CRIMSON,right,[2,2]),
                                  (scenes::SAKURA,right,[0,2])] {
            e.shadertoy = family.into();
            run(&mut e,false,vec![egui::Event::PointerMoved(pos)]);
            run(&mut e,false,vec![button(pos,true)]);
            run(&mut e,false,vec![button(pos,false)]);
            assert_eq!(e.shader_designs,want);
        }
        // Open the panel with the sliders and pick the middle thumbnail.
        for pos in [rect.right_center()-Vec2::X*24., rect.center_bottom()+Vec2::Y*118.] {
            run(&mut e,false,vec![egui::Event::PointerMoved(pos)]);
            run(&mut e,false,vec![]);
            run(&mut e,false,vec![button(pos,true)]);
            run(&mut e,false,vec![button(pos,false)]);
        }
        assert_eq!(e.shader_designs,[1,2]);
        let dest = screen.center();
        run(&mut e,true,vec![egui::Event::PointerMoved(left)]);
        run(&mut e,true,vec![button(left,true)]);
        run(&mut e,true,vec![egui::Event::PointerMoved(dest)]);
        run(&mut e,true,vec![button(dest,false)]);
        let saved: Effects = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(saved.shader_designs,[1,2]);
        assert!(saved.shader_widget_anchor.is_some());
        let mut restored = ShaderWidget::new(&saved);
        restored.frame.begin(screen,screen,1.);
        assert!(restored.frame.rect.contains(dest));
    }
}
