<#
  Dev update loop for the INSTALLED desktop build.

  Production updates are electron-updater over the GitHub feed and only run in a
  packaged app, so a change in this working tree could never be pushed through
  the real update path locally. This script closes that gap in two modes:

    (default)     build -> stop app -> stop core -> silent reinstall
                  -> relaunch. The core stop is the point: a dev rebuild keeps
                  the same version, so a fresh install would otherwise attach
                  to the still-running old core. The stop is
                  `mixdogd ctl stop --when-idle --reason fastDeploy`, sent by
                  the mixdogd this deploy installs: it waits
                  for the core to be idle and never kills it; -AbortRunning
                  lists the running work and aborts it after a typed ABORT.

    -ViaUpdater   build a version-bumped artifact, serve dist over 127.0.0.1 and
                  let the app's own updater (check -> download -> ready ->
                  install -> relaunch) perform the swap. Same code the release
                  build runs, pointed at this working tree. The installed app's
                  updater has to name the build it installs; an older one is
                  refused before anything is built.

    -FastDirect   fingerprint build inputs, rebuild only changed targets, then
                  atomically swap only affected installed artifacts: the
                  app shell (app.asar), the core (resources\core\mixdogd.exe)
                  and the package root the core reads
                  (resources\runtime.asar.unpacked\node_modules\mixdog).
                  Native, dependency or packaging changes, and any install
                  this script did not deploy last, fall back to win-unpacked.

  The core is built with cargo in the `release` profile, the published
  build's, except -FastDirect (`update:dev:fast`), which uses `release-local`
  (release without LTO; see $coreProfile) (`cargo build --release -p mixdog-cli --bin mixdogd -p mixdog-askpass --bin mixdog-askpass`, in the checkout
  that holds native\core, through this PC's build gate when it is there, so
  the build lands in the gate's folder and no second one is made beside it),
  and staged by `stage-core.mjs --binary`; a local deploy ships no
  server-cores (the SSH install needs the release build's other platforms).
  -FastDirect instead builds the frozen commit in the deploy's own worktree
  (deploy-core-build.ps1) and installs the stored artifact of those inputs,
  reusing one built before from identical inputs (deploy-core-artifact.mjs).

  -DryRun prints the resolved plan and current process/daemon state and changes
  nothing — every other mode stops the running app and its session daemon.
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$ViaUpdater,
    [switch]$FastDirect,
    [switch]$FastDirectWorker,
    # -ReuseBuild trusts a just-finished build:fast (out/ is fresh) and skips
    # the second electron-vite pass. -BuildOnly stops after staging so a
    # caller can overlap other work, then rerun with -SkipBuild.
    [switch]$ReuseBuild,
    [switch]$BuildOnly,
    [switch]$NoLaunch,
    [switch]$KeepDaemon,
    # Abort the work a busy core is running, after listing it and a typed
    # ABORT confirmation. Without it a deploy waits for the core to be idle.
    [switch]$AbortRunning,
    # How long the wait for an idle core may last before a core with nothing running is stopped by the confirmed abort.
    [int]$DrainLimitSeconds = 120,
    [switch]$DryRun,
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\mixdog-desktop'),
    [string]$Version = '',
    # Set the per-user MIXDOG_RELAY_URL environment variable (used by deploy-remote.ps1 to point the
    # owner's installed desktop at the dev relay). Standalone deploy:local leaves MIXDOG_RELAY_URL untouched.
    [string]$SetRelayEnv = '',
    # Clear the per-user MIXDOG_RELAY_URL environment variable so the installed desktop returns to the
    # default production relay (wss://192-255-139-161.sslip.io).
    [switch]$UseProductionRelay,
    # Verify upstream/behind-branch and FastDirect plan freshness without starting the swap worker.
    [switch]$PreSwapCheckOnly,
    # Skip the upstream git fetch check when the caller already ran -PreSwapCheckOnly right before the VPS swap.
    [switch]$SkipUpstreamCheck,
    [string]$ReceiptPath = '',
    [string]$FastPlanPath = '',
    [string]$FastStatePath = '',
    [string]$FastArtifactDir = '',
    # The checkout the core is built in; the detached worker (started through WMI, which passes no environment)
    # gets it here.
    [string]$CoreBuildRoot = '',
    # A mixdogd built ahead (see `dev-fast-direct.mjs --action=stamp-core-binary`): used instead of running cargo.
    [string]$CoreBinary = '',
    # An in-flight core cargo build started earlier (by dev-fast-snapshot.ps1) to overlap with snapshot prep.
    [int]$CoreBuildPid = 0,
    [string]$CoreBuildResultPath = '',
    [string]$CoreBuildLogPath = '',
    [string]$DeployMode = 'deploy-local',
    # PID of the launcher process that spawned the detached worker; the worker waits for it to exit (max 2s)
    # instead of sleeping a fixed 2 seconds before stopping the app.
    [int]$LauncherPid = 0,
    # Frozen snapshot worktree handed off by a caller (e.g. deploy-remote.ps1); removed by
    # the detached worker after its swap finishes (or on no-op when no worker is spawned).
    [string]$CleanupSnapshotRoot = '',
    # Ends right before the detached worker would start and prints what it would do; changes nothing.
    [switch]$StopBeforeSwap,
    [int]$FeedPort = 9357,
    # The deploy this run belongs to (dev-fast-snapshot.ps1 names it): its install claim, snapshot and receipt.
    [string]$DeployId = '',
    # Replace the app shell even though a session holds a browser page, a computer-use bridge, a Visualize tab or a
    # phone screen in it: the app hosts them, so they end with it (the core fails the call in flight, the turn goes on).
    [switch]$AcceptInterruptedHosts
)

$ErrorActionPreference = 'Stop'
trap {
    # Windows PowerShell can return exit 0 for an uncaught terminating error in
    # a -File script. FastDirect callers must never report a failed build/swap as
    # success, especially when the detached worker was never launched.
    if (Get-Command Stop-UnattachedEarlyCore -ErrorAction SilentlyContinue) {
        try { Stop-UnattachedEarlyCore } catch {}
    }
    if ($FastDirectWorker -and (Get-Command Remove-HandedOffSnapshot -ErrorAction SilentlyContinue)) {
        try { Remove-HandedOffSnapshot } catch {}
    }
    if ($FastDirect -and -not [string]::IsNullOrWhiteSpace($ReceiptPath)) {
        $failStatus = if ($BuildOnly) { 'build-failed' } else { 'failed' }
        try { Write-FastDirectReceipt -Status $failStatus -Detail $_.Exception.Message } catch {}
    }
    [Console]::Error.WriteLine(($_ | Out-String))
    exit 1
}
# A prebuilt core that is not there fails now, before a snapshot, a build or a swap has started.
if ($CoreBinary -and -not (Test-Path -LiteralPath $CoreBinary -PathType Leaf)) {
    throw "-CoreBinary $CoreBinary is not a file."
}
$desktopDir = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$repoRoot = (Resolve-Path (Join-Path $desktopDir '..\..')).Path
$distDir = Join-Path $desktopDir 'dist'
$installer = Join-Path $distDir 'mixdog-desktop-win-x64.exe'
$unpackedDir = Join-Path $distDir 'win-unpacked'
$installedExe = Join-Path $InstallDir 'Mixdog.exe'
$runtimeRoot = if ($env:MIXDOG_RUNTIME_ROOT) { $env:MIXDOG_RUNTIME_ROOT } else { Join-Path $env:TEMP 'mixdog' }
$daemonDiscovery = Join-Path $runtimeRoot 'daemon.json'
# The installed core (electron-builder.yml extraResources). The control requests go through the core this deploy
# installs (Get-DeployedCore), not this one: an installed build can predate the flags a replacement stop needs.
$coreExe = Join-Path $InstallDir 'resources\core\mixdogd.exe'
$fastDirectHelper = Join-Path $PSScriptRoot 'dev-fast-direct.mjs'
$deployReceiptHelper = Join-Path $PSScriptRoot 'deploy-receipt.mjs'
. (Join-Path $PSScriptRoot 'deploy-guard.ps1')
$installClaim = Get-InstallClaimPath $InstallDir
# The snapshot this run executes from, claimed by its deploy (dev-fast-snapshot.ps1); none for a run from a checkout.
$snapshotClaim = "$repoRoot.deploy.json"
if ($FastDirect -and -not $FastDirectWorker -and -not $DryRun) {
    if (-not $DeployId) { $DeployId = [guid]::NewGuid().ToString('N') }
    Enter-DeployClaim -Path $installClaim -DeployId $DeployId -What $InstallDir
}
$script:localStepTimings = [ordered]@{}
$script:earlyCoreAttached = $false
$fastRendererWatchHelper = Join-Path $PSScriptRoot 'dev-renderer-watch.mjs'
$fastRendererWatchState = Join-Path $desktopDir '.cache\dev-renderer-watch.json'
$fastRendererWatchLog = Join-Path $desktopDir '.cache\dev-renderer-watch.log'
$fastRendererWatchErrorLog = Join-Path $desktopDir '.cache\dev-renderer-watch.error.log'
if ([string]::IsNullOrWhiteSpace($FastPlanPath)) {
    $FastPlanPath = Join-Path $desktopDir '.cache\dev-fast-direct-plan.json'
}
if ([string]::IsNullOrWhiteSpace($FastStatePath)) {
    $FastStatePath = Join-Path $desktopDir '.cache\dev-fast-direct-state.json'
}
if ([string]::IsNullOrWhiteSpace($FastArtifactDir)) {
    $FastArtifactDir = Join-Path $desktopDir '.cache\dev-fast-direct-artifact'
}
if ($FastDirect -and -not $FastDirectWorker -and [string]::IsNullOrWhiteSpace($ReceiptPath)) {
    $ReceiptPath = Join-Path $env:USERPROFILE '.mixdog\data\dev-fast-deploy.json'
}
# One start for the whole deploy: the snapshot sets it; a direct run sets it here. The detached worker gets no
# environment and continues its front process's receipt.
if ($FastDirect -and -not $FastDirectWorker -and -not $env:MIXDOG_FASTDIRECT_STARTED_AT) {
    $env:MIXDOG_FASTDIRECT_STARTED_AT = [DateTime]::UtcNow.ToString('o')
}

function Write-Step { param([string]$Text) Write-Host "==> $Text" -ForegroundColor Cyan }

function Assert-DesktopCoreArtifact {
    param([string]$ArtifactRoot)
    # What the app starts (local-core.ts) and what the core reads (core-layout.mjs).
    foreach ($relative in @(
            'resources\core\mixdogd.exe',
            'resources\core\mixdog-askpass.exe',
            'resources\core\js-runtime.json',
            'resources\runtime.asar.unpacked\node_modules\mixdog\package.json',
            'resources\runtime.asar.unpacked\node_modules\mixdog\src\skill-script-entry.mjs'
        )) {
        $artifact = Join-Path $ArtifactRoot $relative
        if (-not (Test-Path -LiteralPath $artifact -PathType Leaf)) {
            throw "Desktop artifact is missing $relative : $artifact"
        }
    }
    & node $fastDirectHelper --action=assert-prod-deps "--install-dir=$ArtifactRoot"
    if ($LASTEXITCODE -ne 0) {
        throw "Desktop artifact app.asar is missing production dependencies: $(Join-Path $ArtifactRoot 'resources\app.asar')"
    }
}

function Save-LocalStepTiming {
    param([string]$Name, [Diagnostics.Stopwatch]$Stopwatch)
    if ($null -eq $Stopwatch) { return }
    $Stopwatch.Stop()
    $script:localStepTimings[$Name] = [math]::Round($Stopwatch.Elapsed.TotalMilliseconds)
}

function Write-FastDirectReceipt {
    param(
        [string]$Status,
        [string]$Detail = '',
        [switch]$SkipHistory
    )
    if ([string]::IsNullOrWhiteSpace($ReceiptPath)) { return }
    $snapshotTimings = $null
    if ($env:MIXDOG_FASTDIRECT_SNAPSHOT_TIMINGS) {
        try { $snapshotTimings = $env:MIXDOG_FASTDIRECT_SNAPSHOT_TIMINGS | ConvertFrom-Json } catch {}
    }
    $payload = [ordered]@{
        status           = $Status
        detail           = $Detail
        deployId         = $DeployId
        pid              = $PID
        continuePrevious = [bool]($FastDirectWorker -or $SkipBuild)
        skipHistory      = [bool]$SkipHistory
    }
    if (-not $FastDirectWorker -and -not $SkipBuild -and $DeployMode) {
        $payload.mode = $DeployMode
    }
    if ($env:MIXDOG_FASTDIRECT_STARTED_AT) {
        $payload.startedAt = [string]$env:MIXDOG_FASTDIRECT_STARTED_AT
    }
    if ($null -ne $snapshotTimings) {
        $payload.snapshot = $snapshotTimings
    }
    if ($script:localStepTimings.Count -gt 0) {
        $payload.steps = $script:localStepTimings
    }
    $payloadFile = Join-Path $env:TEMP ("mxrcpt-" + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
    try {
        [IO.File]::WriteAllText($payloadFile, ($payload | ConvertTo-Json -Depth 8 -Compress), [Text.UTF8Encoding]::new($false))
        & node $deployReceiptHelper --action=update "--receipt=$ReceiptPath" "--payloadFile=$payloadFile" | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "deploy-receipt update exited with $LASTEXITCODE" }
    }
    finally {
        Remove-Item -LiteralPath $payloadFile -Force -ErrorAction SilentlyContinue
    }
}

function ConvertTo-PowerShellLiteral {
    param([string]$Value)
    return "'" + $Value.Replace("'", "''") + "'"
}

# Both deploy modes hand the swap to the same kind of worker: a hidden pwsh
# re-running THIS script with mode switches. Only the argument tail and the
# wording differ, so the launch itself lives here once.
function Start-DetachedDeployWorker {
    param(
        [string]$ModeName,
        [string]$WorkerLabel,
        [string]$WorkerArguments
    )
    if ([string]::IsNullOrWhiteSpace($ReceiptPath)) {
        throw "$ModeName worker receipt path is required."
    }
    $pwsh = (Get-Command pwsh.exe -ErrorAction Stop).Source
    $workerCommand = "& $(ConvertTo-PowerShellLiteral $PSCommandPath)$WorkerArguments"
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($workerCommand))
    $commandLine = "`"$pwsh`" -NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -EncodedCommand $encoded"
    # WMI owns the deployment worker, not Mixdog's shell process tree. Stopping
    # the app/daemon therefore cannot kill the worker before the swap it runs --
    # the installed directory for FastDirect.
    $created = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
        CommandLine = $commandLine
    }
    if ([int]$created.ReturnValue -ne 0 -or [int]$created.ProcessId -le 0) {
        throw "Failed to start detached $WorkerLabel worker (WMI return $($created.ReturnValue))."
    }
    # The worker is already running and owns the handed-off snapshot; a receipt write error
    # here must never fail the hand-off and cause the caller to delete the live snapshot.
    try {
        Write-FastDirectReceipt -Status 'launched' -Detail "workerPid=$($created.ProcessId)"
    }
    catch {
        Write-Warning "Detached $WorkerLabel worker pid=$($created.ProcessId) started, but writing the launched receipt failed: $($_.Exception.Message)"
    }
    return [int]$created.ProcessId
}

function Start-FastDirectWorker {
    $workerArguments = " -FastDirect -FastDirectWorker -SkipBuild" `
        + " -InstallDir $(ConvertTo-PowerShellLiteral $InstallDir) -Version $(ConvertTo-PowerShellLiteral $targetVersion)" `
        + $(if ($SetRelayEnv) { " -SetRelayEnv $(ConvertTo-PowerShellLiteral $SetRelayEnv)" } else { '' }) `
        + $(if ($UseProductionRelay) { ' -UseProductionRelay' } else { '' }) `
        + " -DeployMode $(ConvertTo-PowerShellLiteral $DeployMode)" `
        + " -LauncherPid $PID" `
        + " -ReceiptPath $(ConvertTo-PowerShellLiteral $ReceiptPath)" `
        + " -FastPlanPath $(ConvertTo-PowerShellLiteral $FastPlanPath)" `
        + " -FastStatePath $(ConvertTo-PowerShellLiteral $FastStatePath)" `
        + " -FastArtifactDir $(ConvertTo-PowerShellLiteral $FastArtifactDir)" `
        + " -CoreBuildRoot $(ConvertTo-PowerShellLiteral $coreBuildRoot)" `
        + $(if ($CoreBinary) { " -CoreBinary $(ConvertTo-PowerShellLiteral $CoreBinary)" } else { '' }) `
        + $(if ($CleanupSnapshotRoot) { " -CleanupSnapshotRoot $(ConvertTo-PowerShellLiteral $CleanupSnapshotRoot)" } else { '' }) `
        + " -DrainLimitSeconds $DrainLimitSeconds" `
        + " -DeployId $(ConvertTo-PowerShellLiteral $DeployId)" `
        + $(if ($AcceptInterruptedHosts) { ' -AcceptInterruptedHosts' } else { '' }) `
        + $(if ($NoLaunch) { ' -NoLaunch' } else { '' })
    $worker = Start-DetachedDeployWorker -ModeName 'FastDirect' -WorkerLabel 'fast deploy' `
        -WorkerArguments $workerArguments
    # The worker holds the install, and the snapshot it runs from, after this process and its caller have ended.
    Enter-DeployClaim -Path $installClaim -DeployId $DeployId -HolderPid $worker -What $InstallDir
    if (Test-Path -LiteralPath $snapshotClaim -PathType Leaf) {
        Enter-DeployClaim -Path $snapshotClaim -DeployId $DeployId -HolderPid $worker -What "snapshot $repoRoot"
    }
    return $worker
}

