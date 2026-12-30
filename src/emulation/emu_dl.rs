//! Emulator downloads — the Rust port of Lacrima's
//! `XeniaEmulatorUpdateService.DownloadOrUpdateAsync`: fetch the
//! newest Xenia Canary GitHub release, download the windows zip into
//! `<data>/Emulators/<Section>/<Handler>` (`Emulators/X360/Xenia`),
//! extract it, pull the game-patches pack into `patches/`, and mark
//! the installed version — all on a worker thread while the settings
//! card polls `DlProgress`.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const XENIA_RELEASES_API: &str =
    "https://api.github.com/repos/xenia-canary/xenia-canary/releases?per_page=20";
// RPCS3 doesn't publish on its main repo — the CI ships every build
// to rpcs3-binaries-win instead (Lacrima's BinaryReleasesApiEndpoint).
// Linux builds land in the parallel rpcs3-binaries-linux repo as
// rpcs3-v<ver>-<sha>_linux64.AppImage.
const RPCS3_RELEASES_API: &str =
    "https://api.github.com/repos/RPCS3/rpcs3-binaries-win/releases?per_page=20";
const RPCS3_RELEASES_API_LINUX: &str =
    "https://api.github.com/repos/RPCS3/rpcs3-binaries-linux/releases?per_page=20";
// EdenEmulatorUpdateService's default repo — Eden publishes on its
// own Forgejo instance, not GitHub; the releases API returns the
// same tag_name/prerelease/assets(browser_download_url) shape the
// generic GitHub parse reads.
const EDEN_RELEASES_API: &str =
    "https://git.eden-emu.dev/api/v1/repos/eden-emu/eden/releases?limit=20";
const GAME_PATCHES_URL: &str =
    "https://github.com/xenia-canary/game-patches/releases/download/latest/game-patches.7z";
const USER_AGENT: &str = "AES_Oxide-XeniaUpdater/1.0";
/// Same agent string, exposed for the RPCS3 patch downloader.
pub(crate) const USER_AGENT_PUBLIC: &str = USER_AGENT;
const XENIA_VERSION_MARKER: &str = "xenia_version.txt";
const RPCS3_VERSION_MARKER: &str = "rpcs3_version.txt";
const EDEN_VERSION_MARKER: &str = "eden_version.txt";

/// Shared download state the settings card polls each frame.
#[derive(Default)]
pub struct DlProgress {
    /// Human-readable stage ("Downloading xenia_canary…", …).
    pub stage: String,
    /// 0..=1 within the current download stage.
    pub frac: f32,
    /// Set once: Ok(resolved xenia.exe path) or Err(message).
    pub done: Option<Result<String, String>>,
}

pub type Shared = Arc<Mutex<DlProgress>>;

/// `<data>/Emulators/X360/Xenia` — Lacrima's
/// `ApplicationPaths.EmulatorsDirectory/<SectionKey>/Xenia`.
pub fn xenia_dir() -> Option<PathBuf> {
    crate::settings::data_root().map(|d| d.join("Emulators").join("X360").join("Xenia"))
}

/// `<data>/Emulators/PS3/RPCS3` — Lacrima's
/// `EmulatorsDirectory/PS3/RPCS3`.
pub fn rpcs3_dir() -> Option<PathBuf> {
    crate::settings::data_root().map(|d| d.join("Emulators").join("PS3").join("RPCS3"))
}

/// Find the installed launcher (`ResolveLauncherPath`): the Windows
/// exes first, then the shared resolver covers the Linux AppImage
/// (`xenia_canary_linux.AppImage` matches `exe_contains: "xenia"`).
pub fn xenia_exe() -> Option<PathBuf> {
    resolve_exe(&xenia_dir()?, &XENIA_SPEC).ok()
}

/// Find the installed `rpcs3.exe` under the managed dir.
pub fn rpcs3_exe() -> Option<PathBuf> {
    resolve_exe(&rpcs3_dir()?, &RPCS3_SPEC).ok()
}

/// `<data>/Emulators/SWITCH/Eden` — EdenEmulatorUpdateService's
/// EnsureDirectories.
pub fn eden_dir() -> Option<PathBuf> {
    crate::settings::data_root().map(|d| d.join("Emulators").join("SWITCH").join("Eden"))
}

/// Launch resolution — EdenEmulatorUpdateService's
/// ResolveLauncherPath prefers `eden-cli.exe` (its stdout emits the
/// "RenderReady" token Lacrima's capture gate waits on, and it boots
/// straight into the game without the Qt shell), then `eden.exe`.
pub fn eden_exe() -> Option<PathBuf> {
    resolve_exe(&eden_dir()?, &EDEN_SPEC).ok()
}

