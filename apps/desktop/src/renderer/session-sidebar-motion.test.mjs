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

  function Sidebar({ rows, attention, favorites = [], open = true, panelActive = false, sessionsReady = true }) {
    const scrollerRef = React.useRef(null);
    const placementRef = React.useRef(undefined);
    placementRef.current = placeStatusSessions(rows, (id) => attention[id] ?? '', ALL, placementRef.current);
    const statusPlacement = placementRef.current;
    const rowOrder = rows.map((row) => row.id);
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
            React.createElement('div', { key: row.id, className: 'session-row', 'data-session-id': row.id }, row.id)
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
