# Agent Console starts by itself when you log on (B20; ported from the public #10 fix).
# Per user only: a scheduled task "at logon" for the current user, or, where Windows does
# not let a standard user register one, a hidden shortcut in the user's Startup folder.
# No admin rights, no system PATH changes. A hidden PowerShell runs the console, appends
# its output to a log and starts it again after a crash (a non-zero exit).
#
#   cargo build --release
#   powershell -ExecutionPolicy Bypass -File contrib\service\install-windows-task.ps1
#   powershell -ExecutionPolicy Bypass -File contrib\service\install-windows-task.ps1 -Uninstall
#
# Another instance (its own port and state): point -Start at the .cmd that starts it, e.g.
#   ... install-windows-task.ps1 -Name "Agent Console 4833" -Start C:\path\to\start.cmd
# -NoStart registers it without starting it now (it starts at the next logon).
param(
    [switch]$Uninstall,
    [string]$Name = "Agent Console",
    # A .cmd/.bat/.exe that starts the console (default: this clone's release binary).
    [string]$Start = "",
    [string]$Log = "",
    [switch]$NoStart
)
$ErrorActionPreference = "Stop"
$startup = [Environment]::GetFolderPath("Startup")
$lnk = Join-Path $startup "$Name.lnk"

if ($Uninstall) {
    $gone = @()
    if (Get-ScheduledTask -TaskName $Name -ErrorAction SilentlyContinue) {
        Unregister-ScheduledTask -TaskName $Name -Confirm:$false
        $gone += "scheduled task '$Name'"
    }
    if (Test-Path $lnk) { Remove-Item $lnk; $gone += "Startup shortcut $lnk" }
    if ($gone.Count -eq 0) { "nothing to remove for '$Name'" } else { "removed: $($gone -join ', ') (a console already running keeps running)" }
    return
}

$repo = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
if (-not $Start) {
    $Start = Join-Path $repo "target\release\agent-console.exe"
    if (-not (Test-Path $Start)) { throw "build it first: cargo build --release ($Start not found)" }
}
$Start = (Resolve-Path $Start).Path
$dir = Split-Path $Start -Parent
if (-not $Log) {
    if ($Start -like "*.exe") {
        New-Item -ItemType Directory -Force (Join-Path $repo "state") | Out-Null
        $Log = Join-Path $repo "state\console.log"
    } else {
        $Log = Join-Path $dir "autostart.log"
    }
}
# Runs the start command and restarts it a few seconds after a crash (a clean exit is not
# restarted). No pipe: cmd's own `>>` writes the log, and the loop waits only for that cmd
# to end, so an engine host that outlives the web server (by design) can never hold the
# loop up (B20).
$cmdArgs = "/d /c `"`"$Start`" >> `"$Log`" 2>&1`""
$q = { param($s) "'" + ($s -replace "'", "''") + "'" }
$loop = "Set-Location -LiteralPath $(& $q $dir); while (`$true) { " +
    "`$p = Start-Process -FilePath cmd.exe -ArgumentList $(& $q $cmdArgs) -WindowStyle Hidden -PassThru; " +
    "`$null = `$p.Handle; `$p.WaitForExit(); if (`$p.ExitCode -eq 0) { break }; Start-Sleep 5 }"
# encoded, so no path or quote in the loop can break the task's argument line
$enc = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($loop))
$psArgs = "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -EncodedCommand $enc"

$how = $null
try {
    $action = New-ScheduledTaskAction -Execute "powershell.exe" -Argument $psArgs -WorkingDirectory $dir
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User "$env:USERDOMAIN\$env:USERNAME"
    $principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive -RunLevel Limited
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -Hidden
    Register-ScheduledTask -TaskName $Name -Action $action -Trigger $trigger -Principal $principal -Settings $settings `
        -Description "Agent Console ($Start), started at logon for $env:USERNAME" -Force | Out-Null
    if (Test-Path $lnk) { Remove-Item $lnk }
    $how = "scheduled task '$Name' (at logon, $env:USERNAME only)"
    if (-not $NoStart) { Start-ScheduledTask -TaskName $Name }
} catch {
    # a standard user may not be allowed a logon task: the Startup folder needs no rights
    $sh = New-Object -ComObject WScript.Shell
    $s = $sh.CreateShortcut($lnk)
    $s.TargetPath = "powershell.exe"
    $s.Arguments = $psArgs
    $s.WorkingDirectory = $dir
    $s.WindowStyle = 7
    $s.Description = "Agent Console ($Start)"
    $s.Save()
    $how = "Startup folder shortcut $lnk (a logon task was refused: $($_.Exception.Message))"
    if (-not $NoStart) { Start-Process powershell.exe -ArgumentList $psArgs -WindowStyle Hidden -WorkingDirectory $dir }
}
"installed: $how"
"starts: $Start   log: $Log"
if ($NoStart) { "not started now: it starts at your next logon" }
