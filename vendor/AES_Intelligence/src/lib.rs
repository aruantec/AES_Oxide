//! Offline game identification over a small, replaceable catalogue bucket.
//! Transport and persistence belong to the host. A match needs a title,
//! a compatible platform and a unique winner.
use serde_json::Value;

pub fn platform(key: &str) -> Option<u64> {
    Some(match key {
        "3DS" => 37,
        "ARCADE" | "FBN" => 52,
        "DC" => 23,
        "DOS" => 13,
        "GBA" => 24,
        "GCN" => 21,
        "GENESIS" => 29,
        "32X" => 30,
        "SEGACD" => 78,
        "N64" => 4,
        "NES" => 18,
        "PS2" => 8,
        "PS3" => 9,
        "PS4" => 48,
        "PSP" => 38,
        "PSX" => 7,
        "SNES" => 19,
        "SATURN" => 32,
        "SWITCH" => 130,
        "WII" => 5,
        "WIIU" => 41,
        "X360" => 12,
        "XBOX" => 11,
        _ => return None,
    })
}

pub fn bucket(title: &str) -> Option<String> {
    let lower = title.trim().to_lowercase();
    let mut chars = lower.chars();
    let a = chars.next()?;
    let b = chars.next()?;
    if !a.is_ascii_alphanumeric() {
        return Some("@".into());
    }
    Some(if b.is_ascii_alphanumeric() {
        format!("{a}{b}")
    } else if !b.is_alphanumeric() {
        a.to_string()
    } else {
        "@".into()
    })
}

/// Regional titles and abbreviated board labels. Keep the DAT title in
/// the library and apply these equivalences during lookup only.
pub fn catalog_title<'a>(system: &str, title: &'a str) -> &'a str {
    match (system, title) {
        ("ARCADE" | "FBN", "Street Fighter III 3rd Strike: Fight for the Future") => {
            "Street Fighter III: 3rd Strike"
        }
        ("ARCADE" | "FBN", "JoJo's Bizarre Adventure") => {
            "JoJo's Bizarre Adventure: Heritage for the Future"
        }
        ("ARCADE" | "FBN", "Mars Matrix: Hyper Solid Shooting") => "Mars Matrix",
        ("ARCADE" | "FBN", "Vampire Hunter 2: Darkstalkers Revenge") => "Vampire Hunter 2",
        ("DC", "POWER STONE 2 JAPAN") => "Power Stone 2",
        ("DC", "GUILTY GEAR X V1.00") => "Guilty Gear X",
        ("N64", "Hoshi no Kirby 64") => "Kirby 64: The Crystal Shards",
        ("N64", "Wave Race 64: Kawasaki Jet Ski") => "Wave Race 64",
        ("3DS", "KINGDOM HEARTS 3D") => "Kingdom Hearts 3D: Dream Drop Distance",
        ("SNES", "DONKEY KONG COUNTRY 3") => "Donkey Kong Country 3: Dixie Kong's Double Trouble!",
        ("SATURN", "Sega Rally") => "Sega Rally Championship",
        ("SATURN", "Sega Ages: Space Harrier") => "Space Harrier",
        ("SATURN", "Cotton 2" | "Magical Night Dreams: Cotton 2") => {
            "Cotton 2: Magical Night Dreams"
        }
        ("SATURN", "Magical Night Dreams: Cotton Boomerang") => "Cotton Boomerang",
        _ => title,
    }
}

fn normalized(s: &str) -> String {
    let s = s
        .to_lowercase()
        .replace('&', " and ")
        .replace('+', " plus ")
        .replace('é', "e");
    let mut words = Vec::new();
    for token in s
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
    {
        words.push(match token {
            "ii" => "2",
            "iii" => "3",
            "iv" => "4",
            "vi" => "6",
            "vii" => "7",
            "viii" => "8",
            "ix" => "9",
            "vs" => "versus",
            other => other,
        });
    }
    words.join("")
}

// One transcription error is tolerated only on long titles with identical
// edition numbers. An unmatched subtitle, sequel or regional port is not a typo.
fn score(a: &str, b: &str) -> u8 {
    if a == b && !a.is_empty() {
        return 100;
    }
    if a.len().min(b.len()) < 10
        || a.len().abs_diff(b.len()) > 1
        || !a.is_ascii()
        || !b.is_ascii()
        || !a
            .bytes()
            .filter(u8::is_ascii_digit)
            .eq(b.bytes().filter(u8::is_ascii_digit))
    {
        return 0;
    }
    let (a, b) = if a.len() >= b.len() {
        (a.as_bytes(), b.as_bytes())
    } else {
        (b.as_bytes(), a.as_bytes())
    };
    let i = a.iter().zip(b).take_while(|(l, r)| l == r).count();
    let j = if a.len() == b.len() { i + 1 } else { i };
    if a[i + 1..] == b[j..] { 93 } else { 0 }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub id: u64,
    pub confidence: u8,
    pub title: String,
    pub year: Option<u32>,
    pub developer: String,
    pub genres: String,
    pub summary: String,
    pub modes: String,
    pub cover: Option<String>,
    pub artwork: Option<String>,
    pub screenshot: Option<String>,
}

