# 安装、编写和替换插件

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
- 普通绑定只改变操作路由。切换账号库、同步队列或受管目录前，先备份并检查待传批次。只有账本支持通用快照搬迁。插件私有数据保留在 `data/<插件ID>`。
- 用量账本的六个必需能力为 `telemetry.ingest`、`summary`、`history`、`quota`、`export`、`restore`，后五项同样使用 `telemetry.` 前缀。可选的 `telemetry.import` 也跟随账本切换。替代实现没提供该能力时，旧实现不会偷偷接收迁入。
- 宿主固定页大小上限 100，核验版本、游标、页链、回执和目标实际回读内容。失败保留源绑定，目标可能有未启用的暂存或完整副本。切换期间控制查询仍能读取原实现，写入串行等待。参考[完整快照示例](../../examples/alternate-telemetry/README.md)。
- 相同 ID 的不同程序不能直接覆盖当前实现。升级时用新 ID 并核对迁移。若安装文件损坏，重新安装完全相同的文件与摘要可恢复原授权和绑定。卸载要求外部插件已禁用且没有绑定，注销后保留原可执行副本和私有数据。

### 共享状态和绑定范围

`capabilities` 和本机快照的 `groups` 数组提供每组的 `scope` 与 `members`。远程快照只列出公开成员，开发替换实现请以目标主机的本机清单为准。绑定任意成员会展开整组，预览中的 `bindings` 列出将写入的记录，`replaced` 列出会被覆盖的旧记录。解除绑定需匹配原实现和范围。

| 共享状态 | 绑定范围 | 同一实现必须提供的能力 |
| --- | --- | --- |
| 账号目录 | 全局 `global` | `account.list`、`account.get`、`account.save`、`account.remove`、`account.resolve`、`account.import` |
| 供应商目录 | 全局 `global` | `provider.list`、`provider.get`、`provider.save`、`provider.remove`、`provider.resolve`、`provider.references`、`provider.offers`、`provider.receive`、`catalog.import` |
| 费率表 | 全局 `global` | `pricing.list`、`pricing.save`、`pricing.quote` |
| 采集和补传队列 | 按应用 `application` | `telemetry.sync`、`telemetry.health`、`telemetry.ack`、`telemetry.pending`、`telemetry.observe`、`telemetry.flush` |
| 受管 CLI 的供应商选择和会话目录 | 按目标 `target` | `provider.activate`、`provider.deactivate`、`runtime.launch`、`runtime.transcripts` |

全局实现的清单应省略 `apps` 和 `instances`，或将它们设为空数组。绑定时也应省略 `--app` 和 `--instance`。调用时仍可指定应用来筛选目录内容。跨应用引用检查、中心分发和模型报价始终使用各自的全局实现。

队列按应用定时调度，清单须明确列出 `apps` 并支持 `default` 实例。绑定队列时建议指定 `--app`。实例只能使用 `default`。按目标绑定可指定应用和实例。若实现仅声明一个应用或实例，宿主会自动补齐对应的空参数。

旧版本若曾按应用或实例绑定全局目录或计价，升级后该组会暂停调用并提示重新绑定。选择之前实际保存数据的实现，检查预览中的旧记录后再确认。下面用内置账号目录演示恢复步骤。

```bash
"$AD" plugin bind account.list accounts
"$AD" plugin bind account.list accounts --apply
```

## v1 进程协议

宿主为每次发现或调用启动一个进程。输入输出为 UTF-8 单行 JSON-RPC 2.0，结尾 LF，单帧含换行最多 8 MiB。插件将最后一条响应写入 stdout 并正常退出。stdout 不能放启动横幅或调试日志。宿主不把 stderr 返回给调用者。清单发现限时 5 秒，一般调用 90 秒，流式转发 600 秒。每次调用内的跨插件请求按序发送，最多 256 次回调，调用链深度上限 8，禁止循环依赖。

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

`--allow` 可以重复。每次授权替换全部清单，最后一条撤回全部。也可安装时一并授予。安装、授权和账本搬迁只接受目标机器上的本机 CLI。私有授权如 `account.resolve` 会接触真实凭据，请只交给经过审查的插件。

流式能力通过 `host.emit` 单向通知宿主。当前网关按顺序发出 `{"status":200,"sse":true}`、若干 `{"chunk":"Base64"}`，并可附带一份独立的 `{"observation":{...}}` 通知。原始观测仅交给中心的计量实现，节点获得协议状态和响应字节。非流式执行拒绝该通知。

## 实现建议

Rust 实现可依赖仓库中的 `crates/plugin-sdk`，以 `serve(manifest, handler)` 启动。其他语言直接遵守上述行协议，参照[单文件 Python 示例](../../examples/sample-quota/plugin.py)。使用 `AGENTDROME_PLUGIN_DATA` 作为自己的持久化目录，`AGENTDROME_HOST` 是宿主可执行路径。调用依赖请使用 RPC，不直接编辑别的插件的数据。宿主清空默认继承环境后按需提供用户目录、终端、图形会话、代理、平台和显式配置。授权只约束宿主 RPC，不构成操作系统沙箱。
