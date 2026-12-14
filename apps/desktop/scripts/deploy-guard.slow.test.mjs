import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, readdir, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';

const guard = join(import.meta.dirname, 'deploy-guard.ps1');
const quote = (text) => `'${String(text).replaceAll("'", "''")}'`;

/** Runs `script` in a PowerShell that dot-sourced deploy-guard.ps1; a thrown error is the rejection's message. */
function ps(script, { cwd, env } = {}) {
  try {
    return execFileSync(
      'pwsh',
      [
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        `$ErrorActionPreference = 'Stop'; . ${quote(guard)}; try { ${script} } catch { [Console]::Error.WriteLine($_.Exception.Message); exit 1 }`,
      ],
      { cwd, env: env ?? process.env, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true }
    ).trim();
  } catch (error) {
    throw new Error(String(error.stderr || error.message).trim());
  }
}

/** A live process to name as a holder, ended by the test. */
async function holder(t) {
  const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { stdio: 'ignore', windowsHide: true });
  await once(child, 'spawn');
  t.after(() => child.kill());
  return child;
}

async function end(child) {
  const exited = once(child, 'exit');
  child.kill();
  await exited;
}

const base = async (t, prefix) => {
  const dir = await mkdtemp(join(tmpdir(), prefix));
  t.after(() => rm(dir, { recursive: true, force: true }));
  return dir;
};

test('one deploy at a time per install: the claim names its holder, its worker keeps it, and it frees itself when they end', async (t) => {
  const claim = join(await base(t, 'mixdog-deploy-claim-'), 'Mixdog.deploy-lock.json');
  const front = await holder(t);
  ps(`Enter-DeployClaim -Path ${quote(claim)} -DeployId first -HolderPid ${front.pid} -What 'the install'`);
  assert.throws(
    () => ps(`Enter-DeployClaim -Path ${quote(claim)} -DeployId second -What 'the install'`),
    new RegExp(`Another deploy \\(first, since .+, pid ${front.pid}\\) holds the install`)
  );
  const worker = await holder(t);
  ps(`Enter-DeployClaim -Path ${quote(claim)} -DeployId first -HolderPid ${worker.pid}`);
  await end(front);
  assert.throws(() => ps(`Enter-DeployClaim -Path ${quote(claim)} -DeployId second`), /holds this install/);
  assert.equal(ps(`Test-DeployClaimLive ${quote(claim)}`), 'True', 'a live claim keeps its snapshot from the sweep');
  await end(worker);
  assert.equal(ps(`Test-DeployClaimLive ${quote(claim)}`), 'False');
  ps(`Enter-DeployClaim -Path ${quote(claim)} -DeployId second`);
  assert.equal(
    JSON.parse(await readFile(claim, 'utf8')).deployId,
    'second',
    'a claim whose holders all ended is taken over'
  );
});

test('a holder is a process with its start time: another process reusing the pid holds nothing', async (t) => {
  const claim = join(await base(t, 'mixdog-deploy-claim-'), 'Mixdog.deploy-lock.json');
  const live = await holder(t);
  await writeFile(
    claim,
    JSON.stringify({
      deployId: 'old',
      acquiredAt: 'x',
      holders: [{ pid: live.pid, started: '2001-01-01T00:00:00.0000000Z' }],
    })
  );
  ps(`Enter-DeployClaim -Path ${quote(claim)} -DeployId next`);
  assert.equal(JSON.parse(await readFile(claim, 'utf8')).deployId, 'next');
});

