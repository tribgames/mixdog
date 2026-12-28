<#
  Builds the core a local deploy installs from one frozen commit, in the deploy's own worktree, and stores the two
  programs by what went into them (deploy-core-artifact.mjs). A stored artifact of the same inputs is used as it is.

  One build at a time for this user: the worktree belongs to the deploy alone, and a checkout under a running cargo
  would mix two commits. The mutex is released by the OS when this process dies, so a killed build blocks nothing.
  -Ahead (deploy-core-prebuild.ps1) builds a core no deploy has asked for yet: it never waits for the worktree, takes only
  what other builds leave (cargo-gate.ps1, MIXDOG_GATE_PREBUILD), and ends as soon as a deploy's build wants the worktree or
  -Supervisor is gone. What it compiled stays in the target, so that deploy goes on from there. Only one runs on this
  machine: it holds core-prebuild.lock, and another leaves its log alone and answers `busy`.
  Writes -ResultPath (exitCode, artifactDir, reused, buildMs) whatever happens, unless its supervisor is gone.
#>
[CmdletBinding()]
param(
    # A checkout (or snapshot worktree) of the repository whose object store holds -Commit.
    [Parameter(Mandatory)][string]$Repo,
    [Parameter(Mandatory)][string]$Commit,
    [Parameter(Mandatory)][string]$ResultPath,
    # The checkout whose ignored build inputs (deploy-core-artifact.mjs PRIVATE_INPUTS) the build gets; -Repo by default.
    [string]$PrivateRoot = '',
    [string]$LogPath = '',
    [string]$CargoGate = '',
    [string]$CoreProfile = 'release-local',
    # The installed mixdogd: its artifact is kept when the store is pruned.
    [string]$InstalledCore = '',
    [switch]$Ahead,
    # The process an ahead build belongs to: it ends when that one does, or sets the event `<lock name>-stop-<pid>`.
    [int]$Supervisor = 0
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'deploy-guard.ps1')
$helper = Join-Path $PSScriptRoot 'deploy-core-artifact.mjs'
$startedAt = [DateTime]::UtcNow.ToString('o')
$total = [Diagnostics.Stopwatch]::StartNew()
$result = [ordered]@{ exitCode = 1; commit = $Commit; artifactDir = ''; reused = $false; buildMs = $null; detail = '' }
$messagesPath = "$ResultPath.cargo.jsonl"

$logging = -not $Ahead
function Write-Log {
    param([string]$Text)
    if ($LogPath -and $logging) { Add-Content -LiteralPath $LogPath -Value $Text -Encoding utf8 }
}

# The helper's JSON answer; a non-zero exit is an error carrying what it printed.
function Invoke-Helper {
    param([string[]]$Arguments)
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $output = @(& node $helper @Arguments 2>&1)
        $code = $LASTEXITCODE
    }
    finally { $ErrorActionPreference = $previous }
    $text = ($output | ForEach-Object { "$_" }) -join "`n"
    if ($code -ne 0) { throw "deploy-core-artifact $($Arguments[0]) failed: $text" }
    return ($text | ConvertFrom-Json)
}