/// The settings gear wants the Qt GUI, not the game-boot cli exe —
/// `eden-cli.exe` with no `-g` exits printing usage. (The gear
/// resolves via `eden_exe` then swaps the filename in
/// `xenia::launch_setup`; kept for a direct gui-path lookup.)
#[allow(dead_code)]
pub fn eden_gui_exe() -> Option<PathBuf> {
    let dir = eden_dir()?;
    let mut all = Vec::new();
    walk(&dir, &mut all);
    all.into_iter()
        .find(|p| {
            p.file_name()
                .and_then(|f| f.to_str())
                .is_some_and(|f| f.eq_ignore_ascii_case("eden.exe"))
        })
        .or_else(eden_exe)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

/// Depth-first search for a directory named `name`.
fn find_dir(root: &Path, name: &str) -> Option<PathBuf> {
    let Ok(rd) = std::fs::read_dir(root) else {
        return None;
    };
    let mut nested = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        if p.file_name().and_then(|f| f.to_str()) == Some(name) {
            return Some(p);
        }
        nested.push(p);
    }
    nested.iter().find_map(|d| find_dir(d, name))
}

pub(crate) fn agent() -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(600)))
            .build(),
    )
}

pub(crate) fn set(dl: &Shared, stage: &str, frac: f32) {
    let mut p = dl.lock().unwrap_or_else(|e| e.into_inner());
    p.stage = stage.to_string();
    p.frac = frac;
}

/// Kick off the download/install — returns immediately; poll the
/// shared progress until `done` is set.
/// Standalone "Download patches" for the patches overlay —
/// game-patches.zip → `<root>/patches` (same archive the emulator
/// Download path installs via `install_patches`).
pub fn download_patches(root: PathBuf) -> Shared {
    let dl: Shared = Arc::new(Mutex::new(DlProgress {
        stage: "Downloading game patches…".into(),
        ..Default::default()
    }));
    let shared = dl.clone();
    std::thread::spawn(move || {
        let res = (|| -> Result<String, String> {
            let update_dir = root.join("Emu_Update");
            std::fs::create_dir_all(&update_dir).map_err(|e| format!("Dir not writable: {e}"))?;
            install_patches(&shared, &root, &update_dir)?;
            let _ = std::fs::remove_dir_all(&update_dir);
            Ok("Patches installed.".to_string())
        })();
        shared.lock().unwrap_or_else(|e| e.into_inner()).done = Some(res);
    });
    dl
}

/// Handler-agnostic download spec — which release feed, which asset
/// marks the platform build, which exe names the install is complete.
/// False when an asset name carries a CPU-arch marker the host can't
/// run — release listings mix arm64/aarch64/armhf/riscv builds into the
/// same list as x86_64 ones and a bare `contains("linux")` picks
/// whichever sorts first (an armhf AppImage got selected
/// on x86_64 exactly this way). Marker-less names pass — several
/// emulators ship a single unmarked Linux build.
pub(crate) fn arch_ok(n: &str) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        ![
            "aarch64", "arm64", "armhf", "armv7", "armv6", "armv5", "arm32", "-arm.",
            "riscv", "ppc64", "mips", "loongarch",
        ]
        .iter()
        .any(|m| n.contains(m))
    }
    #[cfg(target_arch = "aarch64")]
    {
        !["x86_64", "amd64", "x64", "win64", "i386", "i686"]
            .iter()
            .any(|m| n.contains(m))
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let _ = n;
        true
    }
}

struct EmuSpec {
    name: &'static str,
    releases_api: &'static str,
    version_marker: &'static str,
    dir: fn() -> Option<PathBuf>,
    /// True when the release asset is this platform's build
    /// (branches on `cfg!` internally — most emulators ship a
    /// Linux AppImage or tarball alongside the windows zip).
    asset_ok: fn(&str) -> bool,
    /// Preferred exe filenames, in order, then any exe containing
    /// `exe_contains`. The list holds both platforms' names —
    /// entries are matched exactly, so foreign-platform names
    /// simply never hit.
    exe_names: &'static [&'static str],
    exe_contains: &'static str,
    /// Pull the game-patches pack too (Xenia only).
    patches: bool,
}

