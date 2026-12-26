// Settings → Composer: what a drag, the keys, the choice boxes and the basic looks leave stored, and what each piece tells.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import {
  applyPreset,
  getComposerLayout,
  hidingOrder,
  moveInHiding,
  moveItem,
  presetOf,
  setComposerLayout,
  usageFaceOf,
} from '../composer-layout.ts';
import { publishInheritedOrchestrationMode } from '../orchestration-mode-store.ts';
import { installTestDom } from '../test-support/test-dom.mjs';
import { publishUsageDashboard } from '../usage-dashboard-store.ts';
import { storeWorkflowOptions } from '../workflow-options-cache.ts';
import { ComposerStudioPanel } from './composer-studio.tsx';

const KEY = 'mixdog.desktop.composer-layout.v1';
const NEW_TASK_KEY = 'mixdog.desktop.new-task-composer-layout.v1';
const stored = (key = KEY) => JSON.parse(window.localStorage.getItem(key));
/** A place as it is stored, each capsule read as `goal line:1 git`. */
const at = (place, key = KEY) => stored(key).places[place].map((capsule) => capsule.join(' '));
const find = (selector) => document.querySelector(selector);
const all = (selector) => [...document.querySelectorAll(selector)];
const button = (name, within = '') => find(`${within} button[aria-label="${name}"]`);
const inPreview = (id) => find(`[data-zone] [data-studio-id="${id}"] > .composer-studio-face`);
/** What the preview shows an element say. */
const said = (id) => find(`[data-zone] [data-item="${id}"]`).textContent;
const inTray = (id) => find(`button[data-studio-id="${id}"]`);
/** What a zone hides for want of room. */
const outOf = (zone) => all(`[data-zone="${zone}"] .composer-item[data-folded]`).map((item) => item.dataset.item);
const ranks = (zone) => all(`[data-studio-ranks="${zone}"] [data-studio-rank]`).map((chip) => chip.dataset.studioRank);

const DAY = 86_400_000;
const HOST_ROWS = [
  {
    id: 'anthropic-oauth',
    group: 'oauth',
    authenticated: true,
    windows: [
      { label: '5H', usedPct: 12, resetAt: Date.now() + DAY / 4 },
      { label: '7D', usedPct: 72, resetAt: Date.now() + 3 * DAY },
    ],
  },
  {
    id: 'openai-oauth',
    group: 'oauth',
    authenticated: true,
    windows: [{ label: '7D', usedPct: 30, resetAt: Date.now() + DAY }],
  },
];
const ONE = [{ value: 'default', label: 'Default', active: true }];
const TWO = [...ONE, { value: 'review', label: 'Review', active: false }];

// jsdom lays nothing out: an element is 40 wide and a separator 5, side by side in its place; usage is 100 until it is
// folded at all. The three rows stand under one another, and under them a line of chips for each zone's order of hiding.
const ROWS = { island: [100, 34], composer: [140, 40], below: [184, 28] };
const RANKS_TOP = 300;
const RANK_LINES = ['island', 'composer', 'below'];
let rowWidth = 600;
/** What a zone's room is read from (composer-zone-fit.ts). */
const ROOMS = '.composer-studio-island, .composer-zone';
function widthOf(item) {
  if (item.hasAttribute('data-separator')) return 5;
  // The one being set is whole at every step (composer-studio.css).
  const whole = item.hasAttribute('data-picked') || !item.closest('[data-composer-fold]');
  return item.dataset.studioId.startsWith('usage') && whole ? 100 : 40;
}

function placeSpots(place) {
  const [zone, side] = place.dataset.place.split('-');
  const capsules = (zone === 'island' ? [...place.children] : [place]).map((node) => {
    const items = [...node.querySelectorAll('[data-studio-id]')].map((item) => [item, widthOf(item)]);
    return { node, items, width: items.reduce((sum, [, width]) => sum + width, 0) };
  });
  const total = capsules.reduce((sum, { width }) => sum + width, 0) + 10 * Math.max(0, capsules.length - 1);
  const edge = zone === 'composer' ? 30 : 0;
  let left = side === 'mid' ? (rowWidth - total) / 2 : /start|left/.test(side) ? edge : rowWidth - edge - total;
  const spots = new Map([[place, [left, total]]]);
  for (const { node, items, width } of capsules) {
    spots.set(node, [left, width]);
    let next = left;
    for (const [item, wide] of items) {
      spots.set(item, [next, wide]);
      next += wide;
    }
    left += width + 10;
  }
  return spots;
}

