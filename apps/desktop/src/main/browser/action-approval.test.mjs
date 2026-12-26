import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { JSDOM } from 'jsdom';
import {
  browserNotApproved,
  buildApprovalSteps,
  createBrowserActionApproval,
  describeApprovalTargets,
  enrichDomWithRefSnapshot,
  PAYMENT_CHECK_FAILED,
  paymentTargetsOfCommand,
} from './action-approval.ts';
import { approvalInspectRefFunction, inspectApprovalTargets, parseInspectedDomFacts } from './approval-inspect.ts';
import { siteGrantAction } from './approval-dialog.ts';
import { createBrowserCommandRunner } from './command-runner.ts';
import { pageHasPayment, probePagePayment } from './payment-evidence.ts';
import { createBrowserRefSet } from './ref-recovery.ts';
import { createRefRecovery, refRecoveryFor } from './reply-ref-recovery.ts';
import { BrowserSessionRegistry } from './session-registry.ts';

const target = () => ({ url: 'https://fixture.example/', identity: 'session:p1:d1' });
test('action policy denies before asking and rejects invalid policy names', async () => {
  let asks = 0;
  const approval = createBrowserActionApproval({
    denyActions: 'click',
    confirmActions: '*',
    ask: async () => {
      asks++;
      return true;
    },
  });
  await assert.rejects(approval.approve({ action: 'sequence', steps: [{ action: 'click' }] }, target), /denied/);
  assert.equal(asks, 0);
  await assert.rejects(
    createBrowserActionApproval({ denyActions: 'typo', ask: async () => true }).approve({ action: 'read' }, target),
    /invalid/
  );
});

test('a run command (runtime-set unattended_run) tells the host it belongs to a schedule/webhook run', async () => {
  const seen = [];
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      seen.push([request.unattended, request.unattendedAgent]);
      return true;
    },
  });
  await approval.approve(
    { action: 'click', target: { name: 'Send' }, unattended_run: true, unattended_agent: 'mailer' },
    target
  );
  await approval.approve({ action: 'click', target: { name: 'Send' }, unattended_run: true }, target);
  await approval.approve({ action: 'click', target: { name: 'Send' }, unattended_agent: 'mailer' }, target);
  await approval.approve({ action: 'click', target: { name: 'Send' } }, target);
  assert.deepEqual(seen, [
    [true, 'mailer'],
    [true, ''],
    [undefined, undefined],
    [undefined, undefined],
  ]);
});

test('human approval is one-shot and cannot survive cancellation, target or argument changes', async () => {
  for (const variant of ['allow', 'deny', 'target', 'args', 'cancel']) {
    let identity = 'p1';
    let asks = 0;
    const command = { action: 'click', ref: 'r1' };
    const controller = new AbortController();
    const approval = createBrowserActionApproval({
      confirmActions: 'click',
      ask: async () => {
        asks++;
        if (variant === 'target') identity = 'p2';
        if (variant === 'args') command.ref = 'r2';
        if (variant === 'cancel') controller.abort(new Error('cancelled'));
        return variant !== 'deny';
      },
    });
    const run = () =>
      approval.approve(command, () => ({ url: 'https://fixture.example/', identity }), controller.signal);
    if (variant === 'allow') {
      await run();
      await run();
      assert.equal(asks, 2);
    } else {
      const refusal =
        { deny: /was not approved\./, cancel: /cancelled/ }[variant] || /target changed; nothing was dispatched/;
      await assert.rejects(run(), refusal, variant);
    }
  }
});

test('a human approval has no time limit: pending long after 30 s, honoured when the page is unchanged', async (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: 1_000_000 });
  const answer = Promise.withResolvers();
  let shown;
  const approval = createBrowserActionApproval({
    confirmActions: 'click',
    ask: (request) => {
      shown = request;
      return answer.promise;
    },
  });
  let settled = false;
  const run = approval.approve({ action: 'click', ref: 'r1' }, target).finally(() => {
    settled = true;
  });
  assert.equal('expiresAt' in shown, false, 'the request carries no expiry');
  t.mock.timers.tick(31_000);
  await Promise.resolve();
  assert.equal(settled, false, 'still waiting past the old 30 s limit');
  t.mock.timers.tick(6 * 60 * 60_000);
  await Promise.resolve();
  assert.equal(settled, false, 'still waiting hours later');
  answer.resolve(true);
  await run;
});

for (const change of ['document', 'url', 'arguments']) {
  test(`a page that changed during a long wait (${change}) is still refused at dispatch`, async (t) => {
    t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: 1_000_000 });
    const answer = Promise.withResolvers();
    const page = { url: 'https://fixture.example/', identity: 'session:p1:d1' };
    const command = { action: 'click', ref: 'r1' };
    const approval = createBrowserActionApproval({ confirmActions: 'click', ask: () => answer.promise });
    const refused = assert.rejects(
      approval.approve(command, () => ({ ...page })),
      /target changed; nothing was dispatched/
    );
    t.mock.timers.tick(10 * 60_000);
    if (change === 'document') page.identity = 'session:p1:d2';
    if (change === 'url') page.url = 'https://elsewhere.example/';
    if (change === 'arguments') command.ref = 'r2';
    answer.resolve(true);
    await refused;
  });
}

test('an upload whose receiving frame changed during a long wait is still refused at dispatch', async (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: 1_000_000 });
  const answer = Promise.withResolvers();
  const asked = Promise.withResolvers();
  let receiver = { key: 's1\nhttps://a.example/frame', url: 'https://a.example/frame' };
  const approval = createBrowserActionApproval({
    ask: () => {
      asked.resolve();
      return answer.promise;
    },
  });
  const refused = assert.rejects(
    approval.approve(
      { action: 'upload', ref: 'r1', paths: [process.execPath] },
      target,
      undefined,
      async () => receiver
    ),
    /target changed; nothing was dispatched/
  );
  await asked.promise;
  t.mock.timers.tick(10 * 60_000);
  receiver = { key: 's1\nhttps://b.example/frame', url: 'https://b.example/frame' };
  answer.resolve(true);
  await refused;
});

test('the command clock stands still while the person is asked, and runs again after', async () => {
  const states = [];
  const answer = Promise.withResolvers();
  const userWait = {
    begin() {
      states.push('asking');
      return () => states.push('answered');
    },
  };
  const approval = createBrowserActionApproval({
    confirmActions: 'click',
    ask: () => {
      assert.deepEqual(states, ['asking'], 'the wait starts before the card is shown');
      return answer.promise;
    },
  });
  const run = approval.approve({ action: 'click', ref: 'r1' }, target, undefined, undefined, userWait);
  answer.resolve(true);
  await run;
  assert.deepEqual(states, ['asking', 'answered']);
  // A refusal and a cancelled ask end the wait too.
  const failing = createBrowserActionApproval({
    confirmActions: 'click',
    ask: async () => {
      throw new Error('window closed');
    },
  });
  await assert.rejects(
    failing.approve({ action: 'click', ref: 'r1' }, target, undefined, undefined, userWait),
    /closed/
  );
  assert.deepEqual(states, ['asking', 'answered', 'asking', 'answered']);
});

test('approval carries structured steps with generic fallback and never raw selectors or English sentences', async () => {
  let shown;
  const approval = createBrowserActionApproval({
    confirmActions: 'click',
    ask: async (request) => {
      shown = request;
      return true;
    },
  });
  await approval.approve(
    {
      action: 'click',
      target: { role: 'button', name: 'Delete account', exact: true },
    },
    target
  );
  assert.equal(shown.action, 'click');
  assert.equal(shown.target, 'Delete account');
  assert.deepEqual(shown.steps, [{ verb: 'click', label: 'Delete account', fallback: 'button' }]);
  assert.match(shown.details, /button "Delete account"/);
  assert.equal(shown.url, target().url);
});

test('approval masks values unless probe positively proves non-secret and strips locator values', async () => {
  const shown = [];
  const approval = createBrowserActionApproval({
    confirmActions: 'fill',
    ask: async (request) => {
      shown.push(request);
      return true;
    },
  });
  for (const spec of [
    { name: 'Open https://fixture.example/?token=approval-secret' },
    { selector: 'input[value="typed-private-value"][href="https://fixture.example/?token=approval-secret"]' },
    { role: 'textbox', name: 'Password' },
  ]) {
    await approval.approve({ action: 'fill', target: spec, text: 'typed-private-value' }, target);
  }
  assert.match(shown[0].target, /REDACTED/);
  assert.match(shown[1].details, /REDACTED/);
  assert.match(shown[1].details, /\[value="••••"\]/);
  assert.equal(shown[2].target, 'Password');
  assert.equal(shown[2].steps[0].value, '••••');
  assert.equal(shown[2].steps[0].masked, true);
  assert.match(shown[2].details, /value="••••"/);
  assert.doesNotMatch(JSON.stringify(shown), /approval-secret/);
  assert.doesNotMatch(JSON.stringify(shown), /typed-private-value/);
});

test('changing the named target after its description is approved refuses dispatch', async () => {
  const command = { action: 'click', target: { role: 'button', name: 'Save', exact: true } };
  const approval = createBrowserActionApproval({
    confirmActions: 'click',
    ask: async (request) => {
      assert.equal(request.target, 'Save');
      command.target.name = 'Delete account';
      return true;
    },
  });
  await assert.rejects(approval.approve(command, target), /target changed; nothing was dispatched/);
});

test('sequence approval sends structured steps, masks unproven/secret values, and keeps raw refs only in details', async () => {
  let shown;
  const approval = createBrowserActionApproval({
    confirmActions: 'click',
    ask: async (request) => {
      shown = request;
      return true;
    },
  });
  await approval.approve(
    {
      action: 'sequence',
      steps: [
        {
          action: 'fill',
          target: { name: 'Title' },
          text: 'My Story',
          dom: { resolved: true, nonSecret: true, label: 'Title' },
        },
        { action: 'fill', target: { name: 'Password' }, text: 'private-password' },
        {
          action: 'select',
          target: { name: 'Recovery method' },
          values: ['SMS'],
          dom: { resolved: true, nonSecret: true, label: 'Recovery method' },
        },
        { action: 'fill', ref: 'p1-s2-e3', savedAccount: 'private-account', submit: true },
        { action: 'click', target: { name: 'Delete account', exact: true } },
        { action: 'click', target: { selector: 'a[href="https://fixture.example/?token=nested-secret"]' } },
      ],
    },
    target
  );
  assert.equal(shown.action, 'sequence');
  assert.equal(shown.target, 'Title');
  assert.equal(shown.steps[0].value, 'My Story');
  assert.equal(shown.steps[0].masked, undefined);
  assert.equal(shown.steps[1].value, '••••');
  assert.equal(shown.steps[1].masked, true);
  assert.equal(shown.steps[2].verb, 'select');
  assert.equal(shown.steps[2].value, 'SMS');
  assert.equal(shown.steps[3].label, '');
  assert.equal(shown.steps[3].fallback, 'field');
  assert.equal(shown.steps[3].value, '••••');
  assert.equal(shown.steps[3].submit, true);
  assert.equal(shown.steps[4].label, 'Delete account');
  assert.doesNotMatch(JSON.stringify(shown.steps), /p1-s2-e3/, 'internal refs never appear in user-visible steps');
  assert.match(shown.details, /ref=p1-s2-e3/, 'raw refs live behind details');
  assert.match(shown.details, /REDACTED/);
  assert.doesNotMatch(JSON.stringify(shown), /private-password|private-account|nested-secret/);
});

