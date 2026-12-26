# 本机模型代理

默认关闭。只有显式启动的本机代理客户端使用这条路径，普通启动和[中心固定转发](custody.md#转发范围和诊断)保持原状。启用、检查状态和离线比较均不会探测上游。真实请求可能计费。

## 固定供应商启动

在持有本机 API Key 的设备上运行 `agentdrome serve`，或启动已安装的用户服务。在「账号与供应商」中保存同一应用的本机 API 账号和供应商。也可以在本机控制台的「本机代理」预览、启用或停用。下例使用发行包根目录，把 `PRIMARY` 设为 `provider.list` 返回的 Responses 供应商 UUID。AGY 的应用名为 `agy`。

```bash
AD=./agentdrome
"$AD" invoke provider.list
"$AD" proxy status codex
"$AD" proxy enable codex --provider "$PRIMARY"
"$AD" proxy enable codex --provider "$PRIMARY" --apply
"$AD" launch codex --proxy
```

执行 `--apply` 前核对地址、完整模型 ID、账号与供应商修订，以及可见正文的协议实现。`proxy status` 中 `enabled=true` 且 `ready=false` 表示配置已暂停，先检查修订、绑定和依赖，再重新预演和确认。`ready=true` 只表明本机核验通过。每次确认都会使该应用原有代理会话失效。单一供应商始终固定，不转移或重试。

## 选择原文处理阶段

仅随包的 `gateway` 可对本机代理启用处理器。默认全部关闭。每个程序都以当前用户身份运行，先审查来源，再按[分别安装和绑定](../../plugins/filters/README.md#分别安装和绑定)在目标机器上操作。安装、启用和绑定只准备候选。执行 `"$AD" proxy status codex` 时，`available_filters` 列出符合权限和绑定要求的候选，`route.filters` 才是当前路由批准的顺序。

| 阶段 | 处理器能读取什么 | 内置网关接受的变更 |
| --- | --- | --- |
| `request` | 完整的原始 POST 请求，包括消息和工具参数 | 只能把顶层 `store` 设为 `false`，仅支持 Codex Responses 和 Chat Completions |
| `privacy` | 上一步处理后的完整请求，仍含待清除的内容。跳过第一步时会看到原始请求 | 只能清理顶层 `metadata`，保留其中的 `user_id` 和 `safety_identifier` 及原值。提示词、工具参数和附件仍会传给上游 |
| `event` | 上游成功 SSE 响应的完整事件块，含空行、工具调用和输出文本 | 逐块放行原始字节或中断流。普通 JSON 响应和上游错误不交给它 |

每个阶段和每个程序最多选择一次，可以跳过任意阶段。网关核对请求范围后按表中顺序执行，GET 跳过前两步。宿主转交正文时不附加供应商密钥、请求头和调用方凭据。正文自身携带的敏感信息仍对相应程序可见。设置 `store=false` 不能保证上游不留存内容。

### 在本机确认

沿用上面的 `AD` 和 `PRIMARY`，以下示例为一个 Responses 供应商选择三个程序。第一条只预览。核对所有候选、处理顺序、插件 ID、版本、程序摘要和原文范围后，再执行带 `--apply` 的命令。

```sh
"$AD" proxy enable codex --provider "$PRIMARY" \
  --filter request=filter-store --filter privacy=filter-metadata --filter event=filter-events
"$AD" proxy enable codex --provider "$PRIMARY" \
  --filter request=filter-store --filter privacy=filter-metadata --filter event=filter-events --apply
"$AD" proxy status codex
```

使用支持处理阶段的本机控制台时，打开目标机器的「本机代理」，选定供应商后展开「可选处理阶段」。勾选需要的项目，点击「预览启用」或「预览更新」，在「逐项核对原文访问授权」中逐项确认后提交。未出现可选项时，先检查程序是否已在本机安装、启用并按应用绑定。配对中心不能远程批准。

确认会替换本应用的整份代理配置，主供应商及备选使用同一组处理器。要保留已有的备选、权重、重试许可或处理阶段，须在重新配置时一并指定。确认后重新启动代理客户端。前台运行 `"$AD" serve` 时保留该终端，在第二个终端执行配置和启动命令，两端使用相同的数据目录。

### 停止处理与检查失败

只关闭部分处理阶段时，在控制台取消相应勾选，或重新预览并确认仅保留所需 `--filter` 的完整命令。单供应商去掉全部处理器可使用下列命令。要停止整个代理，按[停止和恢复](#停止和恢复)操作。

```sh
"$AD" proxy enable codex --provider "$PRIMARY"
"$AD" proxy enable codex --provider "$PRIMARY" --apply
```

已批准的程序被禁用、版本或绑定发生变化时，配置会暂停。先核对差异再确认，网关不会绕过缺失的步骤。

每次处理限 2 秒，原请求和各次处理结果分别限 4 MiB。每块事件连同分隔符限 256 KiB，每条流最多处理 4096 块，空行和心跳也占用次数。每块都要校验程序摘要并启动单独进程，长流启用前建议先跑[长流回归](verification.md#长流与大批量回归)。

- 请求或隐私阶段失败时，客户端收到固定的 400 或 502 错误。网关不会取用供应商凭据或发送该次模型请求。具名调用方已经预留的尝试仍计入当日预算。
- 流已开始后拒绝事件、超时、超限或尾块不完整会中断连接。已放行的内容无法收回，不会追加错误事件或自动重发。用 `"$AD" proxy history codex` 检查当次 `filters` 和 `filter_failure`，处理失败记为 `denied`。
- 路由结果和上游计量分别记录。已收到的终态用量仍可能计费，即使后续事件被拒绝。缺少可靠用量时按未知处理，先核对[网关记录](#计量和扩展)和供应商账单。

## 停止和恢复

```bash
"$AD" proxy disable codex
"$AD" proxy disable codex --apply
"$AD" launch codex
```

停用会阻止该应用的新代理会话和请求。已发出的请求仍可能完成并计费。Linux 原生客户端使用独立的 `proxy-profiles` 目录，`--proxy` 不能同时指定账号或实例。普通启动继续使用原有配置。退出客户端不会停用代理，也不会删除独立目录内的会话。

维护前先结束代理客户端，再停止常驻进程。前台运行时按 Ctrl+C，用户服务用 `"$AD" service stop --apply`。恢复时按原数据目录和监听参数运行 `serve`，或执行 `"$AD" service start --apply`。重启保留配置和已用预算。用 `proxy status` 核对每个应用，按需重新确认，再重新启动客户端取得新会话。中断请求先核对历史与上游账单，服务不会自动续发。

## 可选的多供应商路由

Codex 和 AGY 初始分别绑定 `routing-fixed`，升级时保留已有明确选择或通配绑定。安装策略不会改变选择。先按[路由选择与离线对比](../../plugins/routing/README.md)比较策略、安装并绑定 `routing-ordered` 或 `routing-weighted`，再重新确认代理。下例把 `BACKUP` 设为另一供应商 UUID，允许在证据充分时重试。省略 `--allow-retry` 时只尝试策略首次选出的目标。

```bash
"$AD" proxy enable codex --provider "$PRIMARY" --weight 2 --candidate "${BACKUP}:5" --allow-retry
"$AD" proxy enable codex --provider "$PRIMARY" --weight 2 --candidate "${BACKUP}:5" --allow-retry --apply
```

- 最多追加 7 个互不重复的 `--candidate UUID[:权重]`。主备必须同应用、同协议及实现、同完整模型 ID。权重为 1 至 1000，默认 1。确认会固定全部修订、策略、顺序、权重与重试授权。每个候选都可能收到完整请求并产生费用。
- 固定策略只使用主供应商。顺序策略先考虑健康目标，再考虑未知目标，同级按输入顺序选择。顺序和权重策略都会排除不健康目标。连续失败 3 次后熔断 60 秒，冷却后只放行一个试探，成功后清零。按应用、供应商修订和账号修订分别记录，无主动探测。
- 权重策略将健康和未知目标一起排序，新会话按权重乘以剩余比例选择。只采信匹配供应商及账号修订、未过期且最近 300 秒内的明确余量。授权范围内的同一余额池使用最近观测，同秒取较低值。明确为 0 时排除，未知时保留原权重。
- 在最近 256 条记录中，同次启动、同一配置和授权下的成功线路可作为已有会话的首选。已耗尽、被撤权或发生熔断的线路不会因会话粘性继续使用。重试重新核对候选。详见[路由输入及策略](../../plugins/routing/README.md)。
- 回退时先预演 `"$AD" plugin bind routing.select routing-fixed --app codex`，核对后加 `--apply`。再按[固定供应商启动](#固定供应商启动)重新确认单一供应商并启动客户端。

仅随包 `gateway` 支持自动重试。必须已选非固定策略、明确允许重试，并且此前每次尝试的终态都已确认落盘，均属于下面两类之一。

- `unsubmitted` 表示发送前发生非超时连接失败。
- `rejected` 表示收到 HTTP 429 和完整的非流式 JSON 限流错误，如 `rate_limit_exceeded`、`rate_limit_error` 或 `RESOURCE_EXHAUSTED` 配合代码 429。出现用量、内容、未知字段或冲突代码就不能重试。

重试前重新核对授权、版本和剩余候选，每个供应商至多尝试一次。单独的 HTTP 429、503、超时、断流、已开始返回内容、可能计费、取消、回执缺失或结果未知都会停止自动重试。客户端 SDK 自行发起的重试会形成新的请求。

## 协议和启动方式

默认按原始字节转发同一协议的请求与成功响应，包含 JSON、SSE 和工具调用。启用[原文处理阶段](#选择原文处理阶段)后，只有明确批准的请求字段可以更改。内置实现不做跨协议转换。

| 供应商协议 | 应用 | 支持的 POST 路径 | 客户端 |
| --- | --- | --- | --- |
| `responses` | `codex` | `/v1/responses`、`/v1/responses/compact` | `launch codex --proxy` 或兼容程序 |
| `chat` | `codex` | `/v1/chat/completions` | Chat Completions 兼容程序 |
| `anthropic` | `codex` | `/v1/messages` | Anthropic Messages 兼容程序 |
| `gemini` | `agy` | `/v1beta/models/模型:generateContent`、`:streamGenerateContent`、`:countTokens`，也支持 `v1` | `launch agy --proxy` 或兼容程序 |

前三种供应商的上游地址通常以 `/v1` 结尾。Gemini 可配置根地址或固定版本，固定版本必须与请求一致。Gemini 模型支持 `demo` 和目录原始 ID `models/demo` 两种写法。全部协议支持 `GET /v1/models`，Gemini 另支持 `GET /v1beta/models`。仅 Gemini 流式生成允许查询参数 `alt=sse`。单个请求上限 4 MiB。未支持的协议、路径、模型或授权会被拒绝，网关不跟随重定向。

用 `agentdrome proxy exec codex -- /absolute/path/to/trusted-client` 启动其他**可信程序**。它和它的子进程能读到下面的环境变量。请限制调试日志和子进程继承。

- `AGENTDROME_PROXY_URL`、`AGENTDROME_PROXY_MODEL`、`AGENTDROME_PROXY_KEY` 分别提供本机入口、模型和临时凭据。应用入口只接受 `127.0.0.1`。
- Responses 和 Chat 还设置 `OPENAI_BASE_URL`（含 `/v1`）及 `OPENAI_API_KEY`，客户端使用 Bearer 认证。
- Anthropic 设置 `ANTHROPIC_BASE_URL` 和 `ANTHROPIC_API_KEY`，客户端使用 `x-api-key`。上游版本固定为 `2023-06-01`。
- Gemini 设置 `GOOGLE_GEMINI_BASE_URL` 和 `GEMINI_API_KEY`，客户端使用 `x-goog-api-key`。

每次启动发放一个 8 小时本机会话，每个应用最多 64 个。凭据仅在常驻进程的内存中有效，服务重启需重新启动代理客户端。控制台令牌、中心转发凭据与本机代理凭据互不通用。浏览器和配对节点无法获取本机会话。

## 限制调用方与排查结果

仅随包 `gateway` 支持[具名调用方](../../plugins/callers/README.md)。调用方必须获准使用主供应商的当前修订及精确模型，备选只取授权交集。配置后用 `"$AD" launch codex --proxy --caller build` 或 `"$AD" proxy exec codex --caller build -- /absolute/path/to/trusted-client`。每次发送前从当日 UTC 预算中预留 1 次，重试单独预留，预留成功后不返还。未带 `--caller` 的可信本机命令不受该调用方预算约束。

```bash
"$AD" proxy history codex --offset 0 --limit 25
"$AD" invoke caller.audit --app codex --input '{"caller":"build","limit":25}'
```

控制台中展开「查看路由记录」，或按 `request_id` 查看同一逻辑请求的各次尝试，用 `attempt` 对照调用方审计。`proxy history` 每页最多 100 条，每个应用保留最近 256 条已结束的完整记录和全部进行中记录。更早的记录只长期保留去重所需的尝试 ID、应用、宿主启动标识与终态，并单独保留已关闭的请求 ID。任一尝试归档后，该请求不能再追加重试。去重记录随使用增长。

重启后，新宿主首次有效选路时将两个应用遗留的进行中尝试记为 `unknown`，不会据此增加供应商失败次数。调用方在首次预留时独立收尾并释放旧并发。此前只查列表仍可能看到旧占用。

## 计量和扩展

网关仅把使用量、状态、耗时和经筛选的标识交给计量链。上游错误正文和任意请求头不会返给调用方。代理不将原始正文写入账本或重试队列。客户端与实际供应商如何保留内容取决于各自的配置。

本机记录进入实际发送设备上的 `gateway` 渠道，`metadata_v2.source_ref` 为 `proxy:local`。账本暂时不可用时重试计量入账，原请求不会重发。未返回用量时标为未知，Chat 流式请求可由客户端显式要求用量尾帧。会话采集独立运行，两个渠道不可直接相加。

```bash
"$AD" invoke telemetry.history --input '{"channel":"gateway"}'
"$AD" invoke telemetry.health --app codex
```

可替换的私有写能力为 `gateway.local.responses`、`gateway.local.chat`、`gateway.local.anthropic`、`gateway.local.gemini`。外部实现必须声明 `model-content` 和 `network` 权限，并明确获授 `provider.resolve` 和 `proxy.resolve`。这些权限能接触原始正文和供应商凭据。插件以本机用户运行，只安装和授权已审查的实现。

安装、授权、启用后，先预览并确认按应用绑定，如 `agentdrome plugin bind gateway.local.chat PLUGIN_ID --app codex`，核对后加 `--apply`。随后再次确认本机代理。控制器记录外部实现的 ID、版本和已安装文件摘要。协议发送方必须在取密钥前再次核对本机路由、授权、模型及端点。外部协议实现无法使用具名调用方、原文处理阶段或自动重试。源码入口为 `plugins/gateway/src/main.rs`，回环测试见[工程验收](verification.md)。
