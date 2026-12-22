//! PSX disc images packed in `.zip` / `.7z`, unpacked in process (no
//! external tools) into a fresh folder. Only disc files are written
//! (`DISC_EXTS`); readmes, covers and other extras are skipped. Bounded:
//! at most `MAX_ENTRIES` entries per archive and `MAX_TOTAL` bytes of
//! output. Every entry name must be a safe relative path (no parent,
//! absolute, drive, stream or device names; `\` read as `/`), and files
//! are created with `create_new`, so nothing outside `dest` and nothing
//! already there can be written.

use std::io::Read;
use std::path::{Path, PathBuf};

pub(super) const MAX_TOTAL: u64 = 1500 << 20;
pub(super) const MAX_ENTRIES: usize = 256;
const DISC_EXTS: [&str; 6] = ["cue", "bin", "img", "ccd", "sub", "pbp"];

/// Unpacks the disc files of `archive` (`ext` = "zip" or "7z", any case)
/// into `dest`, which must not exist yet. On error, files already written
/// stay in `dest` for the caller to remove.
#[derive(Default)]
pub(super) struct Progress {
    expected: std::sync::atomic::AtomicU64,
    written: std::sync::atomic::AtomicU64,
}

impl Progress {
    pub fn bytes(&self) -> (u64, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        (self.written.load(Relaxed), self.expected.load(Relaxed))
    }
}

#[cfg(test)]
fn unpack(archive: &Path, ext: &str, dest: &Path) -> Result<(), String> {
    unpack_with_progress(archive, ext, dest, &Progress::default())
}

pub(super) fn unpack_with_progress(archive: &Path, ext: &str, dest: &Path, progress: &Progress) -> Result<(), String> {
    let kind = ext.trim_start_matches('.').to_ascii_lowercase();
    if kind != "zip" && kind != "7z" {
        return Err(format!("Unsupported archive type: {ext}"));
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Cannot create {}: {e}", parent.display()))?;
    }
    std::fs::create_dir(dest).map_err(|e| format!("Cannot create a fresh {}: {e}", dest.display()))?;
    let mut sink = Sink { dest, progress, total: 0, written: 0 };
    if kind == "zip" { unpack_zip(archive, &mut sink)? } else { unpack_7z(archive, &mut sink)? }
    if sink.written == 0 {
        return Err("The archive holds no disc image (.cue/.bin/.img/.ccd/.sub/.pbp)".into());
    }
    Ok(())
}

fn unpack_zip(archive: &Path, sink: &mut Sink) -> Result<(), String> {
    let f = std::fs::File::open(archive).map_err(|e| format!("Cannot open {}: {e}", archive.display()))?;
    let mut zip = zip::ZipArchive::new(f).map_err(|e| format!("Invalid zip: {e}"))?;
    if zip.len() > MAX_ENTRIES {
        return Err(format!("The archive has {} entries (at most {MAX_ENTRIES})", zip.len()));
    }
    // Only selected files contribute to the byte counter.
    let mut expected = 0u64;
    for i in 0..zip.len() {
        let entry = zip.by_index(i).map_err(|e| format!("Cannot read zip entry {i}: {e}"))?;
        let name = entry.name().map_err(|e| format!("Unreadable zip entry name: {e}"))?;
        if plan(&name)?.is_some() && entry.is_file() && !entry.is_symlink() && !entry.is_dir() {
            expected = expected.saturating_add(entry.size());
        }
    }
    sink.progress.expected.store(expected, std::sync::atomic::Ordering::Relaxed);
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| format!("Cannot read zip entry {i}: {e}"))?;
        let name = entry.name().map_err(|e| format!("Unreadable zip entry name: {e}"))?.into_owned();
        let Some(rel) = plan(&name)? else { continue };
        // Regular files only: directories and links are never written.
        if entry.is_dir() || entry.is_symlink() || !entry.is_file() {
            continue;
        }
        let size = entry.size();
        sink.write(&rel, size, &mut entry)?;
    }
    Ok(())
}

