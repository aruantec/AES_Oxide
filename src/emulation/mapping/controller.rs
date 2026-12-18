//! A small, projected controller mesh. The live pose drives the shell, sticks,
//! keys, hit targets and the endpoints of the diagram's leader lines together.
use super::Sample;
use eframe::egui::{self, Color32 as C, Mesh, Painter, Pos2, Rect, Stroke, Vec2, vec2};
use std::f32::consts::{PI, TAU};

pub(super) const ICE: C = C::from_rgb(130, 209, 255);
pub(super) fn accent(i: usize, ps: bool) -> C {
    if ps {
        return match i {
            12 => C::from_rgb(77, 233, 210),
            13 => C::from_rgb(255, 102, 110),
            14 => C::from_rgb(100, 185, 255),
            15 => C::from_rgb(255, 154, 177),
            _ => ICE,
        };
    }
    match i {
        12 => C::from_rgb(255, 215, 54),
        13 => C::from_rgb(255, 82, 91),
        14 => C::from_rgb(136, 238, 70),
        15 => C::from_rgb(76, 195, 255),
        _ => ICE,
    }
}

pub(super) fn glow(p: &Painter, center: Pos2, radius: Vec2, color: C) {
    let mut m = Mesh::default();
    m.colored_vertex(center, color);
    for j in 0..=48 {
        m.colored_vertex(
            center + Vec2::angled(TAU * j as f32 / 48.) * radius,
            C::TRANSPARENT,
        );
        if j != 0 {
            m.add_triangle(0, j, j + 1);
        }
    }
    p.add(m);
}

const POS: [(f32, f32); 18] = [
    (-48., -59.),
    (-169., -52.),
    (93., 41.),
    (48., -59.),
    (-90., 17.),
    (-62., 45.),
    (-90., 73.),
    (-118., 45.),
    (-144., -174.),
    (144., -174.),
    (-191., -155.),
    (191., -155.),
    (168., -98.),
    (212., -54.),
    (168., -10.),
    (124., -54.),
    (-169., -52.),
    (93., 41.),
];

// Keep the input indices fixed across both shells. Only the projected
// positions, artwork and physical button names depend on the layout.
#[derive(Clone, Copy, Default)]
pub(super) struct Layout(pub f32);

impl Layout {
    pub fn ps(self) -> bool {
        self.0 >= 0.5
    }

    fn sockets(self) -> (Vec2, Vec2) {
        let t = self.0;
        let mid = egui::lerp(vec2(-129.5, -3.5)..=vec2(-137., 6.), t);
        let (s, c) = (-PI * t).sin_cos();
        let delta = egui::lerp(vec2(-39.5, -48.5)..=vec2(-44., -51.), t);
        let orbit = vec2(c * delta.x - s * delta.y, s * delta.x + c * delta.y);
        (mid + orbit, mid - orbit)
    }

    fn position(self, i: usize) -> Vec2 {
        let (x, y) = POS[i];
        let to = match i {
            0 => vec2(-133., -107.),
            3 => vec2(133., -107.),
            1 | 16 => return self.sockets().0,
            2 | 17 => vec2(93., 57.),
            4..=7 => return self.sockets().1 + Vec2::angled((i as f32 - 5.) * PI * 0.5) * 31.,
            12..=15 => vec2(181., -45.) + Vec2::angled((i as f32 - 13.) * PI * 0.5) * 48.,
            _ => return vec2(x, y),
        };
        let mut pt = egui::lerp(vec2(x, y)..=to, self.0);
        // Keep Create above the rotating D-pad on the way across.
        if i == 0 || i == 3 {
            pt += vec2(if i == 0 { 16. } else { -16. }, -34.) * (self.0 * PI).sin();
        }
        pt
    }
}

pub(super) fn symbol(p: &Painter, center: Pos2, i: usize, r: f32, color: C) {
    let line = Stroke::new(r * 0.28, color);
    let at = |x: f32, y: f32| center + vec2(x, y) * r;
    match i {
        12 => {
            p.add(egui::Shape::closed_line(
                vec![at(0., -1.08), at(1., 0.8), at(-1., 0.8)],
                line,
            ));
        }
        13 => {
            p.circle_stroke(center, r, line);
        }
        14 => {
            for side in [-0.85, 0.85] {
                p.line_segment([at(side, -0.85), at(-side, 0.85)], line);
            }
        }
        15 => {
            p.rect_stroke(
                Rect::from_center_size(center, Vec2::splat(1.7 * r)),
                0.,
                line,
                egui::StrokeKind::Middle,
            );
        }
        _ => {}
    }
}