$lockName = Get-CoreBuildLockName
$mutex = [Threading.Mutex]::new($false, $lockName)
$stop = [Threading.EventWaitHandle]::new($false, 'ManualReset', "$lockName-stop")
$owned = $false
$aheadLock = $null
$parent = $null
$over = [Threading.ManualResetEvent]::new($false)
$watcher = $null
try {
    $gate = if ($CargoGate -and (Test-Path -LiteralPath $CargoGate -PathType Leaf)) { $CargoGate } else { '' }
    if ($Ahead -and -not (Test-GateBuildsAhead $gate)) { throw "the build gate ($CargoGate) does not know a build ahead" }
    $where = Invoke-Helper @('--action=locations', "--gate=$gate")
    if ($Ahead) {
        $parent = Get-Process -Id $Supervisor -ErrorAction SilentlyContinue
        # A process that began after this one has only taken over the number.
        if (-not $Supervisor -or -not $parent -or $parent.StartTime -gt (Get-Process -Id $PID).StartTime) { throw "the process this build belongs to ($Supervisor) does not run" }
        New-Item -ItemType Directory -Force -Path $where.root | Out-Null
        try { $aheadLock = [IO.File]::Open((Join-Path $where.root 'core-prebuild.lock'), 'OpenOrCreate', 'ReadWrite', 'None') }
        catch [IO.IOException] {
            $sharingViolation = -2147024864
            if ($_.Exception.GetBaseException().HResult -ne $sharingViolation) { throw }
            $result.busy = $true
            throw 'another build ahead runs'
        }
        if ($LogPath) { Remove-Item -LiteralPath $LogPath -Force -ErrorAction SilentlyContinue }
        $logging = $true
        # The task that starts it runs low; what this process does itself holds the worktree a deploy may want, and is little.
        # The compilers run at Idle priority whatever this is (MIXDOG_GATE_PREBUILD).
        (Get-Process -Id $PID).PriorityClass = 'Normal'
        try { $owned = $mutex.WaitOne(0) }
        catch [Threading.AbandonedMutexException] { $owned = $true }
        if (-not $owned) { throw 'another core build runs' }
        [void]$stop.Reset()
        # Told to stop rather than killed: a kill amid prepare or store leaves an index lock or half a folder in the worktree.
        $watcher = [PowerShell]::Create().AddScript({
                param($Parent, $StopName, $Stop, $Over)
                $gone = [Threading.ManualResetEvent]::new($false)
                $gone.SafeWaitHandle = [Microsoft.Win32.SafeHandles.SafeWaitHandle]::new($Parent.Handle, $false)
                $asked = [Threading.EventWaitHandle]::new($false, 'ManualReset', $StopName)
                if ([Threading.WaitHandle]::WaitAny([Threading.WaitHandle[]]@($Over, $gone, $asked)) -ne 0) { [void]$Stop.Set() }
            }).AddArgument($parent).AddArgument("$lockName-stop-$Supervisor").AddArgument($stop).AddArgument($over)
        $watching = $watcher.BeginInvoke()
    }
    while (-not $owned) {
        try { $owned = $mutex.WaitOne(1000) }
        catch [Threading.AbandonedMutexException] { $owned = $true }
        # Set again every second: a build ahead that has just started clears the event first.
        if (-not $owned) { [void]$stop.Set() }
    }
    # Another deploy may have stored these inputs while this one waited for the worktree.
    $privateRoot = if ($PrivateRoot) { $PrivateRoot } else { $Repo }
    $found = Invoke-Helper @('--action=lookup', "--repo=$Repo", "--commit=$Commit", "--store=$($where.store)", "--private-root=$privateRoot", "--profile=$CoreProfile")
    if ($found) {
        $result.artifactDir = [string]$found.dir
        $result.reused = $true
        $result.exitCode = 0
        Write-Log "reused $($found.dir) (built from $($found.commit))"
        return
    }
    Invoke-Helper @('--action=prepare', "--repo=$Repo", "--worktree=$($where.worktree)", "--commit=$Commit", "--private-root=$privateRoot") | Out-Null
    $workspace = Join-Path $where.worktree 'native\core'
    $buildEnv = (Invoke-Helper @('--action=build-env')).PSObject.Properties
    $cargoArgs = @(Invoke-Helper @('--action=build-args', "--profile=$CoreProfile") | ForEach-Object { [string]$_ })
    Push-Location -LiteralPath $workspace
    try {
        if ($gate) {
            $placement = (& $gate --placement @cargoArgs | Out-String) | ConvertFrom-Json
            if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace([string]$placement.Target)) {
                throw "cargo-gate at $gate did not name a target for $workspace"
            }
            $targetDir = [string]$placement.Target
        }
        else { $targetDir = Join-Path $workspace 'target' }
        Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
        # Cargo's JSON artifact messages name the programs this build wrote; the store takes them from there.
        $messages = [IO.StreamWriter]::new($messagesPath, $false, [Text.UTF8Encoding]::new($false))
        $route = { param($line) if ($line.StartsWith('{"reason":')) { $messages.WriteLine($line) } else { Write-Log $line } }
        # The gate's slot for deploy builds: an agent's test builds holding its four shared slots never queue this one.
        if ($Ahead) { $env:MIXDOG_GATE_PREBUILD = '1'; $env:MIXDOG_GATE_STOP_EVENT = "$lockName-stop" }
        else { $env:MIXDOG_GATE_DEPLOY_BUILD = '1' }
        $build = [Diagnostics.Stopwatch]::StartNew()
        $previous = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try {
            foreach ($variable in $buildEnv) { Set-Item "Env:$($variable.Name)" $variable.Value }
            if ($gate) { & $gate @cargoArgs *>&1 | ForEach-Object { & $route "$_" } }
            else {
                $env:__CARGO_TEMPORARY_BUILD_DIR_NEW_LAYOUT_OPT_OUT = '1'
                & cargo @cargoArgs *>&1 | ForEach-Object { & $route "$_" }
            }
            $cargoExit = $LASTEXITCODE
        }
        finally {
            $ErrorActionPreference = $previous
            Remove-Item Env:MIXDOG_GATE_DEPLOY_BUILD, Env:MIXDOG_GATE_PREBUILD, Env:MIXDOG_GATE_STOP_EVENT -ErrorAction SilentlyContinue
            foreach ($variable in $buildEnv) { Remove-Item "Env:$($variable.Name)" -ErrorAction SilentlyContinue }
            $messages.Dispose()
        }
        $build.Stop()
        $result.buildMs = [math]::Round($build.Elapsed.TotalMilliseconds)
        if ($Ahead -and $cargoExit -ne 0 -and $stop.WaitOne(0)) { throw 'told to stop' }
        if ($cargoExit -ne 0) { throw "cargo build exited with $cargoExit" }
    }
    finally { Pop-Location }
    $stored = Invoke-Helper @(
        '--action=store', "--worktree=$($where.worktree)", "--commit=$Commit", "--target-dir=$targetDir", "--messages=$messagesPath",
        "--store=$($where.store)", "--profile=$CoreProfile", "--build-ms=$($result.buildMs)", "--installed-core=$InstalledCore"
    )
    $result.artifactDir = [string]$stored.dir
    $result.exitCode = 0
    Write-Log "stored $($stored.dir)"
}
catch {
    $result.detail = $_.Exception.Message
    Write-Log ($_ | Out-String)
}
finally {
    if ($watcher) {
        [void]$over.Set()
        [void]$watcher.EndInvoke($watching)
        $watcher.Dispose()
    }
    if ($owned) { $mutex.ReleaseMutex() }
    $mutex.Dispose()
    $stop.Dispose()
    if ($aheadLock) { $aheadLock.Dispose() }
    Remove-Item -LiteralPath $messagesPath -Force -ErrorAction SilentlyContinue
    $total.Stop()
    $result.startedAt = $startedAt
    $result.finishedAt = [DateTime]::UtcNow.ToString('o')
    $result.elapsedMs = [math]::Round($total.Elapsed.TotalMilliseconds)
    if (-not $parent -or -not $parent.HasExited) {
        $folder = Split-Path -Parent $ResultPath
        if ($folder) { New-Item -ItemType Directory -Path $folder -Force | Out-Null }
        $staging = "$ResultPath.tmp"
        [IO.File]::WriteAllText($staging, ($result | ConvertTo-Json -Compress), [Text.UTF8Encoding]::new($false))
        Move-Item -LiteralPath $staging -Destination $ResultPath -Force
    }
}
exit $result.exitCode
