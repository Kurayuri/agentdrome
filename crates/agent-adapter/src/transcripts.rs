//! Only the adapter knows how it names managed homes. Hand out existing log
//! roots through a private capability, never from an account or launch reply.
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn profile(name: &str, app: &str) -> bool {
    let hash = |s: &str, n| s.len() == n && s.bytes().all(|c| c.is_ascii_hexdigit());
    if let Some(id) = name.strip_prefix("account-") {
        return hash(id, 64);
    }
    // Gemini API profiles also have an independent home for each revision.
    app == "agy"
        && name
            .strip_prefix("profile-")
            .and_then(|s| s.split_once('-'))
            .is_some_and(|(id, revision)| hash(id, 24) && revision.parse::<u64>().is_ok())
}

pub fn list(data: &Path, app: &str) -> Result<Value> {
    ensure!(matches!(app, "codex" | "agy"), "unsupported application");
    let mut roots = Vec::new();
    for entry in fs::read_dir(data.canonicalize()?)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || !profile(&entry.file_name().to_string_lossy(), app) {
            continue;
        }
        let mut root = entry.path();
        if app == "agy" {
            root.push(".gemini");
            if !root.is_dir() || root.is_symlink() {
                continue;
            }
        }
        roots.push(root);
    }
    roots.sort_unstable();
    Ok(json!({"roots": roots}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_other_directories_and_external_links() {
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().unwrap();
        let temp = directory.path().canonicalize().unwrap();
        let account = temp.join(format!("account-{}", "a".repeat(64)));
        let api = temp.join(format!("profile-{}-17", "b".repeat(24)));
        fs::create_dir_all(account.join(".gemini")).unwrap();
        fs::create_dir_all(api.join(".gemini")).unwrap();
        fs::create_dir_all(temp.join("account-backup/.gemini")).unwrap();
        symlink(&account, temp.join(format!("account-{}", "c".repeat(64)))).unwrap();
        let linked = temp.join(format!("profile-{}-18", "b".repeat(24)));
        fs::create_dir(&linked).unwrap();
        symlink(&account, linked.join(".gemini")).unwrap();
        let codex = list(&temp, "codex").unwrap();
        let agy = list(&temp, "agy").unwrap();
        assert_eq!(codex["roots"], json!([account]));
        assert_eq!(
            agy["roots"],
            json!([account.join(".gemini"), api.join(".gemini")])
        );
    }
}
