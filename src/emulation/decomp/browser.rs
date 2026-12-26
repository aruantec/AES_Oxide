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
        tiles.push(("installed".into(), "Installed".into()));
        for (tab, key, label) in [(DecompTab::Updates,"updates","Updates"), (DecompTab::Setup,"setup","Needs setup")] {
            if self.tab == tab || self.entries.iter().any(|e| if tab == DecompTab::Updates {
                self.update_available(e)
            } else { self.missing_data.contains(&e.slug) || self.missing_program(e) }) {
                tiles.push((key.into(), label.into()));
            }
        }
        tiles.extend(self.platform_options());
        self.platform_tiles = tiles
            .into_iter()
            .map(|(key, title)| Album {
                dir: key.into(), title, covers: vec![], tracks: vec![], added: vec![], url_count: 0,
            })
            .collect();
        self.refresh_album_art();
        let key = match self.tab {
            DecompTab::All if self.platforms.is_empty() => "all-projects",
            DecompTab::All if self.platforms.len() == 1 => self.platforms.iter().next().unwrap(),
            DecompTab::Installed => "installed",
            DecompTab::Updates => "updates",
            DecompTab::Setup => "setup",
            _ => "",
        };
        self.row.selected = self.platform_tiles.iter().position(|a| a.dir == Path::new(key))
            .map_or(-1, |i| i as i32);
    }

    /// AlbumRow paints its fan back to front. Keep the earliest available
    /// project on top and never put a missing file over a decoded cover.
    /// A result can affect several albums. Update only their contents, so
    /// a pending single click and the row's scroll position survive.
    pub(super) fn refresh_album_art(&mut self) {
        let mut requests = Vec::new();
        let mut tiles = std::mem::take(&mut self.platform_tiles);
        for tile in &mut tiles {
            let key = tile.dir.to_string_lossy();
            tile.covers.clear();
            tile.url_count = 0;
            let mut requested = false;
            for e in self.entries.iter().filter(|e| match key.as_ref() {
                "all-projects" => true,
                "updates" => self.update_available(e),
                "setup" => self.missing_data.contains(&e.slug) || self.missing_program(e),
                "installed" => self.installed.get(&e.slug).is_some_and(Option::is_some),
                _ => key.eq_ignore_ascii_case(&e.console),
            }) {
                tile.url_count += 1;
                if tile.covers.len() == crate::library::MAX_COVERS { continue; }
                let path = Path::new(&e.slug);
                if let Some(src @ CoverSrc::File(_)) = self.cards.cover_of(path) {
                    tile.covers.push(src.clone());
                } else if tile.covers.is_empty() && !requested && let Some(file) = cover_cache(e) {
                    // Try one candidate at a time until this album has art.
                    if self.cover_pending.contains(&file) {
                        requested = true;
                    } else if !self.cover_requested.contains(&file) {
                        requests.push(path.to_owned());
                        requested = true;
                    }
                }
            }
            tile.covers.reverse();
        }
        self.platform_tiles = tiles;
        self.album_requests = requests;
    }

    pub(super) fn heading(&self) -> String {
        match self.tab {
            DecompTab::Recent => "Recently played".into(),
            DecompTab::Favorites => "Favorites".into(),
            DecompTab::Latest => "Latest".into(),
            DecompTab::Installed => "Installed".into(),
            DecompTab::Updates => "Updates".into(),
            DecompTab::Setup => "Needs setup".into(),
            DecompTab::Kind(k) => tab_label(k).into(),
            DecompTab::All if self.platforms.len()==1 => catalog::console_label(self.platforms.iter().next().unwrap()),
            _ if self.filters_active() => "Filtered".into(),
            _ => "All Projects".into(),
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
    let controls = toolbar::BrowserFooter::HEIGHT * toolbar::BrowserFooter::unit(upper.width(), s);
    let height = (crate::ALBUM_ROW_H * s).min((upper.height() * 0.32 - controls).max(0.));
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
    let tile_scale = s;
    let s = toolbar::BrowserFooter::unit(area.width(), s);
    let (row, footer) = crate::split_footer(area, toolbar::BrowserFooter::HEIGHT * s);
    let cy = footer.center().y;
    let f = toolbar::BrowserFooter::new(footer, s, true, true);
    let white = Color32::WHITE.gamma_multiply(alpha);
    p.rect_filled(area, 0., Color32::from_gray(7).gamma_multiply(alpha));
    p.hline(area.x_range(), footer.top(), crate::shelf_separator(s, alpha));
    let button = f.systems;
    let toggle = ui.interact(button, ui.scope_id().with("projects-toggle"),
        if active { Sense::click() } else { Sense::hover() })
        .on_hover_text(if view.catalog_loading { "Fetching platform albums…".into() }
            else if !view.cover_pending.is_empty() { format!("Fetching covers · {} remaining", view.cover_pending.len()) }
            else if view.platforms_open { "Hide Platforms".into() } else { "Show Platforms".into() })
        .on_hover_cursor(CursorIcon::PointingHand);
    if active && toggle.clicked() {
        view.platforms_open = !view.platforms_open;
        ui.ctx().request_repaint();
    }
    let tint = highlight(ui.ctx());
    let hot = active && (toggle.hovered() || toggle.has_focus());
    let hover = ui.ctx().animate_bool_with_time(toggle.id.with("hover"), hot, 0.14);
    let lit = ui.ctx().animate_bool_with_time(toggle.id.with("glass"), view.platforms_open || hot, 0.16);
    if lit > 0.001 {
        let mut glass = p.clone();
        glass.multiply_opacity(lit * alpha);
        crate::home_dock::smoked_button(&glass, button, false, hover, tint);
    }
    let loading = view.catalog_loading || !view.cover_pending.is_empty();
    let label = f.label.then(|| {
        let text = if view.catalog_loading { "Loading…".into() }
            else if loading { format!("Covers · {}",view.cover_pending.len()) }
            else { "Platforms".into() };
        p.layout_no_wrap(text, FontId::proportional(if loading { 19.*s } else { 23.*s }),white)
    });
    let center = label.as_ref().map_or(button.center(), |text| {
        button.center() - Vec2::X * (text.size().x + 16.*s) * 0.5
    });
    let slot = Rect::from_center_size(center, Vec2::splat((40. + 2.5 * hover)*s));
    if loading {
        // Keep the open album and result count visible even in narrow windows.
        let phase = ui.ctx().input(|i| i.time) as f32 * 7.5;
        crate::carousel::spinner(&p, center, 15.*s, phase, alpha, s);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    } else if let Some(icon) = view.cards.gamepad_icon {
        p.image(icon, slot, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.,1.)),
            Color32::WHITE.lerp_to_gamma(tint, hover).gamma_multiply(alpha));
    }
    if let Some(text) = label {
        p.galley(Pos2::new(center.x + 36.*s, cy - text.size().y * 0.5), text, white);
    }
    let count = view.cards.visible(&view.search.text).len();
    let room = 2.*(footer.center().x-f.left_end-18.*s).min(f.shelves[0]-footer.center().x-42.*s);
    if room > 144.*s {
        let font = bold(&p, 24.*s);
        let suffix = format!("   ·   {count} Project{}", if count==1 {""} else {"s"});
        let width = room-p.layout_no_wrap(suffix.clone(),font.clone(),white).size().x;
        let label = if width > 50.*s { crate::ellipsize(&p,&view.heading(),&font,width)+&suffix }
            else { format!("{}  ·  {count}", view.heading()) };
        p.text(footer.center(), Align2::CENTER_CENTER, crate::ellipsize(&p,&label,&font,room),font,white);
    }
    if let Some(new) = toolbar::layout_buttons(ui, Pos2::new(f.layout,cy), f.pitch, *layout, alpha, active, s) {
        *layout = new;
        view.settings_dirty = true;
    }
    p.vline(f.divider, cy-16.*s..=cy+16.*s, Stroke::new(1.3*s, white.gamma_multiply(0.25)));
    for (i, (tab, hint)) in [
        (DecompTab::Latest, "Latest releases"),
        (DecompTab::Favorites, "Favorites"),
        (DecompTab::Recent, "Recently played"),
    ]
    .into_iter()
    .enumerate()
    {
        let c = Pos2::new([f.update.unwrap(), f.shelves[1], f.shelves[0]][i], cy);
        let hit = Rect::from_center_size(c, Vec2::splat(56. * s));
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
        let col = if on || resp.hovered() {
            let bounds = Rect::from_center_size(c, Vec2::new(56., 50.) * s);
            crate::home_dock::icon_button(&p, bounds, tint, on, alpha);
            tint.gamma_multiply(alpha)
        } else { white };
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
    let f = Rect::from_center_size(Pos2::new(f.setup.unwrap(), cy), Vec2::splat(56. * s));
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

    if reveal <= 0.001 || tiles.height() < 65. * tile_scale {
        return;
    }
    let scale = (tiles.height() / crate::ALBUM_ROW_H).min(tile_scale);
    let previous = ui.clip_rect();
    ui.set_clip_rect(previous.intersect(row));
    if view.platform_tiles.is_empty() {
        p.text(tiles.center(), Align2::CENTER_CENTER,
            if view.catalog_loading { "Fetching albums…" } else { "No platform albums available" },
            FontId::proportional(21.*scale),white.gamma_multiply(reveal));
        ui.set_clip_rect(previous);
        return;
    }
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
    open_album(view, response);
}

