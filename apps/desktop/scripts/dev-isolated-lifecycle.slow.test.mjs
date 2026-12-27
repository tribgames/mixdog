import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { homedir, tmpdir } from 'node:os';
import { isAbsolute, join, relative, sep } from 'node:path';
import test from 'node:test';

import { createProcessGroup, getProcessCreationTimeMs, isSameProcess, watchProcessExit } from './dev-isolated-job.mjs';
import { instanceProcessIds, isPidAlive, killInstanceProcesses, leaseIsStale } from './dev-isolated.mjs';

const isInside = (parent, path) => {
  const rel = relative(parent, path);
  return rel === '' || (rel.split(sep)[0] !== '..' && !isAbsolute(rel));
};
const fixtureBase = isInside(join(homedir(), '.mixdog'), tmpdir()) ? homedir() : tmpdir();

async function tempRoot(t) {
  const root = await mkdtemp(join(fixtureBase, 'mixdog-iso-life-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  return root;
}

async function deadPid() {
  const child = spawn(process.execPath, ['-e', '0']);
  await new Promise((resolve) => child.once('exit', resolve));
  return child.pid;
}

test('process matching normalizes Windows slashes and enforces minCreatedAt; never matches bare PID or image name', () => {
  const instanceDir = process.platform === 'win32' ? 'C:\\iso\\instances\\audit-123456' : '/iso/instances/audit-123456';
  const needle = `${instanceDir}${sep}`;
  const leaseStart = 10_000;
  const processes = [
    {
      pid: 201,
      ppid: 9999,
      created: 10_500,
      cmd:
        process.platform === 'win32'
          ? '"C:/iso/instances/audit-123456/profile/data/runtime/bin/postgres.exe" -D "C:/iso/instances/audit-123456/profile/data/pgdata"'
          : '/iso/instances/audit-123456/profile/data/runtime/bin/postgres -D /iso/instances/audit-123456/profile/data/pgdata',
    },
    { pid: 202, ppid: 201, created: 10_600, cmd: 'postgres.exe --forkbackend 1' },
    // Same instanceDir substring but created BEFORE the lease started: must never be killed.
    { pid: 203, ppid: 1, created: 9_000, cmd: `${instanceDir}${sep}old-process` },
    // Installed app's own core/postgres (no instanceDir on cmd line): must never be killed even if PID was recorded.
    {
      pid: 204,
      ppid: 1,
      created: 10_700,
      cmd: 'C:\\Users\\dev\\AppData\\Local\\Programs\\mixdog-desktop\\mixdogd.exe serve',
    },
    { pid: 301, ppid: 1, created: 10_800, cmd: 'C:/iso/instances/other-999999/profile/data/runtime/bin/postgres.exe' },
  ];
  assert.deepEqual(
    instanceProcessIds(processes, { needle, minCreatedAt: leaseStart }).sort((a, b) => a - b),
    [201, 202]
  );
});

test('killInstanceProcesses never kills a recorded daemon.json or postmaster.pid process outside instanceDir', async (t) => {
  const root = await tempRoot(t);
  const instanceDir = join(root, 'instances', 'safe-123456');
  const profile = join(instanceDir, 'profile');
  await mkdir(join(profile, 'runtime'), { recursive: true });
  await mkdir(join(profile, 'data', 'pgdata'), { recursive: true });
  const installedCorePid = 44444;
  const installedPgPid = 55555;
  await writeFile(join(profile, 'runtime', 'daemon.json'), JSON.stringify({ pid: installedCorePid }));
  await writeFile(join(profile, 'data', 'pgdata', 'postmaster.pid'), `${installedPgPid}\n`);
  const lease = { name: 'safe', instanceDir, profile, startedAt: new Date(10_000).toISOString() };
  const fakeProcesses = [
    { pid: installedCorePid, ppid: 1, created: 11_000, cmd: 'C:\\Programs\\mixdog-desktop\\mixdogd.exe serve' },
    {
      pid: installedPgPid,
      ppid: 1,
      created: 11_000,
      cmd: 'C:\\Programs\\mixdog-desktop\\postgres.exe -D C:\\Users\\dev\\.mixdog\\data\\pgdata',
    },
  ];
  const result = await killInstanceProcesses(lease, { list: () => fakeProcesses });
  assert.deepEqual(result.killed, []);
  assert.deepEqual(result.remaining, []);
});

test('leaseIsStale detects dead process OR reused PID (different creation time), never idle or age', async () => {
  const dead = await deadPid();
  const ancient = new Date(Date.now() - 10 * 3600_000).toISOString();
  const ownCreated = getProcessCreationTimeMs(process.pid);
  assert.equal(
    leaseIsStale({
      pid: process.pid,
      supervisorPid: process.pid,
      supervisorCreated: ownCreated,
      ownerPid: dead,
      sessionDir: '/missing/session',
      startedAt: ancient,
      lastUsedAt: ancient,
      idleMs: 1_000,
      ttlMs: 1_000,
    }),
    false,
    'live supervisor with matching creation time is never stale'
  );
  assert.equal(
    leaseIsStale({
      pid: process.pid,
      supervisorPid: process.pid,
      supervisorCreated: (ownCreated ?? 100_000) - 60_000,
      startedAt: new Date().toISOString(),
    }),
    true,
    'live PID with a different creation time (PID reuse after crash) must be treated as stale'
  );
  assert.equal(leaseIsStale({ pid: process.pid, supervisorPid: dead, startedAt: new Date().toISOString() }), true);
  assert.equal(leaseIsStale({ pid: dead, startedAt: new Date().toISOString() }), true);
  assert.equal(isSameProcess(process.pid, ownCreated), true);
  if (typeof ownCreated === 'number') {
    assert.equal(isSameProcess(process.pid, ownCreated - 1), false, 'exact creation-time match rejects even 1ms drift');
  }
});

const windows = { skip: process.platform !== 'win32' && 'Windows Job Objects and process handle waits' };

function liveDescendant(pid) {
  // The runner's signal guard sees direct spawns only. A descendant can reuse a PID it still considers retired.
  const created = getProcessCreationTimeMs(pid);
  assert.ok(Number.isFinite(created), `expected a live descendant at PID ${pid}`);
  return { pid, isAlive: () => isSameProcess(pid, created) };
}

test(
  'createProcessGroup terminates child and grandchild together, supports release(pid), and watchProcessExit fires on exit',
  windows,
  async (t) => {
    const group = createProcessGroup();
    t.after(() => group.terminate());
    const parent = spawn(
      process.execPath,
      [
        '-e',
        "const { spawn } = require('child_process'); const g = spawn(process.execPath, ['-e', 'setInterval(()=>{}, 1000)'], { stdio: 'ignore' }); console.log(g.pid); setInterval(()=>{}, 1000);",
      ],
      { stdio: ['ignore', 'pipe', 'ignore'] }
    );
    assert.equal(group.assign(parent.pid), true);
    assert.ok(group.pids().includes(parent.pid));
    group.release(parent.pid);
    assert.equal(group.pids().includes(parent.pid), false, 'release removes pid from tracked list');
    const grandPid = await new Promise((resolve, reject) => {
      parent.stdout.once('data', (chunk) => resolve(Number(String(chunk).trim())));
      parent.once('error', reject);
    });
    assert.ok(Number.isInteger(grandPid) && grandPid > 0);
    assert.equal(isPidAlive(parent.pid), true);
    const grandchild = liveDescendant(grandPid);

    const parentExited = new Promise((resolve) => parent.once('exit', resolve));
    const exited = new Promise((resolve) => watchProcessExit(parent.pid, resolve));
    group.terminate();
    await exited;
    await parentExited;
    assert.equal(isPidAlive(parent.pid), false);
    assert.equal(grandchild.isAlive(), false);
  }
);

async function allocateFreePort() {
  return new Promise((resolvePort, rejectPort) => {
    const s = createServer();
    s.once('error', rejectPort);
    s.listen({ host: '127.0.0.1', port: 0 }, () => {
      const { port } = s.address();
      s.close(() => resolvePort(port));
    });
  });
}

async function spawnTestSupervisor(
  t,
  { root, name, idleMs = 60_000, ownerPid = null, sessionDir = null, mockCdp = false }
) {
  const instanceDir = join(root, 'instances', `${name}-test`);
  const appDir = join(instanceDir, 'app', 'desktop');
  const rendererDir = join(appDir, 'out', 'renderer');
  await mkdir(rendererDir, { recursive: true });
  await mkdir(join(instanceDir, 'profile'), { recursive: true });
  await mkdir(join(root, 'leases'), { recursive: true });
  await writeFile(join(rendererDir, 'index.html'), '<!doctype html><title>ok</title>');
  if (mockCdp) {
    const wsModule = join(import.meta.dirname, '..', 'node_modules', 'ws', 'index.js').replaceAll('\\', '\\\\');
    await writeFile(
      join(appDir, 'index.js'),
      `const http = require('node:http');
const { WebSocketServer } = require('${wsModule}');
const arg = process.argv.find((a) => a.startsWith('--remote-debugging-port='));
const port = Number(arg.split('=')[1]);
const server = http.createServer((req, res) => {
  if (req.url === '/json/list') {
    res.writeHead(200, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify([{ type: 'page', url: 'http://127.0.0.1/', webSocketDebuggerUrl: 'ws://127.0.0.1:' + port + '/devtools/page/1' }]));
    return;
  }
  res.writeHead(404);
  res.end();
});
const wss = new WebSocketServer({ server });
wss.on('connection', (ws) => {
  ws.on('message', (msg) => ws.send('echo:' + msg.toString()));
});
server.listen({ host: '127.0.0.1', port });
`
    );
  } else {
    await writeFile(
      join(appDir, 'index.js'),
      "const { spawn } = require('child_process'); spawn(process.execPath, ['-e', 'setInterval(()=>{}, 1000)'], { stdio: 'ignore' }); setInterval(()=>{}, 1000);\n"
    );
  }
  const cdpPort = await allocateFreePort();
  const rendererPort = await allocateFreePort();

  const readyToken = 'ready-tok';
  let readyResolve;
  const readyPromise = new Promise((resolveReady) => {
    readyResolve = resolveReady;
  });
  const readyServer = createServer(async (req, res) => {
    const chunks = [];
    for await (const c of req) chunks.push(c);
    res.writeHead(200, { Connection: 'close' });
    res.end('ok');
    readyResolve(JSON.parse(Buffer.concat(chunks).toString('utf8')));
  });
  await new Promise((resolveListen) => readyServer.listen({ host: '127.0.0.1', port: 0 }, resolveListen));
  t.after(() => {
    readyServer.closeAllConnections?.();
    return new Promise((resolveClose) => readyServer.close(resolveClose));
  });
  const readyPort = readyServer.address().port;

  const startedAt = new Date().toISOString();
  const controlToken = 'sup-ctrl-token';
  const configPath = join(instanceDir, 'supervisor-config.json');
  await writeFile(
    configPath,
    JSON.stringify({
      root,
      name,
      instanceDir,
      profile: join(instanceDir, 'profile'),
      appDir,
      desktopDir: appDir,
      cdpPort,
      rendererPort,
      mode: 'capture',
      relayMode: 'off',
      relayUrl: 'off',
      idleMs,
      ttlMs: 300_000,
      ownerPid,
      sessionDir,
      sessionId: sessionDir ? 's.test1234' : null,
      controlToken,
      devProfileDir: join(root, 'dev-profile'),
      electronExecPath: process.execPath,
      logPath: join(instanceDir, 'launcher.log'),
      startedAt,
      env: { ...process.env },
    })
  );
  const leaseFile = join(root, 'leases', `${name}.json`);
  await writeFile(
    leaseFile,
    JSON.stringify({
      name,
      startedAt,
      ttlMs: 300_000,
      idleMs,
      lastUsedAt: startedAt,
      cdpPort,
      rendererPort,
      instanceDir,
      profile: join(instanceDir, 'profile'),
      controlToken,
      ownerPid,
      sessionDir,
    })
  );

  const supervisorScript = join(import.meta.dirname, 'dev-isolated-supervisor.mjs');
  const child = spawn(
    process.execPath,
    [supervisorScript, '--config', configPath, '--ready-port', String(readyPort), '--ready-token', readyToken],
    { stdio: 'ignore', windowsHide: true }
  );
  const exited = new Promise((resolveExit) => child.once('exit', (code) => resolveExit(code)));
  t.after(() => {
    try {
      process.kill(child.pid, 'SIGKILL');
    } catch {
      // Already exited.
    }
  });
  const ready = await readyPromise;
  assert.equal(ready.error, undefined, `supervisor start error: ${ready.error}`);
  assert.ok(Number.isInteger(ready.appPid) && ready.appPid > 0);
  assert.ok(Number.isFinite(ready.appCreated));
  function assertCleanedUp() {
    assert.equal(isSameProcess(ready.appPid, ready.appCreated), false);
    assert.equal(existsSync(instanceDir), false);
    assert.equal(existsSync(leaseFile), false);
  }
  return { ready, exited, assertCleanedUp, leaseFile, controlToken, startedAt, cdpPort };
}

test('real supervisor shuts down unit and cleans files on idle timeout', windows, async (t) => {
  const root = await tempRoot(t);
  const { exited, assertCleanedUp } = await spawnTestSupervisor(t, {
    root,
    name: 'idle-auto',
    idleMs: 250,
  });
  assert.equal(await exited, 0);
  assertCleanedUp();
});

test('real supervisor shuts down unit and cleans files when owner process exits', windows, async (t) => {
  const root = await tempRoot(t);
  const owner = spawn(process.execPath, ['-e', 'setInterval(()=>{}, 1000)'], { stdio: 'ignore' });
  t.after(() => {
    try {
      process.kill(owner.pid, 'SIGKILL');
    } catch {
      // Already exited.
    }
  });
  const { ready, exited, assertCleanedUp } = await spawnTestSupervisor(t, {
    root,
    name: 'owner-auto',
    idleMs: 60_000,
    ownerPid: owner.pid,
  });
  assert.equal(isSameProcess(ready.appPid, ready.appCreated), true);
  owner.kill('SIGKILL');
  assert.equal(await exited, 0);
  assertCleanedUp();
});
