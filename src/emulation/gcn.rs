//! AruanGCX runs in-process on its own thread. The core is linked into AES.
use super::{
    n3ds::catching_up,
    psx, wgc, xenia,
};
use crate::settings::{GcnIpl, RenderOpts};
use aruangcx::{Deinterlace, GameCube, Pad, PresentOpts};
use eframe::egui;
#[path = "gcn_saves.rs"]
mod saves;
#[path = "gcn_screens.rs"]
mod screens;
#[path = "gcn_wiiu.rs"]
mod wiiu;
use super::gpu_scale::{self, GpuScale};
pub(super) use super::gpu_scale::choices as scale_choices;
#[cfg(all(test, windows))]
pub(super) use {display::read as read_texture, wiiu::ui_device};
pub(super) use screens::Screens;
#[cfg(windows)]
#[path = "gcn_display.rs"]
mod display;
#[cfg(all(test, windows))]
#[path = "gcn_replay.rs"]
mod replay;
#[cfg(windows)]
pub(super) use display::{ChipClock, Display, PipelineFile, VideoMemory};
#[cfg(not(windows))]
struct Display;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

// This path also goes straight to the platform's file manager.
fn bios_folder(root: &Path) -> PathBuf {
    root.join("Emulators").join("GCN").join("AruanGCX").join("bios")
}

const IPL_BYTES: u64 = 2 << 20;
const REGIONS: [GcnIpl; 3] = [GcnIpl::Eur, GcnIpl::Jap, GcnIpl::Usa];

impl GcnIpl {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Builtin => "AES GCX (built-in)",
            Self::Auto => "Auto (disc region)",
            Self::Eur => "EUR",
            Self::Jap => "JAP",
            Self::Usa => "USA",
        }
    }

    fn resolve(self, code: u8) -> Option<Self> {
        if self != Self::Auto { return Some(self); }
        match code {
            b'E' => Some(Self::Usa),
            b'J' => Some(Self::Jap),
            b'P' | b'D' | b'F' | b'I' | b'S' | b'Y' | b'U' | b'X' => Some(Self::Eur),
            _ => None,
        }
    }

    fn path(self, root: &Path) -> PathBuf {
        bios_folder(root).join(self.label()).join("IPL.bin")
    }
}

fn installed(root: &Path, region: GcnIpl) -> bool {
    region.path(root).metadata().is_ok_and(|m| m.is_file() && m.len() == IPL_BYTES)
}

pub(super) fn installed_ipls() -> impl Iterator<Item = GcnIpl> {
    let root = bios_root();
    REGIONS.into_iter().filter(move |r| root.as_ref().is_some_and(|p| installed(p, *r)))
}

fn bios_root() -> Option<PathBuf> {
    #[cfg(test)]
    return std::env::var_os("AES_GCN_TEST_ROOT").map(PathBuf::from);
    #[cfg(not(test))]
    crate::settings::data_root()
}

/// The startup firmware a launch uses, as AruanPSX picks its BIOS: an
/// installed regional dump for a regional or Auto choice, otherwise the
/// built-in AES GCX image (also when that dump is missing or the disc has
/// no known region).
fn startup_image(root: Option<&Path>, choice: GcnIpl, code: u8) -> (GcnIpl, Result<Vec<u8>, String>) {
    use std::io::Read;
    match (choice.resolve(code), root) {
        (Some(region), Some(root)) if region != GcnIpl::Builtin && installed(root, region) => {
            let image = std::fs::File::open(region.path(root))
                .map_err(|e| format!("Cannot open {}/IPL.bin ({e})", region.label()))
                .and_then(|file| {
                    let mut image = Vec::new();
                    file.take(IPL_BYTES + 1).read_to_end(&mut image).map_err(|e| e.to_string())?;
                    Ok(image)
                });
            (region, image)
        }
        _ => (GcnIpl::Builtin, Ok(aruanbx::gcx::IMAGE.to_vec())),
    }
}

fn create_bios_folders(root: &Path) -> std::io::Result<PathBuf> {
    let dir = bios_folder(root);
    for region in REGIONS {
        std::fs::create_dir_all(dir.join(region.label()))?;
    }
    Ok(dir)
}

pub(super) fn bios_dir() -> std::io::Result<PathBuf> {
    let root = bios_root()
        .ok_or_else(|| std::io::Error::other("AES data folder is unavailable"))?;
    create_bios_folders(&root)
}

#[derive(Default)]
struct Shared {
    wii: bool,
    wii_u: bool,
    ipl: Option<GcnIpl>,
    /// Wii common key candidates for retail discs (typed text or key file
    /// bytes). Handed to the core at load and never logged.
    wii_key: Vec<u8>,
    /// Folder with the Mii data of the owner's Wii U.
    mii: Option<PathBuf>,
    #[cfg(all(test, windows))]
    replay: Mutex<Option<replay::Replay>>,
    #[cfg(all(test, windows))]
    deliveries: Arc<Mutex<Vec<(Instant, Instant, u64)>>>,
    frames: Arc<Mutex<wgc::FrameSlot>>,
    texture: Arc<Mutex<Option<Arc<wgpu::Texture>>>>,
    render: Arc<wgc::RenderShared>,
    gpu: Arc<wgc::GpuState>,
    slot: AtomicU32,
    request: Mutex<Option<psx::StateReq>>,
    notice: Mutex<Option<String>>,
    dump: AtomicBool,
    hardware: AtomicBool,
    options: Mutex<(u8, PresentOpts)>,
    active: AtomicU32,
    input: Mutex<Pad>,
    /// Clicks of the left (1) and right (2) stick of a Wii U GamePad.
    clicks: AtomicU32,
    /// The Wii U title cannot be played without a GamePad.
    needs_gamepad: AtomicBool,
    /// Layout of the screens of a Wii U.
    screens: Mutex<Screens>,
    /// The touch screen in the picture that is visible now.
    touch: Mutex<screens::Touch>,
    /// Place in the picture the mouse points the Wii Remote at, or where it touches the
    /// GamePad of a Wii U.
    pointer: Mutex<Option<[f32; 2]>>,
    /// How the running Wii game wants its remote to be held.
    grip: Mutex<Grip>,
    turbo: AtomicBool,
    paused: AtomicBool,
    stop: AtomicBool,
    loaded: AtomicBool,
    error: Mutex<Option<String>>,
}

pub struct Session {
    pub game: PathBuf,
    pub gamepad: psx::Gamepad,
    shared: Arc<Shared>,
    worker: Option<std::thread::JoinHandle<()>>,
    mouse_armed: bool,
    /// Place in the picture that the left stick moves in menus made for pointing.
    glove: [f32; 2],
    /// The state of the small second screen of a Wii U, as for the 3DS.
    pub overlay: super::n3ds::overlay::Overlay,
    /// Whether that screen is visible, and how far its animation is, 0 to 1.
    inset: (bool, f32),
}
impl Session {
    pub fn quick_slot(&self) -> u8 {
        (self.shared.slot.load(Relaxed) as u8).clamp(1, psx::STATE_SLOTS)
    }
    pub fn set_quick_slot(&self, n: u8) {
        self.shared
            .slot
            .store(n.clamp(1, psx::STATE_SLOTS) as u32, Relaxed);
    }
    pub fn request_state(&self, req: psx::StateReq) {
        *self.shared.request.lock().unwrap() = Some(req);
    }
    pub fn take_state_msg(&self) -> Option<String> {
        self.shared.notice.lock().unwrap().take()
    }
    pub fn state_age(&self, n: u8) -> Option<Duration> {
        std::fs::metadata(psx::state_path(&self.game, n))
            .and_then(|m| m.modified())
            .ok()
            .map(|t| t.elapsed().unwrap_or_default())
    }
    pub fn request_dump(&self) {
        self.shared.dump.store(true, Relaxed);
    }

