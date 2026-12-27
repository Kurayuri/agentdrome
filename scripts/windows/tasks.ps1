# One interactive, limited user task per node home. The action launches the
# verified executable directly, never a shell, command string, or network URL.
function Get-AgentdromeTaskName([string] $Directory, [string] $Sid) {
    $id = Get-AgentdromeDigest ($Sid + [char]10 + $Directory.ToUpperInvariant())
    return "Agentdrome-$($id.Substring(0,24))"
}

function Get-AgentdromePrincipal([string] $Account) {
    if ($Account -match '^S-1-[0-9-]+$') { return $Account }
    return [Security.Principal.NTAccount]::new($Account).Translate([Security.Principal.SecurityIdentifier]).Value
}

function New-AgentdromeArguments([string] $Directory, [int] $Port, [string] $Peer) {
    if ($Port -lt 1 -or $Port -gt 65535) { throw 'Invalid Web port.' }
    $line = '--home "' + $Directory + '" serve --port ' + $Port
    if ($Peer) {
        if ($Peer -notmatch '^([0-9.]+|\[[0-9a-fA-F:]+\]):([1-9][0-9]{0,4})$' -or [int]$Matches[2] -gt 65535) {
            throw 'A peer listener requires a numeric IP address and port.'
        }
        $address = [Net.IPAddress]::Parse($Matches[1].Trim('[',']'))
        if ($address.ToString() -ne $Matches[1].Trim('[',']')) { throw 'Use a canonical IP address.' }
        $line += ' --peer-listen ' + $Peer
    }
    return $line
}

function New-AgentdromeTaskPlan(
    [string] $Name, [string] $Sid, [string] $Root, [string] $Arguments,
    [string] $Hash, [string] $Previous = '-', [string] $Cold = '-'
) {
    $body = @($Name, $Sid, $Root, $Arguments, $Hash, $Previous, $Cold) -join [char]10
    return [pscustomobject][ordered]@{
        Name = $Name
        Sid = $Sid
        Root = $Root
        Executable = [IO.Path]::Combine($Root, 'agentdrome.exe')
        Arguments = $Arguments
        Manifest = $Hash
        Previous = $Previous
        Cold = $Cold
        Marker = "Agentdrome v1 $Hash $Previous $Cold $(Get-AgentdromeDigest $body)"
    }
}

