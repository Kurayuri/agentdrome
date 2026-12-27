# All file and package checks run before task registration. No application or
# plugin from the candidate package runs during preview or registration.
function Get-AgentdromeDigest([string] $Text) {
    $hash = [Security.Cryptography.SHA256]::Create()
    try {
        $bytes = $hash.ComputeHash([Text.Encoding]::UTF8.GetBytes($Text))
        return [BitConverter]::ToString($bytes).Replace('-', '').ToLowerInvariant()
    } finally { $hash.Dispose() }
}

function Assert-AgentdromePermissions($Item, [string] $Sid, [string] $Role) {
    $acl = Get-Acl -LiteralPath $Item.FullName -ErrorAction Stop
    $identity = [Security.Principal.SecurityIdentifier]
    $trusted = @($Sid, 'S-1-5-18', 'S-1-5-32-544')
    $owner = $acl.GetOwner($identity).Value
    if ($owner -notin $trusted) { throw 'Untrusted directory or file owner.' }
    if ($Role -eq 'Home' -and ($owner -ne $Sid -or !$acl.AreAccessRulesProtected)) {
        throw 'Expected a per-user protected node directory created by Agentdrome.'
    }
    if ($Role -eq 'Private' -and $owner -eq 'S-1-5-18') { throw 'Expected user-owned node state.' }
    $private = $Role -in 'Home','Private'
    $inherit = if ($Item.PSIsContainer) { 3 } else { 0 } # ObjectInherit + ContainerInherit, or a file.
    $userAccess = $false
    # No untrusted change of ACL/owner/attributes or replacement of an ancestor.
    # Package contents must also be protected from writes and new entries.
    $unsafe = [int][Security.AccessControl.FileSystemRights]'Delete,DeleteSubdirectoriesAndFiles,ChangePermissions,TakeOwnership,WriteAttributes,WriteExtendedAttributes'
    if ($Role -ne 'Ancestor') { $unsafe = $unsafe -bor 6 }
    $rules = @($acl.GetAccessRules($true, $true, $identity))
    if (!$rules.Count) { throw 'Missing access rules.' }
    foreach ($rule in $rules) {
        if ($rule.AccessControlType -ne 'Allow') { throw 'Unsupported directory access rule.' }
        if ($Role -eq 'Ancestor' -and ($rule.PropagationFlags -band 2)) { continue }
        $who = $rule.IdentityReference.Value
        if ($private) {
            # Keep service preflight aligned with windows_state::permissions::verify.
            if ($who -notin $Sid, 'S-1-5-18') { throw 'Shared node state.' }
            if ($rule.FileSystemRights -ne 'FullControl' -or [int]$rule.InheritanceFlags -ne $inherit -or
                [int]$rule.PropagationFlags -ne 0) { throw 'Unexpected private node access rule.' }
            if ($who -eq $Sid) { $userAccess = $true }
        # The owner was verified above. OWNER RIGHTS is that same owner
        # for this object only, never a replacement for a private node SID.
        } elseif ($who -ne 'S-1-3-4' -and $who -notin $trusted -and ([int]$rule.FileSystemRights -band $unsafe)) {
            throw 'The installation or an ancestor can be changed by another user.'
        }
    }
    if ($private -and !$userAccess) { throw 'Missing private node user access.' }
}

function Get-AgentdromeEntry([string] $Path, [string] $Sid, [string] $Role) {
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        (!$item.PSIsContainer -and $item.LinkType -eq 'HardLink')) {
        throw 'Links and Windows reparse points are not permitted.'
    }
    Assert-AgentdromePermissions $item $Sid $Role
    return $item
}

