//! YouTube adapters for the music library and the seekable HTTP player.
//! Blocking entry points run on AES workers, never on the UI thread.
use innertube_rs::{
    core::{
        player::Player,
        session::{Session, SessionOptions},
    },
    endpoints::{
        player::{fetch_player_response_with_options, resolve_stream_url_full},
        playlist,
    },
    models::{
        format::StreamingFormat,
        video::{GetVideoInfoOptions, PlayerResponse},
    },
};
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

fn run<T>(future: impl Future<Output = T>) -> Option<T> {
    static RT: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    let rt = RT
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("aes-youtube")
                .enable_all()
                .build()
                .ok()
        })
        .as_ref()?;
    rt.block_on(async { tokio::time::timeout(Duration::from_secs(8), future).await.ok() })
}

// A visitor can be issued valid MP4 headers but no seekable audio for
// every video. Share healthy sessions, never pin a rejected one for the
// lifetime of the app. Only initialization is serialized on AES workers.
struct Visitors<T>(Mutex<Option<Arc<T>>>);

impl<T> Visitors<T> {
    fn get(&self, create: impl FnOnce() -> Option<T>) -> Option<Arc<T>> {
        let mut current = self.0.lock().ok()?;
        if let Some(yt) = current.as_ref() {
            return Some(yt.clone());
        }
        let yt = Arc::new(create()?);
        *current = Some(yt.clone());
        Some(yt)
    }

    fn retire(&self, failed: &Arc<T>) {
        if let Ok(mut current) = self.0.lock() {
            // A late prefetch must not evict a newer playback session.
            if current.as_ref().is_some_and(|yt| Arc::ptr_eq(yt, failed)) {
                *current = None;
            }
        }
    }
}

static VISITORS: Visitors<Session> = Visitors(Mutex::new(None));

fn client() -> Option<Arc<Session>> {
    VISITORS.get(|| {
        run(Session::create(SessionOptions {
            cookie: Some(String::new()), // Never read a local .env.
            retrieve_innertube_config: Some(false),
            fail_fast: Some(true), // Do not cache synthetic visitor data on network failure.
            ..Default::default()
        }))?
        .ok()
    })
}

/// Only ciphered links and the full web fallback need YouTube's player JS.
fn script(yt: &Session) -> Option<Arc<Player>> {
    static SCRIPT: tokio::sync::Mutex<Option<(Instant, Arc<Player>)>> = tokio::sync::Mutex::const_new(None);
    run(async {
        let mut cached = SCRIPT.lock().await;
        if let Some((created, player)) = &*cached {
            if created.elapsed() < Duration::from_secs(3600) {
                return Some(player.clone());
            }
        }
        let player = Arc::new(Player::create(&yt.http_client, None).await.ok()?);
        *cached = Some((Instant::now(), player.clone()));
        Some(player)
    })?
}

fn player(yt: &Session, id: &str, profile: Option<&str>) -> Option<PlayerResponse> {
    let opts = profile.map(|name| GetVideoInfoOptions {
        client: Some(name.to_string()),
        ..Default::default()
    });
    let ts = if profile.is_none() {
        Some(script(yt)?.decipherer.signature_timestamp)
    } else {
        None
    };
    let info = run(fetch_player_response_with_options(yt, id, ts, opts.as_ref()))?.ok()?;
    if info.video_details.as_ref().is_some_and(|v| v.video_id != id) {
        return None;
    }
    Some(info)
}

// Symphonia can decode AAC-LC. Opus and HE-AAC streams can resolve and
// serve bytes successfully but fail as soon as the player opens them.
fn candidates(info: &PlayerResponse) -> Vec<&StreamingFormat> {
    let Some(data) = &info.streaming_data else {
        return Vec::new();
    };
    let mut formats: Vec<_> = data
        .adaptive_formats
        .iter()
        .chain(&data.formats)
        .filter(|f| {
            (f.mime_type.starts_with("audio/mp4") || f.mime_type.starts_with("video/mp4"))
                && f.mime_type
                    .split(['"', ',', ' '])
                    .any(|codec| codec == "mp4a.40.2")
                && f.drm_families.is_none()
                && f.drm_track_type.is_none()
                && f.is_type_otf != Some(true)
                && (f.url.is_some() || f.signature_cipher.is_some() || f.cipher.is_some())
        })
        .collect();
    formats.sort_by_key(|f| {
        (
            !f.mime_type.starts_with("audio/"),
            f.audio_track.as_ref().is_some_and(|t| !t.audio_is_default),
            f.is_drc == Some(true),
            std::cmp::Reverse(f.bitrate),
        )
    });
    formats
}

