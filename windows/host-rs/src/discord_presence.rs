use crate::{
    discord_ipc::{Client, Failure},
    profile,
};
use serde_json::{json, Map, Value};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Default, PartialEq)]
struct Config {
    enabled: bool,
    id: String,
}

fn valid_id(id: &str) -> bool {
    !id.starts_with('0')
        && id.bytes().all(|b| b.is_ascii_digit())
        && id.parse::<u64>().is_ok_and(|n| n > 0)
}

impl Config {
    fn parse(fields: &Map<String, Value>) -> Option<Self> {
        if fields.len() != 2 {
            return None;
        }
        let enabled = fields.get("enabled")?.as_bool()?;
        let id = fields.get("applicationId")?.as_str()?;
        if !enabled && id.is_empty() {
            // An older build can leave an empty identity saved. A later publisher
            // identity should become available without turning sharing on.
            return Some(Self::fresh());
        }
        if !valid_id(id) {
            return None;
        }
        Some(Self {
            enabled,
            id: id.to_owned(),
        })
    }
    fn fresh() -> Self {
        Self {
            enabled: false,
            id: option_env!("LUMMIX_DISCORD_APPLICATION_ID")
                .filter(|id| valid_id(id))
                .unwrap_or("")
                .into(),
        }
    }
    fn fields(&self) -> Map<String, Value> {
        Map::from_iter([
            ("enabled".into(), json!(self.enabled)),
            ("applicationId".into(), json!(self.id)),
        ])
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Activity {
    details: String,
    state: String,
    times: Option<(u64, u64)>,
    image: Option<String>,
    playing: bool,
}

fn label(text: &str) -> String {
    let mut value = String::new();
    for ch in text.trim().chars().filter(|c| !c.is_control()) {
        if value.len() + ch.len_utf8() > 128 {
            break;
        }
        value.push(ch);
    }
    value.trim().to_owned()
}

impl Activity {
    fn from_track(
        title: &str,
        artist: &str,
        playing: bool,
        timeline: Option<(f64, f64)>,
        image: Option<String>,
        now: u64,
    ) -> Option<Self> {
        let mut details = label(title);
        if details.is_empty() {
            return None;
        }
        if details.chars().count() == 1 {
            details = format!("♪ {details}");
        }
        let artist = label(artist);
        let span = timeline
            .filter(|(position, duration)| {
                position.is_finite() && duration.is_finite() && *duration > 0.0
            })
            .map(|(p, d)| (p.clamp(0.0, d).round() as u64, d.round() as u64));
        let state = if playing {
            if artist.chars().count() == 1 {
                format!("By {artist}")
            } else {
                artist
            }
        } else {
            let paused = span.map_or_else(
                || "Paused".into(),
                |(p, _)| format!("Paused at {}:{:02}", p / 60, p % 60),
            );
            if artist.is_empty() {
                paused
            } else {
                label(&format!("{paused} · {artist}"))
            }
        };
        let times = span.filter(|_| playing).map(|(elapsed, duration)| {
            (
                now.saturating_sub(elapsed),
                now.saturating_add(duration.saturating_sub(elapsed)),
            )
        });
        Some(Self {
            details,
            state,
            times,
            image,
            playing,
        })
    }
    fn matches(&self, other: &Self) -> bool {
        self.details == other.details
            && self.state == other.state
            && self.image == other.image
            && self.playing == other.playing
            && match (self.times, other.times) {
                (Some((a, b)), Some((c, d))) => a.abs_diff(c) <= 2 && b.abs_diff(d) <= 2,
                (None, None) => true,
                _ => false,
            }
    }
    fn payload(&self) -> Value {
        // Listening is a supported third-party SET_ACTIVITY type. Discord owns the application name.
        let mut value = json!({"type":2, "details":self.details});
        if !self.state.is_empty() {
            value["state"] = json!(self.state);
        }
        if let Some((start, end)) = self.times {
            value["timestamps"] = json!({"start":start,"end":end});
        }
        if let Some(url) = &self.image {
            value["assets"] = json!({"large_image":url});
        }
        value
    }
}

struct State {
    config: Config,
    version: u64,
    stop: bool,
    status: &'static str,
}
struct Signal {
    state: Mutex<State>,
    changed: Condvar,
}
type Sample = Arc<dyn Fn() -> Option<Activity> + Send + Sync>;

pub(crate) struct Presence {
    path: PathBuf,
    signal: Arc<Signal>,
    sample: Sample,
    paths: Arc<Vec<String>>,
    worker: Option<JoinHandle<()>>,
}

impl Presence {
    pub(crate) fn new(folder: &Path, track: crate::web_audio::WebTrack, isolated: bool) -> Self {
        let paths = if isolated {
            vec![format!(
                r"\\.\pipe\lummix-qa-discord-{}",
                std::process::id()
            )]
        } else {
            (0..10)
                .map(|index| format!(r"\\.\pipe\discord-ipc-{index}"))
                .collect()
        };
        Self::with_source(
            folder,
            paths,
            Arc::new(move || {
                let track = track.lock().ok()?.clone()?;
                let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
                Activity::from_track(
                    &track.title,
                    &track.artist,
                    track.playing,
                    track.timeline.as_ref().map(|span| span.seconds()),
                    track.artwork_url,
                    now,
                )
            }),
        )
    }
    fn with_source(folder: &Path, paths: Vec<String>, sample: Sample) -> Self {
        let path = folder.join("discord-presence.json");
        // A backup can predate the user's opt-out. Only the current primary file authorizes sharing.
        let (config, status) =
            match profile::load_current_profile(&path, |fields| Config::parse(fields).is_some()) {
                Ok(fields) => (Config::parse(&fields).unwrap(), "off"),
                Err(2 | 3) => (Config::fresh(), "off"),
                Err(_) => (Config::default(), "settings_unreadable"),
            };
        let mut presence = Self {
            path,
            paths: Arc::new(paths),
            sample,
            worker: None,
            signal: Arc::new(Signal {
                state: Mutex::new(State {
                    config,
                    version: 0,
                    stop: false,
                    status,
                }),
                changed: Condvar::new(),
            }),
        };
        presence.start_if_enabled();
        presence
    }
    fn start_if_enabled(&mut self) {
        let mut state = self.signal.state.lock().unwrap();
        if !state.config.enabled {
            return;
        }
        if self.worker.is_some() {
            return;
        }
        state.status = "connecting";
        let (signal, paths, sample) =
            (self.signal.clone(), self.paths.clone(), self.sample.clone());
        match thread::Builder::new()
            .name("Lummix Discord activity".into())
            .spawn(move || run(signal, paths, sample))
        {
            Ok(worker) => self.worker = Some(worker),
            Err(_) => state.status = "unavailable",
        }
    }
    pub(crate) fn save(&mut self, body: &Value) -> Result<(), (u16, &'static str)> {
        let config = body
            .as_object()
            .and_then(Config::parse)
            .ok_or((400, "invalid_discord_settings"))?;
        profile::save_profile(&self.path, &config.fields())
            .map_err(|_| (503, "discord_settings_unavailable"))?;
        {
            let mut state = self.signal.state.lock().unwrap();
            if state.config != config || state.status == "settings_unreadable" {
                state.status = if config.enabled {
                    "connecting"
                } else if self.worker.is_some() {
                    "disconnecting"
                } else {
                    "off"
                };
                state.config = config;
                state.version += 1;
                self.signal.changed.notify_all();
            }
        }
        self.start_if_enabled();
        Ok(())
    }
    pub(crate) fn snapshot(&self, token: Value) -> Value {
        let state = self.signal.state.lock().unwrap();
        json!({"enabled":state.config.enabled,"applicationId":state.config.id,"state":state.status,"token":token})
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let mut state = self.signal.state.lock().unwrap();
            state.stop = true;
            state.version += 1;
            self.signal.changed.notify_all();
            drop(state);
            let _ = worker.join();
        }
    }
}

fn connect(paths: &[String], id: &str) -> Result<Client, Failure> {
    for path in paths {
        match Client::open(path, id) {
            Err(Failure::Offline) => continue,
            result => return result,
        }
    }
    Err(Failure::Offline)
}

fn run(signal: Arc<Signal>, paths: Arc<Vec<String>>, sample: Sample) {
    let mut pipe: Option<Client> = None;
    let mut published: Option<Activity> = None;
    let mut applied = None;
    let mut retry = 2;
    loop {
        let mode = signal.state.lock().unwrap();
        let (version, config, stop) = (mode.version, mode.config.clone(), mode.stop);
        drop(mode);
        if stop || !config.enabled || applied != Some(version) {
            if let Some(mut old) = pipe.take() {
                let _ = old.publish(None);
            }
            published = None;
            applied = Some(version);
            retry = 2;
        }
        let unchanged = |state: &mut State| state.version == version;
        if stop {
            return;
        }
        if !config.enabled {
            let mut state = signal.state.lock().unwrap();
            if state.version != version {
                continue;
            }
            state.status = "off";
            drop(signal.changed.wait_while(state, unchanged).unwrap());
            continue;
        }
        let result = (|| -> Result<&'static str, Failure> {
            if pipe.is_none() {
                pipe = Some(connect(&paths, &config.id)?);
            }
            let client = pipe.as_mut().unwrap();
            client.poll()?;
            let next = sample();
            // A native Spotify read may take time. Recheck opt-in and identity before sending.
            let state = signal.state.lock().unwrap();
            if state.version != version {
                return Ok("connecting");
            }
            let changed = match (&next, &published) {
                (Some(next), Some(prior)) => !next.matches(prior),
                (None, None) => false,
                _ => true,
            };
            if changed {
                client.publish(next.as_ref().map(Activity::payload).as_ref())?;
                published = next;
            }
            Ok(match &published {
                Some(activity) if activity.playing => "sharing",
                Some(_) => "paused",
                None => "waiting_track",
            })
        })();
        let mut state = signal.state.lock().unwrap();
        let wait = match result {
            Ok(status) => {
                retry = 2;
                if state.version == version {
                    state.status = status;
                }
                if status == "waiting_track" {
                    8
                } else {
                    4
                }
            }
            Err(error) => {
                pipe = None;
                published = None;
                if state.version == version {
                    state.status = match error {
                        Failure::Offline => "waiting_discord",
                        Failure::Rejected => "rejected",
                        Failure::Protocol => "protocol_error",
                    };
                }
                let delay = retry;
                retry = (retry * 2).min(60);
                delay
            }
        };
        drop(
            signal
                .changed
                .wait_timeout_while(state, Duration::from_secs(wait), unchanged)
                .unwrap(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::File,
        io::{Read, Write},
        os::windows::io::{AsRawHandle, FromRawHandle},
        ptr,
        sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        time::Instant,
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE},
        Storage::FileSystem::PIPE_ACCESS_DUPLEX,
        System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS},
    };

