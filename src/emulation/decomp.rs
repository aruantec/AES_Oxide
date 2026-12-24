//! Native project browser. Only published binary releases enter the install path.
mod releases;
mod browser;
mod preparation;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::Instant;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Pos2, Rect, Sense, Stroke,
    StrokeKind, Vec2,
};

use crate::album_row::AlbumRow;
use crate::carousel::{self, Mode};
use crate::emulation::catalog::{self, Entry, Kind};
use crate::emulation::{cap_shader, xenia};
use crate::library::CoverSrc;
use crate::search_pill::SearchPill;
use crate::settings;

/// The install marker written next to the extracted release — holds
/// the remote `pushed_at` seen at download time.
const MARKER: &str = ".oxide_pushed";
const USER_AGENT: &str = "AES_Oxide-DecompCatalog/1.0";

/// One fallback-manifest entry — `repo` is `owner/repo` on GitHub.
#[cfg(test)]
pub struct Project {
    pub slug: &'static str,
    pub name: &'static str,
    pub repo: &'static str,
    pub console: &'static str,
    pub kind: Kind,
    pub blurb: &'static str,
    /// The box-art search phrase — the game's retail cover, not the
    /// repo's (which rarely has one).
    pub cover_q: &'static str,
}

/// Offline fallback — big-name, actively-maintained projects shown
/// while the upstream catalog is missing or unfetchable.
#[cfg(test)]
pub const PROJECTS: &[Project] = &[
    Project {
        slug: "sm64",
        name: "Super Mario 64",
        repo: "n64decomp/sm64",
        console: "N64",
        kind: Kind::Decomp,
        blurb: "The original N64 decomp — every PC port descends from it.",
        cover_q: "Super Mario 64 box art",
    },
    Project {
        slug: "oot",
        name: "Ocarina of Time",
        repo: "zeldaret/oot",
        console: "N64",
        kind: Kind::Decomp,
        blurb: "Matching decomp of The Legend of Zelda: Ocarina of Time.",
        cover_q: "Zelda Ocarina of Time box art",
    },
    Project {
        slug: "mm",
        name: "Majora's Mask",
        repo: "zeldaret/mm",
        console: "N64",
        kind: Kind::Decomp,
        blurb: "Matching decomp of Majora's Mask — feeds the N64 recomp.",
        cover_q: "Zelda Majora's Mask box art",
    },
    Project {
        slug: "tp",
        name: "Twilight Princess",
        repo: "zeldaret/tp",
        console: "GCN",
        kind: Kind::Decomp,
        blurb: "Matching decomp of Twilight Princess (GameCube).",
        cover_q: "Zelda Twilight Princess box art",
    },
    Project {
        slug: "banjo",
        name: "Banjo-Kazooie",
        repo: "n64decomp/banjo-kazooie",
        console: "N64",
        kind: Kind::Decomp,
        blurb: "Matching decomp of Banjo-Kazooie.",
        cover_q: "Banjo-Kazooie box art",
    },
    Project {
        slug: "perfect_dark",
        name: "Perfect Dark",
        repo: "n64decomp/perfect_dark",
        console: "N64",
        kind: Kind::Decomp,
        blurb: "Matching decomp of Rare's Perfect Dark.",
        cover_q: "Perfect Dark box art",
    },
    Project {
        slug: "papermario",
        name: "Paper Mario",
        repo: "pmret/papermario",
        console: "N64",
        kind: Kind::Decomp,
        blurb: "Matching decomp of Paper Mario.",
        cover_q: "Paper Mario box art",
    },
    Project {
        slug: "jak",
        name: "Jak and Daxter",
        repo: "open-goal/jak-project",
        console: "PS2",
        kind: Kind::Decomp,
        blurb: "GOAL decomp + native PC ports of the Jak trilogy.",
        cover_q: "Jak and Daxter box art",
    },
    Project {
        slug: "pokered",
        name: "Pokémon Red & Blue",
        repo: "pret/pokered",
        console: "GB",
        kind: Kind::Disasm,
        blurb: "The pret disassembly that started it all.",
        cover_q: "Pokemon Red box art",
    },
    Project {
        slug: "pokecrystal",
        name: "Pokémon Crystal",
        repo: "pret/pokecrystal",
        console: "GBC",
        kind: Kind::Disasm,
        blurb: "pret's disassembly of Pokémon Crystal.",
        cover_q: "Pokemon Crystal box art",
    },
    Project {
        slug: "sonic-cd",
        name: "Sonic CD (2011)",
        repo: "Rubberduckycooly/Sonic-CD-11-Decompilation",
        console: "Multi",
        kind: Kind::Decomp,
        blurb: "RSDK decomp of the Sonic CD remaster.",
        cover_q: "Sonic CD box art",
    },
    Project {
        slug: "sonic-1-2",
        name: "Sonic 1 & 2 (2013)",
        repo: "Rubberduckycooly/Sonic-1-2-2013-Decompilation",
        console: "Multi",
        kind: Kind::Decomp,
        blurb: "RSDK decomp of the Sonic 1 & 2 remasters.",
        cover_q: "Sonic the Hedgehog 2 box art",
    },
    Project {
        slug: "sonic-mania",
        name: "Sonic Mania",
        repo: "Rubberduckycooly/Sonic-Mania-Decompilation",
        console: "Multi",
        kind: Kind::Decomp,
        blurb: "RSDKv5 decomp of Sonic Mania.",
        cover_q: "Sonic Mania box art",
    },
    Project {
        slug: "devilution",
        name: "Diablo (devilution)",
        repo: "diasurgical/devilution",
        console: "PC",
        kind: Kind::Decomp,
        blurb: "The reconstructed Diablo source tree.",
        cover_q: "Diablo 1996 box art",
    },
    Project {
        slug: "devilutionx",
        name: "DevilutionX",
        repo: "diasurgical/devilutionX",
        console: "PC",
        kind: Kind::Port,
        blurb: "The playable port — ships actual binaries.",
        cover_q: "Diablo 1996 box art",
    },
    Project {
        slug: "fallout1-ce",
        name: "Fallout 1 CE",
        repo: "alexbatalov/fallout1-ce",
        console: "PC",
        kind: Kind::Decomp,
        blurb: "Community edition decomp of Fallout.",
        cover_q: "Fallout 1997 box art",
    },
    Project {
        slug: "fallout2-ce",
        name: "Fallout 2 CE",
        repo: "alexbatalov/fallout2-ce",
        console: "PC",
        kind: Kind::Decomp,
        blurb: "Community edition decomp of Fallout 2.",
        cover_q: "Fallout 2 box art",
    },
    Project {
        slug: "dethrace",
        name: "Carmageddon",
        repo: "dethrace-labs/dethrace",
        console: "PC",
        kind: Kind::Decomp,
        blurb: "Reverse-engineered Carmageddon — dethrace.",
        cover_q: "Carmageddon box art",
    },
    Project {
        slug: "z64recomp",
        name: "Majora's Mask Recompiled",
        repo: "Zelda64Recomp/Zelda64Recomp",
        console: "PC",
        kind: Kind::Recomp,
        blurb: "N64-to-native static recompilation of Majora's Mask.",
        cover_q: "Zelda Majora's Mask box art",
    },
];

/// The fallback manifest as catalog entries.
#[cfg(test)]
fn fallback_entries() -> Vec<Entry> {
    PROJECTS
        .iter()
        .map(|p| Entry {
            builds: Vec::new(), added_at: String::new(), profile: None,
            slug: p.slug.to_string(),
            name: p.name.to_string(),
            kind: p.kind,
            console: p.console.to_lowercase(),
            status: String::new(),
            repo: p.repo.to_string(),
            homepage: String::new(),
            developer: String::new(),
            toolchain: String::new(),
            fork_label: String::new(),
            fork_url: String::new(),
            description: p.blurb.to_string(),
            requirements: String::new(),
            tags: Vec::new(),
            featured: false,
            cover_q: p.cover_q.to_string(),
            stars: None,
            pushed_at: String::new(),
            version: String::new(),
            license: String::new(),
            language: String::new(),
            year: None,
            progress: None,
            abandoned: false,
            takedown: false,
            author: String::new(),
            game: String::new(),
            links: Vec::new(),
            cover_url: String::new(),
            ai: false,
            search_blob: String::new(),
        })
        .collect()
}

/// Lowercased haystack for `Entry::matches` — built once when the
/// catalog lands in the view (fetch, cache load, or fallback).
fn prepare_entries(entries: &mut [Entry]) {
    for e in entries.iter_mut() {
        if e.cover_q.is_empty() {
            e.cover_q = format!("{} box art", e.name);
        }
        e.search_blob = format!(
            "{} {} {} {} {} {} {} {} {} {}",
            e.name,
            e.repo,
            e.console,
            catalog::console_label(&e.console),
            e.developer,
            e.toolchain,
            e.author,
            e.game,
            if e.ai { "ai-assisted" } else { "" },
            e.tags.join(" ")
        )
        .to_lowercase();
    }
}

/// `<data>/Decomps/<slug>` — installed project trees live here.
pub fn decomps_root() -> Option<PathBuf> {
    #[cfg(test)]
    { Some(std::env::temp_dir().join(format!("aes-projects-test-{}",std::process::id()))) }
    #[cfg(not(test))]
    { crate::settings::data_root().map(|d| d.join("Decomps")) }
}

fn install_dir(slug: &str) -> Option<PathBuf> {
    decomps_root().map(|d| d.join(slug))
}

/// The `pushed_at` the installed copy was downloaded at, if installed.
/// The marker's second line carries the release tag (or `source`) —
/// `installed_stamp` reads line 1 only so both stay independent.
fn installed_stamp(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(MARKER))
        .ok()
        .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
        .filter(|s| !s.is_empty())
}

/// The release tag a binary install came from (`source` installs and
/// missing markers both return `None`).
fn installed_release(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(MARKER))
        .ok()
        .and_then(|s| {
            let t = s.lines().nth(1)?.trim();
            (!t.is_empty() && t != "source").then(|| t.to_string())
        })
}

/// Remote facts the update check collects per project.
#[derive(Clone, Default)]
pub(crate) struct RemoteInfo {
    /// ISO-8601 UTC — lexically comparable for update checks.
    pushed_at: String,
    err: Option<String>,
}

/// What a card's action button does right now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    /// Not installed — download a published build.
    Install,
    /// Installed, remote is newer — re-download.
    Update,
    /// Installed and current — open the folder.
    Open,
}

/// The card's resolved action: installed marker + remote check in,
/// button label out. `pushed_at` strings are ISO-8601 so a lexical
/// compare is a real ordering. A failed check never dead-ends the
/// card — Install will surface its own error through the worker.
pub fn card_action(installed: Option<&str>, remote: Option<&RemoteInfo>) -> Action {
    match installed {
        None => Action::Install,
        Some(_) => match remote {
            Some(r) if r.err.is_none() && !r.pushed_at.is_empty() => {
                if r.pushed_at.as_str() > installed.unwrap_or("") {
                    Action::Update
                } else {
                    Action::Open
                }
            }
            // No remote data (unchecked or errored) — installed is
            // installed; offer the folder.
            _ => Action::Open,
        },
    }
}

/// Result of a catalog fetch/cache-load, delivered to the view.
type CatalogResult = Result<catalog::Catalog, String>;

/// Maturity chip rows in the filter drawer — the raw upstream
/// `status` strings each chip matches (`fully` and `stable` share
/// the "Complete" label). Label/color come from
/// `catalog::status_label`, ordered Experimental → Complete like a
/// progression.
const STATUS_OPTS: &[&[&str]] = &[
    &["experimental"],
    &["beta"],
    &["usable"],
    &["playable"],
    &["fully", "stable"],
];

/// List ordering — `Catalog` keeps the fetched dataset's order.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SortKey {
    #[default]
    Catalog,
    Stars,
    Name,
    Year,
    Updated,
}

const SORT_OPTS: &[(&str, SortKey)] = &[
    ("Catalog", SortKey::Catalog),
    ("Stars", SortKey::Stars),
    ("Name", SortKey::Name),
    ("Year", SortKey::Year),
    ("Updated", SortKey::Updated),
];

/// Chip order for the platform filter — grouped by maker like the
/// site's category row (Nintendo → Sony → Sega → Xbox → PC/misc);
/// ids not listed sort after, alphabetically.
const CONSOLE_ORDER: &[&str] = &[
    "nes", "snes", "n64", "gamecube", "wii", "wiiu", "switch", "switch2", "virtualboy", "gb", "gbc",
    "gba", "nds", "3ds", "ps1", "ps2", "ps3", "ps4", "ps5", "psp", "vita", "megadrive", "genesis",
    "segacd", "megacd", "32x", "sms", "gamegear", "saturn", "dreamcast", "xbox", "x360", "xboxone",
    "xsx", "dos", "pc", "mac", "pc98", "amiga", "c64", "msx", "mobile", "arcade", "neogeo", "other",
];

/// View state — the shared item list, the loaded catalog, the
/// kind/search filters, remote check results and in-flight
/// downloads keyed by slug. The list itself is the same
/// `carousel::Carousel` the music/emulation views drive: one widget
/// for the perspective carousel and both card grids, its spring
/// scrolling, scrollbar, marquee and menus.
pub struct DecompView {
    /// The shared item list — every item's `path` is its slug.
    pub cards: carousel::Carousel,
    /// Texture/decode pool the shared list draws covers through.
    row: AlbumRow,
    /// slug → `entries` index — card paths are slugs, so the info
    /// pane resolves the focused item through this.
    slug_idx: HashMap<String, usize>,
    /// slug → installed-stamp cache — refreshed on catalog load,
    /// download completion and a staleness timer (every frame would
    /// mean ~900 fs stats).
    installed: HashMap<String, Option<String>>,
    installed_at: Instant,
    /// Working catalog — the fallback manifest until the fetched or
    /// cached `catalog.json` lands.
    entries: Vec<Entry>,
    catalog_rx: Option<mpsc::Receiver<CatalogResult>>,
    catalog_loading: bool,
    catalog_started: bool,
    /// slug → remote info. Filled from catalog stats in catalog mode;
    /// by the per-repo check worker in fallback mode.
    remote: HashMap<String, RemoteInfo>,
    downloads: HashMap<String, crate::emulation::emu_dl::Shared>,
    notice: Option<String>,
    /// Active tab — Favorites, All, or one kind.
    tab: DecompTab,
    /// The Favorites tab's slug set — hydrated from
    /// `cfg.decomp_favorites` once, written back per toggle.
    favorites: BTreeSet<String>,
    recent: Vec<String>,
    latest_seen: String,
    platform_tiles: Vec<crate::library::Album>,
    last_fetch: Instant,
    prepare: Option<mpsc::Receiver<Result<(), String>>>,
    library: Vec<PathBuf>,

    /// One-shot flag for hydrating `favorites`/`bins` from cfg —
    /// DecompView::new runs before cfg is in scope.
    persisted_loaded: bool,
    /// `favorites` changed — view() writes it into cfg.
    favorites_dirty: bool,
    /// Per-slug play/launcher exe choices — mirror of
    /// `cfg.decomp_bins` (same hydrate-once/write-through shape).
    bins: BTreeMap<String, settings::DecompBins>,
    bins_dirty: bool,
    /// Installed slugs → their exe candidates (absolute, sorted the
    /// find_exe way) — feeds the multi-exe picker, the "Choose
    /// executables" gate and Play's saved-choice lookup. Refreshed
    /// with the install-stamp cache.
    installed_exes: HashMap<String, Vec<PathBuf>>,
    /// The two-combobox exe picker — Some while the modal is up.
    exe_prompt: Option<ExePicker>,
    /// Uninstalls deleting on a worker (`remove_dir_all` on a big
    /// install tree must never run on the UI thread) — slugs in
    /// flight gate the menu/button, the rx reports completion.
    uninstalling: HashSet<String>,
    uninstall_rx: Option<mpsc::Receiver<(String, Result<(), String>)>>,
    /// A confirmed close asked the worker to stop the game — the
    /// capture keeps the last frame up with a "Closing…" status
    /// until teardown instead of freezing silently.
    stop_pending: bool,
    /// Filter drawer — open state plus the platform/status/sort
    /// options it owns (search stays in the top-right pill).
    pub filter_open: bool,
    platforms_open: bool,
    pub details: bool,
    /// Selected console ids (lowercased) — the empty set shows
    /// every platform (entries with no console only match when
    /// unfiltered).
    platforms: HashSet<String>,
    /// Index into `STATUS_OPTS` — `None` shows every maturity.
    status: Option<usize>,
    /// List ordering — `sync_items` rebuilds on change.
    sort: SortKey,
    /// The search pill's filter text lives in `search.text`.
    pub search: SearchPill,
    /// slugs whose cover fetch was already queued this session.
    cover_requested: HashSet<String>,
    cover_req_tx: mpsc::Sender<(String, String, String, Option<PathBuf>)>,
    cover_req_rx: Option<mpsc::Receiver<(String, String, String, Option<PathBuf>)>>,
    cover_res_rx: mpsc::Receiver<(String, bool)>,
    cover_res_tx: mpsc::Sender<(String, bool)>,
    /// The band's layout toggle wrote a persisted setting — the app
    /// consumes this and saves.
    pub settings_dirty: bool,

    /// Waiters only reap desktop processes. Dropping AES leaves them running.
    desktop: HashMap<String, Vec<std::thread::JoinHandle<()>>>,
    pub session: Option<xenia::Session>,
    session_name: String,
    /// ⇄ list/capture switch — the grid stays live while the
    /// capture runs underneath (Lacrima's dismissed viewport).
    pub viewport_dismissed: bool,
    /// Game-fullscreen — the capture covers the whole view (the app
    /// window itself goes fullscreen via the F12 path).
    pub game_fs: bool,
    /// Whether WE put the window into fullscreen for `game_fs` —
    /// leaving restores the previous windowed/maximized state.
    fs_drove: bool,
    fs_seen: bool,
    fs_prev_max: bool,
    /// OS cursor hidden while the game owns the screen.
    cursor_hidden: bool,
    /// Presentation-rect tween state — fullscreen transitions glide
    /// between `upper` and `content` over a fixed 0.45s cubic.
    pres_anim: Rect,
    pres_from: Rect,
    pres_t: f32,
    pres_fs: bool,
    /// The opaque capture layer's fade over the grid (0.3s like
    /// Lacrima's DoubleTransition).
    cap_t: f32,
    /// egui texture captured frames upload into (CPU mirror path).
    frame_tex: Option<egui::TextureHandle>,
    /// Last frame seq consumed — ring seq on the zero-copy path,
    /// slot seq on the CPU mirror.
    frame_seq: u64,
    slot_seq: u64,
    /// Persistent frame staging buffer — swapped with the capture
    /// slot so neither side allocates per frame.
    frame_buf: Vec<u8>,
    /// GPU capture pipelines — assigned at boot when the backend is
    /// wgpu (same `CaptureShader` the emulation view uses).
    pub cap_shader: Option<cap_shader::CaptureShader>,
    /// The imported zero-copy ring; `None` puts us on the CPU mirror.
    gpu_cap: Option<cap_shader::ImportedRing>,
    /// Generation whose import already failed — don't retry per frame.
    gpu_failed_gen: u64,
    gpu_err: Option<String>,
    /// Aspect-fill blend — 0 = Uniform (fit), 1 = cover crop; the
    /// tween glides instead of snapping near the fill threshold.
    crop_t: f32,
    crop_from: f32,
    crop_target: f32,
    crop_prog: f32,
    /// UI close request parked for the caller — it owns the confirm
    /// prompt that guards every session stop.
    close_req: bool,
    /// Live capture render options — the "DECOMP" slot in the
    /// shared `cfg.render` map; the settings panel edits this copy
    /// and view() writes it through per change (AutoSave shape).
    render: settings::RenderOpts,
    /// One-shot load flag — `render` hydrates from cfg on the first
    /// view() pass (DecompView::new runs before cfg is in scope).
    render_loaded: bool,
    /// Capture-settings panel open — the same RenderOptionsOverlay
    /// the emulation view shows.
    pub render_open: bool,
    /// Set when `render` changed so view() writes it into cfg.
    render_dirty: bool,
    /// Stats-overlay + pillarbox state — the same bundle the
    /// emulation capture draw uses.
    fx: crate::emulation::CapFx,
    /// Uninstall request parked for the caller's delete prompt —
    /// `(slug, name)` so the dialog can name the project.
    uninstall_req: Option<(String, String)>,
    /// Input tunnel — pointer/keys over the capture PostMessage into
    /// the hidden game window so its own UI (launcher menus, option
    /// dialogs) is reachable. Esc or the band button releases it.
    pub input_tun: bool,
    /// The live frame mapping the tunnel needs — `(dest, uv)` —
    /// refreshed every frame the capture draw computes it.
    tun_map: Option<(Rect, Rect)>,
    /// The client rect's sub-rect inside the captured frame (window
    /// chrome correction) — cached so the end-of-session fade keeps
    /// the same crop after the session drops.
    client_uv: Option<Rect>,
    /// Held mouse-button mask + tracked modifier state so tunneled
    /// events carry correct key flags.
    tun_buttons: u8,
    tun_mods: u8,
    /// Diagnostics — forwarded-event count + last post result, shown
    /// in the capture's bottom-right badge.
    pub tun_sent: u32,
    pub tun_dbg: Option<String>,
}