const XENIA_SPEC: EmuSpec = EmuSpec {
    name: "Xenia",
    releases_api: XENIA_RELEASES_API,
    version_marker: XENIA_VERSION_MARKER,
    dir: xenia_dir,
    asset_ok: |n| {
        let n = n.to_lowercase();
        // Canary ships `xenia_canary_windows.7z` and an experimental
        // `xenia_canary_linux.AppImage`.
        if cfg!(windows) {
            n.contains("windows") && n.contains("canary") && arch_ok(&n)
        } else {
            n.contains("canary") && n.ends_with(".appimage") && arch_ok(&n)
        }
    },
    exe_names: &["xenia_canary.exe", "xenia.exe", "xenia_canary", "xenia"],
    exe_contains: "xenia",
    patches: true,
};

pub fn download_xenia() -> Shared {
    download_emu(&XENIA_SPEC)
}

const RPCS3_SPEC: EmuSpec = EmuSpec {
    name: "RPCS3",
    releases_api: if cfg!(windows) {
        RPCS3_RELEASES_API
    } else {
        RPCS3_RELEASES_API_LINUX
    },
    version_marker: RPCS3_VERSION_MARKER,
    dir: rpcs3_dir,
    // Lacrima's SelectAssetForPlatform: a windows archive minus the
    // symbols payload (rpcs3-v<ver>-<sha>_win64.7z). The Linux build
    // is an AppImage (rpcs3-v<ver>-<sha>_linux.AppImage).
    asset_ok: |n| {
        let n = n.to_lowercase();
        if cfg!(windows) {
            n.contains("win") && !n.contains("symbols") && arch_ok(&n)
        } else {
            n.contains("linux") && n.ends_with(".appimage") && arch_ok(&n)
        }
    },
    exe_names: &["rpcs3.exe", "rpcs3"],
    exe_contains: "rpcs3",
    patches: false,
};

pub fn download_rpcs3() -> Shared {
    download_emu(&RPCS3_SPEC)
}

const EDEN_SPEC: EmuSpec = EmuSpec {
    name: "Eden",
    releases_api: EDEN_RELEASES_API,
    version_marker: EDEN_VERSION_MARKER,
    dir: eden_dir,
    // SelectAssetForPlatform: Lacrima's windows+x64 filter actually
    // misses Eden's real names — the zips are
    // `Eden-Windows-v<ver>-amd64-<toolchain>.zip` — so it lands on
    // the first `win`+.zip by list order (amd64-clang-pgo). Match the
    // desktop amd64 builds explicitly; arm64/rog-ally/zsync/torrent
    // fail the amd64+zip pair on their own.
    asset_ok: |n| {
        let n = n.to_lowercase();
        if cfg!(windows) {
            n.contains("windows") && (n.contains("amd64") || n.contains("x64")) && n.ends_with(".zip")
        } else {
            // Eden-Linux-v<ver>-amd64-<toolchain>.AppImage.
            n.contains("linux") && n.contains("amd64") && !n.contains("zsync") && arch_ok(&n)
        }
    },
    // ResolveLauncherPath — eden-cli.exe first, then the Qt gui.
    exe_names: &["eden-cli.exe", "eden.exe", "eden-cli", "eden"],
    exe_contains: "eden",
    patches: false,
};

pub fn download_eden() -> Shared {
    download_emu(&EDEN_SPEC)
}

/// The newest non-prerelease release object for a spec (same
/// fetch + sort the install path uses). The update-check worker and
/// `work` share this so "latest" always means the same thing.
fn fetch_latest_release(spec: &EmuSpec) -> Result<serde_json::Value, String> {
    let mut resp = agent()
        .get(spec.releases_api)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("Release lookup failed: {e}"))?;
    let text = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Release lookup failed: {e}"))?;
    let json: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("Bad release json: {e}"))?;
    let releases = json.as_array().cloned().unwrap_or_default();
    let mut releases: Vec<serde_json::Value> = releases
        .into_iter()
        .filter(|r| r.get("prerelease").and_then(|p| p.as_bool()) != Some(true))
        .collect();
    releases.sort_by(|a, b| {
        let pa = a.get("published_at").and_then(|p| p.as_str()).unwrap_or("");
        let pb = b.get("published_at").and_then(|p| p.as_str()).unwrap_or("");
        pb.cmp(pa)
    });
    releases
        .into_iter()
        .next()
        .ok_or_else(|| format!("No {} releases found", spec.name))
}

// ======================================================================
// Update check — Emulation view's section-entry prompt
// ======================================================================

