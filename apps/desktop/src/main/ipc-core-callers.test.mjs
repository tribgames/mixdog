import assert from 'node:assert/strict';
import { mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, join, relative } from 'node:path';
import test from 'node:test';
import { DESKTOP_IPC } from '../shared/contract';
import { registerFileDialogIpc } from './ipc-file-dialogs';
import { registerProjectIpc } from './ipc-projects';
import { registerSessionIpc } from './ipc-sessions';
import { registerSourceControlIpc } from './ipc-source-control';

const anything = new Proxy({}, { get: () => async () => null });

function fakeCore(answers = {}) {
  const calls = [];
  return {
    calls,
    async call(method, params) {
      calls.push([method, params]);
      const answer = answers[method];
      if (answer instanceof Error) throw answer;
      return typeof answer === 'function' ? answer(params) : answer;
    },
  };
}

const blobAnswers = { 'blob/read': new Error('blobNotFound'), 'blob/put': (params) => ({ received: params.digest }) };

function register(registration, options) {
  const handlers = new Map();
  registration({ handle: (channel, listener) => handlers.set(channel, listener), ...options });
  return (channel, ...args) => handlers.get(channel)({}, ...args);
}

function projectIpc(core, openPath = async () => '') {
  const opened = [];
  const invoke = register(registerProjectIpc, {
    host: {},
    shell: {
      openPath: async (file) => {
        opened.push(file);
        return openPath(file);
      },
    },
    invokeDesktopOperation: async () => null,
    operations: anything,
    core,
  });
  return { invoke, opened };
}

test('a chat link asks the core and hands only an answered file or folder to the operating system', async () => {
  let answer = { result: 'file', path: '/p/out/scan.tif' };
  const core = fakeCore({ 'desktop/localLink/open': () => answer });
  const { invoke, opened } = projectIpc(core);
  assert.equal(await invoke(DESKTOP_IPC.openLocalFileLink, '/p', 'out/scan.tif'), 'file');
  assert.deepEqual(core.calls.at(-1), ['desktop/localLink/open', { projectPath: '/p', href: 'out/scan.tif' }]);
  answer = { result: 'folder', path: '/p/out' };
  assert.equal(await invoke(DESKTOP_IPC.openLocalFileLink, '/p', 'out/', '/p/out'), 'folder');
  assert.deepEqual(core.calls.at(-1)[1], { projectPath: '/p', href: 'out/', confirmedPath: '/p/out' });
  assert.deepEqual(opened, ['/p/out/scan.tif', '/p/out']);
  answer = { result: 'editor' };
  assert.equal(await invoke(DESKTOP_IPC.openLocalFileLink, '/p', 'a.ts'), 'editor');
  answer = { confirmationPath: '/p/setup.exe' };
  assert.deepEqual(await invoke(DESKTOP_IPC.openLocalFileLink, '/p', 'setup.exe'), {
    confirmationPath: '/p/setup.exe',
  });
  assert.equal(opened.length, 2, 'an editor answer and a confirmation request launch nothing');
});

test('a chat link reports the operating system failure and the core refusal, and fails without a core', async () => {
  const failing = projectIpc(
    fakeCore({ 'desktop/localLink/open': { result: 'file', path: '/p/a.zip' } }),
    async () => 'No application is associated with this file.'
  );
  await assert.rejects(failing.invoke(DESKTOP_IPC.openLocalFileLink, '/p', 'a.zip'), {
    message: 'Unable to open file: No application is associated with this file.',
  });
  const refused = projectIpc(
    fakeCore({ 'desktop/localLink/open': new Error('The file path escapes the project directory.') })
  );
  await assert.rejects(refused.invoke(DESKTOP_IPC.openLocalFileLink, '/p', '../'), /escapes the project directory/);
  assert.deepEqual(refused.opened, []);
  await assert.rejects(
    projectIpc(null).invoke(DESKTOP_IPC.openLocalFileLink, '/p', 'a'),
    /core connection is not available/
  );
});

function fileDialogIpc(core) {
  return register(registerFileDialogIpc, {
    window: {},
    app: {},
    dialog: {
      showOpenDialog: async () => ({ canceled: true, filePaths: [] }),
      showSaveDialog: async () => ({ canceled: false, filePath: '/home/me/out.txt' }),
    },
    invokeDesktopOperation: async () => null,
    nativeT: (key) => key,
    describeLocalPaths: async () => [],
    core,
  });
}

test('"Save as" data is written by the core, as a blob, to the path the user chose', async () => {
  const core = fakeCore({ ...blobAnswers, 'desktop/userFile/write': { bytes: 2 } });
  assert.equal(await fileDialogIpc(core)(DESKTOP_IPC.saveFileAs, 'data:text/plain;base64,aGk=', 'out.txt'), true);
  const put = core.calls.find(([method]) => method === 'blob/put')[1];
  assert.equal(Buffer.from(put.bytesB64, 'base64').toString(), 'hi');
  assert.deepEqual(core.calls.at(-1), [
    'desktop/userFile/write',
    { path: '/home/me/out.txt', dataBase64: { $blobRef: put.digest, as: 'base64' } },
  ]);
});

test('"Save as" without a core fails before anything is written', async () => {
  await assert.rejects(
    fileDialogIpc(null)(DESKTOP_IPC.saveFileAs, 'data:text/plain;base64,aGk=', 'out.txt'),
    /core connection is not available/
  );
});

function sourceControlIpc(core, openPath = async () => '', app = {}) {
  const opened = [];
  const invoke = register(registerSourceControlIpc, {
    app,
    operations: anything,
    shell: {
      openPath: async (file) => {
        opened.push(file);
        return openPath(file);
      },
      showItemInFolder() {},
    },
    grantedFile: async () => ({}),
    describeLocalPaths: async (paths) => paths.map((absolutePath) => ({ absolutePath })),
    core,
  });
  return { invoke, opened };
}

