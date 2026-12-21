//! Cover illumination, projected glass edges and the ROM index.
use super::*;
pub(crate) const ICE: Color32 = Color32::from_rgb(156, 220, 255);
pub(crate) fn highlight(ctx: &egui::Context) -> Color32 {
    crate::song_tint(ctx).unwrap_or(ICE)
}

const FALLBACK: Color32 = Color32::from_rgb(45, 99, 141);

// Fixed work per upload, even for full-resolution scans. Vote by hue so
// light and dark shades of the same artwork contribute to a single bin.
pub(crate) fn accent(img: &egui::ColorImage) -> Color32 {
    let [w, h] = img.size;
    if w == 0 || h == 0 {
        return FALLBACK;
    }
    let mut bins = [[0.0_f32; 4]; 24];
    for y in 0..32 {
        for x in 0..32 {
            let c = img.pixels[((2 * y + 1) * h / 64) * w + (2 * x + 1) * w / 64];
            if c.a() < 180 {
                continue;
            }
            let [r, g, b] = [c.r(), c.g(), c.b()].map(f32::from);
            let hi = r.max(g).max(b);
            let d = hi - r.min(g).min(b);
            if d < 22.0 || hi < 45.0 {
                continue;
            }
            let hue = if hi == r {
                (g - b) / d
            } else if hi == g {
                2.0 + (b - r) / d
            } else {
                4.0 + (r - g) / d
            };
            let bin = &mut bins[((hue * 4.0).round() as i32).rem_euclid(24) as usize];
            for (sum, v) in bin.iter_mut().zip([r, g, b, 1.0]) {
                *sum += d * v;
            }
        }
    }
    let [r, g, b, n] = bins.into_iter().max_by(|a, b| a[3].total_cmp(&b[3])).unwrap();
    if n < 300.0 {
        return FALLBACK;
    }
    let k = (220.0 / r.max(g).max(b)).min(1.7 / n);
    Color32::from_rgb((r * k) as u8, (g * k) as u8, (b * k) as u8)
}

#[derive(Default)]
pub(super) struct Light {
    rgb: Option<[f32; 3]>,
    mask: Option<egui::TextureHandle>,
}
impl Light {
    pub(super) fn paint(&mut self, p: &egui::Painter, rect: Rect, center: Pos2, c: Color32, a: f32) {
        let target = [c.r(), c.g(), c.b()].map(f32::from);
        let rgb = self.rgb.get_or_insert(target);
        let k = 1.0 - (-p.ctx().input(|i| i.stable_dt.min(0.1)) * 10.0).exp();
        for (x, v) in rgb.iter_mut().zip(target) {
            if (*x - v).abs() > 0.6 {
                *x += (v - *x) * k;
                p.ctx().request_repaint();
            } else {
                *x = v;
            }
        }
        let mask = self.mask.get_or_insert_with(|| {
            let pixels = (0..128 * 128)
                .map(|i| {
                    let d = ((i % 128) as f32 - 63.5).hypot((i / 128) as f32 - 63.5) / 63.5;
                    Color32::from_white_alpha(((1.0 - d * d).max(0.0).powi(3) * 255.0) as u8)
                })
                .collect();
            crate::shared_tex::load_tex(
                p.ctx(),
                "artwork-halo",
                egui::ColorImage::new([128, 128], pixels),
                egui::TextureOptions::LINEAR,
            )
        });
        let tint = Color32::from_rgb(rgb[0] as u8, rgb[1] as u8, rgb[2] as u8);
        let radius = rect.height().min(rect.width() * 0.72);
        for (pos, w, h, strength) in [
            (center, 1.95, 1.18, 0.65),
            (rect.center() + Vec2::Y * radius * 0.28, 1.37, 0.73, 0.24),
        ] {
            p.image(
                mask.id(),
                Rect::from_center_size(pos, Vec2::new(w, h) * radius),
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                tint.gamma_multiply(strength * a),
            );
        }
    }
}

// Rounded strips share the same perspective projection as the artwork.
// The reflected strip shows only the bottom quarter, fading to zero.
pub(super) fn glass(
    tx: f32,
    tz: f32,
    rot: f32,
    sc: f32,
    center: Pos2,
    w: f32,
    h: f32,
    tex: [usize; 2],
    id: egui::TextureId,
    opacity: f32,
    reflection: bool,
) -> (Mesh, Vec<Pos2>) {
    let mut mesh = Mesh::with_texture(id);
    let mut edge = Vec::with_capacity(48);
    let mut bottom = Vec::with_capacity(24);
    let ratio = (w / h) / (tex[0].max(1) as f32 / tex[1].max(1) as f32);
    let uv = Vec2::new(ratio.min(1.), ratio.recip().min(1.));
    let r = w.min(h) * 0.041;
    for i in 0..=22 {
        let j = i.min(22 - i);
        let t = (j as f32 / 6.0).min(1.0) * std::f32::consts::FRAC_PI_2;
        let x = if i < 6 {
            -w * 0.5 + r * (1. - t.cos())
        } else if i > 16 {
            w * 0.5 - r * (1. - t.cos())
        } else {
            (i as f32 - 11.) * (w - 2. * r) / 10.
        };
        let y = h * 0.5 - r * (1. - t.sin());
        for (k, sy) in [-y, y].into_iter().enumerate() {
            let fy = if reflection && k == 0 { y - h * 0.27 } else { sy };
            let py = if reflection { h - fy + 2. } else { fy };
            let (pos, _) = Carousel::project(tx, tz, rot, sc, center, x, py);
            if k == 0 {
                edge.push(pos)
            } else {
                bottom.push(pos)
            }
            mesh.vertices.push(Vertex {
                pos,
                uv: Pos2::new(0.5 + x / w * uv.x, 0.5 + fy / h * uv.y),
                color: Color32::from_white_alpha(if reflection && k == 0 {
                    0
                } else {
                    (255. * opacity) as u8
                }),
            });
        }
        if i > 0 {
            let b = (i - 1) * 2;
            mesh.indices
                .extend_from_slice(&[b, b + 1, b + 2, b + 1, b + 3, b + 2]);
        }
    }
    edge.extend(bottom.into_iter().rev());
    (mesh, edge)
}

