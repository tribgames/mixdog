import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

// react-dom decides at import time whether a DOM exists, so the globals come first.
const dom = new JSDOM('<!doctype html><div id="root"></div>', { url: 'https://mixdog.test/', pretendToBeVisual: true });
dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
let answer = async () => true;
dom.window.mixdogDesktop = { resolveToolApprovalForSession: (...args) => answer(...args) };
for (const key of ['window', 'document', 'HTMLElement', 'Element', 'Node', 'navigator']) {
  Object.defineProperty(globalThis, key, {
    configurable: true,
    value: dom.window[key],
  });
}
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { useConversationApprovals } = await import('./use-conversation-approvals.tsx');

const shell = { id: 'ap-1', kind: 'approval', name: 'shell', args: { command: 'ls' } };

async function mountCard(sessionId) {
  const routeSessionIdRef = { current: sessionId };
  const host = document.getElementById('root');
  function Harness({ snapshot }) {
    return useConversationApprovals(snapshot, routeSessionIdRef).approvalDock;
  }
  const root = createRoot(host);
  const show = (snapshot) => act(async () => root.render(React.createElement(Harness, { snapshot })));
  await show({ sessionId, items: [], toolApproval: shell });
  const buttons = () => [...host.querySelectorAll('.approval-prompt .approval-buttons .approval-button')];
  return { show, buttons, host, done: () => act(async () => root.unmount()) };
}
const click = (node) =>
  act(async () => node.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, detail: 1 })));

test("after a refusal the core did not confirm, the card shows the client's current truth: gone when no longer held", async () => {
  answer = async () => false;
  const ui = await mountCard('s1');
  try {
    const asked = [];
    dom.window.mixdogDesktop.resyncSessionState = async (id, options) => {
      asked.push([id, options]);
      return true;
    };
    assert.ok(ui.buttons().length > 0);
    await click(ui.buttons()[0]);
    assert.deepEqual(asked, [['s1', { fresh: true }]]);
    // The fresh projection arrives without the request.
    await ui.show({ sessionId: 's1', items: [], toolApproval: null });
    assert.equal(ui.buttons().length, 0, 'the request is no longer held: the card disappears');
    assert.equal(ui.host.textContent.includes('another device'), false);
  } finally {
    delete dom.window.mixdogDesktop.resyncSessionState;
    await ui.done();
  }
});

test('after a refusal the core did not confirm, a request still held leaves the card clickable and the next answer succeeds', async () => {
  const answers = [];
  let accept = false;
  answer = async (...args) => {
    answers.push(args);
    return accept;
  };
  const ui = await mountCard('s1');
  try {
    dom.window.mixdogDesktop.resyncSessionState = async () => true;
    // 항상 허용 the request does not offer stays disabled throughout.
    const offered = ui.buttons().filter((button) => !button.disabled);
    await click(ui.buttons()[0]);
    assert.equal(answers.length, 1);
    assert.ok(ui.buttons().length > 0, 'the card stays');
    assert.ok(
      offered.every((button) => !button.disabled && button.getAttribute('aria-disabled') !== 'true'),
      'and is answerable again'
    );
    accept = true;
    await click(ui.buttons()[0]);
    assert.equal(answers.length, 2, 'the retry reached the resolver');
  } finally {
    delete dom.window.mixdogDesktop.resyncSessionState;
    await ui.done();
  }
});

test('the card is answerable again even when the refresh never completes', async () => {
  const answers = [];
  answer = async (...args) => {
    answers.push(args);
    return answers.length > 1;
  };
  const ui = await mountCard('s1');
  try {
    dom.window.mixdogDesktop.resyncSessionState = () => new Promise(() => {});
    const offered = ui.buttons().filter((button) => !button.disabled);
    await click(ui.buttons()[0]);
    assert.ok(offered.every((button) => !button.disabled && button.getAttribute('aria-disabled') !== 'true'));
    await click(ui.buttons()[0]);
    assert.equal(answers.length, 2);
  } finally {
    delete dom.window.mixdogDesktop.resyncSessionState;
    await ui.done();
  }
});
