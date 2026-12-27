import test from 'node:test';
import assert from 'node:assert/strict';
import { chmod, mkdir, mkdtemp, realpath, rm, stat, symlink, writeFile } from 'node:fs/promises';
import { basename, dirname, join, resolve } from 'node:path';
import { randomUUID } from 'node:crypto';
import { tmpdir } from 'node:os';
import { DESKTOP_IPC } from '../shared/contract';
import { ipcErrorFromEnvelope } from '../shared/coded-error';
import { launchFile, pressedLinkAsks } from './file-launch';
import { registerDesktopIpc } from './ipc';
import { projectEntryPathIn } from './project-entry-path';
import { LocalAccessDeniedError } from './local-access-denied';
import { SELECTED_FILE_GRANT_UNAVAILABLE } from '../shared/file-error-codes';

// The core's grant store (grantDescribe / grantRedeem) is answered here by a minimal stand-in: a file outside every
// Project described with grant gets a token; a chat link (grant false) gets none.
function fakeGrants() {
  const granted = new Map();
  const described = [];
  return {
    described,
    async describe(paths, grant) {
      described.push(...paths);
      const rows = [];
      for (const path of paths) {
        const absolutePath = resolve(path);
        if (/^[\\/]{2}/.test(path)) {
          rows.push({ absolutePath, name: basename(absolutePath), dir: true, size: 0 });
          continue;
        }
        const info = await stat(absolutePath);
        const row = {
          absolutePath,
          name: basename(absolutePath),
          dir: info.isDirectory(),
          size: Number(info.size) || 0,
        };
        if (!row.dir) {
          row.projectPath = dirname(absolutePath);
          row.relPath = basename(absolutePath);
          if (grant) {
            row.accessToken = randomUUID();
            granted.set(row.accessToken, absolutePath);
          }
        }
        rows.push(row);
      }
      return rows;
    },
    async requireGrant(token, projectPath, relPath) {
      const file = granted.get(token);
      if (!file)
        throw new LocalAccessDeniedError(
          'The selected-file permission is unavailable.',
          SELECTED_FILE_GRANT_UNAVAILABLE
        );
      if (resolve(projectPath, relPath) !== file)
        throw new LocalAccessDeniedError('The selected-file permission does not match this path.');
      return { root: dirname(file), rel: basename(file), absolute: file };
    },
  };
}

async function fixture(t) {
  const directory = await mkdtemp(join(tmpdir(), 'mixdog-file-links-'));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const project = join(directory, 'project');
  await mkdir(join(project, 'output'), { recursive: true });
  const handlers = new Map();
  const mainFrame = {};
  const webContents = { mainFrame, isDestroyed: () => false, send() {}, on() {}, once() {}, removeListener() {} };
  const opened = [];
  const revealed = [];
  const trashed = [];
  const grants = fakeGrants();
  const remove = registerDesktopIpc(
    { webContents, isDestroyed: () => false, on() {}, removeListener() {} },
    {
      subscribe: () => () => {},
      subscribeSessionStates: () => () => {},
      listProjects: async () => [],
      // No folder is a registered Project here.
      ...Object.fromEntries(
        [
          'projectDirectory',
          'listProjectDir',
          'readProjectTextFile',
          'writeProjectTextFile',
          'statProjectFile',
          'createProjectEntry',
          'renameProjectEntry',
          'moveProjectEntry',
          'copyProjectEntry',
          'projectEntryPath',
        ].map((name) => [
          name,
          async () => {
            // Uncoded, as an older runtime without listProjectsStrict refuses.
            throw new Error('Project is not available.');
          },
        ])
      ),
      invokeDesktopOperation: async (method, args) => {
        // A folder outside every Project is a root of its own; the core claims a trashed path, then the OS trash takes it.
        if (method === 'standaloneRoot') return (await stat(args[0]).catch(() => null))?.isDirectory() ? args[0] : null;
        if (method === 'trashProjectEntryIn') return void trashed.push(projectEntryPathIn(...args));
        if (method === 'grantDescribe') return grants.describe(args[0], args[1] !== false);
        if (method === 'grantRedeem') return grants.requireGrant(...args);
        if (method === 'statProjectFileIn') {
          const info = await stat(projectEntryPathIn(...args));
          return { mtimeMs: info.mtimeMs, size: info.size, directory: info.isDirectory() };
        }
        throw new Error(`unexpected operation ${method}`);
      },
    },
    {
      app: { quit() {} },
      ipcMain: {
        handle: (channel, listener) => handlers.set(channel, listener),
        removeHandler: (channel) => handlers.delete(channel),
        on() {},
        removeListener() {},
      },
      dialog: { showOpenDialog: async () => ({ canceled: true, filePaths: [] }) },
      shell: {
        openPath: async (file) => {
          opened.push(file);
          return '';
        },
        openExternal: async () => {},
        showItemInFolder: (file) => revealed.push(file),
        trashItem: async (file) => trashed.push(file),
      },
    }
  );
  t.after(remove);
  const event = { sender: webContents, senderFrame: mainFrame };
  return {
    described: grants.described,
    directory,
    project,
    opened,
    revealed,
    trashed,
    event,
    handlers,
  };
}

