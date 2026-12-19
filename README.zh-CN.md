# Agentdrome

*A home for your coding agents.*

[English](README.md) | 简体中文

在仓库根目录运行 `./agentctl`，统一管理本机的 Codex 和 Antigravity。各级命令都支持
`--help`，省略子命令会显示英文帮助，无需安装到 PATH。

```bash
./agentctl status
./agentctl status --check
./agentctl status --json
./agentctl auth
./agentctl agy hub --help
```

推荐 Linux、Python 3.11+ 和 GNU coreutils。Hub 下载需要 curl，支持 Linux x64 和
arm64。停止进程需要内核支持 pidfd。使用 Python 3.10 时，Provider 功能还需要 tomli。

## Antigravity

桌面端与持久 SSH Hub 分开管理。**重启机器后，先在目标主机启动 Hub，再从 App 连接。**
这里没有开机自启或自动重启服务。

```bash
./agentctl agy hub update            # 首次安装和后续更新都用这一条
./agentctl agy hub start             # 复用健康实例，否则从已安装版本中启动
./agentctl agy hub status --check    # 额外检查登录状态和可用模型数量，不发推理请求
./agentctl agy hub reload --dry-run  # 预览版本、代理和停止目标
./agentctl agy hub reload            # 停止旧实例并载入最新已安装版本，会中断任务
./agentctl agy hub stop

./agentctl agy app start
./agentctl agy app status
./agentctl agy app stop              # 保留 SSH Hub
./agentctl agy app stop --all        # 同时停止 SSH Hub
./agentctl agy auth status           # 只读查询登录状态、双槽位 Keyring/文件与运行态漂移
```

