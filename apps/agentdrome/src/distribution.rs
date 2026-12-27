//! The distribution chooses a plugin set, the default grants and the
//! capability families that share state. The kernel has no product names.
mod state;
mod suites;
use agentdrome_core::Grants;
use anyhow::{Context, Result};
pub use state::replace;
#[cfg(target_os = "linux")]
pub(crate) use state::{FAMILIES, Family, account_checks, replace_checked};
use std::path::PathBuf;

const BUNDLED: &[&str] = &[
    "accounts",
    "account-manual",
    "providers",
    "presets",
    "models",
    "routing-fixed",
    "simulation",
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    "codex",
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    "antigravity",
    "pricing",
    "litellm",
    "usage",
    "quota",
    "balance",
    "callers",
    "kicker",
    "lmfpd",
    #[cfg(target_os = "linux")]
    "reader",
    #[cfg(target_os = "linux")]
    "session-migration",
    #[cfg(target_os = "linux")]
    "mcp",
    #[cfg(target_os = "linux")]
    "resources",
    #[cfg(target_os = "linux")]
    "projects",
    "telemetry",
    "analysis",
    "display",
    "sync",
    "gateway",
    "proxy",
    "importer",
];
pub const LEDGER: &[&str] = &[
    "telemetry.ingest",
    "telemetry.summary",
    "telemetry.history",
    "telemetry.quota",
    "telemetry.export",
    "telemetry.restore",
];
pub const LEDGER_OPTIONAL: &[&str] = &[
    "telemetry.import",
    "telemetry.reprice",
    "telemetry.compare",
    "telemetry.exclusions",
    "telemetry.reconcile",
    "telemetry.quota_status",
    "telemetry.sources",
    "telemetry.backup",
    "telemetry.backups",
    "telemetry.recover",
    "telemetry.maintain",
];

pub fn plugins() -> Result<Vec<(String, PathBuf)>> {
    let dir = if let Some(dir) = std::env::var_os("AGENTDROME_PLUGIN_DIR") {
        PathBuf::from(dir).canonicalize()?
    } else {
        std::env::current_exe()?
            .parent()
            .context("cannot find binary directory")?
            .to_owned()
    };
    Ok(BUNDLED
        .iter()
        .map(|id| {
            (
                id.to_string(),
                dir.join(format!("agentdrome-{id}{}", std::env::consts::EXE_SUFFIX)),
            )
        })
        .collect())
}
pub const PROVIDERS: &[&str] = &[
    "provider.list",
    "provider.get",
    "provider.save",
    "provider.remove",
    "provider.resolve",
    "provider.balance",
    "provider.export",
    "provider.import",
    "provider.copy",
    "provider.history",
    "provider.revert",
    "provider.discovery",
    "provider.references",
    "provider.offers",
    "provider.receive",
    "catalog.import",
];

pub const SYNC: &[&str] = &[
    "telemetry.sync",
    "telemetry.health",
    "telemetry.quota_refresh",
    "telemetry.ack",
    "telemetry.blocked",
    "telemetry.resume",
    "telemetry.review",
    "telemetry.retry",
    "telemetry.conflicts",
    "telemetry.pending",
    "telemetry.observe",
    "telemetry.flush",
];

pub const PRICING: &[&str] = &["pricing.list", "pricing.save", "pricing.quote"];
pub const MANAGED: &[&str] = &[
    "provider.activate",
    "provider.deactivate",
    "provider.selection",
    "provider.rollback",
    "instance.list",
    "instance.save",
    "instance.remove",
    "runtime.launch",
    "runtime.transcripts",
];

const ACCOUNTS: &[&str] = &[
    "account.list",
    "account.get",
    "account.save",
    "account.remove",
    "account.resolve",
    "account.import",
    "account.topology",
    "account.assign",
    "assignment.history",
];

#[cfg(target_os = "linux")]
const MCP: &[&str] = &[
    "mcp.list",
    "mcp.save",
    "mcp.remove",
    "mcp.check",
    "mcp.status",
    "mcp.plan",
    "mcp.sync",
    "mcp.rollback",
];

