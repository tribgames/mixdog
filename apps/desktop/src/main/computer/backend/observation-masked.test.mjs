import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { promisify } from 'node:util';
import { loadComputerSource } from './native-assets.ts';

const windows = { skip: process.platform !== 'win32' && 'Windows only', timeout: 30000 };

// Test-RecordMasked against mocked records: no window or accessibility tree needed.
const SCRIPT = `
$ErrorActionPreference = 'Stop'
$tokens = $null; $errors = $null
$ast = [Management.Automation.Language.Parser]::ParseFile((Join-Path $env:FIXTURE_DIRECTORY 'observation.ps1'), [ref]$tokens, [ref]$errors)
$node = $ast.Find({ param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -eq 'Test-RecordMasked' }, $true)
. ([scriptblock]::Create($node.Extent.Text.Replace('function ', 'function global:')))
function New-Msaa([string]$state) {
  $msaa = [pscustomobject]@{}
  $msaa | Add-Member -MemberType ScriptMethod -Name IsProtected -Value $(
    if ($state -eq 'unreadable') { { throw 'state unreadable' } }
    elseif ($state -eq 'protected') { { return $true } }
    else { { return $false } })
  return @{ Kind = 'msaa'; Msaa = $msaa }
}
function New-Uia([bool]$password) {
  return @{ Kind = 'uia'; Element = [pscustomobject]@{ Current = [pscustomobject]@{ IsPassword = $password; NativeWindowHandle = 0 } } }
}
@{
  msaaPlainBox = (Test-RecordMasked (New-Msaa 'plain'))
  msaaProtected = (Test-RecordMasked (New-Msaa 'protected'))
  msaaUnreadable = (Test-RecordMasked (New-Msaa 'unreadable'))
  uiaPassword = (Test-RecordMasked (New-Uia $true))
  uiaPlain = (Test-RecordMasked (New-Uia $false))
} | ConvertTo-Json -Compress
`;

