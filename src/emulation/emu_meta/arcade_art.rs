//! Display aliases for compact arcade set names. Artwork selection belongs
//! to the AES library. These labels never select a core, ROM or revision.
use super::*;

struct Entry {
    title: &'static str,
    art: &'static str,
    kind: &'static str,
}
fn entry(path: &Path) -> Option<Entry> {
    let stem = path.file_stem()?.to_str()?.to_ascii_lowercase();
    let (title, art, kind) = match stem.as_str() {
        "swa" => ("Star Wars Arcade", "Star Wars Arcade (US)", "Boxarts"),
        "vf" => ("Virtua Fighter", "Virtua Fighter", "Boxarts"),
        "vr" => ("Virtua Racing", "Virtua Racing", "Boxarts"),
        "wingwar" => ("Wing War", "Wing War (World)", "Boxarts"),
        "bel" => ("Behind Enemy Lines", "Behind Enemy Lines", "Snaps"),
        "daytona" => ("Daytona USA", "Daytona USA (Japan, Revision A)", "Snaps"),
        "desert" => ("Desert Tank", "Desert Tank", "Snaps"),
        "doa" => (
            "Dead or Alive",
            "Dead or Alive (Model 2B, Revision C)",
            "Snaps",
        ),
        "dynabb97" => (
            "Dynamite Baseball 97",
            "Dynamite Baseball 97 (Revision A)",
            "Snaps",
        ),
        "dynamcop" => ("Dynamite Cop", "Dynamite Cop (Export, Model 2A)", "Snaps"),
        "fvipers" => ("Fighting Vipers", "Fighting Vipers (Revision D)", "Boxarts"),
        "gunblade" => ("Gunblade NY", "Gunblade NY (Revision A)", "Boxarts"),
        "hotd" => (
            "The House of the Dead",
            "The House of the Dead (Revision A)",
            "Boxarts",
        ),
        "indy500" => ("Indy 500", "INDY 500 Twin (Revision A, Newer)", "Boxarts"),
        "lastbrnx" => ("Last Bronx", "", ""),
        "manxtt" | "manxttc" => (
            "Manx TT Superbike",
            "Manx TT Superbike - DX (Revision D)",
            "Snaps",
        ),
        "motoraid" => ("Motor Raid", "Motor Raid - Twin", "Snaps"),
        "overrev" => ("Over Rev", "Over Rev (Model 2C, Revision A)", "Boxarts"),
        "pltkids" => ("Pilot Kids", "Pilot Kids (Model 2A)", "Boxarts"),
        "rchase2" => ("Rail Chase 2", "Rail Chase 2 (Revision A)", "Boxarts"),
        "schamp" => ("Sonic Championship", "", ""),
        "segawski" => (
            "Sega Water Ski",
            "Sega Water Ski (Japan, Revision A)",
            "Snaps",
        ),
        "sgt24h" => ("Super GT 24h", "Super GT 24h", "Boxarts"),
        "skisuprg" => ("Sega Ski Super G", "Sega Ski Super G", "Boxarts"),
        "skytargt" => ("Sky Target", "Sky Target", "Boxarts"),
        "srallyc" => (
            "Sega Rally Championship",
            "Sega Rally Championship - Twin_DX (Revision C)",
            "Boxarts",
        ),
        "stcc" => (
            "Sega Touring Car Championship",
            "Sega Touring Car Championship (newer)",
            "Boxarts",
        ),
        "topskatr" => ("Top Skater", "Top Skater (Export, Revision A)", "Titles"),
        "vcop" => ("Virtua Cop", "Virtua Cop (Revision B)", "Boxarts"),
        "vcop2" => ("Virtua Cop 2", "Virtua Cop 2", "Boxarts"),
        "vf2" => (
            "Virtua Fighter 2",
            "Virtua Fighter 2 (Version 2.1)",
            "Boxarts",
        ),
        "von" => ("Cyber Troopers Virtual-On", "", ""),
        "vstriker" => ("Virtua Striker", "Virtua Striker (Revision A)", "Boxarts"),
        "waverunr" => ("Wave Runner", "Wave Runner (Japan, Revision A)", "Boxarts"),
        "zerogun" => ("Zero Gunner", "Zero Gunner (Export, Model 2B)", "Boxarts"),
        "dayto2pe" => ("Daytona USA 2 Power Edition", "", ""),
        "scuda" => ("Scud Race", "", ""),
        "scudp" | "scudplusa" => ("Scud Race Plus", "", ""),
        "swtrilgy" => ("Star Wars Trilogy Arcade", "", ""),
        "vf3" => ("Virtua Fighter 3", "", ""),
        _ => return None,
    };
    Some(Entry { title, art, kind })
}
pub(super) fn title(path: &Path) -> Option<String> {
    Some(entry(path)?.title.to_string())
}

