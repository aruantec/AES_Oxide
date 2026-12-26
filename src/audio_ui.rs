use eframe::egui::*;
use crate::{carousel::oxide, emulation::toolbar, home_dock};

pub(crate) fn footer(
    ui: &mut Ui, area: Rect, icon: TextureId, transport: &mut crate::transport::Transport,
    carousel: &mut crate::carousel::Carousel, search: &mut crate::search_pill::SearchPill,
    alpha: f32, active: bool, k: f32, radius: u8,
) {
    let p = ui.painter().clone();
    let cy = area.center().y;
    let f = toolbar::BrowserFooter::new(area, k, true, false);
    p.rect_filled(area, CornerRadius { sw: radius, se: radius, ..Default::default() },
        Color32::from_gray(7).gamma_multiply(alpha));
    p.hline(area.x_range(), area.top(), crate::shelf_separator(k, alpha));
    let btn = f.systems;
    let r = ui.interact(btn, ui.scope_id().with("albums-toggle"),
        if active { Sense::click() } else { Sense::hover() });
    if active && r.clicked() {
        transport.album_list_open = !transport.album_list_open;
    }
    let accent = crate::song_tint(ui.ctx());
    let tint = accent.unwrap_or(oxide::ICE);
    let hot = active && (r.hovered() || r.has_focus() || r.is_pointer_button_down_on());
    let hover = ui.ctx().animate_bool_with_time(r.id.with("hover"), hot, 0.14);
    let lit = ui.ctx().animate_bool_with_time(r.id.with("glass"), transport.album_list_open || hot, 0.16);
    if lit > 0.001 {
        let mut glass = p.clone();
        glass.multiply_opacity(lit * alpha);
        home_dock::smoked_button(&glass, btn, false, hover, tint);
    }
    let white = Color32::WHITE.gamma_multiply(alpha);
    let label = f.label.then(|| p.layout_no_wrap("Albums".into(), FontId::proportional(23. * k), white));
    let center = label.as_ref().map_or(btn.center(), |text| {
        btn.center() - Vec2::X * (text.size().x + 16. * k) * 0.5
    });
    p.image(icon, Rect::from_center_size(center, Vec2::splat((34. + 2.5 * hover) * k)),
        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)), Color32::WHITE.lerp_to_gamma(tint, hover).gamma_multiply(alpha));
    if let Some(text) = label {
        p.galley(pos2(center.x + 33. * k, cy - text.size().y * 0.5), text, white);
    }
    search.ui_band(ui, pos2(f.setup.unwrap(), cy), f.shelves[0] - 38. * k, "Filter Albums",
        !transport.compact(), false, alpha, active, k * 0.88);
    let width = 2. * (f.shelves[0] - 42. * k - area.center().x).min(area.center().x - f.left_end - 20. * k);
    if width > 190. * k && !search.is_open() {
        let font = oxide::bold(&p, 24. * k);
        let n = carousel.len();
        let count = if n == 1 { "1 Track".into() } else { format!("{n} Tracks") };
        let title = carousel.album_title();
        let suffix = format!("   \u{b7}   {count}");
        let room = width - p.layout_no_wrap(suffix.clone(), font.clone(), white).size().x;
        let label = if title.is_empty() || room < 65. * k { count } else {
            crate::ellipsize(&p, &title, &font, room) + &suffix
        };
        p.text(area.center(), Align2::CENTER_CENTER, label, font, white);
    }
    p.vline(f.divider, cy - 16. * k..=cy + 16. * k,
        Stroke::new(1.3 * k, Color32::from_white_alpha(64).gamma_multiply(alpha)));
    carousel.shelves.buttons(ui, f.shelves.map(|x| pos2(x, cy)), alpha, active, k);
    if let Some(mode) = toolbar::layout_buttons(ui, pos2(f.layout, cy), f.pitch,
        transport.cover_layout, alpha, active, k) {
        transport.cover_layout = mode;
    }
}

// Both audio tools occupy only the browser viewport. Playback stays accessible.
pub(crate) fn panel(ui: &mut Ui, area: Rect, size: Vec2, s: f32, title: &str) -> (Rect, f32, bool) {
    let k = (area.width() / (size.x + 40.)).min(area.height() / (size.y + 32.)).min(1.55 * s);
    let rect = Rect::from_center_size(area.center(), size * k);
    let p = ui.painter();
    p.rect_filled(area, 0., Color32::from_black_alpha(146));
    ui.interact(area, ui.scope_id().with("scrim"), Sense::hover());
    p.rect_filled(rect, 22. * k, home_dock::surface(247));
    oxide::sheen(p, rect, 22. * k, Color32::from_white_alpha(16), Color32::from_black_alpha(42));
    home_dock::frame(p, rect, 22. * k, k, 0.8);
    let cy = rect.top() + 37. * k;
    p.text(pos2(rect.left() + 76. * k, cy), Align2::LEFT_CENTER, title,
        oxide::bold(p, 26. * k), Color32::WHITE);
    p.hline(rect.shrink(22. * k).x_range(), rect.top() + 74. * k, Stroke::new(k, Color32::from_white_alpha(48)));
    let c = pos2(rect.right() - 42. * k, cy);
    let r = ui.interact(Rect::from_center_size(c, Vec2::splat(44. * k)), ui.scope_id().with("close"), Sense::click());
    if r.hovered() || r.has_focus() {
        home_dock::selection(p, r.rect, oxide::ICE, 1.);
    }
    for sign in [-1., 1.] {
        let d = vec2(8., sign * 8.) * k;
        p.line_segment([c - d, c + d], Stroke::new(2. * k, Color32::WHITE));
    }
    (rect, k, r.clicked())
}
