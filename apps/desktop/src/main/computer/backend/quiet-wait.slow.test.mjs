import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { promisify } from 'node:util';
import { loadComputerSource } from './native-assets.ts';

// Runs the real Wait-UntilQuiet / Get-QuietSample / Do-Wait with stubbed window
// data. It loads only the wait source and the Do-Wait function: no host, no
// window, no input.
async function runWaits(body, source = loadComputerSource('quiet-wait.ps1')) {
  const directory = await mkdtemp(join(tmpdir(), 'mixdog-quiet-wait-'));
  const path = join(directory, 'quiet-wait.ps1');
  try {
    await writeFile(path, `${source}\n${body}`);
    const { stdout } = await promisify(execFile)(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', path],
      { encoding: 'utf8', timeout: 60_000, windowsHide: true }
    );
    const line = stdout.split(/\r?\n/).find((value) => value.startsWith('@@QUIET@@'));
    assert.ok(line, `no result in: ${stdout}`);
    return JSON.parse(line.slice('@@QUIET@@'.length));
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
}

const STOPWATCH = '[System.Diagnostics.Stopwatch]::StartNew()';
/** The wait on the clock below, which moves only by its sleeps and what a sample says it cost: a slow machine cannot
 *  use up a cap. */
function onTestClock() {
  const source = loadComputerSource('quiet-wait.ps1');
  assert.ok(source.includes(STOPWATCH));
  return source.replace(STOPWATCH, '(New-QuietClock)');
}

// Replaces Start-QuietSleep to log each deadline the wait sleeps to and then
// wakes `$script:extraMs` after it. Samples log their start on the same clock,
// which PowerShell's dynamic scope makes visible to them.
const SLEEP_LOG = `
$script:now = [double]0
$script:elapsed = New-Object psobject
$script:elapsed | Add-Member -MemberType ScriptProperty -Name TotalMilliseconds -Value { [double]$script:now }
function New-QuietClock { $script:now = [double]0; return [pscustomobject]@{ Elapsed = $script:elapsed } }
$script:sleepUntil = @()
$script:sleepAt = @()
$script:starts = @()
function Start-QuietSleep([double]$untilMs, $clock) {
  $at = $clock.Elapsed.TotalMilliseconds
  $script:sleepAt += $at
  $script:sleepUntil += $untilMs
  $ms = $untilMs - $at
  if ($ms -gt 0) { $script:now += [int]$ms + $script:extraMs }
}
`;

function assertCapContract(result, capMs) {
  assert.ok(
    result.starts.every((start) => start < capMs),
    `a sample started at or after the ${capMs} ms cap: ${result.starts}`
  );
  assert.ok(
    result.sleepUntil.every((until) => until <= capMs),
    `a sleep runs past the ${capMs} ms cap: ${result.sleepUntil}`
  );
}

test('quiet mode ends after 3 stable samples and runs to the cap while the window list changes', {
  skip: process.platform !== 'win32' && 'Windows only',
  timeout: 90_000,
}, async () => {
  const result = await runWaits(
    `
${SLEEP_LOG}
$script:extraMs = 0
$script:n = 0
$stable = Wait-UntilQuiet 3 { $script:starts += $clock.Elapsed.TotalMilliseconds; $script:n++; $script:now += 5; 'same' }
$stableLog = @{ result = $stable; samples = $script:n; starts = @($script:starts); sleepAt = @($script:sleepAt); sleepUntil = @($script:sleepUntil) }

$script:sleepUntil = @(); $script:sleepAt = @(); $script:starts = @(); $script:n = 0
$changing = Wait-UntilQuiet 1 { $script:starts += $clock.Elapsed.TotalMilliseconds; $script:n++; $script:now += 5; "windows $script:n" }
$changingLog = @{ result = $changing; samples = $script:n; starts = @($script:starts); sleepAt = @($script:sleepAt); sleepUntil = @($script:sleepUntil) }

# Three samples 200 ms apart need 400 ms; a 300 ms cap cannot prove stability.
$script:sleepUntil = @(); $script:sleepAt = @(); $script:starts = @(); $script:n = 0
$short = Wait-UntilQuiet 0.3 { $script:starts += $clock.Elapsed.TotalMilliseconds; $script:n++; $script:now += 5; 'same' }
$shortLog = @{ result = $short; samples = $script:n; starts = @($script:starts); sleepAt = @($script:sleepAt); sleepUntil = @($script:sleepUntil) }

[Console]::Out.WriteLine('@@QUIET@@' + (@{ stable = $stableLog; changing = $changingLog; short = $shortLog } | ConvertTo-Json -Depth 5 -Compress))
`,
    onTestClock()
  );
  assert.equal(result.short.result.quiet, false);
  assertCapContract(result.short, 300);
  assert.equal(result.short.sleepUntil.at(-1), 300);
  assert.ok(result.short.samples < 3);
  assert.ok(result.short.result.waited_ms >= 290, `a 300 ms wait on a stable window ended at ${result.short.result.waited_ms} ms`);

  assert.equal(result.stable.result.quiet, true);
  assert.equal(result.stable.samples, 3);
  assert.equal(result.stable.sleepUntil.length, 2, 'two intervals between 3 stable samples, then done');
  for (let i = 0; i < result.stable.sleepUntil.length; i += 1) {
    const until = result.stable.sleepUntil[i];
    const requested = until - result.stable.sleepAt[i];
    const sinceSampleStart = until - result.stable.starts[i];
    assert.ok(
      requested <= 200 + 1e-6 && sinceSampleStart >= 200 - 1e-6,
      `sleep ${i} requested ${requested.toFixed(2)} ms (${sinceSampleStart.toFixed(2)} ms from sample start), expected 200 ms`
    );
  }
  assertCapContract(result.stable, 3000);
  assert.ok(result.stable.result.waited_ms >= 390, `stable waited ${result.stable.result.waited_ms} ms`);

  assert.equal(result.changing.result.quiet, false);
  assert.equal(result.changing.result.reason, 'still_changing');
  assertCapContract(result.changing, 1000);
  assert.equal(result.changing.sleepUntil.at(-1), 1000);
  assert.ok(result.changing.result.waited_ms >= 990);
});

test('a window title that changes only in case is not quiet', {
  skip: process.platform !== 'win32' && 'Windows only',
  timeout: 90_000,
}, async () => {
  const result = await runWaits(
    `
${SLEEP_LOG}
$script:extraMs = 0
$script:n = 0
$cased = Wait-UntilQuiet 1 { $script:n++; if ($script:n % 2) { 'w1|Report' } else { 'w1|report' } }
[Console]::Out.WriteLine('@@QUIET@@' + (@{ cased = $cased } | ConvertTo-Json -Depth 4 -Compress))
`,
    onTestClock()
  );
  assert.equal(result.cased.quiet, false);
  assert.equal(result.cased.reason, 'still_changing');
});
test('a slow sample does not carry the wait past its cap', {
  skip: process.platform !== 'win32' && 'Windows only',
  timeout: 90_000,
}, async () => {
  const result = await runWaits(
    `
${SLEEP_LOG}
$script:extraMs = 0
$script:n = 0
$slow = Wait-UntilQuiet 0.3 { $script:starts += $clock.Elapsed.TotalMilliseconds; $script:n++; $script:now += 150; "state $script:n" }
[Console]::Out.WriteLine('@@QUIET@@' + (@{ slow = $slow; samples = $script:n; starts = @($script:starts); sleepUntil = @($script:sleepUntil) } | ConvertTo-Json -Depth 4 -Compress))
`,
    onTestClock()
  );
  // A 150 ms sample (far slower than the few ms a Win32 snapshot takes) leaves
  // no room for a second one, so the wait stops sampling and sleeps out the cap.
  assert.equal(result.slow.quiet, false);
  assert.equal(result.samples, 1);
  assertCapContract(result, 300);
  assert.deepEqual(result.sleepUntil, [300], 'only the sleep out to the cap is expected');
});

test('a sleep that wakes late does not start a sample past the cap', {
  skip: process.platform !== 'win32' && 'Windows only',
  timeout: 90_000,
}, async () => {
  const result = await runWaits(
    `
${SLEEP_LOG}
# The inter-sample sleep wakes 400 ms late, past the 500 ms cap.
$script:extraMs = 400
$script:n = 0
$late = Wait-UntilQuiet 0.5 { $script:starts += $clock.Elapsed.TotalMilliseconds; $script:n++; "state $script:n" }
[Console]::Out.WriteLine('@@QUIET@@' + (@{ late = $late; samples = $script:n; starts = @($script:starts); sleepUntil = @($script:sleepUntil) } | ConvertTo-Json -Depth 4 -Compress))
`,
    onTestClock()
  );
  assert.equal(result.late.quiet, false);
  assert.equal(result.samples, 1, `a sample started after the late wake: ${result.starts}`);
  assertCapContract(result, 500);
});
test('quiet sampling reads window metadata only, and Do-Wait is a fixed pause unless quiet is true', {
  skip: process.platform !== 'win32' && 'Windows only',
  timeout: 90_000,
}, async () => {
  const dowait = loadComputerSource('input-pointer.ps1');
  const doWait = dowait.slice(
    dowait.indexOf('function Do-Wait'),
    dowait.indexOf('\n}\n', dowait.indexOf('function Do-Wait')) + 3
  );
  const result = await runWaits(
    `
function Do-WindowSnapshot { @{ windows = @(@{ id = 'w1'; title = 'A'; focused = $true; minimized = $false; maximized = $false; x = 1; y = 2; width = 3; height = 4 }) } }
${doWait}
$sample = Get-QuietSample
$fixedClock = [System.Diagnostics.Stopwatch]::StartNew()
$fixed = Do-Wait ([pscustomobject]@{ duration = 1 })
$fixedMs = $fixedClock.Elapsed.TotalMilliseconds
$sleepClock = [System.Diagnostics.Stopwatch]::StartNew()
Start-QuietSleep 200 $sleepClock
$sleptMs = $sleepClock.Elapsed.TotalMilliseconds
${SLEEP_LOG}
$script:extraMs = 0
$quiet = Do-Wait ([pscustomobject]@{ duration = 3; quiet = $true })
[Console]::Out.WriteLine('@@QUIET@@' + (@{ sample = $sample; fixed = $fixed.text; fixedMs = $fixedMs; sleptMs = $sleptMs; quiet = $quiet.text } | ConvertTo-Json -Depth 4 -Compress))
`,
    onTestClock()
  );
  assert.equal(result.sample, 'w1|A|True|False|False|1,2,3,4');
  assert.equal(result.fixed, 'waited 1s');
  assert.ok(result.fixedMs >= 990, `a default wait lasted ${result.fixedMs} ms of 1000`);
  assert.ok(result.sleptMs >= 190, `a sleep to 200 ms ended at ${result.sleptMs} ms`);
  const quiet = JSON.parse(result.quiet);
  assert.equal(quiet.quiet_wait.ended_early, true);
  assert.ok(quiet.quiet_wait.waited_ms < 1_000);
});
