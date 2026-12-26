//! Local, opt-in AruanPS4 diagnostic session. No external process or firmware path.
use super::{CapFx, CoreRenderer, fx_stats_tick_at, psx, wgc, xenia};
use aruanps4::{Event, PlaybackClock, Ps4};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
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
}
pub struct Session {
    pub game: PathBuf,
    pub gamepad: psx::Gamepad,
    shared: Arc<Shared>,
    worker: std::thread::JoinHandle<()>,
}
impl Session {
    pub fn start(game: &Path) -> Result<Self, String> {
        let shared = Arc::new(Shared::default());
        shared.input.store(0x80808080_00000000, Relaxed);
        let state = shared.clone();
        let path = game.to_owned();
        let worker = std::thread::Builder::new()
            .name("aes-ps4".into())
            .stack_size(16 << 20)
            .spawn(move || {
                if let Err(e) = run(&path, &state) {
                    *state.error.lock().unwrap() = Some(format!("AruanPS4 · {e}"));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            game: game.to_owned(),
            gamepad: psx::Gamepad::new(),
            worker,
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

fn run(path: &Path, state: &Shared) -> Result<(), String> {
    let mut guest = Ps4::open(path)?;
    xenia::session_log(&format!("AruanPS4 {}", guest.info()));
    let queue = psx::AudioQueue::default();
    let mut stream = None;
    let mut stream_rate = None;
    let mut clock = PlaybackClock::default();
    let mut scratch = Vec::new();
    let mut previous = guest.renderer_counts();
    let mut resumed = false;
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
        let event = guest.run(125_000);
        state.steps.store(guest.steps(), Relaxed);
        let samples = guest.take_audio();
        if !samples.is_empty() {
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
                let (rgba, w, h) = guest
                    .framebuffer()
                    .ok_or("missing submitted PS4 framebuffer")?;
                scratch.clear();
                scratch.extend_from_slice(rgba);
                let counts = guest.renderer_counts();
                let renderer = renderer_for_frame(previous, counts, guest.gpu_scanout());
                previous = counts;
                // Prepare the image before its deadline. Record the timestamp
                // and renderer under the same lock as the published sequence.
                PlaybackClock::wait_until(target, interrupted);
                let mut slot = state.frames.lock().unwrap_or_else(|p| p.into_inner());
                slot.w = w as usize;
                slot.h = h as usize;
                slot.aspect = w as f32 / h as f32;
                slot.direct = None;
                std::mem::swap(&mut slot.rgba, &mut scratch);
                slot.seq += 1;
                let mut history = state.publications.lock().unwrap();
                if std::mem::take(&mut resumed) {
                    history.reset_at = Some(slot.seq);
                }
                history.record(slot.seq, Instant::now(), renderer);
                state.visible.store(true, Relaxed);
            }
            Event::Exit(code) => {
                if code != 0 || !state.visible.load(Relaxed) {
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
}
