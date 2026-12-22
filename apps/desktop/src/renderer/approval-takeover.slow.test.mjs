import assert from 'node:assert/strict';
import test from 'node:test';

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

test('the Chrome import opens in the docked card’s host session, and in the transcript’s own inside it', async () => {
  const { MarkdownSessionContext } = await import('./MarkdownLink.tsx');
  const { onBrowserImportRequested } = await import('./browser-page-request.ts');
  const previous = dom.window.mixdogDesktop;
  const imports = [];
  const stops = ['sess-dock', 'sess-t'].map((id) => onBrowserImportRequested(id, () => imports.push(id)));
  const plain = { kind: 'takeover', name: 'ask_user', takeover: { surface: 'browser', instructions: 'Sign in' } };
  try {
    for (const [inTranscript, session] of [
      [false, 'sess-dock'],
      [true, 'sess-t'],
    ]) {
      const approvals = [loginTakeover(`import-login-${session}`), { id: `import-plain-${session}`, ...plain }];
      for (const [approval, label] of [
        [approvals[0], 'Import'],
        [approvals[1], 'Import again from Chrome'],
      ]) {
        const desktop = loginDesktop({
          held: { 'sess-login': { id: approval.id, opened: true, refusedProvider: 'Google' } },
        });
        dom.window.mixdogDesktop = desktop.api;
        const { element } = card(approval, { hostSessionId: 'sess-dock' });
        const ui = await mount(
          inTranscript ? React.createElement(MarkdownSessionContext.Provider, { value: 'sess-t' }, element) : element
        );
        try {
          imports.length = 0;
          await ui.click(ui.button(label));
          assert.deepEqual(imports, [session], approval.id);
        } finally {
          desktop.close();
          await ui.done();
        }
      }
    }
  } finally {
    for (const stop of stops) stop();
    dom.window.mixdogDesktop = previous;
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

const line = (ui) => ui.doc.querySelector('.approval-site-line')?.textContent ?? '';
const siteIcon = (ui) => ui.doc.querySelector('.approval-site-icon img')?.getAttribute('src') ?? '';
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
    assert.equal(line(ui), 'accounts.example.com');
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
    assert.deepEqual(ui.rows(), ['Cancel', 'Open again', 'Done']);
    assert.deepEqual(tones(ui), [undefined, undefined, 'primary']);
    assert.deepEqual(c.decisions, []);
    await ui.click(ui.button('Done'));
    assert.deepEqual(c.decisions, [{ approved: true, response: 'done' }]);
    assert.doesNotMatch(ui.doc.querySelector('.approval-prompt').textContent, /signed in/i, 'it never says it worked');
  });
});

test('a provider that refuses the page: 취소 / 다시 열기 / 가져오기, said politely; the mirror coming round later changes nothing', async () => {
  const desktop = loginDesktop();
  await withCard(desktop, loginTakeover('l2'), { hostSessionId: 'sess-login' }, async (ui, c) => {
    const said = () => ui.doc.querySelector('.approval-prompt [role="status"]');
    const region = said();
    assert.equal(region.textContent, '');
    await ui.click(ui.button('Open sign-in'));
    await desktop.tell({ sessionId: 'sess-login', id: 'l2', opened: true });
    await desktop.tell({ sessionId: 'sess-other', id: 'l9', opened: true, refusedProvider: 'Other' });
    assert.equal(step(ui), 'open', 'another session’s page is not this one’s');
    await desktop.tell({ sessionId: 'sess-login', id: 'l2', opened: true, refusedProvider: 'Google' });
    assert.equal(ui.title(), 'Google blocked sign-in');
    assert.equal(line(ui), 'Import your sign-in from Chrome');
    assert.equal(said(), region, 'the same live region');
    assert.equal(region.textContent, 'Google blocked sign-in. Import your sign-in from Chrome');
    assert.deepEqual(ui.rows(), ['Cancel', 'Open again', 'Import']);
    assert.deepEqual(tones(ui), [undefined, undefined, 'primary']);
    await desktop.mirror({ 'sess-login': { id: 'l2', opened: true } });
    assert.equal(step(ui), 'refused', 'the browser told this window what is newer');
    await ui.click(ui.button('Cancel'));
    assert.deepEqual(c.decisions, [{ approved: false }]);
  });
});

