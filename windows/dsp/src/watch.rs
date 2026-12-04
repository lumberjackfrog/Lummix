use crate::{capture, engine::Engine};
use std::ffi::{c_char, CStr, CString};
use std::ptr;
use std::sync::{
    atomic::{AtomicU32, Ordering},
    mpsc, Arc,
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

type Probe = unsafe extern "C" fn(*const c_char, *mut u32, *mut f64, *mut u32) -> i32;

pub struct Watch {
    command: mpsc::Sender<Command>,
    thread: Option<JoinHandle<()>>,
    status: Arc<AtomicU32>,
}
const CONNECTING: u32 = 0;
const NO_PLAYER: u32 = 1;
const SILENT: u32 = 2;
const RECEIVING: u32 = 3;
pub(crate) const DIRECT: u32 = 4;
const UNKNOWN: u32 = 5;
const AMBIGUOUS: u32 = 6;
pub(crate) const PERSONAL: u32 = 7;
pub(crate) const UNSUPPORTED: u32 = 8;

enum Command {
    #[cfg(test)]
    PlayerChanged,
    Stop,
}

fn run(engine: Engine, ids: CString, probe: Probe, supported: bool, rx: mpsc::Receiver<Command>, status: Arc<AtomicU32>) {
    let mut active: Option<((u32, u64), capture::Capture)> = None;
    loop {
        let (mut pid, mut created, mut edition) = (0, 0.0, 0);
        let outcome = unsafe { probe(ids.as_ptr(), &mut pid, &mut created, &mut edition) };
        let identity = (pid, created.to_bits());
        let desktop = engine.music_capture();
        if !desktop || outcome != 1 || active.as_ref().is_some_and(|(key, _)| *key != identity) {
            active = None;
        }
        let state = match outcome {
            3 => DIRECT,
            _ if !desktop => PERSONAL,
            _ if !supported => UNSUPPORTED,
            0 => NO_PLAYER,
            2 => AMBIGUOUS,
            1 if pid != 0 && created.is_finite() && (edition == 1 || edition == 2) => {
                if active.is_none() {
                    active = capture::open(&engine, pid, created)
                        .ok()
                        .map(|c| (identity, c));
                }
                match active
                    .as_ref()
                    .map(|(_, c)| capture::lummix_capture_state(c))
                {
                    Some(0) => CONNECTING,
                    Some(1) => SILENT,
                    Some(2) => RECEIVING,
                    _ => {
                        active = None;
                        UNKNOWN
                    }
                }
            }
            _ => {
                active = None;
                UNKNOWN
            }
        };
        // One word publishes the state and edition from the same probe.
        status.store(
            state
                | if (1..=2).contains(&edition) {
                    edition << 8
                } else {
                    0
                },
            Ordering::Release,
        );
        // In mic-only mode this is only a check for a Windows route bypass.
        // A player change wakes it immediately, including during the longer wait.
        let interval = if !desktop || !supported { 10000 } else if state == UNKNOWN { 2000 } else { 500 };
        match rx.recv_timeout(Duration::from_millis(interval)) {
            #[cfg(test)]
            Ok(Command::PlayerChanged) => {
                active = None;
                if rx.try_iter().any(|command| matches!(command, Command::Stop)) { break; }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            _ => break,
        }
    }
}
#[no_mangle]
pub unsafe extern "C" fn lummix_watch_start(
    engine: &Engine,
    ids: *const c_char,
    probe: Option<Probe>,
) -> *mut Watch {
    let Some(probe) = probe else {
        return ptr::null_mut();
    };
    if ids.is_null() {
        return ptr::null_mut();
    }
    start(engine, unsafe { CStr::from_ptr(ids) }, probe, true)
        .map_or(ptr::null_mut(), Box::into_raw)
}

pub(crate) fn start(engine: &Engine, ids: &CStr, probe: Probe, supported: bool) -> Option<Box<Watch>> {
    if serde_json::from_slice::<Vec<String>>(ids.to_bytes()).map_or(true, |v| v.is_empty()) {
        return None;
    }
    let ids = ids.to_owned();
    let engine = engine.clone();
    let status = Arc::new(AtomicU32::new(CONNECTING));
    let state = status.clone();
    let (command, rx) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("Lummix source routing".into())
        .spawn(move || run(engine, ids, probe, supported, rx, state)).ok()?;
    Some(Box::new(Watch { command, thread: Some(worker), status }))
}

#[cfg(test)]
impl Watch {
    pub(crate) fn player_changed(&self) {
        let _ = self.command.send(Command::PlayerChanged);
    }
}
#[no_mangle]
pub extern "C" fn lummix_watch_status(w: &Watch) -> u32 {
    w.status.load(Ordering::Acquire)
}
#[no_mangle]
pub unsafe extern "C" fn lummix_watch_close(w: *mut Watch) {
    if w.is_null() {
        return;
    }
    drop(unsafe { Box::from_raw(w) });
}
impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.command.send(Command::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Controls, Shared};
    use std::{sync::atomic::AtomicI32, time::Instant};

    static SOURCE: AtomicI32 = AtomicI32::new(1);

    unsafe extern "C" fn fixture_probe(_: *const c_char, pid: *mut u32, created: *mut f64, edition: *mut u32) -> i32 {
        unsafe { *pid = u32::MAX; *created = 1.; *edition = 1; }
        SOURCE.load(Ordering::Acquire)
    }

    #[test]
    fn personal_watch_only_reports_windows_bypass_and_wakes_when_the_player_changes() {
        SOURCE.store(1, Ordering::Release);
        let shared = Arc::new(Shared::new(Controls {mic:1.,music:1.,depth:12.,flags:0}));
        shared.set_music_capture(false);
        let ids = CString::new(r#"["fixture-cable"]"#).unwrap();
        let watch = start(&shared, &ids, fixture_probe, true).unwrap();
        let expect = |state| {
            let end = Instant::now() + Duration::from_secs(2);
            while lummix_watch_status(&watch) & 255 != state {
                assert!(Instant::now() < end, "expected status {state}");
                thread::sleep(Duration::from_millis(2));
            }
        };
        expect(PERSONAL); // a normal Spotify session is not captured
        SOURCE.store(3, Ordering::Release);
        watch.player_changed();
        expect(DIRECT);
        SOURCE.store(0, Ordering::Release);
        shared.set_music_capture(true);
        watch.player_changed();
        expect(NO_PLAYER);
        shared.set_music_capture(false);
        watch.player_changed();
        expect(PERSONAL);
    }
}
