import assert from 'node:assert/strict';
import test from 'node:test';
import { createBrowserPageSurface } from './page-surface.ts';
import { normalizeBrowserPageControl } from '../../shared/browser-page-control.ts';

test('human copy shortcuts use the selected page native edit command without typing or retargeting', async () => {
  for (const key of ['Control+c', 'Control+C', 'Meta+c', 'Meta+C']) {
    const record = { loadGeneration: 1 };
    let copies = 0;
    let changeDuringWait = false;
    const guest = {
      isDestroyed: () => false,
      copy: () => {
        copies++;
      },
    };
    const surface = createBrowserPageSurface({
      ensureGuest: async () => guest,
      currentGuest: () => guest,
      state: { pageId: () => 'p1', for: () => record, invalidateInteraction() {} },
      cdp: {
        waitForIdle: async () => {
          if (changeDuringWait) record.loadGeneration++;
        },
        guestDebugger: async () => ({}),
        sendCdpInput: async () => assert.fail('copy must not become a synthetic key or text input'),
      },
    });
    await surface.control('owner', { type: 'key', key, documentId: 'p1:1' });
    assert.equal(copies, 1);
    changeDuringWait = true;
    await assert.rejects(surface.control('owner', { type: 'key', key, documentId: 'p1:1' }), /page changed/);
    assert.equal(copies, 1);
  }
});

test('GPU reads transfer exact frame identities, including a newly attached client facing a dialog', async () => {
  const record = { loadGeneration: 1 };
  const guest = {
    id: 7,
    isDestroyed: () => false,
    getURL: () => 'https://a',
    getTitle: () => 'A',
    isLoadingMainFrame: () => false,
    navigationHistory: { canGoBack: () => false, canGoForward: () => false },
  };
  let transfers = 0;
  let releases = 0;
  const surface = createBrowserPageSurface({
    ensureGuest: async () => guest,
    state: { pageId: () => 'p1', for: () => record },
    cdp: {
      guestDebugger: async () => ({
        sendCommand: async () => {
          assert.equal(record.pendingDialog, undefined);
          return { cssVisualViewport: { scale: 1 } };
        },
      }),
      bounded: async (work) => work,
    },
    viewport: () => ({ width: 800, height: 600, zoom: 1, pixels: { width: 800, height: 600 } }),
    capture: async () => {
      throw new Error('GPU display must not encode a screenshot');
    },
    captureTexture: () => ({
      id: 'gpu1',
      width: 800,
      height: 600,
      send: async (session) => {
        assert.equal(session, 'owner');
        transfers++;
      },
      release: () => {
        releases++;
      },
    }),
  });
  const frame = await surface.frame('owner', '', undefined, true);
  assert.equal(frame.textureId, 'gpu1');
  assert.equal(frame.frameId, 'gpu1');
  assert.equal(frame.image, undefined);
  record.pendingDialog = {};
  assert.equal((await surface.frame('owner', '', undefined, true)).textureId, 'gpu1');
  assert.equal(transfers, 2);
  assert.equal(releases, 2);
});

