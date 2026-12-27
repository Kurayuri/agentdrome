# v0.2.1 操作清单与 v0.3 浏览器验收矩阵

W01 的 Linux x86_64 基线固定在 `4858d152741377ecb0a2848079aef5c6b915d66b`。下表描述**旧版**能做的事。末两列是新版需要的授权、回读和验收责任，完成 W01 不表示新版动作已通过。W16 与 T03 请按行号追加浏览器操作和独立核对结果，保留这份基线。

- **本机**指浏览器直连的宿主。**远程**指中心控制台选择已配对的在线节点。两列均指旧版 Web。中心本机持有的分配、导航或登录数据不等于节点侧状态。
- 命令栏中的 N 表示该行所有 CLI 子命令支持 `--node ID`。其他命令只在目标机本地执行。`invoke` 的业务能力另列在后半部分。`—` 表示没有独立 CLI 子命令。
- **可用**指已有入口和执行路径，仍受角色、实际绑定、目标版本、应用和实例限制。**指引**仅提供命令。**部分**后说明实际范围。旧版不能配对新节点，因此“远程”按源码和清单核对，不声称从浏览器端到端跑通。
- 所有新版操作均由目标节点裁决。变更必须预演、明确确认并回读。读取正文、切换账号、付费请求、管理权限须单独授权并再认证。无委托、离线、旧版本不支持的操作应显示具体原因。所有记录都排除密钥、会话正文和原始请求。
- **例外**仅限首次安装和建立信任、操作系统强制的本地认证、第三方强制本机交互。保留 CLI 应急入口和内部调用，不向浏览器开放任意命令、宿主路径、原始凭据或通用内部 RPC。

## 来源与执行约束

路径均相对基线源码根目录。检测脚本同时读取 R01 冻结的源码和已编译程序，避免新版实现改变旧版结论。

| 入口 | 旧版允许范围 | 核对位置 |
| --- | --- | --- |
| 本机身份 | 临时令牌随服务重启轮换。记住设备需要独立证明与 Cookie，不能用它管理别的设备。无管理员登记或再认证 | `apps/agentdrome/src/http.rs` 的 `authenticate`、`local.rs` 的 `Principal` 与 `Controls::execute`、`apps/web/src/App.tsx` |
| 本机 HTTP | `GET snapshot/fleet/plugins/doctor/audit`，`POST invoke/confirm/local/library`，统一以 `/api/v1/` 开头。`/internal` 使用独立 CLI 凭据且请求不能带 Origin。`/gateway` 和 `/proxy` 是协议转发通道 | `apps/agentdrome/src/http.rs` 的 `serve`、`cli`、`apps/web/src/api.ts` |
| 仅本机 CLI | `catalog`、`inspect`、`install`、`credential`、`session-resume`、`launch`、`probes`、`replace` 由 `dispatch_target` 单列。`reader` 发码和 `proxy.lease` 有专门分支。`local` 命令有独立 Web 入口 | `apps/agentdrome/src/host.rs`、`http.rs`、`cli.rs` 的 `targetable` |
| 中心 → 节点 | 仅 `snapshot`、`audit`、`invoke`、`confirm`。节点只接受已认证的中心。公开快照隐去本地能力、授权、套件等。应用另查 `allow_remote` | `apps/agentdrome/src/host.rs` 的 `control` 和 `Handler::handle`、`crates/contracts/src/lib.rs` 的 `retain_public`、`crates/native-spec/src/registry.rs` |
| 节点 → 中心 | 只准 `ingest.supported`、`ingest`、`ingest.v2`、`offers` 和 `forward`，没有反向管理接口 | `apps/agentdrome/src/host.rs` 的 `Handler::handle` |
| 目标内核 | 全部远程 `plugin.*` 禁用。`plugin.authorize`、`plugin.suite`、`plugin.upgrade`、`plugin.rollback` 只准本机 CLI。私有能力不能直接调用，普通浏览器和远程入口不能访问受限会话 | `crates/core/src/lib.rs` 的 `invoke`、`apps/agentdrome/src/distribution.rs` 的 `grants` |
| 旧预演 | 内存保存请求、来源、实现和代际，最多 120 秒。确认后从待处理集合移除，重提为过期。浏览器收到的确认 ID 与审计关联 ID 不同 | `crates/core/src/lib.rs` 的 `invoke`、`confirm`、`apply`，`apps/web/src/ActionDialog.tsx` 和 `Overview.tsx` |
| 旧配对 | 两端停服才能独占目录操作，中心没有已配对节点时无法打开对等监听。信任关系和连接在启动时载入 | `apps/agentdrome/src/cli/pair.rs`、`crates/transport/src/lib.rs` 的 `Network::start`、`apps/web/src/PairingGuide.tsx` |
| 阅读与迁移 | 阅读码限定本机主体、内置实现、期限和代际。阅读授权不包含原生迁移或显式续跑 | `apps/agentdrome/src/library.rs` 的 `OPERATIONS`、`MIGRATION`，`apps/web/src/contracts.ts` 的 `visible` |

