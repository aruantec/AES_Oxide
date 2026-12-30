//! Persistent settings, saved to
//! `%LOCALAPPDATA%\AES_Oxide\Settings\Settings.json` on Windows
//! (the equivalent per-OS data dir elsewhere).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const APP_DIR: &str = "AES_Oxide";

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Settings {
    pub window: Window,
    /// Virtual window size at which the main widgets have their preferred size.
    pub widget_canvas: [f32; 2],
    pub clock: Clock,
    pub player: Player,
    /// The "Player Info" widget (Lacrima's WidgetSettingsKey=PlayerInfo)
    /// — track/artist/album + "position / duration" strip above the
    /// main menu. Same fractional-offset semantics as `Player`.
    pub player_info: Player,
    pub effects: Effects,
    pub library: Library,
    pub spectrum: Spectrum,
    /// Cover-view presentation: Lacrima's CoverLayoutMode +
    /// CarouselSpacing/Scale/VerticalOffset/SideTranslation/
    /// StackSpacing/UseFullCoverSize and CardGrid scale/spacing.
    pub carousel: Carousel,
    /// 10-band equalizer gains, persisted so the DSP state restores.
    pub equalizer: Equalizer,
    /// Audio-tab "ReplayGain / Normalization" and "Playback Options"
    /// sections (Lacrima's SettingsViewModel audio settings).
    pub audio: Audio,
    /// Emulation-tab "Miscellaneous" + "Gameplay Recording" sections
    /// (Lacrima's EmulationUseFirstItemCover / EmulationGameplayAutoplay /
    /// EmulationUseBackCoverLetterboxFill / GameplayRecordingOutputDirectory).
    pub emulation: Emulation,
    /// Updates tab — startup check toggle + the release tag the user
    /// dismissed (a newer tag still re-prompts).
    pub updates: Updates,
    pub ui: Ui,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Window {
    pub width: f32,
    pub height: f32,
    /// Outer position of the normal window — restored when switching
    /// back from the mini shell. Session-only: never serialized, so a
    /// fresh launch always centers (`None`).
    #[serde(skip)]
    pub x: Option<f32>,
    #[serde(skip)]
    pub y: Option<f32>,
    /// The compact mini-player shell instead of the normal view
    /// stack — a window closed in mini mode reopens in mini mode.
    #[serde(default)]
    pub mini: bool,
    /// The mini shell keeps its own geometry; the normal window's
    /// rect is restored as-is when switching back.
    #[serde(default = "Window::default_mini_width")]
    pub mini_width: f32,
    #[serde(default = "Window::default_mini_height")]
    pub mini_height: f32,
    /// Mini window's outer position — same session-only rule as
    /// `x`/`y`: restored on mode switches, never on a fresh launch.
    #[serde(skip)]
    pub mini_x: Option<f32>,
    #[serde(skip)]
    pub mini_y: Option<f32>,
}

impl Window {
    fn default_mini_width() -> f32 {
        crate::mini::DEFAULT_SIZE.x
    }
    fn default_mini_height() -> f32 {
        crate::mini::DEFAULT_SIZE.y
    }
}

impl Default for Window {
    fn default() -> Self {
        Self {
            width: 960.0,
            height: 600.0,
            x: None,
            y: None,
            mini: false,
            mini_width: Self::default_mini_width(),
            mini_height: Self::default_mini_height(),
            mini_x: None,
            mini_y: None,
        }
    }
}

/// Clock rect stored as fractions of the content area (the region
/// below the title bar), so it restores proportionally at any window
/// size. Values outside 0..=1.5 are treated as legacy absolute-unit
/// saves and fall back to the default layout.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Clock {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub visible: bool,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            left: 36.0,
            top: 28.0,
            width: 170.0,
            height: 110.0,
            visible: true,
        }
    }
}

/// UI-tab "Effects" options (the Lacrima rain layer).
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Effects {
    /// Allow the current song to color controls and visual effects.
    pub song_tint: bool,
    pub show_lacrima: bool,
    /// Tint the rain drops with the cover palette (like the
    /// cover-colored shadertoys) instead of white.
    pub lacrima_cover_color: bool,
    pub lacrima_count: u32,
    pub show_edge_border: bool,
    pub animate_title: bool,
    /// UI-tab "ShaderToy" section (Lacrima's ShowShaderToy +
    /// SelectedShadertoy — the shader's file-stem name).
    pub show_shadertoy: bool,
    pub shadertoy: String,
    /// Independent selections for Sakura Frequency and Crimson Nocturne.
    pub shader_designs: [u8; 2],
    pub shader_widget_anchor: Option<[f32; 2]>,
    pub shader_widget_size: Option<[f32; 2]>,
    pub hide_shader_widget: bool,
    /// Album tiles keep their bottom title bar + count badge painted.
    /// Off hides them behind a per-tile hover reveal (fade in/out) so
    /// the strip shows bare covers.
    pub show_album_title_bar: bool,
}

/// The background shader used when none is chosen.
pub const DEFAULT_SHADERTOY: &str = "Neon Ronin";

/// No background shader chosen (an empty name): the default one.
fn unset_shadertoy_to_default(e: &mut Effects) {
    if e.shadertoy.trim().is_empty() {
        e.shadertoy = DEFAULT_SHADERTOY.to_string();
    }
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            song_tint: true,
            show_lacrima: false,
            lacrima_cover_color: false,
            lacrima_count: 100,
            show_edge_border: false,
            animate_title: true,
            show_shadertoy: true,
            shadertoy: DEFAULT_SHADERTOY.to_string(),
            shader_designs: [0, 1],
            shader_widget_anchor: None,
            shader_widget_size: None,
            hide_shader_widget: false,
            show_album_title_bar: true,
        }
    }
}

/// Player turntable widget rect — same fractional semantics as
/// `Clock`; negative `left` means "not placed yet" so the widget
/// computes the Lacrima default (disc centered on the ShaderToy
/// origin).
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Player {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub visible: bool,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            left: -1.0,
            top: -1.0,
            width: 0.0,
            height: 0.0,
            visible: true,
        }
    }
}

