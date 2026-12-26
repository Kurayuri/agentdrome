# 本机模型代理

本机代理默认关闭。它使用本机 API Key，每个应用确认一个供应商、模型和协议实现。普通启动、客户端原配置和[中心固定转发](custody.md#转发范围和诊断)保持原状。仅在显式启动代理客户端时使用此路径。启用本身不会探测上游，实际请求可能计费。

## 启用和停用

在持有本机账号的机器上运行常驻服务 `agentdrome serve`。在「账号与供应商」中先保存本机 API 账号和同一应用的供应商，可用 `agentdrome invoke provider.list` 查看供应商 ID。将下面的 `PROVIDER_ID` 换成本机供应商 ID。AGY 应用名为 `agy`。

```bash
agentdrome proxy status codex
agentdrome proxy enable codex --provider PROVIDER_ID
agentdrome proxy enable codex --provider PROVIDER_ID --apply
agentdrome launch codex --proxy
```

确认前核对地址、模型、账号和供应商修订号，以及能看到请求正文的协议实现。修改其中任一项后，旧授权暂停，需重新确认。每次确认都会使此前发放的会话失效。

```bash
agentdrome proxy disable codex
agentdrome proxy disable codex --apply
agentdrome launch codex
```

停用仅影响这个应用的新代理请求，已送达上游的请求仍可能计费。原生客户端在 Linux 通过独立的 `proxy-profiles` 目录启动，原有配置无需回滚。客户端可能自行在独立目录保存会话。退出客户端不会删除这些文件，也不会停用本机代理。

## 协议和启动方式

同一协议的请求与成功响应按原始字节转发，包含 JSON、SSE 和工具调用。内置实现不做跨协议转换。

| 供应商协议 | 应用 | 支持的 POST 路径 | 客户端 |
| --- | --- | --- | --- |
| `responses` | `codex` | `/v1/responses`、`/v1/responses/compact` | `launch codex --proxy` 或兼容程序 |
| `chat` | `codex` | `/v1/chat/completions` | Chat Completions 兼容程序 |
| `anthropic` | `codex` | `/v1/messages` | Anthropic Messages 兼容程序 |
| `gemini` | `agy` | `/v1beta/models/模型:generateContent`、`:streamGenerateContent`、`:countTokens`，也支持 `v1` | `launch agy --proxy` 或兼容程序 |

前三种供应商的上游地址通常以 `/v1` 结尾。Gemini 可配置根地址或固定版本，固定版本必须与请求一致。Gemini 模型支持 `demo` 和目录原始 ID `models/demo` 两种写法。全部协议支持 `GET /v1/models`，Gemini 另支持 `GET /v1beta/models`。仅 Gemini 流式生成允许查询参数 `alt=sse`。单个请求上限 4 MiB。未支持的协议、路径、模型或授权会被拒绝，网关不跟随重定向，也不自动重试。客户端 SDK 自身的重试由客户端控制。

用 `agentdrome proxy exec codex -- /absolute/path/to/trusted-client` 启动其他**可信程序**。它和它的子进程能读到下面的环境变量。请限制调试日志和子进程继承。

- `AGENTDROME_PROXY_URL`、`AGENTDROME_PROXY_MODEL`、`AGENTDROME_PROXY_KEY` 分别提供本机入口、模型和临时凭据。应用入口只接受 `127.0.0.1`。
- Responses 和 Chat 还设置 `OPENAI_BASE_URL`（含 `/v1`）及 `OPENAI_API_KEY`，客户端使用 Bearer 认证。
- Anthropic 设置 `ANTHROPIC_BASE_URL` 和 `ANTHROPIC_API_KEY`，客户端使用 `x-api-key`。上游版本固定为 `2023-06-01`。
- Gemini 设置 `GOOGLE_GEMINI_BASE_URL` 和 `GEMINI_API_KEY`，客户端使用 `x-goog-api-key`。

每次启动发放一个 8 小时本机会话，每个应用最多 64 个。凭据仅在常驻进程的内存中有效，服务重启需重新启动代理客户端。控制台令牌、中心转发凭据与本机代理凭据互不通用。浏览器和配对节点无法获取本机会话。

## 计量和扩展

网关仅把使用量、状态、耗时和经筛选的标识交给计量链。上游错误正文和任意请求头不会返给调用方。代理不将原始正文写入账本或重试队列。客户端与实际供应商如何保留内容取决于各自的配置。

本机记录进入实际发送设备上的 `gateway` 渠道，来源为 `proxy:local`。账本暂时不可用时重试计量入账，原请求不会重发。未返回用量时标为未知，Chat 流式请求可由客户端显式要求用量尾帧。会话采集独立运行，两个渠道不可直接相加。

```bash
agentdrome invoke telemetry.history --input '{"channel":"gateway"}'
agentdrome invoke telemetry.health --app codex
```

可替换的私有写能力为 `gateway.local.responses`、`gateway.local.chat`、`gateway.local.anthropic`、`gateway.local.gemini`。外部实现必须声明 `model-content` 和 `network` 权限，并明确获授 `provider.resolve` 和 `proxy.resolve`。这些权限能接触原始正文和供应商凭据。插件以本机用户运行，只安装和授权已审查的实现。

安装、授权、启用后，先预览并确认按应用绑定，如 `agentdrome plugin bind gateway.local.chat PLUGIN_ID --app codex`，核对后加 `--apply`。随后再次确认本机代理。控制器记录外部实现的 ID、版本和已安装文件摘要。协议发送方必须在取密钥前再次核对本机路由、授权、模型及端点。参考[内置实现](../../plugins/gateway/src/main.rs)和[模拟适配器验收](../../tests/framework/local_proxy.py)。
