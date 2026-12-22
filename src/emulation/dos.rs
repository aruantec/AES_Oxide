//! Embedded AruanBox. Guest input, presentation, quick slots and diagnostics.
use super::{
    psx::{self, StateReq},
    wgc, xenia,
};
use aruanbox::Machine;
use aruanpsx::buttons as b;
use eframe::egui;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};
// US DOS scan rows. The BIOS character and raw scan code are both used by games.
fn dos_character(byte: u8, shift: bool, ctrl: bool) -> u8 {
    if ctrl && byte.is_ascii_alphabetic() {
        return byte & 31;
    }
    if !shift { return byte; }
    let plain = b"1234567890-=[];'\x60\\,./";
    let shifted = b"!@#$%^&*()_+{}:\x22~|<>?";
    plain.iter().position(|&b| b == byte)
        .map_or_else(|| byte.to_ascii_uppercase(), |i| shifted[i])
}

fn startup_error(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if lower.contains("dpmi") || lower.contains("dos4g") || lower.contains("protected mode") {
        return "DOS extender or protected mode required. AruanBox supports real mode only.".into();
    }
    let last = text.lines().rev().map(str::trim).find(|line| !line.is_empty()).unwrap_or("");
    format!("Program exited during startup · {}", last.chars().take(100).collect::<String>())
}

