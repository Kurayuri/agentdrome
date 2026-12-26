# Linux 本机的订阅窗口与模型指纹探测

**初始状态没有任何模型请求授权。** 本机设置页显示两个检查器、计划、当日预扣和最近 64 条记录。查看页面、启用插件、安装套件、启动计量或打开桌面提醒都不会授权执行探测。授权只能在目标机器的本机 CLI 上完成，不接受 `--node`。

## 只读检查

以下命令不刷新额度、不执行推理。`probes window` 要求本机账本已有可核实的成功样本。若只需离线判读合成数据或已有指纹报告，参见[两个只读插件的输入与规则](../../plugins/checks/README.md)。

```sh
agentdrome probes status
agentdrome invoke account.verify_default --app codex --input '{"quota":true,"verify_default":true}'
agentdrome quota targets --app codex
agentdrome probes window
```

宿主只接受默认 Codex 的本机原生订阅。检查会比对同一用户私有目录的登录元数据、运行中守护进程的工作区、有效配置及来源层。不刷新令牌。无法证实登录、使用托管目录或代理、配置了其他提供方、发现身份变化时先暂停。在目标设备上通过官方客户端重新登录或修复路由，再核实身份。该检查无法证明上游仍接受授权，也无法阻止其他程序在最后核验与实际调用之间切换身份。

若缺少新鲜观测，可启用[单独的额度采集](quickstart.md)，或从目标列表核对 `native:current` 的修订后手动刷新。以下第二行可能联网查询额度。

```sh
agentdrome quota refresh --app codex --target 'native:current@REVISION'
agentdrome quota refresh --app codex --target 'native:current@REVISION' --apply
```

- Kicker 使用最近 300 秒内同节点、同原生订阅池和同绑定修订的成功观测。受控入口限定随包的默认身份、额度目录、原生查询、账本及检查器。上次成功后有失败样本时不会用旧值代替。仅首次出现或重置时间推进超过 60 秒且已用量恰好为零的窗口可触发请求。同次多个候选合并成一次，容差内保留原时间。失败、撤销、重启和重新授权都保留已用窗口。
- lmfpd 在间隔到期时运行一次本机指纹检测，不自动查询额度。结果只说明该次检测与所请求模型的匹配情况，可能为匹配、不匹配、证据不足或执行结果未知。指纹不能单独证明服务端的模型身份。

## 核对并授权

请自行安装并核对可信的 Codex 和按需使用的 lmfpd。宿主按自己的 `AGENTDROME_CODEX_BIN`、`AGENTDROME_LMFPD_BIN` 或 PATH 解析程序，按 `AGENTDROME_CODEX_HOME`、`CODEX_HOME`、`$HOME/.codex` 的顺序选择默认目录。使用常驻服务时应检查服务进程的环境。宿主不安装软件也不执行任意命令行。

先选一个任务，将 `MODEL_ID` 换成已确认有权使用的模型。以下仅预览。

```sh
agentdrome --json probes arm kicker --model MODEL_ID --every 3600 \
  --max-runs 2 --cost-microusd 10000 --daily-microusd 20000
```

核对本机节点、程序路径和摘要、工作区所对应的额度池、上一个计划、频率与预算。以下命令会授予持续授权，服务启动或下次检查时就可能发起计费请求。必须使用相同参数并把 `PLAN_SHA256` 替换成刚才的 `result.plan_sha256`。任一输入变化后应重新预览。

```sh
agentdrome probes arm kicker --model MODEL_ID --every 3600 \
  --max-runs 2 --cost-microusd 10000 --daily-microusd 20000 \
  --expect PLAN_SHA256 --allow-model-requests --apply
```

指纹检测需要单独将两条命令的 `kicker` 换成 `lmfpd` 并核对新摘要。单次成本单位是百万分之一美元。例中两项金额分别为 0.01 和 0.02 美元。**本机只按操作者填写的每次上限做预扣**，每项计划按 UTC 日独立限制次数与预扣总额。外部程序或服务方的实际调用数、用量和费用可能不同。需要硬性账单限额时还应在提供方设置。无法确定成本时请保持关闭。

间隔为 60 到 86400 秒，每日最多 1 到 1440 次。常驻宿主每 15 秒检查到期任务，错过的时点不补发。同一宿主两类探测合计至多一个在途任务。程序文件或默认目录变化时需要重新核对。停用检查器会阻止新运行，原授权仍需显式撤销。只有在 `serve` 运行期间会自动调度，退出浏览器不影响已授权的任务。

## 手动核对、撤销与异常恢复

```sh
agentdrome probes run kicker
agentdrome probes status
agentdrome probes disarm kicker --apply
agentdrome probes disarm lmfpd --apply
```

`probes run` 默认只预览。显式加 `--apply` 可立即使用已授权的预算，仍经过全部身份、窗口、频率和额度检查。请查看 `result.status` 与 `reason`。`skipped` 没有启动模型，`unknown` 表示无法证明结果，不能据此自动重试。`disarm` 禁止新请求，已启动的任务继续结算。重新授权不能消除当日用量。

- 本机先在同一个事务里预扣次数、金额并写入窗口和审计，再启动固定参数的子进程。Kicker 运行短提示的临时只读 Codex CLI，lmfpd 指定该 CLI、单样本和零次重试。等待上限为 90 秒。宿主不保存标准输出、错误文本或检测报告，指纹报告只从本次私有临时文件读取，限 1 MiB。外部程序仍可能按其自身规则保留记录。
- 关闭调用方 CLI 后由常驻宿主继续记录结果。异常中断不退款，不重发。重启时发现未完成记录会把结果标记为未知并停用两个计划。先检查外部程序是否仍在运行，再决定是否重新授权。系统时钟回退会阻止新请求。
- 本机历史、审计和计量相互独立。恢复旧备份会停用授权。恢复点以后的预扣与窗口可能不在备份中，重新授权前要对照上游记录。多个节点之间不共享额度预扣，同一订阅应只在一台机器上启用自动请求。

离线回归在 `tests/framework/checks.py`、`probe_identity.py` 和 `probes.py`。这些测试用临时目录、合成登录、回环通信与脚本替身，完全不依赖真实账号或模型服务。
