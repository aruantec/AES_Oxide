use aruannex::snes::coproc::{CartMem, Coprocessor};
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};
struct Cabinet(Arc<AtomicU32>, [u8; 16], bool);
impl Coprocessor for Cabinet {
    // DIP defaults, active-low coin switch and battery-free credit RAM.
    // The guest handles edge detection and credit accounting.
    fn read(&mut self, a: u32, _: &mut CartMem) -> Option<u8> {
        match a {
            // The FF2 dump points to an undumped RAM bootstrap. Route reset
            // to the verified initialization entry without modifying the ROM.
            0xfffc if self.2 => Some(0x54),
            0xfffd if self.2 => Some(0x89),
            0x770071 => Some(if self.2 { 0xff } else { 0x33 }),
            0x770073 => Some(1),
            0x770079 => Some(
                if self.0.load(Ordering::Relaxed) & u32::from(aruanpsx::buttons::SELECT) != 0 {
                    254
                } else {
                    255
                },
            ),
            0x781000..=0x78100f => Some(self.1[(a & 15) as usize]),
            _ => None,
        }
    }
    fn write(&mut self, a: u32, v: u8, _: &mut CartMem) -> bool {
        if (0x781000..=0x78100f).contains(&a) {
            self.1[(a & 15) as usize] = v;
            true
        } else {
            false
        }
    }
    fn catch_up(&mut self, _: u64, _: &mut CartMem) {}
    fn describe(&self) -> String {
        format!("Cabinet credits {}", self.1[0])
    }
    fn reset(&mut self) {
        self.1.fill(0)
    }
    fn save(&self, w: &mut aruannex_snap::Writer) {
        w.bytes(&self.1)
    }
    fn load(&mut self, r: &mut aruannex_snap::Reader) -> aruannex_snap::Result<()> {
        r.bytes_into(&mut self.1)
    }
}

pub(super) fn machine(
    program: &[u8],
    pad: Arc<AtomicU32>,
    ff2: bool,
) -> Result<aruannex::snes::Snes, String> {
    use aruannex::snes::{Snes, cart::Cart};
    let mut s = Snes::new(Cart::parse(
        program,
        if ff2 { "ffight2b.sfc" } else { "kinstb.sfc" },
    )?)?;
    s.bus.coproc = Some(Box::new(Cabinet(pad, [0; 16], ff2)));
    if ff2 {
        s.reset();
    }
    Ok(s)
}

#[test]
#[ignore = "requires ARUAN_KI_ZIP"]
fn cabinet_play() {
    let path = std::env::var_os("ARUAN_KI_ZIP").unwrap();
    let aruanarcade::ArcadeSet::KiCabinet(program) =
        aruanarcade::load(std::path::Path::new(&path)).unwrap()
    else {
        panic!("wrong board")
    };
    let pad = Arc::new(AtomicU32::new(0));
    let mut s = machine(&program, pad.clone(), false).unwrap();
    let mut audible = false;
    let mut capture = std::env::var_os("ARUAN_CABINET_AUDIO").map(|dir| {
        std::io::BufWriter::new(
            std::fs::File::create(std::path::PathBuf::from(dir).join("kinstb-check.raw")).unwrap(),
        )
    });
    for frame in 0..=1800 {
        let buttons = match frame {
            600..=609 => super::b::SELECT,
            650..=661 => super::b::START,
            n if n > 700 && n % 60 < 8 => super::b::CIRCLE,
            _ => 0,
        };
        pad.store(buttons.into(), Ordering::Relaxed);
        s.set_inputs(super::pad_inputs(buttons));
        s.run_frame();
        let audio = s.take_audio();
        audible |= audio.iter().any(|&v| v != 0);
        if let Some(f) = &mut capture {
            use std::io::Write;
            for x in audio {
                f.write_all(&x.to_le_bytes()).unwrap();
            }
        }
        if frame == 640 {
            assert_eq!(
                s.bus.coproc.as_ref().unwrap().describe(),
                "Cabinet credits 1"
            );
        }
        if frame == 900 {
            assert_eq!(
                s.bus.coproc.as_ref().unwrap().describe(),
                "Cabinet credits 0"
            );
            let state = s.save_state();
            s.load_state(&state).unwrap();
        }
    }
    assert!(audible);
    assert!(s.framebuffer().0.windows(2).any(|p| p[0] != p[1]));
}

#[test]
#[ignore = "requires ARUAN_FF2_ZIP"]
fn ff2_play() {
    let path = std::env::var_os("ARUAN_FF2_ZIP").unwrap();
    let aruanarcade::ArcadeSet::FinalFight2(program) =
        aruanarcade::load(std::path::Path::new(&path)).unwrap()
    else {
        panic!("wrong board")
    };
    let pad = Arc::new(AtomicU32::new(0));
    let mut s = machine(&program, pad.clone(), true).unwrap();
    assert_eq!(s.cpu.pc, 0x8954);
    let mut audible = false;
    let mut capture = std::env::var_os("ARUAN_CABINET_AUDIO").map(|dir| {
        std::io::BufWriter::new(
            std::fs::File::create(std::path::PathBuf::from(dir).join("ffight2b-check.raw"))
                .unwrap(),
        )
    });
    for i in 0..=1800 {
        let bits = match i {
            600..=609 => super::b::SELECT,
            650..=661 => super::b::START,
            n if n > 1100 => super::b::RIGHT | if n % 30 < 8 { super::b::SQUARE } else { 0 },
            n if n > 700 && n % 60 < 8 => super::b::CIRCLE,
            _ => 0,
        };
        pad.store(bits.into(), Ordering::Relaxed);
        s.set_inputs(super::pad_inputs(bits));
        s.run_frame();
        let audio = s.take_audio();
        audible |= audio.iter().any(|&v| v != 0);
        if let Some(f) = &mut capture {
            use std::io::Write;
            for x in audio {
                f.write_all(&x.to_le_bytes()).unwrap();
            }
        }
        if i == 640 {
            assert_eq!(s.peek(0x7eadce), 1);
        }
        if i == 900 {
            let st = s.save_state();
            s.load_state(&st).unwrap();
        }
    }
    assert!(audible);
    assert!(s.framebuffer().0.windows(2).any(|p| p[0] != p[1]));
    s.reset();
    assert_eq!(s.cpu.pc, 0x8954);
}
