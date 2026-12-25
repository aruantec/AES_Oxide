//! Sega Model family adapters for the embedded arcade session.
use super::{Session, b, run_native_panel};
use aruanarcade::NativeBoard;
use aruanmodelx::{
    Board,
    media::Set,
    model1, model2, model3,
    video::{HEIGHT, WIDTH},
};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicU8, AtomicU32, Ordering},
};

fn motorcycle(program: [&str; 2]) -> bool {
    // Socket labels, independent of user-supplied ZIP and folder names.
    program == ["epr-20007.12", "epr-20008.13"]
}

impl Session {
    pub(in crate::emulation) fn try_modelx(path: &Path, mode: u8, scale: u8) -> Option<Result<Self, String>> {
        if !path.extension()?.eq_ignore_ascii_case("zip") {
            return None;
        }
        let mut set = Set::open(path).ok()?;
        let kind = set.board?;
        Some(
            Self::launch_model(path, &mut set, kind, mode, scale)
                .map_err(|e| format!("AruanModelX · {} — {e}", kind.name())),
        )
    }

    fn launch_model(path: &Path, set: &mut Set, kind: Board, mode: u8, scale: u8) -> Result<Self, String> {
        let rev = 0; // The loader orders the parent set first.
        match kind {
            Board::Model1 => {
                let board = First {
                    main: model1::Machine::from_set(set, rev)?,
                    frame: vec![0; WIDTH * HEIGHT],
                };
                Self::model_worker(path, kind, board)
            }
            Board::Model2 => {
                let board = Cabinet::new(set, rev)?;
                let filter = board.filter.clone();
                let bike = board.bike;
                filter.store(mode.min(2), Ordering::Relaxed);
                let mut session = Self::model_worker(path, kind, board)?;
                session.modelx_filter = Some(filter);
                session.motorcycle = bike;
                Ok(session)
            }
            Board::Model3 => {
                // Cheap check now, so a set without a program still fails
                // at launch; the large read happens in the worker.
                if set.programs().get(rev).is_none() {
                    return Err("Missing program revision".into());
                }
                Self::model3_worker(path, rev, scale)
            }
        }
    }

    /// Model 3 sets hold up to ~170 MB of ROMs. Open the game screen at once
    /// and read the set and build the board in the worker, under the
    /// preparation card, instead of before the session exists.
    fn model3_worker(path: &Path, rev: usize, scale: u8) -> Result<Self, String> {
        let kind = Board::Model3;
        let resolution = Arc::new(Resolution {
            request: AtomicU8::new(scale.min(model3::Model3::MAX_SCALE)),
            active: AtomicU8::new(1),
        });
        let waiting = Arc::new(AtomicU32::new(0));
        let (game, res, wait) = (path.to_path_buf(), resolution.clone(), waiting.clone());
        let mut session = Self::start_worker(path, true, move |w| {
            let board = match load_third(&game, rev, res, &w) {
                Ok(Some(board)) => board,
                Ok(None) => return,
                Err(e) => {
                    w.set_preparing(None, PREPARING_THIRD);
                    w.status.lock().unwrap_or_else(|e| e.into_inner()).status =
                        crate::emulation::xenia::Status::Failed(format!("AruanModelX · {} — {e}", kind.name()));
                    return;
                }
            };
            let runner = Boot {
                kind,
                waiting: wait,
                #[cfg(test)]
                probe: checks::Capture::new(&game),
                board,
            };
            let lift = runner.board.lift.clone();
            let panel = move |packet| {
                lift.store(height(packet), Ordering::Relaxed);
                unpack(packet)
            };
            run_native_panel(runner, w, panel, |g| g.board.dimensions())
        })?;
        session.modelx = Some((kind, waiting));
        if model3::Model3::MAX_SCALE > 1 {
            session.model3_scale = Some(resolution);
        }
        Ok(session)
    }

    fn model_worker<B: ModelVideo + Send + 'static>(
        path: &Path,
        kind: Board,
        board: B,
    ) -> Result<Self, String> {
        let waiting = Arc::new(AtomicU32::new(0));
        let runner = Boot {
            kind,
            waiting: waiting.clone(),
            #[cfg(test)]
            probe: checks::Capture::new(path),
            board,
        };
        let mut session =
            Self::start_worker(path, true, move |w| run_native_panel(runner, w, unpack, |g| g.board.dimensions()))?;
        session.modelx = Some((kind, waiting));
        Ok(session)
    }
}

/// Preparation card text while the Model 3 worker reads the set.
pub(in crate::emulation) const PREPARING_ROMS: &str = "Reading the Model 3 ROMs";
/// Preparation card text while the Model 3 board is built.
pub(in crate::emulation) const PREPARING_THIRD: &str = "Building the Model 3 board";

