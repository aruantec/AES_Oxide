//! Top-bar Remote Play control and single-use LAN pairing.
use crate::{
    carousel::oxide::{bold, sheen},
    settings::Emulation,
};
use aes_companion::{self as link, Status};
use eframe::egui::*;
use std::time::Duration;

pub const BLUE: Color32 = Color32::from_rgb(79, 201, 255);
const WHITE: Color32 = Color32::WHITE;
const LIGHT: Color32 = Color32::from_rgb(202, 211, 221);

fn open_id() -> Id {
    Id::unique("remote-open")
}
pub(crate) fn dismiss(ctx: &Context) {
    ctx.data_mut(|d| d.insert_temp(open_id(), false));
}
pub fn is_open(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp(open_id()).unwrap_or(false))
}
fn invite(ctx: &Context) {
    report(ctx, link::invite());
}
fn report(ctx: &Context, result: Result<(), String>) {
    let error = result.err();
    ctx.data_mut(|d| d.insert_temp(Id::unique("remote-error"), error));
}
fn cast(p: &Painter, c: Pos2, s: f32, tint: Color32) {
    let pt = |x: f32, y: f32| c + vec2(x, y) * s;
    let stroke = Stroke::new((1.7 * s).max(1.), tint);
    p.add(Shape::line(
        vec![
            pt(-10., -5.),
            pt(-10., -8.),
            pt(-9., -9.),
            pt(9., -9.),
            pt(10., -8.),
            pt(10., 7.),
            pt(9., 8.),
            pt(3., 8.),
        ],
        stroke,
    ));
    let o = pt(-11., 9.);
    p.circle_filled(o, 1.5 * s, tint);
    for r in [5., 10.] {
        p.add(Shape::line(
            (0..=12)
                .map(|i| o + Vec2::angled(-std::f32::consts::FRAC_PI_2 * i as f32 / 12.) * r * s)
                .collect(),
            stroke,
        ));
    }
}
pub fn button(ui: &mut Ui, s: f32) {
    let (r, response) = ui.allocate_exact_size(vec2(35., 30.) * s, Sense::click());
    let accent = crate::song_tint(ui.ctx()).unwrap_or(BLUE);
    let highlighted = response.hovered() || is_open(ui.ctx()) || link::streaming();
    if highlighted {
        ui.painter()
            .rect_filled(r, 6. * s, accent.gamma_multiply(0.16));
    }
    cast(
        ui.painter(),
        r.center(),
        s,
        if highlighted { accent } else { LIGHT },
    );
    if response.clicked() {
        report(ui.ctx(), Ok(()));
        if link::status().is_none() {
            invite(ui.ctx());
        }
        ui.ctx().data_mut(|d| d.insert_temp(open_id(), true));
    }
    response.on_hover_text("Remote Play");
}

