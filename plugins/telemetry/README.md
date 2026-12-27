# Agentdrome 用量与配额

各计量插件通过宿主交换 JSON，单机和 Hub 都使用同一套账本接口。每个插件只访问自己的私有状态。运行时无需启动 CC Switch 或旧 telemetry 服务。

| 插件 | 对外能力和状态 |
| --- | --- |
| usage | `usage.collect` 读取本机会话。缓存只保存计量字段、文件标识摘要和修订游标。 |
| litellm、pricing | `pricing.quote` 根据离线目录或手工表估算费用。`pricing.list` 和 `pricing.save` 在本机查看和编辑手工费率。[计价插件与历史补价](../pricing/README.md) |
| sync | `telemetry.sync` 组织采集与写入，`telemetry.health` 返回采集状态。按节点、应用和用量或额度通道维护游标、预写批次和待发送队列。发送设备用私有 `telemetry.observe` 接收网关响应计数，用 `telemetry.flush` 重试本机入账。 |
| telemetry | `telemetry.summary`、`telemetry.history` 和 `telemetry.quota` 返回账本数据。`telemetry.import` 仅接收本机历史快照，`telemetry.maintain` 在本机按范围维护。内部写入使用 `telemetry.ingest`，插件互换用 `telemetry.export` 与 `telemetry.restore`。 |

定时采集、诊断和投递重试见[同步插件](../sync/README.md)。查看指定账号余额或原生窗口见[定向配额](../quota/README.md)。历史趋势、性能和配额周期见[分析查询](../analysis/README.md)。

## 单机采集

```sh
agentdrome invoke telemetry.sync --app codex --input '{"quota":false}'
agentdrome invoke telemetry.sync --app codex --input '{"quota":false}' --apply
agentdrome invoke telemetry.summary --input '{}'
agentdrome invoke telemetry.history --input '{"app":"codex","limit":40}'
agentdrome invoke telemetry.quota --input '{"app":"agy","limit":40}'
agentdrome invoke telemetry.health --app codex --input '{}'
```

不带 `--apply` 只预览同步意图。控制台手动同步默认只采集用量，点击“刷新”只读取现有账本。CLI 省略输入时按当前应用可用的采集器决定用量和配额选项。`quota:false` 跳过可能联网的原生额度查询，`usage:false` 只采集配额。定时同步默认关闭，由宿主按 `AGENTDROME_SYNC_SECONDS` 配置，最小间隔 10 秒，定时拉取配额另需 `AGENTDROME_SYNC_QUOTA=1`。

在 `telemetry.health` 查看独立的 `usage.last_success` 和 `usage.last_error`。首次采集前 `usage` 是空对象。顶层 `last_success` 可能来自配额。最近确认的用量批次会报告尚待入账的 `usage.remaining` 条记录和 `usage.deferred` 个待重试项。未升级的账本或未提供精确计数的采集插件可能缺少这些字段。顶层 `pending` 是已入账但等待上报的批次数。