/// The tab row's identity — "Favorites" leads, then All, then one
/// tab per kind present in the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DecompTab {
    Latest,
    Recent,
    Installed,
    Favorites,
    All,
    Kind(Kind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerMode {
    Launch,
    SaveOnly,
}

/// The multi-exe prompt's state — two comboboxes (play exe +
/// optional setup launcher) over the install's exe candidates.
struct ExePicker {
    slug: String,
    name: String,
    dir: PathBuf,
    mode: PickerMode,
    /// find_exes order — shallowest then largest, index 0 is the
    /// heuristic default the Play selection starts on.
    exes: Vec<PathBuf>,
    play_idx: usize,
    /// None = the "None" row — no launcher configured.
    launcher_idx: Option<usize>,
}

impl Default for DecompView {
    fn default() -> Self {
        let (req_tx, req_rx) = mpsc::channel();
        let (res_tx, res_rx) = mpsc::channel();
        let mut cards = carousel::Carousel::new();
        cards.decomp_menu = true;
        // The horizontal grid's two-row floor — same floor the compact
        // music view applies.
        cards.h_min_rows = 2;
        let mut row = AlbumRow::new();
        // ROM projects get the ROM-file placeholder — the music note
        // reads wrong for coverless decomp/recomp entries.
        row.use_rom_placeholder();
        row.read_only = true;
        row.filtered = true;
        Self {
            cards,
            row,
            slug_idx: HashMap::new(),
            installed: HashMap::new(),
            installed_at: Instant::now() - std::time::Duration::from_secs(60),
            #[cfg(test)]
            entries: fallback_entries(),
            #[cfg(not(test))]
            entries: vec![],
            catalog_rx: None,
            catalog_loading: false,
            catalog_started: false,
            remote: HashMap::new(),
            downloads: HashMap::new(),
            notice: None,
            tab: DecompTab::All,
            favorites: BTreeSet::new(),
            recent: vec![], latest_seen: String::new(),
            platform_tiles: vec![], last_fetch: Instant::now(),
            prepare: None, library: vec![],
            persisted_loaded: false,
            favorites_dirty: false,
            bins: BTreeMap::new(),
            bins_dirty: false,
            installed_exes: HashMap::new(),
            exe_prompt: None,
            uninstalling: HashSet::new(),
            uninstall_rx: None,
            stop_pending: false,
            filter_open: false,
            platforms_open: true,
            details: false,
            platforms: HashSet::new(),
            status: None,
            sort: SortKey::Catalog,
            search: SearchPill::default(),
            cover_requested: HashSet::new(),
            cover_req_tx: req_tx,
            cover_req_rx: Some(req_rx),
            cover_res_rx: res_rx,
            cover_res_tx: res_tx,
            settings_dirty: false,
            session: None,
            desktop: HashMap::new(),
            session_name: String::new(),
            viewport_dismissed: false,
            game_fs: false,
            fs_drove: false,
            fs_seen: false,
            fs_prev_max: false,
            cursor_hidden: false,
            pres_anim: Rect::NOTHING,
            pres_from: Rect::NOTHING,
            pres_t: 1.0,
            pres_fs: false,
            cap_t: 0.0,
            frame_tex: None,
            frame_seq: 0,
            slot_seq: 0,
            frame_buf: Vec::new(),
            cap_shader: None,
            gpu_cap: None,
            gpu_failed_gen: 0,
            gpu_err: None,
            crop_t: 0.0,
            crop_from: 0.0,
            crop_target: 0.0,
            crop_prog: 1.0,
            close_req: false,
            uninstall_req: None,
            render: settings::RenderOpts::default(),
            render_loaded: false,
            render_open: false,
            render_dirty: false,
            fx: crate::emulation::CapFx::default(),
            input_tun: false,
            tun_map: None,
            client_uv: None,
            tun_buttons: 0,
            tun_mods: 0,
            tun_sent: 0,
            tun_dbg: None,
        }
    }
}

impl DecompView {
    pub fn new() -> Self {
        let mut v = Self::default();
        prepare_entries(&mut v.entries);
        v.rebuild_index();
        v.sync_items();
        v.apply_subset();
        v.refresh_installed();
        v
    }

    /// slug → entries index — rebuilt whenever `entries` is swapped.
    fn rebuild_index(&mut self) {
        self.slug_idx = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.slug.clone(), i))
            .collect();
    }

    /// `entries` indices in the current sort — `sync_items` pushes
    /// them in this order so the list matches the drawer's Sort row.
    fn sort_order(&self) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.entries.len()).collect();
        let e = &self.entries;
        match self.tab {
            DecompTab::Recent => {
                v.sort_by_key(|&i| self.recent.iter().position(|k| k == &e[i].slug).unwrap_or(usize::MAX));
                return v;
            }
            DecompTab::Latest => {
                v.sort_by(|&a,&b| browser::date(&e[b]).cmp(browser::date(&e[a])));
                return v;
            }
            _ => {}
        }
        match self.sort {
            SortKey::Catalog => {}
            SortKey::Stars => v.sort_by(|&a, &b| {
                e[b]
                    .stars
                    .unwrap_or(0)
                    .cmp(&e[a].stars.unwrap_or(0))
                    .then_with(|| e[a].name.cmp(&e[b].name))
            }),
            SortKey::Name => {
                v.sort_by(|&a, &b| e[a].name.to_lowercase().cmp(&e[b].name.to_lowercase()))
            }
            SortKey::Year => v.sort_by(|&a, &b| {
                e[b]
                    .year
                    .unwrap_or(0)
                    .cmp(&e[a].year.unwrap_or(0))
                    .then_with(|| e[a].name.cmp(&e[b].name))
            }),
            SortKey::Updated => v.sort_by(|&a, &b| e[b].pushed_at.cmp(&e[a].pushed_at)),
        }
        v
    }

    /// Push `entries` into the shared list — each item's `path` is
    /// the slug (identity for selection, covers, actions), `keywords`
    /// carries the search haystack so `visible()`'s text filter keeps
    /// matching repo/dev/toolchain/tags, `artist`/`album` stay clean
    /// marquee lines.
    fn sync_items(&mut self) {
        let items = self
            .sort_order()
            .iter()
            .map(|&i| {
                let e = &self.entries[i];
                carousel::Item {
                    path: PathBuf::from(&e.slug),
                    cover: cover_cache(&e.slug)
                        .filter(|c| c.is_file())
                        .map(CoverSrc::File)
                        .unwrap_or_else(|| CoverSrc::Web(Vec::new())),
                    fallback: None,
                    title: e.name.clone(),
                    artist: if self.tab == DecompTab::Latest {
                        browser::activity(e)
                    } else if !e.developer.is_empty() {
                        e.developer.clone()
                    } else {
                        e.author.clone()
                    },
                    album: format!("{} · {}", catalog::console_label(&e.console), e.kind.label()),
                    keywords: e.search_blob.clone(),
                    duration: None,
                    marker: None,
                    progress: None,
                }
            })
            .collect();
        self.cards.open_items(items, "decomp".to_string());
    }

    /// `Carousel::set_subset` for every active filter at once —
    /// kind tab ∩ platform chips ∩ status chip; `None` when nothing
    /// is filtering so the whole list shows.
    fn apply_subset(&mut self) {
        let status = self.status;
        let tab = self.tab;
        let active = !matches!(tab, DecompTab::All)
            || !self.platforms.is_empty()
            || status.is_some();
        self.cards.set_subset(active.then(|| {
            self.entries
                .iter()
                .filter(|e| {
                    self.tab_matches(e)
                        && (self.platforms.is_empty()
                            || self.platforms.contains(&e.console.to_lowercase()))
                        && status.map_or(true, |i| {
                            STATUS_OPTS[i].contains(&e.status.as_str())
                        })
                })
                .map(|e| PathBuf::from(&e.slug))
                .collect()
        }));
    }

    /// The tab's share of the subset predicate — favorites gate on
    /// the slug set, kind tabs on `e.kind`, All matches everything.
    fn tab_matches(&self, e: &Entry) -> bool {
        match self.tab {
            DecompTab::Recent => self.recent.contains(&e.slug),
            DecompTab::Latest => !e.builds.is_empty(),
            DecompTab::Installed => self.installed.get(&e.slug).is_some_and(Option::is_some),
            DecompTab::Favorites => self.favorites.contains(&e.slug),
            DecompTab::All => true,
            DecompTab::Kind(k) => e.kind == k,
        }
    }

    /// Any drawer filter actually narrowing the list — lights the
    /// band's filter icon while the drawer is closed.
    fn filters_active(&self) -> bool {
        !self.platforms.is_empty() || self.status.is_some() || matches!(self.tab,DecompTab::Kind(_))
    }

    /// After a filter change: refresh the subset and re-anchor the
    /// focus on the selection (a filtered-out selection lands on the
    /// first shown) — the same contract the kind tabs follow.
    fn apply_filters(&mut self) {
        self.apply_subset();
        self.cards.focus(&self.search.text);
    }

    /// The platform chips — consoles present in the catalog,
    /// `(id, label)` pairs ordered by `CONSOLE_ORDER` then label.
    /// Entries with no console get no chip (they only show when no
    /// platform is selected). Ids are lowercased — the catalog uses
    /// "n64" but the fallback manifest writes "N64".
    fn platform_options(&self) -> Vec<(String, String)> {
        let mut seen = HashSet::new();
        for e in &self.entries {
            if !e.console.is_empty() {
                seen.insert(e.console.to_lowercase());
            }
        }
        let rank = |id: &str| {
            CONSOLE_ORDER
                .iter()
                .position(|c| *c == id)
                .unwrap_or(usize::MAX)
        };
        let mut v: Vec<(String, String)> = seen
            .into_iter()
            .map(|id| {
                let label = catalog::console_label(&id);
                (id, label)
            })
            .collect();
        v.sort_by(|a, b| rank(&a.0).cmp(&rank(&b.0)).then_with(|| a.1.cmp(&b.1)));
        v
    }

    /// Tab switch: restrict the subset and re-anchor the focus on the
    /// selection (a filtered-out selection lands on the first shown).
    fn set_tab(&mut self, t: DecompTab) {
        self.notice = None;
        self.details = false;
        self.tab = t;
        if t == DecompTab::Latest {
            self.latest_seen = self.entries.iter().map(browser::date).max().unwrap_or("").into();
            self.favorites_dirty = true;
        }
        self.sync_items();
        self.apply_filters();
    }

    /// Context-menu "Add/Remove from Favorites" — flips the slug's
    /// membership and re-filters when the Favorites tab is showing
    /// so an unfavorited card drops out immediately.
    fn toggle_favorite(&mut self, slug: &str) {
        if !self.favorites.remove(slug) {
            self.favorites.insert(slug.to_string());
        }
        self.favorites_dirty = true;
        if matches!(self.tab, DecompTab::Favorites) {
            self.apply_subset();
        }
    }

    /// Sort row: rebuild the list in the new order (open_items resets
    /// the scroll/selection — explicit user reorder, that's fine).
    /// `subset` survives `open_items`, so filters stay applied.
    fn set_sort(&mut self, k: SortKey) {
        if self.sort != k {
            self.sort = k;
            self.sync_items();
            self.apply_filters();
        }
    }

    /// Re-stat every install marker — throttled so a frame never pays
    /// ~900 fs stats; called on catalog load, download completion and
    /// when the cache has gone stale.
    fn refresh_installed(&mut self) {
        self.installed = self
            .entries
            .iter()
            .map(|e| {
                (
                    e.slug.clone(),
                    install_dir(&e.slug).filter(|d| installed_release(d).is_some()).as_deref().and_then(installed_stamp),
                )
            })
            .collect();
        // Exe inventory for installed games — the multi-exe picker,
        // the menu's "Choose executables" gate and Play's saved
        // choice all read this instead of re-walking the disk.
        self.installed_exes = self
            .entries
            .iter()
            .filter(|e| {
                self.installed
                    .get(&e.slug)
                    .and_then(|s| s.as_ref())
                    .is_some()
            })
            .filter_map(|e| install_dir(&e.slug).map(|d| (e.slug.clone(), find_exes(&d))))
            .collect();
        for e in &self.entries {
            if let Some(remote) = self.remote.get_mut(&e.slug) {
                remote.pushed_at = e.pushed_at.clone();
                if self.installed.get(&e.slug).is_some_and(Option::is_some)
                    && let Some(tag) = install_dir(&e.slug).as_deref().and_then(installed_release) {
                    if tag == e.version { remote.pushed_at.clear(); }
                }
            }
        }
        self.installed_at = Instant::now();
        self.rebuild_platforms();
        self.apply_subset();
    }

    /// Consume the layout-toggle's settings write.
    pub fn take_settings_dirty(&mut self) -> bool {
        std::mem::take(&mut self.settings_dirty)
    }

    /// Play always opens a standalone desktop process.
    pub fn play_entry(&mut self, e: &Entry, dir: &Path) {
        // A saved choice wins only while the file still exists — a
        // reinstall that dropped it re-opens the picker.
        let exe = match self.saved_bin(&e.slug, dir, |b| &b.play) {
            Some(p) => Some(p),
            None => {
                let exes = self
                    .installed_exes
                    .get(&e.slug)
                    .cloned()
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| find_exes(dir));
                let preferred = preparation::preferred(e, &exes);
                if let Some(exe) = preferred {
                    Some(exe)
                } else if exes.len() > 1 {
                    self.open_exe_picker(e, dir, exes, PickerMode::Launch);
                    return;
                } else { exes.into_iter().next() }
            }
        };
        let Some(exe) = exe else {
            self.notice = Some("No executable found — opening the folder".into());
            open_in_file_manager(dir);
            return;
        };
        self.launch_desktop(&e.slug, dir, &exe, true);
    }

    /// The saved launcher exe — only while the file still exists.
    fn launcher_exe(&self, e: &Entry, dir: &Path) -> Option<PathBuf> {
        self.saved_bin(&e.slug, dir, |b| &b.launcher)
    }

    /// One side of `settings::DecompBins` resolved to a live file —
    /// `pick` selects the play or launcher rel path.
    fn saved_bin(
        &self,
        slug: &str,
        dir: &Path,
        pick: fn(&settings::DecompBins) -> &String,
    ) -> Option<PathBuf> {
        self.bins
            .get(slug)
            .map(|b| pick(b))
            .filter(|rel| !rel.is_empty())
            .map(|rel| dir.join(rel))
            .filter(|p| p.is_file())
    }

    fn launch_launcher(&mut self, e: &Entry, dir: &Path) {
        if let Some(exe) = self.launcher_exe(e, dir) {
            self.launch_desktop(&e.slug, dir, &exe, false);
        } else {
            self.notice = Some("No launcher configured for this project".into());
        }
    }

    fn edit_executables(&mut self, e: &Entry, dir: &Path) {
        let exes = self.installed_exes.get(&e.slug).cloned()
            .filter(|v| !v.is_empty()).unwrap_or_else(|| find_exes(dir));
        if !exes.is_empty() {
            self.open_exe_picker(e, dir, exes, PickerMode::SaveOnly);
        }
    }

    pub(crate) fn picker_open(&self) -> bool {
        self.exe_prompt.is_some()
    }

    /// Escape closes a dropdown before dismissing the picker itself.
    pub(crate) fn dismiss_picker(&mut self, ctx: &egui::Context) -> bool {
        if self.exe_prompt.is_none() { return false; }
        if egui::Popup::is_any_open(ctx) {
            egui::Popup::close_all(ctx);
        } else {
            self.exe_prompt = None;
        }
        true
    }

    /// The exe picker — over the game's candidates, preselected to
    /// the saved choices (or the find_exe heuristic for play).
    /// "Choose executables…" calls this with SaveOnly; Play with
    /// Launch.
    fn open_exe_picker(&mut self, e: &Entry, dir: &Path, exes: Vec<PathBuf>, mode: PickerMode) {
        let saved = self.bins.get(&e.slug);
        let rel = |p: &Path| rel_exe(dir, p);
        self.exe_prompt = Some(ExePicker {
            slug: e.slug.clone(),
            name: e.name.clone(),
            dir: dir.to_path_buf(),
            mode,
            play_idx: saved
                .and_then(|b| exes.iter().position(|p| rel(p) == b.play))
                .unwrap_or(0),
            launcher_idx: saved.and_then(|b| {
                if b.launcher.is_empty() {
                    None
                } else {
                    exes.iter().position(|p| rel(p) == b.launcher)
                }
            }),
            exes,
        });
    }

    /// Picker confirmed — persist the play/launcher choice (rel
    /// paths, keyed by slug) and dispatch per mode.
    fn picker_apply(&mut self, pk: ExePicker) {
        let play = pk.exes[pk.play_idx].clone();
        self.bins.insert(
            pk.slug.clone(),
            settings::DecompBins {
                play: rel_exe(&pk.dir, &play),
                launcher: pk
                    .launcher_idx
                    .map(|i| rel_exe(&pk.dir, &pk.exes[i]))
                    .unwrap_or_default(),
            },
        );
        self.bins_dirty = true;
        if pk.mode == PickerMode::Launch {
            self.launch_desktop(&pk.slug, &pk.dir, &play, true);
        }
    }

    fn desktop_running(&mut self, slug: &str) -> bool {
        self.desktop.retain(|_, jobs| {
            jobs.retain(|j| !j.is_finished());
            !jobs.is_empty()
        });
        self.desktop.contains_key(slug)
    }

    fn launch_desktop(&mut self, slug: &str, dir: &Path, exe: &Path, play: bool) {
        if self.downloads.contains_key(slug) || self.uninstalling.contains(slug) {
            self.notice = Some("Wait for the installation changes to finish".into());
            return;
        }
        self.desktop_running(slug);
        let mut command = std::process::Command::new(exe);
        command.current_dir(dir);
        #[cfg(all(test, windows))]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        match command.spawn() {
            Ok(mut child) => {
                self.desktop.entry(slug.to_owned()).or_default().push(std::thread::spawn(move || {
                    let _ = child.wait();
                }));
                if play { self.record_recent(slug.to_owned()); }
                self.notice = None;
            }
            Err(err) => self.notice = Some(format!("Could not start {}: {err}", exe.display())),
        }
    }

    pub fn stop_session(&mut self) {
        if let Some(s) = &self.session {
            s.stop();
            // Non-blocking — the worker posts WM_CLOSE; the flag
            // drives the "Closing…" status until teardown lands.
            self.stop_pending = true;
        }
    }

    pub fn request_close(&mut self) {
        self.close_req = true;
    }

    /// Consume a parked close request — once, so a stale flag can't
    /// reopen the prompt after it's been answered.
    pub fn take_close_request(&mut self) -> bool {
        std::mem::replace(&mut self.close_req, false)
    }

    fn request_uninstall(&mut self, e: &Entry) {
        if self.uninstalling.contains(&e.slug) { return; }
        if self.desktop_running(&e.slug) {
            self.notice = Some("Close the game or launcher before uninstalling".into());
            return;
        }
        self.uninstall_req = Some((e.slug.clone(), e.name.clone()));
    }

    /// Consume a parked uninstall request — once, same reason as
    /// `take_close_request`.
    pub fn take_uninstall_request(&mut self) -> Option<(String, String)> {
        self.uninstall_req.take()
    }

    /// Recheck after confirmation, since the user could have started the game.
    pub fn uninstall(&mut self, slug: &str, ctx: &egui::Context) {
        let Some(dir) = install_dir(slug) else { return };
        if self.desktop_running(slug) || !self.uninstalling.insert(slug.to_string()) { return; }
        self.notice = Some(format!("Uninstalling {slug}…"));
        let (tx, rx) = mpsc::channel();
        let slug_c = slug.to_string();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let res = std::fs::remove_dir_all(&dir).map_err(|e| e.to_string());
            let _ = tx.send((slug_c, res));
            ctx.request_repaint();
        });
        self.uninstall_rx = Some(rx);
    }

    /// The ⇄ switch — dismissing also drops game-fullscreen and the
    /// input tunnel so the app window comes back; un-dismiss is the
    /// toggle's other half.
    pub fn toggle_viewport(&mut self) {
        if self.viewport_dismissed {
            self.viewport_dismissed = false;
        } else {
            self.viewport_dismissed = true;
            self.game_fs = false;
            self.input_tun = false;
        }
    }

    /// The input-tunnel toggle — the band's pointer icon and Ctrl+M:
    /// while lit, clicks/keys over the capture PostMessage into the
    /// game's hidden window.
    pub fn toggle_input_tunnel(&mut self) {
        self.input_tun = !self.input_tun;
        if self.input_tun {
            if let Some(s) = &self.session {
                s.send_activation();
            }
        }
    }

    /// Entering also un-dismisses the viewport: `game_fs` alone is a
    /// request — the capture layer must be up for it to mean
    /// anything.
    pub fn toggle_fullscreen(&mut self) {
        self.game_fs = !self.game_fs;
        if self.game_fs {
            self.viewport_dismissed = false;
        }
    }

    /// Kick the catalog worker: serve the disk cache first (instant
    /// entries), then fetch upstream when the cache is stale or
    /// missing — the fetched catalog arrives as a second message.
    /// `force` skips the freshness check (manual refresh).
    fn spawn_catalog(&mut self, force: bool, ctx: &egui::Context) {
        if self.catalog_loading {
            return;
        }
        self.catalog_loading = true;
        self.catalog_started = true;
        self.last_fetch = Instant::now();
        let (tx, rx) = mpsc::channel();
        self.catalog_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let cached = releases::initial();
            if !force { let _ = tx.send(Ok(cached.clone())); ctx.request_repaint(); }
            if force || catalog::is_stale(&cached) {
                let _ = tx.send(releases::refresh(cached));
                ctx.request_repaint();
            }
        });
    }

    pub fn check_updates(&mut self, ctx: &egui::Context) {
        self.spawn_catalog(true, ctx);
    }

    /// Arrow-key navigation — the shared list's directional walk:
    /// ±1 horizontally, ±columns vertically in the grids.
    pub fn move_selection(&mut self, dx: i32, dy: i32) {
        self.cards.arrow(&self.search.text, dx, dy);
    }

    /// Enter — runs the focused entry's action (Install/Update/
    /// Play/Open), same as its pane buttons.
    pub fn activate_selected(&mut self) {
        if let Some(p) = self.cards.focused_path(&self.search.text) {
            self.activate_slug(&p.to_string_lossy());
        }
    }

    /// The card's resolved action, run for `entry`.
    fn activate(&mut self, e: &Entry) {
        if let Some(dir) = install_dir(&e.slug) && installed_release(&dir).is_some() {
            self.play_entry(e, &dir);
        } else {
            self.download(e);
        }
    }

    fn activate_slug(&mut self, slug: &str) {
        if let Some(i) = self.entries.iter().position(|e| e.slug == slug) {
            let e = self.entries[i].clone();
            self.activate(&e);
        }
    }

    /// Release/zipball → extract → copy into `<data>/Decomps/<slug>`
    /// on a worker; `DlProgress` carries stage/frac for the card.
    fn download(&mut self, e: &Entry) {
        if let Err(reason) = releases::availability(e) {
            self.notice = Some(reason);
            return;
        }
        if self.desktop_running(&e.slug) {
            self.notice = Some("Close the game before updating".into());
            return;
        }
        if self.downloads.contains_key(&e.slug) {
            return;
        }
        let dl: crate::emulation::emu_dl::Shared = std::sync::Arc::new(std::sync::Mutex::new(
            crate::emulation::emu_dl::DlProgress {
                stage: format!("Fetching {}…", e.name),
                ..Default::default()
            },
        ));
        let shared = dl.clone();
        let project = e.clone();
        std::thread::spawn(move || {
            let res = download_work(&shared, &project);
            let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
            g.done = Some(res);
        });
        self.library.clear();
        self.downloads.insert(e.slug.clone(), dl);
    }

    /// Adopt a fetched/cached catalog: entries, per-repo stats as the
    /// remote map, search blobs.
    fn adopt_catalog(&mut self, mut c: catalog::Catalog) {
        c.entries.retain(releases::eligible);
        prepare_entries(&mut c.entries);
        self.remote = c
            .entries
            .iter()
            .map(|e| {
                (
                    e.slug.clone(),
                    RemoteInfo {
                        pushed_at: e.pushed_at.clone(),
                        err: releases::availability(e).err(),
                    },
                )
            })
            .collect();
        self.entries = std::mem::take(&mut c.entries);
        self.notice = None;
        self.rebuild_index();
        self.sync_items();
        self.apply_subset();
        self.refresh_installed();
        self.cards.focus(&self.search.text);
    }

    /// Per-frame bookkeeping: kick the catalog + cover workers, drain
    /// all channels, retire finished downloads, keep repaints flowing.
    fn pump(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.prepare {
            if let Some(result) = match rx.try_recv() {
                Ok(res) => Some(res),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err("Setup interrupted".into())),
                _ => None,
            } {
                self.notice = Some(result.err().unwrap_or_else(|| "Game data ready".into()));
                self.prepare = None;
            } else { ctx.request_repaint_after(std::time::Duration::from_millis(100)); }
        }
        if !self.catalog_started || self.last_fetch.elapsed().as_secs() >= catalog::STALE_AFTER_SECS as u64 {
            self.spawn_catalog(false, ctx);
        }
        if let Some(req_rx) = self.cover_req_rx.take() {
            let res_tx = self.cover_res_tx.clone();
            let c = ctx.clone();
            std::thread::spawn(move || cover_work(req_rx, res_tx, c));
        }
        let mut catalog_msgs = Vec::new();
        let mut catalog_dead = false;
        if let Some(rx) = &self.catalog_rx {
            loop {
                match rx.try_recv() {
                    Ok(r) => catalog_msgs.push(r),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        catalog_dead = true;
                        break;
                    }
                }
            }
        }
        for m in catalog_msgs {
            match m {
                Ok(c) => self.adopt_catalog(c),
                Err(e) => self.notice = Some(e),
            }
        }
        if catalog_dead {
            self.catalog_rx = None;
            self.catalog_loading = false;
        }
        loop {
            match self.cover_res_rx.try_recv() {
                // The worker cached art to disk — swap the item's
                // cover source so the row's decode pool picks it up.
                Ok((slug, true)) => {
                    if let Some(c) = cover_cache(&slug).filter(|f| f.is_file()) {
                        self.cards
                            .set_cover(&PathBuf::from(&slug), CoverSrc::File(c));
                    }
                }
                Ok((_, false)) => {}
                Err(_) => break,
            }
        }
        let mut finished = Vec::new();
        for (slug, dl) in &self.downloads {
            let g = dl.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(res) = &g.done {
                finished.push((slug.clone(), res.clone()));
            }
        }
        for (slug, res) in finished {
            self.downloads.remove(&slug);
            match res {
                Ok(path) => {
                    self.notice = Some(format!("Installed to {path}"));
                    self.refresh_installed();
                    if let Some(i) = self.slug_idx.get(&slug) {
                        let e = &self.entries[*i];
                        if preparation::profile(e).is_some() {
                            self.prepare = Some(preparation::start(e, self.library.clone(), false));
                        }
                    }
                }
                Err(e) => self.notice = Some(e),
            }
        }
        if self.catalog_loading || !self.downloads.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}

