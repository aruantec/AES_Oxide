use super::*;
use crate::{
    album_row,
    carousel::oxide::{highlight, bold},
    emulation::toolbar,
    library::Album,
};

pub(super) fn date(e: &Entry) -> &str {
    e.added_at.as_str().max(&e.pushed_at)
}

pub(super) fn activity(e: &Entry) -> String {
    let kind = if e.added_at >= e.pushed_at {
        "New"
    } else {
        "Updated"
    };
    let when = chrono::DateTime::parse_from_rfc3339(date(e))
        .ok()
        .map(|d| {
            let age = chrono::Utc::now().signed_duration_since(d);
            match age.num_hours() {
                ..=0 => "Just now".into(),
                h @ 1..=23 => format!("{h}h ago"),
                24..=167 => format!("{}d ago", age.num_days()),
                _ => d.format("%d %b %Y").to_string(),
            }
        })
        .unwrap_or_default();
    format!("{kind}  ·  {when}")
}

impl DecompView {
    pub(super) fn record_recent(&mut self, slug: String) {
        self.recent.retain(|s| s != &slug);
        self.recent.insert(0, slug);
        self.recent.truncate(10);
        self.favorites_dirty = true;
        if self.tab == DecompTab::Recent {
            self.set_tab(self.tab);
        }
    }

    pub(super) fn rebuild_platforms(&mut self) {
        let mut tiles = vec![("all-projects".to_string(), "All Projects".to_string())];
        tiles.extend(self.platform_options());
        tiles.push(("installed".into(), "Installed".into()));
        self.platform_tiles = tiles
            .into_iter()
            .map(|(key, title)| {
                let entries: Vec<_> = self
                    .entries
                    .iter()
                    .filter(|e| match key.as_str() {
                        "all-projects" => true,
                        "installed" => self.installed.get(&e.slug).is_some_and(Option::is_some),
                        _ => key.eq_ignore_ascii_case(&e.console),
                    })
                    .collect();
                let covers = entries
                    .iter()
                    .take(4)
                    .filter_map(|e| cover_cache(&e.slug).map(CoverSrc::File))
                    .collect();
                Album {
                    dir: key.into(),
                    title,
                    covers,
                    tracks: vec![],
                    added: vec![],
                    url_count: entries.len(),
                }
            })
            .collect();
        if self.row.selected < 0 && self.tab == DecompTab::All {
            self.row.selected = 0;
        }
    }

    fn collection(&mut self, tab: DecompTab) {
        self.row.clear_selection();
        self.platforms.clear();
        self.status = None;
        self.set_tab(tab);
        if tab == DecompTab::All {
            self.row.selected = 0;
        }
    }
}

fn sparkle(p: &egui::Painter, c: Pos2, r: f32, col: Color32) {
    let mut pts = vec![];
    for i in 0..8 {
        pts.push(
            c + Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4)
                * if i % 2 == 0 { r } else { r * 0.39 },
        );
    }
    p.add(egui::Shape::closed_line(
        pts,
        Stroke::new((r * 0.17).max(1.), col),
    ));
}

/// Keep the tile size fixed as the row slides behind its toolbar.
pub(super) fn platform_layout(upper: Rect, s: f32, reveal: f32) -> (Rect, Rect, Rect) {
    let controls = 76. * s.min(upper.width() / 760.);
    let height = ((342. * s).min(upper.height() * 0.32) - controls).max(0.);
    let (work, strip) = crate::split_footer(upper, controls + height * reveal);
    let tiles = Rect::from_min_size(strip.min, Vec2::new(strip.width(), height));
    (work, strip, tiles)
}

