//! Arcade-only board filter. Inspect ZIP directories off the UI thread.
//! Never launch a machine or decompress a ROM to populate a menu.
use super::{carousel, egui};
use egui::{Align2, Color32 as C, FontId, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, mpsc,
        atomic::{AtomicUsize, Ordering},
    },
};
type Groups = BTreeMap<&'static str, Vec<PathBuf>>;
const OTHER: &str = "Other";

fn identify(dir: &str, n: &[String]) -> &'static str {
    let has = |s: &str| n.iter().any(|v| v == s);
    let prefix = |s: &str| n.iter().any(|v| v.starts_with(s));
    if let Some(board) = aruanmodelx::identify(n) {
        return board.name();
    }
    if n.iter().any(|s| s.ends_with(".cue")) {
        return OTHER;
    }
    if has("000-lo.lo") || n.iter().any(|s| s.contains("-c1.") || s.contains("-c1c.")) {
        return "Neo Geo MVS";
    }
    // CPS-2 also uses SIMMs (pga-simm.01a). CPS-3 names the module
    // before the dot and the chip after it (sfiii-simm1.0).
    if n.iter().any(|s| s.rsplit_once("-simm").is_some_and(|(_, suffix)| {
        matches!(suffix.as_bytes(), [b'1'..=b'8', b'.', b'0'..=b'7'])
    })) {
        return "Capcom CPS-3";
    }
    if prefix("317-") && prefix("epr-135") || has("10930.12") && has("10932.125") {
        return "Sega X Board";
    }
    if prefix("epr-116") && prefix("opr-") {
        return "Sega System 16B";
    }
    if has("epr14468") && has("epr14957.b") {
        return "Sega System 32";
    }
    if n.iter()
        .any(|s| s.ends_with(".key") && !s.starts_with("317-"))
        && n.iter().any(|s| s.ends_with(".01") || s.ends_with(".03"))
    {
        return "Capcom CPS-2";
    }
    if has("buf1") || has("ioa1") || prefix("s92_") {
        return "Capcom CPS-1";
    }
    for (name, board) in [
        ("btc0-p0.u120", "Rare TI"),
        ("kombo-rom-ug-12.bin", "Midway TI"),
        ("cc-d-h0b.bin", "Irem M84"),
        ("uc_h0.rom", "Irem M92"),
        ("a2-h0-a.6h", "Irem M92"),
        ("b53-24.1", "Taito B53"),
        ("d16-16.8", "Taito F2"),
        ("d87-03.bin", "Taito F3"),
        ("spc700.rom", "SNES Arcade"),
        ("u32.bin", "Seta 2"),
        ("b1.u27", "CAVE 68000"),
        ("barrier.p7", "Cinematronics"),
        ("ha00.2a", "Data East"),
        ("si002-01.u27", "SSV"),
        ("21j-1.26", "Technos"),
        ("26a9-04.bin", "Technos"),
        ("963-x23.j17", "Konami 963"),
        ("775-a04a.bin", "Konami 775"),
        ("224a03", "Konami 224"),
        ("064e01.2f", "Konami 68000"),
        ("063b01", "Konami 68000"),
        ("c76.bin", "Namco System 11"),
        ("kovsh-v0100-u1.bin", "IGS PGM"),
        ("igs_u18.rom", "IGS PGM"),
        ("v105_32m.u26", "IGS PGM"),
    ] {
        if has(name) {
            return board;
        }
    }
    if prefix("chp1-") {
        return "Nintendo Dual Screen";
    }
    if n.iter()
        .any(|s| s.contains("wave0.") || s.contains("wave1."))
    {
        return "Namco System 12";
    }
    match dir {
        "cps1" | "cps-1" => "Capcom CPS-1",
        "cps2" | "cps-2" => "Capcom CPS-2",
        "cps3" | "cps-3" => "Capcom CPS-3",
        "model1" | "model 1" => "Sega Model 1",
        "model2" | "model 2" => "Sega Model 2",
        "model3" | "model 3" => "Sega Model 3",
        "naomi" => "Sega NAOMI",
        "atomiswave" => "Sammy Atomiswave",
        "neogeo" => "Neo Geo MVS",
        _ => OTHER,
    }
}
fn board(path: &Path) -> &'static str {
    let dir = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut names = Vec::new();
    if let Ok(f) = std::fs::File::open(path)
        && let Ok(zip) = zip::ZipArchive::new(f)
    {
        // Only consult the central directory. Seeking to each chip stalls large network libraries.
        for name in zip.file_names().take(4096).flatten() {
            if let Some(base) = name.rsplit(['/', '\\']).next().filter(|s| !s.is_empty()) {
                names.push(base.to_ascii_lowercase());
            }
        }
    }
    identify(&dir, &names)
}
/// Bump when `identify` changes, so every cached verdict is redone once.
const CACHE_REV: u32 = 2;

