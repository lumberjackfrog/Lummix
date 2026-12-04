use super::{https_host, property, Session, State};
use crate::webview::PLAYER_SLEEP;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use webview2_com::{
    ExecuteScriptCompletedHandler, Microsoft::Web::WebView2::Win32::*, TrySuspendCompletedHandler,
};
use windows::core::{Interface, BOOL, HSTRING};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

const PAUSE_DELAY: Duration = Duration::from_secs(10 * 60);
const RETRY: Duration = Duration::from_secs(60);
const PROBE: &str = include_str!("spotify_paused.js");
const CLEAR: &str = "if(location.origin==='https://open.spotify.com'){const k=Symbol.for('Lummix.pausedPlayerObservation');document[k]?.stop();delete document[k];}";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Awake,
    Reading,
    Suspending,
    Asleep,
    Waking,
}

// A proof is a document-local change counter, playback position and track duration.
// No Spotify identity, media URL, account data or storage leaves the document.
#[derive(Clone, Copy, PartialEq)]
struct Proof(u64, f64, f64);

#[derive(Default)]
struct PauseWindow(Option<(Proof, Instant)>);

impl PauseWindow {
    fn remaining(&mut self, proof: Proof, now: Instant, delay: Duration) -> Duration {
        let start = match self.0 {
            Some((previous, start)) if previous == proof => start,
            _ => {
                self.0 = Some((proof, now));
                now
            }
        };
        delay.saturating_sub(now.saturating_duration_since(start))
    }
}

#[derive(Default)]
pub(super) struct Sleep {
    generation: Cell<u64>,
    phase: Cell<Phase>,
    timer: Cell<Option<usize>>,
    audio_events: Cell<bool>,
    page_observed: Cell<bool>,
    announced: Cell<bool>,
    reported_blockers: Cell<u32>,
    wake_retries: Cell<u32>,
    pause: RefCell<PauseWindow>,
    #[cfg(test)]
    pub(super) test_delay: Cell<Option<Duration>>,
}

impl Sleep {
    pub(super) fn media_readable(&self) -> bool {
        !matches!(self.phase.get(), Phase::Suspending | Phase::Asleep | Phase::Waking)
    }

    #[cfg(test)]
    pub(super) fn armed(&self) -> bool {
        self.pause.borrow().0.is_some()
    }

    #[cfg(test)]
    pub(super) fn suspending(&self) -> bool {
        self.phase.get() == Phase::Suspending
    }

    fn delay(&self) -> Duration {
        #[cfg(test)]
        if let Some(delay) = self.test_delay.get() {
            return delay;
        }
        PAUSE_DELAY
    }

    fn cancel_timer(&self) {
        if let Some(id) = self.timer.take() {
            TIMERS.with(|timers| timers.borrow_mut().remove(&id));
            unsafe {
                let _ = KillTimer(None, id);
            }
        }
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        self.cancel_timer();
    }
}

// The timer and WebView callbacks run on the controller's STA. A weak reference lets
// navigation, closure and a queued WM_TIMER race without retaining a guest or HWND.
thread_local! {
    static TIMERS: RefCell<HashMap<usize, Weak<Session>>> = RefCell::new(HashMap::new());
}

unsafe extern "system" fn timer_tick(_: HWND, _: u32, id: usize, _: u32) {
    let weak = TIMERS.with(|timers| timers.borrow_mut().remove(&id));
    if let Some(session) = weak.and_then(|weak| weak.upgrade()) {
        if session.sleep.timer.get() == Some(id) {
            session.sleep.timer.set(None);
            let _ = KillTimer(None, id);
            if matches!(session.sleep.phase.get(), Phase::Asleep | Phase::Waking) {
                session.refresh_sleep();
            } else {
                session.check_sleep();
            }
        }
    }
}