#[derive(Default)]
struct Shared {
    frames: Arc<Mutex<wgc::FrameSlot>>,
    gpu: Arc<wgc::GpuState>,
    render: Arc<wgc::RenderShared>,
    stop: AtomicBool,
    paused: AtomicBool,
    dump: AtomicBool,
    reset: AtomicBool,
    mouse: Mutex<Option<(f32, f32, u8)>>,
    keys: Mutex<Vec<(u8, u8, bool)>>,
    req: Mutex<Option<StateReq>>,
    msg: Mutex<Option<String>>,
}
pub struct Session {
    pub game: PathBuf,
    pub gamepad: psx::Gamepad,
    shared: Arc<Shared>,
    slot: AtomicU8,
    worker: thread::JoinHandle<()>,
    held: [bool; 128],
}
impl Session {
    pub fn start(game: &Path) -> Result<Self, String> {
        let machine = Machine::load(game).map_err(|e| format!("AruanBox: {e}"))?;
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        let g = game.to_owned();
        let worker = thread::Builder::new()
            .name("aes-dos".into())
            .spawn(move || run(machine, g, s))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            game: game.to_owned(),
            gamepad: psx::Gamepad::new(),
            shared,
            slot: AtomicU8::new(1),
            worker,
            held: [false; 128],
        })
    }
    pub fn status(&self) -> xenia::Status {
        if self.finished() {
            xenia::Status::Exited
        } else {
            xenia::Status::Capturing
        }
    }
    pub fn finished(&self) -> bool {
        self.worker.is_finished()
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
    pub fn stop(&self) {
        self.shared.stop.store(true, Relaxed)
    }
    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Relaxed)
    }
    pub fn set_paused(&self, on: bool) -> bool {
        self.shared.paused.store(on, Relaxed);
        true
    }
    pub fn quick_slot(&self) -> u8 {
        self.slot.load(Relaxed)
    }
    pub fn set_quick_slot(&self, n: u8) {
        self.slot.store(n.clamp(1, psx::STATE_SLOTS), Relaxed)
    }
    pub fn state_age(&self, n: u8) -> Option<Duration> {
        std::fs::metadata(psx::state_path(&self.game, n))
            .ok()?
            .modified()
            .ok()?
            .elapsed()
            .ok()
    }
    pub fn request_state(&self, req: StateReq) {
        *self.shared.req.lock().unwrap() = Some(req)
    }
    pub fn take_state_msg(&self) -> Option<String> {
        self.shared.msg.lock().unwrap().take()
    }
    pub fn input(
        &mut self,
        ui: &egui::Ui,
        active: bool,
        picture: Option<(egui::Rect, egui::Rect)>,
        note: &mut Option<(String, std::time::Instant)>,
    ) {
        use egui::Key::*;
        if let Some(msg) = self.gamepad.pump() {
            *note = Some((msg, std::time::Instant::now()))
        }
        let mut next = [None; 128];
        *self.shared.mouse.lock().unwrap() = ui.input(|i| {
            let (dest, uv) = picture.filter(|_| active)?;
            let pos = i.pointer.hover_pos().filter(|p| dest.contains(*p))?;
            let relative = (pos - dest.min) / dest.size();
            let point = uv.min + relative * uv.size();
            Some((
                point.x,
                point.y,
                i.pointer.primary_down() as u8 | ((i.pointer.secondary_down() as u8) << 1),
            ))
        });
        if active {
            super::state_keys(ui, self, note);
            let bits = self.gamepad.digital();
            ui.input(|i| {
                if i.key_pressed(F9) {
                    self.shared.dump.store(true, Relaxed)
                }
                if i.modifiers.command && i.key_pressed(R) {
                    self.shared.reset.store(true, Relaxed)
                }
                for (base, keys, chars) in [
                    (
                        2,
                        &[
                            Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8, Num9, Num0, Minus,
                            Equals,
                        ][..],
                        "1234567890-=",
                    ),
                    (16, &[Q, W, E, R, T, Y, U, I, O, P, OpenBracket, CloseBracket][..], "qwertyuiop[]"),
                    (30, &[A, S, D, F, G, H, J, K, L, Semicolon, Quote, Backtick][..], "asdfghjkl;'\x60"),
                    (43, &[Backslash][..], "\\"),
                    (
                        44,
                        &[Z, X, C, V, B, N, M, Comma, Period, Slash][..],
                        "zxcvbnm,./",
                    ),
                ] {
                    for (j, (&k, c)) in keys.iter().zip(chars.bytes()).enumerate() {
                        if i.key_down(k) || i.key_pressed(k) {
                            if k != R || !i.modifiers.command {
                                next[base + j] = Some(dos_character(c, i.modifiers.shift, i.modifiers.ctrl));
                            }
                        }
                    }
                }
                if i.key_down(Plus) || i.key_pressed(Plus) { next[13] = Some(b'+'); }
                if i.key_down(Colon) || i.key_pressed(Colon) { next[39] = Some(b':'); }
                for (key, scan, c, pad) in [
                    (ArrowUp, 72, 0, b::UP),
                    (ArrowDown, 80, 0, b::DOWN),
                    (ArrowLeft, 75, 0, b::LEFT),
                    (ArrowRight, 77, 0, b::RIGHT),
                    (Enter, 28, 13, b::START),
                    (Space, 57, 32, b::CROSS),
                    (Backspace, 14, 8, 0),
                    (Tab, 15, 9, 0),
                    (Escape, 1, 27, b::SELECT),
                    (Home, 71, 0, 0),
                    (End, 79, 0, 0),
                    (PageUp, 73, 0, 0),
                    (PageDown, 81, 0, 0),
                    (Insert, 82, 0, 0),
                    (Delete, 83, 0, 0),
                    (F1, 59, 0, 0),
                    (F2, 60, 0, 0),
                    (F3, 61, 0, 0),
                    (F4, 62, 0, 0),
                    (F8, 66, 0, 0),
                    (F10, 68, 0, 0),
                    (F11, 87, 0, 0),
                    (F12, 88, 0, 0),
                ] {
                    if i.key_down(key) || i.key_pressed(key) || bits & pad != 0 {
                        next[scan] = Some(c)
                    }
                }
                if i.modifiers.ctrl || bits & b::CIRCLE != 0 {
                    next[29] = Some(0)
                }
                if i.modifiers.alt || bits & b::SQUARE != 0 {
                    next[56] = Some(0)
                }
                if i.modifiers.shift || bits & b::TRIANGLE != 0 {
                    next[42] = Some(0)
                }
            });
            super::consume_pad_keys(ui);
        }
        let mut keys = self.shared.keys.lock().unwrap();
        for (j, v) in next.iter().enumerate() {
            if self.held[j] != v.is_some() {
                self.held[j] = v.is_some();
                if keys.len() < 256 {
                    keys.push((j as u8, v.unwrap_or(0), v.is_some()))
                }
            }
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop()
    }
}
fn dump(m: &Machine, game: &Path) -> std::io::Result<PathBuf> {
    let dir = std::env::temp_dir().join("aes_dos_dumps").join(format!(
        "{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    ));
    std::fs::create_dir_all(&dir)?;
    let mut px = vec![];
    m.render(&mut px);
    let (w, h) = m.dimensions();
    std::fs::write(
        dir.join("frame.png"),
        psx::encode_png(&px, w, h).ok_or_else(|| std::io::Error::other("PNG encode"))?,
    )?;
    std::fs::write(dir.join("core.state"), m.save_state())?;
    std::fs::write(
        dir.join("report.txt"),
        format!("{}\n{}", game.display(), m.debug_report()),
    )?;
    Ok(dir)
}
fn enqueue_audio(audio: &psx::AudioQueue, samples: &[i16]) {
    let mut q = audio.lock().unwrap();
    q.extend(samples.chunks_exact(2).map(|p| (p[0], p[1])));
    while q.len() > 7200 {
        q.pop_front();
    }
}

fn run(mut m: Machine, game: PathBuf, s: Arc<Shared>) {
    let audio: psx::AudioQueue = Default::default();
    // Buffer three real DOS frames and taper underruns on slow hosts.
    let stream = psx::start_buffered_audio(audio.clone(), 48000.0, 2400);
    let mut saves = psx::StateWriter::default();
    let mut pacer = psx::Pacer::new();
    let (mut px, mut scratch, mut samples) = (vec![], vec![], vec![]);
    let notify = |msg: String| *s.msg.lock().unwrap() = Some(msg);
    if stream.is_none() {
        notify("AruanBox: no audio output device available".into());
    }
    let mut refresh = true;
    while !s.stop.load(Relaxed) {
        if let Some(req) = saves.take(&s.req, &s.msg) {
            match req {
                StateReq::Save(n) => {
                    m.render(&mut px);
                    let (w, h) = m.dimensions();
                    let state = m.save_state();
                    let frame = px.clone();
                    if let Err(e) = saves.save(&game, n, move || (frame, w, h, state)) {
                        notify(e)
                    }
                }
                StateReq::Load(n) if psx::quick_missing(&game, n) => {
                    notify(psx::state_empty(n))
                }
                StateReq::Load(n) => match std::fs::read(psx::state_path(&game, n))
                    .map_err(|e| e.to_string())
                    .and_then(|v| m.load_state(psx::unpack_state(&v).1))
                {
                    Ok(()) => {
                        refresh = true;
                        audio.lock().unwrap().clear();
                        pacer.restart();
                        notify(super::psx::state_loaded(n))
                    }
                    Err(e) => notify(format!("Load state failed: {e}")),
                },
            }
        }
        if s.dump.swap(false, Relaxed) {
            notify(match dump(&m, &game) {
                Ok(p) => format!("Debug dump saved to {}", p.display()),
                Err(e) => format!("Dump failed: {e}"),
            })
        }
        if s.reset.swap(false, Relaxed) {
            match Machine::load(&game) {
                Ok(next) => {
                    m = next;
                    refresh = true;
                    pacer.restart();
                    audio.lock().unwrap().clear()
                }
                Err(e) => notify(e),
            }
        }
        let paused = s.paused.load(Relaxed) || m.fault.is_some();
        if !paused {
            for (scan, c, on) in s.keys.lock().unwrap().drain(..) {
                m.key(scan, c, on)
            }
            if let Some((x, y, buttons)) = *s.mouse.lock().unwrap() {
                m.pointer(x, y, buttons)
            } else {
                m.release_pointer()
            }
            m.run_frame(&mut samples);
            if let Some(e) = &m.fault {
                notify(format!("AruanBox: {e} · F9 to dump"));
                refresh = true
            }
            if m.exited {
                let message = m.text();
                if m.frames < 120 && !message.trim().is_empty() {
                    let reason = startup_error(&message);
                    m.fault = Some(reason.clone());
                    refresh = true;
                    notify(format!("AruanBox: {reason} · F9 to dump"));
                } else {
                    break;
                }
            }
            if stream.is_some() {
                enqueue_audio(&audio, &samples);
            }
            let pace = pacer.next(60.0);
            thread::sleep(pace.wait);
            refresh |= pace.show;
        } else {
            pacer.restart();
            thread::sleep(Duration::from_millis(10))
        }
        if refresh {
            m.render(&mut px);
            let (w, h) = m.dimensions();
            psx::publish_frame(&s.frames, &s.render, &px, w, h, &mut scratch, 4.0 / 3.0);
            s.gpu.arrived.fetch_add(1, Relaxed);
            refresh = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn dos_speaker_reaches_stereo_queue() {
        let mut machine = Machine::from_bytes("BEEP.COM", vec![
            0xb0, 0xb6, 0xe6, 0x43, 0xb0, 0x98, 0xe6, 0x42,
            0xb0, 0x0a, 0xe6, 0x42, 0xb0, 3, 0xe6, 0x61, 0xeb, 0xfe,
        ]).unwrap();
        let audio: psx::AudioQueue = Default::default();
        let mut samples = vec![];
        for _ in 0..3 {
            machine.run_frame(&mut samples);
            enqueue_audio(&audio, &samples);
        }
        let q = audio.lock().unwrap();
        assert_eq!(q.len(), 2400);
        assert!(q.iter().all(|(l, r)| l == r));
        assert!(q.iter().any(|(l, _)| *l > 0) && q.iter().any(|(l, _)| *l < 0));
    }

    #[test]
    #[ignore = "Needs ARUANBOX_FM and a working output device"]
    fn dos_fm_reaches_output_callback() {
        let path = PathBuf::from(std::env::var_os("ARUANBOX_FM").unwrap());
        let mut machine = Machine::load(&path).unwrap();
        let audio: psx::AudioQueue = Default::default();
        let mut samples = vec![];
        for _ in 0..125 {
            machine.run_frame(&mut samples);
            if samples.windows(2).any(|p| p[0] != p[1]) {
                enqueue_audio(&audio, &samples);
                if audio.lock().unwrap().len() >= 4800 { break; }
            }
        }
        assert_eq!(audio.lock().unwrap().len(), 4800);
        let _stream = psx::start_buffered_audio(audio.clone(), 48000., 2400)
            .expect("DOS audio output unavailable");
        let start = Instant::now();
        while !audio.lock().unwrap().is_empty() {
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn dos_keyboard_and_launch_messages() {
        assert_eq!(dos_character(b'1', true, false), b'!');
        assert_eq!(dos_character(b'/', true, false), b'?');
        assert_eq!(dos_character(b';', true, false), b':');
        assert_eq!(dos_character(b'c', false, true), 3);
        assert!(startup_error("Load error: no DPMI").contains("real mode"));
        assert!(startup_error("Title\nMissing DATA.PAK").ends_with("Missing DATA.PAK"));
    }

    #[test]
    #[ignore = "ARUANBOX_GAME points to a local Arcade Volleyball ZIP"]
    fn dos_session_launch_and_state() {
        use crate::emulation::{DOS_SECTION, EmuView, Session as Host};
        let source = PathBuf::from(std::env::var_os("ARUANBOX_GAME").unwrap());
        let game = std::env::temp_dir().join(format!("volleyball-{}.zip", std::process::id()));
        std::fs::copy(source, &game).unwrap();
        let mut view = EmuView::new();
        view.loaded_key = Some(DOS_SECTION.into());
        view.launch(&Default::default(), &game);
        assert!(view.embedded_fallback.is_none());
        let host = view
            .launch_rx
            .take()
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap();
        assert!(host.states().is_some());
        let Host::Dos(s) = &host else {
            panic!("wrong handler")
        };
        let wait = |check: &dyn Fn() -> bool| {
            let start = Instant::now();
            while !check() {
                assert!(!s.finished() && start.elapsed() < Duration::from_secs(12));
                thread::sleep(Duration::from_millis(10));
            }
        };
        wait(&|| s.gpu_state().arrived.load(Relaxed) > 3);
        s.set_paused(true);
        s.request_state(StateReq::Save(2));
        wait(&|| {
            s.take_state_msg()
                .is_some_and(|m| m.contains("saved to slot 2"))
        });
        let bytes = std::fs::read(psx::state_path(&game, 2)).unwrap();
        let mut m = Machine::load(&game).unwrap();
        m.load_state(psx::unpack_state(&bytes).1).unwrap();
        let dir = dump(&m, &game).unwrap();
        assert!(dir.join("frame.png").exists() && dir.join("report.txt").exists());
        s.request_state(StateReq::Load(2));
        wait(&|| {
            s.take_state_msg()
                .is_some_and(|m| m.contains("loaded from slot 2"))
        });
        s.set_paused(false);
        s.stop();
        std::fs::remove_file(psx::state_path(&game, 2)).unwrap();
        std::fs::remove_file(game).unwrap();
    }
}
