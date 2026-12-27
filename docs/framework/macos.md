# macOS 节点与桌面摘要

请用 `agentdrome platform --json` 核对当前程序开放的能力。诊断包仅用于检查，不能启动服务或管理账号。其他平台的路径、旧目录选择和构建范围见[平台说明](platforms.md)。

## 数据目录

默认候选路径为 `$HOME/Library/Application Support/Agentdrome`。宿主与账号插件都需要私有目录。旧目录冲突时先保留原数据，再用 `--home` 显式指定预期位置。

- 目录必须是本机绝对路径，最多 64 层。拒绝父级跳转、符号链接、非目录和共享写入的父级，包括设置了粘滞位的临时目录。父级所有者必须是 root 或当前用户。
- 平台库逐级打开目录描述符，在同一描述符上检查所有者、模式及扩展 ACL。新目录使用 `0700`，已有数据目录也须为当前用户所有并使用 `0700`。仅含拒绝项的 ACL 可以保留，任何允许项或无法读取的 ACL 都会阻止使用。不会为通过检查而改写已有权限。
- `platform --inspect-state` 是只读诊断。它报告路径和权限位的采样结果，不能代替实际打开目录时的检查。系统常见的 `/tmp`、`/var` 路径可能经过软链接，建议在个人主目录下创建独立目录。

## Keychain

账号插件只管理用户明确录入的 API Key 对应的本机主密钥。Codex 和 AGY 仍在原生客户端登录。插件不查询原生客户端的钥匙串项目。