test('reveal validates the project boundary and reveals the real file', async (t) => {
  const f = await fixture(t);
  const file = join(f.project, 'output', 'report.pdf');
  await writeFile(file, 'sample');
  const reveal = f.handlers.get(DESKTOP_IPC.revealFile);
  await reveal(f.event, f.project, 'output/report.pdf');
  assert.deepEqual(
    f.revealed.map((p) => p.replace(/\\/g, '/')),
    [file.replace(/\\/g, '/')]
  );
  await assert.rejects(async () => reveal(f.event, f.project, '../outside.pdf'));
  // A token main does not grant is refused with its code in the IPC envelope.
  assert.equal(
    ipcErrorFromEnvelope(await reveal(f.event, f.project, '../../outside.pdf', 'bad-token')).code,
    'SELECTED_FILE_GRANT_UNAVAILABLE'
  );
  assert.equal(f.revealed.length, 1);
  assert.deepEqual(f.opened, []);
});

test('external selected executables need the same confirmation through editor IPC', async (t) => {
  const f = await fixture(t);
  const file = join(f.directory, 'external.exe');
  await writeFile(file, 'sample');
  const [target] = await f.handlers.get(DESKTOP_IPC.resolveLocalPaths)(f.event, [file]);
  const open = (confirmedPath) =>
    f.handlers.get(DESKTOP_IPC.openFilePath)(
      f.event,
      target.projectPath,
      target.relPath,
      target.accessToken,
      confirmedPath
    );
  const canonical = await realpath(file);
  assert.deepEqual(await open(), { confirmationPath: canonical });
  assert.deepEqual(f.opened, []);
  await open(canonical);
  assert.deepEqual(f.opened, [canonical]);
});

test('a launch offered for any file type asks first, even for a type no list marks as risky', async (t) => {
  const f = await fixture(t);
  const file = join(f.directory, 'tool.py');
  await writeFile(file, 'print(1)');
  const [target] = await f.handlers.get(DESKTOP_IPC.resolveLocalPaths)(f.event, [file]);
  const open = (confirmedPath, alwaysConfirm) =>
    f.handlers.get(DESKTOP_IPC.openFilePath)(
      f.event,
      target.projectPath,
      target.relPath,
      target.accessToken,
      confirmedPath,
      alwaysConfirm
    );
  const canonical = await realpath(file);
  assert.deepEqual(await open(undefined, true), { confirmationPath: canonical });
  assert.deepEqual(f.opened, [], 'nothing runs before the answer');
  await open(canonical, true);
  assert.deepEqual(f.opened, [canonical]);
});

const openOffered = async (f, file, alwaysConfirm = true, confirmedPath = undefined) => {
  const [target] = await f.handlers.get(DESKTOP_IPC.resolveLocalPaths)(f.event, [file]);
  return f.handlers.get(DESKTOP_IPC.openFilePath)(
    f.event,
    target.projectPath,
    target.relPath,
    target.accessToken,
    confirmedPath,
    alwaysConfirm
  );
};

test('a launch offered for any file type opens a picture without asking', async (t) => {
  const f = await fixture(t);
  const picture = join(f.directory, 'shot.png');
  await writeFile(picture, 'png');
  assert.equal(await openOffered(f, picture), undefined);
  assert.deepEqual(f.opened, [await realpath(picture)]);
});

