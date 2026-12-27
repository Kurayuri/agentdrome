//! A thin client. All plug-in actions take the same JSON input as the GUI.
#[cfg(target_os = "linux")]
pub(crate) mod catalog;
mod display;
mod ledger;
mod local;
#[cfg(target_os = "linux")]
pub(crate) mod packages;
mod pair;
mod platform;
mod proxy;
mod quota;
#[cfg(target_os = "linux")]
pub(crate) mod recovery;
#[cfg(target_os = "linux")]
pub(crate) mod rollout;
#[cfg(target_os = "linux")]
pub(crate) mod service;
#[cfg(target_os = "linux")]
pub(crate) fn guard_user_unit(
    unit: &service::Unit,
    home: &std::path::Path,
    verb: &str,
) -> Result<std::fs::File> {
    rollout::service_guard(unit, home, verb)
}
mod suite;

use crate::{
    client::{Client, is_running},
    host::{App, Startup},
    http::{self, Endpoint},
    native,
};
use agentdrome_contracts::{Invoke, Role};
use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use pair::PairCommand;
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, IsTerminal, Read, Write},
    net::SocketAddr,
    path::PathBuf,
};

#[derive(Parser)]
#[command(
    name = "agentdrome",
    version,
    about = "Plugin host and console for your coding agents",
    after_help = (!agentdrome_platform::state::SUPPORT.private_state).then_some(
        "Only local platform diagnostics, help and version are available on this build. Node operations require a supported private storage backend."
    )
)]
pub struct Cli {
    /// Private state directory, separate from native agent data
    #[arg(long, global = true, env = "AGENTDROME_HOME")]
    home: Option<PathBuf>,
    /// Target a paired node for status, capabilities, audit, quota, plugin list, invoke or confirm
    #[arg(long, global = true, default_value = "")]
    node: String,
    /// Print compact machine-readable JSON
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum)]
enum Mode {
    Standalone,
    Node,
    Hub,
}
impl From<Mode> for Role {
    fn from(value: Mode) -> Self {
        match value {
            Mode::Standalone => Role::Standalone,
            Mode::Hub => Role::Hub,
            Mode::Node => Role::Node,
        }
    }
}
#[derive(Subcommand)]
enum Command {
    /// Show local state placement and compiled backends without opening a node
    Platform {
        /// Inspect the selected absolute directory's metadata without opening a node
        #[arg(long)]
        inspect_state: bool,
    },
    /// Initialize a private home and an identity. Omit for standalone use
    Init {
        #[arg(long, value_enum)]
        role: Mode,
        #[arg(long)]
        name: Option<String>,
    },
    /// Serve the loopback Web UI and optional node connections
    Serve {
        #[arg(long, value_enum)]
        role: Option<Mode>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value_t = 7840)]
        port: u16,
        /// Hub-only address for mutually authenticated WebSockets
        #[arg(long)]
        peer_listen: Option<SocketAddr>,
        #[arg(long)]
        web_dir: Option<PathBuf>,
        /// Run under an independent per-user manager with a recovery console
        #[cfg(target_os = "linux")]
        #[arg(long)]
        supervise: bool,
        #[cfg(target_os = "linux")]
        #[arg(long, hide = true, requires = "supervise")]
        under_systemd: bool,
        #[cfg(target_os = "linux")]
        #[arg(long, hide = true, conflicts_with = "supervise")]
        management_channel: Option<uuid::Uuid>,
    },
    /// Print a private, session-specific console URL
    Ui,
    /// Configure scheduled indexing and quota refresh on this host
    Collection {
        #[command(subcommand)]
        command: local::Collection,
    },
    /// Manage a device-only, opt-in model proxy. Never changes default launch settings
    Proxy {
        #[command(subcommand)]
        command: proxy::Proxy,
    },
    /// Maintain this host's ledger, back up or recover missing entries
    Ledger {
        #[command(subcommand)]
        command: ledger::Ledger,
    },
    /// Back up, verify or restore a stopped local Linux node
    #[cfg(target_os = "linux")]
    Recovery {
        #[command(subcommand)]
        command: recovery::Recovery,
    },
    /// List or revoke browser sessions remembered on this host
    Session {
        #[command(subcommand)]
        command: local::Session,
    },
    /// Stage a verified, offline update of one local Linux user service
    #[cfg(target_os = "linux")]
    Rollout {
        #[command(subcommand)]
        command: rollout::Rollout,
    },
    /// Manage the Linux user service for this home. Changes require --apply
    #[cfg(target_os = "linux")]
    Service {
        #[command(subcommand)]
        command: service::Service,
    },
    /// List node identities and availability
    Nodes,
    /// Read runtime and login status across paired nodes. Offline history is labeled
    Fleet,
    /// Discover quota targets, inspect history or explicitly refresh a binding
    Quota {
        #[command(subcommand)]
        command: quota::Quota,
    },
    /// Issue or revoke temporary browser access to local conversations
    Reader {
        #[command(subcommand)]
        command: crate::library::Command,
    },
    /// Preview or explicitly resume one restored Codex conversation in this terminal
    #[cfg(target_os = "linux")]
    SessionResume(native::resume::Selection),
    /// Evaluate local evidence or explicitly authorize bounded Codex probes
    #[cfg(target_os = "linux")]
    Probes {
        #[command(subcommand)]
        command: crate::probes::Command,
    },
    /// Inspect and configure this distribution's trusted plugin suites
    Suite {
        #[command(subcommand)]
        command: suite::SuiteCommand,
    },
    /// Discover plugin capabilities and input schemas
    Capabilities,
    /// Inspect running agents without model requests or quota refresh
    Status {
        #[arg(long)]
        app: Option<String>,
    },
    /// Inspect the last 150 operations, without their inputs
    Audit,
    /// Invoke a capability. Writes default to preview. Pass '-' to read JSON from stdin
    Invoke {
        capability: String,
        #[arg(long, default_value = "")]
        app: String,
        #[arg(long, default_value = "default")]
        instance: String,
        #[arg(long, default_value = "{}")]
        input: String,
        #[arg(long)]
        apply: bool,
    },
    /// Confirm a pending preview on a running host
    Confirm { operation_id: String },
    /// Install and bind trusted implementations
    Plugin {
        #[command(subcommand)]
        command: PluginCommand,
    },
    /// Pair offline by exchanging only public certificates
    Pair {
        #[command(subcommand)]
        command: PairCommand,
    },
    /// Run the selected managed CLI profile in this terminal
    Launch {
        app: String,
        /// Use this app's approved local proxy in a dedicated profile
        #[arg(long, conflicts_with_all=["account","instance"])]
        proxy: bool,
        /// Scope the proxy lease to the named local caller
        #[arg(long, requires = "proxy")]
        caller: Option<String>,
        #[arg(long)]
        account: Option<String>,
        /// Launch a saved local CLI instance, with its own project and arguments
        #[arg(long, conflicts_with_all = ["account", "args"])]
        instance: Option<uuid::Uuid>,
        #[arg(last = true)]
        args: Vec<OsString>,
    },
    /// Codex's command-backed authentication helper
    #[command(hide = true)]
    Credential {
        #[arg(long)]
        app: String,
        #[arg(long)]
        provider: String,
        #[arg(long)]
        revision: u64,
    },
}
#[derive(Subcommand)]
enum PluginCommand {
    List,
    /// Review and manage local directory packages as one release
    #[cfg(target_os = "linux")]
    Package {
        #[command(subcommand)]
        command: packages::Package,
    },
    /// List a local index or review a digest-pinned installation
    #[cfg(target_os = "linux")]
    Catalog {
        #[command(subcommand)]
        command: catalog::Catalog,
    },
    /// Check local Node.js 24 and the bundled Cordis files without loading a plugin
    #[cfg(target_os = "linux")]
    Runtime,
    /// Diagnose local implementations, conflicts, dependencies and pinned files
    Doctor,
    /// Retry a paused Cordis component on the running local service
    #[cfg(target_os = "linux")]
    Retry {
        id: String,
        /// Attempt one recovery. Without this flag, only show the current suspension.
        #[arg(long)]
        apply: bool,
    },
    /// Explain the local binding, candidates, required providers, consumers and failures
    Resolve {
        capability: String,
        #[arg(long, default_value = "")]
        app: String,
        #[arg(long, default_value = "default")]
        instance: String,
        /// Requested capability contract version
        #[arg(long, default_value_t = 1)]
        version: u16,
    },
    /// Run a trusted program's manifest probe without registering it
    Inspect {
        path: PathBuf,
        #[arg(long)]
        trust: bool,
    },
    /// Update an ungrouped read-only plugin with the same API and permissions
    Upgrade {
        id: String,
        path: PathBuf,
        #[arg(long)]
        trust: bool,
        #[arg(long)]
        apply: bool,
    },
    /// Return to the previously verified read-only program
    Rollback {
        id: String,
        #[arg(long)]
        apply: bool,
    },
    /// Trust and install an executable. Initial state is disabled
    Install {
        path: PathBuf,
        #[arg(long)]
        trust: bool,
        /// Grant a declared private or mutating dependency (repeatable)
        #[arg(long)]
        allow: Vec<String>,
    },
    Enable {
        id: String,
        #[arg(long)]
        apply: bool,
    },
    Disable {
        id: String,
        #[arg(long)]
        apply: bool,
    },
    Bind(BindingArgs),
    /// Remove an exact binding, including its application and instance scopes
    Unbind(BindingArgs),
    /// Unregister a disabled external plugin, retaining local files and data
    Uninstall {
        id: String,
        #[arg(long)]
        apply: bool,
    },
    /// Replace grants of a trusted external plugin. Omit --allow to revoke all
    Authorize {
        id: String,
        #[arg(long)]
        allow: Vec<String>,
        #[arg(long)]
        apply: bool,
    },
    /// Migrate one data store, verify all rows and switch its capabilities together
    Replace {
        #[arg(long,default_value="telemetry",value_parser=["telemetry","pricing","providers","sync","managed","accounts"])]
        group: String,
        /// Acknowledge that every API account will need a new local key after this transfer
        #[arg(long)]
        reauthorize: bool,
        /// Select one application's entire managed profile group
        #[arg(long, value_parser=["codex","agy"], required_if_eq("group","managed"))]
        app: Option<String>,
        /// Require that this operation still matches the reviewed plan_sha256
        #[arg(long)]
        expect: Option<String>,
        from: String,
        to: String,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        overwrite: bool,
    },
}

