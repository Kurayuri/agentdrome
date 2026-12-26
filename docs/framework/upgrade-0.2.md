# 从 0.1.1 升级至 0.2

先在隔离目录验证旧数据，再更新中心和一台节点。整个过程中保留旧版安装目录、节点身份、状态目录和外置密钥。新版程序同目录中的插件和网页属于同一份发行包，请整体更换。

## 升级前记录

1. 在各机器查清现有服务使用的系统用户、数据目录、端口、环境变量和插件目录。分别用旧 CLI 记录 `status`、`pair list`、`plugin list`、`capabilities` 和 `invoke telemetry.summary`。在有中心的节点另查 `invoke telemetry.health --app codex` 和 `--app agy`。把结果保存在私有目录，记下原中心 ID、证书指纹、待传量、请求数、四项 Token、未知费用数与已有金额。
2. 停止旧服务和其他写入者。对完整的 Agentdrome 状态目录做一致备份，保留文件所有者、权限、SQLite WAL 及其他旁文件，另存 `AGENTDROME_VAULT_KEY_FILE` 指向的外置密钥。单独保护原生客户端配置和可能要重新核对的会话日志。不要只复制主数据库，或把包含登录信息的备份放在 Web 目录。
3. 在不接入原网络、不启动客户端的隔离环境中，用备份副本试读。用 `--home` 指向副本，逐项对比上一步结果。不要同时上线使用相同节点身份的两个副本。`--home` 仅控制 Agentdrome 数据，不会改变已有原生客户端的默认目录。
4. 核对[发行包和内层文件校验值](quickstart.md#1-准备可执行程序)。旧服务尚在运行时，新 CLI 会把调用交给旧服务。切换前确认终端和服务使用的是同一套程序。

## 按节点切换

先让中心加载新版宿主和兼容账本。保留原服务的 `--home`、`--port`、`--peer-listen` 和外置密钥设置。确认 `plugin doctor`、`capabilities` 以及原有账本查询正常后，升级一台节点。以下命令只读取本机的状态和历史，`AD` 为新程序的绝对路径。

```sh
"$AD" plugin doctor
"$AD" collection status
"$AD" fleet
"$AD" invoke telemetry.health --app codex --input '{"diagnostics":true}'
"$AD" invoke telemetry.summary --input '{"channel":"sessions"}'
"$AD" invoke telemetry.summary --input '{"channel":"gateway"}'
"$AD" quota status
```

- 进程协议仍使用 v1。新版账本也能读取旧记录，v1 投递保留原始摘要。含新归属、分项报价或目标引用的 v2 投递，要求中心明确支持该版本，且应答须匹配批次、摘要和条数。看到 `upgrade_hub` 时保留队列，升级接收端后再查。旧中心接入测试不能代替所有插件组合的互操作验证。
- 新建目录采用离线 LiteLLM 目录，旧目录继续使用原价目表和显式绑定。要更换，先[比较价目表和补价范围](../../plugins/pricing/README.md)。迁入或重扫不会替已入账记录重新报价。
- 如果原外部插件与新增的内置插件同名，宿主会隔离冲突并保留数据。在本机核对授权、绑定和私有目录，备份后再处理旧注册。请勿把旧插件的私有数据直接交给新实现。
- 看板缺少新增能力时，先检查账本、同步和查询插件各自的版本。缺少来源不会抹去已有历史。旧版全局目录的局部绑定如需修复，参见[绑定范围](plugins.md#共享状态和绑定范围)。

在节点选择一次只读本机日志的同步预览，确认后检查 `pending` 是否逐渐下降。对照相同时间范围、节点和通道的汇总。待传清零后重复同步，未发生新请求时金额与请求数应保持不变。核实另一台节点仍能独立工作，再逐台更新。不要用真实推理或联网查额度来判断补传是否正常。

## 账本备份和回退

升级到 0.2 后，在支持该能力的 Unix 本机账本上可另外创建一份数据快照。名称在本插件内唯一，以下命令以 `before_import` 为例。

```sh
"$AD" ledger backup before_import
"$AD" ledger backup before_import --apply
"$AD" ledger backups
"$AD" ledger recover before_import
```

`recover` 首先预览。确认来源、内容摘要、冲突数和新增行数后才使用 `ledger recover before_import --apply`。恢复只补缺失的行，冲突时整批中止。文件含历史明细和配额，未加密。它不能恢复节点身份、账号、外置密钥、采集游标或补传队列。详见[账本说明](../../plugins/telemetry/README.md)。

切回其他采集器时按[全量核对流程](../../plugins/sync/README.md)执行。切回旧宿主前先停止新服务，封存最新数据、日志和未投递批次。仅当已在隔离环境验证旧程序可读取现有状态时才直接切回。否则恢复匹配旧程序的整份一致备份，单独保留升级后新增的数据，核清时间范围和来源后再迁入兼容端。恢复旧目录无法自动保留备份之后写入的内容。不要并行写两份账本或手改中心 ID 来消除积压。