test('a launch offered for any file type asks before a text file, XML included', async (t) => {
  const f = await fixture(t);
  for (const name of ['note.md', 'data.xml', 'macros.xlsm']) {
    const file = join(f.directory, name);
    await writeFile(file, 'sample');
    assert.deepEqual(await openOffered(f, file), { confirmationPath: await realpath(file) }, name);
  }
  assert.deepEqual(f.opened, []);
});

test('a pressed link asks before any file that may carry a script or macros leaves for another app', async (t) => {
  const f = await fixture(t);
  const sample = async (name) => {
    const file = join(f.directory, name);
    await writeFile(file, 'sample');
    return file;
  };
  for (const extension of 'doc xls ppt odt ods odp rtf svg xml html htm yaml docm xlsm py exe'.split(' ')) {
    const file = await sample(`a.${extension}`);
    const canonical = await realpath(file);
    assert.deepEqual(await openOffered(f, file, 'link'), { confirmationPath: canonical }, extension);
  }
  assert.deepEqual(f.opened, []);
  const page = join(f.directory, 'a.html');
  await openOffered(f, page, 'link', await realpath(page));
  assert.deepEqual(f.opened, [await realpath(page)], 'the answer opens it');
  f.opened.length = 0;
  for (const extension of 'pdf docx dotx xlsx pptx png jpg gif webp mp3 mp4 txt md csv tsv log json'.split(' ')) {
    assert.equal(await openOffered(f, await sample(`b.${extension}`), 'link'), undefined, extension);
  }
  assert.equal(f.opened.length, 17);
  if (process.platform !== 'win32') {
    const script = await sample('c.txt');
    await chmod(script, 0o755);
    assert.deepEqual(await openOffered(f, script, 'link'), { confirmationPath: await realpath(script) });
  }
});

test('a pressed link is judged by the file it leads to, not by its name', async (t) => {
  const directory = await mkdtemp(join(tmpdir(), 'mixdog-link-target-'));
  try {
    const target = join(directory, 'b.html');
    await writeFile(target, 'sample');
    const link = join(directory, 'a.docx');
    try {
      await symlink(target, link, 'file');
    } catch (error) {
      if (error.code !== 'EPERM') throw error;
      t.skip('this Windows account may not make file symlinks');
      return;
    }
    assert.deepEqual(await launchFile(link, assert.fail, undefined, 'link'), {
      confirmationPath: await realpath(target),
    });
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('a pressed link that turns out to lead to a web page or to a server asks first', () => {
  assert.equal(pressedLinkAsks('C:\\work\\a.docx', 'C:\\work\\b.html'), true);
  assert.equal(pressedLinkAsks('C:\\work\\a.txt', 'C:\\work\\b.html'), true);
  assert.equal(pressedLinkAsks('C:\\work\\a.html', 'C:\\work\\b.txt'), false);
  assert.equal(pressedLinkAsks('\\\\host\\work\\a.txt', '\\\\host\\work\\a.txt'), true);
  assert.equal(pressedLinkAsks('C:\\work\\a.docx', '\\\\host\\share\\a.docx'), true);
  assert.equal(pressedLinkAsks('\\\\host\\work\\a.docx', '\\\\host\\work\\a.docx'), false);
});

test('a chat link to a server is described only for the user opening it', async (t) => {
  const f = await fixture(t);
  const describe = async (...args) => {
    const reply = await f.handlers.get(DESKTOP_IPC.resolveLocalPaths)(f.event, ...args);
    const error = ipcErrorFromEnvelope(reply);
    if (error) throw error;
    return reply;
  };
  for (const path of [
    '\\\\evil\\share\\a.txt',
    '//evil/share/a.txt',
    '/\\evil/share/a.txt',
    ' \\\\evil\\share\\a.txt',
  ]) {
    await assert.rejects(describe([path], undefined, { chatLink: true }), undefined, path);
    await assert.rejects(describe([join(f.directory), path], undefined, { chatLink: true }), undefined, path);
  }
  assert.deepEqual(f.described, [], 'the core was never asked');
  await describe(['//evil/share/a'], undefined, { chatLink: true, allowNetwork: true });
  await describe(['//evil/share/a']);
  assert.deepEqual(f.described, ['//evil/share/a', '//evil/share/a']);
});
