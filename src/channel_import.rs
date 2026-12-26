//! Channel imports share the audio prompt with playlists. The worker only
//! reads the next batch. Only the UI thread commits it to the destination.
use crate::{
    library, settings,
    youtube::{self, Uploads},
};
use eframe::egui;
use std::sync::mpsc::{self, Receiver, TryRecvError};

type Batch = Result<(Uploads, Vec<String>), String>;

pub enum Import {
    Playlist(Receiver<Vec<String>>),
    Channel(Channel),
}

pub struct Channel {
    target: Option<String>,
    after: Option<String>,
    state: State,
    added: usize,
}

enum State {
    Loading(Receiver<Batch>),
    Confirm(Uploads),
}

pub enum Update {
    Waiting,
    Stop,
    Error(String),
    Playlist(Vec<String>),
    RefreshFeed(String),
    Stored {
        index: usize,
        urls: Vec<String>,
        more: bool,
        total: usize,
    },
}

fn key(id: &str) -> String {
    format!("{}youtube-{id}", library::VIRTUAL_SCHEME)
}

fn load(open: impl FnOnce() -> Result<Uploads, String> + Send + 'static) -> State {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("aes-channel".into())
        .spawn(move || {
            let _ = tx.send(open().and_then(|mut feed| {
                let urls = feed
                    .next_batch()?
                    .into_iter()
                    .map(youtube::cache_video)
                    .collect();
                Ok((feed, urls))
            }));
        });
    State::Loading(rx)
}

impl Import {
    pub fn channel(
        url: String,
        target: Option<String>,
        after: Option<String>,
        lib: &settings::Library,
    ) -> Self {
        // A handle resolves to its stable channel ID off the UI thread.
        let existing: std::collections::BTreeMap<_, _> = lib
            .url_items
            .iter()
            .filter(|(dir, _)| {
                target
                    .as_ref()
                    .map_or_else(|| dir.starts_with(&key("")), |t| t == *dir)
            })
            .map(|(dir, urls)| (dir.clone(), urls.clone()))
            .collect();
        let dest = target.clone();
        let state = load(move || {
            let mut feed = Uploads::open(&url)?;
            if let Some(urls) = existing.get(&dest.unwrap_or_else(|| key(&feed.id))) {
                feed.exclude(urls);
            }
            Ok(feed)
        });
        Self::Channel(Channel {
            target,
            after,
            state,
            added: 0,
        })
    }

    pub fn poll(
        &mut self,
        ctx: &egui::Context,
        albums: &mut Vec<library::Album>,
        lib: &mut settings::Library,
    ) -> Update {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        match self {
            Self::Playlist(rx) => match rx.try_recv() {
                Ok(urls) => Update::Playlist(urls),
                Err(TryRecvError::Disconnected) => Update::Stop,
                Err(TryRecvError::Empty) => Update::Waiting,
            },
            Self::Channel(job) => job.poll(ctx, albums, lib),
        }
    }
}

impl Channel {
    fn poll(
        &mut self,
        ctx: &egui::Context,
        albums: &mut Vec<library::Album>,
        lib: &mut settings::Library,
    ) -> Update {
        if let State::Loading(rx) = &self.state {
            match rx.try_recv() {
                Ok(Ok((feed, urls))) => return self.store(feed, urls, albums, lib),
                Ok(Err(message)) => return Update::Error(message),
                Err(TryRecvError::Disconnected) => {
                    return Update::Error("Channel import interrupted".into());
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        let dialog = egui::Modal::new(egui::Id::unique("channel-import")).show(ctx, |ui| {
            ui.set_max_width(320.);
            match &self.state {
                State::Loading(_) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Loading channel videos…");
                    });
                    ui.button("Cancel").clicked().then_some(false)
                }
                State::Confirm(feed) => {
                    ui.heading(&feed.name);
                    ui.label(format!("{} videos added", self.added));
                    ui.label(feed.next_label());
                    ui.add_space(6.);
                    ui.horizontal(|ui| {
                        if ui.button("Yes, add more").clicked() {
                            Some(true)
                        } else if ui.button("Stop here").clicked() {
                            Some(false)
                        } else {
                            None
                        }
                    })
                    .inner
                }
            }
        });
        if dialog.inner == Some(false) || dialog.should_close() {
            return Update::Stop;
        }
        if dialog.inner == Some(true)
            && let State::Confirm(feed) = &mut self.state
        {
            let feed = std::mem::take(feed);
            self.state = load(move || Ok(feed));
        }
        Update::Waiting
    }

