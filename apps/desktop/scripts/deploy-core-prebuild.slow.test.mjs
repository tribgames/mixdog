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
  let last;
  const run = (script, ...args) => {
    const child = spawn(
      'pwsh',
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
    gate: env.MIXDOG_CARGO_GATE,
    buildLog: join(deploy, 'core-prebuild-build.log'),
    leftovers: () => readdirSync(deploy).filter((name) => /^core-prebuild\.\d/.test(name)),
    killLast: () => last.kill(),
    prebuild: (quiet = 0) => run('deploy-core-prebuild.ps1', '-QuietMinutes', String(quiet)),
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

test('the core of a ref that stands still is built once, and the deploy of that commit takes it without a build', {
  skip,
}, async (t) => {
  const f = fixture(t);
  const id = f.commit('native/core/main.rs', 'fn main() {}\n');
  const moved = Date.now();
  assert.deepEqual(await f.prebuild(0.1), { code: 0, output: '' });
  assert.ok(Number(f.builds()[0][2]) - moved >= 4_000, 'it waited until the ref had stood still');
  await f.prebuild();
  assert.deepEqual(f.outcomes(), [
    [id, 'built'],
    [id, 'stored before'],
  ]);
  assert.equal((await f.deployBuild(id)).reused, true);
  assert.deepEqual(
    f.builds().map(([kind, commit]) => [kind, commit]),
    [['ahead', id]]
  );
});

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

test('a ref that moves to another core ends the build and gets its own; one that leaves the core alone does not', {
  skip,
}, async (t) => {
  const f = fixture(t);
  const first = f.commit('native/core/main.rs', 'fn main() {}\n');
  writeFileSync(f.hold, '');
  const ahead = f.prebuild();
  await f.started(1);
  f.commit('README.md', 'no core reads this\n');
  await delay(12_000);
  assert.deepEqual(f.outcomes(), [], 'the build of the same core goes on');
  rmSync(f.hold);
  const second = f.commit('native/core/main.rs', 'fn main() { /* 2 */ }\n');
  assert.equal((await ahead).code, 0);
  assert.deepEqual(f.outcomes(), [
    [first, 'refs/heads/main moved'],
    [second, 'built'],
  ]);
  assert.equal((await f.deployBuild(second)).reused, true);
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

test('a gate that cannot run a build ahead, or cannot be told to stop one, is given none', { skip }, async (t) => {
  for (const name of ['MIXDOG_GATE_PREBUILD', 'MIXDOG_GATE_STOP_EVENT']) {
    const f = fixture(t);
    const id = f.commit('native/core/main.rs', 'fn main() {}\n');
    writeFileSync(f.gate, GATE.replaceAll(name, 'MIXDOG_OTHER'));
    await f.prebuild();
    assert.deepEqual(f.outcomes(), [[id, `not built: the build gate (${f.gate}) does not know a build ahead`]]);
    assert.deepEqual(f.builds(), [], name);
  }
});

test('no build ahead starts while the gate is quiet, and a deploy still builds', { skip }, async (t) => {
  const f = fixture(t);
  const id = f.commit('native/core/main.rs', 'fn main() {}\n');
  writeFileSync(f.quiet, '');
  await f.prebuild();
  assert.deepEqual(f.outcomes(), [[id, 'not built: quiet.on']]);
  assert.deepEqual(f.builds(), []);
  assert.equal((await f.deployBuild(id)).reused, false);
});

test('a second prebuild beside a running one builds nothing and leaves its log and result alone', {
  skip,
}, async (t) => {
  const f = fixture(t);
  const id = f.commit('native/core/main.rs', 'fn main() {}\n');
  writeFileSync(f.hold, '');
  const first = f.prebuild();
  await f.started(1);
  writeFileSync(f.buildLog, 'the first one writes here\n');
  const second = await f.prebuild();
  assert.deepEqual([second.code, second.output.trim()], [0, 'another build ahead runs']);
  assert.match(readFileSync(f.buildLog, 'utf8'), /the first one writes here/);
  writeFileSync(f.release, '');
  assert.deepEqual(await first, { code: 0, output: '' });
  assert.deepEqual(f.outcomes(), [[id, 'built']]);
  assert.equal(f.builds().length, 1);
  assert.deepEqual(f.leftovers(), []);
});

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

test('a build ahead that is killed itself leaves no lock behind', { skip }, async (t) => {
  const f = fixture(t);
  const id = f.commit('native/core/main.rs', 'fn main() {}\n');
  writeFileSync(f.hold, '');
  const orphaned = f.prebuild();
  await f.started(1);
  process.kill(Number(f.builds()[0][3]));
  await orphaned;
  rmSync(f.hold);
  await f.prebuild();
  assert.deepEqual(f.outcomes(), [[id, 'built']]);
});
