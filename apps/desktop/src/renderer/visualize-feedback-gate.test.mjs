import assert from 'node:assert/strict';
import test from 'node:test';

import {
  consumeVisualizeChoiceGesture,
  createVisualizePickGate,
  VISUALIZE_PICK_TTL_MS,
  visualizeFreshCrop,
  visualizeSameDescription,
  visualizeSameMeasure,
} from './visualize-feedback-gate.ts';

test('a pick answer is taken only for the open request, once, and in time', () => {
  let n = 0;
  const gate = createVisualizePickGate(() => `id${++n}`);
  assert.equal(gate.accept('id1', 0), false, 'unsolicited: no trusted click opened a request');
  const first = gate.request(100);
  assert.equal(gate.accept('forged', 150), false, 'a guessed id is refused');
  assert.equal(gate.accept(first, 150), true);
  assert.equal(gate.accept(first, 160), false, 'one answer per click');
  const late = gate.request(1_000);
  assert.equal(gate.accept(late, 1_000 + VISUALIZE_PICK_TTL_MS + 1), false, 'stale answers are refused');
  const replaced = gate.request(2_000);
  const latest = gate.request(2_010);
  assert.equal(gate.accept(replaced, 2_020), false, 'a newer click supersedes');
  assert.equal(gate.accept(latest, 2_020), true);
  const cancelled = gate.request(3_000);
  gate.cancel();
  assert.equal(gate.accept(cancelled, 3_001), false);
  assert.match(createVisualizePickGate().request(0), /^[0-9a-f]{32}$/, 'real ids are unguessable');
});

/** Runs `ask` where the panel stands in `window` with its activation, focus and touchscreen as given. */
async function standing({ desktop, activation, focused = null, touchPoints = 0 }, ask) {
  const globals = {
    window: { mixdogDesktop: desktop },
    navigator: { userActivation: activation, maxTouchPoints: touchPoints },
    document: { activeElement: focused },
  };
  const previous = Object.keys(globals).map((name) => [name, Object.getOwnPropertyDescriptor(globalThis, name)]);
  for (const [name, value] of Object.entries(globals))
    Object.defineProperty(globalThis, name, { configurable: true, value });
  try {
    return await ask();
  } finally {
    for (const [name, descriptor] of previous) {
      if (descriptor) Object.defineProperty(globalThis, name, descriptor);
      else delete globalThis[name];
    }
  }
}
const pane = { sessionId: 's1', tabId: 'v1', pane: 2 };
const frame = {};
const choiceMeant = (by) => consumeVisualizeChoiceGesture(pane, by, frame);

test('desktop: a choice spends a gesture main saw in that pane, whatever this window’s own activation', async () => {
  const calls = [];
  const desktop = { visualizeConsumeGesture: async (target) => calls.push(target) === 1 };
  await standing({ desktop, activation: { isActive: true }, focused: frame }, async () => {
    assert.equal(await choiceMeant('person'), true);
    assert.equal(await choiceMeant('person'), false, 'one gesture, one choice');
    assert.equal(await choiceMeant('script'), false);
  });
  assert.deepEqual(calls[0], pane);
  const broken = { visualizeConsumeGesture: () => Promise.reject(new Error('ipc down')) };
  assert.equal(await standing({ desktop: broken, activation: { isActive: true } }, () => choiceMeant('person')), false);
});

test('desktop: a finger, a pen or an arrow key, which main does not count, picks in the pane that has the focus', async () => {
  const desktop = { visualizeConsumeGesture: async () => false };
  const picks = (state) => standing({ desktop, ...state }, () => choiceMeant('unheard'));
  assert.equal(await picks({ activation: { isActive: true }, focused: frame }), true);
  assert.equal(await picks({ activation: { isActive: false }, focused: frame }), false, 'nobody touched the window');
  const typing = { activation: { isActive: true }, focused: {} };
  assert.equal(await picks(typing), false, 'the user is typing elsewhere');
  assert.equal(await picks({ ...typing, touchPoints: 10 }), true, 'a finger may leave the focus there');
  const untouched = { activation: { isActive: false }, touchPoints: 10 };
  assert.equal(await picks(untouched), false, 'a touchscreen nobody touched');
  const { activation, focused } = typing;
  const byPage = standing({ desktop, activation, focused, touchPoints: 10 }, () => choiceMeant('script'));
  assert.equal(await byPage, false, 'the page’s own click');
});

