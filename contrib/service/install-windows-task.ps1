# Agent Console as a Windows scheduled task: starts at logon, restarts the web server if it
# crashes (a clean stop with --stop exits 0 and is not restarted), and logs to
# <clone>\state\console.log.
#
#   cargo build --release
#   powershell -ExecutionPolicy Bypass -File contrib\service\install-windows-task.ps1
#   powershell -ExecutionPolicy Bypass -File contrib\service\install-windows-task.ps1 -Uninstall
#
# Stop everything (web server, engine host, every agent): target\release\agent-console.exe --stop
param([switch]$Uninstall, [string]$Name = "Agent Console")
$ErrorActionPreference = "Stop"
if ($Uninstall) {
    Unregister-ScheduledTask -TaskName $Name -Confirm:$false
    "removed the scheduled task '$Name' (the console keeps running until you stop it)"
    return
}
$repo = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$exe = Join-Path $repo "target\release\agent-console.exe"
if (-not (Test-Path $exe)) { throw "build it first: cargo build --release ($exe not found)" }
New-Item -ItemType Directory -Force (Join-Path $repo "state") | Out-Null
$log = Join-Path $repo "state\console.log"
# A hidden PowerShell runs the web server, appends its output to the log, and starts it again
# after a crash (non-zero exit). The engine host it starts keeps the agents across restarts.
$loop = "do { & '$exe' *>> '$log'; `$c = `$LASTEXITCODE; if (`$c -ne 0) { Start-Sleep 2 } } while (`$c -ne 0)"
$action = New-ScheduledTaskAction -Execute "powershell.exe" -Argument "-NoProfile -WindowStyle Hidden -Command `"$loop`"" -WorkingDirectory $repo
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
    -ExecutionTimeLimit ([TimeSpan]::Zero) -Hidden
Register-ScheduledTask -TaskName $Name -Action $action -Trigger $trigger -Settings $settings `
    -Description "Agent Console web server ($repo)" -Force | Out-Null
Start-ScheduledTask -TaskName $Name
"registered and started '$Name': http://127.0.0.1:4810  (log: $log)"
