import assert from 'node:assert/strict';
import test from 'node:test';
import { LinkWindow } from '../../../../packages/protocol-client/src/index.ts';
import { readRemoteFile } from './remote-file-range.ts';
import { adapter as attachments } from './remote-protocol-attachments.ts';
import { createRemoteCallQueue, runQueued } from './remote-protocol-queue.ts';

const deferred = () => Promise.withResolvers();

test('terminal input bypasses unrelated work while terminal lifecycle stays ordered', async () => {
  const queue = createRemoteCallQueue();
  const unrelated = deferred();
  const ready = deferred();
  const seen = [];
  const slow = queue.run('getVoiceStatus', async () => {
    await unrelated.promise;
  });
  const ensure = queue.run('termEnsure', async () => {
    seen.push('ensure');
    await ready.promise;
  });
  const writes = ['한', '글', '\r'].map((data) =>
    queue.run('termWrite', async () => {
      seen.push(data);
    })
  );
  const resize = queue.run('termResize', async () => {
    seen.push('resize');
  });
  const dispose = queue.run('termDispose', async () => {
    seen.push('dispose');
  });
  await Promise.resolve();
  assert.deepEqual(seen, ['ensure']);
  ready.resolve();
  await Promise.all([ensure, ...writes, resize, dispose]);
  assert.deepEqual(seen, ['ensure', '한', '글', '\r', 'resize', 'dispose']);
  unrelated.resolve();
  await slow;
  queue.close();
});

test('a slow model catalog read does not hold a snapshot read behind it', async () => {
  const queue = createRemoteCallQueue();
  const catalog = deferred();
  const seen = [];
  const models = queue.run('listProviderModels', async () => {
    await catalog.promise;
    seen.push('models');
  });
  await queue.run('getSnapshot', async () => {
    seen.push('snapshot');
  });
  assert.deepEqual(seen, ['snapshot']);
  catalog.resolve();
  await models;
  assert.deepEqual(seen, ['snapshot', 'models']);
  queue.close();
});

test('a slow model catalog read never fences a mutation, or the reads queued behind it', async () => {
  const queue = createRemoteCallQueue();
  const catalog = deferred();
  const seen = [];
  const models = queue.run('listProviderModels', async () => {
    await catalog.promise;
    seen.push('models');
  });
  await queue.run('getQuotaAutoResume', async () => seen.push('quota'));
  await queue.run('setQuotaAutoResume', async () => seen.push('write'));
  await queue.run('readSettings', async () => seen.push('settings'));
  assert.deepEqual(seen, ['quota', 'write', 'settings']);
  catalog.resolve();
  await models;
  queue.close();
});

test('file-name searches: the newest query under one scope wins, other scopes stand', async () => {
  const queue = createRemoteCallQueue(4, 2, 2, 1);
  const gate = deferred();
  const seen = [];
  const superseded = [];
  const search = (scope, query, task = async () => seen.push(query)) =>
    queue.run('searchProjectFiles', task, {
      latest: scope,
      superseded: async () => superseded.push(query),
    });
  // A cold index walk occupies the only slot.
  const running = search('a', 'r', async () => {
    seen.push('r');
    await gate.promise;
  });
  await new Promise((resolve) => setImmediate(resolve));
  const typed = ['re', 'rea', 'read'].map((query) => search('a', query));
  const other = search('b', 'other');
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(superseded, ['re', 'rea'], 'only the newest waiting query of a scope remains');
  gate.resolve();
  await Promise.all([running, ...typed, other]);
  assert.deepEqual(seen, ['r', 'read', 'other']);
  queue.close();
});

