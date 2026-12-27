# Portable unit tests for the Windows user task. Shadow all scheduler commands
# in this script scope: no scheduled tasks, hosts or accounts are used.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot '../scripts'
$tokens = $errorsFound = $null
$entry = [IO.Path]::GetFullPath((Join-Path $root 'windows-service.ps1'))
[void][Management.Automation.Language.Parser]::ParseFile($entry, [ref]$tokens, [ref]$errorsFound)
if ($errorsFound) { throw $errorsFound[0] }
. (Join-Path $root 'windows/files.ps1')
. (Join-Path $root 'windows/tasks.ps1')

function Assert-True($Value, $Label) {
    if (!$Value) { throw "Assertion failed: $Label" }
}
function Assert-Rejected([scriptblock] $Command, [string] $Pattern) {
    try { & $Command | Out-Null }
    catch {
        if ($_.Exception.Message -notmatch $Pattern) { throw }
        return
    }
    throw "Expected rejection: $Pattern"
}

# Preserve the original assertion and stack location when cleanup also fails.
# A cleanup failure on its own must still fail the test.
function Invoke-TestCleanup([bool] $Passed, [scriptblock] $Cleanup) {
    try { & $Cleanup }
    catch {
        if ($Passed) { throw }
        Write-Warning "Additional cleanup error: $($_.Exception.Message)" -WarningAction Continue
    }
}

Assert-Rejected {
    try { throw 'original assertion' }
    finally { Invoke-TestCleanup $false { throw 'cleanup failed' } 3>$null }
} 'original assertion'
Assert-Rejected { Invoke-TestCleanup $true { throw 'cleanup failed' } } 'cleanup failed'

# Invalid syntax must be rejected before any disk is inspected.
foreach ($bad in 'relative', 'C:relative', '\\server\share', '\\?\C:\app', 'C:\app\..\path',
                 'C:\NUL\path', 'C:\app\com1.txt', 'C:\app.', 'C:\app\', 'C:\data:stream', 'C:\%TEMP%', 'C:\arg" --port 1') {
    Assert-Rejected { Resolve-AgentdromeDirectory $bad 'S-1-5-111' 'Home' } 'canonical'
}
Assert-Rejected { New-AgentdromeArguments 'dir' 0 '' } 'Web port'
Assert-Rejected { New-AgentdromeArguments 'dir' 7840 '--web-dir extra' } 'peer listener'
Assert-True ((New-AgentdromeArguments 'node dir' 7840 '') -ceq '--home "node dir" serve --port 7840') 'one quoted directory'

# Exercise the same acceptance rules on non-Windows test hosts as well.
& {
    $sid = 'S-1-5-21-101'
    $node = [pscustomobject]@{ FullName='fixture'; PSIsContainer=$true }
    $rule = [pscustomobject]@{
        IdentityReference=[pscustomobject]@{ Value=$sid }; AccessControlType='Allow'
        FileSystemRights=[Security.AccessControl.FileSystemRights]::FullControl
        InheritanceFlags=3; PropagationFlags=0
    }
    $fixture = [pscustomobject]@{ AreAccessRulesProtected=$true; OwnerSid=$sid }
    $fixture | Add-Member ScriptMethod GetOwner { return [pscustomobject]@{ Value=$this.OwnerSid } }
    $fixture | Add-Member ScriptMethod GetAccessRules { return $rule }
    function Get-Acl($LiteralPath, $ErrorAction) { return $fixture }
    Assert-AgentdromePermissions $node $sid Home
    $rule.InheritanceFlags = 0
    Assert-Rejected { Assert-AgentdromePermissions $node $sid Home } 'private node access rule'
    $node.PSIsContainer = $false
    Assert-AgentdromePermissions $node $sid Private
    $rule.IdentityReference.Value = 'S-1-5-18'
    Assert-Rejected { Assert-AgentdromePermissions $node $sid Private } 'Missing private node user access'
    $rule.IdentityReference.Value = 'S-1-1-0'
    Assert-Rejected { Assert-AgentdromePermissions $node $sid Private } 'Shared node state'
    Assert-Rejected { Assert-AgentdromePermissions $node $sid Release } 'changed by another user'
    $node.PSIsContainer = $true
    $rule.InheritanceFlags = 3
    Assert-Rejected { Assert-AgentdromePermissions $node $sid Ancestor } 'changed by another user'
    $rule.IdentityReference.Value = 'S-1-3-4'
    Assert-AgentdromePermissions $node $sid Ancestor
    Assert-AgentdromePermissions $node $sid Release
    Assert-Rejected { Assert-AgentdromePermissions $node $sid Private } 'Shared node state'
    Assert-Rejected { Assert-AgentdromePermissions $node $sid Home } 'Shared node state'
    foreach ($other in 'S-1-1-0','S-1-3-4') {
        $fixture.OwnerSid = $other
        Assert-Rejected { Assert-AgentdromePermissions $node $sid Ancestor } 'Untrusted directory'
        Assert-Rejected { Assert-AgentdromePermissions $node $sid Release } 'Untrusted directory'
    }
    Write-Output 'PASS only private full-control grants on node directories and files'
}

