import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import test from 'node:test';
import React, { act, useState } from 'react';

import { VISUALIZE_FEEDBACK_TAG } from '../shared/visualize-feedback.ts';
import { installTestDom } from './test-support/test-dom.mjs';

/** Live resize observers: a test lays the pane out anew and calls them. */
const resizeObservers = new Set();
class FakeResizeObserver {
  constructor(callback) {
    this.callback = callback;
  }
  observe() {
    resizeObservers.add(this);
  }
  disconnect() {
    resizeObservers.delete(this);
  }
}

// The panel window's own activation must not matter any more: keep it on.
installTestDom(null, {
  html: '<html><body></body></html>',
  jsdom: { pretendToBeVisual: true },
  expose: [
    'requestAnimationFrame',
    'cancelAnimationFrame',
    'HTMLVideoElement',
    'HTMLIFrameElement',
    'HTMLTextAreaElement',
    'HTMLInputElement',
  ],
  globals: {
    navigator: { userAgent: 'node', userActivation: { isActive: true } },
    ResizeObserver: FakeResizeObserver,
  },
});
/** Gestures main saw, per pane: each choice must spend one. */
const gestures = [];
const consumed = [];
window.mixdogDesktop = {
  async visualizeConsumeGesture(target) {
    consumed.push(target);
    const index = gestures.findIndex((gesture) => JSON.stringify(gesture) === JSON.stringify(target));
    if (index < 0) return false;
    gestures.splice(index, 1);
    return true;
  },
};
const { createRoot } = await import('react-dom/client');
const {
  captureVisualizeElementCrop,
  captureVisualizeRegionCrop,
  requestVisualizeDescription,
  useVisualizeFeedbackBridge,
  VisualizeCommentLayer,
} = await import('./VisualizeFeedback.tsx');
const { resetVisualizeFeedback, visualizeFeedbackFor } = await import('./visualize-feedback-store.ts');
const { resetVisualizeChoiceProposals, VISUALIZE_PROPOSAL_MIN_INTERVAL_MS } = await import(
  './visualize-feedback-gate.ts'
);
const consumeGesture = window.mixdogDesktop.visualizeConsumeGesture;

// jsdom marks every script-dispatched event untrusted; a real user click is
// stood in for by dispatching through jsdom's internals with the flag set.
const jsdomUtils = createRequire(import.meta.url)('jsdom/lib/jsdom/living/generated/utils.js');
async function userEvent(node, event) {
  const impl = jsdomUtils.implForWrapper(event);
  impl.isTrusted = true;
  await act(async () => jsdomUtils.implForWrapper(node)._dispatch(impl));
}
const mouse = (type, init = {}) => new window.MouseEvent(type, { bubbles: true, cancelable: true, button: 0, ...init });
const userClick = (node, init) => {
  assert.ok(
    node.matches('[data-trusted-click]'),
    'a control that needs the user’s own click says so (touch-gestures.ts)'
  );
  return userEvent(node, mouse('click', init));
};
async function type(textarea, text) {
  const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set;
  await act(async () => {
    setter.call(textarea, text);
    textarea.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
}
const sized = (node, left, top, width, height) => {
  node.getBoundingClientRect = () => ({ left, top, width, height, right: left + width, bottom: top + height });
};
async function scriptClick(node) {
  await act(async () => node.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true })));
}

const tab = {
  id: 'v1',
  label: 'Mockup',
  revision: 0,
  panes: [{ kind: 'html', label: 'index.html', target: 'site/index.html', url: '', file: 'site/index.html' }],
};
const tagged = (message) => ({ ...message, [VISUALIZE_FEEDBACK_TAG]: 1 });
const pick = {
  selector: 'h1',
  label: 'h1',
  html: '<h1>x</h1>',
  styles: {},
  box: { x: 0, y: 0, width: 10, height: 10 },
  view: { x: 0, y: 0, width: 10, height: 10 },
  masks: [],
};
// The real timer: a test that moves the product's clock still gets a real turn here.
const { setTimeout: realSetTimeout } = globalThis;
const settle = () => act(async () => new Promise((resolve) => realSetTimeout(resolve, 0)));

