import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

const xtermState = {
  terminals: [],
  fits: [],
  webgls: [],
  searches: [],
  disposeOrder: [],
  proposedGrid: { cols: 80, rows: 24 },
};
globalThis.__mixdogXtermTestState = xtermState;

const dataModule = (source) => `data:text/javascript;base64,${Buffer.from(source, 'utf8').toString('base64')}`;

const xtermStubUrl = dataModule(`
  export class Terminal {
    constructor(options) {
      this.options = options ?? {};
      this.cols = 80;
      this.rows = 24;
      this.element = null;
      this.textarea = null;
      this.disposed = false;
      this.focusCalls = 0;
      this.writes = [];
      this.addons = [];
      this.modes = { applicationCursorKeysMode: false };
      this.buffer = { active: { type: 'normal', baseY: 0, viewportY: 0, cursorX: 0, cursorY: 0, getLine: () => null } };
      globalThis.__mixdogXtermTestState.terminals.push(this);
    }
    loadAddon(addon) { this.addons.push(addon); }
    attachCustomKeyEventHandler() {}
    open(container) {
      const el = container.ownerDocument.createElement('div');
      el.className = 'xterm';
      const screen = container.ownerDocument.createElement('div');
      screen.className = 'xterm-screen';
      el.appendChild(screen);
      this.element = el;
      container.appendChild(el);
    }
    write(data, cb) {
      if (this.disposed) throw new Error('write after dispose');
      this.writes.push(String(data));
      cb?.();
    }
    resize(cols, rows) { this.cols = cols; this.rows = rows; }
    scrollToBottom() { this.buffer.active.viewportY = this.buffer.active.baseY; }
    scrollToLine(line) { this.buffer.active.viewportY = line; }
    refresh() {}
    reset() { this.writes.length = 0; }
    clear() { this.cleared = (this.cleared ?? 0) + 1; }
    registerLinkProvider(provider) {
      (this.linkProviders ??= []).push(provider);
      return { dispose: () => this.linkProviders.splice(this.linkProviders.indexOf(provider), 1) };
    }
    focus() { this.focusCalls += 1; }
    paste(text) { this.writes.push(String(text)); }
    onData() { return { dispose() {} }; }
    onRender() { return { dispose() {} }; }
    onResize() { return { dispose() {} }; }
    get parser() { return { registerCsiHandler() {}, registerEscHandler() {} }; }
    onScroll(listener) {
      this.scrollListener = listener;
      return { dispose: () => { this.scrollListener = null; } };
    }
    dispose() {
      globalThis.__mixdogXtermTestState.disposeOrder.push('term.dispose');
      this.disposed = true;
      this.element?.remove();
    }
  }
`);

const fitStubUrl = dataModule(`
  export class FitAddon {
    constructor() {
      this.disposed = false;
      globalThis.__mixdogXtermTestState.fits.push(this);
    }
    proposeDimensions() {
      const grid = globalThis.__mixdogXtermTestState.proposedGrid;
      return grid ? { ...grid } : undefined;
    }
    fit() {}
    dispose() { this.disposed = true; }
  }
`);

const webglStubUrl = dataModule(`
  export class WebglAddon {
    constructor() {
      this.disposed = false;
      globalThis.__mixdogXtermTestState.webgls.push(this);
    }
    onContextLoss() {
      return {
        dispose() {
          globalThis.__mixdogXtermTestState.disposeOrder.push('contextLoss.dispose');
        },
      };
    }
    clearTextureAtlas() {}
    dispose() {
      globalThis.__mixdogXtermTestState.disposeOrder.push('webgl.dispose');
      this.disposed = true;
    }
  }
`);

const searchStubUrl = dataModule(`
  export class SearchAddon {
    constructor() {
      this.calls = [];
      this.listeners = new Set();
      globalThis.__mixdogXtermTestState.searches.push(this);
    }
    findNext(query, options) { this.calls.push(['next', query, options]); return true; }
    findPrevious(query, options) { this.calls.push(['previous', query, options]); return true; }
    clearDecorations() { this.calls.push(['clear']); }
    get onDidChangeResults() {
      return (listener) => {
        this.listeners.add(listener);
        return { dispose: () => this.listeners.delete(listener) };
      };
    }
    emitResults(resultIndex, resultCount) {
      for (const listener of [...this.listeners]) listener({ resultIndex, resultCount });
    }
    dispose() {}
  }
`);

const emptyCssUrl = dataModule('');

const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === '@xterm/xterm') return { url: xtermStubUrl, shortCircuit: true };
    if (specifier === '@xterm/addon-fit') return { url: fitStubUrl, shortCircuit: true };
    if (specifier === '@xterm/addon-webgl') return { url: webglStubUrl, shortCircuit: true };
    if (specifier === '@xterm/addon-search') return { url: searchStubUrl, shortCircuit: true };
    if (specifier.endsWith('.css')) return { url: emptyCssUrl, shortCircuit: true };
    return nextResolve(specifier, context);
  },
});
test.after(() => hooks.deregister());

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'ResizeObserver', 'getComputedStyle', 'requestAnimationFrame', 'cancelAnimationFrame'],
});
globalThis.ResizeObserver ??= class {
  observe() {}
  disconnect() {}
};
// React watches a field's value through IE's attachEvent when the DOM it loaded with had no input event.
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
globalThis.requestAnimationFrame = (cb) => setTimeout(() => cb(0), 0);
globalThis.cancelAnimationFrame = (id) => clearTimeout(id);
dom.window.requestAnimationFrame = globalThis.requestAnimationFrame;
dom.window.cancelAnimationFrame = globalThis.cancelAnimationFrame;

function installFakeDesktop() {
  const replays = new Map();
  const attachedTabs = new Set();
  const dataListeners = new Set();
  const sizeOwnerListeners = new Set();
  const ensured = [];
  const detached = [];
  const disposed = [];
  const acked = [];

  window.mixdogDesktop = {
    termEnsure: async (id) => {
      const tabId = id || 'generated-1';
      ensured.push(tabId);
      if (!replays.has(tabId)) replays.set(tabId, '');
      attachedTabs.add(tabId);
      return { id: tabId, replay: replays.get(tabId) };
    },
    termAttach: async (id) => {
      if (!replays.has(id)) return null;
      attachedTabs.add(id);
      return { id, replay: replays.get(id) };
    },
    termDetach: (id) => {
      detached.push(id);
      attachedTabs.delete(id);
    },
    termDispose: async (id) => {
      disposed.push(id);
      attachedTabs.delete(id);
      replays.delete(id);
    },
    termAcknowledge: (id, charCount) => {
      acked.push({ id, charCount });
    },
    termResize: () => {},
    termWrite: () => {},
    termFocus: () => {},
    termProfiles: async () => [],
    subscribeTermData: (listener) => {
      dataListeners.add(listener);
      return () => dataListeners.delete(listener);
    },
    subscribeTermSizeOwner: (listener) => {
      sizeOwnerListeners.add(listener);
      return () => sizeOwnerListeners.delete(listener);
    },
    subscribeTermActivity: () => () => {},
  };

  return {
    ensured,
    detached,
    disposed,
    acked,
    attachedTabs,
    dataListeners,
    sizeOwnerListeners,
    replays,
    emitOutput(id, data) {
      replays.set(id, (replays.get(id) || '') + data);
      if (!attachedTabs.has(id)) return;
      for (const listener of [...dataListeners]) listener({ id, data });
    },
  };
}

const flush = () => act(async () => new Promise((resolve) => setTimeout(resolve, 15)));

