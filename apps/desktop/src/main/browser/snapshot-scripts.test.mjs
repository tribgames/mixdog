import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import { browserRefPointExpression, browserSnapshotExpression } from './snapshot-scripts.ts';

function refPointHarness() {
  const dom = new JSDOM(
    '<!doctype html><button id="target"><span id="child">Run</span></button>' +
      '<div id="ancestor"><span id="nested">Nested target</span></div>' +
      '<a id="link" href="/destination">Destination</a>' +
      '<a id="equivalent" href="/destination">Destination duplicate</a>' +
      '<div id="overlay">Blocking dialog</div>',
    { runScripts: 'outside-only', url: 'https://example.test/' }
  );
  const { window } = dom;
  window.requestAnimationFrame = (callback) => setTimeout(() => callback(Date.now()), 0);
  window.cancelAnimationFrame = (timer) => clearTimeout(timer);
  const target = window.document.querySelector('#target');
  const child = window.document.querySelector('#child');
  const ancestor = window.document.querySelector('#ancestor');
  const nested = window.document.querySelector('#nested');
  const link = window.document.querySelector('#link');
  const equivalent = window.document.querySelector('#equivalent');
  const overlay = window.document.querySelector('#overlay');
  target.scrollIntoView = () => {};
  target.getBoundingClientRect = () => ({
    x: 10,
    y: 20,
    left: 10,
    top: 20,
    right: 110,
    bottom: 60,
    width: 100,
    height: 40,
    toJSON() {
      return this;
    },
  });
  window.__mixdogAgentSnapshot = {
    id: 'p1-s1',
    refs: new Map([['p1-s1-e1', { element: target, frames: [] }]]),
  };
  return { dom, window, target, child, ancestor, nested, link, equivalent, overlay };
}

test('browser ref clicks accept the target tree, reject overlays, and never alias generations', async () => {
  const harness = refPointHarness();
  try {
    harness.window.document.elementFromPoint = () => harness.child;
    const point = await harness.window.eval(browserRefPointExpression('p1-s1-e1'));
    assert.equal(point.x, 60);
    assert.equal(point.y, 40);

    harness.window.__mixdogAgentSnapshot = {
      id: 'p1-s1',
      refs: new Map([['p1-s1-e1', { element: harness.nested, frames: [] }]]),
    };
    harness.nested.scrollIntoView = () => {};
    harness.nested.getBoundingClientRect = harness.target.getBoundingClientRect;
    harness.window.document.elementFromPoint = () => harness.ancestor;
    const arbitraryAncestor = await harness.window.eval(browserRefPointExpression('p1-s1-e1'));
    assert.equal(arbitraryAncestor.error, 'covered');

    harness.window.__mixdogAgentSnapshot = {
      id: 'p1-s1',
      refs: new Map([['p1-s1-e1', { element: harness.link, frames: [] }]]),
    };
    harness.link.scrollIntoView = () => {};
    harness.link.getBoundingClientRect = harness.target.getBoundingClientRect;
    harness.window.document.elementFromPoint = () => harness.equivalent;
    const equivalent = await harness.window.eval(browserRefPointExpression('p1-s1-e1'));
    assert.equal(equivalent.x, 60);
    assert.equal(equivalent.y, 40);

    harness.window.__mixdogAgentSnapshot = {
      id: 'p1-s1',
      refs: new Map([['p1-s1-e1', { element: harness.target, frames: [] }]]),
    };
    harness.window.document.elementFromPoint = () => harness.overlay;
    const covered = await harness.window.eval(browserRefPointExpression('p1-s1-e1'));
    assert.equal(covered.error, 'covered');
    assert.match(covered.covering, /Blocking dialog/);

    harness.window.__mixdogAgentSnapshot = {
      id: 'p1-s2',
      refs: new Map([['p1-s2-e1', { element: harness.overlay, frames: [] }]]),
    };
    const stale = await harness.window.eval(browserRefPointExpression('p1-s1-e1'));
    assert.equal(stale.error, 'stale');
  } finally {
    harness.dom.window.close();
  }
});

test('semantic snapshots include shadow controls, omit password values, and bind generated refs', () => {
  const dom = new JSDOM(
    '<!doctype html><title>Demo</title><button id="plain">Run</button>' +
      '<label for="secret">Password</label><input id="secret" type="password" value="do-not-leak">' +
      `<div id="custom" role="button" aria-expanded="${'expanded '.repeat(100)}">Custom</div><div id="host"></div>`,
    { runScripts: 'outside-only', pretendToBeVisual: true, url: 'https://example.com/app' }
  );
  const { window } = dom;
  try {
    Object.defineProperty(window.Element.prototype, 'getBoundingClientRect', {
      configurable: true,
      value() {
        const index = [...this.ownerDocument.querySelectorAll('*')].indexOf(this);
        return {
          left: 10,
          top: Math.max(0, index * 20),
          right: 130,
          bottom: Math.max(20, index * 20 + 20),
          width: 120,
          height: 20,
          x: 10,
          y: Math.max(0, index * 20),
          toJSON() {
            return this;
          },
        };
      },
    });
    const host = window.document.querySelector('#host');
    const shadow = host.attachShadow({ mode: 'open' });
    const shadowButton = window.document.createElement('button');
    shadowButton.textContent = 'Shadow action';
    shadow.append(shadowButton);

    const payload = window.eval(
      browserSnapshotExpression({
        snapshotId: 'p7-s3',
        maxElements: 10,
        textChars: 500,
      })
    );
    assert.equal(payload.snapshotId, 'p7-s3');
    assert.ok(payload.elements.some((entry) => entry.name === 'Shadow action'));
    assert.ok(payload.elements.every((entry) => entry.ref.startsWith('p7-s3-e')));
    const password = payload.elements.find((entry) => entry.name === 'Password');
    assert.ok(password);
    assert.equal(password.sensitive, true);
    assert.equal(password.value, '');
    assert.doesNotMatch(JSON.stringify(payload), /do-not-leak/);
    const custom = payload.elements.find((entry) => entry.name === 'Custom');
    assert.ok(custom.states.every((state) => state.length <= 89));
    assert.ok(window.__mixdogAgentSnapshot.refs.has(payload.elements[0].ref));
  } finally {
    dom.window.close();
  }
});

test('a snapshot id and a query with quotes, backslashes and template marks stay data in the page script', () => {
  const dom = new JSDOM('<!doctype html><button>Run</button>', { runScripts: 'outside-only' });
  try {
    const snapshotId = 'p"4\'-s</script>';
    const payload = dom.window.eval(browserSnapshotExpression({ snapshotId, query: 'a"b\\c`\x24{x}`' }));
    assert.equal(payload.snapshotId, snapshotId);
    assert.deepEqual([...payload.elements], []);
  } finally {
    dom.window.close();
  }
});
