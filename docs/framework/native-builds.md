# Windows 与 macOS 自动构建

GitHub Actions 的 `Windows and macOS native builds` 在 `ci/agentdrome-native` 或 `main` 收到推送后运行。工作流进入默认分支后，也可以从 Actions 页选择分支并手动运行。每个分支只保留最近一次进行中的构建。工作流只申请仓库内容的读取权限，不配置项目密钥，不创建 Release，也不部署服务。

| [运行器](https://docs.github.com/en/actions/reference/runners/github-hosted-runners) | 目标 | 产物 |
| --- | --- | --- |
| `windows-2025` | `x86_64-pc-windows-msvc` | 原生节点 ZIP、只读诊断 ZIP、独立桌面 ZIP 与摘要 |
| `macos-15` | `aarch64-apple-darwin` | 原生节点 tar.gz、只读诊断 tar.gz、独立桌面 ZIP 与摘要 |

在对应提交的运行详情页下载带目标名称和完整提交 ID 的 Artifact，保留 14 天。先解开 GitHub 的外层归档，再核对内部压缩包的同名 `.sha256`，然后按包内 README 核对文件清单。程序未签名。试用宿主请选 `agentdrome-node`，`agentdrome-diagnostics` 只提供[平台诊断](platforms.md)，不能接管节点。

同一运行器还会单独检查[桌面摘要](desktop.md)的回环读取、内容约束、过期和撤销，随后产出 `agentdrome-desktop` ZIP 与 SHA-256。无需安装 WSL 或启动节点服务。使用小窗时需要带 Tcl/Tk 的 Python。桌面压缩包在节点编译前单独上传，出现桌面产物不代表后续原生节点阶段通过。

## 运行范围

1. 选择当前平台的 stable Rust、Python 3.13 和本机系统工具链。使用 `cargo fetch --locked --target <目标>` 取得锁定依赖，之后的 Cargo 命令均离线。
2. 通过 `scripts/check-platforms check` 检查全工作区，包括测试代码。
3. 运行平台、账号与适配器库单元测试、Codex 和 Antigravity 的 `portable` 集成测试，以及模拟服务管理测试。两平台都用六个独立连接并发写入用量和配额，核对新账本首次入账、再次打开和重复投递。macOS 还会单独创建和删除临时钥匙串，检查读写与锁定后的拒绝。并发账本和临时钥匙串分别要求恰好一项测试通过，筛选结果为空时也会失败。测试使用合成数据，无须原生客户端或真实账号。
4. 运行两个打包格式的失败保护测试。再用 `scripts/check-platforms diagnostics --target <目标> --output-dir dist/native --smoke` 单独构建 release 诊断程序。脚本从归档回读程序，在当前系统验证目录选择、只读检查和节点命令限制。未通过不上传诊断包。
5. 通过 `scripts/check-platforms package` 一次链接工作区默认的 release 二进制目标，逐个核对文件格式和目标架构。先用整套程序和插件运行平台测试，再打包包含默认实例适配器的节点。节点包的解压副本未通过实际运行检查时，不上传该节点包。CI 关闭跨模块链接优化以减少重复链接的构建开销。

解包验收还会把经过校验的发行包复制到临时用户目录，使用随包脚本预览安装，检查版本或清单、程序路径、数据目录和节点状态。Windows 需要 PowerShell 7 和系统 ScheduledTasks 模块，测试使用真实 NTFS 权限并查询临时节点对应的任务。macOS 使用临时主目录和真实文件权限，模拟 launchctl 报告任务尚未装入。两者均不会注册服务或更改登录项。

两台运行器互不阻塞。一个平台的通过结果只覆盖该平台的测试。临时节点会实际断开、重启和补传。登录、额度使用模拟客户端，服务升级使用模拟管理器，真实账号和开机登录项仍需在目标系统上分别确认。本机复现步骤见[平台诊断](platforms.md)。在 macOS 选择祖先目录没有组写或其他用户写权限的独立临时目录，避免 `/tmp` 等共享位置影响目录检查。

## 从完整源码打包节点

这条路径要求目标系统和工具链均为目标架构，且源码包含对应服务管理脚本与节点后端。脚本先用 Cargo 的当次构建结果挑选宿主和可用插件，再通过 Node.js 24 的 npm 安装锁定依赖并构建控制台。离线复现之前应先填充 Cargo、npm 缓存。Python 需要提供 `tarfile.data_filter`，建议使用 3.13。

在 Windows x64 开发者终端中执行以下命令。除 MSVC 和 Windows SDK，还需要 LLVM 的 clang-cl 位于 PATH。脚本仅在发行构建时为 aws-lc-sys 选择 clang-cl，映射 C 错误信息中的源码路径。Rust 仍使用 MSVC 目标，链接器只写入符号文件名。检测到原始构建目录的程序不会进入发行包。

```powershell
clang-cl --version
cargo fetch --locked --target x86_64-pc-windows-msvc
python -B scripts/check-platforms package --target x86_64-pc-windows-msvc --output-dir dist/native
```

在 Apple Silicon 主机的私有测试账户下执行以下命令。

```sh
umask 077
export TMPDIR="$(mktemp -d "$HOME/agentdrome.XXXXXXXX")"
cargo fetch --locked --target aarch64-apple-darwin
python3 -B scripts/check-platforms package --target aarch64-apple-darwin --output-dir dist/native
```

脚本检查各个二进制文件的格式、目标架构与构建目录残留，排除仅适用 Linux 的插件和示例程序。打包后分别校验并运行解压副本，覆盖前台宿主启动、静态网页与本机 API、桌面摘要、两种合成会话采集、中心离线时节点重启以及重新连接后的去重投递。全部验证通过后才把以下文件放入输出目录。

- `agentdrome-<版本>-<目标>.zip` 或 `.tar.gz`，包含主程序、插件、Web、桌面辅助脚本、用户服务管理脚本与使用说明。
- 追加 `.sha256` 的归档摘要，用于解压前校验归档。
- 追加 `.manifest.sha256` 的包内清单摘要，用于核对 `SHA256SUMS` 本身。升级时请从可信渠道独立获取该值。

解压后的节点还会核对 Codex 与 Antigravity 的插件清单。两个插件仅面向 `default` 实例，提供 `runtime.status`、`account.status`、`account.login`、`account.verify` 和 `quota.collect`。这些能力只在本机可见，已配对中心查询节点时不会收到这些能力。节点包不含托管实例程序。

验收时通过 Cargo 定位两份 `portable` 测试程序，复制到临时目录模拟客户端。先检查登录指引、登录状态和手动额度查询，确认全局调度没有替用户开启后台查询。随后逐个开启应用的额度采集，核对读数及重启后的账本，并检查取消授权后后台不能继续调用。测试程序和合成记录都不进入发行包。

只读诊断包使用 `diagnostics-only` 特性单独构建并运行，必须拒绝初始化节点。节点验收不访问真实原生客户端，也不操作系统的实际常驻服务或用户账号。
