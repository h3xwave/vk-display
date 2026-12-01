#Requires -Version 5.1
[CmdletBinding(SupportsShouldProcess=$true, ConfirmImpact='High', DefaultParameterSetName='Status')]
param(
    [Parameter(Mandatory,ParameterSetName='Enable')][switch] $Enable,
    [Parameter(Mandatory,ParameterSetName='Enable')][string] $BinaryPath,
    [Parameter(Mandatory,ParameterSetName='Enable')]
    [ValidatePattern('^[A-Fa-f0-9]{64}$')][string] $BinarySha256,
    [Parameter(ParameterSetName='Enable')][switch] $Usb,
    [Parameter(Mandatory,ParameterSetName='Disable')][switch] $Disable,
    [Parameter(ParameterSetName='Status')][switch] $Status
)

$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if ($env:OS -ne 'Windows_NT' -or -not [Environment]::Is64BitProcess -or $PSVersionTable.PSEdition -ne 'Desktop') {
    throw 'Use 64-bit Windows PowerShell 5.1.'
}
$admins=[Security.Principal.SecurityIdentifier]::new('S-1-5-32-544')
$system=[Security.Principal.SecurityIdentifier]::new('S-1-5-18')
$trustedInstallerSid='S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464'
$principal=[Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (($Enable -or $Disable) -and -not $principal.IsInRole($admins)) {
    throw 'Start Windows PowerShell as administrator, then retry. This script never elevates itself.'
}
Import-Module -Name (Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\Modules\ScheduledTasks\ScheduledTasks.psd1')
$taskName='VK Display Protected Boot'
$programFiles=[Environment]::GetFolderPath([Environment+SpecialFolder]::ProgramFiles)
$root=Join-Path $programFiles 'VK Display Protected Boot'
$exe=Join-Path $root 'vk-daemon.exe'
$cfg=Join-Path $root 'boot.toml'
$arg='serve --boot-profile --no-tray --config "'+$cfg+'"'
$old=Get-ScheduledTask -TaskPath '\' -TaskName $taskName -ErrorAction SilentlyContinue
if ($PSCmdlet.ParameterSetName -eq 'Status') {
    if ($null -eq $old) { Write-Output 'Protected boot is not registered.' }
    else { $old | Select-Object TaskName,State,Principal,Actions,Triggers }
    return
}
function Assert-RegularPath([string] $Path) {
    $item=Get-Item -LiteralPath $Path -Force
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "Reparse points are not allowed: $Path"
    }
    return $item
}
function Assert-ProtectedParent([string] $Path, [long] $WriteMask) {
    $null=Assert-RegularPath $Path
    $acl=Get-Acl -LiteralPath $Path
    $trusted=@($admins.Value,$system.Value,$trustedInstallerSid)
    $owner=$acl.GetOwner([Security.Principal.SecurityIdentifier]).Value
    if ($trusted -notcontains $owner) {throw "Unexpected owner: $Path"}
    # Allow normal read/execute, deny deployment on a permissive Program Files ACL.
    foreach ($ace in $acl.GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])) {
        if ($ace.AccessControlType -eq 'Allow' -and
            ($ace.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) -eq 0 -and
            $trusted -notcontains $ace.IdentityReference.Value -and
            ([long]$ace.FileSystemRights -band $WriteMask) -ne 0) {
            throw "Program Files permits non-admin writes; refusing: $Path"
        }
    }
}

