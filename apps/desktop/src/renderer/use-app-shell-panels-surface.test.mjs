// The app shell holds the lane of the conversation a command surface is open for: what it shows of it, not its stream.
import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { installTestDom } from './test-support/test-dom.mjs';

test('the app shell renders for what an open command surface shows of its conversation, not for each streamed token', async (t) => {
  const { root } = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'CustomEvent'],
  });
  window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  const { useAppShellPanels } = await import('./use-app-shell-panels.ts');
  const sessionId = 'command-surface-lane';
  defaultSessionLaneStore.setShownSessionIds([sessionId]);
  t.after(() => defaultSessionLaneStore.setShownSessionIds([]));
  const items = [{ id: 'u1', kind: 'user', text: 'Go' }];
  const publish = (text, extra) =>
    act(async () => {
      defaultSessionLaneStore.apply({
        sessionId,
        frameSource: 'live',
        snapshot: {
          sessionId,
          busy: true,
          items,
          model: 'gpt-5',
          streamingTail: { id: 'a1', kind: 'assistant', text },
          spinner: { active: true, startedAt: 1, outputTokens: text.length },
          stats: { currentContextTokens: 100, outputTokens: text.length },
          ...extra,
        },
      });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
  await publish('Hello');
  let renders = 0;
  let panels;
  function Shell() {
    panels = useAppShellPanels('pane-1');
    renders += 1;
    return null;
  }
  await act(async () => root.render(React.createElement(Shell)));
  await act(async () => panels.openConversationCommandSurface('context', sessionId));
  assert.equal(panels.commandSurfaceLane.stats.currentContextTokens, 100);

  renders = 0;
  await publish('Hello world');
  assert.equal(renders, 0, 'a streamed word');

  for (const [name, extra] of Object.entries({
    gauge: { stats: { currentContextTokens: 250 } },
    window: { contextWindow: 200_000 },
    model: { model: 'gpt-5-mini' },
    'turn end': { busy: false },
    messages: { items: [...items, { id: 'a1', kind: 'assistant', text: 'Hello world' }] },
  })) {
    renders = 0;
    await publish('Hello world', extra);
    assert.ok(renders > 0, `${name}: the surface follows it`);
    for (const [field, value] of Object.entries(extra))
      assert.deepEqual(panels.commandSurfaceLane[field], value, `${name}: and holds what it is now`);
    await publish('Hello world');
  }
});
