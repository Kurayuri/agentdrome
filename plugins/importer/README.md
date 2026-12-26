# 迁入账号和供应商目录

两项导入能力仅可在目标主机调用。请先制作独立快照，核对预览后再确认。导入只新增目录条目，不启动客户端，不会给已有条目重新授权。以下示例中的 `AD_HOME` 是目标 Agentdrome 数据目录。

## 多来源预演与核对

可继续用单份 `path`，也可将同类目标的来源放入一个 `sources` 数组。每批最多 32 份快照，合计最多 1500 行。账号与供应商分开处理。顶层 `app` 限定整批，单份来源也可以指定 `app`，两者要相符。下面将 Auth Hub 和 Cockpit Tools 摘要合并预演。

```sh
agentdrome --home "$AD_HOME" invoke migration.accounts --input '{
  "sources":[
    {"path":"/backup/hub.db","source":"auth-hub"},
    {"path":"/backup/antigravity_accounts.sqlite","source":"cockpit-tools","app":"agy"},
    {"path":"/backup/codex_accounts.sqlite","source":"cockpit-tools","app":"codex"}
  ]
}'
```

核对每份 `sources[].outcomes` 和每条 `items[]`。其中 `source_index` 和 `row` 从 1 起算，分别指输入顺序和筛选后的行号。`id` 是将写入的稳定 UUID。相同的人可能使用多个来源，系统不会按姓名或邮箱关联。账号原始 ID、登录材料和来源路径不随报告输出。

| `decision` | 处理方式 |
| --- | --- |
| `create` | 新增待授权条目。 |
| `incompatible` | 按 `reason` 核对应用、启用状态、模型或协议。 |
| `batch_duplicate`、`batch_conflict` | 同一批内同 ID 只接收第一条匹配记录。后者表示公开字段有差异，确认前请核对来源顺序。 |
| `existing`、`existing_changed`、`concurrent_duplicate` | 保留已有条目。分别表示公开字段相同、有变化或写入时已存在。 |
| `retired`、`account_retired` | 跳过已删除的目标或配套账号，不恢复旧授权。 |
| `resume_placeholder` | 上次供应商迁入中断，重用同 ID、名称、应用和认证方式的本机初始待授权账号。 |
| `account_conflict` | 占位已变化或账号已就绪。保留原状，请手动核对绑定。 |

预演时 `before` 和 `expected_after` 分别为目标目录当前数量和预期数量。明确传入 `"dry_run":false` 并加 `--apply` 后，检查 `after` 回读数量和 `verified` 逐条核对数。每个新增账号都必须是本机待授权状态，新增供应商还需核对模型、协议、地址及配套账号。若预览后公开字段变化或目标目录有变动，需重新预览。