function boxOf(node) {
  const box = (left, top, width, height) => ({
    left,
    top,
    width,
    height,
    right: left + width,
    bottom: top + height,
    x: left,
    y: top,
  });
  const line = node.closest('[data-studio-ranks]');
  if (line) {
    const top = RANKS_TOP + 40 * RANK_LINES.indexOf(line.dataset.studioRanks);
    if (node === line) return box(0, top, rowWidth, 28);
    const turn = [...line.querySelectorAll('[data-studio-rank]')].indexOf(node.closest('[data-studio-rank]'));
    return box(50 * turn, top, 40, 28);
  }
  if (node.matches('.composer-studio-stage')) return box(0, 0, rowWidth, 240);
  if (node.matches('[data-studio-field]')) return box(0, ROWS.composer[0], rowWidth, ROWS.composer[1]);
  const zone = node.closest('[data-zone]');
  if (!zone) return node.closest('.composer-studio-tray') ? box(0, 400, 40, 28) : box(0, 0, 0, 0);
  const [top, height] = ROWS[zone.dataset.zone];
  if (node === zone) return box(0, top, rowWidth, height);
  const place = node.closest('[data-place]');
  const spot = place && placeSpots(place).get(node.closest('[data-studio-id]') ?? node);
  return spot ? box(spot[0], top, spot[1], height) : box(0, 0, 0, 0);
}

const PHONE = { userAgent: 'Mozilla/5.0 (Linux; Android 16) Mobile', platform: 'Linux', maxTouchPoints: 5 };

async function renderStudio(
  t,
  { snapshot = null, workflows = ONE, usage = [], layout, width = 600, watch, phone = false } = {}
) {
  const { root, window } = installTestDom(t, {
    rootId: 'root',
    expose: ['HTMLElement', 'Node', 'Element', 'KeyboardEvent', 'MutationObserver', 'localStorage'],
    globals: phone ? { navigator: PHONE } : {},
  });
  rowWidth = width;
  window.Element.prototype.getBoundingClientRect = function rect() {
    return boxOf(this);
  };
  window.Element.prototype.getClientRects = function rects() {
    const box = boxOf(this);
    return box.width ? [box] : this.matches(ROOMS) ? [boxOf(find('[data-studio-field]'))] : [];
  };
  Object.defineProperty(window.Element.prototype, 'clientWidth', {
    configurable: true,
    get() {
      return this.matches(ROOMS) ? rowWidth : 0;
    },
  });
  window.HTMLElement.prototype.setPointerCapture = () => undefined;
  window.HTMLElement.prototype.releasePointerCapture = () => undefined;
  window.mixdogDesktop = {
    invokeCapability: async () => ({ value: null, snapshot: null }),
    readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: null })),
  };
  storeWorkflowOptions(workflows);
  publishInheritedOrchestrationMode('swarm');
  publishUsageDashboard({ rows: usage });
  if (layout) setComposerLayout(layout(applyPreset(getComposerLayout(), 'detail')), 'conversation', phone);
  watch?.(window);
  const show = (active) => act(async () => root.render(React.createElement(ComposerStudioPanel, { snapshot, active })));
  await show(true);
  return show;
}

const send = (target, event) => act(async () => void target.dispatchEvent(event));
const press = (target) => act(async () => target.click());
const key = (target, name, more = {}) =>
  send(target, new window.KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true, ...more }));
const alt = (target, name) => key(target, name, { altKey: true });

/** A click as the mouse makes one; `.click()` is the keyboard's. */
const click = (target) =>
  send(target, new window.MouseEvent('click', { bubbles: true, cancelable: true, button: 0, detail: 1 }));

function pointer(type, target, x = 0, y = 0, pointerType = 'mouse', pointerId = 1) {
  const event = new window.MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    clientX: x,
    clientY: y,
    button: 0,
    buttons: type === 'pointerup' ? 0 : 1,
  });
  for (const [name, value] of Object.entries({ pointerId, pointerType, isPrimary: pointerId === 1 }))
    Object.defineProperty(event, name, { value });
  return send(target, event);
}
async function lift(source, x, y) {
  await pointer('pointerdown', source, 5, 5);
  await pointer('pointermove', document.body, x, y);
}
async function drag(source, x, y) {
  await lift(source, x, y);
  await pointer('pointerup', document.body, x, y);
}
/** Shows the conversation or a new task: the layout of that one is arranged. */
const scene = (name) =>
  press(all('.composer-studio-stage .mx-segments button').find((one) => one.textContent === name));
const look = (name) => all('.composer-studio-looks button').find((one) => one.textContent === name);
const looksPressed = () => all('.composer-studio-looks [aria-pressed="true"]').map((one) => one.textContent);
const ISLAND_Y = 117;
const BELOW_Y = 198;
const TRAY_Y = 420;

/** Picks an option for a part of the element whose settings are open. */
async function choose(part, option) {
  await press(button(part, '.composer-studio-faces'));
  await press(all('[role="option"]').find((row) => row.textContent.includes(option)));
}

async function narrow() {
  await key(find('.composer-studio-handle'), 'ArrowLeft');
  assert.ok(find('.composer-studio-hiding'), 'the narrowed preview shows the order of hiding');
}

const three = (start) => {
  const layout = { ...start, places: Object.fromEntries(Object.keys(start.places).map((place) => [place, []])) };
  layout.places['island-mid'] = [['goal', 'agents', 'git']];
  layout.places['below-left'] = [['tokens', 'speed']];
  layout.places['below-right'] = [['model']];
  return layout;
};

