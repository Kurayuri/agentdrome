# Antigravity 适配器

`agentdrome-antigravity` 使用应用标识 `agy`。它分别管理 Linux SSH Hub 和桌面主进程，另提供受管 CLI 账号和 Gemini API 供应商。以下命令假设 `AD_HOME` 指向当前 Agentdrome 数据目录。

## Windows 和 macOS

基础插件只开放本机 `default`。在启动 Agentdrome 的环境里，将 `AGENTDROME_AGY_BIN` 设为可信官方 `agy.exe` 或 `agy` 的绝对路径。插件不搜索 PATH，不运行脚本、批处理或 shell。若需指定已有配置目录，设置 `AGENTDROME_AGY_HOME`，官方客户端会收到对应的 `GEMINI_CLI_HOME`。系统钥匙串可能共享，请在官方客户端核对当前账号。插件自身不访问钥匙串或复制凭据。

- `agentdrome invoke runtime.status --app agy` 检查配置。缺失或无效时返回 `client_not_configured`。支持 [`agy server status`](https://antigravity.google/docs/cli/agent-view/) 时只读状态，不返回服务地址、进程号或日志路径。无法识别时报告 `unknown`。
- `agentdrome invoke account.login --app agy` 显示指引。请在本机终端使用相同程序和配置目录运行 [`agy`，按官方提示登录](https://antigravity.google/docs/install/?tab=cli)。不要给没有登录子命令的版本追加 `login` 参数。只有 CLI 帮助明确列出登录状态检查时，`account.status` 和 `account.verify` 才会使用 `agy login --status` 的退出码。否则保留未知，请在客户端内核对实际账号。登录成功也不会标记任何受管账号已核实。
- `agentdrome invoke quota.collect --app agy` 只预览。确认后追加 `--apply`，插件检查 CLI 是否支持 [`agy usage --json`](https://antigravity.google/docs/cli/reference/)，再查询当前登录的配额。查询可能联网，不发模型请求。仅当希望同步任务也能查询时，另设 `AGENTDROME_AGY_QUOTA=1`，移除此设置即可撤销后续同步查询。

适配器不控制共享服务、SSH Hub 或桌面实例，不发布账号切换、供应商写入或受管启动。以下功能和示例适用于 Linux，SSH Hub 检查适配 x86_64 与 aarch64 的 ELF 可执行文件，桌面端按下文的 x64 安装位置查找。

## 实例与配额

在本机执行 `agentdrome invoke runtime.diagnostics --app agy`，可核对文件槽位、运行版和已安装版。此操作不连接 Hub、不调用 CLI。详见[原生实例诊断](../../docs/framework/native-diagnostics.md)。

```sh
agentdrome --home "$AD_HOME" status --app agy
agentdrome --home "$AD_HOME" invoke runtime.start --app agy --instance default
agentdrome --home "$AD_HOME" invoke runtime.start --app agy --instance desktop
agentdrome --home "$AD_HOME" invoke account.status --app agy
agentdrome --home "$AD_HOME" invoke quota.collect --app agy
```

启动、停止、重启、刷新和激活先预览，确认后追加 `--apply`。启动与重启可传 `{"proxy":"http://127.0.0.1:7890"}` 或 `{"no_proxy":true}`。重启可能中断当前任务。

- `default` 管理工作区 `agy-hub-ssh` 的持久 SSH Hub。首次受管安装前，启动时从 `~/.antigravity-hub-server/bin/<版本>/language_server` 选择适配本机架构的可用版本。也可以在本机分别执行 `hub.check`、`hub.install`、`hub.verify` 和 `hub.rollback`，详见[安装、核验和回退](../../docs/framework/native-diagnostics.md#agy-ssh-hub-安装核验和回退)。受管安装只改变下次受管启动，不会重启当前进程。进程、共享目录主机标记、发现记录或本地监听归属不一致时停止操作。
- `desktop` 管理 `~/Application/antigravity/Antigravity-x64/antigravity`，排除 Electron 辅助进程。桌面的实际登录需在客户端确认。
- `account.status` 优先读取现有 SSH Hub 的认证状态。CLI 仅在 `agy help login` 明确支持 `--status` 时才运行该检查。登录文件只报告槽位和是否存在。无法确认时显示 `unknown` 或 `unavailable`。
- `quota.collect` 仅在已安装的 CLI 支持时调用 `agy usage --json`。刷新可能访问官方服务，报告默认原生账号的窗口已用百分比或剩余请求数。受管 Gemini API Key 的账单和配额应向其供应商查询。

插件默认从 PATH 查找 `agy`，可用 `AGENTDROME_AGY_BIN` 指定程序。插件依次使用 `AGENTDROME_AGY_HOME`、`GEMINI_CLI_HOME` 或 `$HOME/.gemini` 定位原生配置根目录。覆盖项使用绝对路径，指定的配置目录原样传给 CLI 的 `GEMINI_CLI_HOME`，实际支持取决于客户端版本。服务运行时，`launch agy` 使用服务环境选择程序和默认配置目录。无常驻服务时按当前终端环境查找。状态查询不会自动启动 Hub 或交互式登录。

## 本机授权与切换

在本机账号目录创建 `agy / native / local` 账号，以返回的 UUID 设置 `ACCOUNT_ID`，再运行官方交互客户端。

```sh
agentdrome --home "$AD_HOME" launch agy --account "$ACCOUNT_ID"
agentdrome --home "$AD_HOME" invoke provider.activate --app agy \
  --input '{"provider_id":"替换成供应商 UUID"}'
agentdrome --home "$AD_HOME" launch agy
```

每个本机原生账号使用独立的 HOME 和 XDG 目录。**系统钥匙串仍可能共享**，请在客户端核对实际登录账号。`account.status` 和 `account.login` 可传 `{"account_id":"账号 UUID"}`。选中原生供应商后，无附加参数的交互启动使用该账号及所选模型。显式 `--account` 优先，客户端参数放在 `--` 后。

未指定账号的 `account.login` 提示运行官方 `agy`。如果服务使用自定义程序或配置目录，请在目标终端使用同一程序的绝对路径，并将 `GEMINI_CLI_HOME` 设置为服务实际使用的原生配置目录。

Gemini 供应商按 ID 和修订号建立独立目录，首次创建 `.gemini/antigravity-cli/settings.json` 时只写入模型名和 `modelProvider`。已有设置不匹配时拒绝覆盖。授权信息由本机宿主在启动时通过子进程环境注入。两种模式都只影响 `agentdrome launch agy`，返回 `scope=managed_cli`。既有桌面和 SSH Hub 会话沿用原生授权。

## 清除受管 CLI 选择

```sh
agentdrome --home "$AD_HOME" invoke provider.deactivate --app agy
```

核对预览中的供应商 ID 和修订号，确认后在命令末尾加 `--apply`。该操作仅清除 `default` 实例的受管选择。原供应商失效或已被撤销时，也可以通过此操作恢复默认启动。下一次不指定账号启动会使用原生默认配置，可能切换账号。独立目录、登录、密钥、桌面和 SSH Hub 会话都会保留。当前没有受管选择时返回 `changed=false`。

参考 [官方 CLI 安装与登录](https://antigravity.google/docs/install/?tab=cli)、[usage 命令](https://antigravity.google/docs/cli/commands/usage/) 和 [CLI 设置](https://antigravity.google/docs/settings/?tab=cli)。