    // Called with the frame slot locked, so the sequence and texture agree.
    pub fn take_texture(&self) -> Option<Arc<wgpu::Texture>> {
        self.shared.texture.lock().unwrap().take()
    }
    pub fn start(game: &Path, ui: Option<wgpu::Device>, ipl: Option<GcnIpl>, wii: bool,
                 wii_key: Vec<u8>) -> Result<Self, String> {
        Self::start_inner(game, ui, Shared { ipl, wii, wii_key, ..Shared::default() })
    }
    /// `mii` is the setting for the folder with the Mii data of a console.
    pub fn start_wiiu(game: &Path, ui: Option<wgpu::Device>, keys: Vec<u8>, mii: &str) -> Result<Self, String> {
        let mii = mii_dir(mii);
        Self::start_inner(game, ui, Shared { wii_u: true, wii_key: keys, mii, ..Shared::default() })
    }
    fn start_inner(game: &Path, ui: Option<wgpu::Device>, settings: Shared) -> Result<Self, String> {
        let shared = Arc::new(settings);
        let state = shared.clone();
        let path = game.to_owned();
        let worker = std::thread::Builder::new()
            .name("aes-gcn".into())
            .spawn(move || {
                if let Err(e) = run(
                    &path,
                    &state,
                    std::env::var("AES_GCN_RENDERER").as_deref() != Ok("software"),
                    ui,
                ) {
                    *state.error.lock().unwrap() = Some(format!("AruanGCX: {e}"))
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            game: game.to_owned(),
            gamepad: psx::Gamepad::new(),
            worker: Some(worker),
            mouse_armed: false,
            overlay: Default::default(),
            inset: (false, 0.), glove: [0.5; 2],
            shared,
        })
    }
    pub fn frames(&self) -> &Arc<Mutex<wgc::FrameSlot>> {
        &self.shared.frames
    }
    pub fn gpu_state(&self) -> &Arc<wgc::GpuState> {
        &self.shared.gpu
    }
    pub fn render(&self) -> &Arc<wgc::RenderShared> {
        &self.shared.render
    }
    pub fn configure(&self, r: &RenderOpts) {
        *self.shared.options.lock().unwrap() = (
            r.gcn_upscale.min(8),
            PresentOpts {
                smooth: r.gcn_smooth,
                anti_alias: r.gcn_aa,
                sharpness: r.gcn_sharpness.min(3),
                remove_field_blur: r.gcn_deblur,
                deinterlace: match r.gcn_deinterlace {
                    1 => Deinterlace::Weave,
                    2 => Deinterlace::Bob,
                    3 => Deinterlace::Blend,
                    4 => Deinterlace::Adaptive,
                    _ => Deinterlace::Off,
                },
            },
        );
    }
    pub fn render_menu(&self, ui: &mut egui::Ui, r: &mut RenderOpts) -> bool {
        let mut changed = false;
        let auto = format!("Auto (now {}x)", self.active_upscale());
        ui.menu_button("Internal Resolution", |ui| {
            for &(v, label) in scale_choices(&super::upscale_choices_to_eight(&auto), self.highest_upscale()) {
                if ui.add_enabled(v <= 1 || self.gpu_active(),
                    egui::Button::selectable(r.gcn_upscale == v, label)).clicked() {
                    r.gcn_upscale = v;
                    changed = true;
                    ui.close();
                }
            }
        });
        if self.shared.wii_u { return changed; }
        ui.menu_button("GameCube Filters", |ui| {
            changed |= ui.checkbox(&mut r.gcn_smooth, "Smoothing").changed();
            changed |= ui.checkbox(&mut r.gcn_aa, "Anti-aliasing").changed();
            changed |= ui
                .checkbox(&mut r.gcn_deblur, "Remove Field Blur")
                .changed();
            changed |= ui
                .add(egui::Slider::new(&mut r.gcn_sharpness, 0..=3).text("Sharpness"))
                .changed();
            ui.menu_button("Deinterlacing", |ui| {
                for (i, label) in ["Off", "Weave", "Bob", "Blend", "Adaptive"]
                    .iter()
                    .enumerate()
                {
                    changed |= ui
                        .selectable_value(&mut r.gcn_deinterlace, i as u8, *label)
                        .changed();
                }
            });
        });
        if changed {
            self.configure(r);
        }
        changed
    }
    pub fn uses_pointer(&self) -> bool {
        self.shared.wii || self.shared.wii_u
    }
    pub fn wii_u(&self) -> bool {
        self.shared.wii_u
    }
    pub fn needs_gamepad(&self) -> bool {
        self.shared.needs_gamepad.load(Relaxed)
    }
    pub fn set_screens(&self, screens: Screens) {
        *self.shared.screens.lock().unwrap() = screens;
    }
    /// Whether the right stick of the gamepad or its key is pressed.
    pub fn r3(&self, ui: &egui::Ui) -> bool {
        let held = self.gamepad.dualshock_buttons();
        ui.input(|i| wiiu::stick_clicks(held, |key| i.focused && !i.modifiers.command && i.key_down(key))[1])
    }
    /// Lays out the screens of a Wii U after the settings. R3 enlarges the small one. Call it
    /// in each frame of the window with the time since the last one, true while it moves.
    pub fn arrange(&mut self, cfg: &crate::settings::Emulation, r3: bool, enabled: bool, dt: f32) -> bool {
        let mut screens = Screens::from_settings(cfg, self.needs_gamepad());
        self.inset.0 = screens.layout == super::retro_layout::Layout::Overlay;
        if !self.inset.0 && self.overlay.enlarged() {
            self.overlay.toggle();
        }
        self.overlay.gamepad(enabled && self.inset.0, if r3 { aruanps2::pad::BTN_R3 } else { 0 });
        let goal: f32 = if self.overlay.enlarged() { 1. } else { 0. };
        let step = dt / 0.2;
        self.inset.1 = if self.inset.0 { goal.clamp(self.inset.1 - step, self.inset.1 + step) } else { 0. };
        screens.large = crate::ease_in_out_cubic(self.inset.1);
        self.set_screens(screens);
        self.inset.0 && self.inset.1 != goal
    }
    /// Place that the game gets for the mouse at `p`: in the picture for a Wii Remote, on
    /// the touch screen for a GamePad, which the TV counts as too.
    pub fn pointer_at(&self, map: (egui::Rect, egui::Rect), p: egui::Pos2) -> Option<[f32; 2]> {
        let pos = wii_aim(map, p)?;
        if self.shared.wii_u { self.shared.touch.lock().unwrap().at(pos) } else { Some(pos) }
    }
    pub fn release_input(&mut self) {
        self.mouse_armed = false;
        *self.shared.pointer.lock().unwrap() = None;
        *self.shared.input.lock().unwrap() = Pad::default();
        self.shared.clicks.store(0, Relaxed);
        self.shared.turbo.store(false, Relaxed);
    }
    pub fn input(&mut self, ui: &egui::Ui, map: Option<(egui::Rect, egui::Rect)>) {
        use egui::Key::*;
        let (main, c) = self.gamepad.sticks();
        let held = self.gamepad.dualshock_buttons();
        let grip = *self.shared.grip.lock().unwrap();
        let nunchuk = grip == Grip::Nunchuk;
        let sideways = matches!(grip, Grip::Sideways | Grip::Wheel | Grip::Both);
        let pos = if self.uses_pointer() {
            ui.input(|i| i.pointer.hover_pos().filter(|_| i.focused))
                .filter(|&p| crate::input_gate::pointer_free(ui.ctx(), ui.layer_id(), p))
                .and_then(|p| self.pointer_at(map?, p))
        } else {
            None
        };
        ui.input_mut(|i| {
            if i.key_pressed(F9) {
                self.request_dump();
            }
            let mut pad = controller(self.gamepad.digital(), main, c, |key| {
                !i.modifiers.command && i.key_down(key)
            });
            if nunchuk {
                nunchuk_controls(&mut pad, held, |key| !i.modifiers.command && i.key_down(key));
                if pos.is_some() && i.pointer.middle_down() {
                    pad.buttons |= aruangcx::buttons::Z;
                }
            }
            let mut way = [0.; 2];
            if sideways {
                way = sideways_controls(&mut pad, grip, held, |key| !i.modifiers.command && i.key_down(key));
            }
            if self.shared.wii_u {
                wiiu::shoulders(&mut pad, held, |key| !i.modifiers.command && i.key_down(key));
                let [l, r] = wiiu::stick_clicks(held, |key| !i.modifiers.command && i.key_down(key));
                // R3 belongs to the small screen while there is one.
                let r = r && !self.inset.0;
                self.shared.clicks.store(l as u32 | (r as u32) << 1, Relaxed);
                let pressed = i.pointer.primary_pressed();
                let held = crate::input_gate::held_gesture(&mut self.mouse_armed, pressed,
                    i.pointer.primary_down(), pos.is_some());
                *self.shared.pointer.lock().unwrap() = pos.filter(|_| pressed || held);
            } else if self.shared.wii {
                let pressed = i.pointer.primary_pressed();
                let click = crate::input_gate::held_gesture(&mut self.mouse_armed, pressed,
                    i.pointer.primary_down(), pos.is_some());
                let mut aim = self.shared.pointer.lock().unwrap();
                // Last active input wins. An idle mouse must not fight the stick.
                // With a Nunchuk the right stick points and the left one walks.
                let stick = if nunchuk { pad.c_stick } else { pad.stick };
                let mouse = pressed || i.pointer.delta() != egui::Vec2::ZERO;
                if grip == Grip::Both {
                    // The picture is wider than high, but the hand is as fast both ways.
                    let step = i.stable_dt.min(0.1) * GLOVE_SPEED;
                    let [x, y] = self.glove;
                    let moved = [x + way[0] * step, y - way[1] * step * 4. / 3.];
                    self.glove = pos.filter(|_| mouse).unwrap_or(moved.map(|v| v.clamp(0.02, 0.98)));
                    *aim = Some(self.glove);
                    if pos.is_some() && (click || pressed) {
                        pad.buttons |= aruangcx::buttons::A;
                    }
                } else if pos.is_none() || way != [0.; 2] || stick.iter().any(|a| a.abs_diff(128) > 24) {
                    *aim = None;
                } else if mouse || aim.is_some() {
                    *aim = pos;
                    if click || pressed {
                        pad.buttons |= aruangcx::buttons::A;
                    }
                }
            }
            *self.shared.input.lock().unwrap() = pad;
            self.shared.turbo.store(i.key_down(Tab), Relaxed);
            for k in [C, V, D, I, J, K, L, T] {
                i.consume_key(egui::Modifiers::NONE, k);
            }
            if nunchuk || sideways || self.shared.wii_u {
                for k in [Backspace, F, H] {
                    i.consume_key(egui::Modifiers::NONE, k);
                }
            }
        });
    }
    pub fn active_upscale(&self) -> u32 {
        self.shared.active.load(Relaxed).max(1)
    }
    /// The highest scale of the core.
    pub fn highest_upscale(&self) -> u32 {
        if self.shared.wii_u { wiiu::MAX_SCALE } else { 8 }
    }
    pub fn gpu_active(&self) -> bool {
        self.shared.hardware.load(Relaxed)
    }
    pub fn stop(&self) {
        self.shared.stop.store(true, Relaxed)
    }
    pub fn set_paused(&self, on: bool) -> bool {
        self.shared.paused.store(on, Relaxed);
        true
    }
    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Relaxed)
    }
    pub fn loaded(&self) -> bool {
        self.shared.loaded.load(Relaxed)
    }
    pub fn load_error(&self) -> Option<String> {
        if self.shared.stop.load(Relaxed) {
            return None;
        }
        self.shared.error.lock().unwrap().clone()
    }
    pub fn finished(&self) -> bool {
        self.worker.as_ref().is_none_or(|worker| worker.is_finished())
    }
    pub fn status(&self) -> xenia::Status {
        if let Some(e) = self.load_error() {
            xenia::Status::Failed(e)
        } else if self.finished() {
            xenia::Status::Exited
        } else if self.loaded() {
            xenia::Status::Capturing
        } else {
            xenia::Status::Resolving
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
        // Let the worker commit the final card writes before app shutdown.
        if self.loaded() && let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Wii games that cannot be played without a Nunchuk. All others keep the
/// Wii Remote on its own, with unchanged controls.
fn needs_nunchuk(id: &[u8]) -> bool {
    // Super Mario Galaxy 1 and 2, The Legend of Zelda: Twilight Princess,
    // Metroid Prime 3, Metroid Prime Trilogy, Crystal Bearers, Sin and
    // Punishment 2 and Skyward Sword, in every region.
    [b"RMG", b"SB4", b"RZD", b"RM3", b"R3M", b"RFC", b"R2V", b"SOU"].iter().any(|game| id.starts_with(*game))
}

/// How a Wii game wants its remote to be held. The player of a gamepad should not have to
/// know: up is up with every one of them.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Grip {
    /// Towards the screen.
    #[default]
    Upright,
    /// Towards the screen, with a Nunchuk in the other hand.
    Nunchuk,
    /// Across, like a small gamepad. The remote does not see the screen then.
    Sideways,
    /// Across, and turned like a steering wheel.
    Wheel,
    /// Across while playing, towards the screen in the menus.
    Both,
}
impl Grip {
    fn of(id: &[u8]) -> Self {
        // New Super Mario Bros. Wii, Super Mario All-Stars, Super Paper Mario, Kirby's
        // Adventure and Epic Yarn, Donkey Kong Country Returns, Wario Land and Metroid
        // Other M, in every region. Games that also take a GameCube controller are
        // played with that.
        const ACROSS: [&[u8]; 8] = [
            b"SMN", b"SVM", b"R8P", b"SUK", b"RK5", b"SF8", b"RWL", b"R3O",
        ];
        // Excite Truck, Excitebots and Sonic and the Secret Rings.
        const WHEEL: [&[u8]; 3] = [b"REX", b"RX3", b"RSR"];
        if needs_nunchuk(id) {
            Self::Nunchuk
        } else if id.starts_with(b"R7P") {
            // Punch-Out!!
            Self::Both
        } else if ACROSS.iter().any(|game| id.starts_with(game)) {
            Self::Sideways
        } else if WHEEL.iter().any(|game| id.starts_with(game)) {
            Self::Wheel
        } else {
            Self::Upright
        }
    }
    /// Where the remote points without the mouse or a stick. `None` is ahead.
    fn rest(self) -> Option<[f32; 2]> {
        matches!(self, Self::Sideways | Self::Wheel | Self::Both).then_some([-4., 0.5])
    }
}
/// Part of the width of the picture that the left stick moves the pointer in a second.
const GLOVE_SPEED: f32 = 0.8;

/// A Wii Remote held across, as a gamepad. The left stick is a second d-pad, or it turns
/// the wheel, where a direction of the d-pad would do something else. The four
/// buttons lie as in the games: 2 is the main one and 1 left of it, or in a game that
/// punches with both of them 1 is left and 2 right. R1 and R2 shake the remote.
/// Returns the direction, right and up, for a game that also has a pointer.
fn sideways_controls(pad: &mut Pad, grip: Grip, held: u16, down: impl Fn(egui::Key) -> bool) -> [f32; 2] {
    use aruangcx::buttons as g;
    let on = |button: u16| pad.buttons & button != 0;
    let axis = |v: u8| (f32::from(v) - 128.) / 127.;
    let wheel = grip == Grip::Wheel;
    // Lists of menus also follow the stick of a wheel: straight up or down without a pedal.
    let list = !on(g::A | g::B) && axis(pad.stick[0]).abs() < 0.3 && axis(pad.stick[1]).abs() > 0.7;
    let way = [(0, g::LEFT, g::RIGHT), (1, g::DOWN, g::UP)].map(|(i, minus, plus)| {
        match (on(minus), on(plus)) {
            (true, false) => -1.,
            (false, true) => 1.,
            _ if on(minus) || wheel && !(i == 1 && list) => 0.,
            _ => Some(axis(pad.stick[i])).filter(|v| v.abs() > 0.2).unwrap_or(0.),
        }
    });
    // The end with the d-pad is in the left hand, so its top points left.
    let turned = [
        (way[0] < -0.4, g::UP),
        (way[0] > 0.4, g::DOWN),
        (way[1] < -0.4, g::LEFT),
        (way[1] > 0.4, g::RIGHT),
        (on(g::A), if grip == Grip::Both { g::A } else { g::Y }),
        (on(g::B), g::X),
        (on(g::X), if grip == Grip::Both { g::Y } else { g::A }),
        (on(g::Y), g::B),
        (on(g::Z | g::R), g::C),
        (on(g::L), g::L),
        (on(g::START), g::START),
    ];
    pad.buttons = turned.iter().filter(|(on, _)| *on).fold(0, |bits, (_, button)| bits | button);
    // Turned to the right the end with the d-pad goes up, and forwards the side that
    // points to the player. Excite Truck's tutorial steers right with the lower value.
    let [x, y] = if wheel && pad.c_stick == [128; 2] { pad.stick } else { pad.c_stick };
    pad.c_stick = [y, (256 - u16::from(x)).min(255) as u8];
    pad.stick = [128; 2];
    pad.triggers[1] = 0;
    menu_buttons(pad, held, down);
    way
}

/// Minus and HOME, where the buttons that press them otherwise do something else.
fn menu_buttons(pad: &mut Pad, held: u16, down: impl Fn(egui::Key) -> bool) {
    use aruangcx::buttons as g;
    use aruanpsx::buttons as b;
    if held & (b::SELECT | b::START) == b::SELECT | b::START {
        pad.buttons = pad.buttons & !g::START | g::HOME;
    } else if held & b::SELECT != 0 || down(egui::Key::Backspace) {
        pad.buttons |= g::MINUS;
    }
    if down(egui::Key::H) {
        pad.buttons |= g::HOME;
    }
}

/// The remaining buttons of a Wii Remote with a Nunchuk. The left stick
/// walks, L2 is Z, R1 shakes the remote and R2 is B like in `controller`.
fn nunchuk_controls(pad: &mut Pad, held: u16, down: impl Fn(egui::Key) -> bool) {
    use aruangcx::buttons as g;
    use aruanpsx::buttons as b;
    use egui::Key::*;
    // L1 is a half pressed R trigger elsewhere, which would press B here.
    pad.triggers[1] = if pad.buttons & g::R != 0 { 255 } else { 0 };
    let on = |host: u16, key| held & host != 0 || down(key);
    if on(b::L1, T) {
        pad.buttons |= g::C;
    }
    if on(aruanps2::pad::BTN_L3, F) {
        pad.buttons |= g::TILT;
    }
    menu_buttons(pad, held, down);
}

// Map the drawn image through the current crop.
fn wii_aim((image, uv): (egui::Rect, egui::Rect), p: egui::Pos2) -> Option<[f32; 2]> {
    if !image.is_positive() || !image.contains(p) {
        return None;
    }
    let pos = (p - image.min) / image.size();
    let frame = uv.min + uv.size() * pos;
    Some([frame.x, frame.y])
}

fn controller(mut bits: u16, main: [f32; 2], c: [f32; 2], down: impl Fn(egui::Key) -> bool) -> Pad {
    use aruangcx::buttons as g;
    use aruanpsx::buttons as b;
    use egui::Key::*;
    let mut pad = Pad::default();
    for (key, host, native) in [
        (ArrowLeft, b::LEFT, g::LEFT),
        (ArrowRight, b::RIGHT, g::RIGHT),
        (ArrowDown, b::DOWN, g::DOWN),
        (ArrowUp, b::UP, g::UP),
        (Enter, b::START, g::START),
        (Z, b::CROSS, g::A),
        (X, b::SQUARE, g::B),
        (C, b::CIRCLE, g::X),
        (V, b::TRIANGLE, g::Y),
        (R, b::R1, g::Z),
        (Q, b::L2, g::L),
        (E, b::R2, g::R),
    ] {
        if bits & host != 0 || down(key) {
            pad.buttons |= native;
        }
    }
    // A partial press lets games such as Sunshine use R without the click.
    if down(T) {
        bits |= b::L1;
    }
    pad.triggers = [
        if pad.buttons & g::L != 0 { 255 } else { 0 },
        if pad.buttons & g::R != 0 {
            255
        } else if bits & b::L1 != 0 {
            128
        } else {
            0
        },
    ];
    let axis = |v: f32, minus, plus| match (down(minus), down(plus)) {
        (true, false) => 0,
        (false, true) => 255,
        (true, true) => 128,
        _ => ((1. + v.clamp(-1., 1.)) * 127.5).round() as u8,
    };
    pad.stick = [axis(main[0], A, D), axis(main[1], S, W)];
    pad.c_stick = [axis(c[0], J, L), axis(c[1], K, I)];
    pad
}

fn dump(core: &mut GameCube) -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("aes_gcn_dumps");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let path = dir.join(format!("{}_{}", std::process::id(), time.as_nanos()));
    core.write_dump(&path)?;
    Ok(path)
}

