import assert from 'node:assert/strict';
import { test } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import {
  SIDEBAR_MOTION_SETTLED_EVENT,
  SidebarMotionCapture,
  useSidebarCategoryMotionCapture,
  useSidebarCategoryMotionPlay,
} from './session-sidebar-motion.ts';
import { placeStatusSessions } from './session-sidebar-status-groups.ts';

const ROW_PX = 32;
const HEADER_PX = 28;
const VIEWPORT_PX = 360;
const ALL = new Set(['favorites', 'needs', 'working']);

function installAnimationStub(window) {
  const calls = [];
  window.HTMLElement.prototype.animate = function animate(keyframes, options) {
    const record = {
      element: this,
      keyframes: [...keyframes],
      options,
      cancelled: false,
      finished: false,
      onfinish: null,
      oncancel: null,
      cancel() {
        if (this.cancelled || this.finished) return;
        this.cancelled = true;
        this.oncancel?.();
      },
      finish() {
        if (this.cancelled || this.finished) return;
        this.finished = true;
        this.onfinish?.();
      },
    };
    calls.push(record);
    return record;
  };
  return calls;
}

async function mountMotionSidebar(t, { reduced = false } = {}) {
  const { root, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  window.matchMedia = () => ({
    matches: reduced,
    addEventListener() {},
    removeEventListener() {},
  });
  const animations = installAnimationStub(window);
  let scroller = null;
  let handle = null;

  const visualShiftOf = (element) => {
    const active = [...animations]
      .reverse()
      .find((item) => item.element === element && !item.cancelled && !item.finished);
    if (!active) return 0;
    const match = /translateY\((-?\d+(?:\.\d+)?)px\)/.exec(String(active.keyframes[0]?.transform ?? ''));
    // Mid-flight sample at halfway between start and resting position.
    return match ? Number(match[1]) / 2 : 0;
  };

  const laidOutTop = (element) => {
    if (!scroller) return 0;
    let y = 0;
    for (const node of scroller.querySelectorAll('.sidebar-category-header, .session-row')) {
      const h = node.classList.contains('sidebar-category-header') ? HEADER_PX : ROW_PX;
      if (node === element) return y;
      y += h;
    }
    return y;
  };

  window.HTMLElement.prototype.getBoundingClientRect = function rect() {
    if (this === scroller) return { top: 0, bottom: VIEWPORT_PX, left: 0, right: 240, height: VIEWPORT_PX };
    const h = this.classList.contains('sidebar-category-header') ? HEADER_PX : ROW_PX;
    const top = laidOutTop(this) + visualShiftOf(this);
    return { top, bottom: top + h, left: 0, right: 240, height: h };
  };

  function Sidebar({
    rows,
    attention,
    favorites = [],
    bots = [],
    open = true,
    panelActive = false,
    sessionsReady = true,
  }) {
    const scrollerRef = React.useRef(null);
    const placementRef = React.useRef(undefined);
    placementRef.current = placeStatusSessions(rows, (id) => attention[id] ?? '', ALL, placementRef.current);
    const statusPlacement = placementRef.current;
    const rowOrder = [...rows, ...bots].map((row) => row.id);
    handle = useSidebarCategoryMotionCapture({
      scrollerRef,
      open,
      panelActive,
      sessionsReady,
      statusPlacement,
      rowOrder,
    });
    useSidebarCategoryMotionPlay(handle);
    const attach = (element) => {
      scrollerRef.current = element;
      if (!element || element === scroller) return;
      scroller = element;
      Object.defineProperty(element, 'clientHeight', { configurable: true, get: () => VIEWPORT_PX });
    };
    const byId = new Map(rows.map((row) => [row.id, row]));
    const recent = rows.filter((row) => !statusPlacement.placed.has(row.id));
    const renderSection = (key, cls, attrs, items) =>
      React.createElement(
        'section',
        { key, className: `sidebar-recent ${cls}`.trim(), ...attrs },
        React.createElement('div', { className: 'sidebar-category-header' }, key),
        React.createElement(
          'nav',
          { className: 'session-list' },
          items.map((row) =>
            React.createElement(
              'div',
              { key: row.id, className: 'session-row', ...(row.attrs ?? { 'data-session-id': row.id }) },
              row.id
            )
          )
        )
      );
    return React.createElement(
      React.Fragment,
      null,
      React.createElement(SidebarMotionCapture, {
        motion: handle,
        open,
        panelActive,
        sessionsReady,
        statusPlacement,
        rowOrder,
      }),
      React.createElement('div', { ref: attach, className: 'session-sidebar-scroll' }, [
        favorites.length > 0 &&
          renderSection(
            'favorites',
            'sidebar-favorites',
            {},
            favorites.map((id) => byId.get(id))
          ),
        statusPlacement.needs.length > 0 &&
          renderSection(
            'needs',
            'sidebar-status-group',
            { 'data-status-group': 'needs' },
            statusPlacement.needs.map((id) => byId.get(id))
          ),
        statusPlacement.working.length > 0 &&
          renderSection(
            'working',
            'sidebar-status-group',
            { 'data-status-group': 'working' },
            statusPlacement.working.map((id) => byId.get(id))
          ),
        bots.length > 0 && renderSection('bots', 'sidebar-agents', {}, bots),
        renderSection('recent', '', {}, recent),
      ])
    );
  }

  return {
    animations,
    scroller: () => scroller,
    cancel: () => handle?.cancel(),
    render: (props) => act(async () => root.render(React.createElement(Sidebar, props))),
  };
}

const rows = ['s1', 's2', 's3'].map((id) => ({ id }));

test('moving a session into Working animates the moving row, new heading, and shifted rows', async (t) => {
  const view = await mountMotionSidebar(t);
  await view.render({ rows, attention: {} });
  assert.equal(view.animations.length, 0, 'initial mount does not animate');

  // s3 moves from Recent (y = 28 + 64 = 92) into new Working (y = 28).
  // Recent header shifts from y = 0 to y = 28 + 32 = 60.
  await view.render({ rows, attention: { s3: 'running' } });
  const byTarget = new Map(
    view.animations.map((entry) => [
      entry.element.dataset.sessionId ??
        entry.element.closest('section')?.getAttribute('data-status-group') ??
        'recent-hdr',
      entry,
    ])
  );
  const movedRow = byTarget.get('s3');
  assert.ok(movedRow, 'travelling session row animates');
  assert.equal(movedRow.keyframes[0].transform, 'translateY(64px)');
  assert.equal(movedRow.keyframes[1].transform, 'translateY(0px)');
  assert.equal(movedRow.element.style.zIndex, '2', 'cross-category row lifts while travelling');

  const workingHeader = byTarget.get('working');
  assert.ok(workingHeader, 'newly appeared Working heading fades in');
  assert.equal(workingHeader.keyframes[0].opacity, 0);

  const recentHeader = byTarget.get('recent-hdr');
  assert.ok(recentHeader, 'shifted Recent heading glides down from its prior position');
  assert.equal(recentHeader.keyframes[0].transform, 'translateY(-60px)');
  assert.equal(view.scroller().dataset.sidebarMotion, '1');

  for (const entry of view.animations) entry.finish();
  assert.equal(movedRow.element.style.zIndex, '', 'zIndex clears when travel finishes');
  assert.equal(view.scroller().dataset.sidebarMotion, undefined);
});

test('new activity re-sorting a list glides its rows to their new places', async (t) => {
  const view = await mountMotionSidebar(t);
  await view.render({ rows, attention: {} });
  // s3 gets new activity: Recent re-sorts to s3, s1, s2 (rows at 28, 60, 92).
  await view.render({ rows: ['s3', 's1', 's2'].map((id) => ({ id })), attention: {} });
  const shift = (id) =>
    view.animations.find((entry) => entry.element.dataset.sessionId === id)?.keyframes[0].transform ?? 'none';
  assert.deepEqual(['s3', 's1', 's2'].map(shift), ['translateY(64px)', 'translateY(-32px)', 'translateY(-32px)']);
  assert.equal(
    view.animations.some((entry) => entry.element.classList.contains('sidebar-category-header')),
    false,
    'the heading stays put'
  );
  for (const entry of view.animations) entry.finish();
  // Activity that keeps the order moves nothing.
  const before = view.animations.length;
  await view.render({ rows: ['s3', 's1', 's2'].map((id) => ({ id })), attention: {} });
  assert.equal(view.animations.length, before);
});

const bot = (id) => ({ id, attrs: { 'data-agent-contact': id } });
const shiftOf = (view, match) => view.animations.find((entry) => match(entry.element))?.keyframes[0].transform;

test('bot rows glide with the list when a status group above them comes', async (t) => {
  const view = await mountMotionSidebar(t);
  const bots = [bot('mia'), { id: 'room', attrs: { 'data-agent-room': 'room' } }];
  await view.render({ rows, attention: {}, bots });
  // Working (28 + 32) opens above the bots.
  await view.render({ rows, attention: { s3: 'running' }, bots });
  assert.equal(
    shiftOf(view, (element) => element.dataset.agentContact === 'mia'),
    'translateY(-60px)'
  );
  assert.equal(
    shiftOf(view, (element) => element.dataset.agentRoom === 'room'),
    'translateY(-60px)'
  );
});

test('a row new to the list fades in while the rows it pushes down glide out of its place', async (t) => {
  const view = await mountMotionSidebar(t);
  await view.render({ rows, attention: {} });
  await view.render({ rows: [{ id: 'fresh' }, ...rows], attention: {} });
  const fresh = view.animations.find((entry) => entry.element.dataset.sessionId === 'fresh');
  assert.equal(fresh?.keyframes[0].opacity, 0, 'a new session at the top of Recent');
  assert.equal(
    shiftOf(view, (element) => element.dataset.sessionId === 's1'),
    'translateY(-32px)'
  );

  view.cancel();
  await view.render({ rows: [{ id: 'fresh' }, ...rows], attention: {}, bots: [bot('mia')] });
  const mia = view.animations.find((entry) => entry.element.dataset.agentContact === 'mia');
  assert.equal(mia?.keyframes[0].opacity, 0, 'a bot arriving above Recent');
});

/** The app's own sidebar over `count` sessions, its headers and rows laid out ROW_PX apart under VIEWPORT_PX. `reads` counts
 *  the rows measured, `writes` the scroll positions set. `lead`: the host's answer about Mixy, at once unless given. */
async function mountSessionSidebar(t, { count = 1, lead = Promise.resolve({ value: { created: true } }) } = {}) {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'CustomEvent'] });
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const { setBotHiddenInSidebar, resetSidebarHiddenBotsCache } = await import('./sidebar-hidden-bots-store.ts');
  resetSidebarHiddenBotsCache();
  t.after(resetSidebarHiddenBotsCache);
  const animations = installAnimationStub(window);
  const seen = { reads: 0, writes: 0 };
  const scroller = () => document.querySelector('.session-sidebar-scroll:not(.session-sidebar-panels)');
  const laidOut = () => [...scroller().querySelectorAll('.sidebar-category-header, .session-row')];
  let scrollTop = 0;
  window.HTMLElement.prototype.getBoundingClientRect = function rect() {
    const index = scroller() ? laidOut().indexOf(this) : -1;
    if (index < 0) return { top: 0, bottom: VIEWPORT_PX, left: 0, right: 240, width: 240, height: VIEWPORT_PX };
    seen.reads += 1;
    const top = index * ROW_PX - scrollTop;
    return { top, bottom: top + ROW_PX, left: 0, right: 240, width: 240, height: ROW_PX };
  };
  Object.defineProperty(window.HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => VIEWPORT_PX });
  window.mixdogDesktop = {
    invokeCapability: ({ capability }) => (capability === 'getLeadStatus' ? lead : Promise.resolve({ value: [] })),
  };
  const sessions = Array.from({ length: count }, (_, index) => ({
    id: `s${index + 1}`,
    title: `s${index + 1}`,
    preview: '',
    updatedAt: count - index,
    activityAt: count - index,
    messageCount: 2,
    cwd: '',
    classification: 'task',
    projectPath: null,
  }));
  const handlers = {
    onNewTask() {},
    onResumeSession() {},
    async onRenameSession() {},
    async onFavoriteSession() {},
    async onArchiveSession() {},
    async onDeleteSession() {},
  };
  const selection = { kind: 'new' };
  let props = { working: new Set(), unread: new Set() };
  const render = (patch = {}) => {
    props = { ...props, ...patch };
    return act(async () =>
      root.render(
        React.createElement(SessionSidebar, {
          open: true,
          sessions,
          sessionsReady: true,
          selection,
          workingSessionIds: props.working,
          unreadSessionIds: props.unread,
          ...handlers,
        })
      )
    );
  };
  await render();
  Object.defineProperty(scroller(), 'scrollTop', {
    configurable: true,
    get: () => scrollTop,
    set: (value) => {
      seen.writes += 1;
      scrollTop = value;
    },
  });
  return {
    animations,
    seen,
    render,
    bot: () => document.querySelector('[data-agent-contact="lead"]'),
    hideBot: (hidden) => act(async () => setBotHiddenInSidebar('lead', hidden)),
    /** The reader's own scroll, reported by its event. */
    scrollTo: (top) =>
      act(async () => {
        scrollTop = top;
        scroller().dispatchEvent(new window.Event('scroll'));
      }),
    touch: (type) =>
      act(async () => {
        const event = new window.Event(type, { bubbles: true });
        laidOut()[1].dispatchEvent(Object.assign(event, { touches: type === 'touchstart' ? [{}] : [] }));
      }),
  };
}

