use super::{property, sleep, Session, State, APP_DOCUMENT};
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use webview2_com::{ExecuteScriptCompletedHandler, Microsoft::Web::WebView2::Win32::*};
use windows::core::{Interface, BOOL, HSTRING};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

const PROBE: &str = concat!("const track=", include_str!("spotify_now_playing.js"), "; const volume=(", include_str!("spotify_web_volume.js"), ")();");
const LIBRARY_IDLE: &str = include_str!("spotify_library_idle.js");

#[derive(Clone, PartialEq)]
struct Track {
    title: String,
    artist: String,
    album: String,
    playing: bool,
    cover: String,
    controls: [bool; 3],
}

impl Track {
    fn labels(&self) -> (&str, &str, bool) {
        (&self.title, &self.artist, self.playing)
    }
}

fn item_url(url: &str) -> Option<&str> {
    let (kind, id) = url
        .strip_prefix("https://open.spotify.com/")?
        .split_once('/')?;
    (matches!(kind, "track" | "episode" | "album")
        && id.len() == 22
        && id.bytes().all(|ch| ch.is_ascii_alphanumeric()))
    .then_some(url)
}

fn track(fields: serde_json::Value) -> Option<Track> {
    let (title, artist, album, playing, image, item, controls): (
        String,
        String,
        String,
        bool,
        String,
        String,
        [bool; 3],
    ) = serde_json::from_value(fields).ok()?;
    let clean =
        |text: &str, max| text.chars().count() <= max && !text.chars().any(char::is_control);
    if title.trim().is_empty() || !clean(&title, 180) || !clean(&artist, 160) || !clean(&album, 180)
    {
        return None;
    }
    let cover = lummix_media::thumbnail_url(&image)
        .or_else(|| item_url(&item))
        .unwrap_or("")
        .into();
    Some(Track {
        title,
        artist,
        album,
        playing,
        cover,
        controls,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PlayerVolume {
    value: u8,
    step: u8,
}

fn snapshot(result: &str) -> (Option<Track>, Option<PlayerVolume>, Option<(u32,u32)>) {
    if result.len() > 8192 { return (None, None, None); }
    let Ok((fields, volume, idle)) = serde_json::from_str::<(serde_json::Value,serde_json::Value,serde_json::Value)>(result)
        else { return (None, None, None) };
    let volume = serde_json::from_value::<[u8;2]>(volume).ok()
        .filter(|[value,step]| *value <= 100 && (1..=100).contains(step))
        .map(|[value,step]| PlayerVolume {value,step});
    (track(fields), volume, serde_json::from_value(idle).ok())
}

#[derive(Default)]
struct Cover {
    source: String,
    image: Option<String>,
    retry: Option<Instant>,
    worker: Option<(String, mpsc::Receiver<Option<String>>)>,
}

impl Cover {
    fn refresh(&mut self, source: &str, fetch: fn(&str) -> Option<String>, window: usize) -> bool {
        let mut changed = false;
        if self.source != source {
            self.source = source.into();
            changed = self.image.take().is_some();
            self.retry = None;
        }
        if let Some((requested, channel)) = self.worker.as_ref() {
            match channel.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return changed,
                result => {
                    if requested == source {
                        self.image = result.ok().flatten();
                        changed |= self.image.is_some();
                        self.retry = Some(Instant::now() + Duration::from_secs(30));
                    }
                    self.worker = None;
                }
            }
        }
        if !source.is_empty()
            && self.image.is_none()
            && self.retry.is_none_or(|time| time <= Instant::now())
        {
            let (sender, receiver) = mpsc::channel();
            let requested = source.to_owned();
            if std::thread::Builder::new()
                .name("Spotify web cover".into())
                .spawn(move || {
                    if sender.send(fetch(&requested)).is_ok() && window != 0 {
                        unsafe {
                            windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                                window as _,
                                crate::desktop::WEB_COVER_READY,
                                0,
                                0,
                            );
                        }
                    }
                })
                .is_ok()
            {
                self.worker = Some((source.into(), receiver));
            } else {
                self.retry = Some(Instant::now() + Duration::from_secs(30));
            }
        }
        changed
    }
}

#[derive(Default)]
struct Content {
    track: Option<Track>,
    cover: Cover,
    stopped_wrist_track: Option<(String, String)>,
}

#[derive(Default)]
pub(super) struct Media {
    content: RefCell<Content>,
    timer: Cell<Option<(usize, Instant)>>,
    reading: Cell<bool>,
    generation: Cell<u64>,
    pub(super) transport_request: Cell<u64>,
    pub(super) volume_pending: Cell<Option<u8>>,
    pub(super) volume_busy: Cell<bool>,
    pub(super) volume_request: Cell<u64>,
    pub(super) volume_expected: Cell<Option<(u8, Instant)>>,
    after_control: Cell<Option<Instant>>,
    #[cfg(test)]
    pub(super) offline_cover: Cell<Option<fn(&str) -> Option<String>>>,
}

thread_local! {
    static TIMERS: RefCell<HashMap<usize, Weak<Session>>> = RefCell::new(HashMap::new());
}

impl Media {
    fn cancel_timer(&self) {
        if let Some((id, _)) = self.timer.take() {
            TIMERS.with(|timers| timers.borrow_mut().remove(&id));
            unsafe {
                let _ = KillTimer(None, id);
            }
        }
    }

    fn stop(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.reading.set(false);
        self.volume_busy.set(false);
        self.volume_pending.set(None);
        self.volume_expected.set(None);
        self.after_control.set(None);
        self.cancel_timer();
    }
}

unsafe extern "system" fn tick(_: HWND, _: u32, id: usize, _: u32) {
    let session = TIMERS
        .with(|timers| timers.borrow_mut().remove(&id))
        .and_then(|weak| weak.upgrade());
    let _ = KillTimer(None, id);
    if let Some(session) = session.filter(|session| {
        session
            .media
            .timer
            .get()
            .is_some_and(|(pending, _)| pending == id)
    }) {
        session.media.timer.set(None);
        session.read_media();
    }
}

impl Session {
    pub(super) fn volume_generation(&self) -> u64 { self.media.generation.get() }

    pub(super) fn publish_volume(&self, reading: Option<PlayerVolume>) {
        let window = self.owner.upgrade().filter(|view| !view.closing.get()).map_or(0, |view| view.window.0 as usize);
        let reading = reading.filter(|_| window != 0);
        crate::xsoverlay_http::set_web_volume(reading.map(|n|n.value), reading.map(|n|n.step), if reading.is_some() { window } else { 0 });
    }

    fn read_volume(&self, request: u64, actual: Option<PlayerVolume>) -> bool {
        if self.media.volume_request.get() != request || self.media.volume_busy.get() { return true; }
        if self.media.volume_expected.get().is_some_and(|(target, deadline)|
            actual.is_some_and(|observed| observed.value != target) && Instant::now() < deadline) {
            // A framework may commit after the pointer was released. Continue reading the
            // real range and keep the initial value from acknowledging that pending command.
            return true;
        }
        self.media.volume_expected.set(None);
        self.publish_volume(actual);
        false
    }

    pub(super) fn stop_wrist(&self, title: &str, artist: &str) {
        let mut content = self.media.content.borrow_mut();
        let paused = content.track.as_ref().is_some_and(|t| t.title == title && t.artist == artist && !t.playing);
        content.stopped_wrist_track = Some((title.to_owned(), artist.to_owned()));
        if paused {
            crate::xsoverlay_http::set_web_media(None, 0);
        }
    }

    fn publish_media(&self, next: Option<Track>) {
        let mut content = self.media.content.borrow_mut();
        let window = self
            .owner
            .upgrade()
            .map_or(0, |view| view.window.0 as usize);
        let fetch = lummix_media::web_cover;
        #[cfg(test)]
        let fetch = self.media.offline_cover.get().unwrap_or(fetch);
        let cover_changed = content.cover.refresh(
            next.as_ref().map_or("", |track| track.cover.as_str()),
            fetch,
            window,
        );
        if content.track == next && !cover_changed {
            return;
        }
        let hide_wrist = if let Some((title, artist)) = &content.stopped_wrist_track {
            let resumes = content.track.as_ref().is_some_and(|old| !old.playing)
                && next.as_ref().is_some_and(|new| new.playing);
            if resumes || next.as_ref().is_none_or(|t| t.title != *title || t.artist != *artist) {
                content.stopped_wrist_track = None;
                false
            } else {
                next.as_ref().is_some_and(|t| !t.playing)
            }
        } else {
            false
        };
        if content.track.as_ref().map(Track::labels) != next.as_ref().map(Track::labels) {
            self.media.after_control.set(None);
            let (title, artist, playing) =
                next.as_ref().map(Track::labels).unwrap_or(("", "", false));
            crate::desktop_app::web_audio_metadata(title, artist, playing);
        }
        content.track = next;
        let payload = content.track.as_ref().map(|t| {
            Arc::new(json!({
                "type":"spotify-web-media", "state":"ready", "playing":t.playing,
                "title":t.title, "artist":t.artist, "album":t.album,
                "artwork":content.cover.image.as_deref().unwrap_or(""), "canToggle":t.controls[0],
                "canPrevious":t.controls[1], "canNext":t.controls[2], "canStop":t.controls[0]
            }))
        });
        drop(content);
        if hide_wrist {
            crate::xsoverlay_http::set_web_media(None, 0);
        } else {
            crate::xsoverlay_http::set_web_media(payload.clone(), window);
        }
        let clear = json!({"type":"spotify-web-media","state":"unavailable","playing":false,
            "title":"","artist":"","album":"","artwork":""});
        let message = payload.as_deref().unwrap_or(&clear);
        let Some(view) = self.owner.upgrade().filter(|view| !view.closing.get()) else {
            return;
        };
        let Some(main) = view.browser.borrow().clone() else {
            return;
        };
        unsafe {
            if property(|out| main.web.Source(out)).as_deref() == Ok(APP_DOCUMENT) {
                let _ = main
                    .web
                    .PostWebMessageAsJson(&HSTRING::from(message.to_string()));
            }
        }
    }

    pub(super) fn clear_media(&self) {
        self.media.stop();
        self.publish_volume(None);
        self.publish_media(None);
    }

    pub(super) fn cover_ready(&self) {
        let current = self.media.content.borrow().track.clone();
        self.publish_media(current);
    }

    pub(super) unsafe fn refresh_after_control(self: &Rc<Self>) {
        self.media
            .after_control
            .set(Some(Instant::now() + Duration::from_millis(1250)));
        self.read_media();
        self.schedule_media(85);
    }

    unsafe fn schedule_media(self: &Rc<Self>, millis: u32) {
        let due = Instant::now() + Duration::from_millis(u64::from(millis));
        if self
            .media
            .timer
            .get()
            .is_some_and(|(_, existing)| existing <= due)
        {
            return;
        }
        self.media.cancel_timer();
        let id = SetTimer(None, 0, millis, Some(tick));
        if id != 0 {
            TIMERS.with(|timers| timers.borrow_mut().insert(id, Rc::downgrade(self)));
            self.media.timer.set(Some((id, due)));
        }
    }

    pub(super) unsafe fn read_media(self: &Rc<Self>) {
        if self.state.get() != State::Ready {
            return;
        }
        let Some(browser) = self.browser.borrow().clone() else {
            return;
        };
        if !property(|out| browser.web.Source(out)).is_ok_and(|url| sleep::sleep_page(&url)) {
            self.clear_media();
            return;
        }
        if self.media.reading.get() {
            return;
        }
        // A paused, deliberately suspended guest keeps its last paused track. Reading a
        // suspended document would wake it on some Evergreen versions.
        let mut suspended = BOOL::default();
        if !self.sleep.media_readable()
            || browser
                .web
                .cast::<ICoreWebView2_3>()
                .and_then(|web| web.IsSuspended(&mut suspended))
                .is_err()
            || suspended.as_bool()
        {
            self.schedule_media(5000);
            return;
        }
        self.media.reading.set(true);
        let generation = self.media.generation.get();
        let volume_request = self.media.volume_request.get();
        let epoch = self.owner.upgrade().and_then(|view| {
            let (epoch, seconds) = view.spotify.library_idle.get();
            (seconds > 0 && view.spotify.area.get().is_some() && view.spotify.visible.get()).then_some(epoch)
        }).unwrap_or(0);
        // Reuse the existing metadata read. Parked and disabled panes remove their input
        // observers and need neither a timer nor another trip to the browser.
        let activity = if epoch == 0 {
            "const key=Symbol.for('lummix.library.activity'); if(window[key]){window[key].stop.abort();delete window[key];} return null;".to_owned()
        } else {
            format!("return ({LIBRARY_IDLE})(track?.[3]===true ? {epoch} : 0);")
        };
        let probe = HSTRING::from(format!("(() => {{{PROBE} const idle=(()=>{{try{{{activity}}}catch{{return null}}}})(); return [track,volume,idle];}})()"));
        let weak = Rc::downgrade(self);
        let done = ExecuteScriptCompletedHandler::create(Box::new(move |status, result| {
            let Some(session) = weak.upgrade() else {
                return Ok(());
            };
            if session.media.generation.get() != generation {
                return Ok(());
            }
            session.media.reading.set(false);
            let permitted = session.state.get() == State::Ready
                && session.browser.borrow().as_ref().is_some_and(|browser| {
                    property(|out| browser.web.Source(out)).is_ok_and(|url| sleep::sleep_page(&url))
                });
            let (next, volume, idle) = if permitted && status.is_ok() { snapshot(&result) } else { (None, None, None) };
            let active = next.as_ref().is_some_and(|track| track.playing);
            let volume_settling = session.read_volume(volume_request, volume);
            session.publish_media(next);
            if active {
                if let (Some((observed, millis)), Some(view)) = (idle,session.owner.upgrade()) {
                    let (current, seconds) = view.spotify.library_idle.get();
                    if epoch != 0 && epoch == observed && observed == current && seconds > 0 && millis >= seconds * 1000 &&
                        !view.closing.get() && view.spotify.area.get().is_some() && view.spotify.visible.get() &&
                        super::playback_memory::listening_without_input(view.window) {
                        if let Some(main) = view.browser.borrow().as_ref().filter(|main| property(|out| main.web.Source(out)).as_deref() == Ok(APP_DOCUMENT)) {
                            let msg = json!({"type":"spotify-web-library-idle","epoch":epoch});
                            let _ = main.web.PostWebMessageAsJson(&HSTRING::from(msg.to_string()));
                        }
                    }
                }
            }
            if permitted {
                let after_input = session
                    .media
                    .after_control
                    .get()
                    .is_some_and(|end| Instant::now() < end);
                if !after_input {
                    session.media.after_control.set(None);
                }
                session.schedule_media(if after_input || volume_settling {
                    110
                } else if active {
                    2300
                } else {
                    4500
                });
            }
            Ok(())
        }));
        if browser
            .web
            .ExecuteScript(&probe, &done)
            .is_err()
        {
            self.media.reading.set(false);
            self.publish_volume(None);
            self.publish_media(None);
            self.schedule_media(4500);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn web_snapshot_rejects_extra_fields_and_all_but_public_spotify_images_or_items() {
        let item = "https://open.spotify.com/track/0123456789012345678901";
        let input = |art, item| {
            json!([
                "Song",
                "Artist",
                "Album",
                true,
                art,
                item,
                [true, false, true]
            ])
        };
        assert_eq!(
            track(input("https://i.scdn.co/image/abc", item))
                .unwrap()
                .cover,
            "https://i.scdn.co/image/abc"
        );
        assert_eq!(
            track(input("https://i.scdn.co/image/abc?private=x", item))
                .unwrap()
                .cover,
            item
        );
        for bad in [
            "file:///photo.png",
            "https://evil.test/art",
            "http://127.0.0.1/image/abc",
            "https://i.scdn.co.evil.test/image/abc",
        ] {
            assert_eq!(track(input(bad, bad)).unwrap().cover, "");
        }
        assert!(track(json!(["Song","Artist","Album",true,"","","extra"])).is_none());
        assert!(track(json!(["","Artist","Album",true,"",""])).is_none());
        assert!(snapshot(&"x".repeat(8193)).0.is_none());
        assert_eq!(snapshot("[null,[0,10],null]").1, Some(PlayerVolume {value:0,step:10}));
        assert_eq!(snapshot("[null,[100,1],[42,30001]]").2, Some((42,30001)));
        assert_eq!(snapshot("[null,[100,1],null]").1, Some(PlayerVolume {value:100,step:1}));
        for input in ["null", "[null,[101,1],null]", "[null,[12,0],null]", "[null,[12,101],null]", "[null,[-2,1],null]", "[null,[12,2.5],null]", "[null,[12],null]", "[null,true,null]", "[null,1,2,3]"] {
            assert_eq!(snapshot(input).1, None);
        }
    }
}
