import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';

import { mergeToolRows, rowOf } from '../../../../packages/protocol-client/src/rows.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { CompletionStatus, completionActivityKey, hadLiveActivity } from './transcript-status.tsx';
import { appendLiveTranscriptRows, projectSettledTranscriptRows } from './transcript-rows.ts';
import {
  desktopToolActivityCategory,
  desktopToolActivityItemPresentation,
  flattenedToolActivityItems,
  formatTokenCount,
  LiveActivity,
  transcriptItemsEqual,
  ToolActivityGroup,
} from './TranscriptView.tsx';

function installToolActivityDom(userAgent) {
  const { window, root, restore } = installTestDom(null, {
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator'],
    rootId: 'root',
  });
  const mobile = /Mobile/.test(userAgent);
  Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value: userAgent });
  Object.defineProperty(window.navigator, 'maxTouchPoints', { configurable: true, value: mobile ? 5 : 0 });
  Object.defineProperty(window.screen, 'width', { configurable: true, value: mobile ? 390 : 1440 });
  Object.defineProperty(window.screen, 'height', { configurable: true, value: mobile ? 844 : 900 });
  return { window, root, close: restore };
}

function project(items, turnKeys = items.map(() => 'turn')) {
  return projectSettledTranscriptRows({
    sessionKey: 'session',
    items,
    turnKeys,
    failedTurns: new Set(),
  });
}

test('transcript row memoization retains no value-copy signature', () => {
  const item = { kind: 'assistant', text: 'large tool output' };
  assert.equal(transcriptItemsEqual(item, item), true);
  assert.equal(transcriptItemsEqual(item, { ...item }), false);
});

/** Stops the wall clock the renderer reads (`Date`, behind `useClock` and every elapsed readout) at one instant for
 *  the test, so an elapsed time is exact however long the machine takes; timers stay real. */
function freezeClock(t) {
  const now = Date.UTC(2026, 0, 1, 12);
  t.mock.timers.enable({ apis: ['Date'], now });
  return now;
}

test('a running tool shows its elapsed time from the transcript `at` start', async (t) => {
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  const now = freezeClock(t);
  try {
    await act(async () => {
      dom.root.render(
        React.createElement(ToolActivityGroup, {
          disclosureScope: 'elapsed',
          // Transcript items carry their start as `at` (no `startedAt`).
          items: [{ kind: 'tool', id: 'sh', name: 'shell', args: { command: 'npm test' }, at: now - 12_000 }],
        })
      );
    });
    const elapsed = document.querySelector('.tool-activity-header .tool-working-elapsed');
    assert.ok(elapsed, 'elapsed time is shown once a call runs past 5s');
    assert.equal(elapsed.textContent, '12s');
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('desktop and mobile tool groups share details and a plain summary line', async (t) => {
  const now = freezeClock(t);
  const userAgents = [
    'Mozilla/5.0 Electron/41.0.0',
    'Mozilla/5.0 (Linux; Android 15) AppleWebKit/537.36 Chrome/140.0 Mobile Safari/537.36',
  ];
  for (const userAgent of userAgents) {
    const dom = installToolActivityDom(userAgent);
    try {
      await act(async () => {
        dom.root.render(
          React.createElement(ToolActivityGroup, {
            disclosureScope: userAgent,
            items: [
              {
                kind: 'tool',
                id: 'read',
                name: 'read',
                args: { file_path: 'src/a.ts' },
                startedAt: now,
              },
            ],
          })
        );
      });
      const group = document.querySelector('.tool-activity');
      assert.equal(group?.dataset.surface, 'desktop');
      // No leading glyph and no trailing dots: the title carries the state.
      assert.equal(group?.querySelector('.tool-activity-header .tool-icon'), null);
      assert.equal(group?.querySelector('.tool-working-dots'), null);
      assert.equal(group?.querySelector('.tool-activity-item-spinner'), null);
      assert.equal(group?.querySelector('.live-activity-logo'), null);

      await act(async () => {
        group
          ?.querySelector('.tool-activity-header')
          ?.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }));
      });
      assert.equal(group?.querySelectorAll('.tool-activity-details').length, 1);
      assert.equal(group?.querySelectorAll('.tool-activity-item').length, 1);
      assert.equal(group?.querySelectorAll('.tool-card').length, 0);
    } finally {
      await act(async () => dom.root.unmount());
      dom.close();
    }
  }
});

test('desktop activity shows repeated tool counts in natural phrase summary', async () => {
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  try {
    await act(async () => {
      dom.root.render(
        React.createElement(ToolActivityGroup, {
          items: [
            { kind: 'tool', id: 'read', name: 'read', args: { file_path: 'src/a.ts' }, result: 'ok' },
            { kind: 'tool', id: 'grep-1', name: 'grep', args: { pattern: 'first' }, result: 'ok' },
            { kind: 'tool', id: 'grep-2', name: 'grep', args: { pattern: 'second' }, result: 'ok' },
          ],
        })
      );
    });

    const title = document.querySelector('.tool-activity-title')?.textContent?.trim() || '';
    assert.equal(title, 'Read file, Searched 2 patterns');
    assert.doesNotMatch(title, /×/);
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('formats desktop token counts with compact uppercase units', () => {
  assert.equal(formatTokenCount(999), '999');
  assert.equal(formatTokenCount(78_087), '78.1K');
  assert.equal(formatTokenCount(272_000), '272K');
  assert.equal(formatTokenCount(1_200_000), '1.2M');
});

test('groups consecutive mixed-category tools into one activity row', () => {
  const shell = { kind: 'tool', id: 'shell', name: 'shell', result: 'ok' };
  const search = { kind: 'tool', id: 'search', name: 'grep', result: 'ok' };
  const rows = project([shell, search]).rows;

  assert.equal(rows.length, 1);
  assert.equal(rows[0]._tag, 'ToolActivity');
  assert.deepEqual(rows[0].items, [shell, search]);
});

test('Goal and load control tools stay hidden while ordinary tools remain visible', () => {
  const visible = { kind: 'tool', id: 'read', name: 'read', result: 'ok' };
  const hiddenNames = ['goal', 'create_goal', 'get_goal', 'set_goal_tasks', 'update_goal', 'load_tool', 'tool_search'];
  const hidden = hiddenNames.map((name, index) => ({
    kind: 'tool',
    id: `hidden-${index}`,
    name,
    result: 'ok',
  }));
  // Skill calls stay hidden while pending and on built-in loads; user/plugin skills and failures show.
  const pendingSkill = {
    kind: 'tool',
    id: 'skill-pending',
    name: 'Skill',
    args: { name: 'docx' },
  };
  const builtinSkill = {
    kind: 'tool',
    id: 'skill-builtin',
    name: 'Skill',
    args: { name: 'docx' },
    result: 'Loaded built-in skill: docx',
  };
  const userSkill = {
    kind: 'tool',
    id: 'skill-user',
    name: 'Skill',
    args: { name: 'mixdog-refs' },
    result: 'Loaded skill: mixdog-refs',
  };
  const rows = project([...hidden, pendingSkill, builtinSkill, userSkill, visible]).rows;

  assert.equal(rows.length, 1);
  assert.equal(rows[0]._tag, 'ToolActivity');
  assert.deepEqual(rows[0].items, [userSkill, visible]);
  assert.equal(project(hidden).rows.length, 0);
});

test('a live-only notice or compaction marker stays in chronological emission order', () => {
  const first = { kind: 'tool', id: 'first', name: 'read', result: 'ok' };
  const notice = { kind: 'notice', id: 'notice', text: 'Prompt cache expired', tone: 'info' };
  const marker = { kind: 'statusdone', id: 'marker', label: 'Compact checked' };
  const second = { kind: 'tool', id: 'second', name: 'shell', result: 'ok' };
  const settled = project([first, notice, marker, second]);
  assert.deepEqual(
    settled.rows.map((row) => row._tag),
    ['ToolActivity', 'AssistantPart', 'AssistantPart', 'ToolActivity']
  );
  assert.deepEqual(settled.rows[0].items, [first]);
  assert.deepEqual(
    settled.rows.slice(1, 3).map((row) => row.item),
    [notice, marker]
  );
  assert.deepEqual(settled.rows[3].items, [second]);
  const live = appendLiveTranscriptRows({ sessionKey: 'session', settled, turnRunning: true });
  assert.equal(live[3].open, true, 'the trailing live tool group stays open');
});

test('a waiting steer does not cut off the running shell group from its live output', () => {
  const shell = { kind: 'tool', id: 'run', name: 'shell', args: { command: 'echo ready' } };
  const settled = project([shell]);
  const input = { sessionKey: 'session', settled, turnRunning: true, thinking: true };
  const prior = appendLiveTranscriptRows(input);
  const steer = { kind: 'user', id: 'next', text: 'next', steer: 'pending', pending: true };
  const queued = appendLiveTranscriptRows({ ...input, steerItems: [steer], prior });
  assert.equal(queued[0].open, true, 'live output stays attached while the prompt waits');
  assert.equal(queued[0], prior[0]);
  assert.equal(queued.find((row) => row._tag === 'UserMessage').item, steer);
});

test('a whitespace-only reply segment does not split the group, as after a reload', () => {
  const first = { kind: 'tool', id: 'first', name: 'read', result: 'ok' };
  const blank = { kind: 'assistant', id: 'blank', text: '\n\n' };
  const second = { kind: 'tool', id: 'second', name: 'shell', result: 'ok' };
  const rows = project([first, blank, second]).rows;
  assert.deepEqual(
    rows.map((row) => row._tag),
    ['ToolActivity']
  );
  assert.deepEqual(rows[0].items, [first, second]);
});

test('a failed turn with no completion marker shows its failure even when its last item shows nothing', () => {
  const notice = { kind: 'notice', id: 'notice', text: 'Provider retry', tone: 'warn' };
  const blank = { kind: 'assistant', id: 'blank', text: '\n' };
  const { rows } = projectSettledTranscriptRows({
    sessionKey: 'session',
    items: [notice, blank],
    turnKeys: ['turn', 'turn'],
    failedTurns: new Set(['turn']),
  });
  assert.deepEqual(
    rows.map((row) => row._tag),
    ['AssistantPart', 'Error']
  );
  assert.equal(rows[1].item, notice);
});

test('a visible assistant message seals the current tool activity run', () => {
  const first = { kind: 'tool', id: 'first', name: 'read', result: 'ok' };
  const message = { kind: 'assistant', id: 'message', text: 'Next check.' };
  const second = { kind: 'tool', id: 'second', name: 'shell', result: 'ok' };
  const rows = project([first, message, second]).rows;

  assert.deepEqual(
    rows.map((row) => row._tag),
    ['ToolActivity', 'AssistantPart', 'ToolActivity']
  );
  assert.deepEqual(rows[0].items, [first]);
  assert.deepEqual(rows[2].items, [second]);
});

test('thinking row keeps its key when the optimistic prompt settles', () => {
  const id = 'sub-1';
  const pending = appendLiveTranscriptRows({
    sessionKey: 'session',
    settled: project([]),
    pendingItems: [{ kind: 'user', id, text: 'hi', submittedAt: 1_000 }],
    thinking: true,
  });
  const settled = appendLiveTranscriptRows({
    sessionKey: 'session',
    settled: project([{ kind: 'user', id, text: 'hi' }], [`turn:${id}`]),
    thinking: true,
  });
  const pendingKey = pending.find((row) => row._tag === 'Thinking')?.key;
  const settledKey = settled.find((row) => row._tag === 'Thinking')?.key;
  const next = appendLiveTranscriptRows({
    sessionKey: 'session',
    settled: project([{ kind: 'user', id: 'sub-2', text: 'next' }], ['turn:sub-2']),
    thinking: true,
  });

  assert.equal(pendingKey, 'session:thinking:sub-1');
  assert.equal(settledKey, pendingKey);
  assert.notEqual(next.find((row) => row._tag === 'Thinking')?.key, pendingKey);
});

test('turn gap keeps its key when the optimistic prompt settles', () => {
  const previous = [
    { kind: 'user', id: 'sub-0', text: 'first' },
    { kind: 'assistant', id: 'reply-0', text: 'done' },
  ];
  const previousTurns = ['turn:sub-0', 'turn:sub-0'];
  const pending = appendLiveTranscriptRows({
    sessionKey: 'session',
    settled: project(previous, previousTurns),
    pendingItems: [{ kind: 'user', id: 'sub-1', text: 'hi', submittedAt: 1_000 }],
    thinking: true,
  });
  const settled = appendLiveTranscriptRows({
    sessionKey: 'session',
    settled: project([...previous, { kind: 'user', id: 'sub-1', text: 'hi' }], [...previousTurns, 'turn:sub-1']),
    thinking: true,
  });
  const gapKeys = (rows) => rows.filter((row) => row._tag === 'TurnGap').map((row) => row.key);

  assert.deepEqual(gapKeys(pending), ['session:gap:sub-1']);
  assert.deepEqual(gapKeys(settled), gapKeys(pending));
});

test('the thinking clock keeps the submit time when the spinner arrives', async (t) => {
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  const now = freezeClock(t);
  const secondsOf = (text) => Number((String(text || '').match(/\d+/) || [])[0] || 0);
  try {
    await act(async () => {
      dom.root.render(
        React.createElement(LiveActivity, {
          snapshot: {},
          optimisticStartedAt: now - 4_000,
        })
      );
    });
    const before = secondsOf(document.querySelector('.live-activity-meta')?.textContent);
    await act(async () => {
      dom.root.render(
        React.createElement(LiveActivity, {
          snapshot: { spinner: { active: true, startedAt: now, mode: 'requesting' } },
          optimisticStartedAt: 0,
        })
      );
    });
    const after = secondsOf(document.querySelector('.live-activity-meta')?.textContent);
    assert.equal(before, 4);
    assert.equal(after, 4, 'the spinner arriving does not restart the clock');
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('a live turn and its history show the same steady completion mark and label', async () => {
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  const item = { kind: 'turndone', status: 'complete', elapsedMs: 20_000 };
  const animated = () => document.querySelector('.turn-status')?.getAttribute('data-animate') === 'true';
  try {
    await act(async () => {
      dom.root.render(
        React.createElement(LiveActivity, {
          snapshot: { sessionId: 'live-s', spinner: { active: true, startedAt: Date.now(), mode: 'requesting' } },
          turnKey: 'live-t',
        })
      );
    });
    assert.equal(hadLiveActivity('live-s', 'live-t'), true);
    assert.equal(hadLiveActivity('live-s', 'old-t'), false);
    assert.equal(hadLiveActivity('other-s', 'live-t'), false);
    // The completion replaces the live band at once, with no unmount grace.
    await act(async () => {
      dom.root.render(
        React.createElement(CompletionStatus, {
          item,
          completionActivityKey: completionActivityKey('live-s', 'live-t'),
        })
      );
    });
    assert.equal(animated(), false, 'the check and text appear together without a fade');
    const completed = document.querySelector('.turn-status.complete');
    assert.ok(completed.querySelector('.turn-status-icon'));
    assert.ok(completed.textContent.trim());
    const settled = completed.innerHTML;
    assert.equal(hadLiveActivity('live-s', 'live-t'), false, 'completion consumes the live turn');
    await act(async () => {
      dom.root.render(
        React.createElement(CompletionStatus, {
          key: 'reentered',
          item,
          completionActivityKey: completionActivityKey('live-s', 'live-t'),
        })
      );
    });
    assert.equal(animated(), false);
    await act(async () => {
      dom.root.render(React.createElement(CompletionStatus, { key: 'history', item }));
    });
    assert.equal(document.querySelector('.turn-status.complete').innerHTML, settled);
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('thinking remains a separate row after grouped tool activity', () => {
  const settled = project([{ kind: 'tool', id: 'tool', name: 'shell', result: 'ok' }]);
  const rows = appendLiveTranscriptRows({
    sessionKey: 'session',
    settled,
    thinking: true,
  });

  assert.deepEqual(
    rows.map((row) => row._tag),
    ['ToolActivity', 'Thinking']
  );
});

test('desktop activity expansion flattens aggregate members in call order', () => {
  const read = { kind: 'tool', id: 'read', name: 'read', args: { file_path: 'a.ts' }, result: 'A' };
  const search = { kind: 'tool', id: 'search', name: 'grep', args: { pattern: 'x' }, result: 'B' };
  const shell = { kind: 'tool', id: 'shell', name: 'shell', result: 'C' };
  const aggregate = {
    kind: 'tool',
    id: 'aggregate',
    aggregate: true,
    toolMembers: [read, search],
  };

  assert.deepEqual(flattenedToolActivityItems([aggregate, shell]), [read, search, shell]);
});

test('desktop activity uses concrete control, MCP server, and skill names', () => {
  assert.equal(
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: 'browser-item',
      name: 'browser',
      args: { action: 'open' },
      result: 'ok',
    }).title,
    'Browser Use'
  );
  assert.equal(
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: 'skill-item',
      name: 'Skill',
      args: { name: 'gamerscroll-article' },
      result: 'ok',
    }).title,
    'Skill gamerscroll-article'
  );
});

test('a bridged call presents as the tool it runs, with via call_tool', async () => {
  const { desktopToolActivitySummary } = await import('./transcript-tool-core.ts');
  const direct = {
    kind: 'tool',
    id: 'direct',
    name: 'web_fetch',
    args: { url: 'https://example.test/page' },
    result: 'page body',
  };
  const bridged = {
    ...direct,
    id: 'bridged',
    name: 'call_tool',
    args: { name: 'web_fetch', arguments: { url: 'https://example.test/page' } },
  };
  const directView = desktopToolActivityItemPresentation(direct);
  const bridgedView = desktopToolActivityItemPresentation(bridged);
  assert.equal(directView.via, undefined);
  assert.equal(bridgedView.via, 'call_tool');
  for (const key of ['category', 'title', 'verb', 'subject', 'resultLabel', 'outputText']) {
    assert.deepEqual(bridgedView[key], directView[key], key);
  }
  assert.equal(bridgedView.category, 'Web Research');
  assert.equal(desktopToolActivityCategory('call_tool', bridged.args), 'Web Research');
  assert.equal(desktopToolActivitySummary([bridged]), desktopToolActivitySummary([direct]));
  // The transcript item itself keeps the wire call.
  assert.equal(bridged.name, 'call_tool');
});

test('a bridge load_tool result reads as described / missing / blocked, never tool loading', async () => {
  const { desktopToolActivitySummary } = await import('./transcript-tool-core.ts');
  const describe = {
    kind: 'tool',
    id: 'describe',
    name: 'load_tool',
    args: { names: ['web_fetch', 'nope', 'shell'] },
    result: JSON.stringify({
      entries: [{ name: 'web_fetch', pointer: '', schemaRevision: 'r1', complete: true, document: {} }],
      missing: ['nope'],
      blocked: [{ name: 'shell', reason: 'readonly mode' }],
      nextCursor: null,
    }),
  };
  const view = desktopToolActivityItemPresentation(describe);
  assert.equal(view.title, 'Tool description');
  assert.equal(view.subject, 'web_fetch');
  assert.equal(view.resultLabel, 'Missing: nope · Blocked: shell');
  assert.equal(desktopToolActivitySummary([describe]), 'Tool description ×3');
  const loader = {
    ...describe,
    id: 'loader',
    result: JSON.stringify({ selected: { tools: { added: ['web_fetch'] } }, loaded: ['web_fetch'] }),
  };
  assert.equal(desktopToolActivityItemPresentation(loader).title, 'Tool loading');
  assert.equal(desktopToolActivitySummary([loader]), 'Tool loading ×3');
});

test('a continued bridge describe and a retired search_tools call from an old transcript still present', async () => {
  const { desktopToolActivitySummary } = await import('./transcript-tool-core.ts');
  // The rest of a large definition: names holds the continuation token.
  const continued = {
    kind: 'tool',
    id: 'continued',
    name: 'load_tool',
    args: { names: '@continue:eyJ2IjoxfQ' },
    result: JSON.stringify({
      entries: [{ name: 'mcp__big__configure', schemaRevision: 'r1', complete: true, offset: 100, jsonTextChunk: '}' }],
      missing: [],
      blocked: [],
      note: 'Run a deferred tool with call_tool {name, arguments}.',
      continueWith: null,
    }),
  };
  const continuedView = desktopToolActivityItemPresentation(continued);
  assert.equal(continuedView.title, 'Tool description');
  assert.equal(continuedView.subject, 'mcp__big__configure');
  const searchResult = JSON.stringify({
    tools: [{ name: 'web_fetch', description: 'Fetch a page.' }],
    nextCursor: null,
  });
  // Sessions written while search_tools existed keep their calls.
  const retired = {
    kind: 'tool',
    id: 'retired',
    name: 'search_tools',
    args: { query: 'fetch page' },
    result: searchResult,
  };
  const retiredView = desktopToolActivityItemPresentation(retired);
  assert.ok(retiredView.title);
  assert.ok(desktopToolActivitySummary([retired]));
  assert.equal(retired.name, 'search_tools');
});

test('desktop activity lists every call as one row under the summary, without category folders', async () => {
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  try {
    await act(async () => {
      dom.root.render(
        React.createElement(ToolActivityGroup, {
          items: [
            { kind: 'tool', id: 'grep-1', name: 'grep', args: { pattern: 'first' }, result: 'ok', completedAt: 1 },
            { kind: 'tool', id: 'grep-2', name: 'grep', args: { pattern: 'second' }, result: 'ok', completedAt: 1 },
            {
              kind: 'tool',
              id: 'shell',
              name: 'shell',
              args: { command: 'npm test' },
              result: 'Error: tests failed',
              isError: true,
              completedAt: 1,
            },
          ],
        })
      );
    });
    const group = document.querySelector('.tool-activity');
    assert.equal(
      group?.querySelector('.tool-activity-title')?.textContent?.trim(),
      'Searched 2 patterns, Run 1 command failed'
    );
    assert.equal(group?.querySelector('.tool-activity-failed'), null);

    await act(async () => {
      group
        ?.querySelector('.tool-activity-header')
        ?.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }));
    });
    assert.equal(group?.querySelectorAll('.tool-activity-category').length, 0);
    assert.deepEqual(
      [...(group?.querySelectorAll('.tool-activity-item-title b') ?? [])].map((node) => node.textContent),
      ['Search code', 'Search code', 'Run command']
    );
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('desktop activity counts batch read targets on the row and lists them in the detail', () => {
  const read = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'read-batch',
    name: 'read',
    args: { file_path: ['src/a.ts', { file_path: 'src/b.ts', offset: 10, limit: 5 }] },
    result: 'ok',
    completedAt: 1,
  });
  assert.equal(read.title, 'File reading');
  assert.equal(read.subject, '2 files');
  assert.deepEqual(read.targets, ['src/a.ts', 'src/b.ts:10-14']);
  assert.equal(read.hasDetails, true);
});

test('desktop activity names a single read window on the row without listing targets', () => {
  const window = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'read-window',
    name: 'read',
    args: { file_path: 'src/a.ts', offset: 3 },
    result: 'ok',
    completedAt: 1,
  });
  assert.equal(window.subject, 'src/a.ts:3+');
  assert.deepEqual(window.targets, []);
});

test('desktop activity counts batch grep patterns on the row and lists them in the detail', () => {
  const grep = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'grep-batch',
    name: 'grep',
    args: { pattern: ['foo', 'bar'], path: 'src' },
    result: 'ok',
    completedAt: 1,
  });
  assert.equal(grep.subject, '2 patterns · src');
  assert.deepEqual(grep.targets, ['"foo"', '"bar"']);
});

