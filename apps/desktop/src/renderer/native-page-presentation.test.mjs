import assert from 'node:assert/strict';
import test from 'node:test';

import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

const RECT = { x: 10, y: 20, width: 300, height: 200 };
const PILL = { x: 100, y: 180, width: 80, height: 28 };

/** The pane of one page over a host that shows pages natively; `cover` says whether something is drawn over it. */
async function pane(t, host = {}) {
  let cover;
  const { window, document, restore } = installTestDom(null, {
    html: `<!doctype html><html data-theme="dark"><head><style>.p{color:red}</style></head><body>
      <input id="composer"><div role="dialog"><input id="answer"></div><div class="browser-pane-content"><div id="face"><textarea id="keyboard"></textarea></div>
      <div id="cover"></div><div id="pill" data-over-page=""><button id="out">-</button>
      <button id="in" aria-expanded="false">100%</button></div></div></body></html>`,
    globals: {
      MutationObserver: undefined,
      IntersectionObserver: class {
        constructor(callback) {
          cover = (covered) => callback([{ isVisible: !covered }]);
        }
        observe() {}
        disconnect() {}
      },
    },
  });
  globalThis.MutationObserver = window.MutationObserver;
  window.requestAnimationFrame = globalThis.requestAnimationFrame;
  window.cancelAnimationFrame = globalThis.cancelAnimationFrame;
  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'visible' });
  document.hasFocus = () => true;
  window.Element.prototype.checkVisibility = () => true;
  document.elementFromPoint = () => null;
  const at = (id) => document.getElementById(id);
  const box = (rect) => ({
    ...rect,
    left: rect.x,
    top: rect.y,
    right: rect.x + rect.width,
    bottom: rect.y + rect.height,
  });
  at('face').getBoundingClientRect = () => box(RECT);
  at('pill').getBoundingClientRect = () => box(PILL);
  at('pill').getClientRects = () => [box(PILL)];
  const views = [];
  window.open = (url, name) => {
    const view = { url, name, document: document.implementation.createHTMLDocument(''), closed: false };
    view.close = () => (view.closed = true);
    views.push(view);
    return view;
  };
  const page = { webContentsId: 1 };
  const steps = [];
  const shown = [];
  const { presentPageNatively } = await import('./native-page-presentation.ts');
  const presentation = presentPageNatively({
    face: at('face'),
    cover: at('cover'),
    keyboard: () => at('keyboard'),
    page: () => page,
    present: async (rect, placement) => {
      steps.push([rect ? 'page' : 'park', placement]);
      return { enabled: true, shown: rect !== null, ...(rect ? {} : host.parked) };
    },
    picture: async () => {
      steps.push(['picture']);
      await host.picture;
    },
    shown: (next) => shown.push(next),
  });
  t.after(() => {
    presentation.stop();
    restore();
  });
  await waitFor(() => cover);
  /** Puts what asks the person into the document, where `rect` says. */
  const ask = (html, rect) => {
    const element = document.createElement('div');
    element.innerHTML = html;
    element.firstChild.getBoundingClientRect = () => box(rect);
    document.body.append(element.firstChild);
    return document.body.lastChild;
  };
  return { at, ask, cover, page, shown, steps, views, window, presentation, names: () => steps.map(([step]) => step) };
}

test('nothing over the pane: the page itself, with what floats on it in a view above', async (t) => {
  const p = await pane(t);
  assert.deepEqual(p.names(), ['park'], 'not before it is known to be clear');
  p.cover(false);
  await waitFor(() => p.steps.at(-1)[1]?.over.length === 1);
  assert.deepEqual(p.shown, [true]);
  const [view] = p.views;
  assert.equal(view.url, 'about:blank');
  const [{ name, rect }] = p.steps.at(-1)[1].over;
  assert.equal(name, view.name);
  assert.ok(rect.x <= PILL.x && rect.y <= PILL.y && rect.width >= PILL.width && rect.height >= PILL.height);
  assert.equal(view.document.querySelectorAll('button').length, 2);
  assert.equal(view.document.documentElement.dataset.theme, 'dark');
  assert.equal(view.document.querySelectorAll('style').length, 1);
  let clicks = 0;
  p.at('in').addEventListener('click', () => clicks++);
  view.document.querySelectorAll('button')[1].click();
  assert.equal(clicks, 1, 'a click on it is one on the control');
  p.at('in').textContent = '110%';
  await waitFor(() => view.document.body.textContent.includes('110%'));
});