// Delay display only. Audio, input, and emulated clocks stay on the
// worker timeline. Allow the same 40 ms of headroom on PAL and NTSC
// for alternating long draws and short repeats. Preserve past deadlines
// so that presentation measurements also include worker overruns.
/// `lead` is how far the pictures are behind the clock, in milliseconds.
fn presentation_due(now: Instant, wait: Duration, lag: Duration, lead: f64) -> Instant {
    let shift = Duration::from_secs_f64(lead.abs() / 1e3);
    let target = if lead < 0. { now + wait.saturating_sub(shift) } else { now + wait + shift };
    target.checked_sub(lag).unwrap_or(now)
}

/// Pictures appear at an even rate although some fields take longer than others. For that
/// all of them have to wait as long as the slow ones need, which the player feels as lag.
/// So this follows what the last fields needed.
struct Lead {
    now: f64,
    needs: [f64; Self::FIELDS],
    next: usize,
}
impl Lead {
    const FIELDS: usize = 64;
    /// Milliseconds: enough for a long and a short field in turns.
    const MOST: f64 = 40.;
    /// For the copy and the thread that shows it.
    const MARGIN: f64 = 4.;
    fn new() -> Self {
        Self { now: Self::MOST, needs: [Self::MOST; Self::FIELDS], next: 0 }
    }
    /// A field was done `late` milliseconds behind the clock, or before it if that is
    /// negative, and the graphics chip needed `busy` more.
    fn field(&mut self, late: f64, busy: f64) {
        self.needs[self.next] = (late + busy + Self::MARGIN).clamp(-12., Self::MOST);
        self.next = (self.next + 1) % Self::FIELDS;
        // Three slow fields a second are hitches. Waiting for them helps nobody.
        let mut sorted = self.needs;
        sorted.sort_unstable_by(|a, b| b.total_cmp(a));
        let need = sorted[3];
        if need > self.now {
            self.now = need
        } else if self.next == 0 {
            // In a few steps, so that no single picture is cut short.
            self.now -= ((self.now - need) / 3.).max(0.5).min(self.now - need)
        }
    }
}

