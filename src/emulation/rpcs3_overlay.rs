//! RPCS3 per-game patches overlay — port of Lacrima's
//! `Rpcs3PatchesOverlay` on the `xenia_overlay` chrome: dim scrim,
//! header with detected Title ID / app version, a toggle list of
//! applicable patch rows, Enable/Disable All, "Download Latest
//! Patches" and a status + Save/Close footer. Activation persists to
//! RPCS3's `config/patch_config.yml` via `rpcs3_patch::save_toggles`.

use eframe::egui::{self, Rect};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use crate::emulation::emu_dl::Shared;
use crate::emulation::emu_meta;
use crate::emulation::rpcs3_patch::{self, PatchDef};
use super::patch_ui::{self, Editor, Kind};

struct Load {
    title_id: Option<String>,
    app_version: Option<String>,
    result: Result<Vec<PatchDef>, String>,
}

pub struct Rpcs3PatchesOverlay {
    open: bool,
    shown: bool,
    header: String,
    status: String,
    title_id: String,
    app_version: String,
    entries: Vec<PatchDef>,
    dirty: bool,
    /// Resolved RPCS3 emulator directory (`patches/`, `config/` under it).
    root: Option<PathBuf>,
    rx: Option<mpsc::Receiver<Load>>,
    dl: Option<Shared>,
}

impl Rpcs3PatchesOverlay {
    pub fn new() -> Self {
        Self {
            open: false,
            shown: false,
            header: String::new(),
            status: String::new(),
            title_id: String::new(),
            app_version: String::new(),
            entries: Vec::new(),
            dirty: false,
            root: None,
            rx: None,
            dl: None,
        }
    }

    pub(super) fn dismiss(&mut self) { self.shown = false; }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// `root` = resolved RPCS3 emulator dir — Lacrima's
    /// `ResolveEmulatorDirectory` result.
    pub fn open(&mut self, rom: &Path, title: &str, root: Option<PathBuf>) {
        *self = Self::new();
        self.open = true;
        self.shown = true;
        self.header = title.to_owned();
        self.status = "Detecting title ID and loading patches…".into();
        self.root = root;
        let rom = rom.to_path_buf();
        let (tx, rx) = mpsc::channel();
        let root2 = self.root.clone();
        std::thread::spawn(move || {
            let (tid, ver) = emu_meta::ps3_ids(&rom);
            let result = match (&root2, &tid) {
                (None, _) => Err("RPCS3 emulator directory could not be resolved.".into()),
                (Some(_), None) => {
                    Err("Unable to detect a PS3 Title ID for the selected game.".into())
                }
                (Some(r), Some(t)) => {
                    rpcs3_patch::load_for_game(r, t, ver.as_deref().unwrap_or(""))
                }
            };
            let _ = tx.send(Load {
                title_id: tid,
                app_version: ver,
                result,
            });
        });
        self.rx = Some(rx);
    }

    /// Reload the entry list in place (after a patch-db download).
    fn reload(&mut self) {
        let Some(root) = &self.root else { return };
        if self.title_id.is_empty() {
            return;
        }
        match rpcs3_patch::load_for_game(root, &self.title_id, &self.app_version) {
            Ok(entries) => {
                // Keep pending toggles across the reload — match by
                // entry key; fresh rows adopt the persisted state.
                let mut merged = Vec::with_capacity(entries.len());
                let prev: std::collections::HashMap<String, bool> = self
                    .entries
                    .iter()
                    .map(|e| (rpcs3_patch::entry_key(e), e.enabled))
                    .collect();
                for mut e in entries {
                    if let Some(was) = prev.get(&rpcs3_patch::entry_key(&e)) {
                        e.enabled = *was;
                    }
                    merged.push(e);
                }
                self.entries = merged;
                self.status = format!("Loaded {} patch row(s).", self.entries.len());
            }
            Err(e) => {
                self.entries.clear();
                self.status = e;
            }
        }
    }

    fn save(&mut self) -> bool {
        let Some(root) = &self.root else {
            self.status = "No RPCS3 emulator directory.".into();
            return false;
        };
        match rpcs3_patch::save_toggles(root, &self.entries) {
            Ok(()) => {
                self.dirty = false;
                self.status = "Patch settings saved.".into();
                true
            }
            Err(e) => {
                self.status = format!("Failed to save patches: {e}");
                false
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, content: Rect, s: f32) {
        if let Some(rx) = &self.rx {
            if let Ok(load) = rx.try_recv() {
                self.rx = None;
                self.title_id = load.title_id.unwrap_or_default();
                self.app_version = load.app_version.unwrap_or_default();
                match load.result {
                    Ok(entries) => {
                        self.entries = entries;
                        self.status = format!(
                            "Loaded {} patch row(s) for {}.",
                            self.entries.len(),
                            self.title_id
                        );
                    }
                    Err(e) => self.status = e,
                }
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
        // Patch download progress → reload the list when it lands.
        if let Some(dl) = &self.dl {
            let (stage, frac, done) = {
                let p = dl.lock().unwrap_or_else(|e| e.into_inner());
                (p.stage.clone(), p.frac, p.done.clone())
            };
            if let Some(res) = done {
                self.dl = None;
                match res {
                    Ok(msg) => {
                        self.status = msg;
                        self.reload();
                    }
                    Err(e) => self.status = format!("Patch download failed: {e}"),
                }
            } else {
                self.status = if frac > 0.0 {
                    format!("{stage} ({:.0}%)", frac * 100.0)
                } else {
                    stage
                };
                ui.ctx().request_repaint();
            }
        }

        let Some(mut editor) = Editor::begin(ui, content, s, "rpcs3_patches",
            Kind::Patches, self.shown, &mut self.open) else { return };
        editor.context(&self.header, &format!("RPCS3    /    Title ID {}    /    App version {}",
            patch_ui::known(&self.title_id), patch_ui::known(&self.app_version)));
        let body = editor.at(40., 96., 1020., 444.);
        self.dirty |= patch_ui::patches(&mut editor.ui, body, editor.k, &mut self.entries,
            self.rx.is_some(), &mut self.status, |e| {
                let mut sub = format!("{}  /  v{}  /  patch {}", e.serial, e.app_version, e.patch_version);
                if !e.group.is_empty() { sub = format!("{}  /  {sub}", e.group); }
                if !e.author.is_empty() { sub.push_str(&format!("  /  {}", e.author)); }
                if !e.notes.is_empty() { sub.push('\n'); sub.push_str(&e.notes); }
                (&e.name, sub)
            }, |e| &mut e.enabled);
        let busy = self.dl.is_some() || self.rx.is_some();
        if editor.download(self.rx.is_none(), self.dl.is_some()) {
            if let Some(root) = self.root.clone() {
                self.dl = Some(rpcs3_patch::download(root));
            } else {
                self.status = "No RPCS3 emulator directory.".into();
            }
        }
        let ready = !busy && !self.entries.is_empty();
        if editor.footer(&self.status, 256., ready, &mut self.shown) && self.save() {
            self.shown = false;
        }
    }
}
