import assert from 'node:assert/strict';
import test from 'node:test';
import v8 from 'node:v8';
import vm from 'node:vm';
import React, { act } from 'react';

import { installPhonePaneDom } from './test-support/phone-pane-dom.mjs';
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
