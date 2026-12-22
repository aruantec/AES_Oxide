//! Ignored real-game captures for AruanNR: the same scene at 2x and 4x
//! (any scales in AES_NR_SCALES) on AruanPS2 and AruanGCX, replayed from
//! one snapshot with the same input, plus timing per scale. The 2x
//! pictures are reconstruction inputs, the 4x ones the reference.
//!
//! Environment (keep paths local, never in code):
//! - AES_NR_OUT: output folder; each run makes a new `ps2-<unix>` or
//!   `gcx-<unix>` folder inside it and writes nothing else.
//! - AES_NR_PS2_GAME / AES_NR_GCX_GAME: the disc image.
//! - AES_NR_PS2_STATE / AES_NR_GCX_STATE (optional): an AES slot file
//!   (`.stateN`) or a raw core state (F9 `core.state`) to start from. A
//!   PS2 state must come from the built-in startup: no BIOS is loaded.
//! - AES_NR_BOOT: fields run from power-on at 1x before the snapshot when
//!   no state is given (default 1800).
//! - AES_NR_FIELDS: fields replayed per scale after the snapshot (300).
//! - AES_NR_SHOTS: field numbers to capture, 1..=AES_NR_FIELDS
//!   (default 60,180,300). Keep shots for interlaced games at the same
//!   parity in every comparison: all scales use the same numbers.
//! - AES_NR_SCALES: scales to replay (default 2,4).
//! - AES_NR_INPUT (optional): lines `count hex-buttons x y` for port 1,
//!   counted from power-on (or the state). The boot part runs once; the
//!   replay part is the same at every scale. Past its end the pad is
//!   neutral. Buttons use the core's own bit layout (aruanps2::pad,
//!   aruangcx::Pad); x/y are the main stick, 0..=255, 128 centred.
//!
//! Output: `<core>_<k>x_f<field>.png` (RGB, the picture shown after that
//! field, k x native) and `timing.txt` (also on stderr): run_frame wall
//! time per field (mean / p50 / p95 / p99 / max, uncapped fields/s), the
//! core's own profile, capture time, picture sizes and a diagnostic hash of the
//! state after each replay. A differing hash is reported, not asserted.
//!
//! Runs uncapped (no pacing, no audio device), one test at a time under
//! the GPU test lock: `cargo test --release nr_frames -- --ignored
//! --nocapture --test-threads=1`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn path(name: &str) -> PathBuf {
    PathBuf::from(var(name).unwrap_or_else(|| panic!("set {name}")))
}

fn number(name: &str, default: usize) -> usize {
    var(name).map_or(default, |v| {
        v.trim()
            .parse()
            .unwrap_or_else(|_| panic!("{name}: not a number"))
    })
}

fn list(name: &str, default: &[usize]) -> Vec<usize> {
    var(name).map_or_else(
        || default.to_vec(),
        |v| {
            v.split(',')
                .map(|s| s.trim().parse().unwrap_or_else(|_| panic!("{name}: {s:?}")))
                .collect()
        },
    )
}

type Input = (u16, [u8; 2]);
const NEUTRAL: Input = (0, [128, 128]);

struct Plan {
    out: PathBuf,
    boot: usize,
    fields: usize,
    shots: Vec<usize>,
    scales: Vec<u32>,
    tape: Vec<Input>,
    report: String,
}

impl Plan {
    fn new(core: &str) -> Self {
        let fields = number("AES_NR_FIELDS", 300);
        assert!(fields > 0, "AES_NR_FIELDS must be at least 1");
        let shots = list("AES_NR_SHOTS", &[60, 180, 300]);
        assert!(
            shots.iter().all(|f| (1..=fields).contains(f)),
            "AES_NR_SHOTS must lie in 1..=AES_NR_FIELDS"
        );
        let scales: Vec<u32> = list("AES_NR_SCALES", &[2, 4])
            .into_iter()
            .map(|k| k as u32)
            .collect();
        assert!(
            !scales.is_empty() && scales.iter().all(|k| (1..=4).contains(k)),
            "AES_NR_SCALES: 1..=4"
        );
        let mut tape = Vec::new();
        if let Some(file) = var("AES_NR_INPUT") {
            for (n, line) in std::fs::read_to_string(file).unwrap().lines().enumerate() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let parts: Vec<_> = line.split_whitespace().collect();
                let [count, buttons, x, y] = parts[..] else {
                    panic!("AES_NR_INPUT line {}: expected count buttons x y", n + 1)
                };
                let count: usize = count.parse().unwrap();
                assert!(tape.len() + count <= 1_000_000, "AES_NR_INPUT is too long");
                let entry = (
                    u16::from_str_radix(buttons, 16).unwrap(),
                    [x.parse().unwrap(), y.parse().unwrap()],
                );
                tape.extend(std::iter::repeat_n(entry, count));
            }
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let out = path("AES_NR_OUT").join(format!("{core}-{stamp}"));
        std::fs::create_dir_all(out.parent().unwrap()).unwrap();
        // A new folder per run: never overwrite earlier captures.
        std::fs::create_dir(&out).unwrap();
        Plan {
            out,
            boot: number("AES_NR_BOOT", 1800),
            fields,
            shots,
            scales,
            tape,
            report: String::new(),
        }
    }

