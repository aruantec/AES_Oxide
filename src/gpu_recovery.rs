//! Only the shell device belongs to eframe. Core-owned devices and ordinary
//! surface loss have their own lifetimes and must not restart the shell.
use crate::{AesRustApp, View};
use eframe::{egui, wgpu};
use std::backtrace::Backtrace;
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

pub const RESTART_ARG: &str = "--recover-gpu";
const RUNNING: u8 = 0;
const CLOSING: u8 = 1;
const RESTARTING: u8 = 2;
static SESSION: OnceLock<Session> = OnceLock::new();

struct Session {
    root: Option<PathBuf>,
    recovering: bool,
    start: Instant,
    ui_thread: std::thread::ThreadId,
    adapter: OnceLock<String>,
    #[cfg(windows)]
    dx12: OnceLock<windows::Win32::Graphics::Direct3D12::ID3D12Device>,
    state: AtomicU8,
    frames: AtomicU64,
    activity: AtomicU8,
    notice_start: OnceLock<Instant>,
}

impl Session {
    fn new(root: Option<PathBuf>, recovering: bool) -> Self {
        Self {
            root,
            recovering,
            start: Instant::now(),
            ui_thread: std::thread::current().id(),
            adapter: OnceLock::new(),
            #[cfg(windows)]
            dx12: OnceLock::new(),
            state: AtomicU8::new(RUNNING),
            frames: AtomicU64::new(0),
            activity: AtomicU8::new(0),
            notice_start: OnceLock::new(),
        }
    }

    fn record(&self, message: &str, trace: bool) {
        let thread = std::thread::current();
        let activity = self.activity.load(Relaxed);
        let view = match activity & 3 {
            1 => View::Emulation,
            2 => View::Music,
            3 => View::Recomp,
            _ => View::Main,
        };
        let mut report = format!(
            "\n[{}] AES {} pid={} thread={:?}/{:?} uptime={:.3}s recovery={}\n\
             frame={} view={} settings={} about={} mini={} game={} player={}\n{}\n{}\n",
            chrono::Utc::now().to_rfc3339(),
            crate::updater::current_version(),
            std::process::id(),
            thread.name(),
            thread.id(),
            self.start.elapsed().as_secs_f64(),
            self.recovering,
            self.frames.load(Relaxed),
            view.name(),
            activity & 4 != 0,
            activity & 8 != 0,
            activity & 16 != 0,
            activity & 32 != 0,
            activity & 64 != 0,
            self.adapter
                .get()
                .map(String::as_str)
                .unwrap_or("GPU not initialized"),
            message
        );
        if trace {
            report.push_str(&format!("{}\n", Backtrace::force_capture()));
        }
        if let Some(dir) = &self.root {
            let _ = std::fs::create_dir_all(dir);
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("crash.log"))
            {
                let _ = file.write_all(report.as_bytes());
            }
        }
        #[cfg(not(test))]
        let _ = std::io::stderr().write_all(report.as_bytes());
    }

    // wgpu may call us with internal locks held. Never poll, reconfigure or
    // drop the failed renderer here. A fresh process rebuilds the window,
    // device, swapchain, shader caches and all device-bound texture handles.
    fn lost(&self, reason: &str) {
        if self.recover(reason, || {
            Command::new(std::env::current_exe()?)
                .arg(RESTART_ARG)
                .spawn()
                .map(|child| child.id())
        }) {
            // Unwinding through winit or a dead queue can panic a second time.
            std::process::exit(1);
        }
    }

    fn recover(&self, reason: &str, spawn: impl FnOnce() -> std::io::Result<u32>) -> bool {
        if self
            .state
            .compare_exchange(RUNNING, RESTARTING, Relaxed, Relaxed)
            .is_err()
        {
            return false;
        }
        let detail = format!("GPU failure: {reason}");
        #[cfg(windows)]
        let detail = if let Some(device) = self.dx12.get() {
            use windows::Win32::Graphics::Dxgi::*;
            // SAFETY: this is an owned COM reference, independent of wgpu's locks.
            match unsafe { device.GetDeviceRemovedReason() } {
                Ok(()) => format!("{detail}\nDX12 GetDeviceRemovedReason=S_OK"),
                Err(err) => {
                    let name = match err.code() {
                        DXGI_ERROR_DEVICE_HUNG => "DXGI_ERROR_DEVICE_HUNG",
                        DXGI_ERROR_DEVICE_REMOVED => "DXGI_ERROR_DEVICE_REMOVED",
                        DXGI_ERROR_DEVICE_RESET => "DXGI_ERROR_DEVICE_RESET",
                        DXGI_ERROR_DRIVER_INTERNAL_ERROR => "DXGI_ERROR_DRIVER_INTERNAL_ERROR",
                        _ => "other",
                    };
                    format!(
                        "{detail}\nDX12 GetDeviceRemovedReason=0x{:08X} ({name})",
                        err.code().0
                    )
                }
            }
        } else {
            detail
        };
        self.record(&detail, true);
        if self.recovering {
            self.record(
                "Automatic restart suppressed after repeat GPU failure",
                false,
            );
            return true;
        }
        if let Some(root) = &self.root {
            if let Err(err) =
                std::fs::copy(root.join("boot.log"), root.join("boot-before-recovery.log"))
            {
                self.record(&format!("Could not preserve boot log: {err}"), false);
            }
        }
        match spawn() {
            Ok(pid) => self.record(&format!("GPU restart launched pid={pid}"), false),
            Err(err) => self.record(&format!("GPU restart failed: {err}"), false),
        }
        true
    }
}