/// Result of a background update check — the section prompt polls
/// `done` each frame. `installed` is the managed-install marker,
/// `latest` the newest upstream tag; `None` where a side couldn't
/// be determined (no marker / lookup failed / no checkable source).
#[derive(Default)]
pub struct VerCheck {
    pub done: Option<(Option<String>, Option<String>)>,
}

pub type VerShared = Arc<Mutex<VerCheck>>;

/// The managed install's version marker contents, if present.
fn marker_version(dir: Option<PathBuf>, marker: &str) -> Option<String> {
    let v = std::fs::read_to_string(dir?.join(marker)).ok()?;
    let v = v.trim();
    (!v.is_empty()).then(|| v.to_string())
}

/// Handler id → its spec (update checks key off the same ids the
/// settings cards do).
fn spec_for_handler(handler: &str) -> Option<&'static EmuSpec> {
    Some(match handler {
        "xenia" => &XENIA_SPEC,
        "rpcs3" => &RPCS3_SPEC,
        "eden" => &EDEN_SPEC,
        _ => return None,
    })
}

/// The installed version string for a handler — the marker file the
/// download worker writes into the managed emu dir.
pub fn installed_version(handler: &str) -> Option<String> {
    let spec = spec_for_handler(handler)?;
    marker_version((spec.dir)(), spec.version_marker)
}

/// Spawn a worker that resolves (installed, latest) for a handler —
/// cheap metadata only, no download. Handlers without a checkable
/// source report `latest: None`.
pub fn update_check(handler: &str) -> VerShared {
    let shared: VerShared = Arc::new(Mutex::new(VerCheck::default()));
    let worker = shared.clone();
    let handler = handler.to_string();
    std::thread::spawn(move || {
        let installed = installed_version(&handler);
        let latest = {
            spec_for_handler(&handler)
                .and_then(|spec| {
                    fetch_latest_release(spec).ok().and_then(|r| {
                        r.get("tag_name").and_then(|t| t.as_str()).map(str::to_string)
                    })
                })
        };
        worker.lock().unwrap_or_else(|e| e.into_inner()).done = Some((installed, latest));
    });
    shared
}

fn download_emu(spec: &'static EmuSpec) -> Shared {
    let dl: Shared = Arc::new(Mutex::new(DlProgress {
        stage: format!("Starting {} download…", spec.name),
        ..Default::default()
    }));
    let shared = dl.clone();
    std::thread::spawn(move || {
        let res = work(&shared, spec);
        let mut p = shared.lock().unwrap_or_else(|e| e.into_inner());
        p.done = Some(res);
    });
    dl
}