## 操作矩阵

每行代表同一工作流。涉及多个步骤时须验证每个子命令的页面等效行为。末列为 v0.3 主责和关联任务。浏览器实际复现的旧版断点另见[基线实测](operations-baseline.json)。

| 行号 | CLI 或入口 | 页面 | 本机 | 远程 | 所需授权、例外及结果证据 | 任务 |
| --- | --- | --- | --- | --- | --- | --- |
| A01 | `platform` `init` `serve` | 初装 | 终端 | 无 | 首次安装例外。核对角色、节点身份、数据目录隔离和回环入口。仅引导可用一次性凭据 | W02 W05 W14 |
| A02 | `ui` | 连接控制台 | 临时链接或令牌 | 无独立登录 | 首次登记后用浏览器凭据重登，重启有效，旧链接无管理权 | W02 |
| A03 | `session list` `session revoke` | 本机设置 / 浏览器登录 | 列表、记住和撤销 | 无 | 管理员查看权限并撤销，旧设备立即失效。记住设备只能自撤，不能升级权限 | W02 |
| A04 | `nodes` `fleet` | 概览 / 节点管理 | 可用 | 中心聚合只读 | 已配对状态、观测时间、在线与离线区分。只读刷新不产生扫描和上游请求 | W04 W05 |
| A05 | N `capabilities` `plugin list` | 节点管理 / 应用能力、插件管理 | 可用 | 公开快照 | 对照目标清单、版本、绑定和实现可见范围，缺项标注不支持 | W03 W09 |
| A06 | N `invoke` | 快速操作 / 插件能力 / 业务页面 | 可见能力 | 仅公开 | 允许的动作、应用及实例逐项授权。拒绝切换目标、修改参数和过期预演 | W03 |
| A07 | N `confirm` `audit` | 预览对话框 / 操作记录 | 一次确认及审计 | 同源确认及审计 | 同一操作只执行一次，刷新可查 ID。取消、撤权、断线按目标状态回读，未知结果不重发 | W03 W04 |
| A08 | `pair export` `pair review` `pair add` | 节点管理 / 配对向导 | 停服和 JSON 指引 | 无 | 管理员核对双方身份，节点明示委托范围。邀请过期、取消和复用均失败，期间服务不断 | W05 |
| A09 | `pair list` `pair remove` | 节点管理 / 节点列表 | 可看节点，解除需停服 | 无 | 核对双方在线和撤权结果。旧连接不再有权限，旧批次不转新中心 | W05 |
| A10 | — | 节点管理 / 菜单整理、分组、排序与隐藏 | 浏览器保存 | 分节点保存 | 用户布局随节点独立保留，入口不可用不能执行，恢复后位置不变 | W03 U05 |
| B01 | N `status` | 运行概览 / Agent 实例 | 可用 | 公开状态 | 对照应用、实例和进程状态。检查账号状态不主动发起登录、刷新配额或通知 | W06 W07 |
| B02 | — | 账号与供应商 / 原生登录、默认工作区 | 登录指引，手动核实 | 登录指引 | 单独批准官方登录和身份回读。等待、取消、过期、重试均有结果，强制本机交互后再核实 | W06 |
| B03 | — | 账号与供应商 / 托管账号、批量检查、选择建议 | 维护、检查及建议 | 部分列表 | 账号修订、工作区、保管节点及切换结果相符，凭据留在目标。建议不得切换账号 | W06 |
| B04 | — | 账号与供应商 / 分配、拓扑及记录 | 中心角色限定 | 仅接收获分配路由 | 核对授权对象、期限、撤回和记录。演练插件只处理合成数据，不代替授权 | W05 W06 |
| B05 | — | Agent 实例 / 进程控制、共享配置、SSH Hub 版本 | 可用 | 启停重启，诊断受限 | 目标授权进程及应用。核对 PID、退出状态、版本和变更回退，诊断不触发安装 | W07 |
| B06 | `launch` | 账号与供应商 / 受管实例 | 可维护，启动需终端 | 无 | 限定目录、程序和参数，核对实际账号、进程、输入输出、断开重连、停止和删除。不得提供通用 Shell | W06 W07 |
| B07 | `credential` | 内部凭据辅助程序 | 无 | 无 | 隐藏子命令，只供指定原生程序。核对目标授权和修订，浏览器不能读取凭据 | W06 W08 |
| B08 | — | 账号与供应商 / 供应商、模型、导入和回退 | 可用 | 仅公开列表和启用停用 | 配置和网络检查分别授权，回读模型、协议、来源与路由，旧修订失效 | W08 |
| B09 | `proxy status` `proxy history` | 本机代理 / 路由与历史 | 可用 | 无 | 只读查看候选、失败原因及实际转发尝试，不触发上游 | W08 |
| B10 | `proxy enable` `proxy disable` | 本机代理 / 候选与过滤 | 可配置 | 无 | 代理授权按范围失效。按阶段单独核准原文接收方，撤销或摘要变化后旧授权无效 | W08 W10 |
| B11 | `proxy exec` | 本机代理 / 按次使用 | 终端命令 | 无 | Web 只允许核准客户端按次启动。模拟上游对照普通启动与代理启动，失败不得重复发送。任意命令保留给本地 CLI | W07 W08 |
| B12 | — | 本机代理调用方、离线比较及模拟 | 可用 | 无 | 记录调用方范围、并发和每日尝试数，撤权后拒绝。离线模拟不发请求也不改绑定 | W08 |
| B13 | — | 项目配置 / MCP、技能、提示词、引用包 | 可用 | 无 | 限定应用和工作区，配置保存与客户端写入分别确认。核对实际文件差异、备份、冲突和回退 | W03 W07 |
| C01 | `plugin doctor` | 插件管理 / 检查插件 | 可用 | 无 | 只读查看依赖、冲突与修复条件，不能启动待诊断插件 | W09 U04 |
| C02 | `plugin catalog list` `plugin catalog install` | 插件管理 / 自建索引 | 指引 | 无 | 已信任目录按节点列出候选，独立核对来源、摘要和授权，保留安装决定 | W09 |
| C03 | `plugin inspect` `plugin install` | 插件管理 / 节点管理 / 可选采集器 | 指引 | 无 | 代码执行须管理员单独批准。上传和未信任预览不执行，核对安装摘要，默认保持停用 | W09 |
| C04 | `plugin enable` `plugin disable` `plugin uninstall` | 插件管理 / 已安装插件 | 可用 | 只读 | 明确节点、影响和数据保留。检查目标启停、重新载入、卸载后共享状态与绑定 | W09 |
| C05 | `plugin upgrade` `plugin rollback` | 插件管理 / 版本 | 仅查看 | 仅查看 | 核对新旧内容摘要、授权差异及实际运行版本。失败后恢复获准旧版，新增权限不继承 | W09 |
| C06 | `suite list` `suite show` | 插件管理 / 本机套件 | 可用 | 无 | 核对依赖、推荐、版本、引用方与用户自选实现 | W09 |
| C07 | `suite install` `suite upgrade` `suite remove` | 插件管理 / 本机套件 | 指引 | 无 | 管理员审批，验证可选模块、共享组件、原绑定和用户数据保留 | W09 |
| C08 | `plugin authorize` | 插件管理 / 能力与权限 | 外部插件指引 | 无 | 私有依赖单独获准并立即可撤。核对完整新旧授权差异和目标调用结果 | W10 |
| C09 | `plugin bind` `plugin unbind` | 插件管理 / 切换实现、显式绑定，本机代理 / 处理阶段 | 部分可用，私有阶段有指引 | 无 | 核对应用、实例、主从依赖、组边界和实际调用。采集器覆盖需通过，绑定不授予额外权限 | W10 |
| C10 | `plugin replace` | 插件管理 / 账号库、受管选择迁移 | 指引 | 无 | 分别核对账号、受管、供应商、价格、账本、同步队列六组。逐页摘要、修订、增量、回切与目标再授权可验证 | W12 M03 |
| D01 | `reader status` `reader allow` `reader revoke` | 会话阅读器 / 临时访问码 | 发码、撤销需终端 | 无 | 二次认证后限时、限主体、限目标。撤权、重启、过期和旧页面不得继续阅读 | W11 |
| D02 | — | 会话阅读器 / 搜索、阅读、导入导出、分类 | 限时授权后可用 | 无 | 身份和范围逐次校验，离页清空，读权限不推导写权限。日志不出现内容 | W11 |
| D03 | `session-resume` | 会话阅读器 / 备份、恢复和续跑 | 指引 | 无 | 备份、目标映射、恢复、显式续跑独立审批。检查原始分支、冲突处理与无重复模型请求 | W11 |
| D04 | `ledger backups` `ledger backup` `ledger recover` | 本机设置 / 账本备份与恢复 | 可用 | 无 | 按目标备份和核对摘要，只合并缺失项。冲突时原记录不变，复核金额、未知数和四类 Token | W12 |
| D05 | `ledger maintain` | 本机设置 / 本机数据维护 | 可用 | 无 | 压缩或清理单独核准。区分目标与账本中的来源节点，核对 UTC 窗口、保留日和去重标记 | W12 |
| D06 | — | 用量与配额 / 分析看板、历史、对账 | 可用 | 公开查询 | 区分本机和来源节点、会话和网关、未知与零。查询页命令仅供复核，不触发采集、重计价或上游 | W03 W04 |
| D07 | — | 本机设置 / 投递来源、冲突、排除项及重试 | 部分指引，快速操作可用 | 部分健康状态 | 账本、游标和待传批次同目标核对，隔离项需显式重试，重复投递只计一次 | W12 W13 |
| D08 | — | 插件能力 / 价格、导入和重计价 | 可用 | 仅公开报价 | 限制导入来源和联网刷新，核对报价依据、保留覆盖和历史，缺价标为未知 | W12 W13 |
| E01 | `collection status` `collection jobs` | 本机设置 / 定时采集记录 | 可用 | 仅公开健康信息 | 只读查看有效配置、执行时间、失败、积压及下次调度 | W13 |
| E02 | `collection set` `collection pause` `collection resume` | 本机设置 / 配置本机索引 | 可用 | 无 | 目标明确授权用量和联网配额，回读配置修订、实际运行次数及暂停和恢复效果 | W13 |
| E03 | N `quota targets` `quota status` | 用量与配额 / 目标和观测 | 可用 | 公开 | 只读核对来源、目标和修订，区分最近结果与最近成功观测 | W13 |
| E04 | N `quota query` `quota refresh` | 用量与配额 / 指定目标查询和记录 | 可用 | 公开 | 显式核准联网。查询不入账，刷新写一次历史。目标或绑定变化必须重新选择 | W13 |
| E05 | — | 用量与配额 / 手动同步、原生配额、可选来源 | 可用 | 公开 | 明确扫描、联网和入账范围，页面初次打开不执行采集。检查器与定时任务独立 | W13 |
| E06 | `probes status` `probes window` | 任务与检测 / 本机模型探测 | 状态可见，窗口有指引 | 无 | 查看记录和只读窗口判定不触发模型请求。核对时间边界、缺失和过期 | W13 |
| E07 | `probes arm` `probes disarm` `probes run` | 任务与检测 / 本机终端操作说明 | 指引 | 无 | 付费请求独立再认证，检查绑定、模型、预算、实际启动次数、取消及撤权后停止调度 | W13 |
| E08 | — | 本机设置 / 通知 | 仅本浏览器在线 | 无 | 核对用户、节点与通知权限，去重且撤权后停发。操作系统要求本地许可时说明原因 | W13 |
| F01 | `service status` | 节点管理 / 本机服务、机群总览 | 部分观测 | 部分观测 | 区分业务在线、用户服务和独立管理组件状态。组件缺失显示不可控制 | W14 |
| F02 | `service install` `service uninstall` | 本机设置 / Linux 后台服务 | 指引 | 无 | 仅本目录专用单元，验证前台交接、安装和卸载保留数据。首次部署管理组件例外 | W14 |
| F03 | `service start` `service stop` `service restart` | 本机设置 / Linux 后台服务 | 指引 | 无 | 核对目标服务进程退出及重新启动，业务离线时仍可查询操作 | W14 |
| F04 | `service enable` `service disable` | 本机设置 / Linux 后台服务 | 指引 | 无 | 核对自启状态。用户级 linger 影响所有用户服务，强制本地认证须说明并回读 | W14 |
| F05 | `rollout status` | 节点管理 / 升级记录 | 可见历史 | 实时或缓存 | 区分最后观测与当前结果，核对批次、版本、摘要和执行 ID | W15 |
| F06 | `rollout switch` `rollout resume` `rollout rollback` | 升级记录 / 在设备本机维护 | 指引 | 无 | 核准版本、兼容性、备份和空间，灰度完成后再扩批，失败停止并回退，重启后可查 | W15 |
| F07 | `recovery backup` `recovery verify` `recovery restore` | 升级记录 / 在设备本机维护 | 指引 | 无 | 核准目标和恢复版本。独立管理组件核对备份、回读恢复结果并保留新增状态，凭据不进入页面 | W15 |

