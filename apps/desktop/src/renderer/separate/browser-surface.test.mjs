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
  assert.deepEqual(decided, [['own', 'once', undefined, undefined]]);
  assert.equal(window.document.querySelector('.approval-prompt'), null);
});
