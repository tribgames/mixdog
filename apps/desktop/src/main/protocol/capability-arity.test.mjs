// No capability may be callable with more arguments than the protocol method it routes to declares: the desktop's
// argument validation (ipc-validation.ts CAPABILITY_ARITY) would let such a call through and `routeCapability` would
// then refuse it with "session action X takes at most N arguments" (a project-editor save did exactly that).
import assert from 'node:assert/strict';
import test from 'node:test';

import { DESKTOP_CAPABILITIES } from '../../shared/contract-capabilities.ts';
import { CAPABILITY_ARITY } from '../ipc-validation.ts';
import { routeCapability } from './capability-route.ts';

test('no capability accepts more arguments than its protocol method declares', () => {
  const tooMany = [];
  for (const capability of DESKTOP_CAPABILITIES) {
    const max = CAPABILITY_ARITY[capability]?.[1];
    if (max === undefined || max === 0) continue;
    try {
      routeCapability(
        capability,
        Array.from({ length: max }, () => 'x'),
        'thread-1'
      );
    } catch (error) {
      if (/takes at most/.test(String(error?.message))) tooMany.push(`${capability}: ${error.message}`);
    }
  }
  assert.deepEqual(tooMany, []);
});