pub(crate) fn bold(p: &egui::Painter, size: f32) -> FontId {
    let family = egui::FontFamily::Name("oxide-bold".into());
    if p.ctx().fonts(|f| f.definitions().families.contains_key(&family)) {
        FontId::new(size, family)
    } else {
        FontId::proportional(size)
    }
}

/// Extrude the rounded front face along the projected depth axis. The
/// artwork covers the hidden part of the side wall when drawn last.
pub(super) fn bevel(p: &egui::Painter, edge: &[Pos2], rot: f32, size: f32, opacity: f32) {
    let offset = Vec2::new(-rot.sin() * 0.029, 0.009) * size;
    let back: Vec<_> = edge.iter().map(|&v| v + offset).collect();
    let mut wall = Mesh::default();
    let high = Color32::from_rgb(179, 209, 231).gamma_multiply(opacity);
    let low = Color32::from_rgb(26, 39, 57).gamma_multiply(opacity);
    for (&a, &b) in edge.iter().zip(&back) {
        wall.colored_vertex(a, high);
        wall.colored_vertex(b, low);
    }
    for i in 0..edge.len() as u32 {
        let a = i * 2;
        let b = (a + 2) % (edge.len() as u32 * 2);
        wall.indices.extend_from_slice(&[a, a + 1, b, b, a + 1, b + 1]);
    }
    p.add(Shape::mesh(wall));
    p.add(Shape::closed_line(
        back,
        Stroke::new((size * 0.004).max(0.7), highlight(p.ctx()).gamma_multiply(0.58 * opacity)),
    ));
}

/// A single strip across the entire bubble, including its rounded pointer.
/// No stroke, duplicate alpha or gap at the base of the pointer.
pub(crate) fn bubble(r: Rect, x: f32, s: f32, alpha: f32) -> (Mesh, Vec<Pos2>) {
    let mut mesh = Mesh::default();
    let mut outline = Vec::with_capacity(70);
    let mut bottom = Vec::with_capacity(35);
    let radius = (21. * s).min(r.width() * 0.16).min(r.height() * 0.5);
    let half = (22. * s).min(r.width() * 0.22);
    let pivot = x.clamp(r.left() + radius + half + 0.5, r.right() - radius - half - 0.5);
    let top = Color32::from_rgba_unmultiplied(48, 54, 62, 233).gamma_multiply(alpha);
    let base = Color32::from_rgba_unmultiplied(22, 28, 35, 227).gamma_multiply(alpha);
    let mut column = |x: f32, inset: f32, tail: f32| {
        let a = Pos2::new(x, r.top() + inset);
        let b = Pos2::new(x, r.bottom() - inset + tail);
        let j = mesh.vertices.len() as u32;
        for v in [a, b] {
            mesh.colored_vertex(v, top.lerp_to_gamma(base, ((v.y - r.top()) / r.height()).min(1.)));
        }
        if j > 0 {
            mesh.indices
                .extend_from_slice(&[j - 2, j - 1, j, j - 1, j + 1, j]);
        }
        outline.push(a);
        bottom.push(b);
    };
    for i in 0..=34 {
        if i <= 8 || i >= 26 {
            let a = (i.min(34 - i) as f32 / 8.) * std::f32::consts::FRAC_PI_2;
            let dx = radius * (1. - a.cos());
            column(
                if i <= 8 { r.left() + dx } else { r.right() - dx },
                radius * (1. - a.sin()),
                0.,
            );
        } else {
            let u = (i as f32 - 17.) / 8.;
            let t = 1. - u.abs();
            column(pivot + u * half, 0., 18. * s * t * t * (3. - 2. * t));
        }
    }
    outline.extend(bottom.into_iter().rev());
    (mesh, outline)
}

