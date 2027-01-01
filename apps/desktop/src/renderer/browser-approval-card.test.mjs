import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

// react-dom decides at import time whether a DOM exists, so the globals come first.
const dom = new JSDOM(
  '<!doctype html><section class="conversation"><div id="host"></div><div id="chat"></div></section>',
  {
    url: 'https://mixdog.test/',
  }
);
dom.window.Element.prototype.scrollIntoView = () => {};
// jsdom's hasFocus() is false with nothing focused; a real focused window is true.
dom.window.document.hasFocus = () => true;
for (const key of [
  'window',
  'document',
  'HTMLElement',
  'HTMLInputElement',
  'HTMLTextAreaElement',
  'Element',
  'Node',
  'navigator',
]) {
  Object.defineProperty(globalThis, key, {
    configurable: true,
    value: dom.window[key],
  });
}
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { BrowserApprovalHost, BrowserApprovalCard, useBrowserApprovals } = await import('./BrowserApprovalHost.tsx');
const { useConversationApprovals } = await import('./use-conversation-approvals.tsx');
const { onBrowserPageRevealRequested } = await import('./browser-page-request.ts');
const { browserApprovalSessionIds } = await import('./browser-approval-marks.ts');
const { sessionAttentionIndex, sessionAttentionOf } = await import('./session-attention-index.ts');

// A card takes no key for 400 ms after it appears or after any decision, timed by Date.now(): stepping the clock
// past that is waiting it out.
let clockSkew = 0;
const realNow = Date.now;
Date.now = () => realNow() + clockSkew;
const settle = () =>
  act(async () => {
    clockSkew += 450;
  });
const doc = dom.window.document;
// A pointer click (detail 1); keyboard activation clicks with detail 0.
const click = (node, detail = 1) =>
  act(async () => node.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, detail })));
const key = (name, target = doc.activeElement || doc.body) =>
  act(async () =>
    target.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true }))
  );
const labels = (root) =>
  [...root.querySelectorAll('.approval-buttons .approval-button-label')].map((label) => label.textContent);
const button = (root, text) =>
  [...root.querySelectorAll('.approval-prompt button')].find((node) => node.textContent.startsWith(text));

function desktop() {
  let listener = null;
  const decisions = [];
  dom.window.mixdogDesktop = {
    onBrowserApproval: (next) => {
      listener = next;
      return () => {};
    },
    browserApprovalDecide: async (id, decision, reason, sendText) => {
      decisions.push([id, decision, reason, ...(sendText === undefined ? [] : [sendText])]);
    },
  };
  return { send: (prompt) => act(async () => listener(prompt)), decisions };
}

const prompt = (extra = {}) => ({
  id: 'b1',
  action: 'click',
  url: 'https://staging.example/signup',
  sessionId: 'sess_sub',
  surfaceSessionId: 'sess_home_marketer',
  agentId: 'marketer',
  requester: 'Marketer › Worker',
  target: 'button "Create account"',
  paths: [],
  remember: { kinds: ['submit'], session: true },
  ...extra,
});

/** The docked card of one chat, as use-conversation-approvals mounts it. */
function Dock({ sessionId }) {
  const prompts = useBrowserApprovals(sessionId);
  if (!prompts[0]) return null;
  const queueLabel = prompts.length > 1 ? `1/${prompts.length}` : undefined;
  return React.createElement(BrowserApprovalCard, { prompt: prompts[0], queueLabel });
}

test('a browser approval docks in its top-level chat; with no such chat open it floats nowhere and marks its session', async () => {
  const api = desktop();
  const host = createRoot(doc.getElementById('host'));
  const chat = createRoot(doc.getElementById('chat'));
  await act(async () => host.render(React.createElement(BrowserApprovalHost)));
  await act(async () => chat.render(React.createElement(Dock, { sessionId: 'sess_home_marketer' })));
  try {
    await api.send(prompt());
    const docked = doc.getElementById('chat');
    assert.equal(doc.querySelector('#host .approval-prompt'), null, 'claimed: nothing floats');
    assert.equal(docked.querySelector('.approval-title').textContent, 'Submit this form?');
    assert.equal(docked.querySelector('.approval-asker').textContent, 'Marketer › Worker');
    assert.ok(docked.querySelector('.approval-link'), 'the asking session is one click away');
    // The body names the site and the page's whole address; the click is a line of it.
    assert.equal(docked.querySelector('.approval-where-name').textContent, 'staging.example');
    assert.equal(docked.querySelector('.approval-where-address').textContent, 'staging.example/signup');
    assert.match(docked.querySelector('.approval-body').textContent, /Create account/);
    assert.deepEqual(labels(docked), ['Deny', 'Always allow', 'Allow just once']);
    // No text lines under the card: what "Always allow" changes is its tooltip.
    assert.equal(docked.querySelector('.approval-note, .approval-scope, .approval-reason'), null);
    assert.equal(
      button(docked, 'Always allow').title,
      "With Always allow, Marketer › Worker's Submit a form in the browser won't ask again"
    );
    assert.equal(button(docked, 'Allow just once').title, 'Allow just once');
    await api.send(prompt({ id: 'b2' }));
    assert.equal(docked.querySelector('.approval-queue').textContent, '1/2');
    await api.send({ id: 'b1', closed: true });
    assert.equal(docked.querySelector('.approval-queue').textContent, '');
    // Another chat's approval: no open chat docks it, and nothing floats.
    await api.send(prompt({ id: 'b3', surfaceSessionId: 'sess_other', sessionId: 'sess_other' }));
    assert.equal(doc.getElementById('host').querySelector('*'), null, 'nothing floats');
    assert.equal(doc.querySelectorAll('#chat .approval-prompt').length, 1, 'the open chat docks only its own card');
    // It only marks its session, until that chat opens and docks it.
    assert.ok(browserApprovalSessionIds().has('sess_other'));
    const index = sessionAttentionIndex([], new Set(), browserApprovalSessionIds());
    assert.equal(sessionAttentionOf(index, 'sess_other'), 'needs-you', 'the session list marks it');
    assert.equal(sessionAttentionOf(index, 'sess_unrelated'), '');
    // Closing the open chat releases its card: still nothing floats.
    await act(async () => chat.unmount());
    assert.equal(doc.querySelector('.approval-prompt'), null, 'released, not floated');
    assert.ok(browserApprovalSessionIds().has('sess_home_marketer'), 'both sessions stay marked');
    await api.send({ id: 'b2', closed: true });
    await api.send({ id: 'b3', closed: true });
    assert.equal(browserApprovalSessionIds().size, 0, 'answered prompts clear the marks');
  } finally {
    await act(async () => host.unmount());
  }
});