#[cfg(target_os = "linux")]
const RESOURCES: &[&str] = &[
    "resources.list",
    "resources.get",
    "resources.check",
    "resources.save",
    "resources.install",
    "resources.plan",
    "resources.set",
    "resources.rollback",
    "resources.detach",
    "resources.remove",
    "resources.recover",
];

#[cfg(target_os = "linux")]
const PROJECTS: &[&str] = &[
    "projects.list",
    "projects.save",
    "projects.remove",
    "projects.plan",
    "projects.apply",
    "projects.history",
    "projects.rollback",
    "projects.review",
    "projects.export",
    "projects.import",
];

const CALLERS: &[&str] = &[
    "caller.list",
    "caller.save",
    "caller.revoke",
    "caller.audit",
    "caller.check",
    "caller.reserve",
    "caller.finish",
];

pub fn grants(new_home: bool) -> Grants {
    let grants = state::policy(Grants::default());
    #[cfg(target_os = "linux")]
    let grants = grants
        .scoped(crate::library::MIGRATION)
        .application_group(crate::library::MIGRATION)
        .default_application_group("session-migration", crate::library::MIGRATION, "codex")
        .scoped(crate::library::OPERATIONS)
        .application_group(crate::library::OPERATIONS)
        .default_application_group("reader", crate::library::OPERATIONS, "codex")
        .own("mcp", MCP)
        .own("resources", RESOURCES)
        .own("projects", PROJECTS)
        .allow("usage", "runtime.transcripts")
        .allow("projects", "provider.selection")
        .allow("projects", "instance.list")
        .allow("projects", "mcp.list")
        .allow("projects", "mcp.plan")
        .allow("projects", "mcp.sync")
        .allow("projects", "mcp.rollback")
        .allow("projects", "resources.list")
        .allow("projects", "resources.plan")
        .allow("projects", "resources.set")
        .allow("projects", "resources.rollback");
    let grants = grants
        .suites(suites::SUITES)
        .builtin_only("callers", CALLERS)
        .serialized_service("caller.check")
        .serialized_service("caller.reserve")
        .serialized_service("caller.finish")
        .own("telemetry", &[LEDGER, LEDGER_OPTIONAL].concat())
        .protected_global_group("accounts", ACCOUNTS)
        .global_group(PROVIDERS)
        .group(MANAGED)
        .serialized_service("runtime.launch")
        .application_group(&["account.suggest"])
        .application_group(&["routing.select"])
        .application_group(&["simulation.compare"])
        .default_application_group("simulation", &["simulation.compare"], "codex")
        .default_application_group("simulation", &["simulation.compare"], "agy")
        .default_application_group("routing-fixed", &["routing.select"], "codex")
        .default_application_group("routing-fixed", &["routing.select"], "agy")
        .application_group(&["quota.targets", "quota.query"])
        .application_group(SYNC)
        .global_group(&["display.resolve"])
        .default_group("display", &["display.resolve"])
        .global_group(PRICING)
        .default_group(if new_home { "litellm" } else { "pricing" }, PRICING)
        .allow("litellm", "pricing.list")
        .inherit_for("accounts", &["AGENTDROME_VAULT_KEY_FILE"])
        .inherit(&[
            "AGENTDROME_SYNC_SECONDS",
            "AGENTDROME_SYNC_QUOTA",
            "PROXY_URL",
        ])
        .global_group(&[
            "provider.probe",
            "model.discover",
            "model.list",
            "model.alias",
        ])
        .allow("models", "provider.discovery")
        .allow("providers", "account.resolve")
        .allow("importer", "catalog.import")
        .allow("importer", "account.import")
        .allow("providers", "account.import")
        .allow("accounts", "provider.references")
        .allow("gateway", "provider.resolve")
        .allow("gateway", "proxy.resolve")
        .builtin_only("gateway", &["gateway.validate"])
        .serialized_service("gateway.validate")
        .allow("proxy", "routing.select")
        .serialized_service("proxy.dispatch")
        .serialized_service("proxy.finish")
        .serialized_service("proxy.filters")
        .serialized_service("proxy.filter")
        .builtin_only(
            "proxy",
            &[
                "proxy.configure",
                "proxy.filters",
                "proxy.filter",
                "proxy.status",
                "proxy.resolve",
                "proxy.history",
                "proxy.dispatch",
                "proxy.finish",
            ],
        )
        .application_group(&["gateway.local.responses"])
        .application_group(&["gateway.local.gemini"])
        .application_group(&["gateway.local.chat"])
        .application_group(&["gateway.local.anthropic"])
        .allow("proxy", "gateway.local.responses")
        .allow("proxy", "gateway.local.gemini")
        .allow("proxy", "gateway.local.chat")
        .allow("proxy", "gateway.local.anthropic")
        .application_group(&["usage.collect"])
        .review_binding("usage.collect", "telemetry.review")
        .allow("sync", "telemetry.compare")
        .allow("sync", "telemetry.ingest")
        .allow("sync", "quota.collect")
        .allow("quota", "quota.native")
        .allow("quota", "quota.balance")
        .allow("balance", "provider.balance")
        .allow("sync", "quota.query")
        .parallel_refresh("sync", "quota.query", 4)
        .child_timeout("sync", "usage.collect", 48)
        .child_timeout("sync", "quota.collect", 25)
        .child_timeout("sync", "pricing.quote", 10)
        .stream_callback_limit("gateway", "gateway.filter.event", 4096);
    let grants = agentdrome_native_spec::ADAPTERS
        .iter()
        .fold(grants, |grants, spec| {
            let policy = grants.target_owner("runtime.launch", spec.app, spec.owner);
            let vars = [spec.home_env, spec.override_env, spec.binary_env];
            if cfg!(any(windows, target_os = "macos"))
                && let Some(flag) = spec.background_quota_env
            {
                // A local preview is still available when collection is off.
                // Profile discovery is independent of permission to run the CLI.
                let policy = policy
                    .inherit_for(spec.owner, &vars)
                    .inherit_for(spec.owner, &[flag])
                    .inherit_for("usage", &vars[..2])
                    .inherit_for("usage-rescan", &vars[..2]);
                if std::env::var(flag).as_deref() == Ok("1")
                    && std::env::var_os(spec.binary_env)
                        .is_some_and(|p| PathBuf::from(p).is_absolute())
                {
                    return policy;
                }
                return policy.interactive_only(spec.owner, "quota.collect");
            }
            if spec.share_paths {
                // Keep existing paths visible to the independent collectors and diagnostics.
                policy.inherit(&vars)
            } else {
                // A development-only adapter never changes other plugin environments.
                policy.inherit_for(spec.owner, &vars[..2])
            }
        });
    const FILTERS: &[&[&str]] = &[
        &["gateway.filter.request"],
        &["gateway.filter.privacy"],
        &["gateway.filter.event"],
    ];
    FILTERS.iter().fold(grants, |policy, family| {
        policy
            .application_group(family)
            .allow("proxy", family[0])
            .allow("gateway", family[0])
            .child_timeout("gateway", family[0], 2)
    })
}

