//! Read the same signed-driver and boot evidence as Windows' device properties.
//! A bounded worker thread shares one result between simultaneous status requests.
use serde_json::{json, Value};
use std::{mem, ptr, sync::{Condvar, Mutex, OnceLock}, thread, time::{Duration, Instant}};
use windows::{
    core::{w, Result, BSTR, PCWSTR},
    Win32::System::{
        Com::*,
        Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE},
        Variant::VARIANT,
        Wmi::*,
    },
};
use windows_sys::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::{EventLog::*, Time::SystemTimeToFileTime},
};

const FILETIME_EPOCH_TICKS: u64 = 504_911_232_000_000_000;

struct Event(EVT_HANDLE);

impl Event {
    fn from_handle(handle: EVT_HANDLE) -> Option<Self> {
        (handle != 0).then(|| Self(handle))
    }
}
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            EvtClose(self.0);
        }
    }
}

fn boot_event() -> Option<String> {
    use windows_sys::w;
    unsafe {
        let query = Event::from_handle(EvtQuery(
            0,
            w!("System"),
            w!("*[System[Provider[@Name='Microsoft-Windows-Kernel-General'] and EventID=12]]"),
            EvtQueryChannelPath | EvtQueryReverseDirection,
        ))?;
        let mut handle = 0;
        let mut count = 0;
        if EvtNext(query.0, 1, &mut handle, 1500, 0, &mut count) == 0 {
            return None;
        }
        let event = Event::from_handle(handle)?;
        let paths = [
            w!("Event/System/EventRecordID"),
            w!("Event/System/TimeCreated/@SystemTime"),
        ];
        let context = Event::from_handle(EvtCreateRenderContext(
            2,
            paths.as_ptr(),
            EvtRenderContextValues,
        ))?;
        let mut fields: [EVT_VARIANT; 2] = mem::zeroed();
        let mut used = 0;
        if EvtRender(
            context.0,
            event.0,
            EvtRenderEventValues,
            mem::size_of_val(&fields) as u32,
            fields.as_mut_ptr().cast(),
            &mut used,
            &mut count,
        ) == 0
            || count != 2
            || fields[0].Type != EvtVarTypeUInt64 as u32
            || fields[1].Type != EvtVarTypeFileTime as u32
        {
            return None;
        }
        let ticks = FILETIME_EPOCH_TICKS.checked_add(fields[1].Anonymous.FileTimeVal)?;
        Some(format!("{}:{ticks}", fields[0].Anonymous.UInt64Val))
    }
}

// WMI supplies local wall time, six fractional digits, and a signed offset in minutes.
fn boot_ticks(cim: &str) -> Option<u64> {
    if !cim.is_ascii() || cim.len() != 25 || &cim[14..15] != "." {
        return None;
    }
    let number = |start, end| cim.get(start..end)?.parse::<u16>().ok();
    let time = SYSTEMTIME {
        wYear: number(0, 4)?,
        wMonth: number(4, 6)?,
        wDayOfWeek: 0,
        wDay: number(6, 8)?,
        wHour: number(8, 10)?,
        wMinute: number(10, 12)?,
        wSecond: number(12, 14)?,
        wMilliseconds: number(15, 18)?,
    };
    let mut file: FILETIME = unsafe { mem::zeroed() };
    if unsafe { SystemTimeToFileTime(&time, &mut file) } == 0 {
        return None;
    }
    let wall = (u64::from(file.dwHighDateTime) << 32) | u64::from(file.dwLowDateTime);
    let ticks = FILETIME_EPOCH_TICKS + wall + u64::from(number(18, 21)?) * 10;
    let offset = u64::from(number(22, 25)?) * 600_000_000;
    match &cim[21..22] {
        "+" => ticks.checked_sub(offset),
        "-" => ticks.checked_add(offset),
        _ => None,
    }
}

fn property(row: &IWbemClassObject, name: PCWSTR) -> Result<VARIANT> {
    let mut value = VARIANT::default();
    unsafe {
        row.Get(name, 0, &mut value, None, None)?;
    }
    Ok(value)
}

fn string(row: &IWbemClassObject, name: PCWSTR) -> Option<String> {
    BSTR::try_from(&property(row, name).ok()?)
        .ok()
        .map(|value| value.to_string())
}

fn rows(services: &IWbemServices, statement: &str) -> Result<Vec<IWbemClassObject>> {
    let query = unsafe {
        services.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from(statement),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )?
    };
    let mut rows = Vec::new();
    loop {
        let mut next = [None];
        let mut count = 0;
        let status = unsafe { query.Next(5000, &mut next, &mut count) };
        status.ok()?;
        if let Some(row) = next[0].take() {
            rows.push(row);
        }
        if status.0 == WBEM_S_TIMEDOUT.0 {
            return Err(windows::core::Error::from_hresult(
                windows::core::HRESULT::from_win32(windows::Win32::Foundation::ERROR_TIMEOUT.0),
            ));
        }
        if count == 0 {
            return Ok(rows);
        }
    }
}

