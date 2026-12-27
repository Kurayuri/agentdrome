# Agentdrome 0.2 · Linux 快速开始

Agentdrome 把 Codex 和 Antigravity 的进程、账号、供应商、用量与配额放在同一个控制台。可只使用本机 CLI，也可由中心管理多台个人设备。原生客户端仍需自行安装并登录。本文以 Linux x86_64 为例。Windows x64 和 Apple Silicon 用户请从[原生节点包](native-builds.md)和[平台差异](platforms.md)开始。旧版用户先阅读[升级与恢复](upgrade-0.2.md)，尤其是中心与节点混用不同版本时的投递限制。

若只需查看 Claude Code、Gemini CLI、OpenCode、Pi 或 Grok Build 的会话用量，请先核对[各应用采集器和数据去向](../../plugins/usage/README.md)。发行包附带按应用独立启停的程序，也提供五种来源共用的组合版，默认均不安装。启用后定时同步和获授权的配对中心均可触发扫描。这些来源仅提供用量，Grok Build 按每轮每模型计数。

## 1. 准备可执行程序

使用发行包时，将压缩包及同名 `.sha256` 文件放在自己的私有目录，核对后解压。保留里面的可执行文件和 web 目录。

```bash
bundle=agentdrome-0.2.1-x86_64-unknown-linux-gnu
sha256sum --check "$bundle.tar.gz.sha256" && tar xzf "$bundle.tar.gz"
cd "$bundle"
sha256sum --check --quiet SHA256SUMS
AD="$PWD/agentdrome"
```

从源码构建时，请在仓库根目录使用 Rust 1.90+、C/C++ 构建工具、CMake、Python 3.10+、Node.js 22.12+ 或 24 及 npm。

```bash
./scripts/framework build
AD="$PWD/target/debug/agentdrome"
```

以下示例中的 AD 仅为当前终端设置。在另一个终端也设置同一可执行路径和相同的数据目录。请先用测试目录熟悉流程。

## 2. 只在本机使用

```bash
export AGENTDROME_HOME="$HOME/.local/state/agentdrome-lab"
"$AD" init --role standalone --name Studio
"$AD" plugin list
"$AD" status
"$AD" serve --port 7840
```

另开一个终端，进入同一目录。根据上面的构建方式再次设置 `AD`，然后运行以下命令。

```bash
export AGENTDROME_HOME="$HOME/.local/state/agentdrome-lab"
"$AD" ui
```

在本机浏览器打开输出的私有链接。链接含本次服务的访问令牌，请勿转发、保存到共享终端日志或粘贴到问题报告。默认只监听 127.0.0.1。停止服务后仍可执行单机命令。重启会使临时令牌失效。个人浏览器可在「本机设置」预览并确认记住设备，选择 1 至 90 天。该浏览器可行使当前控制台权限，只在可信设备启用。用 `"$AD" session list` 检查设备，`"$AD" session revoke 设备ID --apply` 撤销指定授权。

运行 `"$AD" platform --json` 可以在创建目录前[核对路径](platforms.md)。Linux 优先采用显式 `--home`，其次是 `AGENTDROME_HOME`。两者都未指定时，若 `XDG_STATE_HOME` 是绝对路径则使用 `$XDG_STATE_HOME/agentdrome`，否则使用 `~/.local/state/agentdrome`。

运行 `"$AD" status` 查看节点状态。目录须由当前用户持有且权限为 0700。隔离 Agentdrome 数据目录并不会隔离已经存在的原生客户端。

本机账号登录与供应商激活指引中的 `agentdrome launch` 命令会带上本机的 `--home`。远程管理时，请在目标设备的终端设置对应的 `AGENTDROME_HOME` 后执行提示的命令。如果可执行文件未加入 PATH，请把命令开头的 `agentdrome` 换成 `"$AD"`。