const ICON = 'data:image/png;base64,AAAA';
const LATER_ICON = 'data:image/png;base64,BBBB';

test('a card asked for before the browser read the site’s icon gets it when it is read; one the request carries stays', async () => {
  const { resetBrowserPageIdentityCache } = await import('./browser-page-identity.ts');
  const page = { url: 'https://accounts.example.com/login', tab: 'p3' };
  const plateIcon = (ui) => ui.doc.querySelector('.approval-favicon')?.getAttribute('src') ?? '';
  const plain = { surface: 'browser', instructions: 'Solve the CAPTCHA', ...page };
  const cards = [
    [(extra) => loginTakeover('i1', { takeover: { ...loginTakeover('i1').takeover, ...extra } }), siteIcon],
    [(extra) => secretRequest('i2', { form: 'login', ...page, ...extra }), siteIcon],
    [(extra) => loginTakeover('i3', { takeover: { ...plain, ...extra } }), plateIcon],
    [(extra) => secretRequest('i4', { origin: 'https://accounts.example.com', ...extra }), plateIcon],
  ];
  for (const [ask, shownIcon] of cards) {
    for (const carried of [{}, { favicon: ICON }]) {
      resetBrowserPageIdentityCache();
      const desktop = loginDesktop();
      desktop.api.provideSecretInput = async () => true;
      const approval = ask(carried);
      await withCard(desktop, approval, { hostSessionId: 'sess-login' }, async (ui) => {
        assert.equal(shownIcon(ui), carried.favicon ?? '', approval.id);
        await desktop.siteRead('https://other.example.net', LATER_ICON);
        assert.equal(shownIcon(ui), carried.favicon ?? '', approval.id);
        await desktop.siteRead('https://accounts.example.com', LATER_ICON);
        assert.equal(shownIcon(ui), carried.favicon ?? LATER_ICON, approval.id);
      });
    }
  }
  resetBrowserPageIdentityCache();
});

test('a phone hears of the icon from the PC: its card and the row under the page both get it', async () => {
  const { browserTakeoverRequest } = await import('./browser-takeover-input.ts');
  const phone = loginPhone({ held: { 'sess-login': { id: 'i5', opened: true } } });
  const approval = loginTakeover('i5');
  approval.takeover.tab = 'p3';
  await withCard(phone, approval, { hostSessionId: 'sess-login' }, async (ui) => {
    assert.deepEqual([siteIcon(ui), browserTakeoverRequest('sess-login', 'p3:4').favicon], ['', '']);
    await phone.mirror({ 'sess-login': { id: 'i5', opened: true, favicon: ICON } });
    assert.deepEqual([siteIcon(ui), browserTakeoverRequest('sess-login', 'p3:4').favicon], [ICON, ICON]);
    await phone.mirror({ 'sess-login': { id: 'i5', opened: true, favicon: 'https://evil.test/x.png' } });
    assert.equal(siteIcon(ui), '', 'only a picture of its own');
  });
});

test('the line under a title that names the site by its host is left out, unless it says something else', async () => {
  const url = 'https://www.quasarzone.com/login';
  const ask = (extra = {}) => loginTakeover('h1', { takeover: { ...loginTakeover('h1').takeover, url, ...extra } });
  const at = (state) => ({ held: { 'sess-login': { id: 'h1', opened: true, ...state } } });
  const secret = secretRequest('h2', { form: 'login', url, tab: 'p3' });
  const saved = { fillId: 'f1', accounts: [{ id: 'c1', label: 'h\u2022\u2022\u20223' }] };
  const importless = loginDesktop(at({ refusedProvider: 'Google' }));
  delete importless.api.browserProfileImportSources;
  const away = loginDesktop();
  delete away.api.browserTakeoverOpen;
  for (const [approval, desktop, title, shownLine] of [
    [ask(), loginDesktop(), 'Sign in to quasarzone.com', ''],
    [ask(), loginDesktop(at({})), 'Sign in to quasarzone.com', ''],
    [ask(), loginPhone(), 'Sign in to quasarzone.com', ''],
    [secret, loginDesktop(), 'Sign in to quasarzone.com', ''],
    [ask(saved), loginDesktop(), 'Sign in to quasarzone.com', ''],
    [ask({ pageTitle: 'Quasar Forum | Login' }), loginDesktop(), 'Sign in to Quasar Forum', 'www.quasarzone.com'],
    [ask({ url: 'https://id.quasarzone.com/' }), loginDesktop(), 'Sign in to quasarzone.com', 'id.quasarzone.com'],
    [ask({ url: 'https://quasarzone.com:8443/' }), loginDesktop(), 'Sign in to quasarzone.com', 'quasarzone.com:8443'],
    [ask(), loginDesktop(at({ tabGone: true })), 'Sign in to quasarzone.com', 'This tab is no longer open'],
    [ask(), importless, 'Google blocked sign-in', 'www.quasarzone.com'],
    [ask(), away, 'Sign in on your PC', 'www.quasarzone.com'],
  ]) {
    desktop.api.provideSecretInput = async () => true;
    desktop.api.browserCredentialFill = async () => ({});
    await withCard(desktop, approval, { hostSessionId: 'sess-login' }, async (ui) => {
      assert.deepEqual([ui.title(), line(ui)], [title, shownLine]);
      assert.equal(Boolean(ui.doc.querySelector('.approval-site-line')), shownLine !== '', 'no empty line kept');
    });
  }
});

