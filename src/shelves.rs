//! Per-library shortcuts. The directory is the stable album/section identity.
use crate::carousel::oxide::highlight;
use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Ui, Vec2};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub dir: String,
    pub path: PathBuf,
    pub title: String,
    pub source: String,
}
impl Entry {
    fn matches(&self, dir: &str, path: &Path) -> bool {
        self.dir == dir && self.path == path
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Playlist {
    Recent,
    Favorites,
}

impl Playlist {
    pub fn title(self) -> &'static str {
        match self {
            Self::Recent => "Recently Played",
            Self::Favorites => "Favorites",
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Shelves {
    recent: Vec<Entry>,
    favorites: Vec<Entry>,
    #[serde(skip)]
    file: Option<PathBuf>,
    #[serde(skip)]
    pub requested: Option<Playlist>,
    #[serde(skip)]
    pub active: Option<Playlist>,
}

impl Shelves {
    pub fn load(name: &str) -> Self {
        if cfg!(test) {
            return Self::default();
        }
        let file = crate::settings::path().map(|p| p.with_file_name(name));
        let mut data: Self = file
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        data.file = file;
        data.recent.truncate(10);
        data
    }
    fn save(&self) {
        let Some(file) = &self.file else { return };
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(file.parent().unwrap())?;
            let tmp = file.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec(self)?)?;
            std::fs::rename(tmp, file)
        };
        if let Err(e) = write() {
            eprintln!("Could not save {}: {e}", file.display());
        }
    }
    pub fn saved_title(&self, dir: &str, path: &Path) -> Option<&str> {
        self.recent
            .iter()
            .chain(&self.favorites)
            .find(|e| e.matches(dir, path))
            .map(|e| e.title.as_str())
    }

    pub fn contains(&self, dir: &str, path: &Path) -> bool {
        self.favorites.iter().any(|e| e.matches(dir, path))
    }
    pub fn toggle(&mut self, entry: Entry) {
        if let Some(i) = self
            .favorites
            .iter()
            .position(|e| e.matches(&entry.dir, &entry.path))
        {
            self.favorites.remove(i);
        } else {
            self.favorites.insert(0, entry)
        }
        self.save()
    }
    pub fn played(&mut self, entry: Entry) {
        if self.recent.first() == Some(&entry) {
            return;
        }
        self.recent.retain(|e| !e.matches(&entry.dir, &entry.path));
        if let Some(f) = self
            .favorites
            .iter_mut()
            .find(|e| e.matches(&entry.dir, &entry.path))
        {
            *f = entry.clone();
        }
        self.recent.insert(0, entry);
        self.recent.truncate(10);
        self.save()
    }

    pub fn entries(&self, list: Playlist) -> &[Entry] {
        match list {
            Playlist::Recent => &self.recent,
            Playlist::Favorites => &self.favorites,
        }
    }

    pub fn buttons(&mut self, ui: &mut Ui, centers: [Pos2; 2], alpha: f32, active: bool, s: f32) {
        for (c, list) in centers
            .into_iter()
            .zip([Playlist::Recent, Playlist::Favorites])
        {
            let name = list.title();
            let r = ui
                .interact(
                    Rect::from_center_size(c, Vec2::splat(56. * s)),
                    ui.scope_id().with(("shelves", name)),
                    if active {
                        egui::Sense::click()
                    } else {
                        egui::Sense::hover()
                    },
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(name);
            if r.clicked() {
                self.requested = Some(list);
            }
            let selected = self.active == Some(list);
            let color = if selected || r.hovered() {
                let tint = highlight(ui.ctx());
                let bounds = Rect::from_center_size(c, Vec2::new(56., 50.) * s);
                crate::home_dock::icon_button(ui.painter(), bounds, tint, selected, alpha);
                tint
            } else {
                Color32::WHITE
            };
            icon(
                ui.painter(),
                c,
                list == Playlist::Favorites,
                s,
                color.gamma_multiply(alpha),
                selected,
            );
        }
    }
}

pub(crate) fn icon(p: &egui::Painter, c: Pos2, fav: bool, s: f32, color: Color32, filled: bool) {
    let stroke = Stroke::new((2.2 * s).max(1.), color);
    if fav {
        let points: Vec<_> = (0..10)
            .map(|i| {
                c + Vec2::Y * (1.5 * s)
                    + Vec2::angled(i as f32 * std::f32::consts::PI / 5. - std::f32::consts::FRAC_PI_2)
                        * if i % 2 == 0 { 16.7 * s } else { 9.2 * s }
            })
            .collect();
        if filled {
            for i in 0..5 {
                p.add(egui::Shape::convex_polygon(
                    vec![
                        c,
                        points[(2 * i + 9) % 10],
                        points[2 * i],
                        points[2 * i + 1],
                    ],
                    color,
                    Stroke::NONE,
                ));
            }
        }
        // Trim the joins so a sharp miter never sticks out past the other glyphs.
        let mut outline = Vec::with_capacity(30);
        for (i, &tip) in points.iter().enumerate() {
            let a = tip.lerp(points[(i + 9) % 10], 0.11);
            let b = tip.lerp(points[(i + 1) % 10], 0.11);
            outline.extend([a, a.lerp(b, 0.5).lerp(tip, 0.5), b]);
        }
        p.add(egui::Shape::closed_line(outline, stroke));
    } else {
        let arc = (0..=48)
            .map(|i| c + Vec2::angled(-2.80 + i as f32 * 5.50 / 48.) * 14. * s)
            .collect();
        p.add(egui::Shape::line(arc, stroke));
        for line in [
            [(-14., -11.), (-14., -4.), (-7., -4.)],
            [(0., -8.), (0., 0.), (5., 5.)],
        ] {
            p.add(egui::Shape::line(
                line.map(|(x, y)| c + Vec2::new(x, y) * s).to_vec(),
                stroke,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(n: usize) -> Entry {
        Entry {
            dir: format!("emu:{n}"),
            path: "same.iso".into(),
            title: format!("Game {n}"),
            source: n.to_string(),
        }
    }
    #[test]
    fn replay_promotes_only_that_section_and_caps_history() {
        let mut lists = Shelves::default();
        for n in 0..12 {
            lists.played(item(n));
        }
        lists.played(item(4));
        lists.played(item(4));
        assert_eq!(lists.recent, [4, 11, 10, 9, 8, 7, 6, 5, 3, 2].map(item));
    }
    #[test]
    fn playlist_buttons_switch_content_without_playing() {
        let ctx = egui::Context::default();
        let centers = [Pos2::new(700., 500.), Pos2::new(764., 500.)];
        let mut lists = Shelves::default();
        lists.played(item(4));
        lists.played(item(8));
        let mut frame = |pos, press: Option<bool>| {
            let mut events = vec![egui::Event::PointerMoved(pos)];
            if let Some(pressed) = press {
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 600.))),
                    events,
                    ..Default::default()
                },
                |ui| lists.buttons(ui, centers, 1., true, 1.),
            );
            out.textures_delta.clear();
            lists.requested.take()
        };
        for (p, list) in centers
            .into_iter()
            .zip([Playlist::Recent, Playlist::Favorites])
        {
            frame(p, None);
            frame(p, Some(true));
            assert_eq!(frame(p, Some(false)), Some(list));
        }
        assert_eq!(lists.recent, [item(8), item(4)]);
    }

    #[test]
    fn favorites_round_trip_independent_of_history() {
        let mut lists = Shelves::default();
        for n in 0..14 {
            lists.toggle(item(n));
        }
        lists.played(item(5));
        let mut restored: Shelves =
            serde_json::from_slice(&serde_json::to_vec(&lists).unwrap()).unwrap();
        restored.toggle(item(5));
        assert_eq!(restored.favorites.len(), 13);
        assert_eq!(restored.recent, [item(5)]);
        assert!(restored.contains("emu:4", Path::new("same.iso")));
        assert!(!restored.contains("emu:5", Path::new("same.iso")));
    }
}