- Codex 使用 `AGENTDROME_CODEX_HOME`、`CODEX_HOME`、`~/.codex` 中第一个已设置的路径，扫描 `sessions` 和 `archived_sessions` 下的 `rollout-*.jsonl` 及 `.jsonl.zst`。优先读取单次请求计数，缺省时按累计差值计算。识别重复快照、父线程回放前缀、分页基线和压缩请求的空快照补记。缺少父会话、父关系冲突、残缺压缩文件等情况推迟重读，体现在 `deferred`。部分写入的 JSON 尾行等待下一次扫描。
- Antigravity 默认读取 `~/.gemini/{antigravity-cli,antigravity}/brain/*/.system_generated/logs/transcript_full.jsonl`，可用 `AGENTDROME_AGY_HOME` 指定 Gemini 根或应用根。未设置时优先使用 `GEMINI_CLI_HOME`，再回退到默认路径。只统计已完成的 `PLANNER_RESPONSE`，同一步骤保留最后状态。缺模型标记为 `unknown`。当前不会读取私有原生对话库恢复缺失的模型或耗时。
- Linux 下按应用同步也包含 `agentdrome launch` 创建的独立原生账号与 Gemini 供应商目录，包括仍保留在磁盘的旧配置修订。[当前受管实现](../../docs/framework/managed-transfer.md)通过私有能力 `runtime.transcripts` 返回目录，采集器只读取其中同格式的日志，使用原有游标及会话 ID 去重。路径、对话正文和登录凭据保留在本机。来源证据支持的账号和供应商引用可以随计量上报。直接查询 `usage.collect --app codex` 或 `--app agy` 时，`managed_profiles` 是发现的目录数。当前受管实现禁用或发现失败时该值为空，`deferred` 加一，默认目录仍可采集。清理磁盘目录不会移除历史账本。原生配额仅针对当前可查询的官方登录。
- `input` 是未缓存的输入，`cache_read`、`cache_write`、`output` 单列。新安装默认使用离线 LiteLLM 目录。旧节点保留手工表及原有绑定，须显式迁入覆盖项再切换。详见[计价与补价指南](../pricing/README.md)。

## 其他会话来源与旧账核对

发行包附带[按应用启用的采集器](../usage/README.md)和五种应用共用的 `agentdrome-extra-usage`。它们须在有日志的设备上单独安装、启用。只提供默认目录的 `usage.collect`，没有启动客户端、管理供应商或查询额度的能力。确认程序可信后，从发行目录执行以下命令。`--trust` 允许插件以当前用户身份运行。最后两行分别预览、确认对 Claude Code 的用量采集。

```sh
./agentdrome plugin install "$PWD/agentdrome-usage-claude" --trust
./agentdrome plugin enable usage-claude --apply
./agentdrome invoke telemetry.sync --app claude --input '{"quota":false}'
./agentdrome invoke telemetry.sync --app claude --input '{"quota":false}' --apply
```

| 客户端 | `--app` | 账本 `source` | 旧请求键前缀 |
| --- | --- | --- | --- |
| Claude Code | `claude` | `session_log` | `session:` |
| Gemini CLI | `gemini` | `gemini_session` | `gemini_session:` |
| OpenCode | `opencode` | `opencode_session` | `opencode_session:` |
| Pi | `pi` | `pi_session` | `pi_session:` |
| Grok Build | `grokbuild` | `grok_session` | `grok_session:` |

Gemini CLI 和 Antigravity 分属 `gemini` 和 `agy`。每个应用单独推进游标，`telemetry.health` 中的 `usage.checkpoint.source_id` 为应用名加 `_session`。本机日志不足以证明账号和供应商时，`metadata_v2.evidence` 保持 `unknown`。中心接收计量字段、稳定事件 ID、来源和本次报价，不需要安装解析器。卸载插件会停止新的解析，已入账记录和已确认目的地的待传批次仍保留。

导入 CC Switch 快照时，请核实原节点映射。相同节点、应用、事件 ID、计数口径及四项 Token 匹配时，重扫认作已有明细，沿用导入金额，不创建新的上传批次。不同 ID 不能仅凭前缀合并。旧库中明确写入的零美元保留为已记录，未提供金额时保持未知。需要估算历史未知金额时，先预览 `telemetry.reprice`。

**Grok Build 每条会话明细表示一个提示词在一个模型上的合计。** 同一条可能包含多次 API 调用。`requests` 按一条计，`telemetry.summary.prompt_model_groups` 标出其中可识别的合计条数。`telemetry.sources` 在相应来源显示 `request_unit=prompt_model` 和 `proxy_matching=aggregate_only`。若同一时段还导入过旧代理明细，只有单行符合下文 600 秒规则时才会排除会话行。多次调用的拆分明细可能与提示词合计重复，请按来源分别核对，不要把两组相加。

