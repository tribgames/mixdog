import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { pretendToBeVisual: true },
  expose: ['HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'MutationObserver', 'navigator'],
});
const { CopyControl } = await import('./transcript-primitives.tsx');
const { t } = await import('./i18n');
const { default: MarkdownAstBody } = await import('./MarkdownAstBody.tsx');
const { MarkdownSourceFallback } = await import('./MarkdownSourceFallback.tsx');
const { parseMarkdownToHast } = await import('./markdown-ast.ts');
const clipboard = (writeText) =>
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: writeText ? { writeText } : undefined,
  });

async function mountSurface(element) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const render = (next) =>
    act(async () => {
      root.render(next);
    });
  await render(element);
  return {
    host,
    render,
    buttons: (selector) => [...host.querySelectorAll(selector)],
    click: (selector, index = 0) => act(async () => host.querySelectorAll(selector)[index].click()),
    cleanup: async () => {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

const SOURCE = '```js\nconst a = "<b>";\n\n  indent();\n```';
const CODE = 'const a = "<b>";\n\n  indent();';

test('CopyControl succeeds only when the trusted-sender clipboard-sanitized-write policy allows it', async () => {
  const { desktopPermissionAllowed } = await import('../main/permission-policy.ts');
  const trustedSender = {};
  const writes = [];
  clipboard(async (value) => {
    if (!desktopPermissionAllowed('clipboard-sanitized-write', trustedSender, trustedSender)) {
      throw new Error('NotAllowedError');
    }
    writes.push(value);
  });
  assert.equal(desktopPermissionAllowed('clipboard-read', trustedSender, trustedSender), false);
  const value = '**답변**\n\n```js\nconst x = 1;\n```';
  const view = await mountSurface(
    React.createElement(CopyControl, { value, label: 'Copy response', className: 'response-copy' })
  );
  try {
    await view.click('.response-copy');
    assert.deepEqual(writes, [value]);
    assert.equal(view.host.querySelector('.response-copy').dataset.copied, 'true');
    assert.equal(view.host.querySelector('[role="status"]'), null, 'the control carries no live region');
    assert.equal(document.querySelector('body > [role="status"]')?.textContent, t('Copied'), 'the window’s says it');
  } finally {
    await view.cleanup();
  }
});

test('rich Markdown and source-fallback code blocks copy exact code, with denied-write retry', async () => {
  for (const element of [
    React.createElement(MarkdownAstBody, { root: parseMarkdownToHast(SOURCE), copyControl: CopyControl }),
    // biome-ignore lint/correctness/useJsxKeyInIterable: fixed two-element list iterated directly, not rendered as siblings
    React.createElement(MarkdownSourceFallback, { text: SOURCE, copyControl: CopyControl }),
  ]) {
    let calls = 0;
    const writes = [];
    clipboard(async (value) => {
      writes.push(value);
      if (++calls === 1) throw new Error('denied');
    });
    const view = await mountSurface(element);
    try {
      await view.click('.markdown-code-copy');
      assert.equal(view.host.querySelector('.markdown-code-copy').dataset.tooltip, t('Copy failed'));
      await view.click('.markdown-code-copy');
      assert.deepEqual(writes, [CODE, CODE]);
      assert.equal(view.host.querySelector('.markdown-code-copy').dataset.copied, 'true');
    } finally {
      await view.cleanup();
    }
  }
});