// PendingWrites::activate can unwrap Lost before wgpu reports loss through
// the callback. Require both the wgpu call site and a known fatal error.
fn fatal_gpu_panic(file: &str, message: &str) -> bool {
    let path = file.replace('\\', "/");
    if path.contains("wgpu-core-") && path.ends_with("/src/device/queue.rs") {
        return message == "called `Result::unwrap()` on an `Err` value: Lost";
    }
    path.contains("wgpu-")
        && path.ends_with("/src/backend/wgpu_core.rs")
        && (message.lines().any(|l| l.trim() == "Parent device is lost")
            || (message.contains("In Surface::configure")
                && message.contains(
                    "Failed to wait for GPU to come idle before reconfiguring the Surface",
                )))
}

pub fn install(root: Option<PathBuf>, recovering: bool) {
    let session = SESSION.get_or_init(|| Session::new(root, recovering));
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == session.ui_thread
            && info.location().is_some_and(|loc| {
                fatal_gpu_panic(loc.file(), info.payload_as_str().unwrap_or_default())
            })
        {
            session.lost(&format!("panic: {info}"));
        }
        session.record(&format!("panic: {info}"), true);
    }));
}

pub fn watch(device: &wgpu::Device, adapter: &wgpu::AdapterInfo) {
    let Some(s) = SESSION.get() else { return };
    let _ = s.adapter.set(format!(
        "GPU={} backend={:?} type={:?} vendor={:04x} device={:04x} driver={} {}",
        adapter.name,
        adapter.backend,
        adapter.device_type,
        adapter.vendor,
        adapter.device,
        adapter.driver,
        adapter.driver_info
    ));
    #[cfg(windows)]
    // SAFETY: clone the device while the HAL guard is held. No queue mutations.
    if let Some(hal) = unsafe { device.as_hal::<wgpu::hal::api::Dx12>() } {
        let _ = s.dx12.set(hal.raw_device().clone());
    }
    device.set_device_lost_callback(move |reason, message| {
        if reason == wgpu::DeviceLostReason::Unknown {
            s.lost(&format!("device lost ({reason:?}): {message}"));
        }
    });
}

pub fn frame(app: &AesRustApp) {
    let Some(s) = SESSION.get() else { return };
    let view = match app.nav.target() {
        View::Main => 0,
        View::Emulation => 1,
        View::Music => 2,
        View::Recomp => 3,
    };
    s.activity.store(
        view | (app.settings_open as u8) << 2
            | (app.about.is_some() as u8) << 3
            | (app.settings.window.mini as u8) << 4
            | (app.emu.session.is_some() as u8) << 5
            | (app.player.is_some() as u8) << 6,
        Relaxed,
    );
    s.frames.fetch_add(1, Relaxed);
}

pub fn notice(ctx: &egui::Context) {
    let Some(s) = SESSION.get().filter(|s| s.recovering) else {
        return;
    };
    let start = s.notice_start.get_or_init(|| {
        s.record("GPU recovery reached the first UI frame", false);
        Instant::now()
    });
    if let Some(remaining) = Duration::from_secs(6).checked_sub(start.elapsed()) {
        egui::Area::new(egui::Id::unique("gpu-recovery"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_TOP, [0., 48.])
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label("AES restarted after a graphics device failure.");
                });
            });
        ctx.request_repaint_after(remaining);
    }
}

pub fn shutdown() {
    if let Some(s) = SESSION.get() {
        let _ = s.state.compare_exchange(RUNNING, CLOSING, Relaxed, Relaxed);
    }
}

pub fn native_error(err: &eframe::Error) {
    if let Some(s) = SESSION.get() {
        s.record(&format!("Native window or graphics error: {err:?}"), true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn exact_queue_loss_and_surface_timeout_only() {
        let queue = r"C:\cargo\wgpu-core-30.0.1\src\device\queue.rs";
        let lost = "called `Result::unwrap()` on an `Err` value: Lost";
        assert!(fatal_gpu_panic(queue, lost));
        assert!(!fatal_gpu_panic("src/player.rs", lost));
        assert!(!fatal_gpu_panic(queue, "validation error: Lost"));
        let backend = "wgpu-30.0.1/src/backend/wgpu_core.rs";
        assert!(fatal_gpu_panic(
            backend,
            "Caused by:\n  In Surface::configure\n    Failed to wait for GPU to come idle before reconfiguring the Surface"
        ));
        assert!(!fatal_gpu_panic(
            backend,
            "In Surface::configure\n  Invalid format"
        ));
        assert!(!fatal_gpu_panic(backend, "Surface lost"));
    }

    #[test]
    fn single_restart_preserves_boot_and_logs_repeat_loss() {
        let dir = std::env::temp_dir().join(format!(
            "aes-gpu-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("boot.log"), "last frame").unwrap();
        let s = Session::new(Some(dir.clone()), false);
        s.adapter.set("GPU=test".into()).unwrap();
        assert!(s.recover("Lost", || Ok(42)));
        assert!(!s.recover("duplicate", || panic!("duplicate restart")));
        fs::write(dir.join("boot.log"), "relaunch").unwrap();
        let retry = Session::new(Some(dir.clone()), true);
        assert!(retry.recover("repeat", || panic!("restart loop")));
        assert_eq!(
            fs::read_to_string(dir.join("boot-before-recovery.log")).unwrap(),
            "last frame"
        );
        let log = fs::read_to_string(dir.join("crash.log")).unwrap();
        assert!(log.contains("GPU=test") && log.contains("GPU failure: Lost"));
        assert!(log.contains("restart launched pid=42") && log.contains("restart suppressed"));
        assert!(!log.contains("disabled backtrace"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn closing_disarms_relaunch() {
        let session = Session::new(None, false);
        session.state.store(CLOSING, Relaxed);
        assert!(!session.recover("teardown", || panic!("shutdown must not reopen AES")));
    }
}
