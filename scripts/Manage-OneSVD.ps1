# Operate only this account's exact OneSVD tasks. Retain configuration and data.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][ValidateSet('Status','Start','Stop','Restart','Remove')][string]$Action
)
$ErrorActionPreference = 'Stop'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$prefix = "OneSVD-$($identity.User.Value)"
$exe = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'OneSVD\service\onesvd-rust.exe'
$tasks = @()
foreach ($role in 'Server','Tray') {
    $task = Get-ScheduledTask -TaskPath '\' -TaskName "$prefix-$role" -ErrorAction SilentlyContinue
    if (-not $task) { continue }
    if (@($task.Actions).Count -ne 1 -or $task.Actions[0].Execute -ne $exe) {
        throw "Unexpected task action for $prefix-$role. Check the task manually."
    }
    $tasks += $task
}
if (-not $tasks.Count) { throw 'No accessible OneSVD tasks found for the current account.' }
if ($Action -ne 'Status' -and -not $PSCmdlet.ShouldProcess($prefix, $Action)) { return }
if ($Action -in 'Stop','Restart','Remove') {
    foreach ($task in $tasks) {
        if ($task.State -in 'Running','Queued') {
            Stop-ScheduledTask -InputObject $task
            $deadline = [DateTime]::UtcNow.AddSeconds(15)
            while ((Get-ScheduledTask -TaskPath '\' -TaskName $task.TaskName).State -in 'Running','Queued') {
                if ([DateTime]::UtcNow -gt $deadline) { throw "Timed out stopping $($task.TaskName)." }
                Start-Sleep -Milliseconds 200
            }
        }
    }
}
foreach ($task in $tasks) {
    if ($Action -eq 'Remove') {
        Unregister-ScheduledTask -InputObject $task -Confirm:$false
        Write-Output "Removed $($task.TaskName). Application files, vault and cache retained."
        continue
    }
    if ($Action -in 'Start','Restart') { Start-ScheduledTask -InputObject $task }
    $current = Get-ScheduledTask -TaskPath '\' -TaskName $task.TaskName
    $info = Get-ScheduledTaskInfo -InputObject $current
    [PSCustomObject]@{
        TaskName = $current.TaskName
        LogonType = $current.Principal.LogonType
        State = $current.State
        LastRunTime = $info.LastRunTime
        LastTaskResult = $info.LastTaskResult
    }
}
