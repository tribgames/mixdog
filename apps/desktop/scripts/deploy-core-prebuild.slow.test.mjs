// deploy-core-prebuild.ps1 against a throwaway repository, build folder and build gate. The gate stands in for cargo: it
// writes the programs and the artifact messages a build leaves; while `hold` lies beside it, not before `release` does, and
// not at all once told to stop; while `quiet` does, it refuses a build ahead.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';

const scripts = import.meta.dirname;
const skip = process.platform !== 'win32' && 'PowerShell deploy script (Windows only)';
const GATE = `
$target = Join-Path (Split-Path -Parent $PSScriptRoot) 'target'
if ($args[0] -eq '--placement') { @{ Target = $target } | ConvertTo-Json; exit 0 }
$commit = git rev-parse HEAD
if ($env:MIXDOG_GATE_PREBUILD -eq '1' -and (Test-Path (Join-Path $PSScriptRoot 'quiet'))) { throw 'quiet.on' }
Add-Content (Join-Path $PSScriptRoot 'builds.txt') "$(if ($env:MIXDOG_GATE_PREBUILD -eq '1') { 'ahead' } else { 'deploy' }) $commit $([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()) $PID"
if ($env:MIXDOG_GATE_PREBUILD -eq '1' -and (Test-Path (Join-Path $PSScriptRoot 'hold'))) {
    $stop = [Threading.EventWaitHandle]::new($false, 'ManualReset', $env:MIXDOG_GATE_STOP_EVENT)
    $limit = [DateTime]::UtcNow.AddMinutes(2)
    while (-not (Test-Path (Join-Path $PSScriptRoot 'release'))) {
        if ($stop.WaitOne(100)) { exit 1 }
        if ([DateTime]::UtcNow -gt $limit) { throw 'neither released nor told to stop' }
    }
}
$out = New-Item -ItemType Directory -Force (Join-Path $target 'release-local')
foreach ($name in 'mixdogd', 'mixdog-askpass') {
    Set-Content (Join-Path $out "$name.exe") "$name of $commit"
    Set-Content (Join-Path $out "$name.d") "$out\\$name.exe: $(Join-Path (Get-Location) 'main.rs')"
    [ordered]@{ reason = 'compiler-artifact'; target = @{ name = $name }; executable = "$out\\$name.exe" } | ConvertTo-Json -Compress
}
exit 0
`;

function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-prebuild-'));
  const children = [];
  t.after(async () => {
    for (const child of children) {
      if (child.exitCode !== null || child.signalCode !== null) continue;
      const gone = once(child, 'exit');
      execFileSync('taskkill', ['/T', '/F', '/PID', String(child.pid)], { windowsHide: true, stdio: 'ignore' });
      await gone;
    }
    rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });
  const repo = join(root, 'repo');
  const tools = join(root, 'tools');
  const deploy = join(root, 'deploy');
  mkdirSync(repo);
  mkdirSync(tools);
  writeFileSync(join(tools, 'cargo-gate.ps1'), GATE);
  const git = (...args) => execFileSync('git', ['-C', repo, ...args], { encoding: 'utf8', windowsHide: true }).trim();
  git('init', '-q', '-b', 'main');
  git('config', 'user.name', 'Mixdog Test');
  git('config', 'user.email', 'mixdog@example.com');
  git('config', 'core.autocrlf', 'false');
  const commit = (path, text) => {
    mkdirSync(dirname(join(repo, path)), { recursive: true });
    writeFileSync(join(repo, path), text);
    git('add', '-A');
    git('commit', '-q', '-m', path);
    return git('rev-parse', 'HEAD');
  };
  const env = {
    ...process.env,
    MIXDOG_CARGO_GATE: join(tools, 'cargo-gate.ps1'),
    MIXDOG_DEPLOY_BUILD_ROOT: deploy,
    CARGO_HOME: join(root, 'no-cargo-home'),
  };
  // The machine's own builds and load would hold the prebuild back: the fixture alone says when it is busy.
  writeFileSync(
    join(tools, 'activity.ps1'),
    "Add-Content (Join-Path $PSScriptRoot 'asked') x\nif (Test-Path (Join-Path $PSScriptRoot 'busy')) { 'busy' }\n"
  );
  let last;
  const run = (script, ...args) => {
    const exe = args.at(-1) === 'powershell' ? (args.pop(), 'powershell') : 'pwsh';
    const child = spawn(
      exe,
      ['-NoProfile', '-NonInteractive', '-File', join(scripts, script), '-Repo', repo, ...args],
      {
        env,
        windowsHide: true,
        stdio: ['ignore', 'pipe', 'pipe'],
      }
    );
    children.push(child);
    last = child;
    let output = '';
    for (const stream of [child.stdout, child.stderr]) {
      stream.on('data', (chunk) => {
        output += chunk;
      });
    }
    return once(child, 'close').then(([code]) => ({ code, output }));
  };
  const lines = (path) => (existsSync(path) ? readFileSync(path, 'utf8').trim().split(/\r?\n/) : []);
  const builds = () => lines(join(tools, 'builds.txt')).map((line) => line.split(' '));
  return {
    commit,
    builds,
    hold: join(tools, 'hold'),
    release: join(tools, 'release'),
    quiet: join(tools, 'quiet'),
    busy: join(tools, 'busy'),
    gate: env.MIXDOG_CARGO_GATE,
    buildLog: join(deploy, 'core-prebuild-build.log'),
    leftovers: () => readdirSync(deploy).filter((name) => /^core-prebuild\.\d/.test(name)),
    killLast: () => last.kill(),
    asked: join(tools, 'asked'),
    prebuild: (quiet = 0, { idle = 0, shell = [] } = {}) =>
      run(
        'deploy-core-prebuild.ps1',
        '-QuietMinutes',
        String(quiet),
        '-IdleMinutes',
        String(idle),
        '-ActivityProbe',
        join(tools, 'activity.ps1'),
        ...shell
      ),
    deployBuild: async (id) => {
      const path = join(root, 'result.json');
      const ended = await run(
        'deploy-core-build.ps1',
        '-Commit',
        id,
        '-ResultPath',
        path,
        '-CargoGate',
        env.MIXDOG_CARGO_GATE
      );
      assert.equal(ended.code, 0, `${ended.output}\n${readFileSync(path, 'utf8')}`);
      return JSON.parse(readFileSync(path, 'utf8'));
    },
    outcomes: () => lines(join(deploy, 'core-prebuild.log')).map((line) => line.split('\t').toSpliced(2, 1).slice(1)),
    started: async (count) => {
      while (builds().length < count) await delay(100);
    },
  };
}

