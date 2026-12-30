#![windows_subsystem = "windows"]

mod album_row;
mod apl;
mod about;
mod audio;
mod audio_ui;
mod carousel;
mod channel_import;
mod album_feed;
mod disc_group;
mod edge_border;
mod emoji;
mod emulation;
mod equalizer;
mod exe_icon;
mod gpu_recovery;
mod home_dock;
mod icons;
mod input_gate;
mod library;
mod logo;
mod meta_cache;
mod mini;
#[cfg(all(unix, not(target_os = "macos")))]
mod mpris;
#[cfg(all(unix, not(target_os = "macos")))]
mod miniwin;
mod paint;
mod particles;
mod search_pill;
mod remote;
mod companion;
mod settings;
mod shelves;
mod taskbar;
mod shadertoy;
mod shared_tex;
mod spectrum_bar;
mod stream_resolve;
mod tag_editor;
mod transport;
mod updater;
mod url_prompt;
mod waveform_bar;
mod widgets;
mod youtube;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Layout, PointerButton, Pos2,
    Rect, ResizeDirection, Sense, Shape, Stroke, StrokeKind, UiBuilder, Vec2, ViewportCommand,
};
use eframe::egui_wgpu;

/// Handle passed into `ui_body`: the floating Wayland mini window on
/// unix/Wayland builds, `()` everywhere else (legacy resize path).
#[cfg(all(unix, not(target_os = "macos")))]
type MiniParam<'a> = Option<&'a mut miniwin::MiniWin>;
#[cfg(not(all(unix, not(target_os = "macos"))))]
type MiniParam<'a> = ();

const CORNER_RADIUS: u8 = 10;
/// MainTopBar's declared height (virtual px, rendered at 1/ScaleFactor).
pub(crate) const TITLE_BAR_HEIGHT: f32 = 70.0;
/// The mini shell's bar height — the chrome band is 50 units and the
/// few below it read as free space over the gradient; content starts
/// under that so the playlist keeps most of the reclaimed space.
pub(crate) const MINI_TITLE_BAR_HEIGHT: f32 = 56.0;
/// Height of the mini bar's packed chrome band (logo, buttons,
/// separator line) — the bar zone keeps `MINI_TITLE_BAR_HEIGHT` so the
/// strip under the separator stays free space + window-drag area.
pub(crate) const MINI_CHROME_HEIGHT: f32 = 50.0;
const RESIZE_BORDER: f32 = 8.0;
/// Seconds for one full fade-out -> fade-in view transition.
const NAV_FADE_SECS: f32 = 0.55;
/// Height of the albums strip at the bottom of the Music view
/// (Lacrima's MusicListView Height=266), scaled by ui_scale().
const ALBUM_ROW_H: f32 = 266.0;
const ALBUM_ROW_MARGIN_BOTTOM: f32 = 10.0;

fn shelf_separator(s: f32, alpha: f32) -> Stroke {
    Stroke::new(s.max(1.0), Color32::from_white_alpha((51.0 * alpha) as u8))
}

/// Reserve the controls first, so collapsing the tiles never moves their toggle.
fn split_footer(area: Rect, height: f32) -> (Rect, Rect) {
    let y = (area.bottom() - height).max(area.top());
    (Rect::from_min_max(area.min, Pos2::new(area.right(), y)),
     Rect::from_min_max(Pos2::new(area.left(), y), area.max))
}

fn album_row_rect(content: Rect, s: f32) -> Rect {
    let h = ALBUM_ROW_H * s;
    let margin = ALBUM_ROW_MARGIN_BOTTOM * s;
    Rect::from_min_max(
        Pos2::new(content.min.x, content.max.y - margin - h),
        Pos2::new(content.max.x, content.max.y - margin),
    )
}

/// Merge the persisted virtual albums into the list (deduped by dir).
/// Created and .apl-imported albums are the same record — neither is a
/// filesystem result, so waiting for scan completion left their slots
/// empty the whole walk.
fn merge_virtual_albums(albums: &mut Vec<library::Album>, lib: &settings::Library) {
    for ia in &lib.virtual_albums {
        if albums.iter().any(|a| a.dir.to_string_lossy() == ia.dir) {
            continue;
        }
        let urls = lib.url_items.get(&ia.dir).cloned().unwrap_or_default();
        let mut a = library::Album::virtual_album(&ia.dir, ia.title.clone(), &urls);
        normalize_scanned_album(lib, &mut a);
        albums.push(a);
    }
}

/// Apply the persisted per-album overlays to a freshly scanned album:
/// url cover layers + count (the scanner can't see url items), the
/// Rename Album display-title override, and the deleted-track
/// exclusion so card deletions survive rescans.
fn normalize_scanned_album(lib: &settings::Library, a: &mut library::Album) {
    let dir = a.dir.to_string_lossy().into_owned();
    let urls = lib.url_items.get(&dir).cloned().unwrap_or_default();
    // "Add Files" extras — the scanner never saw them; mirror the
    // persisted list so the tile's count/covers include them before
    // the first persist_url_items of the session.
    a.added = lib
        .added_items
        .get(&dir)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(std::path::PathBuf::from)
        .collect();
    // Folder albums' scan covers carry no url thumbs — merge persisted
    // url items into the fan layers.
    let web: Vec<library::CoverSrc> = urls
        .iter()
        .filter_map(|u| library::CoverSrc::web_for(u))
        .collect();
    if let Some(t) = lib.album_titles.get(&dir) {
        a.title = t.clone();
    }
    if let Some(ex) = lib.excluded_tracks.get(&dir) {
        a.tracks
            .retain(|t| !ex.iter().any(|s| s == t.to_string_lossy().as_ref()));
    }
    // After the exclusions — the fan rebuild reads `a.tracks`.
    a.sync_url_covers(web, urls.len());
}

/// Smoothstep ease-in-out: slow start and end, no hard velocity changes.
fn ease(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Main,
    Emulation,
    Music,
    Recomp,
}

impl View {
    /// Order matches the first three main menu entries; the gear icon
    /// opens the settings overlay instead of navigating.
    const SUB_VIEWS: [View; 3] = [View::Emulation, View::Recomp, View::Music];

    fn name(self) -> &'static str {
        match self {
            View::Main => "Main",
            View::Emulation => "Emulation",
            View::Music => "Music",
            View::Recomp => "Re/Decompilation",
        }
    }
}

/// View navigation with a fade-out/fade-in transition: the current view
/// fades out (0 -> 0.5), then the target fades in (0.5 -> 1.0).
enum Nav {
    Settled(View),
    Fading { from: View, to: View, t: f32 },
}

impl Nav {
    fn allows_widget_menu(&self, interactive: bool, mini: bool) -> bool {
        interactive && !mini && matches!(self, Nav::Settled(View::Main))
    }

    fn alpha(&self, v: View) -> f32 {
        match self {
            Nav::Settled(cur) => (v == *cur) as u8 as f32,
            Nav::Fading { from, to, t } => {
                if *t < 0.5 {
                    if v == *from {
                        1.0 - ease(t * 2.0)
                    } else {
                        0.0
                    }
                } else if v == *to {
                    ease((t - 0.5) * 2.0)
                } else {
                    0.0
                }
            }
        }
    }

    /// The view we're heading to (used for the back button).
    fn target(&self) -> View {
        match self {
            Nav::Settled(v) => *v,
            Nav::Fading { to, .. } => *to,
        }
    }

    fn request(&mut self, v: View) {
        if self.target() == v {
            return;
        }
        let from = match self {
            Nav::Settled(cur) => *cur,
            Nav::Fading { from, to, t } => {
                if *t > 0.5 {
                    *to
                } else {
                    *from
                }
            }
        };
        *self = Nav::Fading {
            from,
            to: v,
            t: 0.0,
        };
    }

    fn advance(&mut self, dt: f32) {
        if let Nav::Fading { to, t, .. } = self {
            *t += dt / NAV_FADE_SECS;
            if *t >= 1.0 {
                *self = Nav::Settled(*to);
            }
        }
    }
}

/// Boot timing — stage timestamps appended to
/// `<data_root>/boot.log` (truncated each launch) so startup
/// regressions are diagnosable instead of guessed at.
static BOOT_T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

pub(crate) fn boot_mark(stage: &str) {
    let (Some(t0), Some(dir)) = (BOOT_T0.get(), settings::data_root()) else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("boot.log"))
    {
        use std::io::Write;
        let _ = writeln!(
            f,
            "{:>7.1}ms  {}",
            t0.elapsed().as_secs_f64() * 1000.0,
            stage
        );
    }
}

// Lock outside the data folder so first-run migration can still rename it.
// The OS releases the lock on exit, including a crash. Never unlink the file
// while another launch could already have it open.
fn instance_lock(relaunch: bool) -> std::io::Result<Option<std::fs::File>> {
    let dir = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir);
    std::fs::create_dir_all(&dir)?;
    let file = std::fs::OpenOptions::new().create(true).truncate(false)
        .read(true).write(true).open(dir.join("AES_Oxide.lock"))?;
    let start = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) if relaunch
                && start.elapsed() < std::time::Duration::from_secs(30) =>
                std::thread::sleep(std::time::Duration::from_millis(100)),
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}

fn main() -> eframe::Result<()> {
    // Staged self-update helper: this process IS the downloaded
    // `AES-Oxide.new` — wait for the parent to release the installed
    // binary, swap ourselves in, relaunch, exit. Never reaches egui.
    let mut args = std::env::args();
    let mode = args.nth(1);
    if mode.as_deref() == Some("--apply-update") {
        if let Some(target) = args.next() {
            updater::apply_update_helper(std::path::Path::new(&target));
        }
    }
    let recovering = mode.as_deref() == Some(gpu_recovery::RESTART_ARG);
    if recovering {
        // Let the old process release its audio, graphics and file handles.
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    let relaunch = recovering || mode.as_deref() == Some("--after-update");
    let _instance = match instance_lock(relaunch) {
        Ok(Some(file)) => file,
        Ok(None) => {
            #[cfg(windows)]
            taskbar::activate_existing();
            return Ok(());
        }
        Err(e) => {
            rfd::MessageDialog::new().set_title("AES Oxide")
                .set_description(format!("Could not lock AES Oxide for this user. {e}"))
                .set_level(rfd::MessageLevel::Error).show();
            return Ok(());
        }
    };
    let _ = BOOT_T0.set(std::time::Instant::now());
    updater::startup_cleanup();
    // First-run rebrand migration — mandatory (no skip): the existing
    // AES_Rustified data root is renamed to AES_Oxide before anything
    // else touches it. A plain native dialog is enough; nothing of the
    // app is running yet so the rename can't race our own writes.
    if settings::legacy_data_pending() {
        rfd::MessageDialog::new()
            .set_title("AES Oxide")
            .set_description(
                "AES Oxide found existing data from AES_Rustified.\n\n\
                 Your settings, emulators and caches will be migrated\n\
                 to the new AES_Oxide folder now.",
            )
            .set_buttons(rfd::MessageButtons::Ok)
            .set_level(rfd::MessageLevel::Info)
            .show();
        if let Err(e) = settings::migrate_data_root() {
            rfd::MessageDialog::new()
                .set_title("AES Oxide")
                .set_description(&format!(
                    "Data migration failed:\n{e}\n\n\
                     The app will start with a fresh AES_Oxide folder."
                ))
                .set_buttons(rfd::MessageButtons::Ok)
                .set_level(rfd::MessageLevel::Error)
                .show();
        }
    }
    if let Some(dir) = settings::data_root() {
        let _ = std::fs::write(dir.join("boot.log"), "");
    }
    gpu_recovery::install(settings::data_root(), recovering);
    boot_mark(if recovering { "main enter after GPU recovery" } else { "main enter" });
    // Paired phones can reload while the graphics device is still starting.
    aes_companion::set_diagnostics(emulation::xenia::session_log);
    aes_companion::init(settings::data_root());
    let settings = settings::load();
    boot_mark("settings loaded");
    // DX12 only — the zero-copy WGC interop imports D3D11 shared
    // textures through wgpu's DX12 backend; on Vulkan the import
    // silently can't happen and capture falls back to the CPU
    // mirror. Everything else (egui, shadertoys, capture shaders)
    // runs fine on DX12. Off Windows the default backend selection
    // (Vulkan/GL) applies — there is no capture embed there.
    let mut wgpu_options = eframe::egui_wgpu::WgpuConfiguration::default();
    if cfg!(windows) {
        if let eframe::egui_wgpu::WgpuSetup::CreateNew(cn) = &mut wgpu_options.wgpu_setup {
            cn.instance_descriptor.backends = eframe::wgpu::Backends::DX12;
            let descriptor = cn.device_descriptor.clone();
            cn.device_descriptor = std::sync::Arc::new(move |adapter| {
                let mut desc = descriptor(adapter);
                let limits = adapter.limits();
                desc.required_limits.max_buffer_size = limits.max_buffer_size.min(1 << 30);
                desc.required_limits.max_storage_buffer_binding_size =
                    limits.max_storage_buffer_binding_size.min(1 << 30);
                desc.required_limits.max_storage_buffers_per_shader_stage =
                    limits.max_storage_buffers_per_shader_stage;
                desc
            });
        }
    }

    // The persisted shell mode picks the window geometry: the mini
    // player keeps its own rect and smaller size floor so the normal
    // window's size survives a round-trip through mini mode. Window
    // position is session-only — every launch centers.
    // Only the opt-in Wayland subsurface mini (miniwin.rs) keeps the
    // toplevel at the NORMAL geometry; everywhere else the window
    // itself is the mini's size.
    #[cfg(all(unix, not(target_os = "macos")))]
    let subsurface_mini =
        std::env::var_os("WAYLAND_DISPLAY").is_some() && miniwin::enabled();
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    let subsurface_mini = false;
    let (inner, min, pos) = initial_window_geometry(&settings.window, subsurface_mini);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("AES Oxide")
        // Wayland/X11 window identity — the compositor resolves the
        // taskbar/dock icon by matching this against a .desktop file
        // of the same name (with_icon is ignored on Wayland).
        .with_app_id("aes-oxide")
        // Taskbar/alt-tab icon (the file icon comes from app.rc).
        .with_icon(
            eframe::icon_data::from_png_bytes(include_bytes!("../assets/AES.png"))
                .expect("embedded app icon"),
        )
        .with_inner_size(inner)
        .with_min_inner_size(min)
        .with_decorations(false)
        .with_transparent(true);
    if let Some((x, y)) = pos {
        viewport = viewport.with_position(Pos2::new(x, y));
    }
    let native_options = eframe::NativeOptions {
        wgpu_options,
        viewport,
        ..Default::default()
    };

    boot_mark("run_native enter");
    let result = eframe::run_native(
        "AES Oxide",
        native_options,
        Box::new(move |cc| {
            boot_mark("creation ctx (window+wgpu device ready)");
            if let Some(rs) = &cc.wgpu_render_state {
                let i = rs.adapter.get_info();
                gpu_recovery::watch(&rs.device, &i);
                // The window owns this queue. wgpu waits for an empty queue
                // inside Surface::configure, so a concurrent submission from
                // a core can turn a resize into a fatal GpuWaitTimeout.
                // GEN and NEX create their own GPU devices without a host.
                boot_mark(&format!(
                    "wgpu adapter: {} backend={:?} type={:?}",
                    i.name, i.backend, i.device_type
                ));
            }
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            // Defer WM_DPICHANGED while a size/move is in progress —
            // winit's mid-drag SetWindowPos is what stalls the window
            // when crossing differently-scaled monitors.
            #[cfg(windows)]
            win_dpi_defer::install(cc);
            Ok(Box::new(AesRustApp::new(cc, settings)))
        }),
    );
    gpu_recovery::shutdown();
    if let Err(err) = &result {
        gpu_recovery::native_error(err);
    }
    boot_mark("exit: native teardown complete");
    result
}

// The reference library occupies about 2350 × 1660 layout units. Viewport
// dimensions are already in DPI-adjusted points. Fit both axes, with a
// physical-pixel floor for text on smaller displays. Round only the final
// percentage to avoid generating a new set of font sizes on every pixel.
const MIN_UI_PERCENT: f32 = 25.;

fn auto_ui_percent(size: Vec2, ppp: f32) -> f32 {
    let fit = (size.x / 2350.).min(size.y / 1660.);
    let readable = 0.48 / ppp.max(1.);
    (100. * fit.max(readable)).round().clamp(MIN_UI_PERCENT, 100.)
}

fn migrate_ui_scale(ui: &mut settings::Ui, dpi: f32) {
    // Older versions saved a manual multiplier of 1 even on untouched
    // installations. Preserve explicit adjustments at their last actual size.
    let old = ui.scale_factor.take();
    let offset = ui.scale_manual.take();
    let base = dpi.clamp(1., 2.);
    let changed = offset.map_or_else(
        || old.is_some_and(|f| (f - base).abs() > 0.001),
        |m| (m - 1.).abs() > 0.001,
    );
    if ui.scale_percent.is_none() && changed {
        let factor = old.unwrap_or_else(|| base * offset.unwrap_or(1.));
        ui.scale_percent = Some(100. / factor.clamp(1., 3.));
    }
    ui.scale_percent = ui.scale_percent.filter(|n| n.is_finite())
        .map(|p| p.clamp(MIN_UI_PERCENT, 100.));
}

/// The mode switch's geometry swap has landed: the window is within
/// a few points of the target shell size.
fn switch_size_applied(size: Vec2, target: Vec2) -> bool {
    (size.x - target.x).abs() < 4.0 && (size.y - target.y).abs() < 4.0
}

/// Whether the live window size may be mirrored into the current
/// shell's settings slot. `since_switch` is the time since a mode
/// switch applied its geometry (None = no switch pending), `from` the
/// window size before it. Mirroring resumes once the window reaches
/// the target size, or after 1.5 s at a size the compositor chose
/// (clamped to a min size / screen). A window still at the OLD
/// shell's size never counts: the resize was ignored (Wayland drops
/// it while the window is maximized or tiled), and mirroring then
/// wrote the old shell's size into the new slot — both modes ended
/// up with one size. It resumes when the user resizes.
fn size_mirror_ready(size: Vec2, target: Vec2, from: Vec2, since_switch: Option<f32>) -> bool {
    match since_switch {
        None => true,
        Some(t) => {
            switch_size_applied(size, target) || (t >= 1.5 && !switch_size_applied(size, from))
        }
    }
}

/// Re-send the switch's resize: every 0.25 s for the first 3 s while
/// the window lacks the target size. winit's Wayland backend drops a
/// size request made while the last configure is maximized or tiled —
/// the un-maximize sent in the same frame lands later, so the first
/// request was lost and the window kept the other shell's size.
fn switch_resend_due(size: Vec2, target: Vec2, since_switch: f32, since_sent: f32) -> bool {
    !switch_size_applied(size, target) && since_switch < 3.0 && since_sent >= 0.25
}

/// A mode switch waiting for its geometry (see `size_mirror_ready`).
struct SwitchSettle {
    at: std::time::Instant,
    /// The window size before the switch.
    from: Vec2,
    /// Last time the target size was sent.
    sent: std::time::Instant,
    /// The switch resized the window (not the Wayland subsurface).
    resize: bool,
    wayland: bool,
    saw_target: bool,
    floor: SwitchFloor,
}

#[derive(PartialEq)]
enum SwitchFloor {
    Normal,
    Raised,
    Restored,
}

impl SwitchSettle {
    fn ready(&mut self, size: Vec2, target: Vec2, elapsed: f32) -> bool {
        if self.wayland {
            // A client resize can reach egui before a pending compositor
            // configure restores the old geometry. Keep the saved target
            // intact through that race, but allow a new manual size.
            self.saw_target |= switch_size_applied(size, target);
            if self.saw_target && elapsed < 1.5 {
                return !switch_size_applied(size, target)
                    && !switch_size_applied(size, self.from);
            }
        }
        size_mirror_ready(size, target, self.from, Some(elapsed))
    }

    fn retry_min(&self, size: Vec2, target: Vec2, min: Vec2, elapsed: f32) -> Vec2 {
        // A tiled Wayland window can ignore request_inner_size entirely.
        // Advertise the larger minimum for one retry interval so the
        // compositor can negotiate the expansion. Never pin a user resize.
        if self.wayland && self.floor == SwitchFloor::Normal && elapsed < 1.0
            && switch_size_applied(size, self.from)
        {
            return Vec2::new(
                if size.x < target.x { target.x } else { min.x },
                if size.y < target.y { target.y } else { min.y },
            );
        }
        min
    }
}

/// Launch geometry `(inner size, min size, position)`. The persisted
/// shell mode picks it: the mini player keeps its own rect and smaller
/// size floor so the normal window's size survives a round-trip.
/// `subsurface_mini` (the opt-in Wayland floating mini) keeps the
/// toplevel at the normal rect — the mini paints in a subsurface.
fn initial_window_geometry(
    w: &settings::Window,
    subsurface_mini: bool,
) -> (Vec2, Vec2, Option<(f32, f32)>) {
    if w.mini && !subsurface_mini {
        (
            Vec2::new(
                w.mini_width.max(mini::MIN_SIZE.x),
                w.mini_height.max(mini::MIN_SIZE.y),
            ),
            mini::MIN_SIZE,
            w.mini_x.zip(w.mini_y),
        )
    } else {
        (
            Vec2::new(w.width.max(360.0), w.height.max(260.0)),
            Vec2::new(360.0, 260.0),
            w.x.zip(w.y),
        )
    }
}

/// The usable screen rect (work area — minus taskbar/docked bars) in
/// egui points. Windows answers via `SPI_GETWORKAREA`, which returns
/// the primary monitor's work area in physical pixels; other platforms
/// fall back to egui's full `monitor_size`.
fn work_area_rect(ctx: &egui::Context) -> Option<Rect> {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct RcWork {
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
        }
        unsafe extern "system" {
            fn SystemParametersInfoW(
                ui_action: u32,
                ui_param: u32,
                pv_param: *mut RcWork,
                win_ini: u32,
            ) -> i32;
        }
        const SPI_GETWORKAREA: u32 = 0x0030;
        let mut rc = RcWork {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // Physical px -> egui points: viewport positions/sizes are all
        // in points (OuterPosition multiplies by pixels_per_point).
        if unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut rc, 0) } != 0 {
            let ppp = ctx.pixels_per_point();
            return Some(Rect::from_min_max(
                Pos2::new(rc.left as f32 / ppp, rc.top as f32 / ppp),
                Pos2::new(rc.right as f32 / ppp, rc.bottom as f32 / ppp),
            ));
        }
    }
    ctx.input(|i| i.viewport().monitor_size)
        .map(|m| Rect::from_min_size(Pos2::ZERO, m))
}

/// Win32 WM_DPICHANGED deferral. winit's handler answers a DPI change
/// with `SetWindowPos` to preserve the window's LOGICAL size — inside
/// the OS move modal loop that resize fights the drag (the jerky or
/// hard-stopped monitor crossing, with the window visibly growing and
/// shrinking as the majority monitor flips). This subclass swallows
/// WM_DPICHANGED while a size/move is in progress and replays the
/// latest one on WM_EXITSIZEMOVE, so the DPI rescale + winit resize
/// land right after the drop instead of mid-drag.
#[cfg(windows)]
mod win_dpi_defer {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, HTCAPTION, IDC_ARROW, LoadCursorW, SetCursor, WINDOWPOS,
        WM_DPICHANGED, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_NCLBUTTONDOWN,
        WM_SETCURSOR, WM_WINDOWPOSCHANGING,
    };

    // Single root window — process-wide state is fine.
    static IN_MOVE: AtomicBool = AtomicBool::new(false);
    static CAPTION_DRAG: AtomicBool = AtomicBool::new(false);

    pub(super) fn caption_dragging() -> bool {
        CAPTION_DRAG.load(Ordering::Relaxed)
    }

    fn show_arrow() -> bool {
        let Ok(cursor) = (unsafe { LoadCursorW(None, IDC_ARROW) }) else { return false };
        unsafe { SetCursor(Some(cursor)) };
        true
    }

    /// The stashed DPICHANGED wparam (new DPI); the message's suggested
    /// rect is intentionally NOT kept — winit anchors the resize to it,
    /// and the stashed top-left would teleport the window back to
    /// wherever the mid-drag flip fired. The replay builds a rect at
    /// the window's settled position instead.
    static PENDING: Mutex<Option<WPARAM>> = Mutex::new(None);
    /// Armed while a DPI change is being forwarded: winit scales the
    /// window by the DPI ratio to preserve its LOGICAL size, but this
    /// app's UI holds a constant PHYSICAL size across DPIs (the
    /// interior density compensation), so the window must keep its
    /// physical size too. The WM_WINDOWPOSCHANGING clamp pins the
    /// geometry to this rect — the grown size never exists, rather
    /// than growing visibly and snapping back.
    static CLAMP: Mutex<Option<RECT>> = Mutex::new(None);

    unsafe extern "system" fn proc(
        hwnd: HWND,
        umsg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _uidsubclass: usize,
        _dwrefdata: usize,
    ) -> LRESULT {
        match umsg {
            // winit releases capture before starting a native drag. Its synthetic
            // mouse move at (0, 0) can otherwise select the top-left resize grip.
            WM_NCLBUTTONDOWN if wparam.0 == HTCAPTION as usize => {
                CAPTION_DRAG.store(true, Ordering::Relaxed);
                show_arrow();
                let result = unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) };
                CAPTION_DRAG.store(false, Ordering::Relaxed);
                return result;
            }
            WM_SETCURSOR if caption_dragging() && show_arrow() => return LRESULT(1),
            WM_ENTERSIZEMOVE => IN_MOVE.store(true, Ordering::Relaxed),
            WM_EXITSIZEMOVE => {
                IN_MOVE.store(false, Ordering::Relaxed);
                // Forward the exit first so winit clears its own
                // in-size-move marker (its DPI handler applies a
                // cursor-bias while that marker is set), then inject
                // the stashed DPI change at the settled rect.
                let out = unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) };
                if let Some(wp) = PENDING.lock().unwrap().take() {
                    let mut rc = RECT::default();
                    let _ = unsafe { GetWindowRect(hwnd, &mut rc) };
                    *CLAMP.lock().unwrap() = Some(rc);
                    unsafe {
                        DefSubclassProc(hwnd, WM_DPICHANGED, wp, LPARAM(&mut rc as *mut RECT as isize));
                    }
                    *CLAMP.lock().unwrap() = None;
                }
                return out;
            }
            WM_DPICHANGED if IN_MOVE.load(Ordering::Relaxed) => {
                *PENDING.lock().unwrap() = Some(wparam);
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                // Stationary flip (a display-settings change, not a
                // drag): same keep-physical-size treatment — capture
                // the rect, let winit update its scale factor, veto
                // the resize through the geometry clamp.
                let mut rc = RECT::default();
                let _ = unsafe { GetWindowRect(hwnd, &mut rc) };
                *CLAMP.lock().unwrap() = Some(rc);
                let out = unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) };
                *CLAMP.lock().unwrap() = None;
                return out;
            }
            WM_WINDOWPOSCHANGING => {
                // Only armed while a DPI change is forwarded: pin the
                // geometry to the settled rect. winit's own SetWindowPos
                // then applies the unchanged rect — the DPI resize is
                // vetoed before it ever reaches the screen.
                if let Some(rc) = *CLAMP.lock().unwrap() {
                    let wp = unsafe { &mut *(lparam.0 as *mut WINDOWPOS) };
                    wp.x = rc.left;
                    wp.y = rc.top;
                    wp.cx = rc.right - rc.left;
                    wp.cy = rc.bottom - rc.top;
                }
            }
            _ => {}
        }
        unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
    }

    fn root_hwnd(window: &impl raw_window_handle::HasWindowHandle) -> Option<HWND> {
        let raw_window_handle::RawWindowHandle::Win32(win) = window.window_handle().ok()?.as_raw()
            else { return None };
        Some(HWND(win.hwnd.get() as *mut core::ffi::c_void))
    }

    fn center_origin(work: RECT, outer: RECT) -> (i32, i32) {
        let dx = (work.right - work.left) - (outer.right - outer.left);
        let dy = (work.bottom - work.top) - (outer.bottom - outer.top);
        (work.left + (dx.max(0) + 1) / 2, work.top + (dy.max(0) + 1) / 2)
    }

    /// Keep both rectangles in physical pixels, including on mixed-DPI desktops.
    pub fn center_window(window: &impl raw_window_handle::HasWindowHandle) -> bool {
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITORINFO, MONITOR_DEFAULTTONEAREST, MonitorFromWindow,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            IsIconic, IsZoomed, SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
        };
        let Some(hwnd) = root_hwnd(window) else { return false };
        let mut info = MONITORINFO::default();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let mut outer = RECT::default();
        unsafe {
            if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
                return true;
            }
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if !GetMonitorInfoW(monitor, &mut info).as_bool() || GetWindowRect(hwnd, &mut outer).is_err() {
                return false;
            }
            let (x, y) = center_origin(info.rcWork, outer);
            (outer.left, outer.top) == (x, y) ||
                SetWindowPos(hwnd, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE).is_ok()
        }
    }

    #[test]
    fn pinned_launch_centers_outer_window_above_taskbar() {
        let outer = RECT { left: 432, top: 128, right: 3117, bottom: 2016 };
        let work = RECT { left: 0, top: 0, right: 3840, bottom: 2016 };
        assert_eq!(center_origin(work, outer), (578, 64));
        let secondary = RECT { left: -3840, top: 144, right: 0, bottom: 2160 };
        assert_eq!(center_origin(secondary, outer), (-3262, 208));
    }

    /// Subclass the root winit window — `SetWindowSubclass` keeps
    /// winit's own proc untouched and forwards through it.
    pub fn install(cc: &eframe::CreationContext<'_>) {
        let Some(hwnd) = root_hwnd(cc) else { return };
        let _ = unsafe { SetWindowSubclass(hwnd, Some(proc), 0xA25_0DF1, 0) };
    }
}

/// Toggle borderless fullscreen. `Fullscreen` alone leaves the
/// undecorated-window drop shadow enabled — winit's WM_NCCALCSIZE then
/// still pushes the client area down 1px (`rgrc[0].top += 1`), leaving a
/// thin transparent strip across the top of the screen. egui-winit only
/// re-evaluates the shadow (egui issue #8399) on `Decorations` commands,
/// so one rides along as a companion — sent AFTER Fullscreen so it sees
/// the new state (`window.fullscreen()` flips synchronously). The window
/// is already borderless, so `Decorations(false)` itself changes nothing.
/// What the title bar's fullscreen button enters.
#[derive(Debug, PartialEq)]
enum FsTarget {
    EmuGame,
    DecompGame,
    Window,
}

/// With a game on screen in its view, the title bar's fullscreen button
/// does what a double-click on the picture does — the GAME goes
/// fullscreen, not the app UI. Anywhere else it fullscreens the window.
fn fullscreen_target(view: View, emu_shown: bool, decomp_shown: bool) -> FsTarget {
    match view {
        View::Emulation if emu_shown => FsTarget::EmuGame,
        View::Recomp if decomp_shown => FsTarget::DecompGame,
        _ => FsTarget::Window,
    }
}

pub(crate) fn set_fullscreen(ctx: &egui::Context, on: bool) {
    if on {
        let from = ctx.input(|i| i.viewport().outer_rect);
        let to = from.and_then(|f| monitor_rect(ctx, f.center()));
        if let (Some(from), Some(to)) = (from, to) {
            if (to.size() - from.size()).length() > 4.0 {
                // Inflate: animate outer pos + inner size up to the
                // monitor rect over ~180ms, then hand winit real
                // fullscreen — the flip itself is invisible since
                // the geometry already covers the display.
                ctx.data_mut(|d| {
                    d.insert_temp(fs_restore_id(), from);
                    d.insert_temp(
                        fs_anim_id(),
                        FsInflate {
                            from,
                            to,
                            entering: true,
                            at: std::time::Instant::now(),
                        },
                    );
                });
                ctx.request_repaint();
                return;
            }
        }
    } else {
        // Exiting mid-inflate cancels the grow — its completion must
        // not send Fullscreen(true) back in.
        ctx.data_mut(|d| d.remove::<FsInflate>(fs_anim_id()));
    }
    ctx.send_viewport_cmd(ViewportCommand::Fullscreen(on));
    ctx.send_viewport_cmd(ViewportCommand::Decorations(false));
    if !on {
        // winit restores the geometry saved when Fullscreen(true)
        // landed — the monitor-size rect the inflate ended at — so
        // the user's own rect comes from our stash, then eases back
        // down as a normal window (the deflate).
        let restore = ctx.data_mut(|d| d.get_temp::<Rect>(fs_restore_id()));
        let is_fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        if let (Some(from), Some(to)) =
            (ctx.input(|i| i.viewport().outer_rect), restore)
        {
            if is_fs {
                ctx.data_mut(|d| {
                    d.insert_temp(
                        fs_anim_id(),
                        FsInflate {
                            from,
                            to,
                            entering: false,
                            at: std::time::Instant::now(),
                        },
                    );
                });
                ctx.request_repaint();
            }
        }
    }
}

/// In-flight fullscreen inflate/deflate — geometry eases `from`→`to`;
/// on completion the entering arm sends the real Fullscreen command,
/// the exiting arm just snaps the last step (already windowed).
#[derive(Clone, Copy)]
struct FsInflate {
    from: Rect,
    to: Rect,
    entering: bool,
    at: std::time::Instant,
}

fn fs_anim_id() -> egui::Id {
    egui::Id::unique("fs_inflate_anim")
}
/// The pre-fullscreen window rect — kept after entry so the exit
/// deflate can return to the user's own geometry (winit only
/// remembers the inflated monitor rect).
fn fs_restore_id() -> egui::Id {
    egui::Id::unique("fs_inflate_restore")
}
const FS_ANIM_DUR: f32 = 0.18;

/// Per-frame driver — runs in `logic` so it ticks even while the
/// window is occluded. Testable: `now` is injected.
fn fs_inflate_tick(ctx: &egui::Context, now: std::time::Instant) {
    let Some(a) = ctx.data_mut(|d| d.get_temp::<FsInflate>(fs_anim_id())) else {
        return;
    };
    let t = (now - a.at).as_secs_f32() / FS_ANIM_DUR;
    if t >= 1.0 {
        ctx.data_mut(|d| d.remove::<FsInflate>(fs_anim_id()));
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(a.to.min));
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(a.to.size()));
        if a.entering {
            // Geometry already covers the monitor — the real
            // fullscreen flip lands invisibly on top.
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
            ctx.send_viewport_cmd(ViewportCommand::Decorations(false));
        } else {
            ctx.data_mut(|d| d.remove::<Rect>(fs_restore_id()));
        }
        return;
    }
    let e = 1.0 - (1.0 - t).powi(3); // ease-out cubic
    let pos = a.from.min + (a.to.min - a.from.min) * e;
    let size = a.from.size() + (a.to.size() - a.from.size()) * e;
    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos));
    ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
    ctx.request_repaint();
}

/// The monitor rect (in egui points) of the display `p` sits on.
/// Windows answers via MonitorFromPoint+rcMonitor — multi-monitor
/// safe; other platforms fall back to egui's monitor_size centered
/// on the window (right for the primary display, best-effort for
/// secondary).
fn monitor_rect(ctx: &egui::Context, p: Pos2) -> Option<Rect> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST, MonitorFromPoint,
        };
        let ppp = ctx.pixels_per_point();
        let mon: HMONITOR = unsafe {
            MonitorFromPoint(
                POINT {
                    x: (p.x * ppp).round() as i32,
                    y: (p.y * ppp).round() as i32,
                },
                MONITOR_DEFAULTTONEAREST,
            )
        };
        if !mon.is_invalid() {
            let mut mi = MONITORINFO::default();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool() {
                return Some(Rect::from_min_max(
                    Pos2::new(
                        mi.rcMonitor.left as f32 / ppp,
                        mi.rcMonitor.top as f32 / ppp,
                    ),
                    Pos2::new(
                        mi.rcMonitor.right as f32 / ppp,
                        mi.rcMonitor.bottom as f32 / ppp,
                    ),
                ));
            }
        }
    }
    ctx.input(|i| i.viewport().monitor_size)
        .map(|m| Rect::from_center_size(p, m))
}

/// In-flight normal ⇄ mini switch: the content fades to black in its
/// own window, the shell flips and the geometry commands fire once
/// fully dark, then the veil lifts over the new shell — the black
/// hold ends the moment the OS has applied the target rect, so a
/// slow resize can't leave stale content visible and a fast one
/// doesn't stall on black.
struct ModeSwitch {
    at: std::time::Instant,
    /// Flag flipped + target geometry sent (at full black).
    swapped: bool,
    /// Fade-in anchor — set once the applied inner size matches the
    /// target (or the hold cap hits).
    done: Option<std::time::Instant>,
}

struct AesRustApp {
    companion: companion::Bridge,
    #[cfg(windows)]
    remote_tray: Option<emulation::host::Tray>,
    /// SMTC (global media keys + system flyout) and the taskbar
    /// button's thumbnail toolbar / song progress bar.
    media: taskbar::Media,
    icons: icons::MenuIcons,
    menu_scales: [f32; 4],
    centered: bool,
    #[cfg(windows)]
    check_launch_position: Option<std::time::Instant>,
    /// Armed by the title-bar switch button; drives the crossfade.
    mode_switch: Option<ModeSwitch>,
    /// When the last mode switch applied its geometry — the size mirror
    /// stays off until the window reaches the new shell's size (see
    /// `size_mirror_ready`).
    switch_settle: Option<SwitchSettle>,
    wayland: bool,
    /// Wayland-only floating mini window (subsurface + private egui
    /// context). None on X11/Windows — they keep the resize path.
    #[cfg(all(unix, not(target_os = "macos")))]
    miniwin: Option<miniwin::MiniWin>,
    /// MiniWin construction is attempted once — a None there (X11,
    /// missing globals) must not retry every frame.
    #[cfg(all(unix, not(target_os = "macos")))]
    miniwin_tried: bool,
    /// The last session's open album, queued for reopen once the scan
    /// lands (or immediately when no scan runs at all).
    restore_album: Option<String>,
    shadertoy: Option<shadertoy::Shadertoy>,
    logo: logo::TitleLogo,
    lacrima: particles::LacrimaParticles,
    clock: widgets::ClockWidget,
    /// The turntable widget (Lacrima's PlayerCompositionControl): spinning
    /// cover disc, circular seek ring, play/pause tonearm.
    player_widget: widgets::PlayerWidget,
    /// Lacrima's PlayerInfo widget — title/artist/album + the
    /// "position / duration" line, docked above the main menu.
    player_info: widgets::PlayerInfoWidget,
    shader_widget: widgets::ShaderWidget,
    /// The playing track's cover as an egui texture — the vinyl label
    /// and the mini slot's art. DISPLAYED art only: a fresh track's
    /// cover stages in `palette_pending` and lands here at the same
    /// promotion as its palette (playback actually audible).
    playing_cover: Option<PlayingCover>,
    widget_edit: bool,
    settings: settings::Settings,
    nav: Nav,
    about: Option<about::Show>,
    about_gpu: Option<egui_wgpu::RenderState>,
    settings_open: bool,
    settings_tab: usize,
    last_save: std::time::Instant,
    albums: Vec<library::Album>,
    album_row: album_row::AlbumRow,
    album_rx: Option<std::sync::mpsc::Receiver<library::Album>>,
    /// Dirs seen in the in-flight scan — on completion, list entries
    /// absent here (folders deleted from disk since the last scan)
    /// are dropped instead of lingering forever.
    scan_seen: std::collections::HashSet<String>,
    /// Created lazily on first play — errors (no output device) just
    /// leave it None.
    player: Option<audio::AudioPlayer>,
    waveform: audio::waveform::Overview,
    waveform_rx: Option<std::sync::mpsc::Receiver<audio::waveform::Overview>>,
    /// Flag the previous generation checks so stale results are dropped.
    waveform_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    waveform_loading: bool,
    waveform_bar: waveform_bar::WaveformBar,
    /// Trailing-silence length of the playing track in seconds,
    /// measured off the completed waveform (Lacrima's
    /// _trailingSilenceSeconds — 0 disables the early advance).
    trailing_silence_s: f64,
    /// When playback first entered the trailing-silence region — the
    /// SilenceAdvanceDelayMs countdown before the track ends early.
    silence_entered: Option<std::time::Instant>,
    transport: transport::Transport,
    spectrum: spectrum_bar::SpectrumBar,
    /// Dominant colors of the playing album's cover — the bar gradient
    /// when Spectrum.CoverColors is on (Lacrima's
    /// UseMusicSpectrumCoverColors -> GetDominantColorGradient). This
    /// is the DISPLAYED palette — `palette_fade` eases it toward each
    /// committed target so track changes fade instead of snap.
    spectrum_colors: Option<Vec<Color32>>,
    /// A track palette staged for a track that isn't audibly playing
    /// yet — promotes via `palette_promote`, then fades in.
    palette_pending: Option<PendingPalette>,
    /// `player.load_gen()` snapshot taken when `palette_pending` was
    /// armed — the promote gate compares against it to know the
    /// decode thread applied THIS open (not a stale one).
    palette_gen: u64,
    recent_track: Option<(Option<u64>, shelves::Entry)>,
    /// The running palette crossfade (see PaletteFade).
    palette_fade: Option<PaletteFade>,
    search: search_pill::SearchPill,
    album_search: search_pill::SearchPill,
    /// The loaded album's track view (Lacrima's CoverItems +
    /// CompositionCoverControl — carousel / card grid modes).
    carousel: carousel::Carousel,
    /// Tag metadata arriving for the loaded album's tracks.
    track_info_rx: Option<std::sync::mpsc::Receiver<Vec<library::TrackInfo>>>,
    /// "Edit Metadata" modal overlay (Lacrima's OpenMetadataCommand).
    tag_editor: tag_editor::TagEditor,
    /// "Add Url"/"Add Playlist" prompt overlay (Lacrima's
    /// IsAddUrlPopupOpen / IsAddPlaylistPopupOpen popups).
    url_prompt: url_prompt::UrlPrompt,
    /// Background stream resolution for a pending URL-item play —
    /// Lacrima's ResolveMediaSourceAsync -> PlayFile hop. Carries the
    /// item path so stale results (user clicked away meanwhile) drop.
    resolve_rx: Option<std::sync::mpsc::Receiver<(std::path::PathBuf, Result<String, String>)>>,
    /// load_gen latched when an end-of-track advance fires — the end
    /// check must not re-evaluate until the next source has actually
    /// applied (its run_decoder bumps the generation), otherwise a
    /// stale Finished latch or an early end_hit on the old source
    /// fires a SECOND advance and skips a track.
    end_armed_gen: Option<u64>,
    /// Active playlist expansion or YouTube channel import.
    playlist_rx: Option<channel_import::Import>,
    feeds: album_feed::Manager,
    /// Online metadata for freshly added url items (pairs with path).
    url_info_rx: Vec<InfoReceiver>,
    /// Throttled batched stream-duration backfill — items missing a
    /// duration get offered from the url_info drain (covers adds,
    /// album opens and rescans through one point).
    dur_loader: library::DurLoader,
    /// Now-playing cover decoded on a worker — url items fetch over
    /// http, so the decode can't happen on the UI thread.
    playing_cover_rx:
        Option<std::sync::mpsc::Receiver<(std::path::PathBuf, Option<egui::ColorImage>)>>,
    /// Opened album's top cover decoded on a worker — pairs with the
    /// album dir so a stale result (user opened another album) drops.
    /// Web covers fetch over the network; decoding them on the UI
    /// thread froze the whole view for seconds.
    album_cover_rx: Option<std::sync::mpsc::Receiver<(String, Option<egui::ColorImage>)>>,
    /// Path currently loaded in the player — drives the playing-item
    /// glow and the top-left track info overlay.
    playing_track: Option<std::path::PathBuf>,
    /// Tracks queued to start — ui() pushes user-initiated plays here
    /// and `tick_playback` (App::logic) drains + starts them so the
    /// same machinery runs while the window is minimized, where ui()
    /// never executes.
    pending_play: Vec<std::path::PathBuf>,
    /// Which view owns the current selection — the albums strip or
    /// the loaded album's cards. The Delete key routes here only, so
    /// a stale highlight in the other view can never delete
    /// (Lacrima's per-ListBox selection scope).
    sel_owner: SelOwner,
    /// Same owner routing for the Emulation view — `Albums` is the
    /// console-section strip, `Cards` the loaded section's games.
    emu_sel_owner: SelOwner,
    /// Alt-tap detection for the cover-layout cycle — Alt is a
    /// modifier, not a Key event, so the handler watches its edge
    /// and requires a clean press→release (no other key, window
    /// focused) so Alt+Tab can never fire it.
    alt_down: bool,
    alt_clean: bool,
    /// Switch-style "exit fullscreen?" confirmation — see
    /// `FsExitPrompt`.
    fs_exit: FsExitPrompt,
    /// Self-update check/prompt/job — see `AppUpd`.
    upd: AppUpd,
    /// Item/album delete confirmation — same dialog style.
    del_prompt: DeletePrompt,
    /// Transient bottom-of-content notice ("Album already added"
    /// after an Open Folder re-pick) — (text, egui-time expiry).
    notice: Option<(String, f64)>,
    /// "Close emulator?" confirmation — same dialog again.
    emu_close: EmuClosePrompt,
    /// "Exit application?" confirmation — the main menu's Esc.
    app_exit: AppExitPrompt,
    /// "Update shadertoys?" — ambiguous disk/embedded diffs at launch.
    shader_upd: ShaderUpdPrompt,
    /// Re/Decompilation catalog view — install/update state for the
    /// curated project list.
    decomp: emulation::decomp::DecompView,
    /// Emulation view state — section strip, item search, active
    /// section (prototype; ROM items land later).
    emu: emulation::EmuView,
    started: std::time::Instant,
    last_ui_scale: f32,
    preview_dirty: bool,
}

/// Selection owner for Delete-key routing — set by whichever view
/// last saw a user selection gesture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SelOwner {
    None,
    Albums,
    Cards,
}

/// Resolves which emulation surface owns the keyboard this frame —
/// the requested owner clamped by what's actually navigable: a
/// collapsed section strip can't take keys, an empty card view falls
/// back to the strip, and with nothing touched yet a loaded section's
/// cards win (the same default as the audio view's arrow routing).
fn emu_key_owner(sel: SelOwner, list_open: bool, has_items: bool) -> SelOwner {
    match sel {
        SelOwner::Albums => {
            if list_open {
                SelOwner::Albums
            } else if has_items {
                SelOwner::Cards
            } else {
                SelOwner::None
            }
        }
        SelOwner::Cards => {
            if has_items {
                SelOwner::Cards
            } else if list_open {
                SelOwner::Albums
            } else {
                SelOwner::None
            }
        }
        SelOwner::None => {
            if has_items {
                SelOwner::Cards
            } else if list_open {
                SelOwner::Albums
            } else {
                SelOwner::None
            }
        }
    }
}

/// The Switch-style exit-fullscreen confirmation: a translucent veil
/// over the live content and a centered dialog. Esc again or Cancel
/// closes it (staying fullscreen); Exit/Enter confirms.
#[derive(Default)]
struct FsExitPrompt {
    open: bool,
    /// 0 = Exit, 1 = Cancel — Tab/arrows toggle, hover follows.
    sel: usize,
    /// Painted fade 0..1 — trails `open` so the veil and dialog fade
    /// OUT instead of snapping off when the prompt closes.
    vis: f32,
    /// Exit confirmed — fullscreen leaves once the fade completes.
    pending_exit: bool,
}

/// Self-update state — startup check result → "update available"
/// prompt (same confirm dialog as fullscreen-exit), then the running
/// download/apply job. The Updates tab reuses `releases`/`job`.
#[derive(Default)]
struct AppUpd {
    /// Startup latest-release check (spawned once when
    /// `updates.check_on_start` is on).
    check_rx: Option<std::sync::mpsc::Receiver<Result<Option<updater::Release>, String>>>,
    /// Newer-than-installed release that triggered/triggered the prompt.
    latest: Option<updater::Release>,
    /// Updates-tab release list (stable + pre) fetched on demand.
    rels_rx: Option<std::sync::mpsc::Receiver<Result<Vec<updater::Release>, String>>>,
    releases: Option<Vec<updater::Release>>,
    /// Fetch error the tab shows instead of the list.
    rels_err: Option<String>,
    /// Prompt dialog — open/vis/sel mirror FsExitPrompt.
    open: bool,
    vis: f32,
    sel: usize,
    /// Running download+stage job; `Some` flips the dialog to its
    /// progress view and applies the update on success.
    job: Option<updater::Shared>,
}

impl FsExitPrompt {
    fn begin(&mut self, ctx: &egui::Context) {
        self.sel = 0;
        self.open = true;
        self.pending_exit = false;
        ctx.request_repaint();
    }
}

/// The same Switch-style confirmation for closing a running emulator
/// — Ctrl+Q, Esc's session branch, the band's power button and the
/// capture menu's "Close Emulator" all land here instead of stopping
/// directly. Unlike fs_exit, Cancel is the focused default: this one
/// kills the game session.
#[derive(Default)]
struct EmuClosePrompt {
    open: bool,
    /// 0 = Close, 1 = Cancel — Tab/arrows toggle, hover follows.
    sel: usize,
    /// Painted fade 0..1 — trails `open` like fs_exit's.
    vis: f32,
    /// Close confirmed — the session stops once the fade completes.
    pending_stop: bool,
    /// The Re/Decomp view's session prompted instead of the
    /// emulator's — same dialog, different owner + label.
    decomp: bool,
}

impl EmuClosePrompt {
    fn begin(&mut self, ctx: &egui::Context) {
        self.decomp = false;
        self.sel = 1; // safe default: Cancel focused
        self.open = true;
        self.pending_stop = false;
        ctx.request_repaint();
    }

    /// Same prompt, aimed at the running re/decomp game session.
    fn begin_decomp(&mut self, ctx: &egui::Context) {
        self.begin(ctx);
        self.decomp = true;
    }
}

/// The same Switch-style confirmation for quitting the app — the
/// main menu's Esc lands here (there's nothing left to go back to).
/// Cancel is the focused default: confirming exits the process,
/// killing any emulator session still running.
#[derive(Default)]
struct AppExitPrompt {
    open: bool,
    /// 0 = Exit, 1 = Cancel — Tab/arrows toggle, hover follows.
    sel: usize,
    /// Painted fade 0..1 — trails `open` like fs_exit's.
    vis: f32,
    /// Exit confirmed — the window closes once the fade completes.
    pending_exit: bool,
}

impl AppExitPrompt {
    fn begin(&mut self, ctx: &egui::Context) {
        self.sel = 1; // safe default: Cancel focused
        self.open = true;
        self.pending_exit = false;
        ctx.request_repaint();
    }
}

/// Startup prompt for ambiguous shadertoy diffs — files whose disk
/// copies diverge from the embedded set without being provable app
/// seeds (edited or unknown origin). Pristine seeds refresh silently
/// inside `Shadertoy::new`; only these ask, since overwriting could
/// clobber local shader work. Confirming rewrites the disk copies
/// with the marked embedded sources and invalidates their pipelines;
/// dismissing keeps the local files until the next launch re-asks.
#[derive(Default)]
struct ShaderUpdPrompt {
    open: bool,
    sel: usize,
    vis: f32,
    names: Vec<String>,
}

/// What a delete confirmation guards — re-injected as the original
/// action on confirm so the handlers run unchanged. Clone: the mini
/// prompt keeps the pending payload in egui temp storage.
#[derive(Clone)]
enum PendingDelete {
    /// Carousel items (DeletePointedItem / selection Delete).
    Items(Vec<std::path::PathBuf>),
    /// Album-row dirs (DeleteFolder / selection Delete).
    Albums(Vec<String>),
    /// Emulation ROM items (the rom-mode card menu / Delete key).
    Roms(Vec<std::path::PathBuf>),
    /// Re/Decomp install — slug for the delete, name for the title.
    Decomp { slug: String, name: String },
}

/// The same Switch-style confirm dialog for deletes — the request is
/// stashed in `pending` while open; on confirm it lands in
/// `confirmed` and is consumed next frame.
#[derive(Default)]
struct DeletePrompt {
    open: bool,
    sel: usize,
    vis: f32,
    pending: Option<PendingDelete>,
    confirmed: Option<PendingDelete>,
}

impl DeletePrompt {
    fn request(&mut self, pending: PendingDelete, ctx: &egui::Context) {
        self.sel = 1; // safe default: Cancel focused
        self.pending = Some(pending);
        self.open = true;
        ctx.request_repaint();
    }

    fn dismiss(&mut self) {
        self.open = false;
        self.pending = None;
    }
}

/// `del_prompt` re-injects a confirmed delete *before* the view runs
/// each frame — the view's idle `Action::None` result must not
/// clobber it (the delete-confirm regression: Confirm deleted
/// nothing). A real action from the frame still wins.
fn or_row_action(pending: album_row::Action, frame: album_row::Action) -> album_row::Action {
    if matches!(frame, album_row::Action::None) {
        pending
    } else {
        frame
    }
}

/// Same rule for the Option-valued action channels (`delete_path`):
/// `None` from the view leaves a pending value alone.
fn or_pending<T>(pending: Option<T>, frame: Option<T>) -> Option<T> {
    frame.or(pending)
}

/// Whether a just-opened album's decoded top cover may drive the
/// spectrum/shadertoy palette: only while no track is loaded. A
/// playing (or restored-selected) item's own palette must survive
/// album switches — start_track/playing_cover_rx own it until the
/// next track starts.
fn album_palette_applies(still_loaded: bool, track_loaded: bool) -> bool {
    still_loaded && !track_loaded
}

/// Seconds a staged palette waits for audible frames before giving
/// up — a failed open never produces any, and the UI must not sit on
/// the previous track's colors forever.
const PALETTE_WAIT_S: f32 = 10.0;

/// Palette+art staged for a track that hasn't actually started
/// playing — see `palette_pending`/`palette_gen` on the app.
struct PendingPalette {
    /// The track it belongs to — promotion is keyed by path so a
    /// superseded stage (user clicked away meanwhile) can't land on
    /// the wrong track.
    path: std::path::PathBuf,
    /// The decoded cover — the shadertoy's iChannel1 art rides the
    /// same gate so a shader never mixes new art with the old
    /// palette.
    img: Option<egui::ColorImage>,
    /// dominant_colors(img) — None for no-art tracks: clearing the
    /// palette is gated on playback too.
    colors: Option<Vec<Color32>>,
    /// PlayerState::Playing observed while staged — distinguishes
    /// "load attempted and died" (promote on Stopped) from a stale
    /// Stopped that predates the stage (user stopped, then clicked a
    /// url item whose resolve is still in flight).
    saw_playing: bool,
    armed: std::time::Instant,
}

/// Seconds the palette crossfade takes — long enough to read as a
/// blend between covers, short enough to feel responsive.
const PALETTE_FADE_S: f32 = 0.45;

/// A running palette crossfade: `spectrum_colors` is lerped from → to
/// each frame; on completion it lands on `end` (None when the new
/// track has no art — `to` is the manual gradient then, so the fade
/// still has a destination and the handoff is seamless).
struct PaletteFade {
    from: Vec<Color32>,
    to: Vec<Color32>,
    end: Option<Vec<Color32>>,
    started: std::time::Instant,
}

/// Per-channel lerp between palettes; lengths may differ — the index
/// clamps to the last stop like the shadertoy uniform mapping.
fn lerp_palette(from: &[Color32], to: &[Color32], t: f32) -> Vec<Color32> {
    if from.is_empty() {
        return to.to_vec();
    }
    if to.is_empty() {
        return from.to_vec();
    }
    let n = from.len().max(to.len());
    (0..n)
        .map(|i| {
            let a = from[i.min(from.len() - 1)];
            let b = to[i.min(to.len() - 1)];
            Color32::from_rgb(
                (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t).round() as u8,
                (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t).round() as u8,
                (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t).round() as u8,
            )
        })
        .collect()
}

/// Commit a new palette: nothing playing → the colors land via the
/// crossfade; `colors` = None fades out to the manual gradient and
/// clears. The displayed palette keeps its own value so every
/// consumer (spectrum, mini wash, EQ tint) slides together.
fn commit_cover_palette(
    spectrum_colors: &mut Option<Vec<Color32>>,
    fade: &mut Option<PaletteFade>,
    shadertoy: &mut Option<shadertoy::Shadertoy>,
    gradient: &[[u8; 3]; 5],
    cover: Option<egui::ColorImage>,
) {
    let colors = cover
        .as_ref()
        .map(|i| spectrum_bar::dominant_colors(i, 3))
        .filter(|c| !c.is_empty());
    if let (Some(toy), Some(img)) = (shadertoy.as_mut(), cover.as_ref()) {
        toy.set_cover_image(img);
    }
    // Blend through the manual gradient whenever a side has no
    // palette — fading to "nothing" would pop to defaults.
    let to = colors.clone().unwrap_or_else(|| manual_gradient(gradient));
    let from = spectrum_colors
        .as_ref()
        .filter(|c| !c.is_empty())
        .cloned()
        .unwrap_or_else(|| manual_gradient(gradient));
    if from == to {
        // No visible blend — land immediately (the per-frame fade
        // driver pushes lerped palettes to the shader while running).
        if let (Some(toy), Some(c)) = (shadertoy.as_mut(), colors.as_deref()) {
            toy.set_palette(c);
        }
        *fade = None;
        *spectrum_colors = colors;
        return;
    }
    *fade = Some(PaletteFade {
        from,
        to,
        end: colors,
        started: std::time::Instant::now(),
    });
}

/// The configured manual gradient as colors — the visible fallback
/// whenever no cover palette applies, so fades from/to "no cover"
/// blend through it instead of popping.
fn manual_gradient(gradient: &[[u8; 3]; 5]) -> Vec<Color32> {
    gradient
        .map(|c| Color32::from_rgb(c[0], c[1], c[2]))
        .to_vec()
}

/// Whether a staged palette may promote now. The primary gate: the
/// decoder applied the staged track's source (`load_gen` advanced
/// past the open-time snapshot) AND the output callback consumed real
/// frames — audio is audible, not just open() called. The fallbacks:
/// `saw_playing` + Stopped covers loads that died mid-flight, the
/// armed timeout covers opens that never produce frames at all.
fn palette_promote(
    gen_snap: u64,
    load_gen: u64,
    pos_s: f64,
    state: audio::PlayerState,
    saw_playing: bool,
    armed_s: f32,
) -> bool {
    (load_gen != gen_snap && pos_s > 0.0)
        || (saw_playing && state == audio::PlayerState::Stopped)
        || armed_s > PALETTE_WAIT_S
}

/// Multi-album .apl export: two albums can sanitize to the same file
/// name — claim `base`, `base (2)`, `base (3)`, … first-come.
fn claim_export_name(base: &str, used: &mut std::collections::HashSet<String>) -> String {
    let mut name = base.to_string();
    let mut k = 2;
    while !used.insert(name.clone()) {
        name = format!("{base} ({k})");
        k += 1;
    }
    name
}

/// Albums holding URL items — the .apl-exportable set ("Export All
/// Playlists" writes one file per entry, selection-independent).
fn exportable_dirs(albums: &[library::Album]) -> Vec<String> {
    albums
        .iter()
        .filter(|a| a.url_count > 0)
        .map(|a| a.dir.to_string_lossy().into_owned())
        .collect()
}

/// The tile menu's export — same document as the cover-view export;
/// labels come from the loaded carousel when this album is open,
/// persisted urls otherwise. A single dir gets a save-file dialog;
/// several write one .apl per album into a picked folder.
fn export_playlists(
    dirs: &[String],
    albums: &[library::Album],
    carousel: &carousel::Carousel,
    settings: &settings::Settings,
) {
    let items_for = |dir: &str| -> Option<(String, Vec<apl::Item>)> {
        let i = albums.iter().position(|a| a.dir.to_string_lossy() == dir)?;
        let title = albums[i].title.clone();
        let items = if carousel.album_key() == Some(dir) {
            carousel.export_items()
        } else {
            settings
                .library
                .url_items
                .get(dir)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|url| apl::Item {
                    url,
                    ..Default::default()
                })
                .collect()
        };
        (!items.is_empty()).then_some((title, items))
    };
    let file_name_for = |title: &str| {
        let n = apl::sanitize_file_name(title);
        if n.is_empty() {
            "playlist".to_string()
        } else {
            n
        }
    };
    if dirs.len() == 1 {
        if let Some((title, items)) = items_for(&dirs[0]) {
            let file_name = file_name_for(&title);
            if let Some(file) = rfd::FileDialog::new()
                .set_title("Export Online Playlist")
                .set_file_name(format!("{file_name}.apl"))
                .add_filter("AES Online Playlist", &["apl"])
                .save_file()
            {
                if let Err(e) = apl::write(&file, &title, items) {
                    eprintln!("apl export failed: {e}");
                }
            }
        }
    } else if let Some(folder) = rfd::FileDialog::new()
        .set_title("Export Online Playlists")
        .pick_folder()
    {
        let mut used: std::collections::HashSet<String> = Default::default();
        for dir in dirs {
            let Some((title, items)) = items_for(dir) else {
                continue;
            };
            let name = claim_export_name(&file_name_for(&title), &mut used);
            let file = folder.join(format!("{name}.apl"));
            if let Err(e) = apl::write(&file, &title, items) {
                eprintln!("apl export failed: {e}");
            }
        }
    }
}

/// Load an album into the cover view — the strip's Opened action and
/// the transport play-fallback share this. The top cover feeds the
/// spectrum gradient + shadertoy palette, decoded on a worker (a Web
/// source is a network fetch — seconds — which used to freeze the
/// whole view); persisted url items append after the file tracks
/// (Lacrima's album Children contain both kinds).
fn open_album(
    album: &library::Album,
    settings: &mut settings::Settings,
    carousel: &mut carousel::Carousel,
    album_cover_rx: &mut Option<
        std::sync::mpsc::Receiver<(String, Option<egui::ColorImage>)>,
    >,
    url_info_rx: &mut Vec<InfoReceiver>,
) {
    if let Some(src) = album.covers.last().cloned() {
        let dir = album.dir.to_string_lossy().into_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("aes-album-cover".into())
            .spawn(move || {
                let _ = tx.send((dir, library::decode_cover(&src)));
            })
            .ok();
        *album_cover_rx = Some(rx);
    } else {
        *album_cover_rx = None;
    }
    let urls = settings
        .library
        .url_items
        .get(&album.dir.to_string_lossy().into_owned())
        .cloned()
        .unwrap_or_default();
    // "Add Files" extras — local files kept with the album like
    // url_items are.
    let extras = settings
        .library
        .added_items
        .get(&album.dir.to_string_lossy().into_owned())
        .cloned()
        .unwrap_or_default();
    let (tracks, title) = carousel.open(album, &urls, &extras);
    if let Some(order) = settings
        .library
        .item_order
        .get(&album.dir.to_string_lossy().into_owned())
    {
        carousel.apply_order(order);
    }
    // The open album survives restarts — the next launch's scan lands
    // on this key.
    settings.library.last_album = Some(album.dir.to_string_lossy().into_owned());
    settings::save(settings);
    *url_info_rx = vec![library::spawn_url_info(tracks, title)];
}

type InfoReceiver = std::sync::mpsc::Receiver<Vec<(std::path::PathBuf, library::TrackInfo)>>;

/// Appending an item must keep earlier lookups alive. Opening another album replaces
/// the whole set so results from the previous view cannot update the new one.
fn drain_item_info(
    pending: &mut Vec<InfoReceiver>,
    mut apply: impl FnMut(std::path::PathBuf, library::TrackInfo),
) {
    pending.retain(|rx| loop {
        match rx.try_recv() {
            Ok(batch) => {
                for (path, info) in batch {
                    apply(path, info);
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => break true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => break false,
        }
    });
}

/// The Add Url / Add Playlist prompt's draw + result handling —
/// shared by the normal view stack and the mini shell (mini returns
/// before the main overlay pass).
#[allow(clippy::too_many_arguments)]
fn run_url_prompt(
    ui: &mut egui::Ui,
    content: Rect,
    s: f32,
    url_prompt: &mut url_prompt::UrlPrompt,
    carousel: &mut carousel::Carousel,
    albums: &mut Vec<library::Album>,
    settings: &mut settings::Settings,
    url_info_rx: &mut Vec<InfoReceiver>,
    playlist_rx: &mut Option<channel_import::Import>,
    feeds: &mut album_feed::Manager,
) {
    if !url_prompt.is_open() {
        return;
    }
    if let Some((kind, url)) = url_prompt.ui(ui, content, s) {
        if kind == url_prompt::Kind::Feed {
            if let Some(key) = url_prompt.feed_album.take() {
                // Persist the user's intent before the first network request.
                // A failed refresh must still leave an editable subscription.
                let feed = settings.library.album_feeds.entry(key.clone()).or_default();
                if feed.link != url {
                    *feed = settings::AlbumFeed { link: url.clone(), ..Default::default() };
                }
                settings::save(settings);
                feeds.start(ui.ctx(), &settings.library, key, url, true);
            }
        } else if youtube::channel_url(&url).is_some() {
            let target = carousel.album_key().map(str::to_owned);
            url_prompt.playlist_busy = true;
            *playlist_rx = Some(channel_import::Import::channel(
                url, target, None, &settings.library,
            ));
            ui.ctx().request_repaint();
        } else if kind == url_prompt::Kind::Url {
            if let Some(path) = carousel.add_url(&url) {
                persist_url_items(carousel, albums, settings);
                url_info_rx.push(library::spawn_url_info(vec![path], carousel.album_title()));
                ui.ctx().request_repaint();
            }
        } else {
            url_prompt.playlist_busy = true;
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .name("aes-playlist-expand".into())
                .spawn(move || {
                    let _ = tx.send(youtube::playlist_video_urls(&url));
                })
                .ok();
            *playlist_rx = Some(channel_import::Import::Playlist(rx));
        }
    }
}

fn remember_album_order(albums: &[library::Album], lib: &mut settings::Library) {
    lib.album_order = albums.iter().map(|a| a.dir.to_string_lossy().into_owned()).collect();
    lib.cached_albums.clone_from(&lib.album_order);
}

/// "Create Album" (Lacrima's AddUserAlbum) — insert an empty virtual
/// album with a unique title. Returns (dir, title) so the caller arms
/// the right inline editor: the strip's tile editor in the normal
/// view, the albums list's title editor in the mini shell.
fn create_virtual_album(
    albums: &mut Vec<library::Album>,
    lib: &mut settings::Library,
    after: Option<&str>,
) -> (String, String) {
    let mut title = "New Album".to_string();
    let mut n = 2;
    while albums.iter().any(|a| a.title == title) {
        title = format!("New Album ({n})");
        n += 1;
    }
    // The `apl://user-{id}` key is title-independent — renames never
    // break its UrlItems/order links.
    let dir = format!(
        "{}user-{}",
        library::VIRTUAL_SCHEME,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let at = match after {
        Some(dir) => albums.iter().position(|a| a.dir.to_string_lossy() == dir)
            .map_or(albums.len(), |i| i + 1),
        None => 0,
    };
    albums.insert(at, library::Album::virtual_album(&dir, title.clone(), &[]));
    remember_album_order(albums, lib);
    lib.virtual_albums.push(settings::VirtualAlbum {
        dir: dir.clone(),
        title: title.clone(),
    });
    lib.url_items.insert(dir.clone(), Vec::new());
    (dir, title)
}

/// Album rename — a display-title override keyed by dir: the folder
/// on disk is never touched and the album's url_items/order/exclusion
/// keys stay stable. Virtual albums' records update too. Shared by
/// the strip's inline editor (`Action::Rename`) and the mini albums
/// list's editor (`MiniOut::rename`).
fn apply_album_rename(
    dir: &str,
    title: &str,
    albums: &mut [library::Album],
    carousel: &mut carousel::Carousel,
    lib: &mut settings::Library,
) {
    let title = title.trim().to_string();
    if title.is_empty() {
        return;
    }
    if let Some(a) = albums.iter_mut().find(|a| a.dir.to_string_lossy() == dir) {
        a.title = title.clone();
    }
    lib.album_titles.insert(dir.to_string(), title.clone());
    if let Some(ia) = lib.virtual_albums.iter_mut().find(|ia| ia.dir == dir) {
        ia.title = title.clone();
    }
    if carousel.album_key() == Some(dir) {
        carousel.set_album_title(&title);
    }
}

/// The "Open Folder" pick's outcome — `Duplicate` lets the caller
/// surface an "already added" notice instead of silently rescanning.
enum FolderPick {
    Cancelled,
    Added,
    Duplicate,
}

/// "Open Folder" (Lacrima's OpenFolderCommand) — pick a music folder,
/// add it as a root and rescan; the new album lands in the strip and
/// the mini albums list on the scan drain.
fn add_music_folder(
    settings: &mut settings::Settings,
    album_row: &mut album_row::AlbumRow,
    albums: &[library::Album],
    scan_seen: &mut std::collections::HashSet<String>,
    album_rx: &mut Option<std::sync::mpsc::Receiver<library::Album>>,
) -> FolderPick {
    let Some(dir) = rfd::FileDialog::new()
        .set_title("Add music folder")
        .pick_folder()
    else {
        return FolderPick::Cancelled;
    };
    // Compare canonical paths — the same folder arrived through a
    // different spelling still counts as already added. Checked
    // against the roots AND the scanned album dirs (a root's child
    // folder may already sit in the list as an album).
    let canon = dir.canonicalize().unwrap_or_else(|_| dir.clone());
    let same = |p: &std::path::Path| {
        p.canonicalize()
            .map(|c| c == canon)
            .unwrap_or_else(|_| p == dir.as_path())
    };
    if settings.library.music_roots.iter().any(|r| same(r))
        || albums.iter().any(|a| same(&a.dir))
    {
        return FolderPick::Duplicate;
    }
    settings.library.music_roots.push(dir);
    settings::save(settings);
    album_row.reset();
    scan_seen.clear();
    *album_rx = Some(library::spawn_scan(&settings.library.music_roots));
    FolderPick::Added
}

/// A transient bottom-of-content pill — "Album already added" after
/// an Open Folder re-pick. `notice.1` is the egui time it expires;
/// fades in fast and out over its last ~0.4s. Painted from the frame
/// closure so it overlays whichever shell is up (normal or mini).
fn paint_notice(ui: &egui::Ui, content: Rect, notice: &mut Option<(String, f64)>, s: f32) {
    let Some((text, until)) = notice else {
        return;
    };
    let now = ui.ctx().input(|i| i.time);
    let left = (*until - now) as f32;
    if left <= 0.0 {
        *notice = None;
        return;
    }
    let alpha = ((2.5 - left) / 0.15)
        .min(1.0)
        .min(left / 0.4)
        .clamp(0.0, 1.0);
    let ctx = ui.ctx().clone();
    let painter = ui.painter();
    let font = egui::FontId::proportional(14.0 * s.max(0.75));
    let text_c = Color32::WHITE.gamma_multiply(alpha);
    let galley = painter.layout_no_wrap(text.clone(), font, text_c);
    let pad = egui::Vec2::new(14.0 * s, 8.0 * s);
    let size = galley.size() + pad * 2.0;
    let r = Rect::from_center_size(
        Pos2::new(
            content.center().x,
            content.min.y + content.height() * 0.68,
        ),
        size,
    );
    let cr = CornerRadius::same((size.y * 0.5) as u8);
    painter.rect_filled(r, cr, Color32::from_black_alpha((225.0 * alpha) as u8));
    painter.rect_stroke(
        r,
        cr,
        Stroke::new(1.0, Color32::from_white_alpha((50.0 * alpha) as u8)),
        StrokeKind::Inside,
    );
    painter.galley(r.center() - galley.size() * 0.5, galley, text_c);
    ctx.request_repaint();
}

/// What the transport play button should start when the player can't
/// just toggle (no player yet, Stopped, Finished).
enum PlayFallback {
    /// Queue this track for `pending_play`.
    Track(std::path::PathBuf),
    /// Open this album (index into `albums`), then queue its first
    /// item.
    OpenAlbum(usize),
}

/// Lacrima's TogglePlay falls back to the selected media item when
/// nothing is loaded; the ladder extends it: selected card → first
/// item of the loaded album → the strip-selected album → the first
/// album in the library.
fn play_fallback(
    carousel: &carousel::Carousel,
    row: &album_row::AlbumRow,
    albums: &[library::Album],
) -> Option<PlayFallback> {
    if let Some(t) = carousel.primary_path().or_else(|| carousel.first_path()) {
        return Some(PlayFallback::Track(t));
    }
    let i = row
        .selected_dir()
        .and_then(|d| albums.iter().position(|a| a.dir.to_string_lossy() == d))
        .or_else(|| (!albums.is_empty()).then_some(0))?;
    Some(PlayFallback::OpenAlbum(i))
}

/// System fonts appended to the egui font families as per-character
/// fallbacks. egui's built-in fonts lack CJK, Hangul, Arabic, the
/// Mathematical Alphanumeric block (YouTube "𝗕𝗢𝗟𝗗" titles) and
/// emoji — missing glyphs render as tofu boxes. The first face whose
/// charmap covers a char wins, so the CJK fonts are ordered by
/// quality and the symbol/emoji fonts come last.
/// Note: egui has no bidi/shaping — Arabic renders LTR with unjoined
/// forms; legible, but not properly shaped.
#[cfg(windows)]
const FONT_FALLBACKS: &[(&str, &str)] = &[
    ("malgun-gothic", r"C:\Windows\Fonts\malgun.ttf"), // Korean: Hangul + hanja
    ("ms-yahei", r"C:\Windows\Fonts\msyh.ttc"),        // Simplified Chinese + kana
    ("yu-gothic", r"C:\Windows\Fonts\YuGothR.ttc"),    // Japanese: kana + kanji
    ("ms-gothic", r"C:\Windows\Fonts\msgothic.ttc"),   // Japanese fallback
    ("ms-jhenghei", r"C:\Windows\Fonts\msjh.ttc"),     // Traditional Chinese
    ("simsun", r"C:\Windows\Fonts\simsun.ttc"),        // Chinese fallback
    ("segoe-ui", r"C:\Windows\Fonts\segoeui.ttf"),
    ("tahoma", r"C:\Windows\Fonts\tahoma.ttf"),        // Arabic/Hebrew/Thai
    ("segoe-symbol", r"C:\Windows\Fonts\seguisym.ttf"), // math-alphanumeric, symbols
    ("segoe-emoji", r"C:\Windows\Fonts\seguiemj.ttf"), // emoji (monochrome outlines)
];

/// Font definitions for the app: Lacrima's Consolas Bold logo and
/// Segoe UI Light widgets loaded from the OS, plus the script
/// fallback chain above on every family so any text path (track
/// titles, clock, logo) can render non-Latin glyphs.
fn app_font_definitions() -> egui::FontDefinitions {
    let mut defs = egui::FontDefinitions::default();
    let load_font = |defs: &mut egui::FontDefinitions, name: &str, path: &str| {
        if let Ok(data) = std::fs::read(path) {
            defs.font_data.insert(
                name.to_owned(),
                std::sync::Arc::new(egui::FontData::from_owned(data)),
            );
            return true;
        }
        false
    };
    if load_font(&mut defs, "oxide-bold", r"C:\Windows\Fonts\segoeuib.ttf") {
        defs.families.insert(
            egui::FontFamily::Name("oxide-bold".into()),
            vec!["oxide-bold".into()],
        );
    }
    if load_font(&mut defs, "consolas-bold", r"C:\Windows\Fonts\consolab.ttf") {
        defs.families.insert(
            egui::FontFamily::Name(logo::CONSOLAS_BOLD_FAMILY.into()),
            vec!["consolas-bold".to_owned()],
        );
    }
    if load_font(&mut defs, "segoe-light", r"C:\Windows\Fonts\segoeuil.ttf") {
        defs.families.insert(
            egui::FontFamily::Name(widgets::SEGOE_LIGHT_FAMILY.into()),
            vec!["segoe-light".to_owned()],
        );
    }
    #[cfg(windows)]
    for (name, path) in FONT_FALLBACKS {
        if load_font(&mut defs, name, path) {
            // Every family gets the fallback chain — named families
            // (SegoeLight clock, ConsolasBold logo) would otherwise be
            // single-font families where any non-covered char is tofu.
            // `Proportional`/`Monospace` already exist in the defaults.
            for family in defs.families.values_mut() {
                family.push(name.to_string());
            }
            if !defs
                .families
                .contains_key(&egui::FontFamily::Proportional)
            {
                defs.families.insert(
                    egui::FontFamily::Proportional,
                    vec![name.to_string()],
                );
            }
        }
    }
    // Hand seguiemj's FontData to the color-emoji rasterizer — the
    // face bytes then exist once instead of a second copy.
    if let Some(fd) = defs.font_data.get("segoe-emoji").cloned() {
        emoji::set_font_data(fd);
    }
    defs
}

impl AesRustApp {
    /// One shell media command (SMTC button / media key / taskbar
    /// thumbnail button) — the transport's semantics: toggle when a
    /// track is loaded, else the play-fallback ladder; previous restarts
    /// a track past 3 s, otherwise walks back; RepeatAll wraps.
    fn apply_media_cmd(&mut self, cmd: taskbar::MediaCmd) {
        use taskbar::MediaCmd as C;
        let state = self.player.as_ref().map(|p| p.state());
        let loaded = matches!(
            state,
            Some(audio::PlayerState::Playing | audio::PlayerState::Paused)
        );
        match cmd {
            C::PlayPause | C::Play | C::Pause if loaded => {
                let p = self.player.as_ref().unwrap();
                match (cmd, state) {
                    (C::Play, Some(audio::PlayerState::Paused)) => p.resume(),
                    (C::Pause, Some(audio::PlayerState::Playing)) => p.pause(),
                    (C::PlayPause, _) => p.toggle(),
                    _ => {}
                }
            }
            C::PlayPause | C::Play => {
                match play_fallback(&self.carousel, &self.album_row, &self.albums) {
                    Some(PlayFallback::Track(t)) => self.pending_play.push(t),
                    // Opening an album is a UI-side flow.
                    _ => self.transport.request_play(),
                }
            }
            C::Pause => {}
            C::Stop => {
                if let Some(p) = self.player.as_ref() {
                    p.stop();
                }
            }
            C::Next | C::Prev => {
                let wrap = self.transport.repeat == transport::RepeatMode::All;
                let Some(cur) = self.playing_track.clone() else {
                    return;
                };
                let restart = cmd == C::Prev
                    && self
                        .player
                        .as_ref()
                        .is_some_and(|p| p.position().as_secs_f64() > 3.0);
                if cmd == C::Next && self.companion.shuffle && let Some(next) = companion::shuffled(&self.carousel, &cur) {
                    self.pending_play.push(next);
                } else if restart {
                    if let Some(p) = self.player.as_ref() {
                        p.seek(0.0);
                    }
                } else if let Some(t) =
                    self.carousel.step_path(&cur, if cmd == C::Next { 1 } else { -1 }, wrap)
                {
                    self.pending_play.push(t);
                }
            }
        }
    }

    /// What the shell shows: status, the playing track's title/artist/
    /// album, and position for the taskbar bar and flyout timeline.
    fn now_playing(&self) -> taskbar::NowPlaying {
        let status = match self.player.as_ref().map(|p| p.state()) {
            Some(audio::PlayerState::Playing) => taskbar::Status::Playing,
            Some(audio::PlayerState::Paused) => taskbar::Status::Paused,
            _ => taskbar::Status::Stopped,
        };
        let (title, artist, album) = match (&self.playing_track, status) {
            (Some(t), s) if s != taskbar::Status::Stopped => self.carousel.display_for(t),
            _ => Default::default(),
        };
        let (position, duration) = self
            .player
            .as_ref()
            .map(|p| (p.position().as_secs_f64(), p.duration().as_secs_f64()))
            .unwrap_or((0.0, 0.0));
        taskbar::NowPlaying {
            status,
            title,
            artist,
            album,
            position,
            duration,
        }
    }

    fn new(cc: &eframe::CreationContext<'_>, mut settings: settings::Settings) -> Self {
        icons::install_pointer(&cc.egui_ctx);
        let dpi = cc.egui_ctx.input(|i| i.viewport().native_pixels_per_point).unwrap_or(1.);
        migrate_ui_scale(&mut settings.ui, dpi);
        let last_ui_scale = settings.ui.scale_percent.unwrap_or_else(||
            auto_ui_percent(Vec2::new(settings.window.width, settings.window.height), dpi)) / 100.;
        let defs = app_font_definitions();
        let have_font = defs.font_data.contains_key("consolas-bold");
        let have_light_font = defs.font_data.contains_key("segoe-light");
        cc.egui_ctx.set_fonts(defs);
        boot_mark("fonts loaded");
        emulation::prepare_cores(&settings.emulation);
        let mut transport = transport::Transport::new();
        transport.cover_layout = settings.carousel.layout_mode.min(3);
        transport.repeat = match settings.audio.repeat_mode {
            1 => transport::RepeatMode::All,
            2 => transport::RepeatMode::One,
            _ => transport::RepeatMode::Off,
        };
        transport.saved_vol = settings.audio.volume.clamp(0.0, 1.0);

        // Seed the row from the persisted manifest (last session's
        // display order incl. virtual keys): virtual albums build for
        // real, scanned dirs become placeholders — title + default art
        // — that the streamed scan replaces in place. The row renders
        // instantly in final order instead of filling as folders walk.
        let lib = &settings.library;
        // Keep only one tile per persisted directory, including old manifests
        // that listed the same virtual album more than once.
        let mut seen_dirs = std::collections::HashSet::new();
        let mut initial_albums: Vec<library::Album> = lib
            .cached_albums
            .iter()
            .filter(|d| seen_dirs.insert(d.as_str()) && !lib.excluded_albums.contains(*d))
            .map(|d| {
                if let Some(ia) = lib.virtual_albums.iter().find(|ia| ia.dir == *d) {
                    // Virtual album — real record (its position in the
                    // manifest restores interleaved ordering exactly).
                    let urls = lib.url_items.get(&ia.dir).cloned().unwrap_or_default();
                    let mut a = library::Album::virtual_album(&ia.dir, ia.title.clone(), &urls);
                    normalize_scanned_album(lib, &mut a);
                    a
                } else {
                    // Scanned dir — placeholder tile until the stream
                    // replaces it in place.
                    let mut a = library::Album::placeholder(d);
                    normalize_scanned_album(lib, &mut a);
                    a
                }
            })
            .collect();
        // Virtual albums imported since the manifest was written aren't
        // in it — append them (also covers zero music roots, where no
        // scan ever runs).
        merge_virtual_albums(&mut initial_albums, lib);

        // Covers/icons loaded through shared_tex must resolve in the
        // Wayland mini context too — register the main manager first.
        shared_tex::register(&cc.egui_ctx);

        let wake = cc.egui_ctx.clone();
        aes_companion::control::set_waker(move || wake.request_repaint());
        let mut app = Self {
            companion: Default::default(),
            icons: icons::load(&cc.egui_ctx),
            menu_scales: [0.0; 4],
            #[cfg(windows)]
            check_launch_position: None,
            // Positions are session-only so this is always None on a
            // fresh launch → the work-area centering below runs.
            centered: if settings.window.mini {
                settings.window.mini_x.is_some() && settings.window.mini_y.is_some()
            } else {
                settings.window.x.is_some() && settings.window.y.is_some()
            },
            last_ui_scale,
            preview_dirty: false,
            mode_switch: None,
            switch_settle: None,
            wayland: {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                matches!(cc.window_handle().map(|h| h.as_raw()), Ok(RawWindowHandle::Wayland(_)))
            },
            #[cfg(all(unix, not(target_os = "macos")))]
            miniwin: None,
            #[cfg(all(unix, not(target_os = "macos")))]
            miniwin_tried: false,
            restore_album: settings.library.last_album.clone(),
            shadertoy: cc.wgpu_render_state.as_ref().map(|rs| {
                let mut toy = shadertoy::Shadertoy::new(rs);
                toy.designs = settings.effects.shader_designs;
                toy.select(&settings.effects.shadertoy);
                toy
            }),
            logo: logo::TitleLogo::new(have_font),
            lacrima: particles::LacrimaParticles::new(),
            // Widget geometry: offset is the widget CENTER as a
            // fraction of the content rect (centered stays centered at
            // any window size); size is absolute virtual units so
            // widgets keep their size. Sizes <= 4.0 are legacy
            // fractional saves — fall back to the default layout once.
            clock: widgets::ClockWidget::new(have_light_font, {
                let c = &settings.clock;
                (c.left >= -0.5
                    && c.top >= -0.5
                    && c.left <= 1.5
                    && c.top <= 1.5
                    && c.width > 4.0
                    && c.height > 4.0)
                    .then(|| {
                        (
                            Vec2::new(c.left, c.top),
                            Vec2::new(c.width, c.height),
                            c.visible,
                        )
                    })
            }),
            player_widget: widgets::PlayerWidget::from_settings(&settings.player),
            player_info: widgets::PlayerInfoWidget::from_settings(&settings.player_info),
            shader_widget: widgets::ShaderWidget::new(&settings.effects),
            playing_cover: None,
            widget_edit: false,
            album_rx: if settings.library.music_roots.is_empty() {
                None
            } else {
                Some(library::spawn_scan(&settings.library.music_roots))
            },
            scan_seen: std::collections::HashSet::new(),
            upd: AppUpd {
                // Startup check — the prompt opens when it resolves.
                check_rx: settings
                    .updates
                    .check_on_start
                    .then(|| updater::spawn_latest(settings.updates.include_prereleases)),
                ..Default::default()
            },
            settings,
            // AES_AUTOLAUNCH diagnostics land on the Emulation page
            // so the hook in emulation::view fires immediately.
            nav: if std::env::var_os("AES_AUTOLAUNCH").is_some() {
                Nav::Settled(View::Emulation)
            } else {
                Nav::Settled(View::Main)
            },
            about: None,
            about_gpu: cc.wgpu_render_state.clone(),
            settings_open: false,
            settings_tab: 0,
            last_save: std::time::Instant::now(),
            media: taskbar::Media::install(cc),
            albums: initial_albums,
            album_row: album_row::AlbumRow::new(),
            player: None,
            waveform: Default::default(),
            waveform_rx: None,
            waveform_cancel: None,
            waveform_loading: false,
            waveform_bar: waveform_bar::WaveformBar::new(),
            trailing_silence_s: 0.0,
            silence_entered: None,
            transport,
            spectrum: spectrum_bar::SpectrumBar::new(),
            spectrum_colors: None,
            palette_pending: None,
            palette_gen: 0,
            recent_track: None,
            palette_fade: None,
            search: search_pill::SearchPill::default(),
            album_search: search_pill::SearchPill::default(),
            carousel: {
                let mut c = carousel::Carousel::new();
                c.shelves = shelves::Shelves::load("AudioShortcuts.json");
                c
            },
            track_info_rx: None,
            tag_editor: tag_editor::TagEditor::new(),
            url_prompt: url_prompt::UrlPrompt::new(),
            resolve_rx: None,
            end_armed_gen: None,
            playlist_rx: None,
            feeds: Default::default(),
            url_info_rx: Vec::new(),
            dur_loader: library::DurLoader::new(),
            playing_cover_rx: None,
            album_cover_rx: None,
            playing_track: None,
            pending_play: Vec::new(),
            sel_owner: SelOwner::None,
            emu_sel_owner: SelOwner::None,
            alt_down: false,
            alt_clean: false,
            fs_exit: FsExitPrompt::default(),
            del_prompt: DeletePrompt::default(),
            notice: None,
            emu_close: EmuClosePrompt::default(),
            app_exit: AppExitPrompt::default(),
            shader_upd: {
                let names = shadertoy::pending_updates();
                ShaderUpdPrompt {
                    open: !names.is_empty(),
                    names,
                    sel: 1, // safe default: "Keep" focused
                    ..Default::default()
                }
            },
            decomp: emulation::decomp::DecompView::new(),
            #[cfg(windows)]
            remote_tray: None,
            emu: emulation::EmuView::new(),
            started: std::time::Instant::now(),
        };
        widgets::upgrade_home_layout(&mut app.clock, &mut app.player_widget,
            &mut app.player_info, app.settings.widget_canvas);
        boot_mark("app struct built");
        // Capture-shader pipelines live on the GPU — created once with
        // the wgpu render state like the shadertoy background.
        app.emu.cap_shader = cc
            .wgpu_render_state
            .as_ref()
            .map(emulation::cap_shader::CaptureShader::new);
        // The Re/Decomp capture path owns a second instance — same
        // pipelines, its own done-fence + frame texture.
        app.decomp.cap_shader = cc
            .wgpu_render_state
            .as_ref()
            .map(emulation::cap_shader::CaptureShader::new);
        boot_mark("cap_shader ready");
        // Restore persisted per-section game lists onto the tiles.
        if let Some(root) = settings::data_root() {
            emulation::EmuView::prepare_dos(&mut app.settings.emulation, &root.join("Settings/DOS.json"));
        }
        app.emu.seed_games(&app.settings.emulation);
        // No scan runs without music roots — the last session's album
        // (virtual ones carry their tracks already) reopens now or
        // `restore_album` would wait on a scan-done that never comes.
        // A virtual (stream) album is fully built from settings at
        // boot too — its restore never needed the filesystem walk.
        let virt = app.restore_album.as_deref().is_some_and(|k| {
            app.settings.library.virtual_albums.iter().any(|ia| ia.dir == k)
        });
        if app.album_rx.is_none() || virt {
            if let Some(key) = app.restore_album.take() {
                if let Some(album) = app
                    .albums
                    .iter()
                    .find(|a| a.dir.to_string_lossy() == key
                        && (!a.tracks.is_empty() || virt))
                {
                    open_album(
                        album,
                        &mut app.settings,
                        &mut app.carousel,
                        &mut app.album_cover_rx,
                        &mut app.url_info_rx,
                    );
                    // The last loaded track reopens selected — cover,
                    // waveform, list highlight — without playing.
                    app.restore_track(&cc.egui_ctx);
                } else {
                    app.restore_album = Some(key);
                }
            }
        }
        // eframe shows the window before applying first-frame viewport
        // commands. Give the shell a centered restore rect from the start.
        #[cfg(windows)]
        if !app.centered {
            app.centered = win_dpi_defer::center_window(cc);
            app.check_launch_position = Some(std::time::Instant::now());
        }
        boot_mark("app::new done");
        app
    }

    /// Playback bookkeeping that must keep running while the window is
    /// minimized or hidden: eframe calls `App::logic` before every
    /// ui() pass, and for a hidden root viewport whenever a repaint is
    /// pending — ui() itself never runs there. Track-end advance, the
    /// stream-resolve handoff and queued plays all live here; the
    /// keepalive re-arms the next logic tick while anything
    /// playback-related is in flight, which is what keeps auto-advance
    /// working when nothing else schedules a repaint (minimized, or a
    /// view with no per-frame animation).
    fn tick_playback(&mut self, ctx: &egui::Context) {
        if let Some((Some(generation), entry)) = &self.recent_track
            && self.playing_track.as_ref() == Some(&entry.path)
            && self.player.as_ref().is_some_and(|p| p.load_gen() != *generation
                && !p.failed() && !p.position().is_zero())
        {
            let (_, entry) = self.recent_track.take().unwrap();
            self.carousel.record_play(entry);
        }
        // URL-item stream resolved — open the direct stream url
        // (Lacrima: OpenMediaItemAsync -> ResolveMediaSourceAsync ->
        // PlayFile; the worker already tried bestaudio then best).
        // Stale results for an item that stopped being current drop.
        if let Some(rx) = self.resolve_rx.as_ref() {
            match rx.try_recv() {
                Ok((path, Ok(stream))) => {
                    // `dur=` rides the resolved media url — fill the
                    // item's duration so the playlist column shows it
                    // from the first play onward.
                    if let Some(d) = audio::stream_cache::stream_dur_secs(&stream) {
                        self.carousel.set_item_duration(&path, d);
                    }
                    if self.playing_track.as_ref() == Some(&path) {
                        self.ensure_player();
                        // The item's page url keys the persistent
                        // stream cache — shared by playback and the
                        // waveform worker, surviving restarts. Clean
                        // it so playlist/mix urls use the canonical
                        // video's cache instead of their own.
                        let key = youtube::clean_video_link(&path.to_string_lossy());
                        if let Some(p) = self.player.as_ref() {
                            // A dead decode thread reports Err — drop
                            // the bricked player so the next play
                            // lazily recreates a working one.
                            let generation = p.load_gen();
                            if p.open_stream(&stream, &key).is_err() {
                                self.player = None;
                            } else if let Some((gen_at_open, _)) = &mut self.recent_track {
                                *gen_at_open = Some(generation);
                            }
                        }
                        // Stream waveform: read-only consumer of that
                        // same cache — no second download; buckets fill
                        // at disk speed for fetched bytes, then at the
                        // live download rate.
                        if let Some(c) = self.waveform_cancel.take() {
                            c.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                        // The outgoing waveform stayed up through the
                        // resolve — swap to the spinner only now that
                        // the new stream is actually starting.
                        self.waveform = Default::default();
                        self.waveform_bar.begin_track();
                        self.waveform_loading = true;
                        let cancel =
                            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                        self.waveform_rx = Some(audio::waveform::spawn_stream(
                            stream,
                            key,
                            cancel.clone(),
                        ));
                        self.waveform_cancel = Some(cancel);
                        if let Some(next) = prefetch_target(
                            &self.carousel,
                            &path,
                            self.transport.repeat,
                        ) {
                            stream_resolve::prefetch(&next);
                        }
                    } else {
                        self.waveform_loading = false;
                    }
                    self.resolve_rx = None;
                }
                Ok((_, Err(_))) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.waveform_loading = false;
                    self.resolve_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        // Stream end -> RepeatMode: One replays the track, All
        // auto-advances through the loaded album (wrapping), Off
        // advances without wrapping and stops at the last item.
        // User-queued plays win — same precedence `play_path` had.
        // CRITICAL: while a play is queued or a stream resolve is in
        // flight, Finished is the PREVIOUS track's latch — url items
        // only leave Finished when open_stream runs after the worker
        // lands. Evaluating it during that window re-fires the
        // advance every tick and cascades to the end of the list.
        if end_check_open(self.resolve_rx.is_some(), !self.pending_play.is_empty()) {
            if let (Some(p), Some(cur)) =
                (self.player.as_ref(), self.playing_track.as_ref())
            {
                // An advance already fired — suppress evaluation until
                // the replacement source actually applies (load_gen
                // bumps in run_decoder). This kills the double-skip:
                // a stale Finished latch or an end_hit computed on the
                // dying source would otherwise advance a second time.
                let suppressed = end_eval_suppressed(self.end_armed_gen, p.load_gen());
                if !suppressed {
                    self.end_armed_gen = None;
                }
                // A failed source (unprobeable stream, dead URL)
                // advances exactly like a natural end — otherwise a
                // dead open leaves a stuck Stopped with a live
                // playing_track.
                let mut end_hit = !suppressed
                    && (p.state() == audio::PlayerState::Finished || p.failed());
                // Lacrima's OnTimeChangedForSilence: once the
                // position enters the waveform-measured
                // trailing-silence region, wait
                // SilenceAdvanceDelayMs then end the track
                // early. Repeat-One is exempt — its loop
                // replays the tail instead of advancing.
                if !end_hit
                    && !suppressed
                    && self.trailing_silence_s > 0.0
                    && self.transport.repeat != transport::RepeatMode::One
                    && p.state() == audio::PlayerState::Playing
                {
                    let in_tail = p.position().as_secs_f64()
                        >= p.duration().as_secs_f64() - self.trailing_silence_s;
                    if in_tail {
                        let t0 = self
                            .silence_entered
                            .get_or_insert_with(std::time::Instant::now);
                        if t0.elapsed().as_millis() as u64
                            >= self.settings.audio.silence_advance_delay_ms as u64
                        {
                            end_hit = true;
                        }
                    } else {
                        // Seeked back out before the delay
                        // elapsed — re-arm the trigger.
                        self.silence_entered = None;
                    }
                }
                if end_hit {
                    let random = (self.companion.shuffle && self.transport.repeat != transport::RepeatMode::One)
                        .then(|| companion::shuffled(&self.carousel, cur)).flatten();
                    match random.map(EndAdvance::Next).unwrap_or_else(|| end_advance(self.transport.repeat, &self.carousel, cur)) {
                        EndAdvance::Rewind => p.seek(0.0),
                        EndAdvance::Next(next) => self.pending_play.push(next),
                        // Queue end (or the playing item left the
                        // carousel): leaving Finished latched would
                        // spin the keepalive forever — the transport
                        // truly stopped.
                        EndAdvance::Stop => p.stop(),
                    }
                    // Latch this generation — no further end eval
                    // until the replacement source applies.
                    self.end_armed_gen = Some(p.load_gen());
                }
            }
            // A finished player with no current item can never
            // advance — unlatch it so the keepalive can't spin.
            if let (Some(p), None) = (self.player.as_ref(), self.playing_track.as_ref()) {
                if p.state() == audio::PlayerState::Finished {
                    p.stop();
                }
            }
        }
        for track in std::mem::take(&mut self.pending_play) {
            self.start_track(ctx, track);
        }
        // eframe only calls logic() while a repaint is pending, and a
        // minimized window gets no OS wakeups — re-arm the chain while
        // playback still has pending work or the decoder's Finished
        // edge could sit unobserved until the window is restored
        // ("next track only plays once un-minimized").
        if playback_keepalive(
            self.player.as_ref().map(|p| p.state()),
            self.resolve_rx.is_some(),
        ) {
            ctx.request_repaint();
        }
    }

    /// About can be the first audio on a fresh launch. Give it the same
    /// configured output as local tracks and resolved streams.
    fn ensure_player(&mut self) {
        if self.player.is_none() {
            self.player = audio::AudioPlayer::new().ok();
            if let Some(p) = self.player.as_ref() {
                for (i, &db) in self.settings.equalizer.bands.iter().enumerate() {
                    p.set_band_gain(i, db);
                }
                p.apply_audio(&self.settings.audio);
            }
        }
    }

    fn poll_albums(&mut self, ctx: &egui::Context) {
        // Album scan results stream in on a background thread — each
        // album lands the moment its directory walk finishes, so the
        // row fills tile by tile instead of staying empty until the
        // whole scan completes. Deleted albums stay excluded (their
        // dirs are in Settings.Library.ExcludedAlbums); the per-album
        // merge normalizes url covers, title overrides, and removed
        // tracks before the tile is inserted into its sorted slot.
        if self.album_rx.is_some() {
            let rx = self.album_rx.as_ref().unwrap();
            let mut done = false;
            // The restored album opens the moment its own directory
            // walk lands — waiting for scan-done stalled a url-heavy
            // album ~4s behind unrelated root folders.
            let mut early_restore: Option<library::Album> = None;
            // Cap the per-frame drain so tiles visibly fill in during
            // a big scan rather than landing in one burst.
            for _ in 0..32 {
                match rx.try_recv() {
                    Ok(mut a) => {
                        let dir = a.dir.to_string_lossy().into_owned();
                        self.scan_seen.insert(dir.clone());
                        if self.settings.library.excluded_albums.contains(&dir) {
                            continue;
                        }
                        normalize_scanned_album(&self.settings.library, &mut a);
                        if early_restore.is_none()
                            && self.restore_album.as_deref() == Some(dir.as_str())
                        {
                            early_restore = Some(a.clone());
                        }
                        // Append in discovery order while scanning —
                        // the sorted insert made late-list tiles pop in
                        // ahead of un-arrived front ones (arrival order
                        // can't know final positions mid-scan). The
                        // real order applies once, when the walk ends.
                        if let Some(pos) = self.albums.iter().position(|x| x.dir == a.dir) {
                            self.albums[pos] = a;
                        } else {
                            self.albums.push(a);
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        done = true;
                        break;
                    }
                }
            }
            if let Some(a) = early_restore {
                open_album(
                    &a,
                    &mut self.settings,
                    &mut self.carousel,
                    &mut self.album_cover_rx,
                    &mut self.url_info_rx,
                );
                self.restore_track(ctx);
                self.restore_album = None;
            }
            if done {
                // A rescan replaces the list album by album — entries
                // whose dirs never arrived (folder deleted from disk,
                // or now excluded) drop out. Virtual albums aren't
                // discovered by the filesystem scan — keep and
                // re-append them from settings (a dragged position is
                // honored too).
                let imported = self.settings.library.virtual_albums.clone();
                self.albums.retain(|a| {
                    let dir = a.dir.to_string_lossy();
                    self.scan_seen.contains(dir.as_ref()) || imported.iter().any(|ia| ia.dir == dir)
                });
                merge_virtual_albums(&mut self.albums, &self.settings.library);
                // Scan-complete ordering: saved drag rank first, then
                // root grouping + alphabetical — near-identity when the
                // discovery walk already arrived alpha-sorted.
                let rank: std::collections::HashMap<&str, usize> = self
                    .settings
                    .library
                    .album_order
                    .iter()
                    .enumerate()
                    .map(|(i, s)| (s.as_str(), i))
                    .collect();
                let roots = self.settings.library.music_roots.clone();
                self.albums.sort_by_key(|a| {
                    let dir = a.dir.to_string_lossy();
                    (
                        rank.get(dir.as_ref()).copied().unwrap_or(usize::MAX),
                        roots
                            .iter()
                            .position(|r| a.dir.starts_with(r))
                            .unwrap_or(usize::MAX),
                        a.title.to_lowercase(),
                    )
                });
                // Persist the final order as next session's manifest —
                // the row then renders instantly in this order while
                // the rescan streams real albums into their slots.
                self.settings.library.cached_albums = self
                    .albums
                    .iter()
                    .map(|a| a.dir.to_string_lossy().into_owned())
                    .collect();
                settings::save(&self.settings);
                // The scan just landed — reopen the album that was
                // open last session (placeholders carry no tracks
                // until now). Once only: a rescan never re-fires it.
                if let Some(key) = self.restore_album.take() {
                    if let Some(album) =
                        self.albums.iter().find(|a| a.dir.to_string_lossy() == key)
                    {
                        open_album(
                            album,
                            &mut self.settings,
                            &mut self.carousel,
                            &mut self.album_cover_rx,
                            &mut self.url_info_rx,
                        );
                        self.restore_track(ctx);
                    }
                }
                self.album_rx = None;
            }
            ctx.request_repaint();
        }
    }

    // Waveform analysis also feeds the handset when the desktop has no UI pass.
    fn poll_waveform(&mut self, ctx: &egui::Context) {
        // Waveform buckets land the same way (one decode per track).
        // The worker streams partial snapshots while generating — drain
        // them all and keep the latest; the channel closing marks done.
        if let Some(rx) = &self.waveform_rx {
            loop {
                match rx.try_recv() {
                    Ok(w) => self.waveform = w,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.waveform_rx = None;
                        self.waveform_loading = false;
                        // Generation finished — measure the trailing
                        // silence for SilenceAdvanceDelayMs. Partial
                        // snapshots would read the un-filled tail as
                        // silence, so this waits for completion like
                        // Lacrima's analysisComplete guard.
                        let dur = self
                            .player
                            .as_ref()
                            .map(|p| p.duration().as_secs_f64())
                            .unwrap_or(0.0);
                        let tail = self.waveform.silent_tail * dur;
                        self.trailing_silence_s = if tail >= 1. { tail } else { 0. };
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                }
            }
        }
        if self.waveform_rx.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }

    /// Begin playing `track` — double-click, transport step and queue
    /// advance all funnel here (Lacrima's OpenSelectedItem). URL items
    /// resolve their stream on a worker; local files open directly.
    fn start_track(&mut self, _ctx: &egui::Context, track: std::path::PathBuf) {
        // The new playing item owns the selection and gets scrolled
        // into view (transport steps land here too).
        self.carousel.reveal(&track);
        self.carousel.remember_playing(&track);
        // Keep the source album even if browsing changes while a stream resolves.
        self.recent_track = self.carousel.shortcut(&track).map(|entry| (None, entry));
        // The gradient follows the track's own art.
        if library::is_url(&track) {
            // Play and prefetch share one canonical URL, even for mix links.
            let url = youtube::clean_video_link(&track.to_string_lossy());
            let item = track.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .name("aes-stream-resolve".into())
                .spawn(move || {
                    let stream = stream_resolve::resolve(&url);
                    // `dur=` rides the resolved media url — merge it
                    // into the item's cached metadata so the playlist
                    // duration column fills after a single resolve.
                    if let Some(d) = stream
                        .as_deref()
                        .and_then(audio::stream_cache::stream_dur_secs)
                    {
                        if let Some(mut m) = meta_cache::load(&url) {
                            if m.duration.is_none() {
                                m.duration = Some(d);
                                meta_cache::save(&url, &m);
                            }
                        }
                    }
                    let _ = tx.send((
                        item,
                        stream.ok_or_else(|| "no playable stream".to_string()),
                    ));
                })
                .ok();
            self.resolve_rx = Some(rx);
            // Remote cover fetch+decode off the UI thread.
            let cover_src = self.carousel.cover_for(&track);
            if let Some(src) = cover_src.as_ref() {
                let (tx, rx) = std::sync::mpsc::channel();
                let t = track.clone();
                let src = src.clone();
                std::thread::Builder::new()
                    .name("aes-cover-fetch".into())
                    .spawn(move || {
                        let _ = tx.send((t, library::decode_cover(&src)));
                    })
                    .ok();
                self.playing_cover_rx = Some(rx);
            }
            // Palette is staged until the stream is audibly playing —
            // resolve + preroll can take seconds while the previous
            // track still sounds. `img`/`colors` land via
            // playing_cover_rx; the commit additionally waits for that
            // rx to drain so a fetched cover isn't raced.
            self.palette_gen =
                self.player.as_ref().map(|p| p.load_gen()).unwrap_or(0);
            self.palette_pending = Some(PendingPalette {
                path: track.clone(),
                img: None,
                colors: None,
                saw_playing: false,
                armed: std::time::Instant::now(),
            });
            self.playing_track = Some(track.clone());
            if let Some(c) = self.waveform_cancel.take() {
                c.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            // Keep the outgoing waveform on screen until the new
            // stream resolves and actually starts — clearing here
            // leaves an empty row for the whole resolve+preroll gap.
            self.waveform_rx = None;
            self.trailing_silence_s = 0.0;
            self.silence_entered = None;
        } else {
            let img = library::decode_cover(&library::CoverSrc::Tag(track.clone()));
            // The palette is staged until playback is audible — the
            // gen snapshot must precede open() because the decode
            // thread bumps load_gen the moment it applies the source;
            // snapshotting after could miss the bump entirely.
            self.palette_gen =
                self.player.as_ref().map(|p| p.load_gen()).unwrap_or(0);
            self.palette_pending = Some(PendingPalette {
                path: track.clone(),
                colors: img
                    .as_ref()
                    .map(|i| spectrum_bar::dominant_colors(i, 3)),
                img: img.clone(),
                saw_playing: false,
                armed: std::time::Instant::now(),
            });
            // The turntable's vinyl label +
            // (PlaybackCoordinator.ActiveCoverBitmap) and the mini
            // slot art ride the same gate as the palette —
            // `playing_cover` stays the outgoing track's art until
            // the staged image promotes on audible playback.
            self.ensure_player();
            if let Some(p) = self.player.as_ref() {
                // Dead decode thread — recycle so the next play
                // lazily creates a working player.
                let generation = p.load_gen();
                if p.open(&track).is_err() {
                    self.player = None;
                } else if let Some((gen_at_open, _)) = &mut self.recent_track {
                    *gen_at_open = Some(generation);
                }
            }
            self.playing_track = Some(track.clone());
            if let Some(c) = self.waveform_cancel.take() {
                c.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            self.waveform = Default::default();
            self.waveform_bar.begin_track();
            self.trailing_silence_s = 0.0;
            self.silence_entered = None;
            self.waveform_loading = true;
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.waveform_rx = Some(audio::waveform::spawn(track, cancel.clone()));
            self.waveform_cancel = Some(cancel);
        }
        // The loaded track survives restarts — the next launch
        // restores it selected-but-not-playing once its album opens.
        self.settings.library.last_track = Some(self
            .playing_track
            .as_ref()
            .map(|t| t.to_string_lossy().into_owned())
            .unwrap_or_default());
        settings::save(&self.settings);
    }

    /// Session restore for the last loaded track: `playing_track`,
    /// the list highlight/scroll-to, cover + palette and the waveform
    /// all come up like a fresh `start_track` — minus `p.open`, so
    /// nothing plays. Only fires when the item is actually in the
    /// just-opened album (index_of guards deleted/moved tracks).
    fn restore_track(&mut self, ctx: &egui::Context) {
        let Some(track) = self
            .settings
            .library
            .last_track
            .as_deref()
            .map(std::path::PathBuf::from)
            .filter(|t| self.carousel.index_of(t).is_some())
        else {
            return;
        };
        self.carousel.reveal(&track);
        self.carousel.remember_playing(&track);
        self.recent_track = None;
        if library::is_url(&track) {
            // The remote thumb rides the same fetch worker as a real
            // play — the stream itself is NOT resolved (no playback).
            if let Some(src) = self.carousel.cover_for(&track) {
                let (tx, rx) = std::sync::mpsc::channel();
                let t = track.clone();
                std::thread::Builder::new()
                    .name("aes-cover-fetch".into())
                    .spawn(move || {
                        let _ = tx.send((t, library::decode_cover(&src)));
                    })
                    .ok();
                self.playing_cover_rx = Some(rx);
            }
            self.playing_track = Some(track);
        } else if track.exists() {
            let img = library::decode_cover(&library::CoverSrc::Tag(track.clone()));
            // The restored track is the loaded element — its palette
            // applies immediately (through the fade), unlike album
            // opens which must yield while a track is loaded.
            commit_cover_palette(
                &mut self.spectrum_colors,
                &mut self.palette_fade,
                &mut self.shadertoy,
                &self.settings.spectrum.gradient,
                img.clone(),
            );
            self.playing_cover = img.map(|image| PlayingCover::new(ctx, image));
            self.waveform = Default::default();
            self.waveform_bar.begin_track();
            self.waveform_loading = true;
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.waveform_rx = Some(audio::waveform::spawn(track.clone(), cancel.clone()));
            self.waveform_cancel = Some(cancel);
            self.playing_track = Some(track);
        }
    }
}

/// Transport decision when a track reaches its end (decoder Finished,
/// or the trailing-silence cut): Repeat-One rewinds in place, All
/// steps to the next carousel item wrapping, Off steps without
/// wrapping — and a queue with no next item stops the transport
/// instead of latching Finished forever.
enum EndAdvance {
    Rewind,
    Next(std::path::PathBuf),
    Stop,
}

fn end_advance(
    repeat: transport::RepeatMode,
    carousel: &carousel::Carousel,
    cur: &std::path::Path,
) -> EndAdvance {
    match repeat {
        transport::RepeatMode::One => EndAdvance::Rewind,
        r => match carousel.step_path(cur, 1, matches!(r, transport::RepeatMode::All)) {
            Some(next) => EndAdvance::Next(next),
            None => EndAdvance::Stop,
        },
    }
}

/// The URL item to resolve ahead while `cur` plays: the one Next /
/// auto-advance would start (`end_advance`'s step; RepeatAll wraps).
/// RepeatOne rewinds — nothing to fetch — and local files need no
/// resolve. Returned as the cleaned link the play-time resolve keys on.
fn prefetch_target(
    carousel: &carousel::Carousel,
    cur: &std::path::Path,
    repeat: transport::RepeatMode,
) -> Option<String> {
    if repeat == transport::RepeatMode::One {
        return None;
    }
    let next = carousel.step_path(cur, 1, repeat == transport::RepeatMode::All)?;
    if next == cur || !library::is_url(&next) {
        return None;
    }
    Some(youtube::clean_video_link(&next.to_string_lossy()))
}

/// Whether the end-of-track check may run this tick. While a play is
/// queued or a stream resolve is in flight, the player's Finished is
/// the PREVIOUS track's latch — url items only leave it when
/// `open_stream` runs after the resolve lands (file opens set Playing
/// synchronously, so only stream lists cascaded). Evaluating it then
/// re-fired the advance every tick and the queue walked to the last
/// item before a single resolve could finish.
fn end_check_open(resolve_pending: bool, queued: bool) -> bool {
    !resolve_pending && !queued
}

/// After an end-of-track advance fired, suppress re-evaluation until
/// the replacement source actually applies (load_gen bumps inside
/// run_decoder). A stale Finished latch or an end_hit computed on the
/// dying source otherwise fires a SECOND advance — the double-skip.
fn end_eval_suppressed(armed: Option<u64>, load_gen: u64) -> bool {
    armed.is_some_and(|g| g == load_gen)
}

/// Whether playback still has work that can only progress inside
/// logic(): the decoder's Finished edge must be observed (advance or
/// stop), and a pending stream resolve must be consumed to start the
/// track. eframe only calls logic() while a repaint is pending — a
/// chain that ever breaks means the state sits unobserved until the
/// next OS event, which is why a finished track used to stall until
/// the window was restored.
fn playback_keepalive(state: Option<audio::PlayerState>, resolve_pending: bool) -> bool {
    resolve_pending
        || matches!(
            state,
            Some(audio::PlayerState::Playing | audio::PlayerState::Finished)
        )
}

impl eframe::App for AesRustApp {
    /// The clear color outside the painted rounded frame. Windows
    /// gets DWM corner rounding for free, so Lacrima's default
    /// dark-tinted clear reads as rounded there; on Wayland/X11
    /// nothing masks the square corners, so they must be truly
    /// transparent for the painted corner radius to show.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if cfg!(windows) {
            egui::Color32::from_rgba_unmultiplied(12, 12, 12, 180).to_normalized_gamma_f32()
        } else {
            egui::Color32::TRANSPARENT.to_normalized_gamma_f32()
        }
    }

    /// Runs before every ui() pass AND for a minimized/occluded
    /// window whenever a repaint is pending — the only place
    /// auto-advance, stream resolves and queued plays can run that
    /// still works while hidden.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_albums(ctx);
        if let Some(message) = self.feeds.poll(ctx, &mut self.settings, &mut self.albums,
            &mut self.carousel, &mut self.url_info_rx)
        {
            self.notice = Some((message, ctx.input(|i| i.time) + 6.0));
        }
        self.poll_waveform(ctx);
        self.phone_tick(ctx);
        #[cfg(windows)]
        if emulation::host::tick(ctx, &mut self.remote_tray, &mut self.emu, &self.settings.emulation) {
            return;
        }
        gpu_recovery::frame(self);
        // Media keys / flyout / taskbar buttons — applied here so they
        // work while minimized (eframe skips ui() then).
        for cmd in self.media.take_commands() {
            self.apply_media_cmd(cmd);
        }
        self.tick_playback(ctx);
        let np = self.now_playing();
        self.media.update(&np);
        fs_inflate_tick(ctx, std::time::Instant::now());

        // Startup self-update check — a newer stable release opens the
        // prompt unless the user already skipped that tag. Failures
        // (offline/rate limit) stay silent here; the Updates tab shows
        // them when asked.
        if let Some(res) = self.upd.check_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.upd.check_rx = None;
            if let Ok(Some(rel)) = res {
                let newer = updater::version_cmp(&rel.tag, updater::current_version())
                    == std::cmp::Ordering::Greater;
                let skipped = self.settings.updates.skipped_version.as_deref()
                    == Some(rel.tag.as_str());
                if newer && !skipped {
                    self.upd.sel = 0;
                    self.upd.open = true;
                }
                if newer || self.settings.updates.skipped_version.as_deref()
                    == Some(rel.tag.as_str())
                {
                    // Kept for the Updates tab either way — skipped
                    // updates stay installable from there.
                    self.upd.latest = Some(rel);
                }
            }
        }
        // Updates-tab release list (stable + pre) resolving.
        if let Some(res) = self.upd.rels_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.upd.rels_rx = None;
            match res {
                Ok(list) => {
                    self.upd.releases = Some(list);
                    self.upd.rels_err = None;
                }
                Err(e) => self.upd.rels_err = Some(e),
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        #[cfg(windows)]
        {
            if self.remote_tray.is_some() {
                self.check_launch_position = None;
                return;
            }
            // A taskbar launcher can restore a cascaded position after show.
            // Check once, and yield immediately to user input or a mode change.
            if let Some(start) = self.check_launch_position {
                let elapsed = start.elapsed();
                let delay = std::time::Duration::from_millis(350);
                if ui.ctx().cumulative_frame_nr() == 0 {
                    // First-frame setup can be slow while the window is hidden.
                    self.check_launch_position = Some(std::time::Instant::now());
                    ui.ctx().request_repaint();
                } else if self.mode_switch.is_some() || self.switch_settle.is_some()
                    || elapsed.as_secs() >= 2
                    || ui.ctx().input(|i| i.pointer.any_down() || i.pointer.any_pressed()
                        || i.viewport().fullscreen == Some(true) || i.viewport().minimized == Some(true)
                        || i.viewport().maximized == Some(true))
                {
                    self.check_launch_position = None;
                } else if elapsed >= delay {
                    self.check_launch_position = None;
                    win_dpi_defer::center_window(frame);
                } else {
                    ui.ctx().request_repaint_after(delay - elapsed);
                }
            }
        }
        gpu_recovery::notice(ui.ctx());
        let _ = frame; // only the unix miniwin path below uses it
        icons::set_custom_cursor(ui.ctx(), self.settings.ui.custom_cursor);
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            if self.miniwin.is_none() && !self.miniwin_tried {
                self.miniwin_tried = true;
                if let (true, Some(win), Some(rs)) = (
                    miniwin::enabled(),
                    frame.winit_window(),
                    frame.wgpu_render_state(),
                ) {
                    let w = &self.settings.window;
                    let size = Vec2::new(
                        w.mini_width.max(mini::MIN_SIZE.x),
                        w.mini_height.max(mini::MIN_SIZE.y),
                    );
                    self.miniwin = miniwin::MiniWin::new(
                        win.as_ref(),
                        rs,
                        ui.ctx().clone(),
                        size,
                        Pos2::ZERO, // parked off-screen until activated
                    );
                    // Launching straight into mini mode: map the
                    // surface now — there's no mode switch to do it.
                    if self.settings.window.mini {
                        if let Some(mw) = self.miniwin.as_mut() {
                            mw.activate(&mut self.settings);
                        }
                    }
                }
                if self.miniwin.is_none() {
                    // Not Wayland / plumbing failed — nothing will
                    // ever drain the shared-texture queue.
                    shared_tex::disable();
                }
            }
            if self.settings.window.mini && self.miniwin.is_some() {
                self.mini_frame(ui.ctx());
                return;
            }
            let mut mw = self.miniwin.take();
            self.ui_body(ui, mw.as_mut());
            // Keep the mini renderer fed + the queues drained while
            // the surface is hidden.
            if let Some(mw) = mw.as_mut() {
                mw.sync_pending();
            }
            self.miniwin = mw;
            return;
        }
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        self.ui_body(ui, ());
    }

    fn on_exit(&mut self) {
        #[cfg(windows)]
        if let Some(tray) = self.remote_tray.take() { tray.restore(&mut self.emu); }
        aes_companion::shutdown();
        gpu_recovery::shutdown();
        boot_mark("exit: stopping workers");
        self.emu.begin_shutdown();
        self.decomp.stop_session();
        self.player = None;
        boot_mark("exit: saving settings");
        settings::save(&self.settings);
        boot_mark("exit: releasing window and graphics");
    }
}

impl AesRustApp {
    /// Wayland mini mode: the main surface ghosts to a transparent,
    /// click-through frame while the whole shell paints in a floating
    /// subsurface — see miniwin.rs. The parent's RawInput is cloned,
    /// translated into mini-local coordinates and run through the
    /// mini's private egui context.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn mini_frame(&mut self, ctx: &egui::Context) {
        let Some(mut mw) = self.miniwin.take() else {
            return;
        };
        let raw = ctx.input(|i| i.raw.clone());
        // The UI scale the shell was laid out with — the router
        // mirrors the chrome's title/button geometry from it.
        let s = self.last_ui_scale;
        mw.frame(&raw, s, |u, m| self.ui_body(u, m));
        if mw.take_dirty_save() {
            let w = &mut self.settings.window;
            w.mini_x = Some(mw.pos.x);
            w.mini_y = Some(mw.pos.y);
            w.mini_width = mw.size.x;
            w.mini_height = mw.size.y;
            settings::save(&self.settings);
        }
        // The subsurface runs its own render loop — keep the main
        // repaint train going so every parent frame drives one too.
        ctx.request_repaint();
        self.miniwin = Some(mw);
    }

    fn ui_body(&mut self, ui: &mut egui::Ui, mw: MiniParam<'_>) {
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        let _ = mw;
        {
            static FRAME: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = FRAME.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if n < 3 || n == 30 || n == 120 {
                boot_mark(&format!("frame {n} built"));
            }
        }
        // Center on a mode switch without a prior position, or on launch
        // on platforms without native pre-show positioning.
        if !self.centered {
            if let Some(wa) = work_area_rect(ui.ctx()) {
                let size = ui.max_rect().size();
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(
                        wa.min.x + (wa.width() - size.x) / 2.0,
                        wa.min.y + (wa.height() - size.y) / 2.0,
                    )));
                self.centered = true;
            }
        }

        // The shader paints first so everything else (frame stroke, menu)
        // lands on top of it. Painted every frame, so always repaint.
        let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
        let is_fullscreen = ui.ctx().input(|i| i.viewport().fullscreen.unwrap_or(false));
        // Mirror the current window size into settings (un-maximized only,
        // so the restored size is the normal one). Suspended during a
        // mode switch — the mid-transition size must not corrupt the
        // outgoing slot's snapshot or race the incoming geometry.
        // Wayland reports no window position, so `inner_rect` is None
        // there — fall back to the screen rect (identical size in
        // points) or the size is never persisted.
        let cur_size = ui
            .ctx()
            .input(|i| i.viewport().inner_rect)
            .map(|r| r.size())
            .unwrap_or_else(|| ui.ctx().content_rect().size());
        // After a switch, the window may still have the OLD shell's
        // size (Wayland applies resizes late; the veil only holds
        // 0.45s). Mirroring then wrote the old size into the new
        // slot — the "wrong persisted sizes / broken size after
        // switching back" bug.
        let mirror_ready = {
            let w = &self.settings.window;
            let target = if w.mini {
                Vec2::new(w.mini_width.max(mini::MIN_SIZE.x), w.mini_height.max(mini::MIN_SIZE.y))
            } else {
                Vec2::new(w.width.max(360.0), w.height.max(260.0))
            };
            let min = if w.mini { mini::MIN_SIZE } else { Vec2::new(360.0, 260.0) };
            let ready = self.switch_settle.as_mut().is_none_or(|s| {
                let elapsed = s.at.elapsed().as_secs_f32();
                let since_sent = s.sent.elapsed().as_secs_f32();
                let ready = s.ready(cur_size, target, elapsed);
                let retry = s.resize && switch_resend_due(cur_size, target, elapsed, since_sent);
                if s.floor == SwitchFloor::Raised
                    && (ready || since_sent >= 0.25 || maximized || is_fullscreen)
                {
                    ui.ctx().send_viewport_cmd(ViewportCommand::MinInnerSize(min));
                    s.floor = SwitchFloor::Restored;
                } else if !ready && retry && !maximized && !is_fullscreen {
                    let floor = s.retry_min(cur_size, target, min, elapsed);
                    ui.ctx().send_viewport_cmd(ViewportCommand::MinInnerSize(floor));
                    ui.ctx().send_viewport_cmd(ViewportCommand::InnerSize(target));
                    if floor != min {
                        s.floor = SwitchFloor::Raised;
                    }
                    s.sent = std::time::Instant::now();
                }
                if s.floor == SwitchFloor::Raised {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
                }
                ready
            });
            if ready {
                self.switch_settle = None;
            }
            ready
        };
        if !maximized && !is_fullscreen && self.mode_switch.is_none() && mirror_ready {
            let size = cur_size;
            #[cfg(not(windows))]
            {
                static LAST: std::sync::Mutex<Option<egui::Vec2>> =
                    std::sync::Mutex::new(None);
                let mut last = LAST.lock().unwrap();
                if *last != Some(size) {
                    *last = Some(size);
                    boot_mark(&format!("window size {size:?}"));
                }
            }
            let w = &mut self.settings.window;
            if w.mini {
                w.mini_width = size.x;
                w.mini_height = size.y;
            } else {
                w.width = size.x;
                w.height = size.y;
            }
            // Position too — the mode switch restores the other
            // shell's rect verbatim (None on Wayland — positions stay
            // unset there and the window centers instead).
            if let Some(outer) = ui.ctx().input(|i| i.viewport().outer_rect) {
                if w.mini {
                    w.mini_x = Some(outer.min.x);
                    w.mini_y = Some(outer.min.y);
                } else {
                    w.x = Some(outer.min.x);
                    w.y = Some(outer.min.y);
                }
            }
        }

        // Mini is a separate shell. Its small bounds must not shrink the
        // main window settings or make the mini controls unreadable.
        let dpi = ui.ctx().input(|i| i.viewport().native_pixels_per_point).unwrap_or(1.);
        let normal_size = if self.settings.window.mini {
            Vec2::new(self.settings.window.width, self.settings.window.height)
        } else {
            cur_size
        };
        let auto_percent = auto_ui_percent(normal_size, dpi);
        let s = self.settings.ui.scale_percent.unwrap_or(auto_percent) / 100.;
        self.last_ui_scale = s;
        // Fullscreen hides the title bar — the content covers the
        // whole screen.
        let bar_h = if is_fullscreen {
            0.0
        } else if self.settings.window.mini {
            MINI_TITLE_BAR_HEIGHT * s
        } else {
            TITLE_BAR_HEIGHT * s
        };

        let dt = ui.ctx().input(|i| i.stable_dt).min(0.1);
        let elapsed = ui.ctx().input(|i| i.time) as f32;
        // Cold-start fade: a black veil over the whole window lifting
        // over ~0.6s so the first frame doesn't pop.
        let boot_t = (self.started.elapsed().as_secs_f32() / 0.6).min(1.0);
        self.nav.advance(dt);
        if matches!(self.nav, Nav::Fading { .. }) {
            // Nothing else repaints while idle — without this the
            // crossfade stalls until the next OS event arrives.
            ui.ctx().request_repaint();
        }
        if self.settings.effects.animate_title && !is_fullscreen {
            // Use wall time across idle frames and wake only for the next glitch step.
            self.logo.advance(ui.input(|i| i.unstable_dt), "AES Oxide");
            ui.ctx().request_repaint_after(self.logo.next_step());
        }

        let radius = if maximized || is_fullscreen {
            0
        } else {
            CORNER_RADIUS
        };
        let frame_rect = ui.max_rect();
        let content = Rect::from_min_max(
            Pos2::new(frame_rect.min.x, frame_rect.min.y + bar_h),
            frame_rect.max,
        );

        // Opaque backdrop under the content area: the window itself is
        // transparent, and while the shader fades out the view below must
        // not bleed through to the desktop.
        ui.painter().rect_filled(
            content,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: radius,
                se: radius,
            },
            Color32::BLACK,
        );

        let alpha_main = self.nav.alpha(View::Main);
        if self.about.as_ref().is_some_and(|show| show.closing) {
            self.about = None;
        }
        let showing_about = self.about.is_some();
        let about_alpha = self.about.as_mut().map_or(0., |show| show.begin_frame(ui));
        let about_opaque = about_alpha >= 1.;
        let home_shader = !about_opaque && alpha_main > 0.001 && self.settings.effects.show_shadertoy;
        if let Some(toy) = &mut self.shadertoy {
            toy.designs = self.settings.effects.shader_designs;
            if toy.current() != self.settings.effects.shadertoy {
                toy.select(&self.settings.effects.shadertoy);
            }
            if home_shader {
                ui.painter().add(egui_wgpu::Callback::new_paint_callback(
                    frame_rect,
                    // u_corner is measured in physical px
                    // (gl_FragCoord space) — convert the radius.
                    toy.callback(
                        f32::from(radius) * ui.ctx().pixels_per_point(),
                        alpha_main,
                        self.settings.effects.song_tint,
                    ),
                ));
                // The shader animates — keep the frame loop going.
                ui.ctx().request_repaint();
            }
        }

        // The back button is part of each view's chrome, so it crossfades
        // exactly like the content: out with the outgoing view during the
        // first half, in with the incoming view during the second.
        // The mini shell has no back navigation — hide the button
        // regardless of which view was active when it opened.
        let back_alpha = if self.settings.window.mini {
            0.0
        } else {
            match &self.nav {
                Nav::Settled(View::Main) => 0.0,
                Nav::Settled(_) => 1.0,
                Nav::Fading { from, to, t } => {
                    if *t < 0.5 {
                        if *from == View::Main {
                            0.0
                        } else {
                            1.0 - ease(t * 2.0)
                        }
                    } else if *to == View::Main {
                        0.0
                    } else {
                        ease((t - 0.5) * 2.0)
                    }
                }
            }
        };
        let back_alpha = f32::max(back_alpha, about_alpha);
        let mut back_clicked = false;
        let mut esc_back = false;
        let mut mini_clicked = false;
        // Set by the title-bar's fullscreen-exit button — consumed
        // after the frame to open the exit confirmation.
        let mut fs_exit_req = false;
        let mut fs_enter_req = false;
        let mut gear_clicked = false;
        let mut more = None;

        self.waveform_bar.advance(dt, self.waveform.decoded_buckets, self.waveform_rx.is_none());

        let Self {
            about,
            icons,
            menu_scales,
            logo,
            lacrima,
            clock,
            player_widget,
            player_info,
            shader_widget,
            playing_cover,
            widget_edit,
            settings,
            nav,
            settings_open,
            settings_tab,
            preview_dirty,
            last_save,
            albums,
            album_row,
            album_rx,
            player,
            waveform,
            waveform_loading,
            waveform_bar,
            transport,
            spectrum,
            spectrum_colors,
            palette_pending,
            palette_gen,
            palette_fade,
            search,
            album_search,
            carousel,
            track_info_rx,
            tag_editor,
            url_prompt,
            resolve_rx,
            feeds,
            playlist_rx,
            url_info_rx,
            dur_loader,
            playing_cover_rx,
            album_cover_rx,
            scan_seen,
            playing_track,
            pending_play,
            sel_owner,
            emu_sel_owner,
            alt_down,
            alt_clean,
            fs_exit,
            upd,
            del_prompt,
            notice,
            emu_close,
            app_exit,
            shader_upd,
            decomp,
            emu,
            shadertoy,
            ..
        } = self;
        album_row.syncing_feeds = feeds.syncing().collect();
        let subscriptions = &settings.library.album_feeds;
        if album_row.feed_dirs.len() != subscriptions.len()
            || !album_row.feed_dirs.iter().eq(subscriptions.keys()) {
            album_row.feed_dirs = subscriptions.keys().cloned().collect();
        }
        let importing_channel = matches!(playlist_rx, Some(channel_import::Import::Channel(_)));
        if let Some(import) = playlist_rx {
            use channel_import::Update;
            let keep = match import.poll(ui.ctx(), albums, &mut settings.library) {
                Update::Waiting => true,
                Update::Stop => false,
                Update::Error(message) => {
                    *notice = Some((message, ui.ctx().input(|i| i.time) + 5.0));
                    false
                }
                Update::RefreshFeed(dir) => {
                    if let Some(feed) = settings.library.album_feeds.get(&dir) {
                        album_row.reveal_dir = Some(dir.clone());
                        feeds.start(ui.ctx(), &settings.library, dir, feed.link.clone(), true);
                    }
                    false
                }
                Update::Playlist(urls) => {
                    let added: Vec<_> = urls.iter().filter_map(|u| carousel.add_url(u)).collect();
                    if !added.is_empty() {
                        persist_url_items(carousel, albums, settings);
                        url_info_rx.push(library::spawn_url_info(added, carousel.album_title()));
                        ui.ctx().request_repaint();
                    }
                    false
                }
                Update::Stored { index, urls, more, total } => {
                    let album = &albums[index];
                    let dir = album.dir.to_string_lossy().into_owned();
                    album_search.text.clear();
                    search.text.clear();
                    album_row.reveal_dir = Some(dir.clone());
                    // Commit before showing the next prompt. Append in place
                    // so earlier metadata jobs and scroll position survive.
                    if carousel.album_key() == Some(dir.as_str()) {
                        let added = urls.iter().filter_map(|u| carousel.add_url(u)).collect();
                        url_info_rx.push(library::spawn_url_info(added, carousel.album_title()));
                        settings::save(settings);
                    } else {
                        open_album(album, settings, carousel, album_cover_rx, url_info_rx);
                    }
                    if !more {
                        let noun = if total == 1 { "video" } else { "videos" };
                        *notice = Some((format!("Added {total} {noun}"), ui.ctx().input(|i| i.time) + 3.0));
                    }
                    more
                }
            };
            if !keep {
                url_prompt.playlist_busy = false;
                *playlist_rx = None;
            }
        }
        // Metadata for loaded items lands per-item from the worker
        // pool — patch each label as it arrives (and swap the guessed
        // thumbnail for the real one on url items). The receiver is
        // dropped only when every worker finished.
        let mut infos_landed = false;
        drain_item_info(url_info_rx, |p, info| {
            if info.duration.is_none() {
                dur_loader.offer(&p);
            }
            carousel.apply_info(&p, &info);
            infos_landed = true;
        });
        if carousel.poll_playing_labels(playing_track.as_deref()) || !url_info_rx.is_empty() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        // Duration backfill results — update the row live and persist
        // into the metadata cache (merge-only: a stub entry with an
        // empty title would suppress the online-metadata fetch next
        // load, so items without an entry keep it session-local).
        for (p, d) in dur_loader.poll() {
            carousel.set_item_duration(&p, d);
            let url = youtube::clean_video_link(&p.to_string_lossy());
            if let Some(mut m) = meta_cache::load(&url) {
                if m.duration.is_none() {
                    m.duration = Some(d);
                    meta_cache::save(&url, &m);
                }
            }
        }
        if infos_landed {
            // Items' covers upgraded to the resolved thumbs — mirror
            // them into the loaded album tile's web fan so the tile
            // tracks item updates live.
            if let Some(key) = carousel.album_key().map(|k| k.to_string()) {
                if let Some(a) = albums.iter_mut().find(|a| a.dir.to_string_lossy() == key) {
                    let covers = carousel.url_covers();
                    let n = covers.len();
                    a.sync_url_covers(covers, n);
                }
            }
            ui.ctx().request_repaint();
        }
        // The opened album's top cover decoded on a worker — apply the
        // spectrum gradient + shadertoy palette, but only if that
        // album is still the loaded one AND nothing is playing: a
        // track keeps its own palette across album switches until a
        // new item starts (start_track/playing_cover_rx own it then).
        if let Some(rx) = album_cover_rx.as_ref() {
            match rx.try_recv() {
                Ok((dir, img)) => {
                    if album_palette_applies(
                        carousel.album_key() == Some(dir.as_str()),
                        playing_track.is_some(),
                    ) {
                        // Idle palette change — commits through the
                        // fade so the recolor eases in.
                        commit_cover_palette(
                            spectrum_colors,
                            palette_fade,
                            shadertoy,
                            &settings.spectrum.gradient,
                            img,
                        );
                    }
                    *album_cover_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    *album_cover_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        // The url item's remote cover decoded on a worker. A
        // start_track-armed `palette_pending` stages art + palette
        // until playback is audible — they land together at promote;
        // with no stage armed (a restored or tag-refreshed track)
        // the cover + palette apply now.
        if let Some(rx) = playing_cover_rx.as_ref() {
            match rx.try_recv() {
                Ok((path, img)) => {
                    if playing_track.as_ref() == Some(&path) {
                        // Fill the stage only when it's THIS track's —
                        // a pending for another track is superseded
                        // (the gate drops it), not filled by this cover.
                        if palette_pending
                            .as_ref()
                            .is_some_and(|pp| pp.path == path)
                        {
                            if let Some(pp) = palette_pending.as_mut() {
                                pp.colors = img
                                    .as_ref()
                                    .map(|i| spectrum_bar::dominant_colors(i, 3));
                                pp.img = img.clone();
                            }
                        } else {
                            commit_cover_palette(
                                spectrum_colors,
                                palette_fade,
                                shadertoy,
                                &settings.spectrum.gradient,
                                img.clone(),
                            );
                            *playing_cover = img.map(|image| PlayingCover::new(ui.ctx(), image));
                        }
                    }
                    *playing_cover_rx = None;
                }
                // A dead worker must not hold the promote gate open —
                // treat as "cover resolved to nothing".
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    if let Some(pp) = palette_pending.as_mut() {
                        if pp.img.is_none() {
                            pp.colors = None;
                        }
                    }
                    *playing_cover_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        // Palette lifecycle, once per frame:
        // 1. `palette_pending` — a freshly opened track's palette is
        //    held until the decoder applied the source AND the output
        //    consumed its first frame (load_gen bump + position > 0),
        //    so colors never change while the previous song is still
        //    audible. A cover fetch still in flight also holds it.
        // 2. `palette_fade` — once released, the displayed palette
        //    eases toward the new colors so the recolor crossfades.
        if let Some(pp) = palette_pending.as_mut() {
            if let Some(p) = player.as_ref() {
                if p.state() == audio::PlayerState::Playing {
                    pp.saw_playing = true;
                }
            }
            // A stage superseded by a different loaded track is stale.
            let current = Some(&pp.path) == playing_track.as_ref();
            let promoted = player.as_ref().is_some_and(|p| {
                palette_promote(
                    *palette_gen,
                    p.load_gen(),
                    p.position().as_secs_f64(),
                    p.state(),
                    pp.saw_playing,
                    pp.armed.elapsed().as_secs_f32(),
                )
            }) || player.is_none();
            // A promoted stage also waits for its cover fetch to
            // drain — promoting early would commit with img still
            // None (read as "no art") and fade the palette out.
            if !current || (promoted && playing_cover_rx.is_none()) {
                let pp = palette_pending.take().unwrap();
                // A stale stage just drops; a promoted one commits.
                if current {
                    commit_cover_palette(
                        spectrum_colors,
                        palette_fade,
                        shadertoy,
                        &settings.spectrum.gradient,
                        pp.img.clone(),
                    );
                    // The displayed cover (vinyl label, mini slot)
                    // lands with the palette — the mini view
                    // crossfades the swap itself.
                    *playing_cover = pp.img.map(|image| PlayingCover::new(ui.ctx(), image));
                }
            }
        }
        if let Some(f) = palette_fade.as_ref() {
            // Spectrum, mini wash, EQ tint all read spectrum_colors —
            // the shader gets the same blended step pushed per frame.
            let t =
                (f.started.elapsed().as_secs_f32() / PALETTE_FADE_S).min(1.0);
            let cur = lerp_palette(&f.from, &f.to, ease(t));
            if let Some(toy) = shadertoy.as_mut() {
                toy.set_palette(&cur);
            }
            *spectrum_colors = Some(cur);
            if t >= 1.0 {
                *spectrum_colors = f.end.clone();
                *palette_fade = None;
            }
            ui.ctx().request_repaint();
        }
        // Pump the spectrum tap once per frame (Lacrima's analyzer also
        // runs regardless of the visible view). Bars settling after a
        // pause need frames to decay.
        if spectrum.update(player.as_mut(), dt, &settings.spectrum) && nav.alpha(View::Music) > 0.0
        {
            ui.ctx().request_repaint();
        }
        let (widget_area, widget_scale) = if !settings.window.mini && frame_rect.is_positive()
            && content.is_positive()
        {
            widgets::layout(
                [&mut clock.frame, &mut player_widget.frame, &mut player_info.frame],
                &mut settings.widget_canvas,
                frame_rect,
                content,
                dock_scale(content, s) * DOCK_RESERVE / s,
                s,
            )
        } else {
            (content, s)
        };
        // Feed the shadertoy's iChannel0 spectrum texture + iMouse, and
        // keep the GPU selection in sync with the persisted name (the
        // UI-tab ComboBox writes settings, this applies it live).
        if let Some(toy) = shadertoy {
            let playing_rate = player.as_ref()
                .filter(|p| p.state() == audio::PlayerState::Playing && !p.buffering())
                .map(|p| p.output_rate());
            toy.update_spectrum(spectrum.shader_bins(), playing_rate, dt);
            let ctx = ui.ctx();
            let ppp = ctx.pixels_per_point();
            let h_px = frame_rect.height() * ppp;
            let pos = ctx.input(|i| i.pointer.latest_pos());
            let org = ctx.input(|i| i.pointer.press_origin());
            let down = ctx.input(|i| i.pointer.primary_down());
            let (mx, my) = pos
                .map(|p| (p.x * ppp, h_px - p.y * ppp))
                .unwrap_or((0.0, 0.0));
            let (cx, cy) = org
                .map(|p| (p.x * ppp, h_px - p.y * ppp))
                .unwrap_or((mx, my));
            toy.set_mouse([mx, my, if down { cx } else { -cx }, cy]);
            // u_disc occluder — the player widget's disc in GL coords
            // (ShaderDiscOccluderSync); inactive when the widget is hidden
            // or off the Main view.
            let d = if player_widget.visible
                && player_widget.rect.is_positive()
                && nav.alpha(View::Main) > 0.001
            {
                Some(widgets::disc_layout(player_widget.rect))
            } else {
                None
            };
            if let Some(d) = d {
                toy.set_disc(
                    d.center.x * ppp,
                    h_px - d.center.y * ppp,
                    d.ring_radius * ppp,
                    true,
                );
            } else {
                toy.set_disc(0.0, 0.0, 0.0, false);
            }
        }
        // Track tag metadata landed — upgrade the cover items' labels.
        let infos = track_info_rx.as_ref().and_then(|rx| rx.try_recv().ok());
        if let Some(infos) = infos {
            carousel.set_info(infos);
            *track_info_rx = None;
        }
        let back_icon = icons.back.id();
        let settings_icon = icons.settings.id();
        let settings_active = *settings_open;
        let animate_title = settings.effects.animate_title;
        let interactive = matches!(nav, Nav::Settled(_));
        // Normal ⇄ mini crossfade. Phase 1: content dims to black in
        // its own window — resizing early would visibly squash the
        // outgoing view into the incoming rect. Phase 2: the flag +
        // target geometry land together at full black, and the veil
        // holds until the OS reports the target inner size (a real
        // wait, not a guessed delay). Phase 3: fade back in.
        const SWITCH_OUT: f32 = 0.22;
        const SWITCH_IN: f32 = 0.3;
        const SWITCH_HOLD: f32 = 0.45;
        let mut switch_fade = 0.0f32;
        if let Some(sw) = &mut self.mode_switch {
            let t = sw.at.elapsed().as_secs_f32();
            if !sw.swapped && t >= SWITCH_OUT {
                let from = ui
                    .ctx()
                    .input(|i| i.viewport().inner_rect)
                    .map(|r| r.size())
                    .unwrap_or_else(|| ui.ctx().content_rect().size());
                // On Wayland the flip swaps surfaces (ghost parent ⇄
                // floating mini); elsewhere it's a window resize.
                #[cfg(all(unix, not(target_os = "macos")))]
                let via_subsurface = if let Some(m) = mw {
                    m.apply_mode(settings);
                    true
                } else {
                    false
                };
                #[cfg(not(all(unix, not(target_os = "macos"))))]
                let via_subsurface = false;
                if !via_subsurface {
                    apply_window_mode(ui.ctx(), settings, &mut self.centered);
                }
                sw.swapped = true;
                let now = std::time::Instant::now();
                self.switch_settle = Some(SwitchSettle {
                    at: now,
                    from,
                    sent: now,
                    resize: !via_subsurface,
                    wayland: self.wayland && !via_subsurface,
                    saw_target: false,
                    floor: SwitchFloor::Normal,
                });
            }
            // Smoothstep on both halves — the veil eases in, sits at
            // black for the geometry swap, and eases back out.
            let ease = |x: f32| {
                let x = x.clamp(0.0, 1.0);
                x * x * (3.0 - 2.0 * x)
            };
            switch_fade = if t < SWITCH_OUT {
                ease(t / SWITCH_OUT)
            } else {
                let applied = sw.swapped && {
                    let w = &settings.window;
                    let (tw, th) = if w.mini {
                        (w.mini_width, w.mini_height)
                    } else {
                        (w.width, w.height)
                    };
                    // Wayland reports no inner_rect — the surface's
                    // own size (content_rect) still tells whether the
                    // compositor applied the resize, so the veil holds
                    // until it has instead of revealing the new
                    // layout in the old-size window.
                    let size = ui
                        .ctx()
                        .input(|i| i.viewport().inner_rect)
                        .map(|r| r.size())
                        .unwrap_or_else(|| ui.ctx().content_rect().size());
                    switch_size_applied(size, egui::vec2(tw, th))
                };
                if applied || t >= SWITCH_OUT + SWITCH_HOLD {
                    let at = sw.done.get_or_insert_with(std::time::Instant::now);
                    1.0 - ease(at.elapsed().as_secs_f32() / SWITCH_IN)
                } else {
                    1.0
                }
            };
            if sw.done.is_some() && switch_fade <= 0.0 {
                self.mode_switch = None;
                switch_fade = 0.0;
            }
            ui.ctx().request_repaint();
        }
        // While the settings overlay is open (or fading) nothing
        // behind it accepts input — including the carousel's raw
        // pointer paths that bypass egui's widget hit routing.
        let overlay_slide =
            ui.ctx()
                .animate_bool_with_time(egui::Id::unique("settings-overlay"), *settings_open, 0.3);
        let player_interactive = interactive
            && !remote::is_open(ui.ctx())
            && !showing_about
            && !importing_channel
            && self.mode_switch.is_none()
            && overlay_slide < 0.001
            && !url_prompt.is_open()
            && !fs_exit.open
            && !del_prompt.open
            && !emu_close.open
            && !app_exit.open
            && !shader_upd.open;
        transport.metadata_open = tag_editor.is_open();
        let eq_open = nav.target() == View::Music && !settings.window.mini && transport.equalizer_open;
        let view_interactive = player_interactive && !transport.metadata_open && !eq_open;
        // Only compact music can still put the scrollbar on the resize edge.
        let resize_exclude = if !settings.window.mini && nav.target() == View::Music
            && transport.album_list_open && transport.compact_mix() >= 0.999
        {
            let row = album_row_rect(content, s);
            let zone = album_row::AlbumRow::scroll_zone(row, s);
            Some(Rect::from_min_max(
                Pos2::new(zone.min.x + RESIZE_BORDER, zone.min.y),
                Pos2::new(content.max.x - RESIZE_BORDER, content.max.y),
            ))
        } else {
            None
        };
        // Override only the displayed colors. The current cover palette keeps
        // updating in the background so leaving Crimson restores it immediately.
        let crimson = shadertoy::scenes::active(&settings.effects) == Some(1);
        waveform_bar.set_design_palette(shadertoy::scenes::waveform(&settings.effects), dt);
        let track_color = if crimson {
            Some(shadertoy::scenes::RED)
        } else {
            active_cover_color(settings.effects.song_tint, player.as_ref().map(|p| p.state()),
                playing_cover.as_ref().map(|cover| cover.accent))
        };
        let song_palette = if crimson {
            Some(shadertoy::scenes::RED_PALETTE.as_slice())
        } else {
            spectrum_colors.as_deref().filter(|_| settings.effects.song_tint)
        };
        let oxide_accent = if crimson { track_color } else { track_color.map(waveform_bar::readable_accent) };
        // Refresh before painting any view, even when playback stops outside Audio.
        let oxide_accent = settings.emulation.remote_accent
            .map(|[r, g, b]| Color32::from_rgb(r, g, b)).or(oxide_accent);
        let [r, g, b, _] = oxide_accent.unwrap_or(remote::BLUE).to_array();
        aes_companion::accent([r, g, b]);
        set_song_tint(ui.ctx(), if settings.window.mini && !crimson { None } else { oxide_accent });
        if let Some(color) = song_tint(ui.ctx()) {
            let visuals = ui.visuals_mut();
            visuals.selection.bg_fill = Color32::from_gray(24).lerp_to_gamma(color, 0.35);
            visuals.selection.stroke.color = color;
            visuals.hyperlink_color = color;
        }
        lacrima_window_frame(
            ui,
            "AES Oxide",
            logo,
            logo::TitleColors::new(oxide_accent, song_palette),
            elapsed,
            back_icon,
            back_alpha,
            &mut back_clicked,
            settings_icon,
            settings_active,
            &mut gear_clicked,
            &mut more,
            settings.window.mini,
            &mut mini_clicked,
            animate_title,
            s,
            resize_exclude,
            &mut fs_exit_req,
            &mut fs_enter_req,
            emu,
            !showing_about && nav.target() == View::Emulation && !*settings_open,
            search,
            !showing_about && nav.target() == View::Music && !*settings_open && !tag_editor.is_open() && !eq_open && !upd.open,
            decomp,
            !showing_about && nav.target() == View::Recomp && !*settings_open && !upd.open,
            |ui| {
                if let Some(show) = about {
                    // Capture clicks before the outgoing view can act on them.
                    ui.interact(content, ui.scope_id().with("about-layer"), Sense::click_and_drag());
                    show.draw(ui, content, about_alpha);
                }
            },
            |ui, emu, search, decomp| {
                if about_opaque {
                    return;
                }
                // Only the main view owns the widget menu. Don't register a
                // full-area click target behind the other views' menus.
                let widget_menu_active = nav.allows_widget_menu(view_interactive, settings.window.mini)
                    && !*settings_open && !upd.open;
                if widget_menu_active {
                    ui.interact(content, egui::Id::unique("content-area"), Sense::click())
                        .context_menu(|ui| {
                            widget_menu(
                                ui,
                                &mut clock.frame,
                                &mut player_widget.frame,
                                &mut player_info.frame,
                                widget_edit,
                                &mut settings.effects,
                                preview_dirty,
                                &mut settings.widget_canvas,
                                content,
                                frame_rect,
                                s,
                            );
                        });
                }

                let mut ended = false;
                let mut row_action = album_row::Action::None;
                let mut seek_secs = None;
                let mut play_path = None;
                let mut edit_path = None;
                let mut prompt_kind = None;
                let mut delete_path = None;
                let mut clear_album = false;
                let mut export_album = false;
                // A delete confirmed last frame re-injects as the
                // original action — the `confirmed` flags make the
                // handlers run instead of re-asking the prompt.
                let mut items_confirmed = false;
                let mut albums_confirmed = false;
                match del_prompt.confirmed.take() {
                    Some(PendingDelete::Items(p)) => {
                        delete_path = Some(p);
                        items_confirmed = true;
                    }
                    Some(PendingDelete::Albums(d)) => {
                        row_action = album_row::Action::DeleteAlbum(d);
                        albums_confirmed = true;
                    }
                    Some(PendingDelete::Roms(p)) => {
                        emu.remove_games(&mut settings.emulation, &p);
                    }
                    Some(PendingDelete::Decomp { slug, .. }) => {
                        decomp.uninstall(&slug, ui.ctx());
                    }
                    None => {}
                }
                // ROM-item removals from the card menu wait on the
                // same confirmation dialog.
                if let Some(paths) = emu.pending_delete.take() {
                    del_prompt.request(PendingDelete::Roms(paths), ui.ctx());
                }
                // EQ band gains mutate inside music_view — snapshot for
                // the dirty check since fx_before is taken after it.
                let eq_before = settings.equalizer.bands;
                let mut audio_area = content;
                ui.scope_builder(UiBuilder::new().max_rect(content), |ui| {
                    // The mini shell replaces the whole view stack —
                    // its outputs land in the same vars the shared
                    // action tail below already handles.
                    if settings.window.mini {
                        let stream_loading =
                            playing_track.as_ref().is_some_and(|t| library::is_url(t))
                                && (resolve_rx.is_some()
                                    || player.as_ref().is_some_and(|p| p.buffering()));
                        let mout = mini::view(
                            ui,
                            content,
                            view_interactive,
                            carousel,
                            albums,
                            album_row,
                            player.as_ref(),
                            playing_track.as_deref(),
                            playing_cover.as_ref().map(|cover| &cover.texture),
                            palette_pending.is_some(),
                            stream_loading,
                            &waveform.levels,
                            *waveform_loading,
                            waveform_bar,
                            transport,
                            spectrum,
                            &mut settings.spectrum,
                            &mut settings.equalizer,
                            Color32::from_rgb(
                                settings.carousel.grid_bg[0],
                                settings.carousel.grid_bg[1],
                                settings.carousel.grid_bg[2],
                            ),
                            song_palette,
                            Color32::from_rgb(
                                settings.audio.volume_knob_color[0],
                                settings.audio.volume_knob_color[1],
                                settings.audio.volume_knob_color[2],
                            ),
                            s,
                            settings.window.width / s,
                            settings.ui.progress_knob,
                            settings.ui.mini_btn_scale,
                            search,
                            album_search,
                        );
                        if let Some(t) = mout.seek {
                            seek_secs = Some(t);
                        }
                        if let Some(p) = mout.play {
                            play_path = Some(p);
                        }
                        // Prev/next resolve exactly like the band's:
                        // prev restarts the track once it's past 3s,
                        // otherwise walks back one item; next walks
                        // forward. RepeatAll wraps at the album edges.
                        let wrap = transport.repeat == transport::RepeatMode::All;
                        match mout.step {
                            transport::Step::Prev => {
                                if let Some(cur) = playing_track.as_deref() {
                                    if player
                                        .as_ref()
                                        .is_some_and(|p| p.position().as_secs_f64() > 3.0)
                                    {
                                        if seek_secs.is_none() {
                                            seek_secs = Some(0.0);
                                        }
                                    } else {
                                        play_path = carousel
                                            .step_path(cur, -1, wrap)
                                            .or_else(|| play_path.take());
                                    }
                                }
                            }
                            transport::Step::Next => {
                                if let Some(cur) = playing_track.as_deref() {
                                    play_path = carousel
                                        .step_path(cur, 1, wrap)
                                        .or_else(|| play_path.take());
                                }
                            }
                            transport::Step::None => {}
                        }
                        // The albums list's Enter/double-click —
                        // opens through the same path the main view
                        // uses.
                        if let Some(dir) = mout.open {
                            if let Some(album) = albums
                                .iter()
                                .find(|a| a.dir.to_string_lossy() == dir)
                            {
                                open_album(
                                    album,
                                    settings,
                                    carousel,
                                    album_cover_rx,
                                    url_info_rx,
                                );
                            }
                        }
                        // The albums list's inline rename — the same
                        // title override the strip's editor applies.
                        if let Some((dir, title)) = mout.rename {
                            apply_album_rename(&dir, &title, albums, carousel, &mut settings.library);
                            settings::save(settings);
                        }
                        // Playlist row's "Edit Metadata" — the tag
                        // editor's compact overlay paints below.
                        if let Some(p) = mout.edit {
                            tag_editor.open(&ui.ctx().clone(), p);
                        }
                        // The mini prompt's confirmed deletes apply
                        // through the same handlers the main view's
                        // delete flow uses.
                        match mout.delete {
                            Some(PendingDelete::Items(paths)) => apply_delete_items(
                                paths,
                                carousel,
                                albums,
                                settings,
                                player,
                                playing_track,
                                playing_cover,
                                waveform_loading,
                                ui.ctx(),
                            ),
                            Some(PendingDelete::Albums(dirs)) => apply_delete_albums(
                                dirs,
                                albums,
                                album_row,
                                carousel,
                                settings,
                                player,
                                playing_track,
                                playing_cover,
                                waveform_loading,
                            ),
                            _ => {}
                        }
                        // A landed album reorder — persist like the
                        // strip's take_order_dirty drain does.
                        if mout.albums_dirty {
                            remember_album_order(albums, &mut settings.library);
                            settings::save(settings);
                        }
                        // The "+" footer's menu — same code paths the
                        // carousel/strip context menus run.
                        match mout.menu {
                            // "Add Files" (Lacrima's AddItemsCommand) —
                            // picked files append to the loaded album
                            // and persist via library.added_items;
                            // metadata resolves on the info worker.
                            Some(mini::MiniMenu::AddFiles) => {
                                if let Some(files) = rfd::FileDialog::new()
                                    .set_title("Add music files")
                                    .add_filter("Audio", library::AUDIO_EXTS)
                                    .pick_files()
                                {
                                    let added = carousel.add_files(&files);
                                    if !added.is_empty() {
                                        persist_url_items(carousel, albums, settings);
                                        url_info_rx.push(library::spawn_url_info(
                                            added,
                                            carousel.album_title(),
                                        ));
                                        ui.ctx().request_repaint();
                                    }
                                }
                            }
                            Some(mini::MiniMenu::AddUrl) => {
                                url_prompt.open(url_prompt::Kind::Url, &ui.ctx().clone());
                            }
                            Some(mini::MiniMenu::AddPlaylist) => {
                                url_prompt
                                    .open(url_prompt::Kind::Playlist, &ui.ctx().clone());
                            }
                            Some(mini::MiniMenu::CreateAlbum) => {
                                let after = mout.create_after.or_else(|| {
                                    albums.last().map(|a| a.dir.to_string_lossy().into_owned())
                                });
                                let (dir, title) = create_virtual_album(albums, &mut settings.library, after.as_deref());
                                album_search.text.clear();
                                settings::save(settings);
                                // The strip's inline editor only
                                // paints in the normal view — arm the
                                // albums list's own title editor.
                                ui.ctx().data_mut(|d| {
                                    d.insert_temp(
                                        egui::Id::unique("mv-album-edit"),
                                        (dir, title, false),
                                    );
                                });
                            }
                            Some(mini::MiniMenu::AddFolder) => {
                                if let FolderPick::Duplicate = add_music_folder(
                                    settings,
                                    album_row,
                                    albums,
                                    scan_seen,
                                    album_rx,
                                ) {
                                    *notice = Some((
                                        "Album already added".to_string(),
                                        ui.ctx().input(|i| i.time) + 2.5,
                                    ));
                                }
                            }
                            None => {}
                        }
                        // The modals (tag editor in its compact
                        // layout, the Add Url prompt) paint here. The
                        // `return` below only leaves this view scope —
                        // the overlay tail after it still runs and
                        // skips its own copies in mini mode.
                        // Saves refresh through the same path the main
                        // view drains.
                        if tag_editor.is_open() {
                            tag_editor.ui_compact(ui, content, s);
                        }
                        if let Some(saved) = tag_editor.take_saved() {
                            on_tag_saved(
                                &saved,
                                album_row,
                                carousel,
                                url_info_rx,
                                track_info_rx,
                                playing_track.as_deref(),
                                playing_cover,
                                playing_cover_rx,
                                palette_pending,
                                ui.ctx(),
                            );
                        }
                        run_url_prompt(
                            ui,
                            content,
                            s,
                            url_prompt,
                            carousel,
                            albums,
                            settings,
                            url_info_rx,
                            playlist_rx,
                            feeds,
                        );
                        paint_notice(ui, content, notice, s);
                        return;
                    }
                    let a = nav.alpha(View::Main);
                    if a > 0.0 {
                        ui.set_opacity(a);
                        if let Some(i) =
                            main_menu(ui, icons, menu_scales, view_interactive, s, oxide_accent)
                        {
                            menu_activate(i, menu_entries(icons).len(), settings_open, nav);
                        }
                        let cout = clock.ui(
                            ui,
                            widget_area,
                            frame_rect,
                            *widget_edit && view_interactive,
                            elapsed,
                            widget_scale,
                        );
                        ended = cout.ended;
                        let state = player.as_ref().map_or(audio::PlayerState::Stopped, |p| p.state());
                        let playing = state == audio::PlayerState::Playing;
                        let tint = track_color;
                        let mut pout = player_widget.ui(
                            ui,
                            widget_area,
                            frame_rect,
                            *widget_edit && view_interactive,
                            view_interactive,
                            elapsed,
                            widget_scale,
                            playing_cover.as_ref().map(|cover| &cover.texture),
                            player
                                .as_ref()
                                .map(|p| p.position().as_secs_f64())
                                .unwrap_or(0.0),
                            player
                                .as_ref()
                                .map(|p| p.duration().as_secs_f64())
                                .unwrap_or(0.0),
                            state,
                        );
                        ended = ended || pout.ended;
                        // PlayerInfo strip — the active item's
                        // title/artist/album + "position / duration".
                        let info_track = playing_track
                            .as_deref()
                            .map(|tp| carousel.display_for(tp));
                        let (iout, control, seek) = player_info.ui(
                            ui,
                            widget_area,
                            frame_rect,
                            *widget_edit && view_interactive,
                            elapsed,
                            widget_scale,
                            info_track
                                .as_ref()
                                .map(|(t, a, al)| (t.as_str(), a.as_str(), al.as_str())),
                            player
                                .as_ref()
                                .map(|p| p.position().as_secs_f64())
                                .unwrap_or(0.0),
                            player
                                .as_ref()
                                .map(|p| p.duration().as_secs_f64())
                                .unwrap_or(0.0),
                            playing, transport.repeat, &waveform.levels, tint, view_interactive, waveform_bar,
                        );
                        pout.seek = seek.or(pout.seek);
                        use widgets::MediaControl;
                        match control {
                            Some(MediaControl::Stop) => {
                                // Discard any delayed stream handoff so it cannot
                                // restart playback after Stop.
                                *resolve_rx = None;
                                pending_play.clear();
                                if let Some(p) = player.as_ref() { p.stop(); }
                            }
                            Some(MediaControl::Repeat) => transport.repeat.cycle(),
                            Some(MediaControl::PlayPause) => pout.toggle_play = true,
                            Some(direction @ (MediaControl::Previous | MediaControl::Next)) => {
                                if let Some(cur) = playing_track.as_deref() {
                                    let prev = direction == MediaControl::Previous;
                                    if prev && player.as_ref().is_some_and(|p| p.position().as_secs_f64() > 3.) {
                                        pout.seek = Some(0.);
                                    } else {
                                        let wrap = transport.repeat == transport::RepeatMode::All;
                                        play_path = carousel.step_path(cur, if prev { -1 } else { 1 }, wrap);
                                    }
                                }
                            }
                            None => {}
                        }
                        // The ring is a circular seek bar; the arm click
                        // toggles play/pause (SetPositionCommand /
                        // TogglePlayCommand).
                        if let Some(t) = pout.seek {
                            if let Some(p) = player.as_ref() {
                                p.seek(t);
                            }
                        }
                        if pout.toggle_play {
                            match player.as_ref() {
                                Some(p)
                                    if matches!(
                                        p.state(),
                                        audio::PlayerState::Playing
                                            | audio::PlayerState::Paused
                                    ) =>
                                {
                                    p.toggle()
                                }
                                _ => transport.request_play(),
                            }
                        }
                        ended = ended || iout.ended;
                        if ended && widget_scale >= s * 0.999 {
                            // A layout edited at full size defines its own reference window.
                            settings.widget_canvas = (frame_rect.size() / s).into();
                        }
                        let sout = shader_widget.ui(ui, &mut settings.effects, widget_area, frame_rect,
                            *widget_edit, widget_menu_active, elapsed, widget_scale.max(s * 0.8), oxide_accent);
                        ended |= sout.ended;
                        for r in [cout.menu_resp, pout.menu_resp, iout.menu_resp, sout.menu_resp]
                            .into_iter()
                            .flatten()
                            .filter(|_| widget_menu_active)
                        {
                            r.context_menu(|ui| {
                                widget_menu(
                                    ui,
                                    &mut clock.frame,
                                    &mut player_widget.frame,
                                    &mut player_info.frame,
                                    widget_edit,
                                    &mut settings.effects,
                                    preview_dirty,
                                    &mut settings.widget_canvas,
                                    content,
                                    frame_rect,
                                    s,
                                )
                            });
                        }
                    }
                    for v in View::SUB_VIEWS {
                        let a = nav.alpha(v);
                        if a > 0.0 {
                            ui.set_opacity(a);
                            match v {
                                View::Music => {
                                    // The playing item's card spins
                                    // while its stream url resolves or
                                    // the decoder preroll fills —
                                    // cleared the moment playback runs.
                                    let stream_loading =
                                        playing_track.as_ref().is_some_and(|t| library::is_url(t))
                                            && (resolve_rx.is_some()
                                                || player.as_ref().is_some_and(|p| {
                                                    p.buffering()
                                                        && p.state() == audio::PlayerState::Playing
                                                }));
                                    // Shift held = reorder armed —
                                    // the owning list lifts its
                                    // selection to signal the arrows
                                    // now move it (same routing as
                                    // the Shift+arrow handler).
                                    let shift_down = view_interactive
                                        && !ui.ctx().text_edit_focused()
                                        && ui.ctx().input(|i| i.modifiers.shift);
                                    let cards_armed = shift_down
                                        && (*sel_owner == SelOwner::Cards
                                            || (*sel_owner == SelOwner::None
                                                && carousel.has_items()));
                                    let row_armed = shift_down
                                        && (*sel_owner == SelOwner::Albums
                                            || (*sel_owner == SelOwner::None
                                                && !carousel.has_items()));
                                    album_row.show_titles =
                                        settings.effects.show_album_title_bar;
                                    carousel.progress_knob = settings.ui.progress_knob;
                                    let (ra, sk, play, ed, pr, del, cl, ex, upper) = music_view(
                                        ui,
                                        content,
                                        a,
                                        player_interactive,
                                        icons.music.id(),
                                        albums,
                                        album_row,
                                        carousel,
                                        player.as_ref(),
                                        playing_track.as_deref(),
                                        playing_cover.as_ref(),
                                        track_color,
                                        stream_loading,
                                        &waveform.levels,
                                        *waveform_loading,
                                        waveform_bar,
                                        transport,
                                        spectrum,
                                        &settings.spectrum,
                                        &settings.carousel,
                                        &mut settings.equalizer,
                                        song_palette,
                                        oxide_accent.unwrap_or_else(|| {
                                            let [r, g, b] = settings.audio.volume_knob_color;
                                            Color32::from_rgb(r, g, b)
                                        }),
                                        search,
                                        album_search,
                                        radius,
                                        s,
                                        album_rx.is_some(),
                                        row_armed,
                                        cards_armed,
                                    );
                                    audio_area = upper;
                                    // A confirmed delete re-injects
                                    // its action *before* this view
                                    // ran — the view's idle
                                    // `None`/`Action::None` result must
                                    // not clobber it (the
                                    // delete-confirm regression).
                                    row_action = or_row_action(
                                        std::mem::replace(&mut row_action, album_row::Action::None),
                                        ra,
                                    );
                                    seek_secs = sk;
                                    play_path = play;
                                    if let Some(kind) = carousel.shelves.requested.take() {
                                        search.text.clear();
                                        album_row.clear_selection();
                                        carousel.open_playlist(kind, |entry| {
                                            if library::is_url(&entry.path) {
                                                library::CoverSrc::web_for(&entry.path.to_string_lossy())
                                            } else {
                                                Some(library::CoverSrc::Tag(entry.path.clone()))
                                            }
                                        });
                                        *album_cover_rx = None;
                                        let paths = carousel.item_paths().map(|(_, p, _)| p.to_owned()).collect();
                                        *url_info_rx = vec![library::spawn_url_info(paths, carousel.album_title())];
                                    }
                                    edit_path = ed;
                                    prompt_kind = pr;
                                    delete_path = or_pending(delete_path.take(), del);
                                    clear_album = cl;
                                    export_album = ex;
                                }
                                View::Emulation => {
                                    // The layout toggle persists
                                    // Emulation.CoverLayoutMode —
                                    // independent of the music band's
                                    // Carousel.LayoutMode.
                                    emu.row.show_titles =
                                        settings.effects.show_album_title_bar;
                                    emulation::view(
                                        ui,
                                        content,
                                        a,
                                        view_interactive,
                                        emu,
                                        &mut settings.emulation,
                                        &settings.carousel,
                                        icons.emulation.id(),
                                        s,
                                    );
                                }
                                View::Recomp => {
                                    // The shared list's pill-slider
                                    // knob flag — same wiring the
                                    // music cards get.
                                    decomp.cards.gamepad_icon = Some(icons.recomp.id());
                                    decomp.cards.progress_knob = settings.ui.progress_knob;
                                    emulation::decomp::view(
                                        ui,
                                        content,
                                        a,
                                        view_interactive,
                                        decomp,
                                        &mut settings.emulation,
                                        &settings.carousel,
                                        s,
                                    );
                                }
                                _ => placeholder_view(ui, content, v.name(), s),
                            }
                        }
                    }
                });
                // A landed drag reorder persists the dir order so the
                // next scan (and next launch) restores it — the
                // manifest cache too, or next launch's seeded order
                // would briefly show the pre-drag layout.
                if album_row.take_order_dirty() {
                    remember_album_order(albums, &mut settings.library);
                    settings::save(settings);
                }
                // A landed item reorder: the new URL order persists
                // and the tile's cover fan re-syncs to the new first
                // item (file items reorder in view only — their order
                // comes from the folder scan).
                if carousel.take_reorder_dirty() {
                    persist_url_items(carousel, albums, settings);
                }
                // Selection ownership follows whichever view the user
                // last selected in — a stale highlight in the other
                // view never fires the Delete key.
                if album_row.take_sel_touched() {
                    *sel_owner = SelOwner::Albums;
                }
                if carousel.take_sel_touched() {
                    *sel_owner = SelOwner::Cards;
                }
                if emu.row.take_sel_touched() {
                    *emu_sel_owner = SelOwner::Albums;
                }
                if emu.playlist.as_deref_mut().unwrap_or(&mut emu.cards).take_sel_touched() {
                    *emu_sel_owner = SelOwner::Cards;
                }
                // Emulation game-list edits (Add Roms / Scan Folder /
                // Remove / Clear, Xenia path) persist immediately.
                if emu.take_settings_dirty() {
                    settings::save(settings);
                }
                // The Re/Decomp band's layout toggle persists
                // Emulation.DecompLayoutMode.
                if decomp.take_settings_dirty() {
                    settings::save(settings);
                }
                // The band's power button and the capture menu's
                // "Close Emulator" park a close request — it becomes
                // the same confirm prompt Ctrl+Q/Esc open.
                if emu.take_close_request() {
                    emu_close.begin(ui.ctx());
                }
                // The Re/Decomp band's power button + capture menu's
                // "Close Game" park the same request — one prompt
                // serves both session kinds.
                if decomp.take_close_request() {
                    emu_close.begin_decomp(ui.ctx());
                }
                // Card/pane "Uninstall" rides the same confirm dialog
                // the item deletes use — parked like the close
                // request above so the prompt's Cancel still wins.
                if let Some((slug, name)) = decomp.take_uninstall_request() {
                    del_prompt.request(PendingDelete::Decomp { slug, name }, ui.ctx());
                }
                // The Emulation view owns the keys while it's up —
                // the section strip and the game cards take the same
                // shortcuts as the audio view's album strip and cover
                // items: arrows navigate the owning surface,
                // Shift+arrows reorder it, Tab cycles strip ↔ cards,
                // Ctrl+A selects all, Enter opens the strip-selected
                // section or launches the selected game, Delete is
                // the cards' remove-confirm (sections aren't
                // deletable). While the capture viewport is up the
                // strip stays visible so it keeps nav — the covered
                // cards can't hold ownership; Tab then runs the ⇄
                // switch to reach them, as does Ctrl+S (the band's
                // viewport toggle). The input tunnel is the one
                // hard block — its keys belong to the game.
                let cap_up = emu.session.is_some() && !emu.viewport_dismissed;
                // Ctrl+M — the input tunnel (mouse emulation): pointer
                // and keys over the capture PostMessage into the
                // emulator's hidden window. Checked before the nav
                // block because it must stay reachable while the
                // tunnel is lit — the block below yields to it.
                let tun_gate = cap_up
                    && if cfg!(windows) {
                        true
                    } else {
                        emu.session.as_ref().is_some_and(|s| s.embedded())
                    };
                if view_interactive
                    && nav.target() == View::Emulation
                    && tun_gate
                    && !emu.quick_open()
                    && !emu.editor.is_open()
                    && !emu.game_editor_open()
                    && !emu.prof_prompt.is_open()
                    && !emu.render_open
                    && !emu.mapping.open
                    && !ui.ctx().text_edit_focused()
                    && ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::M))
                {
                    emu.toggle_input_tunnel();
                }
                if view_interactive
                    && nav.target() == View::Emulation
                    && !emu.input_tun
                    && (!emu.quick_open() || emu.viewport_dismissed)
                    && (emu.active.is_some() || !emu.sections.is_empty())
                    && !egui::Popup::is_any_open(ui.ctx())
                    && !emu.editor.is_open()
                    && !emu.game_editor_open()
                    && !emu.prof_prompt.is_open()
                    && !emu.render_open
                    && !emu.mapping.open
                    && !ui.ctx().text_edit_focused()
                {
                    let shelf_open = emu.shelf_open();
                    let virtual_list = emu.playlist.is_some();
                    let cards = emu.playlist.as_deref_mut().unwrap_or(&mut emu.cards);
                    let owner = emu_key_owner(*emu_sel_owner, shelf_open, cards.has_items() && !cap_up);
                    let (mut dx, mut dy) = (0i32, 0i32);
                    let (mut mdx, mut mdy) = (0i32, 0i32);
                    ui.ctx().input_mut(|i| {
                        if i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowLeft) {
                            mdx -= 1;
                        }
                        if i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowRight) {
                            mdx += 1;
                        }
                        if i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowUp) {
                            mdy -= 1;
                        }
                        if i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowDown) {
                            mdy += 1;
                        }
                        if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft) {
                            dx -= 1;
                        }
                        if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight) {
                            dx += 1;
                        }
                        if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                            dy -= 1;
                        }
                        if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                            dy += 1;
                        }
                    });
                    // Shift+arrows reorder; plain arrows navigate —
                    // same owner routing either way.
                    if mdx != 0 || mdy != 0 {
                        match owner {
                            SelOwner::Albums => {
                                emu.row.move_selection(&mut emu.sections, mdx + mdy)
                            }
                            SelOwner::Cards => {
                                cards.move_selection(&emu.search.text, mdx, mdy)
                            }
                            SelOwner::None => {}
                        }
                    } else if dx != 0 || dy != 0 {
                        match owner {
                            SelOwner::Albums => emu.row.arrow(dx + dy),
                            SelOwner::Cards => cards.arrow(&emu.search.text, dx, dy),
                            SelOwner::None => {}
                        }
                    }
                    if ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A))
                    {
                        match owner {
                            SelOwner::Albums => emu.row.select_all(),
                            _ => cards.select_all(&emu.search.text),
                        }
                    }
                    if ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete))
                        && !virtual_list && owner == SelOwner::Cards
                    {
                        let paths = cards.selected_paths();
                        if !paths.is_empty() {
                            emu.pending_delete = Some(paths);
                        }
                    }
                    // Tab — the strip ↔ cards focus cycle (the audio
                    // view's SelOwner swap). The flipped owner clamps
                    // through `emu_key_owner`, so a collapsed strip or
                    // empty card view keeps the current surface.
                    // While the capture is up the cards can't own
                    // focus — Tab runs the band's ⇄ switch instead and
                    // hands them the selection once they're visible.
                    if ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab))
                    {
                        if cap_up {
                            emu.dismiss_viewport();
                            *emu_sel_owner = SelOwner::Cards;
                            emu.playlist.as_deref_mut().unwrap_or(&mut emu.cards).focus(&emu.search.text);
                        } else {
                            let next = if *emu_sel_owner == SelOwner::Cards {
                                SelOwner::Albums
                            } else {
                                SelOwner::Cards
                            };
                            *emu_sel_owner = emu_key_owner(next, shelf_open, cards.has_items());
                            match *emu_sel_owner {
                                SelOwner::Albums => emu.row.focus(),
                                SelOwner::Cards => cards.focus(&emu.search.text),
                                SelOwner::None => {}
                            }
                        }
                    }
                    // Enter — activates the owning surface like a
                    // double-click: opens the strip-selected section,
                    // launches the selected game.
                    if ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                    {
                        match owner {
                            SelOwner::Albums => {
                                if let Some(dir) = emu.row.selected_dir() {
                                    if let Some(i) = emu
                                        .sections
                                        .iter()
                                        .position(|s| s.dir.to_string_lossy() == dir)
                                    {
                                        emu.activate_section(i, &settings.emulation);
                                    }
                                }
                            }
                            _ => {
                                // Enter on a card is the double-click's
                                // Play route: the running game swaps
                                // back to the capture, a different one
                                // queues behind the session's close.
                                // A collapsed multi-disc card opens to
                                // pick a disc first.
                                let cards = emu.playlist.as_deref_mut().unwrap_or(&mut emu.cards);
                                if cards.expand_selected_group() {
                                } else if let Some(game) = cards.primary_path() {
                                    emu.play_visible(&game, &settings.emulation);
                                }
                            }
                        }
                    }
                    // Ctrl+S — the band's ⇄ switch (capture ↔ card
                    // list), reachable while the capture is up. Not
                    // while the tunnel owns input: Ctrl+S is RPCS3's
                    // graceful-stop key and belongs to the game then.
                    if emu.session.is_some()
                        && ui
                            .ctx()
                            .input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::S))
                    {
                        emu.toggle_viewport();
                    }
                    // Ctrl+E — the capture's double-click: toggles
                    // game-fullscreen. From the list it jumps straight
                    // into fullscreen capture (entering un-dismisses).
                    if emu.session.is_some()
                        && ui
                            .ctx()
                            .input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::E))
                    {
                        emu.toggle_fullscreen();
                    }
                    // Ctrl+Q — asks to close the emulator session,
                    // same prompt Esc's session branch and the band's
                    // power button open. While the tunnel owns input
                    // the key goes to the emulator instead — where
                    // Ctrl+Q is most emulators' own quit shortcut,
                    // so the outcome is the same.
                    if emu.session.is_some()
                        && ui
                            .ctx()
                            .input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::Q))
                    {
                        emu_close.begin(ui.ctx());
                    }
                }
                // The Re/Decompilation catalog — arrows navigate the
                // card grid (vertical steps use the stamped column
                // count), Enter runs the card's action
                // (Install/Update/Open). While the capture viewport
                // owns the pane the keys belong to the game — the ⇄
                // switch, Ctrl+E (fullscreen) and Ctrl+Q (close) stay
                // reachable, same as the emulation view's set.
                if view_interactive
                    && nav.target() == View::Recomp
                    && !decomp.render_open
                    && !decomp.picker_open()
                    && !ui.ctx().text_edit_focused()
                {
                    let dcap_up =
                        decomp.session.is_some() && !decomp.viewport_dismissed;
                    // Ctrl+M — the input tunnel (mouse emulation):
                    // pointer/keys over the capture PostMessage into
                    // the game's hidden window. Checked before the
                    // nav gate — it must stay reachable while lit,
                    // and it's the release key too.
                    let dtun_gate = dcap_up
                        && if cfg!(windows) {
                            true
                        } else {
                            decomp.session.as_ref().is_some_and(|s| s.embedded())
                        };
                    if dtun_gate
                        && ui
                            .ctx()
                            .input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::M))
                    {
                        decomp.toggle_input_tunnel();
                    }
                    if !dcap_up {
                        let (mut dx, mut dy) = (0i32, 0i32);
                        ui.ctx().input_mut(|i| {
                            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft) {
                                dx -= 1;
                            }
                            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight) {
                                dx += 1;
                            }
                            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                                dy -= 1;
                            }
                            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                                dy += 1;
                            }
                        });
                        if dx != 0 || dy != 0 {
                            decomp.move_selection(dx, dy);
                        }
                        if ui
                            .ctx()
                            .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                        {
                            decomp.activate_selected();
                        }
                    }
                    if decomp.session.is_some() {
                        if ui
                            .ctx()
                            .input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::E))
                        {
                            decomp.toggle_fullscreen();
                        }
                        if ui
                            .ctx()
                            .input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::S))
                        {
                            decomp.toggle_viewport();
                        }
                        if ui
                            .ctx()
                            .input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::Q))
                        {
                            emu_close.begin_decomp(ui.ctx());
                        }
                    }
                }
                // egui's own focus navigation (begin_pass reads raw Tab/
                // arrow events before our consume_key runs) hands focus
                // to the first focusable widget — a focused button then
                // blocks every key via wants_keyboard_input and eats
                // Enter as a fake click. Our nav owns the keys: drop
                // stray widget focus each frame (a real TextEdit keeps
                // its focus — it genuinely needs them).
                if view_interactive
                    && !ui.ctx().text_edit_focused()
                    && !search.wants_focus()
                    && !album_search.wants_focus()
                    && !decomp.search.wants_focus()
                {
                    ui.ctx().memory_mut(|m| m.stop_text_input());
                }
                // Delete: route to the owning view's selection.
                // Text fields eat the key first (text_edit_focused)
                // and overlays gate via view_interactive. The
                // Emulation view owns its keys separately below.
                if view_interactive
                    && nav.target() != View::Emulation
                    && !ui.ctx().text_edit_focused()
                    && ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete))
                {
                    match *sel_owner {
                        SelOwner::Albums => {
                            let dirs = album_row.selected_dirs();
                            if !dirs.is_empty() {
                                row_action = album_row::Action::DeleteAlbum(dirs);
                            }
                        }
                        SelOwner::Cards if carousel.shelves.active.is_some() => {}
                        SelOwner::Cards => {
                            let paths = carousel.selected_paths();
                            delete_path = or_pending(
                                delete_path.take(),
                                (!paths.is_empty()).then_some(paths),
                            );
                        }
                        SelOwner::None => {}
                    }
                }
                // Ctrl+A — select everything in the owning view (same
                // owner routing as Delete: the list after a list
                // gesture, the cards after a card gesture).
                if view_interactive
                    && nav.target() != View::Emulation
                    && !ui.ctx().text_edit_focused()
                    && ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A))
                {
                    match *sel_owner {
                        SelOwner::Albums => album_row.select_all(),
                        SelOwner::Cards => carousel.select_all(&search.text),
                        // Same default as the arrow keys: a loaded
                        // album's cards own it, else the strip.
                        SelOwner::None => {
                            if carousel.has_items() {
                                carousel.select_all(&search.text)
                            } else {
                                album_row.select_all()
                            }
                        }
                    }
                }
                // Arrow-key navigation — same owner routing. With no
                // owner yet, a loaded album's cards win (the cover
                // view is the primary surface), else the album strip.
                // Emulation routes its own keys below. In mini mode
                // the playlist owns the arrows (mini.rs) — a stray
                // key must not drive the hidden cards/row models.
                if view_interactive
                    && nav.target() != View::Emulation
                    && !settings.window.mini
                    && !ui.ctx().text_edit_focused()
                {
                    let (mut dx, mut dy) = (0i32, 0i32);
                    let (mut mdx, mut mdy) = (0i32, 0i32);
                    ui.ctx().input_mut(|i| {
                        if i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowLeft) {
                            mdx -= 1;
                        }
                        if i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowRight) {
                            mdx += 1;
                        }
                        if i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowUp) {
                            mdy -= 1;
                        }
                        if i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowDown) {
                            mdy += 1;
                        }
                        if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft) {
                            dx -= 1;
                        }
                        if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight) {
                            dx += 1;
                        }
                        if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                            dy -= 1;
                        }
                        if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                            dy += 1;
                        }
                    });
                    // Shift+arrows reorder; plain arrows navigate —
                    // same owner routing either way.
                    if mdx != 0 || mdy != 0 {
                        match *sel_owner {
                            SelOwner::Albums => album_row.move_selection(albums, mdx + mdy),
                            SelOwner::Cards => carousel.move_selection(&search.text, mdx, mdy),
                            SelOwner::None => {
                                if carousel.has_items() {
                                    carousel.move_selection(&search.text, mdx, mdy)
                                } else {
                                    album_row.move_selection(albums, mdx + mdy)
                                }
                            }
                        }
                    } else if dx != 0 || dy != 0 {
                        match *sel_owner {
                            SelOwner::Albums => album_row.arrow(dx + dy),
                            SelOwner::Cards => carousel.arrow(&search.text, dx, dy),
                            SelOwner::None => {
                                if carousel.has_items() {
                                    carousel.arrow(&search.text, dx, dy)
                                } else {
                                    album_row.arrow(dx + dy)
                                }
                            }
                        }
                    }
                }
                // Tab — cycle focus between the album strip and the
                // loaded album's items (Lacrima's focus cycle). The
                // target view reveals its current selection; with no
                // cards loaded the strip keeps focus.
                if view_interactive
                    && nav.target() != View::Emulation
                    && !ui.ctx().text_edit_focused()
                    && ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab))
                {
                    let next = match *sel_owner {
                        SelOwner::Albums | SelOwner::None => SelOwner::Cards,
                        SelOwner::Cards => SelOwner::Albums,
                    };
                    *sel_owner = if next == SelOwner::Cards && !carousel.has_items() {
                        SelOwner::Albums
                    } else {
                        next
                    };
                    match *sel_owner {
                        SelOwner::Albums => album_row.focus(),
                        SelOwner::Cards => carousel.focus(&search.text),
                        SelOwner::None => {}
                    }
                }
                // Enter — activates the owning view's selection like a
                // double-click: plays the card, opens the album.
                if view_interactive
                    && nav.target() != View::Emulation
                    && !ui.ctx().text_edit_focused()
                    && ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                {
                    match *sel_owner {
                        SelOwner::Albums => {
                            if let Some(dir) = album_row.selected_dir() {
                                row_action = album_row::Action::Opened(dir);
                            }
                        }
                        SelOwner::Cards => {
                            if let Some(p) = carousel.primary_path() {
                                play_path = Some(p);
                            }
                        }
                        SelOwner::None => {}
                    }
                }
                // Ctrl+F — focus the search box for whichever list
                // owns selection: the band's album filter for the
                // strip, the top-right item search for the cards.
                // The Emulation view's item pill takes it there too.
                if view_interactive
                    && ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F))
                {
                    match nav.target() {
                        View::Music => match *sel_owner {
                            // Compact band: the album filter lives in
                            // the transport's overflow drawer — Ctrl+F
                            // opens it and focuses the field.
                            SelOwner::Albums => {
                                if transport.compact() {
                                    transport.open_filter();
                                } else {
                                    album_search.open()
                                }
                            }
                            SelOwner::Cards => search.open(),
                            SelOwner::None => {
                                if carousel.has_items() {
                                    search.open()
                                } else if transport.compact() {
                                    transport.open_filter();
                                } else {
                                    album_search.open()
                                }
                            }
                        },
                        View::Emulation => {
                            // The item pill hides while the capture
                            // layer is up — don't arm a field that
                            // isn't on screen.
                            if emu.session.is_none() || emu.viewport_dismissed {
                                emu.search.open()
                            }
                        }
                        View::Recomp => decomp.search.open(),
                        _ => {}
                    }
                }
                // Esc — the exit-fullscreen prompt closes first (and
                // stays fullscreen); then an open search box; then a
                // focused text field owns it. In fullscreen it opens
                // the Switch-style exit confirmation; otherwise Esc
                // and Backspace are the back button. The overlays'
                // own Esc handling runs while they're open —
                // view_interactive gates this path then.
                if view_interactive || fs_exit.open || del_prompt.open || emu_close.open
                    || app_exit.open || shader_upd.open
                {
                    // Holding Escape after cancelling a drag must not also navigate back.
                    let esc = !egui::Popup::is_any_open(ui.ctx()) && ui.ctx().input_mut(|i| {
                        let fresh = i.events.iter().any(|e| matches!(e, egui::Event::Key {
                            key: egui::Key::Escape, pressed: true, repeat: false, ..
                        }));
                        i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) && fresh
                    });
                    if esc {
                        if fs_exit.open {
                            fs_exit.open = false;
                        } else if emu_close.open {
                            // Esc dismisses the close prompt — the
                            // session keeps running.
                            emu_close.open = false;
                        } else if app_exit.open {
                            app_exit.open = false;
                        } else if shader_upd.open {
                            // Dismiss == keep the local shader copies;
                            // next launch re-detects and re-asks.
                            shader_upd.open = false;
                        } else if del_prompt.open {
                            del_prompt.dismiss();
                        } else if transport.overflow_open {
                            // The compact transport's overflow panel
                            // dismisses before any navigation.
                            transport.overflow_open = false;
                        } else if nav.target() == View::Recomp && decomp.dismiss_picker(ui.ctx()) {
                            // Return to the originating project or library.
                        } else if search.is_open() {
                            search.close(ui.ctx());
                        } else if album_search.is_open() {
                            album_search.close(ui.ctx());
                        } else if emu.search.is_open() {
                            emu.search.close(ui.ctx());
                        } else if nav.target() == View::Recomp && decomp.search.is_open() {
                            decomp.search.close(ui.ctx());
                        } else if emu.mapping.open && nav.target() == View::Emulation {
                            emu.close_mapping();
                        } else if nav.target() == View::Recomp && (decomp.details || decomp.filter_open) {
                            decomp.details = false;
                            decomp.filter_open = false;
                        } else if emu.render_open || decomp.render_open {
                            // The capture render-options panel closes
                            // like the other overlays — either view's.
                            emu.render_open = false;
                            decomp.render_open = false;
                        } else if nav.target() == View::Emulation && emu.session.is_some() {
                            emu.input_tun = false;
                            emu.quick_back();
                        } else if nav.target() == View::Recomp && decomp.input_tun {
                            // Esc is the tunnel's release key — it
                            // returns control to the app without ever
                            // reaching the game (the forward loop
                            // never sends Escape).
                            decomp.input_tun = false;
                        } else if nav.target() == View::Recomp
                            && decomp.session.is_some()
                            && decomp.game_fs
                        {
                            // Same order as the emulation view — Esc
                            // backs out of game-fullscreen first.
                            decomp.game_fs = false;
                        } else if nav.target() == View::Recomp && decomp.session.is_some() {
                            emu_close.begin_decomp(ui.ctx());
                        } else if !ui.ctx().text_edit_focused() {
                            if ui.ctx().input(|i| i.viewport().fullscreen.unwrap_or(false)) {
                                fs_exit.begin(ui.ctx());
                            } else if nav.target() == View::Main {
                                // The main menu has nothing to go back
                                // to — Esc asks to quit the app.
                                app_exit.begin(ui.ctx());
                            } else {
                                esc_back = true;
                            }
                        }
                    }
                    if !fs_exit.open
                        && !del_prompt.open
                        && !ui.ctx().text_edit_focused()
                        && ui.ctx().input_mut(|i| {
                            i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)
                        })
                    {
                        esc_back = true;
                    }
                }
                // F12 toggles fullscreen — entering is instant, leaving
                // goes through the same exit confirmation as Esc.
                if view_interactive
                    && ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F12))
                {
                    if ui.ctx().input(|i| i.viewport().fullscreen.unwrap_or(false)) {
                        fs_exit.begin(ui.ctx());
                    } else {
                        set_fullscreen(ui.ctx(), true);
                    }
                }
                // Ctrl+arrows — Up/Down nudge the volume, Left/Right
                // skip 5s. Text fields keep their word-jump/caret keys.
                if view_interactive && !ui.ctx().text_edit_focused() {
                    let (vol_up, vol_dn, skip_b, skip_f) = ui.ctx().input_mut(|i| {
                        (
                            i.consume_key(egui::Modifiers::CTRL, egui::Key::ArrowUp),
                            i.consume_key(egui::Modifiers::CTRL, egui::Key::ArrowDown),
                            i.consume_key(egui::Modifiers::CTRL, egui::Key::ArrowLeft),
                            i.consume_key(egui::Modifiers::CTRL, egui::Key::ArrowRight),
                        )
                    });
                    if (vol_up || vol_dn || skip_b || skip_f) && player.is_some() {
                        if let Some(p) = player.as_ref() {
                            if vol_up || vol_dn {
                                p.set_volume(
                                    (p.volume() + if vol_up { 0.05 } else { -0.05 })
                                        .clamp(0.0, 1.0),
                                );
                            }
                            if skip_b || skip_f {
                                let pos = p.position().as_secs_f64();
                                p.seek((pos + if skip_f { 5.0 } else { -5.0 }).max(0.0));
                            }
                        }
                    }
                }
                // Number keys activate the main-menu entries in
                // order — the binding follows `menu_entries`, so a
                // new entry automatically takes the next number.
                // Only on the Main view where the menu lives.
                if view_interactive && !ui.ctx().text_edit_focused() && nav.target() == View::Main {
                    let menu_n = menu_entries(icons).len();
                    for n in 1..=menu_n.min(9) {
                        let key = match n {
                            1 => egui::Key::Num1,
                            2 => egui::Key::Num2,
                            3 => egui::Key::Num3,
                            4 => egui::Key::Num4,
                            5 => egui::Key::Num5,
                            6 => egui::Key::Num6,
                            7 => egui::Key::Num7,
                            8 => egui::Key::Num8,
                            _ => egui::Key::Num9,
                        };
                        if ui
                            .ctx()
                            .input_mut(|i| i.consume_key(egui::Modifiers::NONE, key))
                        {
                            menu_activate(n - 1, menu_n, settings_open, nav);
                            break;
                        }
                    }
                }
                // Alt is a modifier, not a Key event — a clean tap
                // (press + release with no other key and the window
                // focused) cycles the cover layout like the band's
                // layout button. Alt+Tab presses other keys and/or
                // drops focus, so it can never fire this.
                {
                    // Track the Alt key events themselves — AltGr
                    // arrives as ControlLeft+AltRight and Windows
                    // modifier state can't distinguish it from a
                    // real Ctrl+Alt, so edges on the Alt KEYS are
                    // the reliable signal for both Alt keys.
                    let is_mod = |k: egui::Key| {
                        matches!(
                            k,
                            egui::Key::ShiftLeft
                                | egui::Key::ShiftRight
                                | egui::Key::ControlLeft
                                | egui::Key::ControlRight
                                | egui::Key::AltLeft
                                | egui::Key::AltRight
                                | egui::Key::SuperLeft
                                | egui::Key::SuperRight
                        )
                    };
                    let (mut pressed, mut released) = (false, false);
                    let (other_key, focused) = ui.ctx().input(|i| {
                        for ev in &i.events {
                            if let egui::Event::Key {
                                key, pressed: p, ..
                            } = ev
                            {
                                match (key, p) {
                                    (egui::Key::AltLeft | egui::Key::AltRight, true) => {
                                        pressed = true
                                    }
                                    (egui::Key::AltLeft | egui::Key::AltRight, false) => {
                                        released = true
                                    }
                                    _ => {}
                                }
                            }
                        }
                        (i.keys_down.iter().any(|k| !is_mod(*k)), i.focused)
                    });
                    if pressed {
                        *alt_down = true;
                        *alt_clean = !other_key;
                    }
                    if *alt_down && other_key {
                        *alt_clean = false;
                    }
                    if released {
                        if *alt_down
                            && *alt_clean
                            && focused
                            && view_interactive
                            && !ui.ctx().text_edit_focused()
                            && nav.target() == View::Music
                        {
                            transport.cover_layout = carousel::next_layout(transport.cover_layout);
                        }
                        *alt_down = false;
                        *alt_clean = false;
                    }
                }
                match row_action {
                    album_row::Action::AddFolder => {
                        if let FolderPick::Duplicate = add_music_folder(
                            settings,
                            album_row,
                            albums,
                            scan_seen,
                            album_rx,
                        ) {
                            *notice = Some((
                                "Album already added".to_string(),
                                ui.ctx().input(|i| i.time) + 2.5,
                            ));
                        }
                    }
                    album_row::Action::Rescan => {
                        album_row.reset();
                        scan_seen.clear();
                        *album_rx = Some(library::spawn_scan(&settings.library.music_roots));
                    }
                    album_row::Action::DeleteAlbum(dirs) if !albums_confirmed => {
                        del_prompt.request(PendingDelete::Albums(dirs), ui.ctx());
                    }
                    album_row::Action::DeleteAlbum(dirs) => {
                        for dir in &dirs { feeds.disconnect(dir); }
                        // Lacrima's DeleteFolder per album (context
                        // menu: one dir; Delete key: the selection).
                        apply_delete_albums(
                            dirs,
                            albums,
                            album_row,
                            carousel,
                            settings,
                            player,
                            playing_track,
                            playing_cover,
                            waveform_loading,
                        );
                    }
                    album_row::Action::Export(dirs) => {
                        export_playlists(&dirs, albums, carousel, settings);
                    }
                    album_row::Action::ExportAll => {
                        // "Export All Playlists" — every album holding
                        // url items, one .apl each into a folder,
                        // independent of the tile selection.
                        let dirs = exportable_dirs(albums);
                        export_playlists(&dirs, albums, carousel, settings);
                    }
                    album_row::Action::Import => {
                        // Lacrima's ImportPlaylistAsync, plural: pick
                        // one or more .apl files — each adds a uniquely
                        // -titled album of its URL items (deduped like
                        // IsMediaDuplicate); the last import opens.
                        if let Some(files) = rfd::FileDialog::new()
                            .set_title("Import Online Playlists")
                            .add_filter("AES Online Playlist", &["apl"])
                            .pick_files()
                        {
                            // urls + doc items of the last album added —
                            // it becomes the open target below.
                            let mut opened: Option<(Vec<String>, Vec<apl::Item>)> = None;
                            for file in &files {
                                let Ok(doc) = apl::read(file) else {
                                    continue;
                                };
                                let base = doc
                                    .name
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|n| !n.is_empty())
                                    .unwrap_or("Imported Playlist");
                                let mut title = base.to_string();
                                let mut n = 2;
                                while albums.iter().any(|a| a.title == title) {
                                    title = format!("{base} ({n})");
                                    n += 1;
                                }
                                let mut urls: Vec<String> = Vec::new();
                                for it in &doc.items {
                                    let u = it.url.trim();
                                    if u.is_empty()
                                        || !(u.starts_with("http://") || u.starts_with("https://"))
                                    {
                                        continue;
                                    }
                                    let id = youtube::extract_video_id(u);
                                    let dup = urls.iter().any(|e| {
                                        e == u || (id.is_some() && youtube::extract_video_id(e) == id)
                                    });
                                    if !dup {
                                        urls.push(u.to_string());
                                    }
                                }
                                if urls.is_empty() {
                                    continue;
                                }
                                let dir = format!("{}{}", library::VIRTUAL_SCHEME, title);
                                albums.push(library::Album::virtual_album(
                                    &dir,
                                    title.clone(),
                                    &urls,
                                ));
                                let lib = &mut settings.library;
                                lib.virtual_albums.push(settings::VirtualAlbum {
                                    dir: dir.clone(),
                                    title,
                                });
                                lib.url_items.insert(dir, urls.clone());
                                // The .apl carries display labels —
                                // persist them into the metadata cache
                                // for every imported album (the .apl is
                                // the imported source of truth) whether
                                // or not it ends up the open one.
                                for u in &urls {
                                    let Some(it) = doc.items.iter().find(|i| i.url.trim() == u)
                                    else {
                                        continue;
                                    };
                                    let title = it
                                        .title
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty());
                                    let artist = it.artist.clone().unwrap_or_default();
                                    if title.is_none() && artist.trim().is_empty() {
                                        continue;
                                    }
                                    meta_cache::save(
                                        u,
                                        &meta_cache::CachedMeta {
                                            title: title.unwrap_or(u).to_string(),
                                            artist,
                                            thumb: None,
                                            ..Default::default()
                                        },
                                    );
                                }
                                opened = Some((urls, doc.items));
                            }
                            if opened.is_some() {
                                settings::save(settings);
                            }
                            // Open the last import (tile web covers
                            // load on their own worker threads).
                            if let Some((urls, doc_items)) = opened {
                                if let Some(album) = albums.last() {
                                    let album_title = album.title.clone();
                                    let extras = settings
                                        .library
                                        .added_items
                                        .get(&album.dir.to_string_lossy().into_owned())
                                        .cloned()
                                        .unwrap_or_default();
                                    let (tracks, t) = carousel.open(album, &urls, &extras);
                                    if let Some(order) = settings
                                        .library
                                        .item_order
                                        .get(&album.dir.to_string_lossy().into_owned())
                                    {
                                        carousel.apply_order(order);
                                    }
                                    settings.library.last_album =
                                        Some(album.dir.to_string_lossy().into_owned());
                                    // Seed the .apl's display labels on
                                    // the open view; workers still
                                    // re-resolve fresh metadata.
                                    for u in &urls {
                                        let Some(it) = doc_items.iter().find(|i| i.url.trim() == u)
                                        else {
                                            continue;
                                        };
                                        let title = it
                                            .title
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty());
                                        let artist = it.artist.clone().unwrap_or_default();
                                        if title.is_none() && artist.trim().is_empty() {
                                            continue;
                                        }
                                        carousel.apply_info(
                                            std::path::Path::new(u.as_str()),
                                            &library::TrackInfo {
                                                title: title.unwrap_or(u).to_string(),
                                                artist,
                                                album: it
                                                    .album
                                                    .clone()
                                                    .unwrap_or_else(|| album_title.clone()),
                                                number: None,
                                                cover_url: None,
                                                duration: (it.duration > 0.0)
                                                    .then_some(it.duration),
                                            },
                                        );
                                    }
                                    *url_info_rx = vec![library::spawn_url_info(tracks, t)];
                                    settings::save(settings);
                                }
                            }
                            ui.ctx().request_repaint();
                        }
                    }
                    album_row::Action::Feed(key) => {
                        let link = settings.library.album_feeds.get(&key).map_or("", |f| f.link.as_str());
                        if let Some(album) = albums.iter().find(|a| a.dir.to_string_lossy() == key) {
                            url_prompt.feed(ui.ctx(), key, link, &album.title);
                        }
                    }
                    album_row::Action::RefreshFeed(key) => {
                        if let Some(feed) = settings.library.album_feeds.get(&key) {
                            feeds.start(ui.ctx(), &settings.library, key, feed.link.clone(), true);
                        }
                    }
                    album_row::Action::DisconnectFeed(key) => {
                        feeds.disconnect(&key);
                        settings.library.album_feeds.remove(&key);
                        settings::save(settings);
                        *notice = Some(("Album Feed disconnected".into(), ui.ctx().input(|i| i.time) + 3.));
                    }
                    album_row::Action::Create(after) => {
                        let (dir, title) = create_virtual_album(albums, &mut settings.library, after.as_deref());
                        // A filter that matched the source tile can hide "New Album"
                        // and remove its inline editor on the very next frame.
                        album_search.text.clear();
                        settings::save(settings);
                        album_row.edit_album(&dir, &title);
                    }
                    album_row::Action::Rename(dir, title) => {
                        apply_album_rename(&dir, &title, albums, carousel, &mut settings.library);
                        settings::save(settings);
                    }
                    album_row::Action::Opened(dir) => {
                        // Double-click loads the album's tracks into the
                        // cover view (Lacrima's LoadedAlbum -> CoverItems);
                        // playback only starts when a track item itself
                        // is double-clicked. The spectrum cover gradient
                        // follows the album's top cover. The payload is
                        // the album's dir — the row may have rendered a
                        // filter-clone, so an index would land on the
                        // wrong album.
                        let i = albums.iter().position(|a| a.dir.to_string_lossy() == dir);
                        if let Some(album) = i.and_then(|i| albums.get(i)) {
                            open_album(
                                album,
                                settings,
                                carousel,
                                album_cover_rx,
                                url_info_rx,
                            );
                        }
                    }
                    // Section-strip-only payloads — the music row never
                    // raises them (rom_menu is off there).
                    album_row::Action::Selected(_)
                    | album_row::Action::None
                    | album_row::Action::AddRoms
                    | album_row::Action::ScanFolder
                    | album_row::Action::ClearSection
                    | album_row::Action::ClearSectionCache => {}
                }
                // Track-end detection, the resolve handoff and the
                // start itself live in `tick_playback` (App::logic) —
                // they must also run while the window is minimized,
                // where ui() never executes. ui() only queues the
                // request; logic() drains it next pass (~16ms).
                // The play button / turntable arm / media key landed
                // while nothing could toggle — run the fallback
                // ladder (an explicit card action still wins).
                if transport.take_play_request() && play_path.is_none() {
                    match play_fallback(carousel, album_row, albums) {
                        Some(PlayFallback::Track(t)) => pending_play.push(t),
                        Some(PlayFallback::OpenAlbum(i)) => {
                            open_album(
                                &albums[i],
                                settings,
                                carousel,
                                album_cover_rx,
                                url_info_rx,
                            );
                            if let Some(t) = carousel.first_path() {
                                pending_play.push(t);
                            }
                        }
                        None => {}
                    }
                }
                if let Some(track) = play_path {
                    pending_play.push(track);
                }
                // The Add Url / Add Playlist prompts (Lacrima's
                // IsAddUrlPopupOpen overlays on the cover view).
                if let Some(kind) = prompt_kind {
                    url_prompt.open(kind, &ui.ctx().clone());
                }
                // "Delete" on a pointed item or the Delete key on the
                // card selection — Lacrima's DeletePointedItem:
                // remove from the view and stop playback when a
                // removed item was the current one. Unconfirmed
                // requests open the confirmation dialog first.
                let confirmed_items = if items_confirmed {
                    delete_path.take()
                } else {
                    if let Some(paths) = delete_path {
                        del_prompt.request(PendingDelete::Items(paths), ui.ctx());
                    }
                    None
                };
                if let Some(paths) = confirmed_items {
                    apply_delete_items(
                        paths,
                        carousel,
                        albums,
                        settings,
                        player,
                        playing_track,
                        playing_cover,
                        waveform_loading,
                        ui.ctx(),
                    );
                }
                // "Clear Album" — Lacrima's ClearAlbumCommand: empty
                // the loaded album's children and stop playback when
                // the current item belonged to it. The album stays
                // loaded (Add Url still applies to it).
                if clear_album {
                    if let Some(cur) = playing_track.as_ref() {
                        if carousel.index_of(cur).is_some() {
                            if let Some(p) = player {
                                p.stop();
                            }
                            *playing_track = None;
                            *playing_cover = None;
                            *waveform_loading = false;
                        }
                    }
                    // Cleared url items' caches are orphaned the same
                    // way a single Delete's are — evict them all.
                    for u in carousel.url_items() {
                        evict_url_caches(&u);
                    }
                    // File items persist the same way a Delete does —
                    // excluded_tracks keeps them out of the next scan.
                    let file_paths = carousel.file_items();
                    carousel.clear_items();
                    if let Some(key) = carousel.album_key().map(|k| k.to_string()) {
                        if !file_paths.is_empty() {
                            settings
                                .library
                                .excluded_tracks
                                .entry(key.clone())
                                .or_default()
                                .extend(
                                    file_paths
                                        .iter()
                                        .map(|p| p.to_string_lossy().into_owned())
                                        .collect::<Vec<_>>(),
                                );
                            settings::save(settings);
                        }
                        // Count badge: every child left the view.
                        if let Some(a) = albums.iter_mut().find(|a| a.dir.to_string_lossy() == key)
                        {
                            a.tracks.clear();
                        }
                    }
                    persist_url_items(carousel, albums, settings);
                    ui.ctx().request_repaint();
                }
                // "Export Playlist" — the loaded album's URL items to
                // an .apl file (Lacrima's ExportPlaylistAsync, online
                // items only).
                if export_album {
                    let title = carousel.album_title();
                    let file_name = {
                        let n = apl::sanitize_file_name(&title);
                        if n.is_empty() {
                            "playlist".to_string()
                        } else {
                            n
                        }
                    };
                    if let Some(file) = rfd::FileDialog::new()
                        .set_title("Export Online Playlist")
                        .set_file_name(format!("{file_name}.apl"))
                        .add_filter("AES Online Playlist", &["apl"])
                        .save_file()
                    {
                        let items = carousel.export_items();
                        if let Err(e) = apl::write(&file, &title, items) {
                            eprintln!("apl export failed: {e}");
                        }
                    }
                }
                // "Edit Metadata" on a track item -> the tag editor
                // modal (Lacrima's OpenMetadataCommand).
                if let Some(path) = edit_path {
                    transport.equalizer_open = false;
                    tag_editor.open(&ui.ctx().clone(), path);
                }
                // A finished save: refresh the item labels, drop the
                // cached cover so it re-decodes, and re-read the disc
                // art if it's the playing track.
                if let Some(saved) = tag_editor.take_saved() {
                    on_tag_saved(
                        &saved,
                        album_row,
                        carousel,
                        url_info_rx,
                        track_info_rx,
                        playing_track.as_deref(),
                        playing_cover,
                        playing_cover_rx,
                        palette_pending,
                        ui.ctx(),
                    );
                }
                // The transport's cover-layout toggle persists
                // CoverLayoutMode.
                if settings.carousel.layout_mode != transport.cover_layout {
                    settings.carousel.layout_mode = transport.cover_layout;
                }
                if let Some(t) = seek_secs {
                    if let Some(p) = player {
                        p.seek(t);
                    }
                }

                // Fade over the entire content area, leaving window controls available.
                let fx_before = (
                    settings.effects.show_lacrima,
                    settings.effects.lacrima_count,
                    settings.effects.show_edge_border,
                    settings.effects.animate_title,
                    settings.effects.show_shadertoy,
                    settings.effects.shadertoy.clone(),
                    settings.ui.scale_percent,
                    settings.spectrum.clone(),
                    settings.carousel.clone(),
                    settings.audio.clone(),
                    settings.emulation.clone(),
                    settings.effects.lacrima_cover_color,
                );
                // Tuple PartialEq stops at 12 elements — the title-bar
                // toggle and the Ui tab's mini-shell options compare
                // separately instead of joining fx_before.
                let title_bar_before = settings.effects.show_album_title_bar;
                let ui_before = (settings.ui.progress_knob, settings.ui.mini_btn_scale, settings.ui.custom_cursor, settings.effects.song_tint);
                let slide = overlay_slide;
                let panel_scale = egui::Id::unique("settings-overlay-s");
                if slide <= 0.001 {
                    ui.ctx().data_mut(|d| d.remove::<f32>(panel_scale));
                } else {
                    // Freeze the overlay's own scale while it's open —
                    // the Scaling slider lives inside this panel, so
                    // laying it out with the live `s` resizes the
                    // panel/track under the cursor and the drag value
                    // feeds back into itself (jittery runaway). The
                    // app behind still rescales live; the panel picks
                    // up the new factor on reopen.
                    let overlay_s = ui.ctx().data_mut(|d| {
                        *d.get_temp_mut_or_insert_with(panel_scale, || {
                            // Keep the recovery control usable even at minimum zoom.
                            let fit = (content.width() / 1510.).min(content.height() / 860.).min(1.);
                            s.max(fit).max(0.75 / dpi.max(1.)).min((content.width() / 520.).max(0.25))
                        })
                    });
                    let preview = settings_overlay(
                        ui,
                        content,
                        ease_out_cubic(slide),
                        oxide_accent,
                        settings_tab,
                        settings_open,
                        settings,
                        transport,
                        emu,
                        upd,
                        shadertoy.as_ref().map(|t| t.names()).unwrap_or(&[]),
                        overlay_s,
                        auto_percent,
                        song_palette,
                    );
                    if let Some(preview) = preview {
                        let title = playing_track.as_deref().filter(|_| player_info.visible)
                            .map(|path| carousel.display_for(path).0);
                        preview.paint(ui, frame_rect, s, ease_out_cubic(slide), shadertoy.as_mut(),
                            home_shader, &settings.effects, icons, clock, player_widget,
                            playing_cover.as_ref().map(|cover| &cover.texture),
                            player.as_ref().map_or(0., |p| p.position().as_secs_f64()),
                            player.as_ref().map_or(0., |p| p.duration().as_secs_f64()),
                            title.as_deref().map(|text| (player_info.rect, text)));
                    }
                }
                if *settings_open && ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
                    *settings_open = false;
                }

                // Tag editor modal — topmost content layer (below the
                // rain/border window effects). The mini shell already
                // drew both modals: its `return` only leaves the view
                // scope, not this pass, and a second copy of a text
                // box steals keyboard focus every frame (typing went
                // nowhere in mini mode).
                if !settings.window.mini {
                    if tag_editor.is_open() {
                        tag_editor.ui(ui, audio_area, s);
                    }
                    // Add Url / Add Playlist prompts — same overlay
                    // spot (Lacrima's popup layer above the content
                    // scrim).
                    run_url_prompt(
                        ui,
                        content,
                        s,
                        url_prompt,
                        carousel,
                        albums,
                        settings,
                        url_info_rx,
                        playlist_rx,
                        feeds,
                    );
                }

                if remote::overlay(ui.ctx(), s, &mut settings.emulation) {
                    settings::save(settings);
                }

                // The Lacrima rain layer sits above everything inside the
                // window border (content, title bar, settings overlay),
                // like Lacrima's ParticleLayer.
                if settings.effects.show_lacrima {
                    lacrima.set_count(settings.effects.lacrima_count);
                    lacrima.update(dt);
                    let clip = frame_rect.shrink(1.0);
                    let painter = ui.painter().with_clip_rect(clip);
                    let tint = if settings.effects.lacrima_cover_color {
                        song_palette
                    } else {
                        None
                    };
                    lacrima.paint(&painter, clip, tint);
                    ui.ctx().request_repaint();
                }
                // Outermost layer: the glowing edge border around the
                // window, like Lacrima's EdgeBorderLayer.
                if settings.effects.show_edge_border {
                    edge_border::paint(
                        ui.painter(),
                        frame_rect.shrink(0.5),
                        (f32::from(radius) - 0.5).max(0.0),
                        elapsed,
                    );
                    ui.ctx().request_repaint();
                }
                // Startup fade-in veil, above everything.
                if boot_t < 1.0 {
                    ui.painter().rect_filled(
                        frame_rect,
                        CornerRadius::same(radius),
                        Color32::BLACK.gamma_multiply(1.0 - boot_t),
                    );
                    ui.ctx().request_repaint();
                }
                // Mirror the transport's live RepeatMode into
                // settings — the audio clone in the tuple below
                // catches the change and saves it.
                settings.audio.repeat_mode = transport.repeat as u8;
                // Volume mirrors the same way — the knob/mini slider
                // edit the player when one exists, `saved_vol`
                // before that; both land here and persist.
                let vol = player
                    .as_ref()
                    .map(|p| p.volume())
                    .unwrap_or(transport.saved_vol)
                    .clamp(0.0, 1.0);
                transport.saved_vol = vol;
                settings.audio.volume = vol;
                let fx_changed = fx_before
                    != (
                        settings.effects.show_lacrima,
                        settings.effects.lacrima_count,
                        settings.effects.show_edge_border,
                        settings.effects.animate_title,
                        settings.effects.show_shadertoy,
                        settings.effects.shadertoy.clone(),
                        settings.ui.scale_percent,
                        settings.spectrum.clone(),
                        settings.carousel.clone(),
                        settings.audio.clone(),
                        settings.emulation.clone(),
                        settings.effects.lacrima_cover_color,
                    )
                    || settings.effects.show_album_title_bar != title_bar_before
                    || (settings.ui.progress_knob, settings.ui.mini_btn_scale, settings.ui.custom_cursor, settings.effects.song_tint) != ui_before
                    || settings.equalizer.bands != eq_before;
                // Audio-tab changes apply live to the player — Lacrima
                // mirrors the same set onto AudioPlayer and recomputes
                // the current track's ReplayGain on every change.
                if settings.audio != fx_before.9 {
                    if let Some(p) = player {
                        p.apply_audio(&settings.audio);
                    }
                }

                // Sync the settings mirror; save when a drag finishes or the
                // layout changed while not dragging (menu actions, reset).
                // Offset persists as the widget CENTER's fraction of
                // the whole WINDOW so a widget keeps its screen spot
                // through fullscreen transitions (the title bar hides
                // there); size persists in absolute virtual units so
                // fullscreen never inflates widgets.
                // anchor_offset evaluates the canonical intent — a
                // clamped/transient display rect can't leak into the
                // save (the source of the random shift on launches).
                // The mini shell never runs the widgets — persisting
                // them here would write uninitialized geometry (the
                // anchor_offset fallback over Rect::NOTHING) into the
                // saved layout, so the whole block is gated on !mini.
                let (mut differs, mut pdiffers, mut idiffers) = (false, false, false);
                if !settings.window.mini {
                let off = clock.anchor_offset(frame_rect);
                let wsize = clock.preferred_size();
                differs = settings.clock.left != off.x
                    || settings.clock.top != off.y
                    || settings.clock.width != wsize.x
                    || settings.clock.height != wsize.y
                    || settings.clock.visible != clock.visible;
                settings.clock.left = off.x;
                settings.clock.top = off.y;
                settings.clock.width = wsize.x;
                settings.clock.height = wsize.y;
                settings.clock.visible = clock.visible;
                // The turntable widget persists the same way.
                let poff = player_widget.anchor_offset(frame_rect);
                let psize = player_widget.preferred_size();
                pdiffers = settings.player.left != poff.x
                    || settings.player.top != poff.y
                    || settings.player.width != psize.x
                    || settings.player.height != psize.y
                    || settings.player.visible != player_widget.visible;
                settings.player.left = poff.x;
                settings.player.top = poff.y;
                settings.player.width = psize.x;
                settings.player.height = psize.y;
                settings.player.visible = player_widget.visible;
                // The PlayerInfo strip persists the same way.
                let ioff = player_info.anchor_offset(frame_rect);
                let isize = player_info.saved_size();
                idiffers = settings.player_info.left != ioff.x
                    || settings.player_info.top != ioff.y
                    || settings.player_info.width != isize.x
                    || settings.player_info.height != isize.y
                    || settings.player_info.visible != player_info.visible;
                settings.player_info.left = ioff.x;
                settings.player_info.top = ioff.y;
                settings.player_info.width = isize.x;
                settings.player_info.height = isize.y;
                settings.player_info.visible = player_info.visible;
                }
                // Resizing the window re-anchors the widget every frame, so
                // rate-limit writes; drag ends and menu changes save at
                // once. Defer while any pointer press is held — a
                // synchronous file write mid slider/EQ drag stalls a frame.
                let save_due = last_save.elapsed().as_millis() > 500;
                let held = ui.ctx().input(|i| i.pointer.primary_down());
                // A slider changes on press/drag, often not on the release
                // frame. Keep the pending edit until it has actually been saved.
                *preview_dirty |= fx_before.6 != settings.ui.scale_percent
                    || fx_before.7 != settings.spectrum || fx_before.8 != settings.carousel;
                if ended || (*preview_dirty && !held)
                    || (!held
                        && !clock.dragging
                        && !player_widget.dragging
                        && !player_info.dragging
                        && (differs || pdiffers || idiffers || fx_changed)
                        && save_due)
                {
                    settings::save(settings);
                    *preview_dirty = false;
                    *last_save = std::time::Instant::now();
                }

                // App self-update prompt — the same confirm dialog,
                // sitting just under fs_exit in the stack. Update runs
                // the download+stage job in the progress view; on
                // success it swaps the binary in place and relaunches
                // (the "Restarting" stage covers the swap window).
                // Skip parks the tag in settings — a newer tag still
                // re-prompts, and the release stays installable from
                // the Updates tab.
                if upd.open || upd.vis > 0.001 {
                    let dtu = ui.ctx().input(|i| i.stable_dt);
                    upd.vis = (upd.vis + dtu / if upd.open { 0.18 } else { -0.14 })
                        .clamp(0.0, 1.0);
                    if upd.job.is_none() {
                        let sub = upd
                            .latest
                            .as_ref()
                            .map(|r| {
                                format!(
                                    "{} → {} is available.",
                                    updater::current_version(),
                                    r.tag
                                )
                            })
                            .unwrap_or_default();
                        match confirm_overlay(
                            ui,
                            content,
                            "AES Oxide update",
                            &sub,
                            "Update",
                            "Skip",
                            &mut upd.sel,
                            s,
                            upd.vis,
                            upd.open,
                            "app-upd",
                        ) {
                            DialogAction::Confirm => {
                                if let Some(rel) = upd.latest.clone() {
                                    upd.job = Some(updater::start(rel));
                                } else {
                                    upd.open = false;
                                }
                            }
                            DialogAction::Cancel => {
                                upd.open = false;
                                if let Some(rel) = &upd.latest {
                                    settings.updates.skipped_version =
                                        Some(rel.tag.clone());
                                    settings::save(settings);
                                }
                            }
                            DialogAction::None => {}
                        }
                    } else {
                        let (stage, frac, done) = upd
                            .job
                            .as_ref()
                            .map(|j| {
                                let g =
                                    j.lock().unwrap_or_else(|e| e.into_inner());
                                (g.stage.clone(), g.frac, g.done.clone())
                            })
                            .unwrap_or_default();
                        if let Some(Ok(_tag)) = &done {
                            // Staged — swap + relaunch. The progress
                            // view stays up through it ("Restarting…");
                            // a failed swap surfaces as a job error
                            // with the overlay's Close.
                            if let Some(j) = &upd.job {
                                if let Ok(mut g) = j.lock() {
                                    g.stage = "Restarting…".into();
                                }
                            }
                            match updater::apply_and_relaunch() {
                                Ok(()) => ui
                                    .ctx()
                                    .send_viewport_cmd(ViewportCommand::Close),
                                Err(e) => {
                                    if let Some(j) = &upd.job {
                                        if let Ok(mut g) = j.lock() {
                                            g.done = Some(Err(e));
                                        }
                                    }
                                }
                            }
                        }
                        match emulation::upd_progress_overlay(
                            ui,
                            content,
                            "Updating AES Oxide",
                            &stage,
                            frac,
                            false,
                            done.as_ref()
                                .and_then(|d| d.as_ref().err().map(|e| e.as_str())),
                            s,
                            upd.vis,
                        ) {
                            emulation::UpdPhase::Running => {}
                            emulation::UpdPhase::Closed => {
                                upd.open = false;
                                upd.job = None;
                            }
                        }
                        ui.ctx().request_repaint();
                    }
                    ui.ctx().request_repaint();
                }

                // Switch-style exit-fullscreen confirmation — the
                // last thing drawn so it covers all content. `open`
                // flips off on Cancel/Exit; `vis` trails it to 0 so
                // the overlay fades out, and the actual fullscreen
                // leave waits for the fade to finish.
                if fs_exit.open || fs_exit.vis > 0.001 {
                    let dt = ui.ctx().input(|i| i.stable_dt);
                    fs_exit.vis = (fs_exit.vis + dt / if fs_exit.open { 0.18 } else { -0.14 })
                        .clamp(0.0, 1.0);
                    match confirm_overlay(
                        ui,
                        content,
                        "Exit fullscreen?",
                        "Are you sure you want to leave fullscreen mode?",
                        "Exit",
                        "Cancel",
                        &mut fs_exit.sel,
                        s,
                        fs_exit.vis,
                        fs_exit.open,
                        "fs-exit",
                    ) {
                        DialogAction::Confirm => {
                            fs_exit.open = false;
                            fs_exit.pending_exit = true;
                        }
                        DialogAction::Cancel => fs_exit.open = false,
                        DialogAction::None => {}
                    }
                    ui.ctx().request_repaint();
                    if fs_exit.pending_exit && fs_exit.vis <= 0.001 {
                        fs_exit.pending_exit = false;
                        set_fullscreen(ui.ctx(), false);
                    }
                }
                // "Close emulator?" confirmation — same Switch-style
                // dialog. The session stop waits for the fade so the
                // capture doesn't vanish out from under the veil; a
                // game that exits on its own while the prompt is up
                // resolves the question by itself.
                if emu_close.open || emu_close.vis > 0.001 {
                    let sess_gone = if emu_close.decomp {
                        decomp.session.is_none()
                    } else {
                        emu.session.is_none()
                    };
                    if sess_gone {
                        emu_close.open = false;
                        emu_close.pending_stop = false;
                    }
                    let dtc = ui.ctx().input(|i| i.stable_dt);
                    emu_close.vis = (emu_close.vis
                        + dtc / if emu_close.open { 0.18 } else { -0.14 })
                    .clamp(0.0, 1.0);
                    match confirm_overlay(
                        ui,
                        content,
                        if emu_close.decomp {
                            "Close game?"
                        } else {
                            "Close emulator?"
                        },
                        "Unsaved progress in the running game will be lost.",
                        "Close",
                        "Cancel",
                        &mut emu_close.sel,
                        s,
                        emu_close.vis,
                        emu_close.open,
                        "emu-close",
                    ) {
                        DialogAction::Confirm => {
                            emu_close.open = false;
                            emu_close.pending_stop = true;
                        }
                        DialogAction::Cancel => emu_close.open = false,
                        DialogAction::None => {}
                    }
                    ui.ctx().request_repaint();
                    if emu_close.pending_stop && emu_close.vis <= 0.001 {
                        emu_close.pending_stop = false;
                        if emu_close.decomp {
                            decomp.stop_session();
                        } else {
                            emu.stop_session();
                        }
                    }
                }
                // "Exit application?" — same dialog again; the window
                // close (View::Main Esc) waits for the fade like every
                // other armed action.
                if app_exit.open || app_exit.vis > 0.001 {
                    let dta = ui.ctx().input(|i| i.stable_dt);
                    app_exit.vis = (app_exit.vis
                        + dta / if app_exit.open { 0.18 } else { -0.14 })
                    .clamp(0.0, 1.0);
                    match confirm_overlay(
                        ui,
                        content,
                        "Exit application?",
                        "Are you sure you want to quit?",
                        "Exit",
                        "Cancel",
                        &mut app_exit.sel,
                        s,
                        app_exit.vis,
                        app_exit.open,
                        "app-exit",
                    ) {
                        DialogAction::Confirm => {
                            app_exit.open = false;
                            app_exit.pending_exit = true;
                        }
                        DialogAction::Cancel => app_exit.open = false,
                        DialogAction::None => {}
                    }
                    ui.ctx().request_repaint();
                    if app_exit.pending_exit && app_exit.vis <= 0.001 {
                        app_exit.pending_exit = false;
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                // Delete confirmation — same dialog, payload parked in
                // `pending` and re-injected next frame on confirm.
                if del_prompt.open || del_prompt.vis > 0.001 {
                    let dtp = ui.ctx().input(|i| i.stable_dt);
                    del_prompt.vis = (del_prompt.vis
                        + dtp / if del_prompt.open { 0.18 } else { -0.14 })
                    .clamp(0.0, 1.0);
                    let (title, subtitle) = match &del_prompt.pending {
                        Some(PendingDelete::Items(p)) => (
                            if p.len() == 1 {
                                "Delete item?".to_string()
                            } else {
                                format!("Delete {} items?", p.len())
                            },
                            "Removed from the album — the files stay on disk.".to_string(),
                        ),
                        Some(PendingDelete::Albums(d)) => (
                            if d.len() == 1 {
                                "Delete album?".to_string()
                            } else {
                                format!("Delete {} albums?", d.len())
                            },
                            "Removed from the library — the files stay on disk.".to_string(),
                        ),
                        Some(PendingDelete::Roms(p)) => (
                            if p.len() == 1 {
                                "Remove item?".to_string()
                            } else {
                                format!("Remove {} items?", p.len())
                            },
                            "Removed from the section — the files stay on disk.".to_string(),
                        ),
                        Some(PendingDelete::Decomp { name, .. }) => (
                            format!("Uninstall {name}?"),
                            "Deletes the installed tree — the catalog entry stays.".to_string(),
                        ),
                        None => ("Delete?".to_string(), String::new()),
                    };
                    match confirm_overlay(
                        ui,
                        content,
                        &title,
                        &subtitle,
                        "Delete",
                        "Cancel",
                        &mut del_prompt.sel,
                        s,
                        del_prompt.vis,
                        del_prompt.open,
                        "del-confirm",
                    ) {
                        DialogAction::Confirm => {
                            del_prompt.open = false;
                            del_prompt.confirmed = del_prompt.pending.take();
                        }
                        DialogAction::Cancel => del_prompt.dismiss(),
                        DialogAction::None => {}
                    }
                    ui.ctx().request_repaint();
                }
                // Shadertoy update prompt — the launch-detected set of
                // disk copies that diverge from the embedded sources
                // without being provable seeds. Confirm rewrites them
                // with the marked embedded source and drops their
                // pipelines; cancel keeps the local files (next launch
                // re-asks).
                if shader_upd.open || shader_upd.vis > 0.001 {
                    // Mini mode skips the shared Esc ladder — the
                    // consume here is its fallback (a no-op in the
                    // normal view, which already consumed it).
                    if shader_upd.open
                        && ui
                            .ctx()
                            .input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                            })
                    {
                        shader_upd.open = false;
                    }
                    let dtu = ui.ctx().input(|i| i.stable_dt);
                    shader_upd.vis = (shader_upd.vis
                        + dtu / if shader_upd.open { 0.18 } else { -0.14 })
                    .clamp(0.0, 1.0);
                    let n = shader_upd.names.len();
                    let title = if n == 1 {
                        "Update shadertoy?".to_string()
                    } else {
                        format!("Update {n} shadertoys?")
                    };
                    let mut shown: Vec<&str> = shader_upd
                        .names
                        .iter()
                        .take(4)
                        .map(String::as_str)
                        .collect();
                    if n > shown.len() {
                        shown.push("…");
                    }
                    let subtitle = format!(
                        "{} differ from the built-in versions.",
                        shown.join(", ")
                    );
                    match confirm_overlay(
                        ui,
                        content,
                        &title,
                        &subtitle,
                        "Update",
                        "Keep",
                        &mut shader_upd.sel,
                        s,
                        shader_upd.vis,
                        shader_upd.open,
                        "shader-upd",
                    ) {
                        DialogAction::Confirm => {
                            for name in &shader_upd.names {
                                shadertoy::write_embedded(name);
                            }
                            if let Some(toy) = shadertoy.as_mut() {
                                toy.invalidate(&shader_upd.names);
                            }
                            shader_upd.open = false;
                        }
                        DialogAction::Cancel => shader_upd.open = false,
                        DialogAction::None => {}
                    }
                    ui.ctx().request_repaint();
                }
                paint_notice(ui, content, notice, s);
                // Mode-switch veil — last thing painted over the
                // content so the shell swap lands on black.
                if switch_fade > 0.0 {
                    ui.painter().rect_filled(
                        content,
                        0,
                        Color32::from_black_alpha((switch_fade * 255.0) as u8),
                    );
                }
            },
        );
        if fs_exit_req {
            fs_exit.begin(ui.ctx());
        }
        if fs_enter_req {
            let emu_shown = emu.session.is_some() && !emu.viewport_dismissed;
            let decomp_shown = decomp.session.is_some() && !decomp.viewport_dismissed;
            match fullscreen_target(nav.target(), emu_shown, decomp_shown) {
                FsTarget::EmuGame => emu.toggle_fullscreen(),
                FsTarget::DecompGame => decomp.toggle_fullscreen(),
                FsTarget::Window => set_fullscreen(ui.ctx(), true),
            }
        }
        if showing_about {
            if back_clicked || gear_clicked || mini_clicked || more.is_some() {
                if let Some(show) = &mut self.about {
                    show.closing = true;
                }
            }
            if gear_clicked {
                self.settings_open = true;
            }
        } else if (back_clicked || esc_back) && !importing_channel {
            if self.url_prompt.is_open() {
                self.url_prompt.dismiss();
            } else if self.tag_editor.is_open() {
                self.tag_editor.close();
            } else if self.nav.target() == View::Emulation && self.emu.game_editor_open() {
                self.emu.dismiss_game_editor();
            } else if self.nav.target() == View::Emulation && self.emu.editor.is_open() {
                self.emu.editor.back();
            } else if self.nav.target() == View::Emulation &&
                (self.emu.quick_open() || self.emu.mapping.open || self.emu.render_open) {
                self.emu.quick_back();
            } else if self.nav.target() == View::Music && self.transport.equalizer_open {
                self.transport.equalizer_open = false;
            } else {
                self.nav.request(View::Main);
            }
        }
        if gear_clicked && !showing_about {
            self.settings_open = !self.settings_open;
        }
        match more {
            Some(about::Action::About) if !showing_about => {
                if let Some(rs) = self.about_gpu.clone() {
                    self.ensure_player();
                    self.about = Some(about::Show::start(rs, ui, content, self.player.as_ref()));
                }
            }
            Some(about::Action::Updates) => {
                self.settings_open = true;
                self.settings_tab = 2;
                if self.upd.job.is_none() {
                    self.upd.rels_rx.get_or_insert_with(updater::spawn_list);
                    self.upd.check_rx.get_or_insert_with(||
                        updater::spawn_latest(self.settings.updates.include_prereleases));
                }
            }
            _ => {}
        }
        if more.is_some() || showing_about {
            ui.ctx().request_repaint();
        }
        if mini_clicked && self.mode_switch.is_none() {
            self.mode_switch = Some(ModeSwitch {
                at: std::time::Instant::now(),
                swapped: false,
                done: None,
            });
        }
        {
            static FRAME2: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = FRAME2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if n < 3 {
                boot_mark(&format!("frame {n} ui() done"));
            }
        }
    }
}

/// Right-click context menu for the content area and widgets, mirroring
/// Lacrima's view menu.
fn widget_menu(
    ui: &mut egui::Ui,
    clock: &mut widgets::WidgetFrame,
    player: &mut widgets::WidgetFrame,
    player_info: &mut widgets::WidgetFrame,
    widget_edit: &mut bool,
    effects: &mut settings::Effects,
    dirty: &mut bool,
    canvas: &mut [f32; 2],
    content: Rect,
    frame: Rect,
    s: f32,
) {
    if ui
        .button(if clock.visible {
            "Hide Clock"
        } else {
            "Show Clock"
        })
        .clicked()
    {
        clock.visible = !clock.visible;
        ui.close();
    }
    if ui
        .button(if player.visible {
            "Hide Player"
        } else {
            "Show Player"
        })
        .clicked()
    {
        player.visible = !player.visible;
        ui.close();
    }
    if ui
        .button(if player_info.visible {
            "Hide Player Info"
        } else {
            "Show Player Info"
        })
        .clicked()
    {
        player_info.visible = !player_info.visible;
        ui.close();
    }
    if shadertoy::scenes::active(effects).is_some()
        && ui.button(if effects.hide_shader_widget { "Show ShaderToy Controls" } else { "Hide ShaderToy Controls" }).clicked()
    {
        effects.hide_shader_widget = !effects.hide_shader_widget;
        *dirty = true;
        ui.close();
    }
    ui.checkbox(widget_edit, "Widget Edit Mode");
    if ui.button("Reset Widget Layout").clicked() {
        *canvas = (frame.size() / s).into();
        clock.reset(content, frame, s);
        player.reset(content, frame, s);
        player_info.reset(content, frame, s);
        effects.shader_widget_anchor = None;
        effects.shader_widget_size = None;
        effects.hide_shader_widget = false;
        *dirty = true;
        ui.close();
    }
}

/// The shell swap, fired at the veil's full-black point: snapshot the
/// outgoing mode's rect (the frame mirror keeps it current, but a
/// maximized window skips the mirror — its restored size is what it
/// was before the maximize), flip the flag, then send the target
/// mode's size, position and size floor — all on black, so the OS
/// resize morphs behind the veil. With no saved position the
/// one-time centering runs on a later frame (`centered` reset).
fn apply_window_mode(ctx: &egui::Context, settings: &mut settings::Settings, centered: &mut bool) {
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    if maximized {
        ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
    }
    let outer = ctx.input(|i| i.viewport().outer_rect);
    let inner = ctx.input(|i| i.viewport().inner_rect);
    let w = &mut settings.window;
    if w.mini {
        // Leaving mini — record its rect, restore the normal one.
        if !maximized {
            if let Some(r) = outer {
                w.mini_x = Some(r.min.x);
                w.mini_y = Some(r.min.y);
            }
            if let Some(r) = inner {
                w.mini_width = r.width();
                w.mini_height = r.height();
            }
        }
        w.mini = false;
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(Vec2::new(360.0, 260.0)));
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(
            w.width.max(360.0),
            w.height.max(260.0),
        )));
        match w.x.zip(w.y) {
            Some((x, y)) => ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(x, y))),
            None => *centered = false,
        }
    } else {
        // Leaving the normal window — record its rect, apply mini's.
        if !maximized {
            if let Some(r) = outer {
                w.x = Some(r.min.x);
                w.y = Some(r.min.y);
            }
            if let Some(r) = inner {
                w.width = r.width();
                w.height = r.height();
            }
        }
        w.mini = true;
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(mini::MIN_SIZE));
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(
            w.mini_width.max(mini::MIN_SIZE.x),
            w.mini_height.max(mini::MIN_SIZE.y),
        )));
        match w.mini_x.zip(w.mini_y) {
            Some((x, y)) => ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(x, y))),
            None => *centered = false,
        }
    }
    settings::save(settings);
}

/// Frameless transparent window whose content is painted inside a rounded
/// border, matching the AES_Lacrima window chrome:
/// `CornerRadius=10`, `BorderBrush=DimGray`, `BorderThickness=0.5`, black fill.
fn lacrima_window_frame(
    ui: &mut egui::Ui,
    title: &str,
    logo: &logo::TitleLogo,
    title_colors: logo::TitleColors,
    elapsed: f32,
    back_icon: egui::TextureId,
    back_alpha: f32,
    back_clicked: &mut bool,
    settings_icon: egui::TextureId,
    settings_active: bool,
    gear_clicked: &mut bool,
    more: &mut Option<about::Action>,
    mini_active: bool,
    mini_clicked: &mut bool,
    animate_title: bool,
    scale: f32,
    resize_exclude: Option<Rect>,
    fs_exit_req: &mut bool,
    fs_enter_req: &mut bool,
    emu: &mut emulation::EmuView,
    emu_page: bool,
    music_search: &mut search_pill::SearchPill,
    music_page: bool,
    decomp: &mut emulation::decomp::DecompView,
    project_page: bool,
    paint_overlay: impl FnOnce(&mut egui::Ui),
    add_contents: impl FnOnce(&mut egui::Ui, &mut emulation::EmuView, &mut search_pill::SearchPill, &mut emulation::decomp::DecompView),
) {
    let ctx = ui.ctx().clone();
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    let is_fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
    let radius = if maximized || is_fullscreen {
        0
    } else {
        CORNER_RADIUS
    };
    let corner_radius = CornerRadius::same(radius);

    // The panel's outer rect, INCLUDING the 1px frame stroke — `ui.max_rect()`
    // inside `show` is inset by it, and the corner button reaches past that
    // inset so its face is flush with the actual window edge.
    let panel_rect = ui.max_rect();
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                // The Frame's own fill+stroke are disabled on Linux:
                // egui paints that shape on `content_ui.min_rect()`,
                // which EXPANDS to any widget that allocates past the
                // content inset (the title bar and back button reach
                // `panel_rect.min`), ghosting a second rounded stroke
                // ~1pt outside the real corner with a translucent halo.
                // The base fill and border are painted manually on
                // `panel_rect` inside `show` instead — fixed geometry.
                // Windows keeps the Frame shape (its behavior there is
                // verified; the manual repaints match it anyway).
                .fill(Color32::TRANSPARENT)
                .corner_radius(corner_radius)
                .stroke(
                    if maximized || is_fullscreen || cfg!(not(windows)) {
                        Stroke::NONE
                    } else {
                        Stroke::new(1.0, Color32::from_rgb(105, 105, 105))
                    },
                ),
        )
        .show(ui, |ui| {
            let app_rect = ui.max_rect();

            // Linux base fill — what the (12,12,12,180) clear provides
            // on Windows beneath all chrome. Painted on `panel_rect`
            // (fixed geometry) because the Frame's own fill tracks
            // `content_ui.min_rect()` and bulges ~1pt past the corner.
            // The painter clips to `app_rect` by default, so use the
            // panel clip to reach the actual window edge.
            #[cfg(not(windows))]
            ui.painter()
                .clone()
                .with_clip_rect(panel_rect)
                .rect_filled(
                    panel_rect,
                    corner_radius,
                    Color32::from_rgba_unmultiplied(12, 12, 12, 180),
                );

            let resize_dir =
                resize_direction(&ctx, app_rect, maximized || is_fullscreen, resize_exclude);
            #[cfg(not(windows))]
            if ctx.input(|i| i.pointer.button_pressed(PointerButton::Primary)) {
                boot_mark(&format!(
                    "press {:?} app_rect={app_rect:?} panel={panel_rect:?} resize_dir={resize_dir:?} maximized={} fs={}",
                    ctx.input(|i| i.pointer.interact_pos()),
                    maximized, is_fullscreen,
                ));
            }
            if let Some(dir) = resize_dir {
                ctx.set_cursor_icon(cursor_icon_for(dir));
                if ctx.input(|i| i.pointer.button_pressed(PointerButton::Primary)) {
                    boot_mark(&format!("resize grip {dir:?}"));
                    ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
                    // This press belongs to the OS resize — flag it so
                    // the cover view (and any press-tracked view under
                    // the grip) never registers it. `insert_temp` lives
                    // for the session, so the value is a frame stamp:
                    // readers match it against the CURRENT frame.
                    // The stamp is read OUTSIDE data_mut — a ctx read
                    // inside the write lock deadlocks.
                    let frame = ctx.cumulative_frame_nr();
                    ctx.data_mut(|d| {
                        d.insert_temp(egui::Id::unique("resize_grip_press"), frame)
                    });
                }
            }

            // The bar reaches the panel's edges — past the 1px
            // frame-stroke inset — so its corner arcs share the stroke's
            // arc centers instead of drawing a second, inset curve that
            // leaves a wedge of clear-color/desktop at the corners.
            let title_bar_rect = Rect::from_min_max(
                panel_rect.min,
                Pos2::new(
                    panel_rect.max.x,
                    app_rect.min.y
                        + if is_fullscreen {
                            0.0
                        } else if mini_active {
                            MINI_TITLE_BAR_HEIGHT * scale
                        } else {
                            TITLE_BAR_HEIGHT * scale
                        },
                ),
            );
            // Mini mode packs the chrome (logo, buttons, separator)
            // into a tighter band at the TOP of the bar — the drag
            // zone keeps the full title_bar_rect, but everything below
            // the raised separator reads as free space over the
            // gradient, so the bar looks shorter without shrinking it.
            let chrome_rect = if mini_active {
                title_bar_rect.with_max_y(app_rect.min.y + MINI_CHROME_HEIGHT * scale)
            } else {
                title_bar_rect
            };
            add_contents(ui, emu, music_search, decomp);
            paint_overlay(ui);

            if !is_fullscreen {
                // The bar is painted as an overlay IN FRONT of the
                // content below, so the interact must register AFTER
                // it too — egui gives `hits.drag` to the last-registered
                // drag-sensing widget under the pointer, and content
                // widgets underneath (scroll areas, sliders) would
                // otherwise steal window drags from the bar's dead zones.
                let title_bar_response = ui.interact(
                    title_bar_rect,
                    ui.scope_id().with("title_bar"),
                    Sense::click_and_drag(),
                );
                if resize_dir.is_none()
                    && title_bar_response.drag_started_by(PointerButton::Primary)
                {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }
                #[cfg(not(windows))]
                if ctx.input(|i| i.pointer.button_pressed(PointerButton::Primary))
                    && title_bar_rect.contains(
                        ctx.input(|i| i.pointer.interact_pos().unwrap_or_default()),
                    )
                {
                    let pos = ctx.input(|i| i.pointer.interact_pos().unwrap_or_default());
                    let covering: Vec<Rect> = ctx
                        .interactive_rects_last_pass()
                        .into_iter()
                        .filter(|r| r.contains(pos))
                        .collect();
                    boot_mark(&format!(
                        "titlebar press: hovered={} contains={} down={} resize_dir={resize_dir:?} covering={covering:?}",
                        title_bar_response.hovered(),
                        title_bar_response.contains_pointer(),
                        title_bar_response.is_pointer_button_down_on(),
                    ));
                }
                if title_bar_response.double_clicked_by(PointerButton::Primary) {
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                }
            }

            // Fullscreen renders content only — no bar, title, or
            // window buttons (Esc exits fullscreen; Esc/Backspace
            // still navigate back).
            if is_fullscreen {
                return;
            }

            // The bar is an overlay IN FRONT of the content, like
            // Lacrima's MainTopBar sharing the root grid cell with a
            // higher ZIndex — painting it AFTER the content (same layer)
            // makes anything that slides up (EQ drawer lifting the cover
            // view, scrolled cards) pass behind its mostly-opaque fill
            // instead of drawing over it. A foreground LAYER would do
            // the same visually but blocks hit-testing for every widget
            // underneath it, so paint order is used instead.
            // Panel clip (not app_rect): the bar reaches past the
            // frame-stroke inset to the window edge.
            let painter = ui.painter().clone().with_clip_rect(panel_rect);
            // The mini shell's cover gradient runs continuously from
            // the window top through the now-playing bar (painted by
            // mini::view under this overlay) — an opaque bar fill
            // would cut it, so mini mode gets only a faint dark veil
            // instead.
            painter.rect_filled(
                chrome_rect,
                CornerRadius {
                    nw: radius,
                    ne: radius,
                    se: 0,
                    sw: 0,
                },
                if mini_active {
                    Color32::from_black_alpha(70)
                } else {
                    BAND_BG
                },
            );

            let compact_title = mini_active || chrome_rect.width() < 660.0 * scale;
            if resize_dir.is_none() {
                logo.site_link(ui, chrome_rect, scale, back_alpha, compact_title, title_colors);
            }
            if compact_title {
                logo.paint(&painter, chrome_rect, elapsed, title, animate_title);
            } else {
                logo.oxide(&painter, chrome_rect, scale, back_alpha, animate_title, title_colors);
            }
            if project_page && !mini_active && chrome_rect.width() >= 1030. * scale
                && (decomp.session.is_none() || decomp.viewport_dismissed) {
                decomp.search.header(ui, chrome_rect.right() - 453. * scale, chrome_rect.center().y, scale, "Search projects");
                if chrome_rect.width() >= 1290. * scale && !decomp.search.is_open() {
                    painter.text(chrome_rect.center(), Align2::CENTER_CENTER, "De/Recompilation",
                        FontId::proportional(27. * scale), Color32::WHITE);
                }
            }
            if music_page && !mini_active && chrome_rect.width() >= 1030.0 * scale {
                music_search.header(ui, chrome_rect.right() - 453. * scale, chrome_rect.center().y, scale, "Search tracks");
            }
            if emu_page && !mini_active && chrome_rect.width() >= 1030.0 * scale {
                if let Some(session) = emu.session.as_ref().filter(|_| !emu.viewport_dismissed) {
                    let (name, _, system) = emu.cards.display_for(session.game());
                    let system = if system.is_empty() { emu.cards.album_title() } else { system };
                    let label = if system.is_empty() { name } else { format!("{name}   /   {system}") };
                    let font = FontId::proportional(24.0 * scale);
                    let text = ellipsize(&painter, &label, &font, chrome_rect.width() - 1000.0 * scale);
                    let r = painter.text(chrome_rect.center(), Align2::CENTER_CENTER, text, font, Color32::WHITE);
                    ui.interact(r, ui.scope_id().with("running-title"), Sense::hover()).on_hover_text(label);
                } else {
                    emu.search.header(ui, chrome_rect.right() - 453.0 * scale, chrome_rect.center().y, scale, "Search games");
                }
            }

            // Back button at the top-left of the bar, like Lacrima's
            // arrow button bound to NavigationService.NavigateBackCommand.
            if back_alpha > 0.0 {
                // The whole title-bar corner IS the button — a square
                // face flush against the WINDOW corner (past the 1px
                // panel-stroke inset), its top-left rounded to the
                // window corner. Hit area stays the full corner even
                // while the face scales on press.
                let btn = Rect::from_min_size(
                    panel_rect.min,
                    Vec2::splat(chrome_rect.max.y - panel_rect.min.y),
                );
                let back_resp = ui.interact(btn, ui.scope_id().with("back"), Sense::click());
                if back_resp.hovered() {
                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                }
                // Push feedback: the face+icon scale down ~6% while
                // held (animated), like a physical key travel.
                let press = ctx.animate_bool_with_time(
                    ui.scope_id().with("back_press"),
                    back_resp.is_pointer_button_down_on(),
                    0.1,
                );
                let k = 1.0 - 0.06 * press;
                let face = Rect::from_center_size(btn.center(), btn.size() * k);
                let face_cr = CornerRadius {
                    nw: (f32::from(radius) * k).round() as u8,
                    ne: 0,
                    sw: 0,
                    se: 0,
                };
                // No border — the button only tints on hover/press so
                // at rest it's indistinguishable from the bar.
                let fill = if press > 0.5 {
                    Color32::from_white_alpha((14.0 * back_alpha) as u8)
                } else if back_resp.hovered() {
                    Color32::from_white_alpha((30.0 * back_alpha) as u8)
                } else {
                    Color32::TRANSPARENT
                };
                // The face reaches past `app_rect`'s clip (it covers the
                // frame-stroke inset), so paint it with the panel clip.
                let btn_painter = ui.painter().clone().with_clip_rect(panel_rect);
                btn_painter.rect_filled(face, face_cr, fill);
                // Arrow fills ~58% of the face and scales with it.
                btn_painter.image(
                    back_icon,
                    Rect::from_center_size(face.center(), Vec2::splat(face.width() * 0.58)),
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE.gamma_multiply(back_alpha),
                );
                // Repaint the window's frame border over the button —
                // the translucent face would otherwise leave the gray
                // edge arc ghosted through it. Identical stroke as the
                // panel frame, so it's a no-op outside the corner.
                if !maximized {
                    btn_painter.rect_stroke(
                        panel_rect,
                        corner_radius,
                        Stroke::new(1.0, Color32::from_rgb(105, 105, 105)),
                        StrokeKind::Inside,
                    );
                }
                if back_resp.clicked() {
                    *back_clicked = true;
                }
            }

            painter.line_segment(
                [
                    Pos2::new(panel_rect.min.x, chrome_rect.max.y),
                    chrome_rect.right_bottom(),
                ],
                Stroke::new((1.5 * scale).max(1.0), Color32::from_gray(45)),
            );

            ui.scope_builder(UiBuilder::new().max_rect(chrome_rect), |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // Buttons carry Margin=10 in a Spacing=5 StackPanel:
                    // right edge padding, 25px between buttons.
                    ui.spacing_mut().item_spacing.x = 25.0 * scale;
                    ui.add_space(20.0 * scale);
                    if title_button(ui, TitleButton::Close, scale).clicked() {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                    if title_button(ui, TitleButton::Minimize, scale).clicked() {
                        #[cfg(windows)]
                        emulation::host::minimize(&ctx);
                        #[cfg(not(windows))]
                        ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                    }
                    // The mini shell hides the fullscreen button — a
                    // compact player has no fullscreen state.
                    if !mini_active {
                        let kind = if is_fullscreen {
                            TitleButton::FullscreenExit
                        } else {
                            TitleButton::Fullscreen
                        };
                        if title_button(ui, kind, scale).clicked() {
                            // Exiting fullscreen goes through the
                            // confirmation prompt like Esc does.
                            // Entering is the caller's: with a game on
                            // screen it goes game-fullscreen instead.
                            if is_fullscreen {
                                *fs_exit_req = true;
                            } else {
                                *fs_enter_req = true;
                            }
                        }
                    }
                    if !mini_active {
                        *more = about::menu(ui, scale, emu.session.is_none() && decomp.session.is_none());
                    }
                    // Settings gear, left of the window buttons like
                    // Lacrima's MainTopBar: dimmed at 0.5 opacity normally,
                    // full while the overlay is open. Toggles the same
                    // overlay as the menu gear, from any view.
                    let (rect, gear) = ui
                        .allocate_exact_size(Vec2::new(35.0 * scale, 30.0 * scale), Sense::click());
                    let lit = settings_active || gear.hovered();
                    if gear.hovered() {
                        ctx.set_cursor_icon(CursorIcon::PointingHand);
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same((6.0 * scale).round() as u8),
                            Color32::from_white_alpha(20),
                        );
                    }
                    // Rotate the gear 90° while the overlay slides in (same
                    // 0.3s easeOutCubic), back to 0° as it closes.
                    let rot =
                        ctx.animate_bool_with_time(ui.scope_id().with("gear-rot"), settings_active, 0.3);
                    let angle = ease_out_cubic(rot) * std::f32::consts::FRAC_PI_2;
                    egui::Image::new(egui::load::SizedTexture::new(
                        settings_icon,
                        Vec2::splat(28.0 * scale),
                    ))
                    .rotate(angle, Vec2::splat(0.5))
                    .tint(Color32::WHITE.gamma_multiply(if lit { 1.0 } else { 0.5 }))
                    .paint_at(
                        ui,
                        Rect::from_center_size(rect.center(), Vec2::splat(28.0 * scale)),
                    );
                    if gear.clicked() {
                        *gear_clicked = true;
                    }
                    gear.on_hover_text("Settings");
                    if !mini_active { remote::button(ui, scale); }
                    // Shell switch — left of the gear, the same swap
                    // glyph the emulator view uses for capture ⇄
                    // list. Lit while the mini shell is up; toggles
                    // the window between the full view stack and the
                    // compact mini player.
                    let (rect, sw) = ui
                        .allocate_exact_size(Vec2::new(35.0 * scale, 30.0 * scale), Sense::click());
                    if sw.hovered() {
                        ctx.set_cursor_icon(CursorIcon::PointingHand);
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same((6.0 * scale).round() as u8),
                            Color32::from_white_alpha(20),
                        );
                    }
                    transport::icon_viewport(
                        ui.painter(),
                        Rect::from_center_size(rect.center(), Vec2::splat(28.0 * scale)),
                        mini_active || sw.hovered(),
                        1.0,
                    );
                    if sw.clicked() {
                        *mini_clicked = true;
                    }
                    sw.on_hover_text(if mini_active {
                        "Back to Full View"
                    } else {
                        "Mini Player"
                    });
                });
            });

            // Repaint the frame border once over all bar content — the
            // translucent fills now reach the window edge and would
            // ghost the gray arc through them.
            if !(maximized || is_fullscreen) {
                painter.rect_stroke(
                    panel_rect,
                    corner_radius,
                    Stroke::new(1.0, Color32::from_rgb(105, 105, 105)),
                    StrokeKind::Inside,
                );
            }
        });
}

fn resize_direction(
    ctx: &egui::Context,
    rect: Rect,
    maximized: bool,
    exclude: Option<Rect>,
) -> Option<ResizeDirection> {
    if maximized {
        return None;
    }
    #[cfg(windows)]
    if win_dpi_defer::caption_dragging() {
        return None;
    }
    // A drag keeps the grip it started on, including no grip for title/content drags.
    let pos = ctx.input(|i| {
        if i.pointer.primary_down() { i.pointer.press_origin() } else { i.pointer.hover_pos() }
    })?;
    if !rect.contains(pos) {
        return None;
    }
    // Interactive bottom-edge content (the album strip + its scrollbar)
    // wins over the resize grip — otherwise BeginResize steals the drag.
    if exclude.map(|r| r.contains(pos)).unwrap_or(false) {
        return None;
    }
    let left = pos.x < rect.min.x + RESIZE_BORDER;
    let right = pos.x > rect.max.x - RESIZE_BORDER;
    let top = pos.y < rect.min.y + RESIZE_BORDER;
    let bottom = pos.y > rect.max.y - RESIZE_BORDER;
    match (top, bottom, left, right) {
        (true, false, true, false) => Some(ResizeDirection::NorthWest),
        (true, false, false, true) => Some(ResizeDirection::NorthEast),
        (false, true, true, false) => Some(ResizeDirection::SouthWest),
        (false, true, false, true) => Some(ResizeDirection::SouthEast),
        (true, false, false, false) => Some(ResizeDirection::North),
        (false, true, false, false) => Some(ResizeDirection::South),
        (false, false, true, false) => Some(ResizeDirection::West),
        (false, false, false, true) => Some(ResizeDirection::East),
        _ => None,
    }
}

fn cursor_icon_for(dir: ResizeDirection) -> CursorIcon {
    match dir {
        ResizeDirection::North | ResizeDirection::South => CursorIcon::ResizeVertical,
        ResizeDirection::East | ResizeDirection::West => CursorIcon::ResizeHorizontal,
        ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::ResizeNeSw,
        ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::ResizeNwSe,
    }
}

// Keep the fourth (Settings) shortcut accessible through the header and key 4.
fn menu_entries(icons: &icons::MenuIcons) -> [(&'static str, &egui::TextureHandle); 4] {
    [
        ("Emulation", &icons.emulation),
        ("De/Recompilation", &icons.recomp),
        ("Audio", &icons.music),
        ("Settings", &icons.settings),
    ]
}

/// One menu activation — click or number key alike.
fn menu_activate(i: usize, menu_len: usize, settings_open: &mut bool, nav: &mut Nav) {
    if i == menu_len - 1 {
        *settings_open = !*settings_open;
    } else if i < View::SUB_VIEWS.len() {
        nav.request(View::SUB_VIEWS[i]);
    }
}

const DOCK_WIDTH: f32 = 1020.;
const DOCK_HEIGHT: f32 = 88.;
const DOCK_BOTTOM: f32 = 36.;
const DOCK_RESERVE: f32 = DOCK_HEIGHT + DOCK_BOTTOM + 6.;

fn dock_scale(rect: Rect, s: f32) -> f32 {
    // Match the glass dock's 68% landscape width while leaving compact
    // windows enough room for both end caps and the player above.
    (rect.width()/1500.).clamp(s, 1.45*s).min(rect.width()/(DOCK_WIDTH + 76.)).min(rect.height()/970.)
}

fn main_menu(ui: &mut egui::Ui, icons: &icons::MenuIcons, hover: &mut [f32; 4],
             interactive: bool, scale: f32, accent: Option<Color32>) -> Option<usize> {
    let area = ui.max_rect();
    let s = dock_scale(area, scale);
    if s <= 0. { return None; }
    let dock = Rect::from_center_size(
        area.center_bottom() - Vec2::Y * (DOCK_BOTTOM + DOCK_HEIGHT * 0.5) * s,
        Vec2::new(DOCK_WIDTH, DOCK_HEIGHT) * s,
    );
    let p = ui.painter();
    let tint = accent.unwrap_or(carousel::oxide::ICE);
    home_dock::glass(p, dock, accent);
    let mut clicked = None;
    let edges = [0., DOCK_WIDTH * 0.33, DOCK_WIDTH * 0.71, DOCK_WIDTH];
    let dt = ui.input(|i| i.stable_dt);
    for (i,(label,tex)) in menu_entries(icons).into_iter().take(3).enumerate() {
        let c = Pos2::new(dock.left()+(edges[i]+edges[i+1])*0.5*s,dock.center().y);
        let hit = Rect::from_center_size(c,Vec2::new(edges[i+1]-edges[i],DOCK_HEIGHT - 2.)*s);
        let response = ui.interact(hit,ui.scope_id().with(("home-dock",i)),
            if interactive {egui::Sense::click()} else {egui::Sense::hover()});
        let hot = interactive && response.hovered();
        if hot { ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
        if interactive && response.clicked() { clicked = Some(i); }
        let remote_focus = aes_companion::streaming()
            && ui.ctx().data(|d| d.get_temp::<usize>(egui::Id::unique("phone-dock"))) == Some(i);
        let target = if hot || (interactive && (remote_focus || response.has_focus() || response.is_pointer_button_down_on())) {
            1.
        } else { 0. };
        hover[i] += (target-hover[i])*(1.-(-dt*17.).exp());
        if (target-hover[i]).abs()>0.002 { ui.ctx().request_repaint(); }
        if i>0 {
            p.vline(hit.left(), c.y-19.*s..=c.y+19.*s, Stroke::new(1., Color32::from_white_alpha(64)));
        }
        let t = hover[i];
        if t > 0.001 {
            home_dock::selection(p, hit, tint, t);
        }
        let galley = p.layout_no_wrap(label.to_string(),FontId::proportional((21.*s).round().max(1.)),Color32::WHITE);
        let left = c.x-(galley.size().x+62.*s)*0.5;
        let icon = Rect::from_center_size(Pos2::new(left+23.*s,c.y),Vec2::splat((46.+3.*t)*s));
        let tint = Color32::WHITE.lerp_to_gamma(tint, t);
        p.image(tex.id(),icon,Rect::from_min_max(Pos2::ZERO,Pos2::new(1.,1.)),tint);
        p.galley(Pos2::new(left+62.*s,c.y-galley.size().y*0.5),galley,Color32::WHITE);
    }
    clicked
}

/// Audio player dimensions in design points.
const TRANSPORT_BAND_H: f32 = 140.0;
/// Compact mode's now-playing bar at the top of the cover area.
const COMPACT_BAR_H: f32 = 52.0;
const WAVEFORM_BAR_H: f32 = 70.0;
const WAVEFORM_ROW_H: f32 = WAVEFORM_BAR_H + 15.0;
const BAND_BG: Color32 = Color32::from_gray(13);
const GRID_BG: Color32 = Color32::from_gray(6);

fn active_cover_color(enabled: bool, state: Option<audio::PlayerState>, cover: Option<Color32>) -> Option<Color32> {
    if !enabled { return None; }
    match state {
        Some(audio::PlayerState::Playing | audio::PlayerState::Paused) => cover,
        _ => None,
    }
}

// Custom painters and popup layers share this frame's accent without changing saved colors.
fn set_song_tint(ctx: &egui::Context, tint: Option<Color32>) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("song-tint"), tint));
}

fn song_tint(ctx: &egui::Context) -> Option<Color32> {
    ctx.data(|d| d.get_temp::<Option<Color32>>(egui::Id::unique("song-tint")).flatten())
}

// Keep the waveform accent attached to the displayed art, including during
// staged track changes. The same hue vote powers the Carousel backdrop.
struct PlayingCover {
    texture: egui::TextureHandle,
    accent: Color32,
}

impl PlayingCover {
    fn new(ctx: &egui::Context, image: egui::ColorImage) -> Self {
        Self {
            accent: carousel::oxide::accent(&image),
            texture: shared_tex::load_tex(ctx, "player-cover", image, egui::TextureOptions::LINEAR),
        }
    }
}

/// The waveform and controls lift together as the EQ opens above Albums.
#[allow(clippy::too_many_arguments)]
fn music_view(
    ui: &mut egui::Ui,
    content: Rect,
    alpha: f32,
    player_interactive: bool,
    music_icon: egui::TextureId,
    albums: &mut Vec<library::Album>,
    row: &mut album_row::AlbumRow,
    carousel: &mut carousel::Carousel,
    player: Option<&audio::AudioPlayer>,
    playing_track: Option<&std::path::Path>,
    playing_cover: Option<&PlayingCover>,
    track_color: Option<Color32>,
    playing_loading: bool,
    waveform: &[f32],
    waveform_loading: bool,
    bar: &mut waveform_bar::WaveformBar,
    transport: &mut transport::Transport,
    spectrum: &spectrum_bar::SpectrumBar,
    spec_cfg: &settings::Spectrum,
    car_cfg: &settings::Carousel,
    eq: &mut settings::Equalizer,
    cover_colors: Option<&[Color32]>,
    accent: Color32,
    search: &mut search_pill::SearchPill,
    album_search: &mut search_pill::SearchPill,
    radius: u8,
    s: f32,
    scanning: bool,
    row_reorder_armed: bool,
    card_reorder_armed: bool,
) -> (
    album_row::Action,
    Option<f64>,
    Option<std::path::PathBuf>,
    Option<std::path::PathBuf>,
    Option<url_prompt::Kind>,
    Option<Vec<std::path::PathBuf>>,
    bool,
    bool,
    Rect,
) {
    let eq_t = transport.equalizer_reveal(ui.ctx()).clamp(0., 1.);
    let interactive = player_interactive && !transport.metadata_open && !transport.equalizer_open && eq_t < 0.001;
    let unit = emulation::toolbar::BrowserFooter::unit(content.width(), s);
    let (above_footer, footer) = split_footer(content, emulation::toolbar::BrowserFooter::HEIGHT * unit * (1. - transport.compact_mix()));
    let row_rect = album_row_rect(above_footer, s);
    let list_t = ease_in_out_cubic(ui.ctx().animate_bool_with_time(
        ui.scope_id().with("albumlist-open"),
        transport.album_list_open,
        0.55,
    ));
    let shelf_top = footer.top() - (footer.top() - row_rect.top()) * list_t;
    let slide = row_rect.translate(Vec2::Y * (shelf_top - row_rect.top()));
    // Only the compact overflow strip occupies space below playback.
    let ovf_t = {
        let id = ui.scope_id().with("ovf-drawer");
        let mut t = ui.ctx().data_mut(|d| d.get_temp::<f32>(id)).unwrap_or(0.0);
        let target = if transport.overflow_open { 1.0 } else { 0.0 };
        let dt = ui.ctx().input(|i| i.stable_dt).min(0.1);
        t += (target - t) * (1.0 - (-dt * 8.0).exp());
        if (target - t).abs() < 0.0015 {
            t = target;
        }
        ui.ctx().data_mut(|d| d.insert_temp(id, t));
        if t != target {
            ui.ctx().request_repaint();
        }
        t
    };
    let ovf_top = shelf_top - transport::OVF_H * s * ovf_t;
    // Compact mode: the cover area clears the now-playing top bar.
    let cct = transport.compact_mix();
    let upper_top = content.min.y + COMPACT_BAR_H * s * cct;
    let band_top = (ovf_top - TRANSPORT_BAND_H * s).max(upper_top);
    let wave_top = (band_top - WAVEFORM_ROW_H * s).max(upper_top);
    let band = Rect::from_min_max(
        Pos2::new(content.min.x, band_top),
        Pos2::new(content.max.x, ovf_top),
    );
    let ovf_rect = Rect::from_min_max(
        Pos2::new(content.min.x, ovf_top),
        Pos2::new(content.max.x, shelf_top),
    );
    let wave_row = Rect::from_min_max(
        Pos2::new(content.min.x, wave_top),
        Pos2::new(content.max.x, band_top),
    );
    let menu_band = Rect::from_min_max(Pos2::new(content.min.x, shelf_top), above_footer.max);

    let upper = Rect::from_min_max(
        Pos2::new(content.min.x, upper_top),
        Pos2::new(content.max.x, wave_top),
    );
    // MusicView's row-spanning Border paints the content row with
    // CardGridBackgroundColor in every mode, behind the cover view —
    // from `content.min` so the compact title strip isn't raw window
    // black while `upper` itself is pushed down.
    ui.painter().rect_filled(
        Rect::from_min_max(Pos2::new(content.min.x, content.min.y), upper.max),
        0,
        (if car_cfg.grid_bg == [16; 3] { GRID_BG } else {
            Color32::from_rgb(car_cfg.grid_bg[0], car_cfg.grid_bg[1], car_cfg.grid_bg[2])
        }).gamma_multiply(alpha),
    );
    let cover_mode = match transport.cover_layout {
        1 => carousel::Mode::VerticalGrid,
        2 => carousel::Mode::HorizontalGrid,
        3 => carousel::Mode::TextList,
        _ => carousel::Mode::Carousel,
    };
    carousel.marquee_title = transport.compact();
    carousel.audio_view = true;
    let mut art = car_cfg.clone();
    let height = (upper.height() / s).max(1.);
    let factor = (height / 890.).min(upper.width() / s / 2000.).clamp(0.1, 1.35);
    art.scale *= factor;
    art.vertical_offset = -height * 0.155 + (car_cfg.vertical_offset + 165.) * factor;
    let carousel_action = carousel.ui(
        ui,
        upper,
        upper,
        row,
        playing_track,
        playing_loading,
        &search.text,
        &art,
        cover_mode,
        alpha,
        interactive,
        card_reorder_armed,
        s,
    );

    let painter = ui.painter().clone();
    painter.rect_filled(band, 0.0, BAND_BG.gamma_multiply(alpha));
    if ovf_t > 0.001 {
        painter.rect_filled(ovf_rect, 0.0, BAND_BG.gamma_multiply(alpha));
    }
    painter.rect_filled(wave_row, 0.0, GRID_BG.gamma_multiply(alpha));
    if list_t > 0.001 {
        painter.rect_filled(
            menu_band,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: radius,
                se: radius,
            },
            Color32::BLACK.gamma_multiply(alpha),
        );
    }
    let line = shelf_separator(s, alpha);
    for y in [band.min.y, wave_row.min.y, shelf_top] {
        if y <= content.max.y {
            painter.hline(content.min.x..=content.max.x, y, line);
        }
    }
    if ovf_t > 0.001 {
        painter.hline(content.min.x..=content.max.x, ovf_rect.min.y, line);
    }

    let mut step = transport.ui(ui, band, player, alpha, player_interactive, accent, s);
    // Fallback only: SMTC normally owns the media keys (global, works
    // unfocused/minimized — see `taskbar`); polling as well would fire
    // every press twice. Without SMTC, keys work while focused.
    let mut edit = None;
    if std::mem::take(&mut transport.edit_track) && player_interactive {
        edit = playing_track.map(std::path::Path::to_path_buf).or_else(|| carousel.focused_path(&search.text));
    }
    if !taskbar::smtc_active() && ui.ctx().input(|i| i.viewport().focused.unwrap_or(false)) {
        media_key_events(|k| match k {
            MediaKey::PlayPause => {
                match player {
                    Some(p)
                        if matches!(
                            p.state(),
                            audio::PlayerState::Playing | audio::PlayerState::Paused
                        ) =>
                    {
                        p.toggle()
                    }
                    _ => transport.request_play(),
                }
            }
            MediaKey::Stop => {
                if let Some(p) = player {
                    p.stop();
                }
            }
            MediaKey::Next => step = transport::Step::Next,
            MediaKey::Prev => step = transport::Step::Prev,
        });
    }
    // Ctrl+R cycles the repeat mode (ToggleRepeat).
    if interactive
        && !ui.ctx().text_edit_focused()
        && ui
            .ctx()
            .input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::R))
    {
        transport.repeat.cycle();
    }
    // Compact overflow stays anchored to the bottom of the transport.
    if ovf_t > 0.001 {
        let strip = Rect::from_min_max(
            ovf_rect.min,
            Pos2::new(ovf_rect.max.x, ovf_rect.min.y + transport::OVF_H * s),
        );
        transport.overflow_strip(
            ui,
            strip,
            ovf_rect,
            player,
            alpha,
            player_interactive && !transport.metadata_open && ovf_t > 0.95,
            s,
            &mut album_search.text,
            &mut carousel.shelves,
        );
    }

    // Expanding search pill docked top-right (MusicView's AlbumSearch,
    // Margin 0,15,30,0) — filters the cover view when it exists.
    // In compact mode the bar's time takes the top-right corner, so
    // the pill drops just below the bar's bottom-right edge.
    // A fullscreen or narrow window has no room in the title bar.
    if ui.ctx().input(|i| i.viewport().fullscreen.unwrap_or(false)) || content.width() < 850. * s {
        search.ui(ui, content.right() - 30. * s, content.top() + (26. + 34. * cct) * s,
            "Search tracks", true, false, alpha, interactive, s);
    }
    let full = alpha * (1. - cct);
    if full > 0.001 {
        audio_ui::footer(ui, footer, music_icon, transport, carousel, album_search,
            full, interactive && cct < 0.5, unit, radius);
    }
    let bar_rect = wave_row.shrink2(Vec2::new(16., (WAVEFORM_ROW_H - WAVEFORM_BAR_H) * 0.5) * s);
    let meta_t = ui.ctx().animate_bool_with_time(ui.scope_id().with("trackinfo"), playing_track.is_some(), 0.6);
    if let Some(tp) = playing_track.filter(|_| full > 0.001) {
        let a = full * meta_t;
        let (title, artist, album) = carousel.display_for(tp);
        let area = Rect::from_min_max(band.min + Vec2::new(25., 14.) * s,
            Pos2::new(band.center().x - (transport::CENTER_HALF + 20.) * s, band.bottom() - 14. * s));
        if area.width() > 150. * s {
            let mut tx = area.left();
            if let Some(tex) = playing_cover.map(|cover| &cover.texture) {
                let r = Rect::from_center_size(area.left_center() + Vec2::X * 47. * s, Vec2::splat(94. * s));
                painter.image(tex.id(), r, tag_editor::cover_uv(tex.size_vec2(), r.size()), Color32::WHITE.gamma_multiply(a));
                tx = r.right() + 20. * s;
            }
            let subtitle = if artist.is_empty() { album }
                else if album.is_empty() || album.eq_ignore_ascii_case(&artist) { artist }
                else { format!("{artist}  ·  {album}") };
            let w = area.right() - tx;
            let font = carousel::oxide::bold(&painter, 27. * s);
            let tw = painter.layout_no_wrap(title.clone(), font.clone(), Color32::WHITE).size().x;
            let dt = ui.ctx().input(|i| i.stable_dt).min(0.1);
            let offset = carousel.mini_marquee(&title, tw, w, s, dt).unwrap_or_default();
            let lane = painter.with_clip_rect(area.with_min_x(tx));
            let y = band.center().y - if subtitle.is_empty() { 0. } else { 18. * s };
            crate::emoji::rich_text(&lane, Pos2::new(tx + offset, y), &title, &font, Color32::WHITE.gamma_multiply(a));
            let subfont = FontId::proportional(22. * s);
            crate::emoji::rich_text_top(&lane, Pos2::new(tx, band.center().y + 6. * s),
                &ellipsize(&lane, &subtitle, &subfont, w), &subfont, Color32::from_rgb(180, 203, 222).gamma_multiply(a));
            if interactive && cct < 0.5 && ui.interact(area, ui.scope_id().with("playing-track"), egui::Sense::click())
                .on_hover_text(&title).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                carousel.reveal(tp);
            }
        }
    }
    // Compact mode's now-playing bar: a semi-transparent strip across
    // the top of the cover area — title on the left (ellipsis when it
    // would crowd the time), position/duration on the right.
    if meta_t > 0.001 && cct > 0.001 {
        if let Some(tp) = playing_track {
            let (title, _, _) = carousel.display_for(tp);
            let paint = ui.painter();
            let a = alpha * meta_t * cct;
            let bar = Rect::from_min_max(
                content.min,
                Pos2::new(content.max.x, content.min.y + COMPACT_BAR_H * s),
            );
            let cy = bar.center().y;
            let (position, duration) = player
                .map(|p| (p.position().as_secs_f64(), p.duration().as_secs_f64()))
                .unwrap_or((0.0, 0.0));
            let tfont = FontId::proportional(24.0 * s);
            let time = format!("{} / {}", fmt_time(position), fmt_time(duration));
            let tw = paint
                .layout_no_wrap(time.clone(), tfont.clone(), Color32::WHITE)
                .size()
                .x;
            paint.text(
                Pos2::new(bar.max.x - 14.0 * s, cy),
                Align2::RIGHT_CENTER,
                time,
                tfont,
                Color32::WHITE.gamma_multiply(a),
            );
            let tx = bar.min.x + 14.0 * s;
            let avail = bar.max.x - 14.0 * s - tw - 18.0 * s - tx;
            let nfont = FontId::proportional(26.0 * s);
            crate::emoji::rich_text(
                paint,
                Pos2::new(tx, cy),
                &ellipsize(paint, &title, &nfont, avail),
                &nfont,
                Color32::WHITE.gamma_multiply(a),
            );
        }
    }
    // The analyzer belongs to the carousel layer, including during a crossfade.
    let spec_alpha = alpha * carousel.layout_weight(carousel::Mode::Carousel);
    let spec_h = (spec_cfg.height * s).min(upper.height() * 0.33);
    if spec_cfg.show && spec_alpha > 0.001 && spec_h > 0. {
        let manual = spec_cfg
            .gradient
            .map(|c| Color32::from_rgb(c[0], c[1], c[2]));
        let colors: &[Color32] = if spec_cfg.cover_colors {
            cover_colors.unwrap_or(&manual)
        } else {
            &manual
        };
        let spec_rect =
            Rect::from_min_max(Pos2::new(content.min.x, upper.max.y - spec_h), upper.max);
        spectrum.paint(&painter, spec_rect, spec_cfg, colors, spec_alpha, s);
    }
    let (position, duration) = player
        .map(|p| (p.position().as_secs_f64(), p.duration().as_secs_f64()))
        .unwrap_or((0.0, 0.0));
    let mut seek = bar.ui(
        ui,
        bar_rect,
        waveform,
        track_color,
        position,
        duration,
        waveform_loading,
        alpha,
        player_interactive,
        s,
    );
    if !transport.metadata_open && (transport.equalizer_open || eq_t > 0.001) {
        if player_interactive && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            transport.equalizer_open = false;
        }
        if eq_t > 0.001 && equalizer::overlay(ui, upper, &mut eq.bands, &mut transport.equalizer_open,
            alpha * eq_t, player_interactive && eq_t > 0.8, s) {
            if let Some(p) = player {
                for (i, &db) in eq.bands.iter().enumerate() { p.set_band_gain(i, db); }
            }
        }
    }
    // Playhead ticks need frames even with no input events.
    if matches!(player.map(|p| p.state()), Some(audio::PlayerState::Playing)) {
        ui.ctx().request_repaint();
    }
    // While collapsing, the strip slides down out of the shrinking
    // band (the band itself clips at the window edge). Search filters
    // the shown albums like MusicListView's Filter Albums box.
    let mut filtered: Vec<library::Album>;
    let shown: &mut Vec<library::Album> = if album_search.text.trim().is_empty() {
        albums
    } else {
        let q = album_search.text.trim().to_lowercase();
        filtered = albums
            .iter()
            .filter(|a| a.title.to_lowercase().contains(&q))
            .cloned()
            .collect();
        &mut filtered
    };
    // `shown` can be a filter-clone — the row must not reorder a clone
    // (drag/Shift+arrow drops the move instead of corrupting `albums`
    // at shown-space indices).
    row.filtered = !album_search.text.trim().is_empty();
    let action = if list_t > 0.001 {
        let previous = ui.clip_rect();
        ui.set_clip_rect(previous.intersect(above_footer));
        let action = row.ui(
            ui,
            slide,
            shown,
            alpha * list_t,
            interactive && list_t > 0.999,
            s,
            scanning,
            row_reorder_armed,
        );
        ui.set_clip_rect(previous);
        action
    } else {
        album_row::Action::None
    };
    let mut prompt = None;
    let mut delete: Option<Vec<std::path::PathBuf>> = None;
    let mut clear = false;
    let mut export = false;
    let mut play = match carousel_action {
        carousel::Action::Play(path) => Some(path),
        carousel::Action::Edit(path) => {
            edit = Some(path);
            None
        }
        carousel::Action::AddUrl => {
            prompt = Some(url_prompt::Kind::Url);
            None
        }
        carousel::Action::AddPlaylist => {
            prompt = Some(url_prompt::Kind::Playlist);
            None
        }
        carousel::Action::Delete(paths) => {
            delete = Some(paths);
            None
        }
        carousel::Action::Clear => {
            clear = true;
            None
        }
        carousel::Action::Export => {
            export = true;
            None
        }
        // ROM-mode actions never fire on the music carousel.
        carousel::Action::AddRoms
        | carousel::Action::ScanFolder
        | carousel::Action::ClearCache
        | carousel::Action::Patches(_)
        | carousel::Action::CustomConfig(_)
        | carousel::Action::Download(_)
        | carousel::Action::OpenFolder(_)
        | carousel::Action::Uninstall(_)
        | carousel::Action::ChooseExe(_) => None,
        carousel::Action::Favorite(path) => {
            carousel.toggle_favorite(&path);
            None
        }
        carousel::Action::None => None,
    };
    // Transport prev/next resolve against the loaded album's items
    // (Previous/NextMedia): prev restarts the track once it's past 3s,
    // otherwise walks back one item; next walks forward. RepeatAll
    // wraps at the album edges.
    let wrap = transport.repeat == transport::RepeatMode::All;
    match step {
        transport::Step::Prev => {
            if let Some(cur) = playing_track {
                if player
                    .map(|p| p.position().as_secs_f64() > 3.0)
                    .unwrap_or(false)
                {
                    if seek.is_none() {
                        seek = Some(0.0);
                    }
                } else {
                    play = carousel.step_path(cur, -1, wrap).or(play);
                }
            }
        }
        transport::Step::Next => {
            if let Some(cur) = playing_track {
                play = carousel.step_path(cur, 1, wrap).or(play);
            }
        }
        transport::Step::None => {}
    }
    (action, seek, play, edit, prompt, delete, clear, export, upper)
}

/// Drop an online item's on-disk caches — stream ranges, resolved
/// metadata, and thumbnail bytes all key off the item url, so a
/// deleted item's data would be orphaned otherwise. Shared between
/// the item Delete, Clear Album, and Delete Album paths.
/// Confirmed item deletes — Lacrima's DeletePointedItem: remove from
/// the view and stop playback when a removed item was the current
/// one. Shared by the normal delete flow and the mini prompt.
#[allow(clippy::too_many_arguments)]
fn apply_delete_items(
    paths: Vec<std::path::PathBuf>,
    carousel: &mut carousel::Carousel,
    albums: &mut Vec<library::Album>,
    settings: &mut settings::Settings,
    player: &mut Option<audio::AudioPlayer>,
    playing_track: &mut Option<std::path::PathBuf>,
    playing_cover: &mut Option<PlayingCover>,
    waveform_loading: &mut bool,
    ctx: &egui::Context,
) {
    if let Some(cur) = playing_track.as_ref() {
        if paths.contains(cur) {
            if let Some(p) = player {
                p.stop();
            }
            *playing_track = None;
            *playing_cover = None;
            *waveform_loading = false;
        }
    }
    // A deleted stream item's caches go with it — stream ranges,
    // resolved labels, thumbnails.
    for path in &paths {
        if library::is_url(path) {
            evict_url_caches(&path.to_string_lossy());
        }
    }
    carousel.remove_many(&paths);
    // Persist file-item deletions: the scanner would otherwise re-add
    // them on the next scan (Lacrima serializes the reduced Children
    // list; we carry the removal in Settings.Library.ExcludedTracks).
    if let Some(key) = carousel.album_key().map(|k| k.to_string()) {
        let removed: Vec<String> = paths
            .iter()
            .filter(|p| !library::is_url(p))
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        if !removed.is_empty() {
            settings
                .library
                .excluded_tracks
                .entry(key.clone())
                .or_default()
                .extend(removed);
            settings::save(settings);
        }
        // The tile's count badge = tracks + url items — drop removed
        // file items from `tracks` too (url items update via
        // sync_url_covers in persist).
        if let Some(a) = albums.iter_mut().find(|a| a.dir.to_string_lossy() == key) {
            a.tracks.retain(|t| !paths.contains(t));
        }
    }
    persist_url_items(carousel, albums, settings);
    ctx.request_repaint();
}

/// Confirmed album deletes — Lacrima's DeleteFolder: remove from the
/// list (files stay on disk — the dir is recorded so scans don't
/// resurrect it), stop playback if a child was playing, and clear the
/// cover view if it was loaded. Shared by the normal delete flow and
/// the mini albums list.
#[allow(clippy::too_many_arguments)]
fn apply_delete_albums(
    dirs: Vec<String>,
    albums: &mut Vec<library::Album>,
    album_row: &mut album_row::AlbumRow,
    carousel: &mut carousel::Carousel,
    settings: &mut settings::Settings,
    player: &mut Option<audio::AudioPlayer>,
    playing_track: &mut Option<std::path::PathBuf>,
    playing_cover: &mut Option<PlayingCover>,
    waveform_loading: &mut bool,
) {
    for dir in dirs {
        if let Some(i) = albums.iter().position(|a| a.dir.to_string_lossy() == dir) {
            if carousel.album_key() == Some(dir.as_str()) {
                if let Some(cur) = playing_track.as_ref() {
                    if carousel.index_of(cur).is_some() {
                        if let Some(p) = player {
                            p.stop();
                        }
                        *playing_track = None;
                        *playing_cover = None;
                        *waveform_loading = false;
                    }
                }
                carousel.close();
            }
            albums.remove(i);
            album_row.removed(&dir);
            album_row.deselect_dir(&dir);
            let lib = &mut settings.library;
            // Imported albums aren't scan results — deleting removes
            // the import entry itself rather than recording a scan
            // exclusion.
            if library::is_virtual_dir(std::path::Path::new(&dir)) {
                lib.virtual_albums.retain(|a| a.dir != dir);
            } else if !lib.excluded_albums.contains(&dir) {
                lib.excluded_albums.push(dir.clone());
            }
            // The album's url items are gone with it — their
            // stream/metadata/cover caches too; "Add Files" extras go
            // with the album record.
            if let Some(urls) = lib.url_items.remove(&dir) {
                for u in urls {
                    evict_url_caches(&u);
                }
            }
            lib.album_feeds.remove(&dir);
            lib.added_items.remove(&dir);
            lib.album_order.retain(|d| d != &dir);
            lib.cached_albums.retain(|d| d != &dir);
            lib.album_titles.remove(&dir);
            lib.excluded_tracks.remove(&dir);
        }
    }
    settings::save(settings);
}

fn evict_url_caches(url: &str) {
    audio::stream_cache::delete(url);
    meta_cache::remove(url);
    // Cover caches key per thumbnail url — the item's own resolved
    // thumb went with `remove`; the guessed img.youtube.com
    // candidates each may hold an .img too.
    if let Some(id) = youtube::extract_video_id(url) {
        for cand in youtube::thumbnail_candidates(&id) {
            meta_cache::remove_image(&cand);
        }
    }
}

/// Persist the loaded album's URL items into Settings.Library.UrlItems
/// (Lacrima serializes url children with the album snapshot) and keep
/// the tile's export gating in sync.
fn persist_url_items(
    carousel: &carousel::Carousel,
    albums: &mut Vec<library::Album>,
    settings: &mut settings::Settings,
) {
    let Some(key) = carousel.album_key().map(|k| k.to_string()) else {
        return;
    };
    let urls = carousel.url_items();
    if let Some(a) = albums.iter_mut().find(|a| a.dir.to_string_lossy() == key) {
        // "Add Files" items — non-url children that aren't part of
        // the album's scan — persist separately so reopen restores
        // them (deletions drop out here automatically). `a.added`
        // mirrors them for the tile's count/covers BEFORE the fan
        // rebuild below reads it.
        let scan: std::collections::HashSet<String> = a
            .tracks
            .iter()
            .map(|t| t.to_string_lossy().into_owned())
            .collect();
        let added: Vec<std::path::PathBuf> = carousel
            .file_items()
            .into_iter()
            .filter(|p| !scan.contains(&p.to_string_lossy().into_owned()))
            .collect();
        a.added = added.clone();
        settings.library.added_items.insert(
            key.clone(),
            added
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
        );
        // Rebuilds the tile's fan layers too — mirroring the loaded
        // items' covers (scan/added tag art + resolved web thumbs),
        // so adds/removes/order changes propagate to the tile.
        let covers = carousel.url_covers();
        a.sync_url_covers(covers, urls.len());
    }
    settings.library.url_items.insert(key.clone(), urls);
    // The full item order (files + urls) persists too, so a drag
    // reorder in either shell survives the next folder rescan.
    settings.library.item_order.insert(
        key,
        carousel
            .item_paths()
            .map(|(_, p, _)| p.to_string_lossy().into_owned())
            .collect(),
    );
    settings::save(settings);
}

/// A finished metadata save — refresh the item labels, drop the
/// cached cover so it re-decodes, and re-read the disc art if it's
/// the playing track. Stream items edit the local meta cache —
/// refresh goes through the url-info path and the cover override
/// file. Shared by the normal view's tag editor and the mini shell's
/// compact one.
#[allow(clippy::too_many_arguments)]
fn on_tag_saved(
    saved: &std::path::Path,
    album_row: &mut album_row::AlbumRow,
    carousel: &carousel::Carousel,
    url_info_rx: &mut Vec<InfoReceiver>,
    track_info_rx: &mut Option<std::sync::mpsc::Receiver<Vec<library::TrackInfo>>>,
    playing_track: Option<&std::path::Path>,
    playing_cover: &mut Option<PlayingCover>,
    playing_cover_rx: &mut Option<
        std::sync::mpsc::Receiver<(std::path::PathBuf, Option<egui::ColorImage>)>,
    >,
    palette_pending: &mut Option<PendingPalette>,
    ctx: &egui::Context,
) {
    if library::is_url(saved) {
        let url = saved.to_string_lossy().into_owned();
        // Drop every texture keyed on cover sources this item may
        // use: the override file, the guessed ladder, and the
        // resolved thumb src.
        album_row.invalidate_cover(&library::CoverSrc::File(crate::meta_cache::cover_path(&url)));
        if let Some(src) = library::CoverSrc::web_for(&url) {
            album_row.invalidate_cover(&src);
        }
        if let Some(t) = crate::meta_cache::load(&url).and_then(|m| m.thumb) {
            album_row.invalidate_cover(&library::CoverSrc::Web(vec![t]));
        }
        if let Some((tracks, title)) = carousel.info_refresh_args() {
            *url_info_rx = vec![library::spawn_url_info(tracks, title)];
        }
        // Re-read the now-playing art off the UI thread — without an
        // override this is a remote fetch.
        if playing_track == Some(saved) {
            let src = library::CoverSrc::File(crate::meta_cache::cover_path(&url));
            let src = if crate::meta_cache::cover_path(&url).exists() {
                Some(src)
            } else {
                library::CoverSrc::web_for(&url)
            };
            if let Some(src) = src {
                let (tx, rx) = std::sync::mpsc::channel();
                let t = saved.to_path_buf();
                std::thread::Builder::new()
                    .name("aes-cover-fetch".into())
                    .spawn(move || {
                        let _ = tx.send((t, library::decode_cover(&src)));
                    })
                    .ok();
                *playing_cover_rx = Some(rx);
            }
        }
    } else {
        album_row.invalidate_cover(&library::CoverSrc::Tag(saved.to_path_buf()));
        if let Some((tracks, title)) = carousel.info_refresh_args() {
            *track_info_rx = Some(library::spawn_track_info(tracks, title));
        }
        if playing_track == Some(saved) {
            if let Some(img) = library::decode_cover(&library::CoverSrc::Tag(saved.to_path_buf())) {
                // An armed stage owns this track's art — the refresh
                // joins it and lands at promotion rather than being
                // overwritten by the staged (stale) image.
                if let Some(pp) = palette_pending
                    .as_mut()
                    .filter(|pp| pp.path.as_path() == saved)
                {
                    pp.colors = Some(spectrum_bar::dominant_colors(&img, 3));
                    pp.img = Some(img);
                } else {
                    *playing_cover = Some(PlayingCover::new(ctx, img));
                }
            }
        }
    }
}

/// "m:ss" / "h:mm:ss" (the waveform bar's TimeSpanConverter format).
pub(crate) fn fmt_time(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{sec:02}")
    } else {
        format!("{m}:{sec:02}")
    }
}

/// Longest `text` prefix that fits `max_w` followed by an ellipsis —
/// painter-measured, binary-searched over char boundaries (the
/// compact top bar's title).
pub(crate) fn ellipsize(painter: &egui::Painter, text: &str, font: &FontId, max_w: f32) -> String {
    let measure =
        |s: String| painter.layout_no_wrap(s, font.clone(), Color32::WHITE).size().x;
    if measure(text.to_owned()) <= max_w {
        return text.to_owned();
    }
    let bounds: Vec<usize> = text
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(text.len()))
        .collect();
    let (mut lo, mut hi) = (0usize, bounds.len() - 1);
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if measure(format!("{}…", &text[..bounds[mid]])) <= max_w {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    format!("{}…", &text[..bounds[lo]])
}

/// CubicEaseInOut (Lacrima's transition easing).
fn ease_in_out_cubic(t: f32) -> f32 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

fn placeholder_view(ui: &mut egui::Ui, content: Rect, name: &str, s: f32) {
    ui.painter().text(
        content.center(),
        Align2::CENTER_CENTER,
        name,
        FontId::proportional(60.0 * s),
        Color32::from_gray(170),
    );
}

fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

const SETTINGS_TABS: [&str; 5] = [
    "Interface",
    "Emulation",
    "Updates",
    "Audio",
    "Carousel",
];
/// Hidden while the mini shell is up — the compact player has no
/// emulation surface to configure, and no carousel/grid to lay out.
const EMU_SETTINGS_TAB: usize = 1;
const CAROUSEL_SETTINGS_TAB: usize = 4;

// Keep motion relative to the selected page. On another click, add one
// page to the remaining distance so even a reversal starts where we are.
#[derive(Clone, Copy, Default)]
struct SettingsSlide {
    distance: f32,
    start: f64,
}

impl SettingsSlide {
    fn offset(self, now: f64) -> f32 {
        let t = ((now - self.start) / 0.26).clamp(0., 1.) as f32;
        self.distance * (1. - ease_out_cubic(t))
    }

    fn step(&mut self, now: f64, dir: i32) {
        self.distance = self.offset(now) + dir as f32;
        self.start = now;
    }
}

fn settings_pages(mini: bool) -> &'static [usize] {
    if mini { &[0, 2, 3] } else { &[0, EMU_SETTINGS_TAB, 2, 3, CAROUSEL_SETTINGS_TAB] }
}

// At most two neighbors intersect the viewport, including across the wrap.
fn visible_settings(pages: &[usize], index: usize, offset: f32) -> impl Iterator<Item = (usize, f32)> + '_ {
    let first = (-offset).floor() as i32;
    (first..=first + 1).filter_map(move |i| {
        let x = offset + i as f32;
        let page = (index as i32 + i).rem_euclid(pages.len() as i32) as usize;
        (x.abs() < 1.).then_some((pages[page], x))
    })
}

/// Keep the page IDs stable when Emulation and Carousel are hidden in mini.
fn settings_header(ui: &mut egui::Ui, panel: Rect, s: f32, t: f32, accent: Color32,
                   mini: bool, tab: &mut usize, open: &mut bool) -> (usize, f32) {
    let pages = settings_pages(mini);
    let now = ui.input(|i| i.time);
    let id = ui.scope_id().with(("settings-slide", mini));
    let mut slide = ui.ctx().data(|d| d.get_temp::<SettingsSlide>(id)).unwrap_or_default();
    let mut index = pages.iter().position(|v| *v == *tab).unwrap_or(0);
    let p = ui.painter().clone();
    let center = panel.center_top() + Vec2::Y * 36. * s;
    let ink = Color32::WHITE.gamma_multiply(t);
    let tint = accent.gamma_multiply(t);
    let band = Rect::from_min_size(panel.min, Vec2::new(panel.width(), 72. * s));
    p.rect_filled(band, 0., Color32::from_black_alpha((55. * t) as u8));
    p.hline(panel.x_range(), band.bottom(), Stroke::new(1., tint.gamma_multiply(0.22)));
    let wide = panel.width() >= 710. * s;
    let side = panel.width() >= 1240. * s;
    let shift = if wide { 184. } else { 124. } * s;
    if wide {
        p.text(band.left_center() + Vec2::X * 28. * s, Align2::LEFT_CENTER, "Settings",
            carousel::oxide::bold(&p, 26. * s), ink);
    }
    for dir in [-1, 1, 0] {
        let c = if dir == 0 { band.right_center() - Vec2::X * 40. * s }
            else if side {
                panel.center() + Vec2::X * (panel.width() * 0.5 - 36. * s) * dir as f32
            } else { center + Vec2::X * shift * dir as f32 };
        let rect = Rect::from_center_size(c, Vec2::splat(52. * s));
        let r = ui.interact(rect, ui.scope_id().with(("settings-nav", dir)), Sense::click());
        if r.clicked() {
            if dir == 0 { *open = false; }
            else {
                index = (index as i32 + dir).rem_euclid(pages.len() as i32) as usize;
                slide.step(now, dir);
                ui.ctx().data_mut(|d| d.insert_temp(id, slide));
            }
        }
        let hot = r.hovered() || r.has_focus();
        if r.hovered() { ui.ctx().set_cursor_icon(CursorIcon::PointingHand); }
        p.circle(c, 21. * s, tint.gamma_multiply(if hot { 0.18 } else { 0.045 }),
            Stroke::new(1., tint.gamma_multiply(if hot { 0.95 } else { 0.23 })));
        let edge = Stroke::new((2.3 * s).max(1.), if hot { ink } else { tint });
        if dir == 0 {
            for dx in [-7., 7.] {
                let v = Vec2::new(dx, 7.) * s;
                p.line_segment([c - v, c + v], edge);
            }
        } else {
            let dx = dir as f32 * 4.5;
            p.add(Shape::line(vec![c + Vec2::new(-dx, -9.) * s, c + Vec2::X * dx * s,
                c + Vec2::new(-dx, 9.) * s], edge));
        }
    }
    *tab = pages[index];
    let offset = slide.offset(now);
    if offset != 0. { ui.ctx().request_repaint(); }
    let mut weights = [0.; SETTINGS_TABS.len()];
    let title = p.with_clip_rect(Rect::from_center_size(center, Vec2::new(2. * (shift - 28. * s), band.height())));
    for (page, x) in visible_settings(pages, index, offset) {
        let weight = 1. - x.abs();
        weights[page] = weight;
        title.text(center + Vec2::new(x * 200., -6.) * s, Align2::CENTER_CENTER, SETTINGS_TABS[page],
            carousel::oxide::bold(&p, 27. * s), ink.gamma_multiply(weight));
    }
    for (i, &page) in pages.iter().enumerate() {
        let x = i as f32 - (pages.len() - 1) as f32 * 0.5;
        let dot = center + Vec2::new(x * 21., 19.) * s;
        let weight = weights[page];
        p.rect_filled(Rect::from_center_size(dot, Vec2::new(6. + 11. * weight, 6.) * s),
            3. * s, ink.gamma_multiply(0.36).lerp_to_gamma(tint, weight));
    }
    (index, offset)
}

fn settings_accent(song: Option<Color32>) -> Color32 {
    song.unwrap_or(Color32::from_gray(210))
}

fn settings_backdrop(p: &egui::Painter, panel: Rect, song: Option<Color32>) {
    let p = p.with_clip_rect(panel);
    emulation::ice_surface(&p, panel, 244);
    if let Some(color) = song {
        p.rect_filled(panel, 0., color.gamma_multiply(0.055));
    }
}

/// Leave space for the page arrows only when both columns can still fit.
fn settings_frame(panel: Rect, s: f32) -> Rect {
    let gutter = if panel.width() >= 1240. * s { 72. } else { 14. };
    panel.shrink2(Vec2::new(gutter * s, 0.))
}

fn settings_columns(area: Rect, s: f32, fraction: f32, min_left: f32, min_right: f32) -> (Rect, Option<Rect>) {
    let gap = 20. * s;
    let width = area.width() - gap;
    if width < (min_left + min_right) * s { return (area, None); }
    let cut = area.left() + (width * fraction).clamp(min_left * s, (width - min_right * s).max(min_left * s));
    (Rect::from_min_max(area.min, Pos2::new(cut, area.bottom())),
     Some(Rect::from_min_max(Pos2::new(cut + gap, area.top()), area.max)))
}

fn settings_glass(ui: &egui::Ui, rect: Rect, s: f32, t: f32) {
    if !rect.is_positive() { return; }
    let accent = ui.visuals().selection.stroke.color;
    let p = ui.painter();
    let r = 18. * s;
    p.rect_filled(rect.translate(Vec2::Y * 5. * s), r, Color32::from_black_alpha((38. * t) as u8));
    p.rect_filled(rect, r, home_dock::PANEL.gamma_multiply(t));
    carousel::oxide::sheen(p, rect, r, Color32::from_white_alpha(12).gamma_multiply(t), Color32::TRANSPARENT);
    p.rect_stroke(rect, r, Stroke::new(s.max(1.), accent.gamma_multiply(0.20 * t)), StrokeKind::Inside);
}

fn settings_scroll(ui: &mut egui::Ui, rect: Rect, id: &str, content: impl FnOnce(&mut egui::Ui)) {
    if !rect.is_positive() { return; }
    let mut child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(rect));
    child.shrink_clip_rect(rect);
    egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false])
        .animated(false).show(&mut child, content);
}

fn settings_overlay(
    ui: &mut egui::Ui,
    content: Rect,
    t: f32,
    song: Option<Color32>,
    tab: &mut usize,
    open: &mut bool,
    settings: &mut settings::Settings,
    transport: &mut transport::Transport,
    emu: &mut emulation::EmuView,
    upd: &mut AppUpd,
    toy_names: &[String],
    scale: f32,
    auto_percent: f32,
    song_palette: Option<&[Color32]>,
) -> Option<ShaderPreview> {
    if !content.is_positive() { return None; }
    let panel = content;
    let mini = settings.window.mini;
    let scale = scale.min(panel.width() / 568.).min(panel.height() / 380.);
    let accent = song.unwrap_or(carousel::oxide::ICE);
    let painter = ui.painter().with_clip_rect(panel);
    ui.interact(panel, ui.scope_id().with("settings-panel"), Sense::click());
    let mut glass = painter.clone();
    glass.multiply_opacity(t);
    settings_backdrop(&glass, panel, song);
    let (index, offset) = settings_header(ui, panel, scale, t, accent, mini, tab, open);
    let pad = 24. * scale;
    let viewport = settings_frame(panel, scale);
    let mut preview = None;
    for (page, x) in visible_settings(settings_pages(mini), index, offset) {
        let frame = viewport.translate(Vec2::X * x * (viewport.width() + pad));
        let mut body = ui.new_child(UiBuilder::new().id_salt(("settings-body", page)).max_rect(frame));
        body.visuals_mut().selection.stroke.color = accent;
        body.shrink_clip_rect(viewport.expand(8. * scale));
        if offset != 0. {
            // Moving controls must never catch a second click on an arrow.
            body.disable();
            body.set_opacity(1.);
        }
        let ui = &mut body;
        match page {
            0 => preview = ui_tab_effects(ui, frame, t, settings, toy_names, scale, auto_percent),
            1 => emulation::settings_tab(ui, frame, t, emu, &mut settings.emulation, scale),
            2 => ui_tab_updates(ui, frame, t, upd, settings, scale),
            3 => ui_tab_audio(ui, frame, t, settings, scale, song_palette),
            _ => {
                let (controls, preview) = settings_columns(frame, scale, 0.39, 500., 425.);
                settings_glass(ui, controls.shrink2(Vec2::new(0., 88. * scale)), scale, t);
                let area = preview.map(|r| {
                    let r = r.shrink2(Vec2::new(0., 88. * scale));
                    let at = r.center_top() + Vec2::Y * 20. * scale;
                    ui.painter().text(at, Align2::CENTER_CENTER, "Live preview",
                        FontId::proportional(19. * scale), Color32::from_gray(215).gamma_multiply(t));
                    Rect::from_min_max(r.min + Vec2::Y * 48. * scale, r.max)
                });
                ui_tab_carousel(ui, controls, t, settings, transport, emu, scale, area);
            }
        }
    }

    // Footer row (Margin 15,8,12,6, top border): separator above the
    // version block pinned right, "Open AES Directory" button left.
    painter.line_segment(
        [
            Pos2::new(panel.min.x + pad, panel.max.y - 70.0 * scale),
            Pos2::new(panel.max.x - pad, panel.max.y - 70.0 * scale),
        ],
        Stroke::new(1.0, accent.gamma_multiply(0.21 * t)),
    );

    // "Open AES Directory" — reveals the app's data root in the OS
    // file manager (settings, caches, tools, shaders all live there).
    let btn_rect = Rect::from_min_size(
        Pos2::new(panel.min.x + pad, panel.max.y - 60.0 * scale),
        Vec2::new(320.0 * scale, 48.0 * scale),
    );
    let btn = ui.interact(btn_rect, ui.scope_id().with("open-aes-dir"), Sense::click());
    let hot = btn.hovered();
    painter.rect_filled(
        btn_rect,
        CornerRadius::same((10.0 * scale).round() as u8),
        if hot { Color32::from_gray(28).lerp_to_gamma(accent, 0.15) } else { Color32::from_gray(23) }.gamma_multiply(t),
    );
    painter.rect_stroke(
        btn_rect,
        CornerRadius::same((10.0 * scale).round() as u8),
        Stroke::new(
            1.0,
            if hot { accent } else { Color32::from_gray(75) }.gamma_multiply(t),
        ),
        StrokeKind::Inside,
    );
    painter.text(
        btn_rect.center(),
        Align2::CENTER_CENTER,
        "Open AES Directory",
        FontId::proportional(20.0 * scale),
        Color32::from_gray(if hot { 235 } else { 200 }).gamma_multiply(t),
    );
    if hot {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if btn.clicked() {
        if let Some(dir) = settings::data_root() {
            let _ = if cfg!(windows) {
                std::process::Command::new("explorer").arg(&dir).spawn()
            } else if cfg!(target_os = "macos") {
                std::process::Command::new("open").arg(&dir).spawn()
            } else {
                std::process::Command::new("xdg-open").arg(&dir).spawn()
            };
        }
    }

    painter.text(
        Pos2::new(panel.max.x - 24.0 * scale, panel.max.y - 46.0 * scale),
        Align2::RIGHT_CENTER,
        "CURRENT VERSION",
        FontId::proportional(12.0 * scale),
        Color32::from_gray(170).gamma_multiply(t),
    );
    painter.text(
        Pos2::new(panel.max.x - 24.0 * scale, panel.max.y - 26.0 * scale),
        Align2::RIGHT_CENTER,
        updater::current_version(),
        FontId::proportional(16.0 * scale),
        Color32::from_gray(200).gamma_multiply(t),
    );
    preview
}

/// Interface page: UI size and reset, the
/// "Effects" and "ShaderToy" sections, then the port-only "Albums"
/// section (strip title-bar visibility).
/// Two independent glass surfaces when there is room. Narrow windows keep
/// both groups in a single scroll flow so the second group stays reachable.
#[derive(Clone, Copy, PartialEq)]
enum SettingsPane { Left, Right, Stacked }

fn settings_pair(ui: &mut egui::Ui, panel: Rect, s: f32, t: f32, fraction: f32,
                 mut rows: impl FnMut(&mut egui::Ui, SettingsPane)) {
    let area = panel.shrink2(Vec2::new(0., 88. * s));
    let (a, b) = settings_columns(area, s, fraction, 530., 530.);
    let mut draw = |rect, id, pane| {
        settings_glass(ui, rect, s, t);
        settings_scroll(ui, rect, id, |ui| rows(ui, pane));
    };
    draw(a, "preferences", if b.is_some() { SettingsPane::Left } else { SettingsPane::Stacked });
    if let Some(b) = b { draw(b, "details", SettingsPane::Right); }
}

/// The settings scroll area owns the clip. Paint after its dropdown releases
/// the shader-name borrow, with the same renderer, artwork and widget positions.
struct ShaderPreview {
    rect: Rect,
    clip: Rect,
}

impl ShaderPreview {
    #[allow(clippy::too_many_arguments)]
    fn paint(self, ui: &mut egui::Ui, frame: Rect, scale: f32, fade: f32,
             toy: Option<&mut shadertoy::Shadertoy>, mirror: bool, effects: &settings::Effects,
             icons: &icons::MenuIcons, clock: &widgets::ClockWidget, deck: &mut widgets::PlayerWidget,
             cover: Option<&egui::TextureHandle>, position: f64, duration: f64, track: Option<(Rect, &str)>) {
        let rect = self.rect;
        let map = egui::emath::RectTransform::from_to(frame, rect);
        let mut sample = ui.new_child(UiBuilder::new().id_salt("home-preview").max_rect(rect));
        sample.shrink_clip_rect(self.clip.intersect(rect));
        sample.set_opacity(fade);
        let p = sample.painter().clone();
        p.rect_filled(rect, 0., Color32::BLACK);
        let deck_rect = map.transform_rect(deck.rect);
        let disc = (deck.visible && deck_rect.is_positive()).then(|| widgets::disc_layout(deck_rect));
        let message = if let Some(toy) = toy {
            if !toy.selection_failed() || toy.current() != effects.shadertoy {
                ui.ctx().request_repaint();
            }
            if toy.current() != effects.shadertoy {
                toy.select(&effects.shadertoy);
                // An already queued home pass still belongs to the old selection.
                if mirror { return; }
            }
            if toy.selection_failed() {
                Some("Unable to load this shader")
            } else if toy.preview(&p, rect, mirror, fade, effects.song_tint, disc) {
                None
            } else {
                Some("Preparing shader…")
            }
        } else {
            Some("Shader preview unavailable")
        };
        if let Some(text) = message {
            p.text(rect.center(), Align2::CENTER_CENTER, text,
                FontId::proportional((rect.height() * 0.055).clamp(11., 20.)), Color32::LIGHT_GRAY);
        } else {
            let k = rect.width() / frame.width();
            main_menu(&mut sample, icons, &mut [0.; 4], false, scale * k, song_tint(ui.ctx()));
            clock.preview(&p, map.transform_rect(clock.rect));
            deck.preview(&p, deck_rect, cover, position, duration);
            if let Some((info, title)) = track {
                let info = map.transform_rect(info);
                let font = carousel::oxide::bold(&p, (info.height() * 0.18).max(1.));
                p.text(info.center(), Align2::CENTER_CENTER, ellipsize(&p, title, &font, info.width()), font, Color32::WHITE);
            }
            if !effects.show_shadertoy {
                let label = "Preview only";
                let font = FontId::proportional((rect.height() * 0.05).clamp(11., 17.));
                let at = rect.right_top() + Vec2::new(-10., 8.);
                let galley = p.layout_no_wrap(label.into(), font, Color32::WHITE);
                let box_rect = Align2::RIGHT_TOP.anchor_size(at, galley.size());
                p.rect_filled(box_rect.expand(4.), 4., Color32::from_black_alpha(190));
                p.galley(box_rect.min, galley, Color32::WHITE);
            }
        }
        p.rect_stroke(rect, 0., Stroke::new(1., carousel::oxide::highlight(p.ctx()).gamma_multiply(0.42)), StrokeKind::Inside);
    }
}

fn ui_tab_effects(
    ui: &mut egui::Ui,
    panel: Rect,
    t: f32,
    settings: &mut settings::Settings,
    toy_names: &[String],
    s: f32,
    auto_percent: f32,
) -> Option<ShaderPreview> {
    let mut preview = None;
    settings_pair(ui, panel, s, t, 0.49, |ui, pane| {
        preview = effects_rows(ui, t, settings, toy_names, s, auto_percent, pane);
    });
    preview
}

fn effects_rows(
    ui: &mut egui::Ui, t: f32, settings: &mut settings::Settings,
    toy_names: &[String], s: f32, auto_percent: f32, pane: SettingsPane,
) -> Option<ShaderPreview> {
    let mut preview = None;
    let painter = ui.painter().clone();
    let panel = ui.max_rect();
    let x = panel.min.x + 30.0 * s;
    let right = panel.max.x - 30.0 * s;
    let mut y = panel.min.y + 17.0 * s;
    let label = FontId::proportional(20.0 * s);
    let text = |painter: &egui::Painter, y: f32, s: &str| {
        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_TOP,
            s,
            label.clone(),
            Color32::from_gray(225).gamma_multiply(t),
        );
    };

    let label_row = |ui: &mut egui::Ui, y: f32, name: &str, on: &mut bool, salt: &str| {
        let w = painter
            .layout_no_wrap(name.to_owned(), label.clone(), Color32::WHITE)
            .rect
            .width();
        text(&painter, y, name);
        let sw = Rect::from_min_size(
            Pos2::new(if pane == SettingsPane::Stacked { x + w + 8. * s } else { right - 44. * s }, y - 2.0 * s),
            Vec2::new(44.0 * s, 22.0 * s),
        );
        toggle_switch(ui, sw, salt, on, t);
    };
    if pane != SettingsPane::Right {
        let reset = Rect::from_min_size(Pos2::new(right - 150. * s, y), Vec2::new(150., 34.) * s);
        let response = ui.interact(reset, ui.scope_id().with("reset-ui-scale"), Sense::click());
        if response.clicked() {
            settings.ui.scale_percent = None;
            ui.ctx().request_repaint();
        }
        let accent = ui.visuals().selection.stroke.color;
        let active = settings.ui.scale_percent.is_some();
        let ink = if active { accent } else { Color32::from_gray(172) };
        let hot = response.hovered() || response.has_focus();
        if response.hovered() { ui.ctx().set_cursor_icon(CursorIcon::PointingHand); }
        painter.rect_filled(reset, 9. * s, ink.gamma_multiply(if hot { 0.18 } else { 0.07 } * t));
        painter.rect_stroke(reset, 9. * s, Stroke::new(1., ink.gamma_multiply(if hot { t } else { 0.5 * t })), StrokeKind::Inside);
        painter.text(reset.center(), Align2::CENTER_CENTER, "Reset to Auto",
            FontId::proportional(19. * s), ink.gamma_multiply(t));
        painter.text(Pos2::new(x, y), Align2::LEFT_TOP, "UI size",
            FontId::proportional(30. * s), Color32::WHITE.gamma_multiply(t));
        y += 46. * s;
        let mut percent = settings.ui.scale_percent.unwrap_or(auto_percent);
        let width = (right - x - 150. * s).max(48. * s);
        let scale_track = Rect::from_min_size(Pos2::new(x, y + 6. * s), Vec2::new(width, 16. * s));
        if pill_slider(ui, scale_track, "ui-scale", &mut percent, MIN_UI_PERCENT, 100., 1., t, None) {
            settings.ui.scale_percent = Some(percent);
            ui.ctx().request_repaint();
        }
        let readout = if settings.ui.scale_percent.is_none() {
            format!("Auto · {percent:.0}%")
        } else {
            format!("{percent:.0}%")
        };
        painter.text(Pos2::new(scale_track.max.x + 12. * s, scale_track.center().y),
            Align2::LEFT_CENTER, readout, label.clone(), Color32::from_gray(225).gamma_multiply(t));
        y += 43. * s;

        // "Mini buttons" — the mini shell's media-controls scale on top
        // of its bar-height sizing; only relevant (and only shown) while
        // the mini shell is active. The 1.5 ceiling keeps the play button
        // inside the bar: PLAY_BTN x CTRL_K x 1.5 = 82.5% of its height;
        // 0.7 is the "slightly smaller than tuned" floor.
        if settings.window.mini {
            text(&painter, y, "Mini buttons");
            y += 30.0 * s;
            let btn_track = Rect::from_min_size(Pos2::new(x, y), Vec2::new(260.0 * s, 16.0 * s));
            let mut bs = settings.ui.mini_btn_scale;
            if pill_slider(
                ui,
                btn_track,
                "mini-btn-scale",
                &mut bs,
                0.7,
                1.5,
                0.01,
                t,
                None,
            ) {
                settings.ui.mini_btn_scale = bs;
            }
            painter.text(
                Pos2::new(btn_track.max.x + 8.0 * s, btn_track.center().y),
                Align2::LEFT_CENTER,
                format!("{:.2}X", settings.ui.mini_btn_scale),
                label.clone(),
                Color32::from_gray(225).gamma_multiply(t),
            );
            y += 43.0 * s;
        }

        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_TOP,
            "Appearance",
            FontId::proportional(30.0 * s),
            Color32::WHITE.gamma_multiply(t),
        );
        y += 46.0 * s;
        painter.line_segment(
            [Pos2::new(x, y), Pos2::new(right, y)],
            Stroke::new(1.0, Color32::from_gray(55).gamma_multiply(t)),
        );
        y += 15.0 * s;

        label_row(
            ui,
            y,
            "Show Edge Border",
            &mut settings.effects.show_edge_border,
            "edge-border-toggle",
        );
        y += 40.0 * s;
        label_row(
            ui,
            y,
            "Animate title",
            &mut settings.effects.animate_title,
            "animate-title-toggle",
        );
        y += 40.0 * s;
        label_row(ui, y, "Song tint", &mut settings.effects.song_tint, "song-tint-toggle");
        y += 40.0 * s;
        label_row(ui, y, "Custom cursor", &mut settings.ui.custom_cursor, "custom-cursor-toggle");
        icons::set_custom_cursor(ui.ctx(), settings.ui.custom_cursor);
        #[cfg(windows)]
        {
            y += 40.0 * s;
            // Keep the existing preference so paired and standalone users retain their choice.
            label_row(ui, y, "Minimize to tray", &mut settings.emulation.remote_to_tray, "minimize-to-tray-toggle");
        }
        y += 46.0 * s;

        // "Albums" section — port-only (Lacrima's UI tab has no album
        // options): the strip's title-bar visibility toggle.
        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_TOP,
            "Albums",
            FontId::proportional(30.0 * s),
            Color32::WHITE.gamma_multiply(t),
        );
        y += 46.0 * s;
        painter.line_segment(
            [Pos2::new(x, y), Pos2::new(right, y)],
            Stroke::new(1.0, Color32::from_gray(55).gamma_multiply(t)),
        );
        y += 15.0 * s;
        label_row(
            ui,
            y,
            "Album title bar",
            &mut settings.effects.show_album_title_bar,
            "album-title-bar-toggle",
        );
        y += 40.0 * s;

        // "Progress" section — port-only: the grab-knob affordance on
        // the pill progress bars (carousel + mini seek/volume).
        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_TOP,
            "Progress",
            FontId::proportional(30.0 * s),
            Color32::WHITE.gamma_multiply(t),
        );
        y += 46.0 * s;
        painter.line_segment(
            [Pos2::new(x, y), Pos2::new(right, y)],
            Stroke::new(1.0, Color32::from_gray(55).gamma_multiply(t)),
        );
        y += 15.0 * s;
        label_row(
            ui,
            y,
            "Show knob",
            &mut settings.ui.progress_knob,
            "progress-knob-toggle",
        );
        y += 46. * s;
    }
    if pane != SettingsPane::Left {
        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_TOP,
            "Effects",
            FontId::proportional(30.0 * s),
            Color32::WHITE.gamma_multiply(t),
        );
        y += 46.0 * s;
        painter.line_segment(
            [Pos2::new(x, y), Pos2::new(right, y)],
            Stroke::new(1.0, Color32::from_gray(55).gamma_multiply(t)),
        );
        y += 15.0 * s;

        label_row(
            ui,
            y,
            "Show Lacrima",
            &mut settings.effects.show_lacrima,
            "lacrima-toggle",
        );
        y += 40.0 * s;
        label_row(
            ui,
            y,
            "Lacrima cover color",
            &mut settings.effects.lacrima_cover_color,
            "lacrima-cover-toggle",
        );
        y += 40.0 * s;

        // Lacrima count: pill slider + "N / 60000" readout.
        text(&painter, y, "Lacrima count");
        y += 30.0 * s;
        let track = Rect::from_min_size(Pos2::new(x, y), Vec2::new(right - x - 144. * s, 16.0 * s));
        let mut count = settings.effects.lacrima_count as f32;
        if pill_slider(
            ui,
            track,
            "lacrima-count",
            &mut count,
            particles::MIN_COUNT as f32,
            particles::MAX_COUNT as f32,
            1.0,
            t,
            None,
        ) {
            settings.effects.lacrima_count = count as u32;
        }
        painter.text(
            Pos2::new(track.max.x + 8.0 * s, track.center().y),
            Align2::LEFT_CENTER,
            format!(
                "{} / {}",
                settings.effects.lacrima_count,
                particles::MAX_COUNT
            ),
            label.clone(),
            Color32::from_gray(225).gamma_multiply(t),
        );
        y += 43.0 * s;
        // "ShaderToy" section — Show toggle + "Current" ComboBox listing
        // every compiled shader (SettingsOverlay.axaml's ShaderToy block).
        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_TOP,
            "ShaderToy",
            FontId::proportional(30.0 * s),
            Color32::WHITE.gamma_multiply(t),
        );
        y += 46.0 * s;
        painter.line_segment(
            [Pos2::new(x, y), Pos2::new(right, y)],
            Stroke::new(1.0, Color32::from_gray(55).gamma_multiply(t)),
        );
        y += 15.0 * s;
        label_row(
            ui,
            y,
            "Show ShaderToy",
            &mut settings.effects.show_shadertoy,
            "shadertoy-toggle",
        );
        y += 45.0 * s;

        text(&painter, y, "Current");
        let w = painter
            .layout_no_wrap("Current".to_owned(), label.clone(), Color32::WHITE)
            .rect
            .width();
        let combo_rect = Rect::from_min_size(
            Pos2::new(x + w + 10.0 * s, y - 4.0 * s),
            Vec2::new(right - x - w - 10. * s, 30.0 * s),
        );
        let mut cui = ui.new_child(
            UiBuilder::new()
                .max_rect(combo_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        cui.set_opacity(t);
        let current = settings.effects.shadertoy.clone();
        emulation::settings_combo(&mut cui, combo_rect, s, "shadertoy-pick", &current, |ui| {
            for name in toy_names {
                ui.selectable_value(&mut settings.effects.shadertoy, name.clone(), name.as_str());
            }
        });
        y += 45. * s;
        let screen = ui.ctx().content_rect();
        let aspect = screen.aspect_ratio().max(0.1);
        let height = ((right - x) / aspect).min(390. * s)
            .min((ui.clip_rect().height() - (y - panel.top()) - 25. * s).max(190. * s));
        let rect = Rect::from_center_size(Pos2::new((x + right) * 0.5, y + height * 0.5),
            Vec2::new(height * aspect, height));
        if rect.is_positive() && ui.is_rect_visible(rect) {
            preview = Some(ShaderPreview { rect, clip: ui.clip_rect() });
        }
        y += height + 12. * s;
    }
    ui.set_min_height(y + 12. * s - panel.top());
    preview
}

/// Audio tab content: Lacrima's "Spectrum" section — height/width/
/// spacing sliders, show + cover-colors toggles, and the five gradient
/// color swatches — then the "ReplayGain / Normalization" and
/// "Playback Options" sections (SettingsOverlay.axaml's Audio tab).
fn ui_tab_audio(ui: &mut egui::Ui, panel: Rect, t: f32, settings: &mut settings::Settings, s: f32,
                song_palette: Option<&[Color32]>) {
    let area = panel.shrink2(Vec2::new(0., 88. * s));
    let (left, right) = settings_columns(area, s, 0.46, 530., 540.);
    settings_glass(ui, left, s, t);
    let h = (left.height() * if right.is_some() { 0.26 } else { 0.17 }).min(192. * s);
    let sample = Rect::from_min_size(left.min + Vec2::new(24., 14.) * s,
        Vec2::new(left.width() - 48. * s, h));
    let controls = Rect::from_min_max(Pos2::new(left.left(), sample.bottom() + 4. * s), left.max);
    settings_scroll(ui, controls, "spectrum", |ui| {
        audio_rows(ui, settings, s, t, if right.is_some() { SettingsPane::Left } else { SettingsPane::Stacked });
    });
    if let Some(right) = right {
        settings_glass(ui, right, s, t);
        settings_scroll(ui, right, "playback", |ui| audio_rows(ui, settings, s, t, SettingsPane::Right));
    }
    let spec = &settings.spectrum;
    let label = FontId::proportional(20. * s);
    let preview = ui.painter().with_clip_rect(sample);
    preview.rect_filled(sample, 9. * s, Color32::from_black_alpha((125. * t) as u8));
    if spec.show {
        spectrum_bar::SpectrumBar::settings_preview(&preview, sample.shrink(5. * s), spec, song_palette, t);
    } else {
        preview.text(sample.center(), Align2::CENTER_CENTER, "Spectrum off", label,
            Color32::from_gray(180).gamma_multiply(t));
    }

}

fn audio_rows(ui: &mut egui::Ui, settings: &mut settings::Settings, s: f32, t: f32, pane: SettingsPane) {
    let panel = ui.max_rect();
    let body = ui.clip_rect();
    let mut cui = ui.new_child(UiBuilder::new().max_rect(panel));
    let painter = cui.painter().clone();
    let x = panel.min.x + 30. * s;
    let mut y = panel.top() + 20. * s;
    let label = FontId::proportional(20. * s);
    if pane != SettingsPane::Right {
        let spec = &mut settings.spectrum;

        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_TOP,
            "Spectrum",
            FontId::proportional(30.0 * s),
            Color32::WHITE.gamma_multiply(t),
        );
        y += 56.0 * s;

        // Slider rows (Lacrima's 3-row grid): label, 300px PillProgressSlider,
        // value readout.
        let slider_row = |ui: &mut egui::Ui,
                          y: f32,
                          name: &str,
                          value: &mut f32,
                          min: f32,
                          max: f32,
                          step: f32,
                          decimals: usize| {
            painter.text(
                Pos2::new(x, y),
                Align2::LEFT_CENTER,
                name,
                label.clone(),
                Color32::from_gray(225).gamma_multiply(t),
            );
            let track = Rect::from_min_size(
                Pos2::new(x + 130.0 * s, y - 8.0 * s),
                Vec2::new((panel.width() - 230. * s).max(48. * s), 16.0 * s),
            );
            pill_slider(
                ui,
                track,
                &format!("spec-{name}"),
                value,
                min,
                max,
                step,
                t,
                None,
            );
            let text = match decimals {
                0 => format!("{value:.0}"),
                _ => {
                    let v = format!("{value:.2}");
                    v.trim_end_matches('0').trim_end_matches('.').to_owned()
                }
            };
            painter.text(
                Pos2::new(track.max.x + 10.0 * s, y),
                Align2::LEFT_CENTER,
                text,
                label.clone(),
                Color32::from_gray(225).gamma_multiply(t),
            );
        };
        slider_row(
            &mut cui,
            y,
            "Height",
            &mut spec.height,
            50.0,
            1000.0,
            1.0,
            0,
        );
        y += 44.0 * s;
        slider_row(
            &mut cui,
            y,
            "Bar Width",
            &mut spec.bar_width,
            1.0,
            100.0,
            1.0,
            2,
        );
        y += 44.0 * s;
        slider_row(
            &mut cui,
            y,
            "Bar Spacing",
            &mut spec.bar_spacing,
            0.0,
            100.0,
            1.0,
            2,
        );
        y += 44.0 * s;

        // Toggle rows, same styling as the Effects tab.
        let toggle_row = |ui: &mut egui::Ui, y: f32, name: &str, on: &mut bool, salt: &str| {
            painter.text(
                Pos2::new(x, y),
                Align2::LEFT_CENTER,
                name,
                label.clone(),
                Color32::from_gray(225).gamma_multiply(t),
            );
            let w = painter
                .layout_no_wrap(name.to_owned(), label.clone(), Color32::WHITE)
                .rect
                .width();
            let sw = Rect::from_min_size(
                Pos2::new(x + w + 8.0 * s, y - 11.0 * s),
                Vec2::new(44.0 * s, 22.0 * s),
            );
            toggle_switch(ui, sw, salt, on, t);
        };
        toggle_row(&mut cui, y, "Show Spectrum", &mut spec.show, "spec-show");
        y += 40.0 * s;
        toggle_row(
            &mut cui,
            y,
            "Use Cover Colors",
            &mut spec.cover_colors,
            "spec-cover",
        );
        y += 48.0 * s;

        // Gradient swatches: 80x40 ColorPicker equivalents in a wrap row.
        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_CENTER,
            "Spectrum Gradient",
            label.clone(),
            Color32::from_gray(225).gamma_multiply(t),
        );
        y += 32.0 * s;
        for (i, rgb) in spec.gradient.iter_mut().enumerate() {
            let rect = Rect::from_min_size(
                Pos2::new(x + i as f32 * 90.0 * s, y),
                Vec2::new(80.0 * s, 40.0 * s),
            );
            let mut c = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
            cui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
                ui.centered_and_justified(|ui| {
                    if ui.color_edit_button_srgba(&mut c).changed() {
                        *rgb = [c.r(), c.g(), c.b()];
                    }
                });
            });
        }
        y += 40.0 * s + 56.0 * s;

        // Volume knob accent — same ColorPicker swatch as the gradient
        // stops, bound to Audio.VolumeKnobColor.
        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_CENTER,
            "Volume Knob",
            label.clone(),
            Color32::from_gray(225).gamma_multiply(t),
        );
        {
            let rect = Rect::from_min_size(
                Pos2::new(x + 130.0 * s, y - 20.0 * s),
                Vec2::new(80.0 * s, 40.0 * s),
            );
            let rgb = &mut settings.audio.volume_knob_color;
            let mut c = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
            cui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
                ui.centered_and_justified(|ui| {
                    if ui.color_edit_button_srgba(&mut c).changed() {
                        *rgb = [c.r(), c.g(), c.b()];
                    }
                });
            });
        }
        y += 56.0 * s;

    }
    if pane != SettingsPane::Left {
        // ---- "ReplayGain / Normalization" (SettingsOverlay.axaml) ------
        let audio = &mut settings.audio;
        let sub = FontId::proportional(27.0 * s);
        let cb_font = 16.0; // checkbox labels (Lacrima's FontSize 16 rows)
        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_TOP,
            "ReplayGain / Normalization",
            sub.clone(),
            Color32::from_gray(235).gamma_multiply(t),
        );
        y += 52.0 * s;

        check_box(
            &mut cui,
            x,
            y,
            "Smooth volume changing",
            cb_font,
            &mut audio.smooth_volume_change,
            t,
            s,
            "audio-smooth",
        );
        y += 38.0 * s;
        check_box(
            &mut cui,
            x,
            y,
            "Logarithmic volume control",
            cb_font,
            &mut audio.logarithmic_volume_control,
            t,
            s,
            "audio-logvol",
        );
        y += 38.0 * s;
        check_box(
            &mut cui,
            x,
            y,
            "Loudness compensated volume control",
            cb_font,
            &mut audio.loudness_compensated_volume,
            t,
            s,
            "audio-loudness",
        );
        y += 48.0 * s;

        // "Enable ReplayGain" + ToggleSwitch (Lacrima FontSize 16 row).
        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_CENTER,
            "Enable ReplayGain",
            FontId::proportional(17.0 * s),
            Color32::from_gray(235).gamma_multiply(t),
        );
        let sw = Rect::from_min_size(
            Pos2::new(x + 150.0 * s, y - 11.0 * s),
            Vec2::new(44.0 * s, 22.0 * s),
        );
        toggle_switch(&mut cui, sw, "audio-rg", &mut audio.replay_gain_enabled, t);
        // Avalonia ToggleSwitch renders its On/Off content next to the pill.
        painter.text(
            Pos2::new(sw.max.x + 8.0 * s, y),
            Align2::LEFT_CENTER,
            if audio.replay_gain_enabled {
                "On"
            } else {
                "Off"
            },
            FontId::proportional(14.0 * s),
            Color32::from_gray(180).gamma_multiply(t),
        );
        y += 44.0 * s;

        // "Analyse file on-the-fly" + its preamp slider (220px, ±12 dB).
        check_box(
            &mut cui,
            x,
            y,
            "Analyse file on-the-fly",
            cb_font,
            &mut audio.replay_gain_analyze_on_the_fly,
            t,
            s,
            "audio-rg-analyze",
        );
        y += 42.0 * s;
        painter.text(
            Pos2::new(x + 10.0 * s, y),
            Align2::LEFT_CENTER,
            "Preamp (dB):",
            label.clone(),
            Color32::from_gray(225).gamma_multiply(t),
        );
        let track = Rect::from_min_size(
            Pos2::new(x + 150.0 * s, y - 8.0 * s),
            Vec2::new(220.0 * s, 16.0 * s),
        );
        pill_slider(
            &mut cui,
            track,
            "audio-rg-preamp",
            &mut audio.replay_gain_preamp_db,
            -12.0,
            12.0,
            0.1,
            t,
            None,
        );
        painter.text(
            Pos2::new(track.max.x + 8.0 * s, y),
            Align2::LEFT_CENTER,
            format!("{} dB", trim_dec(audio.replay_gain_preamp_db)),
            label.clone(),
            Color32::from_gray(225).gamma_multiply(t),
        );
        y += 48.0 * s;

        // "Use value from tags" + its preamp slider (180px) + the
        // Track/Album source ComboBox (Lacrima's ReplayGainTagSource).
        check_box(
            &mut cui,
            x,
            y,
            "Use value from tags",
            cb_font,
            &mut audio.replay_gain_use_tags,
            t,
            s,
            "audio-rg-tags",
        );
        y += 42.0 * s;
        painter.text(
            Pos2::new(x + 10.0 * s, y),
            Align2::LEFT_CENTER,
            "Preamp (dB):",
            label.clone(),
            Color32::from_gray(225).gamma_multiply(t),
        );
        let track = Rect::from_min_size(
            Pos2::new(x + 150.0 * s, y - 8.0 * s),
            Vec2::new(180.0 * s, 16.0 * s),
        );
        pill_slider(
            &mut cui,
            track,
            "audio-rg-tags-preamp",
            &mut audio.replay_gain_tags_preamp_db,
            -12.0,
            12.0,
            0.1,
            t,
            None,
        );
        painter.text(
            Pos2::new(track.max.x + 8.0 * s, y),
            Align2::LEFT_CENTER,
            format!("{} dB", trim_dec(audio.replay_gain_tags_preamp_db)),
            label.clone(),
            Color32::from_gray(225).gamma_multiply(t),
        );
        // The Track/Album ComboBox sits right of the slider like Lacrima's
        // WrapPanel row — wraps under it when the panel is too narrow.
        let right = panel.max.x - 30.0 * s;
        let combo_pos = if track.max.x + 70.0 * s + 110.0 * s <= right {
            Pos2::new(track.max.x + 70.0 * s, y - 15.0 * s)
        } else {
            y += 40.0 * s;
            Pos2::new(x + 150.0 * s, y - 15.0 * s)
        };
        let combo_rect = Rect::from_min_size(combo_pos, Vec2::new(110.0 * s, 30.0 * s));
        let mut ccui = cui.new_child(
            UiBuilder::new()
                .max_rect(combo_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        ccui.set_opacity(t);
        let current = if audio.replay_gain_tag_source == 1 { "Album" } else { "Track" };
        emulation::settings_combo(&mut ccui, combo_rect, s, "audio-rg-source", current, |ui| {
            ui.selectable_value(&mut audio.replay_gain_tag_source, 0u8, "Track");
            ui.selectable_value(&mut audio.replay_gain_tag_source, 1u8, "Album");
        });
        y += 54.0 * s;

        // ---- "Playback Options" (SettingsOverlay.axaml) -----------------
        painter.text(
            Pos2::new(x, y + 26.0 * s),
            Align2::LEFT_TOP,
            "Playback Options",
            FontId::proportional(30.0 * s),
            Color32::WHITE.gamma_multiply(t),
        );
        y += 80.0 * s;

        check_box(
            &mut cui,
            x,
            y,
            "Restart time frame",
            16.0,
            &mut audio.restart_on_resume_enabled,
            t,
            s,
            "audio-restart",
        );
        y += 44.0 * s;

        // The timeframe row dims out when the checkbox is off (Lacrima's
        // IsEnabled binding) — the child ui's disabled flag makes the
        // slider inert, the reduced fade dims the paint.
        let restart_on = audio.restart_on_resume_enabled;
        let dim = if restart_on { t } else { t * 0.4 };
        painter.text(
            Pos2::new(x + 20.0 * s, y),
            Align2::LEFT_CENTER,
            "0 to (s)",
            FontId::proportional(16.0 * s),
            Color32::from_gray(225).gamma_multiply(dim),
        );
        let track = Rect::from_min_size(
            Pos2::new(x + 90.0 * s, y - 8.0 * s),
            Vec2::new(220.0 * s, 16.0 * s),
        );
        {
            let mut dui_b = UiBuilder::new().max_rect(body);
            if !restart_on {
                dui_b = dui_b.disabled();
            }
            let mut dui = cui.new_child(dui_b);
            dui.shrink_clip_rect(body);
            pill_slider(
                &mut dui,
                track,
                "audio-restart-secs",
                &mut audio.restart_on_resume_threshold_seconds,
                0.0,
                20.0,
                0.5,
                dim,
                None,
            );
        }
        painter.text(
            Pos2::new(track.max.x + 10.0 * s, y),
            Align2::LEFT_CENTER,
            format!("{:.1} s", audio.restart_on_resume_threshold_seconds),
            label.clone(),
            Color32::from_gray(225).gamma_multiply(dim),
        );
        y += 36.0 * s;
        painter.text(
            Pos2::new(x + 20.0 * s, y),
            Align2::LEFT_TOP,
            "Restart from the beginning when resuming after a pause within this timeframe.",
            FontId::proportional(13.0 * s),
            Color32::from_rgb(0xBB, 0xBB, 0xBB).gamma_multiply(dim),
        );
        y += 46.0 * s;

        check_box(
            &mut cui,
            x,
            y,
            "Pause when volume is set to zero",
            16.0,
            &mut audio.pause_when_volume_is_zero,
            t,
            s,
            "audio-pause-zero",
        );
        y += 46.0 * s;

        // "Silence advance delay (ms):" — Lacrima's digits-only 80px
        // TextBox (it sits under Progress Bar in the overlay; our tab has
        // no progress-bar section so it lives in Playback Options).
        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_CENTER,
            "Silence advance delay (ms):",
            FontId::proportional(16.0 * s),
            Color32::from_gray(225).gamma_multiply(t),
        );
        let text_id = ui.scope_id().with("audio-silence-ms");
        let mut text = ui.ctx().data_mut(|d| {
            d.get_persisted::<String>(text_id)
                .unwrap_or_else(|| audio.silence_advance_delay_ms.to_string())
        });
        let box_rect = Rect::from_min_size(
            Pos2::new(x + 210.0 * s, y - 14.0 * s),
            Vec2::new(80.0 * s, 28.0 * s),
        );
        // Lacrima's TextBox look: a rounded outline around the field.
        let r = settings_text_box(
            &mut cui,
            &painter,
            box_rect,
            &mut text,
            None,
            FontId::proportional(15.0 * s),
            None,
            Color32::from_gray(150),
            t,
            s,
        );
        if r.changed() {
            // DigitOnlyBehavior — non-digits never stick.
            text.retain(|c| c.is_ascii_digit());
            if let Ok(v) = text.parse::<u32>() {
                audio.silence_advance_delay_ms = v.min(60_000);
            }
            ui.ctx().data_mut(|d| d.insert_persisted(text_id, text));
        }
        y += 46.0 * s;

        // Rustified-only option (no Lacrima equivalent): spectral-
        // subtraction denoiser for AI-generated tracks.
        check_box(
            &mut cui,
            x,
            y,
            "Digital noise reduction (AI music)",
            16.0,
            &mut audio.ai_noise_reduction,
            t,
            s,
            "audio-denoise",
        );
        y += 30.0 * s;
        painter.text(
            Pos2::new(x + 20.0 * s, y),
            Align2::LEFT_TOP,
            "Reduces hiss and shimmer in AI-generated tracks.",
            FontId::proportional(13.0 * s),
            Color32::from_rgb(0xBB, 0xBB, 0xBB).gamma_multiply(t),
        );
        y += 34.0 * s;

    }
    ui.set_min_height(y - panel.top() + 14. * s);
}

fn trim_dec(v: f32) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}
/// Keep the preview in sight while the controls scroll on compact displays.
fn ui_tab_carousel(
    ui: &mut egui::Ui, panel: Rect, t: f32, settings: &mut settings::Settings,
    transport: &mut transport::Transport, emu: &mut emulation::EmuView, s: f32, preview: Option<Rect>,
) {
    let area = panel.shrink2(Vec2::new(24., 103.) * s);
    if !area.is_positive() { return; }
    let h = (area.width() * 0.43).min(area.height() * 0.38).min(320. * s);
    let sample = preview.unwrap_or_else(|| Rect::from_min_size(area.min, Vec2::new(area.width(), h)));
    let body = if preview.is_some() { area } else {
        Rect::from_min_max(area.min + Vec2::Y * (h + 10. * s), area.max)
    };
    if !body.is_positive() { return; }
    let mut child = ui.new_child(UiBuilder::new().max_rect(body));
    child.shrink_clip_rect(body);
    egui::ScrollArea::vertical().id_salt("carousel-settings").auto_shrink([false, false])
        .show(&mut child, |ui| carousel_rows(ui, t, &mut settings.carousel, transport, s));
    // Draw after processing input so the preview follows the thumb in this frame.
    library_sample(ui, sample, emu, &settings.carousel, s, t);
}

fn library_sample(ui: &egui::Ui, sample: Rect, emu: &mut emulation::EmuView,
                  cfg: &settings::Carousel, s: f32, t: f32) {
    // Use AES's bundled console artwork, even before a library is opened.
    let mut art = Vec::with_capacity(9);
    for section in emu.sections.iter().filter(|a| !a.covers.is_empty()).take(9) {
        art.push(emu.row.cover_tex(ui.ctx(), &section.covers[0])
            .unwrap_or_else(|| emu.row.placeholder_tex(ui.ctx())));
    }
    let mut bounds = sample;
    if cfg.layout_mode == 0 && sample.height() > 385. * s && art.len() >= 5 {
        bounds.max.y -= 64. * s;
        if let Some(selected) = emu.sections.iter().filter(|a| !a.covers.is_empty()).nth(4) {
            ui.painter().text(bounds.center_bottom() + Vec2::Y * 12. * s,
                Align2::CENTER_CENTER, &selected.title, carousel::oxide::bold(ui.painter(), 25. * s),
                Color32::WHITE.gamma_multiply(t));
        }
    }
    emu.cards.settings_preview(ui.painter(), bounds, &art, cfg, s, t);
}

fn carousel_rows(ui: &mut egui::Ui, t: f32, car: &mut settings::Carousel,
                 transport: &mut transport::Transport, s: f32) {
    let panel = ui.max_rect();
    let painter = ui.painter().clone();
    let x = panel.min.x + 6. * s;
    let mut y = panel.top() + 30. * s;
    let label = FontId::proportional(20. * s);

    // "View Mode" radio group — writes both the persisted setting and
    // the transport's live layout so both stay in sync.
    painter.text(
        Pos2::new(x, y),
        Align2::LEFT_CENTER,
        "View Mode",
        label.clone(),
        Color32::from_gray(225).gamma_multiply(t),
    );
    let col = (panel.right() - x - 14. * s) * 0.5;
    for (mode, name) in [
        (0u8, "Carousel"),
        (1u8, "Vertical Grid"),
        (2u8, "Horizontal Grid"),
        (3u8, "Text List"),
    ] {
        if mode % 2 == 0 { y += 38. * s; }
        let rx = x + (mode % 2) as f32 * col;
        let rect = Rect::from_min_size(
            Pos2::new(rx, y - 12. * s), Vec2::new(col, 24. * s),
        );
        if radio_button(ui, rect, name, car.layout_mode == mode, t, mode) {
            car.layout_mode = mode;
            transport.cover_layout = mode;
        }
    }
    y += 46.0 * s;

    let pitch = ((panel.height() - 208. * s) / 5.).clamp(60. * s, 84. * s);
    let slider_row = |ui: &mut egui::Ui,
                      y: f32,
                      name: &str,
                      value: &mut f32,
                      min: f32,
                      max: f32,
                      step: f32,
                      text: String| {
        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_CENTER,
            name,
            label.clone(),
            Color32::from_gray(225).gamma_multiply(t),
        );
        let track = Rect::from_min_size(
            Pos2::new(x, y + 20. * s),
            Vec2::new(2. * col, 16. * s),
        );
        pill_slider(
            ui,
            track,
            &format!("car-{name}"),
            value,
            min,
            max,
            step,
            t,
            None,
        );
        painter.text(
            Pos2::new(track.right(), y),
            Align2::RIGHT_CENTER,
            text,
            label.clone(),
            ui.visuals().selection.stroke.color.gamma_multiply(t),
        );
    };

    if car.layout_mode == 0 {
        let readout = format!("{:.2}", car.spacing);
        slider_row(
            ui,
            y,
            "Item Spacing",
            &mut car.spacing,
            0.2,
            3.0,
            0.01,
            readout,
        );
        y += pitch;
        let readout = format!("{:.2}X", car.scale);
        slider_row(ui, y, "Item Scale", &mut car.scale, 0.5, 4.0, 0.01, readout);
        y += pitch;
        let readout = format!("{:.0}", car.vertical_offset);
        slider_row(
            ui,
            y,
            "Vertical Offset",
            &mut car.vertical_offset,
            -400.0,
            400.0,
            1.0,
            readout,
        );
        y += pitch;
        let readout = format!("{:.0}", car.side_translation);
        slider_row(
            ui,
            y,
            "Side Translation",
            &mut car.side_translation,
            0.0,
            1000.0,
            1.0,
            readout,
        );
        y += pitch;
        let readout = format!("{:.0}", car.stack_spacing);
        slider_row(
            ui,
            y,
            "Stack Spacing",
            &mut car.stack_spacing,
            0.0,
            400.0,
            1.0,
            readout,
        );
        y += pitch;

        // "Full Cover Size" toggle row.
        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_CENTER,
            "Full Cover Size",
            label.clone(),
            Color32::from_gray(225).gamma_multiply(t),
        );
        let sw = Rect::from_min_size(
            Pos2::new(x + 2. * col - 44. * s, y - 11.0 * s),
            Vec2::new(44.0 * s, 22.0 * s),
        );
        toggle_switch(ui, sw, "car-full-cover", &mut car.use_full_cover_size, t);
    } else {
        // "Cards" section — CardScale (Lacrima binds it to ItemScale;
        // here it's independently tunable), spacing, opacity, and the
        // grid background color.
        painter.text(
            Pos2::new(x, y - 8.0 * s),
            Align2::LEFT_TOP,
            "Cards",
            FontId::proportional(26.0 * s),
            Color32::from_gray(200).gamma_multiply(t),
        );
        y += 34.0 * s;
        let readout = format!("{:.0}px", car.card_size);
        slider_row(
            ui,
            y,
            "Card Size",
            &mut car.card_size,
            120.0,
            600.0,
            1.0,
            readout,
        );
        y += pitch;
        let readout = format!("{:.0}", car.card_spacing);
        slider_row(
            ui,
            y,
            "Card Spacing",
            &mut car.card_spacing,
            4.0,
            48.0,
            1.0,
            readout,
        );
        y += pitch;
        let readout = format!("{:.0}%", car.card_opacity * 100.0);
        slider_row(
            ui,
            y,
            "Card Opacity",
            &mut car.card_opacity,
            0.0,
            1.0,
            0.01,
            readout,
        );
        y += pitch;

        // "Grid Background" color swatch.
        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_CENTER,
            "Grid Background",
            label.clone(),
            Color32::from_gray(225).gamma_multiply(t),
        );
        let rect = Rect::from_min_size(
            Pos2::new(x + 2. * col - 80. * s, y - 20.0 * s),
            Vec2::new(80.0 * s, 40.0 * s),
        );
        let rgb = &mut car.grid_bg;
        let mut c = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
        ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            ui.centered_and_justified(|ui| {
                if ui.color_edit_button_srgba(&mut c).changed() {
                    *rgb = [c.r(), c.g(), c.b()];
                }
            });
        });
    }
    ui.expand_to_include_rect(Rect::from_min_max(panel.min, Pos2::new(x, y + 34. * s)));
}

/// Avalonia-style RadioButton: a ring with a filled inner dot when
/// checked, label to its right. Returns true when clicked.
fn radio_button(
    ui: &mut egui::Ui,
    rect: Rect,
    label: &str,
    checked: bool,
    t: f32,
    salt: u8,
) -> bool {
    let resp = ui.interact(
        rect,
        ui.scope_id().with(("cover-mode-radio", salt)),
        Sense::click(),
    );
    let painter = ui.painter();
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let c = Pos2::new(rect.min.x + 9.0 * rect.height() / 24.0, rect.center().y);
    let r = rect.height() * 0.375;
    let ring = if checked { 235 } else { 150 };
    painter.circle_stroke(
        c,
        r,
        Stroke::new(
            1.5 * rect.height() / 24.0,
            Color32::from_gray(ring).gamma_multiply(t),
        ),
    );
    if checked {
        painter.circle_filled(c, r * 0.55, Color32::WHITE.gamma_multiply(t));
    }
    painter.text(
        Pos2::new(rect.min.x + 24.0 * rect.height() / 24.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(rect.height() * 0.75),
        Color32::from_gray(225).gamma_multiply(t),
    );
    resp.clicked()
}

/// Small Avalonia-style ToggleSwitch: a pill track with a sliding knob,
/// cyan accent when on.
fn toggle_switch(ui: &mut egui::Ui, rect: Rect, salt: &str, on: &mut bool, fade: f32) {
    let accent = ui.visuals().selection.stroke.color;
    let knob = Color32::from_gray(28);
    let resp = ui.interact(rect, ui.scope_id().with(salt), Sense::click());
    if resp.clicked() {
        *on = !*on;
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let anim = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("v"), *on, 0.12);
    let painter = ui.painter();
    let radius = CornerRadius::same((rect.height() / 2.0) as u8);
    painter.rect_filled(
        rect,
        radius,
        Color32::from_gray(60).lerp_to_gamma(accent, anim).gamma_multiply(fade),
    );
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, Color32::from_gray(120).gamma_multiply(fade)),
        StrokeKind::Inside,
    );
    let r = rect.height() * 0.5 - 2.0;
    let cx = rect.min.x + 2.0 + r + (rect.width() - 4.0 - 2.0 * r) * anim;
    painter.circle_filled(
        Pos2::new(cx, rect.center().y),
        r,
        Color32::from_gray(235).lerp_to_gamma(knob, anim).gamma_multiply(fade),
    );
}

/// Avalonia CheckBox: an 18px rounded box (accent fill + white check
/// when on) followed by its label; the label is part of the hit area.
/// `(x, y)` is the row's left edge at vertical center.
#[allow(clippy::too_many_arguments)]
fn check_box(
    ui: &mut egui::Ui,
    x: f32,
    y: f32,
    label: &str,
    font: f32,
    checked: &mut bool,
    fade: f32,
    s: f32,
    salt: &str,
) -> bool {
    let painter = ui.painter().clone();
    let bs = 18.0 * s;
    let brect = Rect::from_min_size(Pos2::new(x, y - bs * 0.5), Vec2::splat(bs));
    let fid = FontId::proportional(font * s);
    let lw = painter
        .layout_no_wrap(label.to_owned(), fid.clone(), Color32::WHITE)
        .rect
        .width();
    let hit = Rect::from_min_max(
        Pos2::new(brect.min.x - 3.0 * s, brect.min.y - 4.0 * s),
        Pos2::new(brect.max.x + 10.0 * s + lw, brect.max.y + 4.0 * s),
    );
    let resp = ui.interact(hit, ui.scope_id().with(salt), Sense::click());
    let mut changed = false;
    if resp.clicked() {
        *checked = !*checked;
        changed = true;
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let accent = ui.visuals().selection.stroke.color;
    painter.rect_filled(
        brect,
        CornerRadius::same((4.0 * s) as u8),
        if *checked {
            accent.gamma_multiply(fade)
        } else {
            Color32::from_black_alpha(140).gamma_multiply(fade)
        },
    );
    painter.rect_stroke(
        brect,
        CornerRadius::same((4.0 * s) as u8),
        Stroke::new(
            1.2 * s,
            if *checked {
                accent.gamma_multiply(fade)
            } else {
                Color32::from_gray(if resp.hovered() { 190 } else { 150 }).gamma_multiply(fade)
            },
        ),
        StrokeKind::Inside,
    );
    if *checked {
        let p = |fx: f32, fy: f32| Pos2::new(brect.min.x + bs * fx, brect.min.y + bs * fy);
        painter.add(Shape::line(
            vec![p(0.22, 0.55), p(0.44, 0.74), p(0.80, 0.28)],
            Stroke::new(2.0 * s, Color32::from_gray(24).gamma_multiply(fade)),
        ));
    }
    painter.text(
        Pos2::new(brect.max.x + 10.0 * s, y),
        Align2::LEFT_CENTER,
        label,
        fid,
        Color32::from_gray(225).gamma_multiply(fade),
    );
    changed
}

/// `PillProgressSlider`: a thin rounded track filled from the left,
/// click/drag anywhere on it to set the value. `reset` is the value
/// a double-click restores (Lacrima's DoubleTapped reset); None
/// disables it.
#[allow(clippy::too_many_arguments)]
fn pill_slider(
    ui: &mut egui::Ui,
    track: Rect,
    salt: &str,
    value: &mut f32,
    min: f32,
    max: f32,
    step: f32,
    fade: f32,
    reset: Option<f32>,
) -> bool {
    // Hit area covers the slider's 28px row around the 16px track.
    let hit = Rect::from_center_size(
        track.center(),
        Vec2::new(track.width(), track.height() * 1.75),
    );
    let resp = ui.interact(hit, ui.scope_id().with(salt), Sense::click_and_drag());
    // Pointer-down reacts immediately — value + focus on press, not on
    // the drag threshold/release, so the slider feels instant.
    let pressed = resp.is_pointer_button_down_on();
    if pressed {
        resp.request_focus();
    }
    let mut changed = false;
    if resp.double_clicked() {
        if let Some(d) = reset {
            let nv = d.clamp(min, max);
            if nv != *value {
                *value = nv;
                changed = true;
            }
        }
    } else if pressed || resp.clicked() {
        if let Some(p) = resp.interact_pointer_pos() {
            let f = ((p.x - track.min.x) / track.width()).clamp(0.0, 1.0);
            let nv = ((min + f * (max - min)) / step).round() * step;
            let nv = nv.clamp(min, max);
            if nv != *value {
                *value = nv;
                changed = true;
            }
        }
    }
    // Arrow keys nudge a focused slider: Up/Right = +step, Down/Left =
    // -step, Shift = 10x — the Avalonia Slider keyboard behavior. The
    // event filter claims the arrows for this widget (egui's own
    // Slider does the same) so focus navigation skips them; the
    // presses are also consumed so nothing else reacts.
    if resp.has_focus() {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                resp.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            );
        });
        let (up, down, shift) = ui.ctx().input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                    || i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                    || i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft),
                i.modifiers.shift,
            )
        });
        let dir = if up {
            1.0
        } else if down {
            -1.0
        } else {
            0.0
        };
        if dir != 0.0 {
            let k = step * if shift { 10.0 } else { 1.0 };
            let nv = (*value + dir * k).clamp(min, max);
            if nv != *value {
                *value = nv;
                changed = true;
            }
            ui.ctx().request_repaint();
        }
        if ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
            resp.surrender_focus();
        }
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let painter = ui.painter();
    let accent = ui.visuals().selection.stroke.color;
    let h = (track.height() * 0.25).max(2.);
    let rail = Rect::from_center_size(track.center(), Vec2::new(track.width(), h));
    let frac = ((*value - min) / (max - min)).clamp(0., 1.);
    let tip = Pos2::new(track.left() + track.width() * frac, track.center().y);
    painter.rect_filled(rail, h * 0.5, Color32::from_white_alpha(48).gamma_multiply(fade));
    if frac > 0. {
        painter.rect_filled(Rect::from_min_max(rail.min, Pos2::new(tip.x, rail.bottom())),
            h * 0.5, accent.gamma_multiply(fade));
    }
    let radius = track.height() * 0.40;
    if resp.hovered() || resp.has_focus() || pressed {
        painter.circle_filled(tip, radius * 1.8, accent.gamma_multiply(0.20 * fade));
    }
    painter.circle_filled(tip, radius, accent.gamma_multiply(fade));
    painter.circle_filled(tip, radius * 0.60, Color32::WHITE.gamma_multiply(fade));
    changed
}

/// Result of a confirmation dialog for this frame.
#[derive(Clone, Copy, PartialEq)]
enum DialogAction {
    None,
    Confirm,
    Cancel,
}
/// Keyboard media buttons — egui-winit drops VK_MEDIA_* (they never
/// reach `egui::Key`), so pressed-edges are polled via
/// GetAsyncKeyState: bit 0 of the return is "pressed since the
/// previous call", which is exactly the tap event we want.
/// Off Windows `media_key_events` is a no-op — the variants are
/// never constructed there.
#[cfg_attr(not(windows), allow(dead_code))]
enum MediaKey {
    PlayPause,
    Stop,
    Next,
    Prev,
}

#[cfg(windows)]
fn media_key_events(mut f: impl FnMut(MediaKey)) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetAsyncKeyState(v_key: i32) -> i16;
    }
    const MAP: [(i32, MediaKey); 4] = [
        (0xB0, MediaKey::Next),      // VK_MEDIA_NEXT_TRACK
        (0xB1, MediaKey::Prev),      // VK_MEDIA_PREV_TRACK
        (0xB2, MediaKey::Stop),      // VK_MEDIA_STOP
        (0xB3, MediaKey::PlayPause), // VK_MEDIA_PLAY_PAUSE
    ];
    unsafe {
        for (vk, k) in MAP {
            if GetAsyncKeyState(vk) & 1 != 0 {
                f(k);
            }
        }
    }
}

#[cfg(not(windows))]
fn media_key_events(_f: impl FnMut(MediaKey)) {}

/// Keep the same glass surface as an update moves from confirmation to progress.
fn ice_dialog(p: &egui::Painter, dlg: Rect, s: f32, vis: f32) {
    use crate::carousel::oxide::sheen;
    let accent = carousel::oxide::highlight(p.ctx());
    sheen(p, dlg, 14. * s,
        Color32::from_rgb(33, 34, 39).gamma_multiply(0.96 * vis),
        home_dock::CHARCOAL.gamma_multiply(0.98 * vis));
    p.rect_stroke(dlg, 14. * s, Stroke::new(1., accent.gamma_multiply(0.42 * vis)), StrokeKind::Inside);
}

/// The Switch-style confirmation dialog: a translucent veil over the
/// live content, a centered dialog, and two focusable buttons.
/// Tab/arrows move the focus (the focus glow lerps between buttons
/// as a visual flash), hover also moves it, Enter/click runs the
/// focused button; Esc closes (handled by the caller). Shared by the
/// exit-fullscreen and delete prompts — `salt` keeps the interaction
/// and animation ids distinct.
#[allow(clippy::too_many_arguments)]
fn confirm_overlay(
    ui: &mut egui::Ui,
    rect: Rect,
    title: &str,
    subtitle: &str,
    confirm_label: &str,
    cancel_label: &str,
    sel: &mut usize,
    s: f32,
    vis: f32,
    interactive: bool,
    salt: &str,
) -> DialogAction {
    use crate::carousel::oxide::{bold, sheen};
    let tint = song_tint(ui.ctx());
    let accent = tint.unwrap_or(carousel::oxide::ICE);
    let ice = matches!(salt, "emu-close" | "app-upd" | "emu-upd" | "shader-upd");
    let mut act = DialogAction::None;
    if interactive {
        ui.ctx().input_mut(|i| {
            if i.consume_key(egui::Modifiers::NONE, egui::Key::Tab)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
            {
                *sel = 1 - *sel;
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::Enter) {
                act = if *sel == 0 {
                    DialogAction::Confirm
                } else {
                    DialogAction::Cancel
                };
            }
        });
    }

    let ctx = ui.ctx().clone();
    let painter = ui.painter().clone();
    // Translucent veil over the live content — alpha follows `vis`
    // so it fades in AND out.
    painter.rect_filled(
        rect,
        CornerRadius::ZERO,
        Color32::from_black_alpha((170.0 * vis) as u8),
    );

    // Slight scale-in — the dialog pops like a Switch prompt.
    let pop = 0.94 + 0.06 * vis;
    // Size to the texts — a long title ("Uninstall Resident Evil -
    // Code: Veronica X (aikatore)?") widens the dialog instead of
    // spilling past the stroke; only a name that out-grows even the
    // content rect gets ellipsized.
    let title_font = if ice { bold(&painter, 22.0 * s) } else { FontId::proportional(20.0 * s) };
    let sub_font = FontId::proportional(if ice { 14.0 * s } else { 13.0 * s });
    let measure = |t: &str, f: &FontId| {
        painter
            .layout_no_wrap(t.to_string(), f.clone(), Color32::WHITE)
            .size()
            .x
    };
    let max_w = (rect.width() - 60.0 * s).max(260.0 * s);
    let dlg_w = (420.0 * s)
        .max(measure(title, &title_font) + 56.0 * s)
        .max(measure(subtitle, &sub_font) + 56.0 * s)
        .min(max_w);
    let dlg = Rect::from_center_size(rect.center(), Vec2::new(dlg_w, 170.0 * s) * pop);
    let text_w = dlg.width() - 56.0 * s * pop;
    let title = ellipsize(&painter, title, &title_font, text_w);
    let subtitle = ellipsize(&painter, subtitle, &sub_font, text_w);
    let dr = CornerRadius::same((14.0 * s).round() as u8);
    if ice {
        ice_dialog(&painter, dlg, s, vis);
        let y = dlg.top() + 89. * s * pop;
        painter.line_segment([Pos2::new(dlg.left() + 22. * s, y), Pos2::new(dlg.right() - 22. * s, y)],
            Stroke::new(1., accent.gamma_multiply(0.16 * vis)));
    } else {
        painter.rect_filled(dlg, dr, Color32::from_black_alpha((240.0 * vis) as u8));
        painter.rect_stroke(dlg, dr, Stroke::new(1.0, Color32::from_white_alpha((70.0 * vis) as u8)),
            StrokeKind::Inside);
    }
    painter.text(
        Pos2::new(dlg.center().x, dlg.min.y + 36.0 * s * pop),
        Align2::CENTER_CENTER,
        title,
        title_font,
        Color32::WHITE.gamma_multiply(vis),
    );
    painter.text(
        Pos2::new(dlg.center().x, dlg.min.y + 66.0 * s * pop),
        Align2::CENTER_CENTER,
        subtitle,
        sub_font,
        (if ice { Color32::from_rgb(190, 208, 224) } else { Color32::from_gray(190) }).gamma_multiply(vis),
    );

    let bw = if ice { (dlg.width() - 64. * s) * 0.5 } else { 140.0 * s };
    let bh = 38.0 * s;
    let by = dlg.min.y + 108.0 * s * pop;
    for (i, label) in [confirm_label, cancel_label].iter().enumerate() {
        let cx = dlg.center().x + (i as f32 - 0.5) * (bw + 20.0 * s) * pop;
        let b = Rect::from_center_size(Pos2::new(cx, by + bh * 0.5), Vec2::new(bw, bh));
        if interactive {
            let resp = ui.interact(b, ui.scope_id().with((salt, "btn", i)), Sense::click());
            if resp.hovered() {
                *sel = i;
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            if resp.clicked() {
                act = if i == 0 {
                    DialogAction::Confirm
                } else {
                    DialogAction::Cancel
                };
            }
        }
        // The focused button's glow lerps in — reads as the selection
        // flash moving between buttons.
        let hot = ctx.animate_bool_with_time(ui.scope_id().with((salt, "sel", i)), *sel == i, 0.15);
        let br = CornerRadius::same((8.0 * s).round() as u8);
        if ice {
            let blend = |base: Color32, lit| base.lerp_to_gamma(lit, hot).gamma_multiply(vis);
            if hot > 0.01 {
                for i in 1..=5 {
                    let d = i as f32 * s;
                    painter.rect_stroke(b.expand(d), 8. * s + d,
                        Stroke::new(s, accent.gamma_multiply(0.15 * hot * vis / i as f32)), StrokeKind::Inside);
                }
            }
            sheen(&painter, b, 8. * s,
                blend(Color32::from_rgb(36, 49, 62), tint.map_or(Color32::from_rgb(203, 238, 255), |c| c.lerp_to_gamma(Color32::WHITE, 0.35))),
                blend(Color32::from_rgb(16, 25, 34), tint.map_or(Color32::from_rgb(111, 191, 239), |c| c.lerp_to_gamma(Color32::WHITE, 0.))));
            painter.rect_stroke(b, br, Stroke::new(s, blend(Color32::from_rgb(74, 95, 113),
                tint.map_or(Color32::from_rgb(223, 247, 255), |c| c.lerp_to_gamma(Color32::WHITE, 0.55)))), StrokeKind::Inside);
            painter.text(b.center(), Align2::CENTER_CENTER, *label, bold(&painter, 15. * s),
                blend(Color32::WHITE, Color32::from_rgb(7, 24, 39)));
            continue;
        }
        painter.rect_filled(
            b,
            br,
            Color32::from_white_alpha(((40.0 + 215.0 * hot) * vis) as u8),
        );
        painter.rect_stroke(
            b,
            br,
            Stroke::new(
                (1.0 + hot) * s,
                Color32::from_white_alpha(((90.0 + 165.0 * hot) * vis) as u8),
            ),
            StrokeKind::Inside,
        );
        if hot > 0.01 {
            painter.rect_stroke(
                b.expand((4.0 * hot) * s),
                CornerRadius::same((11.0 * s).round() as u8),
                Stroke::new(1.5 * s, Color32::from_white_alpha((80.0 * hot * vis) as u8)),
                StrokeKind::Inside,
            );
        }
        let g = (255.0 * (1.0 - hot)) as u8;
        painter.text(
            b.center(),
            Align2::CENTER_CENTER,
            *label,
            FontId::proportional(15.0 * s),
            Color32::from_rgb(g, g, g).gamma_multiply(vis),
        );
    }
    act
}

#[derive(Clone, Copy)]
enum TitleButton {
    Minimize,
    Fullscreen,
    FullscreenExit,
    Close,
}

fn title_button(ui: &mut egui::Ui, kind: TitleButton, scale: f32) -> egui::Response {
    // 35x30 hit area (MainTopBar buttons).
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(35.0 * scale, 30.0 * scale), Sense::click());
    let painter = ui.painter();
    let hovered = response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    response.clone().on_hover_text(match kind {
        TitleButton::Minimize => "Minimize",
        TitleButton::Fullscreen => "Fullscreen",
        TitleButton::FullscreenExit => "Exit Fullscreen",
        TitleButton::Close => "Close",
    });

    if hovered {
        let fill = match kind {
            TitleButton::Close => Color32::from_rgb(0xC4, 0x2B, 0x1C),
            _ => Color32::from_white_alpha(20),
        };
        painter.rect_filled(rect, CornerRadius::same((6.0 * scale).round() as u8), fill);
    }

    let color = if hovered {
        Color32::WHITE
    } else {
        Color32::from_rgb(0xDD, 0xDD, 0xDD)
    };
    let s = scale;
    let glyph = Stroke::new(2.0 * s, color);
    let c = rect.center();
    match kind {
        // 17x2.5 bar, 10px above the button's bottom edge.
        TitleButton::Minimize => {
            painter.line_segment(
                [
                    c + egui::vec2(-8.5 * s, 5.0 * s),
                    c + egui::vec2(8.5 * s, 5.0 * s),
                ],
                Stroke::new(2.5 * s, color),
            );
        }
        // Big-picture mode icon: four corner brackets. Enter draws
        // them hugging the glyph's outer box with arms running along
        // the edges toward the middle (expand); exit draws the elbows
        // near the center with arms pointing back out (collapse).
        TitleButton::Fullscreen | TitleButton::FullscreenExit => {
            let exit = matches!(kind, TitleButton::FullscreenExit);
            let elbow = if exit { 2.5 * s } else { 7.0 * s };
            let dir = if exit { 1.0 } else { -1.0 };
            let arm = 4.5 * s;
            for sx in [-1.0f32, 1.0] {
                for sy in [-1.0f32, 1.0] {
                    let p = c + egui::vec2(sx * elbow, sy * elbow);
                    painter.line_segment([p, p + egui::vec2(dir * sx * arm, 0.0)], glyph);
                    painter.line_segment([p, p + egui::vec2(0.0, dir * sy * arm)], glyph);
                }
            }
        }
        TitleButton::Close => {
            painter.line_segment(
                [
                    c + egui::vec2(-7.0 * s, -7.0 * s),
                    c + egui::vec2(7.0 * s, 7.0 * s),
                ],
                glyph,
            );
            painter.line_segment(
                [
                    c + egui::vec2(7.0 * s, -7.0 * s),
                    c + egui::vec2(-7.0 * s, 7.0 * s),
                ],
                glyph,
            );
        }
    }
    response
}

/// Flat button in the settings-overlay style: solid rect, centered
/// label, hover/press feedback; Lacrima's themed Buttons use
/// `Padding="15,8"`. Returns (clicked, width) so callers can advance
/// a left-to-right row.
/// Lacrima's settings TextBox: ONE painted frame (fill + outline)
/// with a frameless TextEdit inside, text vertically centered and
/// inset. The TextEdit's own default frame (taller than the row with
/// its margin) used to overlap the painted box — a doubled, offset
/// outline that spilled into the button row below — and the box was
/// painted after the text, dimming it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn settings_text_box(
    cui: &mut egui::Ui,
    painter: &egui::Painter,
    rect: Rect,
    text: &mut String,
    hint: Option<&str>,
    font: egui::FontId,
    fill: Option<Color32>,
    outline: Color32,
    t: f32,
    s: f32,
) -> egui::Response {
    if let Some(f) = fill {
        painter.rect_filled(rect, egui::CornerRadius::same(4), f.gamma_multiply(t));
    }
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(4),
        egui::Stroke::new(1.0, outline.gamma_multiply(t)),
        egui::StrokeKind::Outside,
    );
    // Text-height row centered in the box (the search_pill pattern —
    // a full-height child leaves the single-line galley top-biased).
    let line_h = font.size * 1.4;
    let inner = Rect::from_min_max(
        egui::pos2(rect.min.x + 8.0 * s, rect.center().y - line_h * 0.5),
        egui::pos2(rect.max.x - 8.0 * s, rect.center().y + line_h * 0.5),
    );
    let mut tui = cui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    tui.set_opacity(t);
    let mut te = egui::TextEdit::singleline(text)
        .desired_width(inner.width())
        .font(font.clone())
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::ZERO);
    if let Some(h) = hint {
        te = te.hint_text(egui::RichText::new(h).font(font));
    }
    tui.add(te)
}

fn flat_button(
    ui: &mut egui::Ui,
    origin: Pos2,
    label: &str,
    s: f32,
    enabled: bool,
    bg: Color32,
    fg: Color32,
    t: f32,
) -> (bool, f32) {
    let painter = ui.painter();
    let font = FontId::proportional(14.0 * s);
    let tw = painter
        .layout_no_wrap(label.to_owned(), font.clone(), fg)
        .rect
        .width();
    let rect = Rect::from_min_size(origin, Vec2::new(tw + 30.0 * s, 30.0 * s));
    // The origin is part of the id: cards repeat labels ("Set default" on
    // the built-in and external rows), and a shared id let only the
    // last button register its rect -- clicks landed on the wrong one.
    let at = (origin.x.round() as i32, origin.y.round() as i32);
    let resp = ui.interact(rect, ui.scope_id().with(("tool-btn", label, at)), Sense::click());
    let fill = if !enabled {
        bg.gamma_multiply(0.35)
    } else if resp.is_pointer_button_down_on() {
        Color32::from_rgb(
            bg.r().saturating_sub(20),
            bg.g().saturating_sub(20),
            bg.b().saturating_sub(20),
        )
    } else if resp.hovered() {
        Color32::from_rgb(
            bg.r().saturating_add(22),
            bg.g().saturating_add(22),
            bg.b().saturating_add(22),
        )
    } else {
        bg
    };
    painter.rect_filled(rect, CornerRadius::same(4), fill.gamma_multiply(t));
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        font,
        fg.gamma_multiply(t * if enabled { 1.0 } else { 0.45 }),
    );
    if resp.hovered() && enabled {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    (enabled && resp.clicked(), rect.width())
}

/// Updates tab — AES Oxide self-update: the CURRENT VERSION /
/// UPDATE AVAILABLE columns and buttons precede each release (stable + pre) with an
/// Update/Revert action. The download+stage job's progress shows in
/// the shared overlay; on success the binary swaps and relaunches.
fn ui_tab_updates(
    ui: &mut egui::Ui,
    panel: Rect,
    t: f32,
    upd: &mut AppUpd,
    settings: &mut settings::Settings,
    s: f32,
) {
    // Lazily fetch the release list the first time the tab opens.
    if upd.releases.is_none() && upd.rels_rx.is_none() && upd.rels_err.is_none() {
        upd.rels_rx = Some(updater::spawn_list());
    }
    if upd.rels_rx.is_some() {
        ui.ctx().request_repaint();
    }
    settings_pair(ui, panel, s, t, 0.41, |ui, pane| {
        update_rows(ui, settings, upd, pane, t, s);
    });
}

fn update_rows(ui: &mut egui::Ui, settings: &mut settings::Settings, upd: &mut AppUpd,
               pane: SettingsPane, t: f32, s: f32) {
    let panel = ui.max_rect();
    let painter = ui.painter().clone();
    let x = panel.min.x + 30.0 * s;
    let right = panel.max.x - 30.0 * s;
    let mut y = panel.min.y + 22. * s;
    let whitesmoke = Color32::from_rgb(0xF5, 0xF5, 0xF5);
    let darkgray = Color32::from_gray(0xA9);
    let busy = upd.job.is_some();
    let cur = updater::current_version();
    let gray = Color32::from_gray(0x3C);
    if pane != SettingsPane::Right {
        let newer = upd
            .latest
            .as_ref()
            .filter(|r| updater::version_cmp(&r.tag, cur) == std::cmp::Ordering::Greater);

        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_TOP,
            "AES Oxide",
            FontId::proportional(30.0 * s),
            Color32::WHITE.gamma_multiply(t),
        );
        y += 46.0 * s;
        painter.line_segment(
            [Pos2::new(x, y), Pos2::new(right, y)],
            Stroke::new(1.0, Color32::from_gray(55).gamma_multiply(t)),
        );
        y += 25.0 * s;

        // Version columns.
        let small = FontId::proportional(14.0 * s);
        let big = FontId::proportional(18.0 * s);
        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_TOP,
            "CURRENT VERSION",
            small.clone(),
            darkgray.gamma_multiply(t),
        );
        let vrect = painter.text(
            Pos2::new(x, y + 20.0 * s),
            Align2::LEFT_TOP,
            cur,
            big.clone(),
            whitesmoke.gamma_multiply(t),
        );
        let col_w = vrect.width().max(
            painter
                .layout_no_wrap("CURRENT VERSION".to_string(), small.clone(), Color32::WHITE)
                .rect
                .width(),
        );
        if let Some(rel) = newer {
            let ux = x + col_w + 40.0 * s;
            painter.text(
                Pos2::new(ux, y),
                Align2::LEFT_TOP,
                "UPDATE AVAILABLE",
                small,
                Color32::GOLD.gamma_multiply(t),
            );
            painter.text(
                Pos2::new(ux, y + 20.0 * s),
                Align2::LEFT_TOP,
                &rel.tag,
                big,
                Color32::GOLD.gamma_multiply(t),
            );
        }
        y += 56.0 * s;

        // Button row: Update (gold, when newer) + Check for Updates.

        let mut bx = x;
        if let Some(rel) = newer.cloned() {
            let (clicked, w) = flat_button(
                ui,
                Pos2::new(bx, y),
                &format!("Update to {}", rel.tag),
                s,
                !busy,
                Color32::GOLD,
                Color32::BLACK,
                t,
            );
            bx += w + 10.0 * s;
            if clicked {
                upd.job = Some(updater::start(rel));
                upd.open = true;
            }
        }
        let (clicked, _) = flat_button(
            ui,
            Pos2::new(bx, y),
            "Check for Updates",
            s,
            !busy && upd.rels_rx.is_none() && upd.check_rx.is_none(),
            gray,
            Color32::WHITE,
            t,
        );
        if clicked {
            upd.rels_rx = Some(updater::spawn_list());
            upd.check_rx = Some(updater::spawn_latest(settings.updates.include_prereleases));
            ui.ctx().request_repaint();
        }
        y += 48.0 * s;

        // "Check for updates on start" toggle — persists like every other
        // settings flip.
        painter.text(
            Pos2::new(x, y + 4.0 * s),
            Align2::LEFT_CENTER,
            "Check for updates on start",
            FontId::proportional(16.0 * s),
            whitesmoke.gamma_multiply(t),
        );
        let sw = Rect::from_min_size(
            Pos2::new(right - 44. * s, y - 2.0 * s),
            Vec2::new(44.0 * s, 22.0 * s),
        );
        let was = settings.updates.check_on_start;
        toggle_switch(ui, sw, "upd-on-start", &mut settings.updates.check_on_start, t);
        if settings.updates.check_on_start != was {
            settings::save(settings);
        }
        y += 42.0 * s;

        // "Include pre-releases": they count as updates (startup prompt,
        // Update button) and list in their own section below.
        painter.text(
            Pos2::new(x, y + 4.0 * s),
            Align2::LEFT_CENTER,
            "Include pre-releases",
            FontId::proportional(16.0 * s),
            whitesmoke.gamma_multiply(t),
        );
        let sw = sw.translate(Vec2::new(0.0, y - sw.min.y - 2.0 * s));
        let was = settings.updates.include_prereleases;
        toggle_switch(ui, sw, "upd-pre", &mut settings.updates.include_prereleases, t);
        if settings.updates.include_prereleases != was {
            settings::save(settings);
            // The offered update depends on the toggle: check again.
            upd.latest = None;
            if !busy {
                upd.check_rx = Some(updater::spawn_latest(settings.updates.include_prereleases));
            }
            ui.ctx().request_repaint();
        }
        y += 42.0 * s;

        // Running job and progress, also shown in the shared overlay.
        if let Some(j) = &upd.job {
            let (stage, frac) = j
                .lock()
                .map(|g| (g.stage.clone(), g.frac))
                .unwrap_or_default();
            painter.text(
                Pos2::new(x, y),
                Align2::LEFT_TOP,
                &stage,
                FontId::proportional(14.0 * s),
                darkgray.gamma_multiply(t),
            );
            let bar = Rect::from_min_size(
                Pos2::new(x, y + 24.0 * s),
                Vec2::new(400.0 * s, 2.0 * s),
            );
            painter.rect_filled(bar, 0, Color32::from_gray(60).gamma_multiply(t));
            painter.rect_filled(
                Rect::from_min_size(
                    bar.min,
                    Vec2::new(bar.width() * frac.clamp(0.0, 1.0), bar.height()),
                ),
                0,
                Color32::from_gray(220).gamma_multiply(t),
            );
            ui.ctx().request_repaint();
            y += 46.0 * s;
        }

        ui.set_min_height(y - panel.top() + 16. * s);
        if pane == SettingsPane::Left { return; }
    }

    // Section headers + rules: "RELEASES", and "PRE-RELEASES" while
    // they are included.
    let header = |y: &mut f32, title: &str| {
        painter.text(
            Pos2::new(x, *y),
            Align2::LEFT_TOP,
            title,
            FontId::proportional(13.0 * s),
            darkgray.gamma_multiply(t),
        );
        *y += 24.0 * s;
        painter.line_segment(
            [Pos2::new(x, *y), Pos2::new(right, *y)],
            Stroke::new(1.0, Color32::from_gray(45).gamma_multiply(t)),
        );
        *y += 12.0 * s;
    };
    let status = |y: f32, text: &str, color: Color32| {
        painter.text(
            Pos2::new(x, y + 8.0 * s),
            Align2::LEFT_TOP,
            text,
            FontId::proportional(14.0 * s),
            color.gamma_multiply(t),
        );
    };
    header(&mut y, "RELEASES");
    ui.set_min_height(y - panel.top() + 96. * s);

    if let Some(err) = &upd.rels_err {
        status(y, &format!("Couldn't fetch releases: {err}"), Color32::from_rgb(0xE0, 0x70, 0x70));
        let (clicked, _) = flat_button(
            ui,
            Pos2::new(x, y + 40.0 * s),
            "Retry",
            s,
            upd.rels_rx.is_none(),
            gray,
            Color32::WHITE,
            t,
        );
        if clicked {
            upd.rels_err = None;
            upd.rels_rx = Some(updater::spawn_list());
        }
        return;
    }
    let Some(releases) = &upd.releases else {
        status(y, "Fetching releases…", darkgray);
        return;
    };
    let include_pre = settings.updates.include_prereleases;
    let all = updater::sorted_newest_first(releases);
    let (pre, stable): (Vec<_>, Vec<_>) = all.into_iter().partition(|r| r.prerelease);

    // Scroll the whole history, including older builds and pre-releases.
    let row_h = 38. * s;
    let mut picked = None;
    if stable.is_empty() {
        status(y, "No releases published yet.", darkgray);
        y += row_h;
    } else {
        picked = release_list(ui, &painter, &stable, (x, right), &mut y, (cur, busy), s, t);
    }
    if include_pre {
        y += 12.0 * s;
        header(&mut y, "PRE-RELEASES");
        if pre.is_empty() {
            status(y, "No pre-releases published.", darkgray);
        } else if let Some(r) =
            release_list(ui, &painter, &pre, (x, right), &mut y, (cur, busy), s, t)
        {
            picked = Some(r);
        }
    }
    ui.set_min_height(y - panel.top() + 18. * s);
    if let Some(rel) = picked {
        upd.job = Some(updater::start(rel));
        upd.open = true;
    }
}

fn release_list(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    rels: &[updater::Release],
    (x, right): (f32, f32),
    y: &mut f32,
    (cur, busy): (&str, bool),
    s: f32,
    t: f32,
) -> Option<updater::Release> {
    let whitesmoke = Color32::from_rgb(0xF5, 0xF5, 0xF5);
    let darkgray = Color32::from_gray(0xA9);
    let gray = Color32::from_gray(0x3C);
    let row_h = 38.0 * s;
    let tag_f = FontId::proportional(15.0 * s);
    let meta_f = FontId::proportional(12.0 * s);
    // Right-aligned row buttons need the width up front — same math
    // flat_button uses (text + 30*s padding).
    let btn_w = |label: &str| -> f32 {
        painter
            .layout_no_wrap(label.to_string(), FontId::proportional(14.0 * s), Color32::WHITE)
            .rect
            .width()
            + 30.0 * s
    };
    let mut picked = None;
    for rel in rels {
        let cy = *y + row_h / 2.0;
        let mut tx = x;
        let trect = painter.text(
            Pos2::new(tx, cy - 8.0 * s),
            Align2::LEFT_TOP,
            &rel.tag,
            tag_f.clone(),
            whitesmoke.gamma_multiply(t),
        );
        tx += trect.width() + 10.0 * s;
        if rel.prerelease {
            // Small "PRE" chip.
            let pw = painter
                .layout_no_wrap("PRE".to_string(), FontId::proportional(10.0 * s), Color32::WHITE)
                .rect
                .width()
                + 10.0 * s;
            let chip = Rect::from_min_size(Pos2::new(tx, cy - 9.0 * s), Vec2::new(pw, 16.0 * s));
            painter.rect_filled(
                chip,
                CornerRadius::same((7.0 * s).round() as u8),
                Color32::from_rgb(0x2A, 0x4A, 0x6A).gamma_multiply(t),
            );
            painter.text(
                chip.center(),
                Align2::CENTER_CENTER,
                "PRE",
                FontId::proportional(10.0 * s),
                Color32::from_rgb(0x9C, 0xC8, 0xFF).gamma_multiply(t),
            );
            tx += pw + 10.0 * s;
        }
        painter.text(
            Pos2::new(tx, cy - 6.0 * s),
            Align2::LEFT_TOP,
            &rel.date,
            meta_f.clone(),
            darkgray.gamma_multiply(t),
        );

        // Right-aligned action.
        let (label, enabled, bg, fg) = match updater::version_cmp(&rel.tag, cur) {
            std::cmp::Ordering::Equal => ("Installed", false, gray, Color32::WHITE),
            std::cmp::Ordering::Greater => ("Update", !busy, Color32::GOLD, Color32::BLACK),
            std::cmp::Ordering::Less => ("Revert", !busy, gray, Color32::WHITE),
        };
        // Scoped per release tag — several rows can all say "Update".
        let clicked = ui
            .push_id(&rel.tag, |ui| {
                flat_button(
                    ui,
                    Pos2::new(right - btn_w(label), cy - 15.0 * s),
                    label,
                    s,
                    enabled,
                    bg,
                    fg,
                    t,
                )
                .0
            })
            .inner;
        if clicked {
            picked = Some(rel.clone());
        }
        *y += row_h;
        painter.line_segment(
            [Pos2::new(x, *y), Pos2::new(right, *y)],
            Stroke::new(1.0, Color32::from_gray(38).gamma_multiply(t)),
        );
    }
    picked
}

#[cfg(test)]
mod tests {
    #[test]
    fn floating_glass_uses_the_content_width_without_a_fake_interface_preview() {
        let mut emu = emulation::EmuView::new();
        let mut transport = transport::Transport::new();
        let mut settings = settings::Settings::default();
        let mut updates = AppUpd { releases: Some(vec![]), ..Default::default() };
        for width in [568., 1190., 1500., 2400.] {
            let ctx = egui::Context::default();
            let rect = Rect::from_min_size(Pos2::new(0., 60.), Vec2::new(width, 960.));
            for page in [0, 1, 2, 3, 4] {
                let mut tab = page;
                let mut open = true;
                let out = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
                    settings_overlay(ui, rect, 1., None, &mut tab, &mut open, &mut settings,
                        &mut transport, &mut emu, &mut updates, &[], 1., 50., None);
                });
                let pos = |text| out.shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(label) if label.galley.text() == text => Some(label.pos),
                    _ => None,
                });
                if page == 0 { assert!(pos("Live preview").is_none()); }
                if width >= 1190. {
                    let (left, right) = match page {
                        0 => ("UI size", "Effects"),
                        1 => ("Consoles", "HANDLERS"),
                        2 => ("AES Oxide", "RELEASES"),
                        3 => ("Spectrum", "ReplayGain / Normalization"),
                        _ => ("View Mode", "Live preview"),
                    };
                    let start = pos(left).unwrap_or_else(|| panic!("missing {left} on {width}"));
                    let end = pos(right).unwrap_or_else(|| panic!("missing {right} on {width}"));
                    assert!(start.x < width * 0.18 && end.x >= width * 0.37,
                        "page {page} at {width} placed at {start:?} and {end:?}");
                }
            }
        }
    }

    #[test]
    fn auto_fits_library_and_manual_zoom_survives_restart() {
        for (w, h, dpi, percent) in [
            (1275., 815., 1., 49.), (1280., 720., 1., 48.), (960., 600., 1., 48.),
            (1920., 1080., 1., 65.), (1920., 1080., 1.5, 43.),
            (2664., 1878., 3., 38.), (3840., 2160., 2., 65.), (3840., 2160., 1., 100.)
        ] {
            let size = Vec2::new(w, h) / dpi;
            assert_eq!(auto_ui_percent(size, dpi), percent);
            let zoom = percent / 100.;
            // Even the default 960×600 shell leaves space for a centered
            // cover, the offset, the title and the bottom shelf.
            let room = size.y / zoom - TITLE_BAR_HEIGHT - 84. - ALBUM_ROW_H - ALBUM_ROW_MARGIN_BOTTOM;
            assert!(room >= 810., "{size:?} at {dpi}");
        }
        let load = |raw: &str, dpi| {
            let mut cfg: settings::Ui = serde_json::from_str(raw).unwrap();
            migrate_ui_scale(&mut cfg, dpi);
            cfg
        };
        assert_eq!(load("{}", 2.).scale_percent, None);
        assert_eq!(load(r#"{"ScaleFactor":1.5,"ScaleManual":1.0}"#, 1.).scale_percent, None);
        let mut cfg = load(r#"{"ScaleFactor":2.65,"ScaleManual":1.325}"#, 3.);
        assert!((cfg.scale_percent.unwrap() - 100. / 2.65).abs() < 0.001);
        assert_eq!(load(&serde_json::to_string(&cfg).unwrap(), 1.).scale_percent, cfg.scale_percent);
        cfg.scale_percent = Some(100.);
        assert_eq!(load(&serde_json::to_string(&cfg).unwrap(), 2.).scale_percent, Some(100.));
        cfg.scale_percent = None;
        assert_eq!(load(&serde_json::to_string(&cfg).unwrap(), 3.).scale_percent, None);
    }

    #[test]
    fn shader_preview_fits_under_selector_and_skips_scrolled_out_frames() {
        for (w, h) in [(1500., 930.), (2400., 1220.), (800., 580.)] {
            let ctx = egui::Context::default();
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
            let mut settings = settings::Settings::default();
            let mut sample = None;
            let out = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
                sample = ui_tab_effects(ui, rect, 1., &mut settings, &[], 1., 55.);
            });
            if w < 1000. {
                assert!(sample.is_none());
            } else {
                let p = sample.expect("missing ShaderToy preview");
                let label = out.shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == "Current" => Some(t.visual_bounding_rect()),
                    _ => None,
                }).unwrap();
                assert!(p.clip.contains_rect(p.rect) && p.rect.top() > label.bottom());
                assert!((p.rect.aspect_ratio() - rect.aspect_ratio()).abs() < 0.001);
            }
        }
    }

    #[test]
    fn scale_slider_grows_to_the_right_and_reset_restores_auto() {
        let ctx = egui::Context::default();
        let mut settings = settings::Settings::default();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(550., 780.));
        let mut click = |pos| {
            for pressed in [None, Some(true), Some(false)] {
                let mut events = vec![egui::Event::PointerMoved(pos)];
                if let Some(pressed) = pressed {
                    events.push(egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed,
                        modifiers: egui::Modifiers::NONE });
                }
                let _ = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), events, ..Default::default() },
                    |ui| { ui_tab_effects(ui, rect, 1., &mut settings, &[], 1., 49.); });
            }
            settings.ui.scale_percent
        };
        let left = click(Pos2::new(50., 165.)).unwrap();
        let right = click(Pos2::new(369., 165.)).unwrap();
        assert!(left < right);
        assert_eq!(right, 100.);
        assert_eq!(click(Pos2::new(450., 110.)), None);
    }

    #[test]
    fn settings_stack_tint_and_custom_cursor_and_toggle_independently() {
        let ctx = egui::Context::default();
        icons::install_pointer(&ctx);
        let mut settings = settings::Settings::default();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(550., 1100.));
        let frame = |settings: &mut settings::Settings, events| {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), events,
                ..Default::default() }, |ui| {
                ui_tab_effects(ui, rect, 1., settings, &[], 1., 100.);
            });
            out.textures_delta.clear();
            out
        };
        let out = frame(&mut settings, vec![]);
        let label = |name| out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == name => Some(t.visual_bounding_rect()),
            _ => None,
        }).unwrap();
        let title = label("Animate title");
        let tint = label("Song tint");
        let cursor = label("Custom cursor");
        assert!(title.bottom() < tint.top() && tint.bottom() < cursor.top());
        assert!((title.left() - tint.left()).abs() < 2.);
        let click_toggle = |settings: &mut settings::Settings, row: Rect| {
            let pos = row.right_center() + Vec2::X * 30.;
            let _ = frame(settings, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                let _ = frame(settings, vec![egui::Event::PointerButton {
                    pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
                }]);
            }
        };
        click_toggle(&mut settings, cursor);
        assert!(!settings.ui.custom_cursor);
        assert!(settings.effects.song_tint);
        #[cfg(windows)]
        {
            let tray = label("Minimize to tray");
            assert!(cursor.bottom() < tray.top() && tray.bottom() < label("Albums").top());
            let before = settings.emulation.remote_to_tray;
            click_toggle(&mut settings, tray);
            assert_eq!(settings.emulation.remote_to_tray, !before);
            assert!(!settings.ui.custom_cursor);
        }
    }

    #[test]
    fn resize_grip_follows_press_origin_through_title_drag() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(900., 600.));
        let frame = |pos, pressed: Option<bool>| {
            let mut events = vec![egui::Event::PointerMoved(pos)];
            if let Some(pressed) = pressed {
                events.push(egui::Event::PointerButton {
                    pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
                });
            }
            let mut dir = None;
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), events, ..Default::default() },
                |_| dir = resize_direction(&ctx, rect, false, None));
            out.textures_delta.clear();
            dir
        };
        let title = Pos2::new(250., 25.);
        let corner = Pos2::new(1., 1.);
        assert_eq!(frame(title, Some(true)), None);
        assert_eq!(frame(corner, None), None);
        assert_eq!(frame(corner, Some(false)), Some(ResizeDirection::NorthWest));
        assert_eq!(frame(corner, Some(true)), Some(ResizeDirection::NorthWest));
        assert_eq!(frame(title, None), Some(ResizeDirection::NorthWest));
    }

    #[test]
    fn music_views_keep_spectrum_in_carousel_and_respect_palette() {
        let ctx = egui::Context::default();
        let mut carousel = carousel::Carousel::new();
        let tracks: Vec<_> = (0..35).map(|i| std::path::PathBuf::from(format!("track{i}.mp3"))).collect();
        carousel.add_files(&tracks);
        let mut row = album_row::AlbumRow::new();
        let mut bar = waveform_bar::WaveformBar::new();
        let mut controls = transport::Transport::new();
        let mut spectrum = spectrum_bar::SpectrumBar::new();
        let mut cfg = settings::Spectrum::default();
        cfg.gradient = [[0, 0, 255]; 5];
        spectrum.update(None, 0.016, &cfg);
        let mut eq = settings::Equalizer::default();
        for (layout, cover, width) in [(0, true, 1800.), (0, false, 1800.), (3, true, 1800.),
            (1, true, 1800.), (2, true, 1800.), (0, true, 880.)] {
            controls.cover_layout = layout;
            controls.equalizer_open = !controls.equalizer_open;
            cfg.cover_colors = cover;
            let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 1200.));
            let mut frame = || {
                let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(area), ..Default::default() }, |ui| {
                    music_view(ui, area, 1., true, egui::TextureId::default(), &mut vec![], &mut row, &mut carousel, None,
                        Some(&tracks[0]), None, None, false, &[0.4; 64], false, &mut bar, &mut controls,
                        &spectrum, &cfg, &settings::Carousel::default(), &mut eq,
                        Some(&[Color32::RED]), Color32::WHITE, &mut Default::default(),
                        &mut Default::default(), 0, 1., false, false, false);
                });
                out.textures_delta.clear();
                (out, carousel.layout_weight(carousel::Mode::Carousel))
            };
            let (mut out, mut weight) = frame();
            if layout == 3 {
                assert_eq!(weight, 1., "outgoing carousel starts fully visible");
                (out, weight) = frame();
                assert!(weight > 0. && weight < 1.);
                let fading = Color32::RED.gamma_multiply(0.17 * weight);
                assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill == fading)));
            }
            for _ in 0..24 {
                (out, weight) = frame();
            }
            assert_eq!(weight, if layout == 0 { 1. } else { 0. });
            let expected = if cover { Color32::RED } else { Color32::BLUE }.gamma_multiply(0.17);
            let bars: Vec<_> = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == expected => Some(r.rect.center().x),
                _ => None,
            }).collect();
            if layout == 0 {
                assert!(bars.iter().any(|&x| x < width * 0.25));
                assert!(bars.iter().any(|&x| x > width * 0.75));
                assert!(bars.iter().any(|&x| (x - width * 0.5).abs() < 10.));
                assert!(bars.iter().any(|&x| x < 6.) && bars.iter().any(|&x| x > width - 6.));
            } else {
                assert!(bars.is_empty());
            }
        }
    }

    use super::*;

    #[test]
    fn updates_history_and_preferences_use_separate_columns() {
        let ctx = egui::Context::default();
        let mut settings = settings::Settings::default();
        let mut upd = AppUpd { releases: Some(vec![]), ..Default::default() };
        for w in [550., 1380.] {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, 850.));
            let out = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
                ui_tab_updates(ui, rect, 1., &mut upd, &mut settings, 1.);
            });
            let pos = |text| out.shapes.iter().find_map(|s| match &s.shape {
                Shape::Text(label) if label.galley.text() == text => Some(label.pos),
                _ => None,
            }).unwrap();
            let history = pos("RELEASES");
            let title = pos("AES Oxide");
            if w > 1000. { assert!(history.x > title.x + 450.); }
            else { assert!(history.y > title.y + 200.); }
        }
    }

    /// Mini mode launches with the WINDOW at the mini's size — the
    /// ghost-parent subsurface (full-size transparent toplevel, seen as
    /// a big "box" around the player) is opt-in only.
    #[test]
    fn mini_launches_at_mini_size_without_subsurface() {
        let mut w = settings::Window::default();
        w.mini = true;
        w.mini_width = 420.0;
        w.mini_height = 560.0;
        w.width = 1600.0;
        w.height = 1000.0;
        let (inner, min, _) = initial_window_geometry(&w, false);
        assert_eq!(inner, Vec2::new(420.0, 560.0));
        assert_eq!(min, mini::MIN_SIZE);
        let (inner, ..) = initial_window_geometry(&w, true);
        assert_eq!(inner, Vec2::new(1600.0, 1000.0), "subsurface keeps the parent normal");
        w.mini = false;
        assert_eq!(initial_window_geometry(&w, false).0, Vec2::new(1600.0, 1000.0));
    }

    /// A late Wayland resize must not write the normal window's size
    /// into the mini slot (and vice versa) after a switch.
    #[test]
    fn switch_does_not_persist_the_old_shell_size() {
        let normal = Vec2::new(1600.0, 1000.0);
        let mini = Vec2::new(420.0, 560.0);
        // Just switched to mini, window still normal-sized: hold.
        assert!(!size_mirror_ready(normal, mini, normal, Some(0.6)));
        // Resize landed: mirror again.
        assert!(size_mirror_ready(mini, mini, normal, Some(0.7)));
        // Compositor settled on another size: accept it eventually.
        assert!(size_mirror_ready(Vec2::new(500.0, 560.0), mini, normal, Some(1.6)));
        // No switch pending: user resizes always persist.
        assert!(size_mirror_ready(Vec2::new(900.0, 700.0), normal, normal, None));
    }

    /// Linux report (KDE/Wayland): the compositor ignored the switch's
    /// resize, and after 1.5 s the mirror wrote the old shell's size
    /// into the new slot — mini and full then shared one size. A window
    /// still at the old size is never mirrored, however long it waits;
    /// a size the user drags to is.
    #[test]
    fn ignored_switch_resize_keeps_both_slots() {
        let normal = Vec2::new(1600.0, 1000.0);
        let mini = Vec2::new(420.0, 560.0);
        assert!(!size_mirror_ready(mini, normal, mini, Some(1.6)));
        assert!(!size_mirror_ready(mini, normal, mini, Some(60.0)));
        assert!(size_mirror_ready(Vec2::new(1200.0, 800.0), normal, mini, Some(60.0)));
    }

    /// The lost resize is sent again until the window has the target
    /// size (winit drops it while the window is maximized or tiled).
    #[test]
    fn switch_resize_is_resent_until_applied() {
        let normal = Vec2::new(1600.0, 1000.0);
        let mini = Vec2::new(420.0, 560.0);
        assert!(switch_resend_due(mini, normal, 0.5, 0.3));
        assert!(!switch_resend_due(mini, normal, 0.5, 0.1), "paced");
        assert!(!switch_resend_due(normal, normal, 0.5, 0.3), "applied");
        assert!(!switch_resend_due(mini, normal, 3.5, 0.3), "gives up");
    }

    #[test]
    fn wayland_switch_survives_late_mini_configure() {
        let mini = Vec2::new(510.0, 620.0);
        let full = Vec2::new(1280.0, 800.0);
        let min = Vec2::new(360.0, 260.0);
        let now = std::time::Instant::now();
        let mut pending = SwitchSettle {
            at: now, sent: now, from: mini, resize: true,
            wayland: true, saw_target: false, floor: SwitchFloor::Normal,
        };
        assert!(!pending.ready(full, full, 0.02));
        assert!(!pending.ready(mini, full, 0.45));
        assert_eq!(pending.retry_min(mini, full, min, 0.45), full);
        pending.floor = SwitchFloor::Raised;
        assert_eq!(pending.retry_min(mini, full, min, 0.7), min);
        pending.floor = SwitchFloor::Restored;
        assert_eq!(pending.retry_min(mini, full, min, 0.8), min);
        assert!(pending.ready(Vec2::new(940.0, 700.0), full, 0.8));
        assert!(!pending.ready(mini, full, 5.0));
        assert!(pending.ready(full, full, 5.1));
        pending.floor = SwitchFloor::Normal;
        pending.wayland = false;
        assert!(pending.ready(full, full, 0.02));
        assert_eq!(pending.retry_min(mini, full, min, 0.45), min);
    }

    /// The switch veil lifts only once the window has the target size
    /// (Wayland feeds the surface size; it used to lift instantly).
    #[test]
    fn switch_waits_for_the_target_size() {
        let mini = Vec2::new(420.0, 560.0);
        assert!(!switch_size_applied(Vec2::new(1600.0, 1000.0), mini));
        assert!(switch_size_applied(Vec2::new(421.5, 558.0), mini));
    }

    /// Settings TextBoxes: the editable field stays inside the ONE
    /// painted box (the old default-framed TextEdit overflowed it into
    /// the button row) and still takes typing.
    #[test]
    fn settings_text_box_stays_inside_its_frame() {
        let ctx = egui::Context::default();
        let boxr = Rect::from_min_size(egui::pos2(20.0, 40.0), egui::vec2(400.0, 26.0));
        let mut text = String::new();
        let mut field = Rect::NOTHING;
        for events in [vec![], vec![egui::Event::Text("C:/x.exe".into())]] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 200.0))),
                focused: true,
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let painter = ui.painter().clone();
                let r = settings_text_box(
                    ui,
                    &painter,
                    boxr,
                    &mut text,
                    Some("Path to xenia.exe"),
                    egui::FontId::proportional(14.0),
                    Some(Color32::from_gray(43)),
                    Color32::from_gray(105),
                    1.0,
                    1.0,
                );
                r.request_focus();
                field = r.rect;
            });
            output.textures_delta.clear();
        }
        assert!(boxr.contains_rect(field), "field {field:?} escapes box {boxr:?}");
        assert_eq!(text, "C:/x.exe");
    }

    /// A staged palette must promote only once the track is audibly
    /// playing — not at open() (a stream spends seconds resolving and
    /// buffering while the previous song still sounds).
    #[test]
    fn palette_promotes_only_when_audible() {
        use audio::PlayerState::*;
        // Load applied (gen bumped) but no frames consumed yet → hold.
        assert!(!palette_promote(3, 4, 0.0, Playing, true, 0.5));
        // Audible: gen advanced and the position moved past 0.
        assert!(palette_promote(3, 4, 0.2, Playing, true, 0.5));
        // Same gen → the new source hasn't been applied yet, even if
        // the old track still reports a position.
        assert!(!palette_promote(3, 3, 12.0, Playing, true, 0.5));
        // Load attempted and died: Playing was seen, then Stopped.
        assert!(palette_promote(3, 3, 0.0, Stopped, true, 1.0));
        // A stale Stopped that predates the stage is not a release.
        assert!(!palette_promote(3, 3, 0.0, Stopped, false, 1.0));
        // The armed timeout eventually releases a silent open.
        assert!(palette_promote(3, 3, 0.0, Playing, true, 11.0));
    }


    /// The palette crossfade lerps per channel, clamps mismatched
    /// stop counts, and lands exactly on the target.
    #[test]
    fn palette_fade_lerps_and_lands() {
        let a = vec![Color32::from_rgb(0, 0, 0)];
        let b = vec![Color32::from_rgb(200, 100, 50), Color32::from_rgb(40, 40, 40)];
        let mid = lerp_palette(&a, &b, 0.5);
        // Shorter side clamps to its last stop (100,50 → a[0] = black).
        assert_eq!(mid.len(), 2);
        assert_eq!(mid[0], Color32::from_rgb(100, 50, 25));
        // t=1 lands exactly on the target.
        let end = lerp_palette(&a, &b, 1.0);
        assert_eq!(end, b);
        // Empty sides pass through.
        assert_eq!(lerp_palette(&[], &b, 0.5), b);
    }

    #[test]
    fn album_toolbars_stay_below_tiles_during_collapse() {
        let area = Rect::from_min_size(Pos2::new(30., 70.), Vec2::new(1400., 900.));
        for h in [76., 84.] {
            let (above, footer) = split_footer(area, h);
            assert_eq!(footer.bottom(), area.bottom());
            assert_eq!(above.bottom(), footer.top());
            let row = album_row_rect(above, 1.);
            assert_eq!(row.bottom() + ALBUM_ROW_MARGIN_BOTTOM, footer.top());
            for t in [0., 0.5, 1.] {
                let top = footer.top() - (footer.top() - row.top()) * t;
                let visible = row.translate(Vec2::Y * (top - row.top())).intersect(above);
                assert!(visible.bottom() <= footer.top());
            }
        }
        assert_eq!(split_footer(area, 0.).0, area);
    }

    /// Regression: opening a different album while a track plays used
    /// to recolor the spectrum/mini header with the new album's first
    /// cover — the loaded element's palette must own the UI until the
    /// next track starts.
    #[test]
    fn album_open_palette_yields_to_loaded_track() {
        // Album still loaded + no track → the album palette applies.
        assert!(album_palette_applies(true, false));
        // A loaded/playing track keeps its palette across switches.
        assert!(!album_palette_applies(true, true));
        assert!(!album_palette_applies(false, true));
        // Stale worker result for a replaced album → never applies.
        assert!(!album_palette_applies(false, false));
    }

    #[test]
    fn new_album_keeps_its_position_and_title_across_reload() {
        let mut albums = vec![
            library::Album::placeholder("first"), library::Album::placeholder("hidden"),
            library::Album::placeholder("third"), library::Album::placeholder("last"),
        ];
        let mut lib = settings::Library::default();
        let (dir, _) = create_virtual_album(&mut albums, &mut lib, Some("third"));
        assert_eq!(lib.album_order, ["first", "hidden", "third", dir.as_str(), "last"]);
        assert_eq!(lib.cached_albums, lib.album_order);
        let mut c = carousel::Carousel::new();
        c.open(&albums[3], &[], &[]);
        apply_album_rename(&dir, "  Jazz  ", &mut albums, &mut c, &mut lib);
        assert_eq!(albums[3].title, "Jazz");
        assert_eq!(c.album_title(), "Jazz");
        let lib: settings::Library = serde_json::from_str(&serde_json::to_string(&lib).unwrap()).unwrap();
        assert_eq!(lib.virtual_albums[0].title, "Jazz");
        assert_eq!(lib.cached_albums[3], dir);
        let mut restored = Vec::new();
        merge_virtual_albums(&mut restored, &lib);
        assert_eq!(restored[0].title, "Jazz");
    }

    #[test]
    fn added_stream_titles_land_even_when_lookups_finish_out_of_order() {
        let mut c = carousel::Carousel::new();
        c.open(&library::Album::virtual_album("apl://mix", "Mix".into(), &[]), &[], &[]);
        let a = c.add_url("https://youtu.be/PiwDxH2HgIM?t=5").unwrap();
        let b = c.add_url("https://example.com/radio.pls").unwrap();
        let (tx1, first) = std::sync::mpsc::channel();
        let (tx2, second) = std::sync::mpsc::channel();
        let mut pending = vec![first, second];
        let info = |title: &str| library::TrackInfo {
            title: title.into(), artist: "artist".into(), album: "Mix".into(),
            number: None, duration: None, cover_url: None,
        };
        tx2.send(vec![(b.clone(), info("Radio"))]).unwrap();
        drop(tx2);
        drain_item_info(&mut pending, |path, data| c.apply_info(&path, &data));
        assert_eq!(pending.len(), 1);
        assert_eq!(c.display_for(&b).0, "Radio");
        tx1.send(vec![(a.clone(), info("Song"))]).unwrap();
        drop(tx1);
        drain_item_info(&mut pending, |path, data| c.apply_info(&path, &data));
        assert!(pending.is_empty());
        assert_eq!(c.display_for(&a).0, "Song");
    }

    /// Regression: `row_action = ra` used to overwrite the confirmed
    /// `DeleteAlbum` the delete prompt re-injected, because the view
    /// returns `Action::None` on idle frames — Confirm deleted nothing.
    #[test]
    fn confirmed_album_delete_survives_idle_frame() {
        let pending = album_row::Action::DeleteAlbum(vec!["d:/games".into()]);
        let merged = or_row_action(pending, album_row::Action::None);
        assert!(matches!(
            merged,
            album_row::Action::DeleteAlbum(d) if d == ["d:/games"]
        ));
    }

    /// The Proportional fallback chain must cover the scripts that
    /// show up in streamed/YouTube titles — CJK kana/kanji, Hangul,
    /// fullwidth forms, and the Mathematical Alphanumeric block
    /// ("𝗕𝗔𝗖𝗞 𝗧𝗢 𝟭𝟵𝟵𝟬𝘀" — the actual title that rendered as tofu
    /// boxes because no chain font covered U+1D400+). Checks the real
    /// `app_font_definitions` data through skrifa charmaps; egui's
    /// `has_glyph` can't be used here (a face that also owns the
    /// family's replacement char reports false for every glyph).
    #[cfg(windows)]
    #[test]
    fn fallback_fonts_cover_streamed_title_ranges() {
        use skrifa::MetadataProvider;
        let defs = app_font_definitions();
        let names = defs
            .families
            .get(&egui::FontFamily::Proportional)
            .expect("Proportional family must exist");
        // Machines without the Windows fonts (CI/other OS) skip.
        if !names.iter().any(|n| n == "yu-gothic") {
            return;
        }
        let covers = |c: char| {
            names.iter().any(|name| {
                defs.font_data.get(name).is_some_and(|d| {
                    skrifa::FontRef::from_index(d.font.as_ref().as_ref(), d.index).is_ok_and(|f| {
                        f.charmap().map(c).is_some_and(|g| g != skrifa::GlyphId::NOTDEF)
                    })
                })
            })
        };
        for (c, label) in [
            ('あ', "hiragana"),
            ('ア', "katakana"),
            ('日', "kanji"),
            ('한', "hangul"),
            ('中', "chinese"),
            ('Ａ', "fullwidth latin"),
            ('･', "halfwidth katakana"),
            ('𝗕', "math sans-serif bold"),
            ('𝟭', "math sans-serif bold digit"),
            ('🎵', "emoji"),
            ('♪', "music note"),
        ] {
            assert!(covers(c), "no fallback font covers {label} U+{:04X}", c as u32);
        }
    }

    /// A real action from the current frame still wins over a pending
    /// one — the merge only protects against the idle result.
    #[test]
    fn frame_action_beats_pending() {
        let merged = or_row_action(
            album_row::Action::DeleteAlbum(vec!["a".into()]),
            album_row::Action::Opened("b".into()),
        );
        assert!(matches!(merged, album_row::Action::Opened(ref d) if d == "b"));
    }

    /// The dead play button regression: with no player (or a stopped
    /// one) the button must start something — the loaded album's
    /// first item when one is open, else the first album opens.
    #[test]
    fn play_fallback_ladder() {
        let mut car = carousel::Carousel::new();
        let row = album_row::AlbumRow::new();
        let albums = vec![
            library::Album::placeholder("a"),
            library::Album::placeholder("b"),
        ];
        // Nothing loaded -> open the first album.
        assert!(matches!(
            play_fallback(&car, &row, &albums),
            Some(PlayFallback::OpenAlbum(0))
        ));
        // Empty library -> nothing to do.
        assert!(matches!(play_fallback(&car, &row, &[]), None));
        // An album is open -> its first item plays directly.
        let mut a = library::Album::placeholder("x");
        a.tracks = vec![
            std::path::PathBuf::from("x/t1.mp3"),
            std::path::PathBuf::from("x/t2.mp3"),
        ];
        car.open(&a, &[], &[]);
        assert!(matches!(
            play_fallback(&car, &row, &albums),
            Some(PlayFallback::Track(t)) if t == std::path::PathBuf::from("x/t1.mp3")
        ));
    }

    #[test]
    fn song_tint_resets_even_with_cached_artwork() {
        use audio::PlayerState::*;
        let ctx = egui::Context::default();
        for state in [Some(Playing), Some(Paused), Some(Stopped), Some(Playing), Some(Finished), None] {
            set_song_tint(&ctx, active_cover_color(true, state, Some(Color32::GOLD)));
            assert_eq!(song_tint(&ctx).is_some(), matches!(state, Some(Playing | Paused)));
        }
        assert_eq!(active_cover_color(true, Some(Playing), None), None);
        for state in [Playing, Paused] {
            assert_eq!(active_cover_color(false, Some(state), Some(Color32::GOLD)), None);
        }
    }

    #[test]
    fn settings_slide_paints_both_pages_between_arrow_click_and_settle() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1500., 960.));
        let next = rect.right_center() - Vec2::X * 36.;
        let mut emu = emulation::EmuView::new();
        let mut transport = transport::Transport::new();
        let mut settings = settings::Settings::default();
        let mut updates = AppUpd { releases: Some(vec![]), ..Default::default() };
        let (mut tab, mut open) = (0, true);
        let mut draw = |time, click: Option<bool>| {
            let mut events = vec![egui::Event::PointerMoved(next)];
            if let Some(pressed) = click {
                events.push(egui::Event::PointerButton { pos: next, button: PointerButton::Primary,
                    pressed, modifiers: egui::Modifiers::NONE });
            }
            let out = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), time: Some(time), events,
                ..Default::default() }, |ui| {
                settings_overlay(ui, rect, 1., None, &mut tab, &mut open, &mut settings,
                    &mut transport, &mut emu, &mut updates, &[], 1., 50., None);
            });
            let x = |name| out.shapes.iter().find_map(|s| match &s.shape {
                Shape::Text(label) if label.galley.text() == name => Some(label.pos.x),
                _ => None,
            });
            (x("Effects"), x("Consoles"))
        };
        let first = draw(0., None);
        draw(0.01, Some(true));
        assert_eq!(draw(0.02, Some(false)), first);
        let mid = draw(0.065, None);
        let end = draw(0.32, None);
        assert!(mid.0.unwrap() < first.0.unwrap());
        assert!(mid.1.unwrap() > end.1.unwrap());
        assert!(first.1.is_none() && end.0.is_none());
        assert_eq!(tab, EMU_SETTINGS_TAB);
    }

    #[test]
    fn settings_slide_wraps_and_retargets_without_jumping() {
        for mini in [false, true] {
            let pages = settings_pages(mini);
            let last = pages.len() - 1;
            let mut slide = SettingsSlide::default();
            slide.step(1., 1);
            let visible = |index, offset| visible_settings(pages, index, offset).collect::<Vec<_>>();
            assert_eq!(visible(0, slide.offset(1.)), vec![(pages[last], 0.)]);
            let halfway = slide.offset(1.13);
            assert!((halfway - 0.125).abs() < 0.001);
            let before = visible(0, halfway);
            assert_eq!(before, vec![(pages[last], -0.875), (0, 0.125)]);
            let mut forward = slide;
            forward.step(1.13, 1);
            assert_eq!(visible(1, forward.offset(1.13)), before);
            slide.step(1.13, -1);
            assert_eq!(visible(last, slide.offset(1.13)), before);
            assert_eq!(visible(last, slide.offset(1.4)), vec![(pages[last], 0.)]);
        }
    }

    #[test]
    fn settings_cover_content_and_arrows_reach_every_page() {
        for (size, mini) in [(Vec2::new(1275., 745.), false), (Vec2::new(440., 360.), true)] {
            let ctx = egui::Context::default();
            let panel = Rect::from_min_size(Pos2::new(14., 57.), size);
            let scale = (panel.width() / 520.).min(1.);
            let mut tab = 0;
            let mut open = true;
            let mut click = |pos: Pos2| {
                for pressed in [None, Some(true), Some(false)] {
                    let mut events = vec![egui::Event::PointerMoved(pos)];
                    if let Some(pressed) = pressed {
                        events.push(egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed,
                            modifiers: egui::Modifiers::NONE });
                    }
                    let out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                        settings_backdrop(ui.painter(), panel, Some(Color32::GOLD));
                        settings_header(ui, panel, scale, 1., Color32::GOLD, mini, &mut tab, &mut open);
                    });
                    assert!(out.shapes.iter().any(|shape| matches!(&shape.shape, Shape::Rect(r)
                        if r.rect == panel && shape.clip_rect == panel && r.fill.a() == 244)));
                }
                (tab, open)
            };
            let c = panel.center_top() + Vec2::Y * 36. * scale;
            let c = if mini { c } else { panel.center() };
            let shift = Vec2::X * if mini { 124. * scale } else { panel.width() * 0.5 - 36. * scale };
            let pages: &[usize] = if mini { &[2, 3, 0] } else { &[1, 2, 3, 4, 0] };
            for &page in pages { assert_eq!(click(c + shift), (page, true)); }
            assert_eq!(click(c - shift), (if mini { 3 } else { 4 }, true));
            assert!(!click(Pos2::new(panel.right() - 40. * scale, panel.top() + 36. * scale)).1);
        }
    }

    /// Same regression for item deletes: a `None` from the view must
    /// not clobber a confirmed `delete_path`.
    #[test]
    fn confirmed_item_delete_survives_idle_frame() {
        let p = vec![std::path::PathBuf::from("x.mp3")];
        assert_eq!(or_pending(Some(p.clone()), None), Some(p));
    }

    /// A fresh delete request in the same frame takes precedence.
    #[test]
    fn frame_items_beat_pending() {
        let a = vec![std::path::PathBuf::from("a")];
        let b = vec![std::path::PathBuf::from("b")];
        assert_eq!(or_pending(Some(a), Some(b.clone())), Some(b));
    }

    #[test]
    fn home_dock_matches_landscape_proportions_at_high_dpi() {
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(912.,596.));
        let s = dock_scale(area, 1./2.3);
        assert!((0.67..0.69).contains(&(DOCK_WIDTH*s/area.width())));
        assert!(area.height()*(1.-0.844) > DOCK_RESERVE*s);
    }

    #[test]
    fn glass_and_selection_follow_the_track_accent() {
        let ctx = egui::Context::default();
        let icons = icons::load(&ctx);
        for accent in [Some(Color32::GREEN), Some(Color32::MAGENTA), None] {
            let mut out = ctx.run_ui(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1500., 1000.))),
                ..Default::default()
            }, |ui| {
                main_menu(ui, &icons, &mut [1., 0., 0., 0.], true, 1., accent);
            });
            out.textures_delta.clear();
            let mut glass = false;
            let mut selection = false;
            for sh in out.shapes {
                if let Shape::Mesh(m) = sh.shape {
                    assert!(m.is_valid());
                    if m.texture_id == egui::TextureId::default() {
                        let bounds = m.calc_bounds();
                        if bounds.width() > 900. {
                            glass |= m.vertices.iter().any(|v| v.color == settings_accent(accent).gamma_multiply(0.62));
                        } else {
                            let tint = accent.unwrap_or(carousel::oxide::ICE);
                            selection |= m.vertices.iter().any(|v| v.color.a() > 40 &&
                                v.color == tint.gamma_multiply(v.color.a() as f32 / 255.));
                        }
                    }
                }
            }
            assert!(glass && selection, "glass or hover mismatch for {accent:?}");
        }
    }

    #[test]
    fn home_dock_opens_each_view() {
        let ctx = egui::Context::default();
        let icons = icons::load(&ctx);
        for width in [720., 1536.] {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 972.));
            let s = dock_scale(screen, 1.);
            for (i, x) in [-342.,20.,362.].into_iter().enumerate() {
                let pos = screen.center_bottom()+Vec2::new(x,-64.)*s;
                let mut selected = None;
                for press in [None, Some(true), Some(false)] {
                    let mut events = vec![egui::Event::PointerMoved(pos)];
                    if let Some(pressed) = press {
                        events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
                    }
                    let accent = (width > 720.).then_some(Color32::GOLD);
                    let mut frame = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                        selected = main_menu(ui, &icons, &mut [0.;4], true, 1., accent).or(selected);
                    });
                    frame.textures_delta.clear();
                }
                assert_eq!(selected, Some(i));
            }
        }
    }

    #[test]
    fn widget_menu_belongs_only_to_the_interactive_main_view() {
        let main = Nav::Settled(View::Main);
        assert!(main.allows_widget_menu(true, false));
        assert!(!main.allows_widget_menu(false, false));
        assert!(!main.allows_widget_menu(true, true));
        for other in View::SUB_VIEWS {
            assert!(!Nav::Settled(other).allows_widget_menu(true, false));
            for (from, to) in [(View::Main, other), (other, View::Main)] {
                let fade = Nav::Fading { from, to, t: 0.75 };
                assert!(!fade.allows_widget_menu(true, false));
            }
        }
    }

    #[test]
    fn update_dialogs_share_the_close_prompt_glass() {
        let ctx = egui::Context::default();
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(900., 540.));
        for key in ["app-upd", "emu-upd", "shader-upd", "emu-close"] {
            let mut sel = 1;
            let mut out = ctx.run_ui(Default::default(), |ui| {
                confirm_overlay(ui, area, "Update", "Version", "Update", "Skip",
                    &mut sel, 1., 1., true, key);
            });
            out.textures_delta.clear();
            assert!(out.shapes.iter().any(|entry| matches!(&entry.shape,
                egui::Shape::Mesh(mesh) if mesh.calc_bounds().contains(area.center())
                    && mesh.vertices.iter().all(|v| v.color.b() > v.color.r()))));
            assert_eq!(sel, 1);
        }
    }

    /// The prompt stashes the payload while open, releases it exactly
    /// once on confirm, and clears everything on dismiss.
    #[test]
    fn delete_prompt_lifecycle() {
        let ctx = egui::Context::default();
        let mut p = DeletePrompt::default();
        p.request(PendingDelete::Albums(vec!["x".into()]), &ctx);
        assert!(p.open && p.pending.is_some() && p.confirmed.is_none());
        assert_eq!(p.sel, 1); // safe default: Cancel focused

        // What DialogAction::Confirm does at the dialog site.
        p.open = false;
        p.confirmed = p.pending.take();
        assert!(p.pending.is_none());
        assert!(matches!(
            p.confirmed.take(),
            Some(PendingDelete::Albums(d)) if d == ["x"]
        ));
        // Taken once — a second frame sees nothing.
        assert!(p.confirmed.take().is_none());

        p.request(PendingDelete::Items(vec![]), &ctx);
        p.dismiss();
        assert!(!p.open && p.pending.is_none() && p.confirmed.is_none());
    }

    /// The emulator-close prompt defaults to Cancel (it kills the
    /// session, unlike fs_exit), arms the stop exactly once on
    /// confirm, and a re-open clears a stale arm.
    #[test]
    fn emu_close_prompt_lifecycle() {
        let ctx = egui::Context::default();
        let mut p = EmuClosePrompt::default();
        p.begin(&ctx);
        assert!(p.open && !p.pending_stop);
        assert_eq!(p.sel, 1); // safe default: Cancel focused

        // What DialogAction::Confirm does at the dialog site.
        p.open = false;
        p.pending_stop = true;
        assert!(p.pending_stop);
        // The vis-gated consumer clears the arm — the stop fires once.
        p.pending_stop = false;
        assert!(!p.pending_stop);

        // A fresh begin never carries a leftover armed stop.
        p.pending_stop = true;
        p.begin(&ctx);
        assert!(!p.pending_stop && p.open);
    }

    /// The app-exit prompt (main-menu Esc) mirrors emu_close: Cancel
    /// focused by default, the exit arms once on confirm, a fresh
    /// begin clears any stale arm.
    #[test]
    fn app_exit_prompt_lifecycle() {
        let ctx = egui::Context::default();
        let mut p = AppExitPrompt::default();
        p.begin(&ctx);
        assert!(p.open && !p.pending_exit);
        assert_eq!(p.sel, 1); // safe default: Cancel focused

        p.open = false;
        p.pending_exit = true;
        assert!(p.pending_exit);
        // The vis-gated consumer clears the arm — Close fires once.
        p.pending_exit = false;
        assert!(!p.pending_exit);

        p.pending_exit = true;
        p.begin(&ctx);
        assert!(!p.pending_exit && p.open);
    }

    /// Multi-export file naming: identical album titles must not
    /// overwrite each other's .apl — second claims ` (2)`, third ` (3)`.
    #[test]
    fn export_names_dedupe_collisions() {
        let mut used = std::collections::HashSet::new();
        assert_eq!(claim_export_name("Mix", &mut used), "Mix");
        assert_eq!(claim_export_name("Mix", &mut used), "Mix (2)");
        assert_eq!(claim_export_name("Mix", &mut used), "Mix (3)");
        assert_eq!(claim_export_name("Other", &mut used), "Other");
        assert_eq!(used.len(), 4);
    }

    /// "Export All Playlists" covers every album holding url items —
    /// file-only albums never produce an .apl.
    #[test]
    fn exportable_dirs_picks_url_albums() {
        let mk = |dir: &str, url_count: usize| library::Album {
            title: dir.to_string(),
            dir: std::path::PathBuf::from(dir),
            tracks: Vec::new(),
            covers: Vec::new(),
            url_count,
            added: Vec::new(),
        };
        let albums = vec![
            mk("apl://Mix", 3),
            mk("C:/Music/Rock", 0),
            mk("apl://Chill", 12),
        ];
        assert_eq!(exportable_dirs(&albums), ["apl://Mix", "apl://Chill"]);
        assert!(exportable_dirs(&[]).is_empty());
    }

    /// Track-end decision: Repeat-One rewinds, All wraps the queue,
    /// Off stops at the last item, and a playing item that left the
    /// carousel stops rather than latching Finished forever (a latched
    /// Finished with no advance would spin the playback keepalive
    /// while accomplishing nothing).
    #[test]
    fn end_advance_repeats_wraps_and_stops() {
        let mut c = carousel::Carousel::new();
        for u in ["https://a/1", "https://a/2", "https://a/3"] {
            assert!(c.add_url(u).is_some());
        }
        let p = |s: &str| std::path::PathBuf::from(s);
        assert!(matches!(
            end_advance(transport::RepeatMode::One, &c, &p("https://a/2")),
            EndAdvance::Rewind
        ));
        match end_advance(transport::RepeatMode::Off, &c, &p("https://a/1")) {
            EndAdvance::Next(n) => assert_eq!(n, p("https://a/2")),
            _ => panic!("expected next item"),
        }
        assert!(matches!(
            end_advance(transport::RepeatMode::Off, &c, &p("https://a/3")),
            EndAdvance::Stop
        ));
        match end_advance(transport::RepeatMode::All, &c, &p("https://a/3")) {
            EndAdvance::Next(n) => assert_eq!(n, p("https://a/1")),
            _ => panic!("expected wrap to first"),
        }
        assert!(matches!(
            end_advance(transport::RepeatMode::Off, &c, &p("https://gone")),
            EndAdvance::Stop
        ));
    }

    /// The end-check must stay closed while a stream resolve is in
    /// flight or a play is queued — during that window the player's
    /// Finished belongs to the PREVIOUS track, and re-firing it every
    /// tick cascaded the queue to the last item (the Smtve bug).
    #[test]
    fn end_check_stays_closed_during_resolve() {
        assert!(end_check_open(false, false));
        assert!(!end_check_open(true, false));
        assert!(!end_check_open(false, true));
        assert!(!end_check_open(true, true));
    }

    /// After an advance fires, end evaluation stays suppressed while
    /// load_gen sits at the armed value (old source still applied),
    /// and re-opens the moment a NEW source bumps the generation —
    /// the double-skip guard.
    #[test]
    fn end_eval_suppressed_until_new_source_applies() {
        assert!(!end_eval_suppressed(None, 0));
        assert!(end_eval_suppressed(Some(7), 7));
        assert!(!end_eval_suppressed(Some(7), 8));
    }

    /// The keepalive is what keeps logic() ticking while nothing else
    /// schedules repaints (minimized window / view with no per-frame
    /// animation): Playing and Finished must re-arm — Finished
    /// included so the end edge is observed even when it lands
    /// mid-tick; Stopped/Paused/idle must not burn repaints.
    #[test]
    fn playback_keepalive_covers_pending_states() {
        use audio::PlayerState::*;
        assert!(playback_keepalive(Some(Playing), false));
        assert!(playback_keepalive(Some(Finished), false));
        assert!(playback_keepalive(Some(Stopped), true));
        assert!(playback_keepalive(None, true));
        assert!(!playback_keepalive(Some(Stopped), false));
        assert!(!playback_keepalive(Some(Paused), false));
        assert!(!playback_keepalive(None, false));
    }

    /// Compact top bar title: short text passes through untouched,
    /// long text truncates to "…", and multibyte titles never split
    /// a char (would panic on a non-boundary slice).
    #[test]
    fn ellipsize_truncates_on_boundaries() {
        let ctx = egui::Context::default();
        // Fonts only exist after the first frame; the output's
        // texture deltas panic if dropped unhandled — clear them.
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear();
        let painter =
            egui::Painter::new(ctx, egui::LayerId::background(), Rect::EVERYTHING);
        let font = FontId::proportional(15.0);
        assert_eq!(ellipsize(&painter, "short", &font, 10_000.0), "short");
        let out = ellipsize(&painter, &"a".repeat(200), &font, 60.0);
        assert!(out.ends_with('…') && out.len() < 200);
        let out = ellipsize(&painter, &"ÿ𝄞".repeat(100), &font, 60.0);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn emu_key_owner_clamps_by_surface() {
        // A collapsed section strip can't own keys — falls to the
        // card view (or None when no section is loaded either).
        assert_eq!(
            emu_key_owner(SelOwner::Albums, false, true),
            SelOwner::Cards
        );
        assert_eq!(
            emu_key_owner(SelOwner::Albums, false, false),
            SelOwner::None
        );
        // Empty cards fall back to the strip.
        assert_eq!(
            emu_key_owner(SelOwner::Cards, true, false),
            SelOwner::Albums
        );
        // Untouched: a loaded section's cards win, else the strip —
        // the audio view's arrow-key default.
        assert_eq!(emu_key_owner(SelOwner::None, true, true), SelOwner::Cards);
        assert_eq!(emu_key_owner(SelOwner::None, true, false), SelOwner::Albums);
        assert_eq!(emu_key_owner(SelOwner::None, false, false), SelOwner::None);
        // Valid owners pass through unchanged.
        assert_eq!(emu_key_owner(SelOwner::Albums, true, true), SelOwner::Albums);
        assert_eq!(emu_key_owner(SelOwner::Cards, true, true), SelOwner::Cards);
    }

    /// The title bar's fullscreen button fullscreens the GAME while one
    /// is on screen (like double-clicking it), the window otherwise.
    #[test]
    fn title_fullscreen_button_targets_the_running_game() {
        assert_eq!(fullscreen_target(View::Emulation, true, false), FsTarget::EmuGame);
        assert_eq!(fullscreen_target(View::Recomp, false, true), FsTarget::DecompGame);
        assert_eq!(fullscreen_target(View::Emulation, false, true), FsTarget::Window, "no game shown here");
        assert_eq!(fullscreen_target(View::Music, true, true), FsTarget::Window);
    }

    /// Fullscreen must always pair with `Decorations(false)` — the
    /// bare `Fullscreen` command leaves winit's 1px shadow inset
    /// (WM_NCCALCSIZE `top += 1`), a desktop strip across the top of
    /// a fullscreen capture (egui #8399). The game_fs path regressed
    /// on exactly this.
    #[test]
    fn fullscreen_always_pairs_decorations_off() {
        for on in [true, false] {
            let ctx = egui::Context::default();
            let mut out = ctx.run_ui(egui::RawInput::default(), |_ui| {
                set_fullscreen(&ctx, on);
            });
            let cmds = out
                .viewport_output
                .values()
                .flat_map(|v| v.commands.iter().cloned())
                .collect::<Vec<_>>();
            assert!(cmds.contains(&egui::ViewportCommand::Fullscreen(on)));
            assert!(cmds.contains(&egui::ViewportCommand::Decorations(false)));
            out.textures_delta.clear();
        }
    }

    /// Entering fullscreen inflates the window to the monitor rect
    /// over the animation — the real Fullscreen command only lands
    /// once the geometry already covers the display. Exiting sends
    /// Fullscreen(false) immediately and deflates back toward the
    /// stashed pre-fullscreen rect (winit would otherwise restore
    /// the inflated monitor-sized windowed rect).
    #[test]
    fn fullscreen_enter_inflates_exit_deflates() {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        let info = input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default();
        info.outer_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::new(100.0, 100.0),
            egui::Vec2::new(800.0, 600.0),
        ));
        info.monitor_size = Some(egui::Vec2::new(2560.0, 1440.0));
        let cmds_of = |out: &egui::FullOutput| {
            out.viewport_output
                .values()
                .flat_map(|v| v.commands.iter().cloned())
                .collect::<Vec<_>>()
        };

        // Enter: geometry animation starts — Fullscreen is deferred.
        let mut out = ctx.run_ui(input.clone(), |_ui| {
            set_fullscreen(&ctx, true);
        });
        let cmds = cmds_of(&out);
        assert!(!cmds
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::Fullscreen(_))));
        assert!(ctx
            .data_mut(|d| d.get_temp::<FsInflate>(fs_anim_id()))
            .is_some_and(|a| a.entering));
        out.textures_delta.clear();

        // Anim completes → the real fullscreen flip lands.
        let mut out = ctx.run_ui(input.clone(), |_ui| {
            fs_inflate_tick(
                &ctx,
                std::time::Instant::now() + std::time::Duration::from_secs(1),
            );
        });
        let cmds = cmds_of(&out);
        assert!(cmds.contains(&egui::ViewportCommand::Fullscreen(true)));
        assert!(cmds.contains(&egui::ViewportCommand::Decorations(false)));
        assert!(ctx
            .data_mut(|d| d.get_temp::<FsInflate>(fs_anim_id()))
            .is_none());
        out.textures_delta.clear();

        // Exit: Fullscreen(false) immediately + deflate anim armed.
        let mut input2 = input;
        let info = input2
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default();
        info.fullscreen = Some(true);
        info.outer_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::Vec2::new(2560.0, 1440.0),
        ));
        let mut out = ctx.run_ui(input2, |_ui| {
            set_fullscreen(&ctx, false);
        });
        let cmds = cmds_of(&out);
        assert!(cmds.contains(&egui::ViewportCommand::Fullscreen(false)));
        assert!(ctx
            .data_mut(|d| d.get_temp::<FsInflate>(fs_anim_id()))
            .is_some_and(|a| !a.entering));
        out.textures_delta.clear();
    }
}
