//! OVR Toolkit's documented standalone Plugins DLL and its own Windows account credential.
use crate::{
    private_http,
    xsoverlay::{guard_path, library_paths, read, sha, stable_directories, steam_path},
};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Read, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::{Mutex, OnceLock},
};
use windows_sys::Win32::{
    Foundation::{ERROR_NOT_FOUND, GENERIC_READ},
    Security::Credentials::*,
    Storage::FileSystem::{
        FileDispositionInfo, MoveFileExW, SetFileInformationByHandle, DELETE,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, MOVEFILE_WRITE_THROUGH,
    },
};

const TARGET: &str = "Lummix.OVRToolkit.Wrist.v1";
pub(super) const NAME: &str = "Lummix.OVRToolkit.dll";
const PLUGIN: &[u8] = include_bytes!("../../ovr-toolkit/Lummix.OVRToolkit.dll");
const LIMIT: usize = 2560; // CRED_MAX_CREDENTIAL_BLOB_SIZE
const FILE_LIMIT: usize = 1024 * 1024;
const CHANGED: &str = "The existing plugin file could not be identified. Lummix left it in place.";
const LOCKED: &str =
    "Close OVR Toolkit, check that your Steam library is writable, then try again.";
const VAULT: &str = "Windows Credential Manager is unavailable. Sign in to Windows and try again.";
const DISCONNECTED: &str =
    "Wrist access is disconnected. The existing plugin file was left in place.";

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

trait Store: Send {
    fn load(&self) -> Result<Option<Value>, &'static str>;
    fn save(&self, record: Option<&Value>) -> Result<(), &'static str>;
}

struct CredentialStore(String);
impl Store for CredentialStore {
    fn load(&self) -> Result<Option<Value>, &'static str> {
        let target = wide(self.0.as_ref());
        let mut result = null_mut();
        if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut result) } == 0 {
            return if io::Error::last_os_error().raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
                Ok(None)
            } else {
                Err(VAULT)
            };
        }
        let record = unsafe {
            let blob = &*result;
            let parsed =
                if blob.CredentialBlob.is_null() || blob.CredentialBlobSize as usize > LIMIT {
                    None
                } else {
                    serde_json::from_slice(std::slice::from_raw_parts(
                        blob.CredentialBlob,
                        blob.CredentialBlobSize as usize,
                    ))
                    .ok()
                };
            CredFree(result.cast());
            parsed
        };
        record.map(Some).ok_or(VAULT)
    }
    fn save(&self, record: Option<&Value>) -> Result<(), &'static str> {
        let mut target = wide(self.0.as_ref());
        let Some(value) = record else {
            if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } != 0
                || io::Error::last_os_error().raw_os_error() == Some(ERROR_NOT_FOUND as i32)
            {
                return Ok(());
            }
            return Err(VAULT);
        };
        let mut bytes = serde_json::to_vec(value).map_err(|_| VAULT)?;
        if bytes.len() > LIMIT {
            return Err(VAULT);
        }
        let mut credential: CREDENTIALW = unsafe { std::mem::zeroed() };
        credential.Type = CRED_TYPE_GENERIC;
        credential.TargetName = target.as_mut_ptr();
        credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
        credential.CredentialBlob = bytes.as_mut_ptr();
        credential.CredentialBlobSize = bytes.len() as u32;
        let success = unsafe { CredWriteW(&credential, 0) } != 0;
        bytes.fill(0);
        if success {
            Ok(())
        } else {
            Err(VAULT)
        }
    }
}

