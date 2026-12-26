# Agentdrome 用量与配额

四个可执行插件通过宿主交换 JSON，单机和 Hub 都使用同一套账本接口。每个插件只访问自己的私有状态。运行时无需启动 CC Switch 或旧 telemetry 服务。

| 插件 | 对外能力和状态 |
| --- | --- |
| usage | `usage.collect` 读取本机会话。缓存只保存计量字段、文件标识摘要和修订游标。 |
| pricing | `pricing.quote` 根据本地价目表估算费用。`pricing.list` 和 `pricing.save` 在本机查看和编辑费率。 |
| sync | `telemetry.sync` 组织采集与写入，`telemetry.health` 返回采集状态。按节点、应用和用量或额度通道维护游标、预写批次和待发送队列。Hub 用私有 `telemetry.observe` 接收网关响应计数，用 `telemetry.flush` 重试本机入账。 |
| telemetry | `telemetry.summary`、`telemetry.history` 和 `telemetry.quota` 返回账本数据。`telemetry.import` 仅接收本机历史快照。内部写入使用 `telemetry.ingest`，插件互换用 `telemetry.export` 与 `telemetry.restore`。 |

## 单机采集

```sh
agentdrome invoke telemetry.sync --app codex --input '{"quota":false}'
agentdrome invoke telemetry.sync --app codex --input '{"quota":false}' --apply
agentdrome invoke telemetry.summary --input '{}'
agentdrome invoke telemetry.history --input '{"app":"codex","limit":40}'
agentdrome invoke telemetry.quota --input '{"app":"agy","limit":40}'
agentdrome invoke telemetry.health --app codex --input '{}'
```

不带 `--apply` 只预览同步意图。控制台手动同步默认只采集用量，点击“刷新”只读取现有账本。CLI 省略输入时同时采集用量和配额。`quota:false` 跳过可能联网的原生额度查询，`usage:false` 只采集配额。定时同步默认关闭，由宿主按 `AGENTDROME_SYNC_SECONDS` 配置，最小间隔 10 秒，定时拉取配额另需 `AGENTDROME_SYNC_QUOTA=1`。

在 `telemetry.health` 查看独立的 `usage.last_success` 和 `usage.last_error`。首次采集前 `usage` 是空对象。顶层 `last_success` 可能来自配额。最近确认的用量批次会报告尚待入账的 `usage.remaining` 条记录和 `usage.deferred` 个待重试项。未升级的账本或未提供精确计数的采集插件可能缺少这些字段。顶层 `pending` 是已入账但等待上报的批次数。

- Codex 使用 `AGENTDROME_CODEX_HOME`、`CODEX_HOME`、`~/.codex` 中第一个已设置的路径，扫描 `sessions` 和 `archived_sessions` 下的 `rollout-*.jsonl` 及 `.jsonl.zst`。优先读取单次请求计数，缺省时按累计差值计算。识别重复快照、父线程回放前缀、分页基线和压缩请求的空快照补记。缺少父会话、父关系冲突、残缺压缩文件等情况推迟重读，体现在 `deferred`。部分写入的 JSON 尾行等待下一次扫描。
- Antigravity 默认读取 `~/.gemini/{antigravity-cli,antigravity}/brain/*/.system_generated/logs/transcript_full.jsonl`，可用 `AGENTDROME_AGY_HOME` 指定 Gemini 根或应用根。未设置时优先使用 `GEMINI_CLI_HOME`，再回退到默认路径。只统计已完成的 `PLANNER_RESPONSE`，同一步骤保留最后状态。缺模型标记为 `unknown`。当前不会读取私有原生对话库恢复缺失的模型或耗时。
- Linux 下按应用同步也包含 `agentdrome launch` 创建的独立原生账号与 Gemini 供应商目录，包括仍保留在磁盘的旧配置修订。原生适配器通过私有能力 `runtime.transcripts` 返回目录，采集器只读取其中同格式的日志，使用原有游标及会话 ID 去重。路径和账号 ID 不会随账本上传。直接查询 `usage.collect --app codex` 或 `--app agy` 时，`managed_profiles` 是发现的目录数。适配器禁用或发现失败时该值为空，`deferred` 加一，默认目录仍可采集。清理磁盘目录不会移除历史账本。原生配额仅针对当前可查询的官方登录。
- `input` 是未缓存的输入，`cache_read`、`cache_write`、`output` 单列。价格插件从私有目录 `data/pricing/rates.json` 读取每百万 Token 的美元单价，直接调用 `pricing.quote` 时可使用 `rates` 传入测试价目表。下面只有示例单价，未内置实际模型报价。

