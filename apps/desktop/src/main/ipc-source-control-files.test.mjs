import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readdir, rm, symlink, utimes, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import test from 'node:test';
import { DESKTOP_IPC } from '../shared/contract';
import { createAttachmentFolder, removeStaleAttachmentFolders } from './attachment-temp';
import { registerSourceControlIpc } from './ipc-source-control';

function setup(temp = tmpdir()) {
  const handlers = new Map();
  const opened = [];
  const revealed = [];
  registerSourceControlIpc({
    app: { getPath: () => temp },
    handle: (channel, listener) => handlers.set(channel, listener),
    shell: {
      openPath: async (file) => {
        opened.push(file);
        return '';
      },
      showItemInFolder: (file) => revealed.push(file),
    },
    grantedFile: async () => ({}),
    describeLocalPaths: async () => [],
    core: null,
  });
  return { call: (channel, ...args) => handlers.get(channel)({}, ...args), opened, revealed };
}

test('a link inside the repository that leads outside it is neither opened nor revealed', async () => {
  const base = await mkdtemp(join(tmpdir(), 'scm-link-'));
  try {
    const repo = join(base, 'repo');
    const outside = join(base, 'outside');
    await mkdir(repo);
    await mkdir(outside);
    await writeFile(join(outside, 'secret.txt'), 'x');
    await writeFile(join(repo, 'ok.txt'), 'x');
    await symlink(outside, join(repo, 'link'), 'junction');
    const { call, opened, revealed } = setup();
    await assert.rejects(call(DESKTOP_IPC.openFilePath, repo, 'link/secret.txt'), /outside the project/);
    await assert.rejects(call(DESKTOP_IPC.revealFile, repo, 'link/secret.txt'), /outside the project/);
    assert.deepEqual(opened, []);
    assert.deepEqual(revealed, []);
    await call(DESKTOP_IPC.openFilePath, repo, 'ok.txt');
    await call(DESKTOP_IPC.revealFile, repo, 'gone.txt');
    assert.equal(opened.length, 1);
    assert.equal(revealed.length, 1);
  } finally {
    await rm(base, { recursive: true, force: true });
  }
});

test('an attachment image is written into a fresh folder, never one that already exists in the temp folder', async () => {
  const temp = await mkdtemp(join(tmpdir(), 'scm-temp-'));
  try {
    const planted = join(temp, 'mixdog-attachments');
    await mkdir(planted);
    const { call, opened } = setup(temp);
    await call(DESKTOP_IPC.openAttachmentImage, 'data:image/png;base64,iVBORw0KGgo=', 'a');
    assert.equal(opened.length, 1);
    assert.notEqual(dirname(opened[0]), planted);
    assert.deepEqual(await readdir(planted), []);
  } finally {
    await rm(temp, { recursive: true, force: true });
  }
});

test('a start removes only the attachment folders unused for 7 days that no running instance owns', async (t) => {
  const temp = await mkdtemp(join(tmpdir(), 'scm-sweep-'));
  t.after(() => rm(temp, { recursive: true, force: true }));
  const now = new Date();
  const old = new Date(now.getTime() - 8 * 24 * 60 * 60 * 1_000);
  // Named by the digest of 'x', as Mixdog names what it writes.
  const file = 'image-2d711642b726b044.png';
  const make = async (folder, { written = old, opened = old, name = file, content = 'x' } = {}) => {
    await writeFile(join(folder, name), content);
    await utimes(join(folder, name), opened, written);
    await utimes(folder, old, old);
    return basename(folder);
  };
  const named = async (name, times) => {
    await mkdir(join(temp, name));
    return make(join(temp, name), times);
  };
  // Above every platform's pid range, so no process has it.
  await named('mixdog-attachments-a1B2c3');
  await named('mixdog-attachments-999999999-a1B2c3');
  const kept = [
    await named('mixdog-attachments'),
    await make(await createAttachmentFolder(temp)),
    await named('mixdog-attachments-999999999-written', { written: now }),
    await named('mixdog-attachments-999999999-opened', { opened: now }),
    await named('mixdog-attachments-999999999-edited', { content: 'edited' }),
    await named('mixdog-attachments-999999999-added', { name: 'notes.txt' }),
  ];
  await removeStaleAttachmentFolders(temp);
  assert.deepEqual((await readdir(temp)).sort(), kept.sort());
});
