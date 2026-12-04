use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::sync::Mutex;

const LIMIT: u64 = 64 * 1024;
const LOG: &str = "lummix.log";
const PREVIOUS: &str = "lummix.previous.log";

// Only these fixed probe outcomes can enter the optional web player diagnostic.
const WEB_SLEEP_BLOCKERS: [&str; 9] = [
    "web_sleep_wait_document",
    "web_sleep_wait_transport",
    "web_sleep_wait_title",
    "web_sleep_wait_timeline",
    "web_sleep_wait_overlay",
    "web_sleep_wait_ad_or_load",
    "web_sleep_wait_media",
    "web_sleep_wait_buffer",
    "web_sleep_deferred_by_runtime",
];

pub(crate) fn web_sleep_blocker(code: u32) -> Option<&'static str> {
    WEB_SLEEP_BLOCKERS.get(code.checked_sub(10)? as usize).copied()
}

#[repr(C)]
#[derive(Default)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[repr(C)]
struct OsVersion {
    size: u32,
    major: u32,
    minor: u32,
    build: u32,
    platform: u32,
    service_pack: [u16; 128],
}

#[link(name = "kernel32")]
extern "system" {
    fn GetSystemTime(time: *mut SystemTime);
}

#[link(name = "ntdll")]
extern "system" {
    fn RtlGetVersion(version: *mut OsVersion) -> i32;
}

fn operating_system() -> io::Result<u32> {
    let mut windows = OsVersion {
        size: std::mem::size_of::<OsVersion>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform: 0,
        service_pack: [0; 128],
    };
    if unsafe { RtlGetVersion(&mut windows) } != 0 {
        return Err(io::Error::other("Could not read Windows build"));
    }
    Ok(windows.build)
}

pub(crate) fn windows_build() -> u32 {
    operating_system().unwrap_or(0)
}

fn log_line(version: &str, event: &str) -> io::Result<String> {
    let mut time = SystemTime::default();
    unsafe { GetSystemTime(&mut time) };
    let build = operating_system()?;
    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z Lummix={version} WinBuild={} {event}\n",
        time.year, time.month, time.day, time.hour, time.minute, time.second, build
    ))
}

fn valid_version(version: &str) -> bool {
    let fields: Vec<_> = version.split('.').collect();
    fields.len() == 3
        && fields.iter().all(|field| {
            (1..=4).contains(&field.len())
                && field.bytes().all(|b| b.is_ascii_digit())
                && (field.len() == 1 || !field.starts_with('0'))
        })
}

fn valid_event(event: &str) -> bool {
    matches!(
        event,
        "opened"
            | "closed"
            | "startup_failed"
            | "studio_failed"
            | "wrist_failed"
            | "spotify_failed"
            | "web_player_pause_confirmed"
            | "web_player_suspended"
            | "web_player_resumed"
            | "window_failed"
            | "spotify_setup_failed"
            | "update_available"
            | "update_verified"
            | "update_network"
            | "update_invalid"
            | "update_storage"
            | "update_busy"
            | "update_launched"
            | "update_blocked"
            | "audio_status_unavailable"
    ) || WEB_SLEEP_BLOCKERS.contains(&event)
}

fn valid_snapshot(mix: &str, cable: &str, spotify: &str) -> bool {
    matches!(mix, "yes" | "no" | "unknown")
        && matches!(cable, "yes" | "no" | "unknown")
        && matches!(
            spotify,
            "off"
                | "connecting"
                | "unsupported"
                | "waiting_spotify"
                | "direct_to_cable"
                | "unavailable"
                | "receiving"
                | "waiting_audio"
                | "web_unavailable"
                | "personal_only"
                | "ambiguous"
                | "unknown"
        )
}

fn append(root: &Path, line: &str) -> io::Result<()> {
    fs::create_dir_all(root)?;
    let path = root.join(LOG);
    match path.metadata() {
        Ok(info) if info.len() + line.len() as u64 > LIMIT => {
            fs::rename(&path, root.join(PREVIOUS))?
        }
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())
}

