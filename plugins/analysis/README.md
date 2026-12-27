# 用量与配额分析

`analysis` 用宿主解析到的 `telemetry.history` 和 `telemetry.quota` 读取本机或中心结果。分析不持有数据库路径，不触发采集、刷新配额、补价或模型请求。CLI 与 Web 看板使用相同的只读接口。

## 用量趋势、费用排行与性能

```sh
./agentdrome invoke analysis.usage --input '{"from":1706716800,"to":1709222400,"utc_offset_minutes":480,"granularity":"day","group_by":"node_model","channel":"sessions"}'
```

- 时间单位为 Unix 秒。范围为 `[from,to)`。UTC 偏移是整段查询固定的分钟数，默认 0，东八区为 480。按本地整点、午夜、周一和自然月起点构造 `hour`、`day`、`week`、`month`。跨夏令时转换时请分段查询。
- 基础筛选沿用请求历史，包括 `node`、`app`、`source`、`provider`、`model`、`instance`、`tier`、`effort`、`status` 和账号条件。`channel` 默认 `sessions`，网关用量选择 `gateway` 单独查看。`kind` 可以只选 `detail` 明细或 `daily` 日汇总。
- `total`、`details`、`daily` 和 `unbucketed` 都采用账本汇总格式。金额为精确美元字符串，分别保留已记录、估算和价格未知请求。未缓存输入、缓存读和缓存写互不重复。缓存命中占比按 `cache_read / (input + cache_read + cache_write)` 计算，分母为零时未知。
- 账本只选取完整落入查询范围的日汇总。小时趋势不拆日汇总。跨越当前时区桶边界的日汇总也单列到 `unbucketed`，它已经计入总计和排行。趋势各桶与单列金额之和等于总计。`trend` 按时间升序只返回有数据的桶，最多 2048 个，空档不推算。
- `group_by` 支持 `model`、`node`、`node_model`、`app`、`provider` 和 `account`。排行默认按费用降序，`limit` 默认 100、最多 500。`offset` 与 `limit` 只影响排行，检查 `group_count` 和 `has_more` 即可翻页。节点内账号须同时指定 `node` 和 `app`。同名 ID 只有通过 `account_map` 显式映射才跨机合并。

```sh
./agentdrome invoke analysis.usage --input '{"group_by":"account","account_map":[{"node":"desktop","app":"codex","account_ref":"a","alias":"work"},{"node":"laptop","app":"codex","account_ref":"b","alias":"work"}],"account_alias":"work"}'
```

下钻时把选中分组的 `filter` 合并到原筛选，将时间范围与桶的 `[from,to)` 取交集，用 `telemetry.history` 读取。仅查看请求时再传 `kind=detail`。没有可靠归属或已合并多个原始组的 `filter` 为 `null`。合并组可以从 `members` 选择原始成员。名称、隐藏、顺序与模型归类见[展示规则](../display/README.md)。

按供应商分组时，已有绑定的记录用 `node`、`app` 和 `provider_ref` 定位，未绑定的记录用 `unbound_provider` 匹配原始标识。例如先按 `provider=_codex_session` 查询，再点开引用为 `work` 的分组，明细会同时保留原查询条件和该节点、应用的绑定条件。若旧账本未声明所需的精确字段，或旧分析插件只返回宽泛的 `provider` 条件，控制台会关闭该分组的下钻入口。

Grok Build 的 `grok_session` 明细按提示词和模型合计，可能包含多次请求。它们计入用量与费用，数量单列于 `performance.prompt_model_groups`，不参与单次请求的性能统计。合并查看旧代理时请[按来源分开核对](../telemetry/README.md)。

`performance` 仅统计请求明细。每项延迟返回样本数、均值（毫秒）和占明细的比例。有效的零耗时参与均值，缺失值不参与。后续 Token 间隔先对每个请求计算 `(latency_ms - first_token_ms) / (output - 1)`，再对有效请求取平均。输出少于两个 Token、计数未知、时间缺失或首 Token 晚于结束均跳过此项。失败率分母只含状态已知请求，优先使用成功计数，再参考明确结果和 HTTP 状态码。`status_coverage` 单列已知状态占比。没有分母时比例和均值为 `null`。

## 配额历史、周期和预测

```sh
./agentdrome invoke analysis.quota --input '{"app":"codex","utc_offset_minutes":480,"channel":"sessions","limit":20}'
```

- 使用配额历史的筛选条件，可额外传 `metric` 选择指标键。`limit` 与 `offset` 分页对象是独立曲线，每页默认 20、最多 100。`to` 缺省为当前秒之后一秒。预测截止时间 `as_of` 是请求右边界和当前秒之后一秒中的较早者。
- 节点、应用、供应商、目标及其绑定修订、指标和单位确定一条曲线。账号显示别名不会合并不同目标的余额。迟到样本按观测时间排序，同秒采用账本观测 ID 顺序。失败观测单列 `failed_observations`，不补零。绘图最多保留 500 个点，包括首尾和分段极值。峰值、速率和周期计算使用全部原始样本。
- `current` 和 `previous` 分别显示当前与上个可见观测区间。重置时刻属于新区间。尚未到达边界时，重置时间变动超过 60 秒会另开区间。没有上次重置证据时从可见首个样本开始并标记 `partial_start`。已过重置而没有新观测、或目标绑定已变更时，旧曲线的 `current` 为 `null`。
- `channel` 只选择周期费用的用量渠道。周期费用 `cost` 只取同节点、同应用、与目标账号和供应商引用相符且完整落入区间的记录。缺乏可靠目标身份时为 `null`。同一身份多个额度窗口可能含相同请求，**各窗口费用不可相加**。
- 速率取同周期内最新连续单调片段的变化量除以时间，包含中间空闲时段。已知重置时相邻样本间隔不超过一小时，缺乏重置时不超过十分钟。百分比至少增长一个百分点。余额型指标可按剩余量下降速度推算。最新变化距查询时点超过十分钟、最近观测失败、剩余时间不足以在重置前耗尽等情况不输出预测，`reason` 给出原因。`observed_exhaustion` 区分已经观察到的耗尽和线性推算。
- 超过 256 次宿主子查询、25 万配额点或 6 MiB 结果时应缩短范围或减少每页数量。账本快照在读取中变更会终止整次查询并提示重试。旧账本没有快照标识时只能检查乱序和重复键。

运行 `cargo test -p agentdrome-analysis` 以及 `python3 -B tests/framework/analysis.py -v` 可以检查边界、迟到样本、费用精度、页间变更和替代账本的一致性。
