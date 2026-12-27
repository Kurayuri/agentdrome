//! Only a Gemini API profile needs a settings file. Native account selections
//! use a CLI flag at launch so an existing user's settings are left untouched.
use agentdrome_agent_adapter::{
    managed, profile::Native, provider::Provider, selection, transcripts,
};
use agentdrome_platform::files::{atomic_json, ensure_private_dir, read_owned};
use agentdrome_platform::launch::provider_dir;
use agentdrome_plugin_sdk::{Call, Context, Phase};
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn is_managed_key(provider: &Provider) -> bool {
    use agentdrome_native_spec::{Api, Route, lookup};
    provider.app == "agy"
        && lookup(&provider.app).and_then(|a| a.route(&provider.protocol))
            == Some(Route::Direct(Api::GeminiEnvironment))
}

fn key_home(data: &Path, provider: &Provider) -> PathBuf {
    provider_dir(data, &provider.id, provider.revision)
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

pub fn verify_active(ctx: &Context, provider: &Provider) -> Result<()> {
    ensure!(is_managed_key(provider), "不支持此受管选择");
    verify(
        &key_home(&managed::profiles(ctx, "agy")?, provider),
        provider,
    )
}

fn set(root: &Path, data: &Path, provider: &Provider) -> Result<()> {
    ensure!(is_managed_key(provider), "expected Gemini API provider");
    let home = key_home(root, provider);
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
        let plan = Native::for_provider(ctx, &provider)?.launch_with(&provider);
        return transcripts::launch(ctx, "agy", plan, Some(&provider));
    }
    ensure!(
        is_managed_key(&provider),
        "unsupported managed CLI protocol"
    );
    let home = key_home(&managed::profiles(ctx, "agy")?, &provider);
    verify(&home, &provider)?;
    let plan = json!({"mode":"provider","provider_id":provider.id,"revision":provider.revision,"home":home});
    transcripts::launch(ctx, "agy", plan, Some(&provider))
}

pub fn activate(ctx: &mut Context, call: &Call) -> Result<Value> {
    let provider = Provider::read(ctx, call)?;
    ensure!(
        provider.protocol == "native" || is_managed_key(&provider),
        "Antigravity CLI requires a Gemini or native provider"
    );
    let mut preview = provider.summary("managed_cli", "preview");
    selection::describe(ctx, &mut preview, Some(&provider))?;
    preview["protocol"] = json!(provider.protocol);
    preview["command"] = json!("agentdrome launch agy");
    if provider.protocol == "native" {
        let _profile = Native::for_provider(ctx, &provider)?;
        preview["account_id"] = json!(provider.account_id);
        preview["message"] = json!(
            "首次启动时请在本机登录。普通交互启动使用所选模型，系统钥匙串可能共享，桌面与 SSH Hub 保持原登录。"
        );
    } else {
        let home = key_home(&managed::profiles(ctx, "agy")?, &provider);
        if home
            .join(".gemini/antigravity-cli/settings.json")
            .try_exists()?
        {
            verify(&home, &provider)?;
        }
        preview["message"] = json!("仅配置独立 CLI，密钥在启动时注入。桌面和 SSH Hub 保持原登录。");
    }
    if call.phase == Phase::Preview {
        return Ok(preview);
    }
    let backup = selection::save(ctx, call, &preview, Some(&provider), None)?;
    if provider.protocol == "native" {
        provider.bind(ctx.data_dir())?;
    } else {
        set(&managed::profiles(ctx, "agy")?, ctx.data_dir(), &provider)?;
    }
    preview["status"] = json!("verified");
    preview["backup_id"] = json!(backup);
    Ok(preview)
}

pub fn rollback(ctx: &mut Context, call: &Call) -> Result<Value> {
    let rollback = selection::Rollback::load(ctx, call)?;
    ensure!(rollback.details.is_none(), "不支持的备份格式");
    if let Some(p) = &rollback.previous {
        if p.protocol == "native" {
            Native::for_provider(ctx, p)?;
        } else {
            verify_active(ctx, p)?;
        }
    }
    rollback.finish(ctx, call, None, || Ok(()))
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
        set(root.path(), root.path(), &provider).unwrap();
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
        assert!(set(root.path(), root.path(), &provider).is_err());
        provider.revision += 1;
        set(root.path(), root.path(), &provider).unwrap();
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
