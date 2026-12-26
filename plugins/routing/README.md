# 路由选择与离线对比

`routing.select` 是私有、只读的 v1 能力。三个实现分别编译为独立进程，只对调用方提供的一份快照计算排序。它们没有网络、密钥、账本或其他插件的调用授权。路由结果只是一项建议。执行方负责核验授权、选择尝试时机和实际发送。

## 用同一组数据比较

在发行包的根目录执行以下命令。全部标识均为示例。也可以将命令中的 `./agentdrome` 替换为工作区的 `target/debug/agentdrome`。

```sh
./agentdrome --json invoke routing.compare --app codex --input - <<'JSON'
{
  "version": 1,
  "protocol": "chat",
  "model": "demo",
  "fixed": "10000000-0000-4000-a000-000000000001",
  "now": 1000,
  "authorized": [
    {"id": "10000000-0000-4000-a000-000000000001", "revision": 1},
    {"id": "10000000-0000-4000-a000-000000000002", "revision": 1},
    {"id": "10000000-0000-4000-a000-000000000003", "revision": 1}
  ],
  "candidates": [
    {"id": "10000000-0000-4000-a000-000000000001", "revision": 1,
     "protocol": "chat", "model": "demo", "health": "healthy", "failures": 3, "last_failure_at": 999},
    {"id": "10000000-0000-4000-a000-000000000002", "revision": 1,
     "protocol": "chat", "model": "demo", "health": "healthy", "quota_percent": 0},
    {"id": "10000000-0000-4000-a000-000000000003", "revision": 1,
     "protocol": "chat", "model": "demo", "health": "healthy", "weight": 4}
  ]
}
JSON
```

示例中固定策略选择尾号 1，健康顺序策略跳过正在熔断的 1，选择 2，权重策略又跳过已明确耗尽额度的 2，选择 3。返回的 `policies` 按固定、顺序、权重排列。`routing.compare` 由随包启用的 `routing-fixed` 提供，仅允许在本机比较内置算法。未启用的候选也可比较。它不会检查真实供应商授权、联网、写入绑定或调用已安装的第三方策略。

## 切换实现

Codex、AGY 初次加载时分别绑定 `routing-fixed`。升级时已有显式选择或旧的通配绑定优先。安装和启用其他实现不会改变它们。以下命令只把 Codex 改为健康顺序策略，执行前先核对绑定预览。

```sh
./agentdrome plugin install ./agentdrome-routing-ordered --trust
./agentdrome plugin enable routing-ordered --apply
./agentdrome plugin bind routing.select routing-ordered --app codex
./agentdrome plugin bind routing.select routing-ordered --app codex --apply
```

使用 `agentdrome-routing-weighted` 和 `routing-weighted` 安装及选择权重策略。回退时执行 `./agentdrome plugin bind routing.select routing-fixed --app codex --apply`。明确绑定的实现停用或损坏时，调用应停止。手动解绑后如果同时启用多种实现，须重新指定绑定。详见[插件管理](../../docs/framework/plugins.md)。

## 调用契约

- 宿主指定本机、应用、`default` 实例和只读阶段。Codex 可用 `responses`、`chat`、`anthropic`，AGY 可用 `gemini`。请求中的 `model` 是完成目录解析后的精确模型 ID。
- `authorized` 来自发送方核验后的授权目录，列出 1 至 32 个供应商 UUID 及正整数修订。`candidates` 列出本次允许考虑的 1 至 32 个候选。每项必填 `id`、`revision`、`protocol`、`model`。`fixed` 必须指向其中一个候选。未知 ID、未授权修订、重复 ID、无效类型或多余字段使整次输入失败。协议或型号不匹配的项只会出现在排除清单。
- `now`、`last_failure_at` 使用同一时钟的 Unix 秒。执行方提供最近的健康检查结果及连续失败次数，按供应商修订隔离。健康顺序和权重策略优先使用 `healthy`，随后才是 `unknown`，排除 `unhealthy`。连续失败至少 3 次时，从末次失败起熔断 60 秒。缺失末次失败时间时保持熔断。冷却后标记为 `half_open`，发送方须限制并发试探并在成功后清零。策略不会自己主动探测。
- 健康顺序策略在同一健康级别按输入次序排列。固定策略只保留显式选择，不自动参考健康、权重或额度切换。硬性禁止的路由应在生成授权集合前撤除。
- 权重策略接受 `weight` 1 至 1000，默认 1。`quota_percent` 表示同一绑定下仍有效的**剩余百分比**，显式 0 排除该路由。未知或过期值应省略或传 `null`，保留原权重。普通请求将权重乘以剩余比例。提供逻辑请求 UUID `request_id` 后，使用加权 rendezvous 哈希排序，重试沿用同一 UUID。两种键均缺省时直接按有效权重排序，供确定性比对。
- 会话只允许传入已经脱敏的 `session_hash`，格式为 64 位小写十六进制。它优先于 `request_id`，结合供应商 ID、修订和配置权重决定顺序。健康级别和候选集稳定时，非零余额波动不会改变会话归属。撤权、熔断或额度耗尽的目标不能借粘性继续使用。
- 请勿传入提示词、正文、工具参数、地址、密钥、原始会话 ID 或响应片段。输入中自报的授权只能作为离线对比数据。真实调用方须独立生成授权集合。

## 重试约束

返回的 `version`、`policy`、`decision`、`reason`、`candidates` 和 `excluded` 解释本次选择。列表只包含 `id`、`revision` 和理由。首次建议为 `send`，安全重试建议为 `retry`，其余为 `stop`。每次最多采用排序中的首项。执行前重新检查授权、修订、模型与实际协议，核验失败即停止。不能直接沿候选列表逐个尝试。

每次重试前，执行方应传入完整 `attempts`，并提供明确的 `allow_retry: true`。每个尝试必须填写供应商 `id`、`revision`、`state`、`stream_started` 和 `possibly_billed`。已尝试目标不能再次选择。固定策略不会重试。

| 上一次及更早的尝试 | 顺序和权重策略 |
| --- | --- |
| 每次均确认 `unsubmitted` 或 `rejected`，且两个标志均为 false | 可选择另一个未尝试且仍然有效的目标 |
| 已开始流式传输、可能计费、`submitted`、`unknown`、`failed`、`cancelled` 或 `success` | 停止 |
| 缺字段、修订已变、授权已撤销、重复尝试或请求参数无效 | 拒绝输入，停止 |

超时、断流或单独一个 HTTP 状态码无法证明上游未处理该请求。调用方无法证明时应使用 `unknown`，同时拒绝自动重发。源码验收入口为 `cargo test --offline -p agentdrome-routing` 和 `python3 -B tests/framework/routing.py -v`。
