import assert from 'node:assert/strict';
import { test } from 'node:test';

import { ADMIN_APPROVAL_REQUIRED, requireSensitiveImportApproval } from './profile-import-approval.ts';

test('passwords/cookies without approval are refused', () => {
  assert.throws(
    () => requireSensitiveImportApproval({ hasSensitiveItem: true, administratorApproved: false }),
    (error) => error instanceof Error && error.message === ADMIN_APPROVAL_REQUIRED
  );
});
