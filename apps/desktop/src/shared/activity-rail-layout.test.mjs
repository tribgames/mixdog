import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import {
  normalizeActivityRailLayout,
  reconcileActivityRailLayout,
  replayActivityRailChange,
} from './activity-rail-layout.ts';

const { cases } = JSON.parse(
  readFileSync(
    new URL('../../../../native/core/crates/mixdog-core-config/src/config/activity_rail_cases.json', import.meta.url),
    'utf8'
  )
);
const words = (text) => text.split(' ').filter(Boolean);
const row = ({ upper, lower, hidden }) => {
  const shown = (ids) => ids.map((id) => (hidden.includes(id) ? `(${id})` : id)).join(' ');
  return `${shown(upper)} | ${shown(lower)}`;
};

test('a client reads the pins and the stored layout as the core does', () => {
  for (const { name, stored, pins, layout } of cases) {
    const read = pins.reduce((held, list) => reconcileActivityRailLayout(held, words(list)), stored);
    assert.equal(row(read), layout, name);
    assert.equal(row(normalizeActivityRailLayout(read)), layout, `${name}: complete`);
  }
  const later = { ...normalizeActivityRailLayout(null), upper: ['later', ...normalizeActivityRailLayout(null).upper] };
  assert.equal(row(normalizeActivityRailLayout(later)), cases[0].layout, 'an id of a later version is left out');
});

test('a change is made again on a newer layout and leaves what it did not touch', () => {
  const base = normalizeActivityRailLayout(null);
  const usageUp = { ...base, upper: ['usage', ...base.upper], lower: ['statistics', 'settings'] };
  const agentsDown = {
    upper: base.upper.filter((id) => id !== 'agents'),
    lower: [...base.lower, 'agents'],
    hidden: [...base.hidden, 'statistics'],
  };
  for (const next of [usageUp, agentsDown, base])
    assert.equal(row(replayActivityRailChange(base, next, base)), row(next), 'on its own base it is the change itself');
  const both = replayActivityRailChange(base, usageUp, agentsDown);
  assert.equal(
    row(both),
    'usage sessions schedules workflows projects extensions skills (source-control) (search) (webhooks) (studio) | (statistics) settings agents'
  );
});