test('a piece dragged from the tray goes into a capsule where it is let go, or beside it as a capsule of its own', async (t) => {
  await renderStudio(t, { layout: three });
  assert.equal(window.localStorage.getItem(KEY).includes('outputs'), false);
  // goal | agents | git stand at 240 to 360.
  await lift(inTray('outputs'), 290, ISLAND_Y);
  assert.deepEqual(at('island-mid'), ['goal agents git'], 'nothing is stored while it is held');
  assert.equal(find('[data-studio-id="outputs"][data-held]').closest('[data-place]')?.dataset.place, 'island-mid');
  await pointer('pointerup', document.body, 290, ISLAND_Y);
  assert.deepEqual(at('island-mid'), ['goal outputs agents git']);
  assert.equal(inTray('outputs'), null, 'what is placed leaves the tray');
  assert.equal(document.activeElement, inPreview('outputs'));

  // Now at 220 to 380; just off its right end stands no capsule.
  await drag(inTray('time'), 395, ISLAND_Y);
  assert.deepEqual(at('island-mid'), ['goal outputs agents git', 'time']);
  await drag(inTray('branch'), 590, ISLAND_Y);
  assert.deepEqual(at('island-end'), ['branch'], 'far to the right is a place of its own');
});

test('a piece dragged within the preview changes its turn or its place, and out of it returns to the tray', async (t) => {
  await renderStudio(t, { layout: three });
  await drag(inPreview('git'), 245, ISLAND_Y);
  assert.deepEqual(at('island-mid'), ['git goal agents']);
  // tokens and speed stand at 0 to 80.
  await drag(inPreview('git'), 45, BELOW_Y);
  assert.deepEqual([at('island-mid'), at('below-left')], [['goal agents'], ['tokens git speed']]);
  await drag(inPreview('agents'), 60, 160);
  assert.deepEqual(at('composer-left'), ['agents'], 'the field takes it at once when it is let go');
  assert.ok(find('[data-studio-field][data-card]'), 'the field has two rows now');
  await drag(inPreview('git'), 300, TRAY_Y);
  assert.deepEqual(at('below-left'), ['tokens speed']);
  assert.ok(inTray('git'));
});

test('Escape gives a held piece back, and the page stays open', async (t) => {
  await renderStudio(t, { layout: three });
  const before = window.localStorage.getItem(KEY);
  await lift(inPreview('git'), 45, BELOW_Y);
  let heard = false;
  window.addEventListener('keydown', () => {
    heard = true;
  });
  await key(document.body, 'Escape');
  await pointer('pointerup', document.body, 45, BELOW_Y);
  assert.equal(window.localStorage.getItem(KEY), before);
  assert.equal(heard, false, 'Settings does not hear the key');
  assert.equal(find('[data-held]'), null);
});

test('a piece whose pointer is taken away is let go where it was, not put down by a later release', async (t) => {
  await renderStudio(t, { layout: three });
  const before = window.localStorage.getItem(KEY);
  const source = inPreview('git');
  await lift(source, 45, BELOW_Y);
  await pointer('lostpointercapture', source);
  assert.ok(find('[data-held]'), 'a finger only passes from what it pressed to the page');
  await pointer('lostpointercapture', find('.composer-studio-board'));
  assert.equal(find('[data-held]'), null);
  assert.equal(find('.drag-lift'), null, 'its card is gone');
  await pointer('pointerup', document.body, 45, BELOW_Y);
  assert.equal(window.localStorage.getItem(KEY), before);
});

test('the click a release makes does nothing; the next press counts', async (t) => {
  await renderStudio(t, { layout: (start) => moveItem(three(start), 'context', { place: 'below-right', beside: 0 }) });
  await drag(inPreview('context'), 45, BELOW_Y);
  await click(inPreview('context'));
  assert.equal(find('.composer-studio-faces'), null);
  await drag(inPreview('git'), 300, TRAY_Y);
  const off = find('[data-studio-id="agents"] > .composer-studio-off');
  await pointer('pointerdown', off);
  await click(off);
  assert.deepEqual(at('island-mid'), ['goal']);
});

test('a line goes between two pieces, never alone; the tray always has the next one ready', async (t) => {
  await renderStudio(t, { layout: three });
  assert.ok(inTray('line:1'));
  await drag(inTray('line:1'), 285, ISLAND_Y);
  assert.deepEqual(at('island-mid'), ['goal line:1 agents git']);
  assert.ok(inTray('line:2'));
  await drag(inTray('line:2'), 5, ISLAND_Y);
  assert.deepEqual(at('island-start'), [], 'an empty place has nothing to part');
  await press(find('[data-studio-id="line:1"] > .composer-studio-off'));
  assert.deepEqual(at('island-mid'), ['goal agents git']);
});