同批来源会在第一次写入前全部验证。任务中断或回读失败时，使用原快照和相同顺序重试预演，检查 `resume_placeholders` 和 `skipped`。目录写入成功后仍需重新授权。旧服务停用后可直接用 `account.list`、`provider.list` 查看，历史用量和配额另见[账本迁入](../telemetry/README.md#一次性导入)。

## Auth Hub 和 Cockpit Tools 账号

`migration.accounts` 在本机创建需要重新登录的原生账号。即使运行在中心，新增账号也只有本机托管权限。账号目录不会导入凭据、设备关联、当前账号、供应商、会话或已有授权。可在本机 Web 控制台的快速操作中搜索“导入账号目录”。

### 选择来源

- `source: "auth-hub"` 为默认值。请提供 Auth Hub 服务器数据库的独立 SQLite 快照。只选择 `accounts` 表的 `id`、`provider`、`enabled` 和可选的 `label`。停用及不支持的应用会标为 `skipped`。输入 `app` 可限定为 `codex` 或 `agy`。不支持 Auth Hub 的账号详情备份。
- `source: "cockpit-tools"` 必须指定 `app`。Codex 使用 `codex_accounts.sqlite` 的摘要索引快照，Antigravity 使用 `antigravity_accounts.sqlite` 的摘要索引快照。读取已完成索引的当前一组 `summaries.account_id`，Antigravity 还读取摘要名 `name`。不获取 `payload`、邮箱列或账号明细。索引未完成、应用或版本不匹配时导入会停止。
- 对 Cockpit Tools 也支持旧版无凭据摘要文件的独立副本，扩展名须为 `.json`。支持 Codex 的 `codex_accounts.json` 1.0 和 Antigravity 的 `accounts.json` 2.0。仅保留来源 ID 和可用摘要名称，忽略邮箱、时间戳及订阅信息。文件限 2 MiB，出现未知字段时拒绝整个文件。请勿提供账号详情、凭据导出或备份包。

Cockpit Tools 格式依据公开的 [Codex 索引](https://github.com/jlcodes99/cockpit-tools/blob/c3f2a914fabe468b95eba647b4ea113cc76ab356/crates/cockpit-core/src/modules/codex_account_index_store.rs)、[Antigravity 索引](https://github.com/jlcodes99/cockpit-tools/blob/c3f2a914fabe468b95eba647b4ea113cc76ab356/crates/cockpit-core/src/modules/antigravity_account_index_store.rs)、[Codex 摘要模型](https://github.com/jlcodes99/cockpit-tools/blob/c3f2a914fabe468b95eba647b4ea113cc76ab356/crates/cockpit-core/src/models/codex.rs)和 [Antigravity 摘要模型](https://github.com/jlcodes99/cockpit-tools/blob/c3f2a914fabe468b95eba647b4ea113cc76ab356/crates/cockpit-core/src/models/account.rs)核对。测试采用合成快照。

### 预演与确认

请使用 SQLite backup 生成一致的独立快照，保存在私有目录中。快照本身可能含有密钥，请勿上传或提交。选择绝对路径，旁边不能存在活动的 `-wal`、`-shm` 或 `-journal` 文件。每次最多处理 1500 行。先检查标签中有没有手动嵌入的敏感信息。标签为空、含邮箱地址或不适合显示时使用稳定别名。

```sh
agentdrome --home "$AD_HOME" invoke migration.accounts \
  --input '{"source":"auth-hub","path":"/absolute/path/auth-hub.snapshot.db"}'

agentdrome --home "$AD_HOME" invoke migration.accounts \
  --input '{"source":"cockpit-tools","app":"agy","path":"/absolute/path/antigravity_accounts.sqlite"}'
```

默认 `dry_run=true`，单独加 `--apply` 仍然只预演。核对 `items`、`matched`、`duplicates` 和 `skipped` 后，明确指定 `dry_run=false`，确认写入。例如导入 Auth Hub 的 Codex 账号。

```sh
agentdrome --home "$AD_HOME" invoke migration.accounts \
  --input '{"source":"auth-hub","app":"codex","path":"/absolute/path/auth-hub.snapshot.db","dry_run":false}' --apply
agentdrome --home "$AD_HOME" invoke account.list
```

导入项均为 `kind=native`、`custody=local`、`status=login_required`。使用新账号的 UUID，按照 [Codex 登录](../codex/README.md)或 [Antigravity 交互授权](../antigravity/README.md)重新登录。若原先使用的是 API Key，需要单独新建 API 账号。

来源系统、应用和来源 ID 共同决定目标 UUID。重跑不会覆盖同一 ID 的现有账号，也不会恢复 `account.list.retired` 中已移除的 ID。Cockpit Tools 的 SQLite 和旧版 JSON 使用同一套 ID。不同来源的同一人不会按邮箱自动合并。若快照中的公开字段或重复状态在预览后变化，需重新预览。

## cc-switch 供应商目录

`migration.providers` 是本机写操作，默认只预演。它读取独立的 cc-switch SQLite 快照，生成供应商条目与本机待授权账号。导入不修改来源，不切换运行中的供应商，不迁移登录令牌、API Key、用量、自动化脚本或请求头。

### 准备快照

用 SQLite backup 生成一致快照，保存在私有目录。快照本身可能含有密钥，请勿上传或提交。提供普通文件的绝对路径，且旁边不能存在同名 `-wal`、`-shm` 或 `-journal` 文件。插件只读打开快照，每次最多处理 1500 行。输入里可加 `"app":"codex"` 或 `"app":"agy"` 分开导入。

请把示例快照路径换成你的路径。

```sh
agentdrome --home "$AD_HOME" invoke migration.providers \
  --input '{"path":"/absolute/path/cc-switch.snapshot.db","dry_run":true}'
```

逐行核对 `items` 中的名称、模型、地址、匹配状态和原因。明确设定 `dry_run=false` 并确认后才会调用私有目录写入能力。

```sh
agentdrome --home "$AD_HOME" invoke migration.providers \
  --input '{"path":"/absolute/path/cc-switch.snapshot.db","dry_run":false}' --apply
agentdrome --home "$AD_HOME" invoke account.list
agentdrome --home "$AD_HOME" invoke provider.list
```

### 匹配与重新授权

支持 Codex Responses、AGY Gemini 和两者的原生登录。协议转换、额外认证命令、自定义请求头、缺失模型和不明确的路由会在报告中给出跳过原因。导入时仅传递 ID、名称、应用、协议、模型和基础地址。若原来在名称、模型或 URL 路径中手动嵌入了秘密，请先从快照中清理。

- `matched` 是可新增条目数，`inserted` 是实际写入数。每个新增条目都需重新授权，见 `rebind_required`。重复或不兼容的条目分别归入 `duplicates` 和 `skipped`。
- 稳定 UUID 由来源应用和原始供应商 ID 派生。重跑或换用新版快照时，已有的同一 ID 保持现状。不同来源数据库若共享这两个字段，也会视为重复。预览到确认期间会复核公开字段及重复状态。
- 内置供应商目录通过 `provider.list` 的 `retired` 数组列出已删除的 ID。再导入时，这些 ID 会标为 `duplicate` 并提示已删除，即使快照中的模型或地址有变化也不会自动恢复。需要重新使用时，请在目录中手动新建供应商、选择账号并重新激活。
- 原生账号按 [Codex 登录](../codex/README.md) 或 [AGY 交互授权](../antigravity/README.md) 完成登录。使用本机账号的 UUID 作为 `ACCOUNT_ID`。API Key 账号在本机账号管理里编辑已建占位，重新填入密钥。CLI 录入密钥时使用 `--input -` 从标准输入接收 JSON。
- 账号和供应商分别落库。若两步之间中断，可能先产生待授权账号。检查目录后可用相同快照重试。确认绑定并预览 `provider.activate` 后再启用。
