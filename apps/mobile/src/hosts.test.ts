import assert from 'node:assert/strict';
import test from 'node:test';

import {
  DEFAULT_RELAY_ORIGIN,
  emptyHostBook,
  extractPairingLink,
  pairingTextFromAppUrl,
  redeemCode,
  rememberHost,
} from './hosts.ts';

const DEVICE = '0123456789abcdef0123456789abcdef';
const json = (status: number, body: unknown): typeof fetch =>
  (async () =>
    new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } })) as typeof fetch;

test('a pairing deep link still pairs, and a desktop session link is not taken for one', () => {
  const pairing = `https://relay.mixdog.test/d/${DEVICE}/`;
  const opened = (url: string) => {
    const text = pairingTextFromAppUrl(url);
    return text === null ? null : extractPairingLink(text);
  };
  const paired = { url: pairing, deviceId: DEVICE };
  assert.deepEqual(opened(`mixdog://pair?link=${encodeURIComponent(pairing)}`), paired);
  assert.deepEqual(opened(pairing), paired);
  // Null: the app ignores the URL instead of showing the "not a pairing link" error.
  assert.equal(pairingTextFromAppUrl('mixdog://session/sess_1_2_3_abc'), null);
  assert.equal(pairingTextFromAppUrl(`mixdog://session/x?link=${encodeURIComponent(pairing)}`), null);
});

test('a right code yields the host route and a one-time ticket, nothing else', async () => {
  const result = await redeemCode(
    DEFAULT_RELAY_ORIGIN,
    '482917',
    json(200, { deviceId: DEVICE, name: 'Home PC', ticket: 'a'.repeat(32) })
  );
  assert.ok(result.ok);
  if (!result.ok) return;
  assert.equal(result.link.url, `${DEFAULT_RELAY_ORIGIN}/d/${DEVICE}/`);
  assert.equal(result.name, 'Home PC');
  const book = rememberHost(emptyHostBook(), result.link, 1, result.name);
  assert.equal(book.hosts[0].name, 'Home PC');
});
