//! Cold operations under the independent parent's exclusive ownership.
//! Reuse the CLI's authenticated archive and restore protections directly,
//! including the exact offline plan comparison. No CLI, path or key is
//! accepted from Web input.
use super::{Confirm, Inputs, Job};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::path::Path;

fn execute(run: impl Fn(Confirm) -> Result<Value>) -> Result<Value> {
    let preview = run(Confirm {
        apply: false,
        expect: None,
    })?;
    let expected = preview["result"]["plan_sha256"]
        .as_str()
        .context("missing cold plan")?;
    let output = run(Confirm {
        apply: true,
        expect: Some(expected.into()),
    })?;
    ensure!(output["result"]["verified"] == true, "unverified backup");
    Ok(output["result"].clone())
}

fn job(home: &Path, archive: &Path, key: &Path, to: Option<&Path>) -> Result<Job> {
    Job::new(
        home,
        Inputs {
            archive: archive.into(),
            key_file: key.into(),
        },
        to.map(Path::to_path_buf),
    )
}

pub(crate) fn backup(home: &Path, archive: &Path, key: &Path) -> Result<Value> {
    let create = !key.try_exists()?;
    let operation = job(home, archive, key, None)?;
    Ok(execute(|confirm| operation.backup(create, confirm))?["snapshot"].clone())
}

pub(crate) fn verify(home: &Path, archive: &Path, key: &Path) -> Result<Value> {
    let result = job(home, archive, key, None)?.read(None)?;
    ensure!(result["result"]["verified"] == true, "unverified archive");
    Ok(result["result"]["snapshot"].clone())
}

pub(crate) fn restore(
    home: &Path,
    archive: &Path,
    key: &Path,
    to: &Path,
    expected: &str,
) -> Result<()> {
    let operation = job(home, archive, key, Some(to))?;
    let output = execute(|confirm| operation.read(Some(confirm)))?;
    ensure!(
        output["restored_node"]["id"] == expected,
        "restored node identity mismatch"
    );
    Ok(())
}
