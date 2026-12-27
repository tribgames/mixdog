import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import test from 'node:test';

import React, { act, useLayoutEffect } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['HTMLElement'],
});
// React DOM detects input-event support at import time.
const { createRoot } = await import('react-dom/client');
dom.window.HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
  if (this.classList.contains('main-panel')) {
    return { x: 0, y: 20, left: 0, top: 20, right: 1000, bottom: 720, width: 1000, height: 700 };
  }
  if (this.classList.contains('session-browser-slot')) {
    return {
      x: 80,
      y: 40,
      left: 80,
      top: 40,
      right: 720,
      bottom: 520,
      width: 640,
      height: 480,
      toJSON() {
        return this;
      },
    };
  }
  return {
    x: 0,
    y: 0,
    left: 0,
    top: 0,
    right: 0,
    bottom: 0,
    width: 0,
    height: 0,
    toJSON() {
      return this;
    },
  };
};

// Apply styles when their owning module imports them, not by preloading the
// lazy browser stylesheet. This exercises the cold host's real CSS boundary.
const cssLoader = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (!specifier.endsWith('.css')) return nextResolve(specifier, context);
    const css = readFileSync(new URL(specifier, context.parentURL), 'utf8');
    const source = `const style = document.createElement("style");
      style.textContent = ${JSON.stringify(css)};
      document.head.append(style);`;
    return { url: `data:text/javascript,${encodeURIComponent(source)}`, shortCircuit: true };
  },
});
const { SessionBrowserParkingHost, SessionBrowserSlot, useSessionBrowserSurfaces } = await import(
  './session-browser-surfaces.tsx'
);
cssLoader.deregister();
const { sessionSideDockEntryForSession } = await import('./session-side-surface-policy.ts');

const renderFixture = (props) =>
  React.createElement(
    'div',
    {
      className: 'browser-surface-fixture',
      'data-active': props.active ? 'true' : 'false',
      'data-foreground': props.foreground ? 'true' : 'false',
      'data-parked': props.parked ? 'true' : 'false',
    },
    React.createElement(
      'button',
      {
        type: 'button',
        onClick: props.onToggleExpanded,
        'aria-label': props.expanded ? 'Restore browser' : 'Expand browser',
      },
      'size'
    )
  );

let browserController;

function Harness({ show }) {
  const controller = useSessionBrowserSurfaces(renderFixture);
  browserController = controller;
  useLayoutEffect(() => {
    controller.ensure('alpha');
  }, [controller]);
  return React.createElement(
    React.Fragment,
    null,
    React.createElement(SessionBrowserParkingHost, { controller }),
    show
      ? React.createElement(SessionBrowserSlot, {
          controller,
          sessionId: 'alpha',
          active: true,
          foreground: true,
        })
      : null
  );
}

const paneBrowserEntry = {
  open: true,
  view: 'sourceControl',
  surface: 'browser',
  diff: null,
};

function SessionSwitchHarness({ sessionId, revealedSessions }) {
  const controller = useSessionBrowserSurfaces(renderFixture);
  const entry = sessionSideDockEntryForSession(paneBrowserEntry, sessionId, revealedSessions ? 'browser' : null);
  const browserActive = entry.open && entry.surface === 'browser';
  return React.createElement(
    React.Fragment,
    null,
    React.createElement(SessionBrowserParkingHost, { controller }),
    React.createElement(SessionBrowserSlot, {
      controller,
      sessionId,
      active: browserActive,
      foreground: browserActive,
    })
  );
}

test('one session browser root moves between parking and dock without replacement', async () => {
  const host = document.createElement('main');
  host.className = 'main-panel';
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Harness, { show: false })));
    const container = document.querySelector('.session-browser-surface-container');
    assert.ok(container);
    assert.ok(container.parentElement.classList.contains('session-browser-parking-host'));
    assert.equal(container.querySelector('.browser-surface-fixture').dataset.parked, 'true');
    assert.deepEqual(
      [container.hasAttribute('inert'), container.getAttribute('aria-hidden')],
      [true, 'true'],
      'a parked page is never interactive'
    );

    await act(async () => root.render(React.createElement(Harness, { show: true })));
    assert.deepEqual([container.hasAttribute('inert'), container.hasAttribute('aria-hidden')], [false, false]);
    assert.equal(document.querySelector('.session-browser-surface-container'), container);
    assert.ok(container.parentElement.classList.contains('session-browser-parking-host'));
    assert.equal(container.dataset.parked, 'false');
    assert.equal(container.style.left, '80px');
    assert.equal(container.style.width, '640px');
    assert.equal(container.querySelector('.browser-surface-fixture').dataset.active, 'true');
    assert.equal(container.querySelector('.browser-surface-fixture').dataset.foreground, 'true');
    const page = container.querySelector('.browser-surface-fixture');
    await act(async () => container.querySelector('button').click());
    assert.equal(container.style.width, '1000px');
    assert.equal(container.style.height, '700px');
    assert.equal(container.style.top, '20px');
    assert.equal(container.querySelector('.browser-surface-fixture'), page);
    assert.equal(container.querySelector('button').getAttribute('aria-label'), 'Restore browser');
    await act(async () => container.querySelector('button').click());
    assert.equal(container.style.width, '640px');
    assert.equal(container.style.height, '480px');
    await act(async () => container.querySelector('button').click());

    await act(async () => root.render(React.createElement(Harness, { show: false })));
    assert.equal(document.querySelector('.session-browser-surface-container'), container);
    assert.ok(container.parentElement.classList.contains('session-browser-parking-host'));
    assert.equal(container.querySelector('.browser-surface-fixture').dataset.parked, 'true');
    assert.equal(container.hasAttribute('inert'), true, 'parked after a close: inert again');
    await act(async () => root.render(React.createElement(Harness, { show: true })));
    assert.equal(container.hasAttribute('inert'), false, 'the reopen restores it');
    assert.equal(container.style.width, '640px', 'reopening a folded browser restores its dock size');

    await act(async () => browserController.release('alpha'));
    assert.equal(document.querySelector('.session-browser-surface-container'), null);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('switching sessions parks the old Browser without creating one for the new session', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(
        React.createElement(SessionSwitchHarness, {
          sessionId: 'alpha',
          revealedSessions: true,
        })
      )
    );
    const alpha = document.querySelector('.session-browser-surface-container[data-browser-session-id="alpha"]');
    assert.ok(alpha);
    assert.ok(alpha.parentElement.classList.contains('session-browser-parking-host'));
    assert.equal(alpha.dataset.parked, 'false');

    await act(async () =>
      root.render(
        React.createElement(SessionSwitchHarness, {
          sessionId: 'beta',
          revealedSessions: false,
        })
      )
    );
    assert.ok(alpha.parentElement.classList.contains('session-browser-parking-host'));
    assert.equal(alpha.dataset.parked, 'true');
    assert.equal(document.querySelector('.session-browser-surface-container[data-browser-session-id="beta"]'), null);

    await act(async () =>
      root.render(
        React.createElement(SessionSwitchHarness, {
          sessionId: 'alpha',
          revealedSessions: true,
        })
      )
    );
    assert.equal(document.querySelector('.session-browser-surface-container[data-browser-session-id="alpha"]'), alpha);
    assert.ok(alpha.parentElement.classList.contains('session-browser-parking-host'));
    assert.equal(alpha.dataset.parked, 'false');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
