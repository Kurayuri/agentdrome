# Agentdrome 0.3.0 工程验收

本页列出 Linux x86_64 的复现方法和应核对的结果。每次发行应另存构建摘要、版本、命令、日志和跳过原因。旧版功能的逐项测试入口见 [Linux 回归索引](../v0.3/linux-regressions.md)。日常使用请从[快速开始](quickstart.md)进入。

## 本地复现

准备 Rust 1.90+、rustfmt、Clippy、C/C++ 工具链、CMake、GNU binutils、`sha256sum`、Python 3.10+ 和 npm。打包需要支持 `tarfile.data_filter` 的 Python，例如 3.12。完整验收使用 **Node.js 24**，包括浏览器测试驱动、SDK 编译和真实 Cordis 进程。发行包的 Rust 与 v1 路径另在缺少 Node 的环境验证。浏览器需与 Web 锁文件中 Playwright 匹配的 Chromium 及系统依赖。

使用普通用户、可执行的临时文件系统和独立测试目录。测试会创建子进程、回环 TCP 监听和 Unix 套接字。使用合成客户端、临时授权和模拟上游，勿指定真实数据目录或登录凭据。离线构建需要已缓存的依赖，首次联网准备可在可信源码根目录运行以下命令。

```bash
node --version
./scripts/framework architecture
cargo fetch --locked
./scripts/framework build
(cd apps/web && npx playwright install chromium)
```

- `architecture` 检查工作区依赖方向、允许静态链接的实现与依赖、协议和核心中的业务标识。还需按[分层约定](architecture.md)审查实际调用路径。
- `build` 先构建默认和可选程序，核对 v1 声明与摘要，生成配套宿主和离线 Cordis 资源。前端执行 `npm ci --ignore-scripts`、类型检查和生产构建。`npm ci` 会重建 `apps/web/node_modules`。
- `test` 依次运行发行脚本单测、格式检查、严格 Clippy、工作区 Rust 测试、完整构建、Vitest 和集成用例。加 `--require-node` 强制运行 Node.js 24、核心中默认忽略的测试、目录包与宿主示例。加 `--browser` 开启 Chromium。
- `package` 重新构建 release 和网页。Linux 包保留可选实现和示例，`routing-fixed`、`kicker`、`lmfpd` 使用静态处理器，不分发这三个对照程序。包中保留 `agentdrome-builtins.json`、`runtime/cordis/` 和根清单，构建用的 `agentdrome-distribution.json` 留在构建目录。脚本解包核对清单并重跑集成用例，强制完整 Node 检查。**发行验收须加 `--browser`**，以执行解包浏览器和四机流程。成功后才将归档和外部校验文件写到 `dist/`。
- `source` 按文件清单打包源码、文档、依赖锁、离线运行时输入、示例和测试，排除旧工具、Git 历史与开发缓存。脚本从实际归档核对不依赖 Node 或 npm 的 Cordis 资源重建。二进制包和源码包均校验随附手册的相对链接。
- `--offline` 限制 Cargo 和 npm 使用本机缓存，不会替用户下载 Chromium，也不会关闭本机测试所需的网络。`./scripts/framework portable --offline` 可额外检查本平台和其他平台的依赖图。0.2 系列 Windows x64、macOS ARM64 的[原生验收](native-builds.md)另行记录，不计入本轮 Linux 结果。

### 隔离浏览器的测试网络

在网络接口频繁变动的 Linux 机器上，Chromium 可能用 `ERR_NETWORK_CHANGED` 中止回环请求。只有回环接口时，浏览器又可能将本机判为离线，阻止需要在线状态的页面。若本机允许非特权用户命名空间，且提供 util-linux 的 `unshare` 和 `setpriv`、iproute2 及 veth 支持，可选用以下入口。

```bash
./scripts/v03/isolated-network ./scripts/v03/acceptance
./scripts/v03/isolated-network ./scripts/framework test --offline --require-node --browser
./scripts/v03/isolated-network ./scripts/framework package --offline --browser
```

包装脚本创建私有用户和网络命名空间，启用回环及仅彼此连接的一对虚拟接口，不安装默认路由。启动被测命令前丢弃命名空间能力。它沿用当前用户和文件系统，只用于可信离线测试，不能替代临时 HOME 或保护磁盘文件。脚本不修改浏览器在线标志、失败处理或等待时间。出现写入结果未知时，按操作 ID 查询回执，不重发确认。

