# 切换受管 CLI 选择的实现

适用于 Linux 的 Codex 和 AGY。每次只切换一个本机应用。原生登录、已有客户端目录、正在运行的会话、进程管理和其他应用保持原位。

| 一起交给目标的能力 | 核对内容 |
| --- | --- |
| `provider.activate`、`provider.deactivate`、`provider.selection`、`provider.rollback` | 默认选择、供应商 ID 和修订、历史选择和已验证的配置补丁 |
| `instance.list`、`instance.save`、`instance.remove` | 全部具名实例、项目的设备号和 inode、启动参数、本机账号引用 |
| `runtime.launch`、`runtime.transcripts` | 启动和目录发现共用同一份历史索引，保留来源、首次记录时间和配置修订 |

从具名实例启动并核对本机账号后，索引会保留当时选用的实例 UUID。更名或删除实例不会抹掉这条历史。它只说明启动时的选择，不能证明原生登录或命令执行成功。多个实例共用目录时，[用量归属](../../plugins/telemetry/README.md#归属与证据)可能仍无法区分。

只有包含这些历史引用的快照才要求目标声明 `managed-instance-ref-v1`。若预演显示不兼容，请先更新接收方。切回无法读取新索引的旧版程序时，使用相符的停机备份，并独立保留新增数据。不要删除引用来绕过核对。

原目录中的原生登录文件、API Key、OAuth 令牌、会话内容和外置密钥不会写入迁移快照。受管启动仍按原流程核对账号和供应商，AGY 可能共享系统钥匙串。不迁移账号库或重新授权。目标插件在同一系统用户下执行，交接的实例和备份包含本机路径，**只安装经过审查的程序**。

## 预演与确认

先按[插件说明](plugins.md)核对原节点、作用范围与当前绑定。停止其他工具对状态目录的直接写入，备份完整状态目录和原生配置。终端与服务使用相同的发行版和 `AGENTDROME_HOME`。以下示例在解压后的发行目录执行。

原生插件继续负责进程、登录和官方配额。随包提供两个独立的受管实现，默认未安装。选择所需的一个在本机安装，保留停用状态。插件页在本机识别出候选后会显示预演命令。

```sh
./agentdrome plugin install ./agentdrome-codex-managed --trust
./agentdrome plugin replace codex codex-managed --group managed --app codex
```

AGY 的对应命令为

```sh
./agentdrome plugin install ./agentdrome-agy-managed --trust
./agentdrome plugin replace antigravity agy-managed --group managed --app agy
```

逐项核对 `from`、`to`、`app`、程序摘要、两端摘要中的生效选择、实例数、目录数、备份数和来源绑定数。预演只读取本机元数据和相关的受管配置，无需启动客户端、刷新登录或请求模型。

- `incompatible` 包含 `recheck-instances` 时，检查本机原生账号、项目目录和启动参数。文件夹被删除后同名重建也要重新保存实例。
- `recheck-active-provider` 表示当前选择无法核实。核对供应商修订、授权和 AGY 配置，再显式重新激活或清除失效选择。历史引用可保留，恢复时仍会单独核对。
- 同一应用的旧实例绑定指向不同实现、存在跨应用通配绑定、受管目录有符号链接、客户端主目录的权限允许其他用户访问、来源索引或配置备份不一致时，暂停切换。在原实现上检查备份和目录归属，避免覆盖尚未核清的副本。
- Codex 的历史路由补丁会校验原始配置文件路径、凭据助手命令和数据目录。如果移动过发行目录，旧补丁可能无法通过校验。先在隔离副本中核实原有安装路径和版本，勿批量替换路径或删除备份。
- 仅当目标内容已经备份并允许替换时，才在确认命令中加入 `--overwrite`。现有目标中的记录不会自动合并。

将本次预演的 `plan_sha256` 原样填入命令。目录、元数据或目标变化时需重新预演。

```sh
./agentdrome plugin replace codex codex-managed --group managed --app codex \
  --expect '<本次预演的 plan_sha256>' --apply
./agentdrome capabilities
./agentdrome invoke provider.selection --app codex
./agentdrome invoke instance.list --app codex
```

确认期间，原实现继续提供查询，宿主串行执行写入与受管启动。目标先在独立目录暂存每页，整体验证后原子发布到目标插件的私有存储。宿主再单独导出目标，比较每行、页链、计数和目录身份，最后一次性更新该应用的所有受管绑定。旧的写入预演会失效。停用接管的插件后，该应用的受管操作暂停，直至重新启用。

## 回退和中断处理

回退时先确认原生插件可用。反向复制当前完整快照，包含切换后的新增、删除和修改。先预演，核对目标内容并备份。

```sh
./agentdrome plugin replace codex-managed codex --group managed --app codex
./agentdrome plugin replace codex-managed codex --group managed --app codex \
  --expect '<本轮反向预演的 plan_sha256>' --overwrite --apply
```

如果操作中断或未收到结果，先在原主机查询 `capabilities`、`audit`、`provider.selection` 和 `instance.list`。注册表更新前原实现仍是唯一写入方，目标可能已有暂存页或完整副本。确认当前归属后，从对应源重新预演。不要用解绑、复制配置目录或直接编辑索引的方式回退。

原生目录固定在原应用的数据目录中。接收方的 `managed-store/current.json` 指向其当前元数据，旧版平铺文件和之前的代际会保留。每个已发布的代际都应包含 `instances.json`，即使实例已全部移除。清单缺失时会暂停切换和受管写入，请核对完整备份。备份时保存整个状态目录，勿单独恢复平铺文件、删除标记或手动切换代际。回到不支持该流程的旧程序时，应先在隔离副本中验证完整状态，必要时恢复与旧程序匹配的备份，并单独保留后续写入。
