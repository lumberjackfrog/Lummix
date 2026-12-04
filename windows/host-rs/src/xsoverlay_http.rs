use crate::local_http::{LoopbackClient, Response as UpstreamResponse};
use crate::private_http::{
    self, has_header, header_values, parse_body, single_header, Listener, Request,
};
use serde_json::{json, Value};
use std::{
    ffi::OsString,
    fs,
    net::Ipv4Addr,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr::null_mut,
    slice,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
};
use tiny_http::Method;
#[path = "ovr_toolkit_http.rs"]
mod ovr_toolkit_http;

const HOST: &str = "127.0.0.1:41839";
const DESKTOP: &str = "http://127.0.0.1:41835";
const PANEL: &str = "http://127.0.0.1:41839";
const CONFIG: &str = "/lummix-addon";
const APPEARANCE: &str = "/appearance";
const CSP: &str = "default-src 'none'; script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'self' file: http://localhost:* http://127.0.0.1:*";
const LIMIT: usize = 512_000;
const GAIN_KEYS: [&str; 3] = ["micMuted", "musicMuted", "musicGain"];
const COLOR_KEYS: [&str; 4] = ["surface", "text", "accent", "rail"];

// The installed add-on listener and the named Spotify WebView live in the same host.
// A single in-memory snapshot is enough; titles and covers never enter a profile file.
struct Published {
    revision: u64,
    transport_revision: u64,
    media: Option<Arc<Value>>,
    window: usize,
    sequence: usize,
    pending: Option<(usize, &'static str, std::time::Instant)>,
}

static WEB_MEDIA: Mutex<Published> = Mutex::new(Published {
    revision: 0,
    transport_revision: 0,
    media: None,
    window: 0,
    sequence: 0,
    pending: None,
});
static WEB_CHANGED: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());

#[derive(Default)]
struct PlayerVolume {
    revision: u64,
    value: Option<u8>,
    step: u8,
    window: usize,
    sequence: usize,
    pending: Option<(usize, u8, std::time::Instant)>,
    awaiting_read: bool,
}
static PLAYER_VOLUME: std::sync::LazyLock<Mutex<PlayerVolume>> =
    std::sync::LazyLock::new(|| Mutex::new(PlayerVolume {step: 1, ..Default::default()}));

pub(crate) fn set_web_volume(value: Option<u8>, step: Option<u8>, window: usize) {
    let value = value.filter(|n| *n <= 100 && window != 0);
    let step = step.filter(|n| value.is_some() && (1..=100).contains(n)).unwrap_or(1);
    let owner = if value.is_some() { window } else { 0 };
    let Ok(mut volume) = PLAYER_VOLUME.lock() else { return };
    if volume.value == value && volume.step == step && volume.window == owner && !volume.awaiting_read { return; }
    volume.pending = None;
    volume.awaiting_read = false;
    volume.revision = volume.revision.wrapping_add(1);
    volume.value = value;
    volume.step = step;
    volume.window = owner;
    drop(volume);
    notify_web_wrist();
}

pub(crate) fn take_web_volume(id: usize, window: usize) -> Option<u8> {
    let mut volume = PLAYER_VOLUME.lock().ok()?;
    let (expected, value, issued) = volume.pending?;
    if id != expected || window != volume.window { return None; }
    volume.pending = None;
    if issued.elapsed() > std::time::Duration::from_secs(3) { return None; }
    volume.awaiting_read = true;
    Some(value)
}

fn queue_web_volume(body: &Value) -> u16 {
    let (Some(value), Some(revision)) = (body["playerVolume"].as_u64(), body["volumeRevision"].as_u64()) else { return 400 };
    if value > 100 || body.as_object().is_none_or(|fields| fields.len() != 2) { return 400; }
    let Ok(mut volume) = PLAYER_VOLUME.lock() else { return 503 };
    if volume.value.is_none() || volume.window == 0 || revision != volume.revision { return 409; }
    volume.sequence = volume.sequence.wrapping_add(1);
    let id = volume.sequence;
    let step = u64::from(volume.step);
    let target = if value == 100 { 100 } else { ((value + step / 2) / step * step).min(100) };
    volume.pending = Some((id, target as u8, std::time::Instant::now()));
    if unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
            volume.window as _, crate::desktop::WRIST_VOLUME, id, 0,
        )
    } == 0 {
        volume.pending = None;
        return 503;
    }
    202
}

