import assert from 'node:assert/strict';
import test from 'node:test';
import { normalizeHex, parseThemeFile, THEME_SCHEMA_URL } from './theme-file';

const file = (body) => JSON.stringify({ $schema: THEME_SCHEMA_URL, name: 'Test', ...body });
const parsed = (body) => {
  const result = parseThemeFile(file(body));
  assert.ok(result.ok, JSON.stringify(result));
  return result;
};
const failure = (text) => {
  const result = parseThemeFile(text);
  assert.equal(result.ok, false);
  return result.error;
};

test('hex only: #rgb, #rrggbb and #rrggbbaa, normalized', () => {
  assert.equal(normalizeHex('#ABC'), '#aabbcc');
  assert.equal(normalizeHex('#A1B2C3'), '#a1b2c3');
  assert.equal(normalizeHex('#a1b2c380'), '#a1b2c380');
  assert.equal(normalizeHex('#a1b2c3ff'), '#a1b2c3');
  for (const bad of ['red', 'rgb(0,0,0)', '#abcd', '#12345', '#ggg', 'abc', '#1234567']) {
    assert.equal(normalizeHex(bad), null, bad);
  }
  // A bare word is a defs name, so a CSS color keyword reads as a missing palette entry.
  assert.deepEqual(failure(file({ roles: { text: 'red' } })), { code: 'reference', detail: 'roles.text' });
  assert.deepEqual(failure(file({ roles: { text: 'rgb(1,2,3)' } })), { code: 'color', detail: 'roles.text' });
  assert.deepEqual(failure(file({ roles: { text: { dark: '#12' } } })), { code: 'color', detail: 'roles.text.dark' });
  assert.deepEqual(failure(file({ roles: { text: 12 } })), { code: 'color', detail: 'roles.text' });
});

test('file shape, version and name are checked; unknown keys are ignored with a warning', () => {
  assert.deepEqual(failure('{not json'), { code: 'json' });
  assert.deepEqual(failure('[]'), { code: 'shape' });
  assert.deepEqual(failure(JSON.stringify({ $schema: 'https://x.test/mixdog-theme/v2.json', name: 'A' })), {
    code: 'version',
    detail: 'https://x.test/mixdog-theme/v2.json',
  });
  assert.deepEqual(failure(JSON.stringify({ $schema: 'https://json.test/other.json', name: 'A' })).code, 'version');
  assert.equal(parseThemeFile(JSON.stringify({ $schema: 'mixdog-theme/v1', name: 'A' })).ok, true);
  assert.equal(parseThemeFile(JSON.stringify({ name: 'No schema' })).ok, true);
  assert.deepEqual(failure(JSON.stringify({ name: '  ' })), { code: 'name' });
  assert.deepEqual(failure(JSON.stringify({ name: 'x'.repeat(65) })), { code: 'name' });
  assert.deepEqual(failure(file({ appearance: 'dim' })), { code: 'appearance' });
  assert.deepEqual(failure(file({ roles: [] })), { code: 'section', detail: 'roles' });
  assert.deepEqual(failure(file({ roles: { text: {} } })), { code: 'pair', detail: 'roles.text' });
  const { warnings, theme } = parsed({
    author: 'me',
    roles: { text: { dark: '#fff', dusk: '#000' }, 'sparkle-color': '#123456' },
  });
  assert.deepEqual(warnings, [{ code: 'unknown-keys', detail: 'author, roles.text.dusk, roles.sparkle-color' }]);
  assert.deepEqual(theme.roles, { text: { dark: '#ffffff' } });
});
