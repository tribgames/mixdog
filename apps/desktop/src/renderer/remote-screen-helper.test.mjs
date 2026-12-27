import assert from 'node:assert/strict';
import test from 'node:test';

import {
  createScreenHelperGrants,
  createScreenHelperInstall,
  EMPTY_SCREEN_HELPER_FORM,
  screenGrantSurfaceActive,
  screenHelperFormReady,
  screenHelperPanel,
  submitScreenHelperForm,
} from './remote-screen-helper.ts';
import { CREDUI_MAX_PASSWORD_LENGTH, CREDUI_MAX_USERNAME_LENGTH } from '../shared/remote-webrtc.ts';
import { generateSecureDesktopControllerKey, secureDesktopGrantPayload } from '../shared/secure-desktop-grant.ts';

const block = (patch = {}) => ({ offer: 'none', outcome: null, detail: null, issue: null, secure: null, ...patch });
const nonce = (byte) => Buffer.alloc(16, byte).toString('base64');

test('after a press the button waits for the PC, and nothing presses it for the person', async () => {
  const failed = block({ offer: 'update', outcome: 'failed', detail: 'x' });
  assert.deepEqual(screenHelperPanel(failed, true), { ...screenHelperPanel(failed, false), busy: true });
  assert.equal(screenHelperPanel(failed, false).busy, false);
  assert.equal(screenHelperPanel(block({ offer: 'update', outcome: 'declined' }), true).busy, false);
  assert.equal(screenHelperPanel(block(), true).busy, false, 'no button, nothing to hold');

  // Every status the PC can push, one after another: the install request is
  // sent only by an explicit call, never because a status said declined/failed.
  const sent = [];
  const request = createScreenHelperInstall({
    ensureKey: async () => ({ publicKey: 'PUB' }),
    send: (message) => sent.push(message) > 0,
  });
  for (const outcome of ['in-progress', 'declined', 'failed', 'declined', 'unavailable', 'other-user', 'installed']) {
    screenHelperPanel(block({ offer: 'update', outcome, detail: 'd' }), false);
  }
  assert.deepEqual(sent, []);
  assert.equal(await request(), true);
  assert.deepEqual(sent, [{ v: 1, kind: 'screen-helper-install', publicKey: 'PUB' }]);
});

test('the install request enrolls the pairing key, and fails if there is none to enroll', async () => {
  const sent = [];
  const send = (message) => {
    sent.push(message);
    return true;
  };
  assert.equal(
    await createScreenHelperInstall({ ensureKey: () => Promise.reject(new Error('no storage')), send })(),
    false
  );
  assert.deepEqual(sent, [], 'a key that could not be kept is never enrolled');
  assert.equal(
    await createScreenHelperInstall({ ensureKey: async () => ({ publicKey: 'K' }), send: () => false })(),
    false
  );
});

test('a grant for the current run is signed over nonce, challenge and epoch, and verifies', async () => {
  const key = await generateSecureDesktopControllerKey();
  const state = { epoch: 4, active: true, key };
  const sent = [];
  const grants = createScreenHelperGrants({
    key: async () => state.key,
    epoch: () => state.epoch,
    active: () => state.active,
    send: (message) => {
      sent.push(message);
      return true;
    },
  });
  const challenge = (epoch) => ({ epoch, nonce: nonce(1), challenge: nonce(2) });

  assert.equal(await grants.challenge(challenge(4)), 'sent');
  const [grant] = sent;
  assert.deepEqual(
    { ...grant, signature: undefined },
    { v: 1, kind: 'screen-helper-grant', epoch: 4, challenge: nonce(2), signature: undefined }
  );
  const publicKey = await crypto.subtle.importKey(
    'raw',
    Buffer.from(key.publicKey, 'base64url'),
    { name: 'ECDSA', namedCurve: 'P-256' },
    false,
    ['verify']
  );
  assert.equal(
    await crypto.subtle.verify(
      { name: 'ECDSA', hash: 'SHA-256' },
      publicKey,
      Buffer.from(grant.signature, 'base64'),
      secureDesktopGrantPayload(nonce(1), nonce(2), 4)
    ),
    true,
    'signed over nonce, challenge and the run epoch'
  );
});