pub(crate) fn sheen(p: &egui::Painter, r: Rect, radius: f32, top: Color32, bottom: Color32) {
    let mut m = Mesh::default();
    let radius = radius.min(r.height() / 2.).min(r.width() / 2.);
    for i in 0..=13 {
        let t = (i.min(13 - i) as f32 / 6.) * std::f32::consts::FRAC_PI_2;
        let dx = radius * (1. - t.sin());
        let dy = radius * (1. - t.cos());
        let y = if i <= 6 { r.top() + dy } else { r.bottom() - dy };
        let c = top.lerp_to_gamma(bottom, (y - r.top()) / r.height());
        for x in [r.left() + dx, r.right() - dx] {
            m.colored_vertex(Pos2::new(x, y), c);
        }
        if i > 0 {
            let j = 2 * i;
            m.indices.extend_from_slice(&[j - 2, j - 1, j, j - 1, j + 1, j]);
        }
    }
    p.add(Shape::mesh(m));
}

/// Hover intent: the flyout opens only after the pointer has rested on the
/// index rail this long (seconds). A quick sweep across the rail used to
/// flash the panel open and closed, re-laying out every row per frame.
const OPEN_DELAY: f64 = 0.14;

#[derive(Default)]
pub(super) struct Legend {
    pub(super) panel: Option<Rect>,
    anchor: Option<usize>,
    first: usize,
    /// Continuous position along the rail. Keep it fixed while the pointer
    /// crosses the gap to the rows, even between two item centres.
    fraction: f32,
    scroll: f32,
    /// egui time the pointer entered the rail, cleared when it leaves —
    /// starts the `OPEN_DELAY` hover-intent clock.
    entered: Option<f64>,
}

fn index(x: f32, rect: Rect, n: usize) -> usize {
    (((x - rect.left()) / rect.width().max(1.)).clamp(0., 1.) * n.saturating_sub(1) as f32).round() as usize
}
fn window(n: usize, pos: usize, count: usize) -> usize {
    pos.saturating_sub(count / 2).min(n.saturating_sub(count))
}
fn flip(p: Pos2) -> Pos2 {
    Pos2::new(p.y, p.x)
}

fn transpose(r: Rect) -> Rect {
    Rect::from_min_max(flip(r.min), flip(r.max))
}

pub(super) fn vertical(mode: Mode) -> bool {
    matches!(mode, Mode::VerticalGrid | Mode::TextList)
}

pub(crate) fn audio_rail_area(area: Rect) -> Rect {
    area.shrink2(Vec2::new(area.width() * 0.235, 0.))
}

/// Reserve the full rail even when filtering shortens the visible list.
pub(crate) fn audio_rail_bounds(area: Rect, s: f32) -> Rect {
    rail(audio_rail_area(area), s, Mode::Carousel, usize::MAX)
}

/// Short lists stay centered. Dense lists still use the full available rail.
pub(super) fn rail(rect: Rect, s: f32, mode: Mode, n: usize) -> Rect {
    let span = 38. * s * n.saturating_sub(1).max(1) as f32;
    if vertical(mode) {
        return Rect::from_center_size(
            Pos2::new(rect.right() - 48. * s, rect.center().y),
            Vec2::new(48. * s, (rect.height() - 96. * s).max(1.).min(span)),
        );
    }
    Rect::from_center_size(
        Pos2::new(rect.center().x, rect.bottom() - 48. * s),
        Vec2::new((1250. * s).min(rect.width() * 0.72).min(span), 48. * s),
    )
}

// Dense collections use a ruler with five intervals per section. The
// visual density never limits the precision of pointer input or the popup.
#[derive(Clone, Copy)]
struct IndexScale {
    items: usize,
    ticks: usize,
}

impl IndexScale {
    fn new(items: usize, length: f32, s: f32) -> Self {
        let intervals = ((length / (22. * s).max(10.)) as usize).clamp(1, 50);
        let ticks = if items <= intervals + 1 {
            items
        } else if intervals >= 5 {
            intervals / 5 * 5 + 1
        } else {
            intervals + 1
        };
        Self { items, ticks }
    }

    fn position(self, i: usize) -> f32 {
        i as f32 / (self.items - 1) as f32 * (self.ticks - 1) as f32
    }
}

pub(crate) fn selected_row(p: &egui::Painter, row: Rect, s: f32, alpha: f32) {
    let accent = crate::song_tint(p.ctx());
    // Keep white track names readable even with very bright artwork.
    let (top, bottom) = match accent {
        Some(c) => (c.gamma_multiply(alpha * 0.36), c.gamma_multiply(alpha * 0.15)),
        None => (
            Color32::from_rgb(91, 167, 213).gamma_multiply(alpha * 0.58),
            Color32::from_rgb(40, 93, 131).gamma_multiply(alpha * 0.45),
        ),
    };
    sheen(p, row, 6. * s, top, bottom);
    p.rect_stroke(
        row,
        6. * s,
        Stroke::new(1., accent.unwrap_or(ICE).gamma_multiply(0.65 * alpha)),
        egui::StrokeKind::Inside,
    );
}

