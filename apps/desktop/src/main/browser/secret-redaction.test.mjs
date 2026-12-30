import assert from 'node:assert/strict';
import test from 'node:test';

import { createSavedLoginRegistry } from '../saved-login-registry.ts';
import { createSecretInputs, REDACTED_MARKER, SAVED_LOGIN_MARKER, secretInputs } from '../secret-input.ts';
import { redactSecrets } from '../secret-markers.ts';
import { createSessionSecrets } from '../session-secrets.ts';
import { guardBrowserSecrets } from './agent-bridge.ts';

const PASSWORD = 'S3NT1NEL-echoed-password-61';
const signal = new AbortController().signal;
/** The marker rule itself (secret-markers.ts), longest secret first as the registries order them, for secrets of any
 *  length: the saved-login registry holds short ones. */
const redactWith =
  (...secrets) =>
  (text) =>
    redactSecrets(
      text,
      [...secrets].sort((a, b) => b.length - a.length),
      REDACTED_MARKER
    );

test('a page that echoes the filled password returns [redacted] to the model, whichever tab it reads', async () => {
  assert.equal(REDACTED_MARKER, '[redacted]');
  secretInputs.remember('s-echo', PASSWORD);
  try {
    const page = async () => ({
      text: `URL: https://shop.example/account\n- textbox "Password" value=${PASSWORD}\nconsole: ${PASSWORD}`,
    });
    const reply = await guardBrowserSecrets({ action: 'snapshot', session_id: 's-echo' }, signal, page);
    assert.equal(
      reply.text,
      'URL: https://shop.example/account\n- textbox "Password" value=[redacted]\nconsole: [redacted]'
    );
    // An error message travels the same way.
    await assert.rejects(
      guardBrowserSecrets({ action: 'evaluate', session_id: 's-echo' }, signal, async () => {
        throw new Error(`ReferenceError near ${PASSWORD}`);
      }),
      (error) => error.message === 'ReferenceError near [redacted]'
    );
    // Another session is untouched, and so is output without the secret.
    const other = await guardBrowserSecrets({ action: 'snapshot', session_id: 's-other' }, signal, async () => ({
      text: PASSWORD,
    }));
    assert.equal(other.text, PASSWORD);
    const plain = await guardBrowserSecrets({ action: 'snapshot', session_id: 's-echo' }, signal, async () => ({
      text: 'hello',
    }));
    assert.equal(plain.text, 'hello');
  } finally {
    secretInputs.forget('s-echo');
  }
  // Cleared when the session ends.
  const after = await guardBrowserSecrets({ action: 'snapshot', session_id: 's-echo' }, signal, async () => ({
    text: PASSWORD,
  }));
  assert.equal(after.text, PASSWORD);
});

test('the registry keeps every non-empty secret of a session until it ends and searches replies for those long enough', () => {
  const inputs = createSecretInputs();
  inputs.remember('s1', '731');
  inputs.remember('s1', '');
  assert.deepEqual(inputs.secretsOf('s1'), ['731'], 'a three-character value is kept, an empty one is not');
  assert.equal(
    inputs.redact('s1', 'cvv 731 ok, [lines 1-731]'),
    'cvv 731 ok, [lines 1-731]',
    'too short to search for'
  );
  // The 65th value (and every later one) leaves the first in place.
  for (let n = 1; n < 100; n += 1) inputs.remember('s1', `secret-${String(n).padStart(3, '0')}`);
  assert.equal(inputs.secretsOf('s1').length, 100);
  assert.equal(
    inputs.redact('s1', 'x 731 y secret-001 z secret-064 w secret-099'),
    'x 731 y [redacted] z [redacted] w [redacted]'
  );
  // A secret holding a shorter one is replaced whole, whichever came first.
  inputs.remember('s1', 'secret-0012');
  assert.equal(inputs.redact('s1', 'n secret-0012 m'), 'n [redacted] m');
  inputs.forget('s1');
  assert.deepEqual(inputs.secretsOf('s1'), []);
  assert.equal(inputs.redact('s1', 'n secret-0012'), 'n secret-0012');
});

