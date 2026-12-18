use super::{StateSlots, psx, state_age_label};
use crate::carousel::oxide::{highlight, bold, bubble, selected_row};
use eframe::egui;
use egui::{Color32, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// Center spacing for the right-aligned browser controls, including app icons.
pub(super) const BROWSE_STEP: f32 = 64.;

pub(crate) fn layout(
    ui: &mut Ui,
    x: f32,
    cy: f32,
    wide: bool,
    current: u8,
    alpha: f32,
    active: bool,
    s: f32,
) -> Option<u8> {
    let mut change = None;
    let shown = if current == 2 { 1 } else { current };
    for (mode, offset, hint) in [
        (0, 2. * BROWSE_STEP, "Coverflow"),
        (1, BROWSE_STEP, "Cards · click again to change scroll direction"),
        (3, 0., "Text list"),
    ] {
        if !wide && shown != mode {
            continue;
        }
        let c = Pos2::new(x - if wide { offset * s } else { 0. }, cy);
        let r = ui
            .interact(
                Rect::from_center_size(c, Vec2::splat(56. * s)),
                ui.scope_id().with(("emu-layout", mode)),
                if active {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            )
            .on_hover_text(if wide { hint } else { "Change layout" })
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if r.clicked() {
            change = Some(if !wide {
                (current + 1) % 4
            } else if mode == 1 && current == 1 {
                2
            } else {
                mode
            });
        }
        let col = if mode == shown {
            highlight(ui.ctx())
        } else if r.hovered() {
            Color32::WHITE
        } else {
            Color32::from_gray(202)
        };
        let st = Stroke::new((2.3 * s).max(1.), col.gamma_multiply(alpha));
        let p = ui.painter();
        let at = |x, y| c + Vec2::new(x, y) * s;
        let outline = |pos, size: Vec2, r: f32| {
            p.rect_stroke(
                Rect::from_center_size(pos, size * s),
                r * s,
                st,
                egui::StrokeKind::Inside,
            )
        };
        match mode {
            0 => {
                outline(c, Vec2::new(29., 26.), 5.);
                for x in [-19., 19.] {
                    p.line_segment([at(x, -9.), at(x, 9.)], st);
                }
            }
            1 => {
                for x in [-8., 8.] {
                    for y in [-8., 8.] {
                        outline(at(x, y), Vec2::splat(13.), 3.);
                    }
                }
            }
            _ => {
                for y in [-10., 0., 10.] {
                    p.line_segment([at(-14., y), at(14., y)], st);
                }
            }
        }
    }
    change
}

pub(super) fn control_scale(width: f32, scale: f32, extra: bool) -> f32 {
    // 80 edge inset, 110 between buttons, 80 clearance from the center.
    let lanes = if extra { 5. } else { 4. };
    scale.min(width / (2. * (161. + (lanes - 1.) * 110.)))
}

const SESSION_STEP: f32 = 110.;

pub(super) fn viewport_center(album_x: f32, pause_left: f32, s: f32) -> f32 {
    (album_x + SESSION_STEP * s)
        .min(pause_left - 40. * s)
        .max(album_x + 60. * s)
}

pub(super) fn state_centers(viewport_x: f32, s: f32) -> [f32; 2] {
    [viewport_x + SESSION_STEP * s, viewport_x + 2. * SESSION_STEP * s]
}

pub(super) fn states(
    ui: &mut Ui,
    px: &dyn StateSlots,
    viewport: Pos2,
    s: f32,
    alpha: f32,
    active: bool,
) {
    let actions = [(true, -1., "Save State"), (false, 1., "Load State")];
    for (x, (save, sign, name)) in state_centers(viewport.x, s).into_iter().zip(actions) {
        let center = Pos2::new(x, viewport.y);
        let r = ui
            .interact(
                Rect::from_center_size(center, Vec2::splat(60. * s)),
                ui.scope_id().with(("state-menu", save)),
                if active {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            )
            .on_hover_text(name)
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let at = |x, y| center + Vec2::new(x, y) * s;
        let st = Stroke::new(
            2.4 * s,
            if r.hovered() { highlight(ui.ctx()) } else { Color32::WHITE }.gamma_multiply(alpha),
        );
        let line = |v| ui.painter().add(egui::Shape::line(v, st));
        line(vec![at(-14., 6.), at(-14., 14.), at(14., 14.), at(14., 6.)]);
        let y = -5. - sign * 10.;
        line(vec![at(0., -5. + sign * 10.), at(0., y)]);
        line(vec![
            at(-8., y + sign * 8.),
            at(0., y),
            at(8., y + sign * 8.),
        ]);
        let k = popup_scale(ui, Some(center));
        egui::Popup::from_toggle_button_response(&r)
            .align(egui::RectAlign::TOP)
            .align_alternatives(&[egui::RectAlign::BOTTOM])
            .frame(egui::Frame::NONE)
            .width(264. * k)
            .gap(10. * k)
            .show(|ui| rows(ui, px, save, Some(center)));
    }
}

type Preview = Arc<OnceLock<Option<egui::TextureHandle>>>;

#[derive(Clone)]
struct Slot {
    path: std::path::PathBuf,
    modified: Option<SystemTime>,
    preview: Preview,
}

#[derive(Clone)]
struct Slots {
    checked: Instant,
    frame: u64,
    items: Arc<Vec<Slot>>,
}

// Share nine thumbnails across both menus. Check for replacement files on
// reopening and while a pending save might finish under an open menu.
fn previews(ctx: &egui::Context, px: &dyn StateSlots) -> Arc<Vec<Slot>> {
    let id = egui::Id::unique("state-previews");
    let frame = ctx.cumulative_frame_nr();
    let mut cache = ctx.data(|d| d.get_temp::<Slots>(id));
    let now = Instant::now();
    if let Some(old) = &mut cache
        && frame <= old.frame + 1
        && old.checked.elapsed() < Duration::from_millis(500)
        && old.items.first().map(|s| &s.path) == px.slot_path(1).as_ref()
    {
        old.frame = frame;
        ctx.data_mut(|d| d.insert_temp(id, old.clone()));
        return old.items.clone();
    }
    let mut jobs = Vec::new();
    let mut items = Vec::new();
    for slot in 1..=psx::STATE_SLOTS {
        let path = px.slot_path(slot).unwrap_or_default();
        let modified = path.metadata().and_then(|m| m.modified()).ok();
        if let Some(prev) = cache.as_ref().and_then(|c| c.items.get(items.len()))
            && prev.path == path
            && prev.modified == modified
        {
            items.push(prev.clone());
            continue;
        }
        let preview = Preview::default();
        if modified.is_some() {
            jobs.push((path.clone(), preview.clone()));
        }
        items.push(Slot {
            path,
            modified,
            preview,
        });
    }
    let items = Arc::new(items);
    ctx.data_mut(|d| {
        d.insert_temp(
            id,
            Slots {
                checked: now,
                frame,
                items: items.clone(),
            },
        )
    });
    if !jobs.is_empty() {
        let ctx = ctx.clone();
        let _ = std::thread::Builder::new()
            .name("slot-previews".into())
            .spawn(move || {
                for (path, target) in jobs {
                    if Arc::strong_count(&target) == 1 {
                        continue;
                    }
                    let texture = psx::read_preview(&path).map(|img| {
                        let img = img.thumbnail(160, 96).to_rgba8();
                        let size = [img.width() as usize, img.height() as usize];
                        crate::shared_tex::load_tex(
                            &ctx,
                            "slot-frame",
                            egui::ColorImage::from_rgba_unmultiplied(size, &img),
                            egui::TextureOptions::LINEAR,
                        )
                    });
                    let _ = target.set(texture);
                    ctx.request_repaint();
                }
            });
    }
    items
}

fn popup_scale(ui: &Ui, anchor: Option<Pos2>) -> f32 {
    let screen = ui.ctx().content_rect();
    let height = anchor.map_or(screen.height() - 20., |c| {
        (c.y - screen.top()).max(screen.bottom() - c.y) - 48.
    });
    (ui.text_style_height(&egui::TextStyle::Body) / 17.)
        .min(height / 420.)
        .min(screen.width() / 300.)
        .clamp(0.55, 2.5)
}

pub(super) fn entries(ui: &mut Ui, px: &dyn StateSlots, save: bool) {
    rows(ui, px, save, None);
}

fn rows(ui: &mut Ui, px: &dyn StateSlots, save: bool, anchor: Option<Pos2>) {
    let k = popup_scale(ui, anchor);
    let quick = px.quick_slot();
    let h = 44. * k;
    let size = Vec2::new(264. * k, h * psx::STATE_SLOTS as f32 + 16. * k);
    let (panel, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter().clone();
    if let Some(anchor) = anchor {
        for (r, opacity) in [(7., 0.1), (3., 0.2)] {
            p.rect_filled(
                panel.translate(Vec2::Y * 3. * k).expand(r * k),
                (13. + r) * k,
                Color32::BLACK.gamma_multiply(opacity),
            );
        }
        let (mut mesh, mut edge) = bubble(panel, anchor.x, k * 0.62, 1.);
        if panel.center().y > anchor.y {
            for pt in edge
                .iter_mut()
                .chain(mesh.vertices.iter_mut().map(|v| &mut v.pos))
            {
                pt.y = panel.center().y * 2. - pt.y;
            }
        }
        p.add(egui::Shape::mesh(mesh));
        p.add(egui::Shape::closed_line(
            edge,
            Stroke::new(1., Color32::from_rgb(191, 219, 239).gamma_multiply(0.61)),
        ));
    }
    for (i, item) in previews(ui.ctx(), px).iter().enumerate() {
        let slot = i as u8 + 1;
        let age = item.modified.map(|t| t.elapsed().unwrap_or_default());
        let enabled = save || age.is_some();
        let y = panel.top() + 8. * k + (i as f32 + 0.5) * h;
        let row = Rect::from_center_size(
            Pos2::new(panel.center().x, y),
            Vec2::new(size.x - 12. * k, h),
        );
        let r = ui.interact(
            row,
            ui.scope_id().with(("slot", save, slot)),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let lit = enabled && (r.hovered() || r.has_focus());
        if lit {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            selected_row(&p, row, k, 1.);
        }
        let at = |x| Pos2::new(row.left() + x * k, y);
        let fg = if !enabled {
            Color32::from_gray(130)
        } else if slot == quick {
            highlight(ui.ctx())
        } else {
            Color32::WHITE
        };
        let thumb = Rect::from_center_size(at(42.), Vec2::new(64., 36.) * k);
        p.rect_filled(thumb, 4. * k, Color32::from_black_alpha(118));
        if let Some(Some(tex)) = item.preview.get() {
            let sz = tex.size_vec2();
            let fit = (thumb.width() / sz.x).min(thumb.height() / sz.y);
            egui::Image::new(tex)
                .corner_radius(3. * k)
                .paint_at(ui, Rect::from_center_size(thumb.center(), sz * fit));
        } else {
            p.line_segment([at(37.), at(47.)], Stroke::new(k, Color32::from_gray(105)));
        }
        p.text(
            at(86.),
            egui::Align2::LEFT_CENTER,
            format!("Slot {slot:02}"),
            bold(&p, 15. * k),
            fg,
        );
        if slot == quick {
            p.circle_filled(at(150.), 2.5 * k, highlight(ui.ctx()));
        }
        p.text(
            at(240.),
            egui::Align2::RIGHT_CENTER,
            age.map_or_else(|| "Empty".into(), state_age_label),
            egui::FontId::proportional(13. * k),
            fg.gamma_multiply(0.78),
        );
        // Recheck at activation in case the file disappeared since the last refresh.
        if enabled && r.clicked() && (save || px.state_age(slot).is_some()) {
            px.set_quick_slot(slot);
            px.request_state(if save {
                psx::StateReq::Save(slot)
            } else {
                psx::StateReq::Load(slot)
            });
            ui.close();
        }
    }
}

#[test]
fn state_buttons_stay_left_and_clear_of_center() {
    for width in [360., 720., 980., 1920.] {
        for extra in [false, true] {
            let s = control_scale(width, 1., extra);
            let album = crate::transport::shelf_heading(0., 0., s).0.center().x;
            let viewport = viewport_center(album, width / 2. - 40. * s, s);
            let [save, load] = state_centers(viewport, s);
            assert!(((viewport - album) - (save - viewport)).abs() < 0.001);
            assert!(((save - viewport) - (load - save)).abs() < 0.001);
            assert!(save - viewport >= 70. * s && load - save >= 70. * s);
            assert!(load + 30. * s <= width / 2. - 50. * s);
            let last = width - (if extra { 520. } else { 410. }) * s;
            assert!(last - 30. * s >= width / 2. + 50. * s);
        }
    }
}
