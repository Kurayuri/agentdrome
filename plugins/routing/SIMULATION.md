# 用合成请求比较路由

`simulation.compare` 只在本机计算。可以在启用新的生产策略之前，用相同输入对照三种算法的模型选择、额度消耗和估算费用。每次调用从头开始，计算结果不写入代理、账号库或账本。

`simulation` 是独立进程，只提供这一个本机只读能力，没有权限、依赖调用或 `routing.select` 绑定。它不探测上游、不读真实配额或价格表，也不分发请求、重试或执行输入代码。所有编号只在本次合成样本中有效。只提交合成模型名、意图标签和数值，请勿填写提示词、地址、密钥、账号或真实请求正文。

## 在本机运行

先用 `agentdrome plugin list` 检查状态。若发行包未启用此插件，在核实来源后执行以下命令中相应的步骤。已随包提供的插件跳过安装。

```sh
agentdrome plugin install ./agentdrome-simulation --trust
agentdrome plugin enable simulation --apply
```

下面的第一个候选健康状态不佳，第二个候选使用原型号，第三个候选更擅长编程但剩余量只够一个请求。

```sh
agentdrome --json invoke simulation.compare --app codex --input - <<'JSON'
{
  "version": 1, "fixed": 1,
  "pools": [
    {"id": 1, "since": 0, "spent": 0, "remaining": 125, "reset_at": 900}
  ],
  "candidates": [
    {"id": 1, "protocol": "chat", "model": "demo", "intents": ["general"],
     "health": "unhealthy", "rates": {"input": "3", "output": "4"}},
    {"id": 2, "protocol": "chat", "model": "demo", "intents": ["general"],
     "health": "healthy", "rates": {"input": "1", "output": "2"}},
    {"id": 3, "protocol": "chat", "model": "code-model", "intents": ["code"],
     "health": "healthy", "pool_id": 1}
  ],
  "requests": [
    {"at": 100, "protocol": "chat", "intent": "code", "model": "demo",
     "alternatives": ["code-model"], "input": 100, "output": 25},
    {"at": 101, "protocol": "chat", "intent": "code", "model": "demo",
     "alternatives": ["code-model"], "input": 100, "output": 25}
  ]
}
JSON
```

| 策略 | 依次选中 | 切换次数 | 已知估算小计（USD） | 缺价请求数 |
| --- | --- | ---: | ---: | ---: |
| 固定 `fixed` | 1、1 | 0 | 0.0008 | 0 |
| 有序 `ordered` | 2、2 | 0 | 0.0003 | 0 |
| 自适应 `adaptive` | 3、2 | 1 | 0.00015 | 1 |

第三个候选缺少价格，因此不能用自适应的小计断言它最便宜。第二个请求到来时，第一个请求已经用完池 1 的 125 个 Token，自适应策略改走候选 2。固定和有序策略独立计算，互不扣减。使用 `agentdrome plugin disable simulation --apply` 可停用模拟，实际路由选择和现有绑定保持不变。

## 输入与比较口径

- 每次指定一个应用和默认实例。Codex 支持 `responses`、`chat`、`anthropic`，AGY 支持 `gemini`。所有策略都要求候选的协议精确匹配。协议比较只判断这四种已知协议，未推断上游的工具、流式或具体模型支持情况。
- `version` 固定为 1。`candidates` 可填 1 至 8 项，`pools` 选填，最多 8 项。两类 `id` 分别为不重复的 1 至 8 整数。`fixed` 是候选编号。多个候选共用 `pool_id` 时在同一策略内共用余额，填写未知编号会拒绝整批。
- 候选的 `model` 是精确模型 ID。`intents` 是非空、不重复的偏好列表，取值为 `general`、`code`、`reasoning`、`summary`，分别表示通用、编程、推理、摘要。意图由合成请求直接给出，不读取正文推断。候选的 `health` 默认为 `unknown`，连续失败 `failures` 默认为 0。`last_failure_at` 若有值，不得晚于首个请求。
- `requests` 可填 1 至 128 项，按 `at` 从早到晚排列，同秒按数组顺序。时间均为 Unix 秒。每项的 `model` 是首选型号，`alternatives` 可明确允许最多 7 个不同的备选型号。省略时只允许原型号。模型名称不做模糊匹配或别名转换。
- `input`、`output` 是必填的新输入与输出计数。`cache_read` 和 `cache_write` 默认 0。四个计数互不重叠，每项为 0 至 10 亿的整数，也用于各备选模型的估算。每个候选的可选 `rates` 按同名四项填写每百万 Token 的最终美元单价。单价用非负十进制字符串，最多 7 位整数和 12 位小数。只有计数非零的分项需要价格，缺失或 `null` 为未知。使用公共计量模块精确计算费用，模拟不另外叠加服务等级或供应商倍率。
- 每个额度池用一个合成窗口表示。`since` 为窗口起点，不晚于首个请求。`spent` 和 `remaining` 为初始已用和剩余 Token，分别为 0 至 10¹² 的整数。`reset_at` 晚于起点。每次只从最终选中候选的池扣除四项合计。不推算下一窗口的额度，时间到达重置点即标为 `expired`。未指定池为 `unknown`。