- `hub update` 每次都从[官方发布列表](https://antigravity-hub-auto-updater-974169037036.us-central1.run.app/releases)
  选择最新稳定版并完整下载。未安装时只在开头提示，无需确认。`--dry-run` 只查询发布信息和文件元数据。
- 下载会固定 Google Cloud Storage 的文件版本并验证大小、ELF 架构和 CRC32C。
  校验通过后，在 App 共用的安装锁下原子写入
  `~/.antigravity-hub-server/bin/<版本>-<架构>/language_server`。
  内容一致的可执行文件保留原样。更新保留其他版本和运行中的进程。
- `start` 遇到不健康或身份不明的实例会退出。确认任务空闲后，用 `reload` 应用新版本或代理。
  `hub status --json` 区分运行版本 `version` 和本机最新版本 `latest`。
  日志在 `~/.antigravity-hub-server/data/ls-<版本>.log`。
- Hub 使用官方的 `agy-hub-ssh` 工作区和发现文件，直接运行 `language_server`。
  检测到当前用户的桌面 D-Bus 时会尝试使用已有登录状态。不会复制凭据。
- App 使用 `~/Application/antigravity/Antigravity-x64/antigravity`。
  桌面端参数放在 `--` 后面。启动和停止都支持 `--dry-run`，状态支持 `--json`。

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

- ChatGPT 优先使用随应用提供的 Codex 连接或启动本机 daemon。回退到 PATH 中的 Codex 时需交互确认。
- `daemon reload` 和 `daemon restart` 都先停止 daemon 并启用远程控制，最后分别执行
  `start` 和 `restart`。实际执行会中断任务。给运行中的 daemon 更换代理需使用 `reload` 或 `restart`。
- `config check` 只读比较当前目录的四个 TUI 共享开关，`--all` 扩展到全部开关。
  `config align` 逐项确认并回读运行时设置，影响所有共享客户端，`-y` 跳过确认。
  退出码 0 表示一致，1 表示仍有差异，2 表示缺失或检查失败。
- `provider switch` 接受 cc-switch 的 Provider ID 或唯一名称，省略时交互选择。
  仅支持可直接使用 Responses 和 API Key 的配置。确认后会把提供商配置和密钥通过 RPC
  写入用户配置并回读验证。已有会话和 cc-switch 的选择保持不变。

## 登录状态诊断

`./agentctl auth`、`./agentctl agy auth status` 和 `./agentctl codex auth status`
提供严格只读的登录与认证诊断（支持 `--json`）：绝不输出明文 token 或 API Key，
不触发 Keyring 解锁弹窗，不主动刷新 token，也不发送推理请求。默认 `./agentctl status`
保持轻量，仅在传入 `--check` 时执行登录态检查。

- **AGY**：检查 ADC 配置、`~/.gemini/antigravity-unified-session` 槽位标记、GNOME Keyring
  与文件回退路径（`~/.gemini/jetski-standalone-oauth-token*`）中的 `unified`/`legacy`
  双槽位、当前终端与桌面 D-Bus 的存储策略差异，以及运行中 Hub 的 `/proc/<pid>/environ`
  与 `GetAuthStatus` 状态，自动提示双槽位错位、SSH 跳过 Keyring 或 Hub 凭据过期漂移。
  双槽位 Keyring 检查优先使用 Python `secretstorage`，缺失时自动回退到 `agy login --status`。
- **Codex**：通过运行中 daemon 的只读 `account/read`（`refreshToken=false`）RPC，
  结合 `~/.codex/auth.json` 和 `~/.codex/config.toml`（`model_provider`）的非敏感元信息，
  核对账号与 Plan 并在 daemon 与本地文件不一致时给出提示，同时正确识别自定义 API Key 供应商。

## 代理

AGY（`app start`、`hub start`/`reload`/`update`）和 Codex（`app start`、
`daemon start`/`reload`/`restart`）优先采用 `--proxy URL`，其次读取非空的
`HTTPS_PROXY`、`HTTP_PROXY`、`ALL_PROXY` 及其小写形式，最后读取 `PROXY_URL`。
传入 `--no-proxy`（与 `--proxy` 互斥）可显式禁用本次命令的代理设置，忽略继承的环境代理和
`PROXY_URL`。已分别设置的 HTTP 和 HTTPS 代理会各自保留。未指定 `--no-proxy` 且没有可用设置时会在标准错误输出警告并继续。
只修改子进程环境，启用代理时保留 `NO_PROXY` 并追加本机回环地址。输出隐藏代理凭据。

```bash
./agentctl agy hub update --proxy http://127.0.0.1:7890 --dry-run
./agentctl agy hub reload --proxy socks5://127.0.0.1:7890 --dry-run
./agentctl codex daemon reload --proxy http://127.0.0.1:7890 --dry-run
./agentctl agy hub reload --no-proxy --dry-run
```

Antigravity 桌面端还会设置 `SHELL=/bin/sh` 和 Electron 的 `--proxy-server`（后者不支持带凭据的代理地址）。
传入 `--no-proxy` 时，两个桌面端（`agy app start` 和 `codex app start`）都会向 Electron 传入 `--no-proxy-server`。

## 旧命令迁移

| 已移除的独立入口 | 对应的 `./agentctl` 子命令 |
| --- | --- |
| `start-agy-app.sh` | `agy app start` |
| `stop-agy-app.sh` | `agy app stop --all`，仅关桌面端用 `agy app stop` |
| `stop-agy-app.sh --hub-only` | `agy hub stop` |
| `reload-agy-hub.sh` | `agy hub reload` |
| `chatgpt-local-daemon.sh` | `codex app start` |
| `reload-local-daemon.sh` | `codex daemon reload` |
| `restart-local-daemon.sh` | `codex daemon restart` |
| `check-local-daemon-config.sh` 及其 `--align` | `codex config check` 或 `codex config align` |
| `switch-local-daemon-provider.sh` 和 `scripts/codex_provider_switch.py` | `codex provider list` 或 `codex provider switch` |

旧的 `antissh.service` 应先停用，避免两个管理程序同时启动 Hub。新命令不依赖
antissh、graftcp 或 systemd 服务。Kicker、会话管理、Socket CLI 和 rollout 格式化工具仍独立使用。
