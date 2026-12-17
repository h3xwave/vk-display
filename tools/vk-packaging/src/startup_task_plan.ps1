$ErrorActionPreference = 'Stop'
function IsMissingTask($errorRecord) {
    $exception = $errorRecord.Exception
    while ($null -ne $exception) {
        if ($exception.HResult -eq -2147024894) { return $true } # HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND).
        $exception = $exception.InnerException
    }
    return $false
}
function IsEmptyDuration($value) {
    return (([string]$value) -ceq '' -or ([string]$value) -ceq 'PT0S')
}
function IdentityFact($observed, $expected) {
    foreach ($identity in $expected) {
        if ([string]::Equals([string]$observed, [string]$identity, [StringComparison]::OrdinalIgnoreCase)) {
            return 'match'
        }
    }
    if (([string]$observed) -match '^S-[0-9]+(-[0-9]+)+$') { return 'different' }
    # Do not translate an unknown account name via directory services.
    return 'uncertain'
}
function QueryExact($root, $wanted) {
    try {
        $task = $root.GetTask([string]$wanted.name)
    } catch {
        if (IsMissingTask $_) { return @{presence='missing'} }
        return @{presence='unknown'}
    }

    $facts = @{
        presence='found'; registration='uncertain'; action='uncertain';
        principal='uncertain'; trigger='uncertain'; settings='uncertain'
    }
    try {
        if (-not [string]::Equals([string]$task.Name, [string]$wanted.name, [StringComparison]::Ordinal) -or
            -not [string]::Equals([string]$task.Path, ('\' + $wanted.name), [StringComparison]::Ordinal)) {
            $facts.registration='different'; return $facts
        }
        $facts.registration='match'
        $definition=$task.Definition
        $actions=$definition.Actions
        if ($actions.Count -ne 1) { $facts.action='different'; return $facts }
        $act=$actions.Item(1)
        if ([int]$act.Type -ne 0) { $facts.action='different'; return $facts } # TASK_ACTION_EXEC
        $actualExe=[string]$act.Path
        if (-not $wanted.boot -and $actualExe.StartsWith('"') -and $actualExe.EndsWith('"')) {
            $actualExe=$actualExe.Substring(1,$actualExe.Length-2)
        }
        $argumentMatch=$false
        foreach ($arguments in @($wanted.arguments)) {
            if ([string]::Equals([string]$act.Arguments, [string]$arguments, [StringComparison]::Ordinal)) {
                $argumentMatch=$true
                break
            }
        }
        if (-not [string]::Equals($actualExe, [string]$wanted.exe, [StringComparison]::OrdinalIgnoreCase) -or
            -not $argumentMatch -or
            -not [string]::Equals([string]$act.WorkingDirectory, [string]$wanted.directory, [StringComparison]::OrdinalIgnoreCase)) {
            $facts.action='different'; return $facts
        }
        $facts.action='match'

        $principal=$definition.Principal
        if ([int]$principal.LogonType -ne $wanted.logon -or [int]$principal.RunLevel -ne $wanted.level) {
            $facts.principal='different'; return $facts
        }
        $facts.principal=IdentityFact $principal.UserId @($wanted.identities)
        if ($facts.principal -ne 'match') { return $facts }

        $triggers=$definition.Triggers
        if ($triggers.Count -ne 1) { $facts.trigger='different'; return $facts }
        $trigger=$triggers.Item(1)
        if ([int]$trigger.Type -ne $wanted.trigger) { $facts.trigger='different'; return $facts }
        if (-not $trigger.Enabled -or
            -not (IsEmptyDuration $trigger.Delay) -or
            -not (IsEmptyDuration $trigger.Repetition.Interval) -or
            -not (IsEmptyDuration $trigger.Repetition.Duration) -or
            ([string]$trigger.StartBoundary) -cne '' -or
            ([string]$trigger.EndBoundary) -cne '') { return $facts }
        if (-not $wanted.boot -and ([string]$trigger.UserId) -cne '' -and
            (IdentityFact $trigger.UserId @($wanted.identities)) -ne 'match') { return $facts }
        $facts.trigger='match'

        if ($wanted.boot) {
            $s=$definition.Settings
            if ([int]$s.MultipleInstances -ne 2 -or ([string]$s.ExecutionTimeLimit) -cne 'PT0S' -or
                $s.DisallowStartIfOnBatteries -or $s.StopIfGoingOnBatteries) {
                $facts.settings='different'; return $facts
            }
        }
        # The login registration did not set explicit scheduler settings.
        $facts.settings='match'
    } catch {
        # Definition access errors or unexpected COM shapes stay uncertain.
    }
    return $facts
}

$inputPlan=Microsoft.PowerShell.Utility\ConvertFrom-Json -InputObject ([Console]::In.ReadToEnd())
$output=@{login=@{presence='unknown'}; boot=@{presence='unknown'}}
try {
    $service=Microsoft.PowerShell.Utility\New-Object -ComObject 'Schedule.Service'
    $null=$service.Connect()
    $root=$service.GetFolder('\')

    if ($null -ne $inputPlan.login) {
        $user=$null
        try {
            $user=[Security.Principal.WindowsIdentity]::GetCurrent()
            $wanted=@{
                name=[string]$inputPlan.login.name; exe=[string]$inputPlan.login.exe;
                arguments=@($inputPlan.login.arguments); directory=''; boot=$false;
                logon=3; level=0; trigger=9; identities=@($user.User.Value)
            }
            if ($wanted.name -cmatch '^VKDisplay-[0-9a-f]{16}$' -and
                $user.User.Value -cmatch '^S-[0-9]+(-[0-9]+)+$') {
                $output.login=QueryExact $root $wanted
            }
        } catch {
            # Keep the boot lookup independent of uncertain login identity.
        } finally {
            if ($null -ne $user) { $user.Dispose() }
        }
    }
    $programFiles=[Environment]::GetFolderPath([Environment+SpecialFolder]::ProgramFiles)
    if ($programFiles -cmatch '^[A-Za-z]:\\') {
        $bootRoot=[IO.Path]::Combine($programFiles,'VK Display Protected Boot')
        $bootExe=[IO.Path]::Combine($bootRoot,'vk-daemon.exe')
        $bootCfg=[IO.Path]::Combine($bootRoot,'boot.toml')
        $arg='serve --boot-profile --no-tray --config "'+$bootCfg+'"'
        $wanted=@{
            name='VK Display Protected Boot'; exe=$bootExe; arguments=@($arg,($arg+' --usb'));
            directory=$bootRoot; boot=$true; logon=5; level=1; trigger=8;
            identities=@('S-1-5-18','SYSTEM','NT AUTHORITY\SYSTEM')
        }
        $output.boot=QueryExact $root $wanted
    }
} catch {
    # No raw task data, account details or COM error text reach stdout.
}
$output | Microsoft.PowerShell.Utility\ConvertTo-Json -Compress -Depth 4
