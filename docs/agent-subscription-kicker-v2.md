# Auto Kicker v2

v2 从魔改 cc-switch 的本机 quota API 查询多个显式指定的 Codex Provider。
发现新的零用量订阅窗口时，从凭据接口取得托管账号的有效 token，然后在独立的临时
`CODEX_HOME` 中直接运行一次 `codex exec`。不依赖 `cc-switch-cli`。

## 使用

依赖：Bash、Python 3.10+、`flock` 和 Codex CLI。Python 3.11+ 使用标准库
`tomllib`；Python 3.10 需要已有的 `tomli`。检查模式不需要 Codex 可执行文件。
cc-switch 必须运行并提供 codexfix.5 的 quota API 和凭据 API。

```bash
# 先查询并校验；不执行 kick，也不推送通知
./agent-subscription-kicker-v2.sh --providers ID1,ID2 --once --check-only

# 前台轮询；Ctrl-C 停止
./agent-subscription-kicker-v2.sh --providers ID1,ID2 --proxy http://localhost:7890

# 单轮真实处理：可能发送模型请求
./agent-subscription-kicker-v2.sh --providers ID1,ID2 --once

# 使用原服务名安装并启动新实现
./agent-subscription-kicker-v2.sh install --providers ID1,ID2 --proxy http://localhost:7890

journalctl --user -u agent-subscription-kicker.service -f

# 卸载 kicker 服务；保留仓库中的生成产物
./agent-subscription-kicker-v2.sh uninstall
```

安装会在仓库 `artifacts/` 下生成启动脚本和 systemd unit，并将 unit 链接到
用户 systemd 目录。沿用 `agent-subscription-kicker.service`，安装会替换旧
unit 并重启为新实现，旧进程随同名服务重启而停止。两版共用进程锁，不能
同时运行。安装不接受 `--once` 或
`--check-only`，也不会自动安装依赖。

## 参数

| 参数 | 默认值／行为 |
| --- | --- |
| `--providers ID1,ID2` | 必填，使用精确 ID，按指定顺序逐个处理；不自动扩大范围 |
| `--cc-switch-db PATH` | `CC_SWITCH_DB`，否则 `~/.cc-switch/cc-switch.db`；只读打开 |
| `--quota-api-file PATH` | `CC_SWITCH_QUOTA_API_FILE`，否则数据库同目录的 `quota-api.json` |
| `--credentials-api-file PATH` | `CC_SWITCH_CREDENTIALS_API_FILE`，否则数据库同目录的 `credentials-api.json` |
| `--state-file PATH` | `$XDG_STATE_HOME/agent-subscription-kicker/state-v2.json`，未设置环境变量则使用 `~/.local/state/` |
| `--interval SECONDS` | 每轮完成后等待 60 秒 |
| `--reset-at-tolerance SECONDS\|auto` | `auto` 为 interval 整除 4；默认 15 秒，0 表示精确比较 |
| `--model MODEL` | `gpt-5.6-luna`，固定使用低推理强度 |
| `--proxy URL` | 仅设置 kick 子进程的代理；未设置时保留继承的代理环境 |
| `--once` | 处理一轮；任一查询、校验或 kick 失败返回非零 |
| `--check-only` | 查询并校验订阅凭据，报告 would kick／no kick；不发送模型请求或通知 |

API 调用和消息推送均绕过环境代理，不跟随 HTTP 重定向。API 单请求超时
额度查询超时 20 秒，凭据查询超时 70 秒，模型请求超时 120 秒。重新读取 API 端口和 token，以适应
cc-switch 重启；某个 Provider 失败不影响其他 Provider。`--check-only`
仍会调用额度和凭据 API，可能由 cc-switch 自身刷新托管凭据。

消息推送需同时设置以下四个参数，与 v1 保持相同事件标题和 payload：

```bash
./agent-subscription-kicker-v2.sh --providers ID1,ID2 \
  --message-pusher-url http://localhost:8080 \
  --message-pusher-username USER \
  --message-pusher-channel CHANNEL \
  --message-pusher-token-file /absolute/path/to/push-token
```

推送 token 在发送时读取，不写进服务参数。连续 kick／凭据校验失败仅推送
一次失败通知；成功后清除该 Provider 的失败标记。推送失败不会阻止 kick。

## 触发与账号边界

- 每个 Provider、每个额度 tier 独立记录 `resetsAt`。首次观察或时间变化
  超过容差，且 `utilization == 0` 时成为候选；多个候选合并成一次 kick。
- 已有用量或仅有小幅时间抖动时更新基线，不 kick。只有成功执行后才推进
  候选窗口的记录，失败下轮重新查询后重试。
- 窗口状态以 0600 权限原子保存，重启后沿用记录；账号绑定变化会重置
  对应 Provider 的状态。成功日志仅表示命令成功退出，不表示服务端额度
  计时已被另行验证。
- 脚本余额类结果显示余额，不参与订阅窗口触发。缺失重置时间、无效响应、
  禁用或不可用的 Provider 不触发 kick。
- 托管账号通过 `POST /v1/auth/codex/access-token` 取得凭据，必须精确匹配
  `meta.authBinding.accountId`。校验返回的 Provider、账号、workspace、ID token
  的用户 `sub` 和 access token 身份。JWT 解码用于一致性检查，不进行签名验证。
  不读取数据库中的旧认证快照或 `codex_oauth_auth.json` 中的 refresh token。
- access token 必须至少剩余 180 秒有效期。接口不可用、绑定缺失、账号不匹配
  或过期都跳过，不回退默认账号、不自行刷新、不写回数据库或账号文件。
- 原生 `subscriptionTool` 结果还要求数据库认证身份与 cc-switch 实际读取的
  原生认证一致：采用数据库同目录 `settings.json` 的 `codexConfigDir`，
  未设置则为 `~/.codex/auth.json`。这与调用 shell 的 `CODEX_HOME` 无关。
  托管绑定不能冒充原生账号，查询期间原生账号变化会丢弃该轮结果。
- 订阅 kick 仅支持原生 OpenAI 路由；数据库配置若选择自定义路由或覆盖
  OpenAI 路由，会报告 `unsupported_subscription_routing`。不会将订阅
  token 发送到数据库中的任意自定义 endpoint。

每次 kick 使用权限为 0700 的临时目录，认证和配置文件为 0600。
配置只保留经过校验的原生路由，模型由 `--model` 指定；不导入项目、MCP、
hooks 或其他用户配置。清除继承的 OpenAI／ChatGPT／Codex 覆盖变量，临时
认证的 refresh token 为空，无法轮换实际托管凭据。退出、超时及 TERM／INT
会终止模型子进程并清理临时目录；SIGKILL 无法执行进程清理钩子。

凭据接口使用独立的 0600 连接文件和 Bearer 凭据，quota API 的凭据不能读取 token。
只有 cc-switch 负责刷新和保存托管凭据；返回中不包含 refresh token。
管理器为新接口提前 240 秒刷新，给请求传输及 120 秒 kick 留出余量。
遇到 `credentials_login_expired` 应在 cc-switch 中重新认证；接口或绑定异常时继续查询并跳过 kick。
诊断只输出状态码和退出码，不输出底层可能包含秘密的完整错误内容。

## 验证

```bash
bash -n agent-subscription-kicker-v2.sh
python3 -B tests/test_kicker_v2.py -v
```

测试需要允许 loopback socket。所有 HTTP、数据库、OAuth、Codex 和 systemd
操作均使用临时夹具或替身，不调用真实模型，不上传 telemetry，不操作实际服务。
