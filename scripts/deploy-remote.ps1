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
    - FastDirect overlaps dev-VPS preparation (manifest, delta, archive, staging
      upload) with local builds, and waits for every local build and pre-swap check
      to succeed BEFORE swapping the dev VPS, so a failed build never leaves phone
      and desktop on different builds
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
$deployPlanPath = Join-Path $relayDir ('.cache\deploy-dev-plan-' + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
$deployReceiptHelper = Join-Path $desktopDir 'scripts\deploy-receipt.mjs'
$snapshotScript = Join-Path $desktopDir 'scripts\dev-fast-snapshot.ps1'
$resolvedReceiptPath = if ($ReceiptPath) { $ReceiptPath } else { Join-Path $env:USERPROFILE '.mixdog\data\dev-fast-deploy.json' }

function Assert-DevRelayTarget([object]$Target) {
    $domain = [string]$Target.domain
    $port = [int]$Target.port
    $installDir = [string]$Target.installDir
    $dataDir = [string]$Target.dataDir
    $serviceName = [string]$Target.serviceName
    if ([string]::Equals($domain, '192-255-139-161.sslip.io', [StringComparison]::OrdinalIgnoreCase) -or
        ($env:RELAY_DOMAIN -and [string]::Equals($domain, $env:RELAY_DOMAIN.Trim(), [StringComparison]::OrdinalIgnoreCase)) -or
        $port -eq 443 -or
        $installDir -eq '/opt/mixdog-relay' -or
        $dataDir -eq '/var/lib/mixdog-relay' -or
        $serviceName -eq 'mixdog-relay') {
        throw "Refusing to target production relay ($domain`:$port / $installDir); production is published only by release CI."
    }
}

function Invoke-ProcessAsync {
    param(
        [string]$FilePath,
        [string[]]$ArgumentList,
        [string]$WorkingDirectory
    )
    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = $FilePath
    $psi.WorkingDirectory = $WorkingDirectory
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    foreach ($arg in $ArgumentList) { [void]$psi.ArgumentList.Add($arg) }
    $proc = [System.Diagnostics.Process]::new()
    $proc.StartInfo = $psi
    [void]$proc.Start()
    return [pscustomobject]@{
        Process    = $proc
        StdoutTask = $proc.StandardOutput.ReadToEndAsync()
        StderrTask = $proc.StandardError.ReadToEndAsync()
    }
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
    catch { Write-Debug "receipt helper $Action skipped: $_" }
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
$relaySources = @('rust-toolchain.toml', 'native/core/crates/mixdog-relay', 'native/core/crates/mixdog-js',
    'native/core/crates/mixdog-fsio', 'native/core/crates/mixdog-rt',
    'native/core/crates/mixdog-workspace-hack', 'native/core/vendor/regress',
    'native/core/vendor/icu_collator', 'native/core/vendor/tokio', 'native/core/Cargo.toml', 'native/core/Cargo.lock')
function Get-RelayBinaryDir([string]$cacheDir, [string]$gitRepo = $repo) {
    $sources = $relaySources
    $ghCmd = Get-Command gh -ErrorAction SilentlyContinue
    $gitCmd = Get-Command git -ErrorAction SilentlyContinue
    if (-not $ghCmd -or -not $gitCmd) { return $null }
    Push-Location $gitRepo
    try {
        if (git ls-files --others --exclude-standard -- @sources) { return $null }
        $workflows = @('mixdogd-build.yml', 'deploy.yml', 'linux-desktop-verify.yml')
        $handles = [ordered]@{}
        $fetchHandle = $null
        $runsById = @{}
        try {
            $fetchHandle = Invoke-ProcessAsync -FilePath $gitCmd.Source `
                -ArgumentList @('fetch', '--quiet', 'origin', 'main') -WorkingDirectory $gitRepo
            foreach ($workflow in $workflows) {
                $handles[$workflow] = Invoke-ProcessAsync -FilePath $ghCmd.Source `
                    -ArgumentList @('run', 'list', '--workflow', $workflow, '--status', 'success', '--limit', '15',
                        '--json', 'databaseId,headSha,createdAt,workflowName') `
                    -WorkingDirectory $gitRepo
            }
            $fetchHandle.Process.WaitForExit()
            [void]$fetchHandle.StdoutTask.GetAwaiter().GetResult()
            [void]$fetchHandle.StderrTask.GetAwaiter().GetResult()
            foreach ($workflow in $workflows) {
                $handle = $handles[$workflow]
                $handle.Process.WaitForExit()
                $stdout = $handle.StdoutTask.GetAwaiter().GetResult()
                [void]$handle.StderrTask.GetAwaiter().GetResult()
                if ($handle.Process.ExitCode -ne 0 -or [string]::IsNullOrWhiteSpace($stdout)) { continue }
                try {
                    foreach ($item in @($stdout | ConvertFrom-Json)) {
                        if (-not $item -or -not $item.databaseId) { continue }
                        $idKey = [string]$item.databaseId
                        if ($runsById.ContainsKey($idKey)) { continue }
                        $runsById[$idKey] = [pscustomobject]@{
                            databaseId   = $item.databaseId
                            headSha      = [string]$item.headSha
                            createdAt    = [datetime]$item.createdAt
                            workflowName = [string]$item.workflowName
                            workflow     = $workflow
                        }
                    }
                }
                catch { Write-Debug "unreadable run list of ${workflow}: $_" }
            }
        }
        finally {
            if ($fetchHandle -and $fetchHandle.Process) { $fetchHandle.Process.Dispose() }
            foreach ($handle in $handles.Values) {
                if ($handle -and $handle.Process) { $handle.Process.Dispose() }
            }
        }
        if ($runsById.Count -eq 0) { return $null }

        $sortedRuns = @($runsById.Values | Sort-Object createdAt -Descending)
        $artifactTool = Join-Path $PSScriptRoot 'relay-artifact.mjs'
        $verifyCandidate = {
            param([string]$targetDir)
            if (-not (Test-Path -LiteralPath (Join-Path $targetDir 'relay-build.json') -PathType Leaf)) { return $false }
            $builtSha = & node $artifactTool verify $targetDir x86_64-unknown-linux-gnu 2>$null
            if ($LASTEXITCODE -ne 0 -or -not $builtSha) { return $false }
            git cat-file -e "$builtSha^{commit}" 2>$null
            if ($LASTEXITCODE -ne 0) { return $false }
            git diff --quiet $builtSha -- @sources
            return ($LASTEXITCODE -eq 0)
        }

        # Pre-filter and rank candidates before downloading:
        # 1. Already cached locally (zero network)
        # 2. headSha matches local relay sources via git diff --quiet
        # 3. Fallback for workflows whose built provenance can differ from headSha
        #    (mixdogd-build.yml -f ref=..., deploy.yml version bump commits, or unknown headSha)
        $shaStatus = @{}
        $headMatchRuns = [System.Collections.Generic.List[object]]::new()
        $fallbackRuns = [System.Collections.Generic.List[object]]::new()
        foreach ($run in $sortedRuns) {
            $target = Join-Path $cacheDir "relay-binary-$($run.databaseId)"
            if (Test-Path -LiteralPath (Join-Path $target 'mixdog-relay') -PathType Leaf) {
                if (& $verifyCandidate $target) { return $target }
                continue
            }
            $headSha = $run.headSha
            $status = 'missing'
            if ($headSha) {
                if (-not $shaStatus.ContainsKey($headSha)) {
                    git cat-file -e "$headSha^{commit}" 2>$null
                    if ($LASTEXITCODE -ne 0) {
                        $shaStatus[$headSha] = 'missing'
                    }
                    else {
                        git diff --quiet $headSha -- @sources
                        $shaStatus[$headSha] = if ($LASTEXITCODE -eq 0) { 'match' } else { 'diff' }
                    }
                }
                $status = $shaStatus[$headSha]
            }
            if ($status -eq 'match') {
                $headMatchRuns.Add($run)
            }
            elseif ($status -eq 'missing' -or $run.workflow -in @('mixdogd-build.yml', 'deploy.yml')) {
                $fallbackRuns.Add($run)
            }
        }

        foreach ($run in (@($headMatchRuns) + @($fallbackRuns))) {
            $target = Join-Path $cacheDir "relay-binary-$($run.databaseId)"
            & gh run download $run.databaseId --name mixdog-relay-x86_64-unknown-linux-gnu --dir $target 2>$null
            if ($LASTEXITCODE -ne 0) { continue }
            if (& $verifyCandidate $target) { return $target }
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
Assert-DevRelayTarget $devTarget
Step "dev relay target: $($devTarget.origin) (service $($devTarget.serviceName), dir $($devTarget.installDir))"

$snapshotRoot = ''
$snapshotInfoPath = ''
$snapshotTimings = $null
$snapshotHandedOff = $false
$earlyCoreBuild = $null
$vpsPrepPs = $null
$vpsPrepAsync = $null
$remoteNeedsCleanup = $false
$localArchive = ''
$remoteStageRoot = ''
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
            try { & taskkill.exe /T /F /PID ([int]$Build.pid) 2>&1 | Out-Null } catch { Write-Debug "early core build $($Build.pid) not ended: $_" }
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

    $needsMinifiedRendererRebuild = [bool]$deployPlan.rendererBuild
    if (-not $needsMinifiedRendererRebuild -and $deployPlan.rendererChanged) {
        $rendererModeMarker = Join-Path $workDesktopDir 'out\.renderer-build-mode.json'
        $reusableMinified = $false
        if (Test-Path -LiteralPath $rendererModeMarker -PathType Leaf) {
            try {
                $marker = Get-Content -LiteralPath $rendererModeMarker -Raw | ConvertFrom-Json
                $reusableMinified = ($marker.minified -eq $true)
            }
            catch { Write-Debug "unreadable renderer build marker: $_" }
        }
        if (-not $reusableMinified) {
            Step 'existing desktop renderer output lacks minified provenance; rebuilding minified renderer'
            $needsMinifiedRendererRebuild = $true
        }
    }

    if ($needsMinifiedRendererRebuild) {
        Step 'building changed desktop renderer only'
        $rendererSw = [Diagnostics.Stopwatch]::StartNew()
        Push-Location $workDesktopDir
        try {
            $previousTargets = $env:MIXDOG_ELECTRON_BUILD_TARGETS
            $previousUnminified = $env:MIXDOG_DEV_UNMINIFIED
            $env:MIXDOG_ELECTRON_BUILD_TARGETS = 'renderer'
            Remove-Item Env:MIXDOG_DEV_UNMINIFIED -ErrorAction SilentlyContinue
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
            if ($null -eq $previousUnminified) {
                Remove-Item Env:MIXDOG_DEV_UNMINIFIED -ErrorAction SilentlyContinue
            }
            else {
                $env:MIXDOG_DEV_UNMINIFIED = $previousUnminified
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
        $previousFastBrotli = $env:MIXDOG_DEV_VPS_FAST_BROTLI
        try {
            if ([string]::IsNullOrWhiteSpace($previousFastBrotli)) {
                $env:MIXDOG_DEV_VPS_FAST_BROTLI = '1'
            }
            npm run stage:web --prefix $workRelayDir
            if ($LASTEXITCODE -ne 0) { throw "stage:web exited with $LASTEXITCODE" }
        }
        finally {
            if ($null -eq $previousFastBrotli) {
                Remove-Item Env:MIXDOG_DEV_VPS_FAST_BROTLI -ErrorAction SilentlyContinue
            }
            else {
                $env:MIXDOG_DEV_VPS_FAST_BROTLI = $previousFastBrotli
            }
        }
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

    # Stage 1: prepare renderer delta, package upload archive, and SCP to an isolated
    # per-deploy remote staging root only. Never touches the live dev VPS install dir,
    # systemd service, or any other concurrent deploy's staging files, so it can overlap
    # safely with FastDirect -BuildOnly.
    $vpsPrepScript = {
        param($relayDir, $SshHost, $devTarget, $version, $includeRenderer, $desktopVersion, $relayBinaryDir, $uploadRelay, $planOnly, $localArchive, $remoteStageRoot)
        $ErrorActionPreference = 'Stop'
        $PSNativeCommandUseErrorActionPreference = $false
        $domain = [string]$devTarget.domain
        $port = [int]$devTarget.port
        $origin = [string]$devTarget.origin
        $installDir = [string]$devTarget.installDir
        $dataDir = [string]$devTarget.dataDir
        $serviceName = [string]$devTarget.serviceName
        $deployScriptRel = [string]$devTarget.deployScript
        if ([string]::Equals($domain, '192-255-139-161.sslip.io', [StringComparison]::OrdinalIgnoreCase) -or
            ($env:RELAY_DOMAIN -and [string]::Equals($domain, $env:RELAY_DOMAIN.Trim(), [StringComparison]::OrdinalIgnoreCase)) -or
            $port -eq 443 -or
            $installDir -eq '/opt/mixdog-relay' -or $dataDir -eq '/var/lib/mixdog-relay' -or $serviceName -eq 'mixdog-relay') {
            throw "Refusing to write to production relay ($domain`:$port / $installDir); local deploys target only the dev relay."
        }
        if ([string]$remoteStageRoot -notmatch '^/tmp/mixdog-relay-dev-stage-[0-9]{8}T[0-9]{6}Z-[0-9a-f]{8}$') {
            throw "Refusing unexpected remote staging path: '$remoteStageRoot'"
        }
        $uploadDir = "$remoteStageRoot/upload"
        $uploadArchive = "$remoteStageRoot/upload.tar"
        $remoteToolPath = "$remoteStageRoot/mixdog-relay-tool"
        $jobTimings = [ordered]@{}
        $logs = [System.Collections.Generic.List[string]]::new()
        $remoteTouched = $false
        $remoteStageDirCreated = $false
        $releaseDesktopVersion = if ($includeRenderer) { $desktopVersion } else { '' }
        Remove-Item -LiteralPath $localArchive -Force -ErrorAction SilentlyContinue
        try {
            $entries = @('deploy')
            if ($includeRenderer) {
                $cacheDir = Join-Path $relayDir '.cache'
                $baseManifest = Join-Path $cacheDir 'renderer-base-manifest.json'
                $targetManifest = Join-Path $cacheDir 'renderer-manifest.json'
                $deltaDir = Join-Path $cacheDir 'renderer-delta'
                $deltaScript = Join-Path $relayDir 'deploy\renderer-delta.mjs'
                New-Item -ItemType Directory -Path $cacheDir -Force | Out-Null
                if ($planOnly) {
                    $logs.Add('[plan] renderer delta skipped (needs the box); the archive carries the whole renderer')
                    $entries += @('renderer')
                }
                else {
                    if (-not (Test-Path -LiteralPath $deltaScript -PathType Leaf)) {
                        throw "renderer delta script missing: $deltaScript"
                    }
                    # Connectivity + isolated staging dir creation + binary existence + remote manifest in one SSH call.
                    $manifestSw = [Diagnostics.Stopwatch]::StartNew()
                    $manifestCmd = "mkdir -m 0700 '$remoteStageRoot' || exit 43; if [ -x '$installDir/mixdog-relay' ]; then '$installDir/mixdog-relay' renderer-delta --action=manifest '--root=$installDir/renderer'; else exit 42; fi"
                    $remoteManifest = & ssh -o BatchMode=yes $SshHost $manifestCmd
                    $manifestExit = $LASTEXITCODE
                    if ($manifestExit -eq 43) {
                        throw "remote staging directory creation failed ($remoteStageRoot)"
                    }
                    if ($manifestExit -ne 255) {
                        $remoteStageDirCreated = $true
                        $remoteTouched = $true
                    }
                    if ($manifestExit -ne 0 -and $manifestExit -ne 255 -and $relayBinaryDir) {
                        # Installed binary missing or incompatible: upload the new relay binary
                        # into this deploy's isolated staging dir and run chmod + manifest in one SSH call.
                        & scp -o BatchMode=yes -q -C (Join-Path $relayBinaryDir 'mixdog-relay') "${SshHost}:${remoteToolPath}" | Out-Null
                        if ($LASTEXITCODE -ne 0) { throw "renderer manifest tool upload exited with $LASTEXITCODE" }
                        $remoteManifest = & ssh -o BatchMode=yes $SshHost `
                            "chmod 0755 '$remoteToolPath' && '$remoteToolPath' renderer-delta --action=manifest '--root=$installDir/renderer'"
                        $manifestExit = $LASTEXITCODE
                    }
                    $manifestSw.Stop()
                    $jobTimings['remoteManifestMs'] = [math]::Round($manifestSw.Elapsed.TotalMilliseconds)

                    if ($manifestExit -eq 0) {
                        [IO.File]::WriteAllText(
                            $baseManifest,
                            (($remoteManifest -join "`n") + "`n"),
                            [Text.UTF8Encoding]::new($false)
                        )
                        # deploy/renderer-delta.mjs is byte-for-byte compatible with the Rust
                        # renderer-delta subcommand on the VPS, avoiding any local cargo build.
                        $deltaSw = [Diagnostics.Stopwatch]::StartNew()
                        $deltaRoot = Join-Path $relayDir 'renderer'
                        $deltaResult = & node $deltaScript --action=create "--root=$deltaRoot" "--base=$baseManifest" `
                            "--delta=$deltaDir" "--manifest=$targetManifest"
                        if ($LASTEXITCODE -ne 0) { throw "renderer delta creation exited with $LASTEXITCODE" }
                        $deltaSw.Stop()
                        $jobTimings['rendererDeltaMs'] = [math]::Round($deltaSw.Elapsed.TotalMilliseconds)
                        $logs.Add("renderer delta: $($deltaResult -join '')")
                        $entries += @('.cache/renderer-delta', '.cache/renderer-manifest.json')
                    }
                    elseif ($manifestExit -eq 42) {
                        # Nothing on the box can compute the installed manifest: the whole
                        # renderer goes up and deploy-dev-release.sh installs it in full.
                        $entries += @('renderer')
                    }
                    else {
                        throw "remote renderer manifest exited with $manifestExit"
                    }
                }
            }
            $tarSw = [Diagnostics.Stopwatch]::StartNew()
            # Uncompressed tar avoids re-compressing precompressed .br renderer assets.
            $tarArguments = @('-cf', $localArchive, '-C', $relayDir) + $entries
            if ($uploadRelay) { $tarArguments += @('-C', $relayBinaryDir, 'mixdog-relay') }
            & tar @tarArguments | Out-Null
            if ($LASTEXITCODE -ne 0) { throw "tar exited with $LASTEXITCODE" }
            $archiveSha256 = (Get-FileHash -LiteralPath $localArchive -Algorithm SHA256).Hash.ToLowerInvariant()
            $tarSw.Stop()
            $jobTimings['tarMs'] = [math]::Round($tarSw.Elapsed.TotalMilliseconds)
            if ($planOnly) {
                $listing = @(& tar -tf $localArchive)
                $top = $listing | ForEach-Object { ($_ -split '/')[0] } | Group-Object | ForEach-Object { "$($_.Name) ($($_.Count) entries)" }
                $logs.Add("[plan] dev relay target: $origin ($serviceName, $installDir)")
                $logs.Add("[plan] archive $([math]::Round((Get-Item $localArchive).Length / 1MB, 2)) MB (sha256 $archiveSha256): $($top -join ', ')")
                $logs.Add("[plan] would scp it to ${SshHost}:${uploadArchive} and run:")
                $logs.Add("[plan]   bash $uploadDir/$deployScriptRel $domain $port v$version $releaseDesktopVersion")
                $logs.Add("[plan] relay binary in the archive: $([bool]$uploadRelay)")
                return [ordered]@{
                    timings       = $jobTimings
                    logs          = @($logs)
                    remoteTouched = $false
                    archiveSha256 = $archiveSha256
                }
            }
            $uploadSw = [Diagnostics.Stopwatch]::StartNew()
            if (-not $remoteStageDirCreated) {
                $remoteTouched = $true
                & ssh -o BatchMode=yes $SshHost "mkdir -m 0700 '$remoteStageRoot'" | Out-Null
                if ($LASTEXITCODE -ne 0) { throw "remote staging directory creation exited with $LASTEXITCODE" }
                $remoteStageDirCreated = $true
            }
            $remoteTouched = $true
            $scpArgs = @('-o', 'BatchMode=yes', '-q')
            if ($uploadRelay) { $scpArgs += '-C' }
            $scpArgs += @($localArchive, "${SshHost}:${uploadArchive}")
            & scp @scpArgs | Out-Null
            if ($LASTEXITCODE -ne 0) { throw "scp exited with $LASTEXITCODE" }
            $uploadSw.Stop()
            $jobTimings['uploadMs'] = [math]::Round($uploadSw.Elapsed.TotalMilliseconds)
            return [ordered]@{
                timings       = $jobTimings
                logs          = @($logs)
                remoteTouched = $remoteTouched
                archiveSha256 = $archiveSha256
            }
        }
        finally {
            Remove-Item -LiteralPath $localArchive -Force -ErrorAction SilentlyContinue
        }
    }

    function Invoke-VpsSwapAndHealthCheck {
        param(
            [string]$SshHost,
            [object]$DevTarget,
            [string]$Version,
            [bool]$IncludeRenderer,
            [string]$DesktopVersion,
            [string]$RemoteStageRoot,
            [string]$ArchiveSha256,
            [System.Collections.IDictionary]$Timings
        )
        Assert-DevRelayTarget $DevTarget
        if ($RemoteStageRoot -notmatch '^/tmp/mixdog-relay-dev-stage-[0-9]{8}T[0-9]{6}Z-[0-9a-f]{8}$') {
            throw "Refusing unexpected remote staging path: '$RemoteStageRoot'"
        }
        if ($ArchiveSha256 -notmatch '^[0-9a-f]{64}$') {
            throw "Invalid uploaded archive SHA-256 digest: '$ArchiveSha256'"
        }
        $domain = [string]$DevTarget.domain
        $port = [int]$DevTarget.port
        $origin = [string]$DevTarget.origin
        $deployScriptRel = [string]$DevTarget.deployScript
        $releaseDesktopVersion = if ($IncludeRenderer) { $DesktopVersion } else { '' }

        $swapSw = [Diagnostics.Stopwatch]::StartNew()
        # Verify the uploaded archive digest, extract inside this deploy's unique staging dir,
        # run the atomic swap (which acquires the global deploy flock), and remove ONLY this
        # deploy's staging root in one SSH session.
        $remoteSwapCmd = "UROOT='$RemoteStageRoot'; UDIR=`"`$UROOT/upload`"; UARC=`"`$UROOT/upload.tar`";" `
            + " trap 'rm -rf -- `"`$UROOT`"' EXIT;" `
            + " test -f `"`$UARC`" && printf '%s  %s\n' '$ArchiveSha256' `"`$UARC`" | sha256sum -c - >/dev/null" `
            + " && rm -rf -- `"`$UDIR`" && mkdir -p `"`$UDIR`"" `
            + " && tar -xf `"`$UARC`" -C `"`$UDIR`"" `
            + " && bash `"`$UDIR/$deployScriptRel`" '$domain' '$port' 'v$Version' '$releaseDesktopVersion'"
        & ssh -o BatchMode=yes $SshHost $remoteSwapCmd
        $swapExit = $LASTEXITCODE
        $swapSw.Stop()
        $Timings['remoteSwapMs'] = [math]::Round($swapSw.Elapsed.TotalMilliseconds)
        if ($swapExit -ne 0) {
            return [ordered]@{
                ok            = $false
                remoteCleaned = ($swapExit -ne 255)
                errorMessage  = "VPS dev relay swap exited with $swapExit"
            }
        }

        $previousEap = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try {
            $healthSw = [Diagnostics.Stopwatch]::StartNew()
            $health = 'no response'
            $code = ''
            foreach ($attempt in 1..10) {
                $code = & curl.exe -s -o NUL -w '%{http_code}' --max-time 5 "$origin/healthz" 2>$null
                if ($code) { $health = "HTTP $code" }
                if ($code -eq '200') { break }
                Start-Sleep -Seconds 2
            }
            $healthSw.Stop()
            $Timings['healthCheckMs'] = [math]::Round($healthSw.Elapsed.TotalMilliseconds)
            Write-Host "[health] $origin/healthz -> $health"
            if ($code -ne '200') {
                return [ordered]@{
                    ok            = $false
                    remoteCleaned = $true
                    errorMessage  = "dev VPS health check failed: $health"
                }
            }
        }
        finally {
            $ErrorActionPreference = $previousEap
        }
        return [ordered]@{
            ok            = $true
            remoteCleaned = $true
            errorMessage  = ''
        }
    }

    function Stop-VpsPrepRunspace {
        if ($script:vpsPrepPs) {
            try { $script:vpsPrepPs.Stop() } catch { Write-Debug "VPS prep runspace not stopped: $_" }
            try { $script:vpsPrepPs.Dispose() } catch { Write-Debug "VPS prep runspace not disposed: $_" }
            $script:vpsPrepPs = $null
            $script:vpsPrepAsync = $null
        }
    }

    function Merge-VpsPrepResult([object]$PrepResult) {
        if (-not $PrepResult) { return }
        if ($PrepResult.logs) {
            foreach ($line in @($PrepResult.logs)) { Write-Host $line }
        }
        if ($PrepResult.timings) {
            foreach ($key in $PrepResult.timings.Keys) {
                $vpsSteps[$key] = $PrepResult.timings[$key]
            }
        }
    }

    $vpsTotalSw.Stop()

    $relayVersion = if ($deployPlan.deploy) {
        [string]((Get-Content (Join-Path $workRelayDir 'package.json') -Raw | ConvertFrom-Json).version)
    }
    else { '' }
    $remoteStageRoot = ''
    $vpsPrepResult = $null
    if ($deployPlan.deploy) {
        $deployNonce = $deployStartedAtUtc.ToString('yyyyMMddTHHmmssZ') + '-' + [guid]::NewGuid().ToString('N').Substring(0, 8)
        $localArchive = Join-Path $env:TEMP ("mixdog-relay-dev-upload-$deployNonce.tar")
        $remoteStageRoot = "/tmp/mixdog-relay-dev-stage-$deployNonce"
    }

    $devUpdate = Join-Path $workDesktopDir 'scripts\dev-update-windows.ps1'
    $fastPlanPath = Join-Path $desktopDir '.cache\dev-fast-direct-plan.json'
    $fastStatePath = Join-Path $desktopDir '.cache\dev-fast-direct-state.json'
    $fastArtifactDir = Join-Path $desktopDir '.cache\dev-fast-direct-artifact'
    $vpsPrepRunspaceScript = {
        param($prepScriptText, $prepArgs)
        $ErrorActionPreference = 'Stop'
        $PSNativeCommandUseErrorActionPreference = $false
        try {
            $prepScript = [scriptblock]::Create($prepScriptText)
            $prepResult = (& $prepScript @prepArgs) | Select-Object -Last 1
            [pscustomobject]@{
                Ok     = $true
                Result = $prepResult
                Error  = ''
            }
        }
        catch {
            [pscustomobject]@{
                Ok     = $false
                Result = $null
                Error  = ($_ | Out-String).Trim()
            }
        }
    }

    if ($FastDirect) {
        if ($deployPlan.deploy) {
            Step 'starting dev VPS prep (manifest + delta + archive + staging upload) in parallel with FastDirect build'
            $remoteNeedsCleanup = $true
            $vpsPrepArgs = @(
                $workRelayDir, $SshHost, $devTarget, $relayVersion, ([bool]$deployPlan.rendererChanged),
                $desktopVersion, $relayBinaryDir, ([bool]$deployPlan.relayChanged), [bool]$PlanOnly, $localArchive, $remoteStageRoot
            )
            $vpsPrepPs = [PowerShell]::Create()
            [void]$vpsPrepPs.AddScript($vpsPrepRunspaceScript.ToString())
            [void]$vpsPrepPs.AddArgument($vpsPrepScript.ToString())
            [void]$vpsPrepPs.AddArgument($vpsPrepArgs)
            $vpsPrepAsync = $vpsPrepPs.BeginInvoke()
        }

        Step 'FastDirect staging from frozen snapshot (must succeed before dev VPS swap)'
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
            Stop-VpsPrepRunspace
            $vpsSteps['totalMs'] = [math]::Round($vpsTotalSw.Elapsed.TotalMilliseconds)
            Invoke-ReceiptHelper -Action 'update' -Payload ([ordered]@{
                    mode             = 'deploy-fast'
                    status           = 'failed'
                    detail           = "FastDirect build stage exited with $fastBuildExitCode (VPS swap skipped)"
                    pid              = $PID
                    startedAt        = $deployStartedAtUtc.ToString('o')
                    continuePrevious = $true
                    vps              = $vpsSummary
                })
            $recordedFailure = $true
            exit $fastBuildExitCode
        }
        if ($deployPlan.deploy -and $vpsPrepPs) {
            $vpsTotalSw.Start()
            $waitPrepSw = [Diagnostics.Stopwatch]::StartNew()
            $nonFatalDiagnostics = [System.Collections.Generic.List[string]]::new()
            $prepOutcome = $null
            try {
                $invokeOutput = $vpsPrepPs.EndInvoke($vpsPrepAsync)
                foreach ($warnRecord in $vpsPrepPs.Streams.Warning) {
                    $text = $warnRecord.ToString().Trim()
                    if ($text) { $nonFatalDiagnostics.Add($text) }
                }
                foreach ($errRecord in $vpsPrepPs.Streams.Error) {
                    $text = $errRecord.ToString().Trim()
                    if ($text) { $nonFatalDiagnostics.Add($text) }
                }
                $prepOutcome = $invokeOutput | Select-Object -Last 1
            }
            catch {
                if ($_.Exception.InnerException) { throw $_.Exception.InnerException }
                throw
            }
            finally {
                try { $vpsPrepPs.Dispose() } catch { Write-Debug "VPS prep runspace not disposed: $_" }
                $vpsPrepPs = $null
                $vpsPrepAsync = $null
            }
            $waitPrepSw.Stop()
            $vpsTotalSw.Stop()
            $vpsSteps['vpsPrepWaitMs'] = [math]::Round($waitPrepSw.Elapsed.TotalMilliseconds)
            foreach ($diag in $nonFatalDiagnostics) {
                Write-Host "[vps-prep] $diag" -ForegroundColor DarkYellow
            }
            if ($null -eq $prepOutcome -or $prepOutcome.Ok -ne $true) {
                $prepErr = if ($prepOutcome -and -not [string]::IsNullOrWhiteSpace([string]$prepOutcome.Error)) {
                    [string]$prepOutcome.Error
                }
                else {
                    'dev VPS prep runspace returned no successful outcome'
                }
                throw $prepErr
            }
            $vpsPrepResult = $prepOutcome.Result
            Merge-VpsPrepResult $vpsPrepResult
            $remoteNeedsCleanup = [bool]$vpsPrepResult.remoteTouched
        }
        # Run the authoritative upstream + plan currency + control core check AFTER both local
        # build and VPS upload prep complete, immediately before the first swap.
        Step 'running FastDirect pre-swap checks (upstream + plan currency) before dev VPS swap'
        & $pwshExe -NoLogo -NoProfile -ExecutionPolicy Bypass -File $devUpdate -FastDirect -SkipBuild -PreSwapCheckOnly `
            -DeployMode 'deploy-fast' -Version $desktopVersion -SetRelayEnv ([string]$devTarget.wsUrl) -InstallDir $InstallDir `
            -FastPlanPath $fastPlanPath -FastStatePath $fastStatePath -FastArtifactDir $fastArtifactDir `
            -CoreBuildRoot $repo -ReceiptPath $resolvedReceiptPath
        $preSwapExitCode = $LASTEXITCODE
        if ($preSwapExitCode -ne 0) {
            Stop-VpsPrepRunspace
            $vpsSteps['totalMs'] = [math]::Round($vpsTotalSw.Elapsed.TotalMilliseconds)
            Invoke-ReceiptHelper -Action 'update' -Payload ([ordered]@{
                    mode             = 'deploy-fast'
                    status           = 'failed'
                    detail           = "FastDirect pre-swap checks exited with $preSwapExitCode (VPS swap skipped)"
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
        if (-not $FastDirect) {
            Step $(if ($PlanOnly) { 'staging dev VPS upload archive (plan only)' } else { 'manifest + delta + archive + staging upload' })
            if (-not $PlanOnly) { $remoteNeedsCleanup = $true }
            $vpsPrepResult = & $vpsPrepScript $workRelayDir $SshHost $devTarget $relayVersion ([bool]$deployPlan.rendererChanged) `
                $desktopVersion $relayBinaryDir ([bool]$deployPlan.relayChanged) ([bool]$PlanOnly) $localArchive $remoteStageRoot
            Merge-VpsPrepResult $vpsPrepResult
            if (-not $PlanOnly) { $remoteNeedsCleanup = [bool]$vpsPrepResult.remoteTouched }
        }

        if (-not $PlanOnly) {
            Step 'atomic dev VPS swap + health check'
            $swapResult = Invoke-VpsSwapAndHealthCheck -SshHost $SshHost -DevTarget $devTarget -Version $relayVersion `
                -IncludeRenderer ([bool]$deployPlan.rendererChanged) -DesktopVersion $desktopVersion `
                -RemoteStageRoot $remoteStageRoot -ArchiveSha256 ([string]$vpsPrepResult.archiveSha256) -Timings $vpsSteps
            $remoteNeedsCleanup = -not [bool]$swapResult.remoteCleaned
            if (-not $swapResult.ok) { throw $swapResult.errorMessage }
            $vpsDeploySucceeded = $true
        }
    }
    else {
        Step 'VPS inputs unchanged; skipping renderer build, stage, and upload'
    }

    if ($PlanOnly) {
        $vpsTotalSw.Stop()
        Step 'plan only: nothing was sent, no server was contacted, no deploy state was recorded'
        exit 0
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
    if ($vpsPrepPs) { Stop-VpsPrepRunspace }
    if ($remoteNeedsCleanup -and -not $PlanOnly -and $remoteStageRoot -match '^/tmp/mixdog-relay-dev-stage-[0-9]{8}T[0-9]{6}Z-[0-9a-f]{8}$') {
        & ssh -o BatchMode=yes -o ConnectTimeout=10 $SshHost `
            "rm -rf -- '$remoteStageRoot'" 2>$null
    }
    if ($localArchive) { Remove-Item -LiteralPath $localArchive -Force -ErrorAction SilentlyContinue }
    if ($deployPlanPath) { Remove-Item -LiteralPath $deployPlanPath -Force -ErrorAction SilentlyContinue }
    Stop-EarlyCoreProcess $earlyCoreBuild
    if ($snapshotRoot -and -not $snapshotHandedOff) {
        Step 'removing the frozen snapshot worktree'
        try {
            & $pwshExe -NoLogo -NoProfile -ExecutionPolicy Bypass -File $snapshotScript -RemoveSnapshotPath $snapshotRoot
        }
        catch { Write-Debug "frozen snapshot not removed: $_" }
    }
    if ($snapshotInfoPath) { Remove-Item -LiteralPath $snapshotInfoPath -Force -ErrorAction SilentlyContinue }
}
