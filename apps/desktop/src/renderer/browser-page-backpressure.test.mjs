import assert from 'node:assert/strict';
import test from 'node:test';
import { createBrowserPageClient } from './browser-page-client.ts';
import { BROWSER_INPUT_WAIT_MS } from '../shared/browser-input-policy.ts';
import { normalizeBrowserPageControl } from '../shared/browser-page-control.ts';

const tick = () => new Promise((resolve) => setImmediate(resolve));
const pointer = (phase, x, buttons = 0) => ({
  type: 'pointer',
  phase,
  x,
  y: 10,
  buttons,
  button: buttons ? 'left' : 'none',
  modifiers: 0,
  clickCount: 1,
});

test('tab controls escape stalled edits and invalidate unstarted input even after switching back', async () => {
  const f = await fixture();
  try {
    const oldEdit = f.client.control({ type: 'text', text: 'do not revive' });
    await f.client.control({ type: 'select-tab', tabId: 'p2' });
    await f.client.control({ type: 'select-tab', tabId: 'p1' });
    await f.client.control({ type: 'new-tab' });
    await f.client.control({ type: 'close-tab', tabId: 'p2' });
    assert.deepEqual(
      f.sent.slice(1).map((a) => a.type),
      ['select-tab', 'select-tab', 'new-tab', 'close-tab']
    );
    f.release();
    await Promise.all([f.held, oldEdit]);
    await f.client.control({ type: 'text', text: 'fresh' });
    assert.equal(
      f.sent.some((a) => a.text === 'do not revive'),
      false
    );
    assert.equal(f.sent.at(-1).text, 'fresh');
  } finally {
    f.release();
    f.client.dispose();
  }
});

async function fixture() {
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const sent = [];
  const failures = [];
  let unconfirmed = '';
  let recoveries = 0;
  const client = createBrowserPageClient({
    sessionId: 's',
    update() {},
    failure: (error) => failures.push(error),
    recovered: () => {
      recoveries++;
    },
    unconfirmedText: (value) => {
      unconfirmed = value;
    },
    api: {
      browserPageFrame: async () => ({
        documentId: 'p1:1',
        frameId: 'f1',
        webContentsId: 1,
        url: 'https://example.test',
        width: 800,
        height: 600,
        viewportWidth: 800,
        viewportHeight: 600,
      }),
      browserPageControl: async (_session, action) => {
        normalizeBrowserPageControl(action);
        sent.push({ ...action });
        if (action.text === 'hold') await gate;
      },
    },
  });
  await client.poll();
  const held = client.control({ type: 'text', text: 'hold' });
  await tick();
  return { client, sent, failures, release, held, recoveries: () => recoveries, unconfirmed: () => unconfirmed };
}

test('coalescing never moves drag motion across a press, release, or direct control call', async () => {
  const f = await fixture();
  try {
    f.client.fire(pointer('mouseMoved', 10));
    const down = f.client.control(pointer('mousePressed', 10, 1));
    f.client.fire(pointer('mouseMoved', 20, 1));
    f.client.fire(pointer('mouseMoved', 30, 1));
    f.client.fire(pointer('mouseReleased', 30));
    f.client.fire(pointer('mouseMoved', 40));
    f.release();
    await Promise.all([f.held, down]);
    await f.client.control({ type: 'text', text: 'barrier' });
    assert.deepEqual(
      f.sent.filter((a) => a.type === 'pointer').map((a) => [a.phase, a.x, a.buttons]),
      [
        ['mouseMoved', 10, 0],
        ['mousePressed', 10, 1],
        ['mouseMoved', 30, 1],
        ['mouseReleased', 30, 0],
        ['mouseMoved', 40, 0],
      ]
    );
  } finally {
    f.release();
    f.client.dispose();
  }
});

test('expired pointer gestures are not replayed, while an already-sent press is released', async (t) => {
  let now = 0;
  t.mock.method(performance, 'now', () => now);
  const f = await fixture();
  try {
    const press = f.client.control(pointer('mousePressed', 10, 1));
    f.release();
    await Promise.all([f.held, press]);
    // Enqueue both before their promise callbacks start.
    const edit = f.client.control(pointer('mousePressed', 20, 1));
    const release = f.client.control(pointer('mouseReleased', 10));
    now += BROWSER_INPUT_WAIT_MS + 1;
    await assert.rejects(edit, /input expired; input was not sent/);
    await release;
    assert.equal(
      f.sent.some((a) => a.phase === 'mousePressed' && a.x === 20),
      false
    );
    assert.equal(f.sent.at(-1).phase, 'mouseReleased');
    await f.client.control({ type: 'text', text: 'fresh' });
    assert.equal(f.sent.at(-1).text, 'fresh');
  } finally {
    f.release();
    f.client.dispose();
  }
});