fn notify_web_wrist() {
    if let Ok(mut serial) = WEB_CHANGED.0.lock() {
        *serial = serial.wrapping_add(1);
        WEB_CHANGED.1.notify_all();
    }
}

pub(crate) fn set_web_media(media: Option<Arc<Value>>, window: usize) {
    if let Ok(mut current) = WEB_MEDIA.lock() {
        current.revision = current.revision.wrapping_add(1);
        // A cover can finish while a tap is in flight. Only a different player, song,
        // playback state or available control makes that tap stale.
        let controls_changed = current.window != window
            || [
                "title",
                "artist",
                "playing",
                "canToggle",
                "canStop",
                "canPrevious",
                "canNext",
            ]
            .iter()
            .any(|key| {
                current.media.as_deref().and_then(|v| v.get(*key))
                    != media.as_deref().and_then(|v| v.get(*key))
            });
        if controls_changed {
            current.transport_revision = current.revision;
            current.pending = None;
        }
        current.media = media;
        current.window = window;
        drop(current);
        notify_web_wrist();
    }
}

pub(crate) fn take_web_action(id: usize, window: usize) -> Option<&'static str> {
    let mut current = WEB_MEDIA.lock().ok()?;
    let (expected, action, issued) = current.pending?;
    if current.window != window || id != expected {
        return None;
    }
    current.pending = None;
    (issued.elapsed() <= std::time::Duration::from_secs(3)).then_some(action)
}

fn queue_web_action(body: &Value) -> u16 {
    let Some(revision) = body["revision"].as_u64() else {
        return 400;
    };
    if body.as_object().is_none_or(|obj| obj.len() != 2) {
        return 400;
    }
    let Some(action) = ["toggle", "previous", "next", "stop"]
        .into_iter()
        .find(|action| body["webTransport"] == *action)
    else {
        return 400;
    };
    let Ok(mut current) = WEB_MEDIA.lock() else {
        return 503;
    };
    let capability = match action {
        "toggle" => "canToggle",
        "stop" => "canStop",
        "next" => "canNext",
        _ => "canPrevious",
    };
    if current
        .media
        .as_ref()
        .is_none_or(|media| media[capability] != true)
        || current.window == 0
        || current.transport_revision != revision
        || current
            .pending
            .is_some_and(|(_, _, issued)| issued.elapsed() < std::time::Duration::from_secs(3))
    {
        return 409;
    }
    current.sequence = current.sequence.wrapping_add(1);
    let id = current.sequence;
    current.pending = Some((id, action, std::time::Instant::now()));
    // WebView2 is apartment-threaded. Only a live command recorded here can be consumed
    // by this window message, which carries no command string or pointer across threads.
    if unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
            current.window as _,
            crate::desktop::WRIST_TRANSPORT,
            id,
            0,
        )
    } == 0
    {
        current.pending = None;
        return 503;
    }
    202
}

type Addon = extern "C" fn(action: u32, output: *mut u8, capacity: usize) -> usize;

struct Panel {
    ovr: Option<crate::ovr_toolkit::Service>,
    root: PathBuf,
    studio: PathBuf,
    mixer_port: u16,
    qa: bool,
    mixer: Mutex<()>,
    appearance: Mutex<(u64, Option<Value>)>,
    addon: Mutex<Box<dyn Fn(u32) -> Option<Value> + Send>>,
    token: String,
    web_transport_token: String,
    installed_wrist_token: String,
    owns_wrist: fn(&str) -> bool,
    web_waiter: AtomicBool,
}

