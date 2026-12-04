use super::{https_host, property, Session, State, APP_DOCUMENT};
use webview2_com::{CallDevToolsProtocolMethodCompletedHandler, ExecuteScriptCompletedHandler, Microsoft::Web::WebView2::Win32::*};
use windows::core::{w, Interface, BOOL, HSTRING};

const APPLY_THEME: &str = include_str!("spotify_web_tint.js");
const CONTROL: &str = include_str!("spotify_web_transport.js");
const STOP: &str = include_str!("spotify_web_stop.js");
const NOW_PLAYING: &str = include_str!("spotify_now_playing.js");
const VOLUME: &str = include_str!("spotify_web_volume.js");

fn confirmed_stop_labels<'a>(state: &str, title: Option<&'a str>, artist: Option<&'a str>) -> Option<(&'a str, &'a str)> {
    let (title, artist) = (title?, artist?);
    let clean = |text: &str, limit| text.chars().count() <= limit && !text.chars().any(char::is_control);
    (state == "ok" && !title.trim().is_empty() && clean(title,180) && clean(artist,160)).then_some((title,artist))
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct Theme(pub(super) Option<[String; 4]>);

impl Theme {
    pub(super) fn parse(value: &str) -> Option<Self> {
        if value == "off" { return Some(Self(None)); }
        let colors: Vec<_> = value.split(',').collect();
        if colors.len() != 4 || colors.iter().any(|c| c.len() != 6 || !c.bytes().all(|b| b.is_ascii_hexdigit())) {
            return None;
        }
        Some(Self(Some(std::array::from_fn(|i| format!("#{}", colors[i])))))
    }
}

impl Session {
    unsafe fn volume_page(&self, generation: u64) -> Option<ICoreWebView2> {
        let view = self.owner.upgrade()?;
        if view.closing.get() || generation != self.volume_generation() { return None; }
        let web = self.player()?;
        property(|out| web.Source(out)).is_ok_and(|url| super::sleep::sleep_page(&url)).then_some(web)
    }

    pub(super) unsafe fn set_player_volume(self: &std::rc::Rc<Self>, percent: u8) {
        let generation = self.volume_generation();
        let Some(web) = self.volume_page(generation) else { self.publish_volume(None); return };
        if percent > 100 { return; }
        if self.media.volume_busy.replace(true) {
            self.media.volume_pending.set(Some(percent));
            return;
        }
        self.media.volume_request.set(self.media.volume_request.get().wrapping_add(1));
        self.media.volume_expected.set(Some((percent, std::time::Instant::now() + std::time::Duration::from_millis(1100))));
        let weak = std::rc::Rc::downgrade(self);
        let found = ExecuteScriptCompletedHandler::create(Box::new(move |status, result| {
            let Some(session) = weak.upgrade() else { return Ok(()) };
            let Some(web) = session.volume_page(generation) else { return Ok(()) };
            let plan = serde_json::from_str::<(f64, f64, u8)>(&result).ok()
                .filter(|(x,y,target)| status.is_ok() && *target <= 100 &&
                    [x,y].into_iter().all(|v| v.is_finite() && (0.0..=32768.0).contains(v)));
            if let Some((x,y,target)) = plan {
                session.media.volume_expected.set(Some((target, std::time::Instant::now() + std::time::Duration::from_millis(1100))));
                session.volume_mouse(&web, generation, [x,y], true);
            } else {
                session.finish_volume(generation);
            }
            Ok(())
        }));
        let plan = HSTRING::from(format!("({VOLUME})({percent})"));
        if web.ExecuteScript(&plan, &found).is_err() { self.finish_volume(generation); }
    }