test('an element is classified as a password by its own state, MSAA records included', windows, async () => {
  const directory = await mkdtemp(join(tmpdir(), 'mixdog-masked-'));
  try {
    await writeFile(join(directory, 'observation.ps1'), loadComputerSource('observation.ps1'));
    await writeFile(join(directory, 'test.ps1'), SCRIPT);
    const { stdout } = await promisify(execFile)(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-File', join(directory, 'test.ps1')],
      { timeout: 25000, windowsHide: true, env: { ...process.env, FIXTURE_DIRECTORY: directory } }
    );
    assert.deepEqual(JSON.parse(stdout.trim()), {
      msaaPlainBox: false,
      msaaProtected: true,
      msaaUnreadable: true,
      uiaPassword: true,
      uiaPlain: false,
    });
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('the MSAA node answers whether its own state is protected, unreadable counting as protected', () => {
  const source = loadComputerSource('MixMsaa.cs');
  assert.match(source, /public bool IsProtected\(\)[\s\S]*0x20000000u[\s\S]*catch \{ return true; \}/);
});

test('Get-ElementObservation normalizes COM VARIANT_BOOL IsSelected (-1/0) to true/false', windows, async () => {
  const directory = await mkdtemp(join(tmpdir(), 'mixdog-selected-bool-'));
  try {
    await writeFile(join(directory, 'observation.ps1'), loadComputerSource('observation.ps1'));
    await writeFile(
      join(directory, 'test.ps1'),
      `
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$AE = [System.Windows.Automation.AutomationElement]
. (Join-Path $env:FIXTURE_DIRECTORY 'observation.ps1')
function New-Selectable([object]$rawSelected) {
  $el = [pscustomobject]@{
    Cached = [pscustomobject]@{
      Name = 'Tab'; AutomationId = ''; AcceleratorKey = ''; AccessKey = ''
    }
  }
  $el | Add-Member ScriptMethod GetCachedPropertyValue {
    param($property, $ignoreDefault)
    if ($property.Id -eq [System.Windows.Automation.SelectionItemPattern]::IsSelectedProperty.Id) { return $rawSelected }
    if ($property.Id -eq $AE::IsSelectionItemPatternAvailableProperty.Id) { return $true }
    return $AE::NotSupported
  }.GetNewClosure()
  return $el
}
$selectedTrue = Get-ElementObservation (New-Selectable ([int]-1))
$selectedFalse = Get-ElementObservation (New-Selectable ([int]0))
@{
  trueSelected = $selectedTrue.Selected
  trueState = (Format-StructuredObservationState $selectedTrue 'uia')
  falseSelected = $selectedFalse.Selected
  falseState = (Format-StructuredObservationState $selectedFalse 'uia')
} | ConvertTo-Json -Compress
`
    );
    const { stdout } = await promisify(execFile)(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-File', join(directory, 'test.ps1')],
      { timeout: 25000, windowsHide: true, env: { ...process.env, FIXTURE_DIRECTORY: directory } }
    );
    assert.deepEqual(JSON.parse(stdout.trim()), {
      trueSelected: 'true',
      trueState: 'selected=true',
      falseSelected: 'false',
      falseState: 'selected=false',
    });
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('Snapshot-Window omits MSAA skipped warning when UIA already returned bounded elements', windows, async () => {
  const directory = await mkdtemp(join(tmpdir(), 'mixdog-msaa-warn-'));
  try {
    await writeFile(join(directory, 'observation.ps1'), loadComputerSource('observation.ps1'));
    await writeFile(
      join(directory, 'test.ps1'),
      `
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, WindowsBase
$AE = [System.Windows.Automation.AutomationElement]
$TS = [System.Windows.Automation.TreeScope]
. (Join-Path $env:FIXTURE_DIRECTORY 'observation.ps1')
function Resolve-WindowInfo($w, $id) {
  return @{ Id = 'hwnd:0x1'; Handle = [IntPtr]1; Title = 'Browser'; ClassName = 'Chrome_WidgetWin_1'; X = 0; Y = 0; Width = 800; Height = 600 }
}
function Assert-AccessibleIntegrity($info) {}
$script:Session = @{ Generation = 0; Map = @{}; Continuation = $null }
function Get-CurrentSession { return $script:Session }
function Set-ElRef($state, $ref, $el, $id, $gen) {}
$script:MockElements = @()
$win = [pscustomobject]@{}
$win | Add-Member ScriptMethod FindAll { return ,$script:MockElements }
function Find-Window($w, $id) { return $win }
$btn = [pscustomobject]@{
  Cached = [pscustomobject]@{
    Name = 'Go'; AutomationId = ''; AcceleratorKey = ''; AccessKey = ''
    ControlType = [System.Windows.Automation.ControlType]::Button
    BoundingRectangle = (New-Object System.Windows.Rect 10, 10, 80, 30)
    IsEnabled = $true; IsOffscreen = $false
  }
}
$btn | Add-Member ScriptMethod GetCachedPropertyValue { return $AE::NotSupported }
$script:MockElements = @($btn)
$withElements = Snapshot-Window @{ window_id = 'hwnd:0x1'; bounded = $true; max_elements = 40 }
$script:MockElements = @()
$emptyElements = Snapshot-Window @{ window_id = 'hwnd:0x1'; bounded = $true; max_elements = 40 }
@{ withText = $withElements.text; emptyText = $emptyElements.text } | ConvertTo-Json -Compress
`
    );
    const { stdout } = await promisify(execFile)(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-File', join(directory, 'test.ps1')],
      { timeout: 25000, windowsHide: true, env: { ...process.env, FIXTURE_DIRECTORY: directory } }
    );
    const { withText, emptyText } = JSON.parse(stdout.trim());
    assert.doesNotMatch(withText, /Warning: MSAA enrichment skipped/);
    assert.match(emptyText, /Warning: MSAA enrichment skipped: Chromium capture will use pixels or OCR/);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('input helper errors cite window operation=focus instead of focus_window', windows, async () => {
  const directory = await mkdtemp(join(tmpdir(), 'mixdog-focus-msg-'));
  try {
    await writeFile(join(directory, 'input-target.ps1'), loadComputerSource('input-target.ps1'));
    await writeFile(join(directory, 'runtime-typing.ps1'), loadComputerSource('runtime-typing.ps1'));
    await writeFile(
      join(directory, 'test.ps1'),
      `
$ErrorActionPreference = 'Stop'
Add-Type @'
public static class MixWin32 {
  public static System.IntPtr Foreground() { return (System.IntPtr)99; }
  public static bool IsWindowHandle(System.IntPtr h) { return false; }
}
'@
. (Join-Path $env:FIXTURE_DIRECTORY 'input-target.ps1')
. (Join-Path $env:FIXTURE_DIRECTORY 'runtime-typing.ps1')
function New-ActionResult($a, $p, $e, $v, $t, $c, $d, $w) { return @{ text = $t; code = $c } }
$script:LastFocus = [IntPtr]::Zero
function Get-CurrentSession { return @{ LastFocus = $script:LastFocus } }
$errors = New-Object System.Collections.ArrayList
foreach ($call in @(
  { Assert-InputTarget ([IntPtr]1) 'click' },
  { $script:LastFocus = [IntPtr]1; Assert-InputTarget ([IntPtr]1) 'click' },
  { $script:LastFocus = [IntPtr]99; Assert-InputTarget ([IntPtr]2) 'click' },
  { $script:LastFocus = [IntPtr]::Zero; Assert-TypingTarget },
  { $script:LastFocus = [IntPtr]1; Assert-TypingTarget }
)) {
  try { & $call } catch { [void]$errors.Add($_.Exception.Message) }
}
$script:LastFocus = [IntPtr]::Zero
$script:MaximumForegroundTextCharacters = 2000
[void]$errors.Add((Do-Key @{ delivery = 'foreground' }).text)
[void]$errors.Add((Do-Type @{ delivery = 'foreground'; text = 'a' }).text)
@($errors) | ConvertTo-Json -Compress
`
    );
    const { stdout } = await promisify(execFile)(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-File', join(directory, 'test.ps1')],
      { timeout: 25000, windowsHide: true, env: { ...process.env, FIXTURE_DIRECTORY: directory } }
    );
    const messages = JSON.parse(stdout.trim());
    assert.equal(messages.length, 7);
    for (const message of messages) {
      assert.match(message, /window operation=focus/, message);
      assert.doesNotMatch(message, /focus_window/, message);
    }
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
