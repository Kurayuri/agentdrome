# 本机 MCP 服务器

`agentdrome-mcp` 为 Codex 和 Antigravity（AGY）维护一份 Linux 本机目录。所有能力都要求本机调用、显式选择 `--app codex` 或 `--app agy`，实例为 `default`。CLI 的 `invoke` 和 Web 操作表单使用同一份清单。登记、核对和原生同步分别进行，改目录不会自动改客户端。

**启用或恢复启用后，原生客户端下次启动或重新加载配置时，可能直接运行该程序、连接服务器、转发环境变量或向服务发送工作区内容。** 仅选择自己信任并能核对来源的程序和服务。插件自身不启动客户端或 MCP 进程，不安装依赖、不联网、不读取令牌值。客户端已建立的会话可能需要自行重启。执行停用、移除或回滚均不会终止已运行的进程。

## 选择应用与配置

| 目标 | 主机环境的目录优先级 | 只修改默认用户配置中的选中项 |
| --- | --- | --- |
| Codex | `AGENTDROME_CODEX_HOME`、`CODEX_HOME`、`$HOME/.codex` | `config.toml` 中的 `[mcp_servers.<id>]`，通过 `enabled` 控制开关 |
| AGY | `AGENTDROME_AGY_HOME`、`GEMINI_CLI_HOME`、`$HOME/.gemini` | `config/mcp_config.json` 的 `mcpServers.<id>`，通过 `disabled` 控制开关 |

目录使用宿主进程的环境。服务已运行时，修改调用终端的环境不会更改服务的选择。覆盖目录须为绝对路径。此插件不修改 AGY 的 `antigravity-cli/settings.json`、供应商专属配置、隔离实例或工作区文件。客户端版本、工作区策略及隔离启动都可能影响实际采用的配置。

目录最多 128 项。ID 使用小写字母开头的 ASCII 字母、数字、下划线和连字符，最多 40 字符。保留常见密钥前缀。名称、地址、程序名均视为公开声明，请勿在这些字段嵌入凭据。输入拒绝未知字段、密钥、环境变量值、请求头、命令行参数和自选文件路径。

- `http` 表示 Streamable HTTP。仅接受规范 HTTPS 地址或 IP 为 `127.0.0.1`、`[::1]` 的本机 HTTP 地址。端点限根路径、`/mcp`、`/api/mcp`、`/v1/mcp`，可带尾斜杠。拒绝用户信息、查询、片段、百分号转义及 SSE。两个客户端都写入 `url`。
- `stdio` 仅接受 `mcp-` 加上述 ID 格式的专用程序名，例如 `mcp-docs`。程序须已安装在宿主可信的绝对 PATH 目录内，无需参数。选中目录和程序须属于当前用户或系统，其他用户不可写。程序须为单链接、可执行、非空、无特殊权限的普通文件，最大 128 MiB。预演核对摘要，确认时重新解析并写入绝对程序路径。安装器、脚本解释器、包名、shell 表达式和额外参数均不属于该接口。
- Codex HTTP 可指定 `bearer_token_env_var`，Codex stdio 可用 `env_vars` 选择最多 8 个不重复的变量名。仅允许专用的 `MCP_` 前缀，后接大写字母开头的大写字母、数字和下划线，整个名字最多 63 字符。例如 `MCP_DOCS_TOKEN`。值由用户在原生客户端自己的运行环境提供。AGY 配置中没有采用未经核实的环境变量替换语法，遇到需要引用的定义会拒绝启用。

## 用 CLI 登记和同步

写操作先看预演，再确认同一输入。下列保留域名仅用于说明，不提供服务。所有命令都在本机执行。

```sh
AD=agentdrome
server='{"id":"docs","revision":0,"transport":"http","url":"https://example.invalid/mcp"}'
"$AD" invoke mcp.save --app codex --input "$server"
"$AD" invoke mcp.save --app codex --input "$server" --apply
"$AD" invoke mcp.list --app agy
```

新建用 `revision=0`。编辑时传完整声明和当前目录版本。不同 ID 共用单调递增版本序列，删除再新建会获得新版本。下例假定刚刚返回的版本为 1，实际请使用输出中的 `revision`。

```sh
"$AD" invoke mcp.check --app codex --input '{"id":"docs","revision":1}'
"$AD" invoke mcp.plan --app codex --input '{"id":"docs","revision":1,"action":"enable"}'
```

核对 `safe`、`reason`、`before`、`after` 和预演标识 `expect`。将下面的占位符换成本次输出中的 64 位小写十六进制值。带上 `expect` 可以把后续命令绑定到刚才核对的预演。省略该字段时，CLI 按本次调用时的状态生成预演并重验。

```sh
change='{"id":"docs","revision":1,"action":"enable","expect":"PLAN_HEX"}'
"$AD" invoke mcp.sync --app codex --input "$change" --apply
"$AD" invoke mcp.status --app codex --input '{"id":"docs"}'
undo='{"id":"docs","receipt":"RECEIPT_HEX"}'
"$AD" invoke mcp.rollback --app codex --input "$undo"
"$AD" invoke mcp.rollback --app codex --input "$undo" --apply
```

回滚收据 `receipt` 从本次修改结果或 `mcp.status` 读取。另一个应用需要独立预演和确认。下例仅展示支持的登记输入，保留变量名，实际值不得提交。

