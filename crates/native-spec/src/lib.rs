//! The distribution's native-client contract. A plugin can request a profile
//! and a saved selection, never supply a program, environment or argv template.
//! This crate is pure data and validation, also used by non-Linux catalogs.
mod registry;
pub use registry::ADAPTERS;

/// Where managed profile state lives. UserHome also isolates the XDG roots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Dedicated,
    UserHome,
}

/// Local proof required for reporting a verified managed identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Identity {
    Workspace,
    SharedKeyring,
    MatchedAccount,
}

/// Transport adapters are fixed operations, not plugin-supplied shell fragments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Api {
    ResponsesHelper,
    GeminiEnvironment,
}
impl Api {
    pub const fn protocol(self) -> &'static str {
        match self {
            Self::ResponsesHelper => "responses",
            Self::GeminiEnvironment => "gemini",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Native,
    Direct(Api),
    ProxyOnly,
}
impl Route {
    pub const fn kind(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Direct(_) | Self::ProxyOnly => "api_key",
        }
    }

    pub fn accepts(self, custody: &str) -> bool {
        custody == "local" || (custody == "hub" && matches!(self, Self::Direct(_)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionKind {
    Model,
    NoAltScreen,
    ReadOnlySandbox,
    Sandbox,
    Effort,
}
impl OptionKind {
    pub fn flag(self) -> &'static str {
        match self {
            Self::Model => "--model",
            Self::NoAltScreen => "--no-alt-screen",
            Self::ReadOnlySandbox | Self::Sandbox => "--sandbox",
            Self::Effort => "--effort",
        }
    }
}

#[derive(Debug)]
#[non_exhaustive]
pub struct Adapter {
    pub app: &'static str,
    pub owner: &'static str,
    pub program: &'static str,
    pub binary_env: &'static str,
    /// Explicit opt-in for a desktop CLI to serve background quota refreshes.
    pub background_quota_env: Option<&'static str>,
    pub allow_path: bool,
    pub allow_remote: bool,
    pub share_paths: bool,
    pub override_env: &'static str,
    pub home_env: &'static str,
    pub profile: Profile,
    /// Optional single child directory within a managed home for transcript indexing.
    pub transcript_subdir: Option<&'static str>,
    pub identity: Identity,
    pub login_args: &'static [&'static str],
    pub options: &'static [OptionKind],
    pub remove: &'static [&'static str],
    pub direct: Option<Api>,
    pub proxy_only: &'static [&'static str],
}

impl Adapter {
    pub fn route(&self, protocol: &str) -> Option<Route> {
        match protocol {
            "native" => Some(Route::Native),
            name if self.proxy_only.contains(&name) => Some(Route::ProxyOnly),
            name => self
                .direct
                .filter(|api| api.protocol() == name)
                .map(Route::Direct),
        }
    }

    pub fn account(&self, kind: &str, custody: &str) -> bool {
        match kind {
            "native" => Route::Native.accepts(custody),
            "api_key" => {
                self.direct
                    .is_some_and(|api| Route::Direct(api).accepts(custody))
                    || (!self.proxy_only.is_empty() && Route::ProxyOnly.accepts(custody))
            }
            _ => false,
        }
    }

    pub fn option(&self, flag: &str) -> Option<OptionKind> {
        self.options
            .iter()
            .copied()
            .find(|option| option.flag() == flag)
    }
}

pub fn lookup(app: &str) -> Option<&'static Adapter> {
    ADAPTERS.iter().find(|a| a.app == app)
}

pub fn apps() -> Vec<&'static str> {
    ADAPTERS.iter().map(|a| a.app).collect()
}

/// Public form hints only. Keep executable targets, environment variables and
/// login arguments out of account and provider catalogs.
pub fn form_apps() -> Vec<serde_json::Value> {
    ADAPTERS
        .iter()
        .map(|adapter| {
            serde_json::json!({
                "app": adapter.app,
                "native": adapter.account("native", "local"),
                "direct": adapter.direct.map(Api::protocol),
                "proxy_only": adapter.proxy_only,
            })
        })
        .collect()
}

/// Preserve the established form ordering: native, direct, then proxy only.
pub fn protocols() -> Vec<&'static str> {
    let mut names = vec!["native"];
    for protocol in ADAPTERS
        .iter()
        .filter_map(|a| a.direct.map(Api::protocol))
        .chain(ADAPTERS.iter().flat_map(|a| a.proxy_only.iter().copied()))
    {
        if !names.contains(&protocol) {
            names.push(protocol);
        }
    }
    names
}