```sh
./agentdrome invoke telemetry.sources --input '{"app":"grokbuild"}'
./agentdrome invoke telemetry.summary --input '{"app":"grokbuild","source":"grok_session"}'
./agentdrome invoke analysis.usage --input '{"app":"grokbuild","source":"proxy"}'
./agentdrome invoke telemetry.exclusions --input '{"app":"grokbuild"}'
```

`source` 精确匹配账本当前的来源，可用于 `telemetry.summary`、`telemetry.history`、`telemetry.reprice` 和 `analysis.usage`。筛选遵循原通道及覆盖规则，不恢复已排除的行。`proxy` 指导入的旧代理明细，原生网关另选 `channel=gateway`。压缩后会话日汇总的来源为 `retained_sessions`，无法再按原来源或提示词拆分。

## 归属与证据

在 `telemetry.history` 展开 `metadata_v2`。受管来源可按请求时间附带来源引用、配置修订、实例、账号和供应商引用。配置选择与客户端实际核实分开。若历史证据不足，保留未知，尤其是共享钥匙串或从其他目录复制的会话。原始目录和会话正文不作为归属依据传到中心。需要跨节点合并时，使用明确的节点、应用、账号引用映射，避免用显示名猜测身份。

同一账号可共用受管目录。只有在会话开始前已有明确的具名实例选择，且截至这次请求该目录的所有候选都指向同一账号、同一实例，才会在 `metadata_v2.instance` 中记录该 UUID。无单独会话起点的记录按请求时间核对。时间精度只有秒，首次选择与会话同秒时保留 `managed_cli`。曾在同目录用其他实例、直接按账号启动或留下无实例信息的旧绑定时，也可能只知道受管范围。

这条证据表示 `selected`，不能证明系统钥匙串中的登录身份。重扫不会按当前名称、项目目录或最近一次启动改写旧记录。可在 `telemetry.history`、`telemetry.summary` 和 `analysis.usage` 用 `instance` 精确筛选 UUID。`instance=managed_cli` 仅匹配未区分具体实例的受管记录。

请求、响应与计价模型可能不同，服务等级也可能在响应中降档。已确认失败、取消或缺少计量的请求可以保留状态，未测量的 Token 不按已知零统计。会话和网关通道可用 `telemetry.reconcile` 检查共同请求引用，缺少依据时分别核对。

## 核对费用

```sh
agentdrome invoke pricing.list
agentdrome invoke pricing.save --input '{"model":"demo","tier":"priority","input":"2","output":"8","cache_read":"1"}'
agentdrome invoke telemetry.reprice --input '{"channel":"sessions","app":"codex","limit":100}'
```

以上变更只预览。手工单价为每百万 Token 美元，未填缓存价表示未知，零价需明确填 `"0"`。费率变化不回溯修改账本。旧账存量金额为 `recorded`，表示来源已记账，不能用于证明供应商实际计费。根据价目表计算的金额为 `estimate`，分项、规则和版本见明细中的 `quote_v2`。特殊档位或非零分项缺价时默认保持 `unknown`。汇总中的 `cost_usd` 只包含已知部分，另列 `recorded_usd`、`estimated_usd` 和 `unknown_requests`。只需补齐未定价明细时，预览并确认 `telemetry.reprice`。已有金额、日汇总和未测量记录均保持不变。

## 本机与中心网关用量

`telemetry.summary` 和 `telemetry.history` 默认查询 `channel=sessions`，包含本地会话和导入的历史。实际发送端可单独查询 `channel=gateway`。中心固定转发记在中心，按已认证的请求节点区分。[本机代理](../../docs/framework/local-proxy.md)记在本机，`metadata_v2.source_ref` 为 `proxy:local`。一条请求可能同时出现在本地日志和网关响应里，两个通道不能相加。历史日汇总覆盖规则只影响会话通道，完整快照保留两个通道。

```sh
agentdrome invoke telemetry.summary --input '{"channel":"gateway","app":"codex"}'
agentdrome invoke telemetry.history --input '{"channel":"gateway","limit":20}'
```

