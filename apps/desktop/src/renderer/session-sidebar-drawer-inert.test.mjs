import assert from 'node:assert/strict';
import { test } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

function installDrawerDom(t, { phone }) {
  const { root, document } = installTestDom(t, {
    rootId: 'root',
    expose: ['HTMLElement', 'CustomEvent', 'MutationObserver'],
    globals: {
      ResizeObserver: class {
        observe() {}
        unobserve() {}
        disconnect() {}
      },
    },
  });
  window.HTMLElement.prototype.attachEvent ??= () => {};
  window.HTMLElement.prototype.detachEvent ??= () => {};
  if (phone) document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  return { root, document };
}

async function mount(t, { phone }) {
  const { root, document } = installDrawerDom(t, { phone });
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  let sliding = false;
  const props = {
    sessions: [],
    sessionsReady: true,
    selection: { kind: 'new' },
    onNewTask() {},
    onResumeSession() {},
    async onRenameSession() {},
    async onArchiveSession() {},
    async onDeleteSession() {},
  };
  const render = (open) =>
    act(async () =>
      root.render(
        React.createElement(
          'div',
          {
            className: 'sidebar-drawer-frame',
            ref(frame) {
              if (frame)
                frame.getAnimations = () =>
                  sliding ? [{ transitionProperty: 'transform', playState: 'running' }] : [];
            },
          },
          React.createElement('nav', { className: 'activity-rail' }, [
            React.createElement('button', { key: 'r', type: 'button', 'data-side-view': 'sessions' }, 'rail'),
          ]),
          React.createElement(SessionSidebar, {
            ...props,
            open,
            // biome-ignore lint/correctness/noChildrenProp: props object passed through to createElement
            children: React.createElement('button', { id: 'inside', type: 'button' }, 'in'),
          })
        )
      )
    );
  const frame = () => document.querySelector('.sidebar-drawer-frame');
  const aside = () => document.getElementById('session-sidebar');
  const end = (type) =>
    act(async () => {
      const event = new window.Event(type, { bubbles: true });
      event.propertyName = 'transform';
      frame().dispatchEvent(event);
    });
  return { render, aside, end, document, slide: (value) => (sliding = value) };
}

// On the phone the drawer's content inert is owned by WorkbenchSidePanel's
// usePhoneDrawerReach, never by the sidebar inside it (session-sidebar.tsx).
// These drive the panel.
const twoFrames = () =>
  act(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));

test('phone: a close moves focus out at once and makes the content inert two frames later', async (t) => {
  const { render, aside, document, slide } = await mountPanel(t, { phone: true });
  await render(true);
  assert.equal(aside().hasAttribute('inert'), false);
  document.getElementById('inside').focus();
  assert.equal(document.activeElement.id, 'inside');
  slide(true);
  await render(false);
  assert.equal(aside().hasAttribute('inert'), false, 'not inert in the frame that starts the slide');
  assert.equal(aside().closest('.sidebar-drawer-frame').hasAttribute('data-drawer-shut'), true, 'shut at once');
  assert.equal(aside().getAttribute('aria-hidden'), 'true');
  assert.equal(aside().contains(document.activeElement), false, 'focus left the drawer');
  await twoFrames();
  assert.equal(aside().hasAttribute('inert'), true);
  assert.equal(document.querySelector('.activity-rail').hasAttribute('inert'), true, 'the rail too');
});

test('phone: an open drops inert at once, and a reopen before it landed never goes inert', async (t) => {
  const { render, aside, slide } = await mountPanel(t, { phone: true });
  await render(false);
  await twoFrames();
  assert.equal(aside().hasAttribute('inert'), true, 'a settled closed drawer is inert');
  slide(true);
  await render(true);
  assert.equal(aside().hasAttribute('inert'), false, 'not inert from the open commit');
  assert.equal(aside().closest('.sidebar-drawer-frame').hasAttribute('data-drawer-shut'), false);
  await render(false);
  await render(true);
  await twoFrames();
  assert.equal(aside().hasAttribute('inert'), false, 'the cancelled close left nothing pending');
});

test('phone: a tap stamp opens and closes ahead of the commit', async (t) => {
  const { render, aside, document } = await mountPanel(t, { phone: true });
  await render(false);
  await twoFrames();
  await act(async () => document.documentElement.setAttribute('data-drawer-intent', 'open'));
  assert.equal(aside().hasAttribute('inert'), false, 'the open stamp drops inert before any commit');
  await act(async () => document.documentElement.setAttribute('data-drawer-intent', 'closed'));
  await twoFrames();
  assert.equal(aside().hasAttribute('inert'), true, 'the close stamp makes it inert before any commit');
});