## 从干净源码构建和解包

选用与记录提交一致的干净 Git 检出，清除开发环境中指向其他宿主、插件和网页的覆盖变量。`source` 读取当前目录，`scripts/v03/acceptance` 则导出启动时的 Git HEAD。提交号必须对应实际输入。已有可信源码归档时，先将归档和校验文件放在 `dist/`，从构建记录取得完整的 `AGENTDROME_TEST_REVISION`，保留其他环境设置，跳过 `git rev-parse` 和 `source` 命令。发布报告仍需同一提交的 Git 检出复核。

在仓库根目录准备已核验的历史发行目录。以下假设它们放在 `test-releases/`。0.1.1 要保留相邻插件，0.2.1 必须匹配[冻结基线](../v0.3/baseline.md)。如缺少旧版本，依赖该程序的跳过项应单独列出。没有完整的跨版本演练时，不能据此判定兼容性已通过。

```bash
set -eu
repo="$PWD"
export AGENTDROME_TEST_REVISION="$(git rev-parse HEAD)"
export AGENTDROME_NODE_BIN="$(command -v node)"
export AGENTDROME_OLD_HOST="$repo/test-releases/agentdrome-0.1.1-x86_64-unknown-linux-gnu/agentdrome"
export AGENTDROME_BASELINE_DIR="$repo/test-releases/agentdrome-0.2.1-x86_64-unknown-linux-gnu"
test -x "$AGENTDROME_OLD_HOST"
test -x "$AGENTDROME_BASELINE_DIR/agentdrome"
./scripts/framework source --offline
```

在同一终端解包，使用新的 Cargo 输出目录和源码内的 Web 依赖。保留 `run` 目录及日志，后续使用生成的发行包做故障和迁移检查。

```bash
run=$(mktemp -d)
src=agentdrome-0.3.0-source
pkg=agentdrome-0.3.0-x86_64-unknown-linux-gnu
(cd dist && sha256sum --check "$src.tar.gz.sha256")
tar xzf "dist/$src.tar.gz" -C "$run"
(
  cd "$run/$src"
  export CARGO_TARGET_DIR="$PWD/target"
  ./scripts/framework test --offline --require-node --browser
  ./scripts/framework package --offline --browser
  ./scripts/check-native-example --offline
  npm --prefix apps/web run test:browser:native-example
)
(cd "$run/$src/dist" && sha256sum --check "$pkg.tar.gz.sha256")
tar xzf "$run/$src/dist/$pkg.tar.gz" -C "$run"
(cd "$run/$pkg" && sha256sum --check --quiet SHA256SUMS)
(cd "$run/$pkg/runtime/cordis" && sha256sum --check --quiet SHA256SUMS)
candidate="$run/$pkg/agentdrome"
"$candidate" --version
```

记录 `rustc -vV`、`node --version`、`npm --version`、`python3 --version`、源码与二进制归档的 SHA-256。独立复现时另选空目录，通过相同输入、工具链和构建档位重新生成归档，比对文件摘要。默认发行版不启用第三种原生客户端，所以上例用独立目标目录构建并另跑该示例的浏览器回归。

### 浏览器报告

从同一份 Git 检出运行 `./scripts/v03/acceptance`，它会离线构建开发版并检查 `target/v03-w16/acceptance.json`。另一次 `package --browser` 使用解包的宿主、随附程序、运行时和网页。升级夹具先核对宿主与同次编译的参考表，再构造下一补丁版本。发行报告位于解压源码下的 `target/v03-w16/release/acceptance.json`。若当前检出已有同名报告，先将它独立保存，再执行以下复核。

```bash
report=target/v03-w16/release/acceptance.json
mkdir -p target/v03-w16/release
test ! -e "$report"
cp "$run/$src/$report" "$report"
node apps/web/test/v03/acceptance/publish.mjs --release --check
```

以[操作矩阵](../v0.3/operations.md)逐行核对。使用一个中心、两个未配对节点和一台单机。首次引导后日常操作在同一中心浏览器完成。检查报告中的提交号、宿主与网页摘要、目标、预期与观察，要求 `result=complete` 且 `missing` 为空。只运行 `--only` 子集的记录用于定位问题，不能拼接成完整报告。浏览器使用虚拟通行密钥、临时签名目录和模拟上游。实际客户端登录、生产发布密钥、系统服务安装与公网链路需分开验证。

