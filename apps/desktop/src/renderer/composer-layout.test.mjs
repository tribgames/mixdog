import assert from 'node:assert/strict';
import test, { after, beforeEach } from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
});
after(restore);

const {
  appearsIn,
  applyPreset,
  capsulesWithout,
  DEFAULT_CONTEXT_FACE,
  DEFAULT_USAGE_FACE,
  drawnCapsules,
  editContextFace,
  editUsageFace,
  fitZone,
  getComposerLayout,
  hidingOrder,
  idleSeparators,
  moveInHiding,
  moveItem,
  PLACES,
  PRESET_IDS,
  PRESETS,
  phoneLook,
  placeOf,
  presetOf,
  SCENE_PRESETS,
  setComposerLayout,
  spareSeparator,
  subscribeComposerLayout,
  usageFaceOf,
} = await import('./composer-layout.ts');

const KEY = 'mixdog.desktop.composer-layout.v1';
const NEW_TASK_KEY = 'mixdog.desktop.new-task-composer-layout.v1';
const store = (value, key = KEY) =>
  window.localStorage.setItem(key, typeof value === 'string' ? value : JSON.stringify(value));
/** What an earlier version's composer style left on the device. */
const setComposerStyle = (style) => window.localStorage.setItem('mixdog.desktop.composer-style.v1', style);
const stored = (key = KEY) => JSON.parse(window.localStorage.getItem(key));
const detail = () => applyPreset(getComposerLayout(), 'detail');
/** A layout holding only what is given, each capsule written as `goal line:1 git`. */
const layoutOf = (places) => ({
  ...detail(),
  places: Object.fromEntries(
    PLACES.map((place) => [place, (places[place] ?? []).map((capsule) => capsule.split(' '))])
  ),
});
const at = (layout, place) => layout.places[place].map((capsule) => capsule.join(' '));
/** The places that hold something. */
const held = (layout) =>
  Object.fromEntries(PLACES.filter((place) => layout.places[place].length).map((place) => [place, at(layout, place)]));

beforeEach(() => {
  window.localStorage.clear();
  setComposerStyle('detail');
});

test('an element goes into a capsule at an index, beside one, and out; the layout given stays as it was', () => {
  const start = layoutOf({ 'island-mid': ['goal agents', 'git'] });
  const joined = moveItem(start, 'outputs', { place: 'island-mid', capsule: 0, index: 1 });
  assert.deepEqual(at(joined, 'island-mid'), ['goal outputs agents', 'git']);
  const beside = moveItem(joined, 'outputs', { place: 'island-mid', beside: 1 });
  assert.deepEqual(at(beside, 'island-mid'), ['goal agents', 'outputs', 'git']);
  const elsewhere = moveItem(beside, 'outputs', { place: 'island-end', beside: 0 });
  assert.deepEqual(at(elsewhere, 'island-mid'), ['goal agents', 'git']);
  assert.deepEqual(at(elsewhere, 'island-end'), ['outputs']);
  const out = moveItem(elsewhere, 'outputs', null);
  assert.equal(placeOf(out, 'outputs'), null);
  assert.equal(placeOf(elsewhere, 'outputs'), 'island-end');
  assert.deepEqual(at(start, 'island-mid'), ['goal agents', 'git']);
});

test('outside the island a place keeps one capsule', () => {
  const start = layoutOf({ 'below-right': ['model context'] });
  const first = moveItem(start, 'cost', { place: 'below-right', beside: 0 });
  assert.deepEqual(at(first, 'below-right'), ['cost model context']);
  const last = moveItem(start, 'cost', { place: 'below-right', beside: 1 });
  assert.deepEqual(at(last, 'below-right'), ['model context cost']);
  const alone = moveItem(start, 'cost', { place: 'composer-left', beside: 0 });
  assert.deepEqual(at(alone, 'composer-left'), ['cost']);
});