```json
{"id":"notes","revision":0,"transport":"stdio","command":"mcp-notes","env_vars":["MCP_NOTES_TOKEN"]}
```

```json
{"id":"manual","revision":0,"transport":"http","url":"https://example.invalid/mcp","bearer_token_env_var":"MCP_MANUAL_TOKEN"}
```

## 操作与回滚范围

| 能力 | 输入 | 行为 |
| --- | --- | --- |
| `mcp.list` | `{}` | 读取共享目录 `servers` 及所选应用的每项状态。 |
| `mcp.status` | `id` | 查看单项的 `status`、`managed`、`managed_revision`、`enabled`、`detachable`、`receipt`。这些托管字段描述上次记录，须结合状态判断当前原生文件。 |
| `mcp.check` | `id, revision` | 核对程序存在且可执行，或核对 URL 格式。程序证据包含 SHA-256。HTTP 的 `available=null` 表示实际可用性未知。连接始终为 `unverified`，环境变量是否存在也未验证。 |
| `mcp.save` | 完整声明 | 仅更新本机目录。更新后需在每个目标分别启用新版本。 |
| `mcp.remove` | `id, revision` | 仅删除目录登记和附属收据。两个应用中的受管项都须先移除或解除托管。 |
| `mcp.plan` | `id, revision, action` | 只读预演。返回具体变更、冲突和 `expect`。 |
| `mcp.sync` | 上述字段和可选 `expect` | 按下表变更所选应用的一项。 |
| `mcp.rollback` | `id, receipt` | 仅撤销该应用该项最后一次有效同步，恢复上次托管的声明及开关。消费收据后不可重复使用。 |

| `action` | 实际影响 |
| --- | --- |
| `enable` | 写入指定版本并启用。首次写入要求原生文件中没有同名项。即使内容相同，也不接管已有项。 |
| `disable` | 停用上次实际同步的版本，不替换定义。目录随后编辑过时，`managed_revision` 可能早于目录版本。 |
| `remove` | 只移除所选目标的受管配置。由插件创建的空目录、空文件或空 `mcpServers` 容器可以保留。 |
| `detach` | 只在本机顶层预演确认后，放弃该项托管关系及回滚收据。即使原文件损坏、已被用户编辑或配置目录改变，也可放弃旧记录。**不会删除或停用客户端配置，客户端仍可能运行该程序或连接原服务。** |

`verified=true` 表示本次写入已回读核对。原生配置的 `status` 描述操作前观察，操作后可再查 `mcp.status`。无变化时 `changed=false`，不生成新收据，保留之前的回滚机会。回滚只还原受管的单个条目，保留其他条目后来的编辑，恢复已启用的程序前会重新检查原程序路径和摘要。

## 冲突与中断

- `matched` 表示受管内容与原生配置相符，`absent` 表示尚无该项。`unmanaged`、`modified`、`missing` 分别代表同名未受管项、原受管项被编辑、原受管项被外部删除。包括格式调整在内的手工更改都可能触发保护。请保留用户内容，必要时改用新 ID 或显式解除旧托管。
- `home_changed` 表示配置根目录改变。切回原目录核对，或解除对应旧记录后再预演。`unsafe_file`、`invalid_config`、`config_too_large` 需要在本机检查路径、权限、格式或大小。拒绝软链接、硬链接、非普通文件、只读配置、其他用户可写的目标目录或文件，以及超过 2 MiB 的配置。使用 Linux 的 `openat2` 和原子重命名，文件系统缺少所需支持时停止操作。新建目录为用户私有，发布的文件权限为 0600。
- Codex 使用独立的 `[mcp_servers.<id>]` 表。旧版歧义写法、内联或点式服务器容器不会被自动改写。AGY 使用严格 JSON，接受客户端创建的空文件，拒绝重复的服务器键、错误的对象结构和 JSON 注释。只局部增删原始文本，用户的其他表、注释、数字字面值及未受管内容不参与重新序列化。
- `unsupported_reference` 表示目标不支持该变量引用。`program_unavailable`、`program_changed` 表示程序缺失、不满足本机要求或与原记录不符。请自行核对本机安装和环境。核对仅覆盖操作当时的配置与程序文件，无法保证未来客户端启动时文件、依赖和环境仍相同。
- 插件私有 `catalog.json` 保存声明、托管记录及单项变更意图。原生配置全文和未受管凭据不会进入目录、结果或错误。写入前后核对文件并原子替换。意外中断后，仅在原生内容可确认为变更前或变更后时恢复对应状态。出现 `pending_sync` 时请先检查原文件，必要时对中断项解除托管后重新登记。并发编辑器不共享插件的锁，请避免同时改写同一配置。

## 项目组合

组合插件需要宿主授予相应本机能力。逐项调用 `mcp.plan`，只在 `safe=true` 时使用同一应用、ID、版本、操作和 `expect` 调用 `mcp.sync`。同一应用由本插件核验完成的其他项变更保留原始预演基线，便于顺序应用。外部编辑、所选项变化、目录版本过时或程序证据变化会使旧计划失效。对已变更项保留各自的 `receipt`，按需逆序回滚。子调用不允许 `detach`。

跨机仅选择明确公开的 ID、版本和声明摘要 `digest`。摘要用于比较公开声明，不含版本、本机解析的程序路径、文件内容或环境变量值。目标机器独立准备可信程序、声明及本机授权，再用目标自己的版本重新预演。不要跨机发送完整目录、回滚收据或本机预演标识。
