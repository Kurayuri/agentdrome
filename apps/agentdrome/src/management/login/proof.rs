//! Compare the official client's account/read to the managed file. Keep only
//! node-specific fingerprints. No credential, raw identity or path travels
//! through management responses, the operation journal or the binding store.
use agentdrome_platform::files::read_owned;
use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, os::unix::fs::MetadataExt, path::Path};
use zeroize::Zeroizing;

#[derive(Deserialize)]
struct Auth<'a> {
    auth_mode: Option<&'a str>,
    #[serde(rename = "OPENAI_API_KEY", alias = "openai_api_key", alias = "api_key")]
    key: Option<IgnoredAny>,
    #[serde(borrow)]
    tokens: Tokens<'a>,
    // Enforce object form, even when unknown client-owned fields are present.
    #[serde(flatten)]
    _other: BTreeMap<String, IgnoredAny>,
}

#[derive(Deserialize)]
struct Tokens<'a> {
    account_id: &'a str,
    #[serde(flatten)]
    _other: BTreeMap<String, IgnoredAny>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Proof {
    account: String,
    workspace: String,
}

fn fingerprint(node: &str, kind: &str, raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() >= 512 || !raw.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update(b"agentdrome.login.v1\0");
    hash.update(node);
    hash.update([0]);
    hash.update(kind);
    hash.update([0]);
    hash.update(raw);
    Some(format!("{:x}", hash.finalize()))
}

#[derive(PartialEq, Eq)]
pub(super) struct File {
    workspace: String,
    stamp: (u64, u64, i64, i64, u64),
}

pub(super) fn local(home: &Path, node: &str) -> Option<File> {
    let path = home.join("auth.json");
    let stamp = || {
        let m = path.symlink_metadata().ok()?;
        (m.is_file() && m.nlink() == 1 && matches!(m.mode() & 0o7777, 0o600 | 0o400))
            .then(|| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec(), m.len()))
    };
    let before = stamp()?;
    let bytes = Zeroizing::new(read_owned(&path, 512 * 1024).ok()?);
    let auth: Auth<'_> = serde_json::from_slice(&bytes).ok()?;
    if auth.key.is_some()
        || auth.auth_mode.is_some_and(|mode| mode != "chatgpt")
        || stamp()? != before
        || before.4 != bytes.len() as u64
    {
        return None;
    }
    Some(File {
        workspace: fingerprint(node, "workspace", auth.tokens.account_id)?,
        stamp: before,
    })
}

impl Proof {
    pub fn read(node: &str, data: &Value, file: &File) -> Option<Self> {
        if data["account"]["type"] != "chatgpt" || data["requiresOpenaiAuth"] != true {
            return None;
        }
        let account = match data["userId"].as_str() {
            Some(id) => fingerprint(node, "user", id)?,
            None => fingerprint(node, "email", data["account"]["email"].as_str()?)?,
        };
        let workspace = fingerprint(
            node,
            "workspace",
            data["workspaceRouting"]["chatgptAccountId"].as_str()?,
        )?;
        (workspace == file.workspace).then_some(Self { account, workspace })
    }

    pub fn view(&self) -> Value {
        json!({"account_fingerprint":self.account.get(..12),
            "workspace_fingerprint": self.workspace.get(..12)})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn only_an_owned_unambiguous_private_native_workspace_counts() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("auth.json");
        let good = r#"{"auth_mode":"chatgpt","tokens":{"account_id":"example-workspace","access_token":"fixture-marker"}}"#;
        fs::write(&file, good).unwrap();
        fs::set_permissions(&file, Permissions::from_mode(0o644)).unwrap();
        assert!(local(dir.path(), "node").is_none());
        fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
        let disk = local(dir.path(), "node").unwrap();
        let mut response = json!({"account":{"type":"chatgpt","email":"fixture-marker@invalid"},
            "requiresOpenaiAuth":true,"workspaceRouting":{"chatgptAccountId":"example-workspace"}});
        let proof = Proof::read("node", &response, &disk).unwrap();
        assert!(!proof.view().to_string().contains("fixture-marker"));
        assert!(
            !serde_json::to_string(&proof)
                .unwrap()
                .contains("example-workspace")
        );
        assert!(Proof::read("other", &response, &disk).is_none());
        response["account"]["email"] = Value::Null;
        assert!(Proof::read("node", &response, &disk).is_none());
        response["userId"] = json!("example-user");
        response["workspaceRouting"]["chatgptAccountId"] = json!("different");
        assert!(Proof::read("node", &response, &disk).is_none());
        for bad in [
            r#"{"tokens":{"account_id":"x","account_id":"y"}}"#,
            r#"{"tokens":["x"]}"#,
            r#"{"tokens":{"account_id":"x"},"api_key":"fixture"}"#,
            r#"{"auth_mode":"apikey","tokens":{"account_id":"x"}}"#,
        ] {
            fs::write(&file, bad).unwrap();
            assert!(local(dir.path(), "node").is_none());
        }
        fs::write(&file, good).unwrap();
        fs::hard_link(&file, dir.path().join("other")).unwrap();
        assert!(local(dir.path(), "node").is_none());
    }
}