```json
{
  "demo": {"input":"1", "output":"4", "cache_read":"0.5", "cache_write":"1"},
  "demo@fast": {"input":"2", "output":"8", "cache_read":"1", "cache_write":"2"}
}
```

可以在本机 CLI 或能力表单中预览、保存单个模型档位。使用内置计价插件的应用共用本机费率表。使用 `pricing_model` 指定的计价模型，省略时使用 `model`。`default`、`standard`、`auto` 或留空使用模型基础单价。其他档位按原名匹配，`fast` 和 `priority` 各自配置。保存会完整替换一个档位，未填的缓存单价为未知，零价需显式填 `"0"`。只影响后续计价，不回溯修改历史。

表单和 `pricing.save` 使用原始模型名。费率表用单个 `@` 分隔档位，模型名内部的 `@` 在表中写成 `@@`。例如模型 `demo@fast` 的基础单价键为 `demo@@fast`，模型 `demo` 的 fast 档位仍使用 `demo@fast`。档位名不能含 `@`。若旧表曾使用带 `@` 的模型别名，请先备份，核实歧义键对应的模型和档位后重新保存，原键不会自动改写。以下价格仅供演示。

```sh
agentdrome invoke pricing.list
agentdrome invoke pricing.save --input '{"model":"demo","tier":"priority","input":"2","output":"8","cache_read":"1"}'
agentdrome invoke pricing.save --input '{"model":"demo","tier":"priority","input":"2","output":"8","cache_read":"1"}' --apply
```

费率使用最多 12 位小数的字符串，金额最多 18 位。旧账存量金额标注为 `recorded`，表示来源已记账，不能用于证明供应商实际计费。根据价目表计算的金额标为 `estimate`。特殊档位或非零分项没有对应单价时金额保持 `unknown`。汇总中的 `cost_usd` 只包含已知部分，另列 `recorded_usd`、`estimated_usd` 和 `unknown_requests`。

## 中心网关用量

`telemetry.summary` 和 `telemetry.history` 默认查询 `channel=sessions`，包含本地会话和导入的历史。Hub 可单独查询 `channel=gateway`。一条请求可能同时出现在本地日志和网关响应里，两个通道不能相加。历史日汇总覆盖规则只影响会话通道，完整快照保留两个通道。

```sh
agentdrome invoke telemetry.summary --input '{"channel":"gateway","app":"codex"}'
agentdrome invoke telemetry.history --input '{"channel":"gateway","limit":20}'
```

网关成功响应包含可解析的计量字段时，宿主以认证节点名义调用 `telemetry.observe`。使用 `source=gateway`、`gateway:` 前缀 ID 和响应报告的服务档位，保留可用的延迟、首 Token 时间与状态码。计量字段来自响应，金额仍为本机价目表估算。计价插件不可用时按未知金额入账。

中心观测先进入 Hub 私有的 `data/sync/gateway.db`，按节点、应用和 ID 去重，只存计量字段。投递到本机账本前保存这次报价，未收到完整确认时保留待投记录。宿主定期对仍有配对关系的节点分应用调用一次 `telemetry.flush`，每次最多 50 条，冲突批次拆成单条重试。没有向上游重新发送推理请求的步骤。节点会话补传和 Hub 自身积压相互隔离。

