# 宿主如何执行一次能力调用

本页供维护执行器与排查回调失败的开发者使用。安装和授权入口见[插件与套件](plugins.md)，协议见 [v1 插件开发](../framework/plugins.md)。

## Linux 配套构建

在可信源码树中从工作区根目录运行 `./scripts/framework build --offline`。只需要 Rust 主程序与插件时可运行以下命令。离线选项需要本地已有锁定的依赖。

```sh
python3 -B scripts/distribution.py build --offline
python3 -B tests/framework/v03/source.py --bin target/debug/agentdrome -v
```

[默认名单](../../apps/agentdrome/bundled.txt)按平台列出默认注册项。[构建脚本](../../scripts/distribution.py)核对本次 Cargo 构建实际产出的程序，在临时用户环境中执行默认程序的清单查询，再把目标平台、ID、SHA-256 和声明编入宿主。构建阶段会执行受审目录中的代码。开发产物旁的 `agentdrome-distribution.json` 供测试构建使用，运行时删除或替换它不会影响宿主判断。生产发布还需验证整个包的来源和签名，见[版本切换](updates.md)。

直接用 `cargo build --workspace` 会覆盖配套宿主。缺少编译期清单的程序仍可运行不打开注册表的诊断，不能启动常规服务。遇到 `Missing built-in program inventory` 时，用上述命令重建整套程序。受管升级不允许用环境变量覆盖默认目录。其它启动方式下，`AGENTDROME_PLUGIN_DIR` 只能选择含相同程序的目录。

开发构建仍产出 29 个默认插件程序用于兼容性对照。Linux 正式包只分发其中 26 个，其余三个使用宿主中登记的处理器。停用、重新启用和切换兼容实现仍按插件 ID 管理，安装同名文件无法覆盖静态处理器。旧版升级需使用可识别新布局的[管理 CLI](../framework/node-rollout.md)。

## 查询目标机的服务选择

在要检查的机器上执行下列命令。查询使用本机服务当前登记的清单和绑定。若服务未运行，只读清单，不启动待检查的程序。输出中的 `node` 是实际执行机器，`generation` 是当前注册表快照的代际。命令不接受 `--node`。

```sh
agentdrome --json plugin resolve instance.list --app codex --instance default
agentdrome --json plugin resolve instance.list --app codex --version 2
```

`--version` 指能力契约版本，默认 1。第二条演示版本不兼容。v1 调用始终请求契约 1，程序自身的发布版本不参与排序。查询成功只说明拿到了报告。检查 `selected`、`error` 和 `candidates[].reason` 后再决定如何处理。

- `via=binding` 表示命中显式绑定。依次优先匹配应用及实例、仅应用、仅实例、全局。整组共享同一实现，同级存在冲突时须重新绑定。旧记录可能只有同组另一能力的绑定。
- `via=target_owner` 表示目标受保护且没有适用的显式绑定，沿用该应用的原始所有者。已指定的实现缺失、停用、文件变化、版本或目标不符时，都不会改选其他插件。
- `via=unique` 表示未指定所有者，只有一个可选实现。多个候选均为 `eligible` 时，按应用或实例缩小范围或明确绑定。候选按插件 ID 排列，`omitted` 记录超出展示上限的数量。
- 此命令只解释路由。命中不会授予私有能力的访问权限，也不会绕过调用阶段或确认。

```sh
python3 -B tests/framework/v03/scope.py --bin target/debug/agentdrome -v
```

## 分开判断意图、就绪状态与执行实例

对已选中的实现或固定所有者，`plugin resolve` 在 `state` 中返回以下字段。未绑定且没有唯一选择时，`state` 为空，请查看 `candidates`。查询不会启动被诊断的程序。

| 字段 | 含义 |
| --- | --- |
| `plugin`、`intent` | 所有者及启用选择。显式停用为 `disabled`，重启保持停用。程序丢失不改写这个选择。 |
| `availability` | 就绪为 `ready`，缺少必需服务为 `waiting`，固定实现无法使用为 `failed`，已停用则为空。可在 `dependencies.chain` 查看依赖路径。 |
| `execution`、`active` | 当前目标、应用、实例、能力及契约版本的在途调用数。运行中为 `running`，空闲为 `idle`。停用后尚有旧调用退出时显示 `draining`，全部退出后为 `disposed`。 |
| `generation` | 当前服务的运行代际。顶层 `generation` 标识整份配置。两者分别计数，重启后重新建立，不能跨进程比较。 |

例如一个提供帮助和简报的插件缺少汇总服务时，可以继续使用帮助。单次进程完成或业务请求被拒绝后，活动数会回落，能力仍可接收下一次请求。

宿主只跟踪实际遇到的节点、应用、实例和服务版本，不提前展开通配范围。更改绑定、授权或程序时，先在该范围内重新选择实现，再沿必需依赖查找受影响的调用方。发布按提供者到消费者的次序进行。撤回沿用旧图的相反次序。缺少提供者或循环等待不影响独立能力。可选依赖在调用时检查。

进程内的活动图最多记录 512 个请求目标、4096 个顶点和 16384 条依赖边。超出跟踪范围的原生查询仍要经过完整的调用校验。没有当前活动代际时显示 `0`，不能据此建立常驻订阅。

```sh
cargo test --locked --offline -p agentdrome-core lifecycle::graph
python3 -B tests/framework/v03/dependencies.py --bin target/debug/agentdrome -v
python3 -B tests/framework/v03/lifecycle.py --bin target/debug/agentdrome -v
```