/** A file the core answers as the one it wrote. */
async function writtenFile(t, name) {
  const directory = await realpath(await mkdtemp(join(tmpdir(), 'mixdog-attachment-')));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const file = join(directory, name);
  await writeFile(file, 'x');
  return file;
}

test('an attachment is written by the core (the data URL as a blob) and opened or staged from the path it answers', async (t) => {
  const file = await writtenFile(t, 'report-1.pdf');
  const core = fakeCore({ ...blobAnswers, 'desktop/attachment/write': { path: file } });
  const { invoke, opened } = sourceControlIpc(core);
  await invoke(DESKTOP_IPC.openAttachmentFile, 'data:application/pdf;base64,JVBERg==', 'report.pdf');
  assert.deepEqual(opened, [file]);
  const put = core.calls.find(([method]) => method === 'blob/put')[1];
  assert.equal(Buffer.from(put.bytesB64, 'base64').toString(), 'data:application/pdf;base64,JVBERg==');
  assert.deepEqual(core.calls.at(-1), [
    'desktop/attachment/write',
    { dataUrl: { $blobRef: put.digest, as: 'text' }, name: 'report.pdf' },
  ]);
  assert.deepEqual(
    await invoke(DESKTOP_IPC.stageAttachmentFile, 'data:application/pdf;base64,JVBERg==', 'report.pdf'),
    { absolutePath: file }
  );
  assert.equal(opened.length, 1, 'staging opens nothing');
});

test('a workbook with macros, which the core writes for no other app, is staged for Mixdog in one private folder', async (t) => {
  const temp = await mkdtemp(join(tmpdir(), 'mixdog-stage-'));
  t.after(() => rm(temp, { recursive: true, force: true }));
  const core = fakeCore({ ...blobAnswers, 'desktop/attachment/write': new Error('attachment type cannot be opened.') });
  const { invoke, opened } = sourceControlIpc(core, undefined, { getPath: () => temp });
  const url = `data:application/vnd.ms-excel.sheet.macroEnabled.12;base64,${Buffer.from('PK').toString('base64')}`;
  const { absolutePath } = await invoke(DESKTOP_IPC.stageAttachmentFile, url, 'My book.xlsm');
  assert.match(basename(absolutePath), /^My-book-[0-9a-f]{16}\.xlsm$/);
  assert.match(relative(temp, absolutePath), /^mixdog-attachments-[^\\/]+[\\/]My-book/);
  assert.equal(await readFile(absolutePath, 'utf8'), 'PK');
  assert.deepEqual(await invoke(DESKTOP_IPC.stageAttachmentFile, url, 'My book.xlsm'), { absolutePath });
  await assert.rejects(invoke(DESKTOP_IPC.openAttachmentFile, url, 'My book.xlsm'), /cannot be opened/);
  assert.deepEqual(opened, []);
});

test('a pressed attachment that can carry a macro asks before it opens; its menu entry and a plain document do not', async (t) => {
  const press = async (name, ...rest) => {
    const file = await writtenFile(t, name);
    const { invoke, opened } = sourceControlIpc(
      fakeCore({ ...blobAnswers, 'desktop/attachment/write': { path: file } })
    );
    const open = (...args) => invoke(DESKTOP_IPC.openAttachmentFile, 'data:x/y;base64,AA==', name, ...args);
    return { file, opened, open, answer: await open(...rest) };
  };
  const book = await press('old.xls', undefined, 'link');
  assert.deepEqual([book.answer, book.opened], [{ confirmationPath: book.file }, []]);
  assert.equal(await book.open(book.file, 'link'), undefined);
  assert.deepEqual(book.opened, [book.file]);
  assert.equal((await press('old.xls')).opened.length, 1);
  assert.equal((await press('report.docx', undefined, 'link')).opened.length, 1);
});

test('an attachment the core refuses is not opened, and without a core nothing is written', async () => {
  const refusing = sourceControlIpc(
    fakeCore({ ...blobAnswers, 'desktop/attachment/write': new Error('This attachment type cannot be opened.') })
  );
  await assert.rejects(
    refusing.invoke(DESKTOP_IPC.openAttachmentFile, 'data:text/x-sh;base64,AA==', 'run.sh'),
    /cannot be opened/
  );
  assert.deepEqual(refusing.opened, []);
  await assert.rejects(
    sourceControlIpc(null).invoke(DESKTOP_IPC.openAttachmentFile, 'data:text/plain;base64,AA==', 'a.txt'),
    /core connection is not available/
  );
});

test('an attachment thumbnail is the core data URL for the content hash', async () => {
  const ref = 'a'.repeat(64);
  const core = fakeCore({ 'desktop/attachment/thumbnail': { dataUrl: 'data:image/jpeg;base64,AAAA' } });
  const invoke = register(registerSessionIpc, {
    host: {},
    invokeDesktopOperation: async () => null,
    browserHost: null,
    core,
  });
  assert.equal(await invoke(DESKTOP_IPC.readAttachmentThumbnail, ref), 'data:image/jpeg;base64,AAAA');
  assert.deepEqual(core.calls, [['desktop/attachment/thumbnail', { attachmentRef: ref }]]);
  const none = register(registerSessionIpc, {
    host: {},
    invokeDesktopOperation: async () => null,
    browserHost: null,
    core: null,
  });
  await assert.rejects(none(DESKTOP_IPC.readAttachmentThumbnail, ref), /core connection is not available/);
});
