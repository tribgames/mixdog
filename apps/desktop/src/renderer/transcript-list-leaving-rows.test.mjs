// A queued or steering prompt taken out of the rows stays drawn where it stood, with the gap it stood under, until its
// seat has eased shut, as a withdrawn tool row does; the rows around it already stand as without it.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, { html: '<!doctype html><html><body></body></html>' });

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { useLeavingRows } = await import('./transcript-list-leaving-rows.ts');
const { createTranscriptRowNodes } = await import('./transcript-list-row-nodes.ts');

const reply = {
  _tag: 'AssistantPart',
  key: 'a1',
  turnKey: 't1',
  item: { kind: 'assistant', id: 'a1', text: 'Working' },
};
const gap = { _tag: 'TurnGap', key: 'gap:q0', turnKey: 't1' };
const queued = {
  _tag: 'UserMessage',
  key: 'q0',
  turnKey: 't1',
  item: { kind: 'user', id: 'q0', text: 'next', steer: 'pending' },
};
const band = { _tag: 'Thinking', key: 'thinking', turnKey: 't1' };

test('a queued prompt taken away stays with its gap until it has eased shut, the rows around it standing as without it', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  let seen;
  function Probe({ rows, sessionKey = 's1' }) {
    seen = useLeavingRows(rows, sessionKey);
    return null;
  }
  try {
    await act(async () => root.render(React.createElement(Probe, { rows: [reply, gap, queued, band] })));
    assert.deepEqual([...seen.leaving], []);
    await act(async () => root.render(React.createElement(Probe, { rows: [reply, band] })));
    assert.deepEqual(
      seen.rows.map((row) => row.key),
      ['a1', 'gap:q0', 'q0', 'thinking'],
      'drawn where they stood'
    );
    assert.deepEqual([...seen.leaving].sort(), ['gap:q0', 'q0']);
    const nodes = createTranscriptRowNodes(seen.rows, (row) => row.key, seen.leaving);
    assert.equal(nodes.paintedAbove(3), 0, 'the band stands under the reply already');
    assert.equal(nodes.nodeAt(2), 'q0', 'the leaving prompt is still drawn');
    await act(async () => {
      seen.leave('gap:q0');
      seen.leave('q0');
    });
    assert.deepEqual(
      seen.rows.map((row) => row.key),
      ['a1', 'thinking'],
      'gone once shut'
    );
    await act(async () => root.render(React.createElement(Probe, { rows: [reply, gap, queued], sessionKey: 's2' })));
    await act(async () => root.render(React.createElement(Probe, { rows: [reply], sessionKey: 's3' })));
    assert.deepEqual(
      seen.rows.map((row) => row.key),
      ['a1'],
      'another session keeps none'
    );
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

/** The hook over the rows `show` gives it; `drawn()` is what it answered last. */
function mountLeavingRows(t) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  let seen;
  function Probe({ rows }) {
    seen = useLeavingRows(rows, 's1');
    return null;
  }
  return {
    show: (rows) => act(async () => root.render(React.createElement(Probe, { rows }))),
    drawn: () => seen,
  };
}

test("the band's room goes eased where no row takes its place, and at once where one does", async (t) => {
  const { show, drawn } = mountLeavingRows(t);
  const ended = { _tag: 'AssistantPart', key: 'd1', turnKey: 't1', item: { kind: 'turndone', id: 'd1' } };
  await show([reply, { ...band, active: true }]);
  await show([reply]);
  assert.deepEqual([...drawn().leaving], [band.key]);
  await show([reply, ended]);
  assert.deepEqual([...drawn().leaving], [], 'a row that comes while it eases takes its place');
  await show([reply, { ...band, active: true }]);
  await show([reply, { ...ended, key: 'd2' }]);
  assert.deepEqual([...drawn().leaving], []);
  await show([reply, { ...band, active: false }]);
  await show([reply]);
  assert.deepEqual([...drawn().leaving], [band.key]);
  await act(async () => drawn().leave(band.key));
  const rest = { _tag: 'BandRest', key: 'rest', turnKey: 't1', under: reply.key };
  await show([reply, rest]);
  await show([reply]);
  assert.deepEqual([...drawn().leaving], [rest.key]);
  await show([reply, ended]);
  assert.deepEqual([...drawn().leaving], [], 'the rest of it too');
});

test('a tool row goes eased when its started calls are withdrawn, and at once when another row shows them', async (t) => {
  const { show, drawn } = mountLeavingRows(t);
  const call = (id, state = {}) => ({ kind: 'tool', id: `call:${id}`, name: 'read', ...state });
  const round = (key, ...items) => ({ _tag: 'ToolActivity', key, turnKey: 't1', items });
  const started = round('c2', call('c2', { provisional: true }));
  await show([reply, started, band]);
  await show([reply, band]);
  assert.deepEqual([...drawn().leaving], ['c2'], 'the withdrawn call eases shut');
  await act(async () => drawn().leave('c2'));
  await show([round('c1', call('c1')), started, band]);
  await show([round('c1', call('c1'), call('c2')), band]);
  assert.deepEqual([...drawn().leaving], [], 'the call went on in the row above');
  await show([reply, round('c3', call('c3')), band]);
  await show([reply, band]);
  assert.deepEqual([...drawn().leaving], [], 'a committed call was not withdrawn');
});

// A leaving prompt whose seat unmounts before it has eased shut (its row scrolled out of the window) is let go: it does
// not come back at full height when the window takes it in again.
test('a leaving prompt whose seat leaves the page mid-collapse is let go', async () => {
  const { HeightSeat } = await import('./transcript-height-motion.tsx');
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  // No frame comes while this runs: every collapse is still on its way when its seat goes.
  const frames = window.requestAnimationFrame;
  window.requestAnimationFrame = () => 0;
  let seen;
  function Probe({ rows, drawn }) {
    seen = useLeavingRows(rows, 's1');
    return drawn
      ? seen.rows
          .filter((row) => seen.leaving.has(row.key))
          .map((row) =>
            React.createElement(
              HeightSeat,
              { key: row.key, motionKey: 'left', collapsed: true, onLanded: () => seen.leave(row.key) },
              'x'
            )
          )
      : null;
  }
  try {
    await act(async () => root.render(React.createElement(Probe, { rows: [reply, gap, queued, band], drawn: true })));
    await act(async () => root.render(React.createElement(Probe, { rows: [reply, band], drawn: true })));
    assert.deepEqual([...seen.leaving].sort(), ['gap:q0', 'q0'], 'leaving, easing shut');
    // The window lets the rows go before their collapse lands.
    await act(async () => root.render(React.createElement(Probe, { rows: [reply, band], drawn: false })));
    assert.deepEqual([...seen.leaving], [], 'let go with their seats');
    await act(async () => root.render(React.createElement(Probe, { rows: [reply, band], drawn: true })));
    assert.deepEqual(
      seen.rows.map((row) => row.key),
      ['a1', 'thinking'],
      'not drawn again'
    );
  } finally {
    await act(async () => root.unmount());
    host.remove();
    window.requestAnimationFrame = frames;
  }
});
