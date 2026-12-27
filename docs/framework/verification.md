# 工程验收

以下命令在源码仓库根目录运行。发行包提供可直接执行的宿主和插件，使用时无需编译 Rust 或运行 Node.js。Python 示例需要 Python 3。

## 本地复现

准备 Rust 1.90+ 和 rustfmt、Clippy，C/C++ 工具链、CMake，Python 3.10+，Node.js 22.12+ 或 24 和 npm。打包还需 GNU sha256sum 以及支持 `tarfile.data_filter` 的 Python，例如 Python 3.12。Chromium 测试需要与锁文件中 Playwright 匹配的浏览器及其系统依赖。

```bash
./scripts/framework architecture
cargo fetch --locked
./scripts/framework portable
./scripts/framework build
(cd apps/web && npx playwright install chromium)
./scripts/framework test --browser
./scripts/framework package --browser
./scripts/framework source
```

- `architecture` 用 Cargo 元数据检查工作区依赖方向，检查协议、核心、SDK、传输源文件中的固定产品名和已知业务能力前缀。检查范围见[架构分层](architecture.md)，不能替代语义审查。
- `build` 使用 Cargo.lock 和 package-lock.json 生成工作区所有可执行程序、完成 TypeScript 检查和生产网页构建。npm ci 会重建前端 node_modules。
- `test` 依次执行架构检查、格式、Clippy（警告视为失败）、Rust 测试、构建、Vitest 与 Python 集成测试。加 `--browser` 后再用 Chromium 运行界面工作流。截图位于 `target/verification/web-*.png`。
- `package` 重新构建 release 和网页，按 Cargo 元数据收录工作区所有二进制目标（含可选实现），另带网页、手册和指定示例。构建脚本核对链接和校验值，再从临时目录解压，使用其中的程序与网页重跑集成测试。通过后才在 `dist/` 生成 tar.gz 和外部 SHA-256 校验文件。打包前仍应执行 `test`。
- `source` 单独打包 Rust 工作区、前端、依赖锁文件、构建脚本、示例、测试与文档。源码包去掉旧脚本和仓库历史，解压后可直接在新目录执行同一组命令。离线构建仍需 Cargo 和 npm 缓存。
- `portable` 在当前平台运行 `cargo check --locked --workspace --all-targets`，再调用 `scripts/check-platforms graph` 离线核对 Windows MSVC x64 和 macOS ARM64 的宿主、平台库及插件依赖。仅有 Linux 依赖缓存时，请先联网执行上面的 `cargo fetch --locked` 预取各目标依赖。缓存完整时可省略。此步骤不编译或运行其他平台的程序。目标构建与实机验收请按[平台指南](platforms.md)分开执行。
- 依赖已缓存后，所有命令均可附加 `--offline` 限制 Cargo 和 npm 使用本机缓存。浏览器须事先安装。网络集成测试仍需创建回环 TCP 与 Unix 套接字。

`test` 和 `package` 自动运行 `tests/framework/` 顶层除 `support.py` 外的所有 Python 脚本，以及同步隔离和替代账本用例。`source` 与 `package` 都收录 `CONTEXT.md`、`docs/framework/*.md`、`docs/adr/*.md`、`plugins/*/README.md` 和网页说明，并检查包内相对链接。二进制包不含完整源码与测试，手册中指向源码的路径用作定位。

## 审查和回归范围