test('the keys put a piece everywhere the pointer can, and it keeps the focus', async (t) => {
  await renderStudio(t, { layout: three });
  await press(inTray('outputs'));
  assert.deepEqual(at('island-mid'), ['goal agents git outputs'], 'a press adds it to the end of the island');
  const step = async (name) => {
    await alt(inPreview('outputs'), name);
    assert.equal(document.activeElement, inPreview('outputs') ?? inTray('outputs'), name);
  };
  await step('ArrowRight');
  assert.deepEqual(at('island-mid'), ['goal agents git', 'outputs'], 'beside the capsule');
  await step('ArrowRight');
  assert.deepEqual([at('island-mid'), at('island-end')], [['goal agents git'], ['outputs']]);
  await step('ArrowLeft');
  await step('ArrowLeft');
  await step('ArrowLeft');
  assert.deepEqual(at('island-mid'), ['goal agents outputs git'], 'between two');
  await step('ArrowDown');
  assert.deepEqual(at('composer-left'), ['outputs']);
  await step('ArrowDown');
  assert.deepEqual(at('below-left'), ['tokens speed outputs']);
  await step('ArrowDown');
  assert.ok(inTray('outputs'), 'below the last zone it is out');
  await alt(inTray('outputs'), 'ArrowUp');
  assert.deepEqual(at('below-left'), ['tokens speed outputs'], 'and back in');
  await key(inPreview('outputs'), 'Delete');
  assert.deepEqual(at('below-left'), ['tokens speed']);
  assert.equal(document.activeElement, inTray('outputs'));
});

test('the keys take a line to every place that has something to part', async (t) => {
  await renderStudio(t, { layout: (start) => applyPreset(start, 'simple') });
  await alt(inPreview('line:1'), 'ArrowDown');
  assert.deepEqual(at('below-right'), ['model context line:1'], 'past the empty field and the empty left side');
  assert.equal(document.activeElement, inPreview('line:1'));
  await alt(inPreview('line:1'), 'ArrowUp');
  assert.deepEqual(at('island-mid'), ['goal agents shells branch files git line:1']);
});

test('a press adds a line where there is something to part, the island first', async (t) => {
  const only = (place, id) => (start) => {
    const layout = three(start);
    for (const other of Object.keys(layout.places)) layout.places[other] = other === place ? [[id]] : [];
    return layout;
  };
  const show = await renderStudio(t, { layout: only('below-right', 'model') });
  await press(inTray('line:1'));
  assert.deepEqual(at('below-right'), ['model line:1']);
  await act(async () => void setComposerLayout(only('island-end', 'git')(getComposerLayout())));
  await show(true);
  await press(inTray('line:1'));
  assert.deepEqual(at('island-end'), ['git line:1']);
});

/** The usage of a provider that is not connected, right after the goal. */
const withClaude = (start) => moveItem(three(start), 'usage:claude', { place: 'island-mid', capsule: 0, index: 1 });

test('a step of the keys goes past what the preview does not draw', async (t) => {
  await renderStudio(t, { layout: withClaude });
  await alt(inPreview('goal'), 'ArrowRight');
  assert.deepEqual(at('island-mid'), ['usage:claude agents goal git']);
  await alt(inPreview('goal'), 'ArrowLeft');
  assert.match(at('island-mid')[0], /goal.*agents.*git/);
});

test('a provider that is not connected takes no turn: the order of hiding counts what the page lists', async (t) => {
  await renderStudio(t, { layout: withClaude });
  await narrow();
  assert.deepEqual(ranks('island'), ['git', 'agents', 'goal']);
  assert.deepEqual(hidingOrder(getComposerLayout(), 'island'), ['git', 'usage:claude', 'agents', 'goal']);
  await alt(find('[data-studio-rank="git"]'), 'ArrowRight');
  assert.deepEqual(ranks('island'), ['agents', 'git', 'goal']);
  await alt(find('[data-studio-rank="git"]'), 'ArrowLeft');
  assert.deepEqual(ranks('island'), ['git', 'agents', 'goal']);
  // Between agents, the second of three, and goal.
  await drag(find('[data-studio-rank="git"]'), 95, RANKS_TOP + 14);
  assert.deepEqual(ranks('island'), ['agents', 'git', 'goal']);
  await drag(find('[data-studio-rank="goal"]'), 5, RANKS_TOP + 14);
  assert.deepEqual(ranks('island'), ['goal', 'agents', 'git']);
  await alt(find('[data-studio-rank="git"]'), 'ArrowRight');
  assert.deepEqual(ranks('island'), ['goal', 'agents', 'git'], 'the last one stays last');
  assert.ok(stored().hiding.island.includes('usage:claude'), 'it has its turn again once it is connected');
});

test('a row folds as soon as its pieces are wider than it; the one being set stays whole', async (t) => {
  await renderStudio(t, {
    usage: HOST_ROWS,
    // Whole, the four pieces and their gaps take 232, folded 172.
    width: 200,
    layout: (start) => moveItem(three(start), 'usage:claude', { place: 'below-right', capsule: 0, index: 1 }),
  });
  const below = () => [find('[data-zone="below"]').dataset.composerFold, outOf('below')];
  assert.deepEqual(below(), ['1', []]);
  await press(inPreview('usage:claude'));
  assert.deepEqual(below(), ['5', ['tokens']]);
});

