//! MediaPlayer delivers remote commands even when the AES window is hidden.
use super::{MediaCmd, NowPlaying, Status};
use std::ffi::{CString, c_char};
use std::sync::Mutex;

unsafe extern "C" {
    fn aes_install_remote();
    fn aes_remove_remote();
    fn aes_now_playing(
        title: *const c_char, artist: *const c_char, album: *const c_char,
        elapsed: f64, duration: f64, playing: i32,
    );
}

static QUEUE: Mutex<Option<(eframe::egui::Context, Vec<MediaCmd>)>> = Mutex::new(None);

#[unsafe(no_mangle)]
extern "C" fn aes_remote_command(index: i32) {
    let commands = [MediaCmd::PlayPause, MediaCmd::Play, MediaCmd::Pause,
                    MediaCmd::Stop, MediaCmd::Next, MediaCmd::Prev];
    let Some(&cmd) = commands.get(index as usize) else { return };
    let ctx = {
        let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        let Some((ctx, pending)) = queue.as_mut() else { return };
        pending.push(cmd);
        ctx.clone()
    };
    ctx.request_repaint();
}

pub struct Media(Option<NowPlaying>);

impl Media {
    pub fn install(cc: &eframe::CreationContext<'_>) -> Self {
        *QUEUE.lock().unwrap_or_else(|e| e.into_inner()) = Some((cc.egui_ctx.clone(), Vec::new()));
        // The app owns one Media instance on the AppKit thread.
        unsafe { aes_install_remote() };
        Self(None)
    }

    pub fn take_commands(&self) -> Vec<MediaCmd> {
        QUEUE.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
            .map(|(_, pending)| std::mem::take(pending)).unwrap_or_default()
    }

    pub fn update(&mut self, np: &NowPlaying) {
        if np.status == Status::Stopped {
            self.clear();
            return;
        }
        if self.0.as_ref().is_some_and(|last| {
            last.status == np.status && last.title == np.title && last.artist == np.artist
                && last.album == np.album && last.duration == np.duration
                && (last.position - np.position).abs() < 1.0
        }) { return; }
        let text = |s: &str| CString::new(s.replace('\0', "")).unwrap_or_default();
        let (title, artist, album) = (text(&np.title), text(&np.artist), text(&np.album));
        // MediaPlayer copies the strings synchronously.
        unsafe {
            aes_now_playing(title.as_ptr(), artist.as_ptr(), album.as_ptr(),
                np.position, np.duration, i32::from(np.status == Status::Playing));
        }
        self.0 = Some(np.clone());
    }

    fn clear(&mut self) {
        if self.0.take().is_some() {
            let empty = std::ptr::null();
            unsafe { aes_now_playing(empty, empty, empty, 0.0, 0.0, 0) };
        }
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        QUEUE.lock().unwrap_or_else(|e| e.into_inner()).take();
        unsafe { aes_remove_remote() };
        self.clear();
    }
}
