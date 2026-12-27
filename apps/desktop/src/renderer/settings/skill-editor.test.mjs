import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'FormData'],
  actEnvironment: false,
});
globalThis.React = React;
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {} };
const { createRoot } = await import('react-dom/client');
const { SkillEditorDialog } = await import('./skill-editor.tsx');

test('a packaged skill can disconnect tools and restore declarations without editing instructions', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const saves = [];
  try {
    await act(async () =>
      root.render(
        React.createElement(SkillEditorDialog, {
          skill: {
            key: 'plugin:office:pptx',
            name: 'pptx',
            description: 'Deck guide',
            toolDependencies: [{ type: 'tool', value: 'media' }],
            declaredToolDependencies: [{ type: 'tool', value: 'office' }],
          },
          instructions: '# Packaged instructions',
          disabled: false,
          busy: false,
          readOnly: true,
          onClose() {},
          onSave: (payload) => saves.push(payload),
        })
      )
    );
    assert.equal(document.querySelector('[name="skill-instructions"]').disabled, true);
    const remove = document.querySelector('[aria-label="Remove"]');
    await act(async () => remove.click());
    await act(async () =>
      document.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
    );
    assert.deepEqual(saves.at(-1), {
      originalName: 'plugin:office:pptx',
      dependenciesOnly: true,
      toolDependencies: [],
    });
    const restore = [...document.querySelectorAll('button')].find((button) =>
      /Restore declared tools/.test(button.textContent)
    );
    await act(async () => restore.click());
    assert.equal(document.querySelector('.mx-entry input').value, 'office');
    await act(async () =>
      document.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
    );
    assert.deepEqual(saves.at(-1), {
      originalName: 'plugin:office:pptx',
      dependenciesOnly: true,
      toolDependencies: null,
    });
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