fn open_album(view: &mut DecompView, response: album_row::Action) {
    if let album_row::Action::Opened(key) = response {
        view.status = None;
        view.platforms.clear();
        if !matches!(key.as_str(), "all-projects" | "installed" | "updates" | "setup") {
            view.platforms.insert(key.clone());
        }
        view.set_tab(match key.as_str() {
            "installed" => DecompTab::Installed,
            "updates" => DecompTab::Updates,
            "setup" => DecompTab::Setup,
            _ => DecompTab::All,
        });
    }
}

// Reserve the caption and index below the actions. Keep the artwork and its
// hit region together, including when a short window scales the stack down.
pub(super) fn flow_layout(view: Rect, scale: f32) -> (Rect, Rect, f32) {
    let s = scale.min(view.height() / 900.).min(view.width()/960.).max(0.001);
    let (upper, _) = crate::split_footer(view, 226. * s);
    let (art, actions) = crate::split_footer(upper, 100. * s);
    (art, actions, s)
}

pub(super) fn panel(
    ui: &mut egui::Ui,
    view: &mut DecompView,
    rect: Rect,
    idx: Option<usize>,
    alpha: f32,
    active: bool,
    scale: f32,
) {
    let p = ui.painter().with_clip_rect(rect);
    let s = scale.min(rect.width()/580.).min(rect.height()/94.);
    let Some(i) = idx else { return };
    let active = active && !view.cards.over_index_popup(ui);
    let e = view.entries[i].clone();
    let dir = view.locations.dir(&e.slug);
    let cx = rect.center().x;
    let cy = rect.center().y - 14.*s;
    let mut buttons = view.primary_ops(&e);
    buttons.push(("Details",PaneOp::Details));
    let step = (rect.width() / buttons.len().max(1) as f32).min(182. * s);
    for (j, &(label,op)) in buttons.iter().enumerate() {
        let center = Pos2::new(cx + (j as f32 - (buttons.len() - 1) as f32 / 2.) * step, cy);
        let b = Rect::from_center_size(center, Vec2::new(step - 12. * s, 47. * s));
        if pane_button(ui, &p, b, label, label, true, active, alpha, s) {
            run_pane_op(ui.ctx(),view,&e,&dir,op);
        }
    }
    let muted = Color32::from_gray(204).gamma_multiply(alpha);
    let status = view.notice.clone().filter(|_| view.downloads.is_empty()).unwrap_or_else(||view.project_status(&e));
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
    fn single_press_preserves_the_open_collection_until_activation() {
        let mut view = DecompView::new();
        open_album(&mut view, album_row::Action::Selected("xbox".into()));
        assert!(view.platforms.is_empty());
        open_album(&mut view, album_row::Action::Opened("xbox".into()));
        assert!(view.platforms.contains("xbox"));
        open_album(&mut view, album_row::Action::Selected("installed".into()));
        assert_eq!(view.tab, DecompTab::All);
        assert!(view.platforms.contains("xbox"));
        open_album(&mut view, album_row::Action::Opened("installed".into()));
        assert_eq!(view.tab, DecompTab::Installed);
    }

    #[test]
    fn album_front_uses_available_art_and_updates_without_reselecting() {
        let mut v = DecompView::new();
        v.entries.truncate(6);
        for e in &mut v.entries { e.console = "xbox".into(); }
        v.sync_items();
        v.rebuild_platforms();
        v.row.selected = 1;
        let front = CoverSrc::File("first.png".into());
        let other = CoverSrc::File("fifth.png".into());
        v.cards.set_cover(Path::new(&v.entries[4].slug), other.clone());
        v.refresh_album_art();
        let xbox = v.platform_tiles.iter().position(|a| a.dir == Path::new("xbox")).unwrap();
        assert_eq!(v.platform_tiles[xbox].covers.last(),Some(&other));
        v.cards.set_cover(Path::new(&v.entries[0].slug), front.clone());
        v.refresh_album_art();
        assert_eq!(v.platform_tiles[xbox].covers, vec![other, front.clone()]);
        assert_eq!(v.platform_tiles[0].covers.last(),Some(&front));
        assert_eq!(v.platform_tiles[xbox].url_count,6);
        assert_eq!(v.row.selected, 1);
    }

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
        let pos = Pos2::new(150., 862.);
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
        for width in [640., 1600., 2400.] {
            let area = Rect::from_min_size(Pos2::new(25., 70.), Vec2::new(width, 900.));
            let (closed, footer, _) = platform_layout(area, 1., 0.);
            let expected = toolbar::BrowserFooter::HEIGHT * toolbar::BrowserFooter::unit(width, 1.);
            assert!((footer.height() - expected).abs() < 0.001);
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
