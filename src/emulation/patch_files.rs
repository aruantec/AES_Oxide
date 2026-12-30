// Patch files of a built-in core, for `ps2_patches.rs` and `ps4_patches.rs`. The
// cores have the same functions for them, but types of their own. Each of the
// two files brings in its core and `NAME`, `WINDOW`, `GUIDE_TEXT`, `Machine`,
// `root` and `product_of`.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, mpsc};

use eframe::egui::{self, Rect};

use super::patch_ui::{self, Editor, Kind};

const CHOICES: &str = "enabled.json";
const DELIVERED: &str = "delivered.json";
const GUIDE: &str = "How to write patches.txt";
const LONGEST: u64 = 1 << 20;

type Choices = BTreeMap<String, BTreeMap<String, bool>>;

/// Grows whenever a choice or a file may have changed.
static CHANGES: AtomicU32 = AtomicU32::new(0);

/// The folder, with the guide and the core's own patches in it.
fn folder() -> Option<PathBuf> {
    let dir = root()?.join("Patches");
    fill(&dir);
    Some(dir)
}

/// A mark of a text (FNV-1a), to know it again.
fn mark(text: &[u8]) -> u64 {
    text.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3))
}

/// The core's patches are files like any other. One the user has changed
/// stays, one that is gone comes back, and one that is still as an earlier AES
/// wrote it becomes the present one.
fn fill(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let guide = dir.join(GUIDE);
    if std::fs::read(&guide).ok().as_deref() != Some(GUIDE_TEXT.as_bytes()) {
        let _ = std::fs::write(guide, GUIDE_TEXT);
    }
    let record = dir.join(DELIVERED);
    let before: BTreeMap<String, u64> = std::fs::read(&record).ok()
        .and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut given = before.clone();
    for (name, text) in patches::built_in() {
        let file = dir.join(format!("{name}.txt"));
        let now = mark(text.as_bytes());
        let is_ours = match std::fs::read(&file) {
            Ok(there) => {
                let there = mark(&there);
                there == now || ((given.get(name) == Some(&there) || FORMER.contains(&there))
                    && std::fs::write(&file, text).is_ok())
            }
            Err(_) => !file.exists() && std::fs::write(&file, text).is_ok(),
        };
        if is_ours { given.insert(name.to_owned(), now); }
    }
    if given != before && let Ok(text) = serde_json::to_vec_pretty(&given) {
        let _ = std::fs::write(record, text);
    }
}

/// At the start of AES, so that the files are there before the first game.
pub fn prepare() {
    folder();
}

pub fn open_folder() {
    if let Some(dir) = folder().and_then(|d| std::path::absolute(d).ok()) {
        super::decomp::open_in_file_manager(&dir);
    }
}

/// Reads the files again, also in a running game.
pub fn reload() {
    CHANGES.fetch_add(1, Relaxed);
}

fn choices(dir: &Path) -> Choices {
    std::fs::read(dir.join(CHOICES)).ok()
        .and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// The patches for a game as the user switched them, and what is wrong with
/// files that are meant for it.
fn load(dir: &Path, game: &str) -> (Vec<Patch>, Vec<String>) {
    let mut names: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("txt"))
            && p.metadata().is_ok_and(|m| m.is_file() && m.len() <= LONGEST))
        .collect();
    names.sort();
    let (mut files, mut wrong) = (Vec::new(), Vec::new());
    for path in names {
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        match PatchFile::parse(&name, &text) {
            Ok(f) => files.push(f),
            Err(e) => {
                let meant = patches::product(&name).as_deref() == Some(game)
                    || text.lines().filter_map(|l| l.split_once('='))
                        .filter(|(key, _)| key.trim().eq_ignore_ascii_case("game"))
                        .any(|(_, games)| games.split(',').any(|g| patches::product(g.trim()).as_deref() == Some(game)));
                if meant { wrong.push(format!("{name}.txt, {e}")); }
            }
        }
    }
    let mut list = patches::for_game(game, files);
    if let Some(on) = choices(dir).get(game) {
        for p in &mut list { p.enabled = on.get(&p.name).copied().unwrap_or(p.default); }
    }
    (list, wrong)
}

fn save(dir: &Path, game: &str, list: &[Patch]) -> Result<(), String> {
    let mut all = choices(dir);
    let mine = all.entry(game.to_owned()).or_default();
    // A patch whose file is away for now keeps its entry.
    for p in list {
        if p.enabled == p.default { mine.remove(&p.name); } else { mine.insert(p.name.clone(), p.enabled); }
    }
    all.retain(|_, on| !on.is_empty());
    let text = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir).and_then(|()| super::psx::write_atomic(&dir.join(CHOICES), &text))
        .map_err(|e| format!("Could not save the patch choices: {e}"))?;
    reload();
    Ok(())
}

/// The patches of the running game, shared by its session and the menus.
#[derive(Default)]
pub struct Live(Mutex<(String, Vec<Patch>)>);

