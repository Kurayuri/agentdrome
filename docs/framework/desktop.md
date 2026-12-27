# 桌面摘要与跨平台小窗

在 Windows、macOS 或 Linux 上可单独安装只读小窗，查看中心或另一台机器的当日用量、费用和采集状态。查看端无需 WSL、宿主程序或控制台令牌。也可读取已运行的本机节点。退出小窗不会停止服务或影响采集。

## Windows 托盘和 macOS 菜单栏

在独立桌面包的解压目录或完整节点包的 `apps/desktop` 下执行。需要带 Tcl/Tk 的 Python 3.10 或更新版本。

```powershell
py -3 -I .\agentdrome_taskbar.py --tray
```

```sh
python3 -I ./agentdrome_taskbar.py --tray
```

选择「本机节点」并指定可信的本机程序，或按下文连接只读摘要。托盘注册成功后，关闭窗口会将其隐藏，可从[Windows 通知区域](windows-tray.md)或 [macOS 菜单栏](macos.md)恢复窗口、刷新或退出。只有本机连接可打开完整用量看板。小窗会先重新核对运行中的节点，再打开不含登录凭据的回环地址。浏览器可能需要单独登录。

加 `--notify` 可选择接收本次运行的通用断线提示。未加 `--tray` 时用普通小窗。状态栏不可用时保留普通窗口，按「退出」仅结束小窗。

已连接时点「连接」可以切换来源。取消或按 Esc 会保留当前连接，选择期间仍会检查原授权是否到期。小窗在本次运行中记住上一次选定的本机程序、数据目录和共享地址，临时摘要码需要重新输入。退出后不保存这些选择。

### 连接原生节点包中的试用节点

如果按节点包 `README.zh-CN.md` 启动了 `Agentdrome-Lab`，保留 `serve` 窗口，另开终端进入**完整节点包根目录**。先用第一行检查本机摘要，第二行直接打开本机托盘或菜单栏。只有要给其他查看端授权时才运行第三行。使用其他数据目录时，三行的 `--home` 都要改成与 `serve` 相同的绝对路径。

Windows PowerShell

```powershell
py -3 -I .\apps\desktop\agentdrome-desktop --home "$env:LOCALAPPDATA\Agentdrome-Lab" --once
py -3 -I .\apps\desktop\agentdrome-desktop --home "$env:LOCALAPPDATA\Agentdrome-Lab" --tray
py -3 -I .\apps\desktop\agentdrome-desktop --home "$env:LOCALAPPDATA\Agentdrome-Lab" --share 8765 --minutes 60
```

macOS

```sh
python3 -I ./apps/desktop/agentdrome-desktop --home "$HOME/Library/Application Support/Agentdrome-Lab" --once
python3 -I ./apps/desktop/agentdrome-desktop --home "$HOME/Library/Application Support/Agentdrome-Lab" --tray
python3 -I ./apps/desktop/agentdrome-desktop --home "$HOME/Library/Application Support/Agentdrome-Lab" --share 8765 --minutes 60
```

若已打开独立小窗，选「本机节点」，分别选择完整节点包中的 `agentdrome.exe` 或 `agentdrome` 以及上述数据目录。留空时会查找默认目录，可能找不到试用节点或连接到其他节点。完整节点入口 `agentdrome-desktop --help` 会列出分享选项。独立小窗只负责查看，连接本机或共享摘要均无需 WSL。

## 从 Windows 或 macOS 查看中心

### 第一步，在中心分享

先启动 [Agentdrome 宿主](quickstart.md)。如果已经在上一步开启分享，可直接使用该终端显示的临时摘要码。以下命令适用于 Linux 中心默认数据目录，在中心的发行包根目录打开交互终端，选择一条命令。保留这个终端，按 Ctrl+C 即可撤销本次分享。

```sh
# 仅此机器的会话用量
./apps/desktop/agentdrome-desktop --share 8765 --minutes 60

# 中心账本中所有来源的会话用量，含已离线节点过去投递的用量
./apps/desktop/agentdrome-desktop --share 8765 --minutes 60 --all-nodes
```

使用自定义数据目录时需追加 `--home /absolute/path`。摘要桥只监听 `127.0.0.1`，端口独立于 Web 服务。可用 `--share 0` 自动选择可用端口。默认分享 60 分钟，可选 1 至 1440 分钟。仅运行完整宿主的机器能分享。若是在 Windows 或 macOS 上分享，可分别用 `py -3 -I .\apps\desktop\agentdrome-desktop` 或 `python3 -I ./apps/desktop/agentdrome-desktop` 加相同选项。

