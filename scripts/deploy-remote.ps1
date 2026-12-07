<#
  One-command development relay deploy (user: CI/CD 단축).

    npm run deploy:vps   # changed renderer/relay -> dev VPS swap
    npm run deploy:fast  # builds all local + dev-VPS targets first, then swaps dev VPS and hands off local install

  Targets ONLY the isolated development relay instance (dev.192-255-139-161.sslip.io:8443,
  /opt/mixdog-relay-dev, mixdog-relay-dev.service); refuses any target matching production
  (which is published exclusively by .github/workflows/release.yml).

  Renderer and relay fingerprints are independent:
    - unchanged inputs skip build, stage, and upload
    - relay-only changes reuse the installed dev VPS renderer
    - the relay is the Linux mixdog-relay binary of a CI run whose relay sources
      equal the local tree: a successful run of mixdogd-build.yml (dispatched by
      hand), of deploy.yml (its release calls mixdogd-build, so the artifact
      belongs to the Deploy run) or of linux-desktop-verify.yml, within the 2 days
      the artifact is kept; without such a run only the renderer is deployed and
      exact manual steps are printed
    - fresh local renderer output is reused
    - FastDirect completes every local build from the frozen snapshot BEFORE any
      VPS upload or swap starts, so a failed build never leaves phone and desktop
      on different builds
  The FastDirect swap stays LAST and returns immediately at detached worker
  hand-off (before the app and daemon restart); the detached worker owns receipt
  completion and frozen snapshot clean-up.
#>
[CmdletBinding()]
param(
    [string]$SshHost = 'root@192.255.139.161',
    [switch]$FastDirect,
    # Build the Linux relay from THIS working tree (committed or not) in the manylinux_2_28 container CI uses, instead of
    # taking a CI artifact. For a box no CI run can serve (sources not pushed). Needs Docker. See Build-LocalRelay.
    [switch]$LocalRelayBuild,
    # Everything up to the first ssh/scp: plan, builds, staging, the upload archive. Prints what would be sent and run;
    # touches no server and records no deploy state.
    [switch]$PlanOnly,
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\mixdog-desktop'),
    [string]$ReceiptPath = ''
)
$ErrorActionPreference = 'Stop'
trap {
    [Console]::Error.WriteLine(($_ | Out-String))
    exit 1
}
$repo = Split-Path -Parent $PSScriptRoot
$deployStartedAtUtc = [DateTime]::UtcNow
$deployClock = [Diagnostics.Stopwatch]::StartNew()
function Step([string]$Message) {
    Write-Host ("==> [{0,6:N1}s] {1}" -f $deployClock.Elapsed.TotalSeconds, $Message) `
        -ForegroundColor Cyan
}
$desktopDir = Join-Path $repo 'apps\desktop'
$relayDir = Join-Path $repo 'apps\relay'
$pwshExe = Join-Path $PSHOME 'pwsh.exe'
$deployStatePath = Join-Path $relayDir '.cache\deploy-dev-state.json'
$deployPlanPath = Join-Path $relayDir '.cache\deploy-dev-plan.json'
$deployReceiptHelper = Join-Path $desktopDir 'scripts\deploy-receipt.mjs'
$snapshotScript = Join-Path $desktopDir 'scripts\dev-fast-snapshot.ps1'
$resolvedReceiptPath = if ($ReceiptPath) { $ReceiptPath } else { Join-Path $env:USERPROFILE '.mixdog\data\dev-fast-deploy.json' }

function Resolve-CargoGate {
    if ($env:MIXDOG_CARGO_GATE) { return $env:MIXDOG_CARGO_GATE }
    # A build drive apart from the system drive comes first.
    foreach ($drive in ([IO.DriveInfo]::GetDrives() | Where-Object DriveType -eq 'Fixed' | ForEach-Object Name | Sort-Object -Descending)) {
        $candidate = Join-Path $drive 'mixdog-build\tools\cargo-gate.ps1'
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    return ''
}

function Invoke-ReceiptHelper {
    param(
        [string]$Action,
        [hashtable]$Payload
    )
    if ($PlanOnly -or -not (Test-Path -LiteralPath $deployReceiptHelper -PathType Leaf)) { return }
    $payloadFile = Join-Path $env:TEMP ("mxrcpt-" + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
    try {
        [IO.File]::WriteAllText($payloadFile, ($Payload | ConvertTo-Json -Depth 10 -Compress), [Text.UTF8Encoding]::new($false))
        & node $deployReceiptHelper "--action=$Action" "--receipt=$resolvedReceiptPath" "--payloadFile=$payloadFile" | Out-Null
    }
    catch {}
    finally {
        Remove-Item -LiteralPath $payloadFile -Force -ErrorAction SilentlyContinue
    }
}

# A reusable workflow may check out a ref different from the event head, and a
# Deploy run may build a version commit created later. Only the provenance
# recorded beside the exact binary establishes which source it built.
# The Linux relay binary the VPS runs: the mixdog-relay-x86_64-unknown-linux-gnu
# artifact of a successful CI run whose relay sources (what the binary is built
# from: relayInputs of apps/relay/scripts/deploy-plan.mjs without deploy/) equal
# the local tree. The artifact of a called workflow belongs to the caller's run,
# so a Deploy run is searched as well as the hand-dispatched mixdogd-build runs.
# Returns the folder holding it, or $null.
$relaySources = @('native/core/crates/mixdog-relay', 'native/core/crates/mixdog-js',
    'native/core/crates/mixdog-fsio', 'native/core/crates/mixdog-rt',
    'native/core/crates/mixdog-workspace-hack', 'native/core/vendor/regress',
    'native/core/vendor/icu_collator', 'native/core/Cargo.toml', 'native/core/Cargo.lock')
function Get-RelayBinaryDir([string]$cacheDir, [string]$gitRepo = $repo) {
    $sources = $relaySources
    if (-not (Get-Command gh -ErrorAction SilentlyContinue)) { return $null }
    Push-Location $gitRepo
    try {
        if (git ls-files --others --exclude-standard -- @sources) { return $null }
        git fetch --quiet origin main 2>$null
        $runs = @()
        foreach ($workflow in 'mixdogd-build.yml', 'deploy.yml', 'linux-desktop-verify.yml') {
            $runs += @(& gh run list --workflow $workflow --status success --limit 15 `
                    --json 'databaseId,headSha,createdAt,workflowName' 2>$null | ConvertFrom-Json)
        }
        foreach ($run in ($runs | Sort-Object { [datetime]$_.createdAt } -Descending)) {
            $target = Join-Path $cacheDir "relay-binary-$($run.databaseId)"
            $buildInfo = Join-Path $target 'relay-build.json'
            if (-not (Test-Path -LiteralPath (Join-Path $target 'mixdog-relay'))) {
                & gh run download $run.databaseId --name mixdog-relay-x86_64-unknown-linux-gnu --dir $target 2>$null
                if ($LASTEXITCODE -ne 0) { continue }
            }
            if (-not (Test-Path -LiteralPath $buildInfo)) { continue }
            $builtSha = & node (Join-Path $PSScriptRoot 'relay-artifact.mjs') verify $target x86_64-unknown-linux-gnu 2>$null
            if ($LASTEXITCODE -ne 0 -or -not $builtSha) { continue }
            git cat-file -e "$builtSha^{commit}" 2>$null
            if ($LASTEXITCODE -ne 0) { continue }
            git diff --quiet $builtSha -- @sources
            if ($LASTEXITCODE -ne 0) { continue }
            return $target
        }
    }
    finally {
        Pop-Location
    }
    return $null
}

