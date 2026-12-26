//! GameDB transport and sidecar updates. Matching stays in the portable crate.
use super::*;
use serde_json::Value;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering::Relaxed},
};
const DAY: u64 = 86400;
const SOURCE: &str = "https://app.lizardbyte.dev/GameDB";
// The editor and the automatic writer take this lock only during local commits.
pub(crate) static COMMIT: Mutex<()> = Mutex::new(());

fn signature(data: &[u8]) -> Option<Vec<u8>> {
    let reader = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let (w, h) = reader.into_dimensions().ok()?;
    if !(32..=4096).contains(&w) || !(32..=4096).contains(&h) {
        return None;
    }
    Some(
        image::load_from_memory(data)
            .ok()?
            .resize_exact(8, 8, image::imageops::FilterType::Triangle)
            .into_rgb8()
            .into_raw(),
    )
}

fn examples() -> PathBuf {
    cache_dir().join("Intelligence").join("covers")
}

fn model() -> &'static Mutex<aruangi::CoverModel> {
    static MODEL: OnceLock<Mutex<aruangi::CoverModel>> = OnceLock::new();
    MODEL.get_or_init(|| {
        let mut model = aruangi::CoverModel::default();
        if let Ok(files) = std::fs::read_dir(examples()) {
            for file in files.flatten() {
                let p = file.path();
                if p.extension().is_none_or(|e| e != "json") {
                    continue;
                }
                if let Ok(data) = std::fs::read(&p)
                    && let Ok((platform, title, rgb)) =
                        serde_json::from_slice::<(String, String, Vec<u8>)>(&data)
                    && let Some(id) = p.file_stem().and_then(|s| s.to_str())
                {
                    model.learn(id, &platform, &title, &rgb);
                }
            }
        }
        Mutex::new(model)
    })
}

// Explicit edits, disc-ID artwork and winning catalog covers teach
// the model. A web search result must never become its own evidence.
pub(crate) fn remember(path: &Path, platform: &str, title: &str, data: Option<&[u8]>) {
    let id = key_for(path);
    let rgb = data.and_then(signature).unwrap_or_default();
    let dir = examples();
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join(format!("{id}.json"));
    let tmp = file.with_extension("tmp");
    if let Ok(bytes) = serde_json::to_vec(&(platform, title, &rgb))
        && std::fs::write(&tmp, bytes).is_ok()
    {
        let _ = std::fs::rename(tmp, file);
    }
    model()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .learn(&id, platform, title, &rgb);
}
fn from_cover(path: &Path, platform: &str) -> Option<String> {
    let rgb = signature(&std::fs::read(cover_path(path)).ok()?)?;
    model()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .predict(&key_for(path), platform, &rgb)
        .map(str::to_owned)
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn get(agent: &ureq::Agent, url: &str, limit: u64) -> Option<Vec<u8>> {
    if std::env::var_os("ARUANGI_OFFLINE").is_some() {
        return None;
    }
    agent
        .get(url)
        .header("User-Agent", "AES-Oxide/0.1")
        .call()
        .ok()?
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .ok()
}

// Serialize concurrent requests for the same shard. Keep the last good
// response offline and never cache a timeout or an HTML error page.
fn json(agent: &ureq::Agent, group: &str, key: &str) -> Option<Value> {
    static LOCKS: [Mutex<()>; 32] = [const { Mutex::new(()) }; 32];
    let slot = crate::audio::stream_cache::hash_key(key) as usize % LOCKS.len();
    let _guard = LOCKS[slot].lock().unwrap_or_else(|e| e.into_inner());
    let dir = cache_dir().join("Intelligence");
    let file = dir.join(format!("{group}-{key}.json"));
    let old = std::fs::read(&file)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    if old.is_some()
        && file
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() < 7 * DAY)
    {
        return old;
    }
    let Some(bytes) = get(
        agent,
        &format!("{SOURCE}/{group}/{key}.json"),
        8 * 1024 * 1024,
    ) else {
        return old;
    };
    let Ok(data) = serde_json::from_slice::<Value>(&bytes) else {
        return old;
    };
    if !data.is_object() || (group == "games" && data["id"].as_u64() != key.parse().ok()) {
        return old;
    }
    let _ = std::fs::create_dir_all(dir);
    let tmp = file.with_extension("tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(tmp, file);
    }
    Some(data)
}

