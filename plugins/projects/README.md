# 项目组合

`agentdrome-projects` 为 Linux 上的 Codex 和 AGY 整理项目引用。每次操作必须选择本机应用，实例为 `default`。所有 `projects.*` 能力均为 `Local`。切换目录、打开项目、保存组合或导入公开包都不会执行原生程序、切换登录或改写客户端。

**工作区决定选用哪些条目。实际写入范围由各个客户端适配器决定。**

| 条目 | 核对方式 | 实际影响 |
| --- | --- | --- |
| `mcp` | `mcp.list`、`mcp.plan` | 本机应用的默认客户端配置，其他使用此配置的项目也受影响。客户端将来可能启动程序、连接外部地址或转发环境变量 |
| `skill`、`prompt` | `resources.list`、`resources.plan` | 本机应用的用户级文件。多个提示词可共用一个文件 |
| `provider` | `provider.get`、`provider.selection` | 须单独操作。Codex Responses 影响新线程的默认路由并清除受管 CLI 选择。原生供应商和 AGY Gemini 影响下次未另选账号的受管 CLI 启动 |
| `instance` | `instance.list` | 仅核对本机已有的受管 CLI 实例、修订与项目目录。显式启动实例会使用对应账号目录，不保证继承默认供应商、MCP 或资源。AGY 可能共享系统钥匙串 |