在 Hub 查看 `telemetry.health` 的 `gateway_pending` 和 `gateway_pending_by_node`。未配对的原始节点会一直暂停重试。缺少响应计数、插件未运行或宿主在首次持久化前退出时，实测账本仍可能缺项。

## 断线和重复投递

每次同步一个应用的默认实例，最多处理 80 批用量，每批最多 500 条。每批入账后检查 45 秒预算，达到预算就暂停，配额另行处理一次。`usage.has_more` 为真时再次同步即可继续。新发现的计量记录按时间从新到旧加入索引，原有游标保留，读取最后一页前复查会话是否变化。同一记录在不同目录的副本若时间相同且计数不同，保留原值并延后重试。

应用间及用量和配额通道间的失败相互隔离。空窗口或查询失败不会产生成功的额度观测。每次写入前先保存完整批次及当前中心身份，本机接收确认后，同一 SQLite 事务推进游标、保存采集进度并为已配对 Node 加入发送队列。Standalone、Hub 和未配对的 Node 只在本地入账。之后配对不会自动发送未配对期间的历史。

初次扫描较大目录时，插件分段保存已解析文件的计量缓存，完整索引和游标分开提交。中断后可再次同步。若出现 `usage_ingest_conflict`，账本中已有同一标识的不同数据。同步会保留该批次并暂停推进此应用的用量游标，避免丢掉未确认的记录。请核对历史数据及导入的节点映射，单纯重试无法消除冲突。

宿主仅在 Hub 确认后用 `telemetry.ack` 删除对应 `telemetry.pending` 队首。确认同时核对批次 ID 和摘要 `digest`，摘要绑定节点、应用、通道、中心身份、批次 ID 和内容。崩溃重试复用已有请求或观测 ID，按宿主验证的节点、记录类别、应用、业务 ID 去重。更高修订覆盖原生明细，较旧重放不覆盖最新版本。未知金额允许补价。源已记账费用不会因为价格目录变化重复加价。

### 更换中心

1. 切换前暂停定时采集，让原节点服务连到原 Hub。分别运行 `agentdrome invoke telemetry.health --app codex` 和 `agentdrome invoke telemetry.health --app agy`，确认 `pending` 均归零。向新中心迁移历史前先核对并备份原中心账本。单纯更换连接地址、保留中心 ID 和证书，不影响队列。
2. 若已更换中心，`pending` 包含所有待传批次，`paused` 为当前中心无权接收的批次。只给新中心发送配对后采集的新批次。要补齐旧中心，先停节点服务，用 `agentdrome pair list` 确认当前中心，再依次执行 `agentdrome pair remove <当前中心ID>`、`agentdrome pair add <原中心公钥文件> --endpoint wss://<原中心地址>:<端口>`。核对原中心身份后重启节点，等原中心可发送的批次清零，再切回新中心。不要手改队列目标。
3. 旧版未绑定身份的批次、原中心证书已丢失的批次会保持暂停。可用本机 `telemetry.export` 逐页保留计量历史，核对新旧账本。`telemetry.restore` 是全量替换，不能把两个已有账本自动合并。

时间均为 Unix 秒。查询可传 `node`、`app`、`provider`、`model` 与半开区间 `[from,to)`。`model` 仅适用于用量。明细和配额按时间倒序，`limit` 为 1–500，`offset` 从 0 开始。日汇总以一行保留 `requests`、`at` 和 `end`，只在窗口完整覆盖该日时计入。

## 一次性导入

先暂停旧采集并用 SQLite 备份功能生成各源的一致快照。请检查旧节点标识到新节点 ID 的映射，确保中心与本地副本映射到同一台机器。以下示例使用占位路径与节点 ID。