### 独立浏览器回归

在四机主流程之外，继续用同一份已解包程序运行独立用例。这里的每一项重新准备测试设备，可单独注入故障或验证不同权限，不计入上面的连续会话。需要保留同次编译的 `target/release` 以便核对清单。SSH Hub 测试还需要本机 `bwrap`、OpenSSL 和离线构建依赖，详见[专用测试变体](../v0.3/native-hub-test.md)。

```bash
(
  cd "$run/$src"
  ./scripts/v03/browser-regression --release "$run/$pkg" \
    --baseline "$AGENTDROME_BASELINE_DIR" --output "$run/browser-regression.json"
)
```

脚本核对并复制完整发行目录到临时路径，运行独立的 43 个用例，包括跨版本配对、真实超时、调用方再次验证、双向交接、维护模式、异常恢复和错误版本拒收。查看报告中每项的退出状态，完整通过时 `complete` 为 `true`。只排查一项时可追加 `--only updates-recovery` 等选项并选择新的输出文件。子集通过不能替代完整报告。

### 运行时与兼容性

`test` 和 `package` 运行 `tests/framework/` 顶层除 `support.py` 外的 Python 脚本、同步隔离与替代账本用例，并选择 `tests/framework/v03/` 下的专项脚本。下表区分自动入口和仍需手动执行的检查。

| 入口 | 核对内容 |
| --- | --- |
| `test --require-node`、`package` | [Cordis 运行时](cordis-runtime.md)的锁定资源、版本探测、桥接、取消、作用域、依赖注入与订阅。检查 Rust → TS → Rust 回调、撤权、进程崩溃、退避和手动重试。 |
| `cordis_distribution.py`、`rust_sdk.py`、`package_release.py` | 先在无 Node 的搜索路径下检查 v1、纯 Rust 及账本。验证脚本保留意图并等待，先停用其中一个，再补齐 Node 并只恢复仍启用的组件。重启后核对启动记录、合成导入与重复投递、四类 Token、金额及配额。 |
| `package_examples.py --host-integration` | [两套 SDK 与目录包](developing-plugins.md)覆盖 Rust 离线试算、TS 最小服务、混合简报、反向调用、依赖降级与恢复，不使用真实账号。 |
| `test --require-node --browser`、`package --browser` | 原浏览器套件、匿名拓扑和独立页面。另跑 `packages`、`services-plugins`、`diagnostics`、`impact`、`handoff-m03`、`package-frame-host`，检查组件来源、诊断、影响预演、[状态交接](../v0.3/handoff.md)和[插件页面](package-pages.md)。提供已核验的 0.2.1 目录时，两者都运行 `gateway-upgrade`，否则明确跳过。发行包另跑上面的四机流程。 |
| 独立执行 | [迁移演练](migration-rehearsal.md)、下文压力测试与[同机性能实验](performance-method.md)。结果单独留档。开发版单侧测量不能充当正式基线对照。 |

在解包源码中以刚核对的发行程序执行以下专项。迁移报告输出必须为新文件。故障套件包括六个并发写入进程连续 100 次首次建账与重投、262 块正常流、第 4097 块上限、撤权和进程中断。

```bash
(
  cd "$run/$src"
  python3 -B tests/framework/v03/migration_in_place.py --bin "$candidate" --output "$run/m01.json"
  python3 -B tests/framework/v03/migration_mixed.py --bin "$candidate" --output "$run/m02.json"
  python3 -B tests/framework/v03/stress.py --bin "$candidate" --rounds 100 -v
  python3 -B tests/framework/v03/process_v1.py --bin "$candidate" --deadline -v
  python3 -B tests/framework/v03/rust_sdk.py --bin "$candidate" \
    --legacy "$AGENTDROME_BASELINE_DIR/examples/minimal/agentdrome-example-rust" -v
  python3 -B tests/framework/v03/checks.py --bin "$candidate" --trace -v
  python3 -B tests/ci/test_native_node.py --bin "$candidate" -v
  python3 -B tests/framework/v03/no_node_root.py --release "$run/$pkg"
)
```