/// The credential variable and endpoint pair understood by a compatible
/// child command. Callers must still check the app and the selected route.
pub fn proxy_env(protocol: &str) -> Option<(&'static str, &'static str)> {
    match protocol {
        "responses" | "chat" => Some(("OPENAI_API_KEY", "OPENAI_BASE_URL")),
        "anthropic" => Some(("ANTHROPIC_API_KEY", "ANTHROPIC_BASE_URL")),
        "gemini" => Some(("GEMINI_API_KEY", "GOOGLE_GEMINI_BASE_URL")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn reviewed_packages_have_unambiguous_operations() {
        let mut apps = HashSet::new();
        let mut owners = HashSet::new();
        let mut keys = HashSet::new();
        for spec in ADAPTERS {
            assert!(apps.insert(spec.app) && owners.insert(spec.owner));
            for id in [spec.app, spec.owner, spec.program] {
                assert!(
                    id.starts_with(|c: char| c.is_ascii_lowercase())
                        && id.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
                );
            }
            for key in [spec.binary_env, spec.override_env, spec.home_env] {
                assert!(keys.insert(key));
                assert!(key.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'));
            }
            assert!(
                spec.binary_env.starts_with("AGENTDROME_") && spec.binary_env.ends_with("_BIN")
            );
            assert!(
                spec.override_env.starts_with("AGENTDROME_")
                    && spec.override_env.ends_with("_HOME")
            );
            assert!(spec.home_env.ends_with("_HOME"));
            assert_eq!(
                spec.profile == Profile::UserHome,
                spec.remove.contains(&spec.home_env)
            );
            if let Some(child) = spec.transcript_subdir {
                assert_eq!(
                    std::path::Path::new(child).file_name(),
                    Some(child.as_ref())
                );
                assert!(!child.contains(['/', '\\']));
            }
            for opt in spec.options {
                assert_eq!(spec.option(opt.flag()), Some(*opt));
            }
            if let Some(api) = spec.direct {
                assert_eq!(spec.route(api.protocol()), Some(Route::Direct(api)));
                assert!(proxy_env(api.protocol()).is_some());
            }
            for protocol in spec.proxy_only {
                assert_eq!(spec.route(protocol), Some(Route::ProxyOnly));
                assert!(proxy_env(protocol).is_some());
            }
            assert!(spec.account("native", "local"));
            assert!(!spec.account("native", "hub"));
        }
    }

    #[test]
    fn unregistered_apps_and_unapproved_pairings_are_rejected() {
        assert!(lookup("custom").is_none());
        assert!(lookup("codex").unwrap().route("gemini").is_none());
        assert!(lookup("agy").unwrap().route("chat").is_none());
        assert!(!Route::ProxyOnly.accepts("hub"));
        assert!(!Route::Native.accepts("remote"));
        assert!(lookup("codex").unwrap().account("api_key", "hub"));
        assert_eq!(lookup("demo-cli").is_some(), cfg!(feature = "example"));
        if let Some(sample) = lookup("demo-cli") {
            assert!(!sample.allow_path && sample.direct.is_none() && sample.proxy_only.is_empty());
            assert!(!sample.account("api_key", "local"));
            assert!(!sample.account("api_key", "hub"));
        }
    }

    #[test]
    fn form_hints_are_a_public_projection_of_enabled_routes() {
        let hints = form_apps();
        assert_eq!(hints.len(), ADAPTERS.len());
        for (hint, adapter) in hints.iter().zip(ADAPTERS) {
            assert_eq!(hint.as_object().unwrap().len(), 4);
            assert_eq!(hint["app"], adapter.app);
            assert_eq!(hint["native"], true);
            assert_eq!(
                hint["direct"],
                serde_json::json!(adapter.direct.map(Api::protocol))
            );
            assert_eq!(hint["proxy_only"], serde_json::json!(adapter.proxy_only));
            for name in protocols() {
                let visible = name == "native"
                    || hint["direct"] == name
                    || hint["proxy_only"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|p| p == name);
                assert_eq!(visible, adapter.route(name).is_some());
            }
        }
        assert_eq!(
            protocols(),
            ["native", "responses", "gemini", "chat", "anthropic"]
        );
    }
}
