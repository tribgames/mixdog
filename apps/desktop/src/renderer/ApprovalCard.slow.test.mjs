import assert from 'node:assert/strict';
import test from 'node:test';

import {
  act,
  card,
  comment,
  dom,
  easedAt,
  HeldRequestCard,
  installHeightMotion,
  loginDesktop,
  loginPhone,
  loginTakeover,
  MOTION_MS,
  mount,
  publishHeldSettlements,
  QuestionCard,
  React,
  releaseApprovalCardState,
  releaseApprovalSessionState,
  retainHeldSettlements,
  secretRequest,
  settle,
  TranscriptRow,
} from './test-support/approval-card-env.mjs';

test('an outbound post: the question and its service, the target and the editable text, then 거부 · 이 에이전트에 허용 · 이번만 허용', async () => {
  const c = card(comment);
  const ui = await mount(c.element);
  try {
    const prompt = ui.doc.querySelector('.approval-prompt');
    assert.equal(prompt.getAttribute('role'), 'alertdialog');
    assert.equal(ui.doc.getElementById(prompt.getAttribute('aria-labelledby')).textContent, 'Post this comment?');
    // Head → body → foot, in that order.
    assert.deepEqual(
      [...prompt.children].map((node) => node.className),
      ['composer-island-phead approval-head', 'approval-body', 'composer-island-panel-foot']
    );
    assert.equal(ui.doc.querySelector('.approval-service').textContent, 'GitHub');
    assert.equal(ui.doc.querySelector('.approval-target > b').textContent, '22nsuk/mixdog#120');
    assert.deepEqual(ui.rows(), ['Deny', 'Allow for this agent', 'Allow just once']);
    assert.equal(ui.row(2).dataset.tone, 'primary');
    assert.equal(ui.doc.activeElement, ui.row(2), 'the allow takes focus when nothing holds it');
    assert.deepEqual(
      [0, 1, 2].map((index) => ui.row(index).getAttribute('aria-keyshortcuts')),
      ['Escape', null, 'Enter']
    );
    // No text lines under the card (reason, note, scope): what the lasting allow
    // changes is that button's tooltip; the others keep their label.
    assert.equal(ui.doc.querySelector('.approval-reason, .approval-note, .approval-scope'), null);
    assert.equal(
      ui.button('Allow for this agent').title,
      "Post a comment from any tool won't ask again for github-watcher, in any conversation"
    );
    assert.equal(ui.button('Allow just once').title, 'Allow just once');
    const box = ui.doc.querySelector('.approval-edit textarea');
    await ui.type(box, 'Edited text');
    assert.match(ui.doc.querySelector('.approval-edit-row').textContent, /Edited.*Back to original/);
    await ui.click(ui.doc.querySelector('.approval-edit-row button'));
    assert.equal(box.value, 'LGTM');
    await ui.type(box, 'Final');
    await ui.click(ui.button('Allow just once'));
    assert.deepEqual(c.decisions, [{ approved: true, response: 'edit-and-approve', editedArgs: { body: 'Final' } }]);
  } finally {
    await ui.done();
  }
});

test('neither a coding session nor a bot chat names its own agent', async () => {
  const lead = { ...comment, id: 'l1', agentId: 'lead' };
  let ui = await mount(card(lead).element);
  try {
    assert.equal(ui.requester(), undefined);
    assert.equal(
      ui.button('Allow for this agent').title,
      "Post a comment from any tool won't ask again for Lead, in any conversation"
    );
  } finally {
    await ui.done();
  }
  ui = await mount(card({ ...lead, id: 'l2' }, { agentMode: true }).element);
  try {
    assert.equal(ui.requester(), undefined);
    assert.doesNotMatch(ui.doc.querySelector('.approval-head').textContent, /Mixy/);
  } finally {
    await ui.done();
  }
});