test('what opens over the page waits for its picture, then the page leaves', async (t) => {
  let give;
  const p = await pane(t, { picture: new Promise((resolve) => (give = resolve)) });
  p.cover(false);
  await waitFor(() => p.views.length === 1);
  p.cover(true);
  await waitFor(() => p.names().at(-1) === 'picture');
  assert.equal(p.shown.at(-1), true, 'the page stays until its picture is there');
  give();
  await waitFor(() => p.shown.at(-1) === false);
  assert.deepEqual(p.names().slice(-2), ['picture', 'park']);
  assert.equal(p.views[0].closed, true);
  p.cover(false);
  await waitFor(() => p.shown.at(-1) === true);
});

test('an open menu of a floating control is over the page too, and a page that gives no picture is not waited for', async (t) => {
  const silent = await pane(t, { picture: new Promise(() => {}) });
  silent.cover(false);
  await waitFor(() => silent.shown.at(-1) === true);
  silent.at('in').setAttribute('aria-expanded', 'true');
  await waitFor(() => silent.shown.at(-1) === false);
});

test('the page gives way to anything dragged, wherever that is, until it is let go', async (t) => {
  const p = await pane(t);
  p.cover(false);
  await waitFor(() => p.shown.at(-1) === true);
  const { holdAppDrag } = await import('./app-drag.ts');
  const letGo = holdAppDrag();
  await waitFor(() => p.shown.at(-1) === false);
  letGo();
  await waitFor(() => p.shown.at(-1) === true);
});

test('what asks the person takes the place at once, though the page gives no picture', async (t) => {
  const p = await pane(t, { picture: new Promise(() => {}) });
  p.cover(false);
  await waitFor(() => p.views.length === 1);
  const approval = '<section class="approval-prompt" role="alertdialog"></section>';
  const beside = p.ask(approval, { ...RECT, x: 400 });
  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.equal(p.shown.at(-1), true, 'one beside the page leaves it alone');
  beside.remove();
  for (const [what, place] of [
    [approval, { ...RECT, height: 30 }],
    ['<article class="question-card" data-asking="true"></article>', RECT],
    ['<div role="dialog" aria-modal="true"></div>', { ...RECT, x: 400 }],
  ]) {
    p.steps.length = 0;
    const asked = p.ask(what, place);
    await Promise.resolve();
    assert.deepEqual(p.names(), ['park'], `gone before ${what} is painted, without a picture`);
    await waitFor(() => p.shown.at(-1) === false);
    if (what === approval) asked.setAttribute('data-settled', 'true');
    else asked.remove();
    await waitFor(() => p.shown.at(-1) === true);
  }
  // It ends the wait that a menu began.
  p.cover(true);
  await waitFor(() => p.names().at(-1) === 'picture');
  p.ask(approval, RECT);
  await new Promise((resolve) => setTimeout(resolve, 5));
  assert.equal(p.names().at(-1), 'park');
});

test('a page shown already gets the keyboard back, and a host that gives native pages up ends it', async (t) => {
  const p = await pane(t);
  p.cover(false);
  await waitFor(() => p.views.length === 1 && p.steps.at(-1)[1].over.length === 1);
  p.steps.length = 0;
  p.at('keyboard').focus();
  p.presentation.giveKeyboard();
  await waitFor(() => p.steps.length === 1);
  assert.equal(p.steps[0][1].focus, true);
  p.steps.length = 0;
  p.page.nativeOff = true;
  p.presentation.recheck();
  await waitFor(() => p.shown.at(-1) === false);
  assert.equal(p.views[0].closed, true);
  p.page.nativeOff = false;
  p.presentation.recheck();
  p.cover(false);
  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.deepEqual(p.names(), [], 'nothing is asked of it any more');
});

test('typing goes on where the page goes: into its picture, and back into the page', async (t) => {
  const p = await pane(t, { parked: { focused: true } });
  p.at('composer').focus();
  p.cover(false);
  await waitFor(() => p.shown.at(-1) === true);
  assert.equal(p.steps.find(([step]) => step === 'page')[1].focus, false, 'typing elsewhere is left alone');
  p.cover(true);
  await waitFor(() => p.shown.at(-1) === false);
  await waitFor(() => p.window.document.activeElement === p.at('keyboard'));
  // A syllable begun in the picture ends there.
  p.at('keyboard').dispatchEvent(new p.window.Event('compositionstart', { bubbles: true }));
  p.steps.length = 0;
  p.cover(false);
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.deepEqual(p.names(), []);
  p.at('keyboard').dispatchEvent(new p.window.Event('compositionend', { bubbles: true }));
  await waitFor(() => p.shown.at(-1) === true);
  assert.equal(p.steps[0][1].focus, true);
  // What opened took the focus: it keeps it.
  p.at('answer').focus();
  p.cover(true);
  await waitFor(() => p.shown.at(-1) === false);
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(p.window.document.activeElement, p.at('answer'));
});