fn direct_url(f: &StreamingFormat) -> Option<&str> {
    let url = f.url.as_deref()?;
    (f.signature_cipher.is_none()
        && f.cipher.is_none()
        && !url.split(['?', '&']).any(|s| s.starts_with("n=")))
    .then_some(url)
}

enum Lookup {
    Play(String),
    HeaderOnly,
    Unavailable,
}

// Retry only the specific partial-stream failure. An unavailable video
// should not reset the shared session or start repeated requests.
fn recover(mut lookup: impl FnMut(bool) -> Lookup) -> Option<String> {
    for attempt in 0..=2 {
        match lookup(attempt == 2) {
            Lookup::Play(url) => return Some(url),
            Lookup::Unavailable => return None,
            Lookup::HeaderOnly => {}
        }
    }
    None
}

pub fn audio_stream(id: &str) -> Option<String> {
    recover(|last| {
        let Some(yt) = client() else {
            crate::boot_mark("youtube: visitor initialization failed");
            return Lookup::Unavailable;
        };
        let result = lookup(&yt, id, last);
        if matches!(result, Lookup::HeaderOnly) {
            VISITORS.retire(&yt);
            crate::boot_mark("youtube: discarded visitor after failed MP4 tail read");
        }
        result
    })
}

fn lookup(yt: &Session, id: &str, last: bool) -> Lookup {
    use crate::audio::{StreamProbe, probe_status};
    const PROFILES: [Option<&str>; 4] = [Some("VISIONOS"), Some("ANDROID_VR"), Some("IOS"), None];
    static LEAD: AtomicUsize = AtomicUsize::new(0);
    let first = LEAD.load(Ordering::Relaxed);
    let mut partial = false;
    let mut muxed = Vec::new();
    let mut tried = HashSet::new();
    // Try direct audio first, then the library's full web client chain.
    // A client may supply a valid-looking URL the CDN declines to serve.
    for offset in 0..PROFILES.len() {
        let index = (first + offset) % PROFILES.len();
        let profile = PROFILES[index];
        let Some(info) = player(yt, id, profile) else {
            continue;
        };
        let attempts = if offset == 0 { 2 } else { 1 };
        let mut nsigs = Default::default();
        for f in candidates(&info) {
            let url = if let Some(url) = direct_url(f) {
                url.to_owned()
            } else {
                let Some(js) = script(yt) else { break };
                let Ok(url) =
                    resolve_stream_url_full(f, &js.decipherer, yt.po_token.as_deref(), Some(&mut nsigs))
                else {
                    continue;
                };
                url
            };
            if !tried.insert(url.clone()) {
                continue;
            }
            if f.mime_type.starts_with("video/") {
                muxed.push(url);
                continue;
            }
            match probe_status(&url, attempts) {
                StreamProbe::Ready => {
                    LEAD.store(index, Ordering::Relaxed);
                    return Lookup::Play(url);
                }
                // Retry the fast path first. On the last session exhaust
                // alternate clients and muxed AAC before giving up.
                StreamProbe::HeaderOnly if !last => return Lookup::HeaderOnly,
                StreamProbe::HeaderOnly => partial = true,
                StreamProbe::Failed => {}
            }
        }
    }
    for url in muxed {
        match probe_status(&url, 1) {
            StreamProbe::Ready => return Lookup::Play(url),
            StreamProbe::HeaderOnly => partial = true,
            StreamProbe::Failed => {}
        }
    }
    if partial {
        Lookup::HeaderOnly
    } else {
        Lookup::Unavailable
    }
}

fn details(yt: &Session, id: &str) -> Option<OnlineMeta> {
    let v = player(yt, id, Some("VISIONOS"))?.video_details?;
    Some(OnlineMeta {
        title: v.title,
        author: v.author,
        thumb: v
            .thumbnail
            .and_then(|c| c.thumbnails.into_iter().max_by_key(|t| t.width))
            .map(|t| t.url),
        duration: v
            .length_seconds
            .parse::<u64>()
            .ok()
            .filter(|&s| s > 0)
            .map(|s| s as f64),
    })
}

/// Keep original item keys even when a video is missing or unavailable.
pub fn durations(urls: &[String]) -> Vec<(String, f64)> {
    let mut results = Vec::new();
    let mut durations = std::collections::HashMap::new();
    for url in urls {
        let Some(id) = extract_video_id(url) else { continue };
        let d = durations
            .entry(id.clone())
            .or_insert_with(|| details(client()?.as_ref(), &id)?.duration);
        if let Some(seconds) = *d {
            results.push((url.clone(), seconds));
        }
    }
    results
}

fn jstr(v: &serde_json::Value, key: &str) -> Option<String> {
    v.get(key)?.as_str().map(String::from)
}

