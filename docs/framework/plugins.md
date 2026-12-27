# 安装、编写和替换插件

插件可以在清单中[推荐导航分组和入口](navigation.md)。用户可在侧栏的「整理导航」中调整分组、顺序和可见性。

Linux 0.3 管理员可以从[插件与套件](../v0.3/plugins.md)安装 v1 程序或目录包，核对实际绑定、依赖和待恢复的组件。静态内置可以停用和换绑，随宿主一起升级。编写插件请从 [Rust、TypeScript 和混合包示例](developing-plugins.md)开始。下文的本地索引与单文件命令继续适用于进程插件。

## 从自建本机索引安装

Linux 本机 CLI 提供 `plugin catalog`。可先用[独立的 Rust 和 Python 示例](../../examples/minimal/README.md)生成索引并执行同一套契约检查。索引只引用所在目录中的单个本地程序，不使用网络源、自动更新、包管理器或隐式最新版本。

1. 运行 `agentdrome plugin catalog list INDEX`。这一步只读静态 JSON，不打开节点宿主、不运行候选、不安装、不授权。`contract_valid` 只代表声明符合本机 v1 清单及 JSON Schema 的静态要求。程序存在性、摘要及本机绑定尚未核对。
2. 运行 `agentdrome plugin catalog install INDEX ID --version VERSION`。核对 `source`、`index`、`index_sha256`、`file`、精确版本、`sha256` 和 `actual_sha256`。预演会打开本机宿主查询当前注册状态，只读取候选文件。核对完整 `manifest`、权限和依赖的增删、应用及实例范围、能力组兼容性、当前授权和绑定。只对 `safe=true` 的预演继续。仅有兼容声明无法证明程序可信或依赖可用。
3. 从独立可信渠道确认该版本的程序摘要，审查程序及其运行依赖。将该摘要和刚才的 `plan_sha256` 分别填入 `--sha256` 与 `--expect`，同一命令再加 `--trust --apply`。这一步会实际执行候选程序的清单请求。即使随后发现声明不符，程序也可能已经产生副作用。插件进程具有本机用户的操作系统权限，清单里的权限声明和宿主回调授权不能代替系统隔离。
4. 宿主在写锁下重验计划，核对暂存程序摘要，再用同一份程序请求清单并复核摘要。实际 v1 清单与声明按协议默认值补齐后须完全一致。成功仅注册为禁用的外部插件，授权为空。需要时分别审查并使用 `plugin authorize`、`plugin enable` 和 `plugin bind`。同名插件及已保留的注册关系不会被索引安装覆盖。更新和修复请使用下文已有的受信入口。

索引标签由提供者填写，摘要用于核对内容。两者都不能单独证明发布者身份。预演标识同时绑定本机节点、索引位置与原始字节、程序声明、摘要和相关注册状态。移动或编辑索引、更换程序、修改相关授权或绑定后应重新预演。此入口不支持 `--node`、Web 或插件回调。

若原注册状态为 `failed` 且没有可用的缓存清单，原版本及权限差异可能为 `null`，请先通过 `plugin doctor` 检查安装状态。

依赖列表中的 `available` 仅列出已就绪、满足能力组完整性和范围要求的实现。限定内置实现的能力只列出指定的内置插件。实际调用还受目标、绑定及授权约束。预演的 `bindings` 包含依赖所在整组的绑定，因为旧版本记录的单个成员也可能决定整组的调用对象。即使可用实现列表不变，切换这些绑定后也须重新预演。

候选程序在清单请求中返回错误时，宿主报告 `plugin_error` 并省略程序提供的错误正文，以免显示个人路径。格式不符、超时和无法启动分别报告 `plugin_protocol`、`plugin_timeout` 和 `plugin_unavailable`。

### 索引格式

文件为 UTF-8 JSON，最大 512 KiB。格式版本 `schema` 为 1。`source` 为本机来源标识。`plugins` 含 1 到 64 条声明，同一 ID 可列出多个不同版本。每条包含程序文件名、64 位小写十六进制 SHA-256 及下文定义的完整原生清单。文件名须为同目录下的简单名称，禁止路径、链接和远程 URL。程序最大 128 MiB。目录、索引和程序均须归当前用户或系统所有，且对同组及其他用户不可写。建议专用目录设置为 0700，索引为 0600，程序为 0700。