fn work(dl: &Shared, spec: &EmuSpec) -> Result<String, String> {
    let Some(emu_dir) = (spec.dir)() else {
        return Err("Could not resolve the emulators directory".into());
    };
    let update_dir = emu_dir.join("Emu_Update");
    std::fs::create_dir_all(&update_dir).map_err(|e| format!("Emu dir not writable: {e}"))?;

    // Fetch releases — newest non-prerelease first.
    set(dl, &format!("Fetching {} releases…", spec.name), 0.0);
    let release = fetch_latest_release(spec)?;
    let tag = release
        .get("tag_name")
        .and_then(|t| t.as_str())
        .unwrap_or("unknown")
        .to_string();

    // Pick the windows archive (Lacrima's SelectAssetForPlatform —
    // Xenia ships .7z, others a .zip).
    let assets: Vec<(String, String)> = release
        .get("assets")
        .and_then(|a| a.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|n| {
                    Some((
                        n.get("name")?.as_str()?.to_string(),
                        n.get("browser_download_url")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let is_archive = |n: &str| {
        let n = n.to_lowercase();
        n.ends_with(".zip")
            || n.ends_with(".7z")
            || (cfg!(unix)
                && (n.ends_with(".tar.gz")
                    || n.ends_with(".tgz")
                    || n.ends_with(".tar.xz")
                    || n.ends_with(".tar.zst")
                    || n.ends_with(".tar.bz2")))
    };
    let pick = |pred: &dyn Fn(&str) -> bool| assets.iter().find(|(n, _)| pred(n)).cloned();
    // Windows picks must land on an archive (the extractor only
    // handles zip/7z there); Linux picks may be a bare AppImage or a
    // tar.* the system tar unpacks.
    #[cfg(windows)]
    let picked = pick(&|n: &str| (spec.asset_ok)(n) && is_archive(n))
        .or_else(|| pick(&|n: &str| n.to_lowercase().contains("win") && is_archive(n)))
        .or_else(|| pick(&|n: &str| is_archive(n)));
    #[cfg(not(windows))]
    let picked = pick(&|n: &str| (spec.asset_ok)(n)).or_else(|| {
        pick(&|n: &str| {
            let n = n.to_lowercase();
            is_archive(&n) && (n.contains("linux") || n.contains("ubuntu"))
        })
    });
    let (asset_name, asset_url) =
        picked.ok_or_else(|| format!("No compatible {} asset found", spec.name))?;

    // Download the asset.
    let stage = format!("Downloading {asset_name} ({tag})…");
    let zip_path = update_dir.join(&asset_name);
    download(dl, &stage, &asset_url, &zip_path)?;

    // Archives extract to a staging dir, normalize a single root
    // folder, then copy into the emulator dir (skipping Emu_Update
    // payloads). Bare binaries/AppImages drop straight into the
    // emulator dir and get the exec bit.
    set(dl, &format!("Extracting {}…", spec.name), 0.0);
    if is_archive(&asset_name) {
        let extracted = update_dir.join("extracted");
        let _ = std::fs::remove_dir_all(&extracted);
        std::fs::create_dir_all(&extracted).map_err(|e| format!("Extract failed: {e}"))?;
        extract_archive(&zip_path, &extracted)?;
        let root = normalize_root(&extracted);
        copy_dir_contents(&root, &emu_dir, "Emu_Update")?;
    } else {
        let dest = emu_dir.join(&asset_name);
        std::fs::copy(&zip_path, &dest).map_err(|e| format!("Install failed: {e}"))?;
        mark_exec(&dest);
    }

    // Game patches — best effort (Lacrima tolerates failure here too).
    if spec.patches {
        set(dl, "Downloading game patches…", 0.0);
        let _ = install_patches(dl, &emu_dir, &update_dir);
    }

    // Version marker + cleanup.
    let _ = std::fs::write(emu_dir.join(spec.version_marker), tag.trim());
    let _ = std::fs::remove_dir_all(&update_dir);
    let _ = std::fs::create_dir_all(&update_dir);

    set(dl, "Done", 1.0);
    let exe = resolve_exe(&emu_dir, spec)?;
    mark_exec(&exe);
    Ok(exe.to_string_lossy().into_owned())
}

/// Preferred exe names in order, then any exe containing
/// `spec.exe_contains` under the dir.
fn resolve_exe(dir: &Path, spec: &EmuSpec) -> Result<PathBuf, String> {
    let mut all = Vec::new();
    walk(dir, &mut all);
    for want in spec.exe_names {
        if let Some(p) = all.iter().find(|p| {
            p.file_name()
                .and_then(|f| f.to_str())
                .is_some_and(|f| f.eq_ignore_ascii_case(want))
        }) {
            return Ok(p.clone());
        }
    }
    // Prefer the newest match — updated installs leave versioned
    // binaries (rpcs3-vX.AppImage)
    // alongside the fresh download, and an arbitrary pick can land
    // on the stale one.
    all.into_iter()
        .filter(|p| {
            p.file_name().and_then(|f| f.to_str()).is_some_and(|f| {
                let low = f.to_lowercase();
                low.contains(spec.exe_contains)
                    && (low.ends_with(".exe")
                        || (cfg!(unix) && (low.ends_with(".appimage") || !low.contains('.'))))
                    && arch_ok(&low)
            })
        })
        .max_by_key(|p| {
            p.metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        })
        .ok_or_else(|| format!("{} exe not found after install", spec.name))
}

/// Restore the executable permission after extraction.
#[cfg(unix)]
fn mark_exec(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(mut perm) = p.metadata().map(|m| m.permissions()) {
        if perm.mode() & 0o111 != 0o111 {
            perm.set_mode(perm.mode() | 0o111);
            let _ = std::fs::set_permissions(p, perm);
        }
    }
}

#[cfg(not(unix))]
fn mark_exec(_p: &Path) {}

pub(crate) fn download(dl: &Shared, stage: &str, url: &str, dest: &Path) -> Result<(), String> {
    let mut resp = agent()
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| format!("{stage} failed: {e}"))?;
    let total = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let mut f = std::fs::File::create(dest).map_err(|e| format!("{stage} failed: {e}"))?;
    let mut reader = resp.body_mut().as_reader();
    let mut buf = [0u8; 16384];
    let mut got = 0u64;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("{stage} failed: {e}"))?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n])
            .map_err(|e| format!("{stage} failed: {e}"))?;
        got += n as u64;
        set(
            dl,
            stage,
            total
                .map(|t| got as f32 / t as f32)
                .unwrap_or(0.0)
                .clamp(0.0, 1.0),
        );
    }
    Ok(())
}