fn unpack_7z(archive: &Path, sink: &mut Sink) -> Result<(), String> {
    let f = std::fs::File::open(archive).map_err(|e| format!("Cannot open {}: {e}", archive.display()))?;
    let mut reader = sevenz_rust2::ArchiveReader::new(f, sevenz_rust2::Password::empty())
        .map_err(|e| format!("Invalid 7z: {e}"))?;
    let files = &reader.archive().files;
    if files.len() > MAX_ENTRIES {
        return Err(format!("The archive has {} entries (at most {MAX_ENTRIES})", files.len()));
    }
    // Skipped entries of a solid block are decoded too: bound all of them.
    let declared = files.iter().fold(0u64, |sum, e| sum.saturating_add(e.size));
    if declared > MAX_TOTAL {
        return Err(format!("The archive unpacks to more than {} MiB", MAX_TOTAL >> 20));
    }
    let mut expected = 0;
    for e in files {
        if plan(e.name())?.is_some() && e.has_stream() && !e.is_directory() && !e.is_anti_item() {
            expected += e.size;
        }
    }
    sink.progress.expected.store(expected, std::sync::atomic::Ordering::Relaxed);
    let mut failure = None;
    reader
        .for_each_entries(|entry, data| {
            if entry.is_directory() || entry.is_anti_item() || !entry.has_stream() {
                return Ok(true);
            }
            let step = match plan(entry.name()) {
                Ok(Some(rel)) => sink.write(&rel, entry.size, data),
                Ok(None) => return Ok(true),
                Err(e) => Err(e),
            };
            match step {
                Ok(()) => Ok(true),
                Err(e) => {
                    failure = Some(e);
                    Ok(false)
                }
            }
        })
        .map_err(|e| format!("7z extract failed: {e}"))?;
    match failure {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

struct Sink<'a> {
    dest: &'a Path,
    progress: &'a Progress,
    total: u64,
    written: usize,
}

impl Sink<'_> {
    fn write(&mut self, rel: &Path, declared: u64, data: &mut dyn Read) -> Result<(), String> {
        let left = MAX_TOTAL - self.total;
        if declared > left {
            return Err(format!("The archive unpacks to more than {} MiB", MAX_TOTAL >> 20));
        }
        let path = self.dest.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Cannot create {}: {e}", parent.display()))?;
        }
        let mut file = std::fs::File::create_new(&path)
            .map_err(|e| format!("Cannot create {}: {e}", path.display()))?;
        // Declared sizes can lie: the bound holds on the bytes themselves.
        struct Count<'a>(&'a mut std::fs::File, &'a Progress);
        impl std::io::Write for Count<'_> {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                let n = self.0.write(data)?;
                self.1.written.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
                Ok(n)
            }
            fn flush(&mut self) -> std::io::Result<()> { self.0.flush() }
        }
        let n = std::io::copy(&mut data.take(left + 1), &mut Count(&mut file, self.progress))
            .map_err(|e| format!("Extract failed for {}: {e}", rel.display()))?;
        if n > left {
            return Err(format!("The archive unpacks to more than {} MiB", MAX_TOTAL >> 20));
        }
        self.total += n;
        self.written += 1;
        Ok(())
    }
}

/// The relative path to write an entry to: `Ok(None)` for entries that are
/// not disc files (readmes, covers, macOS metadata), `Err` for any unsafe
/// name, whatever the entry is.
pub(super) fn plan(name: &str) -> Result<Option<PathBuf>, String> {
    let rel = safe_path(name).ok_or_else(|| format!("Unsafe path in archive: {name:?}"))?;
    let Some(rel) = rel else { return Ok(None) };
    let file = rel.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let ext = file.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let junk = file.starts_with("._")
        || rel.components().any(|c| c.as_os_str().eq_ignore_ascii_case("__MACOSX"));
    Ok((!junk && DISC_EXTS.contains(&ext.as_str())).then_some(rel))
}

