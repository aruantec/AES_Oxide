//! Xenia per-game overlays — ports of Lacrima's `XeniaPatchesOverlay`
//! and `XeniaCustomConfigOverlay`. Same chrome as `rom_editor`: dim
//! scrim, header, two-column panel, status + buttons footer.
//!
//! Patches: left = `*.patch.toml` files for the game's title id,
//! right = the `[[patch]]` toggles of the selected file. Save rewrites
//! `is_enabled` lines in place.
//!
//! Custom Config: left = schema sections, right = the section's
//! fields (bool toggle / choice combo / numeric / GPU adapter combo /
//! text) plus the GPU resolution-scale slider. Save diffs the current
//! values against the template into `custom_configs/<TITLEID>.json`;
//! Apply now additionally merges them into the active config TOML.

use eframe::egui::{self, CornerRadius, Rect, Stroke, UiBuilder};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use super::patch_ui::{self, Editor, Kind};
use crate::emulation::xenia_cfg as xc;
use crate::emulation::emu_dl;

const SUBTEXT: egui::Color32 = egui::Color32::from_rgb(0xD8, 0xD8, 0xD8);

// ======================================================================
// Patches overlay
// ======================================================================
struct PatchLoad {
    title_id: Option<String>,
    media_id: Option<String>,
    files: Vec<PathBuf>,
}

pub struct PatchesOverlay {
    open: bool,
    shown: bool,
    header: String,
    status: String,
    title_id: String,
    media_id: String,
    files: Vec<PathBuf>,
    sel: usize,
    doc_path: PathBuf,
    doc_text: String,
    entries: Vec<xc::PatchEntry>,
    dirty: bool,
    pending_switch: Option<usize>,
    rx: Option<mpsc::Receiver<PatchLoad>>,
    /// The resolved Xenia storage root (patches install target).
    root: Option<PathBuf>,
    /// In-flight "Download Patches" run (emu_dl).
    dl: Option<emu_dl::Shared>,
}

impl PatchesOverlay {
    pub fn new() -> Self {
        Self {
            open: false,
            shown: false,
            header: String::new(),
            status: String::new(),
            title_id: String::new(),
            media_id: String::new(),
            files: Vec::new(),
            sel: 0,
            doc_path: PathBuf::new(),
            doc_text: String::new(),
            entries: Vec::new(),
            dirty: false,
            pending_switch: None,
            rx: None,
            root: None,
            dl: None,
        }
    }

    pub(super) fn dismiss(&mut self) { self.shown = false; }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// `root` = resolved Xenia storage root (patches live under
    /// `<root>/patches`).
    pub fn open(&mut self, rom: &Path, title: &str, root: Option<PathBuf>) {
        *self = Self::new();
        self.open = true;
        self.shown = true;
        self.header = title.to_owned();
        self.status = "Detecting title ID and loading patches...".into();
        self.root = root.clone();
        let (tx, rx) = mpsc::channel();
        let rom = rom.to_path_buf();
        std::thread::spawn(move || {
            let (tid, mid) = xc::ids(&rom).map(|(a, b)| (Some(a), Some(b))).unwrap_or_default();
            let files = match (&root, &tid) {
                (Some(r), Some(t)) => xc::find_patch_files(r, t),
                _ => Vec::new(),
            };
            let _ = tx.send(PatchLoad {
                title_id: tid,
                media_id: mid,
                files,
            });
        });
        self.rx = Some(rx);
    }

    fn load_file(&mut self, i: usize) {
        self.entries.clear();
        self.doc_text.clear();
        self.dirty = false;
        let Some(p) = self.files.get(i) else { return };
        self.doc_path = p.clone();
        match std::fs::read_to_string(p) {
            Ok(text) => {
                self.entries = xc::parse_patch_entries(&text);
                self.doc_text = text;
                self.status = if self.entries.is_empty() {
                    "Selected file has no patch blocks.".into()
                } else {
                    format!("Loaded {} patch option(s).", self.entries.len())
                };
            }
            Err(e) => self.status = format!("Failed to load patch file: {e}"),
        }
        self.sel = i;
    }

