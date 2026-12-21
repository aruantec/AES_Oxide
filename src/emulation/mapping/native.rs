//! Native input sources for the controller profile. Device state always
//! goes through Router::route, including remapping and the editor gate.
use super::{Router, Sample};
use crate::settings::PadSource;
use std::{
    cell::RefCell,
    ffi::c_void,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Devices::HumanInterfaceDevice::*,
        Foundation::HINSTANCE,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::GetActiveWindow,
            Input::XboxController::{XINPUT_STATE, XInputGetState},
        },
    },
    core::{BOOL, GUID, Interface},
};

const PERIOD: Duration = Duration::from_secs(1);

fn axis(x: i16, y: i16) -> [f32; 2] {
    let v = [x, y].map(|a| (a as f32 / 32767.).clamp(-1., 1.));
    if v[0] * v[0] + v[1] * v[1] < 0.01 {
        [0.; 2]
    } else {
        v
    }
}

fn x_sample(state: XINPUT_STATE) -> Sample {
    let p = state.Gamepad;
    let mut held = 0;
    for (i, b) in [5, 6, 7, 4, 0, 3, 1, 2, 16, 16, 8, 9, 15, 13, 12, 14]
        .into_iter()
        .enumerate()
    {
        if u32::from(p.wButtons.0) & (1u32 << b) != 0 {
            held |= 1 << i;
        }
    }
    held |= u16::from(p.bLeftTrigger > 30) << 8 | u16::from(p.bRightTrigger > 30) << 9;
    Sample {
        held,
        sticks: [axis(p.sThumbLX, p.sThumbLY), axis(p.sThumbRX, p.sThumbRY)],
        ..Default::default()
    }
}

#[derive(Default)]
struct XSlot {
    previous: Option<(Instant, Sample)>,
    missed: bool,
}

impl XSlot {
    fn poll(&mut self, scan: bool, read: impl FnOnce() -> Option<Sample>) -> Option<Sample> {
        if !scan && self.previous.is_none() {
            return None;
        }
        // A single missed poll should not take a live pad out of the
        // active set until the next discovery scan. Never filter a real
        // neutral report, or replay a sample after a pause.
        if let Some(sample) = read() {
            self.previous = Some((Instant::now(), sample));
            self.missed = false;
            return Some(sample);
        }
        if !self.missed
            && let Some((t, sample)) = self.previous
            && t.elapsed() < Duration::from_millis(50)
        {
            self.missed = true;
            return Some(sample);
        }
        self.previous = None;
        None
    }
}

#[derive(Default)]
pub(super) struct Inputs {
    slots: [XSlot; 4],
    last: Option<Instant>,
    direct: bool,
    auto_xinput: bool,
}

impl Drop for Inputs {
    fn drop(&mut self) {
        if self.direct {
            let _ = DIRECT.try_with(|d| d.replace(None));
        }
    }
}
impl Inputs {
    fn xinput(&mut self) -> [Option<Sample>; 4] {
        let scan = self.last.is_none_or(|t| t.elapsed() >= PERIOD);
        if scan {
            self.last = Some(Instant::now());
        }
        std::array::from_fn(|i| {
            self.slots[i].poll(scan, || {
                let mut state = XINPUT_STATE::default();
                (unsafe { XInputGetState(i as u32, &mut state) } == 0).then(|| x_sample(state))
            })
        })
    }
}

// DirectInput interfaces stay on the polling thread, even though sessions
// are constructed on a different worker.
thread_local! {
    static DIRECT: RefCell<Option<Direct>> = const { RefCell::new(None) };
}
// The SDK format is static data in dinput8.lib with GUIDs from dxguid.lib.
#[link(name = "dxguid")]
unsafe extern "C" {}
#[link(name = "dinput8", kind = "static", modifiers = "-bundle")]
unsafe extern "C" {
    static c_dfDIJoystick2: DIDATAFORMAT;
}

struct Direct {
    devices: [Option<(GUID, IDirectInputDevice8W)>; 4],
    api: IDirectInput8W,
    refresh: Option<Instant>,
}

unsafe extern "system" fn enumerate(info: *mut DIDEVICEINSTANCEW, ctx: *mut c_void) -> BOOL {
    // EnumDevices is synchronous and the caller owns this list.
    let ids = unsafe { &mut *ctx.cast::<Vec<GUID>>() };
    ids.push(unsafe { (*info).guidInstance });
    BOOL::from(ids.len() < 4)
}

