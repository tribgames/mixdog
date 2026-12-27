import assert from 'node:assert/strict';
import test from 'node:test';

import { loginSavePayload } from './auth-login-draft.ts';

const base = {
  site: 'dart.fss.or.kr',
  username: 'data-team',
  password: '',
  totpSecret: '',
  totpCleared: false,
  note: 'team',
};

test('a bare site becomes an https origin; username and site are trimmed', () => {
  const payload = loginSavePayload({ ...base, site: '  dart.fss.or.kr  ', username: '  data-team  ', password: 'pw' });
  assert.equal(payload.origin, 'https://dart.fss.or.kr');
  assert.equal(payload.username, 'data-team');
  // A scheme already present is kept.
  assert.equal(loginSavePayload({ ...base, site: 'https://x.test', password: 'pw' }).origin, 'https://x.test');
});

test('an edit that leaves the key field empty or blank omits totpSecret, so the saved key survives', () => {
  for (const totpSecret of ['', '   ']) {
    const payload = loginSavePayload({ ...base, id: 'a'.repeat(24), totpSecret });
    assert.ok(!('totpSecret' in payload), JSON.stringify(totpSecret));
  }
});

test('typing a new key, or removing it, sends the change', () => {
  const changed = loginSavePayload({ ...base, id: 'a'.repeat(24), totpSecret: 'JBSWY3DPEHPK3PXP' });
  assert.equal(changed.totpSecret, 'JBSWY3DPEHPK3PXP');
  const removed = loginSavePayload({ ...base, id: 'a'.repeat(24), totpCleared: true });
  assert.equal(removed.totpSecret, '', 'an explicit removal clears the key');
});

test('adding a login sends the key only when one was entered', () => {
  assert.ok(!('totpSecret' in loginSavePayload({ ...base, password: 'pw' })));
  assert.equal(
    loginSavePayload({ ...base, password: 'pw', totpSecret: ' JBSWY3DPEHPK3PXP ' }).totpSecret,
    'JBSWY3DPEHPK3PXP'
  );
});