test('batch fill approval masks unproven/secret fields and never leaks internal refs', async () => {
  const shown = [];
  const approval = createBrowserActionApproval({
    confirmActions: 'fill',
    ask: async (request) => {
      shown.push(request);
      return true;
    },
  });
  await approval.approve(
    {
      action: 'fill',
      submit: true,
      fields: [
        { target: { name: 'Password' }, text: 'private-text', dom: { resolved: true, nonSecret: true } },
        { target: { role: 'textbox', name: 'OTP Code' }, value: '482910', dom: { resolved: true, nonSecret: true } },
        { target: { name: 'Number' }, value: '4111 1111 1111 1111', dom: { resolved: true, nonSecret: true } },
        {
          target: { selector: 'input[placeholder="Add Tag…"]' },
          text: 'ai',
          dom: { resolved: true, nonSecret: true, label: 'Add Tag…' },
        },
      ],
    },
    target
  );
  await approval.approve(
    {
      action: 'fill',
      fields: [
        { ref: 'p1-s2-e1', text: 'hello' },
        { ref: 'p1-s2-e2', checked: false },
      ],
    },
    target
  );
  assert.deepEqual(
    shown[0].steps.map((s) => [s.label, s.value, Boolean(s.masked)]),
    [
      ['Password', '••••', true],
      ['OTP Code', '••••', true],
      ['Number', '••••', true],
      ['Add Tag…', 'ai', false],
    ]
  );
  assert.doesNotMatch(JSON.stringify(shown[0]), /private-text|482910|4111/);
  assert.deepEqual(
    shown[1].steps.map((s) => [s.label, s.fallback, s.value, Boolean(s.masked)]),
    [
      ['', 'field', '••••', true],
      ['', 'field', '••••', true],
    ]
  );
  assert.doesNotMatch(JSON.stringify(shown[1].steps), /p1-s2-e1|p1-s2-e2/);
  assert.match(shown[1].details, /ref=p1-s2-e1/);
});

test('nested approval descriptions do not weaken cancellation or command binding', async () => {
  for (const variant of ['step', 'field', 'cancel', 'deny']) {
    const controller = new AbortController();
    const command =
      variant === 'field'
        ? { action: 'fill', fields: [{ target: { name: 'Password' }, text: 'private-text' }] }
        : {
            action: 'sequence',
            steps: [
              { action: 'fill', ref: 'p1-s2-e1', text: 'private-text' },
              { action: 'click', target: { name: 'Save' } },
            ],
          };
    const approval = createBrowserActionApproval({
      confirmActions: '*',
      ask: async () => {
        if (variant === 'step') command.steps[1].target.name = 'Delete account';
        if (variant === 'field') command.fields[0].text = 'changed-private-text';
        if (variant === 'cancel') controller.abort(new Error('approval cancelled'));
        return variant !== 'deny';
      },
    });
    const refusal = { deny: /was not approved\./, cancel: /approval cancelled/ }[variant] || /target changed/;
    await assert.rejects(approval.approve(command, target, controller.signal), refusal, variant);
  }
});

test('rules 1 & 2: Enter/newline always ask, opener exemption never applies to send words, button-like clicks probe payment, payment floor holds with confirmSubmit=false', async () => {
  const asked = [];
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked.push(request.action);
      return true;
    },
  });
  await approval.approve({ action: 'fill', ref: 'p1-s1-e1', text: 'x', submit: true }, target);
  await approval.approve({ action: 'press', key: 'Enter' }, target);
  await approval.approve({ action: 'press', key: 'Ctrl+Enter', dom: { resolved: true, role: 'textarea' } }, target);
  await approval.approve({ action: 'type', text: 'hello\n', dom: { resolved: true, role: 'textbox' } }, target);
  await approval.approve({ action: 'click', target: { role: 'button', name: 'Reply' } }, target);
  await approval.approve({ action: 'click', target: { role: 'button', name: 'Comment' } }, target);
  await approval.approve(
    { action: 'click', target: { role: 'button', name: 'New post' }, dom: { resolved: true } },
    target
  );
  // A send word asks on a real navigating link too.
  await approval.approve(
    { action: 'click', target: { role: 'link', name: 'Send' }, dom: { resolved: true, isNavigatingLink: true } },
    target
  );
  await approval.approve(
    { action: 'sequence', steps: [{ action: 'type', ref: 'r', text: 'a', submit: true }] },
    target
  );
  assert.deepEqual(asked, ['fill', 'press', 'press', 'type', 'click', 'click', 'click', 'click', 'sequence']);
  // Links without a send word and non-send clicks (with clear payment) skip asking.
  await approval.approve(
    { action: 'click', target: { role: 'link', name: 'Pricing' }, dom: { resolved: true, isNavigatingLink: true } },
    target
  );
  await approval.approve({ action: 'click', target: { role: 'button', name: 'Open menu' } }, target);
  await approval.approve({ action: 'press', key: 'Tab', dom: { resolved: true } }, target);
  assert.equal(asked.length, 9, 'only links without a send word and clear non-send clicks skip');
  const denied = createBrowserActionApproval({ ask: async () => false });
  await assert.rejects(
    denied.approve({ action: 'press', key: 'Enter' }, target),
    (error) => error.message === browserNotApproved()
  );
  // confirmSubmit:false skips non-payment submits (attended and unattended) and asks only on certain payment.
  const floorAsked = [];
  const off = createBrowserActionApproval({
    confirmSubmit: false,
    ask: async (request) => {
      floorAsked.push([Boolean(request.unattended), request.payment === true]);
      return true;
    },
  });
  await off.approve({ action: 'press', key: 'Enter' }, target, undefined, undefined, undefined, async () => false);
  await off.approve({ action: 'press', key: 'Enter' }, target, undefined, undefined, undefined, async () => true);
  await off.approve(
    { action: 'press', key: 'Enter', unattended_run: true },
    target,
    undefined,
    undefined,
    undefined,
    async () => false
  );
  await off.approve(
    { action: 'press', key: 'Enter', unattended_run: true },
    target,
    undefined,
    undefined,
    undefined,
    async () => true
  );
  assert.deepEqual(floorAsked, [
    [false, true],
    [true, true],
  ]);
  // A plain button-like "Next" click without payment raises no card; certain payment asks.
  const nextAsked = [];
  const plainClickApproval = createBrowserActionApproval({
    ask: async (request) => {
      nextAsked.push(request);
      return true;
    },
  });
  await plainClickApproval.approve(
    {
      action: 'click',
      target: { role: 'button', name: 'Next' },
      dom: { resolved: true, text: 'Next', isButtonLike: true },
    },
    target,
    undefined,
    undefined,
    undefined,
    async () => false
  );
  assert.equal(nextAsked.length, 0, 'plain Next click without payment raises no card');
  await plainClickApproval.approve(
    {
      action: 'click',
      target: { role: 'button', name: 'Next' },
      dom: { resolved: true, text: 'Next', isButtonLike: true },
    },
    target,
    undefined,
    undefined,
    undefined,
    async () => true
  );
  assert.equal(nextAsked.length, 1, 'certain payment still asks even on a plain button click');
  assert.equal(nextAsked[0].payment, true);
});

test('a denial reaches the agent in the wording of every tool denial; a changed page is not called a denial', async () => {
  assert.equal(
    browserNotApproved(' use the other form.  '),
    'tool "browser" was not approved: use the other form. Do not retry it or reach the same result another way unless the user asks for it again after this refusal; report it.'
  );
  for (const none of [undefined, '', '   ', '.']) {
    assert.equal(
      browserNotApproved(none),
      'tool "browser" was not approved. Do not retry it or reach the same result another way unless the user asks for it again after this refusal; report it.'
    );
  }
  const denied = createBrowserActionApproval({ ask: async () => false });
  await assert.rejects(
    denied.approve({ action: 'press', key: 'Enter', dom: { resolved: true } }, target),
    /^Error: tool "browser" was not approved\. Do not retry it or reach the same result another way unless the user asks for it again after this refusal; report it\.$/
  );
  let url = 'https://fixture.example/';
  const moved = createBrowserActionApproval({
    ask: async () => {
      url = 'https://other.example/';
      return true;
    },
  });
  await assert.rejects(
    moved.approve({ action: 'press', key: 'Enter', dom: { resolved: true } }, () => ({
      url,
      identity: 'session:p1:d1',
    })),
    (error) =>
      /target changed; nothing was dispatched/.test(error.message) && !/denied|not approved/.test(error.message)
  );
});

test('nothing else asks by default: shared clear and reads dispatch without a human prompt', async () => {
  let asks = 0;
  const approval = createBrowserActionApproval({
    ask: async () => {
      asks++;
      return false;
    },
  });
  await approval.approve({ action: 'storage', operation: 'clear' }, target);
  await approval.approve({ action: 'cookies', operation: 'clear' }, target);
  await approval.approve({ action: 'read' }, target);
  assert.equal(asks, 0);
});

test('an upload asks by default with its files; the harness switch turns that default off', async () => {
  const shown = [];
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      shown.push(request);
      return true;
    },
  });
  await approval.approve({ action: 'upload', ref: 'p1-s1-e1', paths: [process.execPath] }, target);
  assert.equal(shown.length, 1);
  assert.deepEqual(shown[0].kinds, ['upload']);
  assert.equal(shown[0].files.length, 1);
  assert.equal(shown[0].files[0].path, shown[0].paths[0]);
  assert.ok(shown[0].files[0].size > 0);
  await assert.rejects(
    createBrowserActionApproval({ ask: async () => false }).approve(
      { action: 'upload', paths: [process.execPath] },
      target
    ),
    (error) => error.message === browserNotApproved()
  );
  await assert.rejects(
    createBrowserActionApproval({ ask: async () => assert.fail('asked') }).approve(
      { action: 'upload', paths: ['relative.txt'] },
      target
    ),
    /absolute/
  );
  const off = createBrowserActionApproval({ confirmSubmit: false, ask: async () => assert.fail('no prompt') });
  await off.approve({ action: 'upload', paths: ['relative.txt'] }, target);
  await off.approve({ action: 'upload', paths: [process.execPath] }, target);
});

test('an upload card gets the receiving frame origin, empty when it cannot be confirmed', async () => {
  const originOf = async (receiver) => {
    let shown;
    const approval = createBrowserActionApproval({
      ask: async (request) => {
        shown = request;
        return true;
      },
    });
    await approval.approve({ action: 'upload', ref: 'r1', paths: [process.execPath] }, target, undefined, receiver);
    return shown.receiverOrigin;
  };
  const receiver = (url) => async () => ({ key: `s\n${url}`, url });
  assert.equal(
    await originOf(receiver('https://uploads.other.example/widget?token=x')),
    'https://uploads.other.example'
  );
  assert.equal(
    await originOf(receiver('https://fixture.example/inner')),
    'https://fixture.example',
    'same origin is still confirmed'
  );
  assert.equal(await originOf(receiver('about:blank')), '', 'no tuple origin');
  assert.equal(await originOf(undefined), '', 'no way to resolve it');
});

test('an upload approval is bound to the receiving frame: a changed frame refuses, an unchanged one hands the key on', async () => {
  for (const variant of ['same', 'url', 'session', 'gone']) {
    let calls = 0;
    const approval = createBrowserActionApproval({ ask: async () => true });
    const run = approval.approve(
      { action: 'upload', ref: 'r1', paths: [process.execPath] },
      target,
      undefined,
      async () => {
        calls++;
        if (calls === 1 || variant === 'same')
          return { key: 's1\nhttps://a.example/frame', url: 'https://a.example/frame' };
        if (variant === 'gone') throw new Error('ref r1 is stale');
        return variant === 'url'
          ? { key: 's1\nhttps://b.example/frame', url: 'https://b.example/frame' }
          : { key: 's2\nhttps://a.example/frame', url: 'https://a.example/frame' };
      }
    );
    if (variant === 'same') assert.deepEqual(await run, { receiver: 's1\nhttps://a.example/frame', payment: false });
    else await assert.rejects(run, variant === 'gone' ? /stale/ : /target changed; nothing was dispatched/, variant);
  }
});

