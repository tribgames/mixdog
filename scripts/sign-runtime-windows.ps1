# sign-runtime-windows.ps1 - Isolated signing boundary for Windows PostgreSQL +
# pgvector runtime. Never runs any binary from the runtime tree.
# Modes: Prepare (validate staged dir, isolate lib/vector.dll),
#        Pack (verify signed vector.dll, place back, pack archive + sha256),
#        Verify (verify Authenticode signature of a staged/extracted vector.dll).
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('Prepare', 'Pack', 'Verify')]
    [string]$Mode,
    [string]$StageDir = '',
    [string]$TargetDir = '',
    [string]$OutputDir = '',
    [string]$FilePath = '',
    [string]$TargetOs = 'win32',
    [string]$TargetArch = 'x64',
    [string]$PgVersion = '16.4',
    [string]$PgVectorVersion = '0.8.2',
    [string]$ExpectedSubject = 'CN=TRIBGAMES, O=TRIBGAMES, L="Suji-gu, Yongin-si", S=Gyeonggi, C=KR',
    [string]$ExpectedProfileEku = '1.3.6.1.4.1.311.97.242221699.625311035.127201735.767223184'
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'lib\stage-postgres-runtime-windows.ps1')

$CodeSigningEku = '1.3.6.1.5.5.7.3.3'
$ArtifactSigningEkuPrefix = '1.3.6.1.4.1.311.97.'
$ArtifactSigningMarkerEku = '1.3.6.1.4.1.311.97.1.0'

function Resolve-RequiredPath {
    param(
        [Parameter(Mandatory = $true)][string]$Name,
        [AllowEmptyString()][string]$Value
    )
    if ([string]::IsNullOrWhiteSpace($Value)) {
        throw "Parameter -$Name is required for -Mode $Mode."
    }
    $full = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Value))
    $root = [IO.Path]::GetPathRoot($full)
    if ($root -and $full.TrimEnd('\', '/').Equals($root.TrimEnd('\', '/'), [StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing to operate on filesystem root for -${Name}: $full"
    }
    return $full
}