fn lookup(
    agent: &ureq::Agent,
    key: &str,
    title: &str,
    cancel: &AtomicBool,
) -> Option<aruangi::Match> {
    aruangi::platform(key)?;
    if cancel.load(Relaxed) {
        return None;
    }
    let cleaned = clean_rom_stem(title).replace(", The_ ", ", The - ");
    let mut name = natural_title(&cleaned);
    // Saturn collections sometimes prefix the disc catalogue number.
    if key == "SATURN"
        && let Some((number, rest)) = name.split_once(' ')
        && number.len() == 3
        && number.bytes().all(|n| n.is_ascii_digit())
    {
        name = rest.to_owned();
    }
    let name = if key == "SATURN" || key == "PSX" {
        name.rsplit_once(" Disk ")
            .filter(|(_, n)| n.parse::<u8>().is_ok())
            .map_or(name.clone(), |(s, _)| s.to_string())
    } else {
        name
    };
    let name = aruangi::catalog_title(key, &name);
    let identity = aruangi::learned_key(key, name)?;
    let dir = cache_dir().join("Intelligence").join("matches");
    let hash = crate::audio::stream_cache::hash_key(&identity);
    let file = dir.join(format!("{hash:016x}.json"));
    if let Ok(bytes) = std::fs::read(&file)
        && let Ok((saved, id, stamp)) = serde_json::from_slice::<(String, u64, u64)>(&bytes)
        && saved == identity
        && now().checked_sub(stamp).is_some_and(|age| age < 7 * DAY)
        && let Some(record) = json(agent, "games", &id.to_string())
        && let Some(m) = aruangi::recall(key, name, id, record)
    {
        return (!cancel.load(Relaxed)).then_some(m);
    }
    let bucket = aruangi::bucket(name)?;
    let index = json(agent, "buckets", &bucket)?;
    let matched = aruangi::recognize(key, name, &index, |id| {
        if cancel.load(Relaxed) {
            return None;
        }
        json(agent, "games", &id.to_string())
    })?;
    if cancel.load(Relaxed) {
        return None;
    }
    if matched.learnable() && std::env::var_os("ARUANGI_OFFLINE").is_none() {
        let _guard = COMMIT.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = file.with_extension("tmp");
        if let Ok(bytes) = serde_json::to_vec(&(identity, matched.id, now()))
            && std::fs::create_dir_all(dir).is_ok()
            && std::fs::write(&tmp, bytes).is_ok()
        {
            let _ = std::fs::rename(tmp, file);
        }
    }
    Some(matched)
}

/// Ok(None) is a genuine miss. Err means a catalog request or verified
/// image failed, so the browser can retry without re-querying ambiguous games.
pub(crate) fn project_images(
    agent: &ureq::Agent, system: &str, title: &str, year: Option<u32>,
) -> Result<Option<(Vec<u8>, Option<Vec<u8>>)>, ()> {
    let Some(bucket) = aruangi::bucket(title) else { return Ok(None) };
    let mut interrupted = false;
    let mut matched = || {
        let index = json(agent, "buckets", &bucket).or_else(|| { interrupted = true; None })?;
        let m = aruangi::recognize_project(system, title, year, &index, |id| {
            let row = json(agent, "games", &id.to_string());
            interrupted |= row.is_none();
            row
        })?;
        if m.confidence != 100 { return None; }
        let cover = image_bytes(agent, m.cover.as_deref()?, true)
            .or_else(|| { interrupted = true; None })?;
        let art = m.artwork.or(m.screenshot).and_then(|id| image_bytes(agent, &id, false));
        Some((cover, art))
    };
    let images = matched().or_else(|| {
        // Console box scans are indexed by original system and retail title.
        // Never substitute a generic image search when no catalog record exists.
        if std::env::var_os("ARUANGI_OFFLINE").is_some() { return None; }
        let folder = libretro_folder(system)?;
        let index = libretro_index(agent, system)?;
        libretro_candidates(&index, &[], &title_variants(title), None).iter()
            .filter(|name| !lr_is_odd(name)).take(2)
            .find_map(|file| libretro_bytes(agent, folder, file)).map(|cover| (cover, None))
    });
    if images.is_none() && interrupted && std::env::var_os("ARUANGI_OFFLINE").is_none() {
        return Err(());
    }
    Ok(images)
}

