import assert from 'node:assert/strict';
import { test } from 'node:test';
import { DESKTOP_IPC } from '../shared/contract';
import { registerBrowserIpc } from './ipc-browser.ts';
import { registerComputerIpc } from './ipc-computer.ts';
import { registerFileDialogIpc } from './ipc-file-dialogs.ts';
import { LAZY_IPC_CHANNELS } from './ipc-lazy-channels';
import { registerProjectFileIpc } from './ipc-project-files.ts';
import { registerProjectIpc } from './ipc-projects.ts';
import { registerSourceControlIpc } from './ipc-source-control.ts';
import { registerVisualizeIpc } from './ipc-visualize.ts';

/** The channels a family's register function hands its `handle`, in order (registration only: no handler runs). */
const handled = (register, options = {}) => {
  const channels = [];
  register({ ...options, handle: (channel) => channels.push(channel) });
  return channels;
};
const listed = (...families) => families.flatMap((family) => LAZY_IPC_CHANNELS[family]);
const anything = new Proxy({}, { get: () => async () => null });

test('each lazily loaded family registers exactly the channels ipc.ts reserves for it, in order', () => {
  assert.ok(
    Object.values(LAZY_IPC_CHANNELS)
      .flat()
      .every((channel) => Object.values(DESKTOP_IPC).includes(channel))
  );
  assert.deepEqual(
    handled(registerFileDialogIpc, { window: {}, dialog: {}, nativeT: (key) => key }),
    listed('fileDialogs')
  );
  assert.deepEqual(handled(registerProjectIpc, { host: {}, shell: {} }), listed('projects'));
  assert.deepEqual(handled(registerProjectFileIpc, { host: {}, shell: {} }), listed('projectFiles'));
  // A server window: the project-file family registers the server's own after its own.
  assert.deepEqual(
    handled(registerProjectFileIpc, { host: {}, shell: {}, server: anything }),
    listed('projectFiles', 'serverFiles')
  );
  assert.deepEqual(handled(registerBrowserIpc), listed('browser'));
  assert.deepEqual(handled(registerComputerIpc, { shell: {} }), listed('computer'));
  assert.deepEqual(handled(registerVisualizeIpc, { shell: {} }), listed('visualize'));
  assert.deepEqual(handled(registerSourceControlIpc, { app: {}, shell: {} }), listed('sourceControl'));
});
