//! Only a Gemini API profile needs a settings file. Native account selections
//! use a CLI flag at launch so an existing user's settings are left untouched.
use agentdrome_agent_adapter::{profile::Native, provider::Provider};
use agentdrome_platform::files::{atomic_json, ensure_private_dir, read_owned};
use agentdrome_plugin_sdk::{Call, Context, Phase};
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

fn key_home(data: &Path, provider: &Provider) -> PathBuf {
    let hash = format!("{:x}", Sha256::digest(provider.id.as_bytes()));
    data.join(format!("profile-{}-{}", &hash[..24], provider.revision))
}

fn verify(home: &Path, provider: &Provider) -> Result<()> {
    ensure!(
        home.is_absolute() && home.canonicalize()? == home,
        "invalid managed CLI profile"
    );
    let settings = home.join(".gemini/antigravity-cli/settings.json");
    ensure!(
        settings.canonicalize()? == settings,
        "unexpected managed CLI settings path"
    );
    let saved: Value = serde_json::from_slice(&read_owned(&settings, 1024 * 1024)?)
        .context("invalid managed CLI settings")?;
    ensure!(
        saved["modelProvider"] == "gemini" && saved["model"] == provider.model,
        "受管 CLI 设置已变更，请检查后重新选择供应商"
    );
    Ok(())
}

fn set(data: &Path, provider: &Provider) -> Result<()> {
    ensure!(
        provider.protocol == "gemini",
        "expected Gemini API provider"
    );
    let home = key_home(data, provider);
    let root = home.join(".gemini");
    let cli = root.join("antigravity-cli");
    for path in [&home, &root, &cli] {
        ensure_private_dir(path)?;
    }
    let settings = cli.join("settings.json");
    if !settings.try_exists()? {
        atomic_json(
            &settings,
            &json!({"modelProvider":"gemini","model":provider.model}),
        )?;
    }
    verify(&home, provider)?;
    provider.bind(data)
}

pub fn launch(ctx: &mut Context) -> Result<Value> {
    let Some(provider) = Provider::active(ctx, "agy")? else {
        return Ok(json!({"mode":"default"}));
    };
    if provider.protocol == "native" {
        return Ok(Native::for_provider(ctx, &provider)?.launch_with(&provider));
    }
    ensure!(
        provider.protocol == "gemini",
        "unsupported managed CLI protocol"
    );
    let home = key_home(ctx.data_dir(), &provider);
    verify(&home, &provider)?;
    Ok(
        json!({"mode":"provider","provider_id":provider.id,"revision":provider.revision,"home":home}),
    )
}

pub fn activate(ctx: &mut Context, call: &Call) -> Result<Value> {
    let provider = Provider::read(ctx, call)?;
    ensure!(
        matches!(provider.protocol.as_str(), "gemini" | "native"),
        "Antigravity CLI requires a Gemini or native provider"
    );
    let mut preview = provider.summary("managed_cli", "preview");
    preview["protocol"] = json!(provider.protocol);
    preview["command"] = json!("agentdrome launch agy");
    if provider.protocol == "native" {
        let _profile = Native::for_provider(ctx, &provider)?;
        preview["account_id"] = json!(provider.account_id);
        preview["message"] = json!(
            "首次启动时请在本机登录。普通交互启动使用所选模型，系统钥匙串可能共享，桌面与 SSH Hub 保持原登录。"
        );
    } else {
        preview["message"] = json!("仅配置独立 CLI，密钥在启动时注入。桌面和 SSH Hub 保持原登录。");
    }
    if call.phase == Phase::Preview {
        return Ok(preview);
    }
    ensure!(
        call.preview.as_ref() == Some(&preview),
        "provider changed, preview again"
    );
    if provider.protocol == "native" {
        provider.bind(ctx.data_dir())?;
    } else {
        set(ctx.data_dir(), &provider)?;
    }
    preview["status"] = json!("verified");
    Ok(preview)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn private_profile_is_revision_scoped_and_preserves_existing_settings() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = Provider {
            id: "../../path".into(),
            app: "agy".into(),
            account_id: "fake".into(),
            name: "fake".into(),
            protocol: "gemini".into(),
            base_url: "https://example.invalid".into(),
            model: "Sample".into(),
            revision: 3,
        };
        set(root.path(), &provider).unwrap();
        let first = key_home(root.path(), &provider);
        let settings = first.join(".gemini/antigravity-cli/settings.json");
        assert!(settings.starts_with(root.path()));
        let saved: Value = serde_json::from_slice(&read_owned(&settings, 1024).unwrap()).unwrap();
        assert_eq!(saved, json!({"modelProvider":"gemini","model":"Sample"}));
        fs::write(
            &settings,
            br#"{"modelProvider":"gemini","model":"Changed"}"#,
        )
        .unwrap();
        assert!(set(root.path(), &provider).is_err());
        provider.revision += 1;
        set(root.path(), &provider).unwrap();
        let second = key_home(root.path(), &provider);
        assert_ne!(first, second);
        assert!(fs::read_to_string(settings).unwrap().contains("Changed"));
        assert!(
            !fs::read_to_string(root.path().join("active.json"))
                .unwrap()
                .contains("example.invalid")
        );
    }
}