    const ID: &str = "123456789012345678";
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    struct Fixture {
        folder: PathBuf,
        pipe: String,
    }
    impl Fixture {
        fn new() -> Self {
            let name = format!(
                "lummix-test-discord-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            );
            let folder = std::env::temp_dir().join(&name);
            std::fs::create_dir(&folder).unwrap();
            Self {
                folder,
                pipe: format!(r"\\.\pipe\{name}"),
            }
        }
        fn server(&self, handler: impl FnOnce(File) + Send + 'static) -> JoinHandle<()> {
            let wide: Vec<u16> = self.pipe.encode_utf16().chain(Some(0)).collect();
            let handle = unsafe {
                CreateNamedPipeW(
                    wide.as_ptr(),
                    PIPE_ACCESS_DUPLEX,
                    PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    65536,
                    65536,
                    0,
                    ptr::null(),
                )
            };
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            let file = unsafe { File::from_raw_handle(handle) };
            thread::spawn(move || {
                if unsafe { ConnectNamedPipe(file.as_raw_handle(), ptr::null_mut()) } == 0 {
                    assert_eq!(
                        std::io::Error::last_os_error().raw_os_error(),
                        Some(ERROR_PIPE_CONNECTED as i32)
                    );
                }
                handler(file)
            })
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }
    fn read_packet(file: &mut File) -> (u32, Vec<u8>) {
        let mut header = [0; 8];
        file.read_exact(&mut header).unwrap();
        let size = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        assert!(size <= 65536);
        let mut body = vec![0; size];
        file.read_exact(&mut body).unwrap();
        (u32::from_le_bytes(header[..4].try_into().unwrap()), body)
    }
    fn write_packet(file: &mut File, opcode: u32, bytes: &[u8]) {
        file.write_all(&opcode.to_le_bytes()).unwrap();
        file.write_all(&(bytes.len() as u32).to_le_bytes()).unwrap();
        file.write_all(bytes).unwrap();
    }
    fn settings(on: bool) -> Value {
        json!({"enabled":on,"applicationId":ID})
    }

    #[test]
    fn web_requires_explicit_discord_consent() {
        let fixture = Fixture::new();
        let presence = Presence::with_source(&fixture.folder, vec![], Arc::new(|| panic!("disabled read")));
        assert!(presence.worker.is_none());
        assert_eq!(presence.snapshot(Value::Null)["enabled"], false);
    }

    #[test]
    fn private_windows_pipe_sends_only_after_opt_in_and_clears_its_pid() {
        let fixture = Fixture::new();
        let (sent, received) = mpsc::channel();
        let server = fixture.server(move |mut pipe| {
            let (op, body) = read_packet(&mut pipe);
            assert_eq!(op, 0);
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({"v":1,"client_id":ID})
            );
            write_packet(&mut pipe, 3, b"private ping");
            assert_eq!(read_packet(&mut pipe), (4, b"private ping".to_vec()));
            let ready = br#"{"cmd":"DISPATCH","evt":"READY","data":{"v":1}}"#;
            let mut bytes = Vec::from(1u32.to_le_bytes());
            bytes.extend((ready.len() as u32).to_le_bytes());
            bytes.extend(ready);
            pipe.write_all(&bytes[..3]).unwrap();
            thread::sleep(Duration::from_millis(36));
            pipe.write_all(&bytes[3..]).unwrap();
            for _ in 0..3 {
                let (op, body) = read_packet(&mut pipe);
                assert_eq!(op, 1);
                let command: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(command["cmd"], "SET_ACTIVITY");
                assert_eq!(command["args"]["pid"], std::process::id());
                write_packet(
                    &mut pipe,
                    1,
                    br#"{"cmd":"SET_ACTIVITY","nonce":"unrelated","evt":null}"#,
                );
                let ack = json!({"cmd":"SET_ACTIVITY","nonce":command["nonce"],"evt":null});
                write_packet(&mut pipe, 1, ack.to_string().as_bytes());
                sent.send(command["args"].clone()).unwrap();
            }
        });
        let track = Arc::new(Mutex::new(Activity::from_track(
            "Song 🌙",
            "Artist",
            true,
            Some((12., 180.)),
            Some("https://i.scdn.co/image/abc".into()),
            1000,
        )));
        let source = track.clone();
        let mut presence = Presence::with_source(
            &fixture.folder,
            vec![fixture.pipe.clone()],
            Arc::new(move || source.lock().unwrap().clone()),
        );
        assert!(presence.worker.is_none());
        assert_eq!(presence.snapshot(Value::Null)["enabled"], false);
        assert!(presence
            .save(&json!({"enabled":true,"applicationId":""}))
            .is_err());
        presence.save(&settings(true)).unwrap();
        let playing = received.recv_timeout(Duration::from_secs(6)).unwrap();
        assert_eq!(
            playing["activity"],
            json!({"type":2,"details":"Song 🌙","state":"Artist",
            "timestamps":{"start":988,"end":1168},"assets":{"large_image":"https://i.scdn.co/image/abc"}})
        );
        *track.lock().unwrap() =
            Activity::from_track("Song 🌙", "Artist", false, Some((16., 180.)), None, 1004);
        let paused = received.recv_timeout(Duration::from_secs(7)).unwrap();
        assert_eq!(
            paused["activity"],
            json!({"type":2,"details":"Song 🌙","state":"Paused at 0:16 · Artist"})
        );
        presence.save(&settings(false)).unwrap();
        assert_eq!(
            received.recv_timeout(Duration::from_secs(2)).unwrap(),
            json!({"pid":std::process::id()})
        );
        server.join().unwrap();
        drop(presence);
        let restored = Presence::with_source(
            &fixture.folder,
            vec![],
            Arc::new(|| panic!("disabled media read")),
        );
        assert!(restored.worker.is_none());
        assert_eq!(restored.snapshot(Value::Null)["applicationId"], ID);
        assert_eq!(restored.snapshot(Value::Null)["enabled"], false);
    }

