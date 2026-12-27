# 可替换的 Python 账本

`plugin.py` 是单文件可执行插件，ID 为 `alternate-telemetry`。使用 Python 3.9+ 标准库和宿主分配的 `AGENTDROME_PLUGIN_DATA`，只在自己的目录维护 `example-ledger.json`。支持 `telemetry.ingest`、`summary`、`history`、`quota`、`export`、`restore` 六项契约。旧 CC Switch SQLite 快照需先由内置账本导入。

该示例用于小型数据和契约演示。它用 Unix 文件锁串行执行写请求，按页暂存记录，每次写入原子替换整个 JSON 文件。汇总与筛选会扫描内存中的全部记录。大量数据请使用内置 SQLite 实现。脚本需要支持 fcntl 和可执行 Python 脚本的 Unix 环境。

## 独立验证

在仓库根目录运行。默认使用 `target/debug/agentdrome-telemetry`，可用 `TELEMETRY_BIN` 指定绝对路径。

```sh
cargo build -p agentdrome-telemetry
python3 -B examples/alternate-telemetry/test_roundtrip.py -v
```

测试通过标准输入输出调用真实 Rust 与 Python 插件，在临时目录完成 Rust → Python → 写入另一节点 → Rust，核对两端的用量汇总、历史、配额与重新导出的摘要。会话及导入历史为默认通道 `sessions`，中心网关观测独立使用 `channel=gateway`。另验证损坏页拒绝、相同确认重放和并发写入。此测试未经过 GUI 或网络。

## 通过宿主切换

在测试用的 Agentdrome 主目录中运行。`plugin install --trust` 会执行该脚本获取能力清单，初始保持禁用。先检查插件代码，再安装。切换前核对源记录数和目标现有记录数。

```sh
agentdrome plugin install examples/alternate-telemetry/plugin.py --trust
agentdrome plugin replace telemetry alternate-telemetry
agentdrome plugin replace telemetry alternate-telemetry --apply
agentdrome invoke telemetry.summary
agentdrome plugin replace alternate-telemetry telemetry
```

最后一条命令预览回切。回切前保留目标旧账本的备份，确认无须保留目标内容后，在该命令加 `--apply --overwrite`。宿主会重读目标账本，比较数量和最终摘要，成功后整体切换六个能力。源插件停用时 `telemetry.import` 也会暂停使用。

## 快照约定

- `schema=1`，行按 `node, kind, app, id` 升序。每行含 `node`、来源优先级 `rank`，以及 `metric` 下二选一的 `usage` 或 `quota`。导入保留原始行和优先级，报表层再执行覆盖规则。
- `digest` 是 `[schema,snapshot,total,offset,previous,rows]` 规范 JSON 的 SHA-256 十六进制摘要。递归按字段名排序，使用 UTF-8，无额外空白，不转义非 ASCII 字符。仅在计算摘要时，将每个浮点值替换为 `{"$f64":"16位小写十六进制"}`，值为 IEEE 754 binary64 大端位串。整数和金额字符串保持原值。
- 第一页 `previous` 为空字符串，后续为前一页的 `digest`。`next` 是下一页游标或 `null`。页数和分页边界影响摘要链，复核需使用相同分页设置。摘要用于发现传输不一致，节点认证由宿主负责。
