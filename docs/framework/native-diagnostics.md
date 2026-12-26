# Linux 原生实例诊断

在目标机器的 Web 控制台打开「Agent 实例」，在默认实例上点「检查共享配置」或「检查 Hub 与文件槽位」。也可在目标终端运行下列命令。

```sh
agentdrome invoke runtime.diagnostics --app codex
agentdrome invoke runtime.diagnostics --app agy
```

这项只读能力仅对本机开放，不随配对节点发布。它不接受账号、任意路径或命令参数。选择桌面实例会得到 `diagnostics_default_only`。服务运行时，检查使用服务配置的默认目录与程序。检查期间不会主动登录、刷新令牌、读取配额、发起推理或重启服务。

| 状态 | 含义 |
| --- | --- |
| `ok` | 已完成支持的检查，没有发现已知差异 |
| `drift` | 发现可核实的配置或版本差异 |
| `unknown` | 证据不足，查看 `warnings` 及缺失项 |
| `unavailable` | 当前实例没有可检查的程序或不支持该操作 |

## 复核默认 Codex 登录

在目标机执行以下只读检查。它只接受 Codex 默认实例，已配对的中心无法代查。不要指定受管账号或桌面实例。

```sh
agentdrome invoke account.verify_default --app codex --input '{"quota":true,"verify_default":true}'
```

只有 `status=authenticated`、`quota.status=ready` 和 `quota.verified_default=true` 同时出现时，本次检查才确认了默认 ChatGPT 工作区。`quota.pool_ref` 是包含节点身份的本地配额池摘要，可与同节点的当前原生配额目标比对。它不能用于登录或代发请求。普通 `account.status` 和 `account.verify` 保留原有行为，均不提供此标记。

1. 宿主按 `AGENTDROME_CODEX_HOME`、`CODEX_HOME`、`$HOME/.codex` 的顺序确定目录。目录须归当前用户所有，使用绝对路径，不能经符号链接跳转或允许同组及其他用户写入。`auth.json` 须为该用户的单链接私有文件，权限为 `0600` 或 `0400`。若有 `config.toml`，它同样须为该用户的单链接文件，不能允许同组及其他用户写入。两个文件各限 512 KiB。
2. 插件用 `codex app-server daemon version` 查找已运行的守护进程，只连接该目录内且对端属于当前用户的 Unix socket。它调用两次 `account/read`，均指定 `refreshToken=false`，并在两次读取之间重复核对 `config/read`。登录文件的工作区 ID 必须与服务报告一致，且本地配置、有效路由和启用的配置层都要符合原生登录要求。
3. 证据不足时不会返回可用标记或配额池摘要。文件缺失、API Key 或外部令牌登录、自定义供应商定义、显式覆盖服务地址、选用其他配置档案、旧服务缺少所需字段，以及核对期间发现账号或配置变化，都会使检查失败。请先在同一台机器核对官方登录和默认目录，再重新检查。

输入中的 `quota` 仅表示需要可比较的身份摘要。检查不刷新登录、不查询额度、不启动守护进程、不发送模型请求，响应中不包含令牌、明文身份、文件路径或原始 RPC 错误。它信任这台机器上选定的 Codex 可执行程序及同用户进程，无法证明上游授权尚未过期，也无法锁定其他客户端的后续操作。需要使用该身份的任务应在执行前再次核查并比对原先获准的配额池。

## Codex 共享开关

插件用默认用户环境执行 `codex features list`，并用 `codex app-server daemon version` 发现已运行的 daemon。只有本机 Unix socket 通过同一用户的对端检查后，才会初始化连接并分页调用 `experimentalFeature/list`。此检查不会调用开关设置接口。项目工作目录和单次 CLI 覆盖参数可能产生不同的配置。

检查范围是 `api_key_model_discovery`、`auth_elicitation`、`code_mode_host` 和 `mcp_oauth_refresh_coordination`。每项分别报告配置值、运行值和比较结果。布尔值 `false` 表示关闭，`null` 表示没有可用证据。分页异常或服务拒绝查询时，丢弃不完整的运行快照。输出不含原始命令输出、socket 路径或服务返回的错误正文。

### 对齐单项运行值

在本机选择「检查共享配置」，对不同的开关点「预览对齐」。也可以在运行服务的目标机器上预览单项变更。

```sh
agentdrome invoke runtime.align --app codex --input '{"name":"code_mode_host"}'
```

核对目标名称、运行版本、进程、当前值和目标值后，用 `agentdrome confirm <操作编号>` 确认这次预览。直接运行带 `--apply` 的命令会重新预览并立即确认。开关值由默认用户环境中 `codex features list` 的实际结果决定，不接受任意布尔值、账号、目录或套接字。修改只作用于已运行的 **整个 daemon 进程**，共享它的其他客户端也会受影响。不会修改配置文件、重启进程或关闭已有会话。项目目录、单次启动参数和其他客户端仍可能改变之后看到的结果。