impl Direct {
    fn open() -> Option<Self> {
        let mut ptr = std::ptr::null_mut();
        let api = unsafe {
            let module = GetModuleHandleW(None).ok()?;
            DirectInput8Create(
                HINSTANCE(module.0),
                0x800,
                &IDirectInput8W::IID,
                &mut ptr,
                None,
            )
            .ok()?;
            IDirectInput8W::from_raw(ptr)
        };
        Some(Self {
            api,
            devices: Default::default(),
            refresh: None,
        })
    }
    fn refresh(&mut self) {
        if self.refresh.is_some_and(|t| t.elapsed() < PERIOD) {
            return;
        }
        self.refresh = Some(Instant::now());
        let mut ids = Vec::<GUID>::with_capacity(4);
        unsafe {
            let hwnd = GetActiveWindow();
            if hwnd.0.is_null() {
                return;
            }
            if self
                .api
                .EnumDevices(
                    DI8DEVCLASS_GAMECTRL,
                    Some(enumerate),
                    std::ptr::from_mut(&mut ids).cast(),
                    DIEDFL_ATTACHEDONLY,
                )
                .is_err()
            {
                return;
            }
            for slot in &mut self.devices {
                if slot.as_ref().is_some_and(|(id, _)| !ids.contains(id)) {
                    *slot = None;
                }
            }
            for id in ids {
                if self.devices.iter().flatten().any(|(old, _)| *old == id) {
                    continue;
                }
                let mut device = None;
                if self.api.CreateDevice(&id, &mut device, None).is_err() {
                    continue;
                }
                let Some(device) = device else { continue };
                let mut format = c_dfDIJoystick2;
                if device.SetDataFormat(&mut format).is_ok()
                    && device
                        .SetCooperativeLevel(hwnd, DISCL_FOREGROUND | DISCL_NONEXCLUSIVE)
                        .is_ok()
                {
                    let _ = device.Acquire();
                    if let Some(slot) = self.devices.iter_mut().find(|s| s.is_none()) {
                        *slot = Some((id, device));
                    }
                }
            }
        }
    }
    fn read(&mut self) -> [Option<Sample>; 4] {
        self.refresh();
        std::array::from_fn(|i| {
            let (_, dev) = self.devices[i].as_ref()?;
            let mut s = DIJOYSTATE2::default();
            unsafe {
                let read = |s: &mut DIJOYSTATE2| {
                    let _ = dev.Poll();
                    dev.GetDeviceState(
                        size_of::<DIJOYSTATE2>() as u32,
                        std::ptr::from_mut(s).cast(),
                    )
                };
                // Some non-polled pads report success on Poll even after focus loss.
                if read(&mut s).is_err() {
                    dev.Acquire().ok()?;
                    read(&mut s).ok()?;
                }
            }
            Some(di_sample(&s))
        })
    }
}
fn di_sample(s: &DIJOYSTATE2) -> Sample {
    let mut held = 0;
    for (i, b) in [14, 13, 15, 12, 10, 11, 8, 9, 0, 3, 1, 2]
        .into_iter()
        .enumerate()
    {
        if s.rgbButtons[i] & 128 != 0 {
            held |= 1 << b;
        }
    }
    let pov = s.rgdwPOV[0];
    if pov < 36000 {
        held |= [1, 3, 2, 6, 4, 12, 8, 9][((pov + 2250) / 4500 % 8) as usize] << 4;
    }
    // A standard joystick reports unsigned absolute values with Y down.
    let pair = |x: i32, y: i32| {
        axis(
            (x.clamp(0, 65535) - 32768) as i16,
            (32767 - y.clamp(0, 65535)) as i16,
        )
    };
    let right = if s.lRx != 0 || s.lRy != 0 {
        pair(s.lRx, s.lRy)
    } else if s.lZ != 0 || s.lRz != 0 {
        pair(s.lZ, s.lRz)
    } else {
        [0.; 2]
    };
    Sample {
        held,
        sticks: [pair(s.lX, s.lY), right],
        ..Default::default()
    }
}

