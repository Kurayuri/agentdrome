//! Direct local process contract checks. Both processes run with empty
//! environments, temporary homes and no network or live credentials.
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
use tempfile::tempdir;

const REGISTRY: &str = env!("CARGO_BIN_EXE_agentdrome-accounts");
const CANDIDATE: &str = env!("CARGO_BIN_EXE_agentdrome-accounts-reauth");

fn request(bin: &str, root: &Path, method: &str, params: Value, external: bool) -> Result<Value> {
    let mut cmd = Command::new(bin);
    cmd.env_clear()
        .env("AGENTDROME_PLUGIN_DATA", root)
        .env("AGENTDROME_HOME", root)
        .env("AGENTDROME_HOST", root.join("unused"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    if external {
        cmd.env("AGENTDROME_VAULT_KEY_FILE", root.join("unused.key"));
    }
    let mut child = cmd.spawn()?;
    writeln!(
        child.stdin.take().unwrap(),
        "{}",
        json!({
            "jsonrpc":"2.0","id":1,"method":method,"params":params
        })
    )?;
    let output = child.wait_with_output()?;
    assert!(output.status.success());
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[test]
fn alternate_process_has_identical_private_contract_and_refuses_external_vault() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(root, fs::Permissions::from_mode(0o700))?;
    }
    let first = request(REGISTRY, root, "manifest", Value::Null, false)?;
    let second = request(CANDIDATE, root, "manifest", Value::Null, false)?;
    assert_eq!(first["result"]["id"], "accounts");
    assert_eq!(second["result"]["id"], "accounts-reauth");
    for field in [
        "capabilities",
        "permissions",
        "requires",
        "version",
        "protocol",
    ] {
        assert_eq!(first["result"][field], second["result"][field]);
    }
    let capabilities = first["result"]["capabilities"].as_array().unwrap();
    for (id, effect) in [("account.snapshot", "read"), ("account.restore", "write")] {
        let item = capabilities.iter().find(|c| c["id"] == id).unwrap();
        assert_eq!(item["visibility"], "private");
        assert_eq!(item["effect"], effect);
    }
    let query = json!({"capability":"account.snapshot","node":"local","local_node":"local",
        "app":"","instance":"default","phase":"query","input":{}});
    let page = request(REGISTRY, root, "invoke", query.clone(), false)?["result"].clone();
    assert_eq!(page["total"], 0);
    let restore = json!({"capability":"account.restore","node":"local","local_node":"local",
        "app":"","instance":"default","phase":"apply","input":{"page":page}});
    for bin in [REGISTRY, CANDIDATE] {
        for action in [&query, &restore] {
            let response = request(bin, root, "invoke", action.clone(), true)?;
            assert!(
                response["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("外部密钥")
            );
            assert_eq!(fs::read_dir(root)?.count(), 0);
        }
    }
    Ok(())
}
