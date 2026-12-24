import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['navigator', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement'],
});

const { PANE_SPLIT_SHORTCUT, WORKSPACE_SHORTCUT_SPECS, useWorkspaceShortcuts } = await import(
  './app-workspace-shortcuts.ts'
);
const { registerMonacoChordProbe } = await import('./monaco-chord-state.ts');
const { setSessionTabMode } = await import('./session-tab-mode.ts');
const { SHORTCUT_GROUPS } = await import('./settings/capability-panels.tsx');

function Harness({ actions }) {
  useWorkspaceShortcuts(actions);
  return null;
}

const idle = () => {};
const IDLE_ACTIONS = {
  tabs: [],
  activeTabKey: '',
  navigateTab: idle,
  startTask: idle,
  startProjectlessTask: idle,
  openSettings: idle,
  toggleSidebar: idle,
  toggleDock: idle,
  togglePanel: idle,
  openQuickAccess: idle,
  openCommandPalette: idle,
  openFindInFiles: idle,
  openTabSwitcher: idle,
  focusSiblingPane: idle,
  focusVerticalPane: idle,
  navigateBack: idle,
  navigateForward: idle,
};

async function mountKeymap(t, actions = {}, nodes = []) {
  const host = document.createElement('main');
  document.body.append(host, ...nodes);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    for (const node of nodes) node.remove();
  });
  await act(async () => {
    root.render(React.createElement(Harness, { actions: { ...IDLE_ACTIONS, ...actions } }));
  });
  return { host, root };
}

test('Ctrl+T and Ctrl+` remain unclaimed', async (t) => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });

  let actionCalls = 0;
  const noop = () => {
    actionCalls += 1;
  };
  await act(async () => {
    root.render(
      React.createElement(Harness, {
        actions: {
          tabs: [],
          activeTabKey: '',
          navigateTab: noop,
          startTask: noop,
          openSettings: noop,
          toggleSidebar: noop,
          toggleDock: noop,
          togglePanel: noop,
          openQuickAccess: noop,
          openCommandPalette: noop,
          openFindInFiles: noop,
          openTabSwitcher: noop,
          focusSiblingPane: noop,
          focusVerticalPane: noop,
          navigateBack: noop,
          navigateForward: noop,
        },
      })
    );
  });

  const events = [];
  for (const key of ['t', '`']) {
    await act(async () => {
      const event = new window.KeyboardEvent('keydown', {
        key,
        ctrlKey: true,
        bubbles: true,
        cancelable: true,
      });
      events.push(event);
      window.dispatchEvent(event);
    });
  }
  assert.equal(actionCalls, 0);
  assert.deepEqual(
    events.map((event) => event.defaultPrevented),
    [false, false]
  );
});

test('with a single tab Ctrl+W and Ctrl+Q close a view that is no conversation, and else nothing, the window included', async (t) => {
  const { root } = await mountKeymap(t);
  const show = (kind) =>
    act(async () => {
      const tabs = [{ key: 'shown', title: '', selection: { kind } }];
      root.render(React.createElement(Harness, { actions: { ...IDLE_ACTIONS, tabs, activeTabKey: 'shown' } }));
    });
  let closes = 0;
  const onClose = () => {
    closes += 1;
  };
  window.addEventListener('mixdog:close-active-tab', onClose);
  t.after(() => {
    window.removeEventListener('mixdog:close-active-tab', onClose);
    setSessionTabMode('multiple');
  });
  const press = (key) => {
    const event = new window.KeyboardEvent('keydown', { key, ctrlKey: true, bubbles: true, cancelable: true });
    window.dispatchEvent(event);
    return event.defaultPrevented;
  };
  const pressed = async (kind) => {
    await show(kind);
    closes = 0;
    return [press('w'), press('q'), closes];
  };
  setSessionTabMode('single');
  for (const kind of ['session', 'new', 'project', 'studio'])
    assert.deepEqual(await pressed(kind), [true, true, 0], kind);
  for (const kind of ['file', 'diff', 'pull-request', 'browser', 'terminal'])
    assert.deepEqual(await pressed(kind), [true, true, 2], kind);
  setSessionTabMode('multiple');
  assert.deepEqual(await pressed('session'), [true, true, 2]);
});