/// Best host-matching asset from a release `assets` array — the
/// current OS's build is required (explicit marker), foreign-OS
/// artifacts, symbols, checksums, source dumps and debug packages
/// are rejected up front, and `arch_ok` (the emu_dl gate) filters
/// the arm/riscv builds release listings mix into the same page.
/// The host's arch markers only *score* — a 32-bit x86 build still
/// wins when it's the only host candidate (WoW64 runs it), and
/// unmarked single archives keep working.
/// Which release-asset names belong to a host OS: a `need` marker
/// must appear in the (lowercased) name — explicit host build —
/// while any `foreign` marker rejects it outright.
struct OsMarks {
    foreign: &'static [&'static str],
    need: &'static [&'static str],
}

const WINDOWS_MARKS: OsMarks = OsMarks {
    foreign: &[
        "linux", "macos", "darwin", "osx", "android", "ios", "freebsd", "appimage", "flatpak",
        ".deb", ".rpm", ".dmg", ".pkg",
    ],
    need: &[
        "windows", "win64", "win32", "-win", "win-", "win.zip", "_win", "msvc", ".exe", ".msi", "-pc.",
    ],
};
const MACOS_MARKS: OsMarks = OsMarks {
    foreign: &[
        "windows", "win64", "win32", "-win", "win-", "msvc", ".exe", ".msi", "linux", "ubuntu",
        "debian", "fedora", "appimage", "flatpak", ".deb", ".rpm", "android", "ios", "freebsd",
    ],
    need: &["-mac.", "-mac-", "macos", "darwin", "osx", ".dmg", ".pkg", "apple", "universal"],
};
const LINUX_MARKS: OsMarks = OsMarks {
    foreign: &[
        "windows", "win64", "win32", "-win", "win-", "msvc", ".exe", ".msi", "macos", "darwin",
        "osx", ".dmg", ".pkg", "android", "ios",
    ],
    need: &["linux", "ubuntu", "debian", "fedora", "appimage", "flatpak", ".deb", ".rpm", ".tar"],
};

// Arch markers: a hit scores +2; `arch_compat` marks 32-bit intel
// builds that still run on x86_64 (WoW64/multilib) at +1 — below a
// native arch marker but above an unmarked sibling.
const X64_HIT: &[&str] = &["x64", "x86_64", "amd64"];
const X64_COMPAT: &[&str] = &["i386", "i686", "-x86.", "-x86-", "x86-32"];
const ARM64_HIT: &[&str] = &["arm64", "aarch64"];

// `cfg!` (not `#[cfg]`) keeps every table referenced on every host —
// a per-OS `#[cfg]` const would dead-code its siblings into warnings.
const HOST_MARKS: OsMarks = if cfg!(windows) {
    WINDOWS_MARKS
} else if cfg!(target_os = "macos") {
    MACOS_MARKS
} else {
    LINUX_MARKS
};

const ARCH_HIT: &[&str] = if cfg!(target_arch = "x86_64") {
    X64_HIT
} else if cfg!(target_arch = "aarch64") {
    ARM64_HIT
} else {
    &[]
};
const ARCH_COMPAT: &[&str] = if cfg!(target_arch = "x86_64") { X64_COMPAT } else { &[] };

fn pick_os_asset(assets: &[serde_json::Value]) -> Option<String> {
    pick_asset(assets, &HOST_MARKS, ARCH_HIT, ARCH_COMPAT)
}

/// The matcher behind `pick_os_asset`, with the host tables as
/// parameters so tests exercise every OS's picking on any host.
fn pick_asset(
    assets: &[serde_json::Value],
    marks: &OsMarks,
    arch_hit: &[&str],
    arch_compat: &[&str],
) -> Option<String> {
    // Junk + other-OS markers — rejected on every host.
    const JUNK: &[&str] = &[
        "server-", "-lsp-", "symbols", ".sig", ".sha", "checksum", "source", "-src", "debug", ".pdb", ".txt",
        ".json",
    ];

    // The target may differ from the host running the asset picker tests.
    let arch = if arch_hit == X64_HIT { "x86_64" }
        else if arch_hit == ARM64_HIT { "aarch64" } else { "" };
    let mut best: Option<(i32, &str)> = None;
    for a in assets {
        let Some(n) = a.get("name").and_then(|v| v.as_str()).map(str::to_lowercase) else {
            continue;
        };
        let Some(url) = a.get("browser_download_url").and_then(|v| v.as_str()) else {
            continue;
        };
        if (!is_archive(&n) && (n.contains("setup") || n.contains("installer"))) || !releases::binary(&n) || JUNK.iter().any(|m| n.contains(m)) || marks.foreign.iter().any(|m| n.contains(m)) {
            continue;
        }
        if !crate::emulation::emu_dl::arch_matches(&n, arch) {
            continue;
        }
        // An explicit host-OS marker is required — a foreign x64
        // tarball otherwise scores just as well as our build.
        if !marks.need.iter().any(|m| n.contains(m)) {
            continue;
        }
        let mut score = if ["flatpak", "setup", "installer", "launcher"].iter().any(|m| n.contains(m)) { -4 } else { 0 };
        if arch_hit.iter().any(|m| n.contains(m)) {
            score += 2;
        }
        // 32-bit intel builds run on x86_64 too — below the x64
        // score but above an unmarked sibling.
        if arch_compat.iter().any(|m| n.contains(m)) {
            score += 1;
        }
        if n.ends_with(".zip") || n.ends_with(".7z") {
            score += 1;
        }
        if score > best.map(|(s, _)| s).unwrap_or(i32::MIN) {
            best = Some((score, url));
        }
    }
    best.map(|(_, u)| u.to_string())
}

/// The release to install from a `/releases` listing (newest
/// first): newest non-draft STABLE wins; only when no stable entry
/// exists does a prerelease qualify — prerelease-only repos like
/// recvx-enhanced-port 404 `releases/latest` but still list here.
/// Drafts are never install candidates.
fn pick_release(arr: &[serde_json::Value]) -> Option<&serde_json::Value> {
    let flag = |r: &serde_json::Value, key: &str| {
        r.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
    };
    arr.iter()
        .find(|r| !flag(r, "draft") && !flag(r, "prerelease"))
        .or_else(|| arr.iter().find(|r| !flag(r, "draft")))
}

/// Whether a downloaded asset is an archive we can extract —
/// `extract_archive` covers zip/7z and the tar family; anything
/// else (a bare .exe, an AppImage-less binary) is copied as-is.
fn is_archive(name: &str) -> bool {
    let n = name.to_lowercase();
    [
        ".zip", ".7z", ".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.zst",
    ]
    .iter()
    .any(|e| n.ends_with(e))
}

/// Card label for the action button click path — kept separate so the
/// click handler and Enter share `activate`'s decision.
fn download_work(
    dl: &crate::emulation::emu_dl::Shared,
    e: &Entry,
) -> Result<String, String> {
    let agent = crate::emulation::emu_dl::agent();
    let first = match releases::pinned(&agent, e) {
        Ok(release) => match stage_asset(dl, &e.slug, &release) {
            Err(err) if err.contains("404") => err,
            result => return result,
        },
        Err(err) => err,
    };
    // Missing or renamed asset, older releases without hashes, or a stale tag.
    let rows = releases::github(&agent, &e.repo)
        .map_err(|err| format!("{} {} unavailable ({first}). Release lookup failed ({err}). Try Releases.", e.repo, e.version))?;
    let release = pick_release(&rows).ok_or("No published game build")?;
    stage_asset(dl, &e.slug, release)
}

fn stage_asset(
    dl: &crate::emulation::emu_dl::Shared,
    slug: &str,
    release: &serde_json::Value,
) -> Result<String, String> {
    let root = decomps_root().ok_or("Could not resolve the data directory")?;
    use crate::emulation::emu_dl;
    use sha2::{Digest, Sha256};
    let assets = release["assets"].as_array().ok_or("Release missing files")?;
    let url = pick_os_asset(assets).ok_or("No compatible build for this system")?;
    let file = assets.iter().find(|a| a["browser_download_url"] == url).ok_or("Missing asset")?;
    let name = file["name"].as_str().ok_or("Missing filename")?;
    if !is_archive(name) && (name.to_lowercase().contains("launcher") || name.to_lowercase().contains("flatpak"))
        || !url.starts_with("https://github.com/") || name.contains(['/', '\\', ':'])
        || !(is_archive(name) || name.to_ascii_lowercase().ends_with(if cfg!(windows) { ".exe" } else { ".appimage" })) {
        return Err("Manual installation required".into());
    }
    let stage = root.join("dl_tmp").join(format!("{}-{}-{}", slug, std::process::id(),
        chrono::Utc::now().timestamp_micros()));
    std::fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
    let result = (|| {
        let path = stage.join(name);
        let tag = release["tag_name"].as_str().ok_or("Missing release tag")?;
        let date = release["published_at"].as_str().ok_or("Missing release date")?;
        emu_dl::download(dl, &format!("Downloading {tag}..."), &url, &path)?;
        if let Some(expected) = file["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")) {
            let mut reader = std::fs::File::open(&path).map_err(|e| e.to_string())?;
            let mut hash = Sha256::new();
            use std::io::Read;
            let mut chunk = [0u8; 65536];
            loop {
                let n = reader.read(&mut chunk).map_err(|e| e.to_string())?;
                if n == 0 { break; }
                hash.update(&chunk[..n]);
            }
            let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
            if actual != expected { return Err("Release checksum mismatch".into()); }
        }
        let dest = install_dir(slug).ok_or("Missing install folder")?;
        emu_dl::set(dl, "Installing...", 0.);
        let unpacked = stage.join("package");
        std::fs::create_dir(&unpacked).map_err(|e| e.to_string())?;
        if is_archive(name) {
            emu_dl::extract_archive(&path, &unpacked)?;
        } else {
            std::fs::rename(&path, unpacked.join(name)).map_err(|e| e.to_string())?;
        }
        let src = emu_dl::normalize_root(&unpacked);
        if find_exes(&src).is_empty() {
            return Err("No runnable game found in this package".into());
        }
        emu_dl::copy_dir_contents(&src, &dest, "")?;
        std::fs::write(dest.join(MARKER), format!("{date}\n{tag}")).map_err(|e| e.to_string())?;
        emu_dl::set(dl, "Done", 1.);
        Ok(dest.to_string_lossy().into_owned())
    })();
    let _ = std::fs::remove_dir_all(stage);
    result
}

fn open_in_file_manager(dir: &Path) {
    let _ = if cfg!(windows) {
        std::process::Command::new("explorer").arg(dir).spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(dir).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(dir).spawn()
    };
}

/// Cache path for a project's box art — `Decomps/covers/<slug>.png`.
fn cover_cache(slug: &str) -> Option<PathBuf> {
    decomps_root().map(|d| d.join("covers").join(format!("{slug}.png")))
}

/// The cover worker: requests arrive per visible card, disk cache
/// first. A decomps.net `cover_url` fetches the thumb directly
/// (decode-validated); `boxart_bytes` on the search phrase is the
/// fallback when there's no direct URL or it 404s. The row's decode
/// pool owns pixels — the worker only reports whether a cover file
/// now exists so the view can `set_cover` the item.
fn cover_work(
    rx: mpsc::Receiver<(String, String, String, Option<PathBuf>)>,
    tx: mpsc::Sender<(String, bool)>,
    ctx: egui::Context,
) {
    while let Ok((slug, url, query, cache)) = rx.recv() {
        let bytes = if cache.as_ref().is_some_and(|f| f.is_file()) {
            None
        } else {
            (!url.is_empty())
                .then(|| crate::emulation::emu_meta::fetch_image(&url))
                .flatten()
                .or_else(|| {
                    (!query.is_empty())
                        .then(|| crate::emulation::emu_meta::boxart_bytes(&query))
                        .flatten()
                })
        };
        let ok = cache.as_ref().is_some_and(|f| f.is_file())
            || bytes
                .map(|b| {
                    if let Some(f) = &cache {
                        if let Some(d) = f.parent() {
                            let _ = std::fs::create_dir_all(d);
                        }
                        let _ = std::fs::write(f, &b);
                    }
                    true
                })
                .unwrap_or(false);
        if tx.send((slug, ok)).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

/// Contain-fit `iw`×`ih` inside `slot` (letterboxed, centered) —
/// box art isn't a uniform aspect, so the slot never crops.
fn fit_rect(slot: Rect, iw: f32, ih: f32) -> Rect {
    if iw <= 0.0 || ih <= 0.0 {
        return slot;
    }
    let k = (slot.width() / iw).min(slot.height() / ih);
    Rect::from_center_size(slot.center(), Vec2::new(iw * k, ih * k))
}

fn tab_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Decomp => "Decomps",
        Kind::Recomp => "Recomps",
        Kind::Disasm => "Disassemblies",
        Kind::Port => "Ports",
        Kind::Reimpl => "Reimplementations",
        Kind::Mod => "Mods",
        Kind::Tool => "Tools",
    }
}