/// Zip via `zip`, 7z via `sevenz_rust2` — falling back to the
/// system `tar.exe` (Windows' bsdtar reads 7z) like Lacrima's
/// ArchiveExtractionHelper does when managed extraction fails.
/// Unix tarballs go through the system `tar` (GNU tar auto-detects
/// gz/xz/zst/bz2 by content).
pub(crate) fn extract_archive(archive: &Path, dest: &Path) -> Result<(), String> {
    #[cfg(unix)]
    let name = archive
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or_default()
        .to_lowercase();
    #[cfg(unix)]
    if name.ends_with(".tar.gz")
        || name.ends_with(".tgz")
        || name.ends_with(".tar.xz")
        || name.ends_with(".tar.zst")
        || name.ends_with(".tar.bz2")
    {
        let ok = std::process::Command::new("tar")
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(dest)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        return ok.then_some(()).ok_or_else(|| "tar extract failed".to_string());
    }
    let is_7z = archive
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("7z"));
    if is_7z {
        if let Err(e) = sevenz_rust2::decompress_file(archive, dest) {
            // System-tool fallback (Lacrima's TryExtract7zWithSystemTool).
            // Call Windows' bsdtar by full path — a bare "tar" can
            // resolve to GNU tar (no 7z support) on dev machines.
            #[cfg(windows)]
            let ok = std::process::Command::new(r"C:\Windows\System32\tar.exe")
                .arg("-xf")
                .arg(archive)
                .arg("-C")
                .arg(dest)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            // On unix, bsdtar reads 7z too; GNU tar doesn't, but
            // sevenz_rust2 already handled the archive when present.
            #[cfg(unix)]
            let ok = ["7z", "7za", "tar"].iter().any(|tool| {
                let mut cmd = std::process::Command::new(tool);
                if *tool == "tar" {
                    cmd.arg("-xf").arg(archive).arg("-C").arg(dest);
                } else {
                    cmd.arg("x").arg("-y").arg(format!("-o{}", dest.display())).arg(archive);
                }
                cmd.output().map(|o| o.status.success()).unwrap_or(false)
            });
            if !ok {
                return Err(format!("Extract failed: {e}"));
            }
        }
        return Ok(());
    }
    extract_zip(archive, dest)
}

fn extract_zip(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let f = std::fs::File::open(zip_path).map_err(|e| format!("Invalid zip: {e}"))?;
    let mut archive = zip::ZipArchive::new(f).map_err(|e| format!("Invalid zip: {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Extract failed: {e}"))?;
        let Some(name) = entry.enclosed_name().map(|n| n.to_path_buf()) else {
            continue;
        };
        let out = dest.join(name);
        if entry.is_dir() {
            let _ = std::fs::create_dir_all(&out);
            continue;
        }
        if let Some(parent) = out.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut w = std::fs::File::create(&out).map_err(|e| format!("Extract failed: {e}"))?;
        std::io::copy(&mut entry, &mut w).map_err(|e| format!("Extract failed: {e}"))?;
    }
    Ok(())
}

/// If the archive ships a single root folder, descend into it.
pub(crate) fn normalize_root(extracted: &Path) -> PathBuf {
    let dirs: Vec<PathBuf> = std::fs::read_dir(extracted)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect()
        })
        .unwrap_or_default();
    let has_files = std::fs::read_dir(extracted)
        .map(|rd| rd.flatten().any(|e| e.path().is_file()))
        .unwrap_or(false);
    if dirs.len() == 1 && !has_files {
        dirs[0].clone()
    } else {
        extracted.to_path_buf()
    }
}

pub(crate) fn copy_dir_contents(src: &Path, dst: &Path, skip_prefix: &str) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("Copy failed: {e}"))?;
    let mut files = Vec::new();
    walk(src, &mut files);
    for f in files {
        let rel = f.strip_prefix(src).unwrap_or(&f);
        if rel
            .components()
            .next()
            .and_then(|c| c.as_os_str().to_str())
            .is_some_and(|c| c.eq_ignore_ascii_case(skip_prefix))
        {
            continue;
        }
        let out = dst.join(rel);
        if let Some(parent) = out.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::copy(&f, &out).map_err(|e| format!("Copy failed: {e}"))?;
    }
    Ok(())
}

