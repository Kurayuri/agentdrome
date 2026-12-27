#Requires -Version 5.1
<#
.SYNOPSIS
Manage an initialized Windows node under the current user's interactive logon.
.DESCRIPTION
Every change is a preview unless both -Apply and its matching -Expect digest
are supplied. Install, Upgrade and Rollback leave the task disabled. Keep the
old and new releases and a tested private backup of the stopped node.
#>
[CmdletBinding()]
param(
    [ValidateSet('Status','Install','Upgrade','Rollback','Enable','Disable','Start','Stop','Uninstall')]
    [string] $Action = 'Status',
    [Parameter(Mandatory)][string] $DataDirectory,
    [string] $Release,
    [string] $ManifestSha256,
    [ValidateRange(1,65535)][int] $Port,
    [string] $PeerListen,
    [switch] $Apply,
    [string] $Expect
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'Use Windows PowerShell or PowerShell on Windows.'
}
. (Join-Path $PSScriptRoot 'windows/files.ps1')
. (Join-Path $PSScriptRoot 'windows/tasks.ps1')
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
try {
    if ($identity.IsSystem -or $identity.IsAnonymous -or !$identity.IsAuthenticated) {
        throw 'Run in your interactive Windows user account.'
    }
    $result = Invoke-AgentdromeService -Sid $identity.User.Value @PSBoundParameters
    $result | ConvertTo-Json -Depth 5
} finally { $identity.Dispose() }