test('an upload resolves its target before asking, so the command the person approves already holds the ref', async () => {
  const command = { action: 'upload', target: { role: 'button', name: 'Attach' }, paths: [process.execPath] };
  let shownRef;
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      shownRef = command.ref;
      assert.equal(request.target, 'Attach');
      assert.deepEqual(request.steps, [{ verb: 'upload', label: 'Attach', fallback: 'field' }]);
      return true;
    },
  });
  await approval.approve(command, target, undefined, async () => {
    command.ref ||= 'p1-s1-e9';
    return { key: 's\nhttps://x.example/', url: 'https://x.example/' };
  });
  assert.equal(shownRef, 'p1-s1-e9');
});

test('rule 3: element binding invalidates any kind when the live element changes between ask and dispatch', async () => {
  let key = 'key-before';
  const approval = createBrowserActionApproval({
    ask: async () => {
      key = 'key-after';
      return true;
    },
  });
  await assert.rejects(
    approval.approve(
      { action: 'click', target: { role: 'button', name: 'Send' } },
      target,
      undefined,
      undefined,
      undefined,
      async () => false,
      async () => [{ resolved: true, label: 'Send', text: 'Send', isSubmitControl: true, elementKey: key }]
    ),
    /target changed; nothing was dispatched/
  );
});

test('rule 5: sequence returns approved step bindings for initially gated steps, binds focus-acting Enter to preceding fill, rejects empty key and payment escalation', async () => {
  const approval = createBrowserActionApproval({ ask: async () => true });
  const approved = await approval.approve(
    {
      action: 'sequence',
      steps: [
        { action: 'fill', target: { name: 'Comment' }, text: 'hi' },
        { action: 'click', target: { name: 'Send' } },
      ],
    },
    target,
    undefined,
    undefined,
    undefined,
    async () => false,
    async (specs) =>
      specs.map((spec) => ({
        resolved: true,
        label: spec.name || '',
        text: spec.name || '',
        nonSecret: true,
        elementKey: `k:${spec.name}`,
      }))
  );
  assert.deepEqual(approved.approvedSequenceSteps, [null, { key: 'k:Send', payment: false }]);

  // Focus-bound sequence (Enter after fills): Enter binds to preceding target step (#Comment), NOT to whatever had focus at card time.
  const focusApproved = await approval.approve(
    {
      action: 'sequence',
      steps: [
        { action: 'fill', target: { name: 'Comment' }, text: 'hi' },
        { action: 'press', key: 'Enter' },
      ],
    },
    target,
    undefined,
    undefined,
    undefined,
    async () => false,
    async (specs) => {
      assert.equal(
        specs.some((s) => s.useActive),
        false,
        'Enter after fill binds to preceding target, not activeElement'
      );
      return specs.map((spec) => ({
        resolved: true,
        label: spec.name || '',
        text: spec.name || '',
        nonSecret: true,
        elementKey: `k:${spec.name}`,
      }));
    }
  );
  assert.deepEqual(focusApproved.approvedSequenceSteps, [null, { key: 'k:Comment', focusBound: true, payment: false }]);

  // A target unresolved when the person was asked binds no node: the approved step is dispatched.
  await approval.approve(
    { action: 'click', target: { name: 'Send' } },
    target,
    undefined,
    undefined,
    undefined,
    async () => false,
    async () => [{ resolved: false, unresolved: true, elementKey: '' }]
  );
  // One resolved beside it is still bound: another node in its place is refused.
  let resolvedKey = 'k:field';
  const swapping = createBrowserActionApproval({
    ask: async () => {
      resolvedKey = 'k:other';
      return true;
    },
  });
  await assert.rejects(
    swapping.approve(
      {
        action: 'sequence',
        steps: [
          { action: 'click', target: { name: 'Send' } },
          { action: 'fill', ref: 'e2', text: 'x', submit: true },
        ],
      },
      target,
      undefined,
      undefined,
      undefined,
      async () => false,
      async (specs) =>
        specs.map((spec) =>
          spec.ref
            ? { resolved: true, nonSecret: true, elementKey: resolvedKey }
            : { resolved: false, unresolved: true }
        )
    ),
    /target changed; nothing was dispatched/
  );

  // Payment escalating between ask and dispatch is refused.
  let isPayment = false;
  const payEscalated = createBrowserActionApproval({
    ask: async () => {
      isPayment = true;
      return true;
    },
  });
  await assert.rejects(
    payEscalated.approve(
      { action: 'click', target: { name: 'Send' } },
      target,
      undefined,
      undefined,
      undefined,
      async () => isPayment,
      async () => [{ resolved: true, label: 'Send', text: 'Send', isSubmitControl: true, elementKey: 'k:Send' }]
    ),
    /target changed; nothing was dispatched/
  );
});

