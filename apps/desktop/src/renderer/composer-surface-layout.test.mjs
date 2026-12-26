// What one conversation's composer draws of the user's layout.
import assert from 'node:assert/strict';
import test from 'node:test';
import { applyPreset, DEFAULT_CONTEXT_FACE, moveInHiding, moveItem, PLACES, PRESETS } from './composer-layout.ts';
import {
  composerView,
  QUOTA_RESUME,
  routineReadout,
  SERVER_ACCOUNT,
  zoneDraws,
  zoneHolds,
} from './composer-surface-layout.ts';

const layoutOf = (places) => ({
  places: { ...Object.fromEntries(PLACES.map((place) => [place, []])), ...places },
  hiding: {},
  usage: {},
  context: DEFAULT_CONTEXT_FACE,
  hideIslandBesidePanel: true,
});
const detail = layoutOf(PRESETS.detail);
/** The places that hold something. */
const held = (layout, surface) =>
  Object.fromEntries(
    Object.entries(composerView(layout, surface).layout.places)
      .filter(([, capsules]) => capsules.length > 0)
      .map(([place, capsules]) => [place, capsules.map((capsule) => capsule.join(' '))])
  );

test('a conversation with nothing of its own draws the layout as it is', () => {
  for (const places of Object.values(PRESETS)) {
    const layout = layoutOf(places);
    assert.equal(composerView(layout, {}).layout, layout);
  }
});

test('a new task keeps its pickers, and those its layout leaves out lead below left', () => {
  const pickers = ['project', 'route', 'branch'];
  assert.deepEqual(composerView(detail, { draft: true }).keep, [...pickers, 'model']);
  assert.deepEqual(held(layoutOf({}), { draft: true }), { 'below-left': ['project route branch'] });
  assert.deepEqual(held(layoutOf({ 'island-mid': [['branch']], 'below-left': [['others']] }), { draft: true }), {
    'island-mid': ['branch'],
    'below-left': ['project route others'],
  });
  const own = layoutOf({ 'composer-left': [['branch', 'project', 'route']] });
  assert.deepEqual(held(own, { draft: true }), { 'composer-left': ['branch project route'] });
  assert.deepEqual(composerView(detail, {}).keep, [], 'after the first message they hide like any other');
  assert.equal(composerView(layoutOf(PRESETS.two), {}).look, null, 'only a phone has a look of its own');
  assert.equal(composerView(layoutOf(PRESETS.two), { phone: true }).look, 'detail');
});

test('a new task leaves out what only a conversation has, with no empty capsule or row for it', () => {
  const own = layoutOf({
    'island-start': [['goal', 'line:1', 'open:terminal']],
    'island-mid': [['open:browser'], ['others', 'dot:1', 'time', 'usage']],
    'composer-left': [['open:visualize', 'shells']],
    'below-left': [['project', 'cost', 'route', 'branch', 'open:files']],
    'below-right': [['model']],
  });
  assert.deepEqual(held(own, { draft: true }), {
    'island-mid': ['others dot:1 usage'],
    'below-left': ['project route branch open:files'],
    'below-right': ['model'],
  });
  assert.equal(zoneHolds(composerView(own, { draft: true }), 'composer'), false, 'the field keeps one row');
  assert.equal(composerView(own, {}).layout, own, 'a conversation has them all');
});

test('a new task’s row that holds its model with its pickers wraps, whatever else the user put anywhere', () => {
  const plain = applyPreset(detail, 'basic', 'new-task');
  const wraps = (layout, surface = { draft: true }) => composerView(layout, surface).wraps;
  for (const own of [
    plain,
    moveItem(plain, 'others', { place: 'island-mid', beside: 0 }),
    moveItem(plain, 'usage', { place: 'composer-left', beside: 0 }),
    moveItem(plain, 'context', null),
    moveItem(plain, 'model', { place: 'below-left', beside: 0 }),
    moveInHiding(plain, 'below', 'model', 0),
    layoutOf({ 'below-right': [['model']] }),
  ]) {
    assert.equal(wraps(own), 'below');
  }
  assert.equal(wraps(layoutOf({ 'composer-left': [['route', 'model']] })), 'composer');
  assert.equal(wraps(applyPreset(plain, 'two', 'new-task')), null, 'the model has the field to itself');
  assert.equal(wraps(moveItem(plain, 'model', null)), null);
  assert.equal(wraps(plain, {}), null, 'a conversation folds');
});

