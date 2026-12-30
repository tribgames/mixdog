<#
  What keeps a local deploy from installing what it cannot vouch for, dot-sourced by dev-fast-snapshot.ps1,
  dev-update-windows.ps1, deploy-core-build.ps1 and deploy-core-prebuild.ps1:
  - claims: one deploy at a time per install, and a snapshot no other deploy sweeps while its deploy runs. A claim
    file names its deploy and the processes holding it (pid and start time, so a later process reusing a pid is no
    holder); it is free once none of them runs, so a killed deploy blocks nothing.
  - the swap journal: what a swap moved aside, written before each move, so the next deploy reverts a swap that power
    loss, a kill or -NoLaunch left unproven, and finishes the retirement of a generation already proven.
  - a snapshot capture that names the instant it stands for and any path that changed while it was read.
  - the one core build: the gate it goes through, and the lock on its worktree.
#>

function Resolve-CargoGate {
    if ($env:MIXDOG_CARGO_GATE) { return $env:MIXDOG_CARGO_GATE }
    # A build drive apart from the system drive comes first.
    foreach ($drive in ([IO.DriveInfo]::GetDrives() | Where-Object DriveType -eq 'Fixed' | ForEach-Object Name | Sort-Object -Descending)) {
        $candidate = Join-Path $drive 'mixdog-build\tools\cargo-gate.ps1'
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    return ''
}

# Whether the gate can build ahead of a deploy: one that does not read both would run the build in an agent's slot at normal
# priority and never hear that a deploy wants the worktree.
function Test-GateBuildsAhead {
    param([string]$Gate)
    if (-not $Gate -or -not (Test-Path -LiteralPath $Gate -PathType Leaf)) { return $false }
    $text = [IO.File]::ReadAllText($Gate)
    return $text.Contains('$env:MIXDOG_GATE_PREBUILD') -and $text.Contains('$env:MIXDOG_GATE_STOP_EVENT')
}

# The mutex on the core build's worktree; with `-stop` behind it, the event that tells a build ahead to give it up. Another
# build root is another worktree, so it has its own.
function Get-CoreBuildLockName {
    $name = 'Local\mixdog-deploy-core-build'
    if ($env:MIXDOG_DEPLOY_BUILD_ROOT) { $name += '-' + ($env:MIXDOG_DEPLOY_BUILD_ROOT.ToLowerInvariant() -replace '[^a-z0-9]+', '-') }
    return $name
}

# Parses field 22 (starttime ticks since boot) of Linux `/proc/<pid>/stat`; null for dead/zombie or malformed entries.
function Get-LinuxStatStartTicks {
    param([string]$Stat)
    if (-not $Stat) { return $null }
    $rparen = $Stat.LastIndexOf(')')
    if ($rparen -lt 0) { return $null }
    $fields = $Stat.Substring($rparen + 1).Split([char[]]@(' ', "`t", "`r", "`n"), [StringSplitOptions]::RemoveEmptyEntries)
    if ($fields.Length -le 19 -or $fields[0] -cin @('Z', 'X', 'x') -or $fields[19] -notmatch '^\d+$') { return $null }
    return $fields[19]
}

function Get-LinuxProcStatBtime {
    param([string]$ProcStat)
    if (-not $ProcStat) { return $null }
    if ($ProcStat -match '(?m)^btime\s+(\d+)\b') { return $Matches[1] }
    return $null
}

function Format-LinuxProcessStarted {
    param([string]$Ticks, [string]$BootId, [string]$Btime = '')
    if (-not $Ticks) { return $null }
    if ($BootId -and $BootId.Trim()) { return "boot:$($BootId.Trim()):ticks:$Ticks" }
    if ($Btime -and $Btime.Trim()) { return "btime:$($Btime.Trim()):ticks:$Ticks" }
    return $null
}

# Compares a legacy ISO-8601 start timestamp against a live process's .NET StartTime on Linux,
# tolerating the sub-second to ~1s boot-time drift .NET exhibits across pwsh invocations.
function Test-DeployLegacyStartMatch {
    param([string]$Recorded, [DateTime]$ActualUtc)
    if (-not $Recorded -or $Recorded.StartsWith('boot:') -or $Recorded.StartsWith('btime:') -or $Recorded.StartsWith('ticks:')) { return $false }
    $parsed = [DateTimeOffset]::MinValue
    if (-not [DateTimeOffset]::TryParse($Recorded, [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::RoundtripKind, [ref]$parsed)) {
        return $false
    }
    return ([Math]::Abs(($ActualUtc.ToUniversalTime() - $parsed.UtcDateTime).TotalSeconds) -le 2.0)
}

function Get-DeployProcessIdentity {
    param([int]$Id)
    # On Linux, .NET Process.StartTime adds /proc/<pid>/stat ticks to a per-process coarse boot-time estimate that
    # drifts by milliseconds across separate pwsh invocations; combine kernel boot_id (or /proc/stat btime) + immutable
    # starttime ticks instead. Never emit bare ticks without a boot discriminator.
    if (Get-Variable -Name IsLinux -ValueOnly -ErrorAction SilentlyContinue) {
        $statPath = "/proc/$Id/stat"
        if (-not (Test-Path -LiteralPath $statPath -PathType Leaf)) { return $null }
        try {
            $ticks = Get-LinuxStatStartTicks ([IO.File]::ReadAllText($statPath))
            if (-not $ticks) { return $null }
            $bootId = ''
            $bootPath = '/proc/sys/kernel/random/boot_id'
            if (Test-Path -LiteralPath $bootPath -PathType Leaf) {
                $bootId = [IO.File]::ReadAllText($bootPath).Trim()
            }
            $btime = ''
            if (-not $bootId -and (Test-Path -LiteralPath '/proc/stat' -PathType Leaf)) {
                $btime = [string](Get-LinuxProcStatBtime ([IO.File]::ReadAllText('/proc/stat')))
            }
            $started = Format-LinuxProcessStarted $ticks $bootId $btime
            if ($started) { return [pscustomobject]@{ pid = $Id; started = $started } }
        }
        catch { return $null }
    }
    $process = Get-Process -Id $Id -ErrorAction SilentlyContinue
    if (-not $process) { return $null }
    try { return [pscustomobject]@{ pid = $Id; started = $process.StartTime.ToUniversalTime().ToString('o') } }
    catch { return $null }
}

function Test-DeployHolderAlive {
    param($Holder)
    if (-not $Holder) { return $false }
    $pidInt = [int]$Holder.pid
    $now = Get-DeployProcessIdentity $pidInt
    if (-not $now) { return $false }
    # PowerShell 7's ConvertFrom-Json reads an ISO time as a DateTime; Windows PowerShell keeps the text.
    $recorded = $Holder.started
    if ($recorded -is [datetime]) { $recorded = $recorded.ToUniversalTime().ToString('o') }
    $recordedText = [string]$recorded
    if ($now.started -eq $recordedText) { return $true }
    # Upgrade compatibility on Linux: a live claim written by the previous version holds an ISO timestamp.
    if ((Get-Variable -Name IsLinux -ValueOnly -ErrorAction SilentlyContinue) -and -not $recordedText.StartsWith('boot:') -and -not $recordedText.StartsWith('btime:') -and -not $recordedText.StartsWith('ticks:')) {
        $process = Get-Process -Id $pidInt -ErrorAction SilentlyContinue
        if (-not $process) { return $false }
        try { return (Test-DeployLegacyStartMatch $recordedText $process.StartTime.ToUniversalTime()) }
        catch { return $false }
    }
    return $false
}

function Read-DeployRecord {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $null }
    # Written as UTF-8 (Write-DeployRecord); Windows PowerShell reads a file without a BOM in the legacy code page.
    try { return (Get-Content -LiteralPath $Path -Raw -Encoding UTF8 | ConvertFrom-Json) } catch { return $null }
}

# Written beside -Path, forced to disk, then renamed over it in one step: a reader, or the next deploy after a power loss,
# finds the previous file or this one whole. (Move-Item -Force deletes the old file first, leaving a moment with neither.)
function Write-DeployFile {
    param([string]$Path, [byte[]]$Bytes)
    $staging = "$Path.$PID.tmp"
    $stream = [IO.FileStream]::new($staging, [IO.FileMode]::Create, [IO.FileAccess]::Write, [IO.FileShare]::None)
    try {
        $stream.Write($Bytes, 0, $Bytes.Length)
        $stream.Flush($true)
    }
    finally { $stream.Dispose() }
    # [NullString]: a plain $null reaches a .NET string parameter as '' (a backup path, refused).
    if ([IO.File]::Exists($Path)) { [IO.File]::Replace($staging, $Path, [NullString]::Value) }
    else { [IO.File]::Move($staging, $Path) }
}

function Write-DeployRecord {
    param([string]$Path, $Record)
    Write-DeployFile $Path ([Text.UTF8Encoding]::new($false).GetBytes(($Record | ConvertTo-Json -Depth 6)))
}

# Reading and rewriting a claim happens under a mutex named after its file: two deploys never both find it free.
function Use-DeployClaimMutex {
    param([string]$Path, [scriptblock]$Body)
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $digest = [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($Path.ToLowerInvariant())))
    }
    finally { $sha.Dispose() }
    $mutex = [Threading.Mutex]::new($false, 'Local\mixdog-deploy-claim-' + $digest.Replace('-', '').Substring(0, 16))
    $owned = $false
    try {
        try { $owned = $mutex.WaitOne() } catch [Threading.AbandonedMutexException] { $owned = $true }
        & $Body
    }
    finally {
        if ($owned) { $mutex.ReleaseMutex() }
        $mutex.Dispose()
    }
}

