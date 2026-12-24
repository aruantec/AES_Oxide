//! Open compressed PlayStation discs on the existing launch worker.
//! Disc streams sectors from files, so retain the extraction until the
//! emulation worker exits. The archive path is the identity for saves.
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use super::disc_stream::{plan, MAX_TOTAL as MAX_BYTES, MAX_ENTRIES as MAX_FILES};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_LIST: u64 = 1024 * 1024;

pub(super) fn supported(ext: &str) -> bool {
    matches!(ext, "zip" | "7z" | "rar" | "tar" | "tgz" | "tbz2" | "txz" | "tzst"
        | "gz" | "bz2" | "xz" | "zst")
}

pub(super) struct DiscDir(PathBuf);

impl Drop for DiscDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl DiscDir {
    fn new() -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let temp = std::env::temp_dir();
        for _ in 0..128 {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = temp.join(format!("aes-psx-{}-{id}", std::process::id()));
            let builder = fs::DirBuilder::new();
            #[cfg(unix)]
            let builder = {
                use std::os::unix::fs::DirBuilderExt;
                let mut b = builder;
                b.mode(0o700);
                b
            };
            match builder.create(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("Could not allocate a private disc folder"))
    }
}

fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}


fn check_cue(path: &Path) -> Result<(), String> {
    let dir = path.parent().ok_or("Missing disc folder")?;
    let mut text = String::new();
    File::open(path).and_then(|f| f.take(MAX_LIST + 1).read_to_string(&mut text))
        .map_err(|e| format!("Cannot read archived CUE: {e}"))?;
    if text.len() as u64 > MAX_LIST { return Err("Oversized CUE sheet".into()); }
    let mut tracks = 0;
    for line in text.lines().map(str::trim) {
        if line.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("FILE ")) {
            let name = line.split_once('"').and_then(|(_, s)| s.rsplit_once('"'))
                .map(|(s, _)| s).ok_or("Expected a quoted CUE track filename")?;
            let track = dir.join(plan(name)?.ok_or("Unsupported CUE track")?);
            if !matches!(extension(&track).as_str(), "bin" | "img") || !track.is_file() {
                return Err(format!("Missing or unsupported archived track: {name}"));
            }
            tracks += 1;
        }
    }
    if tracks == 0 { return Err("No track files in archived CUE".into()); }
    Ok(())
}

fn choose(dir: &Path) -> Result<PathBuf, String> {
    let mut stack = vec![dir.to_owned()];
    let mut sheets = Vec::new();
    let mut images = Vec::new();
    while let Some(folder) = stack.pop() {
        for entry in fs::read_dir(folder).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                match extension(&path).as_str() {
                    "cue" => sheets.push(path),
                    "bin" | "img" | "pbp" => images.push(path),
                    _ => {}
                }
            } else { return Err("Unexpected disc member type".into()); }
        }
    }
    if sheets.len() == 1 {
        let cue = sheets.pop().unwrap();
        check_cue(&cue)?;
        return Ok(cue);
    }
    if sheets.is_empty() && images.len() == 1 { return Ok(images.pop().unwrap()); }
    if sheets.is_empty() && images.is_empty() {
        return Err("Archive contains no supported PlayStation disc".into());
    }
    Err("Multiple disc images found. Use one disc per archive or extract and open its CUE.".into())
}

// Read only stdout from the installed decoder. No archive member gets to
// choose an extraction destination, create a link or overwrite a file.
fn stream(mut command: Command, sink: &mut impl io::Write, limit: u64) -> Result<u64, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn().map_err(|e| format!("Archive decoder unavailable: {e}"))?;
    let n = io::copy(&mut child.stdout.take().unwrap().take(limit + 1), sink);
    if !matches!(&n, Ok(bytes) if *bytes <= limit) { let _ = child.kill(); }
    let status = child.wait().map_err(|e| e.to_string())?;
    let bytes = n.map_err(|e| e.to_string())?;
    if bytes > limit { return Err("Disc archive exceeds the extraction limit".into()); }
    if !status.success() {
        return Err("Cannot decode this archive. Check the format, installed decoder and password protection.".into());
    }
    Ok(bytes)
}

fn seven_zip() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        ["ProgramFiles", "ProgramFiles(x86)"].iter().filter_map(std::env::var_os)
            .map(|root| PathBuf::from(root).join("7-Zip/7z.exe")).find(|p| p.is_file())
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths)
            .flat_map(|d| [d.join("7zz"), d.join("7z")]).find(|p| p.is_file()))
    }
}

