// A reload brings back what was typed in a composer, so that text alone never holds an update back; what the reload could
// not bring back does.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { window, document, restore } = installTestDom(null, {
  html: '<!doctype html><body><main></main></body>',
  jsdom: { pretendToBeVisual: true },
  expose: [
    'navigator',
    'Node',
    'Element',
    'HTMLElement',
    'HTMLInputElement',
    'HTMLTextAreaElement',
    'MutationObserver',
    'localStorage',
    'sessionStorage',
  ],
});
test.after(() => restore());
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.HTMLElement.prototype.scrollIntoView = () => {};
window.mixdogDesktop = {
  invokeCapability: async () => ({ value: {} }),
  readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: { skills: [] } })),
  searchProjectFiles: async () => [],
  rendererDiagnostic() {},
};

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { Composer } = await import('./Composer.tsx');
const { hasUnsentInput, installUnsentInputWatch, reloadLosesInput } = await import('./unsent-input.ts');
installUnsentInputWatch();

const input = () => document.querySelector('textarea');
const stored = (scope) => new Map(JSON.parse(window.localStorage.getItem('mixdog.composer-drafts') ?? '[]')).get(scope);
const reload = () => window.dispatchEvent(new window.Event('pagehide'));

async function mountComposer(t, id, extra = {}) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const props = {
    turnBusy: false,
    commandBusy: false,
    transitioning: false,
    focusRequest: 0,
    projectScope: 'C:/project',
    hasConversation: true,
    provider: 'openai-oauth',
    model: 'test-model',
    effort: 'medium',
    fast: false,
    fastCapable: false,
    paneActive: true,
    submit: async () => true,
    abort: async () => {},
    invokeResult: (action) => action(),
    applySnapshot() {},
    onOpenSettings() {},
    dropTargetRef: { current: null },
    historyScope: id,
    identityScope: id,
    recoveryScope: id,
    sessionId: id,
    ...extra,
  };
  await act(async () => root.render(React.createElement(Composer, props)));
  t.after(async () => {
    await type('');
    await act(async () => root.unmount());
    host.remove();
  });
}

const type = (text) =>
  act(async () => {
    input().focus();
    Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(input(), text);
    input().dispatchEvent(new window.Event('input', { bubbles: true }));
  });

const arrow = (key) =>
  act(async () => {
    input().dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
  });

/** A paste long enough to become a card. */
const attachText = () =>
  act(async () => {
    const event = new window.Event('paste', { bubbles: true, cancelable: true });
    const text = 'x'.repeat(1001);
    const items = [{ kind: 'string', type: 'text/plain', getAsFile: () => null }];
    const clipboardData = {
      items,
      files: [],
      types: ['text/plain'],
      getData: (type) => (type === 'text/plain' ? text : ''),
    };
    Object.defineProperty(event, 'clipboardData', { value: clipboardData });
    input().dispatchEvent(event);
  });

test('typed text is no loss: it is stored as the page goes, and only a reload nobody asked for waits for it', async (t) => {
  await mountComposer(t, 'typed');
  await type('half a sentence');
  assert.equal(document.activeElement, input());
  assert.equal(reloadLosesInput(), false);
  assert.equal(hasUnsentInput(), true);
  reload();
  assert.equal(stored('typed'), 'half a sentence');
});

test('text the storage refuses would be lost', async (t) => {
  await mountComposer(t, 'refused');
  await type('nowhere to go');
  const { setItem } = window.Storage.prototype;
  t.after(() => Object.assign(window.Storage.prototype, { setItem }));
  window.Storage.prototype.setItem = () => {
    throw new Error('QuotaExceededError');
  };
  assert.equal(reloadLosesInput(), true);
  await type('');
  assert.equal(reloadLosesInput(), false, 'an empty composer has nothing to lose');
  await type('nowhere to go');
  window.Storage.prototype.setItem = setItem;
  assert.equal(reloadLosesInput(), false);
});

test('an attachment waiting behind a recalled prompt would be lost, the recalled prompt itself not', async (t) => {
  await mountComposer(t, 'recalled', { promptHistoryList: ['an earlier prompt'] });
  await arrow('ArrowUp');
  assert.equal(input().value, 'an earlier prompt');
  assert.equal(reloadLosesInput(), false);
  await type('');

  await attachText();
  assert.equal(reloadLosesInput(), true);
  await arrow('ArrowUp');
  assert.equal(document.querySelector('.attachment-card-remove'), null);
  assert.equal(reloadLosesInput(), true);
  await arrow('ArrowDown');
  await act(async () => document.querySelector('.attachment-card-remove').click());
  assert.equal(reloadLosesInput(), false);
});

test('a draft whose worktree was chosen would start somewhere else after a reload', async () => {
  const { chooseWorktreeIntent, releaseWorktreeDraft } = await import('./worktree-branch-model.ts');
  const { dropComposerDraft, stashComposerDraft } = await import('./composer-draft.ts');
  chooseWorktreeIntent('d1', true);
  assert.equal(reloadLosesInput(), false, 'a draft with nothing in it');
  stashComposerDraft('draft:d1', 'work on the side');
  assert.equal(reloadLosesInput(), true);
  releaseWorktreeDraft('d1');
  assert.equal(reloadLosesInput(), false);
  dropComposerDraft('draft:d1');
});