/// `None` = unsafe; `Some(None)` = nothing to write (a bare directory
/// name); `Some(Some(path))` = a safe relative path.
fn safe_path(name: &str) -> Option<Option<PathBuf>> {
    let name = name.replace('\\', "/");
    if name.starts_with('/') || name.chars().any(|c| c.is_control() || "<>:\"|?*".contains(c)) {
        return None;
    }
    let mut path = PathBuf::new();
    for part in name.split('/') {
        match part {
            "" | "." => continue,
            ".." => return None,
            _ => {}
        }
        // Windows drops trailing dots and spaces: "a.bin." would alias "a.bin".
        if part.ends_with('.') || part.ends_with(' ') || reserved(part) {
            return None;
        }
        path.push(part);
    }
    Some((!path.as_os_str().is_empty()).then_some(path))
}

fn reserved(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or(part).trim_end().to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("aes-disc-stream-{tag}-{}-{nanos}", std::process::id()))
    }

    fn zip_with(path: &Path, entries: &[(&str, &[u8])]) {
        let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, data) in entries {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn unsafe_names_are_refused() {
        for bad in ["../x.bin", "a/../../x.bin", "/x.bin", "\\x.bin", "C:/x.bin", "C:x.bin",
                    "x.bin:stream", "d\\..\\x.bin", "x.bin.", "x.bin ", "con.bin", "LPT1.cue", "a\u{0}.bin"] {
            assert!(plan(bad).is_err(), "{bad:?} passed");
        }
    }

    #[test]
    fn only_disc_files_with_nested_paths_are_kept() {
        assert_eq!(plan("Game\\Disc 1\\track 01.BIN").unwrap(), Some(PathBuf::from("Game/Disc 1/track 01.BIN")));
        assert_eq!(plan("./game.cue").unwrap(), Some(PathBuf::from("game.cue")));
        for skipped in ["readme.txt", "cover.jpg", "Game/", "__MACOSX/Game/game.bin", "Game/._game.bin", "noext"] {
            assert_eq!(plan(skipped).unwrap(), None, "{skipped:?}");
        }
    }

    #[test]
    fn zip_unpacks_disc_files_into_a_fresh_folder() {
        let root = temp("zip");
        std::fs::create_dir_all(&root).unwrap();
        let archive = root.join("game.zip");
        zip_with(&archive, &[
            ("Game/game.cue", b"FILE \"game.bin\" BINARY\n"),
            ("Game\\game.bin", &[7u8; 4096]),
            ("Game/readme.txt", b"hello"),
        ]);
        let dest = root.join("out");
        let progress = Progress::default();
        unpack_with_progress(&archive, "ZIP", &dest, &progress).unwrap();
        let (done, total) = progress.bytes();
        assert_eq!(done, total);
        assert!(done >= 4096);
        assert_eq!(std::fs::read(dest.join("Game/game.bin")).unwrap(), vec![7u8; 4096]);
        assert!(dest.join("Game/game.cue").is_file());
        assert!(!dest.join("Game/readme.txt").exists());
        // The destination must be fresh.
        assert!(unpack(&archive, "zip", &dest).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn zip_with_an_unsafe_or_duplicate_entry_fails() {
        let root = temp("bad");
        std::fs::create_dir_all(&root).unwrap();
        let archive = root.join("bad.zip");
        zip_with(&archive, &[("game.cue", b"x"), ("../evil.bin", b"x")]);
        assert!(unpack(&archive, "zip", &root.join("out")).is_err());
        assert!(!root.join("evil.bin").exists());
        let archive = root.join("dup.zip");
        zip_with(&archive, &[("a/game.bin", b"x"), ("a\\game.bin", b"y")]);
        assert!(unpack(&archive, "zip", &root.join("dup")).is_err());
        let archive = root.join("none.zip");
        zip_with(&archive, &[("readme.txt", b"x")]);
        assert!(unpack(&archive, "zip", &root.join("none")).is_err());
        assert!(unpack(&archive, "rar", &root.join("rar")).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
