import assert from 'node:assert/strict';
import test from 'node:test';
import { computerUsePillShown, onComputerUsePillShownChange } from '../computer/overlay/overlay-presence.ts';
import { createRemoteScreenIndicatorHost, handleRemoteIndicatorControl } from './screen-indicator-core.ts';

const DISPLAYS = [
  { id: 1, workArea: { x: 0, y: 0, width: 1920, height: 1040 } },
  { id: 2, workArea: { x: 1920, y: 0, width: 1280, height: 720 } },
];

function fixture() {
  const state = { cu: false, shown: [], displays: DISPLAYS, handlers: null };
  const cuListeners = new Set();
  const displayListeners = new Set();
  const windows = [];
  const host = createRemoteScreenIndicatorHost({
    displays: () => state.displays,
    primaryDisplayId: () => 1,
    createWindow(bounds, handlers) {
      const window = { bounds, tooltip: '', destroyed: false, moves: [] };
      window.setBounds = (next) => {
        window.bounds = next;
        window.moves.push(next);
      };
      window.setTooltip = (value) => {
        window.tooltip = value;
      };
      window.destroy = () => {
        window.destroyed = true;
      };
      window.handlers = handlers;
      windows.push(window);
      return window;
    },
    retryMs: 5,
    computerPillShown: () => state.cu || computerUsePillShown(),
    onComputerPillChange: (listener) => {
      cuListeners.add(listener);
      const off = onComputerUsePillShownChange(listener);
      return () => {
        cuListeners.delete(listener);
        off();
      };
    },
    onDisplaysChange: (listener) => {
      displayListeners.add(listener);
      return () => displayListeners.delete(listener);
    },
  });
  return {
    host,
    windows,
    state,
    setCu(value) {
      state.cu = value;
      for (const listener of cuListeners) listener();
    },
    changeDisplays(next) {
      state.displays = next;
      for (const listener of displayListeners) listener();
    },
  };
}

test('Stop ends only the remote sessions, every one of them', async () => {
  const f = fixture();
  const stopped = [];
  f.host.show({ deviceLabel: 'Pixel', onStop: () => void stopped.push('a') });
  f.host.show({
    deviceLabel: 'iPhone',
    onStop: async () => {
      stopped.push('b');
      throw new Error('boom');
    },
  });
  assert.equal(f.windows.length, 1);
  assert.equal(f.windows[0].tooltip, 'Pixel\niPhone');
  await f.windows[0].handlers.stop();
  assert.deepEqual(stopped, ['a', 'b']);
});

test('the page may only report a press or Stop', async () => {
  let stops = 0;
  const stop = async () => {
    stops += 1;
  };
  assert.deepEqual(await handleRemoteIndicatorControl({ action: 'press', control: 'stop' }, stop), { accepted: true });
  assert.equal(stops, 0);
  assert.deepEqual(await handleRemoteIndicatorControl({ action: 'stop', generation: 0 }, stop), { accepted: true });
  assert.equal(stops, 1);
  for (const bad of [{ action: 'resume' }, null, [], 'stop']) {
    await assert.rejects(handleRemoteIndicatorControl(bad, stop), /Invalid overlay request/);
  }
});
