//! Poll GameController on the UI thread. A Switch Pro Controller can also
//! appear as virtual HID devices, so only one backend feeds the router.
use super::{Router, Sample};

#[derive(Clone, Copy)]
#[repr(C)]
struct Pad {
    identity: usize,
    sticks: [[f32; 2]; 2],
    held: u16,
    name: [u8; 96],
}

impl Pad {
    const EMPTY: Self = Self {
        identity: 0, sticks: [[0.; 2]; 2], held: 0, name: [0; 96],
    };

    fn label(&self) -> String {
        let n = self.name.iter().position(|&b| b == 0).unwrap_or(self.name.len());
        String::from_utf8_lossy(&self.name[..n]).into_owned()
    }
}

unsafe extern "C" {
    fn aes_read_gamepads(out: *mut Pad, capacity: usize) -> usize;
}

fn read(pads: &mut [Pad; 4]) -> &[Pad] {
    // The bridge writes at most capacity entries and retains no references.
    let count = unsafe { aes_read_gamepads(pads.as_mut_ptr(), pads.len()) };
    &pads[..count]
}

// Discovery is asynchronous. Let AppKit deliver its events between frames.
// Gameplay keeps polling independently for hot-plugged controllers.
pub(crate) fn initialize() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static FOUND: AtomicBool = AtomicBool::new(false);
    if FOUND.load(Ordering::Relaxed) || read(&mut [Pad::EMPTY; 4]).is_empty() {
        return;
    }
    let mut pad = crate::emulation::psx::Gamepad::new();
    if let Some(note) = pad.pump() {
        crate::boot_mark(&format!("GameController: {note}"));
        FOUND.store(true, Ordering::Relaxed);
    }
}

impl Router {
    pub(in crate::emulation) fn mac_sample(&mut self) -> Option<(usize, Option<String>)> {
        self.route_apple(read(&mut [Pad::EMPTY; 4]))
    }

    fn route_apple(&mut self, pads: &[Pad]) -> Option<(usize, Option<String>)> {
        // Keep HID support for sessions that only have a legacy gamepad.
        // Once Apple owns the session, a disconnect must clear its input
        // rather than resurrect a stale virtual HID mirror.
        if pads.is_empty() && !self.apple_input {
            return None;
        }
        self.apple_input = true;
        let mut note = None;
        for i in 0..self.devices.len() {
            if let Some(id) = self.devices[i]
                && !pads.iter().any(|pad| pad.identity == id)
            {
                self.devices[i] = None;
                self.samples[i] = Sample::default();
                self.center[i] = [false; 2];
                self.blocked[i] = 0;
                note = Some("GAMEPAD DISCONNECTED".to_owned());
            }
        }
        for pad in pads {
            let slot = self.devices.iter().position(|&id| id == Some(pad.identity))
                .or_else(|| self.devices.iter().position(Option::is_none));
            let Some(i) = slot else { continue };
            if self.devices[i].is_none() {
                self.devices[i] = Some(pad.identity);
                note = Some(format!("GAMEPAD CONNECTED — {}", pad.label()));
            }
            self.route(i, Sample { held: pad.held, sticks: pad.sticks, pressed: 0 });
        }
        Some((pads.len(), note))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_slots_survive_reordering_and_clear_on_disconnect() {
        let mut router = Router::default();
        let a = Pad { identity: 1, held: 1 << 14, ..Pad::EMPTY };
        let b = Pad { identity: 2, sticks: [[0.8, 0.], [0., -0.75]], ..Pad::EMPTY };
        router.begin_frame();
        assert!(router.route_apple(&[]).is_none());
        assert_eq!(router.route_apple(&[a, b]).unwrap().0, 2);
        assert_eq!(router.buttons, 1 << 14);
        assert_eq!(router.directions, 1 << 5);
        assert_eq!(router.sticks, b.sticks);
        router.begin_frame();
        assert!(router.route_apple(&[b, a]).unwrap().1.is_none());
        assert_eq!(router.devices, [Some(1), Some(2), None, None]);
        router.begin_frame();
        router.route_apple(&[b]);
        assert_eq!(router.buttons, 0);
        assert_eq!(router.devices[1], Some(2));
        router.begin_frame();
        assert_eq!(router.route_apple(&[]).unwrap().0, 0);
        assert_eq!(router.sticks, [[0.; 2]; 2]);
        assert_eq!(router.devices, [None; 4]);
        router.begin_frame();
        router.configure(None, true);
        router.route_apple(&[a]);
        assert_eq!(router.samples[0].pressed, a.held);
        assert_eq!(router.buttons, 0);
    }
}