fn roots(steam: &Path) -> Vec<PathBuf> {
    static FIELDS: OnceLock<regex::Regex> = OnceLock::new();
    let fields = FIELDS.get_or_init(|| {
        regex::Regex::new(r#"(?im)^\s*"(appid|installdir)"\s*"([^"\r\n]+)"\s*$"#).unwrap()
    });
    let mut roots = Vec::new();
    for library in library_paths(steam) {
        let apps = library.join("steamapps");
        let Ok(Some(bytes)) = read(&apps.join("appmanifest_1068820.acf")) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let entries = fields.captures_iter(&text).collect::<Vec<_>>();
        let field = |name: &str| {
            let mut matches = entries
                .iter()
                .filter(|entry| entry[1].eq_ignore_ascii_case(name));
            let value = matches.next()?.get(2)?.as_str();
            matches.next().is_none().then_some(value)
        };
        if field("appid") != Some("1068820") {
            continue;
        }
        let Some(dir) = field("installdir") else {
            continue;
        };
        if dir == "." || dir == ".." || dir.contains(['/', '\\', ':']) {
            continue;
        }
        let root = apps.join("common").join(dir);
        if guard_path(&root.join("OVR Toolkit.exe"), false).ok() != Some(true) {
            continue;
        }
        let Ok(root) = root.canonicalize() else {
            continue;
        };
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

fn status(state: &str, message: &str, removable: bool) -> Value {
    json!({"state": state, "message": message, "removable": removable})
}

fn file_sha(path: &Path) -> Result<Option<String>, &'static str> {
    read(path)
        .map_err(|_| CHANGED)?
        .map(|bytes| sha(&bytes).map_err(|_| CHANGED))
        .transpose()
}
fn owned(record: &Value, sha: &str) -> bool {
    record["sha"].as_str() == Some(sha) || record["pending"].as_str() == Some(sha)
}
fn root_for<'a>(candidates: &'a [PathBuf], receipt: Option<&Value>) -> Option<&'a PathBuf> {
    match receipt {
        None => candidates.first(),
        Some(record) => candidates
            .iter()
            .find(|root| Some(root.to_string_lossy().as_ref()) == record["root"].as_str()),
    }
}

// Compare bytes and delete the very same file handle. Another process cannot substitute
// a different file between verification and removal. OVR Toolkit may keep its DLL loaded.
fn remove_exact(path: &Path, record: &Value) -> Result<(), &'static str> {
    let file = fs::OpenOptions::new()
        .access_mode(GENERIC_READ | DELETE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| LOCKED)?;
    let metadata = file.metadata().map_err(|_| LOCKED)?;
    if !metadata.is_file()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || metadata.len() > FILE_LIMIT as u64
    {
        return Err(CHANGED);
    }
    let mut bytes = Vec::new();
    (&file)
        .take((FILE_LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| LOCKED)?;
    if !owned(record, &sha(&bytes).map_err(|_| CHANGED)?) {
        return Err(CHANGED);
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&disposition as *const FILE_DISPOSITION_INFO).cast(),
            std::mem::size_of_val(&disposition) as u32,
        )
    };
    if ok == 0 {
        Err(LOCKED)
    } else {
        Ok(())
    }
}

// No replace-existing flag: a file created by somebody else always wins the destination.
fn place(path: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let temp = path.with_file_name(format!(
        ".lummix-ovr-{}.tmp",
        private_http::token().ok_or(LOCKED)?
    ));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp)
        .map_err(|_| LOCKED)?;
    let result = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    let moved = result.is_ok()
        && unsafe {
            MoveFileExW(
                wide(temp.as_os_str()).as_ptr(),
                wide(path.as_os_str()).as_ptr(),
                MOVEFILE_WRITE_THROUGH,
            )
        } != 0;
    if !moved {
        let _ = fs::remove_file(&temp);
        return Err(LOCKED);
    }
    Ok(())
}

