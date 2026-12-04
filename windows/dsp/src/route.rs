use crate::engine::{DuplexStage, Engine, Stereo, BLOCK};
use std::ffi::{c_int, c_ulong, c_void};
use std::ptr;
#[cfg(windows)]
#[path = "devices.rs"]
pub(crate) mod devices;
#[cfg(windows)]
#[path = "driver.rs"]
pub(crate) mod driver;

#[repr(C)]
pub struct Params {
    device: c_int,
    channels: c_int,
    format: c_ulong,
    latency: f64,
    host_settings: *const c_void,
}
#[repr(C)]
pub struct Device {
    version: c_int,
    name: *const u8,
    host: c_int,
    inputs: c_int,
    outputs: c_int,
    low_in: f64,
    low_out: f64,
    high_in: f64,
    high_out: f64,
    rate: f64,
}
#[repr(C)]
pub struct Host {
    version: c_int,
    api: c_int,
}
#[repr(C)]
pub struct Info {
    version: c_int,
    input_latency: f64,
    output_latency: f64,
    sample_rate: f64,
}
type Handle = *mut c_void;
type CallbackFn = unsafe extern "C" fn(
    *const f32,
    *mut Stereo,
    c_ulong,
    *const c_void,
    c_ulong,
    *mut c_void,
) -> c_int;

// Resolve these from the same PortAudio instance that mapped the selected IMMDevice IDs.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Api {
    device: unsafe extern "C" fn(c_int) -> *const Device,
    host: unsafe extern "C" fn(c_int) -> *const Host,
    open: unsafe extern "C" fn(
        *mut Handle,
        *const Params,
        *const Params,
        f64,
        c_ulong,
        c_ulong,
        CallbackFn,
        *mut c_void,
    ) -> c_int,
    start: unsafe extern "C" fn(Handle) -> c_int,
    active: unsafe extern "C" fn(Handle) -> c_int,
    info: unsafe extern "C" fn(Handle) -> *const Info,
    abort: unsafe extern "C" fn(Handle) -> c_int,
    close: unsafe extern "C" fn(Handle) -> c_int,
}

struct Callback {
    shared: Engine,
    stage: DuplexStage,
}
pub struct Route {
    api: Api,
    stream: Handle,
    _callback: Box<Callback>,
    frames: usize,
    #[cfg(windows)]
    driver: Option<std::sync::Arc<driver::Driver>>,
}
#[repr(C)]
pub struct OpenResult {
    pub handle: *mut Route,
    pub error: c_int,
    pub high_latency: c_int,
}
#[repr(C)]
pub struct Latency {
    pub input: f64,
    pub output: f64,
}

unsafe extern "C" fn render(
    input: *const f32,
    out: *mut Stereo,
    frames: c_ulong,
    _time: *const c_void,
    flags: c_ulong,
    user: *mut c_void,
) -> c_int {
    if out.is_null() {
        return 2;
    } // paAbort
    let cb = unsafe { &mut *user.cast::<Callback>() };
    let n = frames as usize;
    let source = if input.is_null() {
        None
    } else {
        Some(unsafe { std::slice::from_raw_parts(input, n) })
    };
    let output = unsafe { std::slice::from_raw_parts_mut(out, n) };
    cb.stage.render(&cb.shared, output, source, flags != 0);
    0 // paContinue
}

