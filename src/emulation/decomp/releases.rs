use super::*;
use serde::Deserialize;
use serde_json::Value;

const FEED: &str = "https://aruantec.github.io/AES_Rustified/projects.json";

#[derive(Deserialize)]
struct ProjectBuild {
    repo: String,
    name: String,
    console: String,
    kind: Kind,
    tag: String,
    date: String,
    assets: Vec<String>,
    #[serde(default)]
    added: String,
    #[serde(default)]
    profile: Option<catalog::SetupProfile>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    requirements: String,
    #[serde(default)]
    status: String,
}

pub(super) fn valid_part(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && s.len() <= 150
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn repo_ok(s: &str) -> bool {
    s.split_once('/')
        .is_some_and(|(a, b)| valid_part(a) && valid_part(b))
}

pub(super) fn binary(n: &str) -> bool {
    let n = n.to_lowercase();
    ![
        "source",
        "debug",
        "symbols",
        "-src",
        "_src",
        "-lsp-",
        "server",
        "config.exe",
    ]
    .iter()
    .any(|k| n.contains(k))
        && (is_archive(&n)
            || [
                ".exe",
                ".msi",
                ".dmg",
                ".appimage",
                ".deb",
                ".rpm",
                ".apk",
                ".pkg",
            ]
            .iter()
            .any(|ext| n.ends_with(ext)))
}

fn legacy_slug(repo: &str) -> Option<&'static str> {
    match repo.to_ascii_lowercase().as_str() {
        "awakenchan/lanternengine" => Some("bloodborne-lantern-engine"),
        "nsmbu-recomp/nsmbu-recomp" => Some("new-super-mario-bros-u"),
        "banjorecomp/banjorecomp" => Some("banjo-kazooie"),
        "aikatore/recvx-enhanced-port" => Some("resident-evil-code-veronica-x-aikatore"),
        _ => None,
    }
}

fn projects(rows: Vec<ProjectBuild>, known: &[Entry]) -> Vec<Entry> {
    let map: HashMap<_, _> = known.iter().map(|e| (e.repo.to_lowercase(), e)).collect();
    let mut seen = HashSet::new();
    let mut out = vec![];
    for p in rows {
        let key = p.repo.to_lowercase();
        if !repo_ok(&key)
            || p.tag.is_empty()
            || !p.assets.iter().any(|n| binary(n))
            || chrono::DateTime::parse_from_rfc3339(&p.date).is_err()
            || !seen.insert(key.clone())
        {
            continue;
        }
        let mut e = if let Some(old) = map.get(&key) {
            (*old).clone()
        } else {
            let Ok(entry) = serde_json::from_value::<Entry>(serde_json::json!({
                "slug":key.replace('/', "--"), "repo":p.repo, "name":p.name,
                "console":p.console, "kind":p.kind
            })) else {
                continue;
            };
            entry
        };
        if !valid_part(&e.slug) || e.takedown {
            continue;
        }
        e.profile = p.profile;
        if !p.description.is_empty() {
            e.description = p.description;
        }
        if !p.requirements.is_empty() {
            e.requirements = p.requirements;
        }
        if !p.status.is_empty() {
            e.status = p.status;
        }
        e.version = p.tag;
        e.pushed_at = p.date;
        e.added_at = p.added;
        e.builds = p.assets;
        out.push(e);
    }
    catalog::finalize(&mut out);
    for e in &mut out {
        if let Some(old) = legacy_slug(&e.repo)
            && install_dir(old).is_some_and(|p| installed_stamp(&p).is_some())
        {
            e.slug = old.into();
        }
    }
    out
}

pub(super) fn eligible(e: &Entry) -> bool {
    repo_ok(&e.repo)
        && valid_part(&e.slug)
        && !e.takedown
        && !e.version.trim().is_empty()
        && !matches!(
            e.slug.to_ascii_lowercase().as_str(),
            "covers" | "dl_tmp" | "catalog.json"
        )
        && chrono::DateTime::parse_from_rfc3339(&e.pushed_at).is_ok()
        && e.builds.iter().any(|n| binary(n))
}