fn rows<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v[key].as_array().into_iter().flatten()
}

fn names<'a>(values: impl Iterator<Item = &'a Value>) -> String {
    values
        .filter_map(|v| v["name"].as_str())
        .take(6)
        .collect::<Vec<_>>()
        .join(", ")
}

fn image(v: &Value) -> Option<String> {
    let url = v["url"].as_str()?.trim_start_matches("https:");
    let file = url.strip_prefix("//images.igdb.com/igdb/image/upload/t_thumb/")?;
    let stem = file.strip_suffix(".jpg")?;
    if stem.is_empty()
        || stem.len() > 80
        || !stem.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        return None;
    }
    Some(file.into())
}

/// Scope a previously verified catalog choice to one system and title.
pub fn learned_key(system: &str, title: &str) -> Option<String> {
    let title = normalized(title);
    if title.is_empty() || title.len() > 240 {
        return None;
    }
    Some(format!("{}-{title}", platform(system)?))
}

impl Match {
    pub fn learnable(&self) -> bool {
        self.confidence == 100 && (self.year.is_some() || !self.developer.is_empty())
    }
}

/// Recheck the record in case a catalog correction changed its identity.
pub fn recall(system: &str, title: &str, id: u64, detail: Value) -> Option<Match> {
    let index = serde_json::json!({(id.to_string()): {"name": detail["name"]}});
    let mut record = Some(detail);
    recognize(system, title, &index, |_| record.take()).filter(Match::learnable)
}

#[test]
fn recall_requires_exact_title_platform_and_record() {
    let row = serde_json::json!({"id":7,"name":"Banjo Kazooie","platforms":[4],"release_dates":[{"platform":4,"y":1998}]});
    assert!(recall("N64", "Banjo-Kazooie", 7, row.clone()).is_some());
    assert!(recall("N64", "Banjo Kazooe", 7, row.clone()).is_none());
    assert!(recall("N64", "Banjo Kazooie", 8, row.clone()).is_none());
    assert!(recall("GCN", "Banjo Kazooie", 7, row).is_none());
}