test('the boxes of a code filled one character each are kept but only the code they spell is searched for', () => {
  const inputs = createSecretInputs();
  for (const character of 'DC1T5E2A') inputs.remember('s1', character);
  inputs.remember('s1', 'DC1T5E2A');
  const ordinary = 'UNTRUSTED PAGE CONTENT\n[p1-s2-e3] textbox\n[lines 1-250] {"maxResults":5}';
  assert.equal(inputs.redact('s1', ordinary), ordinary);
  assert.equal(inputs.redact('s1', 'code DC1T5E2A accepted'), 'code [redacted] accepted');
});

import { createBrowserCredentialFill } from './credential-autofill.ts';

test("the toolkit's credential fill registers a typed secret with the owning session — end to end, usernames never", async () => {
  const { browserCredentialFillHost } = await import('./credential-fill-host.ts');
  const PW = 'S3NT1NEL-toolkit-pw-77';
  const remembered = new Set();
  const state = {
    rememberSecret: (_guest, value) => remembered.add(value),
    forgetSecret: (_guest, value) => remembered.delete(value),
    redactText: (_guest, value) => String(value),
  };
  const guest = { getURL: () => 'https://shop.example/login', isDestroyed: () => false };
  const sessions = {
    sessionIdForGuest: (page) => (page === guest ? 's-toolkit' : undefined),
    currentGuest: () => guest,
  };
  const cdp = {
    call: async (_guest, method, params) => {
      if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'main', loaderId: 'L1' } } };
      if (method === 'Page.createIsolatedWorld') return { executionContextId: 7 };
      if (method === 'DOM.resolveNode') return { object: { objectId: `node-${params.backendNodeId}` } };
      if (method === 'Runtime.releaseObjectGroup') return {};
      return { result: { value: { filled: true } } };
    },
  };
  const service = createBrowserCredentialFill(browserCredentialFillHost(state, cdp, sessions));
  const base = { document: 'main:L1', url: 'https://shop.example/login' };
  try {
    await service.fillSecretField(guest, {
      ...base,
      form: 'username',
      value: 'data-team',
      targets: [{ node: 1, type: 'email' }],
    });
    assert.deepEqual(secretInputs.secretsOf('s-toolkit'), [], 'a username is no secret');
    assert.deepEqual([...remembered], []);
    await service.fillSecretField(guest, {
      ...base,
      form: 'password',
      value: PW,
      targets: [{ node: 2, type: 'password' }],
    });
    assert.deepEqual(secretInputs.secretsOf('s-toolkit'), [PW], 'the session now knows it');
    assert.deepEqual([...remembered], [PW], 'and so does the page');
    // Any later output of that session hides it, never the username.
    const reply = await guardBrowserSecrets({ action: 'snapshot', session_id: 's-toolkit' }, signal, async () => ({
      text: `signed in as data-team; password echo ${PW}`,
    }));
    assert.equal(reply.text, 'signed in as data-team; password echo [redacted]');
  } finally {
    secretInputs.forget('s-toolkit');
  }
});

test('saved-login passwords are redacted whole, longest first, before session secrets; forget clears focus', () => {
  const inputs = createSecretInputs();
  const turn = { sessionId: 's2', turnId: 1, ownerId: '0123456789abcdef0123456789abcdef0123' };
  inputs.remember('s1', 'Pa55wo');
  assert.equal(inputs.rememberSavedLogin(turn, ['Pa55word', 'Pa55word-long']), true);
  assert.equal(
    inputs.redact('s1', 'a Pa55word-long b Pa55word c Pa55wo'),
    'a [saved login] b [saved login] c [redacted]'
  );
  assert.equal(inputs.redact('s3', 'Pa55word Pa55wo'), '[saved login] Pa55wo', 'saved logins for every session');
  // A short password is held too; an empty spelling hides nothing and is skipped.
  assert.equal(inputs.rememberSavedLogin(turn, ['abc', '']), true);
  assert.equal(inputs.redact('s3', 'abc and more'), '[saved login] and more');
  inputs.armFocus('s1');
  inputs.clearFocus('s1');
  assert.equal(inputs.focusArmed('s1'), false);
  inputs.armFocus('s1');
  inputs.forget('s1');
  assert.equal(inputs.focusArmed('s1'), false);
  assert.deepEqual(inputs.secretsOf('s1'), []);
});