test('a dialog that opens while a frame read waits on the page answers with the dialog, not a timeout', async () => {
  // A popup selected as it opens alerts while the pane first reads it: the
  // metrics request waits on the renderer the alert now holds.
  const record = { loadGeneration: 1, pendingDialog: null };
  const guest = {
    id: 9,
    isDestroyed: () => false,
    getURL: () => 'https://pay.test/easy',
    getTitle: () => 'Easy',
    isLoadingMainFrame: () => false,
    navigationHistory: { canGoBack: () => false, canGoForward: () => false },
  };
  const surface = createBrowserPageSurface({
    ensureGuest: async () => guest,
    currentGuest: () => guest,
    prompts: {
      describe: () => (record.pendingDialog ? { dialog: { id: 'prompt_1', type: 'alert', message: 'Notice' } } : {}),
    },
    state: { pageId: () => 'p3', for: () => record },
    cdp: {
      guestDebugger: async () => ({
        sendCommand: async () => {
          record.pendingDialog = { type: 'alert', message: 'Notice', openedAt: 0 };
          throw new Error('Browser display viewport timed out after 2000ms');
        },
      }),
      bounded: async (work) => work,
    },
    viewport: () => ({ width: 800, height: 600, zoom: 1, pixels: { width: 800, height: 600 } }),
    capture: async () => ({ width: 800, height: 600, data: 'png', mimeType: 'image/png', fullPage: false }),
  });
  const frame = await surface.frame('owner');
  assert.deepEqual(frame.dialog, { id: 'prompt_1', type: 'alert', message: 'Notice' });
  assert.equal(frame.url, 'https://pay.test/easy');

  // Without a dialog, the failure is the read's own.
  record.pendingDialog = null;
  const failing = createBrowserPageSurface({
    ensureGuest: async () => guest,
    currentGuest: () => guest,
    state: { pageId: () => 'p3', for: () => record },
    cdp: {
      guestDebugger: async () => ({
        sendCommand: async () => {
          throw new Error('Browser display viewport timed out after 2000ms');
        },
      }),
      bounded: async (work) => work,
    },
    viewport: () => ({ width: 800, height: 600, zoom: 1, pixels: { width: 800, height: 600 } }),
    capture: async () => ({ width: 800, height: 600, data: 'png', mimeType: 'image/png', fullPage: false }),
  });
  await assert.rejects(failing.frame('owner'), /viewport timed out/);
});

test('debugger initialization cannot retarget a local edit or bypass a newly opened dialog', async () => {
  const inputs = [
    { type: 'text', text: 'never' },
    { type: 'key', key: 'Enter' },
    { type: 'pointer', phase: 'mousePressed', x: 10, y: 10, button: 'left', buttons: 1, modifiers: 0, clickCount: 1 },
    { type: 'wheel', x: 10, y: 10, deltaX: 0, deltaY: 10 },
  ];
  for (const reason of ['document', 'selection', 'dialog', 'cancel']) {
    for (const input of inputs) {
      const record = { loadGeneration: 1 };
      const guest = { isDestroyed: () => false };
      let selected = guest;
      const sent = [];
      const controller = new AbortController();
      const surface = createBrowserPageSurface({
        ensureGuest: async () => guest,
        currentGuest: () => selected,
        state: { pageId: () => 'p1', for: () => record, invalidateInteraction() {} },
        cdp: {
          waitForIdle: async () => {},
          guestDebugger: async () => {
            if (reason === 'document') record.loadGeneration++;
            if (reason === 'selection') selected = {};
            if (reason === 'dialog') record.pendingDialog = {};
            if (reason === 'cancel') controller.abort(new Error('cancelled'));
            return {};
          },
          sendCdpInput: async (...args) => {
            sent.push(args);
          },
        },
      });
      const expected = { cancel: /cancelled/, dialog: /dialog is blocking/ }[reason] ?? /page changed/;
      await assert.rejects(surface.control('owner', { ...input, documentId: 'p1:1' }, controller.signal), expected);
      assert.deepEqual(sent, []);
    }
  }
});

test('geometry updates bypass blocked execution but still respect document and session ownership', async () => {
  const sizes = [];
  let zoom = 1;
  let invalidated = 0;
  const guest = {
    isDestroyed: () => false,
    getZoomFactor: () => zoom,
    setZoomFactor: (factor) => {
      zoom = factor;
    },
  };
  const record = { loadGeneration: 1, pendingDialog: {} };
  let selected = guest;
  const surface = createBrowserPageSurface({
    ensureGuest: async () => guest,
    currentGuest: () => selected,
    state: {
      pageId: () => 'p1',
      for: () => record,
      invalidateInteraction: () => {
        invalidated += 1;
      },
    },
    cdp: {
      waitForIdle: async () => {
        throw new Error('must not wait');
      },
    },
    resize: (_guest, width, height) => sizes.push([width, height]),
  });
  const input = { type: 'resize', width: 1000, height: 700, documentId: 'p1:1' };
  await surface.control('owner', input);
  // The pane reapplies its zoom on every attach and navigation: the factor the
  // guest already has changes nothing and never discards the agent's refs.
  await surface.control('owner', { type: 'zoom', factor: 0.8, documentId: 'p1:1' });
  await surface.control('owner', { type: 'zoom', factor: 0.8, documentId: 'p1:1' });
  assert.equal(zoom, 0.8);
  assert.equal(invalidated, 1);
  await assert.rejects(surface.control('owner', { ...input, documentId: 'p1:0' }), /page changed/);
  selected = {};
  await assert.rejects(surface.control('owner', input), /page changed/);
  assert.deepEqual(sizes, [[1000, 700]]);
});

