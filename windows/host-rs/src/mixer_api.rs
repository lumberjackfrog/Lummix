use crate::media_http::{payload_limit, NativeBody};
use crate::{discord_presence::Presence, profile, setup_runtime, vrchat_chatbox::Chatbox};
use lummix_dsp::{
    control_plane::{valid_profile, ControlState},
    runtime::{self, Controls, LiveRoute},
};
use serde_json::{json, Value};
use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub(crate) const ROUTES: &[(&str, &str)] = &[
    ("GET", "/mix/gains"),
    ("POST", "/mix/gains"),
    ("GET", "/mix/duck"),
    ("POST", "/mix/duck"),
    ("GET", "/mix/mic"),
    ("POST", "/mix/mic"),
    ("GET", "/mix/test"),
    ("POST", "/mix/test"),
    ("GET", "/mix/preferences"),
    ("POST", "/mix/preferences"),
    ("GET", "/mix/web-peak"),
    ("GET", "/mix/chatbox-connection"),
    ("GET", "/mix/discord-presence"),
    ("POST", "/mix/discord-presence"),
];
type Reply = (u16, Value);
type Checked<T> = Result<T, Reply>;
fn failure(status: u16, code: &str) -> Reply {
    (status, json!({"error":code}))
}
pub(crate) fn response_body(status: u16, body: Value) -> Vec<u8> {
    if status == 413 {
        body.as_str().unwrap_or_default().as_bytes().to_vec()
    } else if body.is_null() {
        Vec::new()
    } else {
        body.to_string().into_bytes()
    }
}

fn decode_charset<'a>(mime: &str, bytes: &'a [u8]) -> Option<Cow<'a, [u8]>> {
    let charset = mime
        .split(';')
        .skip(1)
        .filter_map(|field| field.split_once('='))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("charset"))
        .map_or("utf-8", |(_, value)| value.trim().trim_matches('"'));
    let encoding = charset.to_ascii_lowercase().replace(['-', '_'], "");
    let text = match encoding.as_str() {
        "utf8" | "utf8sig" => {
            let bom = bytes.strip_prefix(b"\xef\xbb\xbf");
            let input = if encoding == "utf8" {
                bytes
            } else {
                bom.unwrap_or(bytes)
            };
            return (!input.starts_with(b"\xef\xbb\xbf")).then_some(Cow::Borrowed(input));
        }
        "ascii" | "usascii" if bytes.is_ascii() => return Some(Cow::Borrowed(bytes)),
        "iso88591" | "latin1" | "latin" => bytes.iter().copied().map(char::from).collect(),
        "utf16" | "utf16le" | "utf16be" => {
            let (input, big_endian) = if encoding == "utf16" {
                if let Some(input) = bytes.strip_prefix(b"\xfe\xff") {
                    (input, true)
                } else {
                    (bytes.strip_prefix(b"\xff\xfe").unwrap_or(bytes), false)
                }
            } else {
                (bytes, encoding == "utf16be")
            };
            let mut chunks = input.chunks_exact(2);
            let words: Vec<u16> = chunks
                .by_ref()
                .map(|pair| {
                    let pair = [pair[0], pair[1]];
                    if big_endian {
                        u16::from_be_bytes(pair)
                    } else {
                        u16::from_le_bytes(pair)
                    }
                })
                .collect();
            if !chunks.remainder().is_empty() {
                return None;
            }
            String::from_utf16(&words).ok()?
        }
        "utf32" | "utf32le" | "utf32be" => {
            let (input, big_endian) = if encoding == "utf32" {
                if let Some(input) = bytes.strip_prefix(b"\0\0\xfe\xff") {
                    (input, true)
                } else {
                    (bytes.strip_prefix(b"\xff\xfe\0\0").unwrap_or(bytes), false)
                }
            } else {
                (bytes, encoding == "utf32be")
            };
            let mut chunks = input.chunks_exact(4);
            let text = chunks
                .by_ref()
                .map(|word| {
                    let word = [word[0], word[1], word[2], word[3]];
                    char::from_u32(if big_endian {
                        u32::from_be_bytes(word)
                    } else {
                        u32::from_le_bytes(word)
                    })
                })
                .collect::<Option<String>>()?;
            if !chunks.remainder().is_empty() {
                return None;
            }
            text
        }
        _ => return None,
    };
    // File recovery permits a UTF-8 BOM. HTTP JSON only permits it via a
    // charset that consumed the corresponding encoding signature above.
    if text.starts_with('\u{feff}') {
        return None;
    }
    Some(Cow::Owned(text.into_bytes()))
}
fn op(c: &mut ControlState, request: Value) -> Checked<Value> {
    c.call(&request).map_err(|e| {
        failure(
            if e == "settings_unavailable" {
                503
            } else {
                400
            },
            e,
        )
    })
}
fn object_merge(mut a: Value, b: Value) -> Value {
    if let (Some(base), Value::Object(extra)) = (a.as_object_mut(), b) {
        base.extend(extra);
    }
    a
}
fn list(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(str::to_owned))
        .collect()
}
fn exact_microphone(selection: &Value) -> Option<&str> {
    let id = selection["savedId"].as_str().filter(|id| !id.is_empty())?;
    (selection["selectedId"].as_str() == Some(id)).then_some(id)
}

struct State {
    control: ControlState,
    web_broadcast: bool,
    web_target: Option<runtime::BrowserTarget>,
    web_playing: bool,
    global_pulse: bool,
    auto_mix: Option<AutoMix>,
    route: Option<LiveRoute>,
    check: Option<PrivateCheck>,
    last_check: Value,
}
struct AutoMix {
    enabled: Option<bool>,
    revision: String,
    next_attempt: Instant,
    status: &'static str,
}
impl AutoMix {
    fn new(enabled: Option<bool>) -> Self {
        Self {
            enabled,
            revision: crate::private_http::token().unwrap_or_default(),
            next_attempt: Instant::now(),
            status: "waiting_cable",
        }
    }

    fn due(&self) -> bool {
        self.enabled == Some(true) && Instant::now() >= self.next_attempt
    }

    fn status(&self, active: bool) -> &'static str {
        match self.enabled {
            None => "choose_mic",
            Some(false) => "paused",
            Some(true) if active => "live",
            Some(true) => self.status,
        }
    }
}
struct PrivateCheck {
    id: String,
    route: LiveRoute,
    deadline: Instant,
    has_cable: bool,
}
impl State {
    fn apply_web_audio(&mut self) {
        if let Some(route) = self.route.as_mut() {
            route.set_web_audio(self.web_broadcast, self.web_target);
        }
        if let Some(check) = self.check.as_mut() {
            check.route.set_web_audio(self.web_broadcast, self.web_target);
        }
    }