async function mountAppKeys(t) {
  const host = document.createElement('main');
  const editor = document.createElement('div');
  editor.className = 'monaco-editor';
  const plain = document.createElement('div');
  document.body.append(host, editor, plain);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    editor.remove();
    plain.remove();
  });

  const calls = [];
  const record = (name) => () => calls.push(name);
  let sessionSearches = 0;
  const onSearch = () => {
    sessionSearches += 1;
  };
  window.addEventListener('mixdog:open-session-search', onSearch);
  t.after(() => window.removeEventListener('mixdog:open-session-search', onSearch));
  const render = (tabs) =>
    act(async () => {
      root.render(
        React.createElement(Harness, {
          actions: {
            tabs,
            activeTabKey: tabs[0]?.key ?? '',
            navigateTab: (tab) => calls.push(`tab:${tab.key}`),
            startTask: record('start'),
            openSettings: record('settings'),
            toggleSidebar: record('sidebar'),
            toggleDock: record('dock'),
            togglePanel: record('panel'),
            openQuickAccess: record('quick'),
            openCommandPalette: record('palette'),
            openFindInFiles: record('find'),
            openTabSwitcher: record('switcher'),
            focusSiblingPane: record('sibling'),
            focusVerticalPane: record('vertical'),
            navigateBack: record('back'),
            navigateForward: record('forward'),
          },
        })
      );
    });
  const press = async (target, key, code = '', shiftKey = false) => {
    const event = new window.KeyboardEvent('keydown', {
      key,
      code,
      shiftKey,
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    await act(async () => target.dispatchEvent(event));
    return event.defaultPrevented;
  };

  return { calls, render, press, plain, editor, sessionSearches: () => sessionSearches };
}

const THREE_TABS = [{ key: 'a' }, { key: 'b' }, { key: 'c' }];

test('Ctrl+F opens session search with no tab open and is left alone with tabs open', async (t) => {
  const { render, press, plain, sessionSearches } = await mountAppKeys(t);
  await render([]);
  assert.equal(await press(plain, 'f'), true);
  assert.equal(sessionSearches(), 1);

  await render(THREE_TABS);
  assert.equal(await press(plain, 'f'), false);
  assert.equal(sessionSearches(), 1);
});

test('Ctrl+K, Ctrl+digit and Ctrl+bracket shortcuts open the palette, switch tabs and walk history', async (t) => {
  const { calls, render, press, plain } = await mountAppKeys(t);
  await render(THREE_TABS);
  await press(plain, 'k');
  await press(plain, '/');
  await press(plain, '2');
  await press(plain, '9');
  assert.equal(await press(plain, '5'), false);
  await press(plain, '[', 'BracketLeft');
  await press(plain, ']', 'BracketRight');
  await press(plain, '}', 'BracketRight', true);
  assert.deepEqual(calls, ['palette', 'palette', 'tab:b', 'tab:c', 'back', 'forward', 'tab:b']);
});

test('Ctrl+B toggles the dock and Ctrl+Shift+B the sidebar', async (t) => {
  const { calls, render, press, plain } = await mountAppKeys(t);
  await render(THREE_TABS);
  await press(plain, 'b');
  await press(plain, 'B', '', true);
  assert.deepEqual(calls, ['dock', 'sidebar']);
});

test('the code editor keeps Ctrl+K, Ctrl+/ and Ctrl+] for itself', async (t) => {
  const { calls, render, press, editor } = await mountAppKeys(t);
  await render(THREE_TABS);
  assert.equal(await press(editor, 'k'), false);
  assert.equal(await press(editor, '/'), false);
  assert.equal(await press(editor, ']', 'BracketRight'), false);
  assert.deepEqual(calls, []);
});

test('a focused code editor keeps Ctrl+Arrow for word jumps and line scrolling', async (t) => {
  const host = document.createElement('main');
  const editor = document.createElement('div');
  editor.className = 'monaco-editor';
  const editorInput = document.createElement('div');
  editor.append(editorInput);
  const plain = document.createElement('div');
  document.body.append(host, editor, plain);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    editor.remove();
    plain.remove();
  });

  const navigated = [];
  const vertical = [];
  const noop = () => {};
  const tabs = [{ key: 'a' }, { key: 'b' }];
  await act(async () => {
    root.render(
      React.createElement(Harness, {
        actions: {
          tabs,
          activeTabKey: 'a',
          navigateTab: (tab) => navigated.push(tab.key),
          startTask: noop,
          openSettings: noop,
          toggleSidebar: noop,
          toggleDock: noop,
          togglePanel: noop,
          openQuickAccess: noop,
          openCommandPalette: noop,
          openFindInFiles: noop,
          openTabSwitcher: noop,
          focusSiblingPane: noop,
          focusVerticalPane: (direction) => vertical.push(direction),
          navigateBack: noop,
          navigateForward: noop,
        },
      })
    );
  });

  const press = async (target, key) => {
    const event = new window.KeyboardEvent('keydown', { key, ctrlKey: true, bubbles: true, cancelable: true });
    await act(async () => {
      target.dispatchEvent(event);
    });
    return event.defaultPrevented;
  };
  assert.equal(await press(editorInput, 'ArrowRight'), false);
  assert.equal(await press(editorInput, 'ArrowDown'), false);
  assert.deepEqual(navigated, []);
  assert.deepEqual(vertical, []);

  // Ctrl+Left/Right stays a word jump everywhere; Ctrl+PageDown crosses tabs.
  assert.equal(await press(plain, 'ArrowRight'), false);
  assert.equal(await press(plain, 'PageDown'), true);
  assert.equal(await press(plain, 'ArrowDown'), true);
  assert.deepEqual(navigated, ['b']);
  assert.deepEqual(vertical, ['down']);
});