async function mount(t, comment, shown = tab) {
  resetVisualizeFeedback();
  resetVisualizeChoiceProposals();
  window.mixdogDesktop.visualizeConsumeGesture = consumeGesture;
  gestures.length = 0;
  consumed.length = 0;
  const exits = [];
  function Harness() {
    const [body, setBody] = useState(null);
    useVisualizeFeedbackBridge({ sessionId: 's1', tab: shown, body, comment, setComment: (on) => exits.push(on) });
    return React.createElement(
      'div',
      { ref: setBody },
      React.createElement(
        'div',
        { 'data-visualize-pane': '0' },
        React.createElement(
          'div',
          { className: 'visualize-pane-content' },
          React.createElement('iframe', { title: 'page' }),
          React.createElement(VisualizeCommentLayer, {
            sessionId: 's1',
            tab: shown,
            pane: shown.panes[0],
            index: 0,
            comment,
          })
        )
      )
    );
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Harness)));
  const frame = host.querySelector('iframe');
  const toPage = [];
  const onPost = new Set();
  frame.contentWindow.postMessage = (message) => {
    toPage.push(message);
    for (const seen of onPost) seen();
  };
  /** Resolves once the page has been told to show its marks again after the last shot. */
  const marksShown = () =>
    new Promise((resolve) => {
      const check = () => {
        if (toPage.findLast((message) => message.type === 'hide' || message.type === 'show')?.type !== 'show') return;
        onPost.delete(check);
        resolve();
      };
      onPost.add(check);
      check();
    });
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    resetVisualizeFeedback();
  });
  const fromPage = async (message, source = frame.contentWindow) => {
    await act(async () => window.dispatchEvent(new window.MessageEvent('message', { data: tagged(message), source })));
    await settle();
  };
  return { host, frame, toPage, fromPage, exits, marksShown };
}

test('a page cannot make a pin: unsolicited answers and old-style pins are dropped, untrusted clicks ask nothing', async (t) => {
  const { host, toPage, fromPage } = await mount(t, true);
  const layer = host.querySelector('.visualize-region-layer.is-commenting');
  assert.ok(layer, 'Comment mode lays the panel layer over the page');

  await fromPage({ type: 'picked', id: 'guessed', pick });
  await fromPage({ type: 'pin', pin: { ...pick, note: 'forged' } });
  assert.equal(host.querySelector('.visualize-region-note'), null, 'no note box without a request');
  assert.deepEqual(visualizeFeedbackFor('s1').pins, []);

  await act(async () => layer.dispatchEvent(new window.MouseEvent('click', { bubbles: true, clientX: 3, clientY: 3 })));
  assert.equal(
    toPage.some((message) => message.type === 'pick'),
    false,
    'a script-dispatched click is not a user click'
  );
});

const choice = { type: 'choice', group: 'layout', choice: 'b', label: 'Two columns', selected: true };
const here = { sessionId: 's1', tabId: 'v1', pane: 0 };
const bar = (host) => host.querySelector('.visualize-choice-confirm');
const buttons = (host) => bar(host).querySelectorAll('button');
const queued = () => visualizeFeedbackFor('s1').choices.map((entry) => [entry.group, entry.choice, entry.file]);

test('a gesture main saw in that pane queues one choice directly; a burst after it only proposes', async (t) => {
  const { host, fromPage } = await mount(t, false);
  // A gesture in another pane cannot be spent here.
  gestures.push({ ...here, pane: 1 });
  gestures.push(here);
  await fromPage(choice);
  assert.deepEqual(consumed.at(-1), here);
  assert.deepEqual(queued(), [['layout', 'b', 'site/index.html']]);
  assert.equal(bar(host), null, 'no bar when the gesture was seen');

  await fromPage({ ...choice, group: 'theme', choice: 'dark', label: 'Dark' });
  assert.equal(queued().length, 1, 'the same gesture is not spent twice');
  assert.match(bar(host).textContent, /Dark/);

  // From some other window: ignored whatever its shape, and no gesture is spent.
  gestures.push(here);
  const spent = consumed.length;
  await fromPage({ ...choice, group: 'x' }, window);
  assert.equal(consumed.length, spent);
});

test('without a gesture the panel asks: only a trusted click on its own button queues the choice', async (t) => {
  let now = Math.ceil(performance.now());
  t.mock.method(performance, 'now', () => now);
  const { host, fromPage } = await mount(t, false);
  // The user is typing in the composer; the page proposes on its own.
  await fromPage(choice);
  assert.deepEqual(queued(), [], 'nothing queued from the page alone');
  assert.equal(bar(host).querySelector('.visualize-choice-confirm-text').textContent, 'Choose Two columns?');
  const [confirm] = buttons(host);

  await scriptClick(confirm);
  assert.deepEqual(queued(), [], 'a script-made click does not confirm');
  assert.ok(bar(host), 'the bar stays');

  await userClick(confirm);
  assert.deepEqual(queued(), [['layout', 'b', 'site/index.html']]);
  assert.equal(bar(host), null);

  // A paired remote client has no gesture source at all: same bar, same rule.
  window.mixdogDesktop.visualizeConsumeGesture = undefined;
  now += VISUALIZE_PROPOSAL_MIN_INTERVAL_MS;
  await fromPage({ ...choice, group: 'theme', choice: 'dark', label: 'Dark' });
  assert.match(bar(host).textContent, /Choose Dark\?/);
  await userClick(buttons(host)[0]);
  assert.deepEqual(queued().at(-1), ['theme', 'dark', 'site/index.html']);
});

