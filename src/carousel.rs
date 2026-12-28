//! The loaded album's track view — a port of Lacrima's
//! `CompositionCoverControl` covering all three `CoverLayoutMode`s:
//! the perspective card carousel (`CompositionCarouselVisualHandler`),
//! the vertical card grid and the horizontal card grid
//! (`CardGridLayoutHelper` / `CardGridHorizontalLayout`), plus the
//! `PillProgressSlider` position pill and the centered title overlay.
//!
//! Physics are the same spring the compositor uses: stiffness 78,
//! damping 2*sqrt(78)*0.98, direct-follow (tau 35ms) while pointer
//! scrolling, velocity fling on release, wheel impulses clamped to
//! ±14 items/s.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

use eframe::egui::epaint::Vertex;
use eframe::egui::{self, Align2, Color32, FontId, Mesh, Pos2, Rect, Sense, Shape, Stroke, Vec2};

use crate::album_row::AlbumRow;
use crate::library::{Album, CoverSrc, TrackInfo};
use crate::settings;
use crate::shelves::{Entry, Playlist};

// ------------------------------------------------------------------
// Lacrima tuning constants (CompositionCarouselVisualHandler)
// ------------------------------------------------------------------
mod backdrop;
pub(crate) mod oxide;

/// Item frame — Lacrima's ItemWidth x ItemHeight (240x200).
const BASE_W: f32 = 240.0;
const BASE_H: f32 = 200.0;
const SIDE_ROT: f32 = 0.95;
const PROJECTION_DIST: f32 = 1000.0;
const VISIBLE_RANGE: f32 = 6.65;
/// Px of pointer travel per item index while dragging.
const DRAG_PX_PER_ITEM: f32 = 250.0;
const DRAG_START_PX: f32 = 8.0;
/// Wheel impulse scale + clamp (items/sec).
const WHEEL_IMPULSE: f32 = 4.5;
const MAX_INDEX_VEL: f32 = 14.0;
/// Spring stiffness / damping (OnAnimationFrameUpdate) — 2*sqrt(78)*0.98.
const SPRING_K: f32 = 78.0;
const SPRING_C: f32 = 17.3103;
/// Direct-follow time constant while pointer scrolling.
const FOLLOW_TAU: f32 = 0.035;
/// Idle window after the last wheel notch before the target snaps.
const WHEEL_SETTLE_MS: u64 = 180;
const FLING_STALE_MS: u128 = 120;
/// Card grid geometry (CardGridLayoutHelper / HorizontalLayout).
const CARD_W: f32 = 200.0;
const CARD_H: f32 = 272.0;
const CARD_RATIO: f32 = CARD_H / CARD_W;
const CARD_RADIUS: f32 = 12.0;
const GRID_PAD_X: f32 = 28.0;
const GRID_TOP: f32 = 20.0;
const GRID_BOTTOM: f32 = 28.0;
const SCROLLBAR_RESERVE: f32 = 40.0;
const H_PAD_X: f32 = 36.0;
const TITLE_AREA: f32 = 0.24;
/// Scrollbar track thickness for the grid bars — the vertical bar is
/// the grid's main scroll affordance, so it gets a wider face; the
/// horizontal bar doubles the old 5px so the thumb is grabbable.
const SB_W_V: f32 = 15.0;
const SB_W_H: f32 = 10.0;
/// Vertical track inset from the view's right edge: must clear the
/// window's 8px resize border plus the hit-zone expansion, or the
/// resize cursor swallows every scrollbar grab.
const SB_INSET_V: f32 = 16.0;
/// Horizontal track inset from the view's bottom edge.
const SB_INSET_H: f32 = 3.0;
/// Reserved bottom zone for the horizontal bar's grid layout.
const SB_ZONE: f32 = 14.0;
/// Wheel multiplier for grid scrolling (egui's ~24-50px/notch is too
/// sluggish for long card lists).
const GRID_WHEEL_MULT: f32 = 3.0;
/// Layout-mode crossfade duration (carousel <-> card grids).
const MODE_FADE_SECS: f32 = 0.3;

// ------------------------------------------------------------------
// Item drag-reorder (hold-to-lift; drag-scroll stays primary)
// ------------------------------------------------------------------
/// How long a press must stay put before the item lifts — short
/// enough to feel instant, long enough that drag-scrolls never
/// trigger it (Fluent/iOS pick-up convention).
const REORDER_HOLD_MS: u128 = 280;
/// Drop glide duration — the card eases home, then the move commits.
const ITEM_COMMIT_SECS: f32 = 0.45;
/// Chase speed for neighbors sliding aside (exponential, seconds).
const ITEM_SWAP_TAU: f32 = 0.085;
/// Edge auto-scroll zone (px) while a card is held.
const DRAG_EDGE_ZONE: f32 = 90.0;
/// Base auto-scroll speed for grids, in points per second.
const DRAG_EDGE_GRID_SPEED: f32 = 700.0;

/// Keep fine positioning in the inner half of the edge zone. Blend to
/// the original fast scroll near the rim, with a little room for the
/// window border so the pointer needn't land on the last pixel.
fn carousel_edge_speed(x: f32, area: Rect, zone: f32, count: usize) -> f32 {
    let edge_distance = (x - area.left()).min(area.right() - x);
    let depth = (1. - edge_distance / zone).clamp(0., 1.);
    let count = count as f32;
    let fine = depth * depth * 6. * (1. + (count / 200.).min(0.65));
    let fast = 8. * (1. + (count / 50.).min(2.));
    let t = ((depth - 0.5) / 0.42).clamp(0., 1.);
    let speed = fine + (fast - fine) * t * t * (3. - 2. * t);
    if x < area.center().x { -speed } else { speed }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Carousel,
    VerticalGrid,
    HorizontalGrid,
    TextList,
}

/// Stored layout ids predate horizontal-first browsing. Keep saved preferences
/// intact while using the same order for compact controls and shortcuts.
pub(crate) fn next_layout(current: u8) -> u8 {
    match current {
        0 => 2, // Carousel -> horizontal cards
        2 => 1, // horizontal -> vertical cards
        1 => 3, // vertical cards -> text list
        _ => 0,
    }
}

// Keep the paint order and fractional opacity of interrupted transitions.
// Only one entry per layout, even when the user repeatedly changes direction.
#[derive(Clone, Copy)]
struct LayoutLayer {
    mode: Mode,
    start: f32,
    scroll: f32,
}

impl LayoutLayer {
    fn weight(self, target: Mode, progress: f32) -> f32 {
        let t = progress * progress * (3. - 2. * progress);
        self.start * (1. - t) + if self.mode == target { t } else { 0. }
    }
}

fn layout_bounds(mut grid: Rect, mut view: Rect, mode: Mode, indexed: bool, s: f32) -> (Rect, Rect) {
    if mode == Mode::TextList { return (grid, view); }
    if indexed && oxide::vertical(mode) && view.width() > 216. * s {
        view.max.x -= 76. * s;
        grid.max.x = view.max.x;
    } else if indexed && mode != Mode::Carousel && view.height() > 160. * s {
        view.max.y -= 76. * s;
        grid.max.y = view.max.y;
    }
    (grid, view)
}

pub enum Action {
    None,
    /// Double-clicked a track item — play that file.
    Play(PathBuf),
    /// Right-clicked a track item -> "Edit Metadata" (Lacrima's
    /// `OpenMetadataCommand` context menu entry).
    Edit(PathBuf),
    /// "Add Url" context menu — open the URL prompt overlay.
    AddUrl,
    /// "Add Playlist" context menu — open the playlist URL prompt.
    AddPlaylist,
    /// "Delete" on the pointed item or the Delete key on the
    /// selection — Lacrima's DeletePointedItem, plural for the
    /// multi-selection (removes from the view, not from disk).
    Delete(Vec<PathBuf>),
    /// "Clear Album" — empties the loaded album's children
    /// (Lacrima's ClearAlbumCommand; files are never touched).
    Clear,
    /// ROM mode: "Clear Album Cache" — deletes the section's fetched
    /// title/cover sidecars and re-runs the resolver (Lacrima's
    /// ClearAlbumCacheCommand).
    ClearCache,
    /// "Export Playlist" — write the album's URL items to an .apl
    /// file (Lacrima's ExportOnlinePlaylistCommand).
    Export,
    /// ROM mode: "Add Roms" context menu — the caller picks files.
    AddRoms,
    /// ROM mode: "Scan Folder" context menu — recursive scan.
    ScanFolder,
    /// X360 ROM menu: "Patches" — the XeniaPatchesOverlay (PS3/PS4
    /// sections reuse it for their RPCS3/shadPS4 patch overlays).
    Patches(PathBuf),
    /// X360 ROM menu: "Custom Config" — the XeniaCustomConfigOverlay.
    CustomConfig(PathBuf),
    /// PS4 ROM menu: "Cheats" — the ShadPs4CheatsOverlay.
    Cheats(PathBuf),
    /// WIIU ROM menu: "Graphic Packs" — the CemuGraphicPacksOverlay.
    GraphicPacks(PathBuf),
    /// Re/Decomp menu: "Install / Update" — the caller resolves the
    /// entry's state (fresh install vs update vs reinstall).
    Download(PathBuf),
    /// Re/Decomp menu: "Open install folder".
    OpenFolder(PathBuf),
    /// Re/Decomp menu: "Uninstall" — the view confirms via the
    /// delete prompt before the install tree is deleted.
    Uninstall(PathBuf),
    /// Re/Decomp menu: "Add to Favorites" / "Remove from
    /// Favorites" — toggles the item's slug in the favorites set.
    Favorite(PathBuf),
    /// Re/Decomp menu: "Choose executables…" — re-opens the
    /// play/launcher picker for a multi-exe install.
    ChooseExe(PathBuf),
}

/// Keep the playing item's labels when browsing replaces the carousel.
struct PlaybackLabels {
    path: PathBuf,
    source: Option<String>,
    title: String,
    artist: String,
    album: String,
    duration: Option<f64>,
    unresolved: bool,
    lookup: Option<std::sync::mpsc::Receiver<Vec<TrackInfo>>>,
}

fn track_title(info: &TrackInfo) -> String {
    let title = crate::library::strip_leading_track_no(&info.title, info.number);
    match info.number {
        Some(n) => format!("{n:02}. {title}"),
        None => title.to_owned(),
    }
}

/// One carousel/grid item = one track of the loaded album.
pub struct Item {
    /// Identity — a file path, a URL, or a synthetic key (Re/Decomp
    /// catalog entries use their slug).
    pub path: PathBuf,
    /// Track's own embedded art.
    pub cover: CoverSrc,
    /// Shared folder artwork file (cover.jpg …) — Lacrima applies a
    /// local artwork file to every item in the folder, but a sibling
    /// track's embedded art never leaks onto items without art.
    pub fallback: Option<CoverSrc>,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Extra search haystack matched by `visible()` but never
    /// painted — Re/Decomp entries stuff repo/dev/toolchain/tags
    /// here while `artist`/`album` stay clean marquee lines.
    pub keywords: String,
    /// Tag duration in seconds — `None` for ROM items and items
    /// whose info hasn't resolved yet (the mini list shows "--:--").
    pub duration: Option<f64>,
    /// Status dot at the card's top-right (Re/Decomp install/update
    /// state) — `None` hides it.
    pub marker: Option<Color32>,
    /// Download-progress strip along a grid card's bottom edge
    /// (`None` hides it); carousel mode skips it — the detail pane
    /// carries progress there.
    pub progress: Option<f32>,
}

/// Expand/collapse duration of a multi-disc group (grid modes).
const GROUP_ANIM_SECS: f32 = 0.35;

/// A multi-disc group's expand/collapse in flight: cards travel from
/// `from` (last painted layout, content space) to their new slots.
struct GroupAnim {
    t: f32,
    from: HashMap<usize, Rect>,
    key: String,
}

struct Press {
    start: Pos2,
    last: Pos2,
    last_move: Instant,
    /// When the press went down — the hold clock for pick-up.
    at: Instant,
    /// Index/scroll position captured at press time.
    anchor: f32,
    /// Smoothed velocity (items or px per second).
    vel: f32,
    moved: bool,
    /// Item under the press point (visible index) — the lift
    /// candidate; `None` when the press began over empty space.
    item: Option<usize>,
}

/// Tracks the screen rect across frames. A window resize re-maps
/// every pointer coordinate — an in-flight press/drag is stale, and
/// a press caught while the OS resize grip is active must never arm
/// a card lift or a scroll.
#[derive(Default)]
struct ResizeWatch {
    last: Option<Rect>,
}

impl ResizeWatch {
    /// True while the screen rect is changing (each resize frame).
    fn update(&mut self, screen: Rect) -> bool {
        let changed = self.last.map(|r| r != screen).unwrap_or(false);
        self.last = Some(screen);
        changed
    }
}

/// Freeze the projected pose at pickup, independently of subsequent edge scrolling.
#[derive(Clone, Copy)]
struct LiftedCover {
    tx: f32,
    tz: f32,
    rot: f32,
    scale: f32,
    distance: f32,
}

impl LiftedCover {
    fn offset(self) -> Vec2 {
        Vec2::X * (self.tx * PROJECTION_DIST / (PROJECTION_DIST - self.tz))
    }
}

/// The perspective curve is steep near the center. Animate the projected
/// displacement in points separately from the slot used for tilt and size.
#[derive(Default)]
struct CoverSlide {
    // All vectors store (slot displacement, horizontal travel in points).
    travel: Vec2,
    middle: Vec2,
    lead: Vec2,
    home: Vec2,
}

impl CoverSlide {
    fn approach(&mut self, goal: Vec2, dt: f32) {
        // Three cascaded low-pass filters, integrated together for this dt.
        // Changes of direction preserve both velocity and acceleration.
        // With this rate the slide takes ~290 ms to cover 90% of a step.
        let t = 18.5 * dt;
        let decay = (-t).exp();
        let a = self.lead - goal;
        let b = self.middle - goal;
        let c = self.travel - goal;
        self.lead = goal + a * decay;
        self.middle = goal + (b + a * t) * decay;
        self.travel = goal + (c + (b + a * (0.5 * t)) * t) * decay;
    }

    fn pose(&self, landing: f32) -> Vec2 {
        // Finish the last few points exactly at the end of the drop.
        self.travel + (self.home - self.travel) * landing
    }
}

/// In-flight item reorder: the card floated off its slot and follows
/// the pointer while neighbors slide aside. Committing applies the
/// actual `items` move — `display_slot` is exactly the post-move
/// permutation, so the landing is seamless.
/// `indices` is the dragged block (sorted, contains `index`) — the
/// current selection when the held card is selected, else just the
/// held card (ListboxItemDragBehavior's _draggedIndices).
struct ItemDrag {
    /// Index in the visible order (a collapsed disc set occupies one slot).
    index: usize,
    /// Sorted dragged block — moves as one contiguous run.
    indices: Vec<usize>,
    covers: Vec<LiftedCover>,
    /// Pointer minus the projected card center at lift.
    grab: Vec2,
    /// Floating primary card's current center.
    center: Pos2,
    /// Slot the primary card would land in now; the block lands
    /// contiguously around it.
    drop_target: usize,
    /// Grid swap and carousel motion use different coordinate systems.
    swap: HashMap<usize, f32>,
    slides: HashMap<usize, CoverSlide>,
    edge_speed: f32,
    /// 0→1 glue ease — selected cards collapse from their scattered
    /// slots into a contiguous block (Lacrima's AnimateGlue).
    glue: f32,
    /// 0→1 lift-in (scale + shadow).
    lift: f32,
    /// Release glide — floats from pointer to the drop slots' centers.
    commit: Option<ItemCommit>,
}

struct ItemCommit {
    /// Every dragged card's center at release — they glide home as a
    /// group, `starts[k]` -> `targets[k]`.
    starts: Vec<Pos2>,
    /// Each dragged card's landing slot center after the drop.
    targets: Vec<Pos2>,
    progress: f32,
}

/// What a click on a card did (`Carousel::click_outcome`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Click {
    /// Opened a collapsed multi-disc set.
    Expanded,
    /// Selected / navigated only.
    Select,
    /// Launch / play the card.
    Play,
}

/// A double-click finishing within this time of the click that expanded
/// a set is that same gesture (egui's double-click delay is shorter).
const EXPAND_CLICK_WINDOW: f64 = 0.5;

pub struct Carousel {
    pub(crate) shelves: crate::shelves::Shelves,
    // Snapshot the source for every card, including identical paths on different systems.
    playlist: Vec<Entry>,
    menu_index: Option<usize>,
    playback_order: Vec<PathBuf>,
    light: oxide::Light,
    backdrop: backdrop::Backdrop,
    details: Option<(PathBuf, String, String)>,
    legend: oxide::Legend,
    items: Vec<Item>,
    /// Multi-disc group (ROM lists) expanded in place — every other
    /// group shows as one card (see `visible()`). Collapses as soon as
    /// the selection leaves it.
    expanded_group: Option<String>,
    /// Group expand/collapse requested this frame (the group key) —
    /// `paint_grid` starts `group_anim` from the last painted layout.
    group_anim_pending: Option<String>,
    /// The group a click just expanded and when (input time): the second
    /// click of that same double-click must not play its first disc.
    expanded_by_click: Option<(String, f64)>,
    /// Running expand/collapse layout animation (grid modes).
    group_anim: Option<GroupAnim>,
    /// Card rects painted last frame, content space (scroll removed) —
    /// the "from" layout of the next group animation.
    last_rects: HashMap<usize, Rect>,
    /// Spring state in index units (also grid "selected" index).
    current: f32,
    target: f32,
    velocity: f32,
    sel: usize,
    /// Multi-selection (SelectionMode=Multiple) — item indices;
    /// `sel` is the primary. Painted on cards in the grid modes.
    sel_set: BTreeSet<usize>,
    /// Item the last plain/ctrl click landed on — Shift+click extends
    /// the range from it.
    sel_anchor: usize,
    /// Set on any user selection gesture — the app consumes it to
    /// decide which view owns the Delete key.
    sel_touched: bool,
    press: Option<Press>,
    wheel_settle_at: Option<Instant>,
    /// Grid-mode scroll offset (px) + spring.
    grid_current: f32,
    grid_target: f32,
    grid_vel: f32,
    /// Grid scrollbar thumb grab offset (px along the thumb), while
    /// the scrollbar is being dragged.
    sb_drag: Option<f32>,
    /// Scrollbar auto-fade, matching the album row's behavior.
    sb_opacity: f32,
    sb_visible_until: Instant,
    /// Screen-rect watch — a resize drops in-flight press/drag state
    /// and blocks new presses while coordinates re-map.
    resize: ResizeWatch,
    /// Playing-item pulse phase (3.1 rad/s while a track plays).
    pulse: f32,
    /// Pill slider drag/hover preview.
    preview: Option<usize>,
    /// Queued scroll-to for a playing item (transport next/prev or
    /// auto-advance) — applied on the next `ui()` where the layout
    /// geometry exists.
    pending_reveal: Option<PathBuf>,
    /// Item under the cursor when the context menu opened.
    menu_item: Option<PathBuf>,
    /// In-flight hold-to-lift item reorder.
    item_drag: Option<ItemDrag>,
    // A cancelled drag returns immediately, but its reflection still fades in.
    returning_reflection: Option<(Vec<usize>, f32)>,
    cancel: crate::album_row::DragCancel,
    /// Set when a drop committed an items move — the app consumes it
    /// via `take_reorder_dirty` to persist the new url order.
    reorder_dirty: bool,
    /// Loaded album's dir string — persistence key for its URL items
    /// (Lacrima: URL children belong to LoadedAlbum; AddUrl is gated
    /// on one being loaded).
    album_key: Option<String>,
    playing: Option<PlaybackLabels>,
    /// Loaded album's title — survives Clear Album (suggested .apl
    /// export name, like Lacrima's LoadedAlbum.Title).
    album_title: String,
    /// Global fade when a new album's items arrive (0.35s).
    transition_alpha: f32,
    /// Active input layout and the visible layers at the last switch.
    mode: Mode,
    layers: Vec<LayoutLayer>,
    mode_t: f32,
    /// Caller-computed path subset `visible()` intersects with the
    /// text filter — the Re/Decomp kind tabs (All/Ports/Recomps/…)
    /// restrict the list without rebuilding `items`. `None` = all.
    subset: Option<std::collections::HashSet<PathBuf>>,
    rom_filter_title: Option<String>,
    /// Last frame's grid geometry + view rect — arrow-key navigation
    /// scrolls the target card into view between paints.
    nav_geo: Option<(GridGeo, Rect)>,
    /// Brief focus flash (1→0) on Tab focus-in — a fading border
    /// around the view so the user sees where the keys now land.
    focus_flash: f32,
    /// Held lift (0→1) while Shift is down — the selection floats
    /// slightly to signal it can be reordered with arrows.
    pop: f32,
    /// ROM mode (the Emulation view): same widget, different menu
    /// vocabulary — Add Roms / Scan Folder / Play / Remove /
    /// Clear Section instead of the URL/playlist entries.
    pub rom_mode: bool,
    pub gamepad_icon: Option<egui::TextureId>,
    pub audio_view: bool,
    /// ROM mode + Xenia handler — shows the Lacrima "Patches" /
    /// "Custom Config" item menu entries (XeniaPatchesMenuItem /
    /// XeniaCustomConfigMenuItem).
    pub xenia_menu: bool,
    /// ROM mode + RPCS3 handler — shows the Lacrima "Patches" item
    /// entry (Rpcs3PatchesMenuItem).
    pub rpcs3_menu: bool,
    /// ROM mode + shadPS4 handler — shows the "Patches" + "Cheats"
    /// entries (ShadPs4PatchesMenuItem / ShadPs4CheatsMenuItem).
    pub shadps4_menu: bool,
    /// ROM mode + the built-in PS2 core — shows the "Patches" entry.
    pub ps2_menu: bool,
    /// ROM mode + cemu handler — shows the "Graphic Packs" entry
    /// (ShowCurrentSectionCemuGraphicPacksMenuItem).
    pub cemu_menu: bool,
    /// Re/Decomp catalog mode: same widget, catalog menu vocabulary
    /// (Refresh catalog / Install·Update / Play / Open install
    /// folder) and no "add games" empty-state hint.
    pub decomp_menu: bool,
    /// Re/Decomp catalog mode: slugs (item paths) whose install
    /// marker exists — gates the menu's "Uninstall" entry. The
    /// view refreshes it per frame from its stamp cache.
    pub decomp_installed: BTreeSet<PathBuf>,
    pub decomp_available: BTreeSet<PathBuf>,
    /// Re/Decomp catalog mode: favorited slugs — flips the menu
    /// label between "Add to" and "Remove from Favorites".
    pub decomp_favorites: BTreeSet<PathBuf>,
    /// Re/Decomp catalog mode: installed slugs shipping more than
    /// one exe — gates the "Choose executables…" menu entry.
    pub decomp_multiexe: BTreeSet<PathBuf>,
    /// Row floor for the horizontal card grid — compact transport
    /// mode sets 2 so the shrunken cover area still shows two rows
    /// (cards shrink to fit); normal layouts leave it at 1.
    pub h_min_rows: usize,
    /// Marquee the overlay title when it overflows (compact mode).
    /// Lacrima's MarqueeBehavior: scrolls left at 40px/s, re-entering
    /// from off the right edge (+40% text-width pad) after a 0.3s
    /// wrap pause.
    pub marquee_title: bool,
    marquee_off: f32,
    marquee_text: String,
    marquee_pause: Instant,
    /// UI tab's "Show knob" — the pill slider's grab-knob affordance.
    /// Runtime flag set from `settings.ui.progress_knob` each frame.
    pub progress_knob: bool,
}

impl Carousel {
    pub fn new() -> Self {
        Self {
            light: Default::default(),
            backdrop: Default::default(),
            details: None,
            legend: Default::default(),
            expanded_group: None,
            group_anim_pending: None,
            expanded_by_click: None,
            group_anim: None,
            last_rects: HashMap::new(),
            items: Vec::new(),
            current: 0.0,
            target: 0.0,
            velocity: 0.0,
            sel: 0,
            sel_set: BTreeSet::new(),
            sel_anchor: 0,
            sel_touched: false,
            press: None,
            wheel_settle_at: None,
            grid_current: 0.0,
            grid_target: 0.0,
            grid_vel: 0.0,
            sb_drag: None,
            sb_opacity: 0.0,
            sb_visible_until: Instant::now(),
            resize: ResizeWatch::default(),
            pulse: 0.0,
            preview: None,
            pending_reveal: None,
            menu_item: None,
            item_drag: None,
            returning_reflection: None,
            cancel: Default::default(),
            reorder_dirty: false,
            album_key: None,
            playing: None,
            album_title: String::new(),
            transition_alpha: 1.0,
            mode: Mode::Carousel,
            layers: Vec::with_capacity(4),
            mode_t: 1.0,
            subset: None,
            rom_filter_title: None,
            nav_geo: None,
            focus_flash: 0.0,
            pop: 0.0,
            rom_mode: false,
            gamepad_icon: None,
            audio_view: false,
            xenia_menu: false,
            rpcs3_menu: false,
            shadps4_menu: false,
            ps2_menu: false,
            cemu_menu: false,
            decomp_menu: false,
            decomp_installed: BTreeSet::new(),
            decomp_available: BTreeSet::new(),
            decomp_favorites: BTreeSet::new(),
            shelves: Default::default(),
            playlist: Vec::new(),
            menu_index: None,
            playback_order: Vec::new(),
            decomp_multiexe: BTreeSet::new(),
            h_min_rows: 1,
            marquee_title: false,
            marquee_off: 0.0,
            marquee_text: String::new(),
            marquee_pause: Instant::now(),
            progress_knob: false,
        }
    }