以下结构示意中的全零摘要需要换成实际值。重复字段、未知声明字段和重复版本会被拒绝。能力 Schema 必须能独立验证，引用仅限当前文档中的片段。

```json
{
  "schema": 1,
  "source": "local-tools",
  "plugins": [{
    "file": "example.py",
    "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
    "manifest": {
      "id": "example", "name": "Example", "version": "1.0.0", "protocol": 1,
      "capabilities": [{"id": "example.info", "title": "Info", "effect": "read", "visibility": "local"}]
    }
  }]
}
```

下面的 `plugin install FILE --trust` 和 `plugin inspect FILE --trust` 是已有的直接执行入口，调用时即运行可信程序的清单请求。仅浏览本地声明请使用 `plugin catalog list`。

## 用独立目录跑一次完整替换

需要 Python 3。以下示例从仓库根目录执行，发行包则把 AD 改为 `"$PWD/agentdrome"`。测试目录是新建的，样例配额固定为 37.5%，不会访问原生配额或用户会话。

```bash
AD="$PWD/target/debug/agentdrome"
export AGENTDROME_HOME="$(mktemp -d)/demo"
"$AD" init --role standalone --name Demo
"$AD" plugin install examples/sample-quota/plugin.py --trust
"$AD" plugin enable sample-quota --apply
"$AD" plugin bind quota.collect sample-quota --app codex --instance default --apply
"$AD" invoke telemetry.sync --app codex --input '{"usage":false,"quota":true}' --apply
"$AD" invoke telemetry.quota
```

安装会执行清单发现。只给你审查过的本地程序传 `--trust`。宿主复制单个可执行文件并以内容摘要命名，初始禁用。脚本必须有可用的解释器和 shebang，依赖需另行准备，不能假定当前工作目录是原脚本目录。

以下命令保留上述配额并将整个账本切换到 Python 实现。切换目标必须是已安装、禁用、完整实现所需能力的另一插件。

```bash
"$AD" plugin install examples/alternate-telemetry/plugin.py --trust
"$AD" plugin replace telemetry alternate-telemetry
"$AD" plugin replace telemetry alternate-telemetry --apply
"$AD" invoke telemetry.quota
"$AD" plugin replace alternate-telemetry telemetry
```

确认预览的目标账本内容可被覆盖后，才使用下面的回切命令。此命令覆盖原 Rust 账本，使用前请备份需要保留的数据。

```bash
"$AD" plugin replace alternate-telemetry telemetry --apply --overwrite
"$AD" invoke telemetry.quota
"$AD" plugin unbind quota.collect sample-quota --app codex --instance default --apply
"$AD" plugin disable sample-quota --apply
"$AD" plugin uninstall sample-quota --apply
```

## 选择与状态

- 目标由 `node`、`app`、`instance` 和 `capability` 定位。先匹配相同应用和实例的绑定，其次应用，再次实例，最后全局。没有显式绑定时必须恰好有一个匹配的已启用实现。发生歧义时先在目标主机绑定。禁用已绑定插件会让对应能力明确不可用。
- 对共享状态的能力，显式绑定和自动选择都要求同一个插件完整实现整组，包括私有调用。只实现部分成员的插件可以安装，其余独立能力照常使用。安装结果和 `plugin list` 的 `error` 字段会说明缺少的成员或范围限制，返回的能力列表会排除不可路由的组。
- 普通绑定不复制数据。`plugin replace` 默认迁移账本，另支持价目表、供应商目录、同步队列和[受管选择与索引](managed-transfer.md)。数据仍归各插件的 `data/<插件ID>`。[账号库交接](account-transfer.md)要求单独确认重新授权，只传公开资料、节点授权和审计，不传 API Key 或密文。
- 账本必须提供 `telemetry.ingest`、`summary`、`history`、`quota`、`export`、`restore`（均带 `telemetry.` 前缀）。迁入、补价、核账、来源查询、备份、恢复与[维护](ledger-retention.md)（`telemetry.maintain`）等可选能力跟随同一实现。目标缺失相应能力时没有隐式回退。
- 宿主核对版本、游标、页链、回执与回读内容。失败保留源绑定，目标可能有未启用的暂存或完整副本。切换期间原实现继续提供读取，写入串行等待。参考[完整账本示例](../../examples/alternate-telemetry/README.md)。
- 同一 ID 的不同程序不能直接覆盖现有文件。重新安装完全相同的文件与摘要可以修复损坏的已安装副本。卸载前先禁用外部插件并解除绑定，保留私有数据。