    fn save(&mut self) -> bool {
        if self.doc_path.as_os_str().is_empty() {
            self.status = "Select a patch file before saving.".into();
            return false;
        }
        let updated = xc::rewrite_patch_doc(&self.doc_text, &self.entries);
        match std::fs::write(&self.doc_path, &updated) {
            Ok(()) => {
                self.doc_text = updated;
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
        // Async load result.
        if let Some(rx) = &self.rx {
            if let Ok(load) = rx.try_recv() {
                self.rx = None;
                self.title_id = load.title_id.clone().unwrap_or_default();
                self.media_id = load.media_id.clone().unwrap_or_default();
                self.files = load.files;
                if self.title_id.is_empty() {
                    self.status =
                        "Unable to detect Xbox 360 Title ID for the selected game.".into();
                } else {
                    self.status = if self.files.is_empty() {
                        format!("No patch files found for title ID {}.", self.title_id)
                    } else {
                        format!(
                            "Loaded {} patch file(s) for title ID {}.",
                            self.files.len(),
                            self.title_id
                        )
                    };
                    self.load_file(0);
                }
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
            }
        }

        // Patch-download progress — while running, the status line
        // reports the stage; on completion the file list reloads.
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
                        if let (Some(root), tid) = (&self.root, &self.title_id) {
                            if !tid.is_empty() {
                                self.files = xc::find_patch_files(root, tid);
                                if !self.files.is_empty() {
                                    self.load_file(0);
                                }
                            }
                        }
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

        let Some(mut editor) = Editor::begin(ui, content, s, "xenia_patches",
            Kind::Patches, self.shown, &mut self.open) else { return };
        editor.context(&self.header, &format!("Xenia    /    Title ID {}    /    Media ID {}",
            patch_ui::known(&self.title_id), patch_ui::known(&self.media_id)));

        let (left, _) = editor.columns(if self.pending_switch.is_some() { 56. } else { 0. });
        let names = self.files.iter().map(|f| f.file_stem().and_then(|n| n.to_str())
            .unwrap_or("patch").trim_end_matches(".patch").to_owned());
        if let Some(i) = patch_ui::sidebar(&mut editor.ui, left, editor.k, "Patch Files", names, self.sel) {
            if i == self.sel { self.pending_switch = None; }
            else if self.dirty { self.pending_switch = Some(i); }
            else { self.load_file(i); }
        }
        let mut right = editor.at(326., 96., 742., 444.);
        if let Some(next) = self.pending_switch {
            right.max.y -= 56. * editor.k;
            editor.ui.painter().text(editor.at(326.,494.,398.,44.).left_center(),
                egui::Align2::LEFT_CENTER, "Save changes before switching files?",
                egui::FontId::proportional(18. * editor.k), SUBTEXT);
            let skip = patch_ui::button(&editor.ui, editor.at(736.,494.,128.,44.), editor.k, "Skip", true);
            let save = patch_ui::button(&editor.ui, editor.at(878.,494.,190.,44.), editor.k, "Save and switch", true);
            if skip || (save && self.save()) {
                self.pending_switch = None;
                self.load_file(next);
            }
        }
        self.dirty |= patch_ui::patches(&mut editor.ui, right, editor.k, &mut self.entries,
            self.rx.is_some(), &mut self.status, |e| (&e.name, e.desc.clone()), |e| &mut e.enabled);
        let busy = self.dl.is_some() || self.rx.is_some();
        if editor.download(self.root.is_some() && self.rx.is_none(), self.dl.is_some()) {
            self.dl = Some(emu_dl::download_patches(self.root.clone().unwrap_or_default()));
        }
        let ready = !busy && !self.entries.is_empty();
        if editor.footer(&self.status, 256., ready, &mut self.shown) && self.save() {
            self.shown = false;
        }
    }
}

// ======================================================================
// Custom-config overlay
// ======================================================================
struct CfgLoad {
    title_id: Option<String>,
    json_path: Option<PathBuf>,
    json_exists: bool,
    template: BTreeMap<String, String>,
    merged: BTreeMap<String, String>,
    gpus: Vec<(i64, String)>,
}

struct FieldState {
    def: &'static xc::Field,
    val: String,
}

pub struct ConfigOverlay {
    open: bool,
    shown: bool,
    header: String,
    status: String,
    title_id: String,
    root: Option<PathBuf>,
    json_path: PathBuf,
    template: BTreeMap<String, String>,
    fields: Vec<FieldState>,
    draw_scale: i64,
    gpus: Vec<(i64, String)>,
    sel_section: usize,
    dirty: bool,
    rx: Option<mpsc::Receiver<CfgLoad>>,
}

impl ConfigOverlay {
    pub fn new() -> Self {
        Self {
            open: false,
            shown: false,
            header: String::new(),
            status: String::new(),
            title_id: String::new(),
            root: None,
            json_path: PathBuf::new(),
            template: BTreeMap::new(),
            fields: Vec::new(),
            draw_scale: 1,
            gpus: vec![(-1, "Auto Select".into())],
            sel_section: 0,
            dirty: false,
            rx: None,
        }
    }

    pub(super) fn dismiss(&mut self) { self.shown = false; }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self, rom: &Path, title: &str, root: Option<PathBuf>) {
        *self = Self::new();
        self.open = true;
        self.shown = true;
        self.header = title.to_owned();
        self.status = "Detecting Xbox 360 Title ID and loading config...".into();
        self.root = root;
        let (tx, rx) = mpsc::channel();
        let rom = rom.to_path_buf();
        let root = self.root.clone();
        std::thread::spawn(move || {
            let Some(root) = root else {
                let _ = tx.send(CfgLoad {
                    title_id: None,
                    json_path: None,
                    json_exists: false,
                    template: BTreeMap::new(),
                    merged: BTreeMap::new(),
                    gpus: xc::gpu_adapters(),
                });
                return;
            };
            xc::ensure_template(&root);
            let tid = xc::title_id(&rom);
            let (json_path, json_exists, merged) = match &tid {
                Some(t) => {
                    let p = xc::json_config_path(&root, t);
                    let doc = xc::load_overrides(&root, t);
                    (Some(p.clone()), p.is_file(), xc::merged_values(&root, &doc))
                }
                None => (None, false, BTreeMap::new()),
            };
            let template = xc::merged_values(&root, &xc::OverridesDoc::default());
            let _ = tx.send(CfgLoad {
                title_id: tid,
                json_path,
                json_exists,
                template,
                merged,
                gpus: xc::gpu_adapters(),
            });
        });
        self.rx = Some(rx);
    }

    /// Current field values as a `Section.key` map (draw scale folded
    /// into both keys — ApplyDrawResolutionScaleToValues).
    fn current_values(&self) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for fs in &self.fields {
            out.insert(format!("{}.{}", fs.def.section, fs.def.key), fs.val.clone());
        }
        let v = self.draw_scale.to_string();
        out.insert(format!("GPU.{}", xc::SCALE_X), v.clone());
        out.insert(format!("GPU.{}", xc::SCALE_Y), v);
        out
    }

