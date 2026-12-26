//! Retain only a node-scoped pool and file identifiers across RPC reads.
//! Neither credential strings nor configuration values belong in the proof.
use super::{Check, route};
use crate::linux::quota::pool_ref;
use agentdrome_platform::files::read_owned;
use serde::{Deserialize, de::IgnoredAny};
use serde_json::value::RawValue;
use std::{
    fs::{self, Metadata},
    io::ErrorKind,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::Path,
};

const MAX_FILE: usize = 512 * 1024;

#[derive(Deserialize)]
struct Auth<'a> {
    auth_mode: Option<&'a str>,
    #[serde(rename = "OPENAI_API_KEY", alias = "openai_api_key", alias = "api_key")]
    key: Option<IgnoredAny>,
    #[serde(borrow)]
    tokens: &'a RawValue,
}

#[derive(Deserialize)]
struct Tokens<'a> {
    account_id: &'a str,
}

fn login(node: &str, bytes: &[u8]) -> Option<String> {
    // Typed structs reject duplicate selectors. Require objects too, since
    // positional arrays would otherwise deserialize as structs.
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return None;
    }
    let auth: Auth = serde_json::from_slice(bytes).ok()?;
    if auth.key.is_some()
        || auth.auth_mode.is_some_and(|mode| mode != "chatgpt")
        || !auth.tokens.get().starts_with('{')
    {
        return None;
    }
    let id = serde_json::from_str::<Tokens>(auth.tokens.get())
        .ok()?
        .account_id;
    if id.is_empty() || id.len() >= 512 || !id.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    Some(pool_ref(node, id))
}

#[derive(PartialEq, Eq)]
pub(super) struct Stamp(u64, u64, i64, i64, u64);

fn stamp(meta: &Metadata) -> Stamp {
    Stamp(
        meta.dev(),
        meta.ino(),
        meta.ctime(),
        meta.ctime_nsec(),
        meta.len(),
    )
}

pub(super) fn socket_id(path: &Path) -> Check<Stamp> {
    let meta = path.symlink_metadata().map_err(|_| "unverified")?;
    if !meta.file_type().is_socket() {
        return Err("unverified");
    }
    Ok(stamp(&meta))
}

fn file(path: &Path, private: bool) -> Check<Option<(Stamp, Vec<u8>)>> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound && !private => return Ok(None),
        Err(_) => return Err("unverified"),
    };
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.len() > MAX_FILE as u64
        || (private && !matches!(meta.mode() & 0o7777, 0o400 | 0o600))
        || (!private && meta.mode() & 0o022 != 0)
    {
        return Err("unverified");
    }
    // read_owned validates the effective UID on the opened descriptor and
    // uses O_NOFOLLOW, O_NONBLOCK and a hard byte limit.
    let bytes = read_owned(path, MAX_FILE).map_err(|_| "unverified")?;
    let after = path.symlink_metadata().map_err(|_| "binding_changed")?;
    if stamp(&meta) != stamp(&after) || meta.len() != bytes.len() as u64 {
        return Err("binding_changed");
    }
    Ok(Some((stamp(&meta), bytes)))
}

#[derive(PartialEq, Eq)]
pub(super) struct Binding {
    home: (u64, u64),
    auth: Stamp,
    config: Option<Stamp>,
    pub(super) pool: String,
}

impl Binding {
    pub(super) fn has_config(&self) -> bool {
        self.config.is_some()
    }

    pub(super) fn read(home: &Path, node: &str) -> Check<Self> {
        let uid = fs::metadata("/proc/self").map_err(|_| "unverified")?.uid();
        let meta = home.symlink_metadata().map_err(|_| "unverified")?;
        if !meta.is_dir()
            || meta.uid() != uid
            || meta.mode() & 0o022 != 0
            || home.canonicalize().ok().as_deref() != Some(home)
        {
            return Err("unverified");
        }
        let (auth, bytes) = file(&home.join("auth.json"), true)?.ok_or("unverified")?;
        let pool = login(node, &bytes).ok_or("unverified")?;
        drop(bytes);
        let config = match file(&home.join("config.toml"), false)? {
            Some((stamp, bytes)) => {
                route::disk(&bytes)?;
                Some(stamp)
            }
            None => None,
        };
        Ok(Self {
            home: (meta.dev(), meta.ino()),
            auth,
            config,
            pool,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unambiguous_native_metadata_can_supply_a_pool() {
        assert_eq!(
            login("n", br#"{"auth_mode":"chatgpt","OPENAI_API_KEY":null,
            "tokens":{"account_id":"workspace","access_token":"ignored","refresh_token":"ignored"}}"#),
            Some(pool_ref("n", "workspace"))
        );
        for raw in [
            r#"{"tokens":{"account_id":"a"},"tokens":{"account_id":"b"}}"#,
            r#"{"tokens":{"account_id":"a","account_id":"b"}}"#,
            r#"{"tokens":{"account_id":"a"},"api_key":"secret"}"#,
            r#"{"tokens":{"account_id":"a"},"auth_mode":"chatgptAuthTokens"}"#,
            r#"{"tokens":{"account_id":"a"},"auth_mode":"apikey"}"#,
            r#"{"tokens":{"account_id":" "}}"#,
            r#"{"tokens":{"account_id":""}}"#,
            r#"{"tokens":["account"]}"#,
            r#"["chatgpt",null,{"account_id":"a"}]"#,
        ] {
            assert!(login("n", raw.as_bytes()).is_none());
        }
    }
}