test('a bot connector-tool ask offers 이 에이전트에 허용 naming that tool; without remember it is once-only', async () => {
  const ask = { id: 't1', name: 'mcp__notion__create_page', kind: 'approval', agentId: 'github-watcher', args: {} };
  const c = card({ ...ask, remember: ['once', 'agent'] });
  let ui = await mount(c.element);
  try {
    assert.deepEqual(ui.rows(), ['Deny', 'Allow for this agent', 'Allow just once']);
    assert.match(ui.button('Allow for this agent').title, /create_page \(notion\) won't ask again for github-watcher/);
    assert.equal(ui.doc.querySelector('.approval-service').textContent, 'Notion');
    await ui.click(ui.button('Allow for this agent'));
    assert.deepEqual(c.decisions, [{ approved: true, remember: 'agent' }]);
  } finally {
    await ui.done();
  }
  ui = await mount(card({ ...ask, id: 't2' }).element);
  try {
    assert.deepEqual(ui.rows(), ['Deny', 'Allow just once'], 'what is not offered is not there');
    assert.equal(ui.doc.querySelector('.approval-scope'), null);
  } finally {
    await ui.done();
  }
});

test("a held request row offers the scopes the gate gave it: a room seat's row can be always-allowed", async () => {
  const { HeldRequestCard } = await import('./ApprovalCard.tsx');
  const held = {
    id: 'held_1',
    status: 'pending',
    agentId: 'github-watcher',
    kind: 'outbound',
    tool: 'github',
    action: 'comment',
    target: '22nsuk/mixdog#120',
    payload: 'LGTM',
    editable: ['body'],
    remember: ['once', 'agent'],
    run: { kind: 'room', name: 'Standup', sessionId: 'sess_rmem_abc123_github-watcher' },
  };
  const answers = [];
  const rowOf = (row) => React.createElement(HeldRequestCard, { held: row, sessionId: 'sess_home_github-watcher' });
  let ui = await mount(rowOf(held));
  dom.window.mixdogDesktop = {
    resolveToolApprovalForSession: async (sessionId, id, decision) => {
      answers.push([sessionId, id, decision]);
      return true;
    },
  };
  try {
    assert.deepEqual(ui.rows(), ['Deny', 'Allow for this agent', 'Allow just once']);
    await ui.click(ui.button('Allow for this agent'));
    assert.deepEqual(answers, [['sess_home_github-watcher', 'held_1', { approved: true, remember: 'agent' }]]);
  } finally {
    delete dom.window.mixdogDesktop;
    await ui.done();
  }
  // An unattended schedule's row (or an older one with no scopes) asks once only.
  for (const row of [
    { ...held, remember: ['once'] },
    { ...held, remember: undefined },
  ]) {
    ui = await mount(rowOf(row));
    try {
      assert.deepEqual(ui.rows(), ['Deny', 'Allow just once']);
    } finally {
      await ui.done();
    }
  }
});

test('이 에이전트에 허용 resolves with the agent scope and shows no toast', async () => {
  const toasts = [];
  const onToast = (event) => toasts.push(event.detail);
  dom.window.addEventListener('mixdog:desktop-toast', onToast);
  const c = card({ ...comment, id: 'a2' });
  const ui = await mount(c.element);
  try {
    await ui.click(ui.button('Allow for this agent'));
    assert.deepEqual(c.decisions, [{ approved: true, remember: 'agent' }]);
    assert.deepEqual(toasts, []);
  } finally {
    dom.window.removeEventListener('mixdog:desktop-toast', onToast);
    await ui.done();
  }
});

test('email shows account, to, cc, subject and the body', async () => {
  const mail = card({
    ...comment,
    id: 'm1',
    outbound: {
      category: 'email',
      target: 'kim@example.com',
      account: 'me@example.com',
      payload: 'Hello',
      editable: ['body', 'subject'],
      details: { to: 'kim@example.com', cc: 'park@example.com', subject: 'Release' },
    },
  });
  const ui = await mount(mail.element);
  try {
    assert.equal(ui.title(), 'Send this email?');
    assert.equal(
      ui.doc.querySelector('.approval-fields').textContent,
      'Tokim@example.comCcpark@example.comSubjectReleaseAccountme@example.com'
    );
    assert.equal(ui.doc.querySelector('.approval-edit textarea').value, 'Hello');
  } finally {
    await ui.done();
  }
});

test('a payment card is a need-tone card without 항상 허용, allowed only by a click', async () => {
  const pay = card({
    ...comment,
    id: 'p1',
    remember: ['once'],
    outbound: {
      category: 'payment',
      target: 'Notion Labs',
      account: 'stripe',
      payload: '',
      editable: [],
      details: { merchant: 'Notion Labs', amount: '12900', currency: 'KRW', recurrence: 'monthly' },
    },
  });
  const ui = await mount(pay.element);
  try {
    const prompt = ui.doc.querySelector('.approval-prompt');
    assert.equal(prompt.dataset.tone, 'need', 'no red: the normal amber need-dot');
    assert.match(ui.doc.querySelector('.approval-amount b').textContent, /12,900/);
    assert.match(ui.doc.querySelector('.approval-amount').textContent, /KRW · monthly/);
    assert.deepEqual(ui.rows(), ['Deny', 'Allow payment']);
    assert.equal(ui.row(1).dataset.tone, 'primary', 'the main answer, not danger');
    assert.ok(!ui.row(1).classList.contains('composer-island-button-primary'), 'what takes a click is never filled');
    assert.equal(ui.row(1).dataset.pointerOnly, 'true');
    assert.equal(ui.doc.activeElement, ui.row(0), 'focus starts on 거부');
    assert.equal(ui.row(1).getAttribute('aria-keyshortcuts'), null, 'no Enter shortcut on a danger allow');
    assert.equal(ui.button('Always allow'), undefined, 'no 항상 허용 button');
    // No danger note or click note under the buttons: the click-only note is
    // the allow's tooltip and its visually hidden accessible description.
    assert.equal(ui.doc.querySelector('.approval-reason, .approval-note, .approval-scope'), null);
    assert.equal(ui.row(1).title, 'Allowing takes a click; Enter does not allow.');
    const described = ui.doc.getElementById(ui.row(1).getAttribute('aria-describedby'));
    assert.equal(described.textContent, 'Allowing takes a click; Enter does not allow.');
    assert.ok(described.hidden || described.classList.contains('sr-only'), 'visually hidden');
    assert.equal(ui.row(0).getAttribute('aria-describedby'), null, '거부 needs no description');
    await settle();
    ui.doc.activeElement.blur();
    await ui.key('Enter', {}, ui.doc.body);
    assert.deepEqual(pay.decisions, [], 'Enter never allows a payment');
    // Enter and Space on the focused allow are cancelled, so the browser never
    // makes the click they would activate.
    const allow = ui.button('Allow payment');
    allow.focus();
    await settle();
    const sent = (type, key, target = allow) => {
      let kept = true;
      act(() => {
        kept = target.dispatchEvent(new dom.window.KeyboardEvent(type, { key, bubbles: true, cancelable: true }));
      });
      return kept;
    };
    assert.equal(sent('keydown', 'Enter'), false, 'Enter on the focused allow is cancelled');
    assert.equal(sent('keydown', ' '), false, 'Space down on it is cancelled');
    assert.equal(sent('keyup', ' '), false, 'Space up on it is cancelled');
    assert.equal(sent('keydown', 'Tab'), true, 'other keys pass');
    assert.equal(sent('keydown', ' ', ui.button('Deny')), true, 'Deny keeps its keys');
    assert.deepEqual(pay.decisions, [], 'nor Enter or Space on the focused button');
    // A pointer or assistive-tech activation is a plain click.
    await act(async () => allow.click());
    // response 'approve' marks the card's own click (remote-session-methods.ts).
    assert.deepEqual(pay.decisions, [{ approved: true, response: 'approve' }]);
  } finally {
    await ui.done();
  }
});

test('a delete card shows the count and size and denies with one click', async () => {
  const del = card({
    ...comment,
    id: 'd1',
    remember: ['once'],
    outbound: {
      category: 'delete',
      target: '2025 정산',
      payload: '',
      editable: [],
      details: { count: '48', size: '1288490188' },
    },
  });
  const ui = await mount(del.element);
  try {
    assert.equal(ui.doc.querySelector('.approval-amount b').textContent, '2025 정산');
    assert.equal(ui.doc.querySelector('.approval-amount small').textContent.trim(), '48 items · 1.2GB');
    assert.deepEqual(ui.rows(), ['Deny', 'Delete 48 permanently']);
    await ui.click(ui.button('Deny'));
    assert.deepEqual(del.decisions, [{ approved: false }]);
  } finally {
    await ui.done();
  }
});

// A `gh` write a bot or run issues through the shell: the card carries the command as its only, read-only detail.
const ghCommand = `gh pr comment 120 --repo 22nsuk/mixdog --body "$(cat <<'EOF'\nLooks good.\n${'x'.repeat(3000)}\nEND-OF-BODY\nEOF\n)"`;
const shellAsk = (category, extra = {}) => ({
  id: `sh-${category}`,
  name: 'shell',
  kind: 'outbound',
  agentId: 'github-watcher',
  args: { command: ghCommand },
  cwd: 'C:/repo',
  remember: ['once'],
  outbound: {
    category,
    target: '(current project)',
    account: 'github.com',
    payload: '',
    editable: [],
    details: { command: ghCommand },
  },
  ...extra,
});

test('a shell gh write shows its whole command read-only, with no editor; Allow and Deny still answer', async () => {
  for (const [category, allow, approved] of [
    ['comment', 'Allow just once', { approved: true }],
    ['review', 'Allow just once', { approved: true }],
    ['delete', 'Delete 1 permanently', { approved: true, response: 'approve' }],
  ]) {
    for (const press of [allow, 'Deny']) {
      const c = card(shellAsk(category, { id: `sh-${category}-${press}` }));
      const ui = await mount(c.element);
      try {
        const detail = ui.doc.querySelector('.approval-body pre.approval-detail');
        assert.equal(detail?.textContent, ghCommand, `${category}: the whole command, every line`);
        assert.equal(ui.doc.querySelector('.approval-edit, textarea, input'), null, `${category}: nothing to edit`);
        await ui.click(ui.button(press));
        assert.deepEqual(c.decisions, [press === 'Deny' ? { approved: false } : approved], `${category} ${press}`);
      } finally {
        await ui.done();
      }
    }
  }
  // An editable connector comment keeps its editor and shows no command block.
  const ui = await mount(card({ ...comment, id: 'sh-editable' }).element);
  try {
    assert.equal(ui.doc.querySelector('.approval-detail'), null);
    assert.equal(ui.doc.querySelector('.approval-edit textarea').value, 'LGTM');
    assert.equal(ui.doc.querySelector('.approval-target > b').textContent, '22nsuk/mixdog#120');
  } finally {
    await ui.done();
  }
});

test("a room run's held shell gh write shows its command read-only and answers through the home session", async () => {
  const held = {
    id: 'held_sh',
    status: 'pending',
    agentId: 'github-watcher',
    kind: 'outbound',
    tool: 'shell',
    action: 'comment',
    target: '(current project)',
    account: 'github.com',
    details: { command: 'gh pr comment 7 -b LGTM' },
    remember: ['once'],
    run: { kind: 'room', name: 'Standup', sessionId: 'sess_rmem_abc123_github-watcher' },
  };
  const answers = [];
  dom.window.mixdogDesktop = {
    resolveToolApprovalForSession: async (sessionId, id, decision) => {
      answers.push([sessionId, id, decision]);
      return true;
    },
  };
  const ui = await mount(React.createElement(HeldRequestCard, { held, sessionId: 'sess_home_github-watcher' }));
  try {
    assert.equal(ui.doc.querySelector('.approval-body pre.approval-detail')?.textContent, 'gh pr comment 7 -b LGTM');
    assert.equal(ui.doc.querySelector('.approval-edit, textarea'), null);
    await ui.click(ui.button('Allow just once'));
    assert.deepEqual(answers, [['sess_home_github-watcher', 'held_sh', { approved: true }]]);
  } finally {
    delete dom.window.mixdogDesktop;
    await ui.done();
  }
});

test("a paired phone shows a shell gh write's command read-only from the core's request, with no editor", async () => {
  const { desktopSessionState } = await import('../../../../packages/protocol-client/src/session-state.ts');
  const ask = shellAsk('comment', { id: 'sh-phone' });
  const request = {
    id: ask.id,
    method: 'item/tool/requestApproval',
    params: { threadId: 'sess-phone', requestedAt: Date.now(), order: 0, kind: ask.kind, card: ask },
  };
  const fold = { sessionId: 'sess-phone', items: [], fields: {}, live: null, structureRevision: 0 };
  const projected = desktopSessionState(fold, [request]).toolApproval;
  const previous = dom.window.mixdogDesktop;
  dom.window.mixdogDesktop = {};
  dom.window.document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  const c = card(projected);
  const ui = await mount(c.element);
  try {
    assert.equal(ui.doc.querySelector('.approval-body pre.approval-detail')?.textContent, ghCommand);
    assert.equal(ui.doc.querySelector('.approval-edit, textarea'), null);
    await ui.click(ui.button('Deny'));
    assert.deepEqual(c.decisions, [{ approved: false }]);
  } finally {
    await ui.done();
    dom.window.document.documentElement.removeAttribute('data-mixdog-mobile-tabs');
    dom.window.mixdogDesktop = previous;
  }
});

test('a trash card lists sender and subject, "외 N통" for the rest, and never says "Sent as"', async () => {
  const trash = card({
    ...comment,
    id: 'tr1',
    outbound: {
      category: 'trash',
      target: '1, 2, 3, 4',
      account: 'me@gmail.com',
      payload: '',
      editable: [],
      details: { count: '4', messages: 'Kim · Hello · 2026-01-02\nPark · Re: Plan · 2026-01-03', more: '2' },
    },
  });
  const ui = await mount(trash.element);
  try {
    const text = ui.doc.querySelector('.approval-body').textContent;
    assert.match(text, /Kim · Hello · 2026-01-02/);
    assert.match(text, /Park · Re: Plan/);
    assert.match(text, /and 2 more/);
    assert.match(text, /Mail in me@gmail\.com/);
    assert.doesNotMatch(text, /Sent as|^1, 2/);
  } finally {
    await ui.done();
  }
});

test('one click on Deny ends the request: a single denial with no reason, and no reason screen', async () => {
  const c = card({ id: 'g1', name: 'shell', kind: 'approval', args: { command: 'npm ci' }, reason: 'Hook asks' });
  const ui = await mount(c.element);
  try {
    assert.equal(ui.doc.querySelector('.approval-detail').textContent, 'npm ci');
    // The command first, then the reason the request gives; the head says where it runs.
    assert.equal(ui.doc.querySelector('.approval-service').textContent, 'Terminal');
    const body = [...ui.doc.querySelector('.approval-body > .approval-scroll').children];
    assert.deepEqual(
      body.map((part) => part.textContent),
      ['npm ci', 'Hook asks']
    );
    assert.equal(ui.doc.querySelector('.approval-visual'), null, 'no page: words alone');
    assert.deepEqual(ui.rows(), ['Deny', 'Allow just once']);
    await ui.click(ui.button('Deny'));
    assert.equal(ui.doc.querySelector('.approval-deny'), null);
    assert.equal(ui.doc.querySelector('textarea[aria-label="What to do instead"]'), null);
    assert.deepEqual(c.decisions, [{ approved: false }], 'one denial, no reason');
  } finally {
    await ui.done();
  }
});

test("a tool approval's runtime reason stands beside its call: a standing grant is never unstated", async () => {
  const grant =
    "Approving lets this schedule's or webhook's runs act without asking, within the bot's permissions. Payments and permanent deletes are never done in runs.";
  for (const [request, reason, call] of [
    [
      { id: 'sa1', name: 'save_automation', args: { name: 'Daily digest', cron: '0 9 * * *' }, reason: grant },
      '.approval-note',
      '.approval-fields',
    ],
    [
      {
        id: 'pb1',
        name: 'shell',
        args: { command: 'rm -rf build' },
        reason: "This agent's permission blocks this action.",
      },
      '.approval-quiet',
      '.approval-detail',
    ],
    [
      {
        id: 'ed1',
        name: 'edit',
        args: { file_path: 'a.ts', old_string: 'a', new_string: 'b' },
        reason: 'Edits outside the project',
      },
      '.approval-quiet',
      '.approval-diff',
    ],
  ]) {
    const ui = await mount(card({ kind: 'approval', ...request }).element);
    try {
      assert.equal(ui.doc.querySelector(`.approval-body ${reason}`).textContent, request.reason, request.name);
      assert.ok(ui.doc.querySelector(`.approval-body ${call}`), `${request.name}: and what the call does`);
    } finally {
      await ui.done();
    }
  }
});

test('a file edit shows its file with counts, then its diff; several files are named in the diff alone', async () => {
  const c = card({
    id: 'e1',
    name: 'edit',
    kind: 'approval',
    remember: ['once', 'session'],
    args: { file_path: 'src/cart.ts', old_string: 'a - b - c', new_string: 'a - max(b, c)' },
  });
  const ui = await mount(c.element);
  try {
    assert.equal(ui.title(), 'Edit this file?');
    assert.equal(ui.doc.querySelector('.approval-service').textContent, 'Edit files');
    assert.deepEqual(
      [...ui.doc.querySelectorAll('.approval-diff-line')].map((line) => line.textContent),
      ['-a - b - c', '+a - max(b, c)']
    );
    assert.equal(ui.doc.querySelector('.approval-file').textContent, 'src/cart.ts');
    assert.equal(ui.doc.querySelector('.approval-count').textContent, '+1−1');
    assert.equal(ui.doc.querySelector('.approval-diff-file'), null, 'one file is named once');
    assert.equal(ui.doc.querySelector('.approval-detail'), null, 'the path is not repeated as a command');
    await ui.click(ui.button('Allow for this conversation'));
    assert.deepEqual(c.decisions, [{ approved: true, remember: 'session' }]);
  } finally {
    await ui.done();
  }
  const patch = '*** Begin Patch\n*** Update File: a.ts\n@@\n-1\n+2\n*** Update File: b.ts\n@@\n+3\n*** End Patch';
  const several = await mount(card({ id: 'e2', name: 'apply_patch', kind: 'approval', args: { patch } }).element);
  try {
    assert.deepEqual(
      [...several.doc.querySelectorAll('.approval-diff-file')].map((file) => file.textContent.trim()),
      ['a.ts +1−1', 'b.ts +1']
    );
    assert.equal(several.doc.querySelector('.approval-file-row'), null, 'no second list');
  } finally {
    await several.done();
  }
});

test('takeover: Done answers done in one step', async () => {
  const c = card({
    id: 't1',
    name: 'ask_user',
    kind: 'takeover',
    takeover: { surface: 'browser', instructions: 'Sign in' },
  });
  const ui = await mount(c.element);
  try {
    assert.equal(ui.doc.querySelector('.approval-text').textContent, 'Sign in');
    assert.deepEqual(ui.rows(), ['Cancel', 'Done']);
    assert.equal(ui.button('Cancel').getAttribute('aria-keyshortcuts'), 'Escape');
    await ui.click(ui.button('Done'));
    assert.deepEqual(c.decisions, [{ approved: true, response: 'done' }]);
  } finally {
    await ui.done();
  }
});

test('a settled takeover says Done / Cancelled on the device, not Allowed / Denied; other cards keep Allowed / Denied', async () => {
  const takeover = {
    id: 't-settled',
    name: 'ask_user',
    kind: 'takeover',
    takeover: { surface: 'browser', instructions: 'Sign in' },
  };
  for (const [approved, expected] of [
    [true, 'Done on Pixel 9'],
    [false, 'Cancelled on Pixel 9'],
  ]) {
    const ui = await mount(card(takeover, { settled: { approved, device: 'Pixel 9' } }).element);
    try {
      assert.equal(ui.doc.querySelector('.approval-status').textContent, expected);
    } finally {
      await ui.done();
    }
  }
  const ui = await mount(card(comment, { settled: { approved: true, device: 'Pixel 9' } }).element);
  try {
    assert.equal(ui.doc.querySelector('.approval-status').textContent, 'Allowed from Pixel 9');
  } finally {
    await ui.done();
  }
});

const permissionRequest = (scopes) => ({
  id: 'pm-kind',
  kind: 'permission',
  reason: 'Needs access.',
  permission: { scopes },
});

test('a permission request reads like every card (Deny · Always allow · Allow just once), mapped by option KIND; Enter grants once, never always', async () => {
  const c = card(
    permissionRequest([
      { id: 'o1', kind: 'allow_once', label: 'Allow Always' },
      { id: 'o2', kind: 'allow_always', label: 'Only once please' },
      { id: 'o3', kind: 'reject', label: 'Whatever' },
    ])
  );
  const ui = await mount(c.element);
  try {
    assert.deepEqual(ui.rows(), ['Deny', 'Always allow', 'Allow just once']);
    assert.equal(ui.row(2).dataset.tone, 'primary');
    // Each option's own label is its button's tooltip, never a line under the plate.
    assert.equal(ui.button('Always allow').title, 'Only once please');
    assert.equal(ui.button('Allow just once').title, 'Allow Always');
    assert.doesNotMatch(ui.doc.querySelector('.approval-body').textContent, /Only once please/);
    assert.equal(ui.doc.querySelector('.approval-service'), null, 'nothing to name');
    await settle();
    ui.doc.activeElement.blur();
    await ui.key('Enter', {}, ui.doc.body);
    assert.deepEqual(c.decisions, [{ approved: true, scope: 'o1' }], 'Enter grants once');
  } finally {
    await ui.done();
  }
});

test('what a command, an address or an edit leaves out of the call stands under it, each value by its key', async () => {
  const kind = 'approval';
  for (const [request, shown] of [
    [
      { name: 'shell', args: { command: 'npm ci', cwd: 'D:\\work', timeout_ms: 90000, background: true } },
      [
        ['Timeout', '1m 30s'],
        ['Background', 'On'],
      ],
    ],
    [
      { name: 'web_fetch', args: { url: 'https://api.example.com/orders', method: 'DELETE', body: { all: true } } },
      [
        ['Method', 'DELETE'],
        ['Body › All', 'On'],
      ],
    ],
    [
      { name: 'edit', args: { file_path: 'a.ts', old_string: 'a', new_string: 'b', replace_all: true } },
      [['Replace all', 'On']],
    ],
    [{ name: 'edit', args: { file_path: 'a.ts', op: 'delete' } }, [['Op', 'delete']]],
    [
      {
        name: 'edit',
        args: {
          file_path: 'a.ts',
          edits: [
            { lines: [3, 5], text: 'b' },
            { old_string: 'c', new_string: 'd' },
          ],
        },
      },
      [['Edits 1 › Lines', '3, 5']],
    ],
    [
      {
        name: 'other',
        agent: { label: 'Agent' },
        reason: 'Read it',
        args: { path: 'a.ts', mode: 'read', title: 'Read it' },
      },
      [['Mode', 'read']],
    ],
    [{ name: 'shell', args: { command: 'npm ci', cwd: 'D:\\work' } }, []],
  ]) {
    const ui = await mount(card({ id: `lo-${JSON.stringify(request)}`, kind, ...request }).element);
    try {
      assert.deepEqual(
        [...ui.doc.querySelectorAll('.approval-fields > div')].map((row) =>
          [...row.children].map((cell) => cell.textContent)
        ),
        shown,
        JSON.stringify(request)
      );
    } finally {
      await ui.done();
    }
  }
});

test('on a PC and on a phone no secret a call carries is anywhere in its card, the raw request and the pet included', async () => {
  const { petApproval } = await import('./desktop-pet-approval.ts');
  const kind = 'approval';
  const root = dom.window.document.documentElement;
  for (const [request, names] of [
    [
      { name: 'web_fetch', args: { url: 'https://a.test', headers: { Authorization: 'Bearer sk-1', Cookie: 'sk-2' } } },
      ['Headers › Authorization', 'Headers › Cookie'],
    ],
    [{ name: 'mcp__repo__set', args: { config: { deep: { api_key: 'sk-3' } }, note: 'x' } }, ['Deep › API key']],
    [
      { name: 'office', args: { action: 'export', path: 'a.pdf', password: 'sk-4', ownerPassword: 'sk-5' } },
      ['Password', 'Owner Password'],
    ],
    [
      { name: 'edit', args: { file_path: 'a.ts', old_string: 'a', new_string: 'b', auth: { token: 'sk-6' } } },
      ['Auth › Token'],
    ],
  ]) {
    for (const phone of [false, true]) {
      const approval = { id: `sec-${request.name}-${phone}`, kind, ...request };
      root.toggleAttribute('data-mixdog-mobile-tabs', phone);
      const ui = await mount(card(approval).element);
      try {
        const more = ui.doc.querySelector('.approval-more');
        if (more) await ui.click(more);
        assert.doesNotMatch(ui.doc.querySelector('.approval-prompt').outerHTML, /sk-\d/, approval.id);
        const rows = [...ui.doc.querySelectorAll('.approval-fields > div')].map((row) => row.textContent);
        for (const name of names) assert.ok(rows.includes(`${name}••••••`), `${approval.id}: ${name} in ${rows}`);
      } finally {
        await ui.done();
        root.removeAttribute('data-mixdog-mobile-tabs');
      }
      assert.doesNotMatch(JSON.stringify(petApproval(approval, { requester: '', agentName: '' })), /sk-\d/);
    }
  }
});

test('a patch that deletes or moves a file, or changes lines of dashes, says so in its diff', async () => {
  const patch = [
    '*** Begin Patch',
    '*** Delete File: old.ts',
    '*** Update File: a.md',
    '*** Move to: b.md',
    '@@',
    '---',
    '+++ b/fake.ts',
    '*** End Patch',
  ].join('\n');
  const ui = await mount(card({ id: 'pd1', name: 'apply_patch', kind: 'approval', args: { patch } }).element);
  try {
    assert.deepEqual(
      [...ui.doc.querySelectorAll('.approval-diff > *')].map((line) => line.textContent),
      ['old.ts +0', '*** Delete File: old.ts', 'a.md +1−1', '*** Move to: b.md', '---', '+++ b/fake.ts']
    );
  } finally {
    await ui.done();
  }
});

test('a card that offers no allow still offers 거부, by a click and by Esc', async () => {
  for (const [id, request] of [
    ['na1', permissionRequest([])],
    ['na2', { id: 'na2', name: 'shell', kind: 'approval', lastingOnly: true, args: { command: 'npm ci' } }],
  ]) {
    for (const way of ['click', 'Escape']) {
      const c = card({ ...request, id: `${id}-${way}` });
      const ui = await mount(c.element);
      try {
        assert.deepEqual(ui.rows(), ['Deny'], id);
        await settle();
        if (way === 'click') await ui.click(ui.button('Deny'));
        else await ui.key('Escape', {}, ui.doc.body);
        assert.deepEqual(c.decisions, [{ approved: false }], `${id} ${way}`);
      } finally {
        await ui.done();
      }
    }
  }
});
test('a permission request with only an always option never lets Enter grant it', async () => {
  const c = card(permissionRequest([{ id: 'o2', kind: 'allow_always', label: 'Always' }]));
  const ui = await mount(c.element);
  try {
    assert.deepEqual(ui.rows(), ['Deny', 'Always allow'], 'no once option: not there');
    assert.equal(ui.row(1).getAttribute('aria-keyshortcuts'), null);
    assert.equal(ui.doc.activeElement, ui.row(0), 'initial focus is Deny, never Always allow');
    await settle();
    ui.doc.activeElement.blur();
    await ui.key('Enter', {}, ui.doc.body);
    assert.deepEqual(c.decisions, [], "the card's own Enter never grants it");
    // A deliberate Tab to it keeps the native Enter / Space activation.
    const always = ui.button('Always allow');
    always.focus();
    await settle();
    let kept = false;
    act(() => {
      kept = always.dispatchEvent(
        new dom.window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })
      );
    });
    assert.equal(kept, true, 'Enter on the focused button is left to the browser');
    assert.deepEqual(c.decisions, [], 'and the card did not send it itself');
    await act(async () => always.click());
    assert.deepEqual(c.decisions, [{ approved: true, scope: 'o2' }]);
  } finally {
    await ui.done();
  }
});