test('closed with Settings, the page follows nothing; open again it shows what holds then', async (t) => {
  const followed = new Map();
  const count = (what, by) => followed.set(what, (followed.get(what) ?? 0) + by);
  const show = await renderStudio(t, {
    snapshot: { workflow: { id: 'default', name: 'Default' }, orchestrationMode: 'none' },
    usage: HOST_ROWS,
    layout: three,
    watch(window) {
      for (const target of [window, document]) {
        const { addEventListener, removeEventListener } = target;
        target.addEventListener = function add(type, ...rest) {
          count(type, 1);
          return addEventListener.call(this, type, ...rest);
        };
        target.removeEventListener = function remove(type, ...rest) {
          count(type, -1);
          return removeEventListener.call(this, type, ...rest);
        };
      }
      const observe = globalThis.ResizeObserver;
      globalThis.ResizeObserver = class {
        observe() {
          if (!this.on) count('ResizeObserver', 1);
          this.on = true;
        }
        disconnect() {
          if (this.on) count('ResizeObserver', -1);
          this.on = false;
        }
      };
      t.after(() => {
        globalThis.ResizeObserver = observe;
      });
      Object.defineProperty(document, 'fonts', {
        value: { addEventListener: (type) => count(type, 1), removeEventListener: (type) => count(type, -1) },
      });
    },
  });
  const now = () => [...followed].filter(([, times]) => times > 0).map(([what]) => what);
  for (const what of ['mixdog:composer-layout-changed', 'ResizeObserver', 'loadingdone'])
    assert.ok(now().includes(what), `${what} while open: ${now().join(', ')}`);
  await show(false);
  assert.deepEqual(now(), []);
  await act(async () => void setComposerLayout(moveItem(getComposerLayout(), 'git', null)));
  await show(true);
  assert.ok(inTray('git'));
});

test('each zone has an order of hiding of its own, changed by the keys and by a drag, and the preview follows it', async (t) => {
  await renderStudio(t, { layout: three });
  await narrow();
  assert.deepEqual(
    all('.composer-studio-zone > b').map((name) => name.textContent),
    ['Island', 'Composer', 'Below']
  );
  assert.deepEqual(
    [ranks('island'), ranks('composer'), ranks('below')],
    [['git', 'agents', 'goal'], [], ['tokens', 'speed', 'model']]
  );
  assert.equal(find('[data-studio-ranks="composer"]').textContent, 'None');

  await alt(find('[data-studio-rank="git"]'), 'ArrowRight');
  assert.deepEqual(ranks('island'), ['agents', 'git', 'goal']);
  assert.equal(document.activeElement, find('[data-studio-rank="git"]'));
  // speed, the second of three, past model.
  await drag(find('[data-studio-rank="speed"]'), 145, RANKS_TOP + 80 + 14);
  assert.deepEqual(ranks('below'), ['tokens', 'model', 'speed']);
  const { island, below, composer } = stored().hiding;
  assert.deepEqual([island.slice(0, 3), composer], [['agents', 'git', 'goal'], undefined]);
  assert.deepEqual(below.slice(0, 3), ['tokens', 'model', 'speed']);
  assert.deepEqual(at('island-mid'), ['goal agents git'], 'where the pieces stand is another matter');

  // Room for one piece in each row.
  rowWidth = 50;
  await alt(find('[data-studio-rank="goal"]'), 'ArrowLeft');
  assert.deepEqual(ranks('island'), ['agents', 'goal', 'git']);
  assert.deepEqual(
    [outOf('island'), outOf('below')],
    [
      ['goal', 'agents'],
      ['tokens', 'model'],
    ]
  );
  assert.deepEqual(
    all('[data-studio-rank][data-hidden]').map((chip) => chip.dataset.studioRank),
    ['agents', 'goal', 'tokens', 'model']
  );
});

test('what does not fit at the whole width stands dimmed in the order of hiding, under the tray', async (t) => {
  await renderStudio(t, { layout: three });
  assert.equal(find('.composer-studio-hiding'), null, 'all of it fits');
  // Room for one piece in each row.
  rowWidth = 50;
  await press(find('.composer-studio-tray [data-studio-id="context"]'));
  assert.ok(find('.composer-studio-tray'), 'there is more to add');
  const dimmed = (zone) => ranks(zone).filter((id) => find(`[data-studio-rank="${id}"]`).hasAttribute('data-hidden'));
  assert.deepEqual([dimmed('island').length, dimmed('below').length], [3, 2]);
  assert.deepEqual(
    [dimmed('island'), dimmed('below')].map((ids) => ids.sort()),
    [outOf('island').sort(), outOf('below').sort()]
  );
});