test('a slow turn review diff never fences the stat, read-mark or submit issued after it', async () => {
  const queue = createRemoteCallQueue();
  const review = deferred();
  const seen = [];
  const diff = queue.run('invokeCapability:getTurnReviewDiff', async () => {
    await review.promise;
    seen.push('review');
  });
  await queue.run('statProjectFile', async () => seen.push('stat'));
  await queue.run('markSessionRead', async () => seen.push('read-mark'));
  assert.deepEqual(seen, ['stat', 'read-mark']);
  review.resolve();
  await diff;
  assert.deepEqual(seen, ['stat', 'read-mark', 'review']);
  queue.close();
});

test('a transcription neither waits for in-flight reads nor fences later calls', async () => {
  const queue = createRemoteCallQueue();
  const read = deferred();
  const speech = deferred();
  const seen = [];
  const catalog = queue.run('listProviderModels', async () => {
    await read.promise;
    seen.push('catalog');
  });
  const transcribe = queue.run('invokeCapability:transcribeAudio', async () => {
    seen.push('transcribe-start');
    await speech.promise;
    seen.push('transcribe-end');
  });
  const warm = queue.run('invokeCapability:prepareTranscription', async () => {
    seen.push('prepare');
  });
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(seen, ['transcribe-start', 'prepare']);
  await queue.run('getSnapshot', async () => seen.push('snapshot'));
  read.resolve();
  await Promise.all([catalog, warm]);
  await queue.run('markSessionRead', async () => seen.push('read-mark'));
  assert.deepEqual(seen, ['transcribe-start', 'prepare', 'snapshot', 'catalog', 'read-mark']);
  speech.resolve();
  await transcribe;
  assert.equal(seen.at(-1), 'transcribe-end');
  queue.close();
});

test('dictation calls observe mutations queued before them', async () => {
  const queue = createRemoteCallQueue();
  const gate = deferred();
  const seen = [];
  const write = queue.run('writeProjectFile', async () => {
    await gate.promise;
    seen.push('write');
  });
  const calls = ['invokeCapability:prepareTranscription', 'invokeCapability:transcribeAudio'].map((method) =>
    queue.run(method, async () => {
      seen.push(method);
    })
  );
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(seen, []);
  gate.resolve();
  await Promise.all([write, ...calls]);
  assert.deepEqual(seen, ['write', 'invokeCapability:prepareTranscription', 'invokeCapability:transcribeAudio']);
  queue.close();
});

test('disconnect rejects queued dictation calls', async () => {
  const queue = createRemoteCallQueue(4, 2, 1);
  const gate = deferred();
  let ran = 0;
  const running = queue.run('invokeCapability:transcribeAudio', async () => {
    ran += 1;
    await gate.promise;
  });
  const queued = queue.run('invokeCapability:transcribeAudio', async () => {
    ran += 1;
  });
  const rejected = assert.rejects(queued, /disconnected/);
  await new Promise((resolve) => setImmediate(resolve));
  queue.close();
  gate.resolve();
  await Promise.all([running, rejected]);
  assert.equal(ran, 1);
});

test('disconnect rejects queued terminal input without replaying it', async () => {
  const queue = createRemoteCallQueue();
  const gate = deferred();
  const running = queue.run('termEnsure', async () => {
    await gate.promise;
  });
  let writes = 0;
  const queued = queue.run('termWrite', async () => {
    writes += 1;
  });
  const rejected = assert.rejects(queued, /disconnected/);
  await Promise.resolve();
  queue.close();
  gate.resolve();
  await Promise.all([running, rejected]);
  await assert.rejects(
    queue.run('termWrite', async () => {
      writes += 1;
    }),
    /disconnected/
  );
  assert.equal(writes, 0);
});

test('a slow read does not block another read; mutations remain ordered barriers', async () => {
  const queue = createRemoteCallQueue(2);
  const slow = deferred();
  const started = deferred();
  const seen = [];
  const first = queue.run('readProjectFile', async () => {
    seen.push('read-start');
    started.resolve();
    await slow.promise;
    seen.push('read-end');
  });
  await started.promise;
  await queue.run('getSnapshot', async () => {
    seen.push('snapshot');
  });
  assert.deepEqual(seen, ['read-start', 'snapshot']);
  const write = queue.run('writeProjectFile', async () => {
    seen.push('write');
  });
  const after = queue.run('getSnapshot', async () => {
    seen.push('after-write');
  });
  await Promise.resolve();
  assert.equal(seen.includes('write'), false);
  slow.resolve();
  await Promise.all([first, write, after]);
  assert.deepEqual(seen, ['read-start', 'snapshot', 'read-end', 'write', 'after-write']);
});