fn clear(root: &Path) -> io::Result<()> {
    for file in [LOG, PREVIOUS] {
        match fs::remove_file(root.join(file)) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

static STATE: Mutex<(u64, bool)> = Mutex::new((0, false));

pub(crate) fn record(root: &Path, version: &str, event: &str) {
    if valid_event(event) {
        if let (Ok(_guard), Ok(line)) = (STATE.lock(), log_line(version, event)) {
            let _ = append(&root.join("Diagnostics"), &line);
        }
    }
}

pub(crate) fn delete_logs(root: &Path) -> io::Result<()> {
    let mut state = STATE
        .lock()
        .map_err(|_| io::Error::other("Diagnostic state unavailable"))?;
    state.0 = state.0.wrapping_add(1);
    clear(&root.join("Diagnostics"))
}

pub(crate) fn snapshot(root: &Path, version: &'static str) {
    let generation = {
        let Ok(mut state) = STATE.lock() else {
            return;
        };
        if state.1 {
            return;
        }
        state.1 = true;
        state.0
    };
    let root = root.join("Diagnostics");
    let spawned = std::thread::Builder::new()
        .name("Lummix diagnostic snapshot".into())
        .spawn(move || {
            let value = crate::local_http::LoopbackClient::new()
                .ok()
                .and_then(|http| http.get(41838, "/mix/mic", true, 32769).ok())
                .filter(|reply| reply.status == 200 && reply.body.len() <= 32768)
                .and_then(|reply| serde_json::from_slice::<serde_json::Value>(&reply.body).ok())
                .filter(|value| value.is_object());
            let summary = value.as_ref().map_or_else(
                || "audio_status_unavailable".to_owned(),
                |value| {
                    let flag = |field| match value[field].as_bool() {
                        Some(true) => "yes",
                        Some(false) => "no",
                        None => "unknown",
                    };
                    let capture = value["spotifyCapture"]
                        .as_str()
                        .filter(|capture| valid_snapshot("unknown", "unknown", capture))
                        .unwrap_or("unknown");
                    format!(
                        "audio_snapshot mix={} cable={} spotify={}",
                        flag("routeActive"),
                        flag("cableReady"),
                        capture
                    )
                },
            );
            if let Ok(mut state) = STATE.lock() {
                if generation == state.0 {
                    if let Ok(line) = log_line(version, &summary) {
                        let _ = append(&root, &line);
                    }
                }
                state.1 = false;
            }
        });
    if spawned.is_err() {
        if let Ok(mut state) = STATE.lock() {
            state.1 = false;
        }
    }
}

pub fn run(args: &[OsString]) -> io::Result<()> {
    let profile = env::var_os("LOCALAPPDATA")
        .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "Missing LOCALAPPDATA"))?;
    let root = Path::new(&profile).join("LumMix").join("Diagnostics");
    let args: Option<Vec<_>> = args.iter().map(|value| value.to_str()).collect();
    let invalid = || io::Error::new(ErrorKind::InvalidInput, "Invalid diagnostic command");
    match args.ok_or_else(invalid)?.as_slice() {
        ["clear"] => clear(&root),
        ["record", version, event] if valid_version(version) && valid_event(event) => {
            append(&root, &log_line(version, event)?)
        }
        ["snapshot", version, mix, cable, spotify]
            if valid_version(version) && valid_snapshot(mix, cable, spotify) =>
        {
            let event = format!("audio_snapshot mix={mix} cable={cable} spotify={spotify}");
            append(&root, &log_line(version, &event)?)
        }
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_fields_cannot_contain_private_values_or_newlines() {
        assert!(valid_version("1.0.9"));
        assert!(!valid_version("1.0.9\n"));
        assert!(!valid_version("01.0.9"));
        assert!(valid_event("opened"));
        assert!(!valid_event("C:/Private Song.mp3"));
        assert!(valid_snapshot("yes", "no", "receiving"));
        assert!(!valid_snapshot("yes", "no", "C:/Private Song.mp3"));
        let line = log_line("1.0.9", "opened").unwrap();
        assert!(line.contains("Z Lummix=1.0.9 WinBuild="));
        assert!(line.ends_with(" opened\n"));
    }

    #[test]
    fn rotation_replaces_old_archive_and_clear_only_removes_logs() {
        let root = env::temp_dir().join(format!("LummixHostTest-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let full = "a".repeat(LIMIT as usize);
        fs::write(root.join(LOG), &full).unwrap();
        fs::write(root.join(PREVIOUS), "older").unwrap();
        fs::write(root.join("other"), "leave").unwrap();
        append(&root, "opened\n").unwrap();
        assert_eq!(fs::read_to_string(root.join(PREVIOUS)).unwrap(), full);
        assert_eq!(fs::read_to_string(root.join(LOG)).unwrap(), "opened\n");
        clear(&root).unwrap();
        clear(&root).unwrap();
        assert!(!root.join(LOG).exists());
        assert!(!root.join(PREVIOUS).exists());
        assert_eq!(fs::read_to_string(root.join("other")).unwrap(), "leave");
        fs::remove_file(root.join("other")).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