fn panel_permitted(request: &Request) -> bool {
    let mut origins = header_values(request, "Origin");
    let origin_ok = match origins.next() {
        None => true,
        Some(PANEL) => origins.next().is_none(),
        _ => false,
    };
    origin_ok && has_header(request, "X-Lummix-Panel", "1")
}

fn send(request: Request, status: u16, body: Vec<u8>, mime: &str, cors: bool) {
    let mut headers = Vec::new();
    if mime.starts_with("text/html") {
        headers.push(("Content-Security-Policy", if request.target.starts_with("/web-player") {
            "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; connect-src 'self'; frame-ancestors 'self' file: http://localhost:* http://127.0.0.1:*"
        } else { CSP }));
    }
    if cors {
        headers.push(("Access-Control-Allow-Origin", DESKTOP));
        if status == 204 {
            headers.push(("Access-Control-Allow-Methods", "POST"));
            headers.push((
                "Access-Control-Allow-Headers",
                if request.target == APPEARANCE {
                    "Content-Type"
                } else {
                    "Content-Type, X-Lummix-Addon-Token"
                },
            ));
            headers.push((
                "Vary",
                "Origin, Access-Control-Request-Headers, Access-Control-Request-Method",
            ));
        } else {
            headers.push(("Vary", "Origin"));
        }
    }
    private_http::send(request, status, body, mime, &headers);
}

fn send_json(request: Request, status: u16, body: Value, cors: bool) {
    let body = if status == 204 {
        Vec::new()
    } else {
        body.to_string().into_bytes()
    };
    send(request, status, body, "application/json", cors);
}

fn reject(request: Request, status: u16, cors: bool) {
    send_json(request, status, json!({}), cors);
}

fn upstream(response: UpstreamResponse) -> Option<Value> {
    if response.status != 200 || response.body.len() > LIMIT {
        return None;
    }
    serde_json::from_slice(&response.body).ok()
}

fn valid_gains(value: &Value) -> bool {
    value.as_object().is_some_and(|body| {
        !body.is_empty()
            && body.iter().all(|(key, value)| match key.as_str() {
                "micMuted" | "musicMuted" => value.is_boolean(),
                "musicGain" => value.as_u64().is_some_and(|gain| gain <= 200),
                _ => false,
            })
    })
}

fn valid_appearance(value: &Value) -> bool {
    value.as_object().is_some_and(|colors| {
        colors.len() == COLOR_KEYS.len()
            && COLOR_KEYS.iter().all(|key| {
                colors
                    .get(*key)
                    .and_then(Value::as_str)
                    .is_some_and(|color| {
                        color.len() == 7
                            && color.starts_with('#')
                            && color.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
                    })
            })
    })
}

impl Panel {
    fn web_media(&self, request: Request) {
        let query = request.target.split_once('?').map_or("", |(_, query)| query);
        let option = |name| query.split('&').find_map(|pair| {
            let (key,value) = pair.split_once('=')?;
            (key == name).then_some(value)
        });
        let since = option("since").and_then(|v| v.parse::<u64>().ok());
        let colors = option("palette").and_then(|v| v.parse::<u64>().ok());
        let volume_since = option("volume").and_then(|v| v.parse::<u64>().ok());
        // Clients without a volume cursor retain their media and color semantics.
        let watches_volume = option("volume").is_some();
        struct Snapshot {
            media_revision: u64,
            transport: u64,
            media: Option<Arc<Value>>,
            color_revision: u64,
            appearance: Option<Value>,
            volume_revision: u64,
            volume: Option<u8>,
            step: u8,
        }
        let current = || {
            let media = WEB_MEDIA.lock().ok()?;
            let palette = self.appearance.lock().ok()?;
            let volume = PLAYER_VOLUME.lock().ok()?;
            Some(Snapshot {
                media_revision: media.revision, transport: media.transport_revision, media: media.media.clone(),
                color_revision: palette.0, appearance: palette.1.clone(),
                volume_revision: volume.revision, volume: volume.value, step: volume.step,
            })
        };
        let unchanged = |data: &Snapshot| since == Some(data.media_revision)
            && colors == Some(data.color_revision) && (!watches_volume || volume_since == Some(data.volume_revision));
        let Ok(serial) = WEB_CHANGED.0.lock() else { return reject(request, 503, false) };
        let Some(mut data) = current() else { return reject(request, 503, false) };
        if option("wait") == Some("1") && unchanged(&data) {
            if self.web_waiter.swap(true, Ordering::AcqRel) { return reject(request, 429, false); }
            let before = *serial;
            let waited = WEB_CHANGED.1.wait_timeout_while(
                serial, std::time::Duration::from_millis(1800), |current| *current == before,
            );
            self.web_waiter.store(false, Ordering::Release);
            if waited.is_err() { return reject(request, 503, false); }
            drop(waited);
            let Some(latest) = current() else { return reject(request, 503, false) };
            data = latest;
        } else {
            drop(serial);
        }
        if unchanged(&data) { return send_json(request, 204, Value::Null, false); }
        let mut packet = json!({
            "revision":data.media_revision, "transportRevision":data.transport,
            "colorRevision":data.color_revision, "appearance":data.appearance,
            "volumeRevision":data.volume_revision, "playerVolume":data.volume, "playerVolumeStep":data.step,
        });
        if since != Some(data.media_revision) { packet["media"] = json!(data.media.as_deref()); }
        send_json(request, 200, packet, false);
    }

