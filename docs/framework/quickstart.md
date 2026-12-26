# Agentdrome 0.1 · Linux 快速开始

Agentdrome 把 Codex 和 Antigravity 的进程、账号、供应商、用量与配额放在同一个控制台。可只使用本机 CLI，也可由中心管理多台个人设备。原生客户端仍需自行安装并登录。此版本优先支持 Linux，首个预构建包面向 x86_64，最高依赖的 glibc 符号版本为 2.34。较旧系统可尝试在目标机从源码构建。

## 1. 准备可执行程序

使用发行包时，将压缩包及同名 `.sha256` 文件放在自己的私有目录，核对后解压。保留里面的可执行文件和 web 目录。

```bash
bundle=agentdrome-0.1.1-x86_64-unknown-linux-gnu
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

在本机浏览器打开输出的私有链接。链接含本次服务的访问令牌，请勿转发、保存到共享终端日志或粘贴到问题报告。默认只监听 127.0.0.1。停止服务后仍可执行单机命令。再次启动服务后请重新获取链接。

如果只想查看状态，直接运行 `agentdrome status` 即可。默认目录为 `$XDG_STATE_HOME/agentdrome`，未设置 XDG 目录时为 `~/.local/state/agentdrome`。显式 `--home` 优先于环境变量。目录须由当前用户持有且权限为 0700。隔离 Agentdrome 数据目录并不会隔离已经存在的原生客户端。

本机账号登录与供应商激活指引中的 `agentdrome launch` 命令会带上本机的 `--home`。远程管理时，请在目标设备的终端设置对应的 `AGENTDROME_HOME` 后执行提示的命令。如果可执行文件未加入 PATH，请把命令开头的 `agentdrome` 换成 `"$AD"`。

服务运行时，`launch` 从服务环境选择客户端程序和默认配置目录。在启动服务前设置 `AGENTDROME_CODEX_BIN`、`AGENTDROME_CODEX_HOME`、`AGENTDROME_AGY_BIN`、`AGENTDROME_AGY_HOME` 等覆盖项，路径使用绝对路径。更换后请重启服务。没有常驻服务时按当前终端的环境选择。

在交互终端中，`status`、`nodes`、`plugin list`、`pair list`、`capabilities` 和 `audit` 会显示简表。使用管道或重定向可取得完整 JSON。脚本建议显式指定 `--json`，每次以一行输出。写操作的预览始终保留结构化数据。

## 3. 第一次使用

- 打开「Agent 实例」查看 Codex daemon、Antigravity SSH Hub 和各自的桌面进程。状态读取不会提交模型请求。停止、重启会中断任务，请核对节点、实例、PID 和预览。
- 在「账号与供应商」新增本机原生账号或 API Key 账号。原生账号按本机登录指引操作，账号名称不能证明已经登录。保存供应商后单独确认激活范围。
- Codex Responses 通过运行中的 app-server 修改用户层默认模型和路由，对新线程生效。现有会话保留原路由。切换前请备份原配置。受管原生账号和 AGY 供应商通过 `agentdrome launch codex` 或 `agentdrome launch agy` 启动。AGY 的系统钥匙串仍可能共享。
- 在「用量与配额」先同步用量，确认数据后再按需查询配额。刷新配额可能访问官方服务。中心的会话与网关两类数据单独统计，切勿直接相加。未配置费率的金额保持未知。
- 用 Ctrl+K 搜索操作、插件或能力 ID。导入、激活和插件绑定均先显示预览。导入账号目录不会迁移账号凭据、自动登录或启用新路由。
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

默认不开启定时采集。要在服务运行时每分钟更新一次用量，可在停止旧服务后执行 `AGENTDROME_SYNC_SECONDS=60 AGENTDROME_SYNC_QUOTA=0 "$AD" serve`。如原来指定了监听端口或其他参数，请保留它们。按需刷新控制台即可看到新数据。

## 4. 个人多机

请使用两个新的私有数据目录。在服务停止时初始化身份和配对。以下命令在相应设备上运行，假设可执行程序已经在 PATH。通过你信任的渠道交换两个公共身份文件，另外核对导出打印的证书指纹。将两次 `pair export` 返回的 `fingerprint` 分别赋给对端终端里的 `STUDIO_FINGERPRINT` 和 `LAPTOP_FINGERPRINT`。将节点的 `id` 赋给中心终端里的 `LAPTOP_ID`。切换终端时要设置对应的 `AGENTDROME_HOME`。不要复制私有状态目录。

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
agentdrome pair add laptop.public.json --fingerprint "$LAPTOP_FINGERPRINT"
agentdrome serve --peer-listen 127.0.0.1:7841 --port 7840

# 节点收到中心的公开文件后
agentdrome pair add studio.public.json --fingerprint "$STUDIO_FINGERPRINT" \
  --endpoint wss://127.0.0.1:7841
agentdrome serve --port 7842
```

以上地址适合同机双目录演示。跨设备请把中心的 peer 监听地址改成中心的私网接口 IP，把节点的 wss 地址改成同一个可达 IP 或域名。Web 控制台仍仅在各自的回环地址。由节点主动连接中心，配对成功后可从中心运行以下命令。

```bash
agentdrome nodes
agentdrome --node "$LAPTOP_ID" status
agentdrome --node "$LAPTOP_ID" invoke runtime.restart --app agy
```

在中心建立托管 API Key 账号时选择已配对节点，再创建供应商。节点收到授权目录后可激活路由。真实密钥保留在中心，请求内容会经过中心。保持两端服务运行和节点端口稳定。改端口后重新激活，重连后使用旧转发凭据的客户端可能需要重新启动。断网时可继续使用节点本机账号和本机账本。离线控制命令不会排队，计量批次重连后只发给原中心。

若要撤权，先在中心编辑账号分配。若要取消配对，停服后在两端运行 `agentdrome pair remove 对端ID`。更换节点证书时请使用新的节点身份并重新授权，避免旧授权被继承。

## 5. 保管数据

状态目录含本机身份、插件数据、独立原生配置、令牌和密钥文件。API Key 在账号库中加密保存，默认解密密钥位于同一私有目录。能读取整份目录的进程可以获得密钥。如果需要单独保管密钥，首次保存前请按[账号托管与转发](custody.md)配置 `AGENTDROME_VAULT_KEY_FILE`。只安装你信任的插件，进程边界不能限制同一系统用户的文件权限。备份请停止服务和写入者，整体保护数据库、相关 WAL 文件与密钥，恢复时避免让两台机器共用同一身份。