function Get-RelayManualContext([string]$sourceRepo, [bool]$fastDirectMode, [bool]$rendererDeploying) {
    $dirtyFiles = @()
    $branch = ''
    $headSha = ''
    $headPushed = $false
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $dirtyRaw = @(& git -C $sourceRepo status --porcelain --untracked-files=all -- @relaySources 2>$null)
        $dirtyFiles = @(
            foreach ($line in $dirtyRaw) {
                if ([string]::IsNullOrWhiteSpace($line) -or $line.Length -lt 4) { continue }
                $pathPart = $line.Substring(3).Trim()
                if ($pathPart -match ' -> (.+)$') { $pathPart = $Matches[1].Trim() }
                $pathPart.Trim('"')
            }
        )
        $branch = [string](& git -C $sourceRepo rev-parse --abbrev-ref HEAD 2>$null | Select-Object -First 1)
        $branch = $branch.Trim()
        $headSha = [string](& git -C $sourceRepo rev-parse HEAD 2>$null | Select-Object -First 1)
        $headSha = $headSha.Trim()
        if ($headSha) {
            & git -C $sourceRepo rev-parse --verify --quiet '@{upstream}' 2>$null | Out-Null
            if ($LASTEXITCODE -eq 0) {
                & git -C $sourceRepo merge-base --is-ancestor $headSha '@{upstream}' 2>$null
                $headPushed = ($LASTEXITCODE -eq 0)
            }
            elseif ($branch -and $branch -ne 'HEAD') {
                & git -C $sourceRepo rev-parse --verify --quiet "origin/$branch" 2>$null | Out-Null
                if ($LASTEXITCODE -eq 0) {
                    & git -C $sourceRepo merge-base --is-ancestor $headSha "origin/$branch" 2>$null
                    $headPushed = ($LASTEXITCODE -eq 0)
                }
            }
            if (-not $headPushed) {
                $remoteBranches = @(& git -C $sourceRepo branch -r --contains $headSha 2>$null | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
                $headPushed = ($remoteBranches.Count -gt 0)
            }
        }
    }
    finally {
        $ErrorActionPreference = $previous
    }
    return [ordered]@{
        dirtyFiles        = @($dirtyFiles)
        branch            = $branch
        headSha           = $headSha
        headPushed        = $headPushed
        ghAvailable       = [bool](Get-Command gh -ErrorAction SilentlyContinue)
        deployCommand     = $(if ($fastDirectMode) { 'npm run deploy:fast' } else { 'npm run deploy:vps' })
        rendererDeploying = $rendererDeploying
        fastDirect        = $fastDirectMode
    }
}

# The Linux relay of this working tree, built by the command CI runs (mixdogd-build.yml, the x86_64 leg): the pinned
# manylinux_2_28 image and apps/desktop/scripts/linux-build-core-old-glibc.sh. Differences from CI, all outside the
# build command: the repo is mounted read-only, the binary lands in $outDir (MIXDOG_OUT_DIR), only the relay is
# compiled (MIXDOG_RELAY_ONLY), and the target directory, cargo registry/git and rustup live in named Docker volumes
# (never C:\mixdog-build\pool\mixdog-target or native\core\target), so a second build is incremental.
# relay-build.json beside the binary says build=local, dirty or not, and which relay-source fingerprint it was built
# from: relay-artifact.mjs verify (the CI check) refuses it. Returns $outDir.
function Build-LocalRelay([string]$outDir, [string]$fingerprint, [string]$sourceRepo = $repo) {
    $target = 'x86_64-unknown-linux-gnu'
    $tool = Join-Path $PSScriptRoot 'relay-artifact.mjs'
    if (Test-Path -LiteralPath (Join-Path $outDir 'relay-build.json')) {
        $built = & node $tool verify-local $outDir $target 2>$null
        if ($LASTEXITCODE -eq 0 -and $built -eq $fingerprint) {
            Step 'reusing the local relay build of these sources'
            return $outDir
        }
    }
    $workflow = Get-Content (Join-Path $repo '.github\workflows\mixdogd-build.yml') -Raw
    if ($workflow -notmatch 'target: x86_64-unknown-linux-gnu,[^}]*image: "([^"]+)"') {
        throw 'the x86_64 Linux leg of mixdogd-build.yml names no container image'
    }
    $image = $Matches[1]
    docker info *>$null
    if ($LASTEXITCODE -ne 0) { throw 'Docker is not running: start Docker Desktop for -LocalRelayBuild' }
    Step "building the Linux relay from the working tree in $image"
    if (Test-Path -LiteralPath $outDir) { Remove-Item -LiteralPath $outDir -Recurse -Force }
    New-Item -ItemType Directory -Path $outDir -Force | Out-Null
    & docker run --rm -e MIXDOG_BUILD_RELAY=1 -e MIXDOG_RELAY_ONLY=1 -e MIXDOG_OUT_DIR=/out `
        -v "${sourceRepo}:/w:ro" -v "${outDir}:/out" `
        -v mixdog-relay-build-target:/tmp/target `
        -v mixdog-relay-build-cargo-registry:/root/.cargo/registry `
        -v mixdog-relay-build-cargo-git:/root/.cargo/git `
        -v mixdog-relay-build-rustup:/root/.rustup `
        $image bash /w/apps/desktop/scripts/linux-build-core-old-glibc.sh | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "container relay build exited with $LASTEXITCODE" }
    if (-not (Test-Path -LiteralPath (Join-Path $outDir 'mixdog-relay'))) { throw 'the container build left no mixdog-relay' }
    Push-Location $sourceRepo
    try {
        $commit = (git rev-parse HEAD).Trim()
        $dirty = if (git status --porcelain --untracked-files=all -- @relaySources) { 'dirty' } else { 'clean' }
    }
    finally { Pop-Location }
    & node $tool record-local $outDir $target $commit $fingerprint $dirty
    if ($LASTEXITCODE -ne 0) { throw "recording the local relay build exited with $LASTEXITCODE" }
    Write-Host "local relay build: commit $commit, $dirty relay sources, fingerprint $fingerprint"
    return $outDir
}