test('Linux /proc/<pid>/stat parser extracts immutable start ticks even with spaces/parens in comm and rejects zombies', () => {
  const live = '3918 (node (worker)) S 3900 3918 3900 0 -1 4194304 12 0 0 0 1 2 0 0 20 0 7 0 98765432 100 0\n';
  const zombie = '3918 (node) Z 3900 3918 3900 0 -1 4194304 12 0 0 0 1 2 0 0 20 0 7 0 98765432 100 0\n';
  const dead = '3918 (node) X 3900 3918 3900 0 -1 4194304 12 0 0 0 1 2 0 0 20 0 7 0 98765432 100 0\n';
  assert.equal(ps(`Get-LinuxStatStartTicks ${quote(live)}`), '98765432');
  assert.equal(ps(`if ($null -eq (Get-LinuxStatStartTicks ${quote(zombie)})) { 'null' }`), 'null');
  assert.equal(ps(`if ($null -eq (Get-LinuxStatStartTicks ${quote(dead)})) { 'null' }`), 'null');
  assert.equal(ps(`if ($null -eq (Get-LinuxStatStartTicks 'malformed')) { 'null' }`), 'null');
  // Boot ID or /proc/stat btime distinguishes identical PID+ticks across reboots; bare ticks are never emitted.
  assert.equal(
    ps(`Format-LinuxProcessStarted '98765432' '11111111-2222-3333-4444-555555555555'`),
    'boot:11111111-2222-3333-4444-555555555555:ticks:98765432'
  );
  assert.notEqual(
    ps(`Format-LinuxProcessStarted '98765432' 'boot-a'`),
    ps(`Format-LinuxProcessStarted '98765432' 'boot-b'`)
  );
  assert.equal(ps(`Get-LinuxProcStatBtime "cpu  1 2 3\`nbtime 1700001234\`nprocesses 9"`), '1700001234');
  assert.equal(ps(`Format-LinuxProcessStarted '98765432' '' '1700001234'`), 'btime:1700001234:ticks:98765432');
  assert.equal(ps(`if ($null -eq (Format-LinuxProcessStarted '98765432' '' '')) { 'null' }`), 'null');
  // Legacy ISO claim compatibility on Linux: matches within small .NET clock drift, rejects stale/recycled PIDs.
  assert.equal(
    ps(`Test-DeployLegacyStartMatch '2026-12-14T00:00:00.5000000Z' ([DateTimeOffset]::Parse('2026-12-14T00:00:01.0000000Z').UtcDateTime)`),
    'True'
  );
  assert.equal(
    ps(`Test-DeployLegacyStartMatch '2001-01-01T00:00:00.0000000Z' ([DateTimeOffset]::Parse('2026-12-14T00:00:01.0000000Z').UtcDateTime)`),
    'False'
  );
  assert.equal(
    ps(`Test-DeployLegacyStartMatch 'boot:other:ticks:98765432' ([DateTime]::UtcNow)`),
    'False'
  );
});

test('a swap cut off after Mixdog.exe was moved aside, or after the new one was copied, is put back from its journal', async (t) => {
  const root = await base(t, 'mixdog-deploy-journal-');
  const install = join(root, 'Mixdog');
  const backup = join(root, 'backup');
  await mkdir(join(install, 'resources'), { recursive: true });
  await mkdir(backup);
  // Mixdog.exe moved aside, power lost before the new one was copied; app.asar replaced; a new entry copied in;
  // icudtl.dat journaled but not moved yet.
  await writeFile(join(backup, 'Mixdog.exe'), 'old exe');
  await writeFile(join(backup, 'app.asar'), 'old asar');
  await writeFile(join(install, 'resources', 'app.asar'), 'new asar');
  await writeFile(join(install, 'new.pak'), 'new');
  await writeFile(join(install, 'icudtl.dat'), 'old icu');
  const entries = [
    ['Mixdog.exe', join(backup, 'Mixdog.exe'), true],
    [join('resources', 'app.asar'), join(backup, 'app.asar'), true],
    ['new.pak', join(backup, 'new.pak'), false],
    ['icudtl.dat', join(backup, 'icudtl.dat'), true],
  ]
    .map(
      ([rel, saved, had]) =>
        `[pscustomobject]@{ Installed = ${quote(join(install, rel))}; Backup = ${quote(saved)}; HadInstalled = $${had} }`
    )
    .join(', ');
  ps(`Write-DeployJournal -InstallDir ${quote(install)} -DeployId cut -Phase swapping -Entries @(${entries})`);
  ps(`Undo-DeploySwap -Entries @((Read-DeployRecord (Get-DeployJournalPath ${quote(install)})).entries)`);
  assert.equal(await readFile(join(install, 'Mixdog.exe'), 'utf8'), 'old exe');
  assert.equal(await readFile(join(install, 'resources', 'app.asar'), 'utf8'), 'old asar');
  assert.equal(await readFile(join(install, 'icudtl.dat'), 'utf8'), 'old icu');
  await assert.rejects(readFile(join(install, 'new.pak')), { code: 'ENOENT' });
});

