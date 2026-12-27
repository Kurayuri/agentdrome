# Codex 会话离线迁移

Linux 插件 `agentdrome-session-migration` 用于在本机备份和恢复本人明确选择的 Codex 会话。六项 `session_migration.*` 能力均声明 `Visibility::Local` 和 `session-content` 权限，供本机 CLI 使用，仅支持 `codex` 默认实例。阅读器导出的文本包不包含完整的原生记录，不能用于续跑。

**备份与恢复副本都以明文保存原始日志。** 日志可能包含提示词、终端输出、工具结果、历史路径、用户粘贴的密钥或其他敏感信息。插件不会自动脱敏。请只处理自己拥有且可信的会话，按原件的敏感程度保护所有副本。命令结果会显示所选会话 ID、项目路径和供应商等元数据，不显示会话标题或正文。

会话迁移只复制选定日志与必要的索引。恢复目录位于节点数据目录内，日后在此独立登录生成的文件可能随[节点整机备份](../../docs/framework/node-recovery.md)一同保存。运行整机备份前也要关闭使用恢复副本的客户端，并按包含登录信息的归档保护节点备份及其密钥。

## 操作步骤

先关闭使用同一 Codex 目录的全部客户端、后台服务与会话管理器。迁移从宿主提供的 `AGENTDROME_CODEX_HOME`、`CODEX_HOME`、`$HOME/.codex` 依次选择源目录。请确保该目录与 Agentdrome 的迁移数据目录相互独立。停机检查能发现控制套接字、SQLite 旁文件、版本冲突、部分文件锁和读取期间的变化，无法证明没有其他进程正在使用目录。请勿手工删除 WAL、日志或锁文件来绕过检查。

下面的占位符须替换为同一台机器上每步返回的实际值。`--json invoke` 把插件结果放在 `result` 中。先查看会话列表并核实要备份的父会话和子会话。

```sh
agentdrome --json invoke session_migration.list --app codex --input '{"limit":20}'
```

`include_children` 默认关闭。设为 `true` 后，沿 SQLite 的 `thread_spawn_edges` 递归选入子会话。对只有日志元数据记录的分支，请在 `session_ids` 中手动列出所需会话及祖先。缺少祖先、存在环或不同来源的父会话 ID 冲突时会拒绝备份。每批最多 64 个不同会话。

```sh
printf '%s\n' '{"session_ids":["<父会话 UUID>"],"include_children":true}' |
  agentdrome --json invoke session_migration.backup --app codex --input -

printf '%s\n' '{"session_ids":["<父会话 UUID>"],"include_children":true,"expect":"<预演的 backup_id>"}' |
  agentdrome --json invoke session_migration.backup --app codex --input - --apply

agentdrome --json invoke session_migration.verify --app codex --input '{"backup_id":"<backup_id>"}'
```

先核对预演列出的 `sessions`、`projects`、`providers` 和 `restore_id`，再确认恢复。映射按原始值精确匹配，一次生效，不递归替换。省略两组映射即可原样恢复。用可选的 `expect` 固定上一次预演的结果，防止在两条命令之间意外选入新增子会话或不同内容。

```sh
printf '%s\n' '{"backup_id":"<backup_id>","projects":[{"from":"/work/old","to":"/work/new"}],"providers":[{"from":"old","to":"new"}]}' |
  agentdrome --json invoke session_migration.restore --app codex --input -

printf '%s\n' '{"backup_id":"<backup_id>","projects":[{"from":"/work/old","to":"/work/new"}],"providers":[{"from":"old","to":"new"}],"expect":"<预演的 restore_id>"}' |
  agentdrome --json invoke session_migration.restore --app codex --input - --apply

agentdrome --json invoke session_migration.prepare --app codex \
  --input '{"restore_id":"<restore_id>","session_id":"<要续跑的 UUID>"}'
```

### 单独选择续跑

`prepare` 只校验副本。`ready=true` 表示选定会话已通过副本检查且没有归档。它不代表项目目录存在、客户端兼容、已登录或供应商可用。插件从不启动客户端、发起推理或重发最后一条用户消息。