    fn save_core(&mut self) -> bool {
        let (Some(root), tid) = (self.root.clone(), self.title_id.clone()) else {
            return false;
        };
        if tid.is_empty() {
            return false;
        }
        let doc = xc::build_overrides(&self.current_values(), &self.template);
        match xc::save_overrides(&root, &tid, &doc) {
            Ok(()) => {
                let n: usize = doc.map.values().map(|s| s.len()).sum();
                self.status = if n == 0 {
                    format!("Saved empty override file for {tid} (matches defaults).")
                } else {
                    format!("Saved {n} override(s) for {tid}.")
                };
                self.dirty = false;
                true
            }
            Err(e) => {
                self.status = format!("Failed to save config: {e}");
                false
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, content: Rect, s: f32) {
        if let Some(rx) = &self.rx {
            if let Ok(load) = rx.try_recv() {
                self.rx = None;
                self.gpus = load.gpus;
                self.template = load.template;
                match (load.title_id, load.json_path) {
                    (Some(tid), Some(jp)) => {
                        self.title_id = tid.clone();
                        self.json_path = jp;
                        self.fields = xc::FIELDS
                            .iter()
                            .map(|def| FieldState {
                                def,
                                val: load
                                    .merged
                                    .get(&format!("{}.{}", def.section, def.key))
                                    .cloned()
                                    .unwrap_or_default(),
                            })
                            .collect();
                        self.draw_scale = load
                            .merged
                            .get(&format!("GPU.{}", xc::SCALE_X))
                            .or_else(|| load.merged.get(&format!("GPU.{}", xc::SCALE_Y)))
                            .and_then(|v| v.parse::<i64>().ok())
                            .unwrap_or(1)
                            .clamp(1, 7);
                        self.status = if load.json_exists {
                            format!("Loaded per-game overrides for {tid}.")
                        } else {
                            format!("No custom config for {tid}. Template defaults are shown.")
                        };
                    }
                    _ => {
                        self.status = if self.root.is_none() {
                            "No Xenia install found — set a path or use Download.".into()
                        } else {
                            "Unable to detect Xbox 360 Title ID for the selected game.".into()
                        };
                    }
                }
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
            }
        }

        let Some(mut editor) = Editor::begin(ui, content, s, "xenia_cfg",
            Kind::Config, self.shown, &mut self.open) else { return };
        editor.context(&self.header, &format!("Xenia    /    Title ID {}    /    {}",
            patch_ui::known(&self.title_id), self.json_path.display()));
        let (left, right) = editor.columns(0.);
        let sections = xc::section_headers();
        self.sel_section = self.sel_section.min(sections.len().saturating_sub(1));
        if let Some(i) = patch_ui::sidebar(&mut editor.ui, left, editor.k, "Sections",
            sections.iter().map(|name| name.to_string()), self.sel_section) {
            self.sel_section = i;
        }
        let section = sections.get(self.sel_section).copied().unwrap_or("");
        self.panel(&mut editor.ui, right, editor.k, section);
        let ready = self.rx.is_none() && self.root.is_some() && !self.title_id.is_empty();
        if editor.tool(32., 182., "Restore defaults", ready) {
            for fs in &mut self.fields {
                let comp = format!("{}.{}", fs.def.section, fs.def.key);
                fs.val = self.template.get(&comp).cloned().unwrap_or_default();
            }
            self.draw_scale = self.template.get(&format!("GPU.{}", xc::SCALE_X))
                .and_then(|v| v.parse::<i64>().ok()).unwrap_or(1).clamp(1, 7);
            self.dirty = true;
            self.status = "Restored template defaults in the editor.".into();
        }
        if editor.tool(226., 138., "Apply now", ready) && self.save_core() {
            if let Some(root) = &self.root {
                xc::prepare_for_launch(root, Some(&self.title_id));
                self.status = format!("Applied config to {}.", xc::ACTIVE_CONFIG);
            }
        }
        if editor.footer(&self.status, 382., ready, &mut self.shown) && self.save_core() {
            self.shown = false;
        }
    }

    fn panel(&mut self, ui: &mut egui::Ui, right: Rect, s: f32, sel_name: &str) {
        let gpus = self.gpus.clone();
        let mut dirty = false;
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(right)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                ui.set_clip_rect(right.intersect(ui.clip_rect()));
                ui.label(
                    egui::RichText::new(if sel_name.is_empty() { "Options" } else { sel_name })
                        .size(22.0 * s)
                        .strong()
                        .color(egui::Color32::WHITE),
                );
                ui.add_space(8.0 * s);
                egui::ScrollArea::vertical()
                    .id_salt(("xenia_cfg_fields", sel_name))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let w = (ui.available_width() - 8.0 * s).max(200.0 * s).min(980.0 * s);
                        // GPU section gets the resolution-scale row.
                        if sel_name.eq_ignore_ascii_case("GPU") {
                            self.resolution_scale_row(ui, w, s);
                        }
                        for i in 0..self.fields.len() {
                            if !self.fields[i].def.section.eq_ignore_ascii_case(sel_name) {
                                continue;
                            }
                            if self.field_row(ui, i, w, &gpus, s) {
                                dirty = true;
                            }
                        }
                    });
            },
        );
        if dirty {
            self.dirty = true;
        }
    }

    /// Lacrima's "Resolution scale" row — PillProgressSlider 1–7x.
    fn resolution_scale_row(&mut self, ui: &mut egui::Ui, w: f32, s: f32) {
        let label_w = 280.0 * s;
        let (row, resp) =
            ui.allocate_exact_size(egui::vec2(w, 50.0 * s), egui::Sense::hover());
        resp.on_hover_text("Internal render resolution multiplier (applies to X and Y).");
        ui.painter().text(
            egui::pos2(row.min.x + label_w, row.center().y),
            egui::Align2::RIGHT_CENTER,
            "Resolution scale",
            egui::FontId::proportional(18.0 * s),
            egui::Color32::WHITE,
        );
        let ctrl = Rect::from_min_max(
            egui::pos2(row.min.x + label_w + 12.0 * s, row.min.y + 6.0 * s),
            egui::pos2(row.max.x, row.max.y - 6.0 * s),
        );
        let mut v = self.draw_scale;
        let slider = egui::Slider::new(&mut v, 1..=7).suffix("x");
        let mut child = ui.new_child(UiBuilder::new().max_rect(ctrl));
        child.add_sized(ctrl.size(), slider);
        if v != self.draw_scale {
            self.draw_scale = v;
            self.dirty = true;
        }
    }

    /// One field row — label col (280) + control. Returns true on edit.
    fn field_row(
        &mut self,
        ui: &mut egui::Ui,
        i: usize,
        w: f32,
        gpus: &[(i64, String)],
        s: f32,
    ) -> bool {
        let label_w = 280.0 * s;
        let (row, resp) =
            ui.allocate_exact_size(egui::vec2(w, 50.0 * s), egui::Sense::hover());
        if !self.fields[i].def.desc.is_empty() {
            resp.clone().on_hover_text(self.fields[i].def.desc);
        }
        ui.painter().text(
            egui::pos2(row.min.x + label_w, row.center().y),
            egui::Align2::RIGHT_CENTER,
            self.fields[i].def.label,
            egui::FontId::proportional(18.0 * s),
            egui::Color32::WHITE,
        );
        let ctrl = Rect::from_min_max(
            egui::pos2(row.min.x + label_w + 12.0 * s, row.min.y + 4.0 * s),
            egui::pos2(row.min.x + label_w + 12.0 * s + (w - label_w - 12.0 * s).min(420.0 * s), row.max.y - 4.0 * s),
        );
        let fs = &mut self.fields[i];
        let mut changed = false;
        // `new_child`, not `scope_builder` — a scope claims its
        // min_rect on the parent cursor and painter-only controls
        // (the toggle) would rewind it, collapsing the next row.
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(("field", i))
                .max_rect(ctrl)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        {
            let ui = &mut child;
            match &fs.def.kind {
                xc::Kind::Bool => {
                    let mut v = fs.val.eq_ignore_ascii_case("true");
                    let tr = Rect::from_center_size(
                        egui::pos2(ctrl.min.x + 26.0 * s, ctrl.center().y),
                        egui::vec2(48.0 * s, 24.0 * s),
                    );
                    if patch_ui::switch(ui, tr, s, &mut v) {
                        fs.val = v.to_string();
                        changed = true;
                    }
                }
                xc::Kind::Int(lo, hi) => {
                    let mut v = fs.val.trim().parse::<i64>().unwrap_or(0);
                    let r = ui.add_sized(
                        egui::vec2(ctrl.width(), ctrl.height()),
                        egui::DragValue::new(&mut v).range(*lo..=*hi),
                    );
                    if r.changed() {
                        fs.val = v.to_string();
                        changed = true;
                    }
                }
                xc::Kind::Float(lo, hi) => {
                    let mut v = fs.val.trim().parse::<f64>().unwrap_or(0.0);
                    let r = ui.add_sized(
                        egui::vec2(ctrl.width(), ctrl.height()),
                        egui::DragValue::new(&mut v).range(*lo..=*hi).speed(0.01),
                    );
                    if r.changed() {
                        fs.val = format!("{v}");
                        changed = true;
                    }
                }
                xc::Kind::Choice(labels, values) => {
                    let cur = values
                        .iter()
                        .position(|v| v.eq_ignore_ascii_case(fs.val.trim()))
                        .unwrap_or(0);
                    let mut sel = cur;
                    super::ice_combo(ui, ctrl, s, "choice", labels.get(cur).copied().unwrap_or(""), |ui| {
                            for (j, l) in labels.iter().enumerate() {
                                ui.selectable_value(&mut sel, j, *l);
                            }
                        });
                    if sel != cur {
                        fs.val = values.get(sel).copied().unwrap_or("").to_string();
                        changed = true;
                    }
                }
                xc::Kind::Gpu => {
                    let cur_id = fs.val.trim().parse::<i64>().unwrap_or(-1);
                    let cur = gpus.iter().position(|(id, _)| *id == cur_id).unwrap_or(0);
                    let mut sel = cur;
                    let cur_label = gpus.get(cur).map(|(_, l)| l.clone()).unwrap_or_default();
                    super::ice_combo(ui, ctrl, s, "gpu", &cur_label, |ui| {
                            for (j, (_, l)) in gpus.iter().enumerate() {
                                ui.selectable_value(&mut sel, j, l);
                            }
                        });
                    if sel != cur {
                        fs.val = gpus.get(sel).map(|(id, _)| id.to_string()).unwrap_or_default();
                        changed = true;
                    }
                }
            }
        }
        changed
    }
}

