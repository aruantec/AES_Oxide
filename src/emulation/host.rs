//! Windows tray hosting. The UI thread owns the shell icon. One consumer at
//! a time owns the game's input, scanout and PSX command stream.
use super::*;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};
use tray_icon::{Icon, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

static MINIMIZE: AtomicBool = AtomicBool::new(false);

static ACTIVATE: AtomicBool = AtomicBool::new(false);

pub(crate) fn activate(ctx: &egui::Context) {
    ACTIVATE.store(true, Ordering::Release);
    ctx.request_repaint();
}

pub(crate) fn minimize(ctx: &egui::Context) {
    MINIMIZE.store(true, Ordering::Release);
    ctx.request_repaint();
}

pub(crate) struct Tray {
    // A taskbar-minimized window can also host without a shell icon.
    icon: Option<TrayIcon>,
    active: Option<Worker>,
    closing: bool,
}

struct Worker {
    game: PathBuf,
    stop: Arc<AtomicBool>,
    worker: std::thread::JoinHandle<Job>,
}

struct Job {
    session: Session,
    shader: cap_shader::CaptureShader,
    renderer: Option<Arc<Mutex<psx_gpu::HwRenderer>>>,
    frame: Option<Arc<psx_gpu::HwFrame>>,
    seq: u64,
    aspect: f32,
    size: Option<(usize, usize)>,
    pixels: Vec<u8>,
}
impl Job {
    fn take(view: &mut EmuView) -> Self {
        Self {
            session: view.session.take().unwrap(),
            shader: view.cap_shader.take().unwrap(),
            renderer: view.psx_hw.take(),
            frame: view.psx_frame.take(),
            seq: view.slot_seq,
            aspect: view.frame_aspect,
            size: view.direct_size,
            pixels: std::mem::take(&mut view.frame_buf),
        }
    }
    fn put(self, view: &mut EmuView) {
        view.session = Some(self.session);
        view.cap_shader = Some(self.shader);
        view.psx_hw = self.renderer;
        view.psx_frame = self.frame;
        view.slot_seq = self.seq;
        view.frame_aspect = self.aspect;
        view.direct_size = self.size;
        view.frame_buf = self.pixels;
    }
}

impl Worker {
    fn start(
        view: &mut EmuView,
        cfg: &settings::Emulation,
        window: &egui::Context,
    ) -> Option<Self> {
        let session = view.session.as_ref()?;
        if !session.game_loaded()
            || session.external().is_some()
            || view.cap_shader.is_none()
            || view.viewport_dismissed
            || view.quick.open
            || view.mapping.open
            || view.render_open
            || session.is_paused()
        {
            return None;
        }
        let game = session.game().to_owned();
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let mut cfg = cfg.clone();
        let render = view.render.clone();
        let section = view.pad_section.clone();
        let wake = window.clone();
        let (tx, rx) = mpsc::channel::<Job>();
        let worker = std::thread::Builder::new()
            .name("aes-tray-host".into())
            .spawn(move || {
                let job = rx.recv().unwrap();
                let mut active = EmuView::with_sections(Vec::new(), None);
                active.render = render;
                active.pad_section = section;
                job.put(&mut active);
                let ctx = egui::Context::default();
                let mut sent = Instant::now() - Duration::from_secs(1);
                // Recover ownership even if a driver rejects a GPU submission.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    while !quit.load(Ordering::Acquire) && aes_companion::streaming() {
                        let game = active.session.as_mut().unwrap();
                        if matches!(
                            game.status(),
                            xenia::Status::Exited | xenia::Status::Failed(_)
                        ) {
                            break;
                        }
                        if let Some(pad) = game.pad_mut() {
                            pad.router.menu_enabled = false;
                            pad.router
                                .configure(cfg.gamepads.get(&active.pad_section), false);
                        }
                        // Reuse every core's mapping with an empty keyboard/pointer.
                        // This context owns no window and never paints a UI.
                        let _ = ctx.run_ui(Default::default(), |ui| {
                            session_input(ui, &mut active, &mut cfg, true, false)
                        });
                        deliver(&mut active, &mut sent);
                        let device = active.cap_shader.as_ref().unwrap().wgpu_parts().0;
                        let _ = device.poll(eframe::wgpu::PollType::Poll);
                        std::thread::sleep(Duration::from_millis(4));
                    }
                }));
                if !quit.load(Ordering::Acquire) {
                    wake.request_repaint();
                }
                Job::take(&mut active)
            })
            .ok()?;
        if let Err(e) = tx.send(Job::take(view)) {
            e.0.put(view);
            return None;
        }
        Some(Self {
            game,
            stop,
            worker,
        })
    }

    fn join(self, view: &mut EmuView) {
        self.stop.store(true, Ordering::Release);
        if let Ok(mut job) = self.worker.join() {
            job.shader.reset_history();
            job.put(view);
        }
    }
}

