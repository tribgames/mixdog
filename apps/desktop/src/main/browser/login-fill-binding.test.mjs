import assert from 'node:assert/strict';
import test from 'node:test';

import { registerSignIn } from '../host/browser-engine/signin.ts';
import { createSecretInputs, secretInputs } from '../secret-input.ts';
import { formActions } from './actions/forms.ts';
import { createBrowserCredentialFill } from './credential-autofill.ts';
import { createBrowserHostAgent, fillBoundLogin, handoffPageFacts } from './host-agent.ts';

const BIND = 'secret_login-0123456789';
const CREDENTIAL = 'c'.repeat(24);
const SENTINEL = 'S3NT1NEL-saved-login-77';
const LOGIN = 'https://bank.example/login';
const EVIL = 'https://evil.example/login';
/** The main frame's document the bound page shows (frame id : loader id). */
const DOCUMENT = 'main:L1';
/** The load that document came from. */
const LOAD = 'p1:1';
const loadId = () => LOAD;
/** The password and username elements bound at request time. */
const TARGETS = [
  { node: 42, type: 'password' },
  { node: 43, type: 'text' },
];

/** A refusal answered for the card to word (never a raw error). */
async function pageChanged(promise, message) {
  assert.deepEqual(await promise, { usernameFilled: false, passwordFilled: false, reason: 'page-changed' }, message);
}

/** A guest whose address is whatever `at.url` holds. */
function page(at) {
  return { getURL: () => at.url, isDestroyed: () => false };
}

/** The real isolated fill over a CDP port that records what was dispatched;
 *  `onSent(method)` runs once a call went out (a navigation can follow it). */
function isolatedFill(onSent = () => {}) {
  const sent = [];
  const fill = createBrowserCredentialFill({
    cdp: {
      call: async (_guest, method, params, _signal, options) => {
        options.beforeDispatch();
        sent.push({ method, params });
        onSent(method);
        if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'main', loaderId: 'L1' } } };
        if (method === 'Page.createIsolatedWorld') return { executionContextId: 7 };
        if (method === 'DOM.resolveNode') return { object: { objectId: `node-${params.backendNodeId}` } };
        if (method === 'Runtime.releaseObjectGroup') return {};
        return { result: { value: { filled: true, usernameFilled: true } } };
      },
    },
    rememberSecret() {},
    forgetSecret() {},
    redactText: (_guest, text) => text,
  });
  const credentialsSent = () =>
    sent.some(({ method, params }) => method === 'Runtime.callFunctionOn' && JSON.stringify(params).includes(SENTINEL));
  return { fill, sent, credentialsSent };
}

/** The vault read: `during()` runs while it is being read (a navigation, say). */
function vault(during = () => {}) {
  const reads = [];
  return {
    reads,
    useCredential: async (url, id, use) => {
      reads.push([url, id]);
      during();
      return use({ username: 'data-team', password: SENTINEL });
    },
  };
}

test("a login takeover's saved logins are offered and bound only for a page on its origin", async () => {
  const inputs = createSecretInputs();
  const at = { url: LOGIN };
  const host = (guest) => ({
    guest: () => guest,
    pageId: () => 'p1',
    document: async () => DOCUMENT,
    loadId,
    // Request time binds the password and username elements the fill writes.
    inspect: async (_guest, request) => {
      assert.equal(request.form, 'login');
      return { form: 'login', targets: TARGETS, document: DOCUMENT };
    },
    accounts: async () => [{ id: CREDENTIAL, label: 'd•••m' }],
  });
  assert.deepEqual(
    await handoffPageFacts(
      host(page(at)),
      's1',
      'login_accounts',
      { url: 'https://bank.example/signin', request_id: BIND },
      undefined,
      inputs
    ),
    { accounts: [{ id: CREDENTIAL, label: 'd•••m' }] }
  );
  assert.deepEqual(inputs.binding(BIND), {
    sessionId: 's1',
    pageId: 'p1',
    document: DOCUMENT,
    loadId: LOAD,
    origin: 'https://bank.example',
    form: 'login',
    targets: TARGETS,
    offer: 'bound',
  });
  const other = 'secret_login-9876543210';
  assert.deepEqual(
    await handoffPageFacts(
      host(page({ url: EVIL })),
      's1',
      'login_accounts',
      { url: LOGIN, request_id: other },
      undefined,
      inputs
    ),
    { accounts: [] },
    'the session page is elsewhere: nothing to fill, nothing offered'
  );
  assert.equal(inputs.binding(other), null);
});