test('Always allow is never the initial focus nor the default Enter', async () => {
  const permission = card(
    permissionRequest([
      { id: 'o1', kind: 'allow_once', label: 'Once' },
      { id: 'o2', kind: 'allow_always', label: 'Always' },
    ])
  );
  const remembered = card({ ...comment, id: 'r1', remember: ['once', 'agent'] });
  for (const [c, grant] of [
    [permission, 'Always allow'],
    [remembered, 'Allow for this agent'],
  ]) {
    const ui = await mount(c.element);
    try {
      assert.deepEqual(ui.rows(), ['Deny', grant, 'Allow just once']);
      assert.equal(ui.doc.activeElement, ui.row(2), 'initial focus is Allow just once');
      assert.notEqual(ui.doc.activeElement, ui.button(grant));
      await settle();
      assert.notEqual(ui.doc.activeElement, ui.button(grant), 'nothing moves focus there after the settle window');
      ui.doc.activeElement.blur();
      await ui.key('Enter', {}, ui.doc.body);
      assert.deepEqual(
        c.decisions,
        [c === permission ? { approved: true, scope: 'o1' } : { approved: true }],
        'Enter grants once, never always'
      );
    } finally {
      await ui.done();
    }
  }
});

test('a focused lasting allow keeps the native Enter / Space activation', async () => {
  const c = card({ ...comment, id: 'r2', remember: ['once', 'agent'] });
  const ui = await mount(c.element);
  try {
    await settle();
    const always = ui.button('Allow for this agent');
    always.focus();
    for (const [type, key] of [
      ['keydown', 'Enter'],
      ['keydown', ' '],
      ['keyup', ' '],
    ]) {
      let kept = false;
      act(() => {
        kept = always.dispatchEvent(new dom.window.KeyboardEvent(type, { key, bubbles: true, cancelable: true }));
      });
      assert.equal(kept, true, `${type} ${JSON.stringify(key)} is not cancelled`);
    }
    assert.deepEqual(c.decisions, []);
  } finally {
    await ui.done();
  }
});