终端会显示一条以 `ads1_` 开头的**临时摘要码**，仅交给受信任的查看者。持码者在过期前可重复查看用量、费用、采集计划、近期任务统计和配对节点在线数。不要录屏、转发终端日志或把摘要码写入脚本和命令行。分享程序拒绝将摘要码重定向到文件。

### 第二步，连接

如已有专用于该摘要桥的受信任 HTTPS 站点，可直接填入 `https://域名` 或 `https://域名:端口`。否则从查看端使用已有的 SSH 连接做一次本机转发。将 `user@host` 换成实际中心，最后一个端口与上一步一致。

```sh
ssh -N -L 127.0.0.1:18765:127.0.0.1:8765 user@host
```

保持连接，小窗使用 `http://127.0.0.1:18765`。仅接受该字面回环地址加显式端口的 HTTP。使用 HTTPS 时须通过系统证书与主机名核对。请只向受信任的摘要服务输入授权，避免将控制台端口暴露到外网。

### 第三步，打开小窗

从构建产物取得 `agentdrome-desktop-<版本>.zip`，核对外部摘要并完整解压。在源码树中也可以执行 `python3 -B apps/desktop/package_desktop.py --output-dir dist` 生成同一份包。需要带 Tcl/Tk 的 Python 3.10 或更新版本。Windows 可双击 `Agentdrome.pyw`，macOS 可在系统允许执行本地脚本时运行 `Agentdrome.command`，或从解压目录执行以下命令。

```powershell
py -3 -I .\agentdrome_taskbar.py
```

```sh
python3 -I ./agentdrome_taskbar.py
```

在「共享摘要」填写地址和临时摘要码。也可以用 `--server` 预填地址。仅在内存中使用摘要码，子进程通过匿名管道接收。选择「连接」可切换来源或续期。默认每 60 秒读取一次，可用 `--interval` 调整到 15 至 60 秒。按 F5 或 Ctrl+R 刷新，Ctrl+Q 退出。Windows 任务栏标题和缩略图可能显示用量，在共享屏幕时请留意。

- 标题「共享单机」仅包含分享机器自身的会话。「中心全部来源」包含中心账本上已接收的全部会话，不触发其他节点的扫描或补传。采集计划、近期任务和配对节点状态始终来自分享机器，不合并其他节点的任务。日期范围按来源机器的本地日历，更新时间和到期时间按查看机器的本地时钟显示。
- 同一分享桥的读取间隔至少为 2 秒。收到 HTTP 429 时，小窗显示「刷新限流」，等待 2 至 5 秒再试一次。等待期间保留仍有效的上次结果，过期即清空。再次限流会清空结果并等待下一次定时刷新。等待时重复点击刷新无效，限流本身不会触发断线通知。切换连接、退出、授权到期或收到撤权响应都会取消重试。`--once` 只读一次，遇到限流返回状态 `rate_limited` 和退出码 1。
- 失联、读取超时、报文异常或授权失效会清空旧数值。已知到期时间抵达时，即便服务离线也会清空并停止重试。提前撤销后，小窗最迟在下次刷新失败时清空。超过 90 秒、超过当天范围或时间超前 5 秒以上的摘要标记为过期。宿主短暂停机后，同一节点重新上线可恢复。替换节点身份会终止原共享授权。
- 有完整宿主的机器可选择「本机节点」，指定可信程序绝对路径和可选状态目录。命令行可用 `--bin`、`--home`。仅支持[平台诊断](platforms.md)的程序无法在本机提供用量，仍可使用共享摘要。
- 不需要图形时可用 `--once --server http://127.0.0.1:18765` 交互输入摘要码，或 `--once --bin /absolute/path/to/agentdrome` 查询本机。有受管输入管道时，可显式加 `--code-stdin` 从标准输入读一行摘要码。读取成功返回 0，仅输出一行 JSON。共享摘要新增 `scope`（`node` 或 `ledger`）和 `expires`（秒级 Unix 时间戳）。

### 摘要桥运行边界

摘要桥只在显式运行时存在，仅接受带专用授权的 `GET /api/v1/desktop-summary`。无查询参数、正文或操作转发。客户端不使用环境代理，不跟随重定向，只读取长度明确、至多 4 KiB 的单行 JSON，不接受任意附加字段。摘要不含账号、节点名、模型名、会话正文、日志路径或密钥。宿主与控制台之间的授权始终留在分享机。两次实际读取至少间隔两秒，请勿用同一临时分享服务大量客户端。