test('the middle dot travels along within the zone and is dropped beyond it', () => {
  const start = detail();
  assert.deepEqual(capsulesWithout(start, 'below-left', 'cache'), [['tokens', 'dot:1', 'speed']]);
  const move = (id, index, place = 'below-left') => moveItem(start, id, { place, capsule: 0, index });
  assert.deepEqual(at(move('cache', 0), 'below-left'), ['cache dot:2 tokens dot:1 speed']);
  assert.deepEqual(at(move('cache', 1), 'below-left'), ['tokens dot:2 cache dot:1 speed']);
  assert.deepEqual(at(move('cache', 2), 'below-left'), ['tokens dot:1 cache dot:2 speed']);
  assert.deepEqual(at(move('tokens', 3), 'below-left'), ['speed dot:2 cache dot:1 tokens']);
  const right = move('cache', 4, 'below-right');
  assert.deepEqual(at(right, 'below-left'), ['tokens dot:1 speed']);
  assert.deepEqual(at(right, 'below-right'), ['route line:2 model context dot:2 cache']);
  const island = move('cache', 7, 'island-mid');
  assert.deepEqual(at(island, 'below-left'), ['tokens dot:1 speed']);
  assert.deepEqual(at(island, 'island-mid'), ['goal agents shells line:1 branch files git cache']);
});

test('an element put anywhere in the readouts and taken out again leaves them as they were', () => {
  const start = detail();
  const [readouts] = start.places['below-left'];
  for (let index = 0; index <= readouts.length; index += 1) {
    const inside = moveItem(start, 'time', { place: 'below-left', capsule: 0, index });
    assert.equal(at(inside, 'below-left')[0], readouts.toSpliced(index, 0, 'time').join(' '));
    assert.deepEqual(capsulesWithout(inside, 'below-left', 'time'), [readouts], `held at ${index}`);
    assert.deepEqual(moveItem(inside, 'time', null).places, start.places, `out of ${index}`);
  }
});

test('what parted an element from those it left goes with it, and a capsule of separators only does not exist', () => {
  const start = layoutOf({ 'island-mid': ['goal line:1 git', 'dot:3 agents line:2'] });
  assert.deepEqual(at(moveItem(start, 'git', null), 'island-mid'), ['goal', 'dot:3 agents line:2']);
  assert.deepEqual(at(moveItem(start, 'agents', null), 'island-mid'), ['goal line:1 git']);
  assert.deepEqual(
    at(moveItem(start, 'line:1', { place: 'island-mid', beside: 0 }), 'island-mid'),
    ['goal git', 'dot:3 agents line:2'],
    'a separator beside a capsule is out'
  );
});

test('a separator is offered under a free number, stays where it parts nothing, and is not drawn there', () => {
  const start = detail();
  assert.equal(spareSeparator(start, 'line'), 'line:3');
  assert.equal(spareSeparator(moveItem(start, 'line:1', null), 'line'), 'line:1');
  const edge = moveItem(start, 'line:3', { place: 'island-mid', capsule: 0, index: 0 });
  assert.deepEqual(at(edge, 'island-mid'), ['line:3 goal agents shells line:1 branch files git']);
  assert.deepEqual(idleSeparators(edge.places['island-mid'][0]), ['line:3']);
  assert.deepEqual(idleSeparators(['goal', 'line:1', 'dot:1', 'git', 'dot:2', 'line:2']), ['dot:1', 'dot:2', 'line:2']);
  const shown = (id) => id !== 'goal' && id !== 'others';
  assert.deepEqual(idleSeparators(['goal', 'line:1', 'git'], shown), ['line:1']);
  assert.deepEqual(drawnCapsules([['goal', 'line:1', 'git', 'dot:1', 'files'], ['others']], shown), [
    ['git', 'dot:1', 'files'],
  ]);
});

test('a preset is told by its places whatever the numbers of its separators, and starts over', () => {
  for (const preset of PRESET_IDS) assert.equal(presetOf(applyPreset(detail(), preset)), preset);
  const changed = moveItem(detail(), 'line:2', null);
  assert.equal(presetOf(changed), null);
  const back = moveItem(changed, 'line:9', { place: 'below-right', capsule: 0, index: 1 });
  assert.equal(presetOf(back), 'detail');
  const split = moveItem(detail(), 'git', { place: 'island-mid', beside: 1 });
  assert.equal(presetOf(split), null);

  let own = editUsageFace(back, 'claude', { name: 'words' });
  own = moveInHiding(editContextFace(own, { amount: 'left' }), 'below', 'model', 0);
  const again = applyPreset({ ...own, hideIslandBesidePanel: false }, 'two');
  assert.deepEqual(again, {
    places: PRESETS.two,
    hiding: {},
    usage: {},
    context: DEFAULT_CONTEXT_FACE,
    hideIslandBesidePanel: false,
  });
});