`config_revision` 和 `runtime_revision` 分别是四个共享开关有效值的摘要，缺失和关闭分别编码。摘要不包含完整配置文件或其他设置。Web 自动提交刚才检查的两个摘要，CLI 也可在输入中附上这两个字段。预览和确认均会读取当前配置与运行值，核对 daemon 版本、PID、启动时刻和两份摘要。目标值缺失、已一致、过期或不支持时停止。写入前通过 `thread/loaded/list` 检查是否有已加载会话，包括空闲但仍加载的会话。有会话或无法核实空闲时拒绝写入，不读取会话内容。

适配器依据本机 Codex 0.177.4 通过 `codex app-server generate-json-schema --experimental` 导出的 v2 协议。它只会向 `experimentalFeature/enablement/set` 提交包含一个键的 `enablement`。协议没有跨客户端的原子条件写入，最后一次检查和写入之间仍可能有其他客户端操作。写后在同一连接重新查询 `experimentalFeature/list`，复核配置、进程和其他已识别开关。只有单项回执与回读都符合预期才报告 `verified=true`。若连接中断或回读不一致，结果标记为失败，开关可能已经改变。先重新检查，不会自动重试或回写旧值。

## AGY SSH Hub 和槽位

插件从已有的发现记录、同一用户的进程和安装目录核对 SSH Hub。显示运行程序所在目录的版本、发现记录上报的版本、下次启动将选择的版本和可确认的启动时间。进程与发现记录不一致时，运行版本保持未知。此检查不连接 Hub，也不执行 AGY CLI。

`storage.files` 分列 legacy 和 unified 的文件存在状态、修改时间，以及是否在 Hub 启动后发生变化。检查只读文件元数据，不打开登录文件。符号链接、非普通文件及其他所有者的文件返回未知。修改时间与启动时间过于接近时，无法确认先后关系。

`file_slot` 反映文件模式的选择标记。诊断同时显示钥匙串不可用标记及本地配置的 `userSettings.enableAdc`。这些标记不能确认进程实际采用的存储后端。两个钥匙串槽位均显示 `uninspected`，不读取或解锁钥匙串。身份始终为 `unknown`。若提示记录修改晚于进程启动，请在目标机器的官方客户端核实登录，避免中断现有任务。

## AGY SSH Hub 安装、核验和回退

仅支持本机 Linux x86_64、aarch64 上的默认 SSH Hub。以下操作与桌面客户端、AGY CLI 版本和登录无关。Web 入口在「Agent 实例」的 AGY 默认实例卡片中。CLI 用法如下，每次先核对预览。检查稳定版、安装和回退需要单独追加 `--apply` 才会执行。

| 命令 | 执行结果 |
| --- | --- |
| `agentdrome invoke hub.verify --app agy` | 离线报告本机选择、校验结果、上一个版本与可回退性 |
| `agentdrome invoke hub.check --app agy` | 确认后读取官方稳定版列表与文件元数据，缓存候选，不下载程序 |
| `agentdrome invoke hub.install --app agy` | 预览缓存的候选。确认后复核发布信息，下载并验证文件，更新下次启动选择 |
| `agentdrome invoke hub.rollback --app agy` | 离线核验并切回上一个版本。首次全新安装没有上一版本 |

安装和回退都不会自动启动或停止进程。对照 `runtime.diagnostics` 的运行版和下次选择，确认可以中断任务后，再单独预览 `agentdrome invoke runtime.restart --app agy`。若 Hub 已停止，使用 `runtime.start`。安装选择或进程发生变化后需要重新预览。

### 来源和校验范围

检查只访问内置的 HTTPS 发布列表与 Google Cloud Storage 的 `antigravity-public` 存储桶，不跟随重定向，拒绝任意网址、路径和自定义版本。选择最高无预发布标签的稳定版本。安装时用原构建编号和存储对象版本检查候选是否变化。文件上限为 1 GiB，单文件下载限时 50 秒。插件检查长度、CRC32C、ELF 架构和加载段，发布时复核 SHA-256，后续受管启动也会重新计算摘要。

**发行包没有厂商签名。** 这些校验用于检查传输完整性以及本机文件是否发生变化。SHA-256 来自首次下载或接管时的本机计算，无法独立证明发行者身份。

| `integrity` | 处理方式 |
| --- | --- |
| `missing` | 未找到兼容的已安装程序，可先检查稳定版 |
| `untracked` | 沿用原生程序，暂时没有受管校验记录 |
| `verified` | 文件与本机留存的程序记录相符 |
| `changed` | 已选程序缺失或与记录不符。受管启动和覆盖安装会中止，若上一个版本校验通过仍可回退 |

首次接管时，原生程序和 Hub 安装目录必须归当前用户所有，不能允许同组或其他用户写入，也不能通过符号链接跳转。插件保留原生安装和之前的下载，使用独立的 `bin/agentdrome-…` 目录保存每个发行包，并在插件数据目录保存候选与下次启动选择。下载失败、候选变化或安装锁冲突时保留原选择。受管切换不会更改官方客户端的启动规则。即使原生目录出现更新的程序，Agentdrome 也继续按已保存的选择启动。