/// Media library roots: folders scanned for album folders (a directory
/// that directly contains audio files becomes an album tile).
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct AlbumFeed {
    pub link: String,
    /// Stable source identity. Bare UC… for a channel, playlist:<id> for a list.
    pub channel: String,
    pub ids: Vec<String>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub published: std::collections::BTreeMap<String, i64>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Library {
    pub album_feeds: std::collections::BTreeMap<String, AlbumFeed>,
    pub music_roots: Vec<PathBuf>,
    /// Album dir paths in the user's drag order; applied on top of the
    /// scan order, with unknown (new) albums appended at the end.
    pub album_order: Vec<String>,
    /// URL media items per album dir (Lacrima persists url children
    /// with the album). Key = album dir string, value = added urls.
    pub url_items: std::collections::BTreeMap<String, Vec<String>>,
    /// Item paths per album dir in the user's drag order; applied on
    /// top of the scan order the way `album_order` is — unknown (new)
    /// items keep their scan order at the end.
    pub item_order: std::collections::BTreeMap<String, Vec<String>>,
    /// Local files added via "Add Files" — paths outside the album's
    /// scanned folder that persist with the album the way url_items
    /// do (Lacrima serializes Children including added items).
    /// Key = album dir string.
    pub added_items: std::collections::BTreeMap<String, Vec<String>>,
    /// Album dirs removed via "Delete Album" — filtered out of every
    /// scan so they don't resurrect on rescan.
    pub excluded_albums: Vec<String>,
    /// File tracks removed from an album via the card Delete or Clear
    /// Album — kept out of `Album.tracks` on every scan merge so
    /// deletions persist across reopen/rescan (Lacrima serializes the
    /// reduced Children list; our scan re-reads the folder, so the
    /// exclusion is what carries the deletion forward). Key = album
    /// dir string, value = removed track paths.
    pub excluded_tracks: std::collections::BTreeMap<String, Vec<String>>,
    /// Virtual albums — created via "Create Album" or imported from
    /// .apl files — no backing folder, re-created on top of every
    /// scan result. Both produce the identical record: `dir` is a
    /// synthetic "apl://..." key also used in `url_items`.
    #[serde(alias = "ImportedAlbums")]
    pub virtual_albums: Vec<VirtualAlbum>,
    /// The album loaded in the cover view / mini list when the app
    /// last closed — reopened once the scan lands at next launch.
    pub last_album: Option<String>,
    /// The track loaded when the app last closed — restored selected
    /// (cover, waveform, list highlight) once `last_album` reopens,
    /// without starting playback.
    pub last_track: Option<String>,
    /// "Rename Album" display-title overrides, keyed by album dir —
    /// folder names on disk are never touched, and virtual albums'
    /// `apl://` keys stay stable while their labels change.
    pub album_titles: std::collections::BTreeMap<String, String>,
    /// Last session's album list in display order (dirs incl. virtual
    /// keys) — written at each scan's end, read at startup so the row
    /// renders instantly in final order while the rescan streams the
    /// real albums into their slots.
    pub cached_albums: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct VirtualAlbum {
    pub dir: String,
    pub title: String,
}

impl Default for VirtualAlbum {
    fn default() -> Self {
        Self {
            dir: String::new(),
            title: String::new(),
        }
    }
}

/// Audio-tab "Spectrum" options for the music-view analyzer bars
/// (Lacrima's SpectrumHeight/BarWidth/BarSpacing/ShowMusicSpectrum/
/// UseMusicSpectrumCoverColors/SpectrumColor0..4 settings).
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Spectrum {
    /// Bar stack height in virtual px (slider range 50..1000).
    pub height: f32,
    /// Logical bar width, rendered at 0.8x (slider 10..100).
    pub bar_width: f32,
    /// Gap between bars (slider 0..100).
    pub bar_spacing: f32,
    /// ShowMusicSpectrum — whether the bars draw at all.
    pub show: bool,
    /// UseMusicSpectrumCoverColors — derive the bar gradient from the
    /// playing album's cover instead of the configured stops.
    pub cover_colors: bool,
    /// SpectrumColor0..4: the manual 5-stop gradient (RGB).
    pub gradient: [[u8; 3]; 5],
    /// The mini shell's extension toggles — Lacrima's persisted
    /// IsVisualizerActive / IsEqualizerActive; the ExtensionArea is
    /// single-slot so turning one on clears the other.
    pub mini_visualizer: bool,
    pub mini_equalizer: bool,
}

impl Default for Spectrum {
    fn default() -> Self {
        Self {
            height: 170.0,
            bar_width: 15.0,
            bar_spacing: 5.0,
            show: true,
            cover_colors: true,
            // _presetSpectrumColors: the default rainbow.
            gradient: [
                [0x00, 0xCC, 0xFF],
                [0x33, 0x33, 0xFF],
                [0xCC, 0x00, 0xCC],
                [0xFF, 0x00, 0x4D],
                [0xFF, 0xB3, 0x00],
            ],
            mini_visualizer: false,
            mini_equalizer: false,
        }
    }
}

/// Cover-view presentation options for the loaded album's track items.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Carousel {
    /// CoverLayoutMode: 0 = Carousel, 1 = VerticalGrid, 2 = HorizontalGrid.
    pub layout_mode: u8,
    /// CarouselSpacing — spacing multiplier in the projection.
    pub spacing: f32,
    /// CarouselScale — item size multiplier.
    pub scale: f32,
    /// CarouselVerticalOffset — px the cover cluster sits above center.
    pub vertical_offset: f32,
    /// CarouselSideTranslation — how far side items fan outward.
    pub side_translation: f32,
    /// CarouselStackSpacing — extra per-index stack offset.
    pub stack_spacing: f32,
    /// CarouselUseFullCoverSize — render covers at natural aspect
    /// (clamped to 1.35) instead of a fixed square frame.
    pub use_full_cover_size: bool,
    /// CardGrid base card width in px (Lacrima's BaseCardWidth*CardScale
    /// = 200*1.88).
    pub card_size: f32,
    /// CardGridSpacing — px between cards.
    pub card_spacing: f32,
    /// CardGridOpacity — opacity multiplier on grid cards.
    pub card_opacity: f32,
    /// CardGridBackgroundColor — the content row's background (RGB).
    pub grid_bg: [u8; 3],
}

impl Default for Carousel {
    fn default() -> Self {
        Self {
            layout_mode: 0,
            spacing: 0.74,
            scale: 2.0,
            vertical_offset: -165.0,
            side_translation: 198.0,
            stack_spacing: 198.0,
            use_full_cover_size: true,
            card_size: 376.0,
            card_spacing: 16.0,
            card_opacity: 1.0,
            grid_bg: [0x10, 0x10, 0x10],
        }
    }
}

/// Audio-tab "ReplayGain / Normalization" + "Playback Options"
/// sections. Field names serialize to Lacrima's SettingsViewModel
/// property names so a shared Settings.json reads identically.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Audio {
    /// SmoothVolumeChange — ramp gain changes (~50ms) instead of
    /// snapping. (Lacrima stores it but its mpv backend snaps; ours
    /// actually ramps in the output callback.)
    pub smooth_volume_change: bool,
    /// LogarithmicVolumeControl — quadratic volume curve, more travel
    /// at low volumes (Lacrima squares the 0..100 level).
    pub logarithmic_volume_control: bool,
    /// LoudnessCompensatedVolume — ISO 226-inspired low-volume boost;
    /// Lacrima applies a 2/3-power mapping on top of the level.
    pub loudness_compensated_volume: bool,
    /// ReplayGainEnabled — master switch for all gain normalization.
    pub replay_gain_enabled: bool,
    /// ReplayGainAnalyzeOnTheFly — measure the track's loudness while
    /// decoding when no ReplayGain tag exists.
    pub replay_gain_analyze_on_the_fly: bool,
    /// ReplayGainUseTags — read REPLAYGAIN_* tags first.
    pub replay_gain_use_tags: bool,
    /// ReplayGainPreampDb — dB added to analyzed gains.
    pub replay_gain_preamp_db: f32,
    /// ReplayGainTagsPreampDb — dB added to tag gains.
    pub replay_gain_tags_preamp_db: f32,
    /// ReplayGainTagSource — 0 = Track, 1 = Album (the preferred tag
    /// tried first; the other is the fallback either way).
    pub replay_gain_tag_source: u8,
    /// RestartOnResumeEnabled — resuming a track that was paused
    /// within the first N seconds rewinds to the start.
    pub restart_on_resume_enabled: bool,
    /// RestartOnResumeThresholdSeconds (slider 0..20).
    pub restart_on_resume_threshold_seconds: f32,
    /// PauseWhenVolumeIsZero — setting the volume to 0 pauses; raising
    /// it again resumes.
    pub pause_when_volume_is_zero: bool,
    /// SilenceAdvanceDelayMs — wait after playback enters the track's
    /// trailing-silence region (measured off the generated waveform)
    /// before ending the track early.
    pub silence_advance_delay_ms: u32,
    /// AiNoiseReduction (Rustified-only — no Lacrima equivalent):
    /// spectral-subtraction denoiser for the broadband shimmer neural
    /// codecs leave in AI-generated tracks.
    pub ai_noise_reduction: bool,
    /// VolumeKnobColor (Rustified-only): accent color of the volume
    /// knob's level arc in the transport band.
    pub volume_knob_color: [u8; 3],
    /// The transport's RepeatMode — 0 Off / 1 All / 2 One. Mirrored
    /// from `transport.repeat` so the last mode survives relaunch.
    pub repeat_mode: u8,
    /// Volume — the 0..1 level the knob/slider last set. Mirrored
    /// from the player (or `transport.saved_vol` before one exists)
    /// and pushed back onto freshly created players via
    /// `apply_audio`.
    pub volume: f32,
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            smooth_volume_change: true,
            logarithmic_volume_control: false,
            loudness_compensated_volume: true,
            replay_gain_enabled: false,
            replay_gain_analyze_on_the_fly: true,
            replay_gain_use_tags: true,
            replay_gain_preamp_db: 0.0,
            replay_gain_tags_preamp_db: 0.0,
            // Lacrima defaults the tag source ComboBox to "Album".
            replay_gain_tag_source: 1,
            restart_on_resume_enabled: false,
            restart_on_resume_threshold_seconds: 10.0,
            pause_when_volume_is_zero: false,
            silence_advance_delay_ms: 500,
            ai_noise_reduction: false,
            volume_knob_color: [0x3F, 0xD8, 0xE8],
            repeat_mode: 0,
            volume: 0.8,
        }
    }
}