    unsafe fn volume_mouse(self: &std::rc::Rc<Self>, web: &ICoreWebView2, generation: u64, point: [f64;2], press: bool) {
        // WebView2 dispatches genuine pointer input inside this controller only. No desktop
        // cursor/focus changes and no synthetic assignment to the slider's reported value.
        let args = HSTRING::from(serde_json::json!({"type":if press {"mousePressed"} else {"mouseReleased"},
            "x":point[0],"y":point[1],"button":"left","buttons":if press {1} else {0},"clickCount":1}).to_string());
        let weak = std::rc::Rc::downgrade(self);
        let controller = web.clone();
        let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status,_| {
            let Some(session) = weak.upgrade() else { return Ok(()) };
            if press && status.is_ok() {
                let release_at = if session.volume_page(generation).is_some() {point} else {[-1.0,-1.0]};
                session.volume_mouse(&controller, generation, release_at, false);
            } else {
                session.finish_volume(generation);
            }
            Ok(())
        }));
        if web.CallDevToolsProtocolMethod(w!("Input.dispatchMouseEvent"), &args, &done).is_err() {
            self.finish_volume(generation);
        }
    }

    unsafe fn finish_volume(self: &std::rc::Rc<Self>, generation: u64) {
        if self.volume_generation() != generation { return; }
        self.media.volume_busy.set(false);
        if let Some(latest) = self.media.volume_pending.take() {
            self.set_player_volume(latest);
        } else {
            self.refresh_after_control();
        }
    }

    unsafe fn player(&self) -> Option<ICoreWebView2> {
        if self.state.get() != State::Ready { return None; }
        let web = self.browser.borrow().as_ref()?.web.clone();
        let address = property(|out| web.Source(out)).ok()?;
        (https_host(&address) == Some("open.spotify.com")).then_some(web)
    }

    pub(super) unsafe fn apply_theme(&self) {
        let Some(view) = self.owner.upgrade() else { return };
        let Some(web) = self.player() else { return };
        let colors = serde_json::to_string(&view.spotify.theme.borrow().0).unwrap_or_else(|_| "null".into());
        let script = HSTRING::from(format!("({APPLY_THEME})({colors})"));
        let _ = web.ExecuteScript(&script, &ExecuteScriptCompletedHandler::create(Box::new(|_,_| Ok(()))));
    }

    pub(super) unsafe fn player_control(self: &std::rc::Rc<Self>, value: &str) {
        if !matches!(value, "toggle" | "previous" | "next" | "stop") { return }
        let Some(web) = self.player() else { return };
        let request = self.media.transport_request.get().wrapping_add(1);
        self.media.transport_request.set(request);
        if value == "stop" {
            self.stop_phase(self.volume_generation(), request, "begin", None);
            return;
        }
        let script = HSTRING::from(format!("({CONTROL})('{value}')"));
        let owner = self.owner.clone();
        let action = value.to_owned();
        let done = ExecuteScriptCompletedHandler::create(Box::new(move |result, response| {
            let Some(view) = owner.upgrade() else { return Ok(()) };
            let Some(main) = view.browser.borrow().as_ref().map(|b| b.web.clone()) else { return Ok(()) };
            if property(|out| main.Source(out)).as_deref() == Ok(APP_DOCUMENT) {
                let outcome = if result.is_ok() { serde_json::from_str::<String>(&response).ok() } else { None };
                let message = serde_json::json!({"type":"spotify-web-control","action":action,"ok":outcome.as_deref()==Some("ok"),
                    "paused":outcome.as_deref()==Some("paused")});
                let _ = main.PostWebMessageAsJson(&HSTRING::from(message.to_string()));
            }
            Ok(())
        }));
        let _ = web.ExecuteScript(&script, &done);
    }

    unsafe fn stop_page(&self, generation: u64, request: u64) -> Option<ICoreWebView2> {
        if self.media.transport_request.get() != request { return None; }
        self.volume_page(generation)
    }

    unsafe fn stop_phase(self: &std::rc::Rc<Self>, generation: u64, request: u64, phase: &'static str,
                         release: Option<(ICoreWebView2, [f64;2])>) {
        let Some(web) = self.stop_page(generation, request) else {
            if let Some((controller,_)) = release { self.stop_mouse(&controller,generation,request,[-1.,-1.],false); }
            return;
        };
        let params = serde_json::json!({"expression":format!("({STOP})('{request}','{phase}',()=>{NOW_PLAYING})"),
            "awaitPromise":true,"returnByValue":true}).to_string();
        let weak = std::rc::Rc::downgrade(self);
        let recovery = release.clone();
        let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status, response| {
            let Some(session) = weak.upgrade() else { return Ok(()) };
            let packet = serde_json::from_str::<serde_json::Value>(&response).unwrap_or_default();
            let value = &packet["result"]["value"];
            let state = value["state"].as_str().filter(|_|status.is_ok()).unwrap_or("unavailable");
            let current = session.stop_page(generation,request);
            if let Some((controller, point)) = release.as_ref() {
                let actual = if current.is_some() && state=="release" { *point } else { [-1.,-1.] };
                session.stop_mouse(controller,generation,request,actual,false);
            } else if let Some(web) = current {
                let point = serde_json::from_value::<[f64;2]>(value["point"].clone()).ok()
                    .filter(|xy|xy.iter().all(|n| n.is_finite() && (0.0..=32768.).contains(n)));
                match (phase, state, point) {
                    ("begin","seek",Some(point)) => session.stop_mouse(&web,generation,request,point,true),
                    _ => session.finish_stop(state,value["title"].as_str(),value["artist"].as_str()),
                }
            }
            Ok(())
        }));
        if web.CallDevToolsProtocolMethod(w!("Runtime.evaluate"), &HSTRING::from(params), &done).is_err() {
            if let Some((controller,_)) = recovery { self.stop_mouse(&controller,generation,request,[-1.,-1.],false); }
            else { self.finish_stop("unavailable",None,None); }
        }
    }

    unsafe fn stop_mouse(self: &std::rc::Rc<Self>, web: &ICoreWebView2, generation: u64,
                         request: u64, point: [f64;2], press: bool) {
        let args = serde_json::json!({"type":if press {"mousePressed"} else {"mouseReleased"},
            "x":point[0],"y":point[1],"button":"left","buttons":if press {1} else {0},"clickCount":1}).to_string();
        let weak = std::rc::Rc::downgrade(self);
        let controller = web.clone();
        let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status,_| {
            if let Some(session) = weak.upgrade() {
                if press && status.is_ok() {
                    session.stop_phase(generation,request,"release",Some((controller.clone(),point)));
                } else {
                    session.stop_phase(generation,request,"finish",None);
                }
            }
            Ok(())
        }));
        if web.CallDevToolsProtocolMethod(w!("Input.dispatchMouseEvent"), &HSTRING::from(args), &done).is_err() {
            self.stop_phase(generation,request,"finish",None);
        }
    }

    unsafe fn finish_stop(self: &std::rc::Rc<Self>, state: &str, title: Option<&str>, artist: Option<&str>) {
        let Some(view) = self.owner.upgrade().filter(|v|!v.closing.get()) else { return };
        let Some(main) = view.browser.borrow().as_ref().map(|b|b.web.clone()) else { return };
        if property(|out|main.Source(out)).as_deref()!=Ok(APP_DOCUMENT) { return; }
        let confirmed = confirmed_stop_labels(state,title,artist);
        if let Some((title,artist)) = confirmed { self.stop_wrist(title,artist); }
        let message=serde_json::json!({"type":"spotify-web-control","action":"stop","ok":confirmed.is_some(),"paused":state=="paused"});
        let _ = main.PostWebMessageAsJson(&HSTRING::from(message.to_string()));
        self.refresh_after_control();
    }

    pub(super) unsafe fn update_audio_target(&self) {
        let Some(view) = self.owner.upgrade() else { return };
        let Some(main) = view.browser.borrow().as_ref().map(|b| b.web.clone()) else { return };
        let Ok(media) = main.cast::<ICoreWebView2_8>() else { return };
        let enabled = view.spotify.broadcast.get() || view.spotify.pulse.get();
        if enabled && !view.spotify.muted_studio.get() {
            // Studio and Spotify share a browser process; exclude all Studio UI sounds first.
            if media.SetIsMuted(true).is_err() { return; }
            let mut muted = BOOL::default();
            if media.IsMuted(&mut muted).is_err() || !muted.as_bool() { return; }
            view.spotify.muted_studio.set(true);
        }
        let pid = if enabled && view.spotify.muted_studio.get() {
            self.player().and_then(|p| {
                let mut pid = 0;
                p.BrowserProcessId(&mut pid).ok().and_then(|_| (pid != 0).then_some(pid))
            })
        } else { None };
        if view.spotify.audio_pid.replace(pid) != pid {
            crate::desktop_app::web_audio_target(pid);
        }
        // Both consumers have confirmed their off settings before Studio sounds return.
        if !enabled && view.spotify.muted_studio.replace(false) { let _ = media.SetIsMuted(false); }
    }
}

#[cfg(test)]
mod tests {
    use super::Theme;

    #[test]
    fn stopped_wrist_requires_a_confirmed_identified_track() {
        use super::confirmed_stop_labels as labels;
        assert_eq!(labels("ok",Some("歌"),Some("")),Some(("歌","")));
        assert_eq!(labels("paused",Some("歌"),Some("Artist")),None);
        assert_eq!(labels("ok",None,Some("Artist")),None);
        assert_eq!(labels("ok",Some(" "),Some("Artist")),None);
        assert_eq!(labels("ok",Some("Song"),Some("bad\nartist")),None);
    }

    #[test]
    fn tint_accepts_only_four_hex_colors_or_off() {
        assert!(Theme::parse("121212,abcDEF,ffffff,02FFa1").is_some());
        assert!(matches!(Theme::parse("off"), Some(Theme(None))));
        for value in ["red", "#121212,abcDEF,ffffff,02FFa1", "121212,abcDEF,ffffff,02FFa1,000000",
                      "12121z,abcDEF,ffffff,02FFa1", "121212,abcDEF,ffffff,url(x)"] {
            assert!(Theme::parse(value).is_none());
        }
    }
}
