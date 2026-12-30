//! Controller mapping is between physical input and the existing per-core adapters.
//! Keep raw input separate so an unbound control can still select itself in the editor.
mod controller;
#[cfg(windows)]
mod native;
mod overlay;

use super::{Session, psx};
use crate::settings::{PadMap, PadProfiles};
use gilrs::{Axis, Button};
pub(super) use overlay::{Editor, ice_controls};
pub(crate) use overlay::ice_surface;
pub(crate) use overlay::{ComboItems, ice_combo, settings_combo, show_combo};
use std::collections::HashSet;

// Indices match the shared digital packet. Bits 1 and 2 are the thumb clicks.
const BUTTONS: [Button; 16] = [
    Button::Select,
    Button::LeftThumb,
    Button::RightThumb,
    Button::Start,
    Button::DPadUp,
    Button::DPadRight,
    Button::DPadDown,
    Button::DPadLeft,
    Button::LeftTrigger2,
    Button::RightTrigger2,
    Button::LeftTrigger,
    Button::RightTrigger,
    Button::North,
    Button::East,
    Button::South,
    Button::West,
];
const INPUT: [&str; 18] = [
    "Select",
    "L3 / Left click",
    "R3 / Right click",
    "Start",
    "D-Pad Up",
    "D-Pad Right",
    "D-Pad Down",
    "D-Pad Left",
    "LT / L2",
    "RT / R2",
    "LB / L1",
    "RB / R1",
    "Y / Triangle",
    "B / Circle",
    "A / Cross",
    "X / Square",
    "Left Stick",
    "Right Stick",
];
const NONE: u8 = 255;

#[derive(Default, Copy, Clone)]
struct Sample {
    held: u16,
    pressed: u16,
    sticks: [[f32; 2]; 2],
}

#[derive(Default)]
pub(super) struct Router {
    #[cfg(windows)]
    native: native::Inputs,
    #[cfg(windows)]
    source: crate::settings::PadSource,
    pub buttons: u16,
    pub(super) menu_bits: u16,
    pub(super) menu_chord: bool,
    pub(super) menu_enabled: bool,
    pub(super) quick_state: Option<psx::StateReq>,
    pub directions: u16,
    pub sticks: [[f32; 2]; 2],
    maps: [PadMap; 4],
    devices: [Option<usize>; 4],
    samples: [Sample; 4],
    taps: Vec<(usize, u16)>,
    blocked: [u16; 4],
    center: [[bool; 2]; 4],
    editing: bool,
}

fn strength(v: [f32; 2]) -> f32 {
    v[0] * v[0] + v[1] * v[1]
}

fn remap(map: &PadMap, mut bits: u16) -> u16 {
    let mut result = 0u16;
    while bits != 0 {
        let i = bits.trailing_zeros() as usize;
        result |= 1u16.checked_shl(map.buttons[i] as u32).unwrap_or(0);
        bits &= bits - 1;
    }
    result
}

impl Router {
    pub(super) fn configure(&mut self, bank: Option<&PadProfiles>, editing: bool) {
        #[cfg(windows)]
        {
            self.source = bank.and_then(|b| b.profiles.get(b.active))
                .map(|p| p.source).unwrap_or_default();
        }
        self.maps = bank
            .and_then(|b| b.profiles.get(b.active))
            .map(|p| p.pads)
            .unwrap_or_default();
        self.editing = editing;
    }

    pub(super) fn begin_frame(&mut self) {
        self.taps.clear();
        self.quick_state = None;
        self.buttons = 0;
        self.menu_bits = 0;
        self.menu_chord = false;
        self.directions = 0;
        self.sticks = Default::default();
    }

    pub(super) fn press(&mut self, id: usize, key: Button) {
        if self.editing
            && let Some(i) = BUTTONS.iter().position(|&b| b == key)
        {
            self.taps.push((id, 1 << i));
        }
    }