fn evidence() -> Result<Value> {
    let locator: IWbemLocator =
        unsafe { CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)? };
    let empty = BSTR::default();
    let services = unsafe {
        locator.ConnectServer(
            &BSTR::from(r"ROOT\CIMV2"),
            &empty,
            &empty,
            &empty,
            WBEM_FLAG_CONNECT_USE_MAX_WAIT.0,
            &empty,
            None,
        )?
    };
    unsafe {
        CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            PCWSTR(ptr::null()),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )?;
    }
    let drivers: Vec<_> = rows(&services, "SELECT DeviceName, DriverProviderName, HardwareID, IsSigned, Signer, InfName FROM Win32_PnPSignedDriver WHERE DeviceName='VB-Audio Virtual Cable'")?
        .iter().map(|row| {
            let signed = property(row, w!("IsSigned")).ok().and_then(|v| bool::try_from(&v).ok()).unwrap_or(false);
            let inf = string(row,w!("InfName"));
            // PnP retains rows after uninstall. An absent published INF is positive
            // removal evidence; an unreadable or unknown path still needs attention.
            let installed = inf.as_deref().and_then(crate::cable_setup::published_inf)
                .and_then(|path| path.try_exists().ok());
            json!({"name":string(row,w!("DeviceName")), "provider":string(row,w!("DriverProviderName")),
                "hardware":string(row,w!("HardwareID")), "signed":signed,
                "signer":string(row,w!("Signer")), "inf":inf,"packageInstalled":installed})
        }).collect();
    let ticks = rows(
        &services,
        "SELECT LastBootUpTime FROM Win32_OperatingSystem",
    )
    .ok()
    .and_then(|found| string(found.first()?, w!("LastBootUpTime")))
    .and_then(|cim| boot_ticks(&cim));
    Ok(json!({"drivers":drivers, "boot":{"event":boot_event(),"ticks":ticks}}))
}

fn collect() -> Result<Value> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    }
    let result = evidence();
    unsafe {
        CoUninitialize();
    }
    result
}

#[derive(Default)]
struct Probe {
    running: bool,
    last: Option<(Instant, Option<Value>)>,
}

pub(super) fn snapshot() -> Option<Value> {
    static SHARED: OnceLock<(Mutex<Probe>, Condvar)> = OnceLock::new();
    let (lock, ready) = SHARED.get_or_init(Default::default);
    let mut state = lock.lock().ok()?;
    if let Some((when, value)) = &state.last {
        if when.elapsed() < Duration::from_secs(1) { return value.clone(); }
    }
    if !state.running {
        state.running = true;
        // Keep a single in-flight WMI request even if a caller times out. Audio never waits
        // on this thread, and a slow Windows provider cannot accumulate more workers.
        if thread::Builder::new().name("Lummix cable status".into()).spawn(move || {
            let value = std::panic::catch_unwind(collect).ok().and_then(Result::ok);
            if let Ok(mut state) = lock.lock() {
                state.last = Some((Instant::now(), value));
                state.running = false;
            }
            ready.notify_all();
        }).is_err() {
            state.running = false;
            return None;
        }
    }
    let (state, timeout) = ready.wait_timeout_while(state, Duration::from_secs(15), |p| p.running).ok()?;
    if timeout.timed_out() { return None; }
    state.last.as_ref()?.1.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_windows_status_returns_boot_evidence_and_an_explicit_driver_list() {
        let evidence=snapshot().expect("read local Windows PnP evidence");
        assert!(evidence["drivers"].is_array());
        assert!(evidence["boot"]["ticks"].is_u64() || evidence["boot"]["event"].is_string());
        assert_eq!(snapshot(),Some(evidence));
    }
    #[test]
    fn windows_boot_ticks_preserve_offset_and_microseconds_for_existing_markers() {
        assert_eq!(
            boot_ticks("19700101000000.000000+000"),
            Some(621_355_968_000_000_000)
        );
        assert_eq!(
            boot_ticks("19700101010000.123456+060"),
            Some(621_355_968_001_234_560)
        );
        assert_eq!(
            boot_ticks("19691231190000.123456-300"),
            Some(621_355_968_001_234_560)
        );
        assert_eq!(boot_ticks("not a WMI date"), None);
        assert_eq!(boot_ticks("19700101000000.000000+***"), None);
    }
}