function Resolve-AgentdromeDirectory([string] $Path, [string] $Sid, [string] $Role) {
    if ($Path -cnotmatch '^[a-zA-Z]:\\[^\\]' -or $Path.Substring(3) -match '[:%/*?"<>|\x00-\x1F]' -or
        $Path.EndsWith('\') -or $Path -match '[ .](\\|$)|\\\\' -or
        $Path -match '\\(CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(COM|LPT)[0-9\u00b9\u00b2\u00b3])\s*(\.|\\|$)' -or
        [IO.Path]::GetFullPath($Path) -cne $Path) {
        throw 'Use a canonical absolute local path, without a trailing backslash or environment variables.'
    }
    $root = [IO.Path]::GetPathRoot($Path)
    if ([IO.DriveInfo]::new($root).DriveType -notin 'Fixed','Removable','Ram') {
        throw 'A local disk is required.'
    }
    $prefix = $root
    foreach ($part in $Path.Substring(3).Split('\')) {
        $prefix = [IO.Path]::Combine($prefix, $part)
        $check = if ($prefix -ceq $Path) { $Role } else { 'Ancestor' }
        $item = Get-AgentdromeEntry $prefix $Sid $check
        if (!$item.PSIsContainer) { throw 'Expected a directory.' }
    }
    return $prefix
}

function Get-AgentdromeTree([string] $Root, [string] $Sid, [string] $Role) {
    $files = [Collections.Generic.Dictionary[string,string]]::new([StringComparer]::OrdinalIgnoreCase)
    $queue = [Collections.Generic.Stack[string]]::new()
    $queue.Push($Root)
    $left = 100000
    while ($queue.Count) {
        $entries = [IO.Directory]::EnumerateFileSystemEntries($queue.Pop()).GetEnumerator()
        try {
            while ($entries.MoveNext()) {
                $path = $entries.Current
                $left -= 1
                $relative = $path.Substring($Root.Length + 1).Replace('\', '/')
                if ($left -lt 0 -or $relative.Split('/').Length -gt 64 -or $relative -match '[\x00-\x1F:]') {
                    throw 'Unsupported file tree.'
                }
                $item = Get-AgentdromeEntry $path $Sid $Role
                if ($item.PSIsContainer) { $queue.Push($path); continue }
                $files.Add($relative, $path)
            }
        } finally { $entries.Dispose() }
    }
    return $files
}

function Assert-AgentdromePackage([string] $Root, [string] $Sid, [string] $Expected) {
    $files = Get-AgentdromeTree $Root $Sid 'Release'
    foreach ($needed in 'SHA256SUMS','README.zh-CN.md','agentdrome.exe','web/index.html','scripts/windows-service.ps1',
        'scripts/windows/files.ps1','scripts/windows/tasks.ps1') {
        if (!$files.ContainsKey($needed)) { throw "Incomplete Windows bundle. Missing $needed." }
    }
    $manifest = $files['SHA256SUMS']
    if ($Expected -notmatch '^[a-fA-F0-9]{64}$' -or
        [IO.FileInfo]::new($manifest).Length -gt 4MB -or
        (Get-FileHash -LiteralPath $manifest -Algorithm SHA256).Hash -ne $Expected) {
        throw 'The SHA256SUMS file does not match the independently verified digest.'
    }
    $guide = $files['README.zh-CN.md']
    [void]$files.Remove('SHA256SUMS')
    $plugins = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    # PowerShell can abandon a lazy ReadLines iterator when a check throws
    # or a pipeline stops early. Always release the handle before returning.
    $reader = [IO.StreamReader]::new($manifest, [Text.Encoding]::UTF8)
    try {
        while ($null -ne ($line = $reader.ReadLine())) {
            if ($line -cnotmatch '^([a-f0-9]{64})  ([A-Za-z0-9_.@+/\-]+)$') {
                throw 'Malformed Windows package manifest.'
            }
            $digest = $Matches[1]
            $relative = $Matches[2]
            if (!$files.ContainsKey($relative)) { throw 'Unexpected or duplicate manifest path.' }
            $file = $files[$relative]
            if ($relative -cne $file.Substring($Root.Length + 1).Replace('\','/') -or
                (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $digest) {
                throw 'Release file and manifest disagree.'
            }
            # The host resolves its bundled programs beside agentdrome.exe.
            if ($relative -match '^agentdrome-[^/]+\.exe$') { [void]$plugins.Add($relative) }
            [void]$files.Remove($relative)
        }
    } finally { $reader.Dispose() }
    if ($files.Count) { throw 'The release contains unlisted files.' }
    # Read the verified manifest member; do not execute the candidate host.
    $reader = [IO.StreamReader]::new($guide, [Text.Encoding]::UTF8)
    try { $title = $reader.ReadLine() }
    finally { $reader.Dispose() }
    if ($title -cnotmatch '^# Agentdrome ([0-9]+\.[0-9]+\.[0-9]+) \u00b7 x86_64-pc-windows-(gnu|msvc)$') {
        throw 'Expected a versioned Agentdrome Windows x64 node package.'
    }
    return [pscustomobject]@{ Version = [version]$Matches[1]; Plugins = $plugins }
}

function Get-AgentdromeColdDigest([string] $Directory, [string] $Sid) {
    # Exclude only the empty runtime lock held by the caller. Never return file
    # paths or per-file digests from the node's private data.
    $files = Get-AgentdromeTree $Directory $Sid 'Private'
    [void]$files.Remove('host.lock')
    $keys = [string[]]@($files.Keys)
    [Array]::Sort($keys, [StringComparer]::Ordinal)
    $rows = foreach ($key in $keys) {
        $digest = (Get-FileHash -LiteralPath $files[$key] -Algorithm SHA256).Hash
        "$digest  $key"
    }
    return Get-AgentdromeDigest ($rows -join [char]10)
}

function Get-AgentdromeMarkerStamp([string] $Directory, [string] $Sid) {
    $file = [IO.Path]::Combine($Directory,'endpoint.json')
    if (![IO.File]::Exists($file)) { return -1 }
    # Observe a publication without opening or logging the private endpoint.
    $entry = Get-AgentdromeEntry $file $Sid 'Private'
    return $entry.LastWriteTimeUtc.Ticks
}

function Test-AgentdromeTransition([string] $Action, [string] $Directory, [string] $Sid, [long] $LastMarker) {
    if ($Action -notin 'Start','Stop') { return $true }
    $busy = $false
    try {
        $file = [IO.File]::Open([IO.Path]::Combine($Directory,'host.lock'), 'Open', 'Read', 'None')
        $file.Dispose()
    } catch [IO.IOException] {
        # Only Windows ERROR_SHARING_VIOLATION is evidence of an open handle.
        if (($_.Exception.HResult -band 65535) -ne 32) { throw }
        $busy = $true
    }
    if ($Action -eq 'Stop') { return !$busy }
    $stamp = Get-AgentdromeMarkerStamp $Directory $Sid
    return $busy -and $stamp -ge 0 -and $stamp -ne $LastMarker
}