const { default: TerminalPane, disposeTerminalPane, prewarmTerminal } = await import('./TerminalPane.tsx');
const { createTerminalApi } = await import('./core-direct/api-terminal.ts');
const { terminalPaneModule } = await import('./lazy-widgets.ts');
await terminalPaneModule.load();
const { SessionTerminalTabs } = await import('./SessionTerminalTabs.tsx');
const { openSessionTerminalTab, selectSessionTerminalTab, getSessionTerminalTabs } = await import(
  './session-terminal-tabs.ts'
);

test('hiding a TerminalPane disposes xterm, FitAddon and WebGL while keeping the PTY alive and restoring output from replay on reopen', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;
  xtermState.webgls.length = 0;
  const desktop = installFakeDesktop();
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    await act(async () => {
      root.render(React.createElement(TerminalPane, { terminalId: 'term-1', cwd: 'C:/proj', active: true }));
    });
    await flush();

    assert.equal(xtermState.terminals.length, 1);
    assert.equal(xtermState.fits.length, 1);
    const firstTerm = xtermState.terminals[0];
    const firstFit = xtermState.fits[0];
    assert.equal(firstTerm.disposed, false);
    assert.equal(firstFit.disposed, false);

    desktop.emitOutput('term-1', 'hello\r\n');
    await flush();
    assert.equal(firstTerm.writes.join(''), 'hello\r\n');

    // Unmount (terminal hidden): xterm, FitAddon and WebGL are disposed, feed is detached, PTY is NOT disposed.
    await act(async () => {
      root.render(null);
    });
    assert.equal(firstTerm.disposed, true, 'xterm Terminal must be disposed when hidden');
    assert.equal(firstFit.disposed, true, 'FitAddon must be disposed when hidden');
    assert.equal(desktop.sizeOwnerListeners.size, 0, 'size-owner listener releases when no terminals are mounted');
    assert.equal(desktop.dataListeners.size, 0, 'no output listener remains subscribed while hidden');
    assert.deepEqual(desktop.detached, ['term-1'], 'hiding detaches this window from the terminal feed');
    assert.deepEqual(desktop.disposed, [], 'hiding a terminal must not dispose its core PTY');

    // Output produced while hidden accumulates in the core PTY without delivering to the detached window.
    desktop.emitOutput('term-1', 'while-hidden\r\n');
    assert.equal(firstTerm.writes.join(''), 'hello\r\n');

    // Show again: fresh xterm mounts and restores full output from the core's PTY replay.
    await act(async () => {
      root.render(React.createElement(TerminalPane, { terminalId: 'term-1', cwd: 'C:/proj', active: true }));
    });
    await flush();

    assert.equal(xtermState.terminals.length, 2);
    const secondTerm = xtermState.terminals[1];
    assert.equal(secondTerm.disposed, false);
    assert.equal(secondTerm.writes.join(''), 'hello\r\nwhile-hidden\r\n');

    // Live output resumes on the restored xterm.
    desktop.emitOutput('term-1', 'after-return\r\n');
    await flush();
    assert.equal(secondTerm.writes.join(''), 'hello\r\nwhile-hidden\r\nafter-return\r\n');

    // Explicit close disposes both xterm and the backend PTY.
    await act(async () => {
      await disposeTerminalPane('term-1');
    });
    assert.equal(secondTerm.disposed, true);
    assert.deepEqual(desktop.disposed, ['term-1']);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('view state survives malformed storage, and output while pinned at the bottom writes nothing', async (t) => {
  const storageKey = 'mixdog.desktop-terminal-view.v1';
  const stored = () => JSON.parse(window.localStorage.getItem(storageKey));
  // Longer than a scroll's write is held back: one the scroll before it scheduled fires first, however late both are.
  const pause = () => act(async () => new Promise((resolve) => setTimeout(resolve, 150)));
  window.localStorage.setItem(storageKey, 'null');
  const { setItem: write } = window.Storage.prototype;
  const watchWrites = () => {
    const { promise: written, resolve } = Promise.withResolvers();
    const { mock } = t.mock.method(window.Storage.prototype, 'setItem', function setItem(key, value) {
      write.call(this, key, value);
      if (key === storageKey) resolve();
    });
    return { mock, written };
  };
  const first = watchWrites();
  const desktop = installFakeDesktop();
  t.mock.method(window.HTMLElement.prototype, 'getBoundingClientRect', () => ({
    width: 800,
    height: 400,
    top: 0,
    left: 0,
    right: 800,
    bottom: 400,
  }));
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => {
      root.render(React.createElement(TerminalPane, { terminalId: 'term-pinned', cwd: 'C:/proj', active: true }));
    });
    await act(() => first.written);
    first.mock.restore();
    const term = xtermState.terminals.at(-1);
    assert.equal(stored()?.['term-pinned']?.atBottom, true, 'a settled view replaces a malformed map');

    const setItem = watchWrites();
    const buffer = term.buffer.active;
    for (let line = 1; line <= 5; line += 1) {
      buffer.baseY = line;
      buffer.viewportY = line;
      term.scrollListener();
    }
    await pause();
    assert.equal(setItem.mock.callCount(), 0, 'streaming at the bottom changes nothing stored');

    buffer.viewportY = 2;
    term.scrollListener();
    await act(() => setItem.written);
    assert.equal(setItem.mock.callCount(), 1);
    assert.deepEqual(stored()['term-pinned'], { cols: 80, rows: 24, scrollY: 2, atBottom: false });
    setItem.mock.restore();

    window.localStorage.setItem(storageKey, 'null');
    await act(async () => {
      await disposeTerminalPane('term-pinned');
    });
    assert.deepEqual(desktop.disposed, ['term-pinned'], 'malformed storage does not stop the PTY close');
  } finally {
    await act(async () => root.unmount());
    host.remove();
    window.localStorage.removeItem(storageKey);
  }
});

