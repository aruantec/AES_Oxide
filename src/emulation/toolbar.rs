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
    layout_buttons(ui, Pos2::new(x, cy), wide.then_some(BROWSE_STEP * s), current, alpha, active, s)
}

/// Reference dimensions are in the 1650-wide library artwork's coordinate space.
/// The two action groups collapse independently, leaving the centre for the album.
pub(crate) struct BrowserFooter {
    pub systems: Rect,
    pub label: bool,
    pub setup: Option<f32>,
    pub update: Option<f32>,
    pub left_end: f32,
    pub shelves: [f32; 2],
    pub divider: f32,
    pub layout: f32,
    pub pitch: Option<f32>,
}

impl BrowserFooter {
    pub const HEIGHT: f32 = 82.;

    pub fn unit(width: f32, scale: f32) -> f32 {
        // Scale the band and all its controls together, independently of the album row.
        let unit = (width / 1650.).clamp(0.90 * scale, 1.55 * scale).min(width / 490.);
        (unit * 0.75).max(0.01)
    }

    pub fn new(area: Rect, unit: f32, setup: bool, update: bool) -> Self {
        let w = area.width() / unit;
        let extras = (setup as u8 + update as u8) as f32 * 64.;
        let label = w >= 650. + extras;
        let width = if label { 204. } else { 54. };
        let wide = w >= width + extras + 590.;
        let inset = if w >= 1100. { 65. } else { 18. };
        let systems = Rect::from_center_size(
            Pos2::new(area.left() + (inset + width * 0.5) * unit, area.center().y),
            Vec2::new(width, 54.) * unit,
        );
        let mut left_end = systems.right();
        let mut extra = || {
            left_end += 64. * unit;
            left_end - 20. * unit
        };
        let setup = setup.then(&mut extra);
        let update = update.then(&mut extra);
        let layout = area.right() - (if w >= 1100. { 85. } else { 42. }) * unit;
        let pitch = wide.then_some(89. * unit);
        let first = layout - 2. * pitch.unwrap_or(0.);
        let gap = if wide { 128. } else { 78. } * unit;
        let star = first - gap;
        Self {
            systems, label, setup, update, left_end,
            shelves: [star - (if wide { 75. } else { 62. }) * unit, star],
            divider: star + gap * 0.46, layout, pitch,
        }
    }
}

#[test]
fn compact_browser_footer_scales_with_the_view() {
    for zoom in [0.8, 1., 1.5] {
        let unit = BrowserFooter::unit(1650. * zoom, zoom);
        assert!((BrowserFooter::HEIGHT * unit - 61.5 * zoom).abs() < 0.001);
    }
}

#[test]
fn footer_leaves_space_for_each_group() {
    for width in [490., 640., 800., 950., 1100., 1650.] {
        for unit in [1., 1.5] {
            let area = Rect::from_min_size(Pos2::new(20., 50.), Vec2::new(width, 82.) * unit);
            for setup in [true, false] {
                for update in [true, false] {
                    let f = BrowserFooter::new(area, unit, setup, update);
                    assert!(f.left_end + 38. * unit <= f.shelves[0]);
                    assert!(f.shelves[1] + 28. * unit < f.divider);
                    assert!(f.divider + 28. * unit < f.layout - 2. * f.pitch.unwrap_or(0.));
                    assert!(area.contains_rect(f.systems));
                    if width == 1650. {
                        assert_eq!(f.systems.size(), Vec2::new(204., 54.) * unit);
                        assert_eq!(f.pitch, Some(89. * unit));
                    }
                }
            }
        }
    }
}

pub(crate) fn layout_buttons(
    ui: &mut Ui, end: Pos2, pitch: Option<f32>, current: u8,
    alpha: f32, active: bool, s: f32,
) -> Option<u8> {
    let mut change = None;
    let shown = if current == 2 { 1 } else { current };
    for (mode, offset, hint) in [
        (0, 2., "Carousel"),
        (1, 1., "Cards · click again to change scroll direction"),
        (3, 0., "Text list"),
    ] {
        if pitch.is_none() && shown != mode {
            continue;
        }
        let c = end - Vec2::X * (offset * pitch.unwrap_or(0.));
        let r = ui.interact(
            Rect::from_center_size(c, Vec2::splat(56. * s)),
            ui.scope_id().with(("emu-layout", mode)),
            if active { Sense::click() } else { Sense::hover() },
        ).on_hover_text(if pitch.is_some() { hint } else if mode == 0 { "Carousel · Change layout" } else { "Change layout" })
         .on_hover_cursor(egui::CursorIcon::PointingHand);
        if r.clicked() {
            change = Some(if pitch.is_none() {
                crate::carousel::next_layout(current)
            } else if mode == 1 && current != 2 {
                2
            } else {
                mode
            });
        }
        layout_glyph(ui.painter(), c, mode, mode == shown, r.hovered(), alpha, s);
    }
    change
}

