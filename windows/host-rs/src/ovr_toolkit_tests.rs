use super::*;
use std::sync::Arc;

#[derive(Default, Clone)]
struct Memory(Arc<Mutex<Option<Value>>>);
impl Store for Memory {
    fn load(&self) -> Result<Option<Value>, &'static str> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, value: Option<&Value>) -> Result<(), &'static str> {
        *self.0.lock().unwrap() = value.cloned();
        Ok(())
    }
}
pub(crate) struct Fixture {
    pub(crate) root: PathBuf,
    steam: PathBuf,
    library: PathBuf,
    memory: Memory,
}
impl Fixture {
    pub(crate) fn new() -> Self {
        let base = std::env::temp_dir().join(format!(
            "lummix-ovr-test-{}",
            private_http::token().unwrap()
        ));
        let steam = base.join("Steam");
        let library = base.join("Secondary Steam Library");
        fs::create_dir_all(steam.join("steamapps")).unwrap();
        let apps = library.join("steamapps");
        let root = apps.join("common/OVR Toolkit");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            steam.join("steamapps/libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\"1\"\n{{\n\"path\" \"{}\"\n}}\n}}",
                library.display().to_string().replace('\\', "\\\\")
            ),
        )
        .unwrap();
        fs::write(
            apps.join("appmanifest_1068820.acf"),
            "\"AppState\"\n{\n\"appid\" \"1068820\"\n\"installdir\" \"OVR Toolkit\"\n}\n",
        )
        .unwrap();
        fs::write(root.join("OVR Toolkit.exe"), b"test Steam install marker").unwrap();
        Self {
            root,
            steam,
            library,
            memory: Memory::default(),
        }
    }
    pub(crate) fn service(&self) -> Service {
        Service {
            used: Mutex::default(),
            manager: private_http::token().unwrap(),
            installation: Mutex::new(Installation {
                vault: Box::new(self.memory.clone()),
                steam: self.steam.clone(),
                bytes: PLUGIN,
                version: sha(PLUGIN).unwrap(),
            }),
        }
    }
    pub(crate) fn key(&self) -> String {
        self.memory.load().unwrap().unwrap()["grant"]
            .as_str()
            .unwrap()
            .to_owned()
    }
    fn path(&self) -> PathBuf {
        self.root.join("Plugins").join(NAME)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let parent = self.steam.parent().unwrap();
        assert!(
            parent.starts_with(std::env::temp_dir())
                && parent
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("lummix-ovr-test-")
        );
        let _ = fs::remove_dir_all(parent);
    }
}

#[test]
fn installs_updates_repairs_and_revokes_without_touching_other_plugins() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let plugins = fixture.root.join("Plugins");
    fs::create_dir(&plugins).unwrap();
    fs::write(plugins.join("AnotherModule.dll"), b"third-party").unwrap();
    assert_eq!(service.manage("status")["state"], "installable");
    assert!(!fixture.path().exists());
    assert_eq!(service.manage("install")["state"], "ready");
    let first = fixture.key();
    assert!(service.with_grant(&first, || true).is_some());
    assert_eq!(service.manage("install")["state"], "ready");
    let state = fixture.memory.load().unwrap().unwrap();
    fs::write(fixture.path(), b"previous supported edition").unwrap();
    let mut old = state.clone();
    old["sha"] = json!(sha(b"previous supported edition").unwrap());
    fixture.memory.save(Some(&old)).unwrap();
    assert_eq!(service.manage("status")["state"], "update");
    assert_eq!(service.manage("install")["state"], "ready");
    assert_eq!(fs::read(fixture.path()).unwrap(), PLUGIN);
    assert_eq!(fixture.key(), first);
    fs::remove_file(fixture.path()).unwrap();
    assert!(service.with_grant(&first, || true).is_none());
    assert_eq!(service.manage("status")["state"], "repair");
    assert_eq!(service.manage("install")["state"], "ready");
    assert_eq!(service.manage("remove")["state"], "installable");
    assert!(service.with_grant(&first, || true).is_none());
    assert!(!fixture.path().exists());
    assert_eq!(
        fs::read(plugins.join("AnotherModule.dll")).unwrap(),
        b"third-party"
    );
    assert_eq!(service.manage("install")["state"], "ready");
    assert_ne!(fixture.key(), first);
}

#[test]
fn detects_every_registered_library_and_preserves_unknown_or_changed_files() {
    let fixture = Fixture::new();
    let service = fixture.service();
    fs::create_dir(fixture.root.join("Plugins")).unwrap();
    fs::write(fixture.path(), b"unowned").unwrap();
    assert_eq!(service.manage("install")["state"], "conflict");
    assert_eq!(fs::read(fixture.path()).unwrap(), b"unowned");
    assert!(fixture.memory.load().unwrap().is_none());
    fs::remove_file(fixture.path()).unwrap();
    service.manage("install");
    let grant = fixture.key();
    fs::write(fixture.path(), b"changed by another app").unwrap();
    assert!(service.with_grant(&grant, || true).is_none());
    assert_eq!(service.manage("remove")["state"], "conflict");
    assert!(fixture.memory.load().unwrap().is_none());
    assert_eq!(fs::read(fixture.path()).unwrap(), b"changed by another app");
    let manifest = fixture.library.join("steamapps/appmanifest_1068820.acf");
    for unsafe_dir in ["../Steam", "..", "C:/other", "foo\\bar"] {
        fs::write(
            &manifest,
            format!("\"appid\" \"1068820\"\n\"installdir\" \"{unsafe_dir}\""),
        )
        .unwrap();
        assert_eq!(service.manage("status")["state"], "missing");
    }
    fs::write(
        &manifest,
        "\"appid\" \"1173510\"\n\"installdir\" \"OVR Toolkit\"",
    )
    .unwrap();
    assert_eq!(service.manage("status")["state"], "missing");
}

#[test]
fn interrupted_install_never_authorizes_and_can_be_retried() {
    let f = Fixture::new();
    let s = f.service();
    s.manage("install");
    let mut record = f.memory.load().unwrap().unwrap();
    let key = f.key();
    record["enabled"] = json!(false);
    record["pending"] = record["sha"].clone();
    record["sha"] = Value::Null;
    f.memory.save(Some(&record)).unwrap();
    assert!(s.with_grant(&key, || true).is_none());
    assert_eq!(s.manage("install")["state"], "ready");
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(f.path())
        .unwrap();
    assert_eq!(s.manage("remove")["state"], "error");
    assert!(s.with_grant(&key, || true).is_none());
    drop(held);
    assert_eq!(s.manage("remove")["state"], "installable");
}

#[test]
fn windows_credentials_roundtrip_uses_a_disposable_test_target() {
    let store = CredentialStore(format!(
        "Lummix.Test.OVRToolkit.{}",
        private_http::token().unwrap()
    ));
    struct Cleanup<'a>(&'a CredentialStore);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = self.0.save(None);
        }
    }
    let _cleanup = Cleanup(&store);
    assert_eq!(store.load().unwrap(), None);
    let data =
        json!({"grant":private_http::token().unwrap(),"root":"isolated-test","enabled":true});
    store.save(Some(&data)).unwrap();
    assert_eq!(store.load().unwrap(), Some(data));
    store.save(None).unwrap();
    assert!(store.load().unwrap().is_none());
}
