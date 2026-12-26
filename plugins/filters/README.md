# 本机网关过滤器示例

三个插件均默认不安装、不开启。确认可以把完整请求或流式事件交给对应程序后，才在本机网关单独启用相应阶段。即使只想删去一个字段，该插件也能看到删除前的请求。Base64 仅供传输，无法隐藏正文。

| 顺序 | 独立程序与清单 ID | 私有能力 | 支持的应用和协议 |
| --- | --- | --- | --- |
| 请求转换 | `agentdrome-filter-store` · `filter-store` | `gateway.filter.request` | `codex` 的 `responses`、`chat` |
| 隐私处理 | `agentdrome-filter-metadata` · `filter-metadata` | `gateway.filter.privacy` | `codex` 的 `responses`、`chat`、`anthropic`，`agy` 的 `gemini` |
| 流式响应 | `agentdrome-filter-events` · `filter-events` | `gateway.filter.event` | 同隐私处理 |

每个程序只声明一项 `Read`、`Private` 能力和一项内容权限。只处理本机目标、`default` 实例、`Query` 阶段的调用。程序不申请其他插件能力，不访问网络，不持久化或记录正文。阶段的授权、调度、超时和失败处理由宿主管理。

## 分别安装和绑定

下例从 Linux 发行包根目录执行，适用于在本机为 Codex Responses 启用全部三个示例。源码构建可将 `DIR` 改成 `"$PWD/target/debug"`。只安装需要的程序。每次 `--trust` 都会执行清单发现，请先审查对应的可执行文件。程序自行声明 `model-content`，不需要额外的 `plugin authorize` 或 `--allow`。宿主的依赖授权不能替代操作系统沙箱。

```sh
DIR="$PWD"
AD="$DIR/agentdrome"
"$AD" plugin install "$DIR/agentdrome-filter-store" --trust
"$AD" plugin install "$DIR/agentdrome-filter-metadata" --trust
"$AD" plugin install "$DIR/agentdrome-filter-events" --trust
"$AD" plugin enable filter-store --apply
"$AD" plugin enable filter-metadata --apply
"$AD" plugin enable filter-events --apply
```

分别预览三个私有能力的应用绑定。其他应用需单独选择，例如 AGY 只对隐私和事件两步使用 `--app agy`。

```sh
"$AD" plugin bind gateway.filter.request filter-store --app codex
"$AD" plugin bind gateway.filter.privacy filter-metadata --app codex
"$AD" plugin bind gateway.filter.event filter-events --app codex
```

核对每项绑定会替换的实现，再对选中的项目执行确认。

```sh
"$AD" plugin bind gateway.filter.request filter-store --app codex --apply
"$AD" plugin bind gateway.filter.privacy filter-metadata --app codex --apply
"$AD" plugin bind gateway.filter.event filter-events --app codex --apply
"$AD" proxy status codex
```

此时新绑定的程序仍未获准处理代理正文。按[在本机确认](../../docs/framework/local-proxy.md#在本机确认)使用 CLI 的 `--filter request=filter-store`、`--filter privacy=filter-metadata`、`--filter event=filter-events` 或本机控制台逐项授权。主备候选共用这份顺序和授权。重新配置后需重启代理客户端。

### 移除一个阶段

先在对应应用的代理配置中移除该阶段并重新确认，或停用该应用的代理。再按原范围解除绑定。下例只解除 Codex 的事件处理。确认没有其他应用使用这个插件后，才执行最后一条全局禁用命令。

```sh
"$AD" plugin unbind gateway.filter.event filter-events --app codex
"$AD" plugin unbind gateway.filter.event filter-events --app codex --apply
"$AD" plugin disable filter-events --apply
```

直接禁用仍在路由中使用的处理器会暂停对应配置，更新程序导致摘要变化时也需要重新确认。已开始的上游请求可能已产生费用。

## 请求转换和隐私处理

`filter-store` 只设置顶层 `store` 为布尔值 `false`，即使原值缺失或类型不同。它拒绝处理 Anthropic 和 Gemini 协议。该字段仅向上游表达请求方意愿，实际留存行为取决于上游。

`filter-metadata` 只处理顶层 `metadata` 对象。它保留对象中的 `user_id` 和 `safety_identifier` 及其原值，移除其余直接成员。若该字段不是对象或筛选后为空，则移除整个字段。顶层 `user`、`safety_identifier`、`safetySettings` 和消息中的同名字段均保留。它无法清除提示词、工具参数、附件或其他位置的隐私信息。

例如 Chat 请求依次通过这两个阶段，解码后的输入和输出如下。

```json
{"model":"demo","messages":[],"store":true,"metadata":{"trace":"sample","user_id":"u1"}}
```

```json
{"messages":[],"metadata":{"user_id":"u1"},"model":"demo","store":false}
```

请求必须是单个有效 JSON 对象。任意层级的重复键（含转义后相同的 `model`）以及顶层同时出现 `generateContentRequest` 和 `generate_content_request` 都会被拒绝。未改动的请求按原字节返回。发生修改时顶层和筛选后的 `metadata` 可能重新排序并改变空白，保留字段的原始 JSON 值通过 `RawValue` 传递，包括模型、消息、转义字符和数值字面量。

## 流式响应

每次提交一个完整的 UTF-8 SSE 块，包含末尾的分隔空行。支持开头的 BOM、LF、CRLF、CR 换行、`:` 注释、`id` 和十进制 `retry` 控制行。单独一个空行、注释心跳或控制行可以通过。`event` 须非空并附带数据。多条 `data` 按 LF 连接，结果必须是单个无重复键的 JSON 对象或 `[DONE]`。本示例对未知字段、零字节输入、无效数据、残块、多块和多余尾部内容返回 `allow: false`。它只能允许或停止转发，不能生成或更改事件。

例如 `data: [DONE]\n\n` 对应以下输入和决定。

```json
{"version":1,"protocol":"responses","body":"ZGF0YTogW0RPTkVdCgo="}
```

```json
{"version":1,"allow":true}
```

## 调用约定与验证

SDK 调用的 `input` 仅含整数 `version: 1`、上述 `protocol` 及标准 Base64 字符串 `body`。请求阶段仅返回 `{"version":1,"body":"…"}`，事件阶段仅返回 `{"version":1,"allow":true}` 或对应的拒绝决定。输入不带请求头、凭据或独立的调用方信息。解码后的请求及变换结果各限 4 MiB，单个事件连同分隔符限 256 KiB。信封字段错误、不支持的应用与协议组合、无效 Base64、超限或请求 JSON 不合规时，处理器统一报错「网关过滤器拒绝了无效或不支持的输入」，不回显原文或解析细节。

每次调用限 2 秒，出错即停止。事件每条流最多 4096 次，心跳和独立空行也计入。每个事件都需校验程序摘要并启动一个进程。拒绝或损坏的事件不会发给客户端，连接会被中断，已取得的上游计量保留。参见[失败检查](../../docs/framework/local-proxy.md#停止处理与检查失败)和[长流回归](../../docs/framework/verification.md#长流与大批量回归)。

在仓库根目录离线构建并用合成数据验证。进程测试在临时目录逐个启动程序，检查实际清单、SDK 调用结果、错误、标准错误流和目录内容。构建和测试不会为网关启用示例。

```bash
CARGO_BUILD_JOBS=5 cargo build --locked --offline -p agentdrome-filters
CARGO_BUILD_JOBS=5 cargo test --locked --offline -p agentdrome-filters
```
