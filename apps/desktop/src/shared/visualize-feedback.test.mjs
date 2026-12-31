import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import {
  MAX_VISUALIZE_MASKS,
  VISUALIZE_FEEDBACK_TAG,
  visualizeFeedbackPageMessage,
  visualizeFeedbackScriptFor,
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
  const madeBy = (by) => visualizeFeedbackPageMessage({ ...tag, type: 'choice', choice: 'b', by }).by;
  assert.deepEqual([undefined, 'unheard', 'person', 'main'].map(madeBy), ['script', 'unheard', 'person', 'script']);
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

test('page messages: a tweaks report is bounded text or null', () => {
  assert.deepEqual(visualizeFeedbackPageMessage({ ...tag, type: 'tweaks', raw: '[]' }), { type: 'tweaks', raw: '[]' });
  assert.deepEqual(visualizeFeedbackPageMessage({ ...tag, type: 'tweaks', raw: 3 }), { type: 'tweaks', raw: null });
  assert.equal(visualizeFeedbackPageMessage({ ...tag, type: 'tweaks', raw: 'x'.repeat(50_000) }).raw.length, 20_000);
});

// jsdom marks every script-dispatched event untrusted; the user's own input stands in through its internals.
const jsdomUtils = createRequire(import.meta.url)('jsdom/lib/jsdom/living/generated/utils.js');
function userInput(window, node, change) {
  change(node);
  userEvent(node, new window.Event('input', { bubbles: true, composed: true }));
}
function userEvent(node, event) {
  const own = jsdomUtils.implForWrapper(event);
  own.isTrusted = true;
  jsdomUtils.implForWrapper(node)._dispatch(own);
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
  const last = () => visualizeFeedbackPageMessage(sent.filter(({ type }) => type === 'used').at(-1));
  const told = last();
  assert.equal(told.fields.length, 3);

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
  assert.deepEqual(last().fields, [], 'emptied again, nothing is put back');
});

test('a pick says who made it, and a label whose click goes on to its field is picked once', async (t) => {
  const { window, document, sent } = page(
    t,
    '<label data-choice="a" data-choice-group="g"><input type="radio">A</label><p data-choice="b"></p><button></button>'
  );
  const [label, card, button] = ['label', 'p', 'button'].map((name) => document.querySelector(name));
  const activation = { isActive: true };
  Object.defineProperty(window.navigator, 'userActivation', { value: activation });
  const press = (node, pointerType = '') =>
    userEvent(
      node,
      Object.assign(new window.MouseEvent('click', { bubbles: true, cancelable: true }), { pointerType })
    );
  const key = (type, name) => userEvent(card, new window.KeyboardEvent(type, { key: name, bubbles: true }));
  /** What the page told of `act`: who, and whether it picked. */
  const told = async (act) => {
    sent.length = 0;
    act();
    await settled();
    return sent.filter(({ type }) => type === 'choice').map(({ choice, selected, by }) => [choice, selected, by]);
  };

  assert.deepEqual(await told(() => press(label, 'mouse')), [['a', true, 'person']]);
  assert.deepEqual(await told(() => press(label, 'touch')), [['a', false, 'unheard']], 'a second press takes it back');
  assert.deepEqual(await told(() => press(card, 'pen')), [['b', true, 'unheard']]);
  // An arrow moves a radio group on by a click of its own; Enter and Space main counts itself.
  const typed = (name) => () => {
    key('keydown', name);
    press(card);
    key('keyup', name);
  };
  assert.deepEqual(await told(typed('ArrowDown')), [['b', false, 'unheard']]);
  assert.deepEqual(await told(typed('Enter')), [['b', true, 'person']]);
  // A click the page makes: of a press it is handling, some time after one, and of none.
  button.addEventListener('click', () => card.click());
  assert.deepEqual(await told(() => press(button, 'touch')), [['b', false, 'unheard']]);
  assert.deepEqual(await told(() => card.click()), [['b', true, 'person']]);
  activation.isActive = false;
  assert.deepEqual(await told(() => card.click()), [['b', false, 'script']]);
});

test('a browser without navigator.userActivation: only a trusted press is a person’s pick', async (t) => {
  const { window, document, sent, api } = page(
    t,
    '<label data-choice="a"><input type="checkbox"></label><button></button>'
  );
  assert.equal(window.navigator.userActivation, undefined);
  const by = async (act) => {
    sent.length = 0;
    act();
    await settled();
    return sent.filter(({ type }) => type === 'choice').map((message) => message.by);
  };
  const [label, field, button] = ['label', 'input', 'button'].map((name) => document.querySelector(name));
  const press = (node) => {
    const click = new window.MouseEvent('click', { bubbles: true, cancelable: true });
    userEvent(node, Object.assign(click, { pointerType: 'mouse' }));
  };
  assert.deepEqual(await by(() => label.click()), ['script'], 'a page that picks as it loads');
  const filled = { type: 'fill', fields: [{ selector: 'body > label > input', checked: !field.checked }] };
  assert.deepEqual(await by(() => api.apply(filled)), ['script'], 'a field filled in again');
  assert.deepEqual(await by(() => press(label)), ['person']);
  button.addEventListener('click', () => label.click());
  assert.deepEqual(await by(() => press(button)), ['person'], 'the page’s click of a press it is handling');
  assert.deepEqual(await by(() => label.click()), ['script'], 'and none after it');
});