if ($Disable) {
    if ($null -eq $old) { return }
    $actions=@($old.Actions)
    if ($actions.Count -ne 1 -or $actions[0].Execute -cne $exe -or
        @('S-1-5-18','SYSTEM','NT AUTHORITY\SYSTEM') -notcontains $old.Principal.UserId -or
        @($arg,($arg+' --usb')) -cnotcontains $actions[0].Arguments) {
        throw 'Name collision: the task is not the protected VK Display task. Nothing was changed.'
    }
    if ($PSCmdlet.ShouldProcess($taskName,'Stop and unregister the boot task (retain installed files)')) {
        if ($old.State -eq 'Running') { Stop-ScheduledTask -TaskPath '\' -TaskName $taskName }
        Unregister-ScheduledTask -TaskPath '\' -TaskName $taskName -Confirm:$false
    }
    return
}
if ($null -ne $old -or (Test-Path -LiteralPath $root)) {
    throw 'Task or protected install directory already exists. Refusing to overwrite or reuse it.'
}
if (-not $PSCmdlet.ShouldProcess("$taskName -> $exe",'Install the verified binary and register a SYSTEM startup task without starting it now')) {return}
Assert-ProtectedParent $programFiles 0x000D0156
$dir=[IO.DirectoryInfo]::new($programFiles).Parent
while ($null -ne $dir) {
    # An ancestor must not grant ordinary users the right to delete or replace children.
    Assert-ProtectedParent $dir.FullName 0x000D0040
    $dir=$dir.Parent
}

$source=Assert-RegularPath $BinaryPath
if ($source.PSIsContainer -or $source.Name -ine 'vk-daemon.exe' -or
    $source.FullName.StartsWith('\') -or $source.LinkType) {throw 'Supply a local, regular vk-daemon.exe.'}
$read=[IO.File]::Open($source.FullName,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
try {
    if ($read.Length -lt 1024 -or $read.Length -gt 64MB) {throw 'Unexpected binary size.'}
    $bytes=[byte[]]::new([int]$read.Length)
    $n=0
    while ($n -lt $bytes.Length) {
        $chunk=$read.Read($bytes,$n,$bytes.Length-$n)
        if ($chunk -le 0) {throw 'Unexpected end of binary.'}
        $n+=$chunk
    }
} finally { $read.Dispose() }
$pe=[BitConverter]::ToInt32($bytes,60)
if ($bytes[0] -ne 77 -or $bytes[1] -ne 90 -or $pe -lt 64 -or $pe -gt $bytes.Length-24 -or
    [BitConverter]::ToUInt32($bytes,$pe) -ne 0x4550 -or [BitConverter]::ToUInt16($bytes,$pe+4) -ne 0x8664) {
    throw 'Expected an x64 Windows PE executable.'
}
$sha=[Security.Cryptography.SHA256]::Create()
try { $actual=[BitConverter]::ToString($sha.ComputeHash($bytes)).Replace('-','') }
finally { $sha.Dispose() }
if ($actual -ine $BinarySha256) {throw 'Binary hash mismatch. Nothing was installed.'}

$security=[Security.AccessControl.DirectorySecurity]::new()
$security.SetAccessRuleProtection($true,$false)
$security.SetOwner($admins)
foreach ($sid in @($admins,$system)) {
    $security.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
        $sid,'FullControl','ContainerInherit,ObjectInherit','None','Allow'))
}
$null=[IO.Directory]::CreateDirectory($root,$security)
$null=Assert-RegularPath $root
$verified=Get-Acl -LiteralPath $root
$allowed=@($admins.Value,$system.Value)
if (-not $verified.AreAccessRulesProtected -or $allowed -notcontains $verified.GetOwner([Security.Principal.SecurityIdentifier]).Value -or
    @($verified.GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier]) |
        Where-Object { $allowed -notcontains $_.IdentityReference.Value }).Count -ne 0) {
    throw 'Protected directory verification failed; nothing was registered.'
}
$write=[IO.File]::Open($exe,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::None)
try { $write.Write($bytes,0,$bytes.Length); $write.Flush($true) }
finally { $write.Dispose() }

if ($Usb) { $arg+=' --usb' }
$action=New-ScheduledTaskAction -Execute $exe -Argument $arg -WorkingDirectory $root
$trigger=New-ScheduledTaskTrigger -AtStartup
$who=New-ScheduledTaskPrincipal -UserId 'S-1-5-18' -LogonType ServiceAccount -RunLevel Highest
$settings=New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
Register-ScheduledTask -TaskPath '\' -TaskName $taskName -Action $action -Trigger $trigger -Principal $who -Settings $settings -ErrorAction Stop | Out-Null
Write-Output 'Registered. It will start at next boot; no device was accessed now.'
