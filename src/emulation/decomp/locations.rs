use super::*;
use std::fs;

impl settings::DecompLocations {
    pub(super) fn root(&self) -> Option<PathBuf> {
        self.default_root.clone().or_else(decomps_root)
    }

    pub(super) fn dir(&self, slug: &str) -> Option<PathBuf> {
        if !releases::valid_part(slug) || slug.ends_with('.') { return None; }
        let root = self.installed_roots.get(slug).cloned().or_else(|| self.root())?;
        root.is_absolute().then(|| root.join(slug))
    }

    // Only scan during inventory refresh. A disconnected drive must not
    // redirect an update or uninstall to a different copy of the project.
    pub(super) fn discover(&mut self, slug: &str) -> Option<(String, String)> {
        let mut dir = self.dir(slug)?;
        if !self.installed_roots.contains_key(slug) && self.default_root.is_some()
            && let Some(old) = install_dir(slug)
            && installed_release(&old).is_some()
        {
            dir = old;
        }
        let tag = installed_release(&dir)?;
        let stamp = installed_stamp(&dir)?;
        self.installed_roots.insert(slug.to_owned(), dir.parent()?.to_owned());
        Some((tag, stamp))
    }
}

pub(super) fn check_root(root: &Path) -> Result<(), String> {
    if !root.is_absolute() || root.ancestors().any(|d| d.join(MARKER).exists()) {
        return Err("Choose a parent folder outside an installed project".into());
    }
    Ok(())
}

// The selected folder itself is never an install target. Only touch a
// project subdirectory if it is new, empty, or has our install marker.
pub(super) fn check_target(dir: &Path, uninstall: bool) -> Result<(), String> {
    let meta = match fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(e) if !uninstall && e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("Cannot access {} ({e})", dir.display())),
    };
    #[cfg(windows)]
    let linked = std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0;
    #[cfg(not(windows))]
    let linked = meta.is_symlink();
    if !linked && meta.is_dir() {
        if !dir.join(MARKER).is_symlink() && installed_release(dir).is_some() { return Ok(()); }
        if !uninstall && fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none()) {
            return Ok(());
        }
    }
    Err(format!("{} is not an AES project folder. Choose another default folder.", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_the_default_preserves_installs_across_restarts() {
        let root = decomps_root().unwrap().join("location-test");
        let project = root.join("game");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join(MARKER), "date\nv1").unwrap();
        let mut paths = settings::DecompLocations::default();
        paths.default_root = Some(root.clone());
        assert!(paths.discover("game").is_some());
        paths.default_root = Some(root.join("next"));
        let saved = serde_json::to_string(&paths).unwrap();
        let mut loaded: settings::DecompLocations = serde_json::from_str(&saved).unwrap();
        assert_eq!(loaded.dir("game"), Some(project.clone()));
        assert_eq!(loaded.dir("other"), Some(root.join("next/other")));
        assert!(check_root(&project.join("sub")).is_err());
        assert!(check_target(&root, true).is_err());
        assert!(check_target(&root, false).is_err());
        assert!(loaded.dir("../outside").is_none());
        loaded.installed_roots.remove("game");
        assert_eq!(loaded.dir("game"), Some(root.join("next/game")));
        fs::remove_file(project.join(MARKER)).unwrap();
        fs::remove_dir(project).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
