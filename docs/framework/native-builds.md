# Windows 与 macOS 自动构建

GitHub Actions 的 `Windows and macOS native builds` 在 `ci/agentdrome-native` 或 `main` 收到推送后运行。工作流进入默认分支后，也可以从 Actions 页选择分支并手动运行。每个分支只保留最近一次进行中的构建。工作流只申请仓库内容的读取权限，不配置项目密钥，不创建 Release，也不部署服务。

| [运行器](https://docs.github.com/en/actions/reference/runners/github-hosted-runners) | 目标 | 产物 |
| --- | --- | --- |
| `windows-2025` | `x86_64-pc-windows-msvc` | 诊断 CLI ZIP 与 SHA-256 |
| `macos-15` | `aarch64-apple-darwin` | 诊断 CLI tar.gz 与 SHA-256 |

在对应提交的运行详情页下载带目标名称和完整提交 ID 的 Artifact，保留 14 天。先解开 GitHub 的外层归档，再核对内部压缩包的同名 `.sha256`，最后按[平台诊断](platforms.md)核对包内清单。程序未签名。当前仅供诊断，不能接管节点。

同一运行器还会单独检查[桌面摘要](desktop.md)的回环读取、内容约束、过期和撤销，随后产出 `agentdrome-desktop` ZIP 与 SHA-256。无需安装 WSL 或启动节点服务。使用小窗时需要带 Tcl/Tk 的 Python。桌面压缩包在节点编译前单独上传，出现桌面产物不代表后续原生节点阶段通过。

## 运行范围

1. 选择当前平台的 stable Rust、Python 3.13 和本机系统工具链。使用 `cargo fetch --locked --target <目标>` 取得锁定依赖，之后的 Cargo 命令均离线。
2. 通过 `scripts/check-platforms build` 检查全工作区，包括测试代码，链接默认启用的二进制目标，逐个核对可执行文件格式与架构。
3. 运行平台、账号与适配器库单元测试，随后通过 `scripts/check-platforms smoke` 在临时目录运行同一构建的 CLI 与插件。测试使用合成数据，无须原生客户端或真实账号。macOS 还会单独创建和删除临时钥匙串，检查读写与锁定后的拒绝。该项要求恰好一项测试通过，筛选结果为空时也会失败。
4. 运行两个打包格式的失败保护测试。再用 `scripts/check-platforms diagnostics --target <目标> --output-dir dist/native --smoke` 单独构建 release 诊断程序。脚本从归档回读程序，在当前系统验证目录选择、只读检查和节点命令限制。任一步失败都不会上传该平台的压缩包。

两台运行器互不阻塞。一个平台的通过结果只覆盖该平台的测试，不代表另一个平台，也不能证明真实客户端登录、服务升级或断线恢复已经可用。本机复现步骤见[平台诊断](platforms.md)。在 macOS 选择祖先目录没有组写或其他用户写权限的独立临时目录，避免 `/tmp` 等共享位置影响目录检查。
