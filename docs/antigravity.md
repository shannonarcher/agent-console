# Isolated Antigravity and Codex rehearsal

## Start a mock console on Windows

Build the frontend and both Rust binaries. Copy the executables and the
matching `static` directory into an empty folder. In a fresh PowerShell
window, set `$build` to that folder. The launcher uses a disposable home,
a temporary projects directory and loopback ports. Keep this window open
to stop the instance.

```powershell
$ErrorActionPreference = 'Stop'
$build = (Resolve-Path '.\fixture-build').Path
$root = Join-Path ([IO.Path]::GetTempPath()) ('ac-fixture-' + [guid]::NewGuid().ToString('N'))
$web = Join-Path $build 'agent-console.exe'
foreach ($path in @($web, "$build\agent-console-host.exe", "$build\static\app.js")) {
    if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing $path" }
}
foreach ($folder in 'home','tmp','state','projects\demo','updates') {
    New-Item -ItemType Directory -Path "$root\$folder" -Force | Out-Null
}
$socket = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
$socket.Start()
$port = $socket.LocalEndpoint.Port
$socket.Stop()
$start = [Diagnostics.ProcessStartInfo]::new($web)
$start.WorkingDirectory = $root
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
$start.EnvironmentVariables.Clear()
$gitDir = Split-Path (Get-Command git.exe).Source
$vars = @{
    SystemRoot=$env:SystemRoot; ComSpec=$env:ComSpec
    PATH="$gitDir;$env:SystemRoot\System32"; PATHEXT='.EXE;.CMD;.BAT'
    HOME="$root\home"; USERPROFILE="$root\home"; APPDATA="$root\home"
    LOCALAPPDATA="$root\home"; TEMP="$root\tmp"; TMP="$root\tmp"
    GIT_CONFIG_NOSYSTEM='1'; GIT_CONFIG_GLOBAL='NUL'
    HOST='127.0.0.1'; PORT="$port"; HOST_PORT='0'; ENGINES='mock'
    HOST_BIN="$build\agent-console-host.exe"; STATIC_DIR="$build\static"
    STATE_DIR="$root\state"; PROJECTS_DIR="$root\projects"
    AGENT_CWD="$root\projects"; UPDATE_BASE_URL="$root\updates"
}
foreach ($key in $vars.Keys) { $start.EnvironmentVariables[$key] = $vars[$key] }
$instance = [Diagnostics.Process]::Start($start)
Start-Sleep -Seconds 2
if ($instance.HasExited) { throw 'Startup failed. Check the build and use a fresh port.' }
$url = "http://127.0.0.1:$port"
$health = Invoke-RestMethod "$url/healthz"
if (!$health.host_connected -or ($health.engines -join ',') -ne 'mock') { throw 'Unexpected host or engine list' }
$health
"$url  project $root\projects\demo"
```

Check that only `mock` is enabled and the host is connected. Open the printed
URL in a fresh browser profile. In New, choose Mock, enter the printed empty
demo folder, leave Git initialization on and create a parent. Create a child
from its menu and check for a separate branch under
`$root\projects\demo-worktrees`. Select Ask, send `approve` to the mock and
verify the approval card. Check token usage after allowing it, then send
`slow long answer please` and stop the turn.

Stop only this instance from the same PowerShell window.

```powershell
if ($instance.HasExited -or !(Get-NetTCPConnection -LocalAddress 127.0.0.1 -LocalPort $port -State Listen -OwningProcess $instance.Id)) {
    throw 'Cannot verify the isolated listener. Do not send a stop request.'
}
$start.Arguments = '--stop'
$stop = [Diagnostics.Process]::Start($start)
$stop.WaitForExit()
if ($stop.ExitCode -or !$instance.WaitForExit(10000)) { throw 'Check isolated shutdown' }
```

## Check routing without a provider account

Run `bun test tests/agentChoice.test.ts` for the picker and
`cargo test --locked --test antigravity_flow` for mixed routing. The Rust
test uses Python stand-ins for both CLIs. The browser test
`e2e/antigravity.spec.ts` runs against the mock engine in the isolated
Docker runner in `e2e/run.sh`. It supplies a model catalog over WebSocket
and checks model removal, replacement, approval, usage and cancellation.
These tests cannot verify account access or billing.

## Mixed children

The following are example MCP arguments for a **fixture-backed** host with
both engines available. The mock-only launcher above deliberately rejects
these engine names. Use only vetted stand-ins for `AGY_BIN` and `CODEX_BIN`
in an isolated mixed test. Setting `ENGINES=mock,codex,antigravity` can
start discovery immediately. Never rely on an empty state directory alone
to prevent access to provider accounts.

From a Codex parent, use `delegate` with a project under the disposable
projects directory.

```json
{"project":"demo","title":"Demo review","engine":"antigravity","task_class":"review","mode":"ask","brief":"Review the demo fixture. Report findings only."}
```

From a Google child in that project, use `spawn_agent` to request Astra.

```json
{"title":"Demo diagnosis","engine":"codex","model":"gpt-6.3-astra","mode":"ask","prompt":"Inspect the demo fixture and report."}
```

An explicit model overrides a class. This example requests Carbon even
though the feature class normally selects Neon.

```json
{"engine":"antigravity","task_class":"feature","model":"gemini-4-carbon-medium","mode":"ask","title":"Demo evidence","prompt":"Summarize the fixture logs."}
```

| Explicit Google task class | Exact ID | Intended scope |
| --- | --- | --- |
| `architecture`, `diagnosis`, `review` | `gemini-helium-high` | Cross-system reasoning |
| `feature`, `visual` | `gemini-4-neon-high` | Scoped features and visual iteration |
| `regression`, `logs`, `evidence` | `gemini-4-carbon-medium` | Bounded checks and evidence |

The console maps these classes to model IDs. Both MCP tools require an
explicit `engine: "antigravity"` for `task_class`. Omit `effort` for Google.
If the selected model is unavailable, refresh the catalog before retrying.
Without an override, delegate prefers the fixed engine, then the last
engine used, then the parent. Spawn prefers the parent first.
