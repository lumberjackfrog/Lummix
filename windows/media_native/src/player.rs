use super::{
    artwork, control, processes, retain_session, selected_target, session, source, store_paths,
    timeline, window_player, PlaybackStatus, Session, STORE_PLAYER,
};
use serde_json::{json, Value};
use std::{
    io::ErrorKind,
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::{
    core::{Result, PCWSTR},
    Win32::Security::Cryptography::{
        BCryptCloseAlgorithmProvider, BCryptHash, BCryptOpenAlgorithmProvider, BCRYPT_ALG_HANDLE,
        BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS, BCRYPT_SHA256_ALGORITHM,
    },
};

struct Inventory {
    at: Instant,
    revision: u64,
    fields: Value,
}

fn inventory(preferred: Option<&Path>) -> Value {
    static CACHE: OnceLock<Mutex<Option<Inventory>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Mutex::default).lock().unwrap();
    if let Some(inventory) = cache
        .as_ref()
        .filter(|inventory| inventory.at.elapsed() < Duration::from_secs(30))
    {
        return inventory.fields.clone();
    }
    let revision = cache.as_ref().map_or(1, |inventory| inventory.revision + 1);
    let desktop = source::desktop_executable(preferred);
    let store = store_paths();
    let mut editions = Vec::new();
    if desktop.as_ref().is_ok_and(|path| path.is_some()) {
        editions.push("desktop");
    }
    if store.as_ref().is_ok_and(|paths| !paths.is_empty()) {
        editions.push("store");
    }
    let store_path = store.as_ref().ok().and_then(|paths| {
        let mut denied = None;
        for root in paths.iter().flatten() {
            let path = Path::new(root).join("Spotify.exe");
            if source::normalize(&path).is_none() {
                continue;
            }
            match path.metadata() {
                Ok(metadata) if metadata.is_file() => return Some(path),
                Err(error) if error.kind() == ErrorKind::PermissionDenied && denied.is_none() => {
                    denied = Some(path);
                }
                _ => {}
            }
        }
        denied
    });
    let fields = json!({
        "installations":editions,"installationKnown":desktop.is_ok() && store.is_ok(),
        "inventoryRevision":revision,
        "inventoryPaths":{"desktop":desktop.ok().flatten(),"store":store_path},
    });
    *cache = Some(Inventory {
        at: Instant::now(),
        revision,
        fields: fields.clone(),
    });
    fields
}

#[derive(Default)]
struct Cover {
    key: Option<(String, TrackLabels, [u8; 32])>,
    value: Arc<Value>,
}

fn cover_cache() -> &'static Mutex<Cover> {
    static CACHE: OnceLock<Mutex<Cover>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

fn fingerprint(raw: &[u8]) -> Option<[u8; 32]> {
    let mut algorithm = BCRYPT_ALG_HANDLE::default();
    let mut digest = [0; 32];
    unsafe {
        BCryptOpenAlgorithmProvider(
            &mut algorithm,
            BCRYPT_SHA256_ALGORITHM,
            PCWSTR::null(),
            BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
        )
        .ok()
        .ok()?;
        let result = BCryptHash(algorithm, None, raw, &mut digest).ok();
        let _ = BCryptCloseAlgorithmProvider(algorithm, 0);
        result.ok()?;
    }
    Some(digest)
}

fn cover_value(raw: &[u8], digest: [u8; 32]) -> Option<Value> {
    let artwork = artwork::encode(raw)?;
    let id = digest[..12]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Some(json!({"artwork":artwork,"artworkId":id}))
}

pub(super) fn encode_cover(raw: &[u8]) -> Option<Value> {
    cover_value(raw, fingerprint(raw)?)
}

pub(super) fn artwork_response(art: &Value, previous: Option<&str>) -> Value {
    if previous.is_some() && art["artworkId"].as_str() == previous {
        if let Some(fields) = art.as_object() {
            return Value::Object(fields.iter()
                .filter(|(key, _)| *key != "artwork")
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect());
        }
    }
    art.clone()
}

