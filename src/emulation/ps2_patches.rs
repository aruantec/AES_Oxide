//! Patch files for the built-in PS2 core: `Patches/*.txt` in the core's
//! folder, written by users (format: `aruanps2::patches`). Which patches are
//! on is kept beside them in `enabled.json`, by product number and name, and
//! only where the user's choice differs from the patch's own.
use aruanps2::Ps2 as Machine;
use aruanps2::patches::{self, Patch, PatchFile};

pub use aruanps2::patches::SIXTY;

const NAME: &str = "AruanPS2";
const WINDOW: &str = "ps2_patches";
const GUIDE_TEXT: &str = include_str!("ps2_patches.txt");
/// Files that an AES without `DELIVERED` wrote.
const FORMER: &[u64] = &[];

fn root() -> Option<PathBuf> {
    super::ps2::root()
}

fn product_of(disc: &Path) -> Result<String, String> {
    let cnf = aruanps2::disc::Disc::open(disc).and_then(|mut d| d.system_cnf())?;
    patches::product(&cnf.boot2).ok_or("This disc has no product number.".into())
}

include!("patch_files.rs");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_and_choices_make_the_list() {
        let dir = std::env::temp_dir().join(format!("aes-ps2-patches-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let put = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        put(GUIDE, GUIDE_TEXT);
        put("lives.TXT", "game = SLUS-20138\n[Lives]\nabout = Always five.\n3A1234: 05\n");
        put("SLUS-20138.txt", "[Broken]\n3A1234: 5\n");
        put("other.txt", "game = SLUS-20139\n[Broken]\n3A1234: 5\n");
        put("notes.md", "nothing");
        let names = |list: &[Patch]| list.iter().map(|p| (p.name.clone(), p.enabled)).collect::<Vec<_>>();
        let (mut list, wrong) = load(&dir, "SLUS-20138");
        // Every game can have a faster console as well.
        let faster = |on| ("Faster console".to_string(), on);
        assert_eq!(names(&list), [(SIXTY.into(), true), ("Lives".into(), false), faster(false)]);
        assert_eq!(wrong, ["SLUS-20138.txt, line 2: \"5\" needs two, four or eight digits"]);
        // A choice survives, one like the patch's own is not kept.
        for p in &mut list { p.enabled = !p.enabled; }
        save(&dir, "SLUS-20138", &list).unwrap();
        assert_eq!(names(&load(&dir, "SLUS-20138").0), [(SIXTY.into(), false), ("Lives".into(), true), faster(true)]);
        list[0].enabled = true;
        save(&dir, "SLUS-20138", &list).unwrap();
        assert_eq!(choices(&dir)["SLUS-20138"].len(), 2);
        assert_eq!(names(&load(&dir, "SLES-50000").0), [faster(false)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Rayman's 60 FPS patch is a file: changes to it count, and deleting it
    /// brings the original back.
    #[test]
    fn the_patches_of_the_core_are_files_in_the_folder() {
        let dir = std::env::temp_dir().join(format!("aes-ps2-own-patches-{}", std::process::id()));
        fill(&dir);
        let file = dir.join("Rayman 2 - Revolution (USA).txt");
        let text = std::fs::read_to_string(&file).unwrap();
        let sixty = || {
            let (list, wrong) = load(&dir, "SLUS-20138");
            assert!(wrong.is_empty(), "{wrong:?}");
            assert_eq!(list.iter().filter(|p| p.name == SIXTY).count(), 1);
            list.into_iter().find(|p| p.name == SIXTY).unwrap()
        };
        assert!(sixty().enabled);
        std::fs::write(&file, text.replace("enabled = yes", "enabled = no")).unwrap();
        fill(&dir);
        assert!(!sixty().enabled);
        std::fs::remove_file(&file).unwrap();
        fill(&dir);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The example in the guide is a working file once its # are gone.
    #[test]
    fn the_guide_shows_a_valid_file() {
        let example: String = GUIDE_TEXT.lines().skip_while(|l| !l.starts_with("#    "))
            .take_while(|l| *l == "#" || l.starts_with("#    "))
            .map(|l| format!("{}\n", l[1..].trim())).collect();
        let file = PatchFile::parse("", &example).unwrap();
        assert_eq!((file.games.len(), file.patches.len()), (1, 2));
        assert_eq!(PatchFile::parse(GUIDE, GUIDE_TEXT).unwrap(), PatchFile::default());
    }

    /// Pictures of the window, for a look at its layout.
    #[test]
    #[ignore = "requires AES_PICTURES (a folder) and a GPU"]
    fn the_window_as_a_picture() {
        let out = PathBuf::from(std::env::var_os("AES_PICTURES").unwrap());
        let more = PatchFile::parse("SLUS-20138", "[Always five lives]\nabout = Keeps the number of lives at five.\n3A1234: 05").unwrap();
        for (w, h) in [(1440, 810), (900, 560)] {
            let mut window = Overlay { open: true, shown: true, title: "Rayman 2 - Revolution (USA)".into(),
                game: "SLUS-20138".into(), list: patches::for_game("SLUS-20138", [more.clone()]),
                status: "None yet. Put your files into the folder.".into(), rx: None };
            let file = out.join(format!("patches-{w}.png"));
            patch_ui::picture([w, h], &file, |ui, area| window.ui(ui, area, h as f32 / 810.));
        }
    }
}