/// `EnsureGamePatchesAsync`: fetch game-patches.zip, find the
/// `patches` dir inside, and replace `<emu_dir>/patches` with it.
fn install_patches(dl: &Shared, emu_dir: &Path, update_dir: &Path) -> Result<(), String> {
    // The game-patches repo ships a .7z on the "latest" tag.
    let arc_path = update_dir.join("game-patches.7z");
    download(dl, "Downloading game patches…", GAME_PATCHES_URL, &arc_path)?;
    let extracted = update_dir.join("patches_extracted");
    let _ = std::fs::remove_dir_all(&extracted);
    std::fs::create_dir_all(&extracted).map_err(|e| format!("Patch extract failed: {e}"))?;
    extract_archive(&arc_path, &extracted)?;

    // The archive may root at `patches/` or nest it one level down.
    let src = if extracted.join("patches").is_dir() {
        extracted.join("patches")
    } else {
        find_dir(&extracted, "patches").ok_or_else(|| "No patches folder in archive".to_string())?
    };
    let dst = emu_dir.join("patches");
    // Patch files carry `is_enabled` inline — a bare wipe+extract
    // drops every toggle the user applied. Snapshot the enabled
    // state first and re-apply it onto the fresh files (matched by
    // title id + patch name so upstream renames still resolve).
    let saved = snapshot_patch_state(&dst);
    let _ = std::fs::remove_dir_all(&dst);
    copy_dir_contents(&src, &dst, "")?;
    restore_patch_state(&dst, &saved);
    Ok(())
}

/// Toggle state snapshotted across a patches dir before a refresh.
/// `flags`: file name → patch name → enabled (name-keyed so a file
/// reorder or an upstream rename doesn't lose the user's toggles —
/// the restore also tries name-matching across same-title files).
/// `keep`: file name → raw text for files holding ≥1 enabled patch —
/// restored verbatim when the new archive dropped the file entirely
/// (custom/imported patch files and upstream removals alike).
#[derive(Default)]
struct PatchState {
    flags: HashMap<String, HashMap<String, bool>>,
    keep: HashMap<String, String>,
}

/// A patch file's title-id prefix — the first alphanumeric run of
/// the file name ("4D5307D5 - Game.patch.toml" → "4d5307d5").
fn patch_tid(file_name: &str) -> String {
    file_name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or("")
        .to_lowercase()
}

fn snapshot_patch_state(dir: &Path) -> PatchState {
    let mut saved = PatchState::default();
    let mut files = Vec::new();
    walk(dir, &mut files);
    for f in files {
        let is_patch = f
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.to_lowercase().ends_with(".patch.toml"));
        if !is_patch {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        let entries = super::xenia_cfg::parse_patch_entries(&text);
        if entries.is_empty() {
            continue;
        }
        let Ok(rel) = f.strip_prefix(dir) else { continue };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let mut flags = HashMap::new();
        let mut any_on = false;
        for e in entries {
            flags.insert(e.name.clone(), e.enabled);
            any_on |= e.enabled;
        }
        saved.flags.insert(rel.clone(), flags);
        if any_on {
            saved.keep.insert(rel, text);
        }
    }
    saved
}