fn current_cover(
    edition: &str,
    labels: TrackLabels,
    raw: Option<Vec<u8>>,
    previous: Option<&str>,
) -> Value {
    let Some(raw) = raw else {
        *cover_cache().lock().unwrap() = Cover::default();
        return Value::Null;
    };
    let Some(digest) = fingerprint(&raw) else {
        return Value::Null;
    };
    let key = (edition.to_owned(), labels, digest);
    let mut cache = cover_cache().lock().unwrap();
    if cache.key.as_ref() != Some(&key) {
        cache.value = Arc::new(cover_value(&raw, digest).unwrap_or(Value::Null));
        cache.key = Some(key);
    }
    let art = cache.value.clone();
    drop(cache);
    artwork_response(&art, previous)
}

fn clip_text(value: &str) -> String {
    value.chars().take(256).collect()
}

#[derive(Clone)]
pub struct TrackTimeline {
    elapsed: f64,
    duration: f64,
    rate: f64,
    sampled: Instant,
}

impl TrackTimeline {
    pub fn new(elapsed: f64, duration: f64, rate: f64) -> Option<Self> {
        if !elapsed.is_finite() || !duration.is_finite() || duration <= 0.0 || !rate.is_finite() || rate < 0.0 {
            return None;
        }
        Some(Self {
            elapsed: elapsed.clamp(0.0, duration),
            duration,
            rate,
            sampled: Instant::now(),
        })
    }

    fn from_transport(timeline: &Value, playing: bool) -> Option<Self> {
        let start = timeline["start"].as_f64()?;
        let end = timeline["end"].as_f64()?;
        let rate = if playing {
            timeline["rate"].as_f64().filter(|rate| rate.is_finite() && *rate > 0.0).unwrap_or(1.0)
        } else {
            0.0
        };
        let mut elapsed = timeline["position"].as_f64()? - start;
        // Both Windows sources can sample before a slow desktop cover lookup.
        if let Some(sampled) = timeline["sampledAt"].as_f64() {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs_f64();
            elapsed += (now - sampled).max(0.0) * rate;
        }
        Self::new(elapsed, end - start, rate)
    }

    pub fn seconds(&self) -> (f64, f64) {
        let elapsed = self.elapsed + self.sampled.elapsed().as_secs_f64() * self.rate;
        (elapsed.min(self.duration), self.duration)
    }
}

#[derive(Clone)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub timeline: Option<TrackTimeline>,
    pub artwork_url: Option<String>,
}

impl NowPlaying {
    pub(super) fn from_snapshot(status: &Value) -> Option<Self> {
        let playing = status["playing"].as_bool()?;
        let window = status["transportSource"] == "spotify_window";
        if status["state"] != "ready"
            || (window && status[if playing { "canPause" } else { "canPlay" }] != true)
            || (!window && !playing && status["paused"] != true)
        {
            return None;
        }
        let title = status["title"].as_str()?.trim();
        (!title.is_empty()).then(|| Self {
            title: title.to_owned(),
            artist: status["artist"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_owned(),
            playing,
            timeline: TrackTimeline::from_transport(&status["timeline"], playing),
            artwork_url: status["publicArtworkUrl"].as_str()
                .and_then(artwork::thumbnail_url)
                .map(str::to_owned),
        })
    }
}

#[derive(Default)]
pub(super) struct ArtworkIdentity {
    item: Option<String>,
    native: Option<Value>,
}

impl ArtworkIdentity {
    pub(super) fn from_snapshot(status: &Value) -> Self {
        Self {
            item: status["itemUrl"].as_str().and_then(artwork::item_url),
            native: status.get("trackKey").filter(|key| key.is_array()).cloned(),
        }
    }

