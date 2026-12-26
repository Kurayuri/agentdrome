//! The dispatcher and the separately installable balance adapter share one
//! description of the permitted billing endpoints. Neither accepts a script,
//! method, arbitrary URL or credential from the public query.
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BalanceRequest {
    pub provider_id: String,
    pub provider_revision: u64,
    pub account_id: String,
    pub account_revision: u64,
    pub balance_method: String,
}

pub fn billing_url(method: &str, base: &str) -> Result<Url> {
    let endpoint = match method {
        "credit_grants" => "dashboard/billing/credit_grants",
        "deepseek" => "user/balance",
        _ => bail!("unsupported balance method"),
    };
    let mut url = Url::parse(base)?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
    ensure!(
        url.has_host()
            && (url.scheme() == "https" || (local && url.scheme() == "http"))
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && !url.path().contains('%')
            && !url.path().contains("//"),
        "invalid balance endpoint"
    );
    let path = url.path().trim_end_matches('/');
    let prefix = path.strip_suffix("/v1").unwrap_or(path);
    url.set_path(&format!("{prefix}/{endpoint}"));
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_origin_and_tenant_prefix() {
        assert_eq!(
            billing_url("deepseek", "https://example.invalid/team/v1/")
                .unwrap()
                .as_str(),
            "https://example.invalid/team/user/balance"
        );
        assert_eq!(
            billing_url("credit_grants", "http://[::1]:8000/v1")
                .unwrap()
                .as_str(),
            "http://[::1]:8000/dashboard/billing/credit_grants"
        );
        for base in [
            "http://example.invalid",
            "https://user:password@example.invalid",
            "https://example.invalid/?access=private",
            "https://example.invalid/a%2fb",
            "file:///tmp/x",
        ] {
            assert!(billing_url("deepseek", base).is_err());
        }
        assert!(billing_url("custom", "https://example.invalid").is_err());
    }
}
