<#
 Open the dashboard with simulated work to try it out. No real agent, account or project is involved.
 Everything lives in target\demo, which is made again each time.
 @param NoWindow Prepare everything without opening the dashboard.
#>
param([switch]$NoWindow)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$bin = Join-Path $root 'target\debug'
$demo = Join-Path $root 'target\demo'
$ettin = Join-Path $bin 'ettin.exe'

# Cargo reports progress on the error stream, which is not a failure
$ErrorActionPreference = 'Continue'
cargo build --quiet --manifest-path (Join-Path $root 'Cargo.toml')
if ($LASTEXITCODE -ne 0) { throw 'The build failed. If the demo is still open, stop its scheduler and close the window first.' }
$ErrorActionPreference = 'Stop'
if (Test-Path -LiteralPath $demo) {
	& $ettin --home "$demo\home" status | Out-Null
	if ($LASTEXITCODE -eq 0) { throw 'The demo scheduler is still running. Press "Turn ettin off" in the settings of the dashboard first.' }
	Remove-Item -LiteralPath $demo -Recurse -Force
}

$utf8 = New-Object Text.UTF8Encoding($false)
foreach ($folder in 'home\projects\game', 'home\projects\website', 'game\code', 'game\docs', 'website\code') { [void][IO.Directory]::CreateDirectory("$demo\$folder") }
$providers = foreach ($name in 'claude', 'codex') { "[providers.$name]`nadapter = 'fake'`nprogram = '$bin\ettin-fake-agent.exe'`n" }
[IO.File]::WriteAllText("$demo\home\config.toml", ($providers -join "`n"), $utf8)
$check = "[checks.build]`nprogram = 'cmd.exe'`nargs = ['/d', '/c', 'echo Build succeeded.']`nworkspace = 'code'`n"
[IO.File]::WriteAllText("$demo\home\projects\game\project.toml", "[workspaces]`ncode = '$demo\game\code'`ndocs = '$demo\game\docs'`n$check", $utf8)
[IO.File]::WriteAllText("$demo\home\projects\website\project.toml", "[workspaces]`ncode = '$demo\website\code'`n$check", $utf8)

<#
 Describe one simulated task.
 @param Id The task ID.
 @param Provider The provider.
 @param Fields More TOML fields of the task.
 @param Script What the simulated agent does.
 @return The TOML text.
#>
function New-DemoTask([string]$Id, [string]$Provider, [string]$Fields, [string]$Script) {
	return "`n[[task]]`nid = '$Id'`nprovider = '$Provider'`n$Fields`nbrief = '''`nSimulated work on $Id.`n``````script`n$Script`n```````n'''`n"
}

$game = "id = 'loader-fix'`nproject = 'game'`ntitle = 'Fix the asset loader'`nwindow_hours = 10`n"
$game += New-DemoTask 'fix' 'claude' "write = ['code']`nmachine = 'heavy'`nchecks = ['build']`ncriteria = ['loads-old-files']" "[[attempt]]`nedit = ['loader.txt']`ncheck = ['build']`nseconds = 20"
$game += New-DemoTask 'review' 'codex' "depends_on = ['fix']`nreviews = 'fix'`nread = ['code']" "[[attempt]]`nseconds = 10`nfindings = [{ severity = 'blocking', kind = 'technical', description = 'Files without a version crash the loader.' }]`n[[attempt]]`nseconds = 10"
$game += New-DemoTask 'license' 'claude' "read = ['docs']" "[[attempt]]`nseconds = 5`nstatus = 'blocked'`nfailure = 'decision'`nsummary = 'Two licenses would work. Please choose one.'`n[[attempt]]`nseconds = 5"
$site = "id = 'site-refresh'`nproject = 'website'`ntitle = 'Refresh the website'`n"
$site += New-DemoTask 'pages' 'codex' "write = ['code']`nmachine = 'heavy'`nchecks = ['build']" "[[attempt]]`nedit = ['index.txt']`ncheck = ['build']`nseconds = 15"
$site += New-DemoTask 'proofread' 'codex' "depends_on = ['pages']`nread = ['code']" "[[attempt]]`nseconds = 10"

& $ettin --home "$demo\home" start
if ($LASTEXITCODE -ne 0) { throw 'The scheduler did not start.' }
foreach ($entry in @{ 'loader-fix' = $game; 'site-refresh' = $site }.GetEnumerator()) {
	[IO.File]::WriteAllText("$demo\$($entry.Key).toml", $entry.Value, $utf8)
	& $ettin --home "$demo\home" submit "$demo\$($entry.Key).toml" --by demo
	if ($LASTEXITCODE -ne 0) { throw "The handoff $($entry.Key) was refused." }
}
if (-not $NoWindow) { Start-Process "$bin\ettin-ui.exe" -ArgumentList '--home', "`"$demo\home`"" }