test('a deploy asked for during the build ahead gets the worktree at once and builds its own commit', {
  skip,
}, async (t) => {
  const f = fixture(t);
  const id = f.commit('native/core/main.rs', 'fn main() {}\n');
  writeFileSync(f.hold, '');
  const ahead = f.prebuild();
  await f.started(1);
  const deployed = await f.deployBuild(id);
  assert.equal(deployed.reused, false);
  assert.equal((await ahead).code, 0);
  assert.deepEqual(f.outcomes(), [[id, 'not built: told to stop']]);
  assert.deepEqual(
    f.builds().map(([kind]) => kind),
    ['ahead', 'deploy']
  );
});

test('a build ahead gives way while the PC is busy and builds once it is idle again', { skip }, async (t) => {
  const f = fixture(t);
  const id = f.commit('native/core/main.rs', 'fn main() {}\n');
  writeFileSync(f.hold, '');
  const ahead = f.prebuild();
  await f.started(1);
  writeFileSync(f.busy, '');
  await ended(Number(f.builds()[0][3]));
  rmSync(f.hold);
  rmSync(f.busy);
  assert.equal((await ahead).code, 0);
  assert.deepEqual(f.outcomes(), [
    [id, 'gave way: busy'],
    [id, 'built'],
  ]);
});

test('a commit during the idle wait is followed by a whole idle wait of its own', { skip }, async (t) => {
  const f = fixture(t);
  f.commit('native/core/main.rs', 'fn main() {}\n');
  const ahead = f.prebuild(0.2, { idle: 0.25 });
  while (!existsSync(f.asked)) await delay(100);
  const committed = Date.now();
  f.commit('native/core/main.rs', 'fn main() { }\n');
  await f.started(1);
  const waited = Number(f.builds()[0][2]) - committed;
  // 12 s of standing still and then 15 s of idleness; the idleness begun before the commit would end after about 15 s.
  assert.ok(waited >= 25_000, `built ${waited} ms after the commit`);
  assert.equal((await ahead).code, 0);
});

test('Windows PowerShell, which cannot tell its own cargo from another, is refused', { skip }, async (t) => {
  const f = fixture(t);
  f.commit('native/core/main.rs', 'fn main() {}\n');
  const { code, output } = await f.prebuild(0, { shell: ['powershell'] });
  assert.notEqual(code, 0, output);
  assert.match(output, /PowerShell 7/);
  assert.deepEqual(f.builds(), []);
});

// Resolves once no process has this id.
async function ended(pid) {
  for (;;) {
    try {
      process.kill(pid, 0);
    } catch {
      return;
    }
    await delay(100);
  }
}

test('a build whose prebuild was killed ends by itself, and the next prebuild builds', { skip }, async (t) => {
  const f = fixture(t);
  const id = f.commit('native/core/main.rs', 'fn main() {}\n');
  writeFileSync(f.hold, '');
  const killed = f.prebuild();
  await f.started(1);
  f.killLast();
  await killed;
  await ended(Number(f.builds()[0][3]));
  assert.match(readFileSync(f.buildLog, 'utf8'), /told to stop/);
  assert.deepEqual(f.leftovers(), []);
  rmSync(f.hold);
  await f.prebuild();
  assert.deepEqual(f.outcomes(), [[id, 'built']]);
});
