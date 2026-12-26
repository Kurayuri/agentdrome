# 本机代理调用方

只有随包 `gateway` 支持[本机代理](../../docs/framework/local-proxy.md)的 `--caller`。每个调用方只在一个应用内有效，必须获准使用主供应商 ID、当前修订和完整模型 ID。备选供应商仅取调用方与代理配置的授权交集。仅授权备选无法启动。外部协议实现不能签发这类会话。

未指定 `--caller` 的可信本机命令仍可使用原有显式代理，不受具名调用方的预算限制。中心固定转发保持原状。

## 本机管理

在控制台「账号与供应商」内展开「本机代理调用方」，选择应用、新建调用方、勾选本机供应商版本、填写模型与上限。确认前核对应用、版本和允许的范围。控制台不签发代理凭证。也可以在本机使用 CLI 完成相同操作。

先通过 `provider.list` 查看已配置的本机 API 供应商。以下示例中的供应商 ID、版本和模型需要换成目录中的实际值。新建时填 `revision: 0`，调用方 ID 须由 1 至 96 位 ASCII 字母、数字、点、下划线或连字符组成，以字母或数字开头。

```bash
AD=./agentdrome
"$AD" invoke provider.list
"$AD" invoke caller.list --app codex
rule='{"caller":"build","revision":0,"providers":[{"id":"10000000-0000-4000-a000-000000000001","revision":3}],"models":["example-model"],"concurrency":2,"daily_budget":100}'
"$AD" invoke caller.save --app codex --input "$rule"
# 核对预演后执行
"$AD" invoke caller.save --app codex --input "$rule" --apply
```

启用匹配的本机代理后，只有可信本机 CLI 能为子命令申请临时授权。选择可信程序，避免把运行环境写入日志。使用同一 ID 启动的进程共享该应用下的预算和并发。

```bash
# 任选一种启动方式
"$AD" launch codex --proxy --caller build
"$AD" proxy exec codex --caller build -- /absolute/path/to/trusted-client
"$AD" invoke caller.audit --app codex --input '{"caller":"build","limit":25}'
"$AD" invoke caller.list --app codex
```

编辑时用 `caller.list` 返回的当前版本，完整提交新的允许列表和上限。供应商更新后必须重新选择对应版本。允许 1 至 16 个不同的本机 API 供应商，以及 1 至 32 个区分大小写的模型 ID。调用方 ID 在同一应用内保留，撤销后可按最新版本重新授权。每个应用最多 256 个 ID。

```bash
# 假设 build 仍是第 1 版
"$AD" invoke caller.revoke --app codex --input '{"caller":"build","revision":1}'
"$AD" invoke caller.revoke --app codex --input '{"caller":"build","revision":1}' --apply
```

保存和撤销都会更新版本。旧会话从下一次请求起失效。已预留的尝试仍可结束并产生费用，即便原供应商已删除，仍可直接撤销调用方。重新授权后需重新启动命令。

## 预算和记录

- `daily_budget` 范围为 1 至 1,000,000，每天 UTC 00:00 重置。每次尝试在发送前预留 1 次，故障转移另计一次。仅列作备选不扣次数。预算控制尝试次数，费用仍取决于上游价格和实际用量。
- `concurrency` 范围为 1 至 64。请求格式或模型核验失败、并发或预算不足、预留前权限变化等导致的拒绝不扣次数。预留成功后，即使发送失败、上游拒绝、取消、断流或结果未知也不返还。编辑、撤销、重新启用和重启均不清零当天用量。时钟退回较早的 UTC 日时暂停新预留。
- 预留和审计在同一事务中提交。宿主凭本次启动的标识区分重启，跨应用共用该标识。新宿主首次预留时把上次遗留的进行中尝试记为结果未知并释放并发。在此之前，列表可能仍显示上次的占用。
- `caller.audit` 默认显示最近 25 条，每次最多 100 条。只保留时间、尝试 ID、版本、候选引用、模型、策略、决策和结果等结构化字段。每次预留后保留该调用方最近 256 条已结束记录及所有进行中的记录。独立去重表按尝试 ID 长期保留应用、宿主启动标识和终态，随尝试数增长。插件不接收正文、请求头或临时凭证。

## 宿主接口

`caller.check`、`caller.reserve`、`caller.finish` 是宿主私有能力，限定随附实现。普通 CLI、Web、远程节点和其他插件均不能调用。三者均使用目标应用和默认实例。

1. 发放租约时按调用方 ID 核对授权。每次选路前还须核对租约中的版本，只给路由策略提供交集内的候选。
2. 每个候选发送前，以新的尝试 UUID、当前宿主启动 UUID、策略类型、调用方版本、供应商版本与实际模型预留。仅在返回同一尝试 ID 且明确允许时继续。失去确认或重复 ID 都不能重发。
3. 宿主按原应用、启动标识和尝试 ID 提交一次终态。重复提交同一结果幂等，冲突结果不能覆盖原记录。调用方撤销不会阻止已提交尝试结束。

按尝试 ID 对照 `proxy history` 和 `caller.audit`。同一逻辑请求的第二次发送使用新的尝试 ID 和次数。路由记录中确认未提交的 `unsubmitted` 在调用方审计中归为 `failed`。两份记录的收尾和保留范围不同，详情见[排查结果](../../docs/framework/local-proxy.md#限制调用方与排查结果)。

在工作区根目录执行 `cargo test --offline -p agentdrome-callers` 检查并发、崩溃恢复与幂等。构建全部插件后执行 `python3 -B tests/framework/callers.py -v` 和 `python3 -B tests/framework/routing_dispatch.py -v` 核验本机授权、两个模拟上游间的切换和逐次预留。