/** Beside the session panel, which shows every section but these. */
const beside = (...hiddenInPanel) => ({ hiddenInPanel, islandBesidePanel: true });
const SECTIONS = ['info', 'context', 'goal', 'todo', 'agents', 'shells', 'outputs', 'changes', 'git'];

test('beside the session panel the layout nobody arranged shows the pickers the panel hides, and nothing else', () => {
  const pickers = { 'below-left': ['branch'], 'below-right': ['route line:2 model'] };
  const more = { info: pickers, goal: { 'island-mid': ['goal'] }, shells: { 'island-mid': ['shells'] } };
  assert.deepEqual(held(detail, beside()), {});
  for (const id of SECTIONS) assert.deepEqual(held(detail, beside(id)), more[id] ?? {}, `${id} hidden`);
  assert.deepEqual(held(detail, beside(...SECTIONS)), { ...pickers, 'island-mid': ['goal shells'] });
  assert.deepEqual(
    held(detail, { hiddenInPanel: ['info'] }),
    { 'island-mid': ['goal agents shells line:1 branch files git'], 'below-right': ['route line:2 model'] },
    'an island that stays is whole, and has the branch'
  );
  const plain = applyPreset(detail, 'basic', 'new-task');
  assert.deepEqual(held(plain, { ...beside(), draft: true }), {});
  assert.deepEqual(held(plain, { hiddenInPanel: ['info'], draft: true }), {
    'below-left': ['project route branch'],
    'below-right': ['model'],
  });
});

test('beside the session panel only what it shows itself is left out of the field and the line, whatever the user put there', () => {
  const own = layoutOf({
    'composer-left': [['usage', 'model', 'outputs']],
    'below-left': [['time', 'dot:1', 'tokens', 'others', 'goal', 'schedule', 'files', 'studio', 'agents', 'pull']],
    'below-right': [['usage:claude', 'branch', 'cost', 'context', 'shells', 'git', 'open:files']],
  });
  const kept = {
    'composer-left': ['usage'],
    'below-left': ['time dot:1 others schedule studio pull'],
    'below-right': ['usage:claude cost open:files'],
  };
  assert.deepEqual(held(own, beside()), kept);
  const back = {
    info: {
      'composer-left': ['usage model'],
      'below-left': ['time dot:1 tokens others schedule studio pull'],
      'below-right': ['usage:claude branch cost open:files'],
    },
    context: { 'below-right': ['usage:claude cost context open:files'] },
    goal: { 'below-left': ['time dot:1 others goal schedule studio pull'] },
    todo: { 'below-left': ['time dot:1 others goal schedule studio pull'] },
    agents: { 'below-left': ['time dot:1 others schedule studio agents pull'] },
    shells: { 'below-right': ['usage:claude cost shells open:files'] },
    outputs: { 'composer-left': ['usage outputs'] },
    changes: { 'below-left': ['time dot:1 others schedule files studio pull'] },
    git: { 'below-right': ['usage:claude cost git open:files'] },
  };
  for (const id of SECTIONS) assert.deepEqual(held(own, beside(id)), { ...kept, ...back[id] }, `${id} hidden`);
  assert.deepEqual(held(own, beside(...SECTIONS)), held(own, {}), 'all hidden: as without the panel');
});

test('a new task’s panel has the Info only: everything else the user put in its line stays', () => {
  const own = layoutOf({
    'below-left': [['project', 'usage', 'route', 'branch', 'context']],
    'below-right': [['schedule', 'model']],
  });
  const draft = { hiddenInPanel: [], draft: true };
  assert.deepEqual(held(own, draft), { 'below-left': ['usage context'], 'below-right': ['schedule'] });
  assert.deepEqual(held(own, { ...draft, serverAccount: true }), held(own, draft), 'the panel has the account, too');
  assert.deepEqual(held(own, { ...draft, hiddenInPanel: ['info'] }), held(own, { draft: true }));
});