    fn input(&self, at: usize) -> Input {
        self.tape.get(at).copied().unwrap_or(NEUTRAL)
    }

    fn shot(&self, core: &str, k: u32, field: usize) -> PathBuf {
        self.out.join(format!("{core}_{k}x_f{field:05}.png"))
    }

    fn line(&mut self, text: String) {
        eprintln!("{text}");
        self.report.push_str(&text);
        self.report.push('\n');
    }

    fn finish(self) {
        std::fs::write(self.out.join("timing.txt"), &self.report).unwrap();
        eprintln!("NR captures in {}", self.out.display());
    }
}

// Hash the full state independently of any CRC footer.
fn fingerprint(bytes: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut h = DefaultHasher::new();
    h.write(bytes);
    h.finish()
}

fn stats(label: &str, times: &mut [Duration]) -> String {
    if times.is_empty() {
        return format!("{label}: no fields");
    }
    let total: Duration = times.iter().sum();
    times.sort_unstable();
    let n = times.len();
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    let at = |p: usize| ms(times[(n * p).div_ceil(100).max(1) - 1]);
    format!(
        "{label}: {n} fields, {:.1} fields/s uncapped, run_frame ms mean {:.3} p50 {:.3} p95 {:.3} p99 {:.3} max {:.3}",
        n as f64 / total.as_secs_f64(),
        ms(total) / n as f64,
        at(50),
        at(95),
        at(99),
        ms(times[n - 1])
    )
}

// 0x00RRGGBB, the format both cores' framebuffer() return.
fn save_png(path: &Path, pixels: &[u32], w: usize, h: usize) {
    let rgb: Vec<u8> = pixels
        .iter()
        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
        .collect();
    image::save_buffer(path, &rgb, w as u32, h as u32, image::ColorType::Rgb8).unwrap();
}

#[test]
#[ignore = "requires AES_NR_OUT, AES_NR_PS2_GAME and a GPU"]
fn ps2_nr_frames_at_each_scale() {
    use aruanps2::{
        Ps2,
        memcard::{Card, Timestamp},
    };
    let _gpu = super::wgc::GPU_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut plan = Plan::new("ps2");
    let game = path("AES_NR_PS2_GAME");
    let warm = Instant::now();
    let init = super::ps2::prepare_renderer().expect("requires the PS2 GPU renderer");
    while !init.is_finished() {
        std::thread::sleep(Duration::from_millis(5));
    }
    plan.line(format!("PS2 graphics preparation {:?}", warm.elapsed()));
    let loading = Instant::now();
    let mut core = Ps2::load_configured(&game, Some(super::ps2::system_preferences())).unwrap();
    // In memory only: nothing is ever written back.
    core.insert_card(0, Card::formatted(Timestamp::default()));
    // Off: each V-BLANK waits for its own picture, so the capture after
    // a field is that field's picture at every scale.
    core.set_lazy_present(false);
    core.set_renderer_gpu(true);
    plan.line(format!("PS2 load {:?}", loading.elapsed()));
    let pad = |core: &mut Ps2, (bits, [x, y]): Input| core.set_pad(0, bits, x, y, 128, 128);
    let start = if let Some(file) = var("AES_NR_PS2_STATE") {
        let bytes = std::fs::read(file).unwrap();
        core.load_state(super::psx::unpack_state(&bytes).1).unwrap();
        0
    } else {
        core.set_scale(1);
        let mut times = Vec::with_capacity(plan.boot);
        for at in 0..plan.boot {
            pad(&mut core, plan.input(at));
            let t = Instant::now();
            core.run_frame();
            times.push(t.elapsed());
        }
        plan.line(stats("PS2 boot at 1x", &mut times));
        plan.boot
    };
    let snapshot = core.save_state();
    plan.line(format!(
        "PS2 snapshot at frame {}: {} bytes, GPU {}",
        core.frame_count(),
        snapshot.len(),
        core.gpu_active()
    ));
    for k in plan.scales.clone() {
        core.load_state(&snapshot).unwrap();
        core.set_scale(k);
        core.take_profile();
        let mut times = Vec::with_capacity(plan.fields);
        let mut capture = Duration::ZERO;
        let mut sizes = Vec::new();
        for f in 1..=plan.fields {
            pad(&mut core, plan.input(start + f - 1));
            let t = Instant::now();
            core.run_frame();
            times.push(t.elapsed());
            if f == 1 {
                assert!(
                    core.gpu_active(),
                    "PS2 drew in software at {k}x: {}",
                    core.gpu_note()
                );
            }
            if plan.shots.contains(&f) {
                let t = Instant::now();
                core.refresh_picture();
                let (px, w, h) = core.framebuffer();
                save_png(&plan.shot("ps2", k, f), px, w, h);
                capture += t.elapsed();
                sizes.push((f, w, h));
            }
        }
        let profile = core.take_profile();
        assert_eq!(
            core.active_scale(),
            k,
            "PS2 adapter limited the scale: {}",
            core.gpu_note()
        );
        let end = fingerprint(&core.save_state());
        plan.line(stats(&format!("PS2 {k}x"), &mut times));
        plan.line(format!("PS2 {k}x profile {}", profile.line()));
        plan.line(format!("PS2 {k}x captures {capture:?} (field, w, h) {sizes:?}, end frame {}, state hash {end:016x}",
            core.frame_count()));
    }
    plan.finish();
}

