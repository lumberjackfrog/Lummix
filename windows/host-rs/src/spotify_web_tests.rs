use super::super as host;
use super::*;
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use webview2_com::ExecuteScriptCompletedHandler;
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetParent, GetTopWindow, GetWindowRect, PeekMessageW, TranslateMessage, MSG,
    PM_REMOVE, WS_OVERLAPPEDWINDOW,
};

#[test]
fn guest_zoom_uses_logical_width_and_preserves_roomy_layouts() {
    assert_eq!(fitted_zoom(1129, 1.5), 0.825);
    assert_eq!(fitted_zoom(1132, 1.5), 0.825);
    assert_eq!(fitted_zoom(1350, 1.5), 1.0);
    assert_eq!(fitted_zoom(1920, 1.75), 1.0);
    assert_eq!(fitted_zoom(2400, 2.0), 1.0);
    assert_eq!(fitted_zoom(2025, 1.5), 1.125);
    assert_eq!(fitted_zoom(2250, 1.5), 1.25);
    assert_eq!(fitted_zoom(3000, 2.0), 1.25);
    assert_eq!(fitted_zoom(380, 1.0), 0.8);
    assert_eq!(fitted_zoom(800, 0.0), 1.0);
}

#[test]
fn bounds_clip_to_the_client_and_scale_at_both_edges() {
    let area = Area::parse("1250,2500,5000,3333").unwrap();
    assert_eq!(
        area.rect((1600, 900)),
        Some(RECT {
            left: 200,
            top: 225,
            right: 1000,
            bottom: 525
        })
    );
    assert_eq!(
        area.rect((800, 450)),
        Some(RECT {
            left: 100,
            top: 113,
            right: 500,
            bottom: 262
        })
    );
    let over = Area::parse("9000,9990,6000,10000").unwrap();
    assert_eq!(
        over.rect((1600, 1000)),
        Some(RECT {
            left: 1440,
            top: 999,
            right: 1600,
            bottom: 1000
        })
    );
    assert!(area.rect((0, 900)).is_none());
    assert_eq!(area.clip((1600,900)),[0;5]);
    let cropped=Area::parse("1250,2500,5000,3333;125,222,50,100,111").unwrap();
    assert_eq!(cropped.rect((1600,900)),area.rect((1600,900)));
    assert_eq!(cropped.clip((1600,900)),[20,20,8,16,10]);
    for invalid in [
        "",
        "0,0,1",
        "0,0,1,1,1",
        "0,0,0,1",
        "0,10000,1,1",
        "0,0,1,10001",
        "0,0,1.0,1",
        "-1,0,1,1",
        " 0,0,1,1",
        "0,0,+2,1",
        "0,0,1,1;10,10,0,0",
        "0,0,1,1;10,10,11,0,0",
        "0,0,1,1;10,10,0,0,11",
    ] {
        assert!(Area::parse(invalid).is_none(), "{invalid}");
    }
}

#[test]
fn public_player_accounts_and_local_resources_have_separate_policies() {
    for uri in [
        "https://open.spotify.com/",
        "https://open.spotify.com:443/collection",
        "https://accounts.spotify.com/login",
        "https://www.spotify.com/signup",
        "https://consent.spotify.com/",
    ] {
        assert!(player_page(uri), "{uri}");
    }
    for uri in [
        "https://example.org/",
        "https://spotify.com.example.org/",
        "https://accounts.spotify.com.example.org/",
        "https://static.scdn.co/image",
        "https://www.google.com/recaptcha/",
        "blob:https://open.spotify.com/id",
        "about:blank",
        "about:srcdoc",
    ] {
        assert!(!player_page(uri), "{uri}");
    }
    for uri in [
        "http://open.spotify.com/",
        "https://open.spotify.com:444/",
        "https://open.spotify.com@evil.example/",
        "https://open.spotify.com\\@evil.example/",
        "https://localhost/",
        "https://mixer.localhost/",
        "https://mixer.local/",
        "https://router.home.arpa/",
        "https://mixer/",
        "https://127.0.0.1/",
        "https://[::1]/",
        "https://2130706433/",
        "http://127.0.0.1:41835/api",
        "file:///C:/Windows/",
        "data:text/html,hello",
        "javascript:void(0)",
        "spotify:collection",
        "//open.spotify.com",
    ] {
        assert!(
            !player_page(uri) && !frame_page(uri) && https_host(uri).is_none(),
            "{uri}"
        );
    }
    assert!(frame_page("about:blank"));
    assert!(frame_page("about:srcdoc"));
    assert!(frame_page("https://www.google.com/recaptcha/"));
    assert!(https_host("https://i.scdn.co/image/test").is_some());
}

#[test]
fn status_exposes_only_state_reason_and_history() {
    let message: serde_json::Value =
        serde_json::from_str(&State::Blocked("external").message(true, false)).unwrap();
    assert_eq!(
        message,
        serde_json::json!({"type":"spotify-web","state":"blocked","reason":"external","canBack":true,"canForward":false})
    );
    assert!(!State::Ready.message(false, true).contains("reason"));
    let pane = Pane::default();
    assert!(pane.area.get().is_none() && pane.current.borrow().is_none());
}

