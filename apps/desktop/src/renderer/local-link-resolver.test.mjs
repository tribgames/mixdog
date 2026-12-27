import assert from 'node:assert/strict';
import test from 'node:test';
import { resolveLocalLink, resolveLocalLinkForOpen, verifyLocalLink } from './local-link-resolver.ts';

const PROJECT = 'C:/Project/conversation';
const OTHER = 'C:/Project/other';

function makeApi(entries, gate) {
  const calls = [];
  const api = {
    listProjects: async () => {
      calls.push(['listProjects']);
      return Object.keys(entries).map((path) => ({ path, name: path }));
    },
    statProjectFile: async (project, path) => {
      calls.push(['statProjectFile', project, path]);
      await gate?.promise;
      if (entries[project]?.includes(path)) return { size: 1, mtimeMs: 1 };
      throw Object.assign(new Error(`ENOENT: ${project}/${path}`), { code: 'ENOENT' });
    },
    searchProjectFiles: async (project, query) => {
      calls.push(['searchProjectFiles', project, query]);
      return entries[project] || [];
    },
  };
  return { api, calls };
}

function installApi(t, entries, gate) {
  const { api, calls } = makeApi(entries, gate);
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'window');
  const window = { mixdogDesktop: api };
  Object.defineProperty(globalThis, 'window', { configurable: true, value: window });
  t.after(() => {
    if (previous) Object.defineProperty(globalThis, 'window', previous);
    else delete globalThis.window;
  });
  return Object.assign(calls, { window });
}

test('verification resolves in the conversation Project first, then in other Projects', async (t) => {
  const calls = installApi(t, { [PROJECT]: ['src/app.ts'], [OTHER]: ['lib/other.ts'] });
  assert.deepEqual(await verifyLocalLink(PROJECT, 'app.ts'), { project: PROJECT, path: 'src/app.ts' });
  // Found in its own Project: other Projects are never listed or searched.
  assert.ok(calls.every(([method, project]) => method !== 'listProjects' && project === PROJECT));

  calls.length = 0;
  assert.deepEqual(await verifyLocalLink(PROJECT, 'other.ts'), { project: OTHER, path: 'lib/other.ts' });
  assert.deepEqual(
    calls.filter(([method]) => method === 'searchProjectFiles'),
    [
      ['searchProjectFiles', PROJECT, 'other.ts'],
      ['searchProjectFiles', OTHER, 'other.ts'],
    ]
  );
  await assert.rejects(verifyLocalLink(PROJECT, 'nowhere.ts'), /File not found/);
});

test('a click on a verified outside-file link describes it again instead of reusing its old token', async (t) => {
  const calls = installApi(t, { [PROJECT]: ['src/app.ts'] });
  calls.window.mixdogDesktop.resolveLocalPaths = async (paths) => {
    calls.push(['resolveLocalPaths', ...paths]);
    return [{ absolutePath: paths[0], projectPath: 'C:/Outside', relPath: 'note.txt', accessToken: 'current' }];
  };
  const stale = { project: 'C:/Outside', path: 'note.txt', accessToken: 'evicted' };
  assert.deepEqual(await resolveLocalLinkForOpen(stale, PROJECT, 'C:/Outside/note.txt'), {
    project: 'C:/Outside',
    path: 'note.txt',
    accessToken: 'current',
  });
  assert.deepEqual([...calls], [['resolveLocalPaths', 'C:/Outside/note.txt']]);

  calls.length = 0;
  const inProject = { project: PROJECT, path: 'src/app.ts' };
  assert.equal(
    await resolveLocalLinkForOpen(inProject, PROJECT, 'app.ts'),
    inProject,
    'a Project file reuses its location'
  );
  assert.deepEqual([...calls], []);
});

test('an outside path is described as a chat link: its folder is the root, the file carries no token', async (t) => {
  const calls = installApi(t, { [PROJECT]: ['src/app.ts'] });
  const asked = [];
  calls.window.mixdogDesktop.resolveLocalPaths = async (...args) => {
    asked.push(args);
    const [[path]] = args;
    return path.endsWith('/docs')
      ? [{ absolutePath: path, dir: true, name: 'docs', size: 0 }]
      : [{ absolutePath: path, projectPath: 'C:/Outside/docs', relPath: 'note.txt' }];
  };
  assert.deepEqual(await resolveLocalLink(PROJECT, 'C:/Outside/docs', 'sess'), {
    project: 'C:/Outside/docs',
    path: '.',
    directory: true,
  });
  const file = await resolveLocalLink(PROJECT, 'C:/Outside/docs/note.txt');
  assert.deepEqual(file, { project: 'C:/Outside/docs', path: 'note.txt' });
  // A verified outside file is reused on click like any other.
  assert.equal(await resolveLocalLinkForOpen(file, PROJECT, 'x'), file);
  assert.deepEqual(asked, [
    [['C:/Outside/docs'], 'sess', { chatLink: true }],
    [['C:/Outside/docs/note.txt'], undefined, { chatLink: true }],
  ]);
});

