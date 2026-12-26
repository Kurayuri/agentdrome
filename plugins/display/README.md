# 排行展示规则

默认插件 `display` 精确保留原模型名。候选插件 `model-rules` 实现本地 CC Switch Telemetry 的 `model_rules.rs` 中与展示相关的归类方式。两者只接收应用名、原模型和展示规则，不读取账本、价格、原始请求或账号配置。

在 [analysis.usage](../analysis/README.md) 中传入 `display` 可调整当前查询的排行。省略时按原始维度分组。本机 Web 可选择将规则保存在当前浏览器。CLI 例子如下。

```sh
./agentdrome invoke analysis.usage --input '{"group_by":"node","display":{"nodes":[{"id":"node-a","name":"工作机","order":1},{"id":"node-b","name":"工作机"},{"id":"archive","hidden":true}]}}'
```

`nodes` 以节点 ID 为键，`models` 以归类后的模型名称为键。两者分别作用于节点、模型和节点与模型组合的排行。每类最多 256 项，ID 不允许重复。同一维度映射到相同名称时合并。显式 `order` 从小到大排列，其余按费用降序。隐藏的原始组数和合计在 `hidden_count`、`hidden_total` 中给出。总计、趋势、计价模型和历史账单保持原值。合并分组的 `filter` 为空，`members` 最多列出 100 个原始成员和各自的明细筛选，`member_count` 为实际成员数。

## 在切换前比较

候选程序随包分发。在本机核对程序来源后安装并启用。

```sh
./agentdrome plugin install ./agentdrome-model-rules --trust
./agentdrome plugin enable model-rules --apply
./agentdrome invoke model-rules.compare --input '{"items":[{"app":"codex","model":"demo-4-high"}],"view":"base"}'
./agentdrome invoke analysis.usage --input '{"display":{"candidate":true,"view":"series"}}'
```

`candidate=true` 只为本次查询调用候选。直接调用 `model-rules.compare` 返回原值、投影值和变更数量。需要长期使用时，先预览 `./agentdrome plugin bind display.resolve model-rules`，再加 `--apply` 执行。选择 `display` 可切回精确实现。未在查询中指定展示视图时保留精确模型名。

| 视图 | 处理方式 |
| --- | --- |
| `exact` | 原始模型名 |
| `base` | 去掉末尾已知推理强度或 `-thinking` |
| `series` | 先执行 `base`，再保留连字符分隔的前两段 |
| `family` | 保留第一段 |
| `custom` | 按次序执行 1 到 64 条规则 |

```sh
./agentdrome invoke analysis.usage --input '{"display":{"candidate":true,"view":"custom","rules":[{"kind":"stripEffort","appType":"codex"},{"kind":"prefix","pattern":"demo-4","target":"Demo 4 系列"}]}}'
```

`appType` 可限定应用。`stripEffort` 只去掉一次已知后缀。`stripSuffix` 使用逗号分隔的 `pattern`，`keepSegments` 使用表示正整数的文本。`exact`、`prefix` 和 `glob` 第一次匹配时返回 `target`。`prefix` 匹配整段或连字符边界。`glob` 只有 `*` 和 `?` 为通配符，分别匹配任意长度和单个 Unicode 字符。