    pub(super) fn sample(&mut self, g: &gilrs::Gilrs, unknown: &HashSet<(usize, u32)>) {
        // Keep a connected pad in its own slot even if an earlier pad disconnects.
        for i in 0..4 {
            if let Some(id) = self.devices[i]
                && !g.gamepads().any(|(p, _)| usize::from(p) == id)
            {
                self.devices[i] = None;
                self.samples[i] = Sample::default();
                self.center[i] = [false; 2];
                self.blocked[i] = 0;
            }
        }
        for (id, pad) in g.gamepads() {
            let id = usize::from(id);
            let mut raw = Sample::default();
            for (i, button) in BUTTONS.iter().enumerate() {
                if pad.is_pressed(*button) {
                    raw.held |= 1 << i;
                }
            }
            for (ordinal, bit) in [(8, 0), (9, 3), (10, 1), (11, 2)] {
                if unknown.contains(&(id, ordinal)) {
                    raw.held |= 1 << bit;
                }
            }
            raw.sticks = [
                [pad.value(Axis::LeftStickX), pad.value(Axis::LeftStickY)],
                [pad.value(Axis::RightStickX), pad.value(Axis::RightStickY)],
            ];
            let slot = self
                .devices
                .iter()
                .position(|&p| p == Some(id))
                .or_else(|| self.devices.iter().position(Option::is_none));
            if let Some(i) = slot {
                self.devices[i] = Some(id);
                for &(_, mask) in self.taps.iter().filter(|(p, _)| *p == id) {
                    raw.pressed |= mask;
                }
                self.route(i, raw);
            } else if !self.editing {
                self.merge(raw.held, raw.sticks);
            }
        }
    }

    fn route(&mut self, i: usize, mut raw: Sample) {
        let previous = self.samples[i].held;
        raw.pressed |= raw.held & !previous;
        self.samples[i] = raw;
        if self.menu_enabled {
            self.menu_bits |= raw.held;
            let [x, y] = raw.sticks[0];
            for (far, bit) in [(y > 0.6, 4), (x > 0.6, 5), (y < -0.6, 6), (x < -0.6, 7)] {
                if far { self.menu_bits |= 1 << bit; }
            }
            const BOTH: u16 = aruanps2::pad::BTN_L3 | aruanps2::pad::BTN_R3;
            if raw.held & BOTH == BOTH {
                self.menu_chord = true;
                self.blocked[i] |= BOTH;
            }
        }
        if self.editing {
            self.blocked[i] = raw.held;
            self.center[i] = raw.sticks.map(|s| strength(s) > 0.16);
            return;
        }
        // A button used to inspect the model must be released before reaching the game.
        self.blocked[i] &= raw.held;
        let mut sticks = raw.sticks;
        for (s, wait) in sticks.iter_mut().zip(&mut self.center[i]) {
            *wait &= strength(*s) > 0.09;
            if *wait {
                *s = [0.; 2];
            }
        }
        if self.maps[i].swap_sticks {
            sticks.swap(0, 1);
        }
        // A physical chord belongs to a single controller. Check it before
        // remapping, and keep its shoulder out of the game until released.
        const L3: u16 = 1 << 1;
        const L1: u16 = 1 << 10;
        const R1: u16 = 1 << 11;
        if previous & raw.held & L3 != 0 && self.blocked[i] & L3 == 0 {
            let press = raw.pressed & !previous & !self.blocked[i] & (L1 | R1);
            if press != 0 {
                self.blocked[i] |= press;
                if self.quick_state.is_none() {
                    self.quick_state = match press {
                        R1 => Some(psx::StateReq::Save(psx::QUICK_STATE)),
                        L1 => Some(psx::StateReq::Load(psx::QUICK_STATE)),
                        _ => None,
                    };
                }
            }
        }
        self.merge(remap(&self.maps[i], raw.held & !self.blocked[i]), sticks);
    }

    pub(super) fn remote(&mut self) {
        if self.editing || !aes_companion::streaming() { return; }
        let pad = aes_companion::pad();
        let mut sticks = pad.sticks;
        if self.maps[0].swap_sticks { sticks.swap(0, 1); }
        self.merge(remap(&self.maps[0], pad.held), sticks);
    }

    fn merge(&mut self, bits: u16, sticks: [[f32; 2]; 2]) {
        self.buttons |= bits;
        let [x, y] = sticks[0];
        for (amount, bit) in [(y, 4), (x, 5), (-y, 6), (-x, 7)] {
            if amount > 0.5 {
                self.directions |= 1 << bit;
            }
        }
        for (cur, v) in self.sticks.iter_mut().zip(sticks) {
            if strength(v) > strength(*cur) {
                *cur = v;
            }
        }
    }
}