fn image_bytes(agent: &ureq::Agent, file: &str, cover: bool) -> Option<Vec<u8>> {
    let size = if cover {
        "t_cover_big"
    } else {
        "t_screenshot_big"
    };
    let bytes = get(
        agent,
        &format!("https://images.igdb.com/igdb/image/upload/{size}/{file}"),
        5 * 1024 * 1024,
    )?;
    let (w, h) = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    if w < 100 || h < 80 || w > 4096 || h > 4096 || (!cover && w <= h) || !is_cover_image(&bytes) {
        return None;
    }
    Some(bytes)
}

// Prefer a catalogue cover tied to a confirmed game over generic web results.
pub(super) fn catalog_cover(
    agent: &ureq::Agent,
    key: &str,
    platform: &str,
    path: &Path,
    query: &str,
    cancel: &AtomicBool,
) -> Option<PathBuf> {
    let m = lookup(agent, key, query, cancel)?;
    if cancel.load(Relaxed) {
        return None;
    }
    let bytes = image_bytes(agent, m.cover.as_deref()?, true)?;
    let _guard = COMMIT.lock().unwrap_or_else(|e| e.into_inner());
    let doc = load_meta(path).unwrap_or_default();
    if cancel.load(Relaxed) || doc.user_edited || doc.cover_manual {
        return None;
    }
    let saved = save_cover(path, &bytes)?;
    remember(path, platform, &m.title, Some(&bytes));
    Some(saved)
}

fn has(doc: &RomMetaDoc, kind: &str) -> bool {
    doc.images.iter().any(|r| r.kind.eq_ignore_ascii_case(kind))
}

fn fill(doc: &mut RomMetaDoc, m: &aruangi::Match, platform: &str) {
    if doc.user_edited {
        return;
    }
    if doc.title.is_empty() {
        doc.title = m.title.clone()
    }
    if doc.platform.is_empty() {
        doc.platform = platform.to_owned()
    }
    if doc.developer.is_empty() {
        doc.developer = m.developer.clone()
    }
    if doc.year == 0 {
        doc.year = m.year.unwrap_or_default()
    }
    if doc.genre.is_empty() {
        doc.genre = m.genres.clone()
    }
    if doc.comment.is_empty() {
        doc.comment = m.summary.clone()
    }
    doc.catalog_id = m.id;
    doc.catalog_modes = m.modes.clone();
    doc.catalog_checked = now();
}