test('a swap refuses to start over a journal another deploy left, so the backups it records stay restorable', async (t) => {
  const root = await base(t, 'mixdog-deploy-pending-');
  const install = join(root, 'Mixdog');
  const first = join(root, 'backup-first');
  await mkdir(install);
  await mkdir(first);
  await mkdir(join(root, 'new'));
  // The first install was cut after it moved Mixdog.exe aside, before the new one was in place.
  await writeFile(join(first, 'Mixdog.exe'), 'old exe');
  await writeFile(join(root, 'new', 'Mixdog.exe'), 'new exe');
  ps(
    `Write-DeployJournal -InstallDir ${quote(install)} -DeployId first -Phase swapping -Entries @([pscustomobject]@{ Installed = ${quote(join(install, 'Mixdog.exe'))}; Backup = ${quote(join(first, 'Mixdog.exe'))}; HadInstalled = $true })`
  );
  const journal = join(root, 'Mixdog.deploy-journal.json');
  const recorded = await readFile(journal, 'utf8');
  assert.throws(
    () =>
      ps(
        `$done = [Collections.Generic.List[object]]::new(); Invoke-DeploySwap -InstallDir ${quote(install)} -DeployId second -Done $done -Entries @([pscustomobject]@{ Installed = ${quote(join(install, 'Mixdog.exe'))}; Backup = ${quote(join(root, 'backup-second', 'Mixdog.exe'))}; Source = ${quote(join(root, 'new', 'Mixdog.exe'))} }) -Install { param($Entry) Copy-Item -LiteralPath $Entry.Source -Destination $Entry.Installed }`
      ),
    /The deploy first left a swap of .+ unresolved/
  );
  assert.equal(await readFile(journal, 'utf8'), recorded, 'the first journal is kept as it was');
  await assert.rejects(readFile(join(install, 'Mixdog.exe')), { code: 'ENOENT' }, 'nothing was installed');
  ps(`[void](Resume-DeploySwap -InstallDir ${quote(install)} -Commit { throw 'not committed' })`);
  assert.equal(await readFile(join(install, 'Mixdog.exe'), 'utf8'), 'old exe');
});

test('dev-update-windows resolves a pending deploy before any route plans or installs, -SkipBuild included', () => {
  const script = join(import.meta.dirname, 'dev-update-windows.ps1');
  // Script-level calls (outside any function), each with whether an `if` guards it and its line.
  const calls = JSON.parse(
    ps(
      `$ast = [Management.Automation.Language.Parser]::ParseFile(${quote(script)}, [ref]$null, [ref]$null)
      $found = foreach ($call in $ast.FindAll({ param($node) $node -is [Management.Automation.Language.CommandAst] }, $true)) {
        $name = $call.GetCommandName()
        if ($name -notin @('Resolve-PendingDeploy', 'Assert-FastDirectPlanCurrent', 'Start-FastDirectWorker', 'Invoke-Build')) { continue }
        $guarded = $false; $inFunction = $false
        for ($node = $call.Parent; $node; $node = $node.Parent) {
          if ($node -is [Management.Automation.Language.FunctionDefinitionAst]) { $inFunction = $true }
          if ($node -is [Management.Automation.Language.IfStatementAst]) { $guarded = $true }
        }
        if (-not $inFunction) { [pscustomobject]@{ name = $name; line = $call.Extent.StartLineNumber; guarded = $guarded } }
      }
      [Console]::Out.Write((ConvertTo-Json -Compress -InputObject @($found)))`
    )
  );
  const resolves = calls.filter((call) => call.name === 'Resolve-PendingDeploy');
  assert.equal(resolves.length, 1, JSON.stringify(calls));
  assert.equal(resolves[0].guarded, false, 'no route skips it');
  const later = calls.filter((call) => call.name !== 'Resolve-PendingDeploy');
  assert.ok(later.length >= 3, JSON.stringify(calls));
  for (const call of later) assert.ok(resolves[0].line < call.line, `${call.name} (line ${call.line}) runs after it`);
});

