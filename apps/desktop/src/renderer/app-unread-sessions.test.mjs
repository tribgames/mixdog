import assert from 'node:assert/strict';
import { test } from 'node:test';

import React, { act, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

import {
  readAlong,
  sessionSurfaceEngaged,
  sharedReadClearsUnread,
  shouldPublishSessionRead,
  useUnreadSessions,
} from './app-unread-sessions.ts';

const row = {
  id: 'session-a',
  preview: '',
  title: 'Task',
  updatedAt: 1,
  messageCount: 4,
  readMessageCount: 4,
  readRevision: 2,
  cwd: 'C:\\Project',
  classification: 'task',
  projectPath: null,
};

test('a read revision from the other surface clears completion-only unread', () => {
  assert.equal(sharedReadClearsUnread(row, 1), true);
  assert.equal(sharedReadClearsUnread(row, undefined), false);
  assert.equal(sharedReadClearsUnread({ ...row, messageCount: 5 }, 1), false);
});

test('visible activity publishes only when the shared cursor needs advancing', () => {
  assert.equal(shouldPublishSessionRead(row, 4, false), false);
  assert.equal(shouldPublishSessionRead(row, 5, false), true);
  assert.equal(shouldPublishSessionRead(row, 4, true), true);
});

function installDom({ visibility = 'visible', focused = true } = {}) {
  const { dom, restore } = installTestDom(null, { jsdom: { url: 'http://localhost/' }, expose: ['navigator'] });
  const state = { visibility, focused };
  Object.defineProperty(dom.window.document, 'visibilityState', {
    configurable: true,
    get: () => state.visibility,
  });
  Object.defineProperty(dom.window.document, 'hasFocus', {
    configurable: true,
    value: () => state.focused,
  });
  return {
    state,
    root: createRoot(dom.window.document.getElementById('root')),
    close: restore,
  };
}

test('engagement needs attention: a visible but unfocused surface is not reading', () => {
  const dom = installDom();
  try {
    assert.equal(sessionSurfaceEngaged(), true);
    dom.state.focused = false;
    assert.equal(sessionSurfaceEngaged(), false);
    dom.state.focused = true;
    dom.state.visibility = 'hidden';
    assert.equal(sessionSurfaceEngaged(), false);
  } finally {
    dom.close();
  }
});

test('a turn that completes behind another app stays unread until focus returns', async () => {
  const dom = installDom({ focused: false });
  const api = {};
  const working = { ...row, id: 'lead-a', messageCount: 1, readMessageCount: 0, working: true };
  const settled = { ...working, working: false };
  function Harness() {
    const viewedSessionRef = useRef('lead-a');
    Object.assign(api, useUnreadSessions({ viewedSessionRef }));
    return React.createElement('div', null, [...api.unreadSessionIds].join(','));
  }
  const marks = () => document.querySelector('#root div').textContent;
  try {
    await act(async () => dom.root.render(React.createElement(Harness)));
    // The turn runs, then settles, while the window sits behind another app.
    await act(async () => api.reconcileUnreadSessions([working]));
    await act(async () => api.reconcileUnreadSessions([settled]));
    assert.equal(marks(), 'lead-a');
    // Merely coming back on screen is still not reading it.
    await act(async () => api.consumeUnread('lead-a', [settled]));
    assert.equal(marks(), 'lead-a');

    dom.state.focused = true;
    await act(async () => api.consumeUnread('lead-a', [settled]));
    assert.equal(marks(), '');
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

async function mountTaskBesideChat() {
  const dom = installDom({ focused: false });
  const api = {};
  const task = {
    ...row,
    id: 'task-a',
    messageCount: 1,
    readMessageCount: 0,
    working: true,
    taskAgent: 'agent-1',
    taskFrom: 'home',
    readWith: 'home-1',
  };
  const home = { ...row, id: 'home-1', messageCount: 1, readMessageCount: 0, working: true };
  function Harness() {
    const viewedSessionRef = useRef('');
    Object.assign(api, useUnreadSessions({ viewedSessionRef }));
    return React.createElement('div', null, [...api.unreadSessionIds].join(','));
  }
  const marks = () => document.querySelector('#root div').textContent;
  const turn = (count) => [
    { ...task, working: false, messageCount: count },
    { ...home, working: false, messageCount: count },
  ];
  await act(async () => dom.root.render(React.createElement(Harness)));
  await act(async () => api.reconcileUnreadSessions([task, home]));
  await act(async () => api.reconcileUnreadSessions(turn(3)));
  assert.equal(marks(), 'task-a,home-1', 'both finished behind another app');
  return { dom, api, marks, turn };
}

test("reading a bot's chat clears the dot of the task session that reports to it", async () => {
  const { dom, api, marks, turn } = await mountTaskBesideChat();
  try {
    dom.state.focused = true;
    await act(async () => api.consumeUnread('home-1', turn(3)));
    assert.equal(marks(), '');
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test("reading a bot's task session alone leaves the bot's chat its dot", async () => {
  const { dom, api, marks, turn } = await mountTaskBesideChat();
  try {
    dom.state.focused = true;
    await act(async () => api.consumeUnread('task-a', turn(3)));
    assert.equal(marks(), 'home-1');
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('while the user reads a bot chat, a coding session that finishes takes the dot; the tasks that bot made are read with the chat', async () => {
  const dom = installDom();
  const api = {};
  const home = { ...row, id: 'mixy-home', messageCount: 2, readMessageCount: 2, agentHome: 'mixy' };
  const coding = { ...row, id: 'coding', messageCount: 2, readMessageCount: 2, working: true };
  const task = { ...coding, id: 'task-cache', taskAgent: 'mixy', taskFrom: 'home', readWith: 'mixy-home' };
  function Harness() {
    const viewedSessionRef = useRef('mixy-home');
    Object.assign(api, useUnreadSessions({ viewedSessionRef }));
    return React.createElement('div', null, [...api.unreadSessionIds].join(','));
  }
  const marks = () => document.querySelector('#root div').textContent;
  try {
    await act(async () => dom.root.render(React.createElement(Harness)));
    await act(async () => api.reconcileUnreadSessions([home, coding, task]));
    // Both finish while the focused window shows Mixy's chat, where the task reports back.
    const settled = (session) => ({ ...session, working: false, messageCount: 5 });
    await act(async () => api.reconcileUnreadSessions([settled(home), settled(coding), settled(task)]));
    assert.equal(marks(), 'coding');
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test("a delegated session and its descendants (via the desktop projection) take their own dots, read with the bot's chat; a user's /inherit continuation is not", async () => {
  const { desktopSessionSummaries } = await import('../main/desktop-state.ts');
  const { agentHomeSessionId } = await import('../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs');
  const botChat = agentHomeSessionId('bot');
  const raw = (id, extra) => ({
    id,
    cwd: 'C:\\work',
    preview: id,
    messageCount: 1,
    desktopSession: { classification: 'project', projectPath: 'C:\\work' },
    ...extra,
  });
  const project = (working, count) =>
    desktopSessionSummaries([
      raw('task-a', { owner: 'user', sourceType: 'lead', sourceName: 'agent:bot@home', working, messageCount: count }),
      raw('kid', { owner: 'agent', visibility: 'agent-only', parentSessionId: 'task-a', working, messageCount: count }),
      raw('grandkid', {
        owner: 'agent',
        visibility: 'agent-only',
        parentSessionId: 'kid',
        ownerSessionId: 'task-a',
        working,
        messageCount: count,
      }),
      raw('cont', {
        owner: 'user',
        sourceType: 'lead',
        inheritedFromSessionId: 'task-a',
        working,
        messageCount: count,
      }),
    ]);
  const dom = installDom({ focused: false });
  const api = {};
  function Harness() {
    const viewedSessionRef = useRef('');
    Object.assign(api, useUnreadSessions({ viewedSessionRef }));
    return React.createElement('div', null, [...api.unreadSessionIds].join(','));
  }
  const marks = () => document.querySelector('#root div').textContent;
  try {
    await act(async () => dom.root.render(React.createElement(Harness)));
    const readWith = Object.fromEntries(project(false, 3).map((session) => [session.id, session.readWith]));
    assert.deepEqual(readWith, { 'task-a': botChat, kid: 'task-a', grandkid: 'kid', cont: undefined });
    await act(async () => api.reconcileUnreadSessions(project(true, 1)));
    await act(async () => api.reconcileUnreadSessions(project(false, 3)));
    assert.equal(marks(), 'task-a,kid,grandkid,cont');
    dom.state.focused = true;
    await act(async () => api.consumeUnread(botChat, project(false, 3)));
    assert.equal(marks(), 'cont');
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test("a bot chat's turn answered by a reaction alone leaves no unread dot; its next reply does", async () => {
  const dom = installDom({ focused: false });
  const api = {};
  // Two messages so far: the user's, then the bot's reply (place 2).
  const home = { ...row, id: 'home-1', messageCount: 2, readMessageCount: 2, incomingTail: [2], working: false };
  function Harness() {
    const viewedSessionRef = useRef('');
    Object.assign(api, useUnreadSessions({ viewedSessionRef }));
    return React.createElement('div', null, [...api.unreadSessionIds].join(','));
  }
  const marks = () => document.querySelector('#root div').textContent;
  try {
    await act(async () => dom.root.render(React.createElement(Harness)));
    await act(async () => api.reconcileUnreadSessions([home]));
    // The user writes "고마워" from the phone; the bot reacts and says nothing:
    // the count grows (the prompt, the tool round, the empty end), no message arrived.
    await act(async () => api.reconcileUnreadSessions([{ ...home, working: true, messageCount: 3 }]));
    await act(async () => api.reconcileUnreadSessions([{ ...home, messageCount: 5 }]));
    assert.equal(marks(), '');
    // A real reply later is unread as ever.
    await act(async () => api.reconcileUnreadSessions([{ ...home, messageCount: 7, incomingTail: [2, 7] }]));
    assert.equal(marks(), 'home-1');
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

// The split layout of the report: coding sessions in the focused left pane, a
// bot chat ('비서') open as the right pane's tab.
function SplitHarness({ api, screen, sessions, useScreenSessions, useUnreadViewedSession, onRender }) {
  onRender?.();
  useScreenSessions(screen);
  const viewedSessionRef = useRef('');
  const unreadViewedSessionRef = useRef('');
  const screenSessionIdsRef = useRef([]);
  const unread = useUnreadSessions({ viewedSessionRef: unreadViewedSessionRef, screenSessionIdsRef });
  Object.assign(api, unread);
  useUnreadViewedSession({
    navigationSelection: { kind: 'session', id: 'main' },
    requestedSessionId: '',
    sidebarOpen: false,
    dockOpen: false,
    bottomPanelOpen: false,
    settingsOpen: false,
    sessions,
    viewedSessionRef,
    unreadViewedSessionRef,
    screenSessionIdsRef,
    consumeUnread: unread.consumeUnread,
  });
  return React.createElement('div', null, [...unread.unreadSessionIds].join(','));
}

async function splitSetup({ focused }) {
  const dom = installDom({ focused });
  const { useScreenSessions } = await import('./use-visible-sessions.ts');
  const { useUnreadViewedSession } = await import('./app-root/use-unread-viewed-session.ts');
  const reads = [];
  window.mixdogDesktop = { markSessionRead: (...args) => void reads.push(args) };
  const api = {};
  const render = (props) =>
    act(async () =>
      dom.root.render(React.createElement(SplitHarness, { api, useScreenSessions, useUnreadViewedSession, ...props }))
    );
  const marks = () => document.querySelector('#root div').textContent;
  return { dom, api, reads, render, marks };
}

test('every pane of a split is on screen; a single-pane carousel shows only the focused one', async () => {
  const { createPaneLeaf, paneScreenSessionIds } = await import('./pane-layout.ts');
  const leaves = [
    createPaneLeaf({ kind: 'session', id: 'main', title: '' }, 'left'),
    createPaneLeaf({ kind: 'session', id: 'bot-home', title: '' }, 'right'),
  ];
  assert.deepEqual(paneScreenSessionIds(leaves, 'left', false), ['main', 'bot-home']);
  assert.deepEqual(paneScreenSessionIds(leaves, 'left', true), ['main']);
  assert.deepEqual(paneScreenSessionIds(leaves, 'right', true), ['bot-home']);
});

const main = { ...row, id: 'main', messageCount: 2, readMessageCount: 2 };
const side = { ...row, id: 'bot-home', messageCount: 2, readMessageCount: 2 };

test('a reply landing in a chat open in the side pane of the focused window is read as it arrives', async () => {
  const { dom, api, reads, render, marks } = await splitSetup({ focused: true });
  try {
    await render({ screen: ['main', 'bot-home'], sessions: [main, side] });
    await act(async () => api.reconcileUnreadSessions([main, side]));
    await act(async () => api.reconcileUnreadSessions([main, { ...side, messageCount: 4 }]));
    assert.equal(marks(), '', 'no dot for a reply the user is looking at');
    assert.deepEqual(
      reads.filter(([id]) => id === 'bot-home'),
      [['bot-home', 4, false]]
    );
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('a side pane chat that got unread behind another app clears when focus returns; a hidden pane keeps it', async () => {
  const { dom, api, reads, render, marks } = await splitSetup({ focused: false });
  try {
    await render({ screen: ['main', 'bot-home'], sessions: [main, side] });
    await act(async () => api.reconcileUnreadSessions([main, side]));
    const replied = [main, { ...side, messageCount: 4 }];
    await act(async () => api.reconcileUnreadSessions(replied));
    assert.equal(marks(), 'bot-home', 'an unfocused window is not reading');
    // Focus returns, but the side pane is hidden (single-pane carousel).
    dom.state.focused = true;
    await render({ screen: ['main'], sessions: replied });
    await act(async () => api.reconcileUnreadSessions([main, { ...side, messageCount: 5 }]));
    assert.equal(marks(), 'bot-home', 'a hidden pane does not mark read');
    assert.equal(
      reads.some(([id]) => id === 'bot-home'),
      false
    );
    // The pane is shown again: its chat is read.
    await render({ screen: ['main', 'bot-home'], sessions: [main, { ...side, messageCount: 5 }] });
    assert.equal(marks(), '');
    assert.deepEqual(
      reads.find(([id]) => id === 'bot-home'),
      ['bot-home', 5, true]
    );
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('focus coming back reads the shown chats without re-rendering the window', async () => {
  const { dom, api, reads, render, marks } = await splitSetup({ focused: false });
  let renders = 0;
  const onRender = () => {
    renders += 1;
  };
  try {
    const replied = [main, { ...side, messageCount: 4 }];
    await render({ screen: ['main', 'bot-home'], sessions: [main, side], onRender });
    await act(async () => api.reconcileUnreadSessions([main, side]));
    await act(async () => api.reconcileUnreadSessions(replied));
    await render({ screen: ['main', 'bot-home'], sessions: replied, onRender });
    assert.equal(marks(), 'bot-home', 'an unfocused window is not reading');
    const before = renders;
    dom.state.focused = true;
    await act(async () => window.dispatchEvent(new window.Event('focus')));
    assert.deepEqual(
      reads.find(([id]) => id === 'bot-home'),
      ['bot-home', 4, true],
      'the shown side chat is read on return'
    );
    assert.equal(marks(), '');
    assert.equal(renders - before, 1, 'only the dot changes; no extra render for the return itself');
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

/** A focused window showing `lead`, whose host answers each read mark with `answer()`. */
async function readingLead(t, answer = async () => true) {
  const dom = installDom();
  const reads = [];
  window.mixdogDesktop = {
    markSessionRead: (_id, count, consumed) => {
      reads.push([count, consumed]);
      return answer();
    },
  };
  const api = {};
  function Harness() {
    const viewedSessionRef = useRef('lead');
    Object.assign(api, useUnreadSessions({ viewedSessionRef }));
    return null;
  }
  await act(async () => dom.root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => dom.root.unmount());
    dom.close();
  });
  /** One catalog as the window takes it: reconciled, then consumed by the shown session. */
  const catalog = (fields) =>
    act(async () => {
      const rows = [{ ...row, id: 'lead', readMessageCount: 2, compactCount: 0, ...fields }];
      api.reconcileUnreadSessions(rows);
      api.consumeUnread('lead', rows);
    });
  return { catalog, sent: () => reads.splice(0) };
}

test('a read mark is sent once for a count, however many catalogs come before the shared cursor moves', async (t) => {
  const { catalog, sent } = await readingLead(t);
  await catalog({ messageCount: 4 });
  assert.deepEqual(sent(), [[4, false]]);
  await catalog({ messageCount: 4, title: 'Renamed' });
  await catalog({ messageCount: 4 });
  assert.deepEqual(sent(), []);
  await catalog({ messageCount: 5 });
  assert.deepEqual(sent(), [[5, false]]);
  // A compaction restarts the numbering: the same count is another place.
  await catalog({ messageCount: 5, readMessageCount: 0, compactCount: 1 });
  assert.deepEqual(sent(), [[5, false]]);
  // The cursor confirmed and then restarted by the host is behind again.
  await catalog({ messageCount: 5, readMessageCount: 5, compactCount: 1 });
  await catalog({ messageCount: 5, readMessageCount: 3, compactCount: 1 });
  assert.deepEqual(sent(), [[5, false]]);
});

test('a turn that ends at a count already sent still tells the other surfaces its dot was read', async (t) => {
  const { catalog, sent } = await readingLead(t);
  await catalog({ messageCount: 4, working: true });
  await catalog({ messageCount: 4, working: false });
  await catalog({ messageCount: 4, working: false });
  assert.deepEqual(sent(), [
    [4, false],
    [4, true],
  ]);
});

test('a read mark that failed is sent again with the next catalog', async (t) => {
  const answers = [
    async () => {
      throw new Error('connection lost');
    },
    () => {
      throw new Error('no lane');
    },
  ];
  const { catalog, sent } = await readingLead(t, () => (answers.shift() ?? (async () => true))());
  await act(async () => catalog({ messageCount: 4 }));
  await catalog({ messageCount: 4 });
  await catalog({ messageCount: 4 });
  await catalog({ messageCount: 4 });
  assert.deepEqual(sent(), [
    [4, false],
    [4, false],
    [4, false],
  ]);
  // A dot read at a count the other surfaces already have: only the mark tells them, so it is still a dot's.
  const settled = { messageCount: 4, readMessageCount: 4 };
  answers.push(async () => {
    throw new Error('connection lost');
  });
  await catalog({ ...settled, working: true });
  await catalog(settled);
  await catalog(settled);
  await catalog(settled);
  assert.deepEqual(sent(), [
    [4, true],
    [4, true],
  ]);
});

test('reading along follows a readWith chain of any length and stops at a cycle', () => {
  const chain = new Map(Array.from({ length: 30 }, (_, index) => [`s${index}`, `s${index + 1}`]));
  assert.equal(
    readAlong('s0', chain, (id) => id === 's30'),
    true,
    'an ancestor 30 edges away'
  );
  assert.equal(
    readAlong('s0', chain, () => false),
    false
  );
  const loop = new Map([
    ['a', 'b'],
    ['b', 'c'],
    ['c', 'a'],
  ]);
  const seen = [];
  assert.equal(
    readAlong('a', loop, (id) => {
      seen.push(id);
      return false;
    }),
    false
  );
  assert.deepEqual(seen, ['a', 'b', 'c']);
});

const SEEN_KEY = 'mixdog.desktop.session-seen-counts';

const SEEN_EPOCHS_KEY = 'mixdog.desktop.session-seen-epochs';

/** Pushes each batch of catalog rows to the hook on an unfocused surface whose
 *  local seen counts (and the compaction counts they were recorded under) are
 *  `stored`; returns the marks after each batch and what the hook persisted. */
async function unfocusedRun(stored, batches) {
  const dom = installDom({ focused: false });
  const api = {};
  function Harness() {
    const viewedSessionRef = useRef('');
    Object.assign(api, useUnreadSessions({ viewedSessionRef }));
    return React.createElement('div', null, [...api.unreadSessionIds].sort().join(','));
  }
  const marks = () => document.querySelector('#root div').textContent;
  try {
    window.localStorage.setItem(SEEN_KEY, JSON.stringify(stored.seen));
    if (stored.epochs) window.localStorage.setItem(SEEN_EPOCHS_KEY, JSON.stringify(stored.epochs));
    await act(async () => dom.root.render(React.createElement(Harness)));
    const after = [];
    for (const rows of batches) {
      await act(async () => api.reconcileUnreadSessions(rows));
      after.push(marks());
    }
    const saved = (key) => JSON.parse(window.localStorage.getItem(key) || 'null');
    return { after, seen: saved(SEEN_KEY), epochs: saved(SEEN_EPOCHS_KEY) };
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
}

// A bot chat lists the places of its incoming replies (incomingTail); a
// top-level session has none.
const bot = (fields) => ({ ...row, id: 'bot', ...fields });
const top = (fields) => ({ ...row, id: 'top', ...fields });

test('a turn that compacts and settles while unfocused takes the dot, on a bot chat and a top-level session', async () => {
  const running = { messageCount: 417, compactCount: 16, readMessageCount: 417, readRevision: 5, working: true };
  const { after } = await unfocusedRun({ seen: { bot: 417, top: 417 }, epochs: { bot: 16, top: 16 } }, [
    [bot({ ...running, incomingTail: [400, 417] }), top(running)],
    // One push: the turn compacted to 66 messages and settled. The host
    // restarted the cursor at 0 under the new compaction count, keeping its
    // revision: a restart is not a read.
    [
      bot({
        messageCount: 66,
        compactCount: 17,
        readMessageCount: 0,
        readRevision: 5,
        incomingTail: [2, 40, 66],
      }),
      top({ messageCount: 66, compactCount: 17, readMessageCount: 0, readRevision: 5 }),
    ],
  ]);
  assert.deepEqual(after, ['', 'bot,top']);
});

test('a dot already showing survives a compaction restarting the numbering', async () => {
  const before = { messageCount: 120, compactCount: 16, readMessageCount: 100, readRevision: 5 };
  const { after } = await unfocusedRun({ seen: { bot: 100 }, epochs: { bot: 16 } }, [
    [bot({ ...before, incomingTail: [110, 120] })],
    [bot({ messageCount: 40, compactCount: 17, readMessageCount: 0, readRevision: 5, incomingTail: [30, 40] })],
    [bot({ messageCount: 40, compactCount: 17, readMessageCount: 0, readRevision: 5, incomingTail: [30, 40] })],
  ]);
  assert.deepEqual(after, ['bot', 'bot', 'bot']);
});

test('a seen count from before the compaction count was recorded follows the session down to its own count', async () => {
  // The stuck live state: a session compacted from 417 messages to 62, its
  // local seen count still 417, the shared cursor restarted to the 62.
  const settled = { messageCount: 62, compactCount: 17, readMessageCount: 62, readRevision: 3 };
  const { after, seen, epochs } = await unfocusedRun({ seen: { bot: 417 } }, [
    [bot({ ...settled, incomingTail: [2, 40, 62] })],
    [bot({ ...settled, working: true, incomingTail: [2, 40, 62] })],
    [bot({ ...settled, messageCount: 66, incomingTail: [2, 40, 62, 66] })],
  ]);
  assert.deepEqual(after, ['', '', 'bot']);
  assert.deepEqual(seen, { bot: 62 });
  assert.deepEqual(epochs, { bot: 17 });
});

test('a missing or invalid count never lowers a seen count', async () => {
  const stuck = { compactCount: 17, readMessageCount: 62, readRevision: 3, incomingTail: [2, 40, 62] };
  const { after, seen, epochs } = await unfocusedRun({ seen: { bot: 417 } }, [
    [bot({ ...stuck, messageCount: 0 })],
    [bot({ ...stuck, messageCount: Number.NaN })],
    [bot({ ...stuck, messageCount: undefined })],
    [bot({ messageCount: 62, readMessageCount: 62, readRevision: 3, incomingTail: [2, 40, 62] })],
  ]);
  assert.deepEqual(after, ['', '', '', '']);
  assert.deepEqual(seen, { bot: 417 }, 'still the stored count');
  assert.equal(epochs, null, 'nothing was judged, so nothing was stamped');

  // A real count settles it, and the next turn takes its dot.
  const real = await unfocusedRun({ seen: { bot: 417 } }, [
    [bot({ ...stuck, messageCount: 0 })],
    [bot({ ...stuck, messageCount: 62 })],
    [bot({ ...stuck, messageCount: 66, incomingTail: [2, 40, 62, 66] })],
  ]);
  assert.deepEqual(real.after, ['', '', 'bot']);
});

test('a turn that ends with nothing to read adds no dot and takes none away', async () => {
  const rest = { messageCount: 4, readMessageCount: 4, readRevision: 2, newsEndedAt: 10 };
  const working = { ...rest, working: true };
  const failed = { ...rest, newsEndedAt: 20 };
  const quiet = { messageCount: 5, readMessageCount: 5, quietEndedAt: 30 };
  const run = async (...rows) => (await unfocusedRun({ seen: { top: 4 } }, rows.map((fields) => [top(fields)]))).after;

  assert.deepEqual(await run(working, { ...rest, ...quiet }), ['', '']);
  assert.deepEqual(
    await run(working, failed, { ...failed, working: true }, { ...failed, ...quiet }),
    ['', 'top', 'top', 'top'],
    'the failure nobody looked at stays marked'
  );
  assert.deepEqual(await run(working, { ...failed, ...quiet }), ['', 'top'], 'a failure within the same work');
  assert.deepEqual(
    await run(working, { ...rest, messageCount: 5 }, { ...rest, ...quiet }),
    ['', 'top', ''],
    'the row that said it late'
  );
  assert.deepEqual(
    await run(working, failed, { ...failed, ...quiet, readRevision: 3 }),
    ['', 'top', ''],
    'read on another surface'
  );
});