/// A file's identity when it was scanned: size and modification time.
fn stamp(path: &Path) -> Option<(u64, u64)> {
    let m = std::fs::metadata(path).ok()?;
    let t = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as u64);
    Some((m.len(), t))
}

/// System names come from `identify` (static) or from the cache file;
/// the latter are interned once so groups keep `&'static str` keys.
fn intern(name: &str) -> &'static str {
    static NAMES: std::sync::OnceLock<Mutex<HashSet<&'static str>>> = std::sync::OnceLock::new();
    let mut names = NAMES.get_or_init(Default::default).lock().unwrap();
    if let Some(&s) = names.get(name) {
        return s;
    }
    let s: &'static str = Box::leak(name.to_owned().into_boxed_str());
    names.insert(s);
    s
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
struct Entry {
    size: u64,
    modified: u64,
    system: String,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct CacheFile {
    rev: u32,
    entries: HashMap<String, Entry>,
}

/// Every archive's system, remembered across runs so a library is only
/// read once: an entry stays valid while the file's size and modification
/// time are unchanged.
pub(super) struct Store {
    path: PathBuf,
    entries: Mutex<HashMap<PathBuf, Entry>>,
}

impl Store {
    fn at(path: PathBuf) -> Self {
        let entries = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<CacheFile>(&b).ok())
            .filter(|f| f.rev == CACHE_REV)
            .map(|f| f.entries.into_iter().map(|(k, v)| (PathBuf::from(k), v)).collect())
            .unwrap_or_default();
        Store { path, entries: Mutex::new(entries) }
    }

    /// The app's cache (a per-process temp file under tests, which never
    /// touch the real data root).
    fn shared() -> Arc<Store> {
        static SHARED: std::sync::OnceLock<Arc<Store>> = std::sync::OnceLock::new();
        SHARED
            .get_or_init(|| {
                #[cfg(test)]
                let dir = std::env::temp_dir().join(format!("aes_test_arcade_{}", std::process::id()));
                #[cfg(not(test))]
                let dir = crate::settings::data_root()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("Cache")
                    .join("Emulation");
                Arc::new(Store::at(dir.join("arcade_systems.json")))
            })
            .clone()
    }

    fn save(&self) {
        let file = CacheFile {
            rev: CACHE_REV,
            entries: self
                .entries
                .lock()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.to_string_lossy().into_owned(), v.clone()))
                .collect(),
        };
        let Ok(bytes) = serde_json::to_vec(&file) else { return };
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = self.path.with_extension("tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &self.path);
        }
    }
}

/// What the background scan reports.
enum Found {
    /// A file that was not in the cache.
    New(&'static str, PathBuf),
    /// A cached file that changed since (its system may differ now).
    Changed(&'static str, PathBuf),
}

/// Runs `f` over `items` on several threads (archive directories are
/// independent reads; network libraries gain the most).
fn parallel<T: Sync>(items: &[T], f: impl Fn(&T) -> bool + Sync) {
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8).min(items.len().max(1));
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    if !f(item) {
                        // The receiver is gone: stop everyone.
                        next.store(items.len(), Ordering::Relaxed);
                        break;
                    }
                }
            });
        }
    });
}