fn unpack_system(path: &Path, rar: bool, dest: &Path) -> Result<(), String> {
    let seven = if rar { seven_zip() } else { None };
    #[cfg(windows)]
    let tar = PathBuf::from(std::env::var_os("SystemRoot").ok_or("Missing system directory")?)
        .join("System32/tar.exe");
    #[cfg(not(windows))]
    let tar = PathBuf::from(if rar && !cfg!(target_os = "macos") { "bsdtar" } else { "tar" });
    let decoder = |name: Option<&str>| {
        let mut cmd = Command::new(seven.as_ref().unwrap_or(&tar));
        if seven.is_some() {
            if name.is_some() { cmd.args(["x", "-so", "-spd"]); }
            else { cmd.args(["l", "-ba", "-slt", "-sccUTF-8"]); }
            cmd.arg("--").arg(path);
        } else {
            cmd.arg(if name.is_some() { "-xOf" } else { "-tf" }).arg(path).arg("--");
        }
        if let Some(name) = name { cmd.arg(name); }
        cmd
    };
    let mut list = Vec::new();
    stream(decoder(None), &mut list, MAX_LIST)?;
    let listing = String::from_utf8(list).map_err(|_| "Archive filenames must be UTF-8")?;
    let names = listing.lines().filter_map(|s| if seven.is_some() { s.strip_prefix("Path = ") } else { Some(s) });
    let mut remaining = MAX_BYTES;
    for (i, name) in names.enumerate() {
        if i >= MAX_FILES { return Err("Too many archived disc members".into()); }
        let Some(rel) = plan(name)? else { continue; };
        let target = dest.join(rel);
        fs::create_dir_all(target.parent().unwrap()).map_err(|e| e.to_string())?;
        let mut file = File::create_new(target).map_err(|e| e.to_string())?;
        remaining -= stream(decoder(Some(name)), &mut file, remaining)?;
    }
    Ok(())
}

pub(super) fn open(path: &Path, ext: &str, progress: &super::disc_stream::Progress) -> Result<(PathBuf, Option<DiscDir>), String> {
    if !supported(ext) { return Ok((path.to_owned(), None)); }
    let dir = DiscDir::new().map_err(|e| format!("Cannot prepare disc folder: {e}"))?;
    if matches!(ext, "zip" | "7z") {
        super::disc_stream::unpack_with_progress(path, ext, &dir.0.join("disc"), progress)?;
    } else {
        unpack_system(path, ext == "rar", &dir.0)?;
    }
    Ok((choose(&dir.0)?, Some(dir)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "set AES_DISC_ARCHIVE to a ZIP or 7z disc"]
    fn disc_launch_reports_progress() {
        let path = PathBuf::from(std::env::var_os("AES_DISC_ARCHIVE").unwrap());
        let progress = super::super::disc_stream::Progress::default();
        std::thread::scope(|s| {
            let job = s.spawn(|| open(&path, &extension(&path), &progress).unwrap());
            let mut last = 0;
            let mut intermediate = 0;
            while !job.is_finished() {
                let (done, expected) = progress.bytes();
                assert!(done >= last);
                if done > last && done < expected { intermediate += 1; }
                last = done;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let (disc, _temp) = job.join().unwrap();
            assert!(disc.is_file());
            let (done, expected) = progress.bytes();
            assert_eq!(done, expected);
            assert!(done > 0);
            eprintln!("Disc bytes {done}/{expected}, {intermediate} intermediate progress updates");
        });
    }

    #[test]
    fn prefer_cue_and_reject_missing_or_escaping_tracks() {
        let temp = DiscDir::new().unwrap();
        let dir = temp.0.join("Tracks");
        fs::create_dir(&dir).unwrap();
        let track = dir.join("a.bin");
        fs::write(&track, [0; 8]).unwrap();
        assert_eq!(choose(&temp.0).unwrap(), track);
        fs::write(dir.join("b.bin"), [0; 8]).unwrap();
        assert!(choose(&temp.0).is_err());
        let cue = dir.join("disc.cue");
        fs::write(&cue, "FILE \"a.bin\" BINARY\nFILE \"b.bin\" BINARY").unwrap();
        assert_eq!(choose(&temp.0).unwrap(), cue);
        for bad in ["missing.bin", "../Tracks/a.bin", "D:\\a.bin", "/root.bin", "a.bin:ads"] {
            fs::write(&cue, format!("FILE \"{bad}\" BINARY")).unwrap();
            assert!(choose(&temp.0).is_err(), "{bad}");
        }
        let path = temp.0.clone();
        drop(temp);
        assert!(!path.exists());
    }
}
