"""Create a small, deterministic Tk client ZIP with no server binaries or native SDK."""
from argparse import ArgumentParser
import hashlib
from pathlib import Path
import re
import tempfile
from zipfile import ZipFile, ZipInfo

HERE = Path(__file__).resolve().parent
FILES = ("agentdrome_taskbar.py", "desktop_api.py", "desktop_connect.py", "desktop_dashboard.py",
         "desktop_labels.py", "desktop_look.py", "desktop_model.py", "desktop_remote.py", "desktop_wire.py",
         "desktop_wsl.py", "desktop_windows.py", "desktop_win32.py", "desktop_macos.py", "desktop_appkit.py")


def native_example(windows):
    """Keep serve, local reads and opt-in sharing on the same example node in both archives."""
    if windows:
        home = r'"$env:LOCALAPPDATA\Agentdrome-Lab"'
        launcher = r"py -3 -I .\apps\desktop\agentdrome-desktop"
    else:
        home = '"$HOME/Library/Application Support/Agentdrome-Lab"'
        launcher = "python3 -I ./apps/desktop/agentdrome-desktop"
    command = f"{launcher} --home {home}"
    return home, f"""    {command} --once
    {command} --tray
    {command} --share 8765 --minutes 60"""


GUIDE = f"""# Agentdrome 桌面摘要

适用于 Windows、macOS 和 Linux，需安装带 Tcl/Tk 的 Python 3.10 或更高版本。
此包只有只读小窗。连接已开启的共享摘要时无需 WSL、节点程序或本机控制台令牌。
请核对归档摘要与来源，在自己的目录完整解压。Windows 可双击 Agentdrome.pyw，
macOS 可在允许执行本地脚本时运行 Agentdrome.command，或使用以下命令。

Windows PowerShell

```powershell
py -3 -I .\\agentdrome_taskbar.py
```

macOS 或 Linux

```sh
python3 -I ./agentdrome_taskbar.py
```

选择「本机节点」时，指定可信的完整节点程序绝对路径（Windows 为 agentdrome.exe，
macOS 或 Linux 为 agentdrome），数据目录选启动 serve 时的 --home。仅诊断版本不提供服务。
留空会查找默认目录，无法自动定位自定义目录。如已拿到临时摘要码，直接跳到「连接共享摘要」。

## 在分享端开启摘要

请在已运行的中心或节点发行包根目录打开交互终端。独立小窗包不含分享脚本。
Windows 和 macOS 示例沿用节点包的 Agentdrome-Lab 目录。若自定义了目录，请将
`--home` 改为与 serve 相同的绝对路径。先用第一行核对本机摘要，再按需选择第二行
打开本机托盘，或用第三行临时分享。仅用共享摘要时无需启动本机托盘。

Windows PowerShell

{native_example(True)[1]}

macOS

{native_example(False)[1]}

Linux 使用默认数据目录时，在节点包根目录运行
`./apps/desktop/agentdrome-desktop --share 8765 --minutes 60`。自定义目录需追加 `--home /absolute/path`。
仅在中心需要合并各节点会话用量时添加 `--all-nodes`。摘要桥只监听 127.0.0.1。

## 连接共享摘要

在查看端使用现有可信的 SSH 本地转发，例如
`ssh -N -L 127.0.0.1:18765:127.0.0.1:8765 user@host`。
在小窗中选择「共享摘要」，输入 http://127.0.0.1:18765 与终端显示的 ads1_ 摘要码。
若管理员已为摘要专门配置可信 HTTPS 反向代理，可直接填写其 HTTPS 站点地址。
不要输入控制台、CLI 或第三方访问令牌。摘要码在过期前可反复读取计量、费用、
任务和配对节点在线数，请勿公开。按 Ctrl+C 结束分享。刷新只读取已记录的数据。
多台小窗同时读取或连续刷新时，可能出现「刷新限流」。小窗会等待 2 至 5 秒再试一次，
再次限流则清空旧值，等下一次定时刷新。限流本身不会发送断线提醒。

Windows 和 macOS 可在命令行添加 `--tray`，关闭窗口后从系统托盘或菜单栏恢复、刷新或退出。
再加 `--notify` 即可启用本次运行的断线提示。只有「本机节点」可从菜单打开本机看板，
地址不含登录凭据。共享摘要和 WSL 连接不提供此入口。托盘不可用时继续显示普通小窗。

小窗不会启动或停止宿主。F5 或 Ctrl+R 刷新，Ctrl+Q 退出。
点「连接」切换来源，取消或按 Esc 可保留当前连接。小窗仅在本次运行中预填已选的
本机路径和共享地址，不会回填摘要码。选择期间原授权到期仍会清空旧数据。
Windows 任务栏标题与缩略图可能显示今日用量。日期按来源机器计算。
"""


def sha(data):
    return hashlib.sha256(data).hexdigest()


def build(output):
    cargo = (HERE.parent.parent / "Cargo.toml").read_text(encoding="utf-8")
    version = re.search(r'^version = "([0-9]+\.[0-9]+\.[0-9]+)"$', cargo, re.M)[1]
    name = "agentdrome-desktop-" + version
    payload = {f: (HERE / f).read_text(encoding="utf-8").encode("utf-8") for f in FILES}
    payload["Agentdrome.pyw"] = payload["agentdrome_taskbar.py"]
    payload["Agentdrome.command"] = b'#!/bin/sh\nexec python3 -I -B "$(/usr/bin/dirname "$0")/agentdrome_taskbar.py" "$@"\n'
    payload["README.zh-CN.md"] = GUIDE.encode("utf-8")
    payload["SHA256SUMS"] = "".join(f"{sha(data)}  {f}\n" for f, data in sorted(payload.items())).encode()
    output.mkdir(parents=True, exist_ok=True)
    archive = output / (name + ".zip")
    with tempfile.TemporaryDirectory(dir=output) as folder:
        path = Path(folder) / archive.name
        with ZipFile(path, "x") as package:
            for filename, data in sorted(payload.items()):
                info = ZipInfo(f"{name}/{filename}")
                info.create_system = 3
                info.external_attr = (0o100755 if filename.endswith(".command") else 0o100644) << 16
                package.writestr(info, data)
        with ZipFile(path) as result:
            if result.testzip() or any(result.read(f"{name}/{key}") != data for key, data in payload.items()):
                raise ValueError("Invalid desktop bundle")
        checksum = sha(path.read_bytes())
        sums = path.with_suffix(".zip.sha256")
        sums.write_bytes(f"{checksum}  {archive.name}\n".encode("ascii"))
        path.replace(archive)
        sums.replace(archive.with_suffix(".zip.sha256"))
    return archive


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--output-dir", type=Path, default=Path("dist"))
    print(build(parser.parse_args().output_dir))
