//! Owned Windows audio route used by the standalone host.
use crate::{capture, engine, route};
use serde_json::Value;
use std::ffi::CString;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use engine::{Controls, Metrics};
pub use crate::route::devices::cable_render_priority;
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrowserTarget {
    pub pid: u32,
    pub created: u64,
}

pub fn inputs() -> Result<Vec<Value>, &'static str> {
    route::devices::inventory().map_err(|_| "route_unavailable")
}

/// Probe the packaged PortAudio runtime without opening a device.
pub fn verify_driver(library: &Path) -> Result<(), &'static str> {
    let path: Vec<_> = library.as_os_str().encode_wide().collect();
    for _ in 0..2 {
        let driver =
            NonNull::new(unsafe { route::driver::lummix_driver_load(path.as_ptr(), path.len()) })
                .ok_or("PortAudio initialization failed")?;
        unsafe {
            route::driver::lummix_driver_free(driver.as_ptr());
        }
    }
    Ok(())
}

pub struct LiveRoute {
    stream: NonNull<route::Route>,
    target: Option<BrowserTarget>,
    capture: Option<capture::Capture>,
    broadcast: bool,
    last_attempt: Option<Instant>,
    engine: engine::Engine,
    high: bool,
    supported: bool,
}

// The host serializes status, configuration and closure. The PortAudio callback only
// touches its own callback state and the atomics/mutexes in Shared. The stream retains
// the DLL until Pa_CloseStream has joined its callback.
unsafe impl Send for LiveRoute {}

impl LiveRoute {
    pub fn open(
        library: &Path,
        mic_id: &str,
        render_ids: &[String],
        controls: Controls,
        supported: bool,
    ) -> Result<Self, &'static str> {
        Self::open_kind(library, mic_id, render_ids, controls, supported, false)
    }
    pub fn private_check(
        library: &Path, mic_id: &str, render_ids: &[String], controls: Controls, supported: bool,
    ) -> Result<Self, &'static str> {
        Self::open_kind(library, mic_id, render_ids, controls, supported, true)
    }
    fn open_kind(
        library: &Path, mic_id: &str, render_ids: &[String], controls: Controls,
        supported: bool, private: bool,
    ) -> Result<Self, &'static str> {
        if render_ids.is_empty() && !private {
            return Err("cable_unavailable");
        }
        // PortAudio opens WASAPI endpoints on this caller, separate from its device-list thread.
        let _apartment = route::devices::Com::enter().map_err(|_| "route_unavailable")?;
        let input = CString::new(mic_id).map_err(|_| "selected_input_unavailable")?;
        let ids = CString::new(serde_json::to_vec(render_ids).map_err(|_| "cable_unavailable")?)
            .map_err(|_| "cable_unavailable")?;
        let path: Vec<u16> = library.as_os_str().encode_wide().collect();
        let driver =
            NonNull::new(unsafe { route::driver::lummix_driver_load(path.as_ptr(), path.len()) })
                .ok_or("audio_driver_unavailable")?;
        let driver = unsafe { Box::from_raw(driver.as_ptr()) };
        let mut shared = engine::Shared::new(controls);
        if private { shared.test_peaks = Some(Default::default()); }
        shared.set_music_capture(false);
        let engine = Arc::new(shared);
        let opened = if private {
            unsafe { route::driver::private_stream(&driver, &engine, input.as_ptr()) }
        } else {
            let pair = unsafe { route::driver::lummix_driver_pair(&driver, input.as_ptr(), ids.as_ptr()) };
            if pair.mic < 0 || pair.sink < 0 { return Err("restart_audio_helper"); }
            unsafe { route::driver::lummix_driver_stream(&driver, &engine, pair.mic, pair.sink) }
        };
        let stream = NonNull::new(opened.handle).ok_or("route_start_failed")?;
        Ok(Self {
            stream,
            target: None,
            capture: None,
            broadcast: false,
            last_attempt: None,
            engine,
            high: opened.high_latency != 0,
            supported,
        })
    }

    pub fn configure(&mut self, controls: Controls) {
        unsafe {
            engine::lummix_engine_controls(&self.engine, controls);
        }
    }
    pub fn set_web_audio(&mut self, broadcast: bool, target: Option<BrowserTarget>) {
        let target = target.filter(|_| broadcast && self.supported);
        if self.target != target || self.broadcast != broadcast {
            // Close the gate before retiring an old capture or reusing its microphone stream.
            self.engine.set_music_capture(false);
            self.capture.take();
            self.last_attempt = None;
            self.target = target;
            self.broadcast = broadcast;
        }
        let Some(target) = target else { return };
        if self.capture.as_ref().is_some_and(|cap| matches!(capture::lummix_capture_state(cap), 0..=2))
            || self.last_attempt.is_some_and(|time| time.elapsed() < Duration::from_secs(5)) {
            return;
        }
        self.capture.take();
        self.last_attempt = Some(Instant::now());
        self.engine.set_music_capture(true);
        self.capture = capture::open_browser(&self.engine, target.pid, target.created).ok();
    }
    pub fn active(&self) -> bool {
        unsafe { route::lummix_route_active(self.stream.as_ref()) == 1 }
    }
    pub fn latency(&self) -> (&'static str, [f64; 2]) {
        let latency = unsafe { route::lummix_route_latency(self.stream.as_ref()) };
        (
            if self.high { "high" } else { "low" },
            [latency.input, latency.output],
        )
    }
    pub fn metrics(&self) -> Metrics {
        engine::lummix_engine_metrics(&self.engine)
    }
    pub fn test_peaks(&self) -> [f32; 3] {
        self.engine.test_peaks.as_ref().map(|peaks|
            std::array::from_fn(|i| f32::from_bits(peaks[i].load(std::sync::atomic::Ordering::Relaxed)))
        ).unwrap_or_default()
    }
    pub fn source(&self) -> (&'static str, Option<&'static str>) {
        let state = if !self.broadcast {
            "personal_only"
        } else if !self.supported {
            "unsupported"
        } else if let Some(cap) = &self.capture {
            match capture::lummix_capture_state(cap) {
                0 => "connecting",
                1 => "waiting_audio",
                2 => "receiving",
                _ => "web_unavailable",
            }
        } else {
            "web_unavailable"
        };
        (state, Some("web"))
    }
}
impl Drop for LiveRoute {
    fn drop(&mut self) {
        unsafe {
            route::lummix_route_close(self.stream.as_ptr());
        }
    }
}

/// Read-only support diagnostic. It attaches only to the verified player PID+creation
/// time, never opens a microphone or an output stream, and always releases capture.
pub fn check_capture(pid: u32, created: f64) -> Result<i32, &'static str> {
    let engine = Arc::new(engine::Shared::new(Controls {
        mic: 1.,
        music: 1.,
        depth: 12.,
        flags: 0,
    }));
    let capture = capture::open(&engine, pid, created).map_err(|_| "capture_unavailable")?;
    let end = Instant::now() + Duration::from_secs(4);
    loop {
        let state = capture::lummix_capture_state(&capture);
        if !matches!(state, 0 | 1) || Instant::now() >= end {
            return Ok(state);
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}
