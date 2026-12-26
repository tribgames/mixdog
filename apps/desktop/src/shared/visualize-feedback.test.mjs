import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import {
  MAX_VISUALIZE_MASKS,
  VISUALIZE_FEEDBACK_TAG,
  visualizeFeedbackPageMessage,
  visualizeFeedbackScriptFor,
  withVisualizeFeedbackScript,
} from './visualize-feedback.ts';
import { visualizeSoundScriptFor } from './visualize-sound.ts';

const LONG_TOKEN = 'a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8s9T0';
const OPENAI_KEY = 'sk-proj1234567890abcdefXYZ';
const tag = { [VISUALIZE_FEEDBACK_TAG]: 1 };

/** A page with the feedback script installed, posting to a recorder. The
 *  overlay's shadow root is opened (test only) so its marks can be read. */
function page(t, body, url = undefined) {
  const dom = new JSDOM(`<!doctype html><html><head><title>x</title></head><body>${body}</body></html>`, {
    runScripts: 'outside-only',
    pretendToBeVisual: true,
    ...(url ? { url } : {}),
  });
  t.after(() => dom.window.close());
  const { window } = dom;
  const sent = [];
  window.__panel = { postMessage: (message) => sent.push(JSON.parse(JSON.stringify(message))) };
  const attach = window.Element.prototype.attachShadow;
  window.Element.prototype.attachShadow = function (init) {
    const root = attach.call(this, { ...init, mode: 'open' });
    window.__overlay = root;
    return root;
  };
  assert.equal(window.eval(visualizeFeedbackScriptFor('window.__panel')), true);
  // A second injection (a re-attach on the same page) is a no-op.
  assert.equal(window.eval(visualizeFeedbackScriptFor('window.__panel')), true);
  const api = window.__mixdogVisualizeFeedback;
  const click = (node) => node.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true }));
  const frames = () => new Promise((resolve) => setTimeout(resolve, 80));
  /** The element the page reports under a point. */
  const at = (node) => {
    window.document.elementFromPoint = () => node;
  };
  return {
    window,
    document: window.document,
    sent,
    api,
    click,
    frames,
    at,
    overlay: () => window.__overlay,
    drawn: () => [...window.__overlay.querySelectorAll('.num')].map((number) => number.textContent),
  };
}

const box = (left, top, width, height) => () => ({
  left,
  top,
  width,
  height,
  right: left + width,
  bottom: top + height,
});

test('the page script announces itself and stays out of a top-level window', async (t) => {
  const { sent, document, frames } = page(t, '<p>hi</p>');
  await frames();
  assert.deepEqual(sent, [
    { type: 'ready', ...tag },
    { type: 'tweaks', raw: null, ...tag },
  ]);
  // The default selected style is the first (lowest-priority) sheet, zero specificity.
  const style = document.head.firstElementChild;
  assert.equal(style.getAttribute('data-mixdog-visualize'), '');
  assert.match(style.textContent, /:where\(\[data-choice\]\[data-choice-selected\]\)/);

  const top = new JSDOM('<p>x</p>', { runScripts: 'outside-only' });
  t.after(() => top.window.close());
  assert.equal(top.window.eval(visualizeFeedbackScriptFor('window')), false);
});

test('a press on the page focuses its frame, also when the page cancels the press', (t) => {
  const { window, document } = page(t, '<canvas id="game"></canvas>');
  const game = document.getElementById('game');
  // A game cancels the press (no selection, no drag): the browser's own focus move goes with it.
  game.addEventListener('pointerdown', (event) => event.preventDefault());
  let focused = false;
  let calls = 0;
  window.document.hasFocus = () => focused;
  window.focus = () => {
    calls += 1;
    focused = true;
  };
  const press = () => game.dispatchEvent(new window.Event('pointerdown', { bubbles: true, cancelable: true }));
  assert.equal(press(), false, 'the page still cancels its own press');
  assert.equal(calls, 1, 'the frame takes the keyboard');
  press();
  assert.equal(calls, 1, 'a frame that has the keyboard is left alone');
});

test('a web link the frame may not show is handed to the panel instead of navigating the pane', async (t) => {
  const { document, sent, api, frames } = page(
    t,
    `<a id="web" href="https://example.com/">web</a>
     <a id="blank" href="next.html" target="_blank">new window</a>
     <a id="own" href="next.html">own page</a>
     <a id="mail" href="mailto:a@example.com">mail</a>
     <a id="handled" href="https://example.org/">handled</a>`,
    'http://127.0.0.1:5000/tok/index.html'
  );
  await frames();
  sent.length = 0;
  document.getElementById('handled').addEventListener('click', (event) => event.preventDefault());
  const press = (id, init = {}) =>
    document
      .getElementById(id)
      .dispatchEvent(new document.defaultView.MouseEvent('click', { bubbles: true, cancelable: true, ...init }));
  assert.equal(press('web'), false, 'the navigation is cancelled');
  assert.equal(press('blank', { ctrlKey: true }), false);
  assert.equal(press('own'), true, 'its own pages still navigate in place');
  assert.equal(press('mail'), true);
  press('handled');
  assert.deepEqual(sent, [
    { type: 'link', url: 'https://example.com/', external: false, ...tag },
    { type: 'link', url: 'http://127.0.0.1:5000/tok/next.html', external: true, ...tag },
  ]);
  sent.length = 0;
  api.apply({ type: 'state', comment: true, markers: [] });
  assert.equal(press('web'), true, 'Comment mode leaves the click to the pin layer');
  assert.deepEqual(sent, []);

  assert.deepEqual(visualizeFeedbackPageMessage({ type: 'link', url: 'https://example.com/a', external: 1, ...tag }), {
    type: 'link',
    url: 'https://example.com/a',
    external: false,
  });
  assert.equal(visualizeFeedbackPageMessage({ type: 'link', url: 'javascript:alert(1)', ...tag }), null);
  assert.equal(visualizeFeedbackPageMessage({ type: 'link', url: 'file:///C:/secret.txt', ...tag }), null);
});

test('the page never makes a pin: it only describes the element under a pick point, redacted', async (t) => {
  const { document, sent, api, click, frames, at, overlay } = page(
    t,
    `<main><div class="toolbar">
      <button class="rename primary" id="go">Rename ${OPENAI_KEY}</button>
      <form class="login">
        <input type="password" name="pw" value="hunter2">
        <input name="api_token" value="tok-plain-value">
        <input name="city" value="Seoul">
        <span>${LONG_TOKEN}</span>
        <img src="data:image/png;base64,${'A'.repeat(200)}">
        ${'<i>filler</i>'.repeat(80)}
      </form>
    </div></main>`
  );
  await frames();
  sent.length = 0;
  const form = document.querySelector('form.login');
  const password = form.querySelector('input[type=password]');
  password.getBoundingClientRect = box(5, 6, 50, 10);

  api.apply({ type: 'state', comment: true, markers: [{ n: 1, selector: '#go' }] });
  click(form);
  assert.deepEqual(sent, [], 'a click inside the page posts nothing in Comment mode');

  // Hover is drawn from the panel's point, not from page events.
  at(form);
  form.getBoundingClientRect = box(0, 0, 200, 100);
  api.apply({ type: 'hover', x: 10, y: 10 });
  await frames();
  assert.equal(overlay().querySelectorAll('.box.hover').length, 1);

  api.apply({ type: 'pick', id: 'req-1', x: 10, y: 10 });
  const message = sent.at(-1);
  assert.equal(message.type, 'picked');
  assert.equal(message.id, 'req-1');
  const { pick } = message;
  assert.deepEqual(Object.keys(pick).sort(), [
    'box',
    'child',
    'html',
    'masks',
    'masksOverflow',
    'name',
    'path',
    'role',
    'selector',
    'styles',
    'view',
  ]);
  assert.equal(pick.selector, 'body > main > div > form');
  assert.equal(document.querySelector(pick.selector), form);
  assert.equal(pick.role, 'form');
  assert.doesNotMatch(pick.name, /hunter2|tok-plain-value/);
  assert.deepEqual(pick.path, [
    { selector: 'body > main', role: 'section', name: pick.path[0].name },
    { selector: 'body > main > div', role: 'box', name: pick.path[1].name },
  ]);
  assert.doesNotMatch(JSON.stringify(pick.path), new RegExp(`${OPENAI_KEY}|${LONG_TOKEN}`), 'names are redacted');
  assert.ok(pick.html.length <= 600);
  assert.match(pick.html, /^<form class="login">/);
  assert.doesNotMatch(pick.html, /hunter2|tok-plain-value/);
  assert.doesNotMatch(pick.html, new RegExp(LONG_TOKEN));
  assert.doesNotMatch(pick.html, /AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA/);
  assert.match(pick.html, /type="password" name="pw" value="\[redacted\]"/);
  assert.match(pick.html, /name="api_token" value="\[redacted\]"/);
  assert.match(pick.html, /name="city" value="Seoul"/, 'ordinary values stay');
  assert.deepEqual(pick.masks, [{ x: 5, y: 6, width: 50, height: 10 }]);
  assert.equal(pick.masksOverflow, false);
  assert.equal(typeof pick.styles.display, 'string');
  assert.deepEqual(pick.view, { x: 0, y: 0, width: 200, height: 100 });
});