test('a press on usage opens its settings in place of the tray: what is picked is stored for that provider alone', async (t) => {
  await renderStudio(t, {
    usage: HOST_ROWS,
    snapshot: { provider: 'openai-oauth', model: 'gpt-5.2' },
    layout: (start) => moveItem(three(start), 'usage', { place: 'below-right', capsule: 0, index: 1 }),
  });
  await press(inPreview('usage'));
  assert.equal(find('.composer-studio-tray'), null);
  assert.equal(find('.composer-studio-faces h3').textContent, 'Model in use');
  const tabs = all('.composer-studio-faces [role="radiogroup"] > button');
  assert.equal(tabs.length, 2, 'a tab for each connected provider that reports limits');
  assert.equal(tabs.filter((tab) => tab.getAttribute('aria-checked') === 'true').length, 1);
  assert.equal(button('Limits', '.composer-studio-faces'), null, 'one limit leaves nothing to choose');
  const claude = tabs.find((tab) => tab.getAttribute('aria-checked') === 'false');
  await press(claude);

  await choose('Graph', 'Pie');
  await choose('Figure', 'Not shown');
  await choose('Limits', '5H');
  const face = () => stored().usage.claude;
  assert.deepEqual([face().graph, face().amount, face().limits], ['pie', null, ['claude:5H']]);
  assert.deepEqual(Object.keys(stored().usage), ['claude']);
  assert.ok(find('[data-zone="below"] [data-graph="pie"]'), 'the preview shows it at once');

  const order = usageFaceOf(getComposerLayout(), 'claude').order;
  await key(find('[data-studio-part="logo"] > [data-drag-handle]'), 'ArrowDown', { altKey: true });
  assert.deepEqual(face().order, [order[1], order[0], ...order.slice(2)]);

  await press(button('Back'));
  assert.ok(find('.composer-studio-tray'));
  assert.equal(document.activeElement, inPreview('usage'));
});

test('usage whose reset has passed is told as unknown until it is read again, never as 0%', async (t) => {
  const stale = { ...HOST_ROWS[1], windows: [{ label: '7D', usedPct: 30, resetAt: Date.now() - DAY }] };
  await renderStudio(t, {
    usage: [stale],
    layout: three,
    watch: (window) => {
      window.mixdogDesktop.readCapabilities = () => new Promise(() => undefined);
    },
  });
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.match(inTray('usage').textContent, /—$/);
  await act(async () => void publishUsageDashboard({ rows: HOST_ROWS }));
  assert.match(inTray('usage:codex').textContent, /30%$/);
});

test('context has settings too, and only providers that report limits are offered', async (t) => {
  await renderStudio(t, { layout: (start) => moveItem(three(start), 'context', { place: 'below-right', beside: 0 }) });
  assert.equal(find('.composer-studio-tray [data-studio-id^="usage"]'), null);
  await press(inPreview('context'));
  await choose('Tokens', '/');
  assert.equal(stored().context.tokens, 'of');
  await key(document.body, 'Escape');
  assert.ok(find('.composer-studio-tray'), 'Escape closes them, not the page');
});

test('a basic look starts the layout over and is stored by its name; the switch for the side panel stays as it was put', async (t) => {
  await renderStudio(t, { layout: (start) => moveInHiding(three(start), 'island', 'goal', 0) });
  assert.deepEqual(looksPressed(), []);
  const beside = find('[role="switch"]');
  assert.equal(beside.getAttribute('aria-checked'), 'true');
  await press(beside);
  assert.equal(stored().hideIslandBesidePanel, false);
  for (const [name, preset] of [
    ['Simple', 'simple'],
    ['Normal', 'basic'],
    ['Detailed', 'detail'],
    ['Two rows', 'two'],
  ]) {
    await press(look(name));
    assert.deepEqual([stored().preset, stored().places, stored().hiding], [preset, undefined, {}], name);
    assert.equal(presetOf(getComposerLayout()), preset);
    assert.deepEqual(looksPressed(), [name]);
  }
  assert.equal(stored().hideIslandBesidePanel, false);
});

const routeIn = (place) => (start) => (place ? moveItem(three(start), 'route', place) : three(start));
const words = (node) => node.textContent;

test('the workflow piece tells what the composer would: the mode alone while there is one workflow', async (t) => {
  await renderStudio(t, {
    snapshot: { workflow: { id: 'default', name: 'Default' }, orchestrationMode: 'none' },
    layout: routeIn({ place: 'below-right', capsule: 0, index: 0 }),
  });
  assert.equal(said('route'), 'Solo');
  await narrow();
  assert.equal(words(find('[data-studio-rank="route"]')), 'Solo');
});

test('with several workflows it is "workflow · mode" in the preview, the tray, the hand and the order of hiding', async (t) => {
  await renderStudio(t, {
    workflows: TWO,
    snapshot: { workflow: { id: 'review', name: 'Review' }, orchestrationMode: 'none' },
    layout: routeIn(null),
  });
  assert.equal(words(inTray('route')), 'WorkflowReview · Solo');
  await lift(inTray('route'), 395, ISLAND_Y);
  assert.equal(words(find('.composer-studio-stand')), 'WorkflowReview · Solo');
  assert.equal(said('route'), 'Review · Solo');
  await pointer('pointerup', document.body, 395, ISLAND_Y);
  assert.equal(said('route'), 'Review · Solo');

  // A new task starts with the workflow and the mode set for new ones, whatever this conversation has, each picked apart.
  await scene('New task');
  const chips = () => all('[data-zone] .composer-route-workflow').map(words);
  assert.deepEqual(chips(), ['Default', 'Swarm']);
  await key(inPreview('route'), 'Delete');
  assert.deepEqual(chips(), ['Default', 'Swarm'], 'a picker shows though it has no place');
  assert.equal(inPreview('route'), null, 'and is not to be moved');
  assert.equal(words(inTray('route')), 'WorkflowDefault · Swarm');
  await scene('In a conversation');
  assert.equal(said('route'), 'Review · Solo');
});

