# 平台诊断与跨目标验收

节点服务目前只在 Linux 启用。Windows 和 macOS 构建可运行本机目录诊断、帮助和版本查询。尚未在这两个系统验收节点启停、登录、配额、日志采集和断线恢复，不能用它们接管现有节点。

## 核对数据目录

```sh
agentdrome platform --json
agentdrome platform --home "/absolute/path/to/state" --json
agentdrome platform --inspect-state --json
```

该命令仅处理本机，拒绝 `--node`。输出含操作系统、处理器架构、`compiled` 后端清单、`host` 状态和 `state` 目录选择。`compiled` 描述宿主集成的后端，无法证明系统服务管理器已安装、客户端已登录或凭据可用。Linux 的 `private_credential_file` 表示私有密钥文件路径，当前宿主均未提供系统钥匙串后端。

`--home` 优先于 `AGENTDROME_HOME`，二者均优先于默认目录。路径只在本机终端显示，可能包含用户名。诊断不创建目录、不打开节点数据库、不获取主机锁、不连接服务、不运行插件。

| 系统 | 无显式覆盖时的候选目录 |
| --- | --- |
| Linux | 绝对路径 `$XDG_STATE_HOME/agentdrome`，否则沿用 `$HOME/.local/state/agentdrome` |
| Windows | `%LOCALAPPDATA%\Agentdrome`，不选漫游目录 |
| macOS | `$HOME/Library/Application Support/Agentdrome` |

Windows 和 macOS 在给出默认目录前，检查旧的 XDG 和 `HOME/.local/state/agentdrome` 位置。Windows 同时检查 `USERPROFILE` 下的旧位置。遇到已有目录、文件、悬空链接或无法确认的旧位置，`state.status` 为 `blocked`，请保留原文件，用 `--home` 明确核对所选目录。Windows 的默认目录及旧目录检查不接受 UNC、设备路径和驱动器相对路径。`candidate` 仅说明计算出了路径，不验证所有权、权限或迁移兼容性。程序不会合并、移动或覆盖旧目录。

Windows 和 macOS 的 `host` 为 `unsupported_platform`。即使显式指定 `--home`，需要节点私有状态的命令也会在初始化或连接前失败。这一限制保护节点身份、私有令牌和持久授权。

Windows 和 macOS 的默认分发不装配 Codex、AGY、会话阅读器、离线会话迁移、MCP、资源管理或项目配置，也不推荐两个原生客户端套件。单独运行 Codex 与 AGY 插件时，只发布 `runtime.status` 只读诊断，返回 `unavailable` 和 `unsupported_platform`。另外五个插件在读取清单前即以 `unsupported_platform` 退出，不发布能力或申请权限。其他应用的[单应用采集器和组合版](../../plugins/usage/README.md)同样需要 Linux，在所有平台都不默认启用。

原有的 `usage` 和 `usage-rescan` 仅在 Linux 声明 `runtime.transcripts` 依赖，用于发现受管目录。非 Linux 构建保留默认目录的解析代码，节点服务仍然关闭。

## Windows 账号库主密钥

仅 Windows 版账号插件实现了本项目账号库的 DPAPI 文件封装。诊断 CLI 不启动该插件，也不打开密钥文件。此实现不改变宿主的 `os_credential_store` 状态。macOS 的系统钥匙串仍待适配。

- Windows 插件首次新建自己的账号库时，使用当前用户的 DPAPI 保护随机生成的 32 字节主密钥。仅写入带格式版本和产品用途的 `vault.key` 封装，不弹出系统认证窗口。不读取原生客户端的登录凭据。
- 遇到旧裸文件、损坏的封装、共享的主密钥文件或 `AGENTDROME_VAULT_KEY_FILE` 外置模式，Windows 插件拒绝载入，不自动覆盖或迁移。Linux 的文件格式和外置密钥配置保持原样。
- 使用隔离 Wine 和合成目录验证了生成、跨进程重读、损坏与不匹配的主密钥、迁移拒绝和数据保留。仍需在 Windows 实机独立验证账户与设备隔离、配置文件不可用、文件权限、停机备份与恢复。不要把复制封装文件作为跨用户迁移办法。

## 验证自己启动的子进程

平台库提供 `agentdrome_platform::peer::verify_child`。父进程传入启动时保留的 `Child` 和刚接受的连接。函数核对进程仍存活、通信对端的进程号和用户，检测到挂断时拒绝，不消费通信内容。它不接受外部指定的进程号，不查找已有客户端或尝试登录。此接口供原生后端集成，独立于节点服务是否启用。仅有这项验证不会让 `compiled.native_ipc` 变为可用。