/// Inspect only the closest names in the supplied index. Failure to load
/// a tied candidate is inconclusive, so never select its rival by default.
pub fn recognize(
    system: &str,
    title: &str,
    index: &Value,
    mut detail: impl FnMut(u64) -> Option<Value>,
) -> Option<Match> {
    let target = platform(system)?;
    let needle = normalized(title);
    if needle.is_empty() || needle.len() > 240 {
        return None;
    }
    let mut best = 0;
    let mut ids = Vec::new();
    for (key, row) in index.as_object()? {
        let Some(name) = row["name"].as_str() else {
            continue;
        };
        let rank = score(&needle, &normalized(name));
        if rank == 0 || rank < best {
            continue;
        }
        if rank > best {
            best = rank;
            ids.clear()
        }
        ids.push(key.parse::<u64>().ok()?);
    }
    if ids.len() > 12 {
        return None;
    }
    let mut winner = None;
    for id in ids {
        let v = detail(id)?;
        if v["id"].as_u64() != Some(id) {
            return None;
        }
        if !rows(&v, "platforms").any(|x| x.as_u64() == Some(target)) {
            continue;
        }
        let name = v["name"].as_str()?;
        if score(&needle, &normalized(name)) != best || winner.is_some() {
            return None;
        }
        let year = rows(&v, "release_dates")
            .filter(|r| r["platform"].as_u64() == Some(target))
            .filter_map(|r| r["y"].as_u64())
            .filter(|y| (1950..=2100).contains(y))
            .min()
            .map(|y| y as u32);
        winner = Some(Match {
            id,
            confidence: best,
            title: name.to_owned(),
            year,
            developer: names(
                rows(&v, "involved_companies")
                    .filter(|x| x["developer"] == true)
                    .map(|x| &x["company"]),
            ),
            genres: names(rows(&v, "genres")),
            modes: names(rows(&v, "game_modes")),
            summary: v["summary"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(4000)
                .collect(),
            cover: image(&v["cover"]),
            artwork: rows(&v, "artworks").find_map(image),
            screenshot: rows(&v, "screenshots").find_map(image),
        });
    }
    winner
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn portable_systems() {
        assert_eq!(platform("ARCADE"), platform("FBN"));
        assert_eq!(platform("PSX"), Some(7));
        assert_eq!(platform("unknown"), None);
        assert_eq!(bucket("A Bug's Life").unwrap(), "a");
        assert_eq!(bucket("Banjo-Kazooie").unwrap(), "ba");
        assert_eq!(bucket("X-Men").unwrap(), "x");
        assert_eq!(bucket("F-Zero X").unwrap(), "f");
        assert_ne!(normalized("Chrono Trigger+"), normalized("Chrono Trigger"));
        assert_eq!(
            normalized("Pokémon Stadium 2"),
            normalized("Pokemon Stadium 2")
        );
    }
    #[test]
    fn same_title_wrong_port_and_ambiguity() {
        let idx = json!({"1":{"name":"Demo II"},"2":{"name":"Demo 2"}});
        let row = |id, p| json!({"id":id,"name":"Demo II","platforms":[p],"release_dates":[{"platform":4,"y":1998},{"platform":7,"y":1997}]});
        let m = recognize("N64", "Demo 2", &idx, |id| {
            Some(row(id, if id == 1 { 4 } else { 7 }))
        })
        .unwrap();
        assert_eq!((m.id, m.year), (1, Some(1998)));
        assert!(recognize("N64", "Demo II", &idx, |id| Some(row(id, 4))).is_none());
        assert!(recognize("N64", "Demo II", &idx, |id| (id == 1).then(|| row(id, 4))).is_none());
        assert!(recognize("SNES", "Demo II", &idx, |id| Some(row(id, 4))).is_none());
    }
    #[test]
    fn conservative_title_distance() {
        assert_eq!(score("banjokazooie", "banjokazooe"), 93);
        assert_eq!(score("banjokazooie", "banjokazooie2"), 0);
        assert_eq!(score("banjokazooie", "banjokazooiee"), 93);
        assert_eq!(score("sonic", "soniq"), 0);
        assert_eq!(score("streetfighter2", "streetfighter3"), 0);
        assert_eq!(score("streetfighter2", "streetfighter2turbo"), 0);
    }
    #[test]
    fn rejects_external_image_paths() {
        for u in [
            "//other.invalid/ar.jpg",
            "//images.igdb.com/igdb/image/upload/t_thumb/../a.jpg",
        ] {
            assert!(image(&json!({"url":u})).is_none());
        }
    }
}

/// A nearest-neighbour model over 8x8 RGB thumbnails. Images are compared
/// within a single system. Blank inputs and ambiguous neighbours abstain.
#[derive(Default)]
pub struct CoverModel {
    examples: std::collections::BTreeMap<String, (String, String, Vec<u8>)>,
}

impl CoverModel {
    pub fn learn(&mut self, id: &str, platform: &str, title: &str, rgb: &[u8]) {
        self.examples.remove(id);
        if platform.is_empty() || title.trim().is_empty() || !usable(rgb) {
            return;
        }
        self.examples.insert(
            id.to_owned(),
            (platform.to_owned(), title.to_owned(), rgb.to_vec()),
        );
    }
    pub fn predict(&self, exclude: &str, platform: &str, rgb: &[u8]) -> Option<&str> {
        if !usable(rgb) {
            return None;
        }
        let mut nearest = None;
        let mut best = u32::MAX;
        let mut next = u32::MAX;
        for (id, (system, title, sample)) in &self.examples {
            if id == exclude || system != platform {
                continue;
            }
            let distance = rgb
                .iter()
                .zip(sample)
                .map(|(a, b)| u32::from(a.abs_diff(*b)))
                .sum::<u32>();
            if distance < best {
                if nearest != Some(title.as_str()) {
                    next = best;
                }
                nearest = Some(title.as_str());
                best = distance;
            } else if nearest != Some(title.as_str()) {
                next = next.min(distance);
            }
        }
        // Require mean channel error <= 6/255 and a clear separation.
        nearest.filter(|_| best <= 6 * 192 && next.saturating_sub(best) >= 4 * 192)
    }
}
fn usable(rgb: &[u8]) -> bool {
    rgb.len() == 192
        && rgb
            .chunks_exact(3)
            .any(|p| p.iter().zip(rgb).any(|(a, b)| a.abs_diff(*b) > 32))
}

#[test]
fn learns_corrections_and_rejects_conflicting_covers() {
    let mut model = CoverModel::default();
    let mut image = [0; 192];
    image[90..].fill(200);
    model.learn("one", "Arcade", "Original", &image);
    model.learn("one", "Arcade", "Corrected", &image);
    image[44] = 5;
    assert_eq!(model.predict("two", "Arcade", &image), Some("Corrected"));
    assert_eq!(model.predict("one", "Arcade", &image), None);
    assert_eq!(model.predict("two", "NES", &image), None);
    model.learn("other", "Arcade", "Different", &image);
    assert_eq!(model.predict("two", "Arcade", &image), None);
    model.learn("blank", "NES", "Ignore", &[0; 192]);
    assert_eq!(model.predict("two", "NES", &[0; 192]), None);
}