function Assert-PathSeparation {
    param([Parameter(Mandatory = $true)][string[]]$Paths)
    for ($i = 0; $i -lt $Paths.Count; $i++) {
        $a = $Paths[$i].TrimEnd('\', '/')
        for ($j = $i + 1; $j -lt $Paths.Count; $j++) {
            $b = $Paths[$j].TrimEnd('\', '/')
            if ($a.Equals($b, [StringComparison]::OrdinalIgnoreCase) -or
                $a.StartsWith("$b\", [StringComparison]::OrdinalIgnoreCase) -or
                $b.StartsWith("$a\", [StringComparison]::OrdinalIgnoreCase)) {
                throw "Paths must be disjoint: $a and $b"
            }
        }
    }
}

function Assert-NoReparsePoint {
    param([Parameter(Mandatory = $true)][string]$Path)
    $rootItem = Get-Item -LiteralPath $Path -Force
    if (($rootItem.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "Refusing reparse point: $Path"
    }
    if ($rootItem.PSIsContainer) {
        foreach ($item in @(Get-ChildItem -LiteralPath $Path -Recurse -Force)) {
            if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
                throw "Refusing reparse point: $($item.FullName)"
            }
        }
    }
}

function Assert-Pe32PlusX64Dll {
    param([Parameter(Mandatory = $true)][string]$Path)
    $info = Get-Item -LiteralPath $Path -Force
    if ($info.Length -lt 0x100 -or $info.Length -gt 80MB) {
        throw "Unexpected PE image size ($($info.Length) bytes): $Path"
    }
    $bytes = [IO.File]::ReadAllBytes($Path)
    if ([BitConverter]::ToUInt16($bytes, 0) -ne 0x5A4D) { throw "Invalid DOS header: $Path" }
    $pe = [BitConverter]::ToInt32($bytes, 0x3C)
    if ($pe -lt 0x40 -or ([int64]$pe + 26) -gt [int64]$bytes.Length) { throw "Invalid PE offset: $Path" }
    if ([BitConverter]::ToUInt32($bytes, $pe) -ne 0x00004550) { throw "Invalid PE signature: $Path" }
    if ([BitConverter]::ToUInt16($bytes, $pe + 4) -ne 0x8664) { throw "Expected x64 PE image: $Path" }
    if (([BitConverter]::ToUInt16($bytes, $pe + 22) -band 0x2000) -eq 0) { throw "Expected DLL PE image: $Path" }
    if ([BitConverter]::ToUInt16($bytes, $pe + 24) -ne 0x020B) { throw "Expected PE32+ image: $Path" }
}

function Assert-MixdogWindowsVectorSignature {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Subject,
        [Parameter(Mandatory = $true)][string]$ProfileEku
    )
    if ([string]::IsNullOrWhiteSpace($Subject)) { throw 'Expected signer subject must not be empty.' }
    if ($ProfileEku -ceq $ArtifactSigningMarkerEku -or
        -not ($ProfileEku -cmatch ('^' + [regex]::Escape($ArtifactSigningEkuPrefix) + '\d+(?:\.\d+)*$'))) {
        throw "Expected signer profile EKU '$ProfileEku' is not an Artifact Signing profile EKU."
    }
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { throw "File not found: $Path" }
    Assert-NoReparsePoint -Path $Path
    Assert-Pe32PlusX64Dll -Path $Path

    $sig = Get-AuthenticodeSignature -LiteralPath $Path
    if ($null -eq $sig) { throw "Get-AuthenticodeSignature returned no result for $Path." }
    if ([string]$sig.Status -cne 'Valid') { throw "$Path signature status is $($sig.Status): $($sig.StatusMessage)" }
    if ([string]$sig.SignatureType -cne 'Authenticode') { throw "$Path signature type is $($sig.SignatureType), expected Authenticode." }
    if ($null -eq $sig.SignerCertificate) { throw "$Path signature has no signer certificate." }
    if ($null -eq $sig.TimeStamperCertificate) { throw "$Path signature is missing an RFC 3161 timestamp." }
    if ($sig.SignerCertificate.Subject -cne $Subject) {
        throw "$Path signer subject '$($sig.SignerCertificate.Subject)' does not match expected '$Subject'."
    }
    $ekus = @(
        $sig.SignerCertificate.Extensions |
            Where-Object { $_ -is [System.Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension] } |
            ForEach-Object { $_.EnhancedKeyUsages } |
            ForEach-Object { $_.Value }
    )
    if ($ekus -cnotcontains $CodeSigningEku) { throw "$Path lacks Code Signing EKU $CodeSigningEku." }
    if ($ekus -cnotcontains $ProfileEku) { throw "$Path lacks pinned profile EKU $ProfileEku." }
    Write-Information "  PASS signature: $Path (subject=$($sig.SignerCertificate.Subject), profileEku=$ProfileEku)" -InformationAction Continue
}

if ($Mode -eq 'Verify') {
    $fullFile = Resolve-RequiredPath -Name 'FilePath' -Value $FilePath
    Assert-MixdogWindowsVectorSignature -Path $fullFile -Subject $ExpectedSubject -ProfileEku $ExpectedProfileEku
    return
}

$OutputName = "mixdog-runtime-${TargetOs}-${TargetArch}-pg${PgVersion}-pgvector${PgVectorVersion}.tar.gz"
$fullStage = Resolve-RequiredPath -Name 'StageDir' -Value $StageDir
$fullTarget = Resolve-RequiredPath -Name 'TargetDir' -Value $TargetDir
if (-not (Test-Path -LiteralPath $fullStage -PathType Container)) { throw "StageDir not found: $fullStage" }

if ($Mode -eq 'Prepare') {
    Assert-PathSeparation -Paths @($fullStage, $fullTarget)
    if ($fullTarget -match '[,;\r\n]') { throw "TargetDir must not contain delimiters or newlines: $fullTarget" }
    Assert-NoReparsePoint -Path $fullStage
    Assert-MixdogWindowsPgRuntime -RuntimeDir $fullStage -PgVectorVersion $PgVectorVersion
    $stageVector = Join-Path $fullStage 'lib\vector.dll'
    Assert-Pe32PlusX64Dll -Path $stageVector
    if (Test-Path -LiteralPath $fullTarget) { Remove-Item -Recurse -Force -LiteralPath $fullTarget }
    New-Item -ItemType Directory -Force -Path $fullTarget | Out-Null
    Copy-Item -LiteralPath $stageVector -Destination (Join-Path $fullTarget 'vector.dll') -Force
    Assert-NoReparsePoint -Path $fullTarget
    Write-Information "  PASS prepare: isolated lib/vector.dll into $fullTarget" -InformationAction Continue
    return
}

$fullOutput = Resolve-RequiredPath -Name 'OutputDir' -Value $OutputDir
Assert-PathSeparation -Paths @($fullStage, $fullTarget, $fullOutput)
if (-not (Test-Path -LiteralPath $fullTarget -PathType Container)) { throw "TargetDir not found: $fullTarget" }
Assert-NoReparsePoint -Path $fullStage
Assert-NoReparsePoint -Path $fullTarget
$targetEntries = @(Get-ChildItem -LiteralPath $fullTarget -Force)
if ($targetEntries.Count -ne 1 -or $targetEntries[0].PSIsContainer -or $targetEntries[0].Name -cne 'vector.dll') {
    throw "Unexpected contents in TargetDir (expected only vector.dll): [$((@($targetEntries | ForEach-Object Name)) -join ', ')]"
}
$targetVector = Join-Path $fullTarget 'vector.dll'
Assert-MixdogWindowsVectorSignature -Path $targetVector -Subject $ExpectedSubject -ProfileEku $ExpectedProfileEku
Copy-Item -LiteralPath $targetVector -Destination (Join-Path $fullStage 'lib\vector.dll') -Force
Assert-MixdogWindowsPgRuntime -RuntimeDir $fullStage -PgVectorVersion $PgVectorVersion
if (Test-Path -LiteralPath $fullOutput) { Remove-Item -Recurse -Force -LiteralPath $fullOutput }
$archive = Write-MixdogWindowsRuntimeArchive -RuntimeDir $fullStage -DistDir $fullOutput -OutputName $OutputName
Write-Information "  PASS pack: $($archive.ArchivePath) (sha256=$($archive.Sha256), $([math]::Round($archive.Bytes / 1MB, 1)) MiB)" -InformationAction Continue