test('native recovery bypasses cleanup and dialogs but still checks document ownership and cancellation', async () => {
  const sent = [];
  const guest = {
    isDestroyed: () => false,
    stop: () => sent.push('stop'),
    reload: () => sent.push('reload'),
  };
  const record = { loadGeneration: 1, pendingDialog: {} };
  let selected = guest;
  const surface = createBrowserPageSurface({
    ensureGuest: async () => guest,
    currentGuest: () => selected,
    state: { pageId: () => 'p1', for: () => record, invalidateInteraction() {} },
    cdp: {
      waitForIdle: async () => {
        throw new Error('cleanup still blocked');
      },
    },
  });
  for (const type of ['stop', 'reload']) {
    await surface.control('owner', { type, documentId: 'p1:1' });
    await assert.rejects(surface.control('owner', { type, documentId: 'p1:0' }), /page changed/);
    selected = {};
    await assert.rejects(surface.control('owner', { type, documentId: 'p1:1' }), /page changed/);
    selected = guest;
    await assert.rejects(
      surface.control('owner', { type, documentId: 'p1:1' }, AbortSignal.abort(new Error('cancelled'))),
      /cancelled/
    );
  }
  await assert.rejects(
    surface.control('owner', { type: 'text', text: 'never', documentId: 'p1:1' }),
    /cleanup still blocked/
  );
  assert.deepEqual(sent, ['stop', 'reload']);
});

test('local input admission rejects unbounded data and preserves a validated document token', () => {
  assert.deepEqual(normalizeBrowserPageControl({ type: 'text', text: '한글', documentId: 'p1:2' }), {
    type: 'text',
    text: '한글',
    documentId: 'p1:2',
  });
  for (const type of ['select-tab', 'close-tab']) {
    assert.deepEqual(normalizeBrowserPageControl({ type, tabId: 'p2', documentId: 'p1:2' }), {
      type,
      tabId: 'p2',
      documentId: 'p1:2',
    });
    assert.throws(() => normalizeBrowserPageControl({ type, tabId: '../other', documentId: 'p1:2' }));
  }
  assert.deepEqual(normalizeBrowserPageControl({ type: 'new-tab', documentId: 'p1:2' }), {
    type: 'new-tab',
    documentId: 'p1:2',
  });
  for (const input of [
    { type: 'text', text: 'x', documentId: 'other' },
    { type: 'text', text: 'x'.repeat(32_001), documentId: 'p1:2' },
    { type: 'resize', width: Infinity, height: 600, documentId: 'p1:2' },
    { type: 'zoom', factor: 100, documentId: 'p1:2' },
    { type: 'pointer', phase: 'unknown', documentId: 'p1:2' },
  ])
    assert.throws(() => normalizeBrowserPageControl(input));
});

test('navigation, tab selection, or cancellation during a cleanup wait prevents every local input effect', async () => {
  for (const reason of ['navigation', 'selection', 'cancel']) {
    const controller = new AbortController();
    const record = { loadGeneration: 1 };
    const sent = [];
    const guest = { isDestroyed: () => false, getZoomFactor: () => 1 };
    let selected = guest;
    const surface = createBrowserPageSurface({
      ensureGuest: async () => guest,
      currentGuest: () => selected,
      state: { pageId: () => 'p1', for: () => record, invalidateInteraction: () => sent.push('invalidate') },
      cdp: {
        async waitForIdle() {
          if (reason === 'navigation') record.loadGeneration += 1;
          else if (reason === 'selection') selected = {};
          else controller.abort(new Error('cancelled'));
        },
        guestDebugger: async () => ({}),
        sendCdpInput: async () => sent.push('input'),
      },
    });
    await assert.rejects(
      surface.control('owner', { type: 'text', text: 'never', documentId: 'p1:1' }, controller.signal),
      reason !== 'cancel' ? /page changed/ : /cancelled/
    );
    assert.deepEqual(sent, []);
  }
});