/// GameCube IPL preference when firmware startup is enabled. The built-in
/// AES GCX startup is the default; a chosen regional dump that is missing
/// falls back to it at launch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum GcnIpl {
    #[default]
    Builtin,
    Usa,
    Eur,
    Jap,
    #[serde(other)]
    Auto,
}

/// Emulation tab settings (Lacrima's SettingsOverlay Emulation tab).
/// The per-console handler configuration is view-model state in the
/// prototype — only the plain options persist here.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Emulation {
    pub phone_audio_only: bool,
    pub pc_audio_only: bool,
    pub phone_volume: f32,
    pub remote_game_volume: f32,
    pub remote_to_tray: bool,
    pub remote_accent: Option<[u8; 3]>,
    /// EmulationUseFirstItemCover — album tiles show the first ROM
    /// item's cover instead of the section art.
    pub use_first_item_cover: bool,
    /// EmulationGameplayAutoplay — start the gameplay preview the
    /// moment a cover is highlighted instead of after the dwell delay.
    pub gameplay_autoplay: bool,
    /// EmulationUseBackCoverLetterboxFill — fill the capture's
    /// letterbox bars with the game's back cover art.
    pub back_cover_letterbox_fill: bool,
    /// The emulation band's cover-layout mode: 0 = Carousel,
    /// 1 = VerticalGrid, 2 = HorizontalGrid (default), 3 = TextList. Independent of the
    /// music band's Carousel.LayoutMode (Lacrima shares one global
    /// CoverLayoutMode; the views cycle their own here).
    pub cover_layout_mode: u8,
    /// The Re/Decomp view's cover-layout mode — same layout mapping,
    /// independent of `cover_layout_mode`; defaults to the
    /// horizontal card rows.
    pub decomp_layout_mode: u8,
    /// GameplayRecordingOutputDirectory — where recorded videos land.
    pub recording_dir: String,
    /// Emulator executable paths keyed by handler id (Lacrima's
    /// per-section EmulatorPath, e.g. "xenia" → …\xenia.exe).
    pub emulators: std::collections::BTreeMap<String, String>,
    /// Game file paths keyed by section key (e.g. "X360" → roms).
    pub games: std::collections::BTreeMap<String, Vec<String>>,
    pub arcade_system: String,
    /// Console-section keys in the user's drag order (Lacrima's
    /// EmulationViewModel "AlbumOrder") — applied over the catalog
    /// order, unknown sections appended.
    pub section_order: Vec<String>,
    /// Section key → handler id (Lacrima's per-section
    /// `EmulationSectionConfiguration.DefaultHandlerId`) — which
    /// configured handler launches games for that console.
    pub default_handlers: std::collections::BTreeMap<String, String>,
    pub xbox_files: [String; 4],
    pub xbox_system_boot: Option<bool>,
    /// Shared 3DS layout index, with bit 7 set for swapped screens.
    pub three_ds_layout: u8,
    pub three_ds_overlay: ThreeDsOverlay,
    /// The built-in 32X core boots with Sega's boot ROMs from
    /// `Emulators/32X/AruanGEN/bios` instead of its own start-up. Off by
    /// default — no BIOS is needed; missing files fall back at launch.
    pub sega32x_real_bios: bool,
    /// The built-in Dreamcast core starts through the console's own BIOS
    /// (`dc_boot.bin` + `dc_flash.bin` from `Emulators/DC/AruanGEN/bios`)
    /// instead of its built-in start-up. Off by default; missing files
    /// fall back at launch. The BIOS's flash writes go to a copy in the
    /// saves folder, never to the user's dump.
    pub dc_real_bios: bool,
    /// The built-in Saturn core boots through the console's boot ROM (a
    /// 512 KiB `saturn_bios.bin` / `sega_101.bin` / `mpr-17933.bin` in
    /// `Emulators/SATURN/AruanGEN/bios`) instead of its built-in start-up.
    /// Off by default; a missing file falls back at launch.
    pub saturn_real_bios: bool,
    /// Attempt the disc region's optional GameCube startup ROM.
    pub gcn_real_bios: bool,
    pub gcn_ipl_region: GcnIpl,
    /// Wii common key for retail Wii discs: typed as 32 hex digits, or the
    /// path of a key file (raw 16 bytes or text holding hex keys, such as a
    /// BootMii keys list). Empty leaves retail discs locked. Only handed to
    /// AruanGCX at launch, never logged.
    pub wii_key: String,
    /// Keys for Wii U disc images (.wud, .wux): the path of a keys.txt with
    /// one key per line, or one key typed as 32 hex digits. Only handed to
    /// AruanGCX at launch, never logged.
    pub wiiu_keys: String,
    /// Folder with the Mii data of the owner's Wii U (FFLRes*.dat). Empty uses the
    /// data built into AruanGCX, which runs the games but has no Mii heads.
    pub wiiu_mii_dir: String,
    /// Layout of the TV and the GamePad, packed like that of the 3DS. Only the TV at first,
    /// which takes touches too. The name differs from that of the first builds, whose
    /// default was the overlay.
    #[serde(rename = "WiiuScreens")]
    pub wiiu_layout: u8,
    pub wiiu_overlay: ThreeDsOverlay,
    /// Show the GamePad also in Wii U games that can be played without it.
    pub wiiu_gamepad_always: bool,
    /// Play on the screen of the GamePad, in every Wii U game.
    pub wiiu_gamepad_mode: bool,
    /// The Dreamcast's system language (what games read from the
    /// console's settings): 0 = Default (English with the built-in
    /// start-up, the BIOS's own setting with the real BIOS), 1-6 =
    /// Japanese, English, German, French, Spanish, Italian (overrides
    /// both). Applied at launch.
    pub dc_language: u8,
    /// Zero follows the system language. Values 1 through 7 select a PS2 language.
    #[serde(default)]
    pub ps2_language: u8,
    /// Physical pad assignments follow the console section, like rendering options.
    pub gamepads: std::collections::BTreeMap<String, PadProfiles>,
    /// Per-section capture/render options (Lacrima's RenderOptions
    /// overlay, "Rendering" tab) — keyed by section key.
    pub render: std::collections::BTreeMap<String, RenderOpts>,
    /// The stats overlay options, shared by every section: they used to
    /// live in each section's `render` entry, so the overlay switched off
    /// whenever another section loaded. None until first set (older
    /// settings files keep their per-section values until then).
    pub stats: Option<StatsOpts>,
    /// Slug set of the Re/Decomp view's "Favorites" tab.
    pub decomp_favorites: Vec<String>,
    #[serde(default)]
    pub decomp_recent: Vec<String>,
    #[serde(default)]
    pub decomp_latest_seen: String,
    /// Per-slug exe choices for multi-exe re/decomp installs — the
    /// play exe and an optional setup launcher, paths relative to
    /// the install dir so they survive a moved tree.
    pub decomp_bins: std::collections::BTreeMap<String, DecompBins>,
    pub decomp_locations: DecompLocations,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct DecompLocations {
    pub default_root: Option<PathBuf>,
    /// Project slug -> parent folder at installation time.
    pub installed_roots: std::collections::BTreeMap<String, PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OverlayCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct ThreeDsOverlay {
    /// Percent of the game viewport width.
    pub width: u8,
    pub opacity: u8,
    pub corner: OverlayCorner,
}

impl Default for ThreeDsOverlay {
    fn default() -> Self {
        Self { width: 18, opacity: 35, corner: OverlayCorner::BottomRight }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct PadMap {
    /// Index by physical PSX-layout bit, store the virtual bit index (255 = unbound).
    pub buttons: [u8; 16],
    pub swap_sticks: bool,
}

impl Default for PadMap {
    fn default() -> Self {
        Self { buttons: std::array::from_fn(|i| i as u8), swap_sticks: false }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PadSource {
    #[default]
    Auto,
    XInput,
    DirectInput,
    WindowsGamingInput,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct PadProfile {
    pub source: PadSource,
    pub name: String,
    pub pads: [PadMap; 4],
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct PadProfiles {
    /// Per-system diagram preference, independent of the input bindings.
    pub playstation: bool,
    pub active: usize,
    pub profiles: Vec<PadProfile>,
}

impl Default for PadProfiles {
    fn default() -> Self {
        Self {
            playstation: false,
            active: 0,
            profiles: vec![PadProfile { name: "Default".into(), ..Default::default() }],
        }
    }
}

/// The two executables a re/decomp install can bind — picked via
/// the two-combobox prompt when an install ships more than one.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct DecompBins {
    /// The exe "Play" launches — relative to the install dir.
    pub play: String,
    /// The setup/config launcher — relative to the install dir;
    /// "" means no launcher was chosen (no Launcher button).
    pub launcher: String,
}

/// Clean: JINC2 on 3D surfaces, sharp bilinear on screen-aligned
/// sprites/text — the default texture filter.
pub const DEFAULT_TEX_FILTER: u8 = 3;

/// Legacy `TexFilter = true/false` settings files decode to the
/// mode ints: `true` was an explicit Bilinear choice and survives the
/// widening; `false` was merely the old default, so it lands on the
/// current default (Clean) instead of Nearest.
fn de_tex_filter<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum F {
        B(bool),
        N(u8),
    }
    Ok(match F::deserialize(d)? {
        F::B(true) => 1,
        F::B(false) => DEFAULT_TEX_FILTER,
        F::N(n) => n.min(3),
    })
}

/// The stats overlay's options — app-wide, not per section.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct StatsOpts {
    pub stats_overlay: bool,
    pub frametime_graph: bool,
    pub gpu_info: bool,
    pub overlay_opacity: f32,
    pub overlay_size: u8,
}

impl Default for StatsOpts {
    fn default() -> Self {
        RenderOpts::default().stats()
    }
}

impl RenderOpts {
    /// The stats overlay part of these options.
    pub fn stats(&self) -> StatsOpts {
        StatsOpts {
            stats_overlay: self.stats_overlay,
            frametime_graph: self.frametime_graph,
            gpu_info: self.gpu_info,
            overlay_opacity: self.overlay_opacity,
            overlay_size: self.overlay_size,
        }
    }

    /// Take the shared stats overlay options.
    pub fn apply_stats(&mut self, s: &StatsOpts) {
        self.stats_overlay = s.stats_overlay;
        self.frametime_graph = s.frametime_graph;
        self.gpu_info = s.gpu_info;
        self.overlay_opacity = s.overlay_opacity;
        self.overlay_size = s.overlay_size;
    }
}

/// Capture presentation options, persisted per emulation section —
/// mirrors the Rendering tab of Lacrima's RenderOptions overlay.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct RenderOpts {
    /// SelectedStretch — 0 Uniform (aspect-fit), 1 UniformToFill
    /// (crop to cover), 2 Fill (stretch, ignores aspect).
    pub stretch: u8,
    /// RenderBrightness — 0.25..2.0 multiplier on capture pixels.
    pub brightness: f32,
    /// RenderSaturation — 0..2.0.
    pub saturation: f32,
    /// RenderOverlayOpacity — stats-overlay panel alpha.
    pub overlay_opacity: f32,
    pub overlay_size: u8,
    /// DisableVSync — applied to the app's present mode at startup.
    pub disable_vsync: bool,
    /// LowLatencyCapture — single-buffered WGC frame pool; applies
    /// on the next game launch.
    pub low_latency: bool,
    /// RemoveArcadePillarboxBars — auto-crop uniform black side
    /// pillars from the capture.
    pub remove_pillars: bool,
    /// ShowStatisticsOverlay — fps/capture stats over the capture.
    pub stats_overlay: bool,
    /// ShowFrametimeGraph — rolling frametime polyline.
    pub frametime_graph: bool,
    /// ShowDetailedGpuInfo — adapter name inside the stats overlay.
    pub gpu_info: bool,
    /// PortalCaptureTint — RGB multiply over the capture.
    pub tint: [u8; 3],
    /// SelectedShaderPath — the capture post-process shader's file
    /// stem ("" = None), applied to the frame on the GPU.
    pub shader: String,
    /// SelectedCaptureAspectRatioKey — "handler" (the emulator's own
    /// aspect) or an explicit ratio ("4:3", "16:9", "21:9", "32:9",
    /// "1:1") that resizes the captured emulator window.
    pub aspect_key: String,
    /// Embedded-core internal resolution multiplier: 0 = Auto, 1 = native
    /// CPU path, 2/4/6/8 = the host-GPU backend renders primitives at
    /// that scale (PSX "Internal Resolution" context menu).
    pub internal_scale: u8,
    /// Texture filtering inside scaled primitives (the host-GPU
    /// backend's "Texture Filter" context menu): 0 Nearest,
    /// 1 Bilinear, 2 JINC2, 3 Clean. Legacy bool values decode false→0,
    /// true→1.
    #[serde(deserialize_with = "de_tex_filter")]
    pub tex_filter: u8,
    /// TrueColor — unquantized 24-bit output on the host-GPU
    /// backend: kills the framebuffer's 5-bit banding on gradients
    /// (the "Color Depth" context menu).
    pub true_color: bool,
    /// Sub-pixel vertex positions on the host-GPU prim stream —
    /// PGXP-style wobble fix (the "Geometry Precision" context menu).
    pub pgxp: bool,
    /// Reconstruct PSX bitmap lettering in the scaled GPU draw stream.
    /// Independent of AruanNR's postprocessing text protection.
    pub psx_smart_hd_text: bool,
    #[serde(default)]
    pub psx_hd_textures: bool,
    /// Optional field character meshes, independent of HD texture pages.
    #[serde(default)]
    pub psx_character_models: bool,
    /// N64 video-interface filters (anti-alias, divot, de-dither): on =
    /// the console's own soft picture, off = crisper (the N64 "VI
    /// Filters" context menu).
    pub vi_filters: bool,
    /// N64 internal resolution: 0 = Auto (the highest scale the load
    /// allows — the default), 1..=4 fixed (the N64 "Internal
    /// Resolution" context menu). Separate from `internal_scale`, which
    /// is the PSX host-GPU scale.
    pub n64_upscale: u8,
    /// Nintendo 3DS internal resolution (embedded AruanNEX): 0 = Auto
    /// (the default — the highest scale the load allows), 1..=8 fixed
    /// (the 3DS "Internal Resolution" context menu).
    pub n3ds_upscale: u8,
    /// Dreamcast internal resolution (embedded AruanGEN, GPU renderer):
    /// 0 = Auto (the default — the highest scale the load allows), 1..=4
    /// fixed (the Rendering panel and the DC "Internal Resolution"
    /// context menu).
    pub dc_upscale: u8,
    /// Xbox internal resolution (embedded AruanBox): 0 = Auto, 1..=8 fixed.
    pub xbox_upscale: u8,
    /// Xbox filter for sprites, menus and lettering: 0 Off, 1 Clean,
    /// 2 JINC2, 3 Contours (the default), 4 Curves.
    pub xbox_filter: u8,
    /// Xbox: 60 fps in games made for 30, where the game keeps its speed.
    pub xbox_sixty: bool,
    /// PS4 internal resolution (embedded AruanPS4): 0 = Auto, 1 the size of the game,
    /// then by name: 2 = 4K, 3 = 6K, 4 = 8K, 5 = 1080p, 6 = 1440p, 7 = 1800p.
    pub ps4_upscale: u8,
    /// PS4 filter for sprites, menus and lettering, like `xbox_filter`.
    pub ps4_filter: u8,
    /// Edge-aware presentation filter for embedded Dreamcast games.
    pub dc_smooth: bool,
    /// Edge-aware presentation filter in the Arcade section.
    pub arcade_smooth: bool,
    /// Model 2 polygon sampling. 0 nearest, 1 bilinear, 2 bilinear with four samples.
    pub model2_filter: u8,
    /// Model 3 internal resolution. 0 adapts to frame time, 1..=4 are fixed.
    pub model3_upscale: u8,
    /// Saturn internal resolution (embedded AruanGEN, GPU renderer): 0 =
    /// Auto (the default), 1..=4 fixed (the Rendering panel and the Saturn
    /// "Internal Resolution" context menu).
    pub saturn_upscale: u8,
    /// PS2 GS scale, 0 for automatic or 1 through 8 for fixed.
    pub ps2_upscale: u8,
    /// Optional smoothing of uploaded 3D textures at higher internal scales.
    pub ps2_smooth_textures: bool,
    /// Contrast-sensitive smoothing on the final PS2 picture.
    pub ps2_aa: bool,
    /// Optional per-section AruanNR pass for built-in PS2 and GameCube.
    pub anr_enabled: bool,
    pub anr_temporal: bool,
    pub anr_generation: bool,
    /// Blend from normal linear sampling (0) to full reconstruction (1).
    pub anr_strength: f32,
    /// PSX display profile: 0 = 3D, 1 = pre-rendered backgrounds, 2 = pixel art.
    pub psx_nr_profile: u8,
    pub psx_nr_text: bool,
    pub psx_nr_dedither: bool,
    /// PSP GPU resolution, 0 for automatic or 1 through 4 for fixed.
    pub psp_upscale: u8,
    /// Bilinear filtering for PSP sprites and pretransformed 2D textures.
    pub psp_smooth_2d: bool,
    /// GameCube GPU resolution (0 = automatic) and scanout filters.
    pub gcn_upscale: u8,
    pub gcn_smooth: bool,
    pub gcn_aa: bool,
    pub gcn_sharpness: u8,
    pub gcn_deblur: bool,
    pub gcn_deinterlace: u8,
    /// Reconstruct low-resolution Saturn edges at presentation time.
    pub saturn_smooth: bool,
    /// N64 port 1 accessory, the section default (`n64::ACC_*`: 0 Auto
    /// = Rumble Pak unless the game saves on the Controller Pak, 1
    /// Controller Pak, 2 Rumble Pak, 3 None); a game's own choice in its
    /// `.meta` wins (the capture menu's "Accessory").
    pub n64_accessory: u8,
    /// Rumble Pak → gamepad vibration (on by default) and its strength
    /// (0..1).
    pub n64_rumble: bool,
    pub n64_rumble_strength: f32,
}

impl Default for RenderOpts {
    fn default() -> Self {
        Self {
            stretch: 0,
            brightness: 1.0,
            saturation: 1.0,
            overlay_opacity: 0.55,
            overlay_size: 100,
            disable_vsync: false,
            low_latency: true,
            remove_pillars: false,
            stats_overlay: false,
            frametime_graph: false,
            gpu_info: false,
            tint: [255, 255, 255],
            shader: String::new(),
            aspect_key: "handler".into(),
            internal_scale: 0,
            tex_filter: DEFAULT_TEX_FILTER,
            // 24-bit output is the sane default — the 5-bit
            // quantization only exists for native fidelity.
            true_color: true,
            pgxp: false,
            // The core's launch override seeds missing preferences only.
            psx_smart_hd_text: std::env::var("PSX_SMART_HD_TEXT").as_deref() == Ok("1"),
            psx_hd_textures: false,
            psx_character_models: false,
            vi_filters: true,
            n64_upscale: 0,
            n3ds_upscale: 0,
            dc_upscale: 0,
            xbox_upscale: 0,
            xbox_filter: 3,
            xbox_sixty: false,
            ps4_upscale: 0,
            ps4_filter: 3,
            dc_smooth: false,
            arcade_smooth: false,
            model2_filter: 2,
            model3_upscale: 0,
            saturn_upscale: 0,
            ps2_upscale: 0,
            ps2_smooth_textures: false,
            ps2_aa: false,
            anr_enabled: false,
            anr_temporal: true,
            anr_generation: false,
            anr_strength: 1.0,
            psx_nr_profile: 0,
            psx_nr_text: true,
            psx_nr_dedither: true,
            psp_upscale: 0,
            psp_smooth_2d: false,
            gcn_upscale: 0,
            gcn_smooth: true,
            gcn_aa: false,
            gcn_sharpness: 0,
            gcn_deblur: false,
            gcn_deinterlace: 0,
            saturn_smooth: false,
            n64_accessory: 0,
            n64_rumble: true,
            n64_rumble_strength: 1.0,
        }
    }
}

impl Default for Emulation {
    fn default() -> Self {
        Self {
            phone_audio_only: false,
            pc_audio_only: false,
            phone_volume: 1.,
            remote_game_volume: 1.,
            remote_to_tray: false,
            remote_accent: None,
            use_first_item_cover: true,
            gameplay_autoplay: false,
            back_cover_letterbox_fill: false,
            cover_layout_mode: 2,
            decomp_layout_mode: 2,
            // Lacrima: MyVideos/AES_Lacrima, else DataRoot/Recordings.
            recording_dir: dirs::video_dir()
                .map(|d| d.join("AES_Oxide").to_string_lossy().into_owned())
                .or_else(|| {
                    data_root().map(|d| d.join("Recordings").to_string_lossy().into_owned())
                })
                .unwrap_or_default(),
            emulators: Default::default(),
            games: Default::default(),
            arcade_system: String::new(),
            section_order: Default::default(),
            default_handlers: Default::default(),
            xbox_files: Default::default(),
            xbox_system_boot: None,
            three_ds_layout: 0,
            three_ds_overlay: ThreeDsOverlay::default(),
            sega32x_real_bios: false,
            dc_real_bios: false,
            saturn_real_bios: false,
            gcn_real_bios: true,
            gcn_ipl_region: GcnIpl::Builtin,
            wii_key: String::new(),
            wiiu_keys: String::new(),
            wiiu_mii_dir: String::new(),
            // Only the TV.
            wiiu_layout: 1,
            wiiu_overlay: ThreeDsOverlay::default(),
            wiiu_gamepad_always: false,
            wiiu_gamepad_mode: false,
            dc_language: 0,
            ps2_language: 0,
            gamepads: Default::default(),
            render: Default::default(),
            stats: None,
            decomp_favorites: Default::default(),
            decomp_recent: vec![],
            decomp_latest_seen: String::new(),
            decomp_bins: Default::default(),
            decomp_locations: Default::default(),
        }
    }
}

/// 10-band equalizer gains in dB (ISO centers 31Hz..16kHz, ±12dB) —
/// the mini-player style EQ drawer between transport and waveform.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Equalizer {
    pub bands: [f32; 10],
}

impl Default for Equalizer {
    fn default() -> Self {
        Self { bands: [0.0; 10] }
    }
}

/// Self-update prefs (Updates tab): whether to check on start and
/// the tag the user last dismissed.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Updates {
    pub check_on_start: bool,
    pub skipped_version: Option<String>,
    /// Pre-releases count as updates and get their own list.
    pub include_prereleases: bool,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            check_on_start: true,
            skipped_version: None,
            include_prereleases: false,
        }
    }
}