test('a grant is not signed for another run, an inactive surface or a missing key', async () => {
  const key = await generateSecureDesktopControllerKey();
  const state = { epoch: 4, active: true, key };
  const sent = [];
  const grants = createScreenHelperGrants({
    key: async () => state.key,
    epoch: () => state.epoch,
    active: () => state.active,
    send: (message) => {
      sent.push(message);
      return true;
    },
  });
  const challenge = (epoch) => ({ epoch, nonce: nonce(1), challenge: nonce(2) });

  // A challenge for another run is stale, whichever way.
  assert.equal(await grants.challenge(challenge(3)), 'stale');
  assert.equal(await grants.challenge(challenge(5)), 'stale');
  state.epoch = null;
  assert.equal(await grants.challenge(challenge(4)), 'stale');
  state.epoch = 4;
  // Not the active, visible control surface: nothing is signed at all.
  state.active = false;
  assert.equal(await grants.challenge(challenge(4)), 'inactive');
  state.active = true;
  // No key for this pairing: it cannot answer, and does not invent one.
  state.key = null;
  assert.equal(await grants.challenge(challenge(4)), 'no-key');
  state.key = key;
  assert.deepEqual(sent, [], 'nothing was sent');
});

test('a grant is dropped if the run or the surface changed while it was being signed', async () => {
  const key = await generateSecureDesktopControllerKey();
  const state = { epoch: 2, active: true };
  const sent = [];
  let reached;
  const grants = createScreenHelperGrants({
    key: async () => key,
    epoch: () => state.epoch,
    active: () => state.active,
    send: (message) => sent.push(message) > 0,
    sign: async (..._args) => {
      reached?.();
      await new Promise((done) => setTimeout(done, 5));
      return 'c2ln';
    },
  });
  const challenge = { epoch: 2, nonce: nonce(1), challenge: nonce(2) };

  const midway = (change) =>
    new Promise((resolve) => {
      reached = () => change();
      grants.challenge(challenge).then(resolve);
    });
  assert.equal(await midway(() => (state.epoch = 3)), 'stale');
  state.epoch = 2;
  assert.equal(await midway(() => (state.active = false)), 'inactive');
  state.active = true;
  assert.deepEqual(sent, []);
  reached = undefined;
  assert.equal(await grants.challenge(challenge), 'sent');
  assert.equal(sent.length, 1);

  // A signing error or a channel that is gone answers nothing.
  const broken = createScreenHelperGrants({
    key: async () => key,
    epoch: () => 2,
    active: () => true,
    send: () => true,
    sign: async () => {
      throw new Error('x');
    },
  });
  assert.equal(await broken.challenge(challenge), 'failed');
  const closed = createScreenHelperGrants({
    key: async () => key,
    epoch: () => 2,
    active: () => true,
    send: () => false,
  });
  assert.equal(await closed.challenge(challenge), 'failed');
});

const deferred = () => {
  let release;
  const promise = new Promise((resolve) => (release = resolve));
  return { promise, release };
};

test('a challenge that went inactive while the key loaded signs and sends nothing', async () => {
  const key = await generateSecureDesktopControllerKey();
  const challenge = { epoch: 2, nonce: nonce(1), challenge: nonce(2) };
  {
    const state = { active: true };
    const load = deferred();
    const signed = [];
    const sent = [];
    const grants = createScreenHelperGrants({
      key: () => load.promise,
      epoch: () => 2,
      active: () => state.active,
      send: (message) => sent.push(message) > 0,
      sign: async () => {
        signed.push(1);
        return 'c2ln';
      },
    });
    const result = grants.challenge(challenge);
    state.active = false;
    load.release(key);
    assert.equal(await result, 'inactive');
    assert.deepEqual([signed.length, sent.length], [0, 0]);
  }
});

