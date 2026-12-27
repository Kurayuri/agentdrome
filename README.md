# Agentdrome

*A home for your coding agents.*

English | [简体中文](README.zh-CN.md)

## Linux Web administration · 0.3

On Linux x86_64, follow the [console guide in Chinese](docs/v0.3/console.md).
Register a passkey on each device and approve the hub's permissions at each node. From the hub,
select an online node to manage accounts, workspaces, instances, plugins, usage and user services.
Existing pairings require an explicit grant. Review the [handoff procedure](docs/v0.3/handoff.md)
before switching a stateful service.

The Linux bundle links three Rust implementations into the host. It also loads v1 executables
and directory packages. Native services and the ledger work without Node.js. To enable Cordis
components, install Node.js 24 on the target machine. The package includes the locked Cordis
runtime. See the [Rust, TypeScript and mixed examples](docs/framework/developing-plugins.md).

## Plugin framework

Track Codex and Antigravity on Linux, Windows and macOS from a single node or a fleet of paired personal devices. Each node has its own ledger, offline prices and retry queue. The Rust host discovers independent plugins for collection, quota queries, pricing and reports. You can replace a collector and check the new results against existing history before switching.

The 0.3 release checks cover Linux x86_64. See [native builds](docs/framework/native-builds.md)
and [platform support](docs/framework/platforms.md) for earlier Windows and macOS packages.
To build from source and start a new standalone installation on Linux, run the following commands.

```bash
./scripts/framework build
./target/debug/agentdrome serve --role standalone --web-dir "$PWD/apps/web/dist"
```

Build with Rust 1.90+, a native C/C++ toolchain, CMake, Python 3.10+, Node.js 24 and npm.
Open `http://localhost:7840/` and register with the one-time code from `bootstrap.txt` in your
private state directory. Keep the code private. Use `--home` to choose
a private state directory. Otherwise Linux uses `AGENTDROME_HOME`, then
`$XDG_STATE_HOME/agentdrome` if the base path is absolute, then
`~/.local/state/agentdrome`. Run `agentdrome platform --json` to check
the selected directory before initialization. Third-party plugins run with your OS permissions.
Install only trusted executables.

To populate a new ledger, open **用量与配额**, choose each app's sync action
and confirm the preview. For scheduled collection, open **本机设置**. Local indexing and network quota queries have separate controls. Refresh only reads the ledger.

| Workflow | Guide |
| --- | --- |
| Meter Claude Code, Gemini CLI, OpenCode, Pi or Grok Build | [Optional collectors and supported formats](plugins/usage/README.md). Enabling the plugin allows scheduled scans and authorized hub queries. |
| Review a workspace change | [Project profiles](plugins/projects/README.md), [MCP](plugins/mcp/README.md), [skills and prompts](plugins/resources/README.md) |
| Read or move Codex conversations | [Local reader](plugins/reader/README.md) and [offline migration](plugins/session-migration/README.md). Protect exports and restored copies as plaintext. |
| Compare policies using synthetic input | [Offline simulation](plugins/routing/SIMULATION.md) |
| Organize the console | [Navigation preferences and plugin entries](docs/framework/navigation.md), [optional device diagram](examples/topology-view/README.md) |
| Check a node or hub | [Desktop, tray and notifications](docs/framework/desktop.md) |
| Manage per-user services and offline upgrades | [Windows user tasks](docs/framework/windows-service.md), [macOS LaunchAgent](docs/framework/macos.md) |
| Exercise short-lived consent with synthetic data | [Delegation demo](plugins/delegation/README.md). Sign in to Codex and AGY independently on each device. |
| Review a new native client | [Native adapters and isolated example](docs/framework/native-adapters.md) |
| Develop an independent plugin | [Rust and Python examples](examples/minimal/README.md) and [local catalog](docs/framework/plugins.md) |