test('a prompt waits for the person: no timer drops it, no countdown', async (t) => {
  const api = desktop();
  const host = createRoot(doc.getElementById('host'));
  const chat = createRoot(doc.getElementById('chat'));
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: Date.now() });
  await act(async () => host.render(React.createElement(BrowserApprovalHost)));
  await act(async () => chat.render(React.createElement(Dock, { sessionId: 'nowhere' })));
  try {
    await api.send(prompt({ id: 'n1', surfaceSessionId: 'nowhere' }));
    const root = doc.getElementById('chat');
    assert.ok(root.querySelector('.approval-prompt'), 'the card shows');
    await act(async () => t.mock.timers.tick(31_000));
    await act(async () => t.mock.timers.tick(5 * 60_000));
    assert.ok(root.querySelector('.approval-prompt'), 'still waiting after the old 30 s window');
    assert.equal(root.querySelector('.approval-corner'), null, 'no countdown');
    assert.deepEqual(api.decisions, []);
    await api.send({ id: 'n1', closed: true });
    assert.equal(root.querySelector('.approval-prompt'), null);
  } finally {
    t.mock.timers.reset();
    await act(async () => chat.unmount());
    await act(async () => host.unmount());
  }
});

test('one click on deny sends the denial with no reason; Enter allows once', async () => {
  const api = desktop();
  const host = createRoot(doc.getElementById('host'));
  const chat = createRoot(doc.getElementById('chat'));
  await act(async () => host.render(React.createElement(BrowserApprovalHost)));
  await act(async () => chat.render(React.createElement(Dock, { sessionId: 'nowhere' })));
  try {
    await api.send(prompt({ id: 'c1', surfaceSessionId: 'nowhere' }));
    const root = doc.getElementById('chat');
    await click(button(root, 'Deny'));
    assert.equal(root.querySelector('.approval-deny'), null, 'no reason screen');
    assert.deepEqual(api.decisions, [['c1', 'deny', undefined]]);
    await api.send(prompt({ id: 'c2', surfaceSessionId: 'nowhere' }));
    await settle();
    const outside = doc.createElement('button');
    doc.body.append(outside);
    outside.focus();
    await key('Enter', outside);
    outside.remove();
    assert.deepEqual(
      api.decisions.at(-1),
      ['c1', 'deny', undefined],
      'Enter with focus outside the conversation does nothing'
    );
    const section = root.querySelector('.approval-prompt');
    section.focus();
    await settle();
    await key('Enter', section);
    assert.deepEqual(api.decisions.at(-1), ['c2', 'once', undefined]);
  } finally {
    await act(async () => chat.unmount());
    await act(async () => host.unmount());
  }
});

test('a pane Enter that answers one browser card restarts the settle of another mounted card', async () => {
  const api = desktop();
  const second = doc.createElement('section');
  second.className = 'conversation';
  second.innerHTML = '<div id="chat2" class="pane-leaf"></div>';
  doc.body.append(second);
  // Each card sits in its own pane (a pane owns its own Enter).
  doc.getElementById('chat').classList.add('pane-leaf');
  const host = createRoot(doc.getElementById('host'));
  const chatA = createRoot(doc.getElementById('chat'));
  const chatB = createRoot(doc.getElementById('chat2'));
  await act(async () => host.render(React.createElement(BrowserApprovalHost)));
  await act(async () => chatA.render(React.createElement(Dock, { sessionId: 'paneA' })));
  await act(async () => chatB.render(React.createElement(Dock, { sessionId: 'paneB' })));
  try {
    await api.send(prompt({ id: 'pa', surfaceSessionId: 'paneA' }));
    await api.send(prompt({ id: 'pb', surfaceSessionId: 'paneB' }));
    await settle();
    const cardA = doc.querySelector('#chat .approval-prompt');
    const cardB = doc.querySelector('#chat2 .approval-prompt');
    cardA.focus();
    await key('Enter', cardA);
    assert.deepEqual(api.decisions, [['pa', 'once', undefined]], 'Enter answers the first card');
    cardB.focus();
    await key('Enter', cardB);
    assert.deepEqual(api.decisions, [['pa', 'once', undefined]], 'the other card is still settling');
    await settle();
    cardB.focus();
    await key('Enter', cardB);
    assert.deepEqual(api.decisions.at(-1), ['pb', 'once', undefined], 'it answers once it has settled');
  } finally {
    await act(async () => chatB.unmount());
    await act(async () => chatA.unmount());
    await act(async () => host.unmount());
    doc.getElementById('chat').classList.remove('pane-leaf');
    second.remove();
  }
});

