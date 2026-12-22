import assert from 'node:assert/strict';
import test from 'node:test';

import {
  act,
  card,
  comment,
  dom,
  loginDesktop,
  loginPhone,
  loginTakeover,
  mount,
  secretRequest,
  settle,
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
    await ui.click(ui.button('Log in'));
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
      assert.equal(ui.title(), 'Sign in to fss.or.kr');
      assert.equal(
        ui.doc.querySelector('.approval-site-line').textContent,
        'www.dart.fss.or.kr',
        'the page’s own host'
      );
      assert.equal(ui.doc.querySelector('.approval-who'), null, 'its own conversation: no who line');
      assert.equal(ui.doc.querySelector('.approval-preview'), null, 'no plate repeats the site');
      // Two fields, each named once by its placeholder: no caption above it, no note under them.
      assert.deepEqual(
        [...ui.doc.querySelectorAll('.approval-control input')].map((field) => field.placeholder),
        ['Username or email', 'Password']
      );
      assert.equal(ui.doc.querySelector('.approval-field-label, .approval-lock-line'), null);
      // This core names no page to go on with: nothing offers to open one.
      assert.deepEqual(ui.rows(), ['Cancel', 'Log in']);
      assert.equal(ui.button('Log in').dataset.tone, 'primary');
      const box = ui.doc.querySelector('.approval-check input');
      assert.equal(box.checked, saves, 'the save default follows the setting (on when unset)');
      const [user, password] = ui.doc.querySelectorAll('.approval-secret');
      await ui.type(user, 'data-team');
      await ui.type(password, 'pw-123');
      await ui.click(ui.button('Log in'));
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
    await ui.click(ui.button('Log in'));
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
    assert.equal(ui.title(), 'Enter the example.com verification code');
    assert.deepEqual(ui.rows(), ['Cancel', 'Enter']);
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

test('a code whose page is not known keeps the plain secret card; 직접 하기 answers a skip the agent can tell apart', async () => {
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
      (ui) => ui.click(ui.button('Log in')),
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

test('a sign-in card in the chat that delegated it names the asking session once; in its own chat, no who line', async () => {
  const previous = dom.window.mixdogDesktop;
  const desktop = loginDesktop();
  dom.window.mixdogDesktop = { ...desktop.api, ...secretDesktop().api };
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
    desktop.close();
  }
});

test('the top-left says how long a secret has left by its expiry; a takeover shows none', async () => {
  const { deadlineText } = await import('./approval-prompt.tsx');
  assert.equal(deadlineText(15 * 60_000), 'Within 15m');
  assert.equal(deadlineText(61_000), 'Within 2m');
  assert.equal(deadlineText(42_000), 'Within 42s');
  assert.equal(deadlineText(65 * 60_000 + 1), 'Within 1h 06m');
  const previous = dom.window.mixdogDesktop;
  dom.window.mixdogDesktop = secretDesktop().api;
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

const savedLogins = (id, extra = {}) =>
  loginTakeover(id, {
    takeover: { ...loginTakeover(id).takeover, accounts: savedLoginAccounts, fillId: savedLoginFillId, ...extra },
  });

test('saved logins without the page they may go into, or without this PC to fill them, are not offered', async () => {
  const previous = dom.window.mixdogDesktop;
  const pc = loginDesktop();
  const phone = loginPhone();
  const fill = async () => ({ usernameFilled: true, passwordFilled: true });
  try {
    for (const [api, approval] of [
      [{ ...pc.api, browserCredentialFill: fill }, savedLogins('a0', { fillId: undefined })],
      [pc.api, savedLogins('a0b')],
      [{ ...phone.api, browserCredentialFill: fill }, savedLogins('a0c')],
    ]) {
      dom.window.mixdogDesktop = api;
      const ui = await mount(card(approval).element);
      try {
        assert.equal(ui.doc.querySelectorAll('.approval-account').length, 0, approval.id);
        assert.deepEqual(ui.rows(), ['Cancel', 'Open sign-in'], approval.id);
      } finally {
        await ui.done();
      }
    }
  } finally {
    pc.close();
    phone.close();
    dom.window.mixdogDesktop = previous;
  }
});

test('saved logins for the page: masked radio rows, 취소 / 페이지 열기 / 로그인 fills with the asking session’s own id and settles', async () => {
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
  const fillId = savedLoginFillId;
  // A sub-agent asks; its parent's chat shows the card.
  const c = card({ ...savedLogins('a1'), surfaceSessionId: 'sess-parent' }, { hostSessionId: 'sess-parent' });
  const ui = await mount(c.element);
  try {
    assert.deepEqual(
      [...ui.doc.querySelectorAll('.approval-account-label')].map((n) => n.textContent),
      ['d•••m', 'o•••s@example.com', 'Use another account']
    );
    assert.deepEqual(ui.rows(), ['Cancel', 'Open page', 'Log in']);
    assert.equal(ui.button('Log in').dataset.tone, 'primary');
    assert.equal(ui.button('Open page').dataset.tone, undefined);
    // A refused fill (the page is elsewhere) says so and keeps the card.
    fillResult = { usernameFilled: false, passwordFilled: false, reason: 'no-password-field' };
    await ui.click(ui.button('Log in'));
    assert.deepEqual(c.decisions, []);
    const notice = () => ui.doc.querySelector('.error-notice, [role="alert"]')?.textContent || '';
    assert.match(notice(), /The saved login could not be filled on this page\./);
    // The bound page moved off the takeover's page or origin: worded as such.
    fillResult = { usernameFilled: false, passwordFilled: false, reason: 'page-changed' };
    await ui.click(ui.button('Log in'));
    assert.match(notice(), /The sign-in page changed, so the saved login was not filled\./);
    // Any other failure is the card's own message, never the raw IPC error.
    const raw =
      "Error invoking remote method 'mixdog:browser-credential-fill': Error: savedAccount is not a stored login for https://bank.example";
    fillResult = new Error(raw);
    await ui.click(ui.button('Log in'));
    assert.match(notice(), /The saved login could not be filled on this page\./);
    assert.ok(!ui.doc.documentElement.textContent.includes('Error invoking remote method'), 'no raw IPC text');
    assert.deepEqual(c.decisions, [], 'every refusal keeps the card');
    fillResult = { usernameFilled: true, passwordFilled: true };
    const second = ui.doc.querySelectorAll('.approval-account input')[1];
    await act(async () => second.click());
    await ui.click(ui.button('Log in'));
    assert.deepEqual(fills, [
      ['sess-login', 'c1', fillId],
      ['sess-login', 'c1', fillId],
      ['sess-login', 'c1', fillId],
      ['sess-login', 'c2', fillId],
    ]);
    assert.deepEqual(c.decisions, [{ approved: true, response: 'done', reason: 'saved_login' }]);
  } finally {
    desktop.close();
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

test('a two-step sign-in that took only the username goes on in its page', async () => {
  const previous = dom.window.mixdogDesktop;
  const desktop = loginDesktop();
  desktop.api.browserCredentialFill = async () => ({ usernameFilled: true, passwordFilled: false });
  dom.window.mixdogDesktop = desktop.api;
  const c = card(savedLogins('a3'));
  const ui = await mount(c.element);
  try {
    await ui.click(ui.button('Log in'));
    assert.deepEqual(desktop.calls, [['sess-login', 'a3']]);
    assert.deepEqual(ui.rows(), ['Cancel', 'Open again', 'Done']);
    assert.deepEqual(c.decisions, []);
  } finally {
    desktop.close();
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

test('"Use another account" among saved logins leaves 취소 / 로그인하기, which opens the page', async () => {
  const previous = dom.window.mixdogDesktop;
  const desktop = loginDesktop();
  desktop.api.browserCredentialFill = async () => assert.fail('nothing is filled');
  dom.window.mixdogDesktop = desktop.api;
  const ui = await mount(card(savedLogins('a2')).element);
  try {
    await act(async () => [...ui.doc.querySelectorAll('.approval-account input')].at(-1).click());
    assert.deepEqual(ui.rows(), ['Cancel', 'Open sign-in']);
    assert.equal(ui.button('Open sign-in').dataset.tone, 'primary');
    await ui.click(ui.button('Open sign-in'));
    assert.deepEqual(desktop.calls, [['sess-login', 'a2']]);
  } finally {
    desktop.close();
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

const signInSecret = (id, form, extra = {}, request = {}) =>
  secretRequest(
    id,
    { form, origin: 'https://www.example.com', url: 'https://www.example.com/login', tab: 'p3', ...extra },
    request
  );

test('each browser sign-in form: its title, fields and buttons; 페이지 열기 answers the hand-over and nothing else', async () => {
  const previous = dom.window.mixdogDesktop;
  const desktop = loginDesktop();
  const secrets = secretDesktop();
  dom.window.mixdogDesktop = { ...desktop.api, ...secrets.api };
  try {
    for (const [form, title, fields, submit] of [
      ['login', 'Sign in to example.com', ['Username or email', 'Password'], 'Log in'],
      ['password', 'Sign in to example.com', ['Password'], 'Log in'],
      ['new-password', 'Set a new password for example.com', ['New password'], 'Enter'],
      ['otp', 'Enter the example.com verification code', ['Verification code'], 'Enter'],
    ]) {
      const c = card(signInSecret(`f-${form}`, form));
      const ui = await mount(c.element);
      try {
        assert.equal(ui.title(), title);
        assert.deepEqual(
          [...ui.doc.querySelectorAll('.approval-control input')].map((field) => field.placeholder),
          fields
        );
        assert.deepEqual(ui.rows(), ['Cancel', 'Open page', submit]);
        assert.deepEqual(
          [0, 1, 2].map((index) => ui.row(index).dataset.tone),
          [undefined, undefined, 'primary'],
          'one filled button, the last'
        );
        await ui.click(ui.button('Open page'));
        assert.deepEqual(c.decisions, [{ approved: false, response: 'skip', reason: 'self' }]);
        assert.deepEqual(desktop.calls, [], 'the takeover that follows opens the page');
        assert.ok(
          [0, 1, 2].every((index) => ui.row(index).disabled),
          'answered: the card takes nothing more'
        );
      } finally {
        await ui.done();
      }
    }
    assert.deepEqual(secrets.provided, []);
  } finally {
    desktop.close();
    dom.window.mixdogDesktop = previous;
  }
});

test('a computer secret and a generic one keep the plain card and never offer a page', async () => {
  const previous = dom.window.mixdogDesktop;
  const desktop = loginDesktop();
  dom.window.mixdogDesktop = { ...desktop.api, ...secretDesktop().api };
  try {
    for (const [secret, rows] of [
      [{ surface: 'computer', form: 'login' }, ['Skip', 'Enter']],
      [{ surface: 'computer', form: 'otp', length: 6 }, ['Cancel', 'Do it yourself', 'Enter']],
      [{ origin: 'https://www.example.com', url: 'https://www.example.com/keys', tab: 'p3' }, ['Skip', 'Enter']],
    ]) {
      const ui = await mount(card(secretRequest(`g-${rows.length}-${secret.surface}`, secret)).element);
      try {
        assert.deepEqual(ui.rows(), rows);
        assert.ok(ui.doc.querySelector('.approval-plate-head'), 'its plate stays');
        assert.equal(ui.doc.querySelector('.approval-site'), null);
      } finally {
        await ui.done();
      }
    }
  } finally {
    desktop.close();
    dom.window.mixdogDesktop = previous;
  }
});

test('a paired phone’s browser sign-in secret: no field, 취소 / 페이지 열기', async () => {
  const previous = dom.window.mixdogDesktop;
  const phone = loginPhone();
  dom.window.mixdogDesktop = phone.api;
  const c = card(signInSecret('ph1', 'login'));
  const ui = await mount(c.element);
  try {
    assert.equal(ui.title(), 'Sign in to example.com');
    assert.equal(ui.doc.querySelector('input'), null);
    assert.deepEqual(ui.rows(), ['Cancel', 'Open page']);
    assert.equal(ui.button('Open page').dataset.tone, 'primary');
    await ui.click(ui.button('Open page'));
    assert.deepEqual(c.decisions, [{ approved: false, response: 'skip', reason: 'self' }]);
  } finally {
    phone.close();
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

test('Enter in a field submits and Esc cancels; a composing or repeating key does neither, and no button takes focus', async () => {
  const previous = dom.window.mixdogDesktop;
  const secrets = secretDesktop();
  dom.window.mixdogDesktop = secrets.api;
  const request = signInSecret('k1', 'login');
  const c = card(request);
  const ui = await mount(c.element);
  try {
    assert.equal(ui.doc.activeElement, ui.doc.querySelector('.approval-prompt'), 'the card itself, never its button');
    assert.equal(ui.doc.querySelector('[data-initial]'), null);
    await settle();
    await ui.key('Enter', {}, ui.doc.activeElement);
    assert.deepEqual(secrets.provided, [], 'Enter on the card presses nothing');
    const [user, password] = ui.doc.querySelectorAll('.approval-secret');
    await ui.type(user, 'data-team');
    await ui.key('Enter', {}, user);
    assert.equal(ui.doc.activeElement, password, 'the empty field is next');
    await ui.type(password, 'pw-123');
    for (const options of [{ isComposing: true }, { keyCode: 229 }, { repeat: true }, { shiftKey: true }]) {
      await ui.key('Escape', options, password);
      if (!options.shiftKey) await ui.key('Enter', options, password);
    }
    assert.deepEqual([secrets.provided, c.decisions], [[], []]);
    await settle();
    await ui.key('Enter', {}, password);
    const id = request.secret.requestId;
    assert.deepEqual(secrets.provided.at(-1), [id, 'pw-123']);
    assert.deepEqual(c.decisions, [{ approved: true, response: 'provide-secret' }]);
  } finally {
    await ui.done();
  }
  const cancelled = card(signInSecret('k2', 'otp'));
  const again = await mount(cancelled.element);
  try {
    await settle();
    await again.key('Escape', {}, again.doc.querySelector('.approval-otp-input'));
    assert.deepEqual(cancelled.decisions, [{ approved: false, response: 'skip' }]);
  } finally {
    dom.window.mixdogDesktop = previous;
    await again.done();
  }
});

test('the site is named by its page only where the title says so; its host stands under it either way', async () => {
  const previous = dom.window.mixdogDesktop;
  dom.window.mixdogDesktop = secretDesktop().api;
  try {
    for (const [pageTitle, origin, name] of [
      ['퀘이사존 | Log in', 'https://quasarzone.com', '퀘이사존'],
      ['Sign in · GitHub', 'https://github.com', 'GitHub'],
      ['Sign in to GitHub · GitHub', 'https://github.com', 'GitHub'],
      ['Welcome back', 'https://bank.example.com', 'example.com'],
      ['Log in', 'https://bank.example.com', 'example.com'],
      ['Offers - Deals - Shop', 'https://bank.example.com', 'example.com'],
      ['', 'https://bank.example.com', 'example.com'],
    ]) {
      const ui = await mount(card(signInSecret('n1', 'login', { pageTitle, origin, url: `${origin}/login` })).element);
      try {
        assert.equal(ui.title(), `Sign in to ${name}`, pageTitle);
        assert.equal(ui.doc.querySelector('.approval-site-line').textContent, new URL(origin).host);
      } finally {
        await ui.done();
      }
    }
  } finally {
    dom.window.mixdogDesktop = previous;
  }
});