#[derive(clap::Args)]
struct BindingArgs {
    capability: String,
    plugin: String,
    #[arg(long, default_value = "")]
    app: String,
    #[arg(long, default_value = "")]
    instance: String,
    #[arg(long)]
    apply: bool,
}
impl BindingArgs {
    fn action(self, cap: &'static str) -> (&'static str, Value, bool) {
        (
            cap,
            json!({"capability":self.capability,"plugin":self.plugin,"app":self.app,
            "instance":self.instance}),
            self.apply,
        )
    }
}

fn input(text: &str) -> Result<Value> {
    let s = if text == "-" {
        let mut value = String::new();
        io::stdin()
            .take(4 * 1024 * 1024 + 1)
            .read_to_string(&mut value)?;
        ensure!(value.len() <= 4 * 1024 * 1024, "input too large");
        value
    } else {
        text.to_owned()
    };
    let value: Value = serde_json::from_str(&s).context("expected JSON input")?;
    ensure!(
        text == "-" || value.get("api_key").is_none(),
        "pass secrets on stdin with --input -"
    );
    Ok(value)
}

fn plugin_action(command: PluginCommand) -> Result<(Invoke, bool)> {
    let (cap, input, apply) = match command {
        PluginCommand::Upgrade {
            id,
            path,
            trust,
            apply,
        } => {
            ensure!(trust, "pass --trust only for an executable you trust");
            (
                "plugin.upgrade",
                json!({"id":id,"path":path.canonicalize()?,"trust":true}),
                apply,
            )
        }
        PluginCommand::Rollback { id, apply } => ("plugin.rollback", json!({"id":id}), apply),
        PluginCommand::Enable { id, apply } => ("plugin.enable", json!({"id":id}), apply),
        PluginCommand::Disable { id, apply } => ("plugin.disable", json!({"id":id}), apply),
        PluginCommand::Bind(args) => args.action("plugin.bind"),
        PluginCommand::Unbind(args) => args.action("plugin.unbind"),
        PluginCommand::Uninstall { id, apply } => ("plugin.uninstall", json!({"id":id}), apply),
        PluginCommand::Authorize { id, allow, apply } => {
            ("plugin.authorize", json!({"id":id,"allow":allow}), apply)
        }
        _ => anyhow::bail!("not a plugin action"),
    };
    Ok((Invoke::new(cap, input), apply))
}