#[cfg(test)]
mod tests {
    use super::{BUNDLED, suites::SUITES};

    #[test]
    fn distribution_only_recommends_supported_native_tools() {
        let linux = cfg!(target_os = "linux");
        for plugin in ["codex", "antigravity"] {
            let enabled = linux || cfg!(any(windows, target_os = "macos"));
            assert_eq!(BUNDLED.contains(&plugin), enabled);
            assert_eq!(
                SUITES
                    .iter()
                    .flat_map(|s| s.members)
                    .any(|m| m.plugin == plugin),
                enabled
            );
        }
        for plugin in [
            "reader",
            "session-migration",
            "projects",
            "mcp",
            "resources",
        ] {
            assert_eq!(BUNDLED.contains(&plugin), linux, "{plugin}");
            let recommended = SUITES
                .iter()
                .flat_map(|suite| suite.members)
                .any(|member| member.plugin == plugin);
            assert_eq!(recommended, linux, "{plugin}");
        }
        for plugin in [
            "extra-usage",
            "usage-claude",
            "usage-gemini",
            "usage-opencode",
            "usage-pi",
            "usage-grokbuild",
        ] {
            assert!(!BUNDLED.contains(&plugin));
            assert!(
                SUITES
                    .iter()
                    .flat_map(|s| s.members)
                    .all(|m| m.plugin != plugin)
            );
        }
    }
}