pub(super) struct Filter {
    groups: Groups,
    pending: Option<mpsc::Receiver<Found>>,
    /// Files not in the cache, and how many of them are done.
    total: usize,
    scanned: usize,
    /// Set when the groups changed and the view should re-apply them.
    fresh: bool,
    store: Arc<Store>,
}

impl Default for Filter {
    fn default() -> Self {
        Self::with_store(Store::shared())
    }
}

impl Filter {
    fn with_store(store: Arc<Store>) -> Self {
        Filter { groups: Groups::new(), pending: None, total: 0, scanned: 0, fresh: false, store }
    }

    fn loading(&self) -> bool {
        self.scanned < self.total
    }

    fn place(&mut self, key: &'static str, path: PathBuf) {
        for list in self.groups.values_mut() {
            list.retain(|p| *p != path);
        }
        self.groups.retain(|_, v| !v.is_empty());
        self.groups.entry(key).or_default().push(path);
    }

    /// Groups `paths` by system. Files already grouped stay; cached files
    /// are grouped at once; only files never seen are read (in the
    /// background, in parallel). Cached files are re-checked by size and
    /// date afterwards and moved if they changed.
    pub fn scan(&mut self, paths: &[PathBuf]) {
        let wanted: HashSet<&PathBuf> = paths.iter().collect();
        for list in self.groups.values_mut() {
            list.retain(|p| wanted.contains(p));
        }
        self.groups.retain(|_, v| !v.is_empty());
        let known: HashSet<PathBuf> = self.groups.values().flatten().cloned().collect();
        let (mut unknown, mut verify) = (Vec::new(), Vec::new());
        {
            let entries = self.store.entries.lock().unwrap();
            for p in paths.iter().filter(|p| !known.contains(*p)) {
                match entries.get(p) {
                    Some(e) => {
                        let key = intern(&e.system);
                        self.groups.entry(key).or_default().push(p.clone());
                        verify.push((p.clone(), e.clone()));
                    }
                    None => unknown.push(p.clone()),
                }
            }
        }
        self.total = unknown.len();
        self.scanned = 0;
        self.fresh = true;
        self.pending = None;
        if unknown.is_empty() && verify.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let store = self.store.clone();
        std::thread::spawn(move || {
            let changed = AtomicUsize::new(0);
            let record = |path: &Path, stamp: Option<(u64, u64)>, key: &'static str| {
                if let Some((size, modified)) = stamp {
                    store.entries.lock().unwrap().insert(
                        path.to_path_buf(),
                        Entry { size, modified, system: key.to_owned() },
                    );
                    changed.fetch_add(1, Ordering::Relaxed);
                }
            };
            parallel(&unknown, |p| {
                let st = stamp(p);
                let key = board(p);
                record(p, st, key);
                tx.send(Found::New(key, p.clone())).is_ok()
            });
            parallel(&verify, |(p, e)| {
                let st = stamp(p);
                if st == Some((e.size, e.modified)) {
                    return true;
                }
                let key = board(p);
                record(p, st, key);
                key == e.system.as_str() || tx.send(Found::Changed(key, p.clone())).is_ok()
            });
            if changed.load(Ordering::Relaxed) > 0 {
                store.save();
            }
        });
    }

    /// Takes the scan's results; true when the view should re-apply the
    /// filter (the groups changed and no unknown file is pending).
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        if let Some(rx) = self.pending.take() {
            let mut open = true;
            loop {
                match rx.try_recv() {
                    Ok(Found::New(key, path)) => {
                        self.groups.entry(key).or_default().push(path);
                        self.scanned += 1;
                        self.fresh = true;
                    }
                    Ok(Found::Changed(key, path)) => {
                        self.place(key, path);
                        self.fresh = true;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        open = false;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            if open {
                self.pending = Some(rx);
                ctx.request_repaint_after(std::time::Duration::from_millis(32));
            } else {
                // A scan that ended early (receiver error) never stays "loading".
                self.scanned = self.total;
            }
        }
        if self.fresh && !self.loading() {
            self.fresh = false;
            return true;
        }
        false
    }
    pub fn has(&self, which: &str) -> bool {
        self.groups.contains_key(which)
    }
    pub fn apply(&self, cards: &mut carousel::Carousel, which: &str, query: &str) {
        let selected = self.groups.get(which);
        cards.filter_roms(
            selected.map(|_| which.to_owned()),
            selected.map(|items| items.iter().cloned().collect()),
            query,
        )
    }
    fn rows(&self) -> Vec<(&'static str, usize)> {
        let mut rows = vec![("", self.groups.values().map(Vec::len).sum())];
        rows.extend(self.groups.iter().map(|(&key, v)| (key, v.len())));
        rows[1..].sort_by_key(|(k, _)| (*k == OTHER, *k));
        rows
    }
    pub fn button(
        &self,
        ui: &mut Ui,
        lane: Rect,
        s: f32,
        alpha: f32,
        active: bool,
        selected: &mut String,
    ) -> bool {
        if lane.width() < 86. * s || alpha <= 0.001 {
            return false;
        }
        let cy = lane.center().y;
        let left = lane.left() + 24. * s;
        let center = pos2(left + 39. * s, cy);
        let p = ui.painter();
        let ink = C::WHITE.gamma_multiply(alpha);
        let tint = carousel::oxide::highlight(ui.ctx()).gamma_multiply(alpha);
        let loading = self.loading();
        let label = if loading {
            "Loading systems…"
        } else if selected.is_empty() {
            "All systems"
        } else {
            selected.as_str()
        };
        let galley = p.layout_no_wrap(label.to_string(), FontId::proportional(27. * s), ink);
        let full = lane.width() >= galley.size().x + 147. * s;
        let area = Rect::from_center_size(center, vec2(54., 60.) * s);
        let hit = Rect::from_min_max(
            area.min,
            pos2(
                if full {
                    center.x + galley.size().x + 82. * s
                } else {
                    area.right().min(lane.right())
                },
                area.bottom(),
            ),
        );
        let resp = ui
            .interact(
                hit,
                ui.make_persistent_id("arcade-board-button"),
                if active {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let popup = egui::Popup::from_toggle_button_response(&resp);
        let open = popup.is_open();
        let popup_id = popup.get_id();
        let w = 2. * s;
        p.vline(
            left,
            cy - 17. * s..=cy + 17. * s,
            Stroke::new(w, C::from_white_alpha(62).gamma_multiply(alpha)),
        );
        let funnel = [
            (-15., -13.),
            (15., -13.),
            (4., 0.),
            (4., 11.),
            (-4., 15.),
            (-4., 0.),
        ];
        p.add(Shape::closed_line(
            funnel.map(|(x, y)| center + vec2(x, y) * s).to_vec(),
            Stroke::new(w, tint),
        ));
        if full {
            let x = center.x + 32. * s;
            let arrow = x + galley.size().x + 26. * s;
            p.galley(pos2(x, cy - galley.size().y / 2.), galley, ink);
            let d = if open { 1. } else { -1. };
            p.add(Shape::line(
                vec![
                    pos2(arrow - 8. * s, cy + 4. * s * d),
                    pos2(arrow, cy - 4. * s * d),
                    pos2(arrow + 8. * s, cy + 4. * s * d),
                ],
                Stroke::new(w, if resp.hovered() { tint } else { ink }),
            ));
        } else {
            resp.clone().on_hover_text(label);
        }
        if !active {
            return false;
        }
        let mut changed = false;
        let rows = self.rows();
        let cursor_id = popup_id.with("arcade-cursor");
        let current = rows
            .iter()
            .position(|(key, _)| *key == selected.as_str())
            .unwrap_or_default();
        let mut cursor = if open && !resp.clicked() {
            ui.data(|d| d.get_temp::<usize>(cursor_id))
                .unwrap_or(current)
                .min(rows.len() - 1)
        } else {
            current
        };
        let (step, choose) = if open {
            ui.input_mut(|i| {
                let up = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp);
                let down = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown);
                (
                    down as isize - up as isize,
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                )
            })
        } else {
            (0, false)
        };
        cursor = (cursor as isize + step).rem_euclid(rows.len() as isize) as usize;
        if open {
            ui.data_mut(|d| d.insert_temp(cursor_id, cursor));
        }
        let width = (425. * s)
            .min(ui.ctx().content_rect().width() - 16.)
            .max(1.);
        let h = 52. * s;
        let pad = 12. * s;
        let max_h = ((lane.top() - ui.ctx().content_rect().top()) * 0.68).max(h * 2.);
        let height = if loading {
            h
        } else {
            (h * rows.len() as f32).min(max_h)
        };
        let origin = pos2(
            (center.x - 62. * s).max(ui.ctx().content_rect().left() + 4.),
            lane.top(),
        );
        popup
            .anchor(Rect::from_min_size(origin, vec2(width, 0.)))
            .align(egui::RectAlign::TOP_START)
            .align_alternatives(&[])
            .gap(16. * s)
            .width(width)
            .frame(egui::Frame::NONE)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                let panel =
                    Rect::from_min_size(ui.next_widget_position(), vec2(width, height + 2. * pad));
                ui.set_min_size(panel.size());
                let (mesh, edge) = carousel::oxide::bubble(panel, center.x, s * 0.85, alpha);
                ui.painter().add(Shape::mesh(mesh));
                ui.painter().add(Shape::closed_line(
                    edge,
                    Stroke::new(1.3 * s, C::from_white_alpha(140)),
                ));
                let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(panel.shrink(pad)));
                inner.spacing_mut().item_spacing.y = 0.;
                if loading {
                    let r = panel.shrink(pad);
                    let p = inner.painter();
                    let font = FontId::proportional(23. * s);
                    p.text(
                        r.left_center() + vec2(12. * s, -5. * s),
                        Align2::LEFT_CENTER,
                        "Loading systems…",
                        font.clone(),
                        ink,
                    );
                    p.text(
                        r.right_center() - vec2(12. * s, 5. * s),
                        Align2::RIGHT_CENTER,
                        format!("{} / {}", self.scanned, self.total),
                        font,
                        tint,
                    );
                    let line = r.x_range().shrink(12. * s);
                    let y = r.bottom() - 4. * s;
                    p.hline(line, y, Stroke::new(3. * s, C::from_white_alpha(48)));
                    p.hline(
                        line.min
                            ..=line.min
                                + line.span() * self.scanned as f32 / self.total.max(1) as f32,
                        y,
                        Stroke::new(3. * s, tint),
                    );
                    return;
                }
                egui::ScrollArea::vertical()
                    .max_height(height)
                    .auto_shrink([false, false])
                    .show(&mut inner, |ui| {
                        for (i, (key, count)) in rows.into_iter().enumerate() {
                            let (r, response) = ui
                                .allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
                            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                            if i == cursor && (step != 0 || resp.clicked()) {
                                response.scroll_to_me(None);
                            }
                            let on = selected.as_str() == key;
                            let p = ui.painter();
                            if on {
                                carousel::oxide::selected_row(p, r.shrink(2. * s), s, alpha);
                                let c = r.left_center() + vec2(29. * s, 0.);
                                p.add(Shape::line(
                                    vec![
                                        c + vec2(-11., 0.) * s,
                                        c + vec2(-3., 8.) * s,
                                        c + vec2(12., -9.) * s,
                                    ],
                                    Stroke::new(4. * s, tint),
                                ));
                            } else if response.hovered()
                                || response.has_focus()
                                || i == cursor && cursor != current
                            {
                                p.rect_filled(r.shrink(2. * s), 8. * s, C::from_white_alpha(24));
                            }
                            if i == 0 {
                                p.hline(
                                    r.x_range(),
                                    r.bottom(),
                                    Stroke::new(s, C::from_white_alpha(64)),
                                );
                            }
                            let font = FontId::proportional(25. * s);
                            p.text(
                                r.left_center() + vec2(49. * s, 0.),
                                Align2::LEFT_CENTER,
                                if key.is_empty() { "All systems" } else { key },
                                font.clone(),
                                ink,
                            );
                            p.text(
                                r.right_center() - vec2(17. * s, 0.),
                                Align2::RIGHT_CENTER,
                                count,
                                font,
                                C::from_rgb(201, 218, 231),
                            );
                            if response.clicked() || (choose && i == cursor) {
                                changed = !on;
                                *selected = key.to_owned();
                                ui.close();
                            }
                        }
                    });
            });
        changed
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_scan_retains_selection_until_complete() {
        let ctx = egui::Context::default();
        let (tx, rx) = mpsc::channel();
        let mut f = Filter {
            pending: Some(rx),
            total: 2,
            ..Default::default()
        };
        tx.send(Found::New("Sega Model 1", "one.zip".into())).unwrap();
        assert!(!f.poll(&ctx));
        assert_eq!((f.scanned, f.total), (1, 2));
        tx.send(Found::New("Sega Model 3", "three.zip".into())).unwrap();
        drop(tx);
        assert!(f.poll(&ctx));
        assert!(f.has("Sega Model 3") && f.pending.is_none());
        assert_eq!(f.rows()[0].1, 2);
    }

    /// A temp folder of fake arcade archives (only their central
    /// directories matter) and a cache file of its own.
    fn library(tag: &str) -> (PathBuf, Vec<PathBuf>) {
        let dir = std::env::temp_dir().join(format!("aes_test_arcade_lib_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut paths = Vec::new();
        for (name, members) in [
            ("one.zip", &["s92_01.bin", "s92_02.bin"][..]),
            ("two.zip", &["000-lo.lo", "201-c1.c1"][..]),
            ("three.zip", &["readme.txt"][..]),
        ] {
            let path = dir.join(name);
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            for m in members {
                zip.start_file(*m, zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
                std::io::Write::write_all(&mut zip, b"x").unwrap();
            }
            zip.finish().unwrap();
            paths.push(path);
        }
        (dir, paths)
    }

    fn finish(f: &mut Filter) {
        let ctx = egui::Context::default();
        let start = std::time::Instant::now();
        while f.pending.is_some() {
            f.poll(&ctx);
            assert!(start.elapsed().as_secs() < 10, "scan finishes");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn scanned_systems_are_cached_and_not_read_again() {
        let (dir, paths) = library("cache");
        let store = Arc::new(Store::at(dir.join("cache.json")));
        let mut f = Filter::with_store(store.clone());
        f.scan(&paths);
        assert_eq!(f.total, 3, "all three are read the first time");
        finish(&mut f);
        assert!(f.has("Capcom CPS-1") && f.has("Neo Geo MVS") && f.has(OTHER));
        assert!(dir.join("cache.json").exists(), "the verdicts are saved");
        // A new session (new store from the same file) groups everything
        // at once without reading a single archive.
        let mut g = Filter::with_store(Arc::new(Store::at(dir.join("cache.json"))));
        g.scan(&paths);
        assert_eq!(g.total, 0, "nothing left to read");
        assert!(!g.loading() && g.has("Capcom CPS-1") && g.has("Neo Geo MVS"));
        assert!(g.poll(&egui::Context::default()), "the view applies the cached groups at once");
        finish(&mut g);
        assert_eq!(g.rows()[0].1, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_changes_only_read_new_files_and_changed_ones_move() {
        let (dir, paths) = library("incr");
        let mut f = Filter::with_store(Arc::new(Store::at(dir.join("cache.json"))));
        f.scan(&paths[..2]);
        finish(&mut f);
        // Adding a game reads only that game; removing one drops it.
        f.scan(&paths[1..]);
        assert_eq!(f.total, 1);
        finish(&mut f);
        assert!(!f.has("Capcom CPS-1") && f.has("Neo Geo MVS") && f.has(OTHER));
        // A file replaced on disk is checked again and moves group.
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&paths[2]).unwrap());
        for m in ["s92_01.bin", "padding-to-change-the-size"] {
            zip.start_file(m, zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
        }
        zip.finish().unwrap();
        let mut g = Filter::with_store(f.store.clone());
        g.scan(&paths[1..]);
        assert!(g.has(OTHER), "grouped from the cache first");
        finish(&mut g);
        assert!(g.has("Capcom CPS-1") && !g.has(OTHER), "then moved after the re-check");
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn flyout_selects_and_resets_above_the_footer() {
        let ctx = egui::Context::default();
        let mut filter = Filter::default();
        filter.groups.insert("Sega Model 3", vec!["one.zip".into()]);
        let mut choice = String::new();
        let mut run = |p: egui::Pos2, action: u8| {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280., 800.))),
                ..Default::default()
            };
            input.events.push(egui::Event::PointerMoved(p));
            if action != 0 {
                input.events.push(egui::Event::PointerButton {
                    pos: p,
                    button: egui::PointerButton::Primary,
                    pressed: action == 1,
                    modifiers: Default::default(),
                })
            }
            let mut out = ctx.run_ui(input, |ui| {
                filter.button(
                    ui,
                    Rect::from_min_max(pos2(220., 712.), pos2(854., 800.)),
                    1.,
                    1.,
                    true,
                    &mut choice,
                );
            });
            out.textures_delta.clear();
            let labels = out
                .shapes
                .iter()
                .filter_map(|s| {
                    if let Shape::Text(t) = &s.shape {
                        Some((t.galley.text().to_owned(), t.pos + t.galley.size() * 0.5))
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();
            (choice.clone(), labels)
        };
        for (target, expected) in [("Sega Model 3", "Sega Model 3"), ("All systems", "")] {
            let trigger = pos2(284., 756.);
            for a in [0, 0, 1, 2, 0, 0] {
                run(trigger, a);
            }
            let (_, labels) = run(trigger, 0);
            let row = labels
                .iter()
                .find(|(t, p)| t == target && p.y < 710.)
                .expect("row above toolbar")
                .1;
            for a in [0, 1, 2] {
                run(row, a);
            }
            assert_eq!(run(row, 0).0, expected);
        }
    }
    #[test]
    fn simm_boards_use_chip_layout_even_in_mixed_folders() {
        for prefix in ["pga", "mpn", "pl2"] {
            let names = [format!("{prefix}-simm.01a"), format!("{prefix}.01"), "set.key".into()];
            assert_eq!(identify("cps3", &names), "Capcom CPS-2");
        }
        assert_eq!(identify("cps2", &["jojoba-simm1.0".into()]), "Capcom CPS-3");
    }

    #[test]
    fn archive_overrides_folder_and_counts_are_independent() {
        let n = ["epr-12345.15", "epr-12346.16", "mpr-a", "mpr-b"].map(str::to_string);
        assert_eq!(identify("model1", &n), "Sega Model 2");
        assert_eq!(identify("model1", &["disc.cue".into()]), OTHER);
        assert_eq!(identify("cps3", &[]), "Capcom CPS-3");
        assert_eq!(identify("arcade", &["317-1234.key".into()]), OTHER);
        assert_eq!(
            identify("arcade", &["set.key".into(), "data.01".into()]),
            "Capcom CPS-2"
        );
        let mut f = Filter::default();
        f.groups
            .insert("Sega Model 3", vec!["one.zip".into(), "two.zip".into()]);
        f.groups.insert(OTHER, vec!["three.zip".into()]);
        assert_eq!(f.rows(), [("", 3), ("Sega Model 3", 2), (OTHER, 1)]);
    }
    #[test]
    fn subset_intersects_search_and_retains_library() {
        let mut c = carousel::Carousel::new();
        let mut f = Filter::default();
        for path in ["a.zip", "bc.zip", "bd.zip"] {
            c.add_rom(path.into(), &|_| None, &None);
        }
        f.groups
            .insert("test", vec!["bc.zip".into(), "bd.zip".into()]);
        f.apply(&mut c, "test", "bc");
        assert_eq!(c.visible("bc"), [1]);
        assert_eq!(c.visible(""), [1, 2]);
        assert_eq!(c.selected_paths(), [PathBuf::from("bc.zip")]);
        c.move_selection("", -1, 0);
        f.apply(&mut c, "", "bc");
        assert_eq!(c.visible(""), [0, 1, 2]);
        assert_eq!(
            c.file_items(),
            ["a.zip", "bc.zip", "bd.zip"].map(PathBuf::from)
        );
    }
}