test('a face belongs to its provider and never shows nothing', () => {
  const start = detail();
  assert.equal(usageFaceOf(start, 'claude'), DEFAULT_USAGE_FACE);
  const named = editUsageFace(start, 'claude', { name: 'words', limits: ['7D'] });
  assert.deepEqual(usageFaceOf(named, 'claude'), { ...DEFAULT_USAGE_FACE, name: 'words', limits: ['7D'] });
  assert.equal(usageFaceOf(named, 'codex'), DEFAULT_USAGE_FACE);
  assert.equal(usageFaceOf(editUsageFace(named, 'claude', { limits: [] }), 'claude').limits, 'all');
  assert.equal(usageFaceOf(editUsageFace(named, 'claude', { limits: 'most' }), 'claude').limits, 'most');
  assert.equal(editUsageFace(start, 'claude', { name: null, graph: null, amount: null, reset: null }), start);
  assert.equal(editContextFace(start, { graph: null }), start);
  assert.deepEqual(editContextFace(start, { graph: null, tokens: 'of' }).context, {
    ...DEFAULT_CONTEXT_FACE,
    graph: null,
    tokens: 'of',
  });
});

test('each zone hides in the default order until the user gives it another', () => {
  const start = layoutOf({
    'island-start': ['others goal agents shells'],
    'island-mid': ['usage usage:claude files branch git outputs pull open:terminal unheard-of'],
    'below-left': ['model context usage usage:codex route project time cache speed tokens cost'],
  });
  const island = 'open:terminal pull outputs git branch files usage:claude usage shells agents goal others';
  assert.equal(hidingOrder(start, 'island').join(' '), island);
  assert.equal(
    hidingOrder(start, 'below').join(' '),
    'cost tokens speed cache time project route usage:codex usage context model'
  );
  assert.deepEqual(hidingOrder(start, 'composer'), []);

  const ordered = moveInHiding(start, 'below', 'cost', 10);
  assert.equal(hidingOrder(ordered, 'below').at(-1), 'cost');
  assert.equal(hidingOrder(ordered, 'island').join(' '), island);
  const away = moveItem(ordered, 'cost', null);
  assert.ok(!hidingOrder(away, 'below').includes('cost'));
  const later = moveInHiding(away, 'below', 'model', 0);
  const back = moveItem(later, 'cost', { place: 'below-left', beside: 0 });
  assert.equal(hidingOrder(back, 'below')[0], 'model');
  assert.equal(hidingOrder(back, 'below').at(-1), 'cost', 'one that comes back has its turn again');
  const added = moveItem(back, 'outputs', { place: 'below-left', beside: 0 });
  const order = hidingOrder(added, 'below');
  assert.equal(order.indexOf('outputs'), order.indexOf('route') - 1, 'a new one takes its default turn');
  assert.equal(moveInHiding(start, 'below', 'goal', 0), start);
});

const spacing = { line: 1, dot: 3, items: 0, capsule: 0, capsules: 7, places: 8 };

test('a zone folds step by step, only as far as it must', () => {
  const layout = layoutOf({ 'below-left': ['tokens'], 'below-right': ['usage'] });
  const widths = new Map([
    ['tokens', [50, 50, 50, 20]],
    ['usage', [100, 80, 70, 70, 40, 30]],
  ]);
  const fit = (room) => fitZone(layout, 'below', { room, widths, spacing });
  for (const [step, room] of [158, 138, 128, 98, 68, 58].entries()) {
    assert.deepEqual(fit(room), { step, hidden: [] });
    assert.notDeepEqual(fit(room - 1), { step, hidden: [] });
  }
  assert.deepEqual(fit(57), { step: 5, hidden: ['tokens'] });
  assert.deepEqual(fit(1), { step: 5, hidden: ['tokens'] }, 'the last one stays');
});