test('desktop activity shows a single grep pattern on the row without listing targets', () => {
  const single = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'grep-single',
    name: 'grep',
    args: { pattern: 'foo', path: 'src' },
    result: 'ok',
    completedAt: 1,
  });
  assert.equal(single.subject, '"foo" · src');
  assert.deepEqual(single.targets, []);
});

test('desktop activity counts batch git commands on the row and lists them in the detail', () => {
  const git = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'git-batch',
    name: 'git',
    args: { command: ['git status', 'git diff'] },
    result: '## git status\nclean\n## git diff\n',
    completedAt: 1,
  });
  assert.equal(git.title, 'Git commands');
  assert.equal(git.subject, '2 commands');
  assert.deepEqual(git.targets, ['git status', 'git diff']);
  assert.equal(git.command, '');
});

test('desktop activity counts code_graph files on the row and lists them in the detail', () => {
  const graph = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'graph',
    name: 'code_graph',
    args: { mode: 'symbols', files: ['a.ts', 'b.ts'] },
    result: 'ok',
    completedAt: 1,
  });
  assert.equal(graph.title, 'Code structure');
  assert.equal(graph.subject, '2 files');
  assert.deepEqual(graph.targets, ['a.ts', 'b.ts']);
});

test('desktop activity normalizes common provider tool aliases', () => {
  assert.equal(desktopToolActivityCategory('write', { filePath: 'src/a.ts' }), 'Patch');
  assert.equal(desktopToolActivityCategory('patch', { patch: '*** Begin Patch' }), 'Patch');
  assert.equal(desktopToolActivityCategory('webfetch', { url: 'https://example.com' }), 'Web Research');
  assert.equal(desktopToolActivityCategory('websearch', { query: 'mixdog' }), 'Web Research');
  assert.equal(desktopToolActivityCategory('question', { questions: [] }), 'Setup');
  assert.equal(desktopToolActivityCategory('todowrite', { todos: [] }), 'Setup');
});

test('desktop git cards retain native output and label command failures', () => {
  for (const result of [
    '## main\n M a.txt\n',
    '{"keep": "spacing"}\n',
    '## git status\n## main\n\n## git show missing\nexit 128\nfatal: missing\nerror: command failed: git show missing',
  ]) {
    const card = desktopToolActivityItemPresentation({
      kind: 'tool',
      id: 'git-text',
      name: 'git',
      args: { command: 'git status' },
      result,
      completedAt: 1,
    });
    assert.equal(card.outputText, result.trimEnd());
    assert.equal(card.outputLanguage, '');
    if (result.includes('exit 128')) {
      assert.equal(card.resultLabel, 'Exit 128');
      assert.equal(card.tone, 'error');
    }
  }
});

test('desktop activity item headers remove atomic counts and represented argument keys', () => {
  const git = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'git',
    name: 'git',
    args: { command: 'git status --short' },
    result: 'clean',
    rawResult: 'clean',
    completedAt: 1,
  });
  assert.equal(git.title, 'Git commands');
  assert.equal(git.subject, 'git status --short');
  assert.equal(git.resultLabel, 'clean');
  assert.deepEqual(git.fields, []);
  assert.doesNotMatch(`${git.title} ${git.subject} ${git.resultLabel}`, /1 Git command|command=|Finished/);

  const edit = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'edit',
    name: 'edit',
    args: {
      file_path: 'src/a.ts',
      old_string: 'old',
      new_string: 'new',
      replace_all: false,
    },
    result: 'updated',
    completedAt: 1,
  });
  assert.equal(edit.title, 'File editing');
  assert.equal(edit.subject, 'src/a.ts');
  assert.equal(edit.beforeText, 'old');
  assert.equal(edit.afterText, 'new');
  assert.deepEqual(edit.fields, []);
});

test('desktop activity renders plans, todos, and questions as structured rows', () => {
  const plan = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'plan',
    name: 'update_plan',
    args: {
      plan: [
        { step: 'Check', status: 'completed' },
        { step: 'Ship', status: 'in_progress' },
      ],
    },
    result: 'Updated',
    completedAt: 1,
  });
  assert.equal(plan.structuredKind, 'plan');
  assert.equal(plan.resultLabel, '1/2');
  assert.deepEqual(
    plan.structuredRows.map(({ text, status }) => ({ text, status })),
    [
      { text: 'Check', status: 'completed' },
      { text: 'Ship', status: 'in_progress' },
    ]
  );

  const question = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'question',
    name: 'question',
    args: { questions: [{ question: 'Choose?' }] },
    result: 'A',
    completedAt: 1,
  });
  assert.equal(question.structuredKind, 'questions');
  assert.equal(question.resultLabel, '1/1');
  assert.equal(question.structuredRows[0].answer, 'A');
});

test('desktop activity masks secret fields and keeps routine load results collapsed', () => {
  const unknown = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'secret',
    name: 'unknown_tool',
    args: { foo: 'bar', api_key: 'secret' },
    result: 'ok',
    completedAt: 1,
  });
  assert.equal(unknown.subject, 'foo=bar · api_key=••••••');
  assert.equal(unknown.fields.find((field) => field.key === 'api_key')?.value, '••••••');

  const skill = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'skill',
    name: 'skill',
    args: { name: 'setup' },
    result: 'Loaded skill',
    completedAt: 1,
  });
  assert.equal(skill.title, 'Skill setup');
  assert.equal(skill.subject, '');
  assert.equal(skill.resultLabel, '');
  assert.equal(skill.hasDetails, false);
});

test('desktop activity keeps failures visible and suppresses image marker bodies', () => {
  const failed = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'failed',
    name: 'shell',
    args: { command: 'npm test' },
    result: 'Error: tests failed',
    rawResult: 'Error: tests failed',
    isError: true,
    completedAt: 1,
  });
  assert.equal(failed.tone, 'error');
  assert.match(failed.resultLabel, /tests failed/i);
  assert.equal(failed.outputText, 'Error: tests failed');

  const image = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'image',
    name: 'view_image',
    args: { path: 'shot.png' },
    result: '[image: shot.png]',
    completedAt: 1,
  });
  assert.equal(image.title, 'Image viewing');
  assert.equal(image.resultLabel, 'Image');
  assert.equal(image.hasDetails, false);
});

test('desktop activity prefers display results and hides successful mutation envelopes', () => {
  const patch = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'patch',
    name: 'apply_patch',
    args: { patch: '*** Begin Patch\n*** Update File: src/a.ts\n@@\n-old\n+new\n*** End Patch' },
    result: 'OK Modify src/a.ts — +1 -1',
    rawResult: 'apply_patch: applied 1 section(s)\nOK Modify src/a.ts — +1 -1',
    uiDiff: 'diff --git a/src/a.ts b/src/a.ts\n@@\n-old\n+new',
    completedAt: 1,
  });
  assert.equal(patch.outputText, '');
  assert.equal(patch.diffPatch.includes('src/a.ts'), true);
});