fn pump_until(label: &str, predicate: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(18);
    let mut message = MSG::default();
    while !predicate() {
        assert!(
            Instant::now() < until,
            "Evergreen fixture timed out while {label}"
        );
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

unsafe fn script(web: &ICoreWebView2, javascript: &str) -> serde_json::Value {
    let response = Rc::new(RefCell::new(None));
    let output = response.clone();
    let callback = ExecuteScriptCompletedHandler::create(Box::new(move |result, value| {
        *output.borrow_mut() = Some(if result.is_ok() {
            value
        } else {
            String::from("null")
        });
        Ok(())
    }));
    web.ExecuteScript(&HSTRING::from(javascript), &callback)
        .unwrap();
    pump_until("executing fixture script", || response.borrow().is_some());
    serde_json::from_str(&response.take().unwrap()).unwrap()
}

unsafe fn send(web: &ICoreWebView2, command: &str) {
    script(
        web,
        &format!("document.getElementById('canvas').contentWindow.fixtureSend('spotify-web:{command}'); true"),
    );
}

struct Fixture {
    hwnd: HWND,
    token: *mut c_void,
}

thread_local! {
    static SLEEP_EVENTS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    static OFFLINE: Cell<bool> = const { Cell::new(false) };
    static HITS: RefCell<Option<Rc<Cell<i32>>>> = const { RefCell::new(None) };
}

impl Fixture {
    unsafe fn open(loader: &Path, profile: &Path, assets: &Path) -> Self {
        OFFLINE.set(true);
        extern "C" fn callback(event: u32, _: *const u16, _: *const u16, detail: u32) -> i32 {
            if event == host::PLAYER_SLEEP {
                SLEEP_EVENTS.with(|events| events.borrow_mut().push(detail));
            }
            0
        }
        let wide = |path: &Path| {
            path.as_os_str()
                .encode_wide()
                .chain([0])
                .collect::<Vec<_>>()
        };
        let loader = wide(loader);
        let assets = wide(assets);
        let profile = wide(profile);
        // This fixture HWND is never shown or focused and owns an isolated user data folder.
        let hwnd = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            w!("Lummix isolated guest fixture"),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            800,
            600,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let mut token = null_mut();
        assert!(
            host::lummix_webview_start(
                hwnd,
                loader.as_ptr(),
                profile.as_ptr(),
                assets.as_ptr(),
                Some(callback),
                &mut token
            ) >= 0
        );
        let fixture = Self { hwnd, token };
        let view = fixture.view();
        pump_until("opening the isolated Studio", || {
            host::document_source(token).as_deref() == Some(APP_DOCUMENT)
        });
        let main = view.browser.borrow().as_ref().unwrap().web.clone();
        pump_until("loading the trusted test document", || {
            script(&main, "typeof document.getElementById('canvas')?.contentWindow?.fixtureSend === 'function'") == true
        });
        assert!(host::lummix_webview_visible(token, 0) >= 0);
        fixture
    }

    unsafe fn view(&self) -> &Rc<View> {
        &*self.token.cast::<Rc<View>>()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        OFFLINE.set(false);
        unsafe {
            host::lummix_webview_close(self.token);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe fn current(view: &View) -> Option<Browser> {
    view.spotify
        .current
        .borrow()
        .as_ref()?
        .browser
        .borrow()
        .clone()
}

const FIXTURE_COVER: &str = "data:image/jpeg;base64,/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAACAAIBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAABv/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8ADv/Z";

pub(super) unsafe fn prepare_offline_guest(session: &Session, web: &ICoreWebView2) {
    if !OFFLINE.get() { return; }
    let view=session.owner.upgrade().unwrap();
    let main=view.browser.borrow().as_ref().unwrap().web.clone();
    let hits=intercept_offline_guest(&view,&main,web);
    HITS.with(|slot| *slot.borrow_mut()=Some(hits));
}

unsafe fn intercept_offline_guest(view: &View, main: &ICoreWebView2, guest: &ICoreWebView2) -> Rc<Cell<i32>> {
    view.spotify.current.borrow().as_ref().unwrap().media.offline_cover.set(Some(|url| {
        (url == "https://i.scdn.co/image/FixtureCover").then(|| FIXTURE_COVER.into())
    }));
    let env = main.cast::<ICoreWebView2_2>().unwrap().Environment().unwrap();
    let hits = Rc::new(Cell::new(0));
    let responses = hits.clone();
    // Attach before first exposure. The fixture serves no external resources or accounts.
    guest.add_WebResourceRequested(&WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            let uri = property(|out| args.Request()?.Uri(out))?;
            if uri == "https://i.scdn.co/image/FixtureCover" {
                let response = env.CreateWebResourceResponse(None, 204, w!("No Content"), w!("Cache-Control: no-store"))?;
                args.SetResponse(&response)?;
            } else if player_page(&uri) {
                let stream = SHCreateMemStream(Some(b"<!doctype html><meta charset=utf-8><link rel=icon href='data:,'><title>Offline Spotify pane fixture</title>")).unwrap();
                let response = env.CreateWebResourceResponse(&stream, 200, w!("OK"), w!("Content-Type: text/html\r\nCache-Control: no-store"))?;
                args.SetResponse(&response)?;
                responses.set(responses.get() + 1);
            }
        }
        Ok(())
    })), &mut 0).unwrap();
    hits
}

unsafe fn renderer_pids(environment: &ICoreWebView2Environment8) -> BTreeSet<i32> {
    let processes = environment.GetProcessInfos().unwrap();
    let mut count = 0;
    processes.Count(&mut count).unwrap();
    let mut renderers = BTreeSet::new();
    for index in 0..count {
        let process = processes.GetValueAtIndex(index).unwrap();
        let mut kind = COREWEBVIEW2_PROCESS_KIND::default();
        process.Kind(&mut kind).unwrap();
        if kind != COREWEBVIEW2_PROCESS_KIND_RENDERER { continue; }
        let mut pid = 0;
        process.ProcessId(&mut pid).unwrap();
        renderers.insert(pid);
    }
    renderers
}

unsafe fn exercise_release_reopen(fixture: &Fixture) {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    let view = fixture.view();
    let main = view.browser.borrow().as_ref().unwrap().web.clone();
    let environment = main.cast::<ICoreWebView2_2>().unwrap().Environment().unwrap()
        .cast::<ICoreWebView2Environment8>().unwrap();
    assert!(view.spotify.current.borrow().is_none());
    let studio = renderer_pids(&environment);
    assert!(!studio.is_empty());
    println!("Isolated explicit-release fixture: Studio-only renderer PIDs {studio:?}");
    let open = || {
        assert!(host::lummix_webview_visible(fixture.token, 0) >= 0);
        send(&main, "show:1000,2500,5000,5000");
        pump_until("creating the parked replacement guest", || current(view).is_some());
        let browser = current(view).unwrap();
        let hits = HITS.with(|slot| slot.borrow().clone().unwrap());
        assert!(host::lummix_webview_visible(fixture.token, 1) >= 0);
        pump_until("opening the offline official-origin library", || {
            view.spotify.current.borrow().as_ref().unwrap().state.get() == State::Ready
        });
        assert!(hits.get() > 0);
        browser
    };
    let guest = open();
    let guest_hwnd = view.spotify.current.borrow().as_ref().unwrap().window.get().unwrap();
    let main_nonce = script(&main, "window.releaseStudioNonce=crypto.randomUUID()");
    script(&guest.web, "window.releaseGuestState=['queued B','queued A'];document.cookie='manual_reopen=present; Max-Age=600; Secure; SameSite=Lax';true");
    let before = renderer_pids(&environment);
    let added: Vec<_> = before.difference(&studio).copied().collect();
    assert_eq!(added.len(), 1, "opening only the isolated guest should add one renderer: {before:?}");
    let guest_pid = added[0];
    println!("Only the Spotify fixture was opened: new renderer PID {guest_pid}");
    // Query-only access to the verified fixture renderer distinguishes actual exit from
    // removal from WebView2's frame list. No process state is changed by this observation.
    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, guest_pid as u32);
    assert!(!handle.is_null());
    let handle = OwnedHandle::from_raw_handle(handle);
    let exited = || {
        let mut code = 0;
        assert_ne!(GetExitCodeProcess(handle.as_raw_handle(), &mut code), 0);
        code != windows_sys::Win32::Foundation::STILL_ACTIVE as u32
    };
    assert!(!exited());

    let close_started = Instant::now();
    send(&main, "close");
    pump_until("releasing the selected web guest", || view.spotify.current.borrow().is_none());
    assert!(!windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(guest_hwnd)).as_bool());
    assert!(guest.controller.IsVisible(&mut BOOL::default()).is_err());
    drop(guest);
    // Resizing, parking, restoring and ordinary history controls cannot recreate a closed guest.
    host::lummix_webview_resize(fixture.token, 1000, 650);
    host::lummix_webview_visible(fixture.token, 0);
    host::lummix_webview_visible(fixture.token, 1);
    send(&main, "park");
    send(&main, "reload");
    assert!(current(view).is_none());
    let after = loop {
        let snapshot = renderer_pids(&environment);
        if (!snapshot.contains(&guest_pid) && exited()) || close_started.elapsed() >= Duration::from_secs(5) {
            break snapshot;
        }
        let next = Instant::now() + Duration::from_millis(100);
        pump_until("waiting for renderer cleanup", || Instant::now() >= next);
    };
    let cleanup_ms = close_started.elapsed().as_millis();
    let process_exited = exited();
    assert!(studio.is_subset(&after));
    assert!(!after.contains(&guest_pid) && process_exited, "the isolated Spotify renderer should exit after explicit release");
    assert_eq!(script(&main, "window.releaseStudioNonce"), main_nonce);

    let reopened = open();
    assert_eq!(property(|ptr| reopened.web.Source(ptr)).as_deref(), Ok("https://open.spotify.com/collection"));
    assert_eq!(script(&reopened.web, "document.cookie.split('; ').includes('manual_reopen=present')"), true);
    assert_eq!(script(&reopened.web, "typeof window.releaseGuestState"), "undefined");
    let profile = reopened.web.cast::<ICoreWebView2_13>().unwrap().Profile().unwrap();
    assert_eq!(property(|ptr| profile.ProfileName(ptr)).as_deref(), Ok("LummixSpotify"));
    let final_pids = renderer_pids(&environment);
    assert!(final_pids.len() > studio.len());
    println!("Evergreen explicit close/reopen: renderer counts before={} closed={} reopened={}; guest PID {} absent_from_environment={} windows_process_exited={} observed_after={}ms; Studio renderers and document survived, original guest HWND/controller gone, reopened library retained the named-profile test cookie and discarded the guest-only queue.",
        before.len(), after.len(), final_pids.len(), guest_pid, !after.contains(&guest_pid), process_exited, cleanup_ms);
    send(&main, "close");
    pump_until("closing the reopened controller", || view.spotify.current.borrow().is_none());
    assert!(host::lummix_webview_visible(fixture.token, 0) >= 0);
}

