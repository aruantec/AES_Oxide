//! Opt-in measurement of the actual native worker, before turbo mutes playback.
//! No ROMs, screenshots or sound recordings enter the release binary.
use super::*;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub(super) struct Capture {
    path: PathBuf,
    frame: u64,
    first: Option<u64>,
    peaks: [u16; 2],
    audible: u64,
    window: [u16; 2],
    last_audio: u64,
    panel: Option<Vec<(u64, u64, u16)>>,
}

impl Capture {
    pub(super) fn new(game: &Path) -> Option<Self> {
        let root = PathBuf::from(std::env::var_os("MODELX_CAPTURE")?);
        let path = root.join(game.file_stem()?);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("audio.csv"),
            "frame,left_peak,right_peak,active_pairs\n",
        )
        .unwrap();
        // Optional scripted controller contacts, timed by the worker's
        // frame counter so turbo and UI polling can't skip a short press.
        let panel = std::env::var("MODELX_PANEL").ok().map(|script| {
            script
                .split_whitespace()
                .map(|item| {
                    let (name, range) = item.split_once(':').expect("button:from-to");
                    let (from, to) = range.split_once('-').expect("from-to");
                    let button = match name {
                        "service" => b::SELECT | b::L1,
                        "test" => b::SELECT | b::R1,
                        "coin" => b::SELECT,
                        "start" => b::START,
                        "action" => b::CROSS,
                        "gas" => b::R2,
                        "brake" => b::L2,
                        "left" => b::LEFT,
                        "right" => b::RIGHT,
                        "up" => b::UP,
                        "down" => b::DOWN,
                        _ => panic!("Unknown contact {name}"),
                    };
                    (from.parse().unwrap(), to.parse().unwrap(), button)
                })
                .collect()
        });
        Some(Self {
            path,
            panel,
            frame: 0,
            first: None,
            peaks: [0; 2],
            audible: 0,
            window: [0; 2],
            last_audio: 0,
        })
    }
    pub(super) fn panel(&self) -> Option<(u16, u8)> {
        let bits = self
            .panel
            .as_ref()?
            .iter()
            .filter(|&&(start, end, _)| (start..=end).contains(&self.frame))
            .fold(0, |bits, &(_, _, held)| bits | held);
        Some(unpack(packet(bits, [0.0; 2])))
    }
    pub(super) fn video<B: ModelVideo>(&mut self, board: &B) {
        let pixels = board.framebuffer();
        let show = self.first.is_none() && pixels.iter().any(|&p| p != pixels[0]);
        if show {
            self.first = Some(self.frame);
        }
        if self.frame == 0 || (!show && self.frame % 120 != 0) {
            return;
        }
        use std::io::Write;
        let mut log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path.join("audio.csv"))
            .unwrap();
        writeln!(
            log,
            "{},{},{},{}",
            self.frame,
            self.window[0],
            self.window[1],
            self.audible - self.last_audio
        )
        .unwrap();
        self.window = [0; 2];
        self.last_audio = self.audible;
        let (w, h) = board.dimensions();
        assert_eq!(pixels.len(), w * h);
        let png = crate::emulation::psx::encode_png(pixels, w, h).unwrap();
        std::fs::write(self.path.join(format!("{:04}.png", self.frame)), png).unwrap();
        std::fs::write(
            self.path.join("summary.txt"),
            format!(
                "{} {} {} {} {}\n{}",
                self.frame,
                self.first.unwrap_or(0),
                self.peaks[0],
                self.peaks[1],
                self.audible,
                board.debug_report()
            ),
        )
        .unwrap();
    }
    pub(super) fn audio(&mut self, samples: &[(i16, i16)]) {
        self.frame += 1;
        for &(l, r) in samples {
            self.window[0] = self.window[0].max(l.unsigned_abs());
            self.window[1] = self.window[1].max(r.unsigned_abs());
            self.peaks[0] = self.peaks[0].max(l.unsigned_abs());
            self.peaks[1] = self.peaks[1].max(r.unsigned_abs());
            self.audible += u64::from(l != 0 || r != 0);
        }
    }
}

#[test]
#[ignore = "requires local Model folders, MODELX_CAPTURE and MODELX_ROOT"]
fn modelx_embedded_collection() {
    let root = PathBuf::from(std::env::var_os("MODELX_ROOT").unwrap());
    let dest = PathBuf::from(std::env::var_os("MODELX_CAPTURE").unwrap());
    let filter = std::env::var("MODELX_ONLY").unwrap_or_default();
    let mut count = 0;
    for dir in ["Model1", "Model2", "Model3"] {
        for entry in std::fs::read_dir(root.join(dir)).unwrap().flatten() {
            let p = entry.path();
            if !p.extension().is_some_and(|s| s.eq_ignore_ascii_case("zip")) {
                continue;
            }
            let key = p.file_stem().unwrap().to_string_lossy();
            if !filter.is_empty() && !filter.split(',').any(|s| s == key) {
                continue;
            }
            let start = Instant::now();
            let session = Session::try_modelx(&p, 1, 1)
                .expect("routing")
                .expect("launch");
            session.set_turbo(true);
            let stop = std::env::var("MODELX_BUDGET")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(if dir == "Model2" { 1080 } else { 480 });
            let switch = std::env::var("MODELX_SCALE_FROM").ok().and_then(|v| v.parse::<u64>().ok());
            let mut changed = false;
            let result = loop {
                let frame = session.frames().lock().unwrap().seq;
                if !changed && switch.is_some_and(|at| frame as u64 >= at) {
                    let resolution = session.model3_scale.as_ref().expect("Model 3 resolution");
                    resolution.request.store(4, Ordering::Relaxed);
                    changed = true;
                }
                if frame > stop {
                    break "budget".into();
                }
                if let crate::emulation::xenia::Status::Failed(e) = session.status() {
                    break e;
                }
                if start.elapsed().as_secs() > 95 {
                    break "timeout".into();
                }
                let bits = match frame {
                    180..=191 | 300..=312 | 610..=622 | 670..=682 => b::SELECT,
                    220..=232 | 350..=362 | 720..=732 | 840..=852 => b::START,
                    390..=408 | 765..=779 | 890..=905 => b::CROSS,
                    425..=470 | 930..=980 => b::R2 | b::RIGHT,
                    990..=1020 => b::R2 | b::LEFT,
                    _ => 0,
                };
                session.pad.store(packet(bits, [0.; 2]), Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(1));
            };
            if let Some((_, progress)) = &session.modelx {
                println!("Board progress {}", progress.load(Ordering::Relaxed));
            }
            session.stop();
            drop(session);
            let path = dest.join(key.as_ref());
            let summary = std::fs::read_to_string(path.join("summary.txt")).unwrap_or_default();
            std::fs::write(path.join("result.txt"), &result).unwrap();
            println!(
                "{dir} {key} {} {result}",
                summary.lines().next().unwrap_or("-")
            );
            count += 1;
        }
    }
    assert!(count > 0);
}