test('a zone that wraps folds for its widest place alone, and hides only in a place that is too full', () => {
  const widths = new Map([
    ['project', [50, 20]],
    ['model', [60, 50, 40]],
    ['usage', [40, 30, 20]],
  ]);
  const fit = (places, room) =>
    fitZone(layoutOf(places), 'below', { room, widths, spacing, wraps: true, keep: ['project', 'model'] });
  const apart = { 'below-left': ['project'], 'below-right': ['usage model'] };
  for (const [room, step] of Object.entries({ 158: 0, 100: 0, 99: 1, 79: 2, 60: 2 })) {
    assert.deepEqual(fit(apart, Number(room)), { step, hidden: [] }, `${room}px`);
  }
  assert.deepEqual(fit(apart, 59), { step: 5, hidden: ['usage'] });
  assert.deepEqual(fit({ 'below-left': ['project tokens'], 'below-right': ['usage model'] }, 60).hidden, []);
  // One place with the model and a picker has two rows of its own.
  const together = { 'below-left': ['project usage model'] };
  for (const [room, step] of Object.entries({ 150: 0, 100: 0, 90: 0, 89: 1, 50: 1, 49: 2 })) {
    assert.deepEqual(fit(together, Number(room)), { step, hidden: [] }, `${room}px`);
  }
  assert.deepEqual(fit(together, 39), { step: 5, hidden: ['usage'] });
});

test('elements hide in the order of the zone and take their separators and capsules with them', () => {
  const layout = layoutOf({ 'island-mid': ['goal line:1 git', 'files dot:1 branch'] });
  const widths = new Map(['goal', 'git', 'files', 'branch'].map((id) => [id, [10]]));
  const fit = (room, more) => fitZone(layout, 'island', { room, widths, spacing, ...more }).hidden;
  assert.deepEqual(fit(51), []);
  assert.deepEqual(fit(50), ['git']);
  assert.deepEqual(fit(40), ['git']);
  assert.deepEqual(fit(39), ['git', 'branch']);
  assert.deepEqual(fit(26), ['git', 'branch', 'files']);
  assert.deepEqual(fit(50, { keep: ['git'] }), ['branch']);
  assert.deepEqual(fit(1, { keep: ['git', 'goal'] }), ['branch', 'files']);
  assert.deepEqual(fitZone(moveInHiding(layout, 'island', 'goal', 0), 'island', { room: 50, widths, spacing }).hidden, [
    'goal',
  ]);
});

test('an element with nothing to tell takes no room and is not counted among the hidden', () => {
  const layout = layoutOf({ 'island-mid': ['goal line:1 git', 'files'] });
  const widths = new Map([
    ['goal', [10]],
    ['files', []],
  ]);
  assert.deepEqual(fitZone(layout, 'island', { room: 10, widths, spacing }), { step: 0, hidden: [] });
  assert.deepEqual(fitZone(layout, 'island', { room: 5, widths, spacing }), { step: 5, hidden: [] });
});

test('what stands in a zone beside its layout takes room at every step and never hides', () => {
  const layout = layoutOf({ 'island-mid': ['goal git'] });
  const widths = new Map([
    ['goal', [40]],
    ['git', [40]],
  ]);
  const fit = (room) => fitZone(layout, 'island', { room, widths, spacing, fixed: [50, 50, 50, 20] });
  assert.deepEqual(fit(130), { step: 0, hidden: [] });
  assert.deepEqual(fit(129), { step: 3, hidden: [] });
  assert.deepEqual(fit(99), { step: 5, hidden: ['git'] });
});

test('what gave way comes back only with room to spare, whatever else a zone holds by now', () => {
  const layout = layoutOf({ 'island-mid': ['git files agents goal'] });
  const only = (...ids) => new Map(ids.map((id) => [id, [20, 20, 20, 10]]));
  const fit = (room, ids, shown, spare = 5) =>
    fitZone(layout, 'island', { room, widths: only(...ids), spacing, shown, spare });
  const all = ['git', 'files', 'agents', 'goal'];
  assert.deepEqual(fit(84, all, { step: 3, hidden: [] }), { step: 3, hidden: [] });
  assert.deepEqual(fit(85, all, { step: 3, hidden: [] }), { step: 0, hidden: [] });
  assert.deepEqual(fit(80, all, { step: 0, hidden: [] }), { step: 0, hidden: [] }, 'what stands needs none');
  assert.deepEqual(fit(34, all, { step: 5, hidden: ['git'] }), { step: 5, hidden: ['git'] });
  assert.deepEqual(fit(45, all, { step: 5, hidden: ['git'] }), { step: 3, hidden: [] });
  assert.deepEqual(fit(1_000, all, { step: 5, hidden: ['git'] }, Number.POSITIVE_INFINITY), {
    step: 5,
    hidden: ['git'],
  });
  // The two that had gone have nothing to tell any more, and others stand there.
  assert.deepEqual(fit(10, ['agents', 'goal'], { step: 5, hidden: ['git', 'files'] }), { step: 5, hidden: ['agents'] });
});