test('a usage sweep never holds the resume reads and snapshot queued after it', async () => {
  const queue = createRemoteCallQueue();
  const sweep = deferred();
  const seen = [];
  const usage = queue.run('readCapabilities:slow', async () => {
    await sweep.promise;
    seen.push('usage');
  });
  // The order a resuming phone sent them in (daemon.log, 2026-10-17 20:37:59).
  const resume = [
    'readActivityRailPins',
    'readHostDisplayPreferences',
    'getUpdaterState',
    'readSettings',
    'viewerDevice',
    'readCapabilities',
    'listProjects',
    'getSnapshot',
  ];
  await Promise.all(resume.map((method) => queue.run(method, async () => seen.push(method))));
  assert.deepEqual(seen, resume);
  sweep.resolve();
  await usage;
  assert.deepEqual(seen, [...resume, 'usage']);
  queue.close();
});

test('slow searches never delay a stat, capability read or submit issued after them', async () => {
  const queue = createRemoteCallQueue();
  const gate = deferred();
  const seen = [];
  const searches = Array.from({ length: 8 }, (_, index) =>
    queue.run(['searchProjectFiles', 'searchWorkspaceText', 'previewDocumentPages'][index % 3], async () => {
      seen.push('search');
      await gate.promise;
    })
  );
  await queue.run('statProjectFile', async () => {
    seen.push('stat');
  });
  await queue.run('readCapabilities', async () => {
    seen.push('capabilities');
  });
  await queue.run('submitToSession', async () => {
    seen.push('submit');
  });
  await queue.run('submitNewTask', async () => {
    seen.push('new-task');
  });
  // The slow and file-search lanes are bounded on their own: two calls run in
  // each, the rest wait.
  assert.deepEqual(
    seen.filter((entry) => entry !== 'search'),
    ['stat', 'capabilities', 'submit', 'new-task']
  );
  assert.equal(seen.filter((entry) => entry === 'search').length, 4);
  gate.resolve();
  await Promise.all(searches);
  assert.equal(seen.filter((entry) => entry === 'search').length, 8);
  queue.close();
});

test('a slow capability read does not fence the reads issued after it', async () => {
  const queue = createRemoteCallQueue();
  const gate = deferred();
  const seen = [];
  const read = queue.run('readCapabilities', async () => {
    await gate.promise;
    seen.push('capabilities');
  });
  await queue.run('listSessions', async () => {
    seen.push('sessions');
  });
  assert.deepEqual(seen, ['sessions']);
  gate.resolve();
  await read;
  queue.close();
});

test('a slow search observes mutations queued before it', async () => {
  const queue = createRemoteCallQueue();
  const gate = deferred();
  const seen = [];
  const write = queue.run('writeProjectFile', async () => {
    await gate.promise;
    seen.push('write');
  });
  const search = queue.run('searchProjectFiles', async () => {
    seen.push('search');
  });
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(seen, []);
  gate.resolve();
  await Promise.all([write, search]);
  assert.deepEqual(seen, ['write', 'search']);
  queue.close();
});

test('disconnect rejects queued slow searches', async () => {
  const queue = createRemoteCallQueue(4, 1);
  const gate = deferred();
  let ran = 0;
  const running = queue.run('searchWorkspaceText', async () => {
    ran += 1;
    await gate.promise;
  });
  const queued = queue.run('searchWorkspaceText', async () => {
    ran += 1;
  });
  const rejected = assert.rejects(queued, /disconnected/);
  await Promise.resolve();
  queue.close();
  gate.resolve();
  await Promise.all([running, rejected]);
  assert.equal(ran, 1);
});