#[test]
#[ignore = "requires AES_NR_OUT, AES_NR_GCX_GAME and a GPU"]
fn gcx_nr_frames_at_each_scale() {
    use aruangcx::{GameCube, Pad};
    let _gpu = super::wgc::GPU_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut plan = Plan::new("gcx");
    let game = path("AES_NR_GCX_GAME");
    let loading = Instant::now();
    // Direct boot, like the session without an IPL.
    let mut core = GameCube::load(&game).unwrap();
    core.set_dynarec(true);
    core.set_renderer_gpu(true);
    let ready = Instant::now();
    while core.gpu_active() && !core.raster_ready() && ready.elapsed() < Duration::from_secs(15) {
        core.poll_picture();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        core.gpu_active() && core.raster_ready(),
        "GameCube GPU renderer not ready: {}",
        core.gpu_note()
    );
    plan.line(format!(
        "GCX load {:?}, GPU ready after {:?}",
        loading.elapsed(),
        ready.elapsed()
    ));
    let pad = |core: &mut GameCube, (buttons, stick): Input| {
        core.set_pad(
            0,
            Some(Pad {
                buttons,
                stick,
                ..Default::default()
            }),
        )
    };
    let start = if let Some(file) = var("AES_NR_GCX_STATE") {
        let bytes = std::fs::read(file).unwrap();
        core.load_state(super::psx::unpack_state(&bytes).1).unwrap();
        0
    } else {
        core.set_scale(1);
        let mut times = Vec::with_capacity(plan.boot);
        for at in 0..plan.boot {
            pad(&mut core, plan.input(at));
            let t = Instant::now();
            core.run_frame().unwrap();
            core.poll_picture();
            times.push(t.elapsed());
        }
        plan.line(stats("GCX boot at 1x", &mut times));
        plan.boot
    };
    let snapshot = core.save_state();
    plan.line(format!(
        "GCX snapshot at frame {}: {} bytes, {}",
        core.frame_count(),
        snapshot.len(),
        core.gpu_note()
    ));
    for k in plan.scales.clone() {
        core.load_state(&snapshot).unwrap();
        core.set_scale(k);
        core.take_profile();
        let mut times = Vec::with_capacity(plan.fields);
        let mut capture = Duration::ZERO;
        let mut sizes = Vec::new();
        for f in 1..=plan.fields {
            pad(&mut core, plan.input(start + f - 1));
            let t = Instant::now();
            core.run_frame().unwrap();
            core.poll_picture();
            times.push(t.elapsed());
            if plan.shots.contains(&f) {
                let t = Instant::now();
                // Waits for this field's scanout at the current scale.
                core.write_preview(plan.shot("gcx", k, f)).unwrap();
                capture += t.elapsed();
                let (_, w, h) = core.framebuffer();
                let native = core.native_preview().1;
                assert!(
                    k == 1 || w > native,
                    "GCX {k}x picture {w}x{h} is not above native width {native}"
                );
                sizes.push((f, w, h));
            }
        }
        let profile = core.take_profile();
        let end = fingerprint(&core.save_state());
        plan.line(stats(&format!("GCX {k}x"), &mut times));
        plan.line(format!("GCX {k}x profile {profile:?}"));
        plan.line(format!("GCX {k}x captures {capture:?} (field, w, h) {sizes:?}, end frame {}, state hash {end:016x}",
            core.frame_count()));
    }
    plan.finish();
}