fn draw_ticks(p: &egui::Painter, track: Rect, upright: bool, scale: IndexScale,
    current: usize, pivot: Option<f32>, s: f32, alpha: f32, accent: Option<Color32>) {
    let ticks = scale.ticks;
    let grouped = scale.items > ticks;
    let selected_at = scale.position(current);
    let base = track.center().y + 7. * s;
    for j in 0..ticks {
        let selected = j == selected_at.round() as usize;
        let at = if selected { selected_at } else { j as f32 };
        let d = pivot.map_or(99., |v| (v - at).abs());
        let minor = grouped && j % 5 != 0 && j + 1 != ticks;
        let wave = (-d * d * 0.245).exp();
        let height = if selected { 21. } else if minor { 9. } else { 14. };
        let h = (height + 27. * wave) * s;
        let col = if selected && (accent.is_some() || d > 0.45) {
            accent.unwrap_or(Color32::from_rgb(73, 228, 255))
        } else {
            let shade = if minor { 105. } else { 140. };
            Color32::from_gray(egui::lerp(shade..=255., wave) as u8)
        };
        let center = Pos2::new(
            track.left() + track.width() * at / (ticks - 1) as f32,
            base - h / 2.,
        );
        let width = ((if selected { 5. } else { 2.8 } + 4. * wave) * s).max(1.2);
        let mark = Rect::from_center_size(center, Vec2::new(width, h));
        let mark = if upright { transpose(mark) } else { mark };
        if wave > 0.03 || selected {
            for (e, v) in [(5., 0.055), (2., 0.13)] {
                p.rect_filled(
                    mark.expand(e * s),
                    4. * s,
                    col.gamma_multiply(alpha * v * if selected { 1. } else { wave }),
                );
            }
        }
        p.rect_filled(mark, 2. * s, col.gamma_multiply(alpha));
    }
}

// The outgoing index has no interaction or popup. Its orientation fades
// independently of the active layout's input region.
pub(super) fn fading_index(ui: &egui::Ui, area: Rect, mode: Mode, n: usize, cur: usize, s: f32, alpha: f32, accent: Option<Color32>) {
    let hit = rail(area, s, mode, n);
    if n < 2 || area.width() < 140. * s || !area.contains_rect(hit) { return; }
    let upright = vertical(mode);
    let track = if upright { transpose(hit) } else { hit };
    let scale = IndexScale::new(n, track.width(), s);
    draw_ticks(&ui.painter().with_clip_rect(area), track, upright, scale, cur, None, s, alpha, accent);
}

impl Carousel {
    pub(crate) fn over_index_popup(&self, ui: &egui::Ui) -> bool {
        self.legend.panel.is_some_and(|panel| {
            ui.input(|i| i.pointer.latest_pos().is_some_and(|pos| panel.contains(pos)))
        })
    }

