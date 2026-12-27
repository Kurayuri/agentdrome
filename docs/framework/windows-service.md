# Windows 原生节点与用户服务

Windows x64 的原生节点包包含 `agentdrome.exe`、配套插件、`web` 和 `scripts/windows-service.ps1`。独立诊断 ZIP 不包含服务或插件。以下命令在普通用户的 Windows PowerShell 5.1 或 PowerShell 7 里执行，需要系统的 ScheduledTasks 模块。无需 WSL。组织策略不允许注册用户任务时，可以继续前台运行。

上级目录和发行文件的属主必须是当前用户、SYSTEM 或本机管理员组。通过属主核对后，工具会识别 [Windows 的 OWNER RIGHTS](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/understand-security-identifiers)（S-1-3-4）授权给该对象的属主。例如 [Python 3.13](https://github.com/python/cpython/blob/3.13/Modules/posixmodule.c#L5288-L5297) 在 Windows 以 0700 模式创建目录时会使用这条规则。节点自身仍要求显式的用户 SID，不能用 OWNER RIGHTS 代替。

## 验证并初始化

1. 从可信渠道独立取得发行档摘要及包内 `SHA256SUMS` 文件自身的 SHA-256。核对发行档后，在当前用户独有的目录中解压，保留各版本独立的目录。包尚未签名，遵循系统脚本执行策略。先核验脚本再执行。
2. 使用本机支持持久 ACL 的磁盘，通常选择用户的 `LOCALAPPDATA`。安装与状态目录各自独立，避免共享文件夹、联接、UNC、映射网络盘和路径别名。以下示例为新建的独立节点。已有节点不要执行初始化。
3. 指定未创建的末级目录，应用会在创建时设置受保护、可继承的当前用户和 SYSTEM 权限。程序逐级核对路径，拒绝有风险的上级权限、未知授权规则、重解析点、共享文件或非私有的已有状态。遇到拒绝时保留现有文件，用新目录演练。程序不会接管共享目录或修改它的权限。

```powershell
$release = "$env:LOCALAPPDATA\Apps\Agentdrome\v0.2.1"
$data = "$env:LOCALAPPDATA\Agentdrome-Lab"
$service = "$release\scripts\windows-service.ps1"
$manifest = '<从可信渠道独立取得的清单摘要>'
Get-FileHash -Algorithm SHA256 -LiteralPath "$release\SHA256SUMS"
& "$release\agentdrome.exe" --home $data init --role standalone --name Studio
& "$release\agentdrome.exe" --home $data status
```

如需先验证前台服务，在第一个终端执行 `& "$release\agentdrome.exe" --home $data serve`，另开终端用相同目录运行 `ui`。控制台链接仅供本机使用，切勿复制到日志。完成后在第一个终端按 Ctrl+C，等进程退出再安装用户任务。

## 注册与启停

脚本按当前用户 SID 和数据目录确定任务名。任务在该用户交互登录时以普通权限直接启动指定安装目录的程序，不收集口令，也不启动 shell。注册时默认禁用。每个写操作要先预览并核对 `Plan` 中的实际路径、监听参数、摘要和影响，确认后在相同命令上加 `-Apply -Expect <本次 PlanSha256>`。改用别的操作、安装目录或参数时要重新预览。示例用当前包中已核验过的脚本。

```powershell
$setup = @{
    Action = 'Install'
    DataDirectory = $data
    Release = $release
    ManifestSha256 = $manifest
    Port = 7840
}
& $service @setup
& $service @setup -Apply -Expect '<上一步的 PlanSha256>'
& $service -DataDirectory $data -Action Status
```

默认只提供本机 HTTP 入口。如需要可配对的中心监听，请先用 `hub` 角色初始化，在 **安装预览之前** 设置 `$setup.PeerListen = '127.0.0.1:7841'`，按实际网络策略选择地址。升级时沿用原监听参数。支持数字 IPv4 和括号包围的 IPv6 地址。

| 操作 | 需要的当前任务状态 | 结果 |
| --- | --- | --- |
| `Install` | 未安装，节点已初始化并停机 | 注册并保持禁用 |
| `Enable` | Disabled | 下次用户登录自动启动 |
| `Start` | Ready | 启动并核对运行锁与新的控制台标记 |
| `Stop` | Running | 由任务计划程序停止并等待释放运行锁 |
| `Disable` | Ready | 关闭登录自启 |
| `Upgrade`、`Rollback` | Disabled，节点停机 | 修改任务目标，保持禁用 |
| `Uninstall` | Disabled | 删除受管任务，保留节点及程序目录 |
| `Status` | 任意 | 只读检查任务定义与状态 |

```powershell
& $service -DataDirectory $data -Action Enable
& $service -DataDirectory $data -Action Enable -Apply -Expect '<Enable 的 PlanSha256>'
& $service -DataDirectory $data -Action Start
& $service -DataDirectory $data -Action Start -Apply -Expect '<Start 的 PlanSha256>'
& "$release\agentdrome.exe" --home $data status
```

**[Stop-ScheduledTask](https://learn.microsoft.com/en-us/powershell/module/scheduledtasks/stop-scheduledtask) 会立即停止任务进程。** 先结束正在写入的工作，确认补传队列状态，再停机。若状态核对超时，先执行 `Status` 并查看任务计划程序。不要直接重复前一步。任务状态不代表插件、登录或配额健康。安装、启用、手动启动和版本切换会核对完整清单，登录时由计划程序直接启动，需持续保持整个安装目录可信，不要配置会覆盖内置插件目录的环境变量。

## 停机升级与回退

先执行 `Stop`，再 `Disable`，各自预览确认。停止其他客户端和写入者后，对整个节点目录做私有停机备份并测试恢复。备份保留目录权限和原机用户的 DPAPI 恢复条件，妥善保护账号数据。脚本不会为你制作备份。新旧程序都须保留在原位置，不要覆盖文件。

```powershell
$switch = @{
    Action = 'Upgrade'
    DataDirectory = $data
    Release = "$env:LOCALAPPDATA\Apps\Agentdrome\next"
    ManifestSha256 = '<新包清单摘要>'
}
& $service @switch
& $service @switch -Apply -Expect '<Upgrade 的 PlanSha256>'
```

切换时核对整包及上次注册的安装记录，读取已核验包内说明文件中的数字版本，拒绝通过升级命令降级。升级要求新包根目录保留旧包的所有 `agentdrome-*.exe` 插件程序，按文件名忽略大小写比较。放在子目录中的同名程序无法替代原插件。脚本持有停机锁，记录冷状态中文件名与内容的汇总摘要。预览和实际应用之间若发生变化会拒绝。升级后仍需分别执行 `Enable`、`Start`，核对原节点身份、插件、配对和待传数据。

恢复旧程序时把上例 `Action` 改为 `Rollback`，指定紧邻的旧安装路径和对应旧清单摘要。回退时仍会校验当前包和旧包。若当前包损坏，请先从可信来源取得与已登记清单摘要一致的完整发行包，在停机状态下将其恢复到原安装路径，再重新预览回退。只有节点停机且状态文件与切换时一致才能回退。若新版已更新数据，先封存最新目录并按原路径恢复旧版匹配的完整备份，保留新增批次，切勿同时运行相同身份的两份节点。脚本不会把新数据强行交给旧版。

## 验收范围

`pwsh -NoProfile -NonInteractive -File tests/windows-service.ps1` 使用临时目录、合成文件和模拟的任务计划程序验证确认、启停、版本切换、旧预览、摘要冲突和回退，不注册真实任务。在 Windows 上还会调用 [ScheduledTasks](https://learn.microsoft.com/en-us/powershell/module/scheduledtasks/new-scheduledtaskprincipal) 创建内存中的任务定义，单独核对启动主体和参数。真实登录自启及站点组策略须在目标用户会话独立验收。平台库另有 Windows 私有目录测试 `crates/platform/src/windows_state/tests.rs`，原子创建权限的依据见 [CreateDirectoryW](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createdirectoryw) 和 [Windows 文件访问权限](https://learn.microsoft.com/en-us/windows/win32/fileio/file-security-and-access-rights)。