function Remove-HandedOffSnapshot {
    if ([string]::IsNullOrWhiteSpace($CleanupSnapshotRoot)) { return }
    if (-not (Test-Path -LiteralPath $CleanupSnapshotRoot)) { return }
    $realSnapshotScript = Join-Path $coreBuildRoot 'apps\desktop\scripts\dev-fast-snapshot.ps1'
    if (-not (Test-Path -LiteralPath $realSnapshotScript -PathType Leaf)) { return }
    $shellExe = (Get-Command pwsh.exe -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source)
    if (-not $shellExe) { $shellExe = (Get-Command powershell.exe -ErrorAction Stop).Source }
    try {
        Set-Location -LiteralPath $coreBuildRoot
        [IO.Directory]::SetCurrentDirectory($coreBuildRoot)
        & $shellExe -NoLogo -NoProfile -ExecutionPolicy Bypass -File $realSnapshotScript -RemoveSnapshotPath $CleanupSnapshotRoot | Out-Null
    }
    catch {}
}

function Stop-UnattachedEarlyCore {
    if ($script:earlyCoreAttached) { return }
    if ($CoreBuildPid -gt 0) {
        $existing = Get-Process -Id $CoreBuildPid -ErrorAction SilentlyContinue
        if ($existing) {
            $ErrorActionPreference = 'Continue'
            try { & taskkill.exe /T /F /PID $CoreBuildPid 2>&1 | Out-Null } catch {}
        }
    }
    if ($CoreBuildResultPath) { Remove-Item -LiteralPath $CoreBuildResultPath -Force -ErrorAction SilentlyContinue }
    if ($CoreBuildLogPath) { Remove-Item -LiteralPath $CoreBuildLogPath -Force -ErrorAction SilentlyContinue }
}

# Windows stamps a shortcut's AppUserModelID onto the process it launches and
# every descendant inherits it. That identity — not the parent PID — is what
# Task Manager groups by, so a shortcut launch keeps the app, the daemon, the
# session worker and whisper folded into one Mixdog row. Starting Mixdog.exe
# directly drops it and scatters the node-mode children across the list.
$script:mixdogShortcutResolved = $false
$script:mixdogShortcutPath = ''
function Get-MixdogShortcutPath {
    if ($script:mixdogShortcutResolved) { return $script:mixdogShortcutPath }
    $script:mixdogShortcutResolved = $true
    $candidates = @(
        (Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Mixdog.lnk'),
        (Join-Path $env:ProgramData 'Microsoft\Windows\Start Menu\Programs\Mixdog.lnk'),
        (Join-Path $env:PUBLIC 'Desktop\Mixdog.lnk'),
        (Join-Path ([Environment]::GetFolderPath('Desktop')) 'Mixdog.lnk')
    )
    $shell = $null
    try { $shell = New-Object -ComObject WScript.Shell } catch { return '' }
    try {
        $wanted = [System.IO.Path]::GetFullPath($installedExe)
        foreach ($candidate in $candidates) {
            if (-not (Test-Path -LiteralPath $candidate -PathType Leaf)) { continue }
            $target = ''
            try { $target = $shell.CreateShortcut($candidate).TargetPath } catch { continue }
            if ([string]::IsNullOrWhiteSpace($target)) { continue }
            # Only a shortcut pointing at THIS install carries the right identity; a
            # stale one from another install dir would launch the wrong build.
            if ([string]::Equals([System.IO.Path]::GetFullPath($target), $wanted, [StringComparison]::OrdinalIgnoreCase)) {
                $script:mixdogShortcutPath = $candidate
                break
            }
        }
    }
    catch {
        $script:mixdogShortcutPath = ''
    }
    finally {
        if ($shell) { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shell) }
    }
    return $script:mixdogShortcutPath
}

function Start-InstalledMixdogApp {
    param([string]$Exe = '')
    if ([string]::IsNullOrWhiteSpace($Exe)) { $Exe = $installedExe }
    $shortcut = Get-MixdogShortcutPath
    # Launch the executable directly when MIXDOG_RELAY_URL is active or just changed so the
    # app deterministically inherits this process's environment instead of Explorer's cached block.
    if ($shortcut -and -not $SetRelayEnv -and -not $UseProductionRelay -and -not $env:MIXDOG_RELAY_URL) {
        Start-Process -FilePath $shortcut | Out-Null
    }
    else {
        Start-Process -FilePath $Exe | Out-Null
    }
}

function Start-DetachedMixdogApp {
    if (-not (Test-Path -LiteralPath $installedExe -PathType Leaf)) {
        throw "Installed app is missing: $installedExe"
    }
    # The detached worker is already owned by WMI (outside Mixdog's process tree) and synced its
    # own MIXDOG_RELAY_URL to the per-user value; starting Mixdog.exe directly guarantees the
    # relaunched GUI app inherits the exact MIXDOG_RELAY_URL without waiting on Explorer's WM_SETTINGCHANGE.
    Start-Process -FilePath $installedExe | Out-Null
}

function Get-AppProcess {
    # The desktop MAIN process only: Chromium children carry --type=, and the
    # Daemon/memory forks run the same exe with a script argument.
    return @(Get-CimInstance Win32_Process -Filter "Name='Mixdog.exe'" | Where-Object {
            $_.ExecutablePath -eq $installedExe `
                -and $_.CommandLine -notmatch '--type=' `
                -and $_.CommandLine -notmatch '--eval' `
                -and $_.CommandLine -notmatch '\.mjs'
        })
}

function Get-InstalledMixdogProcess {
    return @(Get-CimInstance Win32_Process -Filter "Name='Mixdog.exe'" | Where-Object {
            $_.ExecutablePath -eq $installedExe
        })
}

# The app and its Chromium processes. A process of the same image running a script (`--eval`, `.mjs`) is one the core
# started (js-runtime.json runs scripts on the app's executable): a deploy that keeps the core leaves those running.
function Get-AppOwnedMixdogProcess {
    return @(Get-InstalledMixdogProcess | Where-Object {
            $_.CommandLine -notmatch '--eval' -and $_.CommandLine -notmatch '\.mjs'
        })
}

function Stop-InstalledMixdogProcess {
    param([switch]$AppOnly)
    $find = if ($AppOnly) { { Get-AppOwnedMixdogProcess } } else { { Get-InstalledMixdogProcess } }
    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    while (@(& $find).Count -gt 0 -and [DateTime]::UtcNow -lt $deadline) {
        Start-Sleep -Milliseconds 200
    }
    foreach ($process in @(& $find)) {
        Write-Host "    force stopping installed Mixdog child pid=$($process.ProcessId)"
        Stop-Process -Id $process.ProcessId -Force -ErrorAction SilentlyContinue
    }
    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    while (@(& $find).Count -gt 0 -and [DateTime]::UtcNow -lt $deadline) {
        Start-Sleep -Milliseconds 200
    }
    $remaining = @(& $find)
    if ($remaining.Count) {
        throw "Installed Mixdog processes still hold the deployment directory: $($remaining.ProcessId -join ', ')"
    }
}

function Get-DaemonRecord {
    # The core's discovery file (LR section 4): the pid and the RPC port of a
    # serving core. Its owner is the only writer; this script only reads it.
    if (-not (Test-Path -LiteralPath $daemonDiscovery)) { return $null }
    try {
        $record = Get-Content -LiteralPath $daemonDiscovery -Raw | ConvertFrom-Json
        return [pscustomobject]@{
            pid  = $record.pid
            port = $record.core.rpc.port
        }
    }
    catch { return $null }
}

function Get-DaemonProcess {
    $record = Get-DaemonRecord
    if (-not $record -or -not $record.pid) { return @() }
    return @(Get-CimInstance Win32_Process -Filter "ProcessId=$([int]$record.pid)")
}

function Get-InstalledVersion {
    if (-not (Test-Path -LiteralPath $installedExe)) { return '' }
    return [string](Get-Item -LiteralPath $installedExe).VersionInfo.ProductVersion
}

function Get-NextDevVersion {
    $manifest = Get-Content -LiteralPath (Join-Path $desktopDir 'package.json') -Raw | ConvertFrom-Json
    $baseVersion = [Version]([string]$manifest.version)
    $installedVersionText = Get-InstalledVersion
    if (-not [string]::IsNullOrWhiteSpace($installedVersionText)) {
        $installedVersion = [Version]$installedVersionText
        if ($installedVersion -gt $baseVersion) { $baseVersion = $installedVersion }
    }
    return "$($baseVersion.Major).$($baseVersion.Minor).$($baseVersion.Build + 1)"
}

function Get-InstalledSemVer {
    $text = Get-InstalledVersion
    if ([string]::IsNullOrWhiteSpace($text)) { return '' }
    if ($text -match '^(\d+\.\d+\.\d+)') { return $Matches[1] }
    $value = [Version]$text
    return "$($value.Major).$($value.Minor).$($value.Build)"
}

function Get-UserRelayEnv {
    $value = [Environment]::GetEnvironmentVariable('MIXDOG_RELAY_URL', 'User')
    if ([string]::IsNullOrWhiteSpace($value)) { return '' }
    return $value.Trim()
}

function Assert-ValidDevRelayEnv {
    param([string]$Url)
    $trimmed = $Url.Trim()
    $uri = $null
    if (-not [Uri]::TryCreate($trimmed, [UriKind]::Absolute, [ref]$uri)) {
        throw "Invalid -SetRelayEnv URL: $Url"
    }
    $hostLower = $uri.Host.ToLowerInvariant().TrimEnd('.')
    $isLoopback = $hostLower -in @('localhost', '127.0.0.1', '::1')
    if ($uri.Scheme -ne 'wss' -and -not ($uri.Scheme -eq 'ws' -and $isLoopback)) {
        throw "-SetRelayEnv must use wss:// (or ws:// on loopback): $Url"
    }
    if (-not [string]::IsNullOrEmpty($uri.UserInfo)) {
        throw "-SetRelayEnv must not contain credentials."
    }
    $prodDomains = @('192-255-139-161.sslip.io')
    if ($env:RELAY_DOMAIN) { $prodDomains += $env:RELAY_DOMAIN.Trim().ToLowerInvariant().TrimEnd('.') }
    if ($prodDomains -contains $hostLower) {
        throw "Refusing to set per-user MIXDOG_RELAY_URL to production relay '$Url'; use -UseProductionRelay to clear it instead."
    }
}

function Get-TargetRelayEnv {
    if ($UseProductionRelay) { return '' }
    if (-not [string]::IsNullOrWhiteSpace($SetRelayEnv)) { return $SetRelayEnv.Trim() }
    return Get-UserRelayEnv
}

function Format-RelayDisplay {
    param([string]$Url)
    if ([string]::IsNullOrWhiteSpace($Url)) {
        return 'wss://192-255-139-161.sslip.io (production default; per-user MIXDOG_RELAY_URL unset)'
    }
    return "$Url (per-user MIXDOG_RELAY_URL)"
}

function Test-RelayEnvChanged {
    $current = Get-UserRelayEnv
    if ($UseProductionRelay) { return -not [string]::IsNullOrWhiteSpace($current) }
    if (-not [string]::IsNullOrWhiteSpace($SetRelayEnv)) { return $current -ne $SetRelayEnv.Trim() }
    return $false
}

function Sync-RelayEnvironment {
    if ($UseProductionRelay) {
        [Environment]::SetEnvironmentVariable('MIXDOG_RELAY_URL', $null, 'User')
        Remove-Item Env:MIXDOG_RELAY_URL -ErrorAction SilentlyContinue
        return
    }
    if (-not [string]::IsNullOrWhiteSpace($SetRelayEnv)) {
        $trimmed = $SetRelayEnv.Trim()
        Assert-ValidDevRelayEnv $trimmed
        [Environment]::SetEnvironmentVariable('MIXDOG_RELAY_URL', $trimmed, 'User')
        $env:MIXDOG_RELAY_URL = $trimmed
        return
    }
    # Standalone deploy:local leaves the per-user variable untouched, but the detached WMI worker
    # inherits WmiPrvSE's environment rather than the caller's, so mirror the current user value here.
    $current = Get-UserRelayEnv
    if (-not [string]::IsNullOrWhiteSpace($current)) {
        $env:MIXDOG_RELAY_URL = $current
    }
    else {
        Remove-Item Env:MIXDOG_RELAY_URL -ErrorAction SilentlyContinue
    }
}

function Get-DesktopUserDataDir {
    if (-not [string]::IsNullOrWhiteSpace($env:MIXDOG_DESKTOP_USER_DATA)) {
        return $env:MIXDOG_DESKTOP_USER_DATA
    }
    $appData = [Environment]::GetFolderPath('ApplicationData')
    if ([string]::IsNullOrWhiteSpace($appData)) { $appData = $env:APPDATA }
    if ([string]::IsNullOrWhiteSpace($appData)) { return '' }
    return Join-Path $appData 'mixdog-desktop'
}

function Stop-MixdogApp {
    # -ReleaseCore: the app quits leaving its core running for the next app (`release-core-request`, core-handoff.ts). Its
    # window is not closed meanwhile: a close the app takes for an ordinary quit would stop the core.
    param([switch]$ReleaseCore)
    # @() at every call site: PowerShell unrolls a single-element return value,
    # and a lone CimInstance has no usable .Count.
    $apps = @(Get-AppProcess)
    if (-not $apps.Count) { Write-Host '    app is not running'; return }
    $userDataDir = Get-DesktopUserDataDir
    $quitRequestPath = if ($userDataDir -and (Test-Path -LiteralPath $userDataDir -PathType Container)) {
        Join-Path $userDataDir $(if ($ReleaseCore) { 'release-core-request' } else { 'quit-request' })
    }
    else { '' }
    foreach ($app in $apps) {
        Write-Host "    closing Mixdog.exe pid=$($app.ProcessId)$(if ($ReleaseCore) { ' (its core keeps running)' })"
        $process = Get-Process -Id $app.ProcessId -ErrorAction SilentlyContinue
        if (-not $process) { continue }
        $quitSignaled = $false
        if ($quitRequestPath) {
            try {
                [IO.File]::WriteAllText($quitRequestPath, [string]$app.ProcessId, [Text.UTF8Encoding]::new($false))
                $quitSignaled = $true
            }
            catch {}
        }
        try {
            $windowClosed = $false
            if (-not $ReleaseCore) { try { $windowClosed = $process.CloseMainWindow() } catch {} }
            $waitMs = if ($quitSignaled -or $windowClosed) { 10000 } else { 0 }
            if ($waitMs -eq 0 -or -not $process.WaitForExit($waitMs)) {
                if (-not $process.HasExited) {
                    Write-Host "    forcing pid=$($app.ProcessId)"
                    Stop-Process -Id $app.ProcessId -Force -ErrorAction SilentlyContinue
                }
            }
        }
        finally {
            if ($quitRequestPath) {
                Remove-Item -LiteralPath $quitRequestPath -Force -ErrorAction SilentlyContinue
            }
        }
    }
}

# A core deploy waits here with the app still open, so what runs and what waits on the user (an approval is running
# work) stays in front of them. `ctl hold` holds new work only when nothing runs, in one step: once it holds, the core
# is idle and stays so, and the app can close without its quit aborting anything (an app older than the release request
# stops its core by force at its quit; there is nothing left to abort). While work runs it is listed in the receipt and
# the wait goes on, looking again at the drain wait's own interval (Stop-Daemon). Nothing is aborted.
function Wait-CoreIdleHeld {
    $record = Get-DaemonRecord
    if (-not $record -or -not $record.pid -or -not (Get-Process -Id ([int]$record.pid) -ErrorAction SilentlyContinue)) { return }
    if (-not (Test-Path -LiteralPath $coreExe -PathType Leaf)) { return }
    $waited = 0
    while ($true) {
        & $controlCore ctl hold | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "mixdogd ctl hold exited with $LASTEXITCODE" }
        $status = Get-CoreRunningWork
        if ($status.hold -and @($status.running).Count -eq 0) { Write-Host '    the core is idle and holds new work'; return }
        & $controlCore ctl hold --off | Out-Null
        $titles = (@($status.running) | ForEach-Object { "$($_.kind): $($_.title)" }) -join '; '
        Write-Host "    the core is busy after $waited s; the app stays open: $titles"
        Write-FastDirectReceipt -Status 'waiting-for-idle-core' -Detail "the app stays open until this ends: $titles"
        Start-Sleep -Seconds 10
        $waited += 10
    }
}

# A renderer-only swap ends what the app hosts in its own process: browser pages, computer-use bridges, Visualize tabs,
# phone screens and their secure-desktop capture. The running app does not list which sessions hold one, so the swap
# goes ahead only when the caller accepts that they end (the core fails a host call cut this way with
# capabilityUnavailable `claimantClosed`, outgoing.rs, and the turn goes on).
function Assert-NoInterruptedHosts {
    if ($AcceptInterruptedHosts) { Write-Host '    -AcceptInterruptedHosts: what the app hosts ends with it'; return }
    throw 'This deploy replaces the app shell, which ends the browser pages, computer-use bridges, Visualize tabs and phone screens it hosts, and the running app cannot list which sessions hold one. Nothing was stopped. Rerun with -AcceptInterruptedHosts to accept that they end (a host call in flight fails with capabilityUnavailable and its turn goes on).'
}

function Get-CoreRunningWork {
    # Read as UTF-8: the pipeline decodes a program's output in the console's code page, which breaks a title.
    $start = [Diagnostics.ProcessStartInfo]::new($controlCore, 'ctl status --json')
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.StandardOutputEncoding = [Text.Encoding]::UTF8
    $process = [Diagnostics.Process]::Start($start)
    try {
        $json = $process.StandardOutput.ReadToEnd()
        $process.WaitForExit()
        if ($process.ExitCode -ne 0) { throw "mixdogd ctl status exited with $($process.ExitCode)" }
    }
    finally { $process.Dispose() }
    return $json | ConvertFrom-Json
}

# The user's own typed confirmation is the only authorization to abort work
# (LR section 5.4): the listing they see is the one the token is bound to.
function Confirm-AbortRunningWork {
    $status = Get-CoreRunningWork
    if (-not $status.drain -or @($status.running).Count -eq 0) { return }
    Write-Host '    running work that would be aborted:'
    foreach ($work in @($status.running)) { Write-Host "      $($work.kind): $($work.title)" }
    if ([Console]::IsInputRedirected -or -not [Environment]::UserInteractive) {
        throw '-AbortRunning needs an interactive terminal for its confirmation; the core keeps draining and exits when idle.'
    }
    $typed = Read-Host '    type ABORT to stop the work listed above'
    if ($typed -ne 'ABORT') {
        throw 'Abort was not confirmed; the core keeps draining and exits when idle.'
    }
    $replacement = Get-ReplacementArguments
    & $controlCore ctl stop --abort --reason fastDeploy @replacement --confirm-token $status.drain.confirmToken --json | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "mixdogd ctl stop --abort exited with $LASTEXITCODE" }
}

# A replacement stop names the build that replaces the core (the core refuses one that does not). A deploy has no
# build id of its own: its version, the one the receipt and the target line carry, stands for the revision too.
function Get-ReplacementArguments {
    $version = if ($targetVersion) { $targetVersion } else { [string](Get-Content -Raw -LiteralPath (Join-Path $desktopDir 'package.json') | ConvertFrom-Json).version }
    return @('--revision', $version, '--version', $version)
}

function Stop-Daemon {
    # The one wind-down procedure (LR section 5): ask the core to stop once it
    # is idle, then wait for its OS process to exit. Nothing here kills the
    # core or times the wait; running work is listed, and only a typed
    # confirmation (-AbortRunning) aborts it.
    $record = Get-DaemonRecord
    if (-not $record -or -not $record.pid) { Write-Host '    no core running'; return }
    if (-not (Test-Path -LiteralPath $coreExe -PathType Leaf)) {
        # An install without mixdogd (1.4.5 and earlier) runs a daemon no `ctl` reaches, and is not one this script
        # deploys over: its daemon is ended with the installed processes.
        Write-Host '    the install has no core binary; nothing to ask'
        return
    }
    # The process handle is the core's identity: the wait ends with that
    # process, never with a later one that reused the pid.
    $process = Get-Process -Id ([int]$record.pid) -ErrorAction SilentlyContinue
    if (-not $process) { Write-Host '    core process already gone'; return }
    $replacement = Get-ReplacementArguments
    & $controlCore ctl stop --when-idle --reason fastDeploy @replacement --json | Out-Null
    if ($LASTEXITCODE -ne 0) {
        $stopExit = $LASTEXITCODE
        # The core refuses a replacement stop that does not name the build, so a refusal is no longer expected. What
        # reaches here is a core that ended by itself (noClients: the app just closed was its last client) between the
        # look above and the ask, and is still leaving: give its process the time to finish.
        if ($process.WaitForExit(15000)) { Write-Host '    core ended by itself before the stop was asked'; return }
        throw "mixdogd ctl stop exited with $stopExit"
    }
    Write-Host "    asked core pid=$($record.pid) to stop when idle"
    if ($AbortRunning) { Confirm-AbortRunningWork }
    # The idle wait has a limit: a drain was seen staying `draining` for 15+ minutes with no client and no work.
    # At the limit a core with nothing running is stopped by the confirmed abort (`stop --abort` with the drain's
    # token from `ctl status`), which loses nothing; a core that is running work keeps draining (listed) unless
    # -AbortRunning, which asks for the typed ABORT above.
    $waited = 0
    $aborted = $false
    while (-not $process.WaitForExit(10000)) {
        $waited += 10
        if (-not (Get-DaemonRecord) -and $waited -ge 30) {
            # Seen on a profile copy: the drain ended and the core took its discovery file away, but its process
            # stayed. Everything is stored by then; the process ends with the install's other processes.
            Write-Host "    the core (pid $($record.pid)) is drained and unpublished but still alive after $waited s; it is ended with the installed processes"
            return
        }
        $status = Get-CoreRunningWork
        $titles = (@($status.running) | ForEach-Object { $_.title }) -join '; '
        Write-Host "    waiting for the core to become idle ($waited s): $titles"
        Write-FastDirectReceipt -Status 'waiting-for-idle-core' -Detail $titles
        if (-not $aborted -and $waited -ge $DrainLimitSeconds -and $status.drain -and @($status.running).Count -eq 0) {
            Write-Host "    the drain did not end within $DrainLimitSeconds s with nothing running; stopping the core by the confirmed abort"
            $replacement = Get-ReplacementArguments
            & $controlCore ctl stop --abort --reason fastDeploy @replacement --confirm-token $status.drain.confirmToken --json | Out-Null
            if ($LASTEXITCODE -ne 0) { throw "mixdogd ctl stop --abort exited with $LASTEXITCODE" }
            $aborted = $true
        }
        if ($aborted -and $waited -ge $DrainLimitSeconds + 120) {
            throw "The core (pid $($record.pid)) is still running 120 s after the confirmed abort. Nothing was killed: end it with `"$controlCore ctl terminate`" (see ctl terminate --help) or by its pid, then rerun."
        }
    }
}