    fn check_status(&mut self, stop: bool) -> Value {
        let Some(check) = self.check.as_ref() else { return self.last_check.clone(); };
        let left = check.deadline.saturating_duration_since(Instant::now());
        let phase = if stop { "stopped" } else if !check.route.active() { "interrupted" }
            else if left.is_zero() { "complete" } else { "running" };
        let [mic, music, mix] = check.route.test_peaks();
        let source = if check.has_cable || !self.web_broadcast { check.route.source().0 } else { "cable_unavailable" };
        let value = json!({"id":check.id,"state":phase,"mic":mic,"music":if self.web_broadcast {music} else {0.0},"mix":mix,"source":source,
            "spotifyPlayer":"web","spotifyWebBroadcast":self.web_broadcast,"secondsLeft":left.as_millis().div_ceil(1000)});
        if phase != "running" {
            self.check.take();
            self.last_check = value.clone();
        }
        value
    }
    fn controls(&mut self) -> Checked<Controls> {
        let gains = op(&mut self.control, json!({"op":"gain_get"}))?;
        let g = &gains["gains"];
        let d = op(&mut self.control, json!({"op":"duck_get"}))?;
        Ok(Controls {
            mic: g["micGain"].as_f64().unwrap_or(100.) / 100.,
            music: g["musicGain"].as_f64().unwrap_or(100.) / 100.,
            depth: d["settings"]["depthDb"].as_f64().unwrap_or(12.),
            flags: (g["micMuted"] == true) as u32
                | (((g["musicMuted"] == true) as u32) << 1)
                | (((d["settings"]["enabled"] == true) as u32) << 3),
        })
    }
    fn configure(&mut self) -> Checked<()> {
        let c = self.controls()?;
        if let Some(route) = &mut self.route {
            route.configure(c);
        }
        if let Some(check) = &mut self.check { check.route.configure(c); }
        Ok(())
    }
    fn live(&self) -> Option<&LiveRoute> {
        self.route.as_ref().filter(|r| r.active())
    }
    fn stop(&mut self, error: Value) {
        self.route.take();
        if let Some(policy) = &mut self.auto_mix {
            if policy.enabled == Some(true) {
                policy.status = "checking";
                policy.next_attempt = Instant::now();
            }
        }
        let _ = self
            .control
            .call(&json!({"op":"mic_stopped","error":error}));
    }
    fn apply_stop_command(&mut self, origin: &str, body: &Value) -> Checked<Value> {
        let plan = op(
            &mut self.control,
            json!({"op":"mic_plan","body":body,"origin":origin}),
        )?;
        if plan["action"] == "stop" {
            self.stop(Value::Null);
        }
        Ok(plan["routeError"].clone())
    }
}
#[derive(Default)]
struct Devices {
    pair: Value,
    connected: String,
    checked: Option<Instant>,
    alias_error: Value,
}
pub(crate) struct Mixer {
    state: Mutex<State>,
    devices: Mutex<Devices>,
    chatbox: Mutex<Option<Chatbox>>,
    discord: Mutex<Option<Presence>>,
    web_meter: Mutex<lummix_media::WebRenderMeter>,
    profile: PathBuf,
    assets: PathBuf,
    supported: bool,
}
impl Mixer {
    #[cfg(test)]
    pub(crate) fn new(profile_dir: &Path, assets: &Path, supported: bool) -> Self {
        Self::for_host(profile_dir, assets, supported, false)
    }

    pub(crate) fn for_host(profile_dir: &Path, assets: &Path, supported: bool, managed: bool) -> Self {
        let mut control = ControlState::default();
        let mut auto_mix = managed.then(|| AutoMix::new(None));
        let settings = profile::current_studio_preferences(&profile_dir.join("studio-preferences.json")).unwrap_or_default();
        let enabled = |key: &str| settings.get(key).and_then(Value::as_bool) == Some(true);
        for (kind, name) in [
            ("gain", "output-gains.json"),
            ("duck", "mixer-ducking.json"),
            ("mic", "microphone-input.json"),
        ] {
            let path = profile_dir.join(name);
            let valid = |v: &serde_json::Map<String, Value>| valid_profile(kind, &Value::Object(v.clone()));
            let read = if managed && matches!(kind, "mic" | "gain") {
                profile::load_current_profile(&path, valid)
            } else {
                profile::load_profile(&path, valid)
            };
            if let (Some(policy), "mic", Ok(data)) = (&mut auto_mix, kind, &read) {
                policy.enabled = data.get("autoMix").and_then(Value::as_bool);
            }
            let bad = matches!(read,Err(e) if e!=2 && e!=3);
            let _ =
                control.call(&json!({"op":format!("{kind}_load"),"profile":read.ok(),"bad":bad}));
        }
        Self {
            state: Mutex::new(State {
                control,
                web_broadcast: enabled("spotifyWebBroadcast"),
                web_target: None,
                web_playing: false,
                global_pulse: enabled("globalPulse"),
                auto_mix,
                route: None,
                check: None,
                last_check: json!({"state":"idle"}),
            }),
            devices: Mutex::new(Devices::default()),
            chatbox: Mutex::new(None),
            discord: Mutex::new(None),
            web_meter: Mutex::new(Default::default()),
            profile: profile_dir.into(),
            assets: assets.into(),
            supported,
        }
    }
    fn configure_audio_player(&self, settings: &serde_json::Map<String, Value>) {
        let mut state = self.state.lock().unwrap();
        state.web_broadcast = settings.get("spotifyWebBroadcast").and_then(Value::as_bool) == Some(true);
        state.global_pulse = settings.get("globalPulse").and_then(Value::as_bool) == Some(true);
        state.apply_web_audio();
    }

    pub(crate) fn set_web_target(&self, target: Option<runtime::BrowserTarget>) {
        let mut state = self.state.lock().unwrap();
        state.web_target = target;
        state.apply_web_audio();
    }

    pub(crate) fn set_web_playing(&self, playing: bool) {
        self.state.lock().unwrap().web_playing = playing;
    }

    pub(crate) fn attach_chatbox(&self, chatbox: Chatbox) {
        let mut worker = self.chatbox.lock().unwrap();
        let path = self.profile.join("studio-preferences.json");
        let settings = profile::studio_preferences(&path, None, false).unwrap_or_default();
        drop(worker.take());
        chatbox.configure(&settings);
        *worker = Some(chatbox);
    }

    pub(crate) fn stop_chatbox(&self) {
        self.chatbox.lock().unwrap().take();
    }

    pub(crate) fn attach_discord(&self, presence:Presence) {
        *self.discord.lock().unwrap() = Some(presence);
    }

    pub(crate) fn stop_discord(&self) {
        self.discord.lock().unwrap().take();
    }

    pub(crate) fn watch(
        self: &Arc<Self>,
        stop: std::sync::mpsc::Receiver<()>,
        run_auto_mix: bool,
    ) -> std::thread::JoinHandle<()> {
        let api = Arc::clone(self);
        std::thread::spawn(move || {
            loop {
                let wait = api.state.lock().unwrap().check.as_ref()
                    .map(|test| test.deadline.saturating_duration_since(Instant::now()))
                    .unwrap_or(Duration::from_secs(2)).min(Duration::from_secs(2));
                if !matches!(stop.recv_timeout(wait), Err(std::sync::mpsc::RecvTimeoutError::Timeout)) { break; }
                if run_auto_mix {
                    api.reconcile_auto_mix();
                    api.check_active_cable();
                }
                let original = {
                    let mut s = api.state.lock().unwrap();
                    s.apply_web_audio();
                    if s.check.is_some() { s.check_status(false); }
                    if s.route.is_none() {
                        continue;
                    }
                    s.control
                        .call(&json!({"op":"mic_state"}))
                        .unwrap_or_default()["activeId"]
                        .clone()
                };
                let rows = runtime::inputs(); // COM inventory may block. Fader updates continue.
                let mut s = api.state.lock().unwrap();
                if s.route.is_none()
                    || s.control
                        .call(&json!({"op":"mic_state"}))
                        .unwrap_or_default()["activeId"]
                        != original
                {
                    continue;
                }
                let running = s.live().is_some();
                let error = match rows {
                    Ok(rows) => s
                        .control
                        .call(&json!({"op":"mic_interrupted","rows":rows,"running":running}))
                        .unwrap_or(json!("route_interrupted")),
                    Err(_) => json!("route_interrupted"),
                };
                if !error.is_null() {
                    s.stop(error);
                }
            }
        })
    }

    fn check_active_cable(&self) {
        if self.state.lock().unwrap().route.is_none() {
            return;
        }
        let mut devices = self.devices.lock().unwrap();
        if devices.checked.is_some_and(|checked| checked.elapsed() < Duration::from_secs(10)) {
            return;
        }
        let pair = setup_runtime::cable_pair();
        let unavailable = ["Render", "Capture"].into_iter()
            .any(|key| {
                let before = list(&devices.pair, key);
                let now = list(&pair, key);
                now.is_empty() || before.iter().any(|id| !now.contains(id))
            });
        devices.pair = pair;
        devices.checked = Some(Instant::now());
        if unavailable {
            let mut state = self.state.lock().unwrap();
            if state.route.is_some() {
                state.stop(json!("route_interrupted"));
            }
        }
    }