test('read concurrency is bounded and disconnect never starts queued mutations', async () => {
  const queue = createRemoteCallQueue(2);
  const gate = deferred();
  let active = 0,
    peak = 0,
    writes = 0;
  const reads = Array.from({ length: 5 }, () =>
    queue.run('getSnapshot', async () => {
      active += 1;
      peak = Math.max(peak, active);
      await gate.promise;
      active -= 1;
    })
  );
  const write = queue.run('submitToSession', async () => {
    writes += 1;
  });
  const settled = Promise.allSettled([...reads, write]);
  await Promise.resolve();
  assert.equal(peak, 2);
  queue.close();
  gate.resolve();
  const results = await settled;
  assert.equal(writes, 0);
  assert.equal(results.filter((row) => row.status === 'rejected').length, 4);
});

test('review reads ride the slow lane, so a snapshot read never waits behind them', async () => {
  for (const method of [
    'gitReview',
    'gitReviewDiff',
    'gitReviewDiffs',
    'invokeCapability:getSessionReviewFilePatch',
    'invokeCapability:getTurnReviewFilePatch',
  ]) {
    const queue = createRemoteCallQueue(4, 2);
    const release = deferred();
    const seen = [];
    // Fill the slow lane: a third review read waits there, not in the general lane.
    const first = queue.run(method, () => release.promise);
    const second = queue.run(method, () => release.promise);
    const third = queue.run(method, async () => seen.push('third'));
    await queue.run('getSnapshot', async () => seen.push('snapshot'));
    await queue.run('markSessionRead', async () => seen.push('read-mark'));
    assert.deepEqual(seen, ['snapshot', 'read-mark'], method);
    release.resolve();
    await Promise.all([first, second, third]);
    assert.deepEqual(seen, ['snapshot', 'read-mark', 'third'], method);
    queue.close();
  }
});

test("a conversation's changes card reads all go out at once, never behind review or patch reads", async () => {
  const connection = {};
  const held = deferred();
  const changes = (checkpointId, patch) => [
    { capability: 'getTurnChanges', args: [{ checkpointId, ...(patch ? { patch: true } : {}) }], sessionId: 's1' },
  ];
  const slow = [
    runQueued(connection, 'gitReview', [], () => held.promise),
    ...['c1', 'c2', 'c3'].map((id) => runQueued(connection, 'invokeCapability', changes(id, true), () => held.promise)),
  ];
  const started = [];
  const answer = deferred();
  const cards = Array.from({ length: 6 }, (_, card) =>
    runQueued(connection, 'invokeCapability', changes(`card-${card}`, false), async () => {
      started.push(card);
      await answer.promise;
    })
  );
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(started, [0, 1, 2, 3, 4, 5], 'every card in view is read in one round trip');
  answer.resolve();
  await Promise.all(cards);
  held.resolve();
  await Promise.all(slow);
});

test('a hung resolveLocalPaths does not hold submit or settings calls behind it', async () => {
  const queue = createRemoteCallQueue();
  const hung = deferred();
  const seen = [];
  const resolving = queue.run('resolveLocalPaths', async () => {
    await hung.promise;
  });
  await queue.run('readSettings', async () => {
    seen.push('settings');
  });
  await queue.run('submitToSession', async () => {
    seen.push('submit');
  });
  assert.deepEqual(seen, ['settings', 'submit']);
  hung.resolve();
  await resolving;
  queue.close();
});

