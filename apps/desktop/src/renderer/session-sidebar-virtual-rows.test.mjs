import assert from 'node:assert/strict';
import { test } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const COUNT = 320;

function catalog() {
  return Array.from({ length: COUNT }, (_, i) => ({
    id: `s-${i}`,
    title: `Session ${i}`,
    preview: '',
    updatedAt: COUNT - i,
    activityAt: COUNT - i,
    messageCount: 1,
    cwd: '',
    classification: 'task',
    projectPath: null,
    working: false,
  }));
}

/** Row pitch the list assumes before it can measure (jsdom has no layout). */
const PITCH = 32;
/** The deep selection reveals Recent down to s-100; s-101.. stay paged out. */
const SELECTED = 's-100';

/** The sidebar over a 320-session catalog, Recent revealed to SELECTED, with a
 *  scroller whose scrollTop/clientHeight the test drives. */
async function mountSidebar(t, handlers = {}) {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'CustomEvent'] });
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const props = {
    open: true,
    sessions: catalog(),
    sessionsReady: true,
    selection: { kind: 'session', id: SELECTED },
    onNewTask() {},
    onResumeSession() {},
    async onRenameSession() {},
    async onArchiveSession() {},
    async onFavoriteSession() {},
    async onDeleteSession() {},
    ...handlers,
  };
  const render = (extra = {}) =>
    act(async () => root.render(React.createElement(SessionSidebar, { ...props, ...extra })));
  await render();
  const scroller = document.querySelector('.session-sidebar-sessions .session-sidebar-scroll');
  let top = 0;
  Object.defineProperty(scroller, 'scrollTop', {
    configurable: true,
    get: () => top,
    set: (value) => {
      top = value;
    },
  });
  Object.defineProperty(scroller, 'clientHeight', { configurable: true, get: () => window.innerHeight });
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const scrollToRow = async (index) => {
    top = index * PITCH;
    await act(async () => scroller.dispatchEvent(new window.Event('scroll')));
    await settle();
  };
  const row = (id) => document.querySelector(`.recent-session-list .session-row[data-session-id="${id}"]`);
  const mountedIds = () =>
    [...document.querySelectorAll('.recent-session-list .session-row[data-session-id]')].map(
      (element) => element.dataset.sessionId
    );
  return { document, window, render, settle, scrollToRow, row, mountedIds, scrollTop: () => top };
}

const key = (window, target, init) =>
  act(async () => {
    const event = new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
    target.dispatchEvent(event);
    key.last = event;
  });

test('the origin row of a session menu stays mounted while the menu is open and after', async (t) => {
  const list = await mountSidebar(t);
  const { document, window } = list;
  const rightClick = (id) =>
    act(async () =>
      list
        .row(id)
        .dispatchEvent(
          new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 5, clientY: 5 })
        )
    );
  const menuItem = (label) =>
    [...document.querySelectorAll('[role^="menuitem"]')].find((item) => item.textContent === label);
  // A pointer menu: the row never takes focus, only the menu pin holds it.
  await rightClick('s-5');
  assert.ok(menuItem('Rename'), 'the menu is open');
  // Scrolling dismisses the menu and moves the window far past the origin.
  await list.scrollToRow(80);
  assert.equal(list.row('s-6'), null, 'the window moved away from the origin');
  assert.ok(list.row('s-5'), 'the origin row stays mounted');

  // A keyboard menu (Shift+F10) hands focus back to its origin row on close,
  // wherever the window is by then.
  await list.scrollToRow(0);
  const main = list.row('s-7').querySelector('.session-row-main');
  await act(async () => main.focus());
  await key(window, main, { key: 'F10', shiftKey: true });
  await list.settle();
  assert.ok(menuItem('Rename'));
  await list.scrollToRow(80);
  assert.ok(main.isConnected, 'the origin row is the same mounted element');
  assert.equal(document.activeElement, main, 'focus returned to the origin row');

  // Rename from the menu runs after the menu has closed and still finds its row.
  await rightClick('s-7');
  await act(async () => menuItem('Rename').click());
  await list.settle();
  assert.ok(list.row('s-7')?.classList.contains('editing'), 'Rename from the menu opens on its row');
});