test('desktop activity keeps agent action and response subjects specific', () => {
  const spawn = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'agent-spawn',
    name: 'agent',
    args: { type: 'spawn', agent: 'worker', model: 'gpt-6', tag: 'review' },
    completedAt: 1,
  });
  assert.equal(spawn.title, 'Agent calls');
  assert.match(spawn.subject, /^Spawn Worker/);

  const response = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'agent-response',
    name: 'agent',
    args: { type: 'result', agent: 'worker' },
    result: 'Reviewed the change.',
    completedAt: 1,
  });
  assert.equal(response.subject, 'Response Worker');

  // A status/read check is never a response, whatever its result carries.
  const envelope = 'agent task: t\nstatus: completed\nagent: reviewer\n\n### finding';
  for (const [type, verb] of [
    ['status', 'Status'],
    ['read', 'Read'],
  ]) {
    const check = desktopToolActivityItemPresentation({
      kind: 'tool',
      id: `agent-${type}`,
      name: 'agent',
      args: { type, tag: 'review-x' },
      result: envelope,
      completedAt: 1,
    });
    assert.equal(check.subject, `${verb} Reviewer (review-x)`);
  }
});

test('expanded tool detail stays in the runtime English while chips localize', () => {
  const write = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'write',
    name: 'write',
    args: { file_path: 'src/a.ts', content: 'export const a = 1;\n' },
    result: 'written',
    completedAt: 1,
  });
  assert.equal(write.title, 'File editing');
  // A written file opens as one numbered section in its own language.
  assert.equal(write.sections[0].path, 'src/a.ts');
  assert.equal(write.sections[0].language, 'ts');

  // English UI: a runtime-composed chip keeps its own (grammatical) plural.
  const read = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'read',
    name: 'read',
    args: { file_path: 'a.ts' },
    result: 'one\ntwo\nthree',
    rawResult: 'one\ntwo\nthree',
    completedAt: 1,
  });
  assert.equal(read.resultLabel, '3 lines');

  const single = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'single',
    name: 'read',
    args: { file_path: 'a.ts' },
    result: 'one',
    rawResult: 'one',
    completedAt: 1,
  });
  assert.equal(single.resultLabel, '1 line');
});

test('desktop activity tags structured bodies with a highlighting language', () => {
  const replacement = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'edit',
    name: 'edit',
    args: { file_path: 'src/theme.css', old_string: 'a', new_string: 'b' },
    result: 'updated',
    completedAt: 1,
  });
  assert.equal(replacement.replacementLanguage, 'css');

  const payload = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'payload',
    name: 'unknown_tool',
    args: { q: 'x' },
    result: '{"a":1}',
    rawResult: '{"a":1}',
    completedAt: 1,
  });
  assert.equal(payload.outputLanguage, 'json');
  assert.equal(payload.outputText, '{\n  "a": 1\n}');

  const readRows = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'read-rows',
    name: 'read',
    args: { file_path: 'src/a.js' },
    result: '[lines 1-2]\nconst a = 1;\n  b();\n[lines 1-2 of 2]',
    completedAt: 1,
  });
  assert.equal(readRows.outputText, '1→const a = 1;\n2→  b();\n[lines 1-2 of 2]');

  const log = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'log',
    name: 'unknown_tool',
    args: { q: 'x' },
    result: 'plain log line',
    rawResult: 'plain log line',
    completedAt: 1,
  });
  assert.equal(log.outputLanguage, '');
});

test('desktop activity cuts a read result into a numbered section', () => {
  const read = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'read-gutter',
    name: 'read',
    args: { file_path: 'src/app/a.ts', offset: 7, limit: 2 },
    result: '[lines 7-8]\nconst a = 1;\n\n[lines 7-8 of 20]',
    completedAt: 1,
  });
  assert.equal(read.subject, 'src/app/a.ts:7-8');
  assert.equal(read.headerSubject, 'a.ts:7-8');
  assert.equal(read.subjectKind, 'target');
  assert.deepEqual(read.sections, [
    {
      title: '',
      path: 'src/app/a.ts',
      line: 7,
      meta: '7–8',
      language: 'ts',
      rows: [
        { line: 7, text: 'const a = 1;' },
        { line: 8, text: '' },
      ],
    },
  ]);
  assert.equal(read.sectionCopyText, 'const a = 1;\n');

  const tabbed = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'read-gutter-tab',
    name: 'read',
    args: { file_path: 'src/app/a.ts', offset: 7, limit: 2 },
    result: '7\tconst a = 1;\n8\t\n[lines 7-8 of 20]',
    completedAt: 1,
  });
  assert.equal(tabbed.subject, read.subject);
  assert.equal(tabbed.outputText, read.outputText);
  assert.deepEqual(tabbed.sections, read.sections);
});

test('desktop activity cuts a batch read result into one section per file', () => {
  const batch = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'read-batch-sections',
    name: 'read',
    args: { file_path: ['a.ts', 'b.css'] },
    result: 'read 2\na.ts [ok]\n[lines 1-1]\nconst a = 1;\n\nb.css [ok]\n[lines 4-5]\n.a {\n}',
    completedAt: 1,
  });
  assert.deepEqual(
    batch.sections.map(({ path, meta, language, rows }) => ({ path, meta, language, rows: rows.length })),
    [
      { path: 'a.ts', meta: '1', language: 'ts', rows: 1 },
      { path: 'b.css', meta: '4–5', language: 'css', rows: 2 },
    ]
  );
});

test('desktop activity cuts a grep result into per-file sections', () => {
  const grep = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'grep-sections',
    name: 'grep',
    args: { pattern: 'x', path: 'src' },
    result: '# grep src/a.ts\n74:  x: true,\n\nsrc/b.ts (2 hits)\n  3: x()\n  9: x()\n\n(no matches) paths=["c.ts"]',
    completedAt: 1,
  });
  assert.equal(grep.subjectKind, 'code');
  assert.deepEqual(
    grep.sections.map(({ path, meta, rows }) => ({ path, meta, rows: rows.map((row) => row.line) })),
    [
      { path: 'src/a.ts', meta: '1 match', rows: [74] },
      { path: 'src/b.ts', meta: '2 matches', rows: [3, 9, null, null] },
    ]
  );

  const tabbed = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'grep-sections-tab',
    name: 'grep',
    args: { pattern: 'x', path: 'src' },
    result: '# grep src/a.ts\n74\t  x: true,\n\nsrc/b.ts (2 hits)\n3\tx()\n9\tx()\n\n(no matches) paths=["c.ts"]',
    completedAt: 1,
  });
  assert.deepEqual(
    tabbed.sections.map(({ path, meta, rows }) => ({ path, meta, rows })),
    [
      { path: 'src/a.ts', meta: '1 match', rows: [{ line: 74, text: '  x: true,' }] },
      {
        path: 'src/b.ts',
        meta: '2 matches',
        rows: [
          { line: 3, text: 'x()' },
          { line: 9, text: 'x()' },
          { line: null, text: '' },
          { line: null, text: '(no matches) paths=["c.ts"]' },
        ],
      },
    ]
  );
});

test('desktop activity keeps a final empty tab row of a grep result as a numbered row', () => {
  const grep = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'grep-empty-last-row',
    name: 'grep',
    args: { pattern: 'x', path: 'src' },
    result: '# grep src/a.ts\n8\tx\n9\t\n',
    completedAt: 1,
  });
  assert.deepEqual(
    grep.sections.map(({ rows }) => rows),
    [
      [
        { line: 8, text: 'x' },
        { line: 9, text: '' },
      ],
    ]
  );
});

test('desktop activity numbers code_graph body rows in the tab and colon forms alike', () => {
  const graph = (result) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: 'graph-body',
      name: 'code_graph',
      args: { mode: 'find_symbol', symbols: 'f' },
      result,
      completedAt: 1,
    }).sections.map(({ path, rows }) => ({ path, rows }));
  const expected = [
    {
      path: 'src/a.js',
      rows: [
        { line: 8, text: 'function f() {' },
        { line: 9, text: '  return 1;' },
      ],
    },
  ];
  assert.deepEqual(graph('src/a.js:8-9:1 (javascript)\n8: function f() {\n9:   return 1;'), expected);
  assert.deepEqual(graph('src/a.js:8-9:1 (javascript)\n8\tfunction f() {\n9\t  return 1;'), expected);
});

test('desktop activity does not section a result with no numbered rows', () => {
  const failed = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'read-missing',
    name: 'read',
    args: { file_path: 'src/missing.ts' },
    result: 'Error: file not found',
    isError: true,
    completedAt: 1,
  });
  assert.deepEqual(failed.sections, []);
});

test('desktop activity lists found files as rows and renders git diff as a patch', () => {
  const list = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'list',
    name: 'list',
    args: { path: 'data', limit: 80 },
    result: 'agents\tdir\ncache.json\tfile',
    completedAt: 1,
  });
  assert.equal(list.subject, 'data');
  assert.deepEqual(list.entries, [
    { path: 'data/agents', name: 'agents', dir: '', kind: 'dir' },
    { path: 'data/cache.json', name: 'cache.json', dir: '', kind: 'file' },
  ]);
  assert.equal(list.fieldsInline, true);

  const find = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'find',
    name: 'find',
    args: { query: 'a' },
    result: 'src/app/a.ts\nsrc/a.css',
    completedAt: 1,
  });
  assert.deepEqual(
    find.entries.map(({ name, dir }) => `${dir}|${name}`),
    ['src/app|a.ts', 'src|a.css']
  );

  const git = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'git-diff',
    name: 'git',
    args: { command: 'git diff' },
    result: 'diff --git a/a.ts b/a.ts\n@@ -1 +1 @@\n-old\n+new',
    completedAt: 1,
  });
  assert.equal(git.diffPatch.startsWith('diff --git'), true);
  assert.equal(git.outputText, '');
});

test('desktop activity renders a shell git run that printed a whole patch as the git row did', () => {
  const patch = 'diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1,2 +1,2 @@\n-old\n+new\n keep';
  const shell = (id, command, result) =>
    desktopToolActivityItemPresentation({ kind: 'tool', id, name: 'shell', args: { command }, result, completedAt: 1 });

  const diff = shell('sh-diff', 'git diff -- a.ts', `[exit code: 0]\n\n${patch}\n`);
  assert.equal(diff.diffPatch, patch);
  assert.equal(diff.outputText, '');
  assert.deepEqual(diff.diffCounts, { additions: 1, deletions: 1 });
  assert.equal(diff.command, 'git diff -- a.ts', 'the heading keeps the command');
  assert.equal(diff.resultLabel, '');

  const cut = shell(
    'sh-cut',
    'git show HEAD',
    `[exit code: 0]\n\n${patch}\n[… 40 lines, 2.0 KB omitted — read with offset/limit or grep, full log: /l]\n${patch}`
  );
  assert.equal(cut.diffPatch, '', 'output cut at the limit stays terminal text');
  assert.equal(cut.diffCounts, null);
  const wide = patch.replace('+new', '+new … [500 chars cut]');
  assert.equal(shell('sh-wide', 'git diff', `[exit code: 0]\n\n${wide}`).diffPatch, '', 'a line cut at its width');
  assert.equal(shell('sh-stat', 'git diff --stat', '[exit code: 0]\n\n a.ts | 2 +-\n').diffPatch, '');
  assert.equal(shell('sh-cat', 'cat a.patch', `[exit code: 0]\n\n${patch}`).diffPatch, '', 'only a git run');

  // A rename-only head, the shell's omission marker, then a whole tail section.
  const marker = '[… 900 lines, 80.0 KB omitted — read with offset/limit or grep, full log: /l]';
  const renamed = 'diff --git a/old.ts b/new.ts\nsimilarity index 100%\nrename from old.ts\nrename to new.ts';
  const truncated = shell('sh-trunc', 'git diff -M', `[exit code: 0]\n\n${renamed}\n${marker}\n${patch}`);
  assert.equal(truncated.diffPatch, '', 'an omission marker before the first hunk is still a cut');
  assert.equal(truncated.diffCounts, null);
  const gitTool = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'git-trunc',
    name: 'git',
    args: { command: 'git diff -M' },
    result: `${renamed}\n${marker}\n${patch}`,
    completedAt: 1,
  });
  assert.equal(gitTool.diffPatch, '');

  // A binary file's section is part of a patch, before or after the text hunks.
  const binary =
    'diff --git a/logo.png b/logo.png\nindex 1111111..2222222 100644\nBinary files a/logo.png and b/logo.png differ';
  for (const [id, whole] of [
    ['binary-first', `${binary}\n${patch}`],
    ['binary-last', `${patch}\n${binary}`],
  ]) {
    const oldRow = desktopToolActivityItemPresentation({
      kind: 'tool',
      id: `git-${id}`,
      name: 'git',
      args: { command: 'git diff' },
      result: whole,
      completedAt: 1,
    });
    assert.equal(oldRow.diffPatch, whole, `old git row: ${id}`);
    const shellRow = shell(`sh-${id}`, 'git diff', `[exit code: 0]\n\n${whole}`);
    assert.equal(shellRow.diffPatch, whole, `shell row: ${id}`);
    assert.deepEqual(shellRow.diffCounts, { additions: 1, deletions: 1 });
  }
  assert.equal(
    shell('sh-binary-cut', 'git diff', `[exit code: 0]\n\n${binary}\n${marker}\n${patch}`).diffPatch,
    '',
    'a marker beside a binary section is still a cut'
  );
});

test('desktop activity finds the git run of a cd chain and the patch after git show / log -p headers', () => {
  const patch = (name) => `diff --git a/${name} b/${name}\n--- a/${name}\n+++ b/${name}\n@@ -1 +1 @@\n-old\n+new`;
  const commit = (sha, subject) =>
    `commit ${sha} (HEAD -> main)\nAuthor: A <a@example.com>\nDate:   Mon Jan 1 00:00:00 2024 +0000\n\n    ${subject}\n\n    body line\n`;
  const shell = (id, command, output) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id,
      name: 'shell',
      args: { command },
      result: `[exit code: 0]\n\n${output}`,
      completedAt: 1,
    });

  for (const command of [
    'cd C:\\repo && git diff',
    'cd "C:\\My Repo"; git diff',
    'Set-Location repo\ngit --no-pager diff 2>&1',
    'git -C sub diff',
  ]) {
    assert.equal(shell(`chain-${command}`, command, patch('a.ts')).diffPatch, patch('a.ts'), command);
  }
  for (const command of [
    'echo hi && git diff',
    'git diff && echo done',
    'git diff | head -40',
    'git diff > out.patch',
  ]) {
    assert.equal(shell(`mixed-${command}`, command, patch('a.ts')).diffPatch, '', command);
  }

  const show = shell('show', 'cd repo && git show HEAD', `${commit('abc1234def', 'Fix login')}\n${patch('a.ts')}`);
  assert.equal(show.diffPatch, patch('a.ts'));
  assert.equal(show.outputText.startsWith('commit abc1234def'), true, 'the commit header stays as text');
  assert.equal(show.outputText.includes('    Fix login'), true);
  assert.deepEqual(show.diffCounts, { additions: 1, deletions: 1 });

  const log = shell(
    'log',
    'git log -p -2',
    `${commit('abc1234def', 'Second')}\n${patch('a.ts')}\n\n${commit('0123456789', 'First')}\n${patch('b.ts')}`
  );
  assert.deepEqual(log.diffCounts, { additions: 2, deletions: 2 });
  assert.equal(log.diffPatch.includes('b/b.ts'), true);

  const stat = shell('stat', 'git show --stat HEAD', `${commit('abc1234def', 'x')}\n a.ts | 2 +-\n\n${patch('a.ts')}`);
  assert.equal(stat.diffPatch, '', 'a stat block is neither header nor patch');
  const cutLog = shell(
    'cut-log',
    'git log -p',
    `${commit('abc1234def', 'x')}\n${patch('a.ts').replace(/\n\+new$/, '')}`
  );
  assert.equal(cutLog.diffPatch, '');
  assert.equal(
    shell('diff-meta', 'git diff', `${commit('abc1234def', 'x')}\n${patch('a.ts')}`).diffPatch,
    '',
    'only show and log print headers'
  );

  for (const command of [
    'git -C "C:\\My Repo" show HEAD',
    "git -C 'C:\\My Repo' log -p -1",
    'git -c "core.pager=less -R" show',
    'git -C "C:\\My `"Repo`"" show',
  ]) {
    const quoted = shell(`quoted-${command}`, command, `${commit('abc1234def', 'Fix login')}\n${patch('a.ts')}`);
    assert.equal(quoted.diffPatch, patch('a.ts'), command);
  }
});