test('desktop: inert follows open at once', async (t) => {
  const { render, aside, slide } = await mount(t, { phone: false });
  slide(true);
  await render(true);
  assert.equal(aside().hasAttribute('inert'), false);
  await render(false);
  assert.equal(aside().hasAttribute('inert'), true);
  await render(true);
  assert.equal(aside().hasAttribute('inert'), false);
});

async function mountPanel(t, { phone }) {
  const { root, document } = installDrawerDom(t, { phone });
  globalThis.CSSTransition = class {};
  t.after(() => {
    delete globalThis.CSSTransition;
  });
  const { WorkbenchSidePanel } = await import('./workbench-side-view-layout.tsx');
  let sliding = false;
  const descriptors = new Map([['sessions', { id: 'sessions', label: 'Sessions', icon: () => null }]]);
  const render = (open) =>
    act(async () =>
      root.render(
        React.createElement(
          'div',
          {
            className: 'sidebar-drawer-frame',
            ref(frame) {
              if (frame)
                frame.getAnimations = () =>
                  sliding
                    ? [Object.assign(new CSSTransition(), { transitionProperty: 'transform', playState: 'running' })]
                    : [];
            },
          },
          React.createElement('nav', { key: 'rail', className: 'activity-rail' }, [
            React.createElement('button', { key: 'r', type: 'button', 'data-side-view': 'sessions' }, 'rail'),
          ]),
          React.createElement(WorkbenchSidePanel, {
            key: 'panel',
            side: 'left',
            open,
            groups: [['sessions']],
            activeRoot: 'sessions',
            descriptors,
            onSelect() {},
            onMoveGroup() {},
            onMoveView() {},
            renderView: () => React.createElement('button', { id: 'inside', type: 'button' }, 'in'),
          })
        )
      )
    );
  const aside = () => document.querySelector('.workbench-side-panel');
  const end = (type) =>
    act(async () => {
      const event = new window.Event(type, { bubbles: true });
      event.propertyName = 'transform';
      document.querySelector('.sidebar-drawer-frame').dispatchEvent(event);
    });
  return { render, aside, end, document, slide: (value) => (sliding = value) };
}

const flipMarker = (document, phone) =>
  act(async () => {
    if (phone) document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
    else document.documentElement.removeAttribute('data-mixdog-mobile-tabs');
  });

test('the sidebar follows a layout flip with unchanged props', async (t) => {
  const { render, aside, end, document, slide } = await mount(t, { phone: false });
  await render(false);
  assert.equal(aside().hasAttribute('inert'), true);
  await flipMarker(document, true);
  assert.equal(aside().hasAttribute('inert'), false, 'phone: the drawer panel owns inert, not the sidebar');
  slide(true);
  await render(true);
  await end('transitionend');
  await render(false);
  assert.equal(aside().hasAttribute('inert'), false, 'phone: the sidebar never takes inert itself');
  await render(true);
  await flipMarker(document, false);
  slide(true);
  await render(false);
  assert.equal(aside().hasAttribute('inert'), true, 'desktop: inert follows open at once');
  await render(true);
  assert.equal(aside().hasAttribute('inert'), false);
});

test('the drawer panel follows a layout flip with unchanged props', async (t) => {
  const { render, aside, document, slide } = await mountPanel(t, { phone: false });
  await render(true);
  slide(true);
  await flipMarker(document, true);
  await render(false);
  assert.equal(aside().hasAttribute('inert'), false, 'phone: not inert in the frame that starts the slide');
  await twoFrames();
  assert.equal(aside().hasAttribute('inert'), true, 'phone: inert once the slide runs');
  await flipMarker(document, false);
  await render(true);
  assert.equal(aside().hasAttribute('inert'), false);
  assert.equal(document.querySelector('.activity-rail').hasAttribute('inert'), false, 'desktop: the rail is left alone');
  await render(false);
  assert.equal(aside().hasAttribute('inert'), true, 'desktop: inert follows open at once');
});

test('phone: the drawer panel keeps its closing display through the close slide and drops it at the end', async (t) => {
  const { render, aside, end, slide } = await mountPanel(t, { phone: true });
  await render(true);
  slide(true);
  await render(false);
  assert.equal(aside().hidden, true);
  assert.equal(aside().getAttribute('aria-hidden'), 'true');
  assert.equal(aside().dataset.closing, 'true', 'the existing closing display is kept');
  await end('transitionend');
  assert.equal(aside().dataset.closing, undefined);
});

test('desktop: the panel keeps inert tied to open at once', async (t) => {
  const { render, aside, slide } = await mountPanel(t, { phone: false });
  slide(true);
  await render(true);
  assert.equal(aside().hasAttribute('inert'), false);
  await render(false);
  assert.equal(aside().hasAttribute('inert'), true);
  await render(true);
  assert.equal(aside().hasAttribute('inert'), false);
});