#[derive(Default)]
pub(super) struct Pose {
    turn: Vec2,
    pub layout: Layout,
    push: [f32; 16],
    travel: [Vec2; 2],
}

impl Pose {
    pub fn update(&mut self, input: Sample, selected: usize, dt: f32) {
        let t = 1. - (-dt.min(0.1) * 13.).exp();
        let Vec2 { x, y } = self.layout.position(selected);
        let pressed = input.held | input.pressed;
        let emph = if pressed != 0 { 1. } else { 0.42 };
        let goal = vec2(x / 1020., y / 890.) * emph;
        self.turn += (goal - self.turn) * t;
        for (i, a) in self.push.iter_mut().enumerate() {
            if input.pressed & (1 << i) != 0 {
                *a = 1.;
            }
            *a += (((pressed >> i) & 1) as f32 - *a) * t;
        }
        for (v, [x, y]) in self.travel.iter_mut().zip(input.sticks) {
            *v += (vec2(x, -y) / x.hypot(y).max(1.) * 13. - *v) * t;
        }
    }

    pub fn draw(&self, p: &Painter, center: Pos2, k: f32, selected: usize) -> [Pos2; 18] {
        let ice = crate::song_tint(p.ctx()).unwrap_or(ICE);
        let (sy, cy) = self.turn.x.sin_cos();
        let (sx, cx) = self.turn.y.sin_cos();
        let layout = self.layout;
        let model = Model {
            layout,
            p,
            center,
            k,
            sy,
            cy,
            sx,
            cx,
        };
        let white = C::from_rgb(226, 238, 248);
        let point = |i: usize, z: f32| {
            let v = layout.position(i);
            model.at(v.x, v.y, z)
        };
        let mut anchors = std::array::from_fn(|i| point(i, 50.));
        let active = |i: usize| selected == i || self.push[i] > 0.1;
        glow(
            p,
            center + vec2(0., 202.) * k,
            vec2(344., 24.) * k,
            C::from_rgba_unmultiplied(101, 182, 248, 108),
        );
        for side in [-1., 1.] {
            glow(
                p,
                center + vec2(side * 230., 201.) * k,
                vec2(85., 13.) * k,
                C::from_rgb(6, 8, 11),
            );
        }
        for i in 8..12 {
            let travel = self.push[i] * 7.;
            let side = if i % 2 == 0 { -1. } else { 1. };
            anchors[i] = model.shoulder(side, i < 10, travel, active(i));
        }
        model.shell();
        if layout.0 > 0. {
            model.touchpad();
        }
        model.dpad(&self.push, selected, &mut anchors);
        for (j, i) in [1, 2].into_iter().enumerate() {
            let Vec2 { x, y } = layout.position(i);
            let ring = active(i) || selected == j + 16 || self.travel[j].length() > 5.;
            model.disc(
                x,
                y,
                42.,
                59.,
                &[
                    (1., 0., 26),
                    (0.94, 2., 74),
                    (0.87, 4., 120),
                    (0.83, 5., 43),
                    (0.8, 3., 2),
                    (0.72, -2., 5),
                    (0.6, 0., 49),
                    (0., 0., 16),
                ],
                ring.then_some(ice),
            );
            let (x, y) = (x + self.travel[j].x, y + self.travel[j].y);
            let h = 74. - 7. * self.push[i];
            model.disc(
                x,
                y + 5.,
                h - 12.,
                40.,
                &[(1., -8., 4), (0.94, -4., 13), (0., 0., 5)],
                None,
            );
            model.disc(
                x,
                y,
                h,
                39.,
                &[
                    (1., -7., 8),
                    (0.99, -1., 36),
                    (0.95, 1., 88),
                    (0.91, 2., 45),
                    (0.79, 3., 54),
                    (0.76, 2., 12),
                    (0.71, 0., -56),
                    (0.64, -2., -27),
                    (0., -4., 29),
                ],
                ring.then_some(ice),
            );
            anchors[i] = model.at(x, y, h);
            anchors[16 + j] = anchors[i];
        }
        for i in 12..16 {
            let Vec2 { x, y } = layout.position(i);
            let c = accent(i, layout.ps());
            let h = 56. - self.push[i] * 6.;
            model.disc(
                x,
                y,
                h,
                25.,
                &[
                    (1., -10., 6),
                    (0.9, -8., 2),
                    (0.88, -3., 27),
                    (0.82, 0., 115),
                    (0.78, 1., 36),
                    (0.67, 3., 12),
                    (0., 5., 4),
                ],
                active(i).then_some(c),
            );
            let at = point(i, h + 5.);
            anchors[i] = at;
            if active(i) {
                glow(p, at, Vec2::splat(22. * k), c.gamma_multiply(0.5));
            }
            let ink = if self.push[i] > 0.4 { C::WHITE } else { c };
            let fade = ((layout.0 * 2. - 1.).abs() * 2.2).min(1.);
            if layout.ps() {
                symbol(p, at, i, 9.5 * k, ink.gamma_multiply(fade));
            } else {
                model.letter(i, x, y, h + 5., ink.gamma_multiply(fade));
            }
        }
        for i in [0, 3] {
            let at = point(i, 54. - self.push[i] * 4.);
            anchors[i] = at;
            let r = Rect::from_center_size(at, egui::lerp(vec2(46., 26.)..=vec2(13., 29.), layout.0) * k);
            p.rect_filled(r.expand(3. * k), 18. * k, C::BLACK);
            p.rect_filled(r, 13. * k, if active(i) { ice } else { C::from_rgb(24, 28, 33) });
            glow(
                p,
                r.center_top() + vec2(0., 6.) * k,
                vec2(20. - 14. * layout.0, 6.) * k,
                C::from_white_alpha(83),
            );
            let stroke = Stroke::new(1.9 * k, if active(i) { C::BLACK } else { white });
            if layout.ps() {
                p.rect_stroke(
                    r,
                    7. * k,
                    Stroke::new(k, C::from_gray(102)),
                    egui::StrokeKind::Inside,
                );
            } else if i == 0 {
                for d in [-2., 2.] {
                    p.rect_stroke(
                        Rect::from_center_size(at + Vec2::splat(d * k), vec2(12., 9.) * k),
                        k,
                        stroke,
                        egui::StrokeKind::Middle,
                    );
                }
            } else {
                for y in [-4., 0., 4.] {
                    p.line_segment([at + vec2(-7., y) * k, at + vec2(7., y) * k], stroke);
                }
            }
        }
        let home_y = -14. + 36. * layout.0;
        let home = model.at(0., home_y, 54.);
        model.disc(
            0.,
            home_y,
            52.,
            23.,
            &[(1., -5., 6), (0.92, 1., 68), (0.86, 2., 12), (0., 4., 22)],
            None,
        );
        glow(
            p,
            home,
            Vec2::splat(39. * k),
            C::from_rgba_unmultiplied(53, 161, 255, 117),
        );
        p.circle_stroke(home, 16. * k, Stroke::new(1.7 * k, ice));
        p.add(egui::Shape::closed_line(
            vec![
                home + vec2(-5., -8.) * k,
                home + vec2(8., 0.) * k,
                home + vec2(-5., 8.) * k,
            ],
            Stroke::new(2.5 * k, ice),
        ));
        if layout.0 > 0. {
            let mute = model.at(0., home_y + 33., 48.);
            p.rect_filled(
                Rect::from_center_size(mute, vec2(27., 6.) * k),
                3. * k,
                C::from_black_alpha((232. * layout.0) as u8),
            );
            p.line_segment(
                [mute - vec2(9., 0.) * k, mute + vec2(9., 0.) * k],
                Stroke::new(k, ice.gamma_multiply(layout.0 * 0.6)),
            );
        }
        anchors
    }
}

