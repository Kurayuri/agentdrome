# 可选的会话用量采集器

`agentdrome-extra-usage` 属于 `agentdrome-usage` 包，与已有的 Codex、Antigravity 采集器分开安装和停用。一个插件同时为下表的五个应用提供 `usage.collect`，只支持 `default` 实例。安装不会新增启动客户端、查额度、管理登录或配置供应商的能力。

## 启用前

**启用后，自动同步和获授权的配对中心都能触发扫描。** `usage.collect` 与原有采集器同为 `public` 只读能力。配对中心在有权限时也能主动发起采集，读取返回的计量记录。同步插件还会根据本机角色保存、上报或补传记录。只在认可这些数据范围后启用。

插件仅查找运行宿主的系统用户 `HOME` 下的固定位置。不会跟随目录或文件的符号链接、日志中提供的路径，也不读取客户端设置来推断其他目录。扫描会在本机解析可能含正文的会话文件，传出内容限于计量信息，包括事件和模型标识、时间、计数、可证实的档位与状态。部分事件 ID 含客户端原有的会话、消息或轮次标识。不会上传会话正文、错误原文、项目目录或账号凭据。历史账号和供应商归属保持未知。

若本机没有安装此插件，先核对二进制的来源。以仓库根目录中的开发构建为例，以下命令会启用扫描。

```sh
cargo build --locked -p agentdrome-usage --bin agentdrome-extra-usage
agentdrome plugin install "$PWD/target/debug/agentdrome-extra-usage" --trust
agentdrome plugin enable extra-usage --apply
agentdrome invoke telemetry.health --app claude
```

若已安装但尚未启用，只执行启用和检查步骤。可用 `agentdrome plugin disable extra-usage --apply` 停止这五个应用的新采集。已入账数据和已经排队的投递会保留。

## 默认目录与受限格式

下表依据本地 CC Switch 分支 `4a1d28aa` 的 `src-tauri/src/services/session_usage*.rs` 与对应会话读取器整理，回归仅用合成日志。未验证其他版本、第三方扩展、自定义目录或其他平台布局。

| 应用 | 相对 HOME 的输入 | 采集口径 |
| --- | --- | --- |
| Claude Code · `claude` | `.claude/projects/*/*.jsonl`，以及项目下 `*/subagents/*.jsonl` 和 `*/subagents/workflows/*/*.jsonl` | 取 assistant 消息的四项 usage。同一消息 ID 优先选择有结束原因的副本，再比较时间。只有初始快照时，输出量可能随后续修订增加。 |
| Gemini CLI · `gemini` | `.gemini/tmp/*/chats/session-*.json` 或 `.jsonl` | 同名迁移副本优先 JSONL。先回放同 ID 更新、`$set` 和 `$rewindTo`。输入扣除 cached，输出包含另外报告的 thoughts。 |
| OpenCode · `opencode` | `.local/share/opencode/opencode.db` | 只读 SQLite 的 V1 session/message 和 V2 session_v2/session_message。按更新时间取较新副本，同刻优先 V2。只接收已完成的 assistant 和已终止的 V2 compaction，输出加 reasoning。已有 WAL 和索引时按事务读取，单独残留的 WAL 或待恢复数据库延后。 |
| Pi · `pi` | `.pi/agent/sessions/*/*.jsonl` | 需要会话头。接收有独立 ID、时间和四项用量的 assistant、compaction、branch_summary。分支复制的条目按原 ID、类型和时间去重。跳过无法区分子会话投影的工具结果，不递归扫描嵌套会话。 |
| Grok Build · `grokbuild` | `.grok/sessions/*/*/updates.jsonl` 和 `.grok/archived_sessions/*/*/updates.jsonl` | 只取带 `prompt_id` 的 `turn_completed` 中的 `modelUsage`。每轮每模型算一条，可能含多次模型调用。输入扣除 cachedReadTokens，输出已含推理。忽略顶层总计和中间快照。 |

四项计数依次为新鲜输入、输出、缓存读和缓存写。所支持的 Gemini 与 Grok 格式没有独立的缓存写用量，该项固定为零。其他必需字段缺失、类型异常或计数无法核对时延后，单项计数上限为 32 位无符号整数。采集时金额保持未知，后续由计价插件按可用证据估算。不直接采用客户端的 cost、估算值或部分费用。

Gemini 回退找不到锚点、检查点格式不明确或消息身份发生冲突时，整个文件暂缓回放，其他文件可继续采集。Grok 的同一轮在活动日志、归档及已记账记录中的模型集合必须一致。如果出现不同集合或同一时刻的计数相互矛盾，该轮标为待核对。已有记录保留，其他轮次可以继续。修复副本后重扫，仍有冲突时不会自行撤销历史费用。

采集器沿用可匹配的 CC Switch 请求 ID。它不访问代理账本，不会按时间相近猜测两个事件为同一条。尤其 Grok Build 的逐轮总量无法还原为逐次代理请求。与其他来源核账时需关注交叠时间段和统计粒度，避免手工相加。

## 进度与边界

- `source_id` 为 `{app}_session`，游标版本为 1。每页默认 100 条，最多 500 条。采集器保存本机计量缓存和修订日志，由同步插件确认投递位置。扫描目录移动或日志被删除不会冲销已发生的历史用量。
- 默认目录缺失时返回空的新进度。覆盖范围 `default_only` 表示只核查了表中固定目录。遇到不可读文件、格式错误、缺少关键字段或副本冲突时，以 `partial` 和 `deferred` 提示待核实问题，数量不能直接解释为缺失的请求数。
- JSONL 每行和 OpenCode 每条消息最多 2 MiB，旧式 Gemini 单文档最多 8 MiB。超限时保留其他可独立判断的记录。Gemini 回放中的操作缺失会使该文件整体延后，以免错误保留已回退的消息。
- `cargo test --locked -p agentdrome-usage` 覆盖格式、分页、恢复与副本修订。完成宿主和所有插件的开发构建后，运行 `python3 -B tests/framework/extra_usage.py` 可在临时 HOME 验证安装、同步与停用。