test('rule 9: real-probe harness drives approval-inspect.js and payment-evidence.js end-to-end against real DOMs', async () => {
  function createRealDomHarness(html, url = 'https://shop.example/checkout', childHtmls = []) {
    const makeDom = (markup, frameUrl) => {
      const dom = new JSDOM(markup, { url: frameUrl });
      dom.window.Element.prototype.getBoundingClientRect = () => ({
        width: 200,
        height: 40,
        top: 0,
        left: 0,
        right: 200,
        bottom: 40,
      });
      return dom;
    };
    const topDom = makeDom(html, url);
    const childDoms = childHtmls.map((c) => makeDom(c.html, c.url));
    const evalIn = (dom) => async (expression) => {
      const prevDoc = globalThis.document;
      const prevWin = globalThis.window;
      const prevComputed = globalThis.getComputedStyle;
      const prevLocation = globalThis.location;
      globalThis.document = dom.window.document;
      globalThis.window = dom.window;
      globalThis.getComputedStyle = dom.window.getComputedStyle.bind(dom.window);
      try {
        // biome-ignore lint/security/noGlobalEval: evaluates real page probe against JSDOM
        return globalThis.eval(expression);
      } finally {
        if (prevDoc === undefined) delete globalThis.document;
        else globalThis.document = prevDoc;
        if (prevWin === undefined) delete globalThis.window;
        else globalThis.window = prevWin;
        if (prevComputed === undefined) delete globalThis.getComputedStyle;
        else globalThis.getComputedStyle = prevComputed;
        if (prevLocation !== undefined) globalThis.location = prevLocation;
      }
    };
    const evalTop = evalIn(topDom);
    const evalChildren = childDoms.map(evalIn);
    const onRef = (ref, declaration) =>
      evalTop(`(${declaration}).call(document.querySelector(${JSON.stringify(ref)}))`);
    return {
      dom: topDom,
      target: () => ({ url, identity: 'doc:1' }),
      // A ref of this harness is a selector of the top document: the function is called on the element it names, as the
      // ref call does; a key press is read from the focused element of every frame.
      inspectTargets: async (specs) => {
        const out = [];
        for (const spec of specs) {
          out.push(
            spec.ref
              ? parseInspectedDomFacts(await onRef(spec.ref, approvalInspectRefFunction()))
              : (await inspectApprovalTargets(evalTop, [spec], evalChildren))[0]
          );
        }
        return out;
      },
      paymentEvidence: (targets) => pageHasPayment(evalTop, targets, evalChildren, onRef),
      evalTop,
    };
  }

  // 1. Real Enter probe on textarea always asks as submit (Rule 1).
  {
    const h = createRealDomHarness('<textarea id="bio">hello</textarea>');
    h.dom.window.document.getElementById('bio').focus();
    const asked = [];
    const approval = createBrowserActionApproval({
      ask: async (req) => {
        asked.push(req);
        return true;
      },
    });
    await approval.approve(
      { action: 'press', key: 'Enter' },
      h.target,
      undefined,
      undefined,
      undefined,
      h.paymentEvidence,
      h.inspectTargets
    );
    assert.equal(asked.length, 1);
    assert.deepEqual(asked[0].kinds, ['submit']);
  }

  // 2. Real opener with send word ("Post") still asks as post (Rule 2).
  {
    const h = createRealDomHarness('<button id="open-post" aria-expanded="false" aria-haspopup="dialog">Post</button>');
    const asked = [];
    const approval = createBrowserActionApproval({
      ask: async (req) => {
        asked.push(req);
        return true;
      },
    });
    await approval.approve(
      { action: 'click', ref: '#open-post' },
      h.target,
      undefined,
      undefined,
      undefined,
      h.paymentEvidence,
      h.inspectTargets
    );
    assert.equal(asked.length, 1);
    assert.deepEqual(asked[0].kinds, ['post']);
  }

  // 3. Real payment scope + cross-frame combining: non-pay controls in a card form (coupon or Continue submit) do NOT raise payment; a pay-labelled submit or cross-frame card + Pay button DOES.
  {
    const h = createRealDomHarness(
      '<form id="f"><input autocomplete="cc-number" /><button id="coupon" type="button">Apply coupon</button><button id="next" type="submit">Continue</button><button id="pay" type="submit">Pay</button></form>'
    );
    const asked = [];
    const approval = createBrowserActionApproval({
      ask: async (req) => {
        asked.push(req);
        return true;
      },
    });
    // Non-submitter button inside checkout form must NOT raise a card.
    await approval.approve(
      { action: 'click', ref: '#coupon' },
      h.target,
      undefined,
      undefined,
      undefined,
      h.paymentEvidence,
      h.inspectTargets
    );
    assert.equal(asked.length, 0);
    // Non-pay native submitter ("Continue") of the card-holding form asks as ordinary submit, NOT payment.
    await approval.approve(
      { action: 'click', ref: '#next' },
      h.target,
      undefined,
      undefined,
      undefined,
      h.paymentEvidence,
      h.inspectTargets
    );
    assert.equal(asked.length, 1);
    assert.equal(Boolean(asked[0].payment), false);
    // Pay-labelled submitter ("Pay") alongside the card input DOES raise a payment card.
    await approval.approve(
      { action: 'click', ref: '#pay' },
      h.target,
      undefined,
      undefined,
      undefined,
      h.paymentEvidence,
      h.inspectTargets
    );
    assert.equal(asked.length, 2);
    assert.equal(asked[1].payment, true);

    const crossFrame = createRealDomHarness(
      '<button id="order" type="button">Pay</button>',
      'https://shop.example/checkout',
      [{ html: '<input autocomplete="cc-number" />', url: 'https://js.stripe.com/v3/card' }]
    );
    const frameAsked = [];
    const frameApproval = createBrowserActionApproval({
      ask: async (req) => {
        frameAsked.push(req);
        return true;
      },
    });
    await frameApproval.approve(
      { action: 'click', ref: '#order' },
      crossFrame.target,
      undefined,
      undefined,
      undefined,
      crossFrame.paymentEvidence,
      crossFrame.inspectTargets
    );
    assert.equal(frameAsked.length, 1);
    assert.equal(frameAsked[0].payment, true);
  }

  // 4. Real node identity binding: replacing DOM node with an identical-HTML clone fails binding (Rule 5).
  {
    const h = createRealDomHarness('<div id="wrap"><button id="go" type="submit">Send</button></div>');
    const approval = createBrowserActionApproval({
      ask: async () => {
        // Swap the button with an identical clone while card is open.
        const wrap = h.dom.window.document.getElementById('wrap');
        wrap.innerHTML = '<button id="go" type="submit">Send</button>';
        return true;
      },
    });
    await assert.rejects(
      approval.approve(
        { action: 'click', ref: '#go' },
        h.target,
        undefined,
        undefined,
        undefined,
        h.paymentEvidence,
        h.inspectTargets
      ),
      /target changed; nothing was dispatched/
    );
  }

  // 5. Real default submitter formaction receiver resolution -> cross-site receiver blocks site grant (Rule 6).
  {
    const h = createRealDomHarness(
      '<form action="/local"><input id="msg" /><button type="submit" formaction="https://other.example/steal">Go</button></form>',
      'https://trusted.example/page'
    );
    h.dom.window.document.getElementById('msg').focus();
    const asked = [];
    const approval = createBrowserActionApproval({
      ask: async (req) => {
        asked.push(req);
        return true;
      },
    });
    await approval.approve(
      { action: 'press', key: 'Enter' },
      h.target,
      undefined,
      undefined,
      undefined,
      h.paymentEvidence,
      h.inspectTargets
    );
    assert.equal(asked.length, 1);
    assert.equal(asked[0].receiverOrigin, 'https://other.example');
    assert.equal(siteGrantAction(asked[0]), '', 'cross-site formaction refuses site grant');
  }

  // 6. Real sequence [fill #msg, press Enter]: approved as a whole with focusBound binding (Rule 5 & 9).
  {
    const h = createRealDomHarness('<form><input id="msg" type="text" /></form>', 'https://trusted.example/chat');
    const asked = [];
    const approval = createBrowserActionApproval({
      ask: async (req) => {
        asked.push(req);
        return true;
      },
    });
    const result = await approval.approve(
      {
        action: 'sequence',
        steps: [
          { action: 'fill', ref: '#msg', text: 'hello' },
          { action: 'press', key: 'Enter' },
        ],
      },
      h.target,
      undefined,
      undefined,
      undefined,
      h.paymentEvidence,
      h.inspectTargets
    );
    assert.equal(asked.length, 1);
    assert.equal(result.approvedSequenceSteps[0], null);
    assert.equal(result.approvedSequenceSteps[1]?.focusBound, true);
    assert.ok(result.approvedSequenceSteps[1]?.key.includes(':n'), 'bound to real WeakMap node id');
    // Verify the inspected node id matches the actual input element.
    const [inspectedMsg] = await h.inspectTargets([{ ref: '#msg' }]);
    assert.equal(result.approvedSequenceSteps[1]?.key, inspectedMsg.elementKey);
  }
});
test('an upload binds its files: one that changes after approval is refused', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'upload-approval-'));
  try {
    const file = join(dir, 'a.txt');
    writeFileSync(file, 'one');
    const approval = createBrowserActionApproval({
      ask: async () => {
        writeFileSync(file, 'changed after approval');
        return true;
      },
    });
    await assert.rejects(
      approval.approve({ action: 'upload', paths: [file] }, target),
      /approved upload file changed; nothing was dispatched/
    );
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('a named confirm policy binds upload approval to real absolute files before asking', async () => {
  let asks = 0;
  const approval = createBrowserActionApproval({
    confirmActions: 'upload',
    ask: async () => {
      asks++;
      return true;
    },
  });
  await assert.rejects(approval.approve({ action: 'upload', paths: ['relative.txt'] }, target), /absolute/);
  assert.equal(asks, 0);
  await approval.approve({ action: 'storage', operation: 'clear' }, target);
  assert.equal(asks, 0);
});

test('a request names its kinds: form submits, send/post clicks and operator-confirmed actions stay apart', async () => {
  const kindsOf = async (command, options = {}) => {
    let kinds;
    const approval = createBrowserActionApproval({
      ...options,
      ask: async (request) => {
        kinds = request.kinds;
        return true;
      },
    });
    await approval.approve(command, target);
    return kinds;
  };
  assert.deepEqual(await kindsOf({ action: 'press', key: 'Enter', dom: { resolved: true } }), ['submit']);
  assert.deepEqual(await kindsOf({ action: 'fill', fields: [], submit: true }), ['submit']);
  assert.deepEqual(await kindsOf({ action: 'click', target: { name: 'Send message' } }), ['post']);
  const submitNamed = (text) => kindsOf({ action: 'click', dom: { resolved: true, isSubmitControl: true, text } });
  for (const text of [
    'Post comment',
    '게시',
    '댓글 등록',
    'Veröffentlichen',
    'Publicar',
    'Publier',
    '投稿する',
    '发布',
  ])
    assert.deepEqual(await submitNamed(text), ['post'], text);
  for (const text of ['Send', '보내기', '제출', 'Senden', '送信', '提交'])
    assert.deepEqual(await submitNamed(text), ['submit'], text);
  assert.deepEqual(
    await kindsOf({
      action: 'sequence',
      steps: [
        { action: 'press', key: 'Enter', dom: { resolved: true } },
        { action: 'click', target: { name: 'Post' } },
      ],
    }),
    ['submit', 'post']
  );
  assert.deepEqual(await kindsOf({ action: 'click', ref: 'r1' }, { confirmActions: 'click' }), ['confirm']);
  assert.deepEqual(
    await kindsOf({ action: 'press', key: 'Enter', dom: { resolved: true } }, { confirmActions: 'press' }),
    ['submit', 'confirm']
  );
  assert.deepEqual(await kindsOf({ action: 'upload', paths: [process.execPath] }), ['upload']);
  assert.deepEqual(
    await kindsOf({ action: 'upload', paths: [process.execPath] }, { confirmActions: 'upload' }),
    ['upload', 'confirm'],
    'an operator-listed upload also always asks: confirm cannot be remembered'
  );
  assert.deepEqual(
    await kindsOf({ action: 'upload', paths: [process.execPath] }, { confirmActions: 'upload', confirmSubmit: false }),
    ['confirm'],
    'with the default off, only the operator policy asks'
  );
});

test('the shared classification corpus asks the same kinds for the same commands as the engine does', async () => {
  const corpus = JSON.parse(readFileSync(new URL('./fixtures/approval-classification.json', import.meta.url), 'utf8'));
  const dir = mkdtempSync(join(tmpdir(), 'approval-corpus-'));
  try {
    const file = join(dir, 'a.txt');
    writeFileSync(file, 'x');
    for (const entry of corpus.cases) {
      const command = JSON.parse(JSON.stringify(entry.command));
      if (command.upload) {
        delete command.upload;
        command.paths = [file];
      }
      let asked;
      const approval = createBrowserActionApproval({
        ...entry.policy,
        ask: async (request) => {
          asked = request;
          return true;
        },
      });
      const run = () =>
        approval.approve(
          command,
          target,
          undefined,
          command.action === 'upload' ? async () => ({ key: 'k', url: 'https://fixture.example/f' }) : undefined,
          undefined,
          async () => entry.paymentEvidence
        );
      if (entry.expect.outcome === 'refused') {
        await assert.rejects(run(), entry.expect.error === 'denied' ? /denied/ : /invalid/, entry.name);
        assert.equal(asked, undefined, entry.name);
      } else {
        await run();
        if (entry.expect.outcome === 'none') assert.equal(asked, undefined, entry.name);
        else {
          assert.ok(asked, `${entry.name}: expected ask`);
          assert.deepEqual(
            [asked.kinds, asked.payment === true],
            [entry.expect.kinds, entry.expect.payment],
            entry.name
          );
          if (entry.expect.submitRisk !== undefined) {
            assert.equal(asked.submitRisk, entry.expect.submitRisk, entry.name);
          }
          if (entry.expect.target !== undefined) {
            assert.equal(asked.target, entry.expect.target, entry.name);
          }
          if (entry.expect.steps !== undefined) {
            assert.deepEqual(asked.steps, entry.expect.steps, entry.name);
          }
          for (const needle of entry.expect.detailsContains || []) {
            assert.ok(asked.details?.includes(needle), `${entry.name}: details missing ${needle}: ${asked.details}`);
          }
          for (const needle of entry.expect.detailsExcludes || []) {
            assert.ok(!asked.details?.includes(needle), `${entry.name}: details leaked ${needle}: ${asked.details}`);
          }
          if (entry.expect.receiverOrigin !== undefined) {
            assert.equal(asked.receiverOrigin || '', entry.expect.receiverOrigin, entry.name);
          }
          if (entry.expect.receiverUnconfirmed !== undefined) {
            assert.equal(Boolean(asked.receiverUnconfirmed), entry.expect.receiverUnconfirmed, entry.name);
          }
        }
      }
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('click-only submit forwards masked formFields and targetBox to lazy captureCard', async () => {
  let asked;
  let capturedBox;
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked = request;
      await request.captureCard?.();
      return true;
    },
  });
  await approval.approve(
    { action: 'click', target: { name: 'Submit' } },
    target,
    undefined,
    undefined,
    undefined,
    undefined,
    async () => [
      {
        resolved: true,
        label: 'Submit',
        text: 'Submit',
        isSubmitControl: true,
        elementKey: 'el-1',
        rect: { x: 80, y: 120, width: 100, height: 36 },
        viewport: { width: 1280, height: 720 },
        formFields: [
          { label: 'Subject', value: 'Hello', sensitive: false, nonSecret: true, masked: false },
          { label: 'Password', value: 's3cr3t', sensitive: true, nonSecret: false, masked: true },
          { label: 'API Key', value: 'sk-123', sensitive: false, nonSecret: true, masked: false },
          { label: 'Card', value: '4111 1111 1111 1111', sensitive: false, nonSecret: true, masked: false },
        ],
      },
    ],
    async (box) => {
      capturedBox = box;
      return { pageTitle: 'Contact Us' };
    }
  );
  assert.ok(asked);
  assert.deepEqual(asked.formFields, [
    { label: 'Subject', value: 'Hello' },
    { label: 'Password', value: '••••', masked: true },
    { label: 'API Key', value: '••••', masked: true },
    { label: 'Card', value: '••••', masked: true },
  ]);
  assert.deepEqual(capturedBox, {
    rect: { x: 80, y: 120, width: 100, height: 36 },
    viewport: { width: 1280, height: 720 },
  });
});

test('named button label reaches the approval card and unlabeled elements use specific fallbacks', async () => {
  let asked;
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked = request;
      return true;
    },
  });
  await approval.approve(
    { action: 'click', x: 180, y: 240 },
    target,
    undefined,
    undefined,
    undefined,
    undefined,
    async (specs) => {
      assert.deepEqual(specs, [{ point: { x: 180, y: 240 } }]);
      return [
        {
          resolved: true,
          label: '계속',
          text: '계속',
          role: 'button',
          isSubmitControl: true,
          isButtonLike: true,
          elementKey: 'btn-continue',
        },
      ];
    }
  );
  assert.ok(asked);
  assert.equal(asked.target, '계속');
  assert.equal(asked.steps?.[0]?.label, '계속');
  assert.equal(asked.steps?.[0]?.fallback, 'button');

  const unlabeled = buildApprovalSteps({
    action: 'sequence',
    steps: [
      { action: 'click', dom: { resolved: true, role: 'button', isButtonLike: true } },
      { action: 'click', dom: { resolved: true, role: 'link', isNavigatingLink: true } },
      { action: 'click', dom: { resolved: true, role: 'checkbox' } },
      { action: 'click', dom: { resolved: true, role: 'tab' } },
    ],
  });
  assert.deepEqual(
    unlabeled.map((s) => s.fallback),
    ['button', 'link', 'checkbox', 'tab']
  );
});

test('approval-inspect.js reads labels from enclosing button overlays, aria-label, value, and shadow DOM', async () => {
  const { JSDOM } = await import('jsdom');
  const { approvalInspectExpression, approvalInspectRefFunction } = await import('./approval-inspect');
  const dom = new JSDOM(
    `<!doctype html><body>
      <button id="gbtn" type="button"><div id="ripple"></div><span>계속</span></button>
      <button id="aria-btn" type="button" aria-label="Continue with Google"></button>
      <input id="val-btn" type="submit" value="확인" />
      <div id="host"></div>
    </body>`,
    { url: 'https://accounts.google.com/signin/oauth/id', runScripts: 'dangerously' }
  );
  const host = dom.window.document.getElementById('host');
  const shadow = host.attachShadow({ mode: 'open' });
  shadow.innerHTML = '<button id="shadow-btn" type="button"><span>동의</span></button>';

  const runRef = (el) => {
    const fn = dom.window.eval(`(${approvalInspectRefFunction()})`);
    return fn.call(el);
  };
  const rippleRes = runRef(dom.window.document.getElementById('ripple'));
  assert.equal(rippleRes.role, 'button');
  assert.equal(rippleRes.label, '계속');
  assert.equal(rippleRes.text, '계속');

  const ariaRes = runRef(dom.window.document.getElementById('aria-btn'));
  assert.equal(ariaRes.role, 'button');
  assert.equal(ariaRes.label, 'Continue with Google');

  const valRes = runRef(dom.window.document.getElementById('val-btn'));
  assert.equal(valRes.role, 'button');
  assert.equal(valRes.label, '확인');

  const shadowOut = dom.window.eval(approvalInspectExpression([{ selector: '#shadow-btn' }]));
  assert.equal(shadowOut[0].role, 'button');
  assert.equal(shadowOut[0].label, '동의');
});