pub fn overlay(ctx: &Context, scale: f32, cfg: &mut Emulation) -> bool {
    if !is_open(ctx) {
        return false;
    }
    ctx.request_repaint_after(Duration::from_millis(100));
    let area = ctx.content_rect();
    let s = (scale * 1.35)
        .min(area.width() / 650.)
        .min(area.height() / 460.)
        .max(0.1);
    let tint = crate::song_tint(ctx).unwrap_or(BLUE);
    let mut close = false;
    let mut dirty = false;
    let panel = |ui: &mut Ui| {
        let (r, _) = ui.allocate_exact_size(vec2(624., 425.) * s, Sense::hover());
        let p = ui.painter().clone();
        let pos = |x: f32, y: f32| r.min + vec2(x, y) * s;
        let rect = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(pos(x, y), vec2(w, h) * s);
        let text = |x: f32, y: f32, msg: &str, size: f32, strong: bool, color: Color32| {
            p.text(
                pos(x, y),
                Align2::LEFT_CENTER,
                msg,
                if strong {
                    bold(&p, size * s)
                } else {
                    FontId::proportional(size * s)
                },
                color,
            );
        };
        let line = |y| {
            p.line_segment(
                [pos(24., y), pos(600., y)],
                Stroke::new(s, Color32::from_white_alpha(52)),
            );
        };
        let action = |ui: &mut Ui, x: f32, label: &str| {
            let b = rect(x, 259., 132., 36.);
            let resp = ui.interact(b, ui.scope_id().with(label), Sense::click());
            crate::home_dock::smoked_button(
                &p,
                b,
                true,
                if resp.hovered() { 1. } else { 0. },
                tint,
            );
            p.text(
                b.center(),
                Align2::CENTER_CENTER,
                label,
                bold(&p, 14. * s),
                WHITE,
            );
            resp.clicked()
        };
        for i in 1..=7 {
            p.rect_filled(
                r.expand(i as f32 * s),
                (20. + i as f32) * s,
                Color32::from_black_alpha(13),
            );
        }
        p.rect_filled(r, 20. * s, Color32::from_rgba_unmultiplied(13, 17, 23, 237));
        sheen(
            &p,
            r,
            20. * s,
            Color32::from_white_alpha(26),
            Color32::TRANSPARENT,
        );
        p.rect_stroke(
            r,
            20. * s,
            Stroke::new(s, Color32::from_white_alpha(122)),
            StrokeKind::Inside,
        );
        cast(&p, pos(37., 34.), s, tint);
        text(64., 34., "Remote Play", 21., true, WHITE);
        let x = ui.interact(
            rect(562., 14., 40., 40.),
            ui.scope_id().with("close"),
            Sense::click(),
        );
        for a in [-7., 7.] {
            p.line_segment(
                [pos(582. - a, 27.), pos(582. + a, 41.)],
                Stroke::new(1.7 * s, if x.hovered() { tint } else { WHITE }),
            );
        }
        close = x.clicked();
        line(67.);
        let error = ctx
            .data(|d| d.get_temp::<Option<String>>(Id::unique("remote-error")))
            .flatten();
        let status = error
            .map(Status::Error)
            .or_else(link::status)
            .unwrap_or_else(|| Status::Error("Code expired. Generate a new code.".into()));
        let forget = |ui: &mut Ui, id: String| {
            let confirm = Id::unique("confirm-forget");
            let armed = ctx
                .data(|d| d.get_temp::<(String, std::time::Instant)>(confirm))
                .is_some_and(|(key, t)| key == id && t.elapsed() < Duration::from_secs(5));
            if action(
                ui,
                415.,
                if armed {
                    "Confirm forget"
                } else {
                    "Forget phone"
                },
            ) {
                if armed {
                    ctx.data_mut(|d| d.remove::<(String, std::time::Instant)>(confirm));
                    report(ctx, link::forget(&id));
                    if link::phones().is_empty() {
                        invite(ctx);
                    }
                } else {
                    ctx.data_mut(|d| d.insert_temp(confirm, (id, std::time::Instant::now())));
                }
            }
        };
        let tile = rect(32., 95., 206., 206.);
        if let Status::Pairing { code, .. } = &status {
            p.rect_filled(tile, 14. * s, WHITE);
            // Snap every module edge to physical pixels, with a quiet zone.
            let px = ctx.pixels_per_point();
            let n = code.size();
            let unit = (tile.width() * px / (n + 8) as f32).floor().max(1.);
            let start = (tile.center().to_vec2() * px - Vec2::splat(unit * n as f32 / 2.)).round();
            for y in 0..n {
                let mut x = 0;
                while x < n {
                    if !code.get_module(x, y) {
                        x += 1;
                        continue;
                    }
                    let first = x;
                    while x < n && code.get_module(x, y) {
                        x += 1;
                    }
                    let origin = (start + vec2(first as f32, y as f32) * unit) / px;
                    let mut block = Rect::from_min_size(
                        origin.to_pos2(),
                        vec2((x - first) as f32, 1.) * unit / px,
                    );
                    block = block.expand(0.22 / px);
                    p.rect_filled(block, 0., Color32::BLACK);
                }
            }
        } else {
            p.rect_filled(tile, 14. * s, tint.gamma_multiply(0.06));
            let phone = rect(95., 130., 80., 136.);
            p.rect_stroke(
                phone,
                14. * s,
                Stroke::new(3. * s, tint),
                StrokeKind::Inside,
            );
            p.line_segment(
                [pos(122., 254.), pos(148., 254.)],
                Stroke::new(3. * s, tint),
            );
            cast(&p, tile.center(), 1.7 * s, tint);
        }
        match status {
            Status::Saved => {
                let phones = link::phones();
                let index = Id::unique("paired-phone");
                let current = ctx
                    .data(|d| d.get_temp::<usize>(index))
                    .unwrap_or_default()
                    .min(phones.len().saturating_sub(1));
                if let Some((id, name)) = phones.get(current) {
                    text(269., 113., "Paired phones", 24., true, WHITE);
                    text(
                        269.,
                        154.,
                        &format!("{name}  ·  {}", &id[..4].to_uppercase()),
                        16.,
                        true,
                        tint,
                    );
                    if phones.len() > 1 {
                        let next = ui.interact(
                            rect(495., 137., 100., 34.),
                            ui.scope_id().with("next-device"),
                            Sense::click(),
                        );
                        text(
                            501.,
                            154.,
                            &format!("{} / {}   ›", current + 1, phones.len()),
                            15.,
                            true,
                            if next.hovered() { tint } else { WHITE },
                        );
                        if next.on_hover_text("Next paired phone").clicked() {
                            ctx.data_mut(|d| d.insert_temp(index, (current + 1) % phones.len()));
                        }
                    }
                    text(
                        269.,
                        194.,
                        "Reopen this page on your phone",
                        16.,
                        false,
                        LIGHT,
                    );
                    if let Some(url) = link::url() {
                        let copy = ui.interact(
                            rect(269., 206., 320., 32.),
                            ui.scope_id().with("local-url"),
                            Sense::click(),
                        );
                        text(
                            269.,
                            222.,
                            &url,
                            16.,
                            true,
                            if copy.hovered() { WHITE } else { tint },
                        );
                        if copy.on_hover_text("Copy address").clicked() {
                            ctx.copy_text(url);
                        }
                    } else {
                        text(269., 222., "Waiting for a local network", 15., false, LIGHT);
                    }
                    if action(ui, 269., "Pair another") {
                        invite(ctx);
                    }
                    forget(ui, id.clone());
                }
            }
            Status::Pairing { expires, .. } => {
                text(269., 116., "Pair your phone", 25., true, WHITE);
                text(
                    269.,
                    175.,
                    "Connect to the same Wi-Fi as this PC,\nthen scan the code with your phone’s\ncamera.",
                    16.,
                    false,
                    LIGHT,
                );
                let left = expires
                    .saturating_duration_since(std::time::Instant::now())
                    .as_secs();
                p.circle_filled(pos(273., 232.), 3.8 * s, tint);
                text(285., 232., "Waiting for phone", 14., true, tint);
                text(
                    432.,
                    232.,
                    &format!("{}:{:02}", left / 60, left % 60),
                    14.,
                    true,
                    LIGHT,
                );
                if action(ui, 269., "New code") {
                    invite(ctx);
                }
            }
            Status::Approval(name) => {
                text(269., 116., "Allow this phone?", 25., true, WHITE);
                text(269., 161., &name, 18., true, tint);
                text(
                    269.,
                    210.,
                    "AES will remember this phone and let it\nsee, hear and control your game.",
                    16.,
                    false,
                    LIGHT,
                );
                if action(ui, 269., "Allow") {
                    report(ctx, link::approve());
                }
                if action(ui, 415., "Decline") {
                    invite(ctx);
                }
            }
            Status::Connected(_) | Status::Connecting(_) => {
                let (title, name) = match &status {
                    Status::Connected(n) => ("Phone connected", n),
                    Status::Connecting(n) => ("Connecting…", n),
                    _ => unreachable!(),
                };
                text(269., 116., title, 25., true, WHITE);
                text(269., 163., name, 18., true, tint);
                text(
                    269.,
                    210.,
                    "Close this panel and start or resume\nan embedded game to play.",
                    16.,
                    false,
                    LIGHT,
                );
                if action(ui, 269., "Disconnect") {
                    link::disconnect();
                }
                if let Some(id) = link::active_phone() {
                    forget(ui, id);
                }
            }
            Status::Error(msg) => {
                text(269., 116., "Pairing unavailable", 23., true, WHITE);
                let galley = p.layout(msg, FontId::proportional(16. * s), LIGHT, 310. * s);
                p.galley(pos(269., 151.), galley, LIGHT);
                if action(ui, 269., "Try again") {
                    invite(ctx);
                }
            }
        }
        line(326.);
        let output = ui.interact(rect(32., 338., 250., 34.), ui.scope_id().with("audio-route"), Sense::click());
        if output.clicked() {
            cfg.set_output_route((cfg.output_route() + 1) % 3);
            dirty = true;
        }
        let label = ["Phone only", "Both", "PC only"][cfg.output_route() as usize];
        p.rect_filled(output.rect, 16. * s, tint.gamma_multiply(if output.hovered() { 0.3 } else { 0.15 }));
        text(48., 355., &format!("Audio output   ·   {label}   ›"), 15., true, WHITE);
        output.on_hover_text("Switch between phone, both devices and PC speakers");
        #[cfg(windows)]
        let mut toggle = |ui: &mut Ui, left: f32, label: &str, tip: &str, value: &mut bool| {
            let response = ui.interact(
                rect(left, 338., 250., 34.),
                ui.scope_id().with(label),
                Sense::click(),
            );
            if response.clicked() {
                *value = !*value;
                dirty = true;
            }
            response.on_hover_text(tip);
            let rail = rect(left, 345., 36., 20.);
            p.rect_filled(
                rail,
                10. * s,
                if *value { tint } else { Color32::from_gray(80) },
            );
            p.circle_filled(
                pos(left + if *value { 26. } else { 10. }, 355.),
                7. * s,
                if *value { Color32::BLACK } else { WHITE },
            );
            text(left + 48., 355., label, 15., true, WHITE);
        };
        #[cfg(windows)]
        toggle(
            ui,
            327.,
            "Minimize to tray",
            "Keep AES in the tray between games. Click the tray icon to restore.",
            &mut cfg.remote_to_tray,
        );
        text(32., 393., "Accent", 15., true, LIGHT);
        let auto = ui.interact(
            rect(100., 378., 52., 30.),
            ui.scope_id().with("auto"),
            Sense::click(),
        );
        text(
            107.,
            393.,
            "Auto",
            14.,
            true,
            if cfg.remote_accent.is_none() {
                tint
            } else {
                LIGHT
            },
        );
        if auto.clicked() {
            cfg.remote_accent = None;
            dirty = true;
        }
        for (i, color) in [
            [79, 201, 255],
            [149, 231, 65],
            [255, 182, 78],
            [255, 114, 135],
            [180, 148, 255],
            [240, 243, 250],
        ]
        .into_iter()
        .enumerate()
        {
            let c = pos(178. + i as f32 * 36., 393.);
            let resp = ui.interact(
                Rect::from_center_size(c, Vec2::splat(30. * s)),
                ui.scope_id().with(i),
                Sense::click(),
            );
            if resp.clicked() {
                cfg.remote_accent = Some(color);
                dirty = true;
            }
            p.circle_filled(c, 9. * s, Color32::from_rgb(color[0], color[1], color[2]));
            if resp.hovered() || cfg.remote_accent == Some(color) {
                p.circle_stroke(c, 12. * s, Stroke::new(1.3 * s, WHITE));
            }
        }
    };
    let modal = Modal::new(Id::unique("remote-play"))
        .frame(Frame::NONE)
        .backdrop_color(Color32::from_black_alpha(115))
        .show(ctx, panel);
    if close || modal.should_close() {
        link::cancel_invite();
        ctx.data_mut(|d| d.insert_temp(open_id(), false));
    }
    dirty
}