test('desktop activity draws a lone git diff --no-index patch under the shell differs status line, with no exit note', () => {
  const patch =
    'diff --git a/x.txt b/y.txt\nindex 1111111..2222222 100644\n--- a/x.txt\n+++ b/y.txt\n@@ -1 +1 @@\n-x\n+y';
  const row = (id, result) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id,
      name: 'shell',
      args: { command: 'git diff --no-index x.txt y.txt' },
      result,
      completedAt: 1,
    });
  const differs = row('no-index', `[exit code: 1]\n[outcome: differs]\n\n${patch}\n`);
  assert.equal(differs.diffPatch, patch);
  assert.equal(differs.outputText, '');
  assert.equal(differs.outputNote, '');
  assert.deepEqual(differs.diffCounts, { additions: 1, deletions: 1 });
  const marker = '[… 9 lines, 1.0 KB omitted — read with offset/limit or grep, full log: /l]';
  const cut = row('no-index-cut', `[exit code: 1]\n[outcome: differs]\n\n${patch}\n${marker}\n`);
  assert.equal(cut.diffPatch, '', 'the truncation rule stays');
  const printed = row('no-index-printed', `[exit code: 1]\n\n[outcome: differs]\n\n${patch}\n`);
  assert.equal(printed.diffPatch, '', 'a line a program printed is no status line');
  assert.equal(printed.outputNote, 'Exit code 1');
});

test('desktop activity keeps a hunk that ends in a blank context line whole, for old git rows and shell rows', () => {
  const patch = 'diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1,3 +1,3 @@\n-old\n+new\n context\n ';
  const row = (id, name, command, result) =>
    desktopToolActivityItemPresentation({ kind: 'tool', id, name, args: { command }, result, completedAt: 1 });
  const oldRow = row('git-blank', 'git', 'git diff', `${patch}\n`);
  assert.equal(oldRow.diffPatch, patch);
  const shellRow = row('sh-blank', 'shell', 'git diff', `[exit code: 0]\n\n${patch}\n`);
  assert.equal(shellRow.diffPatch, patch);
  assert.deepEqual(shellRow.diffCounts, { additions: 1, deletions: 1 });
  const short = patch.replace(/\n $/, '\n');
  assert.equal(
    row('sh-short', 'shell', 'git diff', `[exit code: 0]\n\n${short}`).diffPatch,
    '',
    'a missing context line is a cut'
  );
  assert.equal(
    row(
      'sh-blank-marked',
      'shell',
      'git diff',
      `[exit code: 0]\n\n${patch}\n[… 9 lines, 1.0 KB omitted — read with offset/limit or grep, full log: /l]\n`
    ).diffPatch,
    '',
    'nor does the blank line let an omission marker through'
  );
});

test('desktop activity gives a worktree tool row the old git worktree identity', () => {
  const row = (name, args) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: `${name}-row`,
      name,
      args,
      result: '{"ok":true}',
      completedAt: 1,
    });
  const snapshot = row('worktree', { action: 'snapshot' });
  const old = row('git', { action: 'worktree', worktree_action: 'enter' });
  assert.equal(snapshot.category, 'Git');
  assert.equal(snapshot.category, old.category);
  assert.equal(snapshot.verb, old.verb);
  assert.equal(snapshot.subject, 'Create read-only snapshot');
  assert.equal(old.subject, 'Enter worktree');
  const failed = row('worktree', { action: 'enter', name: 'x' });
  assert.equal(
    failed.fields.some((field) => field.key === 'action'),
    false,
    'the operation is the subject'
  );
  assert.equal(
    failed.fields.some((field) => field.key === 'name'),
    true
  );

  const answered = (id, result) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id,
      name: 'worktree',
      args: { action: 'remove' },
      result,
      completedAt: 1,
    });
  const refused = answered(
    'wt-refused',
    '{"ok":false,"code":"WORKTREE_UNMERGED","error":"The worktree branch has commits that are not merged."}'
  );
  assert.equal(refused.tone, 'error');
  assert.match(refused.resultLabel, /not merged/);
  const asked = answered(
    'wt-asked',
    '{"ok":false,"code":"WORKTREE_LARGE_REPO_CONFIRM","error":"The repository is large; confirm before creating a worktree."}'
  );
  assert.equal(asked.tone, 'neutral', 'a question for the user is no failure');
  assert.equal(asked.resultLabel, 'The repository is large; confirm before creating a worktree.');
});

test('desktop activity treats only parseable output as JSON', () => {
  const log = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'bracket-log',
    name: 'unknown_tool',
    args: { q: 'x' },
    result: '[warn] retrying\n[info] done',
    completedAt: 1,
  });
  assert.equal(log.outputLanguage, '');
});

test('desktop activity surfaces the agent prompt', () => {
  const spawn = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'agent-prompt',
    name: 'agent',
    args: { type: 'spawn', agent: 'worker', prompt: 'Review the diff.' },
    completedAt: 1,
  });
  assert.equal(spawn.promptText, 'Review the diff.');
  assert.equal(spawn.hasDetails, true);
});

test('desktop activity shows a write that already carries a diff as the diff alone', () => {
  const write = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'write-diff',
    name: 'write',
    args: { file_path: 'src/a.ts', content: 'export const a = 1;\n' },
    uiDiff: 'diff --git a/src/a.ts b/src/a.ts\n@@\n+export const a = 1;',
    result: 'written',
    completedAt: 1,
  });
  assert.deepEqual(write.sections, []);
  assert.equal(write.diffPatch.includes('src/a.ts'), true);
});

test('desktop activity shows an edit in a batch its own file patch and counts', () => {
  // An edit landing in a batch can carry the whole batch's patch: its body
  // shows its own file, matched by relative or absolute path.
  const batchPatch = [
    'diff --git a/C:/tmp/out/outside-note.txt b/C:/tmp/out/outside-note.txt',
    'new file mode 100644',
    '--- /dev/null',
    '+++ b/C:/tmp/out/outside-note.txt',
    '@@ -0,0 +1,1 @@',
    '+Single line of text',
    'diff --git a/note.txt b/note.txt',
    'new file mode 100644',
    '--- /dev/null',
    '+++ b/note.txt',
    '@@ -0,0 +1,1 @@',
    '+First line',
  ].join('\n');
  const edit = (filePath) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: `edit-${filePath}`,
      name: 'edit',
      args: { file_path: filePath, old_string: '', new_string: 'x' },
      uiDiff: batchPatch,
      result: 'Created',
      completedAt: 1,
    });
  const outside = edit('C:\\tmp\\out\\outside-note.txt').diffPatch;
  assert.equal(outside.includes('outside-note.txt'), true);
  assert.equal(outside.includes('b/note.txt'), false);
  const note = edit('note.txt').diffPatch;
  assert.equal(note.startsWith('diff --git a/note.txt b/note.txt'), true);
  assert.equal(note.includes('outside-note.txt'), false);
  // No section for the target: the patch stays whole.
  assert.equal(edit('other.txt').diffPatch, batchPatch);
  // A change counts the lines its own diff adds and removes.
  assert.deepEqual(edit('note.txt').diffCounts, { additions: 1, deletions: 0 });
});

test('desktop activity picks a patch by exact path identity', () => {
  // Exact path identity: `x.ts` never keeps `nested/x.ts`, in either direction.
  const nested = ['x.ts', 'nested/x.ts']
    .map((name) => `diff --git a/${name} b/${name}\n--- a/${name}\n+++ b/${name}\n@@ -1 +1 @@\n-1\n+2`)
    .join('\n');
  const pick = (filePath, extra = {}) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: `twin-${filePath}`,
      name: 'edit',
      args: { file_path: filePath, old_string: '1', new_string: '2', ...extra },
      uiDiff: nested,
      result: 'ok',
      completedAt: 1,
    }).diffPatch;
  assert.equal(pick('x.ts').includes('nested/x.ts'), false);
  assert.equal(pick('x.ts').includes('a/x.ts'), true);
  assert.equal(pick('./nested\\x.ts').includes('a/x.ts'), false);
  assert.equal(pick('nested/x.ts').includes('nested/x.ts'), true);
  assert.equal(pick('C:\\repo\\x.ts', { cwd: 'C:\\repo' }).includes('nested/x.ts'), false);
  assert.equal(pick('C:/repo/nested/x.ts', { cwd: 'C:/repo' }).includes('a/x.ts'), false);
  // Relative `..`/`.` segments resolve without a root.
  assert.equal(pick('a/../x.ts').includes('nested/x.ts'), false);
  assert.equal(pick('a/../x.ts').includes('a/x.ts'), true);
  assert.equal(pick('nested/./sub/../x.ts').includes('a/x.ts'), false);
});

test('desktop activity matches Windows-style patch paths ignoring case and POSIX paths exactly', () => {
  const win = (name, filePath, cwd) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: `win-${filePath}`,
      name: 'edit',
      args: { file_path: filePath, old_string: '1', new_string: '2', cwd },
      uiDiff: [name, 'other.ts']
        .map((n) => `diff --git a/${n} b/${n}\n--- a/${n}\n+++ b/${n}\n@@ -1 +1 @@\n-1\n+2`)
        .join('\n'),
      result: 'ok',
      completedAt: 1,
    }).diffPatch;
  assert.equal(win('C:/Repo/X.ts', 'c:\\repo\\x.ts').includes('other.ts'), false);
  assert.equal(win('src/X.ts', 'SRC\\x.ts').includes('other.ts'), false);
  assert.equal(win('src/X.ts', 'SRC/x.ts', 'C:\\Repo').includes('other.ts'), false);
  // POSIX paths compare exactly, so differing case never merges.
  const posix = (filePath) => win('/Repo/x.ts', filePath);
  assert.equal(posix('/Repo/x.ts').includes('other.ts'), false);
  assert.equal(posix('/repo/x.ts').includes('other.ts'), true);
});

test('a clean empty command run shows its command alone; a failed one keeps what it printed', () => {
  const run = (rawResult, extra = {}) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: `shell-${rawResult}`,
      name: 'shell',
      args: { command: 'python make.py' },
      result: rawResult,
      rawResult,
      completedAt: 1,
      ...extra,
    });
  const clean = run('(no output)');
  assert.equal(clean.outputText, '');
  assert.equal(clean.command, 'python make.py');
  assert.equal(clean.hasDetails, true);
  const failed = run('[exit code: 2]\n(no output)', { isError: true });
  assert.equal(failed.tone, 'error');
  assert.notEqual(failed.outputNote, '');
});

const item = (name, args, result = 'ok', extra = {}) => ({
  kind: 'tool',
  id: name,
  name,
  args,
  result,
  completedAt: 1,
  ...extra,
});

test('desktop labels read a failed media job error and name media actions apart', () => {
  const failedJob = desktopToolActivityItemPresentation(
    item('media', { action: 'status', job: 'j' }, '{"ok":false,"job":"j","status":"failed","error":"quota"}')
  );
  assert.equal(failedJob.tone, 'error');
  assert.equal(failedJob.resultLabel, 'quota');
  assert.match(failedJob.outputText, /quota/);
  assert.equal(failedJob.title, 'Media status');
  assert.equal(
    desktopToolActivityItemPresentation(item('media', { action: 'cancel', job: 'j' })).title,
    'Media cancellation'
  );
});

test('desktop labels keep a batch read entry its own window', () => {
  const batch = desktopToolActivityItemPresentation(
    item('read', { file_path: [{ file_path: 'a.ts', offset: 10, limit: 2 }], limit: 5 }, 'x')
  );
  assert.equal(batch.subject, 'a.ts:10-11');
});

test('desktop labels keep the code_graph direction and the overview file', () => {
  const callers = desktopToolActivityItemPresentation(item('code_graph', { mode: 'callers', symbols: ['run'] }));
  assert.equal(callers.subject, 'Callers · run');
  const overview = desktopToolActivityItemPresentation(item('code_graph', { mode: 'overview', files: 'src/a.ts' }));
  assert.equal(overview.subject, 'src/a.ts');
  assert.equal(overview.title, 'Code structure');
  assert.equal(
    desktopToolActivityItemPresentation(item('code_graph', { mode: 'symbol_search', symbols: 'run' })).category,
    'Search'
  );
  for (const mode of ['name_search', 'definition']) {
    assert.equal(
      desktopToolActivityItemPresentation(item('code_graph', { mode, symbols: 'run' })).category,
      'Search',
      mode
    );
  }
  const outline = desktopToolActivityItemPresentation(item('code_graph', { mode: 'outline', files: 'src/a.ts' }));
  assert.equal(outline.title, 'Code structure');
  assert.equal(outline.subject, 'src/a.ts');
});

test('desktop group summaries use the canonical work-unit counts and categories', async () => {
  const { desktopToolActivitySummary } = await import('./transcript-tool-core.ts');
  assert.equal(desktopToolActivitySummary([item('read', { file_path: ['a.ts', 'b.ts', 'c.ts'] })]), 'Read 3 files');
  assert.equal(desktopToolActivitySummary([item('task', { action: 'cancel', task_id: 't' })]), 'Cancel task');
  assert.equal(desktopToolActivitySummary([item('code_graph', { mode: 'overview', files: 'a.ts' })]), 'Code structure');
  assert.equal(
    desktopToolActivitySummary([item('agent', { type: 'result', agent: 'worker', status: 'completed' })]),
    'Agent response'
  );
});

test('desktop group summaries count GitHub calls of any action as one unit each', async () => {
  const { desktopToolActivitySummary } = await import('./transcript-tool-core.ts');
  assert.equal(
    desktopToolActivitySummary([
      item('github', { action: 'pr.list', state: 'open' }),
      item('github', { action: 'pr.comments', number: 11 }),
      item('github', { action: 'pr.comments', number: 9 }),
      item('github', { action: 'pr.view', number: 7 }),
    ]),
    'GitHub ×4'
  );
});

