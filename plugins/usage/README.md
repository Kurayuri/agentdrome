# 可选的会话用量采集器

这些 Linux 采集器与 Codex、Antigravity 分开安装。按需选择一个或多个独立程序，它们各自只提供一个应用的 `default` 实例和 `usage.collect`。也可以继续使用覆盖五个应用的组合程序。所有程序均须手动安装、启用。安装不会新增启动客户端、查额度、管理登录或配置供应商的能力。

| 采集范围 | 发行包中的程序 | 启停使用的插件 ID |
| --- | --- | --- |
| Claude Code | `agentdrome-usage-claude` | `usage-claude` |
| Gemini CLI | `agentdrome-usage-gemini` | `usage-gemini` |
| OpenCode | `agentdrome-usage-opencode` | `usage-opencode` |
| Pi | `agentdrome-usage-pi` | `usage-pi` |
| Grok Build | `agentdrome-usage-grokbuild` | `usage-grokbuild` |
| 以上全部 | `agentdrome-extra-usage` | `extra-usage` |

## 启用前

**启用后，自动同步和获授权的配对中心都能触发扫描。** `usage.collect` 与原有采集器同为 `public` 只读能力。配对中心在有权限时也能主动发起采集，读取返回的计量记录。同步插件还会根据本机角色保存、上报或补传记录。只在认可这些数据范围后启用。

插件仅查找运行宿主的系统用户 `HOME` 下的固定位置。不会跟随目录或文件的符号链接、日志中提供的路径，也不读取客户端设置来推断其他目录。扫描会在本机解析可能含正文的会话文件，传出内容限于计量信息，包括事件和模型标识、时间、计数、可证实的档位与状态。部分事件 ID 含客户端原有的会话、消息或轮次标识。不会上传会话正文、错误原文、项目目录或账号凭据。历史账号和供应商归属保持未知。

先核对二进制来源。`--trust` 允许程序以当前系统用户身份运行。首次接入且只采集 Claude Code 时，在发行包根目录执行以下命令。已有组合版或其他 Claude 采集器时，请直接参阅下面的替换步骤。开发构建可先在仓库根目录运行 `cargo build --locked -p agentdrome-usage --bins`，再进入 `target/debug`。

```sh
./agentdrome plugin install "$PWD/agentdrome-usage-claude" --trust
./agentdrome plugin enable usage-claude --apply
./agentdrome invoke telemetry.health --app claude
./agentdrome invoke telemetry.sync --app claude --input '{"quota":false}'
```

最后一行只预览同步，确认采集器和应用后追加 `--apply` 才执行这次手动同步。`./agentdrome plugin disable usage-claude --apply` 只停用该插件，已入账数据和已排队投递会保留。若同时有组合插件或第三方程序提供同一应用，务必核对剩余绑定和启用状态。

### 从组合版替换单个应用

每个实现使用独立的扫描缓存。同一应用的独立版和组合版使用相同的事件 ID。更换时先安装目标并保留禁用状态。以下命令预演将 Claude Code 的绑定切到独立版。

```sh
./agentdrome plugin install "$PWD/agentdrome-usage-claude" --trust
./agentdrome plugin bind usage.collect usage-claude --app claude
```

按[更换采集器](../sync/README.md#只换-codex)的步骤核对目标应用、`safe` 和按页比较结果。确认后仅对第二行追加 `--apply`，宿主会一并启用目标插件。若要回退，先用 `extra-usage` 替换第二行的 `usage-claude` 重新预演。换掉一个应用的绑定不会停用组合版对其他应用的采集。要缩小扫描范围，还需核对其他绑定并停用组合版。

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
