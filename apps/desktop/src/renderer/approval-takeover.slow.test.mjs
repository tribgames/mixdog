import assert from 'node:assert/strict';
import test from 'node:test';

import { desktopSessionState } from '../../../../packages/protocol-client/src/index.ts';
import {
  act,
  card,
  dom,
  hostedDesktop,
  loginDesktop,
  loginPhone,
  loginTakeover,
  mount,
  React,
  secretRequest,
  settle,
} from './test-support/approval-card-env.mjs';

async function mountOpenTakeover(
  desktop,
  {
    tab = 'p14',
    sessionId = 'sess-t',
    surfaceSessionId,
    hostSessionId,
    contextSessionId = 'sess-t',
    wrapContext = true,
  } = {}
) {
  const { MarkdownSessionContext } = await import('./MarkdownLink.tsx');
  const previous = dom.window.mixdogDesktop;
  const takeover = { surface: 'browser', instructions: 'Sign in', ...(tab ? { tab } : {}) };
  const approval = {
    id: 't-open',
    name: 'ask_user',
    kind: 'takeover',
    ...(sessionId ? { sessionId } : {}),
    ...(surfaceSessionId ? { surfaceSessionId } : {}),
    takeover,
  };
  dom.window.mixdogDesktop = desktop;
  const element = card(approval, hostSessionId !== undefined ? { hostSessionId } : {}).element;
  const ui = await mount(
    wrapContext ? React.createElement(MarkdownSessionContext.Provider, { value: contextSessionId }, element) : element
  );
  const done = ui.done;
  ui.done = async () => {
    dom.window.mixdogDesktop = previous;
    await done();
  };
  return ui;
}

/** The page opens by a press on its name and address. */
const openPage = (ui) => ui.click(ui.doc.querySelector('button.approval-where'));

test("a desktop browser takeover's address selects the page tab through the pane control and reveals the panel", async () => {
  const { onBrowserPageRevealRequested } = await import('./browser-page-request.ts');
  const reveals = [];
  const stop = onBrowserPageRevealRequested((request) => reveals.push(request.sessionId));
  const selected = [];
  const ui = await mountOpenTakeover({ browserPageControl: async (owner, input) => selected.push([owner, input]) });
  try {
    // Only the answers stand in the row, the primary last.
    assert.deepEqual(ui.rows(), ['Cancel', 'Done']);
    assert.equal(ui.button('Done').dataset.tone, 'primary');
    await openPage(ui);
    assert.deepEqual(selected, [['sess-t', { type: 'select-tab', tabId: 'p14', follow: 'view', documentId: 'p14:0' }]]);
    assert.deepEqual(reveals, ['sess-t']);
    assert.equal(ui.rows().length, 2, 'the card stays open');
  } finally {
    stop();
    await ui.done();
  }
});

test("a paired phone's browser takeover address selects the tab through the host's session tab control", async () => {
  const { onBrowserPageRevealRequested } = await import('./browser-page-request.ts');
  const reveals = [];
  const stop = onBrowserPageRevealRequested((request) => reveals.push(request.sessionId));
  const controls = [];
  const ui = await mountOpenTakeover({
    remoteBrowserSessionTabs: true,
    remoteBrowserControl: async (owner, input) => controls.push([owner, input]),
  });
  try {
    await openPage(ui);
    assert.deepEqual(controls, [['sess-t', { type: 'select-tab', tabId: 'p14' }]]);
    assert.deepEqual(reveals, ['sess-t']);
  } finally {
    stop();
    await ui.done();
  }
});