test('unmounting TerminalPane while shell-change termDispose is pending skips spawning a replacement PTY', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;
  const desktop = installFakeDesktop();
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, {
          terminalId: 'term-shell-race',
          cwd: 'C:/proj',
          shell: 'pwsh',
          active: true,
        })
      );
    });
    await flush();
    assert.equal(desktop.ensured.length, 1);

    let resolveDispose;
    window.mixdogDesktop.termDispose = (id) => {
      desktop.disposed.push(id);
      return new Promise((resolve) => {
        resolveDispose = resolve;
      });
    };

    // Change shell to trigger termDispose, then unmount before termDispose settles.
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, {
          terminalId: 'term-shell-race',
          cwd: 'C:/proj',
          shell: 'bash',
          active: true,
        })
      );
    });
    await flush();
    assert.equal(typeof resolveDispose, 'function', 'shell change awaits termDispose');

    await act(async () => {
      root.render(null);
    });
    resolveDispose();
    await flush();

    assert.deepEqual(desktop.disposed, ['term-shell-race']);
    assert.equal(desktop.ensured.length, 1, 'disposed pane must not call termEnsure after awaiting termDispose');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('mounting a prewarmed attach-only pane does not lose or duplicate PTY output printed during mount', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;

  const calls = [];
  const eventListeners = new Set();
  const api = createTerminalApi({
    connection: {
      onEvent: (listener) => {
        eventListeners.add(listener);
        return () => eventListeners.delete(listener);
      },
      onReplaced: () => () => {},
      onStoreChange: () => () => {},
      notify: () => {},
      whenSynced: async () => undefined,
      snapshot: () => ({ status: 'ready', entries: [] }),
      protocolClient: () => ({ store: { section: () => undefined } }),
    },
    call: async (method, params) => {
      calls.push({ method, params });
      if (method === 'terminal/attach') {
        return {
          id: params.tabId,
          replay: 'boot\r\n',
          terminal: { core: 'run-1', incarnation: 1 },
          subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 },
        };
      }
      if (method === 'terminal/ensure') {
        return {
          id: params.tabId,
          replay: 'boot\r\nduring-mount\r\nafter-mount\r\n',
          terminal: { core: 'run-1', incarnation: 1 },
        };
      }
      return {};
    },
  });
  window.mixdogDesktop = api;

  const emitDelta = (tab, text, seq) => {
    const event = {
      type: 'notification',
      notification: {
        method: 'process/outputDelta',
        params: {
          processHandle: tab,
          bytesB64: Buffer.from(text).toString('base64'),
          terminal: { core: 'run-1', incarnation: 1 },
        },
        feed: { id: `process:${tab}`, epoch: 'e1', seq },
      },
    };
    for (const listener of [...eventListeners]) listener(event);
  };

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    assert.equal(await prewarmTerminal('term-prewarm-live'), true);
    assert.equal(calls.filter((c) => c.method === 'terminal/attach').length, 1);

    // Mount attach-only pane adopting the prewarmed view while PTY prints live output.
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, {
          terminalId: 'term-prewarm-live',
          cwd: 'C:/proj',
          active: false,
          attachOnly: true,
        })
      );
      emitDelta('term-prewarm-live', 'during-mount\r\n', 1);
    });
    await flush();
    emitDelta('term-prewarm-live', 'after-mount\r\n', 2);
    await flush();

    assert.equal(
      calls.filter((c) => c.method === 'terminal/attach').length,
      1,
      'attach-only mount must not trigger a redundant snapshot-discarding refresh on an already-live prewarmed view'
    );
    const term = xtermState.terminals[0];
    assert.equal(term.writes.join(''), 'boot\r\nduring-mount\r\nafter-mount\r\n');

    // Opening the pane for real (attachOnly=false) runs termEnsure without losing or duplicating output.
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, {
          terminalId: 'term-prewarm-live',
          cwd: 'C:/proj',
          active: true,
          attachOnly: false,
        })
      );
    });
    await flush();
    emitDelta('term-prewarm-live', 'after-open\r\n', 3);
    await flush();

    assert.equal(calls.filter((c) => c.method === 'terminal/attach').length, 1);
    assert.equal(term.writes.join(''), 'boot\r\nduring-mount\r\nafter-mount\r\nafter-open\r\n');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('prewarmed pane recovers and applies snapshot replay after a failed relink on both attach-only mount and real open', async () => {
  for (const scenario of ['attach-only', 'real-open']) {
    xtermState.terminals.length = 0;
    xtermState.fits.length = 0;
    const terminalId = `term-prewarm-failed-relink-${scenario}`;

    const calls = [];
    const eventListeners = new Set();
    const replaced = new Set();
    let attachCount = 0;
    const api = createTerminalApi({
      connection: {
        onEvent: (listener) => {
          eventListeners.add(listener);
          return () => eventListeners.delete(listener);
        },
        onReplaced: (listener) => {
          replaced.add(listener);
          return () => replaced.delete(listener);
        },
        onStoreChange: () => () => {},
        notify: () => {},
        whenSynced: async () => undefined,
        snapshot: () => ({ status: 'ready', entries: [] }),
        protocolClient: () => ({ store: { section: () => undefined } }),
      },
      call: async (method, params) => {
        calls.push({ method, params });
        if (method === 'terminal/attach') {
          attachCount += 1;
          if (attachCount === 1) {
            return {
              id: params.tabId,
              replay: 'boot\r\n',
              terminal: { core: 'run-1', incarnation: 1 },
              subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 },
            };
          }
          if (attachCount === 2) {
            throw new Error('relink failed');
          }
          return {
            id: params.tabId,
            replay: 'boot\r\nprinted-during-gap\r\n',
            terminal: { core: 'run-1', incarnation: 1 },
            subscription: { mode: 'snapshot', epoch: 'e2', startSeq: 1 },
          };
        }
        if (method === 'terminal/ensure') {
          return {
            id: params.tabId,
            replay: 'boot\r\nprinted-during-gap\r\n',
            terminal: { core: 'run-1', incarnation: 1 },
          };
        }
        return {};
      },
    });
    window.mixdogDesktop = api;

    const emitDelta = (tab, text, epoch, seq) => {
      const event = {
        type: 'notification',
        notification: {
          method: 'process/outputDelta',
          params: {
            processHandle: tab,
            bytesB64: Buffer.from(text).toString('base64'),
            terminal: { core: 'run-1', incarnation: 1 },
          },
          feed: { id: `process:${tab}`, epoch, seq },
        },
      };
      for (const listener of [...eventListeners]) listener(event);
    };

    const host = document.createElement('div');
    document.body.append(host);
    const root = createRoot(host);

    try {
      // 1. Prewarm binds view.id and attaches on e1.
      assert.equal(await prewarmTerminal(terminalId), true);
      assert.equal(api.isTerminalAttached(terminalId), true);
      const term = xtermState.terminals[0];
      assert.equal(term.writes.join(''), 'boot\r\n');

      // 2. Link drops and relink fails -> feed is no longer attached, yet prewarmed view.id is still set.
      for (const listener of replaced) listener();
      await flush();
      assert.equal(attachCount, 2);
      assert.equal(api.isTerminalAttached(terminalId), false);

      // 3. Mount (either attach-only or real open) must detect !isTerminalAttached, recover, and apply snapshot replay.
      await act(async () => {
        root.render(
          React.createElement(TerminalPane, {
            terminalId,
            cwd: 'C:/proj',
            active: scenario === 'real-open',
            attachOnly: scenario === 'attach-only',
          })
        );
      });
      await flush();

      assert.equal(attachCount, 3, `${scenario}: mount must re-attach after failed relink`);
      assert.equal(api.isTerminalAttached(terminalId), true);
      assert.equal(
        term.writes.join(''),
        'boot\r\nprinted-during-gap\r\n',
        `${scenario}: snapshot replay must replace stale prewarm screen with output printed during gap`
      );

      // 4. Subsequent live output on e2 streams cleanly.
      emitDelta(terminalId, 'live-after-recovery\r\n', 'e2', 1);
      await flush();
      assert.equal(term.writes.join(''), 'boot\r\nprinted-during-gap\r\nlive-after-recovery\r\n');
    } finally {
      await act(async () => root.unmount());
      host.remove();
    }
  }
});