For existing Linux installations, follow the [0.2.1 to 0.3.0 upgrade guide](docs/framework/upgrade-0.3.md).
If still on 0.1.1, start with the [0.2 migration](docs/framework/upgrade-0.2.md). See the
[local usage guide](docs/framework/quickstart.md#第一次查看本地用量) for CLI and scheduled collection.
See [staged upgrades](docs/framework/node-rollout.md) and [offline backups](docs/framework/node-recovery.md)
for Linux nodes. [Local model probes](docs/framework/probes.md) require separate approval and are off by default.

The [quick start](docs/framework/quickstart.md), [architecture](docs/framework/architecture.md),
[plugin guide](docs/framework/plugins.md), [account custody](docs/framework/custody.md)
and [verification guide](docs/framework/verification.md) are in Chinese.
See [catalog migration](plugins/importer/README.md) and
[metering](plugins/telemetry/README.md) for one-time imports.
Use `./scripts/framework test --browser` to run the full suite with Chromium installed.
`./scripts/framework source` creates a standalone source archive with tests and lockfiles in `dist/`.

## Legacy agentctl scripts

The rest of this guide covers the existing Python and shell tools. Avoid
using both managers to change the same native instance simultaneously.

Run `./agentctl` from the repository root to manage local Codex and Antigravity
instances in one place. Every command level supports `--help`, omitting a
subcommand prints help, and nothing needs to be installed on `PATH`.

```bash
./agentctl status
./agentctl status --check
./agentctl status --json
./agentctl auth
./agentctl agy hub --help
```

Linux, Python 3.11+, and GNU coreutils are recommended. Hub downloads require
`curl` and support Linux x64 and arm64. Stopping processes requires kernel
`pidfd` support. On Python 3.10, provider commands also require `tomli`.

## Antigravity

The desktop app and the persistent SSH Hub are managed separately. **After a
reboot, start the Hub on the target host before connecting from the App.**
There is no boot-time autostart or automatic restart service.

```bash
./agentctl agy hub update            # Use this for both first install and updates
./agentctl agy hub start             # Reuse a healthy instance, or launch an installed version
./agentctl agy hub status --check    # Also check sign-in state and available model count without inference requests
./agentctl agy hub reload --dry-run  # Preview target version, proxy, and processes to stop
./agentctl agy hub reload            # Stop the running instance and load the latest installed version (interrupts tasks)
./agentctl agy hub stop

./agentctl agy app start
./agentctl agy app status
./agentctl agy app stop              # Keep the SSH Hub running
./agentctl agy app stop --all        # Also stop the SSH Hub
./agentctl agy auth status           # Read-only login, dual-slot Keyring/file, and Hub drift diagnostics
```

- `hub update` always selects the latest stable release from the
  [official release feed](https://antigravity-hub-auto-updater-974169037036.us-central1.run.app/releases)
  and downloads the full binary. When not yet installed, it prints an initial
  notice and proceeds without confirmation. `--dry-run` fetches release info
  and file metadata only.
- Downloads pin the Google Cloud Storage object generation and verify file
  size, ELF architecture, and CRC32C. After verification, the binary is written
  atomically to `~/.antigravity-hub-server/bin/<version>-<arch>/language_server`
  under the install lock shared with the App. Identical binaries are left
  untouched. Updates preserve other installed versions and running processes.
- `start` exits if it finds an unhealthy or unidentified instance. Once tasks
  are idle, use `reload` to apply a new version or proxy. `hub status --json`
  distinguishes the running `version` from the local `latest` installed
  version. Logs are written to `~/.antigravity-hub-server/data/ls-<version>.log`.
- The Hub uses the official `agy-hub-ssh` workspace and discovery file and
  launches `language_server` directly. When the current user's desktop D-Bus
  session is detected, it attempts to reuse the existing sign-in state without
  copying credentials.
- The App launches `~/Application/antigravity/Antigravity-x64/antigravity`.
  Pass desktop app arguments after `--`. Both `start` and `stop` support
  `--dry-run`, and `status` supports `--json`.

## Codex

```bash
./agentctl codex app start
./agentctl codex daemon status --json
./agentctl codex daemon status --check
./agentctl codex daemon start
./agentctl codex daemon stop --dry-run
./agentctl codex daemon reload --dry-run
./agentctl codex daemon restart --dry-run
./agentctl codex auth status
./agentctl codex config check --json
./agentctl codex config align
./agentctl codex provider list
./agentctl codex provider switch "$PROVIDER_ID" --dry-run
```

- ChatGPT prefers the Codex binary bundled with the app to connect to or launch
  the local daemon. Falling back to a `codex` binary on `PATH` requires
  interactive confirmation.
- Both `daemon reload` and `daemon restart` first stop the daemon and enable
  remote control, then run `start` or `restart` respectively. Running them
  interrupts active tasks. Use `reload` or `restart` to apply a new proxy to an
  already-running daemon.
- `config check` performs a read-only comparison of the four shared TUI feature
  flags for the current directory (`--all` checks all flags). `config align`
  confirms each change and reads back runtime settings; it affects all clients
  sharing the daemon (`-y` skips prompts). Exit codes: `0` when aligned, `1`
  when differences remain, `2` when missing or the check fails.
- `provider switch` accepts a `cc-switch` provider ID or unique name, or
  prompts interactively when omitted. Only configurations that directly use
  Responses and an API key are supported. After confirmation, the provider
  configuration and API key are written to user config via RPC and verified by
  reading back. Existing threads and the active `cc-switch` selection are left
  unchanged.

## Auth Diagnostics

`./agentctl auth`, `./agentctl agy auth status`, and `./agentctl codex auth status`
perform strictly read-only authentication checks (`--json` supported). They never
print tokens or API keys, never unlock a locked keyring, never refresh tokens, and
never send inference requests. Default `./agentctl status` stays lightweight and
only runs auth checks when `--check` is passed.

- **AGY**: inspects ADC config, `~/.gemini/antigravity-unified-session`, both
  `unified` and `legacy` slots across GNOME Keyring and file fallback paths
  (`~/.gemini/jetski-standalone-oauth-token*`), shell vs desktop D-Bus policy,
  and the running Hub's `/proc/<pid>/environ` and `GetAuthStatus` state to flag
  slot mismatches, SSH Keyring bypass, or stale Hub sessions. Dual-slot Keyring
  metadata uses Python `secretstorage` when available and falls back to
  `agy login --status` otherwise.
- **Codex**: queries the running daemon's read-only `account/read`
  (`refreshToken=false`) RPC and compares it with non-secret metadata from
  `~/.codex/auth.json` and `~/.codex/config.toml` (`model_provider`), flagging
  daemon-vs-file drift without falsely failing custom API-key providers.

## Proxy

AGY (`app start`, `hub start`/`reload`/`update`) and Codex (`app start`,
`daemon start`/`reload`/`restart`) prefer `--proxy URL`, fall back to
non-empty `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` (and their lowercase
variants), and finally `PROXY_URL`. Pass `--no-proxy` (mutually exclusive with
`--proxy`) to disable proxy settings for the command, ignoring inherited
environment proxies and `PROXY_URL`. Separately configured HTTP and HTTPS
proxies are each preserved. If no proxy is configured without `--no-proxy`, a
warning is printed to stderr and execution continues. Only child process
environments are modified; `NO_PROXY` is preserved with loopback addresses
appended when a proxy is enabled. Proxy credentials are redacted from output.

```bash
./agentctl agy hub update --proxy http://127.0.0.1:7890 --dry-run
./agentctl agy hub reload --proxy socks5://127.0.0.1:7890 --dry-run
./agentctl codex daemon reload --proxy http://127.0.0.1:7890 --dry-run
./agentctl agy hub reload --no-proxy --dry-run
```

The Antigravity desktop app also sets `SHELL=/bin/sh` and Electron's
`--proxy-server` (which does not support proxy URLs with embedded credentials).
Both desktop apps (`agy app start` and `codex app start`) pass Electron's
`--no-proxy-server` when `--no-proxy` is specified.

## Migrating from Legacy Commands

| Removed standalone entry point | Equivalent `./agentctl` subcommand |
| --- | --- |
| `start-agy-app.sh` | `agy app start` |
| `stop-agy-app.sh` | `agy app stop --all` (`agy app stop` for the desktop app only) |
| `stop-agy-app.sh --hub-only` | `agy hub stop` |
| `reload-agy-hub.sh` | `agy hub reload` |
| `chatgpt-local-daemon.sh` | `codex app start` |
| `reload-local-daemon.sh` | `codex daemon reload` |
| `restart-local-daemon.sh` | `codex daemon restart` |
| `check-local-daemon-config.sh` and its `--align` flag | `codex config check` or `codex config align` |
| `switch-local-daemon-provider.sh` and `scripts/codex_provider_switch.py` | `codex provider list` or `codex provider switch` |

Disable the legacy `antissh.service` first so two managers do not try to launch
the Hub at the same time. The new commands do not depend on `antissh`,
`graftcp`, or systemd services. The subscription kicker, session manager,
socket CLI, and rollout formatter remain standalone tools.
