//! Local, opt-in AruanPS4 diagnostic session. No external process or firmware path.
#[cfg(windows)]
use super::gcn::{ChipClock, Display, PipelineFile, VideoMemory};
use super::{CapFx, CoreRenderer, beat, fx_stats_tick_at, gpu_scale, ps4_patches, ps4_sizes::{self, Sizes}, psx, text_entry, wgc, xenia};
use aruanps4::{Event, Picture, PlaybackClock, Presentation, Ps4};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed},
    mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Publications {
    pending: std::collections::VecDeque<(u64, Instant, CoreRenderer)>,
    displayed: Option<CoreRenderer>,
    reset_at: Option<u64>,
}

impl Publications {
    fn record(&mut self, seq: u64, now: Instant, renderer: CoreRenderer) {
        if self.pending.len() >= 240 {
            self.pending.pop_front();
        }
        self.pending.push_back((seq, now, renderer));
    }

    fn consume(&mut self, through: u64, fx: &mut CapFx) {
        while let Some(&(seq, at, renderer)) = self.pending.front() {
            if seq > through {
                break;
            }
            self.pending.pop_front();
            if self.reset_at == Some(seq) || seq != fx.stats_seq.wrapping_add(1) {
                // Ignore explicit pauses and gaps beyond the history capacity.
                fx.stats_instant = None;
            }
            fx.stats_seq = seq;
            fx_stats_tick_at(fx, 1, at);
            self.displayed = Some(renderer);
        }
    }
}

fn renderer_for_frame(before: (u64, u64), after: (u64, u64), gpu_scanout: bool) -> CoreRenderer {
    match (before.0 != after.0, before.1 != after.1) {
        (true, true) => CoreRenderer::Mixed,
        (true, false) => CoreRenderer::Cpu,
        (false, true) => CoreRenderer::Gpu,
        // A buffer-only flip has no rasterizer work to attribute.
        (false, false) => gpu_scanout.into(),
    }
}

/// A text that the game waits for, and what the user entered.
#[derive(Default)]
struct Asked {
    wanted: Option<aruanps4::TextEntry>,
    answer: Option<Option<String>>,
}

/// The window for such a text.
#[derive(Default)]
struct Typing {
    entry: Option<text_entry::TextEntry>,
    /// Buttons since the end of the last one. The game does not get them.
    held: u16,
}

#[derive(Default)]
struct Shared {
    frames: Arc<Mutex<wgc::FrameSlot>>,
    publications: Mutex<Publications>,
    render: Arc<wgc::RenderShared>,
    gpu: Arc<wgc::GpuState>,
    stop: AtomicBool,
    paused: AtomicBool,
    dump: AtomicBool,
    input: AtomicU64,
    steps: AtomicU64,
    visible: AtomicBool,
    error: Mutex<Option<String>>,
    /// The picture for the window, if it stays on the graphics card.
    texture: Mutex<Option<Arc<wgpu::Texture>>>,
    /// The choices of the user, 0 for Auto and for no filter.
    upscale: AtomicU8,
    filter: AtomicU8,
    /// The size for the next pictures, and all that the game can have.
    step: Mutex<Option<aruanps4::Step>>,
    sizes: Mutex<Sizes>,
    /// The graphics card draws the game.
    card: AtomicBool,
    /// Shaders of earlier sessions that are ready, and their number, until the game starts.
    shaders: Mutex<Option<(usize, usize)>>,
    notice: Mutex<Option<String>>,
    patches: ps4_patches::Live,
    asked: Mutex<Asked>,
    beat: beat::Beat,
}

/// The folder of the core.
pub(super) fn root() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("aes-ps4-test-{}", std::process::id())));
    }
    Some(crate::settings::data_root()?.join("Emulators").join("PS4").join("AruanPS4"))
}