配置反向代理时仅允许该精确路径，保留 `Authorization`、`Content-Type`、`Content-Length`，关闭缓存、压缩及授权头记录，并在到达回环端口前终止可信 TLS。不要把控制台的其他路由映射到摘要站点。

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

## 本机查询与数据范围

每次刷新只在内存中短暂使用 `agentdrome ui` 给出的 Web 访问码。客户端直连字面地址 `127.0.0.1`，不使用环境代理、不跟随重定向。不会把令牌传给浏览器启动器、托盘、通知或命令行参数。摘要、通知偏好和历史均不写入磁盘。

- 从 `GET /api/v1/snapshot` 读取本机身份、配对节点在线情况和可用能力。遇到冲突、缺少本机筛选能力或账本绑定变化时，摘要显示不可用，不自动切换账本。
- 通过 `POST /api/v1/invoke` 调用已选定的只读 `telemetry.summary`，默认只查本机来源和会话通道，含导入记录。时间范围按本地日历从今天零时到次日零时，右端不含。仅中心显式使用 `--share` 与 `--all-nodes` 时合并已入账的其他来源。均不合并网关计量。核对时，请在 Web 选择「今天」、相应来源和「本地会话与导入」。
- 新输入、输出、缓存读取与缓存写入互不重叠。缺少计量的请求不计入已知 Token 数。当日无记录时费用显示「暂无记录」。有记录时分别展示已记录费用、估算费用和费用未知的数量。已知的零金额显示为 `$0`，费用全部未知时不显示金额。命令行摘要保留美元十进制字符串的完整精度。
- 当天含 Grok Build 轮次汇总时，两个窗口都显示计量条数和其中的汇总条数。`--once` 的 `usage.prompt_model_groups` 只在有这类汇总时出现，已包含在 `usage.requests` 中。每个「提示词 × 模型」计一条，可能包含多次调用。旧代理明细如与汇总重叠，请在用量看板核对来源。
- `POST /api/v1/local` 只查询 `collection` 和 `jobs`。自动采集使用当前实际生效的计划。最近成功时间是各应用的定时用量及配额任务中最近一次成功，当前失败、部分完成、执行中或状态不明会单独标注。手动采集不属于这份任务状态。
- 断连后清空窗口内的旧值，下一次刷新重新核实。桌面壳不需要后台常驻浏览器。Web 端的[通知偏好](../../apps/web/README.md)与桌面壳互相独立，分别开启可能收到两份提醒。

## 可选的 Windows WSL 兼容方式

仅在希望查看本机已有 WSL Linux 节点时显式选择此方式。需要 WSL 内已安装的 Linux 发行包、系统 Python 3.10 或更新版本和已运行的宿主。**以此方式打开窗口和每次刷新都可能唤起指定 WSL 发行版**，包括该发行版自身配置的开机任务。小窗不会安装、启动或停止 Agentdrome 服务，也不会自动查找发行版。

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

源码树执行 `python3 -B scripts/distribution.py build --offline` 后运行 `python3 -B tests/framework/desktop.py -v`。临时宿主使用合成数据。安装了系统 GTK 3、`dbus-run-session`、`xvfb-run`、Xvfb 和 xauth 时，测试还会在专用虚拟显示器和私有总线上模拟托盘宿主与通知接收端，不打开真实浏览器、不向用户桌面发送通知。缺少这些可选依赖时只跳过该图形用例。

运行 `python3 -B tests/framework/taskbar.py -v` 验证任务栏小窗。测试使用模拟的 WSL 参数传输、隔离的 Linux 宿主和实际摘要助手。安装 Tk 和 Xvfb 后还会检查窗口清空与退出。没有调用真实 Windows 或 WSL。

`python3 -I tests/framework/desktop_remote.py -v` 使用临时回环端口验证专用授权、过期、拒绝未知数据和独立 ZIP 的读取，适用于原生 CI，无需图形或节点。Linux 的 `python3 -B tests/framework/desktop_bridge.py -v` 另用真实临时中心和节点验证单机与全部来源、进程重启、身份变化、撤销和模拟图形桌面。不同桌面环境是否显示托盘和通知取决于本机组件与用户设置。上述自动化不覆盖真实任务栏或菜单栏集成。