test("a sub-agent browser takeover shown in the parent session's view addresses the sub-agent's browser, with or without a tab id", async () => {
  const { onBrowserPageRevealRequested } = await import('./browser-page-request.ts');
  const { borrowedBrowserTab, borrowedStripTabs, clearBorrowedBrowserTab } = await import(
    './browser-pane-borrowed-tab.ts'
  );
  // With a tab id: select-tab goes to the sub-agent owner and the parent borrows that tab.
  {
    const reveals = [];
    const controls = [];
    const stop = onBrowserPageRevealRequested((request) => reveals.push(request.sessionId));
    const ui = await mountOpenTakeover(
      {
        remoteBrowserSessionTabs: true,
        remoteBrowserControl: async (owner, input) => controls.push([owner, input]),
      },
      {
        tab: 'p14',
        sessionId: 'sess-sub',
        surfaceSessionId: 'sess-parent',
        hostSessionId: 'sess-parent',
        contextSessionId: 'sess-parent',
      }
    );
    try {
      await openPage(ui);
      assert.deepEqual(controls, [['sess-sub', { type: 'select-tab', tabId: 'p14' }]]);
      assert.deepEqual(reveals, ['sess-parent']);
      assert.equal(borrowedBrowserTab('sess-parent')?.ownerSessionId, 'sess-sub');
      assert.equal(borrowedBrowserTab('sess-parent')?.tabId, 'p14');
    } finally {
      clearBorrowedBrowserTab('sess-parent');
      stop();
      await ui.done();
    }
  }
  // Without a tab id: the parent pane still borrows the sub-agent's browser rather than opening its own.
  {
    const reveals = [];
    const stop = onBrowserPageRevealRequested((request) => reveals.push(request.sessionId));
    const ui = await mountOpenTakeover(
      {
        remoteBrowserStream: async () => {},
        remoteBrowserSessionTabs: true,
        remoteBrowserControl: async () => {},
      },
      {
        tab: '',
        sessionId: 'sess-sub',
        surfaceSessionId: 'sess-parent',
        hostSessionId: 'sess-parent',
        wrapContext: false,
      }
    );
    try {
      await openPage(ui);
      assert.deepEqual(reveals, ['sess-parent']);
      const borrowed = borrowedBrowserTab('sess-parent');
      assert.equal(borrowed?.ownerSessionId, 'sess-sub');
      assert.equal(borrowed?.tabId, '');
      const strip = borrowedStripTabs(
        [
          { id: 'p1', title: 'Other', url: 'https://a.test/', active: false, loading: false, kind: 'page' },
          { id: 'p2', title: 'Qiita', url: 'https://qiita.com/', active: true, loading: false, kind: 'page' },
        ],
        borrowed
      );
      assert.equal(strip[0]?.id, 'p2');
    } finally {
      clearBorrowedBrowserTab('sess-parent');
      stop();
      await ui.done();
    }
  }
});

test("a paired phone's browser takeover address normalizes uppercase page ids and fails with a notice for unresolved tab refs without revealing the pane", async () => {
  const { normalizeRemoteBrowserControl } = await import('../shared/remote-browser.ts');
  const { onBrowserPageRevealRequested } = await import('./browser-page-request.ts');
  // Uppercase P14 normalizes to lowercase p14 and confirms selection before revealing.
  {
    const reveals = [];
    const controls = [];
    const stop = onBrowserPageRevealRequested((request) => reveals.push(request.sessionId));
    const ui = await mountOpenTakeover(
      {
        remoteBrowserSessionTabs: true,
        remoteBrowserControl: async (owner, input) => {
          controls.push([owner, normalizeRemoteBrowserControl(input)]);
        },
      },
      { tab: 'P14' }
    );
    try {
      await openPage(ui);
      assert.deepEqual(controls, [['sess-t', { type: 'select-tab', tabId: 'p14' }]]);
      assert.deepEqual(reveals, ['sess-t']);
      assert.equal(ui.doc.querySelector('.error-notice'), null);
    } finally {
      stop();
      await ui.done();
    }
  }
  // Unresolved refs (raw tab name, visible position, zero-padded V01) never pretend to succeed.
  for (const tab of ['qiita', 'v1', 'V01']) {
    const reveals = [];
    const controls = [];
    const stop = onBrowserPageRevealRequested((request) => reveals.push(request.sessionId));
    const ui = await mountOpenTakeover(
      {
        remoteBrowserSessionTabs: true,
        remoteBrowserControl: async (owner, input) => {
          controls.push([owner, normalizeRemoteBrowserControl(input)]);
        },
      },
      { tab }
    );
    try {
      await openPage(ui);
      assert.deepEqual(controls, [], `tab=${tab} sends no invalid select-tab`);
      assert.deepEqual(reveals, [], `tab=${tab} does not reveal unconfirmed pane`);
      const notice = ui.doc.querySelector('.error-notice');
      assert.ok(notice, `tab=${tab} renders failure notice`);
      assert.equal(
        notice.querySelector('.error-notice-copy span')?.textContent,
        'Could not identify which browser tab to open.'
      );
      assert.equal(
        notice.querySelector('.error-notice-recovery')?.textContent,
        'Complete this step on your PC, then press Done.'
      );
      const detailsButton = [...notice.querySelectorAll('button')].find((b) => b.textContent.includes('Show details'));
      assert.ok(detailsButton, `tab=${tab} has Show details`);
      await ui.click(detailsButton);
      assert.ok(notice.querySelector('.error-notice-details')?.textContent.includes(tab), `tab=${tab} in raw details`);
    } finally {
      stop();
      await ui.done();
    }
  }
});