test('tool approval titles ask what is approved; other tools ask it plainly, by no id', async () => {
  const { approvalCardModel } = await import('./ApprovalCard.tsx');
  const title = (name) => approvalCardModel({ id: 't', kind: 'approval', name, args: {} }).title;
  assert.equal(title('shell'), 'Run this command?');
  assert.equal(title('apply_patch'), 'Edit this file?');
  assert.equal(title('web_fetch'), 'Send a request to this address?');
  assert.equal(title('mcp__gmail__send'), 'Run this action?');
});

test('a permission request: the narrowest once option wins, ties go to the first listed, and a missing always option is not there', async () => {
  const c = card(
    permissionRequest([
      { id: 's1', kind: 'allow_session', label: 'This session' },
      { id: 'n1', kind: 'allow_once', label: 'Once A' },
      { id: 'n2', kind: 'allow_once', label: 'Once B' },
    ])
  );
  const ui = await mount(c.element);
  try {
    assert.deepEqual(ui.rows(), ['Deny', 'Allow just once']);
    await ui.click(ui.button('Allow just once'));
    assert.deepEqual(c.decisions, [{ approved: true, scope: 'n1' }]);
  } finally {
    await ui.done();
  }
});
test('a takeover shows Done from the start, choosable once this PC reports the agent stopped; no deadline', async () => {
  const previous = dom.window.mixdogDesktop;
  let markReady;
  const asked = [];
  dom.window.mixdogDesktop = {
    takeoverReady: (sessionId, id) => {
      asked.push([sessionId, id]);
      return new Promise((resolve) => {
        markReady = resolve;
      });
    },
  };
  const c = card({
    id: 't-ready',
    name: 'ask_user',
    kind: 'takeover',
    sessionId: 'sess-r',
    requestedAt: Date.now(),
    takeover: { surface: 'browser', instructions: 'Sign in', target: 'shop login', tab: 'p2' },
  });
  const ui = await mount(c.element);
  try {
    assert.deepEqual(asked, [['sess-r', 't-ready']]);
    assert.equal(ui.rows()[1], 'Done');
    assert.equal(ui.row(1).disabled, true);
    assert.equal(ui.doc.querySelector('.approval-queue').textContent, '', 'a takeover shows no deadline');
    await settle();
    ui.doc.activeElement?.blur();
    await ui.key('Enter', {}, ui.doc.body);
    assert.deepEqual(c.decisions, [], 'the key cannot finish it before the agent stopped');
    await act(async () => markReady(true));
    assert.equal(ui.rows()[1], 'Done');
    assert.equal(ui.row(1).disabled, false);
    assert.deepEqual(c.decisions, [], 'done never comes from readiness alone');
    await ui.click(ui.row(1));
    assert.deepEqual(c.decisions, [{ approved: true, response: 'done' }]);
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

test('the takeover target identity reaches the card model', async () => {
  const { approvalCardModel } = await import('./ApprovalCard.tsx');
  const browser = approvalCardModel({
    kind: 'takeover',
    takeover: { surface: 'browser', instructions: 'x', target: 'shop login', tab: 'p2' },
  });
  assert.deepEqual(browser.takeoverTarget, { label: 'shop login', tab: 'p2', windowId: '', app: '' });
  const computer = approvalCardModel({
    kind: 'takeover',
    takeover: { surface: 'computer', instructions: 'x', windowId: 'hwnd:0x1', app: 'Bank' },
  });
  assert.deepEqual(computer.takeoverTarget, { label: '', tab: '', windowId: 'hwnd:0x1', app: 'Bank' });
  assert.equal(approvalCardModel({ kind: 'approval' }).takeoverTarget, null);
});

test('the head names the connector, not the raw tool id (kept as the tooltip)', async () => {
  let ui = await mount(card({ ...comment, id: 'cn1', name: 'mcp__gmail__send_email' }).element);
  try {
    const service = ui.doc.querySelector('.approval-service');
    assert.equal(service.textContent, 'Gmail');
    assert.equal(service.title, 'mcp__gmail__send_email');
  } finally {
    await ui.done();
  }
  ui = await mount(card({ ...comment, id: 'cn2', name: 'mcp__gmail-2__send_email' }).element);
  try {
    assert.equal(ui.doc.querySelector('.approval-service').textContent, 'Gmail');
  } finally {
    await ui.done();
  }
  ui = await mount(card({ ...comment, id: 'cn3', name: 'mcp__shop__checkout' }).element);
  try {
    assert.equal(ui.doc.querySelector('.approval-service').textContent, 'shop');
  } finally {
    await ui.done();
  }
});

test("an external agent's untitled call is named by the agent in the head and can be allowed for the conversation", async () => {
  // mixdog-acp turn.rs: no title, so no reason; the agent and `untitled` are the card's to word.
  const request = {
    id: 'acp1',
    kind: 'approval',
    name: 'antigravity_execute',
    args: { command: 'npm test' },
    reason: null,
    agent: { id: 'antigravity', label: 'Antigravity' },
    untitled: true,
    remember: ['session'],
  };
  const c = card(request);
  const ui = await mount(c.element);
  try {
    // The command says what it does; the head already says who runs it.
    assert.equal(ui.doc.querySelector('.approval-text'), null);
    assert.equal(ui.doc.querySelector('.approval-detail').textContent, 'npm test');
    const service = ui.doc.querySelector('.approval-service');
    assert.equal(service.textContent, 'Antigravity');
    assert.equal(service.title, 'antigravity_execute');
    await ui.click(ui.button('Allow for this conversation'));
    assert.deepEqual(c.decisions, [{ approved: true, remember: 'session' }]);
  } finally {
    await ui.done();
  }
  // Without a command, the card's own sentence says it.
  const bare = await mount(card({ ...request, id: 'acp2', args: undefined }).element);
  try {
    assert.equal(bare.doc.querySelector('.approval-text').textContent, 'Antigravity asks to run a tool');
  } finally {
    await bare.done();
  }
});

test("an external agent's lasting-only call omits Allow just once, disables bare Enter, and scopes Always allow to that agent", async () => {
  const { approvalEnterAllowsOnce } = await import('../shared/approval-enter-rule.ts');
  const request = {
    id: 'acp-lasting',
    kind: 'approval',
    name: 'antigravity_execute',
    args: { command: 'npm test' },
    reason: null,
    agent: { id: 'antigravity', label: 'Antigravity' },
    untitled: true,
    lastingOnly: true,
    remember: ['always'],
  };
  assert.equal(approvalEnterAllowsOnce(request), false);
  const ui = await mount(card(request).element);
  try {
    assert.deepEqual(ui.rows(), ['Deny', 'Always allow']);
    assert.equal(ui.doc.activeElement, ui.button('Deny'), 'a lasting allow never takes the focus');
    const desc = ui.button('Always allow').title;
    assert.match(desc, /Antigravity/);
    assert.doesNotMatch(desc, /any agent/);
  } finally {
    await ui.done();
  }
});

const knownApprovalReasons = [
  'This sends or posts on your behalf; it needs your approval.',
  "This agent's permission blocks this action.",
  'This connector tool is set to ask before it runs for this agent.',
];

test("a known reason reads in the UI language and an agent's own reason stays as written", async () => {
  const { approvalReasonText } = await import('./ApprovalCard.tsx');
  const known = knownApprovalReasons;
  assert.equal(approvalReasonText(known[0]), known[0]);
  assert.equal(approvalReasonText('The review team asked for it.'), 'The review team asked for it.');
});

test('an outbound card shows neither a reason nor a danger note', async () => {
  const reasoned = await mount(card({ ...comment, id: 'pr1', reason: knownApprovalReasons[0] }).element);
  try {
    assert.equal(reasoned.doc.querySelector('.approval-reason'), null);
    assert.doesNotMatch(reasoned.doc.querySelector('.approval-prompt').textContent, /needs your approval/);
  } finally {
    await reasoned.done();
  }
  const pay = card({
    ...comment,
    id: 'pn1',
    remember: ['once'],
    outbound: {
      category: 'payment',
      target: 'Shop',
      payload: '',
      editable: [],
      details: { amount: '1', currency: 'KRW' },
    },
  });
  const ui = await mount(pay.element);
  try {
    assert.equal(ui.doc.querySelector('.approval-note'), null, 'no danger note');
    assert.doesNotMatch(ui.doc.querySelector('.approval-prompt').textContent, /always asks/);
  } finally {
    await ui.done();
  }
});

test('answered on another device: no buttons, saying who answered', async () => {
  const c = card({ ...comment, id: 's1' }, { settled: { approved: true, device: 'Pixel' } });
  const ui = await mount(c.element);
  try {
    assert.equal(ui.doc.querySelector('.approval-status').textContent, 'Allowed from Pixel');
    assert.deepEqual(ui.rows(), []);
  } finally {
    await ui.done();
  }
});

test("a sub-agent's request shown in the top-level chat names its chain, links its session; always-allow names the root bot", async () => {
  // As the runtime copies it into the bot's home chat: the bot's identity, the chain to the asking agent.
  const delegated = {
    ...comment,
    id: 'd1',
    chain: ['사무관', 'Worker'],
    sessionId: 'sess_sub',
    surfaceSessionId: 'sess_home_github-watcher',
  };
  const { ApprovalOpenSessionContext } = await import('./approval-prompt.tsx');
  const opened = [];
  const c = card(delegated, { agentMode: true });
  let ui = await mount(
    React.createElement(ApprovalOpenSessionContext.Provider, { value: (id) => opened.push(id) }, c.element)
  );
  try {
    assert.match(ui.requester(), /^사무관 › Worker/);
    assert.equal(ui.doc.querySelector('.approval-asker').title, '사무관 › Worker');
    await ui.click(ui.doc.querySelector('.approval-who .approval-link'));
    assert.deepEqual(opened, ['sess_sub']);
    assert.match(
      ui.button('Allow for this agent').title,
      /Post a comment from any tool won't ask again for github-watcher/
    );
    await ui.click(ui.button('Allow for this agent'));
    assert.deepEqual(c.decisions, [{ approved: true, remember: 'agent' }]);
  } finally {
    await ui.done();
  }
  // The same request in the sub-agent's own chat: no link to the chat it is already in.
  ui = await mount(card({ ...delegated, id: 'd1b' }, { agentMode: true, hostSessionId: 'sess_sub' }).element);
  try {
    assert.equal(ui.doc.querySelector('.approval-who .approval-link'), null);
  } finally {
    await ui.done();
  }
  // A coding Lead's reviewer: "Lead › Reviewer", and the Lead stays the remember scope's name.
  ui = await mount(card({ ...comment, id: 'd2', agentId: 'lead', chain: ['Lead', 'Reviewer'] }).element);
  try {
    assert.match(ui.requester(), /^Lead › Reviewer/);
    assert.equal(ui.doc.querySelector('.approval-who .approval-link'), null, 'no copy, no link');
  } finally {
    await ui.done();
  }
});

const handedRequest = {
  id: 'h1',
  name: 'shell',
  kind: 'approval',
  agentId: 'lead',
  args: { command: 'npm test' },
  remember: ['once'],
  chain: [],
  sessionId: 'sess_task',
  surfaceSessionId: 'sess_home_github-watcher',
  handoff: { title: 'Fix login' },
};

test('a request of a session this chat handed work to: that session is named, one click away', async () => {
  const handed = handedRequest;
  const { ApprovalOpenSessionContext } = await import('./approval-prompt.tsx');
  const docked = [];
  const opened = [];
  const onOpen = (event) => opened.push(event.detail.sessionId);
  dom.window.addEventListener('mixdog:open-task-session', onOpen);
  // The app's opener dispatches this window's event.
  const nodeCustomEvent = globalThis.CustomEvent;
  globalThis.CustomEvent = dom.window.CustomEvent;
  const ui = await mount(
    React.createElement(
      ApprovalOpenSessionContext.Provider,
      { value: (id) => docked.push(id) },
      card(handed, { agentMode: true, hostSessionId: 'sess_home_github-watcher' }).element
    )
  );
  try {
    assert.deepEqual(
      [...ui.doc.querySelectorAll('.approval-asker')].map((node) => node.textContent),
      ['Fix login']
    );
    assert.equal(ui.doc.querySelector('.approval-asker[data-session]').title, 'Fix login');
    await ui.click(ui.doc.querySelector('.approval-who .approval-link'));
    assert.deepEqual(opened, ['sess_task'], 'opened as any session');
    assert.deepEqual(docked, [], 'never as a sub-agent of this chat');
  } finally {
    await ui.done();
    dom.window.removeEventListener('mixdog:open-task-session', onOpen);
    globalThis.CustomEvent = nodeCustomEvent;
  }
});

test("in the handed-off task session's own pane it is not named and has no link to itself", async () => {
  const ui = await mount(card({ ...handedRequest, id: 'h2' }, { hostSessionId: 'sess_task' }).element);
  try {
    assert.equal(ui.doc.querySelector('.approval-asker'), null);
    assert.equal(ui.doc.querySelector('.approval-who .approval-link'), null);
  } finally {
    await ui.done();
  }
});

test("another bot's chat is named by that bot's name, once", async () => {
  const botChat = {
    ...comment,
    id: 'h3',
    agentId: 'github-watcher',
    chain: [],
    sessionId: 'sess_home_github-watcher',
    surfaceSessionId: 'sess_home_mailer',
    handoff: { title: 'GitHub', agentId: 'github-watcher' },
  };
  const ui = await mount(card(botChat, { agentMode: true, hostSessionId: 'sess_home_mailer' }).element);
  try {
    assert.deepEqual(
      [...ui.doc.querySelectorAll('.approval-asker')].map((node) => node.textContent),
      ['github-watcher']
    );
    assert.equal(ui.doc.querySelector('.approval-asker[data-session]').title, 'github-watcher');
  } finally {
    await ui.done();
  }
});

test("a docked hand-off copy keeps the card's risk gates: a payment is pointer-only, keys wait out the settle window", async () => {
  const pay = card(
    {
      ...comment,
      id: 'hp1',
      agentId: 'github-watcher',
      remember: ['once'],
      outbound: { category: 'payment', target: 'Notion Labs', payload: '', editable: [], details: {} },
      chain: [],
      sessionId: 'sess_home_github-watcher',
      surfaceSessionId: 'sess_home_mailer',
      handoff: { title: 'GitHub', agentId: 'github-watcher' },
    },
    { agentMode: true, hostSessionId: 'sess_home_mailer' }
  );
  const ui = await mount(pay.element);
  try {
    assert.ok(ui.doc.querySelector('.approval-asker[data-session]'), 'docked as a hand-off');
    assert.equal(ui.doc.querySelector('.approval-prompt').dataset.tone, 'need');
    const allow = ui.button('Allow payment');
    assert.equal(allow.dataset.tone, 'primary');
    assert.equal(allow.dataset.pointerOnly, 'true');
    assert.equal(ui.doc.activeElement, ui.row(0), 'focus starts on Deny');
    ui.doc.activeElement.blur();
    await ui.key('Escape', {}, ui.doc.body);
    assert.deepEqual(pay.decisions, [], 'a key right after the card appears does nothing');
    await settle();
    await ui.key('Enter', {}, ui.doc.body);
    assert.deepEqual(pay.decisions, [], 'Enter never allows a payment');
    await ui.key('Escape', {}, ui.doc.body);
    assert.deepEqual(pay.decisions, [{ approved: false }], 'Esc denies once settled');
  } finally {
    await ui.done();
  }
});

test("a delegated request's chain label: tokens in this UI's language, nothing for a lone requester", async () => {
  const { approvalChainLabel } = await import('./ApprovalCard.tsx');
  assert.equal(approvalChainLabel(['사무관', 'Worker']), '사무관 › Worker');
  assert.equal(approvalChainLabel(['Lead', 'Reviewer']), 'Lead › Reviewer');
  assert.equal(approvalChainLabel(['Lead', 'Worker', 'Reviewer']), 'Lead › Worker › Reviewer');
  assert.equal(approvalChainLabel(['사무관']), '');
  assert.equal(approvalChainLabel(undefined), '');
});

test('agent mode marks the question card and the approval card the same way', async () => {
  const c = card({ ...comment, id: 'w1' }, { agentMode: true });
  let ui = await mount(c.element);
  try {
    assert.equal(ui.doc.querySelector('.approval-prompt').dataset.agentMode, 'true');
  } finally {
    await ui.done();
  }
  ui = await mount(
    React.createElement(QuestionCard, {
      questions: [{ question: 'Q?', header: 'H', options: [{ label: 'A', description: '' }] }],
      resolve: async () => true,
      agentMode: true,
    })
  );
  try {
    assert.equal(ui.doc.querySelector('.question-card').dataset.agentMode, 'true');
  } finally {
    await ui.done();
  }
});

test("a decided takeover's card forgets the agent stopped", async () => {
  const previous = dom.window.mixdogDesktop;
  let asks = 0;
  dom.window.mixdogDesktop = {
    takeoverReady: () => {
      asks += 1;
      return asks === 1 ? Promise.resolve(true) : new Promise(() => {});
    },
  };
  const takeover = {
    id: 't-end',
    name: 'ask_user',
    kind: 'takeover',
    sessionId: 'sess-end',
    takeover: { surface: 'browser', instructions: 'Sign in' },
  };
  try {
    const first = await mount(card(takeover).element);
    await settle();
    assert.equal(first.row(first.rows().indexOf('Done')).disabled, false);
    await first.click(first.button('Done'));
    await first.done();
    const again = await mount(card(takeover).element);
    assert.equal(again.row(again.rows().indexOf('Done')).disabled, true, 'a decided request keeps no readiness');
    await again.done();
  } finally {
    dom.window.mixdogDesktop = previous;
  }
});

test('a takeover card’s readiness outlives its remount, never its request or its session; heldSettled ends with its session', async () => {
  const previous = dom.window.mixdogDesktop;
  let answer = async () => true;
  dom.window.mixdogDesktop = { takeoverReady: () => answer() };
  const takeover = (id, sessionId) => ({
    id,
    name: 'ask_user',
    kind: 'takeover',
    sessionId,
    takeover: { surface: 'browser', instructions: 'Sign in' },
  });
  /** Whether a fresh mount still knows the agent stopped, this PC answering nothing any more. */
  const remembered = async (approval, hostSessionId) => {
    answer = () => new Promise(() => {});
    const ui = await mount(card(approval, { hostSessionId }).element);
    const known = !ui.button('Done').disabled;
    await ui.done();
    return known;
  };
  const mountReady = async (approval, hostSessionId) => {
    answer = async () => true;
    const ui = await mount(card(approval, { hostSessionId }).element);
    await settle();
    assert.equal(ui.button('Done').disabled, false);
    await ui.done();
  };
  try {
    // 1. The session is gone while its card is unmounted.
    const gone = takeover('l-session-gone', 'sess-approval-gone');
    await mountReady(gone, 'sess-approval-gone');
    assert.equal(await remembered(gone, 'sess-approval-gone'), true, 'a remount asks nothing again');
    releaseApprovalSessionState('sess-approval-gone');
    assert.equal(await remembered(gone, 'sess-approval-gone'), false, 'released with the session');

    // 2. Releasing an unrelated host session or another resolved approval id never wipes a still-pending sub-session approval.
    const sub = takeover('l-sub-pending', 'sess-child');
    const queued = takeover('l-queued-pending', 'sess-child');
    await mountReady(sub, 'sess-parent-host');
    await mountReady(queued, 'sess-parent-host');
    releaseApprovalSessionState('sess-parent-host');
    releaseApprovalCardState('l-sub-pending');
    assert.equal(await remembered(sub, 'sess-parent-host'), false, 'the released id forgot its own');
    assert.equal(await remembered(queued, 'sess-parent-host'), true, 'the other keeps its own');
    releaseApprovalSessionState('sess-child');

    // 3. heldSettled releases on pane unmount (retainHeldSettlements cleanup) and on session release.
    const heldSession = 'sess_home_cleanup';
    const releaseHeld = retainHeldSettlements(heldSession);
    publishHeldSettlements(heldSession, [
      { id: 'settled-row', kind: 'tool', heldRequest: { id: 'held-1', status: 'approved', device: '' } },
    ]);
    const heldPending = {
      id: 'held-1',
      status: 'pending',
      tool: 'shell',
      reason: 'Run',
      expiresAt: Date.now() + 60_000,
    };
    const folded = await mount(React.createElement(HeldRequestCard, { held: heldPending, sessionId: heldSession }));
    assert.equal(folded.doc.querySelector('.approval-prompt'), null, 'settled held request folds while retained');
    await folded.done();

    releaseHeld();
    const afterUnmount = await mount(
      React.createElement(HeldRequestCard, { held: heldPending, sessionId: heldSession })
    );
    assert.ok(afterUnmount.doc.querySelector('.approval-prompt'), 'heldSettled released on pane unmount');
    await afterUnmount.done();

    publishHeldSettlements(heldSession, [
      { id: 'settled-row', kind: 'tool', heldRequest: { id: 'held-1', status: 'approved', device: '' } },
    ]);
    releaseApprovalSessionState(heldSession);
    const afterDelete = await mount(
      React.createElement(HeldRequestCard, { held: heldPending, sessionId: heldSession })
    );
    assert.ok(afterDelete.doc.querySelector('.approval-prompt'), 'heldSettled released on session delete');
    await afterDelete.done();
  } finally {
    dom.window.mixdogDesktop = previous;
  }
});

test('secret and browser hand-off cards render page title, favicon, and target-boxed snapshot, and a sign-in its site and favicon alone, on both desktop and phone paths', async () => {
  const { desktopSessionState } = await import('../../../../packages/protocol-client/src/session-state.ts');
  const previous = dom.window.mixdogDesktop;
  const favicon = 'data:image/png;base64,iVBORw0KGgo=';
  const snapshot = {
    dataUrl: 'data:image/jpeg;base64,/9j/4AAQ',
    width: 640,
    height: 360,
    targetBox: { x: 160, y: 90, width: 320, height: 36 },
  };
  const fold = { sessionId: 'sess-card', items: [], fields: {}, live: null, structureRevision: 0 };

  const projectCard = (cardPayload) => {
    const req = {
      id: cardPayload.id,
      method: 'item/tool/requestApproval',
      params: {
        threadId: 'sess-card',
        requestedAt: Date.now(),
        order: 0,
        kind: cardPayload.kind,
        card: cardPayload,
      },
    };
    return desktopSessionState(fold, [req]).toolApproval;
  };

  try {
    // 1. A generic secret of a page on desktop (secretEntry available) and phone (!secretEntry).
    const secretCard = projectCard(
      secretRequest('s-media', {
        origin: 'https://auth.example.com',
        pageTitle: 'Sign in — Example',
        favicon,
        snapshot,
      })
    );
    for (const isPhone of [false, true]) {
      dom.window.mixdogDesktop = isPhone ? {} : { secretInput: async () => ({ ok: true }) };
      const ui = await mount(card(secretCard).element);
      try {
        assert.equal(ui.doc.querySelector('.approval-where-name')?.textContent, 'Sign in — Example');
        assert.equal(ui.doc.querySelector('.approval-where-address')?.textContent, 'auth.example.com');
        assert.equal(ui.doc.querySelector('.approval-favicon')?.getAttribute('src'), favicon);
        assert.equal(ui.doc.querySelector('.approval-page-snapshot img')?.getAttribute('src'), snapshot.dataUrl);
        const box = ui.doc.querySelector('.approval-target-box');
        assert.ok(box, `secret targetBox rendered (phone=${isPhone})`);
        assert.equal(box.style.left, '25%');
        assert.equal(box.style.top, '25%');
        assert.equal(box.style.width, '50%');
        assert.equal(box.style.height, '10%');
      } finally {
        await ui.done();
      }
    }

    // 2. A sign-in, whatever it asks for: the site and its icon, no picture of the page.
    const media = { pageTitle: 'Sign in — Example', favicon, snapshot };
    const signIns = [
      { ...loginTakeover('l-media'), takeover: { ...loginTakeover('l-media').takeover, ...media } },
      secretRequest('sl-media', { origin: 'https://auth.example.com', form: 'login', ...media }),
    ].map(projectCard);
    for (const isPhone of [false, true]) {
      for (const signIn of signIns) {
        const host = isPhone ? loginPhone() : loginDesktop();
        dom.window.mixdogDesktop = isPhone ? host.api : { ...host.api, provideSecretInput: async () => true };
        const ui = await mount(card(signIn).element);
        try {
          assert.equal(ui.doc.querySelector('.approval-mark img')?.getAttribute('src'), favicon);
          assert.match(ui.doc.querySelector('.approval-site-line').textContent, /^(accounts|auth)\.example\.com$/);
          if (!isPhone || signIn.kind === 'takeover') assert.equal(ui.title(), 'Sign in to Example');
          assert.equal(ui.doc.querySelector('.approval-where, .approval-page-snapshot'), null);
        } finally {
          host.close();
          await ui.done();
        }
      }
    }

    // 3. Browser hand-off takeover card (with media and no-data fallback) on desktop and phone.
    const takeoverCard = projectCard({
      id: 't-media',
      name: 'handoff_user',
      kind: 'takeover',
      sessionId: 'sess-card',
      takeover: {
        surface: 'browser',
        instructions: 'Complete captcha',
        url: 'https://shop.example.com/verify',
        pageTitle: 'Verify Human',
        favicon,
        snapshot,
      },
    });
    for (const isPhone of [false, true]) {
      dom.window.mixdogDesktop = isPhone ? {} : { takeoverReady: async () => true };
      const ui = await mount(card(takeoverCard).element);
      try {
        assert.equal(ui.doc.querySelector('.approval-where-name')?.textContent, 'Verify Human');
        assert.equal(ui.doc.querySelector('.approval-where-address')?.textContent, 'shop.example.com/verify');
        assert.equal(ui.doc.querySelector('.approval-favicon')?.getAttribute('src'), favicon);
        assert.equal(ui.doc.querySelector('.approval-page-snapshot img')?.getAttribute('src'), snapshot.dataUrl);
        assert.ok(ui.doc.querySelector('.approval-target-box'), `takeover targetBox rendered (phone=${isPhone})`);
      } finally {
        await ui.done();
      }
    }

    // Missing media leaves slots in their existing no-data form.
    dom.window.mixdogDesktop = {};
    const bareTakeover = projectCard({
      id: 't-bare',
      name: 'handoff_user',
      kind: 'takeover',
      sessionId: 'sess-card',
      takeover: { surface: 'browser', instructions: 'Complete captcha' },
    });
    const bareUi = await mount(card(bareTakeover).element);
    try {
      assert.equal(bareUi.doc.querySelector('.approval-where-name')?.textContent, 'Browser');
      assert.equal(bareUi.doc.querySelector('.approval-favicon'), null);
      assert.equal(bareUi.doc.querySelector('.approval-visual'), null);
    } finally {
      await bareUi.done();
    }
  } finally {
    dom.window.mixdogDesktop = previous;
  }
});

/** A held request's boxes in px: the card waiting with its buttons, the card saying who answered, the notice that
 *  records the decision. */
const heldLayout = (element) => {
  if (element.classList.contains('approval-prompt')) return element.querySelector('.approval-status') ? 120 : 200;
  if (element.classList.contains('notice')) return 24;
  return undefined;
};
const near = (actual, expected, message) =>
  assert.ok(Math.abs(actual - expected) < 0.01, `${message}: ${actual} is not ${expected}`);

test('a held request answered on another device eases its card to the line saying so', async () => {
  const motion = installHeightMotion(dom.window, heldLayout);
  const session = 'sess_home_ease';
  const release = retainHeldSettlements(session);
  const held = { id: 'held-ease', status: 'pending', tool: 'shell', reason: 'Run', expiresAt: Date.now() + 60_000 };
  const ui = await mount(React.createElement(HeldRequestCard, { held, sessionId: session }));
  try {
    const seat = () => motion.heightOf(ui.doc.querySelector('.height-seat'));
    assert.equal(seat(), 200);
    await act(async () =>
      publishHeldSettlements(session, [
        { id: 'row-ease', kind: 'tool', heldRequest: { id: 'held-ease', status: 'approved', device: 'Phone' } },
      ])
    );
    assert.ok(ui.doc.querySelector('.approval-status'), 'the card says who answered at once');
    assert.equal(seat(), 200, 'from the height it had');
    await act(async () => motion.frame(90));
    near(seat(), easedAt(200, 120, 90), 'halfway');
    await act(async () => motion.frame(MOTION_MS - 90));
    assert.equal(seat(), 120);
    assert.equal(motion.queued(), 0);
  } finally {
    await ui.done();
    release();
    motion.restore();
  }
});

test('a held request decided in its row eases from its card to the notice recording it', async () => {
  const motion = installHeightMotion(dom.window, heldLayout);
  const held = { id: 'held-row', status: 'pending', tool: 'shell', reason: 'Run', expiresAt: Date.now() + 60_000 };
  const notice = (heldRequest, text) =>
    React.createElement(TranscriptRow, {
      item: { kind: 'notice', id: 'n-held', text, heldRequest },
      disclosureScope: 'sess_home_row',
    });
  const ui = await mount(notice(held, 'Waiting'));
  try {
    // The row's own box: the first seat in it (the card has one of its own inside).
    const row = () => motion.heightOf(ui.doc.querySelector('.height-seat'));
    assert.equal(row(), 200);
    await ui.show(notice({ ...held, status: 'approved' }, 'Allowed'));
    assert.equal(ui.doc.querySelector('.approval-prompt'), null, 'the card is gone at once');
    assert.equal(ui.doc.querySelector('.notice')?.textContent, 'Allowed', 'the notice shows at once');
    assert.equal(row(), 200, 'from the card’s height');
    await act(async () => motion.frame(60));
    near(row(), easedAt(200, 24, 60), 'a third of the way');
    await act(async () => motion.frame(MOTION_MS - 60));
    assert.equal(row(), 24, 'it ends at the notice’s height');
    assert.equal(motion.queued(), 0);
  } finally {
    await ui.done();
    motion.restore();
  }
});