test('Tab and Shift+Tab cross the window edge onto the next logical row', async (t) => {
  const list = await mountSidebar(t);
  const { document, window } = list;
  const ids = list.mountedIds();
  const lastMounted = ids.filter((id) => Number(id.slice(2)) < 100).at(-1);
  const edge = Number(lastMounted.slice(2));
  const next = `s-${edge + 1}`;
  assert.equal(list.row(next), null, 'the next row is outside the window');
  // From the last stop of the edge row (its archive action), Tab mounts and
  // focuses the next row's first stop.
  const archive = list.row(lastMounted).querySelector('.session-row-archive');
  await act(async () => archive.focus());
  await key(window, archive, { key: 'Tab' });
  assert.equal(key.last.defaultPrevented, true);
  assert.equal(document.activeElement, list.row(next)?.querySelector('.session-row-main'));
  assert.ok(list.scrollTop() > 0, 'the list scrolls the newly focused row into view');

  // Scroll the window well past both rows: the focused row stays (pinned),
  // its previous neighbour is released.
  await list.scrollToRow(edge + 40);
  assert.ok(list.row(next), 'the focused row stays mounted');
  assert.equal(list.row(lastMounted), null);
  // Shift+Tab from its first stop mounts the previous row and lands on its
  // last stop (a nested action button).
  await key(window, document.activeElement, { key: 'Tab', shiftKey: true });
  assert.equal(key.last.defaultPrevented, true);
  assert.equal(document.activeElement, list.row(lastMounted)?.querySelector('.session-row-archive'));
  assert.equal(list.scrollTop(), edge * PITCH, 'the previous row scrolls into view');
  // Inside a row and between mounted neighbours, Tab stays native.
  await key(window, document.activeElement, { key: 'Tab', shiftKey: true });
  assert.equal(key.last.defaultPrevented, false);
});

test('an inline rename near the window edge survives scrolling, IME composition included', async (t) => {
  const renamed = [];
  const list = await mountSidebar(t, {
    async onRenameSession(id, title) {
      renamed.push([id, title]);
    },
  });
  const { window } = list;
  const edgeRow = list
    .mountedIds()
    .filter((id) => Number(id.slice(2)) < 100)
    .at(-1);
  await act(async () =>
    list
      .row(edgeRow)
      .querySelector('.session-row-main')
      .dispatchEvent(new window.MouseEvent('dblclick', { bubbles: true, cancelable: true }))
  );
  const input = () => list.row(edgeRow)?.querySelector('.session-title-input');
  assert.equal(input()?.disabled, false, 'the rename editor is open');
  await act(async () => {
    input().dispatchEvent(new window.CompositionEvent('compositionstart', { bubbles: true }));
    input().value = '세션 이름';
    input().dispatchEvent(new window.InputEvent('input', { bubbles: true, isComposing: true }));
  });
  await list.scrollToRow(90);
  assert.ok(list.row(edgeRow)?.classList.contains('editing'), 'the edited row stays mounted mid-composition');
  // Enter that confirms the composition is not a commit.
  await key(window, input(), { key: 'Enter', isComposing: true });
  assert.deepEqual(renamed, []);
  await act(async () => input().dispatchEvent(new window.CompositionEvent('compositionend', { bubbles: true })));
  await key(window, input(), { key: 'Enter' });
  assert.deepEqual(renamed, [[edgeRow, '세션 이름']]);
});

