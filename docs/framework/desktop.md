# 桌面摘要与 Windows 任务栏小窗

Linux 桌面窗口显示今天的会话用量、费用、自动采集设置、近期任务状态和配对节点在线数。在窗口或托盘里可以刷新摘要、打开用量看板和采集设置。Windows 可选用下文的 WSL 只读小窗。退出任一视图都不会停用宿主、改变采集计划或影响账本。

## Linux 桌面

先在对应机器上运行 [Agentdrome 宿主](quickstart.md)。在发行包根目录执行下列命令。脚本默认使用发行包中的 `agentdrome`，在源码树中使用 `target/debug/agentdrome`。

```sh
./apps/desktop/agentdrome-desktop
./apps/desktop/agentdrome-desktop --tray --notify --interval 60
./apps/desktop/agentdrome-desktop --once
```

每条命令是独立的用法。可用 `--bin /path/to/agentdrome` 指定可信的可执行文件，`--home /path/to/state` 应与运行中的宿主一致。省略目录时依次使用 `AGENTDROME_HOME`、绝对路径 `XDG_STATE_HOME` 下的 `agentdrome`、`~/.local/state/agentdrome`。

- 图形窗口需要 Linux、系统 `/usr/bin/python3` 3.10 或更新版本、PyGObject、GTK 3 和 Gio。无需安装 Python 网络依赖。托盘和通知还需要可用的桌面会话总线。
- `--once` 只用 Python 标准库，输出一条 JSON 后退出，不连接桌面。成功拿到快照时退出码为 0，`online` 表示各项均可读，`partial` 表示部分字段不可用。断连、授权变化或控制台响应无效时退出码为 1，相应状态为 `offline`、`expired` 或 `invalid`。选项错误、找不到程序或缺少图形环境时返回 2。不可用的分项为 `null`，不要当成零。
- 窗口默认每 60 秒刷新一次。可将 `--interval` 设为 15 至 3600 秒。刷新只读取本机已有的数据，不启动服务、扫描日志、查询实时配额、连接配对节点或执行模型请求。上次读取尚未完成时不会叠加请求。
- 窗口按本地日历检查日期变化。跨天后清空上日用量，待当前读取结束再刷新，无需等到下个定时间隔。若 `--once` 在读取期间跨天，返回 `partial` 且 `usage` 为 `null`，可重新查询当天用量。
- `--tray` 请求注册 StatusNotifierItem 和 D-Bus 菜单。托盘可用时，关闭窗口仅隐藏它，点击图标或选择「显示摘要」可重新打开。若桌面没有此协议的宿主，窗口会提示关闭后退出。托盘在窗口隐藏期间消失时，窗口会重新显示。
- 通知默认关闭。勾选「本次运行允许桌面通知」或使用 `--notify` 只授权本次进程。启用时已有的异常也会提醒。服务不可用、定时采集失败或部分完成、节点离线，分别按类别提醒一次。明确恢复后再次发生才会重新提醒。桌面总线只收到通用提示，不含账号、节点名、访问令牌、用量或会话内容。系统通知服务拒绝请求时会关闭本次通知并显示提示。

## 快捷操作

| 快捷键 | 操作 |
| --- | --- |
| Ctrl+R 或 F5 | 刷新本机摘要 |
| Ctrl+U | 打开「用量与配额」 |
| Ctrl+, | 打开「本机设置」 |
| Ctrl+Q | 退出桌面壳，保留后台服务 |

打开网页前会重新核对本机服务。浏览器只收到 `http://127.0.0.1:端口/#usage` 或 `#settings` 页面地址。首次登录或宿主重启后，若浏览器要求授权，请在本机终端运行 `./agentdrome ui`，按提示在浏览器中完成登录。使用自定义状态目录时请给该命令传入相同的 `--home`。不要分享私有链接。

## 数据范围

每次刷新只在内存中短暂使用 `agentdrome ui` 给出的 Web 访问码。客户端直连字面地址 `127.0.0.1`，不使用环境代理、不跟随重定向。不会把令牌传给浏览器启动器、托盘、通知或命令行参数。摘要、通知偏好和历史均不写入磁盘。