## 在途调用与撤权

宿主为每个调用生成独立标识，保留父调用、路由快照、目标、阶段和截止时间。依赖只能在该目标的同一应用与实例内解析。v1 的 `host.call` 只接受 `capability` 和 `input`，`host.call_many` 只接受 `capability`、`inputs` 和 `timeout_s`。输入对象内部的同名键不会改变宿主的目标或授权。读取和预演不能经回调发起写入。

- 读取与预演使用固定的注册表快照。其他插件的变化不影响当前调用，新增授权只对新请求生效。
- 停用、卸载、更换程序摘要或撤回任一授权会使相关插件的旧调用失效。所有已加入的子服务都在检查范围内，子调用返回后也会检查。立即重新授权不会恢复旧调用。
- 网关在公开帧入队前检查授权。本机 HTTP 消费响应头和正文时、节点 WebSocket 等到写入窗口并完成序列化后都会复核。慢连接上的撤权只会中断该调用。已经交付的内容和已经产生的外部副作用无法撤回。待处理的计量观测仍由宿主处理。确认写入继续经过原有排他门禁。
- 依赖进程的错误正文不会转交给调用方。两个随附程序在本机调用时可接收发行表列出的固定操作提示，例如账号需要补录密钥。含动态字段的错误不匹配固定文案。遇到超时、撤权或不明结果时，先检查目标状态与回执。

```sh
python3 -B tests/framework/v03/context.py --bin target/debug/agentdrome -v
cargo test --locked --offline -p agentdrome-core --lib execute::stream_tests
```

## 如何解释来源与故障

- `plugin list` 中的 `source` 表示本机发行登记或用户安装，`execution` 表示执行方式。旧节点可能省略这两个字段。`builtin` 保留给旧版显示，失败的默认槽位也保留这个标志，不能用它判断是否可以调用。
- 宿主在登记及派发时核对文件。Linux 默认程序经核验后使用打开的文件描述符启动。启用、增加授权和绑定均需重新核对。停用与撤销不依赖原文件完好。不要对已配套的程序再次执行 `strip`。
- 发现 `file_changed` 时，恢复该宿主对应的原程序。对外部安装可用可信的相同版本修复登记。空摘要、符号链接和损坏的文件不能取得发行授权。随包可选程序也需显式安装和审批。
- `plugin doctor`、`plugin list` 和 `capabilities` 使用已有清单。没有缓存的旧版登记会提示修复。已启用的旧版程序可在正常启动时由宿主按登记摘要检查后发现一次并缓存。已停用的旧程序可在[安装与更新](plugins.md)重新信任同一文件，修复保留原启用意图。
- 同名冲突期间双方隔离。若旧外部程序拥有受保护数据，在旧版中完成交接后再升级。普通外部程序可显式解绑、停用和注销。宿主继续隔离遗留数据，停服后将 `data/<ID>` 移至独立私有归档目录，保留备份再重启。新版本会记住已卸载程序的数据归属。更早版本已经卸载且未记录冲突的目录可能缺少归属信息，升级前应核对备份。

## 进程调用

1. 宿主确定目标和有效绑定，核对操作权限及阶段。注册表只在获准检查候选程序或确有需要发现清单时使用 `Backend::discover`。
2. `Executor` 校验输入，构造当前调用可见的依赖摘要。宿主私有能力不能通过依赖列表发布。调用方不接收注册表或完整授权表。
3. 宿主核验程序后通过 `Backend::invoke` 派发。`ProcessV1` 使用独立工作目录、筛选后的环境和一对标准输入输出管道。写完含换行符的请求帧即记为已派发。
4. `Session::next` 返回一次流式事件、一次回调或最终结果。前两者携带继续调用所需的会话。进程协议实现负责 JSON-RPC 帧、请求 ID 以及等待退出。宿主按原调用链处理依赖，逐项核对权限、阶段和预算。最终结果在预演以外按输出契约校验。

普通调用上限 90 秒，流式调用 600 秒，清单发现 5 秒。等待子调用和下游消费流式事件均计入上层时限。调用链最多 8 层，同一能力不能递归。普通回调额度为 256，批量请求按项计数，空批次或格式错误也消耗额度。指定流式能力的独立额度不能用于其它能力或批量调用。

## 排查结果

| 现象 | 该核对的事项 |
| --- | --- |
| 回调收到 `-32001` | 先按原请求 ID 关联失败的回调，核对声明、授权、目标绑定和当前阶段。父调用可以继续处理其他请求。 |
| `plugin_protocol` | 核对帧边界、最终 ID、结果与错误互斥、退出状态和输出契约。日志不得写入协议输出。 |
| `cancelled` 或 `plugin_timeout` | 检查流消费者和父调用期限。宿主丢弃活动进程会话会结束直接子进程。 |
| 受管写入报告 `outcome_unknown` | 请求已经派发，宿主无法据此确认是否生效。先查目标状态、业务回执和审计记录，禁止自动重发。 |

在 Linux 的完整开发构建目录，用以下命令回放合成程序的回调、无消费者事件、错位回执及真实超时。最后一项需要约 90 秒。

```sh
cargo test --offline --locked -p agentdrome-core process::tests
python3 -B tests/framework/v03/process_v1.py --bin target/debug/agentdrome --deadline -v
```