function Wait-ForApp {
    param([int]$TimeoutSeconds = 30)
    $deadline = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
    while ([DateTime]::UtcNow -lt $deadline) {
        if (@(Get-AppProcess).Count -gt 0) { return $true }
        Start-Sleep -Milliseconds 500
    }
    return $false
}

function Wait-ForVisibleAppWindow {
    param([int]$TimeoutSeconds = 30)
    $deadline = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
    while ([DateTime]::UtcNow -lt $deadline) {
        foreach ($app in @(Get-AppProcess)) {
            $process = Get-Process -Id $app.ProcessId -ErrorAction SilentlyContinue
            if ($process -and $process.MainWindowHandle -ne [IntPtr]::Zero) { return $true }
        }
        Start-Sleep -Milliseconds 500
    }
    return $false
}

function Wait-ForFreshDaemon {
    param(
        $Previous,
        [int]$TimeoutSeconds = 120,
        [string]$RelaunchExe = '',
        [switch]$DetachedRelaunch
    )
    $deadline = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
    $relaunchAttempts = 0
    $nextRelaunchAt = [DateTime]::UtcNow.AddSeconds(2)
    while ([DateTime]::UtcNow -lt $deadline) {
        $record = Get-DaemonRecord
        if ($record -and $record.pid -and (-not $Previous -or [int]$record.pid -ne [int]$Previous.pid)) { return $record }
        # A one-click NSIS install can briefly launch the app while its own
        # single-instance mutex is still being released, then that launch exits
        # before the daemon publishes discovery. Recover in the same command
        # instead of waiting out the full daemon timeout with no desktop process.
        if (
            $RelaunchExe `
                -and $relaunchAttempts -lt 2 `
                -and [DateTime]::UtcNow -ge $nextRelaunchAt `
                -and @(Get-AppProcess).Count -eq 0
        ) {
            $relaunchAttempts += 1
            Write-Step "desktop exited before daemon readiness; relaunching (attempt $relaunchAttempts)"
            if ($DetachedRelaunch) {
                Start-DetachedMixdogApp
            }
            else {
                Start-InstalledMixdogApp -Exe $RelaunchExe
            }
            $nextRelaunchAt = [DateTime]::UtcNow.AddSeconds(15)
        }
        Start-Sleep -Milliseconds 500
    }
    return $null
}

# The sha256 of the program the core `Record` names runs (core\Mixdog.exe is a hard link of the installed mixdogd.exe).
function Get-RunningCoreDigest {
    param($Record)
    if (-not $Record -or -not $Record.pid) { return '' }
    $process = Get-Process -Id ([int]$Record.pid) -ErrorAction SilentlyContinue
    if (-not $process -or [string]::IsNullOrWhiteSpace($process.Path)) { return '' }
    # Not Get-FileHash: Windows PowerShell started from pwsh inherits its module path and cannot load that cmdlet.
    $stream = [IO.File]::OpenRead($process.Path)
    $sha = [Security.Cryptography.SHA256]::Create()
    try { return ([BitConverter]::ToString($sha.ComputeHash($stream))).Replace('-', '').ToLowerInvariant() }
    finally {
        $sha.Dispose()
        $stream.Dispose()
    }
}

# Whether the running app hands its core over on request: an app that does writes desktop-instance.json with its pid
# (core-handoff.ts) and starts its core outside its own process's job. No app running: there is nothing to hand over.
function Test-AppReleasesCore {
    $apps = @(Get-AppProcess)
    if ($apps.Count -eq 0) { return $true }
    $marker = Join-Path (Get-DesktopUserDataDir) 'desktop-instance.json'
    if (-not (Test-Path -LiteralPath $marker -PathType Leaf)) { return $false }
    try { $instance = Get-Content -LiteralPath $marker -Raw | ConvertFrom-Json } catch { return $false }
    return [bool]$instance.releasesCore -and @($apps | Where-Object { [int]$_.ProcessId -eq [int]$instance.pid }).Count -gt 0
}

# noop | full | core | renderer-only (dev-fast-direct.mjs deployKind).
function Get-FastDirectDeployKind {
    param([bool]$RelayEnvChanged)
    $kind = (& node $fastDirectHelper --action=kind "--install-dir=$InstallDir" "--plan=$FastPlanPath" `
            "--relay-changed=$RelayEnvChanged" "--running-core=$(Get-RunningCoreDigest $daemonBefore)" `
            "--app-releases-core=$(Test-AppReleasesCore)" | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or -not $kind) { throw "FastDirect could not classify the deploy (exit $LASTEXITCODE)" }
    return $kind
}

# The deployed build serves (deploy-readiness.mjs: serving, authenticated status of the target version, a protocol session
# answering a read-only call) and its core runs -ExpectCore (sha256 of mixdogd.exe). Throws what failed.
function Assert-DeployReady {
    param([int]$OtherThanPid = 0, [string]$ExpectCore = '', [string]$Version = $targetVersion)
    $probe = @((Join-Path $PSScriptRoot 'deploy-readiness.mjs'), "--runtime-root=$runtimeRoot", "--version=$Version")
    if ($OtherThanPid -gt 0) { $probe += "--other-than-pid=$OtherThanPid" }
    $answer = (& node @probe | Out-String).Trim()
    $ready = $null
    try { $ready = $answer | ConvertFrom-Json } catch {}
    if ($LASTEXITCODE -ne 0 -or -not $ready -or -not $ready.ready) {
        throw "The deployed build is not ready: $(if ($ready) { $ready.reason } else { $answer })"
    }
    if ($ExpectCore) {
        $running = Get-RunningCoreDigest ([pscustomobject]@{ pid = $ready.facts.pid })
        if ($running -ne $ExpectCore) {
            throw "The serving core (pid $($ready.facts.pid)) runs $running, not the deployed core $ExpectCore"
        }
    }
    Write-Host "    ready: core pid $($ready.facts.pid) serving $($ready.facts.version), session opened"
    return $ready
}

# What became of the core -Released that the previous app left running, now that the new app runs and -Serving serves:
# kept only on the new app's report that the core gave itself to it (deploy-readiness.mjs waitAdoption). An unchanged
# pid is no such report: a core no app adopts goes on serving until its handoff window runs out, then ends with what it
# ran, and the app starts another.
function Get-CoreHandover {
    param([int]$Released, [int]$Serving, [datetime]$ReleasedAt)
    if ($Serving -ne $Released) { return "the idle core $Released ended while the app was replaced; the new app started $Serving" }
    $diagnostics = Join-Path (Get-DesktopUserDataDir) 'logs\desktop-diagnostics.jsonl'
    $answer = (& node (Join-Path $PSScriptRoot 'deploy-readiness.mjs') "--adopted-pid=$Released" `
            "--released-at=$($ReleasedAt.ToUniversalTime().ToString('o'))" "--diagnostics=$diagnostics" | Out-String).Trim()
    $adoption = $null
    try { $adoption = $answer | ConvertFrom-Json } catch {}
    if ($adoption -and $adoption.adopted) { return "core $Released kept: $($adoption.reason)" }
    return "core $Released not kept ($(if ($adoption) { $adoption.reason } else { $answer })): it ends with what it ran, and the app starts another core"
}

# The real checkout: where the modes other than FastDirect build their core, and whose snapshot script removes a
# handed-off snapshot. FastDirect builds in the deploy's own worktree at its commit (deploy-core-build.ps1): a fixed
# folder, so cargo's incremental state carries over, and one no session edits.
$coreBuildRoot = if ($CoreBuildRoot) { $CoreBuildRoot } elseif ($env:MIXDOG_FASTDIRECT_SOURCE_ROOT) { $env:MIXDOG_FASTDIRECT_SOURCE_ROOT } else { $repoRoot }
$coreCommit = ''
$script:coreHandover = ''

# This PC's build gate (machine-wide build slots; it places each checkout's build folder). Where it is not there,
# cargo runs as it is and builds in the checkout.
$cargoGate = if ($env:MIXDOG_CARGO_GATE) {
    $env:MIXDOG_CARGO_GATE
}
else {
    # A build drive apart from the system drive comes first.
    $found = [IO.DriveInfo]::GetDrives() | Where-Object DriveType -eq 'Fixed' | ForEach-Object Name | Sort-Object -Descending |
        ForEach-Object { Join-Path $_ 'mixdog-build\tools\cargo-gate.ps1' } |
        Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    if ($found) { $found } else { 'C:\mixdog-build\tools\cargo-gate.ps1' }
}
# The native tools (prepare-runtime.mjs) keep their build folders on the gate's volume.
if (-not $env:MIXDOG_BUILD_ROOT -and (Test-Path -LiteralPath $cargoGate -PathType Leaf)) {
    $env:MIXDOG_BUILD_ROOT = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $cargoGate))
}

# `release-local` (native\core\Cargo.toml) is release with more codegen units, for a shorter build: the fast deploy's
# installed app is this PC's own. Every other mode, and every published build, builds `release`. PROFILE in a build script is `release` for both, so dev_only.rs refuses dev-only features in each.
$coreProfile = if ($FastDirect) { 'release-local' } else { 'release' }

# Where the build of $coreBuildRoot lands: the gate's folder for that checkout (cargo-gate.ps1 names it by the
# checkout's folder), else cargo's own. Worked out from the checkout alone, so the front process and the detached
# worker (which gets no environment) name the same file.
function Get-CoreTargetDir {
    if (Test-Path -LiteralPath $cargoGate -PathType Leaf) {
        Push-Location -LiteralPath $coreBuildRoot
        try {
            $raw = & $cargoGate --placement 2>&1
            $rc = $LASTEXITCODE
            $text = ($raw | Out-String).Trim()
            if ($rc -ne 0) {
                throw "cargo-gate at $cargoGate does not support --placement (exit $rc): $text. Update cargo-gate.ps1 or set MIXDOG_CARGO_GATE to one that does."
            }
            $parsed = $null
            try { $parsed = $text | ConvertFrom-Json } catch {}
            if (-not $parsed -or [string]::IsNullOrWhiteSpace([string]$parsed.Target)) {
                throw "cargo-gate at $cargoGate returned an invalid --placement response (expected JSON with .Target): $text. Update cargo-gate.ps1 or set MIXDOG_CARGO_GATE to one that does."
            }
            return [string]$parsed.Target
        }
        finally {
            Pop-Location
        }
    }
    return Join-Path $coreBuildRoot 'native\core\target'
}

function Get-BuiltCorePath {
    if ($CoreBinary) { return $CoreBinary }
    if ($FastDirect) {
        # The stored artifact the plan names: immutable, so the restore paths and the control requests have it too.
        $artifactDir = if ($script:coreArtifactDir) { $script:coreArtifactDir } elseif ($fastPlan) { [string]$fastPlan.groups.core.artifactDir } else { '' }
        if ([string]::IsNullOrWhiteSpace($artifactDir)) { return '' }
        return Join-Path $artifactDir 'mixdogd.exe'
    }
    return Join-Path (Get-CoreTargetDir) "$coreProfile\mixdogd.exe"
}