impl Cli {
    pub async fn run(self) -> Result<()> {
        // Reject accidental local changes before opening or initializing the
        // data directory. A target passed to a local command must never be ignored.
        ensure!(
            self.node.is_empty() || self.command.targetable(),
            "This command is local only. Run it on the intended host without --node."
        );
        if let Command::Platform { inspect_state } = self.command {
            return platform::show(self.home.as_deref(), self.json, inspect_state);
        }
        agentdrome_platform::state::require_host()?;
        let dir = agentdrome_platform::state::resolve(self.home.as_deref())?.path;
        // Validate the chosen home before trying a running endpoint, opening
        // SQLite, discovering plugins or initializing a local identity.
        #[cfg(windows)]
        let _private_home = agentdrome_platform::windows_state::prepare(&dir)?;
        #[cfg(target_os = "macos")]
        agentdrome_platform::macos::ensure_private_dir(&dir)?;
        #[cfg(target_os = "linux")]
        if !matches!(
            &self.command,
            Command::Recovery { .. }
                | Command::Rollout { .. }
                | Command::Service { .. }
                | Command::Plugin {
                    command: PluginCommand::Runtime
                }
                | Command::Plugin {
                    command: PluginCommand::Catalog {
                        command: catalog::Catalog::List { .. }
                    }
                }
        ) {
            rollout::guard_cli(&dir, matches!(&self.command, Command::Serve { .. }))?;
        }
        let view = display::renderer(&self.command);
        let quota_lookup = matches!(
            &self.command,
            Command::Quota {
                command: quota::Quota::Query { .. } | quota::Quota::Refresh { .. }
            }
        );
        let node = &self.node;
        let value = match self.command {
            #[cfg(target_os = "linux")]
            Command::Plugin {
                command: PluginCommand::Runtime,
            } => {
                use agentdrome_core::CordisSupervisor;
                let node = CordisSupervisor::for_home(&dir)?.probe().await?;
                json!({"node":node,"cordis":CordisSupervisor::VERSION})
            }
            #[cfg(target_os = "linux")]
            Command::Plugin {
                command: PluginCommand::Catalog { command },
            } => command.run(&dir).await?,
            #[cfg(target_os = "linux")]
            Command::Recovery { command } => command.run(&dir)?,
            #[cfg(target_os = "linux")]
            Command::Service { command } => command.run(&dir)?,
            #[cfg(target_os = "linux")]
            Command::Rollout { command } => command.run(&dir).await?,
            Command::Serve {
                role,
                name,
                port,
                web_dir,
                peer_listen,
                #[cfg(target_os = "linux")]
                supervise,
                #[cfg(target_os = "linux")]
                under_systemd,
                #[cfg(target_os = "linux")]
                management_channel,
            } => {
                #[cfg(target_os = "linux")]
                if supervise {
                    return crate::supervisor::Deployment {
                        home: dir,
                        port,
                        peers: peer_listen,
                        web: web_dir,
                        background: under_systemd,
                    }
                    .run(role.map(Into::into), name)
                    .await;
                } else if let Some(channel) = management_channel {
                    crate::supervisor::attach(channel).await?;
                }
                let app = App::open(&dir, role.map(Into::into), name.as_deref()).await?;
                return http::serve(app, port, peer_listen, web_dir).await;
            }
            Command::Ui => {
                agentdrome_core::private_dir(&dir)?;
                ensure!(
                    is_running(&dir)?,
                    "start the host with agentdrome serve first"
                );
                println!("{}", Endpoint::read(&dir)?.url());
                return Ok(());
            }
            Command::Init { role, name } => json!(
                App::open(&dir, Some(role.into()), name.as_deref())
                    .await?
                    .core
                    .node
            ),
            Command::Pair { command } => command.run(&dir).await?,
            cmd => {
                let startup = match &cmd {
                    #[cfg(target_os = "linux")]
                    Command::Plugin {
                        command: PluginCommand::Package { .. } | PluginCommand::Retry { .. },
                    } => Startup::Inventory,
                    Command::Plugin {
                        command:
                            PluginCommand::List | PluginCommand::Doctor | PluginCommand::Resolve { .. },
                    }
                    | Command::Capabilities
                    | Command::Nodes
                    | Command::Audit => Startup::Inventory,
                    _ => Startup::Standard,
                };
                let client = Client::open(&dir, startup).await?;
                match cmd {
                    Command::Collection { command } => command.run(&client).await?,
                    Command::Proxy { command } => command.run(&client, &dir).await?,
                    Command::Ledger { command } => command.run(&client).await?,
                    Command::Session { command } => command.run(&client).await?,
                    Command::Nodes => client.rpc("snapshot", json!({})).await?["nodes"].take(),
                    Command::Fleet => client.rpc("fleet", json!({})).await?,
                    #[cfg(target_os = "linux")]
                    Command::SessionResume(selection) => {
                        let Some(preview) = selection.run(client, &dir).await? else {
                            return Ok(());
                        };
                        preview
                    }
                    Command::Quota { command } => command.run(&client, node).await?,
                    Command::Reader { command } => {
                        ensure!(
                            matches!(client, Client::Running(_)),
                            "Start the local service first"
                        );
                        client.rpc("reader", json!(command)).await?
                    }
                    #[cfg(target_os = "linux")]
                    Command::Probes { command } => client.rpc("probes", json!(command)).await?,
                    Command::Suite { command } => command.run(&client).await?,
                    Command::Capabilities => client.rpc("snapshot", json!({"node":node})).await?,
                    Command::Status { app } => client.status(node, app).await?,
                    Command::Audit => client.rpc("audit", json!({"node":node})).await?,
                    Command::Confirm { operation_id } => {
                        client
                            .rpc("confirm", json!({"node":node,"operation_id":operation_id}))
                            .await?
                    }
                    Command::Invoke {
                        capability,
                        app,
                        instance,
                        input: text,
                        apply,
                    } => {
                        let mut req = Invoke::new(capability, input(&text)?).app(app);
                        req.instance = instance;
                        client.action(req, node, apply).await?
                    }
                    Command::Plugin { command } => match command {
                        #[cfg(target_os = "linux")]
                        PluginCommand::Package { command } => command.run(&client).await?,
                        PluginCommand::List => {
                            let mut snapshot = client.rpc("snapshot", json!({"node":node})).await?;
                            let mut plugins = snapshot["plugins"].take();
                            if let Some(generation) = snapshot["registry_generation"].as_u64() {
                                for plugin in plugins.as_array_mut().into_iter().flatten().filter(|p| p.is_object()) {
                                    plugin["registry_generation"] = json!(generation);
                                }
                            }
                            plugins
                        }
                        PluginCommand::Doctor => client.rpc("doctor", json!({})).await?,
                        #[cfg(target_os = "linux")]
                        PluginCommand::Retry {id, apply} => client.rpc("retry", json!({"id":id,"apply":apply})).await?,
                        PluginCommand::Resolve { capability, app, instance, version } => {
                            client.rpc("resolve", json!({
                                "capability":capability, "app":app, "instance":instance, "version":version
                            })).await?
                        }
                        PluginCommand::Inspect { path, trust } => {
                            ensure!(trust, "pass --trust only for an executable you trust");
                            client
                                .rpc("inspect", json!({"path":path.canonicalize()?}))
                                .await?
                        }
                        PluginCommand::Install { path, trust, allow } => {
                            ensure!(trust, "pass --trust only for an executable you trust");
                            client
                                .rpc(
                                    "install",
                                    json!({"path":path.canonicalize()?,"allow":allow}),
                                )
                                .await?
                        }
                        PluginCommand::Replace {
                            group,
                            reauthorize,
                            app,
                            expect,
                            from,
                            to,
                            apply,
                            overwrite,
                        } => {
                            ensure!(
                                group == "managed" || app.is_none(),
                                "--app 只适用于 --group managed"
                            );
                            client.rpc(
                                "replace",
                                json!({"from":from,"to":to,"group":group,"app":app,"reauthorize":reauthorize,"expect":expect,"apply":apply,"overwrite":overwrite}),
                            ).await?
                        }
                        other => {
                            let (req, apply) = plugin_action(other)?;
                            client.action(req, node, apply).await?
                        }
                    },
                    Command::Credential {
                        app,
                        provider,
                        revision,
                    } => {
                        return native::credential(&client, &app, &provider, revision).await;
                    }
                    Command::Launch {
                        app,
                        account,
                        instance,
                        proxy,
                        caller,
                        args,
                    } => {
                        if proxy {
                            return native::proxy::run(&client, &dir, &app, caller, None, args)
                                .await;
                        }
                        return native::launch(client, &dir, &app, account, instance, args).await;
                    }
                    _ => unreachable!(),
                }
            }
        };
        let mut output = io::stdout().lock();
        if self.json {
            writeln!(output, "{}", serde_json::to_string(&value)?)?;
        } else if output.is_terminal()
            && let Some(render) = view
        {
            write!(output, "{}", render(&value))?;
        } else {
            writeln!(output, "{}", serde_json::to_string_pretty(&value)?)?;
        }
        ensure!(
            !(value["status"] == "ok"
                && ((quota_lookup && quota::incomplete(&value["result"]))
                    || matches!(
                        value["result"]["status"].as_str(),
                        Some("failed" | "partial")
                    ))),
            "The operation did not complete fully. Inspect its result before retrying."
        );
        Ok(())
    }
}

