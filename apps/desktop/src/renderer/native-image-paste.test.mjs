import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { MEDIA_FORMATS } from '../shared/media-formats.ts';
import { MAX_PROMPT_FILE_BYTES } from '../shared/prompt-limits.ts';
import { nativeImageFile } from './native-image-paste.ts';

test('an image the phone shell hands over becomes a file of exactly its bytes, name and type', async () => {
  const bytes = [0x89, 0x50, 0x4e, 0x47, 0x00, 0x7f, 0x80, 0xff];
  const file = nativeImageFile({ name: 'image.png', type: 'image/png', data: Buffer.from(bytes).toString('base64') });
  assert.equal(file.name, 'image.png');
  assert.equal(file.type, 'image/png');
  assert.deepEqual([...new Uint8Array(await file.arrayBuffer())], bytes);
});

test('the Android shell hands over every type of sound and video the composer takes, up to one byte over its limit', () => {
  const java = readFileSync(
    new URL('../../../mobile/android/app/src/main/java/io/mixdog/app/MixdogImagePaste.java', import.meta.url),
    'utf8'
  );
  const types = [.../String\[\] TYPES = \{([^}]*)\}/.exec(java)[1].matchAll(/"([^"]+)"/g)].map(([, type]) => type);
  const taken = (type) =>
    types.some((entry) => (entry.endsWith('/*') ? type.startsWith(entry.slice(0, -1)) : entry === type));
  assert.ok(taken('image/png'));
  for (const type of MEDIA_FORMATS.flatMap(({ mime, aliases }) => [mime, ...aliases])) assert.ok(taken(type), type);
  assert.equal(taken('text/plain'), false);
  const [, megabytes] = /READ_LIMIT_BYTES = (\d+) \* 1024 \* 1024 \+ 1;/.exec(java);
  assert.equal(Number(megabytes) * 1024 * 1024, MAX_PROMPT_FILE_BYTES);
});