test('until a layout is stored it is the preset the earlier style names', () => {
  assert.equal(presetOf(getComposerLayout()), 'detail');
  setComposerStyle('simple');
  assert.equal(presetOf(getComposerLayout()), 'simple');
  assert.equal(window.localStorage.getItem(KEY), null);
  setComposerLayout(applyPreset(getComposerLayout(), 'two'));
  setComposerStyle('basic');
  assert.equal(presetOf(getComposerLayout()), 'two');
});

test('a new task starts from a look of its own, whatever the earlier style or the conversation has', () => {
  const line = { 'below-left': ['project route branch'], 'below-right': ['model context'] };
  for (const style of ['simple', 'basic', 'detail']) {
    setComposerStyle(style);
    assert.deepEqual(held(getComposerLayout('new-task')), line, style);
  }
  // A conversation arranged before the two were apart.
  store({ places: { 'island-mid': [['branch', 'goal']], 'composer-left': [['model', 'project']] }, hiding: {} });
  assert.deepEqual(held(getComposerLayout()), { 'island-mid': ['branch goal'], 'composer-left': ['model project'] });
  assert.deepEqual(held(getComposerLayout('new-task')), line);
  store({ preset: 'two' });
  assert.deepEqual(held(getComposerLayout('new-task')), line);
  store({ preset: 'detail' }, NEW_TASK_KEY);
  assert.deepEqual(held(getComposerLayout('new-task')), line, 'a look it does not have is the default one');
});

test('a conversation and a new task are arranged apart, and each returns to its own look', () => {
  const [talk, fresh] = [getComposerLayout(), getComposerLayout('new-task')];
  const other = moveItem(moveInHiding(talk, 'below', 'model', 0), 'cost', { place: 'below-left', beside: 0 });
  setComposerLayout({ ...editContextFace(other, { tokens: 'of' }), hideIslandBesidePanel: false });
  assert.equal(getComposerLayout('new-task'), fresh);

  const conversation = getComposerLayout();
  const own = moveItem(fresh, 'branch', { place: 'island-mid', beside: 0 });
  setComposerLayout(editUsageFace(own, 'claude', { reset: 'clock' }), 'new-task');
  assert.equal(getComposerLayout(), conversation);
  assert.deepEqual(held(getComposerLayout('new-task'))['island-mid'], ['branch']);
  assert.equal(usageFaceOf(getComposerLayout('new-task'), 'claude').reset, 'clock');
  assert.equal(usageFaceOf(getComposerLayout(), 'claude').reset, 'words');
  assert.equal(presetOf(getComposerLayout('new-task'), 'new-task'), null);

  for (const preset of SCENE_PRESETS['new-task']) {
    setComposerLayout(applyPreset(getComposerLayout('new-task'), preset, 'new-task'), 'new-task');
    assert.equal(presetOf(getComposerLayout('new-task'), 'new-task'), preset);
    assert.deepEqual([stored(NEW_TASK_KEY).preset, stored(NEW_TASK_KEY).places], [preset, undefined]);
  }
  assert.equal(getComposerLayout(), conversation);
  setComposerLayout(applyPreset(getComposerLayout('new-task'), 'basic', 'new-task'), 'new-task');
  assert.deepEqual(getComposerLayout('new-task'), fresh, 'the default look again');
});

test('a phone starts from the look its earlier style named, a new task with its pickers over the field', () => {
  const field = { 'composer-left': ['model context'] };
  const talk = { 'island-mid': ['goal agents shells line:1 branch files git'], ...field };
  const readouts = { 'below-left': ['tokens dot:1 speed dot:2 cache'] };
  const looks = {
    simple: talk,
    basic: { ...talk, ...readouts },
    detail: { ...talk, ...readouts, 'below-right': ['route'] },
  };
  for (const [style, places] of Object.entries(looks)) {
    setComposerStyle(style);
    const layout = getComposerLayout('conversation', true);
    assert.deepEqual(held(layout), places, style);
    assert.equal(phoneLook(layout, 'conversation'), style);
    const fresh = getComposerLayout('new-task', true);
    assert.deepEqual(held(fresh), { 'island-start': ['project route branch'], ...field }, style);
    assert.ok(phoneLook(fresh, 'new-task'));
  }
  assert.equal(window.localStorage.length, 1, 'reading stores nothing beside the style');
});