if ($PlanOnly -and $FastDirect) { throw '-PlanOnly stops before the installed-app swap that -FastDirect ends with' }

$rootDeployPlanner = Join-Path $relayDir 'scripts\deploy-plan.mjs'
$devTargetOutput = & node $rootDeployPlanner --action=dev-target
if ($LASTEXITCODE -ne 0) { throw "dev relay target guard refused deployment (exit $LASTEXITCODE)" }
$devTarget = $devTargetOutput | Out-String | ConvertFrom-Json
if ([string]::Equals([string]$devTarget.domain, '192-255-139-161.sslip.io', [StringComparison]::OrdinalIgnoreCase) -or
    ($env:RELAY_DOMAIN -and [string]::Equals([string]$devTarget.domain, $env:RELAY_DOMAIN.Trim(), [StringComparison]::OrdinalIgnoreCase)) -or
    [int]$devTarget.port -eq 443 -or
    [string]$devTarget.installDir -eq '/opt/mixdog-relay' -or
    [string]$devTarget.dataDir -eq '/var/lib/mixdog-relay' -or
    [string]$devTarget.serviceName -eq 'mixdog-relay') {
    throw "Refusing to target production relay ($($devTarget.domain):$($devTarget.port) / $($devTarget.installDir)); production is published only by release CI."
}
Step "dev relay target: $($devTarget.origin) (service $($devTarget.serviceName), dir $($devTarget.installDir))"

