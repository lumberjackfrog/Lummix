use crate::vr_discovery;
use lummix_media::api::NowPlaying;
use serde_json::{Map, Value};
use std::{
    io,
    mem::{offset_of, size_of, size_of_val},
    net::{Ipv4Addr, UdpSocket},
    slice,
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR},
    NetworkManagement::IpHelper::{
        GetExtendedUdpTable, MIB_UDPROW_OWNER_MODULE, MIB_UDPTABLE_OWNER_MODULE,
        UDP_TABLE_OWNER_MODULE,
    },
    Networking::WinSock::AF_INET,
};

#[path = "../../controls-rs/src/chatbox_caption.rs"]
mod chatbox_caption;

const PORT: u16 = 9000;
const DISPLAY_LIFETIME: Duration = Duration::from_secs(60);
const ACTIVE_POLL_SECONDS: u32 = 4;
const OFFLINE_POLL_SECONDS: u32 = 12;

const CUSTOM_LAYOUTS: [(&str, &str); 3] = [
    ("custom-1", "vrchatTemplate1"),
    ("custom-2", "vrchatTemplate2"),
    ("custom-3", "vrchatTemplate3"),
];

pub(crate) fn valid_setting(key: &str, value: &Value) -> bool {
    match key {
        "vrchatNowPlaying" | "vrchatMusicNote" | "vrchatClearOnPause" => value.is_boolean(),
        "vrchatDestination" => matches!(value.as_str(), Some("vrchat" | "relay")),
        "vrchatOscPort" => matches!(value.as_u64(), Some(1..=65535)),
        "vrchatUpdateSeconds" => matches!(value.as_u64(), Some(5..=120)),
        "vrchatRepeatSeconds" => matches!(value.as_u64(), Some(0 | 15..=300)),
        "vrchatCaptionFormat" => value.as_str().is_some_and(|layout| {
            matches!(layout, "title-artist" | "artist-title" | "title")
                || CUSTOM_LAYOUTS.iter().any(|&(name, _)| name == layout)
        }),
        key if CUSTOM_LAYOUTS.iter().any(|&(_, name)| name == key) => {
            value.as_str().is_some_and(chatbox_caption::valid_template)
        }
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Destination {
    Vrchat,
    Relay,
}

#[derive(Debug, PartialEq, Eq)]
struct Preferences {
    enabled: bool,
    port: u16,
    destination: Destination,
    update_seconds: u32,
    repeat_seconds: u32,
    clear_on_pause: bool,
    music_note: bool,
    layout: String,
    template: String,
}

impl Default for Preferences {
    fn default() -> Self {
        Self::from_settings(&Map::new())
    }
}

impl Preferences {
    // Studio validates both the patch and the persisted document. Missing keys are legacy defaults.
    fn from_settings(settings: &Map<String, Value>) -> Self {
        let get = |key: &str| settings.get(key);
        let number = |key: &str| get(key).and_then(Value::as_u64);
        let boolean = |key: &str, default| get(key).and_then(Value::as_bool).unwrap_or(default);
        let layout = get("vrchatCaptionFormat")
            .and_then(Value::as_str)
            .unwrap_or("title-artist");
        let template = CUSTOM_LAYOUTS
            .iter()
            .enumerate()
            .find(|(_, &(name, _))| name == layout)
            .map(|(index, &(_, key))| {
                get(key)
                    .and_then(Value::as_str)
                    .unwrap_or(chatbox_caption::DEFAULT_TEMPLATES[index])
            })
            .unwrap_or("");
        Self {
            enabled: boolean("vrchatNowPlaying", false),
            port: number("vrchatOscPort")
                .and_then(|n| n.try_into().ok())
                .unwrap_or(PORT),
            destination: if get("vrchatDestination").and_then(Value::as_str) == Some("relay") {
                Destination::Relay
            } else {
                Destination::Vrchat
            },
            update_seconds: number("vrchatUpdateSeconds")
                .and_then(|n| n.try_into().ok())
                .unwrap_or(10),
            repeat_seconds: number("vrchatRepeatSeconds")
                .and_then(|n| n.try_into().ok())
                .unwrap_or(0),
            clear_on_pause: boolean("vrchatClearOnPause", true),
            music_note: boolean("vrchatMusicNote", true),
            layout: layout.to_owned(),
            template: template.to_owned(),
        }
    }

    fn uses_timeline(&self) -> bool {
        self.template.contains("{progress}") || self.template.contains("{duration}")
    }

    fn caption(&self, track: NowPlaying) -> Option<Caption> {
        if !track.playing {
            return None;
        }
        let text = chatbox_caption::format_caption(
            &track.title,
            &track.artist,
            &self.layout,
            self.music_note,
            &self.template,
            track.timeline.as_ref().map(|clock| clock.seconds()),
        )?;
        Some(Caption {
            title: track.title,
            artist: track.artist,
            text,
            timed_format: self.uses_timeline().then(|| (self.music_note, self.template.clone())),
        })
    }
}

fn send(port: u16, text: &str) -> io::Result<()> {
    // Both OSC booleans live in the type tag: send immediately, suppress notification sound.
    let mut packet = Vec::new();
    for string in ["/chatbox/input", ",sTF", text] {
        packet.extend_from_slice(string.as_bytes());
        packet.push(0);
        packet.resize(packet.len().next_multiple_of(4), 0);
    }
    UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?.send_to(&packet, (Ipv4Addr::LOCALHOST, port))?;
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Binding {
    pid: u32,
    created: i64,
}

/// Look up the receiver without sending a probe, starting VRChat or opening its process.
/// A wildcard binding receives loopback. Ambiguous/shared ports are left alone.
fn udp_owner(port: u16) -> Option<Binding> {
    let mut buffer = vec![0u64; 1024];
    for _ in 0..3 {
        let mut size = u32::try_from(size_of_val(buffer.as_slice())).ok()?;
        let status = unsafe {
            GetExtendedUdpTable(
                buffer.as_mut_ptr().cast(),
                &mut size,
                0,
                AF_INET.into(),
                UDP_TABLE_OWNER_MODULE,
                0,
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER && size <= 4 * 1024 * 1024 {
            buffer.resize((size as usize).div_ceil(size_of::<u64>()), 0);
            continue;
        }
        if status != NO_ERROR {
            return None;
        }
        // The table starts with a DWORD count and pads its rows to eight-byte alignment.
        let count = unsafe { buffer.as_ptr().cast::<u32>().read() } as usize;
        let offset = offset_of!(MIB_UDPTABLE_OWNER_MODULE, table);
        let bytes = offset.checked_add(count.checked_mul(size_of::<MIB_UDPROW_OWNER_MODULE>())?)?;
        if bytes > (size as usize).min(size_of_val(buffer.as_slice())) {
            return None;
        }
        let start = unsafe {
            buffer
                .as_ptr()
                .cast::<u8>()
                .add(offset)
                .cast::<MIB_UDPROW_OWNER_MODULE>()
        };
        let rows = unsafe { slice::from_raw_parts(start, count) };
        let mut owner = None;
        for row in rows {
            let address = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
            if u16::from_be(row.dwLocalPort as u16) == port
                && (address.is_unspecified() || address == Ipv4Addr::LOCALHOST)
            {
                if owner.is_some() || row.dwOwningPid == 0 || row.liCreateTimestamp <= 0 {
                    return None;
                }
                owner = Some(Binding {
                    pid: row.dwOwningPid,
                    created: row.liCreateTimestamp,
                });
            }
        }
        return owner;
    }
    None
}

fn local_receiver(port: u16, destination: Destination, qa: bool) -> Option<Binding> {
    if qa {
        return None;
    }
    udp_owner(port).filter(|binding| {
        destination == Destination::Relay || vr_discovery::process_named(binding.pid, "VRChat.exe")
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Endpoint {
    port: u16,
    owner: Binding,
    destination: Destination,
}

#[derive(Debug, Eq, PartialEq)]
struct Caption {
    title: String,
    artist: String,
    text: String,
    timed_format: Option<(bool, String)>,
}

impl Caption {
    fn same_post(&self, other: &Self) -> bool {
        self.title == other.title && self.artist == other.artist && match (&self.timed_format, &other.timed_format) {
            (None, None) => self.text == other.text,
            (left, right) => left == right,
        }
    }
}

struct Message {
    endpoint: Endpoint,
    caption: Caption,
    posted: Instant,
}

#[derive(Default)]
struct Published {
    message: Option<Message>,
    attempted: Option<Instant>,
}

enum Next {
    Idle,
    CheckAt(Instant),
    Send(Option<Caption>),
}

impl Published {
    fn next(
        &mut self,
        endpoint: Option<Endpoint>,
        desired: Option<Caption>,
        options: &Preferences,
        now: Instant,
        second: Duration,
    ) -> Next {
        self.message.take_if(|post| {
            Some(post.endpoint) != endpoint
                || (desired.is_none() && now.duration_since(post.posted) >= DISPLAY_LIFETIME)
        });
        if endpoint.is_none() {
            return Next::Idle;
        }
        if desired.is_none() {
            return if options.clear_on_pause && self.message.is_some() {
                Next::Send(None)
            } else {
                Next::Idle
            };
        }
        let interval = second * options.update_seconds;
        let mut due = self.attempted.map_or(now, |at| at + interval);
        if let Some(post) = self
            .message
            .as_ref()
            .filter(|post| desired.as_ref().is_some_and(|caption| post.caption.same_post(caption)))
        {
            if options.repeat_seconds == 0 {
                return Next::Idle;
            }
            due = due.max(post.posted + second * options.repeat_seconds);
        }
        if due > now {
            Next::CheckAt(due)
        } else {
            Next::Send(desired)
        }
    }

    fn transmit(&mut self, endpoint: Endpoint, caption: Option<Caption>, now: Instant) {
        self.attempted = Some(now);
        let text = caption.as_ref().map_or("", |value| value.text.as_str());
        if send(endpoint.port, text).is_ok() || caption.is_none() {
            self.message = caption.map(|caption| Message {
                endpoint,
                caption,
                posted: now,
            });
        }
    }
}

#[derive(Clone, Default)]
struct Mode {
    options: Arc<Preferences>,
    stopping: bool,
    generation: u64,
    destination_revision: u64,
}

#[derive(Default)]
struct Signal {
    mode: Mutex<Mode>,
    changed: Condvar,
}

pub(crate) struct Chatbox {
    signal: Arc<Signal>,
    thread: Option<JoinHandle<()>>,
    receiver: Arc<dyn Fn(u16, Destination) -> Option<Binding> + Send + Sync>,
}

impl Chatbox {
    pub(crate) fn new(track: crate::web_audio::WebTrack, qa_loopback: bool) -> io::Result<Self> {
        Self::spawn(
            move |port, destination| local_receiver(port, destination, qa_loopback),
            move |_| track.lock().ok()?.clone(),
            Duration::from_secs(1),
        )
    }

    fn spawn(
        receiver: impl Fn(u16, Destination) -> Option<Binding> + Send + Sync + 'static,
        playing: impl Fn(bool) -> Option<NowPlaying> + Send + 'static,
        second: Duration,
    ) -> io::Result<Self> {
        let signal = Arc::new(Signal::default());
        let wake = signal.clone();
        let check = Arc::new(receiver);
        let receiver = check.clone();
        let thread = thread::Builder::new()
            .name("Lummix VRChat chatbox".into())
            .spawn(move || {
                let mut published = Published::default();
                let mut destination_revision = 0;
                loop {
                    let mode = wake.mode.lock().unwrap().clone();
                    let options = &mode.options;
                    let active = options.enabled && !mode.stopping;
                    let unchanged = |state: &mut Mode| state.generation == mode.generation;

                    // Disabling, stopping or moving ports may clear only our recent, still-owned post.
                    if let Some(post) = published
                        .message
                        .as_ref()
                        .filter(|_| !active || destination_revision != mode.destination_revision)
                    {
                        let endpoint = post.endpoint;
                        let recent = post.posted.elapsed() < DISPLAY_LIFETIME;
                        let owned = recent
                            && receiver(endpoint.port, endpoint.destination)
                                == Some(endpoint.owner);
                        let current = wake.mode.lock().unwrap();
                        if mode.generation != current.generation {
                            continue;
                        }
                        if owned && post.posted.elapsed() < DISPLAY_LIFETIME {
                            published.transmit(endpoint, None, Instant::now());
                        }
                        published.message = None;
                        continue;
                    }
                    destination_revision = mode.destination_revision;
                    if !active {
                        let current = wake.mode.lock().unwrap();
                        if mode.stopping {
                            return;
                        }
                        drop(wake.changed.wait_while(current, unchanged).unwrap());
                        continue;
                    }

                    let mut endpoint =
                        receiver(options.port, options.destination).map(|owner| Endpoint {
                            port: options.port,
                            owner,
                            destination: options.destination,
                        });
                    let desired = endpoint
                        .and_then(|_| playing(false))
                        .and_then(|track| options.caption(track));
                    let mut next = published.next(endpoint, desired, options, Instant::now(), second);
                    // A clock token never schedules a post. Sample the latest time only
                    // after a track change or repeat is due, including any intervening seek.
                    if options.uses_timeline() && matches!(next, Next::Send(Some(_))) {
                        if wake.mode.lock().unwrap().generation != mode.generation {
                            continue;
                        }
                        let refreshed = playing(true).and_then(|track| options.caption(track));
                        next = published.next(endpoint, refreshed, options, Instant::now(), second);
                    }
                    // Media/UIA can block. Recheck the port owner and the exact options before sending.
                    if let (Some(target), Next::Send(_)) = (endpoint, &next) {
                        if receiver(target.port, target.destination) != Some(target.owner) {
                            endpoint = None;
                        }
                    }
                    let current = wake.mode.lock().unwrap();
                    if mode.generation != current.generation {
                        continue;
                    }
                    let mut wait = second
                        * if endpoint.is_some() {
                            ACTIVE_POLL_SECONDS
                        } else {
                            OFFLINE_POLL_SECONDS
                        };
                    match next {
                        Next::CheckAt(due) => {
                            wait = wait.min(due.saturating_duration_since(Instant::now()))
                        }
                        Next::Send(caption) => {
                            let recent = published
                                .message
                                .as_ref()
                                .is_some_and(|post| post.posted.elapsed() < DISPLAY_LIFETIME);
                            if let Some(target) = endpoint.filter(|_| caption.is_some() || recent) {
                                published.transmit(target, caption, Instant::now());
                            } else {
                                published.message = None;
                            }
                        }
                        Next::Idle => {}
                    }
                    drop(
                        wake.changed
                            .wait_timeout_while(current, wait, unchanged)
                            .unwrap(),
                    );
                }
            })?;
        Ok(Self {
            signal,
            thread: Some(thread),
            receiver: check,
        })
    }

    pub(crate) fn connection(worker: Option<&Self>, settings: &Map<String, Value>) -> Value {
        let options = Preferences::from_settings(settings);
        let listening = worker
            .is_some_and(|worker| (worker.receiver)(options.port, options.destination).is_some());
        let destination = match options.destination {
            Destination::Vrchat => "vrchat",
            Destination::Relay => "relay",
        };
        serde_json::json!({"available":worker.is_some(),"listening":listening,"port":options.port,"destination":destination})
    }

    pub(crate) fn configure(&self, settings: &Map<String, Value>) {
        let options = Preferences::from_settings(settings);
        let mut mode = self.signal.mode.lock().unwrap();
        if *mode.options != options {
            if mode.options.enabled
                && (!options.enabled
                    || options.port != mode.options.port
                    || options.destination != mode.options.destination)
            {
                mode.destination_revision += 1;
            }
            mode.options = Arc::new(options);
            mode.generation += 1;
            self.signal.changed.notify_one();
        }
    }
}

impl Drop for Chatbox {
    fn drop(&mut self) {
        {
            let mut mode = self.signal.mode.lock().unwrap();
            mode.stopping = true;
            mode.generation += 1;
            self.signal.changed.notify_one();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{media_http::NativeBody, mixer_api::Mixer};
    use serde_json::{json, Value};
    use std::{
        fs,
        sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            mpsc,
        },
    };

    #[test]
    fn web_chatbox_requires_its_own_explicit_opt_in() {
        let mut settings = Map::from_iter([("spotifyPlayer".into(), json!("web"))]);
        assert!(!Preferences::from_settings(&settings).enabled);
        settings.insert("vrchatNowPlaying".into(), json!(true));
        assert!(Preferences::from_settings(&settings).enabled);
    }

    fn track(title: &str, artist: &str) -> NowPlaying {
        NowPlaying {
            title: title.into(),
            artist: artist.into(),
            playing: true,
            timeline: None,
            artwork_url: None,
        }
    }

    fn binding(pid: u32) -> Binding {
        Binding { pid, created: 1 }
    }

    struct Receiver {
        socket: UdpSocket,
        port: u16,
    }

    impl Receiver {
        fn new() -> Self {
            Self::bind(0)
        }

        fn bind(port: u16) -> Self {
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let port = socket.local_addr().unwrap().port();
            assert_ne!(port, PORT);
            Self { socket, port }
        }

        fn expect(&self, expected: &str) {
            let mut bytes = [0; 1024];
            let (len, from) = self.socket.recv_from(&mut bytes).unwrap();
            assert_eq!(from.ip(), Ipv4Addr::LOCALHOST);
            let packet = &bytes[..len];
            assert_eq!(&packet[..24], b"/chatbox/input\0\0,sTF\0\0\0\0");
            let end = packet[24..].iter().position(|&b| b == 0).unwrap() + 24;
            assert_eq!(std::str::from_utf8(&packet[24..end]).unwrap(), expected);
            assert!(packet[end..].iter().all(|&b| b == 0));
            assert_eq!(len, (end + 1).next_multiple_of(4));
            println!(
                "127.0.0.1:{} received {len} bytes /chatbox/input ,sTF {expected:?}",
                self.port
            );
        }

        fn quiet(&self) {
            self.socket.set_nonblocking(true).unwrap();
            let error = self.socket.recv(&mut [0; 1024]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
            self.socket.set_nonblocking(false).unwrap();
        }
    }

    #[test]
    fn chatbox_caption_preserves_whole_graphemes_and_fits_utf16() {
        let family = "👩🏽‍💻";
        let options = Preferences::default();
        let caption = |track| options.caption(track).map(|value| value.text);
        assert_eq!(caption(track("\r\t\0 \u{2028}", "Artist")), None);
        assert_eq!(
            caption(track(" 星🌙\n\t空 ", " A\0 B \u{202e}C ")).unwrap(),
            "♪ 星🌙 空 — A B C"
        );
        assert_eq!(caption(track("Solo", " \n ")).unwrap(), "♪ Solo");
        let full = caption(track(&"猫".repeat(142), "")).unwrap();
        assert!(!full.ends_with('…'));
        assert_eq!(full.encode_utf16().count(), 144);
        let both = caption(track(
            &format!("{family}{}", "e\u{0301}".repeat(200)),
            &"🇬🇧".repeat(100),
        ))
        .unwrap();
        assert!(both.starts_with(&format!("♪ {family}")));
        assert!(both.contains("… — 🇬🇧"));
        assert!(both.ends_with("🇬🇧…"));
        assert!(both.encode_utf16().count() <= 144);
        let receiver = Receiver::new();
        send(receiver.port, &both).unwrap();
        receiver.expect(&both);
    }

    #[test]
    fn chatbox_wire_coalesces_skips_and_clears_only_a_recent_own_post() {
        let receiver = Receiver::new();
        let start = Instant::now();
        let mut state = Published::default();
        let mut step =
            |seconds: u64, owner: Option<u32>, text: Option<&str>, options: &Preferences| {
                let now = start + Duration::from_secs(seconds);
                let endpoint = owner.map(|pid| Endpoint {
                    owner: binding(pid),
                    port: receiver.port,
                    destination: Destination::Vrchat,
                });
                match state.next(
                    endpoint,
                    text.map(|value| Caption {
                        title: value.to_owned(),
                        artist: String::new(),
                        text: value.to_owned(),
                        timed_format: None,
                    }),
                    options,
                    now,
                    Duration::from_secs(1),
                ) {
                    Next::Send(caption) => {
                        state.transmit(endpoint.unwrap(), caption, now);
                        None
                    }
                    Next::CheckAt(at) => Some(at.duration_since(start).as_secs()),
                    Next::Idle => None,
                }
            };
        let mut options = Preferences::default();
        step(0, Some(1), None, &options);
        receiver.quiet();
        step(1, Some(1), Some("A"), &options);
        receiver.expect("A");
        assert_eq!(step(2, Some(1), Some("B"), &options), Some(11));
        step(3, Some(1), Some("C"), &options);
        step(7, Some(1), Some("D"), &options);
        receiver.quiet();
        step(11, Some(1), Some("D"), &options);
        receiver.expect("D");
        step(15, Some(1), None, &options);
        receiver.expect("");
        assert_eq!(step(16, Some(1), Some("D"), &options), Some(25));
        receiver.quiet();
        step(32, Some(1), Some("D"), &options);
        receiver.expect("D");
        step(33, Some(1), None, &options);
        receiver.expect("");
        step(34, Some(1), None, &options);
        step(41, Some(1), None, &options);
        receiver.quiet();
        step(43, Some(1), Some("D"), &options);
        receiver.expect("D");
        step(44, None, None, &options);
        step(45, Some(2), None, &options); // never clear a newly opened client
        receiver.quiet();
        step(54, Some(2), Some("D"), &options);
        receiver.expect("D");
        step(115, Some(2), None, &options); // VRChat's maximum display time has passed
        receiver.quiet();

        options.update_seconds = 30;
        options.repeat_seconds = 15;
        step(116, Some(2), Some("E"), &options);
        receiver.expect("E");
        assert_eq!(step(131, Some(2), Some("E"), &options), Some(146));
        receiver.quiet();
        step(146, Some(2), Some("E"), &options);
        receiver.expect("E");
        options.repeat_seconds = 60;
        assert_eq!(step(176, Some(2), Some("E"), &options), Some(206));
        options.repeat_seconds = 0;
        step(206, Some(2), Some("E"), &options);
        receiver.quiet();
    }

    const FAST_SECOND: Duration = Duration::from_millis(10);

    #[test]
    fn chatbox_wire_samples_timing_only_for_a_due_post_and_honors_seek_pause_and_repeat() {
        let receiver = Receiver::new();
        let port = receiver.port;
        let current = Arc::new(Mutex::new((true, 21.5)));
        let source = current.clone();
        let sampled = Arc::new(AtomicUsize::new(0));
        let count = sampled.clone();
        let (sent, reads) = mpsc::channel();
        let worker = Chatbox::spawn(
            move |requested, _| (requested == port).then_some(binding(10)),
            move |request_time| {
                let (playing, position) = *source.lock().unwrap();
                if request_time { count.fetch_add(1, Ordering::SeqCst); }
                sent.send((request_time, playing, position)).unwrap();
                // The shared player cache may carry a changing clock even in a metadata-only read.
                let mut value = track("星💿", "Artist");
                value.playing = playing;
                value.timeline = lummix_media::api::TrackTimeline::new(position, 184.0, 0.0);
                Some(value)
            },
            FAST_SECOND,
        ).unwrap();
        let mut settings = json!({"vrchatOscPort":port,"vrchatCaptionFormat":"custom-1",
            "vrchatTemplate1":"{title}\n{progress}/{duration}","vrchatUpdateSeconds":5});
        configure(&worker, settings.clone());
        assert!(reads.recv_timeout(FAST_SECOND * 6).is_err());
        settings["vrchatNowPlaying"] = json!(true);
        configure(&worker, settings.clone());
        receiver.expect("♪ 星💿\n0:21/3:04");
        *current.lock().unwrap() = (true, 123.5);
        let mut after_seek = 0;
        while after_seek < 3 {
            let (timed, playing, pos) = reads.recv_timeout(Duration::from_secs(2)).unwrap();
            if pos == 123.5 && playing {
                assert!(!timed);
                after_seek += 1;
            }
        }
        receiver.quiet();
        assert_eq!(sampled.load(Ordering::SeqCst), 1);
        settings["vrchatRepeatSeconds"] = json!(15);
        configure(&worker, settings.clone());
        receiver.expect("♪ 星💿\n2:03/3:04");
        *current.lock().unwrap() = (false, 55.0);
        receiver.expect("");
        assert_eq!(sampled.load(Ordering::SeqCst), 2);
        settings["vrchatRepeatSeconds"] = json!(0);
        configure(&worker, settings.clone());
        *current.lock().unwrap() = (true, 55.0);
        receiver.expect("♪ 星💿\n0:55/3:04");
        settings["vrchatNowPlaying"] = json!(false);
        configure(&worker, settings);
        receiver.expect("");
        assert_eq!(sampled.load(Ordering::SeqCst), 3);
        drop(worker);
        receiver.quiet();
    }

    #[test]
    fn chatbox_static_caption_uses_song_identity_and_pause_clears_across_a_long_cooldown() {
        let receiver = Receiver::new();
        let endpoint = Endpoint {
            port: receiver.port,
            destination: Destination::Relay,
            owner: binding(1),
        };
        let settings = json!({"vrchatCaptionFormat":"custom-1","vrchatMusicNote":false,
            "vrchatTemplate1":"On air","vrchatUpdateSeconds":120});
        let options = Preferences::from_settings(settings.as_object().unwrap());
        let mut state = Published::default();
        let second = Duration::from_secs(1);
        let start = Instant::now();
        let mut advance = |seconds, title: Option<&str>| {
            let now = start + second * seconds;
            let desired = title.and_then(|title| options.caption(track(title, "Artist")));
            match state.next(Some(endpoint), desired, &options, now, second) {
                Next::Send(caption) => {
                    state.transmit(endpoint, caption, now);
                    None
                }
                Next::CheckAt(at) => Some(at.duration_since(start).as_secs()),
                Next::Idle => None,
            }
        };
        advance(0, Some("First"));
        receiver.expect("On air");
        assert_eq!(advance(119, Some("Second")), Some(120));
        receiver.quiet();
        advance(120, Some("Second"));
        receiver.expect("On air");
        advance(121, Some("Second"));
        receiver.quiet();
        advance(122, None);
        receiver.expect("");
        advance(123, None);
        assert_eq!(advance(124, Some("Second")), Some(242));
        receiver.quiet();
    }

    #[test]
    fn chatbox_legacy_and_missing_slots_use_defaults_without_enabling_sharing() {
        let options = Preferences::default();
        assert!(!options.enabled);
        assert_eq!(options.port, 9000);
        assert_eq!(options.destination, Destination::Vrchat);
        assert_eq!((options.update_seconds, options.repeat_seconds), (10, 0));
        assert!(options.clear_on_pause && options.music_note);
        let legacy = json!({"vrchatNowPlaying":true, "snap":5});
        let legacy = Preferences::from_settings(legacy.as_object().unwrap());
        assert!(legacy.enabled);
        assert_eq!(
            legacy.caption(track("One", "Artist")).unwrap().text,
            "♪ One — Artist"
        );
        for (index, &(layout, _)) in CUSTOM_LAYOUTS.iter().enumerate() {
            let settings = json!({"vrchatCaptionFormat":layout});
            let options = Preferences::from_settings(settings.as_object().unwrap());
            assert!(!options.enabled);
            assert_eq!(options.template, chatbox_caption::DEFAULT_TEMPLATES[index]);
        }
    }

    fn configure(worker: &Chatbox, settings: Value) {
        worker.configure(settings.as_object().unwrap());
    }

    #[test]
    fn chatbox_connection_check_uses_only_saved_destination_and_never_sends() {
        let receiver = Receiver::new();
        let port = receiver.port;
        let profile =
            std::env::temp_dir().join(format!("LummixChatboxCheck-{}-{port}", std::process::id()));
        fs::create_dir(&profile).unwrap();
        let path = profile.join("studio-preferences.json");
        let mixer = Mixer::new(&profile, &profile, false);
        let check = |headers: &[(String, String)]| {
            mixer.handle(
                "GET",
                "/mix/chatbox-connection",
                "http://127.0.0.1:41835",
                headers,
                NativeBody {
                    bytes: &[],
                    oversized: false,
                },
            )
        };
        let expect = |available, listening, port, destination: &str| {
            assert_eq!(
                check(&[]),
                (
                    200,
                    json!({"available":available,"listening":listening,"port":port,"destination":destination})
                )
            );
        };
        expect(false, false, 9000u16, "vrchat");
        let save = |dest: &str| {
            let settings = json!({"vrchatOscPort":port, "vrchatDestination":dest});
            crate::profile::studio_preferences(&path, settings.as_object(), false).unwrap();
        };
        let attach = |qa: bool| {
            mixer.attach_chatbox(
                Chatbox::spawn(
                    move |requested, dest| {
                        assert_eq!(requested, port);
                        local_receiver(requested, dest, qa)
                    },
                    |_| panic!("A connection check must never request a track"),
                    FAST_SECOND,
                )
                .unwrap(),
            );
        };
        save("vrchat");
        attach(false);
        expect(true, false, port, "vrchat"); // This process owns the test port.
        save("relay");
        let saved_doc = fs::read(&path).unwrap();
        expect(true, true, port, "relay");
        assert_eq!(fs::read(&path).unwrap(), saved_doc);
        receiver.quiet();
        assert_eq!(check(&[("Cookie".into(), "login=ignored".into())]).0, 403);
        attach(true);
        expect(true, false, port, "relay");
        mixer.stop_chatbox();
        expect(false, false, port, "relay");
        fs::write(&path, b"invalid").unwrap();
        assert_eq!(
            check(&[]),
            (503, json!({"error":"preferences_unavailable"}))
        );
        assert_eq!(fs::read(&path).unwrap(), b"invalid"); // The diagnostic never restores the backup.
        receiver.quiet();
        drop(mixer);
        fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn chatbox_off_during_slow_media_read_cancels_the_pending_post() {
        let receiver = Receiver::new();
        let (entered, reading) = mpsc::channel();
        let (release, waiting) = mpsc::channel();
        let first = AtomicBool::new(true);
        let port = receiver.port;
        let chatbox = Chatbox::spawn(
            move |requested, _| (requested == port).then_some(binding(1)),
            move |_| {
                if first.swap(false, Ordering::SeqCst) {
                    entered.send(()).unwrap();
                    waiting.recv_timeout(Duration::from_secs(3)).unwrap();
                }
                Some(track("Track", "Artist"))
            },
            FAST_SECOND,
        )
        .unwrap();
        configure(
            &chatbox,
            json!({"vrchatNowPlaying":true,"vrchatOscPort":port}),
        );
        reading.recv_timeout(Duration::from_secs(3)).unwrap();
        configure(
            &chatbox,
            json!({"vrchatNowPlaying":false,"vrchatOscPort":port}),
        );
        release.send(()).unwrap();
        drop(chatbox);
        receiver.quiet();
    }

    #[test]
    fn chatbox_rechecks_socket_identity_after_slow_media_and_before_shutdown_clear() {
        let first = Receiver::new();
        let port = first.port;
        let original = udp_owner(port).unwrap();
        let (entered, reading) = mpsc::channel();
        let (release, waiting) = mpsc::channel();
        let reads = AtomicUsize::new(0);
        let worker = Chatbox::spawn(
            move |requested, dest| {
                (requested == port)
                    .then(|| local_receiver(port, dest, false))
                    .flatten()
            },
            move |_| match reads.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    entered.send(()).unwrap();
                    waiting.recv_timeout(Duration::from_secs(3)).unwrap();
                    Some(track("Stale", "Artist"))
                }
                1 => Some(track("Current", "Artist")),
                _ => None,
            },
            FAST_SECOND,
        )
        .unwrap();
        configure(
            &worker,
            json!({"vrchatNowPlaying":true, "vrchatOscPort":port, "vrchatDestination":"relay",
            "vrchatClearOnPause":false, "vrchatUpdateSeconds":120}),
        );
        reading.recv_timeout(Duration::from_secs(3)).unwrap();
        drop(first);
        thread::sleep(Duration::from_millis(30));
        let second = Receiver::bind(port);
        let replacement = udp_owner(port).unwrap();
        assert_eq!(original.pid, replacement.pid);
        assert_ne!(original.created, replacement.created);
        release.send(()).unwrap();
        second.expect("♪ Current — Artist");
        drop(second);
        thread::sleep(Duration::from_millis(30));
        let third = Receiver::bind(port);
        assert_ne!(udp_owner(port).unwrap(), replacement);
        drop(worker);
        third.quiet();
    }

    #[test]
    fn chatbox_relay_coexists_with_another_producer_and_reconfigures_live() {
        let left = Receiver::new();
        let right = Receiver::new();
        let (left_port, right_port) = (left.port, right.port);
        let current = Arc::new(Mutex::new(Some(track("First", "Artist"))));
        let source = current.clone();
        let (observed, reads) = mpsc::channel();
        let worker = Chatbox::spawn(
            move |port, dest| {
                [left_port, right_port]
                    .contains(&port)
                    .then(|| local_receiver(port, dest, false))
                    .flatten()
            },
            move |_| {
                let track = source.lock().unwrap().clone();
                observed
                    .send(track.as_ref().map(|value| value.title.clone()))
                    .unwrap();
                track
            },
            FAST_SECOND,
        )
        .unwrap();
        let until_read = |title: Option<&str>| {
            let deadline = Instant::now() + Duration::from_secs(3);
            while reads
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap()
                .as_deref()
                != title
            {}
        };
        let mut opts = json!({"vrchatNowPlaying":true,"vrchatOscPort":left_port,"vrchatUpdateSeconds":40,
            "vrchatRepeatSeconds":15,"vrchatClearOnPause":false});
        configure(&worker, opts.clone()); // A real non-VRChat listener is ineligible in direct mode.
        thread::sleep(FAST_SECOND * OFFLINE_POLL_SECONDS);
        left.quiet();
        assert!(reads.try_recv().is_err());
        opts["vrchatDestination"] = json!("relay");
        let enabled_at = Instant::now();
        configure(&worker, opts.clone());
        left.expect("♪ First — Artist");

        let peer = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let tracking = b"/fixture/tracking\0\0\0,i\0\0\0\0\0\x07";
        peer.send_to(tracking, left.socket.local_addr().unwrap())
            .unwrap();
        let mut bytes = [0; 128];
        let (len, sender) = left.socket.recv_from(&mut bytes).unwrap();
        assert_eq!(sender, peer.local_addr().unwrap());
        assert_eq!(&bytes[..len], tracking);

        *current.lock().unwrap() = Some(track("Skipped", "Other"));
        until_read(Some("Skipped"));
        opts["vrchatMusicNote"] = json!(false);
        opts["vrchatCaptionFormat"] = json!("custom-2");
        opts["vrchatTemplate2"] = json!("On air\r\n{artist} / {title}");
        *current.lock().unwrap() = Some(track("Latest", "Artist"));
        configure(&worker, opts.clone());
        left.expect("On air\nArtist / Latest");
        assert!(enabled_at.elapsed() >= FAST_SECOND * 40);
        left.expect("On air\nArtist / Latest");
        assert!(enabled_at.elapsed() >= FAST_SECOND * 80);

        opts["vrchatRepeatSeconds"] = json!(0);
        configure(&worker, opts.clone());
        while reads.try_recv().is_ok() {}
        *current.lock().unwrap() = None;
        until_read(None);
        left.quiet();
        opts["vrchatOscPort"] = json!(right_port);
        configure(&worker, opts.clone());
        left.expect(""); // Moving ports clears the original post even while paused with clear-on-pause off.
        right.quiet();
        opts["vrchatCaptionFormat"] = json!("artist-title");
        *current.lock().unwrap() = Some(track("Right", "Artist"));
        configure(&worker, opts.clone());
        right.expect("Artist — Right");
        while reads.try_recv().is_ok() {}
        *current.lock().unwrap() = None;
        until_read(None);
        opts["vrchatNowPlaying"] = json!(false);
        configure(&worker, opts.clone());
        right.expect("");
        opts["vrchatNowPlaying"] = json!(true);
        *current.lock().unwrap() = Some(track("Again", "Artist"));
        configure(&worker, opts);
        right.expect("Artist — Again");
        while reads.try_recv().is_ok() {}
        *current.lock().unwrap() = None;
        until_read(None);
        drop(worker);
        right.expect("");
        right.quiet();
        left.quiet();
    }

    #[test]
    fn chatbox_rust_preferences_drive_private_udp_and_survive_service_restart() {
        let receiver = Receiver::new();
        let port = receiver.port;
        assert_eq!(udp_owner(port).unwrap().pid, std::process::id());
        assert_eq!(local_receiver(port, Destination::Vrchat, false), None);
        assert_eq!(
            local_receiver(port, Destination::Relay, false).unwrap().pid,
            std::process::id()
        );
        assert_eq!(local_receiver(port, Destination::Vrchat, true), None);
        assert_eq!(local_receiver(port, Destination::Relay, true), None);
        let profile =
            std::env::temp_dir().join(format!("LummixChatbox-{}-{port}", std::process::id()));
        fs::create_dir(&profile).unwrap();
        let running = Arc::new(AtomicBool::new(false));
        let reads = Arc::new(AtomicUsize::new(0));
        let start = || {
            let mixer = Mixer::new(&profile, &profile, false);
            let online = running.clone();
            let count = reads.clone();
            mixer.attach_chatbox(
                Chatbox::spawn(
                    move |requested, _| {
                        if requested == port && online.load(Ordering::Acquire) {
                            udp_owner(port)
                        } else {
                            None
                        }
                    },
                    move |_| {
                        count.fetch_add(1, Ordering::AcqRel);
                        Some(track("Midnight 💿", "星"))
                    },
                    FAST_SECOND,
                )
                .unwrap(),
            );
            mixer
        };
        let prefs = |mixer: &Mixer, patch: Option<Value>| {
            let path = "/mix/preferences";
            let origin = "http://127.0.0.1:41835";
            let empty = NativeBody {
                bytes: &[],
                oversized: false,
            };
            let (code, saved) = mixer.handle("GET", path, origin, &[], empty);
            assert_eq!(code, 200);
            assert_eq!(saved["vrchatChatbox"], true);
            assert_eq!(saved["vrchatChatboxOptions"], true);
            let Some(patch) = patch else {
                return (code, saved);
            };
            let headers = [
                ("Content-Type".into(), "application/json".into()),
                (
                    "X-Lum-Mix-Token".into(),
                    saved["token"].as_str().unwrap().to_owned(),
                ),
            ];
            let body = serde_json::to_vec(&patch).unwrap();
            mixer.handle(
                "POST",
                path,
                origin,
                &headers,
                NativeBody {
                    bytes: &body,
                    oversized: false,
                },
            )
        };
        let mixer = start();
        assert!(prefs(&mixer, None).1["settings"]
            .get("vrchatNowPlaying")
            .is_none());
        assert_eq!(
            prefs(
                &mixer,
                Some(json!({"settings":{"vrchatNowPlaying":"true"}}))
            )
            .0,
            400
        );
        assert_eq!(
            prefs(
                &mixer,
                Some(json!({"settings":{"vrchatNowPlaying":true},"migrate":true}))
            )
            .0,
            400
        );
        thread::sleep(FAST_SECOND * OFFLINE_POLL_SECONDS);
        receiver.quiet();
        assert_eq!(reads.load(Ordering::Acquire), 0);
        let choose = |mixer: &Mixer, enabled| {
            let (code, saved) = prefs(
                mixer,
                Some(json!({"settings":{"vrchatNowPlaying":enabled,"vrchatOscPort":port}})),
            );
            assert_eq!(code, 200);
            assert_eq!(saved["settings"]["vrchatNowPlaying"], enabled);
        };
        choose(&mixer, true);
        thread::sleep(FAST_SECOND * OFFLINE_POLL_SECONDS * 2);
        assert_eq!(reads.load(Ordering::Acquire), 0);
        receiver.quiet();
        running.store(true, Ordering::Release); // VRChat starts after the host, independent of UI.
        receiver.expect("♪ Midnight 💿 — 星");
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
            let path = profile.join("studio-preferences.json");
            let before = fs::read(&path).unwrap();
            let _busy = fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(&path)
                .unwrap();
            assert_eq!(
                prefs(
                    &mixer,
                    Some(json!({"settings":{"vrchatNowPlaying":false,"vrchatMusicNote":false}}))
                )
                .0,
                503
            );
            assert_eq!(fs::read(path).unwrap(), before);
        }
        thread::sleep(FAST_SECOND * 20);
        receiver.quiet();
        choose(&mixer, false);
        receiver.expect("");
        choose(&mixer, false);
        receiver.quiet();
        choose(&mixer, true);
        receiver.expect("♪ Midnight 💿 — 星");
        mixer.stop_chatbox();
        receiver.expect("");
        drop(mixer);
        let restarted = start();
        assert_eq!(
            prefs(&restarted, None).1["settings"]["vrchatNowPlaying"],
            true
        );
        receiver.expect("♪ Midnight 💿 — 星");
        choose(&restarted, false);
        receiver.expect("");
        drop(restarted);
        let disabled = start();
        assert_eq!(
            prefs(&disabled, None).1["settings"]["vrchatNowPlaying"],
            false
        );
        thread::sleep(FAST_SECOND * OFFLINE_POLL_SECONDS);
        receiver.quiet();
        drop(disabled);
        fs::remove_dir_all(profile).unwrap();
    }
}
