//! Removable media belongs to AES and survives restarting the emulation worker.
use super::{GameCube, Path, PathBuf, psx};
use aruangcx::Slot;
use std::fs;

const SLOTS: [(Slot, &str); 2] = [(Slot::A, "slot-a.raw"), (Slot::B, "slot-b.raw")];

pub(super) struct Saves {
    dir: PathBuf,
    previous: [Option<Vec<u8>>; 2],
}

fn read(path: &Path, max: u64) -> Result<Option<Vec<u8>>, String> {
    match fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Ok(m) if m.is_file() && m.len() <= max => fs::read(path)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Ok(_) => Err(format!("Invalid save file {}", path.display())),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

impl Saves {
    pub(super) fn open(root: &Path, core: &mut GameCube) -> Result<Self, String> {
        let jp = !core.is_wii() && core.ram()[3] == b'J';
        let section = if core.is_wii() { "WII" } else { "GCN" };
        let mut dir = root
            .join("Emulators")
            .join(section)
            .join("AruanGCX")
            .join("saves");
        if jp {
            dir.push("JAP");
        }
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut saves = Self {
            dir,
            previous: [None, None],
        };
        if core.is_wii() {
            saves.previous[0] = read(&saves.dir.join("wii.gcx"), 17 << 20)?;
            if let Some(data) = &saves.previous[0] {
                core.load_wii_saves(data)?;
            }
            saves.previous[1] = read(&saves.dir.join("sd.raw"), 64 << 20)?;
            if let Some(data) = &saves.previous[1] {
                core.mount_sd(data)?;
            }
        } else {
            for (slot, name) in SLOTS {
                let image = &mut saves.previous[slot as usize];
                *image = read(&saves.dir.join(name), 16 << 20)?;
                match image {
                    Some(data) => core
                        .mount_card_in(slot, data)
                        .map_err(|e| format!("{name}: {e}"))?,
                    None => core.mount_card_in(slot, &aruangcx::formatted_card(512 << 10, jp)?)?,
                }
            }
        }
        saves.flush(core)?;
        Ok(saves)
    }

    fn update(&mut self, i: usize, name: &str, data: Option<&[u8]>) -> Result<(), String> {
        let Some(data) = data else { return Ok(()) };
        if self.previous[i].as_deref() == Some(data) {
            return Ok(());
        }
        let path = self.dir.join(name);
        if read(&path, 64 << 20)? != self.previous[i] {
            return Err(format!(
                "Save changed in another session: {}",
                path.display()
            ));
        }
        psx::write_atomic(&path, data).map_err(|e| format!("{}: {e}", path.display()))?;
        self.previous[i] = Some(data.to_vec());
        Ok(())
    }

    pub(super) fn flush(&mut self, core: &GameCube) -> Result<(), String> {
        if core.is_wii() {
            self.update(0, "wii.gcx", core.wii_saves().as_deref())?;
            self.update(1, "sd.raw", core.sd_card())
        } else {
            for (slot, name) in SLOTS {
                self.update(slot as usize, name, core.card_in(slot))?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_survive_restart_and_cardless_states_and_never_reformat_bad_files() {
        let root = std::env::temp_dir().join(format!("aes-gcx-media-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let mut machine = GameCube::new();
        let legacy = machine.save_state();
        let mut saves = Saves::open(&root, &mut machine).unwrap();
        for (slot, _) in SLOTS {
            let mut image = machine.eject_card_in(slot).unwrap();
            assert_eq!(image, aruangcx::formatted_card(512 << 10, false).unwrap());
            image[0x10000] = slot as u8 + 1;
            machine.mount_card_in(slot, &image).unwrap();
        }
        machine.load_state_keep_saves(&legacy).unwrap();
        saves.flush(&machine).unwrap();
        let mut next = GameCube::new();
        Saves::open(&root, &mut next).unwrap();
        for (slot, _) in SLOTS {
            assert_eq!(next.card_in(slot).unwrap()[0x10000], slot as u8 + 1);
        }
        let path = saves.dir.join("slot-a.raw");
        fs::write(&path, b"short").unwrap();
        assert!(Saves::open(&root, &mut GameCube::new()).is_err());
        assert_eq!(fs::read(path).unwrap(), b"short");
        fs::remove_dir_all(root).unwrap();
    }
}