test('the switch over the preview chooses which layout every control arranges, and leaves the other alone', async (t) => {
  await renderStudio(t, { usage: HOST_ROWS, layout: three });
  const talk = window.localStorage.getItem(KEY);
  await scene('New task');
  assert.deepEqual(looksPressed(), ['Normal'], 'its default look');
  assert.equal(all('.composer-studio-looks button').length, 2);
  assert.equal(find('[role="switch"]'), null, 'it has no island to hide beside the panel');
  assert.deepEqual(
    all('.composer-studio-tray [data-studio-id]').map((chip) => chip.dataset.studioId),
    ['others', 'schedule', 'studio', 'usage', 'usage:codex', 'usage:claude', 'open:files', 'line:1', 'dot:1'],
    'only what can show before the first message'
  );

  await drag(inTray('others'), 300, ISLAND_Y);
  await press(inTray('open:files'));
  assert.deepEqual(at('island-mid', NEW_TASK_KEY), ['others open:files']);
  // project, route and branch stand at 0 to 120.
  await drag(inPreview('branch'), 5, BELOW_Y);
  assert.deepEqual(at('below-left', NEW_TASK_KEY), ['branch project route']);
  await press(inPreview('context'));
  await choose('Tokens', '/');
  await press(button('Back'));
  assert.equal(stored(NEW_TASK_KEY).context.tokens, 'of');
  await narrow();
  assert.deepEqual(
    [ranks('island'), ranks('below')],
    [['open:files', 'others'], ['context']],
    'the pickers and the model never hide'
  );
  await alt(find('[data-studio-rank="open:files"]'), 'ArrowRight');
  assert.deepEqual(ranks('island'), ['others', 'open:files']);
  assert.equal(window.localStorage.getItem(KEY), talk, 'the conversation keeps its own');
  await key(find('.composer-studio-handle'), 'End');

  await scene('In a conversation');
  assert.ok(inPreview('goal') && inTray('branch') && inTray('context') && find('[role="switch"]'));
  const fresh = window.localStorage.getItem(NEW_TASK_KEY);
  await key(inPreview('goal'), 'Delete');
  await press(look('Two rows'));
  assert.equal(stored().preset, 'two');
  assert.equal(window.localStorage.getItem(NEW_TASK_KEY), fresh);

  await scene('New task');
  assert.deepEqual(looksPressed(), []);
  await press(look('Normal'));
  const { preset, places, hiding, context } = stored(NEW_TASK_KEY);
  assert.deepEqual([preset, places, hiding, context.tokens], ['basic', undefined, {}, null], 'the default look again');
  assert.deepEqual(looksPressed(), ['Normal']);
  assert.equal(stored().preset, 'two');
});

test('a new task’s stored layout keeps what only a conversation has, which neither its preview nor its tray shows', async (t) => {
  const places = { 'island-mid': [['open:terminal']], 'composer-left': [['open:browser', 'goal']] };
  await renderStudio(t, {
    layout: three,
    watch: ({ localStorage }) => {
      localStorage.setItem(NEW_TASK_KEY, JSON.stringify({ ...stored(), preset: undefined, places }));
    },
  });
  assert.ok(inPreview('goal') && inTray('open:terminal'), 'a conversation has them');
  await scene('New task');
  for (const id of ['open:terminal', 'open:browser', 'goal'])
    assert.equal(find(`.composer-studio-board [data-studio-id="${id}"]`), null, id);
  assert.equal(find('[data-zone] .composer-island-capsule'), null, 'no empty capsule');
  assert.equal(find('[data-studio-field][data-card]'), null, 'the field has one row');
  await drag(inTray('others'), 300, ISLAND_Y);
  assert.deepEqual(at('island-mid', NEW_TASK_KEY), ['others', 'open:terminal']);
  assert.deepEqual(at('composer-left', NEW_TASK_KEY), ['open:browser goal'], 'they stay stored');
});

/** What touch-gestures.ts makes of a finger that holds still; tells whether the page took it. */
async function holdStill(target, x, y) {
  const event = new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: x, clientY: y });
  await send(target, event);
  return event.defaultPrevented;
}
const finger = (type, target, x, y) => pointer(type, target, x, y, 'touch');
const PHONE_KEY = 'mixdog.desktop.phone-composer-layout.v1';

