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

test('unmounting a reopened TerminalPane before ensure, replay, or viewport restore completes preserves saved localStorage view state', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;
  const saved = { cols: 120, rows: 35, scrollY: 42, atBottom: false };
  window.localStorage.setItem('mixdog.desktop-terminal-view.v1', JSON.stringify({ 'term-saved': saved }));

  let resolveEnsure;
  const desktop = installFakeDesktop();
  desktop.replays.set('term-saved', 'line1\r\nline2\r\n');
  window.mixdogDesktop.termEnsure = (id) =>
    new Promise((resolve) => {
      resolveEnsure = () => {
        desktop.attachedTabs.add(id);
        resolve({ id, replay: desktop.replays.get(id) });
      };
    });

  const host = document.createElement('div');
  host.getBoundingClientRect = () => ({ width: 800, height: 400, top: 0, left: 0, right: 800, bottom: 400 });
  document.body.append(host);
  const root = createRoot(host);

  try {
    // 1. Mount and unmount BEFORE termEnsure resolves: default 80x24 / scrollY:0 must NOT overwrite localStorage.
    await act(async () => {
      root.render(React.createElement(TerminalPane, { terminalId: 'term-saved', cwd: 'C:/proj', active: true }));
    });
    await act(async () => {
      root.render(null);
    });
    assert.deepEqual(
      JSON.parse(window.localStorage.getItem('mixdog.desktop-terminal-view.v1'))['term-saved'],
      saved,
      'unmounting before termEnsure settles must not clobber saved view state'
    );
    // Late ensure answer after unmount detaches the feed instead of disposing the PTY.
    resolveEnsure();
    await flush();
    assert.deepEqual(desktop.detached, ['term-saved']);
    assert.deepEqual(desktop.disposed, []);

    // 2. Mount and let termEnsure resolve, but unmount BEFORE the deferred replay write finishes.
    let finishReplayWrite;
    const realWrite = xtermState.terminals[0].constructor.prototype.write;
    xtermState.terminals[0].constructor.prototype.write = function (data, cb) {
      this.writes.push(String(data));
      finishReplayWrite = cb;
    };
    try {
      await act(async () => {
        root.render(React.createElement(TerminalPane, { terminalId: 'term-saved', cwd: 'C:/proj', active: true }));
      });
      resolveEnsure();
      await flush();
      assert.equal(typeof finishReplayWrite, 'function', 'replay write is still pending');
      await act(async () => {
        root.render(null);
      });
      finishReplayWrite();
      assert.deepEqual(
        JSON.parse(window.localStorage.getItem('mixdog.desktop-terminal-view.v1'))['term-saved'],
        saved,
        'unmounting mid-replay must not clobber saved view state'
      );
    } finally {
      xtermState.terminals[0].constructor.prototype.write = realWrite;
    }
  } finally {
    await act(async () => root.unmount());
    host.remove();
    window.localStorage.removeItem('mixdog.desktop-terminal-view.v1');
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

test('switching tabs in SessionTerminalTabs releases the inactive tab xterm and restores it from replay on switch back', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;
  const desktop = installFakeDesktop();
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    await act(async () => {
      root.render(React.createElement(SessionTerminalTabs, { sessionId: 'tab-mem', cwd: 'C:/proj', active: true }));
    });
    await flush();

    const tab1Id = getSessionTerminalTabs('tab-mem').activeId;
    assert.equal(xtermState.terminals.length, 1);
    const tab1First = xtermState.terminals[0];
    desktop.emitOutput(tab1Id, 'tab1-output\r\n');
    await flush();
    assert.equal(tab1First.writes.join(''), 'tab1-output\r\n');

    // Opening tab 2 unmounts tab 1's xterm without disposing tab 1's PTY.
    let tab2;
    await act(async () => {
      tab2 = openSessionTerminalTab('tab-mem', '', 'C:/proj');
    });
    await flush();

    assert.equal(tab1First.disposed, true, 'inactive tab xterm must be released on tab switch');
    assert.deepEqual(desktop.disposed, []);
    assert.equal(xtermState.terminals.length, 2);
    const tab2Term = xtermState.terminals[1];
    assert.equal(tab2Term.disposed, false);
    desktop.emitOutput(tab2.id, 'tab2-output\r\n');
    await flush();
    assert.equal(tab2Term.writes.join(''), 'tab2-output\r\n');

    // Switching back to tab 1 disposes tab 2's xterm and restores tab 1's output from replay.
    await act(async () => {
      selectSessionTerminalTab('tab-mem', tab1Id);
    });
    await flush();

    assert.equal(tab2Term.disposed, true);
    assert.equal(xtermState.terminals.length, 3);
    const tab1Restored = xtermState.terminals[2];
    assert.equal(tab1Restored.writes.join(''), 'tab1-output\r\n');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('unmounting TerminalPane disposes Terminal before WebglAddon to avoid synchronous DOM renderer fallback', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;
  xtermState.webgls.length = 0;
  xtermState.disposeOrder.length = 0;
  installFakeDesktop();
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    await act(async () => {
      root.render(React.createElement(TerminalPane, { terminalId: 'term-webgl-order', cwd: 'C:/proj', active: true }));
    });
    await flush();
    assert.equal(xtermState.webgls.length, 1, 'WebGL addon loaded while active');

    // Unmounting drops context-loss listener first, disposes Terminal before WebglAddon so xterm sees _isDisposed.
    xtermState.disposeOrder.length = 0;
    await act(async () => {
      root.render(null);
    });
    const contextIdx = xtermState.disposeOrder.indexOf('contextLoss.dispose');
    const termIdx = xtermState.disposeOrder.indexOf('term.dispose');
    const webglIdx = xtermState.disposeOrder.indexOf('webgl.dispose');
    assert.ok(contextIdx >= 0 && termIdx >= 0 && webglIdx >= 0, `unexpected dispose order: ${xtermState.disposeOrder}`);
    assert.ok(contextIdx < termIdx, `contextLoss must dispose before Terminal: ${xtermState.disposeOrder}`);
    assert.ok(termIdx < webglIdx, `Terminal must dispose before standalone WebglAddon: ${xtermState.disposeOrder}`);

    // Contrast: hiding while mounted (active=false) still releases WebglAddon without disposing Terminal.
    xtermState.disposeOrder.length = 0;
    await act(async () => {
      root.render(React.createElement(TerminalPane, { terminalId: 'term-webgl-hide', cwd: 'C:/proj', active: true }));
    });
    await flush();
    xtermState.disposeOrder.length = 0;
    await act(async () => {
      root.render(React.createElement(TerminalPane, { terminalId: 'term-webgl-hide', cwd: 'C:/proj', active: false }));
    });
    assert.deepEqual(xtermState.disposeOrder, ['contextLoss.dispose', 'webgl.dispose']);
  } finally {
    await act(async () => root.unmount());
    host.remove();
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

test('unmounting TerminalPane while ensure is pending and immediately remounting does not detach the reopened feed', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;
  const desktop = installFakeDesktop();
  desktop.replays.set('term-remount', 'initial\r\n');
  const resolvers = [];
  window.mixdogDesktop.termEnsure = (id) =>
    new Promise((resolve) => {
      desktop.ensured.push(id);
      resolvers.push(() => {
        desktop.attachedTabs.add(id);
        resolve({ id, replay: desktop.replays.get(id) });
      });
    });

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    // Mount 1 starts termEnsure, then unmounts before ensure resolves.
    await act(async () => {
      root.render(React.createElement(TerminalPane, { terminalId: 'term-remount', cwd: 'C:/proj', active: true }));
    });
    assert.equal(resolvers.length, 1);

    await act(async () => {
      root.render(null);
    });

    // Mount 2 immediately remounts before Mount 1's ensure resolves.
    await act(async () => {
      root.render(React.createElement(TerminalPane, { terminalId: 'term-remount', cwd: 'C:/proj', active: true }));
    });
    assert.equal(resolvers.length, 2);

    // Mount 2 settles and receives live output; then stale Mount 1's ensure settles late.
    resolvers[1]();
    await flush();
    const reopenedTerm = xtermState.terminals[1];
    desktop.emitOutput('term-remount', 'before-late-resolve\r\n');
    await flush();
    assert.equal(reopenedTerm.writes.join(''), 'initial\r\nbefore-late-resolve\r\n');

    resolvers[0]();
    await flush();
    assert.deepEqual(desktop.detached, [], 'stale disposed mount must not detach the active reopened feed');
    assert.equal(desktop.attachedTabs.has('term-remount'), true);

    desktop.emitOutput('term-remount', 'after-late-resolve\r\n');
    await flush();
    assert.equal(reopenedTerm.writes.join(''), 'initial\r\nbefore-late-resolve\r\nafter-late-resolve\r\n');

    // Unmounting the reopened mount detaches the feed once.
    await act(async () => {
      root.render(null);
    });
    assert.deepEqual(desktop.detached, ['term-remount']);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('stale ensure resolving while an unbound replacement mount is pending still detaches if the replacement fails and unmounts', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;
  const desktop = installFakeDesktop();
  desktop.replays.set('term-orphan-ensure', 'initial\r\n');
  const pending = [];
  window.mixdogDesktop.termEnsure = (id) =>
    new Promise((resolve, reject) => {
      desktop.ensured.push(id);
      pending.push({
        resolve: () => {
          desktop.attachedTabs.add(id);
          resolve({ id, replay: desktop.replays.get(id) });
        },
        reject: (err) => reject(err),
      });
    });

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    // Mount 1 starts termEnsure and unmounts before it settles.
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, { terminalId: 'term-orphan-ensure', cwd: 'C:/proj', active: true })
      );
    });
    assert.equal(pending.length, 1);

    await act(async () => {
      root.render(null);
    });

    // Mount 2 mounts immediately (view.id is still null while its ensure is in flight).
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, { terminalId: 'term-orphan-ensure', cwd: 'C:/proj', active: true })
      );
    });
    assert.equal(pending.length, 2);

    // Mount 1's stale ensure settles FIRST while Mount 2 is actively binding: ownership transfers to Mount 2.
    pending[0].resolve();
    await flush();
    assert.deepEqual(desktop.detached, [], 'active replacement holds handoff ownership while binding');

    // When Mount 2's ensure fails, Mount 2 immediately releases the handed-off PTY without leaving it orphaned.
    pending[1].reject(new Error('replacement ensure failed'));
    await flush();
    assert.deepEqual(
      desktop.detached,
      ['term-orphan-ensure'],
      'failed unbound replacement must immediately detach the handed-off PTY'
    );
    await act(async () => {
      root.render(null);
    });

    assert.equal(
      desktop.attachedTabs.has('term-orphan-ensure'),
      false,
      'live PTY feed must not remain attached without a reader'
    );
    assert.deepEqual(desktop.disposed, []);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('stale prewarm resolving while an unbound replacement mount is pending still detaches when the replacement fails or unmounts', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;
  const desktop = installFakeDesktop();
  desktop.replays.set('term-orphan-prewarm', 'warm\r\n');

  let resolvePrewarm;
  window.mixdogDesktop.termAttach = (id) =>
    new Promise((resolve) => {
      resolvePrewarm = () => {
        desktop.attachedTabs.add(id);
        resolve({ id, replay: desktop.replays.get(id) });
      };
    });
  let rejectReplacement;
  window.mixdogDesktop.termEnsure = (id) =>
    new Promise((_resolve, reject) => {
      desktop.ensured.push(id);
      rejectReplacement = () => reject(new Error('replacement ensure failed'));
    });

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    // Prewarm starts attaching view1; Mount 1 adopts view1 and unmounts before prewarm settles.
    const warmPromise = prewarmTerminal('term-orphan-prewarm');
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, { terminalId: 'term-orphan-prewarm', cwd: 'C:/proj', active: true })
      );
    });
    await act(async () => {
      root.render(null);
    });

    // Replacement Mount 2 mounts with an unbound view2 (view2.id === null) while its ensure is in flight.
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, { terminalId: 'term-orphan-prewarm', cwd: 'C:/proj', active: true })
      );
    });

    // Stale prewarm settles while Mount 2 is actively binding -> hands off to Mount 2 instead of detaching early.
    resolvePrewarm();
    assert.equal(await warmPromise, false);
    assert.deepEqual(desktop.detached, []);

    // Replacement fails -> Mount 2 detaches the handed-off PTY immediately, and unmounting leaves no orphan.
    rejectReplacement();
    await flush();
    assert.deepEqual(desktop.detached, ['term-orphan-prewarm']);
    await act(async () => {
      root.render(null);
    });
    assert.equal(desktop.attachedTabs.has('term-orphan-prewarm'), false);
    assert.deepEqual(desktop.disposed, []);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('two overlapping termAttach calls sharing one feed promise do not unsubscribe the replacement across the bind gap', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;

  const calls = [];
  const eventListeners = new Set();
  let attachCalls = 0;
  let resolveAttach;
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
        attachCalls += 1;
        if (attachCalls === 1) {
          return new Promise((resolve) => {
            resolveAttach = () =>
              resolve({
                id: params.tabId,
                replay: 'shared-replay\r\n',
                subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 },
              });
          });
        }
        return {
          id: params.tabId,
          replay: 'shared-replay\r\n',
          subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 2 },
        };
      }
      return {};
    },
  });
  // Wrap termAttach without signal propagation to reproduce two overlapping termAttach calls sharing one feed promise.
  window.mixdogDesktop = { ...api, termAttach: (id) => api.termAttach(id) };

  const emitDelta = (tab, text, seq) => {
    const event = {
      type: 'notification',
      notification: {
        method: 'process/outputDelta',
        params: { processHandle: tab, bytesB64: Buffer.from(text).toString('base64') },
        feed: { id: `process:${tab}`, epoch: 'e1', seq },
      },
    };
    for (const listener of [...eventListeners]) listener(event);
  };

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    // Stale warm-up #1 starts termAttach on view1, then a mount adopts and immediately unmounts view1.
    const staleWarm = prewarmTerminal('term-shared-attach');
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, {
          terminalId: 'term-shared-attach',
          cwd: 'C:/proj',
          active: false,
          attachOnly: true,
        })
      );
    });
    await act(async () => {
      root.render(null);
    });

    // Replacement warm-up #2 starts termAttach on view2 while the single underlying terminal/attach RPC is in flight.
    const replacementWarm = prewarmTerminal('term-shared-attach');
    assert.equal(
      calls.filter((c) => c.method === 'terminal/attach').length,
      1,
      'both termAttach calls share one underlying feed attach promise'
    );

    // Resolve the single shared attach promise: both API tokens release before either view resumes.
    resolveAttach();
    const [staleOk, replacementOk] = await Promise.all([staleWarm, replacementWarm]);
    assert.equal(staleOk, false);
    assert.equal(replacementOk, true);
    assert.equal(
      calls.filter((c) => c.method === 'feed/unsubscribe').length,
      0,
      'stale warm-up must not unsubscribe the replacement across the token-release/bind gap'
    );

    // Replacement view2 is bound and still receives live PTY output.
    const replacementTerm = xtermState.terminals.at(-1);
    emitDelta('term-shared-attach', 'live-after-handoff\r\n', 2);
    await flush();
    assert.equal(replacementTerm.writes.join(''), 'shared-replay\r\nlive-after-handoff\r\n');

    // Mounting and unmounting view2 cleanly detaches once.
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, {
          terminalId: 'term-shared-attach',
          cwd: 'C:/proj',
          active: true,
          attachOnly: true,
        })
      );
    });
    await flush();
    await act(async () => {
      root.render(null);
    });
    assert.equal(calls.filter((c) => c.method === 'feed/unsubscribe').length, 1);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('unmounting the last replacement while its own termEnsure is stalled detaches immediately without waiting for timeout', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;

  const calls = [];
  let ensureCount = 0;
  const api = createTerminalApi(
    {
      connection: {
        onEvent: () => () => {},
        onReplaced: () => () => {},
        onStoreChange: () => () => {},
        notify: () => {},
        whenSynced: async () => undefined,
        snapshot: () => ({ status: 'ready', entries: [] }),
        protocolClient: () => ({ store: { section: () => undefined } }),
      },
      call: async (method, params) => {
        calls.push({ method, params });
        if (method === 'terminal/ensure') {
          ensureCount += 1;
          if (ensureCount === 1) return { id: params.tabId, replay: 'm1\r\n' };
          // Replacement mount's termEnsure stalls indefinitely.
          return new Promise(() => {});
        }
        if (method === 'terminal/attach') {
          return {
            id: params.tabId,
            replay: 'm1\r\n',
            subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 },
          };
        }
        return {};
      },
    },
    { deferredDetachTimeoutMs: 10_000 }
  );
  window.mixdogDesktop = api;

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    // Outgoing consumer attaches the live feed first.
    await api.termEnsure('term-unmount-immediate', null, null);
    assert.equal(ensureCount, 1);

    // Replacement TerminalPane mounts; its own termEnsure stalls indefinitely.
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, { terminalId: 'term-unmount-immediate', cwd: 'C:/proj', active: true })
      );
    });
    assert.equal(ensureCount, 2);

    // Outgoing consumer detaches while the replacement's termEnsure is in flight -> deferred instead of immediate.
    api.termDetach('term-unmount-immediate');
    assert.equal(calls.filter((c) => c.method === 'feed/unsubscribe').length, 0);

    // Unmounting the last replacement must drop its own inflight token via AbortSignal and detach IMMEDIATELY (0ms, not 10s).
    await act(async () => {
      root.render(null);
    });
    assert.deepEqual(
      calls.filter((c) => c.method === 'feed/unsubscribe').map((c) => c.params),
      [{ feedId: 'process:term-unmount-immediate' }],
      'unmounting the last replacement must detach immediately instead of waiting for deferredDetachTimeoutMs'
    );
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

