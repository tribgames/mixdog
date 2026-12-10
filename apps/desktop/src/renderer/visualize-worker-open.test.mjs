import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { rowOf } from '../../../../packages/protocol-client/src/rows.ts';
import { remoteTranscriptRow } from '../main/remote-transcript.ts';
import { turnOf } from './conversation-turn-index.ts';
import { transcriptTurnKeys } from './renderer-logic.mjs';
import { installTestDom } from './test-support/test-dom.mjs';
import { appendLiveTranscriptRows, projectSettledTranscriptRows, turnSampledOutput } from './transcript-rows.ts';
import { ToolVisualizeCards } from './transcript-visualize-card.tsx';
import { TurnChangesContext } from './TurnChangesCard.tsx';
import { resetVisualizeCardMemory, visualizedTargets, withWorkerOpens } from './visualize-card-model.ts';
import { applyVisualizeEvent, resetVisualizePanelMemory, resyncVisualizeStates } from './visualize-store.ts';

const h = React.createElement;
const OWNER = 'sess_lead';
/** Where the desktop resolved the worker's `site/a.html`: its own worktree, not the lead's folder. */
const TARGET = '/w/worktree-1/site/a.html';
const LEAD_TARGET = '/w/lead/notes.html';

/** A worker's open of `TARGET` as the lead's conversation keeps it (owner_opens.rs), through the protocol client. */
function workerOpen(id, at, source) {
  const input = source ? { content: { kind: 'html', title: 'Big', source } } : { targets: [TARGET], label: 'A' };
  const tabs = [
    { id: 'v2', kind: source ? 'inline' : 'html', label: source ? 'Big' : 'A', target: source ? 'Big' : TARGET },
  ];
  return rowOf({
    type: 'toolCall',
    id,
    name: 'visualize',
    input: { action: 'open', input },
    meta: {
      status: 'completed',
      at,
      ext: {
        openedBy: {
          taskId: 'task_w1',
          sessionId: 'sess_w1',
          callId: 'call_w',
          tabs,
          ownerTurnId: 'turn_a',
          launchCallId: 'call_launch',
        },
      },
    },
    run: {
      result: `Showing ${source ? 'Big' : 'site/a.html'} as tab v2 (version 1).`,
      toolMeta: { code: 'visualize_owner', missing: [], ownerSessionId: OWNER },
    },
  });
}

const tool = (id, name, turnId, callId, args, result, at) => ({
  kind: 'tool',
  id,
  name,
  turnId,
  callId,
  args,
  result,
  status: 'done',
  completedCount: 1,
  startedAt: at,
  completedAt: at,
});

/** Turn A launches a worker; turn B is the lead's next one. `arrived` lands among B's rows, as a worker's open does when it
 *  comes while B runs. */
function conversation(
  arrived,
  bEnd = { kind: 'turndone', id: 'd2', status: 'done', attemptId: 'att2', checkpointId: 'cp2' }
) {
  return [
    { kind: 'user', id: 'u1', turnId: 'turn_a', checkpointId: 'cp1', text: 'build a page in the background', at: 1 },
    tool('t-agent', 'agent', 'turn_a', 'call_launch', { agent: 'worker', prompt: 'build it' }, 'task_w1 started', 2),
    { kind: 'assistant', id: 'a1', turnId: 'turn_a', text: 'A worker is on it.', at: 3 },
    { kind: 'turndone', id: 'd1', status: 'done', attemptId: 'att1', checkpointId: 'cp1', at: 4 },
    { kind: 'user', id: 'u2', turnId: 'turn_b', checkpointId: 'cp2', text: 'meanwhile, check my notes', at: 10 },
    ...arrived,
    { ...bEnd, at: 30 },
  ];
}

function rowsOf(items) {
  return appendLiveTranscriptRows({
    sessionKey: OWNER,
    settled: projectSettledTranscriptRows({
      sessionKey: OWNER,
      items,
      turnKeys: transcriptTurnKeys(items),
      failedTurns: new Set(),
    }),
  });
}

/** What the card seat of the turn prompt `prompt` opened draws its cards from, as the row renderer reads it on the row
 *  that owns them. */
function seatItems(items, rows, prompt) {
  const turn = turnOf(rows, rows.find((row) => row.item?.id === prompt).turnKey);
  assert.ok(turn.cardOwnerRow >= 0, `the turn of ${prompt} has a row for its cards`);
  return withWorkerOpens(turn.toolItems(), items);
}