test('a phone keeps layouts of its own: neither it nor the wide form of the same device changes the other', () => {
  const [wide, narrow] = [getComposerLayout(), getComposerLayout('conversation', true)];
  let heard = 0;
  const stop = subscribeComposerLayout(() => (heard += 1));
  setComposerLayout(moveItem(wide, 'cost', { place: 'island-end', beside: 0 }));
  assert.equal(getComposerLayout('conversation', true), narrow);
  const arranged = getComposerLayout();
  setComposerLayout(moveItem(narrow, 'git', null), 'conversation', true);
  assert.equal(getComposerLayout(), arranged);
  assert.equal(placeOf(getComposerLayout('conversation', true), 'git'), null);
  const freshNarrow = moveItem(getComposerLayout('new-task', true), 'context', null);
  setComposerLayout(freshNarrow, 'new-task', true);
  assert.equal(placeOf(getComposerLayout('new-task', true), 'context'), null);
  assert.equal(placeOf(getComposerLayout('new-task'), 'context'), 'below-right');
  assert.equal(heard, 3);
  const phoneKey = 'mixdog.desktop.phone-composer-layout.v1';
  store({ preset: 'simple' }, phoneKey);
  window.dispatchEvent(new window.StorageEvent('storage', { key: phoneKey }));
  assert.equal(heard, 4);
  assert.equal(presetOf(getComposerLayout('conversation', true), 'conversation', true), 'simple');
  stop();
});

test('a phone has the PC’s basic looks, and the one in two rows is the look it always had', () => {
  for (const scene of ['conversation', 'new-task']) {
    for (const preset of SCENE_PRESETS[scene]) {
      const layout = applyPreset(getComposerLayout(scene, true), preset, scene, true);
      assert.equal(presetOf(layout, scene, true), preset);
      assert.equal(phoneLook(layout, scene) !== null, preset === 'two', `${scene} ${preset}`);
      setComposerLayout(layout, scene, true);
      assert.equal(getComposerLayout(scene, true).places, layout.places, 'stored by its name');
    }
  }
  const own = getComposerLayout('conversation', true);
  for (const changed of [
    moveItem(own, 'git', null),
    moveItem(own, 'cost', { place: 'island-end', beside: 0 }),
    moveInHiding(own, 'island', 'goal', 0),
    editContextFace(own, { amount: 'left' }),
  ])
    assert.equal(phoneLook(changed, 'conversation'), null, 'what the user arranged is drawn as arranged');
});

test('a preset is stored by name until its places change, and what is stored reads back the same', () => {
  setComposerLayout(editUsageFace(detail(), 'claude', { reset: 'clock', limits: 'most' }));
  assert.equal(usageFaceOf(getComposerLayout(), 'claude').limits, 'most');
  assert.equal(stored().preset, 'detail');
  assert.equal(stored().places, undefined);
  let own = moveItem(getComposerLayout(), 'cost', { place: 'island-end', beside: 0 });
  own = { ...moveInHiding(own, 'island', 'goal', 0), hideIslandBesidePanel: false };
  assert.equal(setComposerLayout(own), true);
  assert.equal(stored().preset, undefined);
  assert.deepEqual(getComposerLayout(), own);
  assert.equal(getComposerLayout(), getComposerLayout());
});

test('listeners hear a change of this window and of another one', () => {
  let heard = 0;
  const stop = subscribeComposerLayout(() => (heard += 1));
  setComposerLayout(applyPreset(getComposerLayout(), 'basic'));
  assert.equal(heard, 1);
  store({ preset: 'two' });
  window.dispatchEvent(new window.StorageEvent('storage', { key: KEY }));
  assert.equal(heard, 2);
  assert.equal(presetOf(getComposerLayout()), 'two');
  window.dispatchEvent(new window.StorageEvent('storage', { key: 'something.else' }));
  assert.equal(heard, 2);
  store({ preset: 'two' }, NEW_TASK_KEY);
  window.dispatchEvent(new window.StorageEvent('storage', { key: NEW_TASK_KEY }));
  assert.equal(heard, 3);
  assert.equal(presetOf(getComposerLayout('new-task'), 'new-task'), 'two');
  stop();
  setComposerLayout(detail());
  assert.equal(heard, 3);
});

