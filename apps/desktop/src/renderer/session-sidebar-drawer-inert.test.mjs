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

// On the phone the drawer's content inert is owned by WorkbenchSidePanel's
// usePhoneDrawerReach, never by the sidebar inside it (session-sidebar.tsx).
// These drive the panel.
const twoFrames = () =>
  act(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));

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
