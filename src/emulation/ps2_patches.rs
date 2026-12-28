//! Patch files for the built-in PS2 core: `Patches/*.txt` in the core's
//! folder, written by users (format: `aruanps2::patches`). Which patches are
//! on is kept beside them in `enabled.json`, by product number and name, and
//! only where the user's choice differs from the patch's own.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, mpsc};

use aruanps2::Ps2;
use aruanps2::patches::{self, Patch, PatchFile};
use eframe::egui::{self, Rect};

use super::patch_ui::{self, Editor, Kind};

pub use aruanps2::patches::SIXTY;

const CHOICES: &str = "enabled.json";
const GUIDE: &str = "How to write patches.txt";
const GUIDE_TEXT: &str = include_str!("ps2_patches.txt");
const LONGEST: u64 = 1 << 20;

type Choices = BTreeMap<String, BTreeMap<String, bool>>;

/// Grows whenever a choice or a file may have changed.
static CHANGES: AtomicU32 = AtomicU32::new(0);

/// The folder, with the guide and the core's own patches in it.
fn folder() -> Option<PathBuf> {
    let dir = super::ps2::root()?.join("Patches");
    fill(&dir);
    Some(dir)
}

/// The core's patches are files like any other. One the user has changed
/// stays, one that is gone comes back.
fn fill(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let guide = dir.join(GUIDE);
    if std::fs::read(&guide).ok().as_deref() != Some(GUIDE_TEXT.as_bytes()) {
        let _ = std::fs::write(guide, GUIDE_TEXT);
    }
    for (name, text) in patches::built_in() {
        let file = dir.join(format!("{name}.txt"));
        if !file.exists() { let _ = std::fs::write(file, text); }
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

    /// Whether the patch of that name is on; none when the game has none.
    pub fn get(&self, name: &str) -> Option<bool> {
        self.state().1.iter().find(|p| p.name == name).map(|p| p.enabled)
    }

    pub fn list(&self) -> Vec<Patch> {
        self.state().1.clone()
    }

    /// Switches a patch now and for the next time.
    pub fn enable(&self, name: &str, on: bool) {
        let mut state = self.state();
        let (game, list) = &mut *state;
        for p in list.iter_mut().filter(|p| p.name == name) { p.enabled = on; }
        if let Some(dir) = folder() && let Err(e) = save(&dir, game, list) {
            eprintln!("PS2 patches: {e}");
        }
    }
}

/// Keeps a machine's patches up to date with the files and the choices.
#[derive(Default)]
pub struct Follower(Option<(u32, Option<String>)>);

impl Follower {
    /// Before every field. Returns what to tell the user about wrong files.
    pub fn follow(&mut self, core: &mut Ps2, live: &Live) -> Option<String> {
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

/// "Patches" of a running game's menu. 60 FPS has a place of its own there.
pub fn menu(ui: &mut egui::Ui, live: &Live) {
    ui.menu_button("Patches", |ui| {
        let list = live.list();
        let mut rest = list.iter().filter(|p| p.name != SIXTY).peekable();
        if rest.peek().is_none() {
            ui.label("No other patches for this game yet.");
        }
        egui::ScrollArea::vertical().max_height(420.).show(ui, |ui| {
            for p in rest {
                let mut on = p.enabled;
                let mut row = ui.checkbox(&mut on, &p.name);
                if !p.about.is_empty() { row = row.on_hover_text(&p.about); }
                if row.changed() { live.enable(&p.name, on); }
            }
        });
        ui.separator();
        if ui.button("Open Patches Folder").clicked() {
            open_folder();
            ui.close();
        }
        if ui.button("Reload Patches").clicked() {
            reload();
            ui.close();
        }
    });
}

/// The library's "Patches" window for a PS2 game.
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
            let game = aruanps2::disc::Disc::open(&rom).and_then(|mut d| d.system_cnf())
                .and_then(|cnf| patches::product(&cnf.boot2).ok_or("This disc has no product number.".into()));
            let _ = tx.send(game);
        });
        *self = Self { open: true, shown: true, title: title.to_owned(),
            status: "Reading the disc...".into(), rx: Some(rx), ..Default::default() };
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
        let Some(mut editor) = Editor::begin(ui, content, s, "ps2_patches", Kind::Patches,
            self.shown, &mut self.open) else { return };
        editor.context(&self.title, &format!("AruanPS2    /    {}", patch_ui::known(&self.game)));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_and_choices_make_the_list() {
        let dir = std::env::temp_dir().join(format!("aes-ps2-patches-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let put = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        put(GUIDE, GUIDE_TEXT);
        put("lives.TXT", "game = SLUS-20138\n[Lives]\nabout = Always five.\n3A1234: 05\n");
        put("SLUS-20138.txt", "[Broken]\n3A1234: 5\n");
        put("other.txt", "game = SLUS-20139\n[Broken]\n3A1234: 5\n");
        put("notes.md", "nothing");
        let names = |list: &[Patch]| list.iter().map(|p| (p.name.clone(), p.enabled)).collect::<Vec<_>>();
        let (mut list, wrong) = load(&dir, "SLUS-20138");
        assert_eq!(names(&list), [(SIXTY.into(), true), ("Lives".into(), false)]);
        assert_eq!(wrong, ["SLUS-20138.txt, line 2: \"5\" needs two, four or eight digits"]);
        // A choice survives, one like the patch's own is not kept.
        for p in &mut list { p.enabled = !p.enabled; }
        save(&dir, "SLUS-20138", &list).unwrap();
        assert_eq!(names(&load(&dir, "SLUS-20138").0), [(SIXTY.into(), false), ("Lives".into(), true)]);
        list[0].enabled = true;
        save(&dir, "SLUS-20138", &list).unwrap();
        assert_eq!(choices(&dir)["SLUS-20138"].len(), 1);
        assert!(load(&dir, "SLES-50000").0.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Rayman's 60 FPS patch is a file: changes to it count, and deleting it
    /// brings the original back.
    #[test]
    fn the_patches_of_the_core_are_files_in_the_folder() {
        let dir = std::env::temp_dir().join(format!("aes-ps2-own-patches-{}", std::process::id()));
        fill(&dir);
        let file = dir.join("Rayman 2 - Revolution (USA).txt");
        let text = std::fs::read_to_string(&file).unwrap();
        let sixty = || {
            let (list, wrong) = load(&dir, "SLUS-20138");
            assert!(wrong.is_empty(), "{wrong:?}");
            assert_eq!(list.iter().filter(|p| p.name == SIXTY).count(), 1);
            list.into_iter().find(|p| p.name == SIXTY).unwrap()
        };
        assert!(sixty().enabled);
        std::fs::write(&file, text.replace("enabled = yes", "enabled = no")).unwrap();
        fill(&dir);
        assert!(!sixty().enabled);
        std::fs::remove_file(&file).unwrap();
        fill(&dir);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The example in the guide is a working file once its # are gone.
    #[test]
    fn the_guide_shows_a_valid_file() {
        let example: String = GUIDE_TEXT.lines().skip_while(|l| !l.starts_with("#    "))
            .take_while(|l| *l == "#" || l.starts_with("#    "))
            .map(|l| format!("{}\n", l[1..].trim())).collect();
        let file = PatchFile::parse("", &example).unwrap();
        assert_eq!((file.games.len(), file.patches.len()), (1, 2));
        assert_eq!(PatchFile::parse(GUIDE, GUIDE_TEXT).unwrap(), PatchFile::default());
    }

    /// Pictures of the window, for a look at its layout.
    #[test]
    #[ignore = "requires PS2_PICTURES (a folder) and a GPU"]
    fn the_window_as_a_picture() {
        use super::super::ps2::tests::block_on;
        use eframe::egui_wgpu::{Renderer, ScreenDescriptor};
        let out = PathBuf::from(std::env::var_os("PS2_PICTURES").unwrap());
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = block_on(instance.request_adapter(&Default::default())).unwrap();
        let (dev, queue) = block_on(adapter.request_device(&Default::default())).unwrap();
        let more = PatchFile::parse("SLUS-20138", "[Always five lives]\nabout = Keeps the number of lives at five.\n3A1234: 05").unwrap();
        for (w, h) in [(1440, 810), (900, 560)] {
            let mut window = Overlay { open: true, shown: true, title: "Rayman 2 - Revolution (USA)".into(),
                game: "SLUS-20138".into(), list: patches::for_game("SLUS-20138", [more.clone()]),
                status: "None yet. Put your files into the folder.".into(), rx: None };
            let ctx = egui::Context::default();
            ctx.set_fonts(crate::app_font_definitions());
            let area = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32));
            let format = wgpu::TextureFormat::Rgba8Unorm;
            let mut renderer = Renderer::new(&dev, format, Default::default());
            let target = dev.create_texture(&wgpu::TextureDescriptor {
                label: None, size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC, view_formats: &[],
            });
            let view = target.create_view(&Default::default());
            let screen = ScreenDescriptor { size_in_pixels: [w, h], pixels_per_point: 1. };
            for round in 0..4 {
                let input = egui::RawInput { screen_rect: Some(area), time: Some(round as f64), ..Default::default() };
                let mut frame = ctx.run_ui(input, |ui| window.ui(ui, area, h as f32 / 810.));
                for (id, delta) in frame.textures_delta.set.drain() {
                    for part in delta { renderer.update_texture(&dev, &queue, id, &part); }
                }
                let jobs = ctx.tessellate(frame.shapes, frame.pixels_per_point);
                let mut enc = dev.create_command_encoder(&Default::default());
                let prepared = renderer.update_buffers(&dev, &queue, &mut enc, &jobs, &screen);
                {
                    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &view, resolve_target: None,
                            depth_slice: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store } })],
                        ..Default::default()
                    }).forget_lifetime();
                    renderer.render(&mut pass, &jobs, &screen);
                }
                queue.submit(prepared.into_iter().chain([enc.finish()]));
            }
            let bytes = super::super::cap_shader::nr_bench::readback_rgba(&dev, &queue, &target, w, h);
            image::save_buffer(out.join(format!("patches-{w}.png")), &bytes, w, h, image::ColorType::Rgba8).unwrap();
        }
    }
}