    fn asset(&self, route: &str) -> Option<(PathBuf, &'static str)> {
        match route {
            "/wrist" => Some((
                self.root.join("xsoverlay-panel.html"),
                "text/html; charset=utf-8",
            )),
            "/controls-bridge.js" => {
                Some((self.studio.join("controls-bridge.js"), "text/javascript"))
            }
            "/controls.wasm" => Some((self.studio.join("controls.wasm"), "application/wasm")),
            _ => None,
        }
    }

    fn config(&self, request: Request, action: u32) {
        let result = self.addon.lock().ok().and_then(|callback| callback(action));
        let Some(Value::Object(mut response)) = result else {
            return reject(request, 503, true);
        };
        let expected = if action == 1 { "ready" } else { "installable" };
        let status =
            if action == 0 || response.get("state").and_then(Value::as_str) == Some(expected) {
                200
            } else {
                409
            };
        response.insert("token".into(), json!(self.token));
        send_json(request, status, Value::Object(response), true);
    }

    fn mixer_data(&self, step: bool, patch: Option<Value>) -> Option<Value> {
        let client = LoopbackClient::at_qa_address(self.qa).ok()?;
        if step {
            let response = upstream(
                client
                    .get(self.mixer_port, "/mix/preferences", true, LIMIT + 1)
                    .ok()?,
            )?;
            let snap = response
                .get("settings")
                .and_then(|settings| settings.get("snap"));
            return Some(json!({"step": match snap {
                None => 10,
                Some(snap) => snap.as_u64().filter(|value| matches!(value, 5 | 10 | 20)).unwrap_or(1),
            }}));
        }
        let _guard = self.mixer.lock().ok()?;
        let mut values = upstream(
            client
                .get(self.mixer_port, "/mix/gains", true, LIMIT + 1)
                .ok()?,
        )?;
        if let Some(patch) = patch {
            let token = values.get("token")?.as_str()?;
            values = upstream(
                client
                    .post_studio_json(
                        self.mixer_port,
                        "/mix/gains",
                        token,
                        patch.to_string().as_bytes(),
                        LIMIT + 1,
                    )
                    .ok()?,
            )?;
        }
        let mut public = serde_json::Map::new();
        for key in GAIN_KEYS {
            public.insert(key.into(), values.get(key)?.clone());
        }
        let mut public = Value::Object(public);
        if !valid_gains(&public) {
            return None;
        }
        if let Some(appearance) = self
            .appearance
            .lock()
            .ok()
            .and_then(|value| value.1.clone())
        {
            public["appearance"] = appearance;
        }
        Some(public)
    }

    fn controls(&self, request: Request, step: bool, patch: Option<Value>) {
        match self.mixer_data(step, patch) {
            Some(data) => send_json(request, 200, data, false),
            None => send_json(request, 503, json!({"error": "Mixer unavailable"}), false),
        }
    }