### 共享状态和绑定范围

以目标主机 `capabilities` 输出的 `groups`、`scope`、`members` 为准。远端快照只显示允许发布的操作。本机预览返回新 `bindings` 及会被覆盖的 `replaced`。绑定任一共享状态成员会展开整组。解除绑定需匹配原实现和范围。

| 范围 | 示例 | 如何选择 |
| --- | --- | --- |
| 全局 `global` | 账号和分配、供应商目录、费率表、模型发现、展示分组 | 清单中应用及实例为空，绑定时不传应用和实例。调用时仍可按应用筛选 |
| 应用 `application` | `usage.collect`、`account.suggest`、`quota.targets/query`、同步和补传、`routing.select`、`gateway.local.*`、`gateway.filter.*` | 按 `--app` 选择，使用默认实例。通用队列无需枚举所有来源应用 |
| 目标 `target` | `instance.*`、`provider.activate/deactivate/selection/rollback`、`runtime.launch/transcripts` | 按应用和实例定位。Codex 和 AGY 的受管组受保护，更换所有者时按应用一起迁移默认和具名实例 |

如果旧版曾按局部范围绑定全局目录，需要在本机预演并修正整组，账号组只能修正同一个实现的旧局部绑定，或为没有唯一实现的旧目录指定首次归属。核对原库确由 `accounts` 保管后才使用 `plugin bind account.list accounts`。已经确定的账号库只能经校验交接。替换 `usage.collect` 还会执行[采集历史核对](../../plugins/sync/README.md)。当前演示中可为第三个应用单独安装[示例解析器](../../examples/sample-usage/plugin.py)，也可换用[示例分析视图](../../examples/sample-dashboard/README.md)。

### 迁移演练

先备份并确认源实现仍能读取。以下 `install --trust` 会执行清单并安装候选，保持禁用。`replace` 不带 `--apply` 时只预演。`DIR` 指向已审查的发行目录，示例以默认供应商目录及队列为源。

```sh
"$AD" plugin install "$DIR/agentdrome-providers-alt" --trust --allow account.resolve --allow account.import
"$AD" plugin replace providers providers-alt --group providers
"$AD" plugin install "$DIR/agentdrome-sync-alt" --trust --allow telemetry.compare --allow telemetry.ingest --allow quota.collect --allow quota.query
"$AD" plugin replace sync sync-alt --group sync
```

核对 `plan_sha256`、记录数和目标当前内容。在同一条 `replace` 命令上加 `--expect 计划摘要 --apply` 执行。若目标有数据，先备份，确实允许覆盖时加入 `--overwrite` 重新预演，使用这次的新摘要。反向切换也是一次从当前所有者到旧实现的迁移，应先核对切换之后的新增记录。不要直接启用旧副本。供应商目录迁移不复制账号库或 API Key，队列迁移须保留目标中心指纹、暂存批次及序号。价格表有单独的[覆盖项导入和比较流程](../../plugins/pricing/README.md)。

Linux 上更换受管实现用 `plugin replace codex codex-managed --group managed --app codex` 或 `plugin replace antigravity agy-managed --group managed --app agy`。先按[受管迁移指南](managed-transfer.md)安装对应候选。确认时必须提供 `--expect`。`managed.export/restore` 只用于私有交接，不传凭据或会话正文。登录、进程、官方配额和原生目录仍由原插件保管，请保持其可用。回退时反向迁移最新状态，勿直接解绑或启用旧副本。