/// Global appearance and scaling preferences.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Ui {
    /// None follows the window. Only an explicit user choice pins the size.
    pub scale_percent: Option<f32>,
    // Read the old inverse zoom fields once. Do not write a computed Auto
    // value back to disk or it would become a manual override on restart.
    #[serde(skip_serializing)]
    pub scale_factor: Option<f32>,
    #[serde(skip_serializing)]
    pub scale_manual: Option<f32>,
    /// "Show knob" (UI tab) — the grab-knob affordance on the pill
    /// progress bars (carousel + mini seek/volume). Off keeps the
    /// plain fill look.
    pub progress_knob: bool,
    /// Draw the AES arrow and halo in place of the system pointer.
    pub custom_cursor: bool,
    /// "Mini buttons" (UI tab) — the mini shell's media-controls
    /// scale on top of its bar-height sizing: 1.0 is the tuned look,
    /// ~0.7 is the minimum, ~1.5 fills the bar without the play
    /// button clipping its edges.
    pub mini_btn_scale: f32,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            scale_percent: None,
            scale_factor: None,
            scale_manual: None,
            progress_knob: false,
            custom_cursor: true,
            mini_btn_scale: 1.0,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            window: Window::default(),
            widget_canvas: [0.0; 2],
            clock: Clock::default(),
            // Keep the separate Player Info controls visible over the shader.
            player: Player { visible: false, ..Player::default() },
            player_info: Player::default(),
            effects: Effects::default(),
            library: Library::default(),
            spectrum: Spectrum::default(),
            carousel: Carousel::default(),
            equalizer: Equalizer::default(),
            audio: Audio::default(),
            emulation: Emulation::default(),
            updates: Updates::default(),
            ui: Ui::default(),
        }
    }
}

