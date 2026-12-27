# 独立用量简报

这个离线示例声明“流量简报”和“逐笔费用”两套视图，分别复用当前节点绑定的 `telemetry.summary` 和 `telemetry.history`。示例不读取日志、不保存状态，也不需要调用其他插件。控制台从清单读取布局，打开看板不会执行示例的 `invoke`。

在可信本机检查 [plugin.py](plugin.py) 后，从工程或发行包根目录运行下列命令。

```sh
agentdrome plugin install ./examples/sample-dashboard/plugin.py --trust
agentdrome plugin enable sample-dashboard --apply
agentdrome invoke report.sample
```

刷新控制台。示例的两个入口演示了不同的[导航声明](../../docs/framework/navigation.md)。在宿主的“数据”组打开“流量简报”，或从插件新增的“费用明细”组打开“逐笔费用”。试着用“整理导航”改名或移动这两个入口。停用插件后两个入口都会消失，重新启用时会恢复你保存的布局。

在“分析看板”的“报表视图”中也可选用这两张报表。在查询条件中查看实际请求的能力、时间范围和 JSON 参数。将同一份参数交给 CLI 可核对结果，例如 `agentdrome invoke telemetry.summary --input -` 从标准输入读取 JSON。所有时间范围都含起点、不含终点，时间戳单位为秒。

移除示例时执行下列命令。报表只依赖公开查询，移除它会保留用量、报价和采集设置。

```sh
agentdrome plugin disable sample-dashboard --apply
agentdrome plugin uninstall sample-dashboard --apply
```

## 视图声明

保留能力原有的字符串字段 `presentation`。在 `output_schema` 里增加可选的 `x-presentation` 对象，版本字段为 `version: 1`。控制台只处理已启用、无绑定歧义的公开只读能力。每个对象最多 16 个视图。

- `views[]` 需要唯一的 `id`、`title`、`placement`、`query` 和 `components`。当前位置是 `analysis`。
- `query` 只允许已审查的 v1 公开只读查询，包括 `telemetry.summary`、`telemetry.history`、`telemetry.quota`、`telemetry.quota_status`、`analysis.usage` 和 `analysis.quota`。查询参数由控制台产生。插件不能指定节点、URL、脚本、命令或自动采集操作。
- 每个视图最多 8 个组件。组件包含标题 `title`、类型 `type` 和 1 至 12 个字段 `fields`。可用类型为 `cards`、`chart`、`table`、`detail`。未识别类型按表格展示。图表依次读取标签和数值。详情页使用同一查询行，点击后直接展开字段。
- `rows` 指定受支持的结果数组，例如汇总的 `groups`、历史的 `records`。省略则展示顶层对象。每个字段用 `path` 指定字段名，例如 `requests` 或 `metadata_v2.outcome`。只显示各个查询和数据集约定的计量字段。用 `label` 指定名称，`format` 支持 `text`、`number`、`usd` 和 `time`。
- 本例沿用账本的 `groups` 粒度。同一模型可能出现在不同节点或应用，查看“分组详情”可核对各自来源。图表和卡片仅做展示，费用与统计由账本提供。