    // A native key includes the album and track number. A window-only player
    // supplies a canonical Spotify item instead. Conflicting identities win.
    pub(super) fn inherit(&mut self, previous: &Self) -> bool {
        let item = self.item.as_ref().zip(previous.item.as_ref()).map(|(a, b)| a == b);
        let native = self.native.as_ref().zip(previous.native.as_ref()).map(|(a, b)| a == b);
        if item == Some(false) || native == Some(false) || (item.is_none() && native.is_none()) {
            return false;
        }
        if self.item.is_none() {
            self.item.clone_from(&previous.item);
        }
        if self.native.is_none() {
            self.native.clone_from(&previous.native);
        }
        true
    }
}

/// The background companion uses the same Spotify selection as the player.
/// A cold read needs no control lease or artwork. Timing is optional for label-only consumers.
pub(super) fn companion_track(with_timeline: bool) -> Option<(NowPlaying, ArtworkIdentity)> {
    let selected_edition = match selected_target() {
        Ok(Ok((session, source))) => {
            let status = session
                .GetPlaybackInfo()
                .and_then(|info| info.PlaybackStatus())
                .ok()?;
            let playing = status == PlaybackStatus::Playing;
            if !playing && status != PlaybackStatus::Paused {
                return None;
            }
            if let Ok(properties) = super::media_properties(&session) {
                let labels = track_labels(&properties);
                let (title, artist, _, _) = &labels;
                if !title.trim().is_empty() {
                    let mut track = NowPlaying {
                        title: clip_text(title),
                        artist: clip_text(artist),
                        playing,
                        timeline: if with_timeline {
                            timeline(&session).ok().and_then(|value| TrackTimeline::from_transport(&value, playing))
                        } else {
                            None
                        },
                        artwork_url: None,
                    };
                    if with_timeline && track.timeline.is_none() {
                        // Some Spotify editions supply SMTC labels and only expose time
                        // on the window's verified progress slider. Match both sources.
                        let window = window_snapshot().ok().flatten();
                        let fallback = window.as_ref()
                            .filter(|window| window["edition"] == edition(&source))
                            .and_then(NowPlaying::from_snapshot)
                            .filter(|other| {
                                other.playing == track.playing
                                    && other.title.trim() == track.title.trim()
                                    && other.artist.trim() == track.artist.trim()
                            });
                        track.timeline = fallback.and_then(|other| other.timeline);
                    }
                    let identity = ArtworkIdentity { item: None, native: Some(track_key(&labels)) };
                    return Some((track, identity));
                }
            }
            Some(edition(&source))
        }
        Ok(Err("ambiguous")) => return None,
        _ => None,
    };
    let window = window_snapshot().ok().flatten()?;
    if selected_edition.is_some_and(|edition| window["edition"] != edition) {
        return None;
    }
    Some((NowPlaying::from_snapshot(&window)?, ArtworkIdentity::from_snapshot(&window)))
}

fn window_snapshot() -> Result<Option<Value>> {
    let processes = source::verified_processes()?;
    let mut roots = processes.iter().filter(|(process, _)| {
        !processes
            .iter()
            .any(|(parent, _)| parent.pid == process.parent)
    });
    let Some((process, edition)) = roots.next() else {
        return Ok(None);
    };
    if roots.next().is_some() {
        return Ok(Some(json!({"state":"ambiguous"})));
    }
    let edition = if *edition == 1 { "desktop" } else { "store" };
    let mut result = json!({"state":"detected","edition":edition});
    let Ok(windows) = window_player::visible_windows() else {
        return Ok(Some(result));
    };
    let matches = windows
        .as_array()
        .into_iter()
        .flatten()
        .filter(|window| window[1].as_u64() == Some(u64::from(process.pid)))
        .filter_map(|window| window[0].as_u64())
        .collect::<Vec<_>>();
    let [handle] = matches.as_slice() else {
        return Ok(Some(result));
    };
    if !processes::matches_creation(process.pid, process.created) {
        return Ok(Some(result));
    }
    let title = window_player::window_title(*handle, process.pid);
    if let Some((artist, title)) = title.as_str().and_then(|title| title.split_once(" - ")) {
        if !artist.trim().is_empty() && !title.trim().is_empty() {
            result["artist"] = json!(clip_text(artist.trim()));
            result["title"] = json!(clip_text(title.trim()));
        }
    }
    if let Ok(mut transport) = window_player::transport(*handle, process.pid, 0) {
        if transport["reason"].is_null() {
            let ready = ["canPlay", "canPause", "canNext", "canPrevious", "canSeek"]
                .iter()
                .any(|key| transport[*key] == true);
            if ready {
                result["state"] = json!("ready");
                result["transportSource"] = json!("spotify_window");
                result["window"] = json!([
                    edition,
                    [json!(handle), json!(process.pid), json!(process.created)]
                ]);
            }
            result
                .as_object_mut()
                .unwrap()
                .append(transport.as_object_mut().unwrap());
        }
    }
    Ok(Some(result))
}

pub(super) fn snapshot(preferred: Option<&Path>, previous_artwork: Option<&str>) -> Result<Value> {
    let mut state = match selected_target() {
        Ok(Ok((session, source))) => {
            let edition = edition(&source);
            let mut native = native_snapshot(session, source, previous_artwork)
                .unwrap_or_else(|_| json!({"state":"unavailable","edition":edition}));
            let playback_control = if native["playing"] == true {
                "canPause"
            } else {
                "canPlay"
            };
            let checks = [playback_control, "canNext", "canPrevious", "canSeek"];
            if checks.iter().any(|key| native[*key] != true)
                || (native["artworkId"].is_null() && !native["title"].is_null())
            {
                if let Some(window) = window_snapshot()
                    .ok()
                    .flatten()
                    .filter(|window| window["edition"] == edition)
                {
                    if window["state"] == "ready"
                        && checks.iter().all(|key| native[*key] != true)
                        && native["canStop"] != true
                    {
                        if let Some(id) = native["session"][0].as_u64() {
                            super::media().sessions.remove(&id);
                        }
                        native = window;
                    } else {
                        merge_window(&mut native, &window);
                    }
                }
            }
            native
        }
        selection => {
            *cover_cache().lock().unwrap() = Cover::default();
            let state = match selection {
                Ok(Err(state)) => state,
                _ => "unavailable",
            };
            if state == "ambiguous" {
                json!({"state":state})
            } else {
                window_snapshot()
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| json!({"state":state}))
            }
        }
    };
    state
        .as_object_mut()
        .unwrap()
        .append(inventory(preferred).as_object_mut().unwrap());
    Ok(state)
}