pub(super) fn initial() -> catalog::Catalog {
    let old = catalog::load_cached();
    if let Some(c) = &old
        && c.source.starts_with("AES releases")
        && !c.entries.is_empty()
        && c.entries.iter().all(eligible)
    {
        return c.clone();
    }
    let entries = projects(
        serde_json::from_str(include_str!("seed.json")).unwrap(),
        old.as_ref().map_or(&[], |c| c.entries.as_slice()),
    );
    catalog::Catalog {
        fetched_at: 0,
        entries,
        source: "AES releases (bundled)".into(),
    }
}

fn json(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .with_config()
        .limit(12_000_000)
        .read_to_string()
        .map_err(|e| e.to_string())
}

pub(super) fn github(agent: &ureq::Agent, repo: &str) -> Result<Vec<Value>, String> {
    if !repo_ok(repo) {
        return Err("Invalid project repository".into());
    }
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=20");
    let mut rows: Vec<Value> =
        serde_json::from_str(&json(agent, &url)?).map_err(|e| e.to_string())?;
    rows.retain(|r| {
        r["assets"].as_array().is_some_and(|a| {
            a.iter()
                .any(|v| v["name"].as_str().is_some_and(binary) && v["state"] == "uploaded")
        })
    });
    rows.sort_by(|a, b| b["published_at"].as_str().cmp(&a["published_at"].as_str()));
    Ok(rows)
}

pub(super) fn refresh(old: catalog::Catalog) -> Result<catalog::Catalog, String> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(12)))
        .build()
        .new_agent();
    let feed = json(&agent, FEED)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let mut entries = feed
        .map(|rows| projects(rows, &old.entries))
        .unwrap_or_default();
    if entries.is_empty() {
        // Bounded fallback for installations without a published Pages index.
        let mut pool = catalog::fetch().map(|c| c.entries).unwrap_or_default();
        pool.sort_by(|a, b| b.pushed_at.cmp(&a.pushed_at));
        let mut seen = HashSet::new();
        let mut checked = 0;
        // Leave half the request budget for new discoveries on every run.
        let mut old_entries = old.entries;
        let len = old_entries.len();
        if len > 16 {
            old_entries.rotate_left(
                ((catalog::now_secs() / catalog::STALE_AFTER_SECS) as usize * 16) % len,
            );
        }
        let tail = old_entries.split_off(16.min(len));
        let reserved: HashSet<_> = tail.iter().map(|e| e.repo.to_lowercase()).collect();
        for mut e in old_entries.into_iter().chain(pool).filter(|e| {
            repo_ok(&e.repo)
                && !e.takedown
                && !matches!(e.kind, Kind::Tool | Kind::Mod)
                && !reserved.contains(&e.repo.to_lowercase())
                && seen.insert(e.repo.to_lowercase())
        }) {
            if checked < 32 {
                checked += 1;
                match github(&agent, &e.repo) {
                    Ok(rows) => {
                        let Some(r) = pick_release(&rows) else {
                            continue;
                        };
                        if e.builds.is_empty() {
                            e.added_at = chrono::Utc::now()
                                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                        }
                        e.version = r["tag_name"].as_str().unwrap_or_default().into();
                        e.pushed_at = r["published_at"].as_str().unwrap_or_default().into();
                        e.builds = r["assets"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter_map(|v| {
                                v["name"].as_str().filter(|n| binary(n)).map(String::from)
                            })
                            .collect();
                    }
                    Err(_) if checked == 1 => return Err("Offline • showing saved releases".into()),
                    Err(_) => {}
                }
                std::thread::sleep(std::time::Duration::from_millis(350));
            } else if e.builds.is_empty() {
                break;
            }
            if !e.builds.is_empty() && valid_part(&e.slug) {
                entries.push(e);
            }
        }
        entries.extend(tail);
        entries.sort_by_key(|e| e.name.to_lowercase());
    }
    if entries.is_empty() {
        return Err("No verified releases found".into());
    }
    let mut keys = HashSet::new();
    entries.retain(|e| eligible(e) && keys.insert(e.slug.to_lowercase()));
    if entries.is_empty() {
        return Err("No verified releases found".into());
    }
    let c = catalog::Catalog {
        source: "AES releases • Recompendium / GitHub".into(),
        fetched_at: catalog::now_secs(),
        entries,
    };
    catalog::persist(&c);
    Ok(c)
}