fn is_id_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'-' || c == b'_'
}

/// `ExtractVideoId` — the 11-char video id from watch/share/embed/
/// v/shorts URLs or `v=` query params, or the bare id itself.
pub fn extract_video_id(url: &str) -> Option<String> {
    const PREFIXES: [&str; 5] = [
        "youtube.com/watch?v=",
        "youtu.be/",
        "youtube.com/embed/",
        "youtube.com/v/",
        "youtube.com/shorts/",
    ];
    let lower = url.to_ascii_lowercase();
    for p in PREFIXES {
        if let Some(i) = lower.find(p) {
            let rest = &url[i + p.len()..];
            let id: String = rest
                .bytes()
                .take(11)
                .take_while(|&c| is_id_char(c))
                .map(char::from)
                .collect();
            if id.len() == 11 {
                return Some(id);
            }
        }
    }
    // [?&]v=<id>
    for marker in ["?v=", "&v="] {
        if let Some(i) = lower.find(marker) {
            let rest = &url[i + marker.len()..];
            let id: String = rest
                .bytes()
                .take(11)
                .take_while(|&c| is_id_char(c))
                .map(char::from)
                .collect();
            if id.len() == 11 {
                return Some(id);
            }
        }
    }
    if url.len() == 11 && url.bytes().all(is_id_char) {
        return Some(url.to_string());
    }
    None
}

/// `GetCleanVideoLink` — canonical watch URL, or the input unchanged.
pub fn clean_video_link(url: &str) -> String {
    match extract_video_id(url) {
        Some(id) => format!("https://www.youtube.com/watch?v={id}"),
        None => url.to_string(),
    }
}

/// `TryLoadYouTubeThumbnailFastAsync` candidate order.
pub fn thumbnail_candidates(video_id: &str) -> Vec<String> {
    [
        format!("https://img.youtube.com/vi/{video_id}/maxresdefault.jpg"),
        format!("https://img.youtube.com/vi/{video_id}/hqdefault.jpg"),
        format!("https://img.youtube.com/vi/{video_id}/mqdefault.jpg"),
    ]
    .into()
}

/// Thin fetch used by cover decode and the metadata scrapes.
pub fn fetch_bytes(url: &str, timeout_secs: u64) -> Option<Vec<u8>> {
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(timeout_secs)))
            .build(),
    );
    let mut resp = agent
        .get(url)
        .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
        .call()
        .ok()?;
    resp.body_mut().read_to_vec().ok()
}

fn fetch_text(url: &str, timeout_secs: u64) -> Option<String> {
    String::from_utf8(fetch_bytes(url, timeout_secs)?).ok()
}

pub struct OnlineMeta {
    pub title: String,
    pub author: String,
    pub thumb: Option<String>,
    /// Stream length when the resolver knows it.
    pub duration: Option<f64>,
}

pub fn online_metadata(url: &str) -> Option<OnlineMeta> {
    if let Some(id) = extract_video_id(url) {
        let api = format!(
            "https://www.youtube.com/oembed?url=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3D{id}&format=json"
        );
        if let Some(text) = fetch_text(&api, 15) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                let title = jstr(&v, "title").unwrap_or_default();
                if !title.is_empty() {
                    return Some(OnlineMeta {
                        title,
                        author: jstr(&v, "author_name").unwrap_or_default(),
                        thumb: jstr(&v, "thumbnail_url"),
                        duration: None,
                    });
                }
            }
        }

        if let Some(meta) = client().and_then(|yt| details(&yt, &id)) {
            return Some(meta);
        }
    }
    // Generic og:/twitter meta scrape (Lacrima's last-resort branch).
    let html = fetch_text(url, 15)?;
    let title = meta_content(&html, "og:title")
        .or_else(|| meta_content(&html, "twitter:title"))
        .or_else(|| meta_content(&html, "title"))
        .or_else(|| {
            let s = html.find("<title>")? + "<title>".len();
            let e = html[s..].find("</title>")? + s;
            let t = html[s..e].trim().to_string();
            // "<name> - YouTube" style suffix
            let t = t.strip_suffix("- YouTube").map(str::trim).unwrap_or(&t);
            (!t.is_empty()).then(|| t.to_string())
        })?;
    Some(OnlineMeta {
        title: html_unescape(title.trim()),
        author: html_unescape(
            meta_content(&html, "og:site_name")
                .or_else(|| meta_content(&html, "author"))
                .or_else(|| meta_content(&html, "twitter:creator"))
                .unwrap_or_default()
                .trim(),
        ),
        thumb: meta_content(&html, "og:image").or_else(|| meta_content(&html, "twitter:image")),
        duration: None,
    })
}