| 入口 | 核验内容 |
| --- | --- |
| `tests/framework/host.py` | 进程插件发现、授权、禁用与修复，组合绑定，角色变更，单写入者，预览和审计，控制台鉴权，独立密钥文件 |
| `tests/framework/library.py`、`session_reader.py` | [会话阅读](../../plugins/reader/README.md)的本机访问边界、临时授权、撤销、检索、归档、导入导出、存储预览与用量隔离。只使用合成日志。 |
| `tests/framework/session_migration.py`、`session_resume.py` | [离线迁移](../../plugins/session-migration/README.md)核对合成 SQLite、父子关系、项目与供应商映射、回读校验、已有目录保护、独立授权、终端互斥和重启后交互启动。客户端及 Socket 服务均为模拟。 |
| `tests/framework/mcp.py`、`resources.py` | Linux 两款默认客户端的 [MCP](../../plugins/mcp/README.md) 和 [Markdown 模板](../../plugins/resources/README.md)变更预演、手改保护、按项回退、来源核对、写入中断。未启动客户端或连接 MCP 服务。 |
| `tests/framework/projects.py` | 全局与[项目组合](../../plugins/projects/README.md)、授权变动、工作区目录替换、跨机引用、本机对应项、丢失回执、恢复与逐项回读 |
| `tests/framework/simulation.py` | [离线路由比较](../../plugins/routing/SIMULATION.md)核对固定与有序插件结果、自适应额度判断、缺价项和最大请求批次。模拟不会发送模型请求或改变实际绑定。 |
| `tests/framework/callers.py`、`plugins/callers/src/tests.rs` | 本机调用方的供应商版本、撤权、预算、并发、重复尝试、重启与审计 |
| `tests/framework/native.py` | 模拟客户端和 Unix socket，进程生命周期、原生登录配置隔离、配额、供应商修订与切换 |
| `tests/framework/probe_identity.py`、`checks.py`、`probes.py` | [本机模型探测](probes.md)的身份与路由核验、只读检查、计划确认、跨进程去重、断连、撤销与预扣。使用模拟程序，不调用模型。 |
| `tests/framework/managed_usage.py` | 默认目录与独立账号、Gemini 供应商目录的会话合并、重复日志、增量游标及适配器恢复 |
| `tests/framework/node_rollout.py` | [本机分批升级](node-rollout.md)、用户服务故障重试、预览失效、恢复后回退和批次记录 |
| `tests/framework/node_recovery.py` | [停机加密备份和恢复](node-recovery.md)、一致快照、旧会话清理和损坏状态拒绝 |
| `tests/framework/fleet_service.py` | [服务健康和升级记录](node-health.md)、中心权限、离线快照、旧版和损坏记录 |
| `tests/framework/account_transfer.py` | [本机账号库交接](account-transfer.md)、独立密钥、旧表单失效、撤权、分页中断、读回异常和反向回退 |
| `tests/framework/identity_import.py` | Auth Hub 和 Cockpit 摘要快照、过滤、待补录状态、已删除身份、拒绝详情与视图 |
| `tests/framework/network.py` | 一中心双节点的授权、确认与账本隔离，真宿主双向 TLS、离线写入和补传、撤权、合成流响应和账本恢复 |
| `crates/transport/src/wire/tests.rs` | 共享连接上的突发分块顺序、消费停顿、单流取消、并发控制、断线结果与帧大小限制 |
| `tests/framework/telemetry.py` | 首次批量入账和增量复查、账本双向替换、目标回读不一致、切换期间读取、旧中心队列、历史去重和定价 |
| `tests/framework/schedule_isolation.py`、`plugins/telemetry/src/tests/mod.rs` | 阻塞一个用量来源时，同一应用的配额及另一应用的用量仍可独立入账。六个连接同时打开全新或已有的账本，核对首批写入和重复投递。 |
| `plugins/sync/tests/isolated.py` | 本机批次计量、独立进度、响应等级定价、会话与网关分账 |
| `examples/alternate-telemetry/test_roundtrip.py` | Rust 与 Python 账本多页双向搬迁和并发写入 |
| `apps/web/test/browser.mjs` | 在两个独立宿主上用 Chromium 实际操作节点、账号、插件、路由、网关计量以及 360px 和 390px 宽度的字段重排 |

集成测试使用临时数据目录、合成凭据和本机模拟上游。无需设置真实模型密钥或登录旧服务。测试运行时不应把家目录替换为日常账号目录。测试和包内示例均不会自动导入旧工具的数据。

### 0.2 新增验收

多数场景同时使用 CLI 与多个真实插件进程。`tests/framework/` 下的 Python 脚本用 `--bin` 指定本次构建的宿主，工作区一次构建全部插件。对照结果时区分临时服务、旧版宿主、客户端替身和真实上游。

