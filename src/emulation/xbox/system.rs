//! The original Xbox system-file panel. Keep all paths in user settings.
use crate::settings::{self, Emulation};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Vec2};
use std::path::{Path, PathBuf};

const LABEL: [&str; 4] = ["Flash BIOS", "MCPX ROM", "EEPROM", "Hard disk"];
const DEFAULT: [&str; 4] = [
    "bios/Complex_4627.bin",
    "mcpx/mcpx_1.0.bin",
    "eeprom.bin",
    "hdd/xbox_hdd.qcow2",
];
const DEFAULT_BOOT: bool = cfg!(all(windows, target_arch = "x86_64"));
pub const HEIGHT: f32 = 194.;
pub fn root() -> Option<PathBuf> {
    settings::data_root().map(|d| d.join("Emulators").join("XBOX").join("AruanBox"))
}
fn valid(i: usize, path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let n = meta.len();
    match i {
        0 => matches!(n, 262144 | 524288 | 1048576),
        1 => n == 512,
        2 => n == 256,
        _ => n >= 524288,
    }
}
fn resolve(cfg: &Emulation, i: usize) -> PathBuf {
    if !cfg.xbox_files[i].is_empty() {
        return PathBuf::from(&cfg.xbox_files[i]);
    }
    let Some(root) = root() else {
        return PathBuf::new();
    };
    let path = root.join(DEFAULT[i]);
    if path.exists() || i == 2 {
        return path;
    }
    let Some(dir) = path.parent() else {
        return path;
    };
    // A single size-compatible alternative is safe to select. Never pick
    // arbitrarily between multiple firmware revisions or disks.
    let mut candidates = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            (if i == 3 {
                ["qcow2", "img", "raw"].contains(&ext.as_str())
            } else {
                ext == "bin" || ext == "rom"
            }) && valid(i, p)
        });
    if let Some(p) = candidates.next()
        && candidates.next().is_none()
    {
        return p;
    }
    path
}
pub fn disk(cfg: &Emulation) -> Result<Option<PathBuf>, String> {
    let p = resolve(cfg, 3);
    if valid(3, &p) {
        Ok(Some(p))
    } else if cfg.xbox_files[3].is_empty() {
        Ok(None)
    } else {
        Err("Check the Xbox hard disk in Emulation settings.".into())
    }
}
pub enum Startup {
    Direct(Option<PathBuf>),
    Firmware(aruanbox::firmware::Files),
}

pub fn startup(cfg: &Emulation, game: &Path) -> Result<Startup, String> {
    if game
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xbe"))
        || !cfg.xbox_system_boot.unwrap_or(DEFAULT_BOOT)
    {
        return disk(cfg).map(Startup::Direct);
    }
    let files = std::array::from_fn(|i| resolve(cfg, i));
    for (i, p) in files.iter().enumerate() {
        if !valid(i, p) {
            return Err(format!(
                "Select a valid {} in Xbox handler settings.",
                LABEL[i]
            ));
        }
    }
    let [flash, mcpx, eeprom, disk] = files;
    Ok(Startup::Firmware(aruanbox::firmware::Files {
        flash,
        mcpx,
        eeprom,
        disk,
        // The next start of a game finds its shaders here.
        shaders: root().map(|r| r.join("Shaders")),
        // What games write to the hard disk. The disk image never changes.
        saves: root().map(|r| r.join("Saves")),
    }))
}

pub fn panel(ui: &mut egui::Ui, cfg: &mut Emulation, rect: Rect, s: f32, t: f32) -> bool {
    let mut changed = false;
    let mut sub = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    sub.set_opacity(t);
    let ui = &mut sub;
    let x = rect.left();
    let right = rect.right();
    let font = FontId::proportional(14. * s);
    let y = rect.top();
    let mut check = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(
        rect.min,
        Vec2::new(rect.width(), 27. * s),
    )));
    let files: [_; 4] = std::array::from_fn(|i| {
        let p = resolve(cfg, i);
        let ok = valid(i, &p);
        (p, ok)
    });
    let mut use_files = cfg.xbox_system_boot.unwrap_or(DEFAULT_BOOT);
    if check.checkbox(&mut use_files, "Start AruanBox discs from Xbox firmware (experimental)")
        .on_hover_text("Requires Windows x64 with Windows Hypervisor Platform. Uses your system files. The hard disk image never changes, saved games of each disc are kept in the Saves folder of AruanBox. Disable for direct disc loading. Standalone XBE files always start directly.")
        .changed()
    {
        cfg.xbox_system_boot = Some(use_files);
        changed = true;
    }
    for (i, (p, ok)) in files.into_iter().enumerate() {
        let cy = y + (48. + 39. * i as f32) * s;
        let status = if ok {
            Color32::from_rgb(99, 205, 158)
        } else {
            Color32::from_rgb(249, 164, 92)
        };
        ui.painter()
            .circle_filled(Pos2::new(x + 5. * s, cy), 3.5 * s, status);
        ui.painter().text(
            Pos2::new(x + 17. * s, cy),
            Align2::LEFT_CENTER,
            LABEL[i],
            font.clone(),
            Color32::WHITE,
        );
        let left = x + 116. * s;
        let text = if !p.is_file() {
            "Missing".to_owned()
        } else if !ok {
            "Invalid size".to_owned()
        } else {
            p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        let name = crate::ellipsize(
            ui.painter(),
            &text,
            &font,
            (right - left - 176. * s).max(0.),
        );
        let label = Rect::from_min_max(
            Pos2::new(left, cy - 14. * s),
            Pos2::new((right - 174. * s).max(left), cy + 14. * s),
        );
        ui.painter()
            .with_clip_rect(label.intersect(ui.clip_rect()))
            .text(
                label.left_center(),
                Align2::LEFT_CENTER,
                name,
                font.clone(),
                if ok { Color32::LIGHT_GRAY } else { status },
            );
        ui.interact(
            label,
            ui.scope_id().with(("xbox-file", i)),
            egui::Sense::hover(),
        )
        .on_hover_text(p.display().to_string());
        ui.push_id(i, |ui| {
            let button = |ui: &mut egui::Ui, offset: f32, label: &str, enabled: bool| {
                crate::flat_button(
                    ui,
                    Pos2::new(right - offset * s, cy - 15. * s),
                    label,
                    s,
                    enabled,
                    Color32::from_gray(38),
                    Color32::WHITE,
                    t,
                )
                .0
            };
            if button(ui, 166., "Browse", true) {
                let mut dlg = rfd::FileDialog::new().set_title(format!("Xbox · {}", LABEL[i]));
                if let Some(dir) = p.parent().filter(|d| d.is_dir()) {
                    dlg = dlg.set_directory(dir)
                }
                let filter: &[&str] = if i == 3 {
                    &["qcow2", "img", "raw"]
                } else {
                    &["bin", "rom"]
                };
                if let Some(new) = dlg
                    .add_filter(LABEL[i], filter)
                    .add_filter("All files", &["*"])
                    .pick_file()
                {
                    if valid(i, &new) {
                        cfg.xbox_files[i] = new.to_string_lossy().into_owned();
                        changed = true
                    } else {
                        rfd::MessageDialog::new()
                            .set_title("Xbox system files")
                            .set_description(format!(
                                "Unexpected {} size. Your previous selection was kept.",
                                LABEL[i]
                            ))
                            .show();
                    }
                }
            }
            if button(ui, 76., "Reset", !cfg.xbox_files[i].is_empty()) {
                cfg.xbox_files[i].clear();
                changed = true
            }
        });
    }
    changed
}