pub fn path() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join(APP_DIR).join("Settings").join("Settings.json"))
}

/// `%LOCALAPPDATA%\AES_Oxide` — the app's data root (Settings/,
/// Tools/, caches, Shaders/), opened by Settings' "Open AES
/// Directory" button.
pub fn data_root() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join(APP_DIR))
}

/// First-run rebrand check: a pre-rename `%LOCALAPPDATA%\AES_Rustified`
/// (`~/.local/share/AES_Rustified` on Linux) exists and the AES_Oxide
/// root does not — data migration is needed (prompted + performed in
/// main before anything else touches the data root).
pub fn legacy_data_pending() -> bool {
    dirs::data_local_dir()
        .map(|d| legacy_pending_at(&d))
        .unwrap_or(false)
}

fn legacy_pending_at(base: &Path) -> bool {
    base.join("AES_Rustified").is_dir() && !base.join(APP_DIR).exists()
}

/// Same-volume rename `AES_Rustified` -> `AES_Oxide` under the platform
/// data root, so Settings/, Decomps/, Tools/ and caches move intact.
pub fn migrate_data_root() -> std::io::Result<()> {
    let Some(base) = dirs::data_local_dir() else { return Ok(()) };
    migrate_at(&base)
}

fn migrate_at(base: &Path) -> std::io::Result<()> {
    std::fs::rename(base.join("AES_Rustified"), base.join(APP_DIR))
}

