# Agentdrome 0.3.0 · Linux x86_64 快速开始

只用一台机器时，选择单机角色即可在本机管理 Codex 和 Antigravity。多机用户可以直接从[第 4 节](#4-个人多机)建立中心与节点。各设备首次登记后，在中心浏览器切换目标，按委托范围操作。客户端仍需在运行它的机器上安装，官方要求的授权由用户完成。

已有节点请保留原数据目录，先看[分批升级与恢复](upgrade-0.3.md)和[新旧节点兼容矩阵](migration-rehearsal.md)。本文的初始化命令只用于新装。Windows x64 和 Apple Silicon 的 [0.2 系列原生节点](native-builds.md)沿用各自的[平台说明](platforms.md)。

## 1. 准备可执行程序

**使用 Linux 发行包。** 在自己的私有目录中放入发行归档和同名 `.sha256` 文件。先通过可信渠道核对发布摘要，逐步执行以下命令，校验失败时停止。

```bash
umask 077
bundle=agentdrome-0.3.0-x86_64-unknown-linux-gnu
sha256sum --check "$bundle.tar.gz.sha256" && tar xzf "$bundle.tar.gz"
cd "$bundle"
sha256sum --check --quiet SHA256SUMS
AD="$PWD/agentdrome"
WEB="$PWD/web"
```

保留完整目录，包括默认和可选程序、`agentdrome-builtins.json`、`web/`、`runtime/cordis/`。`routing-fixed`、`kicker`、`lmfpd` 已链接到宿主，发行目录中没有对应的三个独立程序。无需从旧包补拷。它们仍可按插件 ID 单独启停。

**从源码构建。** 在源码根目录准备 Rust 1.90+、C/C++ 工具链、CMake、Python 3.10+、Node.js 24 和 npm，再执行下列命令。构建脚本把本次默认插件的清单和摘要编入宿主。单独执行 `cargo build --workspace` 可能覆盖配套宿主，遇到清单缺失时请按[构建说明](../v0.3/execution.md)重建。

```bash
./scripts/framework build
AD="$PWD/target/debug/agentdrome"
WEB="$PWD/apps/web/dist"
```

使用预构建发行包时，网页、纯 Rust 插件、现有 v1 插件和本地账本均可在没有 Node.js 的机器上工作。运行 Cordis 脚本组件需要在**执行节点**安装 Node.js 24。宿主按需启动 Node，无需在发行目录运行 npm。Python 示例需另有 Python 3。

## 2. 只在本机使用

先在同一终端指定一个全新的数据目录。以下示例使用 `AD` 和 `WEB`，请按上节所选方式设置。另开终端运行 CLI 时也要使用同一份程序和 `AGENTDROME_HOME`。

```bash
export AGENTDROME_HOME="$HOME/.local/state/agentdrome-lab"
"$AD" platform --json
"$AD" init --role standalone --name Studio
"$AD" plugin list
"$AD" status
"$AD" serve --supervise --port 7840 --web-dir "$WEB"
```

只用 CLI 时可以省去最后一行。使用控制台时保持前台服务运行。`--supervise` 开启[独立管理组件](../v0.3/services.md)，便于从网页停启业务。普通 `serve` 也可打开控制台，但在停止业务后需要在机器上重新启动。

### 首次登记

1. 在本机支持 WebAuthn 的浏览器打开 `http://localhost:7840/`。默认监听 IPv4 回环。若计划从外部域名访问，请在登记前按[登录与权限](../v0.3/identity.md)配置固定的 HTTPS 来源和反向代理。不要公开 `/internal`。
2. 在本机私下读取 `$AGENTDROME_HOME/bootstrap.txt`，在网页填写引导码、管理员名称和通行密钥名称，点「登记管理员并登录」，按浏览器提示验证。引导码有效 15 分钟，不要写入链接、共享日志或消息。尚未登记且引导码已过期时，重启服务换新。
3. 在顶栏「管理员 → 登录与权限」再次验证并添加备用密钥。重启后用通行密钥重新登录。旧的 `"$AD" ui` 临时链接、记住的浏览器和已有配对均不授予管理权限。`"$AD" session list` 与 `"$AD" session revoke 设备ID --apply` 管理原有浏览器授权，管理员密钥在网页中管理。

### 目录和环境

- `platform --json` 在打开节点前[核对路径](platforms.md)。Linux 优先使用显式 `--home`，其次是 `AGENTDROME_HOME`。若都未指定且 `XDG_STATE_HOME` 是绝对路径，就用 `$XDG_STATE_HOME/agentdrome`，否则用 `~/.local/state/agentdrome`。目录应由运行服务的用户持有，权限为 `0700`。
- 独立数据目录不会同时隔离已有客户端的配置与日志。常驻服务从启动环境选择客户端程序和默认配置目录。使用自定义路径时，请在启动前设置 `AGENTDROME_CODEX_BIN`、`AGENTDROME_CODEX_HOME`、`AGENTDROME_AGY_BIN`、`AGENTDROME_AGY_HOME`，使用绝对路径。更改环境后重启服务。
- `status`、`nodes`、`plugin list`、`plugin doctor` 等在交互终端显示简表。管道或重定向保留 JSON。脚本建议显式传入 `--json`。

## 3. 第一次使用

先核对顶栏所选设备，再打开「管理中心」。[控制台手册](../v0.3/console.md)列出了常用流程。管理操作预演有效两分钟。敏感操作可能要求再次验证，验证后仍需确认。切换目标、授权或实现后重新预演。结果未知时先核对[操作回执](../v0.3/management.md)和目标实际状态，避免重复执行。

| 目标 | 在管理中心操作 |
| --- | --- |
| 登录并启动实例 | 到[官方登录](../v0.3/login.md)登记并核实账号。名称不能证明已登录。进入[受管实例](../v0.3/instances.md)，选择账号和工作目录，保存后单独启动。停止、重启前核对 PID 和未结束的任务。 |
| 选择供应商 | 通过[供应商与代理](../v0.3/providers.md)添加 API 账号，单独核准路由。中心托管与本机凭据的去向不同，先核对执行节点和分配范围。 |
| 查看用量与费用 | 先扫描会话用量，再在[账本与投递](../v0.3/ledger.md)核对来源与批次。联网配额查询和历史补价分别确认。 |
| 管理插件 | 打开[插件与套件](../v0.3/plugins.md)，核对来源、运行方式、启用意图、所需服务与实际绑定。启停、撤权或替换前检查影响到的目标和能力。 |
| 配置模型探测 | 在[检测与通知](../v0.3/automation.md)检查已有证据。启用检查器不会自动授权模型消费。核准付费计划前单独检查身份、频率、预扣和每日预算。 |

偏好交互式终端时，可用 `"$AD" launch codex` 或 `"$AD" launch agy` 启动已配置的受管客户端。若需[本机模型代理](local-proxy.md)，先核准本机 API 供应商，再按次添加 `--proxy`。普通启动继续使用原配置。Codex app-server 修改的默认路由对新线程生效，现有会话保留原路由。AGY 的系统钥匙串可能共享。清除受管选择前可用 `"$AD" invoke provider.deactivate --app agy` 预览，此操作保留账号、会话和供应商。

以下命令读取状态、预演一次用量采集并查看现有账本。没有安装或配置原生客户端时，状态查询可能提示缺少登录或实例。

```bash
"$AD" invoke account.status --app agy
"$AD" invoke telemetry.sync --app codex --input '{"quota":false}'
"$AD" invoke telemetry.summary
```

CLI 的 `invoke` 写入默认预演。确认要执行时在原命令末尾加 `--apply`。服务运行中也可用 `"$AD" confirm 操作ID` 确认该服务尚未过期的 CLI 预演。独立 CLI 退出后预演随之释放。可用 `"$AD" audit` 查看近期操作。

### 第一次查看本地用量

打开「管理中心 → 用量与配额」，分别选择 Codex 和 Antigravity，点「扫描用量并入账」，预览并确认。页面回读只查询已有数据。扫描会话用量无需启动旧工具、配置供应商或请求模型。单机模式只在本地入账。已配对节点按现有规则把批次投递给中心，确认前请核对目标。

也可以直接在终端执行。常驻服务运行时，CLI 会将操作交给同一数据目录的服务。升级前先停止旧服务，再用新版启动。

```bash
"$AD" invoke telemetry.sync --app codex --input '{"quota":false}' --apply
"$AD" invoke telemetry.sync --app agy --input '{"quota":false}' --apply
"$AD" invoke telemetry.summary
```

新建索引时优先处理最近的记录。还有待入账记录时，再次同步会从上次确认的位置继续。「等待上报」指尚未送到中心的批次。若同步后仍为空，请核对查询时间范围、服务用户和[会话日志目录](../../plugins/telemetry/README.md#单机采集)。费率只影响费用估算。

Claude Code、Gemini CLI、OpenCode、Pi 和 Grok Build 的[独立采集器及组合版](../../plugins/usage/README.md)随包提供，默认不安装。它们只提供用量，Grok Build 按每轮每模型计数。启用后，定时同步和获授权的配对中心均可触发扫描。

### 定时采集与恢复

新装默认按需采集。在「管理中心 → 采集计划」分别设置会话用量、联网配额和执行间隔，核对目标保存值及生效值。以下 CLI 示例依次查看、预演、启用每分钟扫描、查询任务、暂停和恢复。只有运行中的服务会执行定时任务。

```sh
"$AD" collection status
"$AD" collection set --usage true --quota false --seconds 60
"$AD" collection set --usage true --quota false --seconds 60 --apply
"$AD" collection jobs
"$AD" collection pause --apply
"$AD" collection resume --apply
```

`status` 显示保存值、生效值和采集进度。`jobs` 列出最近执行、失败次数与重试时间。可保存的周期是 10 至 86400 秒。用量和配额分别计时，配额开关会调用已绑定的 `quota.collect`，默认查询当前原生登录。指定账号或余额的批量刷新须单独选择。首次启用或新增来源可能立即执行。暂停时已开始的调用可结束，尚未获得执行权的任务会取消。重启和恢复保留退避，已有补传继续。只打开页面或刷新列表不会触发新扫描。

部署中如已指定 `AGENTDROME_SYNC_SECONDS`，正整数会启用用量并覆盖保存的周期，最短 10 秒。只有同时指定 `AGENTDROME_SYNC_QUOTA=1` 才会查询配额。无效或零周期会禁用两者。单独设置 `AGENTDROME_SYNC_QUOTA` 可覆盖已启用策略的配额开关。暂停优先于环境变量。请在常驻服务的环境里设置这些值。

在「检测与通知」为当前浏览器开启低额度、授权到期、采集失败和节点离线提醒。需要浏览器或操作系统同意。登录且页面打开时生效，关闭控制台后不会在后台推送。详见[采集、探测和提醒](../v0.3/automation.md)。

Linux 用户可选用[桌面摘要](desktop.md)。在发行包根目录运行 `./apps/desktop/agentdrome-desktop --once` 核对今天的本机用量和任务状态。有 GTK 3 和托盘宿主时可使用 `--tray` 打开轻量窗口，通知需另行开启。退出窗口不会停止后台采集。

### 会话阅读与续跑

打开「管理中心 → [会话与迁移](../v0.3/sessions.md)」，确认目标并申请限时阅读。检索、导出和编辑权限分开。离页前可撤销本页阅读权。备份时先关闭写入客户端，逐步确认工作区映射、恢复和续跑。恢复不会迁移登录凭据或自动发送上次请求。续跑需单独授权并选择目标交互式实例，发送新一轮消息还需再次确认。

保留原有[本机阅读器](../../plugins/reader/README.md)和[离线迁移](../../plugins/session-migration/README.md)入口。使用旧阅读器时，在本机用 `"$AD" reader allow --minutes 15 --apply` 签发临时阅读码，用 `"$AD" reader revoke --apply` 撤销。阅读码不授予管理中心权限。可用 `"$AD" session-resume --help` 查看本地终端续跑选项。导出 JSON 含明文对话，原生备份还可能含敏感工具输出，请单独保护。

### 额度与分析

```sh
"$AD" quota targets --app codex
"$AD" quota status --app codex
"$AD" invoke telemetry.history --input '{"channel":"sessions","limit":10}'
"$AD" invoke telemetry.summary --input '{"channel":"gateway"}'
```

在「管理中心 → [用量与配额](../v0.3/refresh.md)」先核对配额目标，再选「仅查询不入账」或「刷新所选并入账」。查询可能访问官方服务。CLI 用 `"$AD" quota refresh --app codex --target ID@REVISION` 预演，多个目标重复 `--target`，加 `--apply` 才查询和保存。`--node` 选择执行节点，`quota status --source` 只筛选账本来源。登录失效或目标已换绑时，请重新查看目录。查询失败时应保留未知状态。详见[定向配额](../../plugins/quota/README.md)。

「分析看板」复用账本查询。先统一节点、时区、时间范围和通道，再比较汇总。会话与网关可能记录同一请求，不能相加。展开明细查看归属依据、计价模型、版本和未知原因。需要重算历史时，按[价格与重计价](../v0.3/pricing.md)单独确认。可用[离线路由比较](../../plugins/routing/SIMULATION.md)对照固定、有序和自适应策略，不会修改绑定或发送模型请求。

### 在本机应用配置

在「项目配置」选择目标应用。先查看本机的三个目录，空目录不会自动导入客户端已有配置。

```sh
"$AD" invoke mcp.list --app codex
"$AD" invoke resources.list --app codex
"$AD" invoke projects.list --app codex
```

1. 登记[MCP 服务](../../plugins/mcp/README.md)或保存[技能与提示词](../../plugins/resources/README.md)。共享目录变更后，在每个应用中分别核对差异并启用。客户端可能执行程序、连接远程服务或把启用的指令发给模型。只使用可信配置。
2. 在[工作区组合](../../plugins/projects/README.md)选用全局条目和项目覆盖项。保存组合只记录选择。逐项核对后再应用，供应商、登录和受管实例单独确认。默认客户端配置和用户级指令会影响同机其他项目。
3. 跨机时只带走勾选的公开引用。目标机先补齐本机模板、服务及授权，再导入引用、选择对应项并预演。核对不通过时不会部分写入。操作结果未知时，先查看本机配置与回执，避免重复执行。

### 安装与排查插件

在「管理中心 → [插件与套件](../v0.3/plugins.md)」选择外部 v1 程序或目录包。用可信记录核对来源、组件摘要、权限和依赖。查询单文件 v1 程序的声明会执行该程序。目录包先静态核对文件，安装后再分别授权、启用和绑定。脚本和其他第三方程序都以服务用户身份运行，仅安装已审查的代码。[插件页面](package-pages.md)随组件就绪和授权显示，写操作由宿主预演和确认。

在执行节点本机检查清单、诊断和具体能力。`plugin resolve` 展示实际绑定、候选和等待原因。`plugin doctor` 可核对缺失文件、运行时和失败情况。两项诊断都不会拉起被检查的插件。

```sh
"$AD" plugin list
"$AD" plugin package list
"$AD" plugin doctor
"$AD" --json plugin resolve telemetry.summary
```

只有需要运行脚本时，才需在本机执行 `"$AD" --json plugin runtime` 探测 [Node.js 24 和 Cordis](cordis-runtime.md)。缺失 Node 或版本不符时，相关组件等待运行时并保留启用意图。检查服务用户的 `PATH`，也可在服务启动前设置 `AGENTDROME_NODE_BIN` 为绝对路径。改变服务环境需重启。运行中修复后，在管理中心检查该组件，或用 `"$AD" plugin retry 插件ID` 预演，核对后加 `--apply`。明确停用的组件仍保持停用。

### Linux 用户服务

使用 `serve --supervise` 的机器，可在「管理中心 → [用户服务](../v0.3/services.md)」核对管理和业务 PID。系统支持 systemd 用户管理器时，可分别安装用户单元、启用自启和转到后台。普通停服后，独立管理组件仍可从网页启动业务。需要从网页换版时，初装还要按[签名目录要求](../v0.3/updates.md)配置可信来源。

原有 CLI 的 `service install` 使用普通 `serve`，不启动独立管理组件。若选择这条路径，先停止手动启动的服务，使用同一数据目录，避免与管理组件同时接管。下列为单机示例，中心在两条 `install` 命令都要加原有 `--peer-listen`，自定义端口时保留 `--port`。

```sh
"$AD" service install --web-dir "$WEB"
"$AD" service install --web-dir "$WEB" --apply
"$AD" service start --apply
"$AD" service status
"$AD" service enable --apply
```

用户单元不会复制终端环境。请核对外置密钥、自定义客户端、Node 和代理等设置。`enable` 管理自动启动。`--linger` 影响此用户的全部服务，需另行明确选择。停用普通单元用 `service stop --apply` 和 `service uninstall --apply`，保留节点数据与用户级设置。原生客户端的检查与更新见[Linux 原生诊断](native-diagnostics.md)。

## 4. 个人多机

### 在浏览器建立连接

每台设备按第 1 节准备程序。以下命令用于两台**新装**机器，各自使用独立目录和密钥。将 `192.168.1.10` 换成中心实际的私网地址。对等端口要允许节点直连，Web 控制台仍只监听回环。外部地址与监听地址不同时，参见[配对与委托](../v0.3/pairing.md)设置 `AGENTDROME_PEER_ENDPOINT`。

```bash
# 在中心
export AGENTDROME_HOME="$HOME/.local/state/agentdrome-studio"
"$AD" serve --supervise --role hub --name Studio --peer-listen 192.168.1.10:7841 --web-dir "$WEB"
```

```bash
# 在节点
export AGENTDROME_HOME="$HOME/.local/state/agentdrome-laptop"
"$AD" serve --supervise --role node --name Laptop --web-dir "$WEB"
```

1. 双方分别按[首次登记](#首次登记)登录。在中心本机「管理中心 → 配对与委托」创建邀请，将三分钟有效的单次邀请码私下交给节点管理员。
2. 节点本机在相同页面填写邀请码，选择委托，核对中心 ID 与完整证书指纹后确认申请。只需同步 Codex 用量时，可限定为 `refresh.read:codex` 与 `refresh.usage:codex`。
3. 中心核对节点 ID、完整指纹与请求权限后核准。等双方显示在线，在中心顶栏选择该节点。再接入一台设备需另发邀请。

已有配对和新建空委托都不会自动授予管理权限。在节点本机调整或撤回委托。旧版设备不支持某项管理操作时，先备份并升级该机。

### 保留离线 CLI 配对

无法使用在线邀请时，也可停服后交换**公开身份文件**。首次使用离线方式时先分别执行 `"$AD" init --role hub --name Studio` 和 `"$AD" init --role node --name Laptop`。以下命令在标明的机器上运行，切换终端时保留各自的 `AD`、`WEB` 和 `AGENTDROME_HOME`。

```bash
# 中心
"$AD" pair export studio.public.json
# 节点
"$AD" pair export laptop.public.json
```

通过可信渠道交换上述两个文件，另行核对指纹。不要复制私有状态目录。将双方导出的 `fingerprint` 分别设为对方终端的 `STUDIO_FINGERPRINT` 和 `LAPTOP_FINGERPRINT`。每次 `pair review` 后核对双方 ID、证书指纹、连接方向与已有配对，再把本机返回的 `plan_sha256` 设为该机的 `ACCEPT_PLAN` 或 `DIAL_PLAN`。示例 IP 仍需替换。

```bash
# 中心
"$AD" pair review laptop.public.json --fingerprint "$LAPTOP_FINGERPRINT"
"$AD" pair add laptop.public.json --fingerprint "$LAPTOP_FINGERPRINT" --expect "$ACCEPT_PLAN"
"$AD" serve --supervise --peer-listen 192.168.1.10:7841 --web-dir "$WEB"
```

```bash
# 节点
"$AD" pair review studio.public.json --fingerprint "$STUDIO_FINGERPRINT" --endpoint wss://192.168.1.10:7841
"$AD" pair add studio.public.json --fingerprint "$STUDIO_FINGERPRINT" --endpoint wss://192.168.1.10:7841 --expect "$DIAL_PLAN"
"$AD" serve --supervise --web-dir "$WEB"
```

`pair review` 不联网，也不改变证书记录。带 `--expect` 确认时，公开身份、地址或本机信任状态变化都会中止。双方必须分别完成配对。完成后仍需本机登记和显式委托，才能从中心浏览器管理。

### 从中心检查状态

在中心另开终端，用 `nodes` 返回的节点 ID 设置 `LAPTOP_ID`。

```bash
"$AD" nodes
"$AD" fleet
"$AD" --node "$LAPTOP_ID" status
```

`fleet` 和「概览」显示真实宿主版本、运行状态、登录观测及公开能力差异。旧端未提供版本时保留未知，离线显示最近的历史观测。差异只比较声明和能力版本，禁用与缺失分列。明细最多列出 48 项，公开声明超过 1024 条时会提示信息不完整。此结果不能替代目标主机的 `plugin doctor`。

在中心建立托管 API Key 账号时选择已配对节点，再创建供应商。节点收到授权目录后可激活路由。真实密钥保留在中心，请求内容会经过中心。保持两端服务运行和节点端口稳定。改端口后重新激活，重连后使用旧转发凭据的客户端可能需要重新启动。断网时可继续使用节点本机账号和本机账本。离线控制命令不会排队，计量批次重连后只发给原中心。

账号分配和设备委托各自生效。撤回账号访问权时，在中心编辑[账号与分配](../v0.3/catalog.md)。解除配对时在两端分别移除，或停服后在各自终端执行 `"$AD" pair remove 对端ID`。单侧移除不会替另一端清理。换证请使用新的节点身份并重新授权，旧中心的待传批次不会改投新中心。

## 5. 保管数据

开发者可从 [Rust 和 TypeScript 插件指南](developing-plugins.md)或[原有 Rust 与 Python v1 示例](../../examples/minimal/README.md)开始。在本机用 `"$AD" plugin catalog list INDEX` 读取[自建索引](plugins.md#从自建本机索引安装)，此时不会执行候选。更换有状态实现时按[状态交接](../v0.3/handoff.md)逐组核对记录、回读和切换结果。

状态目录含本机身份、插件数据、独立原生配置、令牌和密钥文件。API Key 在账号库中加密保存，默认解密密钥位于同一私有目录。能读取整份目录的进程可以获得密钥。如果需要单独保管密钥，首次保存前请按[账号托管与转发](custody.md)配置 `AGENTDROME_VAULT_KEY_FILE`。只安装你信任的插件，进程边界不能限制同一系统用户的文件权限。备份请停止服务和写入者，整体保护数据库、相关 WAL 文件与密钥，恢复时避免让两台机器共用同一身份。

更换受管实现请按[整组迁移](managed-transfer.md)操作，保留原生目录。需要[压缩或清理本机账本](ledger-retention.md)时，先做一致备份并核对范围。维护不可撤销。回退旧程序前请阅读[升级与恢复](upgrade-0.3.md)。