function Get-AgentdromeTask([string] $Name) {
    try { return Get-ScheduledTask -TaskName $Name -TaskPath '\' -ErrorAction Stop }
    catch {
        if ($_.CategoryInfo.Category -ne 'ObjectNotFound' -or
            $_.Exception -is [Management.Automation.CommandNotFoundException]) { throw }
        return $null
    }
}

function Read-AgentdromeTask($Task, [string] $Directory, [string] $Sid) {
    if (!$Task) { return $null }
    $name = Get-AgentdromeTaskName $Directory $Sid
    if ($Task.TaskName -cne $name -or $Task.TaskPath -cne '\' -or
        @($Task.Actions).Count -ne 1 -or @($Task.Triggers).Count -ne 1 -or
        $Task.Principal.LogonType -ne 'Interactive' -or $Task.Principal.RunLevel -ne 'Limited' -or
        (Get-AgentdromePrincipal $Task.Principal.UserId) -ne $Sid -or
        $Task.Triggers[0].CimClass.CimClassName -ne 'MSFT_TaskLogonTrigger' -or
        !$Task.Triggers[0].Enabled -or (Get-AgentdromePrincipal $Task.Triggers[0].UserId) -ne $Sid -or
        $Task.Actions[0].CimClass.CimClassName -ne 'MSFT_TaskExecAction' -or
        $Task.Settings.MultipleInstances -ne 'IgnoreNew' -or $Task.Settings.ExecutionTimeLimit -ne 'PT0S' -or
        $Task.Description -cnotmatch '^Agentdrome v1 ([a-f0-9]{64}) ([a-f0-9]{64}|-) ([a-f0-9]{64}|-) [a-f0-9]{64}$') {
        throw 'Refusing to operate on an unmanaged or modified scheduled task.'
    }
    $hash = $Matches[1]
    $previous = $Matches[2]
    $cold = $Matches[3]
    $exec = $Task.Actions[0]
    $root = Resolve-AgentdromeDirectory $exec.WorkingDirectory $Sid 'Release'
    $pattern = '^--home "' + [regex]::Escape($Directory) + '" serve --port ([0-9]+)(?: --peer-listen (.+))?$'
    if ($exec.Arguments -cnotmatch $pattern) { throw 'Unexpected service arguments.' }
    $arguments = New-AgentdromeArguments $Directory ([int]$Matches[1]) $Matches[2]
    $plan = New-AgentdromeTaskPlan $name $Sid $root $arguments $hash $previous $cold
    if ($Task.Description -cne $plan.Marker -or $exec.Execute -cne $plan.Executable -or
        $exec.Arguments -cne $arguments) { throw 'Task definition no longer matches the installation.' }
    return $plan
}

function New-AgentdromeTaskDefinition($Plan) {
    $exec = New-ScheduledTaskAction -Execute $Plan.Executable -Argument $Plan.Arguments -WorkingDirectory $Plan.Root
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $Plan.Sid
    $principal = New-ScheduledTaskPrincipal -UserId $Plan.Sid -LogonType Interactive -RunLevel Limited
    $config = New-ScheduledTaskSettingsSet -Disable -MultipleInstances IgnoreNew -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
    $config.ExecutionTimeLimit = 'PT0S'
    return @{
        TaskName = $Plan.Name
        TaskPath = '\'
        Action = $exec
        Principal = $principal
        Trigger = $trigger
        Settings = $config
        Description = $Plan.Marker
        ErrorAction = 'Stop'
    }
}

function Set-AgentdromeTask($Plan, [bool] $Replacing) {
    $options = New-AgentdromeTaskDefinition $Plan
    Register-ScheduledTask @options -Force:$Replacing | Out-Null
}

function Invoke-AgentdromeTaskChange([string] $Action, [string] $Name, $Next) {
    $options = @{ TaskName = $Name; TaskPath = '\'; ErrorAction = 'Stop' }
    switch ($Action) {
        'Enable' { Enable-ScheduledTask @options | Out-Null }
        'Disable' { Disable-ScheduledTask @options | Out-Null }
        'Start' { Start-ScheduledTask @options }
        'Stop' { Stop-ScheduledTask @options }
        'Uninstall' { Unregister-ScheduledTask @options -Confirm:$false }
        'Install' { Set-AgentdromeTask $Next $false }
        'Upgrade' { Set-AgentdromeTask $Next $true }
        'Rollback' { Set-AgentdromeTask $Next $true }
        default { throw 'Unknown Windows service action.' }
    }
}

function Invoke-AgentdromeService {
    [CmdletBinding()]
    param(
        [string] $Sid, [string] $Action = 'Status', [string] $DataDirectory, [string] $Release,
        [string] $ManifestSha256, [int] $Port = 7840, [string] $PeerListen, [switch] $Apply, [string] $Expect
    )
    if ($Action -ne 'Install' -and ($PSBoundParameters.ContainsKey('Port') -or $PeerListen)) {
        throw 'Only Install accepts listener settings.'
    }
    if ($Action -notin 'Install','Upgrade','Rollback' -and ($Release -or $ManifestSha256)) {
        throw 'Release options only apply to installation or a package switch.'
    }
    $directory = Resolve-AgentdromeDirectory $DataDirectory $Sid 'Home'
    $name = Get-AgentdromeTaskName $directory $Sid
    $task = Get-AgentdromeTask $name
    $current = Read-AgentdromeTask $task $directory $Sid
    $state = if ($task) { [string]$task.State } else { 'Absent' }
    if ($Action -eq 'Status') {
        if ($Apply -or $Expect) { throw 'Status is read-only.' }
        return [pscustomobject]@{ Task = $name; State = $state; Installation = $current }
    }
    $required = @{
        Install = 'Absent'; Enable = 'Disabled'; Disable = 'Ready'; Start = 'Ready'
        Stop = 'Running'; Upgrade = 'Disabled'; Rollback = 'Disabled'; Uninstall = 'Disabled'
    }
    if ($required[$Action] -ne $state) { throw "Cannot $Action from state $state. Expected $($required[$Action])." }
    $next = $null
    $currentVersion = $targetVersion = $null
    $lastMarker = -1
    $lock = $null
    try {
        if ($Action -in 'Install','Upgrade','Rollback','Enable','Start') {
            foreach ($leaf in 'host.lock','host.sqlite3') {
                $entry = Get-AgentdromeEntry ([IO.Path]::Combine($directory,$leaf)) $Sid 'Private'
                if ($entry.PSIsContainer) { throw 'Initialize the node first.' }
            }
            # Do not register or change a target while a separate instance owns
            # its data. Opening an existing file does not create a new node.
            $lock = [IO.File]::Open([IO.Path]::Combine($directory,'host.lock'), 'Open', 'Read', 'None')
            if ($current) {
                $currentPackage = Assert-AgentdromePackage $current.Root $Sid $current.Manifest
                $currentVersion = $currentPackage.Version
            }
        }
        if ($Action -in 'Install','Upgrade','Rollback') {
            if (!$Release -or !$ManifestSha256) { throw 'Specify -Release and -ManifestSha256.' }
            $root = Resolve-AgentdromeDirectory $Release $Sid 'Release'
            $sep = [IO.Path]::DirectorySeparatorChar
            if (($root + $sep).StartsWith($directory + $sep, [StringComparison]::OrdinalIgnoreCase) -or
                ($directory + $sep).StartsWith($root + $sep, [StringComparison]::OrdinalIgnoreCase)) {
                throw 'Keep the package separate from the data directory.'
            }
            $target = $ManifestSha256.ToLowerInvariant()
            $targetPackage = Assert-AgentdromePackage $root $Sid $target
            $targetVersion = $targetPackage.Version
            if ($Action -eq 'Install') {
                $arguments = New-AgentdromeArguments $directory $Port $PeerListen
                $next = New-AgentdromeTaskPlan $name $Sid $root $arguments $target
            } else {
                if ($root -eq $current.Root -or $target -eq $current.Manifest) {
                    throw 'Use a distinct package in a separate directory.'
                }
                $cold = Get-AgentdromeColdDigest $directory $Sid
                if ($Action -eq 'Rollback') {
                    if ($current.Previous -ne $target -or $current.Cold -ne $cold) {
                        throw 'Not the previous package or state has changed. Preserve new data and restore the matching stopped backup first.'
                    }
                    $next = New-AgentdromeTaskPlan $name $Sid $root $current.Arguments $target
                } else {
                    if ($targetVersion -lt $currentVersion) { throw 'Refusing a downgrade. Use Rollback for a verified earlier installation.' }
                    if ($current.Previous -eq $target) { throw 'Use Rollback to return to the prior package.' }
                    if (!$currentPackage.Plugins.IsSubsetOf($targetPackage.Plugins)) {
                        throw 'The upgrade is missing installed plugins.'
                    }
                    $next = New-AgentdromeTaskPlan $name $Sid $root $current.Arguments $target $current.Manifest $cold
                }
            }
        }
        $impact = @{
            Install = 'Register a disabled interactive user task. No immediate launch.'
            Enable = 'Launch automatically at user logon. The host may resume scheduled work.'
            Disable = 'Do not start at logon. Keep the task and node data.'
            Start = 'Start the host and its configured background work and listeners.'
            Stop = 'Task Scheduler stops the process immediately. Finish active operations first.'
            Upgrade = 'Replace the disabled task target. Keep a tested cold backup and the previous release.'
            Rollback = 'Restore the prior executable only. No private data will be restored.'
            Uninstall = 'Remove this disabled task only. All node and release files are retained.'
        }
        $plan = [ordered]@{
            Action = $Action
            Effect = $impact[$Action]
            Task = $name
            State = $state
            CurrentVersion = [string]$currentVersion
            TargetVersion = [string]$targetVersion
            Current = $current
            Target = $next
        }
        $hash = Get-AgentdromeDigest ($plan | ConvertTo-Json -Compress -Depth 5)
        if (!$Apply) {
            return [pscustomobject]@{ Status = 'preview'; PlanSha256 = $hash; Plan = $plan }
        }
        if (!$Expect -or $hash -cne $Expect) { throw 'Preview changed. Review the current plan before applying.' }
        # Re-read the task after potentially expensive full-package checks.
        $again = Get-AgentdromeTask $name
        if ($current) {
            $reading = Read-AgentdromeTask $again $directory $Sid
            if (!$reading -or $reading.Marker -cne $current.Marker -or [string]$again.State -ne $state) {
                throw 'Scheduled task changed during verification.'
            }
        } elseif ($again) { throw 'Another task already exists.' }
        if ($Action -eq 'Start') {
            $lastMarker = Get-AgentdromeMarkerStamp $directory $Sid
            $lock.Dispose()
            $lock = $null
        }
        Invoke-AgentdromeTaskChange $Action $name $next
    } finally {
        if ($lock) { $lock.Dispose() }
    }

    $after = @{
        Install = 'Disabled'; Enable = 'Ready'; Disable = 'Disabled'; Start = 'Running'
        Stop = 'Ready'; Upgrade = 'Disabled'; Rollback = 'Disabled'; Uninstall = 'Absent'
    }
    $expected = if ($next) { $next } else { $current }
    $deadline = [DateTime]::UtcNow.AddSeconds(20)
    do {
        $task = Get-AgentdromeTask $name
        $final = if ($task) { [string]$task.State } else { 'Absent' }
        if ($final -eq $after[$Action] -and
            (Test-AgentdromeTransition $Action $directory $Sid $lastMarker)) {
            if ($task -and (Read-AgentdromeTask $task $directory $Sid).Marker -cne $expected.Marker) {
                throw 'Registered task differs from the reviewed plan.'
            }
            return [pscustomobject]@{ Status = 'applied'; Task = $name; State = $final; Action = $Action }
        }
        Start-Sleep -Milliseconds 250
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "The task did not reach the expected state. Inspect $name before retrying."
}
