import assert from 'node:assert/strict';
import test from 'node:test';
import v8 from 'node:v8';
import vm from 'node:vm';
import React, { act } from 'react';

import { installTestDom } from './test-support/test-dom.mjs';
import { installPhonePaneDom } from './test-support/phone-pane-dom.mjs';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { PaneAssistantRow, PaneContextIndicator, PaneGoalIsland } from './app-snapshot-views.tsx';
v8.setFlagsFromString('--expose-gc');
const collectGarbage = vm.runInNewContext('gc');
const settleGc = async () => {
  for (let pass = 0; pass < 4; pass += 1) {
    await act(async () => {
      await new Promise((resolve) => setImmediate(resolve));
    });
    collectGarbage();
  }
};

function makePayload(tag, bytes = 256 * 1024) {
  return `${tag}:`.padEnd(bytes, 'x');
}
test('PaneContextIndicator and PaneGoalIsland release full snapshots across transcript updates and when hidden', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', globals: { React } });
  const sessionId = 'island-retention-session';
  t.after(() => defaultSessionLaneStore.clear());

  function Islands({ hidden }) {
    return React.createElement(
      React.Fragment,
      null,
      React.createElement(PaneContextIndicator, { sessionId, hidden }),
      React.createElement(PaneGoalIsland, { sessionId, hidden })
    );
  }

  const publish = (patch, tag) => {
    defaultSessionLaneStore.apply({
      sessionId,
      frameSource: 'live',
      snapshot: {
        sessionId,
        transcriptPositioned: true,
        displayContextWindow: 1_000_000,
        stats: { currentContextTokens: 500_000, currentContextSource: 'last_api_request' },
        items: [{ id: `island-${tag}`, kind: 'assistant', text: makePayload(tag, 512 * 1024) }],
        ...patch,
      },
    });
    return new WeakRef(defaultSessionLaneStore.get(sessionId));
  };

  const firstRef = publish({}, 'one');
  await act(async () => root.render(React.createElement(Islands, { hidden: false })));
  assert.match(document.body.textContent, /50%/);

  const secondRef = await (async () => {
    let ref;
    await act(async () => {
      ref = publish({}, 'two');
      await new Promise((resolve) => setImmediate(resolve));
    });
    return ref;
  })();
  await settleGc();
  assert.equal(firstRef.deref(), undefined, 'transcript-only update releases previous full snapshot');

  // Hiding unsubscribes both island readers; evicting the hidden lane must collect its full snapshot.
  await act(async () => root.render(React.createElement(Islands, { hidden: true })));
  assert.deepEqual(defaultSessionLaneStore.subscribedSessionIds(), []);
  assert.doesNotMatch(document.body.textContent, /50%/);
  defaultSessionLaneStore.evictInactive();
  await settleGc();
  assert.equal(secondRef.deref(), undefined, 'hidden island readers must not freeze and pin full snapshots');

  // Re-showing picks up the fresh header state.
  await act(async () => {
    publish({ stats: { currentContextTokens: 750_000, currentContextSource: 'last_api_request' } }, 'three');
    root.render(React.createElement(Islands, { hidden: false }));
  });
  assert.match(document.body.textContent, /75%/);
});

test('the context gauge asks for the cost once its card is open, not while it is closed or a turn runs', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', globals: { React } });
  t.after(() => defaultSessionLaneStore.clear());
  let reads = 0;
  window.mixdogDesktop = {
    invokeCapability: async ({ capability }) => {
      if (capability === 'getSessionUsage') reads += 1;
      return { value: { turns: 1, costUsd: 2 } };
    },
  };
  const sessionId = 'gauge-cost-session';
  const publish = (busy) =>
    act(async () =>
      defaultSessionLaneStore.apply({
        sessionId,
        frameSource: 'live',
        snapshot: {
          sessionId,
          busy,
          displayContextWindow: 1_000,
          stats: { currentContextTokens: 500, currentContextSource: 'last_api_request', usageReadout: { output: 1 } },
        },
      })
    );
  await publish(false);
  await act(async () => root.render(React.createElement(PaneContextIndicator, { sessionId, hidden: false })));
  await publish(true);
  await publish(false);
  assert.equal(reads, 0);
  const press = () => act(async () => document.querySelector('.session-context-indicator button').click());
  await press();
  assert.equal(reads, 1);
  await press();
  await publish(true);
  assert.equal(reads, 1);
});