/// The Re/Decompilation view: kind tabs + the shared item list over
/// black with the AES bottom band — same geometry as the emulation
/// view, and the list itself IS the emulation/music `Carousel`.
pub fn view(
    ui: &mut egui::Ui,
    content: Rect,
    alpha: f32,
    interactive: bool,
    view: &mut DecompView,
    emu_cfg: &mut settings::Emulation,
    cfg: &settings::Carousel,
    s: f32,
) {
    if !view.downloads.is_empty() && view.library.is_empty() {
        view.library = emu_cfg.games.values().flatten().map(PathBuf::from).collect();
    }
    view.pump(ui.ctx());

    let band_h = if view.session.is_some() { crate::TRANSPORT_BAND_H * s } else { 0. };
    let band = Rect::from_min_max(
        Pos2::new(content.min.x, content.max.y - band_h),
        content.max,
    );
    let upper = Rect::from_min_max(content.min, Pos2::new(content.max.x, band.min.y));
    let painter = ui.painter().clone();

    painter.rect_filled(upper, 0.0, crate::GRID_BG.gamma_multiply(alpha));

    // Uninstall worker — completion refreshes the stamp cache and
    // surfaces the result as the status notice (UI never blocked:
    // remove_dir_all ran on the thread).
    if let Some(rx) = &view.uninstall_rx {
        match rx.try_recv() {
            Ok((slug, res)) => {
                view.uninstall_rx = None;
                view.uninstalling.remove(&slug);
                view.refresh_installed();
                view.notice = Some(match res {
                    Ok(()) => format!("Uninstalled {slug}"),
                    Err(e) => format!("Uninstall failed: {e}"),
                });
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                view.uninstall_rx = None;
                view.uninstalling.clear();
            }
        }
    }
    // The view's render options — a fixed "DECOMP" slot in the same
    // per-section `cfg.render` map the emulation view uses (loaded
    // once; the settings panel edits the live copy afterwards).
    if !view.render_loaded {
        view.render_loaded = true;
        view.render = emu_cfg
            .render
            .get("DECOMP")
            .cloned()
            .unwrap_or_default();
    }
    // Favorites + per-slug exe choices hydrate once the same way —
    // DecompView::new runs before cfg is in scope, and the
    // view-owned copies are what every play/menu path reads.
    if !view.persisted_loaded {
        view.persisted_loaded = true;
        view.favorites = emu_cfg.decomp_favorites.iter().cloned().collect();
        view.bins = emu_cfg.decomp_bins.clone();
        view.recent = emu_cfg.decomp_recent.clone();
        view.latest_seen = emu_cfg.decomp_latest_seen.clone();

    }
    // Write-through — a favorite toggle or a picker save lands in
    // cfg and flags the save like the layout/render writes do.
    if view.favorites_dirty {
        view.favorites_dirty = false;
        emu_cfg.decomp_recent = view.recent.clone();
        emu_cfg.decomp_latest_seen = view.latest_seen.clone();
        emu_cfg.decomp_favorites = view.favorites.iter().cloned().collect();
        view.settings_dirty = true;
    }
    if view.bins_dirty {
        view.bins_dirty = false;
        emu_cfg.decomp_bins = view.bins.clone();
        view.settings_dirty = true;
    }
    // Live render options → the capture thread's swizzle reads these
    // atomics each frame, so panel edits land on the very next
    // captured frame (same push the emulation view does).
    if let Some(session) = &view.session {
        use std::sync::atomic::Ordering::Relaxed;
        let r = session.render();
        r.brightness.store(view.render.brightness.to_bits(), Relaxed);
        r.saturation.store(view.render.saturation.to_bits(), Relaxed);
        let [tr, tg, tb] = view.render.tint;
        r.tint
            .store((tr as u32) << 16 | (tg as u32) << 8 | tb as u32, Relaxed);
    }
    // Write-through — the DECOMP slot persists like the per-section
    // SectionSettings do.
    if view.render_dirty {
        view.render_dirty = false;
        emu_cfg.render.insert("DECOMP".into(), view.render.clone());
        emu_cfg.stats = Some(view.render.stats());
        view.settings_dirty = true;
    } else if let Some(st) = emu_cfg.stats {
        // Changed in the emulation view: the overlay options are app-wide.
        view.render.apply_stats(&st);
    }
    // DisableVSync — the presentation is repaint-driven, so the
    // equivalent is a continuous repaint while the capture shows:
    // frames present at display rate regardless of arrival timing.
    if view.render.disable_vsync && view.session.is_some() && !view.viewport_dismissed {
        ui.ctx().request_repaint();
    }

    // SelectedCaptureAspectRatio is display-side only — the saved
    // aspect_key folds into frame_dest_uv's dest/crop each draw; the
    // game window is never resized (same hidden-renderer-dies
    // failure as the emulation view's old resize path).
    // The opaque capture layer fades in/out over the grid — 0.3s,
    // same duration as the emulation view.
    let cap_target = view.session.is_some() && !view.viewport_dismissed;
    let dt = ui.ctx().input(|i| i.stable_dt).min(0.1);
    let before = view.cap_t;
    view.cap_t = (view.cap_t + if cap_target { dt / 0.3 } else { -dt / 0.3 }).clamp(0.0, 1.0);
    let cap_a = crate::ease_in_out_cubic(view.cap_t);
    if view.cap_t > 0.0 || view.cap_t != before {
        ui.ctx().request_repaint();
    } else if view.session.is_some() {
        // Hidden session — only poll occasionally for exit.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(250));
    }
    if view.session.is_none() && view.cap_t <= 0.0 {
        view.frame_tex = None;
        view.gpu_cap = None;
        view.frame_seq = 0;
        view.slot_seq = 0;
        view.frame_buf = Vec::new();
    }

    // Game-fullscreen rides on the app's real fullscreen window mode
    // (same contract as the emulation view): entering sends
    // Fullscreen(true), leaving restores the previous
    // windowed/maximized state — but only when we drove it.
    let (win_fs, win_max) = ui.ctx().input(|i| {
        (
            i.viewport().fullscreen.unwrap_or(false),
            i.viewport().maximized.unwrap_or(false),
        )
    });
    if view.game_fs && !win_fs && !view.fs_drove {
        view.fs_drove = true;
        view.fs_seen = false;
        view.fs_prev_max = win_max;
        // set_fullscreen pairs Fullscreen with Decorations(false) —
        // the bare command leaves winit's 1px shadow inset.
        crate::set_fullscreen(ui.ctx(), true);
    }
    if view.fs_drove && win_fs {
        view.fs_seen = true;
    }
    if view.fs_drove && view.fs_seen && !win_fs {
        view.fs_drove = false;
        view.fs_seen = false;
        view.game_fs = false;
    }
    if !view.game_fs && view.fs_drove && win_fs {
        view.fs_drove = false;
        view.fs_seen = false;
        crate::set_fullscreen(ui.ctx(), false);
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::Maximized(view.fs_prev_max));
    }
    let fs = view.game_fs && win_fs && view.session.is_some() && !view.viewport_dismissed;
    let pres_target = if fs { content } else { upper };
    // Presentation motion: the rect follows its target 1:1; a
    // fullscreen flip engages a fixed 0.45s cubic tween (same
    // profile the emulation view uses).
    {
        if !view.pres_anim.is_finite() {
            view.pres_anim = pres_target;
            view.pres_fs = fs;
            view.pres_t = 1.0;
        }
        if fs != view.pres_fs {
            view.pres_fs = fs;
            view.pres_from = view.pres_anim;
            view.pres_t = 0.0;
        }
        if view.pres_t < 1.0 {
            view.pres_t = (view.pres_t + dt / 0.45).min(1.0);
            let e = crate::ease_in_out_cubic(view.pres_t);
            view.pres_anim = if view.pres_t < 1.0 {
                crate::emulation::lerp_rect(view.pres_from, pres_target, e)
            } else {
                pres_target
            };
            ui.ctx().request_repaint();
        } else {
            view.pres_anim = pres_target;
        }
    }
    let pres_rect = view.pres_anim;
    // Hide the OS cursor while the game owns the screen — except
    // while the input tunnel needs a pointer to aim with.
    let want_hidden = fs && !view.input_tun;
    if want_hidden {
        ui.ctx().set_cursor_icon(egui::CursorIcon::None);
    }
    if want_hidden != view.cursor_hidden {
        view.cursor_hidden = want_hidden;
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::CursorVisible(!want_hidden));
    }
    // The grid/pane stay mounted under the capture layer — painted
    // only while the layer is translucent, interactive only once
    // it's mostly faded out.
    let covered = cap_a >= 0.999;
    // A Play click can open the picker midway through painting Details.
    // Switch on a frame boundary so the two panels never overlap.
    let picking = view.exe_prompt.is_some();
    let content_interactive = interactive && cap_a < 0.5 && !picking;
    // In game-fullscreen the chrome (band, search, tabs) is not
    // painted at all.
    let chrome_hidden = fs && cap_a > 0.5;
    // A pill left open when Play fired would keep eating keys under
    // the capture layer — close it as the layer takes over.
    if covered && view.search.is_open() {
        view.search.close(ui.ctx());
    }

    let reveal = crate::ease_in_out_cubic(ui.ctx().animate_bool_with_time(
        ui.scope_id().with("projects-platforms-open"), view.platforms_open, 0.55,
    ));
    let (work, strip, tiles) = browser::platform_layout(upper, s, reveal);
    if !covered {
        browser::strip(ui, view, strip, tiles, reveal, &mut emu_cfg.decomp_layout_mode,
            alpha, content_interactive, s);
    }
    let mode = match emu_cfg.decomp_layout_mode {
        1 => Mode::VerticalGrid,
        2 => Mode::HorizontalGrid,
        3 => Mode::TextList,
        _ => Mode::Carousel,
    };
    let side = mode != Mode::Carousel && work.width() > 970.*s;
    let heading = match view.tab {
        DecompTab::Recent => "Recently played".into(),
        DecompTab::Favorites => "Favorites".into(),
        DecompTab::Latest => "Latest".into(),
        DecompTab::Installed => "Installed".into(),
        DecompTab::Kind(k) => tab_label(k).into(),
        DecompTab::All if view.platforms.len()==1 => catalog::console_label(view.platforms.iter().next().unwrap()),
        _ => "All Projects".to_string(),
    };
    let top = if mode == Mode::Carousel && view.tab == DecompTab::All { 0. } else { 62.*s };
    if top > 0. && !covered {
        painter.text(work.min+Vec2::new(28.,32.)*s,Align2::LEFT_CENTER,
            &heading,crate::carousel::oxide::bold(&painter,30.*s),Color32::WHITE.gamma_multiply(alpha));
    }
    let flow = mode == Mode::Carousel;
    let viewport = Rect::from_min_max(work.min + Vec2::Y * top, work.max);
    let (grid,pane,card_scale) = if flow {
        browser::flow_layout(viewport, s)
    } else if side {
        let split = work.right()-work.width()*0.355;
        (Rect::from_min_max(work.min+Vec2::Y*top,Pos2::new(split,work.bottom())),
         Rect::from_min_max(Pos2::new(split,work.top()),work.max).shrink(16.*s), s)
    } else {
        let split = work.bottom()-(98.*s).min(work.height()*0.23);
        (Rect::from_min_max(work.min+Vec2::Y*top,Pos2::new(work.right(),split)),
         Rect::from_min_max(Pos2::new(work.left(),split),work.max), s)
    };
    let browse = content_interactive && !view.filter_open && !view.details && view.exe_prompt.is_none();

    // --- Filter drawer (EQ-style damped reveal) -------------------
    // The shelf is anchored at the footer separator — its top edge
    // lifts up over the info pane, which keeps its layout behind
    // the drawer, same as the audio view's EQ drawer.
    let filter_t = {
        let id = ui.scope_id().with("decomp-filter-drawer");
        let mut t = ui
            .ctx()
            .data_mut(|d| d.get_temp::<f32>(id))
            .unwrap_or(0.0);
        let target = if view.filter_open { 1.0 } else { 0.0 };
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
    // Never smaller than the pane — the open drawer covers the whole
    // selected-entry area, extending over the list only when the
    // options need more room.
    let drawer_full = filter_drawer_height(&painter, view, upper.width(), upper.height(), s)
        .max(160.*s)
        .min(upper.height());
    let drawer = Rect::from_min_max(
        Pos2::new(work.min.x, work.max.y - drawer_full * filter_t),
        work.max,
    );

    // Lazy cover fetches — the list reports which items are on
    // screen; the worker caches bytes to disk and `set_cover` swaps
    // the source into the row's decode pool when one lands.
    let featured = view.platform_tiles.iter().flat_map(|t| t.covers.iter().take(1))
        .filter_map(|src| match src {
            CoverSrc::File(f) => f.file_stem().map(PathBuf::from),
            _ => None,
        });
    for p in view.cards.onscreen_paths(&view.search.text).into_iter().chain(featured) {
        let slug = p.to_string_lossy().into_owned();
        if !view.cover_requested.insert(slug.clone())
            || cover_cache(&slug).is_some_and(|c| c.is_file())
        {
            continue;
        }
        if let Some(&ei) = view.slug_idx.get(&slug) {
            let e = &view.entries[ei];
            let _ = view
                .cover_req_tx
                .send((slug, e.cover_url.clone(), e.cover_q.clone(), cover_cache(&e.slug)));
        }
    }
    // Card status markers — the widget paints the dot + the download
    // strip: green installed, amber update, blue while downloading.
    {
        let installed = &view.installed;
        let remote = &view.remote;
        let dls = &view.downloads;
        view.cards.update_markers(&move |p| {
            let slug = p.to_string_lossy();
            if let Some(dl) = dls.get(slug.as_ref()) {
                let g = dl.lock().unwrap_or_else(|e| e.into_inner());
                return (
                    Some(Color32::from_rgb(70, 130, 200)),
                    Some(g.frac.clamp(0.0, 1.0)),
                );
            }
            let stamp = installed.get(slug.as_ref()).and_then(|s| s.as_deref());
            match card_action(stamp, remote.get(slug.as_ref())) {
                Action::Update => (Some(Color32::from_rgb(255, 190, 90)), None),
                Action::Open => (Some(Color32::from_rgb(120, 220, 120)), None),
                Action::Install => (None, None),
            }
        });
    }

    let focused = view.cards.focused_path(&view.search.text);
    // The card menu's "Uninstall" shows only on installed slugs —
    // the stamp cache is already fresh enough for menu state.
    view.cards.decomp_available = view.remote.iter()
        .filter(|(_,r)| r.err.is_none()).map(|(slug,_)| PathBuf::from(slug)).collect();
    view.cards.decomp_installed = view
        .installed
        .iter()
        .filter(|(_, s)| s.is_some())
        .map(|(slug, _)| PathBuf::from(slug))
        .collect();
    // "Remove from Favorites" vs "Add to" + the "Choose executables"
    // gate ride the same per-frame menu-state refresh.
    view.cards.decomp_favorites = view
        .favorites
        .iter()
        .map(PathBuf::from)
        .collect();
    view.cards.decomp_multiexe = view
        .installed_exes
        .iter()
        .filter(|(_, exes)| exes.len() > 1)
        .map(|(slug, _)| PathBuf::from(slug))
        .collect();
    // An opaque capture layer owns `upper` — skip the list draw and
    // its input entirely (it still runs underneath via `cap_t`'s
    // fade, same as the emulation view).
    // The artwork now has its own bounds. Retain the user's offset relative
    // to the old center, leaving a little room for the reflection.
    let mut card_cfg = cfg.clone();
    if flow {
        card_cfg.vertical_offset += 130.;
    }
    let action = if !covered {
        view.cards.ui(
            ui,
            // The caption and index use the full view. Only the covers use the shorter grid.
            if flow { viewport } else { grid },
            grid,
            &mut view.row,
            focused.as_deref(),
            false,
            &view.search.text,
            &card_cfg,
            mode,
            alpha,
            browse,
            false,
            card_scale,
        )
    } else {
        carousel::Action::None
    };
    match action {
        // Double-click / "Play" and "Install / Update" both resolve
        // to the entry's card action — Install→download, Update→
        // download, Open→launch.
        carousel::Action::Download(p) => {
            if let Some(&i) = view.slug_idx.get(p.to_string_lossy().as_ref()) {
                view.download(&view.entries[i].clone());
            }
        }
        carousel::Action::Play(p) => {
            view.activate_slug(&p.to_string_lossy());
        }
        carousel::Action::OpenFolder(p) => {
            if let Some(dir) = install_dir(&p.to_string_lossy()) {
                open_in_file_manager(&dir);
            }
        }
        carousel::Action::Uninstall(p) => {
            let slug = p.to_string_lossy().into_owned();
            if let Some(&i) = view.slug_idx.get(&slug) {
                let e = view.entries[i].clone();
                view.request_uninstall(&e);
            }
        }
        carousel::Action::Favorite(p) => {
            view.toggle_favorite(&p.to_string_lossy());
        }
        carousel::Action::ChooseExe(p) => {
            let slug = p.to_string_lossy().into_owned();
            if let Some(&i) = view.slug_idx.get(&slug) {
                let e = view.entries[i].clone();
                if let Some(dir) = install_dir(&slug) {
                    view.edit_executables(&e, &dir);
                }
            }
        }
        // The catalog menu's "Refresh catalog" reuses the ROM menu's
        // "Scan Folder" slot.
        carousel::Action::ScanFolder => view.check_updates(ui.ctx()),
        _ => {}
    }
    if !covered {
        let sel_idx = view.cards.focused_path(&view.search.text)
            .as_deref()
            .and_then(|p| view.slug_idx.get(&*p.to_string_lossy()).copied());
        if !view.details && !picking {
            browser::panel(ui,view,pane,sel_idx,side,flow,alpha,browse,s);
        }
        if sel_idx.is_none() {
            let msg = if view.catalog_loading { "Checking releases..." } else if view.tab == DecompTab::Recent {
                "Play a project to see it here"
            } else if view.tab == DecompTab::Favorites { "Right-click a project to add a favorite" }
            else { "No matching projects" };
            painter.text(grid.center(),Align2::CENTER_CENTER,msg,FontId::proportional(24.*s), Color32::LIGHT_GRAY.gamma_multiply(alpha));
        }
        if view.details && !picking {
            let (overlay, size) = project_panel(&painter, work, s, alpha);
            info_pane(ui,overlay,view,sel_idx,alpha,content_interactive,size);
            if project_close(ui, overlay, size, alpha) && content_interactive {
                view.details = false;
            }
        }

        // The drawer paints last, over the pane — it slides up from the
        // footer separator and covers whatever sits behind it.
        if filter_t > 0.001 {
            painter.rect_filled(drawer, 0.0, crate::BAND_BG.gamma_multiply(alpha));
            painter.hline(
                drawer.min.x..=drawer.max.x,
                drawer.min.y,
                Stroke::new(
                    s.max(1.0),
                    Color32::from_white_alpha((51.0 * alpha) as u8),
                ),
            );
            filter_drawer(ui, &painter, drawer, drawer_full, view, alpha, content_interactive, s);
        }

        // The item search pill — docked in the top-right corner with a
        // small top/right margin so the cards never slide under it.
        // Same top margin as the tab bar — the two align on one row.
        if ui.max_rect().width() < 850.*s {
            view.search.ui(ui,content.right()-18.*s,upper.top()+24.*s,"Search projects",
                true,false,alpha,browse,s);
        }
    }

    if view.cap_t > 0.0 {
        draw_capture(ui, &painter, pres_rect, pres_target, view, alpha * cap_a, s);
    }
    // The input tunnel — while it owns the session, pointer/key
    // events inside the frame rect PostMessage to the hidden game
    // window so its own UI is reachable. Esc releases it (the global
    // chain runs after — the forward loop never sends Escape).
    crate::emulation::tunnel_input(
        ui,
        view.session.as_ref(),
        crate::emulation::TunIo {
            on: &mut view.input_tun,
            forward_pointer: true,
            map: view.tun_map,
            frame: view
                .frame_tex
                .as_ref()
                .map(|t| (t.size()[0] as f64, t.size()[1] as f64)),
            buttons: &mut view.tun_buttons,
            mods: &mut view.tun_mods,
            sent: &mut view.tun_sent,
            dbg: &mut view.tun_dbg,
        },
        interactive && cap_a > 0.5,
    );
    // Click/double-click/context gestures ride the capture rect — a
    // double-click toggles game-fullscreen, the right-click menu
    // mirrors the band's session controls (same shape as the
    // emulation view's capture gestures).
    if view.session.is_some() && cap_a > 0.5 {
        let cap =
            ui.interact(pres_rect, ui.scope_id().with("decomp-capture"), Sense::click());
        if cap.double_clicked() && !view.input_tun {
            view.toggle_fullscreen();
        }
        let mut close_game = false;
        cap.context_menu(|ui| {
            if ui
                .button(if view.game_fs {
                    "Exit Fullscreen"
                } else {
                    "Fullscreen"
                })
                .clicked()
            {
                view.toggle_fullscreen();
                ui.close();
            }
            // SetCaptureAspectRatio — resizes the game window so the
            // capture's native aspect changes; saved to the DECOMP
            // render slot like the per-section emu one.
            ui.menu_button("Aspect Ratio", |ui| {
                for (key, label) in [
                    ("handler", "Handler Default"),
                    ("4:3", "4:3"),
                    ("16:9", "16:9"),
                    ("21:9", "21:9"),
                    ("32:9", "32:9"),
                    ("1:1", "1:1"),
                ] {
                    if ui
                        .selectable_label(view.render.aspect_key == key, label)
                        .clicked()
                    {
                        if view.render.aspect_key != key {
                            view.render.aspect_key = key.to_string();
                            view.render_dirty = true;
                        }
                        ui.close();
                    }
                }
            });
            // The capture shader, switchable while playing (saved to
            // the DECOMP render slot like the panel's Shader list).
            if crate::emulation::shader_menu(ui, view.cap_shader.as_ref(), &mut view.render.shader) {
                view.render_dirty = true;
            }
            if ui.button("Close Game").clicked() {
                close_game = true;
                ui.close();
            }
        });
        if close_game {
            view.request_close();
        }
    }

    // --- Capture render-options panel (the settings overlay) ------
    // Same RenderOptionsOverlay the emulation view shows — slides in
    // from the right over the item area; band + pane chrome stay.
    if !chrome_hidden {
        let item_area = Rect::from_min_max(content.min, Pos2::new(content.max.x, band.min.y));
        if crate::emulation::render_panel(
            ui,
            &mut view.render_open,
            &mut view.render,
            view.session.is_some(),
            view.cap_shader.as_ref(),
            crate::emulation::PanelRows::default(),
            item_area,
            alpha,
            interactive,
            s,
        ) {
            view.render_dirty = true;
        }
    }

    // Running project controls remain independent of the platform toolbar.
    if !chrome_hidden && view.session.is_some() {
    painter.rect_filled(band,0.,crate::BAND_BG.gamma_multiply(alpha));
    let cy = band.center().y;
    painter.text(band.left_center()+Vec2::X*26.*s,Align2::LEFT_CENTER,
        crate::ellipsize(&painter,&view.session_name,&FontId::proportional(23.*s),band.width()*0.33),
        FontId::proportional(23.*s),Color32::WHITE.gamma_multiply(alpha));
    let mut toggle_viewport = false;
    let mut toggle_pause = false;
    let mut toggle_tun = false;
    let mut close_game = false;
    if let Some(session) = &view.session {
        let pc = band.center();

        let vp = Rect::from_center_size(
            Pos2::new(pc.x - 110.0 * s, cy),
            Vec2::splat(60.0 * s),
        );
        let r = if interactive {
            ui.interact(vp, ui.scope_id().with("decomp-viewport"), Sense::click())
        } else {
            ui.interact(vp, ui.scope_id().with("decomp-viewport"), Sense::hover())
        }
        .on_hover_text(if view.viewport_dismissed {
            "Back to Game"
        } else {
            "Switch to List"
        });
        toggle_viewport = r.clicked();
        if r.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        crate::transport::icon_game_view(&painter, crate::transport::toolbar_glyph(vp, s), !view.viewport_dismissed, alpha);

        let pp = Rect::from_center_size(pc, Vec2::splat(80.0 * s));
        let r = if interactive {
            ui.interact(pp, ui.scope_id().with("decomp-pause"), Sense::click())
        } else {
            ui.interact(pp, ui.scope_id().with("decomp-pause"), Sense::hover())
        }
        .on_hover_text(if session.is_paused() {
            "Resume Game"
        } else {
            "Pause Game"
        });
        toggle_pause = r.clicked();
        if r.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        crate::transport::icon_play(&painter, pp, !session.is_paused(), alpha);

        // Input tunnel — while lit, clicks/keys inside the frame
        // reach the game's hidden window so its own dialogs are
        // usable in the captured stream. On Linux the same applies
        // when the session runs embedded in the nested compositor —
        // an external-window fallback owns its input itself.
        let tun_ok = if cfg!(windows) {
            true
        } else {
            session.embedded()
        };
        if tun_ok {
            let tb = Rect::from_center_size(
                Pos2::new(pc.x + 110.0 * s, cy),
                Vec2::splat(60.0 * s),
            );
            let r = if interactive {
                ui.interact(tb, ui.scope_id().with("decomp-tun"), Sense::click())
            } else {
                ui.interact(tb, ui.scope_id().with("decomp-tun"), Sense::hover())
            }
            .on_hover_text(if view.input_tun {
                "Stop Controlling Game (Esc)"
            } else {
                "Control Game — clicks and keys reach the game"
            });
            toggle_tun = r.clicked();
            if r.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            crate::transport::icon_pointer(&painter, tb, view.input_tun, alpha);
        }

        let pw = Rect::from_center_size(
            Pos2::new(band.max.x - 230.0 * s, cy),
            Vec2::splat(60.0 * s),
        );
        let r = if interactive {
            ui.interact(pw, ui.scope_id().with("decomp-close"), Sense::click())
        } else {
            ui.interact(pw, ui.scope_id().with("decomp-close"), Sense::hover())
        }
        .on_hover_text("Close Game");
        close_game = r.clicked();
        if r.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        // Same 10px inset the filter/layout glyphs get — the power
        // arc fills its canvas edge-to-edge, so an unshrunk box
        // reads oversized next to them.
        crate::transport::icon_power(&painter, crate::transport::toolbar_glyph(pw, s), alpha);

        // Capture-settings toggle (Lacrima's ToggleRenderOptions) —
        // the sliders glyph between close and the filter icon,
        // same cluster order as the emulation band.
        let rb = Rect::from_center_size(
            Pos2::new(band.max.x - 170.0 * s, cy),
            Vec2::splat(60.0 * s),
        );
        let r = if interactive {
            ui.interact(rb, ui.scope_id().with("decomp-render"), Sense::click())
        } else {
            ui.interact(rb, ui.scope_id().with("decomp-render"), Sense::hover())
        }
        .on_hover_text("Render Settings");
        if r.clicked() {
            view.render_open = !view.render_open;
        }
        if r.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        crate::transport::icon_sliders(
            &painter,
            crate::transport::toolbar_glyph(rb, s),
            view.render_open,
            alpha,
        );
    }
    if toggle_viewport {
        view.toggle_viewport();
    }
    if toggle_pause {
        if let Some(session) = &view.session {
            session.set_paused(!session.is_paused());
        }
    }
    if toggle_tun {
        view.toggle_input_tunnel();
    }
    if close_game {
        view.request_close();
    }
    }

    if !picking {
        if view.exe_prompt.is_some() { ui.ctx().request_repaint(); }
        return;
    }
    let Some(slug) = view.exe_prompt.as_ref().map(|pk| pk.slug.clone()) else { return };
    ui.interact(content, ui.scope_id().with("decomp-pick-scrim"), Sense::click());
    let (panel, k) = project_panel(&painter, if covered {content} else {work}, s, alpha);
    let slot = project_cover(ui, view, &slug, panel, k, alpha);
    let mut picker_out = 0u8;
    if let Some(pk) = view.exe_prompt.as_mut() {
        use crate::carousel::oxide::bold;
        let x = slot.right() + 36.*k;
        let width = panel.right() - 42.*k - x;
        let at = |y: f32| Pos2::new(x, panel.top() + y*k);
        let muted = Color32::from_rgb(195,216,236).gamma_multiply(alpha);
        painter.text(at(64.), Align2::LEFT_CENTER, "Choose executables", bold(&painter,29.*k),
            Color32::WHITE.gamma_multiply(alpha));
        let font = FontId::proportional(20.*k);
        let title = crate::ellipsize(&painter,&pk.name,&font,width);
        painter.text(at(102.),Align2::LEFT_CENTER,title,font,muted);
        for (y, label) in [(154., "Play executable"),(251., "Launcher executable (optional)")] {
            painter.text(at(y),Align2::LEFT_CENTER,label,bold(&painter,18.*k),muted);
        }
        let field = |y| Rect::from_min_size(at(y),Vec2::new(width,47.*k));
        let rel = |p: &Path| rel_exe(&pk.dir,p);
        let play = rel(&pk.exes[pk.play_idx]);
        crate::emulation::ice_combo(ui,field(175.),k,"decomp-pick-play",&play,|ui| {
            for (i,p) in pk.exes.iter().enumerate() {
                ui.selectable_value(&mut pk.play_idx,i,rel(p));
            }
        }).on_hover_text(play);
        let launcher = pk.launcher_idx.map(|i|rel(&pk.exes[i])).unwrap_or_else(||"None".into());
        crate::emulation::ice_combo(ui,field(272.),k,"decomp-pick-launcher",&launcher,|ui| {
            ui.selectable_value(&mut pk.launcher_idx,None,"None");
            for (i,p) in pk.exes.iter().enumerate() {
                ui.selectable_value(&mut pk.launcher_idx,Some(i),rel(p));
            }
        }).on_hover_text(launcher);
        let save = Rect::from_min_size(at(357.),Vec2::new(188.,49.)*k);
        let cancel = save.translate(Vec2::X*200.*k);
        if pane_button(ui,&painter,save,"pick-save","Save",true,interactive,alpha,k) {
            picker_out = 1;
        }
        if pane_button(ui,&painter,cancel,"pick-cancel","Cancel",true,interactive,alpha,k)
            || (project_close(ui,panel,k,alpha) && interactive) {
            picker_out = 2;
        }
    }
    match picker_out {
        1 => {
            if let Some(pk) = view.exe_prompt.take() {
                view.picker_apply(pk);
            }
        }
        2 => view.exe_prompt = None,
        _ => {}
    }
}