    fn reconcile_auto_mix(&self) {
        {
            let mut state = self.state.lock().unwrap();
            if state.check.is_some() {
                state.check_status(false);
            }
            if state.check.is_some() || state.route.is_some()
                || !state.auto_mix.as_ref().is_some_and(AutoMix::due)
            {
                return;
            }
        }
        // Serialise with mic choice, pause and private tests. Gain writes can run
        // during device probes and are reapplied before the route is committed.
        let mut devices = self.devices.lock().unwrap();
        {
            let mut state = self.state.lock().unwrap();
            if state.check.is_some() || state.route.is_some()
                || !state.auto_mix.as_ref().is_some_and(AutoMix::due)
            {
                return;
            }
            state.auto_mix.as_mut().unwrap().status = "checking";
        }
        devices.pair = setup_runtime::cable_pair();
        devices.checked = Some(Instant::now());
        let render_ids = list(&devices.pair, "Render");
        let result = if render_ids.is_empty() || list(&devices.pair, "Capture").is_empty() {
            Err("waiting_cable")
        } else {
            self.open_automatic_route(&render_ids)
        };
        let mut state = self.state.lock().unwrap();
        let status = match result {
            Ok((id, mut route)) => {
                match state.controls().and_then(|controls| {
                    route.set_web_audio(state.web_broadcast, state.web_target);
                    route.configure(controls);
                    op(&mut state.control, json!({"op":"mic_started","id":id,"managed":true}))
                }) {
                    Ok(_) => {
                        state.route = Some(route);
                        "live"
                    }
                    Err(_) => "retrying",
                }
            }
            Err(reason) => reason,
        };
        let policy = state.auto_mix.as_mut().unwrap();
        policy.status = status;
        policy.next_attempt = Instant::now() + Duration::from_secs(5);
    }