另行核对 v1 回调的真实超时与进程回收、无 Node 环境里的旧版 Rust 二进制、两个静态检查的进程与网络跟踪、解包节点重启与断线补传。跟踪需安装 `strace`。原生节点用例中的 Windows 和 macOS 项在 Linux 跳过。已安装 Codex 时，还可在同一源码目录用 `./scripts/v03/isolated-network python3 -B tests/framework/v03/native_contract.py --sessions` 检查本机客户端协议和合成会话分支。客户端使用空白 HOME，不登录或发送消息。

最后一项是独立的运行时恢复演练。它需要 `bwrap`、Debian 或 Ubuntu 的 x86_64 glibc 路径、系统 Python 和可独立运行的 Node.js 24。先校验发行包，在无外联的新根目录中仅挂载共享库、Python、测试输入与解包目录，检查其中没有 Node 和 npm。待脚本进入等待状态、Rust 调用及账本判重通过、停用一个脚本后，外层测试才向临时目录提供 Node 24。服务不重建数据，显式重试另一个脚本，重启后核对禁用状态、Token、金额和配额。

逐项核对新旧授权、绑定、原中心待传批次、回执、游标及增量数据。出现越权、重复发送或扣费风险、错误入账或不可恢复的数据差异时，停止发行并保留现场与冷备份。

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

以下保留 0.2 系列的回归索引。Linux 适用项沿用现有用例。Windows 与 macOS 系统接口、原生包和登录项属于相应历史平台的验收范围。Linux 上的合成样本、依赖图或模拟传输不能代表这些平台的实机结果。

多数场景同时使用 CLI 与多个真实插件进程。`tests/framework/` 下的 Python 脚本用 `--bin` 指定本次构建的宿主。对照结果时区分临时服务、旧版宿主、客户端替身和真实上游。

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

完整故障套件 `tests/framework/v03/stress.py` 已包括下列长流与上限用例。单独定位时可传入同一发行包中的 `candidate`。每个脚本使用独立临时 HOME、账本和回环上游。

```sh
python3 -B tests/framework/stress/gateway_filter_stream.py --bin "$candidate"
```

`gateway_filter_stream.py` 分别在不启用过滤、只处理请求和隐私、再加事件处理时发送相同的 262 块 SSE。它逐字节核对内容、顺序和边界，报告首块延迟与整条流的处理速度，并核对本机路由记录和计费。第 4 次请求在完整终态后附加无效事件，客户端应断流。四次合成请求各计量一次，每次 12 个输入和 260 个输出 Token。按每百万输入 Token 1 美元、输出 Token 3 美元计算，每次费用为 0.000792 美元。

要验证事件次数上限，建议用同一份 release 构建加 `--check-limit`。这还会发送第 5 次请求。前 4096 个心跳块全部通过，第 4097 块包含终态用量，网关保留该次计量并中断传输，客户端不能收到该块。每块都要核对外装程序摘要和启动进程，调试程序的大小及机器负载会显著影响结果。上游请求限时 570 秒，宿主整次流式调用限时 600 秒，可能在达到次数上限前超时。请用与部署一致的构建评估吞吐量。

```sh
python3 -B tests/framework/stress/gateway_filter_stream.py --bin "$candidate" --check-limit
```

另需单独运行以下采集、维护、升级与恢复回归。沿用前面的 `candidate` 和 `AGENTDROME_OLD_HOST`（0.1.1）。在同一 `test-releases/` 下另备 0.1.0 和 0.2.0 完整发行目录，分别核对摘要及版本。

```sh
old010="$repo/test-releases/agentdrome-0.1.0-x86_64-unknown-linux-gnu/agentdrome"
old020="$repo/test-releases/agentdrome-0.2.0-x86_64-unknown-linux-gnu/agentdrome"
python3 -B tests/framework/stress/collector.py --bin "$candidate"
python3 -B tests/framework/stress/retention.py --bin "$candidate"
python3 -B tests/framework/stress/upgrade.py --bin "$candidate"
AGENTDROME_OLD_HOST="$old020" \
  python3 -B tests/framework/stress/upgrade.py --v2-source --bin "$candidate"
python3 -B tests/framework/stress/recovery.py --bin "$candidate" \
  --old-bin "$old010" --old-bin "$old020" --old-bin "$AGENTDROME_BASELINE_DIR/agentdrome"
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
