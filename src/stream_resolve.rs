//! Stream-link resolves for URL items — cached, shared and prefetched.
//!
//! Googlevideo links expire and may also stop working on network
//! changes. Probe cached links before reuse and share one in-flight
//! request between playback and the next-track prefetch.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

/// A cached link must outlive the track by this much — seeks and
/// reconnects keep using it until every byte is in the stream cache.
const EXPIRY_SLACK_SECS: u64 = 15 * 60;

/// Probe attempts for a cached link (a warm edge answers the first).
const PROBE_ATTEMPTS: u32 = 2;

fn query_u64(url: &str, key: &str) -> Option<u64> {
    url.split(&['?', '&'][..])
        .find_map(|p| p.strip_prefix(key)?.strip_prefix('='))
        .and_then(|v| v.parse().ok())
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Whether a resolved link may be reused at `now`: it carries
/// `expire=` and outlives the track (`dur=`) plus the slack.
fn reusable(stream: &str, now: u64) -> bool {
    let Some(expire) = query_u64(stream, "expire") else {
        return false;
    };
    let dur = crate::audio::stream_cache::stream_dur_secs(stream).unwrap_or(0.0) as u64;
    expire > now + dur + EXPIRY_SLACK_SECS
}

fn resolve_fresh(url: &str) -> Option<String> {
    if let Some(id) = crate::youtube::extract_video_id(url) {
        return crate::youtube::audio_stream(&id);
    }
    // A direct media link already identifies its stream.
    (url.starts_with("https://") || url.starts_with("http://")).then(|| url.to_owned())
}

#[derive(Serialize, Deserialize, Default)]
struct Links {
    /// Item url (cleaned) -> resolved media url.
    links: HashMap<String, String>,
}

/// One in-flight resolve; joiners wait on `cv` for `done`.
#[derive(Default)]
struct Pending {
    done: Mutex<Option<Option<String>>>,
    cv: Condvar,
}

#[derive(Default)]
struct State {
    links: Option<Links>,
    inflight: HashMap<String, Arc<Pending>>,
}

struct Resolver {
    /// `None` keeps the cache in memory only (tests).
    path: Option<PathBuf>,
    state: Mutex<State>,
}

impl Resolver {
    fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            state: Mutex::new(State::default()),
        }
    }

    fn links<'a>(&self, st: &'a mut State) -> &'a mut Links {
        st.links.get_or_insert_with(|| {
            self.path
                .as_ref()
                .and_then(|p| std::fs::read(p).ok())
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default()
        })
    }

    fn save(&self, links: &Links) {
        if let Some(p) = &self.path {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(json) = serde_json::to_vec(links) {
                let _ = std::fs::write(p, json);
            }
        }
    }

    /// A reusable cached link for `url`; expired entries are dropped.
    fn cached(&self, url: &str, now: u64) -> Option<String> {
        let mut st = self.state.lock().unwrap();
        let links = self.links(&mut st);
        let s = links.links.get(url)?.clone();
        if reusable(&s, now) {
            return Some(s);
        }
        links.links.remove(url);
        None
    }

    fn store(&self, url: &str, stream: &str, now: u64) {
        if !reusable(stream, now) {
            return;
        }
        let mut st = self.state.lock().unwrap();
        let links = self.links(&mut st);
        links.links.retain(|_, s| reusable(s, now));
        links.links.insert(url.to_string(), stream.to_string());
        self.save(links);
    }

    fn forget(&self, url: &str) {
        let mut st = self.state.lock().unwrap();
        let links = self.links(&mut st);
        if links.links.remove(url).is_some() {
            self.save(links);
        }
    }

    fn inflight(&self, url: &str) -> bool {
        self.state.lock().unwrap().inflight.contains_key(url)
    }

    /// Cached link (probed live), else the in-flight resolve of the same
    /// item, else a fresh one — `fresh` runs at most once per item at a
    /// time no matter how many callers ask.
    fn resolve(
        &self,
        url: &str,
        fresh: impl FnOnce() -> Option<String>,
        probe: impl Fn(&str) -> bool,
    ) -> Option<String> {
        if let Some(s) = self.cached(url, now_secs()) {
            if probe(&s) {
                return Some(s);
            }
            self.forget(url);
        }
        let (pending, owner) = {
            let mut st = self.state.lock().unwrap();
            match st.inflight.get(url) {
                Some(p) => (p.clone(), false),
                None => {
                    let p = Arc::new(Pending::default());
                    st.inflight.insert(url.to_string(), p.clone());
                    (p, true)
                }
            }
        };
        if !owner {
            let mut done = pending.done.lock().unwrap();
            while done.is_none() {
                done = pending.cv.wait(done).unwrap();
            }
            return done.clone().flatten();
        }
        // A panicking resolve must still release its joiners.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(fresh)).unwrap_or(None);
        if let Some(s) = &r {
            self.store(url, s, now_secs());
        }
        *pending.done.lock().unwrap() = Some(r.clone());
        pending.cv.notify_all();
        self.state.lock().unwrap().inflight.remove(url);
        r
    }
}

