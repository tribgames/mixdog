import assert from 'node:assert/strict';
import test from 'node:test';

test('a notice from main shows as one toast that says what to do', async () => {
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  const React = (await import('react')).default;
  const { act } = await import('react');
  const { createRoot } = await import('react-dom/client');
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent', 'MutationObserver'],
  });
  let notify = null;
  dom.window.mixdogDesktop = {
    subscribeDesktopNotices: (listener) => {
      notify = listener;
      return () => {
        notify = null;
      };
    },
  };
  const { DesktopToastRegion } = await import('./desktop-toasts.tsx');
  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () =>
      root.render(React.createElement(DesktopToastRegion, { toasts: [], bridgeError: '', onDismissBridgeError() {} }))
    );
    assert.equal(typeof notify, 'function', 'the region subscribes to notices');
    await act(async () =>
      notify({ key: 'connector-sign-in:Gmail', code: 'connector-sign-in-expired', params: { name: 'Gmail' } })
    );
    const toasts = document.querySelectorAll('.mx-toast');
    assert.equal(toasts.length, 1);
    assert.match(toasts[0].textContent, /Gmail needs you to sign in again\. Reconnect it in Connectors\./);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
  assert.equal(notify, null, 'unmounting unsubscribes');
});

test('a notice toast with an action offers it, and pressing it runs the action and closes the toast', async () => {
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  const React = (await import('react')).default;
  const { act } = await import('react');
  const { createRoot } = await import('react-dom/client');
  const { restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent', 'MutationObserver'],
  });
  const { DesktopToastRegion, showDesktopToast } = await import('./desktop-toasts.tsx');
  const root = createRoot(document.getElementById('root'));
  let undone = 0;
  try {
    await act(async () =>
      root.render(React.createElement(DesktopToastRegion, { toasts: [], bridgeError: '', onDismissBridgeError() {} }))
    );
    await act(async () => {
      showDesktopToast('Deleted an image', 'info', { action: { label: 'Undo', run: () => (undone += 1) } });
    });
    const undo = [...document.querySelectorAll('.mx-toast button')].find((button) => button.textContent === 'Undo');
    assert.ok(undo, 'the notice offers its Undo');
    await act(async () => undo.click());
    assert.equal(undone, 1, 'Undo runs once');
    assert.equal(document.querySelectorAll('.mx-toast').length, 0, 'the toast closes');
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('the toast lane sits beside the main panel, 16px under its top', async () => {
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  const React = (await import('react')).default;
  const { act } = await import('react');
  const { createRoot } = await import('react-dom/client');
  const { restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main class="main-panel"></main><div id="root"></div></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent', 'MutationObserver'],
  });
  window.innerWidth = 1100;
  document.querySelector('.main-panel').getBoundingClientRect = () => ({
    left: 100,
    right: 1000,
    top: 40,
    bottom: 640,
    width: 900,
    height: 600,
  });
  const { DesktopToastRegion } = await import('./desktop-toasts.tsx');
  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () =>
      root.render(
        React.createElement(DesktopToastRegion, {
          toasts: [{ id: 'info', text: 'Saved', tone: 'info' }],
          bridgeError: '',
          onDismissBridgeError() {},
        })
      )
    );
    const { style } = document.querySelector('.mx-toast-region');
    assert.deepEqual([style.right, style.top, style.width, style.maxHeight], ['116px', '56px', '320px', '568px']);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});
