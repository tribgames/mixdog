import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import {
  BROWSER_BOUND_DROP_GUARD_INSTALL,
  BROWSER_BOUND_DROP_GUARD_TAKE,
  BROWSER_DROP_GUARD_AIM,
} from './file-drop.ts';

function dispatch(window, target, type) {
  const event = new window.Event(type, { bubbles: true, cancelable: true });
  target.dispatchEvent(event);
  return event;
}

/** A document with the approved zone and another zone, both taking drops. */
function zones() {
  const dom = new JSDOM('<!doctype html><div id="zone"><span id="inner">Zone</span></div><div id="other">Other</div>', {
    runScripts: 'outside-only',
  });
  const { window } = dom;
  const took = [];
  for (const id of ['zone', 'other']) {
    const element = window.document.getElementById(id);
    element.addEventListener('dragover', (event) => event.preventDefault());
    element.addEventListener('drop', (event) => {
      event.preventDefault();
      took.push(id);
    });
  }
  return { dom, window, took, element: (id) => window.document.getElementById(id) };
}

/** The guard's report, as a plain object of this realm. */
const take = (window) => ({ ...window.eval(BROWSER_BOUND_DROP_GUARD_TAKE) });
const aim = (window, element) => window.Function(`return (${BROWSER_DROP_GUARD_AIM})`)().call(element);

test('an approved upload drop that lands elsewhere is blocked before the page sees it', () => {
  const page = zones();
  try {
    page.window.eval(BROWSER_BOUND_DROP_GUARD_INSTALL);
    aim(page.window, page.element('zone'));
    const drop = dispatch(page.window, page.element('other'), 'drop');
    assert.deepEqual(page.took, [], 'the other zone never got the files');
    assert.equal(drop.defaultPrevented, true, 'and the browser does not open the file');
    assert.deepEqual(take(page.window), { accepted: false, strayed: true });
  } finally {
    page.dom.window.close();
  }
});

test('a frame without the approved target blocks every drop of an approved upload', () => {
  const page = zones();
  try {
    page.window.eval(BROWSER_BOUND_DROP_GUARD_INSTALL);
    assert.equal(dispatch(page.window, page.element('zone'), 'dragover').defaultPrevented, true);
    dispatch(page.window, page.element('zone'), 'drop');
    assert.deepEqual(page.took, []);
    assert.deepEqual(take(page.window), { accepted: false, strayed: true });
    assert.deepEqual(take(page.window), { accepted: false, strayed: false }, 'removed once read');
    assert.equal(aim(page.window, page.element('zone')), false, 'nothing to aim once removed');
  } finally {
    page.dom.window.close();
  }
});