test('a pick uses the element id as its selector and redacts known key shapes in its name', async (t) => {
  const { document, sent, api, frames, at } = page(t, `<main><button id="go">Rename ${OPENAI_KEY}</button></main>`);
  await frames();
  api.apply({ type: 'state', comment: true, markers: [] });
  at(document.getElementById('go'));
  api.apply({ type: 'pick', id: 'req-2', x: 1, y: 1 });
  assert.equal(sent.at(-1).pick.selector, '#go');
  assert.equal(sent.at(-1).pick.role, 'button');
  assert.equal(sent.at(-1).pick.name, 'Rename [redacted]');
  assert.match(sent.at(-1).pick.html, /Rename \[redacted\]/);
});

test('a pick with nothing under the point gets no answer', async (t) => {
  const { sent, api, frames, at } = page(t, '<p>x</p>');
  await frames();
  api.apply({ type: 'state', comment: true, markers: [] });
  at(null);
  const count = sent.length;
  api.apply({ type: 'pick', id: 'req-3', x: 1, y: 1 });
  assert.equal(sent.length, count);
});

test('Esc inside the page leaves Comment mode through the panel', async (t) => {
  const { document, sent, api, frames } = page(t, '<p>x</p>');
  await frames();
  api.apply({ type: 'state', comment: true, markers: [] });
  document.body.dispatchEvent(new document.defaultView.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  assert.equal(sent.at(-1).type, 'exit-comment');
});

test('names and the inside path never carry what a secret field holds', async (t) => {
  const { document, sent, api, frames, at } = page(
    t,
    `<main><form class="notes"><label>Notes</label><textarea name="api_token">s3cr3t-note-value</textarea><button id="save">Save</button></form></main>`
  );
  await frames();
  api.apply({ type: 'state', comment: true, markers: [] });
  at(document.getElementById('save'));
  api.apply({ type: 'pick', id: 'r1', x: 1, y: 1 });
  const { pick } = sent.at(-1);
  assert.equal(pick.name, 'Save');
  assert.equal(pick.path.at(-1).role, 'form');
  assert.equal(pick.path.at(-1).name, 'NotesSave', 'the form keeps its own text');
  assert.doesNotMatch(JSON.stringify(pick.path), /s3cr3t/);

  at(document.querySelector('form'));
  api.apply({ type: 'pick', id: 'r2', x: 1, y: 1 });
  assert.doesNotMatch(sent.at(-1).pick.name, /s3cr3t/);
  assert.doesNotMatch(JSON.stringify(sent.at(-1).pick.path), /s3cr3t/);
  assert.match(sent.at(-1).pick.html, /\[redacted\]/);
});

test('hover shows a human label; Alt+Up/Down move the target, and a pick takes it', async (t) => {
  const { document, sent, api, frames, at, overlay } = page(
    t,
    '<section id="card"><div class="foot"><button id="save"><span id="label">Save</span></button></div></section>'
  );
  const label = document.getElementById('label');
  const button = document.getElementById('save');
  const foot = button.parentElement;
  label.getBoundingClientRect = box(10, 10, 30, 12);
  button.getBoundingClientRect = box(5, 5, 60, 24);
  foot.getBoundingClientRect = box(0, 0, 200, 40);
  api.apply({ type: 'state', comment: true, markers: [], nouns: { button: '버튼', text: '글자', box: '상자' } });
  at(label);
  api.apply({ type: 'hover', x: 12, y: 12 });
  await frames();
  assert.equal(overlay().querySelector('.tag').textContent, '글자 · Save30×12');

  api.apply({ type: 'hover-step', dir: 'up' });
  await frames();
  assert.equal(overlay().querySelector('.tag').textContent, '버튼 · Save60×24', 'Alt+Up: the button');
  api.apply({ type: 'pick', id: 'r1', x: 12, y: 12 });
  const pick = sent.at(-1).pick;
  assert.equal(pick.selector, '#save', 'the pick takes the lifted target, not the span under the point');
  assert.deepEqual(
    pick.path.map((node) => [node.selector, node.role]),
    [
      ['#card', 'section'],
      ['#card > div', 'box'],
    ]
  );
  assert.deepEqual(pick.child, { selector: '#label', role: 'text', name: 'Save' });

  api.apply({ type: 'hover-step', dir: 'up' });
  api.apply({ type: 'hover-step', dir: 'down' });
  await frames();
  assert.match(overlay().querySelector('.tag').textContent, /^버튼/, 'Alt+Down walks back toward the point');
  api.apply({ type: 'hover-step', dir: 'down' });
  await frames();
  assert.match(overlay().querySelector('.tag').textContent, /^글자/);
});

test('the element a comment is written for is outlined as selected without a hover label; a pin number picks its element', async (t) => {
  const { document, sent, api, frames, at, overlay } = page(
    t,
    '<section id="card"><div class="foot"><button id="save"><span id="label">Save</span></button></div></section>'
  );
  document.getElementById('save').parentElement.getBoundingClientRect = box(0, 0, 200, 40);
  at(document.getElementById('label'));
  api.apply({ type: 'state', comment: true, markers: [] });
  api.apply({ type: 'select', selector: '#save' });
  await frames();
  assert.equal(overlay().querySelectorAll('.box.sel').length, 1);
  assert.equal(overlay().querySelector('.tag'), null);

  api.apply({ type: 'select', selector: null });
  api.apply({ type: 'state', comment: true, markers: [{ n: 1, selector: '#card > div' }] });
  await frames();
  api.apply({ type: 'pick', id: 'r2', x: 5, y: 5 });
  assert.equal(sent.at(-1).pick.selector, '#card > div');
});

test('measure counts the outermost elements inside an area and masks the secret fields it touches', (t) => {
  const { document, sent, api } = page(
    t,
    '<div id="a"><p id="p1">One</p></div><div id="b"><input type="password" id="pw"></div><div id="c">Out</div>'
  );
  const boxes = {
    a: box(0, 0, 100, 20),
    p1: box(0, 0, 50, 10),
    b: box(0, 20, 100, 20),
    pw: box(10, 25, 50, 10),
    c: box(0, 200, 100, 20),
  };
  for (const [id, rect] of Object.entries(boxes)) document.getElementById(id).getBoundingClientRect = rect;
  document.body.getBoundingClientRect = box(0, 0, 300, 300);
  api.apply({ type: 'measure', id: 'm1', rect: { x: 0, y: 0, width: 120, height: 50 } });
  assert.deepEqual(sent.at(-1), {
    type: 'measured',
    id: 'm1',
    count: 2,
    masks: [{ x: 10, y: 25, width: 50, height: 10 }],
    masksOverflow: false,
    // Only the body holds the whole area.
    anchor: {
      selector: 'body',
      rect: { x: 0, y: 0, width: 0.4, height: 0.1667 },
      path: [],
      seen: [],
      seenKey: sent.at(-1).anchor.seenKey,
    },
    ...tag,
  });
  assert.match(sent.at(-1).anchor.seenKey, /^k\d+-/);
  const count = sent.length;
  api.apply({ type: 'measure', id: 'm2', rect: { x: 'no' } });
  assert.equal(sent.length, count, 'a malformed area gets no answer');
});

test('a measured message from the page is bounded and its anchor clamped into the element', () => {
  const parsed = visualizeFeedbackPageMessage({ ...tag, type: 'measured', id: 'm', count: 1e9, masks: 'x' });
  assert.deepEqual(parsed, { type: 'measured', id: 'm', count: 10_000, masks: [], masksOverflow: true, anchor: null });
  const anchored = (anchor) =>
    visualizeFeedbackPageMessage({ ...tag, type: 'measured', id: 'm', count: 1, masks: [], anchor }).anchor;
  assert.deepEqual(
    anchored({
      selector: '#card',
      rect: { x: 0.123456, y: -0.25, width: 2, height: 0.75 },
      path: [{ selector: '#card' }],
    }),
    {
      selector: '#card',
      rect: { x: 0.1235, y: 0, width: 0.8765, height: 0.5 },
      path: [{ selector: '#card', role: 'box', name: '' }],
    },
    'fractions are clamped into the element'
  );
  for (const broken of [
    { selector: '', rect: { x: 0, y: 0, width: 1, height: 1 } },
    { selector: '#a', rect: { x: 0, y: 0, width: 'wide', height: 1 } },
    { selector: '#a', rect: { x: 1, y: 0, width: 1, height: 1 } },
    'body',
  ]) {
    assert.equal(anchored(broken), null);
  }
});

function regionPage(t) {
  const pageApi = page(t, '<main id="main"><section id="card"><p id="txt">Hello</p></section></main>');
  const { document, sent, api } = pageApi;
  const card = document.getElementById('card');
  document.documentElement.getBoundingClientRect = box(0, 0, 800, 2000);
  document.body.getBoundingClientRect = box(0, 0, 800, 2000);
  document.getElementById('main').getBoundingClientRect = box(0, 0, 800, 1000);
  card.getBoundingClientRect = box(100, 100, 400, 300);
  document.getElementById('txt').getBoundingClientRect = box(110, 110, 100, 20);
  api.apply({ type: 'measure', id: 'm1', rect: { x: 150, y: 175, width: 200, height: 150 } });
  return { ...pageApi, card, anchor: sent.at(-1).anchor };
}

test('a dragged area is anchored to the smallest element holding it', (t) => {
  const { anchor } = regionPage(t);
  assert.equal(anchor.selector, '#card');
  assert.deepEqual(anchor.rect, { x: 0.125, y: 0.25, width: 0.5, height: 0.5 });
  assert.deepEqual(
    anchor.path.map((node) => node.selector),
    ['#main', '#card'],
    'its human path: ancestors, then itself'
  );
});

test('the page draws an anchored region from its element and follows it, its number reopens the pin', async (t) => {
  const { window, sent, api, frames, at, overlay, card, anchor } = regionPage(t);

  // The page draws the region and its number from the element's live box.
  at(card);
  api.apply({
    type: 'state',
    comment: true,
    markers: [{ n: 2, selector: '#card', region: { pin: 'p5', rect: anchor.rect } }],
  });
  await frames();
  const drawn = () => {
    const pin = overlay().querySelector('.box.pin');
    const number = overlay().querySelector('.num');
    return [
      pin.style.left,
      pin.style.top,
      pin.style.width,
      pin.style.height,
      number.textContent,
      number.style.left,
      number.style.top,
    ];
  };
  assert.deepEqual(drawn(), ['150px', '175px', '200px', '150px', '2', '140px', '165px']);

  // A scroll or reflow moves the element: the region follows it.
  card.getBoundingClientRect = box(20, -50, 200, 300);
  window.dispatchEvent(new window.Event('resize'));
  await frames();
  assert.deepEqual(drawn(), ['45px', '25px', '100px', '150px', '2', '35px', '15px']);

  // Its number reopens that pin; the element named is its anchor.
  api.apply({ type: 'pick', id: 'r1', x: 40, y: 20 });
  assert.equal(sent.at(-1).pin, 'p5');
  assert.equal(sent.at(-1).pick.selector, '#card');
  assert.equal(visualizeFeedbackPageMessage(sent.at(-1)).pin, 'p5');

  // Written for: outlined as selected instead.
  api.apply({ type: 'select', selector: null, pin: 'p5' });
  await frames();
  assert.equal(overlay().querySelectorAll('.box.sel').length, 1);
  assert.equal(overlay().querySelectorAll('.box.pin').length, 0);
});

/** Hit testing by position over `layout`: [element, [left, top, width,
 *  height]] in paint order, the last on top. An element under `[hidden]` has
 *  no box; one under `[data-inert]` (an opacity-0 layer clicks pass through)
 *  keeps its box but is never hit, like one a test switches `off` (a state
 *  CSS alone changes, with no mutation). Outside the viewport nothing is. */
function layOut(window, layout) {
  const { document } = window;
  const gone = (node) => Boolean(node.closest('[hidden]'));
  for (const [node, rect] of layout) {
    node.getBoundingClientRect = () => (gone(node) ? box(0, 0, 0, 0)() : box(...rect)());
  }
  document.elementFromPoint = (x, y) => {
    if (x < 0 || y < 0 || x >= window.innerWidth || y >= window.innerHeight) return null;
    for (const [node, [left, top, width, height]] of [...layout].reverse()) {
      if (!node.isConnected || gone(node) || node.off || node.closest('[data-inert]')) continue;
      if (x >= left && x < left + width && y >= top && y < top + height) return node;
    }
    return document.documentElement;
  };
}

/** A board of two screenshot cards side by side and a lightbox under body
 *  that a click opens over the whole viewport (laid out while closed). */
function lightboxPage(t) {
  const pageApi = page(
    t,
    '<div id="c1"><img id="i1"></div><div id="c2"><img id="i2"></div><div id="lb" data-inert><img id="big"></div>'
  );
  const { window, document } = pageApi;
  const el = (id) => document.getElementById(id);
  layOut(window, [
    [document.body, [0, 0, 1024, 768]],
    [el('c1'), [100, 100, 200, 150]],
    [el('i1'), [100, 100, 200, 150]],
    [el('c2'), [320, 100, 200, 150]],
    [el('i2'), [320, 100, 200, 150]],
    [el('lb'), [0, 0, 1024, 768]],
    [el('big'), [212, 84, 600, 600]],
  ]);
  const lightbox = el('lb');
  return {
    ...pageApi,
    open: () => lightbox.removeAttribute('data-inert'),
    close: () => lightbox.setAttribute('data-inert', ''),
  };
}

/** The marker the panel sends for a region the page measured (its anchor). */
function regionMarker({ api, sent }, n, pin, rect) {
  api.apply({ type: 'measure', id: `m${n}`, rect });
  const { anchor } = visualizeFeedbackPageMessage(sent.at(-1));
  return {
    n,
    selector: anchor.selector,
    region: { pin, rect: anchor.rect },
    seen: anchor.seen,
    seenKey: anchor.seenKey,
  };
}

/** The marker the panel sends for an element pin picked at a point. */
function elementMarker({ api, sent }, n, x, y) {
  api.apply({ type: 'pick', id: `r${n}`, x, y });
  const { pick } = visualizeFeedbackPageMessage(sent.at(-1));
  return { n, selector: pick.selector };
}

test('a mark belongs to the view it was made in: hidden in another view, back in place in its own', async (t) => {
  const board = lightboxPage(t);
  const { api, sent, frames, overlay, open, close, drawn } = board;

  // Dragged across both cards: only body holds it (the closed lightbox's box
  // does too, with nothing of it on top), and the lightbox lies under body.
  const across = regionMarker(board, 4, 'p4', { x: 250, y: 150, width: 120, height: 50 });
  assert.equal(across.selector, 'body');
  assert.deepEqual(across.seen, ['#i1', 'body', '#i2']);
  const onCard = elementMarker(board, 5, 150, 120);
  assert.equal(onCard.selector, '#i1');
  api.apply({ type: 'state', comment: false, markers: [across, onCard] });
  await frames();
  assert.deepEqual(drawn(), ['4', '5']);
  const place = () =>
    [...overlay().querySelectorAll('.box, .num')].map((node) => [node.style.left, node.style.top]).join(' ');
  const before = place();
  api.apply({ type: 'pick', id: 'b1', x: 245, y: 145 });
  assert.equal(sent.at(-1).pin, 'p4', 'its number reopens the pin');

  // One click opens the lightbox: before any redraw, the number no longer takes a pick.
  open();
  api.apply({ type: 'pick', id: 'b2', x: 245, y: 145 });
  assert.equal(sent.at(-1).pin, undefined);
  assert.equal(sent.at(-1).pick.selector, '#big');
  await frames();
  assert.deepEqual(drawn(), [], 'no mark of the board view over the lightbox');
  assert.equal(overlay().querySelectorAll('.box').length, 0);

  // A mark made in the lightbox; Comment mode turned on there shows only it.
  const inside = regionMarker(board, 6, 'p6', { x: 400, y: 300, width: 100, height: 80 });
  assert.deepEqual(inside.seen, ['#big']);
  api.apply({ type: 'state', comment: true, markers: [across, onCard, inside] });
  await frames();
  assert.deepEqual(drawn(), ['6']);

  // Reopening a board pin's card here outlines nothing over the lightbox.
  api.apply({ type: 'select', selector: '#i1', pin: null });
  await frames();
  assert.equal(overlay().querySelectorAll('.box.sel').length, 0);
  api.apply({ type: 'select', selector: null, pin: 'p4' });
  await frames();
  assert.equal(overlay().querySelectorAll('.box.sel').length, 0);
  api.apply({ type: 'select', selector: null, pin: 'p6' });
  await frames();
  assert.equal(overlay().querySelectorAll('.box.sel').length, 1, 'a pin of this view is outlined');

  // Closed: the board's marks return where they were, the lightbox's goes.
  close();
  await frames();
  assert.deepEqual(drawn(), ['4', '5']);
  assert.equal(place(), before);
  open();
  await frames();
  assert.deepEqual(drawn(), ['6']);
});

test('a mark stays through a re-render inside what it marks, and a click alone redraws', async (t) => {
  const pageApi = page(
    t,
    '<button id="save"><span id="label">Save</span></button>' +
      '<section id="wrap"><div id="a"><em id="ta">A</em></div><div id="b"><em id="tb">B</em></div></section>' +
      '<div id="menu">Menu</div>'
  );
  const { window, document, frames, api, drawn } = pageApi;
  const el = (id) => document.getElementById(id);
  const strong = document.createElement('strong');
  const fresh = document.createElement('i');
  el('menu').off = true;
  layOut(window, [
    [document.body, [0, 0, 1024, 768]],
    [el('save'), [50, 50, 100, 40]],
    [el('label'), [50, 50, 100, 40]],
    [strong, [50, 50, 100, 40]],
    [el('wrap'), [200, 200, 420, 100]],
    [el('a'), [200, 200, 200, 100]],
    [el('ta'), [200, 200, 200, 100]],
    [el('b'), [420, 200, 200, 100]],
    [el('tb'), [420, 200, 200, 100]],
    [fresh, [200, 200, 200, 100]],
    [el('menu'), [0, 0, 1024, 768]],
  ]);

  const button = { n: 1, selector: '#save' };
  const region = regionMarker(pageApi, 2, 'p2', { x: 300, y: 220, width: 200, height: 40 });
  assert.equal(region.selector, '#wrap');
  api.apply({ type: 'state', comment: false, markers: [button, region] });
  await frames();
  assert.deepEqual(drawn(), ['1', '2']);

  // The button's label and both cards' texts are rendered again as other nodes.
  el('label').replaceWith(strong);
  el('ta').replaceWith(fresh);
  el('tb').remove();
  await frames();
  assert.deepEqual(drawn(), ['1', '2']);

  // A menu that CSS alone opens on a click: nothing in the page changes but what is on top.
  el('menu').off = false;
  await frames();
  assert.deepEqual(drawn(), ['1', '2'], 'nothing told the page to look again');
  el('save').dispatchEvent(new window.MouseEvent('click', { bubbles: true }));
  await frames();
  assert.deepEqual(drawn(), []);
});

test('a region keeps its view when a cover takes its selector, a tall element keeps its mark when scrolled, and a mark on the bare page is seen there', async (t) => {
  const pageApi = page(t, '<div>A</div><div>B</div><main id="tall">Tall</main>');
  const { window, document, frames, api, drawn } = pageApi;
  const [a, b] = document.querySelectorAll('body > div');
  const tall = document.getElementById('tall');
  const cover = document.createElement('div');
  cover.setAttribute('role', 'dialog');
  const inner = cover.appendChild(document.createElement('div'));
  const again = document.createElement('div');
  const layout = [
    [document.documentElement, [0, 0, 1024, 768]],
    [document.body, [0, 0, 1024, 400]],
    [a, [100, 100, 200, 150]],
    [b, [320, 100, 200, 150]],
    [tall, [600, 0, 300, 4800]],
    [again, [100, 100, 200, 150]],
    [cover, [0, 0, 1024, 768]],
    [inner, [300, 160, 400, 400]],
  ];
  cover.off = true;
  inner.off = true;
  layOut(window, layout);

  const across = regionMarker(pageApi, 1, 'p1', { x: 250, y: 150, width: 120, height: 50 });
  // Below the short body only the page itself is on top.
  const bare = regionMarker(pageApi, 2, 'p2', { x: 100, y: 500, width: 200, height: 100 });
  assert.deepEqual(bare.seen, ['html']);
  api.apply({ type: 'state', comment: true, markers: [across, bare, { n: 3, selector: '#tall' }] });
  await frames();
  assert.deepEqual(drawn(), ['1', '2', '3']);

  // Scrolled a little: every row of a grid laid over the whole box now misses
  // the viewport (-199, 1000, 2200…), while the element still fills it.
  layout[4][1].splice(0, 4, 600, -200, 300, 4800);
  window.dispatchEvent(new window.Event('resize'));
  await frames();
  assert.deepEqual(drawn(), ['1', '2', '3']);

  // A cover is put in before the cards: it now answers to the first card's selector.
  document.body.prepend(cover);
  cover.off = false;
  inner.off = false;
  await frames();
  assert.deepEqual(drawn(), [], 'no mark of the covered view shows over the cover');

  // A region marked across the cover and its plain content records the first card's selector
  // for the cover; only it shows, however many areas were measured in between.
  for (let n = 0; n < 70; n += 1)
    api.apply({ type: 'measure', id: `spare${n}`, rect: { x: 0, y: 0, width: 10, height: 10 } });
  const onCover = regionMarker(pageApi, 4, 'p4', { x: 250, y: 150, width: 120, height: 50 });
  assert.equal(onCover.seen.length, 2);
  assert.ok(onCover.seen.includes(across.seen[0]));
  api.apply({ type: 'state', comment: true, markers: [across, bare, { n: 3, selector: '#tall' }, onCover] });
  await frames();
  assert.deepEqual(drawn(), ['4']);
  cover.remove();
  await frames();
  assert.deepEqual(drawn(), ['1', '2', '3']);

  // The page draws the first card again: the new card takes over the card's mark, not the cover's.
  a.replaceWith(again);
  await frames();
  assert.deepEqual(drawn(), ['1', '2', '3']);
});

test('a pin on a thin chart line shows, though no point of a grid over its box touches the line', async (t) => {
  const { window, document, frames, api, drawn } = page(
    t,
    '<svg id="chart"><polyline id="line" points="0,77 400,77" fill="none"></polyline></svg>'
  );
  const line = document.getElementById('line');
  layOut(window, [
    [document.getElementById('chart'), [0, 0, 400, 200]],
    [line, [0, 76, 400, 2]],
  ]);
  // The box is the line's extent; only its stroke is painted, and shapes
  // report their own outline (jsdom has no SVG geometry).
  line.getBoundingClientRect = box(0, 0, 400, 200);
  line.getTotalLength = () => 400;
  line.getPointAtLength = (length) => ({ x: length, y: 77 });
  line.getScreenCTM = () => ({ a: 1, b: 0, c: 0, d: 1, e: 0, f: 0 });
  api.apply({ type: 'state', comment: false, markers: [{ n: 1, selector: '#line' }] });
  await frames();
  assert.deepEqual(drawn(), ['1']);
});

test('marks stored without seen content show while their element is on top', async (t) => {
  const { api, frames, open, close, drawn } = lightboxPage(t);
  api.apply({
    type: 'state',
    comment: false,
    markers: [
      { n: 1, selector: '#i1' },
      { n: 2, selector: '#c2', region: { pin: 'p2', rect: { x: 0.1, y: 0.1, width: 0.5, height: 0.5 } } },
    ],
  });
  await frames();
  assert.deepEqual(drawn(), ['1', '2']);
  open();
  await frames();
  assert.deepEqual(drawn(), []);
  close();
  await frames();
  assert.deepEqual(drawn(), ['1', '2']);
});

test('a fixed element inside a scroll panel keeps its mark, and a card keeps it while a strip of it shows', async (t) => {
  const pageApi = page(
    t,
    '<div id="panel" style="overflow:auto"><p id="row">Row</p><div id="fixed" style="position:fixed">Fixed</div></div>' +
      '<div id="card">Card</div>'
  );
  const { window, document, frames, api, drawn } = pageApi;
  const el = (id) => document.getElementById(id);
  const cover = document.createElement('div');
  cover.id = 'cover';
  const layout = [
    [document.body, [0, 0, 1024, 768]],
    [el('panel'), [0, 0, 300, 200]],
    [el('row'), [0, 0, 300, 40]],
    [el('fixed'), [600, 500, 120, 60]],
    [el('card'), [400, 100, 200, 100]],
    [cover, [400, 100, 197, 100]],
  ];
  layOut(window, layout);

  const fixed = elementMarker(pageApi, 1, 650, 520);
  const card = elementMarker(pageApi, 2, 500, 150);
  api.apply({ type: 'state', comment: false, markers: [fixed, card] });
  await frames();
  assert.deepEqual(drawn(), ['1', '2'], 'outside its scroll panel, the fixed element is on screen');

  // A layer covers the card but a 3px strip at its right edge.
  document.body.appendChild(cover);
  await frames();
  assert.deepEqual(drawn(), ['1', '2']);

  // Covered whole.
  layout.at(-1)[1] = [400, 100, 200, 100];
  cover.style.width = '200px';
  await frames();
  assert.deepEqual(drawn(), ['1']);
});

test('saved pins are outlined in the full pin colour with a light halo', (t) => {
  const { overlay } = page(t, '<p>x</p>');
  // jsdom has no constructed sheets: the overlay falls back to a <style>.
  const css = [...overlay().querySelectorAll('style')].map((sheet) => sheet.textContent).join('\n');
  assert.match(css, /\.pin\{outline:1\.5px solid #ff3b6b;[^}]*box-shadow:0 0 0 1px rgba\(255,255,255,\.55\)\}/);
  assert.match(css, /\.hover\{outline:2px solid #ff3b6b;/, 'hover stays stronger than a saved pin');
});

test('a describe request re-reads the pinned element now: its current box and secret fields', (t) => {
  const { document, sent, api } = page(t, '<form id="f"><input name="city"></form>');
  const form = document.getElementById('f');
  form.getBoundingClientRect = box(0, 0, 200, 60);
  api.apply({ type: 'describe', id: 'd1', selector: '#f' });
  assert.deepEqual(sent.at(-1).pick.masks, []);
  assert.equal(sent.at(-1).id, 'd1');

  // A password field appears and the form moves after the pick.
  const secret = document.createElement('input');
  secret.type = 'password';
  secret.getBoundingClientRect = box(4, 34, 90, 12);
  form.append(secret);
  form.getBoundingClientRect = box(0, 30, 200, 60);
  api.apply({ type: 'describe', id: 'd2', selector: '#f' });
  assert.equal(sent.at(-1).id, 'd2');
  assert.deepEqual(sent.at(-1).pick.masks, [{ x: 4, y: 34, width: 90, height: 12 }]);
  assert.deepEqual(sent.at(-1).pick.view, { x: 0, y: 30, width: 200, height: 60 });

  // Gone (or a bad selector): no answer at all.
  const count = sent.length;
  api.apply({ type: 'describe', id: 'd3', selector: '#missing' });
  api.apply({ type: 'describe', id: 'd4', selector: '[[bad' });
  assert.equal(sent.length, count);
});

test('more secret fields than masks: the page reports none and flags the overflow', (t) => {
  const fields = Array.from({ length: MAX_VISUALIZE_MASKS + 1 }, (_, i) => `<input type="password" name="p${i}">`).join(
    ''
  );
  const { document, sent, api, at } = page(t, `<form id="many">${fields}</form>`);
  const form = document.getElementById('many');
  for (const [i, input] of [...form.querySelectorAll('input')].entries())
    input.getBoundingClientRect = box(0, i * 12, 80, 10);
  at(form);
  api.apply({ type: 'pick', id: 'r', x: 1, y: 1 });
  assert.equal(sent.at(-1).pick.masksOverflow, true);
  assert.deepEqual(sent.at(-1).pick.masks, []);
  // At the cap, every field is masked.
  form.lastElementChild.remove();
  api.apply({ type: 'pick', id: 'r2', x: 1, y: 1 });
  assert.equal(sent.at(-1).pick.masksOverflow, false);
  assert.equal(sent.at(-1).pick.masks.length, MAX_VISUALIZE_MASKS);
});

test('data-choice clicks mark one choice per group and post the pick, never in Comment mode', (t) => {
  const { document, sent, api, click } = page(
    t,
    `<div data-choice="a" data-choice-group="layout">One   column</div>
     <div data-choice="b" data-choice-group="layout" data-choice-label="Two columns"><span>2 cols</span></div>
     <button data-choice="dark">Dark</button>`
  );
  const [a, b, dark] = document.querySelectorAll('[data-choice]');
  click(b.querySelector('span'));
  assert.equal(b.hasAttribute('data-choice-selected'), true);
  const { selector, ...posted } = sent.at(-1);
  assert.deepEqual(posted, {
    type: 'choice',
    group: 'layout',
    choice: 'b',
    label: 'Two columns',
    selected: true,
    ...tag,
  });
  assert.equal(document.querySelector(selector), b, 'the pick names its element, for its thumbnail');
  click(a);
  assert.equal(b.hasAttribute('data-choice-selected'), false);
  assert.equal(a.hasAttribute('data-choice-selected'), true);
  assert.equal(sent.at(-1).label, 'One column');
  click(dark);
  assert.equal(a.hasAttribute('data-choice-selected'), true, 'other groups keep their pick');
  assert.equal(sent.at(-1).group, '');
  click(a);
  assert.equal(sent.at(-1).selected, false);
  assert.equal(a.hasAttribute('data-choice-selected'), false);

  api.apply({ type: 'state', comment: true, markers: [] });
  const count = sent.length;
  click(a);
  assert.equal(sent.length, count, 'Comment mode posts no choices');
  api.apply({ type: 'state', comment: false, markers: [] });

  // A reloaded page gets its queued picks back.
  api.apply({ type: 'state', comment: false, markers: [], choices: [{ group: 'layout', choice: 'b' }] });
  assert.equal(b.hasAttribute('data-choice-selected'), true);
  assert.equal(dark.hasAttribute('data-choice-selected'), false);
});

test('page messages are shape-checked, bounded, and fail closed on masks', () => {
  assert.equal(visualizeFeedbackPageMessage({ type: 'ready' }), null, 'untagged messages are ignored');
  assert.deepEqual(visualizeFeedbackPageMessage({ ...tag, type: 'ready' }), { type: 'ready' });
  assert.equal(visualizeFeedbackPageMessage({ ...tag, type: 'pin', pin: { note: 'x', selector: 'a' } }), null);
  assert.equal(visualizeFeedbackPageMessage({ ...tag, type: 'choice', choice: '' }), null);
  assert.equal(
    visualizeFeedbackPageMessage({ ...tag, type: 'choice', choice: 'b', selector: 'main > div' }).selector,
    'main > div'
  );
  assert.equal(
    'selector' in visualizeFeedbackPageMessage({ ...tag, type: 'choice', choice: 'b', selector: 7 }),
    false,
    'a pick without a usable selector gets no thumbnail'
  );
  assert.equal(visualizeFeedbackPageMessage({ ...tag, type: 'picked', pick: { selector: 'a' } }), null, 'needs its id');
  const picked = (pick) =>
    visualizeFeedbackPageMessage({ ...tag, type: 'picked', id: 'r', pick: { selector: 'a', ...pick } }).pick;
  const pick = picked({
    role: 'spaceship',
    name: 'n'.repeat(200),
    html: 'x'.repeat(2000),
    styles: { color: 'red', 'bad key!': 'x', width: 3 },
    box: { x: 1.234, y: 'no', width: -5, height: 4 },
    view: null,
    masks: [{ x: 1, y: 1, width: 1, height: 1 }],
    path: [{ selector: 'main', role: 'section', name: 'Main' }],
    child: { selector: '', role: 'text' },
  });
  assert.equal(pick.role, 'box', 'an unknown kind reads as a box');
  assert.equal(pick.name.length, 80);
  assert.deepEqual(pick.path, [{ selector: 'main', role: 'section', name: 'Main' }]);
  assert.equal(pick.child, null, 'a node needs its selector');
  assert.deepEqual(picked({ path: [{ selector: 'main' }, 'junk'] }).path, [], 'a broken path is dropped whole');
  assert.equal(picked({ path: Array.from({ length: 9 }, (_, i) => ({ selector: `s${i}` })) }).path.length, 4);
  assert.equal(pick.html.length, 600);
  assert.deepEqual(pick.styles, { color: 'red' });
  assert.deepEqual(pick.box, { x: 1.23, y: 0, width: 0, height: 4 });
  assert.deepEqual(pick.view, { x: 0, y: 0, width: 0, height: 0 });
  assert.deepEqual(pick.masks, [{ x: 1, y: 1, width: 1, height: 1 }]);
  assert.equal(pick.masksOverflow, false);

  const mask = { x: 1, y: 1, width: 1, height: 1 };
  for (const overflowing of [
    { masks: new Array(MAX_VISUALIZE_MASKS + 1).fill(mask) },
    { masks: [mask], masksOverflow: true },
    { masks: 'none' },
    {},
  ]) {
    const result = picked(overflowing);
    assert.equal(result.masksOverflow, true);
    assert.deepEqual(result.masks, []);
  }
});

test('the page scrolls over nested boxes: their overscroll containment is released', async (t) => {
  const { document, frames } = page(
    t,
    '<div class="dialog-body" style="overflow:auto;overscroll-behavior:contain">x</div>'
  );
  await frames();
  const css = [...document.querySelectorAll('style[data-mixdog-visualize]')].map((node) => node.textContent).join('\n');
  assert.match(css, /@layer mixdog-visualize-scroll\{body \*\{overscroll-behavior:auto!important\}\}/);
});

test('a remote pane page carries the script first in its head', () => {
  const html = withVisualizeFeedbackScript(
    '<!doctype html><html lang="en"><head data-x="1"><title>t</title></head><body></body></html>'
  );
  assert.match(html, /^<!doctype html><html lang="en"><head data-x="1"><script>\(\(function \(target\)/);
  assert.match(html, /\(window\.parent\)<\/script><title>/);
  assert.doesNotMatch(html.slice(html.indexOf('<script>') + 8, html.indexOf('</script>')), /<\/script/i);
  assert.match(withVisualizeFeedbackScript('<p>bare</p>'), /^<script>.*<\/script><p>bare<\/p>$/s);
});

test('the page reports its mx-tweaks block and applies root overrides the panel sends', async (t) => {
  const block = JSON.stringify([{ id: 'accent', type: 'color', var: '--accent', default: '#3b82f6' }]);
  const { sent, window, document, api, frames } = page(
    t,
    `<script type="application/json" id="mx-tweaks">${block}</script>`
  );
  document.documentElement.setAttribute('data-density', 'cozy');
  await frames();
  assert.deepEqual(sent[1], { type: 'tweaks', raw: block, ...tag });

  api.apply({
    type: 'tweaks',
    ops: [
      { var: '--accent', value: '#ff0000' },
      { attr: 'data-density', value: 'compact' },
      // Names outside the contract and malformed ops are ignored.
      { var: 'color', value: 'red' },
      { attr: 'onclick', value: 'alert(1)' },
      { attr: 'data-x', value: 3 },
      null,
    ],
  });
  const root = document.documentElement;
  assert.equal(root.style.getPropertyValue('--accent'), '#ff0000');
  assert.equal(root.getAttribute('data-density'), 'compact');
  assert.equal(root.style.getPropertyValue('color'), '');
  assert.equal(root.hasAttribute('onclick'), false);

  // Back to the default removes the override; an attribute the page itself set returns to that.
  api.apply({
    type: 'tweaks',
    ops: [
      { var: '--accent', value: null },
      { attr: 'data-density', value: null },
    ],
  });
  assert.equal(root.style.getPropertyValue('--accent'), '');
  assert.equal(root.getAttribute('data-density'), 'cozy');

  // A malformed block is logged by the page (the desktop reports console errors as page problems).
  const logged = [];
  window.console.error = (...args) => logged.push(args.join(' '));
  api.apply({ type: 'tweaks-problem', reason: 'the block is not valid JSON' });
  assert.deepEqual(logged, ['tweaks: the block is not valid JSON']);
});

test('page messages: a tweaks report is bounded text or null', () => {
  assert.deepEqual(visualizeFeedbackPageMessage({ ...tag, type: 'tweaks', raw: '[]' }), { type: 'tweaks', raw: '[]' });
  assert.deepEqual(visualizeFeedbackPageMessage({ ...tag, type: 'tweaks', raw: 3 }), { type: 'tweaks', raw: null });
  assert.equal(visualizeFeedbackPageMessage({ ...tag, type: 'tweaks', raw: 'x'.repeat(50_000) }).raw.length, 20_000);
});
test('the page answers inspect with a bounded reading and highlights an element for the Elements list', async (t) => {
  const { window, sent, api, frames, overlay } = page(
    t,
    '<main><button id="go" aria-label="Go">Go</button><input type="password" aria-label="Pass" value="hunter2"></main>'
  );
  await frames();
  sent.length = 0;
  // jsdom has no layout: give every element a box.
  window.Element.prototype.getBoundingClientRect = () => ({
    left: 0,
    top: 0,
    width: 100,
    height: 30,
    right: 100,
    bottom: 30,
  });
  api.apply({ type: 'inspect', id: 'i1', selector: 'main' });
  const answer = sent.find((message) => message.type === 'inspected');
  assert.equal(answer.id, 'i1');
  assert.equal(answer.inspection.elements.find((element) => element.tag === 'input').value, '[redacted]');
  assert.ok(!JSON.stringify(answer).includes('hunter2'));
  // The renderer's parser accepts it, and bounds a forged one.
  const parsed = visualizeFeedbackPageMessage(answer);
  assert.equal(parsed.type, 'inspected');
  assert.equal(parsed.inspection.elements.length, 2);
  assert.equal(visualizeFeedbackPageMessage({ ...answer, inspection: { nonsense: true } }), null);
  api.apply({ type: 'inspect', id: 'i2', selector: ':::' });
  assert.deepEqual(sent.at(-1).inspection, { error: 'invalid selector' });

  window.document.getElementById('go').getBoundingClientRect = () => ({
    left: 5,
    top: 6,
    width: 40,
    height: 20,
    right: 45,
    bottom: 26,
  });
  api.apply({ type: 'highlight', selector: '#go' });
  await frames();
  assert.equal(overlay().querySelectorAll('.hover').length, 1);
  api.apply({ type: 'highlight', selector: null });
  await frames();
  assert.equal(overlay().querySelectorAll('.hover').length, 0);
});

// jsdom marks every script-dispatched event untrusted; the user's own input stands in through its internals.
const jsdomUtils = createRequire(import.meta.url)('jsdom/lib/jsdom/living/generated/utils.js');
function userInput(window, node, change) {
  change(node);
  const event = jsdomUtils.implForWrapper(new window.Event('input', { bubbles: true, composed: true }));
  event.isTrusted = true;
  jsdomUtils.implForWrapper(node)._dispatch(event);
}
const settled = () => new Promise((resolve) => setTimeout(resolve, 140));
const FORM = `<form>
  <input id="name" value="made by the page"><textarea id="letter"></textarea>
  <input id="agree" type="checkbox"><select id="plan"><option>a</option><option>b</option></select>
  <input id="pw" type="password">
</form>`;

test('what the user filled in is told as it changes, and given to a page that loads again', async (t) => {
  const first = page(t, FORM);
  const { window, document, sent } = first;
  const get = (id) => document.getElementById(id);
  userInput(window, get('letter'), (node) => (node.value = 'half a letter'));
  userInput(window, get('agree'), (node) => (node.checked = true));
  userInput(window, get('plan'), (node) => (node.selectedIndex = 1));
  await settled();
  const last = () => visualizeFeedbackPageMessage(sent.filter(({ type }) => type === 'filled').at(-1));
  const told = last();
  assert.deepEqual([told.held, told.untold, told.fields.length], [true, false, 3]);

  const second = page(t, FORM);
  const heard = [];
  second.document.addEventListener('input', ({ target }) => heard.push(target.id));
  second.window.dispatchEvent(
    new second.window.MessageEvent('message', {
      data: { type: 'fill', fields: told.fields, ...tag },
      source: second.window.__panel,
    })
  );
  const again = (id) => second.document.getElementById(id);
  assert.deepEqual(
    [again('letter').value, again('agree').checked, again('plan').selectedIndex, again('name').value],
    ['half a letter', true, 1, 'made by the page']
  );
  assert.ok(heard.includes('letter') && heard.includes('plan'), 'the page hears it as typed');

  for (const change of [
    () => userInput(window, get('letter'), (node) => (node.value = '')),
    () => userInput(window, get('agree'), (node) => (node.checked = false)),
    () => userInput(window, get('plan'), (node) => (node.selectedIndex = 0)),
  ])
    change();
  await settled();
  assert.equal(last().held, false, 'emptied again, nothing holds the page');
});

test('a password is held, never told; a page that sets its own fields holds nothing', async (t) => {
  const { window, document, sent } = page(t, FORM);
  document.getElementById('letter').value = 'by the page';
  document.getElementById('letter').dispatchEvent(new window.Event('input', { bubbles: true }));
  await settled();
  assert.equal(
    sent.some(({ type }) => type === 'filled'),
    false
  );
  userInput(window, document.getElementById('pw'), (node) => (node.value = 'hunter2-secret'));
  await settled();
  const told = sent.filter(({ type }) => type === 'filled').at(-1);
  assert.deepEqual([told.held, told.untold, told.fields], [true, true, []]);
  assert.doesNotMatch(JSON.stringify(sent), /hunter2/);
});

/** A page with the sound script in it, its media elements standing in for the browser's. */
function soundPage(t, body, alone = false, before = () => {}) {
  const dom = new JSDOM(`<!doctype html><body>${body}</body>`, { runScripts: 'outside-only' });
  t.after(() => dom.window.close());
  const { window } = dom;
  const media = window.HTMLMediaElement.prototype;
  const running = new WeakSet();
  /** Those a `pause` keeps from starting by themselves, until their next source. */
  const halted = new WeakSet();
  Object.defineProperty(media, 'paused', {
    configurable: true,
    get() {
      return !running.has(this);
    },
  });
  Object.defineProperty(media, 'currentTime', { configurable: true, writable: true, value: 0 });
  const start = (node) => {
    running.add(node);
    node.dispatchEvent(new window.Event('play'));
  };
  media.play = async function () {
    start(this);
  };
  media.pause = function () {
    halted.add(this);
    if (running.delete(this)) this.dispatchEvent(new window.Event('pause'));
  };
  window.AudioContext = class extends window.EventTarget {
    state = 'running';
    async suspend() {
      this.turn('suspended');
    }
    async resume() {
      this.turn('running');
    }
    async close() {}
    turn(state) {
      this.state = state;
      this.dispatchEvent(new window.Event('statechange'));
    }
  };
  window.AudioNode = class {
    constructor(context) {
      this.context = context;
    }
    connect() {}
  };
  const sent = [];
  window.__panel = { postMessage: (message) => sent.push(JSON.parse(JSON.stringify(message))) };
  const trusted = (target, event) => {
    const impl = jsdomUtils.implForWrapper(event);
    impl.isTrusted = true;
    jsdomUtils.implForWrapper(target)._dispatch(impl);
  };
  before(window);
  window.eval(visualizeSoundScriptFor('window.__panel', alone));
  return {
    window,
    halted,
    start,
    document: window.document,
    sent,
    say: (data, source = window.__panel) =>
      trusted(window, new window.MessageEvent('message', { data: { ...data, ...tag }, source })),
    press: async () => {
      trusted(window.document.body, new window.MouseEvent('click', { bubbles: true }));
      await new Promise((resolve) => setTimeout(resolve, 5));
    },
    media: () => visualizeFeedbackPageMessage(sent.filter(({ type }) => type === 'media').at(-1)),
  };
}

test('out of sight a page is silent at once; shown again its video stands where it was, and a muted loop never stopped', (t) => {
  const page = soundPage(t, '<video id="film"></video><video id="loop" muted loop></video><audio id="late"></audio>');
  const { document, say, sent } = page;
  const [film, loop, late] = ['film', 'loop', 'late'].map((id) => document.getElementById(id));
  assert.deepEqual(sent, [{ type: 'sounds', ...tag }], 'it asks whether it is seen');
  loop.muted = true;
  loop.play();
  film.play();
  film.currentTime = 42;
  say({ type: 'seen', on: false });
  assert.deepEqual([film.paused, loop.paused], [true, false]);
  assert.deepEqual(page.media(), { type: 'media', held: true, places: [{ at: 0, time: 42 }] });

  // Nothing in it starts meanwhile, by its script, by an attribute or a key, or by turning its sound on.
  film.play();
  late.play();
  assert.deepEqual([film.paused, late.paused], [true, true]);
  loop.muted = false;
  loop.dispatchEvent(new page.window.Event('volumechange'));
  assert.equal(loop.paused, true);

  say({ type: 'seen', on: true });
  assert.deepEqual([film.paused, film.currentTime], [true, 42]);
  film.play();
  assert.equal(film.paused, false);
});

test('a page of muted loops alone holds nothing and plays on', (t) => {
  const page = soundPage(t, '<video id="loop"></video>');
  const loop = page.document.getElementById('loop');
  loop.muted = true;
  loop.play();
  page.say({ type: 'seen', on: false });
  assert.equal(loop.paused, false);
  assert.equal(page.media(), null);
});

test('a page cannot tell itself that it is seen', (t) => {
  const { window, document, say } = soundPage(t, '<audio id="song"></audio>');
  const song = document.getElementById('song');
  say({ type: 'seen', on: false });
  const data = { type: 'seen', on: true, ...tag };
  window.dispatchEvent(new window.MessageEvent('message', { data, source: window.__panel }));
  say({ type: 'seen', on: true }, window);
  song.play();
  assert.equal(song.paused, true);
});

test('Web Audio and a sound outside the document rest unseen and go on with the next press', async (t) => {
  const { window, say, press, media } = soundPage(t, '<button>x</button>');
  const context = new window.AudioContext();
  new window.AudioNode(context).connect();
  const music = new window.Audio();
  music.play();
  say({ type: 'seen', on: false });
  assert.deepEqual([context.state, music.paused, media().held], ['suspended', true, true]);
  context.resume();
  context.turn('running');
  assert.equal(context.state, 'suspended', 'not before it is seen');
  const second = new window.AudioContext();
  new window.AudioNode(second).connect();
  assert.equal(second.state, 'suspended', 'one made meanwhile neither');

  say({ type: 'seen', on: true });
  assert.deepEqual([context.state, music.paused], ['suspended', true]);
  await press();
  assert.deepEqual([context.state, music.paused, media().held], ['running', false, false]);

  // What the page itself stopped stays stopped.
  say({ type: 'seen', on: false });
  say({ type: 'seen', on: true });
  context.suspend();
  music.pause();
  await press();
  assert.deepEqual([context.state, music.paused], ['suspended', true]);
});

test('the frames inside a page hear of it too, and one that was stopped holds the page', (t) => {
  const { document, say, media } = soundPage(t, '<iframe id="embed"></iframe>');
  const embed = document.getElementById('embed').contentWindow;
  const heard = [];
  embed.postMessage = ({ type, on }) => heard.push([type, on]);
  say({ type: 'sounds' }, embed);
  say({ type: 'seen', on: false });
  assert.deepEqual(heard, [
    ['seen', true],
    ['seen', false],
  ]);
  say({ type: 'media', held: true, places: [] }, embed);
  assert.equal(media().held, true);
  say({ type: 'sounds' }, embed);
  assert.deepEqual(heard.at(-1), ['seen', false], 'one that loads again out of sight starts silent');
});

test('where nothing runs in an inner frame, a player that takes commands is told to pause', (t) => {
  const { document, say } = soundPage(t, '<iframe id="tube"></iframe>', true);
  const tube = document.getElementById('tube');
  Object.defineProperty(tube, 'src', { value: 'https://www.youtube.com/embed/x?enablejsapi=1' });
  const heard = [];
  tube.contentWindow.postMessage = (message) => heard.push(message);
  say({ type: 'seen', on: false });
  assert.equal(JSON.parse(heard.find((message) => typeof message === 'string')).func, 'pauseVideo');
});

/** `node` with its source as Chromium loads one: a new source lets `autoplay` start it again, and a seek lands only in what
 *  is seekable. */
function loadable({ window, halted, start }, node) {
  let time = 0;
  const tell = (type) => node.dispatchEvent(new window.Event(type));
  const state = { readyState: 0, duration: Number.NaN, end: 0 };
  const seek = (to) => {
    time = state.readyState ? Math.min(to, state.end) : to;
  };
  Object.defineProperties(node, {
    readyState: { get: () => state.readyState },
    duration: { get: () => state.duration },
    seekable: { get: () => ({ length: state.readyState ? 1 : 0, end: () => state.end }) },
    currentTime: { get: () => time, set: seek },
  });
  return {
    source() {
      Object.assign(state, { readyState: 0, duration: Number.NaN, end: 0 });
      time = 0;
      halted.delete(node);
      tell('emptied');
    },
    metadata(end) {
      Object.assign(state, { readyState: 1, duration: 120, end });
      seek(time);
      tell('loadedmetadata');
    },
    seekableTo(end) {
      state.end = end;
      tell('progress');
    },
    /** Enough of it is there: the browser starts it by itself, with no script's `play`. */
    enough() {
      state.readyState = 4;
      tell('canplay');
      if (node.autoplay && node.paused && !halted.has(node)) start(node);
    },
  };
}

for (const [name, load] of [
  ['its source is there at once', (film) => film.metadata(120)],
  [
    'its source comes late',
    (film) => {
      film.source();
      film.metadata(120);
    },
  ],
  [
    'it can be sought only later',
    (film) => {
      film.metadata(0);
      film.seekableTo(120);
    },
  ],
]) {
  test(`a page that was let go gets its video back at its place, paused: ${name}`, async (t) => {
    const page = soundPage(t, '<video id="film" autoplay></video>');
    const node = page.document.getElementById('film');
    const film = loadable(page, node);
    page.say({ type: 'media-to', places: [{ at: 0, time: 42 }] });
    await new Promise((resolve) => page.window.addEventListener('load', resolve));
    assert.deepEqual(page.media().places, [{ at: 0, time: 42 }], 'left again before it loads, it keeps its place');
    load(film);
    film.enough();
    assert.deepEqual([node.paused, node.currentTime], [true, 42]);
    node.play();
    assert.equal(node.paused, false, 'the page may play it from there');
  });
}

test('a video the user starts before it has loaded plays on from its place', async (t) => {
  const page = soundPage(t, '<video id="film"></video>');
  const node = page.document.getElementById('film');
  const film = loadable(page, node);
  page.say({ type: 'media-to', places: [{ at: 0, time: 42 }] });
  await new Promise((resolve) => page.window.addEventListener('load', resolve));
  Object.defineProperty(page.window.navigator, 'userActivation', { value: { isActive: true } });
  node.play();
  film.metadata(120);
  film.enough();
  assert.deepEqual([node.paused, node.currentTime], [false, 42]);
});

test('what a page played before the script came is silenced through the note its server put in', (t) => {
  const earlySound = readFileSync(
    new URL('../../../../native/core/crates/mixdog-workspace/src/pageserver/early-sound.js', import.meta.url),
    'utf8'
  );
  let context;
  let music;
  const { say } = soundPage(t, '', false, (window) => {
    // A page is noted only in a frame, which this window stands in for.
    window.eval(earlySound.replace('window.parent === window', 'false'));
    context = new window.AudioContext();
    new window.AudioNode(context).connect();
    music = new window.Audio();
    music.play();
  });
  say({ type: 'seen', on: false });
  assert.deepEqual([context.state, music.paused], ['suspended', true]);
});

test('a frame of another site that still sounds is emptied while unseen and loads again when shown', (t) => {
  const { document, window, say, sent } = soundPage(t, '<iframe id="late"></iframe><iframe id="reached"></iframe>');
  const went = [];
  const frames = ['late', 'reached'].map((id) => {
    const frame = document.getElementById(id);
    const inner = { postMessage() {}, location: { replace: (url) => went.push([id, url]) } };
    Object.defineProperties(frame, { src: { value: `https://${id}.test/` }, contentWindow: { value: inner } });
    return inner;
  });
  const hello = (source, late) => {
    // The event takes only a real window for its source.
    const event = new window.MessageEvent('message', { data: { type: 'sounds', late, ...tag } });
    jsdomUtils.implForWrapper(event).isTrusted = true;
    jsdomUtils.implForWrapper(event).source = source;
    jsdomUtils.implForWrapper(window)._dispatch(jsdomUtils.implForWrapper(event));
  };
  hello(frames[0], true);
  hello(frames[1], false);
  say({ type: 'seen', on: false });
  assert.ok(
    sent.some(({ type }) => type === 'late'),
    'it says that one is out of its reach'
  );
  assert.deepEqual(went, []);
  say({ type: 'empty' });
  assert.deepEqual(went, [['late', 'about:blank']]);
  say({ type: 'seen', on: true });
  assert.deepEqual(went.at(-1), ['late', 'https://late.test/']);
});