每次网关观测有独立的 `gateway:` 前缀 ID，宿主以核实的来源节点名义调用 `telemetry.observe`，来源为 `source=gateway`。可区分成功、失败、取消和未完成，保留可用的延迟、首 Token 时间与 HTTP 状态码。请求档位与响应档位分别记录，优先按响应档位计价。响应中有明确计量时，即使请求失败也可以按本机价目表估算费用。未返回计量、计数为空值或互相矛盾时，`metadata_v2.tokens_known=false`，费用未知。此时协议中的零占位不能视为实际零用量。

成功响应的原始内容按流转发。网关只分析大小不超过 4 MiB 的 JSON 正文或单个 SSE 事件。HTTP 非成功响应只向客户端返回统一错误提示。网关最多用 750 毫秒检查不超过 64 KiB 的结构化错误响应，超过上限、读取中断或超时均不采用其中的计量数据。只保留允许的计量字段，不保存错误正文或上游响应头，不会为获取计量而重发请求。

网关观测先进入发送设备上同步插件的私有队列（默认 `data/sync/gateway.db`），按节点、应用和 ID 去重。投递到同机账本前保存这次报价，未收到完整确认时保留待投记录。`telemetry.flush` 每次最多 50 条，冲突批次拆成单条重试。补记不会向上游重发推理请求。它和会话上报队列相互独立。

在实际发送端查看 `telemetry.health` 的 `gateway_pending` 和 `gateway_pending_by_node`。中心可按请求节点查看，其他角色只处理本机记录。中心对已解除配对的原节点暂停补记。插件未运行或宿主在首次持久化前退出时，实测账本仍可能缺项。

本机代理的 `proxy history` 记录选路尝试，`caller.audit` 记录具名调用方预留。两者可用尝试 ID 核对。未提交、被拒绝或结果未知不代表有可用计量。UTC 日预算按尝试预留，请按网关观测中的实际计量核账。

## 断线和重复投递

每次同步一个应用的默认实例，最多处理 80 批用量，每批最多 500 条。每批入账后检查 45 秒预算，达到预算就暂停，配额另行处理一次。`usage.has_more` 为真时再次同步即可继续。新发现的计量记录按时间从新到旧加入索引，原有游标保留，读取最后一页前复查会话是否变化。同一记录在不同目录的副本若时间相同且计数不同，保留原值并延后重试。

应用间及用量和配额通道间的失败相互隔离。空窗口或查询失败不会产生成功的额度观测。每次写入前先保存完整批次及当前中心身份，本机接收确认后，同一 SQLite 事务推进游标、保存采集进度并为已配对 Node 加入发送队列。Standalone、Hub 和未配对的 Node 只在本地入账。之后配对不会自动发送未配对期间的历史。

初次扫描较大目录时，插件分段保存已解析文件的计量缓存，完整索引和游标分开提交。中断后可再次同步。若出现 `usage_ingest_conflict`，账本中已有同一标识的不同数据。同步会保留该批次并暂停推进此应用的用量游标，避免丢掉未确认的记录。请核对历史数据及导入的节点映射，单纯重试无法消除冲突。

