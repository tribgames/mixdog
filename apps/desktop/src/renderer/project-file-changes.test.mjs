import assert from 'node:assert/strict';
import { setImmediate as waitForTurn } from 'node:timers/promises';
import { test } from 'node:test';

import { createDirectContext } from './core-direct/context.ts';
import { createRendererConnection } from './core-direct/renderer-connection.ts';
import { createSectionsApi } from './core-direct/sections.ts';

function fakeCoreClient(answer = async () => ({})) {
  const calls = [];
  const listeners = new Set();
  const storeListeners = new Set();
  return {
    calls,
    status: { state: 'ready' },
    store: {
      sections: () => [],
      section: () => undefined,
      appFeed: () => ({ epoch: 'e1' }),
      subscribe: (l) => {
        storeListeners.add(l);
        return () => storeListeners.delete(l);
      },
    },
    async call(method, params) {
      calls.push({ method, params });
      return answer(method, params);
    },
    notify: () => undefined,
    subscribeApp: async () => {
      for (const listener of [...storeListeners]) listener({ type: 'appSnapshot' });
    },
    resumeThread: async () => ({}),
    unsubscribeThread: async () => undefined,
    respond: () => undefined,
    pendingServerRequests: () => [],
    on: (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    close: async () => undefined,
    emit: (event) => {
      for (const listener of [...listeners]) listener(event);
    },
  };
}

test('project file-change subscriptions share one recursive watcher', async () => {
  const originalWindow = globalThis.window;
  const starts = [];
  const stops = [];
  let receive = () => {};
  globalThis.window = {
    mixdogDesktop: {
      folderWatch: async (path, recursive) => {
        starts.push([path, recursive]);
      },
      folderUnwatch: async (path, recursive) => {
        stops.push([path, recursive]);
      },
      subscribeFolderChanges: (listener) => {
        receive = listener;
        return () => {
          receive = () => {};
        };
      },
    },
  };

  try {
    const { subscribeProjectFileChanges } = await import('./project-file-changes.ts');
    let first = 0;
    let second = 0;
    const releaseFirst = subscribeProjectFileChanges('C:\\Project\\sample', () => {
      first += 1;
    });
    const releaseSecond = subscribeProjectFileChanges('C:\\Project\\sample\\', () => {
      second += 1;
    });
    await waitForTurn();
    assert.deepEqual(starts, [['C:\\Project\\sample', true]]);

    // Case folding is a Windows path rule; posix keys are exact, so the echoed
    // change keeps the subscribed spelling there.
    receive(navigator.platform.toLowerCase().includes('win') ? 'c:\\project\\sample' : 'C:\\Project\\sample');
    assert.equal(first, 1);
    assert.equal(second, 1);

    releaseFirst();
    await waitForTurn();
    assert.deepEqual(stops, []);
    releaseSecond();
    await waitForTurn();
    assert.deepEqual(stops, [['C:\\Project\\sample', true]]);
  } finally {
    globalThis.window = originalWindow;
  }
});

// A window on a core connection has no Node folder watcher: `folderWatch` is not an operation the core carries, so the
// project watch is the core's `fs/watch` (one watch id per project, shared by its subscribers) and a change is the
// `fs/changed` of that watch id.
test('on a core connection project file-change subscriptions share one fs/watch and follow its fs/changed', async () => {
  const originalWindow = globalThis.window;
  const calls = [];
  let push = () => {};
  globalThis.window = {
    mixdogDesktop: {
      folderWatch: async () => assert.fail('the Node folder watcher is not used on a core connection'),
      folderUnwatch: async () => assert.fail('the Node folder watcher is not used on a core connection'),
      subscribeFolderChanges: () => assert.fail('the Node folder watcher is not used on a core connection'),
      sections: {
        core: async () => true,
        call: async (method, params) => {
          calls.push([method, params]);
        },
        subscribeFsChanged: (listener) => {
          push = listener;
          return () => {
            push = () => {};
          };
        },
      },
    },
  };

  try {
    const { subscribeProjectFileChanges } = await import('./project-file-changes.ts');
    let first = 0;
    let second = 0;
    const releaseFirst = subscribeProjectFileChanges('/work/core-project', () => (first += 1));
    const releaseSecond = subscribeProjectFileChanges('/work/core-project/', () => (second += 1));
    await waitForTurn();
    assert.equal(calls.length, 1);
    const [method, params] = calls[0];
    assert.equal(method, 'fs/watch');
    assert.deepEqual(
      { path: params.path, recursive: params.recursive },
      { path: '/work/core-project', recursive: true }
    );

    push({ watchId: 'someone-else', changedPaths: ['/x'], kind: 'modified' });
    assert.deepEqual([first, second], [0, 0]);
    push({ watchId: params.watchId, changedPaths: ['/work/core-project/a.ts'], kind: 'modified' });
    assert.deepEqual([first, second], [1, 1]);

    releaseFirst();
    await waitForTurn();
    assert.equal(calls.length, 1);
    releaseSecond();
    await waitForTurn();
    assert.deepEqual(calls[1], ['fs/unwatch', { watchId: params.watchId }]);
    push({ watchId: params.watchId, changedPaths: [], kind: 'modified' });
    assert.deepEqual([first, second], [1, 1], 'a released watch is no longer followed');
  } finally {
    globalThis.window = originalWindow;
  }
});

test('a project subscriber is told the changed paths, and null when a batch does not say what changed', async () => {
  const originalWindow = globalThis.window;
  let watchId = '';
  let push = () => {};
  globalThis.window = {
    mixdogDesktop: {
      sections: {
        core: async () => true,
        call: async (method, params) => {
          if (method === 'fs/watch') watchId = params.watchId;
        },
        subscribeFsChanged: (listener) => {
          push = listener;
          return () => {};
        },
      },
    },
  };
  try {
    const { projectWatchKey, subscribeProjectFileChanges } = await import('./project-file-changes.ts');
    const told = [];
    const release = subscribeProjectFileChanges('/work/told', (changed) => told.push(changed));
    await waitForTurn();
    const change = (kind, changedPaths) => push({ watchId, kind, changedPaths });
    change('modified', ['/work/told/src/A.ts', '/work/told']);
    change('overflow', []);
    // A linked checkout's git dir is watched with the project but holds nothing of its folder.
    change('git', ['/work/main/.git/worktrees/told/HEAD', '/work/told/.git/index']);
    change('modified', ['/elsewhere/b.ts']);
    release();
    assert.deepEqual(told, [
      [projectWatchKey('/work/told/src/A.ts'), projectWatchKey('/work/told')],
      null,
      [projectWatchKey('/work/told/.git/index')],
      null,
    ]);
  } finally {
    globalThis.window = originalWindow;
  }
});

// The last subscriber can leave while the window is still asking whether it is on a core connection. Nothing may outlive it: no
// fs/changed listener, and no watch left started.
test('a project watch released while it is still starting leaves no listener and no watch behind', async () => {
  const originalWindow = globalThis.window;
  const calls = [];
  let listening = 0;
  let answerCore;
  globalThis.window = {
    mixdogDesktop: {
      sections: {
        core: () => new Promise((resolve) => (answerCore = resolve)),
        call: async (method, params) => void calls.push([method, params]),
        subscribeFsChanged: () => {
          listening += 1;
          return () => (listening -= 1);
        },
      },
    },
  };

  try {
    const { subscribeProjectFileChanges } = await import('./project-file-changes.ts');
    const release = subscribeProjectFileChanges('/work/late-release', () => {});
    release();
    answerCore(true);
    await waitForTurn();
    await waitForTurn();
    assert.equal(listening, 0);
    const started = calls.filter(([method]) => method === 'fs/watch').map(([, params]) => params.watchId);
    const ended = calls.filter(([method]) => method === 'fs/unwatch').map(([, params]) => params.watchId);
    assert.deepEqual(ended.sort(), started.sort());
  } finally {
    globalThis.window = originalWindow;
  }
});

// A failed fs/watch must not leave a dead entry in the registry that blocks later subscribers from starting a live watch.
test('a failed core fs/watch does not block a later subscriber from starting a live watch for all listeners', async () => {
  const originalWindow = globalThis.window;
  const calls = [];
  let push = () => {};
  let failNextWatch = true;
  globalThis.window = {
    mixdogDesktop: {
      sections: {
        core: async () => true,
        call: async (method, params) => {
          calls.push([method, params]);
          if (method === 'fs/watch' && failNextWatch) {
            failNextWatch = false;
            throw new Error('core reconnecting');
          }
        },
        subscribeFsChanged: (listener) => {
          push = listener;
          return () => {
            push = () => {};
          };
        },
      },
    },
  };

  try {
    const { subscribeProjectFileChanges } = await import('./project-file-changes.ts');
    let first = 0;
    let second = 0;
    const releaseFirst = subscribeProjectFileChanges('/work/recover-project', () => {
      first += 1;
    });
    await waitForTurn();
    await waitForTurn();
    assert.equal(calls.filter(([m]) => m === 'fs/watch').length, 1);

    const releaseSecond = subscribeProjectFileChanges('/work/recover-project', () => {
      second += 1;
    });
    await waitForTurn();
    await waitForTurn();
    const watches = calls.filter(([m]) => m === 'fs/watch');
    assert.equal(watches.length, 2, 'a later subscriber starts a fresh core watch after an earlier start failed');

    push({ watchId: watches[1][1].watchId, changedPaths: ['/work/recover-project/new.ts'], kind: 'modified' });
    assert.deepEqual([first, second], [1, 1], 'both the existing and later subscriber receive changes once started');

    releaseFirst();
    await waitForTurn();
    assert.equal(calls.filter(([m]) => m === 'fs/unwatch').length, 0);
    releaseSecond();
    await waitForTurn();
    assert.deepEqual(
      calls.filter(([m]) => m === 'fs/unwatch'),
      [['fs/unwatch', { watchId: watches[1][1].watchId }]]
    );
  } finally {
    globalThis.window = originalWindow;
  }
});

// Path 1: a restore the core refuses deletes the watch from fsWatches; the registry must be told so a mounted
// subscriber gets a fresh watch when the connection is ready again.
test('a core watch refused during reconnect restore restarts for a mounted subscriber on the next ready', async () => {
  const originalWindow = globalThis.window;
  let refuseRestore = false;
  const client = fakeCoreClient(async (method, params) => {
    if (method === 'fs/watch' && refuseRestore) {
      throw Object.assign(new Error(`refused ${params.watchId}`), {
        detail: { kind: 'rpc', code: -32603, reason: undefined, message: 'ENOENT', data: undefined },
      });
    }
    return {};
  });
  const connection = createRendererConnection({ open: async () => client });
  await connection.start();
  const { sections } = createSectionsApi(createDirectContext(connection));
  globalThis.window = { mixdogDesktop: { sections } };

  try {
    const { subscribeProjectFileChanges } = await import('./project-file-changes.ts');
    let changes = 0;
    const release = subscribeProjectFileChanges('/work/refused-restore', () => {
      changes += 1;
    });
    await waitForTurn();
    await waitForTurn();
    const initialWatches = client.calls.filter((c) => c.method === 'fs/watch');
    assert.equal(initialWatches.length, 1);
    const firstId = initialWatches[0].params.watchId;

    client.emit({
      type: 'notification',
      notification: {
        method: 'fs/changed',
        params: { watchId: firstId, changedPaths: ['/work/refused-restore/a.ts'] },
      },
    });
    assert.equal(changes, 1);

    // Reconnect while the core refuses the restore of firstId.
    refuseRestore = true;
    client.emit({ type: 'status', status: { state: 'reconnecting' } });
    client.emit({ type: 'status', status: { state: 'ready' } });
    await waitForTurn();
    await waitForTurn();

    // Next ready: the mounted subscriber recovers a fresh watch without any new subscriber joining.
    refuseRestore = false;
    client.calls.length = 0;
    client.emit({ type: 'status', status: { state: 'reconnecting' } });
    client.emit({ type: 'status', status: { state: 'ready' } });
    await waitForTurn();
    await waitForTurn();

    const recovered = client.calls.filter((c) => c.method === 'fs/watch');
    assert.equal(recovered.length, 1, 'the mounted subscriber gets a fresh fs/watch when ready again');
    const secondId = recovered[0].params.watchId;
    assert.notEqual(secondId, firstId);
    client.emit({
      type: 'notification',
      notification: {
        method: 'fs/changed',
        params: { watchId: secondId, changedPaths: ['/work/refused-restore/b.ts'] },
      },
    });
    assert.equal(changes, 2);

    release();
    await waitForTurn();
    await waitForTurn();
    assert.deepEqual(
      client.calls.filter((c) => c.method === 'fs/unwatch').map((c) => c.params.watchId),
      [secondId]
    );
  } finally {
    globalThis.window = originalWindow;
  }
});

// Path 2: a connectionLost failure during the first fs/watch leaves a mounted subscriber with no watch until the
// connection is ready/replaced again.
test('a core watch whose first fs/watch failed with connectionLost restarts for a mounted subscriber on reopen', async () => {
  const originalWindow = globalThis.window;
  const firstClient = fakeCoreClient(async (method) => {
    if (method === 'fs/watch') {
      throw Object.assign(new Error('connection lost'), { detail: { kind: 'connectionLost' } });
    }
    return {};
  });
  const secondClient = fakeCoreClient();
  const clients = [firstClient, secondClient];
  const connection = createRendererConnection({ open: async () => clients.shift() });
  await connection.start();
  const { sections } = createSectionsApi(createDirectContext(connection));
  globalThis.window = { mixdogDesktop: { sections } };

  try {
    const { subscribeProjectFileChanges } = await import('./project-file-changes.ts');
    let changes = 0;
    const release = subscribeProjectFileChanges('/work/lost-first-watch', () => {
      changes += 1;
    });
    await waitForTurn();
    await waitForTurn();
    assert.equal(firstClient.calls.filter((c) => c.method === 'fs/watch').length, 1);

    await connection.reopen();
    await waitForTurn();
    await waitForTurn();

    const recovered = secondClient.calls.filter((c) => c.method === 'fs/watch');
    assert.equal(
      recovered.length,
      1,
      'the mounted subscriber restarts its fs/watch once the replaced connection is ready'
    );
    const recoveredId = recovered[0].params.watchId;
    secondClient.emit({
      type: 'notification',
      notification: {
        method: 'fs/changed',
        params: { watchId: recoveredId, changedPaths: ['/work/lost-first-watch/a.ts'] },
      },
    });
    assert.equal(changes, 1);

    release();
    await waitForTurn();
    await waitForTurn();
    assert.deepEqual(
      secondClient.calls.filter((c) => c.method === 'fs/unwatch').map((c) => c.params.watchId),
      [recoveredId]
    );
  } finally {
    globalThis.window = originalWindow;
  }
});