struct Installation {
    vault: Box<dyn Store>,
    steam: PathBuf,
    bytes: &'static [u8],
    version: String,
}
impl Installation {
    fn inspect(&self, candidates: &[PathBuf], record: Option<&Value>) -> Value {
        let Some(root) = root_for(candidates, record) else {
            return if record.is_some() {
                status("detached", "The linked Steam installation could not be found. You can disconnect its wrist access.", true)
            } else {
                status(
                    "missing",
                    "Install OVR Toolkit from your Steam Library, then choose Check again.",
                    false,
                )
            };
        };
        let path = root.join("Plugins").join(NAME);
        match (record, file_sha(&path)) {
            (None, Ok(None)) => status(
                "installable",
                "OVR Toolkit was found in your Steam library.",
                false,
            ),
            (None, _) => status("conflict", CHANGED, false),
            (Some(_), Ok(None)) => status(
                "repair",
                "The wrist module is missing. Repair it to reconnect.",
                true,
            ),
            (Some(r), Ok(Some(hash))) if owned(r, &hash) => {
                if r["enabled"] == true && hash == self.version {
                    status(
                        "ready",
                        "Installed. Open Lummix on your OVR Toolkit wristwatch.",
                        true,
                    )
                } else {
                    status(
                        "update",
                        "The wrist module is ready to update or reconnect.",
                        true,
                    )
                }
            }
            (Some(_), _) => status("conflict", CHANGED, true),
        }
    }
    fn manage(&self, action: &str) -> Result<Value, &'static str> {
        let previous = self.vault.load()?;
        let candidates = roots(&self.steam);
        let current = self.inspect(&candidates, previous.as_ref());
        if action == "status" {
            return Ok(current);
        }
        let Some(root) = root_for(&candidates, previous.as_ref()) else {
            if action == "remove" && previous.is_some() {
                self.vault.save(None)?;
                return Ok(self.inspect(&candidates, None));
            }
            return Ok(current);
        };
        let plugin_dir = root.join("Plugins");
        let path = plugin_dir.join(NAME);
        if action == "remove" && previous.is_some() && current["state"] == "conflict" {
            self.vault.save(None)?;
            return Ok(status("conflict", DISCONNECTED, false));
        }
        if action == "install"
            && !matches!(
                current["state"].as_str(),
                Some("installable" | "repair" | "update")
            )
        {
            return Ok(current);
        }
        if action == "remove" && previous.is_none() {
            return Ok(current);
        }
        let _root_guard = stable_directories(root).map_err(|_| LOCKED)?;
        if !guard_path(&plugin_dir, true).map_err(|_| CHANGED)? {
            if action == "remove" {
                self.vault.save(None)?;
                return Ok(self.inspect(&candidates, None));
            }
            fs::create_dir(&plugin_dir).map_err(|_| LOCKED)?;
        }
        let _plugin_guard = stable_directories(&plugin_dir).map_err(|_| LOCKED)?;
        let before = file_sha(&path)?;
        if before
            .as_ref()
            .is_some_and(|hash| previous.as_ref().is_none_or(|r| !owned(r, hash)))
        {
            return Err(CHANGED);
        }
        let mut record = match previous {
            Some(r) => r,
            None => json!({"root":root,"grant":private_http::token().ok_or(VAULT)?,"sha":null}),
        };
        record["enabled"] = json!(false);
        if action == "remove" {
            self.vault.save(Some(&record))?; // Revoke immediately, including an already loaded module.
            if before.is_some() {
                remove_exact(&path, &record)?;
            }
            self.vault.save(None)?;
            return Ok(self.inspect(&candidates, None));
        }
        // A crash here leaves a recognizable/retriable install and a disabled grant.
        record["pending"] = json!(self.version);
        self.vault.save(Some(&record))?;
        if before.as_deref() != Some(self.version.as_str()) {
            if before.is_some() {
                remove_exact(&path, &record)?;
            }
            place(&path, self.bytes)?;
        }
        if file_sha(&path)?.as_deref() != Some(self.version.as_str()) {
            return Err(CHANGED);
        }
        record["sha"] = json!(self.version);
        record["pending"] = Value::Null;
        record["enabled"] = json!(true);
        self.vault.save(Some(&record))?;
        Ok(self.inspect(&candidates, Some(&record)))
    }
    fn active_grant(&self) -> Option<String> {
        let r = self.vault.load().ok()??;
        let root = r["root"].as_str()?;
        let token = r["grant"].as_str()?;
        if r["enabled"] != true || token.len() != 43 {
            return None;
        }
        let path = Path::new(root).join("Plugins").join(NAME);
        file_sha(&path)
            .ok()
            .flatten()
            .is_some_and(|hash| r["sha"].as_str() == Some(hash.as_str()))
            .then(|| token.to_owned())
    }
}