fn picture(agent: &ureq::Agent, kind: &str, name: &str) -> Option<Vec<u8>> {
    let get = |file: &str| {
        let url = format!(
            "https://raw.githubusercontent.com/libretro-thumbnails/MAME/master/Named_{kind}/{}",
            escape(file)
        );
        agent
            .get(&url)
            .header("User-Agent", "AES_Oxide")
            .call()
            .ok()?
            .body_mut()
            .read_to_vec()
            .ok()
    };
    let mut bytes = get(&format!("{}.png", lr_file_stem(name)))?;
    if let Some(target) = lr_symlink_target(&bytes) {
        bytes = get(&target)?;
    }
    is_cover_image(&bytes).then_some(bytes)
}
pub(super) fn fetch(
    agent: &ureq::Agent,
    path: &Path,
    title: Option<&str>,
    stem: &str,
    cancel: &std::sync::atomic::AtomicBool,
) -> (Option<PathBuf>, bool) {
    let ok = || !cancel.load(std::sync::atomic::Ordering::Relaxed);
    let known = entry(path);
    let mut candidates = Vec::new();
    if let Some(item) = &known {
        if !item.art.is_empty() {
            candidates.push((item.kind, item.art));
        }
    }
    let name = title.unwrap_or(stem);
    if known.as_ref().is_none_or(|a| a.title != name) {
        for kind in ["Boxarts", "Snaps", "Titles"] {
            if !candidates.contains(&(kind, name)) {
                candidates.push((kind, name));
            }
        }
    }
    // A regional DAT entry often has only a parent flyer. Use AES's
    // normal regional matcher for other arcade families as well.
    if known.is_none() && title.is_some() && ok() {
        if let Some(idx) = libretro_index(agent, "ARCADE") {
            for key in libretro_candidates(&idx, &[], &[name.to_owned()], region_of(name))
                .into_iter()
                .take(2)
            {
                if !ok() {
                    return (None, false);
                }
                if let Some(bytes) = picture(agent, "Boxarts", &key) {
                    return (ok().then(|| save_cover(path, &bytes)).flatten(), true);
                }
            }
        }
    }
    for (kind, key) in candidates {
        if !ok() {
            return (None, false);
        }
        if let Some(bytes) = picture(agent, kind, key) {
            return (ok().then(|| save_cover(path, &bytes)).flatten(), true);
        }
    }
    // Prefer a stable arcade flyer to changing search results for titles
    // missing from the thumbnail collection. No images ship with AES.
    if let Some(item) = &known
        && ok()
    {
        let file = match item.title {
            "Sonic Championship" => Some("5/5b/Sonic_the_Fighters.png"),
            "Last Bronx" => Some("d/d7/Last_Bronx_arcade_flyer.jpg"),
            "Virtua Fighter 3" => Some("8/85/Virtua_Fighter_3_flyer.jpg"),
            "Star Wars Trilogy Arcade" => Some("3/37/Star_Wars_Trilogy_arcade_flyer.jpg"),
            "Scud Race" | "Scud Race Plus" => Some("3/3f/Scud_Race_flyer.png"),
            "Daytona USA 2 Power Edition" => Some("2/2c/Daytona_USA_2_flyer.jpg"),
            _ => None,
        };
        if let Some(file) = file {
            let url = format!("https://upload.wikimedia.org/wikipedia/en/{file}");
            if let Ok(mut response) = agent
                .get(&url)
                .header("User-Agent", "AES-Oxide/0.1 (https://www.aruantec.com)")
                .call()
                && let Ok(bytes) = response.body_mut().read_to_vec()
                && is_cover_image(&bytes)
                && ok()
            {
                return (save_cover(path, &bytes), true);
            }
        }
    }
    // Submit only descriptive catalogue names, never file paths or bare ZIP IDs.
    let query = known.as_ref().map(|e| e.title).or_else(|| {
        title.filter(|n| !n.eq_ignore_ascii_case(stem) && n.len() >= 4 && !n.contains(['/', '\\']))
    });
    if let Some(name) = query
        && ok()
    {
        let publisher = if known.is_some() { "Sega" } else { "" };
        let aspect = &[0.71, 0.75, 1.33];
        let query = format!("\"{name}\" {publisher} arcade flyer");
        let mut urls = image_candidates(agent, &query, aspect, Duration::from_millis(4500));
        urls.retain(|url| arcade_candidate(url) && matches_flyer(name, url));
        urls.sort_by_key(|u| {
            let url = u.to_ascii_lowercase();
            (!url.contains("flyer"), !url.contains("arcade"))
        });
        if let Some((bytes, _)) = pick_cover(agent, &urls, aspect, cancel) {
            return (ok().then(|| save_cover(path, &bytes)).flatten(), true);
        }
        // Some titles have cabinet and title-screen images only.
        if ok() {
            let alias = if name == "Sonic Championship" {
                "Sonic the Fighters"
            } else {
                name
            };
            let query = format!("{alias} {publisher} arcade cabinet");
            let urls = image_candidates(agent, &query, aspect, Duration::from_millis(4500));
            let urls: Vec<_> = urls
                .into_iter()
                .filter(|url| arcade_candidate(url) && matches_flyer(name, url))
                .collect();
            if let Some((bytes, _)) = pick_cover(agent, &urls, aspect, cancel) {
                return (ok().then(|| save_cover(path, &bytes)).flatten(), true);
            }
        }
    }
    (None, false)
}
fn matches_flyer(title: &str, url: &str) -> bool {
    // Shared keywords like "Championship" can return unrelated sports flyers.
    let url = url.to_ascii_lowercase();
    match title {
        "Sonic Championship" => {
            (url.contains("sonic") && (url.contains("champ") || url.contains("fight")))
                || url.contains("schamp")
                || url.contains("sfight")
        }
        "Last Bronx" => url.contains("bronx") || url.contains("lastbrnx"),
        _ => true,
    }
}
fn arcade_candidate(url: &str) -> bool {
    let path = url.to_ascii_lowercase();
    ![
        "saturn",
        "genesis",
        "megadrive",
        "sega-32x",
        "sega32x",
        "dreamcast",
        "playstation",
        "xbox",
        "gamecube",
        "nintendo",
        "ps2",
        "ps3",
    ]
    .iter()
    .any(|marker| path.contains(marker))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_names_resolve_to_art_and_titles_independently() {
        let wing = entry(Path::new("WINGWAR.ZIP")).unwrap();
        assert_eq!((wing.title, wing.art), ("Wing War", "Wing War (World)"));
        assert_eq!(entry(Path::new("motoraid.zip")).unwrap().kind, "Snaps");
        assert!(entry(Path::new("nomatch.zip")).is_none());
        assert!(!matches_flyer(
            "Sonic Championship",
            "https://example.org/rally_championship.png"
        ));
        assert!(matches_flyer(
            "Sonic Championship",
            "https://example.org/flyers/sonic-the-fighters.jpg"
        ));
        assert!(arcade_candidate(
            "https://example.org/arcade/flyers/vf3.jpg"
        ));
        assert!(!arcade_candidate(
            "https://example.org/Sega-Saturn/LastBronx.jpg"
        ));
    }
    #[test]
    #[ignore = "requires local Model folders and online artwork"]
    fn model_library_artwork() {
        let root = PathBuf::from(std::env::var_os("MODELX_ROOT").unwrap());
        let mut paths = Vec::new();
        for folder in ["Model1", "Model2", "Model3"] {
            for item in std::fs::read_dir(root.join(folder)).unwrap().flatten() {
                let p = item.path();
                if p.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
                {
                    paths.push(p);
                }
            }
        }
        let count = paths.len();
        let rx = spawn_resolver(
            "ARCADE".into(),
            "Arcade".into(),
            paths.clone(),
            Default::default(),
        );
        let mut hits = 0;
        let mut received = 0;
        for info in rx {
            received += 1;
            let good = info
                .cover
                .is_some_and(|p| std::fs::read(p).is_ok_and(|bytes| is_cover_image(&bytes)));
            hits += usize::from(good);
            println!(
                "{:?} {:?} cover={good}",
                info.path.file_stem().unwrap(),
                info.title
            );
        }
        println!("{hits} loaded of {received} received");
        assert_eq!(received, count);
        assert_eq!(hits, count);
        // A cancelled fetch cannot contact an image service. All 42
        // covers must still be found in cache or local media.
        let agent = ureq::Agent::new_with_defaults();
        let offline = std::sync::atomic::AtomicBool::new(true);
        for path in paths {
            let info = resolve_one(&agent, "ARCADE", "Arcade", None, &path, &offline);
            assert!(
                info.cover.is_some() && !info.cover_replaced,
                "{}",
                path.display()
            );
            assert_eq!(initial_arcade_cover(&path), info.cover);
        }
    }
}