/// `<meta property|name="key" content="value">` — attribute order is
/// not guaranteed, so scan meta tags rather than regex a fixed form.
fn meta_content(html: &str, key: &str) -> Option<String> {
    let mut pos = 0;
    while let Some(i) = html[pos..].find("<meta") {
        let start = pos + i;
        let end = html[start..].find('>').map(|e| start + e)?;
        let tag = &html[start..=end];
        if (tag.contains(&format!("property=\"{key}\"")) || tag.contains(&format!("name=\"{key}\"")))
            && !tag.contains("content=\"\"")
        {
            if let Some(c) = tag.find("content=\"") {
                let v = &tag[c + 9..];
                if let Some(e) = v.find('"') {
                    let out = v[..e].to_string();
                    if !out.is_empty() {
                        return Some(out);
                    }
                }
            }
        }
        pos = end + 1;
    }
    None
}

fn html_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

/// Accept channel roots and their video tabs, keeping watch/playlist links
/// on their normal paths. Only send YouTube addresses to the resolver.
pub fn channel_url(input: &str) -> Option<String> {
    let input = input.trim().split(['?', '#']).next()?.trim_end_matches('/');
    let path = if input.starts_with('@') {
        input
    } else {
        let address = input.strip_prefix("https://").or_else(|| input.strip_prefix("http://")).unwrap_or(input);
        let (host, path) = address.split_once('/')?;
        if !matches!(host.to_ascii_lowercase().as_str(), "www.youtube.com" | "youtube.com" | "m.youtube.com" | "music.youtube.com") {
            return None;
        }
        path
    };
    let mut parts = path.split('/');
    let first = parts.next()?;
    let root = match first {
        "channel" | "user" | "c" => {
            let name = parts.next()?;
            if name.is_empty() { return None; }
            format!("{first}/{name}")
        }
        handle if handle.starts_with('@') && handle.len() > 1 => handle.to_owned(),
        _ => return None,
    };
    if !matches!(parts.next(), None | Some("videos" | "featured" | "shorts" | "streams" | "playlists"))
        || parts.next().is_some() || root.contains([' ', '\\']) {
        return None;
    }
    Some(format!("https://www.youtube.com/{root}"))
}

// Only use a playlist ID from a YouTube link. A shared watch link often
// includes both v= and list= and should follow the list in an Album Feed.
pub(crate) fn feed_playlist_id(input: &str) -> Option<String> {
    let url = input.trim().split('#').next()?;
    let address = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(url);
    let (host, rest) = address.split_once('/')?;
    let path = rest.split('?').next()?.trim_end_matches('/');
    match host.to_ascii_lowercase().as_str() {
        "www.youtube.com" | "youtube.com" | "music.youtube.com" | "m.youtube.com"
            if matches!(path, "playlist" | "watch") || path.starts_with("shorts/") => {}
        "youtu.be" if path.len() == 11 && path.bytes().all(is_id_char) => {}
        _ => return None,
    }
    let id = query_param(url, "list")?;
    (!id.is_empty() && id.len() <= 128 && id.bytes().all(is_id_char)).then_some(id)
}

use innertube_rs::models::playlist::PlaylistVideoItem;

pub const CHANNEL_BATCH: usize = 50;

#[derive(Default)]
pub struct Uploads {
    pub id: String,
    pub name: String,
    videos: std::collections::VecDeque<PlaylistVideoItem>,
    token: Option<String>,
    pages: HashSet<String>,
    seen: HashSet<String>,
}

impl Uploads {
    pub fn open_feed(url: &str) -> Result<Self, String> {
        let Some(list) = feed_playlist_id(url) else {
            return Self::open_channel(channel_url(url).ok_or("Enter a playlist link, channel link or @handle")?);
        };
        let yt = client().ok_or("Could not connect to the video service")?;
        let first = run(playlist::get_playlist(&yt, &list)).and_then(Result::ok)
            .ok_or("Could not load this playlist. Check that it is accessible without signing in.")?;
        let mut feed = Self {
            id: format!("playlist:{list}"),
            name: first.title,
            videos: first.videos.into(),
            token: first.continuation_token,
            ..Default::default()
        };
        feed.filter();
        Ok(feed)
    }

    pub fn open(url: &str) -> Result<Self, String> {
        Self::open_channel(channel_url(url).ok_or("Enter a channel link")?)
    }