服务运行时，`launch` 从服务环境选择客户端程序和默认配置目录。在启动服务前设置 `AGENTDROME_CODEX_BIN`、`AGENTDROME_CODEX_HOME`、`AGENTDROME_AGY_BIN`、`AGENTDROME_AGY_HOME` 等覆盖项，路径使用绝对路径。更换后请重启服务。没有常驻服务时按当前终端的环境选择。

在交互终端中，`status`、`nodes`、`plugin list`、`pair list`、`capabilities` 和 `audit` 会显示简表。使用管道或重定向可取得完整 JSON。脚本建议显式指定 `--json`，每次以一行输出。写操作的预览始终保留结构化数据。

## 3. 第一次使用

- 打开「Agent 实例」查看 Codex daemon、Antigravity SSH Hub 和各自的桌面进程。状态读取不会提交模型请求。停止、重启会中断任务，请核对节点、实例、PID 和预览。
- 在「账号与供应商」新增本机原生账号或 API Key 账号。原生账号按本机登录指引操作，账号名称不能证明已经登录。保存供应商后单独确认激活范围。
- 登录失效时，在对应节点按「用量与配额」中的指引重新登录。在本机默认 Codex 上可单独「核实默认工作区」。核实只检查当时的登录文件、守护进程与路由是否一致，不查询上游有效期。
- 在「本机设置」查看 [Kicker 和 lmfpd](probes.md)。插件可以独立启停。模型请求默认关闭，需在本机 CLI 核对身份、频率及预扣额后单独授权。
- Codex Responses 通过运行中的 app-server 修改用户层默认模型和路由，对新线程生效。现有会话保留原路由。切换前请备份原配置。受管原生账号和 AGY 供应商通过 `agentdrome launch codex` 或 `agentdrome launch agy` 启动。AGY 的系统钥匙串仍可能共享。
- [本机模型代理](local-proxy.md)默认关闭。需要时先确认本机 API 供应商，再用 `agentdrome launch codex --proxy` 或 `agentdrome launch agy --proxy` 启动。普通启动继续使用原配置。
- 在「用量与配额」先同步用量，确认数据后再按需查询配额。刷新配额可能访问官方服务。会话与网关两类数据单独统计，切勿直接相加。未配置费率的金额保持未知。
- 用 Ctrl+K 搜索操作、插件或能力 ID。导入、激活和插件绑定均先显示预览。导入账号目录不会迁移账号凭据、自动登录或启用新路由。
- 在本机「分析看板」选择[离线路由比较](../../plugins/routing/SIMULATION.md)，用合成请求查看固定、有序和自适应策略的费用、切换与选择依据。缺价请求单列，不计入已知小计。比较不会修改正在使用的策略。
- 要恢复默认 CLI，搜索「清除受管 CLI 选择」或预览 `agentdrome invoke provider.deactivate --app agy`。此操作仅删除受管选择，保留账号、会话和供应商。Codex app-server 既有的模型路由不会因此回滚。

等价的 CLI 命令示例仅预览启动和采集。最后一条只读取现有账本。

```bash
"$AD" invoke runtime.start --app codex --instance default
"$AD" invoke account.status --app agy
"$AD" invoke telemetry.sync --app codex --input '{"quota":false}'
"$AD" invoke telemetry.summary
```

明确要执行时在原命令末尾加 `--apply`。服务运行时也可以用同一 CLI 的 `confirm 操作ID` 确认尚未过期的预览。独立 CLI 退出后预览随之释放。遇到结果未知时先看 `agentdrome audit` 和实际状态再决定下一步。

### 第一次查看本地用量

“刷新”只读取当前账本。首次打开“用量与配额”，分别选择“同步 Codex”和“同步 Antigravity”。保留“采集用量”，不勾选“采集配额”，预览并确认。单机模式下只在本地入账，无需启动旧工具、配置供应商或请求模型。配对的节点会将计量批次发给中心，确认前请核对目标。

