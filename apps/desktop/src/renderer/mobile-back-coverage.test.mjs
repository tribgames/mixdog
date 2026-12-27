import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { JSDOM } from 'jsdom';

const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', {
  url: 'https://mixdog.test/',
});
dom.window.document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');

for (const [key, value] of Object.entries({
  window: dom.window,
  document: dom.window.document,
  history: dom.window.history,
  HTMLElement: dom.window.HTMLElement,
  HTMLButtonElement: dom.window.HTMLButtonElement,
  HTMLInputElement: dom.window.HTMLInputElement,
  HTMLTextAreaElement: dom.window.HTMLTextAreaElement,
  Node: dom.window.Node,
  Element: dom.window.Element,
  Event: dom.window.Event,
  CustomEvent: dom.window.CustomEvent,
  KeyboardEvent: dom.window.KeyboardEvent,
  PointerEvent: dom.window.MouseEvent,
  MouseEvent: dom.window.MouseEvent,
  MutationObserver: dom.window.MutationObserver,
  ResizeObserver: class {
    observe() {}
    disconnect() {}
  },
  requestAnimationFrame: (cb) => setTimeout(() => cb(Date.now()), 0),
  cancelAnimationFrame: (id) => clearTimeout(id),
  IS_REACT_ACT_ENVIRONMENT: true,
})) {
  Object.defineProperty(globalThis, key, { configurable: true, value });
}

Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
dom.window.requestAnimationFrame = (cb) => setTimeout(() => cb(Date.now()), 0);
dom.window.cancelAnimationFrame = (id) => clearTimeout(id);
dom.window.HTMLElement.prototype.scrollIntoView = () => {};
dom.window.matchMedia = () => ({
  matches: false,
  media: '',
  onchange: null,
  addListener() {},
  removeListener() {},
  addEventListener() {},
  removeEventListener() {},
  dispatchEvent() {
    return false;
  },
});

const { Dialog } = await import('./ui/dialog.tsx');

function afterPopState(trigger) {
  return act(
    () =>
      new Promise((resolve) => {
        const targetHistory = dom.window.history;
        const originalForward = targetHistory.forward;
        let pending = 1;
        let insideTrigger = true;
        targetHistory.forward = function (...args) {
          if (!insideTrigger) pending += 1;
          return originalForward.apply(this, args);
        };
        const cleanup = () => {
          dom.window.removeEventListener('popstate', onPop);
          targetHistory.forward = originalForward;
        };
        function onPop() {
          pending -= 1;
          if (pending <= 0) {
            cleanup();
            setTimeout(resolve, 0);
          }
        }
        dom.window.addEventListener('popstate', onPop);
        try {
          trigger();
        } finally {
          insideTrigger = false;
        }
      })
  );
}

async function withRoot(renderFn) {
  const container = dom.window.document.createElement('div');
  dom.window.document.body.appendChild(container);
  const root = createRoot(container);
  try {
    await renderFn(root, container);
  } finally {
    await act(async () => {
      root.unmount();
    });
    container.remove();
    // Let any serialized cleanup popstate echoes settle before the next test.
    const deadline = Date.now() + 500;
    while (dom.window.history.state?.mixdogBack !== undefined && Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    await new Promise((resolve) => setTimeout(resolve, 15));
  }
}

test('a dialog registers one Back sentinel and closes on Back', async () => {
  await withRoot(async (root) => {
    let closed = 0;
    function Harness() {
      const [open, setOpen] = useState(true);
      if (!open) return null;
      return React.createElement(
        Dialog,
        {
          size: 'question',
          title: 'Test Dialog',
          onClose: () => {
            closed += 1;
            setOpen(false);
          },
        },
        'Body'
      );
    }
    await act(async () => {
      root.render(React.createElement(Harness));
    });
    assert.equal(dom.window.history.state?.mixdogBack, 1);

    await afterPopState(() => dom.window.history.back());
    assert.equal(closed, 1);
    assert.equal(dom.window.history.state?.mixdogBack, undefined);
  });
});
