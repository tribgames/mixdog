import assert from 'node:assert/strict';
import test from 'node:test';
import { sanitizeFontFamily } from './font-settings';

test('family names are sanitized before they reach CSS', () => {
  assert.equal(sanitizeFontFamily('  Inter  '), 'Inter');
  assert.equal(sanitizeFontFamily('"Fira Code"'), 'Fira Code');
  assert.equal(sanitizeFontFamily("'JetBrains Mono'"), 'JetBrains Mono');
  assert.equal(sanitizeFontFamily('Source   Han Sans'), 'Source Han Sans');
  assert.equal(sanitizeFontFamily('맑은 고딕'), '맑은 고딕');
  assert.equal(sanitizeFontFamily('ヒラギノ角ゴ ProN W3'), 'ヒラギノ角ゴ ProN W3');
  assert.equal(sanitizeFontFamily('Noto Sans CJK KR.Bold-2 & Co+'), 'Noto Sans CJK KR.Bold-2 & Co+');
  // Anything that could close the string or the declaration is refused outright.
  for (const hostile of [
    'Inter"; color: red; --x: "',
    'Inter;}body{display:none',
    'a\\"b',
    'url(https://evil.test/x)',
    'Inter, monospace',
    '<style>',
    'Inter\u0000',
    'x'.repeat(65),
    '',
    '   ',
    42,
    null,
  ]) {
    assert.equal(sanitizeFontFamily(hostile), '', JSON.stringify(hostile));
  }
  // Quoted generic / wide keywords name no installed font.
  for (const reserved of ['monospace', 'Sans-Serif', 'system-ui', 'inherit', 'initial']) {
    assert.equal(sanitizeFontFamily(reserved), '');
  }
});