test('desktop group summaries count Visualize and Browser calls of any action as one unit each', async () => {
  const { desktopToolActivitySummary } = await import('./transcript-tool-core.ts');
  assert.equal(
    desktopToolActivitySummary([
      item('visualize', { action: 'close' }),
      item('visualize', { action: 'open', input: { targets: ['a.html'] } }),
      item('visualize', { action: 'capture', input: { tab: 'v1' } }),
    ]),
    'Visualize ×3'
  );
  assert.equal(
    desktopToolActivitySummary([
      item('browser', { action: 'navigate', url: 'https://example.com' }),
      item('browser', { action: 'click', ref: 'e1' }),
    ]),
    'Browser 2 actions'
  );
  assert.equal(
    desktopToolActivitySummary([item('browser', { action: 'navigate', url: 'https://a.b' })]),
    'Browser action'
  );
});

test('desktop labels give Terminal its own category and action verbs', async () => {
  const { desktopToolActivityRowVerb } = await import('./transcript-tool-core.ts');
  const list = item('terminal', { action: 'list' });
  assert.equal(desktopToolActivityItemPresentation(list).category, 'Terminal');
  assert.equal(desktopToolActivityItemPresentation(list).title, 'Terminal tabs');
  assert.equal(desktopToolActivityRowVerb('terminal', { action: 'list' }), 'List tabs');
  assert.equal(desktopToolActivityRowVerb('terminal', { action: 'read', tab: 1 }), 'Read output');
});

test('desktop labels name a Visualize row by the tab title, never a raw label field', () => {
  // The call's `input` arrives unwrapped.
  const visualize = (input) => desktopToolActivityItemPresentation(item('visualize', { action: 'open', input }));
  const diagram = visualize({
    content: { kind: 'mermaid', source: 'graph TD', title: '주문 처리 흐름' },
    label: '주문 처리 흐름',
  });
  assert.equal(diagram.subject, 'Showed tab · 주문 처리 흐름');
  assert.deepEqual(diagram.fields, []);
  assert.equal(visualize({ content: { kind: 'chart', source: '{}', title: 'Orders' } }).subject, 'Showed tab · Orders');
  assert.equal(visualize({ content: { kind: 'mermaid', source: 'graph TD' } }).subject, 'Showed tab · Mermaid diagram');
  assert.equal(visualize({ targets: ['site/index.html'], label: 'Home' }).subject, 'Showed tab · Home');
  assert.deepEqual(visualize({ targets: ['site/index.html'], label: 'Home' }).fields, []);
  assert.equal(visualize({ targets: ['site/index.html'] }).subject, 'Showed tab · site/index.html');
});

test('desktop labels use public-schema subjects instead of first-field fallbacks', () => {
  assert.equal(
    desktopToolActivityItemPresentation(item('github', { action: 'issue.create', repo: 'owner/repo', title: 'Bug' }))
      .subject,
    'Create issue · owner/repo · Bug'
  );
  assert.equal(
    desktopToolActivityItemPresentation(item('git', { action: 'stage', change_ids: ['a', 'b'] })).subject,
    '2 changes'
  );
});

test('the tool activity expansion setting opens command rows as previews and Ctrl+O opens everything', async () => {
  const { setToolActivityExpansion, toggleToolActivityExpandAll } = await import('./tool-activity-expansion.ts');
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  const items = [
    {
      kind: 'tool',
      id: 'sh',
      name: 'shell',
      args: { command: 'npm test' },
      result: ['l1', 'l2', 'l3', 'l4', 'l5', 'l6', 'l7', 'l8'].join('\n'),
      completedAt: 2,
    },
    { kind: 'tool', id: 'rd', name: 'read', args: { path: 'a.txt' }, result: 'one\ntwo', completedAt: 2 },
  ];
  const rowOpen = () =>
    [...document.querySelectorAll('.tool-activity-item')].map((row) => row.getAttribute('data-open') === 'true');
  try {
    setToolActivityExpansion('commands');
    await act(async () => {
      dom.root.render(React.createElement(ToolActivityGroup, { disclosureScope: 'expansion', items }));
    });
    assert.equal(document.querySelector('.tool-activity-header').getAttribute('aria-expanded'), 'true');
    assert.deepEqual(rowOpen(), [true, false], 'only the command run opens');
    assert.equal(document.querySelector('.tool-activity-preview').getAttribute('data-clamped'), 'lines');
    assert.equal(document.querySelector('.tool-terminal-output').textContent, 'l1\nl2\nl3\nl4\nl5');
    const more = document.querySelector('.tool-activity-preview-more');
    assert.equal(more.textContent, '… +3 lines', 'the preview counts the lines it hides');
    await act(async () => more.click());
    assert.equal(document.querySelector('.tool-terminal-output').textContent.split('\n').length, 8);
    assert.equal(document.querySelector('.tool-activity-preview-more'), null);

    await act(async () => toggleToolActivityExpandAll());
    assert.deepEqual(rowOpen(), [true, true], 'Ctrl+O opens every call');
    await act(async () => document.querySelectorAll('.tool-activity-item-toggle')[1].click());
    assert.deepEqual(rowOpen(), [true, false], 'a call closes by hand');
    await act(async () => toggleToolActivityExpandAll());
    assert.deepEqual(rowOpen(), [true, false], 'Ctrl+O again returns to the saved setting');
    await act(async () => toggleToolActivityExpandAll());
    assert.deepEqual(rowOpen(), [true, true], 'a new Ctrl+O opens calls closed in an earlier one');
    await act(async () => toggleToolActivityExpandAll());

    await act(async () => setToolActivityExpansion('collapsed'));
    assert.equal(document.querySelector('.tool-activity-header').getAttribute('aria-expanded'), 'false');
  } finally {
    await act(async () => dom.root.unmount());
    setToolActivityExpansion('collapsed');
    dom.close();
  }
});

test('a height-clamped preview builds only a bounded part, still offers show more, and copies the full text', async () => {
  const { setToolActivityExpansion } = await import('./tool-activity-expansion.ts');
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  const copied = [];
  Object.defineProperty(dom.window.navigator, 'clipboard', {
    configurable: true,
    value: { writeText: async (value) => void copied.push(value) },
  });
  const result = Array.from({ length: 40 }, (_, index) => `- item ${index + 1} of the list`).join('\n');
  try {
    setToolActivityExpansion('all');
    await act(async () => {
      dom.root.render(
        React.createElement(ToolActivityGroup, {
          disclosureScope: 'bounded-preview',
          items: [
            {
              kind: 'tool',
              id: 'rd',
              name: 'edit',
              args: { path: 'a.ts', old_string: result, new_string: 'x' },
              result: 'ok',
              completedAt: 2,
            },
          ],
        })
      );
    });
    const preview = document.querySelector('.tool-activity-preview');
    assert.equal(preview.getAttribute('data-clamped'), 'height');
    assert.ok(preview.textContent.includes('item 1 of'), 'the head of the output renders');
    assert.ok(!preview.textContent.includes('item 40 of'), 'the tail is not built while collapsed');
    const more = document.querySelector('.tool-activity-preview-more');
    assert.ok(more, 'a truncated preview still offers show more without any DOM overflow');

    await act(async () => document.querySelector('.tool-activity-copy').click());
    assert.ok(copied[0].includes('item 40 of'), 'copy keeps the full text');

    await act(async () => more.click());
    assert.ok(document.querySelector('.tool-activity-item-body').textContent.includes('item 40 of'));
    assert.equal(document.querySelector('.tool-activity-preview-more'), null);
  } finally {
    await act(async () => dom.root.unmount());
    setToolActivityExpansion('collapsed');
    dom.close();
  }
});

test('a finished background task with nothing to read cannot open and shows its status and id', async () => {
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  try {
    const notice = [
      '<task-notification>',
      '<task-id>job_1790959235138_971b88</task-id>',
      '<status>completed</status>',
      '<exit-code>0</exit-code>',
      '<summary>Shell task completed (exit 0): sleep 1</summary>',
      '</task-notification>',
    ].join('\n');
    await act(async () => {
      dom.root.render(
        React.createElement(ToolActivityGroup, {
          disclosureScope: 'meta-only',
          items: [
            { kind: 'tool', id: 'sh', name: 'shell', args: { command: 'sleep 1' }, result: notice, completedAt: 1 },
          ],
        })
      );
    });
    await act(async () => {
      document
        .querySelector('.tool-activity-header')
        ?.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }));
    });
    const row = document.querySelector('.tool-activity-item');
    assert.ok(row, 'the group opened onto its row');
    assert.equal(row.querySelector('.tool-chevron'), null);
    assert.equal(row.querySelector('.tool-activity-item-toggle[aria-expanded]'), null);
    assert.equal(row.querySelector('.tool-activity-item-result')?.textContent, 'Completed · 971b88');
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('the live status token readout is its own span, hidden only while the pinned bot stands over the transcript', async (t) => {
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  const now = freezeClock(t);
  try {
    await act(async () => {
      dom.root.render(
        React.createElement(LiveActivity, {
          snapshot: { spinner: { active: true, startedAt: now - 119_000, mode: 'working', outputTokens: 5900 } },
        })
      );
    });
    const meta = document.querySelector('.live-activity-meta');
    const tokens = meta?.querySelector('.live-activity-tokens');
    assert.ok(tokens, 'the readout has its own span');
    assert.match(tokens.textContent, /^ · .*tokens$/);
    assert.match(meta.textContent, /^1m 59s · .*tokens$/, 'the same text as before');
    assert.equal(meta.textContent.replace(tokens.textContent, '').trim().length > 0, true, 'the clock stays');
    // The shipped stylesheet decides visibility: shown by default, hidden only under the pet flag.
    const { readFile } = await import('node:fs/promises');
    const style = document.createElement('style');
    style.textContent = await readFile(new URL('./desktop/14-live-activity.css', import.meta.url), 'utf8');
    document.head.append(style);
    const display = () => dom.window.getComputedStyle(tokens).display;
    assert.notEqual(display(), 'none');
    document.documentElement.setAttribute('data-pet-over-transcript', '');
    assert.equal(display(), 'none', 'hidden while the pinned bot stands over the transcript');
    document.documentElement.removeAttribute('data-pet-over-transcript');
    assert.notEqual(display(), 'none');
  } finally {
    document.documentElement.removeAttribute('data-pet-over-transcript');
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('the thinking spinner shows the runtime-resolved turn effort, falling back to the saved level', async (t) => {
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  const now = freezeClock(t);
  const thinkingText = async (snapshot) => {
    await act(async () => {
      dom.root.render(
        React.createElement(LiveActivity, {
          snapshot: { thinking: true, spinner: { active: true, startedAt: now, mode: 'thinking' }, ...snapshot },
        })
      );
    });
    return document.querySelector('.live-activity-meta')?.textContent || '';
  };
  try {
    const { writeCachedModelCatalog } = await import('./model-catalog-cache.ts');
    const { publishAutoEffort } = await import('./auto-effort-store.ts');
    const effortOptions = ['low', 'medium', 'high', 'xhigh', 'max'].map((value) => ({ value, label: value }));
    const option = (model, autoEffortCapable) => ({
      provider: 'alpha',
      model,
      display: model,
      effortOptions,
      fastCapable: false,
      ...(autoEffortCapable ? { autoEffortCapable: true } : {}),
    });
    writeCachedModelCatalog([option('capable', true), option('plain', false)]);
    const setAuto = (enabled) =>
      act(async () => publishAutoEffort({ autoEffort: { installed: true, enabled, supported: true } }));
    const capable = { provider: 'alpha', model: 'capable' };
    const plain = { provider: 'alpha', model: 'plain' };

    // Auto off: the resolved effort, else the saved level — spelled like the model chip.
    await setAuto(false);
    assert.match(
      await thinkingText({ ...capable, effort: 'high', effortAuto: false, turnEffort: 'medium' }),
      /Thinking \(Medium\)/
    );
    assert.match(
      await thinkingText({ ...capable, effort: 'high', effortAuto: false, turnEffort: 'low' }),
      /Thinking \(Low\)/,
      're-judged step'
    );
    assert.match(
      await thinkingText({ ...capable, effort: 'high', effortAuto: false, turnEffort: null }),
      /Thinking \(High\)/
    );
    assert.match(await thinkingText({ effort: 'xhigh', effortAuto: false }), /Thinking \(XHigh\)/);

    // Auto on (`effortAuto: true`) + capable + installed judge: no saved-level stand-in before the turn effort resolves.
    await setAuto(true);
    assert.match(
      await thinkingText({ ...capable, effort: 'high', effortAuto: true, turnEffort: 'medium' }),
      /Thinking \(Medium\)/
    );
    assert.match(await thinkingText({ ...capable, effort: 'high', effortAuto: true, turnEffort: null }), /Thinking$/);
    assert.match(await thinkingText({ ...capable, effort: 'high', effortAuto: true }), /Thinking$/);
    // A saved max/ultra does not disable Auto: no stand-in either.
    assert.match(await thinkingText({ ...capable, effort: 'max', effortAuto: true }), /Thinking$/);
    // Explicit manual choice (`effortAuto: false`) keeps the saved level even while the old switch is on.
    assert.match(await thinkingText({ ...capable, effort: 'high', effortAuto: false }), /Thinking \(High\)/);
    // Auto on but the model is not capable: the saved level stands.
    assert.match(await thinkingText({ ...plain, effort: 'high', effortAuto: true }), /Thinking \(High\)/);
    await setAuto(false);
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('the spinner byline is translated on the desktop', async (t) => {
  const { initUiLanguage, setUiLanguagePreference } = await import('./i18n.ts');
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  const now = freezeClock(t);
  setUiLanguagePreference('ko');
  await initUiLanguage();
  const bylineFor = async (snapshot) => {
    await act(async () => {
      dom.root.render(
        React.createElement(LiveActivity, {
          snapshot: {
            spinner: { active: true, startedAt: now, mode: 'thinking', outputTokens: 340 },
            ...snapshot,
          },
        })
      );
    });
    return document.querySelector('.live-activity-meta')?.textContent || '';
  };
  try {
    const live = await bylineFor({ thinking: true, effort: 'high', turnEffort: 'medium' });
    assert.match(live, /토큰 340개/);
    assert.match(live, /생각 중\(Medium\)/);
    assert.doesNotMatch(live, /tokens|thinking/);
    assert.match(await bylineFor({ thinking: true }), /생각 중$/);
    assert.match(
      await bylineFor({
        thinking: false,
        spinner: { active: true, startedAt: now, thinkingAccumulatedMs: 5000 },
      }),
      /5초 동안 생각함/
    );
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
    setUiLanguagePreference('en');
    await initUiLanguage();
  }
});

const createdPatch =
  'diff --git a/src/new.ts b/src/new.ts\nnew file mode 100644\n--- /dev/null\n+++ b/src/new.ts\n@@ -0,0 +1,1 @@\n+x';
const editedPatch = 'diff --git a/src/a.ts b/src/a.ts\n--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1,1 +1,1 @@\n-a\n+b';
const deletedPatch =
  'diff --git a/src/old.ts b/src/old.ts\ndeleted file mode 100644\n--- a/src/old.ts\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-x';

test('a change opens the session diff on the file its own diff names', async () => {
  const { diffTargetPath } = await import('./transcript-tool-model.ts');
  assert.equal(diffTargetPath(editedPatch), 'src/a.ts');
  assert.equal(diffTargetPath(createdPatch), 'src/new.ts');
  assert.equal(diffTargetPath(deletedPatch), 'src/old.ts');
});

test('a file change row keeps one verb, the change its call names, running, finished, failed and stopped', () => {
  const row = (name, args, extra) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: `${name}-${Object.keys(extra).join('')}`,
      name,
      args,
      ...extra,
    });
  const states = (name, args, diff) =>
    [
      { startedAt: 1 },
      { uiDiff: diff, result: 'ok', completedAt: 1 },
      { result: 'Error: no match', isError: true, completedAt: 1 },
      { result: 'Cancelled', isError: true, completedAt: 1 },
    ].map((extra) => row(name, args, extra));
  const editArgs = { file_path: 'src/a.ts', old_string: 'a', new_string: 'b' };
  const addArgs = { patch: '*** Begin Patch\n*** Add File: src/new.ts\n+x\n*** End Patch' };
  const deleteArgs = { patch: '*** Begin Patch\n*** Delete File: src/old.ts\n*** End Patch' };
  for (const [name, args, diff, verb] of [
    ['edit', editArgs, editedPatch, 'Edit file'],
    // The diff arrives with the result: a new file it reveals does not retitle the row.
    ['edit', { ...editArgs, file_path: 'src/new.ts' }, createdPatch, 'Edit file'],
    ['write', { file_path: 'src/new.ts', content: 'x' }, createdPatch, 'Edit file'],
    ['apply_patch', addArgs, createdPatch, 'Create file'],
    ['apply_patch', deleteArgs, deletedPatch, 'Delete file'],
    ['apply_patch', { ...addArgs, dry_run: true }, '', 'Check patch'],
  ]) {
    const rows = states(name, args, diff);
    assert.deepEqual(
      rows.map((shown) => shown.verb),
      [verb, verb, verb, verb],
      `${name} ${JSON.stringify(args)}`
    );
    // How it ended rides beside the verb: the tone, and a stop says so.
    assert.deepEqual(
      rows.map((shown) => shown.tone),
      ['neutral', 'neutral', 'error', 'warning']
    );
    assert.equal(rows[3].resultLabel, 'Stopped');
    // A failed change claims no lines.
    assert.equal(rows[2].diffCounts, null);
  }
});

test('the group line says when a command failed, and a stop is not a failure', async () => {
  const { desktopToolActivitySummary } = await import('./transcript-tool-core.ts');
  const shell = (id, result, extra = {}) => ({
    kind: 'tool',
    id,
    name: 'shell',
    args: { command: id },
    result,
    completedAt: 1,
    ...extra,
  });
  assert.equal(
    desktopToolActivitySummary([shell('a', '[exit code: 2]\nboom', { isError: true, exitErrorCount: 1 })]),
    'Run 1 command failed'
  );
  assert.equal(
    desktopToolActivitySummary([
      shell('a', 'ok'),
      shell('b', '[exit code: 2]\nboom', { isError: true, exitErrorCount: 1 }),
    ]),
    'Run 2 commands, 1 failed'
  );
  assert.equal(
    desktopToolActivitySummary([shell('a', 'ok'), shell('b', 'cancelled', { isError: true })]),
    'Run 1 command, 1 stopped'
  );
  const unconfirmed =
    '[status: outcome-unknown]\nNo result was saved before the restart. Changes may already have taken effect.';
  assert.equal(
    desktopToolActivitySummary([shell('a', 'ok'), shell('b', unconfirmed, { isError: true })], true),
    'Ran 1 command, Interrupted'
  );
  assert.equal(
    desktopToolActivitySummary(
      [
        shell('a', unconfirmed, { isError: true }),
        shell('b', unconfirmed, { isError: true }),
        shell('c', 'cancelled', { isError: true }),
      ],
      true
    ),
    'Run 3 commands: 1 stopped, Interrupted ×2'
  );
  // Still running: nothing has failed yet.
  assert.equal(
    desktopToolActivitySummary([{ kind: 'tool', id: 'r', name: 'shell', args: { command: 'r' }, startedAt: 1 }]),
    'Run 1 command'
  );
});

test('a recovered unconfirmed call is identified before its collapsed group is opened, in English and Korean', async () => {
  const { initUiLanguage, setUiLanguagePreference } = await import('./i18n.ts');
  const { setToolActivityExpansion } = await import('./tool-activity-expansion.ts');
  const missing = 'No result was saved before the restart. Changes may already have taken effect.';
  const recoveredItem = rowOf({
    type: 'toolCall',
    id: 'call:recovered',
    name: 'shell',
    input: { command: 'echo once >> a.txt' },
    run: {
      callId: 'recovered',
      result: `[status: outcome-unknown]\n${missing}`,
      isError: true,
      count: 1,
      completedCount: 1,
    },
    meta: { status: 'failed', at: 1000 },
  });
  const mixedItems = mergeToolRows([
    rowOf({
      type: 'toolCall',
      id: 'call:ok',
      name: 'shell',
      input: { command: 'echo ok' },
      run: { callId: 'ok', result: 'ok', count: 1, completedCount: 1 },
      meta: { status: 'completed', at: 900 },
    }),
    recoveredItem,
  ]);
  for (const [language, title, mixedTitle, outcome] of [
    ['en', 'Run 1 command: Interrupted', 'Ran 1 command, Interrupted', 'Interrupted'],
    ['ko', '커맨드 1회 실행: 중단됨', '커맨드 1회 실행, 중단됨', '중단됨'],
  ]) {
    const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
    try {
      setToolActivityExpansion('collapsed');
      setUiLanguagePreference(language);
      await initUiLanguage();
      await act(async () => {
        dom.root.render(
          React.createElement(ToolActivityGroup, {
            disclosureScope: `recovered-${language}`,
            items: [recoveredItem],
          })
        );
      });
      const header = document.querySelector('.tool-activity-header');
      assert.equal(header?.getAttribute('aria-expanded'), 'false');
      assert.equal(document.querySelector('.tool-activity-title')?.textContent, title);
      assert.equal(document.querySelector('.tool-activity-item'), null);
      await act(async () => header.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true })));
      assert.equal(document.querySelector('.tool-activity-item-result')?.textContent, outcome);
      assert.ok(document.querySelector('.tool-activity-item')?.classList.contains('warning'));
      await act(async () => {
        document
          .querySelector('.tool-activity-item-toggle')
          ?.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }));
      });
      assert.ok(document.querySelector('.tool-activity-item')?.textContent.includes(missing));
      assert.ok(!document.querySelector('.tool-activity-item')?.textContent.includes('[status: outcome-unknown]'));
      await act(async () => {
        dom.root.render(
          React.createElement(ToolActivityGroup, {
            disclosureScope: `recovered-mixed-${language}`,
            items: mixedItems,
          })
        );
      });
      assert.equal(document.querySelector('.tool-activity-header')?.getAttribute('aria-expanded'), 'false');
      assert.equal(document.querySelector('.tool-activity-title')?.textContent, mixedTitle);
    } finally {
      await act(async () => dom.root.unmount());
      setUiLanguagePreference('en');
      await initUiLanguage();
      dom.close();
    }
  }
});