test('a password is never told; a page that sets its own fields is not used', async (t) => {
  const { window, document, sent } = page(t, FORM);
  document.getElementById('letter').value = 'by the page';
  document.getElementById('letter').dispatchEvent(new window.Event('input', { bubbles: true }));
  await settled();
  assert.equal(
    sent.some(({ type }) => type === 'used'),
    false
  );
  userInput(window, document.getElementById('pw'), (node) => (node.value = 'hunter2-secret'));
  await settled();
  const told = sent.filter(({ type }) => type === 'used').at(-1);
  assert.deepEqual(told.fields, []);
  assert.doesNotMatch(JSON.stringify(sent), /hunter2/);
});

test('anything the user did beyond scrolling is told, whether or not a field shows it', async (t) => {
  const pointer = (window, type, init) =>
    Object.assign(new window.MouseEvent(type, { bubbles: true, ...init }), { pointerType: init.pointerType });
  const uses = {
    'a press on a canvas': (window, node) => userEvent(node, pointer(window, 'pointerdown', { pointerType: 'mouse' })),
    'a finger that taps': (window, node) => userEvent(node, pointer(window, 'pointerup', { pointerType: 'touch' })),
    'a key': (window, node) => userEvent(node, new window.KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true })),
    'a wheel the page takes': (window, node) => {
      node.addEventListener('wheel', (event) => event.preventDefault());
      userEvent(node, new window.WheelEvent('wheel', { bubbles: true, cancelable: true }));
    },
    'a press inside a page of its own, seen as it goes out of sight': (window) => {
      Object.defineProperty(window.navigator, 'userActivation', { value: { hasBeenActive: true } });
      window.dispatchEvent(
        new window.MessageEvent('message', { data: { type: 'seen', on: false, ...tag }, source: window.__panel })
      );
    },
    'a field its form took away': (window, node) => {
      userInput(window, node.nextElementSibling, (field) => (field.value = 'sent'));
      node.nextElementSibling.remove();
    },
  };
  const none = {
    'a finger that pans': (window, node) => userEvent(node, pointer(window, 'pointerdown', { pointerType: 'touch' })),
    'a wheel that scrolls': (window, node) => userEvent(node, new window.WheelEvent('wheel', { bubbles: true })),
    'a bare modifier': (window, node) =>
      userEvent(node, new window.KeyboardEvent('keydown', { key: 'Control', bubbles: true })),
    'the scrollbar': (window) =>
      userEvent(
        window.document.documentElement,
        pointer(window, 'pointerdown', { pointerType: 'mouse', clientX: 9_000 })
      ),
    'an event of the page': (window, node) =>
      node.dispatchEvent(pointer(window, 'pointerdown', { pointerType: 'mouse' })),
  };
  for (const [acts, told] of [
    [uses, true],
    [none, false],
  ])
    for (const [what, act] of Object.entries(acts)) {
      const { window, document, sent } = page(t, '<canvas></canvas><input>');
      act(window, document.querySelector('canvas'));
      const heard = () => sent.some(({ type }) => type === 'used');
      await settled();
      for (let turn = 0; told && !heard() && turn < 20; turn += 1) await settled();
      assert.equal(heard(), told, what);
    }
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

test('out of sight a page plays nothing at once; shown again its video stands where it was, and a muted loop goes on', async (t) => {
  const page = soundPage(
    t,
    '<video id="film"></video><video id="loop"></video><video id="still"></video><video id="next"></video><audio id="late"></audio>'
  );
  const { document, say, sent } = page;
  const [film, loop, still, next, late] = ['film', 'loop', 'still', 'next', 'late'].map((id) =>
    document.getElementById(id)
  );
  assert.deepEqual(sent, [{ type: 'sounds', ...tag }], 'it asks whether it is seen');
  for (const silent of [loop, still, next]) silent.muted = true;
  loop.play();
  still.play();
  film.play();
  film.currentTime = 42;
  say({ type: 'seen', on: false });
  assert.deepEqual([film.paused, loop.paused, still.paused], [true, true, true]);
  assert.deepEqual(page.media(), { type: 'media', watched: false, untold: false, places: [{ at: 0, time: 42 }] });

  // Nothing in it starts meanwhile, by its script, by an attribute or a key, or by turning its sound on.
  film.play();
  late.play();
  const started = next.play();
  assert.deepEqual([film.paused, late.paused, next.paused], [true, true, true]);
  still.muted = false;

  say({ type: 'seen', on: true });
  assert.deepEqual([film.paused, film.currentTime], [true, 42]);
  assert.deepEqual([loop.paused, next.paused, still.paused], [false, false, true]);
  await started;
  film.play();
  assert.equal(film.paused, false);

  for (const [type, value] of [
    ['enterpictureinpicture', film],
    ['leavepictureinpicture', null],
  ]) {
    Object.defineProperty(document, 'pictureInPictureElement', { configurable: true, value });
    film.dispatchEvent(new page.window.Event(type, { bubbles: true }));
    assert.equal(page.media().watched, value === film);
  }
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