impl Router {
    pub(super) fn auto_label(&self) -> &'static str {
        if self.source != PadSource::Auto || self.devices.iter().all(Option::is_none) {
            "Auto"
        } else if self.native.auto_xinput {
            "Auto (XInput)"
        } else {
            "Auto (Windows Gaming Input)"
        }
    }

    pub(in crate::emulation) fn native_sample(
        &mut self,
        g: Option<&gilrs::Gilrs>,
    ) -> Option<usize> {
        use PadSource::*;
        let direct = self.source == DirectInput;
        if self.native.direct && !direct {
            DIRECT.with(|d| d.replace(None));
        }
        self.native.direct = direct;
        self.native.auto_xinput = false;
        let samples = match self.source {
            WindowsGamingInput => return None,
            DirectInput => DIRECT.with(|d| {
                let mut state = d.borrow_mut();
                if state.is_none() {
                    *state = Direct::open();
                }
                state.as_mut().map(Direct::read).unwrap_or_default()
            }),
            Auto | XInput => {
                if self.source == Auto
                    && g.is_some_and(|g| {
                        g.gamepads()
                            .any(|(_, p)| p.uuid() != [0; 16] && p.vendor_id() != Some(0x045e))
                    })
                {
                    return None;
                }
                let v = self.native.xinput();
                if self.source == Auto && v.iter().all(Option::is_none) {
                    return None;
                }
                self.native.auto_xinput = self.source == Auto;
                v
            }
        };
        let base = if direct {
            usize::MAX - 7
        } else {
            usize::MAX - 3
        };
        let mut count = 0;
        for (i, s) in samples.into_iter().enumerate() {
            let id = s.map(|_| base + i);
            if self.devices[i] != id {
                self.devices[i] = id;
                self.samples[i] = Sample::default();
                self.center[i] = [false; 2];
                self.blocked[i] = 0;
            }
            if let Some(raw) = s {
                count += 1;
                self.route(i, raw);
            }
        }
        Some(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn xi_transient_failure_does_not_drop_the_stick_for_a_scan_period() {
        let mut slot = XSlot::default();
        let held = Sample { sticks: [[0., 1.], [0., 0.]], ..Default::default() };
        slot.poll(true, || Some(held));
        assert_eq!(slot.poll(false, || None).unwrap().sticks, held.sticks);
        let release = slot.poll(false, || Some(Sample::default())).unwrap();
        assert_eq!(release.sticks[0], [0.; 2]);
        assert!(slot.poll(false, || None).is_some());
        assert!(slot.poll(false, || None).is_none());
        assert!(slot.poll(false, || panic!("disconnected slot polled early")).is_none());
        assert!(slot.poll(true, || Some(held)).is_some());
    }

    #[test]
    fn xi_steers_while_accelerating() {
        let mut s = XINPUT_STATE::default();
        s.Gamepad.wButtons.0 = 0x1000;
        s.Gamepad.sThumbLX = -32768;
        s.Gamepad.sThumbLY = -1;
        s.Gamepad.sThumbRX = -1;
        let sample = x_sample(s);
        assert_eq!(sample.held, aruanpsx::buttons::CROSS);
        assert_eq!(sample.sticks[0][0], -1.);
        assert_eq!(sample.sticks[1], [0., 0.]);
        s.Gamepad.sThumbLX = 32767;
        assert_eq!(x_sample(s).sticks[0][0], 1.);
    }

    #[test]
    fn direct_input_hat_axes_and_button() {
        let mut s = DIJOYSTATE2::default();
        s.rgdwPOV[0] = 31500;
        s.lX = 65535;
        s.lY = 32767;
        s.rgbButtons[1] = 128;
        let v = di_sample(&s);
        assert_eq!(v.sticks[0], [1., 0.]);
        s.lX = 0;
        s.lY = 0;
        assert_eq!(di_sample(&s).sticks[0], [-1., 1.]);
        assert_eq!(
            v.held,
            aruanpsx::buttons::CIRCLE | aruanpsx::buttons::UP | aruanpsx::buttons::LEFT
        );
    }

    #[test]
    #[ignore = "requires a connected Windows controller"]
    fn connected_controller_source() {
        let mut router = Router::default();
        let g = gilrs::Gilrs::new().ok();
        router.begin_frame();
        let count = router.native_sample(g.as_ref());
        eprintln!("{} native count {count:?}", router.auto_label());
        router.source = PadSource::XInput;
        let n = router.native_sample(g.as_ref()).unwrap();
        assert!(n > 0);
        let mut lo = 0f32;
        let mut hi = 0f32;
        let mut bits = 0u16;
        for _ in 0..250 {
            router.begin_frame();
            router.native_sample(g.as_ref());
            lo = lo.min(router.sticks[0][0]);
            hi = hi.max(router.sticks[0][0]);
            bits |= router.buttons;
            std::thread::sleep(Duration::from_millis(16));
        }
        eprintln!("XInput live {n}, left X {lo}..{hi}, buttons {bits:#06x}");
        let mut d = Direct::open().expect("DirectInput8");
        let mut ids = Vec::<GUID>::with_capacity(4);
        unsafe {
            d.api
                .EnumDevices(
                    DI8DEVCLASS_GAMECTRL,
                    Some(enumerate),
                    std::ptr::from_mut(&mut ids).cast(),
                    DIEDFL_ATTACHEDONLY,
                )
                .unwrap()
        };
        eprintln!("DirectInput attached {}", ids.len());
        for id in ids {
            let mut device = None;
            let mut format = unsafe { c_dfDIJoystick2 };
            assert_eq!(format.dwDataSize as usize, size_of::<DIJOYSTATE2>());
            unsafe {
                d.api.CreateDevice(&id, &mut device, None).unwrap();
                device.unwrap().SetDataFormat(&mut format).unwrap();
            }
        }
        let _ = d.read();
    }
}
