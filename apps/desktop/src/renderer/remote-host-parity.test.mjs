import assert from 'node:assert/strict';
import test from 'node:test';
import { settle, withPhoneApi } from './test-support/phone-api-rig.mjs';

const OLD_TRASH = 'Moving items to the trash is available in the desktop app only.';
const GATED = [
  'previewProjectFile',
  'localPageSource',
  'localPageUrl',
  'ghPrList',
  'ghPrDefaultBranch',
  'ghPrCreate',
  'ghPrView',
  'ghPrCheckout',
  'ghPrMerge',
  'ghPrDiff',
  'githubCliLoginOpenBrowser',
];

const handlers = {
  getUpdaterState: () => ({ status: 'ready' }),
  trashProjectEntry: () => undefined,
  submitToSession: () => true,
};

// The submit is interrupted the way a lost reply is: the call fails with the connection-interrupted code.
const lostReply = () => Object.assign(new Error('interrupted'), { code: 'MIXDOG_REMOTE_CONNECTION_INTERRUPTED' });

test('an old host (no remoteParity) keeps the inert members, and still sends with a stable id and replay', async () => {
  const submitted = [];
  const lostOnce = (params) => {
    submitted.push(params);
    return submitted.length === 1 ? Promise.reject(lostReply()) : true;
  };
  await withPhoneApi({ ...handlers, submitToSession: lostOnce }, async ({ ctx, api, calls }) => {
    ctx.updaterListeners = new Set();
    ctx.peerRemoteParity = false;
    // Node remote-shim-api.ts:546-567 -- the gated members read as absent unless `parity()` (:97, ctx.peerRemoteParity === true).
    for (const key of GATED) assert.equal(api[key], undefined, `${key} is absent`);
    // :400-404 -- without parity the updater answers are LEGACY_HOST_FALLBACKS (inert `disabled`), and nothing is called.
    assert.deepEqual({ ...(await api.getUpdaterState()) }, { status: 'disabled' });
    assert.deepEqual({ ...(await api.checkForDesktopUpdate()) }, { status: 'disabled' });
    assert.deepEqual({ ...(await api.showDesktopUpdate()) }, { status: 'disabled' });
    // :408 -- subscribeUpdaterState is always registered on ctx.updaterListeners (listenOn).
    const unsubscribe = api.subscribeUpdaterState(() => {});
    assert.equal(ctx.updaterListeners.size, 1);
    unsubscribe();
    assert.equal(ctx.updaterListeners.size, 0);
    // :415-418 -- without parity the trash refusal (remote-browser-fallbacks.ts:23) and the page release are local fallbacks.
    await assert.rejects(api.trashProjectEntry('/p', 'a.txt'), { message: OLD_TRASH });
    await api.browserReleasePage('page');
    // Without parity the send still carries a stable id and a lost reply is replayed with it: the id does not wait on flags that are
    // about unrelated calls, and the core dedupes a start by it, so the replay cannot double-submit.
    assert.equal(await api.submitToSession('s1', 'hello', {}), true);
    await settle();
    assert.deepEqual(
      calls.map((call) => call.method),
      ['submitToSession', 'submitToSession']
    );
    assert.equal(submitted.length, 2);
    assert.ok(submitted[0][2].id, 'the first send names its submission');
    assert.equal(submitted[1][2].id, submitted[0][2].id, 'the replay is the same submission');
  });
});

test('a new host (remoteParity) exposes the new members and retries submits with a stable id', async () => {
  let attempt = 0;
  const submitted = [];
  await withPhoneApi(
    {
      ...handlers,
      submitToSession: (params) => {
        submitted.push(params);
        attempt += 1;
        return attempt === 1 ? Promise.reject(lostReply()) : true;
      },
    },
    async ({ ctx, api, calls }) => {
      ctx.peerRemoteParity = true;
      for (const key of GATED) assert.equal(typeof api[key], 'function', `${key} is present`);
      assert.equal((await api.getUpdaterState()).status, 'ready');
      await api.trashProjectEntry('/p', 'a.txt');
      assert.deepEqual(
        calls.map((call) => call.method),
        ['getUpdaterState', 'trashProjectEntry']
      );
      // :444-451 -- with parity submitToSession adds a stable id (:449) and recoverableCreation replays the call after a lost reply with the same one (:450-451).
      assert.equal(await api.submitToSession('s1', 'hello', {}), true);
      assert.equal(submitted.length, 2);
      assert.ok(submitted[0][2].id);
      assert.equal(submitted[1][2].id, submitted[0][2].id);
    }
  );
});
