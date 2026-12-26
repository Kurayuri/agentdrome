# 本机技能和提示词

`resources` 管理 Linux 上 Codex 和 Antigravity（AGY）默认实例的单文件 Markdown 资源。**先把内容保存到本机共享目录，再分别为每个应用启用。** 更新共享目录不会改动任何已启用副本。新建资源时两个应用都停用，已有的副本会继续使用各自版本。

所有 `resources.*` 能力仅在目标机器本地可用，受[宿主预览和确认机制](../../docs/framework/plugins.md)约束。插件声明 `native-config` 和 `local-templates` 权限。模板正文、差异和回退凭据只供有权操作本机的用户或获授权的组合插件使用。正文以明文保存在本机，勿放入账号、密钥或其他秘密。客户端可能将启用的指令发给模型或据此采取操作，导入前请读完内容。

## 确认目标

以下路径相对运行宿主的系统用户。若同时设置了多个变量，优先使用表中靠前的值。使用常驻服务时，生效的是服务启动时的环境。

| `--app` | 根目录优先顺序 | 提示词 | 技能 |
| --- | --- | --- | --- |
| `codex` | `AGENTDROME_CODEX_HOME`、`CODEX_HOME`、`$HOME/.codex` | `AGENTS.md` | `skills/<id>/SKILL.md` |
| `agy` | `AGENTDROME_AGY_HOME`、`GEMINI_CLI_HOME`、`$HOME/.gemini` | `config/AGENTS.md` | `config/skills/<id>/SKILL.md` |

只写默认用户级配置。单独的受管实例、项目文件和 Gemini CLI 的 `GEMINI.md` 不在此范围内。插件会回读磁盘，不启动客户端、不改账户、不请求模型。是否重新加载、是否受更高优先级的项目设置或客户端长度限制影响，请在客户端确认。

- 各应用根目录须已存在，使用不同的绝对路径，不能互相包含或与宿主状态目录重叠。请确认当前用户拥有根目录及相关下级目录，且组和其他用户不可写。原生目录可以为 `0755` 或 `0700`。只在确认启用时创建缺少的子目录。
- 拒绝符号链接、额外硬链接、可执行文件、特殊设备和不可安全改写的文件。新文件为 `0600`，已有文件保留普通读写权限位。修改采用同目录原子替换，要求文件系统支持 Linux 的 `RENAME_NOREPLACE` 和 `RENAME_EXCHANGE`。不要同时使用其他工具写入。涉及自定义 ACL、扩展属性或特殊文件元数据时请先单独备份，这些元数据不提供迁移保证。
- 共享目录最多 128 项，包含在用副本和回退内容的登记文件上限为 16 MiB。每项最多 32 KiB UTF-8，合并后的原生文件最多 512 KiB。ID 在技能和提示词间共用，限定 1 至 64 个小写英文字母、数字和中间的单个短横线。版本采用不含构建元数据的 SemVer，最多 64 个字符。同一 ID 不能更换种类，有实质变动的版本必须提高。

## 编辑和导入

下文用 `AD` 指向发行目录中的 `agentdrome` 程序。使用相同的 `AGENTDROME_HOME` 或 `--home`。它只改变宿主状态目录，无法隔离原生应用。不要把临时宿主直接连到日常客户端做试验。

下文的写命令均只预览。检查返回的 `diff.added`、`diff.removed`、来源、摘要和目标。服务运行时，可用同一 CLI 执行 `"$AD" confirm "$OPERATION_ID"` 确认刚才输出的 `operation_id`。独立 CLI 退出后预览失效，可在核对输入和文件后为原命令加 `--apply`，该调用会重新预览并立即确认。**出现冲突要重新检查，不要盲目重试。**

```sh
"$AD" --json invoke resources.list --app codex --input '{}'
"$AD" --json invoke resources.save --app codex --input - <<'JSON'
{"id":"review","kind":"prompt","version":"1.0.0","revision":0,"content":"先说明验证范围，再列出可以复现的问题。\n"}
JSON
```

新建填 `revision: 0`。编辑时先用 `resources.get` 读取该 ID 的目录正文，提供现有 `revision`、更高版本和完整新正文。`resources.save` 将来源标记为 `editor`。差异会略去首尾完全相同的行，保留原有换行。禁用或回退时也只展示该项受管内容，不返回用户自己的 `AGENTS.md` 段落。

从文件导入时，先调用 `resources.list` 让宿主建立私有插件数据目录。把事先审阅的单个文件放到 `<宿主状态目录>/data/resources/inbox/<来源>/<id>/<版本>/`。从 `inbox` 起每层目录设为 `0700`，文件设为 `0600`。提示词使用 `PROMPT.md`，技能使用 `SKILL.md`。不要放入其他文件。仅允许名称、非空描述和可选匹配版本组成的简单单行技能头。示例的 ID 为 `lint`。

```markdown
---
name: lint
description: Review one local change
version: 1.0.0
---
列出影响范围，逐项说明验证方式。
```

本地文件使用 `source: "local"`，可附加小写 SHA-256。其他命名来源须遵守 ID 命名规则并提供**独立核实**的 64 位小写十六进制摘要。`editor` 保留给本机编辑。示例假定可信来源 `team` 的样本已放入 `inbox/team/lint/1.0.0/SKILL.md`，并已通过独立可信渠道取得 `VERIFIED_SHA`。插件核对文件的精确字节，不验证发布者身份，不执行脚本，也不会下载、解压或跟随引用。

