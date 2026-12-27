# 短期委托演练

本机可用虚构账号演练一次短期授权，观察越权、到期、失联和撤销后的结果。控制台与 CLI 查询同一份状态和记录。程序只生成演练数据，不访问真实账号、供应商网络、模型或客户端登录文件，不产生任何可用凭据。Codex 和 AGY 仍按[账号托管约定](../../docs/adr/0003-custody.md)在目标设备分别登录。

## 启用和使用

发行包包含 `agentdrome-delegation-demo`，默认不安装。以下示例在已核实的 Linux 发行包目录中操作。当前目录应包含 `agentdrome`、`agentdrome-delegation-demo` 和 `SHA256SUMS`。请先在独立的测试数据目录试用。插件与其他进程插件一样使用本机用户权限，`--trust` 会执行候选程序。

```sh
sha256sum --check --quiet SHA256SUMS
export AGENTDROME_HOME="$(mktemp -d)"
AD="$PWD/agentdrome"
"$AD" init --role standalone --name Training
"$AD" plugin install "$PWD/agentdrome-delegation-demo" --trust
"$AD" plugin enable delegation-demo --apply
"$AD" invoke delegation.status --app delegation-demo
```

控制台选择本机，按 Ctrl+K 搜索「演练」或能力 ID。先查询「演练 · 委托状态」，记录当前版本，第一次为 0。选择「演练 · 授权本机」，填写版本、演练范围和时长。预览并确认后，使用新版本执行「演练 · 验证并试用」。最后选择「演练 · 撤销委托」，查看「演练 · 委托记录」。已配对中心无权代替节点执行这些操作。

下表的六个能力都只接受 `delegation-demo` 应用和默认实例。有效期从确认时开始，结束时间不计入授权窗口。演练数据只有一份当前授权和最近 100 条已确认操作记录。禁止自动续期和静默换号。

| 能力 | 参数与结果 |
| --- | --- |
| `delegation.status` | 查询当前版本、限定节点、授权信息、有效性及撤销确认状态。 |
| `delegation.issue` | 指定 `revision`、`scope` 和 5 至 900 秒的 `ttl_seconds`。仅允许 `demo.profile` 虚构资料或 `demo.usage` 合成用量中的一项。受众固定为当前节点。 |
| `delegation.exercise` | 指定 `revision` 和 `scope`。确认后重新检查并写入记录。只有 `allowed` 为真才会返回演练结果。拒绝试用仍会记录原因，委托本身可能仍对另一范围有效。 |
| `delegation.simulate` | 指定 `revision`，用 `event` 模拟 `disconnect` 失联、`reconnect` 重连或 `provider_revoke` 提供方撤销。实际服务、网络与配对均不改变。 |
| `delegation.revoke` | 指定 `revision`。立即在本机停用。若提供方离线，`revocation` 为 `unconfirmed`。重连后需要重新提交撤销，取得 `confirmed` 后方可再次申请。 |
| `delegation.audit` | 按版本倒序查询已确认的演练操作，不包含演练返回的资料或用量。宿主操作记录另行保留。 |

## 用 CLI 验证离线撤销

以下步骤从版本 0 开始。每次确认成功后版本增加 1，包括系统记录了拒绝原因的试用。实际操作前可去掉 `--apply` 单独预览。版本改变后，需要重新查询和核对。服务运行期间也可使用 `confirm` 确认先前预览。

```sh
"$AD" invoke delegation.issue --app delegation-demo --input '{"revision":0,"scope":"demo.profile","ttl_seconds":300}' --apply
"$AD" invoke delegation.exercise --app delegation-demo --input '{"revision":1,"scope":"demo.usage"}' --apply
"$AD" invoke delegation.simulate --app delegation-demo --input '{"revision":2,"event":"disconnect"}' --apply
"$AD" invoke delegation.exercise --app delegation-demo --input '{"revision":3,"scope":"demo.profile"}' --apply
"$AD" invoke delegation.revoke --app delegation-demo --input '{"revision":4}' --apply
"$AD" invoke delegation.simulate --app delegation-demo --input '{"revision":5,"event":"reconnect"}' --apply
"$AD" invoke delegation.revoke --app delegation-demo --input '{"revision":6}' --apply
"$AD" invoke delegation.audit --app delegation-demo
"$AD" plugin disable delegation-demo --apply
```

在有效期内，前两次试用应依次得到 `wrong_scope` 和 `unverified`。重连不会恢复已由本机撤销的授权。停用插件会让能力不可用，保留演练记录。需要撤销时先执行撤销再停用插件。

## 接入清单

`agentdrome-delegation` 的 Rust 库定义了 `Provider` 接口和 `Policy::authorize`。可参考源码树中的 `plugins/delegation/src/lib.rs` 和 `plugins/delegation/tests/contract.rs`。演练程序使用单进程内的合成提供方，授权与记录在同一 SQLite 事务内提交。它不会代替外部系统的授权协议。

接入真实提供方前须逐项落实以下条件。

1. 核对提供方公开的委托流程、可用账号类型、特定设备受众、授权范围、过期与撤销语义。无法独立核实时保留各节点官方登录。每个真实适配器应有独立插件、应用和数据目录，默认停用。
2. 由目标宿主提供受众。明确批准提供方、主体、单一范围、有效期和适配器版本。受众和主体不能由未经验证的调用参数指定。会引起联网的操作必须明确标为主动刷新或写操作，预览和普通页面刷新不得产生外部请求或授权。
3. `issue` 仅在确认后调用。适配器自行执行官方交互和授权校验，保管真实授权资料。跨过接口的 `Grant` 仅含公开元数据，`reference` 必须是无授权能力的关联编号。不要向 CLI、页面、审计或插件依赖返回原始凭据。
4. 每次操作重新核对本机撤销状态与版本，并通过 `inspect` 取得本次核实结果。授权编号、发行方、主体、节点、范围和时间窗口要与获批记录一致。旧观测、超时、到期才返回的结果、撤销和失联均停止操作。设备时钟需可靠。演练版可识别早于上次已确认操作的时钟回退，无法仅靠本机时间证明所有回退。
5. 操作前再次确认所用授权和目标。撤销时先持久化本机禁用，再向提供方提交精确的授权编号。外部结果不明时保持停用，在重新核对前禁止自动重发、更新和替换。外部提供方与本机数据库无法共享事务，需核对意外中断后的状态。
6. 使用提供方的测试环境独立验收变更授权、晚到结果、重复确认、离线撤销、跨节点隔离和启停恢复。通过后再决定是否开放真实能力。

在源码根目录运行 `cargo test --locked -p agentdrome-delegation`。工作区和 Web 构建后，`python3 -B tests/framework/delegation.py -v` 验证临时节点、CLI 和本机 Web API，浏览器回归覆盖通用表单与 CLI 对账。参见[工程验收](../../docs/framework/verification.md)。