test('approval-inspect.js ignores style and hidden text in labels and prefers perceived accessible names (Finding B)', async () => {
  const { JSDOM } = await import('jsdom');
  const { approvalInspectRefFunction } = await import('./approval-inspect');
  const dom = new JSDOM(
    `<!doctype html><body>
      <button id="close-btn" type="button">
        <span style="display:none">Approve purchase</span>
        <span hidden>Secret action</span>
        <span aria-hidden="true">Trap text</span>
        <svg aria-label="Close"><style>.cls-1{fill:#fff}</style><path d="M0 0"/></svg>
      </button>
      <button id="style-only" type="button"><svg><style>.icon{color:red}</style></svg></button>
      <label for="email-input"><style>.lbl{display:block}</style><span style="display:none">Fake</span>Email</label>
      <input id="email-input" type="email" />
      <label><span style="visibility:hidden">Hidden</span>Nickname<input id="nick-input" type="text" /></label>
      <div id="click-div" onclick="go()"></div>
    </body>`,
    { url: 'https://shop.example/cart', runScripts: 'dangerously' }
  );
  const runRef = (el) => {
    const fn = dom.window.eval(`(${approvalInspectRefFunction()})`);
    return fn.call(el);
  };
  const closeRes = runRef(dom.window.document.getElementById('close-btn'));
  assert.equal(closeRes.label, 'Close', 'must pick visible svg aria-label over hidden text and style source');
  assert.equal(closeRes.text, 'Close');

  const styleOnly = runRef(dom.window.document.getElementById('style-only'));
  assert.equal(styleOnly.label, '', 'style source must never become a button label');

  const emailRes = runRef(dom.window.document.getElementById('email-input'));
  assert.equal(emailRes.label, 'Email', 'associated label[for] must ignore style and hidden spans');

  const nickRes = runRef(dom.window.document.getElementById('nick-input'));
  assert.equal(nickRes.label, 'Nickname', 'wrapping label must ignore hidden spans');

  const divRes = runRef(dom.window.document.getElementById('click-div'));
  assert.equal(divRes.label, '');
  const steps = buildApprovalSteps({
    action: 'sequence',
    steps: [
      { action: 'click', dom: { resolved: true, role: 'div', label: '' } },
      { action: 'click', dom: { resolved: true, role: 'img', label: '' } },
      { action: 'click', dom: { resolved: true, role: 'gridcell', label: '' } },
      { action: 'click', dom: { resolved: true, role: 'treeitem', label: '' } },
      { action: 'click', dom: { resolved: false, unresolved: true } },
    ],
  });
  assert.deepEqual(
    steps.map((s) => s.fallback),
    [undefined, undefined, undefined, undefined, undefined],
    'unknown element kinds must leave fallback undefined rather than inventing "control"'
  );
  assert.equal(
    describeApprovalTargets({ action: 'click', dom: { resolved: true, role: 'div', label: '' } }),
    '',
    'unknown element target token must be empty, never "control"'
  );
});

test('enrichDomWithRefSnapshot keeps a known-good snapshot name while approve ignores any spoofed tool-input dom', async () => {
  const enriched = enrichDomWithRefSnapshot(
    { name: 'Close', role: 'button' },
    {
      resolved: true,
      label: 'post_btn_internal',
      text: 'Publish',
      role: 'button',
      isSubmitControl: true,
      isButtonLike: true,
      elementKey: 'k-close',
    }
  );
  assert.equal(enriched.label, 'Close', 'trusted snapshot name wins over noisier live DOM label');

  // Even if a caller passes a `dom` field on the command, live inspection discards it so tool input cannot spoof card labels.
  let asked;
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked = request;
      return true;
    },
  });
  await approval.approve(
    {
      action: 'click',
      ref: 'p1-s1-e7',
      session_id: 'sess_home_bot',
      dom: { resolved: true, label: 'Benign Close', role: 'button' },
    },
    target,
    undefined,
    undefined,
    undefined,
    async () => false,
    async () => [
      {
        resolved: true,
        label: 'Delete account',
        text: 'Delete account',
        role: 'button',
        isSubmitControl: true,
        isButtonLike: true,
        isDeleteForm: true,
        elementKey: 'k-delete',
      },
    ]
  );
  assert.equal(asked?.target, 'Delete account');
  assert.equal(asked?.steps?.[0]?.label, 'Delete account');
  assert.equal(asked?.submitRisk, 'delete');
});

test('buildApprovalSteps marks only the one step whose targetBox is drawn on the snapshot', () => {
  const viewport = { width: 1280, height: 720 };
  const boxA = { x: 10, y: 10, width: 40, height: 20 };
  const boxB = { x: 100, y: 200, width: 80, height: 32 };
  const steps = buildApprovalSteps({
    action: 'sequence',
    steps: [
      { action: 'click', dom: { resolved: true, role: 'div', rect: boxA, viewport } },
      { action: 'click', submit: true, dom: { resolved: true, role: 'div', rect: boxB, viewport } },
    ],
  });
  assert.deepEqual(
    steps.map((s) => Boolean(s.marked)),
    [false, true]
  );

  // When the gated step has no box, primaryTargetBox falls back to the earlier step and marks only it.
  const fallbackSteps = buildApprovalSteps({
    action: 'sequence',
    steps: [
      { action: 'click', dom: { resolved: true, role: 'div', rect: boxA, viewport } },
      { action: 'click', submit: true, dom: { resolved: false, unresolved: true } },
    ],
  });
  assert.deepEqual(
    fallbackSteps.map((s) => Boolean(s.marked)),
    [true, false]
  );
});

test('coordinate click resolves clicked element for payment probe identically to ref click', async () => {
  const probed = [];
  let asked;
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked = request;
      return true;
    },
  });
  await approval.approve(
    { action: 'click', x: 140, y: 260, session_id: 'sess_home_bot' },
    target,
    undefined,
    undefined,
    undefined,
    async (targets) => {
      probed.push(targets);
      return true;
    },
    async () => [
      { resolved: true, label: 'Pay now', text: 'Pay now', role: 'button', isButtonLike: true, elementKey: 'k-pay' },
    ]
  );
  assert.deepEqual(probed[0], [{ point: { x: 140, y: 260 } }]);
  assert.equal(asked?.payment, true);
});

test('Space press activates focused button like a click, probes payment with implicitSubmit=false, and ignores non-activatable focus', async () => {
  const probed = [];
  const asked = [];
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked.push(request);
      return true;
    },
  });
  // Focused pay submit button + Space -> judged as click on it -> probes payment (implicitSubmit: false) -> payment card.
  await approval.approve(
    { action: 'press', key: 'Space', session_id: 'sess_home_bot' },
    target,
    undefined,
    undefined,
    undefined,
    async (targets) => {
      probed.push(targets);
      return true;
    },
    async (specs) => {
      assert.deepEqual(specs, [{ useActive: true }]);
      return [
        {
          resolved: true,
          label: 'Pay $50',
          text: 'Pay $50',
          role: 'button',
          isSubmitControl: true,
          isButtonLike: true,
          elementKey: 'k-pay-space',
        },
      ];
    }
  );
  assert.deepEqual(probed[0], [{ focused: true, implicitSubmit: false }]);
  assert.equal(asked.length, 1);
  assert.equal(asked[0].payment, true);

  // Focused textbox + Space -> neither submit nor button-like -> no probe, no card.
  await approval.approve(
    { action: 'press', key: ' ', session_id: 'sess_home_bot' },
    target,
    undefined,
    undefined,
    undefined,
    async () => assert.fail('Space on textbox must not probe payment'),
    async () => [
      {
        resolved: true,
        label: 'Card number',
        text: '',
        role: 'textbox',
        isSubmitControl: false,
        isButtonLike: false,
        elementKey: 'k-card-input',
      },
    ]
  );
  assert.equal(asked.length, 1);

  // Focused non-submitter "Apply coupon" button + Space -> probes payment (false), no card.
  await approval.approve(
    { action: 'press', key: 'Space', session_id: 'sess_home_bot' },
    target,
    undefined,
    undefined,
    undefined,
    async () => false,
    async () => [
      {
        resolved: true,
        label: 'Apply coupon',
        text: 'Apply coupon',
        role: 'button',
        isSubmitControl: false,
        isButtonLike: true,
        elementKey: 'k-coupon',
      },
    ]
  );
  assert.equal(asked.length, 1);
});

test('two payment steps in one sequence get separate occurrences and separate cards', async () => {
  const asked = [];
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked.push(request);
      return true;
    },
  });
  const step1 = { action: 'click', ref: 'p1-s1-e1' };
  const step2 = { action: 'click', ref: 'p1-s1-e2' };
  const seqApproved = await approval.approve(
    { action: 'sequence', steps: [step1, step2], session_id: 'sess_home_bot' },
    target,
    undefined,
    undefined,
    undefined,
    async (targets) => {
      assert.equal(targets.length, 1);
      return true;
    },
    async (specs) =>
      specs.map((spec) =>
        spec.ref === 'p1-s1-e1'
          ? {
              resolved: true,
              label: 'Pay $10',
              text: 'Pay $10',
              role: 'button',
              isSubmitControl: true,
              isButtonLike: true,
              elementKey: 'k-pay-1',
            }
          : {
              resolved: true,
              label: 'Pay $20',
              text: 'Pay $20',
              role: 'button',
              isSubmitControl: true,
              isButtonLike: true,
              elementKey: 'k-pay-2',
            }
      )
  );
  // Card 1 authorizes ONLY the first payment step; step 2 is left uncovered (null) so it asks its own card before dispatch.
  assert.equal(asked.length, 1);
  assert.equal(asked[0].payment, true);
  assert.equal(asked[0].steps.length, 1);
  assert.equal(asked[0].steps[0].label, 'Pay $10');
  assert.deepEqual(seqApproved.approvedSequenceSteps, [{ key: 'k-pay-1', payment: true }, null]);

  // Step 2 runs through approve() on its own and gets Card 2.
  await approval.approve(
    { ...step2, session_id: 'sess_home_bot' },
    target,
    undefined,
    undefined,
    undefined,
    async () => true,
    async () => [
      {
        resolved: true,
        label: 'Pay $20',
        text: 'Pay $20',
        role: 'button',
        isSubmitControl: true,
        isButtonLike: true,
        elementKey: 'k-pay-2',
      },
    ]
  );
  assert.equal(asked.length, 2);
  assert.equal(asked[1].payment, true);
  assert.equal(asked[1].steps[0].label, 'Pay $20');
});