// Cross-group ordering: one queue per connection, across every adapter that routes through it (files, scm, terminal, chat).
test('a file write is finished before the source-control read issued after it starts', async () => {
  const queue = createRemoteCallQueue();
  const writing = deferred();
  const seen = [];
  const write = queue.run('writeProjectFile', async () => {
    seen.push('write-start');
    await writing.promise;
    seen.push('write-end');
  });
  const status = queue.run('gitStatus', async () => {
    seen.push('status');
  });
  await Promise.resolve();
  assert.deepEqual(seen, ['write-start']);
  writing.resolve();
  await Promise.all([write, status]);
  assert.deepEqual(seen, ['write-start', 'write-end', 'status']);
  queue.close();
});

test('file reads run beside each other and beside a slow search, and a write waits for the reads before it', async () => {
  const queue = createRemoteCallQueue();
  const read = deferred();
  const search = deferred();
  const seen = [];
  const reading = queue.run('readProjectFile', async () => {
    seen.push('read-start');
    await read.promise;
    seen.push('read-end');
  });
  const searching = queue.run('searchWorkspaceText', async () => {
    seen.push('search-start');
    await search.promise;
  });
  const stat = queue.run('statProjectFile', async () => void seen.push('stat'));
  const write = queue.run('writeProjectFile', async () => void seen.push('write'));
  await stat;
  assert.deepEqual([...seen].sort(), ['read-start', 'search-start', 'stat']);
  read.resolve();
  await Promise.all([reading, write]);
  assert.deepEqual(seen.slice(3), ['read-end', 'write']);
  search.resolve();
  await searching;
  queue.close();
});

test('a file opening, a picture uploading or a message on its way holds no answer to a waiting turn', async () => {
  const connection = {};
  const held = deferred();
  const seen = [];
  const run = (method, params = []) => runQueued(connection, method, params, async () => void seen.push(method));
  const busy = [
    runQueued(connection, 'readProjectFile', [], () => held.promise),
    runQueued(connection, 'readAttachmentThumbnail', [], () => held.promise),
    runQueued(
      connection,
      'invokeCapability',
      [{ capability: 'stageAttachmentOriginal', args: [] }],
      () => held.promise
    ),
    runQueued(connection, 'fileDownloadBegin', [], () => held.promise),
    runQueued(connection, 'submitToSession', [], () => held.promise),
  ];
  await run('resolveToolApprovalForSession');
  await run('provideSecretInput');
  assert.deepEqual(seen, ['resolveToolApprovalForSession', 'provideSecretInput']);
  // A stop keeps its place behind the message it may stop.
  const stop = run('abortSession');
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(seen.length, 2);
  held.resolve();
  await Promise.all([...busy, stop]);
});

test('a message goes out while a file opens and a picture uploads; a file write still waits for the open', async () => {
  const connection = {};
  const held = deferred();
  const seen = [];
  const run = (method, params = []) => runQueued(connection, method, params, async () => void seen.push(method));
  const busy = [
    runQueued(connection, 'readProjectFile', [], () => held.promise),
    runQueued(
      connection,
      'invokeCapability',
      [{ capability: 'stageAttachmentOriginal', args: [] }],
      () => held.promise
    ),
  ];
  await run('submitToSession');
  await run('prefetchSession');
  await run('abortSession');
  const write = run('writeProjectFile');
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(seen, ['submitToSession', 'prefetchSession', 'abortSession']);
  held.resolve();
  await Promise.all([...busy, write]);
  assert.equal(seen.at(-1), 'writeProjectFile');
});

test('the whole session list on its way holds no other call, and is asked for after the changes before it', async () => {
  const connection = {};
  const [rename, list] = [deferred(), deferred()];
  const seen = [];
  const run = (method, held) =>
    runQueued(connection, method, [], async () => {
      seen.push(method);
      await held?.promise;
    });
  const renaming = run('renameSession', rename);
  const listing = run('listSessions', list);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(seen, ['renameSession'], 'the list is read with the change before it');
  rename.resolve();
  await renaming;
  await run('getNotificationPreferences');
  await run('markSessionRead');
  await run('readSettings');
  list.resolve();
  await listing;
  assert.deepEqual([...seen].sort(), [
    'getNotificationPreferences',
    'listSessions',
    'markSessionRead',
    'readSettings',
    'renameSession',
  ]);
});

