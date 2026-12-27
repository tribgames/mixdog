import test from 'node:test';
import assert from 'node:assert/strict';

import { desktopToolComputerReadinessNotice } from './transcript-tool-core.ts';

const REFUSAL = (capabilities) =>
  `Error: computer_capability_unavailable: Computer Use cannot run this action on this Linux session (${capabilities}) — nothing was executed.\nwayland_window_control_unavailable: the window helper is not on yet.`;

const call = (id, args, extra = {}) => ({
  kind: 'tool',
  id,
  name: 'computer',
  args,
  result: 'ok',
  completedAt: 1,
  ...extra,
});
const refused = (id, capabilities = 'windows', args = { action: 'list_windows' }, completedAt = 1) =>
  call(id, args, {
    result: REFUSAL(capabilities),
    isError: true,
    completedAt,
    toolMeta: { code: 'computer_capability_unavailable', missing: capabilities.split(', ') },
  });

test('a refusal naming windows opens the notice; a later window call that worked makes it ready', () => {
  assert.equal(desktopToolComputerReadinessNotice([call('a', { action: 'list_windows' })]), null);
  assert.equal(desktopToolComputerReadinessNotice([refused('a', 'pointer', { action: 'click' })]), null);
  assert.deepEqual(desktopToolComputerReadinessNotice([refused('a', 'windows, pointer')]), {
    refusalId: 'a',
    refusalAt: 1,
    ready: false,
  });
  // The card reads the structured meta, never the message text.
  assert.equal(
    desktopToolComputerReadinessNotice([
      call('a', { action: 'list_windows' }, { result: REFUSAL('windows'), isError: true }),
    ]),
    null
  );
  // A vision capture that worked says nothing about the window helper.
  assert.equal(desktopToolComputerReadinessNotice([refused('a'), call('b', { action: 'screenshot' })]).ready, false);
  assert.equal(
    desktopToolComputerReadinessNotice([refused('a'), call('b', { action: 'focus_window', window_id: 'w1' })]).ready,
    true
  );
  assert.equal(
    desktopToolComputerReadinessNotice([refused('a'), call('b', JSON.stringify({ action: 'capture', app: 'Files' }))])
      .ready,
    true
  );
  // Still refused afterwards: not ready.
  assert.equal(desktopToolComputerReadinessNotice([refused('a'), refused('b')]).ready, false);
});
