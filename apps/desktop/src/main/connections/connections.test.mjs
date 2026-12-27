import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { DESKTOP_IPC } from '../../shared/contract.ts';
import { registerDesktopIpc } from '../ipc.ts';
import { fakeProtocol } from './fake-core-protocol.mjs';
import {
  ConnectionPool,
  SSH_UNSUPPORTED_CHANNELS,
  WindowRouteRegistry,
  createConnectionIpcRouter,
  createDesktopConnection,
  resolveWindowConnection,
} from './index.ts';

/** A daemon connection's service, recording what reached it. */
/** Adds `listener` to `set`; the returned function removes it. */
function subscribeTo(set, listener) {
  set.add(listener);
  return () => set.delete(listener);
}

function fakeService(label) {
  const listeners = { state: new Set(), sessions: new Set(), events: new Set() };
  const calls = [];
  return {
    label,
    calls,
    publishState: (snapshot) => {
      for (const listener of listeners.state) listener(snapshot);
    },
    publishSessions: (sessions) => {
      for (const listener of listeners.sessions) listener(sessions);
    },
    publishEvent: (name, value) => {
      for (const listener of listeners.events) listener({ name, value });
    },
    subscribe: (listener) => subscribeTo(listeners.state, listener),
    subscribeSessions: (listener) => subscribeTo(listeners.sessions, listener),
    subscribeSessionStates: () => () => {},
    subscribeDesktopEvents: (listener) => subscribeTo(listeners.events, listener),
    getSnapshot: () => ({ label }),
    listProjects: async () => [],
    listSessions: async () => {
      calls.push('listSessions');
      return [{ id: `${label}-session` }];
    },
    invokeDesktopOperation: async (method, args) => {
      calls.push(method);
      return { label, method, args };
    },
    notifyDesktopOperation: (method, args) => calls.push(`${method}:${JSON.stringify(args)}`),
    perfLog: (line) => calls.push(`perfLog:${line}`),
  };
}

function fakeWindow(id) {
  const sent = [];
  const webContents = Object.assign(new EventEmitter(), {
    id,
    mainFrame: {},
    isDestroyed: () => false,
    send: (channel, value) => sent.push([channel, value]),
  });
  return { window: { webContents, isDestroyed: () => false, on() {}, removeListener() {} }, webContents, sent };
}

/** Two windows on two connections behind one real router, as main wires them. */
function twoConnectionFixture(t) {
  const handlers = new Map();
  const ipcMain = new EventEmitter();
  ipcMain.handle = (channel, handler) => {
    if (handlers.has(channel)) throw new Error(`second handler for ${channel}`);
    handlers.set(channel, handler);
  };
  ipcMain.removeHandler = (channel) => handlers.delete(channel);
  const pool = new ConnectionPool();
  const routes = new WindowRouteRegistry();
  const router = createConnectionIpcRouter({
    ipcMain,
    resolveSender: (sender) => resolveWindowConnection(routes, pool, sender.id),
  });
  const dialogCalls = [];
  // This PC's updater and notification sound; main hands them to its window only.
  const updaterListeners = new Set();
  const updater = {
    getState: () => ({ status: 'idle' }),
    subscribe: (listener) => subscribeTo(updaterListeners, listener),
    check: async () => ({ status: 'idle' }),
    install: async () => {},
    publish: (state) => {
      for (const listener of updaterListeners) listener(state);
    },
  };
  const open = (id, kind, webContentsId) => {
    const service = fakeService(id);
    const protocol = fakeProtocol();
    pool.add({ id, kind, service });
    const view = fakeWindow(webContentsId);
    routes.register(view.webContents, id);
    const scope = router.scope(webContentsId, id);
    const remove = registerDesktopIpc(view.window, service, {
      app: { quit() {} },
      ipcMain: scope,
      dialog: {
        showOpenDialog: async () => {
          dialogCalls.push(id);
          return { canceled: true, filePaths: [] };
        },
        showMessageBox: async () => ({ response: 0 }),
      },
      shell: {
        openPath: async () => '',
        openExternal: async () => {},
        showItemInFolder() {},
        trashItem: async () => {},
      },
      connectionKind: kind,
      ...(kind === 'ssh'
        ? { serviceUserDataPath: () => '/root/.mixdog-remote/user-data' }
        : {
            corePort: { open: () => ({ kind: 'test-port' }), retryLaunch: async () => {} },
            updater,
            previewNotificationSound: async () => 'played',
          }),
    });
    t.after(() => {
      remove();
      scope.dispose();
    });
    return { service, protocol, ...view };
  };
  const local = open('local', 'local', 1);
  const server = open('server-a', 'ssh', 2);
  const invoke = (webContents, channel, ...args) =>
    Promise.resolve().then(() =>
      handlers.get(channel)({ sender: webContents, senderFrame: webContents.mainFrame }, ...args)
    );
  const send = (webContents, channel, ...args) =>
    ipcMain.emit(channel, { sender: webContents, senderFrame: webContents.mainFrame }, ...args);
  return { handlers, ipcMain, pool, routes, local, server, invoke, send, dialogCalls, updater };
}