- 从 `GET /api/v1/snapshot` 读取本机身份、配对节点在线情况和可用能力。遇到冲突、缺少本机筛选能力或账本绑定变化时，摘要显示不可用，不自动切换账本。
- 通过 `POST /api/v1/invoke` 调用已选定的只读 `telemetry.summary`，只查本机来源和会话通道，含导入记录。时间范围按本地日历从今天零时到次日零时，右端不含。中心也不合并其他节点和网关计量。核对时，请在 Web 选择「今天」、本机来源和「本地会话与导入」。
- 新输入、输出、缓存读取与缓存写入互不重叠。缺少计量的请求不计入已知 Token 数。当日无记录时费用显示「暂无记录」。有记录时分别展示已记录费用、估算费用和费用未知的数量。已知的零金额显示为 `$0`，费用全部未知时不显示金额。命令行摘要保留美元十进制字符串的完整精度。
- 当天含 Grok Build 轮次汇总时，两个窗口都显示计量条数和其中的汇总条数。`--once` 的 `usage.prompt_model_groups` 只在有这类汇总时出现，已包含在 `usage.requests` 中。每个「提示词 × 模型」计一条，可能包含多次调用。旧代理明细如与汇总重叠，请在用量看板核对来源。
- `POST /api/v1/local` 只查询 `collection` 和 `jobs`。自动采集使用当前实际生效的计划。最近成功时间是各应用的定时用量及配额任务中最近一次成功，当前失败、部分完成、执行中或状态不明会单独标注。手动采集不属于这份任务状态。
- 断连后清空窗口内的旧值，下一次刷新重新核实。桌面壳不需要后台常驻浏览器。Web 端的[通知偏好](../../apps/web/README.md)与桌面壳互相独立，分别开启可能收到两份提醒。

## Windows 任务栏小窗（WSL，实验性）

小窗用于查看本机已有的 WSL Linux 节点。需要 Windows 上带 Tcl/Tk 的 64 位 Python 3.10 或更新版本，以及 WSL 内已安装的 Linux 发行包、系统 Python 3.10 或更新版本和已运行的宿主。**打开窗口和每次刷新都可能唤起指定 WSL 发行版**，包括该发行版自身配置的开机任务。小窗不会安装、启动或停止 Agentdrome 服务，也不会自动查找发行版。当前没有 Windows 原生节点。

先在 WSL 中核对发行包并运行一次 Linux 摘要。示例假设可信发行目录为 `/opt/agentdrome`，宿主使用 Linux 账号的默认数据目录。

```sh
/opt/agentdrome/apps/desktop/agentdrome-desktop --once
```

将同版发行包的 `apps/desktop` 目录完整复制到 Windows 本地。在该目录打开 PowerShell，替换发行版名和 Linux 发行目录。

```powershell
py -3 -I .\agentdrome_taskbar.py --distribution Ubuntu-24.04 --release /opt/agentdrome
```

- 使用自定义数据目录时，给两端命令都加同一个 Linux 参数，例如 `--home /home/demo/.local/state/agentdrome`。路径必须是 Linux 绝对路径。发行版名支持英文字母、数字、空格、点、下划线和连字符，首字符为字母或数字。含空格的参数请加引号。
- 窗口标题展示今日请求次数或计量条数与最近采集状态，任务栏缩略图沿用窗口内容。能否展示标题、缩略图及其刷新时机取决于 Windows 的任务栏设置。用量和费用可能在共享屏幕时可见。日期范围按 WSL 的本地日历计算，更新时间和最近成功时间按 Windows 本地时间显示。
- 默认每 60 秒刷新，可设 `--interval 15` 至 `--interval 60`。F5 或 Ctrl+R 刷新，关闭窗口或 Ctrl+Q 退出。正在读取时不会再次启动助手。退出只结束小窗及其当前读取，不关闭发行版或中断采集。
- 每次读取只使用系统目录下的 `wsl.exe`，通过 `--distribution`、`--exec` 直接运行所选发行包中的 `apps/desktop/agentdrome-desktop --once`，并固定使用同一目录的 `agentdrome`。Windows 端不运行 shell、不转发 WSLENV、不接收控制台令牌，不连接远端或写入数据。只接收最多 4 KiB 的单行摘要，忽略标准错误。
- 服务离线、读取超过 20 秒、授权失效、报文异常时清空数值，缺失分项显示为未知或破折号。摘要超过 90 秒、检查时间超前 Windows 时钟 5 秒以上，或 Windows 当前时刻不在摘要给出的 WSL 当日范围内时，窗口会显示过期。请核对两端时钟和发行版本，再手动刷新。

## 验证范围

源码树执行 `cargo build --offline --locked --workspace` 后运行 `python3 -B tests/framework/desktop.py -v`。临时宿主使用合成数据。安装了系统 GTK 3、`dbus-run-session`、`xvfb-run`、Xvfb 和 xauth 时，测试还会在专用虚拟显示器和私有总线上模拟托盘宿主与通知接收端，不打开真实浏览器、不向用户桌面发送通知。缺少这些可选依赖时只跳过该图形用例。

运行 `python3 -B tests/framework/taskbar.py -v` 验证任务栏小窗。测试使用模拟的 WSL 参数传输、隔离的 Linux 宿主和实际摘要助手。安装 Tk 和 Xvfb 后还会检查窗口清空与退出。没有调用真实 Windows 或 WSL。

验证限 Linux。不同桌面环境是否显示托盘和通知取决于本机组件与用户设置。Windows 任务栏和 WSL 实机、macOS 菜单栏及真实桌面环境尚未验收。
