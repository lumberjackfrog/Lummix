use super::{playback_memory, property, set_background_memory, Browser, View, APP_DOCUMENT};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use webview2_com::{
    BasicAuthenticationRequestedEventHandler, ClientCertificateRequestedEventHandler,
    CreateCoreWebView2ControllerCompletedHandler, DownloadStartingEventHandler,
    DocumentTitleChangedEventHandler, HistoryChangedEventHandler, IsDocumentPlayingAudioChangedEventHandler, LaunchingExternalUriSchemeEventHandler,
    Microsoft::Web::WebView2::Win32::*, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, ProcessFailedEventHandler,
    RasterizationScaleChangedEventHandler, ServerCertificateErrorDetectedEventHandler, SourceChangedEventHandler,
    WebResourceRequestedEventHandler,
};
use windows::core::{w, Interface, Result, BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, SetWindowRgn, RGN_AND};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, SetWindowPos, ShowWindow, HWND_TOP, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_HIDE, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
};

const LIBRARY: PCWSTR = w!("https://open.spotify.com/collection");
const PROFILE: PCWSTR = w!("LummixSpotify");

#[path = "spotify_sleep.rs"]
mod sleep;
#[path = "spotify_web_controls.rs"]
mod controls;
#[path = "spotify_web_media.rs"]
mod media;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    bounds: [u16; 4],
    lower_corners: [u16; 5],
}

impl Area {
    fn parse(input: &str) -> Option<Self> {
        fn numbers<const N: usize>(input: &str) -> Option<[u16; N]> {
            let mut parts = input.split(',');
            let mut values = [0; N];
            for value in &mut values {
                let part = parts.next()?;
                if part.is_empty() || part.len() > 5 || !part.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                *value = part.parse::<u16>().ok().filter(|n| *n <= 10000)?;
            }
            parts.next().is_none().then_some(values)
        }
        let (bounds, lower_corners) = match input.split_once(';') {
            Some((bounds, corners)) => (numbers(bounds)?, numbers(corners)?),
            None => (numbers(input)?, [0; 5]),
        };
        let [x, y, width, height] = bounds;
        let [rx, ry, left, right, bottom] = lower_corners;
        (x < 10000 && y < 10000 && width > 0 && height > 0 && left <= rx && right <= rx && bottom <= ry)
            .then_some(Self { bounds, lower_corners })
    }

    fn rect(self, client: (i32, i32)) -> Option<RECT> {
        let [x, y, w, h] = self.bounds;
        let scale = Self::scale;
        let rect = RECT {
            left: scale(x, client.0),
            top: scale(y, client.1),
            right: scale((x + w).min(10000), client.0),
            bottom: scale((y + h).min(10000), client.1),
        };
        (rect.right > rect.left && rect.bottom > rect.top).then_some(rect)
    }

    fn scale(value: u16, size: i32) -> i32 {
        ((i64::from(value) * i64::from(size) + 5000) / 10000) as i32
    }

    fn clip(self, client: (i32, i32)) -> [i32; 5] {
        let [rx, ry, left, right, bottom] = self.lower_corners;
        [Self::scale(rx, client.0), Self::scale(ry, client.1), Self::scale(left, client.0),
         Self::scale(right, client.0), Self::scale(bottom, client.1)]
    }
}

// WebView2 supplies canonical absolute URIs. Restrict both the host and the port and reject
// user information, local names, and IP literals before making any navigation decision.
fn https_host(uri: &str) -> Option<&str> {
    let authority = uri
        .strip_prefix("https://")?
        .split(['/', '?', '#'])
        .next()?;
    let host = authority.strip_suffix(":443").unwrap_or(authority);
    if host.len() > 253
        || !host.contains('.')
        || !host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        || !host
            .rsplit('.')
            .next()?
            .bytes()
            .all(|b| b.is_ascii_alphabetic())
        || [".localhost", ".local", ".internal", ".lan", ".home.arpa"]
            .iter()
            .any(|suffix| host.ends_with(suffix))
    {
        return None;
    }
    Some(host)
}

fn player_page(uri: &str) -> bool {
    matches!(
        https_host(uri),
        Some(
            "open.spotify.com" | "accounts.spotify.com" | "consent.spotify.com" | "www.spotify.com"
        )
    )
}

