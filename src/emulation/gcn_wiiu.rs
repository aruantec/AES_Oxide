//! In-process Wii U worker. Share AES controls, state slots and presentation,
//! but never attach GameCube memory cards, a Wii NAND or an IPL.
use super::*;
use aruangcx::wiiu::WiiU;

/// Fields per second of the console. Sound and pictures drift apart at 60.
const RATE: f64 = 60000. / 1001.;
/// Cycles between looks at the stop flag and the controls, 1.6 ms of the console.
const SLICE: u32 = 2_000_000;
/// Largest internal resolution of the core.
pub(super) const MAX_SCALE: u32 = 6;
/// The largest scale for a TV picture of this width that the window can still show. Some
/// titles draw 1080p, which is more than most devices take at the highest scale.
#[cfg(windows)]
fn max_scale(width: u32, limit: u32) -> u32 {
    (limit / width.max(1)).clamp(1, MAX_SCALE)
}

#[cfg(windows)]
#[test]
fn wiiu_pictures_never_exceed_the_window() {
    assert_eq!(max_scale(1280, 8192), 6);
    assert_eq!(max_scale(1920, 8192), 4);
    assert_eq!(max_scale(1920, 16384), 6);
    assert_eq!(max_scale(0, 8192), 6);
    assert_eq!(max_scale(16000, 8192), 1);
}

/// A title that shows nothing for a minute of its own time hangs.
const PATIENCE: u64 = 60 * 1_243_125_000;

/// Each title has a save folder of its own, named by its ID.
fn save_dir(root: &Path, title: u64) -> PathBuf {
    root.join("Emulators")
        .join("WIIU")
        .join("AruanGCX")
        .join("saves")
        .join(format!("{title:016x}"))
}

/// Lists that let the core prepare a title ahead of time. Deleting them is harmless.
fn cache_dir(root: &Path) -> PathBuf {
    root.join("Emulators")
        .join("WIIU")
        .join("AruanGCX")
        .join("cache")
}

/// The SD card of the console. All titles share it, like the real one.
pub(super) fn sd_dir(root: &Path) -> PathBuf {
    root.join("Emulators")
        .join("WIIU")
        .join("AruanGCX")
        .join("sdcard")
}

/// Local time of the PC as the console counts it, in seconds since 2000.
#[cfg(not(test))]
fn clock() -> u64 {
    let start = chrono::NaiveDate::from_ymd_opt(2000, 1, 1).and_then(|d| d.and_hms_opt(0, 0, 0));
    let now = chrono::Local::now().naive_local();
    start.map_or(0, |start| (now - start).num_seconds().max(1) as u64)
}

/// A free font in place of the console's own one, which AES does not have.
fn shared_font() -> Vec<u8> {
    let fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .get("Ubuntu-Light")
        .map_or_else(Vec::new, |f| (*f.font).as_ref().to_vec())
}

/// L3 and R3, on a keyboard F and H.
pub(super) fn stick_clicks(held: u16, down: impl Fn(egui::Key) -> bool) -> [bool; 2] {
    use aruanps2::pad;
    [
        held & pad::BTN_L3 != 0 || down(egui::Key::F),
        held & pad::BTN_R3 != 0 || down(egui::Key::H),
    ]
}

#[test]
fn wiiu_stick_clicks_are_independent() {
    use aruanps2::pad;
    assert_eq!(stick_clicks(pad::BTN_L3, |_| false), [true, false]);
    assert_eq!(stick_clicks(pad::BTN_R3, |_| false), [false, true]);
    assert_eq!(stick_clicks(0, |k| k == egui::Key::H), [false, true]);
    // The keys of the other buttons do not click a stick.
    let keys = std::cell::RefCell::new(Vec::new());
    controller(0, [0.; 2], [0.; 2], |k| {
        keys.borrow_mut().push(k);
        false
    });
    assert_eq!(
        stick_clicks(0, |k| keys.borrow().contains(&k)),
        [false, false]
    );
}

#[test]
fn wiiu_titles_never_share_a_save_folder() {
    let root = Path::new("root");
    let (a, b) = (
        save_dir(root, 0x0005_0000_1010_ec00),
        save_dir(root, 0x0005_0000_1010_ed00),
    );
    assert_ne!(a, b);
    assert!(a.ends_with("WIIU/AruanGCX/saves/000500001010ec00"));
}

