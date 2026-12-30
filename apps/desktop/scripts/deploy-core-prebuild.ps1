<#
  Builds the core of the next local deploy ahead, so that the deploy finds it stored and only checks and swaps it:
  deploy-core-build.ps1 -Ahead for the commit -Ref names, once that ref has stood still for -QuietMinutes. The deploy takes
  the stored core only when its own inputs are the same (deploy-core-artifact.mjs lookup), so one built for a commit nobody
  deploys is never installed.

  -Install, from the checkout that has -Ref checked out: a task without a schedule and two Git hooks that start it when that
  checkout commits or merges. Nothing runs until then. -Uninstall removes both.

  Thirty minutes: main's core changed 330 times in the 15 days to 2026-12-26. Building each at once would have served 22 of
  the 35 deploys that built a core, for 22 hours of building; waiting for thirty quiet minutes serves 20, for 10 hours.
  -QuietMinutes 0 builds now, for a deploy that is about to be asked for.

  It builds only while nothing else does and nobody uses the PC for something heavy (quiet.on beside the gate, a full-screen
  program, other programs on half the processors): it waits -IdleMinutes of that, and a build under way is told to stop as
  soon as it ends. `Disable-ScheduledTask 'Mixdog core prebuild'` switches it off: a build under way stops, none starts after.

  One prebuild builds at a time on this machine (deploy-core-build.ps1 holds core-prebuild.lock); a second one says so and
  ends. A build ends with the run that started it.

  One line per outcome goes to core-prebuild.log in the deploy's build folder, the last build's output beside it.
#>
[CmdletBinding()]
param(
    [string]$Ref = 'refs/heads/main',
    [double]$QuietMinutes = 30,
    [string]$Repo = '',
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\mixdog-desktop'),
    [double]$IdleMinutes = 2,
    # A script answering why no build ahead may run now, or nothing; for tests, which run beside real builds.
    [string]$ActivityProbe = '',
    [switch]$Install,
    [switch]$Uninstall
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'deploy-guard.ps1')
$helper = Join-Path $PSScriptRoot 'deploy-core-artifact.mjs'
if (-not $Repo) { $Repo = [string](Resolve-Path (Join-Path $PSScriptRoot '..\..\..')) }
$taskName = 'Mixdog core prebuild'
$hookMark = '# mixdog-core-prebuild'

function Invoke-Git {
    param([string[]]$Arguments)
    $output = @(& git -C $Repo @Arguments)
    if ($LASTEXITCODE -ne 0) { throw "git $($Arguments[0]) exited with $LASTEXITCODE" }
    return ($output -join "`n").Trim()
}

function Invoke-Helper {
    param([string[]]$Arguments)
    $text = (& node $helper @Arguments | Out-String)
    if ($LASTEXITCODE -ne 0) { throw "deploy-core-artifact $($Arguments[0]) exited with $LASTEXITCODE" }
    return ($text | ConvertFrom-Json)
}