    fn handle(&self, mut request: Request) {
        if !has_header(&request, "Host", HOST) {
            return reject(request, 403, false);
        }
        if request.target.starts_with("/ovr-toolkit/") {
            return ovr_toolkit_http::handle(self, request);
        }
        let method = request.method.clone();
        let config = request.target.as_str() == CONFIG;
        let appearance = request.target.as_str() == APPEARANCE;
        let control = request.target.as_str() == "/controls";
        let desktop = has_header(&request, "Origin", DESKTOP);
        match method {
            Method::Get => {
                let route = request
                    .target
                    .split_once('?')
                    .map_or(request.target.as_str(), |(path, _)| path);
                if let Some((asset, mime)) = self.asset(route) {
                    return match fs::read(asset) {
                        Ok(bytes) => send(request, 200, bytes, mime, false),
                        Err(_) => reject(request, 404, false),
                    };
                }
                match route {
                    CONFIG if desktop => self.config(request, 0),
                    "/web-player" => send(
                        request,
                        200,
                        include_bytes!("../../xsoverlay-web-media.html").to_vec(),
                        "text/html; charset=utf-8",
                        false,
                    ),
                    "/web-media" if panel_permitted(&request) => self.web_media(request),
                    "/controls"
                        if request.target == "/controls?web-transport=1"
                            && panel_permitted(&request) =>
                    {
                        let installed_wrist = single_header(&request, "X-Lummix-Wrist-Proof")
                            .is_some_and(self.owns_wrist);
                        if single_header(&request, "X-Lummix-Wrist-Proof").is_some() && !installed_wrist {
                            return reject(request, 403, false);
                        }
                        send_json(
                            request,
                            200,
                            json!({"token":if installed_wrist {&self.installed_wrist_token} else {&self.web_transport_token},
                                "installedWrist":installed_wrist}),
                            false,
                        )
                    }
                    "/controls" | "/step" if panel_permitted(&request) => {
                        let step = route == "/step";
                        self.controls(request, step, None);
                    }
                    CONFIG | "/controls" | "/step" | "/web-media" => reject(request, 403, false),
                    _ => reject(request, 404, false),
                }
            }
            Method::Options => {
                let fields = single_header(&request, "Access-Control-Request-Headers")
                    .unwrap_or("")
                    .split(',')
                    .map(|part| part.trim().to_ascii_lowercase())
                    .collect::<std::collections::HashSet<_>>();
                if desktop
                    && has_header(&request, "Access-Control-Request-Method", "POST")
                    && fields.contains("content-type")
                    && ((appearance && fields.len() == 1)
                        || (config && fields.len() == 2 && fields.contains("x-lummix-addon-token")))
                {
                    send_json(request, 204, Value::Null, true);
                } else {
                    reject(request, 403, false);
                }
            }
            Method::Post => {
                if !(((config || appearance) && desktop) || (control && panel_permitted(&request)))
                {
                    return reject(request, 403, false);
                }
                if config && !has_header(&request, "X-Lummix-Addon-Token", &self.token) {
                    return reject(request, 403, true);
                }
                let body = match parse_body(&mut request) {
                    Ok(body) => body,
                    Err(status) => return reject(request, status, config || appearance),
                };
                if config {
                    if body == json!({"action":"install"}) {
                        self.config(request, 1);
                    } else if body == json!({"action":"remove"}) {
                        self.config(request, 2);
                    } else {
                        reject(request, 400, true);
                    }
                } else if appearance {
                    if !valid_appearance(&body) {
                        return reject(request, 400, true);
                    }
                    let Ok(mut palette) = self.appearance.lock() else {
                        return reject(request, 503, true);
                    };
                    let changed = palette.1.as_ref() != Some(&body);
                    if changed {
                        palette.0 = palette.0.wrapping_add(1);
                        palette.1 = Some(body);
                    }
                    drop(palette);
                    if changed {
                        notify_web_wrist();
                    }
                    send_json(request, 204, Value::Null, true);
                } else if body.get("playerVolume").is_some() {
                    if !has_header(&request, "Origin", PANEL)
                        || !has_header(&request, "X-Lummix-Web-Transport", &self.installed_wrist_token) {
                        return reject(request, 403, false);
                    }
                    let status = queue_web_volume(&body);
                    send_json(request, status, json!({"queued":status==202}), false);
                } else if body.get("webTransport").is_some() {
                    if !has_header(&request, "Origin", PANEL)
                        || !(has_header(&request, "X-Lummix-Web-Transport", &self.web_transport_token)
                            || has_header(&request, "X-Lummix-Web-Transport", &self.installed_wrist_token))
                    {
                        return reject(request, 403, false);
                    }
                    let status = queue_web_action(&body);
                    send_json(request, status, json!({"queued":status==202}), false);
                } else if body.get("musicGain").is_none() && valid_gains(&body) {
                    self.controls(request, false, Some(body));
                } else {
                    reject(request, 400, false);
                }
            }
            _ => reject(request, 405, false),
        }
    }
}

