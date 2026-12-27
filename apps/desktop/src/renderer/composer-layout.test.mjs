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
  DEFAULT_CONTEXT_FACE,
  DEFAULT_USAGE_FACE,
  editUsageFace,
  getComposerLayout,
  hidingOrder,
  moveInHiding,
  moveItem,
  PRESET_IDS,
  placeOf,
  setComposerLayout,
  usageFaceOf,
} = await import('./composer-layout.ts');

const KEY = 'mixdog.desktop.composer-layout.v1';
const store = (value, key = KEY) =>
  window.localStorage.setItem(key, typeof value === 'string' ? value : JSON.stringify(value));
/** What an earlier version's composer style left on the device. */
const setComposerStyle = (style) => window.localStorage.setItem('mixdog.desktop.composer-style.v1', style);
const stored = (key = KEY) => JSON.parse(window.localStorage.getItem(key));
const detail = () => applyPreset(getComposerLayout(), 'detail');
const at = (layout, place) => layout.places[place].map((capsule) => capsule.join(' '));

beforeEach(() => {
  window.localStorage.clear();
  setComposerStyle('detail');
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
