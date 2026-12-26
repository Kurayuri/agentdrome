# 节点服务健康与升级记录

在本机执行 `agentdrome fleet` 查看各设备的最近观测。中心可以读取已配对节点的状态，普通节点只能读自己的服务与升级记录。单机也能使用这些命令。配对流程见[快速开始](quickstart.md)。

```bash
agentdrome fleet
agentdrome --json fleet
agentdrome --json capabilities
agentdrome --json --node "$NODE_ID" capabilities
```

最后一条在中心执行，`NODE_ID` 取自 `agentdrome nodes`。它向在线节点请求当前快照。节点离线时用 `fleet` 查看历史。上述查询不会发起远程升级、回退或服务重启。`fleet` 将获准读取的观测摘要缓存在当前控制台。

## 先看观测时间

`fleet` 中每行都有 `mode`。结合 `observation.at` 判断时效，所有 JSON 时间戳均为 Unix 秒。终端按本地时区显示。

| mode | 如何解读 |
| --- | --- |
| `live` | 本轮已收到宿主响应。个别原生客户端探测失败时，`partial` 仍可能为真。 |
| `historical` | 本轮未拿到有效快照，沿用上次观测。运行时长、版本和批次结果都停留在当时。 |
| `unknown` | 还没有可用的观测。 |
| `restricted` | 当前设备无权读取该目标的操作记录。 |

`capabilities` 返回顶层 `service`，`fleet` 在 `observation.service` 返回同样的字段。旧宿主和缺少有效信息的快照可能省略该对象或返回 `null`，此时终端显示 `service not reported`。

- `mode=serving` 表示响应来自持续运行的 Agentdrome 宿主，包含前台运行的 `serve`。`one_shot` 表示这次 CLI 命令临时打开了宿主。
- `uptime_seconds` 是该宿主在观测时已经运行的秒数。它不能说明系统启动时间、原生客户端登录状态或上游是否可达。检查 Linux 用户服务是否启用或停止，请在目标机执行 `agentdrome service status`。
- `history_status=ok` 表示可以读取记录，尚未记录过升级时列表为空。`unavailable` 表示本机记录无法安全读取，列表也为空。宿主本身仍可以正常响应。

## 按批次核对结果

从首台试点设备开始，在中心核对 `live`、宿主版本、能力差异以及对应批次的最新结果。每台设备的 `rollouts` 按写入顺序从新到旧显示最多 16 条，使用 `id` 区分同批次的不同操作。批次名会展示给已配对的中心，请使用 `pilot-01` 这类公开标识，避免账号、路径或口令。

- `action` 区分 `switch` 和 `rollback`。`from_version`、`to_version` 未知时为 `null`。`release_sha256` 标识目标发行包校验清单的摘要。
- `status` 为 `applied` 或 `rolled_back` 时操作已完成。`running` 也可能表示正在等待人工备份或恢复，`finished_at` 此时为 `null`。`failed` 需要回到目标机排查。
- `stage` 标记操作进度，取值为 `stopping`、`stopped`、`restoring`、`starting` 或 `healthy`。历史记录中的 `healthy` 仅代表当次检查。

离线、失败或版本不符时，先暂停后续批次。对已停机等待备份或恢复的节点，使用支持分批更新的程序在目标机执行 `agentdrome rollout status`，避免临时打开待恢复的数据目录。完整操作顺序见[升级与恢复](upgrade-0.2.md)。

## 数据范围

Linux 宿主仅读取本机状态目录下的 `rollouts.json`，要求文件属于当前用户、权限为 `0600`、无符号链接或额外硬链接，最大 256 KiB、最多 64 条。记录必须归属当前节点。格式、字段或权限不符合约定时整份历史暂不可用。宿主只投影记录 ID、节点 ID、批次、动作、版本、摘要、状态、阶段和时间。中心不会通过该投影收到安装路径、执行参数、令牌、原始错误或插件私有数据。