// ---- Capture presentation --------------------------------------------------

/// The capture presentation layer — the same form the emulation
/// view's `draw_session` uses: an opaque black backing (never a
/// compositor hole), the newest WGC frame aspect-fit with the
/// near-fill crop glide, and a centered status line while the game
/// window resolves. No letterbox art, pillar crop, stretch setting
/// or tunnel — decomp games render at the window's own aspect.
fn draw_capture(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    rect: Rect,
    target: Rect,
    view: &mut DecompView,
    alpha: f32,
    s: f32,
) {
    painter.rect_filled(rect, 0.0, Color32::BLACK.gamma_multiply(alpha));

    if let Some(cs) = &mut view.cap_shader { cs.prepare_art(); }
    let Some(session) = &view.session else {
        view.tun_map = None;
        // Session ended — the last frame (if any) still fades out.
        // The imported GPU ring stays alive (its wgpu textures hold
        // the shared allocation) so the zero-copy path fades too.
        let (fw, fh) = if let Some(g) = &view.gpu_cap {
            (g.size[0] as usize, g.size[1] as usize)
        } else if let Some(t) = &view.frame_tex {
            (t.size()[0], t.size()[1])
        } else {
            return;
        };
        // Session gone — keep the last client crop so the fade doesn't
        // flash window chrome back for a few frames.
        let (cw, ch, cu) = view
            .client_uv
            .map(|r| {
                (
                    ((r.width() * fw as f32).max(1.0)) as usize,
                    ((r.height() * fh as f32).max(1.0)) as usize,
                    Some(r),
                )
            })
            .unwrap_or((fw, fh, None));
        let (dest, uv0) = crate::emulation::frame_dest_uv(
            rect,
            cw,
            ch,
            view.crop_t,
            view.render.stretch,
            view.fx.pillar_cur,
            crate::emulation::aspect_ratio_of(&view.render.aspect_key),
            0.0,
        );
        let uv = cu.map(|sub| crate::emulation::uv_in_frame(sub, uv0)).unwrap_or(uv0);
        let seq = view.frame_seq;
        let adjust = crate::emulation::render_adjust(&view.render);
        let cb = view
            .gpu_cap
            .as_ref()
            .map(|gc| {
                (
                    gc.bgs[(seq % 3) as usize].clone(),
                    gc.fence.clone(),
                    gc.size,
                )
            })
            .and_then(|(bg, fence, size)| {
                view.cap_shader.as_mut().and_then(|cs| {
                    cs.callback_gpu(
                        &view.render.shader,
                        dest,
                        uv,
                        alpha,
                        size,
                        seq as f32,
                        ui.ctx().pixels_per_point(),
                        bg,
                        // The writer is gone — the fence was already
                        // signaled, but the wait is cheap + strictly
                        // correct cross-API ordering.
                        Some((fence, seq)),
                        adjust,
                    )
                })
            });
        match cb {
            Some(cb) => {
                painter.add(eframe::egui_wgpu::Callback::new_paint_callback(dest, cb));
            }
            None => {
                if let Some(tex) = &view.frame_tex {
                    painter.image(tex.id(), dest, uv, Color32::WHITE.gamma_multiply(alpha));
                }
            }
        }
        return;
    };
    let status = session.status();
    let game_name = view.session_name.clone();
    // Remove-side-pillars gates the frame's bar detection (no
    // letterbox-art fill here — decomp entries have no .meta art).
    let pillar_active = view.render.remove_pillars;

    // Zero-copy import — the capture publishes a new ring generation
    // on every size change; a failed import pins the session to the
    // CPU mirror until a new generation appears. The capture side's
    // own failure (no ring at all) surfaces the same way.
    if view.gpu_err.is_none() {
        if let Some(e) = session
            .gpu_state()
            .err
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            view.gpu_err = Some(e);
        }
    }
    if view.cap_shader.is_some() {
        let share = session
            .gpu_state()
            .share
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(share) = share {
            if view.gpu_cap.as_ref().map(|g| g.generation) != Some(share.generation)
                && view.gpu_failed_gen != share.generation
            {
                match view.cap_shader.as_mut().map(|cs| cs.import_share(&share)) {
                    Some(Ok(r)) => {
                        view.gpu_cap = Some(r);
                        view.gpu_failed_gen = 0;
                        view.gpu_err = None;
                    }
                    Some(Err(e)) => {
                        view.gpu_failed_gen = share.generation;
                        view.gpu_err = Some(e);
                    }
                    None => {}
                }
            }
        }
    }
    // The capture's CPU readback only earns its keep when something
    // actually needs pixels there — display on the mirror path, or
    // pillarbox detection.
    session
        .render()
        .want_cpu
        .store(pillar_active || view.gpu_cap.is_none(), Ordering::Relaxed);

    // Pull the newest captured frame — on the zero-copy path only
    // the ring seq matters (stats + shader FrameCount); on the CPU
    // mirror the slot's pixels are swapped in and uploaded. Skipped
    // while the layer is fully faded out so a dismissed capture
    // doesn't burn uploads.
    if alpha > 0.02 {
        let gpu_live = view.gpu_cap.is_some();
        let mut new_seq: Option<u64> = None;
        // The CPU slot is consumed when the display needs its pixels
        // (mirror path) or pillarbox detection does.
        if !gpu_live || pillar_active {
            // Swap the frame into `frame_buf` — the slot gets the old
            // buffer back so the capture thread's scratch<->slot
            // ping-pong stays allocation-free.
            let mut slot = session.frames().lock().unwrap_or_else(|p| p.into_inner());
            if slot.seq != view.slot_seq
                && slot.w > 0
                && slot.h > 0
                && slot.rgba.len() == slot.w * slot.h * 4
            {
                let (w, h) = (slot.w, slot.h);
                std::mem::swap(&mut slot.rgba, &mut view.frame_buf);
                let seq = slot.seq;
                drop(slot);
                view.slot_seq = seq;
                if !gpu_live {
                    let img = egui::ColorImage {
                        size: [w, h],
                        source_size: Vec2::new(w as f32, h as f32),
                        // Opaque frames — premult == unmult.
                        pixels: bytemuck::cast_slice::<u8, egui::Color32>(&view.frame_buf)
                            .to_vec(),
                    };
                    match &mut view.frame_tex {
                        Some(tex) if tex.size() == [w, h] => {
                            tex.set(img, egui::TextureOptions::LINEAR)
                        }
                        _ => {
                            view.frame_tex = Some(crate::shared_tex::load_tex(
                                ui.ctx(),
                                "decomp-capture",
                                img,
                                egui::TextureOptions::LINEAR,
                            ));
                        }
                    }
                    // The GPU shader path samples its own texture —
                    // upload the same frame straight from the staging
                    // buffer (dedup'd by seq inside).
                    if !view.render.shader.is_empty() {
                        if let Some(cs) = &mut view.cap_shader {
                            cs.upload_frame(seq, &view.frame_buf, w as u32, h as u32);
                        }
                    }
                    new_seq = Some(seq);
                }
                // Remove-side-pillars: bar detection on the mirrored
                // pixels + the 6-stable-frame debounce (no locked
                // per-ROM crop — decomp entries have no .meta).
                if pillar_active {
                    crate::emulation::fx_pillar_detect(&mut view.fx, &view.frame_buf, w, h);
                }
            }
        }
        // Zero-copy path — the ring's signaled seq IS the frame
        // counter (and the fence value to wait on before sampling).
        if gpu_live {
            let seq = session.gpu_state().seq.load(Ordering::Acquire);
            if seq != view.frame_seq {
                new_seq = Some(seq);
            }
        }
        if let Some(seq) = new_seq {
            // Stats-overlay bookkeeping — capture fps + the rolling
            // frametime ring. The fps delta is measured on the
            // producer's `arrived` counter, which also counts frames
            // the drain skipped for a newer one.
            let a = session.gpu_state().arrived.load(Ordering::Acquire);
            let arrived = a.saturating_sub(view.fx.stats_seq).clamp(1, 64);
            view.fx.stats_seq = a;
            view.frame_seq = seq;
            crate::emulation::fx_stats_tick(&mut view.fx, arrived);
        }
    }

    // Ease the aspect-fill blend — the crop/letterbox glides instead
    // of snapping when the destination aspect crosses the ~12% fill
    // threshold (band resizes, fullscreen transitions).
    let frame_dims = if let Some(g) = &view.gpu_cap {
        Some((g.size[0] as usize, g.size[1] as usize))
    } else {
        view.frame_tex.as_ref().map(|t| (t.size()[0], t.size()[1]))
    };
    if let Some((fw, fh)) = frame_dims {
        // The pillar crop replaces the frame's aspect with the
        // measured content's — the fill decision uses the debounced
        // TARGET insets so it can't flip mid-tween (crop_t bounce).
        let eff =
            ((fw as f32 - view.fx.pillar_tgt.0 as f32 - view.fx.pillar_tgt.1 as f32).max(1.0))
                / fh as f32;
        // `want` uses the TARGET aspect, not the animating rect's —
        // otherwise it flips as the easing aspect sweeps through the
        // fill band mid-transition and crop_t reverses.
        let dst = target.width() / target.height();
        let want = match view.render.stretch {
            1 | 2 => 1.0, // UniformToFill / Fill always cover
            _ => ((eff / dst - 1.0).abs() < 0.12) as u8 as f32,
        };
        let dt = ui.ctx().input(|i| i.stable_dt).min(0.1);
        // Tween the pillar insets toward the debounced target — off
        // tweens back to (0,0) so the bars slide back in.
        crate::emulation::fx_pillar_tween(&mut view.fx, pillar_active, dt, ui.ctx());
        if want != view.crop_target {
            view.crop_from = view.crop_t;
            view.crop_target = want;
            view.crop_prog = 0.0;
        }
        if view.crop_prog < 1.0 {
            view.crop_prog = (view.crop_prog + dt / 0.55).min(1.0);
            let e = crate::ease_in_out_cubic(view.crop_prog);
            view.crop_t = view.crop_from + (view.crop_target - view.crop_from) * e;
            if view.crop_prog < 1.0 {
                ui.ctx().request_repaint();
            } else {
                view.crop_t = view.crop_target;
            }
        }
        let (cw, ch, pillar, cu) = crate::emulation::client_frame_fit(
            view.session.as_ref(),
            fw,
            fh,
            view.fx.pillar_cur,
        );
        let (dest, uv0) = crate::emulation::frame_dest_uv(
            rect,
            cw,
            ch,
            view.crop_t,
            view.render.stretch,
            pillar,
            crate::emulation::aspect_ratio_of(&view.render.aspect_key),
            0.0,
        );
        let uv = cu.map(|sub| crate::emulation::uv_in_frame(sub, uv0)).unwrap_or(uv0);
        view.client_uv = cu;
        // The tunnel maps screen → frame → client through this same
        // transform — refresh it wherever the draw moved to.
        view.tun_map = Some((dest, uv));
        // The zero-copy ring drives the draw when imported — the
        // newest signaled slot is sampled in place after the D3D12
        // queue waits on the cross-API fence. Otherwise the CPU
        // mirror path: named shader via PaintCallback or plain blit.
        let seq = view.frame_seq;
        let adjust = crate::emulation::render_adjust(&view.render);
        let cb = match view.gpu_cap.as_ref().map(|gc| {
            (
                gc.bgs[(seq % 3) as usize].clone(),
                gc.fence.clone(),
                gc.size,
            )
        }) {
            Some((bg, fence, size)) => view.cap_shader.as_mut().and_then(|cs| {
                cs.callback_gpu(
                    &view.render.shader,
                    dest,
                    uv,
                    alpha,
                    size,
                    seq as f32,
                    ui.ctx().pixels_per_point(),
                    bg,
                    Some((fence, seq)),
                    adjust,
                )
            }),
            _ => view.cap_shader.as_mut().and_then(|cs| {
                cs.callback(
                    &view.render.shader,
                    dest,
                    uv,
                    alpha,
                    [fw as u32, fh as u32],
                    view.frame_seq as f32,
                    ui.ctx().pixels_per_point(),
                )
            }),
        };
        match cb {
            Some(cb) => {
                // Must be the egui_wgpu::Callback wrapper — the
                // renderer downcasts the Arc to that exact type.
                painter.add(eframe::egui_wgpu::Callback::new_paint_callback(dest, cb));
            }
            None => {
                if let Some(tex) = &view.frame_tex {
                    painter.image(tex.id(), dest, uv, Color32::WHITE.gamma_multiply(alpha));
                } else if view.gpu_cap.is_some() {
                    // The interop path is live but its pipeline failed
                    // — surface it instead of a silent black frame.
                    view.gpu_err = Some("capture pipeline build failed".to_string());
                }
            }
        }
    }

    // Centered status — the launch gate while resolving, failure/
    // exit notices; nothing overlays a live capture. A confirmed
    // close shows progress instead of freezing on the last frame
    // while the worker tears the game down.
    let msg = if view.stop_pending {
        Some(format!("Closing {game_name}…"))
    } else {
        match &status {
            xenia::Status::Resolving => Some(format!("Launching {game_name}…")),
            xenia::Status::Failed(e) => Some(format!("Capture failed: {e}")),
            xenia::Status::Exited => Some("Game exited".into()),
            xenia::Status::Capturing => {
                (view.frame_seq == 0).then(|| format!("Waiting for frames — {game_name}"))
            }
        }
    };
    if let Some(msg) = msg {
        if !view.stop_pending && matches!(status, xenia::Status::Resolving | xenia::Status::Capturing) {
            let label = if matches!(status, xenia::Status::Resolving) { "Starting game…" } else { "Waiting for the first frame…" };
            super::draw_launch_screen(painter, rect, &game_name, label, None, alpha, s);
            return;
        }
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            msg,
            FontId::proportional(24.0 * s),
            Color32::from_gray(160).gamma_multiply(alpha),
        );
    }

    // Statistics overlay (Lacrima's PortalCaptureStatsOverlay) —
    // the same bottom-left panel the emulation capture draws.
    if view.render.stats_overlay && matches!(&status, xenia::Status::Capturing) {
        let source = crate::emulation::StatsSource::Capture {
            gpu_live: view.gpu_cap.is_some(),
            gpu_err: view.gpu_err.as_deref(),
        };
        crate::emulation::draw_stats_overlay(painter, rect, &mut view.fx, &view.render, source, None, None, None, None, alpha, s);
    }

    // Input-tunnel state badge — bottom-right, doubles as the
    // diagnostic (the counter must rise on input; if it doesn't, our
    // side is dead; if it does, the game side ignores them).
    if view.input_tun {
        let label = match &view.tun_dbg {
            Some(e) => format!("INPUT → GAME — {e}"),
            None => format!("INPUT → GAME — {} msgs", view.tun_sent),
        };
        let pos = Pos2::new(rect.max.x - 16.0 * s, rect.max.y - 16.0 * s);
        painter.text(
            pos,
            Align2::RIGHT_BOTTOM,
            label,
            FontId::proportional(15.0 * s),
            Color32::from_rgb(0x60, 0xD8, 0x80).gamma_multiply(alpha),
        );
    }
}

