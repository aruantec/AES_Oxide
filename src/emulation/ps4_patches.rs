//! Patch files for the built-in PS4 core: `Patches/*.txt` in the core's
//! folder, written by users (format: `aruanps4::patches`). Which patches are
//! on is kept beside them in `enabled.json`, by title id with version and by
//! name, and only where the user's choice differs from the patch's own.
use aruanps4::Ps4 as Machine;
use aruanps4::patches::{self, Patch, PatchFile};

#[cfg(test)]
pub use aruanps4::patches::SIXTY;

const NAME: &str = "AruanPS4";
const WINDOW: &str = "ps4_patches";
const GUIDE_TEXT: &str = include_str!("ps4_patches.txt");
/// Files that an AES without `DELIVERED` wrote.
const FORMER: &[u64] = &[0x26a4_570f_ba46_03fc];

fn root() -> Option<PathBuf> {
    super::ps4::root()
}

fn product_of(game: &Path) -> Result<String, String> {
    let folder = if game.is_dir() { Some(game) } else { game.parent() };
    let game = aruanps4::Game::read(folder.ok_or("This game has no folder.")?)?;
    patches::product(&format!("{} {}", game.id, game.version)).ok_or("This game has no title id.".into())
}

include!("patch_files.rs");

const EARLIER: &str = "before.json";

/// The values from before a cheat, which come back when it is switched off, also in a
/// later session: the game may have been saved with the ones of the cheat.
#[derive(Default)]
pub struct Earlier(Option<(String, String)>);

impl Earlier {
    /// Before every field, like `Follower::follow`.
    pub fn follow(&mut self, core: &mut Machine) {
        let Some(game) = core.product() else { return };
        match &mut self.0 {
            Some((known, text)) if known == game => {
                let now = core.earlier_values();
                if now != *text {
                    if let Some(dir) = folder() && let Err(e) = keep_earlier(&dir, game, &now) {
                        eprintln!("{NAME} patches: {e}");
                    }
                    *text = now;
                }
            }
            state => {
                let game = game.to_owned();
                let text = folder().and_then(|dir| earlier(&dir).remove(&game)).unwrap_or_default();
                core.set_earlier_values(&text);
                *state = Some((game, core.earlier_values()));
            }
        }
    }
}

fn earlier(dir: &Path) -> BTreeMap<String, String> {
    std::fs::read(dir.join(EARLIER)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn keep_earlier(dir: &Path, game: &str, text: &str) -> Result<(), String> {
    let mut all = earlier(dir);
    all.insert(game.to_owned(), text.to_owned());
    all.retain(|_, text| !text.is_empty());
    let text = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
    super::psx::write_atomic(&dir.join(EARLIER), &text).map_err(|e| format!("Could not keep the values of the game: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 60 FPS patch of a game is a file that the user can change.
    #[test]
    fn a_choice_counts_for_one_version_of_a_game() {
        let dir = std::env::temp_dir().join(format!("aes-ps4-patches-{}", std::process::id()));
        fill(&dir);
        std::fs::write(dir.join("mine.txt"), "game = CUSA03173\n[Echoes]\n3A1234: 05\n").unwrap();
        let names = |game: &str| {
            let (list, wrong) = load(&dir, game);
            assert!(wrong.is_empty(), "{wrong:?}");
            list.iter().map(|p| (p.name.clone(), p.enabled)).collect::<Vec<_>>()
        };
        let (mut list, _) = load(&dir, "CUSA03173 01.09");
        let own: Vec<&str> = list.iter().map(|p| p.name.as_str()).collect();
        assert_eq!((own[0], *own.last().unwrap()), (SIXTY, "Echoes"));
        assert!(list[1..].iter().all(|p| !p.enabled && !p.about.is_empty() || p.name == "Echoes"));
        let before = list[0].enabled;
        list[0].enabled = !before;
        save(&dir, "CUSA03173 01.09", &list).unwrap();
        let after = names("CUSA03173 01.09");
        assert_eq!(after[0], (SIXTY.into(), !before));
        assert!(after[1..].iter().all(|(_, on)| !on));
        // The addresses of another version are different.
        assert_eq!(names("CUSA03173 01.00"), [("Echoes".into(), false)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn values_from_before_a_cheat_stay_for_later() {
        let dir = std::env::temp_dir().join(format!("aes-ps4-earlier-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        keep_earlier(&dir, "CUSA03173 01.09", "1 1F4 Echoes\n").unwrap();
        keep_earlier(&dir, "CUSA00900 01.00", "0 5 Insight\n").unwrap();
        assert_eq!(earlier(&dir)["CUSA03173 01.09"], "1 1F4 Echoes\n");
        keep_earlier(&dir, "CUSA03173 01.09", "").unwrap();
        assert_eq!(earlier(&dir).into_keys().collect::<Vec<_>>(), ["CUSA00900 01.00"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What an earlier AES delivered is brought up to date, a user's own
    /// version of it is not.
    #[test]
    fn delivered_files_are_renewed_until_they_are_changed() {
        let dir = std::env::temp_dir().join(format!("aes-ps4-renewed-{}", std::process::id()));
        fill(&dir);
        let (name, text) = patches::built_in().next().unwrap();
        let file = dir.join(format!("{name}.txt"));
        let there = || std::fs::read_to_string(&file).unwrap();
        assert_eq!(there(), text);
        let old = "# an earlier one\n";
        std::fs::write(&file, old).unwrap();
        fill(&dir);
        assert_eq!(there(), old);
        let record = serde_json::to_vec(&BTreeMap::from([(name, mark(old.as_bytes()))])).unwrap();
        std::fs::write(dir.join(DELIVERED), record).unwrap();
        fill(&dir);
        assert_eq!(there(), text);
        std::fs::remove_file(&file).unwrap();
        fill(&dir);
        assert_eq!(there(), text);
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
}