async function mountUnconfirmedUpload() {
  const api = desktop();
  const host = createRoot(doc.getElementById('host'));
  const chat = createRoot(doc.getElementById('chat'));
  await act(async () => host.render(React.createElement(BrowserApprovalHost)));
  await act(async () => chat.render(React.createElement(Dock, { sessionId: 'nowhere' })));
  await api.send(
    prompt({
      id: 'r1',
      surfaceSessionId: 'nowhere',
      action: 'upload',
      origin: 'https://forms.example',
      receiverOrigin: '',
      files: [{ name: 'tax.pdf', path: 'C:\\Users\\me\\tax.pdf', size: 860 * 1024, outside: true }],
      remember: null,
    })
  );
  return {
    api,
    root: doc.getElementById('chat'),
    unmount: async () => {
      await act(async () => chat.unmount());
      await act(async () => host.unmount());
    },
  };
}

test('an unconfirmed receiver or an outside file: focus on 거부; the allow says why in its tooltip', async () => {
  const { root, unmount } = await mountUnconfirmedUpload();
  try {
    assert.equal(root.querySelector('.approval-title').textContent, 'Upload these files?');
    // Not rememberable: no 항상 허용; the allow says it is asked every time.
    assert.deepEqual(labels(root), ['Deny', 'Allow just once']);
    assert.equal(doc.activeElement, button(root, 'Deny'));
    assert.equal(button(root, 'Allow just once').getAttribute('aria-keyshortcuts'), null, 'no Enter shortcut');
    // The click-only note is the allow's tooltip and its (visually hidden)
    // accessible description; no note line, and the once-only reason is gone.
    const risk =
      'This is not confirmed, so allowing takes a click; Enter does not allow. This action is asked every time.';
    const allowOnce = button(root, 'Allow just once');
    assert.equal(allowOnce.title, risk);
    const described = doc.getElementById(allowOnce.getAttribute('aria-describedby'));
    assert.equal(described.textContent, risk);
    assert.ok(described.hidden || described.classList.contains('sr-only'), 'visually hidden');
    assert.equal(root.querySelector('.approval-note, .approval-scope, .approval-reason'), null);
    assert.doesNotMatch(root.querySelector('.approval-prompt').textContent, /bot's own chat/);
    assert.ok(root.querySelector('.approval-target[data-warn]'));
    assert.match(root.querySelector('.approval-tag').textContent, /Outside the project/);
  } finally {
    await unmount();
  }
});

test('an unconfirmed receiver or an outside file: Enter and Space never allow, only a click does', async () => {
  const { api, root, unmount } = await mountUnconfirmedUpload();
  try {
    await settle();
    doc.activeElement?.blur();
    await key('Enter', doc.body);
    assert.deepEqual(api.decisions, [], 'Enter does not allow');
    const allow = button(root, 'Allow just once');
    allow.focus();
    // Enter and Space on the focused allow are cancelled: no click is made.
    for (const [type, name] of [
      ['keydown', 'Enter'],
      ['keydown', ' '],
      ['keyup', ' '],
    ]) {
      let kept = true;
      act(() => {
        kept = allow.dispatchEvent(new dom.window.KeyboardEvent(type, { key: name, bubbles: true, cancelable: true }));
      });
      assert.equal(kept, false, `${type} ${JSON.stringify(name)} on the focused allow is cancelled`);
    }
    assert.deepEqual(api.decisions, [], 'Space on the focused allow does not allow');
    await act(async () => allow.click());
    assert.deepEqual(api.decisions, [['r1', 'once', undefined]], 'a click with no key before it does');
  } finally {
    await unmount();
  }
});

test('a failed "always allow" save is told as a toast', async () => {
  const api = desktop();
  const toasts = [];
  const onToast = (event) => toasts.push(event.detail);
  dom.window.addEventListener('mixdog:desktop-toast', onToast);
  const host = createRoot(doc.getElementById('host'));
  await act(async () => host.render(React.createElement(BrowserApprovalHost)));
  try {
    await api.send({ id: 'x', saveFailed: true });
    assert.equal(toasts.length, 1);
  } finally {
    dom.window.removeEventListener('mixdog:desktop-toast', onToast);
    await act(async () => host.unmount());
  }
});

/** A conversation as Conversation.tsx calls the hook; a read-only view docks nothing. */
function ConversationApprovals({ sessionId, docked }) {
  const route = React.useRef(sessionId);
  const approvals = useConversationApprovals({ sessionId, items: [] }, route, { docked });
  return docked ? approvals.approvalDock : null;
}

/** A chat's dock over the snapshot its runtime publishes. */
function SnapshotDock({ snapshot }) {
  const route = React.useRef(snapshot.sessionId);
  return useConversationApprovals(snapshot, route).approvalDock;
}

test('the sessions a chat handed work to dock there one at a time; 1/N counts every request waiting for the dock', async () => {
  const api = desktop();
  const resolved = [];
  dom.window.mixdogDesktop.resolveToolApprovalForSession = async (...args) => {
    resolved.push(args);
    return true;
  };
  const HOME = 'sess_home_marketer';
  const handed = (id, sessionId, title) => ({
    id,
    name: 'shell',
    kind: 'approval',
    agentId: 'lead',
    args: { command: 'npm test' },
    remember: ['once'],
    chain: [],
    sessionId,
    surfaceSessionId: HOME,
    handoff: { title },
  });
  const host = createRoot(doc.getElementById('host'));
  const chat = createRoot(doc.getElementById('chat'));
  const render = (snapshot) => act(async () => chat.render(React.createElement(SnapshotDock, { snapshot })));
  await act(async () => host.render(React.createElement(BrowserApprovalHost)));
  const docked = doc.getElementById('chat');
  const queue = () => docked.querySelector('.approval-queue').textContent;
  const target = () => docked.querySelector('.approval-asker[data-session]')?.textContent;
  try {
    // Two task sessions wait: the first shows, the second waits behind it.
    await render({
      sessionId: HOME,
      items: [],
      toolApproval: handed('a1', 'sess_task_a', 'Fix login'),
      toolApprovalsWaiting: 1,
    });
    assert.equal(queue(), '1/2');
    assert.equal(target(), 'Fix login');
    assert.ok(docked.querySelector('.approval-link'), 'its session is one click away');
    // A browser prompt for this chat counts too.
    await api.send(prompt({ id: 'bh1', surfaceSessionId: HOME }));
    assert.equal(queue(), '1/3');
    await api.send({ id: 'bh1', closed: true });
    // Allowed here: the answer goes to this chat's queue, which settles the task's own.
    await click(docked.querySelector('.approval-button[data-tone="primary"]'));
    assert.deepEqual(
      resolved.map(([sessionId, approvalId, decision]) => [sessionId, approvalId, decision.approved]),
      [[HOME, 'a1', true]]
    );
    // The next one in the same place.
    await render({
      sessionId: HOME,
      items: [],
      toolApproval: handed('a2', 'sess_task_b', 'Bump deps'),
      toolApprovalsWaiting: 0,
    });
    assert.equal(queue(), '1/1');
    assert.equal(target(), 'Bump deps');
    // The chat's own lone request keeps its plain card.
    await render({
      sessionId: HOME,
      items: [],
      toolApproval: { ...handed('a3', HOME, ''), handoff: undefined, surfaceSessionId: undefined },
      toolApprovalsWaiting: 0,
    });
    assert.equal(queue(), '');
    assert.equal(target(), undefined);
  } finally {
    await act(async () => chat.unmount());
    await act(async () => host.unmount());
  }
});

test('on a paired device the remote shim delivers pending browser approvals as real cards, answers always-allow over the protocol client, and clears card and badge on resolution', async () => {
  const { createRemoteShimContext } = await import('./remote-shim-state.ts');
  const { createRemoteApi } = await import('./remote-shim-api.ts');
  const { adapter: browserAdapter } = await import('./remote-protocol-browser.ts');
  const savedGlobals = [
    ['localStorage', Object.getOwnPropertyDescriptor(globalThis, 'localStorage')],
    ['location', Object.getOwnPropertyDescriptor(globalThis, 'location')],
  ];
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: { getItem: () => null, setItem() {}, removeItem() {} },
  });
  Object.defineProperty(globalThis, 'location', {
    configurable: true,
    value: { origin: 'https://relay.test', pathname: '/', href: 'https://relay.test/' },
  });
  const sections = new Map([['browserApprovalSessions', ['sess_home_marketer']]]);
  const storeListeners = new Set();
  const eventListeners = new Set();
  const responses = [];
  const pending = [
    {
      id: '19704',
      method: 'item/browser/requestApproval',
      params: {
        threadId: 'sess_home_marketer',
        surfaceThreadId: 'sess_home_marketer',
        action: 'submit',
        request: {
          action: 'submit',
          url: 'https://indiehustles.com/submit',
          pageTitle: 'IndieHustles',
          requester: '마케터',
          target: 'Submit product',
          steps: [{ verb: 'click', label: 'Submit product', fallback: 'control', submit: true }],
          remember: { kinds: ['submit'], session: true },
        },
      },
    },
  ];
  const fakeClient = {
    pendingServerRequests: () => pending,
    respond: (id, answer) => {
      responses.push({ id, answer });
    },
    on: (listener) => {
      eventListeners.add(listener);
      return () => eventListeners.delete(listener);
    },
    store: {
      appFeed: () => ({ id: 'app', epoch: 'e1', seq: 1 }),
      section: (_section, key) => (sections.has(key) ? { value: sections.get(key) } : undefined),
      subscribe: (listener) => {
        storeListeners.add(listener);
        return () => storeListeners.delete(listener);
      },
      appLive: () => true,
    },
  };
  const emitEvent = (event) => {
    for (const listener of [...eventListeners]) listener(event);
  };
  const setMarks = (ids) => {
    sections.set('browserApprovalSessions', ids);
    for (const listener of [...storeListeners])
      listener({ type: 'section', section: 'hostState', key: 'browserApprovalSessions' });
  };
  const ctx = createRemoteShimContext();
  Object.assign(ctx, {
    phone: { start: () => Promise.resolve(), synced: () => Promise.resolve() },
    fanOut: (listeners, value) => {
      for (const listener of [...listeners]) listener(value);
    },
    connect: () => Promise.resolve(),
    call: () => Promise.resolve(),
    fire: () => {},
    laneSubscription: () => () => {},
  });
  const detach = browserAdapter.install({
    ctx,
    client: () => fakeClient,
    declareLane() {},
    onClient: (wire) => {
      wire(fakeClient);
      return () => {};
    },
  });
  dom.window.mixdogDesktop = createRemoteApi(ctx);
  const host = createRoot(doc.getElementById('host'));
  const chat = createRoot(doc.getElementById('chat'));
  await act(async () => host.render(React.createElement(BrowserApprovalHost)));
  await act(async () =>
    chat.render(React.createElement(ConversationApprovals, { sessionId: 'sess_home_marketer', docked: true }))
  );
  try {
    const attention = (id) => sessionAttentionOf(sessionAttentionIndex([], new Set(), browserApprovalSessionIds()), id);
    const docked = doc.getElementById('chat');
    // 1. Approval already pending before attach shows the real BrowserApprovalCard and attention badge.
    assert.equal(attention('sess_home_marketer'), 'needs-you');
    assert.ok(docked.querySelector('.approval-prompt'), 'real browser approval card renders on the phone');
    assert.equal(docked.querySelector('.approval-title').textContent, 'Submit this form?');
    assert.equal(docked.querySelector('.approval-where-name').textContent, 'IndieHustles');
    assert.equal(docked.querySelector('.approval-where-address').textContent, 'indiehustles.com/submit');
    assert.deepEqual(labels(docked), ['Deny', 'Always allow', 'Allow just once']);

    // 2. Answering Always allow on the phone sends the protocol decision and removes the card.
    await click(button(docked, 'Always allow'));
    assert.deepEqual(responses, [{ id: '19704', answer: { result: { approved: true, remember: 'always' } } }]);
    assert.equal(docked.querySelector('.approval-prompt'), null, 'card closes on answer');
    await act(async () => {
      emitEvent({ type: 'serverRequestResolved', params: { requestId: '19704' } });
      setMarks([]);
    });
    assert.equal(attention('sess_home_marketer'), '', 'badge clears everywhere after resolution');

    // 3. A live approval answered on the PC closes the phone card and clears its badge.
    await act(async () => {
      setMarks(['sess_home_marketer']);
      emitEvent({
        type: 'serverRequest',
        request: {
          id: '19705',
          method: 'item/browser/requestApproval',
          params: {
            threadId: 'sess_home_marketer',
            surfaceThreadId: 'sess_home_marketer',
            action: 'submit',
            request: {
              action: 'submit',
              url: 'https://junkstartups.com/submit',
              pageTitle: 'JunkStartups',
              requester: '마케터',
              target: 'Submit startup',
              remember: { kinds: ['submit'] },
            },
          },
        },
      });
    });
    assert.equal(attention('sess_home_marketer'), 'needs-you');
    assert.equal(docked.querySelector('.approval-where-name').textContent, 'JunkStartups');
    await act(async () => {
      emitEvent({ type: 'serverRequestResolved', params: { requestId: '19705' } });
      setMarks([]);
    });
    assert.equal(docked.querySelector('.approval-prompt'), null, 'PC resolution closes card on phone');
    assert.equal(attention('sess_home_marketer'), '', 'PC resolution clears badge on phone');
  } finally {
    await act(async () => chat.unmount());
    await act(async () => host.unmount());
    detach();
    for (const [key, descriptor] of savedGlobals) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    }
  }
});