    /// Load an album's tracks as the cover items (Lacrima's
    /// `LoadedAlbum` -> `CoverItems = browseAlbum.Children`), with the
    /// album's persisted URL items appended after its files. Returns
    /// the spawn args for `library::spawn_track_info` so tag metadata
    /// can land asynchronously.
    pub fn open(
        &mut self,
        album: &Album,
        urls: &[String],
        extras: &[String],
    ) -> (Vec<PathBuf>, String) {
        let fallback = album
            .covers
            .iter()
            .find(|c| matches!(c, CoverSrc::File(_)))
            .cloned();
        let mk = |p: &std::path::Path| Item {
            path: p.to_path_buf(),
            cover: CoverSrc::Tag(p.to_path_buf()),
            fallback: fallback.clone(),
            title: p
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string()),
            artist: String::new(),
            album: album.title.clone(),
            keywords: String::new(),
            duration: None,
            marker: None,
            progress: None,
        };
        self.album_title = album.title.clone();
        self.items = album.tracks.iter().map(|p| mk(p)).collect();
        // "Add Files" extras — local files outside the album's scanned
        // folder, persisted per album via library.added_items.
        for e in extras {
            let p = PathBuf::from(e);
            if !self.items.iter().any(|i| i.path == p) {
                self.items.push(mk(&p));
            }
        }
        for u in urls {
            self.push_url_item(u);
        }
        self.album_key = Some(album.dir.to_string_lossy().into_owned());
        self.reset_view();
        (
            self.items.iter().map(|i| i.path.clone()).collect(),
            album.title.clone(),
        )
    }

    /// ROM mode load (Emulation view's section → game list): same
    /// item model, but covers come from the caller's resolver (a
    /// cached online box-art file when one was fetched, else the
    /// console-art fallback via the failed-decode path).
    /// `fallback` is the section's console art — NOT `album.covers`:
    /// the section tile can wear the first ROM's box art ("Use first
    /// item cover"), and sharing that made every coverless card show
    /// another game's cover.
    pub fn open_roms(
        &mut self,
        album: &Album,
        cover: &dyn Fn(&Path) -> Option<CoverSrc>,
        fallback: Option<CoverSrc>,
    ) {
        self.items = album
            .tracks
            .iter()
            .map(|p| Self::rom_item(p.clone(), cover, &fallback, &album.title))
            .collect();
        self.album_key = Some(album.dir.to_string_lossy().into_owned());
        self.album_title = album.title.clone();
        self.reset_view();
    }

    /// Keep a board view separate from section metadata and the saved item order.
    pub(crate) fn filter_roms(&mut self, title: Option<String>, paths: Option<std::collections::HashSet<PathBuf>>, query: &str) {
        if self.rom_filter_title == title && self.subset == paths { return; }
        let keep = self.focused_path(query);
        self.rom_filter_title = title;
        self.subset = paths;
        self.reset_positions();
        self.sel_set.clear();
        let indices = self.visible(query);
        if let Some(&first) = indices.first() {
            let idx = indices.iter().copied().find(|&i| Some(&self.items[i].path) == keep.as_ref()).unwrap_or(first);
            self.reveal(&self.items[idx].path.clone());
        }
    }

    fn rom_item(
        path: PathBuf,
        cover: &dyn Fn(&Path) -> Option<CoverSrc>,
        fallback: &Option<CoverSrc>,
        section: &str,
    ) -> Item {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        Item {
            cover: cover(&path)
                .or_else(|| fallback.clone())
                // Web([]) fails fast without IO — the card then falls
                // back through `item_tex` to the placeholder.
                .unwrap_or_else(|| CoverSrc::Web(Vec::new())),
            fallback: fallback.clone(),
            title: stem,
            artist: String::new(),
            album: section.to_string(),
            keywords: String::new(),
            path,
            duration: None,
            marker: None,
            progress: None,
        }
    }

    /// Append a ROM item (Add Roms / Scan Folder results) — deduped
    /// like the URL path. Caller persists the new games list.
    pub fn add_rom(
        &mut self,
        path: PathBuf,
        cover: &dyn Fn(&Path) -> Option<CoverSrc>,
        fallback: &Option<CoverSrc>,
    ) -> bool {
        if self.items.iter().any(|i| i.path == path) {
            return false;
        }
        let section = self.album_title.clone();
        self.items
            .push(Self::rom_item(path, cover, fallback, &section));
        true
    }

    /// An online-fetched cover landed for `path` — swap the item's
    /// cover source so the decode pool picks the new file up.
    /// The cover source an item currently shows.
    pub fn cover_of(&self, path: &Path) -> Option<&CoverSrc> {
        self.index_of(path).map(|i| &self.items[i].cover)
    }

    pub fn set_cover(&mut self, path: &Path, src: CoverSrc) {
        if let Some(i) = self.index_of(path) {
            self.items[i].cover = src;
        }
    }

    /// Caller-built item set (the Re/Decomp catalog): the view owns
    /// each `Item`'s fields — `keywords` feeds `visible()`'s search
    /// without polluting the painted title/artist/album lines, and
    /// `marker`/`progress` carry install state onto the cards.
    /// `key` doubles as `album_key` so the context menu's non-item
    /// entries stay reachable while the list is empty.
    pub fn open_items(&mut self, items: Vec<Item>, key: String) {
        self.items = items;
        self.album_key = Some(key);
        self.album_title = String::new();
        self.reset_view();
    }

    /// Restrict `visible()` to a caller-computed path subset — the
    /// Re/Decomp kind tabs compose it over the search text instead of
    /// rebuilding the item list on every tab switch.
    pub fn set_subset(&mut self, subset: Option<std::collections::HashSet<PathBuf>>) {
        self.subset = subset;
    }

    /// Refresh every item's status marker + progress in one pass —
    /// the Re/Decomp view calls this per frame with a cheap per-path
    /// lookup (install state / active download).
    pub fn update_markers(&mut self, f: &dyn Fn(&Path) -> (Option<Color32>, Option<f32>)) {
        for it in &mut self.items {
            let (m, p) = f(&it.path);
            it.marker = m;
            it.progress = p;
        }
    }

    /// Item a detail pane should describe — carousel mode follows the
    /// visually centered card (same pick the overlay labels make,
    /// including the slider-hover preview), grid modes follow the
    /// primary selection with a first-visible fallback when it got
    /// filtered or scrolled out of view.
    pub fn focused_path(&self, filter: &str) -> Option<PathBuf> {
        let visible = self.visible(filter);
        let idx = match self.mode {
            Mode::Carousel => self.overlay_index(&visible),
            _ if visible.contains(&self.sel) => Some(self.sel),
            _ => visible.first().copied(),
        }?;
        self.items.get(idx).map(|i| i.path.clone())
    }

    /// The phone needs the destination even when the desktop is hidden and
    /// never paints the queued reveal. Ignore hover previews and cards the
    /// carousel is only passing through on its way to the selection.
    pub(crate) fn remote_focus_path(&self, filter: &str) -> Option<PathBuf> {
        if let Some(path) = &self.pending_reveal {
            return Some(path.clone());
        }
        if self.mode != Mode::Carousel {
            return self.focused_path(filter);
        }
        let visible = self.visible(filter);
        let idx = *visible.get(self.target.round() as usize)?;
        Some(self.items[idx].path.clone())
    }

    /// Paths of items currently on screen — the caller's cue for lazy
    /// per-item resource fetches (Re/Decomp covers). Carousel mode
    /// returns a window around the focus; grids return the cards the
    /// layout geometry intersects; before the first `ui()` paints
    /// (no geometry yet) the head of the list.
    pub fn onscreen_paths(&self, filter: &str) -> Vec<PathBuf> {
        let visible = self.visible(filter);
        match self.mode {
            Mode::Carousel => {
                let c = self.current.round() as i32;
                (c - 10..=c + 10)
                    .filter(|i| *i >= 0)
                    .filter_map(|i| visible.get(i as usize))
                    .map(|&idx| self.items[idx].path.clone())
                    .collect()
            }
            _ => {
                if let Some((g, area)) = &self.nav_geo {
                    visible
                        .iter()
                        .enumerate()
                        .filter(|(vi, _)| {
                            g.card_rect(*vi, self.grid_current)
                                .map(|r| r.intersects(*area))
                                .unwrap_or(false)
                        })
                        .map(|(_, &idx)| self.items[idx].path.clone())
                        .collect()
                } else {
                    visible
                        .iter()
                        .take(24)
                        .map(|&idx| self.items[idx].path.clone())
                        .collect()
                }
            }
        }
    }

    /// Shared post-load reset (spring, selection, drag/menu state)
    /// so `open` and `open_roms` can't drift apart.
    pub(crate) fn open_playlist(&mut self, list: Playlist, cover: impl Fn(&Entry) -> Option<CoverSrc>) {
        self.reset_view();
        self.shelves.active = Some(list);
        self.album_key = None;
        self.album_title = list.title().into();
        self.playlist = self.shelves.entries(list).to_vec();
        if !self.rom_mode {
            let mut seen = std::collections::HashSet::new();
            self.playlist.retain(|e| seen.insert(e.path.clone()));
            if list == Playlist::Recent {
                self.playback_order = self.playlist.iter().map(|e| e.path.clone()).collect();
            }
        }
        self.items = self.playlist.iter().map(|entry| {
            let mut item = Self::rom_item(entry.path.clone(), &|_| cover(entry), &None, &entry.source);
            item.title = entry.title.clone();
            item
        }).collect();
        self.sel_touched = true;
    }

    pub(crate) fn record_play(&mut self, entry: Entry) {
        if self.shelves.active == Some(Playlist::Recent)
            && let Some(i) = self.playlist.iter().position(|e| e.dir == entry.dir && e.path == entry.path)
            && i != 0
        {
            // Moving the visual selection must not change the audio queue.
            self.items[..=i].rotate_right(1);
            self.playlist[..=i].rotate_right(1);
            self.reset_positions();
        }
        self.shelves.played(entry);
    }

    fn reset_view(&mut self) {
        self.shelves.active = None;
        self.playlist.clear();
        self.playback_order.clear();
        self.reset_positions();
    }

    fn reset_positions(&mut self) {
        self.returning_reflection = None;
        self.menu_index = None;
        self.legend = Default::default();
        self.expanded_group = None;
        self.group_anim_pending = None;
        self.group_anim = None;
        self.last_rects.clear();
        self.current = 0.0;
        self.target = 0.0;
        self.velocity = 0.0;
        self.sel = 0;
        self.sel_set = BTreeSet::from([0]);
        self.sel_anchor = 0;
        self.grid_current = 0.0;
        self.grid_target = 0.0;
        self.grid_vel = 0.0;
        self.sb_drag = None;
        self.press = None;
        self.item_drag = None;
        self.preview = None;
        self.pending_reveal = None;
        self.menu_item = None;
        self.transition_alpha = 0.0;
        self.layers.clear();
        self.mode_t = 1.;
    }

    /// Push one URL item (deduped like Lacrima's IsMediaDuplicate —
    /// same string or same canonical YouTube video id). Caller persists
    /// the url into settings.
    /// Return the exact key for metadata lookup, including after URL normalization.
    pub fn add_url(&mut self, url: &str) -> Option<PathBuf> {
        if self.shelves.active.is_some() { return None; }
        // Canonical form (Lacrima's GetCleanVideoLink): the same video
        // submitted as a playlist/mix link must not become a distinct
        // item — or a distinct stream-cache key — from the watch url.
        let url = crate::youtube::clean_video_link(url.trim());
        if url.is_empty() || self.is_duplicate(&url) {
            return None;
        }
        self.push_url_item(&url);
        Some(PathBuf::from(url))
    }

    /// Update the open album without replacing its playback, selection or metadata jobs.
    pub(crate) fn sync_feed(&mut self, added: &[String], removed: &[String], order: &[String]) -> Vec<PathBuf> {
        let primary = self.primary_path();
        let selection = self.selected_paths();
        let anchor = self.items.get(self.sel_anchor).map(|it| it.path.clone());
        self.remove_many(&removed.iter().map(PathBuf::from).collect::<Vec<_>>());
        let mut paths = Vec::new();
        // A live edit can land while the feed worker is reading a later page.
        // Match the existing item even when it uses a different share URL.
        let mut present: std::collections::HashSet<_> = self.url_items().into_iter()
            .map(|url| crate::youtube::clean_video_link(&url)).collect();
        for url in added {
            if present.insert(crate::youtube::clean_video_link(url)) {
                self.push_url_item(url);
                paths.push(PathBuf::from(url));
            }
        }
        self.apply_order(order);
        self.sel_set = selection.iter().filter_map(|p| self.index_of(p)).collect();
        if let Some(i) = primary.and_then(|p| self.index_of(&p)) {
            let shift = i as f32 - self.sel as f32;
            self.current += shift;
            self.target += shift;
            self.sel = i;
        }
        self.sel_anchor = anchor.and_then(|p| self.index_of(&p)).unwrap_or(self.sel);
        self.menu_item = None;
        paths
    }

    fn push_url_item(&mut self, url: &str) {
        let id = crate::youtube::extract_video_id(url);
        self.items.push(Item {
            path: PathBuf::from(url),
            // web_for also picks up a cover the metadata editor saved
            // into the local cache for this url.
            cover: CoverSrc::web_for(url).unwrap_or_else(|| CoverSrc::Web(Vec::new())),
            fallback: None,
            title: id.unwrap_or_else(|| url.to_string()),
            artist: String::new(),
            album: self.album_title.clone(),
            keywords: String::new(),
            duration: None,
            marker: None,
            progress: None,
        });
    }

    /// "Add Files" (Lacrima's AddItemsCommand) — append picked local
    /// files to the loaded album, deduped by path. Returns the items
    /// that actually landed; persist_url_items records them in
    /// `library.added_items`.
    pub fn add_files(&mut self, paths: &[PathBuf]) -> Vec<PathBuf> {
        if self.shelves.active.is_some() { return Vec::new(); }
        let fallback = self.items.iter().find_map(|i| i.fallback.clone());
        let album = self.album_title.clone();
        let mut added = Vec::new();
        for p in paths {
            if self.items.iter().any(|i| i.path == *p) {
                continue;
            }
            let stem = p
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string());
            self.items.push(Item {
                path: p.clone(),
                cover: CoverSrc::Tag(p.clone()),
                fallback: fallback.clone(),
                title: stem,
                artist: String::new(),
                album: album.clone(),
                keywords: String::new(),
                duration: None,
                marker: None,
                progress: None,
            });
            added.push(p.clone());
        }
        added
    }

    /// The cover source for a resolved stream thumbnail — an edited
    /// local cover in the meta cache wins over remote art.
    fn item_cover(path: &Path, thumb: &str) -> CoverSrc {
        let local = crate::meta_cache::cover_path(&path.to_string_lossy());
        if local.exists() {
            CoverSrc::File(local)
        } else {
            CoverSrc::Web(vec![thumb.to_string()])
        }
    }

    /// Lacrima's IsMediaDuplicate — same path string, or both YouTube
    /// links resolving to the same video id.
    fn is_duplicate(&self, url: &str) -> bool {
        let new_id = crate::youtube::extract_video_id(url);
        self.items.iter().any(|i| {
            let p = i.path.to_string_lossy();
            p == url || (new_id.is_some() && new_id == crate::youtube::extract_video_id(&p))
        })
    }

    /// First non-empty item artist — the loaded album's artist line
    /// for the mini albums list (resolved tags land via apply_info).
    pub fn first_artist(&self) -> Option<&str> {
        self.items
            .iter()
            .map(|i| i.artist.as_str())
            .find(|a| !a.trim().is_empty())
    }

    /// The loaded album's persistence key for URL items.
    pub fn album_key(&self) -> Option<&str> {
        self.album_key.as_deref()
    }

    /// The loaded album's URL items in order — what's persisted into
    /// Settings.Library.UrlItems (Lacrima serializes url children with
    /// the album).
    pub fn url_items(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|i| crate::library::is_url(&i.path))
            .map(|i| i.path.to_string_lossy().into_owned())
            .collect()
    }

    /// The loaded album's file items — the counterpart to
    /// `url_items`, persisted as `ExcludedTracks` on Clear Album so a
    /// rescan doesn't resurrect them.
    pub fn file_items(&self) -> Vec<PathBuf> {
        self.items
            .iter()
            .filter(|i| !crate::library::is_url(&i.path))
            .map(|i| i.path.clone())
            .collect()
    }

    /// The loaded url items' cover sources in item order — the album
    /// tile's web fan mirrors this so resolved thumbnails and item
    /// order changes propagate to the tile automatically.
    pub fn url_covers(&self) -> Vec<CoverSrc> {
        self.items
            .iter()
            .filter(|i| crate::library::is_url(&i.path))
            .map(|i| i.cover.clone())
            .collect()
    }

    /// Remove several items at once — the Delete key on a
    /// multi-selection. Indices resolve first, then removals run
    /// descending so earlier positions stay valid.
    pub fn remove_many(&mut self, paths: &[PathBuf]) {
        self.item_drag = None;
        let mut idxs: Vec<usize> = paths.iter().filter_map(|p| self.index_of(p)).collect();
        idxs.sort_unstable();
        idxs.dedup();
        for &i in idxs.iter().rev() {
            self.items.remove(i);
            // Remap the multi-selection: drop the removed item,
            // shift later members down.
            self.sel_set.remove(&i);
            let shifted: BTreeSet<usize> = self
                .sel_set
                .iter()
                .map(|&s| if s > i { s - 1 } else { s })
                .collect();
            self.sel_set = shifted;
        }
        if !idxs.is_empty() {
            // Primary + anchor shift down by every removal before them.
            let shift = |v: usize| v.saturating_sub(idxs.iter().filter(|&&i| i < v).count());
            self.sel = shift(self.sel);
            self.sel_anchor = shift(self.sel_anchor);
            let max = self.items.len().saturating_sub(1) as f32;
            self.current = self.current.clamp(0.0, max);
            self.target = self.target.clamp(0.0, max);
            self.sel = self.sel.min(self.items.len().saturating_sub(1));
            self.menu_item = None;
        }
    }

    /// Empty the loaded album's children but keep the album loaded
    /// (Lacrima's ClearAlbum: `LoadedAlbum.Children.Clear()` — the
    /// view returns to empty, Add Url stays available).
    pub fn clear_items(&mut self) {
        self.items.clear();
        self.item_drag = None;
        self.menu_item = None;
        self.current = 0.0;
        self.target = 0.0;
        self.velocity = 0.0;
        self.sel = 0;
        self.grid_current = 0.0;
        self.grid_target = 0.0;
        self.grid_vel = 0.0;
        self.sb_drag = None;
        self.press = None;
        self.preview = None;
        self.pending_reveal = None;
        self.sel_set.clear();
    }

    /// Any online (URL) items loaded — gates "Export Playlist".
    pub fn has_url_items(&self) -> bool {
        self.items.iter().any(|i| crate::library::is_url(&i.path))
    }

    /// The loaded URL items as .apl entries (title/artist/album as
    /// displayed; duration/track numbers aren't tracked for online
    /// items — Lacrima's fields export as 0).
    pub fn export_items(&self) -> Vec<crate::apl::Item> {
        self.items
            .iter()
            .filter(|i| crate::library::is_url(&i.path))
            .map(|i| crate::apl::Item {
                url: i.path.to_string_lossy().into_owned(),
                title: Some(i.title.clone()),
                artist: Some(i.artist.clone()),
                album: Some(i.album.clone()),
                ..Default::default()
            })
            .collect()
    }

    // Audio decorations outside the carousel follow the same interrupted
    // crossfade as their layout, including on the very first switch frame.
    pub(crate) fn layout_weight(&self, mode: Mode) -> f32 {
        if self.layers.is_empty() {
            return if self.mode == mode { 1. } else { 0. };
        }
        self.layers.iter().find(|l| l.mode == mode)
            .map_or(0., |l| l.weight(self.mode, self.mode_t))
    }

    /// The loaded album's title — the suggested .apl export name.
    pub fn album_title(&self) -> String {
        self.album_title.clone()
    }

    /// Keep the loaded album's label in sync when the tile's inline
    /// title edit commits while the album is open (Rename Album).
    pub fn set_album_title(&mut self, title: &str) {
        if let Some(p) = &mut self.playing && p.source == self.album_key && p.album == self.album_title {
            p.album = title.to_owned();
        }
        self.album_title = title.to_string();
    }

    /// Unload the album entirely (the album row's Delete Album on the
    /// loaded album — Lacrima sets LoadedAlbum = null).
    pub fn close(&mut self) {
        self.reset_view();
        self.items.clear();
        self.item_drag = None;
        self.album_key = None;
        self.album_title = String::new();
        self.menu_item = None;
        self.current = 0.0;
        self.target = 0.0;
        self.sel = 0;
        self.sel_set.clear();
    }

    /// The item's own cover source — for the now-playing disc art of
    /// URL items (Web candidates instead of tag reads).
    pub fn cover_for(&self, path: &Path) -> Option<CoverSrc> {
        self.index_of(path).map(|i| self.items[i].cover.clone())
    }

    /// Apply one item's metadata (per-item workers deliver labels as
    /// they resolve). Same number-prefix rule as `set_info` so file
    /// tracks can come through this path too.
    pub fn apply_info(&mut self, path: &Path, info: &TrackInfo) {
        if self.details.as_ref().is_some_and(|d| d.0==path) { self.details = None; }
        if let Some(i) = self.index_of(path) {
            let item = &mut self.items[i];
            item.title = track_title(info);
            item.artist = info.artist.clone();
            item.album = info.album.clone();
            // A known duration survives a metadata result without one
            // — the dur-loader batch and `dur=` fill it ahead of the
            // url_info pass, which usually carries None.
            item.duration = info.duration.or(item.duration);
            if let Some(u) = &info.cover_url {
                item.cover = Self::item_cover(&item.path, u);
            }
            if self.playing.as_ref().is_some_and(|p| p.path == path && p.source == self.album_key) {
                self.remember_playing(path);
                if let Some(p) = &mut self.playing { p.unresolved = false; }
            }
        }
    }

    /// Re-spawn args for `spawn_track_info` after tags were edited —
    /// the loaded items' paths plus the album title fallback.
    pub fn info_refresh_args(&self) -> Option<(Vec<PathBuf>, String)> {
        if self.items.is_empty() {
            return None;
        }
        let title = self.items[0].album.clone();
        Some((self.items.iter().map(|i| i.path.clone()).collect(), title))
    }

    /// Tag metadata arrived from the worker — upgrade item labels
    /// (same order the paths were spawned with). A tagged track number
    /// prefixes the title the way music players display it — with any
    /// number the title itself already carried stripped first, so
    /// "05 Renegade" tagged as track 5 doesn't render "05. 05 …".
    pub fn set_info(&mut self, infos: Vec<TrackInfo>) {
        for (item, info) in self.items.iter_mut().zip(infos) {
            item.title = track_title(&info);
            item.artist = info.artist;
            item.album = info.album;
            item.duration = info.duration;
            // Online items: the resolved thumbnail replaces the
            // guessed img.youtube.com candidate list (unless an edited
            // local cover exists — it wins).
            if let Some(u) = info.cover_url {
                item.cover = Self::item_cover(&item.path, &u);
            }
        }
        if let Some(p) = &self.playing && p.source == self.album_key {
            self.remember_playing(&p.path.clone());
        }
    }

    /// Index of `path` in the loaded items (the playing track).
    pub fn index_of(&self, path: &Path) -> Option<usize> {
        self.items.iter().position(|i| i.path == path)
    }

    /// (index, path, duration) triples in loaded order — the mini
    /// shell's flat track list.
    pub fn item_paths(&self) -> impl Iterator<Item = (usize, &Path, Option<f64>)> {
        self.items
            .iter()
            .enumerate()
            .map(|(i, it)| (i, it.path.as_path(), it.duration))
    }

    /// (index, path, title, album, duration) rows — the mini
    /// shell's playlist view (Lacrima's CoverItems list).
    pub fn item_rows(
        &self,
    ) -> impl Iterator<Item = (usize, &Path, &str, &str, Option<f64>)> {
        self.items.iter().enumerate().map(|(i, it)| {
            (
                i,
                it.path.as_path(),
                it.title.as_str(),
                it.album.as_str(),
                it.duration,
            )
        })
    }

    /// Fill an item's duration once it becomes known (resolved stream
    /// `dur=`, late metadata) — the mini list re-renders from this.
    pub fn set_item_duration(&mut self, path: &Path, secs: f64) {
        if let Some(p) = &mut self.playing && p.path == path {
            p.duration.get_or_insert(secs);
        }
        if let Some(it) = self.items.iter_mut().find(|i| i.path == path) {
            if it.duration.is_none() {
                it.duration = Some(secs);
            }
        }
    }

    /// Summed tag durations of the loaded items — the mini footer's
    /// total play time.
    pub fn total_duration(&self) -> f64 {
        self.items.iter().filter_map(|i| i.duration).sum()
    }

    /// Number of loaded items (the mini shell's "n of m" strip).
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Move the items at `from` (any order) into a block starting at
    /// `to`, where `to` counts positions in the sequence of NON-moved
    /// items — the mini playlist's drag-reorder (Lacrima's
    /// ListboxItemDragBehavior commit).
    pub fn move_items(&mut self, from: &[usize], to: usize) {
        let mut idx: Vec<usize> = from.to_vec();
        idx.sort_unstable();
        idx.dedup();
        idx.retain(|&i| i < self.items.len());
        if idx.is_empty() {
            return;
        }
        let sel: std::collections::HashSet<usize> = idx.iter().copied().collect();
        let mut moving = Vec::with_capacity(idx.len());
        let mut rest = Vec::with_capacity(self.items.len() - idx.len());
        for (i, it) in self.items.drain(..).enumerate() {
            if sel.contains(&i) {
                moving.push(it);
            } else {
                rest.push(it);
            }
        }
        let at = to.min(rest.len());
        for (j, it) in moving.into_iter().enumerate() {
            rest.insert(at + j, it);
        }
        self.items = rest;
        // Same persist path as the hold-to-lift reorder — file items
        // too, via the library's per-album item_order.
        self.reorder_dirty = true;
    }

    /// Reorder by VISIBLE position — the drag-reorder and Shift+arrow
    /// both work on cards as shown. The cards at `moving` (ascending
    /// positions) leave and re-enter as one run at `insert` among the
    /// rest; `items` is rebuilt from that order with each collapsed
    /// multi-disc group's hidden discs right behind its card. (Positions
    /// equal item indices only when nothing is grouped — treating them
    /// as indices dragged/moved the wrong game.) Selection follows the
    /// moved cards; `primary` indexes `moving`.
    fn reorder_visible(&mut self, moving: &[usize], primary: usize, insert: usize) {
        let vis = self.visible("");
        let moving: Vec<usize> = moving.iter().copied().filter(|&v| v < vis.len()).collect();
        if moving.is_empty() {
            return;
        }
        let set: std::collections::HashSet<usize> = moving.iter().copied().collect();
        let pulled: Vec<usize> = moving.iter().map(|&v| vis[v]).collect();
        let rest: Vec<usize> = vis
            .iter()
            .enumerate()
            .filter(|(v, _)| !set.contains(v))
            .map(|(_, &i)| i)
            .collect();
        let at = insert.min(rest.len());
        let mut new_vis = rest[..at].to_vec();
        new_vis.extend(&pulled);
        new_vis.extend(&rest[at..]);
        // Hidden discs of a collapsed set ride behind its card.
        let shown: std::collections::HashSet<usize> = vis.iter().copied().collect();
        let mut followers: HashMap<usize, Vec<usize>> = HashMap::new();
        for members in self.disc_groups().values() {
            if let Some(&head) = members.iter().find(|m| shown.contains(m)) {
                let hidden: Vec<usize> =
                    members.iter().copied().filter(|m| !shown.contains(m)).collect();
                if !hidden.is_empty() {
                    followers.insert(head, hidden);
                }
            }
        }
        let mut order = Vec::with_capacity(self.items.len());
        for &i in &new_vis {
            order.push(i);
            if let Some(f) = followers.get(&i) {
                order.extend(f);
            }
        }
        let placed: std::collections::HashSet<usize> = order.iter().copied().collect();
        order.extend((0..self.items.len()).filter(|i| !placed.contains(i)));
        let unchanged = order.iter().enumerate().all(|(k, &i)| k == i);
        let mut old: Vec<Option<Item>> =
            std::mem::take(&mut self.items).into_iter().map(Some).collect();
        self.items = order.iter().map(|&i| old[i].take().unwrap()).collect();
        let mut new_of = vec![0usize; order.len()];
        for (k, &i) in order.iter().enumerate() {
            new_of[i] = k;
        }
        self.sel_set = pulled.iter().map(|&i| new_of[i]).collect();
        self.sel = new_of[pulled[primary.min(pulled.len() - 1)]];
        self.sel_anchor = self.sel;
        if !unchanged {
            self.reorder_dirty = true;
        }
    }

    /// Reorder `items` to a persisted path order (`settings.library.
    /// item_order`): listed paths take their saved slots in order,
    /// unknown items keep their scan order appended at the end —
    /// `album_order`'s merge semantics applied inside one album.
    pub fn apply_order(&mut self, order: &[String]) {
        if order.is_empty() || self.items.is_empty() {
            return;
        }
        let pos: std::collections::HashMap<&str, usize> = order
            .iter()
            .map(|s| s.as_str())
            .enumerate()
            .map(|(i, s)| (s, i))
            .collect();
        let mut keyed: Vec<(usize, usize, Item)> = self
            .items
            .drain(..)
            .enumerate()
            .map(|(i, it)| {
                let p = pos
                    .get(it.path.to_string_lossy().as_ref())
                    .copied()
                    .unwrap_or(usize::MAX);
                (p, i, it)
            })
            .collect();
        keyed.sort_by_key(|(p, i, _)| (*p, *i));
        self.items = keyed.into_iter().map(|(.., it)| it).collect();
    }

    /// Queue a scroll-to for `path`'s item — the playing item drives
    /// the selection marker and gets scrolled into view on the next
    /// frame (transport next/prev, auto-advance on track end). The
    /// selection itself lands NOW: `pending_reveal` only carries the
    /// scroll, which needs ui() geometry — contexts that never run
    /// carousel.ui (the mini shell, a just-restored session) would
    /// otherwise leave `sel` on items[0] and play_fallback would
    /// resolve the wrong track.
    pub fn reveal(&mut self, path: &Path) {
        if let Some(idx) = self.index_of(path) {
            self.sel = idx;
            self.sel_set = BTreeSet::from([idx]);
            self.sel_anchor = idx;
        }
        self.pending_reveal = Some(path.to_path_buf());
    }

    /// Any items loaded (gates arrow-key ownership when no view has
    /// claimed selection yet).
    pub fn has_items(&self) -> bool {
        !self.items.is_empty()
    }

    /// Arrow-key navigation (ListBox directional nav): move the
    /// selection by `dx`/`dy` in *visible* order — ±1 horizontally in
    /// every mode, ±columns vertically in the grids — collapsing the
    /// multi-selection and scrolling the landing item into view.
    pub fn arrow(&mut self, filter: &str, dx: i32, dy: i32) {
        let visible = self.visible(filter);
        if visible.is_empty() {
            return;
        }
        // Selection filtered out of view anchors at the centered item.
        let pos = visible
            .iter()
            .position(|&i| i == self.sel)
            .unwrap_or_else(|| {
                self.current.round().clamp(0.0, (visible.len() - 1) as f32) as usize
            });
        let cols = self
            .nav_geo
            .as_ref()
            .map(|(g, _)| g.columns.max(1))
            .unwrap_or(1);
        let delta = match self.mode {
            // The carousel row has no rows — both axes step ±1.
            Mode::Carousel => dx + dy,
            _ => dx + dy * cols as i32,
        };
        let new_pos = (pos as i32 + delta).clamp(0, visible.len() as i32 - 1) as usize;
        if new_pos == pos {
            return;
        }
        let idx = visible[new_pos];
        self.sel = idx;
        self.sel_anchor = idx;
        self.sel_set = BTreeSet::from([idx]);
        self.sel_touched = true;
        self.reveal_visible(new_pos);
    }

    /// Shift+arrow — move the selection one step in `items` (the
    /// drag-reorder's keyboard twin: the whole selection moves as a
    /// contiguous run, gated on an unfiltered view). Same stepping
    /// as `arrow` — ±1 horizontally, ±columns vertically in grids.
    pub fn move_selection(&mut self, filter: &str, dx: i32, dy: i32) {
        if self.shelves.active.is_some() { return; }
        if (dx == 0 && dy == 0) || !filter.trim().is_empty() || self.rom_filter_title.is_some() {
            return;
        }
        // Steps count cards as shown (collapsed disc sets are one).
        let vis = self.visible("");
        let n = vis.len();
        if n < 2 {
            return;
        }
        let Some(sel_v) = vis.iter().position(|&i| i == self.sel) else {
            return;
        };
        let indices: Vec<usize> = if self.sel_set.is_empty() {
            vec![sel_v]
        } else {
            vis.iter()
                .enumerate()
                .filter(|(_, i)| self.sel_set.contains(i))
                .map(|(v, _)| v)
                .collect()
        };
        if indices.is_empty() {
            return;
        }
        let delta = self.nav_geo.as_ref().map_or(dx + dy, |(g, _)| {
            match g.column_rows {
                Some(rows) => dx * rows as i32 + dy,
                None => dx + dy * g.columns as i32,
            }
        });
        let pr = indices.iter().position(|&v| v == sel_v).unwrap_or(0);
        // Primary card's landing slot → block start, same formula as
        // the drag-commit.
        let drop_target = (sel_v as i32 + delta).clamp(0, n as i32 - 1) as usize;
        let insert = drop_target.saturating_sub(pr).min(n - indices.len());
        self.reorder_visible(&indices, pr, insert);
        let pos = self.visible("").iter().position(|&i| i == self.sel).unwrap_or(0);
        self.reveal_visible(pos);
    }

    /// Tab focus-in — scroll the current selection into view (a
    /// filtered-out selection lands on the centered item instead).
    pub fn focus(&mut self, filter: &str) {
        let visible = self.visible(filter);
        if visible.is_empty() {
            return;
        }
        let pos = visible
            .iter()
            .position(|&i| i == self.sel)
            .unwrap_or_else(|| {
                self.current.round().clamp(0.0, (visible.len() - 1) as f32) as usize
            });
        let idx = visible[pos];
        self.sel = idx;
        self.sel_anchor = idx;
        self.sel_set = BTreeSet::from([idx]);
        self.sel_touched = true;
        self.focus_flash = 1.0;
        self.reveal_visible(pos);
    }

    /// Scroll so visible-position `pos` is on screen — carousel
    /// centers it, grids glide just enough to show the whole card
    /// (same math as `pending_reveal`).
    fn reveal_visible(&mut self, pos: usize) {
        match self.mode {
            Mode::Carousel => {
                self.target = pos as f32;
                self.wheel_settle_at = None;
            }
            _ => {
                if let Some((g, rect)) = &self.nav_geo {
                    let inset = if self.library_layout() && self.mode != Mode::TextList {
                        GridFade::depth(*rect, g)
                    } else { 0. };
                    if let Some(cr) = g.card_rect(pos, self.grid_target) {
                        let (lo, hi) = if g.horizontal {
                            (cr.left() - rect.left() - inset, cr.right() - rect.right() + inset)
                        } else {
                            (cr.top() - rect.top() - inset, cr.bottom() - rect.bottom() + inset)
                        };
                        let delta = if lo < 0. { lo } else { hi.max(0.) };
                        self.grid_target = (self.grid_target + delta).clamp(0., g.max_scroll);
                    }
                }
            }
        }
    }

    /// Ctrl+A — every visible item selected. Filter-hidden items stay
    /// out, so a following Delete can't remove what isn't shown.
    pub fn select_all(&mut self, filter: &str) {
        self.sel_set = self.visible(filter).into_iter().collect();
        if let Some(&first) = self.sel_set.iter().next() {
            self.sel = first;
            self.sel_anchor = first;
        }
        if !self.sel_set.is_empty() {
            self.sel_touched = true;
        }
    }

    /// A user selection gesture happened since the last check — the
    /// app uses it to give the cover view Delete-key ownership.
    pub fn take_sel_touched(&mut self) -> bool {
        std::mem::take(&mut self.sel_touched)
    }

    /// The primary selection's path — Enter plays it like a
    /// double-click.
    pub fn primary_path(&self) -> Option<PathBuf> {
        self.items.get(self.sel).map(|i| i.path.clone())
    }

    /// The first item's path — the transport play button's fallback
    /// when no card is selected (Lacrima's TogglePlay →
    /// SelectedMediaItem; an opened album selects index 0 anyway).
    pub fn first_path(&self) -> Option<PathBuf> {
        self.items.first().map(|i| i.path.clone())
    }

    /// Select-on-press (Explorer/ListBox semantics): the selection
    /// lands on mouse-down, not on release — gating it on `clicked()`
    /// made every selection feel delayed. Shift extends a range from
    /// the anchor, Ctrl toggles the item, plain press singles it.
    /// Ranges run over *visible* items — filtered-out tracks never
    /// get silently selected.
    fn select_vi(&mut self, vi: usize, mods: egui::Modifiers, visible: &[usize]) {
        let idx = visible[vi];
        self.sel = idx;
        if mods.shift {
            let anchor_vi = visible
                .iter()
                .position(|&i| i == self.sel_anchor)
                .unwrap_or(vi);
            let (a, b) = (anchor_vi.min(vi), anchor_vi.max(vi));
            self.sel_set = visible[a..=b].iter().copied().collect();
        } else if mods.ctrl || mods.command {
            if !self.sel_set.remove(&idx) {
                self.sel_set.insert(idx);
            }
            self.sel_anchor = idx;
        } else {
            self.sel_set = BTreeSet::from([idx]);
            self.sel_anchor = idx;
        }
        self.sel_touched = true;
    }

    /// Selected items' paths (the Delete key payload).
    pub fn selected_paths(&self) -> Vec<PathBuf> {
        self.sel_set
            .iter()
            .filter_map(|&i| self.items.get(i))
            .map(|i| i.path.clone())
            .collect()
    }

    /// The item `dir` steps after `playing` in album order — the
    /// transport's Previous/Next target. `wrap` (RepeatAll) loops at
    /// the ends; otherwise the edge item returns `None`.
    pub fn step_path(&self, playing: &Path, dir: i32, wrap: bool) -> Option<PathBuf> {
        if !self.playback_order.is_empty() {
            let i = self.playback_order.iter().position(|p| p == playing)? as i32 + dir;
            let n = self.playback_order.len() as i32;
            return self.playback_order.get(if wrap { i.rem_euclid(n) } else { i } as usize).cloned();
        }
        let n = self.items.len();
        if n == 0 {
            return None;
        }
        let i = self.index_of(playing)? as i32 + dir;
        let j = if wrap {
            i.rem_euclid(n as i32)
        } else if i < 0 || i >= n as i32 {
            return None;
        } else {
            i
        };
        Some(self.items[j as usize].path.clone())
    }

    /// Title/artist/album for the top-left metadata block — the item's
    /// tags when `path` is a loaded track, filename fallbacks otherwise.
    pub(crate) fn shortcut(&self, path: &Path) -> Option<crate::shelves::Entry> {
        if self.shelves.active.is_some() {
            return self.playlist.get(self.sel).filter(|e| e.path == path)
                .or_else(|| self.playlist.iter().find(|e| e.path == path)).cloned();
        }
        let item = &self.items[self.index_of(path)?];
        let dir = self.album_key.as_deref()?;
        // A newly opened album may still be waiting for its metadata worker.
        let placeholder = path.file_stem().is_some_and(|s| s == item.title.as_str())
            || (crate::library::is_url(path)
                && crate::youtube::extract_video_id(&path.to_string_lossy()).as_deref() == Some(item.title.as_str()));
        let title = if placeholder {
            self.shelves.saved_title(dir, path).unwrap_or(&item.title)
        } else {
            &item.title
        };
        Some(crate::shelves::Entry {
            dir: dir.to_owned(),
            title: title.to_owned(),
            source: self.album_title.clone(),
            path: path.to_owned(),
        })
    }

    pub(crate) fn toggle_favorite(&mut self, path: &Path) {
        let index = self.menu_index.take().filter(|&i| self.playlist.get(i).is_some_and(|e| e.path == path));
        if let Some(entry) = index.map(|i| self.playlist[i].clone()).or_else(|| self.shortcut(path)) {
            if self.shelves.active == Some(Playlist::Favorites)
                && let Some(i) = self.playlist.iter().position(|e| *e == entry)
            {
                self.playlist.remove(i);
                self.items.remove(i);
                self.reset_positions();
                if let Some(next) = self.items.get(i.min(self.items.len().saturating_sub(1))) {
                    self.reveal(&next.path.clone());
                }
            }
            self.shelves.toggle(entry);
        }
    }

    pub fn remember_playing(&mut self, path: &Path) {
        self.playing = self.index_of(path).map(|i| {
            let item = &self.items[i];
            let unresolved = item.title == path.to_string_lossy()
                || path.file_stem().is_some_and(|s| s == item.title.as_str())
                || (crate::library::is_url(path)
                    && crate::youtube::extract_video_id(&path.to_string_lossy()).as_deref() == Some(item.title.as_str()));
            PlaybackLabels {
                path: path.to_owned(), source: self.album_key.clone(),
                title: item.title.clone(), artist: item.artist.clone(),
                album: item.album.clone(), duration: item.duration, unresolved, lookup: None,
            }
        });
    }

    /// Opening a different album cancels the old album's metadata job.
    /// Finish an outstanding lookup for the playing item independently.
    pub fn poll_playing_labels(&mut self, current: Option<&Path>) -> bool {
        let Some(p) = &mut self.playing else { return false };
        if current != Some(&p.path) {
            self.playing = None;
            return false;
        }
        if !p.unresolved || (p.source == self.album_key && self.items.iter().any(|i| i.path == p.path)) {
            return false;
        }
        let rx = p.lookup.get_or_insert_with(|| crate::library::spawn_track_info(
            vec![p.path.clone()], p.album.clone(),
        ));
        match rx.try_recv() {
            Ok(infos) => if let Some(info) = infos.into_iter().next() {
                p.title = track_title(&info);
                p.artist = info.artist;
                p.album = info.album;
                p.duration = info.duration.or(p.duration);
            },
            Err(std::sync::mpsc::TryRecvError::Empty) => return true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
        }
        p.lookup = None;
        p.unresolved = false;
        false
    }

    pub fn playing_duration(&self, path: &Path) -> Option<f64> {
        self.playing.as_ref().filter(|p| p.path == path).and_then(|p| p.duration)
            .or_else(|| self.index_of(path).and_then(|i| self.items[i].duration))
    }

    pub fn display_for(&self, path: &Path) -> (String, String, String) {
        if let Some(p) = &self.playing && p.path == path {
            return (p.title.clone(), p.artist.clone(), p.album.clone());
        }
        if let Some(i) = self.index_of(path) {
            let it = &self.items[i];
            return (it.title.clone(), it.artist.clone(), it.album.clone());
        }
        (
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
            String::new(),
            String::new(),
        )
    }

    /// The item the overlay labels should describe — the slider
    /// preview when hovering it, else the visually centered item.
    fn overlay_index(&self, visible: &[usize]) -> Option<usize> {
        if let Some(p) = self.preview {
            return visible.get(p).copied().or_else(|| visible.last().copied());
        }
        let i = self.current.round() as isize;
        if i < 0 || i as usize >= visible.len() {
            return None;
        }
        Some(visible[i as usize])
    }

    /// Item indices passing `filter` (MusicView's CoverItems filter —
    /// matches title, artist or album, case-insensitive, plus the
    /// caller-only `keywords` haystack) AND the caller's `subset`
    /// when one is set (Re/Decomp kind tabs).
    pub(crate) fn visible(&self, filter: &str) -> Vec<usize> {
        let f = self.visible_flat(filter);
        let groups = self.disc_groups();
        if groups.is_empty() {
            return f;
        }
        // Each multi-disc game shows once, at its lowest present disc
        // (so reordering that card moves the group); the expanded group
        // lists all its present discs there instead.
        let shown: std::collections::HashSet<usize> = f.iter().copied().collect();
        let mut member_of: HashMap<usize, &str> = HashMap::new();
        for (k, m) in &groups {
            for &i in m {
                member_of.insert(i, k.as_str());
            }
        }
        let mut out = Vec::with_capacity(f.len());
        for &i in &f {
            let Some(&k) = member_of.get(&i) else {
                out.push(i);
                continue;
            };
            let present: Vec<usize> =
                groups[k].iter().copied().filter(|m| shown.contains(m)).collect();
            if present.first() != Some(&i) {
                continue;
            }
            if self.expanded_group.as_deref() == Some(k) {
                out.extend(present);
            } else {
                out.push(i);
            }
        }
        out
    }

    /// `(group key, display title, disc number)` for a ROM item named
    /// as one disc of a set; `None` outside ROM lists.
    fn disc_info(&self, idx: usize) -> Option<(String, String, u32)> {
        if !self.rom_mode || self.shelves.active.is_some() {
            return None;
        }
        let it = self.items.get(idx)?;
        let stem = it.path.file_stem()?.to_string_lossy().into_owned();
        let (base, disc) = crate::disc_group::parse(&stem)?;
        // A resolved database title reads better than the file stem.
        let title = crate::disc_group::parse(&it.title)
            .map(|(b, _)| b)
            .unwrap_or_else(|| base.clone());
        Some((crate::disc_group::group_key(&base), title, disc))
    }

    /// Multi-disc games with 2+ discs in the list: key → item indices
    /// ordered by disc number.
    fn disc_groups(&self) -> HashMap<String, Vec<usize>> {
        let mut g: HashMap<String, Vec<(u32, usize)>> = HashMap::new();
        if self.rom_mode {
            for i in 0..self.items.len() {
                if let Some((k, _, d)) = self.disc_info(i) {
                    g.entry(k).or_default().push((d, i));
                }
            }
        }
        g.into_iter()
            .filter(|(_, v)| v.len() > 1)
            .map(|(k, mut v)| {
                v.sort();
                (k, v.into_iter().map(|(_, i)| i).collect())
            })
            .collect()
    }

    /// For a card standing in for a collapsed group: (key, title,
    /// member indices by disc).
    fn collapsed_group(
        &self,
        idx: usize,
        groups: &HashMap<String, Vec<usize>>,
    ) -> Option<(String, String, Vec<usize>)> {
        let (k, title, _) = self.disc_info(idx)?;
        let members = groups.get(&k)?;
        (self.expanded_group.as_deref() != Some(k.as_str())).then(|| (k, title, members.clone()))
    }

    /// What a click on item `idx` does (`double`: egui reports a
    /// double-click; `now`: input time). A collapsed multi-disc card opens
    /// in place — the player then picks a disc instead of launching disc
    /// 1. A double-click on a collapsed card is two clicks: the first one
    /// expands it, and the second must not play the disc that now sits
    /// under the pointer (it did: double-clicking a closed set started
    /// its first disc).
    fn click_outcome(&mut self, idx: usize, double: bool, now: f64) -> Click {
        let groups = self.disc_groups();
        if let Some((k, _, _)) = self.collapsed_group(idx, &groups) {
            self.group_anim_pending = Some(k.clone());
            self.expanded_group = Some(k.clone());
            self.expanded_by_click = Some((k, now));
            return Click::Expanded;
        }
        if !double {
            return Click::Select;
        }
        let finishes_expand = self.expanded_by_click.take().is_some_and(|(k, t)| {
            now - t < EXPAND_CLICK_WINDOW && self.disc_info(idx).is_some_and(|d| d.0 == k)
        });
        if finishes_expand { Click::Select } else { Click::Play }
    }

    /// Enter / activation on a collapsed multi-disc card expands it to
    /// pick a disc instead of launching disc 1. True when it expanded.
    pub fn expand_selected_group(&mut self) -> bool {
        let groups = self.disc_groups();
        match self.collapsed_group(self.sel, &groups) {
            Some((k, _, _)) => {
                self.group_anim_pending = Some(k.clone());
                self.expanded_group = Some(k);
                true
            }
            None => false,
        }
    }

    /// Collapse the expanded group once the selection lands outside it,
    /// keeping the selected card's carousel position steady.
    fn collapse_if_left(&mut self, filter: &str) {
        let Some(k) = self.expanded_group.clone() else {
            return;
        };
        if self.disc_info(self.sel).map(|d| d.0).as_deref() == Some(k.as_str()) {
            return;
        }
        let before = self.visible(filter).iter().position(|&i| i == self.sel);
        self.group_anim_pending = Some(k);
        self.expanded_group = None;
        let after = self.visible(filter).iter().position(|&i| i == self.sel);
        if let (Some(b), Some(a)) = (before, after) {
            let shift = b as f32 - a as f32;
            self.current -= shift;
            self.target -= shift;
        }
    }

    /// `visible()` before multi-disc grouping.
    fn visible_flat(&self, filter: &str) -> Vec<usize> {
        let q = filter.trim().to_lowercase();
        self.items
            .iter()
            .enumerate()
            .filter(|(_, i)| {
                self.subset
                    .as_ref()
                    .map(|s| s.contains(&i.path))
                    .unwrap_or(true)
            })
            .filter(|(_, i)| {
                q.is_empty()
                    || i.title.to_lowercase().contains(&q)
                    || i.artist.to_lowercase().contains(&q)
                    || i.album.to_lowercase().contains(&q)
                    || i.keywords.to_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Best texture for an item: its own embedded art, the album's
    /// top cover when that failed, else the shared placeholder.
    fn item_tex(row: &mut AlbumRow, ctx: &egui::Context, item: &Item) -> egui::TextureHandle {
        if let Some(t) = row.cover_tex(ctx, &item.cover) {
            return t;
        }
        if let Some(fb) = &item.fallback {
            if row.cover_failed(&item.cover) {
                if let Some(t) = row.cover_tex(ctx, fb) {
                    return t;
                }
            } else if let Some(t) = row.cached_tex(fb) {
                // Own cover still decoding: the fallback art it had
                // before stays up instead of flashing the placeholder.
                return t;
            }
        }
        row.placeholder_tex(ctx)
    }

    // ----------------------------------------------------------------
    // Physics — CompositionCarouselVisualHandler::OnAnimationFrameUpdate
    // ----------------------------------------------------------------
    fn step(&mut self, dt: f32, pointer_scrolling: bool, max_index: f32) {
        let distance = self.target - self.current;
        if pointer_scrolling {
            // Track the pointer-driven target with a fast exponential
            // so covers glide at display refresh even when pointer
            // events arrive slower than vsync.
            let a = 1.0 - (-dt / FOLLOW_TAU).exp();
            let prev = self.current;
            self.current += distance * a;
            self.velocity = (self.current - prev) / dt.max(1e-6);
        } else {
            self.velocity += (distance * SPRING_K - self.velocity * SPRING_C) * dt;
            self.current += self.velocity * dt;
            // Settle: round a fractional target once nearly still.
            // Skipped while an item drag is active — the edge
            // auto-scroll feeds small fractional deltas that this
            // rounding would eat before the spring could move.
            if self.item_drag.is_none() {
                let nearest = self.target.round();
                if (self.target - nearest).abs() > 0.0001
                    && distance.abs() < 0.08
                    && self.velocity.abs() < 0.18
                {
                    self.target = nearest.clamp(0.0, max_index);
                }
            }
        }
        let distance = self.target - self.current;
        if distance.abs() < 0.0005 && self.velocity.abs() < 0.005 {
            self.current = self.target;
            self.velocity = 0.0;
        }
        self.pulse += dt * 3.1;
        if self.transition_alpha < 1.0 {
            self.transition_alpha = (self.transition_alpha + dt / 0.35).min(1.0);
        }
        // Wheel settle: last notch +180ms snaps the target to nearest.
        if let Some(deadline) = self.wheel_settle_at {
            if Instant::now() >= deadline {
                self.wheel_settle_at = None;
                self.target = self.target.round().clamp(0.0, max_index);
            }
        }
    }

    /// Grid scroll spring — same model, px units, stiffer feel.
    fn step_grid(&mut self, dt: f32, max_scroll: f32, direct: bool) {
        if direct {
            let a = 1.0 - (-dt / FOLLOW_TAU).exp();
            let prev = self.grid_current;
            self.grid_current += (self.grid_target - self.grid_current) * a;
            self.grid_vel = (self.grid_current - prev) / dt.max(1e-6);
        } else {
            let d = self.grid_target - self.grid_current;
            self.grid_vel += (d * 140.0 - self.grid_vel * 22.5) * dt;
            self.grid_current += self.grid_vel * dt;
            if d.abs() < 0.05 && self.grid_vel.abs() < 0.5 {
                self.grid_current = self.grid_target;
                self.grid_vel = 0.0;
            }
        }
        self.grid_target = self.grid_target.clamp(0.0, max_scroll.max(0.0));
        self.grid_current = self.grid_current.clamp(0.0, max_scroll.max(0.0) + 1.0);
    }

    /// Shared press bookkeeping: anchor + smoothed velocity.
    fn press_update(press: &mut Press, p: Pos2, dt: f32, px_per_unit: f32, axis_x: bool) {
        let d = if axis_x {
            p.x - press.last.x
        } else {
            p.y - press.last.y
        };
        if dt > 1e-6 {
            let instant = -d / (px_per_unit * dt);
            // ~45ms exponential window keeps the release fling stable
            // across bursty pointer event delivery.
            let a = 1.0 - (-dt / 0.045).exp();
            press.vel += (instant - press.vel) * a;
        }
        press.last = p;
        press.last_move = Instant::now();
    }

    /// Whether an items move was committed since the last check —
    /// the app persists the new url order (tile fan follows too).
    pub fn take_reorder_dirty(&mut self) -> bool {
        std::mem::take(&mut self.reorder_dirty)
    }

    /// Where `index` displays while the dragged block targets
    /// `block_start` (ComputeDisplaySlot extended to a contiguous run
    /// — ListboxItemDragBehavior's ShiftItemsForSwap): dragged items
    /// own the block slots, the rest shift around them. After the
    /// commit this mapping IS the new item order, so the landing is
    /// seamless.
    fn display_slot(index: usize, dragged: &[usize], block_start: usize) -> usize {
        match dragged.binary_search(&index) {
            Ok(rank) => block_start + rank,
            Err(ins) => {
                let rank = index - ins;
                if rank < block_start {
                    rank
                } else {
                    rank + dragged.len()
                }
            }
        }
    }

    /// Block start for a drag: the primary's target slot minus its
    /// rank in the dragged set (Lacrima's blockToIndex clamp).
    fn block_start(d: &ItemDrag, count: usize) -> usize {
        let pr = d.indices.binary_search(&d.index).unwrap_or(0);
        d.drop_target
            .min(count.saturating_sub(1))
            .saturating_sub(pr)
            .min(count.saturating_sub(d.indices.len()))
    }

    fn disp_index(&self, vi: usize, n: usize, landing: f32) -> f32 {
        let Some(d) = &self.item_drag else { return vi as f32 };
        if let Some(slide) = d.slides.get(&vi) {
            return vi as f32 + slide.pose(landing).x;
        }
        Self::display_slot(vi, &d.indices, Self::block_start(d, n)) as f32
    }

    /// Pick from the unshifted shelf, using the carried cover's aspect
    /// at each destination. Moving the neighbors must never move the hit
    /// boundaries. Limit work to the projected arc, even for large albums.
    #[allow(clippy::too_many_arguments)]
    fn carousel_gap(
        &self, d: &mut ItemDrag, vis: &[usize], area: Rect, row: &mut AlbumRow,
        ctx: &egui::Context, cfg: &settings::Carousel, s: f32, dt: f32,
    ) {
        let origin = area.center() + Vec2::Y * cfg.vertical_offset * s;
        let Ok(primary) = d.indices.binary_search(&d.index) else { return };
        let tex = Self::item_tex(row, ctx, &self.items[vis[d.index]]);
        let (w, h) = Self::item_size(&tex, cfg, s);
        let Some(&from) = d.covers.get(primary) else { return };
        let held = self.item_corners(from.tx, from.tz, from.rot, from.scale,
            d.center - from.offset(), w, h);
        let held = Rect::from_points(&held);
        let n = vis.len();
        let allowed = |v: f32| (v as usize).clamp(primary, n - d.indices.len() + primary);
        let first = allowed((self.current - VISIBLE_RANGE).ceil());
        let last = allowed((self.current + VISIBLE_RANGE).floor());
        let aim = d.center.x.clamp(area.left(), area.right());
        let mut best = d.drop_target;
        let mut distance = f32::INFINITY;
        for slot in first..=last {
            let x = origin.x + self.slot_x(slot, w, h, cfg, s);
            // A small dead band prevents flicker at the midpoint.
            let score = (aim - x).abs() - if slot == d.drop_target { 5. * s } else { 0. };
            if score < distance {
                best = slot;
                distance = score;
            }
        }
        d.drop_target = best;
        let bs = Self::block_start(d, n);
        // Only the carried face needs clearance. Reserving both its old
        // and new projections made the entire fan lurch at each midpoint.
        let pad = 14. * s;
        let left = held.left() - pad;
        let right = held.right() + pad;
        let mut push = [0.0_f32; 2];
        let mut neighbors = Vec::with_capacity(16);
        let range = VISIBLE_RANGE + 1. + d.indices.len() as f32;
        let start = ((self.current - range) as usize).min(n);
        let end = ((self.current + range).ceil() as usize).min(n);
        d.slides.retain(|&vi, _| (start..end).contains(&vi));
        for vi in start..end {
            if d.indices.binary_search(&vi).is_ok() { continue; }
            let dest = Self::display_slot(vi, &d.indices, bs);
            let tex = Self::item_tex(row, ctx, &self.items[vis[vi]]);
            let (tx, tz, rot, sc, w, h) = self.item_geo(dest as f32, &tex, cfg, s);
            let face = Rect::from_points(&self.item_corners(tx, tz, rot, sc, origin, w, h));
            let (side, clearance, depth) = if dest < bs {
                (0, face.right() - left, bs - dest - 1)
            } else {
                (1, right - face.left(), dest - (bs + d.indices.len()))
            };
            push[side] = push[side].max(clearance);
            let x = tx * PROJECTION_DIST / (PROJECTION_DIST - tz);
            let home = self.slot_x(vi, w, h, cfg, s);
            neighbors.push((vi, dest, side, depth, clearance, x - home));
        }
        // Taper the extra spacing into the stack while keeping each
        // projected edge outside the gap once the motion has settled.
        for (vi, dest, side, depth, clearance, travel) in neighbors {
            let space = clearance.max(push[side] * 0.70_f32.powi(depth as i32));
            let slide = d.slides.entry(vi).or_default();
            slide.home = Vec2::new(dest as f32 - vi as f32, travel);
            let extra = if side == 0 { -space } else { space };
            slide.approach(slide.home + Vec2::Y * extra, dt);
        }
    }

    fn slot_x(&self, vi: usize, w: f32, h: f32, cfg: &settings::Carousel, s: f32) -> f32 {
        let (tx, tz, _, _) = self.item_transform(vi as f32, w, h, BASE_W * s * cfg.scale, cfg, s);
        tx * PROJECTION_DIST / (PROJECTION_DIST - tz)
    }

    /// Screen center of the (undisplaced) slot `vi` — a grid card's
    /// rect center, or the carousel item's projected center.
    #[allow(clippy::too_many_arguments)]
    fn slot_center(
        &self,
        vi: usize,
        item_index: usize,
        mode: Mode,
        geo: Option<&GridGeo>,
        grid_area: Rect,
        row: &mut AlbumRow,
        ctx: &egui::Context,
        cfg: &settings::Carousel,
        s: f32,
    ) -> Option<Pos2> {
        match mode {
            Mode::Carousel => {
                let item = self.items.get(item_index)?;
                let tex = Self::item_tex(row, ctx, item);
                let (tx, tz, rot, sc, _w, _h) = self.item_geo(vi as f32, &tex, cfg, s);
                let center = Pos2::new(
                    grid_area.center().x,
                    grid_area.center().y + cfg.vertical_offset * s,
                );
                Some(Self::project(tx, tz, rot, sc, center, 0.0, 0.0).0)
            }
            _ => geo
                .and_then(|g| g.card_rect(vi, self.grid_current))
                .map(|r| r.center()),
        }
    }

    /// (home offset, glued offset) of dragged item rank `k` relative
    /// to the primary card's slot — home is its own slot, glued is
    /// the contiguous slot `k - primary_rank` away from the primary's
    /// (Lacrima's _targetOffsetsRelPrimary). Uniform grid layout makes
    /// both scroll-independent; carousel-mode drags are singletons.
    fn drag_item_offsets(&self, d: &ItemDrag, k: usize, geo: Option<&GridGeo>) -> (Vec2, Vec2) {
        let Some(g) = geo else {
            return (Vec2::ZERO, Vec2::ZERO);
        };
        let pr = d.indices.iter().position(|&i| i == d.index).unwrap_or(0);
        let Some(pc) = g.card_rect(d.index, 0.0).map(|r| r.center()) else {
            return (Vec2::ZERO, Vec2::ZERO);
        };
        let home = g
            .card_rect(d.indices[k], 0.0)
            .map(|r| r.center() - pc)
            .unwrap_or(Vec2::ZERO);
        let glued = g
            .card_rect(d.index + k - pr, 0.0)
            .map(|r| r.center() - pc)
            .unwrap_or(Vec2::ZERO);
        (home, glued)
    }

    /// A dragged card's live offset from the primary's floating
    /// center: grid members ease from their own slots into the glued
    /// block; carousel members fan out horizontally under the pointer
    /// (a pile — the honest equivalent of collapsed margins on a
    /// curved layout).
    fn drag_member_offset(&self, d: &ItemDrag, k: usize, geo: Option<&GridGeo>, s: f32) -> Vec2 {
        let pr = d.indices.iter().position(|&i| i == d.index).unwrap_or(0);
        match geo {
            Some(_) => {
                let (home, glued) = self.drag_item_offsets(d, k, geo);
                let e = 1.0 - (1.0 - d.glue).powi(3);
                home + (glued - home) * e
            }
            None => {
                let stack = Vec2::new((k as f32 - pr as f32) * 36.0 * s, 0.0);
                if d.covers.is_empty() { return stack; }
                let home = d.covers[k].offset() - d.covers[pr].offset();
                home + (stack - home) * ease_out_cubic(d.lift)
            }
        }
    }

    /// Hold-to-lift item reorder: a press that stays put for
    /// REORDER_HOLD_MS floats the item off its slot; the card then
    /// tracks the pointer 1:1 (grab offset preserved), neighbors ease
    /// aside to open the gap, edge zones auto-scroll, and release
    /// glides the card home before `items` is permuted. `reorderable`
    /// is `filter.is_empty()` — a filtered view's permutation would be
    /// ambiguous.
    #[allow(clippy::too_many_arguments)]
    fn update_item_drag(
        &mut self,
        ctx: &egui::Context,
        grid_area: Rect,
        vis: &[usize],
        row: &mut AlbumRow,
        geo: Option<&GridGeo>,
        mode: Mode,
        cfg: &settings::Carousel,
        dt: f32,
        interactive: bool,
        reorderable: bool,
        s: f32,
    ) {
        // Drag positions are VISIBLE positions (collapsed disc sets
        // are one card) — never item indices.
        if self.item_drag.is_none() && self.press.is_none() { return; }
        let n = vis.len();
        if self
            .item_drag
            .as_ref()
            .map(|d| d.index >= n || d.indices.iter().any(|&i| i >= n))
            .unwrap_or(false)
        {
            self.item_drag = None;
        }

        // Drop glide: ease the card home, then permute the model —
        // the whole dragged block moves as one contiguous run,
        // selection following it (Lacrima's TryReorderItems).
        let landed = if let Some(d) = &mut self.item_drag && let Some(c) = &mut d.commit {
            // Keep the slide in flight on release. Changing its goal closes
            // the extra spacing without a sudden stop or kick.
            for slide in d.slides.values_mut() {
                slide.approach(slide.home, dt);
            }
            c.progress += dt / ITEM_COMMIT_SECS;
            c.progress >= 1.0
        } else { false };
        if landed {
            let d = self.item_drag.take().unwrap();
            let mut indices = d.indices.clone();
            indices.retain(|&i| i < n);
            if !indices.is_empty() {
                let pr = indices.iter().position(|&i| i == d.index).unwrap_or(0);
                let insert = d
                    .drop_target
                    .min(n - 1)
                    .saturating_sub(pr)
                    .min(n - indices.len());
                self.reorder_visible(&indices, pr, insert);
            }
            return;
        }
        if self
            .item_drag
            .as_ref()
            .map(|d| d.commit.is_some())
            .unwrap_or(false)
        {
            return;
        }

        let (pointer, down) = ctx.input(|i| (i.pointer.latest_pos(), i.pointer.primary_down()));

        if self.item_drag.is_none() {
            // Still-holding press -> lift. Any earlier movement already
            // committed the gesture to scroll (press.moved).
            if !(interactive && reorderable && down) || n == 0 {
                return;
            }
            let Some(pr) = &self.press else { return };
            if pr.moved || pr.at.elapsed().as_millis() < REORDER_HOLD_MS {
                return;
            }
            let Some(vi) = pr.item.filter(|&vi| vi < n) else {
                return;
            };
            let Some(c) = self.slot_center(vi, vis[vi], mode, geo, grid_area, row, ctx, cfg, s) else {
                return;
            };
            let grab = pointer.unwrap_or(pr.start) - c;
            // Drag set: the selection when the held card is part of
            // it, else just the held card (Lacrima's _draggedIndices).
            let indices: Vec<usize> = if self.sel_set.contains(&vis[vi]) {
                vis.iter()
                    .enumerate()
                    .filter(|(_, i)| self.sel_set.contains(i))
                    .map(|(v, _)| v)
                    .collect()
            } else {
                vec![vi]
            };
            let mut covers = Vec::new();
            if mode == Mode::Carousel {
                for &v in &indices {
                    let tex = Self::item_tex(row, ctx, &self.items[vis[v]]);
                    let (tx, tz, rot, sc, _, _) = self.item_geo(v as f32, &tex, cfg, s);
                    covers.push(LiftedCover {
                        tx, tz, rot, scale: sc * (1. + 0.08 * self.pop),
                        distance: (v as f32 - self.current).abs(),
                    });
                }
            }
            self.item_drag = Some(ItemDrag {
                covers,
                index: vi,
                indices,
                grab,
                center: c,
                drop_target: vi,
                swap: HashMap::new(), slides: HashMap::new(), edge_speed: 0.,
                glue: 0.0,
                lift: 0.0,
                commit: None,
            });
            self.press = None;
            ctx.request_repaint();
            return;
        }

        if let Some(p) = pointer.filter(|_| interactive && down) {
            // Ramp edge speed with both pointer depth and time in the zone.
            let zone = DRAG_EDGE_ZONE * s;
            match mode {
                Mode::Carousel => {
                    let speed = carousel_edge_speed(p.x, grid_area, zone, n);
                    let d = self.item_drag.as_mut().unwrap();
                    if speed * d.edge_speed < 0. {
                        d.edge_speed = 0.;
                    }
                    // Integrate the ramp over the frame. Sampling just its
                    // final speed gives a large first jump at low refresh rates.
                    let tau = if speed.abs() < d.edge_speed.abs() { 0.02 } else { 0.085 };
                    let change = (speed - d.edge_speed) * (1. - (-dt / tau).exp());
                    let distance = speed * dt - change * tau;
                    d.edge_speed += change;
                    if distance.abs() > 0.00001 {
                        // Start at the painted position even if a wheel
                        // scroll was still settling when the card lifted.
                        let next = self.current + distance;
                        self.current = next.clamp(0., (n - 1) as f32);
                        if self.current != next { d.edge_speed = 0.; }
                        self.target = self.current;
                        self.velocity = 0.0;
                        self.wheel_settle_at = None;
                    }
                }
                _ => {
                    if let Some(g) = geo {
                        let (a, lo, hi) = if g.horizontal {
                            (p.x, grid_area.min.x, grid_area.max.x)
                        } else {
                            (p.y, grid_area.min.y, grid_area.max.y)
                        };
                        let f = if a < lo + zone {
                            -(((lo + zone - a) / zone).min(1.0).powi(2))
                        } else if a > hi - zone {
                            ((a - (hi - zone)) / zone).min(1.0).powi(2)
                        } else {
                            0.0
                        };
                        if f != 0.0 {
                            // Gentler boost for card grids — px speed
                            // scales less aggressively than the carousel's
                            // index speed.
                            let gboost = 1.0 + (n as f32 / 60.0).min(1.5);
                            self.grid_target = (self.grid_target
                                + f * DRAG_EDGE_GRID_SPEED * gboost * dt)
                                .clamp(0.0, g.max_scroll);
                            self.grid_current = self.grid_target;
                            self.grid_vel = 0.0;
                        }
                    }
                }
            }
        }

        // Hit-test after scrolling, including the final pointer event on
        // release. The preview and commit use the same insertion index.
        if mode == Mode::Carousel && interactive && let Some(p) = pointer {
            let mut d = self.item_drag.take().unwrap();
            d.center = p - d.grab;
            self.carousel_gap(&mut d, vis, grid_area, row, ctx, cfg, s, dt);
            self.item_drag = Some(d);
        }

        // Released (or view went inactive) — glide to the target slot.
        if !interactive || !down {
            // Pin the list's scroll springs for the glide — if the
            // carousel is still drifting (edge auto-scroll tail,
            // wheel settle), the slots move under the gliding card
            // and it has to slide again after landing.
            if mode == Mode::Carousel {
                // Keep the shelf at the pose used for the last preview.
                self.target = self.current.clamp(0., (n - 1) as f32);
            }
            self.current = self.target;
            self.velocity = 0.0;
            self.grid_current = self.grid_target;
            self.grid_vel = 0.0;
            self.wheel_settle_at = None;
            let bs = {
                let d = self.item_drag.as_ref().unwrap();
                Self::block_start(d, n)
            };
            let len = self.item_drag.as_ref().unwrap().indices.len();
            // Every dragged card glides from where it floats now into
            // its own landing slot (the block's contiguous run).
            let mut starts = Vec::with_capacity(len);
            let mut targets = Vec::with_capacity(len);
            for k in 0..len {
                let off = {
                    let d = self.item_drag.as_ref().unwrap();
                    self.drag_member_offset(d, k, geo, s)
                };
                let drag = self.item_drag.as_ref().unwrap();
                let c = drag.center;
                starts.push(c + off);
                targets.push(
                    self.slot_center(bs + k, vis[drag.indices[k]], mode, geo, grid_area, row, ctx, cfg, s)
                        .unwrap_or(c + off),
                );
            }
            self.item_drag.as_mut().unwrap().commit = Some(ItemCommit {
                starts,
                targets,
                progress: 0.0,
            });
            ctx.request_repaint();
            return;
        }
        let Some(p) = pointer else { return };

        {
            let d = self.item_drag.as_mut().unwrap();
            // The held face follows the grab point. Only the shelf eases.
            d.center = p - d.grab;
            d.lift = (d.lift + dt / 0.14).min(1.0);
        }
        let center = self.item_drag.as_ref().unwrap().center;

        if let Some(g) = geo.filter(|_| mode != Mode::Carousel) {
            let mut best = 0;
            let mut best_d = f32::INFINITY;
            for vi in 0..n {
                let Some(card) = g.card_rect(vi, self.grid_current) else { continue };
                let dd = (card.center() - center).length_sq();
                if dd < best_d { best_d = dd; best = vi; }
            }
            self.item_drag.as_mut().unwrap().drop_target = best;
        }
        {
            let d = self.item_drag.as_mut().unwrap();
            // Selected cards glue into a contiguous block (Lacrima's
            // AnimateGlue ~150ms ease-out).
            let g_want = (d.indices.len() > 1) as u8 as f32;
            d.glue += (g_want - d.glue) * (1.0 - (-dt / 0.05).exp());
            if g_want == 0.0 && d.glue < 0.01 {
                d.glue = 0.0;
            }
        }
        if mode != Mode::Carousel {
            let d = self.item_drag.as_mut().unwrap();
            let step = 1.0 - (-dt / ITEM_SWAP_TAU).exp();
            let bs = Self::block_start(d, n);
            for vi in 0..n {
                if d.indices.binary_search(&vi).is_ok() {
                    continue;
                }
                let disp = Self::display_slot(vi, &d.indices, bs);
                let want = if disp == vi { 0.0 } else { 1.0 };
                let cur = d.swap.get(&vi).copied().unwrap_or(0.0);
                let next = cur + (want - cur) * step;
                if want == 0.0 && next.abs() < 0.01 {
                    d.swap.remove(&vi);
                } else {
                    d.swap.insert(vi, next);
                }
            }
        }

        ctx.request_repaint();
    }

    // ----------------------------------------------------------------
    // Entry point — paints the cover view and handles input.
    // `playing` is the currently loaded track path (glow + pulse).
    // ----------------------------------------------------------------
    /// `rect` is the visible cover view (input gating, scrollbar dock);
    /// `grid_area` is the layout/paint region for the grid modes. They
    /// differ while the EQ drawer lifts the transport band — the grid
    /// keeps its row/column count and the band simply covers whatever
    /// slides under it (Avalonia's ClipToBounds=False cover row).
    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        grid_area: Rect,
        row: &mut AlbumRow,
        playing: Option<&Path>,
        playing_loading: bool,
        filter: &str,
        cfg: &settings::Carousel,
        mode: Mode,
        alpha: f32,
        interactive: bool,
        reorder_armed: bool,
        s: f32,
    ) -> Action {
        let mut action = Action::None;
        let ctx = ui.ctx().clone();
        let dt = ctx.input(|i| i.stable_dt).min(0.1);
        let painter = ui.painter().clone();

        // Window resize: every pointer coordinate re-maps, so any
        // press/drag in flight is stale (the resize-grip press used to
        // pop a card into drag mode as the window moved under it).
        // New presses are blocked while the screen rect keeps changing.
        let screen = ctx
            .input(|i| i.viewport().inner_rect)
            .unwrap_or(Rect::NOTHING);
        let resizing = self.resize.update(screen);
        if resizing {
            self.press = None;
            self.item_drag = None;
            self.sb_drag = None;
        }

        // Layout-mode switch: the outgoing view stays painted as a
        // fading ghost while the new one fades in (see the paint
        // dispatch below). `mode_t` drives the crossfade.
        let indexed = self.rom_mode || self.audio_view || self.decomp_menu;
        let audio = self.audio_view;
        let games = self.rom_mode && !self.decomp_menu;
        let library = self.library_layout();
        let canvas = rect;
        let project = self.decomp_menu;
        let bounds_for = |layout| {
            let (mut grid, mut view) = layout_bounds(
                grid_area, rect, layout, indexed, s,
            );
            if library && layout != Mode::Carousel {
                let k = s.min(rect.height()/680.).min(rect.width()/960.);
                if layout == Mode::TextList {
                    view.max.x = rect.left() + rect.width() * if audio { 0.55 } else { 0.51 };
                    view.min.x += rect.width()*0.035;
                    view.min.y += 126.*k;
                } else {
                    if project { view.max.y = grid_area.bottom(); }
                    else { view.max.y -= 153.*k; }
                    view = view.shrink2(Vec2::new(rect.width()*0.045,0.));
                }
                grid = view;
            }
            (grid, view)
        };
        let rail_for = |layout| {
            let area = rect;
            if audio && layout == Mode::Carousel {
                oxide::audio_rail_area(area)
            } else { area }
        };
        let (grid_area, rect) = bounds_for(mode);
        let switched = mode != self.mode;
        if switched {
            if indexed {
                self.sb_drag = None;
                self.legend = Default::default();
                if let Some(idx) = if self.mode == Mode::Carousel {
                    self.overlay_index(&self.visible(filter))
                } else {
                    Some(self.sel)
                } {
                    self.pending_reveal = self.items.get(idx).map(|it| it.path.clone());
                }
            }
            let scroll = if self.mode == Mode::Carousel { self.current } else { self.grid_current };
            if self.layers.is_empty() {
                self.layers.push(LayoutLayer { mode: self.mode, start: 1., scroll });
            } else {
                for layer in &mut self.layers {
                    layer.start = layer.weight(self.mode, self.mode_t);
                    if layer.mode == self.mode { layer.scroll = scroll; }
                }
                self.layers.retain(|l| l.start > 0.001);
            }
            if !self.layers.iter().any(|l| l.mode == mode) {
                self.layers.push(LayoutLayer { mode, start: 0., scroll: 0. });
            }
            if indexed && mode != Mode::Carousel {
                // Pixel offsets have meaning only within the same layout.
                let offset = self.layers.iter().find(|l| l.mode == mode).map_or(0., |l| l.scroll);
                self.grid_target = offset;
                self.grid_current = offset;
            }
            self.mode = mode;
            self.mode_t = 0.;
            self.press = None;
            self.item_drag = None;
            self.group_anim = None;
            self.group_anim_pending = None;
            self.last_rects.clear();
        } else if self.mode_t < 1. {
            self.mode_t = (self.mode_t + dt.min(1. / 30.) / MODE_FADE_SECS).min(1.);
            if self.mode_t >= 1. { self.layers.clear(); }
        }

        self.collapse_if_left(filter);
        // The 3D carousel re-centers by index instead — only the grids
        // animate a group's expand/collapse.
        if self.mode == Mode::Carousel {
            self.group_anim_pending = None;
            self.group_anim = None;
            self.last_rects.clear();
        }
        let visible = self.visible(filter);
        // Reorder permutes `items` by visible position — under a
        // filter that mapping is ambiguous, so the gesture is off.
        let reorderable = filter.trim().is_empty() && self.shelves.active.is_none() && self.rom_filter_title.is_none();
        // Shift held = reorder armed — the selection lifts slightly,
        // signaling it can be moved. A still press on an item arms it
        // the same way (the hold-to-lift cue) and a live drag keeps
        // it up until the drop lands. Eases in fast, settles out.
        let press_armed = matches!(&self.press, Some(p) if !p.moved && p.item.is_some());
        let lift_target = if (reorder_armed && reorderable && !visible.is_empty())
            || (interactive && press_armed)
        {
            1.0
        } else {
            0.0
        };
        let rate = dt / if lift_target > self.pop { 0.12 } else { 0.18 };
        self.pop = (self.pop + (lift_target - self.pop).clamp(-rate, rate)).clamp(0.0, 1.0);
        if !reorderable {
            self.item_drag = None;
            // Hidden items must never be deletable — prune the
            // selection to what the filter shows.
            let vis: BTreeSet<usize> = visible.iter().copied().collect();
            self.sel_set = self.sel_set.intersection(&vis).copied().collect();
        }
        let n = visible.len();
        if n == 0 {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                if let Some(list) = self.shelves.active.filter(|_| self.items.is_empty()) {
                    match list {
                        Playlist::Favorites => "Right-click an item to add it to Favorites",
                        Playlist::Recent => "Nothing played yet",
                    }
                } else if self.rom_mode || self.decomp_menu {
                    "No items"
                } else {
                    "No album loaded"
                },
                FontId::proportional(24.0 * s),
                Color32::from_rgb(0x78, 0x78, 0x78).gamma_multiply(alpha * 0.53),
            );
            if self.rom_mode && !self.decomp_menu && self.album_key.is_some() {
                painter.text(
                    rect.center() + Vec2::new(0.0, 30.0 * s),
                    Align2::CENTER_CENTER,
                    "Right-click to add games",
                    FontId::proportional(15.0 * s),
                    Color32::from_rgb(0x5A, 0x5A, 0x5A).gamma_multiply(alpha * 0.53),
                );
            }
            // Menu still reachable when an album is loaded but the
            // filter hides every item (Lacrima's menu lives on the
            // cover view itself, not on items).
            if interactive && self.album_key.is_some() {
                let resp = ui.interact(rect, ui.scope_id().with("cover-view-empty"), Sense::click());
                resp.context_menu(|ui| {
                    if self.decomp_menu {
                        if ui.button("Refresh catalog").clicked() {
                            action = Action::ScanFolder;
                            ui.close();
                        }
                    } else if self.rom_mode {
                        if ui.button("Add Roms").clicked() {
                            action = Action::AddRoms;
                            ui.close();
                        }
                        if ui.button("Scan Folder").clicked() {
                            action = Action::ScanFolder;
                            ui.close();
                        }
                    } else {
                        if ui.button("Add Url").clicked() {
                            action = Action::AddUrl;
                            ui.close();
                        }
                        if ui.button("Add Playlist").clicked() {
                            action = Action::AddPlaylist;
                            ui.close();
                        }
                        if self.has_url_items() && ui.button("Export Playlist").clicked() {
                            action = Action::Export;
                            ui.close();
                        }
                    }
                    if ui
                        .button(if self.rom_mode {
                            "Clear Section"
                        } else {
                            "Clear Album"
                        })
                        .clicked()
                    {
                        action = Action::Clear;
                        ui.close();
                    }
                    // Lacrima's "Clear Album Cache" — wipe the fetched
                    // sidecars so the resolver starts over.
                    if self.rom_mode && ui.button("Clear Section Cache").clicked() {
                        action = Action::ClearCache;
                        ui.close();
                    }
                });
            }
            return action;
        }
        let max_index = (n - 1) as f32;
        self.target = self.target.clamp(0.0, max_index);
        self.current = self.current.clamp(-0.5, max_index + 0.5);
        let playing_idx = playing.and_then(|p| self.index_of(p));
        let playing_vidx = playing_idx.and_then(|pi| visible.iter().position(|&v| v == pi));
        // The playing item's tile spins while its stream resolves /
        // buffers — cleared the moment playback actually starts.
        let loading_vidx = if playing_loading { playing_vidx } else { None };
        if playing_loading {
            ctx.request_repaint();
        }

        // Layout-mode geometry used by both input and paint. Kept for
        // arrow-key navigation between frames.
        let geo = match mode {
            Mode::Carousel => None,
            Mode::TextList => Some(self.list_geometry(grid_area,n,s)),
            Mode::VerticalGrid => Some(GridGeo::vertical(grid_area, n, cfg, s, library)),
            Mode::HorizontalGrid => {
                Some(self.horizontal_grid(grid_area, n, cfg, s, indexed))
            }
        };
        self.nav_geo = geo.clone().map(|g| (g, rect));
        // Queued reveal — the playing item owns the selection marker;
        // the carousel glides to center it, grids scroll just enough to
        // make its card fully visible (ScrollIntoView semantics).
        if let Some(path) = self.pending_reveal.take() {
            if let Some(idx) = self.index_of(&path) {
                self.sel = idx;
                // The playing item becoming primary collapses the
                // multi-selection to it (Avalonia's SelectedItem
                // setter clears the rest in multiple mode).
                self.sel_set = BTreeSet::from([idx]);
                self.sel_anchor = idx;
                if let Some(vi) = visible.iter().position(|&v| v == idx) {
                    self.reveal_visible(vi);
                }
            }
        }
        // Position the destination before it becomes visible. Never fly
        // through a previous grid's pixel offset or spring across the library.
        if switched && indexed {
            self.velocity = 0.;
            self.grid_vel = 0.;
            if let Some(g) = &geo {
                self.grid_current = self.grid_target.clamp(0., g.max_scroll);
                self.grid_target = self.grid_current;
            } else {
                self.current = self.target;
            }
        }
        if let Some(g) = &geo {
            self.step_grid(
                dt,
                g.max_scroll,
                self.press.is_some() && self.sb_drag.is_none(),
            );
        }
        let pointer = ctx.input(|i| i.pointer.latest_pos());
        // Grid scrollbar geometry — `None` in carousel mode or when the
        // content fits without scrolling.
        let sb = geo
            .as_ref()
            .filter(|_| !indexed)
            .and_then(|g| g.scrollbar(rect, self.grid_current, s));
        // Hot while dragged or hovered — brightens the thumb.
        let sb_hot = self.sb_drag.is_some()
            || pointer
                .map(|p| sb.as_ref().map(|g| g.hit.contains(p)).unwrap_or(false))
                .unwrap_or(false);
        // Auto-fade like the album-row bar: hot, recently scrolled, or
        // still moving keeps it up; idle fades it out.
        let wants_sb = sb.is_some()
            && (sb_hot || Instant::now() < self.sb_visible_until || self.grid_vel.abs() > 1.0);
        self.sb_opacity += ((wants_sb as u8) as f32 - self.sb_opacity) * (dt * 10.0).min(1.0);

        // --- Input --------------------------------------------------
        // The pill slider's rect — computed here so wheel/press input
        // can skip it before the widget itself is painted.
        // Leave the two analyzer banks free even with thousands of tracks.
        let rail_area = rail_for(mode);
        let slider_rect = if indexed && mode != Mode::TextList && n > 1 {
            Some(oxide::rail(rail_area, s, mode, n))
        } else {
            (mode == Mode::Carousel && n > 1)
                .then(|| {
                    Rect::from_center_size(
                        Pos2::new(grid_area.center().x, grid_area.center().y + (190.0 + 62.0) * s),
                        Vec2::new(520.0 * s, 28.0 * s),
                    )
                })
                // Same rule as the paint side — a slider that doesn't fit
                // isn't there, for hit-testing either.
                .filter(|r| rect.contains_rect(*r))
        };
        let layer = ui.layer_id();
        let scroll_in = pointer
            .map(|p| {
                rect.contains(p)
                    && !slider_rect.is_some_and(|r| r.contains(p))
                    && !self.legend.panel.is_some_and(|r| r.contains(p))
                    && crate::input_gate::pointer_free(&ctx, layer, p)
            })
            .unwrap_or(false);
        let scroll_delta = if scroll_in {
            ctx.input(|i| i.smooth_scroll_delta)
        } else {
            Vec2::ZERO
        };

        match mode {
            Mode::Carousel => {
                if interactive && scroll_delta != Vec2::ZERO {
                    // ~50px of wheel delta per notch => 1 item, like
                    // Avalonia's Delta.Y = ±1.
                    let notches = scroll_delta.y / 50.0;
                    self.target = (self.target - notches).clamp(0.0, max_index);
                    self.velocity = (self.velocity - notches * WHEEL_IMPULSE)
                        .clamp(-MAX_INDEX_VEL, MAX_INDEX_VEL);
                    self.wheel_settle_at =
                        Some(Instant::now() + std::time::Duration::from_millis(WHEEL_SETTLE_MS));
                    ctx.request_repaint();
                }
            }
            _ => {
                if interactive && scroll_delta != Vec2::ZERO {
                    let g = geo.as_ref().unwrap();
                    let d = if mode == Mode::HorizontalGrid {
                        scroll_delta.x + scroll_delta.y
                    } else {
                        scroll_delta.y
                    };
                    self.grid_target =
                        (self.grid_target - d * GRID_WHEEL_MULT).clamp(0.0, g.max_scroll);
                    self.sb_visible_until =
                        Instant::now() + std::time::Duration::from_secs_f32(1.2);
                    ctx.request_repaint();
                }
            }
        }

        self.step(
            dt,
            self.press.is_some() && mode == Mode::Carousel,
            max_index,
        );

        // Manual press tracking — raw input can't be stolen by widget
        // routing (same approach as the album row's scrollbar).
        if interactive && !resizing && ctx.input(|i| i.pointer.primary_pressed()) {
            if let Some(p) = ctx.input(|i| i.pointer.press_origin()) {
                // A press that armed a window-resize grip belongs to
                // the OS resize — the root stamps the CURRENT frame
                // number when BeginResize fires (`insert_temp` is
                // session-lifetime, so a bare bool would stick and
                // block every later press).
                let grip_press = ctx
                    .data(|d| {
                        d.get_temp::<u64>(egui::Id::unique("resize_grip_press"))
                    })
                    .map(|f| f == ctx.cumulative_frame_nr())
                    .unwrap_or(false);
                let over_slider = slider_rect.is_some_and(|r| r.contains(p))
                    || self.legend.panel.is_some_and(|r| r.contains(p));
                if rect.contains(p) && !over_slider && !grip_press {
                    // Press inside the scrollbar's grab zone owns the
                    // drag — store the offset within the thumb (or the
                    // whole thumb when grabbing the track) so it never
                    // jumps on grab.
                    let on_sb = sb.as_ref().map(|g| g.hit.contains(p)).unwrap_or(false);
                    if on_sb {
                        let g = sb.as_ref().unwrap();
                        let (t, len) = if g.horizontal {
                            (p.x - g.thumb.min.x, g.thumb.width())
                        } else {
                            (p.y - g.thumb.min.y, g.thumb.height())
                        };
                        self.sb_drag = Some(t.clamp(0.0, len));
                    } else {
                        // Item under the press — needed for
                        // select-on-press in every mode; it doubles as
                        // the hold-to-lift candidate only when
                        // reordering is possible (unfiltered).
                        let hit = match mode {
                            Mode::Carousel => {
                                self.hit_carousel(p, grid_area, &visible, row, &ctx, cfg, s)
                            }
                            _ => self.hit_grid(p, &visible, geo.as_ref().unwrap()),
                        };
                        if let Some(vi) = hit {
                            let mods = ctx.input(|i| i.modifiers);
                            self.select_vi(vi, mods, &visible);
                        }
                        let item = if reorderable { hit } else { None };
                        self.press = Some(Press {
                            start: p,
                            last: p,
                            last_move: Instant::now(),
                            at: Instant::now(),
                            anchor: match mode {
                                Mode::Carousel => self.target,
                                _ => self.grid_target,
                            },
                            vel: 0.0,
                            moved: false,
                            item,
                        });
                    }
                }
            }
        }
        let primary_down = ctx.input(|i| i.pointer.primary_down());
        if !primary_down {
            self.sb_drag = None;
        }
        // Scrollbar drag: the thumb follows the pointer 1:1 — the
        // grabbed offset stays fixed under it, no spring lag.
        if self.sb_drag.is_some() && primary_down {
            if let (Some(p), Some(g)) = (pointer, &sb) {
                let grab = self.sb_drag.unwrap();
                let (tlen, span) = if g.horizontal {
                    (g.thumb.width(), (p.x - g.track.min.x - grab))
                } else {
                    (g.thumb.height(), (p.y - g.track.min.y - grab))
                };
                let travel = if g.horizontal {
                    g.track.width() - tlen
                } else {
                    g.track.height() - tlen
                };
                let frac = (span / travel.max(1.0)).clamp(0.0, 1.0);
                self.grid_target = frac * g.max_scroll;
                self.grid_current = self.grid_target;
                self.grid_vel = 0.0;
                self.sb_visible_until = Instant::now() + std::time::Duration::from_secs_f32(1.2);
                ctx.request_repaint();
            }
        } else if self.press.is_some() && primary_down {
            let press = self.press.as_mut().unwrap();
            if let Some(p) = pointer {
                let axis_x = !matches!(mode, Mode::VerticalGrid | Mode::TextList);
                let d = if axis_x {
                    p.x - press.start.x
                } else {
                    p.y - press.start.y
                };
                if !press.moved && d.abs() > DRAG_START_PX {
                    press.moved = true;
                }
                if press.moved {
                    match mode {
                        Mode::Carousel => {
                            Self::press_update(press, p, dt, DRAG_PX_PER_ITEM, true);
                            let dx = p.x - press.start.x;
                            self.target =
                                (press.anchor - dx / DRAG_PX_PER_ITEM).clamp(0.0, max_index);
                        }
                        _ => {
                            Self::press_update(press, p, dt, 1.0, axis_x);
                            let delta = if axis_x {
                                p.x - press.start.x
                            } else {
                                p.y - press.start.y
                            };
                            self.grid_target =
                                (press.anchor - delta).clamp(0.0, geo.as_ref().unwrap().max_scroll);
                        }
                    }
                } else {
                    press.last = p;
                    press.last_move = Instant::now();
                }
            }
        } else if let Some(press) = self.press.take() {
            // Release: fling with the smoothed velocity, then let the
            // spring settle to the projected index.
            let recent = press.last_move.elapsed().as_millis() < FLING_STALE_MS;
            let fling = if recent { press.vel } else { 0.0 };
            match mode {
                Mode::Carousel => {
                    if press.moved {
                        self.velocity = fling.clamp(-MAX_INDEX_VEL, MAX_INDEX_VEL);
                        self.target = (self.current + press.vel * 0.15)
                            .round()
                            .clamp(0.0, max_index);
                    }
                }
                _ => {
                    if press.moved {
                        let g = geo.as_ref().unwrap();
                        self.grid_vel = fling;
                        self.grid_target =
                            (self.grid_current + press.vel * 0.15).clamp(0.0, g.max_scroll);
                    }
                }
            }
        }

        // Hold-to-lift item reorder — converts a still press into a
        // floating card, or runs the drop glide after release.
        if let Some((_, fade)) = &mut self.returning_reflection {
            *fade = (*fade - dt / 0.18).max(0.);
            if *fade == 0. { self.returning_reflection = None; }
        }
        if self.cancel.check(&ctx, interactive && self.item_drag.is_some()) {
            if let Some(d) = self.item_drag.take() {
                self.returning_reflection = Some((d.indices, d.lift));
            }
            self.press = None;
        }
        self.update_item_drag(
            &ctx,
            grid_area,
            &visible,
            row,
            geo.as_ref(),
            mode,
            cfg,
            dt,
            interactive,
            reorderable,
            s,
        );

        // Click / double-click on items (egui suppresses the click when
        // the press moved past its threshold, so a scroll never selects).
        let resp = ui.interact(rect, ui.scope_id().with("cover-view"), Sense::click());
        // Right-click an item -> context menu with "Edit Metadata"
        // (MusicView's OpenMetadataCommand, gated on IsItemPointed).
        if interactive && resp.secondary_clicked() {
            if let Some(p) = ctx.input(|i| i.pointer.interact_pos()) {
                let skip = slider_rect.is_some_and(|r| r.contains(p))
                    || self.legend.panel.is_some_and(|r| r.contains(p));
                if !skip {
                    let hit = match mode {
                        Mode::Carousel => {
                            self.hit_carousel(p, grid_area, &visible, row, &ctx, cfg, s)
                        }
                        _ => self.hit_grid(p, &visible, geo.as_ref().unwrap()),
                    };
                    self.menu_index = hit.map(|vi| visible[vi]);
                    self.menu_item = hit.map(|vi| self.items[visible[vi]].path.clone());
                } else {
                    self.menu_item = None;
                }
            }
        }
        if interactive && self.shelves.active.is_some() {
            if self.menu_item.is_some() {
                resp.context_menu(|ui| {
                    let Some(i) = self.menu_index else { return };
                    let Some(entry) = self.playlist.get(i) else { return };
                    if ui.button("Play").clicked() {
                        self.sel = i;
                        self.sel_set = BTreeSet::from([i]);
                        action = Action::Play(entry.path.clone());
                        ui.close();
                    }
                    let on = self.shelves.contains(&entry.dir, &entry.path);
                    if ui.button(if on { "Remove from Favorites" } else { "Add to Favorites" }).clicked() {
                        action = Action::Favorite(entry.path.clone());
                        ui.close();
                    }
                });
            }
        } else if interactive {
            resp.context_menu(|ui| {
                // Lacrima's cover-view menu: Add entries always,
                // item entries only while one is pointed. ROM mode
                // swaps in the emulation vocabulary (EmulationView's
                // item ContextMenu).
                if self.decomp_menu {
                    if ui.button("Refresh catalog").clicked() {
                        action = Action::ScanFolder;
                        ui.close();
                    }
                } else if self.rom_mode {
                    if ui.button("Add Roms").clicked() {
                        action = Action::AddRoms;
                        ui.close();
                    }
                    if ui.button("Scan Folder").clicked() {
                        action = Action::ScanFolder;
                        ui.close();
                    }
                } else {
                    if ui.button("Add Url").clicked() {
                        action = Action::AddUrl;
                        ui.close();
                    }
                    if ui.button("Add Playlist").clicked() {
                        action = Action::AddPlaylist;
                        ui.close();
                    }
                }
                if let Some(p) = self.menu_item.clone() {
                    ui.separator();
                    if self.decomp_menu {
                        // Catalog item actions — the view resolves
                        // Install vs Update vs Reinstall from state.
                        if self.decomp_available.contains(&p) && ui.button("Install / Update").clicked() {
                            action = Action::Download(p.clone());
                            self.menu_item = None;
                            ui.close();
                        }
                        if self.decomp_installed.contains(&p) && ui.button("Play").clicked() {
                            action = Action::Play(p.clone());
                            self.menu_item = None;
                            ui.close();
                        }
                        if self.decomp_installed.contains(&p) && ui.button("Open install folder").clicked() {
                            action = Action::OpenFolder(p.clone());
                            self.menu_item = None;
                            ui.close();
                        }
                        if ui
                            .button(if self.decomp_favorites.contains(&p) {
                                "Remove from Favorites"
                            } else {
                                "Add to Favorites"
                            })
                            .clicked()
                        {
                            action = Action::Favorite(p.clone());
                            self.menu_item = None;
                            ui.close();
                        }
                        if self.decomp_multiexe.contains(&p)
                            && ui.button("Choose executables…").clicked()
                        {
                            action = Action::ChooseExe(p.clone());
                            self.menu_item = None;
                            ui.close();
                        }
                        if self.decomp_installed.contains(&p)
                            && ui.button("Uninstall").clicked()
                        {
                            action = Action::Uninstall(p.clone());
                            self.menu_item = None;
                            ui.close();
                        }
                    } else {
                    if self.rom_mode && ui.button("Play").clicked() {
                        action = Action::Play(p.clone());
                        self.menu_item = None;
                        ui.close();
                    }
                    if self.rom_mode || self.audio_view {
                        let on = self.shelves.contains(self.album_key.as_deref().unwrap_or_default(), &p);
                        if ui.button(if on { "Remove from Favorites" } else { "Add to Favorites" }).clicked() {
                            action = Action::Favorite(p.clone());
                            self.menu_item = None;
                            ui.close();
                        }
                    }
                    if ui.button("Edit Metadata").clicked() {
                        action = Action::Edit(p.clone());
                        self.menu_item = None;
                        ui.close();
                    }
                    // X360 + Xenia / PS3 + RPCS3 / PS4 + shadPS4 —
                    // Lacrima's per-game Patches menu item (Xenia adds
                    // Custom Config, shadPS4 adds Cheats).
                    if self.rom_mode
                        && (self.xenia_menu || self.rpcs3_menu || self.shadps4_menu || self.ps2_menu)
                        && ui.button("Patches").clicked()
                    {
                        action = Action::Patches(p.clone());
                        self.menu_item = None;
                        ui.close();
                    }
                    if self.rom_mode && self.shadps4_menu && ui.button("Cheats").clicked() {
                        action = Action::Cheats(p.clone());
                        self.menu_item = None;
                        ui.close();
                    }
                    if self.rom_mode && self.xenia_menu && ui.button("Custom Config").clicked() {
                        action = Action::CustomConfig(p.clone());
                        self.menu_item = None;
                        ui.close();
                    }
                    // WIIU + cemu — Lacrima's "Graphic Packs" menu
                    // item (sits after Patches/Custom Config).
                    if self.rom_mode && self.cemu_menu && ui.button("Graphic Packs").clicked() {
                        action = Action::GraphicPacks(p.clone());
                        self.menu_item = None;
                        ui.close();
                    }
                    if ui
                        .button(if self.rom_mode { "Remove" } else { "Delete" })
                        .clicked()
                    {
                        // Pointing at a selected item deletes the whole
                        // selection (ListBox Delete semantics), else
                        // just the pointed item.
                        let paths = if self
                            .index_of(&p)
                            .map(|i| self.sel_set.contains(&i))
                            .unwrap_or(false)
                            && self.sel_set.len() > 1
                        {
                            self.selected_paths()
                        } else {
                            vec![p]
                        };
                        action = Action::Delete(paths);
                        self.menu_item = None;
                        ui.close();
                    }
                    }
                }
                if !self.decomp_menu {
                    ui.separator();
                    if !self.rom_mode
                        && self.has_url_items()
                        && ui.button("Export Playlist").clicked()
                    {
                        action = Action::Export;
                        ui.close();
                    }
                    if ui
                        .button(if self.rom_mode {
                            "Clear Section"
                        } else {
                            "Clear Album"
                        })
                        .clicked()
                    {
                        action = Action::Clear;
                        ui.close();
                    }
                    if self.rom_mode && ui.button("Clear Section Cache").clicked() {
                        action = Action::ClearCache;
                        ui.close();
                    }
                }
            });
        }
        // A lifted card's release registers as a click (the pointer
        // never crossed the drag threshold) — suppress it so a reorder
        // never re-selects or plays.
        if interactive && self.item_drag.is_none() && !self.cancel.suppress_click()
            && (resp.clicked() || resp.double_clicked())
        {
            if let Some(p) = ctx.input(|i| i.pointer.interact_pos()) {
                let skip = slider_rect.is_some_and(|r| r.contains(p))
                    || self.legend.panel.is_some_and(|r| r.contains(p));
                if !skip {
                    let hit = match mode {
                        Mode::Carousel => {
                            self.hit_carousel(p, grid_area, &visible, row, &ctx, cfg, s)
                        }
                        _ => self.hit_grid(p, &visible, geo.as_ref().unwrap()),
                    };
                    if let Some(vi) = hit {
                        let idx = visible[vi];
                        let now = ctx.input(|i| i.time);
                        if library && matches!(mode, Mode::HorizontalGrid | Mode::VerticalGrid) && !resp.double_clicked() {
                            // Bring partially visible covers clear of the edge fade on release.
                            self.reveal_visible(vi);
                        }
                        let outcome = self.click_outcome(idx, resp.double_clicked(), now);
                        if outcome == Click::Expanded {
                            if mode == Mode::Carousel {
                                self.target = (vi as f32).clamp(0.0, max_index);
                                self.wheel_settle_at = None;
                            }
                        } else if outcome == Click::Play {
                            // Selection already landed on press — the
                            // release only navigates / plays.
                            // Snap to the item and play it.
                            if mode == Mode::Carousel {
                                self.current = vi as f32;
                                self.target = vi as f32;
                                self.velocity = 0.0;
                            }
                            if self.shelves.active.is_some() { self.sel = idx; }
                            action = Action::Play(self.items[idx].path.clone());
                        } else if mode == Mode::Carousel {
                            self.target = (vi as f32).clamp(0.0, max_index);
                            self.wheel_settle_at = None;
                        }
                    }
                }
            }
        }

        // --- Paint --------------------------------------------------
        let global_alpha = alpha * self.transition_alpha;
        let mut incoming = 1.;
        let detail = if games || self.decomp_menu {
            let idx = if mode == Mode::Carousel { self.overlay_index(&visible) }
                else { Some(if visible.contains(&self.sel) { self.sel } else { visible[0] }) };
            if let Some(i) = idx {
                let path = &self.items[i].path;
                let paint = ui.painter().with_clip_rect(canvas);
                if self.decomp_menu {
                    let art = match &self.items[i].cover {
                        CoverSrc::File(file) => file.with_extension("art.jpg"),
                        _ => PathBuf::new(),
                    };
                    self.backdrop.paint(&paint, canvas, &art, true, global_alpha);
                    let item = &self.items[i];
                    let kind = item.album.split_once(" · ").map_or("", |(_, kind)| kind);
                    self.details = Some((path.clone(), item.artist.clone(), kind.to_owned()));
                } else {
                    self.backdrop.paint(&paint, canvas, path, false, global_alpha);
                }
                if games && self.details.as_ref().is_none_or(|d| d.0 != *path) {
                    let doc = crate::emulation::emu_meta::load_meta(path).unwrap_or_default();
                    let mut fields = Vec::new();
                    if doc.year > 0 { fields.push(doc.year.to_string()); }
                    if !doc.developer.is_empty() { fields.push(doc.developer); }
                    self.details = Some((path.clone(),fields.join("   ·   "),doc.genre));
                }
            }
            idx
        } else if audio {
            let idx = if visible.contains(&self.sel) { self.sel } else { visible[0] };
            let opacity = 0.13 * global_alpha * (1. - self.layout_weight(Mode::Carousel));
            if opacity > 0.001 {
                let tex = Self::item_tex(row, ui.ctx(), &self.items[idx]);
                ui.painter().image(tex.id(), canvas, crate::paint::fill_uv(tex.size(), canvas),
                    Color32::WHITE.gamma_multiply(opacity));
            }
            Some(idx)
        } else { None };
        let mut rail_alpha = 0.;
        let mut layers = std::mem::take(&mut self.layers);
        if layers.is_empty() {
            layers.push(LayoutLayer { mode, start: 1., scroll: 0. });
        }
        for layer in &layers {
            let weight = layer.weight(mode, self.mode_t);
            let active = layer.mode == mode;
            if active { incoming = weight; }
            let (bounds, view) = bounds_for(layer.mode);
            let old = (self.current, self.grid_current);
            if !active {
                if layer.mode == Mode::Carousel { self.current = layer.scroll; }
                else { self.grid_current = layer.scroll; }
            }
            self.paint_mode(
                ui, bounds, view, layer.mode, &visible, row, playing_vidx, loading_vidx,
                cfg, global_alpha * weight, (1. - weight) * 12. * s,
                active && interactive, s,
            );
            if let Some(idx) = detail {
                self.library_details(ui, canvas, bounds, layer.mode, idx, n, row, global_alpha * weight, s);
            }
            (self.current, self.grid_current) = old;
        }
        if indexed {
            // Audio rails can change span even with the same orientation.
            // Keep identical rails fully visible and fade distinct ones in place.
            let mut selected = None;
            for layer in &layers {
                if layer.mode == Mode::TextList { continue; }
                let area = rail_for(layer.mode);
                let weight = layer.weight(mode, self.mode_t);
                if mode != Mode::TextList && oxide::vertical(layer.mode) == oxide::vertical(mode) && area == rail_area {
                    rail_alpha += weight;
                } else if weight > 0. {
                    let cur = *selected.get_or_insert_with(|| visible.iter().position(|&i| i == self.sel).unwrap_or(0));
                    oxide::fading_index(ui, area, layer.mode, n, cur, s, global_alpha * weight, crate::song_tint(ui.ctx()));
                }
            }
            if mode != Mode::TextList {
                self.index_ui(
                    ui, rail_area, &visible, global_alpha * rail_alpha,
                    interactive && self.item_drag.is_none(), s,
                );
            }
        }
        if self.mode_t >= 1. { layers.clear(); }
        self.layers = layers;
        if mode != Mode::Carousel {
            if let Some(b) = &sb {
                if self.sb_opacity > 0.01 {
                    Self::paint_scrollbar(ui.painter(), b, sb_hot, self.sb_opacity * incoming);
                }
            }
        }

        // Tab focus-in flash — a soft border around the view that
        // eases out over ~0.9s, marking where the keys now land.
        if self.focus_flash > 0.0 {
            self.focus_flash = (self.focus_flash - dt / 0.9).max(0.0);
            let f = self.focus_flash * self.focus_flash * alpha;
            painter.rect_stroke(
                rect.shrink(2.0),
                10.0 * s,
                Stroke::new(6.0 * s, Color32::WHITE.gamma_multiply(0.10 * f)),
                egui::StrokeKind::Inside,
            );
            painter.rect_stroke(
                rect.shrink(2.0),
                10.0 * s,
                Stroke::new(2.0 * s, Color32::WHITE.gamma_multiply(0.55 * f)),
                egui::StrokeKind::Inside,
            );
        }

        // Repaint while anything is still animating — including a held
        // press (the direct-follow lag needs frames even when the
        // pointer pauses mid-drag) and an in-flight text crossfade.
        let animating = self.focus_flash > 0.0
            || self.pop > 0.0
            || self.velocity.abs() > 0.005
            || (self.target - self.current).abs() > 0.0005
            || self.grid_vel.abs() > 0.5
            || (self.grid_target - self.grid_current).abs() > 0.05
            || playing_idx.is_some()
            || self.transition_alpha < 1.0
            || self.wheel_settle_at.is_some()
            || self.press.is_some()
            || self.item_drag.is_some()
            || self.returning_reflection.is_some()
            || self.sb_opacity > 0.01
            || self.mode_t < 1.0;
        if animating {
            ctx.request_repaint();
        }
        action
    }

    // ================================================================
    // GRID SCROLLBAR
    // ================================================================

    /// Pill scrollbar like the album row's — a soft halo under a bright
    /// core, brighter while hot (hovered/dragged).
    fn paint_scrollbar(painter: &egui::Painter, sb: &SbGeo, hot: bool, opacity: f32) {
        let r = sb.track.width().min(sb.track.height()) * 0.5;
        painter.rect_filled(sb.track, r, Color32::WHITE.gamma_multiply(0.10 * opacity));
        let hot_mul = if hot { 1.0 } else { 0.75 };
        painter.rect_filled(
            sb.thumb.expand(1.5),
            r + 1.5,
            Color32::WHITE.gamma_multiply(0.22 * hot_mul * opacity),
        );
        painter.rect_filled(
            sb.thumb,
            r,
            Color32::WHITE.gamma_multiply(0.7 * hot_mul * opacity),
        );
    }

    // ================================================================
    // MODE PAINT / CROSSFADE
    // ================================================================

    fn playback_mark(p: &egui::Painter, rect: Rect, loading: bool, a: f32, scale: f32) {
        let k = scale.min(rect.width() / 78.);
        let c = rect.right_bottom() - Vec2::splat(21. * k);
        p.circle_filled(c, 17. * k, Color32::BLACK.gamma_multiply(0.82 * a));
        if loading {
            spinner(p, c, 10. * k, p.ctx().input(|i| i.time) as f32 * 7.5, a, k);
        } else {
            for (dx, h) in [(-6., 10.), (0., 18.), (6., 14.)] {
                p.rect_filled(Rect::from_center_size(c + Vec2::new(dx, 8. - h * 0.5) * k,
                    Vec2::new(3., h) * k), 1.5 * k, oxide::highlight(p.ctx()).gamma_multiply(a));
            }
        }
    }

    fn library_layout(&self) -> bool {
        self.audio_view || self.rom_mode || self.decomp_menu
    }

    fn list_geometry(&self, area: Rect, count: usize, s: f32) -> GridGeo {
        let mut g = GridGeo::list(area,count,s);
        if self.library_layout() {
            g.card_h = (area.height()/7.).clamp(64.*s,112.*s);
            g.spacing = 0.;
            g.pad_top = 0.;
            g.max_scroll = (g.card_h * count as f32 - area.height()).max(0.);
        }
        g
    }

    fn project_status(p: &egui::Painter, rect: Rect, item: &Item, s: f32, alpha: f32) {
        if let Some(color) = item.marker {
            p.circle(rect.right_top() + Vec2::new(-16.,16.)*s, 6.*s, color.gamma_multiply(alpha),
                Stroke::new(1.5*s,Color32::BLACK.gamma_multiply(alpha)));
            if let Some(frac) = item.progress {
                let left = rect.left_bottom() + Vec2::new(12., -10.)*s;
                p.line_segment([left,left+Vec2::X*(rect.width()-24.*s)*frac],
                    Stroke::new(4.*s,color.gamma_multiply(alpha)));
            }
        }
    }

    fn game_art(p: &egui::Painter, rect: Rect, tex: &egui::TextureHandle, selected: bool,
        a: f32, s: f32, fade: Option<GridFade>) {
        let radius = (rect.height()*0.10).min(26.*s);
        let uv = crate::tag_editor::cover_uv(tex.size_vec2(),rect.size());
        let rim = fade.map_or(1., |f| f.coverage(rect));
        if let Some(f) = fade.filter(|_| rim < 1.) {
            p.add(Shape::mesh(f.cover(rect, radius, tex.id(), uv, a)));
        } else {
            p.add(egui::epaint::RectShape::filled(rect,radius,Color32::WHITE.gamma_multiply(a))
                .with_texture(tex.id(),uv));
        }
        let a = a * rim;
        if a <= 0. { return; }
        if selected {
            crate::home_dock::frame(p, rect, radius, s * 1.35, a);
        } else {
            p.rect_stroke(rect, radius, Stroke::new(1., Color32::WHITE.gamma_multiply(0.42*a)),
                egui::StrokeKind::Inside);
        }
    }

    fn library_details(&self, ui:&egui::Ui, area:Rect, grid:Rect, mode:Mode, idx:usize,
        count:usize, row:&mut AlbumRow, a:f32, scale:f32) {
        // Carousel already paints the audio title and track position with the spectrum.
        if self.audio_view && mode == Mode::Carousel { return; }
        let p = ui.painter().with_clip_rect(area);
        let item = &self.items[idx];
        let white = Color32::WHITE.gamma_multiply(a);
        let k = scale.min(area.height()/680.).min(area.width()/960.);
        let mut text_area = area;
        let mut y = area.bottom()-185.*k;
        if mode == Mode::TextList {
            let heading = if self.decomp_menu || self.shelves.active.is_some() {self.album_title.as_str()} else if self.audio_view { "All Tracks" } else {"All Games"};
            p.text(Pos2::new(grid.left()+grid.width()*0.035,grid.top()-64.*k),Align2::LEFT_CENTER,
                format!("{heading}   {count}"),oxide::bold(&p,48.*k),white);
            text_area.min.x = grid.right();
            y = area.bottom()-230.*k;
            let tex = Self::item_tex(row,ui.ctx(),item);
            let edge = (y-area.top()-170.*k).min(text_area.width()*0.62);
            let art = Rect::from_center_size(Pos2::new(text_area.center().x,area.top()+edge*0.5+70.*k),Vec2::splat(edge));
            let mirror = Rect::from_min_size(art.left_bottom(), Vec2::new(edge,edge*0.18));
            p.image(tex.id(),mirror,Rect{min:Pos2::new(0.,1.),max:Pos2::new(1.,0.82)},white.gamma_multiply(0.12));
            Self::game_art(&p,art,&tex,true,a,k,None);
        }
        let title = self.collapsed_group(idx,&self.disc_groups()).map(|g|g.1).unwrap_or_else(||item.title.clone());
        let w = (text_area.width()-52.*k).max(1.);
        let at = Pos2::new(text_area.center().x,y);
        let f = oxide::bold(&p,52.*k);
        crate::emoji::rich_text_centered(&p,at,&crate::ellipsize(&p,&title,&f,w),&f,white);
        if self.audio_view {
            let album = if item.album.is_empty() { &self.album_title } else { &item.album };
            let mut fields = Vec::new();
            if !item.artist.is_empty() { fields.push(item.artist.clone()); }
            if !album.is_empty() && *album != item.artist { fields.push(album.clone()); }
            if let Some(duration) = item.duration { fields.push(crate::fmt_time(duration)); }
            let font = FontId::proportional(27. * k);
            let line = crate::ellipsize(&p, &fields.join("   \u{b7}   "), &font, w);
            crate::emoji::rich_text_centered(&p, at + Vec2::Y * 64. * k, &line, &font, white.gamma_multiply(0.82));
            return;
        }
        let Some((_,extra,genre)) = &self.details else {return};
        let system = if self.decomp_menu {
            item.album.split(" · ").next().unwrap_or_default()
        } else if self.shelves.active.is_some() { &item.album } else { &self.album_title };
        let fields = if extra.is_empty() {system.to_owned()} else {format!("{system}   ·   {extra}")};
        let font = FontId::proportional(27.*k);
        let tag = crate::ellipsize(&p,genre,&font,w*0.33);
        let tag_w = if genre.is_empty() {0.} else {p.layout_no_wrap(tag.clone(),font.clone(),white).size().x+52.*k};
        let fields = crate::ellipsize(&p,&fields,&font,(w-tag_w-70.*k).max(1.));
        let width = p.layout_no_wrap(fields.clone(),font.clone(),white).size().x+tag_w+62.*k;
        let start = at+Vec2::new(-width*0.5,65.*k);
        if let Some(icon) = self.gamepad_icon {
            p.image(icon, Rect::from_center_size(start+Vec2::X*21.*k, Vec2::splat(43.*k)),
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.,1.)), white);
        }
        let label = p.text(start+Vec2::X*62.*k,Align2::LEFT_CENTER,fields,font.clone(),white);
        if tag_w>0. {
            let r = Rect::from_center_size(label.right_center()+Vec2::X*(tag_w*0.5+12.*k),Vec2::new(tag_w-20.*k,44.*k));
            p.rect_filled(r,22.*k,Color32::BLACK.gamma_multiply(0.38*a));
            p.rect_stroke(r,22.*k,Stroke::new(1.,white.gamma_multiply(0.5)),egui::StrokeKind::Inside);
            p.text(r.center(),Align2::CENTER_CENTER,tag,font,white);
        }
    }

    fn horizontal_grid(&self, area: Rect, count: usize, cfg: &settings::Carousel, s: f32, indexed: bool) -> GridGeo {
        if self.library_layout() {
            // The square tiles keep their existing scale. Vertical cards use
            // the full configured width, including during a mode crossfade.
            let mut tiles = cfg.clone();
            if self.audio_view {
                // Keep exactly two rows even when the album shelf collapses.
                tiles.card_size = area.height().max(120.) / (s * CARD_RATIO);
            } else {
                tiles.card_size *= 0.79;
            }
            let mut g = GridGeo::horizontal(area,count,&tiles,s,self.h_min_rows.max(2),indexed);
            g.card_w = g.card_h;
            g.max_scroll = (2.*g.pad_left + g.columns as f32 * (g.card_w+g.spacing) - g.spacing - area.width()).max(0.);
            g
        } else {
            GridGeo::horizontal(area, count, cfg, s, self.h_min_rows, indexed)
        }
    }

    /// Paints one layout mode — used for both the live view and the
    /// outgoing ghost during a mode crossfade. `drift_y` offsets the
    /// whole view vertically (the incoming view rises into place).
    #[allow(clippy::too_many_arguments)]
    fn paint_mode(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        view: Rect,
        mode: Mode,
        visible: &[usize],
        row: &mut AlbumRow,
        playing_vidx: Option<usize>,
        loading_vidx: Option<usize>,
        cfg: &settings::Carousel,
        alpha: f32,
        drift_y: f32,
        interactive: bool,
        s: f32,
    ) {
        match mode {
            Mode::Carousel => {
                let r = rect.translate(Vec2::new(0.0, drift_y));
                let v = view.translate(Vec2::new(0.0, drift_y));
                self.paint_carousel(
                    ui,
                    r,
                    if self.decomp_menu { v } else { r },
                    visible,
                    row,
                    playing_vidx,
                    loading_vidx,
                    cfg,
                    alpha,
                    s,
                );
                if !self.rom_mode && !self.decomp_menu {
                    self.overlay_stack(ui, r, v, visible, alpha, interactive, s);
                }
            }
            _ => {
                let mut geo = match mode {
                    Mode::TextList => self.list_geometry(rect,visible.len(),s),
                    Mode::VerticalGrid => GridGeo::vertical(rect, visible.len(), cfg, s, self.library_layout()),
                    _ => self.horizontal_grid(rect, visible.len(), cfg, s, self.rom_mode || self.audio_view || self.decomp_menu),
                };
                geo.origin.y += drift_y;
                self.paint_grid(
                    ui,
                    rect,
                    visible,
                    row,
                    playing_vidx,
                    loading_vidx,
                    &geo,
                    mode,
                    self.grid_current,
                    alpha * cfg.card_opacity,
                    s,
                );
            }
        }
    }

    // ================================================================
    // CAROUSEL MODE
    // ================================================================

    /// Perspective transform for item `i` (CompositionCarouselVisual
    /// Handler's matrix): returns (translation x, z, rotation Y, scale,
    /// item w/h in points).
    #[allow(clippy::too_many_arguments)]
    fn item_transform(
        &self,
        i: f32,
        w: f32,
        h: f32,
        base_w: f32,
        cfg: &settings::Carousel,
        s: f32,
    ) -> (f32, f32, f32, f32) {
        let diff = i - self.current;
        let abs = diff.abs();
        let ease = (diff * 2.2).tanh();
        let mut rot = -ease * SIDE_ROT;
        let stack = diff.signum() * (abs - 0.45).max(0.0).powf(1.1) * cfg.stack_spacing * s;
        let mut tx = (ease * cfg.side_translation * s + stack) * cfg.spacing * cfg.scale;
        let tz = -(abs.powf(0.8) * 220.0 * s * cfg.spacing * cfg.scale);
        let pop = 0.18 * (-abs * abs * 6.0).exp();
        let scale = (1.0 + pop - abs * 0.06).max(0.1);
        // Wide covers translate more and rotate less so they don't
        // collide with the center card.
        let wide = (w / base_w.max(1.0) - 1.0).max(0.0);
        tx *= 1.0 + wide * 0.35;
        rot /= 1.0 + wide * 0.85;
        let _ = h;
        (tx, tz, rot, scale)
    }

    /// Full local->screen transform: matrix T * RotY * Scale applied to
    /// (x, y, 0), then perspective projection about `center`.
    fn project(tx: f32, tz: f32, rot: f32, sc: f32, center: Pos2, x: f32, y: f32) -> (Pos2, f32) {
        let xs = x * sc;
        let ys = y * sc;
        let cos = rot.cos();
        let sin = rot.sin();
        // RotationY: vx = x*cos + z*sin ; vz = -x*sin + z*cos (z = 0).
        let vx = xs * cos + tx;
        let vy = ys;
        let vz = -xs * sin + tz;
        let f = PROJECTION_DIST / (PROJECTION_DIST - vz).max(1e-3);
        (Pos2::new(center.x + vx * f, center.y + vy * f), vz)
    }

    /// Draw a miniature without running the live browser's input, selection,
    /// animation, or scrolling logic. Project at library size before shrinking
    /// the mesh so perspective and the overlap of adjacent covers stay intact.
    pub(crate) fn settings_preview(&self, painter: &egui::Painter, rect: Rect,
        textures: &[egui::TextureHandle], cfg: &settings::Carousel, s: f32, alpha: f32) {
        let p = painter.with_clip_rect(rect);
        if textures.is_empty() || !rect.is_positive() { return; }
        let k = if cfg.layout_mode == 0 {
            (rect.height() / 860.).min(rect.width() / 1450.)
        } else {
            let [r, g, b] = cfg.grid_bg;
            p.rect_filled(rect, 10. * s, Color32::from_rgb(r, g, b).gamma_multiply(alpha));
            (rect.height() / 890.).min(rect.width() / 2000.)
        };
        let area = Rect::from_center_size(Pos2::ZERO, rect.size() / k);
        let pos = |v: Pos2| rect.center() + v.to_vec2() * k;
        if cfg.layout_mode == 0 {
            let origin = Pos2::new(0., -area.height() * 0.085 + cfg.vertical_offset + 165.);
            for d in [-4, 4, -3, 3, -2, 2, -1, 1, 0] {
                let tex = &textures[((d + 4) as usize) % textures.len()];
                let (w, h) = Self::item_size(tex, cfg, 1.);
                let (tx, tz, rot, sc) = self.item_transform(self.current + d as f32, w, h,
                    BASE_W * cfg.scale, cfg, 1.);
                let a = alpha * self.cover_opacity((d as f32).abs());
                for reflected in [true, false] {
                    let (mut mesh, mut rim) = oxide::glass(tx, tz, rot, sc, origin, w, h,
                        tex.size(), tex.id(), if reflected { a * 0.28 } else { a }, reflected);
                    for v in &mut mesh.vertices { v.pos = pos(v.pos); }
                    p.add(Shape::mesh(mesh));
                    if d == 0 && !reflected {
                        for v in &mut rim { *v = pos(*v); }
                        p.add(Shape::closed_line(rim, Stroke::new((2. * s).max(1.),
                            oxide::highlight(p.ctx()).gamma_multiply(alpha))));
                    }
                }
            }
        } else {
            let geo = match cfg.layout_mode {
                1 => GridGeo::vertical(area, 256, cfg, 1., false),
                2 => GridGeo::horizontal(area, 256, cfg, 1., 1, true),
                _ => GridGeo::list(area, 256, 1.),
            };
            for i in 0..256 {
                let Some(tile) = geo.card_rect(i, 0.) else { break };
                if !tile.intersects(area) { break; }
                let tile = Rect::from_min_max(pos(tile.min), pos(tile.max));
                let tex = &textures[i % textures.len()];
                let mut image = tile;
                if cfg.layout_mode == 3 {
                    image.max.x = tile.left() + tile.height();
                    let line = Rect::from_min_size(tile.left_center() + Vec2::X * tile.height() * 1.5,
                        Vec2::new(tile.width() * (0.25 + 0.03 * (i % 6) as f32), 9. * k));
                    p.rect_filled(line, 2., Color32::from_gray(180).gamma_multiply(alpha));
                }
                p.add(Shape::mesh(Self::fill_crop_mesh(image, tex, Color32::WHITE.gamma_multiply(alpha * cfg.card_opacity))));
            }
            p.rect_stroke(rect, 10. * s, Stroke::new(1., oxide::highlight(p.ctx()).gamma_multiply(0.35 * alpha)),
                egui::StrokeKind::Inside);
        }
    }

    /// Item quad size — the 240x200 frame scaled by ItemScale. With
    /// UseFullCoverSize the width slides to baseH*aspect (Lacrima's
    /// fullCoverSizeFactor treated as 0/1); off keeps the landscape
    /// frame and the cover is fill-cropped into it.
    fn item_size(tex: &egui::TextureHandle, cfg: &settings::Carousel, s: f32) -> (f32, f32) {
        let base_w = BASE_W * s * cfg.scale;
        let base_h = BASE_H * s * cfg.scale;
        let [tw, th] = tex.size();
        if !cfg.use_full_cover_size || tw == 0 || th == 0 {
            return (base_w, base_h);
        }
        let aspect = (tw as f32 / th as f32).clamp(0.01, 1.35);
        (base_h * aspect, base_h)
    }

    /// Build the perspective mesh for one item — vertical strips so the
    /// rotated cards read as 3D without bending (DrawQuad).
    #[allow(clippy::too_many_arguments)]
    fn item_mesh(
        &self,
        tx: f32,
        tz: f32,
        rot: f32,
        sc: f32,
        center: Pos2,
        w: f32,
        h: f32,
        tex_size: [usize; 2],
        texture: egui::TextureId,
        opacity: f32,
        reflection: bool,
    ) -> Mesh {
        if self.rom_mode || self.audio_view || self.decomp_menu {
            return oxide::glass(
                tx, tz, rot, sc, center, w, h, tex_size, texture, opacity, reflection,
            )
            .0;
        }
        let segs = (4.0 + (rot.abs() * 8.0).ceil()).clamp(4.0, 10.0) as usize;
        // UniformToFill uv crop.
        let (tw, th) = (tex_size[0] as f32, tex_size[1] as f32);
        let sc_fill = (w / tw).max(h / th);
        let wr = w / sc_fill;
        let hr = h / sc_fill;
        let xo = ((tw - wr) * 0.5) / tw;
        let yo = ((th - hr) * 0.5) / th;
        let uw = wr / tw;
        let vh = hr / th;

        let col = Color32::from_white_alpha((opacity.clamp(0.0, 1.0) * 255.0) as u8);
        let mut mesh = Mesh::with_texture(texture);
        // Mirror across the card's bottom edge + gap: y=+h/2 (card
        // bottom, uv bottom) lands just below the card, y=-h/2 the
        // farthest down — a correct upside-down reflection.
        let refl_y = |y: f32| -y + h + 25.0;
        for si in 0..=segs {
            let u = si as f32 / segs as f32;
            let x = -w * 0.5 + w * u;
            let uu = xo + uw * u;
            for (y, vv) in [(-h * 0.5, yo), (h * 0.5, yo + vh)] {
                let ly = if reflection { refl_y(y) } else { y };
                let (pos, _) = Self::project(tx, tz, rot, sc, center, x, ly);
                mesh.vertices.push(Vertex {
                    pos,
                    uv: Pos2::new(uu, vv),
                    color: col,
                });
            }
            if si < segs {
                let b = si as u32 * 2;
                mesh.indices
                    .extend_from_slice(&[b, b + 1, b + 2, b + 1, b + 3, b + 2]);
            }
        }
        mesh
    }

    /// Projected corner positions of item quad (for hit testing and the
    /// selection border), TL TR BR BL.
    #[allow(clippy::too_many_arguments)]
    fn item_corners(
        &self,
        tx: f32,
        tz: f32,
        rot: f32,
        sc: f32,
        center: Pos2,
        w: f32,
        h: f32,
    ) -> [Pos2; 4] {
        let c = |x: f32, y: f32| Self::project(tx, tz, rot, sc, center, x, y).0;
        [
            c(-w * 0.5, -h * 0.5),
            c(w * 0.5, -h * 0.5),
            c(w * 0.5, h * 0.5),
            c(-w * 0.5, h * 0.5),
        ]
    }

    /// Transform + size for index-position `i` (fractional while a
    /// displaced neighbor glides between slots).
    #[allow(clippy::too_many_arguments)]
    fn item_geo(
        &self,
        i: f32,
        tex: &egui::TextureHandle,
        cfg: &settings::Carousel,
        s: f32,
    ) -> (f32, f32, f32, f32, f32, f32) {
        let (w, h) = Self::item_size(tex, cfg, s);
        // Wide-cover compensation is relative to the base frame width
        // (Lacrima's widthRatio = itemW / itemWidth).
        let frame_w = BASE_W * s * cfg.scale;
        let (tx, tz, rot, sc) = self.item_transform(i, w, h, frame_w, cfg, s);
        (tx, tz, rot, sc, w, h)
    }

    fn cover_opacity(&self, distance: f32) -> f32 {
        if self.rom_mode || self.audio_view || self.decomp_menu {
            (1. - distance * 0.05).max(0.) * (VISIBLE_RANGE - distance).clamp(0., 1.)
        } else {
            (1. - distance * 0.2).max(0.)
        }
    }

    /// Draw the same projected rim on stationary, floating and settling covers.
    #[allow(clippy::too_many_arguments)]
    fn paint_cover_face(
        &self, painter: &egui::Painter, tx: f32, tz: f32, rot: f32, sc: f32,
        center: Pos2, w: f32, h: f32, tex: &egui::TextureHandle, opacity: f32,
        focus: f32, playing: bool, loading: bool, s: f32,
    ) {
        let playing_edge = if self.rom_mode || self.audio_view || self.decomp_menu {
            let (mesh, edge) = oxide::glass(
                tx, tz, rot, sc, center, w, h, tex.size(), tex.id(), opacity, false,
            );
            if focus > 0. {
                let light = crate::settings_accent(crate::song_tint(painter.ctx()));
                for (width, strength) in [(18., 0.035), (10., 0.08), (5., 0.18)] {
                    painter.add(Shape::closed_line(
                        edge.clone(),
                        Stroke::new(width * s, light.gamma_multiply(focus * strength * opacity)),
                    ));
                }
                oxide::bevel(painter, &edge, rot, h * sc * PROJECTION_DIST / (PROJECTION_DIST - tz), opacity);
            }
            painter.add(Shape::mesh(mesh));
            if focus > 0. {
                let playing_edge = playing.then(|| edge.clone());
                painter.add(Shape::closed_line(
                    edge,
                    Stroke::new(
                        ((1.2 + focus * 1.1) * s).max(1.2),
                        crate::settings_accent(crate::song_tint(painter.ctx())).lerp_to_gamma(Color32::WHITE, 0.67)
                            .gamma_multiply((0.42 + focus * 0.58) * opacity),
                    ),
                ));
                playing_edge
            } else {
                None
            }
        } else {
            painter.add(Shape::mesh(self.item_mesh(
                tx, tz, rot, sc, center, w, h, tex.size(), tex.id(), opacity, false,
            )));
            (playing && focus > 0.).then(|| self.item_corners(tx, tz, rot, sc, center, w, h).to_vec())
        };

        if let Some(edge) = playing_edge {
            let pulse = 0.5 + 0.5 * self.pulse.sin();
            let glow = 0.55 + 0.45 * pulse;
            painter.add(Shape::closed_line(
                edge.clone(),
                Stroke::new((4.2 + 1.4 * pulse) * s.max(1.0), crate::song_tint(painter.ctx()).unwrap_or(Color32::WHITE).gamma_multiply(0.22 * glow * opacity)),
            ));
            painter.add(Shape::closed_line(
                edge,
                Stroke::new((1.2 + 0.3 * pulse) * s.max(1.0),
                    crate::song_tint(painter.ctx()).unwrap_or(Color32::WHITE).gamma_multiply((225.0 + 30.0 * pulse) / 255.0 * opacity)),
            ));
        }
        if playing && loading {
            let corners = self.item_corners(tx, tz, rot, sc, center, w, h);
            let cc = Pos2::new(
                corners.iter().map(|p| p.x).sum::<f32>() / 4.0,
                corners.iter().map(|p| p.y).sum::<f32>() / 4.0,
            );
            let rr = corners.iter().map(|p| p.distance(cc)).sum::<f32>() / 4.0 * 0.22;
            let phase = painter.ctx().input(|i| i.time) as f32 * 7.5;
            spinner(painter, cc, rr, phase, opacity, s);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_carousel(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        glow: Rect,
        visible: &[usize],
        row: &mut AlbumRow,
        playing_vidx: Option<usize>,
        loading_vidx: Option<usize>,
        cfg: &settings::Carousel,
        alpha: f32,
        s: f32,
    ) {
        let ctx = ui.ctx().clone();
        // Clip to the cover area — when the EQ drawer lifts the
        // transport band the shrunk rect must cut the covers at its
        // edge, never let them stray over the bands (the top bar is a
        // front overlay, but the band edges aren't).
        let painter = ui.painter().clone().with_clip_rect(rect);
        let center = Pos2::new(rect.center().x, rect.center().y + cfg.vertical_offset * s);

        // Draw farthest first so z-order follows the animation
        // continuously instead of snapping at the halfway point.
        // Displaced neighbors evaluate at their eased slot position;
        // dragged-group members paint floating instead.
        if self.rom_mode || self.audio_view || self.decomp_menu {
            if let Some(idx) = self.overlay_index(visible) {
                let tex = Self::item_tex(row, &ctx, &self.items[idx]);
                let rom = self.rom_mode || self.decomp_menu;

                if !rom || self.backdrop.needs_glow() {
                    let background = ui.painter().with_clip_rect(glow);
                    self.light.paint(&background, glow, center, row.accent(tex.id()), alpha);
                }
            }
        }
        // The lifted face follows the pointer, but its reflection belongs
        // to the shelf. Keep painting that slot through pickup and landing.
        let landing = self.item_drag.as_ref().and_then(|d| d.commit.as_ref())
            .map_or(0., |c| {
                let t = c.progress.clamp(0., 1.);
                t * t * (3. - 2. * t)
            });
        let shelf_slot = |i: usize| {
            if let Some(d) = &self.item_drag
                && let Ok(k) = d.indices.binary_search(&i)
            {
                let target = (Self::block_start(d, visible.len()) + k) as f32;
                return i as f32 + (target - i as f32) * landing;
            }
            self.disp_index(i, visible.len(), landing)
        };
        // Only a carried cover can move farther than the block length.
        // Include those remote reflections explicitly during the drop.
        let reach = VISIBLE_RANGE + self.item_drag.as_ref().map_or(0, |d| d.indices.len()) as f32;
        let nearby = ((self.current - reach) as usize)..((self.current + reach).ceil() as usize).min(visible.len());
        let carried = self.item_drag.iter().flat_map(|d| d.indices.iter().copied());
        let mut order: Vec<usize> = nearby.clone().chain(carried.filter(|i| !nearby.contains(i)))
            .filter(|&i| (shelf_slot(i) - self.current).abs() < VISIBLE_RANGE)
            .collect();
        order.sort_by(|&a, &b| {
            let da = (shelf_slot(a) - self.current).abs();
            let db = (shelf_slot(b) - self.current).abs();
            db.partial_cmp(&da).unwrap_or(std::cmp::Ordering::Equal)
        });

        // A swipe can leave two covers within one slot of the center.
        // Only the nearest cover (or the one being carried) owns the rim.
        let focused = self.item_drag.as_ref().map_or(self.current.round() as usize, |d| d.index);
        let groups = self.disc_groups();
        for vi in order {
            let idx = visible[vi];
            let item = &self.items[idx];
            let marker = item.marker;
            let discs = self.collapsed_group(idx, &groups).map_or(0, |g| g.2.len());
            let tex = Self::item_tex(row, &ctx, item);
            let ei = shelf_slot(vi);
            let (tx, tz, rot, sc, w, h) = self.item_geo(ei, &tex, cfg, s);
            let mut center = center;
            if let Some(d) = &self.item_drag && let Some(slide) = d.slides.get(&vi) {
                let x = self.slot_x(vi, w, h, cfg, s) + slide.pose(landing).y;
                // Cancel the nonlinear center motion from the animated
                // perspective, keeping the reflection attached to the face.
                center.x += x - tx * PROJECTION_DIST / (PROJECTION_DIST - tz);
            }
            let lifted = self.item_drag.as_ref().and_then(|d| {
                d.indices.binary_search(&vi).ok().map(|k| (d, k))
            });
            // Shift held / held press — the selection (or the
            // pressed item) floats slightly, signaling it can be
            // reordered.
            let pe = if self.sel_set.contains(&idx)
                || matches!(&self.press, Some(p) if p.item == Some(vi))
            {
                self.pop
            } else {
                0.0
            };
            let sc = if let Some((d, k)) = lifted
                && let Some(from) = d.covers.get(k)
            {
                from.scale + (sc - from.scale) * landing
            } else {
                sc * (1.0 + 0.08 * pe)
            };
            let diff = (ei - self.current).abs();
            let glass = self.rom_mode || self.audio_view || self.decomp_menu;
            let base_opacity = self.cover_opacity(diff) * alpha;

            // Reflection below the card — flipped mesh, tiny alpha.
            let falloff = if diff < 4.8 {
                (1.0 - diff / 4.8).powf(1.2)
            } else {
                0.0
            };
            let refl_alpha = if glass {
                base_opacity * 0.28
            } else {
                (base_opacity * 0.45 + 0.55) * 0.072 * falloff
            };
            let fade = if let Some((d, _)) = lifted {
                let restore = d.commit.as_ref().map_or(0., |c| ease_in_out_cubic(c.progress));
                ease_in_out_cubic(d.lift) * (1. - restore)
            } else if let Some((indices, progress)) = &self.returning_reflection
                && indices.binary_search(&vi).is_ok()
            {
                ease_in_out_cubic(*progress)
            } else { 0. };
            let refl_alpha = refl_alpha * (1. - fade);
            if refl_alpha > 0.0015 {
                let rm = self.item_mesh(
                    tx,
                    tz,
                    rot,
                    sc,
                    center,
                    w,
                    h,
                    tex.size(),
                    tex.id(),
                    refl_alpha,
                    true,
                );
                painter.add(Shape::mesh(rm));
            }
            if lifted.is_some() { continue; }
            self.paint_cover_face(
                &painter, tx, tz, rot, sc, center, w, h, &tex, base_opacity,
                if vi == focused { (1. - diff).max(0.) } else { 0. },
                Some(vi) == playing_vidx, Some(vi) == loading_vidx, s,
            );

            if let Some(mc) = marker {
                let tr = self.item_corners(tx, tz, rot, sc, center, w, h)[1];
                let inward = 8.0 * s * sc;
                painter.circle(
                    tr + Vec2::new(-inward, inward),
                    (4.5 * s * sc).max(2.0),
                    mc.gamma_multiply(base_opacity),
                    Stroke::new(
                        1.2 * s.max(1.0),
                        Color32::BLACK.gamma_multiply(0.5 * base_opacity),
                    ),
                );
            }
            // Collapsed multi-disc game — the grid's "N discs" pill,
            // riding the projected top-right corner and the card fade.
            if discs > 1 {
                let tr = self.item_corners(tx, tz, rot, sc, center, w, h)[1];
                let k = s * sc;
                Self::paint_disc_badge(
                    &painter,
                    &ctx,
                    tr + Vec2::new(-8.0 * k, 8.0 * k),
                    discs,
                    k,
                    base_opacity,
                );
            }
        }

        // Keep the original projection while held. Only the drop glide
        // changes its perspective to match the destination slot.
        if let Some(d) = &self.item_drag {
            let pr = d.indices.iter().position(|&i| i == d.index).unwrap_or(0);
            let settle = landing;
            let lift = ease_out_cubic(d.lift);
            for k in (0..d.indices.len())
                .filter(|&k| k != pr)
                .chain(std::iter::once(pr))
            {
                let vi = d.indices[k];
                let item = &self.items[visible[vi]];
                let tex = Self::item_tex(row, &ctx, item);
                let slot = Self::block_start(d, visible.len()) + k;
                let (tx, tz, rot, sc, w, h) = self.item_geo(slot as f32, &tex, cfg, s);
                let from = d.covers.get(k).copied().unwrap_or(LiftedCover {
                    tx, tz, rot, scale: sc, distance: 0.,
                });
                let start = d.center + self.drag_member_offset(d, k, None, s) - from.offset();
                let mix = |a: f32, b: f32| a + (b - a) * settle;
                let distance = (slot as f32 - self.current).abs();
                let focus = mix(1. - from.distance.min(1.) * (1. - lift), (1. - distance).max(0.));
                let held = 1. - (1. - self.cover_opacity(from.distance)) * (1. - lift);
                self.paint_cover_face(
                    ui.painter(), mix(from.tx, tx), mix(from.tz, tz), mix(from.rot, rot),
                    mix(from.scale, sc), lerp_pos(start, center, settle), w, h, &tex,
                    alpha * mix(held, self.cover_opacity(distance)), if vi == focused { focus } else { 0. },
                    Some(vi) == playing_vidx, Some(vi) == loading_vidx, s,
                );
            }
        }
    }

    /// Point-in-quad hit test, center item first then outward — the
    /// same priority the control uses so overlapping cards pick the
    /// front one.
    fn hit_carousel(
        &self,
        p: Pos2,
        rect: Rect,
        visible: &[usize],
        row: &mut AlbumRow,
        ctx: &egui::Context,
        cfg: &settings::Carousel,
        s: f32,
    ) -> Option<usize> {
        let center = Pos2::new(rect.center().x, rect.center().y + cfg.vertical_offset * s);
        let center_i = self.current.round() as i32;
        let mut order = vec![center_i];
        for off in 1..=(VISIBLE_RANGE as i32 + 1) {
            order.push(center_i + off);
            order.push(center_i - off);
        }
        for vi in order {
            if vi < 0 || vi as usize >= visible.len() {
                continue;
            }
            let item = &self.items[visible[vi as usize]];
            let tex = Self::item_tex(row, ctx, item);
            let (tx, tz, rot, sc, w, h) = self.item_geo(vi as f32, &tex, cfg, s);
            let q = self.item_corners(tx, tz, rot, sc, center, w, h);
            if point_in_quad(p, q) {
                return Some(vi as usize);
            }
        }
        None
    }

    /// Title marquee state (Lacrima's `MarqueeBehavior`, adjusted per
    /// user request): only runs when `marquee_title` (compact mode)
    /// and the text overflows the lane. A NEW title shows in place
    /// immediately — offset 0 — holds 2s, then scrolls left at
    /// 40px/s; on wrap it re-enters from off the right edge (+40% of
    /// text width) after a 0.3s pause, like Lacrima's re-entry.
    /// Returns true while the marquee is active (caller repaints).
    /// `now` is a parameter so tests can drive the hold/wrap timing.
    fn marquee_step(
        &mut self,
        title: &str,
        tw: f32,
        avail_w: f32,
        s: f32,
        dt: f32,
        now: Instant,
    ) -> bool {
        if !self.marquee_title || tw <= avail_w || avail_w <= 0.0 {
            self.marquee_text.clear();
            return false;
        }
        if self.marquee_text != title {
            self.marquee_text = title.to_owned();
            self.marquee_off = 0.0;
            self.marquee_pause = now + std::time::Duration::from_millis(2000);
        }
        if now >= self.marquee_pause {
            self.marquee_off -= 40.0 * s * dt;
            if self.marquee_off <= -tw {
                self.marquee_off = avail_w + tw * 0.4;
                self.marquee_pause = now + std::time::Duration::from_millis(300);
            }
        }
        true
    }

    /// The mini player's title marquee — same hold/scroll/re-entry as
    /// `marquee_step` but not gated on `marquee_title` (the mini bar
    /// always marquees when the title overflows). Returns the lane x
    /// offset while active, `None` when the title fits.
    pub(crate) fn mini_marquee(
        &mut self,
        title: &str,
        tw: f32,
        avail_w: f32,
        s: f32,
        dt: f32,
    ) -> Option<f32> {
        let saved = std::mem::replace(&mut self.marquee_title, true);
        let active = self.marquee_step(title, tw, avail_w, s, dt, Instant::now());
        self.marquee_title = saved;
        active.then_some(self.marquee_off)
    }

    /// One item's overlay text block — title, artist, album — drawn
    /// centered at `cx`, stacked upward from `cy`.
    #[allow(clippy::too_many_arguments)]
    fn overlay_text(
        &mut self,
        painter: &egui::Painter,
        ctx: &egui::Context,
        dt: f32,
        cx: f32,
        cy: f32,
        idx: usize,
        avail_w: f32,
        alpha: f32,
        s: f32,
    ) {
        let item = &self.items[idx];
        let groups = self.disc_groups();
        let title = self
            .collapsed_group(idx, &groups)
            .map(|g| g.1)
            .unwrap_or_else(|| item.title.clone());
        let (artist, album) = (item.artist.clone(), item.album.clone());
        let mut y = cy - 52.0 * s;
        let font = FontId::proportional(28.0 * s);
        let color = Color32::WHITE.gamma_multiply(alpha);
        // Title marquee: fitting titles stay centered; overflowing
        // ones show in place, hold, then scroll (see marquee_step).
        let galley = painter.layout_no_wrap(title.clone(), font.clone(), color);
        let tw = galley.rect.width();
        if self.marquee_step(&title, tw, avail_w, s, dt, Instant::now()) {
            ctx.request_repaint();
            let lane = Rect::from_center_size(
                Pos2::new(cx, y),
                Vec2::new(avail_w, galley.rect.height() * 1.2),
            );
            let clip = painter.with_clip_rect(lane);
            crate::emoji::rich_text(
                &clip,
                Pos2::new(lane.min.x + self.marquee_off, lane.center().y),
                &title,
                &font,
                color,
            );
        } else {
            crate::emoji::rich_text_centered(
                painter,
                Pos2::new(cx, y),
                &crate::ellipsize(painter, &title, &font, avail_w),
                &font,
                color,
            );
        }
        y += 34.0 * s;
        if !artist.is_empty() {
            crate::emoji::rich_text_centered(
                painter,
                Pos2::new(cx, y),
                &crate::ellipsize(painter, &artist, &FontId::proportional(19.0 * s), avail_w),
                &FontId::proportional(19.0 * s),
                Color32::WHITE.gamma_multiply(0.8 * alpha),
            );
            y += 26.0 * s;
        }
        if !album.is_empty() {
            crate::emoji::rich_text_centered(
                painter,
                Pos2::new(cx, y),
                &crate::ellipsize(painter, &album, &FontId::proportional(16.0 * s), avail_w),
                &FontId::proportional(16.0 * s),
                Color32::WHITE.gamma_multiply(0.6 * alpha),
            );
        }
    }

    /// The centered title lines + position pill (MusicView's overlay
    /// StackPanel, Margin 0,380,0,0).
    /// `view` is the visible cover area — the pill slider's interact
    /// widget only exists while its painted rect still fits inside it
    /// (an EQ-lifted band covering the slider must not leave an
    /// invisible hit-target over the transport).
    fn overlay_stack(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        view: Rect,
        visible: &[usize],
        alpha: f32,
        interactive: bool,
        s: f32,
    ) {
        // StackPanel: centered, Margin 0,380,0,0 => center +190.
        if self.rom_mode || self.audio_view || self.decomp_menu {
            if let Some(idx) = self.overlay_index(visible) {
                let rect = if self.decomp_menu { view } else { rect };
                let k = s.min(rect.height() / 670.);
                let y = rect.bottom() - 180. * k;
                let paint = ui.painter().with_clip_rect(rect);
                let font = oxide::bold(&paint, 45. * k);
                let item = &self.items[idx];
                let title = self
                    .collapsed_group(idx, &self.disc_groups())
                    .map(|g| g.1)
                    .unwrap_or_else(|| item.title.clone());
                let width = if self.audio_view { rect.width() * 0.53 } else { rect.width() - 44. * k };
                let text = crate::ellipsize(&paint, &title, &font, width.max(1.));
                let at = Pos2::new(rect.center().x, y);
                crate::emoji::rich_text_centered(
                    &paint,
                    at,
                    &text,
                    &font,
                    Color32::WHITE.gamma_multiply(alpha),
                );
                let pos = (self.current.round().max(0.) as usize + 1).min(visible.len());
                paint.text(
                    at + Vec2::Y * 58. * k,
                    Align2::CENTER_CENTER,
                    if self.audio_view {
                        let artist = if item.artist.is_empty() { &self.album_title } else { &item.artist };
                        crate::ellipsize(&paint, &format!("{artist}   /   {pos:02} of {}", visible.len()),
                            &FontId::proportional(29. * k), width)
                    } else if self.decomp_menu || self.shelves.active.is_some() {
                        format!("{}   /   {:02} of {}", item.album, pos, visible.len())
                    } else { format!("{}   /   {:02} of {}", self.rom_filter_title.as_ref().unwrap_or(&self.album_title), pos, visible.len()) },
                    FontId::proportional(29. * k),
                    Color32::from_rgb(192, 207, 222).gamma_multiply(alpha),
                );
            }
            return;
        }
        let cy = rect.center().y + 190.0 * s;
        let painter = ui.painter().with_clip_rect(rect);
        if let Some(idx) = self.overlay_index(visible) {
            // Keep real margins on both sides — long titles ellipsis
            // rather than touching the cover area's edges (compact
            // mode marquees them instead).
            let ctx = ui.ctx().clone();
            let dt = ctx.input(|i| i.stable_dt).min(0.1);
            self.overlay_text(
                &painter,
                &ctx,
                dt,
                rect.center().x,
                cy,
                idx,
                rect.width() - 48.0 * s,
                alpha,
                s,
            );
        }

        // Pill slider: 520x28, track 16 (Margin 0,12,0,0 below text).
        // Only when it fully fits inside the cover area — a shrunk
        // rect (EQ drawer open) would leave an invisible interact
        // widget over the transport band stealing its clicks.
        let slider = Rect::from_center_size(
            Pos2::new(rect.center().x, cy + 62.0 * s),
            Vec2::new(520.0 * s, 42.0 * s),
        );
        if visible.len() > 1 && view.contains_rect(slider) {
            self.pill_slider(
                ui,
                slider,
                (visible.len() - 1) as f32,
                alpha,
                interactive,
                s,
            );
        }
    }

    /// PillProgressSlider: capsule outline + gradient fill; drag sets
    /// the carousel target live (ExecuteDuringDrag) and hover previews
    /// the overlay title.
    fn pill_slider(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        max: f32,
        alpha: f32,
        interactive: bool,
        s: f32,
    ) {
        let painter = ui.painter().clone();
        let track_h = (25.0 * s).min(rect.height() - 4.0).max(8.0);
        let outer = Rect::from_min_max(
            Pos2::new(rect.min.x + 2.0, rect.center().y - track_h * 0.5),
            Pos2::new(rect.max.x - 2.0, rect.center().y + track_h * 0.5),
        );
        let r = track_h * 0.5;
        painter.rect_stroke(
            outer,
            r,
            Stroke::new(
                1.5,
                Color32::from_rgb(0xCC, 0xCC, 0xCC).gamma_multiply(alpha),
            ),
            egui::StrokeKind::Inside,
        );
        let inner = outer.shrink(0.75 + track_h * 0.125);
        let ir = inner.height() * 0.5;
        if inner.width() <= 1.0 {
            return;
        }
        let resp = ui.interact(rect, ui.scope_id().with("carousel-pill"), Sense::click_and_drag());
        if interactive {
            // Only while actually dragging — a bare hover must not
            // preview titles (the text tracks the carousel itself).
            let pos = resp
                .interact_pointer_pos()
                .or_else(|| ui.ctx().input(|i| i.pointer.latest_pos()));
            if resp.is_pointer_button_down_on() && pos.is_some() {
                let p = pos.unwrap();
                let v = ((p.x - inner.min.x) / inner.width()).clamp(0.0, 1.0) * max;
                if resp.is_pointer_button_down_on() {
                    // Drag scrubs the carousel live; a bare click snaps
                    // to the nearest item (SetCarouselIndexCommand).
                    self.target = if resp.dragged() {
                        v.clamp(0.0, max)
                    } else {
                        v.round().clamp(0.0, max)
                    };
                    self.wheel_settle_at = None;
                }
                self.preview = Some(v.round() as usize);
            } else {
                self.preview = None;
            }
        } else {
            self.preview = None;
        }
        let pct = (self.current / max.max(0.001)).clamp(0.0, 1.0);
        let fill_w = if pct <= 0.0 {
            0.0
        } else {
            (inner.width() * pct).clamp(ir * 2.0, inner.width())
        };
        if fill_w > 0.0 {
            let fill = Rect::from_min_size(inner.min, Vec2::new(fill_w, inner.height()));
            let top = Color32::from_rgb(0xF5, 0xF5, 0xF5).gamma_multiply(0.71 * alpha);
            let bot = Color32::from_rgb(0xF5, 0xF5, 0xF5).gamma_multiply(0.39 * alpha);
            painter.add(Shape::mesh(capsule_mesh(fill, ir, top, bot)));
        }

        // Grab knob at the fill's leading edge — the cue that the pill
        // is draggable, not just a readout. Brightens and swells on
        // hover/drag so it invites the grab. (UI tab: "Show knob".)
        let hot = resp.hovered() || resp.is_pointer_button_down_on();
        if interactive && resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if self.progress_knob {
            // Eased swell — the knob inflates/deflates over ~120ms
            // instead of popping between sizes.
            let hot_t = ui
                .ctx()
                .animate_bool_with_time(ui.scope_id().with("carousel-pill-hot"), hot, 0.12);
            let kr = track_h * (0.57 + 0.11 * hot_t);
            // Clamp inside the capsule ends — at pct 0/1 the
            // edge-placed knob would hang half outside the track.
            let kx = (inner.min.x + inner.width() * pct)
                .clamp(inner.min.x + kr, inner.max.x - kr);
            let kcol = if hot {
                Color32::WHITE
            } else {
                Color32::from_rgb(0xE8, 0xE8, 0xE8)
            };
            painter.circle(
                Pos2::new(kx, outer.center().y),
                kr,
                kcol.gamma_multiply(alpha),
                Stroke::new(1.0, Color32::from_gray(90).gamma_multiply(alpha)),
            );
        }
    }

    // ================================================================
    // GRID MODES
    // ================================================================

    fn hit_grid(&self, p: Pos2, visible: &[usize], geo: &GridGeo) -> Option<usize> {
        for (vi, _idx) in visible.iter().enumerate() {
            let _ = _idx;
            if let Some(r) = geo.card_rect(vi, self.grid_current) {
                if r.contains(p) {
                    return Some(vi);
                }
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_grid(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        visible: &[usize],
        row: &mut AlbumRow,
        playing_vidx: Option<usize>,
        loading_vidx: Option<usize>,
        geo: &GridGeo,
        mode: Mode,
        scroll: f32,
        alpha: f32,
        s: f32,
    ) {
        let ctx = ui.ctx().clone();
        // Clip to the cover area — scrolled cards must never paint
        // over the top bar or the transport band (Lacrima keeps the
        // control below MainTopBar's own row).
        let painter = ui.painter().clone().with_clip_rect(rect);
        let pulse = 0.5 + 0.5 * self.pulse.sin();
        let n_items = visible.len();
        let fade = (self.library_layout() && mode != Mode::TextList && geo.max_scroll > 0.)
            .then(|| GridFade::new(rect, geo, scroll, s));
        // Multi-disc expand/collapse: every card glides from where it
        // was painted last frame to its new slot; discs joining slide
        // out of the group card and fade in, discs leaving slide back
        // into it and fade out.
        let groups = self.disc_groups();
        let dt = ctx.input(|i| i.stable_dt).min(0.1);
        let axis = if geo.horizontal {
            Vec2::new(scroll, 0.0)
        } else {
            Vec2::new(0.0, scroll)
        };
        if let Some(key) = self.group_anim_pending.take() {
            if self.item_drag.is_none() && !self.last_rects.is_empty() {
                self.group_anim = Some(GroupAnim {
                    t: 0.0,
                    from: std::mem::take(&mut self.last_rects),
                    key,
                });
            }
        }
        if let Some(a) = &mut self.group_anim {
            a.t += dt / GROUP_ANIM_SECS;
            if a.t >= 1.0 {
                self.group_anim = None;
            } else {
                ctx.request_repaint();
            }
        }
        let anim = self.group_anim.as_ref().map(|a| {
            let rep = groups.get(&a.key).and_then(|m| m.first()).copied();
            (ease_in_out_cubic(a.t), rep)
        });
        // Where the group card is now — the anchor discs fold into.
        let rep_now = anim
            .and_then(|(_, rep)| rep)
            .and_then(|r| visible.iter().position(|&i| i == r))
            .and_then(|vi| geo.card_rect(vi, scroll));
        // Leaving discs (collapse): painted first, beneath the cards.
        if let (Some(a), Some((e, _)), Some(to)) = (&self.group_anim, anim, rep_now) {
            let shown: std::collections::HashSet<usize> = visible.iter().copied().collect();
            let mut leaving: Vec<(usize, Rect)> = a
                .from
                .iter()
                .filter(|(i, _)| !shown.contains(i))
                .filter(|(i, _)| groups.get(&a.key).is_some_and(|m| m.contains(i)))
                .map(|(&i, &r)| (i, r))
                .collect();
            leaving.sort_by_key(|(i, _)| std::cmp::Reverse(*i));
            for (i, from) in leaving {
                let card = lerp_rect(from.translate(-axis), to, e);
                if card.intersects(rect) {
                    let item = &self.items[i];
                    let tex = Self::item_tex(row, &ctx, item);
                    Self::paint_card(
                        &painter, &ctx, card, item, &item.title, 0, &tex, false, false, pulse,
                        false, alpha * (1.0 - e), s, fade.filter(|f| !f.horizontal),
                    );
                }
            }
        }
        let mut painted: HashMap<usize, Rect> = HashMap::new();

        // Drop hole — the slots the dragged block would land in.
        if let Some(d) = &self.item_drag {
            let bs = Self::block_start(d, n_items);
            for slot in bs..(bs + d.indices.len()).min(n_items) {
                let Some(hole) = geo.card_rect(slot, scroll) else {
                    continue;
                };
                if hole.intersects(rect) {
                    painter.rect_filled(
                        hole.shrink(3.0 * s),
                        CARD_RADIUS * s,
                        Color32::WHITE.gamma_multiply(0.05 * alpha),
                    );
                    painter.rect_stroke(
                        hole.shrink(3.0 * s),
                        CARD_RADIUS * s,
                        Stroke::new(
                            1.4 * s.max(1.0),
                            Color32::WHITE.gamma_multiply(0.28 * alpha),
                        ),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }

        for (vi, &idx) in visible.iter().enumerate() {
            if self
                .item_drag
                .as_ref()
                .map(|d| d.indices.binary_search(&vi).is_ok())
                .unwrap_or(false)
            {
                continue;
            }
            let Some(mut card) = geo.card_rect(vi, scroll) else {
                continue;
            };
            let mut card_alpha = alpha;
            // A card whose new slot is far away (wrapping to another
            // row) cross-fades in place instead of flying across the
            // grid: the old spot fades out shrinking slightly, the new
            // one fades in growing back. Applies to group expand/collapse
            // and to the neighbors a drag pushes aside.
            let mut leaving_copy: Option<(Rect, f32)> = None;
            let card_size = Vec2::new(geo.card_w, geo.card_h);
            // Neighbors ease toward the slots the block vacated.
            if let Some(d) = &self.item_drag {
                let disp = Self::display_slot(vi, &d.indices, Self::block_start(d, n_items));
                let t = d.swap.get(&vi).copied().unwrap_or(0.0);
                if t > 0.001 && disp != vi {
                    if let Some(to) = geo.card_rect(disp, scroll) {
                        if is_far_move(card, to, card_size, geo.spacing) {
                            leaving_copy =
                                Some((scale_rect(card, 1.0 - 0.08 * t), alpha * (1.0 - t)));
                            card = scale_rect(to, 0.92 + 0.08 * t);
                            card_alpha = alpha * t;
                        } else {
                            card = lerp_rect(card, to, t);
                        }
                    }
                }
            }
            if let (Some(a), Some((e, rep))) = (&self.group_anim, anim) {
                match a.from.get(&idx) {
                    Some(from) => {
                        let from = from.translate(-axis);
                        if is_far_move(from, card, card_size, geo.spacing)
                        {
                            leaving_copy = Some((scale_rect(from, 1.0 - 0.08 * e), alpha * (1.0 - e)));
                            card = scale_rect(card, 0.92 + 0.08 * e);
                            card_alpha = alpha * e;
                        } else {
                            card = lerp_rect(from, card, e);
                        }
                    }
                    // Joining disc: out of the group card's old spot.
                    None => {
                        if let Some(from) = rep.and_then(|r| a.from.get(&r)) {
                            card = lerp_rect(from.translate(-axis), card, e);
                            card_alpha = alpha * e;
                        }
                    }
                }
            }
            painted.insert(idx, card.translate(axis));
            if let Some((out, a_out)) = leaving_copy.filter(|(r, a)| *a > 0.01 && r.intersects(rect)) {
                self.paint_grid_card(
                    mode,
                    &painter, &ctx, row, &groups, out, vi, idx, playing_vidx, loading_vidx, pulse,
                    a_out, s, fade,
                );
            }
            if !card.intersects(rect) {
                continue;
            }
            // Shift held / held press — the selection (or the
            // pressed item) floats slightly off the grid over a soft
            // shadow, signaling it can be reordered.
            let pe = if self.sel_set.contains(&idx)
                || matches!(&self.press, Some(p) if p.item == Some(vi))
            {
                self.pop
            } else {
                0.0
            };
            // A list row spans most of the pane. Scaling it on mouse-down
            // moves the title and thumbnail even for an ordinary click.
            if mode != Mode::TextList && pe > 0.001 {
                card = Rect::from_center_size(
                    card.center() + Vec2::new(0.0, -4.0 * pe * s),
                    card.size() * (1.0 + 0.06 * pe),
                );
                painter.rect_filled(
                    card.translate(Vec2::new(0.0, 8.0 * s)),
                    CARD_RADIUS * s,
                    Color32::BLACK.gamma_multiply(0.3 * pe * alpha),
                );
            }
            self.paint_grid_card(
                mode,
                &painter, &ctx, row, &groups, card, vi, idx, playing_vidx, loading_vidx, pulse,
                card_alpha, s, fade,
            );
        }
        if self.mode == mode { self.last_rects = painted; }

        // The held card floats on top, glued to the pointer — a
        // dragged selection paints as its glued block, non-primary
        // members underneath the grabbed card.
        if let Some(d) = &self.item_drag {
            let pr = d.indices.iter().position(|&i| i == d.index).unwrap_or(0);
            let e = d
                .commit
                .as_ref()
                .map(|c| ease_out_cubic(c.progress.min(1.0)));
            let centers: Vec<Pos2> = (0..d.indices.len())
                .map(|k| match (&d.commit, e) {
                    (Some(c), Some(t)) => lerp_pos(c.starts[k], c.targets[k], t),
                    _ => d.center + self.drag_member_offset(d, k, Some(geo), s),
                })
                .collect();
            let lift = d.lift * (1.0 - e.unwrap_or(0.0));
            let sc = if mode == Mode::TextList { 1. } else { 1.0 + 0.06 * (1. - e.unwrap_or(0.)) };
            // Unclipped — the lifted cards float over the chrome too.
            let float_paint = ui.painter();
            for k in (0..d.indices.len())
                .filter(|&k| k != pr)
                .chain(std::iter::once(pr))
            {
                let vi = d.indices[k];
                let card = Rect::from_center_size(
                    centers[k] - Vec2::Y * (4. * s * (1. - e.unwrap_or(0.))),
                    Vec2::new(geo.card_w, geo.card_h) * sc,
                );
                let glass = self.rom_mode || self.audio_view || self.decomp_menu;
                if glass {
                    for (width, strength) in [(18., 0.07), (9., 0.16), (4., 0.34)] {
                        float_paint.rect_stroke(
                            card, CARD_RADIUS * s,
                            Stroke::new(width * s, oxide::highlight(painter.ctx()).gamma_multiply(strength * lift * alpha)),
                            egui::StrokeKind::Middle,
                        );
                    }
                } else if lift > 0.01 {
                    float_paint.rect_filled(
                        card.translate(Vec2::new(0.0, 12.0 * s)),
                        (CARD_RADIUS + 4.0) * s,
                        Color32::BLACK.gamma_multiply(0.40 * lift * alpha),
                    );
                }
                self.paint_grid_card(
                    mode, float_paint, &ctx, row, &groups, card, vi, visible[vi],
                    playing_vidx, loading_vidx, pulse, alpha, s, None,
                );
            }
        }
    }

    /// One slotted grid card plus, for a collapsed multi-disc game, its
    /// disc stack behind it and the group title/badge.
    #[allow(clippy::too_many_arguments)]
    fn paint_grid_card(
        &self,
        mode: Mode,
        painter: &egui::Painter,
        ctx: &egui::Context,
        row: &mut AlbumRow,
        groups: &HashMap<String, Vec<usize>>,
        card: Rect,
        vi: usize,
        idx: usize,
        playing_vidx: Option<usize>,
        loading_vidx: Option<usize>,
        pulse: f32,
        alpha: f32,
        s: f32,
        fade: Option<GridFade>,
    ) {
        let item = &self.items[idx];
        let group = self.collapsed_group(idx, groups);
        if mode == Mode::TextList {
            let selected = self.sel_set.contains(&idx);
            if selected && self.library_layout() {
                crate::home_dock::focused_row(painter, card.shrink(2. * s), 12. * s, s, 0.66 * alpha);
            } else if selected {
                painter.rect_filled(card, 9. * s, oxide::highlight(painter.ctx()).gamma_multiply(alpha * 0.21));
                painter.rect_stroke(
                    card,
                    9. * s,
                    Stroke::new(1.3 * s, oxide::highlight(painter.ctx()).gamma_multiply(alpha)),
                    egui::StrokeKind::Inside,
                );
                painter.rect_filled(
                    Rect::from_center_size(card.left_center() + Vec2::X * 7. * s, Vec2::new(4., 38.) * s),
                    2.,
                    oxide::highlight(painter.ctx()).gamma_multiply(alpha),
                );
            } else {
                painter.hline(
                    card.x_range(),
                    card.bottom(),
                    Stroke::new(1., Color32::WHITE.gamma_multiply(0.13 * alpha)),
                );
            }
            let font = FontId::proportional(23. * s);
            let title = group
                .as_ref()
                .map(|(_, t, m)| format!("{t}  ({} discs)", m.len()))
                .unwrap_or_else(|| item.title.clone());
            if self.rom_mode || self.decomp_menu {
                let tex = Self::item_tex(row,ctx,item);
                let k = s.min(card.height()/96.);
                let h = 84.*k;
                let art = Rect::from_center_size(card.left_center()+Vec2::X*78.*k,Vec2::new(h*1.14,h));
                Self::game_art(painter,art,&tex,false,alpha,k,None);
                let source = if self.decomp_menu {
                    item.album.split(" · ").next().unwrap_or_default()
                } else if self.shelves.active.is_some() { &item.album } else { &self.album_title };
                if self.decomp_menu { Self::project_status(painter, art, item, k, alpha); }
                let white = Color32::WHITE.gamma_multiply(alpha);
                let w = (card.right()-art.right()-54.*k).max(1.);
                let f = FontId::proportional(33.*k);
                painter.text(art.right_center()+Vec2::X*28.*k,Align2::LEFT_CENTER,
                    crate::ellipsize(painter,&title,&f,w*0.70),f,white);
                let sub = FontId::proportional(25.*k);
                painter.text(card.right_center()-Vec2::X*28.*k,Align2::RIGHT_CENTER,
                    crate::ellipsize(painter,source,&sub,w*0.27),sub,white);
                return;
            }
            if self.audio_view {
                let k = s.min(card.height() / 96.).min(card.width() / 385.);
                let now = playing_vidx == Some(vi);
                let white = Color32::WHITE.gamma_multiply(alpha);
                let ink = if now { oxide::highlight(ctx).gamma_multiply(alpha) } else { white };
                let tex = Self::item_tex(row, ctx, item);
                let art = Rect::from_center_size(card.left_center() + Vec2::X * 62. * k, Vec2::splat(78. * k));
                Self::game_art(painter, art, &tex, false, alpha, k, None);
                if now {
                    Self::playback_mark(painter, art, loading_vidx == Some(vi), alpha, k);
                }
                let at = art.right_center() + Vec2::X * 22. * k;
                let width = (card.right() - at.x - 26. * k).max(1.);
                let sub = FontId::proportional(22. * k);
                let duration = item.duration.map(crate::fmt_time).unwrap_or_default();
                let time = painter.text(card.right_center() - Vec2::X * 22. * k, Align2::RIGHT_CENTER,
                    duration, sub.clone(), white.gamma_multiply(0.85));
                let w = (width - time.width() - 15. * k).max(1.);
                let stacked = w < 490. * k && !item.artist.is_empty();
                let split = if stacked || item.artist.is_empty() { w } else { w * 0.63 };
                let font = FontId::proportional(if stacked { 25. } else { 28. } * k);
                let title = crate::ellipsize(painter, &title, &font, split);
                let dy = if stacked { 16. * k } else { 0. };
                crate::emoji::rich_text(painter, at - Vec2::Y * dy, &title, &font, ink);
                if !item.artist.is_empty() {
                    let dx = if stacked { 0. } else { split + 20. * k };
                    let artist = crate::ellipsize(painter, &item.artist, &sub, (w - dx).max(1.));
                    crate::emoji::rich_text(painter, at + Vec2::new(dx, dy), &artist, &sub, white.gamma_multiply(0.72));
                }
                return;
            }
            let text = crate::ellipsize(painter, &title, &font, (card.width() * 0.72 - 78. * s).max(1.));
            painter.text(
                card.left_center() + Vec2::X * 22. * s,
                Align2::LEFT_CENTER,
                format!("{:02}", vi + 1),
                FontId::proportional(18. * s),
                oxide::highlight(painter.ctx()).gamma_multiply(alpha),
            );
            crate::emoji::rich_text(
                painter,
                card.left_center() + Vec2::X * 74. * s,
                &text,
                &font,
                Color32::WHITE.gamma_multiply(alpha),
            );
            let source = if self.shelves.active.is_some() { &item.album } else { &self.album_title };
            let sub = crate::ellipsize(painter, source, &font, card.width() * 0.24);
            painter.text(
                card.right_center() - Vec2::X * 20. * s,
                Align2::RIGHT_CENTER,
                sub,
                font,
                oxide::highlight(painter.ctx()).gamma_multiply(alpha * 0.82),
            );
            return;
        }
        let decoration_alpha = alpha * fade.map_or(1., |f| f.coverage(card));
        if let Some((_, _, members)) = &group {
            let texs: Vec<egui::TextureHandle> = members
                .iter()
                .filter(|&&m| m != idx)
                .take(3)
                .map(|&m| Self::item_tex(row, ctx, &self.items[m]))
                .collect();
            Self::paint_disc_stack(painter, card, &texs, decoration_alpha, s);
        }
        let tex = Self::item_tex(row, ctx, item);
        let (title, discs) = match &group {
            Some((_, t, m)) => (t.as_str(), m.len()),
            None => (item.title.as_str(), 0),
        };
        if self.library_layout() && mode == Mode::HorizontalGrid {
            Self::game_art(painter,card,&tex,self.sel_set.contains(&idx) || self.sel==idx,alpha,s,fade);
            if self.decomp_menu { Self::project_status(painter, card, item, s, decoration_alpha); }
            if self.audio_view && playing_vidx == Some(vi) {
                Self::playback_mark(painter, card, loading_vidx == Some(vi), decoration_alpha, s);
            }
            if discs>1 {
                painter.text(card.right_top()+Vec2::new(-12.,10.)*s,Align2::RIGHT_TOP,
                    format!("{discs} discs"),oxide::bold(painter,21.*s),Color32::WHITE.gamma_multiply(decoration_alpha));
            }
            return;
        }
        Self::paint_card(
            painter,
            ctx,
            card,
            item,
            title,
            discs,
            &tex,
            Some(vi) == playing_vidx,
            Some(vi) == loading_vidx,
            pulse,
            self.sel_set.contains(&idx) && !self.rom_mode && !self.audio_view,
            alpha,
            s,
            fade,
        );
        if self.library_layout() && self.sel_set.contains(&idx) {
            crate::home_dock::frame(painter, card, CARD_RADIUS * s, s, decoration_alpha);
        }
    }

    /// "N discs" pill for a collapsed multi-disc game, its top-right
    /// corner at `anchor`; `k` scales it (grid: UI scale, carousel:
    /// UI scale × the item's perspective scale).
    fn paint_disc_badge(
        painter: &egui::Painter,
        ctx: &egui::Context,
        anchor: Pos2,
        discs: usize,
        k: f32,
        alpha: f32,
    ) {
        let galley = ctx.fonts_mut(|f| {
            f.layout_no_wrap(
                format!("{discs} discs"),
                FontId::proportional((11.5 * k).max(6.0)),
                Color32::WHITE,
            )
        });
        let pad = Vec2::new(7.0 * k, 3.0 * k);
        let size = galley.size() + pad * 2.0;
        let pill = Rect::from_min_size(Pos2::new(anchor.x - size.x, anchor.y), size);
        painter.rect_filled(pill, size.y * 0.5, Color32::BLACK.gamma_multiply(0.72 * alpha));
        painter.galley(pill.min + pad, galley, Color32::WHITE.gamma_multiply(0.95 * alpha));
    }

    fn fill_crop_mesh(rect: Rect, tex: &egui::TextureHandle, color: Color32) -> Mesh {
        Self::card_layer(rect, Some(tex), color, color, None)
    }

    /// Keep a single quad for interior layers. Insert extra rows only where the
    /// layer crosses a fade, preserving its original texture crop and gradient.
    fn card_layer(rect: Rect, tex: Option<&egui::TextureHandle>, top: Color32, bottom: Color32,
        fade: Option<GridFade>) -> Mesh {
        let (mut mesh, uv) = match tex {
            Some(tex) => (Mesh::with_texture(tex.id()), crate::paint::fill_uv(tex.size(), rect)),
            None => (Mesh::default(), Rect::from_min_size(egui::epaint::WHITE_UV, Vec2::ZERO)),
        };
        let mut row = |y: f32| {
            let t = ((y - rect.top()) / rect.height().max(0.001)).clamp(0., 1.);
            let mut color = top.lerp_to_gamma(bottom, t);
            if let Some(f) = fade {
                color = color.gamma_multiply(f.opacity(y));
            }
            let v = uv.top() + uv.height() * t;
            let i = mesh.vertices.len() as u32;
            for (x, u) in [(rect.left(), uv.left()), (rect.right(), uv.right())] {
                mesh.vertices.push(Vertex { pos: Pos2::new(x, y), uv: Pos2::new(u, v), color });
            }
            if i > 0 {
                mesh.indices.extend_from_slice(&[i-2, i-1, i, i, i-1, i+1]);
            }
        };
        row(rect.top());
        if let Some(f) = fade {
            for (start, depth) in [(f.start, f.leading), (f.end - f.trailing, f.trailing)] {
                if depth <= 0. || rect.bottom() <= start || rect.top() >= start + depth { continue; }
                for i in 0..=12 {
                    let y = start + depth * (i as f32 / 12.);
                    if y > rect.top() && y < rect.bottom() { row(y); }
                }
            }
        }
        row(rect.bottom());
        mesh
    }

    /// A collapsed multi-disc game's other discs, stacked behind its
    /// card (farthest first): a sliver past the top-right edge so the
    /// card reads as a set.
    fn paint_disc_stack(
        painter: &egui::Painter,
        card: Rect,
        texs: &[egui::TextureHandle],
        alpha: f32,
        s: f32,
    ) {
        for (k, tex) in texs.iter().enumerate().rev() {
            let d = (k + 1) as f32;
            let off = Vec2::new(d * 6.0 * s, -d * 4.0 * s);
            let layer = Rect::from_center_size(card.center() + off, card.size() * (1.0 - 0.05 * d));
            painter.rect_filled(
                layer.translate(Vec2::new(0.0, 6.0 * s)),
                CARD_RADIUS * s,
                Color32::BLACK.gamma_multiply(0.35 * alpha),
            );
            painter.rect_filled(
                layer,
                CARD_RADIUS * s,
                Color32::from_rgb(0x1E, 0x1E, 0x1E).gamma_multiply(alpha),
            );
            let shade = (255.0 * (1.0 - 0.22 * d)) as u8;
            painter.with_clip_rect(layer.shrink(0.5)).add(Shape::mesh(Self::fill_crop_mesh(
                layer,
                tex,
                Color32::from_gray(shade).gamma_multiply(alpha),
            )));
        }
    }

    /// One grid card — rounded frame, fill-cropped cover, gradient
    /// title strip, wrapped title text, selected/playing accents.
    /// Used for slotted cards and the floating drag card alike.
    #[allow(clippy::too_many_arguments)]
    fn paint_card(
        painter: &egui::Painter,
        ctx: &egui::Context,
        card: Rect,
        item: &Item,
        title: &str,
        discs: usize,
        tex: &egui::TextureHandle,
        playing: bool,
        loading: bool,
        pulse: f32,
        selected: bool,
        alpha: f32,
        s: f32,
        fade: Option<GridFade>,
    ) {
        let title_h = card.height() * TITLE_AREA;
        let cover = Rect::from_min_max(card.min, Pos2::new(card.max.x, card.max.y - title_h));

        let fade = fade.filter(|f| f.coverage(card) < 1.);
        let base = Color32::from_gray(0x1E).gamma_multiply(alpha);
        if fade.is_some() {
            painter.add(Shape::mesh(Self::card_layer(card, None, base, base, fade)));
        } else {
            painter.rect_filled(card, CARD_RADIUS * s, base);
        }
        let clip = painter.with_clip_rect(card.shrink(0.5));
        let white = Color32::from_white_alpha((alpha * 255.0) as u8);
        clip.add(Shape::mesh(Self::card_layer(cover, Some(tex), white, white, fade)));
        let trect = Rect::from_min_max(Pos2::new(card.min.x, cover.max.y), card.max);
        let top = Color32::BLACK.gamma_multiply(0.04 * alpha);
        let bot = Color32::BLACK.gamma_multiply(0.69 * alpha);
        clip.add(Shape::mesh(Self::card_layer(trect, None, top, bot, fade)));

        // Title text: up to 2 wrapped lines with ellipsis,
        // shadow + white (the baked card's title area).
        let font = FontId::proportional((card.width() * 0.09).clamp(13.0 * s, 17.0 * s));
        // Emoji chars go into TRANSPARENT sections — same wrapping,
        // the color strikes overlay below (`galley_overlay`).
        // PLACEHOLDER so each galley() call's color wins — an explicit
        // white here would ignore the alpha fade.
        let mut job = crate::emoji::rich_job(
            title,
            egui::text::TextFormat::simple(font.clone(), Color32::PLACEHOLDER),
        );
        job.wrap = egui::text::TextWrapping {
            max_width: card.width() - 24.0 * s,
            max_rows: 2,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        let galley = ctx.fonts_mut(|f| f.layout_job(job));
        let tpos = Pos2::new(
            card.min.x + 12.0 * s,
            trect.center().y - galley.size().y * 0.5,
        );
        let text_alpha = alpha * fade.map_or(1., |f| f.coverage(Rect::from_min_size(tpos, galley.size())));
        clip.galley(
            tpos + Vec2::new(0.0, s.max(1.0)),
            galley.clone(),
            Color32::BLACK.gamma_multiply(0.55 * text_alpha),
        );
        clip.galley(tpos, galley.clone(), Color32::WHITE.gamma_multiply(0.96 * text_alpha));
        crate::emoji::galley_overlay(
            &clip,
            tpos,
            &galley,
            font.size,
            Color32::WHITE.gamma_multiply(0.96 * text_alpha),
        );

        let alpha = alpha * fade.map_or(1., |f| f.coverage(card));
        // Selected / playing accents.
        if playing {
            painter.rect_stroke(
                card.expand(1.0),
                (CARD_RADIUS + 1.0) * s,
                Stroke::new(
                    (2.0 + 0.7 * pulse) * s.max(1.0),
                    crate::song_tint(ctx).unwrap_or(Color32::WHITE).gamma_multiply((0.55 + 0.35 * pulse) * alpha),
                ),
                egui::StrokeKind::Inside,
            );
        } else if selected {
            painter.rect_stroke(
                card.expand(0.5),
                (CARD_RADIUS + 0.5) * s,
                Stroke::new(1.5 * s.max(1.0), oxide::highlight(painter.ctx()).gamma_multiply(0.95 * alpha)),
                egui::StrokeKind::Inside,
            );
        }

        // Stream resolving/buffering — spinner over the card center,
        // cleared the moment playback starts.
        if loading {
            let phase = ctx.input(|i| i.time) as f32 * 7.5;
            spinner(
                painter,
                card.center(),
                card.width().min(card.height()) * 0.14,
                phase,
                alpha,
                s,
            );
        }

        // Catalog status dot (Re/Decomp install/update state) — a
        // small ringed disc at the card's top-right corner.
        if let Some(c) = item.marker {
            painter.circle(
                Pos2::new(card.max.x - 9.0 * s, card.min.y + 9.0 * s),
                4.5 * s,
                c.gamma_multiply(alpha),
                Stroke::new(
                    1.2 * s.max(1.0),
                    Color32::BLACK.gamma_multiply(0.5 * alpha),
                ),
            );
        }
        // Collapsed multi-disc game — "N discs" pill, top-right.
        if discs > 1 {
            Self::paint_disc_badge(
                painter,
                ctx,
                Pos2::new(card.max.x - 8.0 * s, card.min.y + 8.0 * s),
                discs,
                s,
                alpha,
            );
        }
        // Download progress — a thin strip along the card's bottom.
        if let Some(p) = item.progress {
            let bar = Rect::from_min_max(
                Pos2::new(card.min.x + 4.0 * s, card.max.y - 4.0 * s),
                Pos2::new(card.max.x - 4.0 * s, card.max.y - 1.0 * s),
            );
            painter.rect_filled(
                bar,
                1.5 * s,
                Color32::BLACK.gamma_multiply(0.55 * alpha),
            );
            let mut fill = bar;
            fill.max.x = bar.min.x + bar.width() * p.clamp(0.0, 1.0);
            painter.rect_filled(
                fill,
                1.5 * s,
                crate::song_tint(ctx).unwrap_or(Color32::from_rgb(0x5A, 0x9F, 0xF0)).gamma_multiply(0.95 * alpha),
            );
        }
    }
}

// ------------------------------------------------------------------
// Grid geometry — CardGridLayoutHelper + CardGridHorizontalLayout.
// ------------------------------------------------------------------
/// Fade the tile itself so the selected game's backdrop stays visible underneath.
/// Only the covers touching a fade need a subdivided texture mesh.
#[derive(Clone, Copy)]
struct GridFade {
    horizontal: bool,
    start: f32,
    end: f32,
    leading: f32,
    trailing: f32,
}

impl GridFade {
    fn depth(view: Rect, geo: &GridGeo) -> f32 {
        let (extent, card, fraction) = if geo.horizontal {
            (view.width(), geo.card_w, 0.10)
        } else {
            (view.height(), geo.card_h, 0.14)
        };
        (0.44 * card).min(extent * fraction).min(((extent - card) * 0.5).max(0.))
    }

    fn new(view: Rect, geo: &GridGeo, scroll: f32, s: f32) -> Self {
        let depth = Self::depth(view, geo);
        let (start, end, before, after) = if geo.horizontal {
            (view.left(), view.right(), geo.pad_left, geo.pad_left)
        } else {
            (view.top(), view.bottom(), geo.pad_top, GRID_BOTTOM * s)
        };
        // At the scroll limits the fade recedes into the empty grid padding.
        let scroll = scroll.clamp(0., geo.max_scroll);
        Self {
            horizontal: geo.horizontal,
            start,
            end,
            leading: depth.min(before + scroll),
            trailing: depth.min(after + (geo.max_scroll - scroll)),
        }
    }

    fn opacity(self, pos: f32) -> f32 {
        let t = ((pos - self.start) / self.leading.max(1.))
            .min((self.end - pos) / self.trailing.max(1.)).clamp(0., 1.);
        t * t * (3. - 2. * t)
    }

    fn coverage(self, card: Rect) -> f32 {
        let span = if self.horizontal { card.x_range() } else { card.y_range() };
        self.opacity(span.min).min(self.opacity(span.max))
    }

    fn cover(self, card: Rect, radius: f32, id: egui::TextureId, uv: Rect, alpha: f32) -> Mesh {
        // Vertical strips follow both rounded caps. Sample the gradient in
        // screen space while the UVs stay attached to the full moving tile.
        let mut mesh = Mesh::with_texture(id);
        let mut strip = |x: f32, inset: f32| {
            let i = mesh.vertices.len() as u32;
            let color = Color32::WHITE.gamma_multiply(alpha * self.opacity(x));
            for y in [card.top() + inset, card.bottom() - inset] {
                let pos = Pos2::new(x, y);
                let uv = uv.min + uv.size() * ((pos - card.min) / card.size());
                mesh.vertices.push(Vertex { pos, uv, color });
            }
            if i > 0 {
                mesh.indices.extend_from_slice(&[i-2, i-1, i, i, i-1, i+1]);
            }
        };
        for i in 0..=8 {
            let (sin, cos) = (i as f32 * std::f32::consts::FRAC_PI_2 / 8.).sin_cos();
            strip(card.left() + radius * (1. - cos), radius * (1. - sin));
        }
        for i in 1..32 {
            strip(card.left() + radius + (card.width() - 2. * radius) * i as f32 / 32., 0.);
        }
        for i in 0..=8 {
            let (sin, cos) = (i as f32 * std::f32::consts::FRAC_PI_2 / 8.).sin_cos();
            strip(card.right() - radius * (1. - sin), radius * (1. - cos));
        }
        mesh
    }
}

#[derive(Clone)]
struct GridGeo {
    card_w: f32,
    card_h: f32,
    spacing: f32,
    pad_left: f32,
    pad_top: f32,
    columns: usize,
    column_rows: Option<usize>,
    horizontal: bool,
    max_scroll: f32,
    /// Viewport top-left the card offsets are relative to.
    origin: Pos2,
}

impl GridGeo {
    fn list(rect: Rect, n: usize, s: f32) -> Self {
        let pad = rect.width() * 0.035;
        Self {
            card_w: (rect.width() - pad * 2.).max(1.),
            card_h: 57. * s,
            spacing: 4. * s,
            pad_left: pad,
            pad_top: 44. * s,
            columns: 1,
            column_rows: None,
            horizontal: false,
            max_scroll: ((n as f32 * 61. + 60.) * s - rect.height()).max(0.),
            origin: rect.min,
        }
    }
    /// Vertical card grid. Card Size is a fixed px base — the slider
    /// scales cards smoothly; columns only drop when a card no longer
    /// fits, so sizes never jump (the content block centers in the
    /// free width).
    fn vertical(rect: Rect, count: usize, cfg: &settings::Carousel, s: f32, games: bool) -> Self {
        let spacing = cfg.card_spacing.max(4.0) * s;
        let reserve = if games { 0. } else { SCROLLBAR_RESERVE * s };
        let avail_w = (rect.width() - GRID_PAD_X * 2.0 * s - reserve).max(80.0);
        let mut card_w = (cfg.card_size * s).min(avail_w);
        if games {
            // Keep at least one complete cover and its caption visible in short windows.
            let room = (rect.height() - (GRID_TOP + GRID_BOTTOM) * s).max(80.);
            card_w = card_w.min(room / CARD_RATIO);
        }
        let card_h = card_w * CARD_RATIO;
        let columns = (((avail_w + spacing) / (card_w + spacing)) as usize).max(1);
        let content_w = columns as f32 * card_w + (columns.saturating_sub(1)) as f32 * spacing;
        let pad_left = GRID_PAD_X * s + (avail_w - content_w).max(0.0) * 0.5;
        let rows = count.div_ceil(columns);
        let content_h = GRID_TOP * s
            + rows as f32 * card_h
            + (rows.saturating_sub(1)) as f32 * spacing
            + GRID_BOTTOM * s;
        Self {
            card_w,
            card_h,
            spacing,
            pad_left,
            pad_top: GRID_TOP * s + if games { (rect.height() - content_h).max(0.) * 0.5 } else { 0. },
            columns,
            column_rows: None,
            horizontal: false,
            max_scroll: (content_h - rect.height()).max(0.0),
            origin: rect.min,
        }
    }

    /// Horizontal card grid — same fixed-size model, rows collapse
    /// only when a card no longer fits vertically. `min_rows` floors
    /// the count (compact transport wants ≥2 visible): when it
    /// exceeds what the configured size fits, cards shrink so the
    /// rows are actually visible.
    fn horizontal(
        rect: Rect,
        count: usize,
        cfg: &settings::Carousel,
        s: f32,
        min_rows: usize,
        indexed: bool,
    ) -> Self {
        let spacing = cfg.card_spacing.max(4.0) * s;
        let avail_h = (rect.height() - GRID_TOP * s - GRID_BOTTOM * s - SB_ZONE * s).max(120.0);
        let mut card_h = (cfg.card_size * CARD_RATIO * s).min(avail_h);
        let fit = ((avail_h + spacing) / (card_h + spacing)) as usize;
        let rows = fit.clamp(min_rows.clamp(1, count.max(1)), count.max(1));
        if rows > fit {
            card_h = ((avail_h - rows.saturating_sub(1) as f32 * spacing) / rows as f32)
                .max(24.0 * s);
        }
        let card_w = card_h / CARD_RATIO;
        let content_h = rows as f32 * card_h + (rows.saturating_sub(1)) as f32 * spacing;
        let pad_top = GRID_TOP * s + (avail_h - content_h).max(0.0) * 0.5;
        let columns = count.max(1).div_ceil(rows);
        let content_w = H_PAD_X * 2.0 * s
            + columns as f32 * card_w
            + (columns.saturating_sub(1)) as f32 * spacing;
        Self {
            card_w,
            card_h,
            spacing,
            pad_left: H_PAD_X * s,
            pad_top,
            columns,
            column_rows: indexed.then_some(rows),
            horizontal: true,
            max_scroll: (content_w - rect.width()).max(0.0),
            origin: rect.min,
        }
    }

    /// Overlay scrollbar geometry for this grid — a thin track on the
    /// far edge (right for vertical, bottom for horizontal) with a
    /// generous hit zone. `None` when the content fits.
    fn scrollbar(&self, rect: Rect, scroll: f32, s: f32) -> Option<SbGeo> {
        if self.max_scroll <= 0.5 {
            return None;
        }
        let (track, horizontal) = if self.horizontal {
            (
                Rect::from_min_max(
                    Pos2::new(
                        rect.min.x + H_PAD_X * s,
                        rect.max.y - SB_W_H * s - SB_INSET_H * s,
                    ),
                    Pos2::new(rect.max.x - H_PAD_X * s, rect.max.y - SB_INSET_H * s),
                ),
                true,
            )
        } else {
            (
                Rect::from_min_max(
                    Pos2::new(
                        rect.max.x - SB_W_V * s - SB_INSET_V * s,
                        rect.min.y + GRID_TOP * s,
                    ),
                    Pos2::new(rect.max.x - SB_INSET_V * s, rect.max.y - GRID_BOTTOM * s),
                ),
                false,
            )
        };
        let view = if horizontal {
            rect.width()
        } else {
            rect.height()
        };
        let frac = (scroll / self.max_scroll).clamp(0.0, 1.0);
        let view_frac = (view / (view + self.max_scroll)).min(1.0);
        let (thumb_len, travel) = if horizontal {
            ((track.width() * view_frac).max(24.0 * s), track.width())
        } else {
            ((track.height() * view_frac).max(24.0 * s), track.height())
        };
        let thumb_len = thumb_len.min(travel);
        let thumb = if horizontal {
            Rect::from_min_size(
                Pos2::new(track.min.x + (travel - thumb_len) * frac, track.min.y),
                Vec2::new(thumb_len, track.height()),
            )
        } else {
            Rect::from_min_size(
                Pos2::new(track.min.x, track.min.y + (travel - thumb_len) * frac),
                Vec2::new(track.width(), thumb_len),
            )
        };
        let hit = track.expand(6.0 * s);
        Some(SbGeo {
            track,
            thumb,
            hit,
            horizontal,
            max_scroll: self.max_scroll,
        })
    }

    /// Card rect for visible item `vi`, with the scroll offset applied.
    /// Grid offsets are absolute — callers add the viewport origin.
    fn card_rect(&self, vi: usize, scroll: f32) -> Option<Rect> {
        if self.columns == 0 {
            return None;
        }
        // In the game browser, successive indices always move forward
        // along the scroll axis, even across a row or column boundary.
        let (col, row_) = match self.column_rows {
            Some(rows) => (vi / rows, vi % rows),
            None => (vi % self.columns, vi / self.columns),
        };
        let (x, y) = if self.horizontal {
            (
                self.pad_left + col as f32 * (self.card_w + self.spacing) - scroll,
                self.pad_top + row_ as f32 * (self.card_h + self.spacing),
            )
        } else {
            (
                self.pad_left + col as f32 * (self.card_w + self.spacing),
                self.pad_top + row_ as f32 * (self.card_h + self.spacing) - scroll,
            )
        };
        Some(Rect::from_min_size(
            Pos2::new(self.origin.x + x, self.origin.y + y),
            Vec2::new(self.card_w, self.card_h),
        ))
    }
}

/// Grid scrollbar geometry (see `GridGeo::scrollbar`).
#[derive(Clone, Copy)]
struct SbGeo {
    track: Rect,
    thumb: Rect,
    /// Generous grab zone around the thin visual track.
    hit: Rect,
    horizontal: bool,
    max_scroll: f32,
}

/// Busy spinner over an item while its stream resolves/buffers —
/// macOS style: twelve radial spokes, the fade trailing the head
/// clockwise; `phase` is the rotation accumulator in radians. The
/// head is CONTINUOUS (not floored to spoke steps) so the wheel
/// rotates smoothly instead of ticking ~10 times a second.
pub(crate) fn spinner(painter: &egui::Painter, c: Pos2, r: f32, phase: f32, alpha: f32, s: f32) {
    const N: usize = 12;
    let r = r.max(8.0 * s);
    // Faint disc so spokes read over busy covers.
    painter.circle_filled(
        c,
        r * 1.5,
        Color32::from_black_alpha((90.0 * alpha).min(255.0) as u8),
    );
    let w = (r * 0.20).max(1.6 * s);
    let head = phase / (std::f32::consts::TAU / N as f32);
    for i in 0..N {
        // Spoke age behind the head — the continuous trailing fade.
        let age = (head - i as f32).rem_euclid(N as f32) / N as f32;
        // Soft-ease the tail so the fade eases out instead of
        // cutting linearly to the dimmest spoke.
        let k = (1.0 - age).powf(1.4);
        let a = std::f32::consts::TAU * i as f32 / N as f32;
        let (dx, dy) = (a.cos(), a.sin());
        painter.line_segment(
            [
                Pos2::new(c.x + r * 0.45 * dx, c.y + r * 0.45 * dy),
                Pos2::new(c.x + r * dx, c.y + r * dy),
            ],
            Stroke::new(w, Color32::WHITE.gamma_multiply((0.12 + 0.88 * k) * alpha)),
        );
    }
}

/// Ease-out cubic — the mode crossfade eases into its final alpha.
fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// Point lerp — drag cards ease along the line between slots.
fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) * 0.5
    }
}

/// A diagonal jump past the neighboring slots — a row wrap. Straight
/// moves (along one row or one column, any length) read as a clean
/// slide and keep gliding; only these cross the grid "flying".
fn is_far_move(from: Rect, to: Rect, card: Vec2, spacing: f32) -> bool {
    let d = to.center() - from.center();
    if d.x.abs() < 1.0 || d.y.abs() < 1.0 {
        return false;
    }
    let pitch = (card + Vec2::splat(spacing)).length();
    d.length() > pitch * 1.5
}

fn scale_rect(r: Rect, k: f32) -> Rect {
    Rect::from_center_size(r.center(), r.size() * k)
}

fn lerp_rect(a: Rect, b: Rect, t: f32) -> Rect {
    Rect::from_min_max(lerp_pos(a.min, b.min, t), lerp_pos(a.max, b.max, t))
}

fn lerp_pos(a: Pos2, b: Pos2, t: f32) -> Pos2 {
    a + (b - a) * t
}

/// Convex-quad point test (TL TR BR BL order).
fn point_in_quad(p: Pos2, q: [Pos2; 4]) -> bool {
    let mut sign = 0.0f32;
    for i in 0..4 {
        let a = q[i];
        let b = q[(i + 1) % 4];
        let cross = (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
        if cross.abs() < 1e-6 {
            continue;
        }
        if sign == 0.0 {
            sign = cross.signum();
        } else if cross.signum() != sign {
            return false;
        }
    }
    true
}

/// Capsule outline with a top→bottom color gradient (the pill fill):
/// the outline is triangulated as a fan and each vertex is colored by
/// its y position, which yields the vertical gradient for free.
fn capsule_mesh(rect: Rect, r: f32, top: Color32, bot: Color32) -> Mesh {
    let mut mesh = Mesh::default();
    let steps = 8usize;
    let cy = rect.center().y;
    let x0 = rect.min.x + r;
    let x1 = rect.max.x - r;
    let h = rect.height().max(1.0);
    let col_at = |y: f32| {
        let t = ((y - rect.min.y) / h).clamp(0.0, 1.0);
        let (t1, b1) = (1.0 - t, t);
        Color32::from_rgba_unmultiplied(
            (top.r() as f32 * t1 + bot.r() as f32 * b1) as u8,
            (top.g() as f32 * t1 + bot.g() as f32 * b1) as u8,
            (top.b() as f32 * t1 + bot.b() as f32 * b1) as u8,
            (top.a() as f32 * t1 + bot.a() as f32 * b1) as u8,
        )
    };
    // Ring: (x0,top) → left arc down → (x1,bottom) → right arc up.
    let mut ring = vec![Pos2::new(x0, rect.min.y)];
    for i in 1..steps {
        let a = -std::f32::consts::FRAC_PI_2 - (i as f32 / steps as f32) * std::f32::consts::PI;
        ring.push(Pos2::new(x0 + a.cos() * r, cy + a.sin() * r));
    }
    ring.push(Pos2::new(x0, rect.max.y));
    ring.push(Pos2::new(x1, rect.max.y));
    for i in 1..steps {
        let a = std::f32::consts::FRAC_PI_2 - (i as f32 / steps as f32) * std::f32::consts::PI;
        ring.push(Pos2::new(x1 + a.cos() * r, cy + a.sin() * r));
    }
    ring.push(Pos2::new(x1, rect.min.y));
    for p in &ring {
        mesh.vertices.push(Vertex {
            pos: *p,
            uv: Pos2::ZERO,
            color: col_at(p.y),
        });
    }
    // Fan from vertex 0 — the capsule is convex.
    for i in 1..(ring.len() - 1) {
        mesh.indices.extend_from_slice(&[0, i as u32, i as u32 + 1]);
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_preview_tracks_edits_without_moving_the_library() {
        let ctx = egui::Context::default();
        let mut c = Carousel::new();
        c.current = 12.5;
        let tex = AlbumRow::new().placeholder_tex(&ctx);
        let sample = Rect::from_min_size(Pos2::new(16., 16.), Vec2::new(412., 150.));
        let render = |cfg: &settings::Carousel| {
            let mut frame = ctx.run_ui(Default::default(), |ui| {
                c.settings_preview(ui.painter(), sample, std::slice::from_ref(&tex), cfg, 1., 1.);
            });
            frame.textures_delta.clear();
            frame.shapes.iter().filter_map(|s| match &s.shape {
                Shape::Mesh(m) if m.texture_id == tex.id() => {
                    assert!(sample.contains_rect(s.clip_rect));
                    Some(s.shape.visual_bounding_rect())
                }
                _ => None,
            }).collect::<Vec<_>>()
        };
        let mut cfg = settings::Carousel::default();
        let covers = render(&cfg);
        assert_eq!(covers.len(), 18); // nine covers with reflections
        let center = covers.last().unwrap();
        assert!(sample.contains_rect(*center));
        cfg.scale *= 0.75;
        let resized = render(&cfg);
        assert!(resized.last().unwrap().width() < center.width());
        cfg.spacing *= 0.5;
        assert_ne!(render(&cfg)[1], resized[1]);
        for mode in 1..=3 {
            cfg.layout_mode = mode;
            assert!(render(&cfg).iter().any(|tile| sample.intersects(*tile)));
        }
        assert_eq!(c.current, 12.5);
    }

    #[test]
    fn playing_labels_survive_a_late_result_and_same_path_in_another_album() {
        let mut c = Carousel::new();
        let item = Path::new("music/filename.mp3");
        let files = [item.display().to_string()];
        let first = Album::virtual_album("apl://one", "One".into(), &[]);
        let second = Album::virtual_album("apl://two", "Two".into(), &[]);
        c.open(&first, &[], &files);
        c.remember_playing(item);
        let (tx, rx) = std::sync::mpsc::channel();
        c.playing.as_mut().unwrap().lookup = Some(rx);
        c.open(&second, &[], &files);
        assert!(c.poll_playing_labels(Some(item)));
        let info = |album: &str| TrackInfo {
            title: "Song".into(), artist: "Artist".into(), album: album.into(),
            number: Some(3), duration: Some(123.), cover_url: None,
        };
        tx.send(vec![info("One")]).unwrap();
        assert!(!c.poll_playing_labels(Some(item)));
        c.apply_info(item, &info("Two"));
        assert_eq!(c.display_for(item), ("03. Song".into(), "Artist".into(), "One".into()));
        c.remember_playing(item);
        c.close();
        assert_eq!(c.display_for(item).2, "Two");
        assert!(!c.poll_playing_labels(None));
        assert!(c.playing.is_none());
    }

    #[test]
    fn side_covers_have_only_untinted_art_even_when_playing() {
        let ctx = egui::Context::default();
        let mut c = Carousel::new();
        c.audio_view = true;
        let tex = ctx.load_texture("art", egui::ColorImage::filled([8, 8], Color32::WHITE),
            egui::TextureOptions::LINEAR);
        for playing in [false, true] {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                crate::set_song_tint(&ctx, Some(Color32::GREEN));
                c.paint_cover_face(ui.painter(), 0., 0., 0.4, 1., Pos2::new(200., 200.),
                    120., 120., &tex, 1., 0., playing, false, 1.);
            });
            out.textures_delta.clear();
            assert_eq!(out.shapes.len(), 1);
            let Shape::Mesh(m) = &out.shapes[0].shape else { panic!("expected cover art") };
            assert_eq!(m.texture_id, tex.id());
            assert!(m.vertices.iter().all(|v| v.color == Color32::WHITE));
        }
    }

    #[test]
    fn slide_opens_progressively_without_a_fast_middle_frame() {
        let goal = Vec2::new(1., 540.);
        for hz in [30, 60, 120, 240] {
            let dt = 1. / hz as f32;
            let mut slide = CoverSlide::default();
            let mut peak = 0.0_f32;
            let mut at_100 = 0.;
            let mut at_300 = 0.;
            for tick in 1..=hz / 2 {
                let prev = slide.travel.y;
                slide.approach(goal, dt);
                let speed = (slide.travel.y - prev) / (dt * goal.y);
                assert!(speed >= 0.);
                peak = peak.max(speed);
                if tick == hz / 10 { at_100 = slide.travel.y / goal.y; }
                if tick == hz * 3 / 10 { at_300 = slide.travel.y / goal.y; }
            }
            eprintln!("{hz} Hz: at 100ms {at_100:.3}, at 300ms {at_300:.3}, peak {peak:.2}/s");
            assert!((0.2..0.35).contains(&at_100), "too abrupt at 100ms");
            assert!((0.85..0.95).contains(&at_300), "ease out toward the open gap");
            assert!(peak < 5.25);
            assert!((goal - slide.travel).length() < 4.);
        }
    }

    #[test]
    fn slide_preserves_velocity_on_reversal_and_settles_at_different_refresh_rates() {
        let goal = Vec2::new(-1., -540.);
        let mut previous = None::<Vec2>;
        for hz in [30, 60, 120, 240] {
            let dt = 1. / hz as f32;
            let mut slide = CoverSlide::default();
            for _ in 0..hz / 10 { slide.approach(goal, dt); }
            if let Some(other) = previous {
                assert!((slide.travel - other).length() < 0.01);
            }
            previous = Some(slide.travel);
            let before = slide.travel;
            slide.approach(Vec2::ZERO, 0.001);
            assert!(slide.travel.y < before.y, "reversal snapped the cover back");
            for _ in 0..hz / 2 {
                slide.approach(Vec2::ZERO, dt);
                assert!(slide.travel.y <= 0.);
            }
            assert!(slide.travel.length() < 3., "must settle to within 3 points by 500 ms");
            for _ in 0..hz / 2 { slide.approach(Vec2::ZERO, dt); }
            assert!(slide.travel.length() < 0.01);
        }
    }

    #[test]
    fn fast_scrolling_only_kicks_in_near_the_outer_edge() {
        let area = Rect::from_min_size(Pos2::new(30., 0.), Vec2::new(1200., 800.));
        for scale in [1., 2.] {
            let zone = DRAG_EDGE_ZONE * scale;
            let speed = |fraction: f32| carousel_edge_speed(area.right() - fraction * zone, area, zone, 100);
            assert_eq!(speed(1.), 0.);
            assert_eq!(speed(0.5), 2.25);
            assert!(speed(0.25) > speed(0.5) && speed(0.25) < speed(0.));
            assert_eq!(speed(0.), 24.);
            assert_eq!(carousel_edge_speed(area.left(), area, zone, 1000), -24.);
            assert_eq!(carousel_edge_speed(area.left(), area, zone, 25), -12.);
        }
    }

    #[test]
    fn dragging_to_either_edge_can_cross_a_large_album_and_drop_at_the_end() {
        let ctx = egui::Context::default();
        let mut row = AlbumRow::new();
        let cfg = settings::Carousel { vertical_offset: 0., ..Default::default() };
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1440., 800.));
        let grab = rect.center();
        for (start, end, x) in [(99, 0, rect.left() + 2.), (0, 99, rect.right() - 2.)] {
            let mut c = Carousel::new();
            for i in 0..100 {
                c.items.push(Carousel::rom_item(format!("{i}.mp3").into(), &|_| None, &None, "Album"));
            }
            let visible = c.visible("");
            c.current = start as f32;
            c.target = c.current;
            let now = Instant::now();
            c.press = Some(Press {
                start: grab, last: grab, last_move: now, at: now - std::time::Duration::from_secs(1),
                anchor: c.current, vel: 0., moved: false, item: Some(start),
            });
            let mut frame = |c: &mut Carousel, pointer, down: Option<bool>, dt| {
                let mut events = vec![egui::Event::PointerMoved(pointer)];
                if let Some(pressed) = down {
                    events.push(egui::Event::PointerButton {
                        pos: pointer, button: egui::PointerButton::Primary, pressed,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                ctx.run_ui(egui::RawInput {
                    screen_rect: Some(rect), events, ..Default::default()
                }, |_| {
                    c.update_item_drag(&ctx, rect, &visible, &mut row, None, Mode::Carousel, &cfg,
                        dt, true, true, 1.);
                }).textures_delta.clear();
            };
            frame(&mut c, grab, Some(true), 0.016);
            let edge = Pos2::new(x, grab.y);
            for _ in 0..20 { frame(&mut c, edge, None, 0.05); }
            let travel = (c.current - start as f32).abs();
            eprintln!("Edge {start} to {end}: {travel:.2} slots in the first second");
            assert!((21.5..23.).contains(&travel));
            for _ in 0..66 { frame(&mut c, edge, None, 0.05); }
            assert_eq!(c.current, end as f32);
            assert_eq!(c.item_drag.as_ref().unwrap().drop_target, end);
            frame(&mut c, edge, Some(false), 0.016);
            frame(&mut c, edge, None, ITEM_COMMIT_SECS);
            assert_eq!(c.items[end].path, PathBuf::from(format!("{start}.mp3")));
        }
    }

    #[test]
    fn reorder_preview_clears_the_held_cover_and_tracks_the_scrolled_row() {
        let ctx = egui::Context::default();
        let mut row = AlbumRow::new();
        let mut c = Carousel::new();
        c.audio_view = true;
        let cfg = settings::Carousel { vertical_offset: 0., use_full_cover_size: false, ..Default::default() };
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1440., 800.));
        let grab = rect.center();
        for i in 0..100 {
            c.items.push(Carousel::rom_item(format!("{i}.mp3").into(), &|_| None, &None, "Album"));
        }
        let visible = c.visible("");
        let now = Instant::now();
        c.press = Some(Press {
            start: grab, last: grab, last_move: now, at: now - std::time::Duration::from_secs(1),
            anchor: 0., vel: 0., moved: false, item: Some(0),
        });
        let mut indicators = 0;
        let mut frame = |c: &mut Carousel, pointer, down: Option<bool>, dt| {
            let mut events = vec![egui::Event::PointerMoved(pointer)];
            if let Some(pressed) = down {
                events.push(egui::Event::PointerButton {
                    pos: pointer, button: egui::PointerButton::Primary, pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut out = ctx.run_ui(egui::RawInput {
                screen_rect: Some(rect), events, ..Default::default()
            }, |ui| {
                c.update_item_drag(&ctx, rect, &visible, &mut row, None, Mode::Carousel, &cfg,
                    dt, true, true, 1.);
                c.paint_carousel(ui, rect, rect, &visible, &mut row, None, None, &cfg, 1., 1.);
            });
            out.textures_delta.clear();
            indicators += out.shapes.iter().filter(|s| match &s.shape {
                Shape::LineSegment { points: [a, b], .. } => a.x == b.x && (a.y - b.y).abs() > 100.,
                Shape::Path(p) => p.closed && p.points.len() == 3,
                _ => false,
            }).count();
            out.shapes.iter().filter_map(|s| match &s.shape {
                Shape::Mesh(m) if m.vertices.len() > 4 && m.texture_id != egui::TextureId::default()
                    && m.vertices.iter().all(|v| v.color.a() > 0) => Some(m.calc_bounds()),
                _ => None,
            }).collect::<Vec<_>>()
        };
        frame(&mut c, grab, Some(true), 0.016);
        let side = grab + Vec2::new(336., 0.);
        // A fast move across a slot boundary must not move its neighbor
        // a third of the entire distance in the first 16 ms.
        let before = frame(&mut c, grab, None, 0.016);
        let first = frame(&mut c, side, None, 0.016);
        let nearest = |faces: &[Rect]| faces[faces.len() - 2].center().x;
        let first_step = (nearest(&first) - nearest(&before)).abs();
        eprintln!("Carousel first step: {first_step:.2} points at 16 ms");
        let mut last = nearest(&first);
        let mut peak = first_step;
        for _ in 0..28 {
            let x = nearest(&frame(&mut c, side, None, 0.016));
            peak = peak.max((last - x).abs());
            last = x;
        }
        eprintln!("Carousel peak step: {peak:.2} points at 16 ms");
        assert!(first_step < 10., "neighbor jumped {first_step} points on the first frame");
        assert!(peak < 62., "neighbor jumped {peak} points during the slide");
        let cards = frame(&mut c, side, None, 0.016);
        assert_eq!(c.item_drag.as_ref().unwrap().drop_target, 1);
        assert!(cards.len() >= 3, "{cards:?}");
        let (held, others) = cards.split_last().unwrap();
        assert!(others.iter().all(|r| r.right() < held.left() - 6. || r.left() > held.right() + 6.),
            "held {held:?} overlaps shelf {others:?}");
        // A slight wobble near the midpoint must not alternate sides.
        for dx in [163., 166., 167., 165.] {
            frame(&mut c, grab + Vec2::X * dx, None, 0.016);
            assert_eq!(c.item_drag.as_ref().unwrap().drop_target, 1);
        }
        // Reverse across the original slot, then cross the entire shelf.
        frame(&mut c, grab, None, 0.016);
        assert_eq!(c.item_drag.as_ref().unwrap().drop_target, 0);
        let edge = Pos2::new(rect.right(), grab.y);
        for tick in 0..8 {
            frame(&mut c, edge, None, 0.05);
            if tick == 0 { assert!(c.current < 0.4, "edge scroll jumped {} slots", c.current); }
            let d = c.item_drag.as_ref().unwrap();
            let x = |v: usize| {
                let (tx, tz, _, _) = c.item_transform(v as f32, 480., 400., 480., &cfg, 1.);
                grab.x + tx * PROJECTION_DIST / (PROJECTION_DIST - tz)
            };
            let nearest = (0..100).min_by(|&a, &b| (x(a)-edge.x).abs().total_cmp(&(x(b)-edge.x).abs())).unwrap();
            assert!((x(d.drop_target)-edge.x).abs() <= (x(nearest)-edge.x).abs() + 10.);
        }
        // A last move and the release can arrive together.
        let expected = c.current.round() as usize;
        frame(&mut c, grab, Some(false), 0.016);
        assert_eq!(c.item_drag.as_ref().unwrap().drop_target, expected);
        frame(&mut c, grab, None, ITEM_COMMIT_SECS);
        assert_eq!(c.sel, expected);
        assert_eq!(indicators, 0, "the gap alone indicates the destination");
    }

    #[test]
    fn playing_cover_keeps_rounded_rim_and_grab_point_during_lift() {
        let ctx = egui::Context::default();
        let mut row = AlbumRow::new();
        let mut c = Carousel::new();
        c.audio_view = true;
        c.pop = 1.;
        c.current = 0.35;
        c.items.push(Carousel::rom_item("song.mp3".into(), &|_| None, &None, "Album"));
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 800.));
        let cfg = settings::Carousel::default();
        let grab = Pos2::new(455., 290.);
        let now = Instant::now();
        c.press = Some(Press {
            start: grab, last: grab, last_move: now, at: now - std::time::Duration::from_secs(1),
            anchor: 0., vel: 0., moved: false, item: Some(0),
        });
        let mut frame = |pointer, first| {
            let mut events = vec![egui::Event::PointerMoved(pointer)];
            if first {
                events.push(egui::Event::PointerButton {
                    pos: pointer, button: egui::PointerButton::Primary, pressed: true,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut out = ctx.run_ui(egui::RawInput {
                screen_rect: Some(rect), events, ..Default::default()
            }, |ui| {
                if !first {
                    c.update_item_drag(&ctx, rect, &[0], &mut row, None, Mode::Carousel, &cfg,
                        0.016, true, true, 1.);
                }
                c.paint_carousel(ui, rect, rect, &[0], &mut row, Some(0), None, &cfg, 1., 1.);
            });
            out.textures_delta.clear();
            let rings: Vec<_> = out.shapes.iter().filter_map(|s| match &s.shape {
                Shape::Path(p) if p.closed => Some(&p.points),
                _ => None,
            }).collect();
            // The halo, rim and two playback strokes all trace the glass edge.
            let edge = rings.last().unwrap();
            assert!(edge.len() > 4);
            assert!(rings.iter().filter(|p| *p == edge).count() >= 6);
            let reflection = out.shapes.iter().find_map(|s| match &s.shape {
                Shape::Mesh(m) if m.vertices.len() == edge.len()
                    && m.vertices[0].color.a() == 0 => Some(m.vertices[1].color.a()),
                _ => None,
            }).unwrap_or(0);
            (edge.to_vec(), reflection)
        };
        let (original, initial) = frame(grab, true);
        assert!(initial > 0);
        let movement = Vec2::new(51., 29.);
        for delta in [Vec2::ZERO, Vec2::ZERO, movement] {
            let (lifted, reflection) = frame(grab + delta, false);
            if delta != Vec2::ZERO {
                assert!(reflection > 0 && reflection < initial);
            }
            for (a, b) in original.iter().zip(lifted) {
                assert!((*a + delta).distance(b) < 0.01);
            }
        }
        for _ in 0..10 { frame(grab + movement, false); }
        assert_eq!(frame(grab + movement, false).1, 0);
    }

    #[test]
    fn escape_cancels_lift_without_reordering_then_passes_to_navigation() {
        let ctx = egui::Context::default();
        let mut row = AlbumRow::new();
        let mut c = Carousel::new();
        c.rom_mode = true;
        for path in ["one.zip", "two.zip"] {
            c.items.push(Carousel::rom_item(path.into(), &|_| None, &None, "Arcade"));
        }
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100., 700.));
        let mut frame = |c: &mut Carousel, pressed| {
            let mut back = false;
            let input = egui::RawInput {
                screen_rect: Some(area),
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape, physical_key: None, pressed,
                    repeat: false, modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                c.ui(ui, area, area, &mut row, None, false, "", &settings::Carousel::default(),
                    Mode::Carousel, 1., true, false, 1.);
                back |= ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            }).textures_delta.clear();
            back
        };
        frame(&mut c, false);
        c.item_drag = Some(ItemDrag {
            covers: Vec::new(), index: 0, indices: vec![0], grab: Vec2::ZERO, center: area.center(),
            drop_target: 1, swap: HashMap::new(), slides: HashMap::new(), edge_speed: 0., glue: 1., lift: 1., commit: None,
        });
        assert!(!frame(&mut c, true));
        assert!(c.item_drag.is_none() && c.cancel.suppress_click());
        frame(&mut c, false);
        assert!(frame(&mut c, true));
        assert_eq!(c.first_path(), Some("one.zip".into()));
        assert!(!c.take_reorder_dirty());
    }

    #[test]
    fn layout_crossfade_keeps_each_view_and_retargets_continuously() {
        let ctx = egui::Context::default();
        let mut c = Carousel::new();
        let mut row = AlbumRow::new();
        let cfg = settings::Carousel::default();
        c.rom_mode = true;
        for i in 0..16 {
            c.items.push(Carousel::rom_item(PathBuf::from(format!("Item{i}.zip")), &|_| None, &None, "Arcade"));
        }
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100., 700.));
        let mut frame = |c: &mut Carousel, mode| {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                c.ui(ui, area, area, &mut row, None, false, "", &cfg, mode, 1., true, false, 1.);
            });
            out.textures_delta.clear();
        };
        let weights = |c: &Carousel| {
            let mut w = [0.; 4];
            for l in &c.layers { w[l.mode as usize] += l.weight(c.mode, c.mode_t); }
            w
        };
        frame(&mut c, Mode::Carousel);
        frame(&mut c, Mode::VerticalGrid);
        for _ in 0..4 { frame(&mut c, Mode::VerticalGrid); }
        let w = weights(&c);
        assert!(w[0] > 0. && w[1] > 0.);
        for mode in [Mode::TextList, Mode::HorizontalGrid, Mode::Carousel, Mode::TextList] {
            let before = weights(&c);
            frame(&mut c, mode);
            assert_eq!(before, weights(&c));
            frame(&mut c, mode);
            assert!((weights(&c).iter().sum::<f32>() - 1.).abs() < 0.001);
        }
        for _ in 0..40 { frame(&mut c, Mode::TextList); }
        assert!(c.layers.is_empty());
        assert_eq!(layout_bounds(area, area, Mode::Carousel, true, 1.).0, area);
        assert_eq!(layout_bounds(area, area, Mode::TextList, true, 1.), (area, area));
    }

    #[test]
    fn game_cards_start_horizontal_and_keep_vertical_width() {
        assert_eq!(settings::Emulation::default().cover_layout_mode, 2);
        assert_eq!([0, 2, 1, 3].map(next_layout), [2, 1, 3, 0]);
        let cfg = settings::Carousel::default();
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920., 800.));
        let g = GridGeo::vertical(area, 16, &cfg, 1., true);
        assert_eq!(g.card_w, cfg.card_size);
        let last = g.card_rect(15, g.max_scroll).unwrap();
        assert!(area.contains_rect(last));
    }

    #[test]
    fn phone_selection_survives_hidden_and_animating_carousel() {
        let mut cards = Carousel::new();
        cards.mode = Mode::Carousel;
        for name in ["First", "Second", "Third"] {
            cards.items.push(Carousel::rom_item(PathBuf::from(name), &|_| None, &None, "Console"));
        }
        let chosen = PathBuf::from("Third");
        cards.reveal(&chosen);
        assert_eq!(cards.focused_path(""), Some(PathBuf::from("First")));
        assert_eq!(cards.remote_focus_path(""), Some(chosen.clone()));
        cards.pending_reveal.take();
        cards.reveal_visible(2);
        cards.preview = Some(0);
        assert_eq!(cards.remote_focus_path(""), Some(chosen));
        cards.reveal_visible(1);
        assert_eq!(cards.remote_focus_path(""), Some(PathBuf::from("Second")));
    }

    #[test]
    fn game_grid_edges_fade_to_the_backdrop_and_reveal_keeps_focus_clear() {
        let mut c = Carousel::new();
        c.rom_mode = true;
        c.mode = Mode::HorizontalGrid;
        let area = Rect::from_min_size(Pos2::new(120., 40.), Vec2::new(1450., 800.));
        let grid = c.horizontal_grid(area, 16, &settings::Carousel::default(), 1., true);
        let start = GridFade::new(area, &grid, 0., 1.);
        let end = GridFade::new(area, &grid, grid.max_scroll, 1.);
        assert_eq!(start.coverage(grid.card_rect(0, 0.).unwrap()), 1.);
        assert_eq!(end.coverage(grid.card_rect(15, grid.max_scroll).unwrap()), 1.);
        assert_eq!(start.opacity(area.right()), 0.);
        assert_eq!(end.opacity(area.left()), 0.);
        assert!((start.opacity(area.right() - start.trailing * 0.5) - 0.5).abs() < 0.001);
        c.nav_geo = Some((grid.clone(), area));
        for i in [8, 15, 6, 0] {
            c.reveal_visible(i);
            let f = GridFade::new(area, &grid, c.grid_target, 1.);
            assert!(f.coverage(grid.card_rect(i, c.grid_target).unwrap()) > 0.999);
        }
    }

    #[test]
    fn vertical_grid_fades_cover_and_caption_layers_only_at_scroll_edges() {
        let view = Rect::from_min_size(Pos2::new(120., 60.), Vec2::new(1800., 900.));
        let grid = GridGeo::vertical(view, 18, &settings::Carousel::default(), 1., true);
        let first = GridFade::new(view, &grid, 0., 1.);
        let last = GridFade::new(view, &grid, grid.max_scroll, 1.);
        assert_eq!(first.coverage(grid.card_rect(0, 0.).unwrap()), 1.);
        assert!(last.coverage(grid.card_rect(17, grid.max_scroll).unwrap()) > 0.999);
        let fade = GridFade::new(view, &grid, grid.max_scroll * 0.5, 1.);
        for edge in [view.top(), view.bottom()] {
            let layer = Rect::from_center_size(Pos2::new(view.center().x, edge), Vec2::splat(340.));
            let mesh = Carousel::card_layer(layer, None, Color32::WHITE, Color32::WHITE, Some(fade));
            assert!(mesh.vertices.iter().any(|v| v.pos.y == edge && v.color.a() == 0));
            assert!(mesh.vertices.iter().any(|v| (1..255).contains(&v.color.a())));
            assert!(mesh.vertices.iter().any(|v| v.color.a() == 255));
        }
    }

    /// Compact transport floors the horizontal grid at 2 rows: when
    /// the configured card size only fits one, cards shrink until
    /// the required rows are actually visible (the compact bar
    /// shaved a card-height off the cover area).
    #[test]
    fn music_grid_uses_two_rows_at_both_heights() {
        let mut c = Carousel::new();
        c.audio_view = true;
        for height in [470., 1400.] {
            let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920., height));
            let g = c.horizontal_grid(area, 25, &settings::Carousel::default(), 1., true);
            assert_eq!(g.column_rows, Some(2));
            assert_eq!(g.columns, 13);
            assert_eq!(g.card_w, g.card_h);
            assert!(g.pad_top + 2. * g.card_h + g.spacing <= height);
        }
    }

    #[test]
    fn horizontal_grid_min_rows_shrinks_cards() {
        let cfg = settings::Carousel::default();
        // avail_h = 700 - (20+28+14) = 638; full card_h = 376*1.36 =
        // 511.36 -> one row fits naturally.
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 700.0));
        let one = GridGeo::horizontal(rect, 6, &cfg, 1.0, 1, false);
        assert_eq!(one.columns, 6);
        let two = GridGeo::horizontal(rect, 6, &cfg, 1.0, 2, false);
        assert_eq!(two.columns, 3);
        assert!(two.card_h < one.card_h);
        assert!(two.card_h * 2.0 + two.spacing <= 638.0 + 1e-4);
        // Plenty of room: the floor changes nothing.
        let tall = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 1200.0));
        let t = GridGeo::horizontal(tall, 6, &cfg, 1.0, 2, false);
        assert!((t.card_h - one.card_h).abs() < 1e-4);
        // A lone item never splits into phantom rows.
        let single = GridGeo::horizontal(rect, 1, &cfg, 1.0, 2, false);
        assert_eq!(single.columns, 1);
    }

    /// Regression: the resize-grip drag used to pop a card into
    /// reorder mode — the window moved under a held pointer and the
    /// re-mapped coords read as a drag gesture. The watch must flag
    /// every frame the screen rect changes (press/drag is dropped and
    /// new presses blocked) and settle when it stops.
    #[test]
    fn resize_watch_flags_screen_changes() {
        let mut w = ResizeWatch::default();
        let a = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let b = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0));
        assert!(!w.update(a)); // first frame: baseline, not a resize
        assert!(!w.update(a)); // stable: no resize
        assert!(w.update(b)); // resize starts
        assert!(w.update(a)); // still dragging — keep blocking
        assert!(!w.update(a)); // settled
    }

    /// Select-on-press semantics: plain press singles, Shift extends
    /// from the anchor, Ctrl toggles — all applied on mouse-down.
    /// Double-clicking a closed disc set only opens it: the second click
    /// lands on disc 1 (now under the pointer) and used to launch it.
    /// Double-clicking a disc of the open set plays it.
    #[test]
    fn double_click_on_a_closed_set_expands_without_playing() {
        let names = ["Galerians (USA) (Disc 1)", "Galerians (USA) (Disc 2)", "Gran Turismo 2 (USA)"];
        let mut c = Carousel::new();
        c.rom_mode = true;
        c.items = names
            .iter()
            .map(|n| Carousel::rom_item(PathBuf::from(format!("{n}.cue")), &|_| None, &None, "PSX"))
            .collect();
        // First click of the double-click: expands.
        assert_eq!(c.click_outcome(0, false, 10.0), Click::Expanded);
        // Second click (reported as the double-click), on disc 1 now.
        assert_eq!(c.click_outcome(0, true, 10.2), Click::Select, "no launch");
        // A real double-click on a disc of the open set plays it.
        assert_eq!(c.click_outcome(1, false, 12.0), Click::Select);
        assert_eq!(c.click_outcome(1, true, 12.2), Click::Play);
        // Ordinary cards play on double-click.
        assert_eq!(c.click_outcome(2, true, 13.0), Click::Play);
    }

    /// Multi-disc games show as one card (lowest disc, title without
    /// the disc tag) until activated; then every disc lists in place,
    /// and moving the selection outside collapses the set again.
    /// Music lists never group.
    #[test]
    fn recent_playlist_keeps_next_order_after_playback() {
        let mut c = Carousel::new();
        for n in 1..=3 {
            c.record_play(crate::shelves::Entry {
                dir: format!("album{n}"), source: format!("Album {n}"),
                path: format!("{n}.mp3").into(), title: n.to_string(),
            });
        }
        c.open_playlist(crate::shelves::Playlist::Recent, |_| None);
        assert!(c.album_key().is_none());
        assert_eq!(c.first_path(), Some("3.mp3".into()));
        let second = c.step_path(std::path::Path::new("3.mp3"), 1, false).unwrap();
        let entry = c.shortcut(&second).unwrap();
        assert_eq!(entry.dir, "album2");
        c.record_play(entry);
        assert_eq!(c.first_path(), Some(second.clone()));
        assert_eq!(c.step_path(&second, 1, false), Some("1.mp3".into()));
        c.toggle_favorite(&second);
        c.open_playlist(crate::shelves::Playlist::Favorites, |_| None);
        assert_eq!(c.first_path(), Some(second.clone()));
        c.toggle_favorite(&second);
        assert!(!c.has_items());
        c.open_playlist(crate::shelves::Playlist::Recent, |_| None);
        assert_eq!(c.items.len(), 3);
    }

    #[test]
    fn multi_disc_games_group_expand_and_collapse() {
        let names = [
            "Final Fantasy VIII (USA) (Disc 1)",
            "Galerians (USA) (Disc 2)",
            "Galerians (USA) (Disc 1)",
            "Galerians (USA) (Disc 3)",
            "Gran Turismo 2 (USA)",
        ];
        let mut c = Carousel::new();
        c.rom_mode = true;
        c.items = names
            .iter()
            .map(|n| Carousel::rom_item(PathBuf::from(format!("{n}.cue")), &|_| None, &None, "PSX"))
            .collect();
        // FF8 alone (one disc in the list) stays a normal card; the
        // three Galerians collapse onto disc 1 (index 2).
        assert_eq!(c.visible(""), vec![0, 2, 4]);
        let groups = c.disc_groups();
        let (_, title, members) = c.collapsed_group(2, &groups).expect("collapsed");
        assert_eq!(title, "Galerians (USA)");
        assert_eq!(members, vec![2, 1, 3], "members ordered by disc");
        // Activating the collapsed card expands instead of playing —
        // and queues the grid's expand animation.
        c.sel = 2;
        assert!(c.expand_selected_group());
        assert_eq!(c.group_anim_pending.take().as_deref(), Some("galerians (usa)"));
        assert_eq!(c.visible(""), vec![0, 2, 1, 3, 4]);
        assert!(c.collapsed_group(2, &c.disc_groups()).is_none());
        // Picking another disc keeps it open...
        c.sel = 3;
        c.collapse_if_left("");
        assert_eq!(c.visible("").len(), 5);
        // ...selecting outside the set closes it.
        c.sel = 4;
        c.collapse_if_left("");
        assert_eq!(c.visible(""), vec![0, 2, 4]);
        assert!(c.group_anim_pending.is_some(), "collapse animates too");
        assert!(!c.expand_selected_group(), "Gran Turismo is not a set");
        // Music albums with "Disc" in names never group.
        c.rom_mode = false;
        assert_eq!(c.visible(""), vec![0, 1, 2, 3, 4]);
    }

    /// Reordering works on cards as SHOWN: with a collapsed disc set
    /// in the list, visible positions are not item indices — the drag
    /// used to lift/draw/move `items[position]`, i.e. the wrong game.
    #[test]
    fn reorder_with_collapsed_set_moves_the_right_cards() {
        let names = [
            "Final Fantasy VIII (Disc 1)",
            "Galerians (Disc 2)",
            "Galerians (Disc 1)",
            "Galerians (Disc 3)",
            "Gran Turismo 2",
        ];
        let mk = || {
            let mut c = Carousel::new();
            c.rom_mode = true;
            c.items = names
                .iter()
                .map(|n| Carousel::rom_item(PathBuf::from(format!("{n}.cue")), &|_| None, &None, "PSX"))
                .collect();
            c
        };
        let titles = |c: &Carousel| c.items.iter().map(|i| i.title.clone()).collect::<Vec<_>>();
        // Shown: FF8, Galerians (set), GT2. Drag GT2 (position 2) first.
        let mut c = mk();
        c.reorder_visible(&[2], 0, 0);
        assert_eq!(
            titles(&c),
            [
                "Gran Turismo 2",
                "Final Fantasy VIII (Disc 1)",
                "Galerians (Disc 1)",
                "Galerians (Disc 2)",
                "Galerians (Disc 3)",
            ]
        );
        assert_eq!(c.items[c.sel].title, "Gran Turismo 2", "selection follows");
        // Dragging the set card moves every disc, kept together.
        let mut c = mk();
        c.reorder_visible(&[1], 0, 2);
        assert_eq!(
            titles(&c),
            [
                "Final Fantasy VIII (Disc 1)",
                "Gran Turismo 2",
                "Galerians (Disc 1)",
                "Galerians (Disc 2)",
                "Galerians (Disc 3)",
            ]
        );
        assert_eq!(c.visible("").len(), 3, "still one card for the set");
        // Shift+Right on FF8 steps over the set as ONE card.
        let mut c = mk();
        c.sel = 0;
        c.sel_set = BTreeSet::from([0]);
        c.move_selection("", 1, 0);
        let shown: Vec<String> = c.visible("").iter().map(|&i| c.items[i].title.clone()).collect();
        assert_eq!(shown, ["Galerians (Disc 1)", "Final Fantasy VIII (Disc 1)", "Gran Turismo 2"]);
    }

    /// Row wraps (diagonal jumps) cross-fade; straight slides and steps
    /// to neighboring slots keep the glide.
    #[test]
    fn row_wrap_moves_are_far_neighbor_steps_are_not() {
        let card = Vec2::new(300.0, 400.0);
        let sp = 20.0;
        let at = |col: f32, row: f32| {
            Rect::from_min_size(Pos2::new(col * 320.0, row * 420.0), card)
        };
        assert!(!is_far_move(at(3.0, 0.0), at(4.0, 0.0), card, sp), "one slot right");
        assert!(!is_far_move(at(3.0, 0.0), at(3.0, 1.0), card, sp), "one slot down");
        assert!(!is_far_move(at(3.0, 0.0), at(2.0, 1.0), card, sp), "diagonal neighbor");
        // End of row 1 → start of row 2 (the Mortal Kombat jump).
        assert!(is_far_move(at(6.0, 0.0), at(0.0, 1.0), card, sp));
        // Straight slides never cross-fade, however long (4-disc set).
        assert!(!is_far_move(at(0.0, 0.0), at(3.0, 0.0), card, sp), "three slots along a row");
        assert!(!is_far_move(at(0.0, 0.0), at(0.0, 3.0), card, sp), "down a column");
    }

    /// The expand/collapse glide eases in and out and lands exactly.
    #[test]
    fn group_anim_curve_and_rect_lerp() {
        assert_eq!(ease_in_out_cubic(0.0), 0.0);
        assert_eq!(ease_in_out_cubic(1.0), 1.0);
        assert!((ease_in_out_cubic(0.5) - 0.5).abs() < 1e-6);
        assert!(ease_in_out_cubic(0.1) < 0.1, "starts gently");
        assert!(ease_in_out_cubic(0.9) > 0.9, "settles gently");
        let a = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(10.0, 10.0));
        let b = Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(10.0, 10.0));
        assert_eq!(lerp_rect(a, b, 0.0), a);
        assert_eq!(lerp_rect(a, b, 1.0), b);
        assert_eq!(lerp_rect(a, b, 0.5).min, Pos2::new(50.0, 25.0));
    }

    #[test]
    fn select_vi_covers_plain_shift_ctrl() {
        let mut c = Carousel::new();
        let visible: Vec<usize> = (0..6).collect();
        // Plain press singles.
        c.select_vi(2, egui::Modifiers::NONE, &visible);
        assert_eq!(c.sel, 2);
        assert_eq!(c.sel_set, BTreeSet::from([2]));
        // Shift extends a range from the anchor.
        c.select_vi(4, egui::Modifiers::SHIFT, &visible);
        assert_eq!(c.sel_set, BTreeSet::from([2, 3, 4]));
        // Ctrl toggles one item on/off.
        c.select_vi(0, egui::Modifiers::CTRL, &visible);
        assert!(c.sel_set.contains(&0));
        c.select_vi(0, egui::Modifiers::CTRL, &visible);
        assert!(!c.sel_set.contains(&0));
        assert!(c.sel_touched);
    }

    /// Marquee UX: a new title must be VISIBLE immediately (offset 0),
    /// hold before scrolling, then scroll left and re-enter from the
    /// right edge after a wrap — the previous behavior started the
    /// text off-screen so it slid in late.
    #[test]
    fn marquee_shows_new_title_then_scrolls() {
        use std::time::Duration;
        let mut c = Carousel::new();
        c.marquee_title = true;
        let t0 = Instant::now();
        let (tw, avail, s) = (400.0, 200.0, 1.0);

        // New title: visible in place, not off-screen.
        assert!(c.marquee_step("long title", tw, avail, s, 0.016, t0));
        assert_eq!(c.marquee_off, 0.0);

        // During the 2s hold the offset stays put.
        assert!(c.marquee_step("long title", tw, avail, s, 0.016, t0 + Duration::from_secs(1)));
        assert_eq!(c.marquee_off, 0.0);

        // After the hold it scrolls left.
        assert!(c.marquee_step("long title", tw, avail, s, 0.5, t0 + Duration::from_secs(3)));
        assert!(c.marquee_off < 0.0);

        // Past the tail it wraps to off-screen-right and pauses.
        let mut now = t0 + Duration::from_secs(3);
        for _ in 0..1000 {
            now += Duration::from_millis(16);
            c.marquee_step("long title", tw, avail, s, 0.016, now);
            if c.marquee_off > avail {
                break;
            }
        }
        assert!(c.marquee_off > avail, "never re-entered from the right");
        // During the wrap pause the offset holds.
        let off = c.marquee_off;
        assert!(c.marquee_step("long title", tw, avail, s, 0.016, now + Duration::from_millis(100)));
        assert_eq!(c.marquee_off, off);

        // A fitting title never engages and clears the state.
        assert!(!c.marquee_step("short", 100.0, avail, s, 0.016, now));
        assert!(c.marquee_text.is_empty());
    }

    /// The mini bar marquees regardless of the compact-mode
    /// `marquee_title` flag: an overflowing title engages and yields
    /// the lane offset, a fitting one doesn't, and the flag itself is
    /// left as it was.
    #[test]
    fn mini_marquee_ignores_compact_flag() {
        let mut c = Carousel::new();
        assert!(!c.marquee_title);
        // Overflowing title: active, offset reported, hold starts at 0.
        assert_eq!(c.mini_marquee("long title", 400.0, 200.0, 1.0, 0.016), Some(0.0));
        assert!(!c.marquee_title, "flag must be restored");
        // Fitting title: no marquee.
        assert_eq!(c.mini_marquee("short", 100.0, 200.0, 1.0, 0.016), None);
        // A set flag is preserved too.
        c.marquee_title = true;
        let _ = c.mini_marquee("long title", 400.0, 200.0, 1.0, 0.016);
        assert!(c.marquee_title);
    }

    /// Regression: a video submitted as a playlist/mix link stored the
    /// raw url as its path — which is also the stream-cache key, so the
    /// item built its own cache (the one wedged on itag=18 leftovers)
    /// instead of sharing the canonical video's. `add_url` must store
    /// the cleaned link (Lacrima's GetCleanVideoLink).
    #[test]
    fn add_url_stores_canonical_watch_link() {
        let mut c = Carousel::new();
        let path = c.add_url(
            "https://www.youtube.com/watch?v=PiwDxH2HgIM&list=RDPiwDxH2HgIM&start_radio=1"
        ).unwrap();
        c.apply_info(&path, &TrackInfo {
            title: "Morning Song".into(), artist: "The Artist".into(), album: "Mix".into(),
            number: None, duration: None, cover_url: None,
        });
        assert_eq!(c.display_for(&path).0, "Morning Song");
        assert_eq!(c.visible("morning"), [0]);
        assert_eq!(
            c.items.last().unwrap().path,
            PathBuf::from("https://www.youtube.com/watch?v=PiwDxH2HgIM")
        );
        // A later plain-link add of the same video still dedupes.
        assert!(c.add_url("https://www.youtube.com/watch?v=PiwDxH2HgIM").is_none());
        // Non-YouTube urls pass through untouched.
        assert!(c.add_url("https://example.com/radio.pls").is_some());
        assert_eq!(
            c.items.last().unwrap().path,
            PathBuf::from("https://example.com/radio.pls")
        );
    }

    /// Shift+arrow in the mini playlist commits through `move_items`
    /// with `to` counted in NON-moved positions — album_row's
    /// move_selection semantics: the selection collapses to a
    /// contiguous run whose first element lands at clamp(first+dir).
    #[test]
    fn move_items_keyboard_step_semantics() {
        let mk = |n: usize| {
            let mut c = Carousel::new();
            for i in 0..n {
                c.items.push(Item {
                    path: PathBuf::from(format!("t{i}")),
                    cover: CoverSrc::Web(Vec::new()),
                    fallback: None,
                    title: format!("t{i}"),
                    artist: String::new(),
                    album: String::new(),
                    keywords: String::new(),
                    duration: None,
                    marker: None,
                    progress: None,
                });
            }
            c
        };
        let names = |c: &Carousel| {
            c.items
                .iter()
                .map(|i| i.path.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        // Contiguous block down one step: to = first+1.
        let mut c = mk(5);
        c.move_items(&[1, 2], 2);
        assert_eq!(names(&c), ["t0", "t3", "t1", "t2", "t4"]);
        // Up one step from the top: clamped no-op.
        let mut c = mk(5);
        c.move_items(&[0, 1], 0);
        assert_eq!(names(&c), ["t0", "t1", "t2", "t3", "t4"]);
        // Non-contiguous selection down one: run starts at first+1.
        let mut c = mk(6);
        c.move_items(&[0, 2, 4], 1);
        assert_eq!(names(&c), ["t1", "t0", "t2", "t4", "t3", "t5"]);
        // Non-contiguous selection up one: run starts at first-1.
        let mut c = mk(6);
        c.move_items(&[1, 3], 0);
        assert_eq!(names(&c), ["t1", "t3", "t0", "t2", "t4", "t5"]);
        // Down at the bottom edge: clamp to n-m.
        let mut c = mk(5);
        c.move_items(&[3, 4], 3);
        assert_eq!(names(&c), ["t0", "t1", "t2", "t3", "t4"]);
        assert!(c.reorder_dirty);
    }

    #[test]
    fn first_artist_skips_empty_and_whitespace() {
        let mut c = Carousel::new();
        let item = |title: &str, artist: &str| Item {
            path: PathBuf::from(title),
            cover: CoverSrc::Web(Vec::new()),
            fallback: None,
            title: title.to_string(),
            artist: artist.to_string(),
            album: String::new(),
            keywords: String::new(),
            duration: None,
            marker: None,
            progress: None,
        };
        assert_eq!(c.first_artist(), None);
        c.items.push(item("a", ""));
        c.items.push(item("b", "   "));
        c.items.push(item("c", "The Artist"));
        assert_eq!(c.first_artist(), Some("The Artist"));
    }

    #[test]
    fn add_files_dedups_and_open_restores_extras() {
        let mut c = Carousel::new();
        let files = vec![
            PathBuf::from("x/one.mp3"),
            PathBuf::from("x/two.mp3"),
        ];
        let added = c.add_files(&files);
        assert_eq!(added.len(), 2);
        // Same path twice → skipped (AddItems' IsMediaDuplicate).
        assert!(c.add_files(&[PathBuf::from("x/one.mp3")]).is_empty());
        assert_eq!(c.len(), 2);

        // Reopen persists extras: open() re-adds paths that aren't in
        // the scan and dedups ones that are.
        let mut c = Carousel::new();
        let album = Album::virtual_album("apl://t", "t".to_string(), &[]);
        c.open(
            &album,
            &[],
            &[
                "x/one.mp3".to_string(),
                "x/one.mp3".to_string(),
                "x/three.mp3".to_string(),
            ],
        );
        assert_eq!(c.len(), 2);
        assert_eq!(c.items[0].title, "one");
    }
}