- Linux 和 macOS 使用绑定到本机地址的 Unix 流套接字，核对内核提供的对端信息。对端关闭写端也会拒绝，单独关闭读端可能无法检测。
- Windows 要求父进程持有自己创建、独占的单实例可读命名管道服务端。创建时必须使用 `FILE_FLAG_FIRST_PIPE_INSTANCE` 和 `PIPE_REJECT_REMOTE_CLIENTS`。调用者负责限制本机连接。验证时核对管道方向、父子进程号和进程所属用户。

结果仅反映检查时观察到的连接，不能排除稍后退出、断开或转交。不要在检查期间复用服务端。每次接收新连接均需重新核对，业务授权仍由宿主处理。

可用 `cargo test --locked --offline -p agentdrome-platform peer::` 运行隔离回归。测试只启动临时子进程，还检查错误对端、退出和断连。Linux 上已验证 Unix 流的行为。Windows GNU 构建在隔离 Wine 10 中运行过父子进程和管道测试，尚需在 Windows 上复核。macOS 只完成交叉编译检查。

## 分开记录构建与运行

从仓库或独立源码包根目录运行。需要 Python 3.10 以上、与工作区兼容的 Rust、已缓存的锁文件依赖及所选目标标准库。工作区完整检查还依赖能编译目标 C 代码的工具链。脚本使用 `--offline --locked`，不会安装编译器、下载 SDK 或执行交叉生成的二进制文件。

```sh
python3 -B scripts/check-platforms graph
python3 -B scripts/check-platforms check --target x86_64-pc-windows-msvc
python3 -B scripts/check-platforms build --target aarch64-apple-darwin --libraries
python3 -B scripts/check-platforms build --target x86_64-pc-windows-gnu
```

- `graph` 默认解析 Windows MSVC x64 和 macOS ARM64 的依赖图，检查平台库的直接依赖和非 Linux 适配器的隔离。该阶段不编译目标代码。
- `check` 执行指定目标的 `cargo check --workspace --all-targets`，覆盖测试代码的类型检查。`--rust-only` 限定无目标 C 工具链也能检查的子集，结果会显示受限范围。
- `build` 先检查，再链接全部二进制并核对每个 Cargo 产物的 PE32+ 或 Mach-O 文件头及处理器类型。`--libraries` 只构建并核实工作区 Rust 库。`--rust-only` 也只构建所选包的库。
- `smoke` 需要在对应真实系统上明确传入可信的本机程序，并保留同目录下已编译的插件。它使用临时目录和合成环境，核对目录优先级、旧目录冲突、命令拒绝、原生适配器声明和文件未被改写。会话阅读、迁移、MCP、资源、项目和额外采集器在 Linux 上须能返回清单，在其他平台上须退出且标准输出为空。此步骤不会登录客户端或采集真实数据。

