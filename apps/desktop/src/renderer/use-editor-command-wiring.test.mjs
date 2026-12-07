import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';
import React, { act, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const KeyMod = {
  CtrlCmd: 2048,
  Shift: 1024,
  Alt: 512,
  WinCtrl: 256,
};
const KeyCode = {
  Tab: 2,
  PageUp: 11,
  PageDown: 12,
  KeyQ: 47,
  KeyS: 49,
  KeyW: 53,
  KeyZ: 56,
};

globalThis.__wiringFakeMonaco = {
  KeyMod,
  KeyCode,
  editor: { EditorOption: { wordWrap: 1 } },
};
registerHooks({
  resolve(specifier, context, next) {
    if (specifier === 'monaco-editor') {
      return {
        url: 'data:text/javascript,export const KeyMod = globalThis.__wiringFakeMonaco.KeyMod; export const KeyCode = globalThis.__wiringFakeMonaco.KeyCode; export const editor = globalThis.__wiringFakeMonaco.editor;',
        shortCircuit: true,
      };
    }
    if (specifier === './editor-monaco-providers') {
      return {
        url: 'data:text/javascript,export const ensureCallHierarchyMenu = () => {}; export const focusedGraphEditor = { current: null }; export const FORMAT_DOCUMENT_WITH = "editor.action.formatDocument.multiple"; export const HAS_CALL_HIERARCHY = "mixdog.hasCallHierarchy";',
        shortCircuit: true,
      };
    }
    return next(specifier, context);
  },
});

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  actEnvironment: false,
});
test.after(() => {
  restore();
  delete globalThis.__wiringFakeMonaco;
});
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const { useEditorCommandWiring } = await import('./use-editor-command-wiring.ts');

test('useEditorCommandWiring binds only editor-local shortcuts and omits WinCtrl and global-keymap bindings', async () => {
  const commands = [];
  const actions = [];
  let saves = 0;
  let wrapOverride = null;
  const editor = {
    createContextKey: () => ({ set() {} }),
    onDidFocusEditorText: () => ({ dispose() {} }),
    addCommand: (keybinding, handler) => commands.push({ keybinding, handler }),
    addAction: (descriptor) => {
      actions.push(descriptor);
      return { dispose() {} };
    },
    getOption: () => 'off',
  };

  let wire;
  function Harness() {
    const callHierarchyContextKey = useRef(null);
    const lspReady = useRef(false);
    const lspCapabilities = useRef(null);
    const languageDisposables = useRef([]);
    const activeRef = useRef(true);
    const focusedRef = useRef(true);
    const editorSettingsRef = useRef({ wordWrap: 'off' });
    const saveRef = useRef(async () => {
      saves += 1;
      return true;
    });
    wire = useEditorCommandWiring({
      callHierarchyContextKey,
      lspReady,
      lspCapabilities,
      languageDisposables,
      activeRef,
      focusedRef,
      editorSettingsRef,
      saveRef,
      setWordWrapOverride: (next) => {
        wrapOverride = next;
      },
      startCallHierarchy() {},
    });
    return null;
  }

  const root = createRoot(document.querySelector('main'));
  try {
    await act(async () => root.render(React.createElement(Harness)));
    wire(editor);

    assert.deepEqual(
      commands.map((entry) => entry.keybinding),
      [KeyMod.CtrlCmd | KeyCode.KeyS],
      'only Ctrl/Cmd+S is bound via addCommand; WinCtrl and global-keymap tab bindings are omitted'
    );
    commands[0].handler();
    assert.equal(saves, 1);

    assert.deepEqual(
      actions.map((action) => ({ id: action.id, keybindings: action.keybindings })),
      [{ id: 'editor.action.toggleWordWrap', keybindings: [KeyMod.Alt | KeyCode.KeyZ] }]
    );
    actions[0].run();
    assert.equal(wrapOverride, 'on');
  } finally {
    await act(async () => root.unmount());
  }
});