test('a challenge invalidated while the key loaded is not signed even if the surface is active again', async () => {
  const key = await generateSecureDesktopControllerKey();
  const challenge = { epoch: 2, nonce: nonce(1), challenge: nonce(2) };
  {
    const load = deferred();
    const signed = [];
    const grants = createScreenHelperGrants({
      key: () => load.promise,
      epoch: () => 2,
      active: () => true,
      send: () => true,
      sign: async () => {
        signed.push(1);
        return 'c2ln';
      },
    });
    const result = grants.challenge(challenge);
    grants.invalidate();
    load.release(key);
    assert.equal(await result, 'stale');
    assert.equal(signed.length, 0);
  }
});

test('a challenge invalidated during the signature is not sent, and the next one goes out', async () => {
  const key = await generateSecureDesktopControllerKey();
  const challenge = { epoch: 2, nonce: nonce(1), challenge: nonce(2) };
  {
    const hold = deferred();
    const sent = [];
    const grants = createScreenHelperGrants({
      key: async () => key,
      epoch: () => 2,
      active: () => true,
      send: (message) => sent.push(message) > 0,
      sign: () => hold.promise,
    });
    const result = grants.challenge(challenge);
    await new Promise((done) => setTimeout(done, 0));
    grants.invalidate();
    hold.release('c2ln');
    assert.equal(await result, 'stale');
    assert.deepEqual(sent, []);
    // The next challenge, begun after the transition, goes out.
    hold.release();
    const next = createScreenHelperGrants({
      key: async () => key,
      epoch: () => 2,
      active: () => true,
      send: () => true,
    });
    assert.equal(await next.challenge(challenge), 'sent');
  }
});

test('a grant goes out through the viewer its challenge came from, and is dropped if that viewer was replaced', async () => {
  const key = await generateSecureDesktopControllerKey();
  const challenge = { epoch: 2, nonce: nonce(1), challenge: nonce(2) };
  const first = { name: 'first', sent: [] };
  const second = { name: 'second', sent: [] };
  const state = { current: first };
  let release;
  const hold = new Promise((resolve) => (release = resolve));
  let slow = true;
  const grants = createScreenHelperGrants({
    key: async () => key,
    epoch: () => 2,
    active: () => true,
    origin: () => state.current,
    send: (message, origin) => origin.sent.push(message) > 0,
    sign: async () => (slow ? hold.then(() => 'c2ln') : 'c2ln'),
  });

  const swapped = grants.challenge(challenge, first);
  state.current = second;
  release();
  assert.equal(await swapped, 'stale');
  assert.deepEqual([first.sent.length, second.sent.length], [0, 0], 'nothing goes through either viewer');

  slow = false;
  assert.equal(await grants.challenge(challenge, second), 'sent');
  assert.deepEqual([first.sent.length, second.sent.length], [0, 1]);
  // A challenge from a viewer that is no longer current is dropped up front.
  assert.equal(await grants.challenge(challenge, first), 'stale');
  assert.equal(first.sent.length, 0);
});

