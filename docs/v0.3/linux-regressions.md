# 0.2.1 功能的 Linux 回归索引

本页供 v0.3 的 Linux x86_64 发行复核使用。保留旧计划的全部 **56 个编号**。其中 55 项有 Linux 验收范围，X02 的 Windows 和 macOS 原生验收单独列出。表中写的是检查条件，**不记录本轮通过状态**。发行记录需另附被测提交、程序与包摘要、每组结果、失败和跳过原因。

第一列沿用 0.2.1 任务编号。末列只引用 v0.3 的 [W01 操作矩阵](operations.md#操作矩阵)，用于定位页面。例如旧任务 B02 是分项报价，矩阵 B02 是登录。页面行只核对对应操作，算法、故障和跨版本行为还要看同一行的测试。横线表示没有单独对应的矩阵行。

## 运行入口

在隔离的源码树根目录执行，使用临时 HOME、合成记录、模拟客户端和回环上游。只指定核验过的测试发行包副本，不传日常服务目录。从不含 Git 元数据的源码归档运行时，需显式设置原始提交的完整 `AGENTDROME_TEST_REVISION`。发行版四机报告带回同一提交的检出目录后，运行 `node apps/web/test/v03/acceptance/publish.mjs --release --check`。工具依赖见[工程验收](../framework/verification.md)。以下各组分别保留结果。

| 组别 | 运行方法和证据定位 |
| --- | --- |
| 独立浏览器 | 从解包的源码目录运行 [browser-regression](../../scripts/v03/browser-regression)，按[工程验收](../framework/verification.md)指定同次构建、已核验的 0.2.1 和新包。逐项记录退出码。旧版基线、四机连续操作和独立故障用例分别计数。 |
| 主套件 | `./scripts/framework test --offline --require-node --browser` 和 `./scripts/framework package --offline --browser`。前者含 Rust 与 Vitest，后者在解包后重跑集成测试。两者都由[构建脚本](../../scripts/framework)运行顶层 Python 用例、选定的 v03 用例和 [Chromium 旅程](../../apps/web/test/browser.mjs)。按文件名和用例名查日志。 |
| 界面 | 在已提交的待测版本运行 [`./scripts/v03/acceptance`](../../scripts/v03/acceptance)。它独立构建 Git HEAD，按矩阵行核对报告中的提交、摘要、`result=complete` 和空的 `missing`。分段运行和[旧版浏览器报告](acceptance.md)不能替代本轮记录。 |
| 独立客户端 | [`./scripts/check-native-example --offline`](../../scripts/check-native-example) 单独构建第三应用并验收 CLI。构建 Web 后另跑 `node apps/web/test/native-example-browser.mjs`，使用示例宿主。按 [SSH Hub 离线演练](native-hub-test.md)验证安装、升级与回退。 |
| 六组交接 | 使用配套的宿主、插件和网页。从源码根目录用 `node` 依次运行 [handoff.mjs](../../apps/web/test/v03/handoff.mjs)、[handoff-stores.mjs](../../apps/web/test/v03/handoff-stores.mjs)、[handoff-stale.mjs](../../apps/web/test/v03/handoff-stale.mjs)、[handoff-failure.mjs](../../apps/web/test/v03/handoff-failure.mjs) 和 [handoff-m03.mjs](../../apps/web/test/v03/handoff-m03.mjs)。保留账号、账本、队列的独立回读。 |
| 旧版压力与恢复 | 按[长流与大批量回归](../framework/verification.md#长流与大批量回归)单独执行表中 `stress/` 下五个脚本。流式加 `--check-limit`，升级分别核对 0.1.1 和带 `--v2-source` 的 0.2.0，冷恢复按实际提供的旧版逐个列出。 |
| 混合升级 | 按[混合版本演练](../framework/migration-rehearsal.md)运行 [migration_in_place.py](../../tests/framework/v03/migration_in_place.py) 与 [migration_mixed.py](../../tests/framework/v03/migration_mixed.py)。分别核对 M01、M02 的八项检查，注明使用的 0.1.1 和 0.2.1 版本。 |
| 并发与故障 | `python3 -B tests/framework/v03/stress.py --bin "$candidate" --rounds 100 -v`。令 `candidate` 指向配套程序目录中的宿主绝对路径。[完整入口](../../tests/framework/v03/stress.py)必须包含六路首次建账、重复投递、长流边界、撤权和崩溃。 |

主套件和旧版压力用例按需读取 `AGENTDROME_OLD_HOST`，通常指向完整 0.1.1 发行目录中的宿主绝对路径。混合升级另需 0.2.1 解包目录。少了旧程序、可选客户端或图形依赖，应将相应检查标为跳过。候选包不单独分发三个静态实现的可执行文件，差分测试由构建脚本提供同次构建的参考程序。

另核对共用入口。矩阵 A01、A06、A07 涵盖首次初始化、操作授权和确认审计，B07 涵盖仅供原生程序使用的凭据辅助入口。结合 [host.py](../../tests/framework/host.py)、[native.py](../../tests/framework/native.py) 和完整浏览器旅程核对。下表的 Python 文件相对 `tests/framework/`，网页文件相对 `apps/web/test/`。表中单列的 `v03/providers.mjs` 和 `v03/native-hub.mjs` 要另用 `node` 运行。

## P0 采集、配额、计价与运行

| 旧任务 | 应核对的结果 | 测试入口 | 矩阵行 |
| --- | --- | --- | --- |
| K01 版本与样本 | 核对 v1 读回、报价只改计价字段，旧中心暂存后补传。另查 `crates/metrics/tests/compatibility.rs`。 | [discovery.py](../../tests/framework/discovery.py)、[v03/migration_mixed.py](../../tests/framework/v03/migration_mixed.py) | — |
| K02 发现来源 | 只加第三方用量采集器即可入账，歧义来源不得自动选中。 | [discovery.py](../../tests/framework/discovery.py)、[source_permissions.py](../../tests/framework/source_permissions.py) | C03、E05 |
| K03 扫描与确认 | 按来源推进游标，停用后仍向原中心补传，丢回执可重投。 | [queue_fragments.py](../../tests/framework/queue_fragments.py)、[queue_transfer.py](../../tests/framework/queue_transfer.py) | D07、E05 |
| K04 采集器切换 | 重扫、回退时保留高修订、四项 Token 和原金额，AGY 继续入账。 | [replacement.py](../../tests/framework/replacement.py)、[collector_guard.py](../../tests/framework/collector_guard.py) | C09、D07 |
| U01 来源发现 | 核对默认、归档、压缩和受管目录，适配器停用后保留可见范围。 | [managed_usage.py](../../tests/framework/managed_usage.py)、[usage_attribution.py](../../tests/framework/usage_attribution.py) | E05 |
| U02 历史归属 | 切换账号、改名、复制及具名实例歧义均不得重写历史身份。 | [usage_attribution.py](../../tests/framework/usage_attribution.py)、[managed_instances.py](../../tests/framework/managed_instances.py) | B03、D06 |
| U03 请求元数据 | 区分请求与响应档位，流中断或无用量时保留未知值。 | [usage_attribution.py](../../tests/framework/usage_attribution.py)、[gateway_measurements.py](../../tests/framework/gateway_measurements.py)、[network.py](../../tests/framework/network.py)、[extra_ingest.py](../../tests/framework/extra_ingest.py) | D06 |
| U04 跨渠道核账 | 会话与网关分账，仅唯一且同范围的响应引用可关联。另查 `plugins/telemetry/src/tests/queries.rs`。 | [migration.py](../../tests/framework/migration.py)、[proxy-browser.mjs](../../apps/web/test/proxy-browser.mjs) | D06、D07 |
| U05 扫描恢复 | 核对分段复查、过期预演、冲突保留和坏来源隔离。 | [review_pages.py](../../tests/framework/review_pages.py)、[schedule_isolation.py](../../tests/framework/schedule_isolation.py)、[stress/collector.py](../../tests/framework/stress/collector.py) | D07、E01 |
| Q01 额度目标 | 核对单项、批量和当前登录目标，失效修订不能跟随新绑定。 | [local_quota.py](../../tests/framework/local_quota.py)、[quota_targets.py](../../tests/framework/quota_targets.py) | E03、E04 |
| Q02 查询实现 | 模拟授权过期、限流和中途换绑，托管余额只在保管端查询。 | [quota_targets.py](../../tests/framework/quota_targets.py)、[periodic_quota.py](../../tests/framework/periodic_quota.py) | B03、E04 |
| Q03 批量与历史 | 核对失败与上次成功、离线重投和旧样本。按已核实额度池去重。 | [quota_refresh.py](../../tests/framework/quota_refresh.py)、[periodic_quota.py](../../tests/framework/periodic_quota.py)、[analysis.py](../../tests/framework/analysis.py) | E03、E04 |
| Q04 多机额度面板 | 对照 CLI 目标和页面筛选、窗口、单位、重置及数据新鲜度。 | [local_quota.py](../../tests/framework/local_quota.py)、[quota-browser.mjs](../../apps/web/test/quota-browser.mjs) | E03、E04 |
| B01 离线价目表 | 核对种子、缓存、损坏更新回退、手工覆盖和反向交接。 | [pricing.py](../../tests/framework/pricing.py)、[pricing_transfer.py](../../tests/framework/pricing_transfer.py) | D08 |
| B02 分项报价 | 核对长上下文、缓存读写、档位价与倍率只用一次。详测见 `plugins/pricing/src/quote/tests.rs`。 | [pricing.py](../../tests/framework/pricing.py)、[analysis.py](../../tests/framework/analysis.py) | D08 |
| B03 补价与明细 | 对照严格未知与基础价回退，预览后只补缺价，保留明确零价。 | [pricing.py](../../tests/framework/pricing.py)、[replacement.py](../../tests/framework/replacement.py) | D06、D08 |
| L01 本机采集设置 | 分别核对用量与配额开关、环境覆盖、暂停恢复和只读刷新。 | [local.py](../../tests/framework/local.py)、[collection_jobs.py](../../tests/framework/collection_jobs.py)、[managed_usage.py](../../tests/framework/managed_usage.py) | E01、E02 |
| L02 服务与登录 | 用模拟服务管理器核对安装、启停、卸载保留数据，以及浏览器重启与撤销。 | [local.py](../../tests/framework/local.py)、[fleet_service.py](../../tests/framework/fleet_service.py) | A02、A03、F01–F04 |
| L03 机群总览 | 区分离线历史和在线观测，核对身份、节点版本与授权范围。 | [local_fleet.py](../../tests/framework/local_fleet.py)、[fleet_service.py](../../tests/framework/fleet_service.py)、[fleet-browser.mjs](../../apps/web/test/fleet-browser.mjs) | A04、B01、F01 |
| L04 旧数据迁入 | 核对 Auth Hub、Cockpit 摘要和 CC Switch 目录。重叠明细、日汇总及配额迁入后重复导入不翻倍。 | [identity_import.py](../../tests/framework/identity_import.py)、[migration.py](../../tests/framework/migration.py)、[ledger_backup.py](../../tests/framework/ledger_backup.py) | B08、D06、D08 |

## P1 扩展、分析、网关与运维

| 旧任务 | 应核对的结果 | 测试入口 | 矩阵行 |
| --- | --- | --- | --- |
| E01 套件管理 | 升级保留显式选择，移除时保留共享成员并展示依赖。 | [suites.py](../../tests/framework/suites.py)、[host.py](../../tests/framework/host.py) | C06、C07 |
| E02 声明式视图 | 安装卡片、图表、表格和详情，切换或卸载看板后采集与历史仍独立。 | [local_views.py](../../tests/framework/local_views.py)、[analysis-browser.mjs](../../apps/web/test/analysis-browser.mjs)、[navigation-browser.mjs](../../apps/web/test/navigation-browser.mjs) | A10、D06 |
| E03 状态组交接 | 核对六组快照、回读、过期审批、故障回退和切换后新增记录。另跑六组交接。 | [account_transfer.py](../../tests/framework/account_transfer.py)、[managed_transfer.py](../../tests/framework/managed_transfer.py)、[provider_transfer.py](../../tests/framework/provider_transfer.py)、[pricing_transfer.py](../../tests/framework/pricing_transfer.py)、[queue_transfer.py](../../tests/framework/queue_transfer.py)、[telemetry.py](../../tests/framework/telemetry.py) | C10 |
| E04 版本与诊断 | 不兼容、损坏包、同名保留、缺授权和回退时核对绑定与原数据。 | [versions.py](../../tests/framework/versions.py)、[name_conflict.py](../../tests/framework/name_conflict.py)、[v03/source.py](../../tests/framework/v03/source.py) | C01、C04、C05 |
| D01 统计查询 | 同一时区按小时、日、周、月和组合条件核对总数、明细与汇总。 | [analysis.py](../../tests/framework/analysis.py)、[desktop.py](../../tests/framework/desktop.py) | D06 |
| D02 用量看板 | 核对趋势、排行、热力图、缓存及钻取条件，分页不得改变总计。 | [analysis.py](../../tests/framework/analysis.py)、[analysis-browser.mjs](../../apps/web/test/analysis-browser.mjs) | D06 |
| D03 额度周期 | 覆盖重置边界、迟到和失败观测。缺样本时不预测，另查 `plugins/analysis/src/quota/tests.rs`。 | [analysis.py](../../tests/framework/analysis.py)、[analysis-browser.mjs](../../apps/web/test/analysis-browser.mjs) | D06、E03 |
| D04 性能分析 | 区分零与缺测，验证延迟、首 Token、输出间隔分母和样本覆盖率。 | [analysis.py](../../tests/framework/analysis.py)、[analysis-browser.mjs](../../apps/web/test/analysis-browser.mjs) | D06 |
| D05 展示规则 | 切换别名、隐藏和分类后原快照、定价模型与费用不变。 | [analysis.py](../../tests/framework/analysis.py)、[analysis-browser.mjs](../../apps/web/test/analysis-browser.mjs) | D06 |
| D06 数据维护 | 核对冲突重试、备份合并、按日压缩和旧投递不复活已清理记录。 | [local_delivery.py](../../tests/framework/local_delivery.py)、[ledger_backup.py](../../tests/framework/ledger_backup.py)、[ledger_retention.py](../../tests/framework/ledger_retention.py)、[stress/retention.py](../../tests/framework/stress/retention.py) | D04、D05、D07 |
| G01 供应商配置 | 核对导入导出、差异、备份、回读和撤销，保留无关配置。 | [provider_tools.py](../../tests/framework/provider_tools.py)、[native.py](../../tests/framework/native.py)、[migration.py](../../tests/framework/migration.py) | B08 |
| G02 模型目录 | 模型发现保留供应商协议、原始 ID 与别名，不随重定向发送凭据。 | [provider_tools.py](../../tests/framework/provider_tools.py)、[v03/providers.mjs](../../apps/web/test/v03/providers.mjs) | B08 |
| G03 本机代理 | 四种协议核对 JSON、工具、SSE、取消和失败计量，拒绝未授权转发。 | [local_proxy.py](../../tests/framework/local_proxy.py)、[gateway_protocols.py](../../tests/framework/gateway_protocols.py)、[network.py](../../tests/framework/network.py) | B09–B11 |
| G04 路由策略 | 对照固定、有序和权重策略，核对授权、粘性、熔断和可重试边界。 | [v03/fixed.py](../../tests/framework/v03/fixed.py)、[routing_balance.py](../../tests/framework/routing_balance.py)、[routing_dispatch.py](../../tests/framework/routing_dispatch.py) | B09、B10、C09 |
| G05 调用方预算 | 逐次核对并发、预算、撤权、预留释放与重启后的审计。 | [callers.py](../../tests/framework/callers.py)、[routing_dispatch.py](../../tests/framework/routing_dispatch.py)、[callers-browser.mjs](../../apps/web/test/callers-browser.mjs) | B12 |
| G06 网关过滤 | 逐阶段批准原文访问，核对顺序、超时、断流不重发、计量及第 4097 块拦截。 | [gateway_filters.py](../../tests/framework/gateway_filters.py)、[stress/gateway_filter_stream.py](../../tests/framework/stress/gateway_filter_stream.py)、[v03/stress.py](../../tests/framework/v03/stress.py) | B10、C08、C09 |
| N01 账号与实例 | 验证分组、启动目录和参数，区分配置选择、当前桌面和可核实登录。 | [managed_instances.py](../../tests/framework/managed_instances.py)、[login_verification.py](../../tests/framework/login_verification.py) | B01、B03、B06 |
| N02 原生诊断 | 只读检查不得启动登录或更新。用本地测试包核对 Hub 运行版、安装版及回退。 | [local_native.py](../../tests/framework/local_native.py)、[local_alignment.py](../../tests/framework/local_alignment.py)、[v03/native-hub.mjs](../../apps/web/test/v03/native-hub.mjs) | B05 |
| N03 分配与拓扑 | 批量分配须原子生效，撤权或过期后拒绝新请求并保留审计。 | [assignment_topology.py](../../tests/framework/assignment_topology.py)、[network.py](../../tests/framework/network.py) | B04 |
| N04 登录与委托 | 分别核实默认和受管登录。委托只验虚构提供方的受众、期限、撤销及断线。 | [login_verification.py](../../tests/framework/login_verification.py)、[delegation.py](../../tests/framework/delegation.py)、[login-review-browser.mjs](../../apps/web/test/login-review-browser.mjs) | B02、B04 |
| N05 节点运维 | 核对配对、能力差异、升级重试与冷恢复。另跑新旧节点混合演练。 | [pair_review.py](../../tests/framework/pair_review.py)、[node_rollout.py](../../tests/framework/node_rollout.py)、[node_recovery.py](../../tests/framework/node_recovery.py)、[stress/upgrade.py](../../tests/framework/stress/upgrade.py)、[stress/recovery.py](../../tests/framework/stress/recovery.py) | A08、A09、F01–F07 |
| N06 账号选择 | 核对手选、额度阈值和健康优先策略。建议只看匹配的新鲜本机样本，不改变当前任务。 | [managed_instances.py](../../tests/framework/managed_instances.py)、[instances.test.tsx](../../apps/web/test/instances.test.tsx) | B03 |
| A01 调度与通知 | 核对周期与来源变化、去重、退避、暂停和通知重置。浏览器通知依赖已打开的控制台。 | [collection_jobs.py](../../tests/framework/collection_jobs.py)、[schedule_isolation.py](../../tests/framework/schedule_isolation.py)、[local-browser.mjs](../../apps/web/test/local-browser.mjs) | E01、E02、E08 |
| A02 窗口与指纹检查 | 对照两个只读实现。用模拟客户端核对独立授权、成本预扣、重启和重复窗口。 | [v03/checks.py](../../tests/framework/v03/checks.py)、[probe_identity.py](../../tests/framework/probe_identity.py)、[probes.py](../../tests/framework/probes.py)、[probes-browser.mjs](../../apps/web/test/probes-browser.mjs) | E06、E07 |

## P2 项目、会话与平台

| 旧任务 | 应核对的结果 | 测试入口 | 矩阵行 |
| --- | --- | --- | --- |
| W01 MCP | 验证本机引用、目标覆盖、冲突和回退。仅做静态检查，不连接远程 MCP。 | [mcp.py](../../tests/framework/mcp.py)、[projects.py](../../tests/framework/projects.py) | B13 |
| W02 技能与提示词 | 核对本地与已核验来源、版本、单文件差异和手改保护。 | [resources.py](../../tests/framework/resources.py)、[projects-browser.mjs](../../apps/web/test/projects-browser.mjs) | B13 |
| W03 项目组合 | 核对继承、跨机选择、引用失效、丢回执与逐项恢复。 | [projects.py](../../tests/framework/projects.py)、[projects-browser.mjs](../../apps/web/test/projects-browser.mjs) | B13 |
| W04 阅读与检索 | 核对本机临时授权、撤销、搜索、导出回导和可撤销分类，清理只预览。 | [library.py](../../tests/framework/library.py)、[session_reader.py](../../tests/framework/session_reader.py)、[reader/browser.mjs](../../apps/web/test/reader/browser.mjs) | D01、D02 |
| W05 迁移与续跑 | 合成 SQLite 和未压缩 JSONL 核对父子分支、映射、备份恢复及重启后显式续跑。 | [session_migration.py](../../tests/framework/session_migration.py)、[session_resume.py](../../tests/framework/session_resume.py) | D03 |
| X01 原生适配 | 默认构建拒绝未登记应用。另构建第三客户端，核对错登、激活和授权启动。 | [native_catalog.py](../../tests/framework/native_catalog.py)、[native_example.py](../../tests/framework/native_example.py)、[native-example-browser.mjs](../../apps/web/test/native-example-browser.mjs) | A05、B02、B06 |
| X02 Windows 与 macOS | **不纳入 Linux 原生验收**。Linux 可检查路径和诊断包格式，不能据此确认原生凭据、IPC 或用户服务。 | [platforms.py](../../tests/framework/platforms.py)、[diagnostic_bundle.py](../../tests/framework/diagnostic_bundle.py) | — |
| X03 桌面摘要 | Linux 核对 CLI 合计、限时共享、托盘、通知、切换和关闭后宿主仍运行。 | [desktop.py](../../tests/framework/desktop.py)、[desktop_bridge.py](../../tests/framework/desktop_bridge.py)、[desktop_switch.py](../../tests/framework/desktop_switch.py) | — |
| X04 隔离视图 | 核对匿名拓扑、限时同意、移动布局、沙箱、离线及撤权后退出。 | [custom-topology-browser.mjs](../../apps/web/test/custom-topology-browser.mjs) | A10、B04 |

## P3 更多来源与插件

| 旧任务 | 应核对的结果 | 测试入口 | 矩阵行 |
| --- | --- | --- | --- |
| F01 可选用量来源 | 逐项启停 Claude Code、Gemini CLI、OpenCode、Pi、Grok Build，核对重扫和补传。采集不附带其他授权。 | [extra_usage.py](../../tests/framework/extra_usage.py)、[extra_selection.py](../../tests/framework/extra_selection.py)、[extra_ingest.py](../../tests/framework/extra_ingest.py)、[source_permissions.py](../../tests/framework/source_permissions.py) | C03、C04、E05 |
| F02 离线路由模拟 | 用同批合成请求核对固定、有序与自适应策略的选择、费用和未知项，保持绑定不变。 | [simulation.py](../../tests/framework/simulation.py)、[simulation-browser.mjs](../../apps/web/test/simulation-browser.mjs) | B12 |
| F03 插件开发与分发 | 对照 Rust 和 Python 契约，核对静态目录、摘要、授信、默认停用及独立授权。 | [plugin_catalog.py](../../tests/framework/plugin_catalog.py)、[v03/rust_sdk.py](../../tests/framework/v03/rust_sdk.py) | C02、C03、C08 |

## 旧版联合验收的复核顺序

下表按旧计划末尾的八个场景核对跨项结果。分开运行的用例应分别留证，避免将各自的临时节点误作同一个连续现场。

| 场景 | 关联任务与检查点 |
| --- | --- |
| P0 单机 | U01、L01、B01。看 `managed_usage.py` 的两应用用例，复扫新增为零，配额关闭时无观测，另核离线价目表。 |
| P0 多机 | K02、K03。定位 `queue_transfer.py` 的 `test_two_nodes_and_lost_receipt_after_queue_swap_and_uninstall`，检查另一节点先出队、失联命令没有重放、原中心最终每节点一条。 |
| P0 替换 | K04、E03。[collector_continuity.py](../../tests/framework/collector_continuity.py) 在同一节点仅更换 Codex 采集器，验证 AGY 继续采集，账本回读失败后原绑定、逐行修订与金额不变，两个应用都能继续增写。 |
| P0 归属 | U02、Q02、Q03。[quota_continuity.py](../../tests/framework/quota_continuity.py) 切换两个账号和供应商，核对晚到响应、429 后的最近成功值及中心按来源节点汇总。 |
| P0 迁入 | L04、D06。检查重叠快照、重复导入、同一时区的总计与未知项，另验增量备份恢复。 |
| P1 路由 | G03–G06。`routing_dispatch.py` 区分未提交、明确拒绝、已扣费、结果未知、首块后断流与途中撤权，逐次核对模拟上游调用数。 |
| P1 展示 | E02、D01、D02。用 `analysis-browser.mjs` 对照同条件查询与页面合计，核对实际只读调用清单，卸载后复查账本。 |
| P2 与 P3 | F01。用 `source_permissions.py` 撤销私有读取后停用来源，等另一来源完成调度，再查回调次数、原账号和历史。 |

## 仍需单独记录的边界

- **归属切换的时序。** 宿主串行处理 CLI 写操作。联合场景以 CLI 预先生成第二份选择，在余额请求发出后、应答前由独立夹具原子切换。账号、供应商、受管合成客户端和中心汇总由实际宿主处理。
- **图形与原生条件。** X03 的图形检查需要 GTK 3、PyGObject、Tk、Xvfb、xauth 和私有 D-Bus。N02 的 Hub 演练需要能创建网络命名空间的 Bubblewrap 和离线构建依赖。可选的[客户端离线契约](../../tests/framework/v03/native_contract.py)需要本地安装的相应程序。以上条件缺失时，保留对应范围的空缺。
- **现场范围。** 临时节点不覆盖真实账号登录、生产计费、远端 MCP、实际系统服务注册和用户桌面。N04 的委托仅限[本机演练](../../plugins/delegation/README.md)，X02 的实机验证见[原生节点说明](../framework/native-builds.md)。