    fn open_channel(url: String) -> Result<Self, String> {
        let yt = client().ok_or("Could not connect to the video service")?;
        let id = if let Some((_, id)) = url.split_once("/channel/") {
            id.to_owned()
        } else {
            run(innertube_rs::endpoints::navigation::resolve_url(&yt, &url))
                .and_then(Result::ok).and_then(|endpoint| endpoint.browse)
                .ok_or("Could not find that channel")?.browse_id
        };
        if !id.starts_with("UC") || id.len() != 24 || !id.bytes().all(is_id_char) {
            return Err("Invalid channel ID".into());
        }
        // The channel's public uploads playlist includes videos beyond
        // the first grid of cards and supplies the track labels directly.
        let list = format!("UU{}", &id[2..]);
        let first = run(playlist::get_playlist(&yt, &list)).and_then(Result::ok)
            .ok_or("Could not load the channel's uploads")?;
        let name = first.author.filter(|s| !s.trim().is_empty())
            .or_else(|| first.videos.first().map(|v| v.author.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_else(|| url.rsplit('/').next().unwrap().to_string());
        let mut feed = Self {
            id, name, videos: first.videos.into(), token: first.continuation_token, ..Default::default()
        };
        feed.filter();
        Ok(feed)
    }

    pub fn exclude(&mut self, urls: &[String]) {
        let ids: HashSet<_> = urls.iter().filter_map(|u| extract_video_id(u)).collect();
        self.videos.retain(|v| !ids.contains(&v.id));
        self.seen.extend(ids);
    }

    fn filter(&mut self) {
        self.videos.retain(|v| v.id.len() == 11 && v.id.bytes().all(is_id_char)
            && v.is_playable && self.seen.insert(v.id.clone()));
    }

    pub fn more(&self) -> bool {
        !self.videos.is_empty() || self.token.is_some()
    }

    pub fn next_label(&self) -> String {
        if self.token.is_none() && self.videos.len() <= CHANNEL_BATCH {
            let n = self.videos.len();
            format!("Add the remaining {n} video{}?", if n == 1 { "" } else { "s" })
        } else if self.videos.len() >= CHANNEL_BATCH {
            format!("Add the next {CHANNEL_BATCH} videos?")
        } else {
            format!("Add up to {CHANNEL_BATCH} more videos?")
        }
    }

    /// Keep a page's unused entries in memory until the user accepts.
    pub fn next_batch(&mut self) -> Result<Vec<PlaylistVideoItem>, String> {
        self.take_with(|token| {
            let yt = client().ok_or("Could not reconnect to the video service")?;
            let page = run(playlist::get_playlist_continuation(&yt, token))
                .and_then(Result::ok).ok_or("Could not load the next page of videos. Try again later.")?;
            Ok((page.videos, page.continuation_token))
        })
    }

    fn take_with(&mut self, mut fetch: impl FnMut(&str) -> Result<(Vec<PlaylistVideoItem>, Option<String>), String>)
        -> Result<Vec<PlaylistVideoItem>, String>
    {
        let mut batch = Vec::new();
        loop {
            let n = self.videos.len().min(CHANNEL_BATCH - batch.len());
            batch.extend(self.videos.drain(..n));
            if batch.len() == CHANNEL_BATCH { break; }
            let Some(token) = self.token.take() else { break };
            if !self.pages.insert(token.clone()) {
                return Err("The feed returned a duplicate page. Try again later.".into());
            }
            let (page, next) = fetch(&token)?;
            self.videos = page.into();
            self.token = next;
            self.filter();
        }
        Ok(batch)
    }
}

// Only definitive item-level answers qualify for automatic removal.
// Login, age/region checks, upcoming streams, generic errors and failed
// requests are inconclusive. Never request media to verify availability.
fn removal_status(status: &str, reason: &str) -> bool {
    let reason = reason.to_ascii_lowercase();
    matches!(status, "ERROR" | "UNPLAYABLE" | "LOGIN_REQUIRED")
        && (reason.contains("video has been removed") || reason.contains("video was removed")
            || reason.contains("video has been deleted") || reason.contains("video is private")
            || reason.contains("private video") || reason.contains("video is no longer available")
            || reason.contains("account associated with this video has been terminated"))
}

/// Only the publication metadata is needed for a user-ordered playlist.
pub(crate) fn published_at(id: &str) -> Option<i64> {
    let yt = client()?;
    let info = player(&yt, id, Some("IOS"))?;
    let date = info.publish_date().or_else(|| info.upload_date())?;
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(date) {
        return Some(t.timestamp());
    }
    Some(chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?
        .and_hms_opt(0, 0, 0)?.and_utc().timestamp())
}

pub(crate) fn confirmed_removed(id: &str) -> bool {
    let Some(yt) = client() else { return false };
    let Some(info) = player(&yt, id, Some("IOS")) else { return false };
    let status = info.playability_status;
    removal_status(&status.status, status.reason.as_deref().unwrap_or(""))
}

pub fn cache_video(v: PlaylistVideoItem) -> String {
    let url = clean_video_link(&v.id);
    // Reuse the browse results instead of fetching every song again.
    // Existing entries can contain edits made in the tag editor.
    if !v.title.is_empty() && !v.author.is_empty() && crate::meta_cache::load(&url).is_none() {
        crate::meta_cache::save(
            &url,
            &crate::meta_cache::CachedMeta {
                title: v.title,
                artist: v.author,
                thumb: v.thumbnail,
                duration: v.duration_ms.filter(|&ms| ms > 0).map(|ms| ms as f64 / 1000.0),
                ..Default::default()
            },
        );
    }
    url
}


fn playlist_items(yt: &Session, list: &str) -> Option<Vec<String>> {
    let first = run(playlist::get_playlist(yt, list))?.ok()?;
    let mut items = first.videos;
    let mut token = first.continuation_token;
    let mut pages = HashSet::new();
    while let Some(t) = token {
        if !pages.insert(t.clone()) {
            break;
        }
        let Some(Ok(page)) = run(playlist::get_playlist_continuation(yt, &t)) else {
            break;
        };
        items.extend(page.videos);
        token = page.continuation_token;
    }
    let mut seen = HashSet::new();
    let urls: Vec<_> = items
        .into_iter()
        .filter(|v| v.id.len() == 11 && v.id.bytes().all(is_id_char) && seen.insert(v.id.clone()))
        .map(cache_video)
        .collect();
    (!urls.is_empty()).then_some(urls)
}

pub fn playlist_video_urls(playlist_url: &str) -> Vec<String> {
    let target_list = query_param(playlist_url, "list");
    // Radio mixes are generated by the watch page rather than playlist browse.
    if let Some(id) = target_list.as_deref().filter(|s| !s.starts_with("RD")) {
        if let Some(urls) = client().and_then(|yt| playlist_items(&yt, id)) {
            return urls;
        }
    }
    let Some(html) = fetch_text(playlist_url, 20) else {
        return Vec::new();
    };

    let mut seen: std::collections::HashSet<String> = Default::default();
    let mut urls = Vec::new();

    // Pass 1: `"videoId":"X","playlistId":"P"` pairs, filtered to the
    // URL's own `list=` param when present (kills recommendations).
    let mut pos = 0;
    while let Some(i) = html[pos..].find("\"videoId\"") {
        let vi = pos + i;
        if let Some((vid, after)) = quoted_value(&html[vi + 9..]) {
            let rest = html[vi + 9 + after..].trim_start();
            if let Some(rest) = rest.strip_prefix(',') {
                if let Some(rest) = rest.trim_start().strip_prefix("\"playlistId\"") {
                    if let Some((pid, _)) = quoted_value(rest) {
                        let ok = match &target_list {
                            Some(t) => pid == *t,
                            None => true,
                        };
                        if ok && seen.insert(vid.clone()) {
                            urls.push(format!("https://www.youtube.com/watch?v={vid}"));
                        }
                    }
                }
            }
        }
        pos = vi + 9;
    }
    // Pass 2 fallback: playlist renderers containing a videoId.
    if urls.is_empty() {
        for marker in [
            "\"playlistVideoRenderer\"",
            "\"playlistPanelVideoRenderer\"",
            "\"playlistVideoListRenderer\"",
        ] {
            let mut p = 0;
            while let Some(i) = html[p..].find(marker) {
                let end = html.floor_char_boundary(p + i + marker.len() + 4096);
                if let Some(j) = html[p + i..end].find("\"videoId\"") {
                    let vi = p + i + j;
                    if let Some((vid, _)) = quoted_value(&html[vi + 9..]) {
                        if seen.insert(vid.clone()) {
                            urls.push(format!("https://www.youtube.com/watch?v={vid}"));
                        }
                    }
                }
                p += i + marker.len();
            }
        }
    }
    // Pass 3: bare videoIds whose local context looks playlist-ish.
    if urls.is_empty() {
        let mut p = 0;
        while let Some(i) = html[p..].find("\"videoId\":\"") {
            let vi = p + i + 11;
            if let Some(e) = html[vi..].find('"') {
                let vid = html[vi..vi + e].to_string();
                if seen.insert(vid.clone()) {
                    let lo = html.floor_char_boundary(vi.saturating_sub(200));
                    let hi = html.floor_char_boundary(vi + 400);
                    let ctx = &html[lo..hi];
                    let bad = ctx.contains("compactVideoRenderer")
                        || ctx.contains("reelWatchEndpoint")
                        || ctx.contains("shortsLockupViewModel");
                    let good = ctx.contains("playlistVideoRenderer")
                        || ctx.contains("playlistPanelVideoRenderer")
                        || ctx.contains("playlistId");
                    if good && !bad {
                        urls.push(format!("https://www.youtube.com/watch?v={vid}"));
                    }
                }
            }
            p = vi;
        }
    }
    urls
}

/// `:<ws>"value"` at the start of `s` — returns (value, byte offset
/// in `s` just past the closing quote).
fn quoted_value(s: &str) -> Option<(String, usize)> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    if b.get(i) != Some(&b':') {
        return None;
    }
    i += 1;
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    if b.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    let start = i;
    let end = s[start..].find('"')? + start;
    Some((s[start..end].to_string(), end + 1))
}

/// `?list=PL...` from a playlist URL.
fn query_param(url: &str, key: &str) -> Option<String> {
    let q = url.split('?').nth(1)?;
    for pair in q.split('&') {
        let mut kv = pair.splitn(2, '=');
        if kv.next() == Some(key) {
            return kv.next().map(|v| v.split('#').next().unwrap_or(v).to_string());
        }
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn uploads(count: usize) -> Uploads {
        let mut feed = Uploads {
            videos: (0..count).map(|i| PlaylistVideoItem {
                id: format!("{i:011}"), is_playable: true, title: String::new(), author: String::new(),
                author_id: None, duration: None, duration_ms: None, thumbnail: None,
                index: None, set_video_id: None,
            }).collect(),
            ..Default::default()
        };
        feed.filter();
        feed
    }

    #[test]
    fn only_explicit_removal_reasons_prune_feed_items() {
        assert!(super::removal_status("ERROR", "This video has been removed by the uploader"));
        assert!(super::removal_status("LOGIN_REQUIRED", "This video is private."));
        assert!(!super::removal_status("ERROR", "Video unavailable"));
        assert!(!super::removal_status("LOGIN_REQUIRED", "Sign in to confirm your age"));
        assert!(!super::removal_status("LIVE_STREAM_OFFLINE", "This live event will begin soon"));
    }

    #[test]
    fn only_channel_links_are_expanded_as_uploads() {
        let link = "https://www.youtube.com/@BOOMBAPEMPIRE-k3e";
        for input in [link, "@BOOMBAPEMPIRE-k3e", "m.youtube.com/@BOOMBAPEMPIRE-k3e/videos?view=0"] {
            assert_eq!(channel_url(input).as_deref(), Some(link));
        }
        for other in ["https://www.youtube.com/watch?v=xs-OGuFaDMI&list=RDxs-OGuFaDMI",
            "https://youtube.com/playlist?list=PL123", "https://other.example/@music",
            "https://youtube.com.example/@music", "https://youtube.com/@"] {
            assert_eq!(channel_url(other), None);
        }
    }

    #[test]
    fn album_feed_recognizes_playlist_shares_without_treating_track_ids_as_lists() {
        for url in [
            "https://www.youtube.com/playlist?list=PLabc-123_Z&si=test",
            "https://music.youtube.com/playlist?list=PLabc-123_Z",
            "https://m.youtube.com/watch?v=abcdefghijk&list=PLabc-123_Z&index=2",
            "https://youtu.be/abcdefghijk?list=PLabc-123_Z#time",
        ] {
            assert_eq!(feed_playlist_id(url).as_deref(), Some("PLabc-123_Z"));
        }
        for url in ["https://example.com/playlist?list=PLabc", "@music", "youtube.com/playlist?list=",
                    "youtube.com/watch?v=abcdefghijk", "youtube.com/playlist?list=PL/bad"] {
            assert_eq!(feed_playlist_id(url), None);
        }
    }

    #[test]
    fn channel_batches_wait_at_fifty_and_stop_at_end() {
        let mut feed = uploads(100);
        feed.token = Some("next".into());
        for start in [0, 50] {
            let batch = feed.take_with(|_| panic!("page fetched too early")).unwrap();
            assert_eq!(batch.len(), 50);
            assert_eq!(batch[0].id, format!("{start:011}"));
            assert!(feed.more());
        }
        let last = feed.take_with(|t| {
            assert_eq!(t, "next");
            let mut page = uploads(124);
            page.videos.back_mut().unwrap().is_playable = false;
            Ok((page.videos.into(), None))
        }).unwrap();
        assert_eq!(last.len(), 23);
        assert!(!feed.more());
        let mut exact = uploads(50);
        assert_eq!(exact.next_batch().unwrap().len(), 50);
        assert!(!exact.more());
        let mut resumed = uploads(101);
        resumed.exclude(&(0..50).map(|i| format!("https://youtu.be/{i:011}")).collect::<Vec<_>>());
        assert_eq!(resumed.next_batch().unwrap()[0].id, "00000000050");
        assert_eq!(resumed.next_label(), "Add the remaining 1 video?");
        assert_eq!(resumed.next_batch().unwrap().len(), 1);
        assert!(!resumed.more());
    }

    #[test]
    #[ignore = "live YouTube request, set AES_CHANNEL_URL"]
    fn public_channel_uploads() {
        let mut feed = Uploads::open(&std::env::var("AES_CHANNEL_URL").unwrap()).unwrap();
        let videos = feed.next_batch().unwrap();
        assert!((1..=CHANNEL_BATCH).contains(&videos.len()));
        eprintln!("{} {} videos, more = {}", feed.name, videos.len(), feed.more());
        if let Some(path) = std::env::var_os("AES_CHANNEL_APL") {
            let path = std::path::Path::new(&path);
            let count = videos.len();
            let items = videos.into_iter().map(|v| crate::apl::Item {
                url: clean_video_link(&v.id), title: Some(v.title), artist: Some(v.author),
                album: Some(feed.name.clone()), duration: v.duration_ms.unwrap_or_default() as f64 / 1000.,
                track: 0,
            }).collect();
            crate::apl::write(path, &feed.name, items).unwrap();
            assert_eq!(crate::apl::read(path).unwrap().items.len(), count);
        }
    }


    #[test]
    fn rejected_visitor_is_replaced_once_even_with_late_prefetch() {
        let pool = Visitors(Mutex::new(None));
        let prefetch = pool.get(|| Some(1)).unwrap();
        let result = recover(|_| {
            let session = pool.get(|| Some(2)).unwrap();
            if *session == 1 {
                pool.retire(&session);
                return Lookup::HeaderOnly;
            }
            Lookup::Play("seekable".into())
        });
        assert_eq!(result.as_deref(), Some("seekable"));
        pool.retire(&prefetch);
        assert_eq!(*pool.get(|| panic!("healthy visitor evicted")).unwrap(), 2);
    }

    #[test]
    fn partial_stream_retries_are_bounded_and_unavailable_tracks_do_not_retry() {
        let mut attempts = Vec::new();
        assert!(
            recover(|last| {
                attempts.push(last);
                Lookup::HeaderOnly
            })
            .is_none()
        );
        assert_eq!(attempts, [false, false, true]);
        let mut calls = 0;
        assert!(
            recover(|_| {
                calls += 1;
                Lookup::Unavailable
            })
            .is_none()
        );
        assert_eq!(calls, 1);
    }

    /// Regression: playlist/mix suffixes must strip to the canonical
    /// watch link — the link text is also the stream-cache key, so an
    /// uncleaned `&list=…&start_radio=1` item built its own poisoned
    /// cache instead of sharing the video's healthy one.
    #[test]
    fn clean_video_link_strips_playlist_params() {
        assert_eq!(
            clean_video_link(
                "https://www.youtube.com/watch?v=PiwDxH2HgIM&list=RDPiwDxH2HgIM&start_radio=1"
            ),
            "https://www.youtube.com/watch?v=PiwDxH2HgIM"
        );
        assert_eq!(
            clean_video_link("https://youtu.be/PiwDxH2HgIM?t=5"),
            "https://www.youtube.com/watch?v=PiwDxH2HgIM"
        );
        // Already-clean and non-YouTube urls are untouched.
        assert_eq!(
            clean_video_link("https://www.youtube.com/watch?v=PiwDxH2HgIM"),
            "https://www.youtube.com/watch?v=PiwDxH2HgIM"
        );
        assert_eq!(
            clean_video_link("https://example.com/radio.pls"),
            "https://example.com/radio.pls"
        );
    }

    #[test]
    fn prefer_audio_only_aac_over_muxed_and_unsupported_formats() {
        let response = serde_json::from_value(serde_json::json!({
            "playabilityStatus": {"status":"OK"},
            "streamingData": {
                "adaptiveFormats": [
                    {"itag": 251,"url":"opus","bitrate":180000,"mimeType":"audio/webm; codecs=\"opus\""},
                    {"itag": 139,"url":"heaac","bitrate":48000,"mimeType":"audio/mp4; codecs=\"mp4a.40.5\""},
                    {"itag": 140,"signatureCipher":"cipher","bitrate":128000,"mimeType":"audio/mp4; codecs=\"mp4a.40.2\""},
                    {"itag": 141,"bitrate":256000,"mimeType":"audio/mp4; codecs=\"mp4a.40.2\""}
                ],
                "formats": [
                    {"itag": 18,"url":"muxed","bitrate":900000,"mimeType":"video/mp4; codecs=\"avc1.42, mp4a.40.2\""}
                ]
            }
        })).unwrap();
        assert_eq!(
            candidates(&response).iter().map(|f| f.itag).collect::<Vec<_>>(),
            [140, 18]
        );
    }
}