/// `painter.layout_job` equivalent — the card painter doesn't carry
/// a Ui, so lay the title job out through the painter's context.
fn ui_fonts_job(painter: &egui::Painter, job: egui::text::LayoutJob) -> std::sync::Arc<egui::Galley> {
    painter.ctx().fonts_mut(|f| f.layout_job(job))
}

// ---- Selected-entry info pane ---------------------------------------------

fn project_panel(painter: &egui::Painter, work: Rect, scale: f32, alpha: f32) -> (Rect,f32) {
    use crate::carousel::oxide::sheen;
    let s = (scale * 1.15).min(work.width()/1040.).min(work.height()/504.).max(0.01);
    let pane = Rect::from_center_size(work.center(),Vec2::new(970.,448.)*s);
    painter.rect_filled(work,0.,Color32::from_rgba_unmultiplied(2,7,13,(208.*alpha) as u8));
    let radius = 30.*s;
    let ice = crate::song_tint(painter.ctx()).unwrap_or(Color32::from_rgb(155,218,255));
    for (width, strength) in [(25.,0.035),(12.,0.06),(5.,0.12)] {
        painter.rect_stroke(pane,radius,Stroke::new(width*s,ice.gamma_multiply(strength*alpha)),StrokeKind::Middle);
    }
    sheen(&painter,pane,radius,Color32::from_rgba_unmultiplied(34,53,71,237).gamma_multiply(alpha),
        Color32::from_rgba_unmultiplied(8,17,29,245).gamma_multiply(alpha));
    painter.rect_stroke(pane,radius,Stroke::new(1.5*s,ice.gamma_multiply(0.8*alpha)),StrokeKind::Inside);

    (pane,s)
}

fn project_close(ui: &egui::Ui, overlay: Rect, size: f32, alpha: f32) -> bool {
    let painter = ui.painter();
    let c = overlay.right_top()+Vec2::new(-38.,35.)*size;
    let close = Rect::from_center_size(c,Vec2::splat(44.*size));
    let x = ui.interact(close,ui.scope_id().with("detail-close"),Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    for sign in [-1.,1.] {
        let v = Vec2::new(8.,8.*sign)*size;
        painter.line_segment([c-v,c+v],Stroke::new(1.7*size,if x.hovered() {
            crate::song_tint(painter.ctx()).unwrap_or(Color32::from_rgb(115,215,255))
        } else { Color32::WHITE }.gamma_multiply(alpha)));
    }
    x.clicked()
}

fn project_cover(ui: &egui::Ui, view: &mut DecompView, slug: &str, pane: Rect, s: f32, alpha: f32) -> Rect {
    let painter = ui.painter();
    let pad_x = 42.*s;
    let ice = crate::song_tint(painter.ctx()).unwrap_or(Color32::from_rgb(155,218,255));
    let slot = Rect::from_min_size(pane.min+Vec2::splat(pad_x), Vec2::new(258.,364.)*s);
    painter.rect_filled(slot,12.*s, Color32::from_black_alpha(65));
    let pane_tex = cover_cache(slug)
        .filter(|c| c.is_file())
        .and_then(|c| view.row.cover_tex(ui.ctx(), &CoverSrc::File(c)));
    if let Some(tex) = &pane_tex {
        let dest = fit_rect(
            slot.shrink(1.0),
            tex.size()[0] as f32,
            tex.size()[1] as f32,
        );
        painter.add(egui::epaint::RectShape::filled(dest,12.*s, Color32::WHITE.gamma_multiply(alpha))
            .with_texture(tex.id(),Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))));
    }
    painter.rect_stroke(slot,12.*s,Stroke::new(s,ice.gamma_multiply(alpha*0.52)),StrokeKind::Inside);
    slot
}

/// Floating project details over the current library layout.
fn info_pane(
    ui: &mut egui::Ui,
    pane: Rect,
    view: &mut DecompView,
    e_idx: Option<usize>,
    alpha: f32,
    interactive: bool,
    s: f32,
) {
    let painter = ui.painter().clone();
    use crate::carousel::oxide::bold;
    let ice = crate::song_tint(painter.ctx()).unwrap_or(Color32::from_rgb(155,218,255));
    let e = e_idx.map(|i| view.entries[i].clone());
    let Some(e) = e else {
        painter.text(
            pane.center(),
            Align2::CENTER_CENTER,
            "Select a project — its details and actions show here",
            FontId::proportional(13.0 * s),
            Color32::from_gray(140).gamma_multiply(alpha),
        );
        return;
    };

    // The pane needs the cover even when the card itself scrolled
    // out of view.
    if !cover_cache(&e.slug).is_some_and(|c| c.is_file())
        && view.cover_requested.insert(e.slug.clone())
    {
        let _ = view.cover_req_tx.send((
            e.slug.clone(),
            e.cover_url.clone(),
            e.cover_q.clone(),
            cover_cache(&e.slug),
        ));
    }

    let pad_x = 42.0 * s;
    let dir = install_dir(&e.slug);
    let stamp = view.installed.get(&e.slug).cloned().flatten();
    let disp = dir
        .as_deref()
        .and_then(installed_release)
        .or_else(|| stamp.clone());
    let act = card_action(stamp.as_deref(), view.remote.get(&e.slug));
    let dl = view.downloads.get(&e.slug).cloned();
    let installed = stamp.is_some();
    let (status_txt, status_c) = if let Some(dl) = &dl {
        (
            dl.lock().unwrap_or_else(|e| e.into_inner()).stage.clone(),
            Color32::from_rgb(120, 180, 255),
        )
    } else {
        match (disp.as_deref(), act) {
            (Some(st), Action::Update) => (
                format!("Installed · {st} — update available"),
                Color32::from_rgb(255, 190, 90),
            ),
            (Some(st), _) => (
                format!("Installed · {st}"),
                Color32::from_rgb(120, 200, 120),
            ),
            (None, _) if e.repo.is_empty() => (
                "Listed — no repository yet".to_string(),
                Color32::from_gray(150),
            ),
            (None, _) => (releases::availability(&e).err().or_else(||view.notice.clone())
                .unwrap_or_else(|| format!("{}  ·  {}",releases::host_label(), e.version)), ice),
        }
    };

    let slot = project_cover(ui,view,&e.slug,pane,s,alpha);
    let tx = slot.right() + 36.*s;
    let tw = pane.right() - pad_x - tx;
    let bh = 49.*s;
    let gap = 10.0 * s;
    let row_top = slot.bottom() - bh;
    let mut ty = pane.top() + 82.*s;
    let lh = 30.*s;
    let font = bold(&painter,29.*s);
    let title = crate::ellipsize(&painter,&e.name,&font,tw);
    let bounds = painter.text(Pos2::new(tx,ty),Align2::LEFT_CENTER,title,font,Color32::WHITE.gamma_multiply(alpha));
    ui.interact(bounds,ui.scope_id().with("detail-title"),Sense::hover()).on_hover_text(&e.name);
    ty += 41.*s;
    let mut subtitle = format!("{}   ·   {}",catalog::console_label(&e.console),e.kind.label());
    if e.ai { subtitle.push_str("   ·   AI-assisted"); }
    if e.abandoned { subtitle.push_str("   ·   Abandoned"); }
    else if let Some((flag,_)) = catalog::status_label(&e.status) {
        subtitle.push_str(&format!("   ·   {flag}"));
    }
    let font = FontId::proportional(20.*s);
    painter.text(Pos2::new(tx,ty),Align2::LEFT_CENTER,crate::ellipsize(&painter,&subtitle,&font,tw),
        font,Color32::from_rgb(202,221,238).gamma_multiply(alpha));
    ty += 46.*s;

    let mut link_clicks: Vec<String> = Vec::new();
    if !e.repo.is_empty() {
        let g = painter.layout_no_wrap(
            crate::ellipsize(&painter,&e.repo,&FontId::proportional(20.*s),tw-105.*s),
            FontId::proportional(20.*s),
            Color32::from_rgb(120, 180, 255),
        );
        let rr = Rect::from_min_size(Pos2::new(tx, ty - g.size().y * 0.5), g.size());
        let resp = if interactive {
            ui.interact(rr, ui.scope_id().with("decomp-pane-repo"), Sense::click())
        } else {
            ui.interact(rr, ui.scope_id().with("decomp-pane-repo"), Sense::hover())
        };
        let col = if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            Color32::from_rgb(170, 210, 255)
        } else {
            Color32::from_rgb(120, 180, 255)
        };
        painter.galley(rr.min, g, col.gamma_multiply(alpha));
        if resp.clicked() {
            link_clicks.push(format!("https://github.com/{}", e.repo));
        }
        let mut lx = rr.max.x + 14.0 * s;
        if !e.homepage.is_empty() {
            let hg = painter.layout_no_wrap(
                "homepage".to_string(),
                FontId::proportional(13.0 * s),
                Color32::from_rgb(120, 180, 255),
            );
            let hr = Rect::from_min_size(Pos2::new(lx, ty - hg.size().y * 0.5), hg.size());
            let resp = if interactive {
                ui.interact(hr, ui.scope_id().with("decomp-pane-home"), Sense::click())
            } else {
                ui.interact(hr, ui.scope_id().with("decomp-pane-home"), Sense::hover())
            };
            let col = if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                Color32::from_rgb(170, 210, 255)
            } else {
                Color32::from_rgb(120, 180, 255)
            };
            painter.galley(hr.min, hg, col.gamma_multiply(alpha));
            if resp.clicked() {
                link_clicks.push(e.homepage.clone());
            }
            lx = hr.max.x + 14.0 * s;
        }
        // First couple of curated links ride the same row.
        for (label, url) in e.links.iter().take(2) {
            let lg = painter.layout_no_wrap(
                label.clone(),
                FontId::proportional(13.0 * s),
                Color32::from_rgb(120, 180, 255),
            );
            if lx + lg.size().x > tx + tw {
                break;
            }
            let lr = Rect::from_min_size(Pos2::new(lx, ty - lg.size().y * 0.5), lg.size());
            let resp = if interactive {
                ui.interact(lr, ui.scope_id().with(("decomp-pane-link", url)), Sense::click())
            } else {
                ui.interact(lr, ui.scope_id().with(("decomp-pane-link", url)), Sense::hover())
            };
            let col = if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                Color32::from_rgb(170, 210, 255)
            } else {
                Color32::from_rgb(120, 180, 255)
            };
            painter.galley(lr.min, lg, col.gamma_multiply(alpha));
            if resp.clicked() {
                link_clicks.push(url.clone());
            }
            lx = lr.max.x + 14.0 * s;
        }
    }
    ty += lh;

    // Meta — year · dev · author · toolchain · progress, one line.
    let mut meta: Vec<String> = Vec::new();
    if let Some(yr) = e.year {
        meta.push(yr.to_string());
    }
    if !e.developer.is_empty() {
        meta.push(e.developer.clone());
    }
    if !e.author.is_empty() && e.author != e.developer {
        meta.push(e.author.clone());
    }
    if !e.toolchain.is_empty() {
        meta.push(e.toolchain.clone());
    }
    if let Some(p) = e.progress {
        meta.push(format!("{p}%"));
    }
    if let Some(st) = e.stars {
        meta.push(format!("★ {st}"));
    }
    if !e.language.is_empty() {
        meta.push(e.language.clone());
    }
    if !meta.is_empty() {
        painter.text(
            Pos2::new(tx, ty),
            Align2::LEFT_CENTER,
            crate::ellipsize(
                &painter,
                &meta.join("  ·  "),
                &FontId::proportional(13.5 * s),
                tw,
            ),
            FontId::proportional(13.5 * s),
            Color32::from_gray(150).gamma_multiply(alpha),
        );
        ty += lh;
    }

    // Description — wrapped, up to two lines with ellipsis.
    if !e.description.is_empty() {
        let mut job = egui::text::LayoutJob::default();
        job.wrap = egui::text::TextWrapping {
            max_width: tw,
            max_rows: 2,
            break_anywhere: false,
            overflow_character: Some('…'),
        };
        job.append(
            &e.description,
            0.0,
            egui::text::TextFormat::simple(
                FontId::proportional(18.0 * s),
                Color32::PLACEHOLDER,
            ),
        );
        let g = ui_fonts_job(&painter, job);
        painter.galley(
            Pos2::new(tx, ty - 8.0 * s),
            g.clone(),
            Color32::from_gray(205).gamma_multiply(alpha),
        );
        ty += g.size().y + 5.0 * s;
    }

    // Setup requirements — amber, what the user needs to supply.
    if !e.requirements.is_empty() && ty + lh < row_top - 25.0 * s {
        painter.text(
            Pos2::new(tx, ty),
            Align2::LEFT_CENTER,
            crate::ellipsize(
                &painter,
                &format!("Setup: {}", e.requirements),
                &FontId::proportional(13.5 * s),
                tw,
            ),
            FontId::proportional(13.5 * s),
            Color32::from_rgb(235, 190, 120).gamma_multiply(alpha),
        );
        ty += lh;
    }

    // Tags ride the last line when there's room.
    if !e.tags.is_empty() && ty + lh < row_top - 25.0 * s {
        painter.text(
            Pos2::new(tx, ty),
            Align2::LEFT_CENTER,
            crate::ellipsize(
                &painter,
                &e.tags.join("  ·  "),
                &FontId::proportional(12.5 * s),
                tw,
            ),
            FontId::proportional(12.5 * s),
            Color32::from_gray(120).gamma_multiply(alpha),
        );
    }

    // --- Action row (bottom of the info column) -------------------
    let status_width = tw;
    let (status_txt, status_c) = if installed && dl.is_none()
        && let Some(message) = view.notice.as_ref().filter(|m| m.starts_with("Could not start")
            || m.starts_with("Close the game") || m.starts_with("Wait for the installation"))
    {
        (message.clone(), Color32::from_rgb(255,190,90))
    } else { (status_txt,status_c) };
    if !status_txt.is_empty() {
        painter.text(
            Pos2::new(tx, row_top - 22.0 * s),
            Align2::LEFT_BOTTOM,
            crate::ellipsize(
                &painter,
                &status_txt,
                &FontId::proportional(18.0 * s),
                status_width,
            ),
            FontId::proportional(18.0 * s),
            status_c.gamma_multiply(alpha),
        );
    }
    let mut bx = tx;
    if let Some(dl) = &dl {
        let g = dl.lock().unwrap_or_else(|e| e.into_inner());
        let btn = Rect::from_min_size(Pos2::new(bx, row_top), Vec2::new(170.0 * s, bh));
        painter.rect_filled(
            btn,
            CornerRadius::same((bh * 0.5).round() as u8),
            Color32::from_white_alpha((10.0 * alpha) as u8),
        );
        let fill_w = (btn.width() * g.frac.clamp(0.0, 1.0)).max(0.0);
        if fill_w > 1.0 {
            let mut fr = btn;
            fr.max.x = fr.min.x + fill_w;
            painter.rect_filled(
                fr,
                CornerRadius::same((bh * 0.5).round() as u8),
                Color32::from_rgb(70, 130, 200).gamma_multiply(0.8 * alpha),
            );
        }
        painter.text(
            btn.center(),
            Align2::CENTER_CENTER,
            crate::ellipsize(
                &painter,
                &g.stage,
                &FontId::proportional(13.0 * s),
                btn.width() - 12.0 * s,
            ),
            FontId::proportional(13.0 * s),
            Color32::from_gray(220).gamma_multiply(alpha),
        );
        ui.ctx().request_repaint();
    } else {
        let mut ops: Vec<(&str, PaneOp, bool)> = Vec::new();
        if e.repo.is_empty() && !installed {
            ops.push(("No repository", PaneOp::Download, false));
        } else {
            ops.push(match act {
                Action::Install => ("Install", PaneOp::Download, releases::availability(&e).is_ok()),
                _ => ("Play", PaneOp::Play, true),
            });
            // A configured setup launcher gets its own button next
            // to Play — chosen via the exe picker on multi-exe
            // installs.
            if installed
                && view
                    .bins
                    .get(&e.slug)
                    .is_some_and(|b| !b.launcher.is_empty())
            {
                ops.push(("Launcher", PaneOp::Launcher, true));
            }
            if installed {
                if view.installed_exes.get(&e.slug).is_some_and(|v| v.len() > 1) {
                    ops.push(("Choose executables", PaneOp::ChooseExe, true));
                }
                ops.push(("Open folder", PaneOp::OpenFolder, true));
                // The worker-delete sets this — the button dims to
                // "Uninstalling…" so a second click can't queue a
                // confirm for a tree already going away.
                ops.push(if view.uninstalling.contains(&e.slug) {
                    ("Uninstalling…", PaneOp::Uninstall, false)
                } else {
                    ("Uninstall", PaneOp::Uninstall, true)
                });
            }
            if act == Action::Update {
                ops.push(("Update", PaneOp::Download, true));
            }
        }
        if !installed { ops.push(("Releases", PaneOp::Releases, true)); }
        // Keep a single row and allocate space in proportion to each label.
        let count = ops.len();
        let weights: f32 = ops.iter().map(|(label,_,_)| label.len() as f32 + 7.).sum();
        let unit = (tw - gap * (count - 1) as f32) / weights;
        for (label, op, enabled) in ops {
            let width = if count <= 3 { 188.*s } else { (label.len() as f32 + 7.) * unit };
            let btn =
                Rect::from_min_size(Pos2::new(bx, row_top), Vec2::new(width, bh));
            if pane_button(
                ui, &painter, btn, label, label, enabled, interactive, alpha, s,
            ) {
                run_pane_op(ui.ctx(), view, &e, &dir, op);
            }
            bx += width + gap;
        }
    }
    // CC BY-SA attribution for the upstream dataset docks to the
    // pane's bottom-right corner, clear of the action row.
    painter.text(
        Pos2::new(pane.max.x - pad_x, pane.max.y - 12.0 * s),
        Align2::RIGHT_BOTTOM,
        "Catalog data: recompendium.com · CC BY-SA 4.0",
        FontId::proportional(11.0 * s),
        Color32::from_gray(100).gamma_multiply(alpha),
    );
    for url in link_clicks {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
}

