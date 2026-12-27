import assert from 'node:assert/strict';
import test from 'node:test';

const base = { newTaskDefault: 'branch', branchPrefix: 'mixdog/', sizeWarnBytes: 1, autoCleanup: false };
// The host: its stored value, and the saves it has been sent but not yet answered.
let host = { ...base };
const saves = [];
const setupListeners = new Set();
globalThis.window = {
  addEventListener: (_type, listener) => setupListeners.add(listener),
  removeEventListener: (_type, listener) => setupListeners.delete(listener),
  mixdogDesktop: {
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'getWorktreeSettings') return { value: { ...host } };
      const answer = Promise.withResolvers();
      saves.push({ patch: args[0], ...answer });
      return answer.promise;
    },
  },
};
globalThis.document = { addEventListener() {} };
const store = await import('./worktree-settings-store.ts');
const settle = () => new Promise((r) => setImmediate(r));
/** Answers the oldest save the host has been sent. */
const accept = async () => {
  await settle();
  const save = saves.shift();
  host = { ...host, ...save.patch };
  save.resolve({ value: { ...host } });
  await settle();
};
const reject = async () => {
  await settle();
  saves.shift().reject(new Error('rejected'));
  await settle();
};

test('a save shows at once and keeps the saved value; a rejected one restores', async () => {
  await store.loadWorktreeSettings();
  let notified = 0;
  store.subscribeWorktreeSettings(() => notified++);
  store.saveWorktreeSettings({ autoCleanup: true });
  assert.equal(store.peekWorktreeSettings().autoCleanup, true);
  await accept();
  assert.equal(store.peekWorktreeSettings().autoCleanup, true);
  store.saveWorktreeSettings({ branchPrefix: 'bad/' });
  assert.equal(store.peekWorktreeSettings().branchPrefix, 'bad/');
  await reject();
  assert.equal(store.peekWorktreeSettings().branchPrefix, 'mixdog/');
  assert.equal(store.peekWorktreeSettingsProblems().save, 'rejected');
  // Each save shows; only the rejected one changes the page again.
  assert.equal(notified, 3);
});

test('two saves that both fail roll back to the last confirmed value, not to each other', async () => {
  const confirmed = { ...store.peekWorktreeSettings() };
  store.saveWorktreeSettings({ branchPrefix: 'a/' });
  store.saveWorktreeSettings({ autoCleanup: !confirmed.autoCleanup });
  assert.equal(store.peekWorktreeSettings().branchPrefix, 'a/');
  assert.equal(store.peekWorktreeSettings().autoCleanup, !confirmed.autoCleanup);
  // The host answers one save at a time, in order.
  await settle();
  assert.equal(saves.length, 1);
  await reject();
  // A failed: its change is gone, B's still shows while it is unanswered.
  assert.equal(store.peekWorktreeSettings().branchPrefix, confirmed.branchPrefix);
  assert.equal(store.peekWorktreeSettings().autoCleanup, !confirmed.autoCleanup);
  await reject();
  assert.deepEqual(store.peekWorktreeSettings(), confirmed);
});
