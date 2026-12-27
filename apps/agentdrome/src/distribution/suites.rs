//! Only this distribution knows which products and workflows belong together.
//! A recommendation never overrides an operator's selected implementation.
use agentdrome_core::{Member as M, Suite};
const VERSION: &str = env!("CARGO_PKG_VERSION");

pub(super) const SUITES: &[Suite] = &[
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    Suite {
        id: "codex",
        name: "Codex",
        version: VERSION,
        views: &["fleet", "accounts", "usage"],
        members: &[
            M::required("accounts", "account.list", ""),
            M::required("providers", "provider.list", ""),
            M::required("codex", "runtime.status", "codex"),
            M::required("usage", "usage.collect", "codex"),
            M::required("quota", "quota.targets", "codex"),
            M::optional("account-manual", "account.suggest", "codex"),
            M::required("sync", "telemetry.sync", "codex"),
            M::required("telemetry", "telemetry.summary", ""),
            M::required("litellm", "pricing.list", ""),
            M::optional("models", "model.list", ""),
            #[cfg(target_os = "linux")]
            M::optional("mcp", "mcp.list", "codex"),
            #[cfg(target_os = "linux")]
            M::optional("resources", "resources.list", "codex"),
            #[cfg(target_os = "linux")]
            M::optional("projects", "projects.list", "codex"),
            M::optional("balance", "quota.balance", "codex"),
            M::optional("simulation", "simulation.compare", "codex"),
            M::optional("usage-rescan", "usage.collect", "codex"),
            M::optional("kicker", "kicker.check", "codex"),
            M::optional("lmfpd", "lmfpd.inspect", "codex"),
            #[cfg(target_os = "linux")]
            M::optional("reader", "sessions.search", "codex"),
            #[cfg(target_os = "linux")]
            M::optional("session-migration", "session_migration.list", "codex"),
        ],
    },
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    Suite {
        id: "agy",
        name: "Antigravity",
        version: VERSION,
        views: &["fleet", "accounts", "usage"],
        members: &[
            M::required("accounts", "account.list", ""),
            M::required("providers", "provider.list", ""),
            M::required("antigravity", "runtime.status", "agy"),
            M::required("usage", "usage.collect", "agy"),
            M::required("quota", "quota.targets", "agy"),
            M::optional("account-manual", "account.suggest", "agy"),
            M::required("sync", "telemetry.sync", "agy"),
            M::required("telemetry", "telemetry.summary", ""),
            M::required("litellm", "pricing.list", ""),
            M::optional("models", "model.list", ""),
            #[cfg(target_os = "linux")]
            M::optional("mcp", "mcp.list", "agy"),
            #[cfg(target_os = "linux")]
            M::optional("resources", "resources.list", "agy"),
            #[cfg(target_os = "linux")]
            M::optional("projects", "projects.list", "agy"),
            M::optional("balance", "quota.balance", "agy"),
            M::optional("simulation", "simulation.compare", "agy"),
        ],
    },
    Suite {
        id: "telemetry",
        name: "Telemetry",
        version: VERSION,
        views: &["usage", "analysis"],
        members: &[
            M::required("telemetry", "telemetry.summary", ""),
            M::required("litellm", "pricing.list", ""),
            M::required("analysis", "analysis.usage", ""),
            M::optional("display", "display.resolve", ""),
            M::optional("pricing", "pricing.list", ""),
            M::optional("importer", "migration.accounts", ""),
            M::optional("gateway", "gateway.forward", "codex"),
            M::optional("sync", "telemetry.sync", "codex"),
            M::optional("sync", "telemetry.sync", "agy"),
        ],
    },
];
