import assert from 'node:assert/strict';
import test from 'node:test';

import { remoteAccessInfoFromDescriptor } from './remote-access-info.ts';

const descriptor = (clientUrl) => ({ relay: { clientUrl, token: 'token', clients: [] } });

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