test("a conversation the page already holds is shown beside a launch's reads and the settings behind them", async () => {
  const connection = {};
  const held = deferred();
  const seen = [];
  const run = (method, params = []) => runQueued(connection, method, params, async () => void seen.push(method));
  const reads = ['readSettings', 'listProjects'].map((method) => runQueued(connection, method, [], () => held.promise));
  const settings = run('getNotificationPreferences');
  const write = run('markSessionRead');
  await run('refreshSessionState', ['s1']);
  await settings;
  assert.deepEqual([...seen].sort(), ['getNotificationPreferences', 'refreshSessionState']);
  held.resolve();
  await Promise.all([...reads, write]);
  assert.equal(seen.at(-1), 'markSessionRead', 'a call that changes something keeps its place behind the reads');
});
test('a project-list change is ordered with the file calls around it', async () => {
  const queue = createRemoteCallQueue();
  const seen = [];
  const calls = ['addProject', 'listProjects', 'renameProject', 'listProjectDir', 'removeProject'].map((name) =>
    queue.run(name, async () => void seen.push(name))
  );
  await Promise.all(calls);
  assert.deepEqual(seen, ['addProject', 'listProjects', 'renameProject', 'listProjectDir', 'removeProject']);
  queue.close();
});

for (const method of ['previewProjectFile', 'localPageUrl', 'readAttachmentThumbnail', 'previewUndo']) {
  test(`a ${method} read neither waits for an in-flight call nor holds the call queued after it`, async () => {
    const queue = createRemoteCallQueue();
    const snapshot = deferred();
    const preview = deferred();
    const seen = [];
    const snapshotting = queue.run('getSnapshot', async () => {
      seen.push('snapshot-start');
      await snapshot.promise;
    });
    const previewing = queue.run(method, async () => {
      seen.push('preview-start');
      await preview.promise;
    });
    await queue.run('readSettings', async () => void seen.push('settings'));
    assert.deepEqual([...seen].sort(), ['preview-start', 'settings', 'snapshot-start']);
    const write = queue.run('writeProjectFile', async () => void seen.push('write'));
    preview.resolve();
    await previewing;
    assert.equal(seen.includes('write'), false, 'a later mutation still waits for every in-flight read');
    snapshot.resolve();
    await Promise.all([snapshotting, write]);
    assert.equal(seen.at(-1), 'write');
    queue.close();
  });
}

test('preview ranges, pages, pane ranges and local file reads filling their lanes never hold an interactive call', async () => {
  const queue = createRemoteCallQueue();
  const held = deferred();
  // Three ranges read ahead plus another file's first range, a pane's ranges, and two attachments read whole.
  const bulk = [
    ...Array.from({ length: 4 }, () => queue.run('previewProjectFileRange', () => held.promise)),
    ...Array.from({ length: 2 }, () => queue.run('visualizePaneRange', () => held.promise)),
    ...Array.from({ length: 6 }, () => queue.run('previewProjectPageFiles', () => held.promise)),
    ...Array.from({ length: 3 }, () => queue.run('readLocalFile', () => held.promise)),
  ];
  const seen = [];
  const interactive = ['getSnapshot', 'readSettings', 'submitToSession', 'listProjectDir'].map((method) =>
    queue.run(method, async () => void seen.push(method))
  );
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(seen, ['getSnapshot', 'readSettings', 'submitToSession', 'listProjectDir']);
  await Promise.all(interactive);
  held.resolve();
  await Promise.all(bulk);
  queue.close();
});

