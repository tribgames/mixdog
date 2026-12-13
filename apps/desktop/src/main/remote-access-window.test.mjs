import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

import { remoteAccessInfoFromDescriptor } from './remote-access-window.ts';

const descriptor = (clientUrl) => ({ relay: { clientUrl, token: 'token', clients: [] } });

test('a pairing card is built from a relay descriptor', async () => {
  const info = await remoteAccessInfoFromDescriptor(descriptor('https://relay.example/d/device/'));
  assert.equal(info?.relayBrowserUrl, 'https://relay.example/d/device/');
  assert.match(String(info?.relayBrowserQrSvg), /<svg/);
  assert.match(String(info?.relayAppQrSvg), /<svg/);
  assert.notEqual(info?.relayAppQrSvg, info?.relayBrowserQrSvg);
  assert.equal(await remoteAccessInfoFromDescriptor(null), null);
});

test('the phone QR encodes the relay /app install page, not the browser client URL', async (t) => {
  const QRCode = (await import('qrcode')).default;
  const encoded = [];
  const original = QRCode.toString;
  t.mock.method(QRCode, 'toString', (value, options) => {
    encoded.push(value);
    return original.call(QRCode, value, options);
  });
  const info = await remoteAccessInfoFromDescriptor(descriptor('https://relay.example/d/device/'));
  assert.deepEqual(encoded, ['https://relay.example/d/device/', 'https://relay.example/app']);
  assert.equal(info?.relayBrowserUrl, 'https://relay.example/d/device/');
});

test('a QR build failure answers null and is logged instead of rejecting', async (t) => {
  const logged = t.mock.method(console, 'error', () => {});
  // Past QR capacity: the renderer itself throws.
  const info = await remoteAccessInfoFromDescriptor(descriptor(`https://relay.example/d/${'x'.repeat(8_000)}/`));
  assert.equal(info, null);
  assert.equal(logged.mock.callCount(), 1);
  assert.match(String(logged.mock.calls[0].arguments[0]), /pairing QR build failed/);
});

// The remote-access actions are the renderer's core-direct calls (renderer/core-direct/api-settings.ts), no longer functions of
// the main process: each of the three that answer a card goes through `access`, which builds it with the guarded builder.
test('every remote-access action of the window builds its card through the guarded path', async () => {
  const source = await readFile(new URL('../renderer/core-direct/api-settings.ts', import.meta.url), 'utf8');
  assert.match(
    source,
    /const access = async [^\n]*\{\n\s*const descriptor = await op\(name, args\);\n\s*const \{ remoteAccessInfoFromDescriptor \} = await import\('\.\.\/\.\.\/main\/remote-access-window\.ts'\);\n\s*return remoteAccessInfoFromDescriptor\(descriptor\);\n\s*\};/,
    'access uses the guarded card builder'
  );
  assert.doesNotMatch(source, /buildRemoteAccessInfo\(/, 'the card is never built unguarded');
  for (const [key, call] of [
    ['rotateRemoteAccess', "access('remoteAccessRotate')"],
    ['revokeRemoteAccessClient', "access('remoteAccessRevokeClient'"],
    ['getRemoteAccessInfo', "access('remoteAccessInfo'"],
  ]) {
    const start = source.indexOf(`${key}: `);
    assert.ok(start >= 0, `${key} is defined`);
    assert.ok(source.slice(start, source.indexOf('\n', start)).includes(call), `${key} answers through access`);
  }
});