# FastDirect builds its core from one commit (deploy-core-artifact.mjs): the frozen snapshot's HEAD, or the checkout's
# when it holds no uncommitted change the core reads. Its build, or a stored artifact of the same inputs, is installed.
$script:coreArtifactDir = ''
$deployArtifactHelper = Join-Path $PSScriptRoot 'deploy-core-artifact.mjs'

function Invoke-ArtifactHelper {
    param([string[]]$Arguments)
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $output = @(& node $deployArtifactHelper @Arguments 2>&1)
        $code = $LASTEXITCODE
    }
    finally { $ErrorActionPreference = $previous }
    $text = ($output | ForEach-Object { "$_" }) -join "`n"
    if ($code -ne 0) { throw "deploy-core-artifact $($Arguments[0]) failed: $text" }
    return ($text | ConvertFrom-Json)
}

function Get-DeployLocations {
    $gate = if (Test-Path -LiteralPath $cargoGate -PathType Leaf) { $cargoGate } else { '' }
    return Invoke-ArtifactHelper @('--action=locations', "--gate=$gate")
}

function Find-CoreArtifact {
    param([string]$Commit)
    # The ignored inputs a build of it reads are the real checkout's: a snapshot has none.
    return Invoke-ArtifactHelper @('--action=lookup', "--repo=$repoRoot", "--commit=$Commit", "--store=$((Get-DeployLocations).store)", "--private-root=$coreBuildRoot", "--profile=$coreProfile")
}

# Starts deploy-core-build.ps1 for -Commit as a child of this process; Wait-LocalCoreBuild joins it.
function Start-CoreArtifactBuild {
    param([string]$Commit)
    $resultPath = Join-Path $env:TEMP ("mxcore-" + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
    $gate = if (Test-Path -LiteralPath $cargoGate -PathType Leaf) { $cargoGate } else { '' }
    Write-Step "building the core of $($Commit.Substring(0, 8)) in the deploy's build worktree"
    $process = Start-Process -FilePath (Get-Command pwsh.exe -ErrorAction Stop).Source -NoNewWindow -PassThru -ArgumentList @(
        '-NoLogo', '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass',
        '-File', "`"$(Join-Path $PSScriptRoot 'deploy-core-build.ps1')`"",
        '-Repo', "`"$repoRoot`"", '-Commit', $Commit, '-ResultPath', "`"$resultPath`"", '-LogPath', "`"$resultPath.log`"",
        '-PrivateRoot', "`"$coreBuildRoot`"", '-CargoGate', "`"$gate`"", '-CoreProfile', $coreProfile, '-InstalledCore', "`"$coreExe`""
    )
    $null = $process.Handle
    return [pscustomobject]@{ Process = $process; Binary = $null; ExternalPid = 0; ResultPath = $resultPath; LogPath = "$resultPath.log"; Stopwatch = [Diagnostics.Stopwatch]::StartNew(); Commit = $Commit }
}

# The mixdogd that sends this deploy's control requests: the core it installs, built from this tree, so it knows the
# replacement stop the running core requires. Cargo's copy, which a swap never moves, so the restore paths have it
# too. An incremental deploy that keeps the installed core builds none, and needs none: its plan exists only over an
# install this script deployed last, and an unchanged core group means that core was built from these sources.
function Get-DeployedCore {
    if ($FastDirect -and -not [bool]$fastPlan.full -and -not [bool]$fastPlan.core) { return $coreExe }
    return Get-BuiltCorePath
}

# The app's own updater stops its core for the update, and that core refuses a replacement stop that does not name
# the build replacing it. The updater began naming it in the change that gave mixdogd `ctl stop --revision`, so the
# installed mixdogd's usage tells an older app apart; an install without mixdogd runs 1.4.5's daemon, which asks none.
function Assert-InstalledUpdaterNamesBuild {
    if (-not (Test-Path -LiteralPath $coreExe -PathType Leaf)) { return }
    $usage = & $coreExe ctl stop --help | Out-String
    if ($usage -notmatch '--revision') {
        throw "-ViaUpdater cannot update the installed build at $InstallDir ($installedBefore): its updater does not name the build it installs, which its core requires, so the update would be refused. Deploy this tree once without -ViaUpdater (the default mode or -FastDirect), then rerun -ViaUpdater."
    }
}

function Build-LocalCore {
    return Wait-LocalCoreBuild (Start-LocalCoreBuild)
}

# Starts the core's cargo build and returns at once (a cargo process, so the caller can run other work meanwhile);
# Wait-LocalCoreBuild joins it. A prebuilt core has no process.
function Start-LocalCoreBuild {
    if ($CoreBinary) {
        # Built ahead (any cargo target dir); only valid while the sources are the ones it was stamped with.
        Write-Step "using the prebuilt core $CoreBinary"
        # Out-Host: this function's output is its return value.
        & node $fastDirectHelper --action=assert-core-binary "--binary=$CoreBinary" "--source-root=$coreBuildRoot" | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "The prebuilt core does not match the sources." }
        return [pscustomobject]@{ Process = $null; Binary = $CoreBinary; ExternalPid = 0; ResultPath = ''; LogPath = ''; Stopwatch = $null }
    }
    if ($FastDirect) {
        if ($script:coreArtifactDir) {
            Write-Step "reusing the stored core $script:coreArtifactDir (its inputs are this commit's)"
            return [pscustomobject]@{ Process = $null; Binary = $null; ArtifactDir = $script:coreArtifactDir; ExternalPid = 0; ResultPath = ''; LogPath = ''; Stopwatch = $null }
        }
        if (-not $script:earlyCoreAttached -and ($CoreBuildPid -gt 0 -or -not [string]::IsNullOrWhiteSpace($CoreBuildResultPath))) {
            $script:earlyCoreAttached = $true
            Write-Step "joining the core build started beside snapshot preparation (pid=$CoreBuildPid)"
            return [pscustomobject]@{
                Process     = $null
                Binary      = $null
                ExternalPid = $CoreBuildPid
                ResultPath  = $CoreBuildResultPath
                LogPath     = $CoreBuildLogPath
                Stopwatch   = $null
            }
        }
        return Start-CoreArtifactBuild -Commit $coreCommit
    }
    # `release` for every mode but the fast deploy (see $coreProfile); a change is checked before this, by its tests
    # and in an isolated instance on a `dev` build.
    $profileArguments = if ($coreProfile -eq 'release') { @('--release') } else { @('--profile', $coreProfile) }
    Write-Step "building mixdogd and mixdog-askpass (cargo build $($profileArguments -join ' ') -p mixdog-cli --bin mixdogd -p mixdog-askpass --bin mixdog-askpass)"
    $cargoArguments = @('build') + $profileArguments + @('--locked', '-p', 'mixdog-cli', '--bin', 'mixdogd', '-p', 'mixdog-askpass', '--bin', 'mixdog-askpass')
    $workingDirectory = Join-Path $coreBuildRoot 'native\core'
    $buildTimer = [Diagnostics.Stopwatch]::StartNew()
    if (Test-Path -LiteralPath $cargoGate -PathType Leaf) {
        # The gate reads the checkout from the working directory; a target folder named by the caller's
        # environment would move the build away from the one Get-CoreTargetDir names.
        Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
        $gateShell = (Get-Command pwsh.exe -ErrorAction Stop).Source
        $process = Start-Process -FilePath $gateShell -WorkingDirectory $workingDirectory -NoNewWindow -PassThru `
            -ArgumentList (@('-NoLogo', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $cargoGate) + $cargoArguments)
    }
    else {
        $process = Start-Process -FilePath (Get-Command cargo -ErrorAction Stop).Source -WorkingDirectory $workingDirectory `
            -NoNewWindow -PassThru -ArgumentList $cargoArguments
    }
    $null = $process.Handle
    return [pscustomobject]@{ Process = $process; Binary = $null; ExternalPid = 0; ResultPath = ''; LogPath = ''; Stopwatch = $buildTimer }
}

function Stop-LocalCoreBuild {
    param([object]$Build)
    if (-not $Build) { return }
    if ($Build.ExternalPid -and [int]$Build.ExternalPid -gt 0) {
        $existing = Get-Process -Id ([int]$Build.ExternalPid) -ErrorAction SilentlyContinue
        if ($existing) {
            $ErrorActionPreference = 'Continue'
            try { & taskkill.exe /T /F /PID ([int]$Build.ExternalPid) 2>&1 | Out-Null } catch {}
        }
        if ($Build.ResultPath) { Remove-Item -LiteralPath $Build.ResultPath -Force -ErrorAction SilentlyContinue }
        if ($Build.LogPath) { Remove-Item -LiteralPath $Build.LogPath -Force -ErrorAction SilentlyContinue }
        return
    }
    if ($Build.Process -and -not $Build.Process.HasExited) {
        # Under 'Stop' a taskkill stderr line (a child exited meanwhile) would throw before the root is killed and
        # replace the build's own error; cleanup never throws.
        $ErrorActionPreference = 'Continue'
        try { & taskkill.exe /T /F /PID $Build.Process.Id 2>&1 | Out-Null } catch {}
        if (-not $Build.Process.HasExited) {
            try { $Build.Process.Kill() } catch {}
        }
    }
}

function Wait-LocalCoreBuild {
    param([object]$Build)
    if ($FastDirect -and -not $Build.Binary) { return Wait-CoreArtifact $Build }
    if ($Build.ResultPath) {
        if ($Build.ExternalPid -and [int]$Build.ExternalPid -gt 0) {
            while (Get-Process -Id ([int]$Build.ExternalPid) -ErrorAction SilentlyContinue) {
                Start-Sleep -Milliseconds 250
            }
        }
        $deadline = [DateTime]::UtcNow.AddSeconds(10)
        while (-not (Test-Path -LiteralPath $Build.ResultPath -PathType Leaf) -and [DateTime]::UtcNow -lt $deadline) {
            Start-Sleep -Milliseconds 100
        }
        if (-not (Test-Path -LiteralPath $Build.ResultPath -PathType Leaf)) {
            if ($Build.LogPath -and (Test-Path -LiteralPath $Build.LogPath -PathType Leaf)) {
                Get-Content -LiteralPath $Build.LogPath -Raw | Out-Host
            }
            throw "Early cargo build ended without writing result file: $($Build.ResultPath)"
        }
        $result = Get-Content -LiteralPath $Build.ResultPath -Raw | ConvertFrom-Json
        if ($null -ne $result.elapsedMs) {
            $script:localStepTimings['coreBuildMs'] = [math]::Round([double]$result.elapsedMs)
        }
        $exitCode = [int]$result.exitCode
        if ($exitCode -ne 0) {
            if ($Build.LogPath -and (Test-Path -LiteralPath $Build.LogPath -PathType Leaf)) {
                Get-Content -LiteralPath $Build.LogPath -Raw | Out-Host
            }
            Remove-Item -LiteralPath $Build.ResultPath, $Build.LogPath -Force -ErrorAction SilentlyContinue
            throw "cargo build exited with $exitCode"
        }
        Remove-Item -LiteralPath $Build.ResultPath, $Build.LogPath -Force -ErrorAction SilentlyContinue
    }
    elseif ($Build.Process) {
        $Build.Process.WaitForExit()
        Save-LocalStepTiming 'coreBuildMs' $Build.Stopwatch
        if ($Build.Process.ExitCode -ne 0) { throw "cargo build exited with $($Build.Process.ExitCode)" }
    }
    else {
        return $Build.Binary
    }
    $built = Get-BuiltCorePath
    if (-not (Test-Path -LiteralPath $built -PathType Leaf)) { throw "cargo did not produce $built" }
    $builtAskpass = Join-Path (Split-Path -Parent $built) 'mixdog-askpass.exe'
    if (-not (Test-Path -LiteralPath $builtAskpass -PathType Leaf)) { throw "cargo did not produce $builtAskpass" }
    return $built
}

# The core artifact of this deploy's commit, once its build (joined here) or the store has it. A build handed in by the
# snapshot was started for the first frozen commit; a stored artifact counts only when its inputs are this commit's,
# so a retaken snapshot whose core inputs moved builds again. The plan then swaps the core only if the bytes differ.
function Wait-CoreArtifact {
    param([object]$Build)
    $artifactDir = [string]$Build.ArtifactDir
    if (-not $artifactDir) {
        if ($Build.ExternalPid -and [int]$Build.ExternalPid -gt 0) {
            $runner = Get-Process -Id ([int]$Build.ExternalPid) -ErrorAction SilentlyContinue
            if ($runner) { $runner.WaitForExit() }
        }
        elseif ($Build.Process) { $Build.Process.WaitForExit() }
        if (-not (Test-Path -LiteralPath $Build.ResultPath -PathType Leaf)) {
            throw "The core build ended without writing its result: $($Build.ResultPath)"
        }
        $result = Get-Content -LiteralPath $Build.ResultPath -Raw | ConvertFrom-Json
        if ($null -ne $result.buildMs) { $script:localStepTimings['coreBuildMs'] = [math]::Round([double]$result.buildMs) }
        if ([int]$result.exitCode -ne 0) {
            if ($Build.LogPath -and (Test-Path -LiteralPath $Build.LogPath -PathType Leaf)) { Get-Content -LiteralPath $Build.LogPath -Raw | Out-Host }
            throw "The core build failed: $($result.detail)"
        }
        Remove-Item -LiteralPath $Build.ResultPath, $Build.LogPath -Force -ErrorAction SilentlyContinue
        $found = Find-CoreArtifact -Commit $coreCommit
        if (-not $found) {
            Write-Step 'the core built beside the snapshot is not this commit''s (the snapshot was retaken)'
            return Wait-CoreArtifact (Start-CoreArtifactBuild -Commit $coreCommit)
        }
        $artifactDir = [string]$found.dir
    }
    $script:coreArtifactDir = $artifactDir
    $updated = & node $fastDirectHelper --action=set-core-artifact "--install-dir=$InstallDir" `
        "--state=$FastStatePath" "--plan=$FastPlanPath" "--core-artifact=$artifactDir"
    if ($LASTEXITCODE -ne 0) { throw "FastDirect could not record the core artifact $artifactDir in its plan" }
    $script:fastPlan = ($updated | Out-String | ConvertFrom-Json)
    Write-Host "  core artifact: $artifactDir (core swap: $([bool]$script:fastPlan.core))"
    return Join-Path $artifactDir 'mixdogd.exe'
}

# prepare:runtime recreates .runtime from nothing, so the core is staged after it, never before.
function Install-LocalCoreIntoRuntime {
    param([string]$Binary)
    & node (Join-Path $PSScriptRoot 'stage-core.mjs') "--binary=$Binary" --platform=win32 --arch=x64
    if ($LASTEXITCODE -ne 0) { throw "stage-core exited with $LASTEXITCODE" }
}

function Invoke-Build {
    param(
        [string]$OverrideVersion,
        [switch]$DirectoryOnly,
        [object]$Plan = $null
    )
    Push-Location $desktopDir
    try {
        if ($DirectoryOnly) {
            # Fast local deployment still includes every current Desktop/runtime
            # source file, but intentionally omits the release-only typecheck and
            # NSIS compression stages.
            Invoke-FastDirectChangedOutputs $Plan
            $brandSw = [Diagnostics.Stopwatch]::StartNew()
            & node (Join-Path $PSScriptRoot 'generate-brand-icons.mjs') --win-only
            if ($LASTEXITCODE -ne 0) { throw "generate-brand-icons --win-only exited with $LASTEXITCODE" }
            Save-LocalStepTiming 'brandWinMs' $brandSw
            $builderSw = [Diagnostics.Stopwatch]::StartNew()
            $npx = (Get-Command npx.cmd -ErrorAction Stop).Source
            $builder = Start-Process -FilePath $npx `
                -ArgumentList @('electron-builder', '--dir', '--win', '--x64', '--publish', 'never', "-c.extraMetadata.version=$OverrideVersion") `
                -WorkingDirectory $desktopDir -NoNewWindow -Wait -PassThru
            if ($builder.ExitCode -ne 0) { throw "electron-builder --dir exited with $($builder.ExitCode)" }
            Save-LocalStepTiming 'electronBuilderMs' $builderSw
            # The same integrity check the release package passes, for this machine's package only (no server bundles).
            $verifySw = [Diagnostics.Stopwatch]::StartNew()
            & node (Join-Path $PSScriptRoot 'verify-staged-package.mjs') "--resources=$(Join-Path $unpackedDir 'resources')" --platform=win32 --arch=x64 --host-only | Out-Host
            if ($LASTEXITCODE -ne 0) { throw "verify-staged-package exited with $LASTEXITCODE" }
            Assert-DesktopCoreArtifact $unpackedDir
            Save-LocalStepTiming 'verifyStagedMs' $verifySw
            Write-Step 'complete win-unpacked fallback ready'
            return
        }
        # The steps of build:win, except that the core is the one cargo builds here: build:win stages release
        # builds of every platform, which only CI has.
        & npm.cmd run build
        if ($LASTEXITCODE -ne 0) { throw "build exited with $LASTEXITCODE" }
        & npm.cmd run prepare:runtime -- --platform=win32 --arch=x64
        if ($LASTEXITCODE -ne 0) { throw "prepare:runtime exited with $LASTEXITCODE" }
        Install-LocalCoreIntoRuntime (Build-LocalCore)
        & node (Join-Path $PSScriptRoot 'generate-brand-icons.mjs') --win-only
        if ($LASTEXITCODE -ne 0) { throw "generate-brand-icons --win-only exited with $LASTEXITCODE" }
        $builderArguments = @('electron-builder', '--win', '--x64', '--publish', 'never')
        if (-not [string]::IsNullOrWhiteSpace($OverrideVersion)) { $builderArguments += "-c.extraMetadata.version=$OverrideVersion" }
        & npx.cmd @builderArguments
        if ($LASTEXITCODE -ne 0) { throw "electron-builder exited with $LASTEXITCODE" }
        & node (Join-Path $PSScriptRoot 'verify-staged-package.mjs') "--resources=$(Join-Path $unpackedDir 'resources')" --platform=win32 --arch=x64 --host-only | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "verify-staged-package exited with $LASTEXITCODE" }
        & npm.cmd run verify:update-metadata
        if ($LASTEXITCODE -ne 0) { throw "verify:update-metadata exited with $LASTEXITCODE" }
    }
    finally {
        Pop-Location
    }
}

function Get-FastDirectPlan {
    param([switch]$ForceFull)
    $planArgs = @(
        $fastDirectHelper, '--action=plan', "--install-dir=$InstallDir",
        "--state=$FastStatePath", "--plan=$FastPlanPath", "--force-full=$([bool]$ForceFull)",
        "--commit=$coreCommit", "--core-artifact=$script:coreArtifactDir", "--core-binary=$CoreBinary"
    )
    $output = & node @planArgs
    if ($LASTEXITCODE -ne 0) { throw "FastDirect planning exited with $LASTEXITCODE" }
    return ($output | Out-String | ConvertFrom-Json)
}

function Assert-FastDirectPlanCurrent {
    & node $fastDirectHelper --action=assert-current "--install-dir=$InstallDir" `
        "--plan=$FastPlanPath"
    if ($LASTEXITCODE -ne 0) {
        throw 'FastDirect inputs changed after planning/build; rerun the deploy before installing artifacts.'
    }
}

function Test-FastDirectNoOp {
    param([object]$Plan)
    return (
        -not [bool]$Plan.full -and
        @($Plan.targets).Count -eq 0 -and
        -not [bool]$Plan.core -and
        -not [bool]$Plan.runtime -and
        -not (Test-RelayEnvChanged)
    )
}

function Complete-FastDirectNoOp {
    # `exit` inside a function ends the whole script, not just this function.
    Stop-UnattachedEarlyCore
    Write-Host 'FastDirect inputs are unchanged; nothing to build, stop, or restart.' -ForegroundColor Green
    if ($BuildOnly) {
        Write-FastDirectReceipt -Status 'build-noop' -Detail 'no local changes'
    }
    elseif ($PreSwapCheckOnly) {
        Write-Step 'pre-swap checks passed (no local changes)'
    }
    else {
        Write-Host "installed app relay : $(Format-RelayDisplay (Get-TargetRelayEnv))"
        if ($NoLaunch) {
            Write-FastDirectReceipt -Status 'staged' -Detail 'no changes; not launched (-NoLaunch), so not proven serving'
        }
        else {
            # Nothing to install, yet completed still means the installed pair serves: a stopped app is started first.
            try { Assert-DeployReady -ExpectCore ([string]$fastPlan.installed.coreExe) -Version (Get-InstalledSemVer) | Out-Null }
            catch {
                Write-Step "the installed build is not serving ($($_.Exception.Message)); starting it"
                Start-DetachedMixdogApp
                Assert-DeployReady -ExpectCore ([string]$fastPlan.installed.coreExe) -Version (Get-InstalledSemVer) | Out-Null
            }
            Write-FastDirectReceipt -Status 'completed' -Detail 'no changes; the installed build serves'
        }
        Remove-HandedOffSnapshot
    }
    exit 0
}

function Get-FastRendererWatchState {
    if (-not (Test-Path -LiteralPath $fastRendererWatchState -PathType Leaf)) { return $null }
    try {
        return Get-Content -LiteralPath $fastRendererWatchState -Raw | ConvertFrom-Json
    }
    catch {
        return $null
    }
}

function Get-FastRendererWatchProcess {
    $state = Get-FastRendererWatchState
    if ($null -eq $state -or -not $state.pid) { return $null }
    $process = Get-CimInstance Win32_Process -Filter "ProcessId = $([int]$state.pid)" `
        -ErrorAction SilentlyContinue
    if ($null -eq $process -or $process.CommandLine -notlike '*dev-renderer-watch.mjs*') {
        return $null
    }
    return $process
}

function Stop-FastRendererWatch {
    $process = Get-FastRendererWatchProcess
    if ($process) {
        Stop-Process -Id $process.ProcessId -Force -ErrorAction SilentlyContinue
        try { Wait-Process -Id $process.ProcessId -Timeout 5 -ErrorAction SilentlyContinue } catch {}
    }
    Remove-Item -LiteralPath $fastRendererWatchState -Force -ErrorAction SilentlyContinue
}

function Start-FastRendererWatch {
    $cacheDir = Split-Path -Parent $fastRendererWatchState
    New-Item -ItemType Directory -Path $cacheDir -Force | Out-Null
    Remove-Item -LiteralPath $fastRendererWatchState, $fastRendererWatchLog, `
        $fastRendererWatchErrorLog -Force -ErrorAction SilentlyContinue
    $node = (Get-Command node.exe -ErrorAction Stop).Source
    $process = Start-Process -FilePath $node `
        -ArgumentList @($fastRendererWatchHelper, "--state=$fastRendererWatchState") `
        -WorkingDirectory $desktopDir -WindowStyle Hidden -PassThru `
        -RedirectStandardOutput $fastRendererWatchLog `
        -RedirectStandardError $fastRendererWatchErrorLog
    Start-Sleep -Milliseconds 250
    if ($process.HasExited) {
        $detail = if (Test-Path -LiteralPath $fastRendererWatchErrorLog) {
            Get-Content -LiteralPath $fastRendererWatchErrorLog -Raw
        }
        else { 'no watcher error output' }
        throw "renderer watcher exited during startup: $detail"
    }
}

function Test-FastRendererOutputFresh {
    param([object]$Plan)
    $output = Join-Path $desktopDir 'out\renderer\index.html'
    if (-not (Test-Path -LiteralPath $output -PathType Leaf)) { return $false }
    $outputMtimeMs = ([DateTimeOffset](Get-Item -LiteralPath $output).LastWriteTimeUtc).ToUnixTimeMilliseconds()
    $requiredMtimeMs = [Math]::Max(
        [double]$Plan.groups.renderer.newestMtimeMs,
        [double]$Plan.groups.package.newestMtimeMs
    )
    return $outputMtimeMs -ge $requiredMtimeMs
}

function Complete-FastRendererWatchBuild {
    param([object]$Plan)
    # A snapshot deploy builds in a throwaway worktree that is removed afterwards: a watcher started there would
    # watch a folder about to vanish, so the renderer is built once, as the plan says.
    if ($env:MIXDOG_FASTDIRECT_SOURCE_ROOT -and
        ([IO.Path]::GetFullPath($env:MIXDOG_FASTDIRECT_SOURCE_ROOT).TrimEnd('\') -ine $repoRoot.TrimEnd('\'))) {
        return $Plan
    }
    try {
        $state = Get-FastRendererWatchState
        $process = Get-FastRendererWatchProcess
        $configMtimeMs = ([DateTimeOffset](Get-Item -LiteralPath `
                (Join-Path $desktopDir 'electron.vite.config.ts')).LastWriteTimeUtc).ToUnixTimeMilliseconds()
        if ($process -and ([double]$state.configMtimeMs + 1) -lt $configMtimeMs) {
            Write-Step 'restarting renderer watch cache for changed build config'
            Stop-FastRendererWatch
            $process = $null
        }
        if (-not $process) {
            Write-Step 'starting persistent production renderer build cache'
            Start-FastRendererWatch
        }
        else {
            Write-Step 'waiting for persistent renderer rebuild'
        }

        $deadline = [DateTime]::UtcNow.AddSeconds(90)
        while ([DateTime]::UtcNow -lt $deadline) {
            if (Test-FastRendererOutputFresh $Plan) {
                Write-Step 'reusing warm renderer build'
                return Get-FastDirectPlan
            }
            $state = Get-FastRendererWatchState
            if ($state -and $state.status -eq 'error') {
                throw "renderer watcher failed: $($state.detail)"
            }
            if (-not (Get-FastRendererWatchProcess)) {
                throw 'renderer watcher stopped before producing a fresh build'
            }
            Start-Sleep -Milliseconds 200
        }
        throw 'renderer watcher did not produce a fresh build within 90 seconds'
    }
    catch {
        Write-Warning "$($_.Exception.Message); falling back to a one-shot renderer build"
        Stop-FastRendererWatch
        return $Plan
    }
}