test('mounting a prewarmed pane during a pending relink does not duplicate replay output or double-reset', async () => {
  for (const mode of ['replay', 'snapshot']) {
    for (const mountKind of ['attach-only', 'real-open']) {
      xtermState.terminals.length = 0;
      xtermState.fits.length = 0;
      const terminalId = `term-prewarm-relink-${mode}-${mountKind}`;

      const eventListeners = new Set();
      const replaced = new Set();
      let attachCount = 0;
      let resolveRelink;
      let resolveRelinkStarted;
      const relinkStarted = new Promise((resolve) => {
        resolveRelinkStarted = resolve;
      });
      const api = createTerminalApi({
        connection: {
          onEvent: (listener) => {
            eventListeners.add(listener);
            return () => eventListeners.delete(listener);
          },
          onReplaced: (listener) => {
            replaced.add(listener);
            return () => replaced.delete(listener);
          },
          onStoreChange: () => () => {},
          notify: () => {},
          whenSynced: async () => undefined,
          snapshot: () => ({ status: 'ready', entries: [] }),
          protocolClient: () => ({ store: { section: () => undefined } }),
        },
        call: async (method, params) => {
          if (method === 'terminal/attach') {
            attachCount += 1;
            if (attachCount === 1) {
              return {
                id: params.tabId,
                replay: 'boot\r\n',
                terminal: { core: 'run-1', incarnation: 1 },
                subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 },
              };
            }
            resolveRelinkStarted();
            return new Promise((resolve) => {
              resolveRelink = resolve;
            });
          }
          if (method === 'terminal/ensure') {
            return {
              id: params.tabId,
              replay: 'boot\r\nmissed-during-outage\r\n',
              terminal: { core: 'run-1', incarnation: 1 },
            };
          }
          return {};
        },
      });
      window.mixdogDesktop = api;

      const emitDelta = (tab, text, epoch, seq) => {
        const event = {
          type: 'notification',
          notification: {
            method: 'process/outputDelta',
            params: {
              processHandle: tab,
              bytesB64: Buffer.from(text).toString('base64'),
              terminal: { core: 'run-1', incarnation: 1 },
            },
            feed: { id: `process:${tab}`, epoch, seq },
          },
        };
        for (const listener of [...eventListeners]) listener(event);
      };

      const host = document.createElement('div');
      document.body.append(host);
      const root = createRoot(host);

      try {
        // 1. Prewarm binds view.id and renders initial snapshot.
        assert.equal(await prewarmTerminal(terminalId), true);
        const term = xtermState.terminals[0];
        assert.equal(term.writes.join(''), 'boot\r\n');

        // 2. Link drops -> relink is now in flight (isTerminalAttached is false).
        for (const listener of replaced) listener();
        await relinkStarted;
        assert.equal(attachCount, 2);
        assert.equal(api.isTerminalAttached(terminalId), false);

        // 3. Mount prewarmed pane while relink is still pending (joins the pending relink).
        await act(async () => {
          root.render(
            React.createElement(TerminalPane, {
              terminalId,
              cwd: 'C:/proj',
              active: mountKind === 'real-open',
              attachOnly: mountKind === 'attach-only',
            })
          );
        });
        await flush();
        assert.equal(attachCount, 2, `${mode}/${mountKind}: mount must join the pending relink`);

        if (mode === 'replay') {
          // 4a. Relink resolves in replay mode: missed output arrives as continuation frames.
          resolveRelink({
            id: terminalId,
            replay: 'boot\r\nmissed-during-outage\r\n',
            terminal: { core: 'run-1', incarnation: 1 },
            subscription: { mode: 'replay', epoch: 'e1', startSeq: 1 },
          });
          emitDelta(terminalId, 'missed-during-outage\r\n', 'e1', 1);
          await waitFor(() => term.writes.join('').includes('missed-during-outage'));
          await flush();
          assert.equal(
            term.writes.join(''),
            'boot\r\nmissed-during-outage\r\n',
            `${mode}/${mountKind}: replay-mode relink must not duplicate missed output`
          );
        } else {
          // 4b. Relink resolves in snapshot mode with a post-cut delta queued right behind it.
          emitDelta(terminalId, 'after-snap\r\n', 'e2', 2);
          resolveRelink({
            id: terminalId,
            replay: 'boot\r\nsnap-outage\r\n',
            terminal: { core: 'run-1', incarnation: 1 },
            subscription: { mode: 'snapshot', epoch: 'e2', startSeq: 2 },
          });
          await waitFor(() => term.writes.join('').includes('after-snap'));
          await flush();
          assert.equal(
            term.writes.join(''),
            'boot\r\nsnap-outage\r\nafter-snap\r\n',
            `${mode}/${mountKind}: snapshot-mode relink must redraw once and keep post-cut deltas`
          );
        }
      } finally {
        await act(async () => root.unmount());
        host.remove();
      }
    }
  }
});

