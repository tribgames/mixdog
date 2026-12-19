import assert from 'node:assert/strict';
import test from 'node:test';

import {
  act,
  card,
  comment,
  dom,
  loginDesktop,
  loginTakeover,
  mount,
  secretRequest,
} from './test-support/approval-card-env.mjs';

/** A PC that takes the card's values into its one-shot slots. */
function secretDesktop(settings = {}) {
  const provided = [];
  return {
    provided,
    api: {
      provideSecretInput: async (requestId, value) => {
        provided.push([requestId, value]);
        return true;
      },
      readSettings: async () => settings,
    },
  };
}

test('the phone never takes a secret: "PC에서 입력하세요" with Cancel, no field, nothing relayed', async () => {
  const previous = dom.window.mixdogDesktop;
  dom.window.mixdogDesktop = { resolveToolApprovalForSession: async () => true };
  const c = card(secretRequest('p1', { origin: 'https://bank.example.com', form: 'password' }));
  const ui = await mount(c.element);
  try {
    assert.equal(ui.title(), 'Enter it on your PC');
    assert.equal(ui.doc.querySelector('input'), null, 'no field to type into');
    assert.deepEqual(ui.rows(), ['Cancel']);
    await ui.click(ui.button('Cancel'));
    assert.deepEqual(c.decisions, [{ approved: false, response: 'skip' }], 'an explicit cancel, never a silent skip');
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

test('a decision that could not be recorded says so without naming the app, and the card stays answerable', async () => {
  const c = card(comment, { resolve: async () => undefined });
  const ui = await mount(c.element);
  try {
    await ui.click(ui.button('Allow just once'));
    const text = ui.doc.querySelector('.error-notice, [role="alert"]')?.textContent || '';
    assert.equal(text, 'This decision could not be saved. Please try again.');
    assert.doesNotMatch(text, /Mixdog/);
    assert.equal(ui.button('Allow just once').disabled, false, 'an unrecorded decision can be tried again');
  } finally {
    await ui.done();
  }
});

test('a failed desktop secret submission keeps the card open and sends no decision', async () => {
  const previous = dom.window.mixdogDesktop;
  const attempts = [];
  dom.window.mixdogDesktop = {
    provideSecretInput: async (requestId, value) => {
      attempts.push([requestId, value]);
      throw new Error('desktop core connection interrupted');
    },
    readSettings: async () => ({}),
  };
  const request = secretRequest('p2', { origin: 'https://bank.example.com', form: 'password' });
  const c = card(request);
  const ui = await mount(c.element);
  try {
    const field = ui.doc.querySelector('.approval-secret');
    await ui.type(field, 'pw-123');
    await ui.click(ui.button('Enter'));
    assert.deepEqual(attempts, [[request.secret.requestId, 'pw-123']]);
    assert.deepEqual(c.decisions, [], 'the agent is not told a value was provided');
    assert.match(
      ui.doc.querySelector('.error-notice, [role="alert"]')?.textContent || '',
      /This PC could not take the value\. Please try again\./
    );
    assert.equal(field.value, '', 'the value is not kept in the field');
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

test('a sign-in secret asks 아이디 + 비밀번호 with the save box from saveChatLogins; values go only to the PC', async () => {
  const previous = dom.window.mixdogDesktop;
  for (const [settings, saves] of [
    [{}, true],
    [{ saveChatLogins: false }, false],
  ]) {
    const desktop = secretDesktop(settings);
    dom.window.mixdogDesktop = desktop.api;
    const request = secretRequest('s1', { origin: 'https://www.dart.fss.or.kr', form: 'login' });
    const c = card(request);
    const ui = await mount(c.element);
    try {
      assert.equal(ui.title(), 'fss.or.kr sign-in details');
      assert.equal(ui.doc.querySelector('.approval-who'), null, 'its own conversation: no who line');
      assert.equal(ui.doc.querySelector('.approval-preview-row'), null, 'the site is never repeated under the title');
      assert.equal(ui.doc.querySelector('.approval-plate-title').textContent, 'fss.or.kr');
      // Two fields, each named once by its placeholder: no caption above it, no note under the plate.
      assert.deepEqual(
        [...ui.doc.querySelectorAll('.approval-control input')].map((field) => field.placeholder),
        ['Username or email', 'Password']
      );
      assert.equal(ui.doc.querySelector('.approval-field-label, .approval-lock-line'), null);
      assert.deepEqual(ui.rows(), ['Skip', 'Enter']);
      const box = ui.doc.querySelector('.approval-check input');
      assert.equal(box.checked, saves, 'the save default follows the setting (on when unset)');
      const [user, password] = ui.doc.querySelectorAll('.approval-secret');
      await ui.type(user, 'data-team');
      await ui.type(password, 'pw-123');
      await ui.click(ui.button('Enter'));
      const id = request.secret.requestId;
      assert.deepEqual(desktop.provided, [
        [`${id}-username`, 'data-team'],
        ...(saves ? [[`${id}-save`, '1']] : []),
        [id, 'pw-123'],
      ]);
      assert.deepEqual(c.decisions, [{ approved: true, response: 'provide-secret' }], 'the decision holds no value');
    } finally {
      await ui.done();
    }
  }
  dom.window.mixdogDesktop = previous;
});

/** Submit a sign-in on a card whose settings read is `readSettings`; resolves
 *  with what the PC took and the failures the renderer reported. */
async function submitLoginWith(readSettings, beforeSubmit = async () => {}) {
  const previous = dom.window.mixdogDesktop;
  const desktop = secretDesktop();
  const diagnostics = [];
  dom.window.mixdogDesktop = {
    ...desktop.api,
    readSettings,
    rendererDiagnostic: (diagnostic) => diagnostics.push(diagnostic),
  };
  const request = secretRequest('s10', { origin: 'https://www.dart.fss.or.kr', form: 'login' });
  const c = card(request);
  const ui = await mount(c.element);
  try {
    const [user, password] = ui.doc.querySelectorAll('.approval-secret');
    await ui.type(user, 'data-team');
    await ui.type(password, 'pw-123');
    await ui.click(ui.button('Enter'));
    await beforeSubmit();
    return { provided: desktop.provided, diagnostics, id: request.secret.requestId };
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
}

test('a sign-in submitted before saveChatLogins loads never sends the save slot', async () => {
  let release;
  const pending = new Promise((resolve) => {
    release = resolve;
  });
  const { provided, id } = await submitLoginWith(
    () => pending,
    async () => release({ saveChatLogins: true })
  );
  assert.deepEqual(provided, [
    [`${id}-username`, 'data-team'],
    [id, 'pw-123'],
  ]);
});

test('a sign-in whose settings read fails never sends the save slot', async () => {
  const { provided, id } = await submitLoginWith(async () => {
    throw new TypeError('settings unreadable');
  });
  assert.deepEqual(provided, [
    [`${id}-username`, 'data-team'],
    [id, 'pw-123'],
  ]);
});

test('a failed saveChatLogins read offers no save box (never an "off" one) until an announcement reads the setting', async () => {
  const previous = dom.window.mixdogDesktop;
  const desktop = secretDesktop();
  const listeners = new Set();
  let read = async () => {
    throw new Error('core not ready');
  };
  dom.window.mixdogDesktop = {
    ...desktop.api,
    readSettings: () => read(),
    subscribeSettingsChanged: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
  const c = card(secretRequest('s11', { origin: 'https://www.dart.fss.or.kr', form: 'login' }));
  const ui = await mount(c.element);
  try {
    assert.equal(ui.doc.querySelector('.approval-check input'), null, 'unknown is not shown as off');
    read = async () => ({});
    await act(async () => {
      for (const listener of [...listeners]) listener({ scope: 'desktop' });
      await new Promise((done) => setTimeout(done, 0));
    });
    assert.equal(
      ui.doc.querySelector('.approval-check input').checked,
      true,
      'the stored default (on) once it arrives'
    );
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

test('a six-digit one-time code: one field, a paste fills it and enters it', async () => {
  const previous = dom.window.mixdogDesktop;
  const desktop = secretDesktop();
  dom.window.mixdogDesktop = desktop.api;
  const request = secretRequest('o1', { origin: 'https://accounts.example.com', form: 'otp', length: 6 });
  const c = card(request);
  const ui = await mount(c.element);
  try {
    assert.equal(ui.title(), 'example.com verification code, 6 digits');
    assert.deepEqual(ui.rows(), ['Cancel', 'Do it yourself', 'Enter']);
    const fields = [...ui.doc.querySelectorAll('.approval-control input')];
    assert.equal(fields.length, 1, 'one field');
    const input = ui.doc.querySelector('.approval-otp-input');
    assert.equal(fields[0], input);
    assert.equal(input.getAttribute('autocomplete'), 'one-time-code');
    assert.equal(input.placeholder, 'Verification code');
    await ui.type(input, '48');
    assert.deepEqual(desktop.provided, [], 'not entered before it is full');
    await ui.type(input, '482-190');
    assert.deepEqual(desktop.provided, [[request.secret.requestId, '482190']], 'full: entered at once');
    assert.deepEqual(c.decisions, [{ approved: true, response: 'provide-secret' }]);
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

test('an eight-digit one-time code keeps one field; 직접 하기 answers a skip the agent can tell apart', async () => {
  const previous = dom.window.mixdogDesktop;
  dom.window.mixdogDesktop = secretDesktop().api;
  const eight = card(secretRequest('o2', { form: 'otp', length: 8 }));
  const ui8 = await mount(eight.element);
  try {
    assert.equal(ui8.title(), 'Verification code, 8 digits');
    assert.equal(ui8.doc.querySelectorAll('.approval-control input').length, 1);
    await ui8.click(ui8.button('Do it yourself'));
    assert.deepEqual(eight.decisions, [{ approved: false, response: 'skip', reason: 'self' }]);
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui8.done();
  }
});

/** Every string React holds for the tree under `node`: each fiber's props and
 *  hook state (DOM nodes and fibers themselves skipped). */
function reactHeldStrings(node) {
  const key = Object.keys(node).find((name) => name.startsWith('__reactFiber$'));
  let root = node[key];
  while (root.return) root = root.return;
  const strings = [];
  const seen = new Set();
  const collect = (value, depth) => {
    if (typeof value === 'string') return void strings.push(value);
    if (!value || typeof value !== 'object' || depth > 6 || seen.has(value)) return;
    if (value instanceof dom.window.Node || 'stateNode' in value) return;
    seen.add(value);
    for (const entry of Object.values(value)) collect(entry, depth + 1);
  };
  const visit = (fiber) => {
    for (; fiber; fiber = fiber.sibling) {
      collect(fiber.memoizedProps, 0);
      for (let hook = fiber.memoizedState; hook && typeof hook === 'object'; hook = hook.next) {
        collect(hook.memoizedState, 0);
        if (!('next' in hook)) break;
      }
      visit(fiber.child);
    }
  };
  visit(root.child);
  return strings;
}

test('a typed secret or code is never React state, props or markup; submit reads the fields and clears them', async () => {
  const previous = dom.window.mixdogDesktop;
  const PASSWORD = 'S3NT1NEL-pw-77';
  const USER = 'S3NT1NEL-user';
  const CODE = '918273';
  for (const [secret, fill, finish] of [
    [
      { origin: 'https://bank.example', form: 'login' },
      async (ui) => {
        const [user, password] = ui.doc.querySelectorAll('.approval-secret');
        await ui.type(user, USER);
        await ui.type(password, PASSWORD);
        return [user, password];
      },
      (ui) => ui.click(ui.button('Enter')),
    ],
    [
      // Six of eight typed: still being typed when React is looked at.
      { origin: 'https://bank.example', form: 'otp', length: 8 },
      async (ui) => {
        const input = ui.doc.querySelector('.approval-otp-input');
        await ui.type(input, CODE);
        return [input];
      },
      // A paste completes it: read from the field and entered at once.
      (ui) => ui.type(ui.doc.querySelector('.approval-otp-input'), `${CODE}45`),
    ],
  ]) {
    const desktop = secretDesktop();
    dom.window.mixdogDesktop = desktop.api;
    const c = card(secretRequest(`n${secret.form}`, secret));
    const ui = await mount(c.element);
    try {
      const fields = await fill(ui);
      const held = reactHeldStrings(ui.doc.querySelector('.approval-prompt')).join('\n');
      for (const value of [PASSWORD, USER, CODE]) {
        assert.ok(!held.includes(value), `${secret.form}: React holds no typed value`);
        assert.ok(!ui.doc.documentElement.outerHTML.includes(value), `${secret.form}: no typed value in the markup`);
      }
      await finish(ui);
      const values = desktop.provided.map(([, value]) => value);
      assert.ok(values.includes(secret.form === 'otp' ? `${CODE}45` : PASSWORD), 'read from the field at submit');
      assert.deepEqual(c.decisions, [{ approved: true, response: 'provide-secret' }]);
      assert.ok(
        fields.every((field) => field.value === ''),
        'the fields are cleared once read'
      );
    } finally {
      await ui.done();
    }
  }
  dom.window.mixdogDesktop = previous;
});

test('a secret or sign-in card in the chat that delegated it names the asking session once; in its own chat, no who line', async () => {
  const previous = dom.window.mixdogDesktop;
  dom.window.mixdogDesktop = { ...loginDesktop().api, ...secretDesktop().api };
  const copy = {
    sessionId: 'sess_task',
    surfaceSessionId: 'sess_home_mailer',
    chain: [],
    handoff: { title: '예측' },
    requestedAt: Date.now(),
  };
  const names = (ui) => [...ui.doc.querySelectorAll('.approval-who .approval-chip-name')].map((n) => n.textContent);
  try {
    for (const request of [
      secretRequest('w1', { origin: 'https://dart.fss.or.kr', form: 'password' }, copy),
      loginTakeover('w2', copy),
    ]) {
      let ui = await mount(card(request, { agentMode: true, hostSessionId: 'sess_home_mailer' }).element);
      try {
        assert.deepEqual(names(ui), ['예측'], `${request.kind}: only the owner chip`);
        assert.equal(ui.doc.querySelector('.approval-service'), null, 'no site under the title');
        assert.equal(ui.doc.querySelector('.approval-who .approval-link'), null);
      } finally {
        await ui.done();
      }
      ui = await mount(card({ ...request, id: `${request.id}b` }, { hostSessionId: 'sess_task' }).element);
      try {
        assert.equal(ui.doc.querySelector('.approval-who'), null, `${request.kind}: its own chat omits the line`);
      } finally {
        await ui.done();
      }
    }
  } finally {
    dom.window.mixdogDesktop = previous;
  }
});

test('the top-left says how long a secret has left by its expiry; a takeover shows none', async () => {
  const { deadlineText } = await import('./approval-prompt.tsx');
  assert.equal(deadlineText(15 * 60_000), 'Within 15m');
  assert.equal(deadlineText(61_000), 'Within 2m');
  assert.equal(deadlineText(42_000), 'Within 42s');
  assert.equal(deadlineText(65 * 60_000 + 1), 'Within 1h 06m');
  const previous = dom.window.mixdogDesktop;
  dom.window.mixdogDesktop = { ...loginDesktop().api, ...secretDesktop().api };
  let ui = await mount(card(secretRequest('t1', { form: 'password' }, { expiresAt: Date.now() + 120_000 })).element);
  try {
    assert.equal(ui.doc.querySelector('.approval-queue').textContent, 'Within 2m');
  } finally {
    await ui.done();
  }
  ui = await mount(card(loginTakeover('t2', { requestedAt: Date.now() })).element);
  try {
    assert.equal(ui.doc.querySelector('.approval-queue').textContent, '');
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

const savedLoginAccounts = [
  { id: 'c1', label: 'd•••m' },
  { id: 'c2', label: 'o•••s@example.com' },
];
const savedLoginFillId = 'secret_login-0123456789';

test('saved logins without the page they may go into are not offered', async () => {
  const previous = dom.window.mixdogDesktop;
  dom.window.mixdogDesktop = loginDesktop().api;
  const unbound = card(
    loginTakeover('a0', { takeover: { ...loginTakeover('a0').takeover, accounts: savedLoginAccounts } })
  );
  const ui0 = await mount(unbound.element);
  try {
    assert.equal(ui0.doc.querySelectorAll('.approval-account').length, 0);
    assert.ok(!ui0.rows().includes('Sign in with this account'));
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui0.done();
  }
});

test('saved logins for the page: masked radio rows, 지금 안 함 / 직접 로그인 / 이 계정으로 로그인 fills and settles', async () => {
  const previous = dom.window.mixdogDesktop;
  const desktop = loginDesktop();
  const fills = [];
  let fillResult = { usernameFilled: true, passwordFilled: true };
  desktop.api.browserCredentialFill = async (sessionId, id, fillId) => {
    fills.push([sessionId, id, fillId]);
    if (fillResult instanceof Error) throw fillResult;
    return fillResult;
  };
  dom.window.mixdogDesktop = desktop.api;
  const accounts = savedLoginAccounts;
  const fillId = savedLoginFillId;
  const c = card(loginTakeover('a1', { takeover: { ...loginTakeover('a1').takeover, accounts, fillId } }));
  const ui = await mount(c.element);
  try {
    assert.deepEqual(
      [...ui.doc.querySelectorAll('.approval-account-label')].map((n) => n.textContent),
      ['d•••m', 'o•••s@example.com', 'Use another account']
    );
    assert.equal(ui.doc.querySelector('.approval-lock-line'), null, 'no note under the plate');
    assert.deepEqual(ui.rows(), ['Not now', 'Sign in yourself', 'Sign in with this account']);
    assert.equal(ui.button('Sign in with this account').dataset.tone, 'primary');
    assert.equal(ui.button('Sign in yourself').dataset.tone, undefined);
    // A refused fill (the page is elsewhere) says so and keeps the card.
    fillResult = { usernameFilled: false, passwordFilled: false, reason: 'no-password-field' };
    await ui.click(ui.button('Sign in with this account'));
    assert.deepEqual(c.decisions, []);
    const notice = () => ui.doc.querySelector('.error-notice, [role="alert"]')?.textContent || '';
    assert.match(notice(), /The saved login could not be filled on this page\./);
    // The bound page moved off the takeover's page or origin: worded as such.
    fillResult = { usernameFilled: false, passwordFilled: false, reason: 'page-changed' };
    await ui.click(ui.button('Sign in with this account'));
    assert.match(notice(), /The sign-in page changed, so the saved login was not filled\./);
    // Any other failure is the card's own message, never the raw IPC error.
    const raw =
      "Error invoking remote method 'mixdog:browser-credential-fill': Error: savedAccount is not a stored login for https://bank.example";
    fillResult = new Error(raw);
    await ui.click(ui.button('Sign in with this account'));
    assert.match(notice(), /The saved login could not be filled on this page\./);
    assert.ok(!ui.doc.documentElement.textContent.includes('Error invoking remote method'), 'no raw IPC text');
    assert.deepEqual(c.decisions, [], 'every refusal keeps the card');
    fillResult = { usernameFilled: true, passwordFilled: true };
    const second = ui.doc.querySelectorAll('.approval-account input')[1];
    await act(async () => second.click());
    await ui.click(ui.button('Sign in with this account'));
    assert.deepEqual(fills, [
      ['sess-login', 'c1', fillId],
      ['sess-login', 'c1', fillId],
      ['sess-login', 'c1', fillId],
      ['sess-login', 'c2', fillId],
    ]);
    assert.deepEqual(c.decisions, [{ approved: true, response: 'done', reason: 'saved_login' }]);
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

test('choosing "Use another account" among saved logins falls back to the sign-in window', async () => {
  const previous = dom.window.mixdogDesktop;
  const desktop = loginDesktop();
  dom.window.mixdogDesktop = desktop.api;
  const other = card(
    loginTakeover('a2', {
      takeover: { ...loginTakeover('a2').takeover, accounts: savedLoginAccounts, fillId: savedLoginFillId },
    })
  );
  const ui2 = await mount(other.element);
  try {
    await act(async () => [...ui2.doc.querySelectorAll('.approval-account input')].at(-1).click());
    assert.deepEqual(ui2.rows(), ['Not now', 'Sign in yourself']);
    await ui2.click(ui2.button('Sign in yourself'));
    assert.deepEqual(desktop.calls, [['sess-login', 'a2']]);
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui2.done();
  }
});