# Construct Windows CIM objects in memory. This does not contact the task
# registration API and does not start or register anything.
if ([Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT) {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    try { $currentSid = $identity.User.Value } finally { $identity.Dispose() }
    $base = [IO.Path]::GetTempPath().TrimEnd('\')
    $serviceName = Get-AgentdromeTaskName $base $currentSid
    $arguments = New-AgentdromeArguments $base 7840 ''
    $example = New-AgentdromeTaskPlan $serviceName $currentSid $base $arguments ('a' * 64)
    $definition = New-AgentdromeTaskDefinition $example
    Assert-True ($definition.Principal.LogonType -eq 'Interactive' -and
        $definition.Principal.RunLevel -eq 'Limited') 'interactive, limited principal'
    Assert-True ($definition.Trigger.CimClass.CimClassName -eq 'MSFT_TaskLogonTrigger' -and
        $definition.Trigger.Enabled) 'current-user logon trigger'
    Assert-True ($definition.Action.Execute -ceq $example.Executable -and
        $definition.Action.Arguments -ceq $arguments -and
        $definition.Action.WorkingDirectory -ceq $base) 'direct process action'
    Assert-True (!$definition.Settings.Enabled -and
        $definition.Settings.ExecutionTimeLimit -eq 'PT0S' -and
        $definition.Settings.MultipleInstances -eq 'IgnoreNew') 'disabled and single-instance'
    Write-Output 'PASS in-memory Windows task definition only'

    # Use a new empty test directory only. No scheduler calls or changes to
    # the inherited permissions of any existing user or runner directory.
    $sample = [IO.Path]::Combine($base, 'agentdrome acl ' + [guid]::NewGuid().ToString('N'))
    $passed = $false
    try {
        [void][IO.Directory]::CreateDirectory($sample)
        $acl = Get-Acl -LiteralPath $sample
        $acl.SetSecurityDescriptorSddlForm("O:${currentSid}D:P(A;;FA;;;${currentSid})")
        Set-Acl -LiteralPath $sample -AclObject $acl
        Assert-Rejected { Resolve-AgentdromeDirectory $sample $currentSid 'Home' } 'private node access rule'
        $acl = Get-Acl -LiteralPath $sample
        $private = "O:${currentSid}D:P(A;OICI;FA;;;${currentSid})(A;OICI;FA;;;SY)"
        $acl.SetSecurityDescriptorSddlForm($private)
        Set-Acl -LiteralPath $sample -AclObject $acl
        Assert-True ((Resolve-AgentdromeDirectory $sample $currentSid 'Home') -ceq $sample) 'protected Windows home'
        $database = [IO.Path]::Combine($sample, 'data', 'test')
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($database))
        [IO.File]::WriteAllText($database, 'fixture')
        $lockFile = [IO.Path]::Combine($sample, 'host.lock')
        [IO.File]::WriteAllText($lockFile, '')
        $busy = [IO.File]::Open($lockFile, 'Open', 'ReadWrite', 'ReadWrite')
        try {
            Assert-True (!(Test-AgentdromeTransition Stop $sample $currentSid -1)) 'held Windows lock'
            Assert-True (!(Test-AgentdromeTransition Start $sample $currentSid -1)) 'unpublished endpoint'
            [IO.File]::WriteAllText([IO.Path]::Combine($sample, 'endpoint.json'), '{}')
            Assert-True (Test-AgentdromeTransition Start $sample $currentSid -1) 'published endpoint and held lock'
        } finally { $busy.Dispose() }
        Assert-True (Test-AgentdromeTransition Stop $sample $currentSid -1) 'released Windows lock'
        $cold = [IO.File]::Open($lockFile, 'Open', 'Read', 'None')
        try {
            Assert-True ((Get-AgentdromeColdDigest $sample $currentSid) -cmatch '^[a-f0-9]{64}$') 'inherited Windows ACL'
        } finally { $cold.Dispose() }
        $passed = $true
    } finally {
        Invoke-TestCleanup $passed {
            if ([IO.Directory]::Exists($sample)) { [IO.Directory]::Delete($sample, $true) }
        }
    }
    Write-Output 'PASS Windows ACL inheritance, path validation, host locks and endpoint publication'
}

# Use mock ACL checks and isolated path resolution for non-Windows runners.
# All hashing, file comparisons, locking, task validation and state transitions
# still use the production code paths.
function Assert-AgentdromePermissions($Item, $Sid, $Role) {}
function Test-AgentdromeTransition($Action, $Directory, $Sid, $LastMarker) { return $true }
function Resolve-AgentdromeDirectory($Path, $Sid, $Role) {
    if (!(Test-Path -LiteralPath $Path -PathType Container)) { throw 'Missing mock directory.' }
    return $Path
}
$script:fakeTask = $null
$script:writes = 0
function Get-ScheduledTask($TaskName, $TaskPath, $ErrorAction) {
    if ($script:fakeTask) {
        Assert-True ($script:fakeTask.TaskName -ceq $TaskName -and $TaskPath -ceq '\') 'task identity'
    }
    return $script:fakeTask
}
function New-ScheduledTaskPrincipal($UserId, $LogonType, $RunLevel) {
    return [pscustomobject]@{UserId=$UserId; LogonType=$LogonType; RunLevel=$RunLevel}
}
function New-ScheduledTaskTrigger([switch] $AtLogOn, $User) {
    return [pscustomobject]@{Enabled=[bool]$AtLogOn; UserId=$User; CimClass=@{CimClassName='MSFT_TaskLogonTrigger'}}
}
function New-ScheduledTaskAction($Execute, $Argument, $WorkingDirectory) {
    return [pscustomobject]@{Execute=$Execute; Arguments=$Argument; WorkingDirectory=$WorkingDirectory;
        CimClass=@{CimClassName='MSFT_TaskExecAction'}}
}
function New-ScheduledTaskSettingsSet([switch] $Disable, $MultipleInstances,
    [switch] $AllowStartIfOnBatteries, [switch] $DontStopIfGoingOnBatteries) {
    Assert-True ($Disable -and $AllowStartIfOnBatteries -and $DontStopIfGoingOnBatteries) 'launch policy'
    return [pscustomobject]@{ExecutionTimeLimit='PT72H'; MultipleInstances=$MultipleInstances}
}
function Register-ScheduledTask($TaskPath, $TaskName, $Action, $Principal, $Trigger, $Description,
    $Settings, [switch] $Force, $ErrorAction) {
    Assert-True ([bool]$Force -eq [bool]$script:fakeTask) 'only replace our own task'
    $script:writes += 1
    $script:fakeTask = [pscustomobject]@{
        TaskPath=$TaskPath; TaskName=$TaskName; Actions=@($Action); Principal=$Principal; Triggers=@($Trigger)
        Description=$Description; Settings=$Settings; State='Disabled'
    }
}
function Enable-ScheduledTask { $script:fakeTask.State = 'Ready'; $script:writes += 1 }
function Disable-ScheduledTask { $script:fakeTask.State = 'Disabled'; $script:writes += 1 }
function Start-ScheduledTask { $script:fakeTask.State = 'Running'; $script:writes += 1 }
function Stop-ScheduledTask { $script:fakeTask.State = 'Ready'; $script:writes += 1 }
function Unregister-ScheduledTask { $script:fakeTask = $null; $script:writes += 1 }

function New-ExampleRelease([string] $Root, [string] $Version, [string[]] $Plugins = @('agentdrome-sample.exe')) {
    $members = @('README.zh-CN.md','agentdrome.exe','web/index.html',
        'scripts/windows-service.ps1','scripts/windows/files.ps1','scripts/windows/tasks.ps1') + $Plugins
    $lines = foreach ($rel in $members) {
        $file = [IO.Path]::Combine($Root, $rel)
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($file))
        $content = if ($rel -eq 'README.zh-CN.md') {
            "# Agentdrome $Version " + [char]0xB7 + ' x86_64-pc-windows-msvc'
        } else { "$rel synthetic $Version" }
        [IO.File]::WriteAllText($file, $content)
        (Get-FileHash -LiteralPath $file).Hash.ToLowerInvariant() + '  ' + $rel
    }
    $manifest = [IO.Path]::Combine($Root, 'SHA256SUMS')
    [IO.File]::WriteAllLines($manifest, [string[]]$lines)
    return @{Release=$Root; ManifestSha256=(Get-FileHash -LiteralPath $manifest).Hash}
}
function Assert-ReleasedReaders($Package) {
    # Do not retry or force collection. The first exclusive open must succeed.
    foreach ($name in 'README.zh-CN.md', 'SHA256SUMS') {
        $file = [IO.Path]::Combine($Package.Release, $name)
        [IO.File]::Open($file, 'Open', 'Read', 'None').Dispose()
    }
}

function Invoke-VerifiedChange($Inputs, [string] $Action, $Options, [string] $State) {
    $before = $script:writes
    $preview = Invoke-AgentdromeService @Inputs -Action $Action @Options
    Assert-True ($preview.Status -ceq 'preview' -and $before -eq $script:writes) "read-only $Action"
    Assert-Rejected { Invoke-AgentdromeService @Inputs -Action $Action @Options -Apply -Expect ('0' * 64) } 'Preview changed'
    $result = Invoke-AgentdromeService @Inputs -Action $Action @Options -Apply -Expect $preview.PlanSha256
    Assert-True ($result.Status -ceq 'applied' -and $result.State -eq $State) "readback $Action"
    Assert-True ($script:writes -eq $before + 1) "single $Action"
}

$temp = [IO.Path]::Combine([IO.Path]::GetTempPath(), 'agentdrome service ' + [guid]::NewGuid().ToString('N'))
$passed = $false
try {
    $data = [IO.Path]::Combine($temp, 'node home')
    [void][IO.Directory]::CreateDirectory($data)
    $db = [IO.Path]::Combine($data, 'host.sqlite3')
    $lock = [IO.Path]::Combine($data, 'host.lock')
    [IO.File]::WriteAllText($db, 'before')
    [IO.File]::WriteAllText($lock, '')
    $first = New-ExampleRelease ([IO.Path]::Combine($temp, 'first package')) '0.2.0'
    # Windows resolves the same plugin name irrespective of case. A new plugin
    # may also be added and need not be present when returning to the old build.
    $plugins = @('Agentdrome-SAMPLE.EXE','agentdrome-added.exe')
    $second = New-ExampleRelease ([IO.Path]::Combine($temp, 'next package')) '0.2.1' -Plugins $plugins
    $inputs = @{ DataDirectory=$data; Sid='S-1-5-21-101' }
    $install = $first.Clone()
    $install.Port = 17840
    $install.PeerListen = '[::1]:17841'
    Assert-True ((Invoke-AgentdromeService @inputs).State -ceq 'Absent') 'no pre-existing service'
    $stale = Invoke-AgentdromeService @inputs -Action Install @first
    Assert-ReleasedReaders $first
    $invalid = New-ExampleRelease ([IO.Path]::Combine($temp, 'invalid title')) 'bad-version'
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Install @invalid } 'Expected a versioned'
    Assert-ReleasedReaders $invalid
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Install @install -Apply -Expect $stale.PlanSha256 } 'Preview changed'
    $busy = [IO.File]::Open($lock, 'Open', 'Read', 'None')
    try { Assert-Rejected { Invoke-AgentdromeService @inputs -Action Install @install } 'Open|access|used by' }
    finally { $busy.Dispose() }
    Invoke-VerifiedChange $inputs Install $install Disabled
    Assert-True ($script:fakeTask.Actions[0].Arguments.EndsWith('serve --port 17840 --peer-listen [::1]:17841')) 'peer and web arguments'
    $script:fakeTask.Principal.RunLevel = 'Highest'
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Uninstall } 'unmanaged'
    $script:fakeTask.Principal.RunLevel = 'Limited'
    $previousArgs = $script:fakeTask.Actions[0].Arguments
    $script:fakeTask.Actions[0].Arguments += ' --role hub'
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Enable } 'peer listener|unexpected'
    $script:fakeTask.Actions[0].Arguments = $previousArgs
    $script:fakeTask.Actions += $script:fakeTask.Actions[0]
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Uninstall } 'unmanaged'
    $script:fakeTask.Actions = @($script:fakeTask.Actions[0])
    Invoke-VerifiedChange $inputs Enable @{} Ready
    Invoke-VerifiedChange $inputs Start @{} Running
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Upgrade @second } 'Expected Disabled'
    Invoke-VerifiedChange $inputs Stop @{} Ready
    Invoke-VerifiedChange $inputs Disable @{} Disabled
    Write-Output 'PASS preview, changed settings, busy home, user principal, task ownership and lifecycle'

    $older = New-ExampleRelease ([IO.Path]::Combine($temp, 'older package')) '0.1.0'
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Upgrade @older } 'downgrade'
    $incomplete = New-ExampleRelease ([IO.Path]::Combine($temp, 'missing plugin')) '0.2.1' -Plugins @('tools/agentdrome-sample.exe')
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Upgrade @incomplete } 'missing installed plugins'
    $extra = [IO.Path]::Combine($second.Release,'unknown.exe')
    [IO.File]::WriteAllText($extra,'extra')
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Upgrade @second } 'unlisted'
    [IO.File]::Delete($extra)
    $manifest = [IO.Path]::Combine($second.Release,'SHA256SUMS')
    $original = [IO.File]::ReadAllText($manifest)
    [IO.File]::WriteAllText($manifest, $original + $original)
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Upgrade @second } 'independently verified digest'
    $duplicate = $second.Clone()
    $duplicate.ManifestSha256 = (Get-FileHash -LiteralPath $manifest).Hash
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Upgrade @duplicate } 'duplicate manifest'
    Assert-ReleasedReaders $duplicate
    [IO.File]::WriteAllText($manifest, $original)
    $preview = Invoke-AgentdromeService @inputs -Action Upgrade @second
    Assert-True ($preview.Plan.CurrentVersion -ceq '0.2.0' -and $preview.Plan.TargetVersion -ceq '0.2.1') 'upgrade versions'
    $exe = [IO.Path]::Combine($second.Release,'agentdrome.exe')
    [IO.File]::AppendAllText($exe,'new bytes')
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Upgrade @second -Apply -Expect $preview.PlanSha256 } 'manifest disagree'
    Assert-ReleasedReaders $second
    Write-Output 'PASS package readers released after success and rejected title, manifest and file'
    $second = New-ExampleRelease $second.Release '0.2.1' -Plugins $plugins
    [IO.File]::WriteAllText($db,'changed')
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Upgrade @second -Apply -Expect $preview.PlanSha256 } 'Preview changed'
    [IO.File]::WriteAllText($db,'before')
    Invoke-VerifiedChange $inputs Upgrade $second Disabled
    Assert-True ($script:fakeTask.Actions[0].Arguments -ceq $previousArgs) 'unchanged listeners'
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Upgrade @first } 'Use Rollback'
    [IO.File]::AppendAllText($exe,'damaged')
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Rollback @first } 'manifest disagree'
    $restored = New-ExampleRelease $second.Release '0.2.1' -Plugins $plugins
    Assert-True ($restored.ManifestSha256 -ceq $second.ManifestSha256) 'restore current release before rollback'
    Write-Output 'PASS root plugin continuity, case-insensitive upgrade and intact releases for rollback'
    [IO.File]::WriteAllText($db,'after')
    Assert-Rejected { Invoke-AgentdromeService @inputs -Action Rollback @first } 'state has changed'
    [IO.File]::WriteAllText($db,'before')
    Invoke-VerifiedChange $inputs Rollback $first Disabled
    Invoke-VerifiedChange $inputs Uninstall @{} Absent
    Assert-True ([IO.File]::ReadAllText($db) -ceq 'before') 'private node state preserved'
    Write-Output 'PASS full manifest, separate releases, stale preview, disabled switch and cold rollback'
    $passed = $true
} finally {
    Invoke-TestCleanup $passed {
        if ([IO.Directory]::Exists($temp)) { [IO.Directory]::Delete($temp, $true) }
    }
}