pub(super) fn proof(key: &str, direction: &str, nonce: &str, body: &[u8]) -> Option<String> {
    use windows_sys::Win32::Security::Cryptography::{BCryptHash, BCRYPT_HMAC_SHA256_ALG_HANDLE};
    let mut message = format!("Lummix OVR Toolkit v1\n{direction}\n{nonce}\n").into_bytes();
    message.extend_from_slice(body);
    let mut digest = [0u8; 32];
    let result = unsafe {
        BCryptHash(
            BCRYPT_HMAC_SHA256_ALG_HANDLE,
            key.as_ptr(),
            key.len() as u32,
            message.as_ptr(),
            message.len() as u32,
            digest.as_mut_ptr(),
            32,
        )
    };
    (result == 0).then(|| digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(crate) struct Service {
    pub(crate) manager: String,
    installation: Mutex<Installation>,
    used: Mutex<std::collections::VecDeque<(u64, String)>>,
}
#[cfg(test)]
#[path = "ovr_toolkit_tests.rs"]
pub(crate) mod tests;
impl Service {
    pub(crate) fn new() -> Option<Self> {
        Some(Self {
            manager: private_http::token()?,
            used: Mutex::default(),
            installation: Mutex::new(Installation {
                vault: Box::new(CredentialStore(TARGET.into())),
                steam: steam_path(),
                bytes: PLUGIN,
                version: sha(PLUGIN).ok()?,
            }),
        })
    }
    pub(crate) fn manage(&self, action: &str) -> Value {
        let Ok(installation) = self.installation.lock() else {
            return status("error", LOCKED, false);
        };
        installation
            .manage(action)
            .unwrap_or_else(|message| status("error", message, false))
    }
    #[cfg(test)]
    fn with_grant<T>(&self, key: &str, action: impl FnOnce() -> T) -> Option<T> {
        let installation = self.installation.lock().ok()?;
        (installation.active_grant().as_deref() == Some(key)).then(action)
    }
    pub(crate) fn signed(
        &self,
        method: &str,
        nonce: &str,
        signature: &str,
        bytes: &[u8],
        action: impl FnOnce() -> (u16, Value),
    ) -> Option<(u16, Vec<u8>, String)> {
        let (stamp, random) = nonce.split_once('.')?;
        let stamp = stamp.parse::<u64>().ok()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs();
        if nonce.len() > 53
            || random.len() != 32
            || !random.bytes().all(|b| b.is_ascii_hexdigit())
            || signature.len() != 64
            || stamp.abs_diff(now) > 15
        {
            return None;
        }
        let installation = self.installation.lock().ok()?;
        let key = installation.active_grant()?;
        let expected = proof(&key, method, nonce, bytes)?;
        if expected
            .bytes()
            .zip(signature.bytes())
            .fold(0u8, |m, (a, b)| m | (a ^ b))
            != 0
        {
            return None;
        }
        let mut used = self.used.lock().ok()?;
        used.retain(|(until, _)| *until >= now);
        if used.len() >= 256 || used.iter().any(|(_, seen)| seen == nonce) {
            return None;
        }
        used.push_back((stamp.saturating_add(15), nonce.to_owned()));
        drop(used);
        let (status, result) = action();
        let body = serde_json::to_vec(&result).ok()?;
        let signature = proof(&key, &format!("response {status}"), nonce, &body)?;
        Some((status, body, signature))
    }
}
