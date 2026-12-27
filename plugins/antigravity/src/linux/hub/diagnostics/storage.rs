//! Report only owned, regular file metadata. The unified marker describes
//! which file would be selected if file storage is active. Other backends
//! (keyring or ADC) cannot be ruled out from these files.
use agentdrome_platform::files::read_owned;
use rustix::process::geteuid;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{fs, io::ErrorKind, os::unix::fs::MetadataExt, path::Path};

struct FileState {
    present: Option<bool>,
    modified: Option<u64>,
}

impl FileState {
    fn at(root: &Path, relative: &str) -> Self {
        let unknown = Self {
            present: None,
            modified: None,
        };
        let missing = Self {
            present: Some(false),
            modified: None,
        };
        let mut path = root.to_path_buf();
        let mut parts = relative.split('/').peekable();
        while let Some(part) = parts.next() {
            path.push(part);
            let data = match fs::symlink_metadata(&path) {
                Ok(data) => data,
                Err(e) if e.kind() == ErrorKind::NotFound => return missing,
                Err(_) => return unknown,
            };
            if data.uid() != geteuid().as_raw() {
                return unknown;
            }
            if parts.peek().is_none() {
                return if data.is_file() {
                    Self {
                        present: Some(true),
                        modified: data.mtime().try_into().ok(),
                    }
                } else {
                    unknown
                };
            }
            if !data.is_dir() {
                return unknown;
            }
        }
        unknown
    }

    fn changed(&self, start: Option<u64>) -> Option<bool> {
        let (start, at) = (start?, self.modified?);
        // Both /proc boot time and the persisted observation use whole
        // seconds. Avoid claiming a change in the uncertain start interval.
        if at > start.saturating_add(1) {
            Some(true)
        } else if at < start {
            Some(false)
        } else {
            None
        }
    }

    fn public(&self, start: Option<u64>) -> Value {
        json!({"present":self.present,"modified_at":self.modified,"changed_after_start":self.changed(start)})
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    #[serde(default)]
    user_settings: Settings,
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    #[serde(default)]
    enable_adc: bool,
}

pub(super) fn inspect(root: &Path, start: Option<u64>, warnings: &mut Vec<&'static str>) -> Value {
    let legacy = FileState::at(root, "jetski-standalone-oauth-token");
    let unified = FileState::at(root, "jetski-standalone-oauth-token-unified");
    let marker = FileState::at(root, "antigravity-unified-session");
    let keyring = FileState::at(root, "cache/antigravity-keyring-unavailable");
    let config = FileState::at(root, "config/config.json");
    let adc = match config.present {
        Some(false) => Some(false),
        Some(true) => read_owned(&root.join("config/config.json"), 256 * 1024)
            .ok()
            .and_then(|raw| serde_json::from_slice::<Config>(&raw).ok())
            .map(|c| c.user_settings.enable_adc),
        None => None,
    };
    if adc.is_none() {
        warnings.push("auth_config_unknown");
    }
    if [
        legacy.present,
        unified.present,
        marker.present,
        keyring.present,
    ]
    .contains(&None)
    {
        warnings.push("file_slot_unknown");
    }
    let selected = match marker.present {
        Some(true) => Some("unified"),
        Some(false) => Some("legacy"),
        None => None,
    };
    if adc == Some(false) {
        match (marker.present, legacy.present, unified.present) {
            (Some(true), Some(true), Some(false)) | (Some(false), Some(false), Some(true)) => {
                warnings.push("inactive_file_slot_only")
            }
            (_, Some(true), Some(true)) => warnings.push("both_file_slots_present"),
            _ => (),
        }
    }
    if [legacy.changed(start), unified.changed(start)].contains(&Some(true)) {
        warnings.push("storage_changed_after_start");
    }
    if [
        marker.changed(start),
        keyring.changed(start),
        config.changed(start),
    ]
    .contains(&Some(true))
    {
        warnings.push("policy_changed_after_start");
    }
    json!({
        "file_slot":selected,"files":{"legacy":legacy.public(start),"unified":unified.public(start)},
        "unified_marker":marker.public(start),"keyring_unavailable_marker":keyring.public(start),
        "config_adc":adc,"keyring":{"legacy":"uninspected","unified":"uninspected"},
        "backend":"unknown"
    })
}