test('a reload, a second window and a phone show where the page stands, from the mirrored state alone', async () => {
  for (const [state, rows, shownLine] of [
    [{ id: 'l3', opened: true }, ['Cancel', 'Open again', 'Done'], 'accounts.example.com'],
    [{ id: 'l3', opened: true, tabGone: true }, ['Cancel', 'Open again', 'Done'], 'This tab is no longer open'],
    [
      { id: 'l3', opened: true, refusedProvider: 'Google' },
      ['Cancel', 'Open again', 'Import'],
      'Import your sign-in from Chrome',
    ],
    [{ id: 'another', opened: true }, ['Cancel', 'Open sign-in'], 'accounts.example.com'],
  ]) {
    for (const client of [loginDesktop, loginPhone]) {
      const host = client({ held: { 'sess-login': state } });
      await withCard(host, loginTakeover('l3'), { hostSessionId: 'sess-login' }, async (ui) => {
        assert.deepEqual(ui.rows(), rows, JSON.stringify(state));
        assert.equal(line(ui), shownLine);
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

test('a page that could not open says why and stays asked', async () => {
  for (const reply of [{ status: 'failed', message: 'no window' }, new Error('ipc gone')]) {
    const desktop = loginDesktop({ reply });
    await withCard(desktop, loginTakeover('l4'), {}, async (ui, c) => {
      await ui.click(ui.button('Open sign-in'));
      assert.equal(ui.doc.querySelector('.error-notice-copy span')?.textContent, 'Could not open the browser page.');
      assert.deepEqual(ui.rows(), ['Cancel', 'Open sign-in']);
      assert.equal(ui.button('Open sign-in').disabled, false, 'and can be tried again');
      assert.deepEqual([desktop.reveals, c.decisions], [[], []]);
    });
  }
});

test('a paired phone opens the PC’s page in its remote browser view, which can finish the sign-in', async () => {
  const { browserTakeoverRequest } = await import('./browser-takeover-input.ts');
  const phone = loginPhone();
  const favicon = 'data:image/png;base64,iVBORw0KGgo=';
  const approval = loginTakeover('l5', { surfaceSessionId: 'sess-parent' });
  Object.assign(approval.takeover, { tab: 'p3', favicon });
  await withCard(phone, approval, { hostSessionId: 'sess-parent' }, async (ui) => {
    assert.deepEqual(browserTakeoverRequest('sess-login', 'p3:4'), { id: 'l5', viewer: 'sess-parent', favicon });
    await ui.click(ui.button('Open sign-in'));
    assert.deepEqual(phone.shown, [['sess-login', 'p3']]);
    assert.deepEqual(phone.reveals, ['sess-parent']);
    assert.deepEqual(ui.rows(), ['Cancel', 'Open again', 'Done']);
  });
  assert.equal(browserTakeoverRequest('sess-login', 'p3:4'), null, 'the hold ends with the card');
});

test('a phone whose connection cannot show the page says to finish on the PC, with the Done it names', async () => {
  const phone = loginPhone();
  phone.api.remoteBrowserSessionTabs = false;
  const approval = loginTakeover('l5b');
  approval.takeover.tab = 'p3';
  await withCard(phone, approval, { hostSessionId: 'sess-login' }, async (ui, c) => {
    await ui.click(ui.button('Open sign-in'));
    assert.match(ui.doc.querySelector('.error-notice').textContent, /Complete this step on your PC, then press Done\./);
    assert.deepEqual(ui.rows(), ['Cancel', 'Open again', 'Done']);
    await ui.click(ui.button('Done'));
    assert.deepEqual(c.decisions, [{ approved: true, response: 'done' }]);
  });
});

test('a client that cannot show the page says where to sign in and can only cancel, or finish once it is open', async () => {
  // A server window as its own gates make it (no page of this PC's), then an old phone page.
  const { withServerGates } = await import('./core-direct/server-gates.ts');
  const serverWindow = () => {
    const desktop = loginDesktop();
    desktop.api = { ...withServerGates(desktop.api), connection: { kind: 'ssh' } };
    return desktop;
  };
  const step = { surface: 'browser', instructions: 'Solve the CAPTCHA', tab: 'p3' };
  await withCard(serverWindow(), loginTakeover('l6c', { takeover: step }), { hostSessionId: 'sess-login' }, (ui) =>
    assert.deepEqual(ui.rows(), ['Cancel', 'Done'], 'any other step: neither Open nor the import')
  );
  const ssh = serverWindow();
  await withCard(ssh, loginTakeover('l6'), {}, async (ui, c) => {
    assert.equal(ui.title(), 'Sign in on your PC');
    assert.deepEqual(ui.rows(), ['Cancel']);
    await ssh.mirror({ 'sess-login': { id: 'l6', opened: true } });
    assert.deepEqual(ui.rows(), ['Cancel', 'Done']);
    await ui.click(ui.button('Cancel'));
    assert.deepEqual(c.decisions, [{ approved: false }], 'Cancel settles the takeover from here');
  });
  await withCard({ api: {} }, loginTakeover('l6b'), {}, async (ui) => {
    assert.equal(ui.title(), 'Sign in on your PC');
    assert.deepEqual(ui.rows(), ['Cancel']);
  });
  // No importer on this host: a refusal offers none and names none.
  const plain = loginDesktop({ held: { 'sess-login': { id: 'l7', opened: true, refusedProvider: 'Google' } } });
  delete plain.api.browserProfileImportSources;
  await withCard(plain, loginTakeover('l7'), { hostSessionId: 'sess-login' }, async (ui) => {
    assert.deepEqual(ui.rows(), ['Cancel', 'Open again']);
    assert.deepEqual(tones(ui), [undefined, 'primary']);
    assert.equal(line(ui), 'accounts.example.com');
  });
});

test("a core sign-in's card asks for its page by the session and card id the core's request carries", async () => {
  const { desktopSessionState } = await import('../../../../packages/protocol-client/src/index.ts');
  const desktop = loginDesktop();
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
  const { toolApproval } = desktopSessionState(fold, [request]);
  await withCard(desktop, toolApproval, { hostSessionId: 'sess_lead' }, async (ui) => {
    await ui.click(ui.button('Open sign-in'));
    assert.deepEqual(desktop.calls, [['sess_lead', 'itm_card7']]);
  });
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

test('페이지 열기 on a secret card goes on as the hand-over: its page opens once, and nothing reads as denied', async () => {
  for (const [client, name] of [
    [loginDesktop, 'PC'],
    [loginPhone, 'phone'],
  ]) {
    const desktop = client();
    if (client === loginDesktop) desktop.api.provideSecretInput = async () => true;
    const ui = await mountDock(desktop, { sessionId: 'sess-login', toolApproval: secretAsk });
    try {
      await ui.click(ui.button('Open page'));
      assert.deepEqual(ui.answers, [['sess-login', 'sec1', { approved: false, response: 'skip', reason: 'self' }]]);
      const told = { id: 'sec1', approved: false, device: 'DESKTOP-7' };
      await ui.show({ sessionId: 'sess-login', toolApproval: null, toolApprovalResult: told });
      await ui.show({ sessionId: 'sess-login', toolApproval: opened('t1'), toolApprovalResult: told });
      assert.deepEqual(ui.rows(), ['Cancel', 'Open again', 'Done'], name);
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

test('페이지 열기 that came to nothing opens no page later: refused, failed, its turn stopped, or something else shown meanwhile', async () => {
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
      await ui.click(ui.button('Open page'));
      assert.equal(ui.answers.length, 1, name);
      for (const snapshot of between) await ui.show(snapshot);
      await ui.show({ sessionId: 'sess-login', toolApproval: next });
      await settle();
      assert.deepEqual(ui.rows(), ['Cancel', 'Open again', 'Done'], name);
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
  const { desktopSessionState } = await import('../../../../packages/protocol-client/src/index.ts');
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
    assert.deepEqual(ui.rows(), ['Cancel', 'Open again', 'Done']);
    await desktop.load(page, 'https://accounts.google.com/v3/signin/rejected?rrk=46');
    assert.equal(ui.title(), 'Google blocked sign-in');
    await ui.show(snapshot(asks), 'reloaded');
    assert.deepEqual([ui.title(), ui.rows()], ['Google blocked sign-in', ['Cancel', 'Open again', 'Import']]);
    await desktop.imported();
    assert.deepEqual(ui.rows(), ['Cancel', 'Open again', 'Done'], 'the page is back at its address');
    await desktop.closePage(page);
    assert.equal(line(ui), 'This tab is no longer open');
    await ui.click(ui.button('Open again'));
    assert.equal(line(ui), 'accounts.example.com');
    assert.deepEqual(desktop.shown.at(-1), ['sess-login', 'p3'], 'opened again under its own id');
    await ui.click(ui.button('Done'));
    assert.deepEqual(ui.answers, [['sess-login', 'itm_4', { approved: true, response: 'done' }]]);
    await desktop.end(4, true);
    await ui.show(snapshot(asks.slice(1)), 'reloaded');
    assert.deepEqual(ui.rows(), ['Cancel', 'Open sign-in']);
    await ui.click(ui.button('Open sign-in'));
    assert.deepEqual(desktop.calls.at(-1), ['sess-login', 'itm_9']);
    assert.deepEqual(desktop.shown.at(-1), ['sess-login', 'p4']);
    assert.deepEqual(ui.rows(), ['Cancel', 'Open again', 'Done'], 'the one that waited is the PC’s current one now');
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

test('over the PC’s own hand-over: 페이지 열기 on a secret card opens the page of the takeover that follows, once', async () => {
  const { desktopSessionState } = await import('../../../../packages/protocol-client/src/index.ts');
  const desktop = await hostedDesktop();
  desktop.api.provideSecretInput = async () => true;
  desktop.addPage('sess-login', 'p3', 'https://accounts.example.com/login');
  const ui = await mountDock(desktop, { sessionId: 'sess-login', toolApproval: secretAsk });
  try {
    await ui.click(ui.button('Open page'));
    await ui.show({ sessionId: 'sess-login', toolApproval: null });
    const ask = signInRequest(1, 'p3', { opened: true, instructions: '' });
    await desktop.ask(ask);
    await ui.show({ ...desktopSessionState(coreFold, [ask]), sessionId: 'sess-login' });
    await settle();
    assert.deepEqual([desktop.calls, desktop.shown], [[['sess-login', 'itm_1']], [['sess-login', 'p3']]]);
    assert.deepEqual(ui.rows(), ['Cancel', 'Open again', 'Done']);
    assert.equal(ui.doc.querySelector('.error-notice'), null);
  } finally {
    await ui.done();
  }
});

test('over the PC’s own hand-over: a page merely in view leaves the saved accounts, with 완료 for 페이지 열기; an input in it or opening it is the open state', async () => {
  const { desktopSessionState } = await import('../../../../packages/protocol-client/src/index.ts');
  const saved = { fillId: 'secret_f1-0123456789', accounts: [{ id: 'c1', label: 'd•••m' }] };
  const ask = signInRequest(4, 'p3', saved);
  const snapshot = { ...desktopSessionState(coreFold, [ask]), sessionId: 'sess-login' };
  const inView = async (check) => {
    const desktop = await hostedDesktop();
    const fills = [];
    desktop.api.browserCredentialFill = async (...args) => {
      fills.push(args);
      return { usernameFilled: true, passwordFilled: true };
    };
    const page = desktop.addPage('sess-login', 'p3', 'https://accounts.example.com/login');
    await desktop.look(page);
    await desktop.ask(ask);
    const ui = await mountDock(desktop, snapshot);
    try {
      assert.equal(step(ui), 'accounts');
      assert.deepEqual(ui.rows(), ['Cancel', 'Done', 'Log in']);
      assert.deepEqual(tones(ui), [undefined, undefined, 'primary']);
      await check({ ui, desktop, page, fills });
    } finally {
      await ui.done();
    }
  };
  const byHand = (ui) => act(async () => [...ui.doc.querySelectorAll('.approval-account input')].at(-1).click());
  const isOpen = (ui) => {
    assert.equal(step(ui), 'open');
    assert.deepEqual(ui.rows(), ['Cancel', 'Open again', 'Done']);
  };

  await inView(async ({ ui, fills }) => {
    await ui.click(ui.button('Log in'));
    assert.deepEqual(fills, [['sess-login', 'c1', saved.fillId]]);
    assert.deepEqual(ui.answers, [
      ['sess-login', 'itm_4', { approved: true, response: 'done', reason: 'saved_login' }],
    ]);
  });
  await inView(async ({ ui, desktop }) => {
    await byHand(ui);
    assert.deepEqual(ui.rows(), ['Cancel', 'Done']);
    assert.deepEqual(tones(ui), [undefined, 'primary']);
    await ui.click(ui.button('Done'));
    assert.deepEqual(ui.answers, [['sess-login', 'itm_4', { approved: true, response: 'done' }]]);
    assert.deepEqual(desktop.calls, []);
  });
  await inView(async ({ ui, desktop, page }) => {
    await desktop.actIn(page);
    isOpen(ui);
    await desktop.look(page, false);
    isOpen(ui);
  });
  await inView(async ({ ui, desktop, page }) => {
    await desktop.look(page, false);
    assert.deepEqual(ui.rows(), ['Cancel', 'Open page', 'Log in'], 'out of view: there is a page to open again');
    await byHand(ui);
    assert.deepEqual(ui.rows(), ['Cancel', 'Open sign-in']);
    await ui.click(ui.button('Open sign-in'));
    assert.deepEqual(desktop.calls, [['sess-login', 'itm_4']]);
    isOpen(ui);
    await ui.show(snapshot, 'reloaded');
    isOpen(ui);
  });
});

test('a page merely in view is the open state where no saved account is offered: none saved, or a phone', async () => {
  const held = { 'sess-login': { id: 'v1', opened: true, inView: true } };
  const approval = loginTakeover('v1');
  const saved = { ...approval.takeover, fillId: 'f1', accounts: [{ id: 'c1', label: 'd•••m' }] };
  for (const [client, request] of [
    [loginDesktop({ held }), approval],
    [loginPhone({ held }), { ...approval, takeover: saved }],
  ]) {
    client.api.browserCredentialFill = async () => assert.fail('nothing is filled');
    await withCard(client, request, { hostSessionId: 'sess-login' }, (ui) =>
      assert.deepEqual(ui.rows(), ['Cancel', 'Open again', 'Done'])
    );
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
    assert.deepEqual(ui.rows(), ['Cancel', 'Open again', 'Done'], 'the state, without the page');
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
  const { desktopSessionState } = await import('../../../../packages/protocol-client/src/index.ts');
  const ask = (id, order) => {
    const approval = loginTakeover(id);
    const { takeover } = approval;
    const params = { kind: 'takeover', takeover, threadId: 'sess-login', turnId: 'r1', order, card: approval };
    return { id: order, method: 'item/tool/requestApproval', params };
  };
  const fold = { sessionId: 'sess-login', items: [], fields: {}, live: null, structureRevision: 0 };
  const desktop = loginDesktop();
  const both = desktopSessionState(fold, [ask('second', 9), ask('first', 4)]);
  const ui = await mountDock(desktop, { ...both, sessionId: 'sess-login' });
  try {
    assert.equal(ui.doc.querySelectorAll('.approval-prompt').length, 1);
    assert.equal(ui.doc.querySelector('.approval-queue').textContent, '1/2');
    await ui.click(ui.button('Open sign-in'));
    assert.deepEqual(desktop.calls, [['sess-login', 'first']]);
    await ui.show({ ...desktopSessionState(fold, [ask('second', 9)]), sessionId: 'sess-login' });
    assert.deepEqual(ui.rows(), ['Cancel', 'Open sign-in'], 'the next starts from its own state');
    assert.equal(ui.doc.querySelector('.approval-queue').textContent, '');
  } finally {
    await ui.done();
  }
});
