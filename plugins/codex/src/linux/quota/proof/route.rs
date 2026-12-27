//! Accept the stock ChatGPT route only. Read the default file as well as
//! active app-server layers; neither alone covers an in-progress switch.
use super::Check;
use serde_json::Value;
use std::path::Path;

fn stock(config: &Value) -> Check<()> {
    if !config.is_object() {
        return Err("unverified");
    }
    let custom = [
        "base_url",
        "baseUrl",
        "openai_base_url",
        "openaiBaseUrl",
        "chatgpt_base_url",
        "chatgptBaseUrl",
        "profile",
        "model_catalog_json",
        "modelCatalogJson",
        "experimental_bearer_token",
        "experimentalBearerToken",
    ];
    if custom.iter().any(|key| !config[key].is_null()) {
        return Err("unsupported");
    }
    for (key, expected) in [
        ("model_provider", "openai"),
        ("modelProvider", "openai"),
        ("provider", "openai"),
        ("forced_login_method", "chatgpt"),
        ("forcedLoginMethod", "chatgpt"),
        ("cli_auth_credentials_store", "file"),
        ("cliAuthCredentialsStore", "file"),
    ] {
        if !config[key].is_null() && config[key] != expected {
            return Err("unsupported");
        }
    }
    // Even an alias called 'openai' can supply a custom endpoint or auth.
    for key in ["model_providers", "modelProviders"] {
        if !config[key].is_null() && !config[key].as_object().is_some_and(|m| m.is_empty()) {
            return Err("unsupported");
        }
    }
    Ok(())
}

fn check(config: &Value) -> Check<()> {
    stock(config)?;
    if !config["profiles"].is_null() {
        for profile in config["profiles"].as_object().ok_or("unverified")?.values() {
            stock(profile)?;
        }
    }
    Ok(())
}

pub(super) fn disk(bytes: &[u8]) -> Check<()> {
    let raw = std::str::from_utf8(bytes).map_err(|_| "unverified")?;
    let config = toml::from_str::<Value>(raw).map_err(|_| "unverified")?;
    check(&config)
}

pub(super) fn daemon(reply: &Value, home: &Path, has_file: bool) -> Check<()> {
    check(&reply["config"])?;
    let layers = reply["layers"].as_array().ok_or("unverified")?;
    let mut user = false;
    for layer in layers {
        if !layer["disabledReason"].is_null() {
            continue;
        }
        let name = &layer["name"];
        let kind = name["type"].as_str().ok_or("unverified")?;
        if kind == "user" {
            if user
                || !name["profile"].is_null()
                || name["file"].as_str().map(Path::new) != Some(&home.join("config.toml"))
            {
                return Err("unverified");
            }
            user = true;
        }
        check(&layer["config"])?;
    }
    if has_file && !user {
        return Err("unverified");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_custom_provider_or_inherited_endpoint_is_accepted() {
        assert_eq!(
            disk(
                br#"model_provider="openai"
model="sample"
[features]
some_option=true"#
            ),
            Ok(())
        );
        for raw in [
            "model_provider='relay'",
            "openai_base_url='https://example.invalid'",
            "chatgpt_base_url='https://example.invalid'",
            "[model_providers.openai]\nbase_url='https://example.invalid'",
            "[profiles.office]\nmodel_provider='custom'",
            "profile='work'",
            "forced_login_method='api'",
            "cli_auth_credentials_store='keyring'",
            "model_provider='custom'\nmodel_provider='openai'",
            "broken=",
        ] {
            assert!(disk(raw.as_bytes()).is_err());
        }
    }

    #[test]
    fn local_configuration_must_match_the_daemon_home() {
        let home = Path::new("/mock");
        let mut config = json!({"config":{}, "layers":[]});
        assert_eq!(daemon(&config, home, false), Ok(()));
        assert_eq!(daemon(&config, home, true), Err("unverified"));
        let layer = json!({"name":{"type":"user","file":"/mock/config.toml"},"config":{}});
        config["layers"] = json!([layer]);
        assert_eq!(daemon(&config, home, true), Ok(()));
        assert!(daemon(&config, Path::new("/other"), false).is_err());
        config["layers"][0]["config"]["modelProvider"] = json!("untrusted");
        assert_eq!(daemon(&config, home, true), Err("unsupported"));
        config["layers"] = json!([layer, layer]);
        assert_eq!(daemon(&config, home, true), Err("unverified"));
        config["layers"] = json!([]);
        config["config"]["modelProviders"] = json!({"openai":{"baseUrl":"private"}});
        assert!(daemon(&config, home, false).is_err());
    }
}