fn layout_glyph(p: &egui::Painter, c: Pos2, mode: u8, selected: bool, hot: bool, alpha: f32, s: f32) {
    let accent = highlight(p.ctx());
    let at = |x, y| c + Vec2::new(x, y) * s;
    let draw = |width: f32, color: Color32| {
        let stroke = Stroke::new((width * s).max(1.), color.gamma_multiply(alpha));
        let outline = |x, y, w, h, radius: f32| {
            p.rect_stroke(Rect::from_center_size(at(x, y), Vec2::new(w, h) * s),
                radius * s, stroke, egui::StrokeKind::Middle);
        };
        match mode {
            0 => crate::transport::icon_carousel(p, c, s, stroke.color),
            1 => {
                for x in [-8.7, 8.7] {
                    for y in [-8.7, 8.7] {
                        outline(x, y, 12., 12., 2.4);
                    }
                }
            }
            _ => {
                for y in [-10., 0., 10.] {
                    p.circle_filled(at(-13.5, y), (width * 0.5 + 0.7) * s, stroke.color);
                    p.line_segment([at(-7., y), at(14., y)], stroke);
                }
            }
        }
    };
    if selected || hot {
        let bounds = Rect::from_center_size(c, Vec2::new(56., 50.) * s);
        crate::home_dock::icon_button(p, bounds, accent, selected, alpha);
    }
    draw(2.15, if selected || hot { accent } else { Color32::WHITE });
}

pub(super) const RIGHT_INSET: f32 = 80.;

/// Return the icon scale and centre spacing in screen points. Tighten
/// gaps before shrinking the 60-point hit targets on a narrow window.
pub(super) fn session_spacing(width: f32, scale: f32, buttons: usize) -> (f32, f32) {
    let gaps = buttons.saturating_sub(1).max(1) as f32;
    let insets = crate::transport::shelf_heading(0., 0., 1.).0.center().x + RIGHT_INSET;
    let s = scale.min(width / (insets + 70. * gaps));
    let step = ((width - insets * s) / gaps).min(110. * s);
    (s, step)
}

pub(super) fn states(
    ui: &mut Ui,
    px: &dyn StateSlots,
    viewport: Pos2,
    step: f32,
    s: f32,
    alpha: f32,
    active: bool,
) {
    let actions = [(true, -1., "Save State"), (false, 1., "Load State")];
    for (i, (save, sign, name)) in actions.into_iter().enumerate() {
        let center = viewport + Vec2::X * (i + 1) as f32 * step;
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
pub(super) struct Slot {
    path: std::path::PathBuf,
    modified: Option<SystemTime>,
    pub(super) preview: Preview,
}

#[derive(Clone)]
struct Slots {
    checked: Instant,
    frame: u64,
    items: Arc<Vec<Slot>>,
}

// Share nine thumbnails across both menus. Check for replacement files on
// reopening and while a pending save might finish under an open menu.
pub(super) fn previews(ctx: &egui::Context, px: &dyn StateSlots) -> Arc<Vec<Slot>> {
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
fn session_buttons_share_the_full_band_without_a_reserved_center() {
    // At 720 points a four-button left group can cross the centre.
    let (s, step) = session_spacing(720., 1., 7);
    assert_eq!(s, 1.);
    assert!(54. + 3. * step + 30. > 360.);
    assert_eq!(session_spacing(1920., 1., 7), (1., 110.));
    for width in [360., 720., 980., 1920.] {
        for left in [2, 4] {
            for right in 2..=7 {
                let (s, step) = session_spacing(width, 1., left + right);
                let album = crate::transport::shelf_heading(0., 0., s).0.center().x;
                let last_left = album + (left - 1) as f32 * step;
                let first_right = width - RIGHT_INSET * s - (right - 1) as f32 * step;
                assert!(step + 0.001 >= 70. * s);
                assert!(first_right - last_left + 0.001 >= step);
            }
        }
    }
}