/// What the pane's buttons do — kept separate from `Action` since
/// Play is pane-only.
#[derive(Clone, Copy, PartialEq)]
enum PaneOp {
    ChooseExe,
    Releases,
    Download,
    Play,
    Launcher,
    OpenFolder,
    Uninstall,
}

// ---- Filter drawer -------------------------------------------------------

/// The drawer's full (unclipped) content height — the STATUS and
/// SORT rows plus however many rows the uniform platform grid
/// needs, capped at just over half the area so the list never
/// disappears entirely.
fn filter_drawer_height(
    painter: &egui::Painter,
    view: &DecompView,
    width: f32,
    area_h: f32,
    s: f32,
) -> f32 {
    let chip_h = 34.0 * s;
    let gap = 10.0 * s;
    let font = FontId::proportional(16.0 * s);
    let avail = width - 2.0 * 40.0 * s - 120.0 * s;
    let plats = view.platform_options();
    let cw = plats
        .iter()
        .map(|(_, l)| painter.layout_no_wrap(l.clone(), font.clone(), Color32::WHITE).size().x)
        .fold(0.0, f32::max)
        + 26.0 * s;
    let per_row = ((avail + gap) / (cw + gap)).floor().max(1.0) as usize;
    let rows = plats.len().div_ceil(per_row).max(1) as f32;
    let need = 64.0 * s
        + chip_h
        + 12.0 * s
        + chip_h
        + 14.0 * s
        + rows * (chip_h + 8.0 * s)
        - 8.0 * s
        + 14.0 * s;
    need.min((area_h * 0.65).max(200.0 * s))
}

/// One filter chip — a small `pane_button`-style pill; `active`
/// brightens the fill and (for the maturity chips) tints the edge
/// and label with the status color.
#[allow(clippy::too_many_arguments)]
fn filter_chip(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    rect: Rect,
    id: &str,
    label: &str,
    active: bool,
    tint: Option<Color32>,
    interactive: bool,
    alpha: f32,
    s: f32,
) -> bool {
    let resp = if interactive {
        ui.interact(rect, ui.scope_id().with(("decomp-chip", id)), Sense::click())
    } else {
        ui.interact(rect, ui.scope_id().with(("decomp-chip", id)), Sense::hover())
    };
    let hot = interactive && resp.hovered();
    let down = hot && resp.is_pointer_button_down_on();
    let tint = crate::song_tint(ui.ctx()).or(tint);
    let (fill, edge) = if active {
        (36.0, 175.0)
    } else if down {
        (28.0, 140.0)
    } else if hot {
        (20.0, 110.0)
    } else {
        (9.0, 60.0)
    };
    let rad = CornerRadius::same((rect.height() * 0.5).round() as u8);
    painter.rect_filled(rect, rad, Color32::from_white_alpha((fill * alpha) as u8));
    painter.rect_stroke(
        rect,
        rad,
        Stroke::new(
            s.max(1.0),
            if active {
                tint.unwrap_or(Color32::WHITE)
            } else {
                Color32::WHITE
            }
            .gamma_multiply(edge / 255.0 * alpha),
        ),
        StrokeKind::Inside,
    );
    let tc = if active {
        tint.unwrap_or(Color32::WHITE)
    } else {
        Color32::from_gray(200)
    };
    let font = FontId::proportional(16.0 * s);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        crate::ellipsize(painter, label, &font, rect.width() - 14.0 * s),
        font,
        tc.gamma_multiply(alpha),
    );
    if hot {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.clicked() && interactive
}

/// The drawer's content — laid out in the full shelf height and
/// clipped by the animated rect so it reveals from the pane's edge
/// upward like the EQ drawer. Chips compose through the same
/// `apply_filters`/`set_sort` path the kind tabs use.
fn filter_drawer(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    rect: Rect,
    full_h: f32,
    view: &mut DecompView,
    alpha: f32,
    interactive: bool,
    s: f32,
) {
    let content = Rect::from_min_max(Pos2::new(rect.min.x, rect.max.y - full_h), rect.max);
    let clip = painter.with_clip_rect(rect);
    let font = FontId::proportional(16.0 * s);
    let cap_font = FontId::proportional(13.0 * s);
    let chip_h = 34.0 * s;
    let gap = 10.0 * s;
    let pad_x = 40.0 * s;
    let cap_w = 120.0 * s;
    let x0 = content.min.x + pad_x;
    let chip_x = x0 + cap_w;
    let avail_w = (content.max.x - pad_x - chip_x).max(0.0);
    let cap_col = Color32::from_gray(130).gamma_multiply(alpha);
    let mut y = content.min.y + 18.0 * s;
    let uniform_w = |labels: &[String]| {
        labels
            .iter()
            .map(|l| painter.layout_no_wrap(l.clone(), font.clone(), Color32::WHITE).size().x)
            .fold(0.0, f32::max)
            + 26.0 * s
    };
    let caption = |text: &str, cy: f32| {
        clip.text(
            Pos2::new(x0, cy),
            Align2::LEFT_CENTER,
            text,
            cap_font.clone(),
            cap_col,
        );
    };

    caption("TYPE", y + chip_h * 0.5);
    let mut x = chip_x;
    for kind in Kind::CHIPS {
        if !view.entries.iter().any(|e| e.kind == *kind) { continue; }
        let label = tab_label(*kind);
        let width = painter.layout_no_wrap(label.to_owned(),font.clone(),Color32::WHITE).size().x + 26.*s;
        let r = Rect::from_min_size(Pos2::new(x,y),Vec2::new(width,chip_h));
        let on = view.tab == DecompTab::Kind(*kind);
        if filter_chip(ui,&clip,r,label,label,on,None,interactive,alpha,s) {
            view.set_tab(if on { DecompTab::All } else { DecompTab::Kind(*kind) });
        }
        x += width + gap;
    }
    y += chip_h + 12.*s;
    // ---- STATUS — one maturity at a time, off = all ------------
    caption("STATUS", y + chip_h * 0.5);
    let labels: Vec<String> = STATUS_OPTS
        .iter()
        .map(|set| {
            catalog::status_label(set[0])
                .map(|(l, _)| l.to_string())
                .unwrap_or_else(|| set[0].to_uppercase())
        })
        .collect();
    let cw = uniform_w(&labels);
    let mut x = chip_x;
    for (i, set) in STATUS_OPTS.iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(x, y), Vec2::new(cw, chip_h));
        let tint = catalog::status_label(set[0]).map(|(_, c)| c);
        if filter_chip(
            ui,
            &clip,
            r,
            &format!("decomp-status-{i}"),
            &labels[i],
            view.status == Some(i),
            tint,
            interactive,
            alpha,
            s,
        ) {
            view.status = if view.status == Some(i) {
                None
            } else {
                Some(i)
            };
            view.apply_filters();
        }
        x += cw + gap;
    }
    if view.filters_active() {
        let label = "Clear filters";
        let w = painter
            .layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE)
            .size()
            .x
            + 26.0 * s;
        let r = Rect::from_min_size(
            Pos2::new(content.max.x - pad_x - w, y),
            Vec2::new(w, chip_h),
        );
        if filter_chip(
            ui, &clip, r, "decomp-clear", label, false, None, interactive, alpha, s,
        ) {
            view.platforms.clear();
            view.status = None;
            view.set_tab(DecompTab::All);
            view.row.clear_selection();
            view.row.selected = 0;
        }
    }
    y += chip_h + 12.0 * s;

    // ---- SORT — single-select, one always active ---------------
    caption("SORT", y + chip_h * 0.5);
    let sort_labels: Vec<String> = SORT_OPTS.iter().map(|(l, _)| l.to_string()).collect();
    let cw = uniform_w(&sort_labels);
    let mut x = chip_x;
    for (i, (label, key)) in SORT_OPTS.iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(x, y), Vec2::new(cw, chip_h));
        if filter_chip(
            ui,
            &clip,
            r,
            &format!("decomp-sort-{i}"),
            label,
            view.sort == *key,
            None,
            interactive,
            alpha,
            s,
        ) {
            view.set_sort(*key);
        }
        x += cw + gap;
    }
    y += chip_h + 14.0 * s;

    // ---- PLATFORMS — uniform-width grid -------------------------
    // Every cell gets the widest label's width, so the grid reads
    // as a tidy matrix instead of the site's ragged chips. When the
    // capped drawer can't fit every row the grid wheel-scrolls.
    caption("PLATFORMS", y + chip_h * 0.5);
    let plats = view.platform_options();
    if plats.is_empty() {
        return;
    }
    let plat_labels: Vec<String> = plats.iter().map(|(_, l)| l.clone()).collect();
    let cw = uniform_w(&plat_labels);
    let per_row = ((avail_w + gap) / (cw + gap)).floor().max(1.0) as usize;
    let rows = plats.len().div_ceil(per_row);
    let row_step = chip_h + 8.0 * s;
    let grid_h = rows as f32 * row_step - 8.0 * s;
    let grid_area = Rect::from_min_max(
        Pos2::new(chip_x, y),
        Pos2::new(content.max.x - pad_x, content.max.y - 12.0 * s),
    );
    let overflow = (grid_h - grid_area.height()).max(0.0);
    let scroll = if overflow > 0.5 {
        let id = ui.scope_id().with("decomp-plat-scroll");
        let mut off = ui
            .ctx()
            .data_mut(|d| d.get_temp::<f32>(id))
            .unwrap_or(0.0);
        if ui
            .interact(rect, ui.scope_id().with("decomp-plat-hit"), Sense::hover())
            .hovered()
        {
            off -= ui.ctx().input(|i| i.smooth_scroll_delta.y);
        }
        let off = off.clamp(0.0, overflow);
        ui.ctx().data_mut(|d| d.insert_temp(id, off));
        off
    } else {
        0.0
    };
    let gclip = clip.with_clip_rect(grid_area);
    for (i, (id, label)) in plats.iter().enumerate() {
        let (row, col) = (i / per_row, i % per_row);
        let r = Rect::from_min_size(
            Pos2::new(
                chip_x + col as f32 * (cw + gap),
                y - scroll + row as f32 * row_step,
            ),
            Vec2::new(cw, chip_h),
        );
        let active = view.platforms.contains(id);
        if filter_chip(
            ui,
            &gclip,
            r,
            &format!("decomp-plat-{id}"),
            label,
            active,
            None,
            interactive,
            alpha,
            s,
        ) {
            if active {
                view.platforms.remove(id);
            } else {
                view.platforms.insert(id.clone());
            }
            view.apply_filters();
        }
    }
}