test('an approval answered on another device flashes "<action> · Allowed from <device>" above the composer, both ways', async () => {
  const { conversationIslandFlash } = await import('./use-conversation-approvals.tsx');
  const email = { id: 'm1', kind: 'outbound', outbound: { category: 'email' } };
  const fromDesktop = conversationIslandFlash(
    { approval: email, outcome: { approved: true, device: 'DESKTOP-7' } },
    null,
    'Pixel 9'
  );
  assert.match(fromDesktop.key, /^retired:/);
  assert.equal(fromDesktop.text, 'Send an email · Allowed from DESKTOP-7');
  const fromPhone = conversationIslandFlash(
    { approval: email, outcome: { approved: false, device: 'Pixel 9' } },
    null,
    'DESKTOP-7'
  );
  assert.equal(fromPhone.text, 'Send an email · Denied from Pixel 9');
  // Answered on this PC (device ''): the same one line, briefly, without a device.
  const shell = { id: 's1', kind: 'approval', name: 'shell', args: { command: 'ls' } };
  assert.equal(
    conversationIslandFlash({ approval: shell, outcome: { approved: true, device: '' } }, null, 'DESKTOP-7').text,
    'Run a command · Allowed'
  );
  assert.equal(
    conversationIslandFlash({ approval: shell, outcome: { approved: false, device: '' } }, null, null).text,
    'Run a command · Denied'
  );
  // A request that timed out unanswered says so, on any device.
  assert.equal(
    conversationIslandFlash(
      { approval: shell, outcome: { approved: false, device: '', expired: true } },
      null,
      'DESKTOP-7'
    ).text,
    'Run a command · Expired'
  );
});