test('a marker is opaque to every redaction: redacting twice is redacting once, and no redactor rewrites another’s marker', () => {
  assert.equal(SAVED_LOGIN_MARKER, '[saved login]');
  const turn = { sessionId: 's2', turnId: 1, ownerId: '0123456789abcdef0123456789abcdef0123' };
  const twice = (redact, text) => {
    const once = redact(text);
    assert.equal(redact(once), once, `redacting twice changes ${JSON.stringify(text)}`);
    return once;
  };

  // A one-character secret: the letters of a marker already written are not the secret.
  const redactSingle = redactWith('e');
  assert.equal(twice(redactSingle, 'e [redacted] e'), '[redacted] [redacted] [redacted]');
  assert.equal(twice(redactSingle, 'see [saved login]'), 's[redacted][redacted] [saved login]');
  assert.equal(redactSingle(redactSingle(redactSingle('e'))), '[redacted]');

  // Overlapping secrets: a later one never matches inside the marker an earlier one wrote.
  const redactOverlapping = redactWith('abc', 'bcd', 'red', 'cted');
  assert.equal(twice(redactOverlapping, 'abcd red'), '[redacted]d [redacted]');
  assert.equal(twice(redactOverlapping, 'abc red [redacted] cted'), '[redacted] [redacted] [redacted] [redacted]');
  const registry = createSavedLoginRegistry();
  assert.equal(registry.rememberSavedLogin(turn, ['abc', 'ab', 'bc', 'ed']), true);
  const redactSaved = (text) => registry.redact(text);
  assert.equal(twice(redactSaved, 'abcbc ab ed'), '[saved login][saved login] [saved login] [saved login]');

  // A marker written by one redactor survives the other, in either order.
  assert.equal(redactSaved('[redacted] [saved login] ed'), '[redacted] [saved login] [saved login]');
  const inputs = createSecretInputs();
  inputs.remember('s1', 'saved login');
  inputs.remember('s1', 'redacted');
  assert.equal(inputs.rememberSavedLogin(turn, ['ac', 'Pa55word']), true);
  const redactAll = (text) => inputs.redact('s1', text);
  assert.equal(
    twice(redactAll, 'Pa55word [redacted] [saved login] saved login ac'),
    '[saved login] [redacted] [saved login] [redacted] [saved login]'
  );
});

test('a secret next to a marker is still redacted', () => {
  const inputs = createSecretInputs();
  const turn = { sessionId: 's2', turnId: 1, ownerId: '0123456789abcdef0123456789abcdef0123' };
  inputs.remember('s1', 'secret');
  inputs.remember('s1', 'cipher');
  assert.equal(inputs.redact('s1', 'secret[redacted]secret'), '[redacted][redacted][redacted]');
  assert.equal(inputs.redact('s1', 'cipher[saved login]cipher'), '[redacted][saved login][redacted]');
  assert.equal(inputs.rememberSavedLogin(turn, ['pw']), true);
  assert.equal(
    inputs.redact('s1', 'pw[redacted]pw[saved login]pw'),
    '[saved login][redacted][saved login][saved login][saved login]'
  );
});

test('a secret that contains or spans marker text is still redacted, and redacting twice is once', () => {
  const twice = (redact, text) => {
    const once = redact(text);
    assert.equal(redact(once), once, `redacting twice changes ${JSON.stringify(text)}`);
    return once;
  };
  const secrets = createSessionSecrets();
  secrets.remember('s1', 'prefix[redacted]suffix');
  secrets.remember('s1', 'secret');
  secrets.remember('s1', 'k[saved');
  const redact = (text) => secrets.redact('s1', text);
  assert.equal(twice(redact, 'pw=prefix[redacted]suffix'), 'pw=[redacted]');
  assert.equal(twice(redact, 'pw=prefix[redacted]suffix secret [redacted]'), 'pw=[redacted] [redacted] [redacted]');
  assert.equal(twice(redact, 'k[saved login]'), '[redacted]', 'a marker the secret overlaps is taken in whole');

  const registry = createSavedLoginRegistry();
  const turn = { sessionId: 's2', turnId: 1, ownerId: '0123456789abcdef0123456789abcdef0123' };
  assert.equal(registry.rememberSavedLogin(turn, ['pass[saved login]word', 'a']), true);
  assert.equal(
    twice((text) => registry.redact(text), 'x pass[saved login]word a [saved login]'),
    'x [saved login] [saved login] [saved login]'
  );

  const inputs = createSecretInputs();
  inputs.remember('s1', 'prefix[redacted]suffix');
  assert.equal(inputs.rememberSavedLogin(turn, ['pass[saved login]word']), true);
  assert.equal(
    twice((text) => inputs.redact('s1', text), 'prefix[redacted]suffix pass[saved login]word'),
    '[redacted] [saved login]'
  );
});

