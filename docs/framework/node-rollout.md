# Linux 用户服务的分批升级

一次在一台机器上执行 `agentdrome rollout`。先更新中心，再选一台普通节点试用。确认版本、服务、补传和账本正常后，按批次逐台继续。`--batch` 是会出现在设备记录中的公开批次名，不能放路径、密钥或其他私密信息。命令不接受 `--node`，不下载、推送或远程执行程序。

## 准备本机

- 使用原用户、原 `XDG_CONFIG_HOME` 和原数据目录。服务须由 `service install` 安装且正在运行，使用发行版内置插件及同包网页。单元名称取决于安装时的完整目录写法。数据目录须使用规范的绝对路径，无符号链接或末尾斜杠。旧版没有受管单元、安装时使用别名或末尾斜杠、手写单元、额外 drop-in、外部插件目录覆盖或自定义网页目录请走[手动升级](upgrade-0.2.md)。不要改用另一种路径写法重复安装。
- 先用可信 CLI 查看 `service status`、`capabilities` 和 `plugin doctor`，记录节点 ID、版本、配对、待传量与历史。停止其他写入者和客户端。停机期间不要使用旧工具、其他配置目录或直接操作 systemd 绕过维护状态。
- 将新旧 Linux 发行包解压到独立、长期保留的目录，数据目录也要分开。可信渠道须分别确认两份 **`SHA256SUMS` 文件本身的 SHA-256**。这与压缩包摘要不同。可用已独立核验的原发行档在隔离目录重新解包计算，勿直接相信待安装目录里的清单。使用可信 `PATH`，别将发行包目录加入命令搜索路径。
- 清单须覆盖整包文件，包含 `agentdrome` 和 `web/index.html`。不接受重复路径、未列出的文件、链接、特殊文件、可被组或其他用户改写的包。保留原数据、发行包、外置密钥和用户服务配置，尤其是单元文件旁的私有 `.<单元名>.rollout/current.json`。其中保存最近一次切换的回退依据，节点备份不含服务配置。

以下变量按本机替换。全程使用已核验、支持 `rollout` 和 `recovery` 的 CLI。**每次执行升级、备份或恢复操作都先预演，核对结果，再原样追加 `--expect '<本步 result.plan_sha256>' --apply`**。不同操作、节点或批次不能共用确认值。

```sh
AD=/opt/agentdrome/admin/agentdrome
STATE="$HOME/.local/state/agentdrome"
NODE='<本机节点 ID>'
BATCH=pilot-1
NEW=/opt/agentdrome/releases/0.2.0
SUM='<新包清单摘要>'
OLD_SUM='<旧包清单摘要>'
```

## 停机、备份、切换

```sh
"$AD" --home "$STATE" --json rollout switch --node-id "$NODE" --batch "$BATCH" \
  --release "$NEW" --sha256 "$SUM" --version 0.2.0
```

1. 预演只核对服务、运行路径、参数和发行包。首次预演来源版本为 `null`。确认后，命令先通过本机已运行服务核对节点身份和版本，拒绝已知的降级以及缺少现有已启用内置插件的新包。旧服务未报告版本时保留未知，目标版本不得低于当前维护 CLI。随后临时关闭该单元的自动启动，停机、独占运行锁、记录冷状态摘要。看到 `stage=stopped` 再继续。
2. 按[停机备份和恢复演练](node-recovery.md)执行 `recovery backup` 和 `recovery verify`。单独保管密钥并在隔离目录演练恢复。**没有可用的停机备份时，先不要启动新版。** 升级只记录摘要，不自动生成备份。
3. 预演下方 `resume` 并确认。程序复核冷状态与发行包，确认目标程序自报版本后才重载单元、启动服务。保留原 home、端口和 peer 监听参数，原本显式指定的同包 `web` 路径随发行版切换。

```sh
"$AD" --home "$STATE" --json rollout resume --node-id "$NODE" --batch "$BATCH"
```

确认切换后、停机前，命令将源端已启用的内置插件 ID 保存在私有计划中。启动新版或回退时，会核对这些 ID 仍由已启用且就绪的内置插件提供。仅有同名文件不能通过核对。检查也覆盖目标端新增且已启用的内置插件。不会核实所有外部插件或业务能力。