    fn open_automatic_route(&self, render: &[String]) -> Result<(String, LiveRoute), &'static str> {
        let rows = runtime::inputs()?;
        let id = {
            let mut state = self.state.lock().unwrap();
            let selection = state.control.call(&json!({"op":"mic_state","rows":rows}))
                .map_err(|_| "retrying")?;
            exact_microphone(&selection).ok_or("waiting_mic")?.to_owned()
        };
        let mut controls = {
            let mut state = self.state.lock().unwrap();
            if state.control.call(&json!({"op":"gain_get"})).map_err(|_| "retrying")?["readError"] == true {
                return Err("saved_settings_unreadable");
            }
            state.controls().map_err(|_| "retrying")?
        };
        // Open the stream silent and apply current gains only when it is committed.
        controls.flags |= 3;
        let route = LiveRoute::open(
            &self.assets.join("libportaudio64bit.dll"), &id, render, controls,
            self.supported,
        )?;
        Ok((id, route))
    }
    pub(crate) fn shutdown(&self) {
        let mut state = self.state.lock().unwrap();
        state.check_status(true);
        state.stop(Value::Null);
    }
    pub(crate) fn handle(
        &self,
        method: &str,
        path: &str,
        origin: &str,
        headers: &[(String, String)],
        payload: NativeBody<'_>,
    ) -> Reply {
        self.request(method, path, origin, headers, payload)
            .unwrap_or_else(|e| e)
    }
    fn request(
        &self,
        method: &str,
        path: &str,
        origin: &str,
        headers: &[(String, String)],
        payload: NativeBody<'_>,
    ) -> Checked<Reply> {
        if matches!(path, "/mix/test" | "/mix/discord-presence") && origin != "http://127.0.0.1:41835" {
            return Err(failure(403, "desktop_required"));
        }
        if headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("cookie"))
        {
            return Err(failure(403, "cookie_free_request_required"));
        }
        let mut state = self.state.lock().unwrap();
        if path == "/mix/gains"
            && op(&mut state.control, json!({"op":"gain_get"}))?["readError"] == true
        {
            return Err(failure(503, "saved_settings_unreadable"));
        }
        let token = op(&mut state.control, json!({"op":"token","origin":origin}))?;
        if path == "/mix/web-peak" {
            let mut tokens = headers.iter().filter(|(key, _)| key.eq_ignore_ascii_case("X-Lum-Mix-Token"));
            let provided = tokens.next().map(|(_, value)| value.as_str());
            if provided.is_none() || provided != token.as_str() || tokens.next().is_some() {
                return Err(failure(403, "refresh_mix_settings"));
            }
            let target = state.web_target.filter(|_| state.global_pulse && state.web_playing);
            if let Some(target) = target {
                drop(state);
                let level = self.web_meter.lock().unwrap().sample(target.pid, target.created);
                let current = self.state.lock().unwrap();
                if current.global_pulse && current.web_playing && current.web_target == Some(target) {
                    if let Some(peak) = level { return Ok((200, json!({"state":"ready", "peak":peak}))); }
                }
            }
            return Ok((200, json!({"state":"no_local_signal"})));
        }
        let mut body = Value::Null;
        if method == "POST" {
            let provided: Vec<_> = headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("X-Lum-Mix-Token"))
                .map(|(_, v)| v)
                .collect();
            let parse = || -> Checked<Value> {
                let mime = headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("Content-Type"))
                    .map_or("", |(_, v)| v.as_str());
                if !mime
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("application/json")
                {
                    return Err(if path == "/mix/mic" {
                        failure(415, "expected_json")
                    } else {
                        (415, Value::Null)
                    });
                }
                if payload.oversized {
                    let limit = payload_limit(path);
                    return Err((
                        413,
                        json!(format!(
                            "Maximum request body size {limit} exceeded, actual body size {}",
                            limit + 1
                        )),
                    ));
                }
                decode_charset(mime, payload.bytes)
                    .and_then(|bytes| profile::decode(&bytes).ok())
                    .map(Value::Object)
                    .ok_or_else(|| {
                        failure(
                            400,
                            if path == "/mix/preferences" {
                                "invalid_preferences"
                            } else {
                                "invalid_settings"
                            },
                        )
                    })
            };
            if path == "/mix/mic" {
                body = parse()?;
                if op(&mut state.control, json!({"op":"validate_mic","body":body}))? != true {
                    return Err(failure(400, "invalid_settings"));
                }
            }
            if op(
                &mut state.control,
                json!({"op":"authorize","origin":origin,"provided":provided,"body":body}),
            )?
            .is_null()
            {
                return Err(failure(
                    403,
                    if path == "/mix/preferences" {
                        "refresh_settings"
                    } else {
                        "refresh_mix_settings"
                    },
                ));
            }
            if path != "/mix/mic" {
                body = parse()?;
            }
        }
        match path {
            "/mix/gains" => {
                let mut write_failed = false;
                if method == "POST" {
                    if op(
                        &mut state.control,
                        json!({"op":"validate_gain","patch":body}),
                    )? != true
                    {
                        return Err(failure(400, "invalid_settings"));
                    }
                    let prop = op(&mut state.control, json!({"op":"gain_plan","patch":body}))?;
                    if let Some(v) = prop.as_object() {
                        if profile::save_profile(&self.profile.join("output-gains.json"), v)
                            .is_err()
                        {
                            write_failed = true;
                        } else {
                            op(
                                &mut state.control,
                                json!({"op":"gain_commit","profile":prop}),
                            )?;
                            state.configure()?;
                        }
                    }
                }
                let g = op(&mut state.control, json!({"op":"gain_get"}))?;
                let mut reply = object_merge(
                    g["gains"].clone(),
                    json!({"engineAvailable":true,"routeActive":state.live().is_some(),"revision":g["revision"],"token":token}),
                );
                if write_failed {
                    reply["error"] = json!("settings_not_saved");
                }
                Ok((if write_failed { 503 } else { 200 }, reply))
            }
            "/mix/duck" => {
                if method == "POST" {
                    let prop = op(&mut state.control, json!({"op":"duck_plan","body":body}))?;
                    if let Some(v) = prop.as_object() {
                        profile::save_profile(&self.profile.join("mixer-ducking.json"), v)
                            .map_err(|_| failure(503, "settings_not_saved"))?;
                        op(
                            &mut state.control,
                            json!({"op":"duck_commit","settings":prop}),
                        )?;
                        state.configure()?;
                    }
                } else if op(&mut state.control, json!({"op":"duck_get"}))?["bad"] == true {
                    return Err(failure(503, "settings_unavailable"));
                }
                let controls = state.controls()?;
                let route = state.live();
                let active = route.is_some();
                let metric = route.map(LiveRoute::metrics);
                let (source, edition) = route.map_or(("off", None), LiveRoute::source);
                let broadcast = state.web_broadcast;
                let snapshot = op(
                    &mut state.control,
                    json!({"op":"duck_state","mixer":true,"active":active,
                    "present":broadcast && metric.as_ref().is_some_and(|m|m.music!=0),
                    "reduction":if broadcast {metric.as_ref().map_or(0.,|m|m.reduction)} else {0.},
                    "micMuted":controls.flags&1!=0||controls.mic==0.,"musicMuted":controls.flags&2!=0||controls.music==0.}),
                )?;
                Ok((
                    200,
                    object_merge(
                        snapshot,
                        json!({"token":token,"spotifyCapture":source,"spotifyEdition":edition,
                            "spotifyPlayer":"web","spotifyWebBroadcast":broadcast}),
                    ),
                ))
            }
            "/mix/preferences" => {
                drop(state);
                // Apply live preference changes in the same order as the saved profile.
                let worker = self.chatbox.lock().unwrap();
                let settings = if method == "POST" {
                    let obj = body
                        .as_object()
                        .ok_or_else(|| failure(400, "invalid_preferences"))?;
                    let patch = body["settings"]
                        .as_object()
                        .filter(|v| !v.is_empty() && profile::valid_studio_settings(v))
                        .ok_or_else(|| failure(400, "invalid_preferences"))?;
                    let migrate = body["migrate"] == true;
                    if obj.keys().any(|k| k != "settings" && k != "migrate")
                        || body.get("migrate").is_some_and(|x| !x.is_boolean())
                        || (migrate && patch.keys().any(|key| matches!(
                            key.as_str(), "vrchatNowPlaying" | "vrchatDestination" | "vrchatOscPort" | "spotifyWebBroadcast"
                        )))
                    {
                        return Err(failure(400, "invalid_preferences"));
                    }
                    profile::studio_preferences(
                        &self.profile.join("studio-preferences.json"),
                        Some(patch),
                        migrate,
                    )
                } else {
                    profile::studio_preferences(
                        &self.profile.join("studio-preferences.json"),
                        None,
                        false,
                    )
                }
                .map_err(|_| failure(503, "preferences_unavailable"))?;
                self.configure_audio_player(&settings);
                if let Some(chatbox) = worker.as_ref() {
                    chatbox.configure(&settings);
                }
                Ok((200, json!({
                    "settings":settings, "token":token, "spotifyWebPlaying":self.state.lock().unwrap().web_playing,
                    "vrchatChatbox":worker.is_some(), "vrchatChatboxOptions":worker.is_some()
                })))
            }
            "/mix/chatbox-connection" => {
                drop(state);
                let worker = self.chatbox.lock().unwrap();
                let path = self.profile.join("studio-preferences.json");
                let settings = profile::current_studio_preferences(&path)
                    .map_err(|_| failure(503, "preferences_unavailable"))?;
                Ok((200, Chatbox::connection(worker.as_ref(), &settings)))
            }
            "/mix/discord-presence" => {
                drop(state);
                let mut controller = self.discord.lock().unwrap();
                let presence = controller.as_mut().ok_or_else(|| failure(503, "discord_unavailable"))?;
                if method == "POST" {
                    presence.save(&body).map_err(|(status,reason)| failure(status,reason))?;
                }
                Ok((200, presence.snapshot(token)))
            }
            "/mix/mic" => {
                drop(state);
                self.mic(origin, body, token)
            }
            "/mix/test" => {
                let action = if method == "GET" { "status" } else {
                    match (body.as_object().map(|fields| fields.len()), body["action"].as_str()) {
                        (Some(1), Some("start")) => "start",
                        (Some(2), Some("stop")) if body["id"].is_string() => "stop",
                        _ => return Err(failure(400, "invalid_settings")),
                    }
                };
                let stop = action == "stop" && state.check.as_ref().is_some_and(|c| Some(c.id.as_str()) == body["id"].as_str());
                let status = state.check_status(stop);
                if action != "start" || state.check.is_some() {
                    return Ok((200, object_merge(status, json!({"token":token}))));
                }
                drop(state);
                self.start_check(token)
            }
            _ => Err((404, Value::Null)),
        }
    }
    fn start_check(&self, token: Value) -> Checked<Reply> {
        // Match the device-before-state lock ordering of the normal route.
        let mut devices = self.devices.lock().unwrap();
        let mut state = self.state.lock().unwrap();
        let managed = state.auto_mix.is_some();
        if state.route.is_some() || state.auto_mix.as_ref().is_some_and(|policy| policy.enabled == Some(true)) {
            return Err(failure(409, "route_already_active"));
        }
        if state.check.is_none() {
            drop(state);
            let rows = runtime::inputs().map_err(|code| failure(409, code))?;
            if devices.checked.is_none_or(|t| t.elapsed() >= Duration::from_secs(30)) {
                devices.pair = setup_runtime::cable_pair();
                devices.connected = setup_runtime::connected_headsets();
                devices.checked = Some(Instant::now());
            }
            state = self.state.lock().unwrap();
            let selection = op(&mut state.control, json!({"op":"mic_state","rows":rows,"connected":devices.connected}))?;
            let mic = (if managed { exact_microphone(&selection) } else { selection["selectedId"].as_str() }).ok_or_else(|| failure(409,
                if selection["mode"] == "manual" { "selected_input_unavailable" } else { "no_input" }))?;
            let ids = list(&devices.pair, "Render");
            let id = crate::private_http::token().ok_or_else(|| failure(503, "test_unavailable"))?;
            let mut route = LiveRoute::private_check(&self.assets.join("libportaudio64bit.dll"), mic, &ids,
                state.controls()?, self.supported)
                .map_err(|code| failure(409, code))?;
            route.set_web_audio(state.web_broadcast, state.web_target);
            state.check = Some(PrivateCheck { id, route, deadline: Instant::now() + Duration::from_secs(8), has_cable: !ids.is_empty() });
        }
        Ok((200, object_merge(state.check_status(false), json!({"token":token}))))
    }
    fn mic(&self, origin: &str, body: Value, token: Value) -> Checked<Reply> {
        let action = body["action"].as_str().unwrap_or("");
        let mut dev = self.devices.lock().unwrap();
        let (managed, saved_mic) = {
            let state = self.state.lock().unwrap();
            (state.auto_mix.is_some(), state.auto_mix.as_ref().is_some_and(|mix| mix.enabled.is_some()))
        };
        if matches!(action, "choose" | "pause" | "resume") {
            if !managed || origin != "http://127.0.0.1:41835" {
                return Err(failure(403, "desktop_required"));
            }
        } else if managed && !action.is_empty() {
            return Err(failure(409, "refresh_mix_settings"));
        }
        if action == "pause" {
            self.update_auto_mix(&mut self.state.lock().unwrap(), &body, &[])?;
        }
        if matches!(action, "start" | "setup" | "select") {
            let mut state = self.state.lock().unwrap();
            if state.check.is_some() && state.check_status(false)["state"] == "running" {
                return Err(failure(409, "test_in_progress"));
            }
        }
        if matches!(action, "release" | "stop") {
            let mut s = self.state.lock().unwrap();
            let error = s.apply_stop_command(origin, &body)?;
            if !error.is_null() {
                return Self::snapshot(&mut s, &dev, &[], token, 409, error);
            }
        }
        let rows = runtime::inputs();
        if matches!(action, "start" | "setup")
            || dev
                .checked
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(30))
        {
            dev.pair = setup_runtime::cable_pair();
            if !managed || matches!(action, "start" | "setup") {
                dev.connected = setup_runtime::connected_headsets();
            } else if !saved_mic {
                // The initial mic suggestion can use attached Windows devices.
                // Only an explicit device scan should connect to a starting VR runtime.
                dev.connected = crate::vr_discovery::physical().unwrap_or_default()
                    .into_iter().collect::<Vec<_>>().join(" ").to_lowercase();
            }
            dev.checked = Some(Instant::now());
        }
        let rows = match rows {
            Ok(rows) => rows,
            Err(_) => {
                return Self::snapshot(
                    &mut self.state.lock().unwrap(),
                    &dev,
                    &[],
                    token,
                    503,
                    json!("route_unavailable"),
                );
            }
        };
        let mut s = self.state.lock().unwrap();
        if matches!(action, "choose" | "resume") {
            self.update_auto_mix(&mut s, &body, &rows)?;
        }
        let mut owner = None;
        if !managed && !matches!(action, "" | "release" | "stop") {
            let ready =
                !list(&dev.pair, "Render").is_empty() && !list(&dev.pair, "Capture").is_empty();
            let no_route = s.route.is_none();
            let plan = op(
                &mut s.control,
                json!({"op":"mic_plan","body":body,"origin":origin,"rows":rows,"connected":dev.connected,
                "routeAvailable":no_route,"cableReady":ready,"cableError":dev.pair["error"]}),
            )?;
            if !plan["routeError"].is_null() {
                return Self::snapshot(&mut s, &dev, &rows, token, 409, plan["routeError"].clone());
            }
            match plan["action"].as_str() {
                Some("select") => {
                    let saved = json!({"schema":1,"id":plan["id"]});
                    if profile::save_profile(
                        &self.profile.join("microphone-input.json"),
                        saved.as_object().unwrap(),
                    )
                    .is_err()
                    {
                        return Self::snapshot(
                            &mut s,
                            &dev,
                            &rows,
                            token,
                            503,
                            json!("settings_not_saved"),
                        );
                    }
                    op(&mut s.control, json!({"op":"mic_selected","id":plan["id"]}))?;
                }
                Some("start") => {
                    drop(s);
                    let alias = setup_runtime::ensure_alias();
                    dev.alias_error = alias["aliasError"].clone();
                    for key in ["captureName", "captureAlias"] {
                        dev.pair[key] = alias[key].clone();
                    }
                    let mut guard = self.state.lock().unwrap();
                    let mut controls = guard.controls()?;
                    drop(guard);
                    // A preference or gain write can finish during open. Commit using
                    // the latest source and fader values before either input is audible.
                    controls.flags |= 3;
                    let route = LiveRoute::open(
                        &self.assets.join("libportaudio64bit.dll"),
                        plan["id"].as_str().unwrap_or(""),
                        &list(&dev.pair, "Render"),
                        controls,
                        self.supported,
                    );
                    s = self.state.lock().unwrap();
                    match route {
                        Ok(mut r) => {
                            r.set_web_audio(s.web_broadcast, s.web_target);
                            r.configure(s.controls()?);
                            op(
                                &mut s.control,
                                json!({"op":"mic_started","id":plan["id"],"origin":origin,"token":token,"ownerToken":plan["ownerToken"]}),
                            )?;
                            s.route = Some(r);
                            owner = Some(plan["ownerToken"].clone());
                        }
                        Err(e) => return Self::snapshot(&mut s, &dev, &rows, token, 409, json!(e)),
                    }
                }
                _ => {}
            }
        }
        let (status, mut out) = Self::snapshot(&mut s, &dev, &rows, token, 200, Value::Null)?;
        if let Some(owner) = owner {
            out["ownerToken"] = owner;
        }
        Ok((status, out))
    }

    fn update_auto_mix(&self, state: &mut State, body: &Value, rows: &[Value]) -> Checked<()> {
        let policy = state.auto_mix.as_ref().ok_or_else(|| failure(403, "desktop_required"))?;
        if policy.revision.is_empty() || body["revision"].as_str() != Some(&policy.revision) {
            return Err(failure(409, "refresh_mix_settings"));
        }
        let action = body["action"].as_str().unwrap_or_default();
        if action != "pause" && state.check.is_some() && state.check_status(false)["state"] == "running" {
            return Err(failure(409, "test_in_progress"));
        }
        let selection = op(&mut state.control, json!({"op":"mic_state","rows":rows}))?;
        let id = match action {
            "choose" => body["id"].as_str().filter(|id| rows.iter().any(|row| row["id"].as_str() == Some(*id))),
            "resume" => exact_microphone(&selection),
            "pause" => selection["savedId"].as_str(),
            _ => None,
        }.filter(|id| !id.is_empty()).ok_or_else(|| failure(409, "selected_input_unavailable"))?;
        let enabled = match action {
            "pause" => false,
            "resume" => true,
            _ => state.auto_mix.as_ref().unwrap().enabled != Some(false),
        };
        let mut next = AutoMix::new(Some(enabled));
        if next.revision.is_empty() {
            return Err(failure(503, "settings_not_saved"));
        }
        let settings = json!({"schema":1,"id":id,"autoMix":enabled});
        if action == "pause" {
            state.stop(Value::Null);
            // A failed disk write still stops the microphone for this session.
            // Keep the revision so the UI can retry the same pause.
            let current = state.auto_mix.as_mut().unwrap();
            current.enabled = Some(false);
            current.status = "pause_not_saved";
        }
        if profile::save_profile(&self.profile.join("microphone-input.json"), settings.as_object().unwrap()).is_err() {
            return Err(failure(503, if action == "pause" { "pause_not_saved" } else { "settings_not_saved" }));
        }
        if action == "choose" && selection["savedId"] != id {
            state.stop(Value::Null);
        }
        op(&mut state.control, json!({"op":"mic_load","profile":settings,"bad":false}))?;
        next.status = if enabled { "checking" } else { "waiting_cable" };
        state.auto_mix = Some(next);
        Ok(())
    }
    fn snapshot(
        s: &mut State,
        d: &Devices,
        rows: &[Value],
        token: Value,
        status: u16,
        error: Value,
    ) -> Checked<Reply> {
        let mut selected = op(
            &mut s.control,
            json!({"op":"mic_state","rows":rows,"connected":d.connected,"cableError":d.pair["error"]}),
        )?;
        let route = s.live();
        let (source, edition) = route.map_or(("off", None), LiveRoute::source);
        let latency = route.map(LiveRoute::latency);
        if route.is_none() {
            selected["activeId"] = Value::Null;
        }
        if !error.is_null() {
            selected["error"] = error;
        }
        if let Some(policy) = &s.auto_mix {
            selected["autoMix"] = json!({
                "status": if policy.status == "pause_not_saved" { policy.status } else { policy.status(route.is_some()) },
                "revision":policy.revision,
            });
        }
        let ms = |s: f64| (s * 10000.).round() / 10.;
        Ok((
            status,
            object_merge(
                selected,
                json!({"inputs":rows,"token":token,"routeActive":route.is_some(),
            "cableReady":!list(&d.pair,"Capture").is_empty()&&!list(&d.pair,"Render").is_empty(),
            "captureName":d.pair["captureName"],"captureAlias":d.pair["captureAlias"].as_str().unwrap_or("unavailable"),
            "aliasError":d.alias_error,"spotifyCapture":source,"spotifyEdition":edition,"micRms":route.map(|r|r.metrics().rms.clamp(0.,1.)),
            "spotifyPlayer":"web","spotifyWebBroadcast":s.web_broadcast,
            "latencyMode":latency.map(|(m,_)|m),"latencyMs":latency.map(|(_,l)|json!({"input":ms(l[0]),"output":ms(l[1])}))}),
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };

    const ORIGIN: &str = "http://127.0.0.1:41835";
    const OTHER: &str = "http://localhost:41835";

    struct Profile(PathBuf);

    impl Profile {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "LummixMixerApi-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn open(&self) -> Mixer {
            Mixer::new(&self.0, &self.0, false)
        }
    }

    impl Drop for Profile {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn headers(values: &[(&str, &str)]) -> Vec<(String, String)> {
        values
            .iter()
            .map(|(key, value)| ((*key).into(), (*value).into()))
            .collect()
    }

    fn get(mixer: &Mixer, path: &str, origin: &str) -> Reply {
        mixer.handle(
            "GET",
            path,
            origin,
            &[],
            NativeBody {
                bytes: &[],
                oversized: false,
            },
        )
    }

    fn post(
        mixer: &Mixer,
        path: &str,
        origin: &str,
        fields: &[(&str, &str)],
        bytes: &[u8],
    ) -> Reply {
        mixer.handle(
            "POST",
            path,
            origin,
            &headers(fields),
            NativeBody {
                bytes,
                oversized: bytes.len() > payload_limit(path),
            },
        )
    }

    fn token(mixer: &Mixer, origin: &str) -> String {
        let (status, response) = get(mixer, "/mix/gains", origin);
        assert_eq!(status, 200);
        response["token"].as_str().unwrap().to_owned()
    }

    #[test]
    fn pulse_requires_its_origin_token_and_a_registered_playing_web_source() {
        let fixture = Profile::new();
        let mixer = fixture.open();
        let auth = token(&mixer, ORIGIN);
        let request = |origin, fields: &[(&str, &str)]| {
            mixer.handle("GET", "/mix/web-peak", origin, &headers(fields), NativeBody { bytes: &[], oversized: false })
        };
        let header = [("X-Lum-Mix-Token", auth.as_str())];
        assert_eq!(request(ORIGIN, &[]).0, 403);
        assert_eq!(request(OTHER, &header).0, 403);
        assert_eq!(request(ORIGIN, &header), (200, json!({"state":"no_local_signal"})));
        mixer.set_web_playing(true);
        mixer.configure_audio_player(json!({"globalPulse":true}).as_object().unwrap());
        assert_eq!(request(ORIGIN, &header), (200, json!({"state":"no_local_signal"})));
    }

    #[test]
    fn chatbox_options_validate_atomic_patches_and_recover_legacy_consent_safely() {
        use std::os::windows::fs::OpenOptionsExt;
        let fixture = Profile::new();
        let path = fixture.0.join("studio-preferences.json");
        let legacy = json!({"settings":{"vrchatNowPlaying":true,"snap":5}});
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let mixer = fixture.open();
        let route = "/mix/preferences";
        let (status, initial) = get(&mixer, route, ORIGIN);
        assert_eq!(status, 200);
        let mut upgraded = legacy["settings"].clone();
        upgraded["spotifyPlayer"] = json!("web");
        assert_eq!(initial["settings"], upgraded);
        assert_eq!(initial["vrchatChatboxOptions"], false);
        let fields = [
            ("Content-Type", "application/json"),
            ("X-Lum-Mix-Token", initial["token"].as_str().unwrap()),
        ];
        let save = |request: Value| {
            post(
                &mixer,
                route,
                ORIGIN,
                &fields,
                &serde_json::to_vec(&request).unwrap(),
            )
        };
        let patch = json!({"vrchatOscPort":65535,"vrchatDestination":"relay","vrchatUpdateSeconds":5,
            "vrchatRepeatSeconds":300,"vrchatClearOnPause":false,"vrchatMusicNote":false,
            "vrchatCaptionFormat":"custom-3","vrchatTemplate1":"{title}\r\n{artist}",
            "vrchatTemplate2":"🎵".repeat(150),"vrchatTemplate3":"{artist} / {title}"});
        let (status, saved) = save(json!({"settings":patch}));
        assert_eq!(status, 200);
        assert_eq!(saved["settings"]["vrchatNowPlaying"], true);
        for (key, value) in patch.as_object().unwrap() {
            assert_eq!(&saved["settings"][key], value);
        }
        let saved_bytes = fs::read(&path).unwrap();
        let bad_patch = br#"{"settings":{"vrchatNowPlaying":false}}"#;
        assert_eq!(
            post(&mixer, route, ORIGIN, &fields[..1], bad_patch),
            failure(403, "refresh_settings")
        );
        assert_eq!(
            post(&mixer, route, OTHER, &fields, bad_patch),
            failure(403, "refresh_settings")
        );
        for (key, value) in [
            ("vrchatOscPort", json!(0)),
            ("vrchatOscPort", json!(65536)),
            ("vrchatOscPort", json!("9000")),
            ("vrchatDestination", json!("remote")),
            ("vrchatCaptionFormat", json!("custom-4")),
            ("vrchatUpdateSeconds", json!(4)),
            ("vrchatUpdateSeconds", json!(121)),
            ("vrchatUpdateSeconds", json!(10.5)),
            ("vrchatRepeatSeconds", json!(14)),
            ("vrchatRepeatSeconds", json!(301)),
            ("vrchatRepeatSeconds", json!(-1)),
            ("vrchatMusicNote", json!(1)),
            ("vrchatClearOnPause", json!("false")),
            ("vrchatTemplate1", json!(true)),
            ("vrchatTemplate2", json!("🎵".repeat(151))),
            ("vrchatTemplate2", json!(" \n ")),
            ("vrchatTemplate3", json!((["one"; 10].join("\r\n")))),
            ("vrchatTemplate3", json!("\u{202e}")),
        ] {
            let mut mixed = json!({"settings":{"snap":10}});
            mixed["settings"][key] = value;
            assert_eq!(save(mixed), failure(400, "invalid_preferences"), "{key}");
        }
        for key in ["vrchatNowPlaying", "vrchatDestination", "vrchatOscPort"] {
            let mut migration = json!({"migrate":true,"settings":{}});
            migration["settings"][key] = saved["settings"][key].clone();
            assert_eq!(save(migration), failure(400, "invalid_preferences"));
        }
        {
            let _busy = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(fixture.0.join(".settings-lock"))
                .unwrap();
            assert_eq!(
                save(json!({"settings":{"vrchatNowPlaying":false,"vrchatRepeatSeconds":0}})),
                failure(503, "preferences_unavailable")
            );
        }
        assert_eq!(fs::read(&path).unwrap(), saved_bytes);
        assert_eq!(
            get(&fixture.open(), route, ORIGIN).1["settings"],
            saved["settings"]
        );
        fs::write(&path, b"corrupt").unwrap();
        let (status, recovered) = get(&mixer, route, ORIGIN);
        assert_eq!(status, 200);
        let mut expected = saved["settings"].clone();
        expected["vrchatNowPlaying"] = json!(false);
        assert_eq!(recovered["settings"], expected);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap()["settings"],
            expected
        );
    }

    #[test]
    fn automatic_mix_consent_pause_and_stale_controls_survive_host_restart() {
        let profile = Profile::new();
        let path = profile.0.join("microphone-input.json");
        let legacy = json!({"schema":1,"id":"desk"});
        profile::save_profile(&path, legacy.as_object().unwrap()).unwrap();
        let open = || Mixer::for_host(&profile.0, &profile.0, true, true);
        let rows = [json!({"id":"desk", "name":"Desk"}), json!({"id":"headset", "name":"Headset"})];
        let mixer = open();
        let mut state = mixer.state.lock().unwrap();
        let policy = state.auto_mix.as_ref().unwrap();
        assert_eq!(policy.status(false), "choose_mic");
        assert!(!policy.due());
        let first = policy.revision.clone();
        mixer.update_auto_mix(&mut state, &json!({"action":"choose","id":"desk","revision":first}), &rows).unwrap();
        assert!(state.auto_mix.as_ref().unwrap().due());
        let armed = state.auto_mix.as_ref().unwrap().revision.clone();
        mixer.update_auto_mix(&mut state, &json!({"action":"pause","revision":armed}), &[]).unwrap();
        assert_eq!(state.auto_mix.as_ref().unwrap().status(false), "paused");
        assert_eq!(mixer.update_auto_mix(&mut state, &json!({"action":"resume","revision":armed}), &rows),
            Err(failure(409, "refresh_mix_settings")));
        drop(state);
        let reopened = open();
        let mut state = reopened.state.lock().unwrap();
        let revision = state.auto_mix.as_ref().unwrap().revision.clone();
        assert_eq!(state.auto_mix.as_ref().unwrap().status(false), "paused");
        assert!(!state.auto_mix.as_ref().unwrap().due());
        assert_eq!(reopened.update_auto_mix(&mut state, &json!({"action":"resume","revision":revision}), &rows[1..]),
            Err(failure(409, "selected_input_unavailable")));
        reopened.update_auto_mix(&mut state, &json!({"action":"choose","id":"headset","revision":revision}), &rows).unwrap();
        assert_eq!(state.auto_mix.as_ref().unwrap().status(false), "paused");
        let revision = state.auto_mix.as_ref().unwrap().revision.clone();
        reopened.update_auto_mix(&mut state, &json!({"action":"resume","revision":revision}), &rows).unwrap();
        assert!(state.auto_mix.as_ref().unwrap().due());
        drop(state);
        let reopened = open();
        assert!(reopened.state.lock().unwrap().auto_mix.as_ref().unwrap().due());

        // The mirrored active policy must never restart the mic if the current
        // settings are missing or corrupt.
        fs::write(path, b"corrupt").unwrap();
        assert!(!open().state.lock().unwrap().auto_mix.as_ref().unwrap().due());
        let legacy_helper = profile.open();
        let body = json!({"action":"choose","id":"desk","revision":first});
        assert_eq!(legacy_helper.mic(ORIGIN, body.clone(), Value::Null),
            Err(failure(403, "desktop_required")));
        assert_eq!(reopened.mic(OTHER, body, Value::Null), Err(failure(403, "desktop_required")));
    }

    #[test]
    fn automatic_mix_keeps_the_exact_saved_microphone() {
        assert_eq!(exact_microphone(&json!({"savedId":"desk","selectedId":"desk"})), Some("desk"));
        assert_eq!(exact_microphone(&json!({"savedId":"desk","selectedId":"headset"})), None);
        assert_eq!(exact_microphone(&json!({"savedId":null,"selectedId":"headset"})), None);
    }

    #[test]
    fn picker_applies_only_confirmed_writes_and_preserves_consent_gains_and_mic_across_restart() {
        let fixture = Profile::new();
        let mic_path = fixture.0.join("microphone-input.json");
        let mic = br#"{"schema":1,"id":"chosen-mic","autoMix":true}"#;
        fs::write(&mic_path, mic).unwrap();
        let managed = || Mixer::for_host(&fixture.0, &fixture.0, false, true);
        let mixer = managed();
        let auth = token(&mixer, ORIGIN);
        let fields = [("X-Lum-Mix-Token", auth.as_str()), ("Content-Type", "application/json")];
        assert_eq!(post(&mixer, "/mix/gains", ORIGIN, &fields,
            br#"{"micGain":140,"musicGain":65,"micMuted":true,"musicMuted":false}"#).0, 200);
        let gains_path = fixture.0.join("output-gains.json");
        let stored_gains = fs::read(&gains_path).unwrap();
        let original = mixer.state.lock().unwrap().auto_mix.as_ref().unwrap().revision.clone();
        assert!(!mixer.state.lock().unwrap().web_broadcast);
        for broadcast in [true, false, true] {
            let patch = serde_json::to_vec(&json!({"settings":{"spotifyWebBroadcast":broadcast}})).unwrap();
            assert_eq!(post(&mixer, "/mix/preferences", ORIGIN, &fields, &patch).0, 200);
            let (status, next) = get(&mixer, "/mix/duck", ORIGIN);
            assert_eq!(status, 200);
            assert_eq!(next["spotifyPlayer"], "web");
            assert_eq!(next["spotifyWebBroadcast"], broadcast);
            let mut s = mixer.state.lock().unwrap();
            assert_eq!(s.auto_mix.as_ref().unwrap().revision, original);
            let controls = s.controls().unwrap();
            assert_eq!((controls.mic, controls.music, controls.flags & 3), (1.4, 0.65, 1));
            drop(s);
            assert_eq!(fs::read(&mic_path).unwrap(), mic);
            assert_eq!(fs::read(&gains_path).unwrap(), stored_gains);
            assert_eq!(managed().state.lock().unwrap().web_broadcast, broadcast);
        }
        assert_eq!(post(&mixer, "/mix/preferences", ORIGIN, &fields,
            br#"{"settings":{"spotifyWebBroadcast":false,"snap":99}}"#).0, 400);
        assert_eq!(post(&mixer, "/mix/preferences", ORIGIN, &fields,
            br#"{"settings":{"spotifyWebBroadcast":true},"migrate":true}"#).0, 400);
        assert!(mixer.state.lock().unwrap().web_broadcast);
        fs::write(fixture.0.join("studio-preferences.json"), b"broken").unwrap();
        let broken = managed();
        let s = broken.state.lock().unwrap();
        assert!(!s.web_broadcast);
        assert_eq!(s.auto_mix.as_ref().unwrap().enabled, Some(true));
    }

    #[test]
    fn cookie_duplicate_token_cross_origin_and_payload_precedence() {
        let profile = Profile::new();
        let mixer = profile.open();
        let token = token(&mixer, ORIGIN);
        let change = br#"{"micGain":75.125}"#;
        let wrong_origin = post(
            &mixer,
            "/mix/gains",
            OTHER,
            &[
                ("Content-Type", "application/json"),
                ("X-Lum-Mix-Token", &token),
            ],
            change,
        );
        assert_eq!(wrong_origin, failure(403, "refresh_mix_settings"));
        let duplicate = post(
            &mixer,
            "/mix/gains",
            ORIGIN,
            &[("X-Lum-Mix-Token", &token), ("x-lum-mix-token", &token)],
            change,
        );
        assert_eq!(duplicate, failure(403, "refresh_mix_settings"));
        let cookie = post(
            &mixer,
            "/mix/gains",
            ORIGIN,
            &[("X-Lum-Mix-Token", &token), ("cOoKiE", "")],
            change,
        );
        assert_eq!(cookie, failure(403, "cookie_free_request_required"));

        let long = vec![b'x'; 300];
        assert_eq!(
            post(
                &mixer,
                "/mix/gains",
                ORIGIN,
                &[("Content-Type", "application/json")],
                &long
            ),
            failure(403, "refresh_mix_settings")
        );
        assert_eq!(
            post(
                &mixer,
                "/mix/gains",
                ORIGIN,
                &[("X-Lum-Mix-Token", &token)],
                &long
            ),
            (415, Value::Null)
        );
        assert_eq!(
            post(
                &mixer,
                "/mix/gains",
                ORIGIN,
                &[
                    ("Content-Type", "application/json"),
                    ("X-Lum-Mix-Token", &token)
                ],
                &long
            )
            .0,
            413
        );
        assert_eq!(
            post(
                &mixer,
                "/mix/mic",
                ORIGIN,
                &[("Content-Type", "application/json")],
                &long
            )
            .0,
            413
        );
        assert_eq!(
            post(&mixer, "/mix/mic", ORIGIN, &[], &long),
            failure(415, "expected_json")
        );
        assert_eq!(get(&mixer, "/mix/gains", ORIGIN).1["revision"], 0);
        assert!(!profile.0.join("output-gains.json").is_file());
    }

    #[test]
    fn strict_network_json_and_declared_unicode_charset() {
        let fixture = Profile::new();
        let mixer = fixture.open();
        let token = token(&mixer, ORIGIN);
        let auth = ("X-Lum-Mix-Token", token.as_str());
        let json = ("Content-Type", "application/json");
        for input in [
            br#"{"settings":{"snap":5,"sna\u0070":10}}"#.as_slice(),
            br#"{"settings":{"closeToTray":null}}"#.as_slice(),
            br#"{"settings":{"spotifyWebSleep":"true"}}"#.as_slice(),
            br#"{"settings":{"spotifyWebSleep":1}}"#.as_slice(),
            br#"{"settings":{"spotifyWebMemorySaver":"false"}}"#.as_slice(),
            br#"{"settings":{"snap":{"extra":1,"extra":2}}}"#.as_slice(),
        ] {
            assert_eq!(
                post(&mixer, "/mix/preferences", ORIGIN, &[auth, json], input),
                failure(400, "invalid_preferences")
            );
        }
        for input in [
            br#"{"micGain":50,"micGain":100}"#.as_slice(),
            br#"{"micGain":1e999}"#.as_slice(),
            br#"[{"micGain":20}]"#.as_slice(),
        ] {
            assert_eq!(
                post(&mixer, "/mix/gains", ORIGIN, &[auth, json], input),
                failure(400, "invalid_settings")
            );
        }
        let wide: Vec<u8> = "{\"micGain\":75.125}"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let result = post(
            &mixer,
            "/mix/gains",
            ORIGIN,
            &[
                auth,
                ("cOnTeNt-TyPe", "Application/JSON; charset=\"UTF-16LE\""),
            ],
            &wide,
        );
        assert_eq!(result.0, 200);
        assert_eq!(result.1["micGain"], json!(75.125));
        assert_eq!(
            post(&mixer, "/mix/gains", ORIGIN, &[auth, json], &wide),
            failure(400, "invalid_settings")
        );
        let with_bom = b"\xef\xbb\xbf{\"musicMuted\":true}";
        assert_eq!(
            post(&mixer, "/mix/gains", ORIGIN, &[auth, json], with_bom),
            failure(400, "invalid_settings")
        );
        assert_eq!(
            post(
                &mixer,
                "/mix/gains",
                ORIGIN,
                &[auth, ("Content-Type", "application/json;charset=utf-8-sig")],
                with_bom
            )
            .0,
            200
        );
        assert_eq!(
            post(
                &mixer,
                "/mix/gains",
                ORIGIN,
                &[
                    auth,
                    ("Content-Type", "application/json;charset=not-a-charset")
                ],
                br#"{"micGain":90}"#
            ),
            failure(400, "invalid_settings")
        );
    }

    #[test]
    fn persisted_preferences_gains_duck_and_selected_mic_survive_a_restart() {
        let fixture = Profile::new();
        let mixer = fixture.open();
        let original = token(&mixer, ORIGIN);
        let update = [
            ("X-Lum-Mix-Token", original.as_str()),
            ("Content-Type", "application/json"),
        ];
        assert_eq!(
            post(
                &mixer,
                "/mix/gains",
                ORIGIN,
                &update,
                br#"{"micGain":83.625,"musicMuted":true}"#
            )
            .0,
            200
        );
        assert_eq!(
            post(
                &mixer,
                "/mix/duck",
                ORIGIN,
                &update,
                br#"{"enabled":false,"depthDb":8}"#
            )
            .0,
            200
        );
        assert_eq!(
            post(
                &mixer,
                "/mix/preferences",
                ORIGIN,
                &update,
                br#"{"settings":{"snap":10,"closeToTray":false,"spotifyWebSleep":true}}"#
            )
            .0,
            200
        );
        assert_eq!(
            post(
                &mixer,
                "/mix/preferences",
                ORIGIN,
                &update,
                br#"{"settings":{"snap":20,"globalPulse":true,"spotifyWebSleep":false},"migrate":true}"#
            )
            .0,
            200
        );
        let saved = json!({"schema":1,"id":"fixture microphone"});
        profile::save_profile(
            &fixture.0.join("microphone-input.json"),
            saved.as_object().unwrap(),
        )
        .unwrap();
        drop(mixer);
        fs::write(fixture.0.join("output-gains.json"), b"{broken").unwrap();
        let restored = fixture.open();
        let (status, gains) = get(&restored, "/mix/gains", ORIGIN);
        assert_eq!(status, 200);
        assert_eq!(gains["micGain"], json!(83.625));
        assert_eq!(gains["musicMuted"], true);
        assert_eq!(gains["revision"], 1);
        assert_eq!(gains["routeActive"], false);
        assert_ne!(gains["token"], original);
        assert_eq!(get(&restored, "/mix/duck", ORIGIN).1["depthDb"], 8);
        assert_eq!(get(&restored, "/mix/duck", ORIGIN).1["enabled"], false);
        assert_eq!(
            get(&restored, "/mix/preferences", ORIGIN).1["settings"],
            json!({"snap":10,"globalPulse":true,"closeToTray":false,"spotifyWebSleep":true,"spotifyPlayer":"web"})
        );
        let mut state = restored.state.lock().unwrap();
        let mic = state
            .control
            .call(&json!({"op":"mic_state","rows":[{"id":"fixture microphone"}]}))
            .unwrap();
        assert_eq!(mic["selectedId"], "fixture microphone");
        assert!(state.route.is_none());
    }

    #[test]
    fn validates_mic_actions_and_releases_only_the_matching_owner() {
        let fixture = Profile::new();
        let mixer = fixture.open();
        let current = token(&mixer, ORIGIN);
        let headers = [
            ("X-Lum-Mix-Token", current.as_str()),
            ("Content-Type", "application/json"),
        ];
        for invalid in [
            br#"{"action":"start","id":null}"#.as_slice(),
            br#"{"action":"release","ownerToken":123}"#.as_slice(),
            br#"{"action":"stop","ownerToken":"fake"}"#.as_slice(),
            br#"{"action":"select","id":"x","id":"y"}"#.as_slice(),
        ] {
            assert_eq!(
                post(&mixer, "/mix/mic", ORIGIN, &headers, invalid),
                failure(400, "invalid_settings")
            );
        }
        let current_other = token(&mixer, OTHER);
        let cross = [
            ("X-Lum-Mix-Token", current_other.as_str()),
            ("Content-Type", "application/json"),
        ];
        {
            let mut s = mixer.state.lock().unwrap();
            s.control
                .call(
                    &json!({"op":"mic_started","id":"virtual fixture","origin":ORIGIN,
                "token":"old owner source token","ownerToken":"owned nonce"}),
                )
                .unwrap();
        }
        let wrong = post(
            &mixer,
            "/mix/mic",
            ORIGIN,
            &headers,
            br#"{"action":"release","ownerToken":"wrong nonce"}"#,
        );
        assert_eq!(wrong.0, 409);
        assert_eq!(wrong.1["error"], "route_owner_changed");
        let wrong_origin = post(
            &mixer,
            "/mix/mic",
            OTHER,
            &cross,
            br#"{"action":"release","ownerToken":"owned nonce"}"#,
        );
        assert_eq!(wrong_origin.0, 409);
        assert_eq!(wrong_origin.1["error"], "route_owner_changed");
        let anonymous = post(
            &mixer,
            "/mix/mic",
            OTHER,
            &[
                ("X-Lum-Mix-Token", "old owner source token"),
                ("Content-Type", "application/json"),
            ],
            br#"{"action":"release","ownerToken":"owned nonce"}"#,
        );
        assert_eq!(anonymous, failure(403, "refresh_mix_settings"));
        let mut s = mixer.state.lock().unwrap();
        assert_eq!(
            s.control.call(&json!({"op":"mic_active"})).unwrap(),
            "virtual fixture"
        );
        assert!(s.route.is_none(), "fixture must never open personal input");
        assert_eq!(
            s.apply_stop_command(
                ORIGIN,
                &json!({"action":"release","ownerToken":"owned nonce"})
            )
            .unwrap(),
            Value::Null
        );
        assert_eq!(
            s.control.call(&json!({"op":"mic_active"})).unwrap(),
            Value::Null
        );
    }
}