test('dragging a row across the window edge keeps its source and reorders the full list', async (t) => {
  const list = await mountSidebar(t);
  const { window } = list;
  const dataTransfer = { setData() {}, getData: () => '', setDragImage() {}, effectAllowed: '', dropEffect: '' };
  const fire = (element, type) => {
    const event = new window.Event(type, { bubbles: true, cancelable: true });
    Object.assign(event, { dataTransfer, clientY: 10, clientX: 0 });
    element.dispatchEvent(event);
  };
  await act(async () => fire(list.row('s-3'), 'dragstart'));
  await list.scrollToRow(80);
  assert.ok(list.row('s-3'), 'the drag source stays mounted');
  assert.equal(list.row('s-3').dataset.dragging, 'true');
  assert.equal(list.row('s-4'), null, 'its neighbours left the window');
  assert.ok(list.row('s-90'), 'the drop target mounted');
  // The pointer sits on the target's upper half: the drop lands before it.
  list.row('s-90').getBoundingClientRect = () => ({ top: 0, bottom: 32, height: 32, left: 0, right: 200 });
  await act(async () => {
    fire(list.row('s-90'), 'dragover');
    fire(list.row('s-90'), 'drop');
    fire(list.row('s-3'), 'dragend');
  });
  const stored = JSON.parse(window.localStorage.getItem('mixdog:session-sidebar-session-custom-order')).recent;
  const all = catalog().map((session) => session.id);
  const expected = all.filter((id) => id !== 's-3');
  expected.splice(expected.indexOf('s-90'), 0, 's-3');
  assert.deepEqual(stored, expected, 'dropped before s-90; the paged-out tail keeps its order');
});

test('an unread or running session far down Recent moves into its status group with its mark', async (t) => {
  const list = await mountSidebar(t);
  assert.equal(list.row('s-80'), null);
  await list.render({ unreadSessionIds: new Set(['s-80']), workingSessionIds: new Set(['s-81']) });
  const grouped = (group, id) =>
    list.document.querySelector(`[data-status-group="${group}"] .session-row[data-session-id="${id}"]`);
  assert.ok(grouped('needs', 's-80')?.querySelector('.session-row-unread-dot'), 'unread, under 확인 필요');
  assert.ok(grouped('working', 's-81')?.classList.contains('working'), 'running, under 작업 중');
  assert.equal(list.document.querySelectorAll('[data-session-id="s-80"], [data-session-id="s-81"]').length, 2);
});

