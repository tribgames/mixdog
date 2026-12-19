import assert from 'node:assert/strict';
import test from 'node:test';

import { DESKTOP_READ_CAPABILITIES } from '../shared/contract.ts';
import { requiredDesktopCapabilityReadRequests, requiredDesktopCapabilityRequest } from './ipc-capability-request.ts';

const request = (args) => ({ capability: 'previewModelRuleMatches', args, sessionId: 's' });

test('previewModelRuleMatches takes up to four string lists: provider, model, role, language', () => {
  assert.equal(DESKTOP_READ_CAPABILITIES.includes('previewModelRuleMatches'), true);
  for (const args of [[], [[]], [['openai'], ['gpt-6.3*', 'claude-opus*'], ['lead', 'agent'], ['ko']]]) {
    assert.deepEqual(requiredDesktopCapabilityRequest(request(args)).args, args);
  }
  assert.doesNotThrow(() => requiredDesktopCapabilityReadRequests([request([[], ['gpt-6.3*']])]));
  for (const args of [
    ['openai'],
    [[3]],
    [[], {}],
    [[], [], [], ['ko'], []],
    [Array.from({ length: 65 }, (_, index) => `p${index}`)],
    [[], ['x'.repeat(257)]],
  ]) {
    assert.throws(() => requiredDesktopCapabilityRequest(request(args)), TypeError, JSON.stringify(args).slice(0, 60));
    assert.throws(() => requiredDesktopCapabilityReadRequests([request(args)]), TypeError);
  }
});