test('Alt+Left/Right walks history except in the browser page, the terminal and, on a Mac, the code editor and text fields', async (t) => {
  const host = document.createElement('main');
  const plain = document.createElement('textarea');
  const terminal = document.createElement('div');
  terminal.className = 'xterm';
  const browser = document.createElement('div');
  browser.className = 'browser-pane';
  document.body.append(host, plain, terminal, browser);
  const root = createRoot(host);
  t.after(async () => {
    delete navigator.platform;
    await act(async () => root.unmount());
    host.remove();
    plain.remove();
    terminal.remove();
    browser.remove();
  });
  const calls = [];
  const noop = () => {};
  await act(async () => {
    root.render(
      React.createElement(Harness, {
        actions: {
          tabs: [],
          activeTabKey: '',
          navigateTab: noop,
          startTask: noop,
          openSettings: noop,
          toggleSidebar: noop,
          toggleDock: noop,
          togglePanel: noop,
          openQuickAccess: noop,
          openCommandPalette: noop,
          openFindInFiles: noop,
          openTabSwitcher: noop,
          focusSiblingPane: noop,
          focusVerticalPane: noop,
          navigateBack: () => calls.push('back'),
          navigateForward: () => calls.push('forward'),
        },
      })
    );
  });
  const press = async (target, key) => {
    const event = new window.KeyboardEvent('keydown', { key, altKey: true, bubbles: true, cancelable: true });
    await act(async () => {
      target.dispatchEvent(event);
    });
    return event.defaultPrevented;
  };
  const input = document.createElement('input');
  const checkbox = document.createElement('input');
  checkbox.type = 'checkbox';
  const editor = document.createElement('div');
  editor.className = 'monaco-editor';
  const editorInput = document.createElement('div');
  editor.append(editorInput);
  const editable = document.createElement('div');
  // jsdom lacks effective contenteditable; this checks routing, not native editing.
  Object.defineProperty(editable, 'isContentEditable', { value: true });
  host.append(input, checkbox, editor, editable);

  // Alt+Left/Right is word motion only on a Mac: there text fields and the
  // editor keep it. On Windows and Linux it navigates from every text surface;
  // the browser page and the terminal keep it everywhere.
  for (const platform of ['MacIntel', 'Win32', 'Linux x86_64']) {
    Object.defineProperty(navigator, 'platform', { configurable: true, value: platform });
    const mac = platform === 'MacIntel';
    for (const [name, target, yields] of [
      ['composer textarea', plain, mac],
      ['input', input, mac],
      ['contenteditable', editable, mac],
      ['Monaco', editorInput, mac],
      ['workspace', host, false],
      ['checkbox', checkbox, false],
      ['terminal', terminal, true],
      ['browser', browser, true],
    ]) {
      const label = `${platform}/${name}`;
      let delivered = 0;
      const onKey = () => delivered++;
      target.addEventListener('keydown', onKey);
      calls.length = 0;
      assert.equal(await press(target, 'ArrowLeft'), !yields, label);
      assert.equal(await press(target, 'ArrowRight'), !yields, label);
      assert.deepEqual(calls, yields ? [] : ['back', 'forward'], label);
      assert.equal(delivered, yields ? 2 : 0, label);
      target.removeEventListener('keydown', onKey);
    }
  }
});

