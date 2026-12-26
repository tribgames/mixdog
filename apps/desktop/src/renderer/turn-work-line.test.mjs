import assert from 'node:assert/strict';
import test, { after, mock } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, { replyStyle: 'concise' });
after(restore);
const { createRoot } = await import('react-dom/client');
const { transcriptTurnKeys } = await import('../shared/core-src/runtime/shared/transcript-turn-keys.mjs');
const { hostedLineNode, transcriptRowNode } = await import('./conversation-support.tsx');
const { appendLiveTranscriptRows, projectSettledTranscriptRows } = await import('./transcript-rows.ts');
const { createTurnFolder } = await import('./turn-fold.ts');
const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
const { mountTranscriptPane } = await import('./test-support/transcript-pane.mjs');

const NOW = 1_000_000;
const call = (id, name, from, to) => ({
  kind: 'tool',
  id,
  name,
  args: name === 'read' ? { file_path: `${id}.ts` } : { command: id },
  startedAt: from,
  ...(to ? { completedAt: to, result: 'ok' } : {}),
});
const thought = (id, from, to) => ({
  kind: 'thought',
  id,
  text: 'Why so.',
  startedAt: from,
  at: to ?? from,
  ...(to ? {} : { streaming: true }),
});
const said = (id, at, extra) => ({ kind: 'assistant', id, text: `Words ${id}.`, at, ...extra });

/** The seconds a line names: "1m 5s" is 65. */
const seconds = (text) => {
  const [, minutes = 0, own = 0] = /(?:(\d+)m ?)?(?:(\d+)s)?$/.exec(text) ?? [];
  return Number(minutes) * 60 + Number(own);
};

/** Draws a turn as it goes on, second by second: `steps` gives, by the second each begins, its rows and its live reply. */
async function drawn(t, steps, until, style = 'concise') {
  mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: NOW });
  t.after(() => mock.timers.reset());
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(() => act(async () => root.unmount()));
  const fold = createTurnFolder();
  let rows;
  const shown = [];
  for (let second = 0; second <= until; second += 1) {
    const step = steps[second];
    if (step) {
      const { items, live = null, mode = 'responding', extra } = step;
      const busy = !items.some(({ kind }) => kind === 'turndone');
      const settled = projectSettledTranscriptRows({
        sessionKey: 's',
        items,
        turnKeys: transcriptTurnKeys(items),
        failedTurns: new Set(),
      });
      rows = appendLiveTranscriptRows({
        sessionKey: 's',
        settled,
        turnRunning: busy,
        thinking: busy,
        rest: !busy,
        ...(live ? { liveItem: live } : {}),
        prior: rows,
      });
      const snapshot = {
        sessionId: 's',
        busy,
        ...(busy ? { spinner: { active: true, startedAt: NOW, mode, ...extra } } : {}),
      };
      const options = { snapshot, optimisticActivityStartedAt: 0 };
      const nodes = fold(rows, { style, chosen: new Map(), waits: false })
        .filter(({ _tag }) => _tag === 'TurnWork' || _tag === 'Thinking')
        .map((row) => {
          const line = row.line ? (line) => hostedLineNode(row, options, line) : undefined;
          return React.createElement(React.Fragment, { key: row.key }, transcriptRowNode(row, { ...options, line }));
        });
      await act(async () => root.render(nodes));
    }
    const lines = [...host.querySelectorAll('.live-activity, .turn-work-words')].map((line) => {
      const label = line.querySelector('.live-activity-words [data-slot="text-shimmer-char"], b')?.textContent ?? '';
      return { label, time: line.querySelector('.live-activity-meta')?.textContent ?? '' };
    });
    shown.push({ second, lines });
    await act(async () => mock.timers.tick(1_000));
  }
  return shown;
}

const at = (second) => NOW + second * 1_000;