test('running, failed, stopped and other rows keep their states; read, search, web and agent rows stay one-liners', () => {
  const row = (name, args, extra) =>
    desktopToolActivityItemPresentation({ kind: 'tool', id: name, name, args, ...extra });
  const running = row('shell', { command: 'npm test' }, { startedAt: Date.now() });
  assert.equal(running.pending, true);
  assert.equal(running.outputText, '');
  const failed = row(
    'shell',
    { command: 'false' },
    { result: '[exit code: 1]\nnope', isError: true, exitErrorCount: 1, completedAt: 1 }
  );
  assert.equal(failed.tone, 'error');
  assert.match(failed.outputText, /nope/);
  const stopped = row('shell', { command: 'sleep 9' }, { result: 'cancelled', completedAt: 1 });
  assert.equal(stopped.tone, 'warning');
  assert.equal(stopped.resultLabel, 'Stopped');
  assert.equal(stopped.outputText, '');
  const missing = 'No result was saved before the restart. Changes may already have taken effect.';
  const recovered = row(
    'shell',
    { command: 'echo once >> a.txt' },
    {
      result: `[status: outcome-unknown]\n${missing}`,
      completedAt: 1,
      isError: true,
    }
  );
  assert.equal(recovered.resultLabel, 'Interrupted');
  assert.equal(recovered.outputText, missing);
  assert.equal(recovered.tone, 'warning');
  for (const [name, args, verb] of [
    ['read', { file_path: 'src/a.ts' }, 'Read file'],
    ['grep', { pattern: 'TODO' }, 'Search code'],
    ['web_search', { query: 'mixdog' }, 'Search web'],
    ['agent', { prompt: 'Review', description: 'Reviewer' }, 'Agent'],
  ]) {
    const done = row(name, args, { result: 'ok', completedAt: 1 });
    assert.equal(done.verb, verb, name);
    assert.equal(done.diffCounts, null, name);
  }
});

