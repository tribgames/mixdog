import assert from 'node:assert/strict';
import { test } from 'node:test';

import { sameUnsignedCode } from './macho-signature.mjs';
import { machO } from './test-macho.mjs';

test('a program with other code or other link-edit data is another program, signed or not', () => {
  const signed = machO({ signature: 'developer id' });
  assert.equal(sameUnsignedCode(machO({ code: 'cod3' }), signed), false);
  assert.equal(sameUnsignedCode(machO({ linkedit: 'symbolz' }), signed), false);
  assert.equal(sameUnsignedCode(machO({ code: 'cod3', signature: 'developer id' }), signed), false);
});