/// Read a Model 3 set and build its board, publishing the stage on the
/// preparation card. `Ok(None)` when the session was closed meanwhile.
fn load_third(path: &Path, rev: usize, resolution: Arc<Resolution>, w: &super::Worker) -> Result<Option<Third>, String> {
    let stopped = || w.stop.load(Ordering::Relaxed);
    w.set_preparing(Some(0.05), PREPARING_ROMS);
    let mut set = Set::open(path)?;
    let roms = model3::roms(&mut set, rev, true)?;
    if stopped() {
        w.set_preparing(None, PREPARING_ROMS);
        return Ok(None);
    }
    w.set_preparing(Some(0.6), PREPARING_THIRD);
    let mut id = crc32fast::Hasher::new();
    for data in roms.program.iter().chain(roms.extra.iter().map(|(_, data)| data)) {
        id.update(&(data.len() as u32).to_le_bytes());
        id.update(data);
    }
    let id = id.finalize();
    w.set_preparing(Some(0.75), PREPARING_THIRD);
    let mut main = model3::Model3::new(roms)?;
    main.set_tracing(false);
    let storage = CabinetStorage::open(&mut main, id);
    w.set_preparing(None, PREPARING_THIRD);
    if stopped() {
        return Ok(None);
    }
    Ok(Some(Third {
        resolution,
        timing: FrameTiming::default(),
        main,
        id,
        storage,
        stereo: Vec::new(),
        lift: Arc::new(AtomicU8::new(128)),
        wheel: Wheel::default(),
    }))
}

/// Surface the current board while reset runs. A uniform raster alone
/// is insufficient evidence that the game has started.
struct Boot<B> {
    kind: Board,
    waiting: Arc<AtomicU32>,
    board: B,
    #[cfg(test)]
    probe: Option<checks::Capture>,
}
trait ModelVideo: NativeBoard {
    fn dimensions(&self) -> (usize, usize) { Self::SIZE }
    fn fault(&self) -> bool { false }
}
impl ModelVideo for First {}
impl ModelVideo for Cabinet {}
impl ModelVideo for Third {
    fn dimensions(&self) -> (usize, usize) {
        let (_, width, height) = self.main.framebuffer();
        (width, height)
    }
    fn fault(&self) -> bool { self.main.expansion_fault() }
}

impl<B: ModelVideo> NativeBoard for Boot<B> {
    const SIZE: (usize, usize) = B::SIZE;
    const AUDIO_HZ: u32 = B::AUDIO_HZ;
    const REFRESH_HZ: f64 = B::REFRESH_HZ;
    fn framebuffer(&self) -> &[u32] {
        self.board.framebuffer()
    }
    fn run_frame(&mut self, bits: u16, axis: u8) -> Result<&[(i16, i16)], String> {
        if self.board.fault() {
            self.waiting.store(super::MODEL3_FAULT, Ordering::Relaxed);
        } else if self.waiting.load(Ordering::Relaxed) != u32::MAX {
            let frame = self.board.framebuffer();
            if frame.iter().any(|&pixel| pixel != frame[0]) {
                self.waiting.store(u32::MAX, Ordering::Relaxed);
            } else {
                self.waiting.try_update(Ordering::Relaxed, Ordering::Relaxed,
                    |v| Some(if v == super::MODEL3_FAULT { 0 } else { v + 1 })).ok();
            }
        }
        #[cfg(test)]
        if let Some(probe) = &mut self.probe {
            probe.video(&self.board);
        }
        #[cfg(test)]
        let (bits, axis) = self.probe.as_ref().and_then(checks::Capture::panel).unwrap_or((bits, axis));
        let samples = self
            .board
            .run_frame(bits, axis)
            .map_err(|e| format!("AruanModelX · {} — {e}", self.kind.name()))?;
        #[cfg(test)]
        if let Some(probe) = &mut self.probe {
            probe.audio(samples);
        }
        Ok(samples)
    }
    fn save_state(&self) -> Vec<u8> {
        self.board.save_state()
    }
    fn load_state(&mut self, b: &[u8]) -> Result<(), String> {
        self.board.load_state(b)
    }
    fn debug_report(&self) -> String {
        self.board.debug_report()
    }
}

