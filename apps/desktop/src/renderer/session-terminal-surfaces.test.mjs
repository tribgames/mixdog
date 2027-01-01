import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['HTMLElement'],
});
dom.window.HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
  let fixed = null;
  if (this.classList.contains('main-panel')) fixed = { left: 10, top: 0, right: 1010, bottom: 700 };
  else if (this.classList.contains('pane-side-dock-header')) fixed = { left: 600, top: 0, right: 1010, bottom: 48 };
  if (fixed) {
    return {
      ...fixed,
      x: fixed.left,
      y: fixed.top,
      width: fixed.right - fixed.left,
      height: fixed.bottom - fixed.top,
      toJSON() {
        return this;
      },
    };
  }
  const visible = this.classList.contains('session-terminal-slot');
  return {
    x: visible ? 40 : 0,
    y: visible ? 20 : 0,
    left: visible ? 40 : 0,
    top: visible ? 20 : 0,
    right: visible ? 760 : 0,
    bottom: visible ? 500 : 0,
    width: visible ? 720 : 0,
    height: visible ? 480 : 0,
    toJSON() {
      return this;
    },
  };
};

const {
  SessionTerminalParkingHost,
  SessionTerminalSlot,
  reportingTerminalDisposer,
  sessionTerminalId,
  useSessionTerminalSurfaces,
} = await import('./session-terminal-surfaces.tsx');
const { UNSEEN_PAGE_MS } = await import('../shared/unseen-time.ts');
const renderFixture = (props) =>
  React.createElement(
    'div',
    {
      className: 'terminal-surface-fixture',
      'data-cwd': props.cwd,
      'data-active': props.active ? 'true' : 'false',
      'data-foreground': props.foreground ? 'true' : 'false',
      'data-parked': props.parked ? 'true' : 'false',
      'data-attach-only': props.attachOnly ? 'true' : 'false',
      'data-expanded': props.expanded ? 'true' : 'false',
      onClick: props.onToggleExpanded,
    },
    React.createElement('button', { type: 'button', className: 'terminal-fixture-key' })
  );

function Harness({ sessionId, active, cwd, disposeTerminal, onController, docked = false, exiting = false }) {
  const controller = useSessionTerminalSurfaces(renderFixture, disposeTerminal);
  React.useEffect(() => {
    onController?.(controller);
  }, [controller, onController]);
  const slot = React.createElement(SessionTerminalSlot, {
    controller,
    sessionId,
    active,
    foreground: active,
    cwd,
    exiting,
  });
  return React.createElement(
    React.Fragment,
    null,
    React.createElement(SessionTerminalParkingHost, { controller }),
    docked
      ? React.createElement(
          'div',
          { className: 'main-panel' },
          React.createElement(
            'div',
            { className: 'pane-side-dock' },
            React.createElement('div', { className: 'pane-side-dock-header' }),
            slot
          )
        )
      : slot
  );
}