fn merge_window(native: &mut Value, window: &Value) {
    let same = |field: &str| {
        let actual = native[field]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        let fallback = window[field]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        !actual.is_empty() && actual == fallback
    };
    if !same("title") || !same("artist") {
        return;
    }
    native["itemUrl"] = window["itemUrl"].clone();
    if window["window"].is_null() {
        return;
    }
    for capability in ["canPlay", "canPause", "canNext", "canPrevious"] {
        if window[capability] == true {
            native[capability] = json!(true);
        }
    }
    if native["canSeek"] != true && window["canSeek"] == true {
        native["canSeek"] = json!(true);
        native["timeline"] = window["timeline"].clone();
    }
    native["windowFallback"] = window["window"].clone();
    native["windowTrack"] = window["trackKey"].clone();
}

fn edition(source: &str) -> &'static str {
    if source.eq_ignore_ascii_case(STORE_PLAYER) {
        "store"
    } else {
        "desktop"
    }
}

type TrackLabels = (String, String, String, i32);

fn track_labels(
    properties: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties,
) -> TrackLabels {
    (
        properties.Title().unwrap_or_default().to_string(),
        properties.Artist().unwrap_or_default().to_string(),
        properties.AlbumTitle().unwrap_or_default().to_string(),
        properties.TrackNumber().unwrap_or_default(),
    )
}

fn track_key((title, artist, album, number): &TrackLabels) -> Value {
    if title.trim().is_empty() {
        return Value::Null;
    }
    json!([clip_text(title), clip_text(artist), clip_text(album), number])
}