test('PaneAssistantRow disabled live reader with changed row id does not show the previous row and releases snapshots', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', globals: { React } });
  const sessionId = 'assistant-row-disabled-id-change';
  await (await import('./markdown-body-loader.ts')).preloadMarkdownBody();
  t.after(() => defaultSessionLaneStore.clear());

  const publish = (streamingTail, tag) => {
    defaultSessionLaneStore.apply({
      sessionId,
      frameSource: 'live',
      snapshot: {
        sessionId,
        busy: Boolean(streamingTail),
        items: [],
        streamingTail,
        hostRetentionProbe: makePayload(tag, 512 * 1024),
      },
    });
    return new WeakRef(defaultSessionLaneStore.get(sessionId));
  };

  const firstRef = publish({ id: 'a1', kind: 'assistant', streaming: true, text: 'live row one' }, 'row-1');
  await act(async () => {
    root.render(
      React.createElement(PaneAssistantRow, {
        sessionId,
        hidden: false,
        live: true,
        item: { id: 'a1', kind: 'assistant', streaming: true, text: 'seed one' },
      })
    );
  });
  assert.ok(document.body.textContent.includes('live row one'), 'live row renders incoming streaming text');

  // Disabling the live reader while switching to a different row id must never show the previous row.
  await act(async () => {
    root.render(
      React.createElement(PaneAssistantRow, {
        sessionId,
        hidden: true,
        live: true,
        item: { id: 'a2', kind: 'assistant', streaming: true, text: 'row two fallback' },
      })
    );
  });
  assert.ok(document.body.textContent.includes('row two fallback'), 'changed row id renders its own item');
  assert.ok(!document.body.textContent.includes('live row one'), 'disabled reader does not leak previous row');

  // Re-enabling reads the new row id, and settling drops all obsolete snapshots.
  const secondRef = await (async () => {
    let ref;
    await act(async () => {
      ref = publish({ id: 'a2', kind: 'assistant', streaming: true, text: 'live row two' }, 'row-2');
      root.render(
        React.createElement(PaneAssistantRow, {
          sessionId,
          hidden: false,
          live: true,
          item: { id: 'a2', kind: 'assistant', streaming: true, text: 'row two fallback' },
        })
      );
    });
    return ref;
  })();
  assert.ok(document.body.textContent.includes('live row two'));

  await act(async () => {
    publish(null, 'settled');
    root.render(
      React.createElement(PaneAssistantRow, {
        sessionId,
        hidden: false,
        live: false,
        item: { id: 'a2', kind: 'assistant', text: 'settled row two' },
      })
    );
  });
  assert.ok(document.body.textContent.includes('settled row two'));

  await settleGc();
  assert.equal(firstRef.deref(), undefined, 'first streaming snapshot is released');
  assert.equal(secondRef.deref(), undefined, 'second streaming snapshot is released');
});

