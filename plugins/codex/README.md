# Codex 适配器

`agentdrome-codex` 在 Linux 上管理两种实例。`default` 对应官方 app-server daemon，`desktop` 对应 `chatgpt` 所在目录的 `ChatGPT` 主进程。插件默认查找 PATH 中的 `codex`，可用 `AGENTDROME_CODEX_BIN` 和 `AGENTDROME_CODEX_HOME` 指定检查目标。

## Windows 和 macOS

基础插件只开放本机 `default`。在启动 Agentdrome 的环境里，将 `AGENTDROME_CODEX_BIN` 设为可信官方 `codex.exe` 或 `codex` 的绝对路径。直接选原生程序，插件不搜索 PATH，也不运行 npm 脚本、批处理或 shell。若需指定已有配置目录，设置 `AGENTDROME_CODEX_HOME`，官方客户端会收到对应的 `CODEX_HOME`。插件自身不读取或复制登录文件。

- `agentdrome invoke runtime.status --app codex` 检查配置。缺失或无效时返回 `client_not_configured`。已配置时返回 `configured=true` 和 `status=unknown`，不推断共享服务是否运行。
- `agentdrome invoke account.login --app codex` 显示指引。请在本机对同一程序和配置目录执行 [`codex login`](https://developers.openai.com/codex/cli/reference/)。`account.status` 和 `account.verify` 只检查 `codex login status` 的退出码。登录成功也不会标记任何受管账号已核实。
- `agentdrome invoke quota.collect --app codex` 只预览。确认后追加 `--apply`，插件通过临时 [stdio app-server](https://developers.openai.com/codex/app-server/) 查询当前 ChatGPT 登录的 `account/rateLimits/read`。查询前后对比 `account/read`，关闭主动刷新，身份变化时丢弃读数。无工作区标识时只报告未绑定的读数。该查询可能联网，不发模型请求。仅当希望同步任务也能查询时，另设 `AGENTDROME_CODEX_QUOTA=1`，移除此设置即可撤销后续同步查询。

适配器不控制共享 daemon 或桌面实例，不发布账号切换、供应商写入或受管启动。以下功能和示例适用于 Linux，Linux 后端通过 Unix socket 的本机对端信息和 `/proc` 核对进程归属。

## 日常操作

本机执行 `agentdrome invoke runtime.diagnostics --app codex`，可在不启动 daemon 的情况下核对四项共享开关。需要调整时，`runtime.align` 只对齐单项运行值，必须确认 daemon 没有加载会话。详见[原生实例诊断及单项对齐](../../docs/framework/native-diagnostics.md)。

以下命令假设 `AD_HOME` 已设置为当前 Agentdrome 数据目录。操作远端设备时，登录和启动命令要在目标设备的交互终端执行。

服务运行时，`launch codex` 按服务环境查找程序，默认配置目录依次取 `AGENTDROME_CODEX_HOME`、`CODEX_HOME` 或客户端默认目录。无常驻服务时按当前终端环境查找。指定程序或目录时请使用绝对路径。通过中心查看远端的登录指引时，请在目标终端设置 `export AGENTDROME_HOME="$AD_HOME"`。

```sh
agentdrome --home "$AD_HOME" status --app codex
agentdrome --home "$AD_HOME" invoke account.status --app codex
agentdrome --home "$AD_HOME" invoke runtime.start --app codex --instance desktop
agentdrome --home "$AD_HOME" invoke quota.collect --app codex
```

启动、停止、重启、激活和刷新先返回预览。确认后在相同命令末尾添加 `--apply`。实例或配置版本已变化时须重新预览。启动桌面可能先启动随附的本机 daemon，停止桌面保留 daemon。启动或重启可传 `{"no_proxy":true}` 或 `{"proxy":"http://127.0.0.1:7890"}`，仅作用于新进程。重启可能中断已有任务。

状态查询运行 `codex app-server daemon version`，仅连接已运行的本机 Unix socket。账号诊断通过 `account/read` 关闭主动刷新，并在本机对比可用的登录文件元数据。无法确认当前登录时返回 `unknown` 或 `unavailable`，不会自动登录。配额刷新会调用 `account/rateLimits/read`，仅报告当前 daemon 的原生账号，可能访问网络。未登录、API Key 和无法读取的窗口不会被填成零用量。

## 独立原生账号

在本机账号目录创建 `codex / native / local` 账号，取返回的 UUID 作为 `ACCOUNT_ID`。每个账号使用独立的 `CODEX_HOME`，通过官方客户端建立登录。首次启动前状态为 `unavailable`。

```sh
agentdrome --home "$AD_HOME" launch codex --account "$ACCOUNT_ID" -- login
agentdrome --home "$AD_HOME" launch codex --account "$ACCOUNT_ID" -- login status
agentdrome --home "$AD_HOME" launch codex --account "$ACCOUNT_ID"
```

查询 `account.status` 或 `account.login` 时可传 `{"account_id":"账号 UUID"}`。指定账号后检查该目录内的官方 CLI 登录状态。账号名称只用于显示，实际身份需在客户端核对。选择原生账号的供应商后，`agentdrome --home "$AD_HOME" launch codex` 使用已选账号，普通交互启动会设置 `--model`。显式 `--account` 优先，传给客户端的子命令和参数放在 `--` 后。既有 daemon、桌面和其他账号的登录保持原状。

未指定账号的 `account.login` 提示运行官方 `codex login`。如果服务使用自定义程序或配置目录，请在目标终端使用同一程序的绝对路径，并将 `CODEX_HOME` 设置为服务实际使用的 Codex 配置目录。

## 清除受管 CLI 选择

```sh
agentdrome --home "$AD_HOME" invoke provider.deactivate --app codex
```

核对预览中的供应商 ID 和修订号，确认后在命令末尾加 `--apply`。该操作仅清除 `default` 实例的受管选择。即使原供应商已删除，也可清除失效选择。下一次不指定账号启动时使用 Codex 当前默认配置，可能切换账号。独立目录、登录、密钥和已有会话都会保留。**此操作不会撤销写入 app-server 的 Responses 路由或模型。** 当前没有受管选择时返回 `changed=false`。

## Responses 路由

```sh
agentdrome --home "$AD_HOME" invoke provider.activate --app codex \
  --input '{"provider_id":"替换成供应商 UUID"}'
```

`scope=managed_cli` 表示选中了独立的本机原生账号。`scope=new_threads` 表示即将更新用户层配置中新建线程使用的模型和 Responses 路由，并取消之前的受管 CLI 账号选择。已有线程保持原路由。

Responses 需要已运行且支持 `auth.command` 的 app-server。适配器保守要求 0.118.0 或更高版本，检查有效配置、管理策略与用户层版本，通过 `config/batchWrite` 写入后回读核对。凭据命令记录 Agentdrome 可执行文件、私有目录、供应商 ID 和修订号。插件不把 API Key 写进 Codex 配置。若宿主位置、授权或端点改变，请重新预览并激活。写入后回读失败时，先检查当前配置再决定是否重试。

参考 [官方 CLI 登录命令](https://developers.openai.com/codex/cli/reference/)、[app-server RPC](https://developers.openai.com/codex/app-server/) 和 [0.118.0 的配置定义](https://github.com/openai/codex/blob/rust-v0.118.0/codex-rs/core/config.schema.json)。