test('a submit needs a bounded password (and the account name when asked), sends exactly that, and always empties the password', () => {
  const form = (patch = {}) => ({ ...EMPTY_SCREEN_HELPER_FORM, ...patch });

  // Password only: no account name rides along, even if one was typed before.
  assert.equal(screenHelperFormReady(form(), false), false, 'nothing typed');
  assert.equal(screenHelperFormReady(form({ password: 'pw' }), false), true);
  assert.deepEqual(submitScreenHelperForm(form({ password: 'pw', user: 'stale' }), false), {
    credential: { password: 'pw' },
    form: { password: '', user: 'stale' },
  });

  // With the account field: the name is required, trimmed, bounded and sent.
  assert.equal(screenHelperFormReady(form({ password: 'pw' }), true), false, 'the name is missing');
  assert.equal(screenHelperFormReady(form({ password: 'pw', user: '   ' }), true), false);
  assert.deepEqual(submitScreenHelperForm(form({ password: 'pw', user: ' PC\\admin ' }), true), {
    credential: { password: 'pw', user: 'PC\\admin' },
    form: { password: '', user: ' PC\\admin ' },
  });

  // Bounded like the wire: one more than Windows allows is not submitted.
  const long = 'a'.repeat(CREDUI_MAX_PASSWORD_LENGTH + 1);
  assert.equal(screenHelperFormReady(form({ password: 'a'.repeat(CREDUI_MAX_PASSWORD_LENGTH) }), false), true);
  assert.equal(screenHelperFormReady(form({ password: long }), false), false);
  assert.equal(
    screenHelperFormReady(form({ password: 'pw', user: 'u'.repeat(CREDUI_MAX_USERNAME_LENGTH) }), true),
    true
  );
  assert.equal(
    screenHelperFormReady(form({ password: 'pw', user: 'u'.repeat(CREDUI_MAX_USERNAME_LENGTH + 1) }), true),
    false
  );

  // Not ready: nothing is sent and the form is untouched.
  const typed = form({ password: long });
  assert.deepEqual(submitScreenHelperForm(typed, false), { credential: null, form: typed });
});

test('the sheet’s request carries the Windows password: an install offer as an install, an update offer as an enroll', async () => {
  const sent = [];
  const request = createScreenHelperInstall({
    ensureKey: async () => ({ publicKey: 'PUB' }),
    send: (message) => sent.push(message) > 0,
  });
  const credential = { password: 'pw' };
  assert.equal(await request('install', credential), true);
  assert.equal(await request('update', { password: 'pw2', user: 'PC\\admin' }), true);
  assert.deepEqual(sent, [
    { v: 1, kind: 'screen-helper-install', publicKey: 'PUB', credential: { password: 'pw' } },
    { v: 1, kind: 'screen-helper-enroll', publicKey: 'PUB', credential: { password: 'pw2', user: 'PC\\admin' } },
  ]);
  // Both survive the shared encoder/reader (bounds and all).
  const {
    encodeRemoteWebrtcScreenHelperInstall,
    encodeRemoteWebrtcScreenHelperEnroll,
    parseRemoteWebrtcChannelFromClient,
  } = await import('../shared/remote-webrtc.ts');
  const key = (await generateSecureDesktopControllerKey()).publicKey;
  assert.deepEqual(
    parseRemoteWebrtcChannelFromClient(encodeRemoteWebrtcScreenHelperInstall(key, { credential })).credential,
    credential
  );
  assert.doesNotThrow(() =>
    encodeRemoteWebrtcScreenHelperEnroll(key, { credential: { password: 'pw2', user: 'PC\\admin' } })
  );
});

test('only a shown, visible screen pane may sign a grant', () => {
  const visible = 'visible';
  assert.equal(
    screenGrantSurfaceActive({ kind: 'live', control: false }, visible),
    true,
    'the grant is what gives control'
  );
  assert.equal(screenGrantSurfaceActive({ kind: 'live', control: true }, visible), true);
  assert.equal(screenGrantSurfaceActive({ kind: 'blocked', reason: 'lock', dim: true }, visible), true);
  for (const view of [{ kind: 'connecting' }, { kind: 'failed' }, { kind: 'stopped', reason: 'other' }]) {
    assert.equal(screenGrantSurfaceActive(view, visible), false, view.kind);
  }
  assert.equal(screenGrantSurfaceActive({ kind: 'live', control: true }, 'hidden'), false);
  assert.equal(screenGrantSurfaceActive({ kind: 'blocked', reason: 'uac', dim: true }, 'hidden'), false);
});
