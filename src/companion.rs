//! The paired phone operates on library identities, never on a path or URL
//! supplied by the browser. Only the UI thread mutates the desktop state.
use super::{
    AesRustApp, SelOwner, View, audio, carousel, emulation,
    library::{self, Album, CoverSrc},
    settings, shelves, taskbar,
};
use aes_companion::control::{self, Client, Command};
use eframe::egui;
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Bridge {
    last: Option<Instant>,
    arcade: emulation::arcade_filter::Filter,
    arcade_paths: Option<u64>,
    board_revision: u64,
    checked: Option<Instant>,
    worker: Option<mpsc::Receiver<Catalog>>,
    cache: Option<Catalog>,
    game: Option<String>,
    pub shuffle: bool,
    serial: u32,
    home: usize,
    save: Option<Instant>,
}
struct Catalog {
    signature: u64,
    json: Vec<u8>,
    art: control::Artwork,
    games: HashMap<String, (String, PathBuf, String)>,
    songs: HashMap<String, (PathBuf, PathBuf)>,
}
fn id(dir: &Path, path: &Path) -> String {
    let mut hash = DefaultHasher::new();
    (dir, path).hash(&mut hash);
    format!("{:016x}", hash.finish())
}
fn album_tracks(a: &Album, lib: &settings::Library) -> Vec<PathBuf> {
    let key = a.dir.to_string_lossy();
    let mut paths = a.tracks.clone();
    for map in [&lib.added_items, &lib.url_items] {
        paths.extend(
            map.get(key.as_ref())
                .into_iter()
                .flatten()
                .map(PathBuf::from),
        );
    }
    let mut seen = HashSet::new();
    paths.retain(|p| seen.insert(p.clone()));
    if let Some(order) = lib.item_order.get(key.as_ref()) {
        let rank: HashMap<_, _> = order
            .iter()
            .enumerate()
            .map(|(i, p)| (Path::new(p), i))
            .collect();
        paths.sort_by_key(|p| rank.get(p.as_path()).copied().unwrap_or(usize::MAX));
    }
    paths
}
fn cover(src: &CoverSrc) -> Option<Vec<u8>> {
    let data = match src {
        CoverSrc::Web(urls) => urls
            .iter()
            .find_map(|url| crate::meta_cache::load_image(url)),
        _ => library::cover_bytes(src),
    }?;
    let image = image::load_from_memory(&data)
        .ok()?
        .thumbnail(512, 512)
        .to_rgb8();
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 84)
        .encode_image(&image)
        .ok()?;
    Some(bytes)
}
fn catalog(signature: u64, sections: Vec<Album>, albums: Vec<Album>,
           boards: HashMap<PathBuf, &'static str>) -> Catalog {
    let mut games = HashMap::new();
    let mut songs = HashMap::new();
    let mut art = HashMap::new();
    let mut systems = HashMap::new();
    let mut titles = Vec::new();
    let mut discs = Vec::new();
    let mut tracks = Vec::new();
    for sec in sections {
        let key = emulation::section_key(&sec);
        let system = id(&sec.dir, Path::new(""));
        systems.insert(system.clone(), sec.title);
        let mut tile = sec.covers.last().cloned();
        for path in sec.tracks {
            let uid = id(&sec.dir, &path);
            let name = emulation::rom_title(&path);
            let meta = emulation::emu_meta::load_meta(&path);
            let year = meta
                .as_ref()
                .filter(|m| m.year > 0)
                .map(|m| m.year.to_string())
                .unwrap_or_default();
            let studio = meta.map(|m| m.developer).unwrap_or_default();
            if let Some(src) = emulation::rom_cover(&path, &key) {
                tile.get_or_insert_with(|| src.clone());
                art.insert(uid.clone(), src);
            }
            let board = if key == emulation::ARCADE_SECTION { boards.get(&path) } else { None };
            titles.push(json!([name, system, studio, year, uid, board]));
            games.insert(uid, (key.clone(), path, name));
        }
        if let Some(src) = tile {
            art.insert(system, src);
        }
    }
    for a in albums {
        let index = discs.len();
        let disc = id(&a.dir, Path::new(""));
        let mut tile = a.covers.last().cloned();
        discs.push(json!([a.title, disc]));
        for path in a.tracks {
            let uid = id(&a.dir, &path);
            let (mut title, artist, duration, src) = if library::is_url(&path) {
                let url = path.to_string_lossy();
                if let Some(info) = crate::meta_cache::load(&url) {
                    let src = info
                        .thumb
                        .map(|url| CoverSrc::Web(vec![url]))
                        .or_else(|| CoverSrc::web_for(&url));
                    (info.title, info.artist, info.duration, src)
                } else {
                    (
                        crate::youtube::extract_video_id(&url).unwrap_or_default(),
                        String::new(),
                        None,
                        CoverSrc::web_for(&url),
                    )
                }
            } else {
                let info = library::read_track_info(&path, &a.title);
                (
                    info.title,
                    info.artist,
                    info.duration,
                    Some(CoverSrc::Tag(path.clone())),
                )
            };
            if title.trim().is_empty() {
                title = a.title.clone();
            }
            if let Some(src) = src {
                tile.get_or_insert_with(|| src.clone());
                art.insert(uid.clone(), src);
            }
            tracks.push(json!([
                title,
                artist,
                duration.unwrap_or_default(),
                index,
                uid
            ]));
            songs.insert(uid, (a.dir.clone(), path));
        }
        if let Some(src) = tile {
            art.insert(disc, src);
        }
    }
    let json = serde_json::to_vec(
        &json!({"games":titles,"systems":systems,"tracks":tracks,"discs":discs}),
    )
    .unwrap_or_default();
    Catalog {
        signature,
        json,
        art: Arc::new(move |key| cover(art.get(key)?)),
        games,
        songs,
    }
}