function Get-LiveDeployHolders {
    param($Record)
    if (-not $Record) { return @() }
    return @(@($Record.holders) | Where-Object { Test-DeployHolderAlive $_ })
}

# Claims -Path for -DeployId, held by -HolderPid besides the claim's live holders of the same deploy (the worker joins
# the front process this way). Refused, naming the holder, while another deploy's holder runs.
function Enter-DeployClaim {
    param([string]$Path, [string]$DeployId, [int]$HolderPid = $PID, [string]$What = 'this install')
    Use-DeployClaimMutex $Path {
        $held = Read-DeployRecord $Path
        $live = @(Get-LiveDeployHolders $held)
        $same = $held -and [string]$held.deployId -eq $DeployId
        if ($held -and -not $same -and $live.Count) {
            throw "Another deploy ($($held.deployId), since $($held.acquiredAt), pid $(($live | ForEach-Object { $_.pid }) -join ', ')) holds $What; it must end first."
        }
        $me = Get-DeployProcessIdentity $HolderPid
        if (-not $me) { throw "Process $HolderPid is not running, so it cannot hold the deploy claim on $What." }
        $holders = @(@(if ($same) { $live }) | Where-Object { [int]$_.pid -ne $HolderPid }) + @($me)
        Write-DeployRecord $Path ([ordered]@{
                deployId   = $DeployId
                acquiredAt = $(if ($same) { [string]$held.acquiredAt } else { [DateTime]::UtcNow.ToString('o') })
                holders    = $holders
            })
    }
}

