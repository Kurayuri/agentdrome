use super::*;
use agentdrome_agent_adapter::runtime::Runtime;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use crc::{CRC_32_ISCSI, Crc};
use std::{
    cell::RefCell,
    fs,
    io::{Cursor, Read},
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};
use tempfile::TempDir;

fn elf(marker: u8) -> Vec<u8> {
    // A minimal executable ELF header and one bounded executable LOAD
    // segment. Tests never run these bytes or contact a real release source.
    let mut data = vec![0u8; 128];
    data[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    data[16] = 2;
    data[18] = if cfg!(target_arch = "aarch64") {
        183
    } else {
        62
    };
    data[32] = 64;
    data[54] = 56;
    data[56] = 1;
    data[64] = 1;
    data[68] = 5;
    data[96] = 128;
    data[127] = marker;
    data
}

struct Mock {
    urls: RefCell<Vec<String>>,
    releases: Value,
    meta: Value,
    payload: Vec<u8>,
}
impl Mock {
    fn new(version: &str, generation: u8) -> Self {
        let payload = elf(generation);
        let checksum = Crc::<u32>::new(&CRC_32_ISCSI).checksum(&payload);
        Self {
            urls: RefCell::new(vec![]),
            releases: json!([{"version":version,"execution_id":99},{"version":"0.1.0","execution_id":"4"},
                {"version":"8.0.0-rc.1","execution_id":"96"},{"version":"0.0.0","execution_id":null}]),
            meta: json!({"size":"128","generation":generation.to_string(),"crc32c":STANDARD.encode(checksum.to_be_bytes())}),
            payload,
        }
    }
    fn count(&self) -> usize {
        self.urls.borrow().len()
    }
}
impl Source for Mock {
    fn get(&self, url: &str, _timeout: u64) -> Result<Box<dyn Read>> {
        self.urls.borrow_mut().push(url.into());
        if url == feed::INDEX {
            return Ok(Box::new(Cursor::new(serde_json::to_vec(&self.releases)?)));
        }
        let arch = feed::arch()?;
        let version = self.releases[0]["version"].as_str().unwrap();
        if url
            == format!(
                "https://storage.googleapis.com/storage/v1/b/antigravity-public/o/antigravity-hub%2F{version}-99%2Funsigned%2Flanguage_server-linux-{arch}?fields=size,crc32c,generation"
            )
        {
            return Ok(Box::new(Cursor::new(serde_json::to_vec(&self.meta)?)));
        }
        assert_eq!(
            url,
            format!(
                "https://storage.googleapis.com/antigravity-public/antigravity-hub/{version}-99/unsigned/language_server-linux-{arch}?generation={}",
                self.meta["generation"].as_str().unwrap()
            )
        );
        Ok(Box::new(Cursor::new(self.payload.clone())))
    }
}

fn setup() -> (TempDir, Hub) {
    let dir = tempfile::tempdir().unwrap();
    let hub = Hub {
        root: dir.path().join("install"),
        state: dir.path().join("plugin"),
        discovery: dir.path().join("discovery.json"),
    };
    fs::create_dir(&hub.state).unwrap();
    (dir, hub)
}
fn call(name: &str) -> Call {
    Call {
        capability: name.into(),
        app: "agy".into(),
        node: "self".into(),
        local_node: "self".into(),
        instance: "default".into(),
        input: json!({}),
        phase: if name == "hub.verify" {
            Phase::Query
        } else {
            Phase::Preview
        },
        role: Default::default(),
        hub_id: None,
        preview: None,
    }
}
fn confirm(hub: &Hub, name: &str, mock: &Mock) -> Result<Value> {
    let mut request = call(name);
    let count = mock.count();
    request.preview = Some(run(hub, &request, mock)?);
    assert_eq!(mock.count(), count);
    request.phase = Phase::Apply;
    run(hub, &request, mock)
}
fn current(hub: &Hub) -> String {
    hub.selected(true).unwrap().unwrap().version.to_string()
}
fn native(root: &Path) {
    let binary = root.join(format!(
        "bin/1.0.0-{}/language_server",
        feed::arch().unwrap()
    ));
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    for dir in [root, root.join("bin").as_path(), binary.parent().unwrap()] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(&binary, elf(0)).unwrap();
    fs::set_permissions(binary, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn no_custom_endpoints_no_implicit_network_and_no_invalid_metadata() {
    let (_dir, hub) = setup();
    let mock = Mock::new("1.2.0", 4);
    for name in ["hub.check", "hub.install", "hub.rollback", "hub.verify"] {
        let mut request = call(name);
        request.input = json!({"url":"https://invalid.example/private"});
        assert!(run(&hub, &request, &mock).is_err());
        request.input = json!({});
        request.instance = "desktop".into();
        assert!(run(&hub, &request, &mock).is_err());
    }
    assert_eq!(
        run(&hub, &call("hub.verify"), &mock).unwrap()["integrity"],
        "missing"
    );
    assert!(run(&hub, &call("hub.install"), &mock).is_err());
    assert_eq!(mock.count(), 0);
    assert!(!hub.root.exists());
    assert_eq!(fs::read_dir(&hub.state).unwrap().count(), 0);
    let mut ambiguous = Mock::new("1.2.0", 4);
    ambiguous
        .releases
        .as_array_mut()
        .unwrap()
        .push(json!({"version":"1.2.0","execution_id":"77"}));
    assert!(confirm(&hub, "hub.check", &ambiguous).is_err());
    assert_eq!(ambiguous.count(), 1);
    let mut known = Mock::new("1.2.0", 4);
    known.meta["crc32c"] = json!("4waSgw==");
    assert_eq!(
        feed::latest(&known).unwrap().checksum().unwrap(),
        0xe3069283
    );
    for value in [
        json!("../build"),
        json!("https://bad"),
        json!("-1"),
        json!(""),
    ] {
        let mut invalid = Mock::new("1.2.0", 4);
        invalid.releases[0]["execution_id"] = value;
        assert!(confirm(&hub, "hub.check", &invalid).is_err());
        assert_eq!(invalid.count(), 1);
    }
    for (key, value) in [
        ("size", json!("0")),
        ("size", json!("9999999999")),
        ("generation", json!("a/b")),
        ("crc32c", json!("invalid")),
    ] {
        let mut invalid = Mock::new("1.2.0", 4);
        invalid.meta[key] = value;
        assert!(confirm(&hub, "hub.check", &invalid).is_err());
    }
    assert_eq!(fs::read_dir(&hub.state).unwrap().count(), 0);
}

#[test]
fn first_install_upgrade_and_offline_rollback_do_not_start_a_service() {
    let (_dir, hub) = setup();
    let first = Mock::new("1.9.0", 1);
    let candidate = confirm(&hub, "hub.check", &first).unwrap();
    assert_eq!(candidate["candidate"]["version"], "1.9.0");
    assert_eq!(first.count(), 2);
    assert!(!hub.root.exists());
    let saved = confirm(&hub, "hub.install", &first).unwrap();
    assert_eq!(saved["vendor_signature"], false);
    assert_eq!(saved["restarts"], false);
    assert_eq!(first.count(), 5);
    assert_eq!(current(&hub), "1.9.0");
    assert!(install::latest(&hub.root).unwrap().is_none());
    assert!(!hub.discovery.exists());
    assert_eq!(
        confirm(&hub, "hub.install", &first).unwrap()["changed"],
        false
    );
    assert_eq!(first.count(), 5);
    assert!(run(&hub, &call("hub.rollback"), &first).is_err());
    let later = Mock::new("1.10.0", 2);
    confirm(&hub, "hub.check", &later).unwrap();
    confirm(&hub, "hub.install", &later).unwrap();
    let report = run(&hub, &call("hub.verify"), &later).unwrap();
    assert_eq!(report["integrity"], "verified");
    assert_eq!(report["previous"], saved["selected"]);
    assert_eq!(current(&hub), "1.10.0");
    let mut start = call("runtime.start");
    start.preview = Some(hub.dispatch(&start).unwrap());
    assert_eq!(
        start.preview.as_ref().unwrap()["launch"]["version"],
        "1.10.0"
    );
    confirm(&hub, "hub.rollback", &later).unwrap();
    assert_eq!(current(&hub), "1.9.0");
    start.phase = Phase::Apply;
    assert!(
        hub.dispatch(&start)
            .unwrap_err()
            .to_string()
            .contains("runtime changed")
    );
    confirm(&hub, "hub.rollback", &later).unwrap();
    assert_eq!(current(&hub), "1.10.0");
    assert_eq!(later.count(), 5);
    assert!(!hub.discovery.exists());
}

#[test]
fn a_prior_native_installation_can_be_recovered_even_when_an_update_was_modified() {
    let (_dir, hub) = setup();
    native(&hub.root);
    let mock = Mock::new("1.2.0", 4);
    assert_eq!(
        run(&hub, &call("hub.verify"), &mock).unwrap()["integrity"],
        "untracked"
    );
    confirm(&hub, "hub.check", &mock).unwrap();
    confirm(&hub, "hub.install", &mock).unwrap();
    let installed = hub.selected(true).unwrap().unwrap().binary;
    fs::write(&installed, elf(5)).unwrap();
    assert!(hub.selected(true).is_err());
    let check = run(&hub, &call("hub.verify"), &mock).unwrap();
    assert_eq!(check["integrity"], "changed");
    assert!(hub.dispatch(&call("runtime.start")).is_err());
    fs::write(hub.state.join("hub-candidate.json"), "invalid").unwrap();
    let check = run(&hub, &call("hub.verify"), &mock).unwrap();
    assert_eq!(check["integrity"], "changed");
    assert_eq!(check["rollback_available"], true);
    assert!(run(&hub, &call("hub.install"), &mock).is_err());
    confirm(&hub, "hub.rollback", &mock).unwrap();
    assert_eq!(current(&hub), "1.0.0");
    assert_eq!(fs::read(&installed).unwrap(), elf(5));
    assert!(run(&hub, &call("hub.rollback"), &mock).is_err());
    assert_eq!(mock.count(), 5);
}

#[test]
fn native_launch_keeps_legacy_directory_policy_but_unsafe_rollback_is_never_adopted() {
    let (_dir, hub) = setup();
    native(&hub.root);
    fs::set_permissions(&hub.root, fs::Permissions::from_mode(0o775)).unwrap();
    let preview = hub.dispatch(&call("runtime.start")).unwrap();
    assert_eq!(preview["launch"]["version"], "1.0.0");
    let mock = Mock::new("1.2.0", 4);
    confirm(&hub, "hub.check", &mock).unwrap();
    assert!(run(&hub, &call("hub.install"), &mock).is_err());
    assert_eq!(current(&hub), "1.0.0");
    assert_eq!(mock.count(), 2);
}

#[test]
fn rejected_bytes_changed_metadata_and_lock_conflicts_leave_the_original_selection() {
    let (_dir, hub) = setup();
    let first = Mock::new("1.1.0", 1);
    confirm(&hub, "hub.check", &first).unwrap();
    confirm(&hub, "hub.install", &first).unwrap();
    let path = hub.state.join("hub-selection.json");
    let before = fs::read(&path).unwrap();
    for bad in [
        "size",
        "crc",
        "architecture",
        "generation",
        "lock",
        "changed_candidate",
    ] {
        let mut next = Mock::new("1.2.0", 2);
        match bad {
            "size" => {
                next.payload.push(1);
            }
            "crc" => {
                next.payload[127] = 9;
            }
            "architecture" => {
                next.payload[18] = 0;
                let crc = Crc::<u32>::new(&CRC_32_ISCSI).checksum(&next.payload);
                next.meta["crc32c"] = json!(STANDARD.encode(crc.to_be_bytes()));
            }
            _ => (),
        }
        confirm(&hub, "hub.check", &next).unwrap();
        let mut install = call("hub.install");
        install.preview = Some(run(&hub, &install, &next).unwrap());
        install.phase = Phase::Apply;
        let _guard = if bad == "lock" {
            Some(install::InstallLock::acquire(&hub.root).unwrap())
        } else {
            None
        };
        if bad == "generation" {
            next.meta["generation"] = json!("34");
        }
        if bad == "changed_candidate" {
            confirm(&hub, "hub.check", &first).unwrap();
        }
        assert!(run(&hub, &install, &next).is_err(), "{bad}");
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(current(&hub), "1.1.0");
        assert_eq!(fs::read_dir(hub.root.join("bin")).unwrap().count(), 1);
    }
}

#[test]
fn a_preexisting_target_or_symlink_is_never_overwritten() {
    let (dir, hub) = setup();
    native(&hub.root);
    let next = Mock::new("1.2.0", 2);
    confirm(&hub, "hub.check", &next).unwrap();
    let folder = state::candidate(&hub).unwrap().unwrap().directory();
    let target = hub.root.join("bin").join(folder);
    let foreign = dir.path().join("foreign");
    fs::create_dir(&foreign).unwrap();
    symlink(&foreign, &target).unwrap();
    assert!(confirm(&hub, "hub.install", &next).is_err());
    assert_eq!(fs::read_dir(&foreign).unwrap().count(), 0);
    fs::remove_file(&target).unwrap();
    fs::create_dir(&target).unwrap();
    let binary = target.join("language_server");
    fs::write(&binary, elf(99)).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(confirm(&hub, "hub.install", &next).is_err());
    assert_eq!(fs::read(&binary).unwrap(), elf(99));
    assert_eq!(current(&hub), "1.0.0");
}