pub(super) fn sleep_page(uri: &str) -> bool {
    if https_host(uri) != Some("open.spotify.com") {
        return false;
    }
    let authority = uri
        .trim_start_matches("https://")
        .split(['?', '#'])
        .next()
        .unwrap_or("");
    let path = authority.split_once('/').map_or("", |(_, path)| path);
    let mut segments = path.split('/');
    let mut first = segments.next().unwrap_or("");
    if first.starts_with("intl-") {
        first = segments.next().unwrap_or("");
    }
    matches!(
        first,
        "" | "album"
            | "artist"
            | "collection"
            | "concert"
            | "episode"
            | "genre"
            | "playlist"
            | "search"
            | "show"
            | "track"
            | "user"
            | "browse"
            | "section"
            | "audiobook"
    )
}

unsafe fn silent(web: &ICoreWebView2) -> Option<bool> {
    let mut playing = BOOL::default();
    web.cast::<ICoreWebView2_8>()
        .ok()?
        .IsDocumentPlayingAudio(&mut playing)
        .ok()?;
    Some(!playing.as_bool())
}

unsafe fn is_suspended(web: &ICoreWebView2_3) -> Option<bool> {
    let mut flag = BOOL::default();
    web.IsSuspended(&mut flag).ok().map(|_| flag.as_bool())
}

impl Session {
    pub(super) fn sleep_audio_events(&self, available: bool) {
        self.sleep.audio_events.set(available);
    }

    fn sleep_event(&self, detail: u32) {
        if let Some(view) = self.owner.upgrade() {
            view.send(PLAYER_SLEEP, None, None, detail);
        }
    }

    fn report_blocker(&self, code: u32) {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !self.sleep_enabled_hidden()
            || crate::diagnostics::web_sleep_blocker(code).is_none()
            || !ENABLED.get_or_init(|| {
                std::env::var_os("LUMMIX_WEB_SLEEP_DIAGNOSTICS").as_deref()
                    == Some(std::ffi::OsStr::new("1"))
            })
        {
            return;
        }
        let bit = 1u32 << code;
        let seen = self.sleep.reported_blockers.get();
        if seen & bit == 0 {
            self.sleep.reported_blockers.set(seen | bit);
            self.sleep_event(code);
        }
    }

    unsafe fn schedule(self: &Rc<Self>, delay: Duration) {
        self.sleep.cancel_timer();
        let millis = delay.as_millis().clamp(1, u32::MAX as u128) as u32;
        let id = SetTimer(None, 0, millis, Some(timer_tick));
        if id != 0 {
            TIMERS.with(|timers| timers.borrow_mut().insert(id, Rc::downgrade(self)));
            self.sleep.timer.set(Some(id));
        }
    }

    fn sleep_enabled_hidden(&self) -> bool {
        self.owner.upgrade().is_some_and(|view| {
            !view.closing.get() && !view.spotify.visible.get() && view.spotify.sleep_enabled.get()
        })
    }

    unsafe fn restore_hidden_memory_target(&self, web: &ICoreWebView2) {
        if self
            .owner
            .upgrade()
            .is_some_and(|view| !view.closing.get() && !view.spotify.visible.get())
        {
            // Evergreen resets its target on Resume even when our desired policy is unchanged.
            self.memory.targets.set(None);
            self.apply_memory(web);
        }
    }

    unsafe fn retry_wake(self: &Rc<Self>, phase: Phase) {
        self.sleep.phase.set(phase);
        if self.state.get() == State::Ready {
            // A restore also makes Evergreen wake automatically. Verify that on the next
            // STA tick if the first COM call fails, including when opt-out left it hidden.
            let retries = self.sleep.wake_retries.get().min(6);
            self.sleep.wake_retries.set(retries + 1);
            self.schedule(Duration::from_millis(250 << retries));
        }
    }

    unsafe fn candidate(&self) -> Option<ICoreWebView2> {
        if !self.sleep_enabled_hidden()
            || !self.sleep.audio_events.get()
            || self.state.get() != State::Ready
        {
            return None;
        }
        let browser = self.browser.borrow().clone()?;
        let mut visible = BOOL::default();
        browser.controller.IsVisible(&mut visible).ok()?;
        if visible.as_bool()
            || !property(|out| browser.web.Source(out)).is_ok_and(|url| sleep_page(&url))
        {
            return None;
        }
        Some(browser.web)
    }