    pub(super) fn index_ui(
        &mut self,
        ui: &mut egui::Ui,
        area: Rect,
        visible: &[usize],
        alpha: f32,
        active: bool,
        s: f32,
    ) {
        let n = visible.len();
        let upright = vertical(self.mode);
        let hit = rail(area, s, self.mode, n);
        // Compute ticks along a common axis, then transpose only their geometry.
        let track = if upright { transpose(hit) } else { hit };
        if n < 2 || area.width() < 140. * s || !area.contains_rect(hit) {
            self.legend = Legend::default();
            return;
        }
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        let pos = ctx.input(|i| i.pointer.latest_pos());
        let p = ui.painter().with_clip_rect(area);
        let response = ui.interact(hit, ui.scope_id().with("rom-index"), Sense::click_and_drag());
        let down = active && response.is_pointer_button_down_on();
        let clicking = down || response.clicked();
        let hot = active && (response.hovered() || clicking);
        let state = &mut self.legend;
        let stay = active
            && pos.is_some_and(|pt| {
                state.panel.is_some_and(|r| r.expand(3. * s).contains(pt))
                    && crate::input_gate::pointer_free(&ctx, ui.layer_id(), pt)
            });
        let open = state.anchor.is_some();
        if hot {
            let entered = *state.entered.get_or_insert(now);
            if clicking || open || now - entered >= OPEN_DELAY {
                let pt = pos.unwrap_or(hit.center());
                let x = if upright { pt.y } else { pt.x };
                state.fraction = ((x - track.left()) / track.width().max(1.)).clamp(0., 1.);
                state.anchor = Some(index(x, track, n));
                state.scroll = 0.;
            } else {
                let wait = (entered + OPEN_DELAY - now).max(0.001);
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
            }
        } else {
            state.entered = None;
            if !stay {
                *state = Legend::default();
            }
        }
        let focus = state.anchor.map(|i| i.min(n - 1));
        let cur = if self.mode == Mode::Carousel {
            self.current.round().clamp(0., (n - 1) as f32) as usize
        } else {
            visible.iter().position(|&i| i == self.sel).unwrap_or(0)
        };
        // Group dense collections visually, but scrub the full item range.
        let scale = IndexScale::new(n, track.width(), s);
        // Follow every input frame. Only the row index is discrete.
        let pivot = focus.map(|_| state.fraction * (scale.ticks - 1) as f32);
        let accent = crate::song_tint(&ctx);
        draw_ticks(&p, track, upright, scale, cur, pivot, s, alpha, accent);
        let Some(hover) = focus else { return };
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        let line = 37. * s;
        let available = if upright {
            area.height() - 10. * s
        } else {
            hit.top() - area.top() - 36. * s
        };
        if available < line + 28. * s {
            return;
        }
        let capacity = ((available - 28. * s) / line) as usize;
        let count = n.min(if n <= 14 { 14 } else { 7 }).min(capacity);
        let max_width = if upright {
            hit.left() - area.left() - 44. * s
        } else {
            area.width() - 8. * s
        };
        if max_width < 128. * s {
            return;
        }
        let w = (473. * s).min(max_width);
        let h = count as f32 * line + 28. * s;
        let px = track.left() + state.fraction * track.width();
        let left = if upright {
            hit.left() - 36. * s - w
        } else {
            (px - w * 0.5).clamp(area.left(), area.right() - w)
        };
        let top = if upright {
            (px - h * 0.5).clamp(area.top(), area.bottom() - h)
        } else {
            hit.top() - 36. * s - h
        };
        let panel = Rect::from_min_size(Pos2::new(left, top), Vec2::new(w, h));
        state.panel = Some(if upright {
            panel.with_max_x(hit.left())
        } else {
            panel.with_max_y(hit.top())
        });
        if hot {
            state.first = window(n, hover, count);
        }
        state.first = state.first.min(n - count);
        if stay && !hot {
            let dy = ctx.input(|i| i.smooth_scroll_delta.y);
            if dy != 0. {
                state.scroll -= dy / line;
                let steps = state.scroll.trunc() as isize;
                state.scroll -= steps as f32;
                state.first = state.first.saturating_add_signed(steps).min(n - count);
                ctx.request_repaint();
            }
        }
        let first = state.first;
        // The project control group is painted after the carousel.
        let p = if self.decomp_menu && self.mode == Mode::Carousel {
            p.with_layer_id(egui::LayerId::new(egui::Order::Foreground, ui.scope_id().with("project-index")))
        } else { p };
        let panel_response = ui.interact(panel, ui.scope_id().with("rom-index-rows"), Sense::click());
        let line_hover = pos
            .filter(|q| panel.contains(*q))
            .map(|q| first + (((q.y - panel.top() - 14. * s) / line) as usize).min(count - 1));
        let selected = if down || (active && response.clicked()) {
            Some(hover)
        } else if panel_response.clicked() {
            line_hover
        } else {
            None
        };
        let rim = accent.unwrap_or(Color32::from_rgb(191, 219, 239)).gamma_multiply(alpha * 0.61);
        // Semi-transparent like the Systems flyout: the bubble alone, no
        // dark drop shadow underneath (it made the panel read as opaque).
        let (mut surface, mut outline) =
            bubble(if upright { transpose(panel) } else { panel }, px, s, alpha);
        if upright {
            for vertex in &mut surface.vertices {
                vertex.pos = flip(vertex.pos);
            }
            for pt in &mut outline {
                *pt = flip(*pt);
            }
        }
        p.add(Shape::mesh(surface));
        p.add(Shape::closed_line(outline, Stroke::new(1., rim)));
        let col_w = if n >= 1000 { 103. } else { 91. } * s;
        for i in first..first + count {
            let cy = panel.top() + 14. * s + (i - first) as f32 * line + line / 2.;
            let lit = i == line_hover.unwrap_or(hover);
            let font = if lit {
                bold(&p, 25. * s)
            } else {
                FontId::proportional(25. * s)
            };
            if lit {
                let row =
                    Rect::from_center_size(Pos2::new(panel.center().x, cy), Vec2::new(w - 12. * s, line));
                selected_row(&p, row, s, alpha);
            }
            p.text(
                Pos2::new(left + col_w - 32. * s, cy),
                Align2::RIGHT_CENTER,
                format!("{:02}", i + 1),
                FontId::proportional(23. * s),
                Color32::WHITE.gamma_multiply(if lit { alpha } else { alpha * 0.74 }),
            );
            let max_text = (w - col_w - 12. * s).max(1.);
            let item = visible[i];
            // One cached egui layout per visible title. Avoid binary-searching
            // a series of new strings whenever a sweep reveals a new window.
            let mut job = crate::emoji::rich_job(
                &self.items[item].title,
                egui::text::TextFormat::simple(font.clone(), Color32::PLACEHOLDER),
            );
            job.wrap = egui::text::TextWrapping {
                max_width: max_text,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = ctx.fonts_mut(|f| f.layout_job(job));
            let origin = Pos2::new(left + col_w, cy - galley.size().y * 0.5);
            let tint = Color32::WHITE.gamma_multiply(if lit { alpha } else { 0.94 * alpha });
            p.galley(origin, galley.clone(), tint);
            crate::emoji::galley_overlay(&p, origin, &galley, font.size, tint);
        }
        if let Some(i) = selected {
            self.velocity = 0.;
            if down && self.mode == Mode::Carousel && response.dragged() {
                self.current = i as f32;
            }
            self.grid_vel = 0.;
            self.select_vi(i, egui::Modifiers::NONE, visible);
            if let Some((geo, view)) = &self.nav_geo
                && self.mode != Mode::Carousel
                && let Some(card) = geo.card_rect(i, 0.)
            {
                let delta = card.center() - view.center();
                self.grid_target = if geo.horizontal { delta.x } else { delta.y }.clamp(0., geo.max_scroll);
                if down && response.dragged() {
                    self.grid_current = self.grid_target;
                }
            } else {
                self.reveal_visible(i);
            }

            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn popup_has_one_closed_contour_without_a_line_across_the_pointer() {
        for s in [0.435, 1., 2.] {
            let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(473., 287.) * s);
            for x in [r.left(), r.center().x, r.right()] {
                let (mesh, path) = bubble(r, x, s, 1.);
                assert!(mesh.is_valid());
                assert_eq!(path.len(), mesh.vertices.len());
                assert!(path.iter().all(|v| r.x_range().contains(v.x)));
                let tip = path.iter().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
                assert!((tip.y - r.bottom() - 18. * s).abs() < 0.001);
                assert!(!path.windows(2).any(|p| p[0].y >= r.bottom()
                    && p[1].y >= r.bottom()
                    && (p[0].x - tip.x) * (p[1].x - tip.x) < 0.));
            }
        }
    }

    #[test]
    fn glass_preserves_carousel_motion() {
        let cfg = settings::Carousel::default();
        let mut c = Carousel::new();
        for j in -48..=48 {
            let i = j as f32 / 8.;
            c.rom_mode = false;
            let reference = c.item_transform(i, 400., 400., 480., &cfg, 1.);
            c.rom_mode = true;
            assert_eq!(reference, c.item_transform(i, 400., 400., 480., &cfg, 1.));
        }
    }

    #[test]
    fn legend_reaches_both_ends_and_centers_short_lists() {
        let r = Rect::from_min_max(Pos2::new(10., 0.), Pos2::new(105., 25.));
        assert_eq!(index(-1., r, 3000), 0);
        assert_eq!(index(120., r, 3000), 2999);
        assert_eq!(window(3000, 2999, 9), 2991);
        assert_eq!(window(12, 9, 12), 0);
        assert_eq!(window(100, 50, 9), 46);
    }
    #[test]
    fn large_indexes_group_marks_without_quantizing_selection() {
        for length in [180., 480., 1250.] {
            let scale = IndexScale::new(100_000, length, 1.);
            assert!(scale.ticks <= 51);
            assert_eq!((scale.ticks - 1) % 5, 0);
            assert!(length / (scale.ticks - 1) as f32 >= 22.);
            assert_eq!(scale.position(0), 0.);
            assert_eq!(scale.position(99_999), (scale.ticks - 1) as f32);
            assert!(scale.position(50_001) > scale.position(50_000));
        }
        assert_eq!(IndexScale::new(10, 342., 1.).ticks, 10);
    }

    #[test]
    fn short_indexes_center_marks_and_keep_dense_lists_full_length() {
        let area = Rect::from_min_size(Pos2::new(23., 42.), Vec2::new(2200., 960.));
        for mode in [Mode::Carousel, Mode::HorizontalGrid, Mode::VerticalGrid, Mode::TextList] {
            let axis = |n| {
                let r = rail(area, 1., mode, n);
                if vertical(mode) { transpose(r) } else { r }
            };
            let short = axis(10);
            assert_eq!(short.center().x, if vertical(mode) { area.center().y } else { area.center().x });
            assert_eq!(short.width(), 9. * 38.);
            for i in 0..10 {
                assert_eq!(index(short.left() + i as f32 * 38., short, 10), i);
            }
            assert_eq!(axis(2).width(), 38.);
            assert_eq!(axis(1000).width(), if vertical(mode) { 864. } else { 1250. });
        }
    }

    #[test]
    fn audio_index_and_picker_follow_playback_accent() {
        let ctx = egui::Context::default();
        let mut c = Carousel::new();
        c.audio_view = true;
        c.add_files(&[PathBuf::from("a.mp3"), PathBuf::from("b.mp3")]);
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 700.));
        let pt = rail(area, 1., Mode::Carousel, 2).right_center() - Vec2::X;
        for (k, (audio, rom, project, accent)) in [
            (true, false, false, None),
            (true, false, false, Some(Color32::GOLD)),
            (false, true, false, Some(Color32::LIGHT_GREEN)),
            (false, false, true, Some(Color32::GOLD)),
            (false, false, true, None),
        ].into_iter().enumerate() {
            (c.audio_view, c.rom_mode, c.decomp_menu) = (audio, rom, project);
            crate::set_song_tint(&ctx, accent);
            let mut out = ctx.run_ui(egui::RawInput {
                screen_rect: Some(area),
                // Past the hover intent, so the flyout is open for the
                // stroke check below.
                time: Some(k as f64 * 0.2),
                events: vec![egui::Event::PointerMoved(pt)],
                ..Default::default()
            }, |ui| c.index_ui(ui, area, &[0, 1], 1., true, 1.));
            out.textures_delta.clear();
            let tick = accent.unwrap_or(Color32::from_rgb(73, 228, 255));
            assert!(out.shapes.iter().any(|s| matches!(&s.shape, Shape::Rect(r) if r.fill == tick)));
            if c.legend.panel.is_some() {
                let edge = accent.unwrap_or(ICE).gamma_multiply(0.65);
                assert!(out.shapes.iter().any(|s| matches!(&s.shape, Shape::Rect(r) if r.stroke.color == edge)));
            }
        }
    }

