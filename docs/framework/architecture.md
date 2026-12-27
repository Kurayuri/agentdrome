# Agentdrome 架构与取舍

同一台机器上，「账号」「供应商」「运行实例」「一次请求」有不同的生命周期。把它们合成一个工具的内部对象，改用另一套计量、登录或路由方式时就会被迫同时迁移其他部分。Agentdrome 以各自的稳定 ID 连接这些对象，跨模块操作由能力契约协调。

## 从已有工具拆出的职责

| 参考 | 本版承担的职责 | 保留边界 |
| --- | --- | --- |
| 仓库内旧 `agentctl` | Codex daemon、AGY SSH Hub、桌面进程、登录诊断 | 独立实现。AGY SSH Hub 可在本机显式检查、校验、安装和回退。其他原生客户端由官方工具安装。旧脚本可继续单独运行 |
| [Cockpit Tools](https://github.com/jlcodes99/cockpit-tools) | 多账号目录、原生账号的受管启动、配额窗口 | 可迁入公开摘要索引。没有自动唤醒、十余种 IDE 与通用多开管理 |
| [Auth Hub](https://github.com/Rain-Swift/auth-hub) | 账号托管位置、节点关联、分配与撤权 | 迁入账号标签。旧设备、登录文件和刷新令牌不迁入，重新配对和登录 |
| [CC Switch](https://github.com/farion1231/cc-switch) | 供应商目录、原生配置适配、切换前预览 | 迁入可识别的供应商元数据。MCP、Skills 和提示词在本机另行登记及核准，旧配置中的脚本、密钥和自定义认证命令不随目录迁入 |
| [magpie](https://github.com/yetone/magpie) | 路由与配置分离，本机在授权范围内选路 | 无资源池迁移、跨协议桥接和订阅转换。中心转发保持固定，本机重试需单独确认 |
| 本地 cc-switch 4a1d28aa、cc-switch-telemetry 45159de | 网关响应实测、会话采集、计价、分批投递、中心账本、历史迁入 | 用量与配额各有确认进度。保留历史金额和档位来源。价格表由本机管理，无旧服务器运行依赖 |

本地参考代码位于 `~/codelib/cc-switch/cc-switch`、`~/codelib/cc-switch/cc-switch-telemetry` 和 `~/codelib/auth-hub`。构建和运行不读取这些路径。旧工具只在用户主动选择一次性迁入时提供快照。

## 同一套宿主，三个角色

```text
本机 CLI ─────┐                              中心的 CLI / Web
              ├─ 本机宿主 ── 双向 TLS / WSS ── 中心宿主
本机 Web ─────┘       │       节点主动连接           │
                     │                            │
              设备自己的 Core                中心自己的 Core
                     │                            │
              已选服务实现                     已选服务实现
              本地实例与账本                   授权目录、网关与账本
```

- `standalone` 可以只运行一次 CLI，所有能力在本机解析。需要 GUI、本机代理或定时采集时运行 `serve`。
- `node` 只连接一个中心。连不上时，本机状态、已安装的实现、本机账号和本机账本仍可使用。需要中心托管的路由会明确失败。
- `hub` 同样管理自己的实例。它接受已配对设备的主动连接，能查看和操作公开能力。用户界面的访问口令与节点间证书独立。

每个私有数据目录只允许一个宿主持锁。独立 CLI 竞争时短暂等待，常驻服务运行时走同一宿主的内部接口。控制台使用同源 HTTP。Linux 管理员使用[通行密钥](../v0.3/identity.md)登录，管理请求需要当前标签页证明和登录 Cookie。配对后还需在目标节点明确[委托权限](../v0.3/pairing.md)。兼容入口 `agentdrome ui` 把临时凭据交给当前标签页，读取后清除 URL 片段，不能授予管理权限。

## 在 Linux 0.3 选择实现

注册表按应用、实例、显式绑定和授权解析实现。三种执行方式共享这条路径。只有 `routing-fixed`、`kicker` 和 `lmfpd` 在 Linux 发行版采用[受约束的静态链接](../adr/0005-bounded-builtins.md)。其他随附程序和独立安装的 v1 程序保留进程边界。目录包既能包含 v1 程序，也能带预构建的 Cordis 组件。每个组件单独启停和授权。

节点缺少 Node.js 24 时，脚本组件进入等待，原生服务和账本仍可使用。[运行状态与诊断](../v0.3/execution.md)说明依赖解析、激活代际和故障恢复。管理页可显示候选、实际绑定及影响预览。普通绑定只改变选择，持久状态通过[交接流程](../v0.3/handoff.md)核对目标回读后切换。

## 代码的依赖方向

| 路径 | 持有的责任 | 允许依赖的内部代码 |
| --- | --- | --- |
| `crates/contracts` | 协议版本、清单、目标、阶段、响应和错误 | 无 |
| `crates/core` | 选择与授权、依赖和生命周期、进程 RPC、Cordis 桥接、确认、审计、快照切换 | contracts |
| `crates/transport` | 身份校验、连接和有界双向调用 | contracts |
| `crates/plugin-sdk` | 插件端读取请求、校验阶段、调用依赖和返回结果 | contracts |
| [`crates/native-spec`](native-adapters.md) | 发行版批准的原生程序、隔离模式、身份依据、账号与协议组合 | 无 |
| `crates/platform` | 文件归属、进程身份、目录和受管参数校验 | native-spec |
| `crates/metrics` | 用量、费用和配额的共享数据定义 | 无 |
| `crates/agent-adapter` | 原生适配器的共同工作流 | plugin-sdk、platform、metrics、native-spec |
| `plugins/*` | 业务实现和各自的数据格式 | SDK、共享计量和适配层，禁止依赖另一个插件包 |
| `apps/agentdrome` | CLI、HTTP、管理操作、计量回执校验、内部调用白名单、默认分发配置和终端启动桥 | core、transport、contracts、native-spec、platform、metrics，另有受限的 routing 和 checks 库 |
| `apps/web` | React 控制台和通用能力表单 | 宿主 HTTP 契约 |
| `apps/desktop` | 本机摘要、托盘和可选通知 | 宿主 CLI 和 Web 的只读查询 |

在仓库运行 `./scripts/framework architecture --offline` 检查项目内的依赖和固定产品名。产品目录、状态绑定组与随附插件的特许调用集中在 `apps/agentdrome/src/distribution.rs`。宿主执行命令的方式、配对、信任边界和权限校验是固定的。新能力可以通过清单直接接入，新的原生终端启动协议或全新节点间 RPC 需要显式扩展宿主。通用表单可以展示扩展能力，专用页面依赖一致的字段含义。

## 谁拥有哪份状态

| 插件 | 主要能力 | 数据归属 |
| --- | --- | --- |
| codex / antigravity | 进程管理、`account.verify`、`quota.native`，默认提供受管组 | 原生目录、官方登录和[本机诊断](native-diagnostics.md)留在原应用 |
| codex-managed / agy-managed | 可接管 `instance.*`、供应商选择及回滚、`runtime.launch/transcripts` | 按应用[迁移受管元数据](managed-transfer.md)，包括默认选择、具名实例、配置备份和来源索引，原目录和运行中的会话保持原位 |
| accounts / accounts-reauth / account-manual | `account.*`、`assignment.history`、`account.suggest` | 账号信息、API Key、节点授权和分配历史由账号目录管理。[交接](account-transfer.md)后逐个补录密钥。建议策略不直接切号 |
| providers / presets / models | `provider.*`、`model.*` | 供应商目录和修订、预设、探测及模型映射。发现模型不改变当前路由 |
| gateway | `gateway.forward`、`gateway.local.*` | 分别处理中心固定转发和本机代理的协议请求，向实际发送端报告计量。请求和响应原文不进入账本 |
| [proxy](local-proxy.md) | `proxy.configure/status/history`、私有选路与收尾 | 固定候选及其修订、记录实际尝试和健康状态。临时会话凭据仅在宿主内存中有效 |
| [routing](../../plugins/routing/README.md) | `routing.select`、`routing.compare` | 默认按应用固定，顺序和权重策略可另选。只处理脱敏快照，不持有密钥、正文或发送权限 |
| [simulation](../../plugins/routing/SIMULATION.md) | `simulation.compare` | 无状态，使用同一批合成输入对照三种策略。模拟结果不改变实际路由、额度或账本 |
| [callers](../../plugins/callers/README.md) | `caller.list/save/revoke/audit` | 本机调用方、精确路由授权和按 UTC 日计的尝试预算。只有宿主可预留次数或结束尝试 |
| usage | `usage.collect` | 会话扫描缓存和来源代际。当前受管实现提供目录和归属证据，停用时仍能扫描默认目录并报告缺口 |
| [可选会话采集](../../plugins/usage/README.md) | `usage.collect` | 五种来源可分别安装，也可使用组合程序 `extra-usage`。扫描缓存按插件隔离，同一应用沿用稳定的计量 ID。每轮汇总和单次请求采用不同口径 |
| quota / balance | `quota.targets`、`quota.query`、`quota.balance` | 目标发现、版本校验和获授权的余额查询。保留原生 `quota.collect` 语义 |
| litellm / pricing | `pricing.list/save/quote` | 新目录采用离线种子和手工覆盖，已有目录保留原选择。报价不能更改事件 ID、原始计量和归属 |
| sync | `telemetry.sync/health/quota_refresh` | 已确认游标、暂存、隔离、待传批次和网关补记。按可用来源调度，独立发现重试目标 |
| telemetry | `telemetry.summary/history/quota`、核账、接收、迁入、[维护](ledger-retention.md)与恢复 | 单机和中心使用相同账本格式。维护可压缩或清理选定用量，保留去重标记、原生覆盖依据与配额观测 |
| analysis / display | `analysis.*`、`display.resolve` | 只读分析和展示分组。展示规则不改写历史或计价模型 |
| importer | `migration.accounts/providers` | 只读投影外部快照，目标目录按各自契约写入 |
| [mcp](../../plugins/mcp/README.md) / [resources](../../plugins/resources/README.md) | `mcp.*`、`resources.*` | 各自保留本机目录、受管文件证据与恢复记录。逐次检查外部改动 |
| [projects](../../plugins/projects/README.md) | `projects.*` | 组合和回执。按全局和工作区的引用核对目录，由各实现执行确认过的文件修改。供应商激活另行核准 |
| [reader](../../plugins/reader/README.md) | `sessions.*` | 本机阅读分类和导入副本。浏览器临时授权独立于设备登录。默认会话原件保持只读 |
| [session-migration](../../plugins/session-migration/README.md) | `session_migration.*` | 本机终端选择的原生备份与独立恢复副本。仅宿主在复核和确认后向客户端交接续跑 |

`apps/agentdrome/src/distribution.rs` 描述发行版的默认实现、授权和状态组。可选实现随包提供，但安装、授权和启用分别处理。内核只识别通用能力、作用域与治理规则。参考[套件和替换](plugins.md)。

本机调度器把保存的策略与服务环境合并，按应用和通道登记执行结果、退避和审计。启动、周期、策略或来源变化共用执行限制，采集最多六路，重试另有四路并轮转队列。主机中断留下的在途任务标为未知，恢复前要查看已持久化的账本和队列。展示层只能自动读取已审查的快照或统计能力，打开看板不启动扫描或联网配额查询。

## 一个写操作的路径

1. CLI 和 Web 发送目标节点、能力 ID、应用、实例及输入。目标宿主决定实现和可见性，不接受请求方指定调用阶段、授权或身份。
2. 读操作直接执行。写操作和刷新先生成预览，确认凭据只在内存保留 120 秒。每个宿主最多保留 128 个、合计 24 MiB 的预览数据。
3. 只有原入口能确认一次。宿主取得变更锁，核对插件代际，重做预览并逐值比较，再交给插件核对原生状态或数据库版本。发布新绑定也走变更锁。
4. 已确认操作独立收尾。控制连接中断时调用者可能看不到结果，重连后先查目标审计和实际状态。宿主意外退出留下的进行中记录在下次打开时标为 `unknown`，不重复执行。
5. 审计记录能力、目标、插件、时间、关联 ID 和状态码，省略请求参数、操作凭据和插件原始输出。保留最近 10,000 条，接口返回最近 150 条。自动采集状态和队列见 `telemetry.health`。

经 Cordis 的非流式根调用另存一条有界调用链，只有本机 CLI 能查看。Web 和配对设备先过滤私有调用链，再取最近 150 条可见记录。浏览器管理操作另有目标端操作 ID 和[结果回读规则](../v0.3/management.md)。

## 失联与替换

- 原生进程检查、官方登录和本机托管路由由目标节点完成。双向连接设置并发、帧和时间上限。中心流式请求固定实现，不自动重发。
- 每条流最多在途 16 个事件。接收端每向本地消费者交付 8 个事件就通知对端继续发送。等待时只有该流暂停，其他控制命令和流仍使用同一连接。本地消费者长时间不接收时单独取消该流。滚动升级时先更新中心，参见[跨版本投递](upgrade-0.2.md)。
- 中心持有上游密钥，按每次请求检查当前授权。节点端转发仅接受本机凭据。断线后等待新会话同步，旧凭据随会话失效。详见[托管与转发](custody.md)。
- [本机代理](local-proxy.md)由宿主核验授权和候选。只有随包网关支持具名调用方和自动重试。重试须显式允许，且每次先前尝试均已确认未提交或明确遭限流拒绝。涉及调用方时每次发送独立预留。重启后首次有效选路与首次预留分别结束上次中断的尝试，结果未知，已扣次数保留。
- 节点按原中心的 UUID 和证书指纹补传。用量和配额分别落账、发送、核对计数及批次摘要。中心与本机网关观测各自在发送端补记，重试入账不会重发模型请求。详见[用量与迁入](../../plugins/telemetry/README.md)。
- 切换账本时旧实现继续提供读取，宿主串行化写入、逐页迁移、独立回读并验证实际行内容，最后一次性切换所有绑定。价目表、供应商目录、同步队列与受管选择也有显式迁移流程。普通绑定不迁移历史，账号密钥须单独保管和重新授权。详见[插件契约](plugins.md)。

## 平台演进

Linux 使用目标进程所属用户、可执行文件、启动时间与 pidfd 等约束进程操作。Codex 和 AGY 各自的 Linux 后端独立放在 `src/linux`。Windows 与 macOS 的[原生节点](platforms.md)先检查私有状态目录，复用宿主、账本和同步协议。两个基础适配器仅调用用户显式指定的官方 CLI，受管实例和共享服务控制仍限 Linux。账号库在 Windows 使用 DPAPI，在 macOS 使用用户钥匙串。用户服务与离线升级由独立脚本处理。

[控制台导航](navigation.md)读取当前节点启用的插件声明，经授权和能力绑定过滤后再合并用户偏好。插件可提供动作入口、声明式视图和[目录包隔离页面](package-pages.md)。隔离页面只能按声明请求当前目标的公开读取，写入回到宿主预演。可选的[匿名拓扑图](../../examples/topology-view/README.md)只在用户额外授权后用隔离文档绘制，源数据和操作始终留在宿主页面。

[桌面摘要](desktop.md)和 Web 使用相同的只读查询。托盘关闭、浏览器退出或通知不可用均不会修改宿主的调度。配置和会话页面由随包前端渲染。第三方报表通过声明式组件使用受审查的只读查询，没有通过加载自定义脚本访问正文、目录或登录状态的接口。