test('the flash glyph matches the outcome: a deny is never drawn with the allow check', async () => {
  const { conversationIslandFlash } = await import('./use-conversation-approvals.tsx');
  const shell = { id: 's1', kind: 'approval', name: 'shell', args: { command: 'ls' } };
  const glyph = (outcome) => conversationIslandFlash({ approval: shell, outcome }, null, 'DESKTOP-7').icon;
  assert.equal(glyph({ approved: true, device: '' }), 'check');
  assert.equal(glyph({ approved: false, device: '' }), 'close-small');
  assert.equal(glyph({ approved: false, device: 'Pixel 9' }), 'close-small');
  assert.equal(glyph({ approved: false, device: '', expired: true }), 'clock');
});

test('a browser card offers 거부 · 항상 허용 · 이번만 허용; one asked every time has no 항상 허용 and says so, a payment reads as a payment', async () => {
  const api = desktop();
  const host = createRoot(doc.getElementById('host'));
  const chat = createRoot(doc.getElementById('chat'));
  await act(async () => host.render(React.createElement(BrowserApprovalHost)));
  await act(async () => chat.render(React.createElement(Dock, { sessionId: 'sess_home_marketer' })));
  try {
    const docked = doc.getElementById('chat');
    await api.send(prompt({ id: 'n1', remember: { kinds: ['submit'] } }));
    assert.deepEqual(labels(docked), ['Deny', 'Always allow', 'Allow just once']);
    await click(button(docked, 'Always allow'));
    assert.deepEqual(api.decisions, [['n1', 'always', undefined]], '항상 허용 remembers this site');
    await api.send(
      prompt({
        id: 'h1',
        url: 'https://app.hackernoon.com/mobile/draft',
        origin: 'https://app.hackernoon.com',
        receiverOrigin: 'https://api.receiver.example',
        target: 'Title',
        steps: [
          { verb: 'fill', label: 'Title', fallback: 'field', value: 'My Story' },
          { verb: 'fill', label: 'Add Tag…', fallback: 'field', value: 'ai', submit: true },
          { verb: 'scroll', label: '', fallback: 'control', lowRisk: true },
          { verb: 'hover', label: 'Menu', fallback: 'control', lowRisk: true },
          { verb: 'click', label: 'Tab 1', fallback: 'control', lowRisk: true },
          { verb: 'click', label: 'Tab 2', fallback: 'control', lowRisk: true },
          { verb: 'click', label: 'Tab 3', fallback: 'control', lowRisk: true },
          { verb: 'click', label: 'Tab 4', fallback: 'control', lowRisk: true },
        ],
        details:
          '1. fill ref=p17-s670-e93 value="My Story"\n2. fill (submit) selector "input[placeholder=\'Add Tag…\']" value="ai"',
        remember: { kinds: ['submit'], session: true },
      })
    );
    assert.equal(docked.querySelector('.approval-title').textContent, 'Submit this form?');
    assert.equal(docked.querySelector('.approval-where-name').textContent, 'hackernoon.com');
    assert.equal(docked.querySelector('.approval-where-address').textContent, 'app.hackernoon.com/mobile/draft');
    assert.match(docked.querySelector('.approval-body').textContent, /Sends to receiver\.example/);
    // A filled field is its label and value; a submitting step keeps its sentence.
    const rows = [...docked.querySelectorAll('.approval-fields > div')].map((row) =>
      [...row.children].map((cell) => cell.textContent)
    );
    assert.deepEqual(rows[0], ['Title', 'My Story']);
    assert.deepEqual(rows[1], ['Fill Add Tag… = "ai" and submit']);
    assert.deepEqual(rows.at(-1), ['and 2 more']);
    assert.doesNotMatch(docked.querySelector('.approval-body').textContent, /p17-s670-e93/);
    // The raw steps wait behind "Show more".
    const toggle = docked.querySelector('.approval-more');
    assert.equal(toggle.getAttribute('aria-expanded'), 'false');
    await click(toggle);
    assert.match(docked.querySelector('.approval-body .approval-detail').textContent, /ref=p17-s670-e93/);
    await api.send({ id: 'h1', closed: true });
    // Ordinary rememberable action offers Always allow with per-kind hint.
    await api.send(prompt({ id: 'u1', action: 'click', remember: { kinds: ['post'] } }));
    assert.deepEqual(labels(docked), ['Deny', 'Always allow', 'Allow just once']);
    assert.equal(button(docked, 'Always allow').disabled, false);
    assert.equal(
      button(docked, 'Always allow').title,
      "With Always allow, Marketer › Worker's Click a send or post button in the browser won't ask again"
    );
    assert.equal(docked.querySelector('.approval-title').textContent, 'Send or post this?');
    await api.send({ id: 'u1', closed: true });
    // Operator confirm (not a payment): no Always allow, with the real non-payment reason.
    await api.send(prompt({ id: 'c1', action: 'click', remember: null }));
    assert.deepEqual(labels(docked), ['Deny', 'Allow just once']);
    assert.equal(button(docked, 'Allow just once').title, 'This action is asked every time.');
    await api.send({ id: 'c1', closed: true });
    // Certain payment: payment wording, once-only.
    await api.send(prompt({ id: 'p1', remember: null, payment: true }));
    assert.deepEqual(labels(docked), ['Deny', 'Allow just once']);
    assert.match(button(docked, 'Allow just once').title, /A payment is asked every time\.$/);
    assert.equal(docked.querySelector('.approval-title').textContent, 'Make this payment?');
    await api.send({ id: 'p1', closed: true });
    // Rule 8: unknown step verb renders a localized generic line, never raw English action text.
    await api.send(
      prompt({
        id: 'other1',
        steps: [
          { verb: 'other', action: 'weird_custom_verb', label: 'X', fallback: 'control' },
          { verb: 'other', action: 'another_unknown', label: 'Y', fallback: 'control', submit: true },
        ],
      })
    );
    const otherRows = [...docked.querySelectorAll('.approval-fields > div')].map((row) => row.textContent);
    assert.deepEqual(otherRows, ['Browser action', 'Browser action and submit']);
    assert.doesNotMatch(docked.querySelector('.approval-body').textContent, /weird_custom_verb|another_unknown/);
    await api.send({ id: 'other1', closed: true });
  } finally {
    await act(async () => chat.unmount());
    await act(async () => host.unmount());
  }
});