#[test]
fn wiiu_cache_is_apart_from_the_saves() {
    let root = Path::new("root");
    let (cache, saves) = (cache_dir(root), save_dir(root, 1));
    assert!(!saves.starts_with(&cache) && !cache.starts_with(&saves));
    let card = sd_dir(root);
    assert!(![&cache, &saves].iter().any(|d| d.starts_with(&card) || card.starts_with(d)));
}

#[test]
fn wiiu_titles_get_a_complete_font() {
    let font = shared_font();
    assert!(
        font.starts_with(&[0, 1, 0, 0]) || font.starts_with(b"true") || font.starts_with(b"OTTO")
    );
}

pub(super) fn shoulders(pad: &mut Pad, held: u16, down: impl Fn(egui::Key) -> bool) {
    use aruangcx::buttons as g;
    use aruanpsx::buttons as b;
    use egui::Key::*;
    // Both pairs are independent digital buttons on a GamePad.
    pad.buttons &= !(g::Z | g::L | g::R);
    for (host, key, button) in [
        (b::L1, T, g::L),
        (b::R1, R, g::R),
        (b::SELECT, Backspace, g::MINUS),
    ] {
        if held & host != 0 || down(key) {
            pad.buttons |= button;
        }
    }
    pad.triggers = [
        if held & b::L2 != 0 || down(Q) { 255 } else { 0 },
        if held & b::R2 != 0 || down(E) { 255 } else { 0 },
    ];
}

#[test]
fn wiiu_buttons_keep_triggers_independent() {
    use aruangcx::buttons as g;
    use aruanpsx::buttons as b;
    let bits = b::L1 | b::R2 | b::SELECT;
    let mut pad = controller(bits, [0.; 2], [0.; 2], |_| false);
    shoulders(&mut pad, bits, |_| false);
    assert_eq!(pad.buttons, g::L | g::MINUS);
    assert_eq!(pad.triggers, [0, 255]);
}

#[test]
fn wiiu_names_the_supported_files_for_an_archive() {
    let shared = Shared {
        wii_u: true,
        ..Default::default()
    };
    let err = run(Path::new("unsupported.wua"), &shared, false, None).unwrap_err();
    assert!(err.contains(".wux") && err.contains("extracted"), "{err}");
    assert!(!shared.loaded.load(Relaxed));
}

pub(super) fn run(
    game: &Path,
    s: &Shared,
    _gpu: bool,
    _ui: Option<wgpu::Device>,
) -> Result<(), String> {
    if game
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("wua"))
    {
        return Err("WUA archives are not supported. Use an extracted game, .wud or .wux".into());
    }
    let mut app = WiiU::open_with_keys(game, &s.wii_key)?;
    let result = play(game, s, _gpu, _ui, &mut app);
    // Also after an error: what the title has saved must reach the disk.
    let saved = app
        .flush_saves()
        .map_err(|e| format!("Wii U saves could not be written: {e}"));
    result.and(saved)
}

/// A state has some hundred MB. The game does not wait for the drive: the last state stays
/// in memory, and another thread reads the others.
#[derive(Default)]
struct States {
    last: Option<(u8, Arc<Vec<u8>>)>,
    reading: Option<(u8, std::thread::JoinHandle<std::io::Result<Vec<u8>>>)>,
}
struct Bytes(Arc<Vec<u8>>);
impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}
impl States {
    fn saved(&mut self, n: u8, state: Vec<u8>) -> Bytes {
        let state = Arc::new(state);
        self.last = Some((n, state.clone()));
        Bytes(state)
    }
    /// Whether a slot can be loaded at once. A file that was removed is gone, unless the
    /// `writer` has not finished it.
    fn has(&self, n: u8, path: &Path, writer: bool) -> bool {
        self.last.as_ref().is_some_and(|l| l.0 == n) && (writer || path.exists())
    }
    fn read(&mut self, n: u8, path: PathBuf) {
        self.last = None;
        self.reading = Some((n, std::thread::spawn(move || crate::emulation::state_load::read(path))));
    }
    /// A state that has been read since `read`.
    fn arrived(&mut self) -> Option<(u8, Result<(), String>)> {
        let (n, job) = self.reading.take_if(|r| r.1.is_finished())?;
        let state = job.join().map_err(|_| "reader stopped".to_owned());
        let result = state.and_then(|r| r.map_err(|e| e.to_string()));
        Some((n, result.map(|state| self.last = Some((n, Arc::new(state))))))
    }
}