fn global() -> &'static Resolver {
    static R: OnceLock<Resolver> = OnceLock::new();
    R.get_or_init(|| {
        Resolver::new(
            dirs::data_local_dir()
                .map(|d| d.join("AES_Oxide").join("Cache").join("stream_urls.json")),
        )
    })
}

/// The playable media url for item `url` (blocking — run on a worker).
pub fn resolve(url: &str) -> Option<String> {
    global().resolve(
        url,
        || resolve_fresh(url),
        |s| crate::audio::probe_stream(s, PROBE_ATTEMPTS),
    )
}

/// Resolve the next queue item on a worker. Fresh links already passed
/// a range probe, and playback can join an in-flight prefetch.
pub fn prefetch(url: &str) {
    let r = global();
    if r.inflight(url) || r.cached(url, now_secs()).is_some() {
        return;
    }
    let url = url.to_string();
    std::thread::Builder::new()
        .name("aes-stream-prefetch".into())
        .spawn(move || {
            let _ = resolve(&url);
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn link(mime: &str, expire: u64, dur: u64) -> String {
        format!("https://rr1---sn-x.googlevideo.com/videoplayback?expire={expire}&itag=140&mime={mime}&dur={dur}.000")
    }

    /// A link is reused only while it outlives the track plus slack.
    #[test]
    fn cached_link_reuse_respects_expire_and_duration() {
        let now = 1_000_000;
        let s = link("audio%2Fmp4", now + 6 * 3600, 240);
        assert!(reusable(&s, now));
        // 10 min left, 4 min track: under the 15 min slack.
        assert!(!reusable(&link("audio%2Fmp4", now + 600, 240), now));
        // A 2 h mix with 2 h 10 min left: the track itself won't fit.
        assert!(!reusable(&link("audio%2Fmp4", now + 7800, 7200), now));
        assert!(!reusable("https://x/videoplayback?mime=audio%2Fmp4", now));
        // `expire` must match the whole key, not a suffix like `xexpire`.
        assert_eq!(
            query_u64("https://x/v?xexpire=5&expire=9", "expire"),
            Some(9)
        );
    }

    /// A play joining an in-flight prefetch of the same item gets its
    /// result without a second request; the result is then cached
    /// and reused while the probe says it's alive.
    #[test]
    fn concurrent_resolves_share_one_run_and_cache() {
        let r = Arc::new(Resolver::new(None));
        let runs = Arc::new(AtomicU32::new(0));
        let s = link("audio%2Fmp4", now_secs() + 6 * 3600, 200);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let spawn = |r: Arc<Resolver>,
                     runs: Arc<AtomicU32>,
                     s: String,
                     gate: Arc<(Mutex<bool>, Condvar)>| {
            std::thread::spawn(move || {
                r.resolve(
                    "yt:a",
                    || {
                        runs.fetch_add(1, Ordering::SeqCst);
                        let (m, cv) = &*gate;
                        let mut open = m.lock().unwrap();
                        while !*open {
                            open = cv.wait(open).unwrap();
                        }
                        Some(s)
                    },
                    |_| true,
                )
            })
        };
        let a = spawn(r.clone(), runs.clone(), s.clone(), gate.clone());
        while !r.inflight("yt:a") {
            std::thread::yield_now();
        }
        let b = spawn(r.clone(), runs.clone(), s.clone(), gate.clone());
        std::thread::sleep(std::time::Duration::from_millis(50));
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        assert_eq!(a.join().unwrap().as_deref(), Some(s.as_str()));
        assert_eq!(b.join().unwrap().as_deref(), Some(s.as_str()));
        assert_eq!(runs.load(Ordering::SeqCst), 1);

        // Cached: no run while the link probes alive.
        let again = r.resolve("yt:a", || panic!("must hit the cache"), |_| true);
        assert_eq!(again.as_deref(), Some(s.as_str()));
    }

    /// Optional end-to-end playlist check with the real output callback
    /// muted. Use a private resolver and copy existing partial media into
    /// disposable keys so neither signed URLs nor user audio get updated.
    #[test]
    #[ignore]
    fn live_youtube_queue() {
        use crate::audio::{stream_cache, AudioPlayer};
        use std::time::{Duration, Instant};
        let links = std::env::var("AES_TEST_QUEUE").expect("comma-separated YouTube URLs");
        let dir = dirs::data_local_dir().unwrap().join("AES_Oxide/Cache/Streams");
        let r = Resolver::new(None);
        let player = AudioPlayer::new().expect("audio output");
        player.set_volume(0.0);
        let mut keys = Vec::new();
        for (i, link) in links.split(',').enumerate() {
            let url = crate::youtube::clean_video_link(link.trim());
            let key = format!("test-queue-{}-{i}", std::process::id());
            let from = stream_cache::hash_key(&url);
            let to = stream_cache::hash_key(&key);
            if std::env::var_os("AES_TEST_COPY_CACHE").is_some() {
                for ext in ["bin", "json"] {
                    let copy = dir.join(format!("{to:016x}.{ext}"));
                    assert!(!copy.exists());
                    std::fs::copy(dir.join(format!("{from:016x}.{ext}")), copy).unwrap();
                }
            }
            let t = Instant::now();
            let stream = r.resolve(&url, || resolve_fresh(&url), |s| {
                crate::audio::probe_stream(s, PROBE_ATTEMPTS)
            }).expect("resolve");
            let resolved = t.elapsed();
            let generation = player.load_gen();
            player.open_stream(&stream, &key).expect("player open");
            keys.push(key);
            while player.load_gen() == generation || player.position() < Duration::from_secs(2) {
                assert!(!player.failed(), "track {i} failed");
                assert!(t.elapsed() < Duration::from_secs(20), "track {i} stalled");
                std::thread::sleep(Duration::from_millis(20));
            }
            eprintln!("track {i}: resolved {resolved:?}, 2s of playback after {:?}", t.elapsed());
        }
        player.stop();
        drop(player);
        for key in keys {
            stream_cache::delete(&key);
        }
    }

    /// Live cold and warm resolves through the same range probe as playback.
    #[test]
    #[ignore]
    fn live_resolve_timing() {
        let url = "https://www.youtube.com/watch?v=jNQXAC9IVRw";
        let r = Resolver::new(None);
        let probe = |s: &str| crate::audio::probe_stream(s, PROBE_ATTEMPTS);
        let t = std::time::Instant::now();
        let cold = r.resolve(url, || resolve_fresh(url), probe);
        println!("cold: {:?} ok={}", t.elapsed(), cold.is_some());
        let t = std::time::Instant::now();
        let warm = r.resolve(url, || panic!("cache miss"), probe);
        println!("cached: {:?}", t.elapsed());
        assert!(cold.is_some());
        assert_eq!(cold, warm);
    }

    /// A cached link that no longer serves (IP change, revoked) is
    /// dropped and re-resolved instead of handed to the player.
    #[test]
    fn dead_cached_link_re_resolves() {
        let r = Resolver::new(None);
        let old = link("audio%2Fmp4", now_secs() + 6 * 3600, 200);
        let new = link("audio%2Fmp4", now_secs() + 6 * 3600, 201);
        r.store("yt:b", &old, now_secs());
        let got = r.resolve("yt:b", || Some(new.clone()), |u| u != old);
        assert_eq!(got.as_deref(), Some(new.as_str()));
        assert_eq!(r.cached("yt:b", now_secs()).as_deref(), Some(new.as_str()));
    }
}
