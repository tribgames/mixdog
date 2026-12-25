import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeHost } from '../host/visualize.ts';
import { remoteVisualizeEvent } from '../../renderer/remote-protocol-visualize.ts';
import {
  applyVisualizeEvent,
  resetVisualizePanelMemory,
  setVisualizePanelOnScreen,
  visualizeStateFor,
} from '../../renderer/visualize-store.ts';
import { createVisualizeService } from './service.ts';

test('a tab opened while the window shows another conversation is the one the phone opens Visualize on', async () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-visualize-phone-'));
  writeFileSync(join(root, 'a.html'), '<h1>A</h1>');
  writeFileSync(join(root, 'b.html'), '<h1>B</h1>');
  const sent = [];
  const host = createVisualizeHost(
    {
      handleRequest() {},
      request: async (method, params) => {
        assert.equal(method, 'host/state/set');
        sent.push(structuredClone(params.value));
        return {};
      },
    },
    () => service,
    (error) => assert.fail(error)
  );
  let lease = 0;
  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => false,
    recentShownLimit: 1,
    versions: { directory: join(root, 'versions') },
    preparePane: async (target) => `http://127.0.0.1:4100/lease-${++lease}/${target.label}`,
    publish() {},
    publishHost: (event) => void host.publish(event),
    remoteViewing: async () => false,
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    delay: async () => {},
  });
  const picked = [];
  const previousWindow = globalThis.window;
  const previousNavigator = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  globalThis.window = {
    innerWidth: 390,
    matchMedia: () => ({ matches: true }),
    mixdogDesktop: { visualizeCommand: async (command) => void picked.push(command) },
  };
  Object.defineProperty(globalThis, 'navigator', {
    configurable: true,
    value: { userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) Mobile', maxTouchPoints: 5 },
  });
  const toPhone = async () => {
    await service.settled();
    for (const value of sent.splice(0)) applyVisualizeEvent(remoteVisualizeEvent(value));
  };
  const turn = async (file) => {
    await service.setTurnActive('s1', true);
    await service.execute({ action: 'open', sessionId: 's1', cwd: root, input: { targets: [file] } });
    await service.setTurnActive('s1', false);
    await toPhone();
  };
  try {
    resetVisualizePanelMemory();
    await service.setShownSessions(['s1']);
    await turn('a.html');
    setVisualizePanelOnScreen('s1', true);
    assert.equal(visualizeStateFor('s1').active, 'v1');
    setVisualizePanelOnScreen('s1', false);

    await service.setShownSessions(['s2']);
    await service.settled();
    assert.equal(service.tabView('s1', 'v1'), null, 'the conversation the window left is parked');
    await turn('b.html');
    assert.deepEqual(
      visualizeStateFor('s1').tabs.map((tab) => tab.id),
      ['v1', 'v2'],
      'the phone has the tab'
    );
    // The PC window shows another view in the panel's place: it puts its own selection back by itself.
    await service.command({ sessionId: 's1', tabId: 'v1', action: 'activate' });
    await toPhone();
    setVisualizePanelOnScreen('s1', true);
    assert.equal(visualizeStateFor('s1').active, 'v2', 'and Visualize opens on it');
    assert.deepEqual(picked, [], "the window's own selection is left alone");
  } finally {
    resetVisualizePanelMemory();
    service.dispose();
    globalThis.window = previousWindow;
    if (previousNavigator) Object.defineProperty(globalThis, 'navigator', previousNavigator);
    else delete globalThis.navigator;
    rmSync(root, { recursive: true, force: true });
  }
});