test('a long Recent list mounts only the rows near the viewport', async () => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><div id="root"></div>',
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator', 'CustomEvent'],
  });
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const { createRoot } = await import('react-dom/client');
  const root = createRoot(document.getElementById('root'));
  const sessions = catalog();
  const props = {
    open: true,
    sessions,
    sessionsReady: true,
    selection: { kind: 'new' },
    onNewTask() {},
    onResumeSession() {},
    async onRenameSession() {},
    async onArchiveSession() {},
    async onFavoriteSession() {},
    async onDeleteSession() {},
  };
  const render = async (extra = {}) =>
    act(async () => root.render(React.createElement(SessionSidebar, { ...props, ...extra })));
  const rows = () => [...document.querySelectorAll('.recent-session-list .session-row[data-session-id]')];
  const scroller = () => document.querySelector('.session-sidebar-sessions .session-sidebar-scroll');
  try {
    // A selection deep in the catalog reveals the list down to it, but the
    // window stays bounded and the selected row itself stays mounted.
    const deep = sessions[COUNT - 5].id;
    await render({ selection: { kind: 'session', id: deep } });
    const mounted = rows();
    assert.ok(mounted.length < 80, `bounded window, got ${mounted.length}`);
    assert.ok(
      mounted.some((row) => row.dataset.sessionId === deep),
      'the selected row is mounted'
    );
    assert.ok(
      mounted.some((row) => row.dataset.sessionId === sessions[0].id),
      'the top of the list is mounted'
    );
    assert.ok(document.querySelector('.recent-session-list .session-list-spacer'));

    // Scrolling moves the window: rows far below mount, the top ones leave.
    let top = 0;
    Object.defineProperty(scroller(), 'scrollTop', {
      configurable: true,
      get: () => top,
      set: (value) => {
        top = value;
      },
    });
    top = 150 * 32;
    await act(async () => scroller().dispatchEvent(new dom.window.Event('scroll')));
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
    const scrolled = rows().map((row) => row.dataset.sessionId);
    assert.ok(scrolled.includes('s-150'), 'rows at the new offset are mounted');
    assert.ok(!scrolled.includes('s-0'), 'rows far above are released');
    assert.ok(scrolled.length < 80);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('a long later branch of a split project windows against its own first row', async (t) => {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'CustomEvent'] });
  let top = 0;
  // jsdom has no layout: stack the project's rows, spacers and sub-headings in
  // document order (the other sections have no box) (31px rows, 28px sub-headings, spacers at their height, a 1px gap
  // between) below a 100px lead, shifted up by the scroller's scrollTop.
  const boxed = 'section[aria-label="P"] :is(.session-row, .session-list-spacer, .session-subheading)';
  const heightOf = (element) => {
    if (element.classList.contains('session-row')) return 31;
    if (element.classList.contains('session-subheading')) return 28;
    return Number.parseFloat(element.style.height) || 0;
  };
  window.HTMLElement.prototype.getBoundingClientRect = function rect() {
    if (!this.matches(boxed)) return { top: 0, bottom: 0, height: 0, left: 0, right: 0, width: 0, x: 0, y: 0 };
    let offset = 100 - top;
    for (const node of document.querySelectorAll(boxed)) {
      if (node === this) break;
      offset += heightOf(node) + 1;
    }
    const height = heightOf(this);
    return { top: offset, bottom: offset + height, height, left: 0, right: 200, width: 200, x: 0, y: offset };
  };
  const workspace = (worktreeId, branch) => ({ projectPath: '/p', repoCommonDir: null, cwd: '/p', worktreeId, branch });
  const session = (id, activityAt, branch, worktreeId) => ({
    ...catalog()[0],
    id,
    title: id,
    activityAt,
    updatedAt: activityAt,
    classification: 'project',
    projectPath: '/p',
    cwd: '/p',
    workspace: workspace(worktreeId, branch),
  });
  const MAIN = 20;
  const sessions = [
    ...Array.from({ length: MAIN }, (_, i) => session(`m-${i}`, 1000 - i, 'main', null)),
    ...Array.from({ length: 60 }, (_, i) => session(`f-${i}`, 500 - i, 'feat/x', 'w1')),
  ];
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  await act(async () =>
    root.render(
      React.createElement(SessionSidebar, {
        open: true,
        sessions,
        sessionsReady: true,
        selection: { kind: 'new' },
        projects: [{ name: 'P', path: '/p', alias: null }],
        onNewTask() {},
        onResumeSession() {},
        async onRenameSession() {},
        async onArchiveSession() {},
        async onFavoriteSession() {},
        async onDeleteSession() {},
      })
    )
  );
  const scroller = document.querySelector('.session-sidebar-sessions .session-sidebar-scroll');
  Object.defineProperty(scroller, 'scrollTop', { configurable: true, get: () => top, set: (value) => (top = value) });
  Object.defineProperty(scroller, 'clientHeight', { configurable: true, get: () => window.innerHeight });
  const mounted = () =>
    [...document.querySelectorAll('section[aria-label="P"] .session-row[data-session-id]')].map(
      (element) => element.dataset.sessionId
    );
  assert.ok(mounted().includes('f-0'), 'the later branch starts windowed at its top');
  // The later branch's row 40 sits 40 slots below its first row; everything in
  // front of that row (Recent, main's rows, both sub-headings) is above it.
  const origin = document
    .querySelector('section[aria-label="P"] .session-row[data-session-id="f-0"]')
    .getBoundingClientRect().top;
  top = origin + 40 * 32;
  await act(async () => scroller.dispatchEvent(new window.Event('scroll')));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const ids = mounted();
  for (let i = 40; i < 46; i += 1) assert.ok(ids.includes(`f-${i}`), `f-${i} is mounted at the viewport top`);
  assert.ok(!ids.includes('f-0'), 'rows far above are released');
  assert.ok(ids.filter((id) => id.startsWith('m-')).length === MAIN, 'the short main list stays whole');
});