function Test-LocalUnminifiedBuild {
    # Unminified output is strictly for local-only deploy:local installs; VPS/remote (deploy-fast)
    # and release/updater builds always stay minified.
    return [bool]($FastDirect -and $DeployMode -eq 'deploy-local')
}

function Get-ElectronOutputCacheRoot {
    $mode = if (Test-LocalUnminifiedBuild) { 'unminified' } else { 'minified' }
    return Join-Path $desktopDir ".cache\dev-fast-direct-out\$mode"
}

function Restore-CachedElectronOutput {
    param(
        [string]$Target,
        [string]$EntryRelativePath,
        [object]$Plan
    )
    $targetHash = [string]$Plan.groups.$Target.hash
    $packageHash = [string]$Plan.groups.package.hash
    if ([string]::IsNullOrWhiteSpace($targetHash) -or [string]::IsNullOrWhiteSpace($packageHash)) { return $false }
    $mode = if (Test-LocalUnminifiedBuild) { 'unminified' } else { 'minified' }
    $cacheRoot = Get-ElectronOutputCacheRoot
    $cacheDir = Join-Path $cacheRoot $Target
    $metaPath = Join-Path $cacheRoot "$Target.meta.json"
    if (-not (Test-Path -LiteralPath $metaPath -PathType Leaf) -or -not (Test-Path -LiteralPath $cacheDir -PathType Container)) {
        return $false
    }
    $entryLeaf = Split-Path -Leaf $EntryRelativePath
    if (-not (Test-Path -LiteralPath (Join-Path $cacheDir $entryLeaf) -PathType Leaf)) {
        return $false
    }
    # Verify not only FastDirect's targetHash/packageHash, but every file and glob directory
    # Rollup actually bundled into this target (including cross-root imports like src/renderer
    # or packages/protocol-client that plan.groups.main/renderer may not list directly).
    $verifyScript = @'
const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const [metaPath, repoRoot, mode, targetHash, packageHash] = process.argv.slice(1);
const isWin = process.platform === 'win32';
const normKey = (p) => (isWin ? p.toLowerCase() : p);
const repoReal = fs.realpathSync(repoRoot);
const rootPkgKey = normKey(path.join(repoReal, 'package.json'));
const desktopPkgKey = normKey(path.join(repoReal, 'apps', 'desktop', 'package.json'));

function readNormalized(filePath) {
  const buf = fs.readFileSync(filePath);
  const key = normKey(filePath);
  if (key === rootPkgKey || key === desktopPkgKey) {
    const parsed = JSON.parse(buf.toString('utf8'));
    delete parsed.scripts;
    if (parsed.packageManager === 'traversal@0.0.0') delete parsed.packageManager;
    return Buffer.from(JSON.stringify(parsed));
  }
  return buf;
}
function sha256(buf) {
  return crypto.createHash('sha256').update(buf).digest('hex');
}
function sameArray(a, b) {
  if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) if (a[i] !== b[i]) return false;
  return true;
}

try {
  const meta = JSON.parse(fs.readFileSync(metaPath, 'utf8'));
  if (
    meta.schemaVersion !== 2 ||
    meta.mode !== mode ||
    meta.targetHash !== targetHash ||
    meta.packageHash !== packageHash ||
    !meta.repoFiles ||
    typeof meta.repoFiles !== 'object'
  ) {
    process.exit(1);
  }
  const repoEntries = Object.entries(meta.repoFiles);
  if (repoEntries.length === 0) process.exit(1);

  for (const [rel, expected] of Object.entries(meta.lockHashes || {})) {
    const full = path.join(repoReal, ...rel.split('/'));
    if (expected === null) {
      if (fs.existsSync(full)) process.exit(1);
    } else if (sha256(fs.readFileSync(full)) !== expected) {
      process.exit(1);
    }
  }
  for (const [rel, expected] of repoEntries) {
    const full = path.join(repoReal, ...rel.split('/'));
    if (sha256(readNormalized(full)) !== expected) process.exit(1);
  }
  for (const [absPath, expected] of Object.entries(meta.externalFiles || {})) {
    const st = fs.statSync(absPath);
    if (!st.isFile() || st.size !== expected.size || st.mtimeMs !== expected.mtimeMs) process.exit(1);
  }
  for (const [rel, expected] of Object.entries(meta.repoDirs || {})) {
    const full = path.join(repoReal, ...rel.split('/'));
    if (!sameArray(fs.readdirSync(full).sort(), expected)) process.exit(1);
  }
  for (const [absPath, expected] of Object.entries(meta.externalDirs || {})) {
    if (!sameArray(fs.readdirSync(absPath).sort(), expected)) process.exit(1);
  }
  process.exit(0);
} catch {
  process.exit(1);
}
'@
    try {
        & node -e $verifyScript $metaPath $repoRoot $mode $targetHash $packageHash 2>$null | Out-Null
        if ($LASTEXITCODE -ne 0) { return $false }
        $destination = Join-Path $desktopDir "out\$Target"
        if (Test-Path -LiteralPath $destination) {
            Remove-Item -LiteralPath $destination -Recurse -Force -ErrorAction Stop
        }
        New-Item -ItemType Directory -Path (Split-Path -Parent $destination) -Force | Out-Null
        Copy-Item -LiteralPath $cacheDir -Destination $destination -Recurse -Force
        return (Test-Path -LiteralPath (Join-Path $desktopDir $EntryRelativePath) -PathType Leaf)
    }
    catch {
        return $false
    }
}

function Save-CachedElectronOutput {
    param(
        [string]$Target,
        [string]$EntryRelativePath,
        [object]$Plan,
        [string]$BuildInputsManifestPath = ''
    )
    $source = Join-Path $desktopDir "out\$Target"
    if (-not (Test-Path -LiteralPath (Join-Path $desktopDir $EntryRelativePath) -PathType Leaf)) { return }
    if ([string]::IsNullOrWhiteSpace($BuildInputsManifestPath) -or -not (Test-Path -LiteralPath $BuildInputsManifestPath -PathType Leaf)) {
        return
    }
    $targetHash = [string]$Plan.groups.$Target.hash
    $packageHash = [string]$Plan.groups.package.hash
    if ([string]::IsNullOrWhiteSpace($targetHash) -or [string]::IsNullOrWhiteSpace($packageHash)) { return }
    $mode = if (Test-LocalUnminifiedBuild) { 'unminified' } else { 'minified' }
    $cacheRoot = Get-ElectronOutputCacheRoot
    $cacheDir = Join-Path $cacheRoot $Target
    $metaPath = Join-Path $cacheRoot "$Target.meta.json"
    $tempDir = "$cacheDir.$PID.tmp"
    $tempMetaPath = "$metaPath.$PID.tmp"
    $metaScript = @'
const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const [manifestPath, target, repoRoot, mode, targetHash, packageHash, outMetaPath] = process.argv.slice(1);
const isWin = process.platform === 'win32';
const normKey = (p) => (isWin ? p.toLowerCase() : p);
const repoReal = fs.realpathSync(repoRoot);
const repoPrefix = `${normKey(repoReal)}${path.sep}`;
const nodeModulesSeg = `${path.sep}node_modules${path.sep}`;
const rootPkgKey = normKey(path.join(repoReal, 'package.json'));
const desktopPkgKey = normKey(path.join(repoReal, 'apps', 'desktop', 'package.json'));

function readNormalized(filePath) {
  const buf = fs.readFileSync(filePath);
  const key = normKey(filePath);
  if (key === rootPkgKey || key === desktopPkgKey) {
    const parsed = JSON.parse(buf.toString('utf8'));
    delete parsed.scripts;
    if (parsed.packageManager === 'traversal@0.0.0') delete parsed.packageManager;
    return Buffer.from(JSON.stringify(parsed));
  }
  return buf;
}
function sha256(buf) {
  return crypto.createHash('sha256').update(buf).digest('hex');
}

const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
const targetData = manifest?.[target];
if (!targetData?.files || typeof targetData.files !== 'object' || Object.keys(targetData.files).length === 0) {
  process.exit(1);
}

const repoFiles = {};
const externalFiles = {};
for (const rawFile of Object.keys(targetData.files).sort()) {
  const realFile = fs.realpathSync(rawFile);
  const key = normKey(realFile);
  if (key.startsWith(repoPrefix) && !key.includes(nodeModulesSeg)) {
    const rel = path.relative(repoReal, realFile).replaceAll('\\', '/');
    repoFiles[rel] = sha256(readNormalized(realFile));
  } else {
    const st = fs.statSync(realFile);
    externalFiles[realFile] = { size: st.size, mtimeMs: st.mtimeMs };
  }
}
if (Object.keys(repoFiles).length === 0) process.exit(1);

const repoDirs = {};
const externalDirs = {};
for (const rawDir of Object.keys(targetData.dirs || {}).sort()) {
  const realDir = fs.realpathSync(rawDir);
  const key = normKey(realDir);
  const entries = fs.readdirSync(realDir).sort();
  if (key.startsWith(repoPrefix) && !key.includes(nodeModulesSeg)) {
    const rel = path.relative(repoReal, realDir).replaceAll('\\', '/');
    repoDirs[rel] = entries;
  } else {
    externalDirs[realDir] = entries;
  }
}

const lockHashes = {};
for (const rel of ['package-lock.json', 'apps/desktop/package-lock.json']) {
  const full = path.join(repoReal, ...rel.split('/'));
  lockHashes[rel] = fs.existsSync(full) ? sha256(fs.readFileSync(full)) : null;
}

fs.writeFileSync(
  outMetaPath,
  JSON.stringify({
    schemaVersion: 2,
    mode,
    targetHash,
    packageHash,
    lockHashes,
    repoFiles,
    externalFiles,
    repoDirs,
    externalDirs,
  })
);
'@
    try {
        New-Item -ItemType Directory -Path $cacheRoot -Force | Out-Null
        if (Test-Path -LiteralPath $tempMetaPath) { Remove-Item -LiteralPath $tempMetaPath -Force -ErrorAction SilentlyContinue }
        & node -e $metaScript $BuildInputsManifestPath $Target $repoRoot $mode $targetHash $packageHash $tempMetaPath 2>$null | Out-Null
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $tempMetaPath -PathType Leaf)) { return }
        if (Test-Path -LiteralPath $metaPath) { Remove-Item -LiteralPath $metaPath -Force -ErrorAction Stop }
        if (Test-Path -LiteralPath $tempDir) { Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue }
        Copy-Item -LiteralPath $source -Destination $tempDir -Recurse -Force
        if (Test-Path -LiteralPath $cacheDir) { Remove-Item -LiteralPath $cacheDir -Recurse -Force -ErrorAction Stop }
        Move-Item -LiteralPath $tempDir -Destination $cacheDir -Force
        Move-Item -LiteralPath $tempMetaPath -Destination $metaPath -Force
    }
    catch {
        if (Test-Path -LiteralPath $tempDir) { Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue }
        if (Test-Path -LiteralPath $tempMetaPath) { Remove-Item -LiteralPath $tempMetaPath -Force -ErrorAction SilentlyContinue }
    }
}