    #[test]
    fn rejected_id_and_missing_primary_do_not_publish() {
        let fixture = Fixture::new();
        let server = fixture.server(|mut pipe| {
            assert_eq!(read_packet(&mut pipe).0, 0);
            write_packet(
                &mut pipe,
                2,
                br#"{"code":4000,"message":"Invalid client ID"}"#,
            );
        });
        let mut presence = Presence::with_source(
            &fixture.folder,
            vec![fixture.pipe.clone()],
            Arc::new(|| panic!("disconnected media read")),
        );
        presence.save(&settings(true)).unwrap();
        let start = Instant::now();
        while presence.snapshot(Value::Null)["state"] != "rejected" {
            assert!(start.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(15));
        }
        server.join().unwrap();
        presence.save(&settings(false)).unwrap();
        drop(presence);
        // A backup containing an older opt-in cannot resume sharing.
        let primary = fixture.folder.join("discord-presence.json");
        profile::save_profile(&primary, settings(true).as_object().unwrap()).unwrap();
        std::fs::remove_file(primary).unwrap();
        let fresh = Presence::with_source(
            &fixture.folder,
            vec![],
            Arc::new(|| panic!("missing primary")),
        );
        assert!(!fresh.snapshot(Value::Null)["enabled"].as_bool().unwrap());
    }

