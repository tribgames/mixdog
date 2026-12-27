import assert from 'node:assert/strict';
import test from 'node:test';
import { createBrowserPageClient } from './browser-page-client.ts';

const frame = (documentId = 'p1:1') => ({
  documentId,
  frameId: documentId,
  webContentsId: 1,
  url: 'https://example.test',
  title: 'Page',
  loading: false,
  canGoBack: false,
  canGoForward: false,
  width: 800,
  height: 600,
  viewportWidth: 800,
  viewportHeight: 600,
});

for (const mode of ['capture-failure', 'capture-pending', 'decode-failure']) {
  test(`${mode}: native facts initialize tabs and navigation without accepting undisplayed pixels`, async () => {
    const facts = { ...frame(), tabs: [{ id: 'p1', active: true, title: 'Blank', url: 'about:blank' }] };
    const sent = [];
    const pixels = [];
    const metadata = [];
    let finish;
    const client = createBrowserPageClient({
      sessionId: 's',
      update: (value) => pixels.push(value),
      updateMetadata: (value) => metadata.push(value),
      prepare: async () => {
        if (mode === 'decode-failure') throw new Error('decode failed');
      },
      failure: (error) => assert.fail(error),
      api: {
        browserPageMetadata: async () => facts,
        browserPageFrame: async () => {
          if (mode === 'capture-failure') throw new Error('capture failed');
          if (mode === 'capture-pending')
            return new Promise((resolve) => {
              finish = resolve;
            });
          return frame();
        },
        browserPageControl: async (_session, action) => {
          sent.push(action);
          return { remainingTabs: 1 };
        },
      },
    });
    const read = client.poll();
    const settled = mode === 'capture-pending' ? read : assert.rejects(read, /capture failed|decode failed/);
    const node = new EventTarget();
    client.bind(node, () => {});
    await node.loadURL('https://example.test/next');
    await node.createTab();
    await node.closeTab('p1');
    assert.equal(node.getWebContentsId(), 1);
    assert.deepEqual(node.getTabs(), facts.tabs);
    assert.deepEqual(
      sent.map(({ type }) => type),
      ['navigate', 'new-tab', 'close-tab']
    );
    assert.ok(sent.every(({ documentId }) => documentId === facts.documentId));
    assert.equal(client.frame(), null);
    assert.equal(pixels.length, 0);
    assert.ok(metadata.length > 0);
    client.dispose();
    finish?.(frame());
    await settled;
  });
}

test('new native metadata cannot retarget input from old visible pixels', async () => {
  let latest = frame();
  const sent = [];
  const client = createBrowserPageClient({
    sessionId: 's',
    update() {},
    failure() {},
    api: {
      browserPageFrame: async () => frame(),
      browserPageMetadata: async () => latest,
      browserPageControl: async (_session, action) => {
        sent.push(action);
      },
    },
  });
  await client.poll();
  latest = frame('p2:1');
  await client.pollMetadata();
  await client.control({
    type: 'pointer',
    phase: 'mousePressed',
    x: 10,
    y: 20,
    button: 'left',
    buttons: 1,
    modifiers: 0,
    clickCount: 1,
  });
  await client.control({ type: 'wheel', x: 10, y: 20, deltaX: 0, deltaY: 40 });
  await client.control({ type: 'text', text: 'old visible document' });
  await client.control({ type: 'resize', width: 600, height: 400 });
  assert.deepEqual(
    sent.map(({ documentId }) => documentId),
    ['p1:1', 'p1:1', 'p1:1', 'p2:1']
  );
  client.dispose();
});

test('queued human input retains the document seen at dispatch and never retargets to a later frame', async () => {
  let latest = frame();
  let unblock;
  const gate = new Promise((resolve) => {
    unblock = resolve;
  });
  const sent = [];
  const client = createBrowserPageClient({
    sessionId: 'session-a',
    update() {},
    failure() {},
    api: {
      browserPageFrame: async () => latest,
      async browserPageControl(session, input) {
        sent.push({ session, ...input });
        if (sent.length === 1) await gate;
      },
    },
  });
  await client.poll();
  const first = client.control({ type: 'text', text: 'first' });
  const second = client.control({ type: 'text', text: 'second' });
  latest = frame('p1:2');
  await client.poll();
  unblock();
  await Promise.all([first, second]);
  assert.deepEqual(
    sent.map(({ session, documentId, text }) => ({ session, documentId, text })),
    [
      { session: 'session-a', documentId: 'p1:1', text: 'first' },
      { session: 'session-a', documentId: 'p1:1', text: 'second' },
    ]
  );
});

test('input failures do not replay the failed edit or strand subsequent input', async () => {
  const sent = [];
  const failures = [];
  const client = createBrowserPageClient({
    sessionId: 's',
    update() {},
    failure: (value) => failures.push(value),
    api: {
      browserPageFrame: async () => frame(),
      async browserPageControl(_session, input) {
        sent.push(input.text);
        if (input.text === 'bad') throw new Error('document changed');
      },
    },
  });
  await client.poll();
  await assert.rejects(client.control({ type: 'text', text: 'bad' }), /document changed/);
  await client.control({ type: 'text', text: 'good' });
  assert.deepEqual(sent, ['bad', 'good']);
  assert.ok(failures.includes('document changed'));
});