fn deliver(view: &mut EmuView, sent: &mut Instant) {
    let game = view.session.as_ref().unwrap();
    if matches!(game, Session::N3ds(_)) { return; } // Published by the LCD worker.
    let shader = view.cap_shader.as_mut().unwrap();
    let refresh = sent.elapsed() >= Duration::from_millis(400);
    if let Some(px) = game.psx().filter(|px| px.hw_active()) {
        if let Some(f) = px.take_hw_frame() {
            view.psx_frame = Some(Arc::new(f))
        } else if !refresh {
            return;
        }
        let Some(frame) = &view.psx_frame else { return };
        let (device, queue, fmt) = shader.wgpu_parts();
        let rows = (frame.vram.len() / 1024) as u32;
        if view.psx_hw.as_ref().is_none_or(|r| {
            let r = r.lock().unwrap_or_else(|e| e.into_inner());
            r.scale() != frame.scale || r.rows != rows
        }) {
            let mut next = psx_gpu::HwRenderer::with_rows(device, queue, frame.scale, fmt, rows);
            if let Some(old) = &view.psx_hw {
                next.reuse_pack(&mut old.lock().unwrap_or_else(|e| e.into_inner()));
            }
            view.psx_hw = Some(Arc::new(Mutex::new(next)));
        }
        let mut r = view
            .psx_hw
            .as_ref()
            .unwrap()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !px.namco {
            r.configure_textures(
                &px.textures,
                view.render.psx_hd_textures,
                view.render.psx_character_models,
            );
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        r.draw_frame(queue, &mut encoder, frame, px.tex_filter(), px.true_color());
        r.stream_frame(device, queue, &mut encoder, frame);
        queue.submit([encoder.finish()]);
    } else {
        let mut slot = game.frames().lock().unwrap_or_else(|e| e.into_inner());
        let (w, h, seq) = (slot.w, slot.h, slot.seq);
        if view.slot_seq != seq && w > 0 && h > 0 {
            view.frame_aspect = slot.aspect;
            if let Session::Gcn(gs) = game
                && let Some(tex) = gs.take_texture()
            {
                drop(slot);
                shader.display_texture(tex);
            } else if let Some(buf) = slot.direct.clone() {
                drop(slot);
                shader.display_buffer(&buf, w as u32, h as u32);
            } else if slot.rgba.len() == w * h * 4 {
                std::mem::swap(&mut slot.rgba, &mut view.frame_buf);
                drop(slot);
                shader.upload_frame(seq, &view.frame_buf, w as u32, h as u32);
            } else {
                return;
            }
            view.slot_seq = seq;
            view.direct_size = Some((w, h));
        } else if !refresh || view.direct_size.is_none() {
            return;
        } else {
            drop(slot);
        }
        shader.remote(view.slot_seq, view.frame_aspect);
    }
    *sent = Instant::now();
}

impl Tray {
    fn icon() -> Option<TrayIcon> {
        let (w, h, bytes) = aes_icon();
        let icon = Icon::from_rgba(bytes.clone(), *w as u32, *h as u32).ok()?;
        TrayIconBuilder::new()
            .with_tooltip("AES Oxide · Remote Play — click to restore")
            .with_icon(icon)
            .build()
            .ok()
    }

    pub(crate) fn game(&self) -> Option<&Path> {
        self.active.as_ref().map(|w| w.game.as_path())
    }

    // Reclaim the core for a switch or close without touching window visibility.
    pub(crate) fn reclaim(&mut self, view: &mut EmuView, closing: bool) {
        if let Some(worker) = self.active.take() {
            worker.join(view);
        }
        self.closing = closing;
    }

    pub(crate) fn restore(mut self, view: &mut EmuView) {
        self.reclaim(view, false);
    }
}

pub(crate) fn tick(
    ctx: &egui::Context,
    tray: &mut Option<Tray>,
    view: &mut EmuView,
    cfg: &settings::Emulation,
) -> bool {
    use egui::ViewportCommand as Cmd;
    let requested = MINIMIZE.swap(false, Ordering::AcqRel);
    let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
    let connected = aes_companion::streaming();
    let activate = ACTIVATE.swap(false, Ordering::AcqRel);
    if let Some(host) = tray {
        let restore = activate || if let Some(icon) = &host.icon {
            TrayIconEvent::receiver().try_iter().any(|e| matches!(e,
                TrayIconEvent::Click { id, button_state: MouseButtonState::Up, .. }
                    if &id == icon.id()
            ))
        } else {
            !minimized
        };
        if restore {
            let hidden = activate || host.icon.is_some();
            tray.take().unwrap().restore(view);
            if hidden {
                ctx.send_viewport_cmd(Cmd::Visible(true));
                ctx.send_viewport_cmd(Cmd::Minimized(false));
                ctx.send_viewport_cmd(Cmd::Focus);
            }
            ctx.request_repaint();
            return false;
        }
    } else if activate {
        ctx.send_viewport_cmd(Cmd::Minimized(false));
        ctx.send_viewport_cmd(Cmd::Focus);
        ctx.request_repaint();
    } else if requested || minimized {
        let icon = cfg.remote_to_tray.then(Tray::icon).flatten();
        if icon.is_some() {
            ctx.send_viewport_cmd(Cmd::Visible(false));
        } else if requested {
            ctx.send_viewport_cmd(Cmd::Minimized(true));
        }
        if icon.is_some() || connected {
            *tray = Some(Tray { icon, active: None, closing: false });
        }
    }
    let Some(host) = tray else { return false };
    if host.active.as_ref().is_some_and(|w| w.worker.is_finished()) {
        host.reclaim(view, false);
    }
    if host.active.is_none() {
        poll_session(ctx, view, cfg);
        if view.session.is_none() {
            host.closing = false;
        }
        if connected && !host.closing && view.pending_launch.is_none() {
            host.active = Worker::start(view, cfg, ctx);
        }
    }
    // Even when idle or temporarily disconnected the icon is the restore
    // target. Keep the normal audio/transport logic running between games.
    ctx.request_repaint_after(Duration::from_millis(if connected { 60 } else { 120 }));
    host.active.is_some() || view.session.is_some() || view.launch_rx.is_some()
}