test('preview ranges, project pages and local file reads still run after the mutations queued before them', async () => {
  const queue = createRemoteCallQueue();
  const writing = deferred();
  const seen = [];
  const write = queue.run('writeProjectFile', async () => {
    await writing.promise;
    seen.push('write');
  });
  const methods = ['previewProjectFileRange', 'previewProjectPage', 'previewProjectPageFiles', 'readLocalFile'];
  const reads = methods.map((method) => queue.run(method, async () => void seen.push(method)));
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(seen, []);
  writing.resolve();
  await Promise.all([write, ...reads]);
  assert.deepEqual([seen[0], seen.slice(1).sort()], ['write', methods]);
  queue.close();
});

test('a visualize pane opens beside the slow reads and writes a phone has out, and its panel commands hold no read', async () => {
  const connection = {};
  const held = deferred();
  const busy = [
    runQueued(connection, 'gitReview', [], () => held.promise),
    runQueued(connection, 'gitReview', [], () => held.promise),
    runQueued(connection, 'getSnapshot', [], () => held.promise),
    runQueued(connection, 'writeProjectFile', [], () => held.promise),
  ];
  const seen = [];
  const pane = (method, params = []) => runQueued(connection, method, params, async () => void seen.push(method));
  await Promise.all([
    pane('visualizeCommand', [{ action: 'activate', sessionId: 's1', tabId: 't1' }]),
    pane('visualizePaneFile'),
    pane('visualizePaneAssets'),
    pane('visualizePaneRange'),
    pane('visualizePaneInline'),
    pane('visualizePanePages'),
  ]);
  assert.equal(seen.length, 6);
  // A command that writes a file keeps its place behind the write before it.
  const restore = pane('visualizeCommand', [{ action: 'restore', sessionId: 's1', tabId: 't1', version: 1 }]);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(seen.length, 6);
  held.resolve();
  await Promise.all([...busy, restore]);
  assert.equal(seen.length, 7);
});

test('a session diff that runs for minutes holds neither a write, a read behind it, nor the visualize panel', async () => {
  const connection = {};
  const held = deferred();
  const run = (method, params, task) => runQueued(connection, method, params, task);
  const review = [{ capability: 'getSessionReviewDiff', args: [], sessionId: 's1' }];
  const diffs = Array.from({ length: 4 }, () => run('invokeCapability', review, () => held.promise));
  const seen = [];
  const calls = ['writeProjectFile', 'getSnapshot'].map((method) =>
    run(method, [], async () => void seen.push(method))
  );
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(seen, ['writeProjectFile', 'getSnapshot']);

  const status = run('gitStatus', ['/work'], () => held.promise);
  const write = run('writeProjectFile', [], async () => void seen.push('write behind the status'));
  await run('visualizeState', [{ deferInline: true }], async () => void seen.push('visualizeState'));
  assert.deepEqual(seen.slice(2), ['visualizeState']);
  held.resolve();
  await Promise.all([...diffs, ...calls, status, write]);
});

test('the counts an open context dialog waits for hold no other call, its own next reading included', async () => {
  const connection = {};
  const held = deferred();
  const context = (options) => [{ capability: 'contextStatus', args: [options], sessionId: 's1' }];
  const counted = runQueued(
    connection,
    'invokeCapability',
    context({ inspect: true, whenCounted: true }),
    () => held.promise
  );
  const seen = [];
  await runQueued(connection, 'writeProjectFile', [], async () => void seen.push('write'));
  await runQueued(connection, 'invokeCapability', context({ inspect: true }), async () => void seen.push('reading'));
  assert.deepEqual(seen, ['write', 'reading']);
  held.resolve('counted');
  assert.equal(await counted, 'counted');
});

