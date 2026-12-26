# Agentdrome 架构与取舍

同一台机器上，「账号」「供应商」「运行实例」「一次请求」有不同的生命周期。把它们合成一个工具的内部对象，改用另一套计量、登录或路由方式时就会被迫同时迁移其他部分。Agentdrome 以各自的稳定 ID 连接这些对象，跨模块操作由能力契约协调。

## 从已有工具拆出的职责

| 参考 | 本版承担的职责 | 保留边界 |
| --- | --- | --- |
| 仓库内旧 `agentctl` | Codex daemon、AGY SSH Hub、桌面进程、登录诊断 | 独立实现。安装和升级原生客户端仍用官方工具。旧脚本可继续单独运行 |
| [Cockpit Tools](https://github.com/jlcodes99/cockpit-tools) | 多账号目录、原生账号的受管启动、配额窗口 | 可迁入公开摘要索引。没有自动唤醒、十余种 IDE 与通用多开管理 |
| [Auth Hub](https://github.com/Rain-Swift/auth-hub) | 账号托管位置、节点关联、分配与撤权 | 迁入账号标签。旧设备、登录文件和刷新令牌不迁入，重新配对和登录 |
| [CC Switch](https://github.com/farion1231/cc-switch) | 供应商目录、原生配置适配、切换前预览 | 迁入可识别的供应商元数据。不导入脚本、密钥或自定义认证命令，MCP、Skills 和 Prompts 尚未实现 |
| [magpie](https://github.com/yetone/magpie) | 路由与配置分离，通过网关使用已分配的 API Key | 仅参考设计。未迁移资源池，也没有跨协议桥接、订阅转换和自动故障切换 |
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
              已选进程插件                     已选进程插件
              本地实例与账本                   授权目录、网关与账本
```

- `standalone` 可以只运行一次 CLI，所有能力在本机解析。需要 GUI 或定时采集时运行 `serve`。
- `node` 只连接一个中心。连不上时，本机状态、已安装的实现、本机账号和本机账本仍可使用。需要中心托管的路由会明确失败。
- `hub` 同样管理自己的实例。它接受已配对设备的主动连接，能查看和操作公开能力。用户界面的访问口令与节点间证书独立。

每个私有数据目录只允许一个宿主持锁。独立 CLI 竞争时短暂等待，常驻服务运行时走同一宿主的内部接口。控制台使用同源 HTTP，凭据通过 URL fragment 交给页面，读取后立即清除。配对不需要公开 Web UI。

## 代码的依赖方向

| 路径 | 持有的责任 | 允许依赖的内部代码 |
| --- | --- | --- |
| `crates/contracts` | 协议版本、清单、目标、阶段、响应和错误 | 无 |
| `crates/core` | 本机唯一写入者、选择与授权、进程 RPC、确认、审计、快照切换 | contracts |
| `crates/transport` | 身份校验、连接和有界双向调用 | contracts |
| `crates/plugin-sdk` | 插件端读取请求、校验阶段、调用依赖和返回结果 | contracts |
| `crates/platform` | 文件归属、进程身份和平台操作 | 无 |
| `crates/metrics` | 用量、费用和配额的共享数据定义 | 无 |
| `crates/agent-adapter` | 原生适配器的共同工作流 | plugin-sdk、platform、metrics |
| `plugins/*` | 业务实现和各自的数据格式 | SDK、共享计量和适配层，禁止依赖另一个插件包 |
| `apps/agentdrome` | CLI、HTTP、内部调用白名单、默认分发配置和终端启动桥 | core、transport、contracts，Linux 使用 platform 定位原生可执行文件 |
| `apps/web` | React 控制台和通用能力表单 | 宿主 HTTP 契约 |

在仓库运行 `./scripts/framework architecture --offline` 检查项目内的依赖和固定产品名。产品目录、状态绑定组与随附插件的特许调用集中在 `apps/agentdrome/src/distribution.rs`。宿主执行命令的方式、配对、信任边界和权限校验是固定的。新能力可以通过清单直接接入，新的原生终端启动协议或全新节点间 RPC 需要显式扩展宿主。通用表单可以展示扩展能力，专用页面依赖一致的字段含义。

## 谁拥有哪份状态

| 进程插件 | 主要能力 | 数据归属 |
| --- | --- | --- |
| codex / antigravity | `runtime.*`、`account.status`、`account.login`、`provider.activate`、`quota.collect` | 应用实例、受管 CLI 配置、会话日志目录发现、与原生客户端的交互 |
| accounts | `account.list/get/save/remove` 和内部授权 | 账号元数据、节点授权及加密 API Key |
| providers | `provider.list/get/save/remove`、发布与接收授权目录 | 配置修订和节点端授权副本 |
| gateway | `gateway.forward` | 单次请求和投递给宿主的响应计量 |
| usage | `usage.collect` | 会话扫描缓存和记录修订 |
| pricing | `pricing.list/save/quote` | 以模型和服务等级为键的本机费率 |
| sync | `telemetry.sync/health`、补传、网关观测和重试 | 游标、待确认批次与网关待投记录 |
| telemetry | `telemetry.summary/history/quota`、接收、迁入和快照 | 单机与中心共用的账本实现 |
| importer | `migration.accounts/providers` | 只读投影外部快照，目标数据由账号和供应商插件写入 |

## 一个写操作的路径

1. CLI 和 Web 发送目标节点、能力 ID、应用、实例及输入。目标宿主决定实现和可见性，不接受请求方指定调用阶段、授权或身份。
2. 读操作直接执行。写操作和刷新先生成预览，确认凭据只在内存保留 120 秒。每个宿主最多保留 128 个、合计 24 MiB 的预览数据。
3. 只有原入口能确认一次。宿主取得变更锁，核对插件代际，重做预览并逐值比较，再交给插件核对原生状态或数据库版本。发布新绑定也走变更锁。
4. 已确认操作独立收尾。控制连接中断时调用者可能看不到结果，重连后先查目标审计和实际状态。宿主意外退出留下的进行中记录在下次打开时标为 `unknown`，不重复执行。
5. 审计记录能力、目标、插件、时间、关联 ID 和状态码，省略请求参数、操作凭据和插件原始输出。保留最近 10,000 条，接口返回最近 150 条。自动采集状态和队列见 `telemetry.health`。

## 失联与替换

- 原生进程检查、官方登录和本机托管路由始终由目标节点完成。双向连接设置并发、帧和时间上限。流式请求在开始时固定所用实现，网关不会自动重发请求。
- 每条流最多在途 16 个事件。接收端每向本地消费者交付 8 个事件就通知对端继续发送。等待时只有该流暂停，其他控制命令和流仍使用同一连接。本地消费者长时间不接收时单独取消该流。请给个人机群的中心和节点安装同一版本。
- 中心持有上游密钥，按每次请求检查当前授权。节点端转发仅接受本机凭据。断线后等待新会话同步，旧凭据随会话失效。详见[托管与转发](custody.md)。
- 节点按原中心的 UUID 和证书指纹补传。用量和配额分别落账、发送、核对计数及批次摘要。中心转发的响应计量另有本地待投队列。详见[用量与迁入](../../plugins/telemetry/README.md)。
- 切换账本时旧实现继续提供读取，宿主串行化写入、逐页迁移、独立回读并验证实际行内容，最后一次性切换所有绑定。其他绑定组只改变路由，不隐式复制账号、密钥、客户端配置或队列。详见[插件契约](plugins.md)。

## 平台演进

Linux 使用目标进程所属用户、可执行文件、启动时间与 pidfd 等约束进程操作。Codex 和 AGY 各自的 Linux 后端独立放在 `src/linux`。其他平台当前不默认加载这两项插件。下一平台需要补齐进程归属、IPC、原生配置目录、权限与登录回归。控制台目前作为 Web 应用交付，可在以后由桌面外壳托管同一份构建结果。