pub(super) fn enrich(
    agent: &ureq::Agent,
    key: &str,
    platform: &str,
    path: &Path,
    title: Option<&str>,
    has_cover: bool,
    cancel: &AtomicBool,
) -> Option<RomInfo> {
    let doc = load_meta(path).unwrap_or_default();
    if doc.user_edited
        || cancel.load(Relaxed)
        || doc.catalog_checked > 0
            && now().saturating_sub(doc.catalog_checked) < 7 * DAY
            && has_cover
            && title.is_some()
    {
        return None;
    }
    let query = title.or_else(|| path.file_stem()?.to_str())?;
    let m = lookup(agent, key, query, cancel).or_else(|| {
        if title.is_some() || !has_cover || cancel.load(Relaxed) {
            return None;
        }
        lookup(agent, key, &from_cover(path, platform)?, cancel)
    })?;
    if cancel.load(Relaxed) {
        return None;
    }
    let cover = if !has_cover && !doc.cover_manual {
        m.cover.as_deref().and_then(|f| image_bytes(agent, f, true))
    } else {
        None
    };
    let mut extras = Vec::new();
    for (kind, file) in [
        ("Banner", m.artwork.as_deref()),
        ("Gameplay", m.screenshot.as_deref()),
    ] {
        if cancel.load(Relaxed) {
            return None;
        }
        if !has(&doc, kind)
            && let Some(data) = file.and_then(|f| image_bytes(agent, f, false))
        {
            extras.push((kind, data));
        }
    }
    let _guard = COMMIT.lock().unwrap_or_else(|e| e.into_inner());
    let mut doc = load_meta(path).unwrap_or_default();
    if cancel.load(Relaxed) || doc.user_edited || (doc.catalog_id != 0 && doc.catalog_id != m.id) {
        return None;
    }
    let mut info = RomInfo {
        path: path.into(),
        title: None,
        cover: None,
        cover_replaced: false,
    };
    if title.is_none() && cached_title(path).is_none() {
        save_cached_title(path, &m.title);
        info.title = Some(m.title.clone());
    }
    if !cover_is_manual(&doc)
        && !cover_path(path).exists()
        && let Some(data) = cover
    {
        info.cover = save_cover(path, &data);
        if info.cover.is_some() {
            remember(path, platform, &m.title, Some(&data));
            doc.cover_rev = cover_revision(key);
        }
    }
    fill(&mut doc, &m, platform);
    for (kind, bytes) in extras {
        if has(&doc, kind) {
            continue;
        }
        let p = meta_image_path(path, doc.images.len());
        let Some(file) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let tmp = p.with_extension("extra.tmp");
        if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(tmp, &p).is_ok() {
            doc.images.push(MetaImageRef {
                kind: kind.to_owned(),
                file: file.to_owned(),
            });
        }
    }
    let _ = save_meta(path, &doc);
    (info.title.is_some() || info.cover.is_some()).then_some(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires ARUANGI_SAMPLE pointing to a local JSON manifest and online data"]
    fn library_trial() {
        let entries: Vec<Value> = serde_json::from_slice(
            &std::fs::read(std::env::var_os("ARUANGI_SAMPLE").unwrap()).unwrap(),
        )
        .unwrap();
        eprintln!("Cache: {}", cache_dir().display());
        let index = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    let agent: ureq::Agent = ureq::Agent::config_builder()
                        .timeout_global(Some(Duration::from_secs(8)))
                        .build()
                        .into();
                    while let Some(row) = entries.get(index.fetch_add(1, Relaxed)) {
                        let path = Path::new(row["path"].as_str().unwrap());
                        let key = row["section"].as_str().unwrap();
                        let name = crate::emulation::CONSOLES
                            .iter()
                            .find(|c| c.0 == key)
                            .unwrap()
                            .1;
                        enrich(
                            &agent,
                            key,
                            name,
                            path,
                            row["title"].as_str(),
                            row["cover"].as_bool().unwrap(),
                            &AtomicBool::new(false),
                        );
                        let d = load_meta(path).unwrap_or_default();
                        for i in 0..d.images.len() {
                            assert!(is_cover_image(
                                &std::fs::read(meta_image_path(path, i)).unwrap()
                            ));
                        }
                        eprintln!(
                            "RESULT {key} {} {} {} {}",
                            key_for(path),
                            d.catalog_id,
                            d.images.len(),
                            d.title
                        );
                    }
                });
            }
        });
    }

    #[test]
    fn scanner_uses_cached_records_and_visual_corrections() {
        let path = Path::new("unknown-set.zip");
        let data = include_bytes!("../../../assets/consoles/Arcade.png");
        save_cover(path, data).unwrap();
        let doc = RomMetaDoc {
            cover_rev: ARCADE_COVER_REV,
            ..Default::default()
        };
        save_meta(path, &doc).unwrap();
        remember(
            Path::new("training.zip"),
            "Arcade",
            "Sample Game",
            Some(data),
        );
        let dir = cache_dir().join("Intelligence");
        for (file, body) in [
            ("buckets-un.json", serde_json::json!({})),
            (
                "buckets-sa.json",
                serde_json::json!({"123":{"name":"Sample Game"}}),
            ),
            (
                "games-123.json",
                serde_json::json!({"id":123,"name":"Sample Game","platforms":[52],"summary":"Info","release_dates":[{"platform":52,"y":1998}]}),
            ),
        ] {
            std::fs::write(dir.join(file), body.to_string()).unwrap();
        }
        let rx = spawn_resolver(
            "ARCADE".into(),
            "Arcade".into(),
            vec![path.into()],
            Default::default(),
        );
        let updates: Vec<_> = rx.into_iter().collect();
        assert!(
            updates
                .iter()
                .any(|r| r.title.as_deref() == Some("Sample Game"))
        );
        assert_eq!(load_meta(path).unwrap().comment, "Info");
        assert_eq!(cached_title(path).as_deref(), Some("Sample Game"));
        assert_eq!(std::fs::read(cover_path(path)).unwrap(), data);
        if std::env::var_os("ARUANGI_OFFLINE").is_none() {
            // A second copy can resolve from the learned ID without a title index.
            std::fs::write(dir.join("buckets-sa.json"), "{}").unwrap();
            let agent = ureq::Agent::new_with_defaults();
            let cancel = AtomicBool::new(false);
            assert_eq!(
                lookup(&agent, "ARCADE", "Sample Game", &cancel).unwrap().id,
                123
            );
            assert!(lookup(&agent, "GCN", "Sample Game", &cancel).is_none());
        }
    }

    #[test]
    fn manual_cache_survives_refresh() {
        let path = Path::new("editor/protected.nes");
        save_cached_title(path, "Chosen title");
        save_cover(path, b"selected").unwrap();
        let d = RomMetaDoc {
            user_edited: true,
            cover_manual: true,
            ..Default::default()
        };
        save_meta(path, &d).unwrap();
        clear_cache(path);
        assert_eq!(cached_title(path).as_deref(), Some("Chosen title"));
        assert_eq!(std::fs::read(cover_path(path)).unwrap(), b"selected");
    }

    #[test]
    fn editor_wins_and_platform_year_is_preserved() {
        let idx = serde_json::json!({"1":{"name":"Sample"}});
        let m=aruangi::recognize("PSX","Sample",&idx,|_|Some(serde_json::json!({
            "name":"Sample","id":1,"platforms":[7],"summary":"Description","genres":[{"name":"Racing"}],
            "release_dates":[{"platform":7,"y":1995}]}))).unwrap();
        let mut d = RomMetaDoc {
            user_edited: true,
            ..Default::default()
        };
        fill(&mut d, &m, "PlayStation");
        assert_eq!(d.catalog_id, 0);
        assert!(d.comment.is_empty());
        d.user_edited = false;
        d.year = 1996;
        fill(&mut d, &m, "PlayStation");
        assert_eq!(
            (d.year, d.genre.as_str(), d.comment.as_str()),
            (1996, "Racing", "Description")
        );
    }
    #[test]
    #[ignore = "requires live GameDB and IGDB"]
    fn live_catalog() {
        let agent = ureq::Agent::new_with_defaults();
        let cancel = AtomicBool::new(false);
        for (key, name) in [
            ("N64", "Banjo-Kazooie"),
            (
                "ARCADE",
                "Street Fighter III 3rd Strike: Fight for the Future (Europe 990608)",
            ),
            ("NES", "Zelda II: The Adventure of Link"),
        ] {
            let path = PathBuf::from(format!("sample/{key}.zip"));
            let info = enrich(&agent, key, key, &path, Some(name), false, &cancel).unwrap();
            let d = load_meta(&path).unwrap();
            eprintln!(
                "{key} {} {} year={} images={}",
                d.title,
                d.developer,
                d.year,
                d.images.len()
            );
            assert!(info.cover.is_some() && d.year > 0 && !d.comment.is_empty());
            assert!(has(&d, "Banner") && has(&d, "Gameplay"));
            assert!(enrich(&agent, key, key, &path, Some(name), true, &cancel).is_none());
        }
    }
}
