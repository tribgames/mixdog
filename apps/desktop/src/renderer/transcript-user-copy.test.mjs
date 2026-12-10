import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

// What a user row's "Copy message" control puts on the clipboard.
const { restore } = installTestDom(null, {
  html: '<!doctype html><body><main></main></body>',
  jsdom: { pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver'],
});
test.after(() => restore());

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { TranscriptRow } = await import('./transcript-row.tsx');
const { MarkdownSessionContext } = await import('./MarkdownLink.tsx');
const { registerSentAttachments } = await import('./attachment-menu.ts');
const { SteerContext } = await import('./steer-actions.ts');
const { islandGitRequestDisplayText, ISLAND_GIT_INSTRUCTIONS_HEAD } = await import('./island-git-request-text.ts');

const writes = [];
Object.defineProperty(navigator, 'clipboard', {
  configurable: true,
  value: {
    writeText: async (value) => {
      writes.push(value);
    },
  },
});

async function renderRow(item) {
  window.mixdogDesktop = {};
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () =>
    root.render(
      React.createElement(
        MarkdownSessionContext.Provider,
        { value: 's1' },
        React.createElement(TranscriptRow, { item })
      )
    )
  );
  return { host, unmount: () => act(async () => root.unmount()) };
}

async function copiedText(item) {
  const { host, unmount } = await renderRow(item);
  try {
    const control = host.querySelector('.message-user-actions button');
    assert.ok(control, 'the row offers a copy control');
    writes.length = 0;
    await act(async () => control.click());
    assert.equal(writes.length, 1, 'one clipboard write');
    assert.equal(control.getAttribute('aria-label'), 'Copied');
    return writes[0];
  } finally {
    await unmount();
  }
}

test('a plain prompt copies its text', async () => {
  const text = 'Rename the helper\nand update its callers';
  assert.equal(await copiedText({ kind: 'user', id: 'c1', text }), text);
});

test('a prompt with a pasted block copies the pasted text in its place', async () => {
  const token = '[Pasted text #1 +2 lines]';
  registerSentAttachments('c2', [
    { token, kind: 'text', name: 'Pasted text · 2 lines', mimeType: 'text/plain', data: 'one\ntwo', paste: true },
  ]);
  assert.equal(
    await copiedText({ kind: 'user', id: 'c2', text: `before\n${token}\nafter` }),
    'before\none\ntwo\nafter'
  );
});

test('a prompt with an image copies its words without the image marker', async () => {
  const text = 'What is wrong in [Image #1] here?';
  assert.equal(await copiedText({ kind: 'user', id: 'c3', text }), 'What is wrong in here?');
});

test('a git request row copies its shown label, not the command sent to the model', async () => {
  const card = islandGitRequestDisplayText('commit-push', 'Commit · push', 'Working tree · Files 2');
  const text = `${card}\n\n${ISLAND_GIT_INSTRUCTIONS_HEAD}commit-push. The user pressed "Commit · push"; carry it out.`;
  assert.equal(await copiedText({ kind: 'user', id: 'c4', text }), 'Commit · push');
});

test('user rows carry no live region at rest; a copy is announced through the one region the window shares', async () => {
  const first = await renderRow({ kind: 'user', id: 'c6', text: 'first prompt' });
  const second = await renderRow({ kind: 'user', id: 'c7', text: 'second prompt' });
  try {
    for (const { host } of [first, second]) assert.equal(host.querySelector('[role="status"]'), null);
    for (const { host } of [first, second]) {
      await act(async () => host.querySelector('.message-user-actions button').click());
    }
    const regions = document.querySelectorAll('[role="status"]');
    assert.equal(regions.length, 1, 'one region for every copy');
    assert.equal(regions[0].parentElement, document.body);
    assert.equal(first.host.querySelector('[role="status"]'), null, 'and still none in a row');
  } finally {
    await first.unmount();
    await second.unmount();
  }
});

test('on touch a queued message’s Copy and its 28px ✕ stand together: Copy copies, ✕ cancels', async (t) => {
  const cancelled = [];
  const actions = { sendNow() {}, retry() {}, cancel: (id) => cancelled.push(id) };
  window.mixdogDesktop = {};
  const style = document.createElement('style');
  style.textContent = readFileSync(new URL('./desktop/12-transcript.css', import.meta.url), 'utf8');
  document.head.append(style);
  const matchMedia = window.matchMedia;
  window.matchMedia = (query) => ({ matches: query === '(pointer: coarse)', media: query });
  t.after(() => {
    window.matchMedia = matchMedia;
    style.remove();
  });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const item = { kind: 'user', id: 'q1', text: 'Also check the legend', steer: 'pending' };
  await act(async () =>
    root.render(
      React.createElement(
        SteerContext.Provider,
        { value: { actions, draft: { current: null }, canSendNow: true } },
        React.createElement(TranscriptRow, { item })
      )
    )
  );
  try {
    const copy = host.querySelector('.message-user-actions button');
    const cancel = host.querySelector('.message-steer-cancel');
    assert.equal(copy.closest('.message-user-foot'), cancel.closest('.message-user-foot'), 'one foot line');
    const box = (element) => window.getComputedStyle(element);
    assert.deepEqual([box(cancel).width, box(cancel).height], ['28px', '28px'], 'the ✕ takes the 28px touch tier');
    assert.equal(box(cancel.parentElement).width, '28px', 'no empty tap box between Copy and the ✕');
    writes.length = 0;
    await act(async () => copy.click());
    assert.deepEqual(writes, ['Also check the legend']);
    await act(async () => cancel.click());
    assert.deepEqual(cancelled, ['q1']);
  } finally {
    await act(async () => root.unmount());
  }
});

test('a prompt of only an attachment offers no copy control', async () => {
  const { host, unmount } = await renderRow({ kind: 'user', id: 'c5', text: '[Image #1]' });
  try {
    assert.ok(host.querySelector('.message.user'), 'the row renders');
    assert.equal(host.querySelector('.message-user-actions'), null);
  } finally {
    await unmount();
  }
});