test('unmounting the last unbound view while its feed attach is stalled unwants and detaches the feed before reconnect', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;

  const calls = [];
  const replaced = new Set();
  let resolveStalledAttach;
  const api = createTerminalApi({
    connection: {
      onEvent: () => () => {},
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
      if (method === 'terminal/ensure') {
        return { id: params.tabId, replay: 'initial\r\n' };
      }
      if (method === 'terminal/attach') {
        return new Promise((resolve) => {
          resolveStalledAttach = () =>
            resolve({
              id: params.tabId,
              replay: 'initial\r\n',
              subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 },
            });
        });
      }
      return {};
    },
  });
  window.mixdogDesktop = api;

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    // First mount resolves terminal/ensure (marking the tab wanted) and stalls in terminal/attach while view.id is still null.
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, { terminalId: 'term-unbound-stalled', cwd: 'C:/proj', active: true })
      );
    });
    await flush();
    assert.equal(typeof resolveStalledAttach, 'function', 'mount reached terminal/attach');

    // Unmount the sole unbound view -> must immediately unwant and detach the feed.
    await act(async () => {
      root.render(null);
    });
    assert.deepEqual(
      calls.filter((c) => c.method === 'feed/unsubscribe').map((c) => c.params),
      [{ feedId: 'process:term-unbound-stalled' }],
      'unmounting the last unbound view must detach its stalled attach immediately'
    );

    // Link replacement must NOT reattach the hidden tab.
    calls.length = 0;
    for (const listener of replaced) listener();
    await flush();
    assert.deepEqual(calls, [], 'unmounted unbound tab must not remain wanted across reconnect');

    // Even if the stalled attach settles late, it does not resurrect the tab.
    resolveStalledAttach();
    await flush();
    assert.equal(calls.filter((c) => c.method === 'terminal/attach').length, 0);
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