struct Model<'a> {
    layout: Layout,
    p: &'a Painter,
    center: Pos2,
    k: f32,
    sy: f32,
    cy: f32,
    sx: f32,
    cx: f32,
}

fn curve(t: f32, [a, b, c, d]: [Vec2; 4]) -> Vec2 {
    let v = 1. - t;
    a * v.powi(3) + b * (3. * t * v * v) + c * (3. * v * t * t) + d * t.powi(3)
}

fn steel(t: f32) -> C {
    C::from_rgb((t * 0.93) as u8, t as u8, (t * 1.1) as u8)
}

fn quad(m: &mut Mesh, stride: u32) {
    let i = m.vertices.len() as u32 - 1;
    m.add_triangle(i - 1, i, i - stride);
    m.add_triangle(i - 1, i - stride, i - stride - 1);
}

impl Model<'_> {
    fn at(&self, x: f32, y: f32, z: f32) -> Pos2 {
        let (x, z) = (self.cy * x - self.sy * z, self.sy * x + self.cy * z);
        let (y, z) = (self.cx * y - self.sx * z, self.sx * y + self.cx * z);
        self.center + vec2(x, y) * (self.k * 1550. / (1600. - z))
    }

    // Custom egui meshes have no implicit edge coverage. Fade the outside of
    // the projected outline over one physical pixel, even on a HiDPI monitor.
    fn fringe(&self) -> f32 {
        1.25 / self.p.pixels_per_point()
    }

    fn rim(&self, contour: &[(Pos2, C)], side: f32) {
        let mut m = Mesh::default();
        let coverage = self.fringe();
        for (i, &(point, color)) in contour.iter().enumerate() {
            let prev = contour[i.saturating_sub(1)].0;
            let next = contour[(i + 1).min(contour.len() - 1)].0;
            let normal = (next - prev).normalized().rot90() * side;
            // Width in points for the plastic bevel, in pixels for coverage.
            for (j, (width, intensity)) in [
                (-4.3 * self.k, 0.),
                (-1.1 * self.k, 0.48),
                (0., 1.),
                (coverage, 0.),
            ]
            .into_iter()
            .enumerate()
            {
                m.colored_vertex(point + normal * width, color.gamma_multiply(intensity));
                if i * j != 0 {
                    quad(&mut m, 4);
                }
            }
        }
        self.p.add(m);
    }

    fn shoulder(&self, sign: f32, trigger: bool, travel: f32, lit: bool) -> Pos2 {
        let ice = crate::song_tint(self.p.ctx()).unwrap_or(ICE);
        let (x, y, w, z) = if trigger {
            (155., -181., 41., -23.)
        } else {
            (166., -168., 64., 0.)
        };
        let pos = |u: f32, v: f32| {
            self.at(
                sign * (x + u * (w + v * 6.)),
                y + travel + u * 7. + 14. * u.powi(6) + v * 47.,
                z + v * 11.,
            )
        };
        let mut m = Mesh::default();
        for (j, (v, b)) in [(0., 185.), (0.035, 106.), (0.11, 42.), (0.2, 29.), (1., 8.)]
            .into_iter()
            .enumerate()
        {
            for i in 0..=96 {
                let u = i as f32 / 48. - 1.;
                let t = b * (1. - 0.5 * u * u) + 72. * (-((u - 0.7) * 6.).powi(2)).exp();
                m.colored_vertex(
                    pos(u, v),
                    if lit {
                        ice.gamma_multiply(1. - 0.65 * v)
                    } else {
                        steel(t)
                    },
                );
                if j * i != 0 {
                    quad(&mut m, 97);
                }
            }
        }
        self.p.add(m);
        let lip: Vec<_> = (0..=96)
            .map(|i| {
                let u = i as f32 / 48. - 1.;
                (pos(u, 0.), if lit { ice } else { C::from_rgb(146, 174, 202) })
            })
            .collect();
        self.rim(&lip, sign);
        pos(if trigger { -0.17 } else { 0.5 }, 0.09)
    }
    // Two mirrored surface patches. The bridge, grip and flank are independent
    // cubic contours. Concentrate vertices around the rolled edges.
    fn shell(&self) {
        const N: usize = 144;
        let mut m = Mesh::default();
        let top = [
            vec2(0., -132.),
            vec2(34., -132.),
            vec2(67., -132.),
            vec2(78., -132.),
            vec2(105., -132.),
            vec2(95., -151.),
            vec2(137., -151.),
            vec2(160., -151.),
            vec2(190., -149.),
            vec2(214., -137.),
            vec2(238., -125.),
            vec2(252., -89.),
            vec2(266., -53.),
        ];
        let bottom = [
            vec2(0., 112.),
            vec2(39., 112.),
            vec2(75., 112.),
            vec2(94., 112.),
            vec2(114., 112.),
            vec2(136., 112.),
            vec2(153., 128.),
            vec2(184., 157.),
            vec2(202., 206.),
            vec2(243., 206.),
            vec2(274., 206.),
            vec2(291., 186.),
            vec2(301., 161.),
        ];
        let t = self.layout.0;
        let ps_top = [
            vec2(0., -141.),
            vec2(34., -141.),
            vec2(62., -141.),
            vec2(83., -141.),
            vec2(106., -141.),
            vec2(119., -146.),
            vec2(145., -146.),
            vec2(175., -146.),
            vec2(202., -142.),
            vec2(225., -127.),
            vec2(250., -111.),
            vec2(260., -78.),
            vec2(272., -49.),
        ];
        let ps_bottom = [
            vec2(0., 115.),
            vec2(42., 115.),
            vec2(77., 115.),
            vec2(97., 115.),
            vec2(119., 115.),
            vec2(142., 113.),
            vec2(162., 131.),
            vec2(187., 155.),
            vec2(207., 210.),
            vec2(253., 210.),
            vec2(280., 210.),
            vec2(298., 187.),
            vec2(305., 162.),
        ];
        let top: [_; 13] = std::array::from_fn(|i| egui::lerp(top[i]..=ps_top[i], t));
        let bottom: [_; 13] = std::array::from_fn(|i| egui::lerp(bottom[i]..=ps_bottom[i], t));
        let flank = [
            top[12],
            vec2(293. + 7. * t, 16.),
            vec2(324. - 1. * t, 104.),
            bottom[12],
        ];
        let rows: [_; N + 1] = std::array::from_fn(|j| {
            let v = (1. - (PI * j as f32 / N as f32).cos()) * 0.5;
            let edge = curve(v, flank) - top[12] * (1. - v) - bottom[12] * v;
            let split = (0.88 - 0.23 * v + 0.048 * (PI * v).sin()) * (1. - t)
                + t * (0.39 + 0.41 * v - 0.057 * (TAU * v).sin());
            (v, edge, split)
        });
        let mut seed = 1879u32;
        m.vertices.reserve(2 * (N + 1) * (N + 1));
        m.indices.reserve(12 * N * N);
        let mut contours = Vec::new();
        let mut seams = Vec::new();
        for side in [-1., 1.] {
            let mut lip = Vec::with_capacity(3 * N + 1);
            let mut seam = vec![Pos2::ZERO; N + 1];
            for i in 0..=N {
                let u = i as f32 / N as f32;
                let n = ((4. * u) as usize).min(3);
                let section =
                    |pts: &[Vec2]| curve(4. * u - n as f32, std::array::from_fn(|j| pts[n * 3 + j]));
                let a = section(&top);
                let b = section(&bottom);
                let glint = (-((a.x - 175.) / 46.).powi(2)).exp();
                lip.push((
                    self.at(side * a.x, a.y, 0.),
                    C::from_rgb(141 + (glint * 98.) as u8, 205 + (glint * 46.) as u8, 255),
                ));
                for (j, &(v, edge, split)) in rows.iter().enumerate() {
                    let Vec2 { x, y } = a * (1. - v) + b * v + edge * u.powi(4);
                    let h = b.y - a.y;
                    let d = (h * v).min(h * (1. - v)).min(305. * (1. - u));
                    // Limit the slope at the silhouette so the projected surface
                    // never curls back over the illuminated rim when tilted.
                    let round = |depth: f32| 1. - (1. - depth / 55.).max(0.).powi(2);
                    let z = 44. * round(h * v) * round(h * (1. - v)) * round(305. * (1. - u)) - v * v * 11.;
                    let rim = (-d * 0.41).exp();
                    let pos = self.at(side * x, y, z);
                    let gap = (u - split) * 295.;
                    if i == (split * N as f32).ceil() as usize {
                        let prev = m.vertices[m.vertices.len() - N - 1].pos;
                        seam[j] = prev.lerp(pos, 1. - (u - split) * N as f32);
                    }
                    let shine = (-d / 13.).exp();
                    let back = (v * 2. - 1.).max(0.);
                    let light = (1. - v).powi(2) * (43. + 18. * u) + 9. * (1. - v);
                    let tilt = self.sy * side * u;
                    let key = (1. - v).powi(5) + (u.powi(9)) * (1. - v);
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    let grain = ((seed >> 24) as f32 - 127.) * 0.017;
                    // Satin faceplate and textured side grips have different
                    // roughness. The broad highlight follows the rolled flank.
                    let grip = (gap * 0.22).clamp(0., 1.);
                    let rolled = (-((d - 15.) / 20.).powi(2)).exp();
                    let value = 11.
                        + light
                        + tilt * 19.
                        + grain * (1. + grip * 1.65)
                        + shine * key * 47.
                        + rim * 64.
                        + grip * (rolled * 19. + 6. - light * 0.28)
                        + 13. * (-((gap + 12.) / 15.).powi(2)).exp() * (1. - v * 0.6);
                    let bridge = (-((x - 167.) / 61.).powi(2)).exp();
                    let blue =
                        (shine * (0.37 + key * 0.48 + back * bridge * 1.45) + rim * 0.47) * (1. - back * u);
                    let edge_light = (-((d - 4.) / 4.5).powi(2)).exp();
                    let value =
                        value + edge_light * (key * 21. + back * bridge * 55.) + 14. * u.powi(9) * (1. - v);
                    let bounce = shine * back * u.powi(2) * 63.;
                    let value = value + t * (grip * (13. + 20. * (1. - v)) - (1. - grip) * light * 0.52);
                    let c = C::from_rgb(
                        (value * 0.91 + bounce + blue * 53.) as u8,
                        (value + bounce * 0.79 + blue * 82.) as u8,
                        (value * 1.12 + bounce * 0.4 + blue * 124.) as u8,
                    );
                    m.colored_vertex(pos, c);
                    if i * j != 0 {
                        quad(&mut m, N as u32 + 1);
                    }
                }
            }
            for i in 1..=N {
                let t = i as f32 / N as f32;
                let p = curve(t, flank);
                let shade = (1. - t) * 89.;
                lip.push((
                    self.at(side * p.x, p.y, -11. * t * t),
                    C::from_rgb(92 + shade as u8, 116 + shade as u8, 166 + shade as u8),
                ));
            }
            for i in (0..N).rev() {
                let u = i as f32 / N as f32;
                let n = (4. * u) as usize;
                let b = curve(4. * u - n as f32, std::array::from_fn(|j| bottom[n * 3 + j]));
                let warm = ((b.x - 205.) / 40.).clamp(0., 1.);
                let level = 0.65 + 0.35 * (-((b.x - 163.) / 44.).powi(2)).exp();
                let c = C::from_rgb((142. + 80. * warm) as u8, 191, (249. - 109. * warm) as u8);
                lip.push((self.at(side * b.x, b.y, -11.), c.gamma_multiply(level)));
            }
            contours.push((side, lip));
            seams.push((side, seam));
        }
        self.p.add(m);
        for (side, seam) in seams {
            let bevel = seam
                .iter()
                .map(|pt| *pt + vec2(side * 1.6, 0.) * self.k)
                .collect();
            self.p.add(egui::Shape::line(
                bevel,
                Stroke::new(self.k, C::from_white_alpha(55)),
            ));
            self.p.add(egui::Shape::line(
                seam,
                Stroke::new(self.k * 1.65, C::from_black_alpha(192)),
            ));
        }
        for (side, lip) in contours {
            self.rim(&lip, side);
        }
        // Bevel where the matte shoulder insert meets the faceplate.
        let mut insert = Mesh::default();
        for (j, (v, light)) in [(0., 114.), (0.08, 81.), (0.8, 46.), (0.96, 34.), (1., 61.)]
            .into_iter()
            .enumerate()
        {
            for i in 0..=48 {
                let t = i as f32 / 24. - 1.;
                let x = t * (88. - 21. * v) * (1. - self.layout.0);
                let y = -131. + v * 24. - t.powi(8) * 3.;
                insert.colored_vertex(self.at(x, y, 30. * v), steel(light + 16. * t * t));
                if j * i != 0 {
                    quad(&mut insert, 49);
                }
            }
        }
        self.p.add(insert);
        for sign in [-1., 1.] {
            glow(
                self.p,
                self.at(sign * 245., 204., 0.),
                vec2(89., 16.) * self.k,
                C::from_rgba_unmultiplied(255, 194, 119, 107),
            );
            glow(
                self.p,
                self.at(sign * 208., -138., 0.),
                vec2(48., 21.) * self.k,
                C::from_rgba_unmultiplied(154, 212, 255, 59),
            );
        }
        glow(
            self.p,
            self.at(0., -132., 0.),
            vec2(151., 19.) * self.k,
            C::from_rgba_unmultiplied(147, 210, 255, 111),
        );
    }

    fn disc(&self, x: f32, y: f32, z: f32, radius: f32, rings: &[(f32, f32, i16)], lit: Option<C>) {
        let mut m = Mesh::default();
        const N: u32 = 144;
        let center = self.at(x, y, z);
        glow(
            self.p,
            center + vec2(4., 8.) * self.k,
            Vec2::splat(radius * 1.38 * self.k),
            C::BLACK,
        );
        if let Some(color) = lit {
            glow(
                self.p,
                center,
                Vec2::splat(radius * 1.65 * self.k),
                color.gamma_multiply(0.75),
            );
        }
        let (r, h, _) = rings[0];
        let coverage = self.fringe();
        for j in 0..=N {
            let dir = Vec2::angled(TAU * j as f32 / N as f32);
            let outer = self.at(x + radius * r * dir.x, y + radius * r * dir.y, z + h);
            m.colored_vertex(outer + dir * coverage, C::TRANSPARENT);
        }
        for (i, &(r, h, gray)) in rings.iter().enumerate() {
            for j in 0..=N {
                let dir = Vec2::angled(TAU * j as f32 / N as f32);
                let light = r * (dir.y * 0.74 + dir.x * 0.32 + self.sx * 0.44);
                let mut shade = (gray.abs() as f32) - (gray as f32) * light;
                if radius == 39. && i == 4 && j % 3 == 0 {
                    shade *= 0.34;
                }
                let at = self.at(x + radius * r * dir.x, y + radius * r * dir.y, z + h);
                m.colored_vertex(
                    at,
                    if i == 0 {
                        lit.unwrap_or(steel(shade))
                    } else {
                        steel(shade)
                    },
                );
                if j != 0 {
                    quad(&mut m, N + 1);
                }
            }
        }
        self.p.add(m);
    }

    // Tapered touch surface and the recessed light strip down either edge.
    fn touchpad(&self) {
        let t = self.layout.0;
        let reveal = t * t;
        let at = |u: f32, v: f32| {
            let taper = 111. - v * 22. - 11. * v.powi(15);
            self.at(
                u * taper * (0.33 + 0.67 * t),
                -122. - 17. * t + 110. * v * reveal + u.powi(8) * (8. - 15. * v),
                47. + 4. * (1. - v * v),
            )
        };
        let mut mesh = Mesh::default();
        for j in 0..=48 {
            let v = j as f32 / 48.;
            for i in 0..=80 {
                let u = i as f32 / 40. - 1.;
                let light = 17. + (1. - v).powi(2) * 24. + u.powi(6) * 17. + 69. * (-v * 33.).exp();
                mesh.colored_vertex(at(u, v), steel(light).gamma_multiply(t));
                if i * j != 0 {
                    quad(&mut mesh, 81);
                }
            }
        }
        let border: Vec<_> = (0..=48)
            .map(|j| at(-1., j as f32 / 48.))
            .chain((1..80).map(|i| at(i as f32 / 40. - 1., 1.)))
            .chain((0..=48).rev().map(|j| at(1., j as f32 / 48.)))
            .collect();
        self.p.add(egui::Shape::line(
            border,
            Stroke::new(13. * self.k, C::BLACK.gamma_multiply(0.82 * t)),
        ));
        self.p.add(mesh);
        for side in [-1., 1.] {
            let strip: Vec<_> = (0..=48)
                .map(|j| at(side, j as f32 / 48.))
                .chain((1..=16).map(|j| at(side * (1. - j as f32 / 80.), 1.)))
                .collect();
            for (width, color) in [
                (10., C::from_rgb(27, 124, 201).gamma_multiply(0.27)),
                (4.8, C::from_rgb(48, 154, 229).gamma_multiply(0.68)),
                (2., crate::song_tint(self.p.ctx()).unwrap_or(ICE)),
            ] {
                self.p.add(egui::Shape::line(
                    strip.clone(),
                    Stroke::new(width * self.k, color.gamma_multiply(reveal)),
                ));
                for n in 0..20 {
                    let u = 0.8 - n as f32 * 0.04;
                    self.p.line_segment(
                        [at(side * u, 1.), at(side * (u - 0.04), 1.)],
                        Stroke::new(width * self.k, color.gamma_multiply(reveal * (u / 0.8).powi(2))),
                    );
                }
            }
        }
        // Dimples in the pad and a separate speaker grille below it.
        for j in 1..=11 {
            for i in -12..=12 {
                let pt = at(i as f32 / 13.5, j as f32 / 12.5);
                self.p.circle_filled(
                    pt,
                    1.15 * self.k * reveal,
                    C::from_black_alpha((100. * reveal) as u8),
                );
            }
        }
        for j in 0..3 {
            let span = 7 - j;
            for i in -span..=span {
                let pt = self.at(i as f32 * 6., -20. + j as f32 * 6., 47.);
                self.p.circle_filled(
                    pt,
                    1.65 * self.k * reveal,
                    C::from_black_alpha((235. * reveal) as u8),
                );
            }
        }
    }

    fn dpad(&self, push: &[f32; 16], selected: usize, anchors: &mut [Pos2; 18]) {
        let ice = crate::song_tint(self.p.ctx()).unwrap_or(ICE);
        let center = self.layout.sockets().1;
        let split = self.layout.0;
        self.disc(
            center.x,
            center.y,
            42.,
            55.,
            &[(1., 0., 34), (0.96, 2., 5), (0.86, 0., 9), (0., 0., 26)],
            None,
        );
        // Trace the lip of each arm and slope its surface into the central well.
        for i in 4..8 {
            let d = Vec2::angled((i as f32 - 5.) * PI * 0.5);
            let at = |u: f32, v: f32, z: f32| {
                let pt = d * u + d.rot90() * v;
                self.at(center.x + pt.x, center.y + pt.y, z - push[i] * u * 0.14)
            };
            anchors[i] = at(31., 0., 55.);
            let active = selected == i || push[i] > 0.1;
            let edge = [
                (17. + 4. * split, -17.),
                (41., -17.),
                (47., -15.),
                (49., -10.),
                (49., 10.),
                (47., 15.),
                (41., 17.),
                (17. + 4. * split, 17.),
                (7. * split, 0.),
                (17. + 4. * split, -17.),
            ];
            let mut m = Mesh::default();
            for (j, (r, z, b)) in [
                (1.02, 43., 4.),
                (1., 53., 18.),
                (0.97, 56., 96.),
                (0.92, 57., 36.),
                (0.77, 55., 25.),
                (0., 51., 15.),
            ]
            .into_iter()
            .enumerate()
            {
                for (n, (u, v)) in edge.into_iter().enumerate() {
                    let normal = if n == 0 {
                        -d.rot90()
                    } else if n == 7 {
                        d.rot90()
                    } else {
                        d
                    };
                    let value = if j < 3 {
                        b * (1. - 0.65 * normal.y - 0.26 * normal.x)
                    } else {
                        b * (1. - 0.47 * r * (d.y * u + d.rot90().y * v) / 49.)
                    };
                    let color = if active && j > 0 && j < 5 {
                        ice
                    } else {
                        steel(value)
                    };
                    m.colored_vertex(
                        at(r * u + (1. - r) * split * 32., r * v * (1. + 0.08 * split), z),
                        if n >= 8 {
                            color.gamma_multiply(split)
                        } else {
                            color
                        },
                    );
                    if j * n != 0 && (n < 8 || split > 0.) {
                        quad(&mut m, 10);
                    }
                }
            }
            self.p.add(m);
        }
    }

    fn letter(&self, i: usize, x: f32, y: f32, z: f32, color: C) {
        let path = |pts: &[(f32, f32)]| {
            let pts = pts.iter().map(|(u, v)| self.at(x + u, y + v, z)).collect();
            self.p
                .add(egui::Shape::line(pts, Stroke::new(self.k * 4., color)));
        };
        match i {
            12 => {
                path(&[(-9., -10.), (0., 1.), (9., -10.)]);
                path(&[(0., 1.), (0., 11.)]);
            }
            13 => path(&[
                (-6., 10.),
                (-6., -10.),
                (2., -10.),
                (6., -8.),
                (7., -4.),
                (4., -1.),
                (-5., 0.),
                (4., 0.),
                (8., 3.),
                (8., 6.),
                (5., 9.),
                (2., 10.),
                (-6., 10.),
            ]),
            14 => {
                path(&[(-9., 11.), (-1., -10.), (1., -10.), (9., 11.)]);
                path(&[(-6., 4.), (6., 4.)]);
            }
            _ => {
                path(&[(-8., -10.), (8., 10.)]);
                path(&[(8., -10.), (-8., 10.)]);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playstation_symbols_scale_with_the_button_caps() {
        let ctx = egui::Context::default();
        let pose = Pose {
            layout: Layout(1.),
            ..Default::default()
        };
        for k in [0.4, 1., 1.8] {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                pose.draw(ui.painter(), egui::pos2(640., 410.), k, 14);
            });
            out.textures_delta.clear();
            let mut seen = [false; 4];
            for clipped in &out.shapes {
                let i = match &clipped.shape {
                    egui::Shape::Path(path)
                        if matches!(path.stroke.color,
                        egui::epaint::ColorMode::Solid(c) if c == accent(12, true)) =>
                    {
                        12
                    }
                    egui::Shape::Circle(c) if c.stroke.color == accent(13, true) => 13,
                    egui::Shape::LineSegment { stroke, .. } if stroke.color == accent(14, true) => 14,
                    egui::Shape::Rect(r) if r.stroke.color == accent(15, true) => 15,
                    _ => continue,
                };
                seen[i - 12] = true;
                // Include the stroke. Leave room for the bevel on the 50-unit cap.
                let width = clipped.shape.visual_bounding_rect().width() / k;
                assert!((16.0..24.0).contains(&width), "symbol {i} at {k}x spans {width}");
            }
            assert!(seen.into_iter().all(|drawn| drawn));
        }
    }
}