$cargoGate = Resolve-CargoGate
$snapshotRoot = ''
$snapshotInfoPath = ''
$snapshotTimings = $null
$snapshotHandedOff = $false
$earlyCoreBuild = $null
$vpsTimingsPath = Join-Path $env:TEMP ("mxvps-" + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
$vpsSteps = [ordered]@{}
$vpsSummary = [ordered]@{
    deployed        = $false
    relayOrigin     = [string]$devTarget.origin
    relayService    = [string]$devTarget.serviceName
    rendererChanged = $false
    relayChanged    = $false
    relayDeployed   = $true
    localRelayBuild = [bool]$LocalRelayBuild
    steps           = $vpsSteps
}
$vpsTotalSw = [Diagnostics.Stopwatch]::new()
$recordedFailure = $false

function Stop-EarlyCoreProcess {
    param([object]$Build)
    if (-not $Build) { return }
    if ($Build.pid -and [int]$Build.pid -gt 0) {
        $existing = Get-Process -Id ([int]$Build.pid) -ErrorAction SilentlyContinue
        if ($existing) {
            try { & taskkill.exe /T /F /PID ([int]$Build.pid) 2>&1 | Out-Null } catch {}
        }
    }
    if ($Build.resultPath) { Remove-Item -LiteralPath $Build.resultPath -Force -ErrorAction SilentlyContinue }
    if ($Build.logPath) { Remove-Item -LiteralPath $Build.logPath -Force -ErrorAction SilentlyContinue }
}

try {
    $workRepo = $repo
    $workDesktopDir = $desktopDir
    $workRelayDir = $relayDir

    if ($FastDirect) {
        $env:MIXDOG_FASTDIRECT_STARTED_AT = $deployStartedAtUtc.ToString('o')
        $snapshotInfoPath = Join-Path $env:TEMP ("mxsnapinfo-" + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
        Step 'preparing frozen snapshot shared by VPS and FastDirect'
        $snapshotArgs = @(
            '-NoLogo', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $snapshotScript,
            '-PrepareOnly', '-SnapshotInfoPath', $snapshotInfoPath,
            '-InstallDir', $InstallDir, '-ReceiptPath', $resolvedReceiptPath
        )
        # Sequence -LocalRelayBuild's Docker Rust build and the host core build so they never contend.
        if ($LocalRelayBuild) { $snapshotArgs += '-SkipEarlyCoreBuild' }
        & $pwshExe @snapshotArgs
        if ($LASTEXITCODE -ne 0) { throw "frozen snapshot preparation exited with $LASTEXITCODE" }
        $snapshotInfo = Get-Content -LiteralPath $snapshotInfoPath -Raw | ConvertFrom-Json
        $snapshotRoot = [string]$snapshotInfo.snapshotRoot
        $snapshotTimings = $snapshotInfo.timings
        $earlyCoreBuild = $snapshotInfo.coreBuild
        $workRepo = $snapshotRoot
        $workDesktopDir = Join-Path $workRepo 'apps\desktop'
        $workRelayDir = Join-Path $workRepo 'apps\relay'
        $realDesktopCache = Join-Path $desktopDir '.cache'
        $env:MIXDOG_FASTDIRECT_SNAPSHOT_TIMINGS = ($snapshotTimings | ConvertTo-Json -Compress)
        $env:MIXDOG_FASTDIRECT_SOURCE_ROOT = [string]$repo
        $env:MIXDOG_RUNTIME_DEPENDENCY_CACHE = Join-Path $realDesktopCache 'runtime-dependencies\win32-x64'
        $env:MIXDOG_RUNTIME_NPM_CACHE = Join-Path $realDesktopCache 'runtime-npm-cache'
        Invoke-ReceiptHelper -Action 'update' -Payload ([ordered]@{
                mode      = 'deploy-fast'
                status    = 'snapshot-ready'
                pid       = $PID
                startedAt = $deployStartedAtUtc.ToString('o')
                snapshot  = $snapshotTimings
            })
    }

    $vpsTotalSw.Start()
    $desktopVersion = [string]((Get-Content (Join-Path $workDesktopDir 'package.json') -Raw | ConvertFrom-Json).version)
    $deployPlanner = Join-Path $workRelayDir 'scripts\deploy-plan.mjs'

    $planSw = [Diagnostics.Stopwatch]::StartNew()
    $planOutput = & node $deployPlanner --action=plan "--state=$deployStatePath" "--plan=$deployPlanPath" "--target-origin=$($devTarget.origin)"
    if ($LASTEXITCODE -ne 0) { throw "live deploy planning exited with $LASTEXITCODE" }
    $deployPlan = $planOutput | Out-String | ConvertFrom-Json
    $planSw.Stop()
    $vpsSteps['planMs'] = [math]::Round($planSw.Elapsed.TotalMilliseconds)
    $vpsSummary['rendererChanged'] = [bool]$deployPlan.rendererChanged
    $vpsSummary['relayChanged'] = [bool]$deployPlan.relayChanged

    $relayBinaryDir = $null
    $relayDeployed = $true
    # What the last -LocalRelayBuild deploy shipped. The deploy state itself never records a local build (its relay hash is
    # blanked after one), so a CI-built relay is never skipped as "unchanged" and a CI deploy always follows a local one.
    $localRelayStatePath = Join-Path $relayDir '.cache\relay-dev-local-deploy.json'
    $localMarkerTool = Join-Path $workRelayDir 'scripts\local-relay-marker.mjs'
    $localRelayShipped = $false
    if ($LocalRelayBuild) {
        $localCurrent = (& node $localMarkerTool --action=current "--marker=$localRelayStatePath" "--hash=$($deployPlan.relay.hash)") -eq 'true'
        $deployPlan.relayChanged = -not $localCurrent
        $deployPlan.deploy = [bool]($deployPlan.relayChanged -or $deployPlan.rendererChanged)
        $vpsSummary['relayChanged'] = [bool]$deployPlan.relayChanged
        if ($deployPlan.relayChanged) {
            $localBuildSw = [Diagnostics.Stopwatch]::StartNew()
            $relayBinaryDir = Build-LocalRelay (Join-Path $relayDir '.cache\relay-local') $deployPlan.relay.hash $workRepo
            $localBuildSw.Stop()
            $vpsSteps['localRelayBuildMs'] = [math]::Round($localBuildSw.Elapsed.TotalMilliseconds)
            $localRelayShipped = $true
        }
    }
    elseif ([bool]$deployPlan.fetchRelayBinary) {
        $lookupSw = [Diagnostics.Stopwatch]::StartNew()
        $relayBinaryDir = Get-RelayBinaryDir (Join-Path $relayDir '.cache') $workRepo
        $lookupSw.Stop()
        $vpsSteps['relayLookupMs'] = [math]::Round($lookupSw.Elapsed.TotalMilliseconds)
    }
    else {
        $vpsSteps['relayLookupMs'] = 0
    }

    if ($deployPlan.relayChanged -and -not $relayBinaryDir) {
        $relayDeployed = $false
        $vpsSummary['relayDeployed'] = $false
        $relayContext = Get-RelayManualContext -sourceRepo $repo -fastDirectMode ([bool]$FastDirect) -rendererDeploying ([bool]$deployPlan.rendererChanged)
        $relayPayloadFile = Join-Path $env:TEMP ("mxrelaysteps-" + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
        try {
            [IO.File]::WriteAllText($relayPayloadFile, ($relayContext | ConvertTo-Json -Depth 6 -Compress), [Text.UTF8Encoding]::new($false))
            $stepsOutput = & node $deployPlanner --action=relay-steps "--payloadFile=$relayPayloadFile"
            if ($LASTEXITCODE -eq 0 -and $stepsOutput) {
                foreach ($line in @($stepsOutput)) { Write-Host $line -ForegroundColor Yellow }
            }
            else {
                Write-Warning 'Relay sources changed and no matching CI relay artifact is available; commit, push, dispatch mixdogd-build.yml, and re-deploy.'
            }
        }
        finally {
            Remove-Item -LiteralPath $relayPayloadFile -Force -ErrorAction SilentlyContinue
        }
        $deployPlan.relayChanged = $false
        $deployPlan.deploy = [bool]$deployPlan.rendererChanged
        $vpsSummary['relayChanged'] = $false
    }

    if ($deployPlan.rendererBuild) {
        Step 'building changed desktop renderer only'
        $rendererSw = [Diagnostics.Stopwatch]::StartNew()
        Push-Location $workDesktopDir
        try {
            $previousTargets = $env:MIXDOG_ELECTRON_BUILD_TARGETS
            $env:MIXDOG_ELECTRON_BUILD_TARGETS = 'renderer'
            & npx.cmd electron-vite build
            if ($LASTEXITCODE -ne 0) { throw "renderer build exited with $LASTEXITCODE" }
        }
        finally {
            if ($null -eq $previousTargets) {
                Remove-Item Env:MIXDOG_ELECTRON_BUILD_TARGETS -ErrorAction SilentlyContinue
            }
            else {
                $env:MIXDOG_ELECTRON_BUILD_TARGETS = $previousTargets
            }
            Pop-Location
        }
        $rendererSw.Stop()
        $vpsSteps['rendererBuildMs'] = [math]::Round($rendererSw.Elapsed.TotalMilliseconds)
    }
    elseif ($deployPlan.rendererChanged) {
        Step 'reusing fresh desktop renderer build'
        $vpsSteps['rendererBuildMs'] = 0
    }

    if ($deployPlan.stageRenderer) {
        Step 'staging changed web renderer beside the relay'
        $stageSw = [Diagnostics.Stopwatch]::StartNew()
        npm run stage:web --prefix $workRelayDir
        if ($LASTEXITCODE -ne 0) { throw "stage:web exited with $LASTEXITCODE" }
        $stageSw.Stop()
        $vpsSteps['stageWebMs'] = [math]::Round($stageSw.Elapsed.TotalMilliseconds)
    }

    if ($FastDirect) {
        Invoke-ReceiptHelper -Action 'update' -Payload ([ordered]@{
                mode             = 'deploy-fast'
                status           = 'vps-staged'
                pid              = $PID
                startedAt        = $deployStartedAtUtc.ToString('o')
                continuePrevious = $true
                vps              = $vpsSummary
            })
    }

    $vpsDeployScript = {
        param($relayDir, $SshHost, $devTarget, $version, $includeRenderer, $desktopVersion, $relayBinaryDir, $uploadRelay, $nativeDir, $planOnly, $cargoGate, $pwshExe, $timingsOutPath)
        $ErrorActionPreference = 'Stop'
        $domain = [string]$devTarget.domain
        $port = [int]$devTarget.port
        $origin = [string]$devTarget.origin
        $installDir = [string]$devTarget.installDir
        $dataDir = [string]$devTarget.dataDir
        $serviceName = [string]$devTarget.serviceName
        $uploadDir = [string]$devTarget.uploadDir
        $uploadArchive = [string]$devTarget.uploadArchive
        $remoteToolPath = [string]$devTarget.remoteTool
        $deployScriptRel = [string]$devTarget.deployScript
        if ([string]::Equals($domain, '192-255-139-161.sslip.io', [StringComparison]::OrdinalIgnoreCase) -or
            ($env:RELAY_DOMAIN -and [string]::Equals($domain, $env:RELAY_DOMAIN.Trim(), [StringComparison]::OrdinalIgnoreCase)) -or
            $port -eq 443 -or
            $installDir -eq '/opt/mixdog-relay' -or $dataDir -eq '/var/lib/mixdog-relay' -or $serviceName -eq 'mixdog-relay') {
            throw "Refusing to write to production relay ($domain`:$port / $installDir); local deploys target only the dev relay."
        }
        $tgz = Join-Path $env:TEMP 'mixdog-relay-dev-upload.tgz'
        $jobTimings = [ordered]@{}
        # The uploaded renderer is installed as an ADDITIONAL release on the dev relay
        # named by the real desktop version; a relay-only deploy uploads no renderer.
        $releaseDesktopVersion = if ($includeRenderer) { $desktopVersion } else { '' }
        Remove-Item -LiteralPath $tgz -Force -ErrorAction SilentlyContinue
        try {
            $entries = @('deploy')
            if ($includeRenderer) {
                $cacheDir = Join-Path $relayDir '.cache'
                $baseManifest = Join-Path $cacheDir 'renderer-base-manifest.json'
                $targetManifest = Join-Path $cacheDir 'renderer-manifest.json'
                $deltaDir = Join-Path $cacheDir 'renderer-delta'
                New-Item -ItemType Directory -Path $cacheDir -Force | Out-Null
                # Build the local renderer-delta binary BEFORE uploading anything to the VPS so a
                # failed native/core build never leaves an uploaded tool or partial state on the box.
                $canComputeDelta = $false
                $hasInstalledRemoteTool = $false
                if ($planOnly) {
                    # The installed manifest comes from the box (and the delta from a cargo build): neither belongs to a plan.
                    Write-Host '[plan] renderer delta skipped (needs the box); the archive carries the whole renderer'
                }
                elseif ($relayBinaryDir) {
                    $canComputeDelta = $true
                }
                else {
                    ssh -o BatchMode=yes $SshHost "test -x '$installDir/mixdog-relay'"
                    if ($LASTEXITCODE -eq 0) {
                        $canComputeDelta = $true
                        $hasInstalledRemoteTool = $true
                    }
                }
                if ($canComputeDelta) {
                    $deltaBuildSw = [Diagnostics.Stopwatch]::StartNew()
                    $deltaExe = ''
                    if ($cargoGate -and (Test-Path -LiteralPath $cargoGate -PathType Leaf)) {
                        # Run in the real checkout's native/core without --manifest-path so cargo-gate
                        # shares the build gate's pool target and its per-target mutex with any core build.
                        Push-Location -LiteralPath $nativeDir
                        $prevTargetDir = $env:CARGO_TARGET_DIR
                        try {
                            Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
                            $placementRaw = & $pwshExe -NoLogo -NoProfile -ExecutionPolicy Bypass -File $cargoGate `
                                --placement build --release -p mixdog-relay --bin mixdog-relay 2>&1
                            if ($LASTEXITCODE -ne 0) { throw "cargo-gate --placement failed (exit $LASTEXITCODE): $($placementRaw | Out-String)" }
                            $placementTarget = [string](($placementRaw | Out-String | ConvertFrom-Json).Target)
                            if ([string]::IsNullOrWhiteSpace($placementTarget)) { throw 'cargo-gate --placement returned no Target for mixdog-relay' }
                            & $pwshExe -NoLogo -NoProfile -ExecutionPolicy Bypass -File $cargoGate `
                                build --release --quiet -p mixdog-relay --bin mixdog-relay | Out-Host
                            if ($LASTEXITCODE -ne 0) { throw "renderer delta tool build exited with $LASTEXITCODE" }
                            $deltaExe = Join-Path $placementTarget 'release\mixdog-relay.exe'
                        }
                        finally {
                            if ($null -eq $prevTargetDir) { Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue }
                            else { $env:CARGO_TARGET_DIR = $prevTargetDir }
                            Pop-Location
                        }
                    }
                    else {
                        & cargo build --release --quiet --manifest-path (Join-Path $nativeDir 'Cargo.toml') `
                            -p mixdog-relay --bin mixdog-relay | Out-Host
                        if ($LASTEXITCODE -ne 0) { throw "renderer delta tool build exited with $LASTEXITCODE" }
                        $deltaExe = Join-Path $nativeDir 'target\release\mixdog-relay.exe'
                    }
                    if (-not (Test-Path -LiteralPath $deltaExe -PathType Leaf)) {
                        throw "renderer delta tool build did not produce $deltaExe"
                    }
                    $deltaBuildSw.Stop()
                    $jobTimings['rendererDeltaBuildMs'] = [math]::Round($deltaBuildSw.Elapsed.TotalMilliseconds)

                    $manifestSw = [Diagnostics.Stopwatch]::StartNew()
                    if ($relayBinaryDir) {
                        scp -o BatchMode=yes -q (Join-Path $relayBinaryDir 'mixdog-relay') "${SshHost}:${remoteToolPath}"
                        if ($LASTEXITCODE -ne 0) { throw "renderer manifest tool upload exited with $LASTEXITCODE" }
                        ssh -o BatchMode=yes $SshHost "chmod 0755 '$remoteToolPath'"
                        if ($LASTEXITCODE -ne 0) { throw "renderer manifest tool chmod exited with $LASTEXITCODE" }
                        $remoteTool = $remoteToolPath
                    }
                    elseif ($hasInstalledRemoteTool) {
                        $remoteTool = "$installDir/mixdog-relay"
                    }
                    $remoteManifest = & ssh -o BatchMode=yes $SshHost `
                        "'$remoteTool' renderer-delta --action=manifest '--root=$installDir/renderer'"
                    if ($LASTEXITCODE -ne 0) { throw "remote renderer manifest exited with $LASTEXITCODE" }
                    [IO.File]::WriteAllText(
                        $baseManifest,
                        (($remoteManifest -join "`n") + "`n"),
                        [Text.UTF8Encoding]::new($false)
                    )
                    $manifestSw.Stop()
                    $jobTimings['remoteManifestMs'] = [math]::Round($manifestSw.Elapsed.TotalMilliseconds)

                    $deltaSw = [Diagnostics.Stopwatch]::StartNew()
                    $deltaRoot = Join-Path $relayDir 'renderer'
                    $deltaResult = & $deltaExe renderer-delta --action=create "--root=$deltaRoot" "--base=$baseManifest" `
                        "--delta=$deltaDir" "--manifest=$targetManifest"
                    if ($LASTEXITCODE -ne 0) { throw "renderer delta creation exited with $LASTEXITCODE" }
                    $deltaSw.Stop()
                    $jobTimings['rendererDeltaMs'] = [math]::Round($deltaSw.Elapsed.TotalMilliseconds)
                    Write-Host "renderer delta: $($deltaResult -join '')"
                    $entries += @('.cache/renderer-delta', '.cache/renderer-manifest.json')
                }
                else {
                    # Nothing on the box can compute the installed manifest: the whole
                    # renderer goes up and deploy-dev-release.sh installs it in full.
                    $entries += @('renderer')
                }
            }
            $tarSw = [Diagnostics.Stopwatch]::StartNew()
            $tarArguments = @('-czf', $tgz, '-C', $relayDir) + $entries
            if ($uploadRelay) { $tarArguments += @('-C', $relayBinaryDir, 'mixdog-relay') }
            & tar @tarArguments
            if ($LASTEXITCODE -ne 0) { throw "tar exited with $LASTEXITCODE" }
            $tarSw.Stop()
            $jobTimings['tarMs'] = [math]::Round($tarSw.Elapsed.TotalMilliseconds)
            if ($planOnly) {
                $listing = @(& tar -tzf $tgz)
                $top = $listing | ForEach-Object { ($_ -split '/')[0] } | Group-Object | ForEach-Object { "$($_.Name) ($($_.Count) entries)" }
                Write-Host "[plan] dev relay target: $origin ($serviceName, $installDir)"
                Write-Host "[plan] archive $([math]::Round((Get-Item $tgz).Length / 1MB, 2)) MB: $($top -join ', ')"
                Write-Host "[plan] would scp it to ${SshHost}:${uploadArchive} and run:"
                Write-Host "[plan]   bash $uploadDir/$deployScriptRel $domain $port v$version $releaseDesktopVersion"
                Write-Host "[plan] relay binary in the archive: $([bool]$uploadRelay)"
                return
            }
            $uploadSw = [Diagnostics.Stopwatch]::StartNew()
            scp -o BatchMode=yes -q $tgz "${SshHost}:${uploadArchive}"
            if ($LASTEXITCODE -ne 0) { throw "scp exited with $LASTEXITCODE" }
            $uploadSw.Stop()
            $jobTimings['uploadMs'] = [math]::Round($uploadSw.Elapsed.TotalMilliseconds)

            $swapSw = [Diagnostics.Stopwatch]::StartNew()
            ssh -o BatchMode=yes $SshHost ("rm -rf '$uploadDir' && mkdir -p '$uploadDir'" `
                    + " && tar -xzf '$uploadArchive' -C '$uploadDir'" `
                    + " && bash '$uploadDir/$deployScriptRel' '$domain' '$port' 'v$version' '$releaseDesktopVersion'")
            if ($LASTEXITCODE -ne 0) { throw "VPS dev relay swap exited with $LASTEXITCODE" }
            $swapSw.Stop()
            $jobTimings['remoteSwapMs'] = [math]::Round($swapSw.Elapsed.TotalMilliseconds)
        }
        finally {
            if (-not $planOnly) {
                & ssh -o BatchMode=yes -o ConnectTimeout=10 $SshHost `
                    "rm -rf -- '$uploadDir' '$uploadArchive' '$remoteToolPath'" 2>$null
            }
            Remove-Item -LiteralPath $tgz -Force -ErrorAction SilentlyContinue
            if ($timingsOutPath) {
                try {
                    [IO.File]::WriteAllText($timingsOutPath, ($jobTimings | ConvertTo-Json -Depth 4 -Compress), [Text.UTF8Encoding]::new($false))
                }
                catch {}
            }
        }
        $ErrorActionPreference = 'Continue'
        $healthSw = [Diagnostics.Stopwatch]::StartNew()
        $health = 'no response'
        foreach ($attempt in 1..10) {
            $code = & curl.exe -s -o NUL -w '%{http_code}' --max-time 5 "$origin/healthz" 2>$null
            if ($code) { $health = "HTTP $code" }
            if ($code -eq '200') { break }
            Start-Sleep -Seconds 2
        }
        $healthSw.Stop()
        $jobTimings['healthCheckMs'] = [math]::Round($healthSw.Elapsed.TotalMilliseconds)
        if ($timingsOutPath) {
            try {
                [IO.File]::WriteAllText($timingsOutPath, ($jobTimings | ConvertTo-Json -Depth 4 -Compress), [Text.UTF8Encoding]::new($false))
            }
            catch {}
        }
        "[health] $origin/healthz -> $health"
        if ($code -ne '200') { throw "dev VPS health check failed: $health" }
    }

    $vpsTotalSw.Stop()

    $devUpdate = Join-Path $workDesktopDir 'scripts\dev-update-windows.ps1'
    $fastPlanPath = Join-Path $desktopDir '.cache\dev-fast-direct-plan.json'
    $fastStatePath = Join-Path $desktopDir '.cache\dev-fast-direct-state.json'
    $fastArtifactDir = Join-Path $desktopDir '.cache\dev-fast-direct-artifact'
    if ($FastDirect) {
        Step 'FastDirect staging from frozen snapshot (must succeed before VPS upload/swap)'
        $buildArgs = @(
            '-NoLogo', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $devUpdate,
            '-FastDirect', '-BuildOnly', '-DeployMode', 'deploy-fast',
            '-Version', $desktopVersion,
            '-SetRelayEnv', ([string]$devTarget.wsUrl),
            '-InstallDir', $InstallDir,
            '-FastPlanPath', $fastPlanPath,
            '-FastStatePath', $fastStatePath,
            '-FastArtifactDir', $fastArtifactDir,
            '-CoreBuildRoot', $repo,
            '-ReceiptPath', $resolvedReceiptPath
        )
        if ($earlyCoreBuild) {
            $buildArgs += @(
                '-CoreBuildPid', ([string]$earlyCoreBuild.pid),
                '-CoreBuildResultPath', [string]$earlyCoreBuild.resultPath,
                '-CoreBuildLogPath', [string]$earlyCoreBuild.logPath
            )
        }
        & $pwshExe @buildArgs
        $fastBuildExitCode = $LASTEXITCODE
        # Clean up any early core build that -BuildOnly did not join (e.g. no-op or early failure).
        Stop-EarlyCoreProcess $earlyCoreBuild
        $earlyCoreBuild = $null
        if ($fastBuildExitCode -ne 0) {
            $vpsSteps['totalMs'] = [math]::Round($vpsTotalSw.Elapsed.TotalMilliseconds)
            Invoke-ReceiptHelper -Action 'update' -Payload ([ordered]@{
                    mode             = 'deploy-fast'
                    status           = 'failed'
                    detail           = "FastDirect build stage exited with $fastBuildExitCode (VPS upload/swap skipped)"
                    pid              = $PID
                    startedAt        = $deployStartedAtUtc.ToString('o')
                    continuePrevious = $true
                    vps              = $vpsSummary
                })
            $recordedFailure = $true
            exit $fastBuildExitCode
        }
        Step 'running FastDirect pre-swap checks (upstream + plan currency) before dev VPS swap'
        & $pwshExe -NoLogo -NoProfile -ExecutionPolicy Bypass -File $devUpdate -FastDirect -SkipBuild -PreSwapCheckOnly `
            -DeployMode 'deploy-fast' -Version $desktopVersion -SetRelayEnv ([string]$devTarget.wsUrl) -InstallDir $InstallDir `
            -FastPlanPath $fastPlanPath -FastStatePath $fastStatePath -FastArtifactDir $fastArtifactDir `
            -CoreBuildRoot $repo -ReceiptPath $resolvedReceiptPath
        $preSwapExitCode = $LASTEXITCODE
        if ($preSwapExitCode -ne 0) {
            $vpsSteps['totalMs'] = [math]::Round($vpsTotalSw.Elapsed.TotalMilliseconds)
            Invoke-ReceiptHelper -Action 'update' -Payload ([ordered]@{
                    mode             = 'deploy-fast'
                    status           = 'failed'
                    detail           = "FastDirect pre-swap checks exited with $preSwapExitCode (VPS upload/swap skipped)"
                    pid              = $PID
                    startedAt        = $deployStartedAtUtc.ToString('o')
                    continuePrevious = $true
                    vps              = $vpsSummary
                })
            $recordedFailure = $true
            exit $preSwapExitCode
        }
    }

    $vpsDeploySucceeded = $false
    $vpsTotalSw.Start()
    if ($deployPlan.deploy) {
        $version = (Get-Content (Join-Path $workRelayDir 'package.json') -Raw | ConvertFrom-Json).version
        $vpsDeployArgs = @(
            $workRelayDir, $SshHost, $devTarget, $version, ([bool]$deployPlan.rendererChanged), $desktopVersion,
            $relayBinaryDir, ([bool]$deployPlan.relayChanged), (Join-Path $repo 'native\core'), [bool]$PlanOnly,
            $cargoGate, $pwshExe, $vpsTimingsPath
        )
        Step 'pack + upload + atomic dev VPS swap'
        & $vpsDeployScript @vpsDeployArgs
        $vpsDeploySucceeded = $true
    }
    else {
        Step 'VPS inputs unchanged; skipping renderer build, stage, and upload'
    }

    if ($PlanOnly) {
        $vpsTotalSw.Stop()
        Step 'plan only: nothing was sent, no server was contacted, no deploy state was recorded'
        exit 0
    }

    if (Test-Path -LiteralPath $vpsTimingsPath -PathType Leaf) {
        try {
            $jobTimingsObj = Get-Content -LiteralPath $vpsTimingsPath -Raw | ConvertFrom-Json
            foreach ($prop in $jobTimingsObj.PSObject.Properties) {
                $vpsSteps[$prop.Name] = $prop.Value
            }
        }
        catch {}
    }

    if ($vpsDeploySucceeded) {
        $commitSw = [Diagnostics.Stopwatch]::StartNew()
        if (-not $relayDeployed) {
            # The relay change was not deployed: the state must not say it was.
            $plan = Get-Content $deployPlanPath -Raw | ConvertFrom-Json
            $previousState = if (Test-Path $deployStatePath) { Get-Content $deployStatePath -Raw | ConvertFrom-Json } else { $null }
            $plan.relay.hash = if ($previousState) { [string]$previousState.relayHash } else { '' }
            [IO.File]::WriteAllText($deployPlanPath, ($plan | ConvertTo-Json -Depth 8), [Text.UTF8Encoding]::new($false))
        }
        if ($LocalRelayBuild) {
            # The box now runs a local build (this run's, or an earlier one this run found current): the state must not
            # say a CI-equal relay is installed.
            $plan = Get-Content $deployPlanPath -Raw | ConvertFrom-Json
            $plan.relay.hash = ''
            [IO.File]::WriteAllText($deployPlanPath, ($plan | ConvertTo-Json -Depth 8), [Text.UTF8Encoding]::new($false))
        }
        & node $deployPlanner --action=commit "--state=$deployStatePath" "--plan=$deployPlanPath"
        if ($LASTEXITCODE -ne 0) { throw "live deploy state commit exited with $LASTEXITCODE" }
        if ($localRelayShipped) {
            $built = Get-Content (Join-Path $relayBinaryDir 'relay-build.json') -Raw | ConvertFrom-Json
            & node $localMarkerTool --action=record "--marker=$localRelayStatePath" "--hash=$($built.sourceFingerprint)" `
                "--binarySha256=$($built.binarySha256)" "--sourceCommit=$($built.sourceCommit)" "--dirty=$($built.dirty.ToString().ToLower())"
            if ($LASTEXITCODE -ne 0) { throw "recording the local relay marker exited with $LASTEXITCODE" }
        }
        elseif (-not $LocalRelayBuild -and $deployPlan.relayChanged) {
            # A CI relay replaced whatever was installed: the marker must not claim the local build still is.
            & node $localMarkerTool --action=clear "--marker=$localRelayStatePath"
            if ($LASTEXITCODE -ne 0) { throw "clearing the local relay marker exited with $LASTEXITCODE" }
        }
        $commitSw.Stop()
        $vpsSteps['commitStateMs'] = [math]::Round($commitSw.Elapsed.TotalMilliseconds)
        $vpsSummary['deployed'] = $true
    }
    $vpsTotalSw.Stop()
    $vpsSteps['totalMs'] = [math]::Round($vpsTotalSw.Elapsed.TotalMilliseconds)

    Write-Host ''
    if ($FastDirect) {
        Invoke-ReceiptHelper -Action 'update' -Payload ([ordered]@{
                mode             = 'deploy-fast'
                status           = 'vps-completed'
                pid              = $PID
                startedAt        = $deployStartedAtUtc.ToString('o')
                continuePrevious = $true
                vps              = $vpsSummary
            })
        Step 'handing off FastDirect installed-app swap to detached worker (returns before app restart)'
        & $pwshExe -NoLogo -NoProfile -ExecutionPolicy Bypass -File $devUpdate -FastDirect -SkipBuild -SkipUpstreamCheck `
            -DeployMode 'deploy-fast' -Version $desktopVersion -SetRelayEnv ([string]$devTarget.wsUrl) -InstallDir $InstallDir `
            -FastPlanPath $fastPlanPath -FastStatePath $fastStatePath -FastArtifactDir $fastArtifactDir `
            -CoreBuildRoot $repo -ReceiptPath $resolvedReceiptPath -CleanupSnapshotRoot $snapshotRoot
        $localExitCode = $LASTEXITCODE
        if ($localExitCode -ne 0) {
            Invoke-ReceiptHelper -Action 'update' -Payload ([ordered]@{
                    mode             = 'deploy-fast'
                    status           = 'failed'
                    detail           = "FastDirect swap hand-off exited with $localExitCode"
                    pid              = $PID
                    startedAt        = $deployStartedAtUtc.ToString('o')
                    continuePrevious = $true
                    vps              = $vpsSummary
                })
            $recordedFailure = $true
            exit $localExitCode
        }
        # The detached worker (or the no-op branch of dev-update-windows.ps1) now owns
        # receipt completion and snapshot cleanup; return immediately so a Mixdog session
        # shell exits cleanly before the worker restarts the app and daemon.
        $snapshotHandedOff = $true
        Write-Host "installed app relay : $($devTarget.wsUrl) (per-user MIXDOG_RELAY_URL)"
        exit 0
    }

    Invoke-ReceiptHelper -Action 'append-history' -Payload ([ordered]@{
            mode      = 'deploy-vps'
            status    = 'completed'
            detail    = ''
            pid       = $PID
            startedAt = $deployStartedAtUtc.ToString('o')
            vps       = $vpsSummary
        })
    $currentUserRelay = [Environment]::GetEnvironmentVariable('MIXDOG_RELAY_URL', 'User')
    $installedRelayDisplay = if ([string]::IsNullOrWhiteSpace($currentUserRelay)) {
        'wss://192-255-139-161.sslip.io (production default; per-user MIXDOG_RELAY_URL unset)'
    }
    else {
        "$($currentUserRelay.Trim()) (per-user MIXDOG_RELAY_URL)"
    }
    Write-Host "dev relay deployed  : $($devTarget.origin)"
    Write-Host "installed app relay : $installedRelayDisplay"
    Step 'VPS deployment workflow complete'
}
catch {
    $failureMessage = $_.Exception.Message
    if (-not $PlanOnly -and -not $recordedFailure) {
        if (Test-Path -LiteralPath $vpsTimingsPath -PathType Leaf) {
            try {
                $jobTimingsObj = Get-Content -LiteralPath $vpsTimingsPath -Raw | ConvertFrom-Json
                foreach ($prop in $jobTimingsObj.PSObject.Properties) {
                    $vpsSteps[$prop.Name] = $prop.Value
                }
            }
            catch {}
        }
        if ($vpsTotalSw.IsRunning) {
            $vpsTotalSw.Stop()
            $vpsSteps['totalMs'] = [math]::Round($vpsTotalSw.Elapsed.TotalMilliseconds)
        }
        if ($FastDirect) {
            Invoke-ReceiptHelper -Action 'update' -Payload ([ordered]@{
                    mode             = 'deploy-fast'
                    status           = 'failed'
                    detail           = $failureMessage
                    pid              = $PID
                    startedAt        = $deployStartedAtUtc.ToString('o')
                    continuePrevious = $true
                    vps              = $vpsSummary
                })
        }
        else {
            Invoke-ReceiptHelper -Action 'append-history' -Payload ([ordered]@{
                    mode      = 'deploy-vps'
                    status    = 'failed'
                    detail    = $failureMessage
                    pid       = $PID
                    startedAt = $deployStartedAtUtc.ToString('o')
                    vps       = $vpsSummary
                })
        }
    }
    throw
}
finally {
    Stop-EarlyCoreProcess $earlyCoreBuild
    if ($snapshotRoot -and -not $snapshotHandedOff) {
        Step 'removing the frozen snapshot worktree'
        try {
            & $pwshExe -NoLogo -NoProfile -ExecutionPolicy Bypass -File $snapshotScript -RemoveSnapshotPath $snapshotRoot
        }
        catch {}
    }
    if ($snapshotInfoPath) { Remove-Item -LiteralPath $snapshotInfoPath -Force -ErrorAction SilentlyContinue }
    if ($vpsTimingsPath) { Remove-Item -LiteralPath $vpsTimingsPath -Force -ErrorAction SilentlyContinue }
}