    // Resume precedes SetIsVisible(true), including when the guest surface itself is parked.
    // An outstanding TrySuspend is invalidated here and its callback performs a second wake.
    pub(super) unsafe fn reset_sleep(self: &Rc<Self>) {
        let sleep = &self.sleep;
        sleep.cancel_timer();
        sleep.generation.set(sleep.generation.get().wrapping_add(1));
        sleep.pause.borrow_mut().0 = None;
        if !self.sleep_enabled_hidden() {
            sleep.announced.set(false);
            sleep.reported_blockers.set(0);
        }
        let phase = sleep.phase.get();
        if phase != Phase::Suspending {
            sleep.phase.set(Phase::Awake);
        }
        let Some(browser) = self.browser.borrow().clone() else {
            return;
        };
        if matches!(phase, Phase::Asleep | Phase::Waking | Phase::Suspending) {
            let awake = browser
                .web
                .cast::<ICoreWebView2_3>()
                .ok()
                .is_some_and(|suspend| {
                    let _ = suspend.Resume();
                    is_suspended(&suspend) == Some(false)
                });
            if phase != Phase::Suspending && !awake {
                self.retry_wake(phase);
                return;
            }
            if phase == Phase::Asleep {
                self.sleep_event(2);
            }
            if awake {
                sleep.wake_retries.set(0);
                if phase != Phase::Suspending {
                    self.restore_hidden_memory_target(&browser.web);
                }
            }
        }
        if sleep.page_observed.replace(false)
            && property(|out| browser.web.Source(out)).is_ok_and(|url| sleep_page(&url))
        {
            let _ = browser.web.ExecuteScript(&HSTRING::from(CLEAR), None);
        }
    }

    pub(super) unsafe fn refresh_sleep(self: &Rc<Self>) {
        self.reset_sleep();
        self.check_sleep();
    }

    unsafe fn check_sleep(self: &Rc<Self>) {
        let sleep = &self.sleep;
        if sleep.phase.get() != Phase::Awake {
            return;
        }
        let Some(web) = self.candidate() else {
            self.report_blocker(10);
            return;
        };
        match silent(&web) {
            Some(true) => {}
            Some(false) => {
                self.report_blocker(16);
                return; // the registered native audio event will recheck when quiet
            }
            None => {
                self.report_blocker(10);
                self.schedule(RETRY);
                return;
            }
        }
        let generation = sleep.generation.get();
        let weak = Rc::downgrade(self);
        let done = ExecuteScriptCompletedHandler::create(Box::new(move |status, result| {
            let Some(session) = weak.upgrade() else {
                return Ok(());
            };
            if session.sleep.generation.get() == generation
                && session.sleep.phase.get() == Phase::Reading
            {
                session.sleep.phase.set(Phase::Awake);
                let proof = status
                    .ok()
                    .and_then(|_| serde_json::from_str::<(u64, f64, f64)>(&result).ok())
                    .filter(|(revision, position, duration)| {
                        *revision > 0 && *position >= 0.0 && *duration > *position
                    })
                    .map(|(revision, position, duration)| Proof(revision, position, duration));
                if proof.is_none() {
                    session.report_blocker(result.parse::<u32>().unwrap_or(10));
                }
                session.confirm_pause(generation, proof);
            }
            Ok(())
        }));
        sleep.phase.set(Phase::Reading);
        sleep.page_observed.set(true);
        if web.ExecuteScript(&HSTRING::from(PROBE), &done).is_err() {
            self.report_blocker(10);
            sleep.phase.set(Phase::Awake);
            sleep.pause.borrow_mut().0 = None;
            self.schedule(RETRY);
        }
    }