同一原生事件的新修订如果更正了计数、时间或模型，却丢失已确认的响应档位、响应模型、计量、结果或延时等证据，账本会保留原明细和原价。能定位冲突行时，节点单独隔离该行，同批有效记录继续入账和补传。可通过 `telemetry.conflicts` 查找事件，用 `telemetry.retry` 预览原始计量和报价。原日志补齐证据后再次同步，更高的完整修订可以正常入账。详见[从异常恢复](../sync/README.md#从异常恢复)。

宿主仅在 Hub 确认后用 `telemetry.ack` 删除对应 `telemetry.pending` 队首。确认同时核对批次 ID 和摘要 `digest`，摘要绑定节点、应用、通道、中心身份、批次 ID 和内容。崩溃重试复用已有请求或观测 ID，按宿主验证的节点、记录类别、应用、业务 ID 去重。更高修订可更新仍存在的原生明细，较旧重放不覆盖最新版本。未知金额允许补价。源已记账费用不会因为价格目录变化重复加价。

### 压缩、清理与重扫

先备份并按[账本维护指南](../../docs/framework/ledger-retention.md)预演 `ledger maintain`。`compact` 用 UTC 日汇总替代明细，`purge` 移除所选用量。均只影响本机，保留配额观测和去重标记。已确认的维护不可撤销。压缩后按整日核对请求数、Token 和金额，部分时段不会按比例拆分日汇总。

- 同一事件即使晚到或提高修订，命中标记仍按重复确认，可安全出队。`retired` 为命中标记的数量。不同 ID 的新明细照常入账。
- 更换采集器仍核对原生采集曾经确认的 ID。高优先级导入保留已有依据。先导入再首次重扫命中同一 ID 时，仅补记原生覆盖依据，历史金额、归属及清理结果不变。纯导入记录与网关观测无需由会话采集器重现。
- 有标记或导入明细原生覆盖依据的完整快照要求 schema 3。旧实现无法接替，缺失依据的早期试验版标记也会阻止写入。详见[升级与回退](../../docs/framework/upgrade-0.2.md)。

### 更换中心

1. 切换前暂停定时采集，让原节点服务连到原 Hub。分别运行 `agentdrome invoke telemetry.health --app codex` 和 `agentdrome invoke telemetry.health --app agy`，确认 `pending` 均归零。向新中心迁移历史前先核对并备份原中心账本。单纯更换连接地址、保留中心 ID 和证书，不影响队列。
2. 若已更换中心，`pending` 包含所有待传批次，`paused` 为当前中心无权接收的批次。只给新中心发送配对后采集的新批次。要补齐旧中心，先停节点服务，用 `agentdrome pair list` 确认当前中心，再依次执行 `agentdrome pair remove <当前中心ID>`、`agentdrome pair add <原中心公钥文件> --endpoint wss://<原中心地址>:<端口>`。核对原中心身份后重启节点，等原中心可发送的批次清零，再切回新中心。不要手改队列目标。
3. 旧版未绑定身份的批次、原中心证书已丢失的批次会保持暂停。可用本机 `telemetry.export` 逐页保留计量历史，核对新旧账本。`telemetry.restore` 是全量替换，不能把两个已有账本自动合并。

时间均为 Unix 秒。查询可传 `node`、`app`、`provider`、`model` 与半开区间 `[from,to)`。`model` 仅适用于用量。明细和配额按时间倒序，`limit` 为 1–500，`offset` 从 0 开始。日汇总以一行保留 `requests`、`at` 和 `end`，只在窗口完整覆盖该日时计入。

用量查询中的 `provider` 同时匹配原始供应商标识或历史绑定引用。需要精确核对排行时，`telemetry.summary`、`telemetry.history`、`telemetry.reprice` 和 `analysis.usage` 还支持以下两个互斥条件。它们在分页前与已有的时间范围、通道、`provider` 等条件取交集。

- `provider_ref` 精确匹配 `metadata_v2.provider_ref`，须同时提供 `node` 和 `app`。
- `unbound_provider` 仅匹配没有供应商绑定引用的记录，值为原始供应商标识。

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

### 核对映射、冲突和覆盖

最多一次提交 32 份独立快照。请用普通文件绝对路径并保留迁入前的目标备份。预演和确认执行相同的整批合并，确认时重新检查全部记录，包括未展示的分页。账本写入在一笔事务中完成，失败或中断时重新预演整批即可。若上次写入已成功，相同记录将计为重复项。

| 报告字段 | 核对内容 |
| --- | --- |
| `sources` | 按优先级排列。`source_index` 为提交时的序号，从 1 起算。每个来源列出计量投影版本、日界线依据、原始总量、配额观测数和合并结果。 |
| `mappings.items` | 核对原节点、目标节点、应用、代表 ID 与起止时间。未匹配的映射标记为 `unused`，中心未指定映射的节点保留旧 ID。日界线按 `source_utc`、`fixed_offset`、`local_zone` 分别统计。 |
| `before`、`after` | 全账本会话视图的请求数、四项 Token、历史金额、估算金额和未知数。配额观测前后数量在 `observations_before` 和 `observations`。 |
| `verified` | 本次迁入涉及并回读核对的不同账本记录数。检查完整记录及报表索引，包含隐藏明细、配额样本和冲突时保留的原记录。任意一项不符会中止整批。 |
| `decisions.items` | 默认列出冲突与高优先级替换。核对 `incoming`、`prior`、`changed_fields` 和 `reason`。配额差异展示一个发生变化的窗口。 |
| `excluded_before`、`excluded`、`excluded_rows.items` | 核对前后有多少记录仍在账本但未计入会话报表，以及一条具体覆盖依据 `witness`。网关始终分列。 |

设置 `review` 为 `changes`、`conflicts`、`duplicates` 或 `all` 可以分别查看变动与冲突、仅冲突、仅重复或全部处理结果。三组列表共用 `limit`，默认 25，最大 100。用各自的 `next_offset` 分别设置 `offset`、`mapping_offset`、`excluded_offset` 继续预演。**分页只改变报告，确认会写入整批。**

迁入后可随时查询未计入报表的原始记录。依据从本机账本实际报表视图派生，恢复完整快照后仍可用。查询支持节点、应用、时间范围及分页。

```sh
agentdrome invoke telemetry.exclusions --input '{"node":"node-a","app":"codex","limit":25}'
```

`covered_by_day` 表示明细落入生效的汇总日，`higher_priority_overlap` 表示日汇总与更高优先级历史重叠，`proxy_match_600s` 表示会话与成功代理请求在 600 秒内命中上述匹配条件。最后一种是近似匹配，不作为会话与网关之间的可靠共同请求 ID。

同键冲突只保留获采纳的版本。若需事后核查被拒绝或被替换的值，请在确认前将冲突和变动报告保存至私有目录，并保留原始快照及迁入前备份。可用相同来源重新预演，查看当前账本与原始数据的分歧。账号和供应商的目录迁入见[导入与重新授权](../importer/README.md)。

## 替换和验证

`telemetry.export` 以 `{"cursor":null,"limit":100}` 开始，后续传上一页 `next`。`next:null` 即结束。`telemetry.restore` 接收 `{"page":...}`，验证摘要链、源版本、行唯一键、页序与目标变化，最后一页原子替换。恢复前的账本在传输期间仍可查询。宿主回读目标，独立核对实际行内容和摘要，成功后再切换绑定。失败时原插件保留服务，目标私有目录可能已接收部分或完整副本。源版本变化需要从头开始。详见 [Python 替代实现](../../examples/alternate-telemetry/README.md)。

```sh
cargo test -p agentdrome-usage -p agentdrome-pricing -p agentdrome-sync -p agentdrome-telemetry
cargo build -p agentdrome-usage -p agentdrome-pricing -p agentdrome-sync -p agentdrome-telemetry
python3 -B plugins/sync/tests/isolated.py -v
python3 -B examples/alternate-telemetry/test_roundtrip.py -v
python3 -B scripts/distribution.py build
python3 -B tests/framework/telemetry.py --bin "$PWD/target/debug/agentdrome" -v
python3 -B tests/framework/extra_ingest.py --bin "$PWD/target/debug/agentdrome" -v
```

测试使用临时目录和合成夹具。`isolated.py` 启动四个真实插件进程，由测试程序代理依赖调用，模拟断线、拒绝、重复投递和网关积压恢复。`tests/framework/telemetry.py` 通过真实 CLI 验证 235 行账本双向切换、损坏快照拒绝、并发读取、重叠历史和更换中心时的队列暂停与恢复。`extra_ingest.py` 使用五种合成会话、旧库与临时中心，检查来源筛选、未定价费用、卸载后的补传和确认丢失后的去重。回环测试需允许本机监听 `127.0.0.1`。测试均不连接真实 Hub 或查询真实账户。

## 备份与安全恢复本机账本

Unix 上的内置账本提供三个本机能力。备份覆盖当前账本中所有节点的会话、网关、日汇总和配额，包含被报表规则遮盖的原始记录、既有金额、计价版本和归属依据。它不含采集游标、投递队列、迁移暂存页、节点密钥或账号凭据。正在等待投递的批次仍由同步插件保管。

### 生成与查看

先预演，确认记录数量和来源后再执行。备份名只接受 1 至 64 个英文字母、数字、下划线和连字符。同名文件不会被覆盖。

```sh
agentdrome invoke telemetry.backup --input '{"name":"before-upgrade_1"}'
agentdrome invoke telemetry.backup --input '{"name":"before-upgrade_1"}' --apply
agentdrome invoke telemetry.backups --input '{"limit":50,"offset":0}'
```

备份保存在当前状态目录下的 `data/telemetry/backups/before-upgrade_1.jsonl`。写入时先同步并回读私有临时文件，核对通过后原子发布。列表只读取文件名、字节数和修改时间，按时间倒序排列，同秒按名称升序。每页最多 100 项，返回 `has_more` 为真时增加 `offset` 继续。列出的文件要到恢复预演时才会校验内容。

**备份是明文计量数据，可能含历史原始请求标识。** 请妥善保护离线副本。跨主机恢复时先在目标主机运行一次 `telemetry.backups`，将可信的备份文件复制到其 `data/telemetry/backups/`。目录和文件应由当前用户拥有，权限分别为 `0700` 和 `0600`。系统拒绝符号链接、多重硬链接、公开文件以及任意外部路径。摘要用于检查完整性，不能证明文件由可信来源生成。

### 恢复与核对

```sh
agentdrome invoke telemetry.recover --input '{"name":"before-upgrade_1"}'
agentdrome invoke telemetry.recover --input '{"name":"before-upgrade_1"}' --apply
agentdrome invoke telemetry.summary --input '{}'
agentdrome invoke telemetry.quota --input '{"limit":50}'
```

恢复保留原始节点归属和本机新增数据，不重新定价，也不会再次采样或发起上报。预演按节点、记录类型、应用和事件 ID 比较，识别旧版 Codex 补充事件的等价标识。

| 返回字段 | 核对内容 |
| --- | --- |
| `source_node`、`snapshot`、`ledger_snapshot` | 生成备份的节点、备份时的账本版本和当前目标版本。 |
| `records`、`counts` | 原始行数与节点、明细、网关、日汇总、配额、金额来源和 v2 记录数。日汇总按行计，记录数可能大于报表可见行数。 |
| `inserted`、`duplicates`、`conflicts` | 待新增行数、相同记录数和冲突数。同键的金额、修订、配额或其他字段不一致时 `safe=false`，整批拒绝写入。 |
| `sha256`、`receipt`、`merged_sha256` | 备份内容摘要、预演回执和拟合并后全部原始记录的摘要。 |
| `verified` | 确认执行并成功回读后为真。重复恢复同一备份不会再次入账。 |

恢复确认时重新核对备份、目标账本和预演回执。所有新增记录与已有记录在同一事务中回读并核对合并摘要，任何差异都会回滚。发生冲突时请分别保留两份数据，先核对原始节点和来源，不要删除当前账本。恢复工具不会压缩或清理历史。

文件采用逐行 JSON 格式。首行包含格式标识、来源节点、账本版本和记录总数。普通账本使用 `agentdrome-ledger-v1`，含[清理标记或导入明细的原生覆盖依据](../../docs/framework/ledger-retention.md)时使用 `agentdrome-ledger-v2`。随后每行是一条按主键排序的账本记录，末行保存分类计数和之前所有行（含换行符）的 SHA-256。单行上限为 3 MiB，截断、尾部多余内容、重复或乱序键、未知版本都会拒绝恢复。可用 `python3 -B tests/framework/ledger_backup.py -v` 在临时目录中演练。