## 能力与工作流对照

覆盖 Linux 默认插件、随包可选程序和独立示例，按能力 ID 去重。`public` 表示中心可请求，`local` 仅目标本机可请求，`private` 仅供已获准的宿主或插件内部调用。私有能力归到触发它的工作流，不能由 Web 或 `invoke` 直调。`sessions.*` 和 `session_migration.*` 虽标记为 `local`，仍由上述专门入口限制。`account.topology`、`account.assign`、`assignment.history` 和 `topology.layout` 仅用于中心。

旧版清单的 `read` 直接查询，`write` 和 `refresh` 先预演。`read` 无法证明没有扫描或敏感信息，例如 `usage.collect` 会读取原生日志，`gateway.filter.*` 会接收正文。新版应按目标和实际风险单独授权。第三方新增能力沿用 A05、A06 和 A07 的发现、授权和回读要求。未经审核的程序不参与本测试。

| 工作流 | 可见性 | 清单操作 | 能力 |
| --- | --- | --- | --- |
| A06 | local | read | `example.double` |
| B01 | public | read | `runtime.status` `account.status` |
| B02 | public | read | `account.login` |
| B02 | local | read | `account.verify` `account.verify_default` |
| B03 | public | read | `account.get` `account.list` |
| B03 | local | read | `account.check` `account.suggest` |
| B03 | local | write | `account.save` `account.remove` `migration.accounts` |
| B03 | private | write | `account.import` |
| B04 | local | read | `account.topology` `topology.layout` `assignment.history` `delegation.audit` `delegation.status` |
| B04 | local | write | `account.assign` `delegation.exercise` `delegation.issue` `delegation.revoke` `delegation.simulate` |
| B04 | private | read | `provider.offers` |
| B04 | private | write | `provider.receive` |
| B05 | public | write | `runtime.start` `runtime.stop` `runtime.restart` |
| B05 | local | read | `runtime.diagnostics` `hub.verify` |
| B05 | local | write | `runtime.align` `hub.install` `hub.rollback` |
| B05 | local | refresh | `hub.check` |
| B06 | local | read | `instance.list` |
| B06 | local | write | `instance.save` `instance.remove` |
| B06 | private | read | `runtime.launch` |
| B07 | private | read | `account.resolve` |
| B08 | public | read | `provider.list` `provider.get` `provider.presets` `model.list` |
| B08 | public | write | `provider.activate` `provider.deactivate` |
| B08 | local | read | `provider.export` `provider.history` `provider.selection` |
| B08 | local | write | `provider.save` `provider.copy` `provider.import` `provider.remove` `provider.revert` `provider.rollback` `migration.providers` `model.alias` |
| B08 | local | refresh | `provider.probe` `model.discover` |
| B08 | private | read | `provider.references` `provider.resolve` |
| B08 | private | write | `catalog.import` |
| B08 | private | refresh | `provider.discovery` |
| B09 | local | read | `proxy.history` `proxy.status` |
| B10 | local | write | `proxy.configure` |
| B10 | private | read | `gateway.validate` |
| B11 | private | read | `proxy.resolve` |
| B11 | private | write | `proxy.dispatch` `proxy.finish` `gateway.forward` `gateway.local.responses` `gateway.local.gemini` `gateway.local.chat` `gateway.local.anthropic` |
| B12 | local | read | `routing.compare` `simulation.compare` `caller.audit` `caller.list` |
| B12 | local | write | `caller.save` `caller.revoke` |
| B12 | private | read | `routing.select` `caller.check` |
| B12 | private | write | `caller.finish` `caller.reserve` |
| B13 | local | read | `mcp.check` `mcp.list` `mcp.plan` `mcp.status` `projects.export` `projects.history` `projects.list` `projects.plan` `resources.check` `resources.get` `resources.list` `resources.plan` |
| B13 | local | write | `mcp.remove` `mcp.rollback` `mcp.save` `mcp.sync` `projects.apply` `projects.import` `projects.remove` `projects.review` `projects.rollback` `projects.save` `resources.detach` `resources.install` `resources.recover` `resources.remove` `resources.rollback` `resources.save` `resources.set` |
| C09 | private | read | `gateway.filter.event` `gateway.filter.privacy` `gateway.filter.request` `telemetry.compare` `telemetry.review` |
| C10 | local | read | `telemetry.export` |
| C10 | private | read | `account.snapshot` `managed.export` `provider.snapshot` `pricing.export` `delivery.export` |
| C10 | private | write | `account.restore` `managed.restore` `provider.restore` `pricing.restore` `telemetry.restore` `delivery.restore` |
| D02 | local | read | `sessions.read` `sessions.export` `sessions.search` `sessions.storage` |
| D02 | local | write | `sessions.archive` `sessions.hide` `sessions.import` |
| D03 | local | read | `session_migration.list` `session_migration.prepare` `session_migration.socket` `session_migration.verify` |
| D03 | local | write | `session_migration.backup` `session_migration.restore` |
| D04 | local | read | `telemetry.backups` |
| D04 | local | write | `telemetry.backup` `telemetry.recover` |
| D05 | local | write | `telemetry.maintain` |
| D06 | public | read | `analysis.quota` `analysis.usage` `report.sample` `display.resolve` `model-rules.compare` `telemetry.history` `telemetry.quota` `telemetry.reconcile` `telemetry.summary` |
| D07 | local | read | `telemetry.conflicts` `telemetry.exclusions` `telemetry.sources` |
| D07 | local | write | `telemetry.retry` |
| D07 | private | read | `telemetry.destinations` `telemetry.pending` |
| D07 | private | write | `telemetry.ack` `telemetry.blocked` `telemetry.flush` `telemetry.ingest` `telemetry.observe` `telemetry.resume` |
| D08 | public | read | `pricing.quote` |
| D08 | local | read | `litellm.catalog` `litellm.compare` `price-fallback.catalog` `price-fallback.compare` `price-rules.catalog` `price-rules.compare` `pricing.list` |
| D08 | local | write | `pricing.save` `litellm.configure` `litellm.import` `litellm.unoverride` `litellm.update` `price-fallback.configure` `price-fallback.import` `price-fallback.unoverride` `price-fallback.update` `price-rules.configure` `price-rules.import` `price-rules.unoverride` `price-rules.update` `telemetry.import` `telemetry.reprice` |
| D08 | local | refresh | `litellm.refresh` `price-fallback.refresh` `price-rules.refresh` |
| E01 | public | read | `telemetry.health` |
| E03 | public | read | `quota.targets` `telemetry.quota_status` |
| E04 | public | refresh | `quota.query` `telemetry.quota_refresh` |
| E04 | private | read | `provider.balance` |
| E04 | private | refresh | `quota.balance` `quota.native` |
| E05 | public | read | `usage.collect` |
| E05 | public | refresh | `quota.collect` `telemetry.sync` |
| E05 | private | read | `runtime.transcripts` |
| E06 | local | read | `kicker.check` `lmfpd.inspect` |