test('real open on a prewarmed pane applies snapshot replay when ensure spawns a replacement PTY under the same tab id', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;
  const terminalId = 'term-prewarm-replacement-pty';

  const eventListeners = new Set();
  let attachCount = 0;
  let resolveEnsure;
  let resolveEnsureStarted;
  const ensureStarted = new Promise((resolve) => {
    resolveEnsureStarted = resolve;
  });
  const api = createTerminalApi({
    connection: {
      onEvent: (listener) => {
        eventListeners.add(listener);
        return () => eventListeners.delete(listener);
      },
      onReplaced: () => () => {},
      onStoreChange: () => () => {},
      notify: () => {},
      whenSynced: async () => undefined,
      snapshot: () => ({ status: 'ready', entries: [] }),
      protocolClient: () => ({ store: { section: () => undefined } }),
    },
    call: async (method, params) => {
      if (method === 'terminal/attach') {
        attachCount += 1;
        if (attachCount === 1) {
          return {
            id: params.tabId,
            replay: 'old-shell\r\n',
            terminal: { core: 'run-1', incarnation: 1 },
            subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 },
          };
        }
        return {
          id: params.tabId,
          replay: 'replacement-shell\r\n',
          terminal: { core: 'run-1', incarnation: 2 },
          subscription: { mode: 'snapshot', epoch: 'e2', startSeq: 1 },
        };
      }
      if (method === 'terminal/ensure') {
        resolveEnsureStarted();
        return new Promise((resolve) => {
          resolveEnsure = resolve;
        });
      }
      return {};
    },
  });
  window.mixdogDesktop = api;

  const emitDelta = (tab, text, epoch, seq, incarnation) => {
    const event = {
      type: 'notification',
      notification: {
        method: 'process/outputDelta',
        params: {
          processHandle: tab,
          bytesB64: Buffer.from(text).toString('base64'),
          terminal: { core: 'run-1', incarnation },
        },
        feed: { id: `process:${tab}`, epoch, seq },
      },
    };
    for (const listener of [...eventListeners]) listener(event);
  };

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    // 1. Prewarm attaches incarnation 1 (old shell). Feed is actively attached.
    assert.equal(await prewarmTerminal(terminalId), true);
    assert.equal(api.isTerminalAttached(terminalId), true);
    const term = xtermState.terminals[0];
    assert.equal(term.writes.join(''), 'old-shell\r\n');

    // 2. Real open starts while feed is STILL attached to incarnation 1.
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, {
          terminalId,
          cwd: 'C:/proj',
          active: true,
          attachOnly: false,
        })
      );
    });
    await ensureStarted;

    // 3. During terminal/ensure, old shell exits and server spawns replacement incarnation 2 under the SAME tab id.
    resolveEnsure({
      id: terminalId,
      replay: 'replacement-shell\r\n',
      terminal: { core: 'run-1', incarnation: 2 },
    });
    await flush();

    assert.equal(attachCount, 2, 'joinOrAttach must attach the replacement PTY incarnation');
    assert.equal(
      term.writes.join(''),
      'replacement-shell\r\n',
      'pane must reset stale old-shell output and render the replacement PTY snapshot'
    );

    // 4. Subsequent live output on incarnation 2 streams cleanly.
    emitDelta(terminalId, 'after-respawn\r\n', 'e2', 1, 2);
    await flush();
    assert.equal(term.writes.join(''), 'replacement-shell\r\nafter-respawn\r\n');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('reattached snapshot reset runs inside the write pump barrier so queued old-shell writes cannot land after reset', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;
  const terminalId = 'term-write-pump-reset-barrier';

  const eventListeners = new Set();
  let attachCount = 0;
  const api = createTerminalApi({
    connection: {
      onEvent: (listener) => {
        eventListeners.add(listener);
        return () => eventListeners.delete(listener);
      },
      onReplaced: () => () => {},
      onStoreChange: () => () => {},
      notify: () => {},
      whenSynced: async () => undefined,
      snapshot: () => ({ status: 'ready', entries: [] }),
      protocolClient: () => ({ store: { section: () => undefined } }),
    },
    call: async (method, params) => {
      if (method === 'terminal/attach') {
        attachCount += 1;
        if (attachCount === 1) {
          return {
            id: params.tabId,
            replay: 'old-boot\r\n',
            terminal: { core: 'run-1', incarnation: 1 },
            subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 },
          };
        }
        return {
          id: params.tabId,
          replay: 'new-snapshot\r\n',
          terminal: { core: 'run-1', incarnation: 2 },
          subscription: { mode: 'snapshot', epoch: 'e2', startSeq: 1 },
        };
      }
      if (method === 'terminal/ensure') {
        return {
          id: params.tabId,
          replay: 'new-snapshot\r\n',
          terminal: { core: 'run-1', incarnation: 2 },
        };
      }
      return {};
    },
  });
  window.mixdogDesktop = api;

  const emitDelta = (tab, text, epoch, seq, incarnation) => {
    const event = {
      type: 'notification',
      notification: {
        method: 'process/outputDelta',
        params: {
          processHandle: tab,
          bytesB64: Buffer.from(text).toString('base64'),
          terminal: { core: 'run-1', incarnation },
        },
        feed: { id: `process:${tab}`, epoch, seq },
      },
    };
    for (const listener of [...eventListeners]) listener(event);
  };

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    // 1. Prewarm binds incarnation 1.
    assert.equal(await prewarmTerminal(terminalId), true);
    const term = xtermState.terminals[0];
    assert.equal(term.writes.join(''), 'old-boot\r\n');

    // 2. Intercept term.write and term.reset so we can hold async xterm parser callbacks
    //    and observe the exact order of writes and resets.
    const trace = [];
    const heldCallbacks = [];
    const origWrite = term.write.bind(term);
    const origReset = term.reset.bind(term);
    term.write = (data, cb) => {
      trace.push(`write:${data}`);
      origWrite(data);
      if (cb) heldCallbacks.push(cb);
    };
    term.reset = () => {
      trace.push('reset');
      origReset();
    };

    // 3. Emit an active old write and queue >64 KiB + old-tail behind it in TerminalWritePump.pending.
    emitDelta(terminalId, 'old-head|', 'e1', 1, 1);
    await new Promise((r) => setTimeout(r, 15));
    const bigPad = 'x'.repeat(70 * 1024);
    emitDelta(terminalId, bigPad, 'e1', 2, 1);
    await new Promise((r) => setTimeout(r, 15));
    emitDelta(terminalId, 'old-tail|', 'e1', 3, 1);
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(
      trace.some((entry) => entry.includes('old-tail|')),
      false,
      'old-tail must be queued in TerminalWritePump.pending behind the active write'
    );

    // 4. Mount real open whose ensure spawns replacement incarnation 2.
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, {
          terminalId,
          cwd: 'C:/proj',
          active: true,
          attachOnly: false,
        })
      );
    });
    await flush();

    // Reset must NOT have fired synchronously before the queued old-tail drained!
    assert.equal(trace.includes('reset'), false, 'term.reset must wait inside the write pump barrier');

    // 5. Emit post-snapshot live output for incarnation 2 while the barrier is still pending.
    emitDelta(terminalId, 'after-new\r\n', 'e2', 1, 2);
    await new Promise((r) => setTimeout(r, 15));

    // 6. Drain every held xterm parser callback in order.
    while (heldCallbacks.length > 0) {
      heldCallbacks.shift()();
    }
    await flush();

    const oldTailIdx = trace.findIndex((entry) => entry.startsWith('write:') && entry.includes('old-tail|'));
    const resetIdx = trace.indexOf('reset');
    const newSnapIdx = trace.indexOf('write:new-snapshot\r\n');
    const afterNewIdx = trace.indexOf('write:after-new\r\n');
    assert.ok(oldTailIdx !== -1 && resetIdx !== -1 && newSnapIdx !== -1 && afterNewIdx !== -1);
    assert.ok(oldTailIdx < resetIdx, 'queued old-tail must drain before reset');
    assert.ok(resetIdx < newSnapIdx && newSnapIdx < afterNewIdx, 'reset must precede new snapshot and live output');
    assert.equal(
      term.writes.join(''),
      'new-snapshot\r\nafter-new\r\n',
      'final terminal screen must contain only the replacement snapshot and subsequent output'
    );
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('reconnect snapshot and pre-subscribe live output arriving before first pane binds render completely and reconcile backpressure', async () => {
  for (const scenario of ['pre-subscribe-70k', 'pre-subscribe-300k']) {
    xtermState.terminals.length = 0;
    xtermState.fits.length = 0;
    const terminalId = `term-reconnect-snapshot-ack-${scenario}`;

    const eventListeners = new Set();
    const replaced = new Set();
    const flowCalls = [];
    let attachCount = 0;
    let rejectFirstAttach;
    let resolveFirstAttachStarted;
    const firstAttachStarted = new Promise((resolve) => {
      resolveFirstAttachStarted = resolve;
    });
    const snapshotText = 'S'.repeat(200_000);
    const liveText = 'L'.repeat(scenario === 'pre-subscribe-300k' ? 300_000 : 70_000);

    const api = createTerminalApi({
      connection: {
        onEvent: (listener) => {
          eventListeners.add(listener);
          return () => eventListeners.delete(listener);
        },
        onReplaced: (listener) => {
          replaced.add(listener);
          return () => replaced.delete(listener);
        },
        onStoreChange: () => () => {},
        notify: () => {},
        whenSynced: async () => undefined,
        snapshot: () => ({ status: 'ready', entries: [] }),
        protocolClient: () => ({ store: { section: () => undefined } }),
      },
      call: async (method, params) => {
        if (method === 'terminal/pause' || method === 'terminal/resume') {
          flowCalls.push(method);
          return {};
        }
        if (method === 'terminal/ensure') {
          return {
            id: params.tabId,
            replay: 'initial',
            terminal: { core: 'run-1', incarnation: 1 },
          };
        }
        if (method === 'terminal/attach') {
          attachCount += 1;
          if (attachCount === 1) {
            resolveFirstAttachStarted();
            return new Promise((_resolve, reject) => {
              rejectFirstAttach = reject;
            });
          }
          return {
            id: params.tabId,
            replay: snapshotText,
            terminal: { core: 'run-1', incarnation: 1 },
            subscription: { mode: 'snapshot', epoch: 'e2', startSeq: 1 },
          };
        }
        return {};
      },
    });
    window.mixdogDesktop = api;

    const emitDelta = (tab, text, epoch, seq) => {
      const event = {
        type: 'notification',
        notification: {
          method: 'process/outputDelta',
          params: {
            processHandle: tab,
            bytesB64: Buffer.from(text).toString('base64'),
            terminal: { core: 'run-1', incarnation: 1 },
          },
          feed: { id: `process:${tab}`, epoch, seq },
        },
      };
      for (const listener of [...eventListeners]) listener(event);
    };

    const host = document.createElement('div');
    document.body.append(host);
    const root = createRoot(host);

    try {
      // 1. Mount first pane (not prewarmed -> not yet subscribed to term data).
      await act(async () => {
        root.render(
          React.createElement(TerminalPane, {
            terminalId,
            cwd: 'C:/proj',
            active: true,
            attachOnly: false,
          })
        );
      });
      await firstAttachStarted;

      const term = xtermState.terminals[0];
      const heldCallbacks = [];
      const origWrite = term.write.bind(term);
      term.write = (data, cb) => {
        origWrite(data);
        if (cb) heldCallbacks.push(cb);
      };

      // 2. Link replaces while the first pane is still binding: relink resolves with a 200k snapshot,
      //    AND live output arrives BEFORE the original attach rejects and BEFORE TerminalPane subscribes.
      for (const listener of replaced) listener();
      await flush();
      emitDelta(terminalId, liveText, 'e2', 1);
      // Wait well past the 5ms coalescer window while TerminalPane is still unsubscribed.
      await new Promise((r) => setTimeout(r, 20));

      if (scenario === 'pre-subscribe-300k') {
        assert.deepEqual(
          flowCalls,
          ['terminal/pause'],
          '300k pre-subscribe live output must still apply backpressure while waiting for pane subscribe'
        );
      } else {
        assert.deepEqual(flowCalls, [], 'pre-subscribe 200k snapshot + 70k live must not count unsubscribed reset');
      }

      // 3. Now original attach rejects -> termEnsure resolves with relink session, TerminalPane binds & subscribes.
      rejectFirstAttach(new Error('old link dropped'));
      await flush();

      // 4. Drain every xterm write callback in order.
      for (let guard = 0; guard < 15 && heldCallbacks.length > 0; guard += 1) {
        while (heldCallbacks.length > 0) heldCallbacks.shift()();
        await new Promise((r) => setTimeout(r, 10));
      }

      const rendered = term.writes.join('');
      assert.equal(
        rendered.length,
        snapshotText.length + liveText.length,
        `${scenario}: zero pre-subscribe live bytes may be dropped`
      );
      assert.equal(rendered.startsWith(snapshotText), true, `${scenario}: snapshot must precede live output`);
      assert.equal(
        rendered.endsWith(liveText),
        true,
        `${scenario}: all pre-subscribe live output must follow snapshot`
      );

      if (scenario === 'pre-subscribe-300k') {
        assert.deepEqual(
          flowCalls,
          ['terminal/pause', 'terminal/resume'],
          'acknowledging delivered pre-subscribe live output must resume the paused PTY'
        );
      } else {
        assert.deepEqual(flowCalls, [], '70k live output must not leave the PTY paused');
      }
    } finally {
      await act(async () => root.unmount());
      host.remove();
    }
  }
});