// ======================================================================
// Profile prompt — shown when the X360 section has no Xenia profile.
// A centered textbox that creates the profile on disk; the launcher
// then auto-signs it in via --logged_profile_slot_0_xuid so Xenia's
// NoProfileDialog never appears (it can't be clicked through the
// hidden capture window).
// ======================================================================
pub struct ProfilePrompt {
    text: String,
    open: bool,
    shown: bool,
    want_focus: bool,
    /// Set by open() once the fade-out finishes — Some(submitted
    /// gamertag) on Enter/Create, None on Esc dismissal.
    result: Option<Option<String>>,
}

impl ProfilePrompt {
    pub fn new() -> Self {
        Self {
            text: String::new(),
            open: false,
            shown: false,
            want_focus: false,
            result: None,
        }
    }

    pub fn open(&mut self, ctx: &egui::Context) {
        self.text.clear();
        self.open = true;
        self.shown = true;
        self.want_focus = true;
        self.result = None;
        ctx.animate_bool(egui::Id::unique("xenia-profile-fade"), false);
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Paint + input. Returns the submit outcome exactly once, after
    /// the dismiss fade completes: Some(name) to create the profile,
    /// Some("") on cancel.
    pub fn ui(&mut self, ui: &mut egui::Ui, content: Rect, s: f32) -> Option<Option<String>> {
        if !self.open {
            return None;
        }
        let ctx = ui.ctx().clone();
        let fade = ctx.animate_bool_with_time_and_easing(
            egui::Id::unique("xenia-profile-fade"),
            self.shown,
            0.35,
            egui::emath::easing::cubic_out,
        );
        if fade <= 0.001 && !self.shown {
            self.open = false;
            return self.result.take();
        }
        ctx.request_repaint();

        // Scrim — swallows the item area, does not dismiss on click.
        let painter = ui.painter().clone();
        painter.rect_filled(
            content,
            CornerRadius::ZERO,
            egui::Color32::from_black_alpha(230).gamma_multiply(fade),
        );
        let _ = ui.interact(content, ui.scope_id().with("xenia-profile-scrim"), egui::Sense::click());

        let valid = crate::emulation::xenia_profile::is_valid_gamertag(self.text.trim());
        let mut submit = false;
        let mut cancel = false;

        // Centered column: title, subtitle, pill textbox, hint.
        let box_w = 450.0 * s;
        let box_h = 45.0 * s;
        let title_h = 34.0 * s;
        let sub_h = 22.0 * s;
        let hint_h = 18.0 * s;
        let gap = 14.0 * s;
        let total_h = title_h + sub_h + gap + box_h + hint_h;
        let cx = content.center().x;
        let mut cy = content.center().y - total_h * 0.5;

        painter.text(
            egui::Pos2::new(cx, cy + title_h * 0.5),
            egui::Align2::CENTER_CENTER,
            "Create Xenia Profile",
            egui::FontId::proportional(26.0 * s),
            egui::Color32::WHITE.gamma_multiply(0.92 * fade),
        );
        cy += title_h;
        painter.text(
            egui::Pos2::new(cx, cy + sub_h * 0.5),
            egui::Align2::CENTER_CENTER,
            "No Xbox 360 profile found — pick a gamertag and Xenia will sign in automatically.",
            egui::FontId::proportional(13.0 * s),
            SUBTEXT.gamma_multiply(0.85 * fade),
        );
        cy += sub_h + gap;

        let box_rect = Rect::from_center_size(
            egui::Pos2::new(cx, cy + box_h * 0.5),
            egui::vec2(box_w, box_h),
        );
        painter.rect_filled(
            box_rect,
            box_h * 0.5,
            egui::Color32::from_black_alpha(204).gamma_multiply(fade),
        );
        painter.rect_stroke(
            box_rect,
            box_h * 0.5,
            Stroke::new(
                1.5 * s,
                egui::Color32::from_white_alpha(68).gamma_multiply(fade),
            ),
            egui::StrokeKind::Inside,
        );

        let text_rect = Rect::from_min_max(
            egui::Pos2::new(box_rect.min.x + 24.0 * s, box_rect.min.y + 2.0 * s),
            egui::Pos2::new(box_rect.max.x - 16.0 * s, box_rect.max.y - 2.0 * s),
        );
        let mut tui = ui.new_child(
            UiBuilder::new()
                .max_rect(text_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        tui.visuals_mut().override_text_color =
            Some(egui::Color32::WHITE.gamma_multiply(0.92 * fade));
        tui.visuals_mut().widgets.inactive.bg_stroke = Stroke::NONE;
        tui.visuals_mut().widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
        tui.visuals_mut().widgets.hovered.weak_bg_fill = egui::Color32::TRANSPARENT;
        tui.visuals_mut().widgets.active.weak_bg_fill = egui::Color32::TRANSPARENT;
        let resp = tui.add(
            egui::TextEdit::singleline(&mut self.text)
                .hint_text("Enter gamertag (1-15 chars, letters and digits)")
                .font(egui::FontId::proportional(16.0 * s))
                .text_color(egui::Color32::WHITE.gamma_multiply(0.92 * fade))
                .desired_width(text_rect.width() - 4.0 * s)
                .frame(egui::Frame::NONE),
        );
        if self.want_focus {
            resp.request_focus();
            self.want_focus = false;
        }
        cy += box_h;
        if !self.text.is_empty() && !valid {
            painter.text(
                egui::Pos2::new(cx, cy + hint_h * 0.5),
                egui::Align2::CENTER_CENTER,
                "Start with a letter — letters, digits and single spaces only",
                egui::FontId::proportional(11.5 * s),
                egui::Color32::from_rgb(0xE0, 0x80, 0x80).gamma_multiply(0.9 * fade),
            );
        }

        // Enter submits when valid; Esc cancels. Both are CONSUMED —
        // this ui() runs before the global Esc/Enter chain in main.rs
        // and neither may leak through (Esc would otherwise navigate
        // back / close a running session).
        ctx.input_mut(|i| {
            if i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                cancel = true;
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::Enter) {
                submit = valid;
                cancel = !valid; // Enter on an empty/invalid box = cancel
            }
        });
        if resp.lost_focus() && valid && self.shown {
            // The singleline TextEdit surrenders focus on Enter — that
            // path submits too (consume_key above already ran first in
            // the same frame, so this only catches IME-style commits).
            submit = true;
        }
        if submit || cancel {
            self.shown = false;
            self.result = Some(if submit {
                Some(self.text.trim().to_string())
            } else {
                None
            });
        }
        None
    }
}