test('Bots answering after the sessions are listed open above them by gliding the list', async (t) => {
  let answer;
  const lead = new Promise((resolve) => {
    answer = () => resolve({ value: { created: true } });
  });
  const view = await mountSessionSidebar(t, { lead });
  assert.equal(view.bot(), null, 'Mixy is not known yet');
  assert.equal(view.animations.length, 0);
  await act(async () => answer());
  assert.ok(view.bot());
  const row = view.animations.find((entry) => entry.element.dataset.sessionId === 's1');
  assert.equal(row?.keyframes[0].transform, `translateY(-${2 * ROW_PX}px)`, 'its heading and its row');
});

test('news that leaves every row in its place reads no layout and ends no motion under way', async (t) => {
  const { moveBot, resetBotOrder } = await import('./bot-order-store.ts');
  t.after(resetBotOrder);
  const view = await mountSessionSidebar(t, { count: 20 });
  await view.scrollTo(3 * ROW_PX);
  await view.render({ working: new Set(['s6']) });
  const running = view.animations.filter((entry) => !entry.cancelled);
  assert.ok(running.length > 0, 'a row moved to Working glides the list');
  view.seen.reads = 0;
  // A chat the sidebar does not list has news, then a bot it does not list is moved: the bots are read again, in the
  // same order.
  await view.render({ unread: new Set(['elsewhere']) });
  await act(async () => moveBot(['lead', 'elsewhere'], 'elsewhere', 'lead'));
  assert.deepEqual(
    { reads: view.seen.reads, ended: running.filter((entry) => entry.cancelled).length },
    { reads: 0, ended: 0 }
  );
});