test('Windows PowerShell reads a deploy record as UTF-8: a non-ASCII install path survives', { skip: process.platform !== 'win32' }, async (t) => {
  const record = join(await base(t, 'mixdog-deploy-record-'), 'record.json');
  const installed = 'C:\\사용자\\Programs\\Mixdog';
  await writeFile(record, JSON.stringify({ installed }));
  const read = execFileSync(
    'powershell.exe',
    [
      '-NoLogo',
      '-NoProfile',
      '-NonInteractive',
      '-Command',
      `$ErrorActionPreference = 'Stop'; . ${quote(guard)}; if ((Read-DeployRecord ${quote(record)}).installed -ceq ${quote(installed)}) { 'same' } else { 'differs' }`,
    ],
    { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true }
  ).trim();
  assert.equal(read, 'same');
});

const OLD = {
  'Mixdog.exe': 'old exe',
  'resources/app.asar': 'old asar',
  'resources/app.asar.unpacked/a.txt': 'old a',
  'resources/app.asar.unpacked/b.txt': 'old b',
  'icudtl.dat': 'old icu',
};
const NEW = {
  'Mixdog.exe': 'new exe',
  'resources/app.asar': 'new asar',
  'resources/app.asar.unpacked/a.txt': 'new a',
  'resources/app.asar.unpacked/c.txt': 'new c',
  'new.pak': 'new pak',
};

async function writeTree(root, files) {
  for (const [rel, text] of Object.entries(files)) {
    await mkdir(join(root, dirname(rel)), { recursive: true });
    await writeFile(join(root, rel), text);
  }
}

async function readTree(root, prefix = '') {
  const out = {};
  for (const entry of await readdir(join(root, prefix), { withFileTypes: true })) {
    const rel = prefix ? `${prefix}/${entry.name}` : entry.name;
    if (entry.isDirectory()) Object.assign(out, await readTree(root, rel));
    else out[rel] = await readFile(join(root, rel), 'utf8');
  }
  return out;
}

/** The swap and retirement dev-update-windows.ps1 runs, through the guard's own functions, with every file operation it
 *  makes counted: CUT_AT=n ends the process at the n-th, as power loss would (no catch, no finally). ledger.txt lists
 *  what the swap installed and what it forced to disk since, in order (loseUnwritten reads it). */
const SWAP = `
$script:step = 0
function Cut { $script:step++; if ($script:step -eq [int]$env:CUT_AT) { [Environment]::Exit(9) } }
$writeFile = \${function:Write-DeployFile}
function Write-DeployFile { param([string]$Path, [byte[]]$Bytes) Cut; & $writeFile $Path $Bytes; Cut }
function Remove-Item { Cut; Microsoft.PowerShell.Management\\Remove-Item @args; Cut }
$ledger = Join-Path $env:SWAP_ROOT 'ledger.txt'
$sync = \${function:Sync-DeployPath}
function Sync-DeployPath { param([string]$Path) Cut; & $sync $Path; Add-Content -LiteralPath $ledger -Value "synced\`t$Path"; Cut }
$root = $env:SWAP_ROOT
$installDir = Join-Path $root 'Mixdog'
$backupDir = Join-Path $root 'backup'
New-Item -ItemType Directory -Path $backupDir | Out-Null
$entries = @(foreach ($entry in @(Get-ChildItem -LiteralPath (Join-Path $root 'new') -Force)) {
    [pscustomobject]@{ Installed = Join-Path $installDir $entry.Name; Backup = Join-Path $backupDir $entry.Name; Source = $entry.FullName }
})
$done = [Collections.Generic.List[object]]::new()
Invoke-DeploySwap -InstallDir $installDir -DeployId cut -Entries $entries -Done $done \`
    -Move { param($From, $To) Cut; Move-Item -LiteralPath $From -Destination $To; Cut } \`
    -Install { param($Entry) Cut; Move-Item -LiteralPath $Entry.Source -Destination $Entry.Installed; Add-Content -LiteralPath $ledger -Value "installed\`t$($Entry.Installed)"; Cut }
Complete-DeploySwap -InstallDir $installDir -DeployId cut -Entries $done -PlanPath (Join-Path $root 'plan.txt') \`
    -Commit { param($Plan) Cut; Set-Content -LiteralPath (Join-Path $root 'state.txt') -Value ([IO.File]::ReadAllText($Plan)) -NoNewline; Cut }
[Console]::Out.WriteLine("steps=$script:step")
`;

