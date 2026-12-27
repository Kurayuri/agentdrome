# Windows 通知区域与桌面摘要

Windows 小窗可以常驻通知区域。需要当前用户的图形会话和带 Tcl/Tk 的 Python 3.10 或更新版本。使用系统自带的 Windows API，无需安装 WSL、Python 扩展包或额外服务。托盘只随当前小窗运行，不会注册开机启动或修改节点配置。

## 开启托盘

核对并解压[独立桌面包](desktop.md)，在解压目录用 PowerShell 运行下列命令。小窗会让你选择本机节点或共享摘要。

```powershell
py -3 -I -B .\agentdrome_taskbar.py --tray
```

如果希望断线时收到系统提醒，启动时加上 `--notify`。例如连接已运行的[本机节点](windows-service.md)时，可以传入对应的程序和数据绝对路径。

```powershell
py -3 -I -B .\agentdrome_taskbar.py --tray --notify --bin "C:\Apps\Agentdrome\agentdrome.exe" --home "$env:LOCALAPPDATA\Agentdrome-Lab"
```

使用原生节点发行包时，入口在 `apps\desktop\agentdrome_taskbar.py`。请按实际安装位置替换示例路径。选择共享摘要时，按提示在小窗中输入临时摘要码，不要将它写入命令行。

## 日常使用

图标注册成功后，右上角的关闭按钮会隐藏小窗。单击通知区域的 Agentdrome 图标即可恢复窗口。如果图标不在任务栏上，可在通知区域的折叠菜单中查找。

| 右键菜单 | 操作 |
| --- | --- |
| 打开摘要 | 恢复摘要小窗 |
| 刷新 | 立即请求一次摘要，已有读取任务时不会重复发起 |
| 打开本机完整看板 | 仅连接本机程序时显示。使用浏览器访问对应的本机页面，登录按浏览器会话处理 |
| 退出 | 关闭小窗、移除图标并结束桌面客户端，节点服务继续运行 |

共享摘要和 WSL 模式不提供本机看板入口。点击小窗内的“退出”或按 Ctrl+Q 也会退出客户端。关闭客户端不会撤销中心签发的摘要码。若需立即撤销，请在分享端按 Ctrl+C。

断线提醒默认关闭。启用后，只在从可读状态转为不可读状态时提醒一次，恢复后再次断线才会再次提醒。首次连接失败、持续离线和部分数据缺失不会重复提醒。图标提示和提醒不包含节点名、地址、用量或凭据。Windows 的通知设置、专注模式或组织策略可能会阻止提醒。

## 无法使用托盘时

图标创建失败时，小窗保持普通窗口的关闭行为。资源管理器重启后客户端会尝试恢复图标。如果恢复失败，小窗会重新显示。可继续在小窗中刷新或退出。

系统接口可参阅 Microsoft 的 [Shell_NotifyIconW](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/nf-shellapi-shell_notifyiconw)、[NOTIFYICONDATAW](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/ns-shellapi-notifyicondataw) 和 [TrackPopupMenu](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-trackpopupmenu) 文档。
