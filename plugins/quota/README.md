# 指定目标的配额查询

`agentdrome-quota` 负责选择目标、检查修订和核对返回值。`agentdrome-balance` 是另一个可单独替换的可执行文件。原生查询由对应应用的适配器提供。三者都不保存账号目录、历史样本或密钥副本。

## 对外能力

- `quota.targets` 是只读操作。它在选定节点和应用上读取账号、供应商与原生客户端的本地状态，不发起余额、订阅窗口或模型请求。目录中的 `available` 表示允许尝试查询，不能证明远端授权仍然有效。
- `quota.query` 接收目录返回的 `id` 和 `revision`，仅刷新单个目标。应用和节点由宿主指定。预览会显示绑定和是否需要访问网络，执行前再次检查当前修订。执行中发生换绑时丢弃返回值，并对原目标报告 `binding_changed`。所有失败的 `metrics` 均为空。
- 需要留存历史时，调用 `telemetry.quota_refresh` 并传入 `targets` 数组，每项只含 `id` 和 `revision`。`telemetry.quota_status` 可查询最近状态和上次成功的时间与数值。
- 同一节点和应用内，多个目标共用已核实的额度池时，汇总选取一份最近成功的读数。观测时间精确到秒，同秒按观测 ID 降序。内置 v2 观测 ID 中的纳秒时间和观测秒取自同一次读钟，迟到补传仍按采样顺序排列。旧版或替代插件的普通 ID 只能保证稳定排序，无法证明同秒内的实际先后。
- 原有 `quota.collect` 保留当前原生登录的语义。指定目标查询失败时，不会自动调用它。

目标引用只在同一个节点和应用中有效。`native:current` 表示当前原生登录，`provider:<UUID>` 表示指定供应商及其绑定，`account:<UUID>` 对应没有供应商的账号。未绑定供应商的 API 账号无法确定查询端点。

本机托管的原生账号和对应供应商在支持的目录中还可返回 `account_revision`，与 `account.list` 的公开账号修订号相同。本机控制台将它与 `account_ref` 一起交给只读的 `account.verify`。该数字不作为配额查询参数，也不进入历史 `target_v2`。未提供账号修订的旧目录仍可展示对应的官方登录指引，不能把受管账号改作默认登录核实。

`pool_ref` 仅根据可核实的证据生成。相同本机账号、查询方式和规范化余额端点可以共享一个余额池。Codex 原生订阅使用按节点区分的客户端工作区标识摘要。没有可核实标识时该字段缺省，不能根据显示名称或余额数值合并。

### 周期采集当前登录

配置周期额度采集或在 `telemetry.sync` 中开启 `quota` 后，每次只查当前登录。Codex 默认实例在同一 daemon 连接上核对查询前后的账号、套餐和工作区。能确认工作区时，观测携带与手动查询一致的 `native:current` 目标、额度池及修订。同步插件核对目标所属的节点、应用和修订，再按 v2 回执要求入账和补传。这个过程不遍历受管账号或第三方余额。

若已确定原工作区，但读数无效、连接中断或中途换号，原目标只记录失败状态和空指标。任务仍报告失败，先前成功值只在相同修订下作为历史显示。若一开始就无法确认工作区，成功的读数只进入 `telemetry.quota` 的无目标历史，失败不生成目标样本。AGY 也保留无目标的周期观测。未带目标的样本不能证明当前登录的额度。

## 查询适配器

`quota.native` 和 `quota.balance` 均为私有刷新能力。两个适配器分别绑定，各自接收所需的最小参数。输出对象含 `status` 和 `metrics`。成功时状态为 `ok`，每个指标必须有唯一的 `key`、显示用的 `label` 和实际测量值。百分比表示已使用比例。失败可报告 `auth_expired`、`rate_limited`、`timeout`、`unsupported` 或 `unavailable` 等状态。分派器会重新建立观测的身份和时间，并校验绑定与指标。

- 原生适配器接收 `scope`。仅 `current` 可使用当前登录。指定 `managed` 时还需核实 `account_id` 及 `pool_ref`。Codex 要求独立目录中的守护进程和该目录的本地账号标识一致，查询前后再次比对。无法证明隔离时返回 `unverified`。AGY 可能共享系统钥匙串，因此当前实现只允许查当前登录。
- 余额适配器接收 `provider_id`、`provider_revision`、`account_id`、`account_revision` 和 `balance_method`。如确需密钥，替换插件必须独立申请并获准调用私有的 `provider.balance`。该能力重新检查两项修订和密钥托管位置。中心托管密钥只能在中心机器查询，分配给节点的推理授权不包含余额授权。

## 启用余额查询

保存使用 API 账号的供应商时，显式填写 `base_url` 和 `balance_method`。默认关闭，目录导入不会自动启用。启用前应确认所选供应商支持对应接口和 Bearer 认证。

| `balance_method` | 请求路径 | 提取字段 |
| --- | --- | --- |
| `none` 或未指定 | 不发送请求 | 无 |
| `credit_grants` | `GET /dashboard/billing/credit_grants` | `total_available`，可选 `total_granted`、`total_used` 和 `currency`，默认 USD |
| `deepseek` | `GET /user/balance` | `balance_infos` 中各项的 `currency` 与 `total_balance` |

内置实现保留供应商地址的主机、端口和租户前缀，去掉末尾的 `/v1` 后追加表中路径。仅允许 HTTPS 和回环 HTTP，不跟随重定向。不会执行脚本、发起推理请求、转发原始错误正文或泄露登录文件。

源码中的 `tests/framework/quota_targets.py` 使用临时目录、模拟 CLI、本地 Unix 套接字和回环 HTTP 服务，不依赖真实账号或真实供应商。
