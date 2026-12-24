use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
    mpsc::{self, Receiver},
};

const PCM: &[u8; 68 * 48000 * 4] = asset!("starbound.pcm");
const CLIPS: [&[u8]; 7] = [
    asset!("clip0.h264"),
    asset!("clip1.h264"),
    asset!("clip2.h264"),
    asset!("clip3.h264"),
    asset!("clip4.h264"),
    asset!("clip5.h264"),
    asset!("clip6.h264"),
];

/// Zero means the library owns the output. Otherwise this is the next
/// device frame plus one. Only the callback consumes samples.
#[derive(Clone, Default)]
pub(crate) struct Sound(Arc<AtomicU64>);

impl Sound {
    pub fn start(&self) {
        self.0.store(1, Ordering::Release);
    }
    pub fn stop(&self) {
        self.0.store(0, Ordering::Release);
    }
    pub fn elapsed(&self, rate: u32) -> f32 {
        self.0.load(Ordering::Acquire).saturating_sub(1) as f32 / rate as f32
    }
    pub fn fill(&self, data: &mut [f32], channels: usize, rate: u32, volume: f32) -> bool {
        let token = self.0.load(Ordering::Acquire);
        if token == 0 {
            return false;
        }
        let mut frame = token - 1;
        for out in data.chunks_exact_mut(channels) {
            let position = frame * 48000;
            let at = (position / rate as u64) as usize;
            let frac = (position % rate as u64) as f32 / rate as f32;
            let sample = |i: usize, ch: usize| {
                let p = i * 4 + ch * 2;
                if p >= PCM.len() {
                    return 0.;
                }
                i16::from_le_bytes([PCM[p], PCM[p + 1]]) as f32 * (volume / 32768.)
            };
            let channel = |ch| {
                let a = sample(at, ch);
                a + (sample(at + 1, ch) - a) * frac
            };
            if channels == 1 {
                out[0] = (channel(0) + channel(1)) * 0.5;
            } else {
                out[0] = channel(0);
                out[1] = channel(1);
                out[2..].fill(0.);
            }
            frame += 1;
        }
        // An exit racing this callback must never restart the soundtrack.
        let _ = self
            .0
            .compare_exchange(token, frame + 1, Ordering::Release, Ordering::Relaxed);
        true
    }
}

fn decode(
    bytes: &[u8],
    mut render: impl FnMut(&openh264::decoder::DecodedYUV<'_>) -> bool,
) -> Result<bool, openh264::Error> {
    use openh264::formats::YUVSource;
    let mut decoder = openh264::decoder::Decoder::new()?;
    for unit in openh264::nal_units(bytes) {
        if let Some(frame) = decoder.decode(unit)? {
            assert_eq!(frame.dimensions(), (864, 616));
            if !render(&frame) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

pub struct Movies {
    receiver: Receiver<(usize, Vec<u8>)>,
    wanted: Arc<AtomicUsize>,
    next: usize,
}
impl Movies {
    pub fn new() -> Self {
        // Backpressure keeps only a few frames ahead. Closing About
        // disconnects the channel, including a blocked send.
        let (sender, receiver) = mpsc::sync_channel(4);
        let wanted = Arc::new(AtomicUsize::new(0));
        let clock = wanted.clone();
        std::thread::spawn(move || {
            for (index, clip) in CLIPS.into_iter().enumerate() {
                let mut next = index * 240;
                if clock.load(Ordering::Relaxed) >= next + 240 {
                    continue;
                }
                match decode(clip, |frame| {
                    let current = next;
                    next += 1;
                    // Keep the H.264 reference frames, but skip RGBA conversion
                    // and uploads that already missed their presentation time.
                    if current < clock.load(Ordering::Relaxed) && current % 4 != 0 {
                        return true;
                    }
                    let mut rgba = vec![0; 864 * 616 * 4];
                    frame.write_rgba8(&mut rgba);
                    sender.send((current, rgba)).is_ok()
                }) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(e) => {
                        eprintln!("About clip: {e}");
                        break;
                    }
                }
            }
        });
        Self {
            receiver,
            next: 0,
            wanted,
        }
    }
    pub fn frame(&mut self, seconds: f32) -> Option<Vec<u8>> {
        if !(30.95..58.95).contains(&seconds) {
            return None;
        }
        let target = ((seconds - 30.95) * 60.) as usize;
        self.wanted.store(target, Ordering::Relaxed);
        let mut newest = None;
        while self.next <= target {
            let Ok((index, rgba)) = self.receiver.try_recv() else {
                break;
            };
            newest = Some(rgba);
            self.next = index + 1;
        }
        newest
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn about_audio_releases_the_output() {
        let sound = Sound::default();
        let mut samples = vec![0.; 44100 * 2];
        assert!(!sound.fill(&mut samples, 2, 44100, 1.));
        sound.start();
        // The soft intro starts below the signal threshold. Check the fade-in
        // across several buffers while verifying the clock on every fill.
        let mut audible = false;
        for second in 1..=5 {
            assert!(sound.fill(&mut samples, 2, 44100, 1.));
            assert_eq!(sound.elapsed(44100), second as f32);
            audible |= samples.iter().any(|v| v.abs() > 0.01);
        }
        assert!(audible, "no signal above 0.01 in the first five seconds");
        sound.stop();
        samples.fill(0.25);
        assert!(!sound.fill(&mut samples, 2, 44100, 1.));
        assert!(samples.iter().all(|&v| v == 0.25));
    }
    #[test]
    fn gameplay_frames() {
        for bytes in CLIPS {
            let mut n = 0;
            decode(bytes, |_| {
                n += 1;
                true
            })
            .unwrap();
            assert_eq!(n, 240);
        }
    }
}

#[test]
#[ignore = "requires an active audio output"]
fn fresh_player_drives_the_about_clock() {
    // Exercise CPAL without a library item or audible test sound.
    let player = crate::audio::AudioPlayer::new().unwrap();
    player.set_volume(0.);
    let clock = player.about_sound();
    clock.start();
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(10));
        if clock.elapsed(player.output_rate()) > 0.05 {
            break;
        }
    }
    assert!(clock.elapsed(player.output_rate()) > 0.05);
    clock.stop();
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(clock.elapsed(player.output_rate()), 0.);
}
