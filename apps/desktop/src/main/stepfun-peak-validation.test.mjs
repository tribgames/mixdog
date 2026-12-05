import assert from 'node:assert/strict';
import test from 'node:test';

import { validateStepFunPeakPolicyArgs } from './ipc-validation.ts';

test('StepFun peak policy accepts off, pause, and a non-peak switch alternate', () => {
  for (const policy of [
    { mode: 'off' },
    { mode: 'pause' },
    { mode: 'switch', alternate: { provider: 'openai', model: 'gpt-5' } },
    { mode: 'switch', alternate: { provider: 'custom-box', model: 'local', effort: 'high' } },
  ]) {
    assert.doesNotThrow(() => validateStepFunPeakPolicyArgs(policy), JSON.stringify(policy));
  }
});

test('StepFun peak policy reports the contract error for a peak alternate', () => {
  assert.throws(
    () => validateStepFunPeakPolicyArgs({ mode: 'switch', alternate: { provider: 'stepfun', model: 'step-5' } }),
    { name: 'TypeError', message: 'StepFun peak policy alternate must not be a StepFun peak model.' }
  );
});

test('StepFun peak switch requires an alternate with the protocol error text', () => {
  assert.throws(
    () => validateStepFunPeakPolicyArgs({ mode: 'switch' }),
    { name: 'TypeError', message: 'StepFun peak policy switch mode requires an alternate.' }
  );
});

test('StepFun peak policy rejects invalid modes and alternate shapes', () => {
  for (const policy of [
    null,
    {},
    { mode: 'later' },
    { mode: 'pause', alternate: { provider: 'openai', model: 'gpt-5' } },
    { mode: 'switch' },
    { mode: 'switch', alternate: { provider: 'stepfun', model: 'step-5' } },
    { mode: 'switch', alternate: { provider: 'stepfun', model: 'step-5-preview' } },
    { mode: 'switch', alternate: { provider: '', model: 'gpt-5' } },
    { mode: 'switch', alternate: { provider: 'openai', model: 'gpt-5', extra: true } },
  ]) {
    assert.throws(() => validateStepFunPeakPolicyArgs(policy), TypeError, JSON.stringify(policy));
  }
});