unsafe extern "C" fn measure(
    input: *const f32, _out: *mut Stereo, frames: c_ulong, _time: *const c_void,
    flags: c_ulong, user: *mut c_void,
) -> c_int {
    let cb = unsafe { &mut *user.cast::<Callback>() };
    let source = (!input.is_null()).then(|| unsafe { std::slice::from_raw_parts(input, frames as usize) });
    let mut scratch = [[0.; 2]; BLOCK];
    for offset in (0..frames as usize).step_by(BLOCK) {
        let n = BLOCK.min(frames as usize - offset);
        cb.stage.render(&cb.shared, &mut scratch[..n], source.map(|s| &s[offset..offset+n]), flags != 0);
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn lummix_route_open(
    engine: &Engine,
    api: &Api,
    mic: c_int,
    sink: c_int,
    wasapi: *const c_void,
) -> OpenResult {
    if sink < 0 { return OpenResult { handle: ptr::null_mut(), error: -9996, high_latency: 0 }; }
    unsafe { open_stream(engine, api, mic, Some(sink), wasapi) }
}

unsafe fn open_stream(engine: &Engine, api: &Api, mic: c_int, sink: Option<c_int>, wasapi: *const c_void) -> OpenResult {
    let failed = |error| OpenResult {
        handle: ptr::null_mut(),
        error,
        high_latency: 0,
    };
    #[cfg(windows)]
    let wasapi = if wasapi.is_null() { driver::settings() } else { wasapi };
    if mic < 0 || wasapi.is_null() {
        return failed(-9996);
    } // paInvalidDevice
    let Some(input) = (unsafe { (api.device)(mic).as_ref() }) else {
        return failed(-9996);
    };
    let output = sink.and_then(|idx| unsafe { (api.device)(idx).as_ref() });
    if input.inputs < 1
        || (sink.is_some() && output.is_none_or(|out| out.outputs < 2 || out.host != input.host))
        || unsafe { (api.host)(input.host).as_ref() }.is_none_or(|h| h.api != 13)
    {
        return failed(-9996);
    }
    let controls = *engine.controls.lock().unwrap();
    let mut cb = Box::new(Callback {
        shared: engine.clone(),
        stage: DuplexStage::new(controls),
    });
    let mut last_error = -9985;
    // Ask fast shared-mode endpoints for a 5 ms callback. Devices may negotiate
    // a larger Windows buffer or decline; the two original modes remain available.
    let fast = input.low_in > 0. && input.low_in <= 0.005
        && output.is_none_or(|out| out.low_out > 0. && out.low_out <= 0.005);
    for (frames, high) in [(BLOCK / 2, false), (BLOCK, false), (BLOCK, true)] {
        if frames < BLOCK && !fast {
            continue;
        }
        let src = Params {
            device: mic,
            channels: 1,
            format: 1,
            latency: if high { input.high_in } else { input.low_in },
            host_settings: wasapi,
        };
        let dst = sink.zip(output).map(|(device, output)| Params {
            device,
            channels: 2,
            format: 1,
            latency: if high {
                output.high_out
            } else {
                output.low_out
            },
            host_settings: wasapi,
        });
        let mut stream = ptr::null_mut();
        let err = unsafe {
            (api.open)(
                &mut stream,
                &src,
                dst.as_ref().map_or(ptr::null(), ptr::from_ref),
                48000.0,
                frames as c_ulong,
                0,
                if sink.is_some() { render } else { measure },
                (&mut *cb as *mut Callback).cast(),
            )
        };
        if err != 0 {
            last_error = err;
            continue;
        }
        let err = unsafe { (api.start)(stream) };
        if err == 0 {
            let route = Route {
                api: *api,
                stream,
                _callback: cb,
                frames,
                #[cfg(windows)]
                driver: None,
            };
            return OpenResult {
                handle: Box::into_raw(Box::new(route)),
                error: 0,
                high_latency: high as c_int,
            };
        }
        unsafe {
            (api.close)(stream);
        }
        last_error = err;
    }
    failed(last_error)
}
#[no_mangle]
pub unsafe extern "C" fn lummix_route_active(route: &Route) -> c_int {
    unsafe { (route.api.active)(route.stream) }
}
#[no_mangle]
pub extern "C" fn lummix_route_frames(route: &Route) -> usize {
    route.frames
}
#[no_mangle]
pub unsafe extern "C" fn lummix_route_latency(route: &Route) -> Latency {
    match unsafe { (route.api.info)(route.stream).as_ref() } {
        Some(i) => Latency {
            input: i.input_latency,
            output: i.output_latency,
        },
        None => Latency {
            input: 0.0,
            output: 0.0,
        },
    }
}
#[no_mangle]
pub unsafe extern "C" fn lummix_route_close(handle: *mut Route) -> c_int {
    if handle.is_null() {
        return 0;
    }
    let route = unsafe { Box::from_raw(handle) };
    #[cfg(windows)]
    let mut active = route.driver.as_ref().map(|driver| driver.streams.lock().unwrap());
    let error = unsafe {
        (route.api.abort)(route.stream);
        (route.api.close)(route.stream)
    };
    #[cfg(windows)]
    if let Some(count) = active.as_mut() {
        **count -= 1;
    }
    error
}

#[cfg(test)]
mod private_check_tests {
    use super::*;
    use crate::engine::{Controls, Packetizer, Shared};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    static INPUT_ONLY: AtomicBool = AtomicBool::new(false);
    thread_local! {
        static INPUT: Device = Device { version:2, name:ptr::null(), host:0, inputs:1, outputs:0,
            low_in:0.01, low_out:0., high_in:0.02, high_out:0., rate:48000. };
        static OUTPUT: Device = Device { version:2, name:ptr::null(), host:0, inputs:0, outputs:2,
            low_in:0., low_out:0.01, high_in:0., high_out:0.02, rate:48000. };
    }
    static WASAPI: Host = Host { version:1, api:13 };
    unsafe extern "C" fn device(index: c_int) -> *const Device {
        if index == 0 { INPUT.with(ptr::from_ref) } else { OUTPUT.with(ptr::from_ref) }
    }
    unsafe extern "C" fn host(_: c_int) -> *const Host { &WASAPI }
    unsafe extern "C" fn open(stream: *mut Handle, input: *const Params, out: *const Params,
        _: f64, _: c_ulong, _: c_ulong, callback: CallbackFn, data: *mut c_void) -> c_int {
        INPUT_ONLY.store(!input.is_null() && out.is_null(), Ordering::Relaxed);
        let mic = [0.125; BLOCK];
        unsafe {
            *stream = data;
            callback(mic.as_ptr(), ptr::null_mut(), BLOCK as c_ulong, ptr::null(), 0, data)
        }
    }
    unsafe extern "C" fn ok(_: Handle) -> c_int { 0 }
    unsafe extern "C" fn info(_: Handle) -> *const Info { ptr::null() }

    #[test]
    fn outgoing_web_toggle_keeps_its_callback_and_microphone() {
        use std::cell::Cell;
        thread_local! { static CALLBACK: Cell<Option<CallbackFn>> = const { Cell::new(None) }; }
        unsafe extern "C" fn open_duplex(stream: *mut Handle, input: *const Params, out: *const Params,
            _: f64, _: c_ulong, _: c_ulong, callback: CallbackFn, data: *mut c_void) -> c_int {
            if input.is_null() || out.is_null() || CALLBACK.get().is_some() { return -9996; }
            CALLBACK.set(Some(callback));
            unsafe { *stream = data; }
            0
        }
        let api = Api { device, host, open:open_duplex, start:ok, active:ok, close:ok, abort:ok, info };
        let controls = Controls { mic:1., music:0.5, depth:12., flags:0 };
        let engine = Arc::new(Shared::new(controls));
        engine.set_music_capture(false);
        let started = unsafe { lummix_route_open(&engine, &api, 0, 1, ptr::dangling::<u8>().cast()) };
        assert!(!started.handle.is_null());
        let stream = unsafe { (*started.handle).stream };
        let callback = CALLBACK.get().unwrap();
        let mic = [0.125; BLOCK];
        let music = [[8192,8192]; BLOCK];
        let mut out = [[0.; 2]; BLOCK];
        for (send_web_audio, expected) in [(false,0.125), (true,0.25), (false,0.125)] {
            engine.set_music_capture(send_web_audio);
            let mut producer = Packetizer::new(engine.bus.epoch.load(Ordering::Acquire));
            for _ in 0..2 {
                producer.push(&engine.bus, Some(&music), BLOCK, 0);
                assert_eq!(unsafe { callback(mic.as_ptr(), out.as_mut_ptr(), BLOCK as c_ulong, ptr::null(), 0, stream) }, 0);
            }
            assert_eq!(out[BLOCK - 1], [expected; 2]);
        }
        assert_eq!(unsafe { lummix_route_close(started.handle) }, 0);
        CALLBACK.set(None);
    }

    #[test]
    fn private_check_opens_no_output_and_measures_gains_and_mutes() {
        let api = Api { device, host, open, start:ok, active:ok, close:ok, abort:ok, info };
        for (flags, send_web_audio, expected_music, expected_mix) in [
            (0,true,0.25,0.375), (1,true,0.25,0.125), (2,true,0.25,0.25), (3,true,0.25,0.),
            (0,false,0.,0.25), (1,false,0.,0.)
        ] {
            let controls = Controls { mic:2., music:0.5, depth:12., flags };
            let mut shared = Shared::new(controls);
            shared.test_peaks = Some(Default::default());
            shared.set_music_capture(send_web_audio);
            let engine = Arc::new(shared);
            let samples = [[8192,8192]; BLOCK];
            Packetizer::new(engine.bus.epoch.load(Ordering::Acquire)).push(&engine.bus, Some(&samples), BLOCK, 0);
            let test = unsafe { open_stream(&engine, &api, 0, None, ptr::dangling::<u8>().cast()) };
            assert!(INPUT_ONLY.load(Ordering::Relaxed));
            assert!(!test.handle.is_null());
            let peaks = engine.test_peaks.as_ref().unwrap();
            for (value, expected) in peaks.iter().zip([0.125,expected_music,expected_mix]) {
                assert!((f32::from_bits(value.load(Ordering::Relaxed))-expected).abs()<0.0001);
            }
            assert_eq!(unsafe { lummix_route_close(test.handle) },0);
        }
    }
}