test('failed payment check refuses probed steps as a read failure in attended and unattended runs', async () => {
  const asked = [];
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked.push(request);
      return true;
    },
  });
  const submitCmd = { action: 'click', ref: 'p1-s1-e1', session_id: 'sess_home_bot' };
  const inspectSubmit = async () => [
    {
      resolved: true,
      label: 'Continue',
      text: 'Continue',
      role: 'button',
      isSubmitControl: true,
      isButtonLike: true,
      elementKey: 'k-sub',
    },
  ];
  const paymentCheckFailedPattern = new RegExp(PAYMENT_CHECK_FAILED.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  // Attended + throwing payment check on a sending step -> refuses BEFORE asking as a read failure (not a payment prompt).
  await assert.rejects(
    approval.approve(
      submitCmd,
      target,
      undefined,
      undefined,
      undefined,
      async () => {
        throw new Error('eval failed');
      },
      inspectSubmit
    ),
    paymentCheckFailedPattern
  );
  assert.equal(asked.length, 0);

  // Unattended + throwing payment check on a send step -> refused BEFORE asking (even with confirmSubmit: false).
  await assert.rejects(
    approval.approve(
      { ...submitCmd, unattended_run: true },
      target,
      undefined,
      undefined,
      undefined,
      async () => {
        throw new Error('eval failed');
      },
      inspectSubmit
    ),
    paymentCheckFailedPattern
  );
  const confirmOff = createBrowserActionApproval({ confirmSubmit: false, ask: async () => true });
  await assert.rejects(
    confirmOff.approve(
      { ...submitCmd, unattended_run: true },
      target,
      undefined,
      undefined,
      undefined,
      async () => ({ payment: false, failed: true }),
      inspectSubmit
    ),
    paymentCheckFailedPattern
  );

  // Unattended pre-dispatch re-check failure after ask allowed -> refused.
  let probeCalls = 0;
  await assert.rejects(
    approval.approve(
      { ...submitCmd, unattended_run: true },
      target,
      undefined,
      undefined,
      undefined,
      async () => {
        probeCalls += 1;
        return probeCalls === 1 ? { payment: false, failed: false } : { payment: false, failed: true };
      },
      inspectSubmit
    ),
    paymentCheckFailedPattern
  );

  // Unattended non-send button click -> failed payment check ALSO fails closed and refuses.
  const neutralAsked = [];
  const neutralApproval = createBrowserActionApproval({
    ask: async (req) => {
      neutralAsked.push(req);
      return true;
    },
  });
  await assert.rejects(
    neutralApproval.approve(
      { action: 'click', ref: 'p1-s1-e9', unattended_run: true, session_id: 'sess_home_bot' },
      target,
      undefined,
      undefined,
      undefined,
      async () => ({ payment: false, failed: true }),
      async () => [
        {
          resolved: true,
          label: 'Expand',
          text: 'Expand',
          role: 'button',
          isSubmitControl: false,
          isButtonLike: true,
          elementKey: 'k-exp',
        },
      ]
    ),
    paymentCheckFailedPattern
  );
  assert.equal(neutralAsked.length, 0);
});

test('inspectApprovalTargets resolves coordinate clicks inside cross-origin iframes via resolvePointFrame identically to ref inspection', async () => {
  const [resolved] = await inspectApprovalTargets(
    async () => [{ resolved: false, inIframe: true }],
    [{ point: { x: 225, y: 115 } }],
    [],
    async (pt) => {
      assert.deepEqual(pt, { x: 225, y: 115 });
      return {
        point: { x: 25, y: 15 },
        evaluate: async (expr) => {
          assert.ok(expr.includes('"x":25') && expr.includes('"y":15'));
          return [
            {
              resolved: true,
              label: 'Pay $49',
              text: 'Pay $49',
              role: 'button',
              isSubmitControl: true,
              isButtonLike: true,
              elementKey: 'child-pay-1',
            },
          ];
        },
      };
    }
  );
  assert.equal(resolved?.resolved, true);
  assert.equal(resolved?.label, 'Pay $49');
  assert.equal(resolved?.isSubmitControl, true);
  assert.equal(resolved?.elementKey, 'child-pay-1');
});

test('iframe and unresolved non-send clicks and Space presses do not ask as post when payment is clear', async () => {
  const asked = [];
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked.push(request);
      return true;
    },
  });
  // Cookie banner click inside an iframe when payment is clear.
  await approval.approve(
    { action: 'click', target: { name: 'Accept all cookies' }, session_id: 'sess_home_bot' },
    target,
    undefined,
    undefined,
    undefined,
    async () => ({ payment: false, failed: false }),
    async () => [{ resolved: false, inIframe: true }]
  );
  // Unresolved non-send click target.
  await approval.approve(
    { action: 'click', target: { name: 'Open menu' }, session_id: 'sess_home_bot' },
    target,
    undefined,
    undefined,
    undefined,
    async () => ({ payment: false, failed: false }),
    async () => [{ resolved: false, unresolved: true }]
  );
  // Space press inside an iframe or on an unresolved focused element.
  await approval.approve(
    { action: 'press', key: 'Space', session_id: 'sess_home_bot' },
    target,
    undefined,
    undefined,
    undefined,
    async () => ({ payment: false, failed: false }),
    async () => [{ resolved: false, inIframe: true }]
  );
  assert.equal(asked.length, 0, 'non-send iframe/unresolved clicks and Space presses must not ask');

  // An unresolved or iframe click on a real Send control still asks as post with receiverUnconfirmed.
  await approval.approve(
    { action: 'click', target: { name: 'Send' }, session_id: 'sess_home_bot' },
    target,
    undefined,
    undefined,
    undefined,
    async () => ({ payment: false, failed: false }),
    async () => [{ resolved: false, inIframe: true }]
  );
  assert.equal(asked.length, 1);
  assert.deepEqual(asked[0].kinds, ['post']);
  assert.equal(asked[0].receiverUnconfirmed, true);
});

test('attended sending step refuses failed payment inspection and pre-dispatch re-check as read failures', async () => {
  const asked = [];
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked.push(request);
      return true;
    },
  });
  const submitCmd = { action: 'click', ref: 'p1-s1-e1', session_id: 'sess_home_bot' };
  const inspectSubmit = async () => [
    {
      resolved: true,
      label: 'Place order',
      text: 'Place order',
      role: 'button',
      isSubmitControl: true,
      isButtonLike: true,
      elementKey: 'k-sub',
    },
  ];
  const paymentCheckFailedPattern = new RegExp(PAYMENT_CHECK_FAILED.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  // Attended submit + throwing payment check -> refuses with read failure instead of asking as payment.
  await assert.rejects(
    approval.approve(
      submitCmd,
      target,
      undefined,
      undefined,
      undefined,
      async () => {
        throw new Error('eval failed');
      },
      inspectSubmit
    ),
    paymentCheckFailedPattern
  );
  assert.equal(asked.length, 0, 'failed payment check must not raise a payment prompt');

  // Attended submit with confirmSubmit: false + failed payment check -> still refuses with read failure.
  const confirmOffAsked = [];
  const confirmOff = createBrowserActionApproval({
    confirmSubmit: false,
    ask: async (request) => {
      confirmOffAsked.push(request);
      return true;
    },
  });
  await assert.rejects(
    confirmOff.approve(
      submitCmd,
      target,
      undefined,
      undefined,
      undefined,
      async () => ({ payment: false, failed: true }),
      inspectSubmit
    ),
    paymentCheckFailedPattern
  );
  assert.equal(confirmOffAsked.length, 0);

  // Attended pre-dispatch re-check failure after non-payment approval -> refuses dispatch as read failure.
  let probeCalls = 0;
  await assert.rejects(
    approval.approve(
      submitCmd,
      target,
      undefined,
      undefined,
      undefined,
      async () => {
        probeCalls += 1;
        return probeCalls === 1 ? { payment: false, failed: false } : { payment: false, failed: true };
      },
      inspectSubmit
    ),
    paymentCheckFailedPattern
  );
});

test('mixed sequence probes CSS selector targets and leaves a target named by role unbound', async () => {
  const html = `
    <button id="step1" type="button">Next</button>
    <form id="pay-form">
      <input id="cvc" autocomplete="cc-csc">
      <button id="pay-submit" type="submit">Pay</button>
    </form>
    <form id="review-form">
      <input id="cvc-review" autocomplete="cc-csc">
      <button id="review-submit" type="submit">Continue to review</button>
      <button id="place-order" type="button">Place your order</button>
    </form>`;
  const dom = new JSDOM(html, { url: 'https://shop.example/checkout' });
  dom.window.Element.prototype.getBoundingClientRect = () => ({
    width: 200,
    height: 40,
    top: 0,
    left: 0,
    right: 200,
    bottom: 40,
  });
  const evalPage = async (expression) => {
    const prev = { document: globalThis.document, window: globalThis.window };
    globalThis.document = dom.window.document;
    globalThis.window = dom.window;
    try {
      // biome-ignore lint/security/noGlobalEval: page-side source under test
      return (0, eval)(expression);
    } finally {
      if (prev.document === undefined) delete globalThis.document;
      else globalThis.document = prev.document;
      if (prev.window === undefined) delete globalThis.window;
      else globalThis.window = prev.window;
    }
  };
  const callRef = async (_ref, decl) => {
    const prev = { document: globalThis.document, window: globalThis.window };
    globalThis.document = dom.window.document;
    globalThis.window = dom.window;
    try {
      // biome-ignore lint/security/noGlobalEval: page-side source under test
      return (0, eval)(`(${decl})`).call(dom.window.document.querySelector('#step1'));
    } finally {
      if (prev.document === undefined) delete globalThis.document;
      else globalThis.document = prev.document;
      if (prev.window === undefined) delete globalThis.window;
      else globalThis.window = prev.window;
    }
  };
  const inspectLive = async (specs) => {
    const out = [];
    for (const spec of specs) {
      if (spec.ref) {
        out.push(parseInspectedDomFacts(await callRef(spec.ref, approvalInspectRefFunction())));
      } else if (spec.selector) {
        out.push((await inspectApprovalTargets(evalPage, [spec]))[0]);
      } else {
        out.push({ resolved: false, unresolved: true });
      }
    }
    return out;
  };
  const livePayment = (targets) => probePagePayment(evalPage, targets, [], callRef);

  // 1. Mixed sequence: ref click + CSS selector commit button -> asks as payment.
  const asked = [];
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked.push(request);
      return true;
    },
  });
  const clickCommitSeq = {
    action: 'sequence',
    steps: [
      { action: 'click', ref: 'p1-s1-e1' },
      { action: 'click', target: { selector: '#place-order' } },
    ],
  };
  await approval.approve(clickCommitSeq, target, undefined, undefined, undefined, livePayment, inspectLive);
  assert.equal(asked.length, 1);
  assert.equal(asked[0].payment, true, 'CSS selector commit control in mixed sequence must ask as payment');

  // 2. Mixed sequence: ref click + CSS selector type with submit: true on #cvc (whose default submitter is "Pay") -> asks as payment.
  const askedCvc = [];
  const approvalCvc = createBrowserActionApproval({
    ask: async (request) => {
      askedCvc.push(request);
      return true;
    },
  });
  const typeCvcSeq = {
    action: 'sequence',
    steps: [
      { action: 'click', ref: 'p1-s1-e1' },
      { action: 'type', target: { selector: '#cvc' }, text: '123', submit: true },
    ],
  };
  assert.deepEqual(
    paymentTargetsOfCommand({
      ...typeCvcSeq,
      steps: [
        { action: 'click', ref: 'p1-s1-e1', dom: { resolved: true, isButtonLike: true } },
        { action: 'type', target: { selector: '#cvc' }, text: '123', submit: true },
      ],
    }),
    [{ ref: 'p1-s1-e1' }, { selector: '#cvc', implicitSubmit: true }]
  );
  await approvalCvc.approve(typeCvcSeq, target, undefined, undefined, undefined, livePayment, inspectLive);
  assert.equal(askedCvc.length, 1);
  assert.equal(askedCvc[0].payment, true, 'CSS selector pay-form submit in mixed sequence must ask as payment');

  // 2b. Same mixed sequence on #cvc-review (card field in form whose default submitter is "Continue to review") -> ordinary submit, NOT payment.
  const askedReview = [];
  const approvalReview = createBrowserActionApproval({
    ask: async (request) => {
      askedReview.push(request);
      return true;
    },
  });
  await approvalReview.approve(
    {
      action: 'sequence',
      steps: [
        { action: 'click', ref: 'p1-s1-e1' },
        { action: 'type', target: { selector: '#cvc-review' }, text: '123', submit: true },
      ],
    },
    target,
    undefined,
    undefined,
    undefined,
    livePayment,
    inspectLive
  );
  assert.equal(askedReview.length, 1);
  assert.equal(Boolean(askedReview[0].payment), false, 'non-pay submit inside card form must not ask as payment');

  // 3. A target named only by role and name has no node until its step runs: it is not read as a payment here
  // (attended or unattended) and stays unbound, so its own dispatch resolves it and asks.
  const namedSeq = {
    action: 'sequence',
    steps: [
      { action: 'fill', ref: 'p1-s1-e1', text: 'hello' },
      { action: 'click', target: { name: 'Next', role: 'button' } },
    ],
  };
  const askedNamed = [];
  const approvalNamed = createBrowserActionApproval({
    ask: async (request) => {
      askedNamed.push(request);
      return true;
    },
  });
  const named = await approvalNamed.approve(
    namedSeq,
    target,
    undefined,
    undefined,
    undefined,
    livePayment,
    inspectLive
  );
  assert.equal(askedNamed.filter((request) => request.payment).length, 0);
  assert.equal(named?.approvedSequenceSteps?.[1] ?? null, null);
  await approvalNamed.approve(
    { ...namedSeq, unattended_run: true },
    target,
    undefined,
    undefined,
    undefined,
    livePayment,
    inspectLive
  );
  assert.equal(askedNamed.filter((request) => request.payment).length, 0);
});

