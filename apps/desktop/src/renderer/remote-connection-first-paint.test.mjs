import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

test('a phone’s boot gate tells the timeline when the cover left and when the first conversation painted', async (t) => {
  const { root } = installTestDom(t, {
    rootId: 'root',
    jsdom: { url: 'https://relay.mixdog.test/', pretendToBeVisual: true },
    expose: ['navigator'],
    globals: {},
  });
  Object.defineProperty(window.navigator, 'userAgent', {
    configurable: true,
    value: 'Mozilla/5.0 (Linux; Android 15; Pixel 8) Chrome/131 Mobile MixdogApp/0.1.60',
  });
  window.mixdogRemoteServer = 'https://relay.mixdog.test';
  window.matchMedia = () => ({ matches: true, addEventListener() {}, removeEventListener() {} });
  const { connectionTimeline, installConnectionTimeline } = await import('./remote-connection-timeline.ts');
  installConnectionTimeline();
  const timeline = connectionTimeline();
  const { setRemoteConnectionState } = await import('./remote-connection-state.ts');
  const { DesktopBootGate } = await import('./PaneSurfaceGate.tsx');
  const { beginBootSurface, reportBootSurfaceStage } = await import('./boot-metrics.ts');
  setRemoteConnectionState('connected');
  await act(async () => root.render(React.createElement(DesktopBootGate, { ready: true, enabled: false }, 'app')));
  await act(async () => void beginBootSurface('conversation', 'one'));
  assert.equal(timeline.firstPaint().wallMs, undefined);
  await act(async () => void reportBootSurfaceStage('conversation', 'one', 'ready'));
  const { awaited, wallMs } = timeline.firstPaint();
  assert.equal(awaited, false);
  assert.ok(Math.abs(Date.now() - wallMs) < 5_000);
});