async function mountSeats(t, seats, state) {
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  const commands = [];
  dom.window.mixdogDesktop = {
    visualizeCommand: async (command) => {
      commands.push(command);
    },
  };
  t.after(() => {
    act(() => root.unmount());
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
    resetVisualizeCardMemory();
  });
  await act(async () => applyVisualizeEvent({ sessionId: OWNER, state }));
  await act(async () => {
    root.render(
      seats.map((items, at) =>
        h(
          'div',
          { key: at, 'data-seat': at },
          h(
            TurnChangesContext.Provider,
            {
              value: {
                sessionId: OWNER,
                busy: false,
                turnRunning: false,
                onOpenSessionDiff() {},
                onOpenFile() {},
              },
            },
            h(ToolVisualizeCards, { items, sessionId: OWNER })
          )
        )
      )
    );
  });
  const tiles = (seat) =>
    [...document.querySelectorAll(`[data-seat="${seat}"] .transcript-visualize-tile`)].map((tile) => ({
      title: tile.querySelector('b')?.textContent,
      state: tile.dataset.visualizeCard,
    }));
  const click = (seat) =>
    act(async () => {
      document
        .querySelector(`[data-seat="${seat}"] .transcript-visualize-tile`)
        .dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true }));
    });
  return { tiles, click, commands };
}

const openTab = (id, label, target) => ({
  id,
  label,
  revision: 0,
  panes: [{ kind: 'html', label: 'a.html', target, url: '' }],
});

test('a worker’s open arriving while a later turn runs is a card of the turn that launched it, and of no other', async (t) => {
  const card = workerOpen('visualize-open-1', 20);
  const items = conversation([card]);
  const rows = rowsOf(items);
  assert.equal(
    rows.some((row) => row.item === card || row.items?.includes(card)),
    false,
    'the open is no row among the later turn’s'
  );
  const launching = seatItems(items, rows, 'u1');
  const later = seatItems(items, rows, 'u2');
  assert.deepEqual(
    visualizedTargets(launching),
    [TARGET],
    'the launching turn’s changed files leave out what it shows'
  );
  assert.deepEqual(visualizedTargets(later), [], 'the later turn’s changed files are its own');
  const view = await mountSeats(t, [launching, later], {
    sessionId: OWNER,
    tabs: [openTab('v2', 'A', TARGET)],
    active: 'v2',
  });
  assert.deepEqual(view.tiles(0), [{ title: 'A', state: 'open' }], 'the launching turn draws the card');
  assert.deepEqual(view.tiles(1), [], 'the later turn draws none');
});

test('a retry of a later turn that failed before any output of its own resubmits its prompt, a worker’s open among its rows or not', () => {
  const failed = { kind: 'turndone', id: 'd2', status: 'error', attemptId: 'att2', checkpointId: 'cp2' };
  const items = conversation([workerOpen('visualize-open-1', 20)], failed);
  const keys = transcriptTurnKeys(items);
  const later = keys[items.findIndex((item) => item.id === 'u2')];
  assert.equal(turnSampledOutput(items, keys, later), false);
});

test('clicking the card of a worker’s open after its tab closed reopens the file the worker showed, from its own folder', async (t) => {
  const items = conversation([workerOpen('visualize-open-1', 20)]);
  const view = await mountSeats(t, [seatItems(items, rowsOf(items), 'u1')], {
    sessionId: OWNER,
    tabs: [],
    active: null,
  });
  await view.click(0);
  const reopen = view.commands.find((command) => command.action === 'reopen');
  assert.deepEqual(reopen && { sessionId: reopen.sessionId, targets: reopen.targets }, {
    sessionId: OWNER,
    targets: [TARGET],
  });
});

test('a worker’s later open of a tab is that tab’s newest card, ahead of the lead’s own earlier one', async (t) => {
  const lead = tool(
    't-lead',
    'visualize',
    'turn_a',
    'call_lead',
    { action: 'open', input: { targets: [LEAD_TARGET], label: 'A' } },
    'Showing notes.html as tab v2 (version 1).',
    5
  );
  const worker = workerOpen('visualize-open-1', 20);
  const tab = { ...openTab('v2', 'A', TARGET), panes: [{ kind: 'html', label: 'a.html', target: TARGET, url: '' }] };
  const view = await mountSeats(t, [[lead], [worker]], { sessionId: OWNER, tabs: [tab], active: 'v2' });
  assert.equal(view.tiles(1)[0]?.state, 'open', 'the worker’s card reads in full');
  assert.notEqual(view.tiles(0)[0]?.state, 'open', 'the lead’s earlier card folds');
});

test('the paired phone builds the card of a worker’s open whose inline source is larger than a phone row', async (t) => {
  const source = `<p>${'x'.repeat(200 * 1024)}</p>`;
  const items = conversation([workerOpen('visualize-open-1', 20, source)]);
  const phone = items.map((item) => remoteTranscriptRow(item, false).row);
  const big = {
    id: 'v2',
    label: 'Big',
    revision: 0,
    panes: [{ kind: 'inline', label: 'Big', target: 'Big', url: '' }],
  };
  const view = await mountSeats(t, [seatItems(phone, rowsOf(phone), 'u1')], {
    sessionId: OWNER,
    tabs: [big],
    active: 'v2',
  });
  assert.deepEqual(
    view.tiles(0).map((tile) => tile.title),
    ['Big']
  );
});