test('a group counts its settled changes while another call still runs', async (t) => {
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  const now = freezeClock(t);
  try {
    const items = [
      {
        kind: 'tool',
        id: 'e1',
        name: 'edit',
        args: { file_path: 'src/a.ts', old_string: 'a', new_string: 'b' },
        uiDiff: editedPatch,
        result: 'ok',
        completedAt: 1,
      },
      {
        kind: 'tool',
        id: 'e2',
        name: 'edit',
        args: { file_path: 'src/b.ts', old_string: 'a', new_string: 'b' },
        startedAt: now,
      },
      { kind: 'tool', id: 'r1', name: 'shell', args: { command: 'npm test' }, startedAt: now },
    ];
    await act(async () => {
      dom.root.render(React.createElement(ToolActivityGroup, { disclosureScope: 'pending-counts', items }));
    });
    const header = document.querySelector('.tool-activity-header');
    assert.equal(header.querySelector('.tool-diff-counts')?.textContent, '+1−1');
    // The running readout stays its own part of the line.
    assert.ok(header.querySelector('[role="status"]'));
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('an edit row opens in place under its path line; the path opens its recorded turn in the side diff pane', async () => {
  const { TurnChangesContext, ToolTurnProvider } = await import('./TurnChangesCard.tsx');
  const { sessionDiffTurnTarget } = await import('./session-diff-focus.ts');
  const items = [
    {
      kind: 'tool',
      id: 'e1',
      name: 'edit',
      args: { file_path: 'src/a.ts', old_string: 'a', new_string: 'b' },
      cwd: 'C:/repo/packages/app',
      uiDiff: editedPatch,
      result: 'ok',
      completedAt: 1,
    },
  ];
  const visualized = ['C:/repo/docs/chart.html'];
  // A pane and a recorded turn; a pane while the turn still runs; no pane.
  for (const [withPane, checkpointId] of [
    [true, 'cp-1'],
    [true, ''],
    [false, 'cp-1'],
  ]) {
    const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
    let opened = 0;
    const linked = withPane && Boolean(checkpointId);
    try {
      const group = React.createElement(
        ToolTurnProvider,
        { checkpointId, boundary: checkpointId && 'd1', visualized },
        React.createElement(ToolActivityGroup, { disclosureScope: `pane-${withPane}-${checkpointId}`, items })
      );
      await act(async () => {
        dom.root.render(
          withPane
            ? React.createElement(
                TurnChangesContext.Provider,
                { value: { sessionId: 's1', busy: false, turnRunning: false, onOpenSessionDiff: () => (opened += 1) } },
                group
              )
            : group
        );
      });
      await act(async () => document.querySelector('.tool-activity-header').click());
      const article = document.querySelector('.tool-activity-item');
      assert.equal(article.querySelector('.tool-activity-item-header').textContent.includes('+1−1'), true);
      await act(async () => article.querySelector('.tool-activity-item-toggle').click());
      assert.equal(article.dataset.open, 'true');
      const path = article.querySelector('.tool-diff-path');
      assert.equal(path.textContent, 'src/a.ts');
      assert.ok(path.querySelector('.tool-detail-copy'));
      assert.ok(article.querySelector('.tool-diff-frame .code-diff'));
      // The diff of the row's own file draws no second caption.
      assert.equal(article.querySelector('.diff-file > header'), null);
      if (linked) {
        await act(async () => article.querySelector('.tool-diff-path-link').click());
        assert.equal(opened, 1);
        const target = sessionDiffTurnTarget('s1');
        assert.equal(target.checkpointId, 'cp-1', 'the turn that made the edit, not the Changes source');
        assert.equal(target.boundary, 'd1', 'read as the turn’s card reads it');
        assert.equal(target.path, 'src/a.ts');
        assert.equal(target.cwd, 'C:/repo/packages/app', 'the diff’s path is under the call’s folder');
        assert.equal(target.visualized, visualized, 'the list is the one the turn’s card opens');
      } else {
        assert.equal(article.querySelector('.tool-diff-path-link'), null);
        assert.ok(article.querySelector('.tool-diff-path-text'));
      }
    } finally {
      await act(async () => dom.root.unmount());
      dom.close();
    }
  }
});

test('toolRowRevision changes when output or diff text changes at the same length', async () => {
  const { toolRowRevision } = await import('./transcript-tool-core.ts');
  const row = (result, uiDiff) => ({ kind: 'tool', id: 'r', name: 'shell', result, uiDiff });
  assert.notEqual(toolRowRevision(row('aaaa', 'x')), toolRowRevision(row('aaab', 'x')));
  assert.notEqual(toolRowRevision(row('aaaa', 'x')), toolRowRevision(row('aaaa', 'y')));
  assert.equal(toolRowRevision(row('aaaa', 'x')), toolRowRevision(row('aaaa', 'x')));
});

test('a tool body draws rendered at once once the renderer is warm, never raw text first', async () => {
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  const hadFrame = Object.getOwnPropertyDescriptor(globalThis, 'requestAnimationFrame');
  globalThis.requestAnimationFrame = (callback) => setTimeout(() => callback(Date.now()), 0);
  try {
    const { ToolActivityRichBody, warmToolMarkdownBody } = await import('./transcript-tool-ui.tsx');
    await warmToolMarkdownBody();
    // One synchronous commit: a lazily loaded body would show its raw fallback here.
    act(() => {
      dom.root.render(
        React.createElement(ToolActivityRichBody, { text: 'Plain answer.', fallbackClassName: 'raw-fallback' })
      );
    });
    assert.equal(document.querySelector('.tool-activity-markdown')?.nodeName, 'DIV');
    assert.equal(document.querySelector('.raw-fallback'), null);
  } finally {
    if (hadFrame) Object.defineProperty(globalThis, 'requestAnimationFrame', hadFrame);
    else delete globalThis.requestAnimationFrame;
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('a group header keeps the present form while any call runs and reads past tense once settled', async () => {
  const { desktopToolActivitySummary } = await import('./transcript-tool-core.ts');
  const call = (id, name, args, extra = {}) => ({ kind: 'tool', id, name, args, ...extra });
  const done = { result: 'ok', completedAt: 1 };
  const calls = [
    call('r', 'read', { file_path: 'a.ts' }, done),
    call('g', 'grep', { pattern: 'x' }, done),
    call('s1', 'shell', { command: 'a' }, done),
    call('s2', 'shell', { command: 'b' }, done),
    call('e', 'edit', { file_path: 'a.ts', old_string: 'a', new_string: 'b' }, done),
  ];
  assert.equal(desktopToolActivitySummary(calls), 'Read file, Search code, Run 2 commands, Edit 1 file');
  assert.equal(desktopToolActivitySummary(calls, true), 'Read file, Searched code, Ran 2 commands, Edited 1 file');

  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  try {
    const title = async (items) => {
      await act(async () => {
        dom.root.render(React.createElement(ToolActivityGroup, { disclosureScope: 'tense', items }));
      });
      return document.querySelector('.tool-activity-title')?.textContent?.trim();
    };
    const running = call('s2', 'shell', { command: 'b' }, { startedAt: 1 });
    assert.equal(await title([calls[2], running]), 'Run 2 commands');
    assert.equal(await title([calls[2], calls[3]]), 'Ran 2 commands');
    const background = call(
      'bg',
      'shell',
      { command: 'serve' },
      { result: 'background task\nstatus: running\ntask_id: job_1', completedAt: 1 }
    );
    assert.equal(await title([background]), 'Run 1 command');
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('a restored turn that took three queued completions summarizes three of them, not one agent response', async () => {
  const { rowsOf, mergeToolRows } = await import('../../../../packages/protocol-client/src/rows.ts');
  const { desktopToolActivitySummary } = await import('./transcript-tool-core.ts');
  const envelope = (id, status, summary, result = '') =>
    [
      '<task-notification>',
      `<task-id>${id}</task-id>`,
      `<status>${status}</status>`,
      `<summary>${summary}</summary>`,
      ...(result ? ['<result>', result, '</result>'] : []),
      '</task-notification>',
    ].join('\n');
  const item = (envelopes) => ({
    type: 'userMessage',
    id: 'u1',
    content: [{ type: 'text', text: envelopes.join('\n') }],
    details: { source: 'task-notification', consumedExecutionIds: envelopes.map((_, at) => `t${at}`) },
    meta: { at: 5, ext: { execution: { id: 't0', surface: 'agent', status: 'completed' } } },
  });
  const ok = envelope('t0', 'completed', 'Agent "rev" completed', 'all done');
  const bad = envelope('t1', 'failed', 'Agent "fix" failed: boom');
  const shell = envelope('t2', 'completed', 'Shell task completed (exit 0): npm test');
  assert.equal(
    desktopToolActivitySummary(mergeToolRows(rowsOf(item([ok, bad, shell]))), true),
    'Agent response, Agent failures, Ran 1 command'
  );
  // Two responses of one kind are counted as two, as the live card's aggregate counts them.
  const second = envelope('t1', 'completed', 'Agent "doc" completed', 'also done');
  assert.equal(desktopToolActivitySummary(mergeToolRows(rowsOf(item([ok, second]))), true), 'Agent responses ×2');
});

test("a restored turn whose core row carries its completions is cut by them even when a result quotes the next task's envelope", async () => {
  const { rowsOf, mergeToolRows } = await import('../../../../packages/protocol-client/src/rows.ts');
  const { desktopToolActivitySummary } = await import('./transcript-tool-core.ts');
  const envelope = (id, status, summary, result = '') =>
    [
      '<task-notification>',
      `<task-id>${id}</task-id>`,
      `<status>${status}</status>`,
      `<summary>${summary}</summary>`,
      ...(result ? ['<result>', result, '</result>'] : []),
      '</task-notification>',
    ].join('\n');
  const bad = envelope('t1', 'failed', 'Agent "fix" failed: boom');
  // The first result quotes the envelope of the very next completion: the text alone cannot tell it from the real one.
  const ok = envelope('t0', 'completed', 'Agent "rev" completed', `see\n${bad}`);
  const shell = envelope('t2', 'completed', 'Shell task completed (exit 0): npm test');
  const envelopes = [ok, bad, shell];
  const content = envelopes.join('\n');
  const surfaces = ['agent', 'agent', 'shell'];
  const statuses = ['completed', 'failed', 'completed'];
  let at = 0;
  const completions = envelopes.map((text, index) => {
    const entry = {
      executionId: `t${index}`,
      surface: surfaces[index],
      status: statuses[index],
      start: at,
      end: at + text.length,
    };
    at = entry.end + 1;
    return entry;
  });
  const item = (details) => ({
    type: 'userMessage',
    id: 'u1',
    content: [{ type: 'text', text: content }],
    details: { source: 'task-notification', ...details },
    meta: { at: 5, ext: { execution: { id: 't0', surface: 'agent', status: 'completed' } } },
  });
  const rows = rowsOf(item({ consumedExecutionIds: ['t0', 't1', 't2'], completions }));
  assert.equal(rows.length, 3, 'one card per completion');
  assert.equal(desktopToolActivitySummary(mergeToolRows(rows), true), 'Agent response, Agent failures, Ran 1 command');
  // The same row without the data is cut at the quoted envelope: the first card ends early and the quoted one stands as t1's.
  const old = rowsOf(item({ consumedExecutionIds: ['t0', 't1', 't2'] }));
  assert.notDeepEqual(old, rows);
});

test('an agent response card the core extended with later responses counts every response in the summary', async () => {
  const { rowsOf, mergeToolRows } = await import('../../../../packages/protocol-client/src/rows.ts');
  const { desktopToolActivitySummary } = await import('./transcript-tool-core.ts');
  const card = {
    type: 'toolCall',
    id: 'c1',
    name: 'agent',
    input: { type: 'result', status: 'completed', task_id: 't1', surface: 'agent' },
    meta: { at: 5, status: 'completed' },
    run: { result: '1. agent\none\n\n2. agent\ntwo\n\n3. agent\nthree', count: 3, completedCount: 3 },
  };
  const shell = { ...card, id: 'c2', name: 'shell', input: { command: 'npm test' }, run: { result: 'ok' } };
  assert.equal(desktopToolActivitySummary(mergeToolRows(rowsOf(card)), true), 'Agent responses ×3');
  assert.equal(
    desktopToolActivitySummary(mergeToolRows([...rowsOf(card), ...rowsOf(shell)]), true),
    'Agent responses ×3, Ran 1 command'
  );
});

test('the card append_to_tail writes after a third response counts three in the summary', async () => {
  const { rowsOf, mergeToolRows } = await import('../../../../packages/protocol-client/src/rows.ts');
  const { desktopToolActivitySummary } = await import('./transcript-tool-core.ts');
  // transcript_response.rs append_to_tail: the first response's card, patched with args, the last result, the numbered raw text of
  // every entry, count/completedCount = entries, and the agentResponse* fields (typed ones on the run, the rest on meta.ext).
  const entries = ['t1', 't2', 't3'].map((key, at) => ({
    key,
    raw: `body ${at + 1}`,
    result: `body ${at + 1}`,
    hasBody: true,
    isError: false,
  }));
  const card = {
    type: 'toolCall',
    id: 'r1',
    name: 'agent',
    input: { type: 'result', status: 'completed', task_id: 't3', surface: 'agent' },
    meta: {
      at: 9,
      status: 'completed',
      ext: {
        agentDirection: 'inbound',
        agentResponseKey: 't1',
        agentResponseKeys: ['t1', 't2', 't3'],
        agentResponseHasBody: true,
        agentResponseAggregate: true,
        agentResponseEntries: entries,
      },
    },
    run: {
      result: 'body 3',
      rawResult: entries.map((entry, at) => `${at + 1}. agent\n${entry.raw}`).join('\n\n'),
      isError: false,
      startedAt: 1,
      completedAt: 9,
      count: 3,
      completedCount: 3,
    },
  };
  const rows = rowsOf(card);
  assert.equal(rows.length, 1);
  assert.equal(rows[0].count, 3);
  assert.equal(desktopToolActivitySummary(mergeToolRows(rows), true), 'Agent responses ×3');
});

test('optimistic user submission mounts Thinking row and pending UserMessage avoids data-turn-end flicker', async () => {
  const { rowSteps } = await import('./TranscriptList.tsx');
  const settled = projectSettledTranscriptRows({
    sessionKey: 's',
    items: [],
    turnKeys: [],
    failedTurns: new Set(),
  });
  const pendingUser = { id: 'p1', kind: 'user', text: 'hello', pending: true };
  const liveRows = appendLiveTranscriptRows({
    sessionKey: 's',
    settled,
    pendingItems: [pendingUser],
    thinking: false,
  });
  assert.deepEqual(
    liveRows.map((row) => row._tag),
    ['UserMessage', 'Thinking'],
    'optimistic submission mounts Thinking immediately'
  );
  const painted = {
    paintedAbove: (i) => i - 1,
    paintedBelow: (i) => (i + 1 < liveRows.length ? i + 1 : -1),
    nodeAt: () => 'content',
  };
  assert.equal(rowSteps(liveRows[0], 0, liveRows, 'content', painted).turnEnd, false);
  // Even standalone before Thinking mounts, a pending UserMessage never claims data-turn-end.
  const lone = [liveRows[0]];
  assert.equal(
    rowSteps(lone[0], 0, lone, 'content', { paintedAbove: () => -1, paintedBelow: () => -1, nodeAt: () => 'content' })
      .turnEnd,
    false
  );
});

test('ToolActivityRichBody keeps raw pre visible while an async parse is pending', async () => {
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  const { SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS } = await import('./markdown-worker-client');
  const { ToolActivityRichBody, warmToolMarkdownBody } = await import('./transcript-tool-ui.tsx');
  try {
    await warmToolMarkdownBody();
    const longMarkdown = `## Large Tool Result\n\n${'item '.repeat(SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS / 2)}`;
    // Inspect the synchronous commit before the async parse resolves:
    // must keep raw <pre> visible rather than flashing an empty pending marker.
    act(() => {
      dom.root.render(
        React.createElement(ToolActivityRichBody, { text: longMarkdown, fallbackClassName: 'raw-fallback' })
      );
    });
    assert.ok(document.querySelector('pre.raw-fallback'), 'keeps raw pre visible while async parse is in flight');
    assert.ok(document.querySelector('[data-transcript-pending]'), 'marks rich parse pending');

    // However long the parse takes: each turn lets it land and flushes what it renders.
    while (document.querySelector('[data-transcript-pending]')) {
      await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
    }
    assert.equal(document.querySelector('pre.raw-fallback'), null, 'replaces fallback once rich AST lands');
    assert.equal(document.querySelector('h2')?.textContent, 'Large Tool Result');
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('previewOutputLines clamps cleanly on line 6 and growing markdown tool output stays rich past 20,000 chars', async () => {
  const { previewOutputLines } = await import('./transcript-tool-preview.ts');
  const { setToolActivityExpansion } = await import('./tool-activity-expansion.ts');
  assert.deepEqual(previewOutputLines('l1\nl2\nl3\nl4\nl5'), { text: 'l1\nl2\nl3\nl4\nl5', hidden: 0 });
  assert.deepEqual(previewOutputLines('l1\nl2\nl3\nl4\nl5\n'), { text: 'l1\nl2\nl3\nl4\nl5\n', hidden: 0 });
  assert.deepEqual(previewOutputLines('l1\nl2\nl3\nl4\nl5\nl6'), { text: 'l1\nl2\nl3\nl4\nl5', hidden: 1 });
  assert.deepEqual(previewOutputLines('l1\nl2\nl3\nl4\nl5\nl6\nl7'), { text: 'l1\nl2\nl3\nl4\nl5', hidden: 2 });

  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  try {
    setToolActivityExpansion('all');
    const shortMd = '# Report\n\n- first item\n- second item';
    const longMd = `${shortMd}\n\n${'detail line '.repeat(2_000)}`;
    assert.ok(longMd.length > 20_000);
    await act(async () => {
      dom.root.render(
        React.createElement(ToolActivityGroup, {
          disclosureScope: 'stable-rich-preview',
          items: [
            { kind: 'tool', id: 'fetch-1', name: 'web_fetch', args: { url: 'https://example.com' }, result: shortMd },
          ],
        })
      );
    });
    assert.equal(document.querySelector('.tool-activity-preview')?.getAttribute('data-clamped'), 'height');
    assert.ok(document.querySelector('.tool-activity-markdown'), 'renders markdown output richly');

    await act(async () => {
      dom.root.render(
        React.createElement(ToolActivityGroup, {
          disclosureScope: 'stable-rich-preview',
          items: [
            { kind: 'tool', id: 'fetch-1', name: 'web_fetch', args: { url: 'https://example.com' }, result: longMd },
          ],
        })
      );
    });
    assert.equal(
      document.querySelector('.tool-activity-preview')?.getAttribute('data-clamped'),
      'height',
      'keeps height-clamped preview mode past 20,000 chars'
    );
    assert.ok(
      document.querySelector('.tool-activity-markdown'),
      'keeps rich markdown mounted instead of flipping back to plain pre past 20,000 chars'
    );

    // Virtual-row unmount + fresh remount with the >20,000-char result must resolve identically.
    await act(async () => {
      dom.root.render(null);
    });
    await act(async () => {
      dom.root.render(
        React.createElement(ToolActivityGroup, {
          disclosureScope: 'stable-rich-preview-remount',
          items: [
            { kind: 'tool', id: 'fetch-1', name: 'web_fetch', args: { url: 'https://example.com' }, result: longMd },
          ],
        })
      );
    });
    assert.equal(
      document.querySelector('.tool-activity-preview')?.getAttribute('data-clamped'),
      'height',
      'fresh mount past 20,000 chars resolves to the same height-clamped preview mode'
    );
    assert.ok(
      document.querySelector('.tool-activity-markdown'),
      'fresh mount past 20,000 chars renders rich markdown identically to the streamed mount'
    );
  } finally {
    await act(async () => dom.root.unmount());
    setToolActivityExpansion('collapsed');
    dom.close();
  }
});

test('tool preview matches between incremental streaming (plain -> markdown) and fresh mount on identical text', async () => {
  const { setToolActivityExpansion } = await import('./tool-activity-expansion.ts');
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  try {
    setToolActivityExpansion('all');
    const initial = 'Report';
    const final = 'Report\n\n## Findings\n\n- item one';

    // Incremental stream: plain text arrives first, then a markdown heading appends.
    await act(async () => {
      dom.root.render(
        React.createElement(ToolActivityGroup, {
          disclosureScope: 'incremental-to-rich',
          items: [
            { kind: 'tool', id: 'fetch-inc', name: 'web_fetch', args: { url: 'https://example.com' }, result: initial },
          ],
        })
      );
    });
    assert.equal(document.querySelector('.tool-activity-preview')?.getAttribute('data-clamped'), 'lines');
    assert.equal(document.querySelector('.tool-activity-markdown'), null);

    await act(async () => {
      dom.root.render(
        React.createElement(ToolActivityGroup, {
          disclosureScope: 'incremental-to-rich',
          items: [
            { kind: 'tool', id: 'fetch-inc', name: 'web_fetch', args: { url: 'https://example.com' }, result: final },
          ],
        })
      );
    });
    const incrementalClamped = document.querySelector('.tool-activity-preview')?.getAttribute('data-clamped');
    const incrementalRich = Boolean(document.querySelector('.tool-activity-markdown'));
    assert.equal(incrementalClamped, 'height', 'incremental stream upgrades to height preview once heading arrives');
    assert.equal(incrementalRich, true, 'incremental stream renders markdown richly once heading arrives');

    // Virtual-row unmount + fresh remount with the identical final text must match exactly.
    await act(async () => {
      dom.root.render(null);
    });
    await act(async () => {
      dom.root.render(
        React.createElement(ToolActivityGroup, {
          disclosureScope: 'incremental-to-rich-remount',
          items: [
            { kind: 'tool', id: 'fetch-inc', name: 'web_fetch', args: { url: 'https://example.com' }, result: final },
          ],
        })
      );
    });
    assert.equal(
      document.querySelector('.tool-activity-preview')?.getAttribute('data-clamped'),
      incrementalClamped,
      'fresh mount matches incremental preview mode'
    );
    assert.equal(
      Boolean(document.querySelector('.tool-activity-markdown')),
      incrementalRich,
      'fresh mount matches incremental rich markdown rendering'
    );
  } finally {
    await act(async () => dom.root.unmount());
    setToolActivityExpansion('collapsed');
    dom.close();
  }
});

test('a provisional pipe row without a trailing newline never latches rich mode and matches fresh remount after extension', async () => {
  const { setToolActivityExpansion } = await import('./tool-activity-expansion.ts');
  const { toolActivityLooksMarkdown } = await import('./transcript-tool-preview.ts');
  assert.equal(toolActivityLooksMarkdown('Report\n| a |'), false, 'candidate pipe row requires a real newline');
  assert.equal(toolActivityLooksMarkdown('Report\n| a | draft'), false, 'extended pipe line stays plain');
  assert.equal(toolActivityLooksMarkdown('Report\n| a |\n'), true, 'pipe row terminated by newline detects markdown');

  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  try {
    setToolActivityExpansion('all');
    const firstChunk = 'Report\n| a |';
    const extended = `${firstChunk} draft`;

    await act(async () => {
      dom.root.render(
        React.createElement(ToolActivityGroup, {
          disclosureScope: 'pipe-row-stream',
          items: [
            {
              kind: 'tool',
              id: 'fetch-pipe',
              name: 'web_fetch',
              args: { url: 'https://example.com' },
              result: firstChunk,
            },
          ],
        })
      );
    });
    assert.equal(document.querySelector('.tool-activity-preview')?.getAttribute('data-clamped'), 'lines');
    assert.equal(document.querySelector('.tool-activity-markdown'), null);

    await act(async () => {
      dom.root.render(
        React.createElement(ToolActivityGroup, {
          disclosureScope: 'pipe-row-stream',
          items: [
            {
              kind: 'tool',
              id: 'fetch-pipe',
              name: 'web_fetch',
              args: { url: 'https://example.com' },
              result: extended,
            },
          ],
        })
      );
    });
    const streamedClamped = document.querySelector('.tool-activity-preview')?.getAttribute('data-clamped');
    const streamedRich = Boolean(document.querySelector('.tool-activity-markdown'));
    assert.equal(streamedClamped, 'lines', 'streamed row keeps lines clamp');
    assert.equal(streamedRich, false, 'streamed row keeps plain pre renderer');

    await act(async () => {
      dom.root.render(null);
    });
    await act(async () => {
      dom.root.render(
        React.createElement(ToolActivityGroup, {
          disclosureScope: 'pipe-row-remount',
          items: [
            {
              kind: 'tool',
              id: 'fetch-pipe',
              name: 'web_fetch',
              args: { url: 'https://example.com' },
              result: extended,
            },
          ],
        })
      );
    });
    assert.equal(
      document.querySelector('.tool-activity-preview')?.getAttribute('data-clamped'),
      streamedClamped,
      'fresh remount matches streamed clamp mode'
    );
    assert.equal(
      Boolean(document.querySelector('.tool-activity-markdown')),
      streamedRich,
      'fresh remount matches streamed renderer'
    );
  } finally {
    await act(async () => dom.root.unmount());
    setToolActivityExpansion('collapsed');
    dom.close();
  }
});

test('a live tool call that fails with empty output stays visible instead of vanishing once stored', async () => {
  const { projectSettledTranscriptRows } = await import('./transcript-rows.ts');
  const prompt = { kind: 'user', id: 'u-fail', text: 'run check' };
  const running = { kind: 'tool', id: 'call-fail-empty', name: 'shell', args: { command: 'false' }, status: 'running' };
  const failedEmpty = {
    kind: 'tool',
    id: 'call-fail-empty',
    name: 'shell',
    args: { command: 'false' },
    status: 'error',
    isError: true,
    completedAt: 100,
    count: 1,
    completedCount: 1,
    errorCount: 1,
    result: '',
  };
  const liveRows = projectSettledTranscriptRows({
    sessionKey: 's-empty-fail',
    items: [prompt, running],
    turnKeys: ['t1', 't1'],
    failedTurns: new Set(),
  }).rows;
  const storedRows = projectSettledTranscriptRows({
    sessionKey: 's-empty-fail',
    items: [prompt, failedEmpty],
    turnKeys: ['t1', 't1'],
    failedTurns: new Set(),
  }).rows;
  assert.equal(liveRows.filter((row) => row._tag === 'ToolActivity').length, 1);
  assert.equal(
    storedRows.filter((row) => row._tag === 'ToolActivity').length,
    1,
    'failed tool call with no output keeps its row instead of vanishing'
  );
  assert.equal(storedRows.length, liveRows.length);
});

/** A thread fold with one prompt, and the feed notifications of a streamed call (session actor.rs: a provisional call is
 *  `item/started` stamped `meta.ext.provisional`; its commit is the same `call:<id>` item without it). */
async function liveCallFold() {
  const { sessionReducer, desktopSessionState } = await import(
    '../../../../packages/protocol-client/src/session-state.ts'
  );
  let fold = sessionReducer.initial({
    thread: { id: 'live-calls' },
    items: [{ type: 'userMessage', id: 'u1', content: [{ type: 'text', text: 'check files' }], meta: { at: 1 } }],
    state: {},
  });
  const call = (id, name, input, ext = { provisional: true }) => ({
    type: 'toolCall',
    id: `call:${id}`,
    name,
    input,
    meta: { status: 'inProgress', at: 2, ext },
    run: { live: true, callId: id },
  });
  const tell = (method, item) => {
    fold = sessionReducer.apply(fold, { method, params: { threadId: 'live-calls', turnId: 't1', item } });
    return desktopSessionState(fold, []);
  };
  return { call, tell, state: () => desktopSessionState(fold, []) };
}

/** The calls a published state's transcript rows show, in order, each by its call id (`id*` while provisional). */
function shownCalls(state) {
  return (state.items ?? [])
    .filter((row) => row.kind === 'tool')
    .flatMap((row) => (Array.isArray(row.toolMembers) && row.toolMembers.length ? row.toolMembers : [row]))
    .map((row) => `${String(row.id).replace(/^call:/, '')}${row.provisional === true ? '*' : ''}`);
}

/** The keys of the rows a state projects to, by kind. */
function rowKeys(state) {
  return projectSettledTranscriptRows({
    sessionKey: 'live-calls',
    items: state.items,
    turnKeys: state.items.map(() => 't1'),
    failedTurns: new Set(),
  }).rows.map((row) => `${row._tag}:${row.key}`);
}

test('five parallel started calls are five tool rows before any commits, and each commit keeps its row', async () => {
  const { call, tell } = await liveCallFold();
  const ids = ['c1', 'c2', 'c3', 'c4', 'c5'];
  let started;
  for (const id of ids) started = tell('item/started', call(id, 'read', {}));
  assert.deepEqual(
    shownCalls(started),
    ids.map((id) => `${id}*`),
    'every started call shows at once, in order'
  );
  for (const id of ids) started = tell('item/started', call(id, 'read', { file_path: `src/${id}.ts` }));
  const keys = rowKeys(started);
  let committed = started;
  for (const id of ids) {
    committed = tell('item/completed', call(id, 'read', { file_path: `src/${id}.ts` }, {}));
    assert.deepEqual(rowKeys(committed), keys, `the commit of ${id} keeps every row's key`);
  }
  assert.deepEqual(shownCalls(committed), ids, 'the committed calls are the same rows, once each');
});

test("a preview that grows one call's row leaves its siblings' rows the objects they were", async () => {
  const { call, tell } = await liveCallFold();
  const ids = ['c1', 'c2', 'c3', 'c4', 'c5'];
  let state;
  for (const id of ids) state = tell('item/started', call(id, 'read', { file_path: `src/${id}.ts` }));
  // What a group hands each `ToolActivityItem`: its items flattened (ToolActivityGroup `calls`).
  const rowsGiven = (published) => flattenedToolActivityItems(published.items.filter((row) => row.kind === 'tool'));
  const before = rowsGiven(state);
  const after = rowsGiven(tell('item/started', call('c5', 'read', { file_path: 'src/c5-renamed.ts' })));
  assert.deepEqual(after.at(-1).args, { file_path: 'src/c5-renamed.ts' });
  assert.ok(
    after.slice(0, 4).every((row, at) => row === before[at]),
    'the four calls whose rows did not change are given the same item, so their rows are not drawn again'
  );
});

test('a withdrawn started call takes its row out and leaves the others', async () => {
  const { call, tell } = await liveCallFold();
  tell('item/started', call('r1', 'read', { file_path: 'src/a.ts' }));
  const both = tell('item/started', call('s1', 'shell', { command: 'npm test' }));
  assert.deepEqual(shownCalls(both), ['r1*', 's1*']);
  const withdrawn = tell('item/completed', call('s1', 'shell', { command: 'npm test' }, { withdrawn: true }));
  assert.deepEqual(shownCalls(withdrawn), ['r1*']);
  const none = tell('item/completed', call('r1', 'read', { file_path: 'src/a.ts' }, { withdrawn: true }));
  assert.deepEqual(shownCalls(none), []);
});

test('a started call the transcript keeps out takes no row: control tools, skills, task waits and bridged hidden tools', async () => {
  const { call, tell } = await liveCallFold();
  tell('item/started', call('g', 'todo', { phases: [] }));
  tell('item/started', call('k', 'skill', { name: 'pdf' }));
  tell('item/started', call('w', 'task', { action: 'wait', task_id: 't-1' }));
  tell('item/started', call('b', 'call_tool', { name: 'load_tool', arguments: { names: 'x' } }));
  const hidden = tell('item/started', call('l', 'load_tool', { names: 'browser' }));
  assert.deepEqual(shownCalls(hidden), []);
  const shown = tell('item/started', call('t', 'task', { action: 'status', task_id: 't-1' }));
  assert.deepEqual(shownCalls(shown), ['t*']);
});

test('the live heading counts arrivals while each row tracks its own input, start and completion', async (t) => {
  const { call, tell } = await liveCallFold();
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  const now = freezeClock(t);
  const read = call('r', 'read', { file_path: 'src/plan.ts' });
  const second = call('r2', 'read', { file_path: 'src/view.ts' });
  const edit = call('p', 'apply_patch', {}, { provisional: true, inputStreaming: true });
  read.run.startedAt = now - 40_000;
  edit.run.startedAt = now - 12_000;
  const show = async (item) => {
    const items = tell('item/started', item).items.filter((row) => row.kind === 'tool');
    await act(async () => dom.root.render(React.createElement(ToolActivityGroup, { items, running: true })));
    return document.querySelector('.tool-activity-title').textContent;
  };
  const finish = (item) => ({
    ...item,
    meta: { ...item.meta, status: 'completed' },
    run: { ...item.run, result: 'ok', completedAt: now },
  });
  try {
    assert.equal(await show(read), 'Read file');
    const header = document.querySelector('.tool-activity-header');
    await act(async () => header.click());
    assert.match(document.querySelector('.tool-activity-item-title').textContent, /plan\.ts/);
    assert.equal(await show(second), 'Read 2 files');
    assert.equal(await show(finish(second)), 'Read 2 files');
    assert.equal(await show(edit), 'Read 2 files, Edit 1 file');
    const patch = document.querySelector('.tool-activity-item:last-child');
    assert.equal(patch.querySelector('.tool-activity-item-title b').textContent, 'Preparing edits');
    assert.equal(patch.querySelector('.tool-working-elapsed').textContent, '12s');
    assert.equal(header.querySelector('.tool-working-elapsed').textContent, '40s');
    const ready = { ...edit, meta: { ...edit.meta, ext: { provisional: true, inputReadyAt: now } } };
    assert.equal(await show(ready), 'Read 2 files, Edit 1 file');
    assert.equal(patch.querySelector('.tool-activity-item-title b').textContent, 'Editing');
    assert.equal(patch.querySelector('.tool-working-elapsed'), null);
    assert.equal(header.querySelector('.tool-working-elapsed').textContent, '40s');
    assert.equal(await show(finish(ready)), 'Read 2 files, Edit 1 file');
    assert.equal(await show(finish(read)), 'Read 2 files, Edit 1 file');
    assert.equal(header.querySelector('.tool-working-elapsed'), null);
    assert.equal(
      await show(call('g', 'grep', { pattern: 'private search literal' }, {})),
      'Read 2 files, Edit 1 file, Search code'
    );
    assert.equal(document.querySelector('.tool-activity-header'), header);
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('a started call grows its row with each preview, unannounced until its commit, which carries the completed arguments', async (t) => {
  const { call, tell } = await liveCallFold();
  tell('item/started', call('e1', 'edit', {}));
  // What the session sends once a frame while the model streams the arguments (mixdog-agent tool_args_preview.rs): the
  // call's subject read so far, never a body.
  tell('item/started', call('e1', 'edit', { file_path: 'docs/pl' }));
  const grown = tell('item/started', call('e1', 'edit', { file_path: 'docs/plan.md' }));
  const groupItems = (state) => state.items.filter((row) => row.kind === 'tool');
  const argsOf = (state) => groupItems(state).flatMap((row) => (row.toolMembers ?? [row]).map((member) => member.args));
  assert.deepEqual(argsOf(grown), [{ file_path: 'docs/plan.md' }], 'the row takes the latest preview');
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  freezeClock(t);
  const completed = { file_path: 'docs/plan.md', old_string: 'a', new_string: 'b' };
  try {
    const show = (state) =>
      act(async () =>
        dom.root.render(React.createElement(ToolActivityGroup, { disclosureScope: 'grow', items: groupItems(state) }))
      );
    await show(grown);
    const group = document.querySelector('.tool-activity');
    assert.equal(group.getAttribute('aria-live'), 'off', 'a provisional row is not announced as it grows');
    await show(tell('item/completed', call('e1', 'edit', completed, {})));
    assert.equal(document.querySelector('.tool-activity'), group, 'the commit keeps the same row element');
    assert.equal(group.getAttribute('aria-live'), null, 'the committed row reads as any other');
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});