test('a proposal flood updates the bar at most once per interval, and Cancel resets the page marks', async (t) => {
  let now = Math.ceil(performance.now());
  t.mock.method(performance, 'now', () => now);
  const { host, fromPage, toPage } = await mount(t, false);
  await fromPage(choice);
  const before = toPage.length;
  for (let i = 0; i < 5; i += 1) await fromPage({ ...choice, choice: `c${i}`, label: `Flood ${i}` });
  assert.match(bar(host).textContent, /Two columns/, 'the bar is not replaced inside the interval');
  assert.ok(
    toPage.slice(before).filter((message) => message.type === 'state' && Array.isArray(message.choices)).length >= 5,
    'every dropped proposal puts the page marks back'
  );

  // Past the interval the latest proposal replaces the bar.
  now += VISUALIZE_PROPOSAL_MIN_INTERVAL_MS;
  await fromPage({ ...choice, choice: 'a', label: 'One column' });
  assert.match(bar(host).textContent, /One column/);
  assert.equal(host.querySelectorAll('.visualize-choice-confirm').length, 1, 'one bar per pane');

  const marks = toPage.length;
  await scriptClick(buttons(host)[1]);
  assert.equal(bar(host), null);
  assert.deepEqual(queued(), []);
  const { nouns, ...reset } = toPage.at(-1);
  assert.deepEqual(reset, { type: 'state', comment: false, markers: [], choices: [], [VISUALIZE_FEEDBACK_TAG]: 1 });
  assert.equal(nouns.button, 'Button', 'the page gets the element nouns for its hover label');
  assert.ok(toPage.length > marks);
});

test('a crop re-describes the element: only the answer to its own request counts, within a short wait', async (t) => {
  const { frame, toPage, fromPage } = await mount(t, false);
  // The wait runs on a clock this test moves: delivering the answers below can
  // take longer than the wait on a loaded machine without running it out.
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const asking = requestVisualizeDescription(frame, 'h1');
  const request = toPage.at(-1);
  assert.equal(request.type, 'describe');
  assert.equal(request.selector, 'h1');
  assert.match(request.id, /^[0-9a-f]{32}$/);
  await fromPage({ type: 'picked', id: 'other', pick: { ...pick, masks: [], masksOverflow: false } });
  await fromPage({ type: 'picked', id: request.id, pick: { ...pick, selector: 'h1' } }, window);
  const fresh = { ...pick, masks: [{ x: 1, y: 1, width: 2, height: 2 }] };
  await fromPage({ type: 'picked', id: request.id, pick: fresh });
  const answer = await asking;
  assert.deepEqual(answer.masks, fresh.masks);
  assert.equal(answer.masksOverflow, false);

  // No answer: null after the wait, so no crop.
  const unanswered = requestVisualizeDescription(frame, 'h1');
  t.mock.timers.runAll();
  assert.equal(await unanswered, null);
});

