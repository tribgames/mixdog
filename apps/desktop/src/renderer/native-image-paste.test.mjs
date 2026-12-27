import assert from 'node:assert/strict';
import test from 'node:test';
import { nativeImageFile } from './native-image-paste.ts';

test('an image the phone shell hands over becomes a file of exactly its bytes, name and type', async () => {
  const bytes = [0x89, 0x50, 0x4e, 0x47, 0x00, 0x7f, 0x80, 0xff];
  const file = nativeImageFile({ name: 'image.png', type: 'image/png', data: Buffer.from(bytes).toString('base64') });
  assert.equal(file.name, 'image.png');
  assert.equal(file.type, 'image/png');
  assert.deepEqual([...new Uint8Array(await file.arrayBuffer())], bytes);
});