    #[test]
    fn absent_discord_suspends_media_reads_and_reconnects_when_opened() {
        let fixture = Fixture::new();
        let reads = Arc::new(AtomicUsize::new(0));
        let samples = reads.clone();
        let mut presence = Presence::with_source(
            &fixture.folder,
            vec![fixture.pipe.clone()],
            Arc::new(move || {
                samples.fetch_add(1, Ordering::Relaxed);
                None
            }),
        );
        presence.save(&settings(true)).unwrap();
        let until = Instant::now() + Duration::from_secs(1);
        while presence.snapshot(Value::Null)["state"] != "waiting_discord" {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(reads.load(Ordering::Relaxed), 0);
        let (release, hold) = mpsc::channel();
        let server = fixture.server(move |mut pipe| {
            assert_eq!(read_packet(&mut pipe).0, 0);
            write_packet(&mut pipe, 1, br#"{"cmd":"DISPATCH","evt":"READY"}"#);
            hold.recv_timeout(Duration::from_secs(7)).unwrap();
        });
        let until = Instant::now() + Duration::from_secs(6);
        while presence.snapshot(Value::Null)["state"] != "waiting_track" {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        presence.save(&settings(false)).unwrap();
        drop(presence);
        release.send(()).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn caption_bounds_and_clock_tolerance_preserve_seeks_and_pause() {
        let activity = |pos, now| {
            Activity::from_track(
                "🎧".repeat(90).as_str(),
                "A",
                true,
                Some((pos, 100.)),
                None,
                now,
            )
            .unwrap()
        };
        let first = activity(10., 1000);
        assert!(first.details.len() <= 128);
        assert_eq!(first.state, "By A");
        assert!(first.matches(&activity(15., 1006)));
        assert!(!first.matches(&activity(55., 1006)));
        assert!(Activity::from_track("", "Song", false, None, None, 1000).is_none());
        assert!(!valid_id("0183042974210962999"));
        assert!(!valid_id("18446744073709551616"));
        assert!(valid_id("18446744073709551615"));
    }
}