| 要核对的行为 | 主要用例 |
| --- | --- |
| [导航清单与布局](navigation.md)、同一目标的能力绑定、分组停用恢复、拖拽、手机端和跨标签页编辑 | `apps/web/test/navigation.test.ts`、`navigation-browser.mjs`、`crates/contracts/src/navigation.rs` |
| [匿名拓扑图](../../examples/topology-view/README.md)的用户同意、刷新时限、沙箱、移动布局和撤权 | `apps/web/test/custom-topology.test.tsx`、`custom-topology-browser.mjs`，随浏览器验收单独运行 |
| 本机登录核实、授权失效与短期委托演练 | `login_verification.py`、`quota_targets.py`、`delegation.py`、`apps/web/test/login-review-browser.mjs`、`delegation-browser.mjs`。委托只使用虚构提供方 |
| [原生发布包](native-builds.md)的解包启动、模拟 CLI、双节点离线补传与重启 | `tests/ci/test_native_node.py`、`native_clients.py`、`test_diagnostic_cli.py`、`test_native_package.py` 和 `test_node_package.py` |
| 用解压包和已初始化的临时节点预览用户服务，复核清单和预演前后的状态 | `tests/ci/windows_service_preview.py` 查询临时节点的任务，`tests/ci/macos_service_preview.py` 模拟未装入的 LaunchAgent，两端均不执行安装 |
| Windows 托盘、macOS 菜单栏、用户服务安装与回退规则 | `desktop_windows.py`、`macos/desktop.py`、`tests/windows-service.ps1`、`macos/service.py`，不安装真实登录项、不向真实用户发通知 |
| 无客户端第三方来源、断网补传、丢确认、原中心指纹和多节点隔离 | `pair_review.py`、`discovery.py`、`queue_transfer.py`、`network.py`、`gateway_measurements.py` |
| 只安装一个外部用量来源，授权私有查询、周期入账、撤权并停用，核对原账号及历史不变 | `source_permissions.py`。使用合成插件，在另一来源经过下一次调度后检查没有新增回调 |
| [五种可选来源](../../plugins/usage/README.md)、按应用启停与切换、跨批修订、计价边界、重复投递与停用后查询 | `extra_usage.py`、`extra_selection.py`、`extra_ingest.py`、`plugins/usage/src/extra/tests.rs` |
| 替换和回退 Codex 采集器时 AGY 继续入账，过期预演失效，原价、未知数和修订不变 | `replacement.py` |
| 新旧扫描代际、分段核对、重复别名、冲突和暂存恢复 | `review_pages.py`、`collector_guard.py`、`queue_fragments.py` |
| 归属、改名、目标修订、限流、同池去重、批量查询、周期额度更新和离线失败补传 | `usage_attribution.py`、`quota_targets.py`、`quota_refresh.py`、`periodic_quota.py`、`local_quota.py` |
| 估价、离线目录、展示与计价隔离、旧快照和合并恢复 | `pricing.py`、`pricing_transfer.py`、`analysis.py`、`identity_import.py`、`ledger_backup.py` |
| 用户服务、授权浏览器、离线总览、任务退避、投递和展示 | `local.py`、`local_fleet.py`、`collection_jobs.py`、`schedule_isolation.py`、`local_delivery.py`、`local_views.py` |
| Linux [桌面摘要](desktop.md)、托盘、通知、服务断开重连和 CLI 对账 | `desktop.py`，图形用例需 GTK 3、Xvfb、xauth 和私有 D-Bus |
| Windows、macOS 独立小窗、专用授权和压缩包 | `desktop_remote.py` 在原生 CI 使用隔离回环端口，无需 WSL。真实桌面外观另验 |
| 摘要桥、本机与中心汇总、撤销、身份变化及切换连接 | `desktop_bridge.py` 启动临时中心和节点，图形回归需 Tk 和 Xvfb |
| Windows 任务栏读取指定 WSL 节点的摘要，检查超时、过期、跨日清空和退出 | `taskbar.py`，模拟 WSL 传输并启动临时 Linux 节点，图形回归需 Tk 和 Xvfb。Windows 实机另行验收 |
| 受管配置、分配撤权、登录、版本校验和配置对齐 | `provider_tools.py`、`managed_instances.py`、`assignment_topology.py`、`login_verification.py`、`local_native.py`、`local_alignment.py` |
| 原生账号、协议与程序的适配范围，第三种应用的隔离登录、身份核实及供应商激活 | `native_catalog.py`、`native_example.py`。默认构建检查拒绝未登记的应用，另运行 `./scripts/check-native-example --offline` 验证显式开启的独立构建 |
| [平台诊断与跨目标验收](platforms.md)、状态目录候选和只读检查、旧目录冲突、主机操作限制与插件声明 | `tests/framework/platforms.py`、`crates/platform/src/state/tests.rs`、`scripts/check-platforms`。在对应系统运行 `smoke`，分别记录依赖图、编译、链接和实机运行结果 |
| [独立诊断包](platforms.md#构建只读诊断包)的目标架构、开发路径、归档回读及清单 | `tests/framework/diagnostic_bundle.py` 使用合成 PE 和 Mach-O，真实工具链另跑 `scripts/check-platforms diagnostics` |
| [受管组迁移](managed-transfer.md)与反向回读，权限变化、缺失清单、中断、默认与具名实例、来源索引 | `managed_transfer.py`、`managed_usage.py`、`usage_attribution.py` |
| [账本维护](ledger-retention.md)的压缩、晚到投递、混合来源、重扫、拒绝旧写入者及备份冲突 | `ledger_retention.py`、`ledger_backup.py`、`collector_guard.py`、`plugins/telemetry/src/tests/retention/coverage.rs` |
| [本机代理](local-proxy.md)的四种协议、流式取消、临时凭据、外部适配器与本机补记 | `gateway_protocols.py`、`local_proxy.py` |
| [原文处理阶段](local-proxy.md#选择原文处理阶段)的独立授权、默认关闭、顺序、字段限制、拒绝、超时和断流计量 | `gateway_filters.py`、`plugins/filters/tests/process.rs`、`plugins/gateway/src/filters/tests.rs`、`plugins/gateway/src/response/events/tests.rs`、`crates/core/src/execute/callbacks.rs` |
| 固定默认、顺序与权重策略、双上游拒绝与断流、逐次预留、重启收尾与去重 | `routing.py`、`routing_dispatch.py`、`callers.py`、`plugins/gateway/src/bin/agentdrome-proxy/tests.rs`、`plugins/callers/src/tests.rs` |
| [合成请求离线对照](../../plugins/routing/SIMULATION.md)、逐次选路、费用与未知项核对 | `simulation.py`、`apps/web/test/simulation.test.ts`、`apps/web/test/simulation-browser.mjs` |
| 跨版本同名冲突、升级回退、套件引用与供应商迁移 | `name_conflict.py`、`versions.py`、`suites.py`、`provider_transfer.py` |
| [自建索引](plugins.md#从自建本机索引安装)的静态发现、依赖与绑定变化、摘要校验、默认禁用和跨语言契约 | `plugin_catalog.py`、`examples/minimal/verify.py` |
| 浏览器逐项核对 CLI、导入补价、视图替换、备份、重启与移动端 | `apps/web/test/browser.mjs` 及同目录的 `*-browser.mjs` |

### 长流与大批量回归

以下脚本收录进源码包，需要单独执行。网关长流测试可直接使用本机完整构建的宿主及同目录的示例处理器，无需旧版程序或真实凭据。测试使用临时 HOME、独立账本和回环上游。

```sh
python3 -B tests/framework/stress/gateway_filter_stream.py --bin "$PWD/target/debug/agentdrome"
```

`gateway_filter_stream.py` 分别在不启用过滤、只处理请求和隐私、再加事件处理时发送相同的 262 块 SSE。它逐字节核对内容、顺序和边界，报告首块延迟与整条流的处理速度，并核对本机路由记录和计费。第 4 次请求在完整终态后附加无效事件，客户端应断流。四次合成请求各计量一次，每次 12 个输入和 260 个输出 Token。按每百万输入 Token 1 美元、输出 Token 3 美元计算，每次费用为 0.000792 美元。

要验证事件次数上限，建议用同一份 release 构建加 `--check-limit`。这还会发送第 5 次请求。前 4096 个心跳块全部通过，第 4097 块包含终态用量，网关保留该次计量并中断传输，客户端不能收到该块。每块都要核对外装程序摘要和启动进程，调试程序的大小及机器负载会显著影响结果。上游请求限时 570 秒，宿主整次流式调用限时 600 秒，可能在达到次数上限前超时。请用与部署一致的构建评估吞吐量。

```sh
CARGO_BUILD_JOBS=5 python3 -B scripts/distribution.py build --release --offline
python3 -B tests/framework/stress/gateway_filter_stream.py --bin "$PWD/target/release/agentdrome" --check-limit
```

另有采集、维护和升级回归。旧版兼容用例需要完整的 0.1.1 发行目录。将 `AGENTDROME_OLD_HOST` 设为其中宿主的绝对路径，保留相邻插件。未提供时依赖该程序的用例会跳过。

```sh
export AGENTDROME_OLD_HOST="$PWD/dist/agentdrome-0.1.1-x86_64-unknown-linux-gnu/agentdrome"
./scripts/framework test --offline --browser
python3 -B tests/framework/stress/collector.py --bin "$PWD/target/debug/agentdrome"
python3 -B tests/framework/stress/retention.py --bin "$PWD/target/debug/agentdrome"
python3 -B tests/framework/stress/upgrade.py --bin "$PWD/target/debug/agentdrome"
AGENTDROME_OLD_HOST="$PWD/dist/agentdrome-0.2.0-x86_64-unknown-linux-gnu/agentdrome" \
  python3 -B tests/framework/stress/upgrade.py --v2-source --bin "$PWD/target/debug/agentdrome"
python3 -B tests/framework/stress/recovery.py --bin "$PWD/target/debug/agentdrome" \
  --old-bin "$PWD/dist/agentdrome-0.1.0-x86_64-unknown-linux-gnu/agentdrome" \
  --old-bin "$PWD/dist/agentdrome-0.2.0-x86_64-unknown-linux-gnu/agentdrome"
```

- `collector.py` 对 40,001 条记录分段预演、重启、独立复核，再做两次重扫，确认请求数和费用不变。
- `retention.py` 先确认 50,001 条超限会整体拒绝，再按两天分别压缩并重启，核对汇总不变、明细清空和快照版本。
- `upgrade.py` 用运行中的 0.1.1 核对升级前的查询命令，停机后对比新旧程序导出的节点 ID 和证书指纹。另让两台旧节点离线积压，先升级中心，再逐台升级节点。逐行核对旧批次、金额和配额，检查新记录的 v2 元数据和报价，最终中心应有 8 条请求。
- 有完整 0.2.0 发行目录时，再用 `--v2-source` 运行同一流程。此时旧队列应已包含 v2 元数据和报价，检查中心收到的内容与节点升级前一致，重启重扫后仍然保留。
- `recovery.py` 给每个版本的中心和节点建立临时目录、配对和私有数据。用新版加密备份，在隔离目录分别用原版和新版打开恢复结果。可省略缺少的旧版对应的 `--old-bin`。

## 上线前仍需核对

1. 对照目标机器的 [Codex](../../plugins/codex/README.md) 和 [Antigravity](../../plugins/antigravity/README.md) 版本、安装路径和登录方式。测试替身只能验证协议和控制逻辑。
2. 先备份私有状态和原生配置，使用新目录核对 [配对](quickstart.md)、路由和授权。确保 Web 入口仍只监听回环地址。跨真实网络的防火墙、连通性和长期稳定性需要按部署环境验证。
3. [迁入账号目录](../../plugins/importer/README.md)和[历史账本](../../plugins/telemetry/README.md)时先核对只读快照、来源主机和预览统计。迁入后比对同一时区、同一数据来源的记录数和金额。
4. 在实际客户端执行主动配额刷新、供应商切换或请求会影响当前环境，且可能产生费用。合成回包测试无法证明上游生产配额、权限和账单。
