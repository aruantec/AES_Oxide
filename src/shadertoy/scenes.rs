//! The public name selects a family. Only its current design gets a GPU program.
use crate::settings::Effects;
use eframe::egui::Color32;

pub const SAKURA: &str = "Sakura Frequency";
pub const CRIMSON: &str = "Crimson Nocturne";
pub const RED: Color32 = Color32::from_rgb(246, 34, 60);
pub const RED_PALETTE: [Color32; 3] = [RED, Color32::from_rgb(188, 12, 38), Color32::from_rgb(255, 75, 79)];

// Keep the spectrum at emission time for two seconds. Slots 0..41
// contain live levels and 511 is the tint flag, so no extra GPU resource
// or per-particle buffer is needed. See candleAsh in backdrop.glsl.
pub(super) struct CandleHistory {
    last: Option<u64>,
    samples: [[u16; 43]; 10],
}

impl Default for CandleHistory {
    fn default() -> Self {
        Self { last: None, samples: [[0; 43]; 10] }
    }
}

impl CandleHistory {
    pub fn upload(&mut self, data: &mut [u16], time: f32, bass: f32, high: f32) {
        let tick = (time * 5.).floor() as u64;
        if self.last != Some(tick) {
            let mut sample = [0; 43];
            sample[..41].copy_from_slice(&data[..41]);
            sample[41] = super::f16_bits(bass);
            sample[42] = super::f16_bits(high);
            match self.last {
                Some(prev) if tick > prev && tick - prev < 10 => {
                    for j in prev+1..=tick {
                        self.samples[(j % 10) as usize] = sample;
                    }
                }
                _ => self.samples.fill(sample),
            }
            self.last = Some(tick);
        }
        data[41..471].copy_from_slice(self.samples.as_flattened());
    }
}

pub struct Design {
    pub label: &'static str,
    pub key: &'static str,
    pub portrait: &'static [u8],
    pub scene: &'static [u8],
    // x, y, half width, slope of the lash line in the original portrait.
    eyes: [[f32; 4]; 2],
}
macro_rules! design {
    ($name:literal,$file:literal,$left:expr,$right:expr) => {
        Design {
            label: $name, key: concat!("portrait/", $file),
            portrait: include_bytes!(concat!("../../assets/shadertoys/", $file, ".png")),
            scene: include_bytes!(concat!("../../assets/shadertoys/", $file, "Scene.png")),
            eyes: [$left, $right],
        }
    };
}
pub static DESIGNS: [Design; 6] = [
    design!("Moonlit Bloom","Bloom",[813.,222.,34.,-0.24],[917.,198.,22.,-0.25]),
    design!("Pixel Heart","Pixel",[790.,253.,29.,-0.24],[892.,227.,21.,-0.28]),
    design!("Koi Orbit","Koi",[784.,248.,38.,-0.14],[923.,233.,28.,-0.11]),
    design!("Cathedral","Cathedral",[819.,177.,30.,0.17],[0.;4]),
    design!("Obsidian","Obsidian",[847.,176.,30.,0.24],[941.,195.,11.,0.39]),
    design!("Frost","Frost",[859.,167.,30.,0.26],[0.;4]),
];
pub fn family(name: &str) -> Option<usize> {
    match name { SAKURA => Some(0), CRIMSON => Some(1), _ => None }
}
pub fn active(e: &Effects) -> Option<usize> {
    e.show_shadertoy.then(|| family(&e.shadertoy)).flatten()
}
/// Played start, playhead, unplayed near the pin, and distant unplayed bars.
/// These are part of the design, independent of the current album artwork.
pub fn waveform(e: &Effects) -> Option<[Color32; 4]> {
    let rgb = Color32::from_rgb;
    Some(match active(e)? {
        0 => match e.shader_designs[0].min(2) {
            0 => [rgb(255, 68, 182), rgb(255, 133, 244), rgb(195, 115, 221), rgb(109, 91, 157)],
            1 => [rgb(0, 237, 255), rgb(98, 212, 255), rgb(151, 129, 240), rgb(228, 90, 177)],
            _ => [rgb(255, 97, 193), rgb(255, 144, 231), rgb(88, 178, 246), rgb(73, 82, 138)],
        },
        _ => [RED, rgb(255, 83, 91), rgb(163, 99, 103), rgb(90, 77, 84)],
    })
}
pub fn key(name: &str, selected: [u8; 2]) -> &str {
    match family(name) {
        Some(i) => DESIGNS[3*i + usize::from(selected[i].min(2))].key,
        None => name,
    }
}
pub fn find(key: &str) -> Option<usize> {
    DESIGNS.iter().position(|d| d.key == key)
}
pub fn source(index: usize, code: &str) -> String {
    let eye = |[x,y,w,k]: [f32; 4]| format!("vec4({x:.2},{y:.2},{w:.2},{k:.3})");
    let [a,b] = DESIGNS[index].eyes;
    format!("const int style = {index};\nconst vec4 leftEye = {};\nconst vec4 rightEye = {};\n{}\n{code}",
            eye(a), eye(b), include_str!("../../shaders/scenes/common.glsl"))
}
pub const BACKDROP: &str = include_str!("../../shaders/scenes/backdrop.glsl");
pub const BODY: &str = include_str!("../../shaders/scenes/body.glsl");
pub const FINISH: &str = include_str!("../../shaders/scenes/finish.glsl");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candle_ash_keeps_launch_height_after_a_beat() {
        let mut history = CandleHistory::default();
        let mut data = [0; 512];
        data[0] = 123;
        data[511] = 1;
        history.upload(&mut data, 0., 0., 0.);
        data[0] = 456;
        history.upload(&mut data, 0.21, 0., 0.);
        assert_eq!((data[0], data[41], data[84], data[511]), (456, 123, 456, 1));
        history.upload(&mut data, 2.01, 0., 0.);
        assert_eq!(data[41], 456);
    }

    #[test]
    fn waveform_follows_design_and_releases_the_override() {
        let mut e = Effects::default();
        assert!(waveform(&e).is_none());
        for tint in [true, false] {
            e.song_tint = tint;
            for i in 0..3 {
                e.shader_designs = [i, i];
                e.shadertoy = CRIMSON.into();
                assert!(waveform(&e).unwrap().iter().all(|c| c.r() > c.b() && c.r() > c.g()));
                e.shadertoy = SAKURA.into();
                let [start, _, tail, _] = waveform(&e).unwrap();
                assert_eq!(start.g() > start.r(), i == 1);
                assert_eq!(tail.g() > tail.r(), i == 2);
            }
        }
        e.show_shadertoy = false;
        assert!(waveform(&e).is_none());
    }
}