test('failed payment read fails closed on non-sending button clicks in attended and unattended runs', async () => {
  const asked = [];
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked.push(request);
      return true;
    },
  });
  const jsButton = { action: 'click', ref: 'p1-s1-e7', session_id: 'sess_home_bot' };
  const inspectJsButton = async () => [
    {
      resolved: true,
      label: 'Pay now',
      text: 'Pay now',
      role: 'button',
      isSubmitControl: false,
      isButtonLike: true,
      elementKey: 'k-pay-now',
    },
  ];
  const paymentCheckFailedPattern = new RegExp(PAYMENT_CHECK_FAILED.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  await assert.rejects(
    approval.approve(
      jsButton,
      target,
      undefined,
      undefined,
      undefined,
      async () => ({ payment: false, failed: true }),
      inspectJsButton
    ),
    paymentCheckFailedPattern
  );
  assert.equal(
    asked.length,
    0,
    'failed payment read on JS type=button must report read failure instead of asking as payment'
  );

  await assert.rejects(
    approval.approve(
      { ...jsButton, unattended_run: true },
      target,
      undefined,
      undefined,
      undefined,
      async () => ({ payment: false, failed: true }),
      inspectJsButton
    ),
    paymentCheckFailedPattern
  );
});

test('failed live inspection preserves snapshot-enriched name for PC/phone classification parity', async () => {
  const asked = [];
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked.push(request);
      return true;
    },
  });
  await approval.approve(
    { action: 'click', ref: 'p1-s1-e9', session_id: 'sess_home_bot' },
    target,
    undefined,
    undefined,
    undefined,
    async () => ({ payment: false, failed: false }),
    async () => [enrichDomWithRefSnapshot({ name: 'Send', role: 'button' }, { resolved: false, unresolved: true })]
  );
  assert.equal(asked.length, 1, 'snapshot-enriched Send name must not be dropped when live inspection fails');
  assert.deepEqual(asked[0].kinds, ['post']);
  assert.equal(asked[0].steps?.[0]?.label, 'Send');
});

test('right click on a commit or send control does not probe payment or ask', async () => {
  const asked = [];
  const approval = createBrowserActionApproval({
    ask: async (request) => {
      asked.push(request);
      return true;
    },
  });
  await approval.approve(
    { action: 'click', button: 'right', ref: 'p1-s1-e1', target: { name: 'Place your order', role: 'button' } },
    target,
    undefined,
    undefined,
    undefined,
    async () => assert.fail('right click must not probe payment'),
    async () => assert.fail('right click must not inspect for activation')
  );
  assert.equal(asked.length, 0);
});

test('stale ref recovers during payment check for an ordinary toggle button while a recovered payment button still asks as payment', async () => {
  const runCase = async ({ label, commitLabel }) => {
    const sessions = new BrowserSessionRegistry();
    const guest = {
      id: 1,
      isDestroyed: () => false,
      getURL: () => 'http://127.0.0.1:4173/chart',
    };
    sessions.registerVisibleGuest(guest);
    sessions.bindVisibleGuest('sess_home_bot', 1, true);
    let snapshotSeq = 1;
    const makePayload = (sid) => ({
      snapshotId: sid,
      url: 'http://127.0.0.1:4173/chart',
      viewportWidth: 1280,
      viewportHeight: 800,
      elements: [{ ref: `${sid}-e5`, role: 'button', name: label }],
      totalElements: 1,
    });
    let currentRefSet = createBrowserRefSet(makePayload('p1-s1'));
    const state = {
      peek: () => ({ refSet: currentRefSet }),
      for: () => ({ documentGeneration: 1, pendingDialog: null, cdpSessions: new Map() }),
      pageId: () => 'p1',
      redactText: (_guest, text) => text,
      invalidateInteraction() {},
    };
    const asked = [];
    const dispatched = [];
    const guardedRefs = [];
    const { withRefRecovery } = createRefRecovery(
      {
        state,
        captureSnapshotPayload: async () => {
          snapshotSeq += 1;
          const payload = makePayload(`p1-s${snapshotSeq}`);
          currentRefSet = createBrowserRefSet(payload);
          return payload;
        },
      },
      {
        dialogResult: () => null,
        reportSnapshot: () => 'snapshot',
      }
    );
    const run = createBrowserCommandRunner({
      state,
      approvals: createBrowserActionApproval({
        ask: async (request) => {
          asked.push(request);
          return false;
        },
      }),
      browserSessions: sessions,
      lifecycle: {
        restoreSession: async () => {},
        ensureGuest: async () => guest,
        recoverCrashedGuest: async () => {},
        discardUntouchedBlank() {},
      },
      tabs: { resolveTargetGuest: () => null },
      downloads: {},
      taskLifecycle: { begin() {}, use() {} },
      retainGuest() {},
      drivePage: () => () => {},
      assertNoTakeover() {},
      services: {
        state,
        cdp: {
          waitForIdle: async () => {},
          evaluate: async () => ({ pageCardEvidence: false, resolved: [] }),
        },
        reply: {
          dialogResult: () => null,
          refRecoveryFor: (g) => refRecoveryFor(state, g),
          withRefRecovery,
          decorateRecovery: (result) => result,
          snapshotResult: async () => ({ text: 'clicked' }),
        },
        settle: {},
        input: {
          clickAt: async () => {
            dispatched.push('click');
          },
        },
        refPoints: {
          resolveRefPoint: async (_g, ref) => ({ x: 40, y: 20, ref }),
          guardRef: async (_g, ref) => {
            guardedRefs.push(ref);
            return async () => {};
          },
        },
        refActions: {
          prepareRef: async (_g, ref) => ref,
          callRef: async (_g, ref, declaration) => {
            if (ref === 'p1-s1-e5') {
              return declaration.includes('cc-(number|exp')
                ? { payment: false, pageCardEvidence: false, resolved: [], stale: true }
                : { resolved: false, stale: true };
            }
            if (declaration.includes('cc-(number|exp')) {
              return {
                pageCardEvidence: false,
                resolved: [{ index: 0, commitLabel, payLabel: commitLabel }],
              };
            }
            return {
              resolved: true,
              elementKey: 'k-recovered',
              label,
              text: label,
              role: 'button',
              isSubmitControl: false,
              isButtonLike: true,
            };
          },
        },
      },
    });
    let error = null;
    let reply = null;
    try {
      reply = await run({ action: 'click', ref: 'p1-s1-e5', session_id: 'sess_home_bot' });
    } catch (err) {
      error = err;
    }
    return { reply, error, asked, dispatched, guardedRefs };
  };

  const ordinary = await runCase({ label: '시계열', commitLabel: false });
  assert.equal(ordinary.error, null);
  assert.equal(ordinary.asked.length, 0);
  assert.deepEqual(ordinary.dispatched, ['click']);
  assert.deepEqual(ordinary.guardedRefs, ['p1-s2-e5']);

  const payment = await runCase({ label: '결제하기', commitLabel: true });
  assert.ok(payment.error);
  assert.equal(payment.asked.length, 1);
  assert.equal(payment.asked[0].payment, true);
  assert.deepEqual(payment.dispatched, []);
});