test('a hidden session terminal releases its root and container without disposing its PTY, and remounts when shown again', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const disposed = [];
  let mounts = 0;
  let unmounts = 0;
  function TrackedFixture(props) {
    React.useEffect(() => {
      mounts += 1;
      return () => {
        unmounts += 1;
      };
    }, []);
    return renderFixture(props);
  }
  function TrackedHarness({ sessionId, active, cwd }) {
    const controller = useSessionTerminalSurfaces(
      (props) => React.createElement(TrackedFixture, props),
      (terminalId) => disposed.push(terminalId)
    );
    return React.createElement(
      React.Fragment,
      null,
      React.createElement(SessionTerminalParkingHost, { controller }),
      React.createElement(SessionTerminalSlot, {
        controller,
        sessionId,
        active,
        foreground: active,
        cwd,
      })
    );
  }
  try {
    await act(async () =>
      root.render(
        React.createElement(TrackedHarness, {
          sessionId: 'alpha',
          active: true,
          cwd: 'C:/alpha',
        })
      )
    );
    const container = document.querySelector('.session-terminal-surface-container');
    assert.ok(container);
    assert.equal(container.style.width, '720px');
    assert.equal(container.style.height, '480px');
    assert.equal(container.querySelector('.terminal-surface-fixture').dataset.cwd, 'C:/alpha');
    assert.equal(container.querySelector('.terminal-surface-fixture').dataset.active, 'true');
    assert.equal(mounts, 1);
    assert.equal(unmounts, 0);

    await act(async () =>
      root.render(
        React.createElement(TrackedHarness, {
          sessionId: 'alpha',
          active: false,
          cwd: 'C:/alpha',
        })
      )
    );
    assert.equal(document.querySelector('.session-terminal-surface-container'), null);
    assert.equal(unmounts, 1, 'hiding the terminal unmounts its dedicated React root');
    assert.deepEqual(disposed, [], 'hiding the terminal keeps the backend PTY alive');

    await act(async () =>
      root.render(
        React.createElement(TrackedHarness, {
          sessionId: 'alpha',
          active: true,
          cwd: 'C:/alpha',
        })
      )
    );
    const reopened = document.querySelector('.session-terminal-surface-container');
    assert.ok(reopened);
    assert.notEqual(reopened, container);
    assert.equal(reopened.dataset.parked, 'false');
    assert.equal(reopened.style.width, '720px');
    assert.equal(reopened.style.height, '480px');
    assert.equal(mounts, 2);
    assert.deepEqual(disposed, []);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test("a closing sheet's terminal keeps its pixels but is inert, aria-hidden, unfocused and inactive from the close commit", async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const props = { sessionId: 'exit', cwd: 'C:/exit' };
  try {
    await act(async () => root.render(React.createElement(Harness, { ...props, active: true })));
    const container = document.querySelector('.session-terminal-surface-container');
    const fixture = container.querySelector('.terminal-surface-fixture');
    const key = container.querySelector('.terminal-fixture-key');
    key.focus();
    assert.equal(document.activeElement, key);

    // The close commit: the sheet still slides, carrying the surface.
    await act(async () => root.render(React.createElement(Harness, { ...props, active: true, exiting: true })));
    assert.equal(container.dataset.parked, 'false', 'still placed over the sliding slot');
    assert.equal(container.style.left, '40px');
    assert.equal(container.hasAttribute('inert'), true);
    assert.equal(container.getAttribute('aria-hidden'), 'true');
    assert.notEqual(document.activeElement, key, 'focus inside is let go');
    assert.equal(fixture.dataset.active, 'false', 'no focus hold, keys or fits');
    assert.equal(fixture.dataset.foreground, 'false');

    // Reopened mid-close: interactive again.
    await act(async () => root.render(React.createElement(Harness, { ...props, active: true })));
    assert.equal(container.hasAttribute('inert'), false);
    assert.equal(container.hasAttribute('aria-hidden'), false);
    assert.equal(fixture.dataset.active, 'true');
    assert.equal(fixture.dataset.foreground, 'true');

    // The exit ends: surface is unmounted and removed from the DOM.
    await act(async () => root.render(React.createElement(Harness, { ...props, active: true, exiting: true })));
    await act(async () => root.render(React.createElement(Harness, { ...props, active: false })));
    assert.equal(document.querySelector('.session-terminal-surface-container'), null);

    // A genuine reopen mounts a fresh interactive surface.
    await act(async () => root.render(React.createElement(Harness, { ...props, active: true })));
    const reopened = document.querySelector('.session-terminal-surface-container');
    assert.ok(reopened);
    assert.equal(reopened.hasAttribute('inert'), false);
    assert.equal(reopened.hasAttribute('aria-hidden'), false);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('a terminal prepared at its icon and never opened ends by itself; one that is opened stays', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  let controller = null;
  const render = (active) =>
    act(async () =>
      root.render(
        React.createElement(Harness, {
          sessionId: 'warm',
          active,
          cwd: 'C:/warm',
          onController: (value) => {
            controller = value;
          },
        })
      )
    );
  const pass = (ms) => act(async () => t.mock.timers.tick(ms));
  const prepared = () => document.querySelectorAll('.session-terminal-surface-container').length;
  try {
    await render(false);
    await act(async () => controller.prewarm('warm'));
    assert.equal(prepared(), 1);
    await pass(UNSEEN_PAGE_MS - 1);
    await act(async () => controller.prewarm('warm'));
    await pass(UNSEEN_PAGE_MS - 1);
    assert.equal(prepared(), 1, 'the pointer came back to the icon meanwhile');
    await pass(1);
    assert.equal(prepared(), 0);

    await act(async () => controller.prewarm('warm'));
    await render(true);
    await pass(UNSEEN_PAGE_MS);
    assert.equal(prepared(), 1);
    assert.equal(document.querySelector('.terminal-surface-fixture').dataset.active, 'true');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('releasing a session removes its surface and disposes its terminal identity', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const disposed = [];
  let controller = null;
  try {
    await act(async () =>
      root.render(
        React.createElement(Harness, {
          sessionId: 'alpha',
          active: true,
          cwd: 'C:/alpha',
          disposeTerminal: (terminalId) => disposed.push(terminalId),
          onController: (value) => {
            controller = value;
          },
        })
      )
    );
    assert.ok(document.querySelector('.session-terminal-surface-container'));
    assert.ok(controller);

    await act(async () => controller.release('alpha'));

    assert.equal(document.querySelector('.session-terminal-surface-container'), null);
    assert.deepEqual(disposed, [sessionTerminalId('alpha')]);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('releasing a session with no surface still disposes its terminal identity', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const disposed = [];
  let controller = null;
  try {
    await act(async () =>
      root.render(
        React.createElement(Harness, {
          sessionId: 'beta',
          active: false,
          cwd: 'C:/beta',
          disposeTerminal: (terminalId) => disposed.push(terminalId),
          onController: (value) => {
            controller = value;
          },
        })
      )
    );
    assert.equal(document.querySelector('.session-terminal-surface-container'), null);
    await act(async () => controller.release('beta'));
    assert.deepEqual(disposed, [sessionTerminalId('beta')]);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('a rejected terminal dispose is reported, not left unhandled', async () => {
  const failure = new Error('dispose failed');
  const reports = [];
  const dispose = reportingTerminalDisposer(
    () => Promise.reject(failure),
    (phase, error) => reports.push([phase, error])
  );
  dispose('term-x');
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(reports, [['unhandled-rejection', failure]]);
});