本轮在 Linux 隔离环境中用 Rust 1.97.1 验证了以下范围。Windows GNU 使用 MinGW 和 Rust 随附的 LLD。MSVC 目标使用 Clang 的 MSVC 目标与 Windows 兼容头文件，macOS 目标使用 Zig 的 Darwin 头文件。Zig 0.15.2 的归档按[官方索引](https://ziglang.org/download/index.json)核对摘要。兼容头文件不能替代原厂 SDK 的最终验收。

| 目标 | 已验证 | 仍需验证 |
| --- | --- | --- |
| `x86_64-pc-windows-gnu` | 全工作区检查、二进制链接与 PE32+ x64 文件头 | Windows 本机运行及原生依赖 |
| `x86_64-pc-windows-msvc` | 全工作区检查与 Rust 库编译 | 具备 `kernel32.lib` 等库的 Windows SDK、Visual Studio 链接和本机运行 |
| `aarch64-apple-darwin` | 全工作区检查与 Rust 库编译 | 包含 `libiconv` 和系统框架的完整 macOS SDK、链接和本机运行 |

## 构建只读诊断包

需要在尚未部署节点的机器上先检查目录时，可以单独构建诊断 CLI。选择一个已有完整目标工具链的非 Linux 目标。命令只生成本地产物，默认写入 `dist`。也可用 `--output-dir` 指定其他目录。

```sh
python3 -B scripts/check-platforms diagnostics --target x86_64-pc-windows-gnu
```

脚本构建 release 宿主，核对可执行文件格式、架构及开发路径，打包后逐项回读。Windows 为 ZIP，macOS 为 tar.gz。包内只有宿主、`README.zh-CN.md` 和 `SHA256SUMS`，没有插件、网页登录页或系统运行库。完整的 `smoke` 仍需同架构的全套开发构建。

诊断包未附发布者签名。用可信渠道独立核对压缩包摘要，解压到新的空目录，以普通用户运行。若系统拒绝执行，请按组织要求使用已核验的本机构建，保留现有系统保护。Windows PowerShell 下可核对包内清单并选择一个测试目录。

```powershell
Get-Content .\SHA256SUMS
Get-FileHash -Algorithm SHA256 -Path .\agentdrome.exe, .\README.zh-CN.md
.\agentdrome.exe --version
.\agentdrome.exe --json platform --inspect-state --home "$PWD\diagnostic-test"
```

`host` 显示 `unsupported_platform` 属于预期行为。该命令不会创建示例目录。输出可能包含本机路径，分享前请遮盖账号名称和目录。

## 实机验收路径

在独立系统用户和测试目录中使用目标系统的原生编译器、SDK 和相同架构的 Python。Windows x64 的开发者终端可执行以下命令。

```powershell
py -3 -B scripts/check-platforms build --target x86_64-pc-windows-msvc
cargo test --locked --offline --target x86_64-pc-windows-msvc -p agentdrome-platform -p agentdrome-agent-adapter
py -3 -B scripts/check-platforms smoke --bin .\target\x86_64-pc-windows-msvc\debug\agentdrome.exe
```

在 Apple Silicon 上执行以下命令。Intel Mac 改用 `x86_64-apple-darwin`。

```sh
python3 -B scripts/check-platforms build --target aarch64-apple-darwin
cargo test --locked --offline --target aarch64-apple-darwin -p agentdrome-platform -p agentdrome-agent-adapter
python3 -B scripts/check-platforms smoke --bin target/aarch64-apple-darwin/debug/agentdrome
```

后续每个平台开放节点功能前，分别保留系统版本、架构、应用版本、构建摘要和以下用例结果。记录中去掉账号、目录、令牌和原始对话。

| 验收项 | 实机需证明的行为 |
| --- | --- |
| 私有状态与凭据 | Windows 实机核对目录属主分别是当前用户、其他用户或组，以及无法读取属主的情况。另验目录 ACL 和重解析点。macOS 核实所属用户、权限和链接。系统凭据后端可用、拒绝访问和锁定时均有明确结果，无明文后备。 |
| 进程、IPC 和服务 | 分离测试用户与其他用户的同名进程，检查通信对端和实例归属。启停、重复启动、进程退出、重启和卸载只影响目标实例。 |
| 登录和额度 | 独立测试账号完成登录、到期与退出。核对原生身份、额度范围、旧观测和失败原因。未授权时不得发起模型请求。 |
| 日志与断线恢复 | 用合成会话覆盖日志滚动、采集中断、离线重启、再上线和重复投递。按稳定 ID 核对记录与金额。 |
| 迁移和升级 | 旧目录与新目录同时存在时要求明确选择。停机备份、失败回滚和服务更新均在副本中演练，核实保留身份、插件授权和账本。 |

## 检查目标目录

在目标机器上执行 `agentdrome platform --inspect-state`，可追加 `--home` 指定绝对路径。检查沿用默认目录和旧状态冲突规则。旧位置任一级目录是链接、重解析点或无法确认时，自动选择会停止。用 `--home` 明确选择时只检查指定目录。省略 `--inspect-state` 时不会检查候选新目录。

检查逐级读取目录元数据，不列出文件，不读取数据库或登录内容，不创建目录或调整权限。根目录和盘符不计入深度，允许 1 至 64 个名称组件。拒绝相对路径、父目录跳转和以双斜杠开头的路径。Windows 仅接受本机盘符的绝对路径，拒绝 UNC、设备路径、命名数据流、映射网络盘和类型不明的驱动器。

在 Windows 显式使用 `--inspect-state` 并通过 `--home` 或 `AGENTDROME_HOME` 选择现有目录时，程序只请求末级目录的读取属性和读取安全描述符权限。在同一目录句柄上复核类型和重解析点，用 [GetSecurityInfo](https://learn.microsoft.com/en-us/windows/win32/api/aclapi/nf-aclapi-getsecurityinfo) 一次取得属主和自主访问控制列表（DACL）。属主与[当前进程令牌的用户](https://learn.microsoft.com/en-us/windows/win32/api/securitybaseapi/nf-securitybaseapi-gettokeninformation) 相同时才分析 DACL。默认位置和旧位置的自动探测不查询属主或 DACL。程序不查询账户名称，不输出 SID 或规则内容，原有本机路径仍可能包含用户名。

先查 `state.status`。目录选择失败会返回 `blocked` 和 `message`，不会继续检查。已选择目录的检查结果在 `state.inspection.status`。

| 检查结果 | 含义 |
| --- | --- |
| `missing` | 发现缺失组件，未测试能否创建 |
| `owner_mode_match` | Linux 的末级目录归当前有效用户所有，权限位为 0700 |
| `owner_mode_match_acl_unverified` | macOS 的末级目录归当前有效用户所有，权限位为 0700，扩展 ACL 未核实，仍为 `blocked` |
| `ancestor_owner_mismatch` | macOS 指定路径的祖先目录归当前有效用户和 root 以外的用户所有 |
| `ancestor_mode_mismatch` | macOS 指定路径的祖先目录设有组写入位或其他用户写入位 |
| `owner_match_dacl_unrestricted` | Windows 末级目录属主匹配，缺少 DACL 或 DACL 指针为 NULL，DACL 未限制访问 |
| `owner_match_dacl_empty` | 属主匹配，DACL 存在且条目数为零，没有通过它授予任何权限 |
| `owner_match_dacl_other_grant` | 属主匹配，普通允许条目中有受托方超出当前用户和 SYSTEM 范围，可能包含管理员组 |
| `owner_match_dacl_limited` | 属主匹配，普通允许条目只授予当前用户或 SYSTEM，且包含当前用户。未确认权限足以使用目录 |
| `owner_match_acl_unverified` | 属主匹配，DACL 无法可靠分类，例如包含拒绝、条件、对象专用或只供子项继承的条目 |
| `owner_mismatch`、`mode_mismatch` | 属主与当前用户不同，或 Unix 权限与上述条件不符。Windows 中的组属主也无法匹配个人 SID |
| `permissions_unverified` | 已找到目录，但没有检查属主或无法确认权限。Windows 无法读取或核实属主时也返回此值 |
| `link_or_reparse_point`、`not_directory`、`inaccessible` | 遇到链接或重解析点、非目录、元数据读取失败，已停止向下检查 |
| `unsupported_path`、`too_deep` | 不支持的路径或目录层数超限 |

上述四种 `owner_match_dacl_*` 结果的 `acl_checked` 为 `true`，表示完成了末级目录的 DACL 分类。[NULL DACL 与空 DACL 的含义不同](https://learn.microsoft.com/en-us/windows/win32/secauthz/null-dacls-and-empty-dacls)。程序只识别适用于该目录的普通允许条目，不展开组成员，不检查祖先目录或子项的 DACL，也不推断将来的继承结果或任何账户的实际有效权限。

只有 `missing` 和 `owner_mode_match` 保留 `candidate`，其余返回 `blocked`。逐级采样无法保证目录在检查期间保持不变，也不能仅凭 Unix 路径判断底层是否挂载了网络文件系统。请使用已知的本机目录。检查结果只用于排查，不授予权限，也不改变 `host` 或启动条件。

### macOS 的目录元数据

`--inspect-state` 配合 `--home` 或 `AGENTDROME_HOME` 显式选择路径时，从根目录下的第一个名称起逐级检查。祖先目录可由 root 或当前有效用户持有。只要组或其他用户的写入位已设置，检查就停在该处，即使设置了粘滞位也一样。这样能在访问下一级之前报告共享目录，目标尚未创建时也会生效。默认目录选择和旧状态探测仍按原有规则处理。

无论显式选择还是使用默认位置，只要发现末级目录，都要单独核对它的属主和权限位。macOS 不读取扩展 ACL，始终返回 `acl_checked: false`，即使权限位为 0700 也无法确认访问范围。遇到链接会停止，无法读取元数据时返回 `inaccessible`。检查不会枚举子目录或修改权限。

在 macOS 上运行 `scripts/check-platforms smoke` 时，请将 `TMPDIR` 指向祖先目录也符合上述条件的本机临时目录。合成用例覆盖共享祖先、链接和权限位。仍需在 macOS 实机上复核带扩展 ACL 的目录。
