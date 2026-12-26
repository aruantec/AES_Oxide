//! Channel and playlist subscriptions belong to album keys. Fetch only metadata on the
//! worker and merge into the live library on the UI thread. Only a complete
//! scan may trigger availability checks for missing videos.
use crate::{carousel::Carousel, library, settings::{self, AlbumFeed}, youtube};
use eframe::egui;
use std::{collections::{BTreeMap, HashMap, HashSet}, sync::{Arc, mpsc, atomic::{AtomicBool, Ordering}}, time::{Duration, Instant}};

const INTERVAL: Duration = Duration::from_secs(3600);

#[derive(Default)]
pub(crate) struct Manager {
    next: HashMap<String, Instant>,
    jobs: HashMap<String, Job>,
    dates: HashMap<String, DateJob>,
}

struct Job {
    rx: mpsc::Receiver<(Result<Snapshot, String>, bool)>,
    early_added: usize,
    manual: bool,
}

struct DateJob {
    rx: mpsc::Receiver<BTreeMap<String, i64>>,
    stop: Arc<AtomicBool>,
}

impl Drop for DateJob {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

// The channel uploads list is chronological. Playlists are arranged by
// their owners, so look up publication dates once per ID off the UI thread.
// The album can be played as soon as the playlist pages finish loading.
fn dates(ctx: &egui::Context, feed: &AlbumFeed) -> Option<DateJob> {
    if !feed.channel.starts_with("playlist:") { return None; }
    let missing: Vec<_> = feed.ids.iter().filter(|id| !feed.published.contains_key(*id)).cloned().collect();
    if missing.is_empty() { return None; }
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let cancel = stop.clone();
    let ctx = ctx.clone();
    std::thread::Builder::new().name("aes-playlist-dates".into()).spawn(move || {
        let mut batch = BTreeMap::new();
        let mut failures = 0;
        for id in missing {
            if cancel.load(Ordering::Relaxed) { return; }
            if let Some(date) = youtube::published_at(&id) {
                failures = 0;
                batch.insert(id, date);
            } else {
                // A network outage should not block the next refresh for hours.
                failures += 1;
                if failures >= 8 { break; }
            }
            if batch.len() >= 50 {
                if tx.send(std::mem::take(&mut batch)).is_err() { return; }
                ctx.request_repaint();
            }
        }
        let _ = tx.send(batch);
        ctx.request_repaint();
    }).ok()?;
    Some(DateJob { rx, stop })
}

fn newest_first(feed: &mut AlbumFeed) {
    if feed.published.is_empty() { return; }
    // Stable for same-day uploads. Keep undated entries in their original
    // slots instead of guessing that an unavailable date means oldest.
    let mut dated: Vec<_> = feed.ids.iter().filter(|id| feed.published.contains_key(*id)).cloned().collect();
    dated.sort_by_key(|id| std::cmp::Reverse(feed.published[id]));
    let mut sorted = dated.into_iter();
    for id in &mut feed.ids {
        if feed.published.contains_key(id) {
            *id = sorted.next().unwrap();
        }
    }
}

struct Snapshot {
    feed: AlbumFeed,
    gone: HashSet<String>,
}

// Older saves contain a bare channel ID. Keep the stable source separate
// from the user-entered link, which can include a handle or tracking params.
fn refresh_link(feed: &AlbumFeed) -> String {
    if feed.channel.is_empty() {
        feed.link.clone()
    } else if let Some(list) = feed.channel.strip_prefix("playlist:") {
        format!("https://www.youtube.com/playlist?list={list}")
    } else {
        format!("https://www.youtube.com/channel/{}", feed.channel)
    }
}

fn read(link: String, old: Option<AlbumFeed>, preview: impl FnOnce(Snapshot)) -> Result<Snapshot, String> {
    let mut uploads = youtube::Uploads::open_feed(&link)?;
    let old = old.filter(|f| f.channel == uploads.id).unwrap_or_default();
    let previous = old.ids;
    let mut known: HashSet<_> = previous.iter().cloned().collect();
    let mut ids = Vec::new();
    let mut preview = Some(preview);
    while uploads.more() {
        for video in uploads.next_batch()? {
            if !known.remove(&video.id) {
                ids.push(video.id.clone());
                youtube::cache_video(video);
            } else {
                ids.push(video.id);
            }
        }
        // Show the first batch immediately, even when a later page times out.
        if uploads.more() && let Some(send) = preview.take() {
            let mut first = ids.clone();
            first.extend(previous.iter().filter(|id| known.contains(*id)).cloned());
            send(Snapshot {
                feed: AlbumFeed {
                    link: link.clone(), channel: uploads.id.clone(), ids: first,
                    published: old.published.clone(),
                },
                gone: HashSet::new(),
            });
        }
    }
    // A missing entry alone is not evidence that the video is gone.
    // Preserve unlisted items and retry inconclusive checks on a later pass.
    let mut gone = HashSet::new();
    for id in previous {
        if !known.remove(&id) { continue; }
        if youtube::confirmed_removed(&id) { gone.insert(id); }
        else { ids.push(id); }
    }
    let mut published = old.published;
    published.retain(|id, _| !gone.contains(id));
    Ok(Snapshot { feed: AlbumFeed { link, channel: uploads.id, ids, published }, gone })
}

struct Change {
    added: Vec<String>,
    removed: Vec<String>,
    changed: bool,
}

fn merge(lib: &mut settings::Library, key: &str, mut update: Snapshot) -> Change {
    let mut seen = HashSet::new();
    update.feed.ids.retain(|id| seen.insert(id.clone()));
    newest_first(&mut update.feed);
    let urls = lib.url_items.entry(key.to_owned()).or_default();
    let mut remaining = HashMap::new();
    for url in urls.iter() {
        if let Some(id) = youtube::extract_video_id(url) {
            remaining.entry(id).or_insert(url);
        }
    }
    let mut added = Vec::new();
    let mut ordered = Vec::new();
    for id in &update.feed.ids {
        if let Some(url) = remaining.remove(id) {
            ordered.push(url.clone());
        } else {
            let url = youtube::clean_video_link(id);
            added.push(url.clone());
            ordered.push(url);
        }
    }
    let feed_urls: HashSet<_> = ordered.iter().cloned().collect();
    let mut removed = Vec::new();
    for url in urls.iter() {
        if feed_urls.contains(url) { continue; }
        if youtube::extract_video_id(url).is_some_and(|id| update.gone.contains(&id)) {
            removed.push(url.clone());
        } else {
            ordered.push(url.clone());
        }
    }
    let order = lib.item_order.entry(key.to_owned()).or_default();
    let mut paths = ordered[..update.feed.ids.len()].to_vec();
    paths.extend(order.iter().filter(|p| !feed_urls.contains(*p) && !removed.contains(*p)).cloned());
    let changed = *order != paths || *urls != ordered || lib.album_feeds.get(key) != Some(&update.feed);
    *order = paths;
    *urls = ordered;
    lib.album_feeds.insert(key.to_owned(), update.feed);
    Change { added, removed, changed }
}

impl Manager {
    pub fn syncing(&self) -> impl Iterator<Item = String> + '_ {
        self.jobs.keys().cloned()
    }