pub fn load() -> Settings {
    let Some(path) = path() else {
        return Settings::default();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Settings::default();
    };
    let mut settings = match serde_json::from_str::<Settings>(&text) {
        Ok(s) => s,
        Err(_) => {
            // Never let one bad/missing field wipe the whole config:
            // keep the unreadable file for recovery and fall back to
            // parsing each section independently (a broken section
            // alone returns its defaults).
            let _ = std::fs::copy(&path, path.with_extension("corrupt.json"));
            let mut s = Settings::default();
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                section(&v, "Window", &mut s.window);
                section(&v, "Clock", &mut s.clock);
                section(&v, "Player", &mut s.player);
                section(&v, "PlayerInfo", &mut s.player_info);
                section(&v, "Effects", &mut s.effects);
                section(&v, "Library", &mut s.library);
                section(&v, "Spectrum", &mut s.spectrum);
                section(&v, "Carousel", &mut s.carousel);
                section(&v, "Equalizer", &mut s.equalizer);
                section(&v, "Audio", &mut s.audio);
                section(&v, "Emulation", &mut s.emulation);
                section(&v, "Ui", &mut s.ui);
            }
            s
        }
    };
    unset_shadertoy_to_default(&mut settings.effects);
    // Drop retired handler overrides so old libraries use their built-in defaults.
    retire_handlers(&mut settings.emulation);
    if let Some(handler) = settings.emulation.default_handlers.get_mut("DOS")
        && handler.eq_ignore_ascii_case("aruanbox")
    {
        *handler = "aruandos".into();
    }
    settings
}

/// Handlers AES no longer offers: its own cores run these systems.
const RETIRED: [&str; 8] = ["retroarch", "pcsx2", "cemu", "dolphin", "flycast", "xemu", "shadps4", "duckstation"];

fn retire_handlers(cfg: &mut Emulation) {
    let old = |h: &str| RETIRED.iter().any(|r| h.eq_ignore_ascii_case(r));
    cfg.emulators.retain(|h, _| !old(h));
    cfg.default_handlers.retain(|_, h| !old(h));
}

fn section<T: serde::de::DeserializeOwned>(v: &serde_json::Value, name: &str, out: &mut T) {
    if let Some(s) = v.get(name) {
        if let Ok(parsed) = serde_json::from_value::<T>(s.clone()) {
            *out = parsed;
        }
    }
}