项目插件只读项目目录的路径和文件系统身份，不读写其中的文件。供应商和实例条目标为 `manual`，不会触发 `provider.activate`、凭据解析或客户端启动。需要时请在本机核对[供应商与受管选择](../providers/README.md#按应用启用和恢复)，独立预演并确认。核实供应商修订和账号，保存实际返回的 `backup_id`。恢复前用 `provider.selection` 检查，再以该 ID 预演 `provider.rollback`。受管指针不证明新线程的有效路由或原生客户端已登录。

## 保存全局和工作区组合

先查看现有记录和修订。下方示例中的路径、目录条目和修订号都要替换成本机实际值。写操作默认预演，核对后再给原命令追加 `--apply`。CLI 的 JSON 响应中，业务字段位于 `result`。

```sh
agentdrome invoke projects.list --app codex
agentdrome invoke mcp.list --app codex
agentdrome invoke resources.list --app codex
agentdrome invoke projects.save --app codex --input '{
  "if_revision":0,
  "items":[{"kind":"mcp","id":"docs","revision":2,"enabled":true}]
}'
```

省略 `workspace` 表示本应用的全局组合。创建时 `if_revision` 填 0，修改时填自己的当前修订号。工作区还须提供当前全局修订 `if_global_revision`，没有全局组合时填 0。使用已有目录的真实绝对路径，不带符号链接或尾斜杠。目录被移动或替换时，先核实并用 `projects.remove` 移除旧引用，再以新目录重新保存。

```sh
agentdrome invoke projects.save --app codex --input '{
  "workspace":"/home/demo/repo","if_revision":0,"if_global_revision":1,
  "items":[
    {"kind":"mcp","id":"docs","revision":2,"enabled":false},
    {"kind":"prompt","id":"review","revision":4,"enabled":true}
  ]
}'
agentdrome invoke projects.plan --app codex --input '{"workspace":"/home/demo/repo"}'
```

- `save` 替换指定组合的全部本机引用。新工作区默认继承全局组合。保存 `inherit:false` 可关闭继承，编辑时省略该字段沿用原设置。工作区覆盖全局中的同一供应商位置、同 ID 的 MCP 或资源。技能和提示词共享 ID 空间，不可混用同一 ID。
- 供应商与实例各至多一个，使用 UUID 和正整数 `revision`，不填 `enabled`。实例只可保存在工作区，目录须与实例配置完全匹配。MCP 与资源必须明确指定 `enabled`。省略条目不代表停用，显式选 `false` 才会为已生效的条目生成停用计划。
- `projects.remove` 只接收上述路径和修订条件。删除工作区组合后，全局引用可再次被选中。删除不撤销已应用的配置，也不删除客户端文件、项目或操作记录。

## 逐项预演、确认和回读

`projects.plan` 按条目返回来源 `source`、实际作用范围 `scope` 和状态。已符合期望时为 `matched`。缺少本机引用、授权、绑定不一致、用户修改或修订过期时为 `blocked`，请按 `reason` 和 `help` 在所属插件核对。保存引用不代表已获得授权。一个条目有冲突时可以独立处理其他就绪条目。

对于 `ready` 项，先打开其 `review.capability`，原样提供 `review.input`，核对本机声明、程序证据或实际文件差异。项目预演中不复制提示词、MCP 命令和环境引用。下例的两个确认值均为 64 位小写十六进制。在项目条目中取得 `expect`，在独立原生预演中取得的 `expect` 填入 `review`。

```sh
agentdrome invoke resources.plan --app codex --input '{"id":"review","revision":4,"enabled":true}'
agentdrome invoke projects.apply --app codex --input '{
  "workspace":"/home/demo/repo","kind":"prompt","id":"review",
  "expect":"<项目条目的 expect>","review":"<资源预演的 expect>"
}'
```

确认后只会通过所属插件处理选中的一项。每次执行都重查实施方、修订、目录身份、权限与目标状态。回读匹配后才记为 `applied`。文件、绑定、目录或上一回执变化后要重新预演，尤其在多个条目共用文件时。没有整批执行、后台重试或自动跨机控制。

```sh
agentdrome invoke projects.history --app codex
agentdrome invoke projects.rollback --app codex --input '{"receipt":"<项目操作 UUID>"}'
```

回退使用项目记录里的 `receipt`，独立预演、确认并回读。只有原生最后一次回执、实施方和部署状态都匹配才能恢复。已经在原生插件中再次更改时请先核对，项目不会覆盖后续修改。回退仅恢复先前生效的副本，组合和资源目录仍保留原本选择的目标版本。

写入前，插件在私有目录保存本次意图及预期回执。中断或无法核实结果时，`history` 标记 `requires_review:true`，同一应用的同一位置暂停新的项目写入。请先在原生插件中确认没有仍在运行的操作，核对文件、当前修订和回执。必要时先完成所属插件的恢复流程，再预演并确认下列操作。

```sh
agentdrome invoke projects.review --app codex --input '{"receipt":"<项目操作 UUID>","reviewed":true}'
```

复核只读原生状态。完整匹配目标回执时记为 `applied`。中断的回退已恢复原状态且原回执已消费时记为 `rolled_back`。其余情况只能由用户确认后以 `reviewed` 关闭，不推断成功、不补做写入。每应用最多 128 个组合，每个组合最多 32 项，历史保留最多 256 项并优先保留未核实记录。超过容量的历史回退须在所属插件独立核实。

## 只交接选中的公开引用

```sh
agentdrome invoke projects.export --app codex --input '{
  "workspace":"/home/demo/repo",
  "include":[{"kind":"mcp","id":"docs"},{"kind":"prompt","id":"review"}]
}'
```

只传递结果中的 `agentdrome-project-v1` 包。每次必须明确选取 1 至 32 项。它只包含应用和下列字段。

| 类型 | 可携带内容 |
| --- | --- |
| 供应商 | 类型、公开 ID、来源修订 |
| MCP | 类型、公开 ID、声明摘要、期望启停状态 |
| 技能或提示词 | 类型、公开 ID、版本、内容 SHA-256、期望启停状态 |

不得在公开标识和版本中放置敏感信息。导出不含账号、访问权限、密钥、程序、URL、变量名、正文、来源目录、工作区、实例或回退凭据。私有状态绑定本机身份，不能用复制整个项目数据目录的方式交接。

在目标机先登记所需条目并按需独立登录、补录密钥或核对分配。按下列输入组织 `projects.import`，将 `bundle` 换成源机导出结果中的完整对象，路径和修订条件遵循本机保存规则。

```json
{
  "workspace": "/home/other/repo",
  "if_revision": 0,
  "if_global_revision": 0,
  "bundle": {
    "format": "agentdrome-project-v1",
    "app": "codex",
    "items": [
      {"kind":"mcp","id":"docs","digest":"<原声明摘要>","enabled":false},
      {"kind":"prompt","id":"review","version":"1.2.3","sha256":"<内容摘要>","enabled":true}
    ]
  },
  "bindings": [{"kind":"mcp","id":"docs","target_id":"docs","revision":7}]
}
```

供应商和 MCP 必须各自明确提供来源 ID、本机 ID 与本机修订。供应商对应关系由用户选择，不继承来源授权。MCP 声明摘要包含 ID，目标机必须登记相同 ID 和声明，程序身份和环境可用性须在本机核实。资源按 ID、类型、版本和内容摘要核对后采用目标机修订。出现 `safe:false` 时请按 `issues` 补齐，整包都不会保存。成功确认只合并所选引用，保留其他本机条目。随后重新检查 `projects.plan`，分别批准要应用的操作。

## 发行集成与验证

宿主将本插件及同一应用的全部 `projects.*` 能力作为一组启用。读取供应商公开信息只需要 `provider.get`。另须独立授权 `provider.selection`、`instance.list`、`mcp.list`、`mcp.plan`、`mcp.sync`、`mcp.rollback`、`resources.list`、`resources.plan`、`resources.set`、`resources.rollback`。同一类操作的目录、计划与写入须来自相同插件 ID、版本和宿主提供的程序摘要。没有凭据、配额、进程控制或供应商激活依赖。

离线单测可用 `cargo test --offline -p agentdrome-projects`。在含三个项目插件及原生适配器的本机测试构建旁，运行 `python3 -B tests/framework/projects.py --bin target/debug/agentdrome -v`。测试使用临时宿主、虚构目录和回环监听，另通过模拟宿主验证应答丢失、撤权、实现替换与过期确认。