test('a finger lifts what it holds still on; one that moves first scrolls the page', async (t) => {
  await renderStudio(t, { layout: three, phone: true });
  const before = window.localStorage.getItem(PHONE_KEY);
  await finger('pointerdown', inTray('outputs'), 5, 420);
  await finger('pointermove', document.body, 5, 380);
  assert.equal(find('[data-held]'), null, 'a swipe over a piece holds nothing');
  assert.equal(await holdStill(inTray('outputs'), 5, 380), false);
  await finger('pointerup', document.body, 5, 380);
  assert.equal(window.localStorage.getItem(PHONE_KEY), before);

  await finger('pointerdown', inTray('outputs'), 5, 420);
  await finger('pointermove', document.body, 8, 422);
  assert.equal(await holdStill(inTray('outputs'), 5, 420), true);
  assert.ok(find('[data-held]'));
  await finger('pointermove', document.body, 290, ISLAND_Y);
  await finger('pointerup', document.body, 290, ISLAND_Y);
  assert.deepEqual(at('island-mid', PHONE_KEY), ['goal outputs agents git']);
  assert.equal(window.localStorage.getItem(KEY), null, 'a PC’s layout is not touched');
});

for (const [name, happens] of [
  ['a second finger', () => pointer('pointerdown', document.body, 40, 60, 'touch', 2)],
  ['the screen turned', () => send(window, new window.Event('resize'))],
  [
    'the page put away',
    () => {
      Object.defineProperty(document, 'visibilityState', { value: 'hidden', configurable: true });
      return send(document, new window.Event('visibilitychange'));
    },
  ],
])
  test(`what a finger holds goes back where it was: ${name}`, async (t) => {
    await renderStudio(t, { layout: three, phone: true });
    const before = window.localStorage.getItem(PHONE_KEY);
    for (const source of [() => inTray('outputs'), () => find('[data-studio-rank="speed"]')]) {
      await finger('pointerdown', source(), 5, 420);
      assert.equal(await holdStill(source(), 5, 420), true);
      await finger('pointermove', document.body, 290, ISLAND_Y);
      assert.ok(find('[data-held]'));
      await happens();
      assert.equal(find('[data-held]'), null);
      await finger('pointermove', document.body, 290, ISLAND_Y);
      await finger('pointerup', document.body, 290, ISLAND_Y);
      assert.equal(window.localStorage.getItem(PHONE_KEY), before);
      assert.ok(inTray('outputs'));
    }
  });

test('on a PC a finger lifts as it moves, as a mouse does', async (t) => {
  await renderStudio(t, { layout: three, usage: HOST_ROWS });
  await finger('pointerdown', inTray('outputs'), 5, 420);
  await finger('pointermove', document.body, 5, 414);
  assert.ok(find('[data-held]'));
  await finger('pointermove', document.body, 290, ISLAND_Y);
  await finger('pointerup', document.body, 290, ISLAND_Y);
  assert.deepEqual(at('island-mid'), ['goal outputs agents git']);
  await press(inTray('context'));
  await press(inPreview('context'));
  const handles = all('[data-drag-handle]').map((one) => one.dataset.dragHandle);
  assert.ok(find('[data-studio-part] [data-drag-handle]'));
  assert.deepEqual([...new Set(handles)], ['grip touch']);
});

test('a finger need not aim: between two rows the nearer one takes it, and off the preview it is out', async (t) => {
  await renderStudio(t, { layout: three, phone: true });
  const put = async (id, y) => {
    const source = inTray(id) ?? inPreview(id);
    await finger('pointerdown', source, 5, 5);
    await holdStill(source, 5, 5);
    await finger('pointermove', document.body, 590, y);
    await finger('pointerup', document.body, 590, y);
    return find(`[data-zone] [data-studio-id="${id}"]`)?.closest('[data-place]').dataset.place ?? null;
  };
  // The rows stand at 100 to 134, 140 to 180 and 184 to 212, the preview at 0 to 240.
  assert.equal(await put('time', 20), 'island-end', 'over the island');
  assert.equal(await put('time', 235), 'below-right', 'under the line');
  assert.equal(await put('time', 178), 'composer-right');
  assert.equal(await put('time', 300), null);
  assert.ok(inTray('time'));
});

test('on a phone a press opens an element with a way to take it out, and the order of hiding is there at once', async (t) => {
  await renderStudio(t, { layout: three, phone: true });
  assert.ok(find('.composer-studio-tray') && find('.composer-studio-hiding'));
  assert.deepEqual(ranks('below'), ['tokens', 'speed', 'model']);
  assert.equal(find('.composer-studio-handle'), null, 'the preview has the phone’s own width');
  assert.equal(all('.composer-studio-tray .composer-studio-chips').length, 1, 'the elements wrap as one list');
  assert.equal(find('.composer-studio-off'), null);
  await press(inPreview('agents'));
  assert.equal(find('.composer-studio-faces h3').textContent, 'Agents');
  await press(all('.composer-studio-faces button').find((one) => one.textContent === 'Remove'));
  assert.deepEqual(at('island-mid', PHONE_KEY), ['goal git']);
  assert.equal(find('.composer-studio-faces'), null);
  // One the preview has no room for is reached by its turn.
  await press(find('[data-studio-rank="speed"]'));
  assert.equal(find('.composer-studio-faces h3').textContent, 'Speed');
  await press(button('Back', '.composer-studio-faces'));
  assert.ok(find('.composer-studio-tray'));
});