test('a layout that cannot be stored holds in memory', (t) => {
  const write = t.mock.method(window.Storage.prototype, 'setItem', () => {
    throw new Error('full');
  });
  assert.equal(setComposerLayout(applyPreset(getComposerLayout(), 'two')), false);
  assert.equal(presetOf(getComposerLayout()), 'two');
  assert.equal(presetOf(getComposerLayout('new-task'), 'new-task'), 'basic', 'the other one is untouched');
  write.mock.restore();
  assert.equal(setComposerLayout(getComposerLayout('new-task'), 'new-task'), true);
  assert.equal(presetOf(getComposerLayout()), 'two');
  assert.equal(setComposerLayout(detail()), true);
  assert.equal(presetOf(getComposerLayout()), 'detail');
});

test('ids this version does not know are kept through reading, editing and storing', () => {
  store({ places: { 'island-mid': [['goal', 'line:1', 'weather'], ['moon']] }, hiding: { island: ['moon', 'goal'] } });
  const read = getComposerLayout();
  assert.deepEqual(at(read, 'island-mid'), ['goal line:1 weather', 'moon']);
  assert.deepEqual(hidingOrder(read, 'island'), ['goal']);
  setComposerLayout(moveItem(read, 'git', { place: 'island-mid', capsule: 0, index: 1 }));
  assert.deepEqual(stored().places['island-mid'], [['goal', 'git', 'line:1', 'weather'], ['moon']]);
  assert.deepEqual(stored().hiding.island, ['moon', 'goal']);
});

test('a layout stored before schedules and Studio had elements reads as it was, and takes them where they are put', () => {
  const places = { 'island-mid': [['goal', 'others']], 'below-left': [['time', 'cost']] };
  store({ places, hiding: { island: ['others', 'goal'] } });
  const read = getComposerLayout();
  assert.deepEqual([at(read, 'island-mid'), at(read, 'below-left')], [['goal others'], ['time cost']]);
  assert.deepEqual(hidingOrder(read, 'island'), ['others', 'goal']);
  let own = moveItem(read, 'schedule', { place: 'island-end', beside: 0 });
  own = moveItem(own, 'studio', { place: 'below-left', capsule: 0, index: 1 });
  setComposerLayout(own);
  const next = getComposerLayout();
  assert.deepEqual([at(next, 'island-end'), at(next, 'below-left')], [['schedule'], ['time studio cost']]);
  assert.deepEqual(hidingOrder(next, 'below'), ['cost', 'time', 'studio']);
  assert.deepEqual(hidingOrder(next, 'island'), ['schedule', 'others', 'goal']);
  assert.deepEqual(stored().places['island-end'], [['schedule']]);
  for (const id of ['schedule', 'studio']) {
    assert.ok(appearsIn(id, 'new-task'), id);
    for (const preset of PRESET_IDS)
      assert.equal(placeOf(applyPreset(read, preset), id), null, `${preset} has no ${id}`);
  }
});

test('broken data reads as the nearest sound layout', () => {
  for (const broken of ['{', '[]', '7', '{"preset":"gone"}', '{"places":[]}']) {
    store(broken);
    assert.deepEqual(getComposerLayout(), detail(), broken);
  }
  store({
    places: {
      'island-mid': [['goal', 'goal', 4, ''], 'git', ['line:1'], ['git']],
      'below-left': [['git', 'model'], ['cost']],
      nowhere: [['time']],
    },
    hiding: { island: 'goal' },
    usage: { claude: { graph: 'spiral', amount: null, limits: [], order: ['reset', 'tail', 'logo'] }, codex: 1 },
    context: { graph: null },
    hideIslandBesidePanel: 'no',
  });
  const layout = getComposerLayout();
  assert.deepEqual(at(layout, 'island-mid'), ['goal', 'git']);
  assert.deepEqual(at(layout, 'below-left'), ['model cost']);
  assert.equal(placeOf(layout, 'time'), null);
  assert.deepEqual(layout.hiding, {});
  assert.deepEqual(layout.usage, {
    claude: { ...DEFAULT_USAGE_FACE, amount: null, order: ['reset', 'logo', 'name', 'graph', 'amount'] },
    codex: DEFAULT_USAGE_FACE,
  });
  assert.deepEqual(layout.context, DEFAULT_CONTEXT_FACE);
  assert.equal(layout.hideIslandBesidePanel, true);
});