test('a rejected focus gesture preserves subsequent unsent text without replaying it on the wrong field', async (t) => {
  let now = 0;
  t.mock.method(performance, 'now', () => now);
  const f = await fixture();
  try {
    const batch = Promise.allSettled([
      f.client.control(pointer('mousePressed', 20, 1)),
      ...Array.from({ length: 8 }, (_, index) => f.client.control({ type: 'text', text: `old-${index}` })),
    ]);
    now = BROWSER_INPUT_WAIT_MS + 1;
    f.release();
    await Promise.all([f.held, batch]);
    assert.equal(f.failures.length, 1);
    assert.match(f.failures[0], /input expired/);
    assert.equal(
      f.sent.some((action) => action.text?.startsWith('old-')),
      false
    );
    assert.equal(f.unconfirmed(), Array.from({ length: 8 }, (_, index) => `old-${index}`).join(''));
    await f.client.control({ type: 'text', text: 'fresh' });
    assert.equal(f.sent.at(-1).text, 'fresh');
    assert.equal(f.failures.length, 1);
  } finally {
    f.release();
    f.client.dispose();
  }
});

test('slow preceding input does not expire Korean/English typing or reorder editing keys', async (t) => {
  let now = 0;
  t.mock.method(performance, 'now', () => now);
  const f = await fixture();
  try {
    for (const text of ['ㅎ', '하', '한'])
      f.client.fire({
        type: 'composition',
        text,
        selectionStart: 1,
        selectionEnd: 1,
      });
    f.client.fire({ type: 'composition-end', text: '한' });
    for (const text of ['ㄱ', '그', '글'])
      f.client.fire({
        type: 'composition',
        text,
        selectionStart: 1,
        selectionEnd: 1,
      });
    f.client.fire({ type: 'composition-end', text: '글' });
    for (const text of ' abc') f.client.fire({ type: 'text', text });
    const end = f.client.control({ type: 'key', key: 'Backspace' });
    now = BROWSER_INPUT_WAIT_MS + 1000;
    f.release();
    await Promise.all([f.held, end]);
    assert.deepEqual(
      f.sent.slice(1).map(({ type, text, key }) => [type, text ?? key]),
      [
        ['composition', '한'],
        ['composition-end', '한'],
        ['composition', '글'],
        ['composition-end', '글'],
        ['text', ' abc'],
        ['key', 'Backspace'],
      ]
    );
    assert.deepEqual(f.failures, []);
    assert.equal(f.unconfirmed(), '');
  } finally {
    f.release();
    f.client.dispose();
  }
});

test('unconfirmed text remains recoverable in input order and is never automatically resent', async () => {
  const f = await fixture();
  try {
    const pending = Array.from({ length: 127 }, (_, i) => f.client.control({ type: 'text', text: String(i) }));
    f.client.fire({ type: 'text', text: '한글 복구' });
    assert.equal(f.unconfirmed(), '한글 복구');
    await f.client.control({ type: 'select-tab', tabId: 'p2' });
    f.release();
    await Promise.all([f.held, ...pending]);
    assert.equal(f.unconfirmed(), `${Array.from({ length: 127 }, (_, i) => String(i)).join('')}한글 복구`);
    assert.equal(
      f.sent.some((row) => row.text === '한글 복구'),
      false
    );
    f.client.clearUnconfirmedText();
    assert.equal(f.unconfirmed(), '');
  } finally {
    f.release();
    f.client.dispose();
  }
});

test('stop and reload bypass a blocked client without releasing the fence for ordinary input', async () => {
  const f = await fixture();
  try {
    const queued = f.client.control({ type: 'text', text: 'queued' });
    await f.client.control({ type: 'stop' });
    await f.client.control({ type: 'reload' });
    assert.deepEqual(
      f.sent.map((a) => a.type),
      ['text', 'stop', 'reload']
    );
    assert.equal(
      f.sent.some((a) => a.text === 'queued'),
      false
    );
    f.release();
    await Promise.all([f.held, queued]);
  } finally {
    f.release();
    f.client.dispose();
  }
});