fn digital(bits: u16, axis: u8) -> u32 {
    let mut keys = bits;
    if axis < 80 {
        keys |= b::LEFT;
    }
    if axis > 176 {
        keys |= b::RIGHT;
    }
    [
        b::SELECT,
        b::START,
        0,
        0,
        b::UP,
        b::DOWN,
        b::LEFT,
        b::RIGHT,
        b::CROSS,
        b::CIRCLE,
        b::SQUARE,
        b::TRIANGLE,
        b::L1,
        b::R1,
        b::L2,
        b::R2,
    ]
    .iter()
    .enumerate()
    .fold(0, |mask, (n, key)| mask | (u32::from(keys & key != 0) << n))
}

// Reserve Select + shoulder for cabinet service. Keep the individual
// shoulder buttons free, and don't insert a credit with a service chord.
fn model3_digital(bits: u16, axis: u8) -> u32 {
    let panel = bits & (b::L1 | b::R1);
    if bits & b::SELECT == 0 || panel == 0 {
        return digital(bits, axis);
    }
    digital(bits & !(b::SELECT | b::L1 | b::R1), axis)
        | (u32::from(panel & b::L1 != 0) << 2)
        | (u32::from(panel & b::R1 != 0) << 3)
}

struct First {
    main: model1::Machine,
    frame: Vec<u32>,
}
impl NativeBoard for First {
    const SIZE: (usize, usize) = (WIDTH, HEIGHT);
    const AUDIO_HZ: u32 = 48000;
    const REFRESH_HZ: f64 = 60.;
    fn framebuffer(&self) -> &[u32] {
        &self.frame
    }
    fn run_frame(&mut self, bits: u16, axis: u8) -> Result<&[(i16, i16)], String> {
        self.main.set_inputs(digital(bits, axis) as u16, axis);
        self.main.run_frame()?;
        self.main.render_tiles(&mut self.frame)?;
        Ok(&[])
    }
    fn save_state(&self) -> Vec<u8> {
        self.main.save_state().expect("bounded Model 1 state")
    }
    fn load_state(&mut self, b: &[u8]) -> Result<(), String> {
        self.main.load_state(b)?;
        self.main.render_tiles(&mut self.frame)
    }
    fn debug_report(&self) -> String {
        format!("AruanModelX Model 1\n{}", self.main.debug_report())
    }
}
// Persist only the battery-backed devices, independently of savestates.
// Test workers always boot from a clean cabinet and never write user data.
struct CabinetStorage {
    file: std::path::PathBuf,
    original: u32,
}

