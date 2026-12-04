//! Remember the user's devices across a cable installation. Restore only roles
//! that Windows still points at the verified basic cable when the user clicks.
use super::{inventory, signed_ids, take_pwstr, Apartment, DRIVER, VENDOR};
use serde_json::{json, Value};
use std::{collections::BTreeSet, ffi::c_void, fs::File, io::Read, path::Path};
use windows::core::{IUnknown_Vtbl, Interface, GUID, HRESULT, HSTRING, PCWSTR};
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, EDataFlow, ERole,
    IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

const ROLES: [(EDataFlow, ERole); 6] = [
    (eRender, eConsole),
    (eRender, eMultimedia),
    (eRender, eCommunications),
    (eCapture, eConsole),
    (eCapture, eMultimedia),
    (eCapture, eCommunications),
];
type Choices = [Option<String>; 6];

// IPolicyConfig, as used by Windows desktop audio utilities. This optional COM
// interface may be unavailable. Every assignment is read back through MMDevice.
windows::core::imp::define_interface!(
    PolicyConfig,
    PolicyVtable,
    0xf8679f50_850a_41cf_9c72_430f290290c8
);
#[repr(C)]
pub struct PolicyVtable {
    base: IUnknown_Vtbl,
    before_set_default: [usize; 10],
    set_default: unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT,
}
const POLICY_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

fn current(enumerator: &IMMDeviceEnumerator, index: usize) -> Option<String> {
    let (flow, role) = ROLES[index];
    let id = unsafe {
        enumerator
            .GetDefaultAudioEndpoint(flow, role)
            .and_then(|d| d.GetId())
    }
    .ok()?;
    Some(take_pwstr(id).to_ascii_lowercase()).filter(|s| !s.is_empty())
}

struct Devices {
    enumerator: IMMDeviceEnumerator,
    available: [BTreeSet<String>; 2],
    cable: BTreeSet<String>,
    _com: Apartment,
}
impl Devices {
    fn read(ids: &Value) -> Option<Self> {
        let com = Apartment::enter().ok()?;
        let enumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok()?;
        let mut available = [BTreeSet::new(), BTreeSet::new()];
        let mut cable = signed_ids(ids, "Render");
        cable.extend(signed_ids(ids, "Capture"));
        for (direction, flow) in [eRender, eCapture].into_iter().enumerate() {
            for row in inventory(flow, DEVICE_STATE_ACTIVE).ok()? {
                // Even before a first install, never save a stale VB-CABLE endpoint as a target.
                if !cable.contains(&row.id)
                    && !row.adapter.eq_ignore_ascii_case(VENDOR)
                    && !row.driver.eq_ignore_ascii_case(DRIVER)
                {
                    available[direction].insert(row.id);
                }
            }
        }
        Some(Self {
            enumerator,
            available,
            cable,
            _com: com,
        })
    }
    fn choices(&self) -> Choices {
        std::array::from_fn(|i| current(&self.enumerator, i))
    }
}

fn load(path: &Path) -> Option<Choices> {
    let mut data = Vec::new();
    File::open(path)
        .ok()?
        .take(8193)
        .read_to_end(&mut data)
        .ok()?;
    if data.len() > 8192 {
        return None;
    }
    let record: Value = serde_json::from_slice(&data).ok()?;
    if record["version"] != 1 {
        return None;
    }
    serde_json::from_value(record["roles"].clone()).ok()
}

fn save(path: &Path, devices: &Devices, before_install: bool) {
    let previous = load(path);
    if previous.is_some() && !before_install {
        return;
    }
    let mut roles = previous.clone().unwrap_or_default();
    for (i, active) in devices.choices().into_iter().enumerate() {
        if active
            .as_ref()
            .is_some_and(|id| devices.available[i / 3].contains(id))
        {
            roles[i] = active;
        }
    }
    if roles.iter().any(Option::is_some) && previous.as_ref() != Some(&roles) {
        let _ = crate::setup_runtime::write_marker(path, &json!({"version":1,"roles":roles}));
    }
}

pub(crate) fn before_install(path: &Path) {
    if let Some(devices) = Devices::read(&Value::Null) {
        save(path, &devices, true);
    }
}

fn eligible<'a>(
    index: usize,
    active: Option<&str>,
    saved: &'a Choices,
    cable: &BTreeSet<String>,
    available: &[BTreeSet<String>; 2],
) -> Option<&'a str> {
    if !cable.contains(active?) {
        return None;
    }
    saved[index]
        .as_deref()
        .filter(|id| available[index / 3].contains(*id) && !cable.contains(*id))
}

pub(crate) fn check(path: &Path, ids: &Value, apply: bool) -> Value {
    let Some(devices) = Devices::read(ids) else {
        return json!({"available":false});
    };
    save(path, &devices, false);
    let saved = load(path).unwrap_or_default();
    let mut restored = 0;
    if apply {
        let policy: windows::core::Result<PolicyConfig> =
            unsafe { CoCreateInstance(&POLICY_CLIENT, None, CLSCTX_ALL) };
        if let Ok(policy) = policy {
            for i in 0..ROLES.len() {
                let active = current(&devices.enumerator, i);
                if let Some(target) = eligible(
                    i,
                    active.as_deref(),
                    &saved,
                    &devices.cable,
                    &devices.available,
                ) {
                    let id = HSTRING::from(target);
                    let result = unsafe {
                        (policy.vtable().set_default)(
                            policy.as_raw(),
                            PCWSTR(id.as_ptr()),
                            ROLES[i].1,
                        )
                    };
                    if result.is_ok() && current(&devices.enumerator, i).as_deref() == Some(target)
                    {
                        restored += 1;
                    }
                }
            }
        }
    }
    let active = devices.choices();
    let remaining = active
        .iter()
        .enumerate()
        .filter(|(i, id)| {
            eligible(
                *i,
                id.as_deref(),
                &saved,
                &devices.cable,
                &devices.available,
            )
            .is_some()
        })
        .count();
    let displaced = active
        .iter()
        .flatten()
        .filter(|id| devices.cable.contains(*id))
        .count();
    json!({"available":remaining>0,"restored":restored,"remaining":remaining,"displaced":displaced,
        "verified":active.iter().all(Option::is_some)})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restores_only_displaced_roles_to_an_available_device_in_the_same_direction() {
        let saved: Choices = [
            "speakers",
            "headphones",
            "offline",
            "mic",
            "cable-in",
            "speakers",
        ]
        .map(|v| Some(v.into()));
        let cable = ["cable-out", "cable-in"]
            .map(String::from)
            .into_iter()
            .collect();
        let available = [
            ["speakers", "headphones"]
                .map(String::from)
                .into_iter()
                .collect(),
            ["mic"].map(String::from).into_iter().collect(),
        ];
        let pick = |i, active| eligible(i, active, &saved, &cable, &available);
        assert_eq!(pick(0, Some("cable-out")), Some("speakers"));
        assert_eq!(pick(1, Some("another-headset")), None);
        assert_eq!(pick(2, Some("cable-out")), None);
        assert_eq!(pick(3, Some("cable-in")), Some("mic"));
        assert_eq!(pick(4, Some("cable-in")), None);
        assert_eq!(pick(5, Some("cable-in")), None);
        assert_eq!(pick(0, None), None);
        assert_eq!(pick(0, Some("speakers")), None);
    }
}
