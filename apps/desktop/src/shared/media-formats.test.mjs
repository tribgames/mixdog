import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import { claimedMediaFormat, MEDIA_FORMATS, mediaFormat, mediaFormatOfName, mediaMimeType } from './media-formats.ts';

test('the table is the one the core decides by', () => {
  const rust = readFileSync(
    new URL('../../../../native/core/crates/mixdog-protocol/src/media.rs', import.meta.url),
    'utf8'
  );
  const strings = (list) => [...list.matchAll(/"([^"]*)"/g)].map(([, text]) => text);
  const core = [...rust.matchAll(/^ {4}(audio|video)\("([^"]+)", "[^"]+", &\[([^\]]*)\], &\[([^\]]*)\]\),$/gm)].map(
    ([, kind, mime, extensions, aliases]) => ({
      mime,
      kind,
      extensions: strings(extensions),
      aliases: strings(aliases),
    })
  );
  assert.ok(core.length > 0, 'the core table was read');
  assert.deepEqual(MEDIA_FORMATS, core);
});

test('a format is found by its MIME type in any case, an alias or parameters, and by the file name', () => {
  assert.equal(mediaFormat('Audio/WebM;codecs=opus')?.mime, 'audio/webm');
  assert.equal(mediaFormat('audio/x-m4a')?.mime, 'audio/mp4');
  assert.equal(mediaFormat('video/mp2t'), undefined);
  assert.equal(mediaFormatOfName('Trip.MOV')?.mime, 'video/quicktime');
  assert.equal(mediaFormatOfName('index.ts'), undefined);
  assert.equal(mediaFormatOfName('mp4'), undefined);
  // The name wins over the declared type, except where sound alone shares the extension.
  assert.equal(claimedMediaFormat('a.mp3', 'video/mp4')?.mime, 'audio/mpeg');
  assert.equal(claimedMediaFormat('memo.webm', 'audio/webm')?.mime, 'audio/webm');
  assert.equal(claimedMediaFormat('memo.webm', 'video/webm')?.mime, 'video/webm');
});

const ascii = (text) => [...text].map((char) => char.charCodeAt(0));
const box = (type, ...bodies) => {
  const body = bodies.flat();
  const size = body.length + 8;
  return [(size >> 24) & 255, (size >> 16) & 255, (size >> 8) & 255, size & 255, ...ascii(type), ...body];
};
const track = (handler) =>
  box('trak', box('tkhd', [0, 0, 0, 0]), box('mdia', box('hdlr', [0, 0, 0, 0, 0, 0, 0, 0, ...ascii(handler)])));
const movie = (...handlers) =>
  Uint8Array.from([
    ...box('ftyp', ascii('isom')),
    ...box('mdat', ascii('hdlrvide')),
    ...box('moov', handlers.flatMap(track)),
  ]);
const codec = (name) => [0x86, 0x80 | name.length, ...ascii(name)];
const webm = (...names) => Uint8Array.from([0x1a, 0x45, 0xdf, 0xa3, 0x80, ...names.flatMap(codec)]);

test('a container sound and video share is told by its tracks, else by what the file says it is', () => {
  const type = (name, bytes) => mediaMimeType(mediaFormatOfName(name), bytes);
  assert.equal(type('a.mp4', movie('vide', 'soun')), 'video/mp4');
  assert.equal(type('a.mp4', movie('soun')), 'audio/mp4');
  assert.equal(type('a.mov', movie('soun')), 'audio/mp4');
  assert.equal(type('a.3gp', movie('soun')), 'audio/3gpp');
  // A box whose size takes 64 bits (`size === 1`) starts its contents 16 bytes in.
  const long = (kind, body) => {
    const header = new Uint8Array(16);
    const view = new DataView(header.buffer);
    view.setUint32(0, 1);
    header.set(ascii(kind), 4);
    view.setBigUint64(8, BigInt(16 + body.length));
    return [...header, ...body];
  };
  const longMovie = (...handlers) =>
    Uint8Array.from([
      ...box('ftyp', ascii('isom')),
      ...long('mdat', ascii('hdlrvide')),
      ...long('moov', handlers.flatMap(track)),
    ]);
  assert.equal(type('a.mp4', longMovie('soun')), 'audio/mp4');
  assert.equal(type('a.mp4', longMovie('soun', 'vide')), 'video/mp4');
  assert.equal(type('a.webm', webm('V_VP9', 'A_OPUS')), 'video/webm');
  assert.equal(type('a.webm', webm('A_OPUS')), 'audio/webm');
  for (const bytes of [new Uint8Array(), new Uint8Array(6), Uint8Array.from([255, 255, 255, 255, 0, 0, 0, 0, 0])]) {
    assert.equal(type('a.mp4', bytes), 'video/mp4');
    assert.equal(type('a.webm', bytes), 'video/webm');
  }
});