test('stale xterm acknowledgement from an old shell does not prematurely resume its replacement PTY', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;
  const terminalId = 'term-stale-ack-replacement';

  const eventListeners = new Set();
  const flowCalls = [];
  let attachCount = 0;
  const api = createTerminalApi({
    connection: {
      onEvent: (listener) => {
        eventListeners.add(listener);
        return () => eventListeners.delete(listener);
      },
      onReplaced: () => () => {},
      onStoreChange: () => () => {},
      notify: () => {},
      whenSynced: async () => undefined,
      snapshot: () => ({ status: 'ready', entries: [] }),
      protocolClient: () => ({ store: { section: () => undefined } }),
    },
    call: async (method, params) => {
      if (method === 'terminal/pause' || method === 'terminal/resume') {
        flowCalls.push(method);
        return {};
      }
      if (method === 'terminal/attach') {
        attachCount += 1;
        if (attachCount === 1) {
          return {
            id: params.tabId,
            replay: 'old-boot\r\n',
            terminal: { core: 'run-1', incarnation: 1 },
            subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 },
          };
        }
        return {
          id: params.tabId,
          replay: 'new-boot\r\n',
          terminal: { core: 'run-1', incarnation: 2 },
          subscription: { mode: 'snapshot', epoch: 'e2', startSeq: 1 },
        };
      }
      if (method === 'terminal/ensure') {
        return {
          id: params.tabId,
          replay: 'new-boot\r\n',
          terminal: { core: 'run-1', incarnation: 2 },
        };
      }
      return {};
    },
  });
  window.mixdogDesktop = api;

  const emitDelta = (tab, text, epoch, seq, incarnation) => {
    const event = {
      type: 'notification',
      notification: {
        method: 'process/outputDelta',
        params: {
          processHandle: tab,
          bytesB64: Buffer.from(text).toString('base64'),
          terminal: { core: 'run-1', incarnation },
        },
        feed: { id: `process:${tab}`, epoch, seq },
      },
    };
    for (const listener of [...eventListeners]) listener(event);
  };

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    // 1. Prewarm old shell (incarnation 1).
    assert.equal(await prewarmTerminal(terminalId), true);
    const term = xtermState.terminals[0];
    const oldCallbacks = [];
    const newCallbacks = [];
    let capturePhase = 'old';
    const origWrite = term.write.bind(term);
    term.write = (data, cb) => {
      origWrite(data);
      if (cb) (capturePhase === 'old' ? oldCallbacks : newCallbacks).push(cb);
    };

    // 2. Old shell emits 250,000 chars whose xterm parse callbacks remain pending.
    emitDelta(terminalId, 'O'.repeat(250_000), 'e1', 1, 1);
    await new Promise((r) => setTimeout(r, 20));
    assert.ok(oldCallbacks.length > 0, 'old shell write must be pending in xterm');

    // 3. Real open spawns replacement incarnation 2 -> clears old buffer accounting and advances generation.
    capturePhase = 'new';
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, {
          terminalId,
          cwd: 'C:/proj',
          active: true,
          attachOnly: false,
        })
      );
    });
    await flush();

    // 4. Replacement shell emits 270,000 chars -> triggers terminal/pause.
    const newLive = 'N'.repeat(270_000);
    emitDelta(terminalId, newLive, 'e2', 1, 2);
    await new Promise((r) => setTimeout(r, 20));
    assert.deepEqual(flowCalls, ['terminal/pause']);

    // 5. Old shell's pending xterm parse callbacks now finish (acking 250k with old generation).
    //    They must be ignored and MUST NOT send terminal/resume before replacement output is parsed!
    while (oldCallbacks.length > 0) oldCallbacks.shift()();
    await new Promise((r) => setTimeout(r, 10));
    assert.deepEqual(
      flowCalls,
      ['terminal/pause'],
      'stale old-shell acknowledgement must not prematurely resume replacement PTY'
    );

    // 6. Now drain replacement shell's xterm parse callbacks -> terminal/resume fires cleanly.
    for (let guard = 0; guard < 15 && newCallbacks.length > 0; guard += 1) {
      while (newCallbacks.length > 0) newCallbacks.shift()();
      await new Promise((r) => setTimeout(r, 10));
    }
    assert.deepEqual(flowCalls, ['terminal/pause', 'terminal/resume']);
    assert.equal(term.writes.join(''), `new-boot\r\n${newLive}`);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('delayed first attach after chained relinks renders latest relink C snapshot and live output without losing C bytes', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;
  const terminalId = 'term-chained-relink-latest-snapshot';

  const replaced = new Set();
  const events = new Set();
  let attachCount = 0;
  let rejectFirstAttach;
  let resolveFirstAttachStarted;
  const firstAttachStarted = new Promise((resolve) => {
    resolveFirstAttachStarted = resolve;
  });

  const api = createTerminalApi({
    connection: {
      onEvent: (listener) => {
        events.add(listener);
        return () => events.delete(listener);
      },
      onReplaced: (listener) => {
        replaced.add(listener);
        return () => replaced.delete(listener);
      },
      onStoreChange: () => () => {},
      notify: () => {},
      whenSynced: async () => undefined,
      snapshot: () => ({ status: 'ready', entries: [] }),
      protocolClient: () => ({ store: { section: () => undefined } }),
    },
    call: async (method, params) => {
      if (method === 'terminal/ensure') {
        return {
          id: params.tabId,
          replay: 'initial-ensure',
          terminal: { core: 'run-1', incarnation: 1 },
        };
      }
      if (method === 'terminal/attach') {
        attachCount += 1;
        if (attachCount === 1) {
          resolveFirstAttachStarted();
          return new Promise((_, reject) => {
            rejectFirstAttach = reject;
          });
        }
        if (attachCount === 2) {
          return {
            id: params.tabId,
            replay: 'snap-B',
            terminal: { core: 'run-1', incarnation: 1 },
            subscription: { mode: 'snapshot', epoch: 'e2', startSeq: 1 },
          };
        }
        return {
          id: params.tabId,
          replay: 'snap-C-unique|',
          terminal: { core: 'run-1', incarnation: 1 },
          subscription: { mode: 'snapshot', epoch: 'e3', startSeq: 1 },
        };
      }
      return {};
    },
  });
  window.mixdogDesktop = api;

  const emitOutput = (chunk, epoch, seq) => {
    const bytesB64 = Buffer.from(chunk, 'utf8').toString('base64');
    for (const listener of events) {
      listener({
        type: 'notification',
        notification: {
          method: 'process/outputDelta',
          params: { processHandle: terminalId, terminal: { core: 'run-1', incarnation: 1 }, bytesB64 },
          feed: { id: `process:${terminalId}`, epoch, seq },
        },
      });
    }
  };

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    // 1. Mount pane: first attach A stays pending while view is still unbound.
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, {
          terminalId,
          cwd: 'C:/proj',
          active: true,
          attachOnly: false,
        })
      );
    });
    await firstAttachStarted;

    // 2. Relink B succeeds with snapshot B + live delta B1.
    for (const listener of replaced) listener();
    await flush();
    assert.equal(attachCount, 2);
    emitOutput('delta-B1', 'e2', 1);

    // 3. Relink C succeeds with newer snapshot C + live delta C1.
    for (const listener of replaced) listener();
    await flush();
    assert.equal(attachCount, 3);
    emitOutput('delta-C1', 'e3', 1);

    // 4. Original attach A finally rejects: pane must bind C's snapshot + C's live output (zero B bytes).
    rejectFirstAttach(new Error('link A dropped'));
    await flush();
    await new Promise((r) => setTimeout(r, 20));

    const term = xtermState.terminals.at(-1);
    assert.ok(term, 'xterm instance must exist');
    assert.equal(
      term.writes.join(''),
      'snap-C-unique|delta-C1',
      'pane must render latest relink C snapshot followed by C live output without losing C bytes'
    );
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('TerminalPane never focuses merely on mount/activate/shell-ready, focuses only on explicit user action, and keeps the scrollback the settings choose', async () => {
  const { clearTerminalFocusRequest, requestTerminalFocus } = await import('./terminal-command-request.ts');
  const { setTerminalScrollback } = await import('./terminal-scrollback-preference.ts');
  window.localStorage.removeItem('mixdog.desktop.terminal-scrollback.v1');
  clearTerminalFocusRequest();
  xtermState.terminals.length = 0;
  window.mixdogDesktop = {
    termEnsure: async (id) => ({ id: id || 'focus-tab-1', replay: 'hello\r\n' }),
    termAttach: async () => null,
    termDetach: () => {},
    termResize: () => {},
    termWrite: () => {},
    termDispose: async () => {},
    subscribeTermData: () => () => {},
    subscribeTermExit: () => () => {},
    subscribeTermSizeOwner: () => () => {},
    subscribeTermCommands: () => () => {},
  };

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    // 1. Mount inactive then activate without any user focus request: never focuses.
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, {
          terminalId: 'focus-tab-1',
          cwd: 'C:/proj',
          active: false,
        })
      );
    });
    await flush();
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, {
          terminalId: 'focus-tab-1',
          cwd: 'C:/proj',
          active: true,
        })
      );
    });
    await flush();
    const firstTerm = xtermState.terminals.at(-1);
    assert.ok(firstTerm);
    assert.equal(firstTerm.focusCalls, 0, 'activating and PTY becoming ready never focuses');
    // Settings → Terminal → Scrollback: 10,000 lines by default, and a new choice reaches open terminals.
    assert.equal(firstTerm.options.scrollback, 10_000);
    assert.equal(setTerminalScrollback(50_000), true);
    assert.equal(firstTerm.options.scrollback, 50_000);
    window.localStorage.removeItem('mixdog.desktop.terminal-scrollback.v1');

    // 2. Explicit user action while active focuses synchronously once.
    requestTerminalFocus('', 'focus-tab-1');
    assert.equal(firstTerm.focusCalls, 1, 'explicit user action focuses mounted active terminal');

    // 3. Explicit user action before mount focuses once on mount.
    requestTerminalFocus('', 'focus-tab-2');
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, {
          key: 'focus-tab-2',
          terminalId: 'focus-tab-2',
          cwd: 'C:/proj',
          active: true,
        })
      );
    });
    await flush();
    const secondTerm = xtermState.terminals.at(-1);
    assert.ok(secondTerm);
    assert.equal(secondTerm.focusCalls, 1, 'user-opened terminal focuses once on mount');
  } finally {
    clearTerminalFocusRequest();
    await act(async () => root.unmount());
    host.remove();
  }
});