fn restore_patch_state(dir: &Path, saved: &PatchState) {
    // Same-tid fallback map — a patch moved to a differently-named
    // file between DB versions still finds its saved state.
    let mut by_tid: HashMap<String, HashMap<String, bool>> = HashMap::new();
    for (rel, flags) in &saved.flags {
        let name = rel.rsplit('/').next().unwrap_or(rel);
        let tid = patch_tid(name);
        by_tid.entry(tid).or_default().extend(flags.clone());
    }
    let mut files = Vec::new();
    walk(dir, &mut files);
    for f in files {
        let is_patch = f
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.to_lowercase().ends_with(".patch.toml"));
        if !is_patch {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        let Ok(rel) = f.strip_prefix(dir) else { continue };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let fname = rel.rsplit('/').next().unwrap_or(&rel);
        let lookup = saved
            .flags
            .get(&rel)
            .or_else(|| by_tid.get(&patch_tid(fname)));
        let Some(saved_flags) = lookup else { continue };
        let mut entries = super::xenia_cfg::parse_patch_entries(&text);
        let mut touched = false;
        for e in entries.iter_mut() {
            if let Some(&on) = saved_flags.get(&e.name) {
                if e.enabled != on {
                    e.enabled = on;
                    touched = true;
                }
            }
        }
        if touched {
            let doc = super::xenia_cfg::rewrite_patch_doc(&text, &entries);
            let _ = std::fs::write(&f, doc);
        }
    }
    // Files the new archive no longer ships: restore the ones the
    // user had enabled patches in (custom files survive verbatim).
    for (rel, raw) in &saved.keep {
        let out = dir.join(rel);
        if !out.exists() {
            if let Some(p) = out.parent() {
                let _ = std::fs::create_dir_all(p);
            }
            let _ = std::fs::write(&out, raw);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// install_patches wipes `patches/` before extracting the fresh
    /// archive — the user's `is_enabled` toggles must be carried
    /// over by name, and files the new archive dropped but the user
    /// had enabled must come back verbatim.
    #[test]
    fn patch_state_survives_patches_refresh() {
        let base = std::env::temp_dir().join(format!("aes_ps_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dst = base.join("patches");
        let fresh = base.join("fresh");
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::create_dir_all(&fresh).unwrap();

        let doc = |on60: bool, onbloom: bool| {
            format!(
                "title_id = \"4D5307D5\"\n\n[[patch]]\n    name = \"60 FPS\"\n    is_enabled = {on60}\n\n[[patch]]\n    name = \"Bloom\"\n    is_enabled = {onbloom}\n"
            )
        };
        // Old install: 60 FPS on, Bloom off — and a custom file the
        // upstream archive never shipped.
        std::fs::write(dst.join("4D5307D5 - Game.patch.toml"), doc(true, false)).unwrap();
        let custom = "[[patch]]\n    name = \"My Fix\"\n    is_enabled = true\n";
        std::fs::write(dst.join("custom.patch.toml"), custom).unwrap();

        // Fresh archive: same file, all defaults off; plus a RENAMED
        // file carrying a patch the user had on in a removed file.
        std::fs::write(fresh.join("4D5307D5 - Game.patch.toml"), doc(false, false)).unwrap();
        std::fs::write(
            fresh.join("4D5308AA - Other v2.patch.toml"),
            "[[patch]]\n    name = \"Widescreen\"\n    is_enabled = false\n",
        )
        .unwrap();
        std::fs::write(
            dst.join("4D5308AA - Other.patch.toml"),
            "[[patch]]\n    name = \"Widescreen\"\n    is_enabled = true\n",
        )
        .unwrap();

        let saved = snapshot_patch_state(&dst);
        let _ = std::fs::remove_dir_all(&dst);
        copy_dir_contents(&fresh, &dst, "").unwrap();
        restore_patch_state(&dst, &saved);

        let out = std::fs::read_to_string(dst.join("4D5307D5 - Game.patch.toml")).unwrap();
        let entries = super::super::xenia_cfg::parse_patch_entries(&out);
        assert_eq!(entries[0].name, "60 FPS");
        assert!(entries[0].enabled);
        assert_eq!(entries[1].name, "Bloom");
        assert!(!entries[1].enabled);
        // Renamed file: tid-prefix fallback restored the toggle.
        let out = std::fs::read_to_string(dst.join("4D5308AA - Other v2.patch.toml")).unwrap();
        let entries = super::super::xenia_cfg::parse_patch_entries(&out);
        assert!(entries.iter().any(|e| e.name == "Widescreen" && e.enabled));
        // Custom file restored verbatim.
        assert_eq!(
            std::fs::read_to_string(dst.join("custom.patch.toml")).unwrap(),
            custom
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// arch_ok is the load-bearing guard — release listings mix
    /// foreign-arch builds into the same list and the picker used to
    /// grab an armhf AppImage on x86_64. Every spec's
    /// predicate routes through it, so a marker that slips past one
    /// platform check still dies here.
    #[test]
    fn arch_ok_rejects_foreign_arches() {
        #[cfg(target_arch = "x86_64")]
        {
            for bad in [
                "Emulator-armhf.AppImage",
                "Emulator-aarch64.AppImage",
                "emulator-linux-arm64.zip",
                "eden-arm64.AppImage",
                "rpcs3-v1.0-linux_aarch64.AppImage",
                "emulator-ubuntu-armv7.tar.gz",
                "thing-riscv64.AppImage",
            ] {
                assert!(!arch_ok(bad), "{bad} should be rejected");
            }
            for good in [
                "Emulator-x64.AppImage",
                "Emulator-2.6-linux-x86_64.AppImage",
                "rpcs3-v1.0-linux.AppImage",
                "Eden-Linux-v0.1-amd64-gcc.AppImage",
                "emulator-0.8.66-ubuntu-24.04.tar.gz",
            ] {
                assert!(arch_ok(good), "{good} should pass");
            }
        }
    }
}