## 终端提示与页面入口

下表列出基线 `apps/web/src` 中包含 Agentdrome 命令、终端或命令行提示的所有源文件。显示命令的页面中有一部分已能直接操作，例如报表帮助提供同等查询命令。其余指引需由相应工作流补齐。

| 工作流 | 旧版来源 | Web 提示或约束 |
| --- | --- | --- |
| A08 A09 | `Overview.tsx` `PairingGuide.tsx` | 两端停服并交换公开身份文件 |
| B02 B06 | `NativeLogin.tsx` `AccountTools.tsx` `native/commands.ts` | 目标终端登录，复制实例命令到本机终端 |
| B11 | `LocalProxy.tsx` `proxy/Editor.tsx` | 配置代理后另行按次启动 |
| C03 C04 C09 | `ApplicationMatrix.tsx` `proxy/Filters.tsx` | 安装可选采集器、过滤器，并按应用绑定 |
| C02 C07 C08 C10 | `Plugins.tsx` `Suites.tsx` | 索引、套件、依赖授权和整组切换 |
| C10 | `ManagedTransfers.tsx` `AccountTransfers.tsx` | 受管选择、账号库与敏感字段重新授权 |
| D01 D03 | `api.ts` `reader/Reader.tsx` | 临时访问码、原生迁移和续跑 |
| D06 D07 | `analysis/Scope.tsx` `Delivery.tsx` `DeliverySources.tsx` | 复核查询、隔离项和排除项 |
| E06 E07 | `ProbeJobs.tsx` | 只读窗口和模型探测计划 |
| F01 F02 F03 F04 | `LocalSettings.tsx` | Linux 用户服务和自启 |
| F05 F06 F07 | `FleetService.tsx` | 灰度、备份、恢复和回退 |