pub fn open_native(
    root: PathBuf,
    bind: u16,
    mixer_port: u16,
    callback: impl Fn(u32) -> Option<Value> + Send + 'static,
    address: Ipv4Addr,
) -> Option<(Listener, u16)> {
    open_with_wrist_verifier(root, bind, mixer_port, callback, address, crate::xsoverlay::owns_wrist_key)
}

pub(crate) fn open_with_wrist_verifier(
    root: PathBuf,
    bind: u16,
    mixer_port: u16,
    callback: impl Fn(u32) -> Option<Value> + Send + 'static,
    address: Ipv4Addr,
    owns_wrist: fn(&str) -> bool,
) -> Option<(Listener, u16)> {
    if !root.join("xsoverlay-panel.html").is_file() {
        return None;
    }
    let studio = if root.join("controls.wasm").is_file() {
        root.clone()
    } else {
        root.parent()?.join("studio")
    };
    let state = Panel {
        ovr: if address == Ipv4Addr::LOCALHOST { crate::ovr_toolkit::Service::new() } else { None },
        root,
        studio,
        mixer_port,
        qa: address.octets()[3] == 2,
        mixer: Mutex::new(()),
        appearance: Mutex::new((0, None)),
        addon: Mutex::new(Box::new(callback)),
        token: private_http::token()?,
        web_transport_token: private_http::token()?,
        installed_wrist_token: private_http::token()?,
        owns_wrist,
        web_waiter: AtomicBool::new(false),
    };
    // One outstanding wrist media notification leaves both normal request workers available.
    private_http::listen_workers(address, bind, 3, move |request| state.handle(request))
}

#[no_mangle]
pub unsafe extern "C" fn lummix_wrist_start(
    root: *const u16,
    length: usize,
    bind: u16,
    mixer_port: u16,
    callback: Option<Addon>,
    qa: bool,
    port: *mut u16,
) -> *mut Listener {
    if root.is_null() || port.is_null() || length == 0 || length > 32_767 || mixer_port == 0 {
        return null_mut();
    }
    let Some(callback) = callback else {
        return null_mut();
    };
    let root = PathBuf::from(OsString::from_wide(slice::from_raw_parts(root, length)));
    let address = Ipv4Addr::new(127, 0, 0, if qa { 2 } else { 1 });
    let Some((listener, bound)) = open_native(
        root,
        bind,
        mixer_port,
        move |action| {
            let mut bytes = [0; 4096];
            let size = callback(action, bytes.as_mut_ptr(), bytes.len());
            serde_json::from_slice(bytes.get(..size)?).ok()
        },
        address,
    ) else {
        return null_mut();
    };
    port.write(bound);
    Box::into_raw(Box::new(listener))
}

#[no_mangle]
pub unsafe extern "C" fn lummix_wrist_stop(listener: *mut Listener) {
    if !listener.is_null() {
        drop(Box::from_raw(listener));
    }
}