```sh
printf '{"id":"lint","kind":"skill","version":"1.0.0","revision":0,"source":"team","sha256":"%s"}\n' "$VERIFIED_SHA" |
  "$AD" --json invoke resources.install --app agy --input -
```

确认导入后可以检查同一来源，指定候选版本时也要先把对应文件放到本机。`current` 代表本版本摘要相符。`changed` 是同版内容改变，不能直接覆盖。`newer` 或 `older` 只表示候选版本顺序，仍需独立核实实际导入的摘要。`missing`、`invalid`、`unavailable` 分别表示未暂存、格式不符、无法安全读取。`editor` 表示本机编辑。

```sh
"$AD" --json invoke resources.check --app agy --input '{"id":"lint"}'
"$AD" --json invoke resources.check --app agy --input '{"id":"lint","version":"1.1.0"}'
"$AD" --json invoke resources.get --app codex --input '{"id":"review"}'
```

## 按应用启用、停用和回退

从 `resources.list` 读取 `revision` 后替换示例中的 `1`。它是当前目录修订号，`deployed.revision` 才是当前应用已投放的版本对应修订。启用是投放目录最新版，停用将 `enabled` 设为 `false`。将 `--app codex` 改为 `--app agy` 时需要为另一端重新预览、确认。

```sh
"$AD" --json invoke resources.plan --app codex --input '{"id":"review","revision":1,"enabled":true}'
"$AD" --json invoke resources.set --app codex --input '{"id":"review","revision":1,"enabled":true}'
"$AD" --json invoke resources.list --app codex --input '{}'
```

`resources.plan` 是只读预检。`resources.set` 预览同一份文件差异、文件摘要和操作前后的受管版本。组合插件必须在执行 `set` 时提供最近一次预检的 `expect` 摘要。任何目录修订、发布变动或目标变化都可能使此前的摘要失效，请逐项重新检查。组合只应导出经选择的 ID、种类、版本、模板摘要和启用意图。不要传出本机正文、路径、预检结果、凭据或授权。

- 同一应用可以启用多个提示词，每个 ID 单独用注释标记范围。初次启用追加到文件末尾，更新和停用只替换完整匹配的标记块。其余字节原样保留。技能要求独占该 ID 目录中的 `SKILL.md`，不会接管已有同名文件或带其他内容的目录。
- `enabled`、`disabled` 和 `outdated` 表示磁盘与登记相符、未启用、仍投放较旧版本。`modified`、`missing`、`conflict` 或 `unavailable` 时请先检查本机文件和路径。列表中的布尔 `enabled` 仅表示登记意图。
- 每次实际改变的 `set` 返回该应用和 ID 对应的 `rollback.receipt`（64 位小写十六进制字符串），和预检及其后的 `list` 一致。上一个版本在 `rollback.previous`，原本停用时为 `null`。未发生改变的 `set` 不签发凭据，保留之前的回退记录。回退只消费最近一次变更的凭据，恢复原副本或停用状态。回退不降级共享目录，不改另一应用。撤销提示词停用时会核对其余内容的摘要，按原位置插回。如果其余内容已变化，会停止回退，避免改变指令顺序。连续停用多项时可按相反顺序逐项回退。

```sh
printf '{"id":"review","receipt":"%s"}\n' "$RECEIPT" |
  "$AD" --json invoke resources.rollback --app codex --input -
"$AD" --json invoke resources.set --app codex --input '{"id":"review","revision":1,"enabled":false}'
```

## 手工修改、卸载和中断

1. 受管段落或技能文件若有手工修改，先另存需要保留的内容。可恢复完整原段落，或在原技能文件中恢复原文和权限，再用 `list` 核对。技能文件替换了 inode、目录变更、用户希望保留自己的改动时，使用 `resources.detach` 解除该应用此项托管并放弃回退记录。**文件仍在，客户端可能继续使用。** 重新启用前，自行检查、备份并移走同名技能或该 ID 的保留标记，插件不会自动接管。
2. 所有应用都已停用或解除托管，才可用 `resources.remove` 从共享目录卸载。它删除该项模板及其回退记录，保留原生文件与暂存来源。移除插件自身不会撤销已投放的资源，宜先处理各应用副本。
3. 断电或写入中断后先查看 `resources.list` 和 `audit`。若出现 `recovery_required`，在 `pending.app` 上预览 `resources.recover`。目标内容和文件身份仍符合预期时，`finish` 登记已完成的变更，`cancel` 撤销未发布的登记。两者都不会重复发布。未完成的操作可能保留空目录。
4. 目录、原文件或临时副本发生了无法验证的变化时，先备份、核对原生目录及 `pending.temporary` 指出的同目录临时文件。确认使用 `{"keep_files":true}` 后解除当前应用该项托管并保留所有文件，包括可能含有原生正文的临时文件。请在本机私下整理这些文件。登记文件自身损坏时应停止操作，并从对应节点的一致备份恢复。

```sh
"$AD" --json invoke resources.detach --app codex --input '{"id":"review","revision":1}'
"$AD" --json invoke resources.remove --app codex --input '{"id":"review","revision":1}'
"$AD" --json invoke resources.recover --app codex --input '{}'
```
