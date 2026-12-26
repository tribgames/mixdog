import assert from 'node:assert/strict';
import test from 'node:test';

// The core raises a desktop notice as an entry of the `notice` section (key = notice key) and removes it when its
// condition is over. The toast region shows one toast per standing key, and again only after the key left and came back.
test('a notice section entry shows as one toast until it is withdrawn and raised again', async () => {
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  const React = (await import('react')).default;
  const { act } = await import('react');
  const { createRoot } = await import('react-dom/client');
  const { installSectionStore } = await import('./section-store.ts');
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent', 'MutationObserver'],
  });
  dom.window.mixdogDesktop = {};
  const entry = (revision, value) => ({ section: 'notice', key: 'secret-storage', revision, value });
  const storage = { key: 'secret-storage', code: 'secret-storage-failed', params: {} };
  let push = null;
  const store = installSectionStore({
    snapshot: async () => ({ status: 'ready', entries: [entry(1, storage)] }),
    subscribe: (listener) => {
      push = listener;
      return () => {
        push = null;
      };
    },
  });
  const raised = [];
  dom.window.addEventListener('mixdog:desktop-toast', (event) => raised.push(event.detail));
  const change = (next) =>
    act(async () => push({ kind: 'sections', changes: [{ section: 'notice', key: 'secret-storage', entry: next }] }));
  const { DesktopToastRegion } = await import('./desktop-toasts.tsx');
  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () => {
      root.render(React.createElement(DesktopToastRegion, { toasts: [], bridgeError: '', onDismissBridgeError() {} }));
      await store.ready();
    });
    assert.equal(raised.length, 1, 'the standing notice of the snapshot shows once');
    assert.match(raised[0].text, /secure storage is not working/);
    assert.equal(raised[0].groupKey, 'secret-storage');

    await change(entry(2, storage));
    assert.equal(raised.length, 1, 'the same key standing again shows nothing new');

    await change(null);
    await change(entry(3, storage));
    assert.equal(raised.length, 2, 'withdrawn and raised again, it shows again');

    await change(entry(4, { key: 'secret-storage', code: 'not-a-known-code', params: {} }));
    assert.equal(raised.length, 2, 'a notice with an unknown code is not shown');
  } finally {
    await act(async () => root.unmount());
    store.dispose();
    restore();
  }
});

test('a low disk stands until its room is back or the user puts it away, and only the user putting it away is written', async (t) => {
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  const React = (await import('react')).default;
  const { act } = await import('react');
  const { createRoot } = await import('react-dom/client');
  const { installSectionStore } = await import('./section-store.ts');
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent', 'MutationObserver'],
  });
  const timers = [];
  dom.window.setTimeout = (run, wait) => timers.push(wait);
  const dismissed = [];
  dom.window.mixdogDesktop = { dismissDiskNotice: async (volume) => void dismissed.push(volume) };
  const low = (revision, volume = 'c') => {
    const key = `disk-low:${volume}`;
    const params = { drive: `${volume.toUpperCase()}:`, freeBytes: String(12 * 1024 ** 3) };
    return { section: 'notice', key, revision, value: { key, code: 'disk-low', params } };
  };
  let push = null;
  const store = installSectionStore({
    snapshot: async () => ({ status: 'ready', entries: [low(1)] }),
    subscribe: (listener) => {
      push = listener;
      return () => {};
    },
  });
  const change = (entry, key = entry.key) =>
    act(async () => push({ kind: 'sections', changes: [{ section: 'notice', key, entry }] }));
  const shown = () => [...document.querySelectorAll('.mx-toast')].map((toast) => toast.textContent);
  const { DesktopToastRegion } = await import('./desktop-toasts.tsx');
  const root = createRoot(document.getElementById('root'));
  t.after(async () => {
    await act(async () => root.unmount());
    store.dispose();
    restore();
  });
  await act(async () => {
    root.render(React.createElement(DesktopToastRegion, { toasts: [], bridgeError: '', onDismissBridgeError() {} }));
    await store.ready();
  });
  assert.match(shown()[0], /Low disk space on C: \(12 GB free\)\.$/);
  assert.ok(!timers.includes(5000), 'it does not leave by itself');

  await change(null, 'disk-low:c');
  assert.deepEqual([shown(), dismissed], [[], []], 'its room is back');

  await change(low(2));
  await change(low(3, 'd'));
  const of = (drive) => [...document.querySelectorAll('.mx-toast')].find((toast) => toast.textContent.includes(drive));
  await act(async () => of('D:').querySelector('.mx-toast-close').click());
  assert.deepEqual(dismissed, ['d'], 'the user put away the one of that drive');
  assert.equal(shown().length, 1);
  assert.match(shown()[0], /C:/);

  const code = 'worktrees-removed-for-space';
  await change({ section: 'notice', key: code, revision: 4, value: { key: code, code, params: { count: '3' } } });
  assert.ok(shown().some((text) => text.endsWith('Removed 3 worktrees to free space')));
});
