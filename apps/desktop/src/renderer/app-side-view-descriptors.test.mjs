import assert from 'node:assert/strict';
import test from 'node:test';
import { createAppSideViewDescriptors } from './app-side-view-descriptors.ts';

test('Studio is a rail panel whose selection also brings Studio forward', () => {
  let opened = 0;
  const studio = createAppSideViewDescriptors(
    () => {},
    () => {
      opened += 1;
    },
    () => {}
  ).get('studio');
  assert.equal(studio.label, 'Studio');
  studio.onActivate(false);
  assert.equal(opened, 1);
});

test('no two destinations of the left rail share an icon', () => {
  const views = createAppSideViewDescriptors(
    () => {},
    () => {},
    () => {}
  );
  const rail = ['sessions', 'agents', 'schedules', 'workflows', 'projects', 'extensions', 'skills', 'studio'];
  const icons = [...rail, 'source-control', 'webhooks', 'ports', 'search', 'usage'].map((id) => views.get(id).icon);
  assert.equal(new Set(icons).size, icons.length);
});

test('Sessions brings the conversation forward when its panel is revealed, not when its drawer folds', () => {
  let focused = 0;
  const sessions = createAppSideViewDescriptors(
    () => {},
    () => {},
    () => {
      focused += 1;
    }
  ).get('sessions');
  sessions.onActivate(true);
  assert.equal(focused, 0, 'folding the drawer leaves Studio in front');
  sessions.onActivate(false);
  assert.equal(focused, 1);
});
