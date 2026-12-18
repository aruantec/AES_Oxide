use super::*;
use sha1::{Digest, Sha1};

use catalog::SetupProfile as Profile;

// Profiles describe a data file, never commands or arbitrary destinations.
pub(super) fn profile(e: &Entry) -> Option<&Profile> {
    let p = e.profile.as_ref()?;
    if let Some(target) = &p.target {
        let name = target.strip_prefix("data/").unwrap_or(target);
        if !name.ends_with(".z64")
            || name.starts_with('.')
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return None;
        }
    }
    (!p.hashes.is_empty()
        && p.hashes
            .iter()
            .all(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit())))
    .then_some(p)
}

pub(super) fn preferred(e: &Entry, paths: &[PathBuf]) -> Option<PathBuf> {
    let name = &profile(e)?.executable;
    paths
        .iter()
        .find(|p| p.file_stem().is_some_and(|s| s.eq_ignore_ascii_case(name)))
        .cloned()
}

fn preferred_from_install(profile: &Profile, dir: &Path) -> Option<PathBuf> {
    let exe = find_exes(dir).into_iter().find(|p| {
        p.file_stem()
            .is_some_and(|s| s.eq_ignore_ascii_case(&profile.executable))
    })?;
    exe.parent().map(Path::to_owned)
}

fn verified(path: &Path, profile: &Profile) -> Option<Vec<u8>> {
    if !path.extension()?.eq_ignore_ascii_case("z64") || path.metadata().ok()?.len() > 64 << 20 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let hash: String = Sha1::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    profile
        .hashes
        .iter()
        .any(|h| h.eq_ignore_ascii_case(&hash))
        .then_some(bytes)
}

pub(super) fn start(
    e: &Entry,
    library: Vec<PathBuf>,
    manual: bool,
) -> mpsc::Receiver<Result<(), String>> {
    let (tx, rx) = mpsc::channel();
    let profile = profile(e).unwrap().clone();
    let dir = install_dir(&e.slug);
    std::thread::spawn(move || {
        let result = (|| {
            let dir = dir.ok_or("Missing installation")?;
            let candidates = if manual {
                vec![
                    rfd::FileDialog::new()
                        .add_filter(&profile.title, &["z64"])
                        .pick_file()
                        .ok_or("Selection cancelled")?,
                ]
            } else {
                library
            };
            let (path, data) = candidates
                .iter()
                .find_map(|p| verified(p, &profile).map(|d| (p, d)))
                .ok_or_else(|| format!("Locate a matching {} .z64 file", profile.title))?;
            let Some(target) = &profile.target else {
                return Err(format!(
                    "Select {} in the game's startup dialog",
                    path.display()
                ));
            };
            let dir = preferred_from_install(&profile, &dir).unwrap_or(dir);
            let dest = dir.join(target);
            if dest.parent().is_some_and(Path::is_symlink) {
                return Err("Unexpected linked game folder".into());
            }
            if verified(&dest, &profile).is_some() {
                return Ok(());
            }
            std::fs::create_dir_all(dest.parent().unwrap()).map_err(|e| e.to_string())?;
            use std::io::Write;
            let mut f =
                std::fs::File::create_new(&dest).map_err(|e| format!("Cannot place ROM: {e}"))?;
            f.write_all(&data).map_err(|e| e.to_string())
        })();
        let _ = tx.send(result);
    });
    rx
}