async function untilTrue(check, label) {
  for (let round = 0; round < 20; round += 1) {
    if (check()) return;
    await flush();
  }
  assert.fail(label);
}

test('an agent run reporting the shells of open tabs keeps their xterms and processes, shown now or later', async () => {
  const { handleTerminalRunRequest } = await import('./terminal-command-request.ts');
  const { releaseSessionTerminalTabs, sessionTerminalId } = await import('./session-terminal-tabs.ts');
  xtermState.terminals.length = 0;
  const desktop = installFakeDesktop();
  const sid = 'run-keeps-open-tab';
  const tabId = sessionTerminalId(sid);
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => {
      root.render(React.createElement(SessionTerminalTabs, { sessionId: sid, cwd: 'C:/proj', active: true }));
    });
    await flush();
    await act(async () => {
      openSessionTerminalTab(sid, '', 'C:/proj');
    });
    await flush();
    await act(async () => selectSessionTerminalTab(sid, tabId));
    await flush();
    const term = xtermState.terminals.at(-1);
    assert.ok(term);
    // The notice lists every tab the core runs, and arrives again after a reconnect.
    const notice = {
      sessionId: sid,
      terminalId: tabId,
      tabs: [
        { id: tabId, tab: 1, shell: 'pwsh', cwd: 'C:/proj' },
        { id: `${tabId}:2`, tab: 2, shell: 'pwsh', cwd: 'C:/proj' },
      ],
    };
    await act(async () => handleTerminalRunRequest(notice));
    await act(async () => handleTerminalRunRequest(notice));
    await flush();
    assert.equal(term.disposed, false, 'the open xterm is not torn down');
    assert.equal(xtermState.terminals.at(-1), term, 'no replacement terminal mounts');
    // The other default-shell tab, shown after the notice, attaches to its running shell.
    await act(async () => selectSessionTerminalTab(sid, `${tabId}:2`));
    await flush();
    assert.deepEqual(desktop.disposed, [], 'no running process is disposed');
  } finally {
    await act(async () => root.unmount());
    releaseSessionTerminalTabs(sid);
    host.remove();
  }
});

async function mountPane(props) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(TerminalPane, { cwd: 'C:/proj', active: true, ...props })));
  await flush();
  return {
    host,
    term: xtermState.terminals.at(-1),
    async unmount() {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

const keydown = (target, key, init = {}) =>
  target.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }));