fn publish(core: &mut GameCube, s: &Shared, scratch: &mut Vec<u8>, _display: &mut Option<Display>, _due: Option<Instant>) -> bool {
    #[cfg(windows)]
    if let Some(output) = _display
        && let Some(src) = core.gpu_texture()
    {
        let frames = s.frames.clone();
        let lease = Arc::downgrade(&s.texture);
        let picture = core.gpu_picture_id();
        #[cfg(test)]
        let deliveries = s.deliveries.clone();
        let submitted = output.enqueue(src, picture, _due, move |texture| {
            let mut slot = frames.lock().unwrap();
            let Some(lease) = lease.upgrade() else { return };
            slot.w = texture.width() as usize;
            slot.h = texture.height() as usize;
            slot.aspect = 4. / 3.;
            slot.picture_id = picture;
            slot.seq += 1;
            *lease.lock().unwrap() = Some(texture);
            #[cfg(test)]
            if let (Some(due), Some(id)) = (_due, picture) {
                deliveries.lock().unwrap().push((Instant::now(), due, id));
            }
        });
        // The first loaded signal must still mean a frame is available.
        if let Ok(accepted) = submitted
            && (s.loaded.load(Relaxed) || output.drain().is_ok()) {
            return accepted;
        }
        let _ = output.drain();
        *_display = None;
        *s.texture.lock().unwrap() = None;
        core.set_renderer_gpu(true);
    }
    #[cfg(windows)]
    if let Some(output) = _display {
        let _ = output.drain();
        *s.texture.lock().unwrap() = None;
    }
    let (px, w, h) = core.framebuffer();
    psx::publish_frame(&s.frames, &s.render, px, w, h, scratch, 4. / 3.);
    true
}

/// The Wii key setting holds either the key typed as hex text or the path of
/// a key file (raw 16 bytes, BootMii-style hex text or a key list). A path to
/// an existing file is read; anything else is used as typed text.
pub(super) fn wii_key_source(setting: &str) -> Vec<u8> {
    let setting = setting.trim().trim_matches('"');
    if setting.is_empty() {
        return Vec::new();
    }
    let path = Path::new(setting);
    if path.is_file() {
        return std::fs::read(path).unwrap_or_default();
    }
    setting.as_bytes().to_vec()
}

/// Key candidates the core finds in the setting, for the settings status.
pub(super) fn wii_key_count(setting: &str) -> usize {
    aruangcx::wii_key_candidates(&wii_key_source(setting))
}

/// Shows the files on the SD card of the Wii U, which are in a folder of AES.
pub(super) fn open_sd_card() -> std::io::Result<()> {
    let root = bios_root().ok_or(std::io::ErrorKind::NotFound)?;
    let dir = std::path::absolute(wiiu::sd_dir(&root))?;
    std::fs::create_dir_all(&dir)?;
    let manager = if cfg!(windows) { "explorer.exe" }
        else if cfg!(target_os = "macos") { "open" }
        else { "xdg-open" };
    std::process::Command::new(manager).arg(dir).spawn().map(drop)
}

/// The same as `wii_key_count` for the keys of Wii U disc images.
pub(super) fn wiiu_key_count(setting: &str) -> usize {
    aruangcx::wiiu::key_count(&wii_key_source(setting))
}

/// The folder of the Mii data setting, if there is one.
fn mii_dir(setting: &str) -> Option<PathBuf> {
    let setting = setting.trim().trim_matches('"');
    (!setting.is_empty()).then(|| PathBuf::from(setting))
}

/// Usable files with Mii data in the folder of the setting, for its status.
pub(super) fn mii_file_count(setting: &str) -> usize {
    mii_dir(setting).map_or(0, |dir| aruangcx::wiiu::mii_files(&dir))
}

fn run(game: &Path, s: &Shared, gpu: bool, _ui: Option<wgpu::Device>) -> Result<(), String> {
    if s.wii_u {
        return wiiu::run(game, s, gpu, _ui);
    }
    let mut core = if s.wii && game.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("dol")) {
        GameCube::load_wii_dol(game)?
    } else {
        GameCube::load_with_wii_keys(game, &s.wii_key)?
    };
    if s.wii && !core.is_wii() {
        return Err("Expected Wii media".into());
    }
    let root = bios_root();
    #[cfg(not(test))]
    if root.is_none() { return Err("AES data folder is unavailable".into()); }
    if let Some(root) = &root {
        // Lists that let the core compile a game's shaders while it starts. Deleting them
        // is harmless.
        let console = if core.is_wii() { "WII" } else { "GCN" };
        core.set_cache_dir(root.join("Emulators").join(console).join("AruanGCX").join("cache"));
    }
    let mut media = root.map(|root| saves::Saves::open(&root, &mut core)).transpose()?;
    let result = play(game, s, gpu, _ui, &mut core, &mut media);
    if let Some(mut media) = media { media.flush(&core)?; }
    result
}