test('the line has one clock, which counts from the start of the turn whatever its words are', async (t) => {
  const asked = { kind: 'user', id: 'q', text: 'Do it', at: NOW };
  const first = [asked, call('t1', 'read', at(3), at(6))];
  const second = [...first, thought('r1', at(6), at(18))];
  const third = [...second, said('a1', at(20)), call('t2', 'shell', at(21), at(24))];
  const steered = [
    ...third,
    { kind: 'user', id: 'q2', text: 'And that', at: at(26), steered: true },
    said('a2', at(28)),
  ];
  const last = [...steered, call('t3', 'read', at(30), at(32)), thought('r2', at(32), at(44))];
  const done = {
    kind: 'turndone',
    id: 'd',
    status: 'completed',
    elapsedMs: 50_000,
    toolCount: 3,
    finalAssistantId: 'a3',
    at: at(50),
  };
  const shown = await drawn(
    t,
    {
      0: { items: [asked], mode: 'requesting' },
      3: { items: [asked, call('t1', 'read', at(3))], mode: 'tool-use' },
      6: { items: [...first, thought('r1', at(6))], mode: 'thinking' },
      18: { items: second, live: said('a1', at(18), { streaming: true }) },
      21: { items: [...second, said('a1', at(20)), call('t2', 'shell', at(21))], mode: 'tool-use' },
      24: { items: third, mode: 'compacting', extra: { compactingStartedAt: at(24) } },
      26: { items: steered.slice(0, -1), live: said('a2', at(26), { streaming: true }) },
      30: { items: [...steered, call('t3', 'read', at(30))], mode: 'tool-use' },
      32: { items: [...last.slice(0, -1), thought('r2', at(32))], mode: 'thinking' },
      44: { items: last, live: said('a3', at(44), { streaming: true }) },
      50: { items: [...last, said('a3', at(50)), done] },
    },
    51
  );
  let clock = 0;
  for (const { second, lines } of shown) {
    const line = lines.at(-1);
    if (!line?.time) continue;
    assert.equal(seconds(line.time), second, `at ${second} s, over "${line.label}"`);
    clock = second;
  }
  assert.ok(clock > 45, 'it was seen to the end');
  const heard = shown.map(({ lines }) => lines.at(-1)?.label ?? '');
  assert.ok(
    heard.includes('Thinking') && heard.includes('Running'),
    `each kind of words was seen: ${[...new Set(heard)]}`
  );
  const [before, after] = shown.at(-1).lines.map(({ label }) => label);
  assert.equal(before, 'Worked for 26s · 2 tools used', 'a line stands as its clock stood when the message came');
  assert.equal(after, 'Worked for 50s · 1 tool used', 'and the last one tells the whole turn');
});

test('how long a thought took stands over the answer of a turn that only thought, once it is there', async (t) => {
  const asked = { kind: 'user', id: 'q', text: 'Why', at: NOW };
  const thoughts = [asked, thought('r', at(1), at(13))];
  const done = { kind: 'turndone', id: 'd', status: 'completed', elapsedMs: 16_000, finalAssistantId: 'a', at: at(16) };
  const shown = await drawn(
    t,
    {
      0: { items: [asked] },
      1: { items: [asked, thought('r', at(1))], mode: 'thinking' },
      13: { items: thoughts, live: said('a', at(13), { streaming: true }) },
      16: { items: [...thoughts, said('a', at(16)), done] },
    },
    17
  );
  assert.deepEqual(shown[12].lines, [{ label: 'Thinking', time: '12s' }]);
  assert.deepEqual(shown[15].lines, [{ label: 'Thought', time: '15s' }], 'one time stands on the line');
  assert.deepEqual(shown[17].lines, [{ label: 'Thought for 12s', time: '' }]);
});

test('opened while the model thinks, the line shows the thought as it comes', async (t) => {
  const pane = await mountTranscriptPane(t);
  const items = [{ kind: 'user', id: 'q', text: 'Do it', at: 1_000 }, call('t1', 'read', 2_000, 3_000)];
  const thinks = async (text, render = true) => {
    const liveThought = { ...thought('r1', 4_000), text };
    const snapshot = { sessionId: 's1', items, busy: true, turnId: 'q', streamingThought: liveThought };
    // The lane tells of it in the next frame.
    await act(async () => {
      defaultSessionLaneStore.apply({ sessionId: 's1', snapshot });
      await new Promise((resolve) => setTimeout(resolve, 60));
    });
    if (render) await pane.render({ items, busy: true, liveThought, activityAt: 1_000 });
  };
  t.after(() => act(async () => defaultSessionLaneStore.apply({ sessionId: 's1', snapshot: null })));
  await thinks('First I look');
  const line = () => pane.document.querySelector('.turn-work > button');
  const shown = () => pane.document.querySelector('#root').textContent;
  assert.doesNotMatch(shown(), /First I look/, 'closed, it holds no words of the thought');
  await act(async () => line().click());
  assert.equal(line().getAttribute('aria-expanded'), 'true');
  await act(async () =>
    [...pane.document.querySelectorAll('.tool-activity-header[aria-expanded="false"]')].at(-1)?.click()
  );
  assert.match(shown(), /First I look/);
  await thinks('First I look at the settings.', false);
  assert.match(shown(), /First I look at the settings\./, 'its next words come from the lane alone');
  assert.equal(pane.document.querySelectorAll('.live-activity').length, 1, 'and the working line is the one over it');
});