    fn store(
        &mut self,
        feed: Uploads,
        urls: Vec<String>,
        albums: &mut Vec<library::Album>,
        lib: &mut settings::Library,
    ) -> Update {
        // The channel may already be bound to a user-named or folder album.
        // Re-importing it must not allocate a second apl://youtube-* tile.
        if self.added == 0 && !feed.id.is_empty() {
            if let Some((dir, _)) = lib.album_feeds.iter().find(|(dir, sub)| {
                sub.channel == feed.id && self.target.as_ref().is_none_or(|t| t == *dir)
            }) {
                return Update::RefreshFeed(dir.clone());
            }
        }
        if urls.is_empty() {
            return Update::Error("No new public videos found".into());
        }
        let dir = self.target.clone().unwrap_or_else(|| key(&feed.id));
        let index = if let Some(i) = albums.iter().position(|a| a.dir.to_string_lossy() == dir) {
            i
        } else if self.target.is_none() {
            let at = self
                .after
                .as_ref()
                .and_then(|d| albums.iter().position(|a| a.dir.to_string_lossy() == *d))
                .map_or(0, |i| i + 1);
            albums.insert(
                at,
                library::Album::virtual_album(&dir, feed.name.clone(), &[]),
            );
            lib.virtual_albums.push(settings::VirtualAlbum {
                dir: dir.clone(),
                title: feed.name.clone(),
            });
            crate::remember_album_order(albums, lib);
            at
        } else {
            return Update::Error("The destination album is no longer available".into());
        };
        lib.url_items
            .entry(dir.clone())
            .or_default()
            .extend(urls.iter().cloned());
        if let Some(order) = lib.item_order.get_mut(&dir) {
            order.extend(urls.iter().cloned());
        }
        crate::normalize_scanned_album(lib, &mut albums[index]);
        self.target = Some(dir);
        self.added += urls.len();
        let more = feed.more();
        if more {
            self.state = State::Confirm(feed);
        }
        Update::Stored {
            index,
            urls,
            more,
            total: self.added,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_waits_for_a_click_and_stop_keeps_the_first_fifty() {
        for accept in [false, true] {
            let ctx = egui::Context::default();
            let mut albums = Vec::new();
            let mut lib = settings::Library::default();
            let mut feed = youtube::tests::uploads(51);
            feed.id = "test".into();
            feed.name = "Channel".into();
            let urls = feed
                .next_batch()
                .unwrap()
                .into_iter()
                .map(|v| youtube::clean_video_link(&v.id))
                .collect();
            // Don't write to the real metadata cache in this test.
            let (tx, rx) = mpsc::channel();
            tx.send(Ok((feed, urls))).unwrap();
            let mut job = Channel {
                target: None,
                after: None,
                added: 0,
                state: State::Loading(rx),
            };
            let mut frame = |events| {
                let mut status = Update::Waiting;
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(360., 300.),
                    )),
                    events,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    status = job.poll(ui.ctx(), &mut albums, &mut lib);
                });
                out.textures_delta.clear();
                (status, out.shapes)
            };
            frame(vec![]);
            for _ in 0..4 {
                assert!(matches!(frame(vec![]).0, Update::Waiting));
            }
            let label = if accept { "Yes, add more" } else { "Stop here" };
            let pos = frame(vec![])
                .1
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        Some(egui::Rect::from_min_size(t.pos, t.galley.size()).center())
                    }
                    _ => None,
                })
                .expect("confirmation button");
            let click = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(pos), click(true)]);
            let status = frame(vec![click(false)]).0;
            if accept {
                assert!(matches!(
                    status,
                    Update::Waiting | Update::Stored { more: false, .. }
                ));
                assert!(matches!(job.state, State::Loading(_)));
            } else {
                assert!(matches!(status, Update::Stop));
                assert_eq!(lib.url_items[&key("test")].len(), 50);
                assert_eq!(albums[0].url_count, 50);
            }
        }
    }

    #[test]
    fn importing_a_subscribed_channel_requests_an_in_place_refresh() {
        let dir = "apl://mine";
        let mut albums = vec![library::Album::virtual_album(dir, "Mine".into(), &[])];
        let mut lib = settings::Library::default();
        lib.album_feeds.insert(dir.into(), settings::AlbumFeed { channel: "example".into(), ..Default::default() });
        let mut job = Channel { target: None, after: None, added: 0, state: State::Confirm(Uploads::default()) };
        let mut feed = youtube::tests::uploads(1);
        feed.id = "example".into();
        assert!(matches!(job.store(feed, vec![], &mut albums, &mut lib), Update::RefreshFeed(d) if d == dir));
        assert_eq!(albums.len(), 1);
        assert!(lib.virtual_albums.is_empty());
    }

    #[test]
    fn commits_each_approved_batch_to_one_album_before_asking_again() {
        let mut albums = vec![
            library::Album::virtual_album("apl://one", "One".into(), &[]),
            library::Album::virtual_album("apl://two", "Two".into(), &[]),
        ];
        let mut lib = settings::Library::default();
        let mut job = Channel {
            target: None,
            after: Some("apl://one".into()),
            added: 0,
            state: State::Confirm(youtube::tests::uploads(121)),
        };
        let dir = key("example");
        for (total, more) in [(50, true), (100, true), (121, false)] {
            let State::Confirm(feed) = &mut job.state else {
                panic!("no approval step")
            };
            let mut feed = std::mem::take(feed);
            feed.id = "example".into();
            feed.name = "Example".into();
            let urls = feed
                .next_batch()
                .unwrap()
                .into_iter()
                .map(|v| youtube::clean_video_link(&v.id))
                .collect();
            let Update::Stored {
                index,
                more: pending,
                total: actual,
                ..
            } = job.store(feed, urls, &mut albums, &mut lib)
            else {
                panic!("missing batch")
            };
            assert_eq!((index, pending, actual), (1, more, total));
            assert_eq!(albums[1].url_count, total);
            assert_eq!(lib.virtual_albums.len(), 1);
            assert_eq!(lib.album_order[1], dir);
            assert_eq!(lib.url_items[&dir].len(), total);
            if more {
                assert!(matches!(job.state, State::Confirm(_)));
            }
        }
        assert_eq!(albums[2].title, "Two");
    }
}