function Invoke-SelectedElectronBuild {
    param(
        [string[]]$Targets,
        [string]$BuildInputsManifestPath = ''
    )
    if (@($Targets).Count -eq 0) { return }
    Push-Location $desktopDir
    try {
        $previousTargets = $env:MIXDOG_ELECTRON_BUILD_TARGETS
        $previousUnminified = $env:MIXDOG_DEV_UNMINIFIED
        $previousInputsManifest = $env:MIXDOG_BUILD_INPUTS_MANIFEST
        $env:MIXDOG_ELECTRON_BUILD_TARGETS = $Targets -join ','
        if (-not [string]::IsNullOrWhiteSpace($BuildInputsManifestPath)) {
            $env:MIXDOG_BUILD_INPUTS_MANIFEST = $BuildInputsManifestPath
        }
        if (Test-LocalUnminifiedBuild) {
            $env:MIXDOG_DEV_UNMINIFIED = '1'
        }
        elseif ($FastDirect) {
            Remove-Item Env:MIXDOG_DEV_UNMINIFIED -ErrorAction SilentlyContinue
        }
        & npx.cmd electron-vite build
        if ($LASTEXITCODE -ne 0) { throw "electron-vite incremental build exited with $LASTEXITCODE" }
    }
    finally {
        if ($null -eq $previousTargets) {
            Remove-Item Env:MIXDOG_ELECTRON_BUILD_TARGETS -ErrorAction SilentlyContinue
        }
        else {
            $env:MIXDOG_ELECTRON_BUILD_TARGETS = $previousTargets
        }
        if ($null -eq $previousUnminified) {
            Remove-Item Env:MIXDOG_DEV_UNMINIFIED -ErrorAction SilentlyContinue
        }
        else {
            $env:MIXDOG_DEV_UNMINIFIED = $previousUnminified
        }
        if ($null -eq $previousInputsManifest) {
            Remove-Item Env:MIXDOG_BUILD_INPUTS_MANIFEST -ErrorAction SilentlyContinue
        }
        else {
            $env:MIXDOG_BUILD_INPUTS_MANIFEST = $previousInputsManifest
        }
        Pop-Location
    }
}