fn native_snapshot(session: Session, source: String, previous_artwork: Option<&str>) -> Result<Value> {
    let edition = edition(&source);
    let Ok(info) = session.GetPlaybackInfo() else {
        return Ok(json!({"state":"unavailable","edition":edition}));
    };
    let Ok(controls) = info.Controls() else {
        return Ok(json!({"state":"unavailable","edition":edition}));
    };
    let status = info.PlaybackStatus()?;
    let timeline = timeline(&session).unwrap_or(Value::Null);
    let mut result = json!({
        "state":"ready","edition":edition,"playing":status == PlaybackStatus::Playing,"paused":status == PlaybackStatus::Paused,
        "canPlay":controls.IsPlayEnabled()?,"canPause":controls.IsPauseEnabled()?,
        "canNext":controls.IsNextEnabled()?,"canPrevious":controls.IsPreviousEnabled()?,
        "canStop":controls.IsStopEnabled()?,
        "canSeek":controls.IsPlaybackPositionEnabled()? && !timeline["minSeek"].is_null(),
        "timeline":timeline,"itemUrl":null,
    });
    if let Ok(properties) = super::media_properties(&session) {
        let labels = track_labels(&properties);
        result["trackKey"] = track_key(&labels);
        result["title"] = json!(clip_text(&labels.0));
        result["artist"] = json!(clip_text(&labels.1));
        let thumbnail = current_cover(
            edition,
            labels,
            super::artwork(&properties).ok().flatten(),
            previous_artwork,
        );
        if let Value::Object(artwork) = thumbnail {
            result.as_object_mut().unwrap().extend(artwork);
        }
    }
    if result["trackKey"].is_null() {
        result["canSeek"] = json!(false);
    }
    result["session"] = retain_session((session, source));
    Ok(result)
}

pub(super) fn seek_seconds(timeline: &Value, relative: i32, absolute: Option<f64>) -> Option<f64> {
    let min_seek = timeline["minSeek"].as_f64()?;
    let max_seek = timeline["maxSeek"].as_f64()?;
    if max_seek <= min_seek {
        return None;
    }
    let position = match absolute {
        Some(position) => position,
        None => timeline["position"].as_f64()? + f64::from(relative * 15),
    };
    Some(position.clamp(min_seek, max_seek))
}

fn failure(state: &str, error: &str, status: u32, refresh: bool) -> Value {
    json!({"state":state,"error":error,"status":status,"refresh":refresh})
}

fn already_satisfied(status: PlaybackStatus, action: u32) -> bool {
    (action == 0 && status == PlaybackStatus::Playing)
        || (action == 1 && status == PlaybackStatus::Paused)
}

pub(super) fn command(id: u64, action: u32, absolute: Option<f64>, track: &Value) -> Result<Value> {
    let original = session(id)?;
    let current = match selected_target() {
        Ok(Ok((session, _))) if session == original => session,
        Ok(Err(state)) => return Ok(failure(state, "selection_changed", 409, false)),
        _ => return Ok(failure("unavailable", "selection_changed", 409, false)),
    };
    let original_info = original.GetPlaybackInfo()?;
    let status = original_info.PlaybackStatus()?;
    if current.GetPlaybackInfo()?.PlaybackStatus()? != status {
        return Ok(failure("unavailable", "selection_changed", 409, false));
    }
    if already_satisfied(status, action) {
        return Ok(json!({"status":200,"refresh":true}));
    }
    if (action >= 5 || (matches!(action, 2 | 3) && !track.is_null()))
        && (track.is_null()
            || !super::media_properties(&current)
                .is_ok_and(|properties| track_key(&track_labels(&properties)) == *track))
    {
        return Ok(failure("ready", "selection_changed", 409, true));
    }
    let controls = original_info.Controls()?;
    let (enabled, position) = match action {
        0 => (controls.IsPlayEnabled()?, None),
        1 => (controls.IsPauseEnabled()?, None),
        2 => (controls.IsPreviousEnabled()?, None),
        3 => (controls.IsNextEnabled()?, None),
        4 => (controls.IsStopEnabled()?, None),
        5..=7 => {
            let target = seek_seconds(
                &timeline(&original).unwrap_or(Value::Null),
                if action == 5 { -1 } else { 1 },
                absolute,
            )
            .map(|seconds| (seconds * 10_000_000.0).round_ties_even() as i64);
            (
                controls.IsPlaybackPositionEnabled()? && target.is_some(),
                target,
            )
        }
        _ => (false, None),
    };
    if !enabled {
        return Ok(failure("ready", "control_disabled", 409, true));
    }
    let accepted = control(
        &original,
        if action >= 5 { 5 } else { action },
        position.unwrap_or_default(),
    )?;
    if accepted == true {
        Ok(json!({"status":200,"refresh":true}))
    } else {
        Ok(failure("ready", "player_declined", 409, true))
    }
}

