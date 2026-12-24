import assert from 'node:assert/strict';
import test from 'node:test';

import { fileLooksLikeText, textEncodingOf } from './file-content.ts';

test('the head of a file tells its text encoding, or that it holds no text', () => {
  assert.equal(textEncodingOf(new TextEncoder().encode('한글 text\n')), 'utf-8');
  assert.equal(textEncodingOf(Uint8Array.from([0xff, 0xfe, 65, 0, 66, 0])), 'utf-16le');
  assert.equal(textEncodingOf(Uint8Array.from([0xfe, 0xff, 0, 65])), 'utf-16be');
  assert.equal(textEncodingOf(Uint8Array.from([0x4d, 0x5a, 0x90, 0, 3])), '');
});

test('file text sniffing accepts text and rejects binary or unreadable files', async () => {
  assert.equal(await fileLooksLikeText(new File(['plain text\n'], 'note.txt')), true);
  assert.equal(await fileLooksLikeText(new File([new Uint8Array([65, 0, 66])], 'binary.bin')), false);
  assert.equal(
    await fileLooksLikeText({
      slice() {
        throw new Error('unreadable');
      },
    }),
    false
  );
});
