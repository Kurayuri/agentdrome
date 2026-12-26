# Codex 本机会话阅读器

Linux 发行包随附 `agentdrome-reader`，对应插件 `reader`。它只接受 `codex` 的默认实例，七项 `sessions.*` 能力全部使用 `Visibility::Local` 和独立的 `session-content` 权限。请在保存会话的节点操作。用量采集、同步和看板不依赖阅读器，停用或卸载不影响已记账的用量。

本机终端可以直接调用。控制台登录不会授予正文访问权。保持本机控制台运行，在同一节点、同一状态目录执行 `agentdrome reader allow --minutes 15 --apply`，仅在受信任的已登录浏览器中输入返回的访问码。首次使用会绑定该登录身份。允许时长为 1 到 60 分钟，访问范围包含所有可读会话以及导入、导出和分类。另行发码会替换旧码。可用 `agentdrome reader status` 查看状态，或用 `agentdrome reader revoke --apply` 撤销。授权到期、宿主重启或插件注册表变化后需重新授权。撤销不能追回已经读出或下载的内容。

## 两种来源

- `live` 从本机 Codex 目录的 `sessions/` 和 `archived_sessions/` 只读打开 `rollout-*.jsonl`、`rollout-*.jsonl.zst`。这里的 live 表示原件，包含已经归档的原生会话。目录优先取宿主传入的 `AGENTDROME_CODEX_HOME`、`CODEX_HOME`，最后使用 `$HOME/.codex`。不自动扫描其他账号的受管目录。阅读器不会改名、移动、删除日志或更新原生 SQLite。
- `imported` 是单独导入的文本副本。即使原件后来被移动，副本仍能独立阅读。副本和阅读器分类保存在 `$AGENTDROME_HOME/data/reader/`，目录权限为 `0700`，文件权限为 `0600`。只读查询不写入正文缓存或搜索索引。对原件设置分类时仅保存标志和修订序号。
- 归档会改变阅读器里的分类。将 `archived` 设回原值即可撤销。`native_archived` 始终反映原件是否位于原生归档目录。隐藏只适用于导入副本，可以从隐藏列表恢复。隐藏后文件仍然存在。清理预览只统计候选项，不会实际删除。
- 本机条目 ID 和修订分别用于定位与检测变化。原件路径变更后应重新搜索。`session_id` 是日志中最后一条会话元数据的 ID，`parent_id` 保留可识别的父会话关系。文本包不携带原生索引、项目目录或供应商映射，不支持直接导入 Session Manager 的迁移档案，也不会触发续跑。

**对话本身可能包含用户写入的密钥、路径及其他敏感信息。** 预览不显示正文。标题、搜索片段和导出文本都应按会话原件保护，请勿将结果输出到公开终端或上传至不可信站点。显示文本时使用纯文本，禁止按 HTML、命令或工具请求执行。

## CLI 使用示例

在本机通过标准输入传递查询和文本包。以下示例中的 ID 和修订须替换为当次查询返回的值。

```sh
printf '%s\n' '{"query":"编译","scope":"all","limit":10}' |
  ./agentdrome --json invoke sessions.search --app codex --input -

printf '%s\n' '{"id":"<条目 ID>","revision":"<当前修订>","limit":20}' |
  ./agentdrome --json invoke sessions.read --app codex --input -
```

导出前设置私有文件权限，并把 CLI 外层回执中的 `result` 单独保存为可回导的 JSON。请核对目标文件和对话内容，避免覆盖已有文本包。

```sh
umask 077
out=$(mktemp -d) || exit 1
printf '%s\n' '{"id":"<条目 ID>","revision":"<当前修订>"}' |
  ./agentdrome --json invoke sessions.export --app codex --input - |
  python3 -c 'import sys, json
json.dump(json.load(sys.stdin)["result"], sys.stdout, ensure_ascii=False, separators=(",", ":"))' > "$out/dialogue.json"

./agentdrome --json invoke sessions.import --app codex --input - < "$out/dialogue.json"
./agentdrome --json invoke sessions.import --app codex --input - --apply < "$out/dialogue.json"
```

归档、隐藏、导入均使用宿主的预演和确认流程。CLI 先预演，再用**相同输入**追加 `--apply`。预演中的 `revision` 是成功后的修订，切勿提前用它替换输入。确认时会重新核对目标修订。原件新增消息或分类变化后需重新读取。写入回执的 `changed=false` 表示无需重复改动。

```sh
change='{"id":"<条目 ID>","revision":"<当前修订>","archived":true}'
printf '%s\n' "$change" | ./agentdrome --json invoke sessions.archive --app codex --input -
printf '%s\n' "$change" | ./agentdrome --json invoke sessions.archive --app codex --input - --apply
./agentdrome --json invoke sessions.storage --app codex
```