test('the saved-login fill goes to the bound page only, and a navigation after the URL check sends nothing to the new origin', async () => {
  const bind = (inputs) =>
    inputs.bind(BIND, {
      sessionId: 's1',
      pageId: 'p1',
      document: DOCUMENT,
      loadId: LOAD,
      origin: 'https://bank.example',
      form: 'login',
      targets: TARGETS,
    });
  const selected = {
    getURL: () => 'https://bank.example/elsewhere',
    isDestroyed: () => assert.fail('never the selected tab'),
  };
  const pages = (bound) => (_session, pageId) => (pageId === 'p1' ? bound : selected);

  // A navigation while the vault is read.
  let inputs = createSecretInputs();
  bind(inputs);
  let at = { url: LOGIN };
  let iso = isolatedFill();
  let v = vault(() => {
    at.url = EVIL;
  });
  await pageChanged(
    fillBoundLogin(
      { pageById: pages(page(at)), loadId, useCredential: v.useCredential, fill: iso.fill.fillSecretField },
      's1',
      BIND,
      CREDENTIAL,
      undefined,
      inputs
    )
  );
  assert.deepEqual(v.reads, [[LOGIN, CREDENTIAL]], 'the vault was asked for the checked page');
  assert.deepEqual(iso.sent, [], 'nothing was dispatched');

  // A navigation after the post-vault check, just before the fill reaches the page.
  at = { url: LOGIN };
  iso = isolatedFill((method) => {
    if (method === 'Page.createIsolatedWorld') at.url = EVIL;
  });
  await pageChanged(
    fillBoundLogin(
      { pageById: pages(page(at)), loadId, useCredential: vault().useCredential, fill: iso.fill.fillSecretField },
      's1',
      BIND,
      CREDENTIAL,
      undefined,
      inputs
    )
  );
  assert.equal(iso.credentialsSent(), false, 'no credential reached the new origin');

  // The bound page left the origin before anything ran, or another session asks.
  at = { url: EVIL };
  v = vault();
  await pageChanged(
    fillBoundLogin(
      { pageById: pages(page(at)), loadId, useCredential: v.useCredential, fill: iso.fill.fillSecretField },
      's1',
      BIND,
      CREDENTIAL,
      undefined,
      inputs
    )
  );
  at = { url: LOGIN };
  await pageChanged(
    fillBoundLogin(
      { pageById: pages(page(at)), loadId, useCredential: v.useCredential, fill: iso.fill.fillSecretField },
      's2',
      BIND,
      CREDENTIAL,
      undefined,
      inputs
    )
  );
  assert.deepEqual(v.reads, [], 'the vault is not read for a page that cannot take the login');

  // Still there: filled into the bound page, and the binding is used up.
  iso = isolatedFill();
  const filled = await fillBoundLogin(
    { pageById: pages(page(at)), loadId, useCredential: vault().useCredential, fill: iso.fill.fillSecretField },
    's1',
    BIND,
    CREDENTIAL,
    undefined,
    inputs
  );
  assert.equal(filled.passwordFilled, true);
  assert.equal(iso.credentialsSent(), true);
  assert.equal(inputs.binding(BIND), null);
  inputs = createSecretInputs();
  await pageChanged(
    fillBoundLogin(
      { pageById: pages(page(at)), loadId, useCredential: vault().useCredential, fill: iso.fill.fillSecretField },
      's1',
      BIND,
      CREDENTIAL,
      undefined,
      inputs
    ),
    'never bound: no page to fill'
  );
  // A failure that is no page change (a login of another site, say) stays an error.
  inputs = createSecretInputs();
  bind(inputs);
  await assert.rejects(
    fillBoundLogin(
      {
        pageById: pages(page(at)),
        loadId,
        useCredential: async () => {
          throw new Error('savedAccount is not a stored login for https://bank.example');
        },
        fill: iso.fill.fillSecretField,
      },
      's1',
      BIND,
      CREDENTIAL,
      undefined,
      inputs
    ),
    /not a stored login/
  );
});

test('the saved-login fill refuses a login bound to no element, and answers a stale one as unfillable', async () => {
  const inputs = createSecretInputs();
  inputs.bind(BIND, {
    sessionId: 's1',
    pageId: 'p1',
    document: DOCUMENT,
    loadId: LOAD,
    origin: 'https://bank.example',
    form: 'login',
  });
  const iso = isolatedFill();
  const v = vault();
  const unfillable = { usernameFilled: false, passwordFilled: false, reason: 'password-field-unavailable' };
  assert.deepEqual(
    await fillBoundLogin(
      {
        pageById: () => page({ url: LOGIN }),
        loadId,
        useCredential: v.useCredential,
        fill: iso.fill.fillSecretField,
      },
      's1',
      BIND,
      CREDENTIAL,
      undefined,
      inputs
    ),
    unfillable
  );
  assert.deepEqual(v.reads, [], 'the vault is not read');
  assert.equal(iso.credentialsSent(), false);
});