test('without main the activation a tap in the frame gives this window stands behind a choice', async () => {
  const picks = (activation, by) => standing({ desktop: {}, activation }, () => choiceMeant(by));
  assert.equal(await picks({ isActive: true }, 'person'), true);
  assert.equal(await picks({ isActive: true }, 'unheard'), true);
  assert.equal(await picks({ isActive: false }, 'person'), false, 'the page’s word alone is not enough');
  assert.equal(await picks({ isActive: true }, 'script'), false, 'a tap that opened the page is no pick in it');
  assert.equal(await picks(undefined, 'person'), true, 'a browser that cannot tell: the page’s word');
  assert.equal(await picks(undefined, 'script'), false);
});

test('a crop uses only a fresh, complete answer for an element that stayed put', () => {
  const view = { x: 10, y: 20, width: 100, height: 40 };
  const pinned = { selector: 'form', view };
  const fresh = (overrides = {}) => ({
    selector: 'form',
    label: 'form',
    html: '',
    styles: {},
    box: view,
    view,
    masks: [{ x: 12, y: 22, width: 50, height: 10 }],
    masksOverflow: false,
    ...overrides,
  });
  assert.deepEqual(visualizeFreshCrop(pinned, fresh()), { view, masks: [{ x: 12, y: 22, width: 50, height: 10 }] });
  // The fresh masks replace the pick-time ones, including fields added since.
  const added = [
    { x: 12, y: 22, width: 50, height: 10 },
    { x: 12, y: 40, width: 50, height: 10 },
  ];
  assert.deepEqual(visualizeFreshCrop(pinned, fresh({ masks: added })).masks, added);
  assert.equal(visualizeFreshCrop(pinned, null), null, 'no fresh answer');
  assert.equal(visualizeFreshCrop(pinned, fresh({ masksOverflow: true, masks: [] })), null, 'too many secret fields');
  assert.equal(visualizeFreshCrop(pinned, fresh({ selector: 'main' })), null, 'another element');
  assert.equal(visualizeFreshCrop(pinned, fresh({ view: { ...view, y: 30 } })), null, 'moved');
  assert.equal(visualizeFreshCrop(pinned, fresh({ view: { ...view, width: 140 } })), null, 'resized');
  assert.ok(visualizeFreshCrop(pinned, fresh({ view: { ...view, x: 10.5 } })), 'sub-pixel jitter is fine');
});

test('after the shot the description must match exactly', () => {
  const view = { x: 10, y: 20, width: 100, height: 40 };
  const mask = { x: 12, y: 22, width: 50, height: 10 };
  const before = {
    selector: 'form',
    label: 'form',
    html: '',
    styles: {},
    box: view,
    view,
    masks: [mask],
    masksOverflow: false,
  };
  assert.equal(
    visualizeSameDescription(before, { ...before, masks: [{ ...mask }], label: 'changed label is fine' }),
    true
  );
  assert.equal(visualizeSameDescription(before, null), false);
  assert.equal(visualizeSameDescription(before, { ...before, masks: [] }), false, 'a mask vanished');
  assert.equal(visualizeSameDescription(before, { ...before, masks: [mask, mask] }), false, 'a mask appeared');
  assert.equal(visualizeSameDescription(before, { ...before, masks: [{ ...mask, height: 11 }] }), false);
  assert.equal(
    visualizeSameDescription(before, { ...before, view: { ...view, x: 10.01 } }),
    false,
    'no drift allowed after the shot'
  );
  assert.equal(visualizeSameDescription(before, { ...before, box: { ...view, y: 0 } }), false);
  assert.equal(visualizeSameDescription(before, { ...before, selector: 'div' }), false);
  assert.equal(visualizeSameDescription(before, { ...before, masksOverflow: true }), false);
});

test('a dragged HTML area keeps its crop only if the page measures it the same after the shot', () => {
  const mask = { x: 1, y: 2, width: 3, height: 4 };
  const before = { count: 2, masks: [mask], masksOverflow: false };
  assert.equal(visualizeSameMeasure(before, { count: 2, masks: [{ ...mask }], masksOverflow: false }), true);
  assert.equal(visualizeSameMeasure(before, null), false, 'no answer');
  assert.equal(visualizeSameMeasure(before, { ...before, count: 3 }), false, 'contents changed');
  assert.equal(visualizeSameMeasure(before, { ...before, masks: [] }), false, 'a mask vanished');
  assert.equal(visualizeSameMeasure(before, { ...before, masks: [{ ...mask, x: 2 }] }), false, 'a mask moved');
  assert.equal(visualizeSameMeasure(before, { ...before, masks: [], masksOverflow: true }), false);
  assert.equal(visualizeSameMeasure({ ...before, masksOverflow: true }, before), false);
});
