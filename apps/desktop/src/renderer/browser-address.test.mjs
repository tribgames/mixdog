import assert from 'node:assert/strict';
import test from 'node:test';

const { normalizeAddressInput } = await import('./browser-address.ts');

// Regression: 127.0.0.1:18931/two opened https and failed on a local server without a certificate.
test('localhost and IP addresses open over http, other hosts over https, and the rest is searched', () => {
  assert.equal(normalizeAddressInput('127.0.0.1:18931/two'), 'http://127.0.0.1:18931/two');
  assert.equal(normalizeAddressInput(' localhost:5173?a=1 '), 'http://localhost:5173?a=1');
  assert.equal(normalizeAddressInput('https://localhost:8443/'), 'https://localhost:8443/');
  assert.equal(normalizeAddressInput('example.com/a'), 'https://example.com/a');
  assert.equal(normalizeAddressInput('localhost is down'), 'https://www.google.com/search?q=localhost%20is%20down');
});