test('unmounting the sole unbound pane after a background relink succeeded detaches and unsubscribes the recovered feed', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;
  const terminalId = 'term-sole-unbound-relink-unmount';

  const calls = [];
  const replaced = new Set();
  let attachCount = 0;
  let resolveFirstAttachStarted;
  const firstAttachStarted = new Promise((resolve) => {
    resolveFirstAttachStarted = resolve;
  });
  const api = createTerminalApi({
    connection: {
      onEvent: () => () => {},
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
          return new Promise(() => {});
        }
        return {
          id: params.tabId,
          replay: 'recovered-snap',
          terminal: { core: 'run-1', incarnation: 1 },
          subscription: { mode: 'snapshot', epoch: 'e2', startSeq: 1 },
        };
      }
      return {};
    },
  });
  window.mixdogDesktop = api;

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    // 1. Mount sole pane -> original attach #1 stays pending, view.id is still null.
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

    // 2. Link replaces -> relink attach #2 succeeds and marks feed attached while view.id is still null.
    for (const listener of replaced) listener();
    await flush();
    assert.equal(attachCount, 2);
    assert.equal(api.isTerminalAttached(terminalId), true);

    // 3. Sole unbound pane unmounts -> abort must detach the unclaimed recovered feed and send feed/unsubscribe.
    calls.length = 0;
    await act(async () => {
      root.render(null);
    });
    await flush();

    assert.equal(api.isTerminalAttached(terminalId), false, 'unmounting sole unbound pane must detach relinked feed');
    assert.deepEqual(
      calls.map((c) => [c.method, c.params]),
      [['feed/unsubscribe', { feedId: `process:${terminalId}` }]],
      'unmounting sole unbound pane must unsubscribe recovered server feed'
    );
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