## 复现 W01

使用 [R01 冻结脚本](../../scripts/v03/baseline) 的输出。第一次构建需要本地缓存的 Cargo 和 npm 依赖，以及该版 Playwright 对应的 Chromium。已冻结时跳过第一行，勿清空已有目录。

```sh
./scripts/v03/baseline
python3 -B tests/framework/v03/operations.py --browser
```

省略 `--browser` 可只做清单和来源核对。使用其他冻结目录时加 `--baseline 路径`。脚本校验发行文件及清单摘要，递归读取真实 CLI 帮助，比较目标范围、命令归属、全部插件清单、受限会话和控制方向。它检查旧版终端提示是否都有对应行，不能判断任意新增文案的含义。`--browser` 通过 [Chromium 场景](../../apps/web/test/v03/baseline.mjs) 操作临时安装。所有状态、账号和供应商都是隔离样本，原生程序是无登录的替身，模拟上游只监听回环地址。浏览器不直接发送管理请求，不预置配对、插件授权或实例。场景中的重启由夹具注入。

**预期及实测。** 共 56 行工作流，81 个公开命令和 1 个内部辅助命令，10 个命令支持 `--node`。默认 29 个插件、可选 23 个、独立示例 7 个，合计 334 项能力声明，去重后公开 32、本机 127、私有 50。旧版中心、两台节点和单机均停在离线配对说明。中心通过页面添加合成账号与供应商、启用代理，模拟上游收到 0 个请求。临时登录随同端口重启失效，单机对照组记住浏览器后可恢复并自行撤销。W02 至 W15 共 14 类差距的逐项观测与构建摘要见[脱敏日志](operations-baseline.json)。此记录不包括真实客户端登录、模型调用、用户级系统服务变更或远程配对成功。