fn play(
    game: &Path,
    s: &Shared,
    _gpu: bool,
    _ui: Option<wgpu::Device>,
    app: &mut WiiU,
) -> Result<(), String> {
    #[cfg(not(test))]
    app.set_clock(clock());
    app.set_shared_font(shared_font())?;
    if let Some(dir) = &s.mii
        && app.set_mii_dir(dir)? == 0
    {
        let text = "The Wii U Mii folder has no usable FFLRes files. The built-in data is used";
        *s.notice.lock().unwrap() = Some(text.into());
    }
    let mut save_error = None;
    s.needs_gamepad.store(app.needs_gamepad(), Relaxed);
    if let Some(root) = bios_root() {
        let title = aruangcx::wiiu::title_info(game, &s.wii_key)?.title_id;
        if let Err(e) = app.set_save_dir(save_dir(&root, title)) {
            *s.notice.lock().unwrap() = Some(format!("Wii U saves are off: {e}"));
        }
        if let Err(e) = app.set_sd_dir(sd_dir(&root)) {
            *s.notice.lock().unwrap() = Some(format!("The Wii U has no SD card: {e}"));
        }
        // Without it new scenes only take longer to appear.
        let _ = app.set_cache_dir(cache_dir(&root));
    }
    let mut writer = psx::StateWriter::default();
    let mut states = States::default();
    let mut scratch = Vec::new();
    let audio: psx::AudioQueue = Default::default();
    #[cfg(not(test))]
    let _stream = psx::start_buffered_audio(audio.clone(), 48000., 3840);
    #[cfg(windows)]
    let mut display = _ui
        .filter(|_| _gpu && std::env::var_os("AES_GCN_CPU_DISPLAY").is_none())
        .and_then(Display::open_wiiu)
        .map(|d| {
            let scan = d.attach_wiiu(app);
            let composer = d.composer();
            (d, scan, composer)
        });
    #[cfg(windows)]
    let mut scale = GpuScale::new(2);
    // What the core and the display have reported so far.
    #[cfg(windows)]
    let mut seen = (0, 0);
    let mut pacer = psx::Pacer::new();
    let mut frame_start = app.cycles();
    let mut redraw = false;
    // A new object may appear a few pictures late. Waiting for its pipeline is a stutter.
    app.set_smooth(true);
    // Always, so that a paused game has both pictures for a new layout.
    app.show_gamepad(true);
    let mut screens = Screens::default();
    while !s.stop.load(Relaxed) {
        // Only a state that has to be written or read waits for the drive.
        let ready = {
            let mut request = s.request.lock().unwrap();
            request.take_if(|r| {
                matches!(r, psx::StateReq::Load(n)
                    if states.has(*n, &psx::state_path(game, *n), writer.busy()))
            })
        };
        let arrived = states.arrived();
        let req = match (&arrived, &states.reading) {
            (Some((n, Ok(()))), _) => Some(psx::StateReq::Load(*n)),
            (Some((_, Err(e))), _) => {
                *s.notice.lock().unwrap() = Some(format!("Load state failed: {e}"));
                None
            }
            (None, Some(_)) => None,
            (None, None) => ready.or_else(|| writer.take(&s.request, &s.notice)),
        };
        if let Some(req) = req {
            let msg = match req {
                psx::StateReq::Save(n) => match app.save_state() {
                    Ok(bytes) => {
                        let (px, w, h) = app.frame();
                        let px = px.to_vec();
                        let bytes = states.saved(n, bytes);
                        let started = writer.save(game, n, move || (px, w, h, bytes));
                        Some(started.err().unwrap_or("Saving state…".into()))
                    }
                    Err(e) => Some(format!("Save state failed: {e}")),
                },
                psx::StateReq::Load(n) if !writer.busy() && psx::quick_missing(game, n) => {
                    Some(psx::state_empty(n))
                }
                psx::StateReq::Load(n)
                    if arrived.is_none()
                        && !states.has(n, &psx::state_path(game, n), writer.busy()) =>
                {
                    states.read(n, psx::state_path(game, n));
                    Some("Loading state…".into())
                }
                psx::StateReq::Load(n) => {
                    #[cfg(windows)]
                    if let Some((out, ..)) = &mut display {
                        out.drain().map_err(|_| "Wii U display timeout")?
                    }
                    let bytes = states.last.as_ref().map(|l| l.1.clone()).unwrap_or_default();
                    Some(
                        match app.load_state(psx::unpack_state(&bytes).1) {
                            Ok(()) => {
                                let mut slot = s.frames.lock().unwrap();
                                slot.history_break = slot.seq;
                                audio.lock().unwrap().clear();
                                frame_start = app.cycles();
                                redraw = !app.frame().0.is_empty();
                                psx::state_loaded(n)
                            }
                            Err(e) => format!("Load state failed: {e}"),
                        },
                    )
                }
            };
            if let Some(msg) = msg {
                *s.notice.lock().unwrap() = Some(msg)
            }
            pacer.restart();
            #[cfg(windows)]
            scale.restart();
        }
        if s.dump.swap(false, Relaxed) {
            *s.notice.lock().unwrap() = Some(format!(
                "Wii U PC {:08x}, {} frames, {} instructions",
                app.pc(),
                app.frame_count(),
                app.cycles()
            ));
        }
        let wanted = *s.screens.lock().unwrap();
        let rearranged = wanted != screens;
        // Shaders with a history cannot mix pictures of two sizes.
        let resized = wanted.plan(1280).map(|p| p.size) != screens.plan(1280).map(|p| p.size)
            || wanted.swapped != screens.swapped;
        screens = wanted;
        let paused = s.paused.load(Relaxed);
        // A running title shows the new layout with its next picture.
        redraw |= rearranged && paused && s.loaded.load(Relaxed) && !app.frame().0.is_empty();
        // The core renders at this scale from its next draw on, so a paused title shows it
        // when it goes on.
        #[cfg(windows)]
        if let Some((out, ..)) = &display {
            let width = app.picture_size().map_or(1280, |size| size[0].max(size[1] * 16 / 9));
            let (k, text) = scale.pick(s.options.lock().unwrap().0, max_scale(width, out.limit()));
            app.set_scale(k);
            s.active.store(k, Relaxed);
            gpu_scale::tell(&s.notice, text.map(|t| if paused { t + " when the game goes on" } else { t }));
        }
        if paused && !redraw {
            audio.lock().unwrap().clear();
            std::thread::sleep(Duration::from_millis(8));
            pacer.restart();
            #[cfg(windows)]
            scale.restart();
            continue;
        }
        if !redraw {
            let touch = s.pointer.lock().unwrap().map(|pos| {
                (
                    (pos[0].clamp(0., 1.) * 4095.).round() as u16,
                    (pos[1].clamp(0., 1.) * 4095.).round() as u16,
                )
            });
            app.input(*s.input.lock().unwrap(), touch);
            let clicks = s.clicks.load(Relaxed);
            app.set_stick_clicks(clicks & 1 != 0, clicks & 2 != 0);
            if !app.run_slice(SLICE)? {
                // Titles load for a long time without a new picture.
                if app.cycles().saturating_sub(frame_start) > PATIENCE {
                    return Err(format!(
                        "Experimental Wii U core timed out waiting for a frame at {:08x}",
                        app.pc()
                    ));
                }
                continue;
            }
        }
        redraw = false;
        frame_start = app.cycles();
        if app.save_error() != save_error.as_deref() {
            save_error = app.save_error().map(str::to_owned);
            if let Some(e) = &save_error {
                *s.notice.lock().unwrap() = Some(format!("Wii U save failed: {e}"));
            }
        }
        let turbo = s.turbo.load(Relaxed);
        let pcm = app.take_audio();
        if turbo {
            audio.lock().unwrap().clear();
            pacer.restart()
        } else if !paused {
            let mut q = audio.lock().unwrap();
            q.extend(pcm.chunks_exact(2).map(|p| (p[0], p[1])));
            let extra = q.len().saturating_sub(12000);
            q.drain(..extra);
        }
        let pace = pacer.next(RATE);
        let present = Instant::now();
        #[cfg(windows)]
        if let Some((out, scan, composer)) = &mut display {
            let mut accepted = false;
            // Without a draw of the graphics chip the title wrote the picture itself.
            let picture = app.texture().is_some().then(|| app.frame_count());
            // The same picture in a new layout is another one.
            let picture = picture.filter(|_| !rearranged);
            let tv = match app.texture() {
                Some(tex) => Some(tex),
                None => scan.present(app.frame(), 1),
            };
            // Until the title draws for the GamePad there is only the TV.
            let pad = app.gamepad_texture().filter(|_| screens.gamepad());
            let (main, second) = if screens.swapped && pad.is_some() { (pad, tv) } else { (tv, pad) };
            let plan = main.zip(second).and_then(|(main, _)| screens.plan(main.width()));
            let source = match (plan, main, second) {
                (Some(plan), Some(main), Some(second)) => composer.compose(
                    plan.size,
                    &[(main, plan.main, 1.), (second, plan.second, plan.opacity)],
                ),
                _ => main,
            };
            *s.touch.lock().unwrap() = screens.touch(plan.as_ref());
            let aspect = plan.map_or(16. / 9., |p| p.aspect());
            let fits = |t: &&wgpu::Texture| t.width().max(t.height()) <= out.limit();
            // A title that changes to a larger picture has a few that are still too large.
            if source.is_some_and(|t| !fits(&t)) {
                accepted = true;
            }
            if let Some(tex) = source.filter(fits) {
                let frames = s.frames.clone();
                let lease = s.texture.clone();
                if let Ok(queued) = out.enqueue(tex, picture, None, move |t| {
                    let mut slot = frames.lock().unwrap();
                    slot.w = t.width() as usize;
                    slot.h = t.height() as usize;
                    slot.aspect = aspect;
                    if resized {
                        slot.history_break = slot.seq;
                    }
                    slot.picture_id = None;
                    slot.seq += 1;
                    *lease.lock().unwrap() = Some(t);
                }) {
                    if !s.loaded.load(Relaxed) || paused {
                        out.drain().map_err(|_| "Wii U display timeout")?;
                    }
                    accepted = queued || s.loaded.load(Relaxed) && !paused;
                }
            }
            if accepted {
                s.hardware.store(true, Relaxed)
            } else {
                let _ = out.drain();
                display = None;
                *s.texture.lock().unwrap() = None;
                s.hardware.store(false, Relaxed)
            }
        }
        if !s.hardware.load(Relaxed) {
            s.active.store(1, Relaxed);
            let (tv, pad) = (app.frame(), app.gamepad_frame().filter(|_| screens.gamepad()));
            let (main, second) = match pad {
                Some(pad) if screens.swapped => (pad, Some(tv)),
                pad => (tv, pad),
            };
            let plan = second.and_then(|_| screens.plan(main.1 as u32));
            *s.touch.lock().unwrap() = screens.touch(plan.as_ref());
            if let (Some(plan), Some(second)) = (plan, second) {
                let all = aruangcx::wiiu::screens::compose(
                    plan.size,
                    &[
                        (main.0, main.1, main.2, plan.main, 1.),
                        (second.0, second.1, second.2, plan.second, plan.opacity),
                    ],
                );
                let [w, h] = plan.size.map(|v| v as usize);
                psx::publish_frame(&s.frames, &s.render, &all, w, h, &mut scratch, plan.aspect());
            } else {
                let (px, w, h) = main;
                psx::publish_frame(&s.frames, &s.render, px, w, h, &mut scratch, 16. / 9.);
            }
        }
        if !s.loaded.swap(true, Relaxed) {
            pacer.restart()
        }
        if !turbo && !paused {
            #[cfg(windows)]
            if let Some((out, ..)) = &mut display {
                let read = aruangcx::wiiu::graphics_times().iter().find(|t| t.0 == "read").map_or(0., |t| t.1);
                let busy = gpu_scale::newer((read * 1e9) as u64, &mut seen.0) + gpu_scale::newer(out.gpu_ns(), &mut seen.1);
                scale.field(busy, Duration::from_secs_f64(1. / RATE), !pace.show || pace.lag.as_secs_f64() > 1. / RATE);
            }
            std::thread::sleep(pace.wait.saturating_sub(present.elapsed()));
        }
    }
    #[cfg(windows)]
    if let Some((out, ..)) = &mut display {
        out.drain().map_err(|_| "Wii U display timeout")?
    }
    Ok(())
}