    #[test]
    fn legend_drags_and_selects_filtered_rows() {
        let ctx = egui::Context::default();
        let mut c = Carousel::new();
        c.rom_mode = true;
        for i in 0..12 {
            let path = PathBuf::from(format!("Game {i}.zip"));
            c.items.push(Carousel::rom_item(path, &|_| None, &None, "Arcade"));
        }
        let visible = [1, 4, 7, 9];
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 700.));
        let track = rail(area, 1., Mode::Carousel, visible.len());
        let frame = |c: &mut Carousel, pt: Pos2, press: Option<bool>| {
            let mut events = vec![egui::Event::PointerMoved(pt)];
            if let Some(pressed) = press {
                events.push(egui::Event::PointerButton {
                    pos: pt,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let input = egui::RawInput {
                screen_rect: Some(area),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| c.index_ui(ui, area, &visible, 1., true, 1.));
            out.textures_delta.clear();
        };
        let start = track.left_center() + Vec2::X;
        let end = track.right_center() - Vec2::X;
        frame(&mut c, start, None);
        frame(&mut c, start, Some(true));
        frame(&mut c, end, None);
        frame(&mut c, end, Some(false));
        assert_eq!((c.sel, c.target), (9, 3.));
        let pt = c.legend.panel.unwrap().center_top() + Vec2::Y * 69.;
        frame(&mut c, pt, None);
        frame(&mut c, pt, Some(true));
        frame(&mut c, pt, Some(false));
        assert_eq!((c.sel, c.target), (4, 1.));
        for mode in [Mode::VerticalGrid, Mode::TextList, Mode::HorizontalGrid] {
            c.mode = mode;
            c.legend = Legend::default();
            let strip = rail(area, 1., mode, visible.len());
            let start = if vertical(mode) {
                strip.center_top() + Vec2::Y
            } else {
                strip.left_center() + Vec2::X
            };
            let end = if vertical(mode) {
                strip.center_bottom() - Vec2::Y
            } else {
                strip.right_center() - Vec2::X
            };
            frame(&mut c, start, None);
            frame(&mut c, start, Some(true));
            assert_eq!(c.sel, 1);
            frame(&mut c, end, None);
            frame(&mut c, end, Some(false));
            assert_eq!(c.sel, 9);
            let panel = c.legend.panel.unwrap();
            assert!(area.contains_rect(panel));
            if vertical(mode) {
                assert_eq!(panel.right(), strip.left());
            } else {
                assert_eq!(panel.bottom(), strip.top());
            }
            let row = panel.center_top() + Vec2::Y * 69.;
            frame(&mut c, row, None);
            frame(&mut c, row, Some(true));
            frame(&mut c, row, Some(false));
            assert_eq!(c.sel, 4);
        }
    }

    /// Owner request: the index flyout is see-through like the Systems
    /// flyout. Nothing opaque or dark may be painted under its bubble.
    #[test]
    fn index_flyout_is_semi_transparent_without_a_dark_backing() {
        let ctx = egui::Context::default();
        let mut c = Carousel::new();
        c.rom_mode = true;
        for i in 0..12 {
            c.items.push(Carousel::rom_item(PathBuf::from(format!("Game {i}.zip")), &|_| None, &None, "Arcade"));
        }
        let visible: Vec<usize> = (0..12).collect();
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 700.));
        let track = rail(area, 1., Mode::Carousel, visible.len());
        let mut shapes = Vec::new();
        // Frame 0 registers the widget (hover lands on the next pass), 1
        // starts the hover-intent clock, 2 is past the delay: flyout open.
        for t in [0.0, 0.05, 0.25] {
            let input = egui::RawInput {
                screen_rect: Some(area),
                time: Some(t),
                events: vec![egui::Event::PointerMoved(track.center())],
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| c.index_ui(ui, area, &visible, 1., true, 1.));
            out.textures_delta.clear();
            shapes = out.shapes;
        }
        let panel = c.legend.panel.expect("flyout open");
        let inside = panel.center();
        for clipped in &shapes {
            match &clipped.shape {
                Shape::Rect(r) if r.rect.contains(inside) => {
                    assert!(r.fill.a() == 0 || r.fill.r() > 40 || r.fill.g() > 40, "no dark backing rect: {:?}", r.fill);
                }
                Shape::Mesh(m) if m.vertices.iter().any(|v| v.pos.y > panel.top() && v.pos.y < panel.bottom()) => {
                    // The bubble surface keeps its own translucency.
                    assert!(m.vertices.iter().all(|v| v.color.a() < 255), "bubble stays translucent");
                }
                _ => {}
            }
        }
    }

    /// Owner report: the index flyout was clunky when moving the mouse
    /// around fast. A pass across the rail must not flash the panel open
    /// — it opens only after the pointer has rested on the rail.
    #[test]
    fn the_flyout_waits_for_the_pointer_to_rest_on_the_rail() {
        let ctx = egui::Context::default();
        let mut c = Carousel::new();
        c.rom_mode = true;
        for i in 0..12 {
            c.items.push(Carousel::rom_item(PathBuf::from(format!("Game {i}.zip")), &|_| None, &None, "Arcade"));
        }
        let visible: Vec<usize> = (0..12).collect();
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 700.));
        let track = rail(area, 1., Mode::Carousel, visible.len());
        let frame = |c: &mut Carousel, pt: Pos2, t: f64| {
            let input = egui::RawInput {
                screen_rect: Some(area),
                time: Some(t),
                events: vec![egui::Event::PointerMoved(pt)],
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| c.index_ui(ui, area, &visible, 1., true, 1.));
            out.textures_delta.clear();
        };
        // A quick pass: the pointer crosses the rail and leaves before the
        // hover-intent delay elapses.
        for (k, x) in [0.15, 0.3, 0.45].into_iter().enumerate() {
            let pt = Pos2::new(track.left() + track.width() * x, track.center().y);
            frame(&mut c, pt, 1.0 + k as f64 / 60.0);
            assert!(c.legend.panel.is_none(), "opened mid-sweep (frame {k})");
        }
        let above = Pos2::new(track.center().x, track.top() - 20.);
        frame(&mut c, above, 1.0 + 3. / 60.);
        assert!(c.legend.anchor.is_none() && c.legend.panel.is_none());

        // Resting on the rail opens it once the delay has passed.
        let rest = Pos2::new(track.left() + track.width() * 0.5, track.center().y);
        frame(&mut c, rest, 2.0);
        assert!(c.legend.panel.is_none(), "opened before the delay");
        frame(&mut c, rest, 2.0 + OPEN_DELAY - 0.02);
        assert!(c.legend.panel.is_none(), "opened before the delay");
        frame(&mut c, rest, 2.0 + OPEN_DELAY + 0.01);
        assert!(c.legend.panel.is_some(), "did not open after resting");
        assert_eq!(c.legend.anchor, Some(index(rest.x, track, visible.len())));
    }

    #[test]
    fn fast_sweeps_and_reversals_track_the_pointer_on_every_frame() {
        for mode in [Mode::Carousel, Mode::VerticalGrid] {
            let ctx = egui::Context::default();
            let mut c = Carousel::new();
            c.rom_mode = true;
            c.mode = mode;
            for i in 0..60 {
                c.items.push(Carousel::rom_item(PathBuf::from(format!("Game {i}.zip")), &|_| None, &None, "Arcade"));
            }
            let visible: Vec<usize> = (0..60).collect();
            let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 800.));
            let hit = rail(area, 1., mode, visible.len());
            let track = if vertical(mode) { transpose(hit) } else { hit };
            let frame = |c: &mut Carousel, pt: Pos2, t: f64| {
                let input = egui::RawInput {
                    screen_rect: Some(area),
                    time: Some(t),
                    events: vec![egui::Event::PointerMoved(pt)],
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| c.index_ui(ui, area, &visible, 1., true, 1.));
                out.textures_delta.clear();
            };
            frame(&mut c, hit.center(), 0.);
            frame(&mut c, hit.center(), 0.05);
            frame(&mut c, hit.center(), 0.21);
            assert!(c.legend.panel.is_some());
            // Includes two positions inside the same item, then a reversal
            // and both ends. No extra idle frame to catch up.
            for (step, f) in [0.41, 0.414, 0.64, 0.36, 0.99, 0.01, 0.52].into_iter().enumerate() {
                let x = track.left() + track.width() * f;
                let pt = Pos2::new(x, track.center().y);
                frame(&mut c, if vertical(mode) { flip(pt) } else { pt }, 0.22 + step as f64 / 120.);
                let item = index(x, track, visible.len());
                assert_eq!(c.legend.anchor, Some(item), "stale item at step {step}");
                assert_eq!(c.legend.first, window(visible.len(), item, 7));
                let panel = c.legend.panel.unwrap();
                if (0.3..0.7).contains(&f) {
                    let center = if vertical(mode) { panel.center().y } else { panel.center().x };
                    assert!((center - x).abs() < 0.01, "panel jumped to a tick at {step}");
                }
            }
            let panel = c.legend.panel.unwrap();
            frame(&mut c, panel.center(), 0.30);
            assert_eq!(c.legend.panel, Some(panel), "panel jumped when entering it");
        }
    }

    #[test]
    fn card_index_never_scrolls_backwards_across_rows() {
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 700.));
        let cfg = settings::Carousel::default();
        for grid in [
            GridGeo::vertical(area, 43, &cfg, 1.),
            GridGeo::horizontal(area, 43, &cfg, 1., 2, true),
        ] {
            let at = |i| {
                let p = grid.card_rect(i, 0.).unwrap().center();
                if grid.horizontal { p.x } else { p.y }
            };
            for i in 1..43 {
                assert!(at(i) >= at(i - 1));
            }
            assert!(at(42) > at(0));
        }
    }

    #[test]
    fn artwork_light_ignores_black_frames_and_white_type() {
        let mut image = egui::ColorImage::new([32, 32], vec![Color32::BLACK; 1024]);
        image.pixels[0..180].fill(Color32::WHITE);
        image.pixels[200..480].fill(Color32::from_rgb(240, 150, 22));
        let c = accent(&image);
        assert!(c.r() > c.g() && c.g() > c.b() * 3);
    }
}