for (const action of ['close', 'activate', 'version', 'reopen', 'restore', 'network']) {
  test(`a tab list asked after a visualize ${action} is read once it ended, a session diff beside it still out`, async () => {
    const connection = {};
    const [diff, change] = [deferred(), deferred()];
    const seen = [];
    const review = [{ capability: 'getSessionReviewDiff', args: [], sessionId: 's1' }];
    const diffs = [1, 2].map(() => runQueued(connection, 'invokeCapability', review, () => diff.promise));
    const command = runQueued(connection, 'visualizeCommand', [{ action, sessionId: 's1', tabId: 't1' }], async () => {
      await change.promise;
      seen.push(action);
    });
    const listed = runQueued(connection, 'visualizeState', [{}], async () => void seen.push('tabs'));
    await runQueued(connection, 'visualizePaneFile', ['s1', 't1', 0], async () => void seen.push('pane'));
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(seen, ['pane']);
    change.resolve();
    await Promise.all([command, listed]);
    assert.deepEqual(seen, ['pane', action, 'tabs']);
    diff.resolve();
    await Promise.all(diffs);
  });
}

test('a tab list is read after a visualize command that failed', async () => {
  const connection = {};
  const failing = runQueued(connection, 'visualizeCommand', [{ action: 'close', sessionId: 's1', tabId: 't1' }], () => {
    throw new Error('gone');
  });
  const listed = runQueued(connection, 'visualizeState', [{}], async () => 'tabs');
  await assert.rejects(failing, /gone/);
  assert.equal(await listed, 'tabs');
});

test('an attachment read while a large preview reads ahead: neither waits on the other forever', {
  timeout: 10_000,
}, async () => {
  const connection = {};
  const MiB = 1024 * 1024;
  const previewSize = 8 * MiB;
  const firstRange = deferred();
  let firstAsked;
  const asked = new Promise((resolve) => {
    firstAsked = resolve;
  });
  const previewRange = async ([, , , offset, length]) => {
    if (offset === 0) {
      firstAsked();
      await firstRange.promise;
    }
    const bytes = Math.max(0, Math.min(length, previewSize - offset));
    return { data: new Uint8Array(bytes), mime: 'video/mp4', offset, size: previewSize, mtimeMs: 1 };
  };
  const call = (method, params) => runQueued(connection, method, params, () => previewRange(params));
  const previewing = readRemoteFile(call, ['p', 'big.mp4', null], 64 * MiB);
  await asked;
  const localSize = 3 * MiB + 1;
  const client = {
    bulkReads: new LinkWindow(4 * MiB),
    call: async (method, params) => {
      if (method === 'projectFs/readLocal') {
        // Answered after the preview's ranges read ahead took the byte budget.
        await new Promise((resolve) => setImmediate(resolve));
        return { name: 'a.png', size: localSize, mimeType: 'image/png', transferId: 't1', version: 'v1' };
      }
      if (method === 'transfer/endRead') return true;
      const end = Math.min(localSize, params.offset + params.length);
      return { data: new Uint8Array(end - params.offset), eof: end >= localSize };
    },
  };
  const host = { ctx: connection, client: () => client, declareLane() {} };
  const attaching = runQueued(connection, 'readLocalFile', ['C:/x/a.png'], () =>
    attachments.calls.readLocalFile(['C:/x/a.png'], host)
  );
  firstRange.resolve();
  const [preview, attachment] = await Promise.all([previewing, attaching]);
  assert.equal(preview.size, previewSize);
  assert.equal(attachment.data.length, localSize);
});

test('a page snapshot render rides the slow-read lane: it holds no read queued after it and waits for earlier writes', async () => {
  const queue = createRemoteCallQueue();
  const write = deferred();
  const render = deferred();
  const seen = [];
  const writing = queue.run('writeProjectFile', async () => {
    seen.push('write');
    await write.promise;
  });
  const capturing = queue.run('captureFileSnapshot', async () => {
    seen.push('capture-start');
    await render.promise;
  });
  write.resolve();
  await writing;
  await queue.run('getSnapshot', async () => void seen.push('snapshot'));
  await queue.run('readSettings', async () => void seen.push('settings'));
  assert.equal(seen[0], 'write', 'the render still runs after the write before it');
  assert.deepEqual(
    [...seen].sort(),
    ['capture-start', 'settings', 'snapshot', 'write'],
    'the reads ran while the render is out'
  );
  render.resolve();
  await capturing;
  queue.close();
});