if ($Install -or $Uninstall) {
    $hookDir = Invoke-Git @('rev-parse', '--path-format=absolute', '--git-path', 'hooks')
    $hooks = @('post-commit', 'post-merge' | ForEach-Object { Join-Path $hookDir $_ })
    $foreign = @($hooks | Where-Object { (Test-Path -LiteralPath $_) -and [IO.File]::ReadAllText($_) -notmatch [regex]::Escape($hookMark) })
    if ($Uninstall) {
        $hooks | Where-Object { $foreign -notcontains $_ } | ForEach-Object { Remove-Item -LiteralPath $_ -Force -ErrorAction SilentlyContinue }
        Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue
        Write-Host "removed the task '$taskName' and its hooks"
        return
    }
    if ($foreign.Count) { throw "$($foreign -join ', ') is another hook; add its start of the task '$taskName' by hand" }
    $gate = Resolve-CargoGate
    if (-not (Test-GateBuildsAhead $gate)) { throw "the build gate ($gate) does not know a build ahead; put the new one in place first" }
    if ((Invoke-Git @('rev-parse', '--symbolic-full-name', 'HEAD')) -ne $Ref) { throw "$Repo does not have $Ref checked out" }
    $pwsh = (Get-Command pwsh.exe -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
    # conhost --headless opens no window; the task's process outlives the shell whose commit started it.
    $action = New-ScheduledTaskAction -Execute "$env:SystemRoot\System32\conhost.exe" -Argument "--headless `"$pwsh`" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File `"$PSCommandPath`" -Repo `"$Repo`" -Ref $Ref -QuietMinutes $QuietMinutes -IdleMinutes $IdleMinutes -InstallDir `"$($InstallDir.TrimEnd('\'))`""
    $principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive -RunLevel Limited
    $settings = New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -Priority 7
    Register-ScheduledTask -TaskName $taskName -Action $action -Principal $principal -Settings $settings -Force | Out-Null
    $hook = "#!/bin/sh`n$hookMark (apps/desktop/scripts/deploy-core-prebuild.ps1 -Install)`n" +
        "[ `"`$(git symbolic-ref -q HEAD)`" = $Ref ] && MSYS_NO_PATHCONV=1 schtasks.exe /Run /TN '$taskName' >/dev/null 2>&1`nexit 0`n"
    foreach ($path in $hooks) { [IO.File]::WriteAllText($path, $hook) }
    Write-Host "installed the task '$taskName', started by commits and merges on $Ref in $Repo"
    return
}

# Windows PowerShell has no Process.Parent, so its own build's cargo would count as another one's.
if ($PSVersionTable.PSVersion.Major -lt 7) { throw 'a build ahead needs PowerShell 7 (pwsh)' }

function Reset-Idle { $script:idleSince = $null; $script:sample = $null; $script:heavy = 0 }

# The commit -Ref names and when it began to (its reflog's last entry; a ref without one counts from the commit).
function Get-RefTip {
    $entry = Invoke-Git @('reflog', 'show', '-1', '--date=unix', '--format=%H %gd', $Ref)
    if ($entry -match '^(\S+) .*@\{(\d+)\}$') { $commit = $Matches[1]; $since = [long]$Matches[2] }
    else { $commit, $since = (Invoke-Git @('log', '-1', '--format=%H %ct', $Ref)) -split ' ' }
    return [pscustomobject]@{ Commit = $commit; Since = [DateTimeOffset]::FromUnixTimeSeconds([long]$since) }
}

# Why no build ahead may run now, or nothing. -Own is the running build ahead, whose own cargo does not count.
function Get-BusyReason {
    param([int]$Own = 0)
    if ($ActivityProbe) { return & $ActivityProbe }
    if ($gate -and (Test-Path -LiteralPath (Join-Path (Split-Path -Parent $gate) 'quiet.on'))) { return 'quiet.on' }
    if (Test-DeployClaimLive (Get-InstallClaimPath $InstallDir)) { return 'a deploy runs' }
    foreach ($cargo in @(Get-Process -Name cargo -ErrorAction SilentlyContinue)) {
        $at = $cargo
        while ($at -and $at.Id -ne $Own) { $at = $at.Parent }
        if (-not $at) { return 'another build runs' }
    }
    $state = 0
    # 2 a full-screen program, 3 a full-screen Direct3D one, 4 a presentation.
    if ([Mixdog.Shell]::SHQueryUserNotificationState([ref]$state) -eq 0 -and $state -in 2, 3, 4) { return 'a full-screen program' }
    # Two samples in a row, so that a moment's burst ends nothing.
    $now = @{}
    foreach ($process in Get-Process) {
        if ($process.ProcessName -notmatch '^(cargo|rustc|rustc-slot|buildcache|sccache|rust-lld|link|cl|build-script-.*|Idle)$' -and $null -ne $process.CPU) { $now[$process.Id] = $process.CPU }
    }
    $at = [DateTime]::UtcNow
    if ($script:sample) {
        $used = 0
        foreach ($id in $now.Keys) { if ($script:sample.ContainsKey($id)) { $used += [Math]::Max(0, $now[$id] - $script:sample[$id]) } }
        $heavy = $used / ($at - $script:sampledAt).TotalSeconds / [Environment]::ProcessorCount -ge 0.5
        $script:heavy = if ($heavy) { $script:heavy + 1 } else { 0 }
    }
    $script:sample = $now
    $script:sampledAt = $at
    if ($script:heavy -ge 2) { return 'the PC is busy' }
}

Add-Type -Namespace Mixdog -Name Shell -MemberDefinition '[DllImport("shell32.dll")] public static extern int SHQueryUserNotificationState(out int state);'
Reset-Idle
$scheduler = New-Object -ComObject Schedule.Service
$scheduler.Connect()
# Whether the installed task is disabled or gone. While a run of it lasts its state stays Running, also once it is disabled.
function Test-TaskOff { try { return -not $scheduler.GetFolder('\').GetTask($taskName).Enabled } catch [IO.FileNotFoundException] { return $true } }
$installed = -not $ActivityProbe -and -not (Test-TaskOff)
function Test-SwitchedOff { return $installed -and (Test-TaskOff) }
$build = $null
$gate = Resolve-CargoGate
$where = Invoke-Helper @('--action=locations', "--gate=$gate")
New-Item -ItemType Directory -Force -Path $where.root | Out-Null
$resultPath = Join-Path $where.root "core-prebuild.$PID.json"
$buildLog = Join-Path $where.root 'core-prebuild-build.log'
# Heard by the build this run started alone; the event deploys set would end another run's.
$stop = [Threading.EventWaitHandle]::new($false, 'ManualReset', "$(Get-CoreBuildLockName)-stop-$PID")
$runner = (Get-Process -Id $PID).Path

try {
    while (-not (Test-SwitchedOff)) {
        $tip = Get-RefTip
        $rest = $tip.Since.AddMinutes($QuietMinutes) - [DateTimeOffset]::UtcNow
        if ($rest -gt [TimeSpan]::Zero) { Start-Sleep -Milliseconds ([Math]::Ceiling($rest.TotalMilliseconds)); Reset-Idle; continue }
        if (Get-BusyReason) { $idleSince = $null; Start-Sleep -Seconds 5; continue }
        if (-not $idleSince) { $idleSince = [DateTime]::UtcNow }
        if ([DateTime]::UtcNow -lt $idleSince.AddMinutes($IdleMinutes)) { Start-Sleep -Seconds 5; continue }

        [void]$stop.Reset()
        $build = Start-Process -FilePath $runner -WindowStyle Hidden -PassThru -ArgumentList @(
            '-NoLogo', '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass',
            '-File', "`"$(Join-Path $PSScriptRoot 'deploy-core-build.ps1')`"", '-Ahead', '-Supervisor', $PID,
            '-Repo', "`"$Repo`"", '-Commit', $tip.Commit, '-ResultPath', "`"$resultPath`"", '-LogPath', "`"$buildLog`"",
            '-CargoGate', "`"$gate`"", '-InstalledCore', "`"$(Join-Path $InstallDir 'resources\core\mixdogd.exe')`""
        )
        $superseded = $false
        $gaveWay = ''
        $seen = $tip.Commit
        while (-not $build.WaitForExit(1000)) {
            $busy = if (Test-SwitchedOff) { 'switched off' } else { Get-BusyReason -Own $build.Id }
            if ($busy) { $gaveWay = $busy; [void]$stop.Set(); $build.WaitForExit(); break }
            $now = (Get-RefTip).Commit
            if ($now -eq $seen) { continue }
            $seen = $now
            $superseded = -not (Invoke-Helper @('--action=same-core', "--repo=$Repo", "--left=$($tip.Commit)", "--right=$now", "--store=$($where.store)"))
            if ($superseded) { [void]$stop.Set(); $build.WaitForExit() }
        }
        Reset-Idle
        $result = Get-Content -LiteralPath $resultPath -Raw -Encoding UTF8 | ConvertFrom-Json
        Remove-Item -LiteralPath $resultPath -Force
        if ($result.busy) {
            Write-Host $result.detail
            break
        }
        $outcome = if ($result.exitCode -eq 0) { if ($result.reused) { 'stored before' } else { 'built' } }
        elseif ($superseded) { "$Ref moved" }
        elseif ($gaveWay) { "gave way: $gaveWay" }
        else { "not built: $($result.detail)" }
        Add-Content -LiteralPath (Join-Path $where.root 'core-prebuild.log') -Encoding utf8 -Value ("{0:o}`t{1}`t{2}`t{3}" -f [DateTime]::Now, $tip.Commit, [Math]::Round($result.elapsedMs / 1000), $outcome)
        # A deploy that wanted the worktree builds what it needs itself; a commit that does not build waits for the next one.
        if ($result.exitCode -ne 0 -and -not $superseded -and -not $gaveWay) { break }
        if ($gaveWay) { continue }
        if ((Get-RefTip).Commit -eq $tip.Commit) { break }
    }
}
finally {
    # Ctrl+C too: the build under way is told to stop, and its answer goes.
    if ($build -and -not $build.HasExited) { [void]$stop.Set(); $build.WaitForExit() }
    Remove-Item -LiteralPath $resultPath -Force -ErrorAction SilentlyContinue
}