test('switching terminal tabs on phone releases size-owner before deleting terminalViews entry on unmount', async () => {
  xtermState.terminals.length = 0;
  xtermState.fits.length = 0;

  const originalNavigator = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  const originalWidth = Object.getOwnPropertyDescriptor(window, 'innerWidth');
  const actions = [];

  Object.defineProperty(globalThis, 'navigator', {
    value: {
      userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 Mobile/15E148',
      platform: 'iPhone',
      maxTouchPoints: 5,
    },
    configurable: true,
  });
  Object.defineProperty(window, 'innerWidth', {
    value: 390,
    configurable: true,
  });

  window.mixdogDesktop = {
    remoteTermSizeOwner: true,
    termEnsure: async (id) => ({ id: id ?? 'tab-1', replay: '' }),
    termAttach: async (id) => ({ id, replay: '' }),
    termResize: (id, cols, rows, owner) => {
      actions.push({ type: 'resize', id, cols, rows, owner });
    },
    termDetach: (id) => {
      actions.push({ type: 'detach', id });
    },
    termDispose: async () => {},
    termAcknowledge: () => {},
    subscribeTermData: () => () => {},
    subscribeTermExit: () => () => {},
    subscribeTermSizeOwner: () => () => {},
    subscribeTermCommands: () => () => {},
  };

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    // 1. Mount active phone TerminalPane for tab-1 and wait for termEnsure to bind view.id.
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, {
          key: 'phone-tab-1',
          terminalId: 'phone-tab-1',
          cwd: 'C:/proj',
          active: true,
          attachOnly: false,
        })
      );
    });
    await flush();

    // 2. Switch to another terminal tab so phone-tab-1 unmounts directly.
    actions.length = 0;
    await act(async () => {
      root.render(
        React.createElement(TerminalPane, {
          key: 'phone-tab-2',
          terminalId: 'phone-tab-2',
          cwd: 'C:/proj',
          active: true,
          attachOnly: false,
        })
      );
    });
    await flush();

    const releaseIdx = actions.findIndex(
      (a) => a.type === 'resize' && a.id === 'phone-tab-1' && a.cols === 0 && a.rows === 0 && a.owner === true
    );
    const detachIdx = actions.findIndex((a) => a.type === 'detach' && a.id === 'phone-tab-1');
    assert.ok(
      releaseIdx >= 0,
      `expected phone size-owner release on tab switch unmount, saw ${JSON.stringify(actions)}`
    );
    assert.ok(detachIdx >= 0, `expected termDetach on tab switch unmount, saw ${JSON.stringify(actions)}`);
    assert.ok(
      releaseIdx < detachIdx,
      `size-owner release (${releaseIdx}) must run before view release/detach (${detachIdx})`
    );
  } finally {
    await act(async () => root.unmount());
    host.remove();
    if (originalNavigator) Object.defineProperty(globalThis, 'navigator', originalNavigator);
    else delete globalThis.navigator;
    if (originalWidth) Object.defineProperty(window, 'innerWidth', originalWidth);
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

test('a new terminal the user opened takes focus once its loading cover lifts, not while hidden', async () => {
  const { clearTerminalFocusRequest, requestTerminalFocus } = await import('./terminal-command-request.ts');
  const { ReadyTerminalPane } = await import('./app-shell-components.tsx');
  clearTerminalFocusRequest();
  xtermState.terminals.length = 0;
  installFakeDesktop();
  const ensure = window.mixdogDesktop.termEnsure;
  let release = () => {};
  const shellReady = new Promise((resolve) => {
    release = resolve;
  });
  window.mixdogDesktop.termEnsure = async (id) => {
    await shellReady;
    return ensure(id);
  };
  // "Create New Terminal" outside a session: a fresh terminal tab behind the loading cover.
  const id = 'terminal:new-tab-focus';
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const gate = () => host.querySelector('.pane-surface-gate');
  // Every focus records whether the cover was still up at that moment.
  const { Terminal } = await import('@xterm/xterm');
  const focus = Terminal.prototype.focus;
  const focusedUnder = [];
  Terminal.prototype.focus = function recordFocus() {
    focusedUnder.push(gate()?.dataset.ready);
    focus.call(this);
  };
  try {
    requestTerminalFocus('', id);
    await act(async () => {
      root.render(React.createElement(ReadyTerminalPane, { terminalId: id, cwd: 'C:/proj', active: true }));
    });
    await flush();
    const term = xtermState.terminals.at(-1);
    assert.ok(term);
    release();
    await untilTrue(() => term.focusCalls === 1, 'the shown terminal takes the requested focus');
    assert.deepEqual(focusedUnder, ['true'], 'focus waits for the loading cover to lift');
  } finally {
    Terminal.prototype.focus = focus;
    clearTerminalFocusRequest();
    await act(async () => root.unmount());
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

test('Ctrl+F in the terminal opens find over its output instead of reaching the shell; Esc closes it back to the terminal', async () => {
  xtermState.terminals.length = 0;
  xtermState.searches.length = 0;
  installFakeDesktop();
  const pane = await mountPane({ terminalId: 'find-tab' });
  try {
    const xterm = pane.host.querySelector('.xterm');
    let reachedShell = false;
    xterm.addEventListener('keydown', () => {
      reachedShell = true;
    });
    await act(async () => keydown(xterm, 'f', { ctrlKey: true }));
    assert.equal(reachedShell, false, 'the shell never sees Ctrl+F');
    const input = pane.host.querySelector('.terminal-find input');
    assert.ok(input, 'the find bar opens');
    assert.equal(document.activeElement, input);
    // React reads a changed field on keyup where the DOM it loaded with had no input event.
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input, 'error');
    await act(async () => {
      input.dispatchEvent(new window.Event('input', { bubbles: true }));
      input.dispatchEvent(new window.KeyboardEvent('keyup', { key: 'r', bubbles: true }));
    });
    const search = xtermState.searches.at(-1);
    const [kind, query, options] = search.calls.at(-1);
    assert.deepEqual(
      [kind, query, options.incremental, options.caseSensitive, options.regex],
      ['next', 'error', true, false, false]
    );
    assert.ok(options.decorations, 'every match is highlighted');
    await act(async () => search.emitResults(1, 4));
    assert.equal(pane.host.querySelector('.terminal-find-count').textContent, '2 of 4');
    const focusBefore = pane.term.focusCalls;
    await act(async () => keydown(input, 'Escape'));
    assert.equal(pane.host.querySelector('.terminal-find'), null);
    assert.deepEqual(search.calls.at(-1), ['clear']);
    assert.equal(pane.term.focusCalls, focusBefore + 1, 'the terminal takes the keyboard back');
  } finally {
    await pane.unmount();
  }
});

test('files dragged over the terminal show the drop zone and paste their paths; files with no path are refused', async () => {
  xtermState.terminals.length = 0;
  installFakeDesktop();
  const pane = await mountPane({ terminalId: 'drop-tab' });
  try {
    const surface = pane.host.querySelector('.dock-terminal-surface');
    const drag = async (type, { types = [], items = [], data = {} } = {}) => {
      const event = new window.Event(type, { bubbles: true, cancelable: true });
      const dataTransfer = { types, items, files: [], getData: (key) => data[key] ?? '', dropEffect: '' };
      Object.assign(event, { dataTransfer, relatedTarget: null });
      await act(async () => surface.dispatchEvent(event));
      return event;
    };

    const files = await drag('dragover', { types: ['Files'] });
    assert.equal(files.defaultPrevented, true);
    assert.equal(files.dataTransfer.dropEffect, 'copy');
    assert.equal(surface.classList.contains('mx-drop-zone'), true);
    // The drag leaving the window clears the zone.
    await act(async () => window.dispatchEvent(Object.assign(new window.Event('dragleave'), { relatedTarget: null })));
    assert.equal(surface.classList.contains('mx-drop-zone'), false);

    const pathless = await drag('dragover', { items: [{ kind: 'file', type: 'image/png' }] });
    assert.equal(pathless.defaultPrevented, false, 'a file with no path has nothing to paste');
    assert.equal(pathless.dataTransfer.dropEffect, 'none');
    assert.equal(surface.hasAttribute('data-drag-invalid'), true);
    assert.equal(surface.classList.contains('mx-drop-zone'), false);
    await drag('dragleave');

    const text = await drag('dragover', { types: ['text/plain'] });
    assert.equal(text.defaultPrevented, false);
    assert.equal(text.dataTransfer.dropEffect, '', 'a drag with no files is left alone');
    assert.equal(surface.hasAttribute('data-drag-invalid'), false);

    const paths = { types: ['application/x-mixdog-folder-paths'] };
    await drag('dragover', paths);
    await drag('drop', {
      ...paths,
      data: { 'application/x-mixdog-folder-paths': JSON.stringify(['C:/proj/a b.txt']) },
    });
    assert.ok(
      xtermState.terminals.some((term) => term.writes.includes('"C:/proj/a b.txt"')),
      'the dropped path is pasted as before'
    );
    assert.equal(surface.classList.contains('mx-drop-zone'), false);
  } finally {
    await pane.unmount();
  }
});

function bufferLine(text) {
  return {
    length: text.length,
    getCell: (x) => ({ getWidth: () => 1, getChars: () => text[x] ?? '' }),
    translateToString: () => text,
  };
}

test('Ctrl+click opens a URL in the dock browser and a path:line:col in the editor; a right-click offers open and copy', async () => {
  const { registerTerminalPathOpener } = await import('./terminal-links.ts');
  const { onBrowserPageRevealRequested } = await import('./browser-page-request.ts');
  xtermState.terminals.length = 0;
  installFakeDesktop();
  const sid = 'links-sess';
  const opened = [];
  const pages = [];
  const stopOpener = registerTerminalPathOpener(sid, (request) => opened.push(request));
  const stopPages = onBrowserPageRevealRequested((request) => pages.push(request));
  const pane = await mountPane({ terminalId: `session-terminal:${sid}` });
  try {
    // The relative hit is not linked: the tab's starting folder (C:/proj) is not known to be the shell's.
    const text = 'C:/proj/src/a.ts:42:5 src/b.ts:1 http://localhost:5173/';
    pane.term.buffer.active.getLine = (index) => (index === 0 ? bufferLine(text) : null);
    let links = [];
    pane.term.linkProviders.at(-1).provideLinks(1, (found) => {
      links = found ?? [];
    });
    assert.deepEqual(
      links.map((link) => [link.text, link.range.start.x, link.range.end.x]),
      [
        ['C:/proj/src/a.ts:42:5', 1, 21],
        ['http://localhost:5173/', 34, 55],
      ]
    );
    const [path, url] = links;
    path.activate(new window.MouseEvent('click'), path.text);
    assert.deepEqual(opened, [], 'a plain click stays the terminal’s');
    path.activate(new window.MouseEvent('click', { ctrlKey: true }), path.text);
    assert.deepEqual(opened, [{ path: 'C:/proj/src/a.ts', line: 42, column: 5 }]);
    url.activate(new window.MouseEvent('click', { ctrlKey: true }), url.text);
    await flush();
    assert.deepEqual(pages, [{ sessionId: sid, url: 'http://localhost:5173/' }]);

    await act(async () => path.hover(new window.MouseEvent('mousemove', { clientX: 10, clientY: 10 }), path.text));
    assert.equal(pane.host.querySelector('.terminal-link-hint')?.textContent, 'Open in editor (Ctrl+click)');
    await act(async () =>
      pane.host
        .querySelector('.xterm')
        .dispatchEvent(
          new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 10, clientY: 10 })
        )
    );
    assert.deepEqual(
      [...document.querySelectorAll('[role="menuitem"]')].map((item) => item.textContent),
      ['Open in editor', 'Copy path']
    );
  } finally {
    stopOpener();
    stopPages();
    await pane.unmount();
  }
});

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

test('a pane asks for its shell at the grid it shows: a utility tab and a session tab, on the desktop and on the phone', async (t) => {
  showPaneAt(t, { cols: 112, rows: 31 });
  const desktop = recordEnsures();
  for (const terminalId of ['term_sized_utility', 'session-terminal:sized:2'])
    await (await mountPane({ terminalId })).unmount();

  const originalNavigator = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  const originalWidth = Object.getOwnPropertyDescriptor(window, 'innerWidth');
  Object.defineProperty(globalThis, 'navigator', {
    value: {
      userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 Mobile/15E148',
      platform: 'iPhone',
      maxTouchPoints: 5,
    },
    configurable: true,
  });
  Object.defineProperty(window, 'innerWidth', { value: 390, configurable: true });
  try {
    xtermState.proposedGrid = { cols: 44, rows: 16 };
    const phone = recordEnsures();
    window.mixdogDesktop.remoteTermSizeOwner = true;
    for (const terminalId of ['term_sized_phone', 'session-terminal:sized:3'])
      await (await mountPane({ terminalId })).unmount();
    assert.deepEqual(desktop.asked, [
      { id: 'term_sized_utility', size: { cols: 112, rows: 31 } },
      { id: 'session-terminal:sized:2', size: { cols: 112, rows: 31 } },
    ]);
    assert.deepEqual(phone.asked, [
      { id: 'term_sized_phone', size: { cols: 44, rows: 16 } },
      { id: 'session-terminal:sized:3', size: { cols: 44, rows: 16 } },
    ]);
  } finally {
    if (originalNavigator) Object.defineProperty(globalThis, 'navigator', originalNavigator);
    else delete globalThis.navigator;
    if (originalWidth) Object.defineProperty(window, 'innerWidth', originalWidth);
  }
});

test('a pane with no grid to measure asks for its shell at once with no size', async (t) => {
  const rect = showPaneAt(t, { cols: 72, rows: 19 });
  const { asked } = recordEnsures();
  const open = async (props) => {
    const host = document.createElement('div');
    document.body.append(host);
    const root = createRoot(host);
    await act(async () => root.render(React.createElement(TerminalPane, { cwd: 'C:/proj', active: true, ...props })));
    const at = asked.at(-1);
    await act(async () => root.unmount());
    host.remove();
    return at;
  };
  assert.deepEqual(await open({ terminalId: 'term_measured' }), { id: 'term_measured', size: { cols: 72, rows: 19 } });
  rect.current = { width: 0, height: 0 };
  assert.deepEqual(await open({ terminalId: 'term_empty_box' }), { id: 'term_empty_box', size: null });
  rect.current = { width: 640, height: 320 };
  assert.deepEqual(await open({ terminalId: 'term_hidden', active: false }), { id: 'term_hidden', size: null });
  document.body.dataset.parked = 'true';
  try {
    assert.deepEqual(await open({ terminalId: 'term_parked' }), { id: 'term_parked', size: null });
  } finally {
    delete document.body.dataset.parked;
  }
  Object.defineProperty(document, 'fonts', {
    value: { check: () => false, load: () => Promise.resolve([]) },
    configurable: true,
  });
  try {
    assert.deepEqual(await open({ terminalId: 'term_fallback_face' }), { id: 'term_fallback_face', size: null });
  } finally {
    delete document.fonts;
  }
  xtermState.proposedGrid = undefined;
  assert.deepEqual(await open({ terminalId: 'term_no_cells' }), { id: 'term_no_cells', size: null });
});

test('a shell the ensure started has its first output parsed at its spawn grid, never at a viewport saved under the id', async (t) => {
  showPaneAt(t, { cols: 44, rows: 16 });
  // Another window restored the same tab id and saved its 80x24 viewport.
  saveViewport(t, 'term_spawned_here', 80, 24);
  const seen = await recordWrites(t);
  recordEnsures((id) => ({ id, replay: 'PS C:\\proj> ', spawned: true, replayGrids: [{ at: 0, cols: 44, rows: 16 }] }));
  const pane = await mountPane({ terminalId: 'term_spawned_here' });
  try {
    assert.deepEqual(seen, [{ data: 'PS C:\\proj> ', cols: 44, rows: 16 }]);
    const saved = JSON.parse(window.localStorage.getItem(VIEW_STATES) || '{}').term_spawned_here;
    assert.ok(
      !saved || (saved.cols === 44 && saved.rows === 16),
      `the other window's viewport is gone: ${JSON.stringify(saved)}`
    );
  } finally {
    await pane.unmount();
  }
});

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

test('a core that names no replay grids leaves the replay to the saved viewport, as before', async (t) => {
  showPaneAt(t, { cols: 44, rows: 16 });
  saveViewport(t, 'term_old_core', 80, 24);
  const seen = await recordWrites(t);
  recordEnsures((id) => ({ id, replay: 'PS C:\\proj> ' }));
  const pane = await mountPane({ terminalId: 'term_old_core' });
  try {
    assert.deepEqual(seen, [{ data: 'PS C:\\proj> ', cols: 80, rows: 24 }]);
  } finally {
    await pane.unmount();
  }
});

test('no fit and no followed grid resizes xterm while a replay is parsed; both land once it is', async (t) => {
  showPaneAt(t, { cols: 44, rows: 16 });
  const { Terminal } = await import('@xterm/xterm');
  const write = Terminal.prototype.write;
  let parsed = null;
  t.mock.method(Terminal.prototype, 'write', function parseLater(data, callback) {
    if (!String(data)) return write.call(this, data, callback);
    write.call(this, data);
    parsed = callback;
  });
  const id = 'term_replay_hold';
  const { desktop } = recordEnsures(() => ({
    id,
    replay: 'scrollback',
    spawned: false,
    replayGrids: [{ at: 0, cols: 80, rows: 24 }],
  }));
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const render = (active) =>
    act(async () => root.render(React.createElement(TerminalPane, { terminalId: id, cwd: 'C:/proj', active })));
  try {
    await render(true);
    await flush();
    assert.ok(parsed, 'the replay is being parsed');
    const term = xtermState.terminals.at(-1);
    const resizes = [];
    const resize = term.resize;
    term.resize = function recordResize(cols, rows) {
      resizes.push([cols, rows]);
      resize.call(this, cols, rows);
    };
    const fit = xtermState.fits.at(-1);
    let fits = 0;
    fit.fit = () => {
      fits += 1;
    };
    assert.ok(desktop.sizeOwnerListeners.size > 0, 'the pane follows size owners');
    await act(async () => {
      for (const listener of [...desktop.sizeOwnerListeners]) listener({ id, cols: 50, rows: 20, own: false });
    });
    await render(false);
    await render(true);
    await flush();
    assert.deepEqual({ resizes, fits }, { resizes: [], fits: 0 }, 'nothing resized xterm under the replay');
    await act(async () => parsed());
    await untilTrue(() => term.cols === 50 && term.rows === 20, 'the followed grid lands once the replay is parsed');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

/** `recordWrites`, and while `held.on` xterm parses nothing written until `held.release()`. */
async function recordHeldWrites(t) {
  const { Terminal } = await import('@xterm/xterm');
  const write = Terminal.prototype.write;
  const seen = [];
  const held = {
    on: false,
    parse: [],
    release() {
      held.on = false;
      for (const parsed of held.parse.splice(0)) parsed?.();
    },
  };
  t.mock.method(Terminal.prototype, 'write', function recordGrid(data, callback) {
    if (String(data)) seen.push({ data: String(data), cols: this.cols, rows: this.rows });
    if (!held.on || !String(data)) return write.call(this, data, callback);
    write.call(this, data);
    held.parse.push(callback);
  });
  return { seen, held };
}

test('a grid claimed while a replay is parsed is taken before the first output after it, on an attach and on a redraw', async (t) => {
  showPaneAt(t, { cols: 44, rows: 16 });
  const { seen, held } = await recordHeldWrites(t);
  const id = 'term_follow_handoff';
  const { desktop } = recordEnsures(() => ({
    id,
    replay: 'screen',
    spawned: false,
    replayGrids: [{ at: 0, cols: 80, rows: 24 }],
  }));
  desktop.attachedTabs.add(id);
  const claim = (cols, rows) =>
    act(async () => {
      for (const listener of [...desktop.sizeOwnerListeners]) listener({ id, cols, rows, own: false });
    });
  held.on = true;
  const pane = await mountPane({ terminalId: id });
  try {
    assert.deepEqual(seen, [{ data: 'screen', cols: 80, rows: 24 }]);
    await act(async () => desktop.emitOutput(id, 'live'));
    await claim(50, 20);
    await act(async () => held.release());
    assert.deepEqual(seen.slice(1), [{ data: 'live', cols: 50, rows: 20 }], "the phone's redraw is parsed at its grid");

    // A redraw after a lost link: each part at its grid, then the grid claimed meanwhile before the output after it.
    seen.length = 0;
    held.on = true;
    await act(async () => {
      for (const listener of [...desktop.dataListeners])
        listener({
          id,
          data: 'WIDEnarrow',
          reset: true,
          replayGrids: [
            { at: 0, cols: 120, rows: 30 },
            { at: 4, cols: 60, rows: 18 },
          ],
        });
    });
    await act(async () => desktop.emitOutput(id, 'after'));
    await claim(70, 22);
    await act(async () => held.release());
    assert.deepEqual(seen, [
      { data: 'WIDE', cols: 120, rows: 30 },
      { data: 'narrow', cols: 60, rows: 18 },
      { data: 'after', cols: 70, rows: 22 },
    ]);
  } finally {
    await pane.unmount();
  }
});

test('a warmed-up shell with no output yet has its first output parsed at its grid', async (t) => {
  const seen = await recordWrites(t);
  const desktop = installFakeDesktop();
  const id = 'term_warm_quiet';
  window.mixdogDesktop.termAttach = async (tabId) => {
    desktop.attachedTabs.add(tabId);
    return { id: tabId, replay: '', replayGrids: [{ at: 0, cols: 44, rows: 16 }] };
  };
  try {
    assert.equal(await prewarmTerminal(id), true);
    await act(async () => desktop.emitOutput(id, 'PS C:\\proj> '));
    assert.deepEqual(seen, [{ data: 'PS C:\\proj> ', cols: 44, rows: 16 }]);
  } finally {
    await disposeTerminalPane(id);
  }
});

test("a shell the open started under the id a warm-up attached is drawn from its own replay, not left under the exited shell's screen", async (t) => {
  showPaneAt(t, { cols: 44, rows: 16 });
  installFakeDesktop();
  const id = 'term_warm_respawned';
  // A phone's shim: no feed generations to tell the shells apart.
  window.mixdogDesktop.termAttach = async (tabId) => ({ id: tabId, replay: 'exited shell screen' });
  window.mixdogDesktop.termEnsure = async (tabId) => ({
    id: tabId,
    replay: 'PS C:\\proj> ',
    spawned: true,
    replayGrids: [{ at: 0, cols: 44, rows: 16 }],
  });
  assert.equal(await prewarmTerminal(id), true);
  const seen = await recordWrites(t);
  const pane = await mountPane({ terminalId: id });
  try {
    assert.deepEqual(pane.term.writes, ['PS C:\\proj> '], 'the screen is the new shell alone');
    assert.deepEqual(seen, [{ data: 'PS C:\\proj> ', cols: 44, rows: 16 }]);
  } finally {
    await pane.unmount();
    await disposeTerminalPane(id);
  }
});

test("with a core that names no grids, a new pane parses a running shell's replay at the grid xterm had, as before", async (t) => {
  showPaneAt(t, { cols: 44, rows: 16 });
  const seen = await recordWrites(t);
  recordEnsures((id) => ({ id, replay: 'an 80-column reply' }));
  const pane = await mountPane({ terminalId: 'term_old_core_join' });
  try {
    assert.deepEqual(seen, [{ data: 'an 80-column reply', cols: 80, rows: 24 }]);
  } finally {
    await pane.unmount();
  }
});

test('an ensure that started the shell after its pane closed leaves the viewport another window saved under the id', async (t) => {
  showPaneAt(t, { cols: 44, rows: 16 });
  const id = 'term_late_spawn';
  let answer = () => {};
  const answered = new Promise((resolve) => {
    answer = resolve;
  });
  recordEnsures(async () => {
    await answered;
    return { id, replay: 'PS> ', spawned: true, replayGrids: [{ at: 0, cols: 44, rows: 16 }] };
  });
  const pane = await mountPane({ terminalId: id });
  await pane.unmount();
  // The window still showing the tab saves its viewport meanwhile.
  saveViewport(t, id, 60, 20);
  await act(async () => answer());
  await flush();
  const saved = JSON.parse(window.localStorage.getItem(VIEW_STATES) || '{}')[id];
  assert.deepEqual(saved && { cols: saved.cols, rows: saved.rows }, { cols: 60, rows: 20 });
});

test('the ensure carries the grid the pane had before the keypad its focus raises', async (t) => {
  showPaneAt(t, { cols: 44, rows: 16 });
  const { clearTerminalFocusRequest, requestTerminalFocus } = await import('./terminal-command-request.ts');
  const { asked } = recordEnsures();
  const { Terminal } = await import('@xterm/xterm');
  t.mock.method(Terminal.prototype, 'focus', function raiseKeypad() {
    this.focusCalls += 1;
    xtermState.proposedGrid = { cols: 44, rows: 9 };
  });
  const id = 'term_focus_keypad';
  requestTerminalFocus('', id);
  try {
    const pane = await mountPane({ terminalId: id });
    await pane.unmount();
    assert.equal(pane.term.focusCalls, 1, 'the requested focus was taken');
    assert.deepEqual(asked, [{ id, size: { cols: 44, rows: 16 } }]);
  } finally {
    clearTerminalFocusRequest();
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