```sh
agentdrome invoke telemetry.import --input '{
  "sources":[
    {"path":"/backup/server.db","node_map":{"old-uuid":"node-a"}},
    {"path":"/backup/usage-ledger.db","node":"node-a","utc_offset_minutes":480},
    {"path":"/backup/quota-history.db","node":"node-a"},
    {"path":"/backup/cc-switch.db","node":"node-a","utc_offset_minutes":480}
  ]
}'
```

1. 预览在内存副本执行，检查 `sources`、`before`、`after`、`duplicates`、`conflicts` 和 `excluded`。`sources` 是每份原始快照的计数，含重叠项。`after` 为按规则去重后账本中的可见合计。`excluded` 为保留但未纳入报表的账本行数。
2. 核对无误后在同一条命令加 `--apply`。显式 `dry_run:true` 将强制模拟。确认前若源计量数据或目标账本变更，会中止本次写入。导入只修改 Agentdrome 本机账本，不回灌旧服务或自动分发历史数据。多节点历史建议直接在 Hub 导入。
3. 快照以只读、不可变模式打开，拒绝 WAL、SHM 或 journal 旁文件。仅投影请求、日汇总、额度观测和窗口字段。不会读取密钥、供应商设置、错误正文、节点令牌或消息，也不会迁入旧任务、展示配置和鉴权状态。旧表中的节点 ID、供应商 ID 和模型名作为计量维度保存，请按敏感数据保管导出快照。
4. 中心已提交历史优先，其次为客户端账本、CC Switch，最后是原生采集。同键且值不同的低优先级历史只报告冲突。按节点、应用和时间区间处理日汇总覆盖。高优先级明细与低优先级日汇总重叠时整条汇总不计入，避免拆分无明细的合计。若两端历史都不完整，请按 `excluded` 核对原快照。中心优先使用原始 UTC 边界，旧库仅有日期时使用显式分钟偏移，未传时采用执行导入机器的本地时区。
5. 同节点、应用、模型且四项 Token 相等的成功代理请求和会话记录，在前后 600 秒内按代理优先展示。时间近且计数恰好相同的独立请求可能被归并，原始行仍保留在完整快照中。
6. 原生 Codex 使用 `codex_session:thread-v1:<分段ID>:<序号>`，补记使用 `usage:<响应ID>` 后缀。AGY 使用 `agy:<会话ID>:<步骤>`。映射为同一节点后，重复扫描同键同计量的记录会保留导入的原价。旧版自定义请求 ID 无法自动关联时，应按时间窗口比对导入结果。

## 替换和验证

`telemetry.export` 以 `{"cursor":null,"limit":100}` 开始，后续传上一页 `next`。`next:null` 即结束。`telemetry.restore` 接收 `{"page":...}`，验证摘要链、源版本、行唯一键、页序与目标变化，最后一页原子替换。恢复前的账本在传输期间仍可查询。宿主回读目标，独立核对实际行内容和摘要，成功后再切换绑定。失败时原插件保留服务，目标私有目录可能已接收部分或完整副本。源版本变化需要从头开始。详见 [Python 替代实现](../../examples/alternate-telemetry/README.md)。

```sh
cargo test -p agentdrome-usage -p agentdrome-pricing -p agentdrome-sync -p agentdrome-telemetry
cargo build -p agentdrome-usage -p agentdrome-pricing -p agentdrome-sync -p agentdrome-telemetry
python3 -B plugins/sync/tests/isolated.py -v
python3 -B examples/alternate-telemetry/test_roundtrip.py -v
cargo build --workspace
python3 -B tests/framework/telemetry.py --bin "$PWD/target/debug/agentdrome" -v
```

测试使用临时目录和合成夹具。`isolated.py` 启动四个真实插件进程，由测试程序代理依赖调用，模拟断线、拒绝、重复投递和网关积压恢复。`tests/framework/telemetry.py` 通过真实 CLI 验证 235 行账本双向切换、损坏快照拒绝、并发读取、重叠历史和更换中心时的队列暂停与恢复。并发读取测试需允许本机监听 `127.0.0.1`。测试均不连接真实 Hub 或查询真实账户。