确认完成后，`status=applied`、`stage=healthy` 表示已通过本机服务进程、节点身份、宿主版本和上述插件检查，并已恢复原自动启动设置。接着按[升级核验](upgrade-0.2.md)对比配对和待传历史。不要用真实模型请求验证。

## 中断和回退

```sh
"$AD" --home "$STATE" rollout status
"$AD" --home "$STATE" service status
```

`rollout status` 按时间顺序显示最近 64 次操作。节点目录中的 `rollouts.json` 只记录公开字段。`running` 也表示正在等待备份或恢复。`failed` 时先核对服务是否仍在运行，排除故障后重新预演 `rollout resume`。已启动的目标可重新核实。校验失败不会自动把数据交给旧程序。

旧版试验计划可能没有源端插件清单。此时仍可查状态、停机、关闭自动启动，不能直接用旧计划继续或回退。未完成的升级须保留原单元、私有计划、完整数据与备份，保持隔离并按[手动恢复](upgrade-0.2.md#账本备份和回退)核对。不要补写空清单。已完成且健康的服务可从当前状态重新预演一次切换。

如果在恢复自动启动后、记录健康结果前断电，可能看到 `stage=starting`，服务已停止但 `startup=enabled`。支持维护检查的宿主不会仅凭遗留的启动记录自行启动。旧版宿主可能没有此保护。先检查实际进程和单元，保持节点隔离。若服务仍在运行且健康，先预演 `rollout resume` 复查。若启动失败或反复重启，可先预演 `service stop`，核实单元后追加 `--apply` 停机。

服务停止但仍启用自动启动时，用下列命令关闭它。前两条是服务管理命令，只用 `--apply` 确认。最后一条仅预演，仍需按新的摘要单独确认。维护期间不能直接使用 `service start`、`restart` 或 `enable`。如果数据已变化，请先按下文封存和恢复。成功完成后会按最初的计划恢复自动启动设置。

```sh
"$AD" --home "$STATE" service disable
"$AD" --home "$STATE" service disable --apply
"$AD" --home "$STATE" --json rollout resume --node-id "$NODE" --batch "$BATCH"
```

回退最近一次切换，或取消尚未完成的升级，均从原批次和可信旧包开始。

```sh
"$AD" --home "$STATE" --json rollout rollback --node-id "$NODE" --batch "$BATCH" \
  --sha256 "$OLD_SUM"
```

确认后等到 `stage=restoring`，确保服务确已停止。若原包尚未换出且目录未变，可直接预演并确认不带密钥的 `rollout resume`。若新版已经写入，先将**完整最新目录**封存到另一私有位置 `SEALED`，保留未投递批次和备份后的写入。原路径 `STATE` 此时必须不存在。用升级前停机时生成的 `ARCHIVE` 和独立 `KEY` 恢复。两步都要分别预演与确认。

**确认 `resume` 就会按原参数启动服务，包括原来的 peer 监听和已配置的后台任务。** 恢复前先隔离外部连接并停止客户端。保持隔离，核对归档时间点之后的授权撤销、节点解绑、配对和账号变更。恢复不会自动重放这些变更。不要在回读证明前改写恢复目录。先在隔离环境完成回退和必要的权限修正，确认无误后再接入原网络。

```sh
"$AD" --home "$SEALED" --json recovery restore "$ARCHIVE" --key-file "$KEY" --to "$STATE"
"$AD" --home "$STATE" --json rollout resume --node-id "$NODE" --batch "$BATCH" --key-file "$KEY"
```

恢复会清除记住的浏览器登录并重建运行锁。`resume` 验证恢复证明中的原始和恢复后摘要。换错归档、密钥不符、恢复后再次写入都不能继续。若启动中断后产生了新写入，重新封存当前目录，再从匹配的冷备份恢复。回退成功显示 `rolled_back`。封存目录中的新增数据和待传批次须另行在兼容版本处理。绝不能同时启动同一节点身份的两份数据。
