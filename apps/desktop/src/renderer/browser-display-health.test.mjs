import assert from 'node:assert/strict';
import test from 'node:test';
import { createBrowserDisplayHealth } from './browser-display-health.ts';

// A persistent failure the display cannot classify heads with what stopped; its cause stays with it.
const stalled = 'The browser display stopped updating.';

test("a paired phone's own wording for the same race is treated as a transition, not a broken link", () => {
  const health = createBrowserDisplayHealth();
  const remote = new Error('Remote Browser Use page changed during capture; wait for a fresh frame.');
  assert.equal(health.failed(remote, 0, '390:844'), '');
  assert.equal(health.failed(remote, 9000, '390:844'), '');
  assert.match(health.failed(remote, 11_000, '390:844'), /did not recover/);
  // A genuine transport failure still surfaces on the shorter deadline.
  health.recovered();
  assert.equal(health.failed(new Error('relay disconnected'), 20_000, '390:844'), '');
  const relay = new Error('relay disconnected');
  assert.deepEqual(health.failed(relay, 23_000, '390:844'), { failed: stalled, error: relay });
});

test('ongoing geometry changes do not flash errors but a stalled transition is bounded', () => {
  const health = createBrowserDisplayHealth();
  const transition = new Error('Browser page changed during capture.');
  assert.equal(health.failed(transition, 0, '600:400'), '');
  assert.equal(health.failed(transition, 3000, '600:400'), '');
  assert.equal(health.failed(transition, 9000, '800:400'), '');
  assert.equal(health.failed(transition, 18_000, '800:400'), '');
  assert.match(health.failed(transition, 19_000, '800:400'), /did not recover/);
  health.recovered();
  assert.equal(health.failed(transition, 20_000, '800:400'), '');
});

test('transient compositor capture errors are retried silently and surface only when persistent', () => {
  for (const name of ['UnknownVizError', 'VizSentEmptyBitmap']) {
    const health = createBrowserDisplayHealth();
    const error = new Error(`Error invoking remote method 'mixdog:browser-page-frame': Error: ${name}`);
    assert.equal(health.failed(error, 0, '600:400'), '');
    assert.equal(health.failed(error, 2600, '600:400'), '');
    assert.equal(health.failed(error, 4999, '600:400'), '');
    assert.deepEqual(health.failed(error, 5000, '600:400'), { failed: stalled, error });
    health.recovered();
    assert.equal(health.failed(error, 6000, '600:400'), '');
  }
});

test('real failures remain visible after the grace window despite changing pane geometry', () => {
  const health = createBrowserDisplayHealth();
  const failure = new Error('Browser connection lost.');
  assert.equal(health.failed(failure, 0, '600:400'), '');
  assert.equal(health.failed(failure, 2499, '700:400'), '');
  assert.deepEqual(health.failed(failure, 2500, '800:400'), { failed: stalled, error: failure });
  health.recovered();
  assert.equal(health.failed(failure, 3000, '800:400'), '');
});