    unsafe fn confirm_pause(self: &Rc<Self>, generation: u64, proof: Option<Proof>) {
        let Some(web) = self.candidate() else { return };
        let Some(proof) = proof.filter(|_| silent(&web) == Some(true)) else {
            self.sleep.pause.borrow_mut().0 = None;
            self.schedule(RETRY);
            return;
        };
        let remaining =
            self.sleep
                .pause
                .borrow_mut()
                .remaining(proof, Instant::now(), self.sleep.delay());
        if !self.sleep.announced.replace(true) {
            self.sleep_event(0);
        }
        if !remaining.is_zero() {
            self.schedule(remaining);
            return;
        }
        let Ok(suspend) = web.cast::<ICoreWebView2_3>() else {
            return;
        };
        let weak = Rc::downgrade(self);
        let done = TrySuspendCompletedHandler::create(Box::new(move |status, accepted| {
            let Some(session) = weak.upgrade() else {
                return Ok(());
            };
            session.sleep.phase.set(Phase::Awake);
            let current = session.sleep.generation.get() == generation
                && session.candidate().is_some()
                && silent(&web) == Some(true);
            if let Ok(suspend) = web.cast::<ICoreWebView2_3>() {
                if current && status.is_ok() && accepted && is_suspended(&suspend) == Some(true) {
                    session.sleep.phase.set(Phase::Asleep);
                    session.sleep_event(1);
                    return Ok(());
                }
                // A restore, navigation or audio event can win while Evergreen is suspending.
                let _ = suspend.Resume();
                if is_suspended(&suspend) != Some(false) {
                    session.retry_wake(Phase::Waking);
                    return Ok(());
                }
                session.restore_hidden_memory_target(&web);
            }
            session.sleep.pause.borrow_mut().0 = None;
            if current {
                session.report_blocker(18);
            }
            if session.sleep_enabled_hidden() {
                session.schedule(if current { RETRY } else { Duration::ZERO });
            }
            Ok(())
        }));
        self.sleep.phase.set(Phase::Suspending);
        if suspend.TrySuspend(&done).is_err() {
            self.report_blocker(18);
            self.sleep.phase.set(Phase::Awake);
            self.sleep.pause.borrow_mut().0 = None;
            self.schedule(RETRY);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_minute_pause_requires_continuous_matching_evidence() {
        let now = Instant::now();
        let almost = PAUSE_DELAY - Duration::from_millis(1);
        let first = Proof(1, 32_500.0, 180_000.0);
        let mut quiet = PauseWindow::default();
        assert_eq!(
            quiet.remaining(first, now, PAUSE_DELAY),
            Duration::from_secs(600)
        );
        assert_eq!(
            quiet.remaining(first, now + almost, PAUSE_DELAY),
            Duration::from_millis(1)
        );
        assert!(quiet
            .remaining(first, now + PAUSE_DELAY, PAUSE_DELAY)
            .is_zero());
        for changed in [
            Proof(2, first.1, first.2),
            Proof(2, 32_900.0, first.2),
            Proof(2, 32_900.0, 99_000.0),
        ] {
            assert_eq!(
                quiet.remaining(changed, now + PAUSE_DELAY, PAUSE_DELAY),
                PAUSE_DELAY
            );
        }
        quiet.0 = None;
        assert_eq!(
            quiet.remaining(first, now + PAUSE_DELAY, PAUSE_DELAY),
            PAUSE_DELAY
        );
    }

    #[test]
    fn sleep_only_probes_known_player_routes() {
        for url in [
            "https://open.spotify.com/",
            "https://open.spotify.com/intl-de/collection/tracks",
            "https://open.spotify.com:443/playlist/abc?x=1",
        ] {
            assert!(sleep_page(url), "{url}");
        }
        for url in [
            "https://accounts.spotify.com/login",
            "https://open.spotify.com/intl-en/login",
            "https://open.spotify.com/consent",
            "https://open.spotify.com.evil.test/playlist/abc",
            "https://open.spotify.com:444/track/a",
        ] {
            assert!(!sleep_page(url), "{url}");
        }
    }
}
