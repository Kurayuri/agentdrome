# W16 同一中心浏览器验收

这条旅程对照 [W01 操作矩阵](../../../../../docs/v0.3/operations.md#操作矩阵) 的 56 行，从四个空目录开始。首次信任引导结束后，测试关闭甲、乙和单机的页面。后续动作均由原中心标签页发起，包括中心切版后的重新登录。操作通过页面提交，测试只旁听浏览器请求、读取独立数据库、文件、进程和合成上游记录来核实结果。

## 准备与运行

在 Linux x86_64 的仓库根目录运行。需要已缓存的工作区及 Rust 示例依赖、Node.js 24、Playwright Chromium、Python 3（`/usr/bin/python3`）、GNU `strip`，以及允许执行文件、启动本机子进程和回环监听的临时目录。Web 依赖按 `apps/web/package-lock.json` 安装。普通用户即可运行。

完整验收推荐运行 `./scripts/v03/acceptance`。它以启动时的 Git HEAD 创建独立临时源码目录，按锁文件离线构建，不包含工作区的未提交修改。为控制临时发行包大小，开发构建不附调试符号。两个版本、程序、插件、页面和脚本全部来自这个目录。报告通过校验后写入 `target/v03-w16/acceptance.json`。失败单列为 `failed-acceptance.json`，保留之前的成功结果。命令会清理自己的临时目录，保留用户的构建和依赖。只调试选定步骤可使用 `./scripts/v03/acceptance --only refresh,ledger,analysis`。

Linux 发行包通过 `./scripts/framework package --offline --browser` 验收，测试使用解包后的宿主、随附程序、Cordis 资源和 Web。W15 读取同次编译的清单前先核对宿主摘要。构建前将 `AGENTDROME_TEST_REVISION` 设为源码对应的完整 Git 提交。发行报告单独保存到 `target/v03-w16/release/acceptance.json`。若从源码包构建，将该报告按原相对路径带回同版 Git 工作区，再用 `node apps/web/test/v03/acceptance/publish.mjs --release --check` 校验。

在开发工作区直接运行时，先确保程序、矩阵与脚本来自同一提交。

```sh
export CARGO_PROFILE_DEV_DEBUG=0
./scripts/framework build --offline
AGENTDROME_TEST_REVISION="$(git rev-parse HEAD)" node apps/web/test/v03/acceptance/index.mjs
node apps/web/test/v03/acceptance/publish.mjs --check
```

完整运行会等待邀请码自然过期，约三分钟。升级夹具离线构建同源的下一补丁版本，在临时目录用本次生成的签名密钥制作两个发行包。试点失败和恢复会实际重启业务进程。调试时可以通过以下环境变量指定同源构建的绝对路径。

| 变量 | 默认输入 |
| --- | --- |
| `AGENTDROME_TEST_BIN` | `target/debug/agentdrome` |
| `AGENTDROME_TEST_WEB` | `apps/web/dist` |
| `AGENTDROME_TEST_PLUGINS` | `target/debug` 中的随附插件 |
| `AGENTDROME_TEST_NEXT_BIN` | 升级夹具在 `target` 中自动构建的候选主程序 |
| `AGENTDROME_TEST_REVISION` | 未填写时标为 `development`，仅供调试 |

## 分段定位

每次启动都会重新安装四台主机、登记管理员、核对两端指纹和委托。中心、甲、乙和单机分别有独立的登录、数据目录、监听端口与身份。甲负责开发、扩展、数据和运维，乙用于权限对照、任务与通知、升级扩批，单机用于核对缺少独立管理服务的展示。

```sh
node apps/web/test/v03/acceptance/index.mjs --only=trust
node apps/web/test/v03/acceptance/index.mjs --only=development,plugins,filters,sessions,handoff
node apps/web/test/v03/acceptance/index.mjs --only=packages
node apps/web/test/v03/acceptance/index.mjs --only=operations,refresh,ledger,pricing,analysis
node apps/web/test/v03/acceptance/index.mjs --only=updates,services,disconnect
```

分段按下表顺序执行。`filters`、`sessions`、`handoff` 会带上 `development`，`packages`、`analysis` 会带上 `refresh`。分段跳过三分钟过期等待，结果始终为 `partial` 或 `failed`。

| 步骤 | 主要检查 |
| --- | --- |
| `trust`、`navigation` | A01–A04、A06、A08、A10。引导、登录与撤销、邀请、初始委托、节点偏好和只读刷新 |
| `development`、`plugins`、`filters` | A05、A06、B01、B02、B06–B12、C01–C09。普通与按次启动、审批、插件执行、阶段授权和丢回执 |
| `sessions`、`handoff`、`accounts` | D01–D03、C10、B03–B05、B13。限时读取、备份与续跑、六组交接与回切、账号和项目 |
| `operations`、`refresh` | A04、A07、C04、E01–E05。确认、取消、离线重连、定时退避和指定目标查询 |
| `packages` | A06、C03–C05、C08。上传纯 Rust、纯 Cordis 和混合目录包，启停、查询、卸载，混合包另验节点隔离、绑定、更新、授权、撤权和回退 |
| `ledger`、`pricing`、`analysis` | D04–D08。备份、冲突、去重、重试、重计价和看板核对 |
| `automation` | E06–E08。已有报告、合成探测预算和桌面通知 |
| `updates`、`services`、`disconnect` | F01–F07、A09。签名切版、恢复、独立管理、服务迁移和解除配对 |

## 证据与边界

[目录包检查](packages.mjs)在部署阶段从同一版本的示例离线构建三个目录包，另为甲暂存扩权升级样本。甲使用运行验收脚本的 Node.js。管理员在中心上传各包，核实默认停用后再启用。纯 Rust 试算额度，纯 Cordis 和混合包读取前一步页面采集的非空账本。

查询前在「检查插件」核对脚本就绪，刷新目录，检查页面查询使用的目标、组件与代际。混合包初装、更新和回退应各用不同代际。测试另从甲的账本核算请求数，并在每次卸载后核对原有绑定、授权、登记和账本。中心、乙、单机的登记应保持不变。运行时缺失、激活崩溃及隔离页面的专项检查由发行套件另行记录。

每步将当前结果写到 `target/v03-w16/acceptance.json`。分段使用步骤名拼成的独立文件名。每行包含矩阵原始行号和一个或多个检查点，列明目标、预期、实测、脚本文件及行列。检查运行结果时同时核对 `result`、`missing`、修订、主程序和 Web 入口摘要。完整运行时请避免同时启动第二个全量任务。

失败记录步骤、异常类型和代码位置。点击超时还会在 `failure.clickWait` 中标记最后观察到的等待原因，如 `no-match` 表示未匹配，`disabled` 表示按钮禁用，`covered` 表示其他元素遮挡。无法判断时记为 `unknown`。若中心主页面在失败前 20 秒内发生未被主动取消的 fetch 网络错误，`failure.recentNetwork` 记录最近一次的分类（`network_changed`、`reset`、`disconnected` 或 `other`）。这一线索只能说明时间相近。报告不保存地址、参数、页面内容和选择器。

完整通过后，在保留 Git 历史的工作区运行 `node apps/web/test/v03/acceptance/publish.mjs`，写入 `docs/v0.3/acceptance.json`。检查模式 `--check` 不写文件。发布脚本会核对矩阵原始顺序、完整步骤、实际声明的每个检查点和源码位置，并用 `git show` 比较测试时、当前工作区及指定提交中的矩阵和检查脚本摘要。遇到运行中、缺行、漏测、失败、分段或未指定修订的结果会拒绝写入。核对脚本摘要不能代替在同一提交上重新构建主程序和 Web。

实际运行 Chromium 和虚拟 WebAuthn 认证器、主机、独立管理组件、配对传输、v1 插件、临时客户端进程和回环上游。外部登录、模型回复、配额、桌面通知、用户服务管理器及 linger 查询使用合成样本或测试适配器。不会读取个人账号、写入真实用户服务或请求公网模型。浏览器层拒绝回环以外的请求。

信任由各端独立维护。A09 移除中心一侧的记录后，对端需自行核对并移除其本机信任。可另运行 [两端撤权与解除](../pairing.mjs)、[旧批次不改投](../ledger-offline.mjs)、[断线后的操作回查](../pairing-operations.mjs)、[安装失败恢复](../updates-recovery.mjs) 等独立场景。独立结果不并入本次 56 行记录。

### B07 独立兼容性回归

[浏览器检查](development.mjs)由管理员在页面向目标提供合成密钥，核对使用后的界面、浏览器存储、进程参数、目标账号密文和四端审计。隐藏的 `credential` 子命令仅供原生客户端使用。下面的离线回归分别检查原生配置与修订、网关授权与撤销、已有租约到期，使用临时账号和本机回环服务。它们独立运行，不填写任何浏览器证据行。

```sh
bin="$PWD/target/debug/agentdrome"
python3 -B tests/framework/native.py --bin "$bin" -v Native.test_catalog_rebind_and_versioned_activation
python3 -B tests/framework/network.py --bin "$bin" -v Pair.test_gateway_revocation_and_session_binding
python3 -B tests/framework/assignment_topology.py --bin "$bin" -v Assignments.test_expiry_denies_new_requests_with_an_existing_local_lease
```