test('the model and the route of an island hidden beside a panel without them go to the line, in a new task too', () => {
  const noInfo = beside('info', 'goal', 'shells');
  const line = (places, surface) => held(layoutOf(places), surface)['below-right'];
  const both = { 'island-start': [['model', 'context']], 'island-mid': [['goal', 'route']] };
  assert.deepEqual(held(layoutOf(both), noInfo), {
    'island-mid': ['goal shells'],
    'below-left': ['branch'],
    'below-right': ['route model'],
  });
  assert.deepEqual(held(layoutOf(both), beside()), {}, 'a panel with them takes them');
  assert.deepEqual(held(layoutOf(both), { ...noInfo, draft: true }), {
    'below-left': ['project branch'],
    'below-right': ['route model'],
  });
  assert.deepEqual(line({ 'island-end': [['model']], 'below-right': [['route', 'cost']] }, noInfo), [
    'route cost model',
  ]);
  assert.deepEqual(line({ 'island-end': [['route']], 'below-right': [['model']] }, noInfo), ['route model']);
  assert.equal(line(both, { hiddenInPanel: ['info'] }), undefined, 'an island that stays keeps them');
  assert.equal(line({ 'composer-left': [['model', 'route']] }, noInfo), undefined, 'the field does too');
  // A bot's chat has no route.
  assert.deepEqual(line(both, { ...noInfo, chat: true }), ['model']);
});

test('a bot’s chat and a group room show only what they have, where the layout puts it', () => {
  const layout = layoutOf({
    'island-mid': [['goal', 'agents', 'branch'], ['files']],
    'composer-left': [['route', 'context']],
    'below-left': [['speed', 'dot:1', 'tokens', 'usage']],
    'below-right': [['model']],
  });
  assert.deepEqual(held(layout, { chat: true }), {
    'island-mid': ['goal agents'],
    'composer-left': ['context'],
    'below-left': ['speed dot:1'],
    'below-right': ['model'],
  });
  assert.equal(routineReadout(layout), 'speed');
  const room = { chat: true, room: true };
  assert.deepEqual(held(layout, { ...room, serverAccount: true }), {
    'island-mid': ['goal agents'],
    'below-left': ['speed dot:1'],
  });
  for (const [preset, zones] of Object.entries({ simple: [], basic: ['below'], detail: ['below'], two: ['below'] })) {
    const view = composerView(layoutOf(PRESETS[preset]), room);
    assert.deepEqual(
      ['composer', 'below'].filter((zone) => zoneDraws(view, zone)),
      zones,
      preset
    );
  }
});

test('a waiting resume and the server account show whatever the layout', () => {
  assert.deepEqual(held(detail, { quotaResume: true })['island-mid'], [
    `${QUOTA_RESUME} goal agents shells line:1 branch files git`,
  ]);
  assert.deepEqual(held(detail, { serverAccount: true })['below-right'], [
    `route line:2 ${SERVER_ACCOUNT} model context`,
  ]);
  const bare = composerView(layoutOf({}), { quotaResume: true, serverAccount: true });
  assert.deepEqual(bare.layout.places['island-mid'], [[QUOTA_RESUME]]);
  assert.deepEqual(bare.layout.places['below-right'], [[SERVER_ACCOUNT]]);
  assert.equal(zoneDraws(bare, 'below'), true, 'the line is drawn for it');
  assert.equal(zoneHolds(bare, 'below'), false);
});

test('the field has a second row exactly when its zone holds an element', () => {
  const holds = (capsule) => zoneHolds(composerView(layoutOf({ 'composer-right': [capsule] }), {}), 'composer');
  assert.equal(holds(['shells']), true);
  assert.equal(holds(['usage:claude']), true);
  assert.equal(holds(['line:1', 'dot:1']), false);
  assert.equal(holds(['of-a-later-version']), false);
  assert.equal(zoneHolds(composerView(detail, {}), 'composer'), false);
});