impl Session {
    pub(super) fn pad_mut(&mut self) -> Option<&mut psx::Gamepad> {
        Some(match self {
            Self::External(_) => return None,
            Self::Psx(s) => &mut s.gamepad,
            Self::Ps4(s) => &mut s.gamepad,
            Self::Xbox(s) => &mut s.gamepad,
            Self::Ps2(s) => &mut s.gamepad,
            Self::Psp(s) => &mut s.gamepad,
            Self::Gcn(s) => &mut s.gamepad,
            Self::Cps(s) => &mut s.gamepad,
            Self::Dos(s) => &mut s.gamepad,
            Self::Nes(s) => &mut s.gamepad,
            Self::Snes(s) => &mut s.gamepad,
            Self::Gba(s) => &mut s.gamepad,
            Self::Md(s) => &mut s.gamepad,
            Self::N3ds(s) => &mut s.gamepad,
            Self::N64(s) => &mut s.gamepad,
            Self::Dc(s) => &mut s.gamepad,
            Self::Sat(s) => &mut s.gamepad,
        })
    }

    // Labels are in the same order as BUTTONS. Empty entries are unavailable.
    pub(super) fn pad_targets(&self) -> [&'static str; 16] {
        let mut t = [
            "Select",
            "",
            "",
            "Start",
            "D-Pad Up",
            "D-Pad Right",
            "D-Pad Down",
            "D-Pad Left",
            "L2",
            "R2",
            "L1",
            "R1",
            "Triangle",
            "Circle",
            "Cross",
            "Square",
        ];
        let arcade = matches!(self, Self::Cps(_))
            || matches!(self, Self::Psx(s) if s.namco)
            || matches!(self, Self::Dc(s) if s.is_arcade());
        if arcade {
            t[0] = "Insert Coin";
            t[2] = "Pause";
            t[8..].copy_from_slice(&[
                "", "", "Button 5", "Button 6", "Button 4", "Button 2", "Button 1", "Button 3",
            ]);
            return t;
        }
        match self {
            Self::Xbox(_) => {
                t[..4].copy_from_slice(&["Back", "L3", "R3", "Start"]);
                t[8..].copy_from_slice(&["LT", "RT", "White", "Black", "Y", "B", "A", "X"]);
            }
            Self::Ps4(_) => {
                t[0] = "Touchpad";
                t[1] = "L3";
                t[2] = "R3";
                t[3] = "Options";
            }
            Self::Ps2(_) => {
                t[1] = "L3";
                t[2] = "R3";
            }
            Self::Gcn(_) => {
                t[0] = "";
                t[8..].copy_from_slice(&["L", "R", "Half R", "Z", "Y", "X", "A", "B"]);
            }
            Self::Psp(_) => t[8..12].copy_from_slice(&["", "", "L", "R"]),
            Self::Dos(_) => { t[0] = "Esc"; t[3] = "Enter"; t[8..].copy_from_slice(&["", "", "", "", "Shift", "Ctrl", "Space", "Alt"]); }
            Self::Nes(_) => t[8..].copy_from_slice(&["", "", "", "", "Turbo A", "A", "B", "Turbo B"]),
            Self::Snes(_) | Self::N3ds(_) => {
                if matches!(self, Self::N3ds(_)) { t[2] = "Toggle overlay"; }
                t[8..].copy_from_slice(&["", "", "L", "R", "X", "A", "B", "Y"])
            }
            Self::Gba(_) => t[8..].copy_from_slice(&["", "", "L", "R", "", "A", "B", ""]),
            Self::N64(_) => {
                t[0] = "";
                t[8..].copy_from_slice(&["Z (LT)", "Z (RT)", "L", "R", "C Left", "C Down", "A", "B"]);
            }
            Self::Sat(_) | Self::Md(_) => {
                let sat = matches!(self, Self::Sat(_));
                t[0] = if sat { "" } else { "Mode" };
                t[8..].copy_from_slice(&[
                    if sat { "L" } else { "" },
                    if sat { "R" } else { "" },
                    "X",
                    "Z",
                    "Y",
                    "C",
                    "B",
                    "A",
                ]);
            }
            Self::Dc(_) => {
                t[0] = "";
                t[8..].copy_from_slice(&["L (LT)", "R (RT)", "L (LB)", "R (RB)", "Y", "B", "A", "X"]);
            }
            _ => {}
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aruanpsx::buttons as b;

    #[test]
    fn quick_menu_requires_both_sticks_on_one_pad_and_blocks_until_release() {
        use aruanps2::pad::{BTN_L3 as L, BTN_R3 as R};
        let mut router = Router::default();
        router.menu_enabled = true;
        let mut tick = |first, second| {
            router.begin_frame();
            router.route(0, Sample { held: first, ..Default::default() });
            router.route(1, Sample { held: second, ..Default::default() });
            (router.menu_chord, router.buttons)
        };
        assert_eq!(tick(R, 0), (false, R));
        assert_eq!(tick(R, L), (false, R | L));
        assert_eq!(tick(L | R, 0), (true, 0));
        assert_eq!(tick(R, 0), (false, 0));
        assert_eq!(tick(0, 0), (false, 0));
        assert_eq!(tick(L, 0), (false, L));
    }

    #[test]
    fn quick_states_use_one_pad_and_consume_the_shoulder_until_release() {
        let mut router = Router::default();
        let mut tick = |first, second| {
            router.begin_frame();
            router.route(0, Sample { held: first, ..Default::default() });
            router.route(1, Sample { held: second, ..Default::default() });
            (router.quick_state, router.buttons)
        };
        use psx::{StateReq, QUICK_STATE};
        let (l3, l1, r1, l2) = (2, 1 << 10, 1 << 11, 1 << 8);
        assert_eq!(tick(l3, 0), (None, l3));
        assert_eq!(tick(l3, r1), (None, l3 | r1));
        assert_eq!(tick(l3 | r1, 0), (Some(StateReq::Save(QUICK_STATE)), l3));
        assert_eq!(tick(l3 | r1, 0), (None, l3));
        assert_eq!(tick(r1, 0), (None, 0));
        tick(0, 0);
        assert_eq!(tick(r1, 0), (None, r1));
        assert_eq!(tick(r1 | l3, 0), (None, r1 | l3));
        assert_eq!(tick(l3 | l2, 0), (None, l2 | l3));
        assert_eq!(tick(l3 | l1, 0), (Some(StateReq::Load(QUICK_STATE)), l3));
        tick(l3, 0);
        assert_eq!(tick(l3 | l1 | r1, 0), (None, l3));
    }

    #[test]
    fn default_preserves_all_buttons_and_chords() {
        let map = PadMap::default();
        for buttons in 0..=u16::MAX {
            assert_eq!(remap(&map, buttons), buttons);
        }
        assert_eq!(remap(&map, 1 << 2), super::super::arcade_controls::PAUSE);
        let mut map = map;
        map.buttons[14] = 13;
        map.buttons[12] = NONE;
        assert_eq!(
            remap(&map, b::CROSS | b::TRIANGLE | b::START),
            b::CIRCLE | b::START
        );
    }

    #[test]
    fn mappings_survive_reload_and_apply_before_pads_are_merged() {
        use crate::settings::Emulation;
        let mut config: Emulation = serde_json::from_str("{}").unwrap();
        assert!(config.gamepads.is_empty());
        let bank = config.gamepads.entry("ps2".into()).or_default();
        bank.profiles.push(Default::default());
        bank.active = 1;
        bank.playstation = true;
        bank.profiles[1].pads[1].buttons[14] = 13;
        bank.profiles[1].pads[1].swap_sticks = true;
        bank.profiles[1].source = crate::settings::PadSource::DirectInput;
        let loaded: Emulation = serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
        let mut router = Router::default();
        assert!(loaded.gamepads["ps2"].playstation);
        assert!(loaded.gamepads["ps2"].profiles[1].source == crate::settings::PadSource::DirectInput);
        router.configure(loaded.gamepads.get("ps2"), false);
        let a = Sample {
            held: b::CROSS,
            ..Default::default()
        };
        router.route(
            1,
            Sample {
                sticks: [[0., 0.], [0.8, 0.]],
                ..a
            },
        );
        assert_eq!(router.buttons, b::CIRCLE);
        assert_eq!(router.directions, b::RIGHT);
        router.route(0, a);
        assert_eq!(router.buttons, b::CROSS | b::CIRCLE);
        router.begin_frame();
        router.configure(loaded.gamepads.get("psp"), false);
        router.route(1, a);
        assert_eq!(router.buttons, b::CROSS);
    }

    #[test]
    fn inspecting_controls_cannot_fire_in_the_game_until_released() {
        let mut router = Router::default();
        router.configure(None, true);
        let held = Sample {
            held: b::START | b::CROSS,
            sticks: [[0., 1.], [0., 0.]],
            ..Default::default()
        };
        router.route(0, held);
        assert_eq!(router.samples[0].pressed, held.held);
        assert_eq!(router.buttons, 0);
        router.configure(None, false);
        router.route(0, held);
        assert_eq!(router.buttons, 0);
        assert_eq!(router.directions, 0);
        assert_eq!(router.sticks, [[0.; 2]; 2]);
        router.route(0, Sample::default());
        router.route(0, held);
        assert_eq!(router.buttons, held.held);
        assert_eq!(router.directions, b::UP);
    }
}