test('a control is named without the marks that only keep its name in order; the address and the picture open the asking page', async () => {
  const api = desktop();
  const opened = [];
  const stop = onBrowserPageRevealRequested((request) => opened.push(request.sessionId));
  const host = createRoot(doc.getElementById('host'));
  const chat = createRoot(doc.getElementById('chat'));
  await act(async () => host.render(React.createElement(BrowserApprovalHost)));
  await act(async () => chat.render(React.createElement(Dock, { sessionId: 'sess_home_marketer' })));
  try {
    const docked = doc.getElementById('chat');
    const clicks = (label) => ({ verb: 'click', label, fallback: 'button' });
    const steps = [clicks('Send \u202a(Ctrl-Enter)\u202c'), clicks('Pay \u202emoc.knab\u202c')];
    const snapshot = { dataUrl: 'data:image/jpeg;base64,/9j/4AAQ', width: 640, height: 360 };
    await api.send(prompt({ id: 'm1', steps, snapshot }));
    assert.deepEqual(
      [...docked.querySelectorAll('.approval-fields > div')].map((row) => row.textContent),
      ['Click "Send (Ctrl-Enter)"', 'Click "Pay \\u{202E}moc.knab\\u{202C}"'],
      'one that turns the words is spelled out'
    );
    assert.deepEqual(labels(docked), ['Deny', 'Always allow', 'Allow just once'], 'none of the answers');
    await click(docked.querySelector('button.approval-where'));
    await click(docked.querySelector('.approval-page-snapshot'));
    assert.deepEqual(opened, ['sess_home_marketer', 'sess_home_marketer']);
    assert.equal(doc.querySelector('dialog.image-lightbox'), null);
    assert.deepEqual(api.decisions, [], 'and answers nothing');
    await api.send({ id: 'm1', closed: true });
  } finally {
    stop();
    await act(async () => chat.unmount());
    await act(async () => host.unmount());
  }
});

