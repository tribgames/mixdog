// deploy-core-prebuild.ps1 against a throwaway repository, build folder and build gate. The gate stands in for cargo: it
// writes the programs and the artifact messages a build leaves, or, while `hold` lies beside it, waits to be told to stop.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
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
Add-Content (Join-Path $PSScriptRoot 'builds.txt') "$(if ($env:MIXDOG_GATE_PREBUILD -eq '1') { 'ahead' } else { 'deploy' }) $commit $([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds())"
if ($env:MIXDOG_GATE_PREBUILD -eq '1' -and (Test-Path (Join-Path $PSScriptRoot 'hold'))) {
    $stop = [Threading.EventWaitHandle]::new($false, 'ManualReset', $env:MIXDOG_GATE_STOP_EVENT)
    if (-not $stop.WaitOne(60000)) { 'never told to stop' }
    exit 1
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
      if (child.exitCode !== null) continue;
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
    let output = '';
    for (const stream of [child.stdout, child.stderr]) {
      stream.on('data', (chunk) => {
        output += chunk;
      });
    }
    return once(child, 'exit').then(([code]) => ({ code, output }));
  };
  const lines = (path) => (existsSync(path) ? readFileSync(path, 'utf8').trim().split(/\r?\n/) : []);
  const builds = () => lines(join(tools, 'builds.txt')).map((line) => line.split(' '));
  return {
    commit,
    builds,
    hold: join(tools, 'hold'),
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