pub fn shuffled(cards: &carousel::Carousel, cur: &Path) -> Option<PathBuf> {
    let choices: Vec<_> = cards
        .item_paths()
        .filter_map(|(_, p, _)| (p != cur).then_some(p))
        .collect();
    if choices.is_empty() {
        return None;
    }
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .subsec_nanos() as usize;
    Some(choices[n % choices.len()].to_owned())
}
fn bars(values: &[f32], n: usize) -> Vec<u8> {
    if values.is_empty() {
        return Vec::new();
    }
    (0..n)
        .map(|i| {
            let first = i * values.len() / n;
            let end = ((i + 1) * values.len() / n).max(first + 1);
            (values[first..end]
                .iter()
                .copied()
                .fold(0., f32::max)
                .clamp(0., 1.)
                * 100.) as u8
        })
        .collect()
}
impl AesRustApp {
    fn phone_catalog(&mut self, client: &Client, ctx: &egui::Context) {
        let bridge = &mut self.companion;
        if bridge.arcade.poll(ctx) {
            bridge.board_revision = bridge.board_revision.wrapping_add(1);
            bridge.checked = None;
        }
        let mut changed = false;
        if let Some(rx) = &bridge.worker {
            match rx.try_recv() {
                Ok(cache) => {
                    bridge.cache = Some(cache);
                    bridge.serial = bridge.serial.wrapping_add(1);
                    changed = true;
                    bridge.worker = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => bridge.worker = None,
                _ => {}
            }
        }
        if let Some(cache) = &bridge.cache
            && (changed || client.needs_catalog())
        {
            client.catalog(cache.json.clone(), cache.art.clone());
        }
        if bridge.worker.is_some()
            || bridge
                .checked
                .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        bridge.checked = Some(Instant::now());
        let lib = &self.settings.library;
        // Use the same board cache and background scan even if the desktop
        // has never opened Arcade. Don't rescan on artwork-only revisions.
        let arcade = self.settings.emulation.games.get(emulation::ARCADE_SECTION);
        let mut hash = DefaultHasher::new();
        arcade.hash(&mut hash);
        if bridge.arcade_paths != Some(hash.finish()) {
            bridge.arcade_paths = Some(hash.finish());
            let paths: Vec<_> = arcade.into_iter().flatten().map(PathBuf::from).collect();
            bridge.arcade.scan(&paths);
        }
        let mut h = DefaultHasher::new();
        bridge.board_revision.hash(&mut h);
        self.settings.emulation.games.hash(&mut h);
        lib.added_items.hash(&mut h);
        lib.item_order.hash(&mut h);
        lib.url_items.hash(&mut h);
        for a in self.albums.iter().chain(&self.emu.sections) {
            (&a.dir, &a.title, &a.tracks, &a.covers).hash(&mut h);
        }
        crate::meta_cache::revision().hash(&mut h);
        emulation::emu_meta::revision().hash(&mut h);
        let signature = h.finish();
        if bridge
            .cache
            .as_ref()
            .is_some_and(|c| c.signature == signature)
        {
            return;
        }
        let mut sections = self.emu.sections.clone();
        for sec in &mut sections {
            let key = emulation::section_key(sec);
            sec.tracks = self
                .settings
                .emulation
                .games
                .get(&key)
                .into_iter()
                .flatten()
                .map(PathBuf::from)
                .collect();
        }
        sections.retain(|a| !a.tracks.is_empty());
        let mut albums = self.albums.clone();
        for a in &mut albums {
            a.tracks = album_tracks(a, lib);
        }
        let boards = bridge.arcade.labels();
        let (tx, rx) = mpsc::channel();
        if std::thread::Builder::new()
            .name("aes-phone-library".into())
            .spawn(move || {
                let _ = tx.send(catalog(signature, sections, albums, boards));
            })
            .is_ok()
        {
            bridge.worker = Some(rx);
        }
    }

    fn phone_game(&self) -> Option<&Path> {
        #[cfg(windows)]
        if let Some(game) = self.remote_tray.as_ref().and_then(|tray| tray.game()) {
            return Some(game);
        }
        self.emu.session.as_ref().map(|s| s.game())
    }

    fn phone_running(&self) -> bool {
        self.phone_game().is_some()
    }

    pub(super) fn phone_tick(&mut self, ctx: &egui::Context) {
        if self
            .companion
            .save
            .is_some_and(|t| t.elapsed() > Duration::from_millis(450))
        {
            settings::save(&self.settings);
            self.companion.save = None;
        }
        if self.companion.save.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        let Some(client) = control::client() else {
            if let Some(player) = &mut self.player {
                player.phone_meter(false, &self.settings.spectrum);
            }
            self.companion.checked = None;
            self.companion.last = None;
            return;
        };
        ctx.request_repaint_after(Duration::from_millis(180));
        let commands = client.commands();
        let dirty = !commands.is_empty();
        for c in commands {
            self.phone_command(ctx, &client, c);
        }
        let running = self.phone_running();
        if let Some(player) = &mut self.player {
            player.phone_meter(!running && client.wants_spectrum(), &self.settings.spectrum);
        }

        let cfg = &self.settings.emulation;
        aes_companion::output(
            cfg.output_route(),
            cfg.phone_volume,
            cfg.remote_game_volume,
            running,
        );
        if !dirty
            && self
                .companion
                .last
                .is_some_and(|t| t.elapsed() < Duration::from_millis(150))
        {
            return;
        }
        self.companion.last = Some(Instant::now());
        self.phone_catalog(&client, ctx);
        let cfg = &self.settings.emulation;
        let cards = self.emu.playlist.as_deref().unwrap_or(&self.emu.cards);
        let game_id = |p: &Path| {
            let key = self.emu.loaded_key.as_deref().unwrap_or_default();
            let guess = id(Path::new(&format!("emu:{key}")), p);
            if let Some(cache) = &self.companion.cache
                && !cache.games.contains_key(&guess)
            {
                return cache
                    .games
                    .iter()
                    .find(|(_, (_, path, _))| path == p)
                    .map(|(uid, _)| uid.clone())
                    .unwrap_or(guess);
            }
            guess
        };
        let focus = cards
            .remote_focus_path(&self.emu.search.text)
            .map(|p| game_id(&p));
        self.companion.game = self.phone_game().map(game_id);
        let shelf = |kind| {
            cards
                .shelves
                .entries(kind)
                .iter()
                .map(|e| id(Path::new(&e.dir), &e.path))
                .collect::<Vec<_>>()
        };
        let player = self.player.as_ref();
        let now = self.now_playing();
        let track = self.playing_track.as_ref().and_then(|path| {
            let key = Path::new(self.carousel.album_key().unwrap_or_default());
            let uid = id(key, path);
            let cache = self.companion.cache.as_ref()?;
            if cache.songs.contains_key(&uid) {
                Some(uid)
            } else {
                cache
                    .songs
                    .iter()
                    .find(|(_, (_, p))| p == path)
                    .map(|(k, _)| k.clone())
            }
        });
        let pc = if running {
            cfg.remote_game_volume
        } else {
            player
                .map(|p| p.volume())
                .unwrap_or(self.transport.saved_vol)
        };
        let view = match self.nav.target() {
            View::Main => "Home",
            View::Music => "Audio",
            View::Emulation => "Games",
            View::Recomp => "De/Recompilation",
        };
        client.publish(json!({
            "home":super::menu_entries(&self.icons)[self.companion.home].0,
            "artRevision":emulation::emu_meta::revision(),"rev":self.companion.serial,"view":view,"focus":focus,"game":self.companion.game,
            "board":cfg.arcade_system,"running":running,"starting":self.emu.launch_rx.is_some(),"video":client.sends_video(),
            "menu":self.emu.quick_open(),"favs":shelf(shelves::Playlist::Favorites),"recents":shelf(shelves::Playlist::Recent),
            "route":cfg.output_route(),"levels":[(cfg.phone_volume*100.).round(),(pc*100.).round()],
            "track":track,"title":now.title,"artist":now.artist,"duration":now.duration,"position":now.position,
            "audible":player.is_some_and(|p|p.state()==audio::PlayerState::Playing),
            "loading":self.resolve_rx.is_some()||player.is_some_and(|p|p.buffering()),"repeat":self.transport.repeat as u8,"shuffle":self.companion.shuffle,
            "album":self.carousel.album_key().map(|dir| id(Path::new(dir), Path::new(""))),
            "wave":bars(&self.waveform.levels,80)
        }).to_string());
    }

    fn phone_command(&mut self, ctx: &egui::Context, client: &Client, c: Command) {
        use taskbar::MediaCmd as M;
        let op = c.op.as_str();
        let value = c.value.clamp(0., 1.);
        match op {
            "board" if c.id.is_empty() || self.companion.arcade.has(&c.id) => {
                self.settings.emulation.arcade_system = c.id.clone();
                if self.emu.loaded_key.as_deref() == Some(emulation::ARCADE_SECTION) {
                    self.companion.arcade.apply(&mut self.emu.cards, &c.id, &self.emu.search.text);
                }
                self.companion.save = Some(Instant::now());
            }
            "select" | "fav" | "launch" | "pc" => {
                let Some((key, path, title)) = self
                    .companion
                    .cache
                    .as_ref()
                    .and_then(|cat| cat.games.get(&c.id))
                    .cloned()
                else {
                    return;
                };
                let cfg = &self.settings.emulation;
                if !cfg
                    .games
                    .get(&key)
                    .is_some_and(|paths| paths.iter().any(|p| Path::new(p) == path))
                {
                    return;
                }
                let Some(i) = self
                    .emu
                    .sections
                    .iter()
                    .position(|a| emulation::section_key(a) == key)
                else {
                    return;
                };
                if op == "fav" {
                    let album = &self.emu.sections[i];
                    let entry = shelves::Entry {
                        dir: album.dir.to_string_lossy().into_owned(),
                        path,
                        title,
                        source: album.title.clone(),
                    };
                    self.emu
                        .playlist
                        .as_deref_mut()
                        .unwrap_or(&mut self.emu.cards)
                        .shelves
                        .toggle(entry);
                    return;
                }
                if op == "select" && self.phone_running() {
                    return;
                }
                if self.emu.launch_rx.is_some() {
                    return;
                }
                #[cfg(windows)]
                if op != "select" && let Some(host) = &mut self.remote_tray {
                    host.reclaim(&mut self.emu, false);
                }
                crate::remote::dismiss(ctx);
                self.settings_open = false;
                self.nav.request(View::Emulation);
                self.emu.search.text.clear();
                self.emu.activate_section(i, &self.settings.emulation);
                self.emu.row.reveal_dir =
                    Some(self.emu.sections[i].dir.to_string_lossy().into_owned());
                self.emu.cards.reveal(&path);
                self.emu_sel_owner = SelOwner::Cards;
                if op != "select" {
                    self.apply_media_cmd(M::Pause);
                    client.video(op == "launch");
                    if self.emu.quick_open() {
                        self.emu.close_quick();
                    }
                    self.emu.play_card(&path, &self.settings.emulation);
                }
            }
            "video" => client.video(value > 0.),
            "close" if self.phone_running() => {
                #[cfg(windows)]
                if let Some(host) = &mut self.remote_tray {
                    host.reclaim(&mut self.emu, true);
                }
                crate::remote::dismiss(ctx);
                self.emu.stop_session();
                client.video(true);
            }
            "song" if !self.phone_running() => {
                let Some((dir, path)) = self
                    .companion
                    .cache
                    .as_ref()
                    .and_then(|cat| cat.songs.get(&c.id))
                    .cloned()
                else {
                    return;
                };
                let Some(album) = self.albums.iter().find(|a| a.dir == dir) else {
                    return;
                };
                if !album_tracks(album, &self.settings.library).contains(&path) {
                    return;
                }
                crate::remote::dismiss(ctx);
                self.nav.request(View::Music);
                let key = dir.to_string_lossy().into_owned();
                if self.carousel.album_key() != Some(&key)
                    || !self.carousel.item_paths().any(|(_, p, _)| p == path)
                {
                    super::open_album(
                        album,
                        &mut self.settings,
                        &mut self.carousel,
                        &mut self.album_cover_rx,
                        &mut self.url_info_rx,
                    );
                }
                self.album_row.reveal_dir = Some(key);
                self.carousel.reveal(&path);
                self.sel_owner = SelOwner::Cards;
                self.pending_play.push(path);
            }
            "toggleMusic" | "next" | "prev" if !self.phone_running() => {
                self.apply_media_cmd(match op {
                    "next" => M::Next,
                    "prev" => M::Prev,
                    _ => M::PlayPause,
                });
            }
            "seek" if !self.phone_running() => {
                if let Some(p) = &self.player {
                    p.seek(value as f64 * p.duration().as_secs_f64());
                }
            }
            "shuffle" => self.companion.shuffle = !self.companion.shuffle,
            "repeat" | "route" | "phoneVolume" | "pcVolume" => {
                match op {
                    "route" => self
                        .settings
                        .emulation
                        .set_output_route(c.value.clamp(0., 2.) as u8),
                    "phoneVolume" => self.settings.emulation.phone_volume = value,
                    "pcVolume" if self.phone_running() => {
                        self.settings.emulation.remote_game_volume = value
                    }
                    "pcVolume" => {
                        if let Some(p) = &self.player {
                            p.set_volume(value);
                        }
                        self.transport.saved_vol = value;
                        self.settings.audio.volume = value;
                    }
                    _ => {
                        self.transport.repeat.cycle();
                        self.settings.audio.repeat_mode = self.transport.repeat as u8;
                    }
                }
                self.companion.save = Some(Instant::now());
                ctx.request_repaint_after(Duration::from_millis(500));
            }
            "Left" | "Right" | "Up" | "Down" | "ok" | "back" => {
                crate::remote::dismiss(ctx);
                #[cfg(windows)]
                if self.remote_tray.is_some() { return; }
                if self.phone_running() && !self.emu.quick_open() && op == "ok" {
                    self.emu.quick_back();
                    return;
                }
                if self.nav.target() == View::Main && !self.settings_open && op != "back" {
                    let i = &mut self.companion.home;
                    let count = View::SUB_VIEWS.len();
                    match op {
                        "ok" => self.nav.request(View::SUB_VIEWS[*i]),
                        "Left" | "Up" => *i = (*i + count - 1) % count,
                        _ => *i = (*i + 1) % count,
                    }
                    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("phone-dock"), *i));
                    return;
                }
                let key = match op {
                    "Left" => egui::Key::ArrowLeft,
                    "Right" => egui::Key::ArrowRight,
                    "Up" => egui::Key::ArrowUp,
                    "Down" => egui::Key::ArrowDown,
                    "back" => egui::Key::Escape,
                    _ => egui::Key::Enter,
                };
                ctx.input_mut(|input| {
                    input.events.push(egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Default::default(),
                    })
                });
                ctx.request_repaint();
            }
            _ => {}
        }
    }
}
