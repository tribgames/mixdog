import assert from 'node:assert/strict';
import test from 'node:test';
import { requiredDesktopCapabilityRequest } from './ipc-capability-request.ts';

test('local operation capabilities validate targets and idle limits before dispatch', () => {
  for (const request of [
    { capability: 'startLocalProviderInstallation', args: ['runtime'] },
    { capability: 'startLocalProviderInstallation', args: ['model', 'catalog-model'] },
    { capability: 'cancelLocalProviderInstallation', args: ['job-id'] },
    { capability: 'discardLocalProviderInstallation', args: ['model', 'catalog-model'] },
    { capability: 'discardLocalProviderInstallation', args: ['runtime'] },
    { capability: 'setLocalProviderIdleTtl', args: [0] },
    { capability: 'setLocalProviderIdleTtl', args: [86400] },
    { capability: 'setLocalProviderContext', args: ['catalog-model', null] },
    { capability: 'setLocalProviderContext', args: ['catalog-model', 32768] },
    { capability: 'getLocalProviderModelDetails', args: ['catalog-model'] },
    { capability: 'startLocalProviderModelMaintenance', args: ['catalog-model', 'verify'] },
    { capability: 'deleteLocalProviderModel', args: ['confirmation-token'] },
    { capability: 'checkLocalProviderRuntimeUpdate', args: [] },
    { capability: 'installLocalProviderRuntimeUpdate', args: [] },
    { capability: 'revertLocalProviderRuntime', args: [] },
  ]) {
    assert.equal(requiredDesktopCapabilityRequest(request).capability, request.capability);
  }
  for (const request of [
    { capability: 'startLocalProviderInstallation', args: ['shell'] },
    { capability: 'startLocalProviderInstallation', args: ['model'] },
    { capability: 'startLocalProviderInstallation', args: ['runtime', 'model'] },
    { capability: 'cancelLocalProviderInstallation', args: [''] },
    { capability: 'discardLocalProviderInstallation', args: ['model'] },
    { capability: 'discardLocalProviderInstallation', args: ['runtime', 'model'] },
    { capability: 'discardLocalProviderInstallation', args: ['download'] },
    { capability: 'setLocalProviderIdleTtl', args: [-1] },
    { capability: 'setLocalProviderIdleTtl', args: [86401] },
    { capability: 'setLocalProviderIdleTtl', args: ['0'] },
    { capability: 'setLocalProviderContext', args: ['', 8192] },
    { capability: 'setLocalProviderContext', args: ['catalog-model', '8192'] },
    { capability: 'setLocalProviderContext', args: ['catalog-model', 16383] },
    { capability: 'setLocalProviderContext', args: ['catalog-model', 8192.5] },
    { capability: 'startLocalProviderModelMaintenance', args: ['catalog-model', 'execute'] },
    { capability: 'deleteLocalProviderModel', args: [''] },
    { capability: 'installLocalProviderRuntimeUpdate', args: ['b10874'] },
  ]) {
    assert.throws(() => requiredDesktopCapabilityRequest(request));
  }
});