### 选择与解释

固定和有序复用[实际路由](README.md)的 v1 校验与首次排序。固定只使用指定候选。有序优先健康候选，同级按输入顺序。它们均只选原型号，不看余额。自适应对每个明确允许的型号独立执行同一有序策略的协议、型号、健康与熔断检查，另排除已耗尽或剩余不足本次需求的候选。失败记录使用固定的初始样本，时间推进会影响熔断冷却，不虚构后续成功或失败。

余量足够时计算 `pressure_bps`。先求假设本次分配给该候选后的累计消耗比例，再减去窗口已过的时间比例。差值换算成基点并向远离零的方向取整。100 个基点等于一个百分点。例如，分配后已用 50%，窗口只过了 10%，则超前 4000 个基点。正值 `ahead` 表示按当前平均速度会提前耗尽，零或负值为 `within`。余额不足 `insufficient`、未知和过期都不计算该值。未知和过期按中性进度参与排序，不能由此推断有可用余额。

自适应逐项比较下列条件，先出现差异的一项决定胜负。胜者的 `reason` 解释它相对次优者的优势。其余可用候选以 `lost_on_` 加相应理由表示落选原因。

| 理由 | 含义 |
| --- | --- |
| `known_health` | 健康优于未知 |
| `intent_match` | 偏好包含本次意图的模型 |
| `quota_pace` | 消耗进度相对时间进度更慢 |
| `known_quota` | 进度并列时优先有测量依据的候选 |
| `model_preference` | 先看首选型号，再按备选型号声明顺序 |
| `candidate_order` | 仍并列时以原候选顺序决定 |

只有一项可用时为 `only_eligible`，没有可用项为 `no_eligible_route`。其他理由包括 `fixed`、`healthy_order`、`unknown_health`、`half_open`、`ordered_backup`、`protocol_mismatch`、`model_mismatch`、`not_fixed`、`unhealthy`、`circuit_open` 和 `quota_insufficient`。

### 结果

`result.network` 固定为 false。`result.policies` 按固定、有序、自适应的顺序返回。

- `selected` 和 `stopped` 分别计入选中候选和无候选的请求。`switches` 计算连续两次选中不同候选编号的次数，中间停止的请求不清空上一个编号。
- `estimated_usd` 为已知估算费用小计，`unknown_requests` 为选中但缺价的请求数。`unknown_quota_requests` 统计选中时没有有效余额的未知或过期请求。`over_quota_requests` 统计固定和有序策略仍选中余额不足候选的次数。此时余额减至零，按完整假想需求估价。选择不代表上游会接受，也不能作为实际账单。
- `decisions` 与输入请求一一对应。`index` 从 0 开始，`provider_id` 是合成候选编号，`model` 是所选型号，`reason` 说明决策。未选中时编号、型号与金额均为 `null`，不计入缺价。选中但缺价时该条的 `estimated_usd` 同样为 `null`。
- 每条 `decisions[].candidates` 按原候选顺序返回 `id`、`reason`、`quota`、`pressure_bps`、`remaining`。余额是分配此请求之前的 Token 数，过期或未知时为 `null`。

## 验证

在仓库根目录运行 `cargo test --offline --locked -p agentdrome-routing`，构建工作区后执行 `python3 -B tests/framework/simulation.py -v`。测试使用临时主目录和合成成本，核对 CLI 与独立进程输出、生产基线、停用和恢复、最大批次及拒绝越权输入。
