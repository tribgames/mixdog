import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';
import { AttachmentCard, pdfPageKey, pdfPages } from './attachment-card.tsx';

function mount(api) {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><div id="root"></div>',
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator'],
  });
  dom.window.mixdogDesktop = {
    resolveLocalPaths: async ([absolutePath]) => [
      { absolutePath, dir: false, projectPath: 'C:/work', relPath: absolutePath.slice('C:/work/'.length) },
    ],
    ...api,
  };
  const root = createRoot(dom.window.document.getElementById('root'));
  return { dom, root, restore };
}

const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

const pageSrc = (dom) => dom.window.document.querySelector('img.file-page')?.getAttribute('src') ?? null;

test('two PDFs a short hash cannot tell apart never share a first page', async () => {
  // Equal length and equal 32-bit FNV-1a: a length-plus-FNV key gave B the page of A.
  const [first, second] = ['JVBERi0xq9cCAA', 'JVBERi0xmHADAA'];
  assert.notEqual(await pdfPageKey(first), await pdfPageKey(second));
  pdfPages.set(await pdfPageKey(first), Promise.resolve('data:image/png;base64,PAGE-A'));
  const { dom, root, restore } = mount({});
  try {
    await act(async () =>
      root.render(React.createElement(AttachmentCard, { kind: 'pdf', name: 'b.pdf', content: second }))
    );
    const key = await pdfPageKey(second);
    await waitFor(() => pdfPages.has(key));
    await settle();
    assert.notEqual(pageSrc(dom), 'data:image/png;base64,PAGE-A');
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});