test('a conversation folder that is not a registered Project opens its files by absolute path', async (t) => {
  const calls = installApi(t, {});
  const resolved = [];
  Object.assign(calls.window.mixdogDesktop, {
    statProjectFile: async () => {
      throw Object.assign(new Error('Project is not available.'), { code: 'PROJECT_UNAVAILABLE' });
    },
    resolveLocalPaths: async ([absolutePath]) => {
      resolved.push(absolutePath);
      return [
        {
          absolutePath,
          name: 'deck.pptx',
          dir: false,
          size: 1,
          projectPath: 'C:/Project/sample',
          relPath: 'out/A/deck.pptx',
        },
      ];
    },
  });
  const expected = { project: 'C:/Project/sample', path: 'out/A/deck.pptx' };
  assert.deepEqual(await resolveLocalLink('C:\\Project\\sample\\out\\A', 'deck.pptx'), expected);
  assert.deepEqual(
    await resolveLocalLink('C:\\Project\\sample\\out\\A', 'C:\\Project\\sample\\out\\A\\deck.pptx'),
    expected
  );
  assert.deepEqual(resolved, ['C:/Project/sample/out/A/deck.pptx', 'C:/Project/sample/out/A/deck.pptx']);
});

test('an access refusal while searching another Project is reported, not turned into a miss', async (t) => {
  const GUARDED = 'C:/Project/guarded';
  const calls = installApi(t, { [PROJECT]: [], [GUARDED]: ['docs/found.md'], [OTHER]: [] });
  const statFile = calls.window.mixdogDesktop.statProjectFile;
  calls.window.mixdogDesktop.statProjectFile = async (project, path) => {
    if (project === GUARDED) throw new Error('Path resolves outside the project.');
    return statFile(project, path);
  };
  await assert.rejects(resolveLocalLink(PROJECT, 'docs/found.md'), /Path resolves outside the project/);
});

test('a refusal is told by its code: a file name or message wording never turns it into a miss', async (t) => {
  const calls = installApi(t, { [PROJECT]: [], [OTHER]: [] });
  // Access was denied in a folder whose name spells ENOENT: still the answer.
  const denied = Object.assign(new Error("EACCES: permission denied, scandir 'C:/ENOENT/docs'"), { code: 'EACCES' });
  calls.window.mixdogDesktop.searchProjectFiles = async (project) => {
    if (project === OTHER) throw denied;
    return [];
  };
  await assert.rejects(resolveLocalLink(PROJECT, 'docs/found.md'), (error) => error === denied);

  // A different refusal that merely says "Project is not available" is not a missing Project.
  const refused = Object.assign(new Error('Project is not available.'), { code: 'EACCES' });
  calls.window.mixdogDesktop.statProjectFile = async () => {
    throw refused;
  };
  await assert.rejects(resolveLocalLink(PROJECT, 'docs/found.md'), (error) => error === refused);

  // The codes are enough, whatever the message says.
  calls.window.mixdogDesktop.statProjectFile = async () => {
    throw Object.assign(new Error('registry has no such entry'), { code: 'PROJECT_UNAVAILABLE' });
  };
  calls.window.mixdogDesktop.resolveLocalPaths = async ([absolutePath]) => [
    { absolutePath, projectPath: 'C:/Project/sample', relPath: 'docs/found.md' },
  ];
  assert.deepEqual(await resolveLocalLink(PROJECT, 'docs/found.md'), {
    project: 'C:/Project/sample',
    path: 'docs/found.md',
  });
  calls.window.mixdogDesktop.statProjectFile = async () => {
    throw Object.assign(new Error('gone'), { code: 'ENOENT' });
  };
  calls.window.mixdogDesktop.searchProjectFiles = async () => [];
  await assert.rejects(resolveLocalLink(PROJECT, 'docs/found.md'), /File not found in the Project/);
});

test('verification never asks the host about a path on a server; a click does', async (t) => {
  const calls = installApi(t, { [PROJECT]: ['src/app.ts'] });
  calls.window.mixdogDesktop.resolveLocalPaths = async ([absolutePath], _session, options) => {
    calls.push(['resolveLocalPaths', absolutePath, options]);
    return [{ absolutePath, projectPath: '//evil/share', relPath: 'a.txt' }];
  };
  for (const path of [
    '\\\\evil\\share\\a.txt',
    '//evil/share/a.txt',
    '/\\evil\\share\\a.txt',
    '\\\\?\\UNC\\evil\\share\\a.txt',
    '%5C%5Cevil%5Cshare%5Ca.txt',
    'file://evil/share/a.txt',
    'file:\\\\evil\\share\\a.txt',
    'file:////evil/share/a.txt',
    'file://localhost//evil/share/a.txt',
  ]) {
    await assert.rejects(verifyLocalLink(PROJECT, path), undefined, path);
  }
  assert.deepEqual([...calls], []);
  await resolveLocalLink(PROJECT, '\\\\evil\\share\\a.txt');
  assert.deepEqual([...calls], [['resolveLocalPaths', '//evil/share/a.txt', { chatLink: true, allowNetwork: true }]]);
});