恢复后如需登录，由用户在隔离的 `CODEX_HOME` 单独完成。请核对该目录和本机可信程序，独立配置需要的供应商授权。迁移只保存并映射供应商标识，不能保证客户端自动选择它。正式宿主提供独立的本机交互式续跑命令，使用预演返回的 `expect` 确认启动。这里的 `expect` 由宿主生成，涵盖程序、项目和副本状态，与恢复时的 `restore_id` 用途不同。

```sh
agentdrome session-resume --restore-id '<restore-id>' --session-id '<session-id>'
agentdrome session-resume --restore-id '<restore-id>' --session-id '<session-id>' \
  --expect '<宿主预演返回的值>' --apply
```

宿主复核可信程序、项目目录及副本修订，只向受控客户端传递 `resume <session-id>` 并指定独立 `CODEX_HOME`。它拒绝已归档的会话，不从管道接收提示词。确认时先锁定恢复目录直到客户端退出，避免两个终端同时续跑同一副本。只继承少量终端与语言设置，不传入现有服务商环境变量。请自行核对本机客户端使用的登录和代理设置。

插件不恢复动态工具注册、任务队列、审批状态或其他原生运行状态。客户端首次打开副本时是否识别会话、重建原生索引和呈现分支，取决于客户端版本。自动化验收仅使用合成数据与模拟端点，未以真实账号或真实原生客户端执行续跑。

### 本机 Socket 诊断

在客户端已经运行时可以单独查询某个 ID 是否在已加载列表中。迁移本身不依赖这项检查。

```sh
agentdrome --json invoke session_migration.socket --app codex --input '{"session_id":"<UUID>"}'
```

只连接源目录内当前用户拥有的 `app-server-control/app-server-control.sock`。固定握手后仅调用 `thread/loaded/list`，最多八页，每页一百个 ID，在本地匹配选定 ID。不会调用 `thread/resume`、读取会话正文或发送新回合，也不接受自定义路径、地址、方法或命令。不会启动服务。`ok` 表示返回了明确的 `loaded` 布尔值。`offline` 表示没有控制套接字，`incomplete` 表示分页上限内未能确定，后两者的 `loaded` 均为空。连接失败或返回格式不兼容时报告错误。

## 输入和回执

| 能力 | 效果 | 输入 | 结果 |
| --- | --- | --- | --- |
| `session_migration.list` | 读 | 可选 `offset`、`limit`，默认 0 和 20，上限分别为 100000 和 50 | 停机索引中的 `items` 和 `next_offset`。父会话信息取自索引 |
| `session_migration.backup` | 写 | `session_ids`，可选 `include_children`、`copy`、`expect` | `backup_id`、`sessions`、`copy`、`verified`、`changed` |
| `session_migration.verify` | 读 | `backup_id` | 所选备份的 `backup_id`、`sessions`、`copy`、`verified` |
| `session_migration.restore` | 写 | `backup_id`，可选 `projects`、`providers`、`copy`、`expect` | `backup_id`、`restore_id`、`sessions`、`projects`、`providers`、`copy`、`verified`、`changed` |
| `session_migration.prepare` | 读 | `restore_id`、`session_id` | `ready`、`revision`、`restore_id`、单条会话摘要、`started=false`、`turn_sent=false` |
| `session_migration.socket` | 读 | `session_id` | `status`、`loaded`、`session_id`、`started=false`、`turn_sent=false` |

会话 ID 必须是小写、带连字符的非零 UUID。摘要包括 `session_id`、`parent_id`、`edge_status`、`project`、`provider`、`archived` 和 `updated_at`（Unix 秒）。读取日志后的摘要另含 `bytes`。`verified=true` 在预演中表示计划内容已校验，在写入回执中表示新副本已回读或已有副本已复核。`changed=false` 表示可复用现有完整副本。

## 格式和隔离边界

