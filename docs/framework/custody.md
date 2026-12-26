# 账号托管、供应商与网关

## 选择路径

| 用户选择 | 凭据在哪里 | 如何使用 | 断开中心后 |
| --- | --- | --- | --- |
| 本机原生账号 | 官方客户端管理的本机配置或系统钥匙串 | 账号页查看登录指引，在该节点终端交互登录 | 可独立使用，供应商仍可能需要互联网 |
| 本机 API Key | 该节点的账号库 | Codex 通过命令回调取密钥，AGY 通过受管子进程环境使用 | 可独立使用 |
| 中心托管 API Key | 中心的账号库 | 明确分配给已配对节点，节点通过回环转发，中心代为调用供应商 | 不可用，无密钥副本或静默降级 |
| 希望跨机使用原生订阅 | 各节点本机 | 当前两个适配器引导独立官方登录 | 不依赖中心 |

首版没有对 Codex 或 AGY 的原生订阅实现跨机短期委托。未来支持此类提供方时应单独实现其官方委托机制，包含受众、权限、过期和撤销验证。当前没有通用 OAuth 令牌复制、集中刷新原生订阅或节点间会话文件同步。

## 配置并激活

账号只决定认证主体。供应商配置另有独立 ID、修订号、地址、模型和协议。编辑账号时留空密钥会保留当前值。迁入或[交接账号库](account-transfer.md)后的 API 账号必须先补录密钥。一个账号仍被供应商引用时不能删除。删除目录条目会保留已删除的 ID，防止旧快照带回已失效的绑定。原生客户端保存的登录文件需要由你在对应客户端独立退出。

1. 在实际持有账号的主机打开「账号与供应商」。选择原生或 API Key、本机或中心位置。中心托管需选择已配对的节点。保存时核对预览中的账号、程序和目标节点。
2. 新建供应商，选择相同应用、认证方式和托管位置。Codex API 使用 Responses，AGY API 使用 Gemini。原生账号不能覆盖官方地址。自定义上游只接受 HTTPS 或本机 HTTP，地址中禁止用户信息、查询或片段。只向自己信任的服务发送 API Key 和请求正文。
3. 等待目标节点收到授权目录，再从中心或节点激活。中心自己的托管目录需在接收节点使用。仅本机可编辑本机账号和供应商。重新配置端口、供应商地址、模型或宿主路径后请重新激活。
4. 修改中心账号分配即可撤销某个节点的后续请求权限。中心每次转发前均再次检查分配。正在执行的上游请求可能已经被接受。

命令行创建原生条目的示例可以直接预览。

```bash
agentdrome invoke account.save --input '{"app":"codex","name":"个人","kind":"native","custody":"local"}'
agentdrome invoke account.list
agentdrome invoke provider.list
```

带 `api_key` 的 JSON 只能使用 `--input -` 经标准输入交给命令行。优先用控制台的遮蔽输入，或通过你已有的秘密管理工具生成 JSON 并管道传入。避免在历史命令、参数或临时文件中出现明文。密钥会短暂存在于进程内存、发送给上游的请求和需要它的本机原生客户端中。

## 密钥文件

随附账号插件通过 ring 的 AES-256-GCM 为每条 API Key 使用独立随机 nonce，以账号 ID 绑定密文。默认首次保存时在当前实现的私有目录中（默认为 `data/accounts/vault.key`）生成 32 字节文件。与数据库保存在同一私有目录时，整份目录泄露会同时泄露解密材料。

可在第一次保存前配置 `AGENTDROME_VAULT_KEY_FILE`，指定与状态目录分开管理的现有 32 字节二进制文件的绝对路径。下面在**全新部署**中创建文件，用排他创建避免覆盖已有密钥。先在当前机器确定私有路径，并自行做好可靠备份。

```bash
export AGENTDROME_VAULT_KEY_FILE="$HOME/.config/agentdrome/primary.key"
python3 - <<'PY'
import os, pathlib, secrets
key = pathlib.Path(os.environ["AGENTDROME_VAULT_KEY_FILE"])
key.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
with os.fdopen(os.open(key, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as stream:
    stream.write(secrets.token_bytes(32))
    stream.flush()
    os.fsync(stream.fileno())
PY
agentdrome serve
```

使用外部文件时，常驻服务和所有独立 CLI 都须使用同一个文件。没有常驻服务时，`agentdrome launch codex` 在默认配置下会保留 `AGENTDROME_VAULT_KEY_FILE`，便于 Codex 调用认证助手。此变量只包含文件路径。受管原生账号、AGY 和通过常驻服务启动的客户端都不会收到该变量。如果官方客户端调用认证助手时会清理环境变量，请保持带此配置的服务运行。

密钥文件缺失、长度不符、是符号链接或在 Unix 上授予组或其他用户权限时会拒绝使用。已有数据库必须保留原始密钥字节。更改路径不会重新加密，也不会迁移已有密钥。插件用已有密文检查新写入所用的密钥，拒绝混用。丢失密钥后无法从数据库恢复原凭据。

## 转发范围和诊断

[本机模型代理](local-proxy.md)支持按应用单独启用，使用本机账号。原生 Codex 使用 Responses，AGY 使用 Gemini。Chat Completions 和 Anthropic Messages 由本机代理为兼容程序提供。下文描述中心固定转发。

- 节点服务在 127.0.0.1 的同一端口提供私有 `/gateway/<provider-id>/...` 路由。它使用绑定到当前会话和修订号的本机凭据，不具备控制台权限。节点只在当前连接完成目录同步后发放该凭据。通常每 5 秒同步一次，目录连续 20 秒未刷新时暂时拒绝转发。
- 客户端以 HTTP 向本机提交请求，节点把请求体交给已经配对的中心。中心按固定路由选择上游并附加真实密钥。个人中心能看到模型请求与响应内容，请只使用自己信任的中心。不会将完整请求头、查询凭据和上游错误正文转给对端。网关不跟随上游重定向，不重试推理。
- Codex 支持 `POST /v1/responses`、`POST /v1/responses/compact` 和 `GET /v1/models`。Gemini 支持 v1、v1beta 的模型列表和生成、流式生成、Token 计数。支持 JSON 或 SSE 响应。节点 HTTP 请求体上限 4 MiB。未提供通用代理、任意路径、文件上传或上游 WebSocket 透传。
- 计量从上游报告字段取得。参考 OpenAI 官方 SDK 的 [Responses 类型](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response.py)、[用量字段](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response_usage.py)、[完成事件](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/response_completed_event.py)和 [Gemini GenerateContent](https://ai.google.dev/api/generate-content)。上游未报等级时保持未知。单个 JSON 响应或 SSE 事件的解析缓存上限为 4 MiB，超限可能漏记，原始响应仍继续转发。
- 出现 401 时检查客户端是否还持有旧会话的本机凭据，503 时检查中心在线状态和授权目录同步。上游拒绝请求时保留错误状态并省略原始错误正文。中心端权限拒绝、配置不兼容或无法取得合法上游响应时，节点可返回 502。先核对授权、端点和修订号，避免重复提交可能计费的请求。