### 本机代理与策略

`proxy` 管理配置和执行记录，`callers` 管理授权和预算，两者限定随包实现。`routing.select` 是按应用绑定的私有只读能力。Codex 和 AGY 默认分别绑定 `routing-fixed`，升级时已有选择优先。`routing.compare` 仅在本机用样例离线比较。安装或启用其他策略、发现新模型均不会改变路由。

本机协议实现 `gateway.local.*` 可单独按应用替换。它可读取请求正文和上游凭据，只有随包 `gateway` 支持具名调用方、[原文处理阶段](local-proxy.md#选择原文处理阶段)和自动重试。切换协议实现或多供应商策略后重新预演、确认配置并重启客户端。详见[路由策略](../../plugins/routing/README.md)和[本机模型代理](local-proxy.md)。

### 套件、检查与版本

在本机执行 `suite list` 和 `suite show codex`、`suite show agy`、`suite show telemetry`，查看共享依赖、可选组件、授权和绑定差异。`suite install`、`suite upgrade`、`suite remove` 先预览，再用 `--apply` 确认。安装或授权仍由本机可信入口执行。已有自选实现及其他套件引用的插件保留。

`plugin doctor` 可查看冲突、缺失授权及修复建议。`plugin inspect 文件 --trust` 会执行候选清单。只有兼容的独立只读外部实现才适合通过 `plugin upgrade ID 文件 --trust` 与 `plugin rollback ID` 原位升级和回退。先核对契约、作用域、授权和预演，再用 `--apply` 确认。共享状态组使用迁移流程。

## 按能力声明启动依赖

`requires` 列出本插件允许请求的服务。`inject` 声明某一项能力启动前必须具备哪些服务，元素不能重复，且必须属于 `requires`。未声明或空列表都表示没有启动依赖，序列化时省略。以下清单片段让简报依赖汇总，按需查询配额，帮助独立工作。

```json
{
  "requires": ["telemetry.summary", "telemetry.quota"],
  "capabilities": [
    {"id":"brief.show", "title":"简报", "effect":"read", "inject":["telemetry.summary"]},
    {"id":"brief.help", "title":"帮助", "effect":"read"}
  ]
}
```

Rust SDK 的 `Capability::inject(id)` 每次追加一个服务，仍需在插件上调用 `Manifest::requires(id)`。宿主沿目标机器、应用、实例的实际绑定逐项检查契约、访问权限和文件，最多检查 4096 条必需边。选定实现形成依赖环或无法满足依赖时，宿主在启动消费能力前返回 `unavailable`。未选中的备选实现和可选依赖不参与阻断。读能力不能借此转为写操作。

在目标机运行 `agentdrome --json plugin resolve brief.show --app sample`。`selected` 指向当前选择，即使它在等待服务。查看 `dependencies.status`、`reason` 和 `chain` 了解缺失位置。闭环路径会重复最后一个节点。无可选实现时先检查顶层 `error` 和候选，详见[如何解释绑定](../v0.3/execution.md)。

新版宿主只为通过检查的直接必需边设置调用信封的 `resolved[id].injected=true`。新版 Rust SDK 在调用处理器前核对服务标志和提供者 ID。在忽略新字段的旧宿主上，缺少确认的能力会拒绝运行。既有 v1 进程无需重编译。使用 Rust 结构体字面量的源码需补 `inject: vec![]`，使用构造器的源码不受影响。

## v1 进程协议

协议版本和计量数据版本分别协商。兼容旧数据的读取端在 `telemetry.ingest` 和 `telemetry.restore` 输入契约中用 `x-data-versions` 声明支持的版本。已有 v1 样本及批次的摘要不变。含 `metadata_v2`、`quote_v2` 或新版目标引用的批次需要支持 v2 的读取端，确认前原批次留在队列。核对能力可在输入契约声明 `x-review-rounds=1` 支持分段预演，最终确认必须独立重新核对。

节点投递的 v1/v2 与完整账本快照的版本分别核对。含维护标记或导入明细的原生覆盖依据时，完整快照要求 schema 3。旧实现不能接替，勿用示例账本覆盖这种数据。详见[快照和恢复兼容性](ledger-retention.md#快照和恢复兼容性)。

宿主为每次发现或调用启动一个进程。输入输出为 UTF-8 单行 JSON-RPC 2.0，结尾 LF，单帧含换行最多 8 MiB。插件将最后一条响应写入 stdout 并正常退出。stdout 不能放启动横幅或调试日志。宿主不把 stderr 返回给调用者。清单发现限时 5 秒，一般调用 90 秒，流式转发 600 秒。每次调用内的跨插件请求按序发送，调用链深度上限 8，禁止循环依赖。普通回调和已批准的流式事件分开计次，见[流式回调与计量](#流式回调与计量)。

最小清单交互如下。示例中的每个 JSON 对象独占一行。

```jsonl
{"jsonrpc":"2.0","method":"manifest","id":1,"params":{}}
{"jsonrpc":"2.0","id":1,"result":{"protocol":1,"id":"example","name":"Example","version":"1.0.0","apps":["codex"],"capabilities":[{"id":"example.info","title":"示例","effect":"read","input_schema":{"type":"object"},"output_schema":{"type":"object","required":["count"]}}]}}
```

调用方只提交目标和输入。宿主确认可见性、选择实现与阶段后再构造调用。

```jsonl
{"jsonrpc":"2.0","method":"invoke","id":1,"params":{"capability":"example.info","node":"node-id","role":"standalone","hub_id":null,"app":"codex","instance":"default","phase":"query","preview":null,"input":{}}}
{"jsonrpc":"2.0","id":1,"result":{"count":1}}
```

| 字段 | 契约 |
| --- | --- |
| `protocol` / 能力 `version` | 当前均为 1。插件自身的 `version` 是独立的版本字符串 |
| `id` | 1–96 个 ASCII 字符，以字母或数字开始，其余允许数字、字母、点、下划线、连字符。能力前缀 `plugin.` 由宿主保留 |
| `apps` / `instances` | 支持的目标范围。省略或空数组允许任意目标。定时作业需要显式列出应用 |
| `effect` | `read` 只收到 `query`。写入 `write` 和主动刷新 `refresh` 分为 `preview`、`apply`。内部受信服务调用可直接进入 `apply` |
| `visibility` | `public` 可由本机和已配对中心控制，`local` 仅限本机，`private` 仅限白名单服务或已授权的依赖 |
| `input_schema` / `output_schema` | JSON Schema 对象，分别验证输入和最终结果。预览结构独立。敏感输入使用 `writeOnly:true`，避免在结果、错误和预览里回显 |
| `requires` / `permissions` | 前者列出允许请求的依赖能力，后者描述运行所需资源。进程插件和本机用户拥有同样的系统权限 |
| `node` / `role` / `hub_id` | 宿主提供的目标或可信计量来源、宿主角色和队列目的身份。没有配对中心时最后一项为空 |
| `phase` / `preview` | 公开写操作确认时会重新生成预览并比较，再把已批准的预览传给实现。预览中不要引入临时时间、随机值或不稳定顺序 |

同一能力 ID 的替换实现必须保持版本、作用类型、可见性和字段语义。宿主检查前三项及实现声明的 JSON Schema。业务语义需用兼容性测试保证。声明的额外能力可在通用表单中使用，页面不会加载第三方 JavaScript。

## 依赖和授权

执行中可发送 `host.call`，宿主用调用者相同的目标和主体路由。以下例子是依赖请求和宿主响应。

```jsonl
{"jsonrpc":"2.0","id":"child-1","method":"host.call","params":{"capability":"pricing.list","input":{}}}
{"jsonrpc":"2.0","id":"child-1","result":{"rates":{}}}
```

必须先在清单声明 `requires`。依赖如非公开读取，另需本机经营者明确授予。读操作和预览都不能触发写依赖。能力清单中的 `grants` 和 `missing_grants` 说明当前授权情况，可选依赖未获授权时插件仍可自行降级。以下命令仅示范操作形态，需换成声明该依赖的实际插件 ID。

```bash
agentdrome plugin authorize my-reporter --allow pricing.list
agentdrome plugin authorize my-reporter --allow pricing.list --apply
agentdrome plugin authorize my-reporter --apply
```

`--allow` 可以重复。每次授权替换全部清单，最后一条撤回全部。也可安装时一并授予。CLI 管理在目标机器本机执行。Linux 0.3 也可从有相应委托的中心网页安装、授权或[交接状态库](../v0.3/handoff.md)。私有授权如 `account.resolve` 会接触真实凭据，请只交给经过审查的插件。

### 宿主提供的依赖信息

在 `invoke` 帧中，宿主通过与 `params` 同级的 `resolved` 按能力列出当前目标已声明、可解析且调用者有权使用的依赖。Rust SDK 可用 `ctx.resolutions()` 读取。该快照只描述实现和授权，后续 `host.call` 仍需逐次核验。依赖实现和回调使用同一份注册表快照。

- `id`、`version` 标识程序，外装程序另有已安装文件的 SHA-256 `digest`。存在显式绑定时提供 `bound:true`。`cursor_version` 和 `parallel` 分别用于游标兼容和获准的并行刷新。
- 对已授权的私有依赖，随包调用者还能看到目标的 `permissions`、`grants`、`requires` 和能力的 `effect`。外部调用者对私有写依赖仅额外看到前两项。未提供某字段不能推断它已获批准或为空。
- 本机代理按应用检查 `gateway.filter.request`、`gateway.filter.privacy`、`gateway.filter.event`。每个独立程序只能选择一次，需明确绑定、私有只读、只声明 `model-content`，且 `grants` 和 `requires` 均为空。控制器仅核对配置和授权。发送方核对整份清单后才把原文交给已批准的处理器。具体输入、返回格式和可变字段见[处理器契约](../../plugins/filters/README.md#调用约定与验证)。

本机 `proxy.configure` 的 `filters` 输入按顺序列出每个 `stage` 和 `id`。控制器在预览中补全 `version`、`digest`、`timeout_ms=2000` 与 `on_error=stop`，确认时重新核对。调用者不能覆盖超时和失败策略。已启用路由和各次尝试保留当时确认的处理顺序与程序信息，不把它们当作计量数据。

### 流式回调与计量

普通依赖调用每次执行最多 256 次。`host.call_many` 按输入数扣减，空批和无效调用也计次。每次随包 `gateway` 流式执行另有最多 4096 次单条 `host.call`，仅供 `gateway.filter.event` 使用。其他能力、批量调用、第三方协议实现均不能占用这份单独额度。网关只对已授权的本机成功 SSE 流启用事件处理。三个处理阶段每次调用的期限均为 2 秒，不延长整条流的期限。

流式能力通过 `host.emit` 单向通知宿主。网关向客户端先发状态（如 `{"status":200,"sse":true}`），再发若干 `{"chunk":"Base64"}`。`pending_observation` 暂存在宿主内存中，`observation` 交给实际发送端入账。中心固定转发在中心入账，本机代理在本机入账。计量通知不会作为响应发给客户端。非流式执行拒绝该通知。

网关在放行事件前独立提取计量。处理器拒绝、超时或返回非法结果时，发送方只在私有响应中标明失败阶段 `filter_failure`。已经发出 SSE 响应头时宿主会中断传输，不补造公共帧、不重发。路由记录保存当次批准的 `filters` 及失败阶段，计量仍使用实际收到的结构化上游数据。

## 实现建议

Rust 实现可依赖仓库中的 `crates/plugin-sdk`，以 `serve(manifest, handler)` 启动。其他语言直接遵守上述行协议，参照[单文件 Python 示例](../../examples/sample-quota/plugin.py)。使用 `AGENTDROME_PLUGIN_DATA` 作为自己的持久化目录，`AGENTDROME_HOST` 是宿主可执行路径。调用依赖请使用 RPC，不直接编辑别的插件的数据。宿主清空默认继承环境后按需提供用户目录、终端、图形会话、代理、平台和显式配置。授权只约束宿主 RPC，不构成操作系统沙箱。