# -HolderPid lets go of -Path; the claim ends with its last live holder.
function Exit-DeployClaim {
    param([string]$Path, [string]$DeployId, [int]$HolderPid = $PID)
    Use-DeployClaimMutex $Path {
        $held = Read-DeployRecord $Path
        if (-not $held -or [string]$held.deployId -ne $DeployId) { return }
        $rest = @(Get-LiveDeployHolders $held | Where-Object { [int]$_.pid -ne $HolderPid })
        if ($rest.Count) {
            $held.holders = $rest
            Write-DeployRecord $Path $held
        }
        else { Remove-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue }
    }
}

function Test-DeployClaimLive {
    param([string]$Path)
    return (@(Get-LiveDeployHolders (Read-DeployRecord $Path)).Count -gt 0)
}

function Get-InstallClaimPath {
    param([string]$InstallDir)
    return ([IO.Path]::GetFullPath($InstallDir).TrimEnd('\', '/') + '.deploy-lock.json')
}

function Get-DeployJournalPath {
    param([string]$InstallDir)
    return ([IO.Path]::GetFullPath($InstallDir).TrimEnd('\', '/') + '.deploy-journal.json')
}

# The journal of a swap: each entry is an installed path, where it was (or is about to be) moved aside, and whether the
# install had it. `swapping` while moves run; `unverified` once the new generation is in place but not proven serving;
# `committed` once it is proven, from before its state is recorded until the last backup is gone.
function Write-DeployJournal {
    param(
        [string]$InstallDir,
        [string]$DeployId,
        [string]$Phase,
        [object[]]$Entries,
        [string]$ExpectCore = '',
        [string]$PlanPath = ''
    )
    Write-DeployRecord (Get-DeployJournalPath $InstallDir) ([ordered]@{
            deployId   = $DeployId
            phase      = $Phase
            expectCore = $ExpectCore
            plan       = $PlanPath
            at         = [DateTime]::UtcNow.ToString('o')
            entries    = @(foreach ($entry in @($Entries)) {
                    [ordered]@{ installed = [string]$entry.Installed; backup = [string]$entry.Backup; hadInstalled = [bool]$entry.HadInstalled }
                })
        })
}

# Puts back what a swap moved aside, last move first: an entry whose backup exists replaces what the swap installed; an
# entry the install did not have is removed; an entry not yet moved is the previous generation already. -Move moves
# one path (a retrying mover where a closing process may still hold a file).
function Undo-DeploySwap {
    param([object[]]$Entries, [scriptblock]$Move = { param($From, $To) Move-Item -LiteralPath $From -Destination $To })
    $ordered = @($Entries)
    [array]::Reverse($ordered)
    foreach ($entry in $ordered) {
        $installed = [string]$entry.installed
        $backup = [string]$entry.backup
        if ($backup -and (Test-Path -LiteralPath $backup)) {
            if (Test-Path -LiteralPath $installed) { Remove-Item -LiteralPath $installed -Recurse -Force }
            & $Move $backup $installed
        }
        elseif (-not [bool]$entry.hadInstalled -and (Test-Path -LiteralPath $installed)) {
            Remove-Item -LiteralPath $installed -Recurse -Force
        }
    }
}

function Clear-DeployJournal {
    param([string]$InstallDir)
    $journal = Get-DeployJournalPath $InstallDir
    Remove-Item -LiteralPath $journal, "$journal.plan.json" -Force -ErrorAction SilentlyContinue
}

# Installs a generation entry by entry: each entry (Installed, Backup, and what -Install reads) is journaled, then the
# installed path moved aside to Backup when the install has it, then -Install puts the new one in its place. -Done
# receives the journaled entries as they are written, so a caller whose swap failed undoes exactly those. Refused while
# another swap's journal is left: written over, the backups only it records would be lost (Resume-DeploySwap ends it).
function Invoke-DeploySwap {
    param(
        [string]$InstallDir,
        [string]$DeployId,
        [object[]]$Entries,
        [scriptblock]$Install,
        [Collections.Generic.List[object]]$Done,
        [scriptblock]$Move = { param($From, $To) Move-Item -LiteralPath $From -Destination $To }
    )
    $journal = Get-DeployJournalPath $InstallDir
    if (Test-Path -LiteralPath $journal -PathType Leaf) {
        throw "The deploy $((Read-DeployRecord $journal).deployId) left a swap of $InstallDir unresolved ($journal); it is ended before another swap starts. Nothing was moved."
    }
    foreach ($entry in @($Entries)) {
        $had = Test-Path -LiteralPath $entry.Installed
        $Done.Add([pscustomobject]@{ Installed = $entry.Installed; Backup = $entry.Backup; HadInstalled = $had })
        Write-DeployJournal -InstallDir $InstallDir -DeployId $DeployId -Phase 'swapping' -Entries $Done
        if ($had) { & $Move $entry.Installed $entry.Backup }
        & $Install $entry
    }
    # A copy or a move leaves the new bytes in the cache. Forced to disk here, before the app runs them (a running
    # program cannot be opened for writing) and so before any later phase vouches for them: a power loss after
    # `committed` would otherwise keep the journal, lose the bytes, and the backups would go.
    foreach ($entry in $Done) { Sync-DeployPath $entry.Installed }
}

# Forces the file -Path, or every file under the folder -Path, to disk (FlushFileBuffers wants a handle open for writing).
function Sync-DeployPath {
    param([string]$Path)
    $files = if (Test-Path -LiteralPath $Path -PathType Container) { @(Get-ChildItem -LiteralPath $Path -Recurse -File -Force) }
    else { @(Get-Item -LiteralPath $Path -Force) }
    foreach ($file in $files) {
        $stream = [IO.FileStream]::new($file.FullName, [IO.FileMode]::Open, [IO.FileAccess]::Write, [IO.FileShare]'ReadWrite, Delete')
        try { $stream.Flush($true) }
        finally { $stream.Dispose() }
    }
}

# Retires the previous generation once the new one is proven. The journal turns `committed`, naming a copy of the plan
# that records the new generation, before -Commit records it and before any backup goes: from then on an interruption
# is finished by the next deploy (Resume-DeploySwap), never undone over backups already deleted.
function Complete-DeploySwap {
    param([string]$InstallDir, [string]$DeployId, [object[]]$Entries, [string]$PlanPath, [scriptblock]$Commit)
    $plan = "$(Get-DeployJournalPath $InstallDir).plan.json"
    if ([IO.Path]::GetFullPath($PlanPath) -ne [IO.Path]::GetFullPath($plan)) {
        Write-DeployFile $plan ([IO.File]::ReadAllBytes($PlanPath))
    }
    Write-DeployJournal -InstallDir $InstallDir -DeployId $DeployId -Phase 'committed' -Entries $Entries -PlanPath $plan
    [void](Resume-DeploySwap -InstallDir $InstallDir -Commit $Commit)
}

# Ends what a journal left, so the install is one whole generation: `committed` is recorded (-Commit, given the plan
# copy) and its backups removed; any other phase is put back (Undo-DeploySwap). The journal goes last. Returns the phase
# found, '' when there was no journal.
function Resume-DeploySwap {
    param(
        [string]$InstallDir,
        [scriptblock]$Commit,
        [scriptblock]$Move = { param($From, $To) Move-Item -LiteralPath $From -Destination $To }
    )
    $journal = Read-DeployRecord (Get-DeployJournalPath $InstallDir)
    if (-not $journal) { return '' }
    $phase = [string]$journal.phase
    $backups = @(@($journal.entries) | ForEach-Object { [string]$_.backup } | Where-Object { $_ })
    if ($phase -eq 'committed') {
        & $Commit ([string]$journal.plan)
        foreach ($backup in $backups) {
            if (Test-Path -LiteralPath $backup) { Remove-Item -LiteralPath $backup -Recurse -Force }
        }
    }
    else { Undo-DeploySwap -Entries @($journal.entries) -Move $Move }
    foreach ($folder in @($backups | ForEach-Object { Split-Path -Parent $_ } | Sort-Object -Unique)) {
        if ((Test-Path -LiteralPath $folder) -and -not @(Get-ChildItem -LiteralPath $folder -Force).Count) {
            Remove-Item -LiteralPath $folder -Force
        }
    }
    Clear-DeployJournal $InstallDir
    return $phase
}

# Throws unless -Commit holds all that the upstream of the branch checked out in -Root has, fetched now. Work branches
# are never pushed, so one without an upstream has no release commits to be behind.
function Assert-UpstreamIncluded {
    param([string]$Root, [string]$Commit)
    $git = {
        $output = & git -C $Root @args
        if ($LASTEXITCODE -ne 0) { throw "git $($args[0]) failed (exit $LASTEXITCODE) in $Root; cannot confirm the deploy includes the latest release commits." }
        $output
    }
    # Fails on a detached HEAD, which has no upstream to ask about.
    $branch = & $git symbolic-ref -q HEAD
    $upstream = & $git for-each-ref '--format=%(upstream)' $branch
    if (-not $upstream) {
        Write-Host 'the current branch has no upstream; skipping the check for newer release commits'
        return
    }
    & $git fetch --quiet
    $behind = [int](& $git rev-list --count "$Commit..$upstream")
    if ($behind -gt 0) {
        throw "The deploy is $behind commit(s) behind its upstream. Pull them first: release commits carry the version and runtime manifest updates."
    }
}

# The tree of -Paths as the working tree holds them, staged into the index at $env:GIT_INDEX_FILE, and the instant it
# stands for. A deploy that is not elevated has no filesystem snapshot (VSS needs an administrator), so a capture is a
# series of file reads, and an edit landing between two of them would join two halves of a multi-file edit. After the
# read, the paths whose files differ from what git recorded reading (size and write time, or content where those cannot
# tell; files created since) are read again, and the check repeated once. A check that finds nothing proves every file
# held its captured version from the end of the last read (At) until the check. A path still changing then keeps its
# last-read version and is named in InFlight: the only paths whose version may not be the one the working tree held at
# At. -AfterRead runs after each read (a test's edit lands there).
function Get-SnapshotTree {
    param([string[]]$Paths, [scriptblock]$AfterRead = $null)
    $read = {
        & git -c core.safecrlf=false add -A -- @Paths | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "git add exited with $LASTEXITCODE" }
        [DateTime]::UtcNow
    }
    $changed = {
        $differ = @(& git -c core.quotePath=false diff-files --name-only -z -- @Paths)
        if ($LASTEXITCODE -ne 0) { throw "git diff-files exited with $LASTEXITCODE" }
        $created = @(& git -c core.quotePath=false ls-files --others --exclude-standard -z -- @Paths)
        if ($LASTEXITCODE -ne 0) { throw "git ls-files exited with $LASTEXITCODE" }
        ((@($differ) + @($created)) -join "`0").Split([char]0, [StringSplitOptions]::RemoveEmptyEntries) | Sort-Object -Unique
    }
    $at = & $read
    if ($AfterRead) { & $AfterRead 1 }
    $reread = @(& $changed)
    $inFlight = @()
    if ($reread.Count) {
        $at = & $read
        if ($AfterRead) { & $AfterRead 2 }
        $inFlight = @(& $changed)
    }
    $tree = (& git write-tree).Trim()
    if ($LASTEXITCODE -ne 0) { throw "git write-tree exited with $LASTEXITCODE" }
    return [pscustomobject]@{ Tree = $tree; At = $at; Reread = $reread; InFlight = $inFlight }
}

# What a capture (Get-SnapshotTree) reports: Record, for the receipt, names its instant and every path read again or
# still changing; InFlight, for the console, the first -Shown of those still changing and how many more there are.
function Get-SnapshotCaptureReport {
    param($Capture, [int]$Shown = 20)
    $inFlight = @($Capture.InFlight)
    $more = $inFlight.Count - $Shown
    return [pscustomobject]@{
        Record   = [ordered]@{ at = $Capture.At.ToString('o'); reread = @($Capture.Reread); inFlight = $inFlight }
        InFlight = (@($inFlight | Select-Object -First $Shown) -join ', ') + $(if ($more -gt 0) { " and $more more (all in the receipt)" })
    }
}