impl Live {
    fn state(&self) -> std::sync::MutexGuard<'_, (String, Vec<Patch>)> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl super::patch_ui::Switches for Live {
    fn get(&self, name: &str) -> Option<bool> {
        self.state().1.iter().find(|p| p.name == name).map(|p| p.enabled)
    }

    fn enable(&self, name: &str, on: bool) {
        let mut state = self.state();
        let (game, list) = &mut *state;
        for p in list.iter_mut().filter(|p| p.name == name) { p.enabled = on; }
        if let Some(dir) = folder() && let Err(e) = save(&dir, game, list) {
            eprintln!("{NAME} patches: {e}");
        }
    }

    fn rows(&self) -> Vec<patch_ui::Row> {
        self.state().1.iter()
            .map(|p| patch_ui::Row { name: p.name.clone(), about: p.about.clone(), on: p.enabled }).collect()
    }

    fn open_folder(&self) {
        open_folder();
    }

    /// The machine follows with its next field, which may take until the game goes on.
    fn reload(&self) -> String {
        reload();
        let mut state = self.state();
        let Some(dir) = folder().filter(|_| !state.0.is_empty()) else { return "This game has no number.".into() };
        let (list, wrong) = load(&dir, &state.0);
        state.1 = list;
        if wrong.is_empty() { "The files were read again.".into() } else { wrong.join("; ") }
    }
}

/// Keeps a machine's patches up to date with the files and the choices.
#[derive(Default)]
pub struct Follower(Option<(u32, Option<String>)>);

impl Follower {
    /// Before every field. Returns what to tell the user about wrong files.
    pub fn follow(&mut self, core: &mut Machine, live: &Live) -> Option<String> {
        let changes = CHANGES.load(Relaxed);
        if self.0.as_ref().is_some_and(|(n, game)| *n == changes && game.as_deref() == core.product()) {
            return None;
        }
        let game = core.product().map(str::to_owned);
        let (list, wrong) = game.as_deref().zip(folder()).map(|(g, dir)| load(&dir, g)).unwrap_or_default();
        *live.state() = (game.clone().unwrap_or_default(), list.clone());
        core.set_patches(list);
        self.0 = Some((changes, game));
        (!wrong.is_empty()).then(|| format!("Patch file: {}", wrong.join("; ")))
    }
}

/// The library's "Patches" window for a game.
#[derive(Default)]
pub struct Overlay {
    open: bool,
    shown: bool,
    title: String,
    game: String,
    status: String,
    list: Vec<Patch>,
    rx: Option<mpsc::Receiver<Result<String, String>>>,
}

impl Overlay {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn dismiss(&mut self) {
        self.shown = false;
    }

    pub fn open(&mut self, rom: &Path, title: &str) {
        let (tx, rx) = mpsc::channel();
        let rom = rom.to_path_buf();
        std::thread::spawn(move || {
            let _ = tx.send(product_of(&rom));
        });
        *self = Self { open: true, shown: true, title: title.to_owned(),
            status: "Reading the game...".into(), rx: Some(rx), ..Default::default() };
    }

    fn load(&mut self) {
        let Some(dir) = folder() else { return };
        let (list, wrong) = load(&dir, &self.game);
        self.status = if wrong.is_empty() {
            match list.len() {
                0 => "None yet. Put your files into the folder.".into(),
                1 => "1 patch".into(),
                n => format!("{n} patches"),
            }
        } else {
            wrong.join("; ")
        };
        self.list = list;
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, content: Rect, s: f32) {
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(game) => {
                    self.rx = None;
                    match game {
                        Ok(game) => { self.game = game; self.load(); }
                        Err(e) => self.status = e,
                    }
                }
                Err(_) => ui.ctx().request_repaint_after(std::time::Duration::from_millis(50)),
            }
        }
        let Some(mut editor) = Editor::begin(ui, content, s, WINDOW, Kind::Patches,
            self.shown, &mut self.open) else { return };
        editor.context(&self.title, &format!("{NAME}    /    {}", patch_ui::known(&self.game)));
        let body = editor.at(40., 96., 1020., 444.);
        patch_ui::patches(&mut editor.ui, body, editor.k, &mut self.list, self.rx.is_some(),
            &mut self.status, |p| (&p.name, p.about.clone()), |p| &mut p.enabled);
        if editor.tool(32., 170., "Open Folder", true) { open_folder(); }
        if editor.tool(214., 130., "Reload", !self.game.is_empty()) {
            self.load();
            reload();
        }
        let ready = !self.list.is_empty();
        if editor.footer(&self.status, 362., ready, &mut self.shown) {
            match folder().ok_or("Cannot locate the AES data folder".to_owned())
                .and_then(|dir| save(&dir, &self.game, &self.list)) {
                Ok(()) => self.shown = false,
                Err(e) => self.status = e,
            }
        }
    }
}