test('the terminal tab menu renames (also by double-click), restarts, clears and closes tabs', async () => {
  const { releaseSessionTerminalTabs, sessionTerminalId, subscribeSessionTerminalTabs } = await import(
    './session-terminal-tabs.ts'
  );
  xtermState.terminals.length = 0;
  const desktop = installFakeDesktop();
  const sid = 'tab-menu';
  const first = sessionTerminalId(sid);
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const tab = (id) => host.querySelector(`[data-terminal-id="${id}"]`)?.closest('.browser-tab');
  const menuItems = () => [...document.querySelectorAll('[role="menuitem"]')];
  const openMenu = (id) =>
    act(async () => tab(id).dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true })));
  const pick = (label) =>
    act(async () =>
      menuItems()
        .find((item) => item.textContent === label)
        .click()
    );
  try {
    await act(async () => {
      root.render(React.createElement(SessionTerminalTabs, { sessionId: sid, cwd: 'C:/proj', active: true }));
    });
    await flush();
    let second = '';
    await act(async () => {
      second = openSessionTerminalTab(sid, '', 'C:/proj').id;
    });
    await flush();

    await openMenu(second);
    assert.deepEqual(
      menuItems().map((item) => [item.textContent, item.disabled]),
      [
        ['Rename', false],
        ['Restart', false],
        ['Clear', false],
        ['Close tab', false],
        ['Close Others', false],
        ['Close to the Right', true],
      ]
    );

    // Rename in place: Enter keeps the name, which replaces the shell's on the tab.
    await pick('Rename');
    let input = host.querySelector('.browser-tab-rename');
    assert.equal(document.activeElement, input);
    input.value = 'Build server';
    await act(async () => keydown(input, 'Enter'));
    assert.equal(tab(second).textContent, 'Build server');
    assert.equal(getSessionTerminalTabs(sid).tabs[1].name, 'Build server');
    // Double-click renames too; Esc keeps the name it had.
    await act(async () => tab(first).dispatchEvent(new window.MouseEvent('dblclick', { bubbles: true })));
    input = host.querySelector('.browser-tab-rename');
    input.value = 'scratch';
    await act(async () => keydown(input, 'Escape'));
    assert.equal(host.querySelector('.browser-tab-rename'), null);
    assert.equal(getSessionTerminalTabs(sid).tabs[0].name, undefined);

    // Clear empties the shown screen; the process stays.
    await act(async () => selectSessionTerminalTab(sid, second));
    await flush();
    const secondTerm = xtermState.terminals.at(-1);
    await openMenu(second);
    await pick('Clear');
    await flush();
    assert.equal(secondTerm.cleared, 1);
    assert.deepEqual(desktop.disposed, []);

    // Restart ends the tab's process and starts a fresh shell under the same tab.
    const ensuresBefore = desktop.ensured.filter((id) => id === second).length;
    await openMenu(second);
    await pick('Restart');
    await untilTrue(() => desktop.ensured.filter((id) => id === second).length > ensuresBefore, 'a new shell starts');
    assert.deepEqual(desktop.disposed, [second]);
    assert.equal(xtermState.terminals.at(-1).disposed, false);

    await openMenu(second);
    await pick('Close Others');
    await flush();
    assert.deepEqual(
      getSessionTerminalTabs(sid).tabs.map((entry) => entry.id),
      [second]
    );

    // The selected tab among those closed: the right-clicked one takes its place at once.
    for (let count = 0; count < 3; count += 1) await act(async () => openSessionTerminalTab(sid, '', 'C:/proj'));
    await flush();
    const [, third, , last] = getSessionTerminalTabs(sid).tabs.map((entry) => entry.id);
    assert.equal(getSessionTerminalTabs(sid).activeId, last);
    const shown = new Set();
    const stop = subscribeSessionTerminalTabs(() => shown.add(getSessionTerminalTabs(sid).activeId));
    await openMenu(third);
    assert.deepEqual([...shown], [], 'opening the menu selects nothing');
    await pick('Close to the Right');
    stop();
    assert.deepEqual([...shown], [third]);
    assert.deepEqual(
      getSessionTerminalTabs(sid).tabs.map((entry) => entry.id),
      [second, third]
    );
  } finally {
    await act(async () => root.unmount());
    releaseSessionTerminalTabs(sid);
    host.remove();
  }
});

/** The pane's box is `box` and xterm fits `grid` cells in it (none: no cell metrics), for the rest of the test. */
function showPaneAt(t, grid, box = { width: 640, height: 320 }) {
  const previous = xtermState.proposedGrid;
  xtermState.proposedGrid = grid;
  t.after(() => {
    xtermState.proposedGrid = previous;
  });
  const rect = { current: box };
  t.mock.method(window.HTMLElement.prototype, 'getBoundingClientRect', () => ({
    ...rect.current,
    top: 0,
    left: 0,
    right: rect.current.width,
    bottom: rect.current.height,
    x: 0,
    y: 0,
    toJSON() {},
  }));
  return rect;
}

/** Every non-empty write into xterm with the grid xterm had when it was given it. */
async function recordWrites(t) {
  const { Terminal } = await import('@xterm/xterm');
  const write = Terminal.prototype.write;
  const seen = [];
  t.mock.method(Terminal.prototype, 'write', function recordGrid(data, callback) {
    if (String(data)) seen.push({ data: String(data), cols: this.cols, rows: this.rows });
    return write.call(this, data, callback);
  });
  return seen;
}

/** The fake desktop, its ensure recording the size each one asked for and answering `answer(id)` (the fake's own by default). */
function recordEnsures(answer) {
  const desktop = installFakeDesktop();
  const ensure = window.mixdogDesktop.termEnsure;
  const asked = [];
  window.mixdogDesktop.termEnsure = async (id, _cwd, _shell, size) => {
    asked.push({ id, size: size ?? null });
    return answer ? answer(id) : ensure(id);
  };
  return { desktop, asked };
}

const VIEW_STATES = 'mixdog.desktop-terminal-view.v1';
const saveViewport = (t, id, cols, rows) => {
  window.localStorage.setItem(VIEW_STATES, JSON.stringify({ [id]: { cols, rows, scrollY: 0, atBottom: true } }));
  t.after(() => window.localStorage.removeItem(VIEW_STATES));
};

test("a running shell's replay is parsed at each grid the PTY wrote it at, whatever grid the pane or a saved viewport has", async (t) => {
  showPaneAt(t, { cols: 44, rows: 16 });
  saveViewport(t, 'term_joined_grids', 60, 20);
  const seen = await recordWrites(t);
  const replay = 'drawn at 80|drawn at 120';
  recordEnsures((id) => ({
    id,
    replay,
    spawned: false,
    replayGrids: [
      { at: 0, cols: 80, rows: 24 },
      { at: 12, cols: 120, rows: 30 },
    ],
  }));
  const pane = await mountPane({ terminalId: 'term_joined_grids' });
  try {
    assert.deepEqual(seen, [
      { data: 'drawn at 80|', cols: 80, rows: 24 },
      { data: 'drawn at 120', cols: 120, rows: 30 },
    ]);
  } finally {
    await pane.unmount();
  }
});

test('a terminal shown over a phone’s stored view joins a running shell once the PC answers, and starts none', async () => {
  const { clearRemoteConnectionState, markStoredViewShown, setRemoteConnectionState } = await import(
    './remote-connection-state.ts'
  );
  for (const [id, running] of [
    ['term_stored_running', true],
    ['term_stored_none', false],
  ]) {
    const desktop = installFakeDesktop();
    if (running) desktop.replays.set(id, 'PS> ');
    const attach = window.mixdogDesktop.termAttach;
    const connected = Promise.withResolvers();
    window.mixdogDesktop.termAttach = async (tabId) => {
      await connected.promise;
      return attach(tabId);
    };
    setRemoteConnectionState('connecting');
    markStoredViewShown();
    let pane = await mountPane({ terminalId: id });
    try {
      setRemoteConnectionState('connected');
      connected.resolve();
      await flush();
      assert.deepEqual(pane.term.writes, running ? ['PS> '] : ['Check the connection, then try again.\r\n']);
      assert.deepEqual(desktop.ensured, []);
      if (running) continue;
      await pane.unmount();
      pane = await mountPane({ terminalId: id });
      assert.deepEqual(desktop.ensured, [id], 'opened again, it starts one');
    } finally {
      clearRemoteConnectionState();
      await pane.unmount();
    }
  }
});