pub(super) fn selection_allows_window(window_edition: &str) -> bool {
    match selected_target() {
        Ok(Ok((_, source))) => edition(&source) == window_edition,
        Ok(Err("ambiguous")) => false,
        _ => true,
    }
}

pub(super) fn legacy_command(id: u64, action: u32) -> Result<Value> {
    if action > 6 {
        return Ok(failure("ready", "control_disabled", 409, true));
    }
    let track = if action >= 5 {
        super::media_properties(&session(id)?).map(|properties| track_key(&track_labels(&properties)))?
    } else {
        Value::Null
    };
    command(id, action, None, &track)
}

pub(super) fn selection_matches(id: u64) -> Result<Value> {
    let original = session(id)?;
    let matches = matches!(selected_target()?, Ok((selected, _)) if selected == original);
    Ok(json!(matches))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_digest_omits_bytes_but_new_art_on_the_same_song_is_returned() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        // Two one-pixel PNGs with identical dimensions and different colors.
        let red = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC").unwrap();
        let blue = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYPgPAAEDAQAIicLsAAAAAElFTkSuQmCC").unwrap();
        let labels = ("Song".into(), "Artist".into(), "Album".into(), 1);
        let first = current_cover("desktop", labels.clone(), Some(red.clone()), None);
        assert!(first["artwork"].as_str().unwrap().starts_with("data:image/jpeg;base64,"));
        let digest = first["artworkId"].as_str().unwrap();
        let known = current_cover("desktop", labels.clone(), Some(red), Some(digest));
        assert_eq!(known, json!({"artworkId":digest}));
        let changed = current_cover("desktop", labels, Some(blue), Some(digest));
        assert!(changed["artworkId"].is_string());
        assert_ne!(changed["artworkId"], digest);
        assert_ne!(changed["artwork"], first["artwork"]);
    }

    #[test]
    fn chatbox_snapshot_requires_identifiable_playback() {
        let mut status = json!({"state":"ready","playing":true,"title":"Song","artist":"Artist"});
        assert_eq!(NowPlaying::from_snapshot(&status).unwrap().title, "Song");
        status["transportSource"] = json!("spotify_window");
        status["canPause"] = json!(false);
        assert!(NowPlaying::from_snapshot(&status).is_none());
        status["canPause"] = json!(true);
        assert_eq!(NowPlaying::from_snapshot(&status).unwrap().artist, "Artist");
        for (key, value) in [("playing", json!(false)), ("state", json!("unavailable")), ("title", json!("  "))] {
            let mut changed = status.clone();
            changed[key] = value;
            assert!(NowPlaying::from_snapshot(&changed).is_none());
        }
    }

    #[test]
    fn companion_timeline_tracks_seeks_freezes_pauses_and_caps_playback() {
        let mut snapshot = json!({"state":"ready","playing":false,"paused":true,"title":"Track",
            "timeline":{"start":10.0,"end":370.0,"position":135.25,"rate":2.0}});
        let paused = NowPlaying::from_snapshot(&snapshot).unwrap();
        assert!(!paused.playing);
        let mut sample = paused.timeline.unwrap();
        sample.sampled -= Duration::from_secs(60);
        assert_eq!(sample.seconds(), (125.25, 360.0));
        snapshot["playing"] = json!(true);
        snapshot["timeline"]["position"] = json!(30.0);
        let mut sought = NowPlaying::from_snapshot(&snapshot).unwrap().timeline.unwrap();
        assert!((20.0..21.0).contains(&sought.seconds().0));
        sought.sampled -= Duration::from_secs(20);
        assert!((60.0..61.0).contains(&sought.seconds().0));
        sought.sampled -= Duration::from_secs(300);
        assert_eq!(sought.seconds(), (360.0, 360.0));
        snapshot["timeline"] = json!({"start":0, "end":0, "position":0});
        assert!(NowPlaying::from_snapshot(&snapshot).unwrap().timeline.is_none());
        snapshot["playing"] = json!(false);
        snapshot["paused"] = json!(false);
        assert!(NowPlaying::from_snapshot(&snapshot).is_none());
    }

    #[test]
    #[ignore = "requires a real Spotify track and Windows timeline on this desktop; read-only"]
    fn companion_live_timeline_read_only() {
        let _apartment = crate::Apartment::enter().unwrap();
        let (track, _) = companion_track(true).expect("No identifiable Spotify track is playing or paused");
        let clock = track.timeline.expect("Spotify did not expose a Windows timeline for the track");
        let (elapsed, duration) = clock.seconds();
        assert!(elapsed >= 0.0 && elapsed <= duration && duration > 0.0);
        println!("Windows Spotify timeline: playing={}, elapsed={elapsed:.2}s, duration={duration:.2}s", track.playing);
    }

    #[test]
    fn fallback_fills_missing_controls_for_the_same_song() {
        let mut native = json!({"title":"Fixture", "artist":"Artist", "canNext":false,
            "canPrevious":true, "canSeek":false, "timeline":null});
        let mut window = json!({"title":"fixture", "artist":"Different", "canNext":true,
            "canSeek":true, "timeline":{"end":120.0}, "window":[1], "trackKey":"fixture"});
        merge_window(&mut native, &window);
        assert_eq!(native["canNext"], false);
        assert!(native["windowFallback"].is_null());
        window["artist"] = json!("artist");
        merge_window(&mut native, &window);
        assert_eq!(native["canNext"], true);
        assert_eq!(native["canPrevious"], true);
        assert_eq!(native["canSeek"], true);
        assert_eq!(native["timeline"]["end"], 120.0);
        assert_eq!(native["windowTrack"], "fixture");
        native["timeline"]["end"] = json!(180.0);
        merge_window(&mut native, &window);
        assert_eq!(native["timeline"]["end"], 180.0);
    }

    #[test]
    fn absolute_seek_is_clamped_to_the_published_interval() {
        let timeline = json!({"minSeek":2.0,"maxSeek":120.0,"position":110.0});
        assert_eq!(seek_seconds(&timeline, 1, None), Some(120.0));
        assert_eq!(seek_seconds(&timeline, -1, None), Some(95.0));
        assert_eq!(seek_seconds(&timeline, 0, Some(25.3)), Some(25.3));
        assert_eq!(seek_seconds(&timeline, 0, Some(0.0)), Some(2.0));
        assert_eq!(seek_seconds(&Value::Null, 1, None), None);
    }

    #[test]
    fn only_matching_play_or_pause_is_idempotent() {
        assert!(already_satisfied(PlaybackStatus::Playing, 0));
        assert!(already_satisfied(PlaybackStatus::Paused, 1));
        assert!(!already_satisfied(PlaybackStatus::Paused, 0));
        assert!(!already_satisfied(PlaybackStatus::Playing, 1));
        assert!(!already_satisfied(PlaybackStatus::Playing, 3));
    }
}