test('a bot arriving while the reader flings the list lands once the fling is over', async (t) => {
  const view = await mountSessionSidebar(t, { count: 20 });
  await view.hideBot(true);
  await view.scrollTo(3 * ROW_PX);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.mock.method(window, 'setTimeout', (...args) => globalThis.setTimeout(...args));
  t.mock.method(window, 'clearTimeout', (id) => globalThis.clearTimeout(id));
  await view.touch('touchstart');
  await view.touch('touchend');
  await view.scrollTo(5 * ROW_PX);
  view.seen.writes = 0;
  await view.hideBot(false);
  assert.deepEqual({ shown: Boolean(view.bot()), writes: view.seen.writes }, { shown: false, writes: 0 });
  await act(async () => t.mock.timers.tick(260));
  assert.ok(view.bot(), 'the list at rest takes it');
});

test('a mid-flight status change cancels the prior animation and continues from live coordinates', async (t) => {
  const view = await mountMotionSidebar(t);
  await view.render({ rows, attention: {} });
  await view.render({ rows, attention: { s3: 'running' } });
  const firstBatch = [...view.animations];
  const firstS3 = firstBatch.find((entry) => entry.element.dataset.sessionId === 's3');
  assert.ok(firstS3);

  // Mid-flight (visualShiftOf reports half of +64 = +32, so s3 is visually at 28 + 32 = 60).
  // s3 now moves to Needs you (top stays 28 as Working unmounts): dy = 60 - 28 = +32.
  await view.render({ rows, attention: { s3: 'needs-you' } });
  assert.equal(firstS3.cancelled, true, 'prior animation cancelled before measuring resting layout');
  const secondBatch = view.animations.slice(firstBatch.length);
  const secondS3 = secondBatch.find((entry) => entry.element.dataset.sessionId === 's3');
  assert.ok(secondS3);
  assert.equal(secondS3.keyframes[0].transform, 'translateY(32px)');

  view.cancel();
  assert.equal(view.scroller().dataset.sidebarMotion, undefined);
});