pub(super) fn strip(
    ui: &mut egui::Ui,
    view: &mut DecompView,
    area: Rect,
    tiles: Rect,
    reveal: f32,
    layout: &mut u8,
    alpha: f32,
    active: bool,
    s: f32,
) {
    let p = ui.painter().clone();
    let s = s.min(area.width() / 760.);
    let (row, footer) = crate::split_footer(area, 76. * s);
    let cy = footer.center().y;
    let x = area.right() - 47. * s;
    let step = toolbar::BROWSE_STEP * s;
    let white = Color32::WHITE.gamma_multiply(alpha);
    p.rect_filled(area, 0., crate::BAND_BG.gamma_multiply(alpha));
    p.hline(
        area.x_range(),
        footer.top(),
        crate::shelf_separator(s, alpha),
    );
    let (button, heading) = crate::transport::shelf_heading(area.left(), cy, s);
    let toggle = ui.interact(button, ui.scope_id().with("projects-toggle"),
        if active { Sense::click() } else { Sense::hover() })
        .on_hover_text(if view.platforms_open { "Hide Platforms" } else { "Show Platforms" })
        .on_hover_cursor(CursorIcon::PointingHand);
    if toggle.clicked() {
        view.platforms_open = !view.platforms_open;
        ui.ctx().request_repaint();
    }
    crate::transport::icon_album_list(&p, crate::transport::toolbar_glyph(button, s), view.platforms_open, alpha);
    p.text(
        heading,
        Align2::LEFT_CENTER,
        "Platforms",
        bold(&p, 34. * s),
        white,
    );
    if let Some(new) = toolbar::layout(ui, x, cy, true, *layout, alpha, active, s) {
        *layout = new;
        view.settings_dirty = true;
    }
    let split = x - step * 2.55;
    p.vline(
        split,
        cy - 15. * s..=cy + 15. * s,
        Stroke::new(s, white.gamma_multiply(0.35)),
    );
    for (i, (tab, hint)) in [
        (DecompTab::Latest, "Latest releases"),
        (DecompTab::Favorites, "Favorites"),
        (DecompTab::Recent, "Recently played"),
    ]
    .into_iter()
    .enumerate()
    {
        let c = Pos2::new(x - step * (3.1 + i as f32), cy);
        let hit = Rect::from_center_size(c, Vec2::splat(52. * s));
        let resp = ui
            .interact(
                hit,
                ui.scope_id().with(("project-collection", i)),
                if active {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            )
            .on_hover_text(hint)
            .on_hover_cursor(CursorIcon::PointingHand);
        let on = view.tab == tab;
        let col = if on {
            highlight(ui.ctx()).gamma_multiply(alpha)
        } else if resp.hovered() {
            white
        } else {
            white.gamma_multiply(0.8)
        };
        if tab == DecompTab::Latest {
            sparkle(&p, c + Vec2::new(-3., 3.) * s, 13. * s, col);
            sparkle(&p, c + Vec2::new(10., -10.) * s, 6. * s, col);
            if !on
                && view
                    .entries
                    .iter()
                    .any(|e| date(e) > view.latest_seen.as_str())
            {
                p.circle_filled(
                    c + Vec2::new(18., -17.) * s,
                    3. * s,
                    highlight(ui.ctx()).gamma_multiply(alpha),
                );
            }
        } else {
            crate::shelves::icon(&p, c, tab == DecompTab::Favorites, s, col, on);
        }
        if resp.clicked() {
            view.collection(if on { DecompTab::All } else { tab });
        }
    }
    let f = Rect::from_center_size(Pos2::new(x - 6.1 * step, cy), Vec2::splat(48. * s));
    crate::transport::icon_filter(
        &p,
        f.shrink(8. * s),
        view.filter_open || view.filters_active(),
        alpha,
    );
    if active
        && ui
            .interact(f, ui.scope_id().with("projects-filter"), Sense::click())
            .on_hover_text("Filter and sort")
            .clicked()
    {
        view.filter_open = !view.filter_open;
    }

    if reveal <= 0.001 || tiles.height() < 65. * s {
        return;
    }
    let scale = (tiles.height() / crate::ALBUM_ROW_H).min(s);
    let previous = ui.clip_rect();
    ui.set_clip_rect(previous.intersect(row));
    let response = view.row.ui(
        ui,
        tiles,
        &mut view.platform_tiles,
        alpha * reveal,
        active && reveal > 0.999,
        scale,
        false,
        false,
    );
    ui.set_clip_rect(previous);
    p.hline(area.x_range(), row.top(), crate::shelf_separator(s, alpha * reveal));
    if let album_row::Action::Selected(key) | album_row::Action::Opened(key) = response {
        view.status = None;
        view.platforms.clear();
        if key != "all-projects" && key != "installed" {
            view.platforms.insert(key.clone());
        }
        view.set_tab(if key == "installed" {
            DecompTab::Installed
        } else {
            DecompTab::All
        });
    }
}

// Reserve the caption and index below the actions. Keep the artwork and its
// hit region together, including when a short window scales the stack down.
pub(super) fn flow_layout(view: Rect, scale: f32) -> (Rect, Rect, f32) {
    let s = scale.min(view.height() / 900.).max(0.001);
    let (upper, _) = crate::split_footer(view, 226. * s);
    let (art, actions) = crate::split_footer(upper, 100. * s);
    (art, actions, s)
}

pub(super) fn panel(
    ui: &mut egui::Ui,
    view: &mut DecompView,
    rect: Rect,
    idx: Option<usize>,
    side: bool,
    flow: bool,
    alpha: f32,
    active: bool,
    scale: f32,
) {
    let p = ui.painter().with_clip_rect(rect);
    let s = scale
        .min(rect.width() / if side { 500. } else { 820. })
        .min(rect.height() / if side { 470. } else { 94. });
    let white = Color32::WHITE.gamma_multiply(alpha);
    let ice = highlight(ui.ctx()).gamma_multiply(alpha);
    let muted = Color32::from_rgb(178, 199, 218).gamma_multiply(alpha);
    let Some(i) = idx else { return };
    // Index rows can cover the project controls. Only the front row owns the click.
    let active = active && !view.cards.over_index_popup(ui);
    if !side && !flow {
        p.rect_filled(rect, 0., crate::BAND_BG.gamma_multiply(alpha));
        let edge = crate::shelf_separator(scale, alpha);
        p.hline(rect.x_range(), rect.top() + edge.width * 0.5, edge);
    }
    let e = view.entries[i].clone();
    let dir = install_dir(&e.slug);
    let stamp = view.installed.get(&e.slug).and_then(Option::as_deref);
    let state = card_action(stamp, view.remote.get(&e.slug));
    let installed = stamp.is_some();
    let unavailable = view.remote.get(&e.slug).and_then(|r| r.err.as_deref());
    let cx = rect.center().x;
    let text = |y: f32, label: &str, font: FontId, color| {
        let short = crate::ellipsize(&p, label, &font, rect.width() - 36. * s);
        p.text(Pos2::new(cx, y), Align2::CENTER_CENTER, short, font, color);
    };
    if side {
        p.rect(
            rect.shrink(2. * s),
            18. * s,
            crate::BAND_BG.gamma_multiply(0.92 * alpha),
            Stroke::new(1., ice.gamma_multiply(0.35)),
            StrokeKind::Inside,
        );
        let art = Rect::from_min_max(
            rect.min + Vec2::splat(18. * s),
            Pos2::new(rect.right() - 18. * s, rect.bottom() - 258. * s),
        );
        if let Some(src) = view.cards.cover_of(Path::new(&e.slug))
            && let Some(tex) = view.row.cover_tex(ui.ctx(), src)
        {
            let r = fit_rect(art, tex.size_vec2().x, tex.size_vec2().y);
            p.add(egui::Shape::image(
                tex.id(),
                r,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                white,
            ));
        }
        let y = art.bottom() + 30. * s;
        text(y, &e.name, bold(&p, 32. * s), white);
        text(
            y + 38. * s,
            &format!(
                "{}  /  {}  /  {}",
                catalog::console_label(&e.console),
                e.kind.label(),
                e.version
            ),
            FontId::proportional(20. * s),
            muted,
        );
        let desc = preparation::profile(&e)
            .map(|p| format!("Requires {}", p.title))
            .unwrap_or_else(|| {
                if !e.requirements.is_empty() {
                    e.requirements.clone()
                } else {
                    e.repo.clone()
                }
            });
        text(y + 73. * s, &desc, FontId::proportional(19. * s), muted);
    }
    let cy = rect.bottom() - if side { 92. * s } else { 64. * s };
    let mut buttons = vec![];
    if let Some(dl) = view.downloads.get(&e.slug) {
        let progress = dl.lock().unwrap_or_else(|e| e.into_inner());
        text(
            cy,
            &format!("{}  {:.0}%", progress.stage, progress.frac * 100.),
            bold(&p, 21. * s),
            ice,
        );
    } else {
        if installed {
            buttons.push("Play");
        }
        if state == Action::Update {
            buttons.push("Update");
        }
        if !installed && unavailable.is_none() {
            buttons.push("Install");
        }
        if installed && preparation::profile(&e).is_some() {
            buttons.push("Locate game");
        }
        buttons.push("Details");
        if !e.repo.is_empty() && (side || unavailable.is_some()) && buttons.len() < 3 {
            buttons.push("Releases");
        }
    }
    let step = (rect.width() / buttons.len().max(1) as f32).min(162. * s);
    for (j, &label) in buttons.iter().enumerate() {
        let center = Pos2::new(cx + (j as f32 - (buttons.len() - 1) as f32 / 2.) * step, cy);
        let b = Rect::from_center_size(center, Vec2::new(step - 12. * s, 47. * s));
        let resp = ui
            .interact(
                b,
                ui.scope_id().with(("project-op", label)),
                if active {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        let primary = matches!(label, "Play" | "Install");
        let intensity = if resp.hovered() {
            0.31
        } else if primary {
            0.19
        } else {
            0.05
        };
        p.rect(
            b,
            12. * s,
            ice.gamma_multiply(intensity),
            Stroke::new(1.3 * s, ice.gamma_multiply(if primary { 1. } else { 0.38 })),
            StrokeKind::Inside,
        );
        p.text(
            center,
            Align2::CENTER_CENTER,
            label,
            bold(&p, 19. * s),
            if primary { ice } else { white },
        );
        if resp.clicked() {
            match label {
                "Play" => run_pane_op(ui.ctx(), view, &e, &dir, PaneOp::Play),
                "Install" | "Update" => view.download(&e),
                "Locate game" => view.prepare = Some(preparation::start(&e, vec![], true)),
                "Releases" => ui.ctx().open_url(egui::OpenUrl::new_tab(format!(
                    "https://github.com/{}/releases",
                    e.repo
                ))),
                _ => view.details = !view.details,
            }
        }
    }
    let host = match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        _ => "Linux",
    };
    let arch = if cfg!(target_arch = "x86_64") {
        "x64"
    } else {
        std::env::consts::ARCH
    };
    let status = view
        .remote
        .get(&e.slug)
        .and_then(|r| r.err.clone())
        .or_else(|| view.notice.clone())
        .unwrap_or_else(|| format!("{host} {arch}   /   {}   /   {}", e.version, activity(&e)));
    let line = Pos2::new(cx, cy + 42. * s);
    let font = FontId::proportional(18. * s);
    let short = crate::ellipsize(&p, &status, &font, rect.width() - 24. * s);
    let bounds = p.text(line, Align2::CENTER_CENTER, short, font, muted);
    if active && ui
        .interact(
            bounds,
            ui.scope_id().with("project-message"),
            Sense::click(),
        )
        .on_hover_text(status)
        .clicked()
    {
        view.notice = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_actions_fit_between_cover_and_caption() {
        for height in [300., 675., 900., 1200.] {
            let view = Rect::from_min_size(Pos2::new(0., 62.), Vec2::new(1280., height));
            let (art, actions, s) = flow_layout(view, 1.);
            assert_eq!(art.bottom(), actions.top());
            assert!(art.height() >= 570. * s);
            assert!(actions.height() >= 94. * s);
            assert!(actions.bottom() < view.bottom() - 210. * s);
        }
    }

    #[test]
    fn platform_toggle_reopens_the_hidden_row() {
        let ctx = egui::Context::default();
        let mut view = DecompView::default();
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 900.));
        let pos = Pos2::new(54., 862.);
        let mut layout = 0;
        for expected in [false, true] {
            for pressed in [None, Some(true), Some(false)] {
                let mut input = egui::RawInput { screen_rect: Some(area), ..Default::default() };
                input.events.push(egui::Event::PointerMoved(pos));
                if let Some(pressed) = pressed {
                    input.events.push(egui::Event::PointerButton {
                        pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
                    });
                }
                let mut out = ctx.run_ui(input, |ui| {
                    let t = if view.platforms_open { 1. } else { 0. };
                    let (_, bar, tiles) = platform_layout(area, 1., t);
                    strip(ui, &mut view, bar, tiles, t, &mut layout, 1., true, 1.);
                });
                out.textures_delta.clear();
            }
            assert_eq!(view.platforms_open, expected);
        }
    }

    #[test]
    fn platform_toolbar_stays_pinned_and_reclaims_tile_space() {
        for width in [640., 1600.] {
            let area = Rect::from_min_size(Pos2::new(25., 70.), Vec2::new(width, 900.));
            let (closed, footer, _) = platform_layout(area, 1., 0.);
            let (open, _, tiles) = platform_layout(area, 1., 1.);
            assert!((closed.height() - open.height() - tiles.height()).abs() < 0.001);
            for t in [0., 0.5, 1.] {
                let (work, strip, row) = platform_layout(area, 1., t);
                assert_eq!(strip.bottom(), area.bottom());
                assert_eq!(work.bottom(), strip.top());
                assert!((tiles.height() - row.height()).abs() < 0.001);
                assert_eq!(crate::split_footer(strip, footer.height()).1, footer);
            }
        }
    }
}