test('payment cards focus Deny first and never allow on Enter, while non-payment cards keep normal focus and Always allow', async () => {
  const api = desktop();
  const host = createRoot(doc.getElementById('host'));
  const chat = createRoot(doc.getElementById('chat'));
  await act(async () => host.render(React.createElement(BrowserApprovalHost)));
  await act(async () => chat.render(React.createElement(Dock, { sessionId: 'sess_home_marketer' })));
  try {
    const docked = doc.getElementById('chat');
    api.decisions.length = 0;
    await api.send(prompt({ id: 'pay-certain', payment: true, remember: null }));
    assert.equal(doc.activeElement, button(docked, 'Deny'), 'pay-certain: initial focus must land on Deny, not Allow');
    assert.equal(button(docked, 'Always allow'), undefined, 'pay-certain: no Always allow');
    await settle();
    await key('Enter', doc.body);
    await key('Enter', button(docked, 'Allow just once'));
    assert.deepEqual(api.decisions, [], 'pay-certain: Enter must never allow a payment card');
    await click(button(docked, 'Allow just once'), 1);
    assert.deepEqual(api.decisions, [['pay-certain', 'once', undefined]]);
    await api.send({ id: 'pay-certain', closed: true });

    api.decisions.length = 0;
    await api.send(prompt({ id: 'non-pay', remember: { kinds: ['submit'] } }));
    assert.equal(button(docked, 'Always allow').disabled, false, 'non-pay: Always allow remains enabled');
    assert.equal(doc.activeElement, button(docked, 'Allow just once'), 'non-pay: normal focus on primary Allow');
    await api.send({ id: 'non-pay', closed: true });
  } finally {
    await act(async () => chat.unmount());
    await act(async () => host.unmount());
  }
});

test('approval card strips query string and fragment from long URLs and shows site + path', async () => {
  const api = desktop();
  const host = createRoot(doc.getElementById('host'));
  const chat = createRoot(doc.getElementById('chat'));
  await act(async () => host.render(React.createElement(BrowserApprovalHost)));
  await act(async () => chat.render(React.createElement(Dock, { sessionId: 'sess_home_marketer' })));
  try {
    const docked = doc.getElementById('chat');
    await api.send(
      prompt({
        id: 'oauth-url',
        url: 'https://accounts.google.com/signin/oauth/id?authuser=0&part=secret-token&client_id=12345&rapt=abcde#frag',
        pageTitle: 'Sign in - Google Accounts',
      })
    );
    const addr = docked.querySelector('.approval-where-address');
    assert.ok(addr);
    assert.equal(addr.textContent, 'accounts.google.com/signin/oauth/id');
    assert.ok(!addr.textContent.includes('?'), 'query string must never render on card');
    assert.ok(!addr.textContent.includes('#'), 'fragment must never render on card');
    await api.send({ id: 'oauth-url', closed: true });
  } finally {
    await act(async () => chat.unmount());
    await act(async () => host.unmount());
  }
});