async function filesUnder(path) {
  const info = await stat(path).catch(() => null);
  if (!info) return [];
  if (!info.isDirectory()) return [path];
  const rels = await readdir(path, { recursive: true });
  const files = [];
  for (const rel of rels) if ((await stat(join(path, rel))).isFile()) files.push(join(path, rel));
  return files;
}

/** Power lost at the cut: what the swap installed and did not force to disk since keeps its name but not its bytes (a
 *  move or copy is journaled by the file system, the data it leaves in the cache is not). */
async function loseUnwritten(root) {
  const ledger = await readFile(join(root, 'ledger.txt'), 'utf8').catch(() => '');
  const cached = new Set();
  for (const line of ledger.split(/\r?\n/).filter(Boolean)) {
    const [kind, path] = line.split('\t');
    if (kind === 'installed') cached.add(path);
    else cached.delete(path);
  }
  for (const path of cached) for (const file of await filesUnder(path)) await writeFile(file, '');
}

test('a swap cut by power loss at any step is recovered to one whole generation, the previous or the new, with its state', async (t) => {
  const base = await mkdtemp(join(tmpdir(), 'mixdog-deploy-cut-'));
  t.after(() => rm(base, { recursive: true, force: true }));
  const fixture = async (name) => {
    const root = join(base, name);
    await writeTree(join(root, 'Mixdog'), OLD);
    await writeTree(join(root, 'new'), NEW);
    await writeFile(join(root, 'state.txt'), 'old');
    await writeFile(join(root, 'plan.txt'), 'new');
    return root;
  };
  const swap = (root, cutAt) =>
    spawnSync(
      'pwsh',
      ['-NoProfile', '-NonInteractive', '-Command', `$ErrorActionPreference = 'Stop'; . ${quote(guard)}; ${SWAP}`],
      {
        env: { ...process.env, SWAP_ROOT: root, CUT_AT: String(cutAt) },
        encoding: 'utf8',
        windowsHide: true,
      }
    );
  const whole = await fixture('whole');
  const uncut = swap(whole, 0);
  assert.equal(uncut.status, 0, `${uncut.stdout}\n${uncut.stderr}`);
  const steps = Number(/steps=(\d+)/.exec(uncut.stdout)?.[1]);
  assert.ok(steps > 20, uncut.stdout);

  const roots = [];
  for (let cutAt = 1; cutAt <= steps; cutAt += 1) {
    const root = await fixture(`cut-${cutAt}`);
    const cut = swap(root, cutAt);
    assert.equal(cut.status, 9, `step ${cutAt} of ${steps} did not cut the swap: ${cut.stdout}\n${cut.stderr}`);
    await loseUnwritten(root);
    roots.push(root);
  }
  // The next deploy's recovery, for every cut at once.
  const recover = roots
    .map(
      (root) =>
        `[void](Resume-DeploySwap -InstallDir ${quote(join(root, 'Mixdog'))} -Commit { param($Plan) Set-Content -LiteralPath ${quote(join(root, 'state.txt'))} -Value ([IO.File]::ReadAllText($Plan)) -NoNewline })`
    )
    .join('; ');
  ps(recover);
  const newGeneration = { ...NEW, 'icudtl.dat': OLD['icudtl.dat'] };
  for (const [index, root] of [whole, ...roots].entries()) {
    const at = index ? `cut at step ${index}` : 'uncut';
    const installed = await readTree(join(root, 'Mixdog'));
    const state = await readFile(join(root, 'state.txt'), 'utf8');
    const generation = state === 'new' ? newGeneration : OLD;
    assert.deepEqual(
      installed,
      generation,
      `${at}: the install is one whole generation, the one its state records (${state})`
    );
    await assert.rejects(
      readFile(join(root, 'Mixdog.deploy-journal.json')),
      { code: 'ENOENT' },
      `${at}: no journal left`
    );
  }
});