    pub fn disconnect(&mut self, key: &str) {
        self.dates.remove(key);
        self.jobs.remove(key);
        self.next.remove(key);
    }

    pub fn start(&mut self, ctx: &egui::Context, lib: &settings::Library, key: String, link: String, manual: bool) {
        self.dates.remove(&key);
        let old = lib.album_feeds.get(&key).cloned();
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let _ = std::thread::Builder::new().name("aes-album-feed".into()).spawn(move || {
            let result = read(link, old, |snapshot| {
                if manual {
                    let _ = tx.send((Ok(snapshot), false));
                    ctx.request_repaint();
                }
            });
            let _ = tx.send((result, true));
            ctx.request_repaint();
        });
        self.jobs.insert(key, Job { rx, manual, early_added: 0 });
    }

    pub fn poll(&mut self, ctx: &egui::Context, settings: &mut settings::Settings,
                albums: &mut [library::Album], carousel: &mut Carousel,
                pending: &mut Vec<crate::InfoReceiver>) -> Option<String> {
        let lib = &mut settings.library;
        if self.jobs.is_empty() && self.dates.is_empty() && lib.album_feeds.is_empty() { return None; }
        if !self.dates.is_empty() {
            ctx.request_repaint_after(Duration::from_secs(2));
            let mut dirty = false;
            self.dates.retain(|key, job| {
                let Some(feed) = lib.album_feeds.get(key) else { return false };
                let mut updates = BTreeMap::new();
                let open = loop {
                    match job.rx.try_recv() {
                        Ok(batch) => updates.extend(batch),
                        Err(mpsc::TryRecvError::Disconnected) => break false,
                        Err(mpsc::TryRecvError::Empty) => break true,
                    }
                };
                if !updates.is_empty() {
                    let mut feed = feed.clone();
                    feed.published.extend(updates);
                    let change = merge(lib, key, Snapshot { feed, gone: HashSet::new() });
                    if change.changed {
                        dirty = true;
                        if let Some(album) = albums.iter_mut().find(|a| a.dir.to_string_lossy() == key.as_str()) {
                            crate::normalize_scanned_album(lib, album);
                        }
                        if carousel.album_key() == Some(key) {
                            let paths = carousel.sync_feed(&change.added, &[], &lib.item_order[key]);
                            if !paths.is_empty() {
                                pending.push(library::spawn_url_info(paths, carousel.album_title()));
                            }
                        }
                    }
                }
                open
            });
            if dirty { settings::save(settings); }
        }
        let lib = &mut settings.library;
        let now = Instant::now();
        // One scheduled scan at a time. Avoid launching a batch of workers at startup.
        if self.jobs.is_empty() {
            let mut wait = INTERVAL;
            for (key, feed) in &lib.album_feeds {
                if !albums.iter().any(|a| a.dir.to_string_lossy() == *key) { continue; }
                let delay = self.next.get(key).copied().unwrap_or(now).saturating_duration_since(now);
                if delay.is_zero() {
                    let link = refresh_link(feed);
                    self.start(ctx, lib, key.clone(), link, false);
                    break;
                }
                wait = wait.min(delay);
            }
            ctx.request_repaint_after(wait);
            return None;
        }
        ctx.request_repaint_after(Duration::from_secs(2));
        if ctx.input(|i| i.pointer.any_down()) { return None; }
        let (key, result, done, manual) = self.jobs.iter().find_map(|(key, job)| {
            let (result, done) = match job.rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Disconnected) => (Err("Album feed worker stopped".into()), true),
                Err(mpsc::TryRecvError::Empty) => return None,
            };
            Some((key.clone(), result, done, job.manual))
        })?;
        let early_added = if done { self.jobs.remove(&key)?.early_added } else { 0 };
        ctx.request_repaint();
        let album = albums.iter_mut().find(|a| a.dir.to_string_lossy() == key)?;
        let mut snapshot = match result {
            Ok(data) => data,
            Err(error) => {
                self.next.insert(key, now + Duration::from_secs(600));
                return manual.then(|| format!("Album Feed: {error}"));
            }
        };
        if !manual {
            snapshot.feed.link = lib.album_feeds.get(&key)?.link.clone();
        }
        if done { self.next.insert(key.clone(), now + INTERVAL); }
        let change = merge(lib, &key, snapshot);
        if done && let Some(job) = dates(ctx, &lib.album_feeds[&key]) {
            self.dates.insert(key.clone(), job);
        }
        if change.changed {
            crate::normalize_scanned_album(lib, album);
            if carousel.album_key() == Some(&key) {
                let paths = carousel.sync_feed(&lib.url_items[&key], &change.removed, &lib.item_order[&key]);
                if !paths.is_empty() {
                    pending.push(library::spawn_url_info(paths, carousel.album_title()));
                }
            }
            settings::save(settings);
        }
        if !done {
            self.jobs.get_mut(&key)?.early_added = change.added.len();
            return None;
        }
        (manual || !change.added.is_empty() || !change.removed.is_empty()).then(|| {
            format!("{}  /  Album Feed  /  {} added, {} unavailable", album.title, early_added + change.added.len(), change.removed.len())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unresolved_feed_retries_the_saved_link_without_a_channel_id() {
        for link in ["https://www.youtube.com/@sample/videos", "https://youtube.com/playlist?list=PLabc"] {
            let feed = AlbumFeed { link: link.into(), ..Default::default() };
            let saved = serde_json::to_string(&feed).unwrap();
            let restored: AlbumFeed = serde_json::from_str(&saved).unwrap();
            assert_eq!(refresh_link(&restored), link);
        }
    }

    #[test]
    fn playlist_uses_publication_dates_and_backfills_the_original_album() {
        let key = "apl://mine";
        let mut lib = settings::Library::default();
        let urls = ["11111111111", "22222222222", "33333333333"].map(youtube::clean_video_link);
        lib.url_items.insert(key.into(), vec![urls[0].clone(), urls[2].clone()]);
        let feed = AlbumFeed {
            channel: "playlist:PLabc".into(),
            ids: vec!["11111111111".into(), "33333333333".into(), "22222222222".into()],
            published: BTreeMap::from([("11111111111".into(), 1), ("22222222222".into(), 2), ("33333333333".into(), 3)]),
            ..Default::default()
        };
        let change = merge(&mut lib, key, Snapshot { feed, gone: HashSet::new() });
        assert_eq!(change.added, [urls[1].clone()]);
        assert_eq!(lib.url_items[key], urls.into_iter().rev().collect::<Vec<_>>());
    }

    #[test]
    fn playlist_refresh_stays_on_the_original_album_and_keeps_unrelated_items() {
        let mut lib = settings::Library::default();
        let key = "apl://mine";
        let shared = "https://youtu.be/abcdefghijk";
        lib.url_items.insert(key.into(), vec![shared.into(), "https://example.org/live".into()]);
        lib.virtual_albums.push(settings::VirtualAlbum { dir: key.into(), title: "My album".into() });
        let feed = AlbumFeed { link: "https://youtube.com/watch?v=abcdefghijk&list=PLabc".into(),
            channel: "playlist:PLabc".into(), published: BTreeMap::new(), ids: vec!["12345678901".into(), "abcdefghijk".into(), "abcdefghijk".into()] };
        assert_eq!(refresh_link(&feed), "https://www.youtube.com/playlist?list=PLabc");
        let snapshot = || Snapshot { feed: feed.clone(), gone: HashSet::new() };
        assert_eq!(merge(&mut lib, key, snapshot()).added.len(), 1);
        assert!(!merge(&mut lib, key, snapshot()).changed);
        assert_eq!(lib.virtual_albums.len(), 1);
        assert_eq!(lib.url_items.len(), 1);
        assert_eq!(lib.url_items[key], [youtube::clean_video_link("12345678901"), shared.to_owned(), "https://example.org/live".to_owned()]);
    }

    #[test]
    fn backfills_in_channel_order_and_removes_only_confirmed_missing_streams() {
        let mut lib = settings::Library::default();
        let key = "apl://first";
        let video = youtube::clean_video_link;
        let old = video("11111111111");
        let gone = video("22222222222");
        let other = video("33333333333");
        lib.url_items.insert(key.into(), vec![old.clone(), other.clone(), gone.clone()]);
        lib.item_order.insert(key.into(), vec![other.clone(), "file.flac".into(), old.clone(), gone.clone()]);
        let snapshot = || Snapshot {
            feed: AlbumFeed {
                ids: ["55555555555", "44444444444", "11111111111"].map(String::from).to_vec(),
                ..Default::default()
            },
            gone: HashSet::from(["22222222222".into()]),
        };
        let diff = merge(&mut lib, key, snapshot());
        assert_eq!(diff.added.len(), 2);
        assert_eq!(diff.removed, [gone]);
        assert_eq!(lib.item_order[key], vec![video("55555555555"), video("44444444444"), old, other, "file.flac".into()]);
        assert!(!merge(&mut lib, key, snapshot()).changed);
    }
}