impl CabinetStorage {
    fn open(main: &mut model3::Model3, id: u32) -> Option<Self> {
        if cfg!(test) {
            return None;
        }
        let file = crate::settings::data_root()?
            .join("Emulators/Arcade/AruanModelX/nvram")
            .join(format!("model3-{id:08x}.bin"));
        match std::fs::read(&file) {
            Ok(data) => {
                let (header, bytes) = data.split_at_checked(12)?;
                if header[..4] != *b"MXB1"
                    || header[4..8] != id.to_le_bytes()
                    || header[8..] != crc32fast::hash(bytes).to_le_bytes()
                {
                    return None;
                }
                main.restore_cabinet_memory(bytes).ok()?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        Some(Self { file, original: crc32fast::hash(&main.cabinet_memory()) })
    }

    fn flush(&self, main: &model3::Model3, id: u32) -> std::io::Result<()> {
        let bytes = main.cabinet_memory();
        let checksum = crc32fast::hash(&bytes);
        if checksum == self.original {
            return Ok(());
        }
        let mut data = b"MXB1".to_vec();
        data.extend(id.to_le_bytes());
        data.extend(checksum.to_le_bytes());
        data.extend(bytes);
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        super::psx::write_atomic(&self.file, &data)
    }
}

// Pinned releases predating live resolution changes expose only native video.
// Rust prefers inherent methods when building against the newer core.
#[allow(dead_code)]
trait NativeOnly {
    const MAX_SCALE: u8 = 1;
    fn set_resolution_scale(&mut self, _: u8) {}
    fn expansion_fault(&self) -> bool { false }
    fn has_wheel(&self) -> bool { false }
}
impl NativeOnly for model3::Model3 {}

pub(in crate::emulation) struct Resolution {
    pub(in crate::emulation) request: AtomicU8,
    pub(in crate::emulation) active: AtomicU8,
}

#[derive(Default)]
struct FrameTiming {
    samples: u32,
    micros: u64,
    cooldown: u32,
}

impl FrameTiming {
    fn next(&mut self, active: u8, request: u8) -> u8 {
        if request != 0 {
            *self = Self::default();
            return request;
        }
        // Leave time for the host to upload and present. React quickly to
        // overload, but require sustained headroom after a downshift.
        self.cooldown = self.cooldown.saturating_sub(1);
        let next = if self.samples >= 12 && self.micros > 15_000 * u64::from(self.samples) {
            self.cooldown = 240;
            active.saturating_sub(1).max(1)
        } else if self.samples >= 120 {
            if self.cooldown == 0 && self.micros < 9_000 * u64::from(self.samples) {
                (active + 1).min(model3::Model3::MAX_SCALE)
            } else {
                active
            }
        } else {
            return active;
        };
        self.samples = 0;
        self.micros = 0;
        next
    }
}

/// The steering wheel of the driving cabinets. A real one stays where the
/// driver leaves it, and the course and car menus read its position. A stick
/// springs back to the center, which took the selection with it. In menus the
/// stick therefore turns the wheel; in a race it is the wheel.
struct Wheel {
    at: f32,
    /// Frames the pedals have been held for, or left alone.
    held: u16,
    idle: u16,
    racing: bool,
}
impl Default for Wheel {
    fn default() -> Self {
        Self { at: 0., held: 0, idle: 0, racing: false }
    }
}
impl Wheel {
    /// From one end to the other in a second and a half; faster, and a tap
    /// jumps over a course.
    const TURN: f32 = 1. / 45.;
    fn step(&mut self, axis: u8, pedals: bool) -> u8 {
        if pedals {
            (self.held, self.idle) = (self.held.saturating_add(1), 0);
        } else {
            (self.held, self.idle) = (0, self.idle.saturating_add(1));
        }
        // Choosing takes a tap on the pedal, driving a steady foot.
        if self.held >= 45 {
            self.racing = true;
        } else if self.idle >= 180 {
            self.racing = false;
        }
        let stick = f32::from(axis) - 128.;
        self.at = if self.racing {
            // Reach the stick within a few frames when the race begins.
            stick.clamp(self.at - 24., self.at + 24.)
        } else {
            (self.at + stick * Self::TURN).clamp(-115., 115.)
        };
        (self.at + 128.).round() as u8
    }
}

struct Third {
    resolution: Arc<Resolution>,
    timing: FrameTiming,
    main: model3::Model3,
    id: u32,
    storage: Option<CabinetStorage>,
    stereo: Vec<(i16, i16)>,
    /// Vertical travel of the stick, for the Star Wars Trilogy lever.
    lift: Arc<AtomicU8>,
    wheel: Wheel,
}
impl Drop for Third {
    fn drop(&mut self) {
        if !std::thread::panicking()
            && let Some(s) = &self.storage
            && let Err(e) = s.flush(&self.main, self.id)
        {
            eprintln!("Failed to save Model 3 cabinet settings: {e}");
        }
    }
}
impl NativeBoard for Third {
    const SIZE: (usize, usize) = (WIDTH, HEIGHT);
    const AUDIO_HZ: u32 = 48000;
    const REFRESH_HZ: f64 = 60.;
    fn framebuffer(&self) -> &[u32] {
        self.main.framebuffer().0
    }
    fn run_frame(&mut self, bits: u16, axis: u8) -> Result<&[(i16, i16)], String> {
        let request = self.resolution.request.load(Ordering::Relaxed);
        let active = self.resolution.active.load(Ordering::Relaxed);
        let scale = self.timing.next(active, request);
        if scale != active {
            self.main.set_resolution_scale(scale);
            self.resolution.active.store(scale, Ordering::Relaxed);
        }
        let start = std::time::Instant::now();
        let wheel = if self.main.has_wheel() { self.wheel.step(axis, bits & (b::L2 | b::R2) != 0) } else { axis };
        self.main.set_inputs(
            0,
            model3::Inputs {
                digital: model3_digital(bits, axis),
                analog: [
                    wheel,
                    self.lift.load(Ordering::Relaxed),
                    128,
                    128,
                    255 * u8::from(bits & b::L2 != 0),
                    255 * u8::from(bits & b::R2 != 0),
                    128,
                    128,
                ],
            },
        );
        self.main.run_frame()?;
        self.timing.samples += 1;
        self.timing.micros += start.elapsed().as_micros() as u64;
        self.stereo.clear();
        self.stereo
            .extend(self.main.take_audio().chunks_exact(2).map(|p| (p[0], p[1])));
        Ok(&self.stereo)
    }
    fn save_state(&self) -> Vec<u8> {
        let data = self.main.save_state();
        let mut bytes = Vec::with_capacity(data.len() + 12);
        bytes.extend(b"AMX3");
        bytes.extend(self.id.to_le_bytes());
        bytes.extend(crc32fast::hash(&data).to_le_bytes());
        bytes.extend(data);
        bytes
    }
    fn load_state(&mut self, b: &[u8]) -> Result<(), String> {
        if b.len() < 12
            || &b[..4] != b"AMX3"
            || b[4..8] != self.id.to_le_bytes()
            || b[8..12] != crc32fast::hash(&b[12..]).to_le_bytes()
        {
            return Err("Invalid Model 3 state or different media".into());
        }
        self.main.load_state(&b[12..])
    }
    fn debug_report(&self) -> String {
        format!("AruanModelX Model 3\n{}", self.main.debug_report())
    }
}

// One atomic update per sample. Zero packet also means released and centred.
pub(super) fn packet(bits: u16, [x, y]: [f32; 2]) -> u32 {
    let travel = |low: u16, high: u16, stick: f32| {
        // The stick also sets the vertical switches. Its own travel is finer.
        let stick = if stick.is_finite() { stick.signum() * ((stick.abs() - 0.12) / 0.88).clamp(0., 1.) } else { 0. };
        let pressed = f32::from(u8::from(bits & high != 0)) - f32::from(u8::from(bits & low != 0));
        let at = if stick == 0. || bits & (b::LEFT | b::RIGHT) & (low | high) != 0 { pressed } else { stick };
        u32::from((at * 115.).round() as i8 as u8)
    };
    // Up is positive on the stick and the low end of the cabinet's scale.
    let up = travel(b::DOWN, b::UP, y) as u8 as i8;
    u32::from(bits) | travel(b::LEFT, b::RIGHT, x) << 16 | u32::from(-up as u8) << 24
}
/// The vertical travel in a packet: 128 at rest, less is up.
fn height(packet: u32) -> u8 {
    ((packet >> 24) as u8).wrapping_add(128)
}
fn unpack(packet: u32) -> (u16, u8) {
    (packet as u16, ((packet >> 16) as u8).wrapping_add(128))
}
/// The motorcycle cabinet's steering ADC reads the other way round: a
/// right lean is a LOWER value (owner report: right on the stick or arrows
/// steered left), so the input axis (right = above 128) is mirrored.
fn steering_adc(axis: u8) -> u8 {
    (256 - axis as u16).min(255) as u8
}
fn controls(steer: &mut u8, bits: u16, axis: u8) -> ([u8; 3], [u8; 4]) {
    let held = |mask| u8::from(bits & mask != 0);
    let target = steering_adc(axis);
    // One steering step per emulated tick, independent of UI refresh.
    *steer = target.clamp(steer.saturating_sub(8), steer.saturating_add(8));
    let gas = held(b::UP | b::CROSS | b::R2) * 255;
    let brake = held(b::DOWN | b::SQUARE | b::L2) * 255;
    let system = held(b::SELECT) | (held(b::START) << 4);
    let attacks = (held(b::TRIANGLE) << 4) | (held(b::CIRCLE) << 5);
    ([gas, brake, *steer], [0, system, attacks, 0])
}

struct Cabinet {
    filter: Arc<AtomicU8>,
    main: model2::Machine,
    sound: Option<model2::Sound>,
    bike: bool,
    frame: Vec<u32>,
    pcm: Vec<i16>,
    stereo: Vec<(i16, i16)>,
}

impl Cabinet {
    fn render(&mut self) -> Result<(), String> {
        use model2::TextureFilter;
        let mode = match self.filter.load(Ordering::Relaxed) {
            0 => TextureFilter::Nearest,
            1 => TextureFilter::Bilinear,
            _ => TextureFilter::Bilinear4x,
        };
        self.main.mem.render_frame_filtered(&mut self.frame, mode)
    }
    fn new(set: &mut Set, rev: usize) -> Result<Self, String> {
        let main = model2::Machine::from_set(set, rev)?;
        let sound = model2::sound_board(set, rev)?;
        let bike = matches!(set.programs()[rev].as_slice(),[lo,hi] if motorcycle([&set.chips[*lo].name,&set.chips[*hi].name]));
        Ok(Self {
            filter: Arc::new(AtomicU8::new(2)),
            main,
            bike,
            sound,
            frame: vec![0; WIDTH * HEIGHT],
            pcm: Vec::with_capacity(1600),
            stereo: Vec::with_capacity(800),
        })
    }
}
impl NativeBoard for Cabinet {
    const SIZE: (usize, usize) = (WIDTH, HEIGHT);
    const AUDIO_HZ: u32 = 48000;
    const REFRESH_HZ: f64 = 60.;
    fn framebuffer(&self) -> &[u32] {
        &self.frame
    }
    fn run_frame(&mut self, bits: u16, axis: u8) -> Result<&[(i16, i16)], String> {
        let mem = &mut self.main.mem;
        let (analog, switches) = controls(&mut mem.analog[2], bits, axis);
        mem.analog[..3].copy_from_slice(&analog);
        mem.switches = switches;
        if !self.bike {
            let keys = digital(bits, axis);
            mem.switches[2] = (keys >> 4) as u8;
            mem.switches[3] = (keys >> 12) as u8;
        }
        self.main.run_frame()?;
        self.pcm.clear();
        if let Some(sound) = &mut self.sound {
            self.main.mem.run_audio(sound, &mut self.pcm)?;
        } else {
            self.main.mem.drain_sound().for_each(drop);
        }
        self.render()?;
        self.stereo.clear();
        self.stereo
            .extend(self.pcm.chunks_exact(2).map(|p| (p[0], p[1])));
        Ok(&self.stereo)
    }
    fn save_state(&self) -> Vec<u8> {
        // Both components have their own media and version checks.
        let main = self
            .main
            .save_state()
            .expect("bounded Model 2 machine state");
        let Some(sound) = &self.sound else {
            return main;
        };
        let audio = sound.save_state();
        let mut blob = Vec::with_capacity(8 + main.len() + audio.len());
        blob.extend_from_slice(b"AMX1");
        blob.extend_from_slice(&(main.len() as u32).to_le_bytes());
        blob.extend(main);
        blob.extend(audio);
        blob
    }
    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        let Some(board) = &mut self.sound else {
            self.main.load_state(bytes)?;
            return self.render();
        };
        let (main, sound) = parts(bytes)?;
        let backup = board.save_state();
        board.load_state(sound)?;
        if let Err(e) = self.main.load_state(main) {
            board.load_state(&backup)?;
            return Err(e);
        }
        self.render()
    }
    fn debug_report(&self) -> String {
        format!(
            "AruanModelX Model 2\nframe={} adc={:?} switches={:?} math={:?}\nSCSP {}\n",
            self.main.frames,
            self.main.mem.analog,
            self.main.mem.switches,
            self.main.mem.math_stats(),
            self.sound
                .as_ref()
                .map(|board| board.report())
                .unwrap_or_else(|| "unavailable".into())
        )
    }
}
fn parts(bytes: &[u8]) -> Result<(&[u8], &[u8]), String> {
    let bytes = bytes
        .strip_prefix(b"AMX1")
        .ok_or("Expected AruanModelX state")?;
    let (size, body) = bytes
        .split_at_checked(4)
        .ok_or("Truncated AruanModelX state")?;
    let n = u32::from_le_bytes(size.try_into().unwrap()) as usize;
    if n == 0 || n >= body.len() {
        return Err("Invalid AruanModelX board sizes".into());
    }
    Ok(body.split_at(n))
}
#[cfg(test)]
mod checks;
#[cfg(test)]
mod tests {
    #[test]
    fn auto_resolution_backs_off_and_respects_fixed_selection() {
        let mut t = super::FrameTiming { samples: 12, micros: 240_000, cooldown: 0 };
        assert_eq!(t.next(3, 0), 2);
        t.samples = 120;
        t.micros = 600_000;
        assert_eq!(t.next(2, 0), 2);
        assert_eq!(t.next(2, 4), 4);
        assert_eq!(t.cooldown, 0);
    }

