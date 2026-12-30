// createFilesApi against a fake client: the core requests of each key are what main sent for the same IPC call
// (ipc-projects.ts, ipc-project-files.ts, ipc-file-dialogs.ts through the service and operation lanes).
import assert from 'node:assert/strict';
import test from 'node:test';
import { waitUntil } from '../../main/bounded-wait.mjs';

import { createFilesApi } from './api-files.ts';
import { sessionLanesOf } from './api-sessions.ts';
import { createDirectContext } from './context.ts';
import { createRendererConnection } from './renderer-connection.ts';

const refused = Object.assign(new Error('refused'), {
  name: 'ClientError',
  detail: { kind: 'rpc', data: { reason: 'permissionDenied' } },
});

function fakeClient(answer) {
  const calls = [];
  const listeners = new Set();
  const client = {
    calls,
    status: { state: 'ready' },
    server: { limits: {} },
    store: {
      sections: () => [],
      section: () => undefined,
      appFeed: () => ({ epoch: 'e1' }),
      subscribe: () => () => undefined,
    },
    async call(method, params) {
      // Every file call of a window asks for `nodeErrors` (see file-errors.test.mjs); the calls below are compared without it.
      const { nodeErrors, ...rest } = params ?? {};
      if (method.startsWith('projectFs/')) assert.equal(nodeErrors, true, `${method} asks for the plain errors`);
      calls.push({ method, params: method.startsWith('projectFs/') ? rest : params });
      return answer(method, params, client);
    },
    notify: () => undefined,
    subscribeApp: async () => undefined,
    resumeThread: async () => ({}),
    unsubscribeThread: async () => undefined,
    respond: () => undefined,
    pendingServerRequests: () => [],
    on: (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    close: async () => undefined,
    emit: (event) =>
      listeners.forEach((l) => {
        l(event);
      }),
  };
  return client;
}

const defaults = (method, params) => {
  if (method === 'project/directory')
    return { path: params.standalone ? params.path : `F:/${params.path}`, standalone: params.standalone === true };
  if (method === 'project/recoveryDirectory') return { path: `F:/recovery/${params.path}` };
  return {};
};

async function world(answer = defaults) {
  const client = fakeClient(answer);
  const connection = createRendererConnection({ open: async () => client });
  await connection.start();
  const ctx = createDirectContext(connection);
  return { client, ctx, api: createFilesApi(ctx), sent: () => client.calls.map((c) => [c.method, c.params]) };
}

/** Runs `body` as a server (ssh) window: the preload's connection identity says so. */
async function inServerWindow(body) {
  globalThis.window = { mixdogDesktop: { connection: { id: 's1', kind: 'ssh', name: 'server' } } };
  try {
    await body();
  } finally {
    delete globalThis.window;
  }
}

test('project list and lifecycle, each change announced so phones refresh', async () => {
  const { api, sent } = await world((method) =>
    method === 'project/list' ? { projects: [{ name: 'a', path: 'P', alias: null, hidden: false }] } : {}
  );
  assert.deepEqual(await api.listProjects(), [{ name: 'a', path: 'P', alias: null }]);
  await api.addProject('C:/a');
  await api.renameProject('C:/a', 'A');
  await api.removeProject('C:/a');
  const methods = sent().map(([m]) => m);
  assert.deepEqual(methods.slice(0, 2), ['project/list', 'project/create']);
  assert.ok(methods.includes('project/update') && methods.includes('project/delete'));
  assert.deepEqual(sent()[1][1], { path: 'C:/a' });
  assert.deepEqual(sent().find(([m]) => m === 'project/update')[1], { path: 'C:/a', alias: 'A' });
  await waitUntil(
    () => sent().filter(([m]) => m === 'ui/settings/announce').length === 3,
    'the three announces'
  );
  assert.equal(sent().filter(([m]) => m === 'ui/settings/announce').length, 3);
});

test('start calls compose the blank snapshot and publish it as the window shell snapshot', async () => {
  const { api, sent, ctx } = await world((method, params) => {
    if (method === 'project/taskWorkspace') return { path: 'T' };
    if (method === 'project/create') return { project: { path: params.path } };
    return {};
  });
  const seen = [];
  sessionLanesOf(ctx).shell.subscribe((snapshot) => seen.push(snapshot.cwd));
  assert.equal((await api.startTask()).cwd, 'T');
  assert.deepEqual(seen, ['T']);
  assert.equal(sessionLanesOf(ctx).shell.get().cwd, 'T');
  assert.equal((await api.startProject('C:/p')).currentProject, 'C:/p');
  assert.deepEqual(
    sent().map(([m]) => m),
    ['project/taskWorkspace', 'project/create', 'project/touch']
  );
});

test('file calls resolve the project folder first', async () => {
  const { api, sent } = await world();
  await api.listProjectDir('proj', 'src');
  await api.readProjectFile('proj', 'a.txt');
  await api.writeProjectFile('proj', 'a.txt', 'new', 'old', undefined, 'utf8');
  await api.statProjectFile('proj', 'a.txt');
  await api.createProjectEntry('proj', '', 'n', true);
  await api.renameProjectEntry('proj', 'a', 'b');
  await api.moveProjectEntry('proj', 'a', 'd');
  await api.copyProjectEntry('proj', 'a', 'd');
  await api.codeGraphQuery('proj', 'outline', 'x');
  const calls = sent().filter(([m]) => m !== 'project/directory');
  assert.deepEqual(calls, [
    ['projectFs/listDir', { root: 'F:/proj', rel: 'src' }],
    ['projectFs/readText', { root: 'F:/proj', rel: 'a.txt', maxChars: 2097152 }],
    [
      'projectFs/writeText',
      { root: 'F:/proj', rel: 'a.txt', content: 'new', expectedContent: 'old', encoding: 'utf8' },
    ],
    ['projectFs/stat', { root: 'F:/proj', rel: 'a.txt' }],
    ['projectFs/create', { root: 'F:/proj', relDir: '', name: 'n', directory: true }],
    ['projectFs/rename', { root: 'F:/proj', rel: 'a', newName: 'b' }],
    ['projectFs/move', { root: 'F:/proj', rel: 'a', targetDirRel: 'd' }],
    ['projectFs/copy', { root: 'F:/proj', rel: 'a', targetDirRel: 'd' }],
    ['project/codeGraph', { path: 'F:/proj', mode: 'outline', query: 'x' }],
  ]);
});

test('a file larger than one answer is read a window at a time from one read and joined', async () => {
  const windows = [
    { content: 'ab', encoding: 'utf8', readId: 'r1', nextChar: 2 },
    { content: 'cd', encoding: 'utf8', readId: 'r1', nextChar: 4 },
    { content: 'e', encoding: 'utf8' },
  ];
  const { api, sent } = await world((method, params) => {
    if (method !== 'projectFs/readText') return defaults(method, params);
    return windows[params.fromChar === undefined ? 0 : params.fromChar / 2];
  });
  assert.deepEqual(await api.readProjectFile('C:/outside', 'big.txt', 'tok'), { content: 'abcde', encoding: 'utf8' });
  assert.deepEqual(sent(), [
    ['projectFs/readText', { root: 'C:/outside', rel: 'big.txt', accessToken: 'tok', maxChars: 2097152 }],
    [
      'projectFs/readText',
      { root: 'C:/outside', rel: 'big.txt', accessToken: 'tok', readId: 'r1', fromChar: 2, maxChars: 2097152 },
    ],
    [
      'projectFs/readText',
      { root: 'C:/outside', rel: 'big.txt', accessToken: 'tok', readId: 'r1', fromChar: 4, maxChars: 2097152 },
    ],
  ]);
});

test('a one-file token goes to the core with the project path', async () => {
  const { api, sent } = await world();
  await api.readProjectFile('C:/outside', 'a.txt', 'tok');
  await api.writeProjectFile('C:/outside', 'a.txt', 'n', 'o', 'tok');
  await api.statProjectFile('C:/outside', 'a.txt', 'tok');
  await api.captureFileSnapshot('C:/outside', 'a.txt', 'tok');
  assert.deepEqual(sent(), [
    ['projectFs/readText', { root: 'C:/outside', rel: 'a.txt', accessToken: 'tok', maxChars: 2097152 }],
    [
      'projectFs/writeText',
      { root: 'C:/outside', rel: 'a.txt', content: 'n', expectedContent: 'o', accessToken: 'tok' },
    ],
    ['projectFs/stat', { root: 'C:/outside', rel: 'a.txt', accessToken: 'tok' }],
    ['projectFs/captureSnapshot', { root: 'C:/outside', rel: 'a.txt', accessToken: 'tok' }],
  ]);
});

test('a relative path or a server window gets no standalone folder', async () => {
  const refuse = (method, params) => {
    if (method === 'project/directory') throw refused;
    return defaults(method, params);
  };
  const local = await world(refuse);
  await assert.rejects(local.api.listProjectDir('relative', ''));
  assert.equal(local.sent().length, 1);
  const server = await world(refuse);
  await inServerWindow(async () => {
    await assert.rejects(server.api.listProjectDir('C:/loose', ''));
  });
  assert.equal(server.sent().length, 1);
});

test('trash: this PC through the window, a server window by its own trash', async () => {
  const local = await world();
  await local.api.trashProjectEntry('proj', 'a');
  assert.deepEqual(local.sent().at(-1), ['projectFs/trash', { root: 'F:/proj', rel: 'a', viaHost: true }]);
  const server = await world();
  await inServerWindow(async () => {
    await server.api.trashProjectEntry('proj', 'a', { permanent: true });
    assert.deepEqual(server.sent().at(-1), ['transfer/trash/entry', { path: 'F:/proj', rel: 'a', permanent: true }]);
    await assert.rejects(server.api.captureFileSnapshot('proj', 'a'), /not available for server files/);
  });
});

test('workspace search, replace, editor settings and recovery', async () => {
  const { api, sent } = await world();
  await api.searchWorkspaceText('proj', { query: 'q' });
  await api.replaceWorkspaceText('proj', { query: 'q' }, 'r', ['a']);
  await api.readEditorSettings('proj', 'a.ts', ' ');
  await api.projectRecovery('proj', { action: 'restore', id: '1', revision: '2' });
  const calls = sent().filter(([m]) => m !== 'project/directory' && m !== 'project/recoveryDirectory');
  assert.deepEqual(calls, [
    ['projectFs/searchText', { root: 'F:/proj', options: { query: 'q' } }],
    ['projectFs/replaceText', { root: 'F:/proj', options: { query: 'q' }, replacement: 'r', relPaths: ['a'] }],
    ['projectFs/readEditorSettings', { root: 'F:/proj', rel: 'a.ts' }],
    ['projectFs/recovery', { root: 'F:/recovery/proj', action: 'restore', id: '1', revision: '2' }],
  ]);
});

test('editor backups name the entry path', async () => {
  const { api, sent } = await world((method, params) =>
    method === 'projectFs/entryPath' ? { path: 'F:/proj/a.txt' } : defaults(method, params)
  );
  await api.readEditorBackup('proj', 'a.txt');
  await api.writeEditorBackup('proj', 'a.txt', 'c', 'e');
  await api.deleteEditorBackup('proj', 'a.txt', 'tok');
  const calls = sent().filter(([m]) => m !== 'project/directory');
  assert.deepEqual(calls, [
    ['projectFs/entryPath', { root: 'F:/proj', rel: 'a.txt' }],
    ['projectFs/backup/read', { sourcePath: 'F:/proj/a.txt' }],
    ['projectFs/entryPath', { root: 'F:/proj', rel: 'a.txt' }],
    ['projectFs/backup/write', { sourcePath: 'F:/proj/a.txt', content: 'c', expectedContent: 'e' }],
    ['projectFs/entryPath', { root: 'proj', rel: 'a.txt', accessToken: 'tok' }],
    ['projectFs/backup/delete', { sourcePath: 'F:/proj/a.txt' }],
  ]);
});

test('a path that is no Project answers as its own folder: every entry operation has it as root, trash included', async () => {
  const { api, sent } = await world((method, params) => {
    if (method === 'project/directory' && !params.standalone) throw refused;
    return defaults(method, params);
  });
  const folder = 'C:/loose/folder';
  await api.listProjectDir(folder, 'sub');
  assert.deepEqual(
    sent().map(([m]) => m),
    ['project/directory', 'project/directory', 'projectFs/listDir']
  );
  assert.deepEqual(sent()[1][1], { path: folder, standalone: true });
  assert.deepEqual(sent()[2][1], { root: folder, rel: 'sub' });
  await api.createProjectEntry(folder, '', 'a.txt', false);
  await api.renameProjectEntry(folder, 'a.txt', 'b.txt');
  await api.moveProjectEntry(folder, 'b.txt', 'sub');
  await api.copyProjectEntry(folder, 'sub/b.txt', '');
  await api.trashProjectEntry(folder, 'sub/b.txt');
  const roots = sent()
    .filter(([m]) => m !== 'project/directory')
    .map(([m, p]) => [m, p.root ?? p.path]);
  assert.deepEqual(roots, [
    ['projectFs/listDir', folder],
    ['projectFs/create', folder],
    ['projectFs/rename', folder],
    ['projectFs/move', folder],
    ['projectFs/copy', folder],
    ['projectFs/trash', folder],
  ]);
});