test('a replacement that rebuilds a secret is redacted again until none shows outside the markers', () => {
  const twice = (redact, text) => {
    const once = redact(text);
    assert.equal(redact(once), once, `redacting twice changes ${JSON.stringify(text)}`);
    return once;
  };
  // The marker that replaces the second `a[redacted]` joins the `a` before it.
  const secrets = createSessionSecrets();
  secrets.remember('s1', 'a[redacted]');
  const redact = (text) => secrets.redact('s1', text);
  assert.equal(twice(redact, 'aa[redacted]'), '[redacted]');
  assert.equal(twice(redact, 'aaaa[redacted] x'), '[redacted] x');

  const registry = createSavedLoginRegistry();
  const turn = { sessionId: 's2', turnId: 1, ownerId: '0123456789abcdef0123456789abcdef0123' };
  assert.equal(registry.rememberSavedLogin(turn, ['a[saved login]']), true);
  assert.equal(
    twice((text) => registry.redact(text), 'aa[saved login] x'),
    '[saved login] x'
  );

  // A secret that only partly overlaps a marker takes it in whole; none is left broken.
  const redactPartial = redactWith('d]x');
  assert.equal(twice(redactPartial, 'a [redacted]x'), 'a [redacted]');
  assert.equal(twice(redactPartial, 'a [saved login]d]x'), 'a [saved login][redacted]');
  // A secret found only across two adjacent markers is made of marker text, not of a secret.
  assert.equal(twice(redactWith('d]x', 'd][r'), '[redacted][redacted]'), '[redacted][redacted]');

  // A secret that starts with a marker.
  const prefixed = createSessionSecrets();
  prefixed.remember('s1', '[redacted]suffix');
  prefixed.remember('s1', 'secret');
  const redactPrefixed = (text) => prefixed.redact('s1', text);
  assert.equal(twice(redactPrefixed, 'x [redacted]suffix secret [redacted]'), 'x [redacted] [redacted] [redacted]');
  // The marker written for the secret joins the text after it into the secret again.
  assert.equal(twice(redactPrefixed, '[redacted]suffixsuffix'), '[redacted]');

  // Both redactors together: each leaves the other's marker alone.
  const inputs = createSecretInputs();
  inputs.remember('s1', 'a[redacted]');
  assert.equal(inputs.rememberSavedLogin(turn, ['pw']), true);
  assert.equal(
    twice((text) => inputs.redact('s1', text), 'aa[redacted] pw [saved login]'),
    '[redacted] [saved login] [saved login]'
  );
});

test('request bindings: a page binding and a window binding never answer for each other; bad targets bind nothing', () => {
  const inputs = createSecretInputs();
  const id = 'secret_0123456789abcdef';
  assert.equal(inputs.bindComputer(id, { sessionId: 's1', windowId: 'hwnd 0x2', ref: 'e7' }), false);
  assert.equal(inputs.bindComputer(id, { sessionId: 's1', windowId: 'h'.repeat(129), ref: 'e7' }), false);
  assert.equal(inputs.bindComputer(id, { sessionId: '', windowId: 'hwnd:0x2', ref: 'e7' }), false);
  assert.equal(inputs.computerBinding(id), null);
  assert.equal(inputs.bindComputer(id, { sessionId: 's1', windowId: 'hwnd:0x2', ref: 'e7' }), true);
  assert.equal(inputs.binding(id), null);
  assert.deepEqual(inputs.computerBinding(id), { sessionId: 's1', windowId: 'hwnd:0x2', ref: 'e7' });
  assert.equal(inputs.bind('bad', { sessionId: 's1', pageId: 'p', origin: 'o', form: 'otp', document: 'd' }), false);
  inputs.bind(id, { sessionId: 's1', pageId: 'p', origin: 'o', form: 'otp', document: 'd' });
  assert.equal(inputs.computerBinding(id), null);
  assert.equal(inputs.binding(id)?.pageId, 'p');
  inputs.provide(id, 'value');
  inputs.discard(id);
  assert.equal(inputs.has(id), false);
  assert.equal(inputs.binding(id), null);
});
