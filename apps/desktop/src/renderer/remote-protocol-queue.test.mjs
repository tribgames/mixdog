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

test('a slow read never fences the reads and changes issued after it', async () => {
  const later = {
    listProviderModels: ['getQuotaAutoResume', 'setQuotaAutoResume', 'readSettings'],
    'invokeCapability:getTurnReviewDiff': ['statProjectFile', 'markSessionRead'],
    resolveLocalPaths: ['readSettings', 'submitToSession'],
    // A usage sweep, and the order a resuming phone sent its reads in (daemon.log, 2026-10-17 20:37:59).
    'readCapabilities:slow': [
      'readActivityRailPins',
      'readHostDisplayPreferences',
      'getUpdaterState',
      'readSettings',
      'viewerDevice',
      'readCapabilities',
      'listProjects',
      'getSnapshot',
    ],
  };
  for (const [slow, methods] of Object.entries(later)) {
    const queue = createRemoteCallQueue();
    const held = deferred();
    const seen = [];
    const reading = queue.run(slow, async () => {
      await held.promise;
      seen.push(slow);
    });
    const calls = methods.map((method) => queue.run(method, async () => seen.push(method)));
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(seen, methods, slow);
    held.resolve();
    await Promise.all([reading, ...calls]);
    assert.deepEqual(seen, [...methods, slow]);
    queue.close();
  }
});

test('disconnect rejects queued dictation calls and slow searches', async () => {
  for (const [method, queue] of [
    ['invokeCapability:transcribeAudio', createRemoteCallQueue(4, 2, 1)],
    ['searchWorkspaceText', createRemoteCallQueue(4, 1)],
  ]) {
    const gate = deferred();
    let ran = 0;
    const running = queue.run(method, async () => {
      ran += 1;
      await gate.promise;
    });
    const queued = queue.run(method, async () => {
      ran += 1;
    });
    const rejected = assert.rejects(queued, /disconnected/, method);
    await new Promise((resolve) => setImmediate(resolve));
    queue.close();
    gate.resolve();
    await Promise.all([running, rejected]);
    assert.equal(ran, 1, method);
  }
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

test('previews, project pages, local file reads, searches and dictation still run after the mutations queued before them', async () => {
  const queue = createRemoteCallQueue();
  const writing = deferred();
  const seen = [];
  const write = queue.run('writeProjectFile', async () => {
    await writing.promise;
    seen.push('write');
  });
  const methods = [
    'invokeCapability:prepareTranscription',
    'invokeCapability:transcribeAudio',
    'previewProjectFileRange',
    'previewProjectPage',
    'previewProjectPageFiles',
    'readLocalFile',
    'searchProjectFiles',
  ];
  const reads = methods.map((method) => queue.run(method, async () => void seen.push(method)));
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(seen, []);
  writing.resolve();
  await Promise.all([write, ...reads]);
  assert.deepEqual([seen[0], seen.slice(1).sort()], ['write', methods]);
  queue.close();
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