/// A device like the one of the window.
#[cfg(all(test, windows))]
pub(in crate::emulation) fn ui_device() -> (wgpu::Device, wgpu::Queue) {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::DX12;
    let instance = wgpu::Instance::new(desc);
    let adapter = display::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    display::block_on(adapter.request_device(&Default::default())).unwrap()
}

#[test]
fn wiiu_states_do_not_wait_for_the_drive() {
    let dir = std::env::temp_dir().join(format!("aes-wiiu-states-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("game.state1");
    let mut states = States::default();
    let bytes = states.saved(1, vec![1, 2, 3]);
    assert_eq!(bytes.as_ref(), [1, 2, 3]);
    // The writer is not ready yet, then the file is there, then somebody removes it.
    assert!(states.has(1, &path, true) && !states.has(2, &path, true));
    assert!(!states.has(1, &path, false));
    std::fs::write(&path, [4, 5]).unwrap();
    assert!(states.has(1, &path, false));
    let mut wait = |path: &Path| {
        states.read(2, path.to_owned());
        loop {
            if let Some((n, result)) = states.arrived() {
                assert!(n == 2 && states.reading.is_none());
                break result.map(|()| states.last.clone().unwrap());
            }
            std::thread::yield_now();
        }
    };
    assert_eq!(wait(&path).unwrap(), (2, Arc::new(vec![4, 5])));
    assert!(wait(&dir.join("none")).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Saves and loads a real title. Set AES_WIIU_GAME to a link in a folder that can be
/// written, because the states are next to it, and AES_GCN_TEST_ROOT.
#[cfg(all(test, windows))]
#[test]
#[ignore = "requires AES_WIIU_GAME and DX12"]
fn wiiu_title_saves_and_loads_states() {
    let _guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();
    let path = PathBuf::from(std::env::var_os("AES_WIIU_GAME").unwrap());
    let (device, _queue) = ui_device();
    let session = Session::start_wiiu(&path, Some(device), Vec::new(), "").unwrap();
    session.configure(&RenderOpts { gcn_upscale: 2, ..Default::default() });
    let run = |seconds: f64, until: &str| {
        let start = Instant::now();
        let (mut last, mut longest) = (start, 0f64);
        while start.elapsed().as_secs_f64() < seconds {
            assert!(!session.finished(), "{:?}", session.load_error());
            if session.take_texture().is_some() {
                longest = longest.max(last.elapsed().as_secs_f64());
                last = Instant::now();
            }
            if let Some(text) = session.take_state_msg() {
                println!("  {:.2} s: {text}", start.elapsed().as_secs_f64());
                if !until.is_empty() && text.contains(until) {
                    return longest.max(last.elapsed().as_secs_f64());
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(until.is_empty(), "no message with {until}");
        longest
    };
    run(20., "");
    for (what, request, until) in [
        ("save", psx::StateReq::Save(1), "Saving state"),
        ("load at once", psx::StateReq::Load(1), "State loaded from slot 1"),
        ("save", psx::StateReq::Save(2), "State saved to slot 2"),
        ("load from the drive", psx::StateReq::Load(1), "State loaded from slot 1"),
    ] {
        println!("{what}");
        session.request_state(request);
        println!("{what}: longest time without a picture {:.2} s", run(30., until));
        println!("{what}: afterwards {:.2} s", run(2., ""));
    }
    session.stop();
}

/// Both screens of a real title in every layout, as pictures in AES_GCN_TEST_ROOT. Set
/// AES_WIIU_GAME too. The layouts change while the title runs and while it is paused.
#[cfg(all(test, windows))]
#[test]
#[ignore = "requires AES_WIIU_GAME and DX12"]
fn wiiu_layouts_show_both_screens() {
    use super::super::retro_layout::Layout;
    let _guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();
    let path = PathBuf::from(std::env::var_os("AES_WIIU_GAME").unwrap());
    let root = PathBuf::from(std::env::var_os("AES_GCN_TEST_ROOT").unwrap());
    let (device, queue) = ui_device();
    let session = Session::start_wiiu(&path, Some(device.clone()), Vec::new(), "").unwrap();
    session.configure(&RenderOpts { gcn_upscale: 1, ..Default::default() });
    let wait = |seconds: f64| {
        let start = Instant::now();
        let first = session.frames().lock().unwrap().seq;
        let mut last = None;
        while start.elapsed().as_secs_f64() < seconds {
            assert!(!session.finished(), "{:?}", session.load_error());
            let slot = session.frames().lock().unwrap();
            if let Some(tex) = session.take_texture() {
                last = Some((tex, slot.aspect));
            }
            drop(slot);
            std::thread::sleep(Duration::from_millis(4));
        }
        let shown = session.frames().lock().unwrap().seq - first;
        (last, shown as f64 / seconds)
    };
    wait(20.);
    for paused in [false, true] {
        session.set_paused(paused);
        wait(0.3);
        for (i, layout) in Layout::EMBEDDED.into_iter().enumerate() {
            let sizes: &[f32] = if layout == Layout::Overlay { &[0., 1.] } else { &[0.] };
            for (swapped, &large) in [false, true].into_iter().flat_map(|s| sizes.iter().map(move |l| (s, l))) {
                let screens = Screens { layout, swapped, large, ..Default::default() };
                session.set_screens(screens);
                let (last, rate) = wait(if paused { 0.3 } else { 1.5 });
                let name = format!("layout{i}{}{}{}", ["", "l"][large as usize], ["", "s"][swapped as usize], ["", "p"][paused as usize]);
                let (tex, aspect) = last.expect(&name);
                println!("{name}: {:.1} pictures/s, {}x{}", rate, tex.width(), tex.height());
                let plan = screens.plan(if swapped { 854 } else { 1280 });
                assert!((aspect - plan.map_or(16. / 9., |p| p.aspect())).abs() < 1e-4, "{name} {aspect}");
                if let Some(plan) = plan.filter(|_| !swapped) {
                    assert_eq!([tex.width(), tex.height()], plan.size, "{name}");
                }
                assert!(paused || rate > 55., "{name} {rate}");
                assert_eq!(*session.shared.touch.lock().unwrap(), screens.touch(plan.as_ref()));
                let pixels = display::read(&device, &queue, &tex);
                image::save_buffer(root.join(name + ".png"), &pixels, tex.width(), tex.height(),
                    image::ColorType::Rgba8).unwrap();
            }
        }
    }
    session.stop();
}

/// Plays a real title at the highest scale with a press of A every three seconds. Set
/// AES_WIIU_GAME, and AES_GCN_TEST_ROOT to an empty folder for saves and pictures.
#[cfg(all(test, windows))]
#[test]
#[ignore = "requires AES_WIIU_GAME and DX12"]
fn wiiu_title_can_be_played_at_the_highest_scale() {
    let _guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();
    let path = PathBuf::from(std::env::var_os("AES_WIIU_GAME").unwrap());
    let root = PathBuf::from(std::env::var_os("AES_GCN_TEST_ROOT").unwrap());
    let (device, queue) = ui_device();
    let limit = device.limits().max_texture_dimension_2d;
    let session = Session::start_wiiu(&path, Some(device.clone()), Vec::new(), "").unwrap();
    let number = |name: &str, other: u64| std::env::var(name).ok().map_or(other, |v| v.parse().unwrap());
    session.configure(&RenderOpts { gcn_upscale: number("AES_WIIU_SCALE", 6) as u8, ..Default::default() });
    let presses = number("AES_WIIU_PRESSES", u64::MAX) as u128;
    let start = Instant::now();
    let (mut last, mut saved, mut solid) = (None, 0, true);
    while start.elapsed().as_secs() < 75 {
        assert!(!session.finished(), "{:?}", session.load_error());
        let ms = start.elapsed().as_millis();
        let a = if ms % 3000 < 100 && ms / 3000 < presses { aruangcx::buttons::A } else { 0 };
        session.shared.input.lock().unwrap().buttons = a;
        if let Some(tex) = session.take_texture() {
            assert!(tex.width().max(tex.height()) <= limit);
            last = Some(tex);
        }
        if ms as usize / 5000 > saved && let Some(tex) = &last {
            saved = ms as usize / 5000;
            let pixels = display::read(&device, &queue, tex);
            // The window blends the picture with the black behind it.
            solid &= pixels.chunks_exact(4).all(|p| p[3] == 255);
            let (w, h) = (tex.width(), tex.height());
            let small: Vec<u8> = (0..360 * 640)
                .flat_map(|i| {
                    let (x, y) = (i % 640 * w / 640, i / 640 * h / 360);
                    let at = ((y * w + x) * 4) as usize;
                    let alpha = u32::from(pixels[at + 3]);
                    [0, 1, 2].map(|i| (u32::from(pixels[at + i]) * alpha / 255) as u8)
                })
                .collect();
            println!("{saved}: {w}x{h} at {}x", session.active_upscale());
            image::save_buffer(root.join(format!("{saved:02}.png")), &small, 640, 360,
                image::ColorType::Rgb8).unwrap();
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    assert!(session.gpu_active());
    session.stop();
    assert!(solid, "a picture has transparent places");
}

/// A real title through the whole path: core, shared texture and pacing. Set
/// AES_WIIU_GAME, and AES_GCN_TEST_ROOT to an empty folder for the saves.
#[cfg(all(test, windows))]
#[test]
#[ignore = "requires AES_WIIU_GAME and DX12"]
fn wiiu_title_reaches_the_ui_device_at_full_speed() {
    let _guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();
    let path = PathBuf::from(std::env::var_os("AES_WIIU_GAME").unwrap());
    let (device, _queue) = ui_device();
    let session = Session::start_wiiu(&path, Some(device), Vec::new(), "").unwrap();
    let wait = |seconds: f64, scale: u8| {
        session.configure(&RenderOpts {
            gcn_upscale: scale,
            ..Default::default()
        });
        let start = Instant::now();
        let first = session.frames().lock().unwrap().seq;
        let mut size = (0, 0);
        while start.elapsed().as_secs_f64() < seconds {
            assert!(!session.finished(), "{:?}", session.load_error());
            let slot = session.frames().lock().unwrap();
            if let Some(tex) = session.take_texture() {
                assert_eq!(
                    (slot.w, slot.h),
                    (tex.width() as usize, tex.height() as usize)
                );
                size = (slot.w, slot.h);
            }
            drop(slot);
            std::thread::sleep(Duration::from_millis(4));
        }
        let shown = session.frames().lock().unwrap().seq - first;
        println!(
            "scale {scale}: {:.1} pictures/s, {size:?}",
            shown as f64 / seconds
        );
        (shown as f64 / seconds, size)
    };
    // Loading does not lower the scale of Auto.
    wait(9., 0);
    assert!(session.active_upscale() >= 2);
    // The first scenes.
    wait(16., 1);
    let (native, small) = wait(8., 1);
    let (double, large) = wait(8., 2);
    // Auto settles on its own.
    wait(15., 0);
    let (auto, size) = wait(6., 0);
    println!("Auto uses {}x", session.active_upscale());
    assert_eq!(size.0, small.0 * session.active_upscale() as usize);
    assert!(auto > 57., "{auto}");
    assert!(session.gpu_active());
    assert_eq!((small.0 * 2, small.1 * 2), large);
    assert!(native > 57. && double > 57., "{native} {double}");
    session.stop();
    let start = Instant::now();
    while !session.finished() {
        assert!(start.elapsed().as_secs() < 30, "the worker did not stop");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(session.load_error(), None);
    println!("message: {:?}", session.take_state_msg());
}

/// Changes the scale while a real title plays, as a list of times. Set AES_WIIU_GAME and
/// AES_GCN_TEST_ROOT, and AES_WIIU_STATE to a slot next to the game to begin there.
#[cfg(all(test, windows))]
#[test]
#[ignore = "requires AES_WIIU_GAME and DX12"]
fn wiiu_scale_follows_every_choice() {
    let _guard = crate::emulation::wgc::GPU_TEST_LOCK.lock().unwrap();
    let path = PathBuf::from(std::env::var_os("AES_WIIU_GAME").unwrap());
    let root = PathBuf::from(std::env::var_os("AES_GCN_TEST_ROOT").unwrap());
    let (device, queue) = ui_device();
    let session = Session::start_wiiu(&path, Some(device.clone()), Vec::new(), "").unwrap();
    let start = Instant::now();
    let choose = |scale: u8| {
        println!("{:6.2} s: choice {scale}", start.elapsed().as_secs_f64());
        session.configure(&RenderOpts { gcn_upscale: scale, ..Default::default() });
        Instant::now()
    };
    // Runs until the picture has this scale, or for some time.
    let run = |seconds: f64, wanted: Option<u32>| {
        let begin = Instant::now();
        let (mut last, mut pictures, mut native) = ((0, 0), 0, 0);
        while begin.elapsed().as_secs_f64() < seconds {
            assert!(!session.finished(), "{:?}", session.load_error());
            if let Some(tex) = session.take_texture() {
                pictures += 1;
                let now = (session.active_upscale(), tex.width());
                if now != last {
                    println!("{:6.2} s: {}x, {} pixels wide", start.elapsed().as_secs_f64(), now.0, now.1);
                    last = now;
                }
                native = now.1 / now.0;
                if wanted.is_some_and(|k| now.0 == k && now.1 == native * k && now.1 >= 1280 * k) {
                    return begin.elapsed().as_secs_f64();
                }
            }
            if let Some(text) = session.take_state_msg() {
                println!("{:6.2} s: {text}", start.elapsed().as_secs_f64());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        println!("{:.1} fps, {native} pixels wide at 1x", pictures as f64 / begin.elapsed().as_secs_f64());
        assert!(wanted.is_none(), "the picture never had {wanted:?}");
        seconds
    };
    choose(0);
    run(4., None);
    if let Some(slot) = std::env::var("AES_WIIU_STATE").ok().map(|v| v.parse().unwrap()) {
        session.request_state(psx::StateReq::Load(slot));
    }
    run(40., None);
    for scale in [1, 4, 2, 6, 3] {
        choose(scale);
        let time = run(3., Some(scale.into()));
        println!("{scale}x after {time:.2} s");
        run(1.5, None);
        if let Some(tex) = (0..500).find_map(|_| {
            std::thread::sleep(Duration::from_millis(1));
            session.take_texture()
        }) {
            let pixels = display::read(&device, &queue, &tex);
            image::save_buffer(root.join(format!("scale{scale}.png")), &pixels, tex.width(), tex.height(),
                image::ColorType::Rgba8).unwrap();
        }
    }
    choose(8);
    run(3., Some(MAX_SCALE));
    session.stop();
}