/// One pane pill button — white-alpha fill/edge like the settings
/// buttons, three states (idle/hover/pressed) plus a disabled dim.
/// Returns true on click.
#[allow(clippy::too_many_arguments)]
fn pane_button(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    rect: Rect,
    id: &str,
    label: &str,
    enabled: bool,
    interactive: bool,
    alpha: f32,
    s: f32,
) -> bool {
    let resp = if interactive && enabled {
        ui.interact(rect, ui.scope_id().with(("decomp-pane-btn", id)), Sense::click())
    } else {
        ui.interact(rect, ui.scope_id().with(("decomp-pane-btn", id)), Sense::hover())
    };
    let hot = enabled && resp.hovered();
    let down = hot && resp.is_pointer_button_down_on();
    let (fill, edge) = if !enabled {
        (4.0, 30.0)
    } else if down {
        (30.0, 160.0)
    } else if hot {
        (22.0, 120.0)
    } else {
        (10.0, 70.0)
    };
    let primary = enabled && matches!(label,"Play" | "Install" | "Update" | "Save");
    let r = rect.height()*0.5;
    let ice = crate::song_tint(painter.ctx()).unwrap_or(Color32::from_rgb(137,217,255));
    if primary {
        painter.rect_stroke(rect,r,Stroke::new(10.*s,ice.gamma_multiply(0.1*alpha)),StrokeKind::Middle);
        crate::carousel::oxide::sheen(painter,rect,r,ice.gamma_multiply(alpha),
            crate::song_tint(painter.ctx()).map_or(Color32::from_rgb(57,177,238), |c| c.lerp_to_gamma(Color32::BLACK, 0.18)).gamma_multiply(alpha));
    }
    painter.rect_filled(rect,r,Color32::from_white_alpha((fill*alpha) as u8));
    painter.rect_stroke(rect,r,Stroke::new(1.5*s,ice.gamma_multiply(alpha*if primary {1.} else {edge/155.})),StrokeKind::Inside);
    let color = if primary { Color32::from_rgb(2,19,32) } else if enabled { Color32::WHITE }
        else { Color32::GRAY }.gamma_multiply(alpha);
    let mut font = crate::carousel::oxide::bold(painter,20.*s);
    let measured = painter.layout_no_wrap(label.to_string(),font.clone(),color).size().x;
    font.size *= ((rect.width()-18.*s)/measured.max(1.)).min(1.);
    let icon = label=="Install" && rect.width()>150.*s;
    if icon {
        let c = rect.center()-Vec2::X*43.*s;
        for (a,b) in [((0.,-10.),(0.,5.)),((-6.,0.),(0.,6.)),((6.,0.),(0.,6.)),((-9.,10.),(9.,10.))] {
            painter.line_segment([c+Vec2::new(a.0,a.1)*s,c+Vec2::new(b.0,b.1)*s],Stroke::new(2.*s,color));
        }
    }
    painter.text(rect.center()+Vec2::X*if icon {14.*s} else {0.}, Align2::CENTER_CENTER,
        crate::ellipsize(painter,label,&font,rect.width()-12.*s),font,color);
    if hot {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.clicked() && enabled
}

/// What a pane button click does — Download reuses the card's
/// resolved action; Play launches the installed exe (folder fallback
/// when no binary is found); OpenFolder opens the install dir.
fn run_pane_op(ctx: &egui::Context, view: &mut DecompView, e: &Entry, dir: &Option<PathBuf>, op: PaneOp) {
    match op {
        PaneOp::Releases => ctx.open_url(egui::OpenUrl::new_tab(format!("https://github.com/{}/releases", e.repo))),
        PaneOp::ChooseExe => {
            if let Some(dir) = dir { view.edit_executables(e, dir); }
        }
        PaneOp::Download => view.download(e),
        PaneOp::Play => {
            if let Some(d) = dir {
                view.play_entry(e, d);
            }
        }
        PaneOp::Launcher => {
            if let Some(d) = dir {
                view.launch_launcher(e, d);
            }
        }
        PaneOp::OpenFolder => {
            if let Some(d) = dir {
                open_in_file_manager(d);
            }
        }
        PaneOp::Uninstall => view.request_uninstall(e),
    }
}

/// A candidate's path relative to the install dir (the form
/// `settings::DecompBins` persists — a moved tree still resolves).
fn rel_exe(dir: &Path, exe: &Path) -> String {
    exe.strip_prefix(dir)
        .unwrap_or(exe)
        .to_string_lossy()
        .into_owned()
}

/// The exe candidates `Play`/the picker rank: shallow scan for
/// `.exe` files, install root first, skipping uninstallers; the
/// largest file wins — the built binary tends to outweigh launchers
/// and tools, so index 0 is the heuristic Play default.
fn find_exes(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<(u8, u64, PathBuf)> = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), 0u8)];
    while let Some((d, depth)) = stack.pop() {
        if depth > 2 {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for ent in rd.flatten() {
            let p = ent.path();
            if p.is_symlink() { continue; }
            if p.is_dir() {
                stack.push((p, depth + 1));
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe"))
                || (cfg!(unix) && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("appimage")))
            {
                let stem = p
                    .file_stem()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_lowercase();
                if stem.contains("uninstall") || stem.starts_with("unins") {
                    continue;
                }
                let size = ent.metadata().map(|m| m.len()).unwrap_or(0);
                found.push((depth, size, p));
            }
        }
    }
    // Shallower first, larger second.
    found.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    found.into_iter().map(|(_, _, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The card's action from marker + remote: missing install →
    /// Install, newer remote stamp → Update, same stamp → Open, a
    /// failed check never blocks Open on an installed copy.
    #[test]
    fn card_action_resolves_state() {
        // Nothing installed.
        assert_eq!(card_action(None, None), Action::Install);
        // Installed, no remote data yet → Open (not Update).
        assert_eq!(card_action(Some("2024-01-01T00:00:00Z"), None), Action::Open);
        // Remote newer → Update.
        let remote = RemoteInfo {
            pushed_at: "2024-06-01T00:00:00Z".into(),
            err: None,
        };
        assert_eq!(
            card_action(Some("2024-01-01T00:00:00Z"), Some(&remote)),
            Action::Update
        );
        // Same stamp → Open.
        assert_eq!(
            card_action(Some("2024-06-01T00:00:00Z"), Some(&remote)),
            Action::Open
        );
        // Check failed — installed stays Openable; uninstalled still
        // offers Install (a dead button hides the real error; the
        // download worker surfaces it instead).
        let bad = RemoteInfo {
            pushed_at: String::new(),
            err: Some("403".into()),
        };
        assert_eq!(
            card_action(Some("2024-01-01T00:00:00Z"), Some(&bad)),
            Action::Open
        );
        assert_eq!(card_action(None, Some(&bad)), Action::Install);
    }

    /// Keyboard nav clamps at the edges — `nav_geo` only exists
    /// after a painted frame, so dy steps +/-1 like dx here.
    #[test]
    fn move_selection_walks_grid() {
        let mut v = DecompView::new();
        let sel = |v: &DecompView| {
            v.cards
                .primary_path()
                .map(|p| p.to_string_lossy().into_owned())
        };
        v.move_selection(1, 0);
        assert_eq!(sel(&v).as_deref(), Some("oot"));
        v.move_selection(0, 1);
        assert_eq!(sel(&v).as_deref(), Some("mm"));
        v.move_selection(-1, 0);
        assert_eq!(sel(&v).as_deref(), Some("oot"));
        v.move_selection(0, -10);
        assert_eq!(sel(&v).as_deref(), Some("sm64"));
        v.move_selection(0, 99);
        assert_eq!(sel(&v).as_deref(), PROJECTS.last().map(|p| p.slug));
    }

    /// The kind tab narrows the shown set (the list's subset);
    /// search text narrows it further -- name/repo/console/tags all
    /// match via the item keywords.
    #[test]
    fn filters_narrow_visible() {
        let mut v = DecompView::new();
        let shown = |v: &DecompView| v.cards.visible(&v.search.text).len();
        assert_eq!(shown(&v), PROJECTS.len());
        v.set_tab(DecompTab::Kind(Kind::Decomp));
        let decomps = shown(&v);
        assert!(decomps < PROJECTS.len() && decomps > 0);
        v.set_tab(DecompTab::All);
        v.search.text = "zelda".into();
        // Repo names match too -- the three zeldaret decomps plus
        // Zelda64Recomp.
        assert_eq!(shown(&v), 4);
        v.search.text = "ocarina".into();
        assert_eq!(shown(&v), 1);
        v.search.text.clear();
        v.search.text = "n64decomp".into();
        assert_eq!(shown(&v), 3);
    }

    /// Two slugs colliding would alias install dirs AND cover cache
    /// files; "covers" as a slug would trash the art cache dir. All
    /// entries also need an art query — an empty one silently never
    /// fetches.
    #[test]
    fn slugs_are_unique_and_reserved() {
        let mut seen = std::collections::HashSet::new();
        for p in PROJECTS {
            assert!(seen.insert(p.slug), "duplicate slug {}", p.slug);
            assert_ne!(p.slug, "covers");
            assert!(!p.cover_q.is_empty(), "{} has no art query", p.slug);
            assert!(p.repo.contains('/'));
        }
    }

    /// Box art must letterbox inside the slot — a landscape scan
    /// shrinks to the slot's width, a tall box to its height, and
    /// the fit is always centered and contained.
    #[test]
    fn fit_rect_letterboxes_inside_slot() {
        let slot = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(96.0, 134.0));
        // Landscape image: fits to width, centered vertically.
        let r = fit_rect(slot, 200.0, 100.0);
        assert_eq!(r.width(), 96.0);
        assert_eq!(r.height(), 48.0);
        assert_eq!(r.center(), slot.center());
        assert!(slot.contains_rect(r));
        // Portrait box: fits to height.
        let r = fit_rect(slot, 100.0, 200.0);
        assert_eq!(r.height(), 134.0);
        assert_eq!(r.center(), slot.center());
        assert!(slot.contains_rect(r));
        // Degenerate dims keep the slot rather than NaN-ing.
        assert_eq!(fit_rect(slot, 0.0, 100.0), slot);
    }

    /// Release asset picking: the windows build must win over the
    /// linux/macos siblings and the junk (checksums, symbols, source
    /// dumps); an arm64 windows build must NOT beat the x64 one.
    #[test]
    fn pick_os_asset_prefers_windows_x64() {
        let a = |name: &str| {
            serde_json::json!({
                "name": name,
                "browser_download_url": format!("https://x/{name}"),
            })
        };
        let assets = vec![
            a("port-linux-x64.tar.gz"),
            a("port-macos-universal.dmg"),
            a("port-windows-arm64.zip"),
            a("port-windows-x64.zip"),
            a("port-windows-x64.zip.sha256"),
            a("port-windows-x64-symbols.zip"),
        ];
        assert_eq!(
            pick_asset(&assets, &WINDOWS_MARKS, X64_HIT, X64_COMPAT).as_deref(),
            Some("https://x/port-windows-x64.zip")
        );
        // The same listing on a linux host picks the linux tarball,
        // on macOS the universal dmg.
        assert_eq!(
            pick_asset(&assets, &LINUX_MARKS, X64_HIT, X64_COMPAT).as_deref(),
            Some("https://x/port-linux-x64.tar.gz")
        );
        assert_eq!(
            pick_asset(&assets, &MACOS_MARKS, ARM64_HIT, &[]).as_deref(),
            Some("https://x/port-macos-universal.dmg")
        );
        // No windows asset at all → the caller falls back to source.
        let none = vec![a("port-linux-x64.tar.gz"), a("port-windows.dmg")];
        assert_eq!(pick_asset(&none, &WINDOWS_MARKS, X64_HIT, X64_COMPAT), None);
        // A single unmarked-arch windows build still wins.
        let single = vec![a("port-linux.tar.gz"), a("port-windows.zip")];
        assert_eq!(
            pick_asset(&single, &WINDOWS_MARKS, X64_HIT, X64_COMPAT).as_deref(),
            Some("https://x/port-windows.zip")
        );
    }

    /// recvx-enhanced-port's actual listing — the only Windows
    /// builds are 32-bit (x86, runs on x64 via WoW64); the debug
    /// twin, the linux pair and the checksums file must not win.
    #[test]
    fn pick_os_asset_accepts_x86_only_windows() {
        let a = |name: &str| {
            serde_json::json!({
                "name": name,
                "browser_download_url": format!("https://x/{name}"),
            })
        };
        let assets = vec![
            a("recvx-enhanced-port-0.6.8-linux-i686-debug.tar.gz"),
            a("recvx-enhanced-port-0.6.8-linux-i686.tar.gz"),
            a("recvx-enhanced-port-0.6.8-windows-x86-debug.zip"),
            a("recvx-enhanced-port-0.6.8-windows-x86.zip"),
            a("recvx-server-0.6.8-linux-x86_64.tar.gz"),
            a("SHA256SUMS"),
        ];
        assert_eq!(
            pick_asset(&assets, &WINDOWS_MARKS, X64_HIT, X64_COMPAT).as_deref(),
            Some("https://x/recvx-enhanced-port-0.6.8-windows-x86.zip")
        );
        // On linux the same listing yields the x86_64 server tarball —
        // the i686 builds only score through the compat marker.
        assert_eq!(
            pick_asset(&assets, &LINUX_MARKS, X64_HIT, X64_COMPAT).as_deref(),
            Some("https://x/recvx-enhanced-port-0.6.8-linux-i686.tar.gz")
        );
        // x64 still outranks x86 when a repo ships both.
        let both = vec![
            a("port-windows-x86.zip"),
            a("port-windows-x64.zip"),
        ];
        assert_eq!(
            pick_asset(&both, &WINDOWS_MARKS, X64_HIT, X64_COMPAT).as_deref(),
            Some("https://x/port-windows-x64.zip")
        );
    }

    /// Release picking: a stable tag beats an older AND a newer
    /// prerelease; prerelease-only listings still resolve (the
    /// recvx case — `releases/latest` 404'd and the caller fell
    /// back to the source zipball); drafts never qualify.
    #[test]
    fn pick_release_prefers_stable_allows_prerelease() {
        let r = |tag: &str, pre: bool, draft: bool| {
            serde_json::json!({"tag_name": tag, "prerelease": pre, "draft": draft})
        };
        // Listing order is newest-first.
        let mixed = vec![r("v0.6.8", true, false), r("v0.5.0", false, false)];
        assert_eq!(
            pick_release(&mixed).and_then(|v| v.get("tag_name")).and_then(|t| t.as_str()),
            Some("v0.5.0")
        );
        let pre_only = vec![r("v0.6.8", true, false), r("v0.6.7", true, false)];
        assert_eq!(
            pick_release(&pre_only).and_then(|v| v.get("tag_name")).and_then(|t| t.as_str()),
            Some("v0.6.8")
        );
        let drafts_only = vec![r("v1.0", true, true), r("v0.9", false, true)];
        assert!(pick_release(&drafts_only).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn desktop_play_starts_without_capture_and_records_only_success() {
        let mut v = DecompView::default();
        let e = v.entries[0].clone();
        let dir = std::env::temp_dir();
        v.launch_desktop(&e.slug, &dir, &dir.join("missing-aes-test.exe"), true);
        assert!(v.notice.is_some() && v.recent.is_empty());
        let exe = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/whoami.exe");
        v.installed_exes.insert(e.slug.clone(), vec![exe]);
        v.play_entry(&e, &dir);
        assert!(v.session.is_none() && !v.take_close_request());
        assert_eq!(v.recent.first(),Some(&e.slug));
        v.desktop.remove(&e.slug).unwrap().pop().unwrap().join().unwrap();
    }

    /// The ⇄ switch: dismissing the capture drops game-fullscreen
    /// so the app window comes back; toggling again un-dismisses.
    #[test]
    fn viewport_toggle_round_trip() {
        let mut v = DecompView::default();
        v.game_fs = true;
        v.toggle_viewport();
        assert!(v.viewport_dismissed);
        assert!(!v.game_fs);
        v.toggle_viewport();
        assert!(!v.viewport_dismissed);
    }

    /// Dismissing the capture also releases the input tunnel —
    /// neither fullscreen nor the tunnel has anything to drive once
    /// the list is back (same contract as the emulation view).
    #[test]
    fn dismiss_viewport_drops_fullscreen_and_tunnel() {
        let mut v = DecompView::default();
        v.game_fs = true;
        v.input_tun = true;
        v.toggle_viewport();
        assert!(v.viewport_dismissed);
        assert!(!v.game_fs);
        assert!(!v.input_tun);
    }

    /// The input-tunnel switch round-trips — the band's pointer
    /// icon and Ctrl+M share it.
    #[test]
    fn input_tunnel_toggles() {
        let mut v = DecompView::default();
        v.toggle_input_tunnel();
        assert!(v.input_tun);
        v.toggle_input_tunnel();
        assert!(!v.input_tun);
    }

    /// Entering game-fullscreen un-dismisses the viewport — the
    /// request alone can't mean fullscreen without the capture
    /// layer up.
    #[test]
    fn fullscreen_undismisses_viewport() {
        let mut v = DecompView::default();
        v.viewport_dismissed = true;
        v.toggle_fullscreen();
        assert!(v.game_fs);
        assert!(!v.viewport_dismissed);
        v.toggle_fullscreen();
        assert!(!v.game_fs);
    }

    /// find_exes picks the game binary — uninstallers are skipped
    /// and the shallowest executable wins (a launcher in a subdir
    /// loses to the game exe at the root); the full list feeds the
    /// multi-exe picker.
    #[test]
    fn find_exe_skips_uninstaller_prefers_shallow() {
        let dir = std::env::temp_dir().join(format!("decomp_findexe_{}", std::process::id()));
        let sub = dir.join("bin");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(dir.join("uninstall.exe"), b"x").unwrap();
        std::fs::write(sub.join("game.exe"), b"yy").unwrap();
        assert_eq!(
            find_exes(&dir).as_slice(),
            [sub.join("game.exe").as_path()]
        );
        std::fs::write(dir.join("game.exe"), b"zzz").unwrap();
        assert_eq!(
            find_exes(&dir).first().map(|p| p.as_path()),
            Some(dir.join("game.exe").as_path())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uninstall_waits_for_desktop_exit_without_closing_game() {
        let mut v = DecompView::default();
        let e = v.entries[0].clone();
        let (tx, rx) = mpsc::channel::<()>();
        v.desktop.insert(e.slug.clone(),vec![std::thread::spawn(move || { let _ = rx.recv(); })]);
        v.request_uninstall(&e);
        assert!(v.take_uninstall_request().is_none() && !v.take_close_request());
        drop(tx);
        v.desktop.get_mut(&e.slug).unwrap().pop().unwrap().join().unwrap();
        v.request_uninstall(&e);
        assert_eq!(v.take_uninstall_request().unwrap().0,e.slug);
        assert!(v.take_uninstall_request().is_none());
    }

    /// The Favorites tab gates on the slug set — a toggle adds and
    /// removes, and only favorited entries pass `tab_matches`.
    #[test]
    fn favorites_tab_matches_slug_set() {
        let mut v = DecompView::default();
        let e = v.entries[0].clone();
        let other = v.entries[1].clone();
        v.tab = DecompTab::Favorites;
        assert!(!v.tab_matches(&e));
        v.toggle_favorite(&e.slug);
        assert!(v.tab_matches(&e));
        assert!(!v.tab_matches(&other));
        assert!(v.favorites_dirty);
        v.toggle_favorite(&e.slug);
        assert!(!v.tab_matches(&e));
        // Kind tabs still gate on kind.
        v.tab = DecompTab::All;
        assert!(v.tab_matches(&e));
    }

    /// A multi-exe install with no saved choice opens the picker
    /// instead of launching — the picker then persists the choice
    /// and launches the selected play exe.
    #[test]
    fn multi_exe_play_opens_picker_then_launches() {
        let mut v = DecompView::default();
        let e = v.entries[0].clone();
        let dir = PathBuf::from("C:/Decomps/multi");
        v.installed_exes.insert(
            e.slug.clone(),
            vec![dir.join("game.exe"), dir.join("launcher.exe")],
        );
        v.play_entry(&e, &dir);
        // No launch yet — the modal owns the choice.
        assert!(v.desktop.is_empty());
        let pk = v.exe_prompt.take().expect("picker opened");
        assert_eq!(pk.mode, PickerMode::Launch);
        assert_eq!(pk.exes.len(), 2);
        // Confirm with launcher selected → bins persist rel paths.
        let mut pk = pk;
        pk.launcher_idx = Some(1);
        v.picker_apply(pk);
        let bins = v.bins.get(&e.slug).expect("bins saved");
        assert_eq!(bins.play, "game.exe");
        assert_eq!(bins.launcher, "launcher.exe");
        assert!(v.bins_dirty);
        assert!(v.notice.is_some() && v.session.is_none());
    }

    /// A saved play choice skips the picker entirely, and the
    /// Launcher press binds the saved launcher exe — both launch
    /// straight into the capture session.
    #[test]
    fn saved_bins_drive_play_and_launcher() {
        let mut v = DecompView::default();
        let e = v.entries[0].clone();
        let dir = std::env::temp_dir().join(format!("decomp_bins_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("game.exe"), b"x").unwrap();
        std::fs::write(dir.join("setup.exe"), b"x").unwrap();
        v.bins.insert(
            e.slug.clone(),
            settings::DecompBins {
                play: "game.exe".into(),
                launcher: "setup.exe".into(),
            },
        );
        v.play_entry(&e, &dir);
        assert!(v.exe_prompt.is_none());
        assert!(v.notice.is_some() && v.session.is_none());
        // The Launcher press resolves `bins.launcher` — and never
        // becomes a captured session (setup tools spawn detached).
        assert_eq!(
            v.launcher_exe(&e, &dir).as_deref(),
            Some(dir.join("setup.exe").as_path())
        );
        v.launch_launcher(&e, &dir);
        assert!(v.desktop.is_empty());
        assert!(v.session.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn release_gate_never_includes_source_or_repo_only() {
        let c = releases::initial();
        assert!(c.entries.len() >= 10);
        assert!(c.entries.iter().all(releases::eligible));
        let mut e = c.entries[0].clone();
        e.builds = vec!["project-source.zip".into(), "symbols-win.zip".into()];
        assert!(!releases::eligible(&e));
        e.builds.clear();
        assert!(!releases::eligible(&e));
        e.builds.push("game-windows-x64.zip".into());
        e.version.clear();
        assert!(!releases::eligible(&e));
        e.version = "v1".into();
        e.slug = "../invalid".into();
        assert!(!releases::eligible(&e));
    }

    #[test]
    fn projects_recent_latest_and_favorites_are_independent() {
        let mut v = DecompView::default();
        v.adopt_catalog(releases::initial());
        let keys: Vec<_> = v.entries.iter().map(|e| e.slug.clone()).collect();
        v.toggle_favorite(&keys[0]);
        for key in &keys { v.record_recent(key.clone()); }
        v.record_recent(keys[7].clone());
        v.set_tab(DecompTab::Recent);
        assert_eq!(v.cards.visible("").len(),10);
        assert_eq!(v.cards.focused_path("").unwrap(),PathBuf::from(&keys[7]));
        v.set_tab(DecompTab::Favorites);
        assert_eq!(v.cards.visible("").len(),1);
        assert_eq!(v.cards.focused_path("").unwrap(),PathBuf::from(&keys[0]));
        v.set_tab(DecompTab::Latest);
        let order = v.sort_order();
        assert!(order.windows(2).all(|pair| browser::date(&v.entries[pair[0]]) >= browser::date(&v.entries[pair[1]])));
    }

    #[test]
    fn setup_archives_are_installable_but_raw_installers_are_manual() {
        let pick = |names: &[&str]| {
            let assets = names.iter().map(|n| serde_json::json!({"name": n, "browser_download_url": n})).collect::<Vec<_>>();
            pick_asset(&assets, &WINDOWS_MARKS, X64_HIT, X64_COMPAT)
        };
        let zip = "TotK-Setup-0.5.3-windows.zip";
        assert_eq!(pick(&[zip]).as_deref(), Some(zip));
        assert_eq!(pick(&["Setup.exe", "game-installer.exe"]), None);
        assert_eq!(pick(&[zip,"portable-win64.zip"]).as_deref(), Some("portable-win64.zip"));
    }

    #[test]
    fn details_reopens_picker_with_saved_choices_without_launching() {
        let mut v = DecompView::default();
        let e = v.entries[0].clone();
        let dir = Path::new("multi");
        v.details = true;
        v.installed_exes.insert(e.slug.clone(),vec![dir.join("setup.exe"),dir.join("game.exe")]);
        v.edit_executables(&e, dir);
        let mut pk = v.exe_prompt.take().unwrap();
        pk.play_idx = 1;
        pk.launcher_idx = Some(0);
        v.picker_apply(pk);
        assert!(v.details && v.desktop.is_empty());
        v.edit_executables(&e, dir);
        let pk = v.exe_prompt.as_ref().unwrap();
        assert_eq!((pk.mode,pk.play_idx,pk.launcher_idx),(PickerMode::SaveOnly,1,Some(0)));
    }

    #[test]
    fn picker_returns_to_origin_without_changing_saved_choices() {
        let ctx = egui::Context::default();
        for details in [true,false] {
            let mut v = DecompView::default();
            let e = v.entries[0].clone();
            let dir = Path::new("multi");
            v.details = details;
            v.open_exe_picker(&e, dir, vec![dir.join("game.exe"),dir.join("setup.exe")], PickerMode::SaveOnly);
            assert!(v.dismiss_picker(&ctx));
            assert!(!v.dismiss_picker(&ctx));
            assert_eq!(v.details, details);
            assert!(!v.bins_dirty);
        }
    }

    #[test]
    fn project_flow_paints_actions_below_art_and_clicks_details() {
        for (width, height) in [(900., 560.), (2100., 1420.)] {
            let mut v = DecompView::default();
            v.catalog_started = true;
            v.cover_req_rx = None;
            let mut catalog = releases::initial();
            for entry in &mut catalog.entries {
                entry.name = "Project Test".into();
            }
            v.adopt_catalog(catalog);
            let ctx = egui::Context::default();
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height));
            let mut cfg = settings::Emulation::default();
            cfg.decomp_layout_mode = 0;
            let mut frame = |events| ctx.run_ui(egui::RawInput {
                screen_rect: Some(screen), events, ..Default::default()
            }, |ui| {
                view(ui, screen, 1., true, &mut v, &mut cfg, &settings::Carousel::default(), 1.);
            });
            let mut out = frame(vec![]);
            out.textures_delta.clear();
            let label = |name: &str| out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == name =>
                    Some(Rect::from_min_size(t.pos, t.galley.size())),
                _ => None,
            }).unwrap_or_else(|| panic!("missing {name}"));
            let details = label("Details");
            let title = label("Project Test");
            let cover = out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Path(path) if path.closed && path.points.len() > 8 => {
                    let r = Rect::from_points(&path.points);
                    ((r.center().x - width / 2.).abs() < 2. && r.height() > height * 0.2).then_some(r)
                }
                _ => None,
            }).expect("center cover rim");
            assert!(cover.bottom() < details.top() && details.bottom() < title.top(),
                "cover {cover:?}, actions {details:?}, title {title:?}");
            let pos = details.center();
            for pressed in [true, false] {
                frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
                }]).textures_delta.clear();
            }
            assert!(v.details);
        }
    }

    #[test]
    fn browser_paints_all_layouts_and_overlays_offline() {
        let mut v = DecompView::default();
        v.catalog_started = true;
        v.cover_req_rx = None;
        v.adopt_catalog(releases::initial());
        let ctx = egui::Context::default();
        let mut cfg = settings::Emulation::default();
        for width in [820., 1600.] {
            for mode in [0,1,2,3,0] {
                v.set_tab(DecompTab::Latest);
                cfg.decomp_layout_mode = mode;
                v.details = mode == 2 || mode == 3;
                if mode == 3 {
                    let e = v.entries[0].clone();
                    let dir = Path::new("multi");
                    v.open_exe_picker(&e,dir,vec![dir.join("game.exe"),dir.join("setup.exe")],PickerMode::SaveOnly);
                } else { v.exe_prompt = None; }
                v.filter_open = mode == 1;
                let screen = Rect::from_min_size(Pos2::ZERO,Vec2::new(width,width*0.62));
                let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                    view(ui,screen,1.,true,&mut v,&mut cfg,&settings::Carousel::default(),1.);
                });
                out.textures_delta.clear();
                assert!(out.shapes.len() > 15);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Downloads a real release into the isolated test root without launching it"]
    fn stage_release_without_launching() {
        let dl = Default::default();
        let catalog = releases::initial();
        for (repo, exe) in [("peiikai/LASRecomp", "lasrecomp.exe"),
            ("valentderah/totk-pc-recomp", "TotK-Setup.exe"), ("HarbourMasters/Starship", "")] {
            let e = catalog.entries.iter().find(|e| e.repo.eq_ignore_ascii_case(repo)).unwrap();
            let dir = download_work(&dl, e).unwrap_or_else(|err| panic!("{repo}: {err}"));
            assert!(installed_release(Path::new(&dir)).is_some());
            let files = find_exes(Path::new(&dir));
            assert!(!files.is_empty());
            if !exe.is_empty() { assert!(files[0].ends_with(exe)); }
        }
    }
}