    use super::*;
    #[test]
    #[ignore = "requires MODELX_ROM and MODELX_DUMP from an embedded F9 capture"]
    fn motorcycle_restore_audio_and_controls() {
        let path = std::path::PathBuf::from(std::env::var_os("MODELX_ROM").unwrap());
        let dir = std::path::PathBuf::from(std::env::var_os("MODELX_DUMP").unwrap());
        let mut set = Set::open(&path).unwrap();
        let mut board = Cabinet::new(&mut set, 0).unwrap();
        let state = std::fs::read(dir.join("core.state")).unwrap();
        board.load_state(&state).unwrap();
        let enhanced = board.frame.clone();
        board.filter.store(0, Ordering::Relaxed);
        board.render().unwrap();
        assert!(board.frame != enhanced);
        board.filter.store(2, Ordering::Relaxed);
        board.render().unwrap();
        assert!(board.frame == enhanced);
        let replay = |board: &mut Cabinet| {
            let mut pcm = Vec::new();
            for frame in 0..180 {
                let (bits, axis) = unpack(packet(
                    b::R2
                        | match frame {
                            25..=30 => b::TRIANGLE,
                            60..=65 => b::CIRCLE,
                            _ => 0,
                        },
                    [if frame < 60 { -0.33 } else { 0.5 }, 0.],
                ));
                let block = board.run_frame(bits, axis).unwrap();
                assert_eq!(block.len(), 800);
                pcm.extend_from_slice(block);
                if frame == 25 {
                    assert_eq!(board.main.mem.switches[2], 16);
                }
                if frame == 60 {
                    assert_eq!(board.main.mem.switches[2], 32);
                }
                if frame == 59 {
                    // Steering left (-0.33): the ADC reads above centre.
                    assert!(board.main.mem.analog[2] > 128);
                }
            }
            assert!(board.main.mem.analog[2] < 128);
            assert_eq!(board.main.mem.analog[0], 255);
            pcm
        };
        let pcm = replay(&mut board);
        let pixels = board.frame.clone();
        let l = pcm.iter().map(|p| p.0.unsigned_abs()).max().unwrap();
        let r = pcm.iter().map(|p| p.1.unsigned_abs()).max().unwrap();
        println!(
            "Stereo peak {l} {r}, frames {}. {}",
            pcm.len(),
            board.debug_report()
        );
        assert!(l > 0 && r > 0);
        std::fs::write(
            "target/modelx-test.pcm",
            pcm.iter()
                .flat_map(|(l, r)| [l.to_le_bytes(), r.to_le_bytes()].concat())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        board.load_state(&state).unwrap();
        assert!(pcm == replay(&mut board));
        assert!(pixels == board.frame);
    }
    #[test]
    #[ignore = "requires the local Model 1, 2 and 3 ZIP collection"]
    fn all_model_folders_route_through_aes() {
        let root = std::path::PathBuf::from(std::env::var_os("MODELX_ROOT").unwrap());
        for (dir, board) in [
            ("Model1", Board::Model1),
            ("Model2", Board::Model2),
            ("Model3", Board::Model3),
        ] {
            let mut count = 0;
            for entry in std::fs::read_dir(root.join(dir)).unwrap().flatten() {
                let p = entry.path();
                if !p
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
                {
                    continue;
                }
                let session = Session::try_modelx(&p, 1, 1)
                    .unwrap_or_else(|| panic!("Unhandled {}", p.display()))
                    .unwrap();
                assert_eq!(session.modelx.as_ref().unwrap().0, board);
                session.set_turbo(true);
                let start = std::time::Instant::now();
                loop {
                    if session.frames().lock().unwrap().seq >= 2 {
                        break;
                    }
                    if let crate::emulation::xenia::Status::Failed(e) = session.status() {
                        panic!("{} {e}", p.display());
                    }
                    assert!(start.elapsed().as_secs() < 15);
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                session.stop();
                println!("{dir} {:?} reset", p.file_name().unwrap());
                count += 1;
            }
            assert!(count > 0);
        }
    }
    #[test]
    #[ignore = "requires the local Model 3 ZIP collection"]
    fn model3_opens_the_game_screen_before_reading_the_set() {
        let root = std::path::PathBuf::from(std::env::var_os("MODELX_ROOT").unwrap()).join("Model3");
        let p = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")))
            .unwrap();
        let start = std::time::Instant::now();
        let session = Session::try_modelx(&p, 1, 1).unwrap().unwrap();
        // The session (and so the game screen) exists before the ROMs are read.
        let returned = start.elapsed();
        let mut labels = Vec::new();
        loop {
            if session.preparing().is_some() && labels.last() != Some(&session.preparing_label()) {
                labels.push(session.preparing_label());
            }
            if session.frames().lock().unwrap().seq >= 1 {
                break;
            }
            if let crate::emulation::xenia::Status::Failed(e) = session.status() {
                panic!("{} {e}", p.display());
            }
            assert!(start.elapsed().as_secs() < 30);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let first_frame = start.elapsed();
        session.stop();
        println!("{:?}: session after {returned:?}, first frame after {first_frame:?}, card {labels:?}", p.file_name().unwrap());
        assert!(returned < first_frame / 2, "launch waited for the set: {returned:?} of {first_frame:?}");
        assert_eq!(labels.first(), Some(&PREPARING_ROMS), "no preparation card while reading");
        assert!(session.preparing().is_none());
    }
    #[test]
    fn only_verified_program_pair_selects_motorcycle_wiring() {
        assert!(motorcycle(["epr-20007.12", "epr-20008.13"]));
        assert!(!motorcycle(["epr-10001.12", "epr-10002.13"]));
        assert!(parts(b"AMX1\xff\xff\xff\xff").is_err());
        assert!(parts(b"AMX1\x00\x00\x00\x00extra").is_err());
    }
    #[test]
    fn motorcycle_steering_stays_analog_and_releases_to_center() {
        assert_eq!(unpack(0), (0, 128));
        assert_eq!(unpack(packet(0, [0.11, 0.])), (0, 128));
        assert_eq!(unpack(packet(0, [f32::NAN; 2])), (0, 128));
        let half = unpack(packet(0, [0.5, 0.])).1;
        assert!(half > 128 && half < unpack(packet(0, [1., 0.])).1);
        assert!(unpack(packet(b::LEFT, [1., 0.])).1 < 128);
        let mut steer = 128;
        for _ in 0..16 {
            controls(&mut steer, 0, half);
        }
        assert_eq!(steer, steering_adc(half));
        for _ in 0..16 {
            controls(&mut steer, 0, 128);
        }
        assert_eq!(steer, 128);
    }
    #[test]
    fn motorcycle_right_lowers_the_steering_adc() {
        // Owner report: left and right were swapped in Motor Raid.
        for (bits, x) in [(b::RIGHT, 0.), (0, 1.)] {
            let (bits, axis) = unpack(packet(bits, [x, 0.]));
            let mut steer = 128;
            for _ in 0..32 {
                controls(&mut steer, bits, axis);
            }
            assert!(steer < 128, "right steers below centre, got {steer}");
        }
        let (bits, axis) = unpack(packet(b::LEFT, [0.; 2]));
        let mut steer = 128;
        for _ in 0..32 {
            controls(&mut steer, bits, axis);
        }
        assert!(steer > 128);
        assert_eq!(steering_adc(128), 128);
    }
    #[test]
    fn model3_service_chords_do_not_insert_coins_or_trigger_on_a_shoulder_alone() {
        for (buttons, expected) in [(b::L1, 4), (b::R1, 8), (b::L1 | b::R1, 12)] {
            assert_eq!(model3_digital(buttons, 128) & 15, 0);
            assert_eq!(model3_digital(b::SELECT | buttons, 128), expected);
            assert_eq!(model3_digital(b::SELECT | buttons | b::START, 128), expected | 2);
        }
        assert_eq!(model3_digital(b::SELECT, 128), 1);
        assert_eq!(model3_digital(b::START, 128), 2);
    }
    #[test]
    fn the_wheel_stays_put_in_menus_and_follows_the_stick_in_a_race() {
        let mut wheel = Wheel::default();
        let run = |w: &mut Wheel, axis, pedals, frames| (0..frames).map(|_| w.step(axis, pedals)).last().unwrap();
        let right = run(&mut wheel, 243, false, 10);
        assert!((145..=165).contains(&right), "{right}");
        assert_eq!(run(&mut wheel, 128, false, 120), right, "released");
        assert_eq!(run(&mut wheel, 128, true, 12), right, "the tap that chooses");
        assert_eq!(run(&mut wheel, 128, false, 60), right);
        assert_eq!(run(&mut wheel, 243, false, 60), 243, "end of travel");
        assert_eq!(run(&mut wheel, 13, false, 100), 13);
        // Driving: centered with the stick, and at once everywhere.
        assert_eq!(run(&mut wheel, 128, true, 60), 128);
        assert_eq!(run(&mut wheel, 243, true, 6), 243);
        assert_eq!(run(&mut wheel, 128, false, 60), 128, "coasting into a bend");
        assert_eq!(run(&mut wheel, 128, false, 180), 128);
        assert!(run(&mut wheel, 13, false, 2) > 110, "a menu again");
    }
    #[test]
    fn the_lever_moves_up_and_down_with_the_stick_and_the_pad() {
        assert_eq!((height(0), height(packet(0, [1., 0.1]))), (128, 128));
        let (full, half) = (height(packet(0, [0., 1.])), height(packet(0, [0., 0.5])));
        assert!(full < 20 && half > full && half < 128, "{full} {half}");
        assert!(height(packet(0, [0., -1.])) > 235);
        // The switch that the stick itself closes leaves its travel alone.
        assert_eq!(height(packet(b::UP, [0., 0.5])), half);
        assert_eq!(height(packet(b::UP, [0.; 2])), full);
        assert_eq!(unpack(packet(b::DOWN, [0., -1.])), (b::DOWN, 128));
    }
    #[test]
    fn motorcycle_buttons_reach_correct_lanes() {
        for gas in [b::CROSS, b::UP, b::R2] {
            let (bits, x) = unpack(packet(gas | b::SELECT | b::TRIANGLE, [0.; 2]));
            assert_eq!(controls(&mut 128, bits, x), ([255, 0, 128], [0, 1, 16, 0]));
        }
        assert_eq!(
            controls(&mut 128, b::START | b::CIRCLE | b::L2, 128),
            ([0, 255, 128], [0, 16, 32, 0])
        );
    }
}