test('a crop is kept only if the page answers the same before and after the shot', async (t) => {
  const { frame } = await mount(t, false);
  frame.getBoundingClientRect = () => ({ left: 0, top: 0, width: 400, height: 300, right: 400, bottom: 300 });
  const view = { x: 10, y: 20, width: 100, height: 40 };
  const pinned = { ...pick, selector: 'form', view, box: view, masksOverflow: false };
  const mask = { x: 12, y: 22, width: 50, height: 10 };
  const describe = (overrides = {}) => ({ ...pinned, masks: [mask], ...overrides });
  /** The page's answers to successive describe requests (undefined: silent). */
  let answers = [];
  frame.contentWindow.postMessage = (message) => {
    if (message.type !== 'describe') return;
    const answer = answers.shift();
    if (!answer) return;
    setTimeout(() =>
      window.dispatchEvent(
        new window.MessageEvent('message', {
          data: tagged({ type: 'picked', id: message.id, pick: answer }),
          source: frame.contentWindow,
        })
      )
    );
  };
  const shots = [];
  const capture = async (area, masks) => {
    shots.push({ area, masks });
    return { data: 'PNG', mimeType: 'image/png', width: 1, height: 1 };
  };
  const crop = () => captureVisualizeElementCrop(frame, pinned, capture);

  answers = [describe(), describe()];
  assert.equal((await crop())?.data, 'PNG', 'unchanged page: the crop stays');
  assert.deepEqual(shots[0].masks, [mask], 'shot with the fresh pre-capture masks');

  for (const [label, after] of [
    ['a secret field appeared during the shot', describe({ masks: [mask, { ...mask, y: 40 }] })],
    ['a mask moved', describe({ masks: [{ ...mask, x: 13 }] })],
    ['the element moved', describe({ view: { ...view, y: 21 } })],
    ['the page box changed', describe({ box: { ...view, x: 11 } })],
    ['too many secret fields now', describe({ masks: [], masksOverflow: true })],
    ['another element answers', describe({ selector: 'main' })],
    ['no answer after the shot', undefined],
  ]) {
    answers = [describe(), after];
    assert.equal(await crop(), null, label);
  }

  // Before the shot: overflow, or no answer, means nothing is captured at all.
  const taken = shots.length;
  answers = [describe({ masks: [], masksOverflow: true })];
  assert.equal(await crop(), null);
  answers = [];
  assert.equal(await crop(), null);
  assert.equal(shots.length, taken);
});

test('a page reports its tweaks: controls appear, overrides reach the page, a malformed block is sent back to be logged', async (t) => {
  const { resetVisualizeTweakStore, setVisualizeTweakValue, visualizePaneTweaks } = await import(
    './visualize-tweaks-store.ts'
  );
  resetVisualizeTweakStore();
  const { toPage, fromPage } = await mount(t, false);
  const raw = JSON.stringify([{ id: 'accent', type: 'color', var: '--accent', default: '#3b82f6' }]);
  const tweakMessages = () =>
    toPage.filter((message) => message.type === 'tweaks' || message.type === 'tweaks-problem');

  await fromPage({ type: 'tweaks', raw });
  const [accent] = visualizePaneTweaks('s1', 'v1', 0);
  assert.equal(accent?.id, 'accent');
  // Nothing moved yet: the page gets removals (its own CSS stands).
  assert.deepEqual(tweakMessages().at(-1).ops, [{ var: '--accent', value: null }]);

  await act(async () => {
    setVisualizeTweakValue('s1', 'v1', 0, 0, accent, '#2f6fed');
  });
  assert.deepEqual(tweakMessages().at(-1).ops, [{ var: '--accent', value: '#2f6fed' }], 'a change is applied live');

  // A malformed block: no controls, and the page is told to log the reason.
  await fromPage({ type: 'tweaks', raw: '[{"id":"x"}]' });
  assert.deepEqual(visualizePaneTweaks('s1', 'v1', 0), []);
  assert.match(tweakMessages().at(-1).reason, /control "x" type must be/);
  assert.equal(tweakMessages().at(-1).type, 'tweaks-problem');

  // Not from this pane's page: ignored.
  await fromPage({ type: 'tweaks', raw }, window);
  assert.deepEqual(visualizePaneTweaks('s1', 'v1', 0), []);
});

/** Waits, inside act, for a pin's crop attempt to end (`ended` resolves at its
 *  last step), then one turn for what that step leaves queued. */
const cropSettled = (ended) =>
  act(async () => {
    await ended;
    await new Promise((resolve) => realSetTimeout(resolve, 0));
  });
const card = (host) => host.querySelector('.visualize-region-note');
const button = (host, text) => [...card(host).querySelectorAll('button')].find((node) => node.textContent === text);