impl Command {
    fn targetable(&self) -> bool {
        matches!(
            self,
            Self::Capabilities
                | Self::Status { .. }
                | Self::Quota { .. }
                | Self::Audit
                | Self::Invoke { .. }
                | Self::Confirm { .. }
                | Self::Plugin {
                    command: PluginCommand::List
                }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_tree_has_no_duplicate_options_or_argument_groups() {
        <Cli as clap::CommandFactory>::command().debug_assert();
    }

    #[test]
    fn only_forwarded_commands_can_take_a_node_target() {
        for (args, expected) in [
            ("platform", false),
            ("platform --inspect-state", false),
            ("init --role hub", false),
            ("pair remove device", false),
            ("serve", false),
            ("plugin enable demo --apply", false),
            ("plugin list", true),
            ("plugin resolve demo.read", false),
            ("invoke demo.read", true),
            ("status", true),
            ("fleet", false),
            ("quota targets --app codex", true),
            (
                "quota status --source home --app codex --account-ref account",
                true,
            ),
            ("collection status", false),
            ("ledger backups", false),
            ("ledger recover example --apply", false),
            ("session list", false),
            ("confirm operation", true),
        ] {
            let cli = Cli::try_parse_from(
                ["agentdrome", "--node", "device"]
                    .into_iter()
                    .chain(args.split_whitespace()),
            )
            .unwrap();
            assert_eq!(cli.command.targetable(), expected, "{args}");
        }
    }
}
