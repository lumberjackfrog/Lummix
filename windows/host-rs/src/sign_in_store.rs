use std::{ffi::OsString, io, path::Path};
use windows::{
    core::HSTRING,
    ApplicationModel::{StartupTask, StartupTaskState},
};

const LOGIN: &str = "LummixAtLogin";
const RESUME: &str = "LummixSetupResume";

fn task_state(id: &str, desired: Option<bool>) -> io::Result<StartupTaskState> {
    let operation = || -> windows::core::Result<StartupTaskState> {
        let task = StartupTask::GetAsync(&HSTRING::from(id))?.join()?;
        let state = task.State()?;
        if desired == Some(true) && state == StartupTaskState::Disabled {
            return task.RequestEnableAsync()?.join();
        }
        if desired == Some(false) && state == StartupTaskState::Enabled {
            task.Disable()?;
            return task.State();
        }
        Ok(state)
    };
    operation().map_err(io::Error::other)
}

fn is_enabled(state: StartupTaskState) -> bool {
    matches!(
        state,
        StartupTaskState::Enabled | StartupTaskState::EnabledByPolicy
    )
}

pub(crate) fn enabled(_: &Path) -> io::Result<bool> {
    task_state(LOGIN, None).map(is_enabled)
}

pub(crate) fn change(_: &Path, enable: bool) -> io::Result<()> {
    task_state(LOGIN, Some(enable)).map(|_| ())
}

pub(crate) fn resume_registration(_: &Path, enable: bool) -> io::Result<bool> {
    task_state(RESUME, Some(enable)).map(is_enabled)
}

pub(crate) fn resume_enabled(_: &Path) -> bool {
    task_state(RESUME, None).is_ok_and(is_enabled)
}

// Windows resolves each task through the package identity across app updates.
pub(crate) fn refresh(_: &Path) -> io::Result<()> {
    Ok(())
}
pub(crate) fn refresh_resume(_: &Path) -> io::Result<()> {
    Ok(())
}

pub(crate) fn response(_: &Path, enable: Option<bool>) -> serde_json::Value {
    let state = task_state(LOGIN, enable);
    let (enabled, editable, message) = match state {
        Ok(StartupTaskState::Disabled) => (Some(false), true, ""),
        Ok(StartupTaskState::Enabled) => (Some(true), true, ""),
        Ok(StartupTaskState::DisabledByUser) => (
            Some(false),
            false,
            "Turn on Lummix in Windows Settings under Apps, then Startup.",
        ),
        Ok(value) => (
            Some(is_enabled(value)),
            false,
            "Windows manages this startup setting.",
        ),
        Err(_) => (
            None,
            false,
            "Windows could not read the Lummix startup setting.",
        ),
    };
    serde_json::json!({"type":"lummix-startup-state","enabled":enabled,"editable":editable,"message":message})
}

pub fn run(args: &[OsString]) -> io::Result<()> {
    let [mode, _] = args else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Missing sign-in arguments",
        ));
    };
    let desired = match mode.to_str() {
        Some("state") => None,
        Some("enable") => Some(true),
        Some("disable") => Some(false),
        Some("refresh") => return Ok(()),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Unknown sign-in command",
            ))
        }
    };
    let state = task_state(LOGIN, desired)?;
    let token = match state {
        StartupTaskState::Enabled | StartupTaskState::EnabledByPolicy => "enabled",
        StartupTaskState::Disabled => "disabled",
        _ => "blocked",
    };
    println!("{token}");
    Ok(())
}