test('each window is answered by its own connection', async (t) => {
  // The session, git and file members are the renderer's own (renderer/core-direct over the window's core connection); what
  // main still serves is routed by the sender: a daemon operation and a fire-and-forget line.
  const f = twoConnectionFixture(t);
  const local = await f.invoke(f.local.webContents, DESKTOP_IPC.listServerDirectories, '/home');
  const server = await f.invoke(f.server.webContents, DESKTOP_IPC.listServerDirectories, '/srv', true);
  assert.equal(local.label, 'local');
  assert.equal(server.label, 'server-a');
  assert.deepEqual(f.local.service.calls, ['listServerDirectories']);
  assert.deepEqual(f.server.service.calls, ['listServerDirectories']);
  // Fire-and-forget lanes route by sender too.
  f.send(f.server.webContents, DESKTOP_IPC.perfLog, 'server line');
  assert.deepEqual(f.server.service.calls.at(-1), 'perfLog:server line');
  assert.equal(f.local.service.calls.length, 1);
});

test('a window without a route or connection is refused, never served by this PC', async (t) => {
  const f = twoConnectionFixture(t);
  const stranger = fakeWindow(99).webContents;
  await assert.rejects(f.invoke(stranger, DESKTOP_IPC.listServerDirectories, '/'), /connection-route-missing/);
  f.send(stranger, DESKTOP_IPC.perfLog, 'x');

  f.pool.remove('server-a');
  await assert.rejects(f.invoke(f.server.webContents, DESKTOP_IPC.listServerDirectories, '/'), /connection-missing/);
  f.send(f.server.webContents, DESKTOP_IPC.perfLog, 'x');

  f.server.webContents.emit('destroyed');
  assert.equal(f.routes.connectionIdFor(2), undefined);
  await assert.rejects(
    f.invoke(f.server.webContents, DESKTOP_IPC.listServerDirectories, '/'),
    /connection-route-missing/
  );
  assert.deepEqual(f.local.service.calls, [], 'the local connection never answers for another window');
  assert.deepEqual(f.server.service.calls, []);
  assert.throws(() => resolveWindowConnection(f.routes, f.pool, 99), /connection-route-missing/);
});

test('a server window refuses the features that act on this PC', async (t) => {
  const f = twoConnectionFixture(t);
  for (const channel of [
    DESKTOP_IPC.computerReadiness,
    DESKTOP_IPC.requestLinuxInputAccess,
    DESKTOP_IPC.browserPageFrame,
    DESKTOP_IPC.browserProfileImportSources,
    DESKTOP_IPC.browserTakeoverOpen,
    DESKTOP_IPC.chooseFile,
    DESKTOP_IPC.openFilePath,
    DESKTOP_IPC.openProjectInExplorer,
    DESKTOP_IPC.revealFile,
  ]) {
    assert.ok(SSH_UNSUPPORTED_CHANNELS.has(channel), channel);
    await assert.rejects(f.invoke(f.server.webContents, channel, 'session-1'), /ssh-unsupported/, channel);
  }
  // Phone access is the renderer's own member (renderer/core-direct/server-gates.ts refuses it in a server window); the
  // channel gate still names it.
  for (const channel of [
    DESKTOP_IPC.remoteAccessInfo,
    DESKTOP_IPC.remotePairCode,
    DESKTOP_IPC.setRemoteAccessEnabled,
  ]) {
    assert.ok(SSH_UNSUPPORTED_CHANNELS.has(channel), channel);
  }
  await assert.rejects(f.invoke(f.server.webContents, DESKTOP_IPC.chooseProject), /remote-picker-required/);
  assert.deepEqual(f.dialogCalls, [], 'no local dialog opens for a server window');
  // The same features stay available to this PC's window.
  assert.equal(await f.invoke(f.local.webContents, DESKTOP_IPC.chooseProject), null);
  assert.deepEqual(f.dialogCalls, ['local']);
  await assert.rejects(f.invoke(f.local.webContents, DESKTOP_IPC.computerReadiness), /not available in this host/);
  assert.deepEqual(f.server.service.calls, []);
});

test("the server folder listing reaches only the window's own connection", async (t) => {
  const f = twoConnectionFixture(t);
  const listed = await f.invoke(f.server.webContents, DESKTOP_IPC.listServerDirectories, '/srv', true);
  assert.deepEqual(listed, { label: 'server-a', method: 'listServerDirectories', args: ['/srv', true] });
  await f.invoke(f.server.webContents, DESKTOP_IPC.listServerDirectories, '');
  assert.deepEqual(f.server.service.calls, ['listServerDirectories', 'listServerDirectories']);
  assert.deepEqual(f.local.service.calls, []);
});

test('every connection is served by its core connection alone', async () => {
  const deps = {
    sessionOptions: () => ({
      userDataPath: 'profile',
      packaged: false,
      resourcesPath: '',
      appPath: '',
      appVersion: '0.0.0',
      rendererDir: '',
    }),
    appVersion: '0.0.0',
    createProtocol: () => fakeProtocol(),
  };
  const server = createDesktopConnection({ id: 'srv-8', kind: 'ssh', name: 'Box' }, deps);
  const local = createDesktopConnection({ id: 'local', kind: 'local', name: 'PC' }, deps);
  try {
    assert.equal(typeof server.client.options.serviceLane?.call, 'function');
    assert.equal(typeof local.client.options.serviceLane?.call, 'function');
    assert.equal(local.serviceUserDataPath(), 'profile');
    assert.throws(() => server.serviceUserDataPath(), /not attached/);
  } finally {
    await Promise.all([server.dispose(), local.dispose()]);
  }
  await assert.rejects(server.start(), /disposed/);
});