fn play(game: &Path, s: &Shared, gpu: bool, _ui: Option<wgpu::Device>,
        core: &mut GameCube, media: &mut Option<saves::Saves>) -> Result<(), String> {
    core.set_dynarec(true);
    let mut pending = None;
    let mut visible = false;
    let mut boot_label = "";
    if !core.is_wii() && let Some(choice) = s.ipl
        && !game.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("dol"))
    {
        let (used, image) = startup_image(bios_root().as_deref(), choice, core.ram()[3]);
        boot_label = used.label();
        match image.and_then(|image| core.ipl_startup(image)) {
            Ok(mut boot) => {
                boot.set_dynarec(true);
                pending = Some(std::mem::replace(core, boot));
            }
            Err(e) => *s.notice.lock().unwrap() = Some(format!("GameCube direct boot — {e}")),
        }
    }
    #[cfg(all(test, windows))]
    let mut replay = s.replay.lock().unwrap().take();
    #[cfg(all(test, windows))]
    if let Some(tape) = &mut replay {
        tape.load(core)?;
    }
    #[cfg(windows)]
    let mut display = _ui
        .filter(|_| gpu && std::env::var_os("AES_GCN_CPU_DISPLAY").is_none())
        .and_then(Display::open);
    #[cfg(not(windows))]
    let mut display: Option<Display> = None;
    #[cfg(windows)]
    if let Some(output) = &display {
        output.attach(core);
    }
    if gpu && display.is_none() {
        core.set_renderer_gpu(true);
        let start = Instant::now();
        while core.gpu_active() && !core.raster_ready() && start.elapsed() < Duration::from_secs(15)
        {
            if s.stop.load(Relaxed) {
                return Ok(());
            }
            core.poll_picture();
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    let audio: psx::AudioQueue = Default::default();
    #[cfg(not(test))]
    // Accumulate four PAL fields of real audio. The shared stream fades
    // and re-primes on a stall without inserting silence in the PCM queue.
    let _stream = psx::start_buffered_audio(audio.clone(), 48000., 3840);
    let mut scratch = Vec::new();
    let mut writer = psx::StateWriter::default();
    let mut scale = GpuScale::new(2);
    // What the core and the display have reported so far.
    let mut seen = (0, 0);
    let mut lead = Lead::new();
    let mut pacer = psx::Pacer::new();
    let mut paused = false;
    let mut redraw = false;
    while !s.stop.load(Relaxed) {
        // A state or F9 dump belongs to the game, never the temporary IPL machine.
        if pending.is_some() && (s.request.lock().unwrap().is_some() || s.dump.load(Relaxed)) {
            core.finish_ipl(pending.take().unwrap());
            audio.lock().unwrap().clear();
            pacer.restart();
        }
        if let Some(req) = writer.take(&s.request, &s.notice) {
            // Finish pre-restore scanouts before the machine's timeline changes.
            #[cfg(windows)]
            if matches!(&req, psx::StateReq::Load(_)) && let Some(output) = &mut display {
                output.drain().map_err(|_| "GameCube display timeout")?;
            }
            let msg = match req {
                psx::StateReq::Save(n) => {
                    let bytes = core.save_state();
                    let (px, w, h) = core.native_preview();
                    let px = px.to_vec();
                    writer.save(game, n, move || (px, w, h, bytes)).err()
                }
                psx::StateReq::Load(n) if psx::quick_missing(game, n) => {
                    Some(psx::state_empty(n))
                }
                psx::StateReq::Load(n) => Some(
                    match super::state_load::read(psx::state_path(game, n))
                        .map_err(|e| e.to_string())
                        .and_then(|b| core.load_state_keep_saves(psx::unpack_state(&b).1))
                    {
                        Ok(()) => {
                            {
                                let mut slot = s.frames.lock().unwrap();
                                slot.history_break = slot.seq;
                            }
                            audio.lock().unwrap().clear();
                            redraw = true;
                            super::psx::state_loaded(n)
                        }
                        Err(e) => format!("Load state failed: {e}"),
                    },
                ),
            };
            if let Some(msg) = msg {
                *s.notice.lock().unwrap() = Some(msg);
            }
            pacer.restart();
        }
        if s.dump.swap(false, Relaxed) {
            *s.notice.lock().unwrap() = Some(match dump(core) {
                Ok(path) => format!("GameCube dump saved to {}", path.display()),
                Err(e) => format!("GameCube dump failed: {e}"),
            });
            pacer.restart();
        }
        core.poll_picture();
        let hardware = core.raster_ready() && core.gpu_active();
        s.hardware.store(hardware, Relaxed);
        let (setting, options) = *s.options.lock().unwrap();
        let k = if hardware {
            let (k, text) = scale.pick(setting, core.max_scale().min(8));
            gpu_scale::tell(&s.notice, text);
            k
        } else {
            1
        };
        if core.scale() != k {
            core.set_scale(k);
            redraw = true;
        }
        s.active.store(k, Relaxed);
        if core.present_opts() != options {
            core.set_present_opts(options);
            redraw = true;
        }
        if s.paused.load(Relaxed) {
            if !paused {
                audio.lock().unwrap().clear();
                paused = true;
            }
            if redraw {
                publish(core, s, &mut scratch, &mut display, None);
                redraw = false;
            }
            #[cfg(windows)]
            if let Some(output) = &mut display {
                output.drain().map_err(|_| "GameCube display timeout")?;
            }
            std::thread::sleep(Duration::from_millis(8));
            continue;
        }
        if paused {
            pacer.restart();
            scale.restart();
            paused = false;
        }
        redraw = false;
        #[cfg(all(test, windows))]
        let start = Instant::now();
        core.set_pad(0, Some(*s.input.lock().unwrap()));
        if s.wii {
            let grip = core.ram().get(..4).map(Grip::of).unwrap_or_default();
            *s.grip.lock().unwrap() = grip;
            core.set_wii_nunchuk(grip == Grip::Nunchuk);
            // At full precision: eight bits would let the pointer stand still
            // and then jump four pixels while the mouse moves slowly.
            core.set_wii_aim(s.pointer.lock().unwrap().or(grip.rest()));
        }
        #[cfg(all(test, windows))]
        if let Some(tape) = &mut replay {
            tape.begin(core, &mut pacer);
        }
        let result = core.run_frame();
        if pending.is_some() {
            visible |= core.native_preview().0.iter().step_by(101).any(|p| p & 0xffffff > 0x101010);
            let timeout = core.frame_count() >= if visible { 900 } else { 180 };
            if result.is_err() || core.ipl_handoff() || timeout {
                if result.is_err() || timeout {
                    let why = match &result {
                        Err(e) if e.starts_with("Invalid instruction address ") => "the CPU reached an invalid address",
                        Err(_) => "execution stopped",
                        Ok(()) => "startup timed out",
                    };
                    *s.notice.lock().unwrap() = Some(format!(
                        "{boot_label} startup loaded but {why}. Starting the game directly."
                    ));
                }
                core.finish_ipl(pending.take().unwrap());
                audio.lock().unwrap().clear();
                pacer.restart();
                continue;
            }
        } else {
            result?;
        }
        if pending.is_none() && core.frame_count().is_multiple_of(120)
            && let Some(saves) = media
            && let Err(e) = saves.flush(core) {
            *s.notice.lock().unwrap() = Some(format!("Save failed: {e}"));
        }
        let pcm = core.take_audio();
        let turbo = s.turbo.load(Relaxed);
        if turbo {
            audio.lock().unwrap().clear();
            pacer.restart();
        } else {
            let mut q = audio.lock().unwrap();
            q.extend(pcm.chunks_exact(2).map(|p| (p[0], p[1])));
            let extra = q.len().saturating_sub(12000);
            q.drain(..extra);
        }
        let rate = core.refresh_rate();
        let pace = pacer.next(rate);
        let present = Instant::now();
        let budget = Duration::from_secs_f64(1. / rate);
        let timed = display.is_some() && !turbo && s.loaded.load(Relaxed);
        let mut accepted = false;
        if timed || pace.show {
            core.poll_picture();
            let due = timed.then(|| presentation_due(present, pace.wait, pace.lag, lead.now));
            accepted = publish(core, s, &mut scratch, &mut display, due);
            if accepted && !s.loaded.load(Relaxed) {
                s.loaded.store(true, Relaxed);
                // Initial shader creation and the first cross-device copy
                // precede playback. They are not guest time to catch up.
                pacer.restart();
            }
        }
        #[cfg(all(test, windows))]
        let times = (start.elapsed(), present.elapsed());
        if !turbo {
            let skipped = catching_up(accepted, pace.lag.saturating_sub(if timed { budget } else { Duration::ZERO }), budget);
            let mut busy = gpu_scale::newer(core.gpu_wait_ns(), &mut seen.0);
            #[cfg(windows)]
            if let Some(output) = &mut display {
                busy += gpu_scale::newer(output.gpu_ns(), &mut seen.1);
            }
            scale.field(busy, budget, skipped || pace.lag > budget);
            let ms = |d: Duration| d.as_secs_f64() * 1e3;
            lead.field(ms(pace.lag) - ms(pace.wait), ms(busy));
            let remaining = pace.wait.saturating_sub(present.elapsed());
            if !remaining.is_zero() {
                std::thread::sleep(remaining);
            }
        }
        #[cfg(all(test, windows))]
        if let Some(tape) = &mut replay
            && tape.frame(core, times.0, times.1, accepted)?
        {
            break;
        }
    }
    #[cfg(windows)]
    if let Some(output) = &mut display {
        output.drain().map_err(|_| "GameCube display timeout")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn mii_setting_counts_usable_files_only() {
        assert_eq!((mii_dir("  "), mii_file_count("")), (None, 0));
        let dir = std::env::temp_dir().join(format!("aes-mii-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let setting = format!("\"{}\"", dir.display());
        assert_eq!(mii_dir(&setting), Some(dir.clone()));
        assert_eq!(mii_file_count(&setting), 0);
        // Synthetic files: one with the identifier of the format and one without.
        let mut data = vec![0; 0x5000];
        fs::write(dir.join("FFLResHigh.dat"), &data).unwrap();
        data[..4].copy_from_slice(b"FFRA");
        fs::write(dir.join("FFLResMiddle.dat"), &data).unwrap();
        assert_eq!(mii_file_count(&setting), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn wii_key_setting_accepts_typed_keys_and_key_files() {
        // Synthetic test keys only.
        assert!(wii_key_source("  ").is_empty());
        assert_eq!(wii_key_count(""), 0);
        assert_eq!(wii_key_count("000102030405060708090a0b0c0d0e0f"), 1);
        assert_eq!(wii_key_count("not a key"), 0);
        let dir = std::env::temp_dir().join(format!("aes-wii-key-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("raw.bin");
        fs::write(&raw, [7u8; 16]).unwrap();
        let text = dir.join("keys.txt");
        fs::write(&text, "Normal: 101112131415161718191a1b1c1d1e1f\nOther: 202122232425262728292a2b2c2d2e2f\n").unwrap();
        assert_eq!(wii_key_source(&raw.to_string_lossy()), vec![7u8; 16]);
        assert_eq!(wii_key_count(&format!("\"{}\"", text.display())), 2);
        // The same kinds of setting hold the keys of Wii U discs.
        assert_eq!(wiiu_key_count(""), 0);
        assert_eq!(wiiu_key_count(&text.to_string_lossy()), 2);
        assert_eq!(wiiu_key_count(&text.with_file_name("missing.txt").to_string_lossy()), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn gamecube_presentation_preserves_uneven_field_deadlines() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        // A 31 ms field followed by a 6 ms repeat, then a short one.
        let a = presentation_due(start + ms(31), ms(0), ms(14), 40.);
        let b = presentation_due(start + ms(37), ms(0), ms(3), 40.);
        let c = presentation_due(start + ms(43), ms(8), ms(0), 40.);
        assert_eq!(b - a, ms(17));
        assert_eq!(c - b, ms(17));
        assert_eq!(a - start, ms(57));
        assert_eq!(presentation_due(start + ms(77), ms(0), ms(60), 40.), a);
        // Ahead of the clock the order and the distance stay the same.
        let a = presentation_due(start + ms(4), ms(12), ms(0), -8.);
        let b = presentation_due(start + ms(22), ms(11), ms(0), -8.);
        assert_eq!((a - start, b - a), (ms(8), ms(17)));
        assert_eq!(presentation_due(start, ms(3), ms(0), -8.), start);
    }

    #[test]
    fn pictures_wait_no_longer_than_the_slow_fields_need() {
        let mut lead = Lead::new();
        // Every field is done 12 ms before its time and drawn in 3.
        for _ in 0..64 * 14 {
            lead.field(-12., 3.);
        }
        assert!((-5.1..-4.4).contains(&lead.now), "{}", lead.now);
        // One hitch changes nothing.
        lead.field(30., 3.);
        assert!(lead.now < -4.4);
        // A game with a long and a short field in turns gets the time at once.
        for i in 0..8 {
            lead.field(if i % 2 == 0 { 14. } else { 3. }, 2.);
        }
        assert_eq!(lead.now, 20.);
        for _ in 0..64 {
            lead.field(90., 9.);
        }
        assert_eq!(lead.now, Lead::MOST);
    }

    #[test]
    fn gamecube_bios_folders_preserve_existing_files() {
        let root = std::env::temp_dir().join(format!("aes-gcn-regions-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let dir = create_bios_folders(&root).unwrap();
        assert_eq!(GcnIpl::Auto.resolve(b'E'), Some(GcnIpl::Usa));
        assert_eq!(GcnIpl::Auto.resolve(b'P'), Some(GcnIpl::Eur));
        assert_eq!(GcnIpl::Auto.resolve(b'J'), Some(GcnIpl::Jap));
        assert_eq!(GcnIpl::Auto.resolve(0), None);
        assert_eq!(GcnIpl::Jap.resolve(b'P'), Some(GcnIpl::Jap));
        assert_eq!(GcnIpl::Usa.resolve(0), Some(GcnIpl::Usa));
        let eur = root.join("Emulators/GCN/AruanGCX/bios/EUR/IPL.bin");
        std::fs::File::create(&eur).unwrap().set_len(IPL_BYTES).unwrap();
        assert!(installed(&root, GcnIpl::Eur));
        assert!(!installed(&root, GcnIpl::Jap));
        let file = dir.join("USA/IPL.bin");
        std::fs::write(&file, b"synthetic").unwrap();
        assert!(!installed(&root, GcnIpl::Usa));
        assert_eq!(create_bios_folders(&root).unwrap(), dir);
        assert_eq!(std::fs::read(file).unwrap(), b"synthetic");
        assert!(dir.join("EUR").is_dir() && dir.join("JAP").is_dir());

        // Startup firmware: the installed dump for its region, the built-in
        // AES GCX image for everything else.
        let builtin = aruanbx::gcx::IMAGE;
        assert_eq!(builtin.len() as u64, IPL_BYTES);
        let pick = |choice, code| {
            let (used, image) = startup_image(Some(&root), choice, code);
            (used, image.unwrap().len() as u64)
        };
        assert_eq!(pick(GcnIpl::Auto, b'P'), (GcnIpl::Eur, IPL_BYTES));
        assert_eq!(pick(GcnIpl::Eur, b'E'), (GcnIpl::Eur, IPL_BYTES));
        for (choice, code) in [
            (GcnIpl::Builtin, b'P'),
            (GcnIpl::Auto, b'E'),
            (GcnIpl::Auto, 0),
            (GcnIpl::Usa, b'E'),
            (GcnIpl::Jap, b'J'),
        ] {
            let (used, image) = startup_image(Some(&root), choice, code);
            assert_eq!(used, GcnIpl::Builtin, "{choice:?} {code}");
            assert_eq!(image.unwrap(), builtin);
        }
        assert_eq!(startup_image(None, GcnIpl::Eur, b'P').0, GcnIpl::Builtin);
        std::fs::remove_dir_all(&root).unwrap();

        // Explorer receives the literal OS string. Path equality on
        // Windows would hide mixed separators in the command argument.
        let expected = root.join("Emulators").join("GCN").join("AruanGCX").join("bios");
        assert_eq!(dir.as_os_str(), expected.as_os_str());
        for region in REGIONS {
            let path = region.path(&root);
            assert_eq!(path.as_os_str(), dir.join(region.label()).join("IPL.bin").as_os_str());
        }
    }

    #[test]
    fn wii_mouse_uses_the_rendered_picture_and_crop() {
        use egui::{Rect, pos2, vec2};
        let aim = wii_aim;
        let full = Rect::from_min_max(pos2(0., 0.), pos2(1., 1.));
        for r in [Rect::from_min_size(pos2(23., 75.), vec2(640., 480.)),
                  Rect::from_min_size(pos2(0., 0.), vec2(1920., 1080.))] {
            assert_eq!(aim((r, full), r.center()), Some([0.5, 0.5]));
            assert_eq!(aim((r, full), r.min), Some([0., 0.]));
            assert_eq!(aim((r, full), r.max), Some([1., 1.]));
            assert_eq!(aim((r, full), r.min - vec2(1., 0.)), None);
            let crop = Rect::from_min_max(pos2(0.25, 0.25), pos2(0.75, 0.75));
            assert_eq!(aim((r, crop), r.max), Some([0.75, 0.75]));
        }
    }

    #[test]
    fn wiiu_r3_enlarges_the_small_screen_where_a_title_needs_it() {
        use crate::settings::Emulation;
        let mut session = Session {
            shared: Arc::new(Shared { wii_u: true, ..Default::default() }),
            game: PathBuf::new(), gamepad: psx::Gamepad::new(),
            worker: None, mouse_armed: false,
            overlay: Default::default(), inset: (false, 0.), glove: [0.5; 2],
        };
        let layout = super::super::n3ds::pack_layout(super::super::retro_layout::Layout::Overlay, false);
        let cfg = Emulation { wiiu_layout: layout, ..Default::default() };
        let large = |s: &Session| s.shared.screens.lock().unwrap().large;
        // A title that does not need the GamePad shows the TV alone, and R3 stays its own.
        assert!(!session.arrange(&cfg, true, true, 0.1));
        assert_eq!(*session.shared.screens.lock().unwrap(), Screens::default());
        assert!(!session.inset.0);
        session.arrange(&cfg, false, true, 0.1);

        session.shared.needs_gamepad.store(true, Relaxed);
        session.arrange(&cfg, false, true, 0.1);
        assert!(session.inset.0 && large(&session) == 0.);
        // One press moves it in 0.2 s, however long the button is down.
        assert!(session.arrange(&cfg, true, true, 0.1));
        assert_eq!(large(&session), 0.5);
        assert!(!session.arrange(&cfg, true, true, 0.1) && large(&session) == 1.);
        session.arrange(&cfg, false, true, 0.1);
        // In a menu the button does nothing.
        session.arrange(&cfg, true, false, 0.1);
        session.arrange(&cfg, false, true, 0.1);
        assert_eq!(large(&session), 1.);
        session.arrange(&cfg, true, true, 0.2);
        assert_eq!(large(&session), 0.);
    }

    #[test]
    fn wiiu_mouse_touches_on_either_screen() {
        use super::super::retro_layout::Layout;
        use egui::{Context, Event, PointerButton, RawInput, Rect, pos2};
        let ctx = Context::default();
        let image = Rect::from_min_max(pos2(0., 0.), pos2(640., 720.));
        let uv = Rect::from_min_max(pos2(0., 0.), pos2(1., 1.));
        let mut session = Session {
            shared: Arc::new(Shared { wii_u: true, ..Default::default() }),
            game: PathBuf::new(), gamepad: psx::Gamepad::new(),
            worker: None, mouse_armed: false,
            overlay: Default::default(), inset: (false, 0.), glove: [0.5; 2],
        };
        let layout = Screens { layout: Layout::Default, ..Default::default() };
        *session.shared.touch.lock().unwrap() = layout.touch(layout.plan(1280).as_ref());
        let frame = |s: &mut Session, events: Vec<Event>| {
            let input = RawInput { screen_rect: Some(image), events, focused: true, ..Default::default() };
            let _ = ctx.run_ui(input, |ui| s.input(ui, Some((image, uv))));
            *s.shared.pointer.lock().unwrap()
        };
        let click = |pos, pressed| Event::PointerButton {
            pos, button: PointerButton::Primary, pressed, modifiers: Default::default(),
        };
        let (tv, pad) = (pos2(320., 180.), pos2(160., 540.));
        frame(&mut session, vec![Event::PointerMoved(tv)]);
        assert_eq!(frame(&mut session, vec![click(tv, true)]), Some([0.5, 0.5]));
        assert_eq!(frame(&mut session, vec![click(tv, false)]), None);
        frame(&mut session, vec![Event::PointerMoved(pad)]);
        assert_eq!(frame(&mut session, vec![click(pad, true)]), Some([0.25, 0.5]));
        // A line follows the mouse until the button is up.
        assert_eq!(frame(&mut session, vec![Event::PointerMoved(pos2(480., 630.))]), Some([0.75, 0.75]));
        assert_eq!(frame(&mut session, vec![click(pad, false)]), None);
        // Beside the picture there is nothing to touch.
        assert!(session.pointer_at((image, uv), pos2(700., 100.)).is_none());
    }

    #[test]
    fn wii_mouse_aims_clicks_and_yields_to_the_stick() {
        use egui::{Context, Event, PointerButton, RawInput, Rect, pos2};
        let ctx = Context::default();
        let image = Rect::from_min_max(pos2(0., 0.), pos2(640., 480.));
        let uv = Rect::from_min_max(pos2(0., 0.), pos2(1., 1.));
        let mut session = Session {
            shared: Arc::new(Shared { wii: true, ..Default::default() }),
            game: PathBuf::new(), gamepad: psx::Gamepad::new(),
            worker: None, mouse_armed: false,
            overlay: Default::default(), inset: (false, 0.), glove: [0.5; 2],
        };
        let frame = |s: &mut Session, events: Vec<Event>| {
            let input = RawInput { screen_rect: Some(image), events, focused: true, ..Default::default() };
            let _ = ctx.run_ui(input, |ui| s.input(ui, Some((image, uv))));
            let aim = *s.shared.pointer.lock().unwrap();
            let clicked = s.shared.input.lock().unwrap().buttons & aruangcx::buttons::A != 0;
            (aim, clicked)
        };
        let pos = image.center();
        let click = |pressed| Event::PointerButton {
            pos, button: PointerButton::Primary, pressed, modifiers: Default::default(),
        };
        frame(&mut session, vec![Event::PointerMoved(pos2(10., 10.))]);
        let center = Some([0.5, 0.5]);
        assert_eq!(frame(&mut session, vec![Event::PointerMoved(pos)]), (center, false));
        assert_eq!(frame(&mut session, vec![click(true)]), (center, true));
        assert_eq!(frame(&mut session, vec![click(false)]), (center, false));
        // One host pixel is enough to move the pointer.
        let next = pos + egui::vec2(1., 0.);
        assert_eq!(frame(&mut session, vec![Event::PointerMoved(next)]), (Some([321. / 640., 0.5]), false));
        session.gamepad.router.sticks[0] = [1., 0.];
        assert_eq!(frame(&mut session, vec![]), (None, false));
        session.gamepad.router.sticks[0] = [0., 0.];
        assert_eq!(frame(&mut session, vec![]), (None, false));
        assert_eq!(frame(&mut session, vec![Event::PointerGone]), (None, false));
        // With a Nunchuk the left stick walks while the mouse keeps aiming.
        // Only the right stick takes over.
        *session.shared.grip.lock().unwrap() = Grip::Nunchuk;
        frame(&mut session, vec![Event::PointerMoved(pos2(10., 10.))]);
        assert_eq!(frame(&mut session, vec![Event::PointerMoved(pos)]), (center, false));
        session.gamepad.router.sticks[0] = [1., 0.];
        assert_eq!(frame(&mut session, vec![]), (center, false));
        session.gamepad.router.sticks[1] = [0., 1.];
        assert_eq!(frame(&mut session, vec![]), (None, false));
        assert_eq!(session.shared.input.lock().unwrap().stick, [255, 128]);
        assert_eq!(session.shared.input.lock().unwrap().c_stick, [128, 255]);
    }

    #[test]
    fn only_games_that_need_a_nunchuk_get_one() {
        for id in [b"SB4E", b"SB4P", b"RMGP", b"RZDP", b"RM3E", b"R3ME", b"RFCP", b"R2VP", b"SOUE"] {
            assert!(needs_nunchuk(id));
        }
        // Mario Kart Wii, Tatsunoko vs. Capcom and an empty drive.
        for id in [b"RMCP", b"STKE", b"\0\0\0\0"] {
            assert!(!needs_nunchuk(id));
        }
    }

    #[test]
    fn a_remote_held_across_feels_like_a_gamepad() {
        use aruangcx::buttons as g;
        use aruanpsx::buttons as b;
        for (id, grip) in [
            (b"R7PP", Grip::Both), (b"SMNP", Grip::Sideways), (b"SF8E", Grip::Sideways),
            (b"RMGP", Grip::Nunchuk), (b"RMCP", Grip::Upright), (b"STKE", Grip::Upright),
            (b"REXP", Grip::Wheel),
            (b"\0\0\0\0", Grip::Upright),
        ] {
            assert_eq!(Grip::of(id), grip);
            assert_eq!(grip.rest().is_some(), !matches!(grip, Grip::Upright | Grip::Nunchuk));
        }
        let press = |grip, held: u16, stick, key: Option<egui::Key>| {
            let down = |k| Some(k) == key;
            let mut pad = controller(held, stick, [0.; 2], down);
            let way = sideways_controls(&mut pad, grip, held, down);
            assert_eq!((pad.stick, pad.triggers[1]), ([128; 2], 0));
            (pad.buttons, way)
        };
        // The stick, the d-pad and the keys do the same, also at an angle.
        for (dpad, stick, key, button) in [
            (b::UP, [0., 1.], egui::Key::W, g::RIGHT),
            (b::RIGHT, [1., 0.], egui::Key::D, g::DOWN),
            (b::DOWN, [0., -1.], egui::Key::S, g::LEFT),
            (b::LEFT, [-1., 0.], egui::Key::A, g::UP),
        ] {
            for grip in [Grip::Sideways, Grip::Both] {
                assert_eq!(press(grip, dpad, [0.; 2], None).0, button);
                assert_eq!(press(grip, 0, stick, None).0, button);
                assert_eq!(press(grip, 0, [0.; 2], Some(key)).0, button);
            }
        }
        assert_eq!(press(Grip::Sideways, 0, [0.7, 0.7], None).0, g::DOWN | g::RIGHT);
        // A resting stick is none, and the d-pad wins against it.
        assert_eq!(press(Grip::Both, 0, [0.1, -0.1], None), (0, [0.; 2]));
        assert_eq!(press(Grip::Both, b::LEFT, [1., 0.], None), (g::UP, [-1., 0.]));
        let faces = [b::CROSS, b::SQUARE, b::CIRCLE, b::TRIANGLE];
        for (grip, native) in [(Grip::Sideways, [g::Y, g::X, g::A, g::B]), (Grip::Both, [g::A, g::X, g::Y, g::B])] {
            assert_eq!(faces.map(|face| press(grip, face, [0.; 2], None).0), native);
        }
        for (held, native) in [
            (b::R1, g::C), (b::R2, g::C), (b::L2, g::L), (b::START, g::START),
            (b::SELECT, g::MINUS), (b::SELECT | b::START, g::HOME), (b::L1, 0),
        ] {
            assert_eq!(press(Grip::Sideways, held, [0.; 2], None).0, native);
        }
        // A wheel is turned with either stick, and only the d-pad presses directions.
        let turn = |grip, main, c| {
            let mut pad = controller(0, main, c, |_| false);
            sideways_controls(&mut pad, grip, 0, |_| false);
            (pad.buttons, pad.c_stick)
        };
        for (stick, tilt) in [
            ([0., 0.], [128, 128]), ([1., 0.], [128, 1]), ([-1., 0.], [128, 255]),
            ([0., 1.], [255, 128]), ([0., -1.], [0, 128]),
        ] {
            assert_eq!(turn(Grip::Wheel, stick, [0.; 2]).1, tilt);
            assert_eq!(turn(Grip::Wheel, [0.; 2], stick), (0, tilt));
            assert_eq!(turn(Grip::Sideways, [0.; 2], stick), (0, tilt));
        }
        assert_eq!(press(Grip::Wheel, b::UP, [0.; 2], None).0, g::RIGHT);
        for (held, stick, buttons) in [
            (0, [1., 0.], 0), (0, [0.7, 0.7], 0), (0, [0., 1.], g::RIGHT), (0, [0.1, -1.], g::LEFT),
            (b::CROSS, [1., 0.], g::Y), (b::CROSS, [0., 1.], g::Y), (b::SQUARE, [0., -1.], g::X),
        ] {
            assert_eq!(press(Grip::Wheel, held, stick, None).0, buttons);
        }
    }

    #[test]
    fn the_left_stick_moves_the_glove_of_a_game_with_pointing_menus() {
        use egui::{Context, Event, RawInput, Rect, pos2};
        let ctx = Context::default();
        let image = Rect::from_min_max(pos2(0., 0.), pos2(640., 480.));
        let uv = Rect::from_min_max(pos2(0., 0.), pos2(1., 1.));
        let mut session = Session {
            shared: Arc::new(Shared { wii: true, grip: Mutex::new(Grip::Both), ..Default::default() }),
            game: PathBuf::new(), gamepad: psx::Gamepad::new(),
            worker: None, mouse_armed: false,
            overlay: Default::default(), inset: (false, 0.), glove: [0.5; 2],
        };
        let mut time = 0.;
        let mut frame = |s: &mut Session, stick: [f32; 2], events: Vec<Event>| {
            time += 0.05;
            s.gamepad.router.sticks[0] = stick;
            let input = RawInput {
                screen_rect: Some(image), events, focused: true, time: Some(time), ..Default::default()
            };
            let _ = ctx.run_ui(input, |ui| s.input(ui, Some((image, uv))));
            s.shared.pointer.lock().unwrap().unwrap()
        };
        assert_eq!(frame(&mut session, [0.; 2], vec![]), [0.5; 2]);
        let mut last = [0.5; 2];
        for _ in 0..4 {
            let at = frame(&mut session, [1., 1.], vec![]);
            assert!(at[0] > last[0] && at[1] < last[1], "{at:?}");
            last = at;
        }
        // It stays where the stick left it and never leaves the picture.
        assert_eq!(frame(&mut session, [0.; 2], vec![]), last);
        for _ in 0..200 {
            last = frame(&mut session, [1., 1.], vec![]);
        }
        assert_eq!(last, [0.98, 0.02]);
        // The mouse takes over, and the stick goes on from there.
        frame(&mut session, [0.; 2], vec![Event::PointerMoved(pos2(10., 10.))]);
        assert_eq!(frame(&mut session, [0.; 2], vec![Event::PointerMoved(pos2(320., 240.))]), [0.5; 2]);
        assert_eq!(frame(&mut session, [0.; 2], vec![]), [0.5; 2]);
        assert!(frame(&mut session, [-1., 0.], vec![])[0] < 0.5);
        // Nobody plays: the remote rests and does not see the screen.
        session.release_input();
        assert!(session.shared.pointer.lock().unwrap().is_none());
    }

    #[test]
    fn nunchuk_controls_cover_the_whole_remote() {
        use aruangcx::buttons as g;
        use aruanpsx::buttons as b;
        let press = |held: u16, key: Option<egui::Key>| {
            let down = |k| Some(k) == key;
            let digital = held & !aruanps2::pad::BTN_L3;
            let mut pad = controller(digital, [0.; 2], [0.; 2], down);
            nunchuk_controls(&mut pad, held, down);
            (pad.buttons, pad.triggers)
        };
        assert_eq!(press(b::L1, None), (g::C, [0, 0]));
        assert_eq!(press(b::L2, None), (g::L, [255, 0]));
        assert_eq!(press(b::R1, None), (g::Z, [0, 0]));
        assert_eq!(press(b::R2, None), (g::R, [0, 255]));
        assert_eq!(press(b::SELECT, None).0, g::MINUS);
        assert_eq!(press(b::START, None).0, g::START);
        assert_eq!(press(b::SELECT | b::START, None).0, g::HOME);
        assert_eq!(press(aruanps2::pad::BTN_L3, None).0, g::TILT);
        assert_eq!(press(0, Some(egui::Key::T)), (g::C, [0, 0]));
        assert_eq!(press(0, Some(egui::Key::Backspace)).0, g::MINUS);
        assert_eq!(press(0, Some(egui::Key::H)).0, g::HOME);
        assert_eq!(press(0, Some(egui::Key::F)).0, g::TILT);
    }

    #[test]
    fn gamecube_steers_while_accelerating() {
        for (x, expected) in [(-0.75, 32), (0.75, 223)] {
            let pad = controller(aruanpsx::buttons::CROSS, [x, 0.], [0.; 2], |_| false);
            assert_eq!(pad.stick, [expected, 128]);
            assert_eq!(pad.buttons, aruangcx::buttons::A);
        }
    }

    #[test]
    fn gamecube_axes_and_trigger_clicks() {
        use aruangcx::buttons as g;
        use aruanpsx::buttons as b;
        let pad = controller(b::CROSS | b::L1 | b::R1, [-1., 1.], [1., 0.], |_| false);
        assert_eq!(pad.stick, [0, 255]);
        assert_eq!(pad.c_stick, [255, 128]);
        assert_eq!(pad.buttons, g::A | g::Z);
        assert_eq!(pad.triggers, [0, 128]);
        let pad = controller(b::L1 | b::R2, [0.; 2], [0.; 2], |key| {
            matches!(key, egui::Key::Q | egui::Key::K)
        });
        assert_eq!(pad.buttons, g::L | g::R);
        assert_eq!(pad.triggers, [255, 255]);
        assert_eq!(pad.c_stick, [128, 0]);
    }

    fn wait_for(mut condition: impl FnMut() -> bool) {
        let start = Instant::now();
        while !condition() {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "GameCube worker timed out"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn gamecube_worker_saves_and_restores_while_paused() {
        let dir = std::env::temp_dir().join(format!("aes-gcn-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let game = dir.join("loop.dol");
        let mut dol = vec![0u8; 260];
        for (off, value) in [
            (0, 256u32),
            (0x48, 0x80003100),
            (0x90, 4),
            (0xe0, 0x80003100),
            (256, 0x48000000),
        ] {
            dol[off..off + 4].copy_from_slice(&value.to_be_bytes());
        }
        fs::write(&game, dol).unwrap();
        let shared = Arc::new(Shared::default());
        let state = shared.clone();
        let path = game.clone();
        let job = std::thread::spawn(move || run(&path, &state, false, None));
        wait_for(|| shared.loaded.load(Relaxed) || job.is_finished());
        assert!(!job.is_finished());
        shared.paused.store(true, Relaxed);
        *shared.request.lock().unwrap() = Some(psx::StateReq::Save(2));
        let result = || {
            wait_for(|| shared.notice.lock().unwrap().is_some() || job.is_finished());
            shared.notice.lock().unwrap().take().unwrap()
        };
        assert_eq!(result(), "State saved to slot 2");
        let file = psx::state_path(&game, 2);
        let bytes = fs::read(&file).unwrap();
        let (png, state) = psx::unpack_state(&bytes);
        assert!(png.unwrap().starts_with(b"\x89PNG"));
        assert!(!state.is_empty());
        let seq = shared.frames.lock().unwrap().seq;
        *shared.request.lock().unwrap() = Some(psx::StateReq::Load(2));
        assert_eq!(result(), "State loaded from slot 2");
        wait_for(|| shared.frames.lock().unwrap().seq > seq);
        *shared.request.lock().unwrap() = Some(psx::StateReq::Load(psx::QUICK_STATE));
        assert_eq!(result(), "No quick save yet");
        *shared.request.lock().unwrap() = Some(psx::StateReq::Save(psx::QUICK_STATE));
        assert_eq!(result(), "Quick state saved");
        let quick = psx::state_path(&game, psx::QUICK_STATE);
        assert!(quick.exists());
        *shared.request.lock().unwrap() = Some(psx::StateReq::Load(psx::QUICK_STATE));
        assert_eq!(result(), "Quick state loaded");
        assert_eq!(fs::read(&file).unwrap(), bytes);
        fs::remove_file(quick).unwrap();
        shared.dump.store(true, Relaxed);
        let msg = result();
        let dump = PathBuf::from(msg.strip_prefix("GameCube dump saved to ").unwrap());
        assert_eq!(
            dump.parent(),
            Some(std::env::temp_dir().join("aes_gcn_dumps").as_path())
        );
        for file in ["frame.png", "core.state", "efb.png", "depth.png"] {
            assert!(dump.join(file).is_file());
        }
        shared.stop.store(true, Relaxed);
        job.join().unwrap().unwrap();
        fs::remove_dir_all(dump).unwrap();
        fs::remove_file(file).unwrap();
        fs::remove_file(game).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn unreadable_gamecube_disc_keeps_the_embedded_error() {
        let game = std::env::temp_dir().join(format!("aes-missing-{}.nkit.iso", std::process::id()));
        let mut emu = super::super::EmuView::new();
        emu.loaded_key = Some(super::super::GCN_SECTION.into());
        emu.launch(&crate::settings::Emulation::default(), &game);
        let session = emu.launch_rx.take().unwrap()
            .recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        let super::super::Session::Gcn(s) = session else { panic!("wrong handler") };
        wait_for(|| s.finished());
        assert!(s.load_error().unwrap().contains("AruanGCX"));
    }

    #[test]
    #[ignore = "requires AES_GCX_MEDIA, AES_GCN_TEST_ROOT and AES_GCX_SECTION"]
    fn gcx_launch_and_capture() {
        let root = bios_root().unwrap();
        let game = PathBuf::from(std::env::var_os("AES_GCX_MEDIA").unwrap());
        let mut emu = super::super::EmuView::new();
        emu.loaded_key = Some(std::env::var("AES_GCX_SECTION").unwrap());
        emu.launch(&crate::settings::Emulation::default(), &game);
        let session = emu.launch_rx.take().unwrap().recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        let super::super::Session::Gcn(s) = session else { panic!("wrong handler") };
        let target: u64 = std::env::var("AES_GCX_PRESENTATIONS").unwrap().parse().unwrap();
        let start = Instant::now();
        let buttons = std::env::var("AES_GCX_BUTTONS").unwrap_or_default();
        let input: Vec<(u64, u16)> = buttons.split(',').filter_map(|pair| {
            let (at, bits) = pair.split_once('=')?;
            Some((at.parse().unwrap(), u16::from_str_radix(bits, 16).unwrap()))
        }).collect();
        loop {
            assert!(!s.finished(), "{:?}", s.load_error());
            let f = s.frames().lock().unwrap();
            let at = f.seq;
            if at >= target {
                image::save_buffer(root.join("frame.png"), &f.rgba, f.w as u32, f.h as u32, image::ColorType::Rgba8).unwrap();
                break;
            }
            s.shared.input.lock().unwrap().buttons = input.iter()
                .find(|(n, _)| (*n..*n + 8).contains(&at)).map_or(0, |x| x.1);
            drop(f);
            assert!(start.elapsed() < Duration::from_secs(120));
            std::thread::sleep(Duration::from_millis(2));
        }
        s.stop();
        wait_for(|| s.finished());
        assert!(s.shared.error.lock().unwrap().is_none());
    }

    #[test]
    #[ignore = "requires AES_GCN_GAME and a GPU"]
    fn gamecube_disc_through_default_handler() {
        let _gpu_guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();
        let game = PathBuf::from(std::env::var_os("AES_GCN_GAME").unwrap());
        let mut emu = super::super::EmuView::new();
        emu.loaded_key = Some(super::super::GCN_SECTION.into());
        emu.launch(&crate::settings::Emulation::default(), &game);
        let session = emu
            .launch_rx
            .take()
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap();
        let super::super::Session::Gcn(s) = session else {
            panic!("wrong handler")
        };
        let mut opts = RenderOpts::default();
        for scale in [1, 4] {
            opts.gcn_upscale = scale;
            s.configure(&opts);
            let start = Instant::now();
            let first = s.frames().lock().unwrap().seq;
            loop {
                assert!(!s.finished(), "{:?}", s.load_error());
                {
                    let f = s.frames().lock().unwrap();
                    if f.seq >= first + 12
                        && s.gpu_active()
                        && s.active_upscale() == u32::from(scale)
                        && f.w >= 512 * scale as usize
                        && f.rgba
                            .chunks_exact(4)
                            .step_by(101)
                            .any(|p| p[..3].iter().any(|&v| v > 48))
                    {
                        eprintln!(
                            "AruanGCX GPU {scale}x: {}x{}, {} presentations after {:?}",
                            f.w,
                            f.h,
                            f.seq,
                            start.elapsed()
                        );
                        break;
                    }
                    assert!(
                        start.elapsed() < Duration::from_secs(150),
                        "no visible {scale}x GPU frame, seq={}, {}x{}, gpu={}",
                        f.seq,
                        f.w,
                        f.h,
                        s.gpu_active()
                    );
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        if let Some(message) = s.take_state_msg() {
            eprintln!("GameCube startup: {message}");
        }
        s.stop();
        wait_for(|| s.finished());
        assert!(s.shared.error.lock().unwrap().is_none());
    }
}