也可以直接执行以下命令。服务运行时，CLI 与控制台要使用同一个数据目录。升级旧版时先停止旧服务，再用新目录中的程序启动，保留原 `--home`。旧服务仍运行时，新版 CLI 会把操作交给旧服务。

```bash
"$AD" invoke telemetry.sync --app codex --input '{"quota":false}' --apply
"$AD" invoke telemetry.sync --app agy --input '{"quota":false}' --apply
"$AD" invoke telemetry.summary
```

新建索引时优先处理最近的记录。同步后若还有待入账的记录，再次同步会从上次确认的位置继续。“等待上报”指尚未送到中心的批次。若已完成采集但近 7 天没有记录，可选“查看全部时间”。仍为空时，请检查运行服务的用户和[会话日志目录](../../plugins/telemetry/README.md#单机采集)。费率只影响费用估算。

### 定时采集与恢复

默认只在明确请求时采集。常驻服务运行时，在「本机设置」选择「配置本机索引」，也可在同一数据目录预览并启用每分钟一次的会话扫描。

```sh
"$AD" collection status
"$AD" collection set --usage true --quota false --seconds 60
"$AD" collection set --usage true --quota false --seconds 60 --apply
"$AD" collection jobs
"$AD" collection pause --apply
"$AD" collection resume --apply
```

`status` 显示保存值、生效值和采集进度。`jobs` 列出最近执行、失败次数与重试时间。可保存的周期是 10 至 86400 秒。用量和配额分别计时，配额开关会调用已绑定的 `quota.collect`，默认查询当前原生登录。指定账号或余额的批量刷新须单独选择。首次启用或新增来源可能立即执行。暂停时已开始的调用可结束，尚未获得执行权的任务会取消。重启和恢复保留退避，已有补传继续。只打开页面或刷新列表不会触发新扫描。

部署中如已指定 `AGENTDROME_SYNC_SECONDS`，正整数会启用用量并覆盖保存的周期，最短 10 秒。只有同时指定 `AGENTDROME_SYNC_QUOTA=1` 才会查询配额。无效或零周期会禁用两者。单独设置 `AGENTDROME_SYNC_QUOTA` 可覆盖已启用策略的配额开关。暂停优先于环境变量。请在常驻服务的环境里设置这些值。

「本机设置」还可为当前浏览器开启低额度、授权到期、采集失败和节点离线提示。默认关闭，需浏览器允许，控制台页面关闭后不会在后台推送。读取的是已有状态。

Linux 用户可选用[桌面摘要](desktop.md)。在发行包根目录运行 `./apps/desktop/agentdrome-desktop --once` 核对今天的本机用量和任务状态。有 GTK 3 和托盘宿主时可使用 `--tray` 打开轻量窗口，通知需另行开启。退出窗口不会停止后台采集。

若需检索本机 Codex 会话，请先阅读[会话阅读器](../../plugins/reader/README.md)的范围说明。控制台会话还需要单独的访问码。在运行控制台的节点使用 `"$AD" reader allow --minutes 15 --apply` 签发，使用结束后执行 `"$AD" reader revoke --apply`。导出的 JSON 含明文对话，请单独保护。

需要保留分支关系和原始日志时，先关闭写入客户端，再按[本机离线会话迁移](../../plugins/session-migration/README.md)备份、核实和恢复。新目录中的原生客户端需要独立登录。只有在本机交互终端预演并确认 `session-resume` 才会启动选定会话。归档可能含敏感的工具输出，应按原始日志保管。

### 额度与分析

```sh
"$AD" quota targets --app codex
"$AD" quota status --app codex
"$AD" invoke telemetry.history --input '{"channel":"sessions","limit":10}'
"$AD" invoke telemetry.summary --input '{"channel":"gateway"}'
```

在「用量与配额」选择目录中显示的账号和供应商，预览后确认刷新。CLI 用 `quota refresh --app codex --target ID@REVISION`，多个目标重复 `--target`，加 `--apply` 才查询和保存。`--node` 选择执行节点，`quota status --source` 只筛选账本来源。登录失效或目标已换绑时，重新查看目录，避免把失败当作额度为零。详见[定向配额](../../plugins/quota/README.md)。

「分析看板」复用账本查询。先统一节点、时区、时间范围和通道，再比较汇总。会话与网关可能记录同一请求，不能相加。展开明细查看归属依据、计价模型、版本和未知原因。参见[计价与补价](../../plugins/pricing/README.md)。

### 在本机应用配置

在「项目配置」选择目标应用。先查看本机的三个目录，空目录不会自动导入客户端已有配置。

```sh
"$AD" invoke mcp.list --app codex
"$AD" invoke resources.list --app codex
"$AD" invoke projects.list --app codex
```

1. 登记[MCP 服务](../../plugins/mcp/README.md)或保存[技能与提示词](../../plugins/resources/README.md)。共享目录变更后，在每个应用中分别核对差异并启用。客户端可能执行程序、连接远程服务或把启用的指令发给模型。只使用可信配置。
2. 在[工作区组合](../../plugins/projects/README.md)选用全局条目和项目覆盖项。保存组合只记录选择。逐项核对后再应用，供应商、登录和受管实例单独确认。默认客户端配置和用户级指令会影响同机其他项目。
3. 跨机时只带走勾选的公开引用。目标机先补齐本机模板、服务及授权，再导入引用、选择对应项并预演。核对不通过时不会部分写入。操作结果未知时，先查看本机配置与回执，避免重复执行。

### Linux 用户服务

手动启动和用户服务应使用同一份数据目录，避免同时运行。保留发行目录及其相邻的插件和网页。先停止手动启动的 `serve`，再执行下列操作。中心要在 `install` 时补充原有的 `--peer-listen` 地址，使用自定义端口和网页目录时同样保留 `--port`、`--web-dir`。

```sh
"$AD" service install
"$AD" service install --apply
"$AD" service start --apply
"$AD" service status
"$AD" service enable --apply
```

生成的单元只保存启动路径、数据目录和监听等选项，不复制终端环境。若使用外置密钥文件、自定义客户端路径或代理，请确保用户服务环境也包含相应设置。`enable` 管理用户单元的自动启动。需要在登录前运行时，先检查系统的用户管理策略。`--linger` 影响此用户的全部服务，需另行明确选择。停用时用 `service stop --apply` 和 `service uninstall --apply`，保留节点数据与独立的用户级设置。原生客户端的检查与更新见[Linux 原生诊断](native-diagnostics.md)。

## 4. 个人多机

可先在「节点管理」展开配对向导，下载每台设备的离线操作步骤。配对由本机 CLI 完成，控制台没有建立信任的接口。以下演示使用两个新的私有数据目录。在服务停止时初始化身份和配对。以下命令在相应设备上运行，假设可执行程序已经在 PATH。通过你信任的渠道交换两个公共身份文件，另外核对导出打印的证书指纹。将两次 `pair export` 返回的 `fingerprint` 分别赋给对端终端里的 `STUDIO_FINGERPRINT` 和 `LAPTOP_FINGERPRINT`。将节点的 `id` 赋给中心终端里的 `LAPTOP_ID`。切换终端时要设置对应的 `AGENTDROME_HOME`。每次 `pair review` 后核对双方 ID、证书指纹、连接方向与配对数量。把本机返回的 `plan_sha256` 分别设为所在终端的 `ACCEPT_PLAN` 和 `DIAL_PLAN`。不要复制私有状态目录。

```bash
# 中心
export AGENTDROME_HOME="$HOME/.local/state/agentdrome-studio"
agentdrome init --role hub --name Studio
agentdrome pair export studio.public.json

# 节点
export AGENTDROME_HOME="$HOME/.local/state/agentdrome-laptop"
agentdrome init --role node --name Laptop
agentdrome pair export laptop.public.json

# 中心收到节点的公开文件后
agentdrome pair review laptop.public.json --fingerprint "$LAPTOP_FINGERPRINT"
agentdrome pair add laptop.public.json --fingerprint "$LAPTOP_FINGERPRINT" --expect "$ACCEPT_PLAN"
agentdrome serve --peer-listen 127.0.0.1:7841 --port 7840

# 节点收到中心的公开文件后
agentdrome pair review studio.public.json --fingerprint "$STUDIO_FINGERPRINT" \
  --endpoint wss://127.0.0.1:7841
agentdrome pair add studio.public.json --fingerprint "$STUDIO_FINGERPRINT" \
  --endpoint wss://127.0.0.1:7841 --expect "$DIAL_PLAN"
agentdrome serve --port 7842
```

以上地址适合同机双目录演示。跨设备请把中心的 peer 监听地址改成中心的私网接口 IP，把节点的 wss 地址改成同一个可达 IP 或域名。Web 控制台仍仅在各自的回环地址。由节点主动连接中心，配对成功后可从中心运行以下命令。

```bash
agentdrome nodes
agentdrome fleet
agentdrome --node "$LAPTOP_ID" status
agentdrome --node "$LAPTOP_ID" invoke runtime.restart --app agy
```

`pair review` 不会联网，也不改变配对和证书记录。带 `--expect` 确认时，公开身份、地址或本机信任状态变化都会中止。重做预演后再确认。中心和节点的配对关系、中心保留的节点证书绑定及本机审计在各自的本机事务中写入。单端操作成功不表示另一端已完成。

`fleet` 和「概览」显示真实宿主版本、运行状态、登录观测及公开能力差异。旧端未提供版本时保留未知，离线显示最近的历史观测。差异只比较声明和能力版本，禁用与缺失分列。明细最多列出 48 项，公开声明超过 1024 条时会提示信息不完整。此结果不能替代目标主机的 `plugin doctor`。

在中心建立托管 API Key 账号时选择已配对节点，再创建供应商。节点收到授权目录后可激活路由。真实密钥保留在中心，请求内容会经过中心。保持两端服务运行和节点端口稳定。改端口后重新激活，重连后使用旧转发凭据的客户端可能需要重新启动。断网时可继续使用节点本机账号和本机账本。离线控制命令不会排队，计量批次重连后只发给原中心。

若要撤权，先在中心编辑账号分配。若要取消配对，停服后在两端运行 `agentdrome pair remove 对端ID`。更换节点证书时请使用新的节点身份并重新授权，避免旧授权被继承。

## 5. 保管数据

开发插件可从 [Rust 与 Python 示例](../../examples/minimal/README.md)开始。在本机用 `"$AD" plugin catalog list INDEX` 读取[自建索引](plugins.md#从自建本机索引安装)，此时不会执行候选。安装前请独立核实来源、程序摘要和预演中的授权差异。安装后另行授权、启用和绑定。

状态目录含本机身份、插件数据、独立原生配置、令牌和密钥文件。API Key 在账号库中加密保存，默认解密密钥位于同一私有目录。能读取整份目录的进程可以获得密钥。如果需要单独保管密钥，首次保存前请按[账号托管与转发](custody.md)配置 `AGENTDROME_VAULT_KEY_FILE`。只安装你信任的插件，进程边界不能限制同一系统用户的文件权限。备份请停止服务和写入者，整体保护数据库、相关 WAL 文件与密钥，恢复时避免让两台机器共用同一身份。

更换受管实现请按[整组迁移](managed-transfer.md)操作，保留原生目录。需要[压缩或清理本机账本](ledger-retention.md)时，先做一致备份并核对范围。维护不可撤销。回退旧程序前请阅读[升级与恢复](upgrade-0.2.md)。