pub struct Session {
    pub game: PathBuf,
    pub gamepad: psx::Gamepad,
    shared: Arc<Shared>,
    worker: std::thread::JoinHandle<()>,
    typing: Mutex<Typing>,
}
impl Session {
    pub fn start(game: &Path, window: Option<wgpu::Device>) -> Result<Self, String> {
        Self::start_with(game, root(), true, window)
    }
    /// Saves and shaders are below `home`.
    fn start_with(game: &Path, home: Option<PathBuf>, sound: bool, window: Option<wgpu::Device>) -> Result<Self, String> {
        let shared = Arc::new(Shared::default());
        shared.input.store(0x80808080_00000000, Relaxed);
        let state = shared.clone();
        let path = game.to_owned();
        let worker = std::thread::Builder::new()
            .name("aes-ps4".into())
            .stack_size(16 << 20)
            .spawn(move || {
                if let Err(e) = run(&path, home, sound, &state, window) {
                    *state.error.lock().unwrap() = Some(format!("AruanPS4 · {e}"));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            game: game.to_owned(),
            gamepad: psx::Gamepad::new(),
            worker,
            shared,
            typing: Mutex::default(),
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
    pub fn frame_stats(&self, through: u64, fx: &mut CapFx) {
        self.shared
            .publications
            .lock()
            .unwrap()
            .consume(through, fx);
    }
    pub fn renderer(&self) -> Option<CoreRenderer> {
        let history = self.shared.publications.lock().unwrap();
        history
            .displayed
            .or_else(|| history.pending.front().map(|p| p.2))
    }
    // Called with the frame slot locked, so the sequence and texture agree.
    pub fn take_texture(&self) -> Option<Arc<wgpu::Texture>> {
        self.shared.texture.lock().unwrap().take()
    }
    /// 0 lets the session choose, the others are explained at `ps4_sizes`.
    pub fn set_upscale(&self, n: u8) {
        self.shared.upscale.store(n, Relaxed)
    }
    pub fn set_filter(&self, n: u8) {
        self.shared.filter.store(n.min(4), Relaxed)
    }
    /// What a menu can offer for the running game.
    pub(super) fn sizes(&self) -> Sizes {
        self.shared.sizes.lock().unwrap().clone()
    }
    pub fn gpu_active(&self) -> bool {
        self.shared.card.load(Relaxed)
    }
    /// The patches of the running game.
    pub fn patches(&self) -> &ps4_patches::Live {
        &self.shared.patches
    }
    /// Lets the window for a text do something if the game waits for one, and
    /// gives the text to the game once the user is done. `held` are the buttons
    /// at that moment.
    fn with_entry(&self, held: u16, act: impl FnOnce(&mut text_entry::TextEntry)) -> bool {
        let (mut typing, mut asked) = (self.typing.lock().unwrap(), self.shared.asked.lock().unwrap());
        let Some(wanted) = &asked.wanted else {
            typing.entry = None;
            return false;
        };
        let entry = typing.entry.get_or_insert_with(|| {
            let pad = self.gamepad.dualshock_buttons();
            text_entry::TextEntry::new(&wanted.title, &wanted.hint, &wanted.text, wanted.most, wanted.digits, pad)
        });
        act(entry);
        if let Some(text) = entry.take_result() {
            (asked.wanted, asked.answer) = (None, Some(text));
            *typing = Typing { entry: None, held };
        }
        true
    }
    /// Gives the input of the user to that window. False if there is none.
    pub fn type_text(&self, ui: &egui::Ui, held: u16) -> bool {
        self.with_entry(held, |entry| entry.input(ui, self.gamepad.dualshock_buttons(), self.gamepad.sticks().0))
    }
    pub fn draw_text_entry(&self, ui: &egui::Ui, rect: egui::Rect, alpha: f32) {
        self.with_entry(u16::MAX, |entry| entry.draw(ui, rect, alpha));
    }
    /// The buttons without those that ended a text and are still held.
    pub fn fresh(&self, buttons: u16) -> u16 {
        let mut typing = self.typing.lock().unwrap();
        typing.held &= buttons;
        buttons & !typing.held
    }
    pub fn take_notice(&self) -> Option<String> {
        self.shared.notice.lock().unwrap().take()
    }
    /// The share of the shaders that is ready while the game waits for them.
    pub fn compiling(&self) -> Option<f32> {
        let (ready, all) = (*self.shared.shaders.lock().unwrap())?;
        Some(ready as f32 / all.max(1) as f32)
    }
    pub fn steps(&self) -> u64 {
        self.shared.steps.load(Relaxed)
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
        self.shared.visible.load(Relaxed)
    }
    pub fn finished(&self) -> bool {
        self.worker.is_finished()
    }
    pub fn request_dump(&self) {
        self.shared.dump.store(true, Relaxed)
    }
    pub fn load_error(&self) -> Option<String> {
        if self.shared.stop.load(Relaxed) {
            return None;
        }
        self.shared.error.lock().unwrap().clone()
    }
    pub fn status(&self) -> xenia::Status {
        if let Some(msg) = self.load_error() {
            xenia::Status::Failed(msg)
        } else if self.finished() {
            xenia::Status::Exited
        } else if self.loaded() {
            xenia::Status::Capturing
        } else {
            xenia::Status::Resolving
        }
    }
    pub fn pad(&self, bits: u16, [lx, ly]: [f32; 2], [rx, ry]: [f32; 2]) {
        let axis = |v: f32| ((1. + v.clamp(-1., 1.)) * 127.5).round() as u8;
        let sticks = u32::from_le_bytes([axis(lx), axis(-ly), axis(rx), axis(-ry)]);
        // Select maps to a touchpad click. Start and Options share bit 3.
        let buttons = (u32::from(bits) & !1) | ((bits as u32 & 1) << 20);
        self.shared
            .input
            .store(u64::from(sticks) << 32 | buttons as u64, Relaxed);
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A picture on its way to the window.
struct Shown {
    picture: Picture,
    due: Instant,
    /// Time of the game at this picture.
    time: Duration,
    renderer: CoreRenderer,
    /// The first one after a pause.
    resumed: bool,
    /// How long the graphics card has worked until now, if it can tell.
    worked: Option<Duration>,
}

/// What the window shows of the pictures, on a thread of its own. The game does
/// not have to wait for the graphics card then.
struct Screen {
    state: Arc<Shared>,
    pace: Presentation,
    auto: gpu_scale::GpuScale,
    /// Time of the game at the last picture, and when that was ready.
    last: Option<(Duration, Instant)>,
    busy: Busy,
    /// How long the graphics card still needed for it.
    spent: Duration,
    /// How long it had worked until then.
    worked: Duration,
    #[cfg(windows)]
    memory: Option<VideoMemory>,
    #[cfg(windows)]
    clock: Option<ChipClock>,
    count: u32,
    /// Lines about the scale in the log of this session.
    told: u32,
}

impl Screen {
    fn new(state: Arc<Shared>) -> Self {
        Self {
            state,
            pace: Presentation::default(),
            auto: gpu_scale::GpuScale::whole(FIRST_SCALE),
            last: None,
            busy: Busy::default(),
            spent: Duration::ZERO,
            worked: Duration::ZERO,
            #[cfg(windows)]
            memory: None,
            #[cfg(windows)]
            clock: None,
            count: 0,
            told: 0,
        }
    }

    /// Chooses the scale of the next pictures by the work of the graphics card.
    /// Without a clock of the card the time since `begin` stands for it, in which
    /// somebody waited for this picture.
    fn measure(&mut self, shown: &Shown, begin: Instant) {
        let done = Instant::now();
        let work = shown.worked.map(|all| all.saturating_sub(std::mem::replace(&mut self.worked, all)));
        if shown.resumed {
            self.auto.restart();
            self.busy = Busy::default();
        } else if let Some((time, ready)) = self.last {
            self.spent = done.saturating_duration_since(begin);
            let (work, distance) = (work.unwrap_or(self.spent), shown.time.saturating_sub(time));
            self.busy.add(work, done.saturating_duration_since(ready), distance);
            if let Some(budget) = budget(distance) {
                let late = done.saturating_duration_since(shown.due) > Duration::from_millis(12);
                self.auto.field(work, budget, late && self.busy.holds_up());
            }
        }
        self.count += 1;
        #[cfg(windows)]
        if self.count % 4 == 0 {
            self.auto.clocked(self.clock.as_ref().and_then(ChipClock::share));
        }
        #[cfg(windows)]
        if self.count % 30 == 0 && self.memory.as_ref().is_some_and(VideoMemory::full) {
            self.auto.crowded();
        }
        self.last = Some((shown.time, done));
        let s = &self.state;
        s.card.store(shown.renderer != CoreRenderer::Cpu, Relaxed);
        let steps = shown.picture.steps();
        let choice = s.upscale.load(Relaxed);
        // Auto stays away from sizes that make the pixels of flat games uneven.
        let open: Vec<_> = steps.iter().filter(|step| choice != 0 || step.even).copied().collect();
        let scales: Vec<f64> = open.iter().map(|step| step.scale.value()).collect();
        let fixed = ps4_sizes::place(choice, &open).map(|at| at as u32 + 1);
        let (at, new) = self.auto.pick_step(choice, fixed, &scales);
        let (step, name) = (open[at as usize - 1], ps4_sizes::name(open[at as usize - 1].height));
        let notice = new.then(|| match choice {
            0 => format!("Internal resolution: Auto (now {name})"),
            n if !ps4_sizes::has(n, &steps) => format!("Internal resolution: {name}, the closest of this game"),
            _ => format!("Internal resolution: {name}"),
        });
        let now = steps.iter().find(|step| step.scale == shown.picture.scale()).unwrap_or(&steps[0]).height;
        *s.sizes.lock().unwrap() = Sizes { steps, now };
        let old = s.step.lock().unwrap().replace(step);
        if let Some(old) = old.filter(|old| *old != step && choice == 0 && self.told < 40) {
            self.told += 1;
            let (load, clock) = self.auto.work();
            let clock = clock.map_or(String::new(), |share| format!(", clock at {:.0} %", share * 100.));
            let busy = self.busy.0 / self.busy.1.max(1e-6);
            let line = format!(
                "AruanPS4 Auto {} -> {name}, graphics card needs {:.0} % of the time, busy {:.0} %{clock}",
                ps4_sizes::name(old.height),
                load * 100.,
                busy * 100.
            );
            #[cfg(test)]
            println!("{line}");
            xenia::session_log(&line);
        }
        gpu_scale::tell(&s.notice, notice);
    }

    /// Shows a picture without a way through the memory. The window gets a copy
    /// that starts right behind the picture on the graphics card. Pictures from
    /// before the first draw are not there.
    #[cfg(windows)]
    fn hand_over(&mut self, shown: &Shown, window: &mut Display) -> Result<Way, String> {
        let begin = Instant::now();
        let Some((texture, sent)) = shown.picture.texture() else {
            return Ok(Way::Memory);
        };
        let due = self.state.beat.place(shown.due, self.pace.at(shown.due, sent + self.spent));
        let (s, size) = (self.state.clone(), [shown.picture.width(), shown.picture.height()]);
        let (renderer, resumed) = (shown.renderer, shown.resumed);
        let taken = window.enqueue(texture, None, Some(due), move |texture| {
            announce(&s, size, renderer, resumed, |slot| {
                slot.rgba.clear();
                *s.texture.lock().unwrap() = Some(texture);
            });
        });
        if taken.is_err() {
            return Ok(Way::Closed);
        }
        shown.picture.wait()?;
        self.measure(shown, sent.max(begin));
        Ok(Way::Card)
    }

    /// Shows a picture that comes through the memory.
    fn copy(&mut self, shown: &Shown, scratch: &mut Vec<u8>) -> Result<(), String> {
        let begin = Instant::now();
        let picture = &shown.picture;
        scratch.clear();
        scratch.extend_from_slice(picture.pixels()?);
        if scratch.is_empty() {
            return Err("missing submitted PS4 framebuffer".into());
        }
        self.measure(shown, begin);
        let state = self.state.clone();
        let interrupted = || state.stop.load(Relaxed) || state.paused.load(Relaxed);
        let moment = state.beat.place(shown.due, self.pace.at(shown.due, Instant::now()));
        PlaybackClock::wait_until(moment, interrupted);
        let size = [picture.width(), picture.height()];
        announce(&state, size, shown.renderer, shown.resumed, |slot| {
            std::mem::swap(&mut slot.rgba, scratch);
            *state.texture.lock().unwrap() = None;
        });
        Ok(())
    }
}

/// Puts a picture into the slot of the window.
fn announce(state: &Shared, [w, h]: [u32; 2], renderer: CoreRenderer, resumed: bool, fill: impl FnOnce(&mut wgc::FrameSlot)) {
    // Record the timestamp and renderer under the same lock as the
    // published sequence.
    let mut slot = state.frames.lock().unwrap_or_else(|p| p.into_inner());
    let changed = (slot.w, slot.h) != (w as usize, h as usize);
    (slot.w, slot.h) = (w as usize, h as usize);
    slot.aspect = w as f32 / h as f32;
    slot.direct = None;
    fill(&mut slot);
    slot.seq += 1;
    if changed {
        slot.history_break = slot.seq;
    }
    let mut history = state.publications.lock().unwrap();
    if resumed {
        history.reset_at = Some(slot.seq);
    }
    history.record(slot.seq, Instant::now(), renderer);
    state.gpu.arrived.fetch_add(1, Relaxed);
    state.visible.store(true, Relaxed);
}

/// The time that the graphics card has for a picture. No game wants more than
/// that of 20 fps, so a slower one is behind.
fn budget(distance: Duration) -> Option<Duration> {
    (!distance.is_zero()).then(|| distance.min(Duration::from_millis(50)))
}

/// What the graphics card worked for the last pictures, how long they took, and how long
/// they should have taken by the time of the game, all in seconds.
#[derive(Default)]
struct Busy(f64, f64, f64);
impl Busy {
    fn add(&mut self, work: Duration, passed: Duration, wanted: Duration) {
        let next = |old: f64, new: Duration| old * 0.9 + new.as_secs_f64();
        *self = Self(next(self.0, work), next(self.1, passed), next(self.2, wanted));
    }
    /// Whether the graphics card makes the pictures late: it never rests, or its work alone
    /// is too much. If the processor is late or the game loads, a lower scale does not help.
    fn holds_up(&self) -> bool {
        self.0 > self.1 * 0.9 || self.0 > self.2 * 1.1
    }
}

/// How a picture gets to the window.
#[cfg(windows)]
enum Way {
    Card,
    Memory,
    /// The window cannot take textures any more.
    Closed,
}

/// The scale of Auto until the first measurements.
const FIRST_SCALE: u32 = 2;

#[cfg(windows)]
type Window = Option<Display>;
#[cfg(not(windows))]
type Window = ();

#[cfg_attr(not(windows), allow(unused_mut, unused_variables))]
fn present(pictures: Receiver<Shown>, state: Arc<Shared>, mut window: Window) -> Result<(), String> {
    let mut scratch = Vec::new();
    let mut screen = Screen::new(state);
    #[cfg(windows)]
    {
        screen.memory = window.as_ref().and_then(Display::memory);
        screen.clock = window.as_ref().and_then(Display::clock);
    }
    for shown in pictures {
        #[cfg(windows)]
        if let Some(display) = &mut window {
            let way = screen.hand_over(&shown, display)?;
            if matches!(way, Way::Card) {
                continue;
            }
            // The ones before come first.
            if display.drain().is_err() || matches!(way, Way::Closed) {
                xenia::session_log("AruanPS4 pictures go through the memory");
                window = None;
            }
        }
        screen.copy(&shown, &mut scratch)?;
    }
    #[cfg(windows)]
    if let Some(display) = &mut window {
        let _ = display.drain();
    }
    Ok(())
}

/// The device that the game draws on, if the window can show its textures.
type Card = Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)>;

#[cfg_attr(not(windows), allow(unused_variables))]
fn open_card(ui: Option<wgpu::Device>) -> (Window, Card) {
    #[cfg(windows)]
    if let Some((display, adapter)) = ui.and_then(Display::open_ps4) {
        let (device, queue) = display.renderer();
        return (Some(display), Some((adapter, device, queue)));
    }
    Default::default()
}

fn run(
    path: &Path,
    home: Option<PathBuf>,
    sound: bool,
    state: &Arc<Shared>,
    ui: Option<wgpu::Device>,
) -> Result<(), String> {
    let (window, card) = open_card(ui);
    std::thread::scope(|scope| {
        let (screen, pictures) = sync_channel(2);
        let shared = state.clone();
        let presenter = std::thread::Builder::new()
            .name("aes-ps4-screen".into())
            .spawn_scoped(scope, move || present(pictures, shared, window))
            .map_err(|e| e.to_string())?;
        let played = play(path, home, sound, state, screen, card);
        match presenter.join() {
            Ok(shown) => shown.and(played),
            Err(_) => Err("the picture thread failed".into()),
        }
    })
}

/// Waits for the shaders that the game needed in earlier sessions.
#[cfg(windows)]
fn compile(guest: &Ps4, state: &Shared) {
    let begin = Instant::now();
    while !state.stop.load(Relaxed) {
        let (ready, all) = guest.programs_ready();
        if ready == all {
            xenia::session_log(&format!("AruanPS4 {all} shaders ready in {} ms", begin.elapsed().as_millis()));
            break;
        }
        *state.shaders.lock().unwrap() = Some((ready, all));
        std::thread::sleep(Duration::from_millis(10));
    }
    *state.shaders.lock().unwrap() = None;
}

/// Keeps what the driver makes of shaders, on a thread of its own until the game ends.
/// AES can be closed at any time, so this does not only happen at the end.
#[cfg(windows)]
struct Keeper(Option<(SyncSender<()>, std::thread::JoinHandle<()>)>);

#[cfg(windows)]
impl Keeper {
    fn start(mut file: PipelineFile) -> Self {
        let (sender, end) = sync_channel(0);
        let work = move || {
            loop {
                let more = matches!(end.recv_timeout(Duration::from_secs(30)), Err(RecvTimeoutError::Timeout));
                if let Err(e) = file.save() {
                    xenia::session_log(&format!("AruanPS4 shaders of the driver are not kept: {e}"));
                    return;
                }
                if !more {
                    return;
                }
            }
        };
        let thread = std::thread::Builder::new().name("aes-ps4-shaders".into()).spawn(work);
        Self(thread.ok().map(|thread| (sender, thread)))
    }
}

#[cfg(windows)]
impl Drop for Keeper {
    fn drop(&mut self) {
        if let Some((sender, thread)) = self.0.take() {
            drop(sender);
            let _ = thread.join();
        }
    }
}

fn play(
    path: &Path,
    home: Option<PathBuf>,
    sound: bool,
    state: &Shared,
    screen: SyncSender<Shown>,
    card: Card,
) -> Result<(), String> {
    let mut guest = Ps4::open(path)?;
    xenia::session_log(&format!("AruanPS4 {}", guest.info()));
    #[cfg(windows)]
    let mut _keeper = None;
    if let Some((adapter, device, queue)) = card {
        #[cfg(windows)]
        let folder = home.as_ref().map(|home| home.join("shaders"));
        #[cfg(windows)]
        let pipelines = {
            let info = adapter.get_info();
            let name = format!("{}-{:x}-{:x}.pipelines", guest.game_id(), info.vendor, info.device);
            folder.as_ref().and_then(|folder| PipelineFile::open(&device, folder.join(name)))
        };
        guest.draw_on(adapter, device, queue);
        #[cfg(windows)]
        if let Some(folder) = folder {
            let file = folder.join(format!("{}.programs", guest.game_id()));
            guest.keep_programs(&file, pipelines.as_ref().map(PipelineFile::cache));
            compile(&guest, state);
            _keeper = pipelines.map(Keeper::start);
        }
        guest.skip_unready(true);
    }
    if let Some(home) = home
        && let Err(e) = guest.keep_saves(home.join("saves"))
    {
        xenia::session_log(&format!("AruanPS4 saves end with this session: {e}"));
    }
    guest.ask_for_texts(true);
    let mut patches = ps4_patches::Follower::default();
    let mut earlier = ps4_patches::Earlier::default();
    // Draws that nobody could do.
    let mut missed = 0;
    // The threads of a game run beside each other, as on the console.
    guest.set_processors(Ps4::processors_of_host());
    guest.set_clock(chrono::Local::now().naive_local().and_utc().timestamp().max(0) as u64);
    let queue = psx::AudioQueue::default();
    let mut stream = None;
    let mut stream_rate = None;
    let mut clock = PlaybackClock::default();
    let mut previous = guest.renderer_counts();
    let mut resumed = false;
    let mut shown = false;
    // When the pictures on their way are due.
    let mut ahead = std::collections::VecDeque::new();
    while !state.stop.load(Relaxed) {
        if state.dump.swap(false, Relaxed) {
            let path = std::env::temp_dir().join(format!(
                "AruanPS4-{}-{}",
                std::process::id(),
                guest.steps()
            ));
            match guest.write_dump(&path) {
                Ok(()) => xenia::session_log(&format!("AruanPS4 dump {}", path.display())),
                Err(e) => xenia::session_log(&format!("AruanPS4 dump failed {e}")),
            }
        }
        if state.paused.load(Relaxed) {
            queue.lock().unwrap().clear();
            clock = PlaybackClock::default();
            resumed = true;
            std::thread::sleep(Duration::from_millis(12));
            continue;
        }
        let pad = state.input.load(Relaxed);
        guest.set_pad(pad as u32, ((pad >> 32) as u32).to_le_bytes());
        // The sizes of the game are known with its first picture.
        let step = *state.step.lock().unwrap();
        let scale = step.map(|step| step.scale).unwrap_or(match state.upscale.load(Relaxed) {
            0 => aruanps4::Scale::whole(FIRST_SCALE),
            _ => aruanps4::Scale::ONE,
        });
        guest.set_look(scale, state.filter.load(Relaxed).into());
        if let Some(wrong) = patches.follow(&mut guest, &state.patches) {
            *state.notice.lock().unwrap() = Some(wrong);
        }
        earlier.follow(&mut guest);
        if let Some((count, why)) = guest.left_out().filter(|(count, _)| *count > missed) {
            // One of them is no reason to end a game, but nobody should have to guess.
            if missed == 0 {
                let text = "Something in this picture could not be drawn. The log has the reason.";
                *state.notice.lock().unwrap() = Some(text.into());
            }
            if missed == 0 || count.ilog2() > missed.ilog2() {
                xenia::session_log(&format!("AruanPS4 went on without {count} draws so far, the last one: {why}"));
            }
            missed = count;
        }
        {
            let mut asked = state.asked.lock().unwrap();
            if let Some(text) = asked.answer.take() {
                guest.enter_text(text.as_deref());
            }
            asked.wanted = guest.text_entry();
        }
        clock.set_speed(state.beat.speed());
        clock.follow(&mut guest);
        let event = guest.run(1_000_000);
        state.steps.store(guest.steps(), Relaxed);
        let samples = guest.take_audio();
        if sound && !samples.is_empty() {
            let rate = guest.audio_rate();
            if stream_rate != Some(rate)
                && (stream_rate.is_some() || samples.iter().any(|&v| v != 0))
            {
                drop(stream.take());
                queue.lock().unwrap().clear();
                stream = psx::start_buffered_audio(
                    queue.clone(),
                    rate as f64,
                    (rate as usize / 30).max(1),
                );
                stream_rate = Some(rate);
            }
            if stream.is_some() {
                let mut q = queue.lock().unwrap();
                q.extend(samples.chunks_exact(2).map(|p| (p[0], p[1])));
                // Safety bound for an unavailable or stalled host device.
                let old = q.len().saturating_sub((rate as usize / 5).max(1));
                q.drain(..old);
            }
        }
        let interrupted = || state.stop.load(Relaxed) || state.paused.load(Relaxed);
        let event = event.map_err(|e| {
            xenia::session_log(&guest.debug_report());
            format!("{e} (step {})", guest.steps())
        })?;
        let target = clock.deadline(&guest, event, samples.len() / 2);
        match event {
            Event::Video => {
                let picture = guest.picture().ok_or("missing submitted PS4 framebuffer")?;
                let counts = guest.renderer_counts();
                let renderer = renderer_for_frame(previous, counts, guest.gpu_scanout());
                previous = counts;
                let resumed = std::mem::take(&mut resumed);
                if screen.send(Shown { picture, due: target, time: guest.time(), renderer, resumed, worked: guest.card_time() }).is_err() {
                    // The other side has the reason.
                    break;
                }
                ahead.push_back(target);
                if ahead.len() > 2 {
                    PlaybackClock::wait_until(ahead.pop_front().unwrap_or(target), interrupted);
                }
                shown = true;
                for problem in guest.save_problems() {
                    xenia::session_log(&format!("AruanPS4 {problem}"));
                }
            }
            Event::Exit(code) => {
                if code != 0 || !shown {
                    return Err(format!(
                        "Guest exited with status {code} at step {}",
                        guest.steps()
                    ));
                }
                break;
            }
            Event::Budget | Event::Audio => {
                PlaybackClock::wait_until(target, interrupted);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_fallback_even_with_a_hardware_display() {
        let start = (20, 100);
        assert_eq!(
            renderer_for_frame(start, (20, 101), false),
            CoreRenderer::Gpu
        );
        assert_eq!(
            renderer_for_frame(start, (21, 100), true),
            CoreRenderer::Cpu
        );
        assert_eq!(
            renderer_for_frame(start, (21, 101), true),
            CoreRenderer::Mixed
        );
        assert_eq!(renderer_for_frame(start, start, true), CoreRenderer::Gpu);
        assert_eq!(renderer_for_frame(start, start, false), CoreRenderer::Cpu);
    }

    #[test]
    fn auto_gives_up_a_scale_at_which_the_game_crawls() {
        let ms = Duration::from_millis;
        assert_eq!((budget(ms(0)), budget(ms(16)), budget(ms(400))), (None, Some(ms(16)), Some(ms(50))));
        let mut auto = gpu_scale::GpuScale::whole(4);
        assert_eq!(auto.pick(0, 4).0, 4);
        // 2.5 fps, all of it on the graphics card.
        for _ in 0..30 {
            auto.field(ms(400), budget(ms(400)).unwrap(), true);
        }
        assert!(auto.pick(0, 4).0 < 4);
    }

    #[test]
    fn only_a_busy_graphics_card_lowers_the_scale() {
        let ms = Duration::from_millis;
        // Work of the card, time that passed, and what the game wants, for each picture.
        let scale = |work, passed, wanted| {
            let (mut auto, mut busy) = (gpu_scale::GpuScale::whole(4), Busy::default());
            assert_eq!(auto.pick(0, 4).0, 4);
            for _ in 0..36 {
                busy.add(ms(work), ms(passed), ms(wanted));
                auto.field(ms(work), budget(ms(wanted)).unwrap(), busy.holds_up());
            }
            auto.pick(0, 4).0
        };
        // A processor that needs 22 ms for a picture.
        assert_eq!(scale(16, 22, 17), 4);
        // Two pictures in a second while a game loads, with a lot of new textures.
        assert_eq!(scale(60, 500, 500), 4);
        assert!(scale(22, 22, 17) < 4);
        // The processor waits for the card and the card for the processor.
        assert!(scale(20, 28, 17) < 4);
        assert_eq!(scale(400, 400, 17), 1);
    }

    #[test]
    fn coalesced_frames_preserve_stalls_and_match_the_displayed_renderer() {
        let mut history = Publications::default();
        let mut fx = CapFx::default();
        let t = Instant::now();
        history.record(1, t, CoreRenderer::Gpu);
        history.record(2, t + Duration::from_millis(32), CoreRenderer::Cpu);
        history.record(3, t + Duration::from_millis(112), CoreRenderer::Mixed);
        history.record(4, t + Duration::from_millis(150), CoreRenderer::Gpu);
        history.consume(3, &mut fx);
        assert_eq!(history.displayed, Some(CoreRenderer::Mixed));
        assert_eq!(fx.frametimes.len(), 2);
        assert!((fx.frametimes[0] - 32.).abs() < 0.001);
        assert!((fx.frametimes[1] - 80.).abs() < 0.001);
        history.consume(4, &mut fx);
        assert_eq!(history.displayed, Some(CoreRenderer::Gpu));
        assert_eq!(fx.frametimes.len(), 3);
    }

    /// Runs a real game like the window does, without sound and with files of
    /// its own: `PS4_GAME=<folder> cargo test -- --ignored real_game`. `PS4_SCALE`
    /// chooses the resolution, `PS4_SHOT` a file for the last picture, `PS4_PRESS`
    /// the seconds with buttons, and `PS4_HOME` a folder for saves and shaders that
    /// stays for the next run.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs a game and a GPU with DX12 and Vulkan"]
    fn a_real_game_reaches_the_window_at_its_own_pace() {
        use super::super::patch_ui::Switches as _;
        let game = PathBuf::from(std::env::var_os("PS4_GAME").unwrap());
        let seconds = std::env::var("PS4_SECONDS").map_or(30, |s| s.parse().unwrap());
        let kept = std::env::var_os("PS4_HOME").map(PathBuf::from);
        let home = kept.clone().unwrap_or_else(|| std::env::temp_dir().join(format!("aes-ps4-{}", std::process::id())));
        let (device, queue) = super::super::gcn::ui_device();
        let session = Session::start_with(&game, Some(home.clone()), false, Some(device.clone())).unwrap();
        session.set_upscale(std::env::var("PS4_SCALE").map_or(0, |s| s.parse().unwrap()));
        session.set_filter(3);
        let press = std::env::var("PS4_PRESS").map_or(u64::MAX, |s| s.parse().unwrap());
        let refreshes = beat::Refreshes::watch();
        // The 60 FPS patch goes on in the middle of the game.
        let mut sixty = std::env::var("PS4_60").ok().map(|s| s.parse::<u64>().unwrap());
        let (mut last, mut scales) = (None, Vec::new());
        let begin = Instant::now();
        let (mut fx, mut seq, mut seen, mut times) = (CapFx::default(), 0, Vec::new(), Vec::new());
        while begin.elapsed() < Duration::from_secs(seconds) && !session.finished() {
            // Options and Cross in turn, to get through menus.
            let step = begin.elapsed().as_millis() / 100;
            let button = [8, 0, 0, 0x4000, 0, 0][step as usize % 6];
            session.pad(if begin.elapsed().as_secs() < press { button } else { 0 }, [0.; 2], [0.; 2]);
            if sixty.is_some_and(|at| begin.elapsed().as_secs() >= at) {
                sixty = None;
                session.patches().enable(ps4_patches::SIXTY, true);
                println!("60 FPS after {:?}: {:?}", begin.elapsed(), session.patches().get(ps4_patches::SIXTY));
            }
            let slot = session.frames().lock().unwrap();
            let now = slot.seq;
            last = session.take_texture().or(last);
            drop(slot);
            session.frame_stats(now, &mut fx);
            if now != seq {
                if scales.last().is_none_or(|&(_, scale)| scale != session.sizes().now) {
                    scales.push((begin.elapsed().as_secs(), session.sizes().now));
                }
                seq = now;
                seen.push(begin.elapsed().as_secs_f32());
                times.push(Instant::now());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(session.load_error(), None);
        assert!(session.loaded() && !session.finished());
        for (n, part) in seen.chunk_by(|a, b| a.floor() == b.floor()).enumerate() {
            println!("second {n}: {} pictures", part.len());
        }
        for (n, part) in times.chunks(600).enumerate() {
            println!("pictures from {}: refreshes of the display {}", n * 600, refreshes.stays(part));
        }
        let last = last.expect("no picture came without the memory");
        println!("scales {scales:?}, the last picture has {} x {}", last.width(), last.height());
        if let Some(file) = std::env::var_os("PS4_SHOT") {
            let bytes = super::super::gcn::read_texture(&device, &queue, &last);
            image::save_buffer(file, &bytes, last.width(), last.height(), image::ColorType::Rgba8).unwrap();
        }
        println!("renderer {:?}, saves {:?}", session.renderer(), std::fs::read_dir(home.join("saves")).map(|d| d.count()));
        session.stop();
        while !session.finished() {
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(session);
        if kept.is_none() {
            let _ = std::fs::remove_dir_all(home);
        }
    }
}
