//! A fixture CLI writes only {"account_id":"<uuid>"} into DEMO_HOME/identity.json.
//! Neither the record nor the observed ID crosses the plugin boundary.
use agentdrome_agent_adapter::{account, profile::Native};
use agentdrome_native_spec::Adapter;
use agentdrome_platform::files::read_owned;
use agentdrome_plugin_sdk::{Call, Context};
use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::ErrorKind,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    account_id: Uuid,
}

#[derive(Debug, PartialEq)]
enum Observation {
    Unavailable,
    SignedOut,
    Unknown,
    Authenticated(Uuid),
}

fn inspect(home: &Path) -> Observation {
    if !home.is_absolute() || !home.is_dir() || !home.canonicalize().is_ok_and(|p| p == home) {
        return Observation::Unavailable;
    }
    let file = home.join("identity.json");
    match fs::symlink_metadata(&file) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Observation::SignedOut,
        Ok(metadata) if metadata.is_file() && metadata.nlink() == 1 => (),
        _ => return Observation::Unknown,
    }
    read_owned(&file, 4096)
        .ok()
        // Serde can also deserialize a struct from a positional array. Require
        // the documented object shape, then let Record reject duplicate keys.
        .filter(|bytes| bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{'))
        .and_then(|data| serde_json::from_slice::<Record>(&data).ok())
        .map_or(Observation::Unknown, |record| {
            Observation::Authenticated(record.account_id)
        })
}

pub(super) fn current(spec: &Adapter, call: &Call) -> Value {
    let home = env::var_os(spec.override_env)
        .or_else(|| env::var_os(spec.home_env))
        .map(PathBuf::from);
    let status = match home.as_deref().map(inspect) {
        Some(Observation::Authenticated(_)) => "authenticated",
        Some(Observation::SignedOut) => "signed_out",
        Some(Observation::Unknown) => "unknown",
        _ => "unavailable",
    };
    account(
        spec.app,
        &call.instance,
        "current_login",
        status,
        "native",
        vec![],
    )
}

pub(super) fn evidence(call: &Call, profile: &Native) -> Value {
    let observed = inspect(profile.home());
    let mut state = profile.status(call, |_| match &observed {
        Observation::Authenticated(_) => Some(true),
        Observation::SignedOut => Some(false),
        _ => None,
    });
    if let Observation::Authenticated(id) = observed {
        state["observed_account_id"] = json!(id);
    }
    state
}

pub(super) fn status(spec: &Adapter, ctx: &mut Context, call: &Call) -> Result<Value> {
    let Some(profile) = Native::selected(ctx, call)? else {
        return Ok(current(spec, call));
    };
    Ok(profile.status(call, |home| match inspect(home) {
        Observation::Authenticated(id) if call.input["account_id"] == id.to_string() => Some(true),
        Observation::SignedOut => Some(false),
        _ => None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn identity_requires_a_single_bounded_record_in_the_selected_home() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("demo");
        let path = home.join("identity.json");
        assert_eq!(inspect(&home), Observation::Unavailable);
        fs::create_dir(&home).unwrap();
        assert_eq!(inspect(&home), Observation::SignedOut);
        let id = Uuid::new_v4();
        for data in [
            "not-json".to_owned(),
            json!({"account_id":"not-an-id"}).to_string(),
            json!({"account_id":Uuid::new_v4(),"extra":true}).to_string(),
            json!([id]).to_string(),
            format!(r#"{{"account_id":"{id}","account_id":"{id}"}}"#),
            " ".repeat(4097),
        ] {
            fs::write(&path, data).unwrap();
            assert_eq!(inspect(&home), Observation::Unknown);
        }
        fs::write(&path, format!(" \n\t{}", json!({"account_id":id}))).unwrap();
        assert_eq!(inspect(&home), Observation::Authenticated(id));
        let link = temp.path().join("link");
        symlink(&home, &link).unwrap();
        assert_eq!(inspect(&link), Observation::Unavailable);
        let linked = temp.path().join("linked");
        fs::hard_link(&path, &linked).unwrap();
        assert_eq!(inspect(&home), Observation::Unknown);
        fs::remove_file(&path).unwrap();
        symlink(&linked, &path).unwrap();
        assert_eq!(inspect(&home), Observation::Unknown);
    }
}