pub fn save(settings: &Settings) {
    if let Some(p) = path() {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(settings) {
            // Write to a temp file then atomically swap — a crash or
            // force-close mid-write can never leave a truncated file.
            let tmp = p.with_extension("tmp");
            if std::fs::write(&tmp, &json).is_ok() {
                if p.exists() {
                    let _ = std::fs::copy(&p, p.with_extension("bak"));
                }
                if std::fs::rename(&tmp, &p).is_err() {
                    let _ = std::fs::copy(&tmp, &p);
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    /// Settings of an older AES that name an emulator our own cores have
    /// replaced lose that choice; the emulators still offered keep theirs.
    #[test]
    fn retired_handlers_leave_the_settings() {
        let mut cfg = super::Emulation::default();
        for (key, handler) in [("PS2", "pcsx2"), ("WIIU", "Cemu"), ("GCN", "dolphin"), ("DC", "flycast"), ("XBOX", "xemu"),
                               ("PS4", "shadps4"), ("PSX", "duckstation"), ("PS3", "rpcs3"), ("N64", "aruannex")] {
            cfg.default_handlers.insert(key.into(), handler.into());
            cfg.emulators.insert(handler.into(), "some.exe".into());
        }
        super::retire_handlers(&mut cfg);
        assert_eq!(cfg.default_handlers.keys().collect::<Vec<_>>(), ["N64", "PS3"]);
        assert_eq!(cfg.emulators.keys().collect::<Vec<_>>(), ["aruannex", "rpcs3"]);
    }

    #[test]
    fn neon_ronin_is_the_default_shadertoy() {
        let fresh = Settings::default();
        assert!(fresh.effects.show_shadertoy);
        assert_eq!(fresh.effects.shadertoy, "Neon Ronin");
        assert!(!fresh.player.visible && fresh.player_info.visible);
        let restored: Settings = serde_json::from_str(
            r#"{"Player":{"Visible":true},"Effects":{"Shadertoy":"ElectricGalaxy"}}"#,
        ).unwrap();
        assert!(restored.player.visible);
        assert_eq!(restored.effects.shadertoy, "ElectricGalaxy");
        let missing: super::Effects = serde_json::from_str("{}").unwrap();
        assert_eq!(missing.shadertoy, "Neon Ronin");
        let mut empty: super::Effects = serde_json::from_str(r#"{"Shadertoy": ""}"#).unwrap();
        super::unset_shadertoy_to_default(&mut empty);
        assert_eq!(empty.shadertoy, "Neon Ronin");
        let mut chosen: super::Effects = serde_json::from_str(r#"{"Shadertoy": "AnimatedBackground"}"#).unwrap();
        super::unset_shadertoy_to_default(&mut chosen);
        assert_eq!(chosen.shadertoy, "AnimatedBackground");
        assert!(
            crate::shadertoy::EMBEDDED.iter().any(|(n, _)| *n == super::DEFAULT_SHADERTOY),
            "the default ships with the app"
        );
    }
    use super::*;

    /// N64 internal resolution defaults to Auto — for fresh settings
    /// and for files written before the option existed — and stays
    /// separate from the PSX scale.
    #[test]
    fn n64_upscale_defaults_to_auto() {
        let d = RenderOpts::default();
        assert_eq!(d.n64_upscale, 0);
        assert_eq!(d.internal_scale, 0);
        let old: RenderOpts = serde_json::from_str(r#"{"InternalScale": 4}"#).unwrap();
        assert_eq!(old.n64_upscale, 0);
        assert_eq!(old.internal_scale, 4);
    }

    /// N64 accessory + vibration: Auto, on at full strength for fresh
    /// settings and for files written before the options existed.
    #[test]
    fn n64_rumble_defaults_on_and_auto_accessory() {
        let old: RenderOpts = serde_json::from_str(r#"{"N64Upscale": 2}"#).unwrap();
        assert_eq!((old.n64_accessory, old.n64_rumble, old.n64_rumble_strength), (0, true, 1.0));
        let mut r = RenderOpts::default();
        r.n64_accessory = 1;
        r.n64_rumble = false;
        r.n64_rumble_strength = 0.4;
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains("\"N64Accessory\":1") && json.contains("\"N64Rumble\":false"));
        let back: RenderOpts = serde_json::from_str(&json).unwrap();
        assert_eq!((back.n64_accessory, back.n64_rumble, back.n64_rumble_strength), (1, false, 0.4));
    }

    /// 3DS internal resolution: Auto by default and for files written
    /// before the option existed; persisted on its own key.
    #[test]
    fn n3ds_upscale_defaults_to_auto() {
        assert_eq!(RenderOpts::default().n3ds_upscale, 0);
        let old: RenderOpts = serde_json::from_str(r#"{"N64Upscale": 3}"#).unwrap();
        assert_eq!((old.n3ds_upscale, old.n64_upscale), (0, 3));
        for scale in [2, 8] {
            let r = RenderOpts { n3ds_upscale: scale, ..Default::default() };
            let json = serde_json::to_value(&r).unwrap();
            assert_eq!(json["N3dsUpscale"], scale);
            let back: RenderOpts = serde_json::from_value(json).unwrap();
            assert_eq!(back.n3ds_upscale, scale);
        }
    }

    /// Saturn internal resolution: Auto by default and for files written
    /// before the option existed; persisted on its own key. The real-BIOS
    /// choice defaults to off, also for older files.
    #[test]
    fn gamecube_render_defaults_and_round_trip() {
        let mut opts: RenderOpts = serde_json::from_str("{}").unwrap();
        assert_eq!(opts.gcn_upscale, 0);
        assert!(opts.gcn_smooth);
        opts.gcn_upscale = 4;
        opts.gcn_smooth = false;
        opts.gcn_aa = true;
        opts.gcn_deblur = true;
        opts.gcn_sharpness = 3;
        opts.gcn_deinterlace = 4;
        let stored = serde_json::to_string(&opts).unwrap();
        assert!(serde_json::from_str::<RenderOpts>(&stored).unwrap() == opts);
    }

    #[test]
    fn psp_scale_round_trip() {
        let mut opts: RenderOpts = serde_json::from_str("{}").unwrap();
        assert_eq!(opts.psp_upscale, 0);
        opts.psp_upscale = 4;
        let stored = serde_json::to_string(&opts).unwrap();
        assert_eq!(serde_json::from_str::<RenderOpts>(&stored).unwrap().psp_upscale, 4);
    }

    #[test]
    fn gamecube_boot_preference_keeps_legacy_direct_boot() {
        let mut e: Emulation = serde_json::from_str(r#"{"GcnRealBios":false}"#).unwrap();
        assert!(!e.gcn_real_bios);
        assert_eq!(e.gcn_ipl_region, GcnIpl::Builtin, "the built-in startup is the default");
        e.gcn_real_bios = true;
        for region in [GcnIpl::Builtin, GcnIpl::Usa, GcnIpl::Eur, GcnIpl::Jap, GcnIpl::Auto] {
            e.gcn_ipl_region = region;
            let stored: Emulation = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
            assert!(stored.gcn_real_bios);
            assert_eq!(stored.gcn_ipl_region, region);
        }
    }

    #[test]
    fn wii_key_defaults_empty_and_round_trips() {
        let mut e: Emulation = serde_json::from_str(r#"{"GcnRealBios":true}"#).unwrap();
        assert!(e.wii_key.is_empty());
        assert!(e.wiiu_keys.is_empty() && e.wiiu_mii_dir.is_empty());
        assert_eq!((e.wiiu_layout, e.wiiu_overlay), (1, ThreeDsOverlay::default()));
        let old: Emulation = serde_json::from_str(r#"{"WiiuLayout":4}"#).unwrap();
        assert_eq!(old.wiiu_layout, 1);
        assert!(!e.wiiu_gamepad_always && !e.wiiu_gamepad_mode);
        e.wii_key = r"C:\keys\keys.txt".into();
        e.wiiu_keys = r"C:\keys\wiiu\keys.txt".into();
        e.wiiu_mii_dir = r"C:\mii".into();
        e.wiiu_layout = 0x84;
        e.wiiu_overlay.width = 30;
        e.wiiu_gamepad_mode = true;
        let stored: Emulation = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(stored.wii_key, e.wii_key);
        assert!(stored.wiiu_gamepad_mode);
        assert_eq!(stored.wiiu_keys, e.wiiu_keys);
        assert_eq!(stored.wiiu_mii_dir, e.wiiu_mii_dir);
        assert_eq!((stored.wiiu_layout, stored.wiiu_overlay), (0x84, e.wiiu_overlay));
    }

    #[test]
    fn saturn_upscale_defaults_to_auto() {
        assert_eq!(RenderOpts::default().saturn_upscale, 0);
        let old: RenderOpts = serde_json::from_str(r#"{"DcUpscale": 3}"#).unwrap();
        assert_eq!((old.saturn_upscale, old.dc_upscale), (0, 3));
        let mut r = RenderOpts::default();
        r.saturn_upscale = 4;
        let back: RenderOpts = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(back.saturn_upscale, 4);
        let e: Emulation = serde_json::from_str("{}").unwrap();
        assert!(!e.saturn_real_bios);
        assert!(e.gcn_real_bios);
    }

    #[test]
    fn psx_smart_hd_text_persists_independently_of_filter_and_reconstruction() {
        let mut opts: RenderOpts = serde_json::from_str(r#"{"InternalScale":4,"TexFilter":2}"#).unwrap();
        assert_eq!(opts.psx_smart_hd_text, RenderOpts::default().psx_smart_hd_text);
        opts.anr_enabled = false;
        for enabled in [true, false] {
            opts.psx_smart_hd_text = enabled;
            opts.psx_nr_text = !enabled;
            let stored = serde_json::to_string(&opts).unwrap();
            let read: RenderOpts = serde_json::from_str(&stored).unwrap();
            assert!(read == opts);
            assert_eq!((read.internal_scale, read.tex_filter), (4, 2));
        }
    }

    #[test]
    fn ps2_filters_persist_independently_of_scale() {
        let mut opts: RenderOpts = serde_json::from_str("{}").unwrap();
        assert!(!opts.ps2_aa && !opts.ps2_smooth_textures);
        for (aa, smooth) in [(true, false), (false, true), (true, true)] {
            opts.ps2_aa = aa;
            opts.ps2_smooth_textures = smooth;
            let saved = serde_json::to_string(&opts).unwrap();
            let read: RenderOpts = serde_json::from_str(&saved).unwrap();
            assert_eq!((read.ps2_aa, read.ps2_smooth_textures, read.ps2_upscale), (aa, smooth, 0));
        }
    }

    #[test]
    fn saturn_filter_is_independent_and_persists() {
        let mut r: RenderOpts = serde_json::from_str("{}").unwrap();
        assert!(!r.saturn_smooth);
        r.saturn_smooth = true;
        let json = serde_json::to_string(&r).unwrap();
        let back: RenderOpts = serde_json::from_str(&json).unwrap();
        assert!(back.saturn_smooth && !back.dc_smooth);
    }

    #[test]
    fn dreamcast_filter_is_opt_in_and_persists() {
        let mut r: RenderOpts = serde_json::from_str("{}").unwrap();
        assert!(!r.dc_smooth);
        r.dc_smooth = true;
        let json = serde_json::to_string(&r).unwrap();
        assert!(serde_json::from_str::<RenderOpts>(&json).unwrap().dc_smooth);
    }

    #[test]
    fn dc_upscale_defaults_to_auto() {
        assert_eq!(RenderOpts::default().dc_upscale, 0);
        let old: RenderOpts = serde_json::from_str(r#"{"N3dsUpscale": 3}"#).unwrap();
        assert_eq!((old.dc_upscale, old.n3ds_upscale), (0, 3));
        let mut r = RenderOpts::default();
        r.dc_upscale = 4;
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains("\"DcUpscale\":4"), "{json}");
        let back: RenderOpts = serde_json::from_str(&json).unwrap();
        assert_eq!(back.dc_upscale, 4);
    }

    /// Clean (JINC2 for 3D, sharp bilinear for text/sprites) is the
    /// default filter — for fresh settings, and for legacy bool files
    /// whose `false` only meant "the old default". An explicit legacy
    /// Bilinear (`true`) and any numeric choice are kept.
    #[test]
    fn clean_texture_filter_is_the_default() {
        assert_eq!(RenderOpts::default().tex_filter, 3);
        let parse = |j: &str| serde_json::from_str::<RenderOpts>(j).unwrap().tex_filter;
        assert_eq!(parse(r#"{}"#), 3);
        assert_eq!(parse(r#"{"TexFilter": false}"#), 3);
        assert_eq!(parse(r#"{"TexFilter": true}"#), 1);
        assert_eq!(parse(r#"{"TexFilter": 0}"#), 0);
        assert_eq!(parse(r#"{"TexFilter": 2}"#), 2);
    }

    /// Volume persists: it round-trips through Settings.json and a
    /// pre-Volume settings file defaults to the knob's 0.8 instead
    /// of deserializing to 0 (silence on upgrade).
    #[test]
    fn custom_cursor_defaults_on_and_persists_when_disabled() {
        let mut ui: Ui = serde_json::from_str(r#"{"ProgressKnob":true}"#).unwrap();
        assert!(ui.custom_cursor && ui.progress_knob);
        ui.custom_cursor = false;
        let saved = serde_json::to_string(&ui).unwrap();
        assert!(!serde_json::from_str::<Ui>(&saved).unwrap().custom_cursor);
    }

    #[test]
    fn song_tint_defaults_on_and_persists_when_disabled() {
        let mut effects: Effects = serde_json::from_str("{}").unwrap();
        assert!(effects.song_tint);
        effects.song_tint = false;
        let saved = serde_json::to_string(&effects).unwrap();
        assert!(!serde_json::from_str::<Effects>(&saved).unwrap().song_tint);
    }

    #[test]
    fn volume_persists_and_defaults() {
        assert_eq!(Audio::default().volume, 0.8);
        let legacy: Audio = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.volume, 0.8);
        let saved: Audio = serde_json::from_str(r#"{"Volume":0.35}"#).unwrap();
        assert_eq!(saved.volume, 0.35);
        let round: Audio =
            serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        assert_eq!(round.volume, 0.35);
    }

    fn fresh_base() -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "aes_migrate_test_{}_{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&base);
        base
    }

    /// Rebrand migration: AES_Rustified -> AES_Oxide renames the whole
    /// tree (contents survive), pending flips off, and it's skipped
    /// entirely once the new root exists.
    #[test]
    fn legacy_migration_renames_data_root() {
        let base = fresh_base();
        let old = base.join("AES_Rustified");
        std::fs::create_dir_all(old.join("Settings")).unwrap();
        std::fs::write(old.join("Settings/Settings.json"), "{}").unwrap();

        assert!(legacy_pending_at(&base));
        migrate_at(&base).unwrap();

        assert!(base.join(APP_DIR).join("Settings/Settings.json").exists());
        assert!(!old.exists());
        assert!(!legacy_pending_at(&base));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// No migration when only the new root exists or when both do
    /// (a previously-migrated or post-"start fresh" state).
    #[test]
    fn legacy_pending_requires_old_without_new() {
        let base = fresh_base();
        assert!(!legacy_pending_at(&base));

        std::fs::create_dir_all(base.join(APP_DIR)).unwrap();
        assert!(!legacy_pending_at(&base));

        std::fs::create_dir_all(base.join("AES_Rustified")).unwrap();
        assert!(!legacy_pending_at(&base));
        let _ = std::fs::remove_dir_all(&base);
    }
}

impl Emulation {
    pub fn output_route(&self) -> u8 {
        if self.phone_audio_only { 0 } else if self.pc_audio_only { 2 } else { 1 }
    }
    pub fn set_output_route(&mut self, route: u8) {
        self.phone_audio_only = route == 0;
        self.pc_audio_only = route == 2;
    }
}
