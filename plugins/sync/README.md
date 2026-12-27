# 同步、换用采集器与恢复投递

`usage.collect` 维护可重建的扫描索引，`sync` 持有已确认游标、暂存和补传，`telemetry` 负责已落账的计量历史。三个实现可以独立升级。按应用发现已启用、支持默认实例且能唯一选择的来源。定时扫描只处理可用来源，补传还会向已启用的队列插件查询已有目的地。

预览 `telemetry.sync` 时，`usage_collector` 显示本轮选中的采集器 ID。只查配额或旧宿主未提供解析信息时该字段为空。Claude Code、Gemini CLI、OpenCode、Pi 和 Grok Build 可分别安装[单应用采集器](../usage/README.md)，也可使用组合版 `extra-usage`。采集后请[核对旧账](../telemetry/README.md#其他会话来源与旧账核对)。

## 无客户端的第三个应用

在新的测试数据目录执行。`AD` 指向宿主可执行文件，`examples` 在发行目录或源码根目录。安装前检查示例文件，`--trust` 会允许它以当前用户身份运行。

```sh
"$AD" plugin install examples/sample-usage/plugin.py --trust
"$AD" plugin enable sample-usage --apply
"$AD" invoke telemetry.sync --app sample --input '{"quota":false}' --apply
"$AD" invoke telemetry.summary --input '{"app":"sample"}'
"$AD" invoke telemetry.health --app sample --input '{"diagnostics":true}'
```

再次同步同一条记录时，查询中的请求数不增加。如果节点在采集前已与中心配对，服务会向原中心补传。中心只需兼容的接收和账本实现。断网时可在节点查询，禁用或卸载 `sample-usage` 后旧批次仍能发送。未配对时产生的本机历史不会在将来自动转交给其他人。

节点已配对时，写入新的非空用量页前必须由本机账本提供 `telemetry.compare`，同步插件也需要对此能力的授权。出现 `usage_compare_unavailable` 时，本轮不会提交该页或推进游标。恢复原授权或切回可核对历史的账本后再同步。历史批次仍按原接收端投递，配额独立进行。不要通过重建索引把旧用量转给新中心。

同一页用量只能包含每个事件的一条记录。新旧格式的 Codex 补记 ID 指向同一事件时也算重复。出现 `usage_collect_or_price_failed` 时，请同时检查外部采集器是否在同一页返回多份副本或多个修订。同步会拒绝整页，保留上次确认的游标。修正采集器后重新同步，后续页面仍可以用更高修订更正已入账记录。

## 只换 Codex

随附的 `usage-rescan` 仅处理 Codex，以独立索引重读原始会话。新机器默认仍使用 `usage`。请先[备份](../../docs/framework/upgrade-0.2.md)，选在日志相对稳定的时候操作。使用自己的可执行文件目录替换 `DIR`，源码构建时可设为 `"$PWD/target/debug"`。

```sh
"$AD" plugin install "$DIR/agentdrome-usage-rescan" --trust --allow runtime.transcripts
"$AD" invoke telemetry.health --app codex
"$AD" invoke telemetry.summary --input '{"app":"codex","channel":"sessions"}'
"$AD" plugin bind usage.collect usage-rescan --app codex
```

先看 `result.review`。有 `continuable=true` 时再次运行同一条预演命令，或在控制台点「继续核对」。每段最多处理 32 页，每页至多 500 条，经过约 20 秒在页边界暂停。段间可重启。未完成时 `safe=false`，只写候选扫描缓存及本机核对进度。核对缓存包括游标、计数、数据版本摘要和事件标识摘要，不保存对话或待发请求正文。失效或超过一天未续跑的进度在后续核对时清除。

| 预演结果 | 接下来的操作 |
| --- | --- |
| `staged_batch` | 保持原绑定，等暂存批次完成入账，或在原绑定下再次同步 |
| `duplicate_event` 或 `comparison.missing_history` 大于零 | 核查候选事件 ID、旧别名和历史日志覆盖，保留原采集器 |
| `deferred` 大于零、覆盖不全或计量冲突 | 先修复缺少的父会话、未写完的日志或冲突，再次核对 |
| 账本、代际或报价版本变化 | 等数据稳定后重新预演。变化前的部分结果不能用于确认 |
| `safe=true` | 核对事件数、版本和价格差异，选择确认或保留原绑定 |

有运行中的宿主时，可在同一 CLI 入口使用 `"$AD" confirm 操作ID` 确认有效的最终预演。也可用下面的 `--apply` 重新预演并确认。确认时宿主在变更锁内从头核对全量历史，只有结果一致才发布绑定。自动预演和确认分别有约 300 秒的总预算，插件单次调用也受超时限制。确认期间其他写入可能等待，超时后保留原绑定。控制台显示结果未知时请先查绑定和审计。

```sh
"$AD" plugin bind usage.collect usage-rescan --app codex --apply
"$AD" invoke telemetry.sync --app codex --input '{"quota":false}' --apply
"$AD" invoke telemetry.summary --input '{"app":"codex","channel":"sessions"}'
"$AD" invoke telemetry.health --app agy
```

比对原有请求数、分项 Token、已知金额和未知数。`resume=false` 表示要按候选索引重扫，重扫条数不等于新增请求数。同一事件的历史高修订、原价和归属保留。切回时也要走同样的核对。

```sh
"$AD" plugin bind usage.collect usage --app codex
"$AD" plugin bind usage.collect usage --app codex --apply
"$AD" plugin disable usage-rescan --apply
```

## 从异常恢复

在「本机设置」展开投递与来源，或读取 `telemetry.health` 并附 `{"diagnostics":true}`。同一应用的会话、当前原生配额和各指定配额目标有各自进度。

| 字段或状态 | 含义 |
| --- | --- |
| `usage.remaining`、`deferred` | 索引中剩余行和暂时无法解析的来源。下次扫描重试 |
| `staged` | 已持久化、等待本机确认的批次。服务优先重试已保存的内容 |
| `pending`、`paused` | 等待中心确认的批次数，其中 `paused` 是不匹配当前中心的数量 |
| `schedule_paused` | 定时采集暂停。已保存的投递仍会重试 |
| `upgrade_hub` | 中心未确认支持新版格式。先升级中心读取端，禁止降格删除字段 |
| `hub_conflict`、`unconfirmed` | 冲突或未获完整确认。原批次留在队列，请核对中心和节点日志 |

同一批次部分冲突时，本机按回执位置隔离冲突行。回执缺字段、计数不符或位置矛盾时保留原记录。只在原问题已解决后重试隔离项，下面的 `1` 替换为实际编号。重试仍冲突时不要手工删除数据库行。

```sh
"$AD" invoke telemetry.conflicts --app codex
"$AD" invoke telemetry.retry --app codex --input '{"id":1}'
"$AD" invoke telemetry.retry --app codex --input '{"id":1}' --apply
```

原先有补传目标的用量冲突需先用本机 `telemetry.compare` 核对。若同一条明细已经有更高修订，且旧草稿被确认是重复项，预演会显示 `superseded=true`。确认时再次核对账本版本和重复回执，只移除这条隔离草稿。结果中的 `queued=false` 表示此次没有新增补传，中心是否收到过该事件仍需在中心核对。旧草稿不会重新入账，重试也不会把后来在其他配对状态下采集的修订转交原中心。

同版本的重复回执可能来自本机写入完成后丢失的确认。此时保持原投递安排。仅命中本机清理标记也无法证明中心已收到。已排队的其他记录继续按原目标补传。

旧中心身份由节点 ID 和证书指纹共同标识。更换中心、合并历史或迁移整个队列前，阅读[账本投递与迁入](../telemetry/README.md)和[状态组切换](../../docs/framework/plugins.md#共享状态和绑定范围)。