1. 首次需要账号库时，插件在当前用户域的默认钥匙串创建随机 32 字节主密钥。账号库独立使用服务名 `org.agentdrome.accounts.vault.v1` 和由随机 ID、账号目录规范路径摘要组成的项目名。插件使用 [Apple SecItem 接口](https://developer.apple.com/documentation/technotes/tn3137-on-mac-keychains) 和文件型用户钥匙串，不请求跨设备同步。读、写和清理各自限定到同一钥匙串。
2. 新建后用原有加密格式做一次回读核对。只有核对通过才以不可覆盖的方式发布 `vault.key`。文件仅含版本标识和随机 ID，须为当前用户所有的 `0600` 普通文件，不能有其他硬链接。创建过程中意外断电可能留下孤立的钥匙串项目。
3. 钥匙串锁定、访问被拒绝、项目丢失、目录被移动或引用文件损坏时，账号操作会失败。后台插件不弹窗，不自动重建缺失的项目，不改写旧裸密钥文件，也不使用 `AGENTDROME_VAULT_KEY_FILE` 回退。请在登录会话中核对钥匙串解锁状态和应用访问权限。签名、程序路径或发布者变化可能影响系统授权，升级前保留原版并验证可回读。
4. 复制数据库和 `vault.key` 无法迁移主密钥。原地恢复需要匹配的用户钥匙串、原有账号目录路径、数据库和引用文件。向另一实现或另一目录迁移时，使用[账号目录交接](account-transfer.md)导出公开资料，目标账号库创建独立密钥，逐个补录 API Key。不要先删除原数据库、引用文件或钥匙串项目。

## 隔离测试

普通 Rust 单元测试只使用内存模拟的钥匙串，覆盖拒绝访问、交接、标记损坏、错配、并发创建失败和原数据保留。系统接口需在 macOS 上独立验证。下面的显式测试会在一次性 runner 上创建、锁定并删除一个独立测试钥匙串，不选择默认用户钥匙串。系统可能在测试期间把新建钥匙串加入当前搜索列表。请在一次性测试账号下运行，使用私有目录作为 `TMPDIR`。

```sh
export TMPDIR="$(mktemp -d "$HOME/agentdrome-test.XXXXXXXX")"
cargo test --locked -p agentdrome-platform -p agentdrome-accounts --lib
cargo test --locked -p agentdrome-accounts --lib isolated_keychain_roundtrip -- --ignored --test-threads=1
```

上述检查不包含真实用户的默认钥匙串访问策略、真实客户端登录或升级后代码签名连续性。

## 当前用户的 LaunchAgent

完整的 macOS 节点包附带 `scripts/macos-service`，依赖 Python 3.10 或更新版本。请在已登录的普通用户桌面会话使用。工具只管理当前 GUI 域中与所选节点目录对应的一个 [LaunchAgent](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html)。它不操作系统级守护进程、其他用户、原生客户端或其他发布者的任务。宿主报告里的 `compiled.user_service` 仅说明 Rust 内置服务管理器的可用性。

在解压前运行 `umask 077`，将已核验的完整发行包解压到用户主目录中独立且长期保留的位置。程序和数据目录不能互相嵌套。由可信渠道独立核对压缩包及 `SHA256SUMS` 自身的 SHA-256。后者可对照构建产物 `*.manifest.sha256`。以下例子将 `PACKAGE` 设为解压后的目录。数据目录必须已经用这个平台的完整节点包初始化。新建测试节点时请先确认目录从未使用。

```sh
umask 077
PACKAGE="$HOME/Applications/agentdrome-current"
STATE="$HOME/Library/Application Support/Agentdrome-Lab"
PIN='<初始发行包内 SHA256SUMS 文件的 SHA-256>'
SERVICE="$PACKAGE/scripts/macos-service"
(cd "$PACKAGE" && shasum -a 256 -c SHA256SUMS)
"$PACKAGE/agentdrome" --home "$STATE" init --role standalone --name Studio
python3 -I -B "$SERVICE" status --home "$STATE"
python3 -I -B "$SERVICE" install --home "$STATE" --release "$PACKAGE" --sha256 "$PIN" --port 7840
```

**每个修改命令默认只预览。核对 `home`、`state`、`next` 和发行摘要后，在相同命令后加 `--apply --expect '<本次 plan_sha256>'`。** 不同动作或不同预览的确认值不可混用。安装中心节点时可在 `install` 同时传 `--peer-listen 127.0.0.1:7841`，或明确指定当前设备的 IP 和端口。IPv6 写成 `[::1]:7841`。此参数会为中心开启节点连接监听。控制台仍只监听本机。

| 命令 | 确认后产生的效果 |
| --- | --- |
| `install` | 写入 `~/Library/LaunchAgents/org.agentdrome.node.<目录标识>.plist`。默认不运行，也不在登录时启动。 |
| `start`、`restart` | 装入已核对的任务，检查运行状态及新发布的本机端点。请另用同一数据目录的 `agentdrome status` 确认业务状态。 |
| `enable`、`disable` | 更改下次登录时是否启动，不立即干预正在运行的任务。系统的后台项目禁用设置仍然生效。 |
| `stop` | 卸载这个任务，保留登录设置与节点数据。 |
| `uninstall` | 仅在关闭登录启动且已卸载任务时移除这个生成的 plist。不会删除程序、账号库或节点数据。 |

工具会核对当前任务的来源、可执行程序和参数。若 `launchctl print` 输出格式无法识别、任务属性已改动、出现同名外部任务或没有 GUI 会话，会停止操作。服务操作失败时先重新执行 `status`。例如重启过程中发现新版程序不可用，服务可能已停止。不要假定它一定仍在运行。

## 停机更新与回退

1. 先预览并分别确认 `disable` 和 `stop`，确认任务状态为 `unloaded`。停止手工启动的节点。单独备份完整节点目录及相应的用户钥匙串，验证备份可用。备份与恢复由你自己的停机流程完成。
2. 将目标发行包解压到另一个目录，保留原目录不变。预览并确认 `switch`。要求所有旧程序仍在新包中，目标版本不低于当前版本。相同版本号的不同构建按清单摘要区分。当前包的副本不能用于切换，返回上一个包必须使用 `rollback`。工具独占本机运行锁，核对清单和停机数据摘要，切换应用路径及同包网页目录，保留节点路径、端口和监听参数。完成时仍处于停机状态。
3. 确认 `start`，手动核对节点身份、原有账号与密钥是否可读、插件、账本、待上传记录和网页。最后按需确认 `enable`，恢复下次登录时启动。
4. 只保留上次 `switch` 的回退依据。在停机且关闭登录启动的情况下，`rollback` 要求上个发行包的原始清单摘要以及切换时完全一致的数据。若新版本已写入，先封存当前数据和新增批次，在原路径恢复匹配的停机备份，再核对并确认回退。不要让旧程序直接处理新版写入后的数据。回退后仍需单独预览和确认启动。

```sh
python3 -I -B "$SERVICE" switch --home "$STATE" --release "$HOME/Applications/agentdrome-next" \
  --sha256 '<新版 SHA256SUMS 文件的 SHA-256>'
python3 -I -B "$SERVICE" rollback --home "$STATE" --sha256 "$PIN"
```

`python3 -I -B tests/framework/macos/service.py -v` 在临时目录模拟服务管理器。用例覆盖带空格和中文的路径、启动时的新端点、预览失效、服务归属、文件与权限变化、升级和回退。它不操作本机的 launchd。登录后自动启动、系统后台项目审批以及原生签名更新仍需在实际桌面会话核对。

## 菜单栏与本次运行的提醒

从[独立桌面包](desktop.md)解压目录执行下面的命令。完整节点包可在其 `apps/desktop` 目录执行相同命令。使用带 Aqua Tk 的 Python 3.10 或更新版本。共享摘要仅需地址和临时摘要码，请在连接窗口输入。

```sh
python3 -I -B ./agentdrome_taskbar.py --tray
```

- 顶部菜单栏的 **AD** 入口可显示小窗、刷新摘要、退出小窗。菜单只显示连接状态。小窗仍可查看用量。仅连接本机且摘要可读时可打开本机看板。共享摘要没有看板入口。
- 点窗口的关闭按钮会隐藏小窗。用菜单中的「显示摘要」或单击 Dock 中的应用图标恢复。菜单栏拥挤时，系统[可能临时隐藏入口](https://developer.apple.com/documentation/appkit/nsstatusitem/isvisible)。如果无法使用菜单栏，会保留普通小窗和原来的关闭行为。退出小窗不会停止节点。
- 需要提醒时在命令末尾加 `--notify`。仅限本次运行。摘要断连、摘要或授权过期分别提醒一次，恢复连接后再次出现才重新提醒。系统通过 [AppleScript 通知](https://developer.apple.com/library/archive/documentation/LanguagesUtilities/Conceptual/MacAutomationScriptingGuide/DisplayNotifications.html)接收固定文字，没有账号、节点、地址、用量或访问码。是否显示由 macOS 通知设置决定。通知命令失败或超时后，小窗仍能继续刷新。

研发检查可运行 `python3 -I -B tests/framework/macos/desktop.py -v`。模拟菜单和通知验证了动作、状态过期、关闭与重新连接时的清理。macOS 还检查 AppKit 接口及 Foundation 中的动作队列。这些测试不会在用户桌面创建真实状态项或发送系统通知。菜单栏点击、Dock 恢复和系统通知投递仍需在登录后的桌面实测。