- 仅以只读、不可变模式访问格式匹配且独立的 `state_5.sqlite`。支持 仓库 Session Manager 测试结构（`tests/test_codex_session_manager.py`）的 `threads` 必要字段与可选 `thread_spawn_edges`。支持源目录的 `session_index.jsonl`，取所选 ID 最后一次命名记录。缺少名称记录时使用 `threads` 中的标题和更新时间。未知结构、视图、生成列、版本冲突或活动旁文件将阻止迁移。不会复制原库、修改现有数据库或向未知 SQLite 结构写入数据。
- 仅接受 `sessions/` 或 `archived_sessions/` 下与索引 ID 对应的普通 `rollout-…-<UUID>.jsonl`。日志以 `session_meta` 开始，支持 `response_item`、`event_msg`、`turn_context` 和 `compacted`。压缩日志与旧版 `.csm.zip` 暂不支持。父关系还会核对 `forked_from_id`、`parent_thread_id` 和 `source.subagent.thread_spawn.parent_thread_id`。若前缀携带历史会话元数据，其 ID 必须属于已选祖先。
- 项目映射使用规范化非根绝对路径，供应商映射使用简单标识符。每组最多 64 项。源值必须唯一且出现在所选记录中。插件只替换索引及当前会话 `session_meta.payload.cwd`、`session_meta.payload.model_provider` 与 `thread_settings_applied` 事件的 `thread_settings.model_provider_id`。其余字节保留原样，包括历史工作目录、用户文字、工具输出、嵌套变更记录和换行符。项目路径只作为元数据，不会由插件打开或用于执行命令。
- 插件目录为 `$AGENTDROME_HOME/data/session-migration/`。备份写入 `backups/<backup_id>/`，恢复写入 `restored/<restore_id>/`。二者均只含 `index.json`、`codex/session_index.jsonl` 和选定会话的 `codex/` 下日志。`index.json` 保存版本 `agentdrome.codex-sessions.v1`、分支、映射、相对路径、标题及逐文件大小和摘要。恢复副本的独立 `CODEX_HOME` 为 `$AGENTDROME_HOME/data/session-migration/restored/<restore_id>/codex`。
- 目录权限为 `0700`，文件为 `0600`。依赖 Linux `openat2` 和 `/proc/self/fd`，拒绝符号链接、目录内跨挂载访问、非普通文件、外部硬链接与错误归属。先在临时目录写入并回读校验，再通过禁止覆盖的原子改名发布。备份和恢复的 `copy` 均默认为 0，可指定 0 至 65535 的其他整数生成独立副本。遇到已有副本被修改，请用新的 `copy` 编号。原始日志和历史备份都不会被覆盖或删除。
- `backup_id` 和 `restore_id` 均为对应规范索引的 SHA-256 小写十六进制摘要。摘要可检测内容变化，不能证明外来档案的来源。`prepare` 每次复核完整目录、所有日志、名称索引、分支和映射。`revision` 额外绑定选定会话、恢复目录和各受保护文件的本机身份。只允许用户在恢复后另行新增 `codex/auth.json`（`0600`）或 `codex/config.toml`（不可执行、组和其他用户不可写）。只检查这两个文件的类型、归属、链接数和权限，不读取其内容。若客户端新建了数据库、其他文件或追加日志，原副本将无法再通过准备检查，可从备份恢复另一个独立副本。
- 状态库最多 1 GiB，源名称索引最多 32 MiB、每行 256 KiB，生成索引各最多 8 MiB。单条日志最多 128 MiB、每行 8 MiB，每批日志合计最多 256 MiB。源目录顶层最多 4096 项。

## 验证

```sh
python3 -B scripts/distribution.py build
cargo test --locked -p agentdrome-session-migration
python3 -B tests/framework/session_migration.py --bin "$PWD/target/debug/agentdrome" -v
```

单元测试需要允许在临时目录绑定 Unix 套接字。CLI 用例使用独立临时 `HOME` 和合成数据库，不访问用户原始日志、登录文件、外部网络或真实服务。
