import assert from 'node:assert/strict';
import test from 'node:test';
import { withPhoneApi } from './test-support/phone-api-rig.mjs';

const BROWSER_MEMBERS = [
  'remoteBrowserTabs',
  'remoteBrowserOpenTab',
  'remoteBrowserCloseTab',
  'onRemoteBrowserTabs',
  'browserHistorySearch',
  'browserCredentialSuggestions',
  'browserCredentialFill',
  'browserProfileImportSources',
  'browserProfileImportStart',
  'onBrowserProfileImportProgress',
];

test('a host without browserParity leaves the pane on its single stream', async () => {
  await withPhoneApi({}, async ({ ctx, api }) => {
    ctx.peerBrowserParity = false;
    for (const key of BROWSER_MEMBERS) assert.equal(api[key], undefined, `${key} is absent`);
    assert.equal(typeof api.remoteBrowserStream, 'function');
  });
});