test('PaneConversation settled streaming rows and context prefetch release historical full snapshots', async (t) => {
  const pane = await installPhonePaneDom(t, { mobile: false });
  // Use realistic short desktop row heights (60px) so all 6 turns stay mounted in viewport + overscan.
  const baseResizeObserver = pane.dom.window.ResizeObserver;
  class CompactRowResizeObserver extends baseResizeObserver {
    observe(target) {
      if (target.classList.contains('transcript-virtual-row')) {
        const size = { inlineSize: 412, blockSize: 60 };
        this.callback(
          [{ target, contentRect: { width: 412, height: 60 }, borderBoxSize: [size], contentBoxSize: [size] }],
          this
        );
        return;
      }
      super.observe(target);
    }
  }
  pane.dom.window.ResizeObserver = CompactRowResizeObserver;
  globalThis.ResizeObserver = CompactRowResizeObserver;
  const origRect = pane.dom.window.HTMLElement.prototype.getBoundingClientRect;
  pane.dom.window.HTMLElement.prototype.getBoundingClientRect = function compactRect() {
    const rect = origRect.call(this);
    if (this.classList.contains('transcript-virtual-row')) {
      return { ...rect, height: 60, bottom: rect.top + 60 };
    }
    return rect;
  };
  const sessionId = 'conv-retention-session';
  const PANE = 'pane-retention';
  const { PanePresentationContext } = await import('./pane-presentation.ts');
  const { PaneKeyContext } = await import('./pane-key-context.ts');
  const { publishSessionRailSlot } = await import('./session-rail-layout.ts');
  const { voidReaderPlace } = await import('./transcript-list-reader-place.ts');
  await (await import('./markdown-body-loader.ts')).preloadMarkdownBody();

  const railHost = pane.dom.window.document.createElement('div');
  pane.dom.window.document.body.appendChild(railHost);
  publishSessionRailSlot(PANE, { element: railHost, sessionId, draftId: '' });
  pane.defaultSessionLaneStore.setShownSessionIds([sessionId]);
  const prefetchedCapabilities = [];
  pane.dom.window.mixdogDesktop = {
    invokeCapability: async (request) => {
      prefetchedCapabilities.push(String(request?.capability ?? ''));
      return { value: { ok: true, sections: [] } };
    },
    moveTranscriptWindow: async () => false,
  };
  t.after(() => {
    publishSessionRailSlot(PANE, null);
    pane.defaultSessionLaneStore.setShownSessionIds([]);
    voidReaderPlace(PANE, sessionId);
    delete pane.dom.window.mixdogDesktop;
  });

  const presentation = { preparing: true, visit: 1, ready: () => {}, keep: () => {} };
  const renderPane = async ({ surfaceVisible = true } = {}) => {
    await act(async () => {
      pane.root.render(
        React.createElement(
          PaneKeyContext.Provider,
          { value: PANE },
          React.createElement(
            PanePresentationContext.Provider,
            { value: presentation },
            React.createElement(pane.PaneConversation, {
              ...pane.props(sessionId),
              paneLeafId: PANE,
              surfaceVisible,
            })
          )
        )
      );
    });
  };
  const flushFrames = async () => {
    for (let round = 0; round < 6; round += 1) {
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 10));
        for (const [id, callback] of [...pane.frames]) {
          pane.frames.delete(id);
          callback(performance.now());
        }
      });
    }
  };

  await renderPane({ surfaceVisible: true });

  const applyFrame = (snapshot) => {
    pane.defaultSessionLaneStore.apply({ sessionId, frameSource: 'live', snapshot });
    return new WeakRef(pane.defaultSessionLaneStore.get(sessionId));
  };

  // Entry snapshot while rail is open and presentation is fresh (arms PaneContextPrefetch).
  const settledItems = [];
  const entryRef = await (async () => {
    let ref;
    await act(async () => {
      settledItems.push(
        { id: 'u0', kind: 'user', text: 'initial question' },
        { id: 'a0', kind: 'assistant', text: 'initial answer' }
      );
      ref = applyFrame({
        sessionId,
        transcriptPositioned: true,
        displayContextWindow: 200_000,
        stats: { currentContextTokens: 12_000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 1 },
        items: [...settledItems],
        hostRetentionProbe: makePayload('entry', 512 * 1024),
      });
    });
    await flushFrames();
    return ref;
  })();

  assert.ok(
    prefetchedCapabilities.includes('contextStatus'),
    `expected entry contextStatus prefetch call, got ${JSON.stringify(prefetchedCapabilities)}`
  );
  // Close the rail so PaneContextPrefetch disables while sessionId stays identical.
  await act(async () => publishSessionRailSlot(PANE, null));
  await renderPane({ surfaceVisible: true });
  // Stream and settle 6 assistant turns in the same conversation while keeping rows mounted.
  const settledStreamRefs = [];
  const settledTurnRefs = [];
  const TURN_COUNT = 6;
  for (let turn = 1; turn <= TURN_COUNT; turn += 1) {
    settledItems.push({ id: `u${turn}`, kind: 'user', text: `question ${turn}` });
    const streamRef = await (async () => {
      let ref;
      await act(async () => {
        ref = applyFrame({
          sessionId,
          busy: true,
          transcriptPositioned: true,
          displayContextWindow: 200_000,
          stats: {
            currentContextTokens: 12_000 + turn * 1_000,
            currentContextSource: 'last_api_request',
            currentContextUpdatedAt: turn + 1,
          },
          items: [...settledItems],
          streamingTail: {
            id: `a${turn}`,
            kind: 'assistant',
            streaming: true,
            text: `streaming reply ${turn}`,
          },
          hostRetentionProbe: makePayload(`stream-${turn}`, 512 * 1024),
        });
      });
      await flushFrames();
      return ref;
    })();
    settledStreamRefs.push(streamRef);

    // Verify the live streaming row updates across deltas and retains its last body across a lane clear handoff.
    if (turn === TURN_COUNT) {
      assert.ok(
        pane.dom.window.document.body.textContent.includes(`streaming reply ${turn}`),
        'live assistant row renders its streaming body before settlement'
      );
      const deltaRef = await (async () => {
        let ref;
        await act(async () => {
          ref = applyFrame({
            sessionId,
            busy: true,
            transcriptPositioned: true,
            displayContextWindow: 200_000,
            stats: {
              currentContextTokens: 12_000 + turn * 1_000,
              currentContextSource: 'last_api_request',
              currentContextUpdatedAt: turn + 1,
            },
            items: [...settledItems],
            streamingTail: {
              id: `a${turn}`,
              kind: 'assistant',
              streaming: true,
              text: `streaming reply ${turn} updated`,
            },
            hostRetentionProbe: makePayload(`stream-${turn}-delta`, 512 * 1024),
          });
        });
        await flushFrames();
        return ref;
      })();
      settledStreamRefs.push(deltaRef);
      assert.ok(
        pane.dom.window.document.body.textContent.includes(`streaming reply ${turn} updated`),
        'live assistant row updates across streaming deltas'
      );
      await act(async () => {
        pane.defaultSessionLaneStore.clear();
      });
      await flushFrames();
      assert.ok(
        pane.dom.window.document.body.textContent.includes(`streaming reply ${turn} updated`),
        'live assistant row retains its last body across lane-clear handoff'
      );
    }
    settledItems.push({ id: `a${turn}`, kind: 'assistant', text: `final reply ${turn}` });
    const settledRef = await (async () => {
      let ref;
      await act(async () => {
        ref = applyFrame({
          sessionId,
          busy: false,
          transcriptPositioned: true,
          displayContextWindow: 200_000,
          stats: {
            currentContextTokens: 12_000 + turn * 1_000,
            currentContextSource: 'last_api_request',
            currentContextUpdatedAt: turn + 1,
          },
          items: [...settledItems],
          streamingTail: null,
          hostRetentionProbe: makePayload(`settled-${turn}`, 512 * 1024),
        });
      });
      await flushFrames();
      return ref;
    })();
    if (turn < TURN_COUNT) settledTurnRefs.push(settledRef);
  }

  // Verify the final settled replies are rendered in the DOM and inspect mounted assistant rows.
  const transcriptText = pane.dom.window.document.querySelector('.transcript')?.textContent ?? '';
  const mountedRows = pane.dom.window.document.querySelectorAll('.transcript-virtual-row').length;
  assert.ok(mountedRows >= TURN_COUNT * 2, `expected all turns mounted in viewport/overscan, got ${mountedRows}`);
  assert.ok(transcriptText.includes(`final reply ${TURN_COUNT}`), 'latest settled reply is rendered');

  await settleGc();
  const retainedEntry = entryRef.deref() !== undefined ? 1 : 0;
  const retainedStreams = settledStreamRefs.filter((ref) => ref.deref() !== undefined).length;
  const retainedSettled = settledTurnRefs.filter((ref) => ref.deref() !== undefined).length;
  const retainedBytes = [entryRef, ...settledStreamRefs, ...settledTurnRefs].reduce((sum, ref) => {
    const snap = ref.deref();
    return sum + (typeof snap?.hostRetentionProbe === 'string' ? snap.hostRetentionProbe.length : 0);
  }, 0);
  const retainedCount = retainedEntry + retainedStreams + retainedSettled;
  assert.equal(
    retainedCount,
    0,
    `PaneConversation retained ${retainedCount} obsolete full snapshots (${retainedBytes} probe bytes; entry=${retainedEntry}, stream=${retainedStreams}/${TURN_COUNT}, settled=${retainedSettled}/${TURN_COUNT - 1}, mountedRows=${mountedRows})`
  );
});