pub(super) fn availability(e: &Entry) -> Result<String, String> {
    if !eligible(e) {
        return Err("No verified release".into());
    }
    let assets: Vec<_> = e
        .builds
        .iter()
        .map(|n| serde_json::json!({"name": n, "browser_download_url": n}))
        .collect();
    let host = host_label();
    let Some(name) = pick_os_asset(&assets) else {
        let names = e.builds.join(" ").to_ascii_lowercase();
        let other = if names.contains("linux") && !names.contains("win") && !names.contains("mac") {
            "Linux packages only"
        } else if names.contains("arm64") && !names.contains("x64") && !names.contains("x86") {
            "ARM64 packages only"
        } else {
            "Check the project's release instructions"
        };
        if names.contains("setup") || names.contains("installer") {
            return Err("Manual installer available under Releases".into());
        }
        return Err(format!("No verified {host} build. {other}"));
    };
    if !is_archive(&name)
        && (name.to_lowercase().contains("launcher") || name.to_lowercase().contains("flatpak"))
    {
        return Err("Open Releases for launcher setup".into());
    }
    if !(is_archive(&name)
        || name
            .to_lowercase()
            .ends_with(if cfg!(windows) { ".exe" } else { ".appimage" }))
    {
        return Err("This package requires a manual installation".into());
    }
    Ok(name)
}

// The catalog already identifies the release. GitHub serves its public
// asset list separately from the REST API, including each uploaded file's SHA-256.
fn segment(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn asset_hash(html: &str, path: &str) -> Result<Option<String>, String> {
    let (_, block) = html
        .split_once(&format!("href=\"{path}\""))
        .ok_or("Asset missing from release")?;
    let block = block
        .split("</li>")
        .next()
        .unwrap_or_default()
        .split("href=")
        .next()
        .unwrap_or_default();
    let Some((_, tail)) = block.split_once("sha256:") else {
        return Ok(None);
    };
    let digest = tail
        .get(..64)
        .filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("Invalid release checksum")?;
    Ok(Some(format!("sha256:{}", digest.to_ascii_lowercase())))
}

pub(super) fn pinned(agent: &ureq::Agent, e: &Entry) -> Result<Value, String> {
    let name = availability(e)?;
    let tag = segment(&e.version);
    if matches!(tag.as_str(), "." | "..") || name.contains(['/', '\\', ':']) {
        return Err("Invalid release path".into());
    }
    let page = format!(
        "https://github.com/{}/releases/expanded_assets/{tag}",
        e.repo
    );
    let html = json(agent, &page)?;
    let path = format!("/{}/releases/download/{tag}/{}", e.repo, segment(&name));
    let sha = asset_hash(&html, &path)?;
    Ok(serde_json::json!({
        "tag_name":e.version, "published_at":e.pushed_at,
        "assets":[{"name":name, "browser_download_url":format!("https://github.com{path}"),
            "digest":sha}]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checksum_belongs_to_selected_package() {
        let html = format!(
            r#"<li><a href="/a">A</a></li><li><a href="/b">B</a>sha256:{}</li>"#,
            "a".repeat(64)
        );
        assert_eq!(asset_hash(&html, "/a"), Ok(None));
        assert_eq!(
            asset_hash(&html, "/b"),
            Ok(Some(format!("sha256:{}", "a".repeat(64))))
        );
        assert!(asset_hash(&html, "/missing").is_err());
        assert_eq!(segment("v1+test/2"), "v1%2Btest%2F2");
    }
}

pub(super) fn host_label() -> String {
    format!(
        "{} {}",
        if cfg!(windows) {
            "Windows"
        } else if cfg!(target_os = "macos") {
            "macOS"
        } else {
            "Linux"
        },
        if cfg!(target_arch = "x86_64") {
            "x64"
        } else {
            std::env::consts::ARCH
        }
    )
}
