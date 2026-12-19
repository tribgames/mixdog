import assert from 'node:assert/strict';
import test from 'node:test';

import {
  act,
  card,
  dom,
  loginDesktop,
  loginTakeover,
  mount,
  React,
  settle,
} from './test-support/approval-card-env.mjs';

test('a browser takeover offers "Import again from Chrome" as its own button, which keeps the card open', async () => {
  const { MarkdownSessionContext } = await import('./MarkdownLink.tsx');
  const { onBrowserImportRequested } = await import('./browser-page-request.ts');
  const previous = dom.window.mixdogDesktop;
  dom.window.mixdogDesktop = { browserProfileImportSources: async () => [] };
  const imports = [];
  const stop = onBrowserImportRequested('sess-t', () => imports.push('sess-t'));
  const c = card({
    id: 't2',
    name: 'ask_user',
    kind: 'takeover',
    takeover: { surface: 'browser', instructions: 'Sign in' },
  });
  const ui = await mount(React.createElement(MarkdownSessionContext.Provider, { value: 'sess-t' }, c.element));
  try {
    // First in the one row of buttons, before Cancel · Done.
    assert.deepEqual(ui.rows(), ['Import again from Chrome', 'Cancel', 'Done']);
    await ui.click(ui.button('Import again from Chrome'));
    assert.deepEqual(imports, ['sess-t']);
    assert.deepEqual(c.decisions, []);
    assert.equal(ui.rows().length, 3);
  } finally {
    stop();
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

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

test('a browser takeover without a browser panel to open offers no Open button', async () => {
  const ui = await mountOpenTakeover({});
  try {
    assert.deepEqual(ui.rows(), ['Cancel', 'Done']);
  } finally {
    await ui.done();
  }
});

test('a desktop browser takeover Open selects the page tab through the pane control and reveals the panel', async () => {
  const { onBrowserPageRevealRequested } = await import('./browser-page-request.ts');
  const reveals = [];
  const stop = onBrowserPageRevealRequested((request) => reveals.push(request.sessionId));
  const selected = [];
  const ui = await mountOpenTakeover({ browserPageControl: async (owner, input) => selected.push([owner, input]) });
  try {
    // 열기 · 취소 · 완료 in one row, the primary last.
    assert.deepEqual(ui.rows(), ['Open', 'Cancel', 'Done']);
    assert.equal(ui.button('Done').dataset.tone, 'primary');
    await ui.click(ui.button('Open'));
    assert.deepEqual(selected, [['sess-t', { type: 'select-tab', tabId: 'p14', follow: 'view', documentId: 'p14:0' }]]);
    assert.deepEqual(reveals, ['sess-t']);
    assert.equal(ui.rows().length, 3, 'the card stays open');
  } finally {
    stop();
    await ui.done();
  }
});

test('a browser takeover with Chrome import lists Open and Import before Cancel · Done', async () => {
  const { onBrowserPageRevealRequested } = await import('./browser-page-request.ts');
  const stop = onBrowserPageRevealRequested(() => {});
  const ui = await mountOpenTakeover({
    browserPageControl: async () => {},
    browserProfileImportSources: async () => [],
  });
  try {
    assert.deepEqual(ui.rows(), ['Open', 'Import again from Chrome', 'Cancel', 'Done']);
  } finally {
    stop();
    await ui.done();
  }
});

test("a paired phone's browser takeover Open selects the tab through the host's session tab control", async () => {
  const { onBrowserPageRevealRequested } = await import('./browser-page-request.ts');
  const reveals = [];
  const stop = onBrowserPageRevealRequested((request) => reveals.push(request.sessionId));
  const controls = [];
  const ui = await mountOpenTakeover({
    remoteBrowserSessionTabs: true,
    remoteBrowserControl: async (owner, input) => controls.push([owner, input]),
  });
  try {
    await ui.click(ui.button('Open'));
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
      await ui.click(ui.button('Open'));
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
      await ui.click(ui.button('Open'));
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

test("a paired phone's browser takeover Open normalizes uppercase page ids and fails with a notice for unresolved tab refs without revealing the pane", async () => {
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
      await ui.click(ui.button('Open'));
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
      await ui.click(ui.button('Open'));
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

test("a paired phone's browser takeover Open fails with a notice when the remote link cannot control tabs", async () => {
  const { onBrowserPageRevealRequested } = await import('./browser-page-request.ts');
  for (const desktop of [
    { remoteBrowserSessionTabs: false, remoteBrowserControl: async () => {} },
    { remoteBrowserStream: async () => {} },
  ]) {
    const reveals = [];
    const stop = onBrowserPageRevealRequested((request) => reveals.push(request.sessionId));
    const ui = await mountOpenTakeover(desktop);
    try {
      await ui.click(ui.button('Open'));
      assert.deepEqual(reveals, [], 'pane is not revealed when tab control is unavailable');
      const notice = ui.doc.querySelector('.error-notice');
      assert.ok(notice, 'renders failure notice');
      assert.equal(
        notice.querySelector('.error-notice-copy span')?.textContent,
        'Browser tabs are unavailable on this PC.'
      );
      assert.equal(
        notice.querySelector('.error-notice-recovery')?.textContent,
        'Complete this step on your PC, then press Done.'
      );
    } finally {
      stop();
      await ui.done();
    }
  }
});

test("a paired phone's browser takeover Open shows recovery and raw details when the handed-over tab closed", async () => {
  const { BROWSER_TAB_GONE_MESSAGE } = await import('../shared/browser-page-control.ts');
  const { onBrowserPageRevealRequested } = await import('./browser-page-request.ts');
  const reveals = [];
  const stop = onBrowserPageRevealRequested((request) => reveals.push(request.sessionId));
  const rawError = `Error invoking remote method: ${BROWSER_TAB_GONE_MESSAGE}`;
  const ui = await mountOpenTakeover({
    remoteBrowserSessionTabs: true,
    remoteBrowserControl: async () => {
      throw new Error(rawError);
    },
  });
  try {
    await ui.click(ui.button('Open'));
    assert.deepEqual(reveals, [], 'closed tab does not reveal pane');
    const notice = ui.doc.querySelector('.error-notice');
    assert.ok(notice);
    assert.equal(notice.querySelector('.error-notice-copy span')?.textContent, 'This tab is no longer open');
    assert.equal(
      notice.querySelector('.error-notice-recovery')?.textContent,
      'Complete this step on your PC, then press Done.'
    );
    const detailsButton = [...notice.querySelectorAll('button')].find((b) => b.textContent.includes('Show details'));
    assert.ok(detailsButton);
    await ui.click(detailsButton);
    assert.ok(notice.querySelector('.error-notice-details')?.textContent.includes(BROWSER_TAB_GONE_MESSAGE));
  } finally {
    stop();
    await ui.done();
  }
});

test("a desktop browser takeover Open never shows remote 'reach your PC' copy on connection or timeout failures", async () => {
  const { onBrowserPageRevealRequested } = await import('./browser-page-request.ts');
  const stop = onBrowserPageRevealRequested(() => {});
  const ui = await mountOpenTakeover({
    browserPageControl: async () => {
      throw new Error('connection timed out');
    },
  });
  try {
    await ui.click(ui.button('Open'));
    const notice = ui.doc.querySelector('.error-notice');
    assert.ok(notice);
    assert.equal(notice.querySelector('.error-notice-copy span')?.textContent, 'Could not open the browser page.');
    assert.equal(notice.querySelector('.error-notice-recovery'), null);
  } finally {
    stop();
    await ui.done();
  }
});

test('a docked phone takeover card without approval.sessionId uses hostSessionId for Open', async () => {
  const { onBrowserPageRevealRequested } = await import('./browser-page-request.ts');
  const reveals = [];
  const controls = [];
  const stop = onBrowserPageRevealRequested((request) => reveals.push(request.sessionId));
  const ui = await mountOpenTakeover(
    {
      remoteBrowserSessionTabs: true,
      remoteBrowserControl: async (owner, input) => {
        if (!owner) throw new TypeError('session id is invalid.');
        controls.push([owner, input]);
      },
    },
    { sessionId: '', hostSessionId: 'sess-dock', wrapContext: false }
  );
  try {
    await ui.click(ui.button('Open'));
    assert.deepEqual(controls, [['sess-dock', { type: 'select-tab', tabId: 'p14' }]]);
    assert.deepEqual(reveals, ['sess-dock']);
    assert.equal(ui.doc.querySelector('.error-notice'), null);
  } finally {
    stop();
    await ui.done();
  }
});

test("a paired phone's failed browser takeover Open names the real cause with a PC fallback and keeps raw details expandable", async () => {
  const { onBrowserPageRevealRequested } = await import('./browser-page-request.ts');
  for (const [rawError, expectedSummary] of [
    ['The desktop app is unavailable on this connection.', 'The PC browser is unavailable right now.'],
    ['Browser tabs are unavailable.', 'Browser tabs are unavailable on this PC.'],
    ['remote browser tab id is invalid.', 'Could not identify which browser tab to open.'],
    ['connection closed before reply', 'Could not reach your PC to open the browser page.'],
    ['Unexpected host refusal XYZ', 'Could not open the PC browser here.'],
  ]) {
    const stop = onBrowserPageRevealRequested(() => {});
    const ui = await mountOpenTakeover({
      remoteBrowserSessionTabs: true,
      remoteBrowserControl: async () => {
        throw new Error(rawError);
      },
    });
    try {
      await ui.click(ui.button('Open'));
      const notice = ui.doc.querySelector('.error-notice');
      assert.ok(notice, `error notice rendered for ${rawError}`);
      const summary = notice.querySelector('.error-notice-copy span')?.textContent ?? '';
      assert.equal(summary, expectedSummary, `real cause for ${rawError}`);
      assert.ok(!summary.includes('Something went wrong'), `never generic for ${rawError}`);
      const recovery = notice.querySelector('.error-notice-recovery')?.textContent ?? '';
      assert.equal(recovery, 'Complete this step on your PC, then press Done.');
      const detailsButton = [...notice.querySelectorAll('button')].find((b) => b.textContent.includes('Show details'));
      assert.ok(detailsButton, `Show details present for ${rawError}`);
      await ui.click(detailsButton);
      assert.ok(
        notice.querySelector('.error-notice-details')?.textContent.includes(rawError),
        `raw error under Show details for ${rawError}`
      );
    } finally {
      stop();
      await ui.done();
    }
  }
});

test('a login takeover asks with 취소 / 로그인하기, and its window decides what the card says next', async () => {
  const previous = dom.window.mixdogDesktop;
  const desktop = loginDesktop();
  dom.window.mixdogDesktop = desktop.api;
  const c = card(loginTakeover('l1'));
  const ui = await mount(c.element);
  const prompt = () => ui.doc.querySelector('.approval-prompt');
  try {
    assert.equal(ui.title(), 'example.com sign-in required');
    assert.equal(ui.requester(), undefined, 'the LEAD mark already identifies a coding session');
    assert.equal(ui.doc.querySelector('.approval-note'), null);
    assert.deepEqual(ui.rows(), ['Cancel', 'Sign in…']);
    await ui.click(ui.button('Sign in…'));
    assert.deepEqual(desktop.calls, [['sess-login', 'l1']], 'bound to this takeover of this session');
    assert.equal(prompt().dataset.login, 'open');
    assert.deepEqual(ui.rows(), [], 'while the window is open the card has no buttons');
    // 닫기 or the OS close: still pending, offered again; never a decision.
    await desktop.end({ state: 'closed' });
    assert.equal(ui.title(), 'Not signed in');
    assert.deepEqual(ui.rows(), ['Cancel', 'Sign in again…']);
    assert.deepEqual(c.decisions, []);
    // Google-style refusal of an embedded sign-in: the Chrome import instead.
    await ui.click(ui.button('Sign in again…'));
    await desktop.end({ state: 'refused', provider: 'Google' });
    assert.equal(ui.title(), 'Google does not allow sign-in in this window');
    assert.equal(ui.doc.querySelector('.approval-note'), null, 'no note line; the button says it');
    assert.deepEqual(ui.rows(), ['Cancel', 'Import again from Chrome']);
    assert.deepEqual(c.decisions, []);
    await ui.click(ui.button('Cancel'));
    assert.deepEqual(c.decisions, [{ approved: false }], '취소 denies the takeover');
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

test("a core login takeover's card asks for its window by the session and card id the core's request carries", async () => {
  const { desktopSessionState } = await import('../../../../packages/protocol-client/src/index.ts');
  const previous = dom.window.mixdogDesktop;
  const desktop = loginDesktop();
  dom.window.mixdogDesktop = desktop.api;
  const takeover = { ...loginTakeover('').takeover, tab: 'oci' };
  // The Lead's own takeover as the core sends it (actor.rs `approval_id`): its card's id is not the request's.
  const request = {
    id: 7,
    method: 'item/tool/requestApproval',
    params: {
      kind: 'takeover',
      takeover,
      threadId: 'sess_lead',
      turnId: 'r1',
      order: 7,
      card: { id: 'itm_card7', name: 'handoff_user', kind: 'takeover', sessionId: 'sess_lead', takeover },
    },
  };
  const fold = { sessionId: 'sess_lead', items: [], fields: {}, live: null, structureRevision: 0 };
  const c = card(desktopSessionState(fold, [request]).toolApproval, { hostSessionId: 'sess_lead' });
  const ui = await mount(c.element);
  try {
    await ui.click(ui.button('Sign in…'));
    assert.deepEqual(desktop.calls, [['sess_lead', 'itm_card7']]);
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

test('완료 in the window: the card reads 로그인됨 with the site while the agent continues', async () => {
  const previous = dom.window.mixdogDesktop;
  const desktop = loginDesktop();
  dom.window.mixdogDesktop = desktop.api;
  const c = card(loginTakeover('l2'), { agentMode: true });
  const ui = await mount(c.element);
  try {
    assert.notEqual(ui.requester(), 'Lead', 'agent mode names the agent');
    await ui.click(ui.button('Sign in…'));
    await desktop.end({ state: 'done' });
    const prompt = ui.doc.querySelector('.approval-prompt');
    assert.equal(prompt.dataset.settled, 'true');
    assert.equal(prompt.dataset.tone, 'done');
    assert.equal(ui.title(), 'Signed in');
    assert.equal(ui.doc.querySelector('.approval-status').textContent, 'example.com');
    assert.deepEqual(ui.rows(), []);
    assert.deepEqual(c.decisions, [], 'the main process settled it, not the card');
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

test('a login card waits for the agent to stop before 로그인하기 can open anything; ✕ and Esc decide later', async () => {
  const previous = dom.window.mixdogDesktop;
  const desktop = loginDesktop();
  let markReady;
  desktop.api.takeoverReady = () =>
    new Promise((resolve) => {
      markReady = resolve;
    });
  dom.window.mixdogDesktop = desktop.api;
  const c = card(loginTakeover('l3'));
  const ui = await mount(c.element);
  try {
    assert.equal(ui.rows()[1], 'Sign in…');
    assert.equal(ui.row(1).disabled, true);
    await settle();
    ui.doc.activeElement?.blur();
    await ui.key('Enter', {}, ui.doc.body);
    assert.deepEqual(desktop.calls, []);
    await act(async () => markReady(true));
    assert.equal(ui.rows()[1], 'Sign in…');
    assert.equal(ui.row(1).disabled, false);
    const inCard = ui.doc.querySelector('.approval-prompt');
    inCard.focus();
    await ui.key('Escape', {}, inCard);
    assert.equal(ui.doc.querySelector('.approval-prompt'), null);
    const chip = ui.doc.querySelector('.question-chip');
    assert.match(chip.textContent, /Approval pending · example\.com sign-in required.*Open/);
    assert.deepEqual(c.decisions, [], 'later keeps the request pending');
    await ui.click(chip);
    assert.ok(ui.doc.querySelector('.approval-prompt'));
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});

test('the phone says "PC에서 로그인하세요" and can cancel the takeover', async () => {
  const previous = dom.window.mixdogDesktop;
  dom.window.mixdogDesktop = {};
  const c = card(loginTakeover('l4'));
  const ui = await mount(c.element);
  try {
    assert.equal(ui.title(), 'Sign in on your PC');
    assert.equal(ui.doc.querySelector('.approval-note'), null, 'no note line under the title');
    assert.ok(ui.doc.querySelector('.progress-spinner'));
    assert.deepEqual(ui.rows(), ['Cancel']);
    assert.equal(ui.doc.querySelector('.approval-close'), null);
    assert.equal(ui.doc.querySelector('.approval-prompt').dataset.login, 'remote');
    await ui.click(ui.button('Cancel'));
    assert.deepEqual(c.decisions, [{ approved: false }], 'Cancel settles the takeover from the phone');
  } finally {
    dom.window.mixdogDesktop = previous;
    await ui.done();
  }
});