test('a windowed list replays measurement after category motion settles with no subsequent catalog update', async (t) => {
  const { root, document, window } = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator', 'HTMLElement'],
  });
  const { VirtualSessionRows } = await import('./session-sidebar-virtual-rows.tsx');
  const { SIDEBAR_MOTION_SETTLED_EVENT } = await import('./session-sidebar-motion.ts');
  const items = Array.from({ length: 120 }, (_, index) => ({ key: `r-${index}`, sessionId: `r-${index}` }));
  let listOrigin = 0;
  let scrollTop = 0;
  let scroller = null;
  const nativeRect = window.HTMLElement.prototype.getBoundingClientRect;
  window.HTMLElement.prototype.getBoundingClientRect = function rect() {
    if (this === scroller) return { top: 0, bottom: 320, left: 0, right: 200, height: 320 };
    const id = this.dataset?.sessionId;
    if (id?.startsWith('r-')) {
      const index = Number(id.slice(2));
      const top = listOrigin + index * 32 - scrollTop;
      return { top, bottom: top + 31, left: 0, right: 200, height: 31 };
    }
    return nativeRect.call(this);
  };
  function Harness({ version }) {
    const scrollerRef = React.useRef(null);
    return React.createElement(
      'div',
      { ref: scrollerRef, className: 'session-sidebar-scroll', 'data-version': version },
      React.createElement(
        'nav',
        { className: 'session-list' },
        React.createElement(VirtualSessionRows, {
          items: [...items],
          scrollerRef,
          pinnedIds: new Set(),
          renderItem: (item) =>
            React.createElement(
              'div',
              { key: item.key, className: 'session-row', 'data-session-id': item.sessionId },
              item.sessionId
            ),
        })
      )
    );
  }
  const render = (version) => act(async () => root.render(React.createElement(Harness, { version })));
  await render(1);
  scroller = document.querySelector('.session-sidebar-scroll');
  Object.defineProperty(scroller, 'scrollTop', {
    configurable: true,
    get: () => scrollTop,
    set: (value) => {
      scrollTop = value;
    },
  });
  Object.defineProperty(scroller, 'clientHeight', { configurable: true, get: () => 320 });

  // Shift the list downward (as if status groups appeared above it) while
  // category FLIP motion is active: measurement defers instead of reading
  // mid-glide transforms, then replays automatically when motion settles with
  // NO subsequent render.
  listOrigin = 960;
  scroller.dataset.sidebarMotion = '1';
  await render(2);

  // Scroll to row 40 of the shifted list (960 + 40 * 32 = 2240):
  // before motion settles, origin is still 0 (so row 70 is mounted, not row 40).
  scrollTop = 960 + 40 * 32;
  await act(async () => {
    scroller.dispatchEvent(new window.Event('scroll'));
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
  const mountedBeforeSettle = () =>
    [...document.querySelectorAll('.session-row[data-session-id]')].map((el) => el.dataset.sessionId);
  assert.ok(!mountedBeforeSettle().includes('r-40'), 'deferred while motion is active');

  // Motion ends: VirtualSessionRows replays measurement with no new catalog update.
  delete scroller.dataset.sidebarMotion;
  await act(async () => {
    scroller.dispatchEvent(new window.Event(SIDEBAR_MOTION_SETTLED_EVENT));
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
  const mountedAfterSettle = mountedBeforeSettle();
  assert.ok(
    mountedAfterSettle.includes('r-40'),
    `expected r-40 mounted at updated origin, got ${mountedAfterSettle.slice(0, 6)}`
  );
});