unsafe fn exercise_sleep(fixture: &Fixture, main: &ICoreWebView2, web: &ICoreWebView2, requests: &Cell<i32>) {
    let view = fixture.view();
    let session = view.spotify.current.borrow().clone().unwrap();
    let runtime = web.cast::<ICoreWebView2_3>().unwrap();
    let suspended = || {
        let mut flag = BOOL::default();
        runtime.IsSuspended(&mut flag).unwrap();
        flag.as_bool()
    };
    let visible = |yes| assert!(host::lummix_webview_visible(fixture.token, i32::from(yes)) >= 0);
    let delay = Duration::from_millis(180);
    session.sleep.test_delay.set(Some(delay));
    let check_awake = |reason: &str| {
        let until = Instant::now() + delay * 2;
        pump_until("keeping an ineligible player awake", || {
            assert!(!suspended(), "unexpected suspension during {reason}");
            Instant::now() >= until
        });
    };
    let unchanged = r#"[window.documentMarker, window.fixtureQueue, document.querySelector('input').value, location.href, history.length]"#;
    script(web, r#"(() => {
        document.body.innerHTML = '<aside data-testid="now-playing-bar"><a href="/track/0123456789012345678901">Fixture</a><button aria-label="Play" data-testid="control-button-playpause">Play</button><div data-testid="playback-progressbar"><input type="range" aria-label="Change progress" max="201000" value="45321"></div></aside>';
        window.documentMarker = crypto.randomUUID();
        window.fixtureQueue = ['manually queued B', 'manually queued A', 'playlist next'];
        navigator.mediaSession.playbackState = 'paused';
    })(); true"#);
    let original = script(web, unchanged);
    let hits = requests.get();
    let document = session.navigation.get();
    assert!(!view.spotify.sleep_enabled.get());
    visible(false);
    check_awake("disabled setting");
    visible(true);
    send(main, "sleep:on");
    pump_until("enabling sleep without allocating a new guest", || view.spotify.sleep_enabled.get());
    send(main, "park");
    check_awake("foreground parked");
    send(main, "show:1000,2500,5000,5000");

    // A real muted media element is inaudible to WebView2 but still advances playback.
    // Generate a one-second PCM file locally and loop it without output or network access.
    script(web, r#"(() => {
        const data = new Uint8Array(44 + 16000);
        const header = new DataView(data.buffer);
        const tag = (at, value) => { for (let i=0; i<value.length; ++i) data[at+i] = value.charCodeAt(i); };
        tag(0,'RIFF'); header.setUint32(4,data.length-8,true); tag(8,'WAVE'); tag(12,'fmt ');
        header.setUint32(16,16,true); header.setUint16(20,1,true); header.setUint16(22,1,true);
        header.setUint32(24,8000,true); header.setUint32(28,16000,true);
        header.setUint16(32,2,true); header.setUint16(34,16,true); tag(36,'data'); header.setUint32(40,16000,true);
        const media = document.createElement('audio'); media.muted = true; media.loop = true;
        media.src = URL.createObjectURL(new Blob([data],{type:'audio/wav'}));
        document.body.append(media); media.play().catch(() => {});
    })();true"#);
    pump_until("advancing actual muted media in Evergreen", || {
        script(web, "!!document.querySelector('audio')?.currentTime && !document.querySelector('audio').paused") == true
    });
    let mut audible = BOOL::default();
    web.cast::<ICoreWebView2_8>().unwrap().IsDocumentPlayingAudio(&mut audible).unwrap();
    assert!(!audible.as_bool(), "the deliberately muted fixture should be silent");
    visible(false);
    println!("Muted fixture after hide: {}", script(web, "(()=>{const a=document.querySelector('audio');return [a.paused,a.readyState,a.currentTime,a.networkState,navigator.mediaSession.playbackState]})()"));
    check_awake("muted playback");
    assert!(!session.sleep.armed());
    visible(true);
    script(web, "(()=>{const a=document.querySelector('audio');a.pause();URL.revokeObjectURL(a.src);a.remove();})();true");

    // An attached MediaSource with no segments has a real URL but no playable future data.
    script(web, r#"(() => {
        window.pendingStream = new MediaSource();
        const media = document.createElement('audio'); media.muted = true; media.preload = 'auto';
        media.src = URL.createObjectURL(window.pendingStream);
        document.body.append(media); media.load();
    })();true"#);
    pump_until("creating a real starved media source", || {
        script(web, "window.pendingStream.readyState==='open' && !!document.querySelector('audio').currentSrc && document.querySelector('audio').readyState===0") == true
    });
    visible(false);
    println!("Starved fixture after hide: {}", script(web, "(()=>{const a=document.querySelector('audio');return [a.paused,a.readyState,!!a.currentSrc,a.preload,navigator.mediaSession.playbackState]})()"));
    check_awake("starved media");
    assert!(!session.sleep.armed());
    visible(true);
    script(web, "(()=>{const a=document.querySelector('audio');URL.revokeObjectURL(a.src);a.remove();delete window.pendingStream;})();true");

    // Every ineligible condition gets a fresh minimized cycle through the shipping ABI.
    for (name, set, clear) in [
        ("playing", "navigator.mediaSession.playbackState='playing'", "navigator.mediaSession.playbackState='paused'"),
        ("starting playback", "document.querySelector('button').ariaLabel='Pause'", "document.querySelector('button').ariaLabel='Play'"),
        ("loading", "document.querySelector('aside').ariaBusy='true'", "document.querySelector('aside').ariaBusy='false'"),
        ("ad", "document.querySelector('aside').insertAdjacentHTML('beforeend','<span data-testid=ad-break></span>')", "document.querySelector('[data-testid=ad-break]').remove()"),
        ("sign-in", "document.body.insertAdjacentHTML('beforeend','<dialog open>Login</dialog>')", "document.querySelector('dialog').remove()"),
        ("unknown track", "document.querySelector('a').href='/login'", "document.querySelector('a').href='/track/0123456789012345678901'"),
        ("unrelated album", "document.querySelector('a').href='/album/0123456789012345678901'", "document.querySelector('a').href='/track/0123456789012345678901'"),
        ("unconfirmed localized transport", "document.querySelector('button').ariaLabel='Reproducir'; navigator.mediaSession.playbackState='none'", "document.querySelector('button').ariaLabel='Play'; navigator.mediaSession.playbackState='paused'"),
    ] {
        script(web, &format!("{set};true"));
        visible(false);
        check_awake(name);
        assert!(!session.sleep.armed(), "ineligible case armed: {name}");
        visible(true);
        script(web, &format!("{clear};true"));
    }

    // The signed-in web player can link its song title to /album/ and the artist
    // to /artist/. An unrelated album or an ordinary album-title label is insufficient.
    script(web, r#"(() => {
        const title = document.querySelector('aside a');
        title.href='/album/0123456789012345678901'; title.textContent='First fixture song';
        const region=document.createElement('div'); region.setAttribute('role','region');
        title.before(region); region.append(title);
        region.insertAdjacentHTML('beforeend','<a href="/artist/0123456789012345678902">Fixture artist</a>');
        region.ariaLabel='Now playing: Unrelated song by Fixture artist';
        navigator.mediaSession.metadata=null;
    })();true"#);
    visible(false);
    check_awake("album link in an unrelated named region");
    assert!(!session.sleep.armed());
    if std::env::var_os("LUMMIX_WEB_SLEEP_DIAGNOSTICS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        assert!(SLEEP_EVENTS.with(|events| events.borrow().contains(&12)), "missing fixed title diagnostic");
    }
    visible(true);

    script(web, "document.querySelector('[role=region]').ariaLabel='Now playing: First fixture song by Fixture artist';true");
    visible(false);
    pump_until("recognizing the actual signed-in album/artist region structure", || session.sleep.armed());
    script(web, r#"(() => {
        const region=document.querySelector('[role="region"]');
        const title=region.querySelector('a').firstChild;
        title.data='Second fixture song'; region.ariaLabel='Now playing: Second fixture song by Fixture artist';
        title.data='First fixture song'; region.ariaLabel='Now playing: First fixture song by Fixture artist';
    })();true"#);
    let title_changed = Instant::now();
    pump_until("invalidating a same-album title change and return between samples", || {
        assert!(!suspended());
        title_changed.elapsed() > delay + Duration::from_millis(35)
    });
    pump_until("suspending after the full new album-title pause interval", suspended);
    visible(true);
    assert!(!suspended());
    assert_eq!(script(web, unchanged), original);

    script(web, "document.querySelector('[role=region]').removeAttribute('aria-label'); document.querySelector('aside a').dataset.testid='context-item-link';true");
    visible(false);
    pump_until("recognizing Spotify's official album-linked song-title marker", suspended);
    visible(true);
    script(web, "document.querySelector('aside a').removeAttribute('data-testid'); navigator.mediaSession.metadata=new MediaMetadata({title:'First fixture song'});true");
    visible(false);
    pump_until("recognizing an album link corroborated by the current Media Session title", suspended);
    visible(true);
    script(web, "navigator.mediaSession.metadata=null; document.querySelector('aside a').href='/track/0123456789012345678901';true");

    script(web, r#"document.querySelector('button').ariaLabel='Reproducir';
        document.querySelector('input').ariaLabel='Cambiar progreso';
        document.querySelector('aside').insertAdjacentHTML('beforeend','<span hidden data-testid="ad-slot">Unused ad slot</span><audio hidden preload="metadata"></audio>');true"#);
    visible(false);
    pump_until("suspending the explicitly paused localized player", suspended);
    visible(true);
    assert!(!suspended());
    script(web, "document.querySelector('button').ariaLabel='Play'; document.querySelector('input').ariaLabel='Change progress';true");

    // Catch a silent transition away from Play and back between the two native samples.
    visible(false);
    pump_until("confirming the first positive pause", || session.sleep.armed());
    script(web, "const b=document.querySelector('button'); b.ariaLabel='Pause'; b.ariaLabel='Play'; true");
    let before = Instant::now();
    pump_until("invalidating the interrupted pause window", || {
        assert!(!suspended());
        before.elapsed() > delay + Duration::from_millis(35)
    });
    pump_until("waiting for Evergreen to confirm suspension", suspended);
    visible(true);
    assert!(!suspended());
    assert_eq!(script(web, unchanged), original);
    assert_eq!(session.navigation.get(), document);
    assert_eq!(requests.get(), hits);
    assert!(SLEEP_EVENTS.with(|events| events.borrow().ends_with(&[0, 1, 2])));

    // Restoring a parked guest also resumes immediately with no controller recreation.
    send(main, "park");
    visible(false);
    pump_until("suspending with the Spotify surface parked", suspended);
    visible(true);
    assert!(!suspended());
    assert_eq!(script(web, unchanged), original);
    send(main, "show:1000,2500,5000,5000");

    // Dispatch one STA message at a time so restore wins after TrySuspend was issued,
    // before its asynchronous completion can mark the now-visible guest asleep.
    visible(false);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !session.sleep.suspending() {
        assert!(Instant::now() < deadline, "never observed an outstanding TrySuspend request");
        let mut msg = MSG::default();
        if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    visible(true);
    check_awake("restore with pending native suspension");
    assert_eq!(script(web, unchanged), original);

    visible(false);
    pump_until("suspending before opt-out", suspended);
    send(main, "sleep:off");
    pump_until("waking the hidden guest immediately on opt-out", || !view.spotify.sleep_enabled.get() && !suspended());
    let memory = web.cast::<ICoreWebView2_19>().unwrap();
    let mut target = COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL::default();
    memory.MemoryUsageTargetLevel(&mut target).unwrap();
    println!("Quiet, still-hidden Spotify guest after opting out of sleep: memory target {}", target.0);
    assert_eq!(target, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, "quiet hidden guest lost its background target on Resume");
    check_awake("disabled after suspension");
    visible(true);
    assert_eq!(script(web, unchanged), original);
    assert_eq!(requests.get(), hits);
    println!("Paused guest: Evergreen confirmed in-place suspension and wake; offline playlist URL, document nonce, edited queue, 45.321s timeline and navigation count survived. Verified semantic album/artist region, official context title, matching Media Session title, same-album character-data change and return, unrelated album rejection, localized pause, muted playback, starved MediaSource, ad, sign-in and restore races.");
}

unsafe fn exercise_media(fixture: &Fixture, main: &ICoreWebView2, web: &ICoreWebView2) {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, TcpStream};
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let (_listener, port) = crate::xsoverlay_http::open_with_wrist_verifier(assets, 0, 1, |_| None, Ipv4Addr::LOCALHOST, |key| key == "isolated-wrist").unwrap();
    let http = move |method: &str, path: &str, extra: &str, body: &str| {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        write!(stream,"{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:41839\r\n{extra}\r\n{body}").unwrap();
        let mut result = String::new();
        stream.read_to_string(&mut result).unwrap();
        result
    };
    let request = |headers| http("GET","/web-media",headers,"");
    let wrist = || -> serde_json::Value {
        let reply = request("X-Lummix-Panel: 1\r\n");
        assert!(reply.starts_with("HTTP/1.1 200"));
        serde_json::from_str(reply.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    assert!(request("").starts_with("HTTP/1.1 403"));
    assert!(request("Origin: https://open.spotify.com\r\nX-Lummix-Panel: 1\r\n").starts_with("HTTP/1.1 403"));
    script(main, "chrome.webview.addEventListener('message', e=>{if(e.data.type==='spotify-web-media')window.testMedia=e.data});true");
    script(web, r#"navigator.mediaSession.metadata=new MediaMetadata({title:'First song',artist:'Artist',album:'Album',artwork:[{src:'https://i.scdn.co/image/FixtureCover',sizes:'300x300'}]});
        navigator.mediaSession.playbackState='playing';document.title='First song';true"#);
    pump_until("delivering Media Session artwork to Studio and wrist", || {
        script(main, "window.testMedia?.artwork||''") == FIXTURE_COVER
    });
    let first = wrist();
    assert_eq!(first["media"], script(main,"window.testMedia"));
    assert_eq!(first["media"]["title"], "First song");
    assert_eq!(first["media"]["playing"], true);
    script(web, r#"document.body.insertAdjacentHTML('beforeend','<aside data-testid="now-playing-bar"><a href="/track/0123456789012345678901">Second song</a><a href="/artist/0123456789012345678902">Second artist</a><button data-testid="control-button-playpause" aria-label="Play"></button></aside>');
        document.title='Second song';true"#);
    pump_until("selecting a changed visible song without the previous cover", || {
        script(main, "window.testMedia?.title==='Second song' && window.testMedia.artist==='Second artist' && !window.testMedia.playing && !window.testMedia.artwork && !window.testMedia.album")==true
    });
    assert_eq!(wrist()["media"],script(main,"window.testMedia"));
    script(web,r#"(()=>{
        const bar=document.querySelector('aside'),toggle=bar.querySelector('button');
        bar.insertAdjacentHTML('beforeend','<div data-testid="playback-progressbar"><input type="range" min="0" max="200000" value="0"></div>');
        toggle.onclick=()=>setTimeout(()=>{toggle.ariaLabel=toggle.ariaLabel==='Play'?'Pause':'Play'},65);
        for(const [id,title] of [['skip-back','Third song'],['skip-forward','Fourth song']]){
            const b=document.createElement('button'); b.dataset.testid='control-button-'+id;
            b.onclick=()=>setTimeout(()=>bar.querySelector('a').textContent=title,65);bar.append(b);
        }
        document.title='Controls enabled';
    })();true"#);
    pump_until("reading visible button capabilities",||script(main,"window.testMedia?.canStop && window.testMedia.canNext && window.testMedia.canPrevious")==true);
    let panel_headers="X-Lummix-Panel: 1\r\n";
    let issued=http("GET","/controls?web-transport=1",panel_headers,"");
    let transport_token: serde_json::Value=serde_json::from_str(issued.split_once("\r\n\r\n").unwrap().1).unwrap();
    let post=|action,revision,token:&str|{
        let body=serde_json::json!({"webTransport":action,"revision":revision}).to_string();
        http("POST","/controls",&format!("{panel_headers}Origin: http://127.0.0.1:41839\r\nX-Lummix-Web-Transport: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",body.len()),&body)
    };
    let token=transport_token["token"].as_str().unwrap();
    // The visually clipped accessible input is separate from Spotify's visible rail.
    // Only a genuine, controller-local pointer write changes this fixture's player model.
    script(web,r#"(() => {
        const bar=document.querySelector('aside');
        bar.insertAdjacentHTML('beforeend','<div id="volume-rail" data-testid="volume-bar" style="position:fixed;top:12px;left:18px;width:200px;height:20px;background:#555"><label style="position:absolute;clip-path:inset(50%);width:1px;height:1px;overflow:hidden">Change volume<input type="range" max="1" min="0" step="0.01" value="0.2" aria-label="Change volume"></label></div>');
        const rail=document.getElementById('volume-rail'); window.trustedVolumeWrites=[];
        rail.addEventListener('pointerdown',e=>{ if(!e.isTrusted)return;
            const box=rail.getBoundingClientRect(), v=Math.max(0,Math.min(100,Math.round(100*(e.clientX-box.left)/box.width)));
            window.trustedVolumeWrites.push(v);setTimeout(()=>{rail.querySelector('input').value=String(v/100)},65);
        }); document.title='Personal volume available';
    })();true"#);
    pump_until("reading official range independently of the mix",||wrist()["playerVolume"]==20 && wrist()["playerVolumeStep"]==1);
    let receipt=http("GET","/controls?web-transport=1","X-Lummix-Panel: 1\r\nX-Lummix-Wrist-Proof: isolated-wrist\r\n","");
    let receipt:serde_json::Value=serde_json::from_str(receipt.split_once("\r\n\r\n").unwrap().1).unwrap();
    let set_volume=|percent,revision:u64|{
        let body=serde_json::json!({"playerVolume":percent,"volumeRevision":revision}).to_string();
        http("POST","/controls",&format!("{panel_headers}Origin: http://127.0.0.1:41839\r\nX-Lummix-Web-Transport: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",receipt["token"].as_str().unwrap(),body.len()),&body)
    };
    for changes in [&[0][..], &[15,63][..], &[100][..]] {
        let version=wrist()["volumeRevision"].as_u64().unwrap();
        for &v in changes { assert!(set_volume(v,version).starts_with("HTTP/1.1 202")); }
        let mut msg=MSG::default();
        while PeekMessageW(&mut msg,Some(fixture.hwnd),crate::desktop::WRIST_VOLUME,crate::desktop::WRIST_VOLUME,PM_REMOVE).as_bool() {
            host::wrist_volume(fixture.token,msg.wParam.0);
        }
        let expected=*changes.last().unwrap();
        pump_until("confirming genuine guest volume input and delayed independent readback",||wrist()["playerVolume"]==expected);
        assert_eq!(script(web,"document.querySelector('[data-testid=playback-progressbar] input').value"),"0");
    }
    assert_eq!(script(web,"window.trustedVolumeWrites"),serde_json::json!([0,63,100]));
    script(web,"document.querySelector('#volume-rail input').step='0.1';document.title='Coarse official range';true");
    pump_until("reading a changed official range increment",||wrist()["playerVolumeStep"]==10);
    let version=wrist()["volumeRevision"].as_u64().unwrap();
    assert!(set_volume(12,version).starts_with("HTTP/1.1 202"));
    let mut msg=MSG::default();
    assert!(PeekMessageW(&mut msg,Some(fixture.hwnd),crate::desktop::WRIST_VOLUME,crate::desktop::WRIST_VOLUME,PM_REMOVE).as_bool());
    host::wrist_volume(fixture.token,msg.wParam.0);
    pump_until("confirming snapped provider level and published step",||wrist()["playerVolume"]==10 && wrist()["playerVolumeStep"]==10);
    assert_eq!(script(web,"window.trustedVolumeWrites.at(-1)"),10);
    script(web,"document.getElementById('volume-rail').remove();document.title='Personal volume unavailable';true");
    pump_until("withdrawing a removed personal volume control",||wrist()["playerVolume"].is_null());
    assert!(post("next",0,"wrong").starts_with("HTTP/1.1 403"));
    assert!(post("next",0,token).starts_with("HTTP/1.1 409"));
    for (action,check) in [("toggle","window.testMedia.playing"),("previous","window.testMedia.title==='Third song'"),
                          ("next","window.testMedia.title==='Fourth song'"),("stop","!window.testMedia.playing")] {
        let before=wrist();
        let revision=before["revision"].as_u64().unwrap();
        let path=format!("/web-media?since={revision}&palette={}&wait=1",before["colorRevision"].as_u64().unwrap());
        let waiting=std::thread::spawn(move ||http("GET",&path,"X-Lummix-Panel: 1\r\n",""));
        let began=Instant::now();
        assert!(post(action,before["transportRevision"].as_u64().unwrap(),token).starts_with("HTTP/1.1 202"));
        // The fixture uses a hidden STATIC owner; consume the posted notification with
        // the exact handler used by the production desktop window procedure.
        let mut msg=MSG::default();
        assert!(PeekMessageW(&mut msg,Some(fixture.hwnd),crate::desktop::WRIST_TRANSPORT,crate::desktop::WRIST_TRANSPORT,PM_REMOVE).as_bool());
        host::wrist_transport(fixture.token,msg.wParam.0);
        pump_until("observing scoped wrist transport",||script(main,check)==true);
        let notification=waiting.join().unwrap();
        assert!(notification.starts_with("HTTP/1.1 200"));
        let elapsed=began.elapsed();
        assert!(elapsed<Duration::from_millis(1400),"{action} missed its fast refresh: {elapsed:?}");
        println!("Authenticated wrist {action}: changed guest snapshot + wrist notification in {} ms (65 ms fixture UI delay).",elapsed.as_millis());
    }
    pump_until("returning the original wrist row after confirmed Stop",||wrist()["media"].is_null());
    send(main,"transport:toggle");
    pump_until("returning the wrist to a resumed Web track",||script(main,"window.testMedia.playing")==true);
    assert_eq!(wrist()["media"]["title"], "Fourth song");
    script(web,"history.replaceState(null,'','/login');true");
    pump_until("clearing the wrist and Studio outside the player", || {
        script(main,"window.testMedia?.state==='unavailable'")==true
    });
    assert!(wrist()["media"].is_null());
    script(web,"document.querySelector('aside').remove();navigator.mediaSession.metadata=null;navigator.mediaSession.playbackState='none';history.replaceState(null,'','/collection');document.title='Offline Spotify pane fixture';true");
    println!("Offline Evergreen Media Session and visible bar reached trusted Studio and production wrist HTTP; stale covers cleared after skip and off-player navigation, cross-origin reads rejected.");
}

unsafe fn exercise(fixture: &Fixture, second_launch: bool, downloads: &Path) {
    let view = fixture.view();
    let main = view.browser.borrow().as_ref().unwrap().web.clone();
    assert!(view.spotify.current.borrow().is_none());
    script(&main, "history.replaceState(null,'','/?view=other');true");
    send(&main, "show:0,0,10000,10000");
    send(&main, "sleep:on");
    script(&main, "true");
    assert!(!view.spotify.sleep_enabled.get(), "only the exact Studio document can enable sleep");
    assert!(
        view.spotify.current.borrow().is_none(),
        "only the exact Studio document can allocate a guest"
    );
    script(
        &main,
        "history.replaceState(null,'','/?view=desktop&app=1');true",
    );
    send(&main, "library");
    send(&main, "reload");
    send(&main, "show:0,0,0,0");
    assert!(view.spotify.current.borrow().is_none());
    // Close the first request immediately, while Evergreen is still creating its controller.
    script(&main,"chrome.webview.postMessage('spotify-web:show:0,0,5000,5000');chrome.webview.postMessage('spotify-web:close');true");
    send(&main, "show:1000,2500,5000,5000");
    pump_until("creating the hidden guest", || current(view).is_some());
    let browser = current(view).unwrap();
    let scaled = browser
        .controller
        .cast::<ICoreWebView2Controller3>()
        .unwrap();
    scaled.SetShouldDetectMonitorScaleChanges(false).unwrap();
    scaled.SetRasterizationScale(1.5).unwrap();
    let started = || {
        view
            .spotify
            .current
            .borrow()
            .as_ref()
            .unwrap()
            .started
            .get()
    };
    assert!(started());
    send(&main, "park");
    pump_until("parking the guest", || view.spotify.area.get().is_none());
    assert!(started());

    let hits = HITS.with(|slot| slot.borrow().clone().unwrap());
    let settings = browser.web.Settings().unwrap();
    let mut allowed = BOOL::default();
    settings.AreHostObjectsAllowed(&mut allowed).unwrap();
    assert!(!allowed.as_bool());
    settings.IsWebMessageEnabled(&mut allowed).unwrap();
    assert!(!allowed.as_bool());
    let profile = browser
        .web
        .cast::<ICoreWebView2_13>()
        .unwrap()
        .Profile()
        .unwrap();
    assert_eq!(
        property(|out| profile.ProfileName(out)).as_deref(),
        Ok("LummixSpotify")
    );
    let mut private = BOOL::default();
    profile.IsInPrivateModeEnabled(&mut private).unwrap();
    assert!(!private.as_bool());
    let main_profile = main.cast::<ICoreWebView2_13>().unwrap().Profile().unwrap();
    assert_ne!(
        property(|out| main_profile.ProfileName(out)).unwrap(),
        "LummixSpotify"
    );
    pump_until("loading the official-origin fixture while parked", || {
        view.spotify.current.borrow().as_ref().unwrap().state.get()==State::Ready
    });
    let parked_hits=hits.get();
    assert!(parked_hits>0);
    host::lummix_webview_resize(fixture.token, 800, 600);
    host::lummix_webview_visible(fixture.token, 1);
    assert_eq!(hits.get(), parked_hits);
    send(&main, "show:1000,2500,5000,5000");
    let state = |state| view.spotify.current.borrow().as_ref().unwrap().state.get() == state;
    pump_until("completing the offline guest page", || state(State::Ready));
    assert!(hits.get() > 0);
    let source = || property(|out| browser.web.Source(out)).unwrap();
    assert_eq!(source(), "https://open.spotify.com/collection");
    let mut rect = RECT::default();
    browser.controller.Bounds(&mut rect).unwrap();
    assert_eq!(
        rect,
        RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 300
        }
    );
    let surface = view
        .spotify
        .current
        .borrow()
        .as_ref()
        .unwrap()
        .window
        .get()
        .unwrap();
    assert_eq!(GetParent(surface).unwrap(), fixture.hwnd);
    assert_eq!(GetTopWindow(Some(fixture.hwnd)).unwrap(), surface);
    let mut origin = POINT::default();
    assert!(ClientToScreen(fixture.hwnd, &mut origin).as_bool());
    GetWindowRect(surface, &mut rect).unwrap();
    assert_eq!((rect.left - origin.x, rect.top - origin.y), (80, 150));
    assert_eq!(script(&main, "window.fixtureEvents.at(-1).state"), "ready");
    if second_launch {
        assert_eq!(
            script(
                &browser.web,
                "document.cookie.includes('lummix_fixture=resume')"
            ),
            true
        );
    } else {
        exercise_media(fixture,&main,&browser.web);
        // Enumerating a key system requests no media license and performs no playback.
        script(
            &browser.web,
            r#"window.fixtureEme=null;
          navigator.requestMediaKeySystemAccess('com.widevine.alpha',
            ['audio/mp4; codecs="mp4a.40.2"', 'audio/webm; codecs="vorbis"'].map(contentType =>
              ({initDataTypes:['cenc'], audioCapabilities:[{contentType}], sessionTypes:['temporary']})))
            .then(access=>window.fixtureEme=access.getConfiguration().audioCapabilities[0].contentType)
            .catch(e=>window.fixtureEme=e.name);true"#,
        );
        pump_until("querying Widevine capability", || {
            script(&browser.web, "typeof window.fixtureEme === 'string'") == true
        });
        println!(
            "Evergreen guest Widevine audio capability: {}",
            script(&browser.web, "window.fixtureEme")
        );

        // The test observer also suppresses the action if the production handler regresses.
        let popup = Rc::new(Cell::new(None));
        let observed = popup.clone();
        browser
            .web
            .add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                    let args = args.unwrap();
                    let mut handled = BOOL::default();
                    args.Handled(&mut handled)?;
                    observed.set(Some(handled.as_bool()));
                    args.SetHandled(true)
                })),
                &mut 0,
            )
            .unwrap();
        script(
            &browser.web,
            "window.open('https://example.invalid/','_blank');true",
        );
        pump_until("rejecting a popup", || popup.get().is_some());
        assert_eq!(popup.get(), Some(true));
        assert!(state(State::Blocked("popup")));

        script(&browser.web, "window.fixtureGeo=null;navigator.geolocation.getCurrentPosition(()=>window.fixtureGeo=0,e=>window.fixtureGeo=e.code);true");
        pump_until("denying device access", || {
            script(&browser.web, "window.fixtureGeo") == 1
        });

        profile
            .SetDefaultDownloadFolderPath(&HSTRING::from(downloads.as_os_str()))
            .unwrap();
        let download = Rc::new(Cell::new(None));
        let observed = download.clone();
        browser
            .web
            .cast::<ICoreWebView2_4>()
            .unwrap()
            .add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(move |_, args| {
                    let args = args.unwrap();
                    let mut canceled = BOOL::default();
                    args.Cancel(&mut canceled)?;
                    observed.set(Some(canceled.as_bool()));
                    args.SetCancel(true)
                })),
                &mut 0,
            )
            .unwrap();
        script(&browser.web,"const link=document.createElement('a');link.download='fixture.txt';link.href='data:text/plain,Offline';document.body.appendChild(link);link.click();true");
        pump_until("canceling a download", || download.get().is_some());
        assert_eq!(download.get(), Some(true));
        pump_until("releasing the canceled download's temporary file", || {
            std::fs::read_dir(downloads).unwrap().next().is_none()
        });
        assert_eq!(
            script(
                &browser.web,
                "document.cookie.includes('lummix_fixture=resume')"
            ),
            false
        );
        script(
            &browser.web,
            "document.cookie='lummix_fixture=resume; Max-Age=600; Secure; SameSite=Lax';true",
        );
        browser
            .web
            .Navigate(w!("https://open.spotify.com/playlist/fixture"))
            .unwrap();
        pump_until("opening the offline playlist", || {
            state(State::Ready) && source().ends_with("/playlist/fixture")
        });
        let before = hits.get();
        let document = view
            .spotify
            .current
            .borrow()
            .as_ref()
            .unwrap()
            .navigation
            .get();
        send(&main, "library");
        // Park/reopen forms a barrier on the same Studio bridge. An old Library button must
        // never replace the live player document, even if a stale copy of the UI posts it.
        send(&main, "park");
        pump_until("parking after an obsolete command", || {
            view.spotify.area.get().is_none()
        });
        send(&main, "show:1000,2500,5000,5000");
        pump_until("resuming the same playlist", || {
            view.spotify.area.get().is_some()
        });
        assert!(source().ends_with("/playlist/fixture"));
        assert_eq!(
            view.spotify
                .current
                .borrow()
                .as_ref()
                .unwrap()
                .navigation
                .get(),
            document
        );
        assert_eq!(hits.get(), before);
        assert!(history(&browser.web).0);
        exercise_sleep(fixture, &main, &browser.web, &hits);
        send(&main, "back");
        pump_until("going back", || {
            state(State::Ready) && source().ends_with("/collection") && history(&browser.web).1
        });
        send(&main, "forward");
        pump_until("going forward", || {
            state(State::Ready)
                && source().ends_with("/playlist/fixture")
                && !history(&browser.web).1
        });
        browser
            .web
            .Navigate(w!("https://accounts.spotify.com/login"))
            .unwrap();
        pump_until("opening first-party account fixture", || {
            state(State::Ready)
                && property(|out| browser.web.Source(out))
                    .unwrap()
                    .contains("accounts.spotify.com")
        });
        browser.web.Navigate(w!("http://127.0.0.1:41835/")).unwrap();
        pump_until("blocking local navigation", || {
            state(State::Blocked("navigation"))
        });
        assert!(property(|out| browser.web.Source(out))
            .unwrap()
            .contains("accounts.spotify.com"));
        assert_eq!(
            host::document_source(fixture.token).as_deref(),
            Some(APP_DOCUMENT)
        );
        send(&main, "reload");
        pump_until("reloading after a blocked navigation", || {
            state(State::Ready)
        });
        host::lummix_webview_resize(fixture.token, 1200, 800);
        browser.controller.Bounds(&mut rect).unwrap();
        assert_eq!((rect.right, rect.bottom), (600, 400));
        let zoom = || {
            let mut value = 0.0;
            browser.controller.ZoomFactor(&mut value).unwrap();
            value
        };
        host::lummix_webview_resize(fixture.token, 2258, 900);
        assert!((zoom() - 0.825).abs() < 0.001);
        pump_until("fitting a 1129-pixel guest at 150% DPI", || {
            script(&browser.web, "window.innerWidth >= 900") == true
        });
        println!(
            "1129 physical pixels at 150% DPI: {} CSS pixels at {:.1}% zoom",
            script(&browser.web, "window.innerWidth"),
            zoom() * 100.0
        );
        host::lummix_webview_resize(fixture.token, 3000, 900);
        assert!((zoom() - 1.0).abs() < 0.001);
        scaled.SetRasterizationScale(2.0).unwrap();
        // An explicitly injected DPI does not raise Evergreen's monitor event. Deliver
        // the same resize the production HWND issues after Windows sends WM_DPICHANGED.
        host::lummix_webview_resize(fixture.token, 3000, 900);
        pump_until("refitting after a DPI change", || {
            (zoom() - 0.825).abs() < 0.001
        });
        browser.controller.SetZoomFactor(1.25).unwrap();
        host::lummix_webview_resize(fixture.token, 1200, 800);
        assert!((zoom() - 1.25).abs() < 0.001);
        host::lummix_webview_moved(fixture.token);
        let targets = [&main, &browser.web].map(|web| web.cast::<ICoreWebView2_19>().unwrap());
        host::lummix_webview_visible(fixture.token, 0);
        browser.controller.IsVisible(&mut allowed).unwrap();
        assert!(!allowed.as_bool());
        for target in &targets {
            let mut level = COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL::default();
            target.MemoryUsageTargetLevel(&mut level).unwrap();
            assert_eq!(level, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
        }
        host::lummix_webview_visible(fixture.token, 1);
        browser.controller.IsVisible(&mut allowed).unwrap();
        assert!(allowed.as_bool());
        for target in &targets {
            let mut level = COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL::default();
            target.MemoryUsageTargetLevel(&mut level).unwrap();
            assert_eq!(level, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
        }
        send(&main, "park");
        pump_until("hiding the retained guest", || {
            view.spotify.area.get().is_none()
        });
        browser.controller.IsVisible(&mut allowed).unwrap();
        assert!(!allowed.as_bool());
        let guest_target = || {
            let mut target = COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL::default();
            targets[1].MemoryUsageTargetLevel(&mut target).unwrap();
            target
        };
        assert_eq!(guest_target(), COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
        send(&main, "memory:off");
        pump_until("restoring the parked player's budget after opting out", || {
            guest_target() == COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
        });
        send(&main, "memory:on");
        pump_until("applying the reduced budget without closing the guest", || {
            guest_target() == COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
        });
        let mut suspended = BOOL::default();
        browser.web.cast::<ICoreWebView2_3>().unwrap().IsSuspended(&mut suspended).unwrap();
        assert!(!suspended.as_bool());
    }
    send(&main, "close");
    pump_until("releasing the guest", || {
        view.spotify.current.borrow().is_none()
    });
    let mut flag = BOOL::default();
    assert!(
        browser.controller.IsVisible(&mut flag).is_err(),
        "the former guest controller is closed"
    );
}

fn with_evergreen_files(run: impl FnOnce(&Path,&Path,&Path,&Path)) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let loader = root
        .join(".build/frozen/runtime/_internal/WebView2Loader.dll")
        .canonicalize()
        .unwrap();
    let folder = std::env::temp_dir().join(format!(
        "Lummix-Spotify-Web-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let profile = folder.join("user data");
    let assets = folder.join("assets");
    let downloads = folder.join("downloads");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::create_dir_all(&downloads).unwrap();
    std::fs::write(assets.join("index.html"),r#"<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,">
<iframe id="canvas" srcdoc="&lt;script>window.fixtureSend=command=>top.chrome.webview.postMessage(command);&lt;/script>"></iframe>
<script>window.fixtureEvents=[];chrome.webview.addEventListener('message',e=>{if(e.data.type==='spotify-web')window.fixtureEvents.push(e.data)});</script>"#).unwrap();
    run(&loader,&profile,&assets,&downloads);
    // Evergreen can retain its private fixture folder briefly after the last host exits.
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
#[ignore = "requires the packaged Microsoft loader and installed Evergreen WebView2 runtime"]
fn private_evergreen_guest_round_trip() {
    with_evergreen_files(|loader,profile,assets,downloads| for second in [false,true] { unsafe {
        let fixture=Fixture::open(loader,profile,assets);
        if !second { exercise_release_reopen(&fixture); }
        exercise(&fixture,second,downloads);
    }});
}

#[test]
#[ignore = "requires the packaged Microsoft loader and installed Evergreen WebView2 runtime"]
fn private_evergreen_library_outer_corners_follow_resize_and_clipping() {
    use windows::Win32::Graphics::Gdi::{GetWindowRgn, PtInRegion};
    with_evergreen_files(|loader,profile,assets,_| unsafe {
        let fixture=Fixture::open(loader,profile,assets);
        let view=fixture.view();
        let main=view.browser.borrow().as_ref().unwrap().web.clone();
        host::lummix_webview_visible(fixture.token,1);
        host::lummix_webview_resize(fixture.token,800,600);
        send(&main,"show:1000,2000,5000,5000;250,333,0,0,0");
        pump_until("rounding the real Library child",||view.spotify.current.borrow().as_ref().is_some_and(|s|s.clip.get().is_some()));
        let session=view.spotify.current.borrow().as_ref().unwrap().clone();
        let window=session.window.get().unwrap();
        let mask=CreateRectRgn(0,0,0,0);
        let check=|width:i32,height:i32,square_right:bool| {
            assert!(GetWindowRgn(window,mask).0>0);
            for (x,y,inside) in [(0,0,true),(width-1,0,true),(0,height-1,false),
                                 (width-1,height-1,square_right),(width/2,height-1,true),(width-1,height/2,true)] {
                assert_eq!(PtInRegion(mask,x,y).as_bool(),inside,"{width}x{height} at {x},{y}");
            }
        };
        check(400,300,false);
        host::lummix_webview_resize(fixture.token,1200,900);
        check(600,450,false);
        send(&main,"show:1000,2000,5000,5000;250,333,0,250,0");
        pump_until("cropping the right corner outside the visible area",||session.clip.get().is_some_and(|(_,_,v)|v[3]>0));
        check(600,450,true);
        send(&main,"show:1000,2000,5000,5000;250,333,0,0,333");
        pump_until("scrolling past the lower edge",||session.clip.get().is_none());
        assert_eq!(GetWindowRgn(window,mask).0,0);
        let _=DeleteObject(mask.into());
    });
}

#[test]
fn installed_window_entry_pages_use_the_native_chrome() {
    assert!(host::window_document(host::APP_DOCUMENT));
    assert!(host::window_document(host::WRIST_DOCUMENT));
    assert!(!host::window_document("http://127.0.0.1:41835/Mixer%20preview.html"));
}

#[test]
#[ignore = "requires the packaged Microsoft loader and installed Evergreen WebView2 runtime"]
fn private_evergreen_studio_asset_headers() {
    with_evergreen_files(|loader,profile,assets,_| unsafe {
        let fixture = Fixture::open(loader,profile,assets);
        let main = fixture.view().browser.borrow().as_ref().unwrap().web.clone();
        script(&main, r#"fetch(location.href).then(r => {
            window.fixturePolicy = [r.status,r.headers.get('Content-Security-Policy'),r.headers.get('Referrer-Policy')];
        }); true"#);
        pump_until("reading ordinary local Studio asset headers", || {
            script(&main,"Array.isArray(window.fixturePolicy)") == true
        });
        assert_eq!(script(&main,"window.fixturePolicy"),serde_json::json!([
            200, crate::studio_response::frame_policy("/?view=desktop&app=1"), "no-referrer"
        ]));
    });
}

#[test]
#[ignore = "requires the packaged Microsoft loader and installed Evergreen WebView2 runtime"]
fn private_evergreen_volume_increments() {
    with_evergreen_files(|loader,profile,assets,_| unsafe {
        let fixture = Fixture::open(loader,profile,assets);
        let view = fixture.view();
        let main = view.browser.borrow().as_ref().unwrap().web.clone();
        host::lummix_webview_visible(fixture.token, 1);
        host::lummix_webview_resize(fixture.token, 800, 600);
        send(&main, "show:0,0,10000,10000");
        pump_until("opening the isolated player", || view.spotify.current.borrow().as_ref().is_some_and(|s|s.state.get()==State::Ready));
        let web = &current(view).unwrap().web;
        let session = view.spotify.current.borrow().as_ref().unwrap().clone();
        script(web, r#"document.body.innerHTML='<aside data-testid="now-playing-bar"><div id="rail" data-testid="volume-bar" style="width:200px;height:20px"><input type="range" aria-label="Change volume" min="0" max="1" step="0.1" value="0.2" style="width:1px;height:1px;position:absolute;clip-path:inset(50%)"></div></aside>';
            window.range = document.querySelector('input');
            document.querySelector('#rail').addEventListener('pointerdown',e=>{
                if (!e.isTrusted) return;
                const rect = e.currentTarget.getBoundingClientRect();
                window.rawPointerPercent = Math.round(100*(e.clientX-rect.left)/rect.width);
                setTimeout(()=>range.value=String(window.rawPointerPercent/100),30);
            });true"#);
        let probe = format!("({})()",include_str!("spotify_web_volume.js"));
        assert_eq!(script(web,&probe), serde_json::json!([20,10]));
        session.set_player_volume(12);
        pump_until("receiving the verified provider step", || script(web,&probe)==serde_json::json!([10,10]));
        assert_eq!(script(web,"window.rawPointerPercent"),10);
        for (expression,expected) in [
            ("range.step='0.01'",1), ("range.step='any'",1), ("range.step='0.025'",1),
            ("range.step='0.001'",1), ("range.removeAttribute('step')",1), ("range.step='0.05'",5),
            ("range.max='100';range.step='2'",2),
        ] {
            script(web,&format!("{expression};true"));
            assert_eq!(script(web,&probe)[1],expected);
        }
    });
}

#[test]
#[ignore = "requires the packaged Microsoft loader and installed Evergreen WebView2 runtime"]
fn private_evergreen_stop_rewinds_the_confirmed_paused_item() {
    with_evergreen_files(|loader,profile,assets,_| unsafe {
        use std::{io::{Read,Write}, net::{Ipv4Addr,TcpStream}};
        let fixture = Fixture::open(loader,profile,assets);
        let wrist_assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        let (_wrist,port) = crate::xsoverlay_http::open_with_wrist_verifier(wrist_assets,0,1,|_|None,Ipv4Addr::LOCALHOST,|_|false).unwrap();
        let wrist = || {
            let mut stream=TcpStream::connect((Ipv4Addr::LOCALHOST,port)).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            stream.write_all(b"GET /web-media HTTP/1.1\r\nHost: 127.0.0.1:41839\r\nX-Lummix-Panel: 1\r\n\r\n").unwrap();
            let mut response=String::new();stream.read_to_string(&mut response).unwrap();
            let data:serde_json::Value=serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
            data["media"].clone()
        };
        let view = fixture.view();
        let main = view.browser.borrow().as_ref().unwrap().web.clone();
        host::lummix_webview_visible(fixture.token, 1);
        host::lummix_webview_resize(fixture.token, 800,600);
        send(&main,"show:0,0,10000,10000");
        pump_until("opening the isolated progress control",||view.spotify.current.borrow().as_ref().is_some_and(|s|s.state.get()==State::Ready));
        let web = &current(view).unwrap().web;
        script(&main,"window.stopReplies=[];chrome.webview.addEventListener('message',e=>{if(e.data.type==='spotify-web-control' && e.data.action==='stop')stopReplies.push([e.data.ok,e.data.paused])});true");
        script(web,r#"document.body.innerHTML='<aside data-testid="now-playing-bar"><a href="/track/0123456789012345678901">First fixture</a><button data-testid="control-button-playpause" aria-label="Pause">Pause</button><button data-testid="control-button-skip-back">Previous</button><div data-testid="playback-progressbar" id="rail" style="position:fixed;top:50px;left:42px;width:400px;height:16px"><label style="position:absolute;width:1px;height:1px;clip-path:inset(50%)">Change progress<input aria-label="Change progress" type="range" min="0" max="200000" value="95000"></label></div><div data-testid="volume-bar"><input type="range" aria-label="Change volume" min="0" max="1" step="0.1" value="0.2"></div></aside>';
            window.progressRange=document.querySelector('#rail input'); window.playButton=document.querySelector('button');
            window.presses=0;window.seeks=[];window.previousCount=0;
            document.querySelector('[data-testid=control-button-skip-back]').onclick=()=>++previousCount;
            playButton.onclick=()=>{++presses;setTimeout(()=>{
                if(window.replaceSong){document.querySelector('a').textContent='Second fixture';progressRange.value='78000';}
                playButton.ariaLabel=playButton.ariaLabel==='Pause'?'Play':'Pause';
            },65)};
            window.down=false;
            const rail=document.querySelector('#rail');
            rail.addEventListener('pointerdown',e=>{window.down=e.isTrusted && playButton.ariaLabel==='Play';});
            rail.addEventListener('pointerup',e=>{
                if(!window.down || !e.isTrusted)return;window.down=false;
                const fraction=(e.clientX-rail.getBoundingClientRect().left)/rail.getBoundingClientRect().width;
                window.seeks.push(fraction);
                if(!window.ignoreSeek)setTimeout(()=>progressRange.value=String(Math.max(0,200000*fraction)),110);
            });document.title='Stop test';true"#);
        let stop = |expected:serde_json::Value| {
            script(&main,"stopReplies.length=0;true");
            send(&main,"transport:stop");
            pump_until("receiving the verified Stop outcome",||script(&main,"stopReplies.length")==1);
            assert_eq!(script(&main,"stopReplies[0]"),expected,"progress fixture: {}",script(web,"[document.hidden,playButton.ariaLabel,progressRange.value,window.seeks,window.down,document.elementFromPoint(42.05,58)?.outerHTML.slice(0,80),window[Symbol.for('lummix.player.stop')]]"));
        };
        pump_until("publishing the playing item to the real wrist responder",||wrist()["title"]=="First fixture" && wrist()["playing"]==true);
        send(&main,"park");
        stop(serde_json::json!([true,false]));
        pump_until("releasing the stopped wrist item",||wrist().is_null());
        assert_eq!(script(web,"[playButton.ariaLabel,progressRange.value,presses,seeks.length,document.querySelector('[aria-label=\"Change volume\"]').value]"),
                   serde_json::json!(["Play","0",1,1,"0.2"]));
        stop(serde_json::json!([true,false]));
        assert_eq!(script(web,"[presses,seeks.length,previousCount]"),serde_json::json!([1,1,0]));
        script(web,"progressRange.value='800';true");
        stop(serde_json::json!([true,false]));
        assert_eq!(script(web,"[progressRange.value,presses,seeks.length,previousCount]"),serde_json::json!(["0",1,2,0]));
        script(web,"playButton.ariaLabel='Pause';document.title='Resumed fixture';window.ignoreSeek=true;progressRange.value='95000';true");
        pump_until("restoring a resumed item to the wrist",||wrist()["playing"]==true);
        stop(serde_json::json!([false,true]));
        assert_eq!(wrist()["title"],"First fixture");
        assert_eq!(script(web,"progressRange.value"),"95000");
        script(web,"progressRange.disabled=true;true");
        stop(serde_json::json!([false,true]));
        script(web,"progressRange.disabled=false;window.ignoreSeek=false;window.replaceSong=true;playButton.ariaLabel='Pause';true");
        let seeks=script(web,"window.seeks.length");
        stop(serde_json::json!([false,false]));
        assert_eq!(script(web,"[document.querySelector('a').textContent,progressRange.value,previousCount]"),serde_json::json!(["Second fixture","78000",0]));
        assert_eq!(script(web,"window.seeks.length"),seeks);
    });
}

#[test]
#[ignore = "requires the packaged Microsoft loader and installed Evergreen WebView2 runtime"]
fn private_evergreen_library_idle() {
    with_evergreen_files(|loader,profile,assets,_| unsafe {
        let fixture=Fixture::open(loader,profile,assets);
        let view=fixture.view();
        let main=view.browser.borrow().as_ref().unwrap().web.clone();
        host::lummix_webview_visible(fixture.token, 1);
        host::lummix_webview_resize(fixture.token, 800, 600);
        send(&main,"show:0,0,10000,10000");
        pump_until("loading an offline library",||view.spotify.current.borrow().as_ref().is_some_and(|s|s.state.get()==State::Ready));
        let browser=current(view).unwrap(); let web=&browser.web;
        script(&main,"chrome.webview.addEventListener('message',e=>{if(e.data.type==='spotify-web-library-idle'&&e.data.epoch===71){window.confirmedLibraryIdle=true;chrome.webview.postMessage('spotify-web:park')}});true");
        script(web,r#"(() => {
            document.body.innerHTML='<header><button data-testid="user-widget-link">Profile</button></header><aside data-testid="now-playing-bar"><a href="/track/0123456789012345678901">Fixture music</a><button data-testid="control-button-playpause" aria-label="Pause"></button></aside><section style="height:300px;overflow:auto"><div style="height:900px"></div></section>';
            history.replaceState(null,'','/collection/tracks'); document.querySelector('section').scrollTop=177;
            window.libraryNonce=Math.random(); window.framesPainted=0;
            requestAnimationFrame(function paint(){++window.framesPainted;requestAnimationFrame(paint)});
            const data=new Uint8Array(44+16000*60), header=new DataView(data.buffer);
            const tag=(at,s)=>[...s].forEach((c,i)=>data[at+i]=c.charCodeAt(0));
            tag(0,'RIFF');header.setUint32(4,data.length-8,true);tag(8,'WAVE');tag(12,'fmt ');
            header.setUint32(16,16,true);header.setUint16(20,1,true);header.setUint16(22,1,true);
            header.setUint32(24,8000,true);header.setUint32(28,16000,true);header.setUint16(32,2,true);header.setUint16(34,16,true);tag(36,'data');header.setUint32(40,data.length-44,true);
            const m=document.createElement('audio');m.loop=true;m.src=URL.createObjectURL(new Blob([data],{type:'audio/wav'}));document.body.append(m);
            navigator.mediaSession.metadata=new MediaMetadata({title:'Fixture music'});navigator.mediaSession.playbackState='playing';document.title='Playing library fixture';
        })(); true"#);
        // A user-started audio-only element exercises Chromium's music background policy.
        // Every sample of the local WAV is zero; no music or microphone is used in this test.
        web.CallDevToolsProtocolMethod(w!("Runtime.evaluate"),w!(r#"{"expression":"document.querySelector('audio').play()","userGesture":true,"awaitPromise":true}"#),
            &webview2_com::CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_,_| Ok(())))).unwrap();
        send(&main,"idle:71:30");
        pump_until("arming the real guest activity observer",||script(web,"!!window[Symbol.for('lummix.library.activity')] && document.querySelector('audio').currentTime>0.05")==true);
        let state="[window.libraryNonce,location.pathname,document.querySelector('section').scrollTop]";
        let saved=script(web,state);
        let requests=HITS.with(|slot|slot.borrow().as_ref().unwrap().get());
        let start=Instant::now();
        let sample=|| {
            let before=script(web,"[window.framesPainted,document.querySelector('audio').currentTime]");
            let since=Instant::now(); pump_until("sampling the retained guest",|| since.elapsed()>=Duration::from_secs(1));
            let after=script(web,"[window.framesPainted,document.querySelector('audio').currentTime]");
            (after[0].as_u64().unwrap()-before[0].as_u64().unwrap(),after[1].as_f64().unwrap()-before[1].as_f64().unwrap())
        };
        let shown=sample();
        pump_until("allowing the first half of the real delay",||start.elapsed()>=Duration::from_secs(16));
        assert!(view.spotify.area.get().is_some());
        pump_until("receiving the elapsed native interval and parking",||view.spotify.area.get().is_none());
        assert!(start.elapsed()>=Duration::from_secs(29));
        let mut visible=BOOL::default();browser.controller.IsVisible(&mut visible).unwrap();assert!(!visible.as_bool());
        let hidden=sample();
        let playback=script(web,"[document.hidden,document.querySelector('audio').paused,document.querySelector('audio').readyState,document.querySelector('audio').currentTime]");
        println!("Isolated active surface {shown:?}, parked {hidden:?}, media {playback}");
        assert_eq!(script(web,state),saved);
        send(&main,"show:0,0,10000,10000");
        pump_until("restoring the same library",|| view.spotify.area.get().is_some());
        assert_eq!(script(web,state),saved);
        assert!(hidden.1>0.6,"parked audio clock stalled {hidden:?}, controls {playback}");
        assert_eq!(HITS.with(|slot|slot.borrow().as_ref().unwrap().get()),requests);
        println!("Evergreen library idle: returned after {:.2}s; one-second window requestAnimationFrame callbacks visible={} parked={}, silent PCM media clock advanced {:.3}s visible / {:.3}s parked. Reopening retained the same document, URL and 177px list scroll; navigation count remained {requests}.",start.elapsed().as_secs_f64()-1.0,shown.0,hidden.0,shown.1,hidden.1);
    });
}