test('prefers-reduced-motion skips FLIP animations', async (t) => {
  const view = await mountMotionSidebar(t, { reduced: true });
  await view.render({ rows, attention: {} });
  await view.render({ rows, attention: { s3: 'running' } });
  assert.equal(view.animations.length, 0);
});

test('duplicate visible copies of a session match their own surviving elements instead of each other', async (t) => {
  const view = await mountMotionSidebar(t);
  // s1 appears both in Favorites (top = 28) and in Recent (top = 88).
  await view.render({ rows, attention: {}, favorites: ['s1'] });
  const favRow = view.scroller().querySelector('.sidebar-favorites .session-row[data-session-id="s1"]');
  const recentRow = view.scroller().querySelector('section:not(.sidebar-favorites) .session-row[data-session-id="s1"]');
  assert.ok(favRow && recentRow && favRow !== recentRow);

  // s3 moves into Working (inserted between Favorites and Recent):
  // the stationary Favorites copy of s1 stays at y = 28 (must NOT animate from Recent copy's y = 88),
  // while the Recent copy of s1 glides down by -60px.
  await view.render({ rows, attention: { s3: 'running' }, favorites: ['s1'] });
  const favAnim = view.animations.find((entry) => entry.element === favRow);
  const recentAnim = view.animations.find((entry) => entry.element === recentRow);
  assert.equal(favAnim, undefined, 'stationary Favorites copy does not animate from the Recent copy');
  assert.ok(recentAnim, 'shifted Recent copy glides down');
  assert.equal(recentAnim.keyframes[0].transform, 'translateY(-60px)');
});

test('dispatches SIDEBAR_MOTION_SETTLED_EVENT once active category animations finish or cancel', async (t) => {
  const view = await mountMotionSidebar(t);
  await view.render({ rows, attention: {} });
  let settled = 0;
  view.scroller().addEventListener(SIDEBAR_MOTION_SETTLED_EVENT, () => {
    settled += 1;
  });
  await view.render({ rows, attention: { s3: 'running' } });
  assert.equal(settled, 0);
  for (const entry of view.animations) entry.finish();
  assert.equal(settled, 1);
});