const address = (ui) => ui.doc.querySelector('.approval-where')?.textContent;
const notice = (ui) => ui.doc.querySelector('.approval-body .approval-text')?.textContent ?? '';
const siteIcon = (ui) => ui.doc.querySelector('.approval-mark img')?.getAttribute('src') ?? '';
const tones = (ui) => ui.rows().map((_, index) => ui.row(index).dataset.tone);
const step = (ui) => ui.doc.querySelector('.approval-prompt').dataset.step;

/** `approval`'s card on `desktop`, mounted for `run`, then taken down. */
async function withCard(desktop, approval, props, run) {
  const previous = dom.window.mixdogDesktop;
  dom.window.mixdogDesktop = desktop.api;
  const c = card(approval, props);
  const ui = await mount(c.element);
  try {
    await run(ui, c);
  } finally {
    desktop.close?.();
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
}

test('a sign-in asks with 취소 / 로그인하기, opens the agent’s own page in this conversation’s panel, then waits for 완료', async () => {
  const desktop = loginDesktop();
  await withCard(desktop, loginTakeover('l1'), { hostSessionId: 'sess-login' }, async (ui, c) => {
    assert.equal(ui.title(), 'Sign in to example.com');
    assert.equal(address(ui), 'accounts.example.com/login');
    assert.equal(ui.requester(), undefined);
    assert.deepEqual(ui.rows(), ['Cancel', 'Open sign-in']);
    assert.deepEqual(tones(ui), [undefined, 'primary']);
    await ui.click(ui.button('Open sign-in'));
    assert.deepEqual(desktop.calls, [['sess-login', 'l1']], 'bound to this takeover of this session');
    assert.deepEqual(
      desktop.shown,
      [['sess-login', 'p7']],
      'the tab the browser says it is, not the one the ask named'
    );
    assert.deepEqual(desktop.reveals, ['sess-login']);
    assert.deepEqual(ui.rows(), ['Cancel', 'Done']);
    assert.deepEqual(tones(ui), [undefined, 'primary']);
    assert.deepEqual(c.decisions, []);
    await ui.click(ui.button('Done'));
    assert.deepEqual(c.decisions, [{ approved: true, response: 'done' }]);
    assert.doesNotMatch(ui.doc.querySelector('.approval-prompt').textContent, /signed in/i, 'it never says it worked');
  });
});

const ICON = 'data:image/png;base64,AAAA';
test('a reload, a second window and a phone show where the page stands, from the mirrored state alone', async () => {
  for (const [state, rows, shownLine] of [
    [{ id: 'l3', opened: true }, ['Cancel', 'Done'], ''],
    [{ id: 'l3', opened: true, tabGone: true }, ['Cancel', 'Done'], 'This tab is no longer open'],
    [{ id: 'l3', opened: true, refusedProvider: 'Google' }, ['Cancel', 'Import'], 'Import your sign-in from Chrome'],
    [{ id: 'another', opened: true }, ['Cancel', 'Open sign-in'], ''],
  ]) {
    for (const client of [loginDesktop, loginPhone]) {
      const host = client({ held: { 'sess-login': state } });
      await withCard(host, loginTakeover('l3'), { hostSessionId: 'sess-login' }, async (ui) => {
        assert.deepEqual(ui.rows(), rows, JSON.stringify(state));
        assert.equal(notice(ui), shownLine);
      });
    }
  }
  // Told later: the mirror's own change, and a store swapped in whole after a reconnect.
  const phone = loginPhone();
  await withCard(phone, loginTakeover('l3'), {}, async (ui) => {
    await phone.mirror({ 'sess-login': { id: 'l3', opened: true } });
    assert.equal(step(ui), 'open');
    await phone.mirror({});
    assert.equal(step(ui), 'asked');
  });
});

test('a paired phone opens the PC’s page in its remote browser view, which can finish the sign-in', async () => {
  const { browserTakeoverRequest } = await import('./browser-takeover-input.ts');
  const phone = loginPhone();
  const favicon = 'data:image/png;base64,iVBORw0KGgo=';
  const approval = loginTakeover('l5', { surfaceSessionId: 'sess-parent' });
  Object.assign(approval.takeover, { tab: 'p3', favicon });
  await withCard(phone, approval, { hostSessionId: 'sess-parent' }, async (ui) => {
    const request = { id: 'l5', owner: 'sess-login', viewer: 'sess-parent', favicon, stopping: false };
    assert.deepEqual(browserTakeoverRequest('sess-login', 'p3:4', 'sess-parent'), request);
    assert.equal(browserTakeoverRequest('sess-login', 'p3:4', 'sess-login'), null, 'another conversation has no card');
    await ui.click(ui.button('Open sign-in'));
    assert.deepEqual(phone.shown, [['sess-login', 'p3']]);
    assert.deepEqual(phone.reveals, ['sess-parent']);
    assert.deepEqual(ui.rows(), ['Cancel', 'Done']);
  });
  assert.equal(browserTakeoverRequest('sess-login', 'p3:4', 'sess-parent'), null, 'the hold ends with the card');
});

test('nothing of a sign-in can be chosen before the agent has stopped but Cancel, which Esc presses; readiness is asked of the asking session', async () => {
  const desktop = loginDesktop();
  const asked = [];
  let markReady;
  desktop.api.takeoverReady = (sessionId, id) => {
    asked.push([sessionId, id]);
    return new Promise((resolve) => {
      markReady = resolve;
    });
  };
  const approval = loginTakeover('l8', { surfaceSessionId: 'sess-parent' });
  await withCard(desktop, approval, { hostSessionId: 'sess-parent' }, async (ui, c) => {
    assert.deepEqual(asked, [['sess-login', 'l8']]);
    assert.equal(ui.button('Open sign-in').disabled, true);
    await act(async () => markReady(true));
    assert.equal(ui.button('Open sign-in').disabled, false);
    assert.equal(ui.doc.activeElement, ui.doc.querySelector('.approval-prompt'), 'the filled button is never focused');
    await settle();
    await ui.key('Enter');
    assert.deepEqual(desktop.calls, [], 'a stray Enter opens nothing');
    await ui.key('Escape', { isComposing: true });
    await ui.key('Escape', { repeat: true });
    assert.deepEqual(c.decisions, []);
    await ui.key('Escape');
    assert.deepEqual(c.decisions, [{ approved: false }]);
  });
});

/** A conversation's dock over `useConversationApprovals`, answering through `desktop`. */
async function mountDock(desktop, snapshot) {
  const { conversationIslandFlash, useConversationApprovals } = await import('./use-conversation-approvals.tsx');
  const answers = [];
  let accept = () => true;
  desktop.api.resolveToolApprovalForSession = async (sessionId, id, decision) => {
    answers.push([sessionId, id, decision]);
    return accept();
  };
  const route = { current: snapshot.sessionId };
  const flashes = [];
  // Another `win` is another window over the same PC, as after a reload.
  function Dock({ snapshot: shown }) {
    const approvals = useConversationApprovals(shown, route);
    const flash = conversationIslandFlash(approvals.retiredApproval, approvals.answeredElsewhere, 'DESKTOP-7');
    if (flash) flashes.push(flash.text);
    return approvals.approvalDock;
  }
  const element = (next, win = 'first') => React.createElement(Dock, { key: win, snapshot: { items: [], ...next } });
  const previous = dom.window.mixdogDesktop;
  dom.window.mixdogDesktop = desktop.api;
  const ui = await mount(element(snapshot));
  const { show, done } = ui;
  return Object.assign(ui, {
    answers,
    flashes,
    /** How the core takes this dock's answers from now on. */
    answerWith: (take) => {
      accept = take;
    },
    show: (next, win) => show(element(next, win)),
    done: async () => {
      desktop.close();
      await done();
      dom.window.mixdogDesktop = previous;
    },
  });
}

const secretAsk = secretRequest(
  'sec1',
  { form: 'login', origin: 'https://accounts.example.com', url: 'https://accounts.example.com/login', tab: 'p3' },
  { sessionId: 'sess-login', toolCallId: 'call1' }
);
/** The takeover that tool call `toolCallId` goes on as, its page asked for on some device. */
const opened = (id, toolCallId = 'call1') => {
  const approval = loginTakeover(id, { toolCallId });
  return { ...approval, takeover: { ...approval.takeover, tab: 'p3', opened: true } };
};

test('the address on a secret card goes on as the hand-over: its page opens once, and nothing reads as denied', async () => {
  for (const [client, name] of [
    [loginDesktop, 'PC'],
    [loginPhone, 'phone'],
  ]) {
    const desktop = client();
    if (client === loginDesktop) desktop.api.provideSecretInput = async () => true;
    const ui = await mountDock(desktop, { sessionId: 'sess-login', toolApproval: secretAsk });
    try {
      await openPage(ui);
      assert.deepEqual(ui.answers, [['sess-login', 'sec1', { approved: false, response: 'skip', reason: 'self' }]]);
      const told = { id: 'sec1', approved: false, device: 'DESKTOP-7' };
      await ui.show({ sessionId: 'sess-login', toolApproval: null, toolApprovalResult: told });
      await ui.show({ sessionId: 'sess-login', toolApproval: opened('t1'), toolApprovalResult: told });
      assert.deepEqual(ui.rows(), ['Cancel', 'Done'], name);
      assert.equal(desktop.shown.length, 1, `${name}: its page opened without another press`);
      assert.deepEqual(desktop.reveals, ['sess-login']);
      // A later takeover of the same session was not asked for here.
      await ui.show({ sessionId: 'sess-login', toolApproval: opened('t2') });
      assert.equal(desktop.shown.length, 1);
      assert.deepEqual(ui.flashes, []);
    } finally {
      await ui.done();
    }
  }
});

test('a secret card’s page that came to nothing opens no page later: refused, failed, its turn stopped, or something else shown meanwhile', async () => {
  const none = { sessionId: 'sess-login', toolApproval: null };
  const failing = async () => {
    throw new Error('ipc gone');
  };
  for (const [name, take, between, next] of [
    ['refused', async () => false, [none], opened('t1')],
    ['failed', failing, [none], opened('t1')],
    ['stopped', async () => true, [none], opened('t2', 'call2')],
    ['another card', async () => true, [none, { ...none, toolApproval: opened('t2', 'call2') }], opened('t1')],
    ['another chat', async () => true, [none, { sessionId: 'sess-other', toolApproval: null }], opened('t1')],
  ]) {
    const desktop = loginDesktop();
    desktop.api.provideSecretInput = async () => true;
    const ui = await mountDock(desktop, { sessionId: 'sess-login', toolApproval: secretAsk });
    try {
      ui.answerWith(take);
      await openPage(ui);
      assert.equal(ui.answers.length, 1, name);
      for (const snapshot of between) await ui.show(snapshot);
      await ui.show({ sessionId: 'sess-login', toolApproval: next });
      await settle();
      assert.deepEqual(ui.rows(), ['Cancel', 'Done'], name);
      assert.deepEqual([desktop.calls, desktop.shown, desktop.reveals], [[], [], []], name);
    } finally {
      await ui.done();
    }
  }
});

const coreFold = { sessionId: 'sess-login', items: [], fields: {}, live: null, structureRevision: 0 };
/** The core's request for a sign-in on page `tab`; its card has an id of its own. */
const signInRequest = (id, tab, extra = {}) => {
  const takeover = { ...loginTakeover('').takeover, tab, ...extra };
  const asked = { id: `itm_${id}`, toolCallId: `call${id}`, sessionId: 'sess-login' };
  const itemCard = { ...asked, name: 'handoff_user', kind: 'takeover', takeover };
  const params = { kind: 'takeover', takeover, threadId: 'sess-login', turnId: 'r1', order: id, card: itemCard };
  return { id, method: 'item/tool/requestApproval', params };
};

test('over the PC’s own hand-over: opened, refused, reloaded, imported, its tab closed and opened again, done; then the sign-in that waited', async () => {
  const desktop = await hostedDesktop();
  const asks = [signInRequest(4, 'p3'), signInRequest(9, 'p4')];
  const page = desktop.addPage('sess-login', 'p3', 'https://accounts.example.com/login');
  const waiting = desktop.addPage('sess-login', 'p4', 'https://accounts.example.com/login');
  for (const ask of asks) await desktop.ask(ask);
  const snapshot = (open) => ({ ...desktopSessionState(coreFold, open), sessionId: 'sess-login' });
  const ui = await mountDock(desktop, snapshot(asks));
  try {
    assert.deepEqual(ui.rows(), ['Cancel', 'Open sign-in']);
    await desktop.siteRead('https://accounts.example.com', ICON);
    assert.equal(siteIcon(ui), ICON);
    assert.equal(desktop.mirrored()['sess-login'].favicon, ICON, 'for the phone as well');
    await ui.click(ui.button('Open sign-in'));
    assert.deepEqual([desktop.calls, desktop.shown], [[['sess-login', 'itm_4']], [['sess-login', 'p3']]]);
    assert.deepEqual(ui.rows(), ['Cancel', 'Done']);
    await desktop.load(page, 'https://accounts.google.com/v3/signin/rejected?rrk=46');
    assert.equal(ui.title(), 'Google blocked sign-in');
    await ui.show(snapshot(asks), 'reloaded');
    assert.deepEqual([ui.title(), ui.rows()], ['Google blocked sign-in', ['Cancel', 'Import']]);
    await desktop.imported();
    assert.deepEqual(ui.rows(), ['Cancel', 'Done'], 'the page is back at its address');
    await desktop.closePage(page);
    assert.equal(notice(ui), 'This tab is no longer open');
    await openPage(ui);
    assert.equal(notice(ui), '');
    assert.deepEqual(desktop.shown.at(-1), ['sess-login', 'p3'], 'opened again under its own id');
    await ui.click(ui.button('Done'));
    assert.deepEqual(ui.answers, [['sess-login', 'itm_4', { approved: true, response: 'done' }]]);
    await desktop.end(4, true);
    await ui.show(snapshot(asks.slice(1)), 'reloaded');
    assert.deepEqual(ui.rows(), ['Cancel', 'Open sign-in']);
    await ui.click(ui.button('Open sign-in'));
    assert.deepEqual(desktop.calls.at(-1), ['sess-login', 'itm_9']);
    assert.deepEqual(desktop.shown.at(-1), ['sess-login', 'p4']);
    assert.deepEqual(ui.rows(), ['Cancel', 'Done'], 'the one that waited is the PC’s current one now');
    // The PC lets the page go before the answer is back: the card keeps what it showed until it leaves.
    await desktop.load(waiting, 'https://accounts.google.com/v3/signin/rejected?rrk=46');
    let taken;
    ui.answerWith(
      () =>
        new Promise((resolve) => {
          taken = resolve;
        })
    );
    await ui.click(ui.button('Cancel'));
    await desktop.end(9, false);
    assert.equal(ui.title(), 'Google blocked sign-in');
    await act(async () => taken(true));
    assert.equal(ui.title(), 'Google blocked sign-in');
  } finally {
    await ui.done();
  }
});

test('over the PC’s own hand-over: the address on a secret card opens the page of the takeover that follows, once', async () => {
  const desktop = await hostedDesktop();
  desktop.api.provideSecretInput = async () => true;
  desktop.addPage('sess-login', 'p3', 'https://accounts.example.com/login');
  const ui = await mountDock(desktop, { sessionId: 'sess-login', toolApproval: secretAsk });
  try {
    await openPage(ui);
    await ui.show({ sessionId: 'sess-login', toolApproval: null });
    const ask = signInRequest(1, 'p3', { opened: true, instructions: '' });
    await desktop.ask(ask);
    await ui.show({ ...desktopSessionState(coreFold, [ask]), sessionId: 'sess-login' });
    await settle();
    assert.deepEqual([desktop.calls, desktop.shown], [[['sess-login', 'itm_1']], [['sess-login', 'p3']]]);
    assert.deepEqual(ui.rows(), ['Cancel', 'Done']);
    assert.equal(ui.doc.querySelector('.error-notice'), null);
  } finally {
    await ui.done();
  }
});

test('another window neither opens the page nor calls the hand-over denied; a sign-in’s end is told as done or cancelled', async () => {
  const desktop = loginDesktop();
  const ui = await mountDock(desktop, { sessionId: 'sess-login', toolApproval: secretAsk });
  try {
    const told = { id: 'sec1', approved: false, device: 'Pixel' };
    await ui.show({ sessionId: 'sess-login', toolApproval: null, toolApprovalResult: told });
    await ui.show({ sessionId: 'sess-login', toolApproval: opened('t1'), toolApprovalResult: told });
    assert.deepEqual([ui.flashes, desktop.shown, desktop.reveals], [[], [], []]);
    assert.deepEqual(ui.rows(), ['Cancel', 'Done'], 'the state, without the page');
    await ui.show({
      sessionId: 'sess-login',
      toolApproval: null,
      toolApprovalResult: { id: 't1', approved: true, device: 'Pixel' },
    });
    assert.equal(ui.flashes.at(-1), 'example.com · Done on Pixel');
    await ui.show({ sessionId: 'sess-login', toolApproval: loginTakeover('t3') });
    await ui.click(ui.button('Cancel'));
    await ui.show({ sessionId: 'sess-login', toolApproval: null });
    assert.equal(ui.flashes.at(-1), 'example.com · Cancelled');
  } finally {
    await ui.done();
  }
});

test('two sign-ins: the first is shown and counted, the second waits behind it', async () => {
  const ask = (id, order) => {
    const approval = loginTakeover(id);
    const { takeover } = approval;
    const params = { kind: 'takeover', takeover, threadId: 'sess-login', turnId: 'r1', order, card: approval };
    return { id: order, method: 'item/tool/requestApproval', params };
  };
  const desktop = loginDesktop();
  const both = desktopSessionState(coreFold, [ask('second', 9), ask('first', 4)]);
  const ui = await mountDock(desktop, { ...both, sessionId: 'sess-login' });
  try {
    assert.equal(ui.doc.querySelectorAll('.approval-prompt').length, 1);
    assert.equal(ui.doc.querySelector('.approval-queue').textContent, '1/2');
    await ui.click(ui.button('Open sign-in'));
    assert.deepEqual(desktop.calls, [['sess-login', 'first']]);
    await ui.show({ ...desktopSessionState(coreFold, [ask('second', 9)]), sessionId: 'sess-login' });
    assert.deepEqual(ui.rows(), ['Cancel', 'Open sign-in'], 'the next starts from its own state');
    assert.equal(ui.doc.querySelector('.approval-queue').textContent, '');
  } finally {
    await ui.done();
  }
});
