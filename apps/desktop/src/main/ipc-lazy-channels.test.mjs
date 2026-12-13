import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { DESKTOP_IPC } from '../shared/contract';
import { LAZY_IPC_CHANNELS } from './ipc-lazy-channels';

const nameOf = new Map(Object.entries(DESKTOP_IPC).map(([name, channel]) => [channel, name]));
const handled = (file) =>
  [...readFileSync(new URL(file, import.meta.url), 'utf8').matchAll(/\bhandle\(\s*DESKTOP_IPC\.(\w+)/g)].map(
    ([, name]) => name
  );
const listed = (...families) =>
  families.flatMap((family) => LAZY_IPC_CHANNELS[family].map((channel) => nameOf.get(channel)));

test('each lazily loaded family registers exactly the channels ipc.ts reserves for it, in order', () => {
  assert.deepEqual(handled('./ipc-file-dialogs.ts'), listed('fileDialogs'));
  assert.deepEqual(handled('./ipc-projects.ts'), listed('projects'));
  assert.deepEqual(handled('./ipc-project-files.ts'), listed('projectFiles'));
  assert.deepEqual(handled('./ipc-server-files.ts'), listed('serverFiles'));
  assert.deepEqual(handled('./ipc-browser.ts'), listed('browser'));
  assert.deepEqual(handled('./ipc-computer.ts'), listed('computer'));
  assert.deepEqual(handled('./ipc-visualize.ts'), listed('visualize'));
  assert.deepEqual(handled('./ipc-source-control.ts'), listed('sourceControl'));
});