function Invoke-FastDirectChangedOutputs {
    param([object]$Plan)
    if ($null -eq $Plan) { throw 'FastDirect build plan is required.' }
    $targets = if ($Plan.full) {
        @('main', 'preload', 'renderer')
    }
    else {
        @($Plan.targets)
    }
    # Freshness is a claim about SOURCES, and a target whose output is not on
    # disk cannot be fresh no matter what the plan says. A snapshot deploy
    # builds in a throwaway worktree that starts with no `out/`, so unchanged
    # targets are seeded from the hash-verified output cache in `.cache` before
    # checking for missing outputs.
    $targetArtifacts = [ordered]@{
        main     = 'out\main\index.js'
        preload  = 'out\preload\index.js'
        renderer = 'out\renderer\index.html'
    }
    # Only a deploy that stages a shell reads `out/` (the complete one, or one with a changed target): a plan that
    # swaps the core or the runtime package alone builds no Electron target.
    $stagesShell = [bool]$Plan.full -or $targets.Count -gt 0
    $seededTargets = @()
    if ($stagesShell) {
        foreach ($name in $targetArtifacts.Keys) {
            if (-not (Test-Path -LiteralPath (Join-Path $desktopDir $targetArtifacts[$name]) -PathType Leaf)) {
                if (Restore-CachedElectronOutput -Target $name -EntryRelativePath $targetArtifacts[$name] -Plan $Plan) {
                    $seededTargets += $name
                }
            }
        }
        if ($seededTargets.Count -gt 0) {
            Write-Step "seeded cached Electron output(s): $($seededTargets -join ', ')"
        }
    }
    $missingTargets = @($targetArtifacts.Keys | Where-Object {
            $stagesShell -and -not (Test-Path -LiteralPath (Join-Path $desktopDir $targetArtifacts[$_]) -PathType Leaf)
        })
    if ($missingTargets.Count -gt 0) {
        Write-Step "missing build output for: $($missingTargets -join ', ')"
        $targets = @($targetArtifacts.Keys | Where-Object { $_ -in $targets -or $_ -in $missingTargets })
    }
    $reusedTargets = @($targets | Where-Object {
            ($ReuseBuild -or [bool]$Plan.prebuilt.$_ -or $_ -in $seededTargets) -and $_ -notin $missingTargets
        })
    $buildTargets = @($targets | Where-Object { $_ -notin $reusedTargets })
    if ($reusedTargets.Count -gt 0) {
        Write-Step "reusing fresh Electron target(s): $($reusedTargets -join ', ')"
    }
    # The core's cargo build shares nothing with the Electron build or the runtime preparation, so it runs beside
    # them and is joined before the core is staged (prepare:runtime recreates .runtime, so the core goes in after it).
    $coreBuild = $null
    try {
        if ($Plan.full -or [bool]$Plan.core) {
            $coreBuild = Start-LocalCoreBuild
        }
        if ($buildTargets.Count -gt 0) {
            Write-Step "building changed Electron target(s): $($buildTargets -join ', ')"
            $buildInputsManifest = Join-Path $env:TEMP ("mx-build-inputs-" + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
            try {
                $electronSw = [Diagnostics.Stopwatch]::StartNew()
                Invoke-SelectedElectronBuild -Targets $buildTargets -BuildInputsManifestPath $buildInputsManifest
                Save-LocalStepTiming 'electronBuildMs' $electronSw
                foreach ($builtTarget in $buildTargets) {
                    Save-CachedElectronOutput -Target $builtTarget -EntryRelativePath $targetArtifacts[$builtTarget] -Plan $Plan -BuildInputsManifestPath $buildInputsManifest
                }
            }
            finally {
                Remove-Item -LiteralPath $buildInputsManifest -Force -ErrorAction SilentlyContinue
            }
        }
        if ($stagesShell) {
            # What each staged target bundled, so the next plan sees an edit outside its folders (the protocol client).
            & node $fastDirectHelper --action=record-bundle-inputs "--install-dir=$InstallDir" `
                "--plan=$FastPlanPath" "--cache-root=$(Get-ElectronOutputCacheRoot)" | Out-Host
            if ($LASTEXITCODE -ne 0) { throw "FastDirect could not record the bundled inputs (exit $LASTEXITCODE)" }
        }
        if ($Plan.full) {
            Push-Location $desktopDir
            try {
                Write-Step 'preparing the production runtime for the complete fallback'
                $runtimeSw = [Diagnostics.Stopwatch]::StartNew()
                & npm.cmd run prepare:runtime -- --platform=win32 --arch=x64
                if ($LASTEXITCODE -ne 0) { throw "prepare:runtime exited with $LASTEXITCODE" }
                Save-LocalStepTiming 'runtimePrepareMs' $runtimeSw
            }
            finally {
                Pop-Location
            }
            $builtCore = Wait-LocalCoreBuild $coreBuild
            $coreBuild = $null
            $stageCoreSw = [Diagnostics.Stopwatch]::StartNew()
            Install-LocalCoreIntoRuntime $builtCore
            Save-LocalStepTiming 'stageCoreMs' $stageCoreSw
            return
        }
        if ([bool]$Plan.runtime) {
            Push-Location $desktopDir
            try {
                Write-Step 'preparing the changed runtime package'
                $runtimeSw = [Diagnostics.Stopwatch]::StartNew()
                # Through npm like prepare:runtime: the script packs via npm_execpath.
                & npm.cmd run prepare:fast-runtime-code -- `
                    "--dependency-hash=$($Plan.groups.runtimeDependencies.hash)" `
                    "--runtime-hash=$($Plan.groups.runtime.hash)"
                if ($LASTEXITCODE -ne 0) { throw "prepare-fast-runtime-code exited with $LASTEXITCODE" }
                Save-LocalStepTiming 'runtimePrepareMs' $runtimeSw
            }
            finally {
                Pop-Location
            }
        }
        if ($coreBuild) {
            Wait-LocalCoreBuild $coreBuild | Out-Null
            $coreBuild = $null
        }
    }
    finally {
        Stop-LocalCoreBuild $coreBuild
    }
}

function Invoke-FastDirectIncrementalBuild {
    param([object]$Plan)
    Invoke-FastDirectChangedOutputs $Plan
    $assertSw = [Diagnostics.Stopwatch]::StartNew()
    Assert-FastDirectPlanCurrent
    Save-LocalStepTiming 'buildAssertCurrentMs' $assertSw
    $targets = @($Plan.targets)
    if ($targets.Count -gt 0) {
        Write-Step 'staging incremental app.asar'
        $stageSw = [Diagnostics.Stopwatch]::StartNew()
        & node $fastDirectHelper --action=stage-shell "--install-dir=$InstallDir" `
            "--plan=$FastPlanPath" "--artifact=$FastArtifactDir"
        if ($LASTEXITCODE -ne 0) { throw "FastDirect shell staging exited with $LASTEXITCODE" }
        Save-LocalStepTiming 'stageShellMs' $stageSw
    }
}

# Records the installed generation as the deployed one (dev-fast-direct's state), from the plan that built it.
function Save-FastDirectState {
    param([string]$Plan)
    & node $fastDirectHelper --action=commit "--install-dir=$InstallDir" "--state=$FastStatePath" "--plan=$Plan"
    if ($LASTEXITCODE -ne 0) { throw "FastDirect state commit exited with $LASTEXITCODE" }
}

# Whether a failed swap may still be undone: not once its generation is proven and being retired (`committed`, or
# retired already), when some of the previous generation's backups may be gone; the next deploy finishes that instead.
function Test-SwapUndoable {
    param([bool]$Retiring)
    return (-not $Retiring) -or [string](Read-DeployRecord (Get-DeployJournalPath $InstallDir)).phase -eq 'swapping'
}

# -NoLaunch installed a generation nothing has proven: the journal keeps the previous one beside it, with a copy of the
# plan that records the new one, until a launch proves it (Resolve-PendingDeploy).
function Save-PendingDeploy {
    param([object[]]$Entries, [string]$ExpectCore)
    $journal = Get-DeployJournalPath $InstallDir
    Write-DeployFile "$journal.plan.json" ([IO.File]::ReadAllBytes($FastPlanPath))
    Write-DeployJournal -InstallDir $InstallDir -DeployId $DeployId -Phase 'unverified' -Entries $Entries `
        -ExpectCore $ExpectCore -PlanPath "$journal.plan.json"
    Write-Host "    not launched (-NoLaunch): the previous generation stays beside this one until a launch proves it ($journal)"
}

# A swap the last deploy left: cut off (`swapping`), installed with -NoLaunch (`unverified`), or proven and cut off while
# its previous generation was retired (`committed`). Before this deploy plans, a retirement is finished; an unverified
# generation that a running app serves is proven and retired; anything else is put back. Files of a running build are
# never touched.
function Resolve-PendingDeploy {
    $journalPath = Get-DeployJournalPath $InstallDir
    $journal = Read-DeployRecord $journalPath
    if (-not $journal) { return }
    $commit = { param($Plan) Save-FastDirectState $Plan }
    if ([string]$journal.phase -eq 'committed') {
        Write-Step "finishing the retirement of the generation the deploy $($journal.deployId) replaced"
        [void](Resume-DeploySwap -InstallDir $InstallDir -Commit $commit)
        return
    }
    if ([string]$journal.phase -eq 'unverified' -and @(Get-AppProcess).Count) {
        try {
            Assert-DeployReady -ExpectCore ([string]$journal.expectCore) -Version (Get-InstalledSemVer) | Out-Null
        }
        catch {
            throw "The deploy $($journal.deployId) installed a build no launch has proven, and the running app does not serve it ($($_.Exception.Message)). Quit Mixdog and deploy again: the previous generation is put back first."
        }
        Complete-DeploySwap -InstallDir $InstallDir -DeployId ([string]$journal.deployId) -Entries @($journal.entries) `
            -PlanPath ([string]$journal.plan) -Commit $commit
        Write-Step "the running app proves the -NoLaunch deploy $($journal.deployId); its previous generation is dropped"
        return
    }
    if (@(Get-InstalledMixdogProcess).Count) {
        throw "The deploy $($journal.deployId) left $InstallDir $($journal.phase) ($journalPath). Quit Mixdog and deploy again: the previous generation is put back first."
    }
    Write-Step "putting back the generation the deploy $($journal.deployId) left $($journal.phase)"
    [void](Resume-DeploySwap -InstallDir $InstallDir -Commit $commit)
}

function Install-UnpackedBuild {
    if (-not (Test-Path -LiteralPath (Join-Path $unpackedDir 'Mixdog.exe') -PathType Leaf)) {
        throw "Unpacked desktop artifact missing: $unpackedDir"
    }
    Assert-DesktopCoreArtifact $unpackedDir
    $installParent = Split-Path -Parent $InstallDir
    $installLeaf = Split-Path -Leaf $InstallDir
    $backupDir = Join-Path $installParent ".$installLeaf.fast-backup-$PID"
    if (Test-Path -LiteralPath $backupDir) {
        throw "Fast deploy backup path already exists: $backupDir"
    }
    $sourceResources = Join-Path $unpackedDir 'resources'
    $installedResources = Join-Path $InstallDir 'resources'
    $sourceUpdateMetadata = Join-Path $sourceResources 'app-update.yml'
    $installedUpdateMetadata = Join-Path $installedResources 'app-update.yml'
    if (-not (Test-Path -LiteralPath $sourceUpdateMetadata -PathType Leaf) -and
        (Test-Path -LiteralPath $installedUpdateMetadata -PathType Leaf)) {
        Copy-Item -LiteralPath $installedUpdateMetadata -Destination $sourceUpdateMetadata -Force
    }
    & node (Join-Path $PSScriptRoot 'verify-update-metadata.mjs') "--dist=$distDir"
    if ($LASTEXITCODE -ne 0) { throw "verify-update-metadata exited with $LASTEXITCODE" }
    $replaced = [System.Collections.Generic.List[object]]::new()
    function Move-WithRetry {
        param(
            [string]$Source,
            [string]$Destination,
            [string]$Stage
        )
        $deadline = [DateTime]::UtcNow.AddSeconds(15)
        do {
            try {
                Move-Item -LiteralPath $Source -Destination $Destination -ErrorAction Stop
                return
            }
            catch {
                if ([DateTime]::UtcNow -ge $deadline) {
                    throw "$Stage failed: $($_.Exception.Message)"
                }
                Start-Sleep -Milliseconds 250
            }
        } while ($true)
    }
    $retiring = $false
    try {
        $swapSw = [Diagnostics.Stopwatch]::StartNew()
        New-Item -ItemType Directory -Path $backupDir -ErrorAction Stop | Out-Null
        # Every entry the build produced is app-owned: an Electron upgrade also
        # changes the Chromium files beside Mixdog.exe, and a new executable
        # beside the previous version's V8 snapshot dies at startup. Leaving the
        # installation directory itself in place avoids locks on debug.log and
        # preserves the registered uninstaller and shortcuts.
        $entries = @(foreach ($entry in @(Get-ChildItem -LiteralPath $unpackedDir -Force)) {
                [pscustomobject]@{ Installed = Join-Path $InstallDir $entry.Name; Backup = Join-Path $backupDir $entry.Name; Source = $entry.FullName }
            })
        # Journaled before each move: a swap cut off from here on is undone by the next deploy (Resolve-PendingDeploy).
        Invoke-DeploySwap -InstallDir $InstallDir -DeployId $DeployId -Entries $entries -Done $replaced `
            -Move { param($From, $To) Move-WithRetry $From $To "backup $(Split-Path -Leaf $From)" } `
            -Install { param($Entry) Move-WithRetry $Entry.Source $Entry.Installed "install $(Split-Path -Leaf $Entry.Installed)" }
        Save-LocalStepTiming 'swapArtifactsMs' $swapSw
        if ($NoLaunch) {
            Save-PendingDeploy -Entries $replaced -ExpectCore ([string]$fastPlan.groups.core.files.'mixdogd.exe')
            return
        }
        if (-not $NoLaunch) {
            $relaunchSw = [Diagnostics.Stopwatch]::StartNew()
            Write-Step 'starting the fast-deployed app'
            Start-DetachedMixdogApp
            $fresh = Wait-ForFreshDaemon -Previous $daemonBefore -RelaunchExe $installedExe -DetachedRelaunch
            if (-not $fresh) { throw 'Fast-deployed Mixdog did not publish a fresh daemon.' }
            # A first start reads the whole converted profile before the window is composed.
            if (-not (Wait-ForVisibleAppWindow -TimeoutSeconds 180)) {
                throw 'Fast-deployed Mixdog did not open a visible application window.'
            }
            Assert-DeployReady -OtherThanPid $(if ($daemonBefore) { [int]$daemonBefore.pid } else { 0 }) `
                -ExpectCore ([string]$fastPlan.groups.core.files.'mixdogd.exe') | Out-Null
            $script:daemonAfter = Get-DaemonRecord
            Save-LocalStepTiming 'relaunchAndReadyMs' $relaunchSw
        }
        # The previous generation goes only once this one is recorded as the deployed one.
        $commitSw = [Diagnostics.Stopwatch]::StartNew()
        $retiring = $true
        Complete-DeploySwap -InstallDir $InstallDir -DeployId $DeployId -Entries $replaced -PlanPath $FastPlanPath `
            -Commit { param($Plan) Save-FastDirectState $Plan }
        Save-LocalStepTiming 'commitStateMs' $commitSw
    }
    catch {
        $failure = $_
        if (-not (Test-SwapUndoable $retiring)) {
            throw "$($failure.Exception.Message) [the new generation is installed and proven; the next deploy finishes retiring the previous one]"
        }
        $rollback = 'nothing was replaced'
        if ($replaced.Count) {
            Write-Step 'fast deploy failed; restoring the previous installation'
            Stop-MixdogApp
            Stop-Daemon
            Stop-InstalledMixdogProcess
            Undo-DeploySwap -Entries $replaced -Move { param($From, $To) Move-WithRetry $From $To "restore $(Split-Path -Leaf $To)" }
            Clear-DeployJournal $InstallDir
            $rollback = 'restored, not started (-NoLaunch)'
        }
        Remove-Item -LiteralPath $backupDir -Recurse -Force -ErrorAction SilentlyContinue
        if (-not $NoLaunch -and (Test-Path -LiteralPath $installedExe -PathType Leaf)) {
            Start-DetachedMixdogApp
            if ($replaced.Count) {
                try {
                    # The restored generation is judged as the new one was: its app opens, its core serves.
                    if (-not (Wait-ForVisibleAppWindow -TimeoutSeconds 180)) { throw 'the restored app opened no window' }
                    Assert-DeployReady -ExpectCore ([string]$fastPlan.installed.coreExe) -Version (Get-InstalledSemVer) | Out-Null
                    $rollback = 'restored and verified'
                }
                catch { $rollback = "restored, NOT verified: $($_.Exception.Message)" }
            }
        }
        throw "$($failure.Exception.Message) [rollback: $rollback]"
    }
}

function Install-IncrementalBuild {
    param(
        [object]$Plan,
        [bool]$RelayEnvChanged = $false,
        [switch]$AlreadyStopped,
        # Renderer-only: the core and what it runs were left running; the new app attaches to it.
        [switch]$KeepCore
    )
    $shellChanged = @($Plan.targets).Count -gt 0
    $runtimeChanged = [bool]$Plan.runtime
    $coreChanged = [bool]$Plan.core
    # The core reads the package root and MIXDOG_RELAY_URL at start and holds mixdogd.exe open.
    $coreRestartRequired = $runtimeChanged -or $coreChanged -or $RelayEnvChanged
    $appRestartRequired = $shellChanged -or $coreRestartRequired
    $installedResources = Join-Path $InstallDir 'resources'
    # Beside the install, on its volume: a move aside is then one rename, never a copy a cut could leave half made.
    $backupDir = Join-Path (Split-Path -Parent $InstallDir) (".$(Split-Path -Leaf $InstallDir).fast-incremental-backup-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $backupDir -Force | Out-Null
    $backedUp = [Collections.Generic.List[object]]::new()
    # What the swap replaces, each with where it is backed up and what takes its place (a copy, or a move of a prepared
    # tree on the same volume), all checked before the first one is touched.
    $swapEntries = [Collections.Generic.List[object]]::new()
    function Add-SwapEntry {
        param([string]$Installed, [string]$Name, [string]$Source, [bool]$MoveIn = $false)
        $swapEntries.Add([pscustomobject]@{ Installed = $Installed; Backup = Join-Path $backupDir $Name; Source = $Source; MoveIn = $MoveIn })
    }
    $retiring = $false

    try {
        if (-not $AlreadyStopped) {
            if ($appRestartRequired) {
                Write-Step 'stopping the installed app'
                Stop-MixdogApp
            }
            if ($coreRestartRequired) {
                Write-Step 'stopping the core'
                Stop-Daemon
            }
            if ($appRestartRequired) {
                Write-Step 'waiting for every installed Mixdog process to release files'
                Stop-InstalledMixdogProcess
            }
        }
        $swapSw = [Diagnostics.Stopwatch]::StartNew()
        if ($shellChanged) {
            Add-SwapEntry (Join-Path $InstallDir 'Mixdog.exe') 'Mixdog.exe' (Join-Path $FastArtifactDir 'Mixdog.exe')
            Add-SwapEntry (Join-Path $installedResources 'app.asar') 'app.asar' (Join-Path $FastArtifactDir 'resources\app.asar')
            Add-SwapEntry (Join-Path $installedResources 'app.asar.unpacked') 'app.asar.unpacked' (Join-Path $FastArtifactDir 'resources\app.asar.unpacked')
        }
        if ($runtimeChanged) {
            # The package root js-runtime.json names: real files beside the core's other modules.
            $runtimeCode = Join-Path $desktopDir '.runtime\fast-runtime-code\node_modules\mixdog'
            $installedPackage = Join-Path $installedResources 'runtime.asar.unpacked\node_modules\mixdog'
            if (-not (Test-Path -LiteralPath (Join-Path $runtimeCode 'src\skill-script-entry.mjs') -PathType Leaf)) {
                throw "Prepared runtime package is missing: $runtimeCode"
            }
            if (-not (Test-Path -LiteralPath $installedPackage -PathType Container)) {
                throw "Installed runtime package is missing: $installedPackage"
            }
            $sameVolume = [string]::Equals([IO.Path]::GetPathRoot([IO.Path]::GetFullPath($runtimeCode)),
                [IO.Path]::GetPathRoot([IO.Path]::GetFullPath($installedPackage)), [StringComparison]::OrdinalIgnoreCase)
            Add-SwapEntry $installedPackage 'runtime-package-mixdog' $runtimeCode -MoveIn $sameVolume
        }
        if ($coreChanged) {
            $builtCore = Get-BuiltCorePath
            if (-not (Test-Path -LiteralPath $builtCore -PathType Leaf)) { throw "Built core is missing: $builtCore" }
            $installedCore = Join-Path $installedResources 'core\mixdogd.exe'
            # The ssh askpass helper is built with the core and sits beside it.
            $builtAskpass = Join-Path (Split-Path -Parent $builtCore) 'mixdog-askpass.exe'
            if (-not (Test-Path -LiteralPath $builtAskpass -PathType Leaf)) { throw "Built askpass helper is missing: $builtAskpass" }
            $installedAskpass = Join-Path $installedResources 'core\mixdog-askpass.exe'
            # The Office engine reads its templates from assets\templates beside mixdogd: the crate's assets, as stage-core stages them.
            $builtTemplates = Join-Path $repoRoot 'native\core\crates\mixdog-office-design\assets\templates'
            foreach ($template in @('mixdog-executive.pptx', 'mixdog-executive.pptx.mixdog.json', 'mixdog-executive.mixdog-edit.pptx')) {
                if (-not (Test-Path -LiteralPath (Join-Path $builtTemplates $template) -PathType Leaf)) { throw "Office template is missing: $builtTemplates\$template" }
            }
            $installedTemplates = Join-Path $installedResources 'core\assets\templates'
            New-Item -ItemType Directory -Force -Path (Split-Path -Parent $installedTemplates) | Out-Null
            Add-SwapEntry $installedCore 'mixdogd.exe' $builtCore
            Add-SwapEntry $installedAskpass 'mixdog-askpass.exe' $builtAskpass
            Add-SwapEntry $installedTemplates 'office-templates' $builtTemplates
        }
        # Journaled before each move: a swap cut off from here on is undone by the next deploy (Resolve-PendingDeploy).
        Invoke-DeploySwap -InstallDir $InstallDir -DeployId $DeployId -Entries $swapEntries -Done $backedUp -Install {
            param($Entry)
            if ($Entry.MoveIn) { Move-Item -LiteralPath $Entry.Source -Destination $Entry.Installed }
            else { Copy-Item -LiteralPath $Entry.Source -Destination $Entry.Installed -Recurse -Force }
        }
        Save-LocalStepTiming 'swapArtifactsMs' $swapSw

        if (-not $NoLaunch) {
            $relaunchSw = [Diagnostics.Stopwatch]::StartNew()
            # The app that released the core (-KeepCore) ended before the swap.
            $releasedAt = [DateTime]::UtcNow
            if ($appRestartRequired -or $appBefore.Count -eq 0) {
                Write-Step 'starting the incrementally deployed app'
                Start-DetachedMixdogApp
            }
            # The core the deployed build runs: the stored artifact when it was swapped, the installed one otherwise.
            $expectCore = if ($coreChanged) { [string]$Plan.groups.core.files.'mixdogd.exe' } else { [string]$Plan.installed.coreExe }
            if ($coreRestartRequired) {
                $fresh = Wait-ForFreshDaemon -Previous $daemonBefore -RelaunchExe $installedExe -DetachedRelaunch
                if (-not $fresh) { throw 'Incrementally deployed Mixdog did not publish a fresh core.' }
                Assert-DeployReady -OtherThanPid $(if ($daemonBefore) { [int]$daemonBefore.pid } else { 0 }) -ExpectCore $expectCore | Out-Null
                $script:daemonAfter = Get-DaemonRecord
            }
            else {
                if (-not (Wait-ForVisibleAppWindow -TimeoutSeconds 30)) {
                    throw 'Incrementally deployed Mixdog did not open a visible application window.'
                }
                $ready = Assert-DeployReady -ExpectCore $expectCore
                if ($KeepCore -and $daemonBefore) {
                    $script:coreHandover = Get-CoreHandover -Released ([int]$daemonBefore.pid) -Serving ([int]$ready.facts.pid) -ReleasedAt $releasedAt
                    Write-Host "    $script:coreHandover"
                }
                $script:daemonAfter = Get-DaemonRecord
            }
            Save-LocalStepTiming 'relaunchAndReadyMs' $relaunchSw
        }
        else {
            Save-PendingDeploy -Entries $backedUp -ExpectCore $(if ($coreChanged) { [string]$Plan.groups.core.files.'mixdogd.exe' } else { [string]$Plan.installed.coreExe })
            return
        }
        $commitSw = [Diagnostics.Stopwatch]::StartNew()
        $retiring = $true
        Complete-DeploySwap -InstallDir $InstallDir -DeployId $DeployId -Entries $backedUp -PlanPath $FastPlanPath `
            -Commit { param($Plan) Save-FastDirectState $Plan }
        Save-LocalStepTiming 'commitStateMs' $commitSw
    }
    catch {
        $failure = $_
        if (-not (Test-SwapUndoable $retiring)) {
            throw "$($failure.Exception.Message) [the new generation is installed and proven; the next deploy finishes retiring the previous one]"
        }
        Write-Step 'incremental deploy failed; restoring the previous installation'
        if ($appRestartRequired) {
            Stop-MixdogApp -ReleaseCore:$KeepCore
            Stop-InstalledMixdogProcess -AppOnly:$KeepCore
        }
        if ($coreRestartRequired) { Stop-Daemon }
        Undo-DeploySwap -Entries $backedUp
        Clear-DeployJournal $InstallDir
        $rollback = 'restored, not started (-NoLaunch)'
        if (-not $NoLaunch -and (Test-Path -LiteralPath $installedExe -PathType Leaf)) {
            Start-DetachedMixdogApp
            # The previous generation is judged as the new one was: its app opens (a kept core serves without one),
            # its core serves, of its version, its own.
            try {
                if (-not (Wait-ForVisibleAppWindow -TimeoutSeconds 30)) { throw 'the restored app opened no window' }
                Assert-DeployReady -ExpectCore ([string]$Plan.installed.coreExe) -Version (Get-InstalledSemVer) | Out-Null
                $rollback = 'restored and verified'
            }
            catch { $rollback = "restored, NOT verified: $($_.Exception.Message)" }
        }
        Remove-Item -LiteralPath $backupDir -Recurse -Force -ErrorAction SilentlyContinue
        throw "$($failure.Exception.Message) [rollback: $rollback]"
    }
}

$appBefore = @(Get-AppProcess)
$daemonBefore = Get-DaemonRecord
$daemonProcessesBefore = @(Get-DaemonProcess)
$installedBefore = Get-InstalledVersion
$sourceDesktopVersion = [string](Get-Content -Raw -LiteralPath (Join-Path $desktopDir 'package.json') | ConvertFrom-Json).version
$targetVersion = if ($ViaUpdater) {
    if ([string]::IsNullOrWhiteSpace($Version)) { Get-NextDevVersion } else { $Version }
}
elseif ($FastDirect) {
    # The shell carries the source's version, the one the core is built with: the core refuses a client of another
    # version (versionRefused), so a shell stamped with the installed version cannot talk to a core built after a bump.
    if ([string]::IsNullOrWhiteSpace($Version)) { $sourceDesktopVersion } else { $Version }
}
else { $Version }

if ($UseProductionRelay -and -not [string]::IsNullOrWhiteSpace($SetRelayEnv)) {
    throw '-UseProductionRelay and -SetRelayEnv are mutually exclusive.'
}
if (-not [string]::IsNullOrWhiteSpace($SetRelayEnv)) {
    Assert-ValidDevRelayEnv $SetRelayEnv
}
$targetRelayDisplay = Format-RelayDisplay (Get-TargetRelayEnv)

if ($ViaUpdater -and $FastDirect) {
    throw 'ViaUpdater and FastDirect are mutually exclusive.'
}
if ($FastDirect -and $AbortRunning) {
    # The FastDirect worker that stops the core runs hidden and non-interactive: it could never read the typed ABORT.
    throw '-AbortRunning asks for a typed ABORT, which the hidden FastDirect worker cannot read; use it without -FastDirect.'
}

Write-Host ''
Write-Host "mode            : $(if ($ViaUpdater) { 'via updater (local feed)' } elseif ($FastDirect) { 'fast direct' } else { 'reinstall' })"
Write-Host "repo root       : $repoRoot"
Write-Host "install dir     : $InstallDir"
Write-Host "installer       : $installer$(if (Test-Path -LiteralPath $installer) { '' } else { '  (missing - will be built)' })"
Write-Host "runtime root    : $runtimeRoot"
Write-Host "installed now   : $(if ($installedBefore) { $installedBefore } else { '(not installed)' })"
if ($targetVersion) { Write-Host "target version  : $targetVersion" }
Write-Host "installed relay : $targetRelayDisplay"
Write-Host "app pid(s)      : $(if ($appBefore.Count) { ($appBefore.ProcessId -join ', ') } else { '(none)' })"
Write-Host "daemon pid(s)   : $(if ($daemonProcessesBefore.Count) { ($daemonProcessesBefore.ProcessId -join ', ') } else { '(none)' })"
Write-Host "daemon record   : $(if ($daemonBefore) { "pid=$($daemonBefore.pid) port=$($daemonBefore.port)" } else { '(none)' })"
Write-Host ''

if ($DryRun) {
    Write-Host 'dry run - nothing was stopped, built, or installed.' -ForegroundColor Yellow
    exit 0
}

if (-not (Test-Path -LiteralPath $InstallDir)) {
    throw "No installed build at $InstallDir. Install one first (npm run build:win, then run the installer)."
}
if ($ViaUpdater) { Assert-InstalledUpdaterNamesBuild }

# Release CI commits to the default branch (version bump, synchronized runtime
# and native manifests). A tree without those commits installs stale manifests
# under the installed version number, so a behind branch is never deployed.
# The detached worker runs after the front process already checked. A
# FastDirect snapshot is a detached copy; its source checkout holds the branch.
if (-not $FastDirectWorker -and -not $SkipUpstreamCheck) {
    $upstreamSw = [Diagnostics.Stopwatch]::StartNew()
    $upstreamCheckRoot = if ($env:MIXDOG_FASTDIRECT_SOURCE_ROOT) { $env:MIXDOG_FASTDIRECT_SOURCE_ROOT } else { $repoRoot }
    # Work branches are never pushed, so one has no upstream and no release commits to be behind.
    # --quiet: no stderr text, which a native command under ErrorActionPreference=Stop would raise as an error.
    & git -C $upstreamCheckRoot rev-parse --verify --quiet '@{upstream}' | Out-Null
    $hasUpstream = $LASTEXITCODE -eq 0
    if (-not $hasUpstream) {
        Write-Host 'the current branch has no upstream; skipping the check for newer release commits'
    }
    else {
        Write-Step 'checking the working tree includes the latest upstream commits'
        & git -C $upstreamCheckRoot fetch --quiet
        if ($LASTEXITCODE -ne 0) { throw 'git fetch failed; cannot confirm the working tree includes the latest release commits.' }
        $behind = & git -C $upstreamCheckRoot rev-list --count 'HEAD..@{upstream}'
    }
    if ($hasUpstream -and [int]$behind -gt 0) {
        throw "The working tree is $behind commit(s) behind its upstream. Pull them first: release commits carry the version and runtime manifest updates."
    }
    Save-LocalStepTiming 'upstreamCheckMs' $upstreamSw
}

if ($FastDirect -and $SkipBuild) {
    $fastPlan = Get-Content -LiteralPath $FastPlanPath -Raw | ConvertFrom-Json
    $assertSw = [Diagnostics.Stopwatch]::StartNew()
    Assert-FastDirectPlanCurrent
    Save-LocalStepTiming 'swapAssertCurrentMs' $assertSw
}
if ($FastDirect -and -not $FastDirectWorker -and -not $SkipBuild) {
    Write-FastDirectReceipt -Status 'building'
}
if (-not $SkipBuild) {
    if ($FastDirect) {
        Resolve-PendingDeploy
        Write-Step 'fingerprinting FastDirect inputs'
        $planSw = [Diagnostics.Stopwatch]::StartNew()
        $forceFull = [bool]$targetVersion -and ((Get-InstalledSemVer) -ne $targetVersion)
        if (-not $CoreBinary) {
            $coreCommit = [string](Invoke-ArtifactHelper @('--action=committed-head', "--repo=$repoRoot", "--store=$((Get-DeployLocations).store)")).commit
            $stored = Find-CoreArtifact -Commit $coreCommit
            if ($stored) { $script:coreArtifactDir = [string]$stored.dir }
        }
        $fastPlan = Get-FastDirectPlan -ForceFull:$forceFull
        Save-LocalStepTiming 'planMs' $planSw
        if (Test-FastDirectNoOp $fastPlan) { Complete-FastDirectNoOp }
        if ($fastPlan.full) {
            Stop-FastRendererWatch
            Write-Step 'native/package inputs changed; building complete win-unpacked fallback'
            Invoke-Build $targetVersion -DirectoryOnly -Plan $fastPlan
            $assertSw = [Diagnostics.Stopwatch]::StartNew()
            Assert-FastDirectPlanCurrent
            Save-LocalStepTiming 'buildAssertCurrentMs' $assertSw
        }
        else {
            if (-not $ReuseBuild -and [bool]$fastPlan.changed.renderer -and
                -not [bool]$fastPlan.prebuilt.renderer) {
                $watchSw = [Diagnostics.Stopwatch]::StartNew()
                $fastPlan = Complete-FastRendererWatchBuild $fastPlan
                Save-LocalStepTiming 'rendererWatchMs' $watchSw
            }
            Invoke-FastDirectIncrementalBuild $fastPlan
        }
    }
    else {
        Write-Step 'building the installer from the dev root'
        Invoke-Build $targetVersion
    }
    if ($FastDirect -and -not $FastDirectWorker) {
        Write-FastDirectReceipt -Status 'build-completed'
    }
}
if ($FastDirect -and $fastPlan.full) {
    if (-not (Test-Path -LiteralPath $unpackedDir)) { throw "Unpacked artifact missing: $unpackedDir" }
}
elseif (-not (Test-Path -LiteralPath $installer)) {
    if (-not $FastDirect) { throw "Installer artifact missing: $installer" }
}
if ($FastDirect -and (Test-FastDirectNoOp $fastPlan)) { Complete-FastDirectNoOp }

if ($FastDirect -and $BuildOnly) {
    Stop-UnattachedEarlyCore
    Write-Step 'FastDirect build stage complete; rerun with -SkipBuild to swap'
    exit 0
}

# Resolved before anything is stopped: a deploy that cannot send its stop fails with the app and the core untouched.
$controlCore = Get-DeployedCore
if (($FastDirect -or -not $KeepDaemon) -and -not (Test-Path -LiteralPath $controlCore -PathType Leaf)) {
    throw "The core this deploy installs, which sends its stop, is missing: $controlCore. Build without -SkipBuild, or name one with -CoreBinary. Nothing was stopped."
}
# The stored core is installed only as the bytes its build recorded.
if ($FastDirect -and -not $CoreBinary -and [bool]$fastPlan.core -and $fastPlan.groups.core.artifactDir) {
    Invoke-ArtifactHelper @('--action=verify', "--artifact-dir=$($fastPlan.groups.core.artifactDir)") | Out-Null
}

if ($FastDirect -and $PreSwapCheckOnly) {
    Write-Step 'pre-swap upstream and FastDirect plan checks passed'
    exit 0
}

if ($FastDirect -and -not $FastDirectWorker) {
    if ([string]::IsNullOrWhiteSpace($ReceiptPath)) {
        $ReceiptPath = Join-Path $env:USERPROFILE '.mixdog\data\dev-fast-deploy.json'
    }
    if ($StopBeforeSwap) {
        $kind = Get-FastDirectDeployKind -RelayEnvChanged (Test-RelayEnvChanged)
        Write-Step "stopping before the swap (-StopBeforeSwap); the detached worker would run a $kind deploy:"
        $drain = if ($kind -eq 'renderer-only') { 'leave the core and everything it runs going; the new app attaches to it' } elseif (Test-Path -LiteralPath $coreExe -PathType Leaf) { "ask the running core to stop when idle for $((Get-ReplacementArguments)[-1]) ($controlCore ctl stop --when-idle)" } else { 'nothing to ask: the install has no core binary' }
        Write-Host "  1. close the app$(if (Test-AppReleasesCore) { ', leaving its core running' }): $(if ($appBefore.Count) { 'pid ' + ($appBefore.ProcessId -join ', ') } else { '(not running)' })"
        Write-Host "  2. $drain"
        Write-Host "  3. force-stop what still holds files under the install dir (after 10 s)$(if ($kind -eq 'renderer-only') { ', of the app''s own processes only' })"
        Write-Host "  4. $(if ($fastPlan.full) { "replace every entry of $InstallDir with $unpackedDir (the old ones are kept aside until the new build is ready)" } else { "swap the changed artifacts (shell: $(@($fastPlan.targets).Count -gt 0), core: $([bool]$fastPlan.core), runtime package: $([bool]$fastPlan.runtime), MIXDOG_RELAY_URL changed: $(Test-RelayEnvChanged))" })"
        Write-Host '  5. start the app and wait until the core serves the target version and a protocol session opens (deploy-readiness.mjs); on failure restore step 4 and check the restored build the same way'
        Write-Host "plan current: yes (inputs match the plan); installed now: $installedBefore; target: $targetVersion; installed app relay: $targetRelayDisplay; core: $(Get-BuiltCorePath)"
        exit 0
    }
    if ((Get-FastDirectDeployKind -RelayEnvChanged (Test-RelayEnvChanged)) -eq 'renderer-only') { Assert-NoInterruptedHosts }
    $workerPid = Start-FastDirectWorker
    Write-Step "fast deploy handed to detached worker pid=$workerPid"
    Write-Host "receipt             : $ReceiptPath"
    Write-Host "installed app relay : $targetRelayDisplay"
    exit 0
}

if ($ViaUpdater) {
    Sync-RelayEnvironment
    Write-Step "serving $distDir on http://127.0.0.1:$FeedPort"
    $node = (Get-Command node.exe -ErrorAction Stop).Source
    $feed = Start-Process -FilePath $node -ArgumentList @(
        (Join-Path $PSScriptRoot 'dev-update-feed.mjs'), "--dir=$distDir", "--port=$FeedPort"
    ) -PassThru -WindowStyle Hidden
    try {
        Write-Step 'restarting the installed app against the dev feed'
        Stop-MixdogApp
        if (-not $KeepDaemon) { Stop-Daemon }
        $env:MIXDOG_UPDATER_DEV_FEED = "http://127.0.0.1:$FeedPort"
        $env:MIXDOG_UPDATER_DEV_AUTO_INSTALL = '1'
        Start-InstalledMixdogApp
        Write-Step "waiting for the app's own updater to install $targetVersion"
        $deadline = [DateTime]::UtcNow.AddMinutes(6)
        while ((Get-InstalledVersion) -ne $targetVersion -and [DateTime]::UtcNow -lt $deadline) {
            Start-Sleep -Seconds 2
        }
        if ((Get-InstalledVersion) -ne $targetVersion) {
            throw "The updater did not install $targetVersion (installed: $(Get-InstalledVersion))."
        }
    }
    finally {
        if ($feed -and -not $feed.HasExited) { Stop-Process -Id $feed.Id -Force -ErrorAction SilentlyContinue }
        Remove-Item Env:MIXDOG_UPDATER_DEV_FEED -ErrorAction SilentlyContinue
        Remove-Item Env:MIXDOG_UPDATER_DEV_AUTO_INSTALL -ErrorAction SilentlyContinue
    }
}
elseif ($FastDirect) {
    $workerTotalSw = [Diagnostics.Stopwatch]::StartNew()
    try {
        Write-FastDirectReceipt -Status 'worker-started'
        $relayEnvChanged = Test-RelayEnvChanged
        Sync-RelayEnvironment
        # Let the launching process return before this independent worker
        # terminates the app and daemon that owned it.
        $settleSw = [Diagnostics.Stopwatch]::StartNew()
        if ($LauncherPid -gt 0) {
            $launcherProcess = Get-Process -Id $LauncherPid -ErrorAction SilentlyContinue
            if ($launcherProcess) {
                try { [void]$launcherProcess.WaitForExit(2000) } catch {}
            }
        }
        else {
            Start-Sleep -Seconds 2
        }
        Save-LocalStepTiming 'workerSettleMs' $settleSw
        $deployKind = Get-FastDirectDeployKind -RelayEnvChanged $relayEnvChanged
        # An app that can hand its core over quits leaving it running: a renderer-only deploy keeps it, and a core
        # replacement drains it below (its running turns, shells and agents end by themselves) instead of the app's own
        # quit aborting them. An app that cannot (older than the release request) quits as before.
        $releaseCore = Test-AppReleasesCore
        if ($deployKind -eq 'renderer-only') {
            # The app hosts browser pages, computer-use bridges, Visualize tabs and phone screens: they end with it.
            Assert-NoInterruptedHosts
        }
        else {
            Write-Step "waiting with the app open until the core is idle ($deployKind deploy)"
            $idleSw = [Diagnostics.Stopwatch]::StartNew()
            Wait-CoreIdleHeld
            Save-LocalStepTiming 'idleWaitMs' $idleSw
        }
        Write-Step "stopping the installed app ($deployKind deploy)"
        $stopAppSw = [Diagnostics.Stopwatch]::StartNew()
        Stop-MixdogApp -ReleaseCore:$releaseCore
        Save-LocalStepTiming 'stopAppMs' $stopAppSw
        if ($deployKind -eq 'renderer-only') {
            Write-Step 'waiting for the app''s own processes to release files; the core and what it runs stay'
            Stop-InstalledMixdogProcess -AppOnly
            Write-Step 'replacing the app shell'
            Install-IncrementalBuild -Plan $fastPlan -AlreadyStopped -KeepCore
        }
        else {
            Write-Step 'stopping the session daemon once its running work has ended'
            $stopCoreSw = [Diagnostics.Stopwatch]::StartNew()
            Stop-Daemon
            Write-Step 'waiting for every installed Mixdog process to release files'
            Stop-InstalledMixdogProcess
            Save-LocalStepTiming 'stopCoreMs' $stopCoreSw
            if ($fastPlan.full) {
                Write-Step 'atomically replacing the installed directory'
                Install-UnpackedBuild
            }
            else {
                Write-Step 'atomically replacing changed installed artifacts'
                Install-IncrementalBuild -Plan $fastPlan -RelayEnvChanged $relayEnvChanged -AlreadyStopped
            }
        }
        Save-LocalStepTiming 'workerTotalMs' $workerTotalSw
        # Completed means proven serving; -NoLaunch installed a generation nothing has proven yet (the journal keeps the
        # previous one until a launch does, see Resolve-PendingDeploy).
        if ($NoLaunch) { Write-FastDirectReceipt -Status 'staged' -Detail "$deployKind; not launched (-NoLaunch), the previous generation is kept until a launch proves this one" }
        else { Write-FastDirectReceipt -Status 'completed' -Detail "$deployKind$(if ($script:coreHandover) { "; $script:coreHandover" })" }
    }
    catch {
        Save-LocalStepTiming 'workerTotalMs' $workerTotalSw
        Write-FastDirectReceipt -Status 'failed' -Detail $_.Exception.Message
        throw
    }
    finally {
        Remove-HandedOffSnapshot
        Exit-DeployClaim -Path $snapshotClaim -DeployId $DeployId
        Exit-DeployClaim -Path $installClaim -DeployId $DeployId
    }
}
else {
    Sync-RelayEnvironment
    Write-Step 'stopping the installed app'
    Stop-MixdogApp
    if (-not $KeepDaemon) {
        Write-Step 'stopping the session daemon (a same-version rebuild never drains it on its own)'
        Stop-Daemon
    }
    Write-Step 'reinstalling'
    $install = Start-Process -FilePath $installer -ArgumentList @('/S', '/currentuser', "/D=$InstallDir") -Wait -PassThru
    if ($install.ExitCode -ne 0) { throw "Installer exited with $($install.ExitCode)" }
    # A one-click NSIS install relaunches the app itself; only start it when it
    # did not, so a single-instance lock never turns into a second window.
    if (-not (Wait-ForApp -TimeoutSeconds 20) -and -not $NoLaunch) {
        Write-Step 'starting the installed app'
        Start-InstalledMixdogApp
    }
}

if ($NoLaunch) {
    Write-Step 'stopping the app again (-NoLaunch)'
    Stop-MixdogApp
    if (-not $KeepDaemon) { Stop-Daemon }
}
elseif (-not $FastDirect) {
    Write-Step 'waiting for a fresh session daemon'
    $daemonAfter = Wait-ForFreshDaemon -Previous $daemonBefore -RelaunchExe $installedExe
    if (-not (Wait-ForVisibleAppWindow -TimeoutSeconds 15)) {
        # A live background process is not a successful relaunch. Starting the exe
        # again either creates the missing app or activates the primary instance
        # through Electron's second-instance handler.
        Write-Step 'activating the installed app window'
        Start-InstalledMixdogApp
        if (-not (Wait-ForVisibleAppWindow -TimeoutSeconds 30)) {
            throw 'Mixdog restarted without a visible application window.'
        }
    }
}

$appAfter = @(Get-AppProcess)
Write-Host ''
Write-Host 'result' -ForegroundColor Green
Write-Host "  installed version : $installedBefore -> $(Get-InstalledVersion)"
Write-Host "  installed relay   : $(Format-RelayDisplay (Get-UserRelayEnv))"
Write-Host "  app pid(s)        : $(if ($appAfter.Count) { ($appAfter.ProcessId -join ', ') } else { '(none)' })"
Write-Host "  session daemon    : $(if ($daemonBefore) { "pid=$($daemonBefore.pid)" } else { '(none)' }) -> $(if ($daemonAfter) { "pid=$($daemonAfter.pid) port=$($daemonAfter.port)" } elseif ($NoLaunch) { '(stopped)' } else { '(did not appear)' })"
if (-not $NoLaunch -and -not $daemonAfter -and -not $KeepDaemon) {
    throw 'The session daemon did not come back up — check the daemon log.'
}