/** Renders the keymap over a plain area, the browser pane, a terminal and a code editor. */
async function mountHistorySurfaces(t) {
  const composer = document.createElement('textarea');
  const surfaces = {};
  for (const [name, className] of [
    ['browser', 'browser-pane'],
    ['isolated', 'browser-isolated-view'],
    ['terminal', 'xterm'],
    ['editor', 'monaco-editor'],
  ]) {
    const surface = document.createElement('div');
    surface.className = className;
    const inner = document.createElement('div');
    surface.append(inner);
    surfaces[name] = inner;
  }
  const calls = [];
  const { host } = await mountKeymap(
    t,
    { navigateBack: () => calls.push('back'), navigateForward: () => calls.push('forward') },
    [composer, ...Object.values(surfaces).map((inner) => inner.parentElement)]
  );
  return { host, composer, surfaces, calls };
}

test('Ctrl+[ / ] walks history in the app and the composer but stays with the browser page, terminal and code editor', async (t) => {
  const { host, composer, surfaces, calls } = await mountHistorySurfaces(t);
  const press = async (target, code) => {
    const event = new window.KeyboardEvent('keydown', {
      key: code === 'BracketLeft' ? '[' : ']',
      code,
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    let delivered = false;
    target.addEventListener('keydown', () => (delivered = true), { once: true });
    await act(async () => target.dispatchEvent(event));
    return { claimed: event.defaultPrevented, delivered };
  };
  assert.deepEqual(await press(host, 'BracketLeft'), { claimed: true, delivered: false });
  assert.deepEqual(await press(composer, 'BracketRight'), { claimed: true, delivered: false });
  assert.deepEqual(calls, ['back', 'forward']);
  calls.length = 0;
  for (const [name, target] of Object.entries(surfaces)) {
    assert.deepEqual(await press(target, 'BracketLeft'), { claimed: false, delivered: true }, name);
    assert.deepEqual(await press(target, 'BracketRight'), { claimed: false, delivered: true }, name);
  }
  assert.deepEqual(calls, [], 'the browser page keeps its own back/forward');
});

test('mouse buttons 3/4 walk back/forward, including over the code editor, except over the browser page and terminal', async (t) => {
  const { host, composer, surfaces, calls } = await mountHistorySurfaces(t);
  const click = async (target, button) => {
    const event = new window.MouseEvent('mouseup', { button, bubbles: true, cancelable: true });
    await act(async () => {
      target.dispatchEvent(new window.MouseEvent('mousedown', { button, bubbles: true, cancelable: true }));
      target.dispatchEvent(event);
    });
    return event.defaultPrevented;
  };
  assert.equal(await click(host, 3), true);
  assert.equal(await click(composer, 4), true);
  assert.equal(await click(host, 0), false);
  assert.equal(await click(host, 1), false);
  assert.deepEqual(calls, ['back', 'forward']);
  calls.length = 0;
  const { editor, ...own } = surfaces;
  assert.equal(await click(editor, 3), true, 'editor');
  assert.equal(await click(editor, 4), true, 'editor');
  assert.deepEqual(calls, ['back', 'forward']);
  calls.length = 0;
  for (const [name, target] of Object.entries(own)) {
    assert.equal(await click(target, 3), false, name);
    assert.equal(await click(target, 4), false, name);
  }
  assert.deepEqual(calls, []);
});

test('a side button released without its press here, or after typing, leaves the conversation where it is', async (t) => {
  const { composer, surfaces, calls } = await mountHistorySurfaces(t);
  const mouse = (type, button) => new window.MouseEvent(type, { button, bubbles: true, cancelable: true });
  const release = async (before) => {
    const event = mouse('mouseup', 3);
    await act(async () => {
      before();
      composer.dispatchEvent(event);
    });
    return event.defaultPrevented;
  };
  const down = (button) => composer.dispatchEvent(mouse('mousedown', button));
  const typed = { key: 'Process', keyCode: 229, isComposing: true, bubbles: true };
  assert.equal(await release(() => {}), true, "Chromium's own step is cancelled all the same");
  await release(() => {
    down(3);
    composer.dispatchEvent(new window.KeyboardEvent('keydown', typed));
  });
  await release(() => {
    down(3);
    window.dispatchEvent(new window.Event('blur'));
  });
  await release(() => {
    down(3);
    const chord = { key: ']', code: 'BracketRight', ctrlKey: true, bubbles: true, cancelable: true };
    composer.dispatchEvent(new window.KeyboardEvent('keydown', chord));
  });
  assert.deepEqual(calls.splice(0), ['forward'], 'the shortcut ran, the button did not');
  const { editor: _editor, ...own } = surfaces;
  for (const surface of Object.values(own)) await release(() => surface.dispatchEvent(mouse('mousedown', 3)));
  await release(() => down(4));
  assert.deepEqual(calls, []);
  await release(() => down(3));
  assert.deepEqual(calls, ['back']);
});

test('Ctrl+Alt+N starts a task without a project; Ctrl+N is unchanged; AltGr is not claimed', async (t) => {
  const plain = document.createElement('textarea');
  const calls = [];
  await mountKeymap(
    t,
    { startTask: () => calls.push('start'), startProjectlessTask: () => calls.push('projectless') },
    [plain]
  );
  const press = async (init, altGraph = false) => {
    const event = new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
    if (altGraph) event.getModifierState = (name) => name === 'AltGraph';
    await act(async () => {
      plain.dispatchEvent(event);
    });
    return event.defaultPrevented;
  };
  assert.equal(await press({ key: 'n', code: 'KeyN', ctrlKey: true }), true);
  assert.equal(await press({ key: 'n', code: 'KeyN', ctrlKey: true, altKey: true }), true);
  // macOS: Option+N is a dead key, so only the physical code identifies it.
  assert.equal(await press({ key: 'Dead', code: 'KeyN', metaKey: true, altKey: true }), true);
  assert.deepEqual(calls, ['start', 'projectless', 'projectless']);

  calls.length = 0;
  assert.equal(await press({ key: 'ń', code: 'KeyN', ctrlKey: true, altKey: true }, true), false);
  assert.equal(await press({ key: 'N', code: 'KeyN', ctrlKey: true, altKey: true, shiftKey: true }), false);
  assert.deepEqual(calls, []);
});

async function mountTypingField(t, actions) {
  const field = document.createElement('textarea');
  const parked = document.createElement('div');
  parked.setAttribute('aria-hidden', 'true');
  parked.innerHTML = '<section role="dialog" aria-modal="true"></section>';
  await mountKeymap(t, actions, [field, parked]);
  const press = async (init) => {
    const event = new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
    await act(async () => {
      field.dispatchEvent(event);
    });
    return event.defaultPrevented;
  };
  return { parked, press };
}

test('a presented modal dialog outranks the keymap and a parked one does not', async (t) => {
  const calls = [];
  const { parked, press } = await mountTypingField(t, { startTask: () => calls.push('start') });
  const ctrlN = { key: 'n', code: 'KeyN', ctrlKey: true };
  assert.equal(await press(ctrlN), true, 'a parked dialog leaves the keymap working');
  parked.removeAttribute('aria-hidden');
  assert.equal(await press(ctrlN), false, 'the same dialog presented owns the key');
  parked.setAttribute('aria-hidden', 'true');
  assert.equal(await press(ctrlN), true, 'parked again');
  assert.deepEqual(calls, ['start', 'start']);
});

test('plain typing never queries the document for dialogs', async (t) => {
  const { press } = await mountTypingField(t);
  const wide = (self) => self === document || self === document.documentElement || self === document.body;
  let queries = 0;
  const original = window.Document.prototype.querySelectorAll;
  window.Document.prototype.querySelectorAll = function (...args) {
    if (wide(this)) queries += 1;
    return original.apply(this, args);
  };
  try {
    for (const key of 'typing') assert.equal(await press({ key }), false);
  } finally {
    window.Document.prototype.querySelectorAll = original;
  }
  assert.equal(queries, 0);
});

async function mountZoomKeys(t, actions = {}) {
  const { getFontSettings, setFontSettings } = await import('./appearance/font-settings.ts');
  const { registerZoomTarget } = await import('./zoom-target.ts');
  const plain = document.createElement('div');
  const editor = document.createElement('div');
  editor.className = 'monaco-editor';
  const browser = document.createElement('div');
  browser.className = 'browser-pane';
  const terminal = document.createElement('div');
  terminal.className = 'xterm';
  const preview = document.createElement('div');
  await mountKeymap(t, actions, [plain, editor, browser, terminal, preview]);
  t.after(() => window.localStorage.clear());
  const press = async (target, key, init = {}) => {
    const event = new window.KeyboardEvent('keydown', {
      key,
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
      ...init,
    });
    await act(async () => target.dispatchEvent(event));
    return event.defaultPrevented;
  };
  const size = () => getFontSettings().uiSize;
  setFontSettings({ uiSize: 14 });
  return { press, size, setFontSettings, registerZoomTarget, plain, editor, browser, terminal, preview };
}

test('Ctrl/Cmd + = - 0 step the UI size once per press', async (t) => {
  const { press, size, setFontSettings, plain, editor } = await mountZoomKeys(t);
  assert.equal(await press(plain, '='), true);
  assert.equal(size(), 14.5);
  assert.equal(await press(plain, '+', { shiftKey: true }), true);
  assert.equal(size(), 15);
  assert.equal(await press(plain, '-'), true);
  assert.equal(size(), 14.5);
  assert.equal(await press(plain, '0'), true);
  assert.equal(size(), 14);
  // Layouts that type `+` on the BracketRight key, or `0` with Shift (AZERTY),
  // still step the size and never walk history.
  setFontSettings({ uiSize: 14 });
  assert.equal(await press(plain, '+', { code: 'BracketRight' }), true);
  assert.equal(size(), 14.5);
  assert.equal(await press(plain, '0', { shiftKey: true, code: 'Digit0' }), true);
  assert.equal(size(), 14);
  // Meta works too, and the code editor does not own these keys.
  assert.equal(await press(editor, '=', { ctrlKey: false, metaKey: true }), true);
  assert.equal(size(), 14.5);
});

test('the browser pane and the terminal own their zoom keys, and Alt chords are not zoom', async (t) => {
  const { press, size, plain, browser, terminal } = await mountZoomKeys(t);
  for (const surface of [browser, terminal]) {
    for (const key of ['=', '-', '0']) assert.equal(await press(surface, key), false, key);
  }
  // Alt chords are not zoom.
  assert.equal(await press(plain, '=', { altKey: true }), false);
  assert.equal(size(), 14);
});

test('a zoom host that would take the key keeps it: no second scaling', async (t) => {
  let forward = 0;
  const { press, size, registerZoomTarget, plain, preview } = await mountZoomKeys(t, {
    navigateForward: () => {
      forward += 1;
    },
  });
  let hostZoomed = 0;
  const unregister = registerZoomTarget({
    element: preview,
    enabled: () => true,
    hovered: () => true,
    command: () => {
      hostZoomed += 1;
    },
  });
  await press(plain, '=');
  // Ctrl++ on German, Spanish and Italian layouts is the key that elsewhere is Ctrl+].
  await press(plain, '+', { code: 'BracketRight' });
  unregister();
  assert.equal(size(), 14);
  assert.equal(hostZoomed, 2);
  assert.equal(forward, 0, 'no other shortcut takes the host zoom key');
});

test('while a Monaco chord is pending, the global keymap leaves Ctrl+0, Ctrl+J and Ctrl+1-9 to the editor', async (t) => {
  const { setFontSettings, getFontSettings } = await import('./appearance/font-settings.ts');
  setFontSettings({ uiSize: 15.5 });
  const { calls, render, press, plain, editor } = await mountAppKeys(t);
  await render(THREE_TABS);

  let chordPending = false;
  const unregister = registerMonacoChordProbe(() => chordPending);
  t.after(unregister);

  // Ctrl+K passes to the editor and puts Monaco into chord mode.
  assert.equal(await press(editor, 'k'), false);
  chordPending = true;

  let delivered = 0;
  const onEditorKey = () => {
    delivered += 1;
  };
  editor.addEventListener('keydown', onEditorKey);
  t.after(() => editor.removeEventListener('keydown', onEditorKey));

  for (const key of ['0', 'j', '1', '2', '9']) {
    assert.equal(await press(editor, key), false, `Ctrl+${key} yields to pending Monaco chord`);
  }
  assert.equal(delivered, 5, 'all chord follow-up keys reach the editor');
  assert.equal(getFontSettings().uiSize, 15.5, 'Ctrl+0 did not reset zoom during a chord');
  assert.deepEqual(calls, [], 'Ctrl+J and Ctrl+1-9 did not toggle panel or switch tabs during a chord');

  // Outside the editor, the global keymap still runs.
  assert.equal(await press(plain, 'j'), true);
  assert.deepEqual(calls, ['panel']);

  // Once Monaco leaves chord mode, global shortcuts work inside the editor again.
  chordPending = false;
  calls.length = 0;
  assert.equal(await press(editor, '0'), true);
  assert.equal(getFontSettings().uiSize, 14);
  assert.equal(await press(editor, 'j'), true);
  assert.equal(await press(editor, '2'), true);
  assert.deepEqual(calls, ['panel', 'tab:b']);
});

test('Ctrl+Tab and Ctrl+Shift+Tab inside the code editor drive the tab switcher directly', async (t) => {
  const { calls, render, press, editor } = await mountAppKeys(t);
  await render(THREE_TABS);
  assert.equal(await press(editor, 'Tab', 'Tab', false), true);
  assert.equal(await press(editor, 'Tab', 'Tab', true), true);
  assert.deepEqual(calls, ['switcher', 'switcher']);
});

test('Settings shortcut list matches the live keymap and omits no bound key', async (t) => {
  setSessionTabMode('multiple');
  const renderedKeys = SHORTCUT_GROUPS.flatMap(([, rows]) => rows.flatMap(([keys]) => [...keys]));
  const renderedSet = new Set(renderedKeys);

  // Every key label in the live keymap table plus pane-split must appear in Settings.
  for (const spec of WORKSPACE_SHORTCUT_SPECS) {
    for (const label of spec.keys) {
      assert.equal(renderedSet.has(label), true, `Settings shortcut list is missing ${spec.id} (${label})`);
    }
  }
  for (const label of PANE_SPLIT_SHORTCUT.keys) {
    assert.equal(renderedSet.has(label), true, `Settings shortcut list is missing pane split (${label})`);
  }
  assert.equal(renderedSet.has('Alt+Z'), true);
  assert.equal(renderedSet.has('Ctrl+←'), false, 'stale Ctrl+← must not be listed');
  assert.equal(renderedSet.has('Ctrl+→'), false, 'stale Ctrl+→ must not be listed');
  // Surface-owned moves: the tab strip's and every reorderable list's.
  for (const label of ['Ctrl+Shift+PageUp', 'Ctrl+Shift+PageDown', 'Alt+↑', 'Alt+↓'])
    assert.equal(renderedSet.has(label), true, `Settings shortcut list is missing ${label}`);

  // Sweep the live keymap across modifier+key combinations so any key bound by
  // `useWorkspaceShortcuts` outside Settings fails immediately.
  const { setFontSettings, getFontSettings } = await import('./appearance/font-settings.ts');
  const originalSize = getFontSettings().uiSize;
  t.after(() => setFontSettings({ uiSize: originalSize }));

  const fired = [];
  const tabs = [
    { key: 'a', title: 'A', selection: { kind: 'new', draftId: 'a' } },
    { key: 'b', title: 'B', selection: { kind: 'new', draftId: 'b' } },
    { key: 'c', title: 'C', selection: { kind: 'new', draftId: 'c' } },
  ];
  const makeActions = (tabList) => ({
    tabs: tabList,
    activeTabKey: tabList.length ? 'b' : '',
    navigateTab: (tab) => fired.push(`tab:${tab.key}`),
    startTask: () => fired.push('newTask'),
    startProjectlessTask: () => fired.push('newProjectlessTask'),
    openSettings: () => fired.push('openSettings'),
    toggleSidebar: () => fired.push('toggleSidebar'),
    toggleDock: () => fired.push('toggleDock'),
    togglePanel: () => fired.push('togglePanel'),
    openQuickAccess: () => fired.push('quickOpen'),
    openCommandPalette: () => fired.push('commandPalette'),
    openFindInFiles: () => fired.push('findInFiles'),
    openTabSwitcher: (offset) => fired.push(`switcher:${offset}`),
    focusSiblingPane: (offset) => fired.push(`pane:${offset}`),
    focusVerticalPane: (dir) => fired.push(`vertical:${dir}`),
    navigateBack: () => fired.push('back'),
    navigateForward: () => fired.push('forward'),
  });
  const { root } = await mountKeymap(t, makeActions(tabs));
  let closeEvents = 0;
  const onClose = () => {
    closeEvents += 1;
  };
  window.addEventListener('mixdog:close-active-tab', onClose);
  t.after(() => window.removeEventListener('mixdog:close-active-tab', onClose));

  const dispatch = async (init) => {
    let prevented = false;
    await act(async () => {
      const event = new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
      window.dispatchEvent(event);
      prevented = event.defaultPrevented;
    });
    return prevented;
  };

  const displayKey = (init) => {
    const prefix = [init.ctrlKey ? 'Ctrl' : '', init.altKey ? 'Alt' : '', init.shiftKey ? 'Shift' : '']
      .filter(Boolean)
      .join('+');
    if (init.code === 'BracketLeft') return `${prefix}+[`;
    if (init.code === 'BracketRight') return `${prefix}+]`;
    if (init.key === 'ArrowLeft') return `${prefix}+←`;
    if (init.key === 'ArrowRight') return `${prefix}+→`;
    if (init.key === 'ArrowUp') return `${prefix}+↑`;
    if (init.key === 'ArrowDown') return `${prefix}+↓`;
    if (init.ctrlKey && !init.altKey && (init.key === '=' || init.key === '+')) return 'Ctrl+=';
    if (init.ctrlKey && !init.altKey && init.key === '-') return 'Ctrl+-';
    if (init.ctrlKey && !init.altKey && init.key === '0') return 'Ctrl+0';
    if (init.ctrlKey && !init.altKey && !init.shiftKey && /^[1-8]$/.test(init.key)) return 'Ctrl+1–8';
    const k = init.key.length === 1 ? init.key.toUpperCase() : init.key;
    return `${prefix}+${k}`;
  };

  const sweepKeys = [
    ...'abcdefghijklmnopqrstuvwxyz'.split('').map((ch) => ({ key: ch, code: `Key${ch.toUpperCase()}` })),
    ...'0123456789'.split('').map((d) => ({ key: d, code: `Digit${d}` })),
    { key: '=', code: 'Equal' },
    { key: '+', code: 'Equal' },
    { key: '-', code: 'Minus' },
    { key: '[', code: 'BracketLeft' },
    { key: ']', code: 'BracketRight' },
    { key: '\\', code: 'Backslash' },
    { key: ',', code: 'Comma' },
    { key: '.', code: 'Period' },
    { key: '/', code: 'Slash' },
    { key: '`', code: 'Backquote' },
    { key: 'Tab', code: 'Tab' },
    { key: 'PageUp', code: 'PageUp' },
    { key: 'PageDown', code: 'PageDown' },
    { key: 'ArrowUp', code: 'ArrowUp' },
    { key: 'ArrowDown', code: 'ArrowDown' },
    { key: 'ArrowLeft', code: 'ArrowLeft' },
    { key: 'ArrowRight', code: 'ArrowRight' },
    { key: 'Home', code: 'Home' },
    { key: 'End', code: 'End' },
  ];
  const modifiers = [
    { ctrlKey: true, shiftKey: false, altKey: false },
    { ctrlKey: true, shiftKey: true, altKey: false },
    { ctrlKey: true, shiftKey: false, altKey: true },
    { ctrlKey: false, shiftKey: false, altKey: true },
  ];

  const liveBound = new Set();
  for (const tabList of [tabs, []]) {
    await act(async () => {
      root.render(React.createElement(Harness, { actions: { ...IDLE_ACTIONS, ...makeActions(tabList) } }));
    });
    for (const mod of modifiers) {
      for (const spec of sweepKeys) {
        const init = {
          ...mod,
          key: mod.shiftKey && spec.key.length === 1 ? spec.key.toUpperCase() : spec.key,
          code: spec.code,
        };
        if (await dispatch(init)) liveBound.add(displayKey(init));
      }
    }
  }

  for (const boundLabel of liveBound) {
    assert.equal(renderedSet.has(boundLabel), true, `Live keymap handles ${boundLabel} but Settings omits it`);
  }
  for (const spec of WORKSPACE_SHORTCUT_SPECS) {
    for (const label of spec.keys) {
      assert.equal(
        liveBound.has(label),
        true,
        `Settings lists ${label} (${spec.id}) but live keymap did not handle it`
      );
    }
  }
  assert.ok(closeEvents >= 2, 'both Ctrl+W and Ctrl+Q fired closeActiveTab');
});