test('a card of a text that is sent shows it whole under its title and sends what the person made of it', async () => {
  const api = desktop();
  const host = createRoot(doc.getElementById('host'));
  const chat = createRoot(doc.getElementById('chat'));
  await act(async () => host.render(React.createElement(BrowserApprovalHost)));
  await act(async () => chat.render(React.createElement(Dock, { sessionId: 'sess_home_marketer' })));
  try {
    const docked = doc.getElementById('chat');
    const sendText = `first\n\n${'long '.repeat(400)}end`;
    await api.send(
      prompt({
        id: 'draft',
        remember: { kinds: ['post'], session: true },
        formFields: [{ label: 'Title', value: 'Release' }],
        steps: [{ verb: 'click', role: 'button', label: 'Publish', submit: true }],
        snapshot: { dataUrl: 'data:image/jpeg;base64,/9j/4AAQ', width: 640, height: 360 },
        details: 'click @e12',
        sendText,
      })
    );
    assert.equal(docked.querySelector('.approval-title').textContent, 'Send or post this?');
    assert.equal(docked.querySelector('.approval-words .approval-text').textContent, sendText);
    assert.match(docked.querySelector('.approval-top').textContent, /TitleRelease$/);
    assert.equal(docked.querySelector('.approval-page-snapshot'), null);
    assert.equal(docked.querySelector('.approval-more'), null, 'nothing under the text looks like more of it');
    assert.equal(docked.querySelector('.approval-edit'), null, 'a text the core cannot take back changed is only read');
    await api.send({ id: 'draft', closed: true });

    await api.send(prompt({ id: 'cut', sendText: 'head', sendTextOmitted: 7 }));
    assert.equal(
      docked.querySelector('.approval-words ~ .approval-text').textContent,
      '7 more characters are not shown here. They are sent too.'
    );
    await api.send({ id: 'cut', closed: true });

    await api.send(prompt({ id: 'unread', sendTextUnread: true }));
    assert.match(docked.querySelector('.approval-prompt').textContent, /This card cannot show what is sent\./);
    await api.send({ id: 'unread', closed: true });

    const editable = (id) =>
      api.send(prompt({ id, remember: { kinds: ['post'], session: true }, sendText: 'draft', sendTextEditable: true }));
    const type = (value) =>
      act(async () => {
        const area = docked.querySelector('.approval-edit textarea');
        Object.getOwnPropertyDescriptor(dom.window.HTMLTextAreaElement.prototype, 'value').set.call(area, value);
        area.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
      });
    await editable('kept');
    await settle();
    await click(button(docked, 'Allow just once'));
    await editable('changed');
    await type('final');
    await settle();
    await click(button(docked, 'Allow just once'));
    assert.deepEqual(api.decisions, [
      ['kept', 'once', undefined],
      ['changed', 'once', undefined, 'final'],
    ]);
  } finally {
    await act(async () => chat.unmount());
    await act(async () => host.unmount());
  }
});

test('clicking the approval card screenshot opens the image lightbox with target highlight and closing does not answer the card', async () => {
  const api = desktop();
  const host = createRoot(doc.getElementById('host'));
  const chat = createRoot(doc.getElementById('chat'));
  await act(async () => host.render(React.createElement(BrowserApprovalHost)));
  await act(async () => chat.render(React.createElement(Dock, { sessionId: 'sess_home_marketer' })));
  try {
    const docked = doc.getElementById('chat');
    const shotUrl = 'data:image/jpeg;base64,/9j/4AAQ';
    await api.send(
      prompt({
        id: 'shot-zoom',
        url: 'https://accounts.google.com/signin/oauth/id',
        pageTitle: 'Google Sign-in',
        snapshot: {
          dataUrl: shotUrl,
          width: 640,
          height: 360,
          targetBox: { x: 160, y: 180, width: 160, height: 36 },
        },
        steps: [{ verb: 'click', label: '계속', fallback: 'button' }],
      })
    );
    const thumbBtn = docked.querySelector('button.approval-page-snapshot');
    assert.ok(thumbBtn, 'snapshot thumbnail must be a clickable button');
    assert.equal(doc.querySelector('dialog.image-lightbox'), null, 'lightbox closed before click');

    await click(thumbBtn, 1);
    const dialog = doc.querySelector('dialog.image-lightbox');
    assert.ok(dialog, 'clicking the thumbnail opens the image lightbox');
    assert.ok(dialog.hasAttribute('open'), 'lightbox dialog is presented open');
    assert.equal(dialog.querySelector('img')?.getAttribute('src'), shotUrl);
    const frame = dialog.querySelector('.image-lightbox-frame');
    assert.ok(frame, 'highlight frame wraps image and target box together');
    const highlight = frame.querySelector('.approval-target-box');
    assert.ok(highlight, 'target highlight box is preserved inside the lightbox');
    assert.equal(highlight.style.left, '25%');
    assert.equal(highlight.style.top, '50%');
    assert.equal(highlight.style.width, '25%');
    assert.equal(highlight.style.height, '10%');

    // Zooming scales the frame containing both image and target highlight together.
    const zoomInBtn = dialog.querySelector('button[aria-label="Zoom in"]');
    assert.ok(zoomInBtn, 'lightbox exposes zoom control');
    await click(zoomInBtn, 1);
    assert.match(frame.style.transform, /scale\(1\.25\)/);

    // While the lightbox is open, Escape and Enter must NOT answer the settled approval card.
    await settle();
    await key('Escape', dialog);
    await key('Enter', doc.activeElement || doc.body);
    assert.deepEqual(api.decisions, [], 'Escape and Enter while lightbox is open must not answer the card');

    // Closing via the lightbox close button returns to the card without answering it.
    const closeBtn = dialog.querySelector('button[aria-label="Close preview"]');
    assert.ok(closeBtn, 'lightbox has close button');
    await click(closeBtn, 1);
    assert.equal(doc.querySelector('dialog.image-lightbox'), null, 'lightbox closed');
    assert.ok(docked.querySelector('.approval-prompt'), 'approval card remains open');
    assert.deepEqual(api.decisions, [], 'closing the lightbox must not answer the approval card');

    // Once the lightbox is closed, Escape answers the card — proving the earlier Escape was
    // genuinely blocked by the open lightbox rather than a broken/unsettled key listener.
    await key('Escape', doc.activeElement || doc.body);
    assert.deepEqual(api.decisions, [['shot-zoom', 'deny', undefined]]);
    await api.send({ id: 'shot-zoom', closed: true });
  } finally {
    await act(async () => chat.unmount());
    await act(async () => host.unmount());
  }
});