test('navigation invalidates queued motion without sending it to the new document', async () => {
  let latest = frame();
  const sent = [];
  const failures = [];
  let refreshes = 0;
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const client = createBrowserPageClient({
    sessionId: 's',
    update() {},
    failure: (error) => failures.push(error),
    api: {
      browserPageFrame: async () => latest,
      browserPageControl: async (_session, input) => {
        if (input.type === 'text') await gate;
        else sent.push(input);
      },
    },
  });
  await client.poll();
  const typing = client.control({ type: 'text', text: 'holds the input queue' });
  client.setRefresh(() => {
    refreshes += 1;
  });
  const move = client.control({
    type: 'pointer',
    phase: 'mouseMoved',
    x: 1,
    y: 1,
    button: 'none',
    buttons: 0,
    modifiers: 0,
    clickCount: 0,
  });
  latest = frame('p1:2');
  await client.poll();
  release();
  await Promise.all([typing, move]);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(sent, []);
  assert.deepEqual(failures, []);
  assert.equal(refreshes, 2);
});

test('stale hover is silent but rejected clicks and other errors report once without replay', async () => {
  const failures = [];
  const sent = [];
  let refreshes = 0;
  let message = 'Browser page changed; input was not sent.';
  const client = createBrowserPageClient({
    sessionId: 's',
    update() {},
    failure: (error) => failures.push(error),
    api: {
      browserPageFrame: async () => frame(),
      async browserPageControl(_session, input) {
        sent.push(input);
        throw new Error(message);
      },
    },
  });
  await client.poll();
  client.setRefresh(() => {
    refreshes += 1;
  });
  const pointer = {
    type: 'pointer',
    phase: 'mouseMoved',
    x: 1,
    y: 1,
    button: 'none',
    buttons: 0,
    modifiers: 0,
    clickCount: 0,
  };
  client.fire(pointer);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(failures, []);
  assert.equal(refreshes, 1);
  client.fire({ ...pointer, phase: 'mousePressed', button: 'left', buttons: 1 });
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(failures, [message]);
  failures.length = 0;
  message = 'Browser dialog is blocking input.';
  client.fire({ ...pointer });
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(failures, [message]);
  assert.equal(sent.length, 3);
});

test('a page transition during capture recovers without publishing a stale frame or an error', async () => {
  let reads = 0;
  const updates = [];
  const client = createBrowserPageClient({
    sessionId: 's',
    update: (value) => updates.push(value),
    failure: (error) => assert.fail(error),
    api: {
      browserPageFrame: async () => {
        if (++reads === 1) throw new Error('Browser page changed during capture.');
        return frame('p1:2');
      },
    },
  });
  await client.poll();
  assert.equal(reads, 2);
  assert.deepEqual(
    updates.map((value) => value.documentId),
    ['p1:2']
  );
});

test('page-change edits report rejection after refresh without replay, and resize/navigation recovery is bounded', async () => {
  for (const action of [
    { type: 'pointer', phase: 'mousePressed', x: 1, y: 1, button: 'left', buttons: 1, modifiers: 0, clickCount: 1 },
    { type: 'text', text: 'do not replay' },
    { type: 'zoom', factor: 0.8 },
    { type: 'navigate', url: 'https://example.test/next' },
    { type: 'reload' },
    { type: 'resize', width: 800, height: 600 },
  ]) {
    let calls = 0;
    let reads = 0;
    const failures = [];
    const client = createBrowserPageClient({
      sessionId: 's',
      update() {},
      failure: (error) => failures.push(error),
      api: {
        browserPageFrame: async () => frame(`p1:${++reads}`),
        browserPageControl: async () => {
          calls++;
          throw new Error('Browser page changed; input was not sent.');
        },
      },
    });
    await client.poll();
    const deliberate = action.type === 'pointer' || action.type === 'text';
    if (deliberate) await assert.rejects(client.control(action), /input was not sent/);
    else await client.control(action);
    assert.equal(calls, action.type === 'resize' || action.type === 'navigate' ? 2 : 1);
    assert.equal(reads, 2);
    assert.equal(client.frame().documentId, 'p1:2');
    assert.deepEqual(failures, deliberate ? ['Browser page changed; input was not sent.'] : []);
  }
});

test('a pending display sample does not delay motion, resize, or the keystroke behind them', {
  timeout: 1000,
}, async () => {
  let finish;
  let slow = false;
  const sent = [];
  const client = createBrowserPageClient({
    sessionId: 's',
    update() {},
    failure: (error) => assert.fail(error),
    api: {
      browserPageFrame: () =>
        slow
          ? new Promise((resolve) => {
              finish = resolve;
            })
          : Promise.resolve(frame()),
      browserPageControl: async (_session, input) => {
        sent.push(input);
      },
    },
  });
  await client.poll();
  slow = true;
  const sample = client.poll();
  try {
    const move = client.control({
      type: 'pointer',
      phase: 'mouseMoved',
      x: 1,
      y: 1,
      button: 'none',
      buttons: 0,
      modifiers: 0,
      clickCount: 0,
    });
    const resize = client.control({ type: 'resize', width: 900, height: 700 });
    const key = client.control({ type: 'key', key: 'Tab' });
    await Promise.all([move, resize, key]);
    assert.deepEqual(
      sent.filter((input) => input.type !== 'resize').map((input) => input.type),
      ['pointer', 'key']
    );
    assert.equal(sent.filter((input) => input.type === 'resize').length, 1);
    assert.ok(sent.every((input) => input.documentId === 'p1:1'));
  } finally {
    finish(frame());
    await sample;
    client.dispose();
  }
});