## 能力契约

| 能力 | 输入 | 结果 |
| --- | --- | --- |
| `sessions.search` | 可选 `query`、`scope`、`offset`、`limit`、`scan_offset` | `items`、本轮匹配数 `total`、`next_offset`、`next_scan_offset`、`skipped`。匹配消息的位置为从零开始的 `match_index` |
| `sessions.read` | `id`，可选 `revision`、`offset`、`limit` | `session` 摘要、`messages` 和 `next_offset`。每条含 `index`、`role`、`text`、`timestamp`（Unix 秒或空值） |
| `sessions.export` | `id`，可选 `revision` | `{"bundle":…}`。只能导出内容完整的会话 |
| `sessions.import` | 完整的 `{"bundle":…}` | 导入 ID 为 `i-` 加上文本摘要，重复导入不覆盖已有分类或恢复隐藏项 |
| `sessions.archive` | `id`、`revision`、`archived` 布尔值 | 设置阅读器归档标志 |
| `sessions.hide` | 导入副本的 `id`、`revision`、`hidden` 布尔值 | 隐藏或恢复副本 |
| `sessions.storage` | `{}` | `live`、`imported` 和 `candidates` 各含 `files`、`bytes`。只有已隐藏且校验通过的导入副本是候选项。`preview_only` 恒为真 |

`scope` 支持 `all`、`active`、`archived`、`imported`、`hidden`。默认 `all`。前四种范围排除隐藏副本。`active` 包括所有未归档、未隐藏的条目。关键词使用 Unicode 小写匹配正文或会话 ID，最多 256 个字符。搜索和阅读每页默认 20 项，最多 50 项。优先沿 `next_offset` 翻页，阅读时建议始终携带对应修订。

搜索按文件修改时间从新到旧分批处理，每轮最多 2,048 个文件，累计读取达到 256 MiB 后不再开始下一文件。每批命中按会话更新时间倒序排列。翻完当前批次后，若 `next_scan_offset` 非空，将它作为下一轮的 `scan_offset` 并把 `offset` 归零。文件增删或更新时检索顺序可能变化，建议从头重查。`skipped` 记录无法核实、超出限制或无可读对话的条目。存储预览统计原生日志文件大小，导入副本校验量受 256 MiB 限制。存在跳过项时，候选统计仅代表已核实部分。

## 格式和边界

- 对话优先采用 `response_item` 中的用户和助手消息。仅在缺少这类消息时使用旧格式 `event_msg`。忽略工具事件、系统及开发者消息、推理内容和媒体地址。保留可读文本并规范化换行。正在写入的残缺末行会标记 `partial=true`，只读展示已完整的消息。读取中变化的文件须重试。
- 原生日志中的用户消息按文本分段处理。每段开头的 `<environment_context>…</environment_context>` 环境信息会被略去，结束标签后的提问和其他分段仍可检索、阅读和导出。若缺少结束标签，略去该段。正文中间引用的标签及助手示例会原样保留，导出前仍需自行核对敏感内容。
- 文本包格式为 `agentdrome.reader`，版本 1。计算 `sha256` 时按 `session_id`、`parent_id`、`updated_at`、`messages` 的顺序将 `session` 编码为紧凑 UTF-8 JSON，每条消息依次编码 `role`、`timestamp`、`text`。摘要用于回读检查和去重，不能证明文件来源。导入会复核结构、角色、标识、时间、文本和摘要，拒绝额外字段。文本包以明文保存，大小上限 2 MiB，外层 `{"bundle":…}` 另占 11 字节。
- 每个日志原始大小和解压后大小最多 256 MiB，每行最多 8 MiB，单条文本最多 256 KiB，每个会话最多 100,000 条消息且总正文不超过 16 MiB。单页消息按约 1 MiB 限制，超出时通过 `next_offset` 继续。目录递归深度最多八层，目录项上限十万，累计名称上限 32 MiB。
- 文件访问依赖 Linux `openat2` 和 `/proc/self/fd`。只打开当前用户拥有的目录及无额外硬链接的普通文件，不跟随符号链接，不跨越日志根目录内的挂载点。请求不接受路径。私有记录通过目录锁、修订复核、原子改名和回读校验发布。
- 验证时先构建工作区，运行 `cargo test -p agentdrome-reader` 和 `python3 -B tests/framework/session_reader.py --bin "$PWD/target/debug/agentdrome" -v`。用例使用临时目录及合成会话，不访问真实账号或系统服务。
