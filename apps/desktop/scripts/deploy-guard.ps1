<#
  What keeps a local deploy from installing what it cannot vouch for, dot-sourced by dev-fast-snapshot.ps1 and
  dev-update-windows.ps1:
  - claims: one deploy at a time per install, and a snapshot no other deploy sweeps while its deploy runs. A claim
    file names its deploy and the processes holding it (pid and start time, so a later process reusing a pid is no
    holder); it is free once none of them runs, so a killed deploy blocks nothing.
  - the swap journal: what a swap moved aside, written before each move, so the next deploy reverts a swap that power
    loss, a kill or -NoLaunch left unproven, and finishes the retirement of a generation already proven.
  - a snapshot capture that names the instant it stands for and any path that changed while it was read.
#>

function Get-DeployProcessIdentity {
    param([int]$Id)
    $process = Get-Process -Id $Id -ErrorAction SilentlyContinue
    if (-not $process) { return $null }
    try { return [pscustomobject]@{ pid = $Id; started = $process.StartTime.ToUniversalTime().ToString('o') } }
    catch { return $null }
}

function Test-DeployHolderAlive {
    param($Holder)
    if (-not $Holder) { return $false }
    $now = Get-DeployProcessIdentity ([int]$Holder.pid)
    # PowerShell 7's ConvertFrom-Json reads an ISO time as a DateTime; Windows PowerShell keeps the text.
    $recorded = $Holder.started
    if ($recorded -is [datetime]) { $recorded = $recorded.ToUniversalTime().ToString('o') }
    return [bool]($now -and $now.started -eq [string]$recorded)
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
    return ([IO.Path]::GetFullPath($InstallDir).TrimEnd('\') + '.deploy-lock.json')
}

function Get-DeployJournalPath {
    param([string]$InstallDir)
    return ([IO.Path]::GetFullPath($InstallDir).TrimEnd('\') + '.deploy-journal.json')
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