test('a stored-login fill is held to the address checked before the vault read, not the page it went to', async () => {
  // The pane's fill (profile-host-methods.ts) checks the page, reads the
  // vault, then fills with that address bound.
  const at = { url: LOGIN };
  const iso = isolatedFill();
  const guest = page(at);
  const checked = guest.getURL();
  const v = vault(() => {
    at.url = EVIL;
  });
  await assert.rejects(
    v.useCredential(checked, CREDENTIAL, (credential) =>
      iso.fill.fillCredentialInGuest(guest, credential, undefined, checked)
    ),
    /page changed/
  );
  assert.deepEqual(iso.sent, [], 'nothing was dispatched to the page it navigated to');
});

/** A stand-in for every host part these fills never reach. */
const unused = new Proxy(() => unused, { get: (_target, key) => (key === 'then' ? undefined : unused) });

test('with saved logins turned off neither engine fills or names one, and the login card still does', async (t) => {
  const setting = { on: false };
  const guest = page({ url: LOGIN });
  const reads = [];
  const use = (fill) => fill({ username: 'data-team', password: SENTINEL }, CREDENTIAL);
  const record = { documentCommits: 1, loadGeneration: 1, agentEdits: false };
  const iso = isolatedFill();
  const filled = [];
  const agent = createBrowserHostAgent({
    hostId: 'host',
    base: {
      cdp: unused,
      partition: unused,
      linkedSignIns: unused,
      pageIdentity: unused,
      commandChains: new Map(),
      pendingReads: new Map(),
      state: { for: () => record, pageId: () => 'p1' },
      sessions: {
        onTurnFinished() {},
        onTurnForgotten() {},
        visibleGuests: () => [guest],
        backgroundPages: () => new Map(),
      },
      profileImporter: {
        useCredentialByAccount: async (_url, account, fill) => {
          reads.push(account);
          if (account !== 'data-team') throw new Error('not a stored login; stored: d•••m');
          return use(fill);
        },
        useCredential: async (_url, _id, fill) => use(fill),
      },
    },
    tools: {
      snapshots: unused,
      credentialFill: {
        ...iso.fill,
        fillCredentialInGuest: async (_guest, credential) => {
          filled.push(credential.password);
          return { usernameFilled: true, passwordFilled: true };
        },
      },
    },
    lifecycle: unused,
    tabs: unused,
    taskLifecycle: unused,
    retainGuest() {},
    autoSignInEnabled: () => setting.on,
  });
  const handlers = new Map();
  registerSignIn(
    { handleRequest: (method, handler) => handlers.set(method, handler), onClose() {} },
    {
      page: () => ({ guest, state: { pageId: 'p1', documentGeneration: 1, cdpSessions: new Map() } }),
      events: { flush() {}, facts: () => ({ pageId: 'p1' }) },
      redactKnown: (_id, text) => text,
      isEngineMode: () => true,
    },
    agent.signIn,
    unused
  );
  const engines = {
    core: (account) =>
      handlers.get('host/browser/credentials/fill')({ pageId: 'p1', account }, new AbortController().signal),
    desktop: (savedAccount) =>
      formActions.fill({
        guest,
        command: { action: 'fill', savedAccount },
        services: {
          credentials: { fillStored: agent.signIn.fillStored },
          state: { invalidateInteraction() {} },
          reply: { decorateRecovery: (reply) => reply },
        },
        refRecovery: {},
        actionSnapshot: async () => ({ text: 'settled' }),
      }),
  };
  for (const [name, fill] of Object.entries(engines)) {
    for (const account of ['data-team', 'nobody']) {
      await assert.rejects(fill(account), (error) => {
        assert.match(error.message, /^The user turned off .*handoff_user takeover with purpose:"login"\.$/, name);
        return true;
      });
    }
  }
  assert.deepEqual([reads, filled], [[], []], 'the vault is not read');

  t.after(() => secretInputs.discard(BIND));
  secretInputs.bind(BIND, {
    sessionId: 's1',
    pageId: 'p1',
    document: DOCUMENT,
    loadId: LOAD,
    origin: 'https://bank.example',
    form: 'login',
    targets: TARGETS,
  });
  assert.equal((await agent.loginFill('s1', BIND, CREDENTIAL)).passwordFilled, true, 'the user’s own choice');
  assert.equal(iso.credentialsSent(), true);

  setting.on = true;
  for (const fill of Object.values(engines)) await fill('data-team');
  assert.deepEqual(filled, [SENTINEL, SENTINEL]);
  for (const fill of Object.values(engines)) await assert.rejects(fill('nobody'), /stored: d•••m/);
});
