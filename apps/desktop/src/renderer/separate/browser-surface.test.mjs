import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window, root } = installTestDom(null, {
  rootId: 'root',
  expose: ['navigator', 'Element', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'Node'],
});
window.Element.prototype.scrollIntoView = () => {};

test('a step of the agent that waits is answered in the window of its browser', async () => {
  let tell;
  const decided = [];
  window.mixdogDesktop = {
    onBrowserApproval: (listener) => {
      tell = listener;
      return () => {};
    },
    browserApprovalDecide: async (...args) => decided.push(args),
  };
  const { WaitingApproval } = await import('./browser-surface.tsx');
  await act(async () => root.render(React.createElement(WaitingApproval, { sessionId: 's1' })));
  const prompt = (id, sessionId) => ({
    id,
    action: 'click',
    url: 'https://shop.example/',
    sessionId,
    agentId: 'bot',
    requester: 'Bot',
    target: 'button "Send"',
    paths: [],
    remember: null,
  });
  await act(async () => tell(prompt('other', 's2')));
  assert.equal(window.document.querySelector('.approval-prompt'), null);
  await act(async () => tell(prompt('own', 's1')));
  const allow = [...window.document.querySelectorAll('.approval-prompt button')].find((button) =>
    button.textContent.startsWith('Allow just once')
  );
  await act(async () => allow.dispatchEvent(new window.MouseEvent('click', { bubbles: true, detail: 1 })));
  assert.deepEqual(decided, [['own', 'once', undefined]]);
  assert.equal(window.document.querySelector('.approval-prompt'), null);
});

test('the tabs closed with their window are closed as by their own X, those opened there too', async (t) => {
  const { browserSurface } = await import('./browser-surface.tsx');
  const part = { kind: 'browser', sessionId: 's1', tabIds: ['p1'] };
  const asked = [];
  window.mixdogDesktop = {
    separate: { self: { key: 'browser:s1:p1', part } },
    browserPageMetadata: async () => ({ documentId: `p2:${asked.length}`, tabs: [{ id: 'p1' }, { id: 'p4' }] }),
    browserPageControl: async (...call) => asked.push(call),
  };
  t.after(() => {
    window.mixdogDesktop = {};
  });
  const left = await browserSurface.collect(part);
  delete window.mixdogDesktop.separate;
  assert.deepEqual(await browserSurface.collect(part), {}, 'only its window says what it has');
  await browserSurface.end(part, left);
  await browserSurface.end(part, {});
  assert.deepEqual(
    asked,
    ['p1', 'p4', 'p1'].map((tabId, at) => ['s1', { type: 'close-tab', tabId, documentId: `p2:${at}` }])
  );
});