test('an element click opens a card with a human title and crumbs that widen the target; the pin keeps no selector label', async (t) => {
  const { host, frame, toPage, fromPage, marksShown } = await mount(t, true);
  const layer = host.querySelector('.visualize-region-layer');
  sized(layer, 0, 0, 400, 300);
  sized(frame, 0, 0, 400, 300);
  const save = {
    ...pick,
    selector: '#save',
    role: 'button',
    name: 'Save',
    view: { x: 300, y: 250, width: 60, height: 24 },
    masksOverflow: false,
    path: [{ selector: '#card', role: 'section', name: 'Settings' }],
    child: { selector: '#save > span', role: 'text', name: 'Save' },
  };
  await userClick(layer, { clientX: 310, clientY: 260 });
  const asked = toPage.findLast((message) => message.type === 'pick');
  assert.deepEqual([asked.x, asked.y], [310, 260]);
  await fromPage({ type: 'picked', id: asked.id, pick: save });
  assert.equal(card(host).querySelector('.visualize-region-note-label').textContent, 'Button · Save');
  assert.equal(card(host).querySelector('.visualize-region-note-number').textContent, '1');
  assert.deepEqual(
    [...card(host).querySelectorAll('.visualize-region-crumbs button')].map((node) => [
      node.textContent,
      node.className,
    ]),
    [
      ['Section', ''],
      ['Button', 'is-current'],
      ['Text', ''],
    ]
  );
  // jsdom lays nothing out: the card is measured 0 tall, so it fits below.
  assert.deepEqual([card(host).style.left, card(host).style.top], ['104px', '284px']);
  assert.deepEqual(toPage.findLast((message) => message.type === 'select').selector, '#save');

  await type(card(host).querySelector('textarea'), 'Bigger');
  await userClick(card(host).querySelector('.visualize-region-crumbs button'));
  const widen = toPage.at(-1);
  assert.deepEqual([widen.type, widen.selector], ['describe', '#card']);
  await fromPage({
    type: 'picked',
    id: widen.id,
    pick: { ...save, selector: '#card', role: 'section', name: 'Settings', path: [], child: null },
  });
  assert.equal(card(host).querySelector('.visualize-region-note-label').textContent, 'Section · Settings');
  assert.equal(card(host).querySelector('textarea').value, 'Bigger', 'widening keeps the note');

  await act(async () => button(host, 'Add').click());
  const [pin] = visualizeFeedbackFor('s1').pins;
  assert.equal(pin.label, 'Section · Settings');
  assert.deepEqual(
    { ...pin.target, html: undefined, styles: undefined },
    { type: 'element', selector: '#card', html: undefined, styles: undefined, box: save.box, path: [] }
  );
  assert.equal(card(host), null);
  await cropSettled(marksShown());
  assert.equal(visualizeFeedbackFor('s1').pins[0].image, undefined, 'no capture here: the pin stays, without a crop');

  // Clicking the pinned element reopens its card: edit, then delete.
  await userClick(layer, { clientX: 20, clientY: 20 });
  await fromPage({
    type: 'picked',
    id: toPage.findLast((message) => message.type === 'pick').id,
    pick: { ...save, selector: '#card' },
  });
  assert.equal(card(host).querySelector('textarea').value, 'Bigger');
  await type(card(host).querySelector('textarea'), 'Much bigger');
  await act(async () => button(host, 'Save').click());
  assert.equal(visualizeFeedbackFor('s1').pins[0].note, 'Much bigger');
  await userClick(layer, { clientX: 20, clientY: 20 });
  await fromPage({
    type: 'picked',
    id: toPage.findLast((message) => message.type === 'pick').id,
    pick: { ...save, selector: '#card' },
  });
  await act(async () => button(host, 'Delete').click());
  assert.deepEqual(visualizeFeedbackFor('s1').pins, []);
});

test('a region crop of an HTML page masks its secret fields and needs the same answer after the shot', async (t) => {
  const { frame } = await mount(t, false);
  sized(frame, 10, 20, 400, 300);
  const mask = { x: 5, y: 5, width: 20, height: 10 };
  let answers = [];
  frame.contentWindow.postMessage = (message) => {
    if (message.type !== 'measure') return;
    const answer = answers.shift();
    if (answer)
      setTimeout(() =>
        window.dispatchEvent(
          new window.MessageEvent('message', {
            data: tagged({ type: 'measured', id: message.id, ...answer }),
            source: frame.contentWindow,
          })
        )
      );
  };
  const shots = [];
  const capture = async (area, masks) => {
    shots.push({ area, masks });
    return { data: 'PNG', mimeType: 'image/png', width: 1, height: 1 };
  };
  const area = { x: 0, y: 0, width: 100, height: 50 };
  const same = { count: 1, masks: [mask], masksOverflow: false };
  answers = [same, same];
  assert.equal((await captureVisualizeRegionCrop(frame, area, capture))?.data, 'PNG');
  assert.deepEqual(shots[0], { area: { x: 10, y: 20, width: 100, height: 50 }, masks: [{ ...mask, x: 15, y: 25 }] });
  answers = [same, { ...same, masks: [] }];
  assert.equal(await captureVisualizeRegionCrop(frame, area, capture), null, 'a field changed during the shot');
  answers = [{ count: 1, masks: [], masksOverflow: true }];
  const taken = shots.length;
  assert.equal(await captureVisualizeRegionCrop(frame, area, capture), null, 'too many secret fields: no shot');
  assert.equal(shots.length, taken);
});