async function repoWith(t, files) {
  const repo = await base(t, 'mixdog-deploy-capture-');
  const git = (...args) => execFileSync('git', ['-C', repo, ...args], { encoding: 'utf8' }).trim();
  git('init', '-q');
  git('config', 'user.email', 't@example.invalid');
  git('config', 'user.name', 't');
  git('config', 'core.autocrlf', 'false');
  for (const [rel, text] of Object.entries(files)) await writeFile(join(repo, rel), text);
  git('add', '-A');
  git('commit', '-q', '-m', 'base');
  const index = join(repo, '.git', 'capture-index');
  const env = { ...process.env, GIT_INDEX_FILE: index };
  execFileSync('git', ['-C', repo, 'read-tree', 'HEAD'], { env });
  return { repo, git, env };
}

const capture = (repo, env, afterRead) =>
  JSON.parse(
    ps(
      `$c = Get-SnapshotTree -Paths @('.') -AfterRead { param($n) ${afterRead} }; [Console]::Out.Write((@{ tree = $c.Tree; at = $c.At.ToString('o'); reread = @($c.Reread); inFlight = @($c.InFlight) } | ConvertTo-Json -Compress))`,
      { cwd: repo, env }
    )
  );

test('an edit landing after the read is read again, and the tree is the one the working tree held at the instant it names', async (t) => {
  const { repo, git, env } = await repoWith(t, { 'a.txt': 'a1\n', 'b.txt': 'b1\n', '.gitignore': 'client.json\n' });
  await writeFile(join(repo, 'a.txt'), 'a2\n');
  const secret = '{"clientId":"x","clientSecret":"never-in-git"}\n';
  await writeFile(join(repo, 'client.json'), secret);
  const before = Date.now();
  // The second half of a two-file edit lands after the read took the first half.
  const taken = capture(repo, env, 'if ($n -eq 1) { Set-Content -LiteralPath b.txt -Value b2 -NoNewline }');
  assert.equal(git('show', `${taken.tree}:a.txt`), 'a2');
  assert.equal(git('show', `${taken.tree}:b.txt`), 'b2');
  assert.deepEqual(taken.reread, ['b.txt']);
  assert.deepEqual(taken.inFlight, [], 'nothing changed after the second read');
  assert.ok(Date.parse(taken.at) >= before - 1_000);
  // An ignored file never enters the snapshot or the object database.
  assert.throws(() => git('cat-file', '-e', `${taken.tree}:client.json`));
  const blob = execFileSync('git', ['-C', repo, 'hash-object', '--stdin'], { input: secret, encoding: 'utf8' }).trim();
  assert.throws(() => git('cat-file', '-e', blob), 'no object holds the ignored file');
});

test('the receipt names every path that changed while the capture read it; the console names the first ones and counts the rest', async (t) => {
  const names = Array.from({ length: 60 }, (_, i) => `f${String(i).padStart(2, '0')}.txt`);
  const { repo, env } = await repoWith(t, Object.fromEntries(names.map((name) => [name, 'v0\n'])));
  const report = JSON.parse(
    ps(
      `$c = Get-SnapshotTree -Paths @('.') -AfterRead { param($n) foreach ($f in @(Get-ChildItem -Filter 'f*.txt')) { Set-Content -LiteralPath $f.FullName -Value "v$n" -NoNewline } }; $r = Get-SnapshotCaptureReport $c; [Console]::Out.Write((@{ record = $r.Record; inFlight = $r.InFlight } | ConvertTo-Json -Compress -Depth 4))`,
      { cwd: repo, env }
    )
  );
  assert.deepEqual(report.record.reread, names);
  assert.deepEqual(report.record.inFlight, names);
  assert.equal(report.inFlight, `${names.slice(0, 20).join(', ')} and 40 more (all in the receipt)`);
});

test('a working tree edited after every read still gives its tree at once, naming the path that kept changing', async (t) => {
  const { repo, git, env } = await repoWith(t, { 'a.txt': 'a1\n', 'b.txt': 'b1\n' });
  const taken = capture(repo, env, 'Set-Content -LiteralPath a.txt -Value "edit $n" -NoNewline');
  assert.deepEqual(taken.inFlight, ['a.txt']);
  assert.equal(git('show', `${taken.tree}:a.txt`), 'edit 1', 'the version the last read took');
  assert.equal(git('show', `${taken.tree}:b.txt`), 'b1');
});