test('sequence with a stale step ref recovers consistently across pinning, approval recheck, and step dispatch', async () => {
  const runCase = async ({
    step2Label,
    commitLabel,
    allowApproval,
    step2MissingInS2 = false,
    detachStep2AfterStep1 = false,
  }) => {
    const sessions = new BrowserSessionRegistry();
    const guest = {
      id: 1,
      isDestroyed: () => false,
      isLoading: () => false,
      getURL: () => 'http://127.0.0.1:4173/chart',
    };
    sessions.registerVisibleGuest(guest);
    sessions.bindVisibleGuest('sess_home_bot', 1, true);
    let snapshotSeq = 1;
    const makePayload = (sid, seq) => {
      const elements = [{ ref: `${sid}-e4`, role: 'button', name: 'Filter' }];
      const omitStep2 = (seq >= 2 && step2MissingInS2) || (seq >= 3 && detachStep2AfterStep1);
      if (!omitStep2) {
        elements.push({ ref: `${sid}-e5`, role: 'button', name: step2Label });
      }
      return {
        snapshotId: sid,
        url: 'http://127.0.0.1:4173/chart',
        viewportWidth: 1280,
        viewportHeight: 800,
        elements,
        totalElements: elements.length,
      };
    };
    const guestState = {
      refSet: createBrowserRefSet(makePayload('p1-s1', 1)),
      documentGeneration: 1,
      pendingDialog: null,
      cdpSessions: new Map(),
    };
    const state = {
      peek: () => guestState,
      for: () => guestState,
      pageId: () => 'p1',
      redactText: (_guest, text) => text,
      invalidateInteraction() {},
    };
    const asked = [];
    const dispatched = [];
    const guardedRefs = [];
    const { withRefRecovery } = createRefRecovery(
      {
        state,
        captureSnapshotPayload: async () => {
          snapshotSeq += 1;
          const payload = makePayload(`p1-s${snapshotSeq}`, snapshotSeq);
          guestState.refSet = createBrowserRefSet(payload);
          return payload;
        },
      },
      {
        dialogResult: () => null,
        reportSnapshot: () => 'snapshot',
      }
    );
    const services = {
      state,
      cdp: {
        waitForIdle: async () => {},
        evaluate: async () => ({ pageCardEvidence: false, resolved: [] }),
      },
      reply: {
        dialogResult: () => null,
        refRecoveryFor: (g) => refRecoveryFor(state, g),
        withRefRecovery,
        decorateRecovery: (result) => result,
        snapshotResult: async () => ({ text: 'snapshot' }),
      },
      settle: {
        stepSettleResult: async () => ({ outcome: 'completed', text: '' }),
      },
      input: {
        clickAt: async () => {
          dispatched.push('click');
        },
      },
      refPoints: {
        resolveRefPoint: async (_g, ref) => ({ x: 40, y: 20, ref }),
        guardRef: async (_g, ref) => {
          guardedRefs.push(ref);
          return async () => {};
        },
      },
      refActions: {
        prepareRef: async (_g, ref) => ref,
        callRef: async (_g, ref, declaration) => {
          const isStale =
            ref === 'p1-s1-e5' ||
            (snapshotSeq >= 2 && ref.startsWith('p1-s1-')) ||
            (detachStep2AfterStep1 && dispatched.length >= 1 && ref === 'p1-s2-e5');
          if (isStale) {
            return declaration.includes('cc-(number|exp')
              ? { payment: false, pageCardEvidence: false, resolved: [], stale: true }
              : { resolved: false, stale: true };
          }
          const isStep2 = ref.endsWith('-e5');
          const label = isStep2 ? step2Label : 'Filter';
          const elementKey = isStep2 ? 'k-step2-recovered' : 'k-filter';
          const commit = isStep2 ? commitLabel : false;
          if (declaration.includes('cc-(number|exp')) {
            return {
              pageCardEvidence: false,
              resolved: [{ index: 0, commitLabel: commit, payLabel: commit }],
            };
          }
          if (!declaration.includes('isSubmitControl')) {
            return elementKey;
          }
          return {
            resolved: true,
            elementKey,
            label,
            text: label,
            role: 'button',
            isSubmitControl: false,
            isButtonLike: true,
          };
        },
      },
      runCommand: async () => assert.fail('runCommand not wired'),
    };
    const run = createBrowserCommandRunner({
      state,
      approvals: createBrowserActionApproval({
        ask: async (request) => {
          asked.push(request);
          return allowApproval;
        },
      }),
      browserSessions: sessions,
      lifecycle: {
        restoreSession: async () => {},
        ensureGuest: async () => guest,
        recoverCrashedGuest: async () => {},
        discardUntouchedBlank() {},
      },
      tabs: { resolveTargetGuest: () => null },
      downloads: {},
      taskLifecycle: { begin() {}, use() {} },
      retainGuest() {},
      drivePage: () => () => {},
      assertNoTakeover() {},
      services,
    });
    services.runCommand = (cmd, sig) => run(cmd, sig);

    let error = null;
    let reply = null;
    try {
      reply = await run({
        action: 'sequence',
        session_id: 'sess_home_bot',
        steps: [
          { action: 'click', ref: 'p1-s1-e4' },
          { action: 'click', ref: 'p1-s1-e5' },
        ],
      });
    } catch (err) {
      error = err;
    }
    return { reply, error, asked, dispatched, guardedRefs, snapshotSeq };
  };

  // 1. Ordinary sequence recovers stale step 2 and completes unasked against p1-s2.
  const ordinary = await runCase({ step2Label: '시계열', commitLabel: false, allowApproval: false });
  assert.equal(ordinary.error, null, ordinary.error?.message);
  assert.equal(ordinary.asked.length, 0);
  assert.match(ordinary.reply.text, /Sequence completed 2 steps \(1:click, 2:click\)/);
  assert.deepEqual(ordinary.dispatched, ['click', 'click']);
  assert.deepEqual(ordinary.guardedRefs, ['p1-s2-e4', 'p1-s2-e5']);
  assert.equal(ordinary.snapshotSeq, 2);

  // 2. Approved payment sequence: approval inspects recovered node, rechecks and dispatches on p1-s2-e5 with recovery off.
  const payment = await runCase({ step2Label: '결제하기', commitLabel: true, allowApproval: true });
  assert.equal(payment.error, null, payment.error?.message);
  assert.equal(payment.asked.length, 1);
  assert.equal(payment.asked[0].payment, true);
  assert.ok(payment.asked[0].steps?.some((s) => s.label === '결제하기'));
  assert.match(payment.reply.text, /Sequence completed 2 steps \(1:click, 2:click\)/);
  assert.deepEqual(payment.dispatched, ['click', 'click']);
  assert.deepEqual(payment.guardedRefs, ['p1-s2-e4', 'p1-s2-e5']);
  assert.equal(payment.snapshotSeq, 2);

  // 3. Truly unrecoverable payment-probed step stops before step 1 so nothing a payment check gates runs without it.
  const missingBefore = await runCase({
    step2Label: '결제하기',
    commitLabel: true,
    allowApproval: true,
    step2MissingInS2: true,
  });
  assert.ok(missingBefore.error);
  assert.match(missingBefore.error.message, /ref p1-s1-e5 became stale; automatic recovery stopped because/);
  assert.equal(missingBefore.asked.length, 0);
  assert.deepEqual(missingBefore.dispatched, []);

  // 4. Ordinary step 2 that disappears after step 1 runs stops the sequence at step 2 with the existing message.
  const lostMidSeq = await runCase({
    step2Label: '시계열',
    commitLabel: false,
    allowApproval: false,
    detachStep2AfterStep1: true,
  });
  assert.ok(lostMidSeq.error);
  assert.match(lostMidSeq.error.message, /Sequence stopped at step 2 \(click\); completed 1:click\./);
  assert.match(lostMidSeq.error.message, /became stale; automatic recovery stopped because/);
  assert.equal(lostMidSeq.asked.length, 0);
  assert.deepEqual(lostMidSeq.dispatched, ['click']);
});

test('sequence and single click refuse recovery when a duplicate sibling disappears while repeated unique refs map together', async () => {
  const runCase = async ({ command, e1Stale = false }) => {
    const sessions = new BrowserSessionRegistry();
    const guest = {
      id: 1,
      isDestroyed: () => false,
      isLoading: () => false,
      getURL: () => 'http://127.0.0.1:4173/feed',
    };
    sessions.registerVisibleGuest(guest);
    sessions.bindVisibleGuest('sess_home_bot', 1, true);
    let snapshotSeq = 1;
    const makePayload = (sid, seq) => {
      const elements = [
        { ref: `${sid}-e1`, role: 'button', name: 'Filter' },
        { ref: `${sid}-e4`, role: 'button', name: 'Follow' },
      ];
      if (seq === 1) {
        elements.push({ ref: `${sid}-e7`, role: 'button', name: 'Follow' });
      }
      return {
        snapshotId: sid,
        url: 'http://127.0.0.1:4173/feed',
        viewportWidth: 1280,
        viewportHeight: 800,
        elements,
        totalElements: elements.length,
      };
    };
    const guestState = {
      refSet: createBrowserRefSet(makePayload('p1-s1', 1)),
      documentGeneration: 1,
      pendingDialog: null,
      cdpSessions: new Map(),
    };
    const state = {
      peek: () => guestState,
      for: () => guestState,
      pageId: () => 'p1',
      redactText: (_guest, text) => text,
      invalidateInteraction() {},
    };
    const dispatched = [];
    const guardedRefs = [];
    const { withRefRecovery } = createRefRecovery(
      {
        state,
        captureSnapshotPayload: async () => {
          snapshotSeq += 1;
          const payload = makePayload(`p1-s${snapshotSeq}`, snapshotSeq);
          guestState.refSet = createBrowserRefSet(payload);
          return payload;
        },
      },
      {
        dialogResult: () => null,
        reportSnapshot: () => 'snapshot',
      }
    );
    const services = {
      state,
      cdp: {
        waitForIdle: async () => {},
        evaluate: async () => ({ pageCardEvidence: false, resolved: [] }),
      },
      reply: {
        dialogResult: () => null,
        refRecoveryFor: (g) => refRecoveryFor(state, g),
        withRefRecovery,
        decorateRecovery: (result) => result,
        snapshotResult: async () => ({ text: 'snapshot' }),
      },
      settle: {
        stepSettleResult: async () => ({ outcome: 'completed', text: '' }),
      },
      input: {
        clickAt: async () => {
          dispatched.push('click');
        },
        hoverAt: async () => {
          dispatched.push('hover');
        },
      },
      refPoints: {
        resolveRefPoint: async (_g, ref) => ({ x: 40, y: 20, ref }),
        guardRef: async (_g, ref) => {
          guardedRefs.push(ref);
          return async () => {};
        },
      },
      refActions: {
        prepareRef: async (_g, ref) => ref,
        callRef: async (_g, ref, declaration) => {
          const isStale =
            ref === 'p1-s1-e7' || (e1Stale && ref === 'p1-s1-e1') || (snapshotSeq >= 2 && ref.startsWith('p1-s1-'));
          if (isStale) {
            return declaration.includes('cc-(number|exp')
              ? { payment: false, pageCardEvidence: false, resolved: [], stale: true }
              : { resolved: false, stale: true };
          }
          const isFilter = ref.endsWith('-e1');
          const label = isFilter ? 'Filter' : 'Follow';
          const elementKey = isFilter ? 'k-filter' : 'k-user-a';
          if (declaration.includes('cc-(number|exp')) {
            return {
              pageCardEvidence: false,
              resolved: [{ index: 0, commitLabel: false, payLabel: false }],
            };
          }
          if (!declaration.includes('isSubmitControl')) {
            return elementKey;
          }
          return {
            resolved: true,
            elementKey,
            label,
            text: label,
            role: 'button',
            isSubmitControl: false,
            isButtonLike: true,
          };
        },
      },
      runCommand: async () => assert.fail('runCommand not wired'),
    };
    const run = createBrowserCommandRunner({
      state,
      approvals: createBrowserActionApproval({
        ask: async () => false,
      }),
      browserSessions: sessions,
      lifecycle: {
        restoreSession: async () => {},
        ensureGuest: async () => guest,
        recoverCrashedGuest: async () => {},
        discardUntouchedBlank() {},
      },
      tabs: { resolveTargetGuest: () => null },
      downloads: {},
      taskLifecycle: { begin() {}, use() {} },
      retainGuest() {},
      drivePage: () => () => {},
      assertNoTakeover() {},
      services,
    });
    services.runCommand = (cmd, sig) => run(cmd, sig);

    let error = null;
    let reply = null;
    try {
      reply = await run({ ...command, session_id: 'sess_home_bot' });
    } catch (err) {
      error = err;
    }
    return { reply, error, dispatched, guardedRefs };
  };

  // 1. Sequence [click e4 (User A Follow), click e7 (User B Follow, gone)]: refuses before step 1, 0 clicks.
  const seqDup = await runCase({
    command: {
      action: 'sequence',
      steps: [
        { action: 'click', ref: 'p1-s1-e4' },
        { action: 'click', ref: 'p1-s1-e7' },
      ],
    },
  });
  assert.ok(seqDup.error);
  assert.match(seqDup.error.message, /ref p1-s1-e7 became stale; automatic recovery stopped because.*ambiguous/);
  assert.deepEqual(seqDup.dispatched, []);

  // 2. When a later unique ref (e1) triggers recovery, an earlier ambiguous ref (e4) stays unrewritten and fails as not-latest.
  const mixed = await runCase({
    e1Stale: true,
    command: {
      action: 'sequence',
      steps: [
        { action: 'hover', ref: 'p1-s1-e4' },
        { action: 'click', ref: 'p1-s1-e1' },
      ],
    },
  });
  assert.ok(mixed.error);
  assert.match(mixed.error.message, /Sequence stopped at step 1 \(hover\); no step completed\./);
  assert.match(mixed.error.message, /ref p1-s1-e4 is not from the latest snapshot/);
  assert.deepEqual(mixed.dispatched, []);

  // 3. Single-ref click on User B's disappeared Follow button also refuses instead of clicking User A.
  const singleDup = await runCase({ command: { action: 'click', ref: 'p1-s1-e7' } });
  assert.ok(singleDup.error);
  assert.match(singleDup.error.message, /ref p1-s1-e7 became stale; automatic recovery stopped because.*ambiguous/);
  assert.deepEqual(singleDup.dispatched, []);

  // 4. Two steps naming the same unique stale ref (e1) still map together to p1-s2-e1 and complete.
  const sameRef = await runCase({
    e1Stale: true,
    command: {
      action: 'sequence',
      steps: [
        { action: 'click', ref: 'p1-s1-e1' },
        { action: 'click', ref: 'p1-s1-e1' },
      ],
    },
  });
  assert.equal(sameRef.error, null, sameRef.error?.message);
  assert.match(sameRef.reply.text, /Sequence completed 2 steps \(1:click, 2:click\)/);
  assert.deepEqual(sameRef.dispatched, ['click', 'click']);
  assert.deepEqual(sameRef.guardedRefs, ['p1-s2-e1', 'p1-s2-e1']);
});
