import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { setLinkOpenPlace } from './link-open-place-preference.ts';
import { MarkdownSessionContext } from './MarkdownLink.tsx';
import { ReturnedAttachments } from './transcript-attachments.tsx';

test('files a turn returned with the same bytes under two names are two cards, each its own', async (t) => {
  const { document, root } = installTestDom(t, { expose: ['HTMLElement', 'Element', 'Node'], rootId: 'root' });
  const errors = [];
  const error = console.error;
  console.error = (...args) => errors.push(args.map(String).join(' '));
  t.after(() => {
    console.error = error;
  });
  const id = 'e'.repeat(64);
  const record = (name) => ({ id, attachmentRef: id, kind: 'text', name, mimeType: 'text/plain', size: 7 });
  await act(async () =>
    root.render(React.createElement(ReturnedAttachments, { records: [record('one.txt'), record('two.txt')] }))
  );
  const names = [...document.querySelectorAll('.attachment-card .attachment-card-name')].map(
    (name) => name.textContent
  );
  assert.deepEqual(names, ['one.txt', 'two.txt']);
  assert.deepEqual(
    errors.filter((line) => /same key/i.test(line)),
    [],
    'no two cards share a key'
  );
});

test('a returned file card opens its file where the user chose', async (t) => {
  const { document, root, window } = installTestDom(t, {
    expose: ['HTMLElement', 'Element', 'Node'],
    rootId: 'root',
    jsdom: { url: 'https://mixdog.test/' },
  });
  const opened = [];
  window.mixdogDesktop = {
    readSessionAttachment: async () => ({ name: 'one.txt', dataUrl: 'data:text/plain;base64,AAAA' }),
    openAttachmentFile: async (...args) => void opened.push(args),
  };
  setLinkOpenPlace('default-app');
  const id = 'f'.repeat(64);
  const records = [{ id, attachmentRef: id, kind: 'text', name: 'one.txt', mimeType: 'text/plain', size: 3 }];
  await act(async () =>
    root.render(
      React.createElement(
        MarkdownSessionContext.Provider,
        { value: 's1' },
        React.createElement(ReturnedAttachments, { records })
      )
    )
  );
  await act(async () => document.querySelector('button.attachment-card-file').click());
  assert.deepEqual(opened, [['data:text/plain;base64,AAAA', 'one.txt', undefined, 'link']]);
});