fn frame_page(uri: &str) -> bool {
    // Sign-in can use a cross-origin challenge. Chromium keeps those frames sandboxed from
    // the top document; the guest's permission and external-navigation restrictions still apply.
    matches!(uri, "about:blank" | "about:srcdoc") || https_host(uri).is_some()
}

fn fitted_zoom(physical_width: i32, raster_scale: f64) -> f64 {
    if physical_width <= 0 || !raster_scale.is_finite() || raster_scale <= 0.0 {
        return 1.0;
    }
    let logical_width = f64::from(physical_width) / raster_scale;
    // On large displays, keep Spotify's text and touch targets in proportion to
    // the rest of the mixer. Leave a full desktop playlist at least 1200 CSS px wide.
    if logical_width >= 1200.0 {
        return ((logical_width / 1200.0 * 8.0).floor() / 8.0).min(1.25);
    }
    // A 900 CSS-pixel viewport leaves room for Spotify's desktop navigation. Quantizing
    // avoids reflowing the remote document for each physical pixel during a window drag.
    ((logical_width / 900.0 * 40.0).floor() / 40.0).clamp(0.80, 1.0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Loading,
    Ready,
    Error(&'static str),
    Blocked(&'static str),
}

impl State {
    fn message(self, back: bool, forward: bool) -> String {
        let (state, reason) = match self {
            Self::Loading => ("loading", None),
            Self::Ready => ("ready", None),
            Self::Error(reason) => ("error", Some(reason)),
            Self::Blocked(reason) => ("blocked", Some(reason)),
        };
        let mut status = serde_json::json!({"type":"spotify-web", "state":state, "canBack":back, "canForward":forward});
        if let Some(reason) = reason {
            status["reason"] = reason.into()
        }
        status.to_string()
    }
}

pub(super) struct Pane {
    area: Cell<Option<Area>>,
    current: RefCell<Option<Rc<Session>>>,
    pub(super) client: Cell<(i32, i32)>,
    pub(super) visible: Cell<bool>,
    sleep_enabled: Cell<bool>,
    memory_saver: Cell<bool>,
    theme: RefCell<controls::Theme>,
    broadcast: Cell<bool>,
    pulse: Cell<bool>,
    library_idle: Cell<(u32, u32)>,
    muted_studio: Cell<bool>,
    audio_pid: Cell<Option<u32>>,
}

impl Default for Pane {
    fn default() -> Self {
        Self {
            area: Cell::new(None),
            current: RefCell::new(None),
            client: Cell::new((0, 0)),
            visible: Cell::new(true),
            sleep_enabled: Cell::new(false),
            memory_saver: Cell::new(true),
            theme: RefCell::default(),
            broadcast: Cell::new(false),
            pulse: Cell::new(false),
            library_idle: Cell::new((0, 0)),
            muted_studio: Cell::new(false),
            audio_pid: Cell::default(),
        }
    }
}

impl Pane {
    pub(super) fn cover_ready(&self) {
        if let Some(session) = self.current.borrow().as_ref() { session.cover_ready(); }
    }

    pub(super) unsafe fn wrist_transport(&self, action: &str) {
        if let Some(session) = self.current.borrow().as_ref() {
            session.reset_sleep();
            session.player_control(action);
            session.refresh_after_control();
        }
    }

    pub(super) unsafe fn wrist_volume(&self, percent: u8) {
        if let Some(session) = self.current.borrow().as_ref() {
            session.reset_sleep();
            session.set_player_volume(percent);
        }
    }

    pub(super) unsafe fn command(
        &self,
        view: &Rc<View>,
        environment: &ICoreWebView2Environment,
        command: &str,
    ) {
        if let Some(input) = command.strip_prefix("show:") {
            let Some(area) = Area::parse(input) else {
                return;
            };
            let was_parked = self.area.replace(Some(area)).is_none();
            if self.current.borrow().is_none() {
                self.create(view, environment);
            } else if was_parked {
                self.update_background_memory();
                if let Some(session) = self.current.borrow().as_ref() {
                    session.last_sent.set(None);
                    session.report();
                }
            }
            self.layout();
            return;
        }
        if let Some(value) = command.strip_prefix("theme:") {
            if let Some(theme) = controls::Theme::parse(value) {
                if self.theme.replace(theme.clone()) != theme {
                    if let Some(session) = self.current.borrow().as_ref() { session.apply_theme(); }
                }
            }
            return;
        }
        if let Some(action) = command.strip_prefix("transport:") {
            self.wrist_transport(action);
            return;
        }
        if let Some(value) = command.strip_prefix("idle:") {
            if let Some((epoch, seconds)) = value.split_once(':').and_then(|(e,s)| Some((e.parse::<u32>().ok()?,s.parse::<u32>().ok()?))) {
                if epoch > 0 && matches!(seconds, 0 | 30 | 60 | 120 | 300) {
                    self.library_idle.set((epoch, seconds));
                }
            }
            return;
        }
        match command {
            "open" if self.current.borrow().is_none() => self.create(view, environment),
            "broadcast:on" | "broadcast:off" | "pulse:on" | "pulse:off" => {
                let setting = if command.starts_with("pulse:") { &self.pulse } else { &self.broadcast };
                setting.set(command.ends_with(":on"));
                if let Some(session) = self.current.borrow().as_ref() { session.update_audio_target(); }
            }
            "memory:on" | "memory:off" => {
                let enabled = command == "memory:on";
                if self.memory_saver.replace(enabled) != enabled {
                    self.update_background_memory();
                }
            }
            "sleep:on" | "sleep:off" => {
                let enabled = command == "sleep:on";
                if self.sleep_enabled.replace(enabled) != enabled {
                    self.refresh_sleep();
                }
            }
            "park" => {
                self.area.set(None);
                self.update_background_memory();
                self.layout();
            }
            "close" => self.close(),
            "reload" | "back" | "forward" => {
                let Some(session) = self.current.borrow().clone() else {
                    return;
                };
                if command == "reload"
                    && session.state.get() == State::Error("runtime")
                    && self.area.get().is_some()
                {
                    let old = self.current.borrow_mut().take();
                    drop(old);
                    drop(session);
                    self.create(view, environment);
                    return;
                }
                if !session.started.get() {
                    return;
                }
                session.reset_sleep();
                if let Some(browser) = session.browser.borrow().as_ref() {
                    let (back, forward) = history(&browser.web);
                    let result = match command {
                        "reload" => browser.web.Reload(),
                        "back" if back => browser.web.GoBack(),
                        "forward" if forward => browser.web.GoForward(),
                        _ => Ok(()),
                    };
                    if result.is_err() {
                        session.update(State::Error("navigation"))
                    }
                };
            }
            _ => {}
        }
    }

    unsafe fn create(&self, view: &Rc<View>, environment: &ICoreWebView2Environment) {
        let session = Rc::new(Session {
            owner: Rc::downgrade(view),
            window: Cell::new(None),
            browser: RefCell::new(None),
            state: Cell::new(State::Loading),
            last_sent: Cell::new(None),
            navigation: Cell::new(None),
            started: Cell::new(false),
            clip: Cell::new(None),
            host_zoom: Cell::new(1.0),
            sleep: sleep::Sleep::default(),
            media: media::Media::default(),
            memory: playback_memory::PlaybackMemory::default(),
        });
        *self.current.borrow_mut() = Some(session.clone());
        session.report();
        if session.start(view.window, environment).is_err() {
            session.update(State::Error("runtime"))
        }
    }

    pub(super) fn close(&self) {
        if self.audio_pid.take().is_some() { crate::desktop_app::web_audio_target(None); }
        self.area.set(None);
        let old = self.current.borrow_mut().take();
        drop(old);
    }

    pub(super) unsafe fn update_background_memory(&self) {
        if let Some(session) = self.current.borrow().as_ref() {
            if let Some(browser) = session.browser.borrow().as_ref() {
                session.apply_memory(&browser.web);
            }
        }
    }

    pub(super) unsafe fn visibility_memory_changed(&self) {
        if let Some(session) = self.current.borrow().as_ref() {
            session.memory.targets.set(None);
        }
        self.update_background_memory();
    }

    pub(super) unsafe fn refresh_sleep(&self) {
        if let Some(session) = self.current.borrow().clone() {
            session.refresh_sleep();
        }
    }

    pub(super) unsafe fn layout(&self) {
        let Some(session) = self.current.borrow().clone() else {
            return;
        };
        let rect = self
            .area
            .get()
            .filter(|_| self.visible.get())
            .and_then(|area| area.rect(self.client.get()).map(|rect| (rect, area.clip(self.client.get()))));
        if session.layout(rect).is_err() {
            session.update(State::Error("runtime"))
        }
    }

    pub(super) unsafe fn moved(&self) {
        if let Some(session) = self.current.borrow().as_ref() {
            if let Some(browser) = session.browser.borrow().as_ref() {
                let _ = browser.controller.NotifyParentWindowPositionChanged();
            }
        }
    }
}

#[cfg(test)]
#[path = "spotify_web_tests.rs"]
mod tests;

struct Session {
    owner: Weak<View>,
    window: Cell<Option<HWND>>,
    browser: RefCell<Option<Browser>>,
    state: Cell<State>,
    last_sent: Cell<Option<(State, bool, bool)>>,
    navigation: Cell<Option<u64>>,
    started: Cell<bool>,
    clip: Cell<Option<(i32, i32, [i32; 5])>>,
    host_zoom: Cell<f64>,
    sleep: sleep::Sleep,
    media: media::Media,
    memory: playback_memory::PlaybackMemory,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.clear_media();
        unsafe {
            // Closing only the guest leaves Studio available for immediate use.
            if let Some(view) = self.owner.upgrade().filter(|view| !view.closing.get()) {
                if let Some(studio) = view.browser.borrow().as_ref() {
                    set_background_memory(&studio.web, !view.spotify.visible.get());
                }
            }
            if let Some(browser) = self.browser.get_mut().take() {
                let _ = browser.controller.Close();
            }
            if let Some(window) = self.window.take() {
                let _ = DestroyWindow(window);
            }
        }
    }
}

fn history(web: &ICoreWebView2) -> (bool, bool) {
    let (mut back, mut forward) = (BOOL::default(), BOOL::default());
    unsafe {
        let _ = web.CanGoBack(&mut back);
        let _ = web.CanGoForward(&mut forward);
    }
    (back.as_bool(), forward.as_bool())
}

impl Session {
    unsafe fn apply_memory(&self, web: &ICoreWebView2) {
        let Some(view) = self.owner.upgrade().filter(|view| !view.closing.get()) else { return };
        let visible = view.spotify.visible.get();
        let enabled = view.spotify.memory_saver.get();
        let audible = self.memory.audible.get();
        let watch = visible && enabled && audible == Some(true);
        self.memory.watch(view.window, watch);
        let idle = watch && playback_memory::listening_without_input(view.window);
        let targets = playback_memory::targets(visible, view.spotify.area.get().is_none(), audible, enabled, idle);
        if self.memory.targets.replace(Some(targets)) == Some(targets) { return; }
        if let Some(studio) = view.browser.borrow().as_ref() {
            set_background_memory(&studio.web, targets.0);
        }
        set_background_memory(web, targets.1);
    }

    unsafe fn configure(
        self: &Rc<Self>,
        environment: &ICoreWebView2Environment,
        web: &ICoreWebView2,
    ) -> Result<()> {
        let settings = web.Settings()?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings
            .cast::<ICoreWebView2Settings3>()?
            .SetAreBrowserAcceleratorKeysEnabled(false)?;
        let autofill = settings.cast::<ICoreWebView2Settings4>()?;
        autofill.SetIsGeneralAutofillEnabled(false)?;
        autofill.SetIsPasswordAutosaveEnabled(false)?;
        self.restrict_requests(environment, web)?;

        if let Ok(media) = web.cast::<ICoreWebView2_8>() {
            let mut audio = BOOL::default();
            self.memory.audible.set(media.IsDocumentPlayingAudio(&mut audio).ok().map(|()| audio.as_bool()));
            let weak = Rc::downgrade(self);
            let registered = media.add_IsDocumentPlayingAudioChanged(
                &IsDocumentPlayingAudioChangedEventHandler::create(Box::new(move |sender, _| {
                    if let (Some(web), Some(session)) = (sender, weak.upgrade()) {
                        let mut audio = BOOL::default();
                        session.memory.audible.set(web.cast::<ICoreWebView2_8>()
                            .and_then(|media| media.IsDocumentPlayingAudio(&mut audio)).ok().map(|()| audio.as_bool()));
                        session.apply_memory(&web);
                        session.refresh_after_control();
                        if session.owner.upgrade().is_some_and(|view| !view.spotify.visible.get()) {
                            session.refresh_sleep();
                        }
                    }
                    Ok(())
                })),
                &mut 0,
            );
            if registered.is_err() { self.memory.audible.set(None); }
            self.sleep_audio_events(registered.is_ok());
        }

        let weak = Rc::downgrade(self);
        web.add_DocumentTitleChanged(&DocumentTitleChangedEventHandler::create(Box::new(move |_, _| {
            if let Some(session) = weak.upgrade() { session.refresh_after_control(); }
            Ok(())
        })), &mut 0)?;
        let weak = Rc::downgrade(self);
        web.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let permitted =
                        property(|out| args.Uri(out)).is_ok_and(|uri| player_page(&uri));
                    if !permitted {
                        args.SetCancel(true)?;
                    }
                    if let Some(session) = weak.upgrade() {
                        let mut id = 0;
                        args.NavigationId(&mut id)?;
                        session.navigation.set(permitted.then_some(id));
                        session.update(if permitted {
                            State::Loading
                        } else {
                            State::Blocked("navigation")
                        });
                    }
                }
                Ok(())
            })),
            &mut 0,
        )?;
        web.add_FrameNavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    if !property(|out| args.Uri(out)).is_ok_and(|uri| frame_page(&uri)) {
                        args.SetCancel(true)?;
                    }
                }
                Ok(())
            })),
            &mut 0,
        )?;
        let weak = Rc::downgrade(self);
        web.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                if let (Some(session), Some(args)) = (weak.upgrade(), args) {
                    let mut id = 0;
                    args.NavigationId(&mut id)?;
                    if session.navigation.get() != Some(id) {
                        return Ok(());
                    }
                    let mut success = BOOL::default();
                    args.IsSuccess(&mut success)?;
                    let mut http = 0;
                    args.cast::<ICoreWebView2NavigationCompletedEventArgs2>()?
                        .HttpStatusCode(&mut http)?;
                    session.update(if !success.as_bool() {
                        State::Error("network")
                    } else if http >= 400 {
                        State::Error("http")
                    } else {
                        State::Ready
                    });
                }
                Ok(())
            })),
            &mut 0,
        )?;
        let weak = Rc::downgrade(self);
        web.add_HistoryChanged(
            &HistoryChangedEventHandler::create(Box::new(move |_, _| {
                if let Some(session) = weak.upgrade() {
                    session.report();
                }
                Ok(())
            })),
            &mut 0,
        )?;
        let weak = Rc::downgrade(self);
        web.add_SourceChanged(&SourceChangedEventHandler::create(Box::new(move |_, _| {
            if let Some(session) = weak.upgrade() {
                session.refresh_sleep();
                session.read_media();
            }
            Ok(())
        })), &mut 0)?;
        let weak = Rc::downgrade(self);
        web.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |web, args| {
                if let Some(args) = args {
                    args.SetHandled(true)?;
                    let mut initiated = BOOL::default();
                    args.IsUserInitiated(&mut initiated)?;
                    if let (Some(session), Some(web)) = (weak.upgrade(), web) {
                        let url = property(|out| args.Uri(out)).unwrap_or_default();
                        // A user clicking a first-party sign-in link stays in this named profile.
                        if initiated.as_bool() && player_page(&url) {
                            web.Navigate(&HSTRING::from(url))?;
                        } else {
                            session.update(State::Blocked("popup"));
                        }
                    }
                }
                Ok(())
            })),
            &mut 0,
        )?;
        let weak = Rc::downgrade(self);
        web.cast::<ICoreWebView2_18>()?
            .add_LaunchingExternalUriScheme(
                &LaunchingExternalUriSchemeEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        args.SetCancel(true)?;
                        if let Some(session) = weak.upgrade() {
                            session.update(State::Blocked("external"));
                        }
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
        web.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                    args.PermissionKind(&mut kind)?;
                    if kind != COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY {
                        args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                    }
                }
                Ok(())
            })),
            &mut 0,
        )?;
        web.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
            &DownloadStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetCancel(true)?;
                    args.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut 0,
        )?;
        web.cast::<ICoreWebView2_10>()?
            .add_BasicAuthenticationRequested(
                &BasicAuthenticationRequestedEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        args.SetCancel(true)?
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
        web.cast::<ICoreWebView2_5>()?
            .add_ClientCertificateRequested(
                &ClientCertificateRequestedEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        args.SetHandled(true)?
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
        web.cast::<ICoreWebView2_14>()?
            .add_ServerCertificateErrorDetected(
                &ServerCertificateErrorDetectedEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL)?
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
        let weak = Rc::downgrade(self);
        web.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                if let (Some(session), Some(args)) = (weak.upgrade(), args) {
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                    args.ProcessFailedKind(&mut kind)?;
                    if matches!(
                        kind,
                        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                            | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                    ) {
                        session.update(State::Error("runtime"));
                    }
                }
                Ok(())
            })),
            &mut 0,
        )?;
        Ok(())
    }

    unsafe fn restrict_requests(
        &self,
        environment: &ICoreWebView2Environment,
        web: &ICoreWebView2,
    ) -> Result<()> {
        let recent = web.cast::<ICoreWebView2_22>()?;
        for scheme in [w!("http://*"), w!("https://*"), w!("file://*")] {
            recent.AddWebResourceRequestedFilterWithRequestSourceKinds(
                scheme,
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
            )?;
        }
        let environment = environment.clone();
        web.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let request = args.Request()?;
                    if !property(|out| request.Uri(out)).is_ok_and(|uri| https_host(&uri).is_some())
                    {
                        let response = environment.CreateWebResourceResponse(
                            None,
                            403,
                            w!("Forbidden"),
                            w!("Cache-Control: no-store"),
                        )?;
                        args.SetResponse(&response)?;
                    }
                }
                Ok(())
            })),
            &mut 0,
        )
    }

    unsafe fn start(
        self: &Rc<Self>,
        parent: HWND,
        environment: &ICoreWebView2Environment,
    ) -> Result<()> {
        // A bounded child HWND makes Z order and clipping independent of the Studio's controller.
        let window = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            w!("Spotify"),
            WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
            0,
            0,
            0,
            0,
            Some(parent),
            None,
            None,
            None,
        )?;
        self.window.set(Some(window));
        let env = environment.cast::<ICoreWebView2Environment10>()?;
        let options = env.CreateCoreWebView2ControllerOptions()?;
        options.SetProfileName(PROFILE)?;
        options.SetIsInPrivateModeEnabled(false)?;
        let environment = environment.clone();
        let weak = Rc::downgrade(self);
        let callback = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |status, controller| {
                let Some(session) = weak.upgrade() else {
                    if let Some(controller) = controller {
                        let _ = controller.Close();
                    }
                    return Ok(());
                };
                let Some(controller) = controller.filter(|_| status.is_ok()) else {
                    session.update(State::Error("runtime"));
                    return Ok(());
                };
                let prepare = || -> Result<()> {
                    controller.SetIsVisible(false)?;
                    controller
                        .cast::<ICoreWebView2Controller4>()?
                        .SetAllowExternalDrop(false)?;
                    let scaled = controller.cast::<ICoreWebView2Controller3>()?;
                    scaled.SetBoundsMode(COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS)?;
                    let weak = Rc::downgrade(&session);
                    scaled.add_RasterizationScaleChanged(
                        &RasterizationScaleChangedEventHandler::create(Box::new(
                            move |controller, _| {
                                if let (Some(session), Some(controller)) =
                                    (weak.upgrade(), controller)
                                {
                                    let mut rect = RECT::default();
                                    controller.Bounds(&mut rect)?;
                                    session.fit(&controller, rect.right - rect.left)?;
                                }
                                Ok(())
                            },
                        )),
                        &mut 0,
                    )?;
                    let web = controller.CoreWebView2()?;
                    session.configure(&environment, &web)?;
                    #[cfg(test)]
                    tests::prepare_offline_guest(&session, &web);
                    *session.browser.borrow_mut() = Some(Browser {
                        controller: controller.clone(),
                        web,
                    });
                    if let Some(view) = session.owner.upgrade() {
                        view.spotify.update_background_memory();
                        view.spotify.layout()
                    }
                    Ok(())
                };
                if prepare().is_err() {
                    let _ = controller.Close();
                    session.update(State::Error("runtime"));
                }
                Ok(())
            },
        ));
        env.CreateCoreWebView2ControllerWithOptions(window, &options, &callback)
    }

    unsafe fn fit(&self, controller: &ICoreWebView2Controller, width: i32) -> Result<()> {
        if width <= 0 {
            return Ok(());
        }
        let mut scale = 1.0;
        controller
            .cast::<ICoreWebView2Controller3>()?
            .RasterizationScale(&mut scale)?;
        let target = fitted_zoom(width, scale);
        let last = self.host_zoom.get();
        if (target - last).abs() < 0.001 {
            return Ok(());
        }
        let mut current = 1.0;
        controller.ZoomFactor(&mut current)?;
        // Evergreen retains per-site manual zoom. Respect it until the user resets zoom
        // to the host default, including when returning from a different Spotify origin.
        if (current - last).abs() < 0.001 {
            controller.SetZoomFactor(target)?;
            self.host_zoom.set(target);
        }
        Ok(())
    }

    unsafe fn clip_library(&self, window: HWND, width: i32, height: i32, clip: [i32; 5]) -> Result<()> {
        let [rx, ry, left, right, bottom] = clip;
        let desired = (rx > 0 && ry > 0 && bottom < ry && (left < rx || right < rx))
            .then_some((width, height, clip));
        if desired == self.clip.get() { return Ok(()); }
        let region = if desired.is_some() {
            // Extend the rounded rectangle above the child to keep its upper edge
            // flush with the navigation bar. GDI's rounded lower/right boundaries
            // omit their final pixel, hence the extra pixel on those two edges.
            let rounded = CreateRoundRectRgn(-left, -2*ry, width+right+1, height+bottom+1, 2*rx, 2*ry);
            if rounded.is_invalid() { return Err(windows::core::Error::from_thread()); }
            let bounds = CreateRectRgn(0, 0, width, height);
            let joined = !bounds.is_invalid() && CombineRgn(Some(rounded), Some(rounded), Some(bounds), RGN_AND).0 != 0;
            if !bounds.is_invalid() { let _ = DeleteObject(bounds.into()); }
            if !joined {
                let _ = DeleteObject(rounded.into());
                return Err(windows::core::Error::from_thread());
            }
            Some(rounded)
        } else { None };
        if SetWindowRgn(window, region, true) == 0 {
            if let Some(region) = region { let _ = DeleteObject(region.into()); }
            return Err(windows::core::Error::from_thread());
        }
        // Ownership of the successful region transfers to Windows.
        self.clip.set(desired);
        Ok(())
    }

    unsafe fn layout(&self, placement: Option<(RECT, [i32; 5])>) -> Result<()> {
        let Some(window) = self.window.get() else {
            return Ok(());
        };
        let Some(browser) = self.browser.borrow().clone() else {
            return Ok(());
        };
        if !self.started.replace(true) {
            browser.web.Navigate(LIBRARY)?;
        }
        let Some((rect, clip)) = placement else {
            let _ = ShowWindow(window, SW_HIDE);
            return browser.controller.SetIsVisible(false);
        };
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        self.clip_library(window, width, height, clip)?;
        browser.controller.SetBounds(RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        })?;
        self.fit(&browser.controller, width)?;
        SetWindowPos(
            window,
            Some(HWND_TOP),
            rect.left,
            rect.top,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )?;
        browser.controller.NotifyParentWindowPositionChanged()?;
        browser.controller.SetIsVisible(true)?;
        Ok(())
    }

    fn update(self: &Rc<Self>, state: State) {
        self.state.set(state);
        unsafe { self.update_audio_target(); }
        if state == State::Ready {
            unsafe { self.apply_theme(); }
            unsafe { self.read_media(); }
        } else {
            self.clear_media();
        }
        unsafe { self.refresh_sleep(); }
        self.report();
    }

    fn report(&self) {
        let state = self.state.get();
        let (back, forward) = self
            .browser
            .borrow()
            .as_ref()
            .map_or((false, false), |browser| history(&browser.web));
        let snapshot = (state, back, forward);
        if self.last_sent.get() == Some(snapshot) {
            return;
        }
        let Some(view) = self.owner.upgrade().filter(|v| !v.closing.get()) else {
            return;
        };
        let Some(main) = view.browser.borrow().clone() else {
            return;
        };
        unsafe {
            if property(|out| main.web.Source(out)).as_deref() == Ok(APP_DOCUMENT)
                && main
                    .web
                    .PostWebMessageAsJson(&HSTRING::from(state.message(back, forward)))
                    .is_ok()
            {
                self.last_sent.set(Some(snapshot));
            }
        }
    }
}
